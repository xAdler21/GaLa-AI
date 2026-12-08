//! Projekte (Bauvorhaben): Liste mit Suche, Status- und Kundenfilter, Detailseite mit
//! Angeboten und Wiedervorlagen, Dialog zum Anlegen und Bearbeiten.

use std::cmp::Ordering;
use std::sync::Arc;

use api_types::client::{
    ApiError, Customer, LvStatus, LvSummary, Project, ProjectDetail, ProjectInput, ProjectStatus,
    Reminder, ReminderInput, offer_totals,
};
use chrono::NaiveDate;
use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use lv_model::Decimal;
use uuid::Uuid;

use crate::api;
use crate::components::{
    CheckField, DateField, DueBadge, EmptyState, Ic, Icon, KeyValues, LoadError, LvStatusBadge,
    Modal, PageHeader, ProjectStatusBadge, SearchBox, SelectField, Skeleton, TextArea, TextField,
    Tone, copy_to_clipboard,
};
use crate::fmt;
use crate::state::{Ctx, Intent, Route, next_id};

/// Mehr liefert der Server nicht (`LIST_LIMIT` in `apps/coordinator/src/projects.rs`).
const LIST_LIMIT: usize = 1000;

/// Ab so vielen Kunden bekommt die Kundenauswahl im Dialog ein Suchfeld.
const PICKER_SEARCH_FROM: usize = 12;

// --- Reine Logik ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SortKey {
    Nr,
    Name,
    Customer,
    Status,
    City,
    Period,
    Offers,
    Total,
}

/// Spalte und aufsteigend; `None` = Reihenfolge des Servers (zuletzt geändert zuerst).
type Sort = Option<(SortKey, bool)>;

/// Vergleichsschlüssel für deutsche Namen: ohne Groß/klein, Umlaute wie Grundbuchstaben
/// (sonst landet „Özdemir“ hinter „Zimmer“).
fn fold(s: &str) -> String {
    s.to_lowercase()
        .replace('ä', "a")
        .replace('ö', "o")
        .replace('ü', "u")
        .replace('ß', "ss")
}

