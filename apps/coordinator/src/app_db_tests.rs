//! Router-Tests mit echter Datenbank (`GALA_TEST_DATABASE_URL`, sonst übersprungen).
//!
//! Die Tabelle `setting` (Wartungsmodus!) liegt je Test in einem eigenen Schema, damit parallel
//! laufende Tests anderer nichts davon merken; Nutzer und Sitzungen liegen in `public` mit
//! eindeutigen Namen.

use api_types::client::{ApiError, HealthResponse, UserInfo};
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::{Duration, Utc};
use db::PgPool;
use sqlx::AssertSqlSafe;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;
use uuid::Uuid;

use super::public_router;
use crate::auth;
use crate::config::Config;
use crate::state::AppState;

struct TestDb {
    /// Verbindung mit `search_path = <schema>, public`.
    pool: PgPool,
    main: PgPool,
    schema: String,
    dir: std::path::PathBuf,
    users: Vec<Uuid>,
}

async fn test_db() -> Option<TestDb> {
    let url = std::env::var("GALA_TEST_DATABASE_URL").ok()?;
    let main = db::connect(&url).await.unwrap();
    db::migrate(&main).await.unwrap();
    let schema = format!("t_{}", Uuid::new_v4().simple());
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.setting (LIKE public.setting INCLUDING ALL)"),
    ] {
        sqlx::query(AssertSqlSafe(sql))
            .execute(&main)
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
    let dir = std::env::temp_dir().join(format!("gala-coord-dbt-{schema}"));
    std::fs::create_dir_all(&dir).unwrap();
    Some(TestDb {
        pool,
        main,
        schema,
        dir,
        users: Vec::new(),
    })
}

impl TestDb {
    fn app(&self) -> Router {
        public_router(AppState::new(
            self.pool.clone(),
            Config::for_tests(&self.dir),
        ))
    }

    /// Nutzer mit gültiger Sitzung; liefert (Nutzer-ID, Token).
    async fn login(&mut self, role: &str, kind: &str) -> (Uuid, String) {
        let name = format!("rt-{}", Uuid::new_v4().simple());
        let user = db::users::create(&self.pool, &name, "x", role)
            .await
            .unwrap();
        self.users.push(user.id);
        let token = auth::new_token();
        db::sessions::create(
            &self.pool,
            &auth::hash_token(&token),
            user.id,
            kind,
            None,
            Utc::now() + Duration::hours(1),
        )
        .await
        .unwrap();
        (user.id, token)
    }

    async fn set_maintenance(&self, enabled: bool) {
        let m = db::settings::Maintenance {
            enabled,
            message: enabled.then(|| "Test-Wartung".into()),
            since: None,
        };
        db::settings::set_maintenance(&self.pool, &m, None)
            .await
            .unwrap();
    }

