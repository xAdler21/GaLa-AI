//! Projekte (Bauvorhaben): Liste mit Suche und Filter, Anlegen mit Projektnummer, Ändern,
//! Löschen (nur ohne Angebote).

use api_types::client::{Project, ProjectDetail, ProjectInput, ProjectStatus};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use db::projects::{ProjectData, ProjectFilter, ProjectRow};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::AuthUser;
use crate::error::ApiErr;
use crate::extract::{self, ApiJson, ApiPath, ApiQuery};
use crate::state::AppState;

const LIST_LIMIT: i64 = 1000;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/projects", get(list).post(create))
        .route(
            "/api/v1/projects/{id}",
            get(detail).put(update).delete(remove),
        )
}

pub fn project(r: ProjectRow) -> Project {
    let customer = match (r.customer_id, r.customer_nr, r.customer_name) {
        (Some(id), Some(nr), Some(name)) => Some(crate::customers::customer_ref(id, nr, name)),
        _ => None,
    };
    Project {
        id: r.id,
        nr: r.nr,
        name: r.name,
        customer,
        status: ProjectStatus::parse(&r.status).unwrap_or_default(),
        street: r.street,
        zip: r.zip,
        city: r.city,
        start_date: r.start_date,
        end_date: r.end_date,
        notes: r.notes,
        archived: r.archived,
        offer_count: u32::try_from(r.offer_count).unwrap_or(u32::MAX),
        offer_total: r.offer_total.parse().unwrap_or_default(),
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn data(i: &ProjectInput) -> Result<ProjectData, ApiErr> {
    if let (Some(start), Some(end)) = (i.start_date, i.end_date)
        && end < start
    {
        return Err(ApiErr::bad_request(
            "Das Ende der Ausführung liegt vor dem Beginn",
        ));
    }
    Ok(ProjectData {
        name: extract::required("Bezeichnung", &i.name, 200)?,
        customer_id: i.customer_id,
        status: i.status.as_str().to_string(),
        street: extract::line("Straße", &i.street, 200)?,
        zip: extract::line("PLZ", &i.zip, 10)?,
        city: extract::line("Ort", &i.city, 100)?,
        start_date: i.start_date,
        end_date: i.end_date,
        notes: extract::multiline("Notizen", &i.notes, 10_000)?,
        archived: i.archived,
    })
}

/// Unbekannter Kunde: Fremdschlüssel verletzt.
fn customer_missing(e: db::SqlxError) -> ApiErr {
    if db::is_fk_violation(&e) {
        ApiErr::bad_request("Kunde nicht gefunden")
    } else {
        e.into()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListQuery {
    /// Teilwort in Nummer, Bezeichnung, Ort oder Kundenname.
    q: Option<String>,
    status: Option<ProjectStatus>,
    customer: Option<Uuid>,
    /// Auch archivierte.
    archived: bool,
}

async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> Result<Json<Vec<Project>>, ApiErr> {
    let rows = db::projects::list(
        &state.db,
        &ProjectFilter {
            query: q.q.as_deref(),
            status: q.status.map(ProjectStatus::as_str),
            customer_id: q.customer,
            archived: q.archived,
            limit: LIST_LIMIT,
        },
    )
    .await?;
    Ok(Json(rows.into_iter().map(project).collect()))
}

async fn detail(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<ProjectDetail>, ApiErr> {
    let row = db::projects::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::not_found("Projekt nicht gefunden"))?;
    let offers = db::lvs::list(
        &state.db,
        &db::lvs::LvFilter {
            project_id: Some(id),
            ..Default::default()
        },
    )
    .await?;
    let reminders = db::reminders::list(
        &state.db,
        &db::reminders::ReminderFilter {
            project_id: Some(id),
            limit: 200,
            ..Default::default()
        },
    )
    .await?;
    Ok(Json(ProjectDetail {
        project: project(row),
        offers: offers.into_iter().map(crate::lvs::summary).collect(),
        reminders: reminders
            .into_iter()
            .map(crate::reminders::reminder)
            .collect(),
    }))
}

async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(input): ApiJson<ProjectInput>,
) -> Result<Json<Project>, ApiErr> {
    let d = data(&input)?;
    let row = db::projects::insert(&state.db, &d, user.user_id)
        .await
        .map_err(customer_missing)?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "project.create",
        serde_json::json!({ "id": row.id, "nr": row.nr, "name": row.name }),
    )
    .await;
    Ok(Json(project(row)))
}

async fn update(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<ProjectInput>,
) -> Result<Json<Project>, ApiErr> {
    let d = data(&input)?;
    let row = db::projects::update(&state.db, id, &d)
        .await
        .map_err(customer_missing)?
        .ok_or_else(|| ApiErr::not_found("Projekt nicht gefunden"))?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "project.update",
        serde_json::json!({ "id": id, "nr": row.nr, "status": row.status, "archived": row.archived }),
    )
    .await;
    Ok(Json(project(row)))
}

async fn remove(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, ApiErr> {
    let row = db::projects::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::not_found("Projekt nicht gefunden"))?;
    match db::projects::delete(&state.db, id).await {
        Ok(true) => {}
        Ok(false) => return Err(ApiErr::not_found("Projekt nicht gefunden")),
        Err(e) if db::is_fk_violation(&e) => {
            return Err(ApiErr::in_use(
                "Das Projekt hat noch Angebote und lässt sich nicht löschen. Archivieren Sie es \
                 stattdessen.",
            ));
        }
        Err(e) => return Err(e.into()),
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "project.delete",
        serde_json::json!({ "id": id, "nr": row.nr, "name": row.name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
