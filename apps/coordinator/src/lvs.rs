//! Angebote: LV importieren, Einheitspreise setzen, Abgabe (X84/D84) und Excel exportieren.

use api_types::client::{
    EkRef, ExportFormat, LvDetail, LvDuplicateRequest, LvExport, LvImportRequest, LvMetaUpdate,
    LvStatus, LvSummary, PriceRef, PriceSearch, PriceSuggestion, PriceUpdateRequest, ProjectRef,
};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use db::lvs::{LvFilter, LvFull, LvMeta, LvRow, LvStats, NewLv};
use lv_model::{Decimal, Field, Lv, LvSource, Position, RoundingStrategy, Unit};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::AuthUser;
use crate::error::ApiErr;
use crate::extract::{self, ApiJson, ApiPath, ApiQuery};
use crate::price_engine;
use crate::state::AppState;

/// Größte LV-Datei; GAEB-Dateien sind selten größer als ein paar MB.
const MAX_FILE: usize = 30 * 1024 * 1024;

/// Bietername für Satz 04 der D84 (Einstellung `bidder_name`, String).
const KEY_BIDDER: &str = "bidder_name";

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/lvs",
            get(list)
                .post(import)
                // Base64 bläht um ein Drittel auf.
                .layer(DefaultBodyLimit::max(MAX_FILE / 3 * 4 + 64 * 1024)),
        )
        .route("/api/v1/lvs/{id}", get(detail).delete(remove))
        .route("/api/v1/lvs/{id}/prices", put(set_prices))
        .route("/api/v1/lvs/{id}/meta", put(set_meta))
        .route("/api/v1/lvs/{id}/duplicate", post(duplicate))
        .route("/api/v1/lvs/{id}/export/{format}", get(export))
        .route("/api/v1/lvs/{id}/suggestions", get(suggestions))
        .route("/api/v1/prices/search", get(price_search))
}

fn stats(lv: &Lv) -> LvStats {
    let (mut positions, mut priced) = (0, 0);
    for p in lv.positions() {
        positions += 1;
        if p.ep.value.is_some() {
            priced += 1;
        }
    }
    LvStats {
        positions,
        priced,
        total: lv.total().to_string(),
    }
}

pub fn summary(r: LvRow) -> LvSummary {
    let project = match (r.project_id, r.project_nr, r.project_name) {
        (Some(id), Some(nr), Some(name)) => Some(ProjectRef {
            id,
            nr,
            name,
            customer_name: r.customer_name,
        }),
        _ => None,
    };
    LvSummary {
        id: r.id,
        name: r.name,
        format: r.format,
        file_name: r.file_name,
        positions: r.positions.max(0) as u32,
        priced: r.priced.max(0) as u32,
        total: r.total.parse().unwrap_or_default(),
        revision: r.revision,
        created_by: r.created_by,
        created_at: r.created_at,
        updated_at: r.updated_at,
        status: LvStatus::parse(&r.status).unwrap_or_default(),
        offer_nr: r.offer_nr,
        project,
        due_at: r.due_at,
        submitted_at: r.submitted_at,
        discount_pct: r.discount_pct.parse().unwrap_or_default(),
        notes: r.notes,
    }
}

/// Welche Abgabe aus dem Original möglich ist: X84 aus GAEB XML, D84 aus GAEB 90.
fn exports(format: &str) -> Vec<ExportFormat> {
    let mut out = Vec::new();
    match format.chars().next() {
        Some('X') => out.push(ExportFormat::X84),
        Some('D') => out.push(ExportFormat::D84),
        _ => {}
    }
    out.push(ExportFormat::Xlsx);
    out
}

pub(crate) fn parse_lv(full: &LvFull) -> Result<Lv, ApiErr> {
    serde_json::from_value(full.lv.clone()).map_err(|e| {
        tracing::error!(id = %full.row.id, error = %e, "LV in der Datenbank nicht lesbar");
        ApiErr::internal()
    })
}

fn detail_of(full: LvFull, lv: Lv) -> LvDetail {
    let warnings = serde_json::from_value(full.warnings).unwrap_or_default();
    let exports = exports(&full.row.format);
    LvDetail {
        summary: summary(full.row),
        lv,
        warnings,
        exports,
    }
}