/// Leere Werte stehen in beiden Richtungen am Ende.
fn cmp_last_none<T: Ord>(a: Option<T>, b: Option<T>, asc: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) if asc => a.cmp(&b),
        (Some(a), Some(b)) => b.cmp(&a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn status_rank(s: ProjectStatus) -> usize {
    ProjectStatus::ALL.iter().position(|x| *x == s).unwrap_or(0)
}

fn sort_projects(list: &mut [Project], key: SortKey, asc: bool) {
    let dir = |o: Ordering| if asc { o } else { o.reverse() };
    let filled = |s: &str| (!s.trim().is_empty()).then(|| fold(s));
    let customer = |p: &Project| p.customer.as_ref().map(|c| fold(&c.name));
    list.sort_by(|a, b| match key {
        SortKey::Nr => dir(a.nr.cmp(&b.nr)),
        SortKey::Name => dir(fold(&a.name).cmp(&fold(&b.name))),
        SortKey::Customer => cmp_last_none(customer(a), customer(b), asc),
        SortKey::Status => dir(status_rank(a.status).cmp(&status_rank(b.status))),
        SortKey::City => cmp_last_none(filled(&a.city), filled(&b.city), asc),
        SortKey::Period => cmp_last_none(
            a.start_date.or(a.end_date),
            b.start_date.or(b.end_date),
            asc,
        ),
        SortKey::Offers => dir(a.offer_count.cmp(&b.offer_count)),
        SortKey::Total => dir(a.offer_total.cmp(&b.offer_total)),
    });
}

/// Sichtbare Zeilen. Der Status wird hier gefiltert statt im Server, damit die Chips für
/// jeden Status zählen können.
fn visible_projects(all: &[Project], status: Option<ProjectStatus>, sort: Sort) -> Vec<Project> {
    let mut v: Vec<Project> = all
        .iter()
        .filter(|p| status.is_none_or(|s| p.status == s))
        .cloned()
        .collect();
    if let Some((key, asc)) = sort {
        sort_projects(&mut v, key, asc);
    }
    v
}

/// Anzahl je Status in der Reihenfolge von `ProjectStatus::ALL`.
fn status_counts(all: &[Project]) -> Vec<usize> {
    ProjectStatus::ALL
        .iter()
        .map(|s| all.iter().filter(|p| p.status == *s).count())
        .collect()
}

/// Anzahl der Angebote und Summe der Angebotssummen.
fn project_totals(list: &[Project]) -> (u32, Decimal) {
    list.iter().fold((0, Decimal::ZERO), |(n, sum), p| {
        (n + p.offer_count, sum + p.offer_total)
    })
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn period_label(start: Option<NaiveDate>, end: Option<NaiveDate>) -> String {
    match (start, end) {
        (Some(s), Some(e)) => format!("{} – {}", fmt::date(s), fmt::date(e)),
        (Some(s), None) => format!("ab {}", fmt::date(s)),
        (None, Some(e)) => format!("bis {}", fmt::date(e)),
        (None, None) => String::new(),
    }
}

/// „morgen“, „in 5 Tagen“, „vor 3 Tagen“; weiter weg „am 02.01.2027“.
fn when(d: NaiveDate, today: NaiveDate) -> String {
    if (d - today).num_days().abs() <= 13 {
        fmt::relative(d, today)
    } else {
        format!("am {}", fmt::date(d))
    }
}

/// Lage des Ausführungszeitraums zu heute, für ein Abzeichen.
fn period_state(
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
    today: NaiveDate,
) -> Option<(Tone, String)> {
    match (start, end) {
        (Some(s), _) if s > today => Some((Tone::Info, format!("beginnt {}", when(s, today)))),
        (_, Some(e)) if e < today => Some((Tone::Neutral, format!("beendet {}", when(e, today)))),
        (Some(_), Some(e)) => Some((Tone::Accent, format!("läuft, endet {}", when(e, today)))),
        (Some(_), None) => Some((Tone::Accent, "läuft".into())),
        (None, Some(e)) => Some((Tone::Neutral, format!("endet {}", when(e, today)))),
        (None, None) => None,
    }
}

/// Dauer in Kalendertagen, Beginn und Ende eingeschlossen.
fn duration_label(start: Option<NaiveDate>, end: Option<NaiveDate>) -> String {
    match (start, end) {
        (Some(s), Some(e)) if e >= s => plural((e - s).num_days() as usize + 1, "Tag", "Tage"),
        _ => String::new(),
    }
}

/// Netto nach Nachlass, gerundet wie die Projektsumme im Server.
fn offer_net(s: &LvSummary) -> Decimal {
    offer_totals(s.total, s.discount_pct, Decimal::ZERO).net_after_discount
}

/// Verlorene und zurückgezogene Angebote zählen nicht zur Projektsumme.
fn counts_in_sum(s: LvStatus) -> bool {
    !matches!(s, LvStatus::Verloren | LvStatus::Zurueckgezogen)
}

/// Summe wie `Project::offer_total`.
fn offers_sum(offers: &[LvSummary]) -> Decimal {
    offers
        .iter()
        .filter(|s| counts_in_sum(s.status))
        .map(offer_net)
        .sum()
}

/// Nicht leere Zeilen der Baustellenanschrift.
fn address_lines(street: &str, zip: &str, city: &str) -> Vec<String> {
    let place = format!("{} {}", zip.trim(), city.trim());
    [street.trim().to_string(), place.trim().to_string()]
        .into_iter()
        .filter(|l| !l.is_empty())
        .collect()
}

/// Alle Suchwörter kommen in Name, Ansprechpartner, Ort oder Nummer vor.
fn customer_matches(c: &Customer, q: &str) -> bool {
    let hay = fold(&format!("{} {} {} {}", c.name, c.contact, c.city, c.nr));
    fold(q).split_whitespace().all(|w| hay.contains(w))
}

fn customer_label(c: &Customer) -> String {
    let mut s = format!("{} (Nr. {})", c.name, c.nr);
    if c.archived {
        s.push_str(" – archiviert");
    }
    s
}

/// Alle Felder unverändert (für PUT, das immer alle Felder schreibt).
fn input_of(p: &Project) -> ProjectInput {
    ProjectInput {
        name: p.name.clone(),
        customer_id: p.customer.as_ref().map(|c| c.id),
        status: p.status,
        street: p.street.clone(),
        zip: p.zip.clone(),
        city: p.city.clone(),
        start_date: p.start_date,
        end_date: p.end_date,
        notes: p.notes.clone(),
        archived: p.archived,
    }
}

/// Prüft wie der Server (`data` in `apps/coordinator/src/projects.rs`) und gibt die
/// bereinigte Eingabe zurück.
fn validate(i: &ProjectInput) -> Result<ProjectInput, String> {
    let line = |field: &str, value: &str, max: usize| {
        let v = value.trim();
        if v.chars().any(char::is_control) {
            return Err(format!(
                "{field}: Zeilenumbrüche und Steuerzeichen sind nicht erlaubt."
            ));
        }
        if v.chars().count() > max {
            return Err(format!("{field}: höchstens {max} Zeichen."));
        }
        Ok(v.to_string())
    };
    let name = line("Bezeichnung", &i.name, 200)?;
    if name.is_empty() {
        return Err("Bitte eine Bezeichnung eingeben.".into());
    }
    if let (Some(s), Some(e)) = (i.start_date, i.end_date)
        && e < s
    {
        return Err("Das Ende der Ausführung liegt vor dem Beginn.".into());
    }
    let notes = i.notes.replace("\r\n", "\n").trim().to_string();
    if notes.chars().count() > 10_000 {
        return Err("Notizen: höchstens 10000 Zeichen.".into());
    }
    Ok(ProjectInput {
        name,
        street: line("Straße", &i.street, 200)?,
        zip: line("PLZ", &i.zip, 10)?,
        city: line("Ort", &i.city, 100)?,
        notes,
        ..i.clone()
    })
}

/// Fehler, die `Ctx::handle_error` zentral behandelt (Anmeldung, Wartung, Einrichtung).
fn is_session_error(e: &ApiError) -> bool {
    matches!(
        e.code.as_str(),
        "unauthorized" | "maintenance" | "no_server"
    )
}

fn loaded(d: &Option<Result<ProjectDetail, ApiError>>) -> Option<&ProjectDetail> {
    d.as_ref()?.as_ref().ok()
}

/// Tabellenzeile per Enter öffnen.
fn on_enter(e: &ev::KeyboardEvent, f: impl Fn()) {
    if e.key() == "Enter" {
        e.prevent_default();
        f();
    }
}

// --- Liste ---------------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
enum ListState {
    Loading,
    Failed(String),
    /// Noch gar keine Projekte (ohne Filter).
    Nothing,
    /// Filter ergibt keine Treffer.
    NoMatch,
    Table,
}

#[component]
pub fn ProjectsPage() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let q = RwSignal::new(String::new());
    let status = RwSignal::new(None::<ProjectStatus>);
    let customer = RwSignal::new(None::<Uuid>);
    let archived = RwSignal::new(false);
    let sort = RwSignal::new(None::<(SortKey, bool)>);
    // Neu einhängen leert das Suchfeld (es hält seinen Text selbst).
    let search_key = RwSignal::new(0u32);
    let data = RwSignal::new(None::<Result<Vec<Project>, ApiError>>);
    let customers = RwSignal::new(Vec::<Customer>::new());
    // Offener Dialog „Neues Projekt“ mit vorbelegtem Kunden.
    let dialog = RwSignal::new(None::<Option<Uuid>>);

    let generation = StoredValue::new(0u64);
    let load = move || {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        let (text, cust, arch) = (
            q.get_untracked(),
            customer.get_untracked(),
            archived.get_untracked(),
        );
        spawn_local(async move {
            let r = api::projects(&text, None, cust, arch).await;
            // Veraltete Antwort (schneller getippt, Seite verlassen) verwerfen.
            if generation.try_get_value() != Some(mine) {
                return;
            }
            if let Err(e) = &r {
                ctx.handle_error(e);
            }
            data.try_set(Some(r));
        });
    };
    Effect::new(move |_| {
        ctx.refresh.track();
        q.track();
        customer.track();
        archived.track();
        load();
    });

    spawn_local(async move {
        if let Ok(list) = api::customers("", true).await {
            customers.try_set(list);
        }
    });

    // Auftrag aus der Palette, beim Öffnen und solange die Seite offen ist. Der erste Lauf
    // des Effects übernimmt den Auftrag, mit dem die Seite geöffnet wurde.
    Effect::new(move |_| {
        if let Some(Intent::NewProject { customer: c }) = ctx.intent.get() {
            ctx.intent.set(None);
            // Ein offener Dialog behält seine Eingaben.
            if dialog.get_untracked().is_none() {
                dialog.set(Some(c));
            }
        }
    });

    let filtered =
        move || !q.get().trim().is_empty() || status.get().is_some() || customer.get().is_some();
    let reset = move || {
        q.set(String::new());
        search_key.update(|k| *k += 1);
        status.set(None);
        customer.set(None);
        archived.set(false);
    };

    let rows = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(all)) => visible_projects(all, status.get(), sort.get()),
            _ => Vec::new(),
        })
    });
    let counts = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(all)) => (all.len(), status_counts(all)),
            _ => (0, vec![0; ProjectStatus::ALL.len()]),
        })
    });
    let state = Memo::new(move |_| {
        data.with(|d| match d {
            None => ListState::Loading,
            Some(Err(e)) => ListState::Failed(e.message.clone()),
            Some(Ok(all)) if all.is_empty() && !filtered() && !archived.get() => ListState::Nothing,
            Some(Ok(_)) if rows.with(Vec::is_empty) => ListState::NoMatch,
            Some(Ok(_)) => ListState::Table,
        })
    });
    let subtitle = Signal::derive(move || {
        if state.get() != ListState::Table {
            return "Bauvorhaben mit Baustelle, Zeitraum und Angeboten".to_string();
        }
        rows.with(|r| {
            let (_, sum) = project_totals(r);
            format!(
                "{} · Angebotssumme {}",
                plural(r.len(), "Projekt", "Projekte"),
                fmt::money(sum)
            )
        })
    });

    let chip = move |s: Option<ProjectStatus>, label: &'static str| {
        let count = move || {
            counts.with(|(all, per)| match s {
                None => *all,
                Some(s) => per[status_rank(s)],
            })
        };
        view! {
            <button class="chip" class:active=move || status.get() == s
                aria-pressed=move || (status.get() == s).to_string()
                on:click=move |_| status.set(s)>
                {label}<span class="count">{count}</span>
            </button>
        }
    };

    let on_saved = Callback::new(move |p: Project| {
        dialog.set(None);
        ctx.ok(format!("Projekt {} angelegt", p.nr));
        ctx.go(Route::Project(p.id));
    });

    view! {
        <div class="page">
            <PageHeader title="Projekte".to_string() subtitle=subtitle>
                <button class="btn" on:click=move |_| dialog.set(Some(customer.get_untracked()))>
                    <Icon icon=Ic::Plus size=16/>"Neues Projekt"
                </button>
            </PageHeader>

            <div class="toolbar prj-toolbar">
                {move || {
                    search_key.track();
                    view! { <SearchBox value=q placeholder="Nummer, Bezeichnung, Ort oder Kunde …"/> }
                }}
                <select class="prj-filter-customer" aria-label="Nach Kunde filtern" title="Nach Kunde filtern"
                    prop:value=move || customer.get().map(|u| u.to_string()).unwrap_or_default()
                    on:change=move |e| customer.set(Uuid::parse_str(&event_target_value(&e)).ok())>
                    <option value="">"Alle Kunden"</option>
                    {move || customers.get().into_iter().map(|c| {
                        let selected = customer.get_untracked() == Some(c.id);
                        view! { <option value=c.id.to_string() selected=selected>{customer_label(&c)}</option> }
                    }).collect_view()}
                </select>
                <CheckField label="Archivierte zeigen" value=archived/>
                {move || (filtered() || archived.get()).then(|| view! {
                    <button class="btn ghost sm" on:click=move |_| reset()>
                        <Icon icon=Ic::X size=14/>"Filter zurücksetzen"
                    </button>
                })}
            </div>
            <div class="chips prj-chips" role="group" aria-label="Nach Status filtern">
                {chip(None, "Alle")}
                {ProjectStatus::ALL.iter().map(|s| chip(Some(*s), s.label())).collect_view()}
            </div>

            {move || match state.get() {
                ListState::Loading => view! { <div class="table-wrap"><Skeleton rows=8/></div> }.into_any(),
                ListState::Failed(m) => view! {
                    <LoadError message=m on_retry=Callback::new(move |_| load())/>
                }.into_any(),
                ListState::Nothing => view! {
                    <div class="card">
                        <EmptyState icon=Ic::Folder title="Noch keine Projekte"
                            text="Ein Projekt fasst die Angebote, Wiedervorlagen und die Baustelle eines Bauvorhabens zusammen.">
                            <button class="btn" on:click=move |_| dialog.set(Some(None))>
                                <Icon icon=Ic::Plus size=16/>"Erstes Projekt anlegen"
                            </button>
                        </EmptyState>
                    </div>
                }.into_any(),
                ListState::NoMatch => view! {
                    <div class="card">
                        <EmptyState icon=Ic::Search title="Keine passenden Projekte"
                            text="Mit den gewählten Filtern wurde nichts gefunden.">
                            <button class="btn secondary" on:click=move |_| reset()>"Filter zurücksetzen"</button>
                        </EmptyState>
                    </div>
                }.into_any(),
                ListState::Table => view! { <ProjectTable rows sort/> }.into_any(),
            }}
            {move || data.with(|d| matches!(d, Some(Ok(all)) if all.len() >= LIST_LIMIT)).then(|| view! {
                <p class="small faint prj-limit">
                    {format!("Es werden höchstens {LIST_LIMIT} Projekte angezeigt. Bitte die Suche eingrenzen.")}
                </p>
            })}

            {move || dialog.get().map(|c| view! {
                <ProjectDialog project=None customer=c
                    on_close=Callback::new(move |_| dialog.set(None)) on_saved/>
            })}
        </div>
    }
}

