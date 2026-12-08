//! Einstellungen: Darstellung, Konto, Verbindung, App-Updates, Firmendaten und eine Übersicht
//! der Tastenkürzel.

use api_types::client::{Company, HealthResponse, Role};
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use lv_model::Decimal;

use crate::api;
use crate::components::{
    DecimalField, Ic, Icon, Kbd, LoadError, PageHeader, Skeleton, Tabs, TextArea, TextField,
};
use crate::fmt;
use crate::shell::{self, NAV};
use crate::state::{Ctx, Screen, Theme, ToastKind, refresh_health};
use crate::tauri;
use crate::updates::UpdatePanel;

const MSG_FORBIDDEN: &str = "Nur Administratoren dürfen die Firmendaten ändern.";

/// IBAN-Prüfziffer (ISO 13616, mod 97) wie im Server; Leerzeichen und Kleinschreibung zählen nicht.
fn iban_ok(raw: &str) -> bool {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if !(15..=34).contains(&s.len()) || !s.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let (head, tail) = s.split_at(4);
    let rem = tail.chars().chain(head.chars()).fold(0u32, |rem, c| {
        // Buchstaben zählen zweistellig (A = 10 … Z = 35).
        let v = c.to_digit(36).unwrap_or(0);
        if v >= 10 {
            (rem * 100 + v) % 97
        } else {
            (rem * 10 + v) % 97
        }
    });
    rem == 1
}

/// Umsatzsteuer und Bindefrist wie im Server prüfen; liefert die Bindefrist in Tagen.
fn check_offer_values(vat: Decimal, days: &str) -> Result<u32, &'static str> {
    if vat < Decimal::ZERO || vat > Decimal::from(100) {
        return Err("Die Umsatzsteuer muss zwischen 0 und 100 % liegen.");
    }
    match days.trim().parse::<u32>() {
        Ok(d) if (1..=365).contains(&d) => Ok(d),
        _ => Err("Die Bindefrist muss eine ganze Zahl von 1 bis 365 Tagen sein."),
    }
}

/// Verbindungsstatus für die Anzeige: (Punktfarbe, Titel, Beschreibung).
fn connection_status(
    offline: bool,
    health: Option<&HealthResponse>,
) -> (&'static str, &'static str, String) {
    if offline {
        return (
            "danger",
            "Nicht erreichbar",
            "Es wird alle 30 Sekunden erneut versucht.".into(),
        );
    }
    match health {
        None => ("", "Unbekannt", "Noch keine Antwort vom Server.".into()),
        Some(h) if h.maintenance.enabled => (
            "warn",
            "Wartung",
            h.maintenance
                .message
                .clone()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| "Der Server wird gerade gewartet.".into()),
        ),
        Some(h) => {
            let mut text = if h.server_version.trim().is_empty() {
                "Server antwortet.".to_string()
            } else {
                format!("Server-Version {}", h.server_version)
            };
            if let Some(min) = h.min_client_version.as_deref().filter(|m| !m.is_empty()) {
                text.push_str(&format!(" · App ab Version {min}"));
            }
            ("ok", "Verbunden", text)
        }
    }
}

/// Eingabefelder der Firmendaten. Liegen auf Seitenebene, damit ein Reiterwechsel nichts verwirft.
#[derive(Clone, Copy)]
struct CompanyForm {
    name: RwSignal<String>,
    street: RwSignal<String>,
    zip: RwSignal<String>,
    city: RwSignal<String>,
    phone: RwSignal<String>,
    email: RwSignal<String>,
    web: RwSignal<String>,
    ust_id: RwSignal<String>,
    tax_nr: RwSignal<String>,
    bank: RwSignal<String>,
    iban: RwSignal<String>,
    bic: RwSignal<String>,
    vat: RwSignal<Decimal>,
    days: RwSignal<String>,
    terms: RwSignal<String>,
    intro: RwSignal<String>,
    closing: RwSignal<String>,
    mittellohn: RwSignal<Decimal>,
    zuschlag: RwSignal<Decimal>,
}

