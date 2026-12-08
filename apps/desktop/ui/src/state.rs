//! Gemeinsamer Zustand der Oberfläche: Bildschirm, Navigation mit Verlauf, Meldungen
//! (Toasts), Bestätigungsdialog, Einstellungen im Browser-Speicher und die Abläufe (Start,
//! Health-Abfrage, Update-Prüfung).

use std::sync::Arc;

use api_types::client::{ApiError, ChatResponse, HealthResponse, MaintenanceInfo, Role, UserInfo};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;

use crate::tauri::{self, UpdateInfo};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Boot,
    Setup,
    Login,
    Main,
    Unreachable,
}

/// Seite in der Hauptansicht. IDs gehören zur Route, damit „Zurück“ dorthin führt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Dashboard,
    Offers,
    Offer(Uuid),
    /// Druckansicht des Angebots (Angebotsschreiben).
    OfferPrint(Uuid),
    Projects,
    Project(Uuid),
    Customers,
    Customer(Uuid),
    Reminders,
    Prices,
    Chat,
    Inquiries,
    Inquiry(Uuid),
    Suppliers,
    Settings,
}

impl Route {
    /// Hauptbereich in der Seitenleiste.
    pub fn section(&self) -> Route {
        match self {
            Route::Offer(_) | Route::OfferPrint(_) => Route::Offers,
            Route::Project(_) => Route::Projects,
            Route::Customer(_) => Route::Customers,
            Route::Inquiry(_) => Route::Inquiries,
            r => r.clone(),
        }
    }

    pub fn title(&self) -> &'static str {
        match self.section() {
            Route::Dashboard => "Übersicht",
            Route::Offers => "Angebote",
            Route::Projects => "Projekte",
            Route::Customers => "Kunden",
            Route::Reminders => "Wiedervorlagen",
            Route::Prices => "Preisauskunft",
            Route::Chat => "Assistent",
            Route::Inquiries => "Preisanfragen",
            Route::Suppliers => "Lieferanten",
            Route::Settings => "Einstellungen",
            _ => "",
        }
    }

    /// Für den Browser-Speicher (letzte Seite beim Start).
    fn key(&self) -> Option<&'static str> {
        match self {
            Route::Dashboard => Some("dashboard"),
            Route::Offers => Some("offers"),
            Route::Projects => Some("projects"),
            Route::Customers => Some("customers"),
            Route::Reminders => Some("reminders"),
            Route::Prices => Some("prices"),
            Route::Chat => Some("chat"),
            Route::Inquiries => Some("inquiries"),
            Route::Suppliers => Some("suppliers"),
            Route::Settings => Some("settings"),
            _ => None,
        }
    }

    fn from_key(k: &str) -> Option<Route> {
        [
            Route::Dashboard,
            Route::Offers,
            Route::Projects,
            Route::Customers,
            Route::Reminders,
            Route::Prices,
            Route::Chat,
            Route::Inquiries,
            Route::Suppliers,
            Route::Settings,
        ]
        .into_iter()
        .find(|r| r.key() == Some(k))
    }
}

/// Auftrag an eine Seite, der beim Öffnen ausgeführt wird (z. B. aus der Befehlspalette).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    NewCustomer,
    NewProject {
        customer: Option<Uuid>,
    },
    ImportLv {
        project: Option<Uuid>,
    },
    /// Neue Wiedervorlage, optional schon an Kunde, Projekt oder Angebot gebunden.
    NewReminder {
        customer: Option<Uuid>,
        project: Option<Uuid>,
        lv: Option<Uuid>,
    },
    /// Preisauskunft mit diesem Suchbegriff öffnen.
    PriceSearch(String),
}

#[derive(Clone, PartialEq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Downloading(u64, Option<u64>),
    Failed(String),
}

#[derive(Clone, PartialEq)]
pub enum ChatState {
    /// Läuft noch: was der Assistent gerade tut und der bisher gestreamte Text.
    Pending {
        status: String,
        text: String,
    },
    Done(ChatResponse),
    NotImplemented,
    Failed(String),
}

