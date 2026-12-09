//! Preisanfragen an Lieferanten: Anlegen aus dem Materialbedarf, Excel-Dokument, Versand per Mail
//! oder von Hand, Antworten (IMAP, Upload) und das Auslesen ihrer Preise mit dem LLM. Dazu der
//! Preis-Cache (`/api/v1/supplier-prices`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use api_types::client::{
    Company, FileDownload, Inquiry, InquiryCreate, InquiryDetail, InquiryItem, InquiryMail,
    InquiryMode, InquiryReply, InquiryStatus, InquiryUpdate, JobState, LvRef, ReplyFile,
    ReplyUpload, SupplierPrice, SupplierPriceInput, SupplierPriceStatus,
};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::{NaiveDate, Utc};
use db::inquiries::{
    InquiryFilter, InquiryRow, ItemData, NewInquiry, NewReply, ParsedPrice, ReplyRow,
};
use db::supplier_prices::{PriceData, PriceRow};
use llm::{ChatMessage, ChatOptions, LlmClient, LlmError};
use lv_model::Decimal;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::api::AuthUser;
use crate::chatbot::ChatActivity;
use crate::error::ApiErr;
use crate::extract::{self, ApiJson, ApiPath, ApiQuery};
use crate::mail::{self, Attachment, MailParts};
use crate::state::AppState;

const LIST_LIMIT: i64 = 500;
const MAX_GROUPS: usize = 50;
const MAX_ITEMS: usize = 500;
/// Größe einer hochgeladenen Antwort-Datei.
const MAX_FILE: usize = 25 * 1024 * 1024;
/// Text, den das LLM von einer Antwort bekommt (Betreff, Anhänge, dann Mailtext).
const MAX_PROMPT_CHARS: usize = 12_000;
/// So viel Mailtext bleibt immer im Prompt, auch wenn die Anhänge allein reichen würden.
const MAX_BODY_CHARS: usize = 3_000;
/// Liste der angefragten Positionen im Prompt, zusätzlich zur Antwort.
const MAX_ITEM_CHARS: usize = 4_000;
/// Gespeicherter Mailtext und Anhangstext je Antwort.
const MAX_STORED_CHARS: usize = 200_000;
const LLM_TIMEOUT: Duration = Duration::from_secs(600);
/// Einstellung `inquiry_mode`.
pub const MODE_KEY: &str = "inquiry_mode";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/inquiries", get(list).post(create))
        .route(
            "/api/v1/inquiries/{id}",
            get(detail).put(update).delete(remove),
        )
        .route("/api/v1/inquiries/{id}/document", get(document))
        .route("/api/v1/inquiries/{id}/send", post(send))
        .route("/api/v1/inquiries/{id}/sent", post(sent))
        .route(
            "/api/v1/inquiries/{id}/replies",
            post(add_reply).layer(DefaultBodyLimit::max(MAX_FILE / 3 * 4 + 64 * 1024)),
        )
        .route(
            "/api/v1/inquiries/{id}/replies/{reply_id}/parse",
            post(reparse),
        )
        .route(
            "/api/v1/inquiries/{id}/replies/{reply_id}/files/{index}",
            get(reply_file),
        )
        .route(
            "/api/v1/supplier-prices",
            get(price_search).post(price_create),
        )
        .route(
            "/api/v1/supplier-prices/{id}",
            put(price_update).delete(price_delete),
        )
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap_or_default()
}

/// Dezimalzahl mit Komma, ohne überflüssige Nullen.
fn de_num(d: Decimal) -> String {
    d.normalize().to_string().replace('.', ",")
}

fn de_date(d: NaiveDate) -> String {
    d.format("%d.%m.%Y").to_string()
}

pub(crate) fn supplier_price(r: PriceRow) -> SupplierPrice {
    SupplierPrice {
        id: r.id,
        supplier: crate::suppliers::supplier_ref(r.supplier_id, r.supplier_name, r.supplier_email),
        inquiry_id: r.inquiry_id,
        inquiry_nr: r.inquiry_nr,
        bezeichnung: r.bezeichnung,
        einheit: r.einheit,
        ep: dec(&r.ep),
        mindestmenge: r.mindestmenge.as_deref().map(dec),
        gueltig_bis: r.gueltig_bis,
        hinweis: r.hinweis,
        status: SupplierPriceStatus::parse(&r.status).unwrap_or_default(),
        created_at: r.created_at,
        similarity: r.similarity,
    }
}