impl CompanyForm {
    fn new() -> Self {
        let s = || RwSignal::new(String::new());
        Self {
            name: s(),
            street: s(),
            zip: s(),
            city: s(),
            phone: s(),
            email: s(),
            web: s(),
            ust_id: s(),
            tax_nr: s(),
            bank: s(),
            iban: s(),
            bic: s(),
            vat: RwSignal::new(Decimal::ZERO),
            days: s(),
            terms: s(),
            intro: s(),
            closing: s(),
            mittellohn: RwSignal::new(Decimal::ZERO),
            zuschlag: RwSignal::new(Decimal::ZERO),
        }
    }

    fn fill(&self, c: &Company) {
        self.name.set(c.name.clone());
        self.street.set(c.street.clone());
        self.zip.set(c.zip.clone());
        self.city.set(c.city.clone());
        self.phone.set(c.phone.clone());
        self.email.set(c.email.clone());
        self.web.set(c.web.clone());
        self.ust_id.set(c.ust_id.clone());
        self.tax_nr.set(c.tax_nr.clone());
        self.bank.set(c.bank.clone());
        self.iban.set(c.iban.clone());
        self.bic.set(c.bic.clone());
        self.vat.set(c.vat_pct);
        self.days.set(c.offer_validity_days.to_string());
        self.terms.set(c.payment_terms.clone());
        self.intro.set(c.offer_intro.clone());
        self.closing.set(c.offer_closing.clone());
        self.mittellohn.set(c.mittellohn);
        self.zuschlag.set(c.zuschlag_pct);
    }

    fn read(&self) -> Result<Company, &'static str> {
        let g = |s: RwSignal<String>| s.get_untracked();
        let vat = self.vat.get_untracked();
        let days = check_offer_values(vat, &g(self.days))?;
        let (mittellohn, zuschlag_pct) = (
            self.mittellohn.get_untracked(),
            self.zuschlag.get_untracked(),
        );
        // Grenzen wie im Server (`dashboard.rs`).
        if mittellohn < Decimal::ZERO || mittellohn > Decimal::from(1000) {
            return Err("Der Mittellohn muss zwischen 0 und 1.000 € liegen.");
        }
        if zuschlag_pct < Decimal::ZERO || zuschlag_pct > Decimal::from(500) {
            return Err("Der Zuschlag muss zwischen 0 und 500 % liegen.");
        }
        Ok(Company {
            name: g(self.name),
            street: g(self.street),
            zip: g(self.zip),
            city: g(self.city),
            phone: g(self.phone),
            email: g(self.email),
            web: g(self.web),
            ust_id: g(self.ust_id),
            tax_nr: g(self.tax_nr),
            bank: g(self.bank),
            iban: g(self.iban),
            bic: g(self.bic),
            vat_pct: vat,
            offer_validity_days: days,
            payment_terms: g(self.terms),
            offer_intro: g(self.intro),
            offer_closing: g(self.closing),
            mittellohn,
            zuschlag_pct,
        })
    }
}

#[component]
fn Section(
    icon: Ic,
    title: &'static str,
    #[prop(optional)] desc: Option<&'static str>,
    children: Children,
) -> impl IntoView {
    view! {
        <section class="panel settings-section">
            <div class="settings-section-head">
                <span class="settings-section-icon"><Icon icon=icon size=18/></span>
                <div>
                    <h2>{title}</h2>
                    {desc.map(|d| view! { <p class="muted small">{d}</p> })}
                </div>
            </div>
            {children()}
        </section>
    }
}

/// Zeile „Beschriftung links, Bedienelement rechts“.
#[component]
fn Row(
    title: &'static str,
    #[prop(optional, into)] desc: Option<Signal<String>>,
    children: Children,
) -> impl IntoView {
    view! {
        <div class="settings-row">
            <div class="settings-row-text">
                <div class="settings-row-title">{title}</div>
                {desc.map(|d| view! { <div class="settings-row-desc">{move || d.get()}</div> })}
            </div>
            <div class="settings-row-control">{children()}</div>
        </div>
    }
}

