//! Kunden (Tabelle `customer`). Kunden mit Projekten lassen sich nicht löschen, nur archivieren.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CustomerRow {
    pub id: Uuid,
    pub nr: i32,
    pub kind: String,
    pub name: String,
    pub contact: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub phone: String,
    pub mobile: String,
    pub email: String,
    pub notes: String,
    pub archived: bool,
    pub project_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Felder zum Anlegen und Ändern (bereits geprüft).
#[derive(Debug, Clone, Default)]
pub struct CustomerData {
    pub kind: String,
    pub name: String,
    pub contact: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub phone: String,
    pub mobile: String,
    pub email: String,
    pub notes: String,
    pub archived: bool,
}

macro_rules! columns {
    () => {
        "c.id, c.nr, c.kind, c.name, c.contact, c.street, c.zip, c.city, c.phone, c.mobile, \
         c.email, c.notes, c.archived, \
         (SELECT count(*) FROM project p WHERE p.customer_id = c.id) AS project_count, \
         c.created_at, c.updated_at"
    };
}

/// Sucht in Name, Ansprechpartner, Ort und E-Mail (Teilwort) oder nach der Kundennummer.
/// Archivierte nur mit `archived`.
pub async fn list(
    pool: &PgPool,
    query: Option<&str>,
    archived: bool,
    limit: i64,
) -> Result<Vec<CustomerRow>, sqlx::Error> {
    let query = query.map(str::trim).filter(|q| !q.is_empty());
    sqlx::query_as::<_, CustomerRow>(concat!(
        "SELECT ",
        columns!(),
        " FROM customer c \
         WHERE ($1::text IS NULL \
                OR (c.name || ' ' || c.contact || ' ' || c.city || ' ' || c.email) ILIKE $2 \
                OR c.nr::text = $1) \
           AND (NOT c.archived OR $3) \
         ORDER BY c.archived, lower(c.name), c.nr LIMIT $4"
    ))
    .bind(query)
    .bind(query.map(crate::like_pattern))
    .bind(archived)
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<CustomerRow>, sqlx::Error> {
    sqlx::query_as::<_, CustomerRow>(concat!(
        "SELECT ",
        columns!(),
        " FROM customer c WHERE c.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub async fn insert(
    pool: &PgPool,
    d: &CustomerData,
    created_by: Uuid,
) -> Result<CustomerRow, sqlx::Error> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO customer (kind, name, contact, street, zip, city, phone, mobile, email, \
                               notes, archived, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING id",
    )
    .bind(&d.kind)
    .bind(&d.name)
    .bind(&d.contact)
    .bind(&d.street)
    .bind(&d.zip)
    .bind(&d.city)
    .bind(&d.phone)
    .bind(&d.mobile)
    .bind(&d.email)
    .bind(&d.notes)
    .bind(d.archived)
    .bind(created_by)
    .fetch_one(pool)
    .await?;
    get(pool, id).await?.ok_or(sqlx::Error::RowNotFound)
}

pub async fn update(
    pool: &PgPool,
    id: Uuid,
    d: &CustomerData,
) -> Result<Option<CustomerRow>, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE customer SET kind = $2, name = $3, contact = $4, street = $5, zip = $6, \
                city = $7, phone = $8, mobile = $9, email = $10, notes = $11, archived = $12, \
                updated_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(&d.kind)
    .bind(&d.name)
    .bind(&d.contact)
    .bind(&d.street)
    .bind(&d.zip)
    .bind(&d.city)
    .bind(&d.phone)
    .bind(&d.mobile)
    .bind(&d.email)
    .bind(&d.notes)
    .bind(d.archived)
    .execute(pool)
    .await?;
    if res.rows_affected() == 0 {
        return Ok(None);
    }
    get(pool, id).await
}

/// Löscht den Kunden. Hat er noch Projekte, scheitert das an der Fremdschlüssel-Bedingung
/// ([`crate::is_fk_violation`]).
pub async fn delete(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query("DELETE FROM customer WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}
