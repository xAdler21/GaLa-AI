//! Materialbedarf der Angebote (`lv_material`), das Auslesen mit dem LLM (`lv_material_job`)
//! und die Aufgliederung der Einheitspreise (`lv_breakdown`). Dezimalzahlen als Text.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MaterialRow {
    pub id: Uuid,
    pub oz: String,
    pub kategorie: String,
    pub bezeichnung: String,
    pub einheit: String,
    pub menge_je_einheit: String,
    pub verlust_pct: String,
    pub preis: Option<String>,
    pub preis_ref: Option<Uuid>,
    pub source: String,
}

/// Felder einer Materialzeile (bereits geprüft).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MaterialData {
    pub oz: String,
    pub kategorie: String,
    pub bezeichnung: String,
    pub einheit: String,
    pub menge_je_einheit: String,
    pub verlust_pct: String,
}

macro_rules! columns {
    () => {
        "id, oz, kategorie, bezeichnung, einheit, menge_je_einheit::text AS menge_je_einheit, \
     verlust_pct::text AS verlust_pct, preis::text AS preis, preis_ref, source"
    };
}

pub async fn list(pool: &PgPool, lv_id: Uuid) -> Result<Vec<MaterialRow>, sqlx::Error> {
    sqlx::query_as::<_, MaterialRow>(concat!(
        "SELECT ",
        columns!(),
        " FROM lv_material WHERE lv_id = $1 ORDER BY oz, created_at, id"
    ))
    .bind(lv_id)
    .fetch_all(pool)
    .await
}

pub async fn insert(
    pool: &PgPool,
    lv_id: Uuid,
    d: &MaterialData,
    source: &str,
) -> Result<MaterialRow, sqlx::Error> {
    sqlx::query_as::<_, MaterialRow>(concat!(
        "INSERT INTO lv_material (lv_id, oz, kategorie, bezeichnung, einheit, menge_je_einheit, \
                                  verlust_pct, source) \
         VALUES ($1, $2, $3, $4, $5, $6::numeric, $7::numeric, $8) RETURNING ",
        columns!(),
        ""
    ))
    .bind(lv_id)
    .bind(&d.oz)
    .bind(&d.kategorie)
    .bind(&d.bezeichnung)
    .bind(&d.einheit)
    .bind(&d.menge_je_einheit)
    .bind(&d.verlust_pct)
    .bind(source)
    .fetch_one(pool)
    .await
}

/// Ändert eine Zeile; sie gilt danach als von Hand erfasst (ein neues Auslesen ersetzt sie nicht).
pub async fn update(
    pool: &PgPool,
    lv_id: Uuid,
    id: Uuid,
    d: &MaterialData,
) -> Result<Option<MaterialRow>, sqlx::Error> {
    sqlx::query_as::<_, MaterialRow>(concat!(
        "UPDATE lv_material SET oz = $3, kategorie = $4, bezeichnung = $5, einheit = $6, \
                menge_je_einheit = $7::numeric, verlust_pct = $8::numeric, source = 'manuell' \
         WHERE lv_id = $1 AND id = $2 RETURNING ",
        columns!(),
        ""
    ))
    .bind(lv_id)
    .bind(id)
    .bind(&d.oz)
    .bind(&d.kategorie)
    .bind(&d.bezeichnung)
    .bind(&d.einheit)
    .bind(&d.menge_je_einheit)
    .bind(&d.verlust_pct)
    .fetch_optional(pool)
    .await
}

