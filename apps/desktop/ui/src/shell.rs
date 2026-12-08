//! Hauptansicht nach der Anmeldung: Seitenleiste, Kopfleiste (Zurück/Vor, Brotkrumen, Suche,
//! Status), Seiteninhalt, globale Tastenkürzel, Befehlspalette, Dialoge und Meldungen.

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, ReminderQuery};
use crate::components::{ConfirmHost, Ic, Icon, Kbd, ToastHost};
use crate::fmt;
use crate::pages::{
    chat::ChatPage, customers::CustomerPage, customers::CustomersPage, dashboard::DashboardPage,
    inquiries::InquiriesPage, inquiries::InquiryPage, offer::OfferPage, offers::OffersPage,
    prices::PricesPage, print::OfferPrintPage, projects::ProjectPage, projects::ProjectsPage,
    reminders::RemindersPage, settings::SettingsPage, suppliers::SuppliersPage,
};
use crate::palette::Palette;
use crate::state::{Ctx, Route, Screen, Theme, UpdateState};
use crate::tauri;

/// Einträge der Seitenleiste: (Gruppe, Route, Symbol, Text, Tastenkürzel Alt+Ziffer).
pub const NAV: &[(&str, Route, Ic, &str)] = &[
    ("", Route::Dashboard, Ic::Home, "Übersicht"),
    ("Vertrieb", Route::Offers, Ic::File, "Angebote"),
    ("Vertrieb", Route::Projects, Ic::Folder, "Projekte"),
    ("Vertrieb", Route::Customers, Ic::Users, "Kunden"),
    ("Arbeit", Route::Reminders, Ic::Bell, "Wiedervorlagen"),
    ("Arbeit", Route::Prices, Ic::Euro, "Preisauskunft"),
    ("Arbeit", Route::Chat, Ic::Chat, "Assistent"),
    ("Einkauf", Route::Inquiries, Ic::Mail, "Preisanfragen"),
    ("Einkauf", Route::Suppliers, Ic::Building, "Lieferanten"),
];

/// Abmelden: Server informieren, alles vom Nutzer verwerfen, zur Anmeldung. Bei
/// ungespeicherten Eingaben erst nach Rückfrage.
pub fn logout(ctx: Ctx) {
    ctx.guarded(move || {
        spawn_local(async move {
            let _ = tauri::logout().await;
            ctx.reset_session();
            ctx.notice.set(None);
            ctx.screen.set(Screen::Login);
        });
    });
}

/// Ziel für Alt+Ziffer: 1–9 die Seitenleiste, 0 die Einstellungen. Nur die Ziffernreihe: Alt
/// plus Nummernblock tippt unter Windows Sonderzeichen (Alt+0176 = °).
fn alt_nav_target(code: &str) -> Option<Route> {
    match code.strip_prefix("Digit")?.parse::<usize>().ok()? {
        0 => Some(Route::Settings),
        i => NAV.get(i - 1).map(|n| n.1.clone()),
    }
}

