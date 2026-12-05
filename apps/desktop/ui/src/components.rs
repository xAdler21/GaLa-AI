//! Gemeinsame Bausteine der Oberfläche: Symbole, Seitenkopf, Abzeichen, Leer- und
//! Ladezustände, Dialoge, Meldungen und Formularfelder. Seiten bauen nur hieraus und aus
//! den Klassen in `styles.css`, damit alles gleich aussieht.

use std::cell::RefCell;

use api_types::client::{CustomerKind, LvStatus, ProjectStatus};
use chrono::NaiveDate;
use leptos::ev;
use leptos::prelude::*;
use lv_model::Decimal;
use wasm_bindgen::JsCast;

use crate::fmt;
use crate::state::{Ctx, ToastKind, next_id};

// --- Symbole ---------------------------------------------------------------------------------

/// Strich-Symbole (24×24, `currentColor`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ic {
    Home,
    File,
    Folder,
    Users,
    Bell,
    Euro,
    Chat,
    Settings,
    Plus,
    Trash,
    Copy,
    Printer,
    Download,
    Upload,
    Search,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    X,
    Check,
    Alert,
    External,
    Edit,
    Archive,
    Refresh,
    Calendar,
    Menu,
    User,
    Logout,
    Sun,
    Moon,
    Building,
    MapPin,
    Phone,
    Mail,
    Clock,
    Sparkles,
    Info,
}