#[component]
pub fn SettingsPage() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let tab = RwSignal::new("general");
    let form = CompanyForm::new();
    let saved = StoredValue::new(Company::default());
    // None: lädt, Some(Err): Ladefehler.
    let loaded = RwSignal::new(None::<Result<(), String>>);

    let load = move || {
        loaded.set(None);
        spawn_local(async move {
            let res = api::company().await;
            // Seite inzwischen verlassen.
            if loaded.try_get_untracked().is_none() {
                return;
            }
            match res {
                Ok(c) => {
                    form.fill(&c);
                    saved.set_value(c);
                    loaded.set(Some(Ok(())));
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    loaded.set(Some(Err(e.message)));
                }
            }
        });
    };
    load();

    view! {
        <div class="page narrow settings">
            <PageHeader title="Einstellungen".to_string()
                subtitle="Darstellung, Konto, Verbindung, Updates und Firmendaten".to_string()/>
            <Tabs active=tab tabs=vec![
                ("general", "Allgemein"),
                ("company", "Firmendaten"),
                ("keys", "Tastenkürzel"),
            ]/>
            {move || match tab.get() {
                "company" => view! { <CompanyTab form=form saved=saved loaded=loaded on_retry=Callback::new(move |_| load())/> }.into_any(),
                "keys" => view! { <ShortcutsTab/> }.into_any(),
                _ => view! { <GeneralTab/> }.into_any(),
            }}
        </div>
    }
}

