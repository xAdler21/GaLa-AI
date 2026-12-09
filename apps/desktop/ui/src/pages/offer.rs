//! Angebotsbearbeitung: LV als Tabelle, Einheitspreise eingeben (speichert sofort, eine Anfrage
//! nach der anderen), Preisvorschläge aus früheren Preisen (Preis-Engine, lokal gerechnet) und
//! Einkaufspreise übernehmen, Angebotsdaten, Summen, Abgabe exportieren, drucken, duplizieren,
//! löschen. Der Reiter „Material und Einkauf“ steht in `material.rs`.

use std::collections::HashMap;

use api_types::client::{
    ExportFormat, LvDetail, LvMetaUpdate, LvStatus, LvSummary, PriceEngineInfo, PriceEntry,
    PriceRef, PriceSuggestion, Project, ReminderInput, offer_totals,
};
use chrono::NaiveDate;
use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use lv_model::{Decimal, Lv, Node, Oz, PositionsArt};
use pricing::{Confidence, Proposal};
use uuid::Uuid;
use wasm_bindgen::JsCast;

use crate::api;
use crate::components::{
    DateField, DecimalField, DueBadge, EmptyState, Ic, Icon, KeyValues, LoadError, LvStatusBadge,
    Modal, SearchBox, SelectField, Skeleton, Tabs, TextArea, TextField,
};
use crate::fmt;
use crate::pages::material::{MaterialTab, PosInfo};
use crate::pages::offers::DuplicateDialog;
use crate::pages::reminders::ReminderDialog;
use crate::state::{Ctx, Route, storage_get, storage_set};
use crate::tauri::{self, SavedExport};

// --- Zeilen ----------------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
enum SaveState {
    Idle,
    Pending,
    Error(String),
}

#[derive(Clone)]
struct PosRow {
    oz: Oz,
    kurztext: String,
    langtext: String,
    /// Kleingeschrieben: OZ, Kurz- und Langtext für die Suche.
    hay: String,
    menge: Option<Decimal>,
    einheit: String,
    art: PositionsArt,
    /// Text im Eingabefeld.
    ep_text: RwSignal<String>,
    /// Zuletzt gespeicherter EP (zum Erkennen echter Änderungen).
    saved: RwSignal<Option<Decimal>>,
    gp: RwSignal<Option<Decimal>>,
    state: RwSignal<SaveState>,
    open: RwSignal<bool>,
    /// Anfrage an die Preis-Engine (Stichtag kommt beim Rechnen dazu); `None` ohne Kurztext.
    query: Option<pricing::Query>,
    /// Vom Nutzer abgewählte Referenzen (`PriceRef::key`).
    abgewaehlt: RwSignal<Vec<String>>,
}

#[derive(Clone)]
enum Row {
    Title {
        depth: usize,
        oz: String,
        label: String,
    },
    Pos(PosRow),
}

fn rows_of(lv: &Lv) -> Vec<Row> {
    fn walk(nodes: &[Node], depth: usize, out: &mut Vec<Row>) {
        for n in nodes {
            match n {
                Node::Titel(t) => {
                    out.push(Row::Title {
                        depth,
                        oz: t
                            .oz
                            .value
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_default(),
                        label: t.bezeichnung.value.clone().unwrap_or_default(),
                    });
                    walk(&t.children, depth + 1, out);
                }
                Node::Position(p) => {
                    let Some(oz) = p.oz.value.clone() else {
                        continue;
                    };
                    let ep = p.ep.value;
                    let kurztext = p.kurztext.value.clone().unwrap_or_default();
                    let langtext = p.langtext.value.clone().unwrap_or_default();
                    out.push(Row::Pos(PosRow {
                        hay: format!("{oz} {kurztext} {langtext}").to_lowercase(),
                        oz,
                        kurztext,
                        langtext,
                        menge: p.menge.value,
                        einheit: p
                            .einheit
                            .value
                            .map(|u| u.symbol().to_owned())
                            .or_else(|| p.einheit.raw.clone())
                            .unwrap_or_default(),
                        art: p.art,
                        ep_text: RwSignal::new(ep.map(fmt::ep).unwrap_or_default()),
                        saved: RwSignal::new(ep),
                        gp: RwSignal::new(p.gp.value.or_else(|| p.computed_gp())),
                        state: RwSignal::new(SaveState::Idle),
                        open: RwSignal::new(false),
                        query: pricing::Query::from_position(p, NaiveDate::MIN),
                        abgewaehlt: RwSignal::new(Vec::new()),
                    }));
                }
                Node::Vorbemerkung(_) => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&lv.nodes, 0, &mut out);
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Lv,
    Open,
    Gp,
    Text,
}

impl Sort {
    const ALL: [(Sort, &'static str); 4] = [
        (Sort::Lv, "LV-Reihenfolge"),
        (Sort::Open, "Ohne Preis zuerst"),
        (Sort::Gp, "Größter Gesamtpreis zuerst"),
        (Sort::Text, "Kurztext A–Z"),
    ];
}

/// Reihenfolge der Zeilen; außer in LV-Reihenfolge flach ohne Titel. Sortiert wird nach dem
/// Stand beim Umschalten, damit Zeilen beim Tippen nicht wegspringen.
fn ordered(rows: &[Row], sort: Sort) -> Vec<Row> {
    if sort == Sort::Lv {
        return rows.to_vec();
    }
    let mut ps: Vec<PosRow> = rows
        .iter()
        .filter_map(|r| match r {
            Row::Pos(p) => Some(p.clone()),
            Row::Title { .. } => None,
        })
        .collect();
    match sort {
        Sort::Gp => ps.sort_by_key(|p| std::cmp::Reverse(p.gp.get_untracked())),
        Sort::Text => ps.sort_by_cached_key(|p| p.kurztext.to_lowercase()),
        Sort::Open => ps.sort_by_key(|p| p.saved.get_untracked().is_some()),
        Sort::Lv => {}
    }
    ps.into_iter().map(Row::Pos).collect()
}

/// Alle Suchwörter kommen in OZ, Kurz- oder Langtext vor.
fn matches_query(hay: &str, q: &str) -> bool {
    q.to_lowercase().split_whitespace().all(|w| hay.contains(w))
}

fn art_label(art: PositionsArt) -> Option<&'static str> {
    match art {
        PositionsArt::Bedarf => Some("Bedarf"),
        PositionsArt::Alternativ => Some("Wahl"),
        PositionsArt::Stundenlohn => Some("Stundenlohn"),
        PositionsArt::Zulage => Some("Zulage"),
        PositionsArt::Normal => None,
    }
}

fn phase_label(phase: u8) -> &'static str {
    match phase {
        84 => "Angebot",
        85 => "Nebenangebot",
        86 => "Auftrag",
        _ => "Abgabe",
    }
}

/// EK mit Aufschlag in Prozent, kaufmännisch auf Cent.
fn with_markup(ek: Decimal, pct: Decimal) -> Decimal {
    fmt::round(ek * (Decimal::ONE_HUNDRED + pct) / Decimal::ONE_HUNDRED, 2)
}

/// Vorschlag der Preis-Engine aus den Referenzen des Servers, ohne die abgewählten. Gleiche
/// Rechnung wie auf dem Server (`pricing::propose`), nur mit den angezeigten Referenzen.
fn propose_for(
    p: &PosRow,
    s: &PriceSuggestion,
    e: &PriceEngineInfo,
    abgewaehlt: &[String],
) -> Option<Proposal> {
    if s.refs.is_empty() {
        return None;
    }
    let mut q = p.query.clone()?;
    q.stichtag = e.stichtag;
    let kandidaten: Vec<_> = s.refs.iter().map(PriceRef::candidate).collect();
    Some(pricing::propose(
        &q,
        &kandidaten,
        &e.index,
        &e.params,
        abgewaehlt,
    ))
}

fn is_low(c: Confidence) -> bool {
    matches!(c, Confidence::Niedrig | Confidence::Keine)
}

/// Positionen ohne Preis mit Vorschlag: (Zeile, EP, niedrige Konfidenz).
fn proposals_for_open(
    rows: &[Row],
    sugg: &HashMap<Oz, PriceSuggestion>,
    e: &PriceEngineInfo,
) -> Vec<(PosRow, Decimal, bool)> {
    rows.iter()
        .filter_map(|r| match r {
            Row::Pos(p) if p.saved.get_untracked().is_none() => {
                let ab = p.abgewaehlt.get_untracked();
                let pr = propose_for(p, sugg.get(&p.oz)?, e, &ab)?;
                Some((p.clone(), pr.ep?, is_low(pr.confidence)))
            }
            _ => None,
        })
        .collect()
}

fn conf_label(c: Confidence) -> &'static str {
    match c {
        Confidence::Hoch => "hoch",
        Confidence::Mittel => "mittel",
        Confidence::Niedrig => "niedrig",
        Confidence::Keine => "keine",
    }
}

