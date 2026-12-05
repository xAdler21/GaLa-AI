//! Sitzungen und Nutzer. Läuft nur mit `GALA_TEST_DATABASE_URL` (Wegwerf-Datenbank, wird
//! migriert); eindeutige Testdaten, andere Tests laufen parallel.

use chrono::{Duration, Utc};
use db::users::SetDisabled;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

async fn pool() -> Option<(PgPool, String)> {
    let url = std::env::var("GALA_TEST_DATABASE_URL").ok()?;
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    Some((pool, url))
}

async fn session_count(pool: &PgPool, user: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM session WHERE user_id = $1")
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn find_valid_checks_expiry_kind_and_disabled_user() {
    let Some((pool, _)) = pool().await else {
        return;
    };
    let name = format!("sess-{}", Uuid::new_v4().simple());
    let user = db::users::create(&pool, &name, "x", "kalkulator")
        .await
        .unwrap();
    let tok = |s: &str| format!("{s}-{}", user.id).into_bytes();
    let create = |t: Vec<u8>, kind: &'static str, hours: i64| {
        let pool = pool.clone();
        async move {
            db::sessions::create(
                &pool,
                &t,
                user.id,
                kind,
                Some("Test-PC"),
                Utc::now() + Duration::hours(hours),
            )
            .await
            .unwrap();
        }
    };
    create(tok("desk"), "desktop", 1).await;
    create(tok("alt"), "desktop", -1).await;
    create(tok("web"), "web", 1).await;

    let s = db::sessions::find_valid(&pool, &tok("desk"), "desktop")
        .await
        .unwrap()
        .expect("gültige Sitzung");
    assert_eq!(
        (
            s.user_id,
            s.username.as_str(),
            s.role.as_str(),
            s.kind.as_str()
        ),
        (user.id, name.as_str(), "kalkulator", "desktop")
    );
    // falsche Art, abgelaufen, unbekannt
    assert!(
        db::sessions::find_valid(&pool, &tok("desk"), "web")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::sessions::find_valid(&pool, &tok("alt"), "desktop")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::sessions::find_valid(&pool, &tok("nix"), "desktop")
            .await
            .unwrap()
            .is_none()
    );

    // last_seen wird beim Finden erneuert (höchstens einmal je Minute)
    sqlx::query("UPDATE session SET last_seen = now() - interval '1 hour' WHERE token_hash = $1")
        .bind(tok("web"))
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        db::sessions::find_valid(&pool, &tok("web"), "web")
            .await
            .unwrap()
            .is_some()
    );
    let fresh: bool = sqlx::query_scalar(
        "SELECT last_seen > now() - interval '1 minute' FROM session WHERE token_hash = $1",
    )
    .bind(tok("web"))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(fresh);

    // Abgelaufene Sitzungen werden aufgeräumt.
    assert!(db::sessions::delete_expired(&pool).await.unwrap() >= 1);
    assert_eq!(session_count(&pool, user.id).await, 2);

    // Gesperrter Nutzer: keine gültige Sitzung mehr, und alle Sitzungen sind gelöscht.
    assert_eq!(
        db::users::set_disabled(&pool, user.id, true).await.unwrap(),
        SetDisabled::Changed
    );
    assert!(
        db::sessions::find_valid(&pool, &tok("web"), "web")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(session_count(&pool, user.id).await, 0);

    // Eine Sitzung eines gesperrten Nutzers (z. B. Altbestand) gilt nicht.
    create(tok("gesperrt"), "desktop", 1).await;
    assert!(
        db::sessions::find_valid(&pool, &tok("gesperrt"), "desktop")
            .await
            .unwrap()
            .is_none()
    );

    // Entsperren und Passwortwechsel: der Wechsel beendet alle Sitzungen.
    assert_eq!(
        db::users::set_disabled(&pool, user.id, false)
            .await
            .unwrap(),
        SetDisabled::Changed
    );
    assert!(
        db::sessions::find_valid(&pool, &tok("gesperrt"), "desktop")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        db::users::set_password_by_id(&pool, user.id, "neu")
            .await
            .unwrap()
    );
    assert_eq!(session_count(&pool, user.id).await, 0);
    assert!(
        db::users::set_password_by_username(&pool, &name, "neu2")
            .await
            .unwrap()
    );
    assert!(
        !db::users::set_password_by_username(&pool, &format!("{name}-gibtsnicht"), "x")
            .await
            .unwrap()
    );
    let u = db::users::find_by_id(&pool, user.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(u.pw_hash, "neu2");

    // Abmelden löscht genau diese Sitzung.
    create(tok("weg"), "desktop", 1).await;
    db::sessions::delete(&pool, &tok("weg")).await.unwrap();
    assert_eq!(session_count(&pool, user.id).await, 0);

    assert_eq!(
        db::users::set_disabled(&pool, Uuid::new_v4(), true)
            .await
            .unwrap(),
        SetDisabled::NotFound
    );
    sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(user.id)
        .execute(&pool)
        .await
        .unwrap();
}

/// Pool, dessen `app_user` und `session` in einem eigenen, leeren Schema liegen: dort gibt es
/// nur die Admins dieses Tests (in `public` legen andere Tests eigene an).
async fn isolated(url: &str, main: &PgPool) -> (PgPool, String) {
    let schema = format!("t_{}", Uuid::new_v4().simple());
    let mut stmts = vec![format!("CREATE SCHEMA {schema}")];
    for t in ["app_user", "session"] {
        stmts.push(format!(
            "CREATE TABLE {schema}.{t} (LIKE public.{t} INCLUDING ALL)"
        ));
    }
    for s in stmts {
        sqlx::query(sqlx::AssertSqlSafe(s))
            .execute(main)
            .await
            .unwrap();
    }
    let opts: PgConnectOptions = url.parse().unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(opts.options([("search_path", format!("{schema},public"))]))
        .await
        .unwrap();
    let current: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(current, schema, "search_path greift nicht");
    (pool, schema)
}

#[tokio::test]
async fn two_admins_cannot_disable_each_other_concurrently() {
    let Some((main, url)) = pool().await else {
        return;
    };
    let (pool, schema) = isolated(&url, &main).await;
    for round in 0..5 {
        let a = db::users::create(&pool, &format!("a{round}"), "x", "admin")
            .await
            .unwrap();
        let b = db::users::create(&pool, &format!("b{round}"), "x", "admin")
            .await
            .unwrap();
        // Ein Kalkulator zählt nicht als Admin.
        db::users::create(&pool, &format!("k{round}"), "x", "kalkulator")
            .await
            .unwrap();
        let (ra, rb) = tokio::join!(
            db::users::set_disabled(&pool, a.id, true),
            db::users::set_disabled(&pool, b.id, true)
        );
        let mut results = [ra.unwrap(), rb.unwrap()];
        results.sort_by_key(|r| *r as u8);
        assert_eq!(
            results,
            [SetDisabled::Changed, SetDisabled::LastAdmin],
            "Runde {round}"
        );
        let active: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM app_user WHERE role = 'admin' AND NOT disabled")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(active.len(), 1, "Runde {round}");
        // Der verbliebene Admin bleibt auch allein nicht sperrbar.
        assert_eq!(
            db::users::set_disabled(&pool, active[0], true)
                .await
                .unwrap(),
            SetDisabled::LastAdmin
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {schema}.app_user"
        )))
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&main)
        .await
        .unwrap();
}
