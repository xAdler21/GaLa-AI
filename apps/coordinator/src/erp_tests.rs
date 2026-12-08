//! HTTP-Tests der Desktop-API mit echter Datenbank (Kunden, Projekte, Angebote,
//! Wiedervorlagen, Startseite, Firmendaten). Laufen nur mit `GALA_TEST_DATABASE_URL`.

use api_types::client::{
    ApiError, BreakdownInput, Company, Customer, CustomerDetail, CustomerInput, CustomerKind,
    Dashboard, FileDownload, Inquiry, InquiryCreate, InquiryDetail, InquiryGroup, InquiryItem,
    InquiryStatus, JobState, LvDetail, LvDuplicateRequest, LvExport, LvImportRequest,
    LvMaterialInput, LvMaterials, LvMetaUpdate, LvStatus, LvSummary, MaterialPrice, MaterialSource,
    PriceEntry, PriceSearch, PriceUpdateRequest, Project, ProjectDetail, ProjectInput,
    ProjectStatus, Reminder, ReminderInput, ReplyUpload, Supplier, SupplierInput, SupplierPrice,
    SupplierPriceInput, SupplierPriceStatus, UserBrief,
};
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::{Duration, Utc};
use lv_model::Decimal;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tower::ServiceExt;
use uuid::Uuid;

use crate::config::Config;
use crate::state::AppState;

const KITA: &[u8] = include_bytes!("../../../crates/gaeb/tests/fixtures/kita.x83");

struct Api {
    app: Router,
    token: String,
    pool: db::PgPool,
    tag: String,
    state: AppState,
}

impl Api {
    /// Router mit echter Datenbank und angemeldetem Nutzer der Rolle `role`.
    async fn new(role: &str) -> Option<Api> {
        let url = std::env::var("GALA_TEST_DATABASE_URL").ok()?;
        let pool = db::connect(&url).await.unwrap();
        db::migrate(&pool).await.unwrap();
        let tag = crate::auth::new_token()[..10].to_string();
        let user = db::users::create(&pool, &format!("erp-{tag}"), "x", role)
            .await
            .unwrap()
            .id;
        let token = crate::auth::new_token();
        db::sessions::create(
            &pool,
            &crate::auth::hash_token(&token),
            user,
            "desktop",
            Some("Test"),
            Utc::now() + Duration::hours(1),
        )
        .await
        .unwrap();
        let dir = std::env::temp_dir().join(format!("gala-erp-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let state = AppState::new(pool.clone(), Config::for_tests(&dir));
        Some(Api {
            app: crate::app::public_router(state.clone()),
            token,
            pool,
            tag,
            state,
        })
    }

    async fn raw(&self, method: Method, path: &str, body: Option<String>) -> (StatusCode, String) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        if body.is_some() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        let req = req.body(body.map_or_else(Body::empty, Body::from)).unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 64 << 20)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Erwartet 200 und liest die Antwort.
    async fn ok<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&impl Serialize>,
    ) -> T {
        let (status, text) = self
            .raw(
                method.clone(),
                path,
                body.map(|b| serde_json::to_string(b).unwrap()),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {text}");
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}: {text}"))
    }

    /// Erwartet einen Fehler mit Status und Code.
    async fn err(
        &self,
        method: Method,
        path: &str,
        body: Option<String>,
        status: StatusCode,
        code: &str,
    ) -> ApiError {
        let (s, text) = self.raw(method.clone(), path, body).await;
        assert_eq!(s, status, "{method} {path}: {text}");
        let e: ApiError = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
        assert_eq!(e.code, code, "{text}");
        e
    }
}

const NONE: Option<&()> = None;