/// Liegt im globalen Verlauf (`Ctx::chat`) und überlebt den Seitenwechsel. Deshalb
/// `Arc`-Signale: ein `RwSignal` gehörte der Chat-Seite und wäre nach dem Wechsel verworfen
/// (Zugriff darauf = Panik, die Oberfläche hängt).
#[derive(Clone)]
pub struct ChatEntry {
    pub id: u32,
    pub question: String,
    pub state: ArcRwSignal<ChatState>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    Ok,
    Info,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub text: String,
}

/// Bestätigungsdialog; `on_yes` läuft nach „Bestätigen“.
#[derive(Clone)]
pub struct ConfirmReq {
    pub title: String,
    pub message: String,
    pub confirm: String,
    pub danger: bool,
    pub on_yes: Arc<dyn Fn() + Send + Sync>,
}

/// Darstellung: Systemvorgabe, hell oder dunkel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Theme {
    System,
    Light,
    Dark,
}

impl Theme {
    pub fn as_str(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    fn parse(s: &str) -> Theme {
        match s {
            "light" => Theme::Light,
            "dark" => Theme::Dark,
            _ => Theme::System,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Ctx {
    pub screen: RwSignal<Screen>,
    pub route: RwSignal<Route>,
    back_stack: RwSignal<Vec<Route>>,
    fwd_stack: RwSignal<Vec<Route>>,
    pub intent: RwSignal<Option<Intent>>,
    pub health: RwSignal<Option<HealthResponse>>,
    pub offline: RwSignal<bool>,
    pub version: RwSignal<String>,
    pub server: RwSignal<String>,
    pub user: RwSignal<Option<UserInfo>>,
    pub notice: RwSignal<Option<String>>,
    pub fatal: RwSignal<ApiError>,
    pub update: RwSignal<UpdateState>,
    pub chat: RwSignal<Vec<ChatEntry>>,
    pub toasts: RwSignal<Vec<Toast>>,
    pub confirm_req: RwSignal<Option<ConfirmReq>>,
    pub palette: RwSignal<bool>,
    pub theme: RwSignal<Theme>,
    pub sidebar_collapsed: RwSignal<bool>,
    /// Zähler, den Seiten beobachten, um nach Änderungen neu zu laden (z. B. Wiedervorlagen).
    pub refresh: RwSignal<u64>,
    /// Ungespeicherte Eingaben (Warnung vor dem Verlassen der Seite).
    pub dirty: RwSignal<bool>,
    /// Name des geöffneten Datensatzes für die Brotkrumen (setzt die Detailseite).
    pub crumb: RwSignal<Option<String>>,
}

impl Ctx {
    pub fn new() -> Self {
        let theme = Theme::parse(&storage_get("theme").unwrap_or_default());
        let route = storage_get("route")
            .and_then(|k| Route::from_key(&k))
            .unwrap_or(Route::Dashboard);
        let ctx = Self {
            screen: RwSignal::new(Screen::Boot),
            route: RwSignal::new(route),
            back_stack: RwSignal::new(Vec::new()),
            fwd_stack: RwSignal::new(Vec::new()),
            intent: RwSignal::new(None),
            health: RwSignal::new(None),
            offline: RwSignal::new(false),
            version: RwSignal::new(String::new()),
            server: RwSignal::new(String::new()),
            user: RwSignal::new(None),
            notice: RwSignal::new(None),
            fatal: RwSignal::new(ApiError {
                code: String::new(),
                message: String::new(),
            }),
            update: RwSignal::new(UpdateState::Idle),
            chat: RwSignal::new(Vec::new()),
            toasts: RwSignal::new(Vec::new()),
            confirm_req: RwSignal::new(None),
            palette: RwSignal::new(false),
            theme: RwSignal::new(theme),
            sidebar_collapsed: RwSignal::new(storage_get("sidebar") == Some("collapsed".into())),
            refresh: RwSignal::new(0),
            dirty: RwSignal::new(false),
            crumb: RwSignal::new(None),
        };
        apply_theme(theme);
        ctx
    }

    pub fn is_admin(&self) -> bool {
        self.user
            .with(|u| u.as_ref().is_some_and(|u| u.role == Role::Admin))
    }

    /// Führt `f` aus; bei ungespeicherten Eingaben erst nach Rückfrage.
    pub(crate) fn guarded(&self, f: impl Fn() + Send + Sync + 'static) {
        if self.dirty.get_untracked() {
            self.confirm(
                "Ungespeicherte Änderungen",
                "Auf dieser Seite gibt es Eingaben, die noch nicht gespeichert sind. Seite trotzdem verlassen?",
                "Verwerfen und weiter",
                true,
                f,
            );
        } else {
            f();
        }
    }

    /// Öffnet eine Seite und merkt die aktuelle für „Zurück“.
    pub fn go(&self, route: Route) {
        if self.route.get_untracked() == route {
            return;
        }
        let ctx = *self;
        self.guarded(move || ctx.go_now(route.clone()));
    }

    fn go_now(&self, route: Route) {
        let current = self.route.get_untracked();
        if current == route {
            return;
        }
        self.back_stack.update(|s| {
            s.push(current);
            if s.len() > 50 {
                s.remove(0);
            }
        });
        self.fwd_stack.update(Vec::clear);
        self.set_route(route);
    }

    /// Öffnet eine Seite mit einem Auftrag (z. B. „neuer Kunde“).
    pub fn go_with(&self, route: Route, intent: Intent) {
        if self.route.get_untracked() == route {
            // Seite ist schon offen: sie beobachtet `intent` selbst.
            self.intent.set(Some(intent));
            return;
        }
        let ctx = *self;
        // Auftrag erst setzen, wenn wirklich gewechselt wird (Rückfrage kann abgebrochen werden).
        self.guarded(move || {
            ctx.intent.set(Some(intent.clone()));
            ctx.go_now(route.clone());
        });
    }

    /// Nimmt den Auftrag für die Seite (einmalig).
    pub fn take_intent(&self) -> Option<Intent> {
        let i = self.intent.get_untracked();
        if i.is_some() {
            self.intent.set(None);
        }
        i
    }

    pub fn can_back(&self) -> bool {
        self.back_stack.with(|s| !s.is_empty())
    }

    pub fn can_forward(&self) -> bool {
        self.fwd_stack.with(|s| !s.is_empty())
    }

    pub fn back(&self) {
        let ctx = *self;
        self.guarded(move || ctx.back_now());
    }

    fn back_now(&self) {
        let Some(prev) = self.back_stack.try_update(Vec::pop).flatten() else {
            return;
        };
        let current = self.route.get_untracked();
        self.fwd_stack.update(|s| s.push(current));
        self.set_route(prev);
    }

    pub fn forward(&self) {
        let ctx = *self;
        self.guarded(move || ctx.forward_now());
    }

    fn forward_now(&self) {
        let Some(next) = self.fwd_stack.try_update(Vec::pop).flatten() else {
            return;
        };
        let current = self.route.get_untracked();
        self.back_stack.update(|s| s.push(current));
        self.set_route(next);
    }

    fn set_route(&self, route: Route) {
        if let Some(k) = route.key() {
            storage_set("route", k);
        }
        self.dirty.set(false);
        self.crumb.set(None);
        self.route.set(route);
    }

    /// Kurze Meldung unten rechts; verschwindet von selbst.
    pub fn toast(&self, kind: ToastKind, text: impl Into<String>) {
        let text = text.into();
        let id = next_id();
        let toasts = self.toasts;
        toasts.update(|t| {
            t.retain(|x| x.text != text);
            t.push(Toast { id, kind, text });
            if t.len() > 4 {
                t.remove(0);
            }
        });
        let ms = if kind == ToastKind::Error { 8000 } else { 4000 };
        spawn_local(async move {
            TimeoutFuture::new(ms).await;
            toasts.try_update(|t| t.retain(|x| x.id != id));
        });
    }

    pub fn ok(&self, text: impl Into<String>) {
        self.toast(ToastKind::Ok, text);
    }

    pub fn info(&self, text: impl Into<String>) {
        self.toast(ToastKind::Info, text);
    }

    /// Fehler melden: Sitzung/Wartung zentral behandeln, sonst als Meldung zeigen.
    pub fn error(&self, e: &ApiError) {
        self.handle_error(e);
        if !matches!(
            e.code.as_str(),
            "unauthorized" | "maintenance" | "no_server"
        ) {
            self.toast(ToastKind::Error, e.message.clone());
        }
    }

    /// Fragt nach und ruft bei „Ja“ `on_yes` auf.
    pub fn confirm(
        &self,
        title: impl Into<String>,
        message: impl Into<String>,
        confirm: impl Into<String>,
        danger: bool,
        on_yes: impl Fn() + Send + Sync + 'static,
    ) {
        self.confirm_req.set(Some(ConfirmReq {
            title: title.into(),
            message: message.into(),
            confirm: confirm.into(),
            danger,
            on_yes: Arc::new(on_yes),
        }));
    }

    pub fn set_theme(&self, theme: Theme) {
        storage_set("theme", theme.as_str());
        apply_theme(theme);
        self.theme.set(theme);
    }

    pub fn toggle_sidebar(&self) {
        let collapsed = !self.sidebar_collapsed.get_untracked();
        storage_set("sidebar", if collapsed { "collapsed" } else { "open" });
        self.sidebar_collapsed.set(collapsed);
    }

    /// Lässt Seiten, die `refresh` beobachten, neu laden.
    pub fn bump(&self) {
        self.refresh.update(|n| *n += 1);
    }

    /// Aktive Wartung laut letzter Health-Antwort.
    pub fn maintenance(&self) -> Option<MaintenanceInfo> {
        self.health
            .get()
            .map(|h| h.maintenance)
            .filter(|m| m.enabled)
    }

    /// Server verlangt eine neuere App-Version, als wir haben.
    pub fn update_required(&self) -> bool {
        let Some(min) = self.health.get().and_then(|h| h.min_client_version) else {
            return false;
        };
        let parse = |s: &str| semver::Version::parse(s.trim().trim_start_matches('v')).ok();
        match (parse(&min), parse(&self.version.get())) {
            (Some(min), Some(own)) => own < min,
            _ => false,
        }
    }

    /// Zentrale Fehlerbehandlung: 401 führt zur Anmeldung, 503 „maintenance“ löst sofort eine
    /// Health-Abfrage aus.
    pub fn handle_error(&self, e: &ApiError) {
        match e.code.as_str() {
            "unauthorized" => {
                // `user` bleibt stehen: meldet sich derselbe Nutzer wieder an, geht es auf der
                // offenen Seite weiter (siehe Anmeldung).
                if self.screen.get_untracked() == Screen::Login {
                    return;
                }
                self.notice.set(Some(
                    "Die Sitzung ist abgelaufen. Bitte erneut anmelden.".into(),
                ));
                self.screen.set(Screen::Login);
            }
            "maintenance" => {
                let ctx = *self;
                spawn_local(async move { refresh_health(ctx).await });
            }
            "no_server" => self.screen.set(Screen::Setup),
            _ => {}
        }
    }

    /// Nach Abmelden oder Serverwechsel: nichts vom vorigen Nutzer stehen lassen.
    pub fn reset_session(&self) {
        self.user.set(None);
        self.chat.set(Vec::new());
        self.back_stack.set(Vec::new());
        self.fwd_stack.set(Vec::new());
        self.intent.set(None);
        self.dirty.set(false);
        self.crumb.set(None);
        self.route.set(Route::Dashboard);
    }
}

impl Default for Ctx {
    fn default() -> Self {
        Self::new()
    }
}

/// Fortlaufende IDs für Toasts und Chat-Einträge (nie wiederverwendet, auch nicht nach
/// „Neue Unterhaltung“: alte Antworten dürfen nicht in neue Einträge laufen).
pub fn next_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

/// Wert aus dem Browser-Speicher (nur Komfort: fehlt er, gilt der Standard).
pub fn storage_get(key: &str) -> Option<String> {
    storage()?.get_item(&format!("gala.{key}")).ok().flatten()
}

pub fn storage_set(key: &str, value: &str) {
    if let Some(s) = storage() {
        let _ = s.set_item(&format!("gala.{key}"), value);
    }
}

fn apply_theme(theme: Theme) {
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    {
        let _ = el.set_attribute("data-theme", theme.as_str());
    }
}

pub async fn refresh_health(ctx: Ctx) {
    match tauri::health().await {
        Ok(h) => {
            ctx.offline.set(false);
            ctx.health.set(Some(h));
        }
        // Letzten Stand behalten: Eine Wartung bleibt gesperrt, auch wenn der Server gerade
        // neu startet.
        Err(_) => ctx.offline.set(true),
    }
}

/// Dauerschleife: alle 30 s (während Wartung alle 10 s) den Health-Endpunkt abfragen. Endet
/// eine Wartung, wird der Nutzer neu geladen (beim Start in der Wartung fehlte er).
pub async fn health_loop(ctx: Ctx) {
    loop {
        let in_maintenance = ctx
            .health
            .get_untracked()
            .is_some_and(|h| h.maintenance.enabled);
        TimeoutFuture::new(if in_maintenance { 10_000 } else { 30_000 }).await;
        if ctx.server.get_untracked().is_empty() || ctx.screen.get_untracked() == Screen::Setup {
            continue;
        }
        refresh_health(ctx).await;
        let ended = in_maintenance
            && !ctx
                .health
                .get_untracked()
                .is_some_and(|h| h.maintenance.enabled);
        if ended
            && ctx.screen.get_untracked() == Screen::Main
            && ctx.user.get_untracked().is_none()
            && let Ok(u) = tauri::me().await
        {
            ctx.user.set(Some(u));
        }
    }
}

pub async fn check_update(ctx: Ctx) {
    if matches!(
        ctx.update.get_untracked(),
        UpdateState::Checking | UpdateState::Downloading(..)
    ) {
        return;
    }
    ctx.update.set(UpdateState::Checking);
    match tauri::check_update().await {
        Ok(Some(info)) => ctx.update.set(UpdateState::Available(info)),
        Ok(None) => ctx.update.set(UpdateState::UpToDate),
        Err(e) => ctx.update.set(UpdateState::Failed(e.message)),
    }
}

pub async fn install_update(ctx: Ctx) {
    ctx.update.set(UpdateState::Downloading(0, None));
    if let Err(e) = tauri::install_update().await {
        ctx.update.set(UpdateState::Failed(e.message));
    }
    // Bei Erfolg startet die App neu.
}

/// Startablauf; auch nach dem Speichern einer neuen Server-Adresse.
pub async fn start(ctx: Ctx) {
    ctx.screen.set(Screen::Boot);
    let info = match tauri::app_info().await {
        Ok(i) => i,
        Err(e) => {
            ctx.fatal.set(e);
            ctx.screen.set(Screen::Unreachable);
            return;
        }
    };
    ctx.version.set(info.version);
    let Some(server) = info.server_url else {
        ctx.screen.set(Screen::Setup);
        return;
    };
    ctx.server.set(server);
    refresh_health(ctx).await;
    spawn_local(check_update(ctx));
    if !info.has_token {
        ctx.user.set(None);
        ctx.screen.set(Screen::Login);
        return;
    }
    match tauri::me().await {
        Ok(u) => {
            ctx.user.set(Some(u));
            ctx.screen.set(Screen::Main);
        }
        Err(e) => match e.code.as_str() {
            "unauthorized" => ctx.screen.set(Screen::Login),
            // Wartung: Token ist vermutlich gültig; nach der Wartung lädt `health_loop` den
            // Nutzer, ein 401 später führt zur Anmeldung.
            "maintenance" => ctx.screen.set(Screen::Main),
            _ => {
                ctx.fatal.set(e);
                ctx.screen.set(Screen::Unreachable);
            }
        },
    }
}
