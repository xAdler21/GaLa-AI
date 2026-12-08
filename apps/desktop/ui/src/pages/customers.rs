//! Kunden: Liste mit Suche, Filter und Sortierung, Detailseite mit Kontakt, Projekten und
//! Wiedervorlagen sowie der Dialog zum Anlegen und Bearbeiten.

use std::cmp::Ordering;
use std::sync::Arc;

use api_types::client::{
    Customer, CustomerDetail, CustomerInput, CustomerKind, Project, Reminder, ReminderInput,
};
use leptos::prelude::*;
use leptos::task::spawn_local;
use lv_model::Decimal;
use uuid::Uuid;

use crate::api;
use crate::components::{
    Badge, CheckField, CustomerKindBadge, DueBadge, EmptyState, Ic, Icon, LoadError, Modal,
    PageHeader, ProjectStatusBadge, SearchBox, SelectField, Skeleton, TextArea, TextField, Tone,
    copy_to_clipboard,
};
use crate::fmt;
use crate::state::{Ctx, Intent, Route, next_id};

/// Mehr liefert der Server in einer Liste nicht (`LIST_LIMIT` in coordinator/customers.rs).
const LIST_LIMIT: usize = 1000;

// --- Reine Logik -----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SortKey {
    Nr,
    Name,
    Place,
    Projects,
}

/// Spalte und Richtung (`true` = aufsteigend).
type Sort = (SortKey, bool);

/// Klick auf eine Spalte: dieselbe dreht die Richtung, eine neue beginnt mit ihrer üblichen
/// (Projekte: die meisten zuerst).
fn next_sort((key, asc): Sort, clicked: SortKey) -> Sort {
    if key == clicked {
        (key, !asc)
    } else {
        (clicked, clicked != SortKey::Projects)
    }
}

/// Vergleichsschlüssel ohne Groß-/Kleinschreibung; Umlaute wie ihr Grundbuchstabe, damit
/// „Özdemir“ bei O steht und nicht hinter Z.
fn sort_key(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .replace('ä', "a")
        .replace('ö', "o")
        .replace('ü', "u")
        .replace('ß', "ss")
}

/// Sichtbare Zeilen: nach Art gefiltert, sortiert; bei Gleichstand nach Name und Nummer.
/// Kunden ohne Ort stehen beim Sortieren nach Ort immer am Ende.
fn visible(list: &[Customer], kind: Option<CustomerKind>, (key, asc): Sort) -> Vec<Customer> {
    let mut rows: Vec<Customer> = list
        .iter()
        .filter(|c| kind.is_none_or(|k| c.kind == k))
        .cloned()
        .collect();
    let by_name = |a: &Customer, b: &Customer| {
        sort_key(&a.name)
            .cmp(&sort_key(&b.name))
            .then(a.nr.cmp(&b.nr))
    };
    rows.sort_by(|a, b| {
        let empty_last = match key {
            SortKey::Place => a.city.trim().is_empty().cmp(&b.city.trim().is_empty()),
            _ => Ordering::Equal,
        };
        let ord = match key {
            SortKey::Nr => a.nr.cmp(&b.nr),
            SortKey::Name => by_name(a, b),
            SortKey::Place => sort_key(&a.city)
                .cmp(&sort_key(&b.city))
                .then_with(|| a.zip.cmp(&b.zip)),
            SortKey::Projects => a.project_count.cmp(&b.project_count),
        };
        let ord = if asc { ord } else { ord.reverse() };
        empty_last.then(ord).then_with(|| by_name(a, b))
    });
    rows
}

/// Anzahl für den Seitenkopf: „12 Kunden“ oder gefiltert „3 von 12 Kunden“.
fn count_label(shown: usize, total: usize) -> String {
    let noun = |n: usize| if n == 1 { "Kunde" } else { "Kunden" };
    if shown == total {
        format!("{shown} {}", noun(shown))
    } else {
        format!("{shown} von {total} {}", noun(total))
    }
}

/// „PLZ Ort“, leere Teile entfallen.
fn place(zip: &str, city: &str) -> String {
    [zip.trim(), city.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Anschrift für Briefe und Lieferscheine: Name, Straße, PLZ Ort.
fn postal_address(c: &Customer) -> String {
    [
        c.name.trim().to_string(),
        c.street.trim().to_string(),
        place(&c.zip, &c.city),
    ]
    .into_iter()
    .filter(|l| !l.is_empty())
    .collect::<Vec<_>>()
    .join("\n")
}

/// Grobe Form `x@y.z` wie im Server; leer ist erlaubt.
fn email_ok(v: &str) -> bool {
    v.is_empty()
        || v.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && !v.contains(char::is_whitespace)
                && v.matches('@').count() == 1
        })
}

/// Dieselben Prüfungen wie der Server (`data` in coordinator/customers.rs), damit Fehler
/// schon im Dialog auffallen.
fn validate(i: &CustomerInput) -> Result<(), String> {
    if i.name.trim().is_empty() {
        return Err("Bitte einen Namen eingeben (Firma oder „Nachname, Vorname“).".into());
    }
    let lines = [
        ("Name", &i.name, 200),
        ("Ansprechpartner", &i.contact, 200),
        ("Straße", &i.street, 200),
        ("PLZ", &i.zip, 10),
        ("Ort", &i.city, 100),
        ("Telefon", &i.phone, 50),
        ("Mobil", &i.mobile, 50),
        ("E-Mail", &i.email, 200),
    ];
    for (field, value, max) in lines {
        let v = value.trim();
        if v.chars().any(char::is_control) {
            return Err(format!(
                "{field}: Zeilenumbrüche und Steuerzeichen sind nicht erlaubt."
            ));
        }
        if v.chars().count() > max {
            return Err(format!("{field}: höchstens {max} Zeichen."));
        }
    }
    let email = i.email.trim();
    if !email_ok(email) {
        return Err(format!("Die E-Mail-Adresse „{email}“ ist ungültig."));
    }
    let notes = i.notes.replace("\r\n", "\n");
    if notes
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err("Notizen: Steuerzeichen sind nicht erlaubt.".into());
    }
    if notes.trim().chars().count() > 10_000 {
        return Err("Notizen: höchstens 10.000 Zeichen.".into());
    }
    Ok(())
}

