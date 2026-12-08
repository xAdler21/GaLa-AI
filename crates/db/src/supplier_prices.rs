//! Lieferantenpreise (Preis-Cache, Tabelle `supplier_price`): Vorschläge aus Antworten und
//! bestätigte Preise mit Gültigkeit.

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PriceRow {
    /// Index des Suchtexts (1-basiert) bei [`similar`], sonst 1.
    pub query_idx: i32,
    pub id: Uuid,
    pub supplier_id: Uuid,
    pub supplier_name: String,
    pub supplier_email: String,
    pub inquiry_id: Option<Uuid>,
    pub inquiry_nr: Option<String>,
    pub bezeichnung: String,
    pub einheit: String,
    pub ep: String,
    pub mindestmenge: Option<String>,
    pub gueltig_bis: Option<NaiveDate>,
    pub hinweis: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub similarity: f32,
}

macro_rules! columns {
    () => {
        "p.id, p.supplier_id, s.name AS supplier_name, s.email AS supplier_email, p.inquiry_id, \
         i.nr AS inquiry_nr, p.bezeichnung, p.einheit, p.ep::text AS ep, \
         p.mindestmenge::text AS mindestmenge, p.gueltig_bis, p.hinweis, p.status, p.created_at"
    };
}

macro_rules! from {
    () => {
        " FROM supplier_price p JOIN supplier s ON s.id = p.supplier_id \
          LEFT JOIN inquiry i ON i.id = p.inquiry_id "
    };
}

/// Felder eines Preises (bereits geprüft).
#[derive(Debug, Clone, PartialEq)]
pub struct PriceData {
    pub supplier_id: Uuid,
    pub inquiry_id: Option<Uuid>,
    pub bezeichnung: String,
    pub einheit: String,
    pub ep: String,
    pub mindestmenge: Option<String>,
    pub gueltig_bis: Option<NaiveDate>,
    pub hinweis: String,
}

/// Preise einer Anfrage (Vorschläge und bestätigte), in Reihenfolge des Auslesens.
pub async fn for_inquiry(pool: &PgPool, inquiry_id: Uuid) -> Result<Vec<PriceRow>, sqlx::Error> {
    sqlx::query_as::<_, PriceRow>(concat!(
        "SELECT 1::int4 AS query_idx, ",
        columns!(),
        ", 0::float4 AS similarity",
        from!(),
        "WHERE p.inquiry_id = $1 ORDER BY p.created_at, p.bezeichnung"
    ))
    .bind(inquiry_id)
    .fetch_all(pool)
    .await
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<PriceRow>, sqlx::Error> {
    sqlx::query_as::<_, PriceRow>(concat!(
        "SELECT 1::int4 AS query_idx, ",
        columns!(),
        ", 0::float4 AS similarity",
        from!(),
        "WHERE p.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Preisauskunft: bestätigte Preise, deren Bezeichnung ein Wort enthält, das dem Suchtext ähnelt
/// (wie die Preis-Historie), ähnlichste und neueste zuerst. Ohne Suchtext die neuesten.
pub async fn search(
    pool: &PgPool,
    query: Option<&str>,
    supplier_id: Option<Uuid>,
    limit: i64,
) -> Result<Vec<PriceRow>, sqlx::Error> {
    let query = query.map(str::trim).filter(|q| !q.is_empty());
    sqlx::query_as::<_, PriceRow>(concat!(
        "SELECT 1::int4 AS query_idx, ",
        columns!(),
        ", CASE WHEN $1::text IS NULL THEN 0 ELSE word_similarity($1, p.bezeichnung) END::float4 \
           AS similarity",
        from!(),
        "WHERE p.status = 'bestaetigt' AND ($1::text IS NULL OR $1 <% p.bezeichnung) \
           AND ($2::uuid IS NULL OR p.supplier_id = $2) \
         ORDER BY similarity DESC, p.created_at DESC LIMIT $3"
    ))
    .bind(query)
    .bind(supplier_id)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Je Bezeichnung die bestätigten Preise mit ähnlicher Bezeichnung (Trigramm-Ähnlichkeit ab
/// 0,3), in einer Abfrage. Abgelaufene (gültig bis vor `valid_on`) fehlen; ohne Datum gelten sie.
pub async fn similar(
    pool: &PgPool,
    texts: &[String],
    valid_on: NaiveDate,
    per_query: i64,
) -> Result<Vec<PriceRow>, sqlx::Error> {
    sqlx::query_as::<_, PriceRow>(concat!(
        "SELECT q.ord::int4 AS query_idx, r.* \
         FROM unnest($1::text[]) WITH ORDINALITY AS q(t, ord) \
         CROSS JOIN LATERAL ( \
             SELECT ",
        columns!(),
        ", similarity(p.bezeichnung, q.t)::float4 AS similarity",
        from!(),
        "WHERE p.status = 'bestaetigt' AND p.bezeichnung % q.t \
               AND (p.gueltig_bis IS NULL OR p.gueltig_bis >= $2) \
             ORDER BY similarity DESC, p.created_at DESC LIMIT $3 \
         ) r"
    ))
    .bind(texts)
    .bind(valid_on)
    .bind(per_query)
    .fetch_all(pool)
    .await
}

/// Legt einen bestätigten Preis an (von Hand erfasst).
pub async fn insert(pool: &PgPool, d: &PriceData, user: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO supplier_price (supplier_id, inquiry_id, bezeichnung, einheit, ep, \
                                     mindestmenge, gueltig_bis, hinweis, status, confirmed_by, \
                                     confirmed_at) \
         VALUES ($1, $2, $3, $4, $5::numeric, $6::numeric, $7, $8, 'bestaetigt', $9, now()) \
         RETURNING id",
    )
    .bind(d.supplier_id)
    .bind(d.inquiry_id)
    .bind(&d.bezeichnung)
    .bind(&d.einheit)
    .bind(&d.ep)
    .bind(d.mindestmenge.as_deref())
    .bind(d.gueltig_bis)
    .bind(&d.hinweis)
    .bind(user)
    .fetch_one(pool)
    .await
}

/// Ändert einen Preis und bestätigt ihn. Lieferant und Anfrage bleiben.
pub async fn confirm(
    pool: &PgPool,
    id: Uuid,
    d: &PriceData,
    user: Uuid,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE supplier_price SET bezeichnung = $2, einheit = $3, ep = $4::numeric, \
                mindestmenge = $5::numeric, gueltig_bis = $6, hinweis = $7, \
                status = 'bestaetigt', confirmed_by = $8, confirmed_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(&d.bezeichnung)
    .bind(&d.einheit)
    .bind(&d.ep)
    .bind(d.mindestmenge.as_deref())
    .bind(d.gueltig_bis)
    .bind(&d.hinweis)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Löscht einen Preis; Materialzeilen, die ihn nutzen, behalten den Betrag ohne Verweis.
pub async fn delete(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE lv_material SET preis_ref = NULL WHERE preis_ref = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let res = sqlx::query("DELETE FROM supplier_price WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(res.rows_affected() > 0)
}