pub(crate) async fn load(state: &AppState, id: Uuid) -> Result<LvFull, ApiErr> {
    db::lvs::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::not_found("LV nicht gefunden"))
}

async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
) -> Result<Json<Vec<LvSummary>>, ApiErr> {
    let rows = db::lvs::list(&state.db, &LvFilter::default()).await?;
    Ok(Json(rows.into_iter().map(summary).collect()))
}

async fn import(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(req): ApiJson<LvImportRequest>,
) -> Result<Json<LvDetail>, ApiErr> {
    let bytes = B64
        .decode(req.data_base64.trim())
        .map_err(|_| ApiErr::bad_request("Dateiinhalt ist kein gültiges Base64"))?;
    if bytes.is_empty() || bytes.len() > MAX_FILE {
        return Err(ApiErr::bad_request(format!(
            "Datei leer oder größer als {} MB",
            MAX_FILE / 1024 / 1024
        )));
    }
    let file_name = extract::line("Dateiname", &req.file_name, 255)?;
    // Das Parsen großer Dateien blockiert sonst den Executor.
    let (bytes, imp) = tokio::task::spawn_blocking(move || {
        let imp = gaeb::import(&bytes);
        (bytes, imp)
    })
    .await
    .map_err(|_| ApiErr::internal())?;
    let imp = imp.map_err(|e| {
        ApiErr::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_file",
            format!("Keine lesbare GAEB-Datei: {e}"),
        )
    })?;
    let mut lv = imp.lv;
    if lv.name.trim().is_empty() {
        lv.name = file_stem(&file_name).to_string();
    }
    let format = match &lv.source {
        LvSource::Gaeb { format } => format.clone(),
        _ => imp.phase.code(),
    };
    let lv_json = serde_json::to_value(&lv).map_err(|_| ApiErr::internal())?;
    let id = db::lvs::insert(
        &state.db,
        NewLv {
            name: &lv.name,
            format: &format,
            file_name: &file_name,
            original: &bytes,
            lv: lv_json,
            warnings: serde_json::json!(imp.warnings),
            stats: stats(&lv),
            created_by: user.user_id,
            project_id: req.project_id,
        },
    )
    .await
    .map_err(project_missing)?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "lv.import",
        serde_json::json!({ "id": id, "file": file_name, "format": format }),
    )
    .await;
    let full = load(&state, id).await?;
    Ok(Json(detail_of(full, lv)))
}

/// Unbekanntes Projekt: Fremdschlüssel verletzt.
fn project_missing(e: db::SqlxError) -> ApiErr {
    if db::is_fk_violation(&e) {
        ApiErr::bad_request("Projekt nicht gefunden")
    } else {
        e.into()
    }
}

