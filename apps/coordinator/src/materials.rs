//! Materialbedarf der Angebote: Auslesen mit dem LLM (im Hintergrund, ein Angebot nach dem
//! anderen), Bearbeiten von Hand und Aufgliederung der Einheitspreise mit Lieferantenpreisen.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use api_types::client::{
    Breakdown, BreakdownInput, JobState, LvMaterial, LvMaterialInput, LvMaterials,
    MATERIAL_CATEGORIES, MaterialJob, MaterialPriceHits, MaterialSource, SupplierPrice,
};
use axum::extract::State;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{NaiveDate, Utc};
use db::materials::{BreakdownRow, JobRow, MaterialData, MaterialRow};
use llm::{ChatMessage, ChatOptions, LlmClient, LlmError};
use lv_model::{Decimal, Lv};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::api::AuthUser;
use crate::chatbot::ChatActivity;
use crate::error::ApiErr;
use crate::extract::{self, ApiJson, ApiPath};
use crate::state::AppState;

/// Positionen je LLM-Anfrage.
const BATCH: usize = 6;
/// Langtext je Position (Zeichen); Mengenangaben stehen vorn.
const LANGTEXT_CHARS: usize = 900;
const LLM_TIMEOUT: Duration = Duration::from_secs(600);
/// Lieferantenpreise je Materialzeile.
const PRICES_PER_MATERIAL: i64 = 5;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/lvs/{id}/materials",
            get(materials).post(add_material),
        )
        .route("/api/v1/lvs/{id}/materials/extract", post(extract_start))
        .route(
            "/api/v1/lvs/{id}/materials/{material_id}",
            put(update_material).delete(delete_material),
        )
        .route("/api/v1/lvs/{id}/breakdown/{oz}", put(save_breakdown))
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap_or_default()
}

fn material(r: MaterialRow) -> LvMaterial {
    LvMaterial {
        id: r.id,
        oz: r.oz,
        kategorie: r.kategorie,
        bezeichnung: r.bezeichnung,
        einheit: r.einheit,
        menge_je_einheit: dec(&r.menge_je_einheit),
        verlust_pct: dec(&r.verlust_pct),
        preis: r.preis.as_deref().map(dec),
        preis_ref: r.preis_ref,
        source: MaterialSource::parse(&r.source).unwrap_or_default(),
    }
}

fn job(r: JobRow) -> MaterialJob {
    MaterialJob {
        state: JobState::parse(&r.state).unwrap_or_default(),
        done: u32::try_from(r.done).unwrap_or(0),
        total: u32::try_from(r.total).unwrap_or(0),
        error: r.error,
        requested_at: r.requested_at,
        finished_at: r.finished_at,
    }
}

/// Bis dahin müssen Lieferantenpreise gelten: Abgabetermin (sonst heute) plus Bindefrist.
async fn needed_until(state: &AppState, due: Option<NaiveDate>) -> Result<NaiveDate, ApiErr> {
    let company = crate::dashboard::load_company(state).await?;
    let start = due.unwrap_or_else(|| Utc::now().date_naive());
    Ok(start + chrono::Duration::days(i64::from(company.offer_validity_days)))
}

/// Sortiert Lieferantenpreise für eine Materialzeile: gültig bis `needed` zuerst, dann gleiche
/// Einheit, dann der günstigste.
fn rank_prices(prices: &mut [SupplierPrice], einheit: &str, needed: NaiveDate) {
    prices.sort_by(|a, b| {
        let key = |p: &SupplierPrice| {
            (
                p.gueltig_bis.is_some_and(|g| g < needed),
                !p.einheit.trim().eq_ignore_ascii_case(einheit.trim()),
            )
        };
        key(a).cmp(&key(b)).then(a.ep.cmp(&b.ep))
    });
}