/// Spaltenkopf zum Sortieren: aufsteigend, absteigend, dann wieder Server-Reihenfolge.
fn sort_th(sort: RwSignal<Sort>, key: SortKey, label: &'static str, num: bool) -> impl IntoView {
    let dir = move || sort.get().filter(|(k, _)| *k == key).map(|(_, asc)| asc);
    let toggle = move || {
        sort.update(|s| {
            *s = match *s {
                Some((k, true)) if k == key => Some((key, false)),
                Some((k, false)) if k == key => None,
                _ => Some((key, true)),
            }
        })
    };
    view! {
        <th class=if num { "sortable num" } else { "sortable" } tabindex="0"
            title="Sortieren"
            aria-sort=move || match dir() {
                Some(true) => "ascending",
                Some(false) => "descending",
                None => "none",
            }
            on:click=move |_| toggle()
            on:keydown=move |e| if e.key() == "Enter" || e.key() == " " {
                e.prevent_default();
                toggle();
            }>
            {label}
            <span class="prj-sort" class:asc=move || dir() == Some(true) class:off=move || dir().is_none()>
                <Icon icon=Ic::ChevronDown size=12/>
            </span>
        </th>
    }
}

#[component]
fn ProjectTable(rows: Memo<Vec<Project>>, sort: RwSignal<Sort>) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    view! {
        <div class="table-wrap">
            <table class="data prj-table">
                <thead><tr>
                    {sort_th(sort, SortKey::Nr, "Nr.", false)}
                    {sort_th(sort, SortKey::Name, "Bezeichnung", false)}
                    {sort_th(sort, SortKey::Customer, "Kunde", false)}
                    {sort_th(sort, SortKey::Status, "Status", false)}
                    {sort_th(sort, SortKey::City, "Ort", false)}
                    {sort_th(sort, SortKey::Period, "Zeitraum", false)}
                    {sort_th(sort, SortKey::Offers, "Angebote", true)}
                    {sort_th(sort, SortKey::Total, "Angebotssumme", true)}
                </tr></thead>
                <tbody>
                    {move || rows.get().into_iter().map(|p| project_row(ctx, p)).collect_view()}
                </tbody>
                {move || rows.with(|r| {
                    let (offers, sum) = project_totals(r);
                    (r.len() > 1).then(|| view! {
                        <tfoot><tr>
                            <td colspan="6">{plural(r.len(), "Projekt", "Projekte")}</td>
                            <td class="num">{offers}</td>
                            <td class="num">{fmt::money(sum)}</td>
                        </tr></tfoot>
                    })
                })}
            </table>
        </div>
    }
}

fn project_row(ctx: Ctx, p: Project) -> impl IntoView {
    let id = p.id;
    let open = move || ctx.go(Route::Project(id));
    let place = format!("{} {}", p.zip, p.city).trim().to_string();
    let period = period_label(p.start_date, p.end_date);
    view! {
        <tr class=if p.archived { "click prj-archived" } else { "click" } tabindex="0"
            on:click=move |_| open()
            on:keydown=move |e| on_enter(&e, open)>
            <td class="mono nowrap">{p.nr}</td>
            <td>
                <div class="cell-title">{p.name}</div>
                {p.archived.then(|| view! { <span class="badge">"Archiviert"</span> })}
            </td>
            <td>{match p.customer {
                Some(c) => view! { <span>{c.name}</span> }.into_any(),
                None => view! { <span class="faint">"–"</span> }.into_any(),
            }}</td>
            <td><ProjectStatusBadge status=p.status/></td>
            <td>
                <div>{place}</div>
                {(!p.street.is_empty()).then(|| view! { <div class="cell-sub">{p.street}</div> })}
            </td>
            <td class="nowrap">{period}</td>
            <td class="num">{p.offer_count}</td>
            <td class="num">{if p.offer_count == 0 { "–".to_string() } else { fmt::money(p.offer_total) }}</td>
        </tr>
    }
}

// --- Dialog --------------------------------------------------------------------------------