async fn detail(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<LvDetail>, ApiErr> {
    let full = load(&state, id).await?;
    let lv = parse_lv(&full)?;
    Ok(Json(detail_of(full, lv)))
}

/// Größter Einheitspreis; schützt die festen Feldbreiten der Abgabe vor Unsinn.
const MAX_EP: i64 = 100_000_000;

/// Setzt EP (kaufmännisch auf 3 Stellen gerundet) und rechnet GP = Menge × EP neu; ohne Menge
/// ist der GP der EP (wie im X84/D84).
fn apply_prices(lv: &mut Lv, req: &PriceUpdateRequest) -> Result<(), ApiErr> {
    for entry in &req.prices {
        if entry.ep.is_some_and(|ep| ep < Decimal::ZERO) {
            return Err(ApiErr::bad_request(format!(
                "Negativer Preis bei {}",
                entry.oz
            )));
        }
        if entry.ep.is_some_and(|ep| ep >= Decimal::from(MAX_EP)) {
            return Err(ApiErr::bad_request(format!(
                "Preis bei {} ist unrealistisch hoch",
                entry.oz
            )));
        }
        let ep = entry
            .ep
            .map(|ep| ep.round_dp_with_strategy(3, RoundingStrategy::MidpointAwayFromZero));
        let p = lv
            .position_mut(&entry.oz)
            .ok_or_else(|| ApiErr::bad_request(format!("Position {} gibt es nicht", entry.oz)))?;
        match ep {
            Some(ep) => {
                let old = (p.ep.value, p.gp.value);
                p.ep = Field::certain(ep);
                let gp = p.computed_gp().unwrap_or_else(|| match old {
                    // D84-Vorlage (nur Satz 23, Menge steckt implizit in GP/EP): GP im
                    // Verhältnis neu/alt EP mitziehen. Sonst Pauschale: GP = EP.
                    // shortcut: wird der EP geleert, ist die implizite Menge weg; danach GP = EP.
                    (Some(old_ep), Some(old_gp)) if !old_ep.is_zero() && old_gp != old_ep => {
                        (old_gp * ep / old_ep)
                            .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
                    }
                    _ => ep,
                });
                p.gp = Field::certain(gp);
            }
            None => {
                p.ep = Field::absent();
                p.gp = Field::absent();
            }
        }
    }
    Ok(())
}

async fn set_prices(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<PriceUpdateRequest>,
) -> Result<Json<LvDetail>, ApiErr> {
    let full = load(&state, id).await?;
    if full.row.revision != req.revision {
        return Err(conflict());
    }
    let mut lv = parse_lv(&full)?;
    apply_prices(&mut lv, &req)?;
    let lv_json = serde_json::to_value(&lv).map_err(|_| ApiErr::internal())?;
    let revision = db::lvs::update(&state.db, id, req.revision, lv_json, stats(&lv))
        .await?
        .ok_or_else(conflict)?;
    if db::prices::LEARN_STATUS.contains(&full.row.status.as_str()) {
        price_engine::sync_offer(&state.db, id).await;
    }
    // Revision und Inhalt müssen zusammenpassen: speichert jemand anderes zwischen Update und
    // Neuladen, gilt dessen Stand samt seiner Revision.
    let full = load(&state, id).await?;
    let lv = if full.row.revision == revision {
        lv
    } else {
        parse_lv(&full)?
    };
    Ok(Json(detail_of(full, lv)))
}

/// Stufen, ab denen ein Angebot eine Angebotsnummer braucht.
fn needs_offer_nr(status: LvStatus) -> bool {
    matches!(status, LvStatus::Abgegeben | LvStatus::Beauftragt)
}

/// Neuer Projektstatus, wenn ein Angebot den Status wechselt: (von, nach).
fn project_advance(status: LvStatus) -> Option<(&'static [&'static str], &'static str)> {
    match status {
        LvStatus::Abgegeben => Some((&["anfrage"], "angebot")),
        LvStatus::Beauftragt => Some((&["anfrage", "angebot"], "auftrag")),
        _ => None,
    }
}

fn meta_of(req: &LvMetaUpdate) -> Result<LvMeta, ApiErr> {
    // Erst runden, dann prüfen: 99,995 würde sonst zu 100,00 und am DB-CHECK scheitern.
    let discount = req
        .discount_pct
        .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
        .normalize();
    if discount < Decimal::ZERO || discount >= Decimal::ONE_HUNDRED {
        return Err(ApiErr::bad_request(
            "Nachlass muss zwischen 0 und unter 100 % liegen",
        ));
    }
    Ok(LvMeta {
        name: extract::required("Bezeichnung", &req.name, 200)?,
        project_id: req.project_id,
        status: req.status.as_str().to_string(),
        due_at: req.due_at,
        discount_pct: discount.to_string(),
        notes: extract::multiline("Notizen", &req.notes, 10_000)?,
    })
}

