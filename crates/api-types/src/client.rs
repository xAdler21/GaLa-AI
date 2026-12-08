//! REST-Verträge zwischen Desktop-App (Tauri + Leptos) und dem Coordinator.
//!
//! Alle Routen liegen unter `/api/v1`. Authentifizierung per `Authorization: Bearer <token>`
//! aus [`LoginResponse`]. Fehler kommen immer als [`ApiError`] mit passendem HTTP-Status.
//! Im Wartungsmodus antworten alle Routen außer `health` und `auth/*` mit 503 und
//! `ApiError { code: "maintenance", .. }`.

use chrono::{DateTime, NaiveDate, Utc};
use lv_model::{Decimal, Lv, Oz, RoundingStrategy};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// `GET /api/v1/health` – ohne Login, die App fragt das regelmäßig ab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthResponse {
    /// Version des Coordinators (Cargo-Paketversion).
    pub server_version: String,
    pub maintenance: MaintenanceInfo,
    /// Niedrigste Desktop-Version, die der Server noch bedient. Ältere Apps erzwingen das Update.
    pub min_client_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MaintenanceInfo {
    pub enabled: bool,
    /// Text für Banner/Sperrbildschirm, z. B. „Update läuft, ca. 10 Minuten“.
    pub message: Option<String>,
    pub since: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Kalkulator,
}

/// `POST /api/v1/auth/login`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    /// Freitext zur Anzeige in der Sitzungsliste, z. B. Rechnername.
    pub device_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginResponse {
    pub token: String,
    pub expires_at: DateTime<Utc>,
    pub user: UserInfo,
}

/// `GET /api/v1/me`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInfo {
    pub id: Uuid,
    pub username: String,
    pub role: Role,
}

/// `POST /api/v1/chat` – Frage an den Dokumenten-Chatbot (Netzlaufwerk-Index).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub question: String,
    /// Vorherige Runden derselben Unterhaltung, älteste zuerst.
    #[serde(default)]
    pub history: Vec<ChatTurn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatTurn {
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatResponse {
    pub answer: String,
    pub sources: Vec<ChatSource>,
}

/// Ereignis von `POST /api/v1/chat/stream` (eine JSON-Zeile je Ereignis, NDJSON).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatStreamEvent {
    /// Was der Assistent gerade tut, z. B. „Suche: Pflaster Kita 2019“.
    Status { text: String },
    /// Nächstes Stück des Antworttexts.
    Delta { text: String },
    /// Bisher gestreamten Antworttext verwerfen (das Modell sucht doch noch weiter).
    Reset,
    /// Fertige Antwort; der Text ist derselbe wie die Summe der Deltas.
    Done { response: ChatResponse },
    /// Abbruch mit Fehler (wie die Fehlerantwort von `POST /api/v1/chat`).
    Error { error: ApiError },
}

/// Fundstelle, auf die sich die Antwort stützt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatSource {
    /// Nummer, unter der die Antwort die Quelle zitiert ([1], [2] …). 0 bei älteren Servern.
    #[serde(default)]
    pub nr: u32,
    /// Pfad relativ zur Wurzel des Netzlaufwerks, z. B. `Angebote/2019/Kita.pdf`.
    pub path: String,
    /// 1-basiert; `None` bei Dateien ohne Seiten.
    pub page: Option<u32>,
    pub snippet: String,
    pub score: f32,
}

/// Eintrag in `GET /api/v1/lvs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LvSummary {
    pub id: Uuid,
    pub name: String,
    /// Quellformat, z. B. `X83` oder `D83`.
    pub format: String,
    pub file_name: String,
    pub positions: u32,
    /// Positionen mit Einheitspreis.
    pub priced: u32,
    /// Angebotssumme netto.
    pub total: Decimal,
    /// Für `PUT /lvs/{id}/prices`: Speichern nur mit dieser Revision.
    pub revision: i32,
    pub created_by: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    // Angebotsdaten (ältere Server liefern sie nicht).
    #[serde(default)]
    pub status: LvStatus,
    /// Angebotsnummer A-JJJJ-NNNN, vergeben beim Abgeben oder Drucken.
    #[serde(default)]
    pub offer_nr: Option<String>,
    #[serde(default)]
    pub project: Option<ProjectRef>,
    /// Abgabetermin der Ausschreibung.
    #[serde(default)]
    pub due_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub submitted_at: Option<DateTime<Utc>>,
    /// Nachlass in Prozent auf die Netto-Summe.
    #[serde(default)]
    pub discount_pct: Decimal,
    #[serde(default)]
    pub notes: String,
}

/// `POST /api/v1/lvs` – LV-Datei importieren (GAEB X8x/D8x).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LvImportRequest {
    pub file_name: String,
    /// Dateiinhalt, Base64 (Standard-Alphabet mit Padding).
    pub data_base64: String,
    /// Gleich einem Projekt zuordnen.
    #[serde(default)]
    pub project_id: Option<Uuid>,
}