pub(crate) async fn load_materials(state: &AppState, lv_id: Uuid) -> Result<LvMaterials, ApiErr> {
    let row = db::lvs::get_row(&state.db, lv_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("LV nicht gefunden"))?;
    let materials: Vec<LvMaterial> = db::materials::list(&state.db, lv_id)
        .await?
        .into_iter()
        .map(material)
        .collect();
    let needed = needed_until(state, row.due_at.map(|d| d.date_naive())).await?;
    let texts: Vec<String> = materials.iter().map(|m| m.bezeichnung.clone()).collect();
    let today = Utc::now().date_naive();
    let mut by_idx: HashMap<usize, Vec<SupplierPrice>> = HashMap::new();
    if !texts.is_empty() {
        for r in db::supplier_prices::similar(&state.db, &texts, today, PRICES_PER_MATERIAL).await?
        {
            let idx = usize::try_from(r.query_idx).unwrap_or(0).saturating_sub(1);
            by_idx
                .entry(idx)
                .or_default()
                .push(crate::inquiries::supplier_price(r));
        }
    }
    let prices = materials
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let mut p = by_idx.remove(&i)?;
            rank_prices(&mut p, &m.einheit, needed);
            Some(MaterialPriceHits {
                material_id: m.id,
                prices: p,
            })
        })
        .collect();
    let breakdowns = db::materials::breakdowns(&state.db, lv_id)
        .await?
        .into_iter()
        .map(|b| Breakdown {
            minuten: dec(&b.minuten),
            geraet: dec(&b.geraet),
            fremd: dec(&b.fremd),
            oz: b.oz,
        })
        .collect();
    Ok(LvMaterials {
        materials,
        job: db::materials::job(&state.db, lv_id).await?.map(job),
        breakdowns,
        prices,
        needed_until: needed,
    })
}