fn input_of(c: &Customer) -> CustomerInput {
    CustomerInput {
        kind: c.kind,
        name: c.name.clone(),
        contact: c.contact.clone(),
        street: c.street.clone(),
        zip: c.zip.clone(),
        city: c.city.clone(),
        phone: c.phone.clone(),
        mobile: c.mobile.clone(),
        email: c.email.clone(),
        notes: c.notes.clone(),
        archived: c.archived,
    }
}

/// Offene nach Fälligkeit, erledigte zuletzt erledigt zuerst (wie der Server, auch nach
/// lokalem Abhaken).
fn split_reminders(list: &[Reminder]) -> (Vec<Reminder>, Vec<Reminder>) {
    let (mut open, mut done): (Vec<_>, Vec<_>) =
        list.iter().cloned().partition(|r| r.done_at.is_none());
    open.sort_by(|a, b| {
        a.due_date
            .cmp(&b.due_date)
            .then(a.created_at.cmp(&b.created_at))
    });
    done.sort_by_key(|r| std::cmp::Reverse(r.done_at));
    (open, done)
}

// --- Liste -----------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListView {
    Loading,
    Failed,
    Empty,
    Rows,
}

#[component]
pub fn CustomersPage() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let query = RwSignal::new(String::new());
    let archived = RwSignal::new(false);
    let kind = RwSignal::new(None::<CustomerKind>);
    let sort = RwSignal::new((SortKey::Name, true));
    let list = RwSignal::new(None::<Vec<Customer>>);
    let load_error = RwSignal::new(None::<String>);
    let loading = RwSignal::new(false);
    let new_dialog = RwSignal::new(None::<CustomerInput>);
    // SearchBox übernimmt `value` nur beim Aufbau: zum Leeren wird sie neu aufgebaut.
    let search_key = RwSignal::new(0u32);
    let generation = StoredValue::new(0u64);

    let load = move || {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        let (q, arch) = (query.get_untracked(), archived.get_untracked());
        loading.set(true);
        spawn_local(async move {
            let res = api::customers(&q, arch).await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
            loading.try_set(false);
            match res {
                Ok(v) => {
                    list.try_set(Some(v));
                    load_error.try_set(None);
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    load_error.try_set(Some(e.message));
                }
            }
        });
    };
    Effect::new(move |_| {
        query.track();
        archived.track();
        ctx.refresh.track();
        load();
    });

    let open_new = move |name: String| {
        if new_dialog.get_untracked().is_none() {
            new_dialog.set(Some(CustomerInput {
                name,
                ..Default::default()
            }));
        }
    };
    // Auftrag aus der Palette: beim Öffnen und, solange die Seite offen ist, bei jedem neuen.
    if ctx.intent.get_untracked() == Some(Intent::NewCustomer) {
        ctx.take_intent();
        open_new(String::new());
    }
    Effect::new(move |_| {
        if ctx.intent.get() == Some(Intent::NewCustomer) {
            ctx.intent.set(None);
            open_new(String::new());
        }
    });

    let rows =
        Memo::new(move |_| list.with(|l| l.as_ref().map(|l| visible(l, kind.get(), sort.get()))));
    let state = Memo::new(
        move |_| match rows.with(|r| r.as_ref().map(Vec::is_empty)) {
            None if load_error.with(Option::is_some) => ListView::Failed,
            None => ListView::Loading,
            Some(true) => ListView::Empty,
            Some(false) => ListView::Rows,
        },
    );
    let total = move || list.with(|l| l.as_ref().map_or(0, Vec::len));
    let subtitle = Signal::derive(move || {
        rows.with(|r| r.as_ref().map(Vec::len))
            .map(|shown| count_label(shown, total()))
            .unwrap_or_default()
    });
    let count_of = move |k: Option<CustomerKind>| {
        list.with(|l| {
            l.as_ref().map_or(0, |l| {
                l.iter().filter(|c| k.is_none_or(|k| c.kind == k)).count()
            })
        })
    };
    let reset = move || {
        query.set(String::new());
        kind.set(None);
        search_key.update(|k| *k += 1);
    };

    let chip = move |k: Option<CustomerKind>, label: &'static str| {
        let active = move || kind.get() == k;
        view! {
            <button type="button" class="chip" class:active=active
                aria-pressed=move || if active() { "true" } else { "false" }
                on:click=move |_| kind.set(k)>
                {label}<span class="count">{move || count_of(k)}</span>
            </button>
        }
    };
    let th = move |key: SortKey, label: &'static str, num: bool| {
        let active = move || sort.get().0 == key;
        view! {
            <th class="sortable" class:num=num
                aria-sort=move || match sort.get() {
                    (k, true) if k == key => "ascending",
                    (k, false) if k == key => "descending",
                    _ => "none",
                }>
                <button type="button" class="cust-th-btn"
                    on:click=move |_| sort.update(|s| *s = next_sort(*s, key))>
                    {label}
                    <span class="cust-sort" class:active=active class:asc=move || sort.get().1>
                        <Icon icon=Ic::ChevronDown size=12/>
                    </span>
                </button>
            </th>
        }
    };

    let empty_view = move || {
        let q = query.get().trim().to_string();
        let filtered = !q.is_empty() || kind.with(Option::is_some);
        if filtered {
            let text = if q.is_empty() {
                "Mit diesem Filter gibt es keine Kunden.".to_string()
            } else {
                format!("Für „{q}“ wurde kein Kunde gefunden.")
            };
            let new_label = if q.is_empty() {
                "Neuer Kunde".to_string()
            } else {
                format!("„{q}“ anlegen")
            };
            view! {
                <EmptyState icon=Ic::Search title="Keine Treffer" text=text>
                    <button class="btn secondary" on:click=move |_| reset()>"Filter zurücksetzen"</button>
                    <button class="btn" on:click=move |_| open_new(q.clone())><Icon icon=Ic::Plus size=16/>{new_label}</button>
                </EmptyState>
            }
            .into_any()
        } else {
            view! {
                <EmptyState icon=Ic::Users title="Noch keine Kunden"
                    text="Legen Sie Kunden an, um ihnen Projekte, Angebote und Wiedervorlagen zuzuordnen.">
                    <button class="btn" on:click=move |_| open_new(String::new())><Icon icon=Ic::Plus size=16/>"Neuer Kunde"</button>
                </EmptyState>
            }
            .into_any()
        }
    };

    view! {
        <div class="page">
            <PageHeader title="Kunden".to_string() subtitle=subtitle>
                <button class="btn" on:click=move |_| open_new(String::new())>
                    <Icon icon=Ic::Plus size=16/>"Neuer Kunde"
                </button>
            </PageHeader>
            <div class="toolbar cust-toolbar">
                {move || {
                    search_key.track();
                    view! { <SearchBox value=query placeholder="Name, Ort, E-Mail oder Kundennummer …"/> }
                }}
                <div class="chips" role="group" aria-label="Kundenart">
                    {chip(None, "Alle")}
                    {CustomerKind::ALL.iter().map(|k| chip(Some(*k), k.label())).collect_view()}
                </div>
                <span class="grow"></span>
                {move || (loading.get() && list.with(Option::is_some)).then(|| view! {
                    <span class="spinner" role="status" aria-label="Wird geladen"></span>
                })}
                <CheckField label="Archivierte zeigen" value=archived/>
            </div>
            {move || load_error.get().map(|m| view! {
                <LoadError message=m on_retry=Callback::new(move |_| load())/>
            })}
            {move || match state.get() {
                ListView::Loading => view! { <div class="table-wrap"><Skeleton/></div> }.into_any(),
                ListView::Failed => ().into_any(),
                ListView::Empty => view! { <div class="card">{empty_view}</div> }.into_any(),
                ListView::Rows => view! {
                    <div class="table-wrap">
                        <table class="data cust-rows">
                            <thead>
                                <tr>
                                    {th(SortKey::Nr, "Nr", false)}
                                    {th(SortKey::Name, "Name", false)}
                                    {th(SortKey::Place, "Ort", false)}
                                    <th>"Telefon"</th>
                                    {th(SortKey::Projects, "Projekte", true)}
                                </tr>
                            </thead>
                            <tbody>
                                <For each=move || rows.get().unwrap_or_default()
                                    key=|c| (c.id, c.updated_at, c.project_count) let:c>
                                    <CustomerRow c/>
                                </For>
                            </tbody>
                        </table>
                    </div>
                    {move || (total() >= LIST_LIMIT).then(|| view! {
                        <p class="small muted cust-limit">
                            "Es werden höchstens 1.000 Kunden angezeigt. Grenzen Sie die Suche ein, um weitere zu finden."
                        </p>
                    })}
                }.into_any(),
            }}
            {move || new_dialog.get().map(|initial| view! {
                <CustomerDialog id=None initial
                    on_close=Callback::new(move |_| new_dialog.set(None))
                    on_saved=Callback::new(move |c: Customer| {
                        new_dialog.try_set(None);
                        ctx.ok(format!("Kunde {} angelegt", c.nr));
                        ctx.go(Route::Customer(c.id));
                    })/>
            })}
        </div>
    }
}