fn icon_svg(i: Ic) -> &'static str {
    match i {
        Ic::Home => {
            r#"<path d="M3 10.5 12 3l9 7.5"/><path d="M5 9.5V21h14V9.5"/><path d="M10 21v-6h4v6"/>"#
        }
        Ic::File => {
            r#"<path d="M14 3H6a1 1 0 0 0-1 1v16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8z"/><path d="M14 3v5h5"/><path d="M9 13h6M9 17h6"/>"#
        }
        Ic::Folder => {
            r#"<path d="M3 6a1 1 0 0 1 1-1h5l2 2h9a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z"/>"#
        }
        Ic::Users => {
            r#"<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20c.6-3.4 3.2-5.5 6.5-5.5s5.9 2.1 6.5 5.5"/><path d="M16 4.6a3.5 3.5 0 0 1 0 6.8M18 14.8c1.8.8 3 2.6 3.5 5.2"/>"#
        }
        Ic::Bell => {
            r#"<path d="M6 9a6 6 0 0 1 12 0c0 6 2.5 7.5 2.5 7.5h-17S6 15 6 9"/><path d="M10 20a2 2 0 0 0 4 0"/>"#
        }
        Ic::Euro => r#"<path d="M17.5 6.5A7 7 0 1 0 17.5 17.5"/><path d="M4 10h9M4 14h9"/>"#,
        Ic::Chat => r#"<path d="M4 5h16a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H9l-5 4V6a1 1 0 0 1 1-1z"/>"#,
        Ic::Settings => {
            r#"<circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1 7 17M17 7l2.1-2.1"/>"#
        }
        Ic::Plus => r#"<path d="M12 5v14M5 12h14"/>"#,
        Ic::Trash => {
            r#"<path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13"/><path d="M10 11v6M14 11v6"/>"#
        }
        Ic::Copy => {
            r#"<rect x="8" y="8" width="12" height="12" rx="1.5"/><path d="M16 8V5a1 1 0 0 0-1-1H5a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h3"/>"#
        }
        Ic::Printer => {
            r#"<path d="M7 9V3h10v6"/><rect x="3" y="9" width="18" height="8" rx="1.5"/><path d="M7 14h10v7H7z"/>"#
        }
        Ic::Download => r#"<path d="M12 4v11M7 10l5 5 5-5"/><path d="M4 19h16"/>"#,
        Ic::Upload => r#"<path d="M12 20V9M7 14l5-5 5 5"/><path d="M4 5h16"/>"#,
        Ic::Search => r#"<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4.5 4.5"/>"#,
        Ic::ChevronLeft => r#"<path d="m15 5-7 7 7 7"/>"#,
        Ic::ChevronRight => r#"<path d="m9 5 7 7-7 7"/>"#,
        Ic::ChevronDown => r#"<path d="m5 9 7 7 7-7"/>"#,
        Ic::X => r#"<path d="M6 6l12 12M18 6 6 18"/>"#,
        Ic::Check => r#"<path d="m5 12.5 4.5 4.5L19 7.5"/>"#,
        Ic::Alert => r#"<path d="M12 3 2 20h20z"/><path d="M12 10v4.5M12 17.5v.5"/>"#,
        Ic::External => {
            r#"<path d="M14 4h6v6M20 4l-9 9"/><path d="M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/>"#
        }
        Ic::Edit => r#"<path d="M4 20h4L19 9l-4-4L4 16z"/><path d="m13.5 6.5 4 4"/>"#,
        Ic::Archive => {
            r#"<rect x="3" y="4" width="18" height="5" rx="1"/><path d="M5 9v10a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V9M10 13h4"/>"#
        }
        Ic::Refresh => {
            r#"<path d="M20 11a8 8 0 0 0-14.6-4.5L4 8"/><path d="M4 4v4h4"/><path d="M4 13a8 8 0 0 0 14.6 4.5L20 16"/><path d="M20 20v-4h-4"/>"#
        }
        Ic::Calendar => {
            r#"<rect x="3.5" y="5" width="17" height="15" rx="1.5"/><path d="M3.5 10h17M8 3v4M16 3v4"/>"#
        }
        Ic::Menu => r#"<path d="M4 6h16M4 12h16M4 18h16"/>"#,
        Ic::User => {
            r#"<circle cx="12" cy="8" r="4"/><path d="M4 21c.8-4 4-6.5 8-6.5s7.2 2.5 8 6.5"/>"#
        }
        Ic::Logout => {
            r#"<path d="M15 4h4a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1h-4"/><path d="M10 8l-4 4 4 4M6 12h10"/>"#
        }
        Ic::Sun => {
            r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M2 12h2M20 12h2M5 5l1.4 1.4M17.6 17.6 19 19M5 19l1.4-1.4M17.6 6.4 19 5"/>"#
        }
        Ic::Moon => r#"<path d="M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z"/>"#,
        Ic::Building => {
            r#"<path d="M4 21V4a1 1 0 0 1 1-1h9a1 1 0 0 1 1 1v17M15 9h4a1 1 0 0 1 1 1v11M2 21h20"/><path d="M8 7h3M8 11h3M8 15h3"/>"#
        }
        Ic::MapPin => {
            r#"<path d="M12 21s7-6.2 7-11.5A7 7 0 0 0 5 9.5C5 14.8 12 21 12 21z"/><circle cx="12" cy="9.5" r="2.5"/>"#
        }
        Ic::Phone => {
            r#"<path d="M5 3h4l2 5-2.5 1.5a11 11 0 0 0 6 6L16 13l5 2v4a2 2 0 0 1-2 2A16 16 0 0 1 3 5a2 2 0 0 1 2-2"/>"#
        }
        Ic::Mail => {
            r#"<rect x="3" y="5" width="18" height="14" rx="1.5"/><path d="m3.5 6 8.5 7 8.5-7"/>"#
        }
        Ic::Clock => r#"<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>"#,
        Ic::Sparkles => {
            r#"<path d="M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z"/><path d="M19 15l.8 2.2L22 18l-2.2.8L19 21l-.8-2.2L16 18l2.2-.8z"/>"#
        }
        Ic::Info => r#"<circle cx="12" cy="12" r="8.5"/><path d="M12 11v5.5M12 7.5v.5"/>"#,
    }
}

#[component]
pub fn Icon(icon: Ic, #[prop(optional)] size: Option<u32>) -> impl IntoView {
    let size = size.unwrap_or(18).to_string();
    view! {
        <svg class="icon" width=size.clone() height=size viewBox="0 0 24 24" fill="none"
            stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"
            aria-hidden="true" inner_html=icon_svg(icon)></svg>
    }
}

// --- Seitenkopf, Karten, Abzeichen ----------------------------------------------------------

/// Kopf einer Seite: Titel, Untertitel, rechts Aktionen (Kinder).
#[component]
pub fn PageHeader(
    #[prop(into)] title: Signal<String>,
    #[prop(optional, into)] subtitle: Option<Signal<String>>,
    #[prop(optional)] children: Option<Children>,
) -> impl IntoView {
    view! {
        <div class="page-header">
            <div class="page-title">
                <h1>{move || title.get()}</h1>
                {subtitle.map(|s| view! { <p class="muted">{move || s.get()}</p> })}
            </div>
            <div class="page-actions">{children.map(|c| c())}</div>
        </div>
    }
}

