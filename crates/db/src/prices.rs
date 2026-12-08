//! Preis-Historie (Tabelle `price_ref`): Einheitspreise aus GAEB- und PDF-Abgaben im Archiv
//! (Worker) und aus eigenen Angeboten der App (abgegeben, beauftragt, verloren).

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgPool;
use uuid::Uuid;

/// Herkunft einer Zeile: Dokument im Archiv oder Angebot der App.
macro_rules! from_refs {
    () => {
        " FROM price_ref p LEFT JOIN document d ON d.id = p.document_id \
          LEFT JOIN lv l ON l.id = p.lv_id "
    };
}

/// Dateidatum bzw. Angebotsdatum (12 Uhr UTC, damit der Kalendertag überall gleich bleibt).
macro_rules! datum {
    () => {
        "coalesce((p.offer_date + time '12:00') AT TIME ZONE 'UTC', d.mtime)"
    };
}

/// Treffer zu einem Suchtext; `query_idx` ist der 1-basierte Index in der Suchliste.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PriceHit {
    pub query_idx: i32,
    /// `price_ref.id`.
    pub id: i64,
    pub ep: String,
    pub menge: Option<String>,
    pub einheit: Option<String>,
    pub kurztext: String,
    pub lv_name: String,
    pub phase: i16,
    /// Pfad im Archiv; leer bei eigenen Angeboten.
    pub rel_path: String,
    /// Dateidatum bzw. Angebotsdatum.
    pub mtime: DateTime<Utc>,
    pub similarity: f32,
    /// Status des eigenen Angebots (`lv.status`), sonst `None`.
    pub own_status: Option<String>,
}

/// Je Suchtext die `per_query` ähnlichsten Kurztexte (Trigramm-Ähnlichkeit ab 0,3), in einer
/// Abfrage für das ganze LV. Gleicher Kurztext mit gleichem Preis (GAEB und PDF desselben
/// Angebots, mehrere Fassungen, Kopien eines Angebots) zählt nur einmal, mit dem neuesten Datum.
/// Zeilen des Angebots `exclude_lv` bleiben außen vor (es schlägt sich nicht selbst vor).
pub async fn similar(
    pool: &PgPool,
    texts: &[String],
    per_query: i64,
    exclude_lv: Option<Uuid>,
) -> Result<Vec<PriceHit>, sqlx::Error> {
    sqlx::query_as::<_, PriceHit>(concat!(
        "SELECT q.ord::int4 AS query_idx, r.* \
         FROM unnest($1::text[]) WITH ORDINALITY AS q(t, ord) \
         CROSS JOIN LATERAL ( \
             SELECT * FROM ( \
                 SELECT DISTINCT ON (p.kurztext, p.ep, p.einheit) \
                        p.id, p.ep::text AS ep, p.menge::text AS menge, p.einheit, p.kurztext, \
                        p.lv_name, p.phase, coalesce(d.rel_path, '') AS rel_path, ",
        datum!(),
        " AS mtime, similarity(p.kurztext, q.t)::float4 AS similarity, l.status AS own_status",
        from_refs!(),
        "WHERE p.kurztext % q.t AND ($3::uuid IS NULL OR p.lv_id IS DISTINCT FROM $3::uuid) \
                 ORDER BY p.kurztext, p.ep, p.einheit, mtime DESC \
             ) u \
             ORDER BY similarity DESC, mtime DESC \
             LIMIT $2 \
         ) r"
    ))
    .bind(texts)
    .bind(per_query)
    .bind(exclude_lv)
    .fetch_all(pool)
    .await
}

/// Anzahl der Preise und Dokumente in der Historie (für das Admin-Panel).
pub async fn stats(pool: &PgPool) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as("SELECT count(*), count(DISTINCT coalesce(document_id, lv_id)) FROM price_ref")
        .fetch_one(pool)
        .await
}