/// `GET /api/v1/lvs/{id}`, auch Antwort auf Import und Speichern.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LvDetail {
    pub summary: LvSummary,
    pub lv: Lv,
    /// Hinweise des Imports, z. B. ignorierte Satzarten.
    pub warnings: Vec<String>,
    /// Mögliche Exporte für dieses LV.
    pub exports: Vec<ExportFormat>,
}

/// `PUT /api/v1/lvs/{id}/prices` – Einheitspreise setzen; GP = Menge × EP rechnet der Server.
/// Bei veralteter `revision` antwortet er mit 409 (`conflict`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceUpdateRequest {
    pub revision: i32,
    pub prices: Vec<PriceEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceEntry {
    pub oz: Oz,
    /// `None` löscht den Preis.
    pub ep: Option<Decimal>,
}

/// `GET /api/v1/lvs/{id}/suggestions` – frühere Einheitspreise zu ähnlichen Positionen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceSuggestion {
    pub oz: Oz,
    /// Bester Treffer zuerst.
    pub refs: Vec<PriceRef>,
    /// Einkaufspreise ähnlicher Artikel aus Lieferantenbelegen, gleiche Einheit zuerst.
    #[serde(default)]
    pub ek: Vec<EkRef>,
}

/// Ein Einkaufspreis aus einem Lieferantenangebot oder einer Auftragsbestätigung im Archiv.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EkRef {
    /// Netto je Einheit, nach Rabatt.
    pub ep: Decimal,
    pub einheit: Option<String>,
    pub menge: Option<Decimal>,
    /// Artikelbezeichnung des Lieferanten.
    pub bezeichnung: String,
    pub lieferant: String,
    /// Belegdatum, sonst Änderungsdatum der Datei.
    pub date: chrono::NaiveDate,
    /// Pfad im Archiv.
    pub path: String,
    /// Ähnlichkeit zum Kurztext, 0–1.
    pub similarity: f32,
}

/// Ein früherer Preis aus einer GAEB-Abgabe im Archiv.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceRef {
    pub ep: Decimal,
    pub einheit: Option<String>,
    pub menge: Option<Decimal>,
    pub kurztext: String,
    pub lv_name: String,
    /// 84 Angebot, 85 Nebenangebot, 86 Auftrag.
    pub phase: u8,
    /// Pfad im Archiv.
    pub path: String,
    /// Änderungsdatum der Datei.
    pub date: DateTime<Utc>,
    /// Ähnlichkeit der Kurztexte, 0–1.
    pub similarity: f32,
    /// Stabiler Schlüssel (für das Abwählen in der Erklärung).
    #[serde(default)]
    pub key: String,
    /// Status, wenn der Preis aus einem eigenen Angebot der App stammt.
    #[serde(default)]
    pub own_status: Option<LvStatus>,
}

impl PriceRef {
    /// Eingabe für die Preis-Engine (`pricing::propose`); Server und Oberfläche rechnen damit
    /// dasselbe.
    pub fn candidate(&self) -> pricing::Candidate {
        let quelle = match self.own_status {
            Some(status) => pricing::Quelle::EigenesAngebot {
                status: match status {
                    LvStatus::Entwurf => pricing::AngebotStatus::Entwurf,
                    LvStatus::Abgegeben => pricing::AngebotStatus::Abgegeben,
                    LvStatus::Beauftragt => pricing::AngebotStatus::Beauftragt,
                    LvStatus::Verloren => pricing::AngebotStatus::Verloren,
                    LvStatus::Zurueckgezogen => pricing::AngebotStatus::Zurueckgezogen,
                },
            },
            None => pricing::Quelle::aus_phase(i16::from(self.phase)),
        };
        pricing::Candidate {
            key: self.key.clone(),
            kurztext: self.kurztext.clone(),
            einheit: self.einheit.clone(),
            menge: self.menge,
            ep: self.ep,
            datum: self.date.date_naive(),
            quelle,
            similarity: self.similarity,
            label: self.lv_name.clone(),
        }
    }
}

/// `GET /api/v1/prices/engine`: Baupreisindex und Stellschrauben der Preis-Engine, damit die
/// Oberfläche Vorschläge selbst rechnet (auch nach dem Abwählen von Referenzen).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceEngineInfo {
    pub index: pricing::PriceIndex,
    pub params: pricing::Params,
    /// Bezugstag für Index und Alter (heute auf dem Server).
    pub stichtag: NaiveDate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    /// GAEB DA XML Angebotsabgabe (aus X83).
    X84,
    /// GAEB 90 Angebotsabgabe (aus D83).
    D84,
    Xlsx,
}