/// Farbton eines Abzeichens.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Neutral,
    Info,
    Ok,
    Warn,
    Danger,
    Accent,
}

impl Tone {
    pub fn class(self) -> &'static str {
        match self {
            Tone::Neutral => "badge",
            Tone::Info => "badge info",
            Tone::Ok => "badge ok",
            Tone::Warn => "badge warn",
            Tone::Danger => "badge danger",
            Tone::Accent => "badge accent",
        }
    }
}

#[component]
pub fn Badge(tone: Tone, #[prop(into)] label: String) -> impl IntoView {
    view! { <span class=tone.class()>{label}</span> }
}

pub fn lv_status_tone(s: LvStatus) -> Tone {
    match s {
        LvStatus::Entwurf => Tone::Neutral,
        LvStatus::Abgegeben => Tone::Info,
        LvStatus::Beauftragt => Tone::Ok,
        LvStatus::Verloren => Tone::Danger,
        LvStatus::Zurueckgezogen => Tone::Warn,
    }
}

pub fn project_status_tone(s: ProjectStatus) -> Tone {
    match s {
        ProjectStatus::Anfrage => Tone::Neutral,
        ProjectStatus::Angebot => Tone::Info,
        ProjectStatus::Auftrag => Tone::Accent,
        ProjectStatus::Ausfuehrung => Tone::Warn,
        ProjectStatus::Abgerechnet => Tone::Ok,
        ProjectStatus::Abgeschlossen => Tone::Ok,
        ProjectStatus::Verloren => Tone::Danger,
    }
}

#[component]
pub fn LvStatusBadge(status: LvStatus) -> impl IntoView {
    view! { <Badge tone=lv_status_tone(status) label=status.label()/> }
}

#[component]
pub fn ProjectStatusBadge(status: ProjectStatus) -> impl IntoView {
    view! { <Badge tone=project_status_tone(status) label=status.label()/> }
}

#[component]
pub fn CustomerKindBadge(kind: CustomerKind) -> impl IntoView {
    view! { <Badge tone=Tone::Neutral label=kind.label()/> }
}

/// Abgabetermin mit Ampel: überfällig rot, ≤ 3 Tage gelb.
#[component]
pub fn DueBadge(due: NaiveDate) -> impl IntoView {
    let today = fmt::today();
    let days = (due - today).num_days();
    let tone = if days < 0 {
        Tone::Danger
    } else if days <= 3 {
        Tone::Warn
    } else {
        Tone::Neutral
    };
    let label = if days < 0 {
        format!("überfällig ({})", fmt::date(due))
    } else {
        fmt::relative(due, today)
    };
    view! { <span class=tone.class() title=fmt::date(due)><Icon icon=Ic::Clock size=12/>{label}</span> }
}

/// Kennzahl-Kachel.
#[component]
pub fn Stat(
    #[prop(into)] label: String,
    #[prop(into)] value: Signal<String>,
    #[prop(optional, into)] hint: Option<Signal<String>>,
    #[prop(optional)] icon: Option<Ic>,
    #[prop(optional)] on_click: Option<Callback<()>>,
) -> impl IntoView {
    let clickable = on_click.is_some();
    view! {
        <div class="stat" class:clickable=clickable
            on:click=move |_| { if let Some(cb) = on_click { cb.run(()) } }>
            <div class="stat-label">{icon.map(|i| view! { <Icon icon=i size=16/> })}{label}</div>
            <div class="stat-value">{move || value.get()}</div>
            {hint.map(|h| view! { <div class="stat-hint">{move || h.get()}</div> })}
        </div>
    }
}

// --- Leer-, Lade- und Fehlerzustände --------------------------------------------------------

#[component]
pub fn EmptyState(
    icon: Ic,
    #[prop(into)] title: String,
    #[prop(optional, into)] text: Option<String>,
    #[prop(optional)] children: Option<Children>,
) -> impl IntoView {
    view! {
        <div class="empty">
            <div class="empty-icon"><Icon icon=icon size=28/></div>
            <div class="empty-title">{title}</div>
            {text.map(|t| view! { <p class="muted">{t}</p> })}
            {children.map(|c| view! { <div class="empty-actions">{c()}</div> })}
        </div>
    }
}