#[component]
fn GeneralTab() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let admin = Memo::new(move |_| ctx.is_admin());
    let checking = RwSignal::new(false);
    let ca_busy = RwSignal::new(false);

    let theme_chip = move |t: Theme, icon: Ic, label: &'static str| {
        let on = move || ctx.theme.get() == t;
        view! {
            <button type="button" class="chip" role="radio" class:active=on
                aria-checked=move || on().to_string() on:click=move |_| ctx.set_theme(t)>
                <Icon icon=icon size=14/>{label}
            </button>
        }
    };

    let status = Memo::new(move |_| {
        ctx.health
            .with(|h| connection_status(ctx.offline.get(), h.as_ref()))
    });

    let recheck = move |_| {
        checking.set(true);
        spawn_local(async move {
            refresh_health(ctx).await;
            checking.try_set(false);
            if ctx.offline.get_untracked() {
                ctx.toast(ToastKind::Error, "Der Server ist nicht erreichbar.");
            } else {
                ctx.ok("Verbindung steht");
            }
        });
    };

    let change_server = move |_| {
        let extra = if ctx.dirty.get_untracked() {
            " Ungespeicherte Eingaben gehen verloren."
        } else {
            ""
        };
        ctx.confirm(
            "Server ändern?",
            format!(
                "Die Einrichtung wird geöffnet. Wird dort eine andere Adresse gespeichert, ist danach eine neue Anmeldung nötig.{extra}"
            ),
            "Zur Einrichtung",
            false,
            move || {
                ctx.dirty.set(false);
                ctx.screen.set(Screen::Setup);
            },
        );
    };

    let install_ca = move |_| {
        ca_busy.set(true);
        spawn_local(async move {
            let res = tauri::install_server_ca(None).await;
            ca_busy.try_set(false);
            match res {
                Ok(()) => {
                    ctx.ok("Zertifikat des Servers übernommen");
                    refresh_health(ctx).await;
                }
                Err(e) => ctx.error(&e),
            }
        });
    };

    let open_panel = move |_| {
        spawn_local(async move {
            if let Err(e) = tauri::open_web_panel().await {
                ctx.error(&e);
            }
        });
    };

    let user_name = move || ctx.user.get().map(|u| u.username).unwrap_or_default();
    let role = move || match ctx.user.get().map(|u| u.role) {
        Some(Role::Admin) => "Administrator",
        Some(Role::Kalkulator) => "Kalkulator",
        None => "–",
    };

    view! {
        <Section icon=Ic::Sun title="Darstellung">
            <Row title="Farbschema" desc="„Wie Windows“ folgt der hellen oder dunklen Einstellung des Systems.".to_string()>
                <div class="chips" role="radiogroup" aria-label="Farbschema">
                    {theme_chip(Theme::System, Ic::Settings, "Wie Windows")}
                    {theme_chip(Theme::Light, Ic::Sun, "Hell")}
                    {theme_chip(Theme::Dark, Ic::Moon, "Dunkel")}
                </div>
            </Row>
            <Row title="Seitenleiste eingeklappt" desc="Nur Symbole zeigen, mehr Platz für Tabellen.".to_string()>
                <Kbd keys="Strg B"/>
                <label class="check settings-check">
                    <input type="checkbox" aria-label="Seitenleiste eingeklappt"
                        prop:checked=move || ctx.sidebar_collapsed.get()
                        on:change=move |_| ctx.toggle_sidebar()/>
                </label>
            </Row>
        </Section>

        <Section icon=Ic::User title="Konto">
            <div class="settings-account">
                <span class="avatar settings-avatar">{move || fmt::initials(&user_name())}</span>
                <div class="grow">
                    <div class="strong">{user_name}</div>
                    <div class="muted small">{role}</div>
                </div>
                <button type="button" class="btn secondary" on:click=move |_| shell::logout(ctx)>
                    <Icon icon=Ic::Logout size=16/>"Abmelden"
                </button>
            </div>
        </Section>

        <Section icon=Ic::Building title="Verbindung">
            <Row title="Server" desc=Signal::derive(move || ctx.server.get())>
                <button type="button" class="btn secondary" on:click=change_server>
                    <Icon icon=Ic::Edit size=16/>"Server ändern"
                </button>
            </Row>
            <div class="settings-row">
                <div class="settings-row-text">
                    <div class="settings-row-title row">
                        <span class=move || format!("dot {}", status.get().0)></span>
                        {move || status.get().1}
                    </div>
                    <div class="settings-row-desc">{move || status.get().2}</div>
                </div>
                <div class="settings-row-control">
                    {move || checking.get().then(|| view! { <span class="spinner" role="status" aria-label="Wird geprüft"></span> })}
                    <button type="button" class="btn secondary" disabled=move || checking.get() on:click=recheck>
                        <Icon icon=Ic::Refresh size=16/>"Erneut prüfen"
                    </button>
                </div>
            </div>
            <Row title="Zertifikat des Servers"
                desc="Nach einem Zertifikatswechsel neu übernehmen. Windows fragt nach; der Fingerabdruck (SHA-1) muss mit dem auf der Startseite des Servers übereinstimmen.".to_string()>
                {move || ca_busy.get().then(|| view! { <span class="spinner" role="status" aria-label="Wird übernommen"></span> })}
                <button type="button" class="btn secondary" disabled=move || ca_busy.get() on:click=install_ca>
                    <Icon icon=Ic::Download size=16/>"Zertifikat übernehmen"
                </button>
            </Row>
            {move || admin.get().then(|| view! {
                <Row title="Web-Panel"
                    desc="Server-Update, Wartungsmodus, Desktop-Releases, Claude-Zugang und Dokumenten-Index im Browser verwalten.".to_string()>
                    <button type="button" class="btn secondary" on:click=open_panel>
                        <Icon icon=Ic::External size=16/>"Web-Panel öffnen"
                    </button>
                </Row>
            })}
        </Section>

        <Section icon=Ic::Download title="App">
            <Row title="Version">
                <span class="mono">{move || {
                    let v = ctx.version.get();
                    if v.is_empty() { "–".to_string() } else { v }
                }}</span>
            </Row>
            <div class="settings-update">
                <UpdatePanel/>
            </div>
        </Section>
    }
}

#[component]
fn CompanyTab(
    form: CompanyForm,
    saved: StoredValue<Company>,
    loaded: RwSignal<Option<Result<(), String>>>,
    on_retry: Callback<()>,
) -> impl IntoView {
    move || match loaded.get() {
        None => view! { <div class="panel"><Skeleton rows=10/></div> }.into_any(),
        Some(Err(m)) => view! { <LoadError message=m on_retry=on_retry/> }.into_any(),
        Some(Ok(())) => view! { <CompanyEditor form=form saved=saved/> }.into_any(),
    }
}