#[component]
pub fn Shell() -> impl IntoView {
    let ctx = expect_context::<Ctx>();

    // Fällige Wiedervorlagen (heute und überfällig) für das Abzeichen; alle 2 min und nach
    // Änderungen (`ctx.bump()`).
    let due_count = RwSignal::new(0usize);
    let load_due = move || {
        spawn_local(async move {
            let q = ReminderQuery {
                until: Some(fmt::today()),
                ..Default::default()
            };
            if let Ok(list) = api::reminders(&q).await {
                due_count.try_set(list.len());
            }
        });
    };
    Effect::new(move |_| {
        ctx.refresh.track();
        load_due();
    });
    let alive = StoredValue::new(());
    spawn_local(async move {
        loop {
            gloo_timers::future::TimeoutFuture::new(120_000).await;
            if alive.try_get_value().is_none() {
                break;
            }
            load_due();
        }
    });

    // Globale Tastenkürzel.
    let keys = window_event_listener(ev::keydown, move |e| {
        if ctx.confirm_req.get_untracked().is_some() {
            return;
        }
        let ctrl = e.ctrl_key() || e.meta_key();
        match e.key().as_str() {
            "k" | "K" if ctrl => {
                e.prevent_default();
                ctx.palette.update(|p| *p = !*p);
            }
            "ArrowLeft" if e.alt_key() => {
                e.prevent_default();
                ctx.back();
            }
            "ArrowRight" if e.alt_key() => {
                e.prevent_default();
                ctx.forward();
            }
            "b" | "B" if ctrl => {
                e.prevent_default();
                ctx.toggle_sidebar();
            }
            // Ohne Strg: AltGr meldet Strg+Alt und tippt auf der Ziffernreihe „{[]}“.
            _ if e.alt_key() && !ctrl => {
                if let Some(r) = alt_nav_target(&e.code()) {
                    e.prevent_default();
                    ctx.go(r);
                }
            }
            _ => {}
        }
    });
    // Maustasten 4/5 (Zurück/Vor) wie im Browser.
    let mouse = window_event_listener(ev::mouseup, move |e| match e.button() {
        3 => ctx.back(),
        4 => ctx.forward(),
        _ => {}
    });
    on_cleanup(move || {
        keys.remove();
        mouse.remove();
        // Die Seite mit den Eingaben ist weg (Sitzungsablauf, Wartung): keine Rückfrage danach.
        ctx.dirty.set(false);
    });

    let flush = Memo::new(move |_| ctx.route.get() == Route::Chat);

    view! {
        <div class="app">
            <Sidebar due_count=due_count.into()/>
            <div class="main">
                <Topbar/>
                {move || ctx.offline.get().then(|| view! {
                    <div class="banner"><Icon icon=Ic::Alert size=16/>"Der Server ist gerade nicht erreichbar. Es wird weiter versucht; Änderungen bitte erst danach speichern."</div>
                })}
                <main class="content" class:flush=move || flush.get()>
                    {move || {
                        match ctx.route.get() {
                            Route::Dashboard => view! { <DashboardPage/> }.into_any(),
                            Route::Offers => view! { <OffersPage/> }.into_any(),
                            Route::Offer(id) => view! { <OfferPage id/> }.into_any(),
                            Route::OfferPrint(id) => view! { <OfferPrintPage id/> }.into_any(),
                            Route::Projects => view! { <ProjectsPage/> }.into_any(),
                            Route::Project(id) => view! { <ProjectPage id/> }.into_any(),
                            Route::Customers => view! { <CustomersPage/> }.into_any(),
                            Route::Customer(id) => view! { <CustomerPage id/> }.into_any(),
                            Route::Reminders => view! { <RemindersPage/> }.into_any(),
                            Route::Prices => view! { <PricesPage/> }.into_any(),
                            Route::Chat => view! { <ChatPage/> }.into_any(),
                            Route::Inquiries => view! { <InquiriesPage/> }.into_any(),
                            Route::Inquiry(id) => view! { <InquiryPage id/> }.into_any(),
                            Route::Suppliers => view! { <SuppliersPage/> }.into_any(),
                            Route::Settings => view! { <SettingsPage/> }.into_any(),
                        }
                    }}
                </main>
            </div>
            {move || ctx.palette.get().then(|| view! { <Palette/> })}
            <ConfirmHost/>
            <ToastHost/>
        </div>
    }
}

