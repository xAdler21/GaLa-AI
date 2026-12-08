//! Übersicht: Begrüßung, Kennzahlen, fällige Angebote, Wiedervorlagen der nächsten 7 Tage,
//! zuletzt bearbeitete Angebote und Schnellaktionen.

use std::collections::HashSet;

use api_types::client::{ApiError, Dashboard, LvSummary, Reminder, ReminderInput};
use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use leptos::prelude::*;
use leptos::task::spawn_local;
use lv_model::Decimal;
use uuid::Uuid;

use crate::api;
use crate::components::{
    DueBadge, EmptyState, Ic, Icon, LoadError, LvStatusBadge, PageHeader, Skeleton, Stat,
};
use crate::fmt;
use crate::pages::reminders::{ReminderDialog, ReminderItem, toggle_done};
use crate::state::{Ctx, Intent, Route};

/// Höchstens so viele Wiedervorlagen auf der Übersicht, der Rest über „Alle Wiedervorlagen“.
const MAX_REMINDERS: usize = 10;

// --- Reine Logik ------------------------------------------------------------------------------

fn greeting(hour: u32) -> &'static str {
    match hour {
        5..=10 => "Guten Morgen",
        11..=17 => "Guten Tag",
        _ => "Guten Abend",
    }
}

/// „Dienstag, 8. Dezember 2026“
fn long_date(d: NaiveDate) -> String {
    const DAYS: [&str; 7] = [
        "Montag",
        "Dienstag",
        "Mittwoch",
        "Donnerstag",
        "Freitag",
        "Samstag",
        "Sonntag",
    ];
    const MONTHS: [&str; 12] = [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ];
    format!(
        "{}, {}. {} {}",
        DAYS[d.weekday().num_days_from_monday() as usize],
        d.day(),
        MONTHS[d.month0() as usize],
        d.year()
    )
}

/// Auftragsquote beauftragt / (beauftragt + verloren) in ganzen Prozent; ohne Entscheidung keine.
fn win_rate(won: u32, lost: u32) -> Option<Decimal> {
    let decided = u64::from(won) + u64::from(lost);
    (decided > 0).then(|| {
        fmt::round(
            Decimal::from(won) * Decimal::ONE_HUNDRED / Decimal::from(decided),
            0,
        )
    })
}

/// Bepreiste Positionen in Prozent, abgerundet: 100 erst, wenn wirklich alles bepreist ist.
fn priced_pct(priced: u32, positions: u32) -> u32 {
    if positions == 0 {
        return 0;
    }
    (u64::from(priced.min(positions)) * 100 / u64::from(positions)) as u32
}

/// Leerer Betrieb: noch keine Angebote, aktiven Projekte oder Wiedervorlagen.
fn is_fresh(d: &Dashboard) -> bool {
    d.draft_count == 0
        && d.submitted_count == 0
        && d.won_count == 0
        && d.lost_count == 0
        && d.active_projects == 0
        && d.recent.is_empty()
        && d.due_soon.is_empty()
        && d.reminders.is_empty()
}

/// Unterzeile eines Angebots: Nummer, Projekt und Kunde, sonst der Dateiname.
fn offer_sub(s: &LvSummary) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(nr) = &s.offer_nr {
        parts.push(nr.clone());
    }
    if let Some(p) = &s.project {
        parts.push(format!("{} {}", p.nr, p.name));
        if let Some(c) = &p.customer_name {
            parts.push(c.clone());
        }
    }
    if parts.is_empty() {
        s.file_name.clone()
    } else {
        parts.join(" · ")
    }
}

