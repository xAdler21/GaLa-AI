//! Lieferanten: Liste mit Suche und Warengruppen, Dialog zum Anlegen, Bearbeiten, Archivieren
//! und Löschen (nur ohne Preisanfragen).

use std::sync::Arc;

use api_types::client::{MATERIAL_CATEGORIES, Supplier, SupplierInput, category_label};
use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;

use crate::api;
use crate::components::{
    Badge, CheckField, EmptyState, Ic, Icon, LoadError, Modal, PageHeader, SearchBox, Skeleton,
    TextArea, TextField, Tone,
};
use crate::state::{Ctx, next_id};
use crate::tauri::Res;

pub async fn suppliers(q: &str, archived: bool) -> Res<Vec<Supplier>> {
    let mut pairs = vec![(
        "archived",
        if archived {
            "true".into()
        } else {
            String::new()
        },
    )];
    if !q.trim().is_empty() {
        pairs.push(("q", q.trim().to_string()));
    }
    api::get(&format!("/suppliers{}", api::query(&pairs))).await
}

fn input_of(s: &Supplier) -> SupplierInput {
    SupplierInput {
        name: s.name.clone(),
        contact: s.contact.clone(),
        street: s.street.clone(),
        zip: s.zip.clone(),
        city: s.city.clone(),
        phone: s.phone.clone(),
        email: s.email.clone(),
        categories: s.categories.clone(),
        notes: s.notes.clone(),
        archived: s.archived,
    }
}

/// Lieferanten, die eine Warengruppe führen; ohne Warengruppen zählen sie für alle.
pub fn serves(s: &Supplier, category: &str) -> bool {
    s.categories.is_empty() || s.categories.iter().any(|c| c == category)
}

