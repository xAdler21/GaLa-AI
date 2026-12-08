//! Preisauskunft: frühere eigene Einheitspreise (GAEB 84–86) und Einkaufspreise aus
//! Lieferantenbelegen zu einem Suchtext, mit Kennzahlen je Einheit.

use api_types::client::{ApiError, EkRef, PriceRef, PriceSearch};
use chrono::NaiveDate;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use lv_model::Decimal;
use wasm_bindgen::JsCast;

use crate::api;
use crate::components::{
    Badge, EmptyState, Ic, Icon, LoadError, PageHeader, Skeleton, Tone, copy_to_clipboard,
};
use crate::fmt;
use crate::state::{self, Ctx, Intent, ToastKind};

const MIN_CHARS: usize = 3;
/// Treffer je Bereich, die der Server höchstens liefert (`SEARCH_HITS`).
const SERVER_LIMIT: usize = 40;
const RECENT_KEY: &str = "prices.recent";
const RECENT_MAX: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sort {
    Similarity,
    Date,
    Price,
}

/// Gemeinsame Sicht auf eigene Preise und Einkaufspreise für Filter, Sortierung und Kennzahlen.
trait Hit {
    fn ep(&self) -> Decimal;
    fn unit(&self) -> Option<&str>;
    fn day(&self) -> NaiveDate;
    fn similarity(&self) -> f32;
}

impl Hit for PriceRef {
    fn ep(&self) -> Decimal {
        self.ep
    }
    fn unit(&self) -> Option<&str> {
        self.einheit.as_deref()
    }
    fn day(&self) -> NaiveDate {
        fmt::local(self.date).date()
    }
    fn similarity(&self) -> f32 {
        self.similarity
    }
}

impl Hit for EkRef {
    fn ep(&self) -> Decimal {
        self.ep
    }
    fn unit(&self) -> Option<&str> {
        self.einheit.as_deref()
    }
    fn day(&self) -> NaiveDate {
        self.date
    }
    fn similarity(&self) -> f32 {
        self.similarity
    }
}

/// Vergleichsschlüssel einer Einheit: „m²“, „M2“ und „m2.“ gelten als gleich.
fn unit_key(u: Option<&str>) -> String {
    u.unwrap_or("")
        .trim()
        .trim_end_matches('.')
        .to_lowercase()
        .replace('²', "2")
        .replace('³', "3")
}

fn unit_label(u: Option<&str>) -> String {
    match u.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => "ohne Einheit".into(),
    }
}

/// Gefiltert nach Einheitsschlüssel und sortiert (Ähnlichkeit und Datum absteigend, Preis
/// aufsteigend). Stabil: bei Gleichstand bleibt die Server-Reihenfolge.
fn visible<T: Hit + Clone>(list: &[T], unit: Option<&str>, sort: Sort) -> Vec<T> {
    let mut v: Vec<T> = list
        .iter()
        .filter(|h| unit.is_none_or(|u| unit_key(h.unit()) == u))
        .cloned()
        .collect();
    match sort {
        Sort::Similarity => v.sort_by(|a, b| b.similarity().total_cmp(&a.similarity())),
        Sort::Date => v.sort_by_key(|h| std::cmp::Reverse(h.day())),
        Sort::Price => v.sort_by_key(Hit::ep),
    }
    v
}