impl ExportFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            ExportFormat::X84 => "x84",
            ExportFormat::D84 => "d84",
            ExportFormat::Xlsx => "xlsx",
        }
    }

    pub fn parse(s: &str) -> Option<ExportFormat> {
        match s {
            "x84" => Some(ExportFormat::X84),
            "d84" => Some(ExportFormat::D84),
            "xlsx" => Some(ExportFormat::Xlsx),
            _ => None,
        }
    }
}

/// `GET /api/v1/lvs/{id}/export/{format}` (`x84`, `d84`, `xlsx`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LvExport {
    pub file_name: String,
    pub data_base64: String,
    /// OZ der Positionen ohne Preis (in X84/D84 ohne Preis bzw. ohne Preissatz).
    pub missing_prices: Vec<String>,
}

/// Feste Werteliste, als Text gespeichert und übertragen (`as_str`), mit deutscher Anzeige
/// (`label`).
macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident {
        $($(#[$vmeta:meta])* $variant:ident = $s:literal / $label:literal),+ $(,)?
    }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$vmeta])* #[serde(rename = $s)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $s),+ }
            }

            pub fn label(self) -> &'static str {
                match self { $($name::$variant => $label),+ }
            }

            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some($name::$variant),)+ _ => None }
            }
        }
    };
}

string_enum! {
    /// Stand eines Angebots.
    LvStatus {
        #[default]
        Entwurf = "entwurf" / "Entwurf",
        Abgegeben = "abgegeben" / "Abgegeben",
        Beauftragt = "beauftragt" / "Beauftragt",
        Verloren = "verloren" / "Verloren",
        Zurueckgezogen = "zurueckgezogen" / "Zurückgezogen",
    }
}

impl LvStatus {
    /// Noch offen (zählt in „offene Angebote“).
    pub fn is_open(self) -> bool {
        matches!(self, LvStatus::Entwurf | LvStatus::Abgegeben)
    }
}

string_enum! {
    /// Stand eines Projekts (Bauvorhaben).
    ProjectStatus {
        #[default]
        Anfrage = "anfrage" / "Anfrage",
        Angebot = "angebot" / "Angebot",
        Auftrag = "auftrag" / "Auftrag",
        Ausfuehrung = "ausfuehrung" / "In Ausführung",
        Abgerechnet = "abgerechnet" / "Abgerechnet",
        Abgeschlossen = "abgeschlossen" / "Abgeschlossen",
        Verloren = "verloren" / "Verloren",
    }
}

string_enum! {
    CustomerKind {
        #[default]
        Privat = "privat" / "Privat",
        Gewerblich = "gewerblich" / "Gewerblich",
        Oeffentlich = "oeffentlich" / "Öffentlich",
    }
}

/// Projekt eines Angebots, für Listen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRef {
    pub id: Uuid,
    pub nr: String,
    pub name: String,
    pub customer_name: Option<String>,
}

/// `PUT /api/v1/lvs/{id}/meta` – Angebotsdaten ohne die Preise. Ändert die `revision` nicht.
/// Wechselt der Status auf „abgegeben“, vergibt der Server die Angebotsnummer und setzt das
/// Abgabedatum; ein verknüpftes Projekt rückt dabei von „Anfrage“ auf „Angebot“, bei
/// „beauftragt“ auf „Auftrag“.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LvMetaUpdate {
    pub name: String,
    pub project_id: Option<Uuid>,
    pub status: LvStatus,
    pub due_at: Option<DateTime<Utc>>,
    /// Nachlass auf die Netto-Summe in Prozent, 0 bis unter 100.
    pub discount_pct: Decimal,
    #[serde(default)]
    pub notes: String,
    /// Angebotsnummer jetzt vergeben, falls noch keine da ist (z. B. vor dem Drucken).
    #[serde(default)]
    pub assign_offer_nr: bool,
}

/// `POST /api/v1/lvs/{id}/duplicate` – Kopie als neuer Entwurf ohne Angebotsnummer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LvDuplicateRequest {
    /// Leer: „<Name> (Kopie)“.
    pub name: Option<String>,
    /// Ohne Preise: alle Einheitspreise leer (z. B. für eine neue Ausschreibung).
    pub without_prices: bool,
}

/// Netto, Nachlass, Umsatzsteuer und Brutto eines Angebots (kaufmännisch auf Cent gerundet).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferTotals {
    pub net: Decimal,
    pub discount: Decimal,
    pub net_after_discount: Decimal,
    pub vat: Decimal,
    pub gross: Decimal,
}

/// Rechnet die Angebotssumme: Nachlass auf Netto, Umsatzsteuer auf den Rest.
pub fn offer_totals(net: Decimal, discount_pct: Decimal, vat_pct: Decimal) -> OfferTotals {
    let cents = |d: Decimal| d.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    let hundred = Decimal::ONE_HUNDRED;
    let net = cents(net);
    let discount = cents(net * discount_pct / hundred);
    let net_after_discount = net - discount;
    let vat = cents(net_after_discount * vat_pct / hundred);
    OfferTotals {
        net,
        discount,
        net_after_discount,
        vat,
        gross: net_after_discount + vat,
    }
}

