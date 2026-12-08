//! Preis-Engine im EP-Modus: bewertet frühere Preise zu einer LV-Position und schlägt einen EP
//! mit Spanne, Konfidenz und Erklärung vor (Formeln: docs/ARCHITEKTUR.md, Abschnitt B).
//!
//! Rein rechnend, ohne I/O: derselbe Code läuft im Coordinator und als WASM in der Desktop-App,
//! damit das Ab- und Anwählen von Referenzen sofort neu rechnet.

mod attr;
mod backtest;
mod engine;
mod index;
mod trgm;

use chrono::NaiveDate;
use lv_model::{Decimal, Position};
use serde::{Deserialize, Serialize};

pub use attr::{Attr, AttrKind, AttrVergleich, attributes, compare, query_attributes};
pub use backtest::{BacktestReport, HistItem, Kennzahlen, backtest, standard_grid, tune};
pub use engine::propose;
pub use index::{PriceIndex, Quartal};
pub use trgm::trigram_similarity;

/// Die Position, für die ein EP gesucht wird.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Query {
    pub kurztext: String,
    /// Es zählen die ersten ~200 Wörter.
    #[serde(default)]
    pub langtext: String,
    pub einheit: Option<String>,
    pub menge: Option<Decimal>,
    /// Bezug für Index und Alter, in der Regel das Angebotsdatum.
    pub stichtag: NaiveDate,
}

impl Query {
    /// Anfrage zu einer LV-Position; `None` ohne Kurztext.
    pub fn from_position(p: &Position, stichtag: NaiveDate) -> Option<Query> {
        let kurztext = p.kurztext.value.as_deref()?.trim();
        if kurztext.is_empty() {
            return None;
        }
        Some(Query {
            kurztext: kurztext.to_string(),
            langtext: p.langtext.value.clone().unwrap_or_default(),
            einheit: p
                .einheit
                .raw
                .clone()
                .or_else(|| p.einheit.value.map(|u| u.symbol().to_string())),
            menge: p.menge.value,
            stichtag,
        })
    }
}

/// Stand eines in der App erstellten Angebots (gleiche Schreibweise wie `LvStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AngebotStatus {
    Entwurf,
    Abgegeben,
    Beauftragt,
    Verloren,
    Zurueckgezogen,
}

/// Herkunft eines früheren Preises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "art", rename_all = "snake_case")]
pub enum Quelle {
    /// GAEB-Phase 84: Angebotsabgabe.
    Abgabe84,
    /// GAEB-Phase 85: Nebenangebot.
    Nebenangebot85,
    /// GAEB-Phase 86: Auftrag.
    Auftrag86,
    /// Angebot aus der App selbst.
    EigenesAngebot { status: AngebotStatus },
}

impl Quelle {
    /// GAEB-Phase (84–86) aus `price_ref.phase`; Unbekanntes zählt wie eine Abgabe.
    pub fn aus_phase(phase: i16) -> Quelle {
        match phase {
            85 => Quelle::Nebenangebot85,
            86 => Quelle::Auftrag86,
            _ => Quelle::Abgabe84,
        }
    }

    /// Faktor im Gewicht: Beauftragtes zählt voll, Abgegebenes etwas, Verlorenes deutlich weniger.
    pub fn gewicht(self) -> f64 {
        match self {
            Quelle::Auftrag86
            | Quelle::EigenesAngebot {
                status: AngebotStatus::Beauftragt,
            } => 1.0,
            Quelle::Abgabe84
            | Quelle::EigenesAngebot {
                status: AngebotStatus::Abgegeben,
            } => 0.9,
            Quelle::Nebenangebot85
            | Quelle::EigenesAngebot {
                status: AngebotStatus::Verloren,
            } => 0.8,
            // Entwürfe und Zurückgezogenes gehören eigentlich nicht in die Historie.
            Quelle::EigenesAngebot { .. } => 0.5,
        }
    }
}

/// Ein früherer Preis als Referenz.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    /// Stabiler Schlüssel des Aufrufers (für Abwahl und Anzeige).
    pub key: String,
    pub kurztext: String,
    pub einheit: Option<String>,
    pub menge: Option<Decimal>,
    pub ep: Decimal,
    pub datum: NaiveDate,
    pub quelle: Quelle,
    /// Lexikalische Ähnlichkeit des Kurztexts (pg_trgm `similarity`, 0–1).
    pub similarity: f32,
    /// Anzeige, z. B. LV-Name oder Projekt.
    pub label: String,
}