#[component]
fn CompanyEditor(form: CompanyForm, saved: StoredValue<Company>) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let admin = Memo::new(move |_| ctx.is_admin());
    let saving = RwSignal::new(false);
    // Erst nach dem ersten Verlassen des Felds warnen, nicht schon beim Tippen von „DE“.
    let iban_touched = RwSignal::new(false);
    let iban_bad =
        move || iban_touched.get() && form.iban.with(|s| !s.trim().is_empty() && !iban_ok(s));

    let save = move |ev: SubmitEvent| {
        ev.prevent_default();
        if !admin.get_untracked() || saving.get_untracked() {
            return;
        }
        let c = match form.read() {
            Ok(c) => c,
            Err(m) => {
                ctx.toast(ToastKind::Error, m);
                return;
            }
        };
        saving.set(true);
        spawn_local(async move {
            let res = api::company_save(&c).await;
            // Formular-Signale gehören der Seite (nicht dem Reiter): fehlen sie, ist die Seite weg.
            let alive = form.name.try_get_untracked().is_some();
            saving.try_set(false);
            match res {
                Ok(c) => {
                    if alive {
                        form.fill(&c);
                        saved.set_value(c);
                        ctx.dirty.set(false);
                    }
                    ctx.ok("Firmendaten gespeichert");
                }
                Err(e) if e.code == "forbidden" => ctx.toast(ToastKind::Error, MSG_FORBIDDEN),
                Err(e) => ctx.error(&e),
            }
        });
    };
    let discard = move |_| {
        form.fill(&saved.get_value());
        ctx.dirty.set(false);
    };

    let span2 = |v: AnyView| view! { <div class="span-2">{v}</div> };

    view! {
        // Jede Eingabe in einem Feld (auch Textbereiche) blubbert bis hierher.
        <form class="settings-company" novalidate on:submit=save on:input=move |_| ctx.dirty.set(true)>
            {move || (!admin.get()).then(|| view! {
                <div class="callout settings-callout">
                    <Icon icon=Ic::Info size=18/>
                    <span>{format!("{MSG_FORBIDDEN} Die Angaben erscheinen im Angebotsschreiben und in der Abgabe.")}</span>
                </div>
            })}
            <fieldset class="settings-fieldset" disabled=move || !admin.get() || saving.get()>
                <Section icon=Ic::Building title="Firma und Anschrift" desc="Kopf und Fußzeile des Angebotsschreibens.">
                    <div class="form-grid">
                        {span2(view! { <TextField label="Firmenname" value=form.name maxlength=200/> }.into_any())}
                        {span2(view! { <TextField label="Straße und Hausnummer" value=form.street maxlength=200/> }.into_any())}
                        <TextField label="PLZ" value=form.zip maxlength=10/>
                        <TextField label="Ort" value=form.city maxlength=100/>
                    </div>
                </Section>
                <Section icon=Ic::Phone title="Kontakt">
                    <div class="form-grid">
                        <TextField label="Telefon" value=form.phone input_type="tel" maxlength=50/>
                        <TextField label="E-Mail" value=form.email input_type="email" maxlength=200/>
                        {span2(view! { <TextField label="Internet" value=form.web placeholder="www.beispiel.de" maxlength=200/> }.into_any())}
                    </div>
                </Section>
                <Section icon=Ic::Euro title="Steuer und Bank">
                    <div class="form-grid">
                        <TextField label="USt-IdNr." value=form.ust_id placeholder="DE123456789" maxlength=20/>
                        <TextField label="Steuernummer" value=form.tax_nr maxlength=30/>
                        {span2(view! { <TextField label="Bank" value=form.bank maxlength=100/> }.into_any())}
                        <div on:focusout=move |_| iban_touched.set(true)>
                            <TextField label="IBAN" value=form.iban placeholder="DE00 0000 0000 0000 0000 00" maxlength=42/>
                            {move || iban_bad().then(|| view! {
                                <p class="settings-warn" role="alert">
                                    <Icon icon=Ic::Alert size=14/>"Die Prüfziffer stimmt nicht. So lässt sich die IBAN nicht speichern."
                                </p>
                            })}
                        </div>
                        <TextField label="BIC" value=form.bic maxlength=11/>
                    </div>
                </Section>
                <Section icon=Ic::File title="Angebot" desc="Vorgaben für neue Angebotsschreiben.">
                    <div class="form-grid">
                        <DecimalField label="Umsatzsteuer" value=form.vat suffix="%" hint="0 bis 100"/>
                        <TextField label="Bindefrist (Tage)" value=form.days input_type="number" hint="1 bis 365 Tage"/>
                        {span2(view! { <TextArea label="Zahlungsbedingungen" value=form.terms rows=2/> }.into_any())}
                        {span2(view! { <TextArea label="Einleitung" value=form.intro rows=3 placeholder="Sehr geehrte Damen und Herren, …"/> }.into_any())}
                        {span2(view! { <TextArea label="Schlusstext" value=form.closing rows=3/> }.into_any())}
                    </div>
                </Section>
                <Section icon=Ic::Euro title="Kalkulation" desc="Für die Aufgliederung eines Einheitspreises in Lohn, Material, Gerät und Fremdleistung.">
                    <div class="form-grid">
                        <DecimalField label="Mittellohn" value=form.mittellohn suffix="€/h" hint="Lohn = Minuten / 60 · Mittellohn"/>
                        <DecimalField label="Zuschlag" value=form.zuschlag suffix="%" hint="Gemeinkosten, Wagnis und Gewinn auf alle Teile"/>
                    </div>
                </Section>
            </fieldset>
            {move || admin.get().then(|| view! {
                <div class="settings-savebar">
                    {move || ctx.dirty.get().then(|| view! { <span class="muted small">"Ungespeicherte Änderungen"</span> })}
                    <span class="right"></span>
                    <button type="button" class="btn ghost" disabled=move || !ctx.dirty.get() || saving.get() on:click=discard>
                        "Verwerfen"
                    </button>
                    <button type="submit" class="btn" disabled=move || saving.get()>
                        {move || if saving.get() { view! { <span class="spinner"></span> }.into_any() } else { view! { <Icon icon=Ic::Check size=16/> }.into_any() }}
                        "Speichern"
                    </button>
                </div>
            })}
        </form>
    }
}