/// Deutsche Zahl mit `stellen` Nachkommastellen.
fn de(x: f64, stellen: usize) -> String {
    format!("{x:.stellen$}").replace('.', ",")
}

/// Abgabetermin aus dem Datumsfeld: Mittag UTC, damit das Datum in jeder europäischen
/// Ortszeit gleich bleibt.
fn due_from_date(d: Option<NaiveDate>) -> Option<chrono::DateTime<chrono::Utc>> {
    d.and_then(|d| d.and_hms_opt(12, 0, 0)).map(|t| t.and_utc())
}

/// Springt zum nächsten (oder vorigen) sichtbaren EP-Feld, in Bildschirm-Reihenfolge.
fn focus_step(cur: &web_sys::HtmlInputElement, forward: bool) {
    let Some(list) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.query_selector_all("input.offer-ep").ok())
    else {
        return;
    };
    let inputs: Vec<web_sys::HtmlInputElement> = (0..list.length())
        .filter_map(|i| list.item(i)?.dyn_into().ok())
        .filter(|e: &web_sys::HtmlInputElement| e.offset_parent().is_some())
        .collect();
    let Some(pos) = inputs.iter().position(|e| e == cur) else {
        return;
    };
    let next = if forward {
        inputs.get(pos + 1)
    } else {
        pos.checked_sub(1).and_then(|i| inputs.get(i))
    };
    if let Some(el) = next {
        let _ = el.focus();
        el.select();
    }
}

#[derive(Clone, PartialEq)]
enum Phase {
    Loading,
    Ready,
    NotFound,
    Failed(String),
}

#[derive(Clone, PartialEq)]
enum ExportState {
    Idle,
    Running(ExportFormat),
    Done(SavedExport),
    Failed(String),
}

fn export_label(f: ExportFormat) -> &'static str {
    match f {
        ExportFormat::X84 => "Abgabe X84",
        ExportFormat::D84 => "Abgabe D84",
        ExportFormat::Xlsx => "Excel",
    }
}

// --- Seite -----------------------------------------------------------------------------------

