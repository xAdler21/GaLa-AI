//! Aufgabenwarteschlange gegen eine echte Datenbank. Läuft nur mit `GALA_TEST_DATABASE_URL`
//! (Wegwerf-Datenbank, wird migriert). Eigene Daten unter `queue-test/<lauf>/`, kein TRUNCATE:
//! andere Tests laufen parallel auf derselben Datenbank.

use std::time::Duration;

use ingest::store::{self, QueueConfig};
use ingest::{Chunk, Task, TaskKind};
use sqlx::PgPool;
use uuid::Uuid;

/// Höher als alles andere: `claim` holt zuerst die Aufgaben dieses Tests.
const PRIO: i32 = 2_000_000_000;

struct Run {
    pool: PgPool,
    id: String,
    worker: String,
    docs: Vec<Uuid>,
}

impl Run {
    async fn doc(&mut self, name: &str) -> Uuid {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO document (rel_path, size, mtime, sha256, kind, status) \
             VALUES ($1, 1, now(), 'x', 'pdf', 'extracting') RETURNING id",
        )
        .bind(format!("queue-test/{}/{name}", self.id))
        .fetch_one(&self.pool)
        .await
        .unwrap();
        self.docs.push(id);
        id
    }

    /// `claim`, aber Aufgaben fremder Dokumente werden sofort ohne Versuch zurückgegeben.
    async fn claim(&self, kind: TaskKind, cfg: &QueueConfig) -> Option<Task> {
        let task = store::claim(&self.pool, &[kind], &self.worker, cfg)
            .await
            .unwrap()?;
        if self.docs.contains(&task.document_id) {
            return Some(task);
        }
        store::release(&self.pool, &task, &self.worker, "fremd", Duration::ZERO)
            .await
            .unwrap();
        None
    }

    async fn doc_state(&self, id: Uuid) -> (String, Option<String>) {
        sqlx::query_as("SELECT status, error FROM document WHERE id = $1")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn task_state(&self, id: i64) -> (String, i32) {
        sqlx::query_as("SELECT status, attempts FROM index_task WHERE id = $1")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn chunks(&self, id: Uuid) -> Vec<String> {
        sqlx::query_scalar("SELECT text FROM chunk WHERE document_id = $1 ORDER BY ord")
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }
}

/// Lease abgelaufen: kurz warten, damit `now()` der nächsten Abfrage sicher später ist.
async fn expire() {
    tokio::time::sleep(Duration::from_millis(20)).await;
}

#[tokio::test]
async fn queue_lifecycle() {
    let Ok(url) = std::env::var("GALA_TEST_DATABASE_URL") else {
        return;
    };
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    // Reste abgebrochener Läufe dieses Tests.
    sqlx::query(
        "DELETE FROM document WHERE rel_path LIKE 'queue-test/%' AND created_at < now() - interval '1 hour'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let id: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut run = Run {
        pool: pool.clone(),
        worker: format!("queue-test-{id}"),
        id,
        docs: Vec::new(),
    };
    // Lease 0: läuft sofort ab, als wäre der Worker abgestürzt.
    let crashy = QueueConfig {
        lease: Duration::ZERO,
        max_attempts: 2,
        retry_backoff: Duration::ZERO,
    };
    let normal = QueueConfig {
        lease: Duration::from_secs(60),
        ..crashy
    };

    // 1. extract, Worker stürzt zweimal ab: Dokument endet `failed`, nicht in `extracting`.
    let doc = run.doc("a.pdf").await;
    store::enqueue(&pool, doc, TaskKind::Extract, None, PRIO)
        .await
        .unwrap();
    let t = run.claim(TaskKind::Extract, &crashy).await.unwrap();
    assert_eq!((t.document_id, t.attempts), (doc, 1));
    expire().await;
    let t2 = run.claim(TaskKind::Extract, &crashy).await.unwrap();
    assert_eq!((t2.id, t2.attempts), (t.id, 2), "Restversuch: neu vergeben");
    expire().await;
    assert!(run.claim(TaskKind::Extract, &crashy).await.is_none());
    assert_eq!(run.task_state(t.id).await.0, "failed");
    let (status, error) = run.doc_state(doc).await;
    assert_eq!(status, "failed");
    assert!(error.unwrap().contains("Lease abgelaufen"));

    // 2. ocr_page, Versuche erschöpft: Notiz am Dokument, Dokument wird trotzdem `indexed`.
    let doc = run.doc("b.pdf").await;
    store::enqueue(&pool, doc, TaskKind::OcrPage, Some(3), PRIO)
        .await
        .unwrap();
    let t = run.claim(TaskKind::OcrPage, &crashy).await.unwrap();
    expire().await;
    assert_eq!(
        run.claim(TaskKind::OcrPage, &crashy).await.unwrap().id,
        t.id
    );
    expire().await;
    assert!(run.claim(TaskKind::OcrPage, &crashy).await.is_none());
    let (status, error) = run.doc_state(doc).await;
    assert_eq!(status, "indexed");
    assert!(error.unwrap().contains("ocr_page Seite 3"));

    // 3. Fehler im Handler: erst neuer Versuch, dann endgültig; fremder Worker ändert nichts.
    let doc = run.doc("c.pdf").await;
    store::enqueue(&pool, doc, TaskKind::Embed, None, PRIO)
        .await
        .unwrap();
    let t = run.claim(TaskKind::Embed, &normal).await.unwrap();
    assert!(
        !store::fail(&pool, &t, "fremder-worker", "x", &normal)
            .await
            .unwrap()
    );
    assert_eq!(run.task_state(t.id).await, ("running".into(), 1));
    assert!(
        !store::fail(&pool, &t, &run.worker, "kaputt", &normal)
            .await
            .unwrap()
    );
    assert_eq!(run.task_state(t.id).await, ("pending".into(), 1));
    let t = run.claim(TaskKind::Embed, &normal).await.unwrap();
    assert_eq!(t.attempts, 2);
    assert!(
        store::fail(&pool, &t, &run.worker, "kaputt", &normal)
            .await
            .unwrap()
    );
    store::record_failure(&pool, &t, "kaputt").await.unwrap();
    assert_eq!(store::finalize_document(&pool, doc).await.unwrap(), Some(0));
    assert_eq!(run.doc_state(doc).await.0, "indexed");

    // 4. Netzlaufwerk weg: zurückstellen verbraucht keinen Versuch.
    let doc = run.doc("d.pdf").await;
    store::enqueue(&pool, doc, TaskKind::Extract, None, PRIO)
        .await
        .unwrap();
    let t = run.claim(TaskKind::Extract, &normal).await.unwrap();
    store::release(&pool, &t, &run.worker, "NAS weg", Duration::ZERO)
        .await
        .unwrap();
    assert_eq!(run.task_state(t.id).await, ("pending".into(), 0));
    let t = run.claim(TaskKind::Extract, &normal).await.unwrap();
    assert_eq!(t.attempts, 1);

    // 5. OCR-Ergebnis nur speichern, solange die Aufgabe diesem Worker gehört; NUL entfernt.
    let doc = run.doc("e.pdf").await;
    store::enqueue(&pool, doc, TaskKind::OcrPage, Some(1), PRIO)
        .await
        .unwrap();
    let t = run.claim(TaskKind::OcrPage, &normal).await.unwrap();
    let chunk = |text: &str| Chunk {
        page: Some(1),
        text: text.into(),
    };
    assert!(
        store::replace_page_chunks(&pool, &t, &run.worker, 1, &[chunk("neu\0er Text")])
            .await
            .unwrap()
    );
    assert_eq!(run.chunks(doc).await, ["neuer Text"]);
    assert!(
        !store::replace_page_chunks(&pool, &t, "fremder-worker", 1, &[chunk("veraltet")])
            .await
            .unwrap()
    );
    store::complete(&pool, t.id, "fremder-worker")
        .await
        .unwrap();
    assert_eq!(run.task_state(t.id).await.0, "running");
    store::complete(&pool, t.id, &run.worker).await.unwrap();
    assert_eq!(run.task_state(t.id).await.0, "done");
    assert!(
        !store::replace_page_chunks(&pool, &t, &run.worker, 1, &[chunk("veraltet")])
            .await
            .unwrap()
    );
    assert_eq!(run.chunks(doc).await, ["neuer Text"]);
    assert_eq!(store::finalize_document(&pool, doc).await.unwrap(), Some(0));

    // 6. Scan löscht das Dokument, während das OCR-Ergebnis geschrieben wird: Die OCR muss erst
    // das Dokument sperren und darf die Aufgabe nicht vorher halten (sonst Deadlock mit der
    // Kaskade von `DELETE FROM document`).
    let doc = run.doc("f.pdf").await;
    store::enqueue(&pool, doc, TaskKind::OcrPage, Some(1), PRIO)
        .await
        .unwrap();
    let t = run.claim(TaskKind::OcrPage, &normal).await.unwrap();
    let mut scan = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM document WHERE id = $1 FOR UPDATE")
        .bind(doc)
        .execute(&mut *scan)
        .await
        .unwrap();
    let ocr = tokio::spawn({
        let (pool, t, worker) = (pool.clone(), t.clone(), run.worker.clone());
        async move {
            let chunk = Chunk {
                page: Some(1),
                text: "zu spät".into(),
            };
            store::replace_page_chunks(&pool, &t, &worker, 1, &[chunk]).await
        }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    sqlx::query("SELECT 1 FROM index_task WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(t.id)
        .execute(&mut *scan)
        .await
        .expect("OCR hält die Aufgabe, bevor sie das Dokument sperrt");
    sqlx::query("DELETE FROM document WHERE id = $1")
        .bind(doc)
        .execute(&mut *scan)
        .await
        .unwrap();
    scan.commit().await.unwrap();
    assert!(!ocr.await.unwrap().unwrap(), "Dokument gelöscht: verwerfen");

    sqlx::query("DELETE FROM document WHERE rel_path LIKE $1")
        .bind(format!("queue-test/{}/%", run.id))
        .execute(&pool)
        .await
        .unwrap();
}
