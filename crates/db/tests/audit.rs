//! Audit-Log. Läuft nur mit `GALA_TEST_DATABASE_URL` (Wegwerf-Datenbank, wird migriert).

use uuid::Uuid;

#[tokio::test]
async fn recent_keeps_entries_of_deleted_users() {
    let Ok(url) = std::env::var("GALA_TEST_DATABASE_URL") else {
        return;
    };
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    let id = Uuid::new_v4().simple().to_string();
    let user = db::users::create(&pool, &format!("audit-{id}"), "x", "kalkulator")
        .await
        .unwrap();
    let action = format!("test.{id}");
    db::audit::record(&pool, Some(user.id), &action, serde_json::json!({ "n": 1 })).await;
    db::audit::record(&pool, None, &action, serde_json::json!({ "n": 2 })).await;

    let mine = |entries: Vec<db::audit::AuditEntry>| {
        entries
            .into_iter()
            .filter(|e| e.action == action)
            .collect::<Vec<_>>()
    };
    let e = mine(db::audit::recent(&pool, 1000).await.unwrap());
    assert_eq!(e.len(), 2);
    // neueste zuerst
    assert_eq!(e[0].detail["n"], 2);
    assert_eq!(e[1].username.as_deref(), Some(user.username.as_str()));

    sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(user.id)
        .execute(&pool)
        .await
        .unwrap();
    let e = mine(db::audit::recent(&pool, 1000).await.unwrap());
    assert_eq!(e.len(), 2, "Einträge bleiben nach dem Löschen des Nutzers");
    assert_eq!(e[1].user_id, Some(user.id));
    assert_eq!(e[1].username, None);
    assert_eq!(e[0].user_id, None);

    assert!(db::audit::recent(&pool, 1).await.unwrap().len() <= 1);
}
