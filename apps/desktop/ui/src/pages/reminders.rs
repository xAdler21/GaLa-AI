//! Wiedervorlagen: Liste nach Fälligkeit gruppiert, Abhaken, Anlegen und Bearbeiten im Dialog.
//! `ReminderDialog`, `ReminderItem` und `toggle_done` nutzen auch andere Seiten.

use std::collections::HashSet;
use std::sync::Arc;

use api_types::client::{
    ApiError, Customer, LvSummary, Project, Reminder, ReminderInput, UserBrief,
};
use chrono::{Datelike, Days, Months, NaiveDate};
use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;

use crate::api::{self, ReminderQuery};
use crate::components::{
    CheckField, DateField, EmptyState, Ic, Icon, LoadError, Modal, PageHeader, SearchBox,
    SelectField, Skeleton, Spinner, TextField,
};
use crate::fmt;
use crate::state::{Ctx, Intent, Route, next_id, storage_get, storage_set};
use crate::tauri::Res;

// --- Reine Logik ------------------------------------------------------------------------------

/// Abschnitt der Liste; die Reihenfolge der Varianten ist die Anzeigereihenfolge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Overdue,
    Today,
    Tomorrow,
    Week,
    Later,
    Done,
}

impl Group {
    const ALL: [Group; 6] = [
        Group::Overdue,
        Group::Today,
        Group::Tomorrow,
        Group::Week,
        Group::Later,
        Group::Done,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Group::Overdue => "Überfällig",
            Group::Today => "Heute",
            Group::Tomorrow => "Morgen",
            Group::Week => "Diese Woche",
            Group::Later => "Später",
            Group::Done => "Erledigt",
        }
    }
}

/// Abschnitt nach Fälligkeit; „Diese Woche“ reicht bis Sonntag.
pub fn group_of(r: &Reminder, today: NaiveDate) -> Group {
    if r.done_at.is_some() {
        return Group::Done;
    }
    let days = (r.due_date - today).num_days();
    let to_sunday = 6 - i64::from(today.weekday().num_days_from_monday());
    match days {
        d if d < 0 => Group::Overdue,
        0 => Group::Today,
        1 => Group::Tomorrow,
        d if d <= to_sunday => Group::Week,
        _ => Group::Later,
    }
}

/// Teilt in Abschnitte (leere entfallen); die Reihenfolge des Servers bleibt je Abschnitt.
pub fn grouped(list: Vec<Reminder>, today: NaiveDate) -> Vec<(Group, Vec<Reminder>)> {
    let mut out: Vec<(Group, Vec<Reminder>)> =
        Group::ALL.iter().map(|g| (*g, Vec::new())).collect();
    for r in list {
        out[group_of(&r, today) as usize].1.push(r);
    }
    out.retain(|(_, v)| !v.is_empty());
    out
}