/// Stellschrauben. Score `s = a·similarity + b·attr_match − c·weiche_widersprüche
/// + d·aktualität − e·|ln(menge_neu/menge_alt)|`, Gewicht `softmax(s/τ) · 0,5^(Alter/Halbwertszeit) · Quelle`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub tau: f64,
    /// Mengenexponent der Gesamtkosten (`∝ menge^β`), begrenzt auf [0,85; 1,0].
    pub beta: f64,
    pub halbwertszeit_jahre: f64,
    /// Nur Backtest: höchstens so viele Kandidaten je Position (wie das LIMIT der DB-Abfrage).
    pub max_kandidaten: usize,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            a: 1.0,
            b: 0.5,
            c: 0.25,
            d: 0.1,
            e: 0.05,
            tau: 0.15,
            beta: 0.92,
            halbwertszeit_jahre: 3.0,
            max_kandidaten: 40,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Hoch,
    Mittel,
    Niedrig,
    Keine,
}

/// Bewertung einer Referenz, mit allen Faktoren für die Erklärung.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefScore {
    pub key: String,
    pub score: f64,
    /// Anteil am Vorschlag (0–1, Summe 1); ausgeschlossene 0.
    pub weight: f64,
    pub ep_raw: Decimal,
    /// Umrechnung auf die Einheit der Anfrage (z. B. kg → t), sonst 1.
    pub f_unit: f64,
    pub f_index: f64,
    /// z. B. „Q2/2019→Q2/2026: 152,1/118,4 = 1,285“.
    pub index_text: String,
    pub f_qty: f64,
    /// `ep_raw · f_unit · f_index · f_qty`, auf Cent gerundet.
    pub ep_adj: Decimal,
    /// Grund des Ausschlusses; ausgeschlossene Referenzen zählen nicht.
    pub excluded: Option<String>,
    pub attr_matches: Vec<String>,
    pub attr_conflicts: Vec<String>,
}

/// Preisvorschlag mit Spanne P20–P80; `refs` nach Gewicht sortiert, Ausgeschlossene am Ende.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub ep: Option<Decimal>,
    pub p20: Option<Decimal>,
    pub p80: Option<Decimal>,
    pub confidence: Confidence,
    /// Effektive Anzahl Referenzen `(Σw)²/Σw²`.
    pub n_eff: f64,
    pub refs: Vec<RefScore>,
}

/// Deutsche Zahl mit fester Nachkommazahl, z. B. `1,285`.
fn de(x: f64, stellen: usize) -> String {
    format!("{x:.stellen$}").replace('.', ",")
}

/// Deutsche Zahl ohne überflüssige Nullen (höchstens zwei Nachkommastellen), z. B. `8` oder `8,5`.
fn de_kurz(x: f64) -> String {
    let s = format!("{x:.2}");
    s.trim_end_matches('0')
        .trim_end_matches('.')
        .replace('.', ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deutsche_zahlen() {
        assert_eq!(de(1.28463, 3), "1,285");
        assert_eq!(de(152.1, 1), "152,1");
        assert_eq!(de_kurz(8.0), "8");
        assert_eq!(de_kurz(8.5), "8,5");
        assert_eq!(de_kurz(100.0), "100");
        assert_eq!(de_kurz(0.0), "0");
    }

    #[test]
    fn serde_formate() {
        let q = Quelle::EigenesAngebot {
            status: AngebotStatus::Zurueckgezogen,
        };
        let json = serde_json::to_string(&q).unwrap();
        assert_eq!(
            json,
            r#"{"art":"eigenes_angebot","status":"zurueckgezogen"}"#
        );
        assert_eq!(serde_json::from_str::<Quelle>(&json).unwrap(), q);
        let p: Params = serde_json::from_str(r#"{"tau":0.2}"#).unwrap();
        assert_eq!(p.max_kandidaten, Params::default().max_kandidaten);
        assert!((p.tau - 0.2).abs() < 1e-12);
    }

    #[test]
    fn quellengewichte() {
        assert_eq!(Quelle::aus_phase(86), Quelle::Auftrag86);
        assert_eq!(Quelle::aus_phase(85), Quelle::Nebenangebot85);
        assert_eq!(Quelle::aus_phase(84), Quelle::Abgabe84);
        let beauftragt = Quelle::EigenesAngebot {
            status: AngebotStatus::Beauftragt,
        };
        let verloren = Quelle::EigenesAngebot {
            status: AngebotStatus::Verloren,
        };
        assert!(beauftragt.gewicht() > Quelle::Abgabe84.gewicht());
        assert!(Quelle::Abgabe84.gewicht() > verloren.gewicht());
    }
}