async fn materials(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<LvMaterials>, ApiErr> {
    Ok(Json(load_materials(&state, id).await?))
}

/// Prüft eine Dezimalzahl in `[min, max)` bzw. `(0, max)`.
fn range(field: &str, v: Decimal, min_incl: bool, max: Decimal) -> Result<String, ApiErr> {
    let ok = if min_incl {
        v >= Decimal::ZERO
    } else {
        v > Decimal::ZERO
    };
    if !ok || v >= max {
        return Err(ApiErr::bad_request(format!(
            "{field}: {} liegt außerhalb des zulässigen Bereichs",
            v.normalize()
        )));
    }
    Ok(v.normalize().to_string())
}

/// Prüft eine Materialzeile; die OZ muss eine Position des LV sein.
async fn material_data(
    state: &AppState,
    lv_id: Uuid,
    i: &LvMaterialInput,
) -> Result<MaterialData, ApiErr> {
    let full = crate::lvs::load(state, lv_id).await?;
    let lv = crate::lvs::parse_lv(&full)?;
    let oz = i.oz.trim();
    if !lv
        .positions()
        .any(|p| p.oz.value.as_ref().is_some_and(|o| o.to_string() == oz))
    {
        return Err(ApiErr::bad_request(format!(
            "Position {oz} gibt es in diesem LV nicht"
        )));
    }
    if !MATERIAL_CATEGORIES.iter().any(|(k, _)| *k == i.kategorie) {
        return Err(ApiErr::bad_request(format!(
            "Unbekannte Warengruppe „{}“",
            i.kategorie
        )));
    }
    Ok(MaterialData {
        oz: oz.to_string(),
        kategorie: i.kategorie.clone(),
        bezeichnung: extract::required("Bezeichnung", &i.bezeichnung, 300)?,
        einheit: extract::required("Einheit", &i.einheit, 20)?,
        menge_je_einheit: range(
            "Menge je Einheit",
            i.menge_je_einheit,
            false,
            Decimal::from(100_000),
        )?,
        verlust_pct: range("Verlust", i.verlust_pct, true, Decimal::ONE_HUNDRED)?,
    })
}

async fn add_material(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<LvMaterialInput>,
) -> Result<Json<LvMaterials>, ApiErr> {
    let d = material_data(&state, id, &input).await?;
    db::materials::insert(&state.db, id, &d, "manuell").await?;
    Ok(Json(load_materials(&state, id).await?))
}

async fn update_material(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath((id, material_id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(input): ApiJson<LvMaterialInput>,
) -> Result<Json<LvMaterials>, ApiErr> {
    let d = material_data(&state, id, &input).await?;
    db::materials::update(&state.db, id, material_id, &d)
        .await?
        .ok_or_else(|| ApiErr::not_found("Materialzeile nicht gefunden"))?;
    Ok(Json(load_materials(&state, id).await?))
}

async fn delete_material(
    State(state): State<AppState>,
    _user: AuthUser,
    ApiPath((id, material_id)): ApiPath<(Uuid, Uuid)>,
) -> Result<Json<LvMaterials>, ApiErr> {
    if !db::materials::delete(&state.db, id, material_id).await? {
        return Err(ApiErr::not_found("Materialzeile nicht gefunden"));
    }
    Ok(Json(load_materials(&state, id).await?))
}

/// Stellt das Auslesen ein (läuft es schon, bleibt es dabei).
async fn extract_start(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<LvMaterials>, ApiErr> {
    crate::lvs::load(&state, id).await?;
    if db::materials::job_request(&state.db, id, user.user_id).await? {
        state.work.notify_waiters();
        db::audit::record(
            &state.db,
            Some(user.user_id),
            "lv.materials_extract",
            json!({ "id": id }),
        )
        .await;
    }
    Ok(Json(load_materials(&state, id).await?))
}

async fn save_breakdown(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath((id, oz)): ApiPath<(Uuid, String)>,
    ApiJson(input): ApiJson<BreakdownInput>,
) -> Result<Json<LvMaterials>, ApiErr> {
    let lv = crate::lvs::parse_lv(&crate::lvs::load(&state, id).await?)?;
    if !lv
        .positions()
        .any(|p| p.oz.value.as_ref().is_some_and(|o| o.to_string() == oz))
    {
        return Err(ApiErr::not_found(format!("Position {oz} nicht gefunden")));
    }
    let max = Decimal::from(1_000_000);
    let b = BreakdownRow {
        oz: oz.clone(),
        minuten: range("Minuten", input.minuten, true, max)?,
        geraet: range("Gerät", input.geraet, true, max)?,
        fremd: range("Fremdleistung", input.fremd, true, max)?,
    };
    let mut prices = Vec::with_capacity(input.prices.len());
    for p in &input.prices {
        let preis = p
            .preis
            .map(|v| range("Materialpreis", v, true, max))
            .transpose()?;
        prices.push((p.material_id, preis, p.preis_ref));
    }
    db::materials::save_breakdown(&state.db, id, &b, &prices, user.user_id).await?;
    Ok(Json(load_materials(&state, id).await?))
}

// --- Auslesen mit dem LLM ------------------------------------------------------------------

const SYSTEM: &str = "Du bist Kalkulator in einem Garten- und Landschaftsbaubetrieb und ermittelst \
den Materialbedarf von Leistungspositionen, um Preise bei Lieferanten anzufragen. Gib für jede \
Position die Materialien zurück, die eingekauft werden müssen (Baustoffe, Pflanzen, Saatgut, \
Mietgeräte nur wenn ausdrücklich verlangt). Keine Lohnleistung, keine eigenen Maschinen, keine \
Entsorgung. Positionen ohne Einkauf (Stundenlohn, Abbruch, Baustelleneinrichtung, reine \
Pflegearbeit) bekommen eine leere Liste.\n\
bezeichnung: so, wie man das Material bestellt, mit Maßen, Körnung, Farbe, Güte oder Sorte, ohne \
Mengen.\n\
einheit: Verkaufseinheit beim Lieferanten: m2 für Pflaster und Platten, St für Bordsteine, \
Rinnen und Pflanzen, t für Schotter, Splitt, Kies und Sand, m3 für Beton, Oberboden und Mulch, \
kg für Saatgut und Dünger, m für Rohre und Kanten.\n\
menge_je_einheit: Materialmenge je Einheit der Position. Beispiele: Pflaster je m2: 1 m2. \
Schottertragschicht 20 cm je m2: 0,2 m3 · 2,0 t/m3 = 0,4 t. Tragschicht je m3: 2,0 t. Bettung \
Splitt 4 cm je m2: 0,04 m3 · 1,6 t/m3 = 0,064 t. Rasen ansäen je m2: 0,03 kg Saatgut. Bordstein \
100 cm lang je m: 1 St, dazu Beton für Fundament und Rückenstütze etwa 0,06 m3. Oberboden 20 cm \
je m2: 0,2 m3. Fehlt eine Angabe, nimm den üblichen Wert.\n\
verlust_pct: Verschnitt und Verlust in Prozent, z. B. Pflaster 3, Platten 5, Schüttgut 5, \
Pflanzen 0.\n\
kategorie: eine der vorgegebenen Warengruppen.";

#[derive(Debug, Clone)]
struct PosIn {
    oz: String,
    text: String,
}

#[derive(Debug, Deserialize)]
struct Antwort {
    positionen: Vec<PosOut>,
}

#[derive(Debug, Deserialize)]
struct PosOut {
    oz: String,
    materialien: Vec<MatOut>,
}

#[derive(Debug, Deserialize)]
struct MatOut {
    kategorie: String,
    bezeichnung: String,
    einheit: String,
    menge_je_einheit: f64,
    verlust_pct: f64,
}

fn schema() -> serde_json::Value {
    let kategorien: Vec<&str> = MATERIAL_CATEGORIES.iter().map(|(k, _)| *k).collect();
    json!({
        "type": "object",
        "properties": {
            "positionen": {"type": "array", "items": {
                "type": "object",
                "properties": {
                    "oz": {"type": "string"},
                    "materialien": {"type": "array", "items": {
                        "type": "object",
                        "properties": {
                            "kategorie": {"type": "string", "enum": kategorien},
                            "bezeichnung": {"type": "string"},
                            "einheit": {"type": "string"},
                            "menge_je_einheit": {"type": "number"},
                            "verlust_pct": {"type": "number"}
                        },
                        "required": ["kategorie", "bezeichnung", "einheit", "menge_je_einheit", "verlust_pct"]
                    }}
                },
                "required": ["oz", "materialien"]
            }}
        },
        "required": ["positionen"]
    })
}

/// Positionen mit OZ und Kurztext als Eingabe für das LLM.
fn positions_of(lv: &Lv) -> Vec<PosIn> {
    lv.positions()
        .filter_map(|p| {
            let oz = p.oz.value.as_ref()?.to_string();
            let kurz = p.kurztext.value.as_deref()?.trim();
            if kurz.is_empty() {
                return None;
            }
            let lang: String = p
                .langtext
                .value
                .as_deref()
                .unwrap_or("")
                .chars()
                .take(LANGTEXT_CHARS)
                .collect();
            let einheit = p
                .einheit
                .raw
                .clone()
                .or_else(|| p.einheit.value.map(|u| u.symbol().to_string()))
                .unwrap_or_default();
            let menge = p.menge.value.map(|m| m.normalize().to_string());
            Some(PosIn {
                text: format!(
                    "OZ {oz}: {kurz}\nMenge: {} {einheit}\n{}",
                    menge.unwrap_or_else(|| "?".into()),
                    lang.trim()
                ),
                oz,
            })
        })
        .collect()
}

/// Prüft die Antwort des LLM: nur OZ der Anfrage, bekannte Warengruppe (sonst „sonstiges“),
/// sinnvolle Mengen; doppelte Zeilen fallen weg.
fn plausible(antwort: Antwort, batch: &[PosIn]) -> HashMap<String, Vec<MaterialData>> {
    let mut out: HashMap<String, Vec<MaterialData>> = HashMap::new();
    for p in antwort.positionen {
        let oz = p.oz.trim().trim_start_matches("OZ ").trim().to_string();
        if !batch.iter().any(|b| b.oz == oz) {
            continue;
        }
        let rows = out.entry(oz.clone()).or_default();
        for m in p.materialien {
            let bez: String = m.bezeichnung.trim().chars().take(300).collect();
            let einheit: String = m.einheit.trim().chars().take(20).collect();
            if bez.is_empty()
                || einheit.is_empty()
                || !m.menge_je_einheit.is_finite()
                || m.menge_je_einheit <= 0.0
                || m.menge_je_einheit >= 100_000.0
            {
                continue;
            }
            let kategorie = if MATERIAL_CATEGORIES.iter().any(|(k, _)| *k == m.kategorie) {
                m.kategorie
            } else {
                "sonstiges".to_string()
            };
            let verlust = if m.verlust_pct.is_finite() {
                m.verlust_pct.clamp(0.0, 50.0)
            } else {
                0.0
            };
            let row = MaterialData {
                oz: oz.clone(),
                kategorie,
                bezeichnung: bez,
                einheit,
                menge_je_einheit: format!("{}", (m.menge_je_einheit * 10_000.0).round() / 10_000.0),
                verlust_pct: format!("{}", verlust.round()),
            };
            if row.menge_je_einheit != "0" && !rows.contains(&row) {
                rows.push(row);
            }
        }
    }
    out
}

async fn extract_batch(
    llm: &LlmClient,
    batch: &[PosIn],
) -> Result<HashMap<String, Vec<MaterialData>>, LlmError> {
    let user = batch
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");
    let messages = [ChatMessage::system(SYSTEM), ChatMessage::user(user)];
    let options = ChatOptions {
        temperature: 0.0,
        max_tokens: Some(3000),
        dry_multiplier: None,
    };
    let a: Antwort = llm
        .chat_json(&messages, &options, "materialbedarf", &schema())
        .await?;
    Ok(plausible(a, batch))
}

/// Liest ein Angebot aus. `Err`: Text für den Nutzer.
async fn process(pool: &db::PgPool, llm: &LlmClient, lv_id: Uuid) -> Result<(), String> {
    let Some(full) = db::lvs::get(pool, lv_id)
        .await
        .map_err(|e| format!("Datenbank: {e}"))?
    else {
        return Ok(());
    };
    let lv: Lv = serde_json::from_value(full.lv).map_err(|_| "LV nicht lesbar".to_string())?;
    let positions = positions_of(&lv);
    let total = i32::try_from(positions.len()).unwrap_or(i32::MAX);
    let _ = db::materials::job_progress(pool, lv_id, 0, total).await;
    let mut done = 0;
    let mut unreadable = 0;
    for batch in positions.chunks(BATCH) {
        // Ein zweiter Versuch, wenn das Modell kaputtes JSON liefert.
        let mut result = extract_batch(llm, batch).await;
        if matches!(
            result,
            Err(LlmError::Deserialize(_) | LlmError::InvalidResponse(_))
        ) {
            result = extract_batch(llm, batch).await;
        }
        match result {
            Ok(mut map) => {
                for p in batch {
                    let rows = map.remove(&p.oz).unwrap_or_default();
                    db::materials::replace_llm(pool, lv_id, &p.oz, &rows)
                        .await
                        .map_err(|e| format!("Datenbank: {e}"))?;
                }
            }
            Err(e @ (LlmError::Deserialize(_) | LlmError::InvalidResponse(_))) => {
                tracing::warn!(lv = %lv_id, error = %e, "Materialbedarf: Antwort nicht lesbar");
                unreadable += batch.len();
            }
            Err(e) => {
                tracing::warn!(lv = %lv_id, error = %e, "Materialbedarf: LLM nicht erreichbar");
                return Err(
                    "Das Sprachmodell ist nicht erreichbar. Bitte später erneut versuchen."
                        .to_string(),
                );
            }
        }
        done += i32::try_from(batch.len()).unwrap_or(0);
        let _ = db::materials::job_progress(pool, lv_id, done, total).await;
    }
    if unreadable > 0 {
        return Err(format!(
            "Bei {unreadable} Positionen war die Antwort des Sprachmodells nicht lesbar."
        ));
    }
    Ok(())
}

/// Endlosschleife bis `stop`: wartende Angebote auslesen. Währenddessen pausiert der EK-Scan.
pub async fn run(
    pool: db::PgPool,
    llm_url: String,
    activity: ChatActivity,
    work: Arc<Notify>,
    stop: CancellationToken,
) {
    let llm = match LlmClient::new(llm_url, LLM_TIMEOUT) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "LLM-Client nicht erzeugbar, Materialbedarf wird nicht ausgelesen");
            return;
        }
    };
    match db::materials::job_reset_running(&pool).await {
        Ok(n) if n > 0 => {
            tracing::info!(n, "Materialbedarf: unterbrochenes Auslesen neu gestartet")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "Materialbedarf: Zurücksetzen fehlgeschlagen"),
    }
    while !stop.is_cancelled() {
        // Vor der Abfrage anmelden, sonst geht ein Wecken dazwischen verloren.
        let notified = work.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let pause = match db::materials::job_claim(&pool).await {
            Ok(Some(lv_id)) => {
                let _busy = activity.begin();
                let started = std::time::Instant::now();
                let result = tokio::select! {
                    r = process(&pool, &llm, lv_id) => r,
                    () = stop.cancelled() => break,
                };
                if let Err(e) = db::materials::job_finish(
                    &pool,
                    lv_id,
                    result.as_ref().err().map(String::as_str),
                )
                .await
                {
                    tracing::warn!(error = %e, "Materialbedarf: Abschluss nicht gespeichert");
                }
                tracing::info!(lv = %lv_id, ok = result.is_ok(), dauer_s = started.elapsed().as_secs(), "Materialbedarf ausgelesen");
                continue;
            }
            Ok(None) => Duration::from_secs(60),
            Err(e) => {
                tracing::warn!(error = %e, "Materialbedarf: Datenbank nicht erreichbar");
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

    fn pos(oz: &str) -> PosIn {
        PosIn {
            oz: oz.into(),
            text: String::new(),
        }
    }

    fn mat(kat: &str, bez: &str, menge: f64, verlust: f64) -> MatOut {
        MatOut {
            kategorie: kat.into(),
            bezeichnung: bez.into(),
            einheit: "t".into(),
            menge_je_einheit: menge,
            verlust_pct: verlust,
        }
    }

    #[test]
    fn llm_answer_is_checked() {
        let a = Antwort {
            positionen: vec![
                PosOut {
                    oz: "OZ 01.0010".into(),
                    materialien: vec![
                        mat("schuettgut", "Schotter 0/32", 0.4, 5.0),
                        mat("schuettgut", "Schotter 0/32", 0.4, 5.0),
                        mat("erfunden", "Vlies", 1.0, 120.0),
                        mat("schuettgut", "Ohne Menge", 0.0, 0.0),
                        mat("schuettgut", " ", 1.0, 0.0),
                        mat("schuettgut", "NaN", f64::NAN, 0.0),
                    ],
                },
                PosOut {
                    oz: "99.9999".into(),
                    materialien: vec![mat("pflaster", "Fremd", 1.0, 0.0)],
                },
            ],
        };
        let out = plausible(a, &[pos("01.0010"), pos("01.0020")]);
        assert_eq!(out.len(), 1);
        let rows = &out["01.0010"];
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(
            (
                rows[0].bezeichnung.as_str(),
                rows[0].menge_je_einheit.as_str()
            ),
            ("Schotter 0/32", "0.4")
        );
        assert_eq!(
            (rows[1].kategorie.as_str(), rows[1].verlust_pct.as_str()),
            ("sonstiges", "50")
        );
    }

    #[test]
    fn prices_ranked_valid_same_unit_cheapest() {
        let p = |ep: i64, einheit: &str, bis: Option<&str>| SupplierPrice {
            id: Uuid::nil(),
            supplier: crate::suppliers::supplier_ref(Uuid::nil(), "L".into(), String::new()),
            inquiry_id: None,
            inquiry_nr: None,
            bezeichnung: format!("{ep}"),
            einheit: einheit.into(),
            ep: Decimal::from(ep),
            mindestmenge: None,
            gueltig_bis: bis.map(|s| s.parse().unwrap()),
            hinweis: String::new(),
            status: api_types::client::SupplierPriceStatus::Bestaetigt,
            created_at: Utc::now(),
            similarity: 1.0,
        };
        let mut v = vec![
            p(10, "t", Some("2027-01-01")),
            p(30, "t", None),
            p(20, "m3", None),
            p(25, "T", Some("2027-06-30")),
        ];
        rank_prices(&mut v, "t", "2027-03-01".parse().unwrap());
        let order: Vec<_> = v.iter().map(|p| p.bezeichnung.as_str()).collect();
        assert_eq!(order, ["25", "30", "20", "10"]);
    }
}