fn inquiry(r: InquiryRow) -> Inquiry {
    Inquiry {
        id: r.id,
        nr: r.nr,
        lv: r.lv_id.map(|id| LvRef {
            id,
            name: r.lv_name.unwrap_or_default(),
        }),
        supplier: crate::suppliers::supplier_ref(r.supplier_id, r.supplier_name, r.supplier_email),
        status: InquiryStatus::parse(&r.status).unwrap_or_default(),
        reply_by: r.reply_by,
        valid_until: r.valid_until,
        message: r.message,
        sent_at: r.sent_at,
        sent_via: r.sent_via,
        sent_to: r.sent_to,
        item_count: u32::try_from(r.item_count).unwrap_or(u32::MAX),
        reply_count: u32::try_from(r.reply_count).unwrap_or(u32::MAX),
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn reply(r: ReplyRow) -> InquiryReply {
    InquiryReply {
        id: r.id,
        source: r.source,
        from_addr: r.from_addr,
        subject: r.subject,
        received_at: r.received_at,
        body: r.body,
        files: serde_json::from_value(r.files).unwrap_or_default(),
        parse_state: JobState::parse(&r.parse_state).unwrap_or_default(),
        parse_error: r.parse_error,
    }
}

pub async fn mode(state: &AppState) -> Result<InquiryMode, ApiErr> {
    Ok(db::settings::get_or_default(&state.db, MODE_KEY).await?)
}

/// Mail an den Lieferanten; im Modus „Nur Dokumente“ der Text zum Kopieren.
fn compose(
    company: &Company,
    i: &Inquiry,
    items: &[InquiryItem],
    mode: InquiryMode,
    smtp_ready: bool,
) -> InquiryMail {
    let mut subject = format!("Preisanfrage {}", i.nr);
    if !company.name.trim().is_empty() {
        subject.push_str(&format!(" – {}", company.name.trim()));
    }
    let mut body = String::from(
        "Sehr geehrte Damen und Herren,\n\nwir bitten um Ihr Angebot (Netto-Einzelpreise) für \
         folgende Materialien:\n\n",
    );
    for (n, it) in items.iter().enumerate() {
        body.push_str(&format!(
            "  {}. {} {} {}\n",
            n + 1,
            de_num(it.menge),
            it.einheit,
            it.bezeichnung
        ));
    }
    body.push('\n');
    if let Some(d) = i.reply_by {
        body.push_str(&format!("Bitte antworten Sie bis zum {}.\n", de_date(d)));
    }
    if let Some(d) = i.valid_until {
        body.push_str(&format!(
            "Die Preise sollten mindestens bis zum {} gelten.\n",
            de_date(d)
        ));
    }
    if !i.message.trim().is_empty() {
        body.push_str(&format!("\n{}\n", i.message.trim()));
    }
    body.push_str(&format!(
        "\nDie Aufstellung liegt auch als Excel-Datei bei; gern können Sie Ihre Preise dort \
         eintragen. Bitte lassen Sie die Anfragenummer {} im Betreff stehen.\n\nMit freundlichen \
         Grüßen\n",
        i.nr
    ));
    let zip_city = format!("{} {}", company.zip.trim(), company.city.trim());
    let phone =
        (!company.phone.trim().is_empty()).then(|| format!("Tel. {}", company.phone.trim()));
    for line in [
        Some(company.name.trim()),
        Some(company.street.trim()),
        Some(zip_city.trim()),
        phone.as_deref(),
        Some(company.email.trim()),
    ]
    .into_iter()
    .flatten()
    .filter(|l| !l.is_empty())
    {
        body.push('\n');
        body.push_str(line);
    }
    body.push('\n');
    let reason = if mode != InquiryMode::ApproveThenSend {
        Some("Versand aus der App ist abgeschaltet (Admin-Panel: Modus „Nur Dokumente“).")
    } else if !smtp_ready {
        Some(mail::SMTP_MISSING)
    } else if i.supplier.email.is_empty() {
        Some("Beim Lieferanten ist keine E-Mail-Adresse hinterlegt.")
    } else {
        None
    };
    InquiryMail {
        mode,
        can_send: reason.is_none(),
        reason: reason.map(str::to_string),
        to: i.supplier.email.clone(),
        subject,
        body,
    }
}

async fn load(state: &AppState, id: Uuid) -> Result<(Inquiry, Vec<InquiryItem>), ApiErr> {
    let row = db::inquiries::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::not_found("Anfrage nicht gefunden"))?;
    let items = db::inquiries::items(&state.db, id)
        .await?
        .into_iter()
        .map(|r| InquiryItem {
            bezeichnung: r.bezeichnung,
            einheit: r.einheit,
            menge: dec(&r.menge),
        })
        .collect();
    Ok((inquiry(row), items))
}

async fn detail_of(state: &AppState, id: Uuid) -> Result<InquiryDetail, ApiErr> {
    let (i, items) = load(state, id).await?;
    let company = crate::dashboard::load_company(state).await?;
    let mail = compose(
        &company,
        &i,
        &items,
        mode(state).await?,
        mail::smtp_ready(&state.cfg),
    );
    Ok(InquiryDetail {
        replies: db::inquiries::replies(&state.db, id)
            .await?
            .into_iter()
            .map(reply)
            .collect(),
        prices: db::supplier_prices::for_inquiry(&state.db, id)
            .await?
            .into_iter()
            .map(supplier_price)
            .collect(),
        inquiry: i,
        items,
        mail,
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListQuery {
    lv_id: Option<Uuid>,
    supplier_id: Option<Uuid>,
    status: Option<String>,
}

async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> Result<Json<Vec<Inquiry>>, ApiErr> {
    if let Some(s) = &q.status
        && InquiryStatus::parse(s).is_none()
    {
        return Err(ApiErr::bad_request(format!("Unbekannter Status „{s}“")));
    }
    let f = InquiryFilter {
        lv_id: q.lv_id,
        supplier_id: q.supplier_id,
        status: q.status,
        limit: LIST_LIMIT,
    };
    let rows = db::inquiries::list(&state.db, &f).await?;
    Ok(Json(rows.into_iter().map(inquiry).collect()))
}

fn positive(field: &str, v: Decimal, max: Decimal) -> Result<String, ApiErr> {
    if v <= Decimal::ZERO || v >= max {
        return Err(ApiErr::bad_request(format!(
            "{field}: {} liegt außerhalb des zulässigen Bereichs",
            v.normalize()
        )));
    }
    Ok(v.normalize().to_string())
}

async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(input): ApiJson<InquiryCreate>,
) -> Result<Json<Vec<Inquiry>>, ApiErr> {
    if input.groups.is_empty() || input.groups.len() > MAX_GROUPS {
        return Err(ApiErr::bad_request(format!(
            "Eine Anfrage braucht 1 bis {MAX_GROUPS} Lieferanten"
        )));
    }
    if let Some(lv) = input.lv_id {
        crate::lvs::load(&state, lv).await?;
    }
    let message = extract::multiline("Nachricht", &input.message, 5000)?;
    let mut groups = Vec::with_capacity(input.groups.len());
    for g in &input.groups {
        let s = db::suppliers::get(&state.db, g.supplier_id)
            .await?
            .ok_or_else(|| ApiErr::bad_request("Lieferant nicht gefunden"))?;
        if s.archived {
            return Err(ApiErr::bad_request(format!(
                "Lieferant „{}“ ist archiviert",
                s.name
            )));
        }
        if g.items.is_empty() || g.items.len() > MAX_ITEMS {
            return Err(ApiErr::bad_request(format!(
                "Anfrage an „{}“: 1 bis {MAX_ITEMS} Positionen",
                s.name
            )));
        }
        let mut items = Vec::with_capacity(g.items.len());
        for it in &g.items {
            items.push(ItemData {
                bezeichnung: extract::required("Bezeichnung", &it.bezeichnung, 300)?,
                einheit: extract::required("Einheit", &it.einheit, 20)?,
                menge: positive("Menge", it.menge, Decimal::from(1_000_000_000))?,
            });
        }
        groups.push((g.supplier_id, items));
    }
    let list: Vec<NewInquiry<'_>> = groups
        .iter()
        .map(|(supplier_id, items)| NewInquiry {
            lv_id: input.lv_id,
            supplier_id: *supplier_id,
            reply_by: input.reply_by,
            valid_until: input.valid_until,
            message: &message,
            items,
        })
        .collect();
    let ids = db::inquiries::create(&state.db, &list, user.user_id).await?;
    let mut out = Vec::with_capacity(ids.len());
    for id in &ids {
        out.push(load(&state, *id).await?.0);
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "inquiry.create",
        json!({ "ids": ids, "lv_id": input.lv_id }),
    )
    .await;
    Ok(Json(out))
}

async fn detail(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<InquiryDetail>, ApiErr> {
    Ok(Json(detail_of(&state, id).await?))
}

async fn update(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<InquiryUpdate>,
) -> Result<Json<InquiryDetail>, ApiErr> {
    let message = extract::multiline("Nachricht", &input.message, 5000)?;
    if !db::inquiries::update(
        &state.db,
        id,
        input.status.as_str(),
        input.reply_by,
        input.valid_until,
        &message,
    )
    .await?
    {
        return Err(ApiErr::not_found("Anfrage nicht gefunden"));
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "inquiry.update",
        json!({ "id": id, "status": input.status.as_str() }),
    )
    .await;
    Ok(Json(detail_of(&state, id).await?))
}

fn inquiry_dir(state: &AppState, id: Uuid) -> PathBuf {
    state.cfg.data_dir.join("inquiries").join(id.to_string())
}

async fn remove(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, ApiErr> {
    let (i, _) = load(&state, id).await?;
    if !db::inquiries::delete(&state.db, id).await? {
        return Err(ApiErr::not_found("Anfrage nicht gefunden"));
    }
    let dir = inquiry_dir(&state, id);
    if let Err(e) = tokio::fs::remove_dir_all(&dir).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(dir = %dir.display(), error = %e, "Anhänge der Anfrage nicht gelöscht");
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "inquiry.delete",
        json!({ "id": id, "nr": i.nr }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Excel-Datei der Anfrage und ihr Dateiname.
async fn sheet(state: &AppState, i: &Inquiry, items: &[InquiryItem]) -> Result<Attachment, ApiErr> {
    let company = crate::dashboard::load_company(state).await?;
    let from: Vec<String> = [
        company.name.trim().to_string(),
        company.street.trim().to_string(),
        format!("{} {}", company.zip.trim(), company.city.trim())
            .trim()
            .to_string(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();
    let s = export::InquirySheet {
        nr: i.nr.clone(),
        from,
        supplier: i.supplier.name.clone(),
        date: de_date(i.created_at.date_naive()),
        reply_by: i.reply_by.map(de_date),
        valid_until: i.valid_until.map(de_date),
        message: i.message.clone(),
        items: items
            .iter()
            .map(|it| export::InquiryLine {
                bezeichnung: it.bezeichnung.clone(),
                einheit: it.einheit.clone(),
                menge: it.menge,
            })
            .collect(),
    };
    let data = export::inquiry_to_xlsx(&s).map_err(|e| {
        tracing::error!(error = %e, "Anfrage-Excel nicht erzeugbar");
        ApiErr::internal()
    })?;
    Ok(Attachment {
        name: format!("Preisanfrage_{}.xlsx", i.nr),
        data,
    })
}

async fn document(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<FileDownload>, ApiErr> {
    let (i, items) = load(&state, id).await?;
    let a = sheet(&state, &i, &items).await?;
    Ok(Json(FileDownload {
        file_name: a.name,
        data_base64: B64.encode(a.data),
    }))
}

async fn send(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<InquiryDetail>, ApiErr> {
    let d = detail_of(&state, id).await?;
    if let Some(reason) = d.mail.reason {
        return Err(ApiErr::bad_request(reason));
    }
    let attachment = sheet(&state, &d.inquiry, &d.items).await?;
    mail::send(
        &state.cfg,
        mail::OutMail {
            to: &d.mail.to,
            subject: &d.mail.subject,
            body: &d.mail.body,
            attachment: Some(attachment),
        },
    )
    .await
    .map_err(|e| {
        tracing::warn!(nr = %d.inquiry.nr, error = %e, "Anfrage nicht versendet");
        ApiErr::new(StatusCode::BAD_GATEWAY, "mail_failed", e)
    })?;
    db::inquiries::mark_sent(&state.db, id, "mail", Some(&d.mail.to)).await?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "inquiry.send",
        json!({ "id": id, "nr": d.inquiry.nr, "to": d.mail.to }),
    )
    .await;
    Ok(Json(detail_of(&state, id).await?))
}

/// Vom Nutzer selbst verschickt (Modus „Nur Dokumente“ oder eigenes Mailprogramm).
async fn sent(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<InquiryDetail>, ApiErr> {
    if !db::inquiries::mark_sent(&state.db, id, "selbst", None).await? {
        return Err(ApiErr::not_found("Anfrage nicht gefunden"));
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "inquiry.sent",
        json!({ "id": id }),
    )
    .await;
    Ok(Json(detail_of(&state, id).await?))
}

fn truncate(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Grund für automatische Antworten; sie ändern den Status nicht und werden nicht ausgelesen.
const AUTO_REPLY: &str = "Automatische Antwort (Abwesenheit oder Unzustellbar): keine Preise";

/// Speichert eine Antwort: Anhänge unter `$GALA_DATA_DIR/inquiries/<id>/<uuid>/`, ihr Text für
/// das Auslesen, dann den Datensatz. `None`: dieselbe Mail lag schon vor.
async fn store_reply(
    state: &AppState,
    inquiry_id: Uuid,
    source: &str,
    m: &MailParts,
    message_id: Option<&str>,
    created_by: Option<Uuid>,
) -> Result<Option<Uuid>, String> {
    let rel = PathBuf::from("inquiries")
        .join(inquiry_id.to_string())
        .join(Uuid::new_v4().to_string());
    let dir = state.cfg.data_dir.join(&rel);
    let mut files = Vec::new();
    let mut text = String::new();
    if !m.attachments.is_empty() {
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| format!("Ablage nicht anlegbar: {e}"))?;
    }
    for (n, a) in m.attachments.iter().enumerate() {
        let safe =
            crate::files::sanitize_file_name(&a.name).unwrap_or_else(|| format!("anhang{n}"));
        let file = format!("{n:02}-{safe}");
        let path = dir.join(&file);
        tokio::fs::write(&path, &a.data)
            .await
            .map_err(|e| format!("Anhang nicht speicherbar: {e}"))?;
        files.push(ReplyFile {
            // jsonb nimmt kein \u0000 an (z. B. aus filename*=UTF-8''preis%00.pdf).
            name: truncate(&a.name.replace('\0', ""), 200),
            path: rel.join(&file).to_string_lossy().replace('\\', "/"),
            size: a.data.len() as u64,
        });
        if crate::doc_text::readable(&a.name) {
            match crate::doc_text::file_text(path, &a.name).await {
                Ok(t) => text.push_str(&format!("=== Anhang: {} ===\n{t}\n\n", a.name)),
                Err(e) => text.push_str(&format!(
                    "=== Anhang: {} (nicht lesbar: {e}) ===\n\n",
                    a.name
                )),
            }
        }
    }
    let new = NewReply {
        inquiry_id,
        source,
        message_id,
        from_addr: &truncate(&m.from, 300),
        subject: &truncate(&m.subject, 500),
        received_at: m.date,
        body: &truncate(&m.body, MAX_STORED_CHARS),
        files: json!(files),
        text: &truncate(&text, MAX_STORED_CHARS),
        created_by,
    };
    let saved = db::inquiries::add_reply(&state.db, &new, m.auto.then_some(AUTO_REPLY)).await;
    // Ohne Datensatz gehören die Anhänge zu nichts (sonst bei jedem Abruf ein neuer Ordner).
    if !matches!(saved, Ok(Some(_))) && !m.attachments.is_empty() {
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
    let id = saved.map_err(|e| format!("Datenbank: {e}"))?;
    if id.is_some() {
        state.work.notify_waiters();
    }
    Ok(id)
}

/// Mail aus dem IMAP-Postfach. `true`: gespeichert oder schon vorhanden (als gelesen markieren);
/// `false`: keine passende Anfrage (bleibt ungelesen).
pub async fn store_mail(state: &AppState, raw: &[u8]) -> Result<bool, String> {
    let Some(m) = mail::parse_mail(raw) else {
        return Ok(false);
    };
    let Some(nr) = mail::find_inquiry_nr(&m.subject).or_else(|| mail::find_inquiry_nr(&m.body))
    else {
        return Ok(false);
    };
    let Some(id) = db::inquiries::find_by_nr(&state.db, &nr)
        .await
        .map_err(|e| format!("Datenbank: {e}"))?
    else {
        tracing::info!(nr, "IMAP: Mail zu unbekannter Anfrage bleibt im Postfach");
        return Ok(false);
    };
    if store_reply(state, id, "mail", &m, Some(&m.message_id), None)
        .await?
        .is_some()
    {
        tracing::info!(nr, from = %m.from, "IMAP: Antwort gespeichert");
    }
    Ok(true)
}

async fn add_reply(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<ReplyUpload>,
) -> Result<Json<InquiryDetail>, ApiErr> {
    let (i, _) = load(&state, id).await?;
    let text = extract::multiline("Text", &input.text, MAX_STORED_CHARS)?;
    let file = match (&input.file_name, &input.data_base64) {
        (Some(name), Some(data)) => {
            let data = B64
                .decode(data.trim())
                .map_err(|_| ApiErr::bad_request("Datei ist nicht Base64-kodiert"))?;
            if data.is_empty() || data.len() > MAX_FILE {
                return Err(ApiErr::bad_request("Datei ist leer oder größer als 25 MB"));
            }
            Some(Attachment {
                name: extract::required("Dateiname", name, 200)?,
                data,
            })
        }
        (None, None) => None,
        _ => return Err(ApiErr::bad_request("Dateiname und Inhalt gehören zusammen")),
    };
    if file.is_none() && text.trim().is_empty() {
        return Err(ApiErr::bad_request(
            "Bitte eine Datei oder einen Text angeben",
        ));
    }
    // Eine als .eml gespeicherte Mail zählt wie eine empfangene (gleiche Message-ID = einmal).
    let eml = file
        .as_ref()
        .filter(|f| f.name.to_ascii_lowercase().ends_with(".eml"))
        .and_then(|f| mail::parse_mail(&f.data));
    let (parts, message_id) = match eml {
        Some(mut m) => {
            if !text.trim().is_empty() {
                m.body = format!("{text}\n\n{}", m.body);
            }
            let id = m.message_id.clone();
            (m, Some(id))
        }
        None => (
            MailParts {
                message_id: String::new(),
                from: String::new(),
                subject: format!("Antwort zu {} (von Hand erfasst)", i.nr),
                date: None,
                body: text,
                attachments: file.into_iter().collect(),
                auto: false,
            },
            None,
        ),
    };
    let stored = store_reply(
        &state,
        id,
        "upload",
        &parts,
        message_id.as_deref(),
        Some(user.user_id),
    )
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "Antwort nicht gespeichert");
        ApiErr::internal()
    })?;
    if stored.is_none() {
        return Err(ApiErr::new(
            StatusCode::CONFLICT,
            "conflict",
            "Diese Mail ist schon als Antwort gespeichert.",
        ));
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "inquiry.reply_upload",
        json!({ "id": id, "reply_id": stored }),
    )
    .await;
    Ok(Json(detail_of(&state, id).await?))
}

async fn reply_of(state: &AppState, id: Uuid, reply_id: Uuid) -> Result<ReplyRow, ApiErr> {
    db::inquiries::reply(&state.db, reply_id)
        .await?
        .filter(|r| r.inquiry_id == id)
        .ok_or_else(|| ApiErr::not_found("Antwort nicht gefunden"))
}

async fn reparse(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath((id, reply_id)): ApiPath<(Uuid, Uuid)>,
) -> Result<Json<InquiryDetail>, ApiErr> {
    reply_of(&state, id, reply_id).await?;
    if db::inquiries::requeue_reply(&state.db, reply_id).await? {
        state.work.notify_waiters();
    }
    Ok(Json(detail_of(&state, id).await?))
}

async fn reply_file(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath((id, reply_id, index)): ApiPath<(Uuid, Uuid, usize)>,
) -> Result<Json<FileDownload>, ApiErr> {
    let r = reply(reply_of(&state, id, reply_id).await?);
    let f = r
        .files
        .get(index)
        .filter(|f| f.path.starts_with("inquiries/") && !f.path.contains(".."))
        .ok_or_else(|| ApiErr::not_found("Anhang nicht gefunden"))?;
    let data = tokio::fs::read(state.cfg.data_dir.join(&f.path))
        .await
        .map_err(|_| ApiErr::not_found("Anhang nicht mehr vorhanden"))?;
    Ok(Json(FileDownload {
        file_name: f.name.clone(),
        data_base64: B64.encode(data),
    }))
}

// --- Preis-Cache ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PriceQuery {
    q: Option<String>,
    supplier_id: Option<Uuid>,
}

async fn price_search(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiQuery(q): ApiQuery<PriceQuery>,
) -> Result<Json<Vec<SupplierPrice>>, ApiErr> {
    let rows = db::supplier_prices::search(&state.db, q.q.as_deref(), q.supplier_id, 200).await?;
    Ok(Json(rows.into_iter().map(supplier_price).collect()))
}

fn price_data(i: &SupplierPriceInput) -> Result<PriceData, ApiErr> {
    let max = Decimal::from(1_000_000);
    Ok(PriceData {
        supplier_id: i.supplier_id,
        inquiry_id: i.inquiry_id,
        bezeichnung: extract::required("Bezeichnung", &i.bezeichnung, 300)?,
        einheit: extract::required("Einheit", &i.einheit, 20)?,
        ep: positive("Einzelpreis", i.ep, max)?,
        mindestmenge: i
            .mindestmenge
            .map(|m| positive("Mindestmenge", m, Decimal::from(1_000_000_000)))
            .transpose()?,
        gueltig_bis: i.gueltig_bis,
        hinweis: extract::multiline("Hinweis", &i.hinweis, 2000)?,
    })
}

async fn price_create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(input): ApiJson<SupplierPriceInput>,
) -> Result<Json<SupplierPrice>, ApiErr> {
    let d = price_data(&input)?;
    db::suppliers::get(&state.db, d.supplier_id)
        .await?
        .ok_or_else(|| ApiErr::bad_request("Lieferant nicht gefunden"))?;
    if let Some(inq) = d.inquiry_id {
        let (i, _) = load(&state, inq).await?;
        if i.supplier.id != d.supplier_id {
            return Err(ApiErr::bad_request(
                "Anfrage gehört zu einem anderen Lieferanten",
            ));
        }
    }
    let id = db::supplier_prices::insert(&state.db, &d, user.user_id).await?;
    let row = db::supplier_prices::get(&state.db, id)
        .await?
        .ok_or_else(ApiErr::internal)?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "supplier_price.create",
        json!({ "id": id, "supplier_id": d.supplier_id, "ep": d.ep }),
    )
    .await;
    Ok(Json(supplier_price(row)))
}

/// Ändert einen Preis und bestätigt ihn (auch Vorschläge aus Antworten).
async fn price_update(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<SupplierPriceInput>,
) -> Result<Json<SupplierPrice>, ApiErr> {
    let d = price_data(&input)?;
    if !db::supplier_prices::confirm(&state.db, id, &d, user.user_id).await? {
        return Err(ApiErr::not_found("Preis nicht gefunden"));
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "supplier_price.confirm",
        json!({ "id": id, "ep": d.ep }),
    )
    .await;
    let row = db::supplier_prices::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::not_found("Preis nicht gefunden"))?;
    Ok(Json(supplier_price(row)))
}

async fn price_delete(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, ApiErr> {
    if !db::supplier_prices::delete(&state.db, id).await? {
        return Err(ApiErr::not_found("Preis nicht gefunden"));
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "supplier_price.delete",
        json!({ "id": id }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

// --- Antworten auslesen --------------------------------------------------------------------

const SYSTEM: &str = "Du liest die Antwort eines Lieferanten auf eine Preisanfrage eines Garten- \
und Landschaftsbaubetriebs (Mailtext und Anhänge). Gib jeden angebotenen Artikel mit Preis \
zurück.\n\
anfrage_pos: Nummer der angefragten Position, zu der der Artikel gehört, sonst 0.\n\
bezeichnung: Artikel, wie ihn der Lieferant nennt, mit Maßen, Körnung oder Sorte, ohne \
Artikelnummer.\n\
einheit: Preiseinheit, z. B. t, m2, m3, St, kg.\n\
einzelpreis_netto: Preis für 1 Einheit nach Rabatt, ohne MwSt (bei Preis je 100 Stück durch 100 \
teilen).\n\
menge und gesamtpreis: wie angegeben, sonst null. mindestmenge: Mindestabnahme, sonst null.\n\
gueltig_bis: Preisbindung im Format JJJJ-MM-TT, sonst leer.\n\
hinweis: Fracht, Lieferzeit oder Zuschläge, kurz; sonst leer.\n\
Keine Summen, keine Zwischensummen, keine Artikel ohne Preis. Steht kein Preis in der Antwort, \
gib eine leere Liste zurück.";

#[derive(Debug, Deserialize)]
struct Antwort {
    positionen: Vec<PreisOut>,
}

#[derive(Debug, Deserialize)]
struct PreisOut {
    anfrage_pos: i64,
    bezeichnung: String,
    einheit: String,
    einzelpreis_netto: f64,
    menge: Option<f64>,
    gesamtpreis: Option<f64>,
    mindestmenge: Option<f64>,
    gueltig_bis: String,
    hinweis: String,
}

fn schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "positionen": {"type": "array", "items": {
                "type": "object",
                "properties": {
                    "anfrage_pos": {"type": "integer"},
                    "bezeichnung": {"type": "string"},
                    "einheit": {"type": "string"},
                    "einzelpreis_netto": {"type": "number"},
                    "menge": {"type": ["number", "null"]},
                    "gesamtpreis": {"type": ["number", "null"]},
                    "mindestmenge": {"type": ["number", "null"]},
                    "gueltig_bis": {"type": "string"},
                    "hinweis": {"type": "string"}
                },
                "required": ["anfrage_pos", "bezeichnung", "einheit", "einzelpreis_netto",
                             "menge", "gesamtpreis", "mindestmenge", "gueltig_bis", "hinweis"]
            }}
        },
        "required": ["positionen"]
    })
}

fn to_dec(v: f64, dp: u32) -> Option<Decimal> {
    Decimal::try_from(v)
        .ok()
        .map(|d| d.round_dp(dp).normalize())
}

/// Weicht der Gesamtpreis zu weit von Menge × EP ab? Erlaubt 1 % und die Rundung eines auf
/// Cent gedruckten EP (bei 10 000 St zu 0,36 statt 0,3645 sind das 45 €).
pub(crate) fn gp_mismatch(m: f64, ep: f64, gp: f64) -> bool {
    (m * ep - gp).abs() > (gp.abs() * 0.01).max(m * 0.005 + 0.05)
}

/// Prüft die ausgelesenen Preise: EP > 0, Gesamtpreis passt zu Menge × EP (sonst weg),
/// angefragte Position → deren Bezeichnung (die des Lieferanten kommt in den Hinweis).
fn plausible(out: Vec<PreisOut>, items: &[InquiryItem]) -> Vec<ParsedPrice> {
    let mut prices: Vec<ParsedPrice> = Vec::new();
    for p in out {
        let ep = p.einzelpreis_netto;
        if !ep.is_finite() || ep <= 0.0 || ep >= 1_000_000.0 {
            continue;
        }
        if let (Some(m), Some(gp)) = (p.menge, p.gesamtpreis)
            && m > 0.0
            && gp > 0.0
            && gp_mismatch(m, ep, gp)
        {
            continue;
        }
        let offered = truncate(p.bezeichnung.trim(), 300);
        let item = usize::try_from(p.anfrage_pos)
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|n| items.get(n));
        let mut hinweis = Vec::new();
        let bezeichnung = match item {
            Some(it) => {
                if !offered.is_empty() && !offered.eq_ignore_ascii_case(&it.bezeichnung) {
                    hinweis.push(format!("Angeboten: {offered}"));
                }
                it.bezeichnung.clone()
            }
            None if offered.is_empty() => continue,
            None => offered,
        };
        if !p.hinweis.trim().is_empty() {
            hinweis.push(p.hinweis.trim().to_string());
        }
        let einheit = match (p.einheit.trim(), item) {
            ("", Some(it)) => it.einheit.clone(),
            (e, _) => truncate(e, 20),
        };
        // Auf 0 gerundete Werte verletzen die Prüfungen der Tabelle (ep > 0, mindestmenge > 0).
        let Some(ep) = to_dec(ep, 4).filter(|d| !d.is_zero()) else {
            continue;
        };
        let row = ParsedPrice {
            bezeichnung,
            einheit,
            ep: ep.to_string(),
            mindestmenge: p
                .mindestmenge
                .filter(|m| m.is_finite() && *m > 0.0 && *m < 1e9)
                .and_then(|m| to_dec(m, 3))
                .filter(|d| !d.is_zero())
                .map(|d| d.to_string()),
            gueltig_bis: NaiveDate::parse_from_str(p.gueltig_bis.trim(), "%Y-%m-%d").ok(),
            hinweis: truncate(&hinweis.join("; "), 2000),
        };
        if !prices
            .iter()
            .any(|q| q.bezeichnung == row.bezeichnung && q.einheit == row.einheit && q.ep == row.ep)
        {
            prices.push(row);
        }
    }
    prices
}

/// Die Vermerke „nicht lesbar“ der Anhänge aus dem gespeicherten Text (siehe [`store_reply`]).
fn unreadable_notes(text: &str) -> Option<String> {
    let notes: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("=== Anhang: ") && l.contains(" (nicht lesbar: "))
        .map(|l| l.trim_start_matches("=== ").trim_end_matches(" ==="))
        .collect();
    (!notes.is_empty()).then(|| notes.join("; "))
}

/// Antwort für den Prompt, höchstens [`MAX_PROMPT_CHARS`]: Anhänge vor dem Mailtext (der
/// zitiert oft nur die Anfrage), vom Mailtext aber mindestens [`MAX_BODY_CHARS`], falls die
/// Preise dort stehen und die Anhänge (AGB, Datenblatt) allein das Budget füllen.
fn answer_text(subject: &str, text: &str, body: &str) -> String {
    let head = format!("Betreff: {subject}\n\n");
    let body = body.trim();
    let reserved = head.chars().count() + body.chars().count().min(MAX_BODY_CHARS) + 2;
    let text = truncate(text.trim(), MAX_PROMPT_CHARS.saturating_sub(reserved));
    truncate(&format!("{head}{text}\n\n{body}"), MAX_PROMPT_CHARS)
}

async fn parse_reply(
    pool: &db::PgPool,
    llm: &LlmClient,
    r: &ReplyRow,
) -> Result<Vec<ParsedPrice>, String> {
    let items = db::inquiries::items(pool, r.inquiry_id)
        .await
        .map_err(|e| format!("Datenbank: {e}"))?;
    let items: Vec<InquiryItem> = items
        .into_iter()
        .map(|i| InquiryItem {
            bezeichnung: i.bezeichnung,
            einheit: i.einheit,
            menge: dec(&i.menge),
        })
        .collect();
    if r.body.trim().is_empty() && r.text.trim().is_empty() {
        return Err("Die Antwort enthält keinen lesbaren Text.".into());
    }
    // Eigene Budgets: die Liste darf die Antwort nicht verdrängen.
    let mut prompt = String::from("Angefragt:\n");
    let (mut listed, mut used) = (0, 0);
    for (n, it) in items.iter().enumerate() {
        let line = format!(
            "{}. {} {} {}\n",
            n + 1,
            de_num(it.menge),
            it.einheit,
            it.bezeichnung
        );
        used += line.chars().count();
        if used > MAX_ITEM_CHARS {
            break;
        }
        prompt.push_str(&line);
        listed += 1;
    }
    if listed < items.len() {
        prompt.push_str(&format!(
            "(… {} weitere Positionen nicht aufgeführt)\n",
            items.len() - listed
        ));
    }
    prompt.push_str(&format!(
        "\nHeute ist der {}.\n\nAntwort des Lieferanten:\n{}",
        Utc::now().format("%Y-%m-%d"),
        answer_text(&r.subject, &r.text, &r.body)
    ));
    let messages = [ChatMessage::system(SYSTEM), ChatMessage::user(prompt)];
    let options = ChatOptions {
        temperature: 0.0,
        // Je Preiszeile 60–80 Token plus Denkphase; der Slot hat 16k Kontext.
        max_tokens: Some(10_000),
        dry_multiplier: None,
    };
    let mut result: Result<Antwort, LlmError> = llm
        .chat_json(&messages, &options, "lieferantenpreise", &schema())
        .await;
    if matches!(
        result,
        Err(LlmError::Deserialize(_) | LlmError::InvalidResponse(_))
    ) {
        result = llm
            .chat_json(&messages, &options, "lieferantenpreise", &schema())
            .await;
    }
    match result {
        Ok(a) => {
            let prices = plausible(a.positionen, &items);
            match unreadable_notes(&r.text) {
                // Sonst stünde ein gescanntes Angebot ohne Hinweis auf „ausgelesen“.
                Some(notes) if prices.is_empty() => {
                    Err(truncate(&format!("Keine Preise gefunden. {notes}"), 2000))
                }
                _ => Ok(prices),
            }
        }
        Err(e @ (LlmError::Deserialize(_) | LlmError::InvalidResponse(_))) => {
            tracing::warn!(reply = %r.id, error = %e, "Antwort: LLM-Ausgabe nicht lesbar");
            Err("Die Ausgabe des Sprachmodells war nicht lesbar. Bitte neu auslesen oder Preise von Hand erfassen.".into())
        }
        Err(e) => {
            tracing::warn!(reply = %r.id, error = %e, "Antwort: LLM nicht erreichbar");
            Err("Das Sprachmodell ist nicht erreichbar. Bitte später neu auslesen.".into())
        }
    }
}

/// Liest eingegangene Antworten nacheinander aus, bis `stop`.
pub async fn run_parser(
    pool: db::PgPool,
    llm_url: String,
    activity: ChatActivity,
    work: Arc<Notify>,
    stop: CancellationToken,
) {
    let llm = match LlmClient::new(llm_url, LLM_TIMEOUT) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "LLM-Client nicht erzeugbar, Antworten werden nicht ausgelesen");
            return;
        }
    };
    match db::inquiries::reset_running_replies(&pool).await {
        Ok(n) if n > 0 => tracing::info!(n, "Antworten: unterbrochenes Auslesen neu gestartet"),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "Antworten: Zurücksetzen fehlgeschlagen"),
    }
    while !stop.is_cancelled() {
        // Vor der Abfrage anmelden, sonst geht ein Wecken dazwischen verloren.
        let notified = work.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let pause = match db::inquiries::claim_reply(&pool).await {
            Ok(Some(r)) => {
                let _busy = activity.begin();
                let result = tokio::select! {
                    r = parse_reply(&pool, &llm, &r) => r,
                    () = stop.cancelled() => break,
                };
                let res = match &result {
                    Ok(p) => match db::inquiries::finish_reply(&pool, r.id, Ok(p)).await {
                        // Sonst bliebe die Antwort auf „laeuft“ und ließe sich nicht neu auslesen.
                        Err(e) => {
                            tracing::warn!(reply = %r.id, error = %e, "Antworten: Preise nicht speicherbar");
                            db::inquiries::finish_reply(
                                &pool,
                                r.id,
                                Err("Ergebnis nicht speicherbar. Bitte neu auslesen oder Preise von Hand erfassen."),
                            )
                            .await
                        }
                        ok => ok,
                    },
                    Err(e) => db::inquiries::finish_reply(&pool, r.id, Err(e)).await,
                };
                if let Err(e) = res {
                    tracing::warn!(error = %e, "Antworten: Ergebnis nicht gespeichert");
                }
                tracing::info!(reply = %r.id, preise = result.as_ref().map_or(0, Vec::len), "Antwort ausgelesen");
                continue;
            }
            Ok(None) => Duration::from_secs(60),
            Err(e) => {
                tracing::warn!(error = %e, "Antworten: Datenbank nicht erreichbar");
                Duration::from_secs(30)
            }
        };
        tokio::select! {
            () = stop.cancelled() => break,
            () = notified => {}
            () = tokio::time::sleep(pause) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(b: &str, e: &str) -> InquiryItem {
        InquiryItem {
            bezeichnung: b.into(),
            einheit: e.into(),
            menge: Decimal::from(10),
        }
    }

    fn out(pos: i64, b: &str, ep: f64, menge: Option<f64>, gp: Option<f64>) -> PreisOut {
        PreisOut {
            anfrage_pos: pos,
            bezeichnung: b.into(),
            einheit: "t".into(),
            einzelpreis_netto: ep,
            menge,
            gesamtpreis: gp,
            mindestmenge: None,
            gueltig_bis: "2027-03-31".into(),
            hinweis: String::new(),
        }
    }

    #[test]
    fn parsed_prices_are_checked() {
        let items = [item("Schotter 0/32", "t"), item("Splitt 2/5", "t")];
        let p = plausible(
            vec![
                out(
                    1,
                    "Mineralgemisch 0/32 Kalkstein",
                    18.5,
                    Some(10.0),
                    Some(185.0),
                ),
                out(2, "Splitt 2/5", 24.0, Some(10.0), Some(999.0)),
                out(0, "Frachtpauschale", 85.0, None, None),
                out(0, "", 5.0, None, None),
                out(7, "Sand 0/2", -1.0, None, None),
                out(1, "Mineralgemisch 0/32 Kalkstein", 18.5, None, None),
                // EP auf Cent gedruckt (intern 0,3645): GP passt trotzdem.
                out(0, "Klinker NF rot", 0.36, Some(10_000.0), Some(3645.0)),
                // Rundet auf 0: würde die Prüfung ep > 0 der Tabelle verletzen.
                out(0, "Kleinteil", 0.00004, None, None),
                PreisOut {
                    mindestmenge: Some(0.0004),
                    ..out(0, "Rasengitter", 4.0, None, None)
                },
            ],
            &items,
        );
        assert_eq!(p.len(), 4, "{p:?}");
        assert_eq!(p[0].bezeichnung, "Schotter 0/32");
        assert_eq!(p[0].ep, "18.5");
        assert_eq!(p[0].hinweis, "Angeboten: Mineralgemisch 0/32 Kalkstein");
        assert_eq!(p[0].gueltig_bis, NaiveDate::from_ymd_opt(2027, 3, 31));
        assert_eq!(p[1].bezeichnung, "Frachtpauschale");
        assert_eq!(
            (p[2].bezeichnung.as_str(), p[2].ep.as_str()),
            ("Klinker NF rot", "0.36")
        );
        assert_eq!(
            (p[3].bezeichnung.as_str(), p[3].mindestmenge.as_deref()),
            ("Rasengitter", None)
        );
        assert!(gp_mismatch(10.0, 24.0, 999.0) && !gp_mismatch(12.0, 108.75, 1305.0));
    }

    #[test]
    fn unreadable_attachments_are_reported() {
        let text = "=== Anhang: preise.csv ===\nSplitt;22,00\n\n\
                    === Anhang: scan.pdf (nicht lesbar: PDF ohne Textebene (Scan): Preise bitte \
                    von Hand erfassen) ===\n\n";
        assert_eq!(
            unreadable_notes(text).as_deref(),
            Some(
                "Anhang: scan.pdf (nicht lesbar: PDF ohne Textebene (Scan): Preise bitte von \
                 Hand erfassen)"
            )
        );
        assert_eq!(unreadable_notes("=== Anhang: preise.csv ===\nSplitt"), None);
    }

    #[test]
    fn answer_keeps_mail_body_next_to_long_attachments() {
        let agb = "A".repeat(20_000);
        let body = format!("Splitt 2/5: 22,00 EUR/t\n{}", "> Zitat\n".repeat(2_000));
        let a = answer_text("AW: ANF-2026-0001", &agb, &body);
        assert_eq!(a.chars().count(), MAX_PROMPT_CHARS);
        assert!(
            a.starts_with("Betreff: AW: ANF-2026-0001\n\nAAA"),
            "{a:.40}"
        );
        assert!(a.contains("A\n\nSplitt 2/5: 22,00 EUR/t\n"));
        // Kurze Anhänge: der Mailtext füllt den Rest, ohne Anhang bekommt er alles.
        let a = answer_text("x", "Anhang", &body);
        assert!(a.contains("Anhang\n\nSplitt") && a.chars().count() == MAX_PROMPT_CHARS);
        assert_eq!(answer_text("x", "", "Preis 5"), "Betreff: x\n\n\n\nPreis 5");
    }

    #[test]
    fn mail_text_and_send_reasons() {
        let company = Company {
            name: "Grün GmbH".into(),
            zip: "12345".into(),
            city: "Musterstadt".into(),
            ..Company::default()
        };
        let i = Inquiry {
            id: Uuid::nil(),
            nr: "ANF-2026-0004".into(),
            lv: None,
            supplier: crate::suppliers::supplier_ref(Uuid::nil(), "B".into(), "b@x.de".into()),
            status: InquiryStatus::Entwurf,
            reply_by: NaiveDate::from_ymd_opt(2026, 12, 15),
            valid_until: None,
            message: String::new(),
            sent_at: None,
            sent_via: None,
            sent_to: None,
            item_count: 1,
            reply_count: 0,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let items = [InquiryItem {
            bezeichnung: "Schotter 0/32".into(),
            einheit: "t".into(),
            menge: Decimal::new(425, 1),
        }];
        let m = compose(&company, &i, &items, InquiryMode::ApproveThenSend, true);
        assert!(m.can_send);
        assert_eq!(m.subject, "Preisanfrage ANF-2026-0004 – Grün GmbH");
        assert!(m.body.contains("1. 42,5 t Schotter 0/32"), "{}", m.body);
        assert!(m.body.contains("bis zum 15.12.2026"));
        assert!(
            m.body.ends_with("Grün GmbH\n12345 Musterstadt\n"),
            "{}",
            m.body
        );
        assert!(!compose(&company, &i, &items, InquiryMode::DocumentsOnly, true).can_send);
        assert!(!compose(&company, &i, &items, InquiryMode::ApproveThenSend, false).can_send);
    }
}