#[component]
pub fn Spinner(#[prop(optional, into)] label: Option<String>) -> impl IntoView {
    view! {
        <div class="loading" role="status">
            <span class="spinner"></span>
            <span class="muted">{label.unwrap_or_else(|| "Wird geladen …".into())}</span>
        </div>
    }
}

/// Platzhalterzeilen, solange eine Tabelle lädt.
#[component]
pub fn Skeleton(#[prop(optional)] rows: Option<usize>) -> impl IntoView {
    let rows = rows.unwrap_or(6);
    view! {
        <div class="skeleton" aria-hidden="true">
            {(0..rows).map(|i| view! { <div class="sk-row" style=format!("width:{}%", 100 - (i * 7) % 30)></div> }).collect_view()}
        </div>
    }
}

/// Fehler beim Laden mit „Erneut versuchen“.
#[component]
pub fn LoadError(#[prop(into)] message: String, on_retry: Callback<()>) -> impl IntoView {
    view! {
        <div class="load-error">
            <Icon icon=Ic::Alert size=20/>
            <span>{message}</span>
            <button class="btn ghost sm" on:click=move |_| on_retry.run(())><Icon icon=Ic::Refresh size=14/>"Erneut versuchen"</button>
        </div>
    }
}

// --- Dialoge -------------------------------------------------------------------------------

thread_local! {
    /// Offene Overlays (Dialoge, Palette), das oberste zuletzt, mit dem vorher fokussierten
    /// Element. Jedes hat einen eigenen Tasten-Listener; nur das oberste darf reagieren.
    static OVERLAYS: RefCell<Vec<(u64, Option<web_sys::HtmlElement>)>> = const { RefCell::new(Vec::new()) };
}

fn overlay_push(id: u64, prev: Option<web_sys::HtmlElement>) {
    OVERLAYS.with_borrow_mut(|s| s.push((id, prev)));
}

fn overlay_remove(id: u64) -> Option<web_sys::HtmlElement> {
    OVERLAYS.with_borrow_mut(|s| {
        let i = s.iter().position(|o| o.0 == id)?;
        s.remove(i).1
    })
}

/// Ist `id` das oberste offene Overlay?
pub fn overlay_on_top(id: u64) -> bool {
    OVERLAYS.with_borrow(|s| s.last().map(|o| o.0) == Some(id))
}

/// Meldet ein Overlay an (im Komponenten-Körper aufrufen). Beim Schließen bekommt das zuvor
/// fokussierte Element den Fokus zurück.
pub fn overlay_open() -> u64 {
    let id = next_id();
    let prev = document()
        .active_element()
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok());
    overlay_push(id, prev);
    on_cleanup(move || {
        if let Some(el) = overlay_remove(id).filter(|el| el.is_connected()) {
            let _ = el.focus();
        }
    });
    id
}

const FOCUSABLE: &str = "button:not([disabled]), [href], input:not([disabled]),     select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex='-1'])";

/// Hält Tab und Umschalt+Tab innerhalb von `root`.
fn trap_tab(root: &web_sys::HtmlElement, e: &web_sys::KeyboardEvent) {
    let Ok(nodes) = root.query_selector_all(FOCUSABLE) else {
        return;
    };
    let list: Vec<web_sys::HtmlElement> = (0..nodes.length())
        .filter_map(|i| nodes.get(i)?.dyn_into().ok())
        .collect();
    let Some(last) = list.len().checked_sub(1) else {
        e.prevent_default();
        return;
    };
    let active = document().active_element();
    let cur = active.and_then(|a| list.iter().position(|x| a.is_same_node(Some(x))));
    let wrap = match cur {
        None => true,
        Some(i) if e.shift_key() => i == 0,
        Some(i) => i == last,
    };
    if wrap {
        e.prevent_default();
        let _ = list[if e.shift_key() { last } else { 0 }].focus();
    }
}