#[component]
pub fn SuppliersPage() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let query = RwSignal::new(String::new());
    let archived = RwSignal::new(false);
    let category = RwSignal::new(None::<&'static str>);
    let list = RwSignal::new(None::<Vec<Supplier>>);
    let load_error = RwSignal::new(None::<String>);
    let dialog = RwSignal::new(None::<(Option<Uuid>, SupplierInput, u32)>);
    let generation = StoredValue::new(0u64);

    let load = move || {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        let (q, arch) = (query.get_untracked(), archived.get_untracked());
        spawn_local(async move {
            let res = suppliers(&q, arch).await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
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

    let rows = Memo::new(move |_| {
        list.with(|l| {
            l.as_ref().map(|l| {
                l.iter()
                    .filter(|s| {
                        category
                            .get()
                            .is_none_or(|c| s.categories.iter().any(|x| x == c))
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
        })
    });
    let subtitle = Signal::derive(move || {
        rows.with(|r| r.as_ref().map(Vec::len))
            .map(|n| match n {
                1 => "1 Lieferant".to_string(),
                n => format!("{n} Lieferanten"),
            })
            .unwrap_or_default()
    });
    let open_new = move || dialog.set(Some((None, SupplierInput::default(), 0)));
    let chip = move |c: Option<&'static str>, label: &'static str| {
        let active = move || category.get() == c;
        view! {
            <button type="button" class="chip" class:active=active
                aria-pressed=move || if active() { "true" } else { "false" }
                on:click=move |_| category.set(c)>{label}</button>
        }
    };

    view! {
        <div class="page">
            <PageHeader title="Lieferanten".to_string() subtitle=subtitle>
                <button class="btn" on:click=move |_| open_new()><Icon icon=Ic::Plus size=16/>"Neuer Lieferant"</button>
            </PageHeader>
            <div class="toolbar buy-toolbar">
                <SearchBox value=query placeholder="Name, Ort oder E-Mail …"/>
                <span class="grow"></span>
                <CheckField label="Archivierte zeigen" value=archived/>
            </div>
            <div class="chips buy-chips" role="group" aria-label="Warengruppe">
                {chip(None, "Alle")}
                {MATERIAL_CATEGORIES.iter().map(|(k, l)| chip(Some(*k), l)).collect_view()}
            </div>
            {move || load_error.get().map(|m| view! { <LoadError message=m on_retry=Callback::new(move |_| load())/> })}
            {move || match rows.get() {
                None if load_error.with(Option::is_some) => ().into_any(),
                None => view! { <div class="table-wrap"><Skeleton/></div> }.into_any(),
                Some(r) if r.is_empty() => view! {
                    <div class="card">
                        <EmptyState icon=Ic::Building title="Keine Lieferanten"
                            text="Lieferanten mit Warengruppen und E-Mail-Adresse anlegen, um ihnen Preisanfragen zu schicken.">
                            <button class="btn" on:click=move |_| open_new()><Icon icon=Ic::Plus size=16/>"Neuer Lieferant"</button>
                        </EmptyState>
                    </div>
                }.into_any(),
                Some(r) => view! {
                    <div class="table-wrap">
                        <table class="data">
                            <thead><tr>
                                <th>"Name"</th><th>"Warengruppen"</th><th>"Ort"</th><th>"E-Mail"</th><th class="num">"Anfragen"</th>
                            </tr></thead>
                            <tbody>
                                {r.into_iter().map(|s| {
                                    let edit = (Some(s.id), input_of(&s), s.inquiry_count);
                                    let open = move || dialog.set(Some(edit.clone()));
                                    let open2 = open.clone();
                                    let groups = s.categories.iter().map(|c| category_label(c).to_string()).collect::<Vec<_>>().join(", ");
                                    view! {
                                        <tr class="click" tabindex="0" class:buy-archived=s.archived
                                            on:click=move |_| open()
                                            on:keydown=move |e| if e.key() == "Enter" { open2() }>
                                            <td>
                                                <div class="cell-title">{s.name.clone()}
                                                    {s.archived.then(|| view! { " " <Badge tone=Tone::Neutral label="Archiviert"/> })}
                                                </div>
                                                {(!s.contact.is_empty()).then(|| view! { <div class="cell-sub">{s.contact.clone()}</div> })}
                                            </td>
                                            <td class="small">{if groups.is_empty() { "alle".to_string() } else { groups }}</td>
                                            <td>{format!("{} {}", s.zip, s.city).trim().to_string()}</td>
                                            <td>{if s.email.is_empty() { "–".to_string() } else { s.email.clone() }}</td>
                                            <td class="num">{s.inquiry_count}</td>
                                        </tr>
                                    }
                                }).collect_view()}
                            </tbody>
                        </table>
                    </div>
                }.into_any(),
            }}
            {move || dialog.get().map(|(id, initial, inquiries)| view! {
                <SupplierDialog id initial inquiries
                    on_close=Callback::new(move |_| dialog.set(None))
                    on_saved=Callback::new(move |msg: String| {
                        dialog.try_set(None);
                        ctx.ok(msg);
                        load();
                    })/>
            })}
        </div>
    }
}

#[component]
pub fn SupplierDialog(
    id: Option<Uuid>,
    initial: SupplierInput,
    inquiries: u32,
    on_close: Callback<()>,
    on_saved: Callback<String>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let name = RwSignal::new(initial.name.clone());
    let contact = RwSignal::new(initial.contact.clone());
    let street = RwSignal::new(initial.street.clone());
    let zip = RwSignal::new(initial.zip.clone());
    let city = RwSignal::new(initial.city.clone());
    let phone = RwSignal::new(initial.phone.clone());
    let email = RwSignal::new(initial.email.clone());
    let notes = RwSignal::new(initial.notes.clone());
    let categories = RwSignal::new(initial.categories.clone());
    let archived = RwSignal::new(initial.archived);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let current = move || SupplierInput {
        name: name.get(),
        contact: contact.get(),
        street: street.get(),
        zip: zip.get(),
        city: city.get(),
        phone: phone.get(),
        email: email.get(),
        categories: categories.get(),
        notes: notes.get(),
        archived: archived.get(),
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
        if input.name.trim().is_empty() {
            error.set(Some("Bitte einen Namen angeben.".into()));
            return;
        }
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            let res: Res<Supplier> = match id {
                Some(id) => api::put(&format!("/suppliers/{id}"), &input).await,
                None => api::post("/suppliers", &input).await,
            };
            busy.try_set(false);
            match res {
                Ok(s) => {
                    ctx.dirty.set(false);
                    on_saved.try_run(format!("Lieferant „{}“ gespeichert", s.name));
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    error.try_set(Some(e.message));
                }
            }
        });
    };
    let remove = move || {
        let Some(id) = id else { return };
        ctx.confirm(
            "Lieferant löschen?",
            "Der Lieferant und seine bestätigten Preise werden gelöscht.",
            "Löschen",
            true,
            move || {
                spawn_local(async move {
                    match api::delete(&format!("/suppliers/{id}")).await {
                        Ok(()) => {
                            ctx.dirty.set(false);
                            on_saved.try_run("Lieferant gelöscht".into());
                        }
                        Err(e) => {
                            ctx.handle_error(&e);
                            error.try_set(Some(e.message));
                        }
                    }
                });
            },
        );
    };
    let toggle = move |key: &'static str| {
        categories.update(|c| {
            if let Some(i) = c.iter().position(|x| x == key) {
                c.remove(i);
            } else {
                c.push(key.to_string());
            }
        });
    };

    let form_id = format!("sup-form-{}", next_id());
    let form_ref = form_id.clone();
    let footer: ChildrenFn = Arc::new(move || {
        view! {
            {(id.is_some() && inquiries == 0).then(|| view! {
                <button type="button" class="btn ghost danger" on:click=move |_| remove()><Icon icon=Ic::Trash size=16/>"Löschen"</button>
            })}
            <span class="grow"></span>
            <button type="button" class="btn ghost" on:click=move |_| close()>"Abbrechen"</button>
            <button type="submit" class="btn" form=form_ref.clone() disabled=move || busy.get()>
                <Icon icon=Ic::Check size=16/>{if id.is_some() { "Speichern" } else { "Anlegen" }}
            </button>
        }
        .into_any()
    });
    let title = if id.is_some() {
        "Lieferant bearbeiten"
    } else {
        "Neuer Lieferant"
    };

    view! {
        <Modal title=title.to_string() on_close=Callback::new(move |_| close()) footer>
            <form id=form_id novalidate=true on:submit=submit>
                {move || error.get().map(|m| view! { <div class="msg err" role="alert">{m}</div> })}
                <div class="form-grid">
                    <div class="span-2"><TextField label="Name" value=name required=true autofocus=true maxlength=200/></div>
                    <TextField label="Ansprechpartner" value=contact maxlength=200/>
                    <TextField label="E-Mail für Anfragen" value=email input_type="email" maxlength=200 placeholder="verkauf@lieferant.de"/>
                    <div class="span-2"><TextField label="Straße" value=street maxlength=200/></div>
                    <TextField label="PLZ" value=zip maxlength=10/>
                    <TextField label="Ort" value=city maxlength=100/>
                    <TextField label="Telefon" value=phone input_type="tel" maxlength=50/>
                    <div></div>
                    <div class="span-2 field">
                        <span class="field-label">"Warengruppen (keine = alle)"</span>
                        <div class="buy-cats">
                            {MATERIAL_CATEGORIES.iter().map(|(k, l)| {
                                let key: &'static str = k;
                                view! {
                                    <label class="check">
                                        <input type="checkbox" prop:checked=move || categories.with(|c| c.iter().any(|x| x == key))
                                            on:change=move |_| toggle(key)/>
                                        <span>{*l}</span>
                                    </label>
                                }
                            }).collect_view()}
                        </div>
                    </div>
                    <div class="span-2"><TextArea label="Notizen" value=notes rows=3/></div>
                    {id.is_some().then(|| view! { <div class="span-2"><CheckField label="Archiviert (nicht mehr für neue Anfragen)" value=archived/></div> })}
                    {(id.is_some() && inquiries > 0).then(|| view! {
                        <p class="span-2 small muted">{format!("{inquiries} Preisanfragen: Löschen ist nicht möglich, Archivieren schon.")}</p>
                    })}
                </div>
            </form>
        </Modal>
    }
}