/// Median einer aufsteigend sortierten Liste; bei gerader Anzahl das Mittel der beiden mittleren.
fn median(sorted: &[Decimal]) -> Option<Decimal> {
    let n = sorted.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(sorted[n / 2]),
        _ => Some((sorted[n / 2 - 1] + sorted[n / 2]) / Decimal::TWO),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Stats {
    count: usize,
    min: Decimal,
    median: Decimal,
    max: Decimal,
}

fn stats(eps: impl Iterator<Item = Decimal>) -> Option<Stats> {
    let mut v: Vec<Decimal> = eps.collect();
    v.sort();
    Some(Stats {
        count: v.len(),
        min: *v.first()?,
        median: median(&v)?,
        max: *v.last()?,
    })
}

#[derive(Clone, Debug, PartialEq)]
struct UnitStats {
    key: String,
    label: String,
    own: Option<Stats>,
    ek: Option<Stats>,
}

/// Kennzahlen je Einheit; Einheiten mit den meisten eigenen Preisen zuerst.
fn unit_stats(refs: &[PriceRef], ek: &[EkRef]) -> Vec<UnitStats> {
    let mut keys: Vec<(String, String)> = Vec::new();
    for u in refs.iter().map(Hit::unit).chain(ek.iter().map(Hit::unit)) {
        let k = unit_key(u);
        if !keys.iter().any(|(x, _)| *x == k) {
            keys.push((k, unit_label(u)));
        }
    }
    let mut out: Vec<UnitStats> = keys
        .into_iter()
        .map(|(key, label)| UnitStats {
            own: stats(
                refs.iter()
                    .filter(|r| unit_key(r.unit()) == key)
                    .map(Hit::ep),
            ),
            ek: stats(ek.iter().filter(|r| unit_key(r.unit()) == key).map(Hit::ep)),
            key,
            label,
        })
        .collect();
    let count = |s: &Option<Stats>| s.as_ref().map_or(0, |s| s.count);
    out.sort_by_key(|u| std::cmp::Reverse((count(&u.own), count(&u.ek))));
    out
}

fn has_unit(s: &PriceSearch, key: &str) -> bool {
    s.refs.iter().any(|r| unit_key(r.unit()) == key)
        || s.ek.iter().any(|r| unit_key(r.unit()) == key)
}

/// Neuer Suchbegriff vorn. Vor- und Weiterstufen desselben Begriffs (beim Tippen „Rasen“ →
/// „Rasenkante“) ersetzt er, damit der Verlauf nicht aus Tipp-Zwischenständen besteht.
fn push_recent(list: &[String], q: &str) -> Vec<String> {
    let ql = q.to_lowercase();
    let mut out = vec![q.to_string()];
    out.extend(
        list.iter()
            .filter(|s| {
                let sl = s.to_lowercase();
                !ql.starts_with(&sl) && !sl.starts_with(&ql)
            })
            .cloned(),
    );
    out.truncate(RECENT_MAX);
    out
}

fn load_recent() -> Vec<String> {
    state::storage_get(RECENT_KEY)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

fn save_recent(list: &[String]) {
    state::storage_set(RECENT_KEY, &list.join("\n"));
}

fn phase(p: u8) -> (Tone, &'static str) {
    match p {
        84 => (Tone::Info, "Angebot"),
        85 => (Tone::Neutral, "Nebenangebot"),
        86 => (Tone::Ok, "Auftrag"),
        _ => (Tone::Neutral, "Abgabe"),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn copy_ep(ctx: Ctx, ep: Decimal) {
    let text = fmt::ep(ep);
    if copy_to_clipboard(&text) {
        ctx.ok(format!("EP {text} € kopiert"));
    } else {
        ctx.toast(
            ToastKind::Error,
            "Kopieren in die Zwischenablage nicht möglich",
        );
    }
}

fn focus_search() {
    if let Some(el) = document()
        .query_selector(".prices-search input")
        .ok()
        .flatten()
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = el.focus();
    }
}

/// Fokus zum nächsten oder vorigen EP-Knopf beider Tabellen (Bildschirm-Reihenfolge); ohne
/// `current` zum ersten. `false`, wenn es keinen gibt.
fn focus_ep(current: Option<web_sys::Element>, forward: bool) -> bool {
    let Ok(nodes) = document().query_selector_all(".prices-ep") else {
        return false;
    };
    let list: Vec<web_sys::HtmlElement> = (0..nodes.length())
        .filter_map(|i| nodes.get(i)?.dyn_into().ok())
        .collect();
    let pos = current.and_then(|c| list.iter().position(|x| c.is_same_node(Some(x))));
    let next = match (pos, forward) {
        (None, true) => Some(0),
        (None, false) => None,
        (Some(i), true) => Some(i + 1),
        (Some(i), false) => i.checked_sub(1),
    };
    match next.and_then(|i| list.get(i)) {
        Some(el) => {
            let _ = el.focus();
            true
        }
        None => false,
    }
}

#[component]
pub fn PricesPage() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let recent = RwSignal::new(load_recent());
    // Auftrag aus der Palette, sonst der letzte Begriff (zurück zur Seite = Ergebnis wieder da).
    let initial = match ctx.intent.get_untracked() {
        Some(Intent::PriceSearch(q)) => {
            ctx.take_intent();
            q
        }
        _ => recent.get_untracked().first().cloned().unwrap_or_default(),
    };
    let text = RwSignal::new(initial.clone());
    let query = RwSignal::new(initial.trim().to_string());
    let hits = RwSignal::new(None::<Result<PriceSearch, ApiError>>);
    let loading = RwSignal::new(false);
    let unit = RwSignal::new(None::<String>);
    let sort = RwSignal::new(Sort::Similarity);
    let input = NodeRef::<html::Input>::new();
    let typing = StoredValue::new(0u64);
    let generation = StoredValue::new(0u64);

    let run = move |q: String| {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        if q.chars().count() < MIN_CHARS {
            hits.set(None);
            loading.set(false);
            return;
        }
        loading.set(true);
        spawn_local(async move {
            let res = api::price_search(&q).await;
            // Veraltete Antwort (weitergetippt oder Seite verlassen).
            if generation.try_get_value() != Some(mine) {
                return;
            }
            match &res {
                Ok(s) => {
                    if !(s.refs.is_empty() && s.ek.is_empty())
                        && let Some(old) = recent.try_get_untracked()
                    {
                        let list = push_recent(&old, &q);
                        save_recent(&list);
                        recent.try_set(list);
                    }
                    unit.try_update(|u| {
                        if u.as_deref().is_some_and(|k| !has_unit(s, k)) {
                            *u = None;
                        }
                    });
                }
                Err(e) => ctx.handle_error(e),
            }
            hits.try_set(Some(res));
            loading.try_set(false);
        });
    };
    Effect::new(move |_| run(query.get()));
    let retry = Callback::new(move |_| run(query.get_untracked()));

    let set_query = move |q: String| {
        typing.update_value(|g| *g += 1);
        text.set(q.clone());
        query.set(q.trim().to_string());
    };
    // Auftrag bei schon offener Seite (Palette).
    Effect::new(move |_| {
        if let Some(Intent::PriceSearch(q)) = ctx.intent.get() {
            ctx.intent.set(None);
            set_query(q);
            focus_search();
        }
    });
    Effect::new(move |_| {
        if let Some(el) = input.get() {
            let _ = el.focus();
            el.select();
        }
    });

    let on_input = move |e: leptos::ev::Event| {
        let t = event_target_value(&e);
        text.set(t.clone());
        typing.update_value(|g| *g += 1);
        let mine = typing.get_value();
        spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(300).await;
            let t = t.trim().to_string();
            if typing.try_get_value() == Some(mine) && query.try_get_untracked() != Some(t.clone())
            {
                query.try_set(t);
            }
        });
    };
    let on_keydown = move |e: leptos::ev::KeyboardEvent| match e.key().as_str() {
        // Sofort suchen, auch denselben Begriff noch einmal.
        "Enter" => {
            e.prevent_default();
            set_query(text.get_untracked());
        }
        "Escape" if !text.get_untracked().is_empty() => {
            e.stop_propagation();
            e.prevent_default();
            set_query(String::new());
        }
        "ArrowDown" if focus_ep(None, true) => e.prevent_default(),
        _ => {}
    };

    let data = Memo::new(move |_| {
        hits.with(|h| match h {
            Some(Ok(s)) => Some(s.clone()),
            _ => None,
        })
    });
    let refs = Memo::new(move |_| {
        data.with(|d| {
            d.as_ref()
                .map(|s| visible(&s.refs, unit.get().as_deref(), sort.get()))
                .unwrap_or_default()
        })
    });
    let eks = Memo::new(move |_| {
        data.with(|d| {
            d.as_ref()
                .map(|s| visible(&s.ek, unit.get().as_deref(), sort.get()))
                .unwrap_or_default()
        })
    });
    let groups = Memo::new(move |_| {
        data.with(|d| {
            d.as_ref()
                .map(|s| unit_stats(&s.refs, &s.ek))
                .unwrap_or_default()
        })
    });
    let totals = Memo::new(move |_| {
        data.with(|d| d.as_ref().map_or((0, 0), |s| (s.refs.len(), s.ek.len())))
    });

    let hint = move || {
        let n = text.with(|t| t.trim().chars().count());
        let (title, body) = if n == 0 {
            (
                "Preise nachschlagen".to_string(),
                "Kurztext oder Artikel eingeben, z. B. „Rasenkante“, „Betonpflaster“ oder „Mutterboden“. Gesucht wird in den Einheitspreisen früherer Angebote und Aufträge und in Einkaufspreisen aus Lieferantenbelegen.".to_string(),
            )
        } else {
            (
                format!("Noch {} Zeichen", MIN_CHARS - n.min(MIN_CHARS)),
                "Gesucht wird ab 3 Zeichen.".to_string(),
            )
        };
        view! {
            <div class="card">
                <EmptyState icon=Ic::Euro title=title text=body/>
                {move || (!recent.with(Vec::is_empty)).then(|| view! {
                    <div class="prices-recent">
                        <span class="muted small">"Zuletzt gesucht:"</span>
                        <div class="chips">
                            {recent.get().into_iter().map(|q| {
                                let label = q.clone();
                                view! {
                                    <button type="button" class="chip" on:click=move |_| { set_query(q.clone()); focus_search(); }>
                                        <Icon icon=Ic::Clock size=12/>{label}
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                        <button type="button" class="link small" on:click=move |_| { save_recent(&[]); recent.set(Vec::new()); }>
                            "Verlauf löschen"
                        </button>
                    </div>
                })}
            </div>
        }
    };

    let unit_card = move |g: UnitStats| {
        let key = g.key.clone();
        let active = {
            let key = key.clone();
            Memo::new(move |_| unit.with(|u| u.as_deref() == Some(key.as_str())))
        };
        let n = g.own.as_ref().map_or(0, |s| s.count) + g.ek.as_ref().map_or(0, |s| s.count);
        let row = |kind: &'static str, s: Stats| {
            let range = if s.count == 1 {
                "1 Preis".to_string()
            } else {
                format!("{} – {} € · {}×", fmt::ep(s.min), fmt::ep(s.max), s.count)
            };
            view! {
                <div class="prices-unit-row">
                    <span class="prices-unit-kind">{kind}</span>
                    <span class="prices-unit-median" title="Median">{format!("{} €", fmt::ep(s.median))}</span>
                    <span class="prices-unit-range">{range}</span>
                </div>
            }
        };
        view! {
            <button type="button" class="prices-unit" class:active=move || active.get()
                aria-pressed=move || active.get().to_string()
                title="Nur diese Einheit zeigen (noch einmal klicken: alle)"
                on:click=move |_| unit.update(|u| {
                    *u = if u.as_deref() == Some(key.as_str()) { None } else { Some(key.clone()) };
                })>
                <div class="prices-unit-head">
                    <span class="prices-unit-name">{g.label.clone()}</span>
                    <span class="faint tiny">{if n == 1 { "1 Treffer".to_string() } else { format!("{n} Treffer") }}</span>
                </div>
                {g.own.map(|s| row("Eigene", s))}
                {g.ek.map(|s| row("Einkauf", s))}
            </button>
        }
    };

    let sort_chip = move |s: Sort, label: &'static str| {
        view! {
            <button type="button" class="chip" class:active=move || sort.get() == s
                aria-pressed=move || (sort.get() == s).to_string()
                on:click=move |_| sort.set(s)>{label}</button>
        }
    };

    let count_label = move |shown: usize, total: usize| {
        if shown == total {
            total.to_string()
        } else {
            format!("{shown} von {total}")
        }
    };

    let results = move || {
        view! {
            <div class="prices-units">
                {move || groups.get().into_iter().map(unit_card).collect_view()}
            </div>
            <div class="toolbar">
                <span class="muted small">"Sortieren:"</span>
                <div class="chips" role="group" aria-label="Sortierung">
                    {sort_chip(Sort::Similarity, "Ähnlichkeit")}
                    {sort_chip(Sort::Date, "Neueste zuerst")}
                    {sort_chip(Sort::Price, "Günstigste zuerst")}
                </div>
                {move || unit.get().map(|k| {
                    let label = groups.with(|g| g.iter().find(|u| u.key == k).map(|u| u.label.clone())).unwrap_or(k);
                    view! {
                        <button type="button" class="chip active" title="Filter aufheben" aria-label="Einheitenfilter aufheben"
                            on:click=move |_| unit.set(None)>
                            {format!("Einheit: {label}")}<Icon icon=Ic::X size=12/>
                        </button>
                    }
                })}
                <span class="right faint small">"EP anklicken zum Kopieren"</span>
            </div>
            <section class="card prices-section">
                <div class="card-head">
                    <Icon icon=Ic::File/>
                    <h2>"Eigene Preise"</h2>
                    <span class="badge">{move || count_label(refs.with(Vec::len), totals.get().0)}</span>
                    <span class="right muted small">"aus Angeboten, Nebenangeboten und Aufträgen"</span>
                </div>
                {move || if refs.with(Vec::is_empty) {
                    let msg = if totals.get().0 == 0 { "Keine eigenen Preise zu diesem Suchtext." } else { "Keine eigenen Preise mit dieser Einheit." };
                    view! { <p class="muted prices-none">{msg}</p> }.into_any()
                } else {
                    view! {
                        <div class="table-wrap">
                            <table class="data prices-table">
                                <thead><tr>
                                    <th class="num">"EP"</th><th>"Einheit"</th><th class="num">"Menge"</th>
                                    <th>"Kurztext"</th><th>"LV"</th><th>"Art"</th><th>"Datum"</th><th>"Ähnlichkeit"</th>
                                </tr></thead>
                                <tbody>{move || refs.get().into_iter().map(|r| ref_row(ctx, r)).collect_view()}</tbody>
                            </table>
                        </div>
                    }.into_any()
                }}
                {move || (totals.get().0 >= SERVER_LIMIT).then(|| view! {
                    <p class="faint small prices-limit">{format!("Gezeigt werden die {SERVER_LIMIT} ähnlichsten Treffer. Für weitere genauer suchen.")}</p>
                })}
            </section>
            <section class="card prices-section">
                <div class="card-head">
                    <Icon icon=Ic::Building/>
                    <h2>"Einkaufspreise"</h2>
                    <span class="badge">{move || count_label(eks.with(Vec::len), totals.get().1)}</span>
                    <span class="right muted small">"netto nach Rabatt, aus Lieferantenbelegen"</span>
                </div>
                {move || if eks.with(Vec::is_empty) {
                    let msg = if totals.get().1 == 0 { "Keine Einkaufspreise zu diesem Suchtext." } else { "Keine Einkaufspreise mit dieser Einheit." };
                    view! { <p class="muted prices-none">{msg}</p> }.into_any()
                } else {
                    view! {
                        <div class="table-wrap">
                            <table class="data prices-table">
                                <thead><tr>
                                    <th class="num">"EP"</th><th>"Einheit"</th><th class="num">"Menge"</th>
                                    <th>"Bezeichnung"</th><th>"Lieferant"</th><th>"Datum"</th><th>"Beleg"</th><th>"Ähnlichkeit"</th>
                                </tr></thead>
                                <tbody>{move || eks.get().into_iter().map(|r| ek_row(ctx, r)).collect_view()}</tbody>
                            </table>
                        </div>
                    }.into_any()
                }}
                {move || (totals.get().1 >= SERVER_LIMIT).then(|| view! {
                    <p class="faint small prices-limit">{format!("Gezeigt werden die {SERVER_LIMIT} ähnlichsten Treffer. Für weitere genauer suchen.")}</p>
                })}
            </section>
        }
    };

    let content = move || {
        if query.with(|q| q.chars().count() < MIN_CHARS) {
            return hint().into_any();
        }
        match hits.get() {
            None => view! { <div class="card"><Skeleton rows=8/></div> }.into_any(),
            Some(Err(e)) => view! { <LoadError message=e.message on_retry=retry/> }.into_any(),
            Some(Ok(s)) if s.refs.is_empty() && s.ek.is_empty() => view! {
                <div class="card">
                    <EmptyState icon=Ic::Search title="Nichts gefunden"
                        text=format!("Keine früheren Preise zu „{}“. Ein kürzeres oder anderes Stichwort hilft oft, z. B. „Bord“ statt „Tiefbordstein“.", query.get_untracked())>
                        <button class="btn secondary" on:click=move |_| { set_query(String::new()); focus_search(); }>"Neue Suche"</button>
                    </EmptyState>
                </div>
            }.into_any(),
            Some(Ok(_)) => results().into_any(),
        }
    };

    view! {
        <div class="page prices">
            <PageHeader title="Preisauskunft".to_string()
                subtitle="Frühere Einheitspreise und Einkaufspreise zu einer Leistung nachschlagen".to_string()/>
            <div class="search prices-search">
                <Icon icon=Ic::Search size=18/>
                <input type="search" node_ref=input maxlength="200" aria-label="Suchtext"
                    placeholder="Kurztext oder Artikel, z. B. Rasenkante, Betonpflaster, Mutterboden …"
                    prop:value=move || text.get()
                    on:input=on_input on:keydown=on_keydown/>
                {move || loading.get().then(|| view! { <span class="spinner" role="status" aria-label="Suche läuft"></span> })}
                {move || (!text.with(String::is_empty)).then(|| view! {
                    <button type="button" class="icon-btn" title="Suchtext leeren (Esc)" aria-label="Suchtext leeren"
                        on:click=move |_| { set_query(String::new()); focus_search(); }><Icon icon=Ic::X size=16/></button>
                })}
            </div>
            <div class="prices-body" class:prices-stale=move || loading.get() && hits.with(Option::is_some)>
                {content}
            </div>
        </div>
    }
}

fn ep_button(ctx: Ctx, ep: Decimal) -> impl IntoView {
    let text = fmt::ep(ep);
    let label = format!("EP {text} € kopieren");
    view! {
        <button type="button" class="prices-ep" title="In die Zwischenablage kopieren" aria-label=label
            on:click=move |_| copy_ep(ctx, ep)
            on:keydown=move |e| {
                let forward = match e.key().as_str() {
                    "ArrowDown" => true,
                    "ArrowUp" => false,
                    _ => return,
                };
                e.prevent_default();
                let cur = event_target::<web_sys::Element>(&e);
                if !focus_ep(Some(cur), forward) && !forward {
                    focus_search();
                }
            }>
            {format!("{text} €")}
        </button>
    }
}

fn sim_bar(s: f32) -> impl IntoView {
    let pct = (s.clamp(0.0, 1.0) * 100.0).round() as u32;
    view! {
        <div class="prices-sim" title=format!("Ähnlichkeit des Textes: {pct} %")>
            <div class="meter"><div style=format!("width:{pct}%")></div></div>
            <span class="tiny faint">{format!("{pct} %")}</span>
        </div>
    }
}

fn unit_cell(u: Option<&str>) -> String {
    u.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("–")
        .to_string()
}

fn ref_row(ctx: Ctx, r: PriceRef) -> impl IntoView {
    let (tone, art) = phase(r.phase);
    let day = r.day();
    view! {
        <tr>
            <td class="num">{ep_button(ctx, r.ep)}</td>
            <td class="nowrap">{unit_cell(r.unit())}</td>
            <td class="num">{r.menge.map(|m| fmt::num(m, 0)).unwrap_or_default()}</td>
            <td class="prices-text" title=r.path.clone()>{r.kurztext}</td>
            <td class="prices-src" title=r.path>{r.lv_name}</td>
            <td><Badge tone label=art/></td>
            <td class="nowrap">{fmt::date(day)}</td>
            <td>{sim_bar(r.similarity)}</td>
        </tr>
    }
}

fn ek_row(ctx: Ctx, r: EkRef) -> impl IntoView {
    let file = file_name(&r.path).to_string();
    view! {
        <tr>
            <td class="num">{ep_button(ctx, r.ep)}</td>
            <td class="nowrap">{unit_cell(r.unit())}</td>
            <td class="num">{r.menge.map(|m| fmt::num(m, 0)).unwrap_or_default()}</td>
            <td class="prices-text" title=r.path.clone()>{r.bezeichnung}</td>
            <td class="prices-src">{r.lieferant}</td>
            <td class="nowrap">{fmt::date(r.date)}</td>
            <td class="prices-src faint small" title=r.path>{file}</td>
            <td>{sim_bar(r.similarity)}</td>
        </tr>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn d(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn pr(ep: &str, unit: Option<&str>, day: u32, sim: f32) -> PriceRef {
        PriceRef {
            ep: d(ep),
            einheit: unit.map(Into::into),
            menge: None,
            kurztext: format!("Pos {ep}"),
            lv_name: "LV".into(),
            phase: 84,
            path: "a/b.d84".into(),
            date: Utc.with_ymd_and_hms(2025, 3, day, 12, 0, 0).unwrap(),
            similarity: sim,
            key: format!("p{ep}"),
            own_status: None,
        }
    }

    fn ek(ep: &str, unit: Option<&str>) -> EkRef {
        EkRef {
            ep: d(ep),
            einheit: unit.map(Into::into),
            menge: None,
            bezeichnung: "Artikel".into(),
            lieferant: "Baustoff GmbH".into(),
            date: NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            path: "Lieferanten/x.pdf".into(),
            similarity: 0.7,
        }
    }

    #[test]
    fn median_odd_even_empty() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[d("5")]), Some(d("5")));
        assert_eq!(median(&[d("1"), d("2"), d("10")]), Some(d("2")));
        assert_eq!(median(&[d("1"), d("2"), d("3"), d("10")]), Some(d("2.5")));
        let s = stats([d("9"), d("1"), d("4")].into_iter()).unwrap();
        assert_eq!(
            (s.count, s.min, s.median, s.max),
            (3, d("1"), d("4"), d("9"))
        );
        assert!(stats(std::iter::empty()).is_none());
    }

    #[test]
    fn units_are_grouped_loosely() {
        assert_eq!(unit_key(Some(" m² ")), unit_key(Some("M2")));
        assert_eq!(unit_key(Some("St.")), unit_key(Some("st")));
        assert_eq!(unit_key(None), unit_key(Some("  ")));
        assert_eq!(unit_label(None), "ohne Einheit");
        assert_eq!(unit_label(Some(" m² ")), "m²");
    }

    #[test]
    fn filter_and_sort() {
        let list = vec![
            pr("10", Some("m²"), 1, 0.9),
            pr("5", Some("St"), 3, 0.7),
            pr("20", Some("m2"), 2, 0.9),
        ];
        let eps = |v: Vec<PriceRef>| v.into_iter().map(|r| r.ep).collect::<Vec<_>>();
        assert_eq!(
            eps(visible(&list, None, Sort::Similarity)),
            [d("10"), d("20"), d("5")]
        );
        assert_eq!(
            eps(visible(&list, None, Sort::Date)),
            [d("5"), d("20"), d("10")]
        );
        assert_eq!(
            eps(visible(&list, None, Sort::Price)),
            [d("5"), d("10"), d("20")]
        );
        assert_eq!(
            eps(visible(&list, Some("m2"), Sort::Price)),
            [d("10"), d("20")]
        );
    }

    #[test]
    fn stats_per_unit() {
        let refs = vec![
            pr("10", Some("m²"), 1, 0.9),
            pr("30", Some("m2"), 2, 0.8),
            pr("5", Some("St"), 3, 0.7),
        ];
        let eks = vec![ek("4", Some("m²")), ek("2", Some("kg"))];
        let g = unit_stats(&refs, &eks);
        assert_eq!(
            g.iter().map(|u| u.label.as_str()).collect::<Vec<_>>(),
            ["m²", "St", "kg"]
        );
        let m2 = &g[0];
        assert_eq!(m2.own.as_ref().unwrap().median, d("20"));
        assert_eq!(m2.ek.as_ref().unwrap().count, 1);
        assert!(g[2].own.is_none());
        let s = PriceSearch { refs, ek: eks };
        assert!(has_unit(&s, "kg") && !has_unit(&s, "t"));
    }

    #[test]
    fn recent_replaces_typing_steps() {
        let list = push_recent(&[], "Rase");
        let list = push_recent(&list, "Rasenkante");
        assert_eq!(list, ["Rasenkante"]);
        let list = push_recent(&list, "Pflaster");
        let list = push_recent(&list, "rasenkante");
        assert_eq!(list, ["rasenkante", "Pflaster"]);
        let many: Vec<String> = (0..20).map(|i| format!("Begriff {i:02}x")).collect();
        assert_eq!(push_recent(&many, "Neu").len(), RECENT_MAX);
    }
}