#[component]
fn Sidebar(due_count: Signal<usize>) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let menu = RwSignal::new(false);
    let item = move |route: Route, icon: Ic, label: &'static str, key: String| {
        let active = {
            let route = route.clone();
            move || ctx.route.get().section() == route
        };
        let is_reminders = route == Route::Reminders;
        let title = format!("{label} ({key})");
        view! {
            <button class="nav-item" class:active=active title=title
                on:click=move |_| ctx.go(route.clone())>
                <Icon icon=icon/>
                <span class="nav-text">{label}</span>
                {is_reminders.then(|| view! {
                    {move || (due_count.get() > 0).then(|| view! { <span class="nav-badge">{due_count.get()}</span> })}
                })}
            </button>
        }
    };

    let mut groups: Vec<AnyView> = Vec::new();
    let mut last = None;
    for (i, (group, route, icon, label)) in NAV.iter().enumerate() {
        if last != Some(*group) {
            if !group.is_empty() {
                groups.push(view! { <div class="nav-label">{*group}</div> }.into_any());
            }
            last = Some(*group);
        }
        groups.push(item(route.clone(), *icon, label, format!("Alt+{}", i + 1)).into_any());
    }

    let user_name = move || ctx.user.get().map(|u| u.username).unwrap_or_default();
    let role = move || {
        if ctx.is_admin() {
            "Administrator"
        } else {
            "Benutzer"
        }
    };
    let close_menu = window_event_listener(ev::click, move |_| {
        if menu.get_untracked() {
            menu.set(false);
        }
    });
    on_cleanup(move || close_menu.remove());

    let theme_btn = move |t: Theme, icon: Ic, label: &'static str| {
        view! {
            <button on:click=move |_| ctx.set_theme(t)>
                <Icon icon=icon size=16/>{label}
                {move || (ctx.theme.get() == t).then(|| view! { <span class="right"><Icon icon=Ic::Check size=14/></span> })}
            </button>
        }
    };

    view! {
        <aside class="sidebar" class:collapsed=move || ctx.sidebar_collapsed.get()>
            <div class="brand"><div class="logo">"GL"</div><span class="brand-text">"GaLa-AI"</span></div>
            <nav class="side-nav">
                {groups}
                <div class="nav-label">"System"</div>
                {item(Route::Settings, Ic::Settings, "Einstellungen", "Alt+0".into())}
            </nav>
            <div class="side-foot menu-wrap">
                <button class="user-chip" title="Konto"
                    on:click=move |e| { e.stop_propagation(); menu.update(|m| *m = !*m); }>
                    <span class="avatar">{move || fmt::initials(&user_name())}</span>
                    <span class="who">{user_name}<small>{role}</small></span>
                </button>
                {move || menu.get().then(|| view! {
                    <div class="menu up" on:click=|e| e.stop_propagation()>
                        <div class="menu-label">"Darstellung"</div>
                        {theme_btn(Theme::System, Ic::Settings, "Wie Windows")}
                        {theme_btn(Theme::Light, Ic::Sun, "Hell")}
                        {theme_btn(Theme::Dark, Ic::Moon, "Dunkel")}
                        <div class="sep"></div>
                        <button on:click=move |_| { menu.set(false); ctx.go(Route::Settings); }><Icon icon=Ic::Settings size=16/>"Einstellungen"</button>
                        <button class="danger" on:click=move |_| { menu.set(false); logout(ctx); }><Icon icon=Ic::Logout size=16/>"Abmelden"</button>
                    </div>
                })}
            </div>
        </aside>
    }
}

#[component]
fn Topbar() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let section_title = move || ctx.route.get().title();
    let is_detail = move || ctx.route.get() != ctx.route.get().section();
    let update_version = move || match ctx.update.get() {
        UpdateState::Available(i) => Some(i.version),
        _ => None,
    };
    view! {
        <header class="topbar">
            <button class="icon-btn" title="Seitenleiste ein-/ausklappen (Strg+B)" on:click=move |_| ctx.toggle_sidebar()><Icon icon=Ic::Menu/></button>
            <button class="icon-btn" title="Zurück (Alt+←)" disabled=move || !ctx.can_back() on:click=move |_| ctx.back()><Icon icon=Ic::ChevronLeft/></button>
            <button class="icon-btn" title="Vor (Alt+→)" disabled=move || !ctx.can_forward() on:click=move |_| ctx.forward()><Icon icon=Ic::ChevronRight/></button>
            <div class="crumbs">
                {move || if is_detail() {
                    let section = ctx.route.get().section();
                    view! {
                        <button class="link" on:click=move |_| ctx.go(section.clone())>{section_title()}</button>
                        <Icon icon=Ic::ChevronRight size=14/>
                        <span class="current">{move || ctx.crumb.get().unwrap_or_else(|| "…".into())}</span>
                    }.into_any()
                } else {
                    view! { <span class="current">{section_title()}</span> }.into_any()
                }}
            </div>
            <button class="search-trigger" title="Suchen und Befehle (Strg+K)" on:click=move |_| ctx.palette.set(true)>
                <Icon icon=Ic::Search size=16/>
                <span class="grow">"Suchen oder Befehl …"</span>
                <Kbd keys="Strg K"/>
            </button>
            {move || ctx.offline.get().then(|| view! {
                <span class="status-pill warn" title="Server nicht erreichbar"><span class="dot danger"></span>"Offline"</span>
            })}
            {move || update_version().map(|v| view! {
                <button class="status-pill info" title="Update installieren" on:click=move |_| ctx.go(Route::Settings)>
                    <Icon icon=Ic::Download size=14/>{format!("Version {v}")}
                </button>
            })}
        </header>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_nav_only_digit_row() {
        assert_eq!(alt_nav_target("Digit1"), Some(Route::Dashboard));
        assert_eq!(alt_nav_target("Digit2"), Some(Route::Offers));
        assert_eq!(alt_nav_target("Digit9"), Some(Route::Suppliers));
        assert_eq!(alt_nav_target("Digit0"), Some(Route::Settings));
        assert_eq!(alt_nav_target("Digit10"), None);
        assert_eq!(alt_nav_target("Numpad2"), None);
        assert_eq!(alt_nav_target("KeyA"), None);
    }
}