async fn set_meta(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<LvMetaUpdate>,
) -> Result<Json<LvSummary>, ApiErr> {
    let meta = meta_of(&req)?;
    let before = db::lvs::get_row(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::not_found("LV nicht gefunden"))?;
    if !db::lvs::update_meta(&state.db, id, &meta)
        .await
        .map_err(project_missing)?
    {
        return Err(ApiErr::not_found("LV nicht gefunden"));
    }
    if req.assign_offer_nr || needs_offer_nr(req.status) {
        db::lvs::assign_offer_nr(&state.db, id).await?;
    }
    // Status, Name und Nummer stehen auch in der Preis-Historie.
    let learns = |s: &str| db::prices::LEARN_STATUS.contains(&s);
    if learns(&before.status) || learns(&meta.status) {
        price_engine::sync_offer(&state.db, id).await;
    }
    let status_changed = before.status != meta.status;
    if status_changed
        && let (Some(project), Some((from, to))) = (req.project_id, project_advance(req.status))
    {
        db::projects::advance_status(&state.db, project, from, to).await?;
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "lv.meta",
        serde_json::json!({
            "id": id,
            "status": meta.status,
            "status_before": before.status,
            "project_id": meta.project_id,
            "discount_pct": meta.discount_pct,
        }),
    )
    .await;
    let row = db::lvs::get_row(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::not_found("LV nicht gefunden"))?;
    Ok(Json(summary(row)))
}

async fn duplicate(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<LvDuplicateRequest>,
) -> Result<Json<LvDetail>, ApiErr> {
    let full = load(&state, id).await?;
    let mut lv = parse_lv(&full)?;
    if req.without_prices {
        for p in lv.positions_mut() {
            p.ep = Field::absent();
            p.gp = Field::absent();
        }
    }
    let requested = extract::line("Bezeichnung", req.name.as_deref().unwrap_or(""), 200)?;
    let name = if requested.is_empty() {
        let base: String = full.row.name.chars().take(190).collect();
        format!("{base} (Kopie)")
    } else {
        requested
    };
    let lv_json = serde_json::to_value(&lv).map_err(|_| ApiErr::internal())?;
    let new_id = db::lvs::insert(
        &state.db,
        NewLv {
            name: &name,
            format: &full.row.format,
            file_name: &full.row.file_name,
            original: &full.original,
            lv: lv_json,
            warnings: full.warnings.clone(),
            stats: stats(&lv),
            created_by: user.user_id,
            project_id: full.row.project_id,
        },
    )
    .await?;
    // Nachlass und Notizen übernehmen, Status/Termin/Nummer nicht (neuer Entwurf).
    db::lvs::update_meta(
        &state.db,
        new_id,
        &LvMeta {
            name: name.clone(),
            project_id: full.row.project_id,
            status: LvStatus::Entwurf.as_str().to_string(),
            due_at: None,
            discount_pct: full.row.discount_pct.clone(),
            notes: full.row.notes.clone(),
        },
    )
    .await?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "lv.duplicate",
        serde_json::json!({ "id": new_id, "from": id, "without_prices": req.without_prices }),
    )
    .await;
    let full = load(&state, new_id).await?;
    Ok(Json(detail_of(full, lv)))
}

fn conflict() -> ApiErr {
    ApiErr::new(
        StatusCode::CONFLICT,
        "conflict",
        "Das LV wurde inzwischen von jemand anderem gespeichert. Bitte neu laden.",
    )
}