/// Modaler Dialog. Schließt mit Esc, Klick auf den Hintergrund oder ×. Fokussiert beim Öffnen
/// das Element mit `autofocus` oder das erste Feld im Inhalt, hält Tab im Dialog und gibt den
/// Fokus beim Schließen zurück.
#[component]
pub fn Modal(
    #[prop(into)] title: Signal<String>,
    on_close: Callback<()>,
    #[prop(optional)] wide: bool,
    children: Children,
    #[prop(optional)] footer: Option<ChildrenFn>,
) -> impl IntoView {
    let id = overlay_open();
    let dialog = NodeRef::<leptos::html::Div>::new();
    let handle = window_event_listener(ev::keydown, move |e| {
        // Darunterliegende Dialoge und die Palette bleiben offen.
        if e.default_prevented() || !overlay_on_top(id) {
            return;
        }
        match e.key().as_str() {
            "Escape" => {
                e.prevent_default();
                on_close.run(());
            }
            "Tab" => {
                if let Some(el) = dialog.get_untracked() {
                    trap_tab(&el, &e);
                }
            }
            _ => {}
        }
    });
    on_cleanup(move || handle.remove());
    // `autofocus` wirkt bei nachträglich eingefügten Elementen nicht, daher per Code.
    Effect::new(move |_| {
        let Some(el) = dialog.get() else { return };
        let first = el.query_selector("[autofocus]").ok().flatten().or_else(|| {
            el.query_selector(".modal-body")
                .ok()
                .flatten()?
                .query_selector(FOCUSABLE)
                .ok()
                .flatten()
        });
        match first.and_then(|f| f.dyn_into::<web_sys::HtmlElement>().ok()) {
            Some(f) => _ = f.focus(),
            None => _ = el.focus(),
        }
    });
    let title_id = format!("modal-title-{id}");
    let labelledby = title_id.clone();
    view! {
        <div class="modal-backdrop" on:mousedown=move |e| {
            // Nur echte Klicks auf den Hintergrund, nicht Markieren im Dialog.
            if event_target::<web_sys::HtmlElement>(&e).class_name() == "modal-backdrop" { on_close.run(()) }
        }>
            <div class="modal" class:wide=wide role="dialog" aria-modal="true" aria-labelledby=labelledby
                tabindex="-1" node_ref=dialog>
                <div class="modal-head">
                    <h2 id=title_id>{move || title.get()}</h2>
                    <button class="icon-btn" title="Schließen (Esc)" on:click=move |_| on_close.run(())><Icon icon=Ic::X/></button>
                </div>
                <div class="modal-body">{children()}</div>
                {footer.map(|f| view! { <div class="modal-foot">{f()}</div> })}
            </div>
        </div>
    }
}

/// Bestätigungsdialog für `Ctx::confirm` (einmal in der Hauptansicht).
#[component]
pub fn ConfirmHost() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    move || {
        ctx.confirm_req.get().map(|req| {
            let close = Callback::new(move |_| ctx.confirm_req.set(None));
            let on_yes = req.on_yes.clone();
            let yes = move |_| {
                ctx.confirm_req.set(None);
                on_yes();
            };
            let btn = if req.danger { "btn danger-solid" } else { "btn" };
            view! {
                <Modal title=req.title.clone() on_close=close>
                    <p class="confirm-text">{req.message.clone()}</p>
                    <div class="modal-foot inline">
                        <button class="btn ghost" on:click=move |_| close.run(())>"Abbrechen"</button>
                        <button class=btn autofocus on:click=yes>{req.confirm.clone()}</button>
                    </div>
                </Modal>
            }
        })
    }
}

/// Meldungen unten rechts.
#[component]
pub fn ToastHost() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    view! {
        <div class="toasts" aria-live="polite">
            <For each=move || ctx.toasts.get() key=|t| t.id let:t>
                {
                    let id = t.id;
                    let (class, icon) = match t.kind {
                        ToastKind::Ok => ("toast ok", Ic::Check),
                        ToastKind::Info => ("toast info", Ic::Info),
                        ToastKind::Error => ("toast error", Ic::Alert),
                    };
                    view! {
                        <div class=class>
                            <Icon icon=icon size=16/>
                            <span>{t.text}</span>
                            <button class="icon-btn" title="Schließen"
                                on:click=move |_| ctx.toasts.update(|v| v.retain(|x| x.id != id))><Icon icon=Ic::X size=14/></button>
                        </div>
                    }
                }
            </For>
        </div>
    }
}

