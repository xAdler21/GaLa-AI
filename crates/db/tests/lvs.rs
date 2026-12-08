//! Läuft nur mit `GALA_TEST_DATABASE_URL` (leere Wegwerf-Datenbank, wird migriert).

use db::lvs::{LvStats, NewLv};

#[tokio::test]
async fn lv_roundtrip() {
    let Ok(url) = std::env::var("GALA_TEST_DATABASE_URL") else {
        return;
    };
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    let user: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO app_user (username, pw_hash, role) VALUES ('lv-test-' || gen_random_uuid(), 'x', 'kalkulator') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let stats = |n| LvStats {
        positions: 3,
        priced: n,
        total: "12.50".into(),
    };
    let id = db::lvs::insert(
        &pool,
        NewLv {
            name: "Kita",
            format: "D83",
            file_name: "kita.d83",
            original: b"00 original",
            lv: serde_json::json!({"name": "Kita"}),
            warnings: serde_json::json!(["w"]),
            stats: stats(0),
            created_by: user,
            project_id: None,
        },
    )
    .await
    .unwrap();
    let full = db::lvs::get(&pool, id).await.unwrap().unwrap();
    assert_eq!(full.original, b"00 original");
    assert_eq!(full.row.revision, 1);
    assert!(full.row.created_by.unwrap().starts_with("lv-test-"));
    assert!(
        db::lvs::list(&pool, &Default::default())
            .await
            .unwrap()
            .iter()
            .any(|r| r.id == id)
    );

    let rev = db::lvs::update(
        &pool,
        id,
        1,
        serde_json::json!({"name": "Kita 2"}),
        stats(2),
    )
    .await
    .unwrap();
    assert_eq!(rev, Some(2));
    // Veraltete Revision: kein Speichern.
    let stale = db::lvs::update(&pool, id, 1, serde_json::json!({}), stats(3))
        .await
        .unwrap();
    assert_eq!(stale, None);
    let full = db::lvs::get(&pool, id).await.unwrap().unwrap();
    assert_eq!(
        (full.row.priced, full.lv["name"].as_str()),
        (2, Some("Kita 2"))
    );

    assert!(db::lvs::delete(&pool, id).await.unwrap());
    assert!(!db::lvs::delete(&pool, id).await.unwrap());
    sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn price_history_similar() {
    let Ok(url) = std::env::var("GALA_TEST_DATABASE_URL") else {
        return;
    };
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    let doc: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO document (rel_path, size, mtime, sha256, kind) \
         VALUES ('test/' || gen_random_uuid() || '.d84', 1, now(), 'x', 'gaeb') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO price_ref (document_id, phase, lv_name, oz, kurztext, einheit, ep) VALUES \
         ($1, 84, 'Kita', '01.0010', 'Betonpflaster 8 cm verlegen', 'm2', 45.5), \
         ($1, 84, 'Kita', '01.0011', 'Betonpflaster 8 cm verlegen', 'm2', 45.5), \
         ($1, 84, 'Kita', '01.0020', 'Rasen ansäen', 'm2', 3.2)",
    )
    .bind(doc)
    .execute(&pool)
    .await
    .unwrap();
    let hits = db::prices::similar(
        &pool,
        &[
            "Betonpflaster verlegen, 8 cm".into(),
            "Baum pflanzen".into(),
        ],
        5,
        None,
    )
    .await
    .unwrap();
    assert!(
        hits.iter().any(|h| h.query_idx == 1 && h.ep == "45.5"),
        "{hits:?}"
    );
    // Gleicher Kurztext zum gleichen Preis zählt einmal.
    assert_eq!(
        hits.iter()
            .filter(|h| h.query_idx == 1 && h.kurztext == "Betonpflaster 8 cm verlegen")
            .count(),
        1,
        "{hits:?}"
    );
    assert!(hits.iter().all(|h| h.query_idx != 2 || h.similarity >= 0.3));
    let (n, docs) = db::prices::stats(&pool).await.unwrap();
    assert!(n >= 2 && docs >= 1);
    sqlx::query("DELETE FROM document WHERE id = $1")
        .bind(doc)
        .execute(&pool)
        .await
        .unwrap();
}