#[component]
pub fn OfferPage(id: Uuid) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let id_s = StoredValue::new(id.to_string());
    let phase = RwSignal::new(Phase::Loading);
    let summary = RwSignal::new(None::<LvSummary>);
    let rows = RwSignal::new(Vec::<Row>::new());
    let exports = RwSignal::new(Vec::<ExportFormat>::new());
    let warnings = RwSignal::new(Vec::<String>::new());
    let save_error = RwSignal::new(None::<String>);
    let only_open = RwSignal::new(false);
    let query = RwSignal::new(String::new());
    let sort = RwSignal::new(Sort::Lv);
    let export_state = RwSignal::new(ExportState::Idle);
    let vat = RwSignal::new(Decimal::from(19));
    let markup = RwSignal::new(
        storage_get("offer.ek_markup")
            .and_then(|s| fmt::parse_decimal(&s))
            .unwrap_or(Decimal::ZERO),
    );
    // Frühere Preise je OZ; kommen nach dem LV, die Tabelle wartet nicht darauf.
    let suggestions = RwSignal::new(HashMap::<Oz, PriceSuggestion>::new());
    // Baupreisindex und Stellschrauben; bis zur Antwort (oder ohne) Standardwerte.
    let engine = RwSignal::new(PriceEngineInfo {
        index: Default::default(),
        params: Default::default(),
        stichtag: fmt::today(),
    });
    // Warteschlange: immer nur eine Speicher-Anfrage unterwegs, sonst kollidieren die Revisionen.
    let queue = StoredValue::new(Vec::<PriceEntry>::new());
    let in_flight = RwSignal::new(false);
    let meta_open = RwSignal::new(false);
    let dup_open = RwSignal::new(false);
    let reminder_open = RwSignal::new(false);
    let generation = StoredValue::new(0u64);
    let tab = RwSignal::new("lv");

    let load = move || {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        let id = id_s.get_value();
        spawn_local(async move {
            let r = tauri::lv_get(&id).await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
            match r {
                Ok(d) => {
                    ctx.crumb.try_set(Some(d.summary.name.clone()));
                    rows.try_set(rows_of(&d.lv));
                    exports.try_set(d.exports);
                    warnings.try_set(d.warnings);
                    summary.try_set(Some(d.summary));
                    save_error.try_set(None);
                    phase.try_set(Phase::Ready);
                    // Vorschläge sind ein Zusatz: Fehler hier still übergehen.
                    if let Ok(list) = tauri::lv_suggestions(&id).await {
                        suggestions.try_set(list.into_iter().map(|s| (s.oz.clone(), s)).collect());
                    }
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    phase.try_set(if e.code == "not_found" {
                        Phase::NotFound
                    } else {
                        Phase::Failed(e.message)
                    });
                }
            }
        });
    };
    load();
    spawn_local(async move {
        if let Ok(c) = api::company().await {
            vat.try_set(c.vat_pct);
        }
    });
    spawn_local(async move {
        if let Ok(e) = api::get::<PriceEngineInfo>("/prices/engine").await {
            engine.try_set(e);
        }
    });

    // Laufende Speicherung: vor dem Verlassen warnen.
    Effect::new(move |_| ctx.dirty.set(in_flight.get()));

    let apply = move |d: &LvDetail| {
        let by_oz: HashMap<&Oz, _> =
            d.lv.positions()
                .filter_map(|p| Some((p.oz.value.as_ref()?, p)))
                .collect();
        rows.with_untracked(|rs| {
            for r in rs {
                if let Row::Pos(p) = r
                    && let Some(src) = by_oz.get(&p.oz)
                {
                    p.gp.try_set(src.gp.value.or_else(|| src.computed_gp()));
                    p.saved.try_set(src.ep.value);
                }
            }
        });
        summary.try_set(Some(d.summary.clone()));
    };

    #[allow(clippy::too_many_arguments)]
    fn flush(
        ctx: Ctx,
        id: StoredValue<String>,
        queue: StoredValue<Vec<PriceEntry>>,
        in_flight: RwSignal<bool>,
        summary: RwSignal<Option<LvSummary>>,
        rows: RwSignal<Vec<Row>>,
        save_error: RwSignal<Option<String>>,
        apply: impl Fn(&LvDetail) + Copy + 'static,
    ) {
        if in_flight.try_get_untracked() != Some(false) {
            return;
        }
        let Some(batch) = queue.try_update_value(std::mem::take) else {
            return;
        };
        if batch.is_empty() {
            return;
        }
        let Some(revision) = summary.with_untracked(|s| s.as_ref().map(|s| s.revision)) else {
            return;
        };
        let Some(id_val) = id.try_get_value() else {
            return;
        };
        in_flight.set(true);
        spawn_local(async move {
            let result = tauri::lv_set_prices(&id_val, revision, &batch).await;
            let set_state = |state: SaveState| {
                rows.try_with_untracked(|rs| {
                    for r in rs {
                        if let Row::Pos(p) = r
                            && batch.iter().any(|b| b.oz == p.oz)
                        {
                            p.state.try_set(state.clone());
                        }
                    }
                });
            };
            match result {
                Ok(d) => {
                    apply(&d);
                    set_state(SaveState::Idle);
                    save_error.try_set(None);
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    let msg = if e.code == "conflict" {
                        "Jemand anderes hat das Angebot inzwischen gespeichert. Bitte neu laden; die letzte Eingabe ist nicht gespeichert.".to_owned()
                    } else {
                        format!("Nicht gespeichert: {}", e.message)
                    };
                    set_state(SaveState::Error(msg.clone()));
                    save_error.try_set(Some(msg));
                    // Bei Fehlern nicht endlos weiterschicken.
                    queue.try_update_value(Vec::clear);
                }
            }
            // `try_set` liefert den Wert zurück, wenn die Seite schon geschlossen ist.
            if in_flight.try_set(false).is_none() {
                flush(ctx, id, queue, in_flight, summary, rows, save_error, apply);
            }
        });
    }

    let enqueue = move |p: &PosRow| {
        let Ok(ep) = fmt::parse_ep(&p.ep_text.get_untracked()) else {
            p.state
                .set(SaveState::Error("Keine gültige Zahl (z. B. 12,50)".into()));
            return;
        };
        if ep == p.saved.get_untracked() {
            p.ep_text.set(ep.map(fmt::ep).unwrap_or_default());
            if matches!(p.state.get_untracked(), SaveState::Error(_)) {
                p.state.set(SaveState::Idle);
            }
            return;
        }
        // Sofort anzeigen; der Server rechnet GP verbindlich nach.
        p.gp.set(ep.map(|ep| p.menge.map_or(ep, |m| fmt::round(m * ep, 2))));
        p.ep_text.set(ep.map(fmt::ep).unwrap_or_default());
        p.state.set(SaveState::Pending);
        queue.update_value(|q| {
            q.retain(|e| e.oz != p.oz);
            q.push(PriceEntry {
                oz: p.oz.clone(),
                ep,
            });
        });
        flush(
            ctx, id_s, queue, in_flight, summary, rows, save_error, apply,
        );
    };

    let take_price = move |p: &PosRow, ep: Decimal| {
        p.ep_text.set(fmt::ep(ep));
        enqueue(p);
    };

    // EP aus der Aufgliederung (Reiter Material) in die Position übernehmen.
    let take_ep = move |(oz, ep): (String, Decimal)| {
        let row = rows.with_untracked(|rs| {
            rs.iter().find_map(|r| match r {
                Row::Pos(p) if p.oz.to_string() == oz => Some(p.clone()),
                _ => None,
            })
        });
        if let Some(p) = row {
            take_price(&p, ep);
            ctx.ok(format!("EP {} € in Position {oz} übernommen", fmt::ep(ep)));
        }
    };
    let positions = Memo::new(move |_| {
        rows.with(|rs| {
            rs.iter()
                .filter_map(|r| match r {
                    Row::Pos(p) => Some(PosInfo {
                        oz: p.oz.to_string(),
                        kurztext: p.kurztext.clone(),
                        menge: p.menge,
                        einheit: p.einheit.clone(),
                    }),
                    Row::Title { .. } => None,
                })
                .collect::<Vec<_>>()
        })
    });

    let take_all = move || {
        let list = rows.with_untracked(|rs| {
            suggestions.with_untracked(|s| engine.with_untracked(|e| proposals_for_open(rs, s, e)))
        });
        if list.is_empty() {
            ctx.info(
                "Für die Positionen ohne Preis gibt es keinen Vorschlag aus früheren Preisen.",
            );
            return;
        }
        let n = list.len();
        let low = list.iter().filter(|x| x.2).count();
        let low_text = if low > 0 {
            format!(
                " Bei {low} davon ist die Konfidenz niedrig (wenige oder unähnliche frühere Preise)."
            )
        } else {
            String::new()
        };
        ctx.confirm(
            "Vorschläge übernehmen",
            format!(
                "Für {n} Positionen ohne Preis wird der Vorschlag aus früheren Preisen eingetragen.{low_text} Bitte die Werte danach prüfen."
            ),
            format!("{n} Preise übernehmen"),
            false,
            move || {
                for (p, ep, _) in &list {
                    take_price(p, *ep);
                }
            },
        );
    };

    let run_export = move |format: ExportFormat| {
        export_state.set(ExportState::Running(format));
        let id = id_s.get_value();
        spawn_local(async move {
            let s = match tauri::lv_export(&id, format.as_str()).await {
                Ok(saved) => ExportState::Done(saved),
                Err(e) => {
                    ctx.handle_error(&e);
                    ExportState::Failed(e.message)
                }
            };
            export_state.try_set(s);
        });
    };

    let delete = move || {
        let Some(s) = summary.get_untracked() else {
            return;
        };
        ctx.confirm(
            "Angebot löschen",
            format!(
                "„{}“ wird mit allen Preisen endgültig gelöscht. Das lässt sich nicht rückgängig machen.",
                s.name
            ),
            "Endgültig löschen",
            true,
            move || {
                let id = id_s.get_value();
                spawn_local(async move {
                    match tauri::lv_delete(&id).await {
                        Ok(()) => {
                            ctx.ok("Angebot gelöscht");
                            ctx.dirty.set(false);
                            ctx.go(Route::Offers);
                        }
                        Err(e) => ctx.error(&e),
                    }
                });
            },
        );
    };

    // Strg+S: offenes EP-Feld übernehmen (die Preise speichern sofort).
    let keys = window_event_listener(ev::keydown, move |e| {
        if (e.ctrl_key() || e.meta_key()) && e.key().eq_ignore_ascii_case("s") {
            e.prevent_default();
            if let Some(el) = document()
                .active_element()
                .and_then(|a| a.dyn_into::<web_sys::HtmlInputElement>().ok())
                .filter(|el| el.class_list().contains("offer-ep"))
            {
                let _ = el.blur();
            }
        }
    });
    on_cleanup(move || keys.remove());

    let render_row = move |row: Row| {
        match row {
        Row::Title { depth, oz, label } => view! {
            <tr class=format!("offer-title d{}", depth.min(3))
                style:display=move || if query.with(|q| !q.trim().is_empty()) || only_open.get() { "none" } else { "" }>
                <td class="mono">{oz}</td><td colspan="6">{label}</td>
            </tr>
        }
        .into_any(),
        Row::Pos(p) => pos_row(p, query, only_open, suggestions, engine, markup, enqueue, take_price).into_any(),
    }
    };

    let header = move || {
        summary.get().map(|s| {
            let sub = [
                s.offer_nr.clone(),
                Some(format!("{} · {}", s.format, s.file_name)),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            view! {
                <div class="page-header">
                    <div class="page-title">
                        <h1>{s.name.clone()}" "<LvStatusBadge status=s.status/></h1>
                        <p class="muted">{sub}</p>
                    </div>
                    <div class="page-actions">
                        {move || in_flight.get().then(|| view! { <span class="muted small"><span class="spinner sm"></span>" speichert …"</span> })}
                        <button class="btn secondary" on:click=move |_| meta_open.set(true)>
                            <Icon icon=Ic::Edit size=16/>"Angebotsdaten"
                        </button>
                        <button class="btn secondary" title="Angebotsschreiben ansehen und drucken"
                            on:click=move |_| ctx.go(Route::OfferPrint(id))>
                            <Icon icon=Ic::Printer size=16/>"Drucken"
                        </button>
                        {move || exports.get().into_iter().map(|f| view! {
                            <button class="btn" class:secondary=f == ExportFormat::Xlsx
                                title="Datei erzeugen und im Download-Ordner speichern"
                                disabled=move || in_flight.get() || matches!(export_state.get(), ExportState::Running(_))
                                on:click=move |_| run_export(f)>
                                <Icon icon=Ic::Download size=16/>{export_label(f)}
                            </button>
                        }).collect_view()}
                        <button class="icon-btn" title="Duplizieren" aria-label="Duplizieren" on:click=move |_| dup_open.set(true)>
                            <Icon icon=Ic::Copy/>
                        </button>
                        <button class="icon-btn" title="Wiedervorlage anlegen" aria-label="Wiedervorlage anlegen" on:click=move |_| reminder_open.set(true)>
                            <Icon icon=Ic::Bell/>
                        </button>
                        <button class="icon-btn offer-del" title="Löschen" aria-label="Löschen" on:click=move |_| delete()>
                            <Icon icon=Ic::Trash/>
                        </button>
                    </div>
                </div>
            }
        })
    };

    let info = move || {
        summary.get().map(|s| {
            let t = offer_totals(s.total, s.discount_pct, vat.get());
            let pct = (s.priced * 100).checked_div(s.positions).unwrap_or(0);
            let project = s.project.clone().map(|p| {
                let pid = p.id;
                view! {
                    <button class="link" title="Projekt öffnen" on:click=move |_| ctx.go(Route::Project(pid))>
                        {format!("{} {}", p.nr, p.name)}
                    </button>
                    {p.customer_name.map(|c| view! { <div class="muted small">{c}</div> })}
                }
            });
            let due = (s.status == LvStatus::Entwurf)
                .then_some(s.due_at)
                .flatten()
                .map(|d| view! { <DueBadge due=fmt::local(d).date()/> });
            let mut kv = vec![("Abgabe am", s.submitted_at.map(|d| fmt::date(fmt::local(d).date())).unwrap_or_default())];
            if s.discount_pct > Decimal::ZERO {
                kv.push(("Nachlass", fmt::pct(s.discount_pct)));
            }
            kv.push(("Angelegt", format!("{}{}", fmt::datetime(s.created_at), s.created_by.as_ref().map(|u| format!(" von {u}")).unwrap_or_default())));
            kv.push(("Geändert", fmt::datetime(s.updated_at)));
            view! {
                <div class="offer-info">
                    <div class="card offer-meta">
                        <div class="card-body">
                            <div class="offer-meta-row">
                                <div>
                                    <div class="eyebrow">"Projekt"</div>
                                    {project.map(IntoAny::into_any).unwrap_or_else(|| view! {
                                        <button class="link" on:click=move |_| meta_open.set(true)>"Projekt zuordnen …"</button>
                                    }.into_any())}
                                </div>
                                {due.map(|d| view! { <div><div class="eyebrow">"Abgabetermin"</div>{d}</div> })}
                            </div>
                            <KeyValues items=kv/>
                            {(!s.notes.trim().is_empty()).then(|| view! { <div class="notes">{s.notes.clone()}</div> })}
                        </div>
                    </div>
                    <div class="card offer-totals">
                        <div class="card-body">
                            <dl class="offer-sum">
                                <dt>"Netto"</dt><dd>{fmt::money(t.net)}</dd>
                                {(t.discount > Decimal::ZERO).then(|| view! {
                                    <dt>{format!("Nachlass {}", fmt::pct(s.discount_pct))}</dt><dd>{format!("− {}", fmt::money(t.discount))}</dd>
                                    <dt>"Netto nach Nachlass"</dt><dd>{fmt::money(t.net_after_discount)}</dd>
                                })}
                                <dt>{format!("USt {}", fmt::pct(vat.get()))}</dt><dd>{fmt::money(t.vat)}</dd>
                                <dt class="strong">"Brutto"</dt><dd class="strong offer-gross">{fmt::money(t.gross)}</dd>
                            </dl>
                            <div class="meter" class:warn=pct < 100 title=format!("{} von {} Positionen bepreist", s.priced, s.positions)>
                                <div style=format!("width:{pct}%")></div>
                            </div>
                            <div class="tiny muted">{format!("{} von {} Positionen bepreist", s.priced, s.positions)}</div>
                        </div>
                    </div>
                </div>
            }
        })
    };

    let export_msg = move || {
        match export_state.get() {
        ExportState::Idle => None,
        ExportState::Running(f) => Some(view! {
            <div class="callout"><span class="spinner sm"></span>{format!(" {} wird erzeugt …", export_label(f))}</div>
        }.into_any()),
        ExportState::Failed(m) => Some(view! {
            <div class="callout danger"><Icon icon=Ic::Alert size=16/>{m}
                <button class="btn ghost sm" on:click=move |_| export_state.set(ExportState::Idle)>"Ausblenden"</button>
            </div>
        }.into_any()),
        ExportState::Done(saved) => {
            let path = saved.path.clone();
            let missing = saved.missing_prices.len();
            let list = saved.missing_prices.iter().take(12).cloned().collect::<Vec<_>>().join(", ");
            Some(view! {
                <div class="callout ok">
                    <Icon icon=Ic::Check size=16/>
                    <span>"Gespeichert: "<strong>{saved.path.clone()}</strong></span>
                    <button class="btn secondary sm" on:click=move |_| {
                        let path = path.clone();
                        spawn_local(async move {
                            if let Err(e) = tauri::show_in_folder(&path).await { ctx.error(&e); }
                        });
                    }>"Im Ordner zeigen"</button>
                    <button class="btn ghost sm" on:click=move |_| export_state.set(ExportState::Idle)>"Ausblenden"</button>
                    {(missing > 0).then(|| view! {
                        <div class="warn-text small offer-missing">
                            {format!("{missing} Positionen ohne Preis: {list}{}", if missing > 12 { " …" } else { "" })}
                        </div>
                    })}
                </div>
            }.into_any())
        }
    }
    };

    let open_count = move || {
        summary.with(|s| {
            s.as_ref()
                .map(|s| s.positions.saturating_sub(s.priced))
                .unwrap_or(0)
        })
    };

    let table = move || {
        view! {
            <div class="toolbar offer-toolbar">
                <SearchBox value=query placeholder="Suchen: OZ oder Text …"/>
                <select class="offer-sort" aria-label="Sortierung" title="Sortierung"
                    on:change=move |e| {
                        let i: usize = event_target_value(&e).parse().unwrap_or(0);
                        sort.set(Sort::ALL.get(i).map_or(Sort::Lv, |s| s.0));
                    }>
                    {Sort::ALL.iter().enumerate().map(|(i, (s, label))| {
                        let s = *s;
                        view! { <option value=i.to_string() selected=move || sort.get() == s>{*label}</option> }
                    }).collect_view()}
                </select>
                <label class="check">
                    <input type="checkbox" prop:checked=move || only_open.get()
                        on:change=move |e| only_open.set(event_target_checked(&e))/>
                    <span>{move || format!("nur ohne Preis ({})", open_count())}</span>
                </label>
                <span class="grow"></span>
                <button class="btn secondary sm" title="Für alle Positionen ohne Preis den Vorschlag aus früheren Preisen eintragen"
                    disabled=move || suggestions.with(HashMap::is_empty) || open_count() == 0
                    on:click=move |_| take_all()>
                    <Icon icon=Ic::Sparkles size=14/>"Vorschläge übernehmen"
                </button>
            </div>
            <div class="table-wrap offer-wrap">
                <table class="data offer-lv">
                    <thead><tr>
                        <th>"OZ"</th><th>"Leistung"</th><th class="num">"Menge"</th><th>"Einh."</th>
                        <th class="num" title="Einheitspreis. Enter oder ↓ springt zur nächsten Position, ↑ zur vorigen.">"EP €"</th>
                        <th class="num" title="Vorschlag aus früheren Preisen (fortgeschrieben, gewichteter Median); Klick übernimmt ihn, Aufklappen der Position zeigt die Herleitung">"Vorschlag"</th>
                        <th class="num">"GP €"</th>
                    </tr></thead>
                    <tbody>
                        {move || {
                            let s = sort.get();
                            rows.with(|rs| ordered(rs, s)).into_iter().map(render_row).collect_view()
                        }}
                    </tbody>
                </table>
            </div>
        }
    };
    // Auf Seitenebene angelegt: Wird der Dialog während des Speicherns geschlossen, kommt die
    // neue Fassung (Angebotsnummer, Revision) trotzdem an.
    let meta_saved = Callback::new(move |n: LvSummary| {
        ctx.crumb.set(Some(n.name.clone()));
        summary.set(Some(n));
        meta_open.set(false);
    });

    view! {
        <div class="page offer">
            {move || match phase.get() {
                Phase::Loading => view! {
                    <div class="page-header"><div class="page-title"><h1>"Angebot"</h1></div></div>
                    <div class="table-wrap"><Skeleton rows=10/></div>
                }.into_any(),
                Phase::NotFound => view! {
                    <div class="card">
                        <EmptyState icon=Ic::File title="Angebot nicht gefunden" text="Es wurde vielleicht gerade gelöscht.">
                            <button class="btn" on:click=move |_| ctx.go(Route::Offers)>"Zu den Angeboten"</button>
                        </EmptyState>
                    </div>
                }.into_any(),
                Phase::Failed(m) => view! {
                    <LoadError message=m on_retry=Callback::new(move |_| { phase.set(Phase::Loading); load(); })/>
                }.into_any(),
                Phase::Ready => view! {
                    {header}
                    {move || save_error.get().map(|m| view! {
                        <div class="callout danger"><Icon icon=Ic::Alert size=16/>{m}
                            <button class="btn secondary sm" on:click=move |_| load()>"Neu laden"</button>
                        </div>
                    })}
                    {export_msg}
                    {move || (!warnings.with(Vec::is_empty)).then(|| view! {
                        <details class="callout warn offer-warnings">
                            <summary>{format!("Hinweise zum Import ({})", warnings.with(Vec::len))}</summary>
                            <ul>{warnings.get().into_iter().map(|w| view! { <li>{w}</li> }).collect_view()}</ul>
                        </details>
                    })}
                    {info}
                    <Tabs active=tab tabs=vec![("lv", "Leistungsverzeichnis"), ("material", "Material und Einkauf")]/>
                    {move || if tab.get() == "material" {
                        view! { <MaterialTab lv=id positions on_take_ep=Callback::new(take_ep)/> }.into_any()
                    } else {
                        table().into_any()
                    }}
                }.into_any(),
            }}
            {move || (meta_open.get()).then(|| summary.get_untracked().map(|s| view! {
                <MetaDialog s on_close=Callback::new(move |_| meta_open.set(false))
                    on_saved=meta_saved/>
            }))}
            {move || dup_open.get().then(|| summary.get_untracked().map(|s| view! {
                <DuplicateDialog src=s on_close=Callback::new(move |_| dup_open.set(false))/>
            }))}
            {move || reminder_open.get().then(|| {
                let project = summary.with_untracked(|s| s.as_ref().and_then(|s| s.project.as_ref().map(|p| p.id)));
                let preset = ReminderInput {
                    title: summary.with_untracked(|s| s.as_ref().map(|s| format!("Nachfassen: {}", s.name)).unwrap_or_default()),
                    due_date: fmt::today() + chrono::Duration::days(7),
                    project_id: project,
                    lv_id: Some(id),
                    ..Default::default()
                };
                view! {
                    <ReminderDialog edit=None preset
                        on_close=Callback::new(move |_| reminder_open.set(false))
                        on_saved=Callback::new(move |_| {
                            reminder_open.set(false);
                            ctx.ok("Wiedervorlage angelegt");
                            ctx.bump();
                        })/>
                }
            })}
        </div>
    }
}

