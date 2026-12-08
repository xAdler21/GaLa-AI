//! Lieferanten: Liste mit Suche, Anlegen, Ändern, Archivieren, Löschen (nur ohne Anfragen).

use api_types::client::{MATERIAL_CATEGORIES, Supplier, SupplierInput, SupplierRef};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use db::suppliers::{SupplierData, SupplierRow};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::AuthUser;
use crate::error::ApiErr;
use crate::extract::{self, ApiJson, ApiPath, ApiQuery};
use crate::state::AppState;

const LIST_LIMIT: i64 = 1000;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/suppliers", get(list).post(create))
        .route(
            "/api/v1/suppliers/{id}",
            get(detail).put(update).delete(remove),
        )
}

pub fn supplier(r: SupplierRow) -> Supplier {
    Supplier {
        id: r.id,
        name: r.name,
        contact: r.contact,
        street: r.street,
        zip: r.zip,
        city: r.city,
        phone: r.phone,
        email: r.email,
        categories: r.categories,
        notes: r.notes,
        archived: r.archived,
        inquiry_count: u32::try_from(r.inquiry_count).unwrap_or(u32::MAX),
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

pub fn supplier_ref(id: Uuid, name: String, email: String) -> SupplierRef {
    SupplierRef { id, name, email }
}

fn data(i: &SupplierInput) -> Result<SupplierData, ApiErr> {
    let mut categories: Vec<String> = Vec::new();
    for c in &i.categories {
        if !MATERIAL_CATEGORIES.iter().any(|(k, _)| k == c) {
            return Err(ApiErr::bad_request(format!("Unbekannte Warengruppe „{c}“")));
        }
        if !categories.contains(c) {
            categories.push(c.clone());
        }
    }
    Ok(SupplierData {
        name: extract::required("Name", &i.name, 200)?,
        contact: extract::line("Ansprechpartner", &i.contact, 200)?,
        street: extract::line("Straße", &i.street, 200)?,
        zip: extract::line("PLZ", &i.zip, 10)?,
        city: extract::line("Ort", &i.city, 100)?,
        phone: extract::line("Telefon", &i.phone, 50)?,
        email: extract::email(&i.email)?,
        categories,
        notes: extract::multiline("Notizen", &i.notes, 10_000)?,
        archived: i.archived,
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListQuery {
    q: Option<String>,
    archived: bool,
}

async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> Result<Json<Vec<Supplier>>, ApiErr> {
    let rows = db::suppliers::list(&state.db, q.q.as_deref(), q.archived, LIST_LIMIT).await?;
    Ok(Json(rows.into_iter().map(supplier).collect()))
}

async fn detail(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<Supplier>, ApiErr> {
    db::suppliers::get(&state.db, id)
        .await?
        .map(|r| Json(supplier(r)))
        .ok_or_else(|| ApiErr::not_found("Lieferant nicht gefunden"))
}

async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(input): ApiJson<SupplierInput>,
) -> Result<Json<Supplier>, ApiErr> {
    let d = data(&input)?;
    let row = db::suppliers::insert(&state.db, &d, user.user_id).await?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "supplier.create",
        serde_json::json!({ "id": row.id, "name": row.name }),
    )
    .await;
    Ok(Json(supplier(row)))
}

async fn update(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<SupplierInput>,
) -> Result<Json<Supplier>, ApiErr> {
    let d = data(&input)?;
    let row = db::suppliers::update(&state.db, id, &d)
        .await?
        .ok_or_else(|| ApiErr::not_found("Lieferant nicht gefunden"))?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "supplier.update",
        serde_json::json!({ "id": id, "name": row.name, "archived": row.archived }),
    )
    .await;
    Ok(Json(supplier(row)))
}

async fn remove(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, ApiErr> {
    let row = db::suppliers::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::not_found("Lieferant nicht gefunden"))?;
    match db::suppliers::delete(&state.db, id).await {
        Ok(true) => {}
        Ok(false) => return Err(ApiErr::not_found("Lieferant nicht gefunden")),
        Err(e) if db::is_fk_violation(&e) => {
            return Err(ApiErr::in_use(
                "Der Lieferant hat Preisanfragen und lässt sich nicht löschen. Archivieren Sie \
                 ihn stattdessen.",
            ));
        }
        Err(e) => return Err(e.into()),
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "supplier.delete",
        serde_json::json!({ "id": id, "name": row.name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