/// Kunde (Auftraggeber).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Customer {
    pub id: Uuid,
    /// Kundennummer, fortlaufend ab 10001.
    pub nr: i32,
    pub kind: CustomerKind,
    /// Firma oder „Nachname, Vorname“.
    pub name: String,
    /// Ansprechpartner.
    pub contact: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub phone: String,
    pub mobile: String,
    pub email: String,
    pub notes: String,
    pub archived: bool,
    pub project_count: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `POST /api/v1/customers`, `PUT /api/v1/customers/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CustomerInput {
    pub kind: CustomerKind,
    pub name: String,
    pub contact: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub phone: String,
    pub mobile: String,
    pub email: String,
    pub notes: String,
    pub archived: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerRef {
    pub id: Uuid,
    pub nr: i32,
    pub name: String,
}

/// `GET /api/v1/customers/{id}`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomerDetail {
    pub customer: Customer,
    pub projects: Vec<Project>,
    pub reminders: Vec<Reminder>,
}

/// Projekt (Bauvorhaben) mit Baustellenanschrift.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: Uuid,
    /// Projektnummer P-JJJJ-NNNN.
    pub nr: String,
    pub name: String,
    pub customer: Option<CustomerRef>,
    pub status: ProjectStatus,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub notes: String,
    pub archived: bool,
    pub offer_count: u32,
    /// Summe der Angebote (netto nach Nachlass) ohne verlorene und zurückgezogene.
    pub offer_total: Decimal,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `POST /api/v1/projects`, `PUT /api/v1/projects/{id}`. Die Nummer vergibt der Server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProjectInput {
    pub name: String,
    pub customer_id: Option<Uuid>,
    pub status: ProjectStatus,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub notes: String,
    pub archived: bool,
}

/// `GET /api/v1/projects/{id}`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectDetail {
    pub project: Project,
    pub offers: Vec<LvSummary>,
    pub reminders: Vec<Reminder>,
}

/// Wiedervorlage: Aufgabe mit Datum, optional an Kunde, Projekt oder Angebot gebunden.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reminder {
    pub id: Uuid,
    pub title: String,
    pub due_date: NaiveDate,
    pub done_at: Option<DateTime<Utc>>,
    pub customer_id: Option<Uuid>,
    pub customer_name: Option<String>,
    pub project_id: Option<Uuid>,
    /// „P-2026-0001 Name“.
    pub project_label: Option<String>,
    pub lv_id: Option<Uuid>,
    pub lv_name: Option<String>,
    pub assigned_to: Option<Uuid>,
    pub assigned_name: Option<String>,
    pub created_by: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// `POST /api/v1/reminders`, `PUT /api/v1/reminders/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ReminderInput {
    pub title: String,
    pub due_date: NaiveDate,
    pub customer_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub lv_id: Option<Uuid>,
    pub assigned_to: Option<Uuid>,
    pub done: bool,
}

/// `GET /api/v1/dashboard` – Startseite der App.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dashboard {
    /// Angebote im Entwurf (Anzahl, Summe netto nach Nachlass).
    pub draft_count: u32,
    pub draft_total: Decimal,
    /// Abgegeben, noch ohne Entscheidung.
    pub submitted_count: u32,
    pub submitted_total: Decimal,
    /// Beauftragt bzw. verloren in den letzten 12 Monaten.
    pub won_count: u32,
    pub won_total: Decimal,
    pub lost_count: u32,
    /// Projekte im Auftrag oder in Ausführung.
    pub active_projects: u32,
    /// Entwürfe mit Abgabetermin in den nächsten 14 Tagen oder überfällig, nächster zuerst.
    pub due_soon: Vec<LvSummary>,
    /// Offene Wiedervorlagen bis in 7 Tagen, älteste zuerst.
    pub reminders: Vec<Reminder>,
    /// Zuletzt bearbeitete Angebote.
    pub recent: Vec<LvSummary>,
}

/// `GET /api/v1/users` – aktive Nutzer, z. B. zum Zuweisen von Wiedervorlagen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserBrief {
    pub id: Uuid,
    pub username: String,
    pub role: Role,
}

