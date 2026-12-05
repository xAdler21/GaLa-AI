//! Projekte (Bauvorhaben, Tabelle `project`). Die Nummer P-JJJJ-NNNN kommt aus
//! [`crate::counters`]. Projekte mit Angeboten lassen sich nicht löschen, nur archivieren.

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProjectRow {
    pub id: Uuid,
    pub nr: String,
    pub name: String,
    pub customer_id: Option<Uuid>,
    pub customer_nr: Option<i32>,
    pub customer_name: Option<String>,
    pub status: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub notes: String,
    pub archived: bool,
    pub offer_count: i64,
    /// Summe netto nach Nachlass ohne verlorene und zurückgezogene Angebote, als Text.
    pub offer_total: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Felder zum Anlegen und Ändern (bereits geprüft).
#[derive(Debug, Clone, Default)]
pub struct ProjectData {
    pub name: String,
    pub customer_id: Option<Uuid>,
    pub status: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub notes: String,
    pub archived: bool,
}

/// Netto nach Nachlass eines Angebots (`l` = Tabelle `lv`), auf Cent gerundet.
/// Gleiche Reihenfolge wie `api_types::client::offer_totals`: Netto auf Cent, Nachlass
/// auf Cent, dann abziehen (sonst weicht die Summe um einen Cent ab).
macro_rules! lv_net {
    () => {
        "(round(l.total::numeric, 2)           - round(round(l.total::numeric, 2) * l.discount_pct / 100, 2))"
    };
}
pub(crate) use lv_net;

macro_rules! columns {
    () => {
        concat!(
            "p.id, p.nr, p.name, p.customer_id, c.nr AS customer_nr, c.name AS customer_name, \
             p.status, p.street, p.zip, p.city, p.start_date, p.end_date, p.notes, p.archived, \
             (SELECT count(*) FROM lv l WHERE l.project_id = p.id) AS offer_count, \
             (SELECT coalesce(sum(",
            lv_net!(),
            "), 0)::text FROM lv l \
              WHERE l.project_id = p.id AND l.status NOT IN ('verloren', 'zurueckgezogen')) \
              AS offer_total, \
             p.created_at, p.updated_at"
        )
    };
}

/// Filter für [`list`].
#[derive(Debug, Clone, Default)]
pub struct ProjectFilter<'a> {
    /// Teilwort in Nummer, Name, Ort oder Kundenname.
    pub query: Option<&'a str>,
    pub status: Option<&'a str>,
    pub customer_id: Option<Uuid>,
    pub archived: bool,
    pub limit: i64,
}

pub async fn list(pool: &PgPool, f: &ProjectFilter<'_>) -> Result<Vec<ProjectRow>, sqlx::Error> {
    let query = f.query.map(str::trim).filter(|q| !q.is_empty());
    sqlx::query_as::<_, ProjectRow>(concat!(
        "SELECT ",
        columns!(),
        " FROM project p LEFT JOIN customer c ON c.id = p.customer_id \
         WHERE ($1::text IS NULL \
                OR (p.nr || ' ' || p.name || ' ' || p.city) ILIKE $1 \
                OR c.name ILIKE $1) \
           AND ($2::text IS NULL OR p.status = $2) \
           AND ($3::uuid IS NULL OR p.customer_id = $3) \
           AND (NOT p.archived OR $4) \
         ORDER BY p.archived, p.updated_at DESC LIMIT $5"
    ))
    .bind(query.map(crate::like_pattern))
    .bind(f.status)
    .bind(f.customer_id)
    .bind(f.archived)
    .bind(f.limit)
    .fetch_all(pool)
    .await
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<ProjectRow>, sqlx::Error> {
    sqlx::query_as::<_, ProjectRow>(concat!(
        "SELECT ",
        columns!(),
        " FROM project p LEFT JOIN customer c ON c.id = p.customer_id WHERE p.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Legt das Projekt mit der nächsten Projektnummer an.
pub async fn insert(
    pool: &PgPool,
    d: &ProjectData,
    created_by: Uuid,
) -> Result<ProjectRow, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let nr = crate::counters::next(&mut *tx, "P").await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO project (nr, name, customer_id, status, street, zip, city, start_date, \
                              end_date, notes, archived, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING id",
    )
    .bind(&nr)
    .bind(&d.name)
    .bind(d.customer_id)
    .bind(&d.status)
    .bind(&d.street)
    .bind(&d.zip)
    .bind(&d.city)
    .bind(d.start_date)
    .bind(d.end_date)
    .bind(&d.notes)
    .bind(d.archived)
    .bind(created_by)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    get(pool, id).await?.ok_or(sqlx::Error::RowNotFound)
}

pub async fn update(
    pool: &PgPool,
    id: Uuid,
    d: &ProjectData,
) -> Result<Option<ProjectRow>, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE project SET name = $2, customer_id = $3, status = $4, street = $5, zip = $6, \
                city = $7, start_date = $8, end_date = $9, notes = $10, archived = $11, \
                updated_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(&d.name)
    .bind(d.customer_id)
    .bind(&d.status)
    .bind(&d.street)
    .bind(&d.zip)
    .bind(&d.city)
    .bind(d.start_date)
    .bind(d.end_date)
    .bind(&d.notes)
    .bind(d.archived)
    .execute(pool)
    .await?;
    if res.rows_affected() == 0 {
        return Ok(None);
    }
    get(pool, id).await
}

/// Rückt den Status vor, wenn er noch auf einer der Stufen `from` steht (z. B. bei Abgabe
/// eines Angebots von „anfrage“ auf „angebot“).
pub async fn advance_status(
    pool: &PgPool,
    id: Uuid,
    from: &[&str],
    to: &str,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE project SET status = $2, updated_at = now() WHERE id = $1 AND status = ANY($3)",
    )
    .bind(id)
    .bind(to)
    .bind(from)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Löscht das Projekt. Hat es noch Angebote, scheitert das an der Fremdschlüssel-Bedingung
/// ([`crate::is_fk_violation`]).
pub async fn delete(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}