// --- Formularfelder ------------------------------------------------------------------------

/// Einzeiliges Textfeld mit Beschriftung.
#[component]
pub fn TextField(
    #[prop(into)] label: String,
    value: RwSignal<String>,
    #[prop(optional, into)] placeholder: Option<String>,
    #[prop(optional, into)] input_type: Option<String>,
    #[prop(optional)] required: bool,
    #[prop(optional)] autofocus: bool,
    #[prop(optional, into)] hint: Option<String>,
    #[prop(optional)] maxlength: Option<u32>,
) -> impl IntoView {
    view! {
        <label class="field">
            <span class="field-label">{label}{required.then(|| view! { <span class="req">" *"</span> })}</span>
            <input
                type=input_type.unwrap_or_else(|| "text".into())
                placeholder=placeholder.unwrap_or_default()
                autofocus=autofocus
                maxlength=maxlength.map(|m| m.to_string())
                prop:value=move || value.get()
                on:input=move |e| value.set(event_target_value(&e))
            />
            {hint.map(|h| view! { <span class="field-hint">{h}</span> })}
        </label>
    }
}

/// Mehrzeiliges Textfeld.
#[component]
pub fn TextArea(
    #[prop(into)] label: String,
    value: RwSignal<String>,
    #[prop(optional)] rows: Option<u32>,
    #[prop(optional, into)] placeholder: Option<String>,
) -> impl IntoView {
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <textarea rows=rows.unwrap_or(3).to_string() placeholder=placeholder.unwrap_or_default()
                prop:value=move || value.get()
                on:input=move |e| value.set(event_target_value(&e))></textarea>
        </label>
    }
}

/// Auswahlliste über `(Wert, Anzeige)`-Paare.
#[component]
pub fn SelectField(
    #[prop(into)] label: String,
    value: RwSignal<String>,
    #[prop(into)] options: Signal<Vec<(String, String)>>,
) -> impl IntoView {
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <select prop:value=move || value.get() on:change=move |e| value.set(event_target_value(&e))>
                {move || options.get().into_iter().map(|(v, l)| {
                    let selected = value.get_untracked() == v;
                    view! { <option value=v selected=selected>{l}</option> }
                }).collect_view()}
            </select>
        </label>
    }
}

/// Datumsfeld (`<input type=date>`), leer = `None`.
#[component]
pub fn DateField(
    #[prop(into)] label: String,
    value: RwSignal<Option<NaiveDate>>,
    #[prop(optional)] required: bool,
) -> impl IntoView {
    view! {
        <label class="field">
            <span class="field-label">{label}{required.then(|| view! { <span class="req">" *"</span> })}</span>
            <input type="date"
                prop:value=move || value.get().map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default()
                on:change=move |e| value.set(NaiveDate::parse_from_str(&event_target_value(&e), "%Y-%m-%d").ok())
            />
        </label>
    }
}

/// Zahlenfeld mit deutscher Eingabe (Komma); ungültige Eingaben werden rot markiert und
/// setzen den Wert nicht.
#[component]
pub fn DecimalField(
    #[prop(into)] label: String,
    value: RwSignal<Decimal>,
    #[prop(optional, into)] suffix: Option<String>,
    #[prop(optional, into)] hint: Option<String>,
) -> impl IntoView {
    let text = RwSignal::new(fmt::num(value.get_untracked(), 0));
    let invalid = RwSignal::new(false);
    // Wert von außen geändert (z. B. Neuladen): Text nachziehen, solange er gültig ist.
    Effect::new(move |_| {
        let v = value.get();
        if !invalid.get_untracked() && fmt::parse_decimal(&text.get_untracked()) != Some(v) {
            text.set(fmt::num(v, 0));
        }
    });
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <div class="input-affix" class:invalid=move || invalid.get()>
                <input inputmode="decimal" prop:value=move || text.get()
                    on:input=move |e| {
                        let t = event_target_value(&e);
                        match fmt::parse_decimal(&t).or_else(|| t.trim().is_empty().then_some(Decimal::ZERO)) {
                            Some(d) => { invalid.set(false); value.set(d); }
                            None => invalid.set(true),
                        }
                        text.set(t);
                    }
                    on:blur=move |_| if !invalid.get_untracked() { text.set(fmt::num(value.get_untracked(), 0)) }
                />
                {suffix.map(|s| view! { <span class="affix">{s}</span> })}
            </div>
            {hint.map(|h| view! { <span class="field-hint">{h}</span> })}
        </label>
    }
}

