//! Lieferanten (Tabelle `supplier`). Lieferanten mit Anfragen lassen sich nicht löschen, nur
//! archivieren.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SupplierRow {
    pub id: Uuid,
    pub name: String,
    pub contact: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub phone: String,
    pub email: String,
    pub categories: Vec<String>,
    pub notes: String,
    pub archived: bool,
    pub inquiry_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Felder zum Anlegen und Ändern (bereits geprüft).
#[derive(Debug, Clone, Default)]
pub struct SupplierData {
    pub name: String,
    pub contact: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub phone: String,
    pub email: String,
    pub categories: Vec<String>,
    pub notes: String,
    pub archived: bool,
}

macro_rules! columns {
    () => {
        "s.id, s.name, s.contact, s.street, s.zip, s.city, s.phone, s.email, s.categories, \
         s.notes, s.archived, \
         (SELECT count(*) FROM inquiry i WHERE i.supplier_id = s.id) AS inquiry_count, \
         s.created_at, s.updated_at"
    };
}

/// Sucht in Name, Ansprechpartner, Ort und E-Mail (Teilwort). Archivierte nur mit `archived`.
pub async fn list(
    pool: &PgPool,
    query: Option<&str>,
    archived: bool,
    limit: i64,
) -> Result<Vec<SupplierRow>, sqlx::Error> {
    let query = query.map(str::trim).filter(|q| !q.is_empty());
    sqlx::query_as::<_, SupplierRow>(concat!(
        "SELECT ",
        columns!(),
        " FROM supplier s \
         WHERE ($1::text IS NULL \
                OR (s.name || ' ' || s.contact || ' ' || s.city || ' ' || s.email) ILIKE $1) \
           AND (NOT s.archived OR $2) \
         ORDER BY s.archived, lower(s.name) LIMIT $3"
    ))
    .bind(query.map(crate::like_pattern))
    .bind(archived)
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<SupplierRow>, sqlx::Error> {
    sqlx::query_as::<_, SupplierRow>(concat!(
        "SELECT ",
        columns!(),
        " FROM supplier s WHERE s.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub async fn insert(
    pool: &PgPool,
    d: &SupplierData,
    created_by: Uuid,
) -> Result<SupplierRow, sqlx::Error> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO supplier (name, contact, street, zip, city, phone, email, categories, \
                               notes, archived, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id",
    )
    .bind(&d.name)
    .bind(&d.contact)
    .bind(&d.street)
    .bind(&d.zip)
    .bind(&d.city)
    .bind(&d.phone)
    .bind(&d.email)
    .bind(&d.categories)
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
    d: &SupplierData,
) -> Result<Option<SupplierRow>, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE supplier SET name = $2, contact = $3, street = $4, zip = $5, city = $6, \
                phone = $7, email = $8, categories = $9, notes = $10, archived = $11, \
                updated_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(&d.name)
    .bind(&d.contact)
    .bind(&d.street)
    .bind(&d.zip)
    .bind(&d.city)
    .bind(&d.phone)
    .bind(&d.email)
    .bind(&d.categories)
    .bind(&d.notes)
    .bind(d.archived)
    .execute(pool)
    .await?;
    if res.rows_affected() == 0 {
        return Ok(None);
    }
    get(pool, id).await
}

/// Löscht den Lieferanten. Hat er noch Anfragen, scheitert das an der Fremdschlüssel-Bedingung
/// ([`crate::is_fk_violation`]); seine Lieferantenpreise gehen mit.
pub async fn delete(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query("DELETE FROM supplier WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}