/// `GET /api/v1/company`, `PUT /api/v1/company` (nur Admin) – Firmendaten für Angebotsdruck
/// und Abgabe. Fehlende Felder haben Standardwerte.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Company {
    pub name: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub phone: String,
    pub email: String,
    pub web: String,
    pub ust_id: String,
    pub tax_nr: String,
    pub bank: String,
    pub iban: String,
    pub bic: String,
    /// Umsatzsteuer in Prozent.
    pub vat_pct: Decimal,
    /// Bindefrist des Angebots in Tagen.
    pub offer_validity_days: u32,
    pub payment_terms: String,
    /// Einleitungstext des Angebotsschreibens.
    pub offer_intro: String,
    /// Schlusstext (Gruß, Hinweise).
    pub offer_closing: String,
    /// Mittellohn in Euro je Stunde (Aufgliederung: Lohn = Minuten / 60 · Mittellohn).
    pub mittellohn: Decimal,
    /// Zuschlag auf Lohn, Material, Gerät und Fremdleistung in Prozent (Gemeinkosten, Wagnis
    /// und Gewinn).
    pub zuschlag_pct: Decimal,
}

impl Default for Company {
    fn default() -> Self {
        Self {
            name: String::new(),
            street: String::new(),
            zip: String::new(),
            city: String::new(),
            phone: String::new(),
            email: String::new(),
            web: String::new(),
            ust_id: String::new(),
            tax_nr: String::new(),
            bank: String::new(),
            iban: String::new(),
            bic: String::new(),
            vat_pct: Decimal::from(19),
            offer_validity_days: 30,
            payment_terms: "Zahlbar innerhalb von 14 Tagen nach Rechnungsstellung ohne Abzug."
                .into(),
            offer_intro: "vielen Dank für Ihre Anfrage. Gerne bieten wir Ihnen die folgenden \
                          Leistungen an:"
                .into(),
            offer_closing: "Wir würden uns freuen, den Auftrag für Sie ausführen zu dürfen. \
                            Für Rückfragen stehen wir Ihnen gerne zur Verfügung."
                .into(),
            mittellohn: Decimal::ZERO,
            zuschlag_pct: Decimal::ZERO,
        }
    }
}

/// `GET /api/v1/prices/search?q=` – Preisauskunft: eigene Preise und Einkaufspreise zu einem
/// Suchtext.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PriceSearch {
    pub refs: Vec<PriceRef>,
    pub ek: Vec<EkRef>,
}

// --- Einkauf: Lieferanten, Materialbedarf, Anfragen, Lieferantenpreise, Aufgliederung --------

/// Warengruppen für Materialbedarf und Lieferanten: (Schlüssel, Anzeige).
pub const MATERIAL_CATEGORIES: &[(&str, &str)] = &[
    ("pflaster", "Pflaster und Platten"),
    ("borde", "Bordsteine, Rinnen, Mauersteine"),
    ("schuettgut", "Schotter, Kies, Sand, Splitt"),
    ("boden", "Oberboden und Substrate"),
    ("beton", "Beton, Mörtel, Zement"),
    ("pflanzen", "Pflanzen und Saatgut"),
    ("holz", "Holz, Zäune, Ausstattung"),
    ("entwaesserung", "Entwässerung und Rohre"),
    ("vlies", "Vlies, Folien, Geotextil"),
    ("geraete", "Geräte- und Maschinenmiete"),
    ("sonstiges", "Sonstiges"),
];

/// Anzeigename einer Warengruppe; unbekannte Schlüssel unverändert.
pub fn category_label(key: &str) -> &str {
    MATERIAL_CATEGORIES
        .iter()
        .find(|(k, _)| *k == key)
        .map_or(key, |(_, l)| l)
}

/// `GET /api/v1/suppliers`, `GET /api/v1/suppliers/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Supplier {
    pub id: Uuid,
    pub name: String,
    pub contact: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub phone: String,
    pub email: String,
    /// Warengruppen (Schlüssel aus [`MATERIAL_CATEGORIES`]).
    pub categories: Vec<String>,
    pub notes: String,
    pub archived: bool,
    pub inquiry_count: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `POST /api/v1/suppliers`, `PUT /api/v1/suppliers/{id}`. Löschen eines Lieferanten mit
/// Anfragen → 409 `in_use`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SupplierInput {
    pub name: String,
    pub contact: String,
    pub street: String,
    pub zip: String,
    pub city: String,
    pub phone: String,
    pub email: String,
    pub categories: Vec<String>,
    pub notes: String,
    pub archived: bool,
}

string_enum! {
    /// Herkunft einer Materialzeile.
    MaterialSource {
        #[default]
        Manuell = "manuell" / "von Hand",
        Llm = "llm" / "ausgelesen",
    }
}

/// Material einer Position: `menge_je_einheit` Materialeinheiten je Einheit der Position,
/// dazu `verlust_pct` Verschnitt/Verlust.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LvMaterial {
    pub id: Uuid,
    pub oz: String,
    pub kategorie: String,
    pub bezeichnung: String,
    pub einheit: String,
    pub menge_je_einheit: Decimal,
    pub verlust_pct: Decimal,
    /// Gewählter Einkaufspreis je Materialeinheit (Aufgliederung).
    pub preis: Option<Decimal>,
    /// Lieferantenpreis, aus dem `preis` stammt (`SupplierPrice::id`); `None`: von Hand.
    pub preis_ref: Option<Uuid>,
    pub source: MaterialSource,
}