/// Preisauskunft: frühere Preise, deren Kurztext ein Wort enthält, das dem Suchtext ähnelt
/// (Wortähnlichkeit ab 0,6, `<%`), ähnlichste und neueste zuerst. `query_idx` ist immer 1.
pub async fn search(pool: &PgPool, query: &str, limit: i64) -> Result<Vec<PriceHit>, sqlx::Error> {
    sqlx::query_as::<_, PriceHit>(concat!(
        "SELECT 1::int4 AS query_idx, u.* \
         FROM ( \
             SELECT DISTINCT ON (p.kurztext, p.ep, p.einheit) \
                    p.id, p.ep::text AS ep, p.menge::text AS menge, p.einheit, p.kurztext, \
                    p.lv_name, p.phase, coalesce(d.rel_path, '') AS rel_path, ",
        datum!(),
        " AS mtime, word_similarity($1, p.kurztext)::float4 AS similarity, l.status AS own_status",
        from_refs!(),
        "WHERE $1 <% p.kurztext \
             ORDER BY p.kurztext, p.ep, p.einheit, mtime DESC \
         ) u \
         ORDER BY similarity DESC, mtime DESC LIMIT $2"
    ))
    .bind(query)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Eine Zeile der ganzen Historie (Backtest).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct HistRow {
    pub id: i64,
    /// Dokument bzw. Angebot.
    pub grp: String,
    pub kurztext: String,
    pub langtext: String,
    pub einheit: Option<String>,
    pub menge: Option<String>,
    pub ep: String,
    pub datum: NaiveDate,
    pub phase: i16,
    pub own_status: Option<String>,
}

/// Alle Preise mit EP > 0, älteste zuerst.
pub async fn history(pool: &PgPool) -> Result<Vec<HistRow>, sqlx::Error> {
    sqlx::query_as::<_, HistRow>(concat!(
        "SELECT p.id, coalesce(p.document_id, p.lv_id)::text AS grp, p.kurztext, p.langtext, \
                p.einheit, p.menge::text AS menge, p.ep::text AS ep, (",
        datum!(),
        ")::date AS datum, p.phase, l.status AS own_status",
        from_refs!(),
        "WHERE p.ep > 0 ORDER BY datum, p.id"
    ))
    .fetch_all(pool)
    .await
}

/// Eine bepreiste Position eines eigenen Angebots.
#[derive(Debug, Clone, PartialEq)]
pub struct OfferPrice {
    pub oz: String,
    pub kurztext: String,
    pub langtext: String,
    /// Dezimalzahlen als Text.
    pub menge: Option<String>,
    pub einheit: Option<String>,
    pub ep: String,
}

/// Status, mit denen ein Angebot in die Historie eingeht.
pub const LEARN_STATUS: [&str; 3] = ["abgegeben", "beauftragt", "verloren"];

type OfferHead = (
    String,
    String,
    Option<String>,
    Option<DateTime<Utc>>,
    serde_json::Value,
);

/// Gleicht die Historie mit einem Angebot ab: Bei Status abgegeben, beauftragt oder verloren
/// stehen seine Preise (aus `rows`, gebaut aus dem LV-JSON) in `price_ref`, sonst keine. Die Zeile
/// des Angebots ist dabei gesperrt, so überholt ein älterer Stand nie einen neueren. Gibt die
/// Anzahl der Zeilen zurück.
pub async fn sync_offer(
    pool: &PgPool,
    lv_id: Uuid,
    rows: impl FnOnce(&serde_json::Value) -> Vec<OfferPrice>,
) -> Result<usize, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let lv: Option<OfferHead> = sqlx::query_as(
        "SELECT status, name, offer_nr, submitted_at, lv FROM lv WHERE id = $1 FOR UPDATE",
    )
    .bind(lv_id)
    .fetch_optional(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM price_ref WHERE lv_id = $1")
        .bind(lv_id)
        .execute(&mut *tx)
        .await?;
    let Some((status, name, offer_nr, submitted_at, json)) = lv else {
        tx.commit().await?;
        return Ok(0);
    };
    let rows = if LEARN_STATUS.contains(&status.as_str()) {
        rows(&json)
    } else {
        Vec::new()
    };
    if !rows.is_empty() {
        let phase: i16 = if status == "beauftragt" { 86 } else { 84 };
        let label = match offer_nr {
            Some(nr) => format!("{nr} {name}"),
            None => name,
        };
        let date = submitted_at.map_or_else(|| Utc::now().date_naive(), |t| t.date_naive());
        // NUL ist in Postgres-Text unzulässig (Fehler 22021).
        let col = |f: fn(&OfferPrice) -> &str| -> Vec<String> {
            rows.iter().map(|r| f(r).replace('\0', "")).collect()
        };
        sqlx::query(
            "INSERT INTO price_ref (lv_id, phase, lv_name, oz, kurztext, langtext, menge, einheit, ep, offer_date) \
             SELECT $1, $2, $3, u.oz, u.kurztext, u.langtext, u.menge::numeric, u.einheit, u.ep::numeric, $4 \
             FROM UNNEST($5::text[], $6::text[], $7::text[], $8::text[], $9::text[], $10::text[]) \
             AS u(oz, kurztext, langtext, menge, einheit, ep)",
        )
        .bind(lv_id)
        .bind(phase)
        .bind(label.replace('\0', ""))
        .bind(date)
        .bind(col(|r| &r.oz))
        .bind(col(|r| &r.kurztext))
        .bind(col(|r| &r.langtext))
        .bind(rows.iter().map(|r| r.menge.clone()).collect::<Vec<_>>())
        .bind(rows.iter().map(|r| r.einheit.clone()).collect::<Vec<_>>())
        .bind(col(|r| &r.ep))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(rows.len())
}

/// Angebote, deren Status in die Historie gehört, die dort aber noch fehlen (Nachholen beim Start).
pub async fn offers_missing(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT l.id FROM lv l WHERE l.status = ANY($1) \
         AND NOT EXISTS (SELECT 1 FROM price_ref p WHERE p.lv_id = l.id)",
    )
    .bind(LEARN_STATUS)
    .fetch_all(pool)
    .await
}

/// Wie [`search`] für Einkaufspreise aus Lieferantenbelegen (Artikelbezeichnung).
pub async fn search_ek(
    pool: &PgPool,
    query: &str,
    limit: i64,
) -> Result<Vec<crate::ek::EkHit>, sqlx::Error> {
    sqlx::query_as::<_, crate::ek::EkHit>(
        "SELECT 1::int4 AS query_idx, ep, menge, einheit, bezeichnung, lieferant, belegdatum, \
                rel_path, mtime, similarity \
         FROM ( \
             SELECT DISTINCT ON (e.bezeichnung, e.ep, e.lieferant) \
                    e.ep::text AS ep, e.menge::text AS menge, e.einheit, e.bezeichnung, \
                    e.lieferant, e.belegdatum, d.rel_path, d.mtime, \
                    word_similarity($1, e.bezeichnung)::float4 AS similarity \
             FROM ek_price e JOIN document d ON d.id = e.document_id \
             WHERE $1 <% e.bezeichnung \
             ORDER BY e.bezeichnung, e.ep, e.lieferant, coalesce(e.belegdatum, d.mtime::date) DESC \
         ) u \
         ORDER BY similarity DESC, coalesce(belegdatum, mtime::date) DESC LIMIT $2",
    )
    .bind(query)
    .bind(limit)
    .fetch_all(pool)
    .await
}