#[allow(clippy::too_many_arguments)]
fn pos_row(
    p: PosRow,
    query: RwSignal<String>,
    only_open: RwSignal<bool>,
    suggestions: RwSignal<HashMap<Oz, PriceSuggestion>>,
    engine: RwSignal<PriceEngineInfo>,
    markup: RwSignal<Decimal>,
    enqueue: impl Fn(&PosRow) + Copy + Send + Sync + 'static,
    take_price: impl Fn(&PosRow, Decimal) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let counts = p.art.counts_towards_total();
    let open = p.open;
    let hidden = {
        let p = p.clone();
        move || {
            (only_open.get() && p.saved.get().is_some())
                || query.with(|q| !q.trim().is_empty() && !matches_query(&p.hay, q))
        }
    };
    let oz = p.oz.clone();
    let sugg = move || suggestions.with(|m| m.get(&oz).cloned());
    let proposal = {
        let p = p.clone();
        Memo::new(move |_| {
            let ab = p.abgewaehlt.get();
            suggestions.with(|m| engine.with(|e| propose_for(&p, m.get(&p.oz)?, e, &ab)))
        })
    };
    let (p_main, p_hist, p_detail) = (p.clone(), p.clone(), p.clone());
    let hidden2 = hidden.clone();
    view! {
        <tr class="offer-pos"
            class:priced={ let s = p.saved; move || s.get().is_some() }
            class:open=move || open.get()
            style:display=move || if hidden() { "none" } else { "" }>
            <td class="mono">{p.oz.to_string()}</td>
            <td class="offer-text" title="Klicken für Langtext und frühere Preise"
                on:click=move |_| open.update(|o| *o = !*o)>
                <div class="offer-kt">
                    {art_label(p.art).map(|l| view! { <span class="badge">{l}</span>" " })}
                    {p.kurztext.clone()}
                </div>
                {(!p.langtext.is_empty()).then(|| {
                    let lt = p.langtext.clone();
                    view! { <div class="offer-lt-preview" class:hidden=move || open.get()>{lt}</div> }
                })}
            </td>
            <td class="num">{p.menge.map(|m| fmt::num(m, 0)).unwrap_or_default()}</td>
            <td>{p.einheit.clone()}</td>
            <td class="num">
                <input class="offer-ep" inputmode="decimal" placeholder="—"
                    aria-label=format!("Einheitspreis {}", p.oz)
                    class:err={ let s = p.state; move || matches!(s.get(), SaveState::Error(_)) }
                    title={ let s = p.state; move || match s.get() { SaveState::Error(m) => m, _ => String::new() } }
                    prop:value={ let t = p.ep_text; move || t.get() }
                    on:input={ let t = p.ep_text; move |e| t.set(event_target_value(&e)) }
                    on:change=move |_| enqueue(&p_main)
                    on:keydown=move |e| {
                        let forward = match e.key().as_str() {
                            "Enter" => !e.shift_key(),
                            "ArrowDown" => true,
                            "ArrowUp" => false,
                            _ => return,
                        };
                        e.prevent_default();
                        if let Some(el) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) {
                            focus_step(&el, forward);
                        }
                    }/>
            </td>
            <td class="num offer-hist">
                {move || {
                    let pr = proposal.get()?;
                    let p = p_hist.clone();
                    Some(match pr.ep {
                        Some(ep) => {
                            let conf = conf_label(pr.confidence);
                            let range = match (pr.p20, pr.p80) {
                                (Some(a), Some(b)) if a != b => format!(", Spanne {} – {} €", fmt::ep(a), fmt::ep(b)),
                                _ => String::new(),
                            };
                            view! {
                                <button class=format!("offer-hist-btn conf-{conf}")
                                    title=format!("Vorschlag {} €{range}, Konfidenz {conf}. Klick übernimmt ihn.", fmt::ep(ep))
                                    on:click=move |e| { e.stop_propagation(); take_price(&p, ep); }>
                                    <span class="conf-dot"></span>{fmt::ep(ep)}
                                </button>
                            }.into_any()
                        }
                        None => view! {
                            <span class="faint" title="Alle früheren Preise sind ausgeschlossen (Einheit, Widerspruch oder abgewählt)">"—"</span>
                        }.into_any(),
                    })
                }}
            </td>
            <td class="num offer-gp" class:muted=!counts>
                {
                    let (s, g) = (p.state, p.gp);
                    move || match (s.get(), g.get()) {
                        (SaveState::Pending, _) => view! { <span class="spinner sm"></span> }.into_any(),
                        (_, Some(gp)) if counts => fmt::amount(gp).into_any(),
                        (_, Some(gp)) => view! { <span title="Zählt nicht zur Angebotssumme">{format!("({})", fmt::amount(gp))}</span> }.into_any(),
                        _ => "".into_any(),
                    }
                }
            </td>
        </tr>
        {move || (open.get() && !hidden2()).then(|| {
            let p = p_detail.clone();
            let s = sugg();
            let refs = s.as_ref().map(|s| s.refs.clone()).unwrap_or_default();
            let ek = s.map(|s| s.ek).unwrap_or_default();
            let p_ek = p.clone();
            view! {
                <tr class="offer-detail">
                    <td></td>
                    <td colspan="6"><div class="offer-detail-box">
                        <div class="offer-lt-full">{if p.langtext.is_empty() { "Kein Langtext.".to_owned() } else { p.langtext.clone() }}</div>
                        {move || explanation(&p, &refs, proposal.get(), take_price)}
                        {(!ek.is_empty()).then(|| view! {
                            <div class="offer-hist-head">
                                <strong>"Einkaufspreise (Lieferanten)"</strong>
                                <label class="offer-markup">"Aufschlag "
                                    <input inputmode="decimal" aria-label="Aufschlag auf den Einkaufspreis in Prozent"
                                        prop:value=move || fmt::num(markup.get(), 0)
                                        on:change=move |e| {
                                            let v = fmt::parse_decimal(&event_target_value(&e)).unwrap_or(Decimal::ZERO).max(Decimal::ZERO);
                                            storage_set("offer.ek_markup", &v.to_string());
                                            markup.set(v);
                                        }/>" %"
                                </label>
                            </div>
                            <table class="offer-hist-table">
                                <thead><tr>
                                    <th class="num">"EK netto €"</th><th class="num">"Menge"</th><th>"Artikel"</th>
                                    <th>"Lieferant"</th><th>"Datum"</th>
                                    <th class="num" title="Ähnlichkeit zum Kurztext">"Ähnl."</th><th></th>
                                </tr></thead>
                                <tbody>
                                    {ek.into_iter().map(|r| {
                                        let (p, ek) = (p_ek.clone(), r.ep);
                                        view! {
                                            <tr>
                                                <td class="num"><strong>{fmt::ep(r.ep)}</strong>{format!(" / {}", r.einheit.clone().unwrap_or_default())}</td>
                                                <td class="num">{r.menge.map(|m| fmt::num(m, 0)).unwrap_or_default()}</td>
                                                <td title=r.path.clone()>{r.bezeichnung.clone()}<div class="faint tiny ellipsis">{r.path.clone()}</div></td>
                                                <td>{r.lieferant.clone()}</td>
                                                <td>{r.date.format("%m/%Y").to_string()}</td>
                                                <td class="num">{format!("{} %", (r.similarity * 100.0).round())}</td>
                                                <td><button class="btn secondary sm"
                                                    title=move || format!("Als EP übernehmen: {} €", fmt::ep(with_markup(ek, markup.get())))
                                                    on:click=move |_| take_price(&p, with_markup(ek, markup.get_untracked()))>"Übernehmen"</button></td>
                                            </tr>
                                        }
                                    }).collect_view()}
                                </tbody>
                            </table>
                        })}
                    </div></td>
                </tr>
            }
        })}
    }
}

