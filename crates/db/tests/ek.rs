//! Einkaufspreise. Läuft nur mit `GALA_TEST_DATABASE_URL` (Wegwerf-Datenbank, wird migriert).
//! Die Belege dieses Tests liegen in der Zukunft (mtime ab 2998), damit `next_candidate`
//! (neueste zuerst) sie vor allen anderen findet.

use chrono::NaiveDate;
use db::ek::{Candidate, EkRow};
use sqlx::PgPool;
use uuid::Uuid;

async fn doc(pool: &PgPool, rel_path: &str, kind: &str, status: &str, mtime: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO document (rel_path, size, mtime, sha256, kind, status) \
         VALUES ($1, 1, $2::timestamptz, 'v1', $3, $4) RETURNING id",
    )
    .bind(rel_path)
    .bind(mtime)
    .bind(kind)
    .bind(status)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn row(bezeichnung: &str, ep: &str) -> EkRow {
    EkRow {
        bezeichnung: bezeichnung.into(),
        menge: Some("12".into()),
        einheit: Some("m".into()),
        ep: ep.into(),
    }
}

#[tokio::test]
async fn candidates_store_similar_and_stats() {
    let Ok(url) = std::env::var("GALA_TEST_DATABASE_URL") else {
        return;
    };
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    let base = format!("test-ek-{}", Uuid::new_v4().simple());
    let lief = format!("{base}/Lieferanten");
    let a = doc(
        &pool,
        &format!("{lief}/Angebot Holz.pdf"),
        "pdf",
        "indexed",
        "2999-01-01",
    )
    .await;
    // Ausgeschlossen, obwohl neuer: Lieferschein, kein Lieferantenordner, nicht indiziert, kein PDF.
    let excluded = [
        doc(
            &pool,
            &format!("{lief}/Lieferschein Angebot.pdf"),
            "pdf",
            "indexed",
            "3000-01-01",
        )
        .await,
        doc(
            &pool,
            &format!("{base}/Kunden/Angebot.pdf"),
            "pdf",
            "indexed",
            "3000-01-01",
        )
        .await,
        doc(
            &pool,
            &format!("{lief}/Angebot neu.pdf"),
            "pdf",
            "new",
            "3000-01-01",
        )
        .await,
        doc(
            &pool,
            &format!("{lief}/Angebot.xlsx"),
            "xlsx",
            "indexed",
            "3000-01-01",
        )
        .await,
        doc(
            &pool,
            &format!("{lief}/Rechnung.pdf"),
            "pdf",
            "indexed",
            "3000-01-01",
        )
        .await,
    ];
    sqlx::query(
        "INSERT INTO chunk (document_id, page, ord, text) VALUES ($1, 1, 1, 'Zweite'), ($1, 1, 0, 'Erste Zeile')",
    )
    .bind(a)
    .execute(&pool)
    .await
    .unwrap();

    let c = db::ek::next_candidate(&pool, 1000).await.unwrap().unwrap();
    assert_eq!(c.id, a, "{}", c.rel_path);
    assert_eq!(c.text, "Erste Zeile\n\nZweite");
    assert_eq!(c.sha256, "v1");
    // Text wird gekürzt
    let short = db::ek::next_candidate(&pool, 5).await.unwrap().unwrap();
    assert_eq!(short.text, "Erste");

    let before = db::ek::stats(&pool).await.unwrap();
    assert!(before.1 >= 1, "{before:?}");

    let datum = NaiveDate::from_ymd_opt(2025, 5, 1);
    db::ek::store(
        &pool,
        &c,
        "Holz Walter",
        datum,
        &[
            row("Lärchenholz Brett 24x140", "4.25"),
            row("Pflanzerde Sack 40 l", "3.9"),
        ],
        None,
    )
    .await
    .unwrap();
    // Gelesen: kein Kandidat mehr (andere Kandidaten der Datenbank sind älter).
    let next = db::ek::next_candidate(&pool, 1000).await.unwrap();
    assert_ne!(next.map(|c| c.id), Some(a));
    let after = db::ek::stats(&pool).await.unwrap();
    assert!(after.0 >= 1 && after.2 >= 2, "{after:?}");
    let (prices, error): (i32, Option<String>) =
        sqlx::query_as("SELECT prices, error FROM ek_scan WHERE document_id = $1")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((prices, error), (2, None));

    // Älterer Beleg mit gleichem Artikel, Preis und Lieferanten: zählt einmal (der neueste).
    let older = doc(
        &pool,
        &format!("{lief}/AB 2024.pdf"),
        "pdf",
        "indexed",
        "2998-01-01",
    )
    .await;
    let older_c = Candidate {
        id: older,
        rel_path: String::new(),
        sha256: "v1".into(),
        mtime: chrono::Utc::now(),
        text: String::new(),
    };
    db::ek::store(
        &pool,
        &older_c,
        "Holz Walter",
        NaiveDate::from_ymd_opt(2024, 1, 1),
        &[row("Lärchenholz Brett 24x140", "4.25")],
        None,
    )
    .await
    .unwrap();
    let hits = db::ek::similar(
        &pool,
        &["Lärchenholz Brett 24x140 mm".into(), "xyzzy qwertz".into()],
        5,
    )
    .await
    .unwrap();
    let mine: Vec<_> = hits
        .iter()
        .filter(|h| h.rel_path.starts_with(&base))
        .collect();
    let larch: Vec<_> = mine
        .iter()
        .filter(|h| h.bezeichnung == "Lärchenholz Brett 24x140")
        .collect();
    assert_eq!(larch.len(), 1, "{mine:?}");
    let h = larch[0];
    assert_eq!(
        (h.query_idx, h.ep.as_str(), h.lieferant.as_str()),
        (1, "4.25", "Holz Walter")
    );
    assert_eq!(h.belegdatum, datum);
    assert_eq!(h.einheit.as_deref(), Some("m"));
    assert!(h.similarity >= 0.3);
    assert!(mine.iter().all(|h| h.query_idx == 1), "{mine:?}");

    // Neue Dateifassung: wieder Kandidat. Fehler beim Lesen ersetzt die alten Preise.
    sqlx::query("UPDATE document SET sha256 = 'v2' WHERE id = $1")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    let again = db::ek::next_candidate(&pool, 1000).await.unwrap().unwrap();
    assert_eq!((again.id, again.sha256.as_str()), (a, "v2"));
    db::ek::store(&pool, &again, "", None, &[], Some("kein Text"))
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM ek_price WHERE document_id = $1")
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    let (sha, error): (String, Option<String>) =
        sqlx::query_as("SELECT sha256, error FROM ek_scan WHERE document_id = $1")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((sha.as_str(), error.as_deref()), ("v2", Some("kein Text")));
    assert_ne!(
        db::ek::next_candidate(&pool, 1000)
            .await
            .unwrap()
            .map(|c| c.id),
        Some(a)
    );

    let all: Vec<Uuid> = [a, older].into_iter().chain(excluded).collect();
    sqlx::query("DELETE FROM document WHERE id = ANY($1)")
        .bind(&all)
        .execute(&pool)
        .await
        .unwrap();
}
