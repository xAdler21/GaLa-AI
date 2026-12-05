//! Leistungsverzeichnisse und Angebote (Tabelle `lv`). Das LV selbst liegt als JSON vor; die
//! Typen (`lv_model::Lv`) kennt erst der Coordinator.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::projects::lv_net;

/// Zeile ohne Originaldatei und LV (für die Liste).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LvRow {
    pub id: Uuid,
    pub name: String,
    pub format: String,
    pub file_name: String,
    pub positions: i32,
    pub priced: i32,
    pub total: String,
    pub revision: i32,
    pub created_by: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub status: String,
    pub offer_nr: Option<String>,
    pub project_id: Option<Uuid>,
    pub project_nr: Option<String>,
    pub project_name: Option<String>,
    pub customer_name: Option<String>,
    pub due_at: Option<DateTime<Utc>>,
    pub submitted_at: Option<DateTime<Utc>>,
    /// Nachlass in Prozent, als Text.
    pub discount_pct: String,
    pub notes: String,
}

/// Vollständiger Datensatz.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LvFull {
    #[sqlx(flatten)]
    pub row: LvRow,
    pub original: Vec<u8>,
    pub lv: serde_json::Value,
    pub warnings: serde_json::Value,
}

/// Kennzahlen, die mit dem LV gespeichert werden.
#[derive(Debug, Clone)]
pub struct LvStats {
    pub positions: i32,
    pub priced: i32,
    pub total: String,
}

pub struct NewLv<'a> {
    pub name: &'a str,
    pub format: &'a str,
    pub file_name: &'a str,
    pub original: &'a [u8],
    pub lv: serde_json::Value,
    pub warnings: serde_json::Value,
    pub stats: LvStats,
    pub created_by: Uuid,
    pub project_id: Option<Uuid>,
}

/// Angebotsdaten ohne Preise (bereits geprüft).
#[derive(Debug, Clone)]
pub struct LvMeta {
    pub name: String,
    pub project_id: Option<Uuid>,
    pub status: String,
    pub due_at: Option<DateTime<Utc>>,
    /// Dezimalzahl als Text, z. B. `2.5`.
    pub discount_pct: String,
    pub notes: String,
}

macro_rules! row_columns {
    () => {
        "l.id, l.name, l.format, l.file_name, l.positions, l.priced, l.total, l.revision, \
         u.username AS created_by, l.created_at, l.updated_at, l.status, l.offer_nr, \
         l.project_id, p.nr AS project_nr, p.name AS project_name, c.name AS customer_name, \
         l.due_at, l.submitted_at, l.discount_pct::text AS discount_pct, l.notes"
    };
}

macro_rules! from {
    () => {
        " FROM lv l LEFT JOIN app_user u ON u.id = l.created_by \
          LEFT JOIN project p ON p.id = l.project_id \
          LEFT JOIN customer c ON c.id = p.customer_id "
    };
}

pub async fn insert(pool: &PgPool, n: NewLv<'_>) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO lv (name, format, file_name, original, lv, warnings, positions, priced, total, \
                         created_by, project_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id",
    )
    .bind(n.name)
    .bind(n.format)
    .bind(n.file_name)
    .bind(n.original)
    .bind(n.lv)
    .bind(n.warnings)
    .bind(n.stats.positions)
    .bind(n.stats.priced)
    .bind(n.stats.total)
    .bind(n.created_by)
    .bind(n.project_id)
    .fetch_one(pool)
    .await
}

/// Filter für [`list`]; alle Bedingungen gelten zusammen.
#[derive(Debug, Clone, Default)]
pub struct LvFilter<'a> {
    pub project_id: Option<Uuid>,
    pub status: Option<&'a str>,
    /// Nur mit Abgabetermin bis zu diesem Zeitpunkt.
    pub due_before: Option<DateTime<Utc>>,
    /// Nach Abgabetermin statt nach letzter Änderung sortieren.
    pub by_due: bool,
    /// 0: alle.
    pub limit: i64,
}