/// Herleitung des Vorschlags: jede Referenz mit Faktoren, Anteil oder Ausschlussgrund; Haken
/// nehmen eine Referenz aus der Rechnung oder wieder hinein.
fn explanation(
    p: &PosRow,
    refs: &[PriceRef],
    pr: Option<Proposal>,
    take_price: impl Fn(&PosRow, Decimal) + Copy + Send + Sync + 'static,
) -> AnyView {
    let Some(pr) = pr else {
        return view! {
            <div class="offer-hist-head"><strong>"Preisvorschlag"</strong></div>
            <p class="muted small">"Keine ähnliche Position in der Preis-Historie."</p>
        }
        .into_any();
    };
    let by_key: HashMap<&str, &PriceRef> = refs.iter().map(|r| (r.key.as_str(), r)).collect();
    let head = match pr.ep {
        Some(ep) => {
            let p = p.clone();
            let range = match (pr.p20, pr.p80) {
                (Some(a), Some(b)) if a != b => {
                    format!("Spanne {} – {} € · ", fmt::ep(a), fmt::ep(b))
                }
                _ => String::new(),
            };
            let tone = match pr.confidence {
                Confidence::Hoch => "ok",
                Confidence::Mittel => "info",
                _ => "warn",
            };
            view! {
                <div class="offer-hist-head">
                    <strong>{format!("Vorschlag {} €", fmt::ep(ep))}</strong>
                    <span class=format!("badge {tone}")>{format!("Konfidenz {}", conf_label(pr.confidence))}</span>
                    <span class="muted small" title="Effektive Anzahl Referenzen: wie viele gleich gewichtete Preise der Vorschlag wert ist">
                        {format!("{range}aus ≈ {} Referenzen", de(pr.n_eff, 1))}
                    </span>
                    <button class="btn sm" on:click=move |_| take_price(&p, ep)>"Übernehmen"</button>
                </div>
                {(pr.n_eff < 1.5).then(|| view! {
                    <p class="small offer-hint">"Nur wenige vergleichbare Preise: Vorschlag bitte besonders prüfen."</p>
                })}
            }
            .into_any()
        }
        None => view! {
            <div class="offer-hist-head">
                <strong>"Kein Vorschlag"</strong>
                <span class="muted small">"Alle früheren Preise sind ausgeschlossen."</span>
            </div>
        }
        .into_any(),
    };
    let rows = pr
        .refs
        .iter()
        .filter_map(|s| Some((s, *by_key.get(s.key.as_str())?)))
        .map(|(s, r)| {
            let key = s.key.clone();
            let user_off = p.abgewaehlt.with_untracked(|a| a.contains(&key));
            let engine_off = s.excluded.is_some() && !user_off;
            let ab = p.abgewaehlt;
            let toggle = move |_| {
                ab.update(|a| {
                    if let Some(i) = a.iter().position(|k| *k == key) {
                        a.remove(i);
                    } else {
                        a.push(key.clone());
                    }
                });
            };
            let factors: Vec<String> = [
                ("Einheit", s.f_unit),
                ("Index", s.f_index),
                ("Menge", s.f_qty),
            ]
            .into_iter()
            .filter(|(_, f)| (f - 1.0).abs() > 0.0005)
            .map(|(n, f)| format!("{n} ×{}", de(f, 3)))
            .collect();
            let quelle = match r.own_status {
                Some(st) => format!("Eigenes Angebot ({})", st.label()),
                None => phase_label(r.phase).to_owned(),
            };
            let (p, ep_adj) = (p.clone(), s.ep_adj);
            view! {
                <tr class:excluded=s.excluded.is_some()>
                    <td><input type="checkbox" prop:checked=s.excluded.is_none() disabled=engine_off
                        aria-label="In den Vorschlag einbeziehen"
                        title=if engine_off { "Von der Engine ausgeschlossen" } else { "In den Vorschlag einbeziehen" }
                        on:change=toggle/></td>
                    <td class="num"><strong>{fmt::ep(s.ep_raw)}</strong>{format!(" / {}", r.einheit.clone().unwrap_or_default())}</td>
                    <td class="num">{r.menge.map(|m| fmt::num(m, 0)).unwrap_or_default()}</td>
                    <td class="offer-ref-text">
                        {r.kurztext.clone()}
                        <div class="offer-attrs">
                            {s.attr_matches.iter().map(|m| view! { <span class="attr ok">{format!("✓ {m}")}</span> }).collect_view()}
                            {s.attr_conflicts.iter().map(|m| view! { <span class="attr bad">{m.clone()}</span> }).collect_view()}
                        </div>
                    </td>
                    <td title=r.path.clone()>{r.lv_name.clone()}<div class="faint tiny ellipsis">{r.path.clone()}</div></td>
                    <td>{quelle}<div class="faint tiny">{r.date.format("%m/%Y").to_string()}</div></td>
                    <td class="num">{format!("{} %", (r.similarity * 100.0).round())}</td>
                    <td class="small" title=s.index_text.clone()>{if factors.is_empty() { "—".to_owned() } else { factors.join(" · ") }}</td>
                    <td class="num"><strong>{fmt::ep(s.ep_adj)}</strong></td>
                    <td class="num">{match &s.excluded {
                        Some(grund) => view! { <span class="small offer-excl">{grund.clone()}</span> }.into_any(),
                        None if s.weight == 0.0 => view! {
                            <span class="faint" title="Viel schwächer als die besten Referenzen: zählt nicht">"–"</span>
                        }.into_any(),
                        None => format!("{} %", (s.weight * 100.0).round().max(1.0)).into_any(),
                    }}</td>
                    <td>{(!engine_off).then(|| view! {
                        <button class="btn secondary sm" title="Diesen fortgeschriebenen Preis übernehmen"
                            on:click=move |_| take_price(&p, ep_adj)>"Übernehmen"</button>
                    })}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        {head}
        <table class="offer-hist-table">
            <thead><tr>
                <th></th>
                <th class="num">"EP damals"</th><th class="num">"Menge"</th><th>"Kurztext damals"</th>
                <th>"Projekt / LV"</th><th>"Quelle"</th>
                <th class="num" title="Ähnlichkeit der Kurztexte">"Ähnl."</th>
                <th title="Umrechnung der Einheit, Baupreisindex bis heute, Mengeneffekt">"Faktoren"</th>
                <th class="num" title="EP damals × Faktoren">"EP heute"</th>
                <th class="num" title="Anteil am Vorschlag">"Anteil"</th><th></th>
            </tr></thead>
            <tbody>{rows}</tbody>
        </table>
    }
    .into_any()
}

// --- Angebotsdaten ---------------------------------------------------------------------------

#[component]
fn MetaDialog(
    s: LvSummary,
    on_close: Callback<()>,
    on_saved: Callback<LvSummary>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let id = s.id;
    let initial = StoredValue::new(api::meta_of(&s));
    let name = RwSignal::new(s.name.clone());
    let project = RwSignal::new(
        s.project
            .as_ref()
            .map(|p| p.id.to_string())
            .unwrap_or_default(),
    );
    let status = RwSignal::new(s.status.as_str().to_string());
    let due = RwSignal::new(s.due_at.map(|d| fmt::local(d).date()));
    let discount = RwSignal::new(s.discount_pct);
    let notes = RwSignal::new(s.notes.clone());
    let projects = RwSignal::new(Vec::<Project>::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let had_nr = s.offer_nr.is_some();

    spawn_local(async move {
        if let Ok(list) = api::projects("", None, None, false).await {
            projects.try_set(list);
        }
    });

    let current = move || LvMetaUpdate {
        name: name.get().trim().to_string(),
        project_id: Uuid::parse_str(&project.get()).ok(),
        status: LvStatus::parse(&status.get()).unwrap_or_default(),
        due_at: due_from_date(due.get()),
        discount_pct: discount.get(),
        notes: notes.get(),
        assign_offer_nr: false,
    };
    // Abgabetermin nur am Datum vergleichen (der Server speichert die Uhrzeit mit).
    let changed = move || {
        let c = current();
        initial.with_value(|i| {
            c.name != i.name
                || c.project_id != i.project_id
                || c.status != i.status
                || c.due_at.map(|d| d.date_naive()) != i.due_at.map(|d| fmt::local(d).date())
                || c.discount_pct != i.discount_pct
                || c.notes != i.notes
        })
    };
    Effect::new(move |_| ctx.dirty.set(changed()));
    on_cleanup(move || ctx.dirty.set(false));

    let save_now = move |meta: LvMetaUpdate| {
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match api::lv_meta(id, &meta).await {
                Ok(n) => {
                    ctx.dirty.set(false);
                    if !had_nr && let Some(nr) = &n.offer_nr {
                        ctx.ok(format!("Gespeichert, Angebotsnummer {nr} vergeben"));
                    } else {
                        ctx.ok("Angebotsdaten gespeichert");
                    }
                    on_saved.try_run(n);
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    error.try_set(Some(e.message));
                }
            }
            busy.try_set(false);
        });
    };

    let submit = move |e: ev::SubmitEvent| {
        e.prevent_default();
        let meta = current();
        if meta.name.is_empty() {
            error.set(Some("Bitte einen Namen angeben.".into()));
            return;
        }
        if meta.discount_pct < Decimal::ZERO || meta.discount_pct >= Decimal::ONE_HUNDRED {
            error.set(Some(
                "Der Nachlass muss zwischen 0 und unter 100 % liegen.".into(),
            ));
            return;
        }
        let was = initial.with_value(|i| i.status);
        if meta.status == LvStatus::Abgegeben && was != LvStatus::Abgegeben && !had_nr {
            ctx.confirm(
                "Als abgegeben markieren",
                "Dabei wird die Angebotsnummer vergeben und das Abgabedatum auf heute gesetzt. Ein verknüpftes Projekt rückt auf „Angebot“.",
                "Abgeben",
                false,
                move || save_now(meta.clone()),
            );
        } else {
            save_now(meta);
        }
    };

    let project_options = Signal::derive(move || {
        let mut v = vec![(String::new(), "Kein Projekt".to_string())];
        v.extend(projects.get().into_iter().map(|p| {
            let label = match &p.customer {
                Some(c) => format!("{} {} ({})", p.nr, p.name, c.name),
                None => format!("{} {}", p.nr, p.name),
            };
            (p.id.to_string(), label)
        }));
        // Zugeordnetes, inzwischen archiviertes Projekt trotzdem anzeigen.
        if let Some(p) = &s.project
            && !v.iter().any(|(k, _)| *k == p.id.to_string())
        {
            v.push((p.id.to_string(), format!("{} {}", p.nr, p.name)));
        }
        v
    });
    let status_options = Signal::derive(|| {
        LvStatus::ALL
            .iter()
            .map(|s| (s.as_str().to_string(), s.label().to_string()))
            .collect::<Vec<_>>()
    });

    view! {
        <Modal title="Angebotsdaten".to_string() on_close>
            <form class="stack" on:submit=submit>
                <TextField label="Name" value=name required=true autofocus=true maxlength=200/>
                <SelectField label="Projekt" value=project options=project_options/>
                <div class="form-grid">
                    <SelectField label="Status" value=status options=status_options/>
                    <DateField label="Abgabetermin" value=due/>
                    <DecimalField label="Nachlass" value=discount suffix="%" hint="auf die Netto-Summe"/>
                </div>
                <TextArea label="Notizen" value=notes rows=4/>
                {move || error.get().map(|m| view! { <div class="callout danger"><Icon icon=Ic::Alert size=16/>{m}</div> })}
                <div class="modal-foot inline">
                    <button type="button" class="btn ghost" on:click=move |_| on_close.run(())>"Abbrechen"</button>
                    <button type="submit" class="btn" disabled=move || busy.get() || !changed()>
                        {move || if busy.get() { "Speichert …" } else { "Speichern" }}
                    </button>
                </div>
            </form>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    #[test]
    fn markup_rounds_to_cents() {
        assert_eq!(with_markup(d("14.80"), d("30")), d("19.24"));
        assert_eq!(with_markup(d("10"), d("0")), d("10.00"));
        assert_eq!(with_markup(d("0.125"), d("0")), d("0.13"));
    }

    #[test]
    fn query_needs_all_words() {
        let hay = "01.01.0010 betonsteinpflaster 20x10x8 liefern und verlegen";
        assert!(matches_query(hay, "Pflaster 20x10"));
        assert!(matches_query(hay, "01.01"));
        assert!(!matches_query(hay, "pflaster granit"));
    }

    #[test]
    fn due_date_keeps_calendar_day() {
        let day = NaiveDate::from_ymd_opt(2027, 3, 31).unwrap();
        let t = due_from_date(Some(day)).unwrap();
        assert_eq!(t.date_naive(), day);
        assert!(due_from_date(None).is_none());
    }
}