#[component]
fn CustomerRow(c: Customer) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let id = c.id;
    let open = move || ctx.go(Route::Customer(id));
    let phone = if c.phone.trim().is_empty() {
        c.mobile.clone()
    } else {
        c.phone.clone()
    };
    let contact = (!c.contact.trim().is_empty()).then(|| c.contact.clone());
    view! {
        <tr class="click" class:cust-archived=c.archived tabindex="0"
            on:click=move |_| open()
            on:keydown=move |e| if e.key() == "Enter" { open() }>
            <td class="mono faint">{c.nr}</td>
            <td>
                <div class="cell-title">
                    {c.name.clone()}
                    {c.archived.then(|| view! { " " <Badge tone=Tone::Neutral label="Archiviert"/> })}
                </div>
                {contact.map(|t| view! { <div class="cell-sub">{t}</div> })}
            </td>
            <td>{place(&c.zip, &c.city)}</td>
            <td class="nowrap">{phone}</td>
            <td class="num" class:faint=c.project_count == 0>{c.project_count}</td>
        </tr>
    }
}

// --- Detail ----------------------------------------------------------------------------------

#[component]
pub fn CustomerPage(id: Uuid) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let detail = RwSignal::new(None::<CustomerDetail>);
    let load_error = RwSignal::new(None::<String>);
    let editing = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let show_done = RwSignal::new(false);
    let pending = RwSignal::new(None::<Uuid>);
    let generation = StoredValue::new(0u64);

    let load = move || {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        spawn_local(async move {
            let res = api::customer(id).await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
            match res {
                Ok(d) => {
                    detail.try_set(Some(d));
                    load_error.try_set(None);
                }
                // Beim Neuladen bleibt der letzte Stand stehen.
                Err(e) => {
                    ctx.handle_error(&e);
                    load_error.try_set(Some(e.message));
                }
            }
        });
    };
    Effect::new(move |_| {
        ctx.refresh.track();
        load();
    });

    let loaded = Memo::new(move |_| detail.with(Option::is_some));
    let customer = Memo::new(move |_| detail.with(|d| d.as_ref().map(|d| d.customer.clone())));
    let projects = Memo::new(move |_| {
        detail.with(|d| d.as_ref().map(|d| d.projects.clone()).unwrap_or_default())
    });
    let reminders = Memo::new(move |_| {
        detail.with(|d| {
            d.as_ref()
                .map(|d| split_reminders(&d.reminders))
                .unwrap_or_default()
        })
    });
    Effect::new(move |_| {
        if let Some(name) = customer.with(|c| c.as_ref().map(|c| c.name.clone())) {
            ctx.crumb.set(Some(name));
        }
    });

    // Läuft auch aus Bestätigungen und nach `await`: deshalb nur try_*.
    let set_archived = move |arch: bool| {
        let Some(Some(c)) = customer.try_get_untracked() else {
            return;
        };
        let input = CustomerInput {
            archived: arch,
            ..input_of(&c)
        };
        busy.try_set(true);
        spawn_local(async move {
            let res = api::customer_update(c.id, &input).await;
            busy.try_set(false);
            match res {
                Ok(c) => {
                    detail.try_update(|d| {
                        if let Some(d) = d {
                            d.customer = c;
                        }
                    });
                    ctx.ok(if arch {
                        "Kunde archiviert"
                    } else {
                        "Kunde wiederhergestellt"
                    });
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let suggest_archive = move |already: bool| {
        if already {
            ctx.info(
                "Der Kunde hat noch Projekte und lässt sich nicht löschen. Er ist bereits archiviert.",
            );
        } else {
            ctx.confirm(
                "Kunde hat noch Projekte",
                "Der Kunde hat noch Projekte und lässt sich deshalb nicht löschen.\nStattdessen \
                 archivieren? Er erscheint dann nicht mehr in Listen und Auswahlen, bleibt aber mit \
                 allen Projekten erhalten.",
                "Archivieren",
                false,
                move || set_archived(true),
            );
        }
    };
    let delete = move || {
        let Some(c) = customer.get_untracked() else {
            return;
        };
        let archived = c.archived;
        if !projects.with_untracked(Vec::is_empty) {
            suggest_archive(archived);
            return;
        }
        let n = detail.with_untracked(|d| d.as_ref().map_or(0, |d| d.reminders.len()));
        let extra = match n {
            0 => String::new(),
            1 => "\nEine Wiedervorlage des Kunden wird mitgelöscht.".into(),
            n => format!("\nDie {n} Wiedervorlagen des Kunden werden mitgelöscht."),
        };
        ctx.confirm(
            "Kunde löschen?",
            format!(
                "„{}“ (Kunde {}) wird endgültig gelöscht. Das lässt sich nicht rückgängig machen.{extra}",
                c.name, c.nr
            ),
            "Endgültig löschen",
            true,
            move || {
                spawn_local(async move {
                    match api::customer_delete(id).await {
                        Ok(()) => {
                            ctx.ok("Kunde gelöscht");
                            ctx.bump();
                            if ctx.route.get_untracked() == Route::Customer(id) {
                                ctx.go(Route::Customers);
                            }
                        }
                        Err(e) if e.code == "in_use" => suggest_archive(archived),
                        Err(e) => ctx.error(&e),
                    }
                });
            },
        );
    };
    let toggle = move |r: Reminder| {
        let done = r.done_at.is_none();
        let input = ReminderInput {
            title: r.title.clone(),
            due_date: r.due_date,
            customer_id: r.customer_id,
            project_id: r.project_id,
            lv_id: r.lv_id,
            assigned_to: r.assigned_to,
            done,
        };
        pending.set(Some(r.id));
        spawn_local(async move {
            let res = api::reminder_update(r.id, &input).await;
            pending.try_set(None);
            match res {
                Ok(u) => {
                    detail.try_update(|d| {
                        if let Some(x) = d
                            .as_mut()
                            .and_then(|d| d.reminders.iter_mut().find(|x| x.id == u.id))
                        {
                            *x = u;
                        }
                    });
                    ctx.bump();
                    ctx.ok(if done {
                        "Wiedervorlage erledigt"
                    } else {
                        "Wiedervorlage wieder offen"
                    });
                }
                Err(e) => ctx.error(&e),
            }
        });
    };

    let header = move || {
        customer.get().map(|c| {
            let archived = c.archived;
            view! {
                <div class="page-header">
                    <div class="page-title">
                        <div class="eyebrow"><Icon icon=Ic::Users size=14/>{format!("Kunde {}", c.nr)}</div>
                        <div class="cust-title-row">
                            <h1>{c.name.clone()}</h1>
                            <CustomerKindBadge kind=c.kind/>
                            {archived.then(|| view! { <Badge tone=Tone::Warn label="Archiviert"/> })}
                        </div>
                    </div>
                    <div class="page-actions">
                        <button class="btn secondary" on:click=move |_| editing.set(true)>
                            <Icon icon=Ic::Edit size=16/>"Bearbeiten"
                        </button>
                        <button class="btn secondary" disabled=move || busy.get()
                            title=if archived { "Kunde wieder in Listen und Auswahlen zeigen" } else { "Kunde aus Listen und Auswahlen ausblenden" }
                            on:click=move |_| set_archived(!archived)>
                            <Icon icon=if archived { Ic::Refresh } else { Ic::Archive } size=16/>
                            {if archived { "Wiederherstellen" } else { "Archivieren" }}
                        </button>
                        <button class="btn danger" on:click=move |_| delete()>
                            <Icon icon=Ic::Trash size=16/>"Löschen"
                        </button>
                    </div>
                </div>
            }
        })
    };

    let contact = move || {
        customer.get().map(|c| {
            let address = [c.street.trim().to_string(), place(&c.zip, &c.city)]
                .into_iter()
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            let rows = [
                (Ic::User, "Ansprechpartner", c.contact.clone(), c.contact.clone()),
                (Ic::MapPin, "Anschrift", address, postal_address(&c)),
                (Ic::Phone, "Telefon", c.phone.clone(), c.phone.clone()),
                (Ic::Phone, "Mobil", c.mobile.clone(), c.mobile.clone()),
                (Ic::Mail, "E-Mail", c.email.clone(), c.email.clone()),
            ];
            let rows: Vec<_> = rows
                .into_iter()
                .filter(|r| !r.2.trim().is_empty())
                .collect();
            let stamps = format!(
                "Angelegt {} · Geändert {}",
                fmt::datetime(c.created_at),
                fmt::datetime(c.updated_at)
            );
            view! {
                <div class="card-body cust-contact">
                    {if rows.is_empty() {
                        view! {
                            <p class="muted cust-none">"Keine Kontaktdaten hinterlegt. "
                                <button class="link" on:click=move |_| editing.set(true)>"Ergänzen"</button>
                            </p>
                        }.into_any()
                    } else {
                        rows.into_iter().map(|(icon, label, value, copy)| view! {
                            <ContactRow icon label value copy/>
                        }).collect_view().into_any()
                    }}
                </div>
                <div class="card-foot tiny faint">{stamps}</div>
            }
        })
    };

    let notes = move || {
        customer.get().map(|c| {
            if c.notes.trim().is_empty() {
                view! { <p class="muted cust-none">"Keine Notizen."</p> }.into_any()
            } else {
                view! { <div class="cust-notes">{c.notes}</div> }.into_any()
            }
        })
    };

    let project_table = move || {
        let list = projects.get();
        if list.is_empty() {
            return view! {
                <EmptyState icon=Ic::Folder title="Noch keine Projekte"
                    text="Projekte (Bauvorhaben) bündeln die Angebote zu einer Baustelle.">
                    <button class="btn" on:click=move |_| ctx.go_with(Route::Projects, Intent::NewProject { customer: Some(id) })>
                        <Icon icon=Ic::Plus size=16/>"Neues Projekt"
                    </button>
                </EmptyState>
            }
            .into_any();
        }
        let sum = (list.len() > 1).then(|| list.iter().map(|p| p.offer_total).sum::<Decimal>());
        view! {
            <div class="table-wrap">
                <table class="data cust-rows">
                    <thead>
                        <tr>
                            <th>"Nr"</th>
                            <th>"Projekt"</th>
                            <th>"Status"</th>
                            <th class="num">"Angebote"</th>
                            <th class="num" title="Netto nach Nachlass, ohne verlorene und zurückgezogene Angebote">"Summe"</th>
                        </tr>
                    </thead>
                    <tbody>
                        {list.into_iter().map(|p| view! { <ProjectRow p/> }).collect_view()}
                    </tbody>
                    {sum.map(|s| view! {
                        <tfoot>
                            <tr>
                                <td colspan="4">"Summe aller Projekte"</td>
                                <td class="num">{fmt::money(s)}</td>
                            </tr>
                        </tfoot>
                    })}
                </table>
            </div>
        }
        .into_any()
    };

    let reminder_row = move |r: Reminder| {
        let done = r.done_at.is_some();
        let rid = r.id;
        let action = if done {
            "Wieder öffnen"
        } else {
            "Als erledigt markieren"
        };
        let aria = format!("{action}: {}", r.title);
        let meta = [
            r.project_label.clone(),
            r.lv_name.clone().map(|n| format!("Angebot {n}")),
            r.assigned_name.clone().map(|n| format!("für {n}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let due = r.due_date;
        let done_at = r.done_at.map(|t| format!("erledigt {}", fmt::datetime(t)));
        let title = r.title.clone();
        view! {
            <li class="cust-rem" class:done=done>
                <button type="button" class="cust-check" class:checked=done title=action aria-label=aria
                    disabled=move || pending.get() == Some(rid)
                    on:click=move |_| toggle(r.clone())>
                    {done.then(|| view! { <Icon icon=Ic::Check size=14/> })}
                </button>
                <div class="grow">
                    <div class="cust-rem-title">{title}</div>
                    {(!meta.is_empty()).then(|| view! { <div class="cell-sub">{meta}</div> })}
                </div>
                {match done_at {
                    Some(t) => view! { <span class="tiny faint nowrap">{t}</span> }.into_any(),
                    None => view! { <DueBadge due/> }.into_any(),
                }}
            </li>
        }
    };

    let reminder_list = move || {
        let (open, done) = reminders.get();
        let n_done = done.len();
        view! {
            {open.is_empty().then(|| view! { <p class="muted cust-none">"Keine offenen Wiedervorlagen."</p> })}
            <ul class="cust-rems">{open.into_iter().map(reminder_row).collect_view()}</ul>
            {(n_done > 0).then(|| view! {
                <button class="link small cust-done-toggle" on:click=move |_| show_done.update(|s| *s = !*s)>
                    {move || if show_done.get() { "Erledigte ausblenden".to_string() } else { format!("Erledigte anzeigen ({n_done})") }}
                </button>
            })}
            {move || show_done.get().then(|| view! {
                <ul class="cust-rems">{done.clone().into_iter().map(reminder_row).collect_view()}</ul>
            })}
        }
    };
    let open_badge = move || {
        let (n, overdue) = reminders.with(|(open, _)| {
            let today = fmt::today();
            (open.len(), open.iter().any(|r| r.due_date < today))
        });
        (n > 0).then(|| {
            let tone = if overdue { Tone::Warn } else { Tone::Neutral };
            view! { <Badge tone label=format!("{n} offen")/> }
        })
    };

    let body = move || {
        view! {
            {header}
            <div class="cust-detail">
                <div class="stack cust-col">
                    <section class="card">
                        <div class="card-head"><h2>"Kontakt"</h2></div>
                        {contact}
                    </section>
                    <section class="card">
                        <div class="card-head"><h2>"Notizen"</h2></div>
                        <div class="card-body">{notes}</div>
                    </section>
                </div>
                <div class="stack cust-col">
                    <section class="card cust-card">
                        <div class="card-head">
                            <h2>"Projekte"</h2>
                            <span class="badge">{move || projects.with(Vec::len)}</span>
                            <button class="btn secondary sm right"
                                on:click=move |_| ctx.go_with(Route::Projects, Intent::NewProject { customer: Some(id) })>
                                <Icon icon=Ic::Plus size=14/>"Neues Projekt"
                            </button>
                        </div>
                        {project_table}
                    </section>
                    <section class="card cust-card">
                        <div class="card-head">
                            <h2>"Wiedervorlagen"</h2>
                            {open_badge}
                            <button class="btn secondary sm right"
                                on:click=move |_| ctx.go_with(Route::Reminders, Intent::NewReminder { customer: Some(id), project: None, lv: None })>
                                <Icon icon=Ic::Bell size=14/>"Wiedervorlage"
                            </button>
                        </div>
                        <div class="card-body">{reminder_list}</div>
                    </section>
                </div>
            </div>
        }
    };

    view! {
        <div class="page">
            {move || {
                if loaded.get() {
                    body().into_any()
                } else if let Some(m) = load_error.get() {
                    view! {
                        <LoadError message=m on_retry=Callback::new(move |_| load())/>
                        <p class="cust-back">
                            <button class="link" on:click=move |_| ctx.go(Route::Customers)>
                                <Icon icon=Ic::ChevronLeft size=14/>"Zur Kundenliste"
                            </button>
                        </p>
                    }
                    .into_any()
                } else {
                    view! { <div class="card"><Skeleton rows=8/></div> }.into_any()
                }
            }}
            {move || editing.get().then(|| customer.get_untracked().map(|c| view! {
                <CustomerDialog id=Some(c.id) initial=input_of(&c)
                    on_close=Callback::new(move |_| editing.set(false))
                    on_saved=Callback::new(move |c: Customer| {
                        editing.try_set(false);
                        detail.try_update(|d| {
                            if let Some(d) = d {
                                d.customer = c;
                            }
                        });
                        ctx.ok("Änderungen gespeichert");
                    })/>
            }))}
        </div>
    }
}

/// Eine Kontaktangabe mit Kopieren-Knopf; `copy` kann mehr enthalten als `value` (Anschrift
/// mit Name).
#[component]
fn ContactRow(icon: Ic, label: &'static str, value: String, copy: String) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let title = format!("{label} kopieren");
    view! {
        <div class="cust-contact-row">
            <span class="cust-contact-icon"><Icon icon=icon size=16/></span>
            <div class="grow">
                <div class="cust-contact-label">{label}</div>
                <div class="cust-contact-value">{value}</div>
            </div>
            <button type="button" class="icon-btn cust-copy" title=title.clone() aria-label=title
                on:click=move |_| {
                    if copy_to_clipboard(&copy) {
                        ctx.ok(format!("{label} kopiert"));
                    } else {
                        ctx.info("Die Zwischenablage ist nicht verfügbar.");
                    }
                }>
                <Icon icon=Ic::Copy size=14/>
            </button>
        </div>
    }
}

#[component]
fn ProjectRow(p: Project) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let id = p.id;
    let open = move || ctx.go(Route::Project(id));
    let city = (!p.city.trim().is_empty()).then(|| place(&p.zip, &p.city));
    view! {
        <tr class="click" class:cust-archived=p.archived tabindex="0"
            on:click=move |_| open()
            on:keydown=move |e| if e.key() == "Enter" { open() }>
            <td class="mono nowrap">{p.nr}</td>
            <td>
                <div class="cell-title">
                    {p.name}
                    {p.archived.then(|| view! { " " <Badge tone=Tone::Neutral label="Archiviert"/> })}
                </div>
                {city.map(|c| view! { <div class="cell-sub">{c}</div> })}
            </td>
            <td><ProjectStatusBadge status=p.status/></td>
            <td class="num" class:faint=p.offer_count == 0>{p.offer_count}</td>
            <td class="num">{fmt::money(p.offer_total)}</td>
        </tr>
    }
}

// --- Dialog ----------------------------------------------------------------------------------

/// Anlegen (`id` = `None`) oder Bearbeiten. `initial` darf vorbelegt sein (z. B. Name aus der
/// Suche); als ungespeichert gilt nur, was davon abweicht.
#[component]
fn CustomerDialog(
    id: Option<Uuid>,
    initial: CustomerInput,
    on_close: Callback<()>,
    on_saved: Callback<Customer>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let kind = RwSignal::new(initial.kind.as_str().to_string());
    let name = RwSignal::new(initial.name.clone());
    let contact = RwSignal::new(initial.contact.clone());
    let street = RwSignal::new(initial.street.clone());
    let zip = RwSignal::new(initial.zip.clone());
    let city = RwSignal::new(initial.city.clone());
    let phone = RwSignal::new(initial.phone.clone());
    let mobile = RwSignal::new(initial.mobile.clone());
    let email = RwSignal::new(initial.email.clone());
    let notes = RwSignal::new(initial.notes.clone());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let archived = initial.archived;

    let current = move || CustomerInput {
        kind: CustomerKind::parse(&kind.get()).unwrap_or_default(),
        name: name.get(),
        contact: contact.get(),
        street: street.get(),
        zip: zip.get(),
        city: city.get(),
        phone: phone.get(),
        mobile: mobile.get(),
        email: email.get(),
        notes: notes.get(),
        archived,
    };
    Effect::new(move |_| {
        let changed = current() != initial;
        ctx.dirty.set(changed);
    });
    on_cleanup(move || {
        ctx.dirty.try_set(false);
    });

    let close = move || {
        if busy.get_untracked() {
            return;
        }
        if ctx.dirty.get_untracked() {
            ctx.confirm(
                "Änderungen verwerfen?",
                "Die Eingaben in diesem Dialog sind noch nicht gespeichert.",
                "Verwerfen",
                true,
                move || {
                    ctx.dirty.set(false);
                    on_close.try_run(());
                },
            );
        } else {
            on_close.run(());
        }
    };

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let input = untrack(current);
        if let Err(m) = validate(&input) {
            error.set(Some(m));
            return;
        }
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            let res = match id {
                Some(id) => api::customer_update(id, &input).await,
                None => api::customer_create(&input).await,
            };
            busy.try_set(false);
            match res {
                Ok(c) => {
                    ctx.dirty.set(false);
                    on_saved.try_run(c);
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    error.try_set(Some(e.message));
                }
            }
        });
    };

    let kinds: Vec<(String, String)> = CustomerKind::ALL
        .iter()
        .map(|k| (k.as_str().to_string(), k.label().to_string()))
        .collect();
    let title = if id.is_some() {
        "Kunde bearbeiten"
    } else {
        "Neuer Kunde"
    };
    let save_label = if id.is_some() { "Speichern" } else { "Anlegen" };
    let form_id = format!("cust-form-{}", next_id());
    let form_ref = form_id.clone();
    let footer: ChildrenFn = Arc::new(move || {
        view! {
            <button type="button" class="btn ghost" on:click=move |_| close()>"Abbrechen"</button>
            <button type="submit" class="btn" form=form_ref.clone() disabled=move || busy.get()>
                {move || if busy.get() {
                    view! { <span class="spinner"></span>"Wird gespeichert …" }.into_any()
                } else {
                    view! { <Icon icon=Ic::Check size=16/>{save_label} }.into_any()
                }}
            </button>
        }
        .into_any()
    });

    view! {
        <Modal title=title.to_string() on_close=Callback::new(move |_| close()) footer>
            <form id=form_id novalidate=true on:submit=submit>
                {move || error.get().map(|m| view! { <div class="msg err" role="alert">{m}</div> })}
                <div class="form-grid">
                    <div class="span-2">
                        <TextField label="Name" value=name required=true autofocus=true maxlength=200
                            hint="Firma oder „Nachname, Vorname“"/>
                    </div>
                    <SelectField label="Art" value=kind options=kinds/>
                    <TextField label="Ansprechpartner" value=contact maxlength=200/>
                    <div class="span-2">
                        <TextField label="Straße" value=street maxlength=200/>
                    </div>
                    <div class="span-2 cust-zipcity">
                        <TextField label="PLZ" value=zip maxlength=10/>
                        <TextField label="Ort" value=city maxlength=100/>
                    </div>
                    <TextField label="Telefon" value=phone input_type="tel" maxlength=50/>
                    <TextField label="Mobil" value=mobile input_type="tel" maxlength=50/>
                    <div class="span-2">
                        <TextField label="E-Mail" value=email input_type="email" maxlength=200
                            placeholder="name@beispiel.de"/>
                    </div>
                    <div class="span-2">
                        <TextArea label="Notizen" value=notes rows=4/>
                    </div>
                </div>
            </form>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, NaiveDate, Utc};

    fn cust(nr: i32, name: &str, city: &str, kind: CustomerKind, projects: u32) -> Customer {
        Customer {
            id: Uuid::from_u128(nr as u128),
            nr,
            kind,
            name: name.into(),
            contact: String::new(),
            street: String::new(),
            zip: String::new(),
            city: city.into(),
            phone: String::new(),
            mobile: String::new(),
            email: String::new(),
            notes: String::new(),
            archived: false,
            project_count: projects,
            created_at: DateTime::<Utc>::default(),
            updated_at: DateTime::<Utc>::default(),
        }
    }

    fn nrs(rows: &[Customer]) -> Vec<i32> {
        rows.iter().map(|c| c.nr).collect()
    }

    #[test]
    fn sorts_and_filters() {
        use CustomerKind::*;
        let list = vec![
            cust(1, "Peter GmbH", "Augsburg", Gewerblich, 2),
            cust(2, "Özdemir, Ali", "", Privat, 0),
            cust(3, "nord AG", "Ulm", Gewerblich, 5),
            cust(4, "Stadt Ulm", "ulm", Oeffentlich, 5),
        ];
        // Umlaut bei seinem Grundbuchstaben, ohne Groß-/Kleinschreibung.
        assert_eq!(
            nrs(&visible(&list, None, (SortKey::Name, true))),
            [3, 2, 1, 4]
        );
        assert_eq!(
            nrs(&visible(&list, None, (SortKey::Name, false))),
            [4, 1, 2, 3]
        );
        assert_eq!(
            nrs(&visible(&list, None, (SortKey::Nr, false))),
            [4, 3, 2, 1]
        );
        // Ohne Ort immer am Ende; gleicher Ort nach Name.
        assert_eq!(
            nrs(&visible(&list, None, (SortKey::Place, true))),
            [1, 3, 4, 2]
        );
        assert_eq!(
            nrs(&visible(&list, None, (SortKey::Place, false))),
            [3, 4, 1, 2]
        );
        assert_eq!(
            nrs(&visible(&list, None, (SortKey::Projects, false))),
            [3, 4, 1, 2]
        );
        assert_eq!(
            nrs(&visible(&list, Some(Gewerblich), (SortKey::Name, true))),
            [3, 1]
        );
        assert!(visible(&list, Some(Privat), (SortKey::Nr, true)).len() == 1);
    }

    #[test]
    fn sort_toggles() {
        assert_eq!(
            next_sort((SortKey::Name, true), SortKey::Name),
            (SortKey::Name, false)
        );
        assert_eq!(
            next_sort((SortKey::Name, false), SortKey::Nr),
            (SortKey::Nr, true)
        );
        assert_eq!(
            next_sort((SortKey::Name, true), SortKey::Projects),
            (SortKey::Projects, false)
        );
    }

    #[test]
    fn labels() {
        assert_eq!(count_label(1, 1), "1 Kunde");
        assert_eq!(count_label(12, 12), "12 Kunden");
        assert_eq!(count_label(3, 12), "3 von 12 Kunden");
        assert_eq!(count_label(1, 2), "1 von 2 Kunden");
        assert_eq!(place(" 86150 ", "Augsburg"), "86150 Augsburg");
        assert_eq!(place("", "Ulm"), "Ulm");
        assert_eq!(place("", ""), "");
        let mut c = cust(1, "Huber, Anna", "Ulm", CustomerKind::Privat, 0);
        c.street = "Gartenweg 3".into();
        c.zip = "89073".into();
        assert_eq!(postal_address(&c), "Huber, Anna\nGartenweg 3\n89073 Ulm");
        c.street.clear();
        assert_eq!(postal_address(&c), "Huber, Anna\n89073 Ulm");
    }

    #[test]
    fn validation_like_server() {
        let ok = CustomerInput {
            name: "  Huber, Anna ".into(),
            email: " info@gala-bau.de ".into(),
            notes: "Zeile 1\r\n\tZeile 2".into(),
            ..Default::default()
        };
        assert_eq!(validate(&ok), Ok(()));
        let bad = |f: fn(&mut CustomerInput)| {
            let mut i = ok.clone();
            f(&mut i);
            validate(&i).unwrap_err()
        };
        assert!(bad(|i| i.name = "   ".into()).contains("Namen"));
        assert!(bad(|i| i.zip = "12345678901".into()).starts_with("PLZ"));
        assert!(bad(|i| i.phone = "0821\t123".into()).starts_with("Telefon"));
        assert!(bad(|i| i.email = "a@b".into()).contains("E-Mail"));
        assert!(bad(|i| i.notes = "a\u{7}b".into()).starts_with("Notizen"));
        assert!(bad(|i| i.notes = "x".repeat(10_001)).starts_with("Notizen"));
        // Grenze genau: 10 Zeichen PLZ, auch mit Umlauten gezählt nach Zeichen.
        let mut i = ok.clone();
        i.zip = "ääääääääää".into();
        assert_eq!(validate(&i), Ok(()));
        for good in ["", "info@gala-bau.de", "a.b@c.co.uk"] {
            assert!(email_ok(good), "{good}");
        }
        for wrong in [
            "info", "info@", "@x.de", "a@b", "a b@c.de", "a@@b.de", "a@.de", "a@b.",
        ] {
            assert!(!email_ok(wrong), "{wrong}");
        }
    }

    #[test]
    fn reminders_open_first() {
        let r = |n: u128, due: (i32, u32, u32), done: Option<i64>| Reminder {
            id: Uuid::from_u128(n),
            title: format!("R{n}"),
            due_date: NaiveDate::from_ymd_opt(due.0, due.1, due.2).unwrap(),
            done_at: done.and_then(DateTime::from_timestamp_millis),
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
        };
        let list = vec![
            r(1, (2026, 12, 9), None),
            r(2, (2026, 12, 1), Some(1_000)),
            r(3, (2026, 12, 3), None),
            r(4, (2026, 11, 1), Some(5_000)),
        ];
        let (open, done) = split_reminders(&list);
        let ids = |v: &[Reminder]| v.iter().map(|r| r.id.as_u128()).collect::<Vec<_>>();
        assert_eq!(ids(&open), [3, 1]);
        assert_eq!(ids(&done), [4, 2]);
    }
}