/// Tastenkürzel je Bereich: (Tasten, Wirkung). Tasten mit „+“ verbunden, Alternativen mit „ / “.
const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Überall",
        &[
            ("Strg+K", "Suchen und Befehle (Befehlspalette)"),
            ("Alt+←", "Zurück (auch Maustaste 4)"),
            ("Alt+→", "Vor (auch Maustaste 5)"),
            ("Strg+B", "Seitenleiste ein- oder ausklappen"),
        ],
    ),
    (
        "Befehlspalette",
        &[
            ("↑ / ↓", "Eintrag auswählen"),
            ("Enter", "Öffnen oder ausführen"),
            ("Esc", "Schließen"),
        ],
    ),
    (
        "Dialoge",
        &[("Enter", "Speichern"), ("Esc", "Schließen ohne Speichern")],
    ),
    (
        "Angebot",
        &[
            ("Strg+S", "Speichern"),
            ("Enter / ↓", "Einheitspreis: zur nächsten Position"),
            ("Umschalt+Enter / ↑", "Einheitspreis: zur vorigen Position"),
        ],
    ),
    (
        "Preisauskunft",
        &[
            ("Enter", "Sofort suchen"),
            ("↓", "Vom Suchfeld zu den Preisen"),
            ("↑ / ↓", "Zwischen den Preisen wechseln"),
            ("Enter", "Einheitspreis kopieren"),
            ("Esc", "Suchtext leeren"),
        ],
    ),
];