/// Projekt anlegen (`project` = `None`) oder bearbeiten.
#[component]
fn ProjectDialog(
    project: Option<Project>,
    /// Vorbelegter Kunde für ein neues Projekt.
    customer: Option<Uuid>,
    on_close: Callback<()>,
    on_saved: Callback<Project>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let id = project.as_ref().map(|p| p.id);
    let initial = project.as_ref().map(input_of).unwrap_or(ProjectInput {
        customer_id: customer,
        ..Default::default()
    });
    // Anzeige, falls der Kunde (noch) nicht in der geladenen Liste steht.
    let known = project.as_ref().and_then(|p| p.customer.clone());

    let name = RwSignal::new(initial.name.clone());
    let customer_sel = RwSignal::new(
        initial
            .customer_id
            .map(|u| u.to_string())
            .unwrap_or_default(),
    );
    let status = RwSignal::new(initial.status.as_str().to_string());
    let street = RwSignal::new(initial.street.clone());
    let zip = RwSignal::new(initial.zip.clone());
    let city = RwSignal::new(initial.city.clone());
    let start = RwSignal::new(initial.start_date);
    let end = RwSignal::new(initial.end_date);
    let notes = RwSignal::new(initial.notes.clone());
    let archived = initial.archived;

    let build = move || ProjectInput {
        name: name.get(),
        customer_id: Uuid::parse_str(&customer_sel.get()).ok(),
        status: ProjectStatus::parse(&status.get()).unwrap_or_default(),
        street: street.get(),
        zip: zip.get(),
        city: city.get(),
        start_date: start.get(),
        end_date: end.get(),
        notes: notes.get(),
        archived,
    };
    let changed = Memo::new(move |_| build() != initial);
    Effect::new(move |_| ctx.dirty.set(changed.get()));
    on_cleanup(move || ctx.dirty.set(false));

    let customers = RwSignal::new(None::<Vec<Customer>>);
    spawn_local(async move {
        match api::customers("", true).await {
            Ok(list) => {
                customers.try_set(Some(list));
            }
            Err(e) => ctx.error(&e),
        }
    });
    let cust_q = RwSignal::new(String::new());
    let many = move || customers.with(|c| c.as_ref().is_some_and(|c| c.len() > PICKER_SEARCH_FROM));
    let options = Signal::derive(move || {
        let sel = customer_sel.get();
        let q = cust_q.get();
        let mut opts = vec![(String::new(), "– kein Kunde –".to_string())];
        customers.with(|cs| {
            for c in cs.iter().flatten() {
                let v = c.id.to_string();
                // Archivierte nur, wenn schon gewählt.
                if v == sel || (!c.archived && customer_matches(c, &q)) {
                    opts.push((v, customer_label(c)));
                }
            }
        });
        if !sel.is_empty() && !opts.iter().any(|(v, _)| *v == sel) {
            let label = known
                .as_ref()
                .filter(|k| k.id.to_string() == sel)
                .map(|k| format!("{} (Nr. {})", k.name, k.nr))
                .unwrap_or_else(|| "Kunde wird geladen …".into());
            opts.push((sel, label));
        }
        opts
    });
    // Enter im Suchfeld wählt den ersten Treffer, statt den Dialog abzuschicken.
    let pick_first = move |e: ev::KeyboardEvent| {
        if e.key() != "Enter" {
            return;
        }
        e.prevent_default();
        let q = event_target_value(&e);
        let hit = customers.with_untracked(|cs| {
            cs.iter()
                .flatten()
                .find(|c| !c.archived && customer_matches(c, &q))
                .map(|c| c.id.to_string())
        });
        if let Some(v) = hit {
            customer_sel.set(v);
        }
    };
    let status_options: Vec<(String, String)> = ProjectStatus::ALL
        .iter()
        .map(|s| (s.as_str().to_string(), s.label().to_string()))
        .collect();
    let end_before_start = move || matches!((start.get(), end.get()), (Some(s), Some(e)) if e < s);

    let saving = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let submit = move |e: ev::SubmitEvent| {
        e.prevent_default();
        if saving.get_untracked() {
            return;
        }
        let input = match validate(&untrack(build)) {
            Ok(i) => i,
            Err(m) => {
                error.set(Some(m));
                return;
            }
        };
        error.set(None);
        saving.set(true);
        spawn_local(async move {
            let r = match id {
                Some(id) => api::project_update(id, &input).await,
                None => api::project_create(&input).await,
            };
            if saving.try_set(false).is_some() {
                return; // Dialog schon geschlossen
            }
            match r {
                Ok(p) => {
                    ctx.dirty.set(false);
                    on_saved.run(p);
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    if !is_session_error(&e) {
                        error.set(Some(e.message));
                    }
                }
            }
        });
    };
    let close = Callback::new(move |_| {
        if changed.get_untracked() {
            ctx.confirm(
                "Änderungen verwerfen?",
                "Die Eingaben in diesem Dialog sind noch nicht gespeichert.",
                "Verwerfen",
                true,
                move || on_close.run(()),
            );
        } else {
            on_close.run(());
        }
    });

    let form_id = format!("prj-form-{}", next_id());
    let footer_form = form_id.clone();
    let footer: ChildrenFn = Arc::new(move || {
        view! {
            <button type="button" class="btn ghost" on:click=move |_| close.run(())>"Abbrechen"</button>
            <button type="submit" class="btn" form=footer_form.clone() disabled=move || saving.get()>
                {move || saving.get().then(|| view! { <span class="spinner"></span> })}
                {if id.is_some() { "Speichern" } else { "Projekt anlegen" }}
            </button>
        }
        .into_any()
    });
    let title = if id.is_some() {
        "Projekt bearbeiten"
    } else {
        "Neues Projekt"
    };
    view! {
        <Modal title=title.to_string() on_close=close footer=footer>
            <form id=form_id class="form-grid" on:submit=submit novalidate>
                {move || error.get().map(|m| view! { <div class="msg err span-2" role="alert">{m}</div> })}
                <div class="span-2">
                    <TextField label="Bezeichnung" value=name required=true autofocus=true maxlength=200
                        placeholder="z. B. Gartenanlage Familie Huber"/>
                </div>
                <div class="span-2 prj-picker" class:prj-picker-search=many>
                    <SelectField label="Kunde" value=customer_sel options=options/>
                    {move || many().then(|| view! {
                        <div class="prj-picker-find" on:keydown=pick_first>
                            <SearchBox value=cust_q placeholder="Kunde suchen …"/>
                        </div>
                    })}
                </div>
                <SelectField label="Status" value=status options=status_options/>
                <div class="prj-dates">
                    <DateField label="Beginn" value=start/>
                    <DateField label="Ende" value=end/>
                </div>
                {move || end_before_start().then(|| view! {
                    <div class="msg warn span-2">"Das Ende liegt vor dem Beginn."</div>
                })}
                <div class="section-title span-2 prj-section">"Baustelle"</div>
                <div class="span-2">
                    <TextField label="Straße" value=street maxlength=200/>
                </div>
                <div class="span-2 prj-zip-city">
                    <TextField label="PLZ" value=zip maxlength=10/>
                    <TextField label="Ort" value=city maxlength=100/>
                </div>
                <div class="span-2">
                    <TextArea label="Notizen" value=notes rows=4
                        placeholder="Zufahrt, Ansprechpartner vor Ort, Besonderheiten …"/>
                </div>
            </form>
        </Modal>
    }
}

// --- Detail --------------------------------------------------------------------------------

