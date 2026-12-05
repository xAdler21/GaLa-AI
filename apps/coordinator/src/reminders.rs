//! Wiedervorlagen: Aufgaben mit Datum, optional an Kunde, Projekt oder Angebot gebunden.

use api_types::client::{Reminder, ReminderInput};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use chrono::{Datelike, NaiveDate};
use db::reminders::{ReminderData, ReminderFilter, ReminderRow};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::AuthUser;
use crate::error::ApiErr;
use crate::extract::{self, ApiJson, ApiPath, ApiQuery};
use crate::state::AppState;

const LIST_LIMIT: i64 = 500;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/reminders", get(list).post(create))
        .route("/api/v1/reminders/{id}", put(update).delete(remove))
}

pub fn reminder(r: ReminderRow) -> Reminder {
    Reminder {
        id: r.id,
        title: r.title,
        due_date: r.due_date,
        done_at: r.done_at,
        customer_id: r.customer_id,
        customer_name: r.customer_name,
        project_id: r.project_id,
        project_label: r.project_label,
        lv_id: r.lv_id,
        lv_name: r.lv_name,
        assigned_to: r.assigned_to,
        assigned_name: r.assigned_name,
        created_by: r.created_by,
        created_at: r.created_at,
    }
}

fn data(i: &ReminderInput) -> Result<ReminderData, ApiErr> {
    if !(2000..=2100).contains(&i.due_date.year()) {
        return Err(ApiErr::bad_request("Ungültiges Fälligkeitsdatum"));
    }
    Ok(ReminderData {
        title: extract::required("Aufgabe", &i.title, 300)?,
        due_date: i.due_date,
        customer_id: i.customer_id,
        project_id: i.project_id,
        lv_id: i.lv_id,
        assigned_to: i.assigned_to,
        done: i.done,
    })
}

/// Verknüpfter Kunde, Projekt, Angebot oder Nutzer existiert nicht.
fn link_missing(e: db::SqlxError) -> ApiErr {
    if db::is_fk_violation(&e) {
        ApiErr::bad_request("Verknüpfter Kunde, Projekt, Angebot oder Nutzer nicht gefunden")
    } else {
        e.into()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListQuery {
    /// Auch erledigte.
    all: bool,
    /// Fällig bis einschließlich.
    until: Option<NaiveDate>,
    customer: Option<Uuid>,
    project: Option<Uuid>,
    lv: Option<Uuid>,
}

async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> Result<Json<Vec<Reminder>>, ApiErr> {
    let rows = db::reminders::list(
        &state.db,
        &ReminderFilter {
            open_only: !q.all,
            due_until: q.until,
            customer_id: q.customer,
            project_id: q.project,
            lv_id: q.lv,
            limit: LIST_LIMIT,
        },
    )
    .await?;
    Ok(Json(rows.into_iter().map(reminder).collect()))
}

async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(input): ApiJson<ReminderInput>,
) -> Result<Json<Reminder>, ApiErr> {
    let d = data(&input)?;
    let row = db::reminders::insert(&state.db, &d, user.user_id)
        .await
        .map_err(link_missing)?;
    Ok(Json(reminder(row)))
}

async fn update(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<ReminderInput>,
) -> Result<Json<Reminder>, ApiErr> {
    let d = data(&input)?;
    let row = db::reminders::update(&state.db, id, &d)
        .await
        .map_err(link_missing)?
        .ok_or_else(|| ApiErr::not_found("Wiedervorlage nicht gefunden"))?;
    Ok(Json(reminder(row)))
}

async fn remove(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, ApiErr> {
    if !db::reminders::delete(&state.db, id).await? {
        return Err(ApiErr::not_found("Wiedervorlage nicht gefunden"));
    }
    Ok(StatusCode::NO_CONTENT)
}
