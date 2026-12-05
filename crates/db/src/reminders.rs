//! Wiedervorlagen (Tabelle `reminder`): Aufgaben mit Datum, optional an Kunde, Projekt oder
//! Angebot gebunden. Sie verschwinden mit dem verknüpften Datensatz.

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReminderRow {
    pub id: Uuid,
    pub title: String,
    pub due_date: NaiveDate,
    pub done_at: Option<DateTime<Utc>>,
    pub customer_id: Option<Uuid>,
    pub customer_name: Option<String>,
    pub project_id: Option<Uuid>,
    pub project_label: Option<String>,
    pub lv_id: Option<Uuid>,
    pub lv_name: Option<String>,
    pub assigned_to: Option<Uuid>,
    pub assigned_name: Option<String>,
    pub created_by: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Felder zum Anlegen und Ändern (bereits geprüft).
#[derive(Debug, Clone)]
pub struct ReminderData {
    pub title: String,
    pub due_date: NaiveDate,
    pub customer_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub lv_id: Option<Uuid>,
    pub assigned_to: Option<Uuid>,
    pub done: bool,
}

/// Filter für [`list`]; alle Bedingungen gelten zusammen.
#[derive(Debug, Clone, Default)]
pub struct ReminderFilter {
    pub open_only: bool,
    /// Fällig bis einschließlich.
    pub due_until: Option<NaiveDate>,
    pub customer_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub lv_id: Option<Uuid>,
    pub limit: i64,
}

macro_rules! select {
    () => {
        "SELECT r.id, r.title, r.due_date, r.done_at, r.customer_id, c.name AS customer_name, \
                r.project_id, p.nr || ' ' || p.name AS project_label, r.lv_id, l.name AS lv_name, \
                r.assigned_to, a.username AS assigned_name, cb.username AS created_by, r.created_at \
         FROM reminder r \
         LEFT JOIN customer c ON c.id = r.customer_id \
         LEFT JOIN project p ON p.id = r.project_id \
         LEFT JOIN lv l ON l.id = r.lv_id \
         LEFT JOIN app_user a ON a.id = r.assigned_to \
         LEFT JOIN app_user cb ON cb.id = r.created_by "
    };
}

/// Offene zuerst (nach Fälligkeit), erledigte danach (zuletzt erledigte zuerst).
pub async fn list(pool: &PgPool, f: &ReminderFilter) -> Result<Vec<ReminderRow>, sqlx::Error> {
    sqlx::query_as::<_, ReminderRow>(concat!(
        select!(),
        "WHERE (NOT $1 OR r.done_at IS NULL) \
           AND ($2::date IS NULL OR r.due_date <= $2) \
           AND ($3::uuid IS NULL OR r.customer_id = $3) \
           AND ($4::uuid IS NULL OR r.project_id = $4) \
           AND ($5::uuid IS NULL OR r.lv_id = $5) \
         ORDER BY r.done_at IS NOT NULL, r.done_at DESC, r.due_date, r.created_at \
         LIMIT $6"
    ))
    .bind(f.open_only)
    .bind(f.due_until)
    .bind(f.customer_id)
    .bind(f.project_id)
    .bind(f.lv_id)
    .bind(f.limit)
    .fetch_all(pool)
    .await
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<ReminderRow>, sqlx::Error> {
    sqlx::query_as::<_, ReminderRow>(concat!(select!(), "WHERE r.id = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn insert(
    pool: &PgPool,
    d: &ReminderData,
    created_by: Uuid,
) -> Result<ReminderRow, sqlx::Error> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO reminder (title, due_date, customer_id, project_id, lv_id, assigned_to, \
                               done_at, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, CASE WHEN $7 THEN now() END, $8) RETURNING id",
    )
    .bind(&d.title)
    .bind(d.due_date)
    .bind(d.customer_id)
    .bind(d.project_id)
    .bind(d.lv_id)
    .bind(d.assigned_to)
    .bind(d.done)
    .bind(created_by)
    .fetch_one(pool)
    .await?;
    get(pool, id).await?.ok_or(sqlx::Error::RowNotFound)
}

/// Ändert die Wiedervorlage; der Erledigt-Zeitpunkt bleibt beim erneuten Speichern erhalten.
pub async fn update(
    pool: &PgPool,
    id: Uuid,
    d: &ReminderData,
) -> Result<Option<ReminderRow>, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE reminder SET title = $2, due_date = $3, customer_id = $4, project_id = $5, \
                lv_id = $6, assigned_to = $7, \
                done_at = CASE WHEN $8 THEN coalesce(done_at, now()) END \
         WHERE id = $1",
    )
    .bind(id)
    .bind(&d.title)
    .bind(d.due_date)
    .bind(d.customer_id)
    .bind(d.project_id)
    .bind(d.lv_id)
    .bind(d.assigned_to)
    .bind(d.done)
    .execute(pool)
    .await?;
    if res.rows_affected() == 0 {
        return Ok(None);
    }
    get(pool, id).await
}

pub async fn delete(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query("DELETE FROM reminder WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}