/// Suche (alle Wörter in Aufgabe oder Bezug) und „Nur meine“.
pub fn filter(list: &[Reminder], q: &str, mine: Option<Uuid>) -> Vec<Reminder> {
    let q = q.trim().to_lowercase();
    list.iter()
        .filter(|r| mine.is_none_or(|m| r.assigned_to == Some(m)))
        .filter(|r| {
            let hay = [
                Some(&r.title),
                r.customer_name.as_ref(),
                r.project_label.as_ref(),
                r.lv_name.as_ref(),
            ]
            .into_iter()
            .flatten()
            .map(|s| s.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
            q.split_whitespace().all(|w| hay.contains(w))
        })
        .cloned()
        .collect()
}

/// Kopfzeile: „2 überfällig · 1 heute · 14 offen“.
fn summary(list: &[Reminder], today: NaiveDate) -> String {
    let open: Vec<&Reminder> = list.iter().filter(|r| r.done_at.is_none()).collect();
    if open.is_empty() {
        return "Keine offenen Wiedervorlagen".into();
    }
    let overdue = open.iter().filter(|r| r.due_date < today).count();
    let due_today = open.iter().filter(|r| r.due_date == today).count();
    let mut parts = Vec::new();
    if overdue > 0 {
        parts.push(format!("{overdue} überfällig"));
    }
    if due_today > 0 {
        parts.push(format!("{due_today} heute"));
    }
    parts.push(format!("{} offen", open.len()));
    parts.join(" · ")
}

/// Fälligkeit: „vor 3 Tagen · Fr, 04.12.2026“; weit weg nur das Datum.
pub fn due_label(due: NaiveDate, today: NaiveDate) -> String {
    let rel = fmt::relative(due, today);
    let date = format!("{}, {}", fmt::weekday(due), fmt::date(due));
    if rel == fmt::date(due) {
        date
    } else {
        format!("{rel} · {date}")
    }
}

/// Eingabe aus einer bestehenden Wiedervorlage (alle Felder unverändert).
pub fn input_of(r: &Reminder) -> ReminderInput {
    ReminderInput {
        title: r.title.clone(),
        due_date: r.due_date,
        customer_id: r.customer_id,
        project_id: r.project_id,
        lv_id: r.lv_id,
        assigned_to: r.assigned_to,
        done: r.done_at.is_some(),
    }
}

/// Startwerte des Dialogs. Neu: ohne Datum (Standardwert) heute, ohne Zuweisung der eigene
/// Nutzer.
fn initial(
    edit: Option<&Reminder>,
    preset: ReminderInput,
    me: Option<Uuid>,
    today: NaiveDate,
) -> ReminderInput {
    match edit {
        Some(r) => input_of(r),
        None => ReminderInput {
            due_date: if preset.due_date.year() < 2000 {
                today
            } else {
                preset.due_date
            },
            assigned_to: preset.assigned_to.or(me),
            done: false,
            ..preset
        },
    }
}

/// Schnellwahl für das Fälligkeitsdatum.
fn quick_dates(today: NaiveDate) -> [(&'static str, NaiveDate); 4] {
    [
        ("Heute", today),
        ("Morgen", today + Days::new(1)),
        ("In 1 Woche", today + Days::new(7)),
        (
            "In 1 Monat",
            today
                .checked_add_months(Months::new(1))
                .unwrap_or(today + Days::new(30)),
        ),
    ]
}

/// Pflichtfelder wie der Server prüfen; liefert die bereinigte Aufgabe und das Datum.
fn validate(title: &str, due: Option<NaiveDate>) -> Result<(String, NaiveDate), &'static str> {
    let t = title.trim();
    if t.is_empty() {
        return Err("Bitte eine Aufgabe eingeben.");
    }
    if t.chars().count() > 300 {
        return Err("Die Aufgabe ist zu lang (höchstens 300 Zeichen).");
    }
    let Some(d) = due else {
        return Err("Bitte ein Fälligkeitsdatum wählen.");
    };
    if !(2000..=2100).contains(&d.year()) {
        return Err("Das Fälligkeitsdatum ist ungültig.");
    }
    Ok((t.to_string(), d))
}

fn parse_id(s: &str) -> Option<Uuid> {
    Uuid::parse_str(s).ok()
}

fn id_str(id: Option<Uuid>) -> String {
    id.map(|i| i.to_string()).unwrap_or_default()
}

/// Auswahllisten des Dialogs.
#[derive(Clone, Default, PartialEq, Debug)]
struct Lists {
    users: Vec<UserBrief>,
    customers: Vec<Customer>,
    projects: Vec<Project>,
    lvs: Vec<LvSummary>,
}

impl Lists {
    fn project_customer(&self, p: Option<Uuid>) -> Option<Uuid> {
        let p = self.projects.iter().find(|x| Some(x.id) == p)?;
        p.customer.as_ref().map(|c| c.id)
    }

    fn lv_project(&self, l: Option<Uuid>) -> Option<Uuid> {
        let l = self.lvs.iter().find(|x| Some(x.id) == l)?;
        l.project.as_ref().map(|p| p.id)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Links {
    customer: Option<Uuid>,
    project: Option<Uuid>,
    lv: Option<Uuid>,
}

/// Bezug nach einer Änderung stimmig halten: Das Untergeordnete bestimmt das Übergeordnete
/// (Angebot → Projekt → Kunde); ein anderer Kunde oder ein anderes Projekt löst nicht mehr
/// passende Untergeordnete.
fn reconcile(l: &Lists, before: Links, mut now: Links) -> Links {
    if now.lv != before.lv
        && let Some(p) = l.lv_project(now.lv)
    {
        now.project = Some(p);
    }
    if now.project != before.project {
        if let Some(c) = l.project_customer(now.project) {
            now.customer = Some(c);
        }
        if l.lv_project(now.lv).is_some_and(|p| Some(p) != now.project) {
            now.lv = None;
        }
    }
    if now.customer != before.customer
        && now.customer.is_some()
        && l.project_customer(now.project)
            .is_some_and(|c| Some(c) != now.customer)
    {
        now.project = None;
        if l.lv_project(now.lv).is_some() {
            now.lv = None;
        }
    }
    now
}

fn user_options(l: &Lists, me: Option<Uuid>) -> Vec<(String, String)> {
    let mut v = vec![(String::new(), "— niemand —".to_string())];
    v.extend(l.users.iter().map(|u| {
        let label = if Some(u.id) == me {
            format!("{} (ich)", u.username)
        } else {
            u.username.clone()
        };
        (u.id.to_string(), label)
    }));
    v
}

/// Archivierte nur, wenn schon gewählt.
fn customer_options(l: &Lists, current: Option<Uuid>) -> Vec<(String, String)> {
    let mut v = vec![(String::new(), "— kein Kunde —".to_string())];
    v.extend(
        l.customers
            .iter()
            .filter(|c| !c.archived || Some(c.id) == current)
            .map(|c| {
                let arch = if c.archived { ", archiviert" } else { "" };
                (c.id.to_string(), format!("{} ({}{arch})", c.name, c.nr))
            }),
    );
    v
}

/// Mit gewähltem Kunden nur dessen Projekte (das gewählte bleibt immer drin).
fn project_options(
    l: &Lists,
    customer: Option<Uuid>,
    current: Option<Uuid>,
) -> Vec<(String, String)> {
    let mut v = vec![(String::new(), "— kein Projekt —".to_string())];
    v.extend(
        l.projects
            .iter()
            .filter(|p| {
                Some(p.id) == current
                    || (!p.archived
                        && (customer.is_none() || p.customer.as_ref().map(|c| c.id) == customer))
            })
            .map(|p| {
                let mut label = format!("{} {}", p.nr, p.name);
                if customer.is_none()
                    && let Some(c) = &p.customer
                {
                    label.push_str(&format!(" – {}", c.name));
                }
                if p.archived {
                    label.push_str(" (archiviert)");
                }
                (p.id.to_string(), label)
            }),
    );
    v
}

/// Mit gewähltem Projekt nur dessen Angebote, mit gewähltem Kunden nur die seiner Projekte.
fn lv_options(
    l: &Lists,
    customer: Option<Uuid>,
    project: Option<Uuid>,
    current: Option<Uuid>,
) -> Vec<(String, String)> {
    let allowed: Option<Vec<Uuid>> = match (project, customer) {
        (Some(p), _) => Some(vec![p]),
        (None, Some(c)) => Some(
            l.projects
                .iter()
                .filter(|p| p.customer.as_ref().map(|x| x.id) == Some(c))
                .map(|p| p.id)
                .collect(),
        ),
        (None, None) => None,
    };
    let mut v = vec![(String::new(), "— kein Angebot —".to_string())];
    v.extend(
        l.lvs
            .iter()
            .filter(|o| {
                Some(o.id) == current
                    || allowed
                        .as_ref()
                        .is_none_or(|a| o.project.as_ref().is_some_and(|p| a.contains(&p.id)))
            })
            .map(|o| {
                let label = match &o.offer_nr {
                    Some(nr) => format!("{nr} {}", o.name),
                    None => o.name.clone(),
                };
                (o.id.to_string(), label)
            }),
    );
    v
}

// --- Gemeinsame Bausteine ---------------------------------------------------------------------

/// Abhaken bzw. wieder öffnen; alle anderen Felder bleiben.
pub async fn set_done(r: &Reminder, done: bool) -> Res<Reminder> {
    api::reminder_update(
        r.id,
        &ReminderInput {
            done,
            ..input_of(r)
        },
    )
    .await
}

/// Abhaken oder wieder öffnen mit Meldung; danach laden alle Listen neu (`ctx.bump()`).
/// `busy` verhindert doppelte Anfragen für dieselbe Wiedervorlage.
pub fn toggle_done(ctx: Ctx, r: Reminder, busy: RwSignal<HashSet<Uuid>>) {
    if busy.try_update(|b| b.insert(r.id)) != Some(true) {
        return;
    }
    let done = r.done_at.is_none();
    spawn_local(async move {
        let res = set_done(&r, done).await;
        busy.try_update(|b| b.remove(&r.id));
        match res {
            Ok(_) if done => ctx.ok(format!("„{}“ erledigt", r.title)),
            Ok(_) => ctx.ok(format!("„{}“ wieder geöffnet", r.title)),
            Err(e) => ctx.error(&e),
        }
        ctx.bump();
    });
}

/// Eine Wiedervorlage als Zeile: Abhaken, Aufgabe, Fälligkeit, Bezug (anklickbar), zugewiesen
/// an. Klick oder Enter auf die Zeile ruft `on_open` (z. B. Bearbeiten).
#[component]
pub fn ReminderItem(
    r: Reminder,
    #[prop(into)] busy: Signal<bool>,
    on_toggle: Callback<Reminder>,
    #[prop(optional)] on_open: Option<Callback<Reminder>>,
    #[prop(optional)] on_delete: Option<Callback<Reminder>>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let today = fmt::today();
    let done = r.done_at.is_some();
    let overdue = !done && r.due_date < today;
    let check_label = if done {
        "Wieder öffnen"
    } else {
        "Als erledigt markieren"
    };
    let go = move |route: Route| {
        move |e: ev::MouseEvent| {
            e.stop_propagation();
            ctx.go(route.clone());
        }
    };
    let customer = r.customer_id.zip(r.customer_name.clone()).map(|(id, n)| {
        view! {
            <button type="button" class="rem-ref" title="Kunde öffnen" on:click=go(Route::Customer(id))>
                <Icon icon=Ic::Users size=13/>{n}
            </button>
        }
    });
    let project = r.project_id.zip(r.project_label.clone()).map(|(id, n)| {
        view! {
            <button type="button" class="rem-ref" title="Projekt öffnen" on:click=go(Route::Project(id))>
                <Icon icon=Ic::Folder size=13/>{n}
            </button>
        }
    });
    let lv = r.lv_id.zip(r.lv_name.clone()).map(|(id, n)| {
        view! {
            <button type="button" class="rem-ref" title="Angebot öffnen" on:click=go(Route::Offer(id))>
                <Icon icon=Ic::File size=13/>{n}
            </button>
        }
    });
    let who = r.assigned_name.clone().map(|n| {
        view! {
            <span class="rem-who" title="Zugewiesen an">
                <span class="rem-avatar">{fmt::initials(&n)}</span>{n}
            </span>
        }
    });
    let done_at = r
        .done_at
        .map(|t| view! { <span class="faint">{format!("erledigt {}", fmt::datetime(t))}</span> });
    let (r1, r2, r3, r4, r5) = (r.clone(), r.clone(), r.clone(), r.clone(), r.clone());
    view! {
        <div class="rem-item" class:done=done class:clickable=on_open.is_some()
            tabindex=on_open.map(|_| "0")
            title=on_open.map(|_| "Bearbeiten (Enter)")
            on:click=move |_| if let Some(cb) = on_open { cb.run(r1.clone()) }
            on:keydown=move |e| {
                // Enter auf den Knöpfen in der Zeile gehört den Knöpfen.
                if e.key() == "Enter" && e.target() == e.current_target() && let Some(cb) = on_open {
                    e.prevent_default();
                    cb.run(r2.clone());
                }
            }>
            <button type="button" class="rem-check" class:checked=done title=check_label aria-label=check_label
                disabled=move || busy.get()
                on:click=move |e| { e.stop_propagation(); on_toggle.run(r3.clone()) }>
                <Icon icon=Ic::Check size=13/>
            </button>
            <div class="rem-body">
                <div class="rem-title">{r.title.clone()}</div>
                <div class="rem-meta">
                    <span class="rem-due" class:overdue=overdue>
                        <Icon icon=Ic::Clock size=13/>{due_label(r.due_date, today)}
                    </span>
                    {customer}{project}{lv}{who}{done_at}
                </div>
            </div>
            <div class="rem-actions">
                {on_open.map(|cb| view! {
                    <button type="button" class="icon-btn" title="Bearbeiten" aria-label="Bearbeiten"
                        on:click=move |e| { e.stop_propagation(); cb.run(r4.clone()) }>
                        <Icon icon=Ic::Edit size=16/>
                    </button>
                })}
                {on_delete.map(|cb| view! {
                    <button type="button" class="icon-btn" title="Löschen" aria-label="Löschen"
                        on:click=move |e| { e.stop_propagation(); cb.run(r5.clone()) }>
                        <Icon icon=Ic::Trash size=16/>
                    </button>
                })}
            </div>
        </div>
    }
}

/// Anlegen (`edit = None`, vorbelegt mit `preset`) oder Bearbeiten einer Wiedervorlage.
/// Ohne Datum in `preset` gilt heute, ohne Zuweisung der eigene Nutzer. Nach dem Speichern
/// meldet der Dialog Erfolg, ruft `ctx.bump()` und dann `on_saved`; schließen muss der Aufrufer.
/// Nach dem Löschen ruft er `on_close`.
#[component]
pub fn ReminderDialog(
    edit: Option<Reminder>,
    preset: ReminderInput,
    on_close: Callback<()>,
    on_saved: Callback<Reminder>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let today = fmt::today();
    let me = ctx.user.with_untracked(|u| u.as_ref().map(|u| u.id));
    let init = initial(edit.as_ref(), preset, me, today);
    let edit_id = edit.as_ref().map(|r| r.id);

    let title = RwSignal::new(init.title.clone());
    let due = RwSignal::new(Some(init.due_date));
    let assigned = RwSignal::new(id_str(init.assigned_to));
    let customer = RwSignal::new(id_str(init.customer_id));
    let project = RwSignal::new(id_str(init.project_id));
    let lv = RwSignal::new(id_str(init.lv_id));
    let done = RwSignal::new(init.done);
    let saving = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let lists = RwSignal::new(None::<Lists>);

    spawn_local(async move {
        let (u, c, p, l) = futures::join!(
            api::users(),
            api::customers("", true),
            api::projects("", None, None, true),
            api::lvs()
        );
        // Fehlt eine Liste, bleiben die gewählten IDs trotzdem erhalten.
        let err = [
            u.as_ref().err(),
            c.as_ref().err(),
            p.as_ref().err(),
            l.as_ref().err(),
        ]
        .into_iter()
        .flatten()
        .next()
        .cloned();
        if let Some(e) = err {
            ctx.error(&e);
        }
        lists.try_set(Some(Lists {
            users: u.unwrap_or_default(),
            customers: c.unwrap_or_default(),
            projects: p.unwrap_or_default(),
            lvs: l.unwrap_or_default(),
        }));
    });

    let current = move || ReminderInput {
        title: title.get(),
        due_date: due.get().unwrap_or_default(),
        customer_id: parse_id(&customer.get()),
        project_id: parse_id(&project.get()),
        lv_id: parse_id(&lv.get()),
        assigned_to: parse_id(&assigned.get()),
        done: done.get(),
    };
    // Ungespeichertes der Seite darunter (z. B. ein Formular) bleibt beim Schließen erhalten.
    let was_dirty = ctx.dirty.get_untracked();
    let init_cmp = init.clone();
    Effect::new(move |_| {
        let changed = current() != init_cmp;
        ctx.dirty.set(was_dirty || changed);
    });

    Effect::new(move |prev: Option<Links>| {
        let now = Links {
            customer: parse_id(&customer.get()),
            project: parse_id(&project.get()),
            lv: parse_id(&lv.get()),
        };
        let Some(before) = prev else { return now };
        let fixed = lists
            .with_untracked(|l| l.as_ref().map(|l| reconcile(l, before, now)))
            .unwrap_or(now);
        if fixed.customer != now.customer {
            customer.set(id_str(fixed.customer));
        }
        if fixed.project != now.project {
            project.set(id_str(fixed.project));
        }
        if fixed.lv != now.lv {
            lv.set(id_str(fixed.lv));
        }
        fixed
    });

    let close = Callback::new(move |_| {
        ctx.dirty.set(was_dirty);
        on_close.run(());
    });

    let submit = move |e: ev::SubmitEvent| {
        e.prevent_default();
        if saving.get_untracked() {
            return;
        }
        let (t, d) = match validate(&title.get_untracked(), due.get_untracked()) {
            Ok(v) => v,
            Err(m) => {
                error.set(Some(m.into()));
                return;
            }
        };
        let input = ReminderInput {
            title: t,
            due_date: d,
            ..current_untracked(customer, project, lv, assigned, done)
        };
        saving.set(true);
        error.set(None);
        spawn_local(async move {
            let res = match edit_id {
                Some(id) => api::reminder_update(id, &input).await,
                None => api::reminder_create(&input).await,
            };
            let alive = saving.try_set(false).is_none();
            match res {
                Ok(r) => {
                    ctx.ok(if edit_id.is_some() {
                        "Wiedervorlage gespeichert"
                    } else {
                        "Wiedervorlage angelegt"
                    });
                    ctx.bump();
                    if alive {
                        ctx.dirty.set(was_dirty);
                        on_saved.try_run(r);
                    }
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    error.try_set(Some(e.message));
                }
            }
        });
    };

    let delete = {
        let edit = edit.clone();
        move |_| {
            let Some(r) = edit.clone() else { return };
            ctx.confirm(
                "Wiedervorlage löschen",
                format!("„{}“ wird endgültig gelöscht.", r.title),
                "Löschen",
                true,
                move || {
                    let id = r.id;
                    spawn_local(async move {
                        match api::reminder_delete(id).await {
                            Ok(()) => {
                                ctx.ok("Wiedervorlage gelöscht");
                                ctx.bump();
                                if saving.try_get_untracked().is_some() {
                                    ctx.dirty.set(was_dirty);
                                    on_close.try_run(());
                                }
                            }
                            Err(e) => ctx.error(&e),
                        }
                    });
                },
            );
        }
    };

    let loaded = move || lists.with(Option::is_some);
    let users = Signal::derive(move || {
        lists.with(|l| l.as_ref().map(|l| user_options(l, me)).unwrap_or_default())
    });
    let customers = Signal::derive(move || {
        let cur = parse_id(&customer.get());
        lists.with(|l| {
            l.as_ref()
                .map(|l| customer_options(l, cur))
                .unwrap_or_default()
        })
    });
    let projects = Signal::derive(move || {
        let (c, cur) = (parse_id(&customer.get()), parse_id(&project.get()));
        lists.with(|l| {
            l.as_ref()
                .map(|l| project_options(l, c, cur))
                .unwrap_or_default()
        })
    });
    let lvs = Signal::derive(move || {
        let (c, p, cur) = (
            parse_id(&customer.get()),
            parse_id(&project.get()),
            parse_id(&lv.get()),
        );
        lists.with(|l| {
            l.as_ref()
                .map(|l| lv_options(l, c, p, cur))
                .unwrap_or_default()
        })
    });

    let form_id = format!("rem-form-{}", next_id());
    let submit_form = form_id.clone();
    let is_edit = edit.is_some();
    let heading = if is_edit {
        "Wiedervorlage bearbeiten"
    } else {
        "Neue Wiedervorlage"
    };
    let footer: ChildrenFn = Arc::new(move || {
        let delete = delete.clone();
        view! {
            {is_edit.then(|| view! {
                <button type="button" class="btn danger" on:click=delete><Icon icon=Ic::Trash size=16/>"Löschen"</button>
            })}
            <span class="grow"></span>
            <button type="button" class="btn ghost" on:click=move |_| close.run(())>"Abbrechen"</button>
            <button type="submit" class="btn" form=submit_form.clone() disabled=move || saving.get()>
                {move || saving.get().then(|| view! { <span class="spinner"></span> })}
                {if is_edit { "Speichern" } else { "Anlegen" }}
            </button>
        }
        .into_any()
    });

    view! {
        <Modal title=heading.to_string() on_close=close footer>
            <form id=form_id class="rem-form" on:submit=submit>
                <TextField label="Aufgabe" value=title required=true autofocus=true maxlength=300
                    placeholder="z. B. Angebot nachfassen, Aufmaß vereinbaren"/>
                <div class="form-grid">
                    <div class="rem-due-field">
                        <DateField label="Fällig am" value=due required=true/>
                        <div class="rem-quick">
                            {quick_dates(today).into_iter().map(|(label, d)| view! {
                                <button type="button" class="chip" class:active=move || due.get() == Some(d)
                                    on:click=move |_| due.set(Some(d))>{label}</button>
                            }).collect_view()}
                        </div>
                        <span class="field-hint">{move || due.get().map(|d| due_label(d, today)).unwrap_or_default()}</span>
                    </div>
                    {move || if loaded() {
                        view! { <SelectField label="Zugewiesen an" value=assigned options=users/> }.into_any()
                    } else {
                        pending_select("Zugewiesen an").into_any()
                    }}
                </div>
                <div class="section-title">"Bezug (optional)"</div>
                {move || if loaded() {
                    view! {
                        <div class="form-grid">
                            <SelectField label="Kunde" value=customer options=customers/>
                            <SelectField label="Projekt" value=project options=projects/>
                            <div class="span-2"><SelectField label="Angebot" value=lv options=lvs/></div>
                        </div>
                    }.into_any()
                } else {
                    view! { <Spinner label="Kunden, Projekte und Angebote werden geladen …"/> }.into_any()
                }}
                {is_edit.then(|| view! { <CheckField label="Erledigt" value=done/> })}
                {move || error.get().map(|m| view! { <div class="msg err" role="alert">{m}</div> })}
            </form>
        </Modal>
    }
}

fn current_untracked(
    customer: RwSignal<String>,
    project: RwSignal<String>,
    lv: RwSignal<String>,
    assigned: RwSignal<String>,
    done: RwSignal<bool>,
) -> ReminderInput {
    ReminderInput {
        customer_id: parse_id(&customer.get_untracked()),
        project_id: parse_id(&project.get_untracked()),
        lv_id: parse_id(&lv.get_untracked()),
        assigned_to: parse_id(&assigned.get_untracked()),
        done: done.get_untracked(),
        ..Default::default()
    }
}

/// Platzhalter, solange die Auswahl lädt.
fn pending_select(label: &'static str) -> impl IntoView {
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <select disabled><option>"Wird geladen …"</option></select>
        </label>
    }
}

// --- Seite ------------------------------------------------------------------------------------

/// Offener Dialog: bestehende Wiedervorlage oder Vorbelegung für eine neue.
type DialogState = (Option<Reminder>, ReminderInput);

#[component]
pub fn RemindersPage() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let items = RwSignal::new(None::<Result<Vec<Reminder>, ApiError>>);
    let show_done = RwSignal::new(false);
    let only_mine = RwSignal::new(storage_get("reminders.mine").as_deref() == Some("1"));
    let query = RwSignal::new(String::new());
    let dialog = RwSignal::new(None::<DialogState>);
    let busy = RwSignal::new(HashSet::<Uuid>::new());
    let generation = StoredValue::new(0u64);

    let load = move |all: bool| {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        spawn_local(async move {
            let r = api::reminders(&ReminderQuery {
                all,
                ..Default::default()
            })
            .await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
            if let Err(e) = &r {
                ctx.handle_error(e);
            }
            items.try_set(Some(r));
        });
    };
    Effect::new(move |_| {
        ctx.refresh.track();
        load(show_done.get());
    });
    Effect::new(move |_| storage_set("reminders.mine", if only_mine.get() { "1" } else { "0" }));

    // Auftrag aus Palette oder anderer Seite; läuft auch beim Öffnen der Seite.
    Effect::new(move |_| {
        if let Some(Intent::NewReminder {
            customer,
            project,
            lv,
        }) = ctx.intent.get()
        {
            ctx.intent.set(None);
            dialog.set(Some((
                None,
                ReminderInput {
                    customer_id: customer,
                    project_id: project,
                    lv_id: lv,
                    ..Default::default()
                },
            )));
        }
    });

    let toggle = Callback::new(move |r: Reminder| {
        if busy.with_untracked(|b| b.contains(&r.id)) {
            return;
        }
        // Laufendes Laden verwerfen, sonst springt die Zeile kurz zurück.
        generation.update_value(|g| *g += 1);
        let done_at = r.done_at.is_none().then(fmt::now);
        items.update(|it| {
            if let Some(Ok(list)) = it
                && let Some(x) = list.iter_mut().find(|x| x.id == r.id)
            {
                x.done_at = done_at;
            }
        });
        toggle_done(ctx, r, busy);
    });
    let open = Callback::new(move |r: Reminder| {
        dialog.set(Some((Some(r), ReminderInput::default())));
    });
    let delete = Callback::new(move |r: Reminder| {
        ctx.confirm(
            "Wiedervorlage löschen",
            format!("„{}“ wird endgültig gelöscht.", r.title),
            "Löschen",
            true,
            move || {
                let id = r.id;
                spawn_local(async move {
                    match api::reminder_delete(id).await {
                        Ok(()) => {
                            ctx.ok("Wiedervorlage gelöscht");
                            ctx.bump();
                        }
                        Err(e) => ctx.error(&e),
                    }
                });
            },
        );
    });
    let new = move || dialog.set(Some((None, ReminderInput::default())));

    let groups = Memo::new(move |_| {
        let me = only_mine
            .get()
            .then(|| ctx.user.with(|u| u.as_ref().map(|u| u.id)))
            .flatten();
        let all = show_done.get();
        let q = query.get();
        items.with(|it| match it {
            Some(Ok(list)) => {
                let mut l = filter(list, &q, me);
                if !all {
                    l.retain(|r| r.done_at.is_none());
                }
                grouped(l, fmt::today())
            }
            _ => Vec::new(),
        })
    });
    let subtitle = Signal::derive(move || {
        items.with(|it| match it {
            Some(Ok(list)) => summary(list, fmt::today()),
            _ => String::new(),
        })
    });

    let list_view = move || {
        let state = items.with(|it| {
            it.as_ref().map(|r| {
                r.as_ref()
                    .map(|l| l.iter().any(|x| show_done.get() || x.done_at.is_none()))
                    .map_err(|e| e.message.clone())
            })
        });
        match state {
            None => view! { <div class="card"><Skeleton rows=6/></div> }.into_any(),
            Some(Err(m)) => view! {
                <LoadError message=m on_retry=Callback::new(move |_| load(show_done.get_untracked()))/>
            }
            .into_any(),
            Some(Ok(false)) => view! {
                <div class="card">
                    <EmptyState icon=Ic::Bell title="Keine offenen Wiedervorlagen"
                        text="Alles erledigt. Aufgaben mit Datum lassen sich hier oder bei Kunden, Projekten und Angeboten anlegen.">
                        <button class="btn" on:click=move |_| new()><Icon icon=Ic::Plus size=16/>"Neue Wiedervorlage"</button>
                    </EmptyState>
                </div>
            }
            .into_any(),
            Some(Ok(true)) => {
                let gs = groups.get();
                if gs.is_empty() {
                    return view! {
                        <div class="card">
                            <EmptyState icon=Ic::Search title="Nichts gefunden"
                                text="Keine Wiedervorlage passt zur Suche oder zum Filter „Nur meine“."/>
                        </div>
                    }
                    .into_any();
                }
                gs.into_iter()
                    .map(|(g, list)| {
                        let n = list.len();
                        view! {
                            <section class="rem-group">
                                <div class="rem-group-head" class:overdue=g == Group::Overdue>
                                    <h3>{g.label()}</h3><span class="rem-count">{n}</span>
                                </div>
                                <div class="card rem-list">
                                    {list.into_iter().map(|r| {
                                        let id = r.id;
                                        view! {
                                            <ReminderItem r busy=Signal::derive(move || busy.with(|b| b.contains(&id)))
                                                on_toggle=toggle on_open=open on_delete=delete/>
                                        }
                                    }).collect_view()}
                                </div>
                            </section>
                        }
                    })
                    .collect_view()
                    .into_any()
            }
        }
    };

    view! {
        <div class="page rem-page">
            <PageHeader title="Wiedervorlagen".to_string() subtitle=subtitle>
                <button class="btn" on:click=move |_| new()><Icon icon=Ic::Plus size=16/>"Neue Wiedervorlage"</button>
            </PageHeader>
            <div class="toolbar">
                <SearchBox value=query placeholder="Aufgabe, Kunde, Projekt oder Angebot suchen …"/>
                <CheckField label="Nur meine" value=only_mine/>
                <CheckField label="Erledigte zeigen" value=show_done/>
            </div>
            {list_view}
            {move || dialog.get().map(|(edit, preset)| {
                let close = Callback::new(move |_| dialog.set(None));
                view! { <ReminderDialog edit preset on_close=close on_saved=Callback::new(move |_| dialog.set(None))/> }
            })}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn rem(title: &str, due: NaiveDate) -> Reminder {
        Reminder {
            id: Uuid::nil(),
            title: title.into(),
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

    fn uid(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn customer(id: Uuid, name: &str, archived: bool) -> Customer {
        Customer {
            id,
            nr: 10001,
            kind: Default::default(),
            name: name.into(),
            contact: String::new(),
            street: String::new(),
            zip: String::new(),
            city: String::new(),
            phone: String::new(),
            mobile: String::new(),
            email: String::new(),
            notes: String::new(),
            archived,
            project_count: 0,
            created_at: DateTime::<Utc>::default(),
            updated_at: DateTime::<Utc>::default(),
        }
    }

    fn project(id: Uuid, customer: Option<Uuid>) -> Project {
        Project {
            id,
            nr: format!("P-{}", id.as_u128()),
            name: "Garten".into(),
            customer: customer.map(|c| api_types::client::CustomerRef {
                id: c,
                nr: 1,
                name: "Kunde".into(),
            }),
            status: Default::default(),
            street: String::new(),
            zip: String::new(),
            city: String::new(),
            start_date: None,
            end_date: None,
            notes: String::new(),
            archived: false,
            offer_count: 0,
            offer_total: Default::default(),
            created_at: DateTime::<Utc>::default(),
            updated_at: DateTime::<Utc>::default(),
        }
    }

    fn lv(id: Uuid, project: Option<Uuid>) -> LvSummary {
        LvSummary {
            id,
            name: "LV".into(),
            format: "X83".into(),
            file_name: "a.x83".into(),
            positions: 0,
            priced: 0,
            total: Default::default(),
            revision: 0,
            created_by: None,
            created_at: DateTime::<Utc>::default(),
            updated_at: DateTime::<Utc>::default(),
            status: Default::default(),
            offer_nr: None,
            project: project.map(|p| api_types::client::ProjectRef {
                id: p,
                nr: "P".into(),
                name: "Garten".into(),
                customer_name: None,
            }),
            due_at: None,
            submitted_at: None,
            discount_pct: Default::default(),
            notes: String::new(),
        }
    }

    #[test]
    fn groups_by_due_date() {
        // Donnerstag, 3.12.2026: „Diese Woche“ bis Sonntag, 6.12.
        let today = day(2026, 12, 3);
        let g = |d| group_of(&rem("x", d), today);
        assert_eq!(g(day(2026, 12, 1)), Group::Overdue);
        assert_eq!(g(today), Group::Today);
        assert_eq!(g(day(2026, 12, 4)), Group::Tomorrow);
        assert_eq!(g(day(2026, 12, 6)), Group::Week);
        assert_eq!(g(day(2026, 12, 7)), Group::Later);
        // Samstag: morgen ist Sonntag, danach gleich „Später“.
        let sat = day(2026, 12, 5);
        assert_eq!(group_of(&rem("x", day(2026, 12, 7)), sat), Group::Later);
        let mut done = rem("x", day(2026, 11, 1));
        done.done_at = Some(DateTime::<Utc>::default());
        assert_eq!(group_of(&done, today), Group::Done);

        let list = vec![
            rem("später", day(2027, 1, 1)),
            done,
            rem("alt", day(2026, 11, 2)),
            rem("älter", day(2026, 11, 1)),
        ];
        let gs = grouped(list, today);
        let order: Vec<Group> = gs.iter().map(|(g, _)| *g).collect();
        assert_eq!(order, vec![Group::Overdue, Group::Later, Group::Done]);
        let titles: Vec<&str> = gs[0].1.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, vec!["alt", "älter"]);
    }

    #[test]
    fn filters_by_words_and_assignee() {
        let today = day(2026, 12, 3);
        let me = uid(1);
        let mut a = rem("Aufmaß vereinbaren", today);
        a.customer_name = Some("Müller GaLaBau".into());
        a.assigned_to = Some(me);
        let b = rem("Angebot nachfassen", today);
        let list = vec![a, b];
        assert_eq!(filter(&list, "", None).len(), 2);
        assert_eq!(filter(&list, "müller aufmaß", None).len(), 1);
        assert_eq!(
            filter(&list, "ANGEBOT", None)[0].title,
            "Angebot nachfassen"
        );
        assert_eq!(filter(&list, "", Some(me)).len(), 1);
        assert!(filter(&list, "angebot", Some(me)).is_empty());
    }

    #[test]
    fn summary_and_labels() {
        let today = day(2026, 12, 3);
        let mut done = rem("d", today);
        done.done_at = Some(DateTime::<Utc>::default());
        let list = vec![
            rem("a", day(2026, 12, 1)),
            rem("b", today),
            rem("c", day(2026, 12, 9)),
            done,
        ];
        assert_eq!(summary(&list, today), "1 überfällig · 1 heute · 3 offen");
        assert_eq!(summary(&[], today), "Keine offenen Wiedervorlagen");
        assert_eq!(
            due_label(day(2026, 12, 1), today),
            "vor 2 Tagen · Di, 01.12.2026"
        );
        assert_eq!(due_label(day(2027, 2, 1), today), "Mo, 01.02.2027");
    }

    #[test]
    fn dialog_start_values() {
        let today = day(2026, 12, 3);
        let me = uid(9);
        let preset = ReminderInput {
            customer_id: Some(uid(1)),
            ..Default::default()
        };
        let i = initial(None, preset, Some(me), today);
        assert_eq!(
            (i.due_date, i.assigned_to, i.customer_id),
            (today, Some(me), Some(uid(1)))
        );
        let mut r = rem("x", day(2027, 1, 4));
        r.done_at = Some(DateTime::<Utc>::default());
        let i = initial(Some(&r), ReminderInput::default(), Some(me), today);
        // Bearbeiten: keine Vorgaben, auch keine Zuweisung an mich.
        assert_eq!(
            (i.due_date, i.assigned_to, i.done),
            (day(2027, 1, 4), None, true)
        );
    }

    #[test]
    fn quick_dates_and_validation() {
        let q = quick_dates(day(2027, 1, 31));
        assert_eq!(q[1].1, day(2027, 2, 1));
        assert_eq!(q[2].1, day(2027, 2, 7));
        assert_eq!(q[3].1, day(2027, 2, 28));
        let today = day(2026, 12, 3);
        assert_eq!(
            validate("  Anrufen ", Some(today)),
            Ok(("Anrufen".to_string(), today))
        );
        assert!(validate("   ", Some(today)).is_err());
        assert!(validate("x", None).is_err());
        assert!(validate(&"x".repeat(301), Some(today)).is_err());
        assert!(validate("x", Some(day(1999, 12, 31))).is_err());
    }

    #[test]
    fn links_stay_consistent() {
        let (c1, c2, p1, p2, l1) = (uid(1), uid(2), uid(11), uid(12), uid(21));
        let lists = Lists {
            customers: vec![customer(c1, "A", false), customer(c2, "B", true)],
            projects: vec![project(p1, Some(c1)), project(p2, Some(c2))],
            lvs: vec![lv(l1, Some(p1))],
            ..Default::default()
        };
        let none = Links {
            customer: None,
            project: None,
            lv: None,
        };
        // Angebot gewählt: Projekt und Kunde kommen mit.
        let r = reconcile(
            &lists,
            none,
            Links {
                lv: Some(l1),
                ..none
            },
        );
        assert_eq!(
            r,
            Links {
                customer: Some(c1),
                project: Some(p1),
                lv: Some(l1)
            }
        );
        // Anderer Kunde: Projekt und Angebot passen nicht mehr.
        let r2 = reconcile(
            &lists,
            r,
            Links {
                customer: Some(c2),
                ..r
            },
        );
        assert_eq!(
            r2,
            Links {
                customer: Some(c2),
                ..none
            }
        );
        // Anderes Projekt: Kunde folgt, Angebot fällt weg.
        let r3 = reconcile(
            &lists,
            r,
            Links {
                project: Some(p2),
                ..r
            },
        );
        assert_eq!(
            r3,
            Links {
                customer: Some(c2),
                project: Some(p2),
                lv: None
            }
        );
        // Kunde geleert: Projekt bleibt.
        let r4 = reconcile(
            &lists,
            r,
            Links {
                customer: None,
                ..r
            },
        );
        assert_eq!(
            r4,
            Links {
                customer: None,
                ..r
            }
        );
        // Stabil: nochmals angewendet ändert sich nichts.
        assert_eq!(reconcile(&lists, r3, r3), r3);

        // Archivierter Kunde nur, wenn gewählt; Projekte nach Kunde gefiltert.
        assert_eq!(customer_options(&lists, None).len(), 2);
        assert_eq!(customer_options(&lists, Some(c2)).len(), 3);
        assert_eq!(project_options(&lists, Some(c1), None).len(), 2);
        assert_eq!(project_options(&lists, Some(c1), Some(p2)).len(), 3);
        assert_eq!(lv_options(&lists, Some(c2), None, None).len(), 1);
        assert_eq!(lv_options(&lists, Some(c1), None, None).len(), 2);
        assert_eq!(lv_options(&lists, None, None, None).len(), 2);
    }
}
