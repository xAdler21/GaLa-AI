//! Befehlspalette (Strg+K): Seiten öffnen, Aktionen ausführen und Kunden, Projekte und
//! Angebote suchen. Bedienung nur mit der Tastatur möglich (↑/↓, Enter, Esc).

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::components::{Ic, Icon, Kbd, overlay_on_top, overlay_open};
use crate::fmt;
use crate::shell::{NAV, logout};
use crate::state::{Ctx, Intent, Route, Theme, check_update};

#[derive(Clone, PartialEq, Debug)]
enum Action {
    Go(Route),
    GoWith(Route, Intent),
    Theme(Theme),
    CheckUpdate,
    Logout,
}

#[derive(Clone, PartialEq, Debug)]
struct Item {
    group: &'static str,
    icon: Ic,
    label: String,
    sub: String,
    action: Action,
}

impl Item {
    fn new(group: &'static str, icon: Ic, label: impl Into<String>, action: Action) -> Self {
        Self {
            group,
            icon,
            label: label.into(),
            sub: String::new(),
            action,
        }
    }

    fn sub(mut self, sub: impl Into<String>) -> Self {
        self.sub = sub.into();
        self
    }
}

/// Feste Einträge (Seiten und Aktionen), gefiltert nach `q`.
fn static_items(q: &str) -> Vec<Item> {
    let mut items: Vec<Item> = NAV
        .iter()
        .enumerate()
        .map(|(i, (_, r, ic, label))| {
            Item::new("Gehe zu", *ic, *label, Action::Go(r.clone())).sub(format!("Alt+{}", i + 1))
        })
        .collect();
    items.push(
        Item::new(
            "Gehe zu",
            Ic::Settings,
            "Einstellungen",
            Action::Go(Route::Settings),
        )
        .sub("Alt+0"),
    );
    let actions = [
        Item::new(
            "Aktionen",
            Ic::Upload,
            "Leistungsverzeichnis importieren",
            Action::GoWith(Route::Offers, Intent::ImportLv { project: None }),
        ),
        Item::new(
            "Aktionen",
            Ic::Plus,
            "Neuer Kunde",
            Action::GoWith(Route::Customers, Intent::NewCustomer),
        ),
        Item::new(
            "Aktionen",
            Ic::Plus,
            "Neues Projekt",
            Action::GoWith(Route::Projects, Intent::NewProject { customer: None }),
        ),
        Item::new(
            "Aktionen",
            Ic::Bell,
            "Neue Wiedervorlage",
            Action::GoWith(
                Route::Reminders,
                Intent::NewReminder {
                    customer: None,
                    project: None,
                    lv: None,
                },
            ),
        ),
        Item::new(
            "Aktionen",
            Ic::Sun,
            "Helle Darstellung",
            Action::Theme(Theme::Light),
        ),
        Item::new(
            "Aktionen",
            Ic::Moon,
            "Dunkle Darstellung",
            Action::Theme(Theme::Dark),
        ),
        Item::new(
            "Aktionen",
            Ic::Settings,
            "Darstellung wie Windows",
            Action::Theme(Theme::System),
        ),
        Item::new(
            "Aktionen",
            Ic::Download,
            "Nach Updates suchen",
            Action::CheckUpdate,
        ),
        Item::new("Aktionen", Ic::Logout, "Abmelden", Action::Logout),
    ];
    items.extend(actions);
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return items;
    }
    items.retain(|i| matches_all(&i.label, &q));
    items
}

/// Alle Wörter von `q` kommen in `text` vor (ohne Groß-/Kleinschreibung).
fn matches_all(text: &str, q: &str) -> bool {
    let t = text.to_lowercase();
    q.split_whitespace().all(|w| t.contains(w))
}

fn run(ctx: Ctx, action: Action) {
    ctx.palette.set(false);
    match action {
        Action::Go(r) => ctx.go(r),
        Action::GoWith(r, i) => ctx.go_with(r, i),
        Action::Theme(t) => ctx.set_theme(t),
        Action::CheckUpdate => {
            spawn_local(check_update(ctx));
            ctx.go(Route::Settings);
        }
        Action::Logout => logout(ctx),
    }
}

