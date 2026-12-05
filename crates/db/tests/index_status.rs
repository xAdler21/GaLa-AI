//! Zustand des Dokumenten-Index (Admin-Panel). Läuft nur mit `GALA_TEST_DATABASE_URL`
//! (Wegwerf-Datenbank, wird migriert). Zähler sind global, deshalb nur Untergrenzen.

use chrono::Utc;
use db::index_status::WorkerBeat;
use uuid::Uuid;

#[tokio::test]
async fn workers_heartbeat_and_prune() {
    let Ok(url) = std::env::var("GALA_TEST_DATABASE_URL") else {
        return;
    };
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    let name = format!("test-worker-{}", Uuid::new_v4().simple());
    let started = Utc::now();
    let beat = |role: &'static str, device: Option<&'static str>| WorkerBeat {
        name: &name,
        role,
        ocr_device: device,
        build_rev: Some("0.1.12"),
        started_at: started,
    };
    db::index_status::worker_heartbeat(&pool, &beat("cpu", None))
        .await
        .unwrap();
    // UPSERT über den Namen
    db::index_status::worker_heartbeat(&pool, &beat("vision", Some("cpu")))
        .await
        .unwrap();
    let workers = db::index_status::workers(&pool).await.unwrap();
    let mine: Vec<_> = workers.iter().filter(|w| w.name == name).collect();
    assert_eq!(mine.len(), 1);
    assert_eq!(
        (
            mine[0].role.as_str(),
            mine[0].ocr_device.as_deref(),
            mine[0].build_rev.as_deref()
        ),
        ("vision", Some("cpu"), Some("0.1.12"))
    );
    assert!(mine[0].last_seen >= mine[0].started_at - chrono::Duration::seconds(5));

    sqlx::query("UPDATE worker_status SET last_seen = now() - interval '10 days' WHERE name = $1")
        .bind(&name)
        .execute(&pool)
        .await
        .unwrap();
    assert!(db::index_status::prune_workers(&pool, 7).await.unwrap() >= 1);
    assert!(
        !db::index_status::workers(&pool)
            .await
            .unwrap()
            .iter()
            .any(|w| w.name == name)
    );
}

#[tokio::test]
async fn task_counts_lists_and_throughput() {
    let Ok(url) = std::env::var("GALA_TEST_DATABASE_URL") else {
        return;
    };
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    let path = format!("test-index-{}/Scan.pdf", Uuid::new_v4().simple());
    let doc: Uuid = sqlx::query_scalar(
        "INSERT INTO document (rel_path, size, mtime, sha256, kind, status) \
         VALUES ($1, 1, now(), 'x', 'pdf', 'indexed') RETURNING id",
    )
    .bind(&path)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chunk (document_id, page, ord, text) VALUES ($1, 1, 0, E'PREIS\\n  ANFRAGE   Holz')",
    )
    .bind(doc)
    .execute(&pool)
    .await
    .unwrap();
    // (Art, Seite, Status, Worker, Fehler, vor Minuten)
    sqlx::query(
        "INSERT INTO index_task (document_id, kind, page, status, worker, error, attempts, updated_at) VALUES \
         ($1, 'extract',  NULL, 'pending', NULL,  NULL,            0, now()), \
         ($1, 'ocr_page', 2,    'running', 'w-1', NULL,            1, now()), \
         ($1, 'embed',    NULL, 'failed',  'w-2', 'kaputt',        3, now()), \
         ($1, 'ocr_page', 1,    'done',    'w-1', NULL,            1, now()), \
         ($1, 'extract',  NULL, 'done',    'w-0', NULL,            1, now() - interval '30 minutes'), \
         ($1, 'ocr_page', 3,    'pending', 'w-1', 'Zeitüberschreitung', 1, now() - interval '1 minute'), \
         ($1, 'ocr_page', 4,    'done',    'w-1', NULL,            1, now() - interval '2 hours')",
    )
    .bind(doc)
    .execute(&pool)
    .await
    .unwrap();

    let counts = db::index_status::open_task_counts(&pool).await.unwrap();
    let count = |kind: &str, status: &str| {
        counts
            .iter()
            .find(|c| c.kind == kind && c.status == status)
            .map_or(0, |c| c.count)
    };
    assert!(count("extract", "pending") >= 1);
    assert!(count("ocr_page", "running") >= 1);
    assert!(count("ocr_page", "pending") >= 1);
    assert!(count("embed", "failed") >= 1);
    assert!(counts.iter().all(|c| c.status != "done"), "{counts:?}");

    let docs = db::index_status::document_counts(&pool).await.unwrap();
    assert!(docs.iter().any(|d| d.status == "indexed" && d.count >= 1));

    let through = db::index_status::throughput(&pool).await.unwrap();
    let t = |kind: &str| through.iter().find(|t| t.kind == kind);
    let ocr = t("ocr_page").unwrap();
    assert!(ocr.last_10m >= 1 && ocr.last_1h >= ocr.last_10m);
    assert!(t("extract").unwrap().last_1h >= 1);

    let mine = |rows: Vec<db::index_status::TaskLine>| {
        rows.into_iter()
            .filter(|r| r.rel_path == path)
            .collect::<Vec<_>>()
    };
    let running = mine(
        db::index_status::running_tasks(&pool, 10_000)
            .await
            .unwrap(),
    );
    assert_eq!(running.len(), 1);
    assert_eq!(
        (
            running[0].kind.as_str(),
            running[0].page,
            running[0].worker.as_deref()
        ),
        ("ocr_page", Some(2), Some("w-1"))
    );
    assert_eq!(running[0].preview, None);

    // Nur die Seite der letzten Stunde, mit zusammengezogenem Text.
    let ocr = mine(db::index_status::recent_ocr(&pool, 10_000).await.unwrap());
    assert_eq!(ocr.len(), 1);
    assert_eq!(ocr[0].page, Some(1));
    assert_eq!(ocr[0].preview.as_deref(), Some("PREIS ANFRAGE Holz"));

    // Fehler: endgültige und solche mit Wiederholung, neueste zuerst.
    let failures = mine(
        db::index_status::recent_failures(&pool, 10_000)
            .await
            .unwrap(),
    );
    let got: Vec<_> = failures
        .iter()
        .map(|f| (f.kind.as_str(), f.status.as_str(), f.error.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            ("embed", "failed", Some("kaputt")),
            ("ocr_page", "pending", Some("Zeitüberschreitung"))
        ]
    );
    assert_eq!(failures[0].attempts, 3);

    sqlx::query("DELETE FROM document WHERE id = $1")
        .bind(doc)
        .execute(&pool)
        .await
        .unwrap();
}
