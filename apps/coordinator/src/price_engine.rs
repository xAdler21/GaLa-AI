//! Preis-Engine im Coordinator (Rechnung in `crates/pricing`): Einstellungen (Baupreisindex,
//! Stellschrauben), Auswahl der Referenzen je Position, Lernen aus eigenen Angeboten, Backtest.

use std::collections::HashMap;

use api_types::client::{PriceEngineInfo, PriceRef};
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use lv_model::{Decimal, Lv, Position};
use pricing::{Params, PriceIndex, Query};

use crate::api::AuthUser;
use crate::error::ApiErr;
use crate::state::AppState;

/// Baupreisindex als `pricing::PriceIndex` (`{"label", "werte": {"Q1/2024": 118.4}}`).
pub const KEY_INDEX: &str = "price_index";
/// Stellschrauben als `pricing::Params`; gesetzt von `coordinator backtest --tune --save`.
pub const KEY_PARAMS: &str = "price_params";

/// Angezeigte Referenzen je Position: die gewichtigsten und einige ausgeschlossene mit Grund.
const SHOWN_ACTIVE: usize = 6;
const SHOWN_EXCLUDED: usize = 3;
/// Langtexte in der Historie werden gekürzt (wie beim Worker).
const LANGTEXT_MAX: usize = 2000;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/prices/engine", get(info))
}

/// Index und Stellschrauben aus den Einstellungen; Unlesbares gilt als nicht gesetzt.
pub async fn load(pool: &db::PgPool) -> Result<(PriceIndex, Params), db::SqlxError> {
    let index = db::settings::get_or_default::<PriceIndex>(pool, KEY_INDEX).await?;
    let params = db::settings::get_or_default::<Params>(pool, KEY_PARAMS).await?;
    Ok((index, params))
}

async fn info(
    State(state): State<AppState>,
    _user: AuthUser,
) -> Result<Json<PriceEngineInfo>, ApiErr> {
    let (index, params) = load(&state.db).await?;
    Ok(Json(PriceEngineInfo {
        index,
        params,
        stichtag: chrono::Utc::now().date_naive(),
    }))
}

/// Wählt aus den Treffern einer Position die Referenzen für die Antwort, sortiert wie die
/// Engine (gewichtigste zuerst, ausgeschlossene am Ende). Die Oberfläche rechnet den Vorschlag
/// aus genau diesen Referenzen.
pub fn select_refs(
    query: &Query,
    refs: Vec<PriceRef>,
    index: &PriceIndex,
    params: &Params,
) -> Vec<PriceRef> {
    let candidates: Vec<pricing::Candidate> = refs.iter().map(PriceRef::candidate).collect();
    let proposal = pricing::propose(query, &candidates, index, params, &[]);
    let mut by_key: HashMap<String, PriceRef> =
        refs.into_iter().map(|r| (r.key.clone(), r)).collect();
    let (mut active, mut excluded) = (0, 0);
    proposal
        .refs
        .iter()
        .filter(|r| {
            let n = if r.excluded.is_none() {
                active += 1;
                active
            } else {
                excluded += 1;
                excluded
            };
            n <= if r.excluded.is_none() {
                SHOWN_ACTIVE
            } else {
                SHOWN_EXCLUDED
            }
        })
        .filter_map(|r| by_key.remove(&r.key))
        .collect()
}

/// Bepreiste Positionen eines Angebots für die Historie (aus dem LV-JSON der Tabelle `lv`).
pub fn offer_rows(json: &serde_json::Value) -> Vec<db::prices::OfferPrice> {
    let lv: Lv = match serde_json::from_value(json.clone()) {
        Ok(lv) => lv,
        Err(e) => {
            tracing::warn!(error = %e, "LV für die Preis-Historie nicht lesbar");
            return Vec::new();
        }
    };
    lv.positions().filter_map(offer_row).collect()
}

fn offer_row(p: &Position) -> Option<db::prices::OfferPrice> {
    let ep = p.ep.value.filter(|ep| *ep > Decimal::ZERO)?;
    let kurztext = p.kurztext.value.as_deref()?.trim();
    if kurztext.is_empty() {
        return None;
    }
    Some(db::prices::OfferPrice {
        oz: p.oz.value.as_ref()?.to_string(),
        kurztext: kurztext.to_string(),
        langtext: p
            .langtext
            .value
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(LANGTEXT_MAX)
            .collect(),
        menge: p.menge.value.map(|m| m.to_string()),
        // Wie der Worker: Einheitenkürzel, sonst der Rohtext.
        einheit: p
            .einheit
            .value
            .map(|u| u.symbol().to_string())
            .or_else(|| p.einheit.raw.clone()),
        ep: ep.to_string(),
    })
}

/// Gleicht die Historie mit dem Angebot ab (nach Preis- oder Statusänderung). Ein Fehler hier
/// darf das Speichern nicht scheitern lassen; er wird protokolliert und beim nächsten Start
/// nachgeholt, falls die Zeilen fehlen.
pub async fn sync_offer(pool: &db::PgPool, lv_id: uuid::Uuid) {
    if let Err(e) = db::prices::sync_offer(pool, lv_id, offer_rows).await {
        tracing::error!(%lv_id, error = %e, "Preis-Historie des Angebots nicht aktualisiert");
    }
}

/// Holt beim Start Angebote nach, deren Preise in der Historie fehlen.
pub async fn backfill(pool: &db::PgPool) -> Result<(), db::SqlxError> {
    let ids = db::prices::offers_missing(pool).await?;
    let mut rows = 0;
    for id in &ids {
        rows += db::prices::sync_offer(pool, *id, offer_rows).await?;
    }
    if !ids.is_empty() {
        tracing::info!(
            angebote = ids.len(),
            preise = rows,
            "Eigene Angebote in die Preis-Historie übernommen"
        );
    }
    Ok(())
}

