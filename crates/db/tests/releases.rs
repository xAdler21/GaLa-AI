//! Desktop-Releases. Läuft nur mit `GALA_TEST_DATABASE_URL` (Wegwerf-Datenbank, wird migriert).

use db::releases::NewRelease;
use uuid::Uuid;

#[tokio::test]
async fn release_lifecycle() {
    let Ok(url) = std::env::var("GALA_TEST_DATABASE_URL") else {
        return;
    };
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    let id = Uuid::new_v4().simple().to_string();
    let version = format!("0.0.1-test.{id}");
    // Eigene Plattform: andere Tests sehen die Releases dieses Tests nicht.
    let platform = format!("test-{id}");
    let rec = NewRelease {
        version: &version,
        platform: &platform,
        file_name: "GaLa-AI_setup.exe",
        signature: "SIG",
        notes: "Notizen",
        created_by: Some("test"),
    };
    let rel = db::releases::insert(&pool, &rec).await.unwrap();
    assert!(!rel.published && rel.published_at.is_none());
    assert_eq!(rel.created_by.as_deref(), Some("test"));

    // Version ist eindeutig, auch auf einer anderen Plattform.
    let other_platform = format!("{platform}-2");
    let err = db::releases::insert(
        &pool,
        &NewRelease {
            platform: &other_platform,
            ..rec
        },
    )
    .await
    .unwrap_err();
    assert!(db::is_unique_violation(&err));

    // Entwürfe sind nicht veröffentlicht.
    assert!(
        db::releases::list_published(&pool, &platform)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        db::releases::set_published(&pool, rel.id, true)
            .await
            .unwrap()
    );
    let published = db::releases::list_published(&pool, &platform)
        .await
        .unwrap();
    assert_eq!(published.len(), 1);
    assert!(published[0].published && published[0].published_at.is_some());
    let by_version = db::releases::get_by_version(&pool, &version)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_version.id, rel.id);

    // Zurückziehen löscht published_at.
    assert!(
        db::releases::set_published(&pool, rel.id, false)
            .await
            .unwrap()
    );
    let r = db::releases::get(&pool, rel.id).await.unwrap().unwrap();
    assert!(!r.published && r.published_at.is_none());
    assert!(
        db::releases::list_published(&pool, &platform)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        db::releases::list(&pool)
            .await
            .unwrap()
            .iter()
            .any(|x| x.id == rel.id)
    );

    assert!(db::releases::delete(&pool, rel.id).await.unwrap());
    assert!(!db::releases::delete(&pool, rel.id).await.unwrap());
    assert!(db::releases::get(&pool, rel.id).await.unwrap().is_none());
    assert!(
        !db::releases::set_published(&pool, rel.id, true)
            .await
            .unwrap()
    );
}