#[component]
pub fn ProjectPage(id: Uuid) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let detail = RwSignal::new(None::<Result<ProjectDetail, ApiError>>);

    let generation = StoredValue::new(0u64);
    let load = move || {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        spawn_local(async move {
            let r = api::project(id).await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
            match r {
                Ok(d) => {
                    ctx.crumb.set(Some(d.project.name.clone()));
                    detail.try_set(Some(Ok(d)));
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    // Neuladen nach einer Änderung scheitert: Stand behalten statt die Seite
                    // zu leeren (außer das Projekt ist weg).
                    let keep = detail.with_untracked(|d| loaded(d).is_some());
                    if !keep || e.code == "not_found" {
                        detail.try_set(Some(Err(e)));
                    }
                }
            }
        });
    };
    Effect::new(move |_| {
        ctx.refresh.track();
        load();
    });

    let state = Memo::new(move |_| {
        detail.with(|d| {
            d.as_ref()
                .map(|r| r.as_ref().map(|_| ()).map_err(Clone::clone))
        })
    });
    let project = Memo::new(move |_| detail.with(|d| loaded(d).map(|d| d.project.clone())));
    let offers = Memo::new(move |_| {
        detail.with(|d| loaded(d).map(|d| d.offers.clone()).unwrap_or_default())
    });
    let open_reminders = Memo::new(move |_| {
        detail.with(|d| {
            loaded(d)
                .map(|d| {
                    d.reminders
                        .iter()
                        .filter(|r| r.done_at.is_none())
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });
    let done_reminders = Memo::new(move |_| {
        detail.with(|d| {
            loaded(d).map_or(0, |d| {
                d.reminders.iter().filter(|r| r.done_at.is_some()).count()
            })
        })
    });
    let archived = move || project.with(|p| p.as_ref().is_some_and(|p| p.archived));

    let editing = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let status_ref = NodeRef::<html::Select>::new();
    // Auswahl an den gespeicherten Stand angleichen (nach Neuladen oder fehlgeschlagenem
    // Speichern).
    let sync_status = move || {
        if let (Some(el), Some(p)) = (status_ref.get_untracked(), project.get_untracked()) {
            el.set_value(p.status.as_str());
        }
    };
    Effect::new(move |_| {
        status_ref.track();
        project.track();
        sync_status();
    });

    // Speichert per PUT mit allen Feldern.
    let save = move |input: ProjectInput, msg: &'static str| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let r = api::project_update(id, &input).await;
            if busy.try_set(false).is_some() {
                return; // Seite schon verlassen
            }
            match r {
                Ok(p) => {
                    ctx.crumb.set(Some(p.name.clone()));
                    detail.update(|d| {
                        if let Some(Ok(d)) = d {
                            d.project = p;
                        }
                    });
                    ctx.ok(msg);
                }
                Err(e) => {
                    ctx.error(&e);
                    sync_status();
                }
            }
        });
    };
    let change_status = move |e: ev::Event| {
        let Some(s) = ProjectStatus::parse(&event_target_value(&e)) else {
            return;
        };
        let Some(p) = project.get_untracked() else {
            return;
        };
        if p.status != s {
            save(
                ProjectInput {
                    status: s,
                    ..input_of(&p)
                },
                "Status geändert",
            );
        }
    };
    let toggle_archive = move || {
        let Some(p) = project.get_untracked() else {
            return;
        };
        let msg = if p.archived {
            "Projekt wiederhergestellt"
        } else {
            "Projekt archiviert"
        };
        save(
            ProjectInput {
                archived: !p.archived,
                ..input_of(&p)
            },
            msg,
        );
    };
    let offer_archive = move |message: String| {
        if archived() {
            ctx.info(message);
        } else {
            ctx.confirm(
                "Projekt lässt sich nicht löschen",
                message,
                "Archivieren",
                false,
                toggle_archive,
            );
        }
    };
    let delete_now = move |had_reminders: bool| {
        spawn_local(async move {
            match api::project_delete(id).await {
                Ok(()) => {
                    ctx.ok("Projekt gelöscht");
                    ctx.go(Route::Projects);
                    if had_reminders {
                        ctx.bump();
                    }
                }
                // Inzwischen ist ein Angebot dazugekommen.
                Err(e) if e.code == "in_use" => {
                    if busy.try_get_untracked().is_some() {
                        offer_archive(e.message);
                    }
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let remove = move || {
        let Some(p) = project.get_untracked() else {
            return;
        };
        let n_offers = offers.with_untracked(Vec::len);
        if n_offers > 0 {
            offer_archive(format!(
                "„{}“ hat noch {} und lässt sich deshalb nicht löschen. Archivierte Projekte \
                 verschwinden aus der Liste, bleiben aber mit allen Angeboten erhalten.",
                p.name,
                plural(n_offers, "Angebot", "Angebote")
            ));
            return;
        }
        let n_rem = detail.with_untracked(|d| loaded(d).map_or(0, |d| d.reminders.len()));
        let extra = if n_rem > 0 {
            format!(
                " Seine {} werden mitgelöscht.",
                plural(n_rem, "Wiedervorlage", "Wiedervorlagen")
            )
        } else {
            String::new()
        };
        ctx.confirm(
            "Projekt löschen?",
            format!(
                "„{} {}“ wird endgültig gelöscht.{extra} Das lässt sich nicht rückgängig machen.",
                p.nr, p.name
            ),
            "Löschen",
            true,
            move || delete_now(n_rem > 0),
        );
    };

    let rem_busy = RwSignal::new(Vec::<Uuid>::new());
    let finish = move |r: Reminder| {
        if rem_busy.with_untracked(|b| b.contains(&r.id)) {
            return;
        }
        rem_busy.update(|b| b.push(r.id));
        let input = ReminderInput {
            title: r.title.clone(),
            due_date: r.due_date,
            customer_id: r.customer_id,
            project_id: r.project_id,
            lv_id: r.lv_id,
            assigned_to: r.assigned_to,
            done: true,
        };
        spawn_local(async move {
            let res = api::reminder_update(r.id, &input).await;
            if rem_busy.try_update(|b| b.retain(|x| *x != r.id)).is_none() {
                return; // Seite schon verlassen
            }
            match res {
                Ok(updated) => {
                    ctx.ok(format!("Erledigt: {}", updated.title));
                    detail.update(|d| {
                        if let Some(Ok(d)) = d
                            && let Some(x) = d.reminders.iter_mut().find(|x| x.id == updated.id)
                        {
                            *x = updated;
                        }
                    });
                    ctx.bump();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let import_lv = move || ctx.go_with(Route::Offers, Intent::ImportLv { project: Some(id) });
    let new_reminder = move || {
        let customer =
            project.with_untracked(|p| p.as_ref().and_then(|p| p.customer.as_ref().map(|c| c.id)));
        ctx.go_with(
            Route::Reminders,
            Intent::NewReminder {
                customer,
                project: Some(id),
                lv: None,
            },
        );
    };

    let on_saved = Callback::new(move |p: Project| {
        editing.set(false);
        ctx.crumb.set(Some(p.name.clone()));
        detail.update(|d| {
            if let Some(Ok(d)) = d {
                d.project = p;
            }
        });
        ctx.ok("Projekt gespeichert");
    });

    let header = move || {
        let initial = project.get_untracked().map(|p| p.status);
        view! {
            <div class="page-header">
                {move || project.get().map(|p| view! {
                    <div class="page-title">
                        <div class="eyebrow">
                            <Icon icon=Ic::Folder size=14/><span class="mono">{p.nr.clone()}</span>
                            {p.archived.then(|| view! { <span class="badge">"Archiviert"</span> })}
                        </div>
                        <h1 class="prj-title">{p.name.clone()}<ProjectStatusBadge status=p.status/></h1>
                        <p class="muted small">{format!("Zuletzt geändert am {}", fmt::datetime(p.updated_at))}</p>
                    </div>
                })}
                <div class="page-actions">
                    <select class="prj-status-select" node_ref=status_ref
                        aria-label="Status des Projekts" title="Status ändern" on:change=change_status>
                        {ProjectStatus::ALL.iter().map(|s| view! {
                            <option value=s.as_str() selected=initial == Some(*s)>{s.label()}</option>
                        }).collect_view()}
                    </select>
                    <button class="btn secondary" on:click=move |_| editing.set(true)>
                        <Icon icon=Ic::Edit size=16/>"Bearbeiten"
                    </button>
                    <button class="btn secondary" on:click=move |_| toggle_archive()>
                        <Icon icon=Ic::Archive size=16/>
                        {move || if archived() { "Wiederherstellen" } else { "Archivieren" }}
                    </button>
                    <button class="btn danger" on:click=move |_| remove()>
                        <Icon icon=Ic::Trash size=16/>"Löschen"
                    </button>
                </div>
            </div>
        }
    };

    let cards = move || {
        project.get().map(|p| {
            let address = address_lines(&p.street, &p.zip, &p.city);
            let copy_text = address.join(", ");
            let period = period_state(p.start_date, p.end_date, fmt::today());
            let has_period = p.start_date.is_some() || p.end_date.is_some();
            view! {
                {p.archived.then(|| view! {
                    <div class="callout prj-callout">
                        <Icon icon=Ic::Archive size=18/>
                        <span class="grow">"Dieses Projekt ist archiviert und erscheint nicht mehr in der Projektliste."</span>
                        <button class="btn secondary sm" on:click=move |_| toggle_archive()>"Wiederherstellen"</button>
                    </div>
                })}
                <div class="grid-4 prj-cards">
                    <div class="card">
                        <div class="card-head"><Icon icon=Ic::Users size=16/><h3>"Kunde"</h3></div>
                        <div class="card-body">
                            {match p.customer.clone() {
                                Some(c) => view! {
                                    <button class="link prj-big" title="Kunde öffnen"
                                        on:click=move |_| ctx.go(Route::Customer(c.id))>{c.name}</button>
                                    <div class="small muted">{format!("Kundennummer {}", c.nr)}</div>
                                }.into_any(),
                                None => view! {
                                    <p class="muted">"Kein Kunde zugeordnet."</p>
                                    <button class="link" on:click=move |_| editing.set(true)>"Kunde zuordnen"</button>
                                }.into_any(),
                            }}
                        </div>
                    </div>
                    <div class="card">
                        <div class="card-head">
                            <Icon icon=Ic::MapPin size=16/><h3>"Baustelle"</h3>
                            {(!address.is_empty()).then(|| view! {
                                <button class="icon-btn right" title="Anschrift kopieren" aria-label="Anschrift kopieren"
                                    on:click=move |_| if copy_to_clipboard(&copy_text) {
                                        ctx.ok("Anschrift kopiert");
                                    } else {
                                        ctx.info("Kopieren ist hier nicht möglich.");
                                    }>
                                    <Icon icon=Ic::Copy size=16/>
                                </button>
                            })}
                        </div>
                        <div class="card-body">
                            {if address.is_empty() {
                                view! {
                                    <p class="muted">"Keine Anschrift hinterlegt."</p>
                                    <button class="link" on:click=move |_| editing.set(true)>"Anschrift eintragen"</button>
                                }.into_any()
                            } else {
                                address.into_iter().map(|l| view! { <div>{l}</div> }).collect_view().into_any()
                            }}
                        </div>
                    </div>
                    <div class="card">
                        <div class="card-head">
                            <Icon icon=Ic::Calendar size=16/><h3>"Zeitraum"</h3>
                            {period.map(|(tone, label)| view! { <span class=format!("{} right", tone.class())>{label}</span> })}
                        </div>
                        <div class="card-body">
                            {if has_period {
                                view! {
                                    <KeyValues items=vec![
                                        ("Beginn", p.start_date.map(fmt::date).unwrap_or_else(|| "offen".into())),
                                        ("Ende", p.end_date.map(fmt::date).unwrap_or_else(|| "offen".into())),
                                        ("Dauer", duration_label(p.start_date, p.end_date)),
                                    ]/>
                                }.into_any()
                            } else {
                                view! {
                                    <p class="muted">"Noch kein Zeitraum geplant."</p>
                                    <button class="link" on:click=move |_| editing.set(true)>"Zeitraum eintragen"</button>
                                }.into_any()
                            }}
                        </div>
                    </div>
                    <div class="card">
                        <div class="card-head"><Icon icon=Ic::File size=16/><h3>"Notizen"</h3></div>
                        <div class="card-body">
                            {if p.notes.trim().is_empty() {
                                view! { <p class="muted">"Keine Notizen."</p> }.into_any()
                            } else {
                                view! { <div class="prj-notes">{p.notes.clone()}</div> }.into_any()
                            }}
                        </div>
                    </div>
                </div>
            }
        })
    };

    let offers_card = move || {
        view! {
            <div class="card">
                <div class="card-head">
                    <Icon icon=Ic::File size=16/><h3>"Angebote"</h3>
                    {move || offers.with(|o| (!o.is_empty()).then(|| view! { <span class="badge">{o.len()}</span> }))}
                    <button class="btn secondary sm right" on:click=move |_| import_lv()>
                        <Icon icon=Ic::Upload size=14/>"LV importieren"
                    </button>
                </div>
                {move || {
                    let list = offers.get();
                    if list.is_empty() {
                        view! {
                            <EmptyState icon=Ic::File title="Noch keine Angebote"
                                text="Importieren Sie das Leistungsverzeichnis (GAEB) der Ausschreibung, es wird gleich diesem Projekt zugeordnet.">
                                <button class="btn" on:click=move |_| import_lv()>
                                    <Icon icon=Ic::Upload size=16/>"LV importieren"
                                </button>
                            </EmptyState>
                        }.into_any()
                    } else {
                        offers_table(ctx, list).into_any()
                    }
                }}
            </div>
        }
    };

    let reminders_card = move || {
        view! {
            <div class="card">
                <div class="card-head">
                    <Icon icon=Ic::Bell size=16/><h3>"Wiedervorlagen"</h3>
                    {move || open_reminders.with(|r| (!r.is_empty()).then(|| view! { <span class="badge">{r.len()}</span> }))}
                    <button class="btn secondary sm right" on:click=move |_| new_reminder()>
                        <Icon icon=Ic::Plus size=14/>"Wiedervorlage"
                    </button>
                </div>
                {move || {
                    let list = open_reminders.get();
                    if list.is_empty() {
                        view! { <div class="card-body"><p class="muted small prj-quiet">"Keine offenen Wiedervorlagen."</p></div> }.into_any()
                    } else {
                        view! {
                            <ul class="prj-rem-list">
                                {list.into_iter().map(|r| {
                                    let rid = r.id;
                                    let aria = format!("Abhaken: {}", r.title);
                                    let sub = [
                                        r.assigned_name.clone().map(|n| format!("für {n}")),
                                        r.lv_name.clone().map(|n| format!("Angebot: {n}")),
                                    ]
                                    .into_iter()
                                    .flatten()
                                    .collect::<Vec<_>>()
                                    .join(" · ");
                                    let (title, due) = (r.title.clone(), r.due_date);
                                    view! {
                                        <li class="prj-rem">
                                            <button class="prj-rem-check" title="Als erledigt abhaken" aria-label=aria
                                                disabled=move || rem_busy.with(|b| b.contains(&rid))
                                                on:click=move |_| finish(r.clone())>
                                                <Icon icon=Ic::Check size=14/>
                                            </button>
                                            <div class="grow">
                                                <div class="prj-rem-title">{title}</div>
                                                {(!sub.is_empty()).then(|| view! { <div class="tiny faint">{sub}</div> })}
                                            </div>
                                            <DueBadge due=due/>
                                        </li>
                                    }
                                }).collect_view()}
                            </ul>
                        }.into_any()
                    }
                }}
                {move || {
                    let n = done_reminders.get();
                    (n > 0).then(|| view! {
                        <div class="card-foot tiny faint">{plural(n, "erledigte Wiedervorlage", "erledigte Wiedervorlagen")}</div>
                    })
                }}
            </div>
        }
    };

    view! {
        <div class="page">
            {move || match state.get() {
                None => view! {
                    <div class="panel"><Skeleton rows=3/></div>
                    <div class="panel"><Skeleton rows=6/></div>
                }.into_any(),
                Some(Err(e)) if e.code == "not_found" => view! {
                    <div class="card">
                        <EmptyState icon=Ic::Folder title="Projekt nicht gefunden"
                            text="Es wurde vielleicht inzwischen gelöscht.">
                            <button class="btn" on:click=move |_| ctx.go(Route::Projects)>"Zur Projektliste"</button>
                        </EmptyState>
                    </div>
                }.into_any(),
                Some(Err(e)) => view! {
                    <LoadError message=e.message on_retry=Callback::new(move |_| load())/>
                }.into_any(),
                Some(Ok(())) => view! {
                    {header()}
                    {cards}
                    <div class="prj-cols">
                        {offers_card()}
                        {reminders_card()}
                    </div>
                }.into_any(),
            }}
            {move || editing.get().then(|| view! {
                <ProjectDialog project=project.get_untracked() customer=None
                    on_close=Callback::new(move |_| editing.set(false)) on_saved/>
            })}
        </div>
    }
}

fn offers_table(ctx: Ctx, offers: Vec<LvSummary>) -> impl IntoView {
    let sum = offers_sum(&offers);
    let many = offers.len() > 1;
    view! {
        <div class="table-wrap">
            <table class="data prj-offers">
                <thead><tr>
                    <th>"Angebot"</th><th>"Status"</th><th>"Abgabe"</th><th>"Bepreisung"</th>
                    <th class="num">"Summe netto"</th>
                </tr></thead>
                <tbody>{offers.into_iter().map(|s| offer_row(ctx, s)).collect_view()}</tbody>
                {many.then(|| view! {
                    <tfoot><tr>
                        <td colspan="4">"Summe ohne verlorene und zurückgezogene Angebote"</td>
                        <td class="num">{fmt::money(sum)}</td>
                    </tr></tfoot>
                })}
            </table>
        </div>
    }
}

fn offer_row(ctx: Ctx, s: LvSummary) -> impl IntoView {
    let id = s.id;
    let open = move || ctx.go(Route::Offer(id));
    let pct = (s.priced * 100).checked_div(s.positions).unwrap_or(0);
    let complete = s.positions > 0 && s.priced == s.positions;
    let discount = (s.discount_pct > Decimal::ZERO)
        .then(|| format!("abzgl. {} Nachlass", fmt::pct(s.discount_pct)));
    let net = offer_net(&s);
    let due = match (s.status, s.due_at, s.submitted_at) {
        (LvStatus::Entwurf, Some(d), _) => {
            view! { <DueBadge due=fmt::local(d).date()/> }.into_any()
        }
        (_, _, Some(t)) => view! {
            <span class="small muted">{format!("abgegeben {}", fmt::date(fmt::local(t).date()))}</span>
        }
        .into_any(),
        (_, Some(d), _) => {
            view! { <span class="small muted">{fmt::date(fmt::local(d).date())}</span> }.into_any()
        }
        _ => view! { <span class="faint">"–"</span> }.into_any(),
    };
    let priced_title = format!("{} von {} Positionen bepreist", s.priced, s.positions);
    view! {
        <tr class=if counts_in_sum(s.status) { "click" } else { "click prj-out" } tabindex="0"
            on:click=move |_| open()
            on:keydown=move |e| on_enter(&e, open)>
            <td>
                <div class="cell-title">{s.name}</div>
                {s.offer_nr.map(|n| view! { <div class="cell-sub mono">{n}</div> })}
            </td>
            <td><LvStatusBadge status=s.status/></td>
            <td>{due}</td>
            <td>
                <div class="prj-meter" title=priced_title>
                    <div class="meter"><div style=format!("width:{pct}%")></div></div>
                    <span class=if complete { "small num ok-text" } else { "small num muted" }>
                        {format!("{}/{}", s.priced, s.positions)}
                    </span>
                </div>
            </td>
            <td class="num">
                {fmt::money(net)}
                {discount.map(|d| view! { <div class="cell-sub">{d}</div> })}
            </td>
        </tr>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use api_types::client::CustomerRef;
    use chrono::{DateTime, Utc};

    fn d(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn day(y: i32, m: u32, dd: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, dd).unwrap()
    }

    fn t0() -> DateTime<Utc> {
        DateTime::from_timestamp(0, 0).unwrap()
    }

    /// Eindeutige Test-IDs (uuid v4 gibt es im WASM-Crate nicht).
    fn next_test_id() -> u128 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(1);
        u128::from(N.fetch_add(1, Ordering::Relaxed))
    }

    fn project(nr: &str, name: &str, status: ProjectStatus) -> Project {
        Project {
            id: Uuid::from_u128(next_test_id()),
            nr: nr.into(),
            name: name.into(),
            customer: None,
            status,
            street: String::new(),
            zip: String::new(),
            city: String::new(),
            start_date: None,
            end_date: None,
            notes: String::new(),
            archived: false,
            offer_count: 0,
            offer_total: Decimal::ZERO,
            created_at: t0(),
            updated_at: t0(),
        }
    }

    fn names(list: &[Project]) -> Vec<&str> {
        list.iter().map(|p| p.name.as_str()).collect()
    }

    #[test]
    fn sorts_german_names_and_keeps_empty_last() {
        let mut a = project("P-2026-0002", "Zaun", ProjectStatus::Auftrag);
        a.city = "Ulm".into();
        let mut b = project(
            "P-2026-0001",
            "Öffentlicher Spielplatz",
            ProjectStatus::Anfrage,
        );
        b.customer = Some(CustomerRef {
            id: Uuid::from_u128(next_test_id()),
            nr: 10001,
            name: "Gemeinde".into(),
        });
        let c = project("P-2026-0003", "anlage", ProjectStatus::Verloren);
        let all = vec![a, b, c];

        let v = visible_projects(&all, None, Some((SortKey::Name, true)));
        assert_eq!(names(&v), ["anlage", "Öffentlicher Spielplatz", "Zaun"]);
        let v = visible_projects(&all, None, Some((SortKey::Nr, false)));
        assert_eq!(names(&v), ["anlage", "Zaun", "Öffentlicher Spielplatz"]);
        let v = visible_projects(&all, None, Some((SortKey::Status, true)));
        assert_eq!(names(&v), ["Öffentlicher Spielplatz", "Zaun", "anlage"]);
        // Ohne Ort bzw. ohne Kunde zuletzt, auch absteigend.
        for asc in [true, false] {
            let v = visible_projects(&all, None, Some((SortKey::City, asc)));
            assert_eq!(v[0].name, "Zaun");
            let v = visible_projects(&all, None, Some((SortKey::Customer, asc)));
            assert_eq!(v[0].name, "Öffentlicher Spielplatz");
        }
        // Ohne Sortierung bleibt die Reihenfolge des Servers.
        assert_eq!(names(&visible_projects(&all, None, None)), names(&all));
    }

    #[test]
    fn filters_and_counts_by_status() {
        let all = vec![
            project("1", "a", ProjectStatus::Anfrage),
            project("2", "b", ProjectStatus::Auftrag),
            project("3", "c", ProjectStatus::Auftrag),
        ];
        let v = visible_projects(&all, Some(ProjectStatus::Auftrag), None);
        assert_eq!(names(&v), ["b", "c"]);
        let counts = status_counts(&all);
        assert_eq!(counts.len(), ProjectStatus::ALL.len());
        assert_eq!(counts[status_rank(ProjectStatus::Anfrage)], 1);
        assert_eq!(counts[status_rank(ProjectStatus::Auftrag)], 2);
        assert_eq!(counts[status_rank(ProjectStatus::Verloren)], 0);
    }

    #[test]
    fn sums_projects() {
        let mut a = project("1", "a", ProjectStatus::Angebot);
        a.offer_count = 2;
        a.offer_total = d("1000.50");
        let mut b = project("2", "b", ProjectStatus::Angebot);
        b.offer_count = 1;
        b.offer_total = d("99.50");
        assert_eq!(project_totals(&[a, b]), (3, d("1100.00")));
        assert_eq!(project_totals(&[]), (0, Decimal::ZERO));
    }

    #[test]
    fn periods() {
        let today = day(2026, 12, 8);
        assert_eq!(
            period_label(Some(day(2026, 12, 1)), Some(day(2027, 1, 15))),
            "01.12.2026 – 15.01.2027"
        );
        assert_eq!(period_label(Some(today), None), "ab 08.12.2026");
        assert_eq!(period_label(None, Some(today)), "bis 08.12.2026");
        assert_eq!(period_label(None, None), "");

        let st = |s, e| period_state(s, e, today).map(|(_, l)| l);
        assert_eq!(st(Some(day(2026, 12, 9)), None).unwrap(), "beginnt morgen");
        assert_eq!(
            st(Some(day(2027, 3, 1)), None).unwrap(),
            "beginnt am 01.03.2027"
        );
        assert_eq!(
            st(Some(day(2026, 11, 1)), Some(day(2026, 12, 5))).unwrap(),
            "beendet vor 3 Tagen"
        );
        assert_eq!(
            st(Some(day(2026, 11, 1)), Some(today)).unwrap(),
            "läuft, endet heute"
        );
        assert_eq!(st(Some(today), None).unwrap(), "läuft");
        assert_eq!(
            st(None, Some(day(2026, 12, 10))).unwrap(),
            "endet in 2 Tagen"
        );
        assert!(st(None, None).is_none());

        assert_eq!(duration_label(Some(today), Some(today)), "1 Tag");
        assert_eq!(
            duration_label(Some(day(2026, 12, 1)), Some(day(2026, 12, 23))),
            "23 Tage"
        );
        assert_eq!(duration_label(Some(today), Some(day(2026, 12, 1))), "");
        assert_eq!(duration_label(Some(today), None), "");
    }

    fn lv(status: LvStatus, total: &str, discount: &str) -> LvSummary {
        LvSummary {
            id: Uuid::from_u128(next_test_id()),
            name: "LV".into(),
            format: "X83".into(),
            file_name: "lv.x83".into(),
            positions: 4,
            priced: 2,
            total: d(total),
            revision: 1,
            created_by: None,
            created_at: t0(),
            updated_at: t0(),
            status,
            offer_nr: None,
            project: None,
            due_at: None,
            submitted_at: None,
            discount_pct: d(discount),
            notes: String::new(),
        }
    }

    #[test]
    fn offer_sum_skips_lost_and_applies_discount() {
        let offers = [
            lv(LvStatus::Entwurf, "1000", "2.5"),
            lv(LvStatus::Beauftragt, "12.50", "1"),
            lv(LvStatus::Verloren, "5000", "0"),
            lv(LvStatus::Zurueckgezogen, "700", "0"),
        ];
        // 975,00 + 12,37 (halber Cent Nachlass rundet auf, wie im Server).
        assert_eq!(offers_sum(&offers), d("987.37"));
        assert_eq!(offers_sum(&[]), Decimal::ZERO);
    }

    #[test]
    fn validates_like_server() {
        let ok = ProjectInput {
            name: "  Garten Huber ".into(),
            street: " Hauptstr. 1 ".into(),
            notes: "Zeile 1\r\nZeile 2\n".into(),
            ..Default::default()
        };
        let v = validate(&ok).unwrap();
        assert_eq!(v.name, "Garten Huber");
        assert_eq!(v.street, "Hauptstr. 1");
        assert_eq!(v.notes, "Zeile 1\nZeile 2");

        let err = |i: ProjectInput| validate(&i).unwrap_err();
        assert!(
            err(ProjectInput {
                name: "  ".into(),
                ..Default::default()
            })
            .contains("Bezeichnung")
        );
        assert!(
            err(ProjectInput {
                name: "x".into(),
                start_date: Some(day(2026, 5, 2)),
                end_date: Some(day(2026, 5, 1)),
                ..Default::default()
            })
            .contains("vor dem Beginn")
        );
        assert!(
            err(ProjectInput {
                name: "x".into(),
                zip: "12345678901".into(),
                ..Default::default()
            })
            .starts_with("PLZ")
        );
        assert!(
            err(ProjectInput {
                name: "a\tb".into(),
                ..Default::default()
            })
            .contains("Steuerzeichen")
        );
        // Gleicher Tag für Beginn und Ende ist erlaubt.
        assert!(
            validate(&ProjectInput {
                name: "x".into(),
                start_date: Some(day(2026, 5, 1)),
                end_date: Some(day(2026, 5, 1)),
                ..Default::default()
            })
            .is_ok()
        );
    }

    #[test]
    fn finds_customers_by_words() {
        let c = Customer {
            id: Uuid::from_u128(next_test_id()),
            nr: 10042,
            kind: Default::default(),
            name: "Müller GaLaBau GmbH".into(),
            contact: "Anna Huber".into(),
            street: String::new(),
            zip: String::new(),
            city: "Würzburg".into(),
            phone: String::new(),
            mobile: String::new(),
            email: String::new(),
            notes: String::new(),
            archived: false,
            project_count: 0,
            created_at: t0(),
            updated_at: t0(),
        };
        assert!(customer_matches(&c, ""));
        assert!(customer_matches(&c, "muller wurz"));
        assert!(customer_matches(&c, "huber 10042"));
        assert!(!customer_matches(&c, "schmidt"));
        assert_eq!(customer_label(&c), "Müller GaLaBau GmbH (Nr. 10042)");
    }

    #[test]
    fn address_skips_empty_lines() {
        assert_eq!(
            address_lines("Hauptstr. 1", "97070", "Würzburg"),
            ["Hauptstr. 1", "97070 Würzburg"]
        );
        assert_eq!(address_lines("", "", "Ulm"), ["Ulm"]);
        assert!(address_lines(" ", "", "").is_empty());
    }

    #[test]
    fn input_roundtrip_keeps_all_fields() {
        let mut p = project("P-1", "Teich", ProjectStatus::Ausfuehrung);
        p.archived = true;
        p.start_date = Some(day(2026, 4, 1));
        let i = input_of(&p);
        assert_eq!(i.status, ProjectStatus::Ausfuehrung);
        assert!(i.archived);
        assert_eq!(i.start_date, p.start_date);
        assert_eq!(validate(&i).unwrap(), i);
    }
}
