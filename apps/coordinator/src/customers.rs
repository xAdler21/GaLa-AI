//! Kunden: Liste mit Suche, Anlegen, Ändern, Archivieren, Löschen (nur ohne Projekte).

use api_types::client::{Customer, CustomerDetail, CustomerInput, CustomerKind, CustomerRef};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use db::customers::{CustomerData, CustomerRow};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::AuthUser;
use crate::error::ApiErr;
use crate::extract::{self, ApiJson, ApiPath, ApiQuery};
use crate::state::AppState;

/// Höchstens so viele Kunden in einer Liste.
const LIST_LIMIT: i64 = 1000;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/customers", get(list).post(create))
        .route(
            "/api/v1/customers/{id}",
            get(detail).put(update).delete(remove),
        )
}

pub fn customer(r: CustomerRow) -> Customer {
    Customer {
        id: r.id,
        nr: r.nr,
        kind: CustomerKind::parse(&r.kind).unwrap_or_default(),
        name: r.name,
        contact: r.contact,
        street: r.street,
        zip: r.zip,
        city: r.city,
        phone: r.phone,
        mobile: r.mobile,
        email: r.email,
        notes: r.notes,
        archived: r.archived,
        project_count: u32::try_from(r.project_count).unwrap_or(u32::MAX),
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

pub fn customer_ref(id: Uuid, nr: i32, name: String) -> CustomerRef {
    CustomerRef { id, nr, name }
}

fn data(i: &CustomerInput) -> Result<CustomerData, ApiErr> {
    Ok(CustomerData {
        kind: i.kind.as_str().to_string(),
        name: extract::required("Name", &i.name, 200)?,
        contact: extract::line("Ansprechpartner", &i.contact, 200)?,
        street: extract::line("Straße", &i.street, 200)?,
        zip: extract::line("PLZ", &i.zip, 10)?,
        city: extract::line("Ort", &i.city, 100)?,
        phone: extract::line("Telefon", &i.phone, 50)?,
        mobile: extract::line("Mobil", &i.mobile, 50)?,
        email: extract::email(&i.email)?,
        notes: extract::multiline("Notizen", &i.notes, 10_000)?,
        archived: i.archived,
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListQuery {
    /// Teilwort in Name, Ansprechpartner, Ort, E-Mail oder die Kundennummer.
    q: Option<String>,
    /// Auch archivierte.
    archived: bool,
}

async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> Result<Json<Vec<Customer>>, ApiErr> {
    let rows = db::customers::list(&state.db, q.q.as_deref(), q.archived, LIST_LIMIT).await?;
    Ok(Json(rows.into_iter().map(customer).collect()))
}

async fn load(state: &AppState, id: Uuid) -> Result<CustomerRow, ApiErr> {
    db::customers::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::not_found("Kunde nicht gefunden"))
}

async fn detail(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<CustomerDetail>, ApiErr> {
    let row = load(&state, id).await?;
    let projects = db::projects::list(
        &state.db,
        &db::projects::ProjectFilter {
            customer_id: Some(id),
            archived: true,
            limit: 500,
            ..Default::default()
        },
    )
    .await?;
    let reminders = db::reminders::list(
        &state.db,
        &db::reminders::ReminderFilter {
            customer_id: Some(id),
            limit: 200,
            ..Default::default()
        },
    )
    .await?;
    Ok(Json(CustomerDetail {
        customer: customer(row),
        projects: projects.into_iter().map(crate::projects::project).collect(),
        reminders: reminders
            .into_iter()
            .map(crate::reminders::reminder)
            .collect(),
    }))
}

async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(input): ApiJson<CustomerInput>,
) -> Result<Json<Customer>, ApiErr> {
    let d = data(&input)?;
    let row = db::customers::insert(&state.db, &d, user.user_id).await?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "customer.create",
        serde_json::json!({ "id": row.id, "nr": row.nr, "name": row.name }),
    )
    .await;
    Ok(Json(customer(row)))
}

async fn update(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<CustomerInput>,
) -> Result<Json<Customer>, ApiErr> {
    let d = data(&input)?;
    let row = db::customers::update(&state.db, id, &d)
        .await?
        .ok_or_else(|| ApiErr::not_found("Kunde nicht gefunden"))?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "customer.update",
        serde_json::json!({ "id": id, "name": row.name, "archived": row.archived }),
    )
    .await;
    Ok(Json(customer(row)))
}

async fn remove(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, ApiErr> {
    let row = load(&state, id).await?;
    match db::customers::delete(&state.db, id).await {
        Ok(true) => {}
        Ok(false) => return Err(ApiErr::not_found("Kunde nicht gefunden")),
        Err(e) if db::is_fk_violation(&e) => {
            return Err(ApiErr::in_use(
                "Der Kunde hat noch Projekte und lässt sich nicht löschen. Archivieren Sie ihn \
                 stattdessen.",
            ));
        }
        Err(e) => return Err(e.into()),
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "customer.delete",
        serde_json::json!({ "id": id, "nr": row.nr, "name": row.name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