pub async fn delete(pool: &PgPool, lv_id: Uuid, id: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query("DELETE FROM lv_material WHERE lv_id = $1 AND id = $2")
        .bind(lv_id)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

/// Ersetzt die ausgelesenen Zeilen einer Position. Von Hand erfasste und solche mit einem in der
/// Aufgliederung gewählten Preis bleiben; neue Zeilen, die eine davon doppeln (gleiche
/// Bezeichnung und Einheit), entfallen.
pub async fn replace_llm(
    pool: &PgPool,
    lv_id: Uuid,
    oz: &str,
    rows: &[MaterialData],
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "DELETE FROM lv_material \
         WHERE lv_id = $1 AND oz = $2 AND source = 'llm' AND preis IS NULL",
    )
    .bind(lv_id)
    .bind(oz)
    .execute(&mut *tx)
    .await?;
    let col = |f: fn(&MaterialData) -> &str| -> Vec<String> {
        rows.iter().map(|r| f(r).replace('\0', "")).collect()
    };
    sqlx::query(
        "INSERT INTO lv_material (lv_id, oz, kategorie, bezeichnung, einheit, menge_je_einheit, \
                                  verlust_pct, source) \
         SELECT $1, u.oz, u.kategorie, u.bezeichnung, u.einheit, u.menge::numeric, \
                u.verlust::numeric, 'llm' \
         FROM UNNEST($2::text[], $3::text[], $4::text[], $5::text[], $6::text[], $7::text[]) \
              AS u(oz, kategorie, bezeichnung, einheit, menge, verlust) \
         WHERE NOT EXISTS (SELECT 1 FROM lv_material m WHERE m.lv_id = $1 AND m.oz = u.oz \
                             AND lower(m.bezeichnung) = lower(u.bezeichnung) \
                             AND m.einheit = u.einheit)",
    )
    .bind(lv_id)
    .bind(col(|r| &r.oz))
    .bind(col(|r| &r.kategorie))
    .bind(col(|r| &r.bezeichnung))
    .bind(col(|r| &r.einheit))
    .bind(col(|r| &r.menge_je_einheit))
    .bind(col(|r| &r.verlust_pct))
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

// --- Auslesen mit dem LLM ------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct JobRow {
    pub lv_id: Uuid,
    pub state: String,
    pub done: i32,
    pub total: i32,
    pub error: Option<String>,
    pub requested_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

macro_rules! job_columns {
    () => {
        "lv_id, state, done, total, error, requested_at, finished_at"
    };
}

pub async fn job(pool: &PgPool, lv_id: Uuid) -> Result<Option<JobRow>, sqlx::Error> {
    sqlx::query_as::<_, JobRow>(concat!(
        "SELECT ",
        job_columns!(),
        " FROM lv_material_job WHERE lv_id = $1"
    ))
    .bind(lv_id)
    .fetch_optional(pool)
    .await
}

/// Stellt das Auslesen ein; läuft es schon oder wartet es, bleibt es dabei (`false`).
pub async fn job_request(pool: &PgPool, lv_id: Uuid, user: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "INSERT INTO lv_material_job (lv_id, state, requested_by) VALUES ($1, 'wartet', $2) \
         ON CONFLICT (lv_id) DO UPDATE SET state = 'wartet', done = 0, total = 0, error = NULL, \
                requested_by = $2, requested_at = now(), finished_at = NULL \
         WHERE lv_material_job.state NOT IN ('wartet', 'laeuft')",
    )
    .bind(lv_id)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Nimmt das älteste wartende Auslesen (Stand `laeuft`).
pub async fn job_claim(pool: &PgPool) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE lv_material_job SET state = 'laeuft' WHERE lv_id = ( \
             SELECT lv_id FROM lv_material_job WHERE state = 'wartet' \
             ORDER BY requested_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
         RETURNING lv_id",
    )
    .fetch_optional(pool)
    .await
}

pub async fn job_progress(
    pool: &PgPool,
    lv_id: Uuid,
    done: i32,
    total: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE lv_material_job SET done = $2, total = $3 WHERE lv_id = $1")
        .bind(lv_id)
        .bind(done)
        .bind(total)
        .execute(pool)
        .await?;
    Ok(())
}

/// Beendet das Auslesen: fertig oder mit Fehlertext.
pub async fn job_finish(
    pool: &PgPool,
    lv_id: Uuid,
    error: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE lv_material_job SET state = CASE WHEN $2::text IS NULL THEN 'fertig' ELSE 'fehler' END, \
                error = $2, finished_at = now() WHERE lv_id = $1",
    )
    .bind(lv_id)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// Beim Start: ein beim letzten Beenden laufendes Auslesen wartet wieder.
pub async fn job_reset_running(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let res = sqlx::query("UPDATE lv_material_job SET state = 'wartet' WHERE state = 'laeuft'")
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

// --- Aufgliederung -------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow, PartialEq)]
pub struct BreakdownRow {
    pub oz: String,
    pub minuten: String,
    pub geraet: String,
    pub fremd: String,
}

pub async fn breakdowns(pool: &PgPool, lv_id: Uuid) -> Result<Vec<BreakdownRow>, sqlx::Error> {
    sqlx::query_as::<_, BreakdownRow>(
        "SELECT oz, minuten::text AS minuten, geraet::text AS geraet, fremd::text AS fremd \
         FROM lv_breakdown WHERE lv_id = $1 ORDER BY oz",
    )
    .bind(lv_id)
    .fetch_all(pool)
    .await
}

/// Speichert die Aufgliederung einer Position und die Preise ihrer Materialzeilen in einer
/// Transaktion. `prices`: (Materialzeile, Preis, Lieferantenpreis); fremde Zeilen zählen nicht.
pub async fn save_breakdown(
    pool: &PgPool,
    lv_id: Uuid,
    b: &BreakdownRow,
    prices: &[(Uuid, Option<String>, Option<Uuid>)],
    user: Uuid,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO lv_breakdown (lv_id, oz, minuten, geraet, fremd, updated_by) \
         VALUES ($1, $2, $3::numeric, $4::numeric, $5::numeric, $6) \
         ON CONFLICT (lv_id, oz) DO UPDATE SET minuten = EXCLUDED.minuten, \
                geraet = EXCLUDED.geraet, fremd = EXCLUDED.fremd, \
                updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(lv_id)
    .bind(&b.oz)
    .bind(&b.minuten)
    .bind(&b.geraet)
    .bind(&b.fremd)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    for (id, preis, preis_ref) in prices {
        sqlx::query(
            "UPDATE lv_material SET preis = $4::numeric, preis_ref = $5 \
             WHERE lv_id = $1 AND id = $2 AND oz = $3",
        )
        .bind(lv_id)
        .bind(id)
        .bind(&b.oz)
        .bind(preis.as_deref())
        .bind(*preis_ref)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}