/// Änderungszeitpunkt: „heute, 14:05“, „gestern, 09:12“, sonst relativ bzw. Datum.
fn changed_label(t: DateTime<Utc>, today: NaiveDate) -> String {
    let local = fmt::local(t);
    let rel = fmt::relative(local.date(), today);
    match (local.date() - today).num_days() {
        -1..=0 => format!("{rel}, {}", local.format("%H:%M")),
        _ => rel,
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Lage für den Untertitel: „2 Wiedervorlagen fällig · 1 Abgabetermin überschritten“.
fn day_summary(d: &Dashboard, today: NaiveDate) -> String {
    let due = d
        .reminders
        .iter()
        .filter(|r| r.done_at.is_none() && r.due_date <= today)
        .count();
    let late = d
        .due_soon
        .iter()
        .filter(|s| s.due_at.is_some_and(|t| fmt::local(t).date() < today))
        .count();
    let mut parts = Vec::new();
    if due > 0 {
        parts.push(plural(due, "Wiedervorlage fällig", "Wiedervorlagen fällig"));
    }
    if late > 0 {
        parts.push(plural(
            late,
            "Abgabetermin überschritten",
            "Abgabetermine überschritten",
        ));
    }
    parts.join(" · ")
}

// --- Bausteine --------------------------------------------------------------------------------

/// Kennzahl, die eine Seite öffnet. Der Rahmen macht sie per Tastatur bedienbar (`Stat` selbst
/// reagiert nur auf die Maus).
fn tile(
    ctx: Ctx,
    label: &'static str,
    icon: Ic,
    value: String,
    hint: String,
    route: Route,
) -> impl IntoView {
    let target = route.clone();
    let open = Callback::new(move |_| ctx.go(target.clone()));
    view! {
        <div class="dash-tile" role="button" tabindex="0" title=format!("{} öffnen", route.title())
            on:keydown=move |e| if e.key() == "Enter" || e.key() == " " {
                e.prevent_default();
                ctx.go(route.clone());
            }>
            <Stat label value hint icon on_click=open/>
        </div>
    }
}

/// Kopf einer Karte mit Symbol, Titel, Zusatz und optionaler Zahl.
fn card_head(icon: Ic, title: &'static str, note: &'static str, count: usize) -> impl IntoView {
    view! {
        <div class="card-head">
            <Icon icon=icon size=16/>
            <h2>{title}</h2>
            <span class="faint small">{note}</span>
            {(count > 0).then(|| view! { <span class="badge">{count}</span> })}
        </div>
    }
}

fn card_foot(ctx: Ctx, note: String, label: &'static str, route: Route) -> impl IntoView {
    view! {
        <div class="card-foot row between">
            <span class="faint small">{note}</span>
            <button type="button" class="link" on:click=move |_| ctx.go(route.clone())>
                {label}<Icon icon=Ic::ChevronRight size=14/>
            </button>
        </div>
    }
}

/// Zeile, die per Klick oder Enter das Angebot öffnet.
fn offer_row(ctx: Ctx, id: Uuid, cells: impl IntoView + 'static) -> impl IntoView {
    view! {
        <tr class="click" tabindex="0" title="Angebot öffnen (Enter)"
            on:click=move |_| ctx.go(Route::Offer(id))
            on:keydown=move |e| if e.key() == "Enter" {
                e.prevent_default();
                ctx.go(Route::Offer(id));
            }>
            {cells}
        </tr>
    }
}

fn name_cell(s: &LvSummary) -> impl IntoView + use<> {
    view! {
        <td>
            <div class="cell-title">{s.name.clone()}</div>
            <div class="cell-sub">{offer_sub(s)}</div>
        </td>
    }
}

fn due_card(ctx: Ctx, list: Vec<LvSummary>) -> impl IntoView {
    let n = list.len();
    let body = if list.is_empty() {
        view! {
            <div class="dash-none"><Icon icon=Ic::Check size=16/>"Keine Abgabetermine in den nächsten 14 Tagen."</div>
        }
        .into_any()
    } else {
        view! {
            <div class="table-wrap">
                <table class="data">
                    <thead><tr>
                        <th>"Angebot"</th><th>"Abgabe"</th><th>"Bepreist"</th><th class="num">"Summe netto"</th>
                    </tr></thead>
                    <tbody>
                        {list.into_iter().map(|s| {
                            let pct = priced_pct(s.priced, s.positions);
                            let cells = view! {
                                {name_cell(&s)}
                                <td>{s.due_at.map(|t| view! { <DueBadge due=fmt::local(t).date()/> })}</td>
                                <td>
                                    <div class="dash-progress" title=format!("{} von {} Positionen bepreist", s.priced, s.positions)>
                                        <div class="meter" class:warn=pct < 100><div style=format!("width:{pct}%")></div></div>
                                        <span class="tiny muted">{format!("{}/{}", s.priced, s.positions)}</span>
                                    </div>
                                </td>
                                <td class="num">{fmt::money(s.total)}</td>
                            };
                            offer_row(ctx, s.id, cells)
                        }).collect_view()}
                    </tbody>
                </table>
            </div>
        }
        .into_any()
    };
    view! {
        <div class="card">
            {card_head(Ic::Clock, "Fällige Angebote", "Entwürfe mit Abgabe in 14 Tagen", n)}
            {body}
            {card_foot(ctx, String::new(), "Alle Angebote", Route::Offers)}
        </div>
    }
}

fn recent_card(ctx: Ctx, list: Vec<LvSummary>) -> impl IntoView {
    let today = fmt::today();
    let body = if list.is_empty() {
        view! {
            <div class="dash-none"><Icon icon=Ic::File size=16/>"Noch keine Angebote."</div>
        }
        .into_any()
    } else {
        view! {
            <div class="table-wrap">
                <table class="data">
                    <thead><tr>
                        <th>"Angebot"</th><th>"Status"</th><th>"Geändert"</th><th class="num">"Summe netto"</th>
                    </tr></thead>
                    <tbody>
                        {list.into_iter().map(|s| {
                            let cells = view! {
                                {name_cell(&s)}
                                <td><LvStatusBadge status=s.status/></td>
                                <td class="nowrap muted small" title=fmt::datetime(s.updated_at)>{changed_label(s.updated_at, today)}</td>
                                <td class="num">{fmt::money(s.total)}</td>
                            };
                            offer_row(ctx, s.id, cells)
                        }).collect_view()}
                    </tbody>
                </table>
            </div>
        }
        .into_any()
    };
    view! {
        <div class="card">
            {card_head(Ic::Edit, "Zuletzt bearbeitet", "", 0)}
            {body}
        </div>
    }
}

fn reminders_card(
    ctx: Ctx,
    list: Vec<Reminder>,
    busy: RwSignal<HashSet<Uuid>>,
    on_toggle: Callback<Reminder>,
    on_open: Callback<Reminder>,
    on_new: Callback<()>,
) -> impl IntoView {
    let today = fmt::today();
    let total = list.len();
    let overdue = list
        .iter()
        .filter(|r| r.done_at.is_none() && r.due_date < today)
        .count();
    let body = if list.is_empty() {
        view! {
            <div class="dash-none"><Icon icon=Ic::Check size=16/>"Nichts fällig in den nächsten 7 Tagen."</div>
        }
        .into_any()
    } else {
        view! {
            <div class="rem-list">
                {list.into_iter().take(MAX_REMINDERS).map(|r| {
                    let id = r.id;
                    view! {
                        <ReminderItem r busy=Signal::derive(move || busy.with(|b| b.contains(&id)))
                            on_toggle on_open/>
                    }
                }).collect_view()}
            </div>
        }
        .into_any()
    };
    let more = if total > MAX_REMINDERS {
        plural(total - MAX_REMINDERS, "weitere", "weitere")
    } else {
        String::new()
    };
    view! {
        <div class="card">
            <div class="card-head">
                <Icon icon=Ic::Bell size=16/>
                <h2>"Wiedervorlagen"</h2>
                <span class="faint small">"nächste 7 Tage"</span>
                {(overdue > 0).then(|| view! { <span class="badge danger">{format!("{overdue} überfällig")}</span> })}
                <span class="grow"></span>
                <button type="button" class="icon-btn" title="Neue Wiedervorlage" aria-label="Neue Wiedervorlage"
                    on:click=move |_| on_new.run(())>
                    <Icon icon=Ic::Plus size=16/>
                </button>
            </div>
            {body}
            {card_foot(ctx, more, "Alle Wiedervorlagen", Route::Reminders)}
        </div>
    }
}

fn overview(
    ctx: Ctx,
    d: Dashboard,
    busy: RwSignal<HashSet<Uuid>>,
    on_toggle: Callback<Reminder>,
    on_open: Callback<Reminder>,
    on_new: Callback<()>,
) -> impl IntoView {
    let decided = d.won_count.saturating_add(d.lost_count);
    let rate = win_rate(d.won_count, d.lost_count).map(|p| {
        tile(
            ctx,
            "Auftragsquote",
            Ic::Sparkles,
            fmt::pct(p),
            format!("{} von {decided} entschieden", d.won_count),
            Route::Offers,
        )
    });
    view! {
        <div class="dash-stats">
            {tile(ctx, "Entwürfe", Ic::Edit, d.draft_count.to_string(), fmt::money_short(d.draft_total), Route::Offers)}
            {tile(ctx, "Abgegeben, offen", Ic::File, d.submitted_count.to_string(), fmt::money_short(d.submitted_total), Route::Offers)}
            {tile(ctx, "Beauftragt (12 Monate)", Ic::Check, d.won_count.to_string(), fmt::money_short(d.won_total), Route::Offers)}
            {rate}
            {tile(ctx, "Aktive Projekte", Ic::Folder, d.active_projects.to_string(), "im Auftrag oder in Ausführung".to_string(), Route::Projects)}
        </div>
        <div class="dash-grid">
            <div class="dash-col">
                {due_card(ctx, d.due_soon)}
                {recent_card(ctx, d.recent)}
            </div>
            <div class="dash-col">
                {reminders_card(ctx, d.reminders, busy, on_toggle, on_open, on_new)}
            </div>
        </div>
    }
}

fn step(
    nr: &'static str,
    title: &'static str,
    text: &'static str,
    act: Callback<()>,
) -> impl IntoView {
    view! {
        <button type="button" class="dash-step" on:click=move |_| act.run(())>
            <span class="dash-step-nr">{nr}</span>
            <span class="dash-step-text"><span class="strong">{title}</span><span class="muted small">{text}</span></span>
        </button>
    }
}

/// Einstieg, solange der Betrieb noch leer ist.
fn welcome(ctx: Ctx, on_new: Callback<()>) -> impl IntoView {
    view! {
        <div class="card dash-welcome">
            <EmptyState icon=Ic::Sparkles title="Willkommen bei GaLa-AI"
                text="Noch gibt es keine Angebote, Projekte oder Wiedervorlagen. Sobald die ersten da sind, stehen hier Kennzahlen, fällige Abgaben und Aufgaben. So geht es los:"/>
            <div class="dash-steps">
                {step("1", "Kunden anlegen", "Auftraggeber mit Anschrift und Ansprechpartner.",
                    Callback::new(move |_| ctx.go_with(Route::Customers, Intent::NewCustomer)))}
                {step("2", "Projekt anlegen", "Bauvorhaben mit Baustellenanschrift, dem Kunden zugeordnet.",
                    Callback::new(move |_| ctx.go_with(Route::Projects, Intent::NewProject { customer: None })))}
                {step("3", "Leistungsverzeichnis importieren", "GAEB-Datei einlesen; Preise aus früheren Angeboten werden vorgeschlagen.",
                    Callback::new(move |_| ctx.go_with(Route::Offers, Intent::ImportLv { project: None })))}
            </div>
            <div class="card-foot row">
                <span class="muted small">"Außerdem:"</span>
                <button type="button" class="link" on:click=move |_| ctx.go(Route::Prices)><Icon icon=Ic::Euro size=14/>"Preisauskunft"</button>
                <button type="button" class="link" on:click=move |_| on_new.run(())><Icon icon=Ic::Bell size=14/>"Wiedervorlage anlegen"</button>
                <button type="button" class="link" on:click=move |_| ctx.go(Route::Chat)><Icon icon=Ic::Chat size=14/>"Assistent fragen"</button>
            </div>
        </div>
    }
}

fn loading() -> impl IntoView {
    view! {
        <div class="dash-stats">
            {(0..5).map(|_| view! { <div class="stat dash-sk"><Skeleton rows=2/></div> }).collect_view()}
        </div>
        <div class="dash-grid">
            <div class="card"><Skeleton rows=8/></div>
            <div class="card"><Skeleton rows=5/></div>
        </div>
    }
}

// --- Seite ------------------------------------------------------------------------------------

#[component]
pub fn DashboardPage() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let today = fmt::today();
    let hello = greeting(fmt::local(fmt::now()).hour());
    let data = RwSignal::new(None::<Result<Dashboard, ApiError>>);
    let busy = RwSignal::new(HashSet::<Uuid>::new());
    // Offener Dialog: `Some(None)` neu, `Some(Some(r))` bearbeiten.
    let dialog = RwSignal::new(None::<Option<Reminder>>);
    let generation = StoredValue::new(0u64);

    let load = move || {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        spawn_local(async move {
            let res = api::dashboard().await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
            match res {
                Ok(d) => {
                    data.try_set(Some(Ok(d)));
                }
                // Beim Neuladen bleibt der letzte Stand stehen; dann genügt die Meldung.
                Err(e) if data.try_with_untracked(|d| matches!(d, Some(Ok(_)))) == Some(true) => {
                    ctx.error(&e);
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    data.try_set(Some(Err(e)));
                }
            }
        });
    };
    Effect::new(move |_| {
        ctx.refresh.track();
        load();
    });

    let toggle = Callback::new(move |r: Reminder| {
        if busy.with_untracked(|b| b.contains(&r.id)) {
            return;
        }
        // Laufendes Laden verwerfen, sonst springt der Haken kurz zurück.
        generation.update_value(|g| *g += 1);
        let done_at = r.done_at.is_none().then(fmt::now);
        data.update(|d| {
            if let Some(Ok(d)) = d
                && let Some(x) = d.reminders.iter_mut().find(|x| x.id == r.id)
            {
                x.done_at = done_at;
            }
        });
        toggle_done(ctx, r, busy);
    });
    let open = Callback::new(move |r: Reminder| dialog.set(Some(Some(r))));
    let new = Callback::new(move |_| dialog.set(Some(None)));

    let fresh = Memo::new(move |_| data.with(|d| matches!(d, Some(Ok(d)) if is_fresh(d))));
    let title =
        Signal::derive(
            move || match ctx.user.with(|u| u.as_ref().map(|u| u.username.clone())) {
                Some(name) => format!("{hello}, {name}"),
                None => hello.to_string(),
            },
        );
    let subtitle = Signal::derive(move || {
        let lage = data.with(|d| match d {
            Some(Ok(d)) => day_summary(d, today),
            _ => String::new(),
        });
        if lage.is_empty() {
            long_date(today)
        } else {
            format!("{} · {lage}", long_date(today))
        }
    });

    let content = move || match data.get() {
        None => loading().into_any(),
        Some(Err(e)) => {
            view! { <LoadError message=e.message on_retry=Callback::new(move |_| load())/> }
                .into_any()
        }
        Some(Ok(d)) if is_fresh(&d) => welcome(ctx, new).into_any(),
        Some(Ok(d)) => overview(ctx, d, busy, toggle, open, new).into_any(),
    };

    view! {
        <div class="page dash-page">
            <PageHeader title subtitle>
                {move || (!fresh.get()).then(|| view! {
                    <button class="btn" on:click=move |_| ctx.go_with(Route::Offers, Intent::ImportLv { project: None })>
                        <Icon icon=Ic::Upload size=16/>"LV importieren"
                    </button>
                    <button class="btn secondary" on:click=move |_| ctx.go_with(Route::Customers, Intent::NewCustomer)>
                        <Icon icon=Ic::Users size=16/>"Neuer Kunde"
                    </button>
                    <button class="btn secondary" on:click=move |_| ctx.go_with(Route::Projects, Intent::NewProject { customer: None })>
                        <Icon icon=Ic::Folder size=16/>"Neues Projekt"
                    </button>
                    <button class="btn secondary" on:click=move |_| new.run(())>
                        <Icon icon=Ic::Bell size=16/>"Wiedervorlage"
                    </button>
                    <button class="btn secondary" on:click=move |_| ctx.go(Route::Prices)>
                        <Icon icon=Ic::Euro size=16/>"Preisauskunft"
                    </button>
                })}
                <button class="icon-btn" title="Neu laden" aria-label="Neu laden" on:click=move |_| load()>
                    <Icon icon=Ic::Refresh size=16/>
                </button>
            </PageHeader>
            {content}
            {move || dialog.get().map(|edit| {
                let close = Callback::new(move |_| dialog.set(None));
                view! {
                    <ReminderDialog edit preset=ReminderInput::default() on_close=close
                        on_saved=Callback::new(move |_| dialog.set(None))/>
                }
            })}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use api_types::client::ProjectRef;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn at(d: NaiveDate, h: u32, min: u32) -> DateTime<Utc> {
        d.and_hms_opt(h, min, 0).unwrap().and_utc()
    }

    fn lv(name: &str) -> LvSummary {
        LvSummary {
            id: Uuid::nil(),
            name: name.into(),
            format: "X83".into(),
            file_name: "garten.x83".into(),
            positions: 10,
            priced: 0,
            total: Decimal::ZERO,
            revision: 0,
            created_by: None,
            created_at: DateTime::<Utc>::default(),
            updated_at: DateTime::<Utc>::default(),
            status: Default::default(),
            offer_nr: None,
            project: None,
            due_at: None,
            submitted_at: None,
            discount_pct: Decimal::ZERO,
            notes: String::new(),
        }
    }

    fn rem(due: NaiveDate) -> Reminder {
        Reminder {
            id: Uuid::nil(),
            title: "x".into(),
            due_date: due,
            done_at: None,
            customer_id: None,
            customer_name: None,
            project_id: None,
            project_label: None,
            lv_id: None,
            lv_name: None,
            assigned_to: None,
            assigned_name: None,
            created_by: None,
            created_at: DateTime::<Utc>::default(),
        }
    }

    fn empty() -> Dashboard {
        Dashboard {
            draft_count: 0,
            draft_total: Decimal::ZERO,
            submitted_count: 0,
            submitted_total: Decimal::ZERO,
            won_count: 0,
            won_total: Decimal::ZERO,
            lost_count: 0,
            active_projects: 0,
            due_soon: Vec::new(),
            reminders: Vec::new(),
            recent: Vec::new(),
        }
    }

    #[test]
    fn greeting_and_date() {
        assert_eq!(greeting(7), "Guten Morgen");
        assert_eq!(greeting(12), "Guten Tag");
        assert_eq!(greeting(19), "Guten Abend");
        assert_eq!(greeting(2), "Guten Abend");
        assert_eq!(long_date(day(2026, 12, 8)), "Dienstag, 8. Dezember 2026");
        assert_eq!(long_date(day(2027, 3, 1)), "Montag, 1. März 2027");
    }

    #[test]
    fn rates() {
        assert_eq!(win_rate(0, 0), None);
        assert_eq!(win_rate(2, 1), Some(Decimal::from(67)));
        assert_eq!(win_rate(0, 4), Some(Decimal::ZERO));
        assert_eq!(fmt::pct(win_rate(1, 0).unwrap()), "100 %");
        assert_eq!(priced_pct(0, 0), 0);
        assert_eq!(priced_pct(199, 200), 99);
        assert_eq!(priced_pct(200, 200), 100);
        assert_eq!(priced_pct(5, 3), 100);
    }

    #[test]
    fn fresh_business() {
        let mut d = empty();
        assert!(is_fresh(&d));
        d.active_projects = 1;
        assert!(!is_fresh(&d));
        let mut d = empty();
        d.recent.push(lv("a"));
        assert!(!is_fresh(&d));
    }

    #[test]
    fn offer_lines() {
        let mut s = lv("Außenanlagen");
        assert_eq!(offer_sub(&s), "garten.x83");
        s.offer_nr = Some("A-2026-0007".into());
        s.project = Some(ProjectRef {
            id: Uuid::nil(),
            nr: "P-2026-0003".into(),
            name: "Hof Meier".into(),
            customer_name: Some("Meier, Anna".into()),
        });
        assert_eq!(
            offer_sub(&s),
            "A-2026-0007 · P-2026-0003 Hof Meier · Meier, Anna"
        );
    }

    #[test]
    fn changed_labels() {
        // Außerhalb des Browsers gilt UTC als Ortszeit.
        let today = day(2026, 12, 8);
        assert_eq!(changed_label(at(today, 14, 5), today), "heute, 14:05");
        assert_eq!(
            changed_label(at(day(2026, 12, 7), 9, 12), today),
            "gestern, 09:12"
        );
        assert_eq!(
            changed_label(at(day(2026, 12, 4), 9, 0), today),
            "vor 4 Tagen"
        );
    }

    #[test]
    fn summary_line() {
        let today = day(2026, 12, 8);
        let mut d = empty();
        assert_eq!(day_summary(&d, today), "");
        d.reminders = vec![rem(day(2026, 12, 1)), rem(today), rem(day(2026, 12, 10))];
        let mut late = lv("a");
        late.due_at = Some(at(day(2026, 12, 7), 12, 0));
        let mut soon = lv("b");
        soon.due_at = Some(at(day(2026, 12, 9), 12, 0));
        d.due_soon = vec![late, soon];
        assert_eq!(
            day_summary(&d, today),
            "2 Wiedervorlagen fällig · 1 Abgabetermin überschritten"
        );
    }
}