pub async fn list(pool: &PgPool, f: &LvFilter<'_>) -> Result<Vec<LvRow>, sqlx::Error> {
    sqlx::query_as::<_, LvRow>(concat!(
        "SELECT ",
        row_columns!(),
        from!(),
        "WHERE ($1::uuid IS NULL OR l.project_id = $1) \
           AND ($2::text IS NULL OR l.status = $2) \
           AND ($3::timestamptz IS NULL OR l.due_at <= $3) \
         ORDER BY CASE WHEN $4 THEN l.due_at END, l.updated_at DESC \
         LIMIT CASE WHEN $5 > 0 THEN $5 END"
    ))
    .bind(f.project_id)
    .bind(f.status)
    .bind(f.due_before)
    .bind(f.by_due)
    .bind(f.limit)
    .fetch_all(pool)
    .await
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<LvFull>, sqlx::Error> {
    sqlx::query_as::<_, LvFull>(concat!(
        "SELECT ",
        row_columns!(),
        ", l.original, l.lv, l.warnings",
        from!(),
        "WHERE l.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub async fn get_row(pool: &PgPool, id: Uuid) -> Result<Option<LvRow>, sqlx::Error> {
    sqlx::query_as::<_, LvRow>(concat!(
        "SELECT ",
        row_columns!(),
        from!(),
        "WHERE l.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Speichert das LV, wenn niemand seit `revision` gespeichert hat. Gibt die neue Revision
/// zurück, `None` bei Konflikt oder unbekannter ID.
pub async fn update(
    pool: &PgPool,
    id: Uuid,
    revision: i32,
    lv: serde_json::Value,
    stats: LvStats,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE lv SET lv = $3, positions = $4, priced = $5, total = $6, \
         revision = revision + 1, updated_at = now() \
         WHERE id = $1 AND revision = $2 RETURNING revision",
    )
    .bind(id)
    .bind(revision)
    .bind(lv)
    .bind(stats.positions)
    .bind(stats.priced)
    .bind(stats.total)
    .fetch_optional(pool)
    .await
}

/// Ändert die Angebotsdaten (nicht die Revision). Beim Wechsel auf „abgegeben“ wird das
/// Abgabedatum gesetzt, falls es fehlt. `false` bei unbekannter ID.
pub async fn update_meta(pool: &PgPool, id: Uuid, m: &LvMeta) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE lv SET name = $2, project_id = $3, \
                status_changed_at = CASE WHEN status <> $4 THEN now() ELSE status_changed_at END, \
                submitted_at = CASE WHEN $4 = 'abgegeben' AND submitted_at IS NULL THEN now() \
                                    ELSE submitted_at END, \
                status = $4, due_at = $5, discount_pct = $6::numeric, notes = $7, \
                updated_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(&m.name)
    .bind(m.project_id)
    .bind(&m.status)
    .bind(m.due_at)
    .bind(&m.discount_pct)
    .bind(&m.notes)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Vergibt die nächste Angebotsnummer, falls das Angebot noch keine hat, und gibt die Nummer
/// zurück (`None` bei unbekannter ID).
pub async fn assign_offer_nr(pool: &PgPool, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let current: Option<Option<String>> =
        sqlx::query_scalar("SELECT offer_nr FROM lv WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let nr = match current {
        None => return Ok(None),
        Some(Some(nr)) => nr,
        Some(None) => {
            let nr = crate::counters::next(&mut *tx, "A").await?;
            sqlx::query("UPDATE lv SET offer_nr = $2 WHERE id = $1")
                .bind(id)
                .bind(&nr)
                .execute(&mut *tx)
                .await?;
            nr
        }
    };
    tx.commit().await?;
    Ok(Some(nr))
}

pub async fn delete(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query("DELETE FROM lv WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

/// Kennzahlen für die Startseite; Summen netto nach Nachlass, als Text.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OfferStats {
    pub draft_count: i64,
    pub draft_total: String,
    pub submitted_count: i64,
    pub submitted_total: String,
    /// Beauftragt bzw. verloren in den letzten 12 Monaten (Statuswechsel).
    pub won_count: i64,
    pub won_total: String,
    pub lost_count: i64,
    /// Projekte im Auftrag oder in Ausführung.
    pub active_projects: i64,
}

pub async fn offer_stats(pool: &PgPool) -> Result<OfferStats, sqlx::Error> {
    sqlx::query_as::<_, OfferStats>(concat!(
        "SELECT count(*) FILTER (WHERE l.status = 'entwurf') AS draft_count, \
                coalesce(sum(",
        lv_net!(),
        ") FILTER (WHERE l.status = 'entwurf'), 0)::text AS draft_total, \
                count(*) FILTER (WHERE l.status = 'abgegeben') AS submitted_count, \
                coalesce(sum(",
        lv_net!(),
        ") FILTER (WHERE l.status = 'abgegeben'), 0)::text AS submitted_total, \
                count(*) FILTER (WHERE l.status = 'beauftragt' AND l.recent) AS won_count, \
                coalesce(sum(",
        lv_net!(),
        ") FILTER (WHERE l.status = 'beauftragt' AND l.recent), 0)::text AS won_total, \
                count(*) FILTER (WHERE l.status = 'verloren' AND l.recent) AS lost_count, \
                (SELECT count(*) FROM project p \
                 WHERE p.status IN ('auftrag', 'ausfuehrung') AND NOT p.archived) AS active_projects \
         FROM (SELECT *, coalesce(status_changed_at, updated_at) > now() - interval '12 months' \
                         AS recent FROM lv) l"
    ))
    .fetch_one(pool)
    .await
}