impl LvMaterial {
    /// Materialmenge je Einheit der Position mit Verlust.
    pub fn menge_mit_verlust(&self) -> Decimal {
        self.menge_je_einheit * (Decimal::ONE_HUNDRED + self.verlust_pct) / Decimal::ONE_HUNDRED
    }

    /// Materialkosten je Einheit der Position; `None` ohne Preis.
    pub fn kosten(&self) -> Option<Decimal> {
        self.preis.map(|p| self.menge_mit_verlust() * p)
    }
}

/// `POST /api/v1/lvs/{id}/materials`, `PUT /api/v1/lvs/{id}/materials/{material_id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LvMaterialInput {
    pub oz: String,
    pub kategorie: String,
    pub bezeichnung: String,
    pub einheit: String,
    pub menge_je_einheit: Decimal,
    #[serde(default)]
    pub verlust_pct: Decimal,
}

string_enum! {
    /// Stand einer Hintergrundarbeit (Material auslesen, Antwort auslesen).
    JobState {
        #[default]
        Wartet = "wartet" / "wartet",
        Laeuft = "laeuft" / "läuft",
        Fertig = "fertig" / "fertig",
        Fehler = "fehler" / "Fehler",
    }
}

/// Auslesen des Materialbedarfs mit dem LLM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialJob {
    pub state: JobState,
    /// Bearbeitete und alle Positionen.
    pub done: u32,
    pub total: u32,
    pub error: Option<String>,
    pub requested_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// Aufgliederung einer Position, Beträge je Einheit der Position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Breakdown {
    pub oz: String,
    /// Lohnminuten.
    pub minuten: Decimal,
    /// Gerät in Euro.
    pub geraet: Decimal,
    /// Fremdleistung (Nachunternehmer) in Euro.
    pub fremd: Decimal,
}

/// Teile eines Einheitspreises aus der Aufgliederung, alle je Einheit der Position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BreakdownSum {
    pub lohn: Decimal,
    pub material: Decimal,
    pub geraet: Decimal,
    pub fremd: Decimal,
    /// (Lohn + Material + Gerät + Fremd) · (1 + Zuschlag), auf Cent.
    pub ep: Decimal,
    /// Materialzeilen ohne Preis (zählen mit 0).
    pub ohne_preis: u32,
}

/// EP aus der Aufgliederung: `(L + M + G + F) · (1 + Zuschlag)`, L = Minuten / 60 · Mittellohn,
/// M = Σ Menge je Einheit · (1 + Verlust) · Preis. Gleiche Rechnung in App und Server.
pub fn breakdown_sum(
    b: &Breakdown,
    materials: &[&LvMaterial],
    mittellohn: Decimal,
    zuschlag_pct: Decimal,
) -> BreakdownSum {
    let lohn = b.minuten * mittellohn / Decimal::from(60);
    let material: Decimal = materials.iter().filter_map(|m| m.kosten()).sum();
    let ohne_preis = materials.iter().filter(|m| m.preis.is_none()).count();
    let netto = lohn + material + b.geraet + b.fremd;
    let ep = (netto * (Decimal::ONE_HUNDRED + zuschlag_pct) / Decimal::ONE_HUNDRED)
        .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    BreakdownSum {
        lohn: lohn.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero),
        material: material.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero),
        geraet: b.geraet,
        fremd: b.fremd,
        ep,
        ohne_preis: u32::try_from(ohne_preis).unwrap_or(u32::MAX),
    }
}

/// Preis für eine Materialzeile in der Aufgliederung.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialPrice {
    pub material_id: Uuid,
    pub preis: Option<Decimal>,
    #[serde(default)]
    pub preis_ref: Option<Uuid>,
}

/// `PUT /api/v1/lvs/{id}/breakdown/{oz}`: Minuten, Gerät, Fremd und die Materialpreise der
/// Position. Antwort: [`LvMaterials`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BreakdownInput {
    pub minuten: Decimal,
    pub geraet: Decimal,
    pub fremd: Decimal,
    #[serde(default)]
    pub prices: Vec<MaterialPrice>,
}

/// `GET /api/v1/lvs/{id}/materials`: Materialbedarf, Stand des Auslesens, Aufgliederungen und
/// passende bestätigte Lieferantenpreise je Materialzeile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LvMaterials {
    pub materials: Vec<LvMaterial>,
    pub job: Option<MaterialJob>,
    pub breakdowns: Vec<Breakdown>,
    /// Je Materialzeile die passenden Lieferantenpreise, günstigster gültiger zuerst.
    pub prices: Vec<MaterialPriceHits>,
    /// Bis dahin müssen Lieferantenpreise gelten: Abgabetermin (sonst heute) plus Bindefrist.
    pub needed_until: NaiveDate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialPriceHits {
    pub material_id: Uuid,
    pub prices: Vec<SupplierPrice>,
}