async fn remove(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, ApiErr> {
    if !db::lvs::delete(&state.db, id).await? {
        return Err(ApiErr::not_found("LV nicht gefunden"));
    }
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "lv.delete",
        serde_json::json!({ "id": id }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Kandidaten je Position aus der Datenbank; die Preis-Engine filtert und gewichtet sie.
const HITS_PER_POSITION: i64 = 30;
/// Einkaufspreise aus Lieferantenbelegen je Position.
const EK_PER_POSITION: i64 = 12;
/// Einkaufspreise je Position in der Antwort.
const REFS_PER_POSITION: usize = 5;

/// Passt die Einheit des früheren Preises? Unbekannte Einheiten zählen nur bei gleichem Text.
fn same_unit(pos: &Position, other: Option<&str>) -> bool {
    let Some(raw) = pos
        .einheit
        .raw
        .as_deref()
        .or(pos.einheit.value.map(Unit::symbol))
    else {
        return true;
    };
    let Some(other) = other else { return false };
    match (
        pos.einheit.value.or_else(|| Unit::parse(raw)),
        Unit::parse(other),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => raw.trim().eq_ignore_ascii_case(other.trim()),
    }
}

fn to_ref(h: db::prices::PriceHit) -> Option<PriceRef> {
    Some(PriceRef {
        ep: h.ep.parse().ok()?,
        einheit: h.einheit,
        menge: h.menge.and_then(|m| m.parse().ok()),
        kurztext: h.kurztext,
        lv_name: h.lv_name,
        phase: u8::try_from(h.phase).unwrap_or(0),
        path: h.rel_path,
        date: h.mtime,
        similarity: h.similarity,
        key: format!("p{}", h.id),
        own_status: h.own_status.as_deref().and_then(LvStatus::parse),
    })
}

/// Ordnet die Treffer den Positionen zu und lässt die Preis-Engine die Referenzen auswählen
/// (Einheit, Attribute, Ausreißer, Gewicht).
fn group_hits(
    positions: &[&Position],
    hits: Vec<db::prices::PriceHit>,
    stichtag: chrono::NaiveDate,
    index: &pricing::PriceIndex,
    params: &pricing::Params,
) -> Vec<PriceSuggestion> {
    let mut je: Vec<Vec<PriceRef>> = vec![Vec::new(); positions.len()];
    for h in hits {
        let Some(list) = usize::try_from(h.query_idx - 1)
            .ok()
            .and_then(|i| je.get_mut(i))
        else {
            continue;
        };
        if let Some(r) = to_ref(h) {
            list.push(r);
        }
    }
    positions
        .iter()
        .zip(je)
        .filter(|(_, refs)| !refs.is_empty())
        .filter_map(|(pos, refs)| {
            let query = pricing::Query::from_position(pos, stichtag)?;
            Some(PriceSuggestion {
                oz: pos.oz.value.clone()?,
                refs: price_engine::select_refs(&query, refs, index, params),
                ek: Vec::new(),
            })
        })
        .collect()
}

fn to_ek(h: db::ek::EkHit) -> Option<EkRef> {
    Some(EkRef {
        ep: h.ep.parse().ok()?,
        menge: h.menge.and_then(|m| m.parse().ok()),
        einheit: h.einheit,
        bezeichnung: h.bezeichnung,
        lieferant: h.lieferant,
        date: h.belegdatum.unwrap_or_else(|| h.mtime.date_naive()),
        path: h.rel_path,
        similarity: h.similarity,
    })
}

/// Hängt die Einkaufspreise an. Die Einheit filtert hier nicht (Lieferanten rechnen oft in t
/// statt m²), sortiert aber: gleiche Einheit zuerst, dann nach Ähnlichkeit.
fn add_ek(positions: &[&Position], hits: Vec<db::ek::EkHit>, out: &mut Vec<PriceSuggestion>) {
    for h in hits {
        let Some(pos) = usize::try_from(h.query_idx - 1)
            .ok()
            .and_then(|i| positions.get(i))
        else {
            continue;
        };
        let Some(oz) = pos.oz.value.clone() else {
            continue;
        };
        let Some(r) = to_ek(h) else { continue };
        let entry = match out.iter_mut().position(|s| s.oz == oz) {
            Some(i) => &mut out[i],
            None => {
                out.push(PriceSuggestion {
                    oz,
                    refs: Vec::new(),
                    ek: Vec::new(),
                });
                out.last_mut().expect("eben angelegt")
            }
        };
        entry.ek.push(r);
    }
    for s in out.iter_mut() {
        let Some(pos) = positions
            .iter()
            .find(|p| p.oz.value.as_ref() == Some(&s.oz))
        else {
            continue;
        };
        s.ek.sort_by(|a, b| {
            let ua = !same_unit(pos, a.einheit.as_deref());
            let ub = !same_unit(pos, b.einheit.as_deref());
            ua.cmp(&ub).then(b.similarity.total_cmp(&a.similarity))
        });
        s.ek.truncate(REFS_PER_POSITION);
    }
}

async fn suggestions(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<Vec<PriceSuggestion>>, ApiErr> {
    let full = load(&state, id).await?;
    let lv = parse_lv(&full)?;
    let positions: Vec<&Position> = lv
        .positions()
        .filter(|p| p.oz.value.is_some())
        .filter(|p| {
            p.kurztext
                .value
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty())
        })
        .collect();
    let texts: Vec<String> = positions
        .iter()
        .map(|p| p.kurztext.value.clone().unwrap_or_default())
        .collect();
    if texts.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let hits = db::prices::similar(&state.db, &texts, HITS_PER_POSITION, Some(id)).await?;
    let (index, params) = price_engine::load(&state.db).await?;
    let stichtag = chrono::Utc::now().date_naive();
    let mut out = group_hits(&positions, hits, stichtag, &index, &params);
    let ek = db::ek::similar(&state.db, &texts, EK_PER_POSITION).await?;
    add_ek(&positions, ek, &mut out);
    Ok(Json(out))
}

/// Treffer der Preisauskunft je Art.
const SEARCH_HITS: i64 = 40;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SearchQuery {
    q: String,
}

async fn price_search(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiQuery(q): ApiQuery<SearchQuery>,
) -> Result<Json<PriceSearch>, ApiErr> {
    let query = extract::line("Suchtext", &q.q, 200)?;
    if query.chars().count() < 3 {
        return Ok(Json(PriceSearch::default()));
    }
    let refs = db::prices::search(&state.db, &query, SEARCH_HITS).await?;
    let ek = db::prices::search_ek(&state.db, &query, SEARCH_HITS).await?;
    Ok(Json(PriceSearch {
        refs: refs.into_iter().filter_map(to_ref).collect(),
        ek: ek.into_iter().filter_map(to_ek).collect(),
    }))
}

fn file_stem(name: &str) -> &str {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.rsplit_once('.').map_or(base, |(stem, _)| stem)
}

async fn export(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath((id, format)): ApiPath<(Uuid, String)>,
) -> Result<Json<LvExport>, ApiErr> {
    let format = ExportFormat::parse(&format)
        .ok_or_else(|| ApiErr::bad_request("Format muss x84, d84 oder xlsx sein"))?;
    let full = load(&state, id).await?;
    if !exports(&full.row.format).contains(&format) {
        return Err(ApiErr::bad_request(format!(
            "{} ist aus einer {}-Datei nicht möglich",
            format.as_str().to_uppercase(),
            full.row.format
        )));
    }
    let lv = parse_lv(&full)?;
    let stem = file_stem(&full.row.file_name);
    let write_err = |e: &dyn std::fmt::Display| {
        tracing::error!(%id, error = %e, "Export fehlgeschlagen");
        ApiErr::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "export_failed",
            format!("Export fehlgeschlagen: {e}"),
        )
    };
    let (file_name, data, missing) = match format {
        ExportFormat::X84 => {
            let xml = gaeb::decode(&full.original).map_err(|e| write_err(&e))?;
            let out = gaeb::write_x84(&xml, &lv).map_err(|e| write_err(&e))?;
            (
                format!("{stem}.X84"),
                out.xml.into_bytes(),
                out.missing_prices,
            )
        }
        ExportFormat::D84 => {
            // Bieter: Einstellung `bidder_name`; leer bleibt der Satz 04 der D83 stehen
            // (so verspricht es das Admin-Formular, kein Rückfall auf den Firmennamen).
            let bidder = db::settings::get_raw(&state.db, KEY_BIDDER)
                .await?
                .and_then(|v| v.as_str().map(str::to_string))
                .filter(|s| !s.trim().is_empty());
            let out = gaeb::write_d84(&full.original, &lv, bidder.as_deref())
                .map_err(|e| write_err(&e))?;
            (format!("{stem}.D84"), out.bytes, out.missing_prices)
        }
        ExportFormat::Xlsx => {
            let opts = export::XlsxOptions {
                langtext: true,
                ..Default::default()
            };
            let bytes = export::lv_to_xlsx(&lv, &opts).map_err(|e| write_err(&e))?;
            let missing: Vec<String> = lv
                .positions()
                .filter(|p| p.ep.value.is_none())
                .map(|p| match &p.oz.value {
                    Some(oz) => oz.to_string(),
                    None => {
                        p.oz.raw
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("ohne OZ")
                            .to_string()
                    }
                })
                .collect();
            (format!("{stem}.xlsx"), bytes, missing)
        }
    };
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "lv.export",
        serde_json::json!({ "id": id, "format": format.as_str(), "missing_prices": missing.len() }),
    )
    .await;
    Ok(Json(LvExport {
        file_name,
        data_base64: B64.encode(data),
        missing_prices: missing.iter().map(ToString::to_string).collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use api_types::client::PriceEntry;
    use lv_model::{Node, Oz, Position};

    fn lv() -> Lv {
        let mut p = Position::new(Oz::parse("01.0010").unwrap(), "Rasen");
        p.menge = Field::certain(Decimal::new(125, 1));
        let pauschal = Position::new(Oz::parse("01.0020").unwrap(), "Baustelle");
        Lv {
            name: "Test".into(),
            source: LvSource::Gaeb {
                format: "D83".into(),
            },
            currency: "EUR".into(),
            oz_mask: None,
            nodes: vec![
                Node::Position(Box::new(p)),
                Node::Position(Box::new(pauschal)),
            ],
        }
    }

    fn entry(oz: &str, ep: Option<Decimal>) -> PriceEntry {
        PriceEntry {
            oz: Oz::parse(oz).unwrap(),
            ep,
        }
    }

    #[test]
    fn prices_set_gp_and_stats() {
        let mut lv = lv();
        let req = PriceUpdateRequest {
            revision: 1,
            prices: vec![
                entry("01.0010", Some(Decimal::new(333, 2))),
                entry("01.0020", Some(Decimal::new(500, 0))),
            ],
        };
        apply_prices(&mut lv, &req).unwrap();
        let ps: Vec<_> = lv.positions().collect();
        // 12,5 × 3,33 = 41,625 → 41,63; Pauschale ohne Menge: GP = EP.
        assert_eq!(ps[0].gp.value, Some(Decimal::new(4163, 2)));
        assert_eq!(ps[1].gp.value, Some(Decimal::new(500, 0)));
        let s = stats(&lv);
        assert_eq!((s.positions, s.priced, s.total.as_str()), (2, 2, "541.63"));

        apply_prices(
            &mut lv,
            &PriceUpdateRequest {
                revision: 2,
                prices: vec![entry("01.0010", None)],
            },
        )
        .unwrap();
        assert_eq!(stats(&lv).priced, 1);
    }

    #[test]
    fn rejects_unknown_oz_and_negative_price() {
        let mut lv = lv();
        let unknown = PriceUpdateRequest {
            revision: 1,
            prices: vec![entry("09.0001", Some(Decimal::ONE))],
        };
        assert_eq!(
            apply_prices(&mut lv, &unknown).unwrap_err().code,
            "bad_request"
        );
        let negative = PriceUpdateRequest {
            revision: 1,
            prices: vec![entry("01.0010", Some(Decimal::new(-1, 0)))],
        };
        assert!(apply_prices(&mut lv, &negative).is_err());
    }

    #[test]
    fn repriced_d84_template_keeps_implicit_quantity() {
        // Eigene D84 als Vorlage: nur Satz 23, GP 1.500 = 5 × EP 300 ohne Menge in der Datei.
        let mut s = String::new();
        for (i, l) in [
            "00        84 23B0424                                          1122PPPPI90",
            "2301010001  0000030000  000000150000",
            "320101      000000150000",
            "99000000150000",
        ]
        .iter()
        .enumerate()
        {
            s.push_str(&format!("{l:<74}{:06}\r\n", i + 1));
        }
        let original = s.into_bytes();
        let mut lv = gaeb::import(&original).unwrap().lv;
        let req = |ep| PriceUpdateRequest {
            revision: 1,
            prices: vec![entry("01.01.0001", Some(ep))],
        };
        // Unveränderter EP darf den GP nicht auf den EP zusammenfallen lassen.
        apply_prices(&mut lv, &req(Decimal::new(300, 0))).unwrap();
        apply_prices(&mut lv, &req(Decimal::new(310, 0))).unwrap();
        let out = gaeb::write_d84(&original, &lv, None).unwrap();
        assert_eq!(out.total, Decimal::new(1550, 0));
        assert!(
            String::from_utf8_lossy(&out.bytes).contains("2301010001  0000031000  000000155000")
        );
    }

    fn meta(discount: Decimal) -> LvMetaUpdate {
        LvMetaUpdate {
            name: "Test".into(),
            project_id: None,
            status: LvStatus::Entwurf,
            due_at: None,
            discount_pct: discount,
            notes: String::new(),
            assign_offer_nr: false,
        }
    }

    #[test]
    fn discount_checked_after_rounding() {
        assert_eq!(
            meta_of(&meta(Decimal::new(99_995, 3))).unwrap_err().code,
            "bad_request"
        );
        assert_eq!(
            meta_of(&meta(Decimal::new(99_994, 3)))
                .unwrap()
                .discount_pct,
            "99.99"
        );
        assert!(meta_of(&meta(Decimal::new(-1, 3))).is_ok());
    }

    fn hit(idx: i32, ep: &str, einheit: Option<&str>, lv: &str) -> db::prices::PriceHit {
        static ID: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
        db::prices::PriceHit {
            query_idx: idx,
            id: ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            own_status: None,
            ep: ep.into(),
            menge: None,
            einheit: einheit.map(Into::into),
            kurztext: "Rasen".into(),
            lv_name: lv.into(),
            phase: 84,
            rel_path: "2020/x.d84".into(),
            mtime: chrono::Utc::now(),
            similarity: 0.8,
        }
    }

    #[test]
    fn hits_grouped_by_position_and_weighed_by_engine() {
        let mut rasen = Position::new(Oz::parse("01.0010").unwrap(), "Rasen");
        rasen.einheit = Field::parsed(Unit::parse("qm"), "qm");
        let ohne = Position::new(Oz::parse("01.0020").unwrap(), "Baustelle");
        let hits = vec![
            hit(1, "3.50", Some("m2"), "Kita"),
            hit(1, "9.00", Some("St"), "Schule"),
            hit(1, "4.10", Some("m²"), "Schule"),
            hit(2, "500", None, "Kita"),
            hit(7, "1", None, "unbekannt"),
        ];
        let out = group_hits(
            &[&rasen, &ohne],
            hits,
            chrono::Utc::now().date_naive(),
            &pricing::PriceIndex::default(),
            &pricing::Params::default(),
        );
        assert_eq!(out.len(), 2);
        // Passende Einheit zuerst, Stück (falsche Einheit) als ausgeschlossene am Ende.
        let eps: Vec<String> = out[0].refs.iter().map(|r| r.ep.to_string()).collect();
        assert_eq!(eps.len(), 3);
        assert_eq!(eps[2], "9.00");
        assert!(out[0].refs.iter().all(|r| r.key.starts_with('p')));
        assert_eq!(out[1].refs.len(), 1);
    }

    #[test]
    fn ek_attached_same_unit_first() {
        let mut rasen = Position::new(Oz::parse("01.0010").unwrap(), "Rasen");
        rasen.einheit = Field::parsed(Unit::parse("qm"), "qm");
        let ek = |idx: i32, ep: &str, einheit: &str, sim: f32| db::ek::EkHit {
            query_idx: idx,
            ep: ep.into(),
            menge: None,
            einheit: Some(einheit.into()),
            bezeichnung: "Rasensaatgut".into(),
            lieferant: "Saaten GmbH".into(),
            belegdatum: None,
            rel_path: "2024/x.pdf".into(),
            mtime: chrono::Utc::now(),
            similarity: sim,
        };
        let mut out = Vec::new();
        add_ek(
            &[&rasen],
            vec![
                ek(1, "9.50", "kg", 0.9),
                ek(1, "0.40", "M2", 0.5),
                ek(3, "1", "St", 1.0),
            ],
            &mut out,
        );
        assert_eq!(out.len(), 1);
        let eps: Vec<String> = out[0].ek.iter().map(|r| r.ep.to_string()).collect();
        assert_eq!(eps, ["0.40", "9.50"]);
    }

    #[test]
    fn exports_by_format_and_stem() {
        assert_eq!(exports("X83"), [ExportFormat::X84, ExportFormat::Xlsx]);
        assert_eq!(exports("D83"), [ExportFormat::D84, ExportFormat::Xlsx]);
        assert_eq!(file_stem("C:\\LV\\Kita Süd.d83"), "Kita Süd");
        assert_eq!(file_stem("ohne_endung"), "ohne_endung");
    }
}