/// Eigene Angebote in der Historie: nur mit Status abgegeben/beauftragt/verloren, nie als
/// Vorschlag für sich selbst, mit Angebotsdatum und Status.
#[tokio::test]
async fn offers_feed_price_history() {
    let Ok(url) = std::env::var("GALA_TEST_DATABASE_URL") else {
        return;
    };
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    let user: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO app_user (username, pw_hash, role) VALUES ('lv-test-' || gen_random_uuid(), 'x', 'kalkulator') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let marker = uuid::Uuid::new_v4().simple().to_string();
    let kurz = format!("Zierkies {marker} liefern und einbauen");
    let new_lv = |name: &'static str| NewLv {
        name,
        format: "X83",
        file_name: "x.x83",
        original: b"x",
        lv: serde_json::json!({}),
        warnings: serde_json::json!([]),
        stats: LvStats {
            positions: 1,
            priced: 1,
            total: "0".into(),
        },
        created_by: user,
        project_id: None,
    };
    let a = db::lvs::insert(&pool, new_lv("Angebot A")).await.unwrap();
    let b = db::lvs::insert(&pool, new_lv("Angebot B")).await.unwrap();
    let rows = |ep: &str| {
        vec![db::prices::OfferPrice {
            oz: "01.0010".into(),
            kurztext: kurz.clone(),
            langtext: "Körnung 8/16".into(),
            menge: Some("12".into()),
            einheit: Some("t".into()),
            ep: ep.into(),
        }]
    };
    let set_status = |id, status: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "UPDATE lv SET status = $2, submitted_at = '2026-03-02 08:00+00' WHERE id = $1",
            )
            .bind(id)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    // Entwurf: nichts in der Historie, auch wenn Zeilen geliefert würden.
    assert_eq!(
        db::prices::sync_offer(&pool, a, |_| rows("80"))
            .await
            .unwrap(),
        0
    );
    set_status(a, "abgegeben").await;
    assert!(
        db::prices::offers_missing(&pool)
            .await
            .unwrap()
            .contains(&a)
    );
    assert_eq!(
        db::prices::sync_offer(&pool, a, |_| rows("80"))
            .await
            .unwrap(),
        1
    );
    assert!(
        !db::prices::offers_missing(&pool)
            .await
            .unwrap()
            .contains(&a)
    );
    // Erneuter Abgleich ersetzt statt zu verdoppeln.
    assert_eq!(
        db::prices::sync_offer(&pool, a, |_| rows("82.5"))
            .await
            .unwrap(),
        1
    );

    let q = [kurz.clone()];
    let hits = db::prices::similar(&pool, &q, 10, Some(b)).await.unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    let h = &hits[0];
    assert_eq!((h.ep.as_str(), h.phase), ("82.5", 84));
    assert_eq!(h.own_status.as_deref(), Some("abgegeben"));
    assert_eq!(h.rel_path, "");
    assert_eq!(h.mtime.date_naive().to_string(), "2026-03-02");
    // Das Angebot schlägt sich nicht selbst vor.
    assert!(
        db::prices::similar(&pool, &q, 10, Some(a))
            .await
            .unwrap()
            .is_empty()
    );
    let found = db::prices::search(&pool, &marker, 10).await.unwrap();
    assert_eq!(found.len(), 1);

    let hist = db::prices::history(&pool).await.unwrap();
    let mine: Vec<_> = hist.iter().filter(|r| r.kurztext == kurz).collect();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].grp, a.to_string());
    assert_eq!(mine[0].datum.to_string(), "2026-03-02");

    // Beauftragt: Phase 86. Zurückgezogen: raus aus der Historie.
    set_status(a, "beauftragt").await;
    db::prices::sync_offer(&pool, a, |_| rows("82.5"))
        .await
        .unwrap();
    let hits = db::prices::similar(&pool, &q, 10, None).await.unwrap();
    assert_eq!(hits[0].phase, 86);
    set_status(a, "zurueckgezogen").await;
    assert_eq!(
        db::prices::sync_offer(&pool, a, |_| rows("82.5"))
            .await
            .unwrap(),
        0
    );
    assert!(
        db::prices::similar(&pool, &q, 10, None)
            .await
            .unwrap()
            .is_empty()
    );

    // Löschen des Angebots nimmt die Zeilen mit.
    set_status(b, "verloren").await;
    db::prices::sync_offer(&pool, b, |_| rows("70"))
        .await
        .unwrap();
    assert!(db::lvs::delete(&pool, b).await.unwrap());
    assert!(
        db::prices::similar(&pool, &q, 10, None)
            .await
            .unwrap()
            .is_empty()
    );
    db::lvs::delete(&pool, a).await.unwrap();
    sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
}