string_enum! {
    /// Stand einer Preisanfrage.
    InquiryStatus {
        #[default]
        Entwurf = "entwurf" / "Entwurf",
        Versendet = "versendet" / "Versendet",
        Beantwortet = "beantwortet" / "Beantwortet",
        Erledigt = "erledigt" / "Erledigt",
    }
}

string_enum! {
    /// Versand von Preisanfragen (Einstellung `inquiry_mode`).
    InquiryMode {
        /// Dokumente herunterladen, der Nutzer versendet selbst.
        #[default]
        DocumentsOnly = "documents_only" / "Nur Dokumente",
        /// Mail-Entwurf in der App, Versand per Klick über SMTP.
        ApproveThenSend = "approve_then_send" / "Versand nach Freigabe",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplierRef {
    pub id: Uuid,
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LvRef {
    pub id: Uuid,
    pub name: String,
}

/// `GET /api/v1/inquiries`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inquiry {
    pub id: Uuid,
    /// ANF-JJJJ-NNNN, steht im Betreff jeder Mail.
    pub nr: String,
    pub lv: Option<LvRef>,
    pub supplier: SupplierRef,
    pub status: InquiryStatus,
    pub reply_by: Option<NaiveDate>,
    /// Preise benötigt gültig bis.
    pub valid_until: Option<NaiveDate>,
    pub message: String,
    pub sent_at: Option<DateTime<Utc>>,
    /// `mail` oder `selbst`.
    pub sent_via: Option<String>,
    pub sent_to: Option<String>,
    pub item_count: u32,
    pub reply_count: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InquiryItem {
    pub bezeichnung: String,
    pub einheit: String,
    pub menge: Decimal,
}

/// Eine Anfrage je Lieferant mit ihren Zeilen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InquiryGroup {
    pub supplier_id: Uuid,
    pub items: Vec<InquiryItem>,
}

/// `POST /api/v1/inquiries` – legt je Gruppe eine Anfrage an (Status Entwurf).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InquiryCreate {
    pub lv_id: Option<Uuid>,
    pub reply_by: Option<NaiveDate>,
    pub valid_until: Option<NaiveDate>,
    #[serde(default)]
    pub message: String,
    pub groups: Vec<InquiryGroup>,
}

/// `PUT /api/v1/inquiries/{id}`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InquiryUpdate {
    pub status: InquiryStatus,
    pub reply_by: Option<NaiveDate>,
    pub valid_until: Option<NaiveDate>,
    pub message: String,
}

/// Anhang einer Antwort.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyFile {
    pub name: String,
    /// Relativ zu `GALA_DATA_DIR`.
    pub path: String,
    pub size: u64,
}

/// Antwort eines Lieferanten (Mail oder Upload).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InquiryReply {
    pub id: Uuid,
    /// `mail` oder `upload`.
    pub source: String,
    pub from_addr: String,
    pub subject: String,
    pub received_at: DateTime<Utc>,
    pub body: String,
    pub files: Vec<ReplyFile>,
    /// Auslesen der Preise.
    pub parse_state: JobState,
    pub parse_error: Option<String>,
}

/// `POST /api/v1/inquiries/{id}/replies` – Antwort von Hand: Datei (PDF, Excel, Text, Mail
/// als .eml) und/oder Text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ReplyUpload {
    pub file_name: Option<String>,
    pub data_base64: Option<String>,
    pub text: String,
}

/// Mail an den Lieferanten (Vorschau bzw. was verschickt wird).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InquiryMail {
    pub mode: InquiryMode,
    /// Versand per Klick möglich (Modus, SMTP eingerichtet, Lieferant mit E-Mail).
    pub can_send: bool,
    /// Grund, wenn nicht.
    pub reason: Option<String>,
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// `GET /api/v1/inquiries/{id}`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InquiryDetail {
    pub inquiry: Inquiry,
    pub items: Vec<InquiryItem>,
    pub replies: Vec<InquiryReply>,
    /// Ausgelesene und erfasste Preise zu dieser Anfrage.
    pub prices: Vec<SupplierPrice>,
    pub mail: InquiryMail,
}

string_enum! {
    SupplierPriceStatus {
        /// Aus einer Antwort ausgelesen, noch nicht geprüft.
        #[default]
        Vorschlag = "vorschlag" / "Vorschlag",
        Bestaetigt = "bestaetigt" / "Bestätigt",
    }
}