    async fn cleanup(self) {
        sqlx::query("DELETE FROM app_user WHERE id = ANY($1)")
            .bind(&self.users)
            .execute(&self.main)
            .await
            .unwrap();
        self.pool.close().await;
        sqlx::query(AssertSqlSafe(format!(
            "DROP SCHEMA {} CASCADE",
            self.schema
        )))
        .execute(&self.main)
        .await
        .unwrap();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn call(app: Router, req: Request<Body>) -> (StatusCode, HeaderMap, String) {
    let resp = app.oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    (
        parts.status,
        parts.headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

fn get(path: &str, token: Option<&str>) -> Request<Body> {
    let mut b = Request::get(path);
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    b.body(Body::empty()).unwrap()
}

/// POST eines Admin-Formulars mit Sitzungs-Cookie und passendem Origin.
fn admin_post(path: &str, cookie: &str, body: &str) -> Request<Body> {
    Request::post(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("origin", "https://gala.test")
        .header(header::COOKIE, format!("gala_admin={cookie}"))
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn maintenance_blocks_api_except_health_auth_and_updates() {
    let Some(mut t) = test_db().await else {
        return;
    };
    let (user, token) = t.login("kalkulator", "desktop").await;
    t.set_maintenance(true).await;

    let (status, _, body) = call(t.app(), get("/api/v1/me", Some(&token))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let e: ApiError = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("maintenance", "Test-Wartung")
    );

    let (status, _, body) = call(t.app(), get("/api/v1/health", None)).await;
    assert_eq!(status, StatusCode::OK);
    let h: HealthResponse = serde_json::from_str(&body).unwrap();
    assert!(h.maintenance.enabled);

    let login = Request::post("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(format!(
            r#"{{"username":"rt-unbekannt-{}","password":"falsch"}}"#,
            Uuid::new_v4().simple()
        )))
        .unwrap();
    let (status, _, _) = call(t.app(), login).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, _) = call(t.app(), get("/api/v1/updates/windows/x86_64/0.0.1", None)).await;
    assert!(
        matches!(status, StatusCode::OK | StatusCode::NO_CONTENT),
        "{status}"
    );

    let logout = Request::post("/api/v1/auth/logout")
        .header(header::AUTHORIZATION, "Bearer gibtsnicht")
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = call(t.app(), logout).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Wartungsmodus aus: dieselbe Anfrage geht durch.
    t.set_maintenance(false).await;
    let (status, _, body) = call(t.app(), get("/api/v1/me", Some(&token))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let me: UserInfo = serde_json::from_str(&body).unwrap();
    assert_eq!(me.id, user);

    t.cleanup().await;
}

#[tokio::test]
async fn update_ends_only_maintenance_it_turned_on() {
    let Some(mut t) = test_db().await else {
        return;
    };
    let (_, cookie) = t.login("admin", "web").await;
    let request_file = t.dir.join("state").join(crate::server_update::REQUEST_FILE);
    let requested_maintenance = || {
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&request_file).unwrap()).unwrap();
        v["maintenance"].as_bool().unwrap()
    };

    // Vorher von Hand eingeschaltet: das Update darf ihn am Ende nicht beenden.
    t.set_maintenance(true).await;
    let (status, headers, _) = call(
        t.app(),
        admin_post("/admin/update", &cookie, "git_ref=main&maintenance=true"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        headers[header::LOCATION]
            .to_str()
            .unwrap()
            .starts_with("/admin?msg=")
    );
    assert!(!requested_maintenance());
    assert!(
        db::settings::get_maintenance(&t.pool)
            .await
            .unwrap()
            .enabled
    );

    // Vom Update selbst eingeschaltet: update.sh soll ihn beenden.
    std::fs::remove_file(&request_file).unwrap();
    t.set_maintenance(false).await;
    let (status, _, _) = call(
        t.app(),
        admin_post("/admin/update", &cookie, "git_ref=main&maintenance=true"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(requested_maintenance());
    assert!(
        db::settings::get_maintenance(&t.pool)
            .await
            .unwrap()
            .enabled
    );

    t.cleanup().await;
}

async fn setting_audits(main: &PgPool, admin: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE user_id = $1 AND action = 'setting.set'",
    )
    .bind(admin)
    .fetch_one(main)
    .await
    .unwrap()
}

#[tokio::test]
async fn settings_form_validates_saves_and_audits() {
    let Some(mut t) = test_db().await else {
        return;
    };
    let (admin, cookie) = t.login("admin", "web").await;
    let text = |key: &'static str| {
        let pool = t.pool.clone();
        async move {
            db::settings::get_raw(&pool, key)
                .await
                .unwrap()
                .and_then(|v| v.as_str().map(str::to_string))
        }
    };

    // Ungültige Version: nichts wird gespeichert.
    let (status, headers, _) = call(
        t.app(),
        admin_post(
            "/admin/settings",
            &cookie,
            "bidder_name=Muster&min_client_version=v1",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(headers[header::LOCATION].to_str().unwrap().contains("err="));
    assert_eq!(text("bidder_name").await, None);

    let (status, headers, _) = call(
        t.app(),
        admin_post(
            "/admin/settings",
            &cookie,
            "bidder_name=+Muster+GaLaBau+GmbH+&min_client_version=0.1.6",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(headers[header::LOCATION].to_str().unwrap().contains("msg="));
    assert_eq!(
        text("bidder_name").await.as_deref(),
        Some("Muster GaLaBau GmbH")
    );
    assert_eq!(text("min_client_version").await.as_deref(), Some("0.1.6"));

    // Die App sieht die Mindestversion im Health-Endpunkt.
    let (_, _, body) = call(t.app(), get("/api/v1/health", None)).await;
    let h: HealthResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(h.min_client_version.as_deref(), Some("0.1.6"));

    // Nur Geänderte landen im Audit-Log: erst 2, nach dem Leeren der Version 3 Einträge.
    assert_eq!(setting_audits(&t.main, admin).await, 2);
    call(
        t.app(),
        admin_post(
            "/admin/settings",
            &cookie,
            "bidder_name=Muster+GaLaBau+GmbH&min_client_version=",
        ),
    )
    .await;
    assert_eq!(setting_audits(&t.main, admin).await, 3);
    let (_, _, body) = call(t.app(), get("/api/v1/health", None)).await;
    let h: HealthResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(h.min_client_version, None);

    sqlx::query("DELETE FROM audit_log WHERE user_id = $1")
        .bind(admin)
        .execute(&t.main)
        .await
        .unwrap();
    t.cleanup().await;
}