/// Kontrollkästchen.
#[component]
pub fn CheckField(#[prop(into)] label: String, value: RwSignal<bool>) -> impl IntoView {
    view! {
        <label class="check">
            <input type="checkbox" prop:checked=move || value.get()
                on:change=move |e| value.set(event_target_checked(&e))/>
            <span>{label}</span>
        </label>
    }
}

/// Suchfeld; schreibt nach kurzer Pause in `value` (Esc leert).
#[component]
pub fn SearchBox(
    value: RwSignal<String>,
    #[prop(optional, into)] placeholder: Option<String>,
    #[prop(optional)] autofocus: bool,
) -> impl IntoView {
    let text = RwSignal::new(value.get_untracked());
    let generation = StoredValue::new(0u64);
    let commit = move |t: String| {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        leptos::task::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(250).await;
            if generation.try_get_value() == Some(mine) {
                value.try_set(t);
            }
        });
    };
    view! {
        <div class="search">
            <Icon icon=Ic::Search size=16/>
            <input type="search" placeholder=placeholder.unwrap_or_else(|| "Suchen …".into())
                autofocus=autofocus
                prop:value=move || text.get()
                on:input=move |e| { let t = event_target_value(&e); text.set(t.clone()); commit(t); }
                on:keydown=move |e| if e.key() == "Escape" && !text.get_untracked().is_empty() {
                    e.stop_propagation();
                    text.set(String::new());
                    value.set(String::new());
                }
            />
        </div>
    }
}

/// Reiter: `(Schlüssel, Beschriftung)`.
#[component]
pub fn Tabs(
    active: RwSignal<&'static str>,
    tabs: Vec<(&'static str, &'static str)>,
) -> impl IntoView {
    view! {
        <div class="tabs" role="tablist">
            {tabs.into_iter().map(|(k, l)| view! {
                <button role="tab" class:active=move || active.get() == k on:click=move |_| active.set(k)>{l}</button>
            }).collect_view()}
        </div>
    }
}

/// Schlüssel/Wert-Liste.
#[component]
pub fn KeyValues(items: Vec<(&'static str, String)>) -> impl IntoView {
    view! {
        <dl class="kv">
            {items.into_iter().filter(|(_, v)| !v.trim().is_empty()).map(|(k, v)| view! {
                <dt>{k}</dt><dd>{v}</dd>
            }).collect_view()}
        </dl>
    }
}

/// Tastenkürzel-Anzeige, z. B. `Strg K`.
#[component]
pub fn Kbd(#[prop(into)] keys: String) -> impl IntoView {
    view! { <span class="kbd">{keys}</span> }
}

/// Kopiert Text in die Zwischenablage (über `navigator.clipboard`, ohne instabile web-sys-APIs).
pub fn copy_to_clipboard(text: &str) -> bool {
    use wasm_bindgen::{JsCast, JsValue};
    let Some(window) = web_sys::window() else {
        return false;
    };
    let nav = js_sys::Reflect::get(&window, &JsValue::from_str("navigator")).ok();
    let clip = nav.and_then(|n| js_sys::Reflect::get(&n, &JsValue::from_str("clipboard")).ok());
    let Some(clip) = clip.filter(|c| !c.is_undefined()) else {
        return false;
    };
    let Ok(f) = js_sys::Reflect::get(&clip, &JsValue::from_str("writeText")) else {
        return false;
    };
    let Ok(f) = f.dyn_into::<js_sys::Function>() else {
        return false;
    };
    f.call1(&clip, &JsValue::from_str(text)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_topmost_overlay_reacts() {
        overlay_push(1, None);
        overlay_push(2, None);
        assert!(overlay_on_top(2));
        assert!(!overlay_on_top(1));
        // Der untere schließt zuerst (z. B. Seitenwechsel): der obere bleibt oben.
        assert!(overlay_remove(1).is_none());
        assert!(overlay_on_top(2));
        overlay_remove(2);
        assert!(!overlay_on_top(2));
        assert!(overlay_remove(2).is_none());
    }
}