#[component]
pub fn Palette() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let query = RwSignal::new(String::new());
    let found = RwSignal::new(Vec::<Item>::new());
    let searching = RwSignal::new(false);
    let active = RwSignal::new(0usize);
    let input = NodeRef::<html::Input>::new();
    let list = NodeRef::<html::Div>::new();
    let generation = StoredValue::new(0u64);

    // Suche im Server, kurz verzögert; ältere Antworten werden verworfen.
    Effect::new(move |_| {
        let q = query.get().trim().to_string();
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        if q.chars().count() < 2 {
            found.set(Vec::new());
            searching.set(false);
            return;
        }
        searching.set(true);
        spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(180).await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
            let (customers, projects, lvs) = futures_join(&q).await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
            let mut items = Vec::new();
            for c in customers.into_iter().take(6) {
                let place = [c.zip.as_str(), c.city.as_str()]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" ");
                items.push(
                    Item::new(
                        "Kunden",
                        Ic::Users,
                        c.name,
                        Action::Go(Route::Customer(c.id)),
                    )
                    .sub(format!("Nr. {}  {place}", c.nr)),
                );
            }
            for p in projects.into_iter().take(6) {
                let customer = p.customer.map(|c| c.name).unwrap_or_default();
                items.push(
                    Item::new(
                        "Projekte",
                        Ic::Folder,
                        format!("{} {}", p.nr, p.name),
                        Action::Go(Route::Project(p.id)),
                    )
                    .sub(customer),
                );
            }
            let ql = q.to_lowercase();
            for l in lvs
                .into_iter()
                .filter(|l| {
                    let hay = format!(
                        "{} {} {} {}",
                        l.name,
                        l.offer_nr.clone().unwrap_or_default(),
                        l.file_name,
                        l.project
                            .as_ref()
                            .map(|p| format!(
                                "{} {} {}",
                                p.nr,
                                p.name,
                                p.customer_name.clone().unwrap_or_default()
                            ))
                            .unwrap_or_default()
                    );
                    matches_all(&hay, &ql)
                })
                .take(6)
            {
                let sub = format!("{}  {}", l.status.label(), fmt::money(l.total));
                let label = match &l.offer_nr {
                    Some(nr) => format!("{nr} {}", l.name),
                    None => l.name.clone(),
                };
                items.push(
                    Item::new("Angebote", Ic::File, label, Action::Go(Route::Offer(l.id))).sub(sub),
                );
            }
            items.push(Item::new(
                "Preise",
                Ic::Euro,
                format!("Preisauskunft für „{q}“"),
                Action::GoWith(Route::Prices, Intent::PriceSearch(q.clone())),
            ));
            found.set(items);
            searching.set(false);
        });
    });

    let items = Memo::new(move |_| {
        let mut v = static_items(&query.get());
        v.extend(found.get());
        v
    });
    // Auswahl zurück an den Anfang, wenn sich die Liste ändert.
    Effect::new(move |_| {
        items.track();
        active.set(0);
    });

    let overlay = overlay_open();
    let keys = window_event_listener(ev::keydown, move |e| {
        if e.default_prevented() || !overlay_on_top(overlay) {
            return;
        }
        let n = items.with_untracked(Vec::len);
        match e.key().as_str() {
            "Escape" => {
                e.prevent_default();
                ctx.palette.set(false);
            }
            "ArrowDown" if n > 0 => {
                e.prevent_default();
                active.update(|a| *a = (*a + 1) % n);
                scroll_active(list);
            }
            "ArrowUp" if n > 0 => {
                e.prevent_default();
                active.update(|a| *a = (*a + n - 1) % n);
                scroll_active(list);
            }
            "Enter" => {
                e.prevent_default();
                if let Some(it) = items.with_untracked(|v| v.get(active.get_untracked()).cloned()) {
                    run(ctx, it.action);
                }
            }
            _ => {}
        }
    });
    on_cleanup(move || keys.remove());
    Effect::new(move |_| {
        if let Some(el) = input.get() {
            let _ = el.focus();
        }
    });

    view! {
        <div class="palette-backdrop" on:mousedown=move |e| {
            if event_target::<web_sys::HtmlElement>(&e).class_name() == "palette-backdrop" { ctx.palette.set(false) }
        }>
            <div class="palette" role="dialog" aria-modal="true" aria-label="Befehlspalette">
                <div class="palette-input">
                    <Icon icon=Ic::Search size=18/>
                    <input node_ref=input placeholder="Kunde, Projekt, Angebot oder Befehl …"
                        prop:value=move || query.get()
                        on:input=move |e| query.set(event_target_value(&e))/>
                    {move || searching.get().then(|| view! { <span class="spinner"></span> })}
                </div>
                <div class="palette-list" node_ref=list>
                    {move || {
                        let v = items.get();
                        if v.is_empty() {
                            return view! { <div class="empty small">"Nichts gefunden."</div> }.into_any();
                        }
                        let mut last = "";
                        v.into_iter().enumerate().map(|(i, it)| {
                            let head = (it.group != last).then(|| view! { <div class="palette-group">{it.group}</div> });
                            last = it.group;
                            let action = it.action.clone();
                            view! {
                                {head}
                                <button class="palette-item" class:active=move || active.get() == i
                                    on:mousemove=move |_| if active.get_untracked() != i { active.set(i) }
                                    on:click=move |_| run(ctx, action.clone())>
                                    <Icon icon=it.icon size=16/>
                                    <span class="ellipsis">{it.label.clone()}</span>
                                    <span class="sub">{it.sub.clone()}</span>
                                </button>
                            }
                        }).collect_view().into_any()
                    }}
                </div>
                <div class="palette-foot">
                    <span><Kbd keys="↑↓"/>" auswählen"</span>
                    <span><Kbd keys="Enter"/>" öffnen"</span>
                    <span><Kbd keys="Esc"/>" schließen"</span>
                </div>
            </div>
        </div>
    }
}

/// Kunden, Projekte und Angebote parallel laden; Fehler ergeben leere Listen.
async fn futures_join(
    q: &str,
) -> (
    Vec<api_types::client::Customer>,
    Vec<api_types::client::Project>,
    Vec<api_types::client::LvSummary>,
) {
    let c = api::customers(q, false);
    let p = api::projects(q, None, None, false);
    let l = api::lvs();
    let (c, p, l) = futures::join!(c, p, l);
    (
        c.unwrap_or_default(),
        p.unwrap_or_default(),
        l.unwrap_or_default(),
    )
}

fn scroll_active(list: NodeRef<html::Div>) {
    // Nach dem Neuzeichnen das aktive Element sichtbar machen.
    leptos::task::spawn_local(async move {
        gloo_timers::future::TimeoutFuture::new(0).await;
        if let Some(el) = list
            .get_untracked()
            .and_then(|l| l.query_selector(".palette-item.active").ok().flatten())
        {
            let opts = web_sys::ScrollIntoViewOptions::new();
            opts.set_block(web_sys::ScrollLogicalPosition::Nearest);
            el.scroll_into_view_with_scroll_into_view_options(&opts);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_items_filter_by_all_words() {
        assert!(static_items("").len() > 10);
        let hits = static_items("neu kun");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].label, "Neuer Kunde");
        assert!(static_items("xyz").is_empty());
        assert!(matches_all("Müller GaLaBau", "galabau mül"));
    }
}