/// Lieferantenpreis (Preis-Cache).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupplierPrice {
    pub id: Uuid,
    pub supplier: SupplierRef,
    pub inquiry_id: Option<Uuid>,
    pub inquiry_nr: Option<String>,
    pub bezeichnung: String,
    pub einheit: String,
    /// Netto je Einheit.
    pub ep: Decimal,
    pub mindestmenge: Option<Decimal>,
    pub gueltig_bis: Option<NaiveDate>,
    pub hinweis: String,
    pub status: SupplierPriceStatus,
    pub created_at: DateTime<Utc>,
    /// Ähnlichkeit zum Suchtext bzw. zur Materialbezeichnung (0–1).
    #[serde(default)]
    pub similarity: f32,
}

/// `POST /api/v1/supplier-prices` (bestätigt), `PUT /api/v1/supplier-prices/{id}` (ändern und
/// bestätigen).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplierPriceInput {
    pub supplier_id: Uuid,
    #[serde(default)]
    pub inquiry_id: Option<Uuid>,
    pub bezeichnung: String,
    #[serde(default)]
    pub einheit: String,
    pub ep: Decimal,
    #[serde(default)]
    pub mindestmenge: Option<Decimal>,
    #[serde(default)]
    pub gueltig_bis: Option<NaiveDate>,
    #[serde(default)]
    pub hinweis: String,
}

/// Datei-Antwort (Excel der Anfrage), Base64.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDownload {
    pub file_name: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    /// Maschinenlesbar, z. B. `unauthorized`, `maintenance`, `not_found`, `not_implemented`,
    /// `conflict`.
    pub code: String,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_is_snake_case() {
        assert_eq!(
            serde_json::to_string(&Role::Kalkulator).unwrap(),
            "\"kalkulator\""
        );
    }

    #[test]
    fn status_strings_roundtrip() {
        for s in LvStatus::ALL {
            assert_eq!(LvStatus::parse(s.as_str()), Some(*s));
            assert_eq!(
                serde_json::to_string(s).unwrap(),
                format!("\"{}\"", s.as_str())
            );
        }
        for s in ProjectStatus::ALL {
            assert_eq!(ProjectStatus::parse(s.as_str()), Some(*s));
        }
        assert_eq!(
            CustomerKind::parse("oeffentlich"),
            Some(CustomerKind::Oeffentlich)
        );
        assert_eq!(LvStatus::Zurueckgezogen.label(), "Zurückgezogen");
        assert_eq!(LvStatus::default(), LvStatus::Entwurf);
        assert_eq!(LvStatus::parse("Entwurf"), None);
    }

    #[test]
    fn summary_from_older_server_gets_defaults() {
        let json = r#"{"id":"6f1c1d5e-6c43-4f58-9d38-0f4d3d0b3c11","name":"Kita","format":"D83",
            "file_name":"kita.d83","positions":2,"priced":1,"total":"12.50","revision":3,
            "created_by":null,"created_at":"2026-01-02T03:04:05Z","updated_at":"2026-01-02T03:04:05Z"}"#;
        let s: LvSummary = serde_json::from_str(json).unwrap();
        assert_eq!(s.status, LvStatus::Entwurf);
        assert_eq!(s.discount_pct, Decimal::ZERO);
        assert!(s.offer_nr.is_none() && s.project.is_none());
    }

    #[test]
    fn offer_totals_round_commercially() {
        let d = |s: &str| s.parse::<Decimal>().unwrap();
        // 1000,00 − 2,5 % = 975,00; 19 % USt = 185,25.
        let t = offer_totals(d("1000"), d("2.5"), d("19"));
        assert_eq!(
            (t.discount, t.net_after_discount, t.vat, t.gross),
            (d("25.00"), d("975.00"), d("185.25"), d("1160.25"))
        );
        // Halbe Cents runden auf: 0,125 € Nachlass → 0,13 €. Gleicher Fall wie
        // `offer_total_rounds_like_offer_totals` in crates/db (SQL `lv_net!`).
        let t = offer_totals(d("12.50"), d("1"), d("0"));
        assert_eq!((t.discount, t.gross), (d("0.13"), d("12.37")));
        // 100,05 × 19 % = 19,0095 → 19,01.
        assert_eq!(offer_totals(d("100.05"), d("0"), d("19")).vat, d("19.01"));
        assert_eq!(offer_totals(d("0"), d("10"), d("19")).gross, Decimal::ZERO);
    }

    #[test]
    fn company_defaults_fill_missing_fields() {
        let c: Company = serde_json::from_str(r#"{"name":"Grün GmbH"}"#).unwrap();
        assert_eq!(c.name, "Grün GmbH");
        assert_eq!(c.vat_pct, Decimal::from(19));
        assert_eq!(c.offer_validity_days, 30);
    }

    #[test]
    fn chat_request_history_defaults_to_empty() {
        let req: ChatRequest =
            serde_json::from_str(r#"{"question":"Wo ist das LV Kita?"}"#).unwrap();
        assert!(req.history.is_empty());
    }
}