fn keys_view(spec: &str) -> impl IntoView + use<> {
    spec.split(" / ")
        .enumerate()
        .map(|(i, alt)| {
            view! {
                {(i > 0).then(|| view! { <span class="settings-or">"oder"</span> })}
                {alt.split('+').map(|k| view! { <Kbd keys=k.to_string()/> }).collect_view()}
            }
        })
        .collect_view()
}

fn group_view(title: String, rows: Vec<(String, String)>) -> impl IntoView {
    view! {
        <tbody>
            <tr class="settings-keys-group"><td colspan="2">{title}</td></tr>
            {rows.into_iter().map(|(keys, what)| view! {
                <tr><td class="nowrap">{keys_view(&keys)}</td><td>{what}</td></tr>
            }).collect_view()}
        </tbody>
    }
}

#[component]
fn ShortcutsTab() -> impl IntoView {
    let owned = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
        rows.iter()
            .map(|(k, w)| (k.to_string(), w.to_string()))
            .collect()
    };
    // Seiten aus der Seitenleiste, damit die Liste nicht veraltet.
    let pages: Vec<(String, String)> = NAV
        .iter()
        .enumerate()
        .map(|(i, n)| (format!("Alt+{}", i + 1), n.3.to_string()))
        .chain([("Alt+0".to_string(), "Einstellungen".to_string())])
        .collect();
    let (first, rest) = SHORTCUTS.split_at(1);
    view! {
        <div class="table-wrap">
            <table class="data compact settings-keys">
                <thead><tr><th>"Tasten"</th><th>"Wirkung"</th></tr></thead>
                {first.iter().map(|(g, rows)| group_view(g.to_string(), owned(rows))).collect_view()}
                {group_view("Seiten öffnen (Ziffernreihe, nicht Nummernblock)".to_string(), pages)}
                {rest.iter().map(|(g, rows)| group_view(g.to_string(), owned(rows))).collect_view()}
            </table>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use api_types::client::MaintenanceInfo;

    #[test]
    fn iban_checksum() {
        assert!(iban_ok("DE89370400440532013000"));
        assert!(iban_ok("de89 3704 0044 0532 0130 00"));
        assert!(iban_ok("GB82 WEST 1234 5698 7654 32"));
        assert!(!iban_ok("DE89370400440532013001"));
        assert!(!iban_ok("DE89"));
        assert!(!iban_ok("DE89-3704-0044-0532-0130-00"));
        assert!(!iban_ok(""));
    }

    #[test]
    fn offer_values() {
        let d = |s: &str| s.parse::<Decimal>().unwrap();
        assert_eq!(check_offer_values(d("19"), "30"), Ok(30));
        assert_eq!(check_offer_values(d("0"), " 365 "), Ok(365));
        assert_eq!(check_offer_values(d("100"), "1"), Ok(1));
        assert!(check_offer_values(d("-1"), "30").is_err());
        assert!(check_offer_values(d("100.5"), "30").is_err());
        for bad in ["0", "366", "", "14,5", "abc", "-3"] {
            assert!(check_offer_values(d("19"), bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn status_text() {
        let mut h = HealthResponse {
            server_version: "0.1.12".into(),
            maintenance: MaintenanceInfo::default(),
            min_client_version: None,
        };
        assert_eq!(connection_status(true, Some(&h)).1, "Nicht erreichbar");
        assert_eq!(connection_status(false, None).1, "Unbekannt");
        assert_eq!(
            connection_status(false, Some(&h)),
            ("ok", "Verbunden", "Server-Version 0.1.12".to_string())
        );
        h.min_client_version = Some("0.1.6".into());
        assert!(
            connection_status(false, Some(&h))
                .2
                .ends_with("App ab Version 0.1.6")
        );
        h.maintenance.enabled = true;
        assert_eq!(
            connection_status(false, Some(&h)).2,
            "Der Server wird gerade gewartet."
        );
        h.maintenance.message = Some("Update läuft".into());
        assert_eq!(connection_status(false, Some(&h)).2, "Update läuft");
    }
}