/// Ganze Historie als Eingabe für den Backtest.
pub async fn history(pool: &db::PgPool) -> Result<Vec<pricing::HistItem>, db::SqlxError> {
    let rows = db::prices::history(pool).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let quelle = match r.own_status.as_deref() {
                Some(s) => pricing::Quelle::EigenesAngebot {
                    status: serde_json::from_value(serde_json::Value::String(s.to_string()))
                        .ok()?,
                },
                None => pricing::Quelle::aus_phase(r.phase),
            };
            Some(pricing::HistItem {
                key: r.id.to_string(),
                group: r.grp,
                kurztext: r.kurztext,
                langtext: r.langtext,
                einheit: r.einheit,
                menge: r.menge.and_then(|m| m.parse().ok()),
                ep: r.ep.parse().ok()?,
                datum: r.datum,
                quelle,
            })
        })
        .collect())
}

/// Bericht des Backtests als Text.
pub fn report_text(r: &pricing::BacktestReport) -> String {
    let pct = |x: f64| format!("{:.1} %", x * 100.0).replace('.', ",");
    let zeile = |name: &str, k: &pricing::Kennzahlen| {
        format!(
            "{name:<12} {:>7} {:>8} {:>10} {:>12} {:>11}\n",
            k.n,
            k.mit_vorschlag,
            pct(k.abdeckung),
            k.median_ape.map_or_else(|| "–".to_string(), pct),
            pct(k.trefferquote),
        )
    };
    let mut out = format!(
        "{:<12} {:>7} {:>8} {:>10} {:>12} {:>11}\n",
        "Einheit", "Pos.", "Vorschl.", "Abdeckung", "Median-APE", "Treffer±15"
    );
    out.push_str(&zeile("gesamt", &r.gesamt));
    for (einheit, k) in r.je_einheit.iter().take(15) {
        let name = if einheit.is_empty() {
            "(ohne)"
        } else {
            einheit
        };
        out.push_str(&zeile(name, k));
    }
    let p = &r.params;
    out.push_str(&format!(
        "Parameter: a={} b={} c={} d={} e={} τ={} β={} Halbwertszeit={} J.\n",
        p.a, p.b, p.c, p.d, p.e, p.tau, p.beta, p.halbwertszeit_jahre
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn r(key: &str, kurz: &str, einheit: &str, ep: &str) -> PriceRef {
        PriceRef {
            ep: ep.parse().unwrap(),
            einheit: Some(einheit.into()),
            menge: Some(Decimal::from(100)),
            kurztext: kurz.into(),
            lv_name: "Alt".into(),
            phase: 84,
            path: String::new(),
            date: Utc.with_ymd_and_hms(2026, 1, 10, 12, 0, 0).unwrap(),
            similarity: 0.8,
            key: key.into(),
            own_status: None,
        }
    }

    #[test]
    fn auswahl_sortiert_und_begrenzt() {
        let q = Query {
            kurztext: "Betonsteinpflaster 20x10x8 verlegen".into(),
            langtext: String::new(),
            einheit: Some("m2".into()),
            menge: Some(Decimal::from(100)),
            stichtag: "2026-06-01".parse().unwrap(),
        };
        let mut refs: Vec<PriceRef> = (0..10)
            .map(|i| {
                r(
                    &format!("a{i}"),
                    "Betonsteinpflaster 20x10x8 verlegen",
                    "m2",
                    &format!("4{i}.00"),
                )
            })
            .collect();
        refs.push(r(
            "dick",
            "Betonsteinpflaster 20x10x10 verlegen",
            "m2",
            "60",
        ));
        refs.push(r("std", "Pflasterarbeiten", "h", "58"));
        let out = select_refs(&q, refs, &PriceIndex::default(), &Params::default());
        assert_eq!(out.len(), SHOWN_ACTIVE + 2);
        let keys: Vec<&str> = out.iter().map(|r| r.key.as_str()).collect();
        assert!(keys[..SHOWN_ACTIVE].iter().all(|k| k.starts_with('a')));
        assert!(keys.contains(&"dick") && keys.contains(&"std"));
    }

    #[test]
    fn angebotszeilen_nur_mit_preis_und_text() {
        use lv_model::{Field, LvSource, Node, Oz, Unit};
        let mut p = Position::new(Oz::parse("01.0010").unwrap(), "Rasen mähen");
        p.ep = Field::certain(Decimal::new(125, 2));
        p.einheit = Field::certain(Unit::M2);
        p.menge = Field::certain(Decimal::from(300));
        let leer = Position::new(Oz::parse("01.0020").unwrap(), "Ohne Preis");
        let mut null = Position::new(Oz::parse("01.0030").unwrap(), "Null");
        null.ep = Field::certain(Decimal::ZERO);
        let lv = Lv {
            name: "Test".into(),
            source: LvSource::Gaeb {
                format: "X83".into(),
            },
            currency: "EUR".into(),
            oz_mask: None,
            nodes: [p, leer, null]
                .into_iter()
                .map(|p| Node::Position(Box::new(p)))
                .collect(),
        };
        let rows = offer_rows(&serde_json::to_value(&lv).unwrap());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].oz, "01.0010");
        assert_eq!(rows[0].einheit.as_deref(), Some("m2"));
        assert_eq!(rows[0].ep, "1.25");
        assert_eq!(rows[0].menge.as_deref(), Some("300"));
        assert!(offer_rows(&serde_json::json!({"kaputt": true})).is_empty());
    }
}
