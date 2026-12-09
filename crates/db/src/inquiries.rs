//! Preisanfragen an Lieferanten (`inquiry`, `inquiry_item`) und ihre Antworten
//! (`inquiry_reply`). Nummern ANF-JJJJ-NNNN aus [`crate::counters`].

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct InquiryRow {
    pub id: Uuid,
    pub nr: String,
    pub lv_id: Option<Uuid>,
    pub lv_name: Option<String>,
    pub supplier_id: Uuid,
    pub supplier_name: String,
    pub supplier_email: String,
    pub status: String,
    pub reply_by: Option<NaiveDate>,
    pub valid_until: Option<NaiveDate>,
    pub message: String,
    pub sent_at: Option<DateTime<Utc>>,
    pub sent_via: Option<String>,
    pub sent_to: Option<String>,
    pub item_count: i64,
    pub reply_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

macro_rules! columns {
    () => {
        "i.id, i.nr, i.lv_id, l.name AS lv_name, i.supplier_id, s.name AS supplier_name, \
         s.email AS supplier_email, i.status, i.reply_by, i.valid_until, i.message, i.sent_at, \
         i.sent_via, i.sent_to, \
         (SELECT count(*) FROM inquiry_item t WHERE t.inquiry_id = i.id) AS item_count, \
         (SELECT count(*) FROM inquiry_reply r WHERE r.inquiry_id = i.id) AS reply_count, \
         i.created_at, i.updated_at \
         FROM inquiry i JOIN supplier s ON s.id = i.supplier_id LEFT JOIN lv l ON l.id = i.lv_id "
    };
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemData {
    pub bezeichnung: String,
    pub einheit: String,
    /// Dezimalzahl als Text.
    pub menge: String,
}

#[derive(Debug, Clone)]
pub struct NewInquiry<'a> {
    pub lv_id: Option<Uuid>,
    pub supplier_id: Uuid,
    pub reply_by: Option<NaiveDate>,
    pub valid_until: Option<NaiveDate>,
    pub message: &'a str,
    pub items: &'a [ItemData],
}

/// Legt die Anfragen in einer Transaktion an (Nummern ohne Lücken), gibt die IDs zurück.
pub async fn create(
    pool: &PgPool,
    list: &[NewInquiry<'_>],
    created_by: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let mut ids = Vec::with_capacity(list.len());
    for n in list {
        let nr = crate::counters::next(&mut *tx, "ANF").await?;
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO inquiry (nr, lv_id, supplier_id, reply_by, valid_until, message, created_by) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
        )
        .bind(&nr)
        .bind(n.lv_id)
        .bind(n.supplier_id)
        .bind(n.reply_by)
        .bind(n.valid_until)
        .bind(n.message)
        .bind(created_by)
        .fetch_one(&mut *tx)
        .await?;
        let col = |f: fn(&ItemData) -> &str| -> Vec<String> {
            n.items.iter().map(|r| f(r).replace('\0', "")).collect()
        };
        sqlx::query(
            "INSERT INTO inquiry_item (inquiry_id, ord, bezeichnung, einheit, menge) \
             SELECT $1, u.ord, u.bezeichnung, u.einheit, u.menge::numeric \
             FROM UNNEST($2::text[], $3::text[], $4::text[]) WITH ORDINALITY \
                  AS u(bezeichnung, einheit, menge, ord)",
        )
        .bind(id)
        .bind(col(|r| &r.bezeichnung))
        .bind(col(|r| &r.einheit))
        .bind(col(|r| &r.menge))
        .execute(&mut *tx)
        .await?;
        ids.push(id);
    }
    tx.commit().await?;
    Ok(ids)
}

#[derive(Debug, Clone, Default)]
pub struct InquiryFilter {
    pub lv_id: Option<Uuid>,
    pub supplier_id: Option<Uuid>,
    pub status: Option<String>,
    pub limit: i64,
}

/// Neueste zuerst.
pub async fn list(pool: &PgPool, f: &InquiryFilter) -> Result<Vec<InquiryRow>, sqlx::Error> {
    sqlx::query_as::<_, InquiryRow>(concat!(
        "SELECT ",
        columns!(),
        "WHERE ($1::uuid IS NULL OR i.lv_id = $1) AND ($2::uuid IS NULL OR i.supplier_id = $2) \
           AND ($3::text IS NULL OR i.status = $3) \
         ORDER BY i.created_at DESC, i.nr DESC LIMIT $4"
    ))
    .bind(f.lv_id)
    .bind(f.supplier_id)
    .bind(f.status.as_deref())
    .bind(f.limit)
    .fetch_all(pool)
    .await
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<InquiryRow>, sqlx::Error> {
    sqlx::query_as::<_, InquiryRow>(concat!("SELECT ", columns!(), "WHERE i.id = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Anfrage zur Nummer (Groß-/Kleinschreibung egal).
pub async fn find_by_nr(pool: &PgPool, nr: &str) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM inquiry WHERE upper(nr) = upper($1)")
        .bind(nr)
        .fetch_optional(pool)
        .await
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ItemRow {
    pub bezeichnung: String,
    pub einheit: String,
    pub menge: String,
}

pub async fn items(pool: &PgPool, id: Uuid) -> Result<Vec<ItemRow>, sqlx::Error> {
    sqlx::query_as::<_, ItemRow>(
        "SELECT bezeichnung, einheit, menge::text AS menge FROM inquiry_item \
         WHERE inquiry_id = $1 ORDER BY ord",
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

pub async fn update(
    pool: &PgPool,
    id: Uuid,
    status: &str,
    reply_by: Option<NaiveDate>,
    valid_until: Option<NaiveDate>,
    message: &str,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE inquiry SET status = $2, reply_by = $3, valid_until = $4, message = $5, \
                updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(reply_by)
    .bind(valid_until)
    .bind(message)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Als versendet markieren (`via` = `mail` oder `selbst`); eine beantwortete oder erledigte
/// Anfrage behält ihren Status.
pub async fn mark_sent(
    pool: &PgPool,
    id: Uuid,
    via: &str,
    to: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE inquiry SET sent_at = now(), sent_via = $2, sent_to = $3, \
                status = CASE WHEN status = 'entwurf' THEN 'versendet' ELSE status END, \
                updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(via)
    .bind(to)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn delete(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query("DELETE FROM inquiry WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

// --- Antworten -----------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReplyRow {
    pub id: Uuid,
    pub inquiry_id: Uuid,
    pub source: String,
    pub from_addr: String,
    pub subject: String,
    pub received_at: DateTime<Utc>,
    pub body: String,
    pub files: serde_json::Value,
    pub text: String,
    pub parse_state: String,
    pub parse_error: Option<String>,
}

macro_rules! reply_columns {
    () => {
        "id, inquiry_id, source, from_addr, subject, received_at, body, files, text, \
     parse_state, parse_error"
    };
}

#[derive(Debug, Clone)]
pub struct NewReply<'a> {
    pub inquiry_id: Uuid,
    pub source: &'a str,
    pub message_id: Option<&'a str>,
    pub from_addr: &'a str,
    pub subject: &'a str,
    pub received_at: Option<DateTime<Utc>>,
    pub body: &'a str,
    pub files: serde_json::Value,
    pub text: &'a str,
    pub created_by: Option<Uuid>,
}

/// Speichert eine Antwort (eine Mail nur einmal, über die Message-ID) und setzt eine offene
/// Anfrage auf „beantwortet“. `auto_reply` = Grund bei einer automatischen Antwort
/// (Abwesenheit, Unzustellbar): ohne Statuswechsel, nicht auslesen, der Grund steht als
/// Fehler beim Auslesen. `None`: Mail war schon da.
pub async fn add_reply(
    pool: &PgPool,
    r: &NewReply<'_>,
    auto_reply: Option<&str>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let clean = |s: &str| s.replace('\0', "");
    let mut tx = pool.begin().await?;
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO inquiry_reply (inquiry_id, source, message_id, from_addr, subject, \
                                    received_at, body, files, text, created_by, parse_state, \
                                    parse_error) \
         VALUES ($1, $2, $3, $4, $5, coalesce($6, now()), $7, $8, $9, $10, \
                 CASE WHEN $11::text IS NULL THEN 'wartet' ELSE 'fehler' END, $11) \
         ON CONFLICT (message_id) DO NOTHING RETURNING id",
    )
    .bind(r.inquiry_id)
    .bind(r.source)
    .bind(r.message_id.map(clean))
    .bind(clean(r.from_addr))
    .bind(clean(r.subject))
    .bind(r.received_at)
    .bind(clean(r.body))
    .bind(&r.files)
    .bind(clean(r.text))
    .bind(r.created_by)
    .bind(auto_reply)
    .fetch_optional(&mut *tx)
    .await?;
    if id.is_some() && auto_reply.is_none() {
        sqlx::query(
            "UPDATE inquiry SET status = 'beantwortet', updated_at = now() \
             WHERE id = $1 AND status IN ('entwurf', 'versendet')",
        )
        .bind(r.inquiry_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(id)
}

pub async fn replies(pool: &PgPool, inquiry_id: Uuid) -> Result<Vec<ReplyRow>, sqlx::Error> {
    sqlx::query_as::<_, ReplyRow>(concat!(
        "SELECT ",
        reply_columns!(),
        " FROM inquiry_reply WHERE inquiry_id = $1 ORDER BY received_at"
    ))
    .bind(inquiry_id)
    .fetch_all(pool)
    .await
}

pub async fn reply(pool: &PgPool, id: Uuid) -> Result<Option<ReplyRow>, sqlx::Error> {
    sqlx::query_as::<_, ReplyRow>(concat!(
        "SELECT ",
        reply_columns!(),
        " FROM inquiry_reply WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Nimmt die älteste Antwort, deren Preise noch ausgelesen werden müssen (Stand `laeuft`).
pub async fn claim_reply(pool: &PgPool) -> Result<Option<ReplyRow>, sqlx::Error> {
    sqlx::query_as::<_, ReplyRow>(concat!(
        "UPDATE inquiry_reply SET parse_state = 'laeuft', parse_error = NULL WHERE id = ( \
             SELECT id FROM inquiry_reply WHERE parse_state = 'wartet' \
             ORDER BY received_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
         RETURNING ",
        reply_columns!(),
        ""
    ))
    .fetch_optional(pool)
    .await
}

/// Stellt das Auslesen (erneut) ein.
pub async fn requeue_reply(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE inquiry_reply SET parse_state = 'wartet', parse_error = NULL \
         WHERE id = $1 AND parse_state <> 'laeuft'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Beim Start: ein beim letzten Beenden laufendes Auslesen wartet wieder.
pub async fn reset_running_replies(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let res =
        sqlx::query("UPDATE inquiry_reply SET parse_state = 'wartet' WHERE parse_state = 'laeuft'")
            .execute(pool)
            .await?;
    Ok(res.rows_affected())
}

/// Eine ausgelesene Preiszeile einer Antwort.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedPrice {
    pub bezeichnung: String,
    pub einheit: String,
    /// Dezimalzahlen als Text.
    pub ep: String,
    pub mindestmenge: Option<String>,
    pub gueltig_bis: Option<NaiveDate>,
    pub hinweis: String,
}

/// Schließt das Auslesen ab: ersetzt die noch nicht bestätigten Vorschläge dieser Antwort durch
/// `prices`, ohne die schon bestätigten noch einmal (Fehler: nur Stand und Text).
pub async fn finish_reply(
    pool: &PgPool,
    reply_id: Uuid,
    result: Result<&[ParsedPrice], &str>,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    match result {
        Ok(prices) => {
            sqlx::query("DELETE FROM supplier_price WHERE reply_id = $1 AND status = 'vorschlag'")
                .bind(reply_id)
                .execute(&mut *tx)
                .await?;
            let col = |f: fn(&ParsedPrice) -> &str| -> Vec<String> {
                prices.iter().map(|r| f(r).replace('\0', "")).collect()
            };
            sqlx::query(
                "INSERT INTO supplier_price (supplier_id, inquiry_id, reply_id, bezeichnung, \
                                             einheit, ep, mindestmenge, gueltig_bis, hinweis, status) \
                 SELECT i.supplier_id, i.id, r.id, u.bezeichnung, u.einheit, u.ep::numeric, \
                        u.mindestmenge::numeric, u.gueltig_bis, u.hinweis, 'vorschlag' \
                 FROM inquiry_reply r JOIN inquiry i ON i.id = r.inquiry_id \
                 CROSS JOIN UNNEST($2::text[], $3::text[], $4::text[], $5::text[], $6::date[], \
                                   $7::text[]) AS u(bezeichnung, einheit, ep, mindestmenge, \
                                                    gueltig_bis, hinweis) \
                 WHERE r.id = $1 AND NOT EXISTS ( \
                     SELECT 1 FROM supplier_price b WHERE b.reply_id = r.id \
                        AND b.status = 'bestaetigt' AND b.bezeichnung = u.bezeichnung \
                        AND b.einheit = u.einheit AND b.ep = u.ep::numeric)",
            )
            .bind(reply_id)
            .bind(col(|r| &r.bezeichnung))
            .bind(col(|r| &r.einheit))
            .bind(col(|r| &r.ep))
            .bind(prices.iter().map(|r| r.mindestmenge.clone()).collect::<Vec<_>>())
            .bind(prices.iter().map(|r| r.gueltig_bis).collect::<Vec<_>>())
            .bind(col(|r| &r.hinweis))
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE inquiry_reply SET parse_state = 'fertig', parse_error = NULL WHERE id = $1",
            )
            .bind(reply_id)
            .execute(&mut *tx)
            .await?;
        }
        Err(e) => {
            sqlx::query(
                "UPDATE inquiry_reply SET parse_state = 'fehler', parse_error = $2 WHERE id = $1",
            )
            .bind(reply_id)
            .bind(e)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await
}