fn customer_input(name: &str) -> CustomerInput {
    CustomerInput {
        kind: CustomerKind::Gewerblich,
        name: name.into(),
        contact: "Frau Huber".into(),
        street: "Hauptstraße 1".into(),
        zip: "93047".into(),
        city: "Regensburg".into(),
        email: "huber@example.de".into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn customers_and_projects_over_http() {
    let Some(api) = Api::new("kalkulator").await else {
        return;
    };
    let t = api.tag.clone();
    let c: Customer = api
        .ok(
            Method::POST,
            "/api/v1/customers",
            Some(&customer_input(&format!("  Huber GmbH {t} "))),
        )
        .await;
    assert_eq!(c.name, format!("Huber GmbH {t}"));
    assert_eq!(c.kind, CustomerKind::Gewerblich);

    // Prüfungen: Name fehlt, E-Mail kaputt, Steuerzeichen.
    for (input, needle) in [
        (customer_input(" "), "Name fehlt"),
        (
            CustomerInput {
                email: "kaputt".into(),
                ..customer_input("X")
            },
            "E-Mail",
        ),
        (
            CustomerInput {
                city: "Re\ngensburg".into(),
                ..customer_input("X")
            },
            "Ort",
        ),
    ] {
        let e = api
            .err(
                Method::POST,
                "/api/v1/customers",
                Some(serde_json::to_string(&input).unwrap()),
                StatusCode::BAD_REQUEST,
                "bad_request",
            )
            .await;
        assert!(e.message.contains(needle), "{}", e.message);
    }
    api.err(
        Method::POST,
        "/api/v1/customers",
        Some("{kaputt".into()),
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;

    let found: Vec<Customer> = api
        .ok(
            Method::GET,
            &format!("/api/v1/customers?q=huber%20gmbh%20{t}"),
            NONE,
        )
        .await;
    assert_eq!(found.iter().map(|c| c.id).collect::<Vec<_>>(), [c.id]);

    // Projekt mit Kunde, Nummer vom Server.
    let p: Project = api
        .ok(
            Method::POST,
            "/api/v1/projects",
            Some(&ProjectInput {
                name: format!("Firmengelände {t}"),
                customer_id: Some(c.id),
                city: "Regensburg".into(),
                ..Default::default()
            }),
        )
        .await;
    assert!(p.nr.starts_with("P-"));
    assert_eq!(p.customer.as_ref().map(|c| c.id), Some(c.id));
    assert_eq!(p.status, ProjectStatus::Anfrage);

    // Ende vor Beginn; unbekannter Kunde.
    let bad = ProjectInput {
        name: "X".into(),
        start_date: chrono::NaiveDate::from_ymd_opt(2026, 6, 2),
        end_date: chrono::NaiveDate::from_ymd_opt(2026, 6, 1),
        ..Default::default()
    };
    api.err(
        Method::POST,
        "/api/v1/projects",
        Some(serde_json::to_string(&bad).unwrap()),
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;
    let bad = ProjectInput {
        name: "X".into(),
        customer_id: Some(Uuid::nil()),
        ..Default::default()
    };
    let e = api
        .err(
            Method::POST,
            "/api/v1/projects",
            Some(serde_json::to_string(&bad).unwrap()),
            StatusCode::BAD_REQUEST,
            "bad_request",
        )
        .await;
    assert!(e.message.contains("Kunde"));

    let filtered: Vec<Project> = api
        .ok(
            Method::GET,
            &format!("/api/v1/projects?customer={}&status=anfrage", c.id),
            NONE,
        )
        .await;
    assert_eq!(filtered.len(), 1);
    api.err(
        Method::GET,
        "/api/v1/projects?status=erfunden",
        None,
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;

    let detail: CustomerDetail = api
        .ok(Method::GET, &format!("/api/v1/customers/{}", c.id), NONE)
        .await;
    assert_eq!(detail.customer.project_count, 1);
    assert_eq!(detail.projects.len(), 1);

    // Kunde mit Projekt: 409 in_use; archivieren geht.
    api.err(
        Method::DELETE,
        &format!("/api/v1/customers/{}", c.id),
        None,
        StatusCode::CONFLICT,
        "in_use",
    )
    .await;
    let archived: Customer = api
        .ok(
            Method::PUT,
            &format!("/api/v1/customers/{}", c.id),
            Some(&CustomerInput {
                archived: true,
                ..customer_input(&c.name)
            }),
        )
        .await;
    assert!(archived.archived);

    // Ungültige oder unbekannte IDs: JSON-Fehler statt Text.
    api.err(
        Method::GET,
        "/api/v1/customers/keine-uuid",
        None,
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;
    api.err(
        Method::GET,
        &format!("/api/v1/projects/{}", Uuid::nil()),
        None,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    api.err(
        Method::GET,
        "/api/v1/lvs/keine-uuid",
        None,
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;

    // Projekt ohne Angebote löschen, dann den Kunden.
    let (s, _) = api
        .raw(Method::DELETE, &format!("/api/v1/projects/{}", p.id), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = api
        .raw(Method::DELETE, &format!("/api/v1/customers/{}", c.id), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn offer_lifecycle_over_http() {
    let Some(api) = Api::new("kalkulator").await else {
        return;
    };
    let t = api.tag.clone();
    let p: Project = api
        .ok(
            Method::POST,
            "/api/v1/projects",
            Some(&ProjectInput {
                name: format!("Kita {t}"),
                ..Default::default()
            }),
        )
        .await;

    // Import direkt ins Projekt.
    let imported: LvDetail = api
        .ok(
            Method::POST,
            "/api/v1/lvs",
            Some(&LvImportRequest {
                file_name: "kita.x83".into(),
                data_base64: B64.encode(KITA),
                project_id: Some(p.id),
            }),
        )
        .await;
    let id = imported.summary.id;
    assert_eq!(imported.summary.status, LvStatus::Entwurf);
    assert_eq!(imported.summary.project.as_ref().map(|r| r.id), Some(p.id));
    let unknown_project = LvImportRequest {
        file_name: "kita.x83".into(),
        data_base64: B64.encode(KITA),
        project_id: Some(Uuid::nil()),
    };
    api.err(
        Method::POST,
        "/api/v1/lvs",
        Some(serde_json::to_string(&unknown_project).unwrap()),
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;

    // Preise setzen: EP wird kaufmännisch auf 3 Stellen gerundet.
    let oz = imported
        .lv
        .positions()
        .find_map(|p| p.oz.value.clone())
        .expect("Position mit OZ");
    let priced: LvDetail = api
        .ok(
            Method::PUT,
            &format!("/api/v1/lvs/{id}/prices"),
            Some(&PriceUpdateRequest {
                revision: imported.summary.revision,
                prices: vec![PriceEntry {
                    oz: oz.clone(),
                    ep: Some("12.3445".parse().unwrap()),
                }],
            }),
        )
        .await;
    let pos = priced
        .lv
        .positions()
        .find(|p| p.oz.value.as_ref() == Some(&oz))
        .unwrap();
    assert_eq!(pos.ep.value, Some("12.345".parse().unwrap()));
    assert_eq!(priced.summary.revision, imported.summary.revision + 1);
    // Veraltete Revision: 409.
    api.err(
        Method::PUT,
        &format!("/api/v1/lvs/{id}/prices"),
        Some(
            serde_json::to_string(&PriceUpdateRequest {
                revision: imported.summary.revision,
                prices: vec![],
            })
            .unwrap(),
        ),
        StatusCode::CONFLICT,
        "conflict",
    )
    .await;

    // Angebotsdaten: Nachlass, Termin; Revision bleibt.
    let due = Utc::now() + Duration::days(5);
    let mut meta = LvMetaUpdate {
        name: format!("Kita {t} Angebot"),
        project_id: Some(p.id),
        status: LvStatus::Entwurf,
        due_at: Some(due),
        discount_pct: "3".parse().unwrap(),
        notes: "Bindefrist beachten".into(),
        assign_offer_nr: false,
    };
    let s: LvSummary = api
        .ok(Method::PUT, &format!("/api/v1/lvs/{id}/meta"), Some(&meta))
        .await;
    assert_eq!(s.discount_pct, Decimal::from(3));
    assert_eq!(s.revision, priced.summary.revision);
    assert!(s.offer_nr.is_none());
    for bad in ["100", "-1"] {
        let mut m = meta.clone();
        m.discount_pct = bad.parse().unwrap();
        api.err(
            Method::PUT,
            &format!("/api/v1/lvs/{id}/meta"),
            Some(serde_json::to_string(&m).unwrap()),
            StatusCode::BAD_REQUEST,
            "bad_request",
        )
        .await;
    }

    // Startseite: Entwurf mit Termin in 5 Tagen ist „bald fällig“.
    let dash: Dashboard = api.ok(Method::GET, "/api/v1/dashboard", NONE).await;
    assert!(dash.due_soon.iter().any(|l| l.id == id));
    assert!(dash.draft_count >= 1);

    // Abgeben: Angebotsnummer, Abgabedatum, Projekt rückt auf „Angebot“.
    meta.status = LvStatus::Abgegeben;
    let s: LvSummary = api
        .ok(Method::PUT, &format!("/api/v1/lvs/{id}/meta"), Some(&meta))
        .await;
    let nr = s.offer_nr.clone().expect("Angebotsnummer");
    assert!(nr.starts_with("A-"));
    assert!(s.submitted_at.is_some());
    let pd: ProjectDetail = api
        .ok(Method::GET, &format!("/api/v1/projects/{}", p.id), NONE)
        .await;
    assert_eq!(pd.project.status, ProjectStatus::Angebot);
    assert_eq!(pd.offers.len(), 1);

    // Beauftragt: Projekt auf „Auftrag“, Nummer bleibt.
    meta.status = LvStatus::Beauftragt;
    let s: LvSummary = api
        .ok(Method::PUT, &format!("/api/v1/lvs/{id}/meta"), Some(&meta))
        .await;
    assert_eq!(s.offer_nr.as_deref(), Some(nr.as_str()));
    let pd: ProjectDetail = api
        .ok(Method::GET, &format!("/api/v1/projects/{}", p.id), NONE)
        .await;
    assert_eq!(pd.project.status, ProjectStatus::Auftrag);

    // Kopie ohne Preise: neuer Entwurf ohne Nummer im selben Projekt.
    let copy: LvDetail = api
        .ok(
            Method::POST,
            &format!("/api/v1/lvs/{id}/duplicate"),
            Some(&LvDuplicateRequest {
                name: None,
                without_prices: true,
            }),
        )
        .await;
    assert_eq!(copy.summary.name, format!("Kita {t} Angebot (Kopie)"));
    assert_eq!(copy.summary.status, LvStatus::Entwurf);
    assert!(copy.summary.offer_nr.is_none());
    assert_eq!(copy.summary.priced, 0);
    assert_eq!(copy.summary.discount_pct, Decimal::from(3));
    assert_eq!(copy.summary.project.as_ref().map(|r| r.id), Some(p.id));
    assert!(copy.lv.positions().all(|p| p.ep.value.is_none()));

    // Export als Excel funktioniert weiterhin.
    let x: LvExport = api
        .ok(Method::GET, &format!("/api/v1/lvs/{id}/export/xlsx"), NONE)
        .await;
    assert!(x.file_name.ends_with(".xlsx"));
    api.err(
        Method::GET,
        &format!("/api/v1/lvs/{id}/export/d84"),
        None,
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;

    // Wiedervorlage am Angebot.
    let r: Reminder = api
        .ok(
            Method::POST,
            "/api/v1/reminders",
            Some(&ReminderInput {
                title: "Beim Bauamt nachfassen".into(),
                due_date: Utc::now().date_naive(),
                lv_id: Some(id),
                project_id: Some(p.id),
                ..Default::default()
            }),
        )
        .await;
    assert_eq!(r.lv_name.as_deref(), Some(meta.name.as_str()));
    let open: Vec<Reminder> = api
        .ok(
            Method::GET,
            &format!("/api/v1/reminders?project={}", p.id),
            NONE,
        )
        .await;
    assert_eq!(open.len(), 1);
    let done: Reminder = api
        .ok(
            Method::PUT,
            &format!("/api/v1/reminders/{}", r.id),
            Some(&ReminderInput {
                title: r.title.clone(),
                due_date: r.due_date,
                lv_id: Some(id),
                project_id: Some(p.id),
                done: true,
                ..Default::default()
            }),
        )
        .await;
    assert!(done.done_at.is_some());
    let open: Vec<Reminder> = api
        .ok(
            Method::GET,
            &format!("/api/v1/reminders?project={}", p.id),
            NONE,
        )
        .await;
    assert!(open.is_empty());
    api.err(
        Method::POST,
        "/api/v1/reminders",
        Some(
            serde_json::to_string(&ReminderInput {
                title: "x".into(),
                due_date: chrono::NaiveDate::from_ymd_opt(1990, 1, 1).unwrap(),
                ..Default::default()
            })
            .unwrap(),
        ),
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;

    // Projekt mit Angeboten nicht löschbar.
    api.err(
        Method::DELETE,
        &format!("/api/v1/projects/{}", p.id),
        None,
        StatusCode::CONFLICT,
        "in_use",
    )
    .await;

    // Aufräumen: Angebote löschen (Wiedervorlagen gehen mit), dann das Projekt.
    for lv in [id, copy.summary.id] {
        let (s, _) = api
            .raw(Method::DELETE, &format!("/api/v1/lvs/{lv}"), None)
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
    }
    let (s, _) = api
        .raw(Method::DELETE, &format!("/api/v1/projects/{}", p.id), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn company_users_and_price_search() {
    let Some(kalk) = Api::new("kalkulator").await else {
        return;
    };
    let admin = Api::new("admin").await.unwrap();
    let company: Company = kalk.ok(Method::GET, "/api/v1/company", NONE).await;
    assert!(company.offer_validity_days >= 1);

    // Nur Admins ändern Firmendaten.
    kalk.err(
        Method::PUT,
        "/api/v1/company",
        Some(serde_json::to_string(&company).unwrap()),
        StatusCode::FORBIDDEN,
        "forbidden",
    )
    .await;
    let saved: Company = admin
        .ok(
            Method::PUT,
            "/api/v1/company",
            Some(&Company {
                name: "Grün & Stein GmbH".into(),
                iban: "de89370400440532013000".into(),
                ..company.clone()
            }),
        )
        .await;
    assert_eq!(saved.iban, "DE89 3704 0044 0532 0130 00");
    let again: Company = kalk.ok(Method::GET, "/api/v1/company", NONE).await;
    assert_eq!(again.name, "Grün & Stein GmbH");
    admin
        .err(
            Method::PUT,
            "/api/v1/company",
            Some(
                serde_json::to_string(&Company {
                    iban: "DE00 1234".into(),
                    ..company.clone()
                })
                .unwrap(),
            ),
            StatusCode::BAD_REQUEST,
            "bad_request",
        )
        .await;

    let users: Vec<UserBrief> = kalk.ok(Method::GET, "/api/v1/users", NONE).await;
    assert!(
        users
            .iter()
            .any(|u| u.username == format!("erp-{}", kalk.tag))
    );

    // Kurzer Suchtext: leere Antwort statt Volltabellen-Scan.
    let s: PriceSearch = kalk
        .ok(Method::GET, "/api/v1/prices/search?q=ab", NONE)
        .await;
    assert!(s.refs.is_empty() && s.ek.is_empty());
    let _: PriceSearch = kalk
        .ok(Method::GET, "/api/v1/prices/search?q=Rasen%25_", NONE)
        .await;

    // Ohne Anmeldung: 401 als JSON.
    let req = Request::get("/api/v1/dashboard")
        .body(Body::empty())
        .unwrap();
    let resp = kalk.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    drop(kalk.pool);
}

/// Preis-Engine über HTTP: ein abgegebenes Angebot wird zur Referenz für andere Angebote, nie für
/// sich selbst; Preisänderungen und Statuswechsel gleichen die Historie ab.
#[tokio::test]
async fn own_offers_become_price_references() {
    let Some(api) = Api::new("kalkulator").await else {
        return;
    };
    let import = || LvImportRequest {
        file_name: "kita.x83".into(),
        data_base64: B64.encode(KITA),
        project_id: None,
    };
    let a: LvDetail = api.ok(Method::POST, "/api/v1/lvs", Some(&import())).await;
    let b: LvDetail = api.ok(Method::POST, "/api/v1/lvs", Some(&import())).await;
    let (a_id, b_id) = (a.summary.id, b.summary.id);
    let pos =
        a.lv.positions()
            .find(|p| p.kurztext.value.is_some() && p.oz.value.is_some())
            .unwrap();
    let oz = pos.oz.value.clone().unwrap();
    // Eindeutige EPs je Lauf: Gleicher Kurztext zum gleichen Preis zählt in den Vorschlägen nur
    // einmal, Reste früherer Läufe würden die Referenz dieses Laufs sonst verdecken.
    let n = api
        .tag
        .bytes()
        .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(u32::from(b)))
        % 9000
        + 1000;
    let (ep1, ep2) = (format!("{n}.37"), format!("{n}.11"));
    let set_ep = |revision: i32, ep: &str| PriceUpdateRequest {
        revision,
        prices: vec![PriceEntry {
            oz: oz.clone(),
            ep: Some(ep.parse().unwrap()),
        }],
    };
    let priced: LvDetail = api
        .ok(
            Method::PUT,
            &format!("/api/v1/lvs/{a_id}/prices"),
            Some(&set_ep(a.summary.revision, &ep1)),
        )
        .await;
    let refs_of = |s: &[api_types::client::PriceSuggestion]| -> Vec<api_types::client::PriceRef> {
        s.iter()
            .find(|s| s.oz == oz)
            .map(|s| s.refs.clone())
            .unwrap_or_default()
    };
    // Nur Referenzen aus Angeboten dieses Tests: Die Datenbank teilen sich alle Tests und Läufe.
    let ours =
        |r: &api_types::client::PriceRef| r.own_status.is_some() && r.lv_name.contains(&api.tag);
    let mine = |refs: &[api_types::client::PriceRef], ep: &str| {
        refs.iter()
            .any(|r| r.ep == ep.parse::<Decimal>().unwrap() && ours(r))
    };
    // Entwurf: noch keine Referenz.
    let s: Vec<api_types::client::PriceSuggestion> = api
        .ok(
            Method::GET,
            &format!("/api/v1/lvs/{b_id}/suggestions"),
            NONE,
        )
        .await;
    assert!(!mine(&refs_of(&s), &ep1));

    let mut meta = LvMetaUpdate {
        name: format!("Kita {} A", api.tag),
        project_id: None,
        status: LvStatus::Abgegeben,
        due_at: None,
        discount_pct: Decimal::ZERO,
        notes: String::new(),
        assign_offer_nr: false,
    };
    let _: LvSummary = api
        .ok(
            Method::PUT,
            &format!("/api/v1/lvs/{a_id}/meta"),
            Some(&meta),
        )
        .await;
    let s: Vec<api_types::client::PriceSuggestion> = api
        .ok(
            Method::GET,
            &format!("/api/v1/lvs/{b_id}/suggestions"),
            NONE,
        )
        .await;
    let refs = refs_of(&s);
    assert!(mine(&refs, &ep1), "{refs:?}");
    let r = refs.iter().find(|r| ours(r)).unwrap();
    assert_eq!(r.own_status, Some(LvStatus::Abgegeben));
    assert!(r.key.starts_with('p'));
    assert!(r.lv_name.contains(&meta.name), "{}", r.lv_name);
    // Die Oberfläche rechnet mit denselben Eingaben.
    let info: api_types::client::PriceEngineInfo =
        api.ok(Method::GET, "/api/v1/prices/engine", NONE).await;
    let query = pricing::Query::from_position(pos, info.stichtag).unwrap();
    let cands: Vec<pricing::Candidate> = refs.iter().map(|r| r.candidate()).collect();
    let p = pricing::propose(&query, &cands, &info.index, &info.params, &[]);
    assert!(p.ep.is_some());
    // Sich selbst schlägt A nicht vor.
    let s: Vec<api_types::client::PriceSuggestion> = api
        .ok(
            Method::GET,
            &format!("/api/v1/lvs/{a_id}/suggestions"),
            NONE,
        )
        .await;
    assert!(!mine(&refs_of(&s), &ep1));

    // Neuer Preis im abgegebenen Angebot: Historie zieht nach.
    let _: LvDetail = api
        .ok(
            Method::PUT,
            &format!("/api/v1/lvs/{a_id}/prices"),
            Some(&set_ep(priced.summary.revision, &ep2)),
        )
        .await;
    let s: Vec<api_types::client::PriceSuggestion> = api
        .ok(
            Method::GET,
            &format!("/api/v1/lvs/{b_id}/suggestions"),
            NONE,
        )
        .await;
    let refs = refs_of(&s);
    assert!(mine(&refs, &ep2) && !mine(&refs, &ep1), "{refs:?}");

    // Zurückgezogen: keine Referenz mehr.
    meta.status = LvStatus::Zurueckgezogen;
    let _: LvSummary = api
        .ok(
            Method::PUT,
            &format!("/api/v1/lvs/{a_id}/meta"),
            Some(&meta),
        )
        .await;
    let s: Vec<api_types::client::PriceSuggestion> = api
        .ok(
            Method::GET,
            &format!("/api/v1/lvs/{b_id}/suggestions"),
            NONE,
        )
        .await;
    assert!(!mine(&refs_of(&s), &ep2));

    for id in [a_id, b_id] {
        let (s, _) = api
            .raw(Method::DELETE, &format!("/api/v1/lvs/{id}"), None)
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
    }
}

/// Einkauf über HTTP: Lieferant, Materialbedarf, Anfrage mit Excel, Versand von Hand, Antworten
/// per Upload und Mail, Preis bestätigen, Aufgliederung, Löschregeln.
#[tokio::test]
async fn purchasing_cycle_over_http() {
    let Some(api) = Api::new("kalkulator").await else {
        return;
    };
    let t = api.tag.clone();
    let lv: LvDetail = api
        .ok(
            Method::POST,
            "/api/v1/lvs",
            Some(&LvImportRequest {
                file_name: "kita.x83".into(),
                data_base64: B64.encode(KITA),
                project_id: None,
            }),
        )
        .await;
    let id = lv.summary.id;
    let oz = lv
        .lv
        .positions()
        .find_map(|p| p.oz.value.clone())
        .unwrap()
        .to_string();

    // Lieferant: unbekannte Warengruppe abgelehnt, doppelte zusammengefasst.
    let mut si = SupplierInput {
        name: format!("Baustoff {t}"),
        email: "verkauf@baustoff.example".into(),
        categories: vec!["erfunden".into()],
        ..Default::default()
    };
    api.err(
        Method::POST,
        "/api/v1/suppliers",
        Some(serde_json::to_string(&si).unwrap()),
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;
    si.categories = vec!["schuettgut".into(), "schuettgut".into()];
    let s: Supplier = api.ok(Method::POST, "/api/v1/suppliers", Some(&si)).await;
    assert_eq!(s.categories, ["schuettgut"]);

    // Material: OZ muss es im LV geben.
    let mut mi = LvMaterialInput {
        oz: "99.99.9999".into(),
        kategorie: "schuettgut".into(),
        bezeichnung: format!("Schotter 0/32 {t}"),
        einheit: "t".into(),
        menge_je_einheit: "0.4".parse().unwrap(),
        verlust_pct: Decimal::from(5),
    };
    let mpath = format!("/api/v1/lvs/{id}/materials");
    api.err(
        Method::POST,
        &mpath,
        Some(serde_json::to_string(&mi).unwrap()),
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;
    mi.oz = oz.clone();
    let m: LvMaterials = api.ok(Method::POST, &mpath, Some(&mi)).await;
    assert_eq!(m.materials.len(), 1);
    let mat = m.materials[0].clone();
    assert_eq!(mat.source, MaterialSource::Manuell);
    assert!(m.job.is_none());
    let m: LvMaterials = api
        .ok(Method::POST, &format!("{mpath}/extract"), NONE)
        .await;
    assert_eq!(m.job.as_ref().map(|j| j.state), Some(JobState::Wartet));

    // Anfrage anlegen: Entwurf mit Nummer, Mail nur als Text (Modus „Nur Dokumente“).
    let created: Vec<Inquiry> = api
        .ok(
            Method::POST,
            "/api/v1/inquiries",
            Some(&InquiryCreate {
                lv_id: Some(id),
                reply_by: None,
                valid_until: Some(m.needed_until),
                message: String::new(),
                groups: vec![InquiryGroup {
                    supplier_id: s.id,
                    items: vec![InquiryItem {
                        bezeichnung: mi.bezeichnung.clone(),
                        einheit: "t".into(),
                        menge: "42.5".parse().unwrap(),
                    }],
                }],
            }),
        )
        .await;
    let inq = &created[0];
    assert!(inq.nr.starts_with("ANF-"), "{}", inq.nr);
    assert_eq!(inq.status, InquiryStatus::Entwurf);
    let ipath = format!("/api/v1/inquiries/{}", inq.id);
    let d: InquiryDetail = api.ok(Method::GET, &ipath, NONE).await;
    assert!(!d.mail.can_send && d.mail.reason.is_some());
    assert!(
        d.mail.body.contains("42,5 t Schotter 0/32"),
        "{}",
        d.mail.body
    );
    let doc: FileDownload = api
        .ok(Method::GET, &format!("{ipath}/document"), NONE)
        .await;
    assert!(doc.file_name.ends_with(".xlsx"));
    assert!(!B64.decode(doc.data_base64).unwrap().is_empty());
    api.err(
        Method::POST,
        &format!("{ipath}/send"),
        None,
        StatusCode::BAD_REQUEST,
        "bad_request",
    )
    .await;
    let d: InquiryDetail = api.ok(Method::POST, &format!("{ipath}/sent"), NONE).await;
    assert_eq!(d.inquiry.status, InquiryStatus::Versendet);
    assert_eq!(d.inquiry.sent_via.as_deref(), Some("selbst"));

    // Antwort von Hand: wartet aufs Auslesen, Anfrage gilt als beantwortet.
    let d: InquiryDetail = api
        .ok(
            Method::POST,
            &format!("{ipath}/replies"),
            Some(&ReplyUpload {
                text: "Schotter 18,50 €/t".into(),
                ..Default::default()
            }),
        )
        .await;
    assert_eq!(d.inquiry.status, InquiryStatus::Beantwortet);
    assert_eq!(d.replies[0].parse_state, JobState::Wartet);

    // Antwort per Mail (wie aus dem IMAP-Postfach), zweimal derselbe Eingang zählt einmal.
    let raw = format!(
        "From: Baustoff <verkauf@baustoff.example>\r\nSubject: AW: Preisanfrage {}\r\n\
         Message-ID: <{t}@baustoff.example>\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\n\
         Content-Type: text/plain\r\n\r\nSiehe Anhang.\r\n--b\r\n\
         Content-Type: text/csv; name=\"preise.csv\"\r\n\
         Content-Disposition: attachment; filename=\"preise.csv\"\r\n\r\n\
         Schotter 0/32;18,50\r\n--b--\r\n",
        inq.nr.to_lowercase()
    );
    let store = |raw: String| {
        let state = api.state.clone();
        async move { crate::inquiries::store_mail(&state, raw.as_bytes()).await }
    };
    assert_eq!(store(raw.clone()).await, Ok(true));
    assert_eq!(store(raw.clone()).await, Ok(true));
    let unknown = raw.replace(&inq.nr.to_lowercase(), "ANF-1999-9999");
    assert_eq!(store(unknown).await, Ok(false));
    let d: InquiryDetail = api.ok(Method::GET, &ipath, NONE).await;
    assert_eq!(d.replies.len(), 2);
    let mail_reply = d.replies.iter().find(|r| r.source == "mail").unwrap();
    assert_eq!(mail_reply.files.len(), 1);
    let f: FileDownload = api
        .ok(
            Method::GET,
            &format!("{ipath}/replies/{}/files/0", mail_reply.id),
            NONE,
        )
        .await;
    assert_eq!(B64.decode(f.data_base64).unwrap(), b"Schotter 0/32;18,50");
    let row = db::inquiries::reply(&api.pool, mail_reply.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        row.text
            .contains("=== Anhang: preise.csv ===\nSchotter 0/32;18,50"),
        "{}",
        row.text
    );

    // Ausgelesener Preis ist erst ein Vorschlag und zählt nicht für den Materialbedarf.
    db::inquiries::finish_reply(
        &api.pool,
        mail_reply.id,
        Ok(&[db::inquiries::ParsedPrice {
            bezeichnung: mi.bezeichnung.clone(),
            einheit: "t".into(),
            ep: "18.5".into(),
            mindestmenge: None,
            gueltig_bis: Some(m.needed_until + chrono::Days::new(30)),
            hinweis: String::new(),
        }]),
    )
    .await
    .unwrap();
    let d: InquiryDetail = api.ok(Method::GET, &ipath, NONE).await;
    let p = d.prices[0].clone();
    assert_eq!(p.status, SupplierPriceStatus::Vorschlag);
    let m: LvMaterials = api.ok(Method::GET, &mpath, NONE).await;
    let hit = |m: &LvMaterials| {
        m.prices
            .iter()
            .flat_map(|h| h.prices.iter().map(move |x| (h.material_id, x)))
            .find(|(_, x)| x.id == p.id)
            .map(|(mid, x)| (mid, x.ep))
    };
    assert_eq!(hit(&m), None);

    // Bestätigen (mit Korrektur): jetzt passt er zur Materialzeile.
    let confirmed: SupplierPrice = api
        .ok(
            Method::PUT,
            &format!("/api/v1/supplier-prices/{}", p.id),
            Some(&SupplierPriceInput {
                supplier_id: s.id,
                inquiry_id: Some(inq.id),
                bezeichnung: p.bezeichnung.clone(),
                einheit: "t".into(),
                ep: "18.4".parse().unwrap(),
                mindestmenge: None,
                gueltig_bis: p.gueltig_bis,
                hinweis: String::new(),
            }),
        )
        .await;
    assert_eq!(confirmed.status, SupplierPriceStatus::Bestaetigt);
    let m: LvMaterials = api.ok(Method::GET, &mpath, NONE).await;
    assert_eq!(hit(&m), Some((mat.id, "18.4".parse().unwrap())));
    let found: Vec<SupplierPrice> = api
        .ok(
            Method::GET,
            &format!("/api/v1/supplier-prices?q=Schotter%200%2F32%20{t}"),
            NONE,
        )
        .await;
    assert!(found.iter().any(|f| f.id == p.id));

    // Aufgliederung speichern: Minuten, Gerät, Materialpreis mit Verweis.
    let m: LvMaterials = api
        .ok(
            Method::PUT,
            &format!("/api/v1/lvs/{id}/breakdown/{oz}"),
            Some(&BreakdownInput {
                minuten: Decimal::from(30),
                geraet: Decimal::from(2),
                fremd: Decimal::ZERO,
                prices: vec![MaterialPrice {
                    material_id: mat.id,
                    preis: Some("18.4".parse().unwrap()),
                    preis_ref: Some(p.id),
                }],
            }),
        )
        .await;
    assert_eq!(m.breakdowns.len(), 1);
    assert_eq!(m.breakdowns[0].minuten, Decimal::from(30));
    assert_eq!(m.materials[0].preis_ref, Some(p.id));
    let mats: Vec<_> = m.materials.iter().collect();
    let sum = api_types::client::breakdown_sum(
        &m.breakdowns[0],
        &mats,
        Decimal::from(60),
        Decimal::from(20),
    );
    // (30/60 · 60 + 0,4 · 1,05 · 18,4 + 2) · 1,2 = 47,67
    assert_eq!(sum.ep, "47.67".parse::<Decimal>().unwrap());

    // Lieferant mit Anfragen lässt sich nicht löschen; gelöschter Preis lässt den Betrag stehen.
    api.err(
        Method::DELETE,
        &format!("/api/v1/suppliers/{}", s.id),
        None,
        StatusCode::CONFLICT,
        "in_use",
    )
    .await;
    let (st, _) = api
        .raw(
            Method::DELETE,
            &format!("/api/v1/supplier-prices/{}", p.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let m: LvMaterials = api.ok(Method::GET, &mpath, NONE).await;
    assert_eq!(m.materials[0].preis_ref, None);
    assert_eq!(m.materials[0].preis, Some("18.4".parse().unwrap()));

    let (st, _) = api.raw(Method::DELETE, &ipath, None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let dir = api.state.cfg.data_dir.join("inquiries");
    assert!(!dir.join(inq.id.to_string()).exists());
    let (st, _) = api
        .raw(Method::DELETE, &format!("/api/v1/suppliers/{}", s.id), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let m: LvMaterials = api
        .ok(Method::DELETE, &format!("{mpath}/{}", mat.id), NONE)
        .await;
    assert!(m.materials.is_empty());
    let (st, _) = api
        .raw(Method::DELETE, &format!("/api/v1/lvs/{id}"), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}
