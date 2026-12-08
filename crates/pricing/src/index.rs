//! Preisindex je Quartal und Indexfaktor `I(Zielquartal) / I(Quartal des Referenzdatums)`.

use std::collections::BTreeMap;
use std::fmt;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::de;

pub(crate) const KEIN_INDEX: &str = "kein Index hinterlegt";

/// Kalenderquartal; als Text `Q1/2024` (eingelesen auch `2024Q1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Quartal {
    pub jahr: i32,
    pub q: u8,
}

impl Quartal {
    pub fn new(jahr: i32, q: u8) -> Option<Quartal> {
        (1..=4).contains(&q).then_some(Quartal { jahr, q })
    }

    pub fn of(datum: NaiveDate) -> Quartal {
        Quartal {
            jahr: datum.year(),
            q: (datum.month0() / 3 + 1) as u8,
        }
    }

    /// `2024Q1`, `2024-Q1`, `Q1/2024`, `Q1 2024` (Groß-/Kleinschreibung egal).
    pub fn parse(raw: &str) -> Option<Quartal> {
        let s: String = raw
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_uppercase();
        let (jahr, q) = match s.strip_prefix('Q') {
            Some(rest) if rest.contains('/') => {
                let (q, jahr) = rest.split_once('/')?;
                (jahr, q)
            }
            Some(rest) => (rest.get(1..)?, rest.get(..1)?),
            None => {
                let (jahr, q) = s.split_once('Q')?;
                (jahr.trim_end_matches('-'), q)
            }
        };
        Quartal::new(jahr.parse().ok()?, q.parse().ok()?)
    }
}

impl fmt::Display for Quartal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Q{}/{}", self.q, self.jahr)
    }
}

impl TryFrom<String> for Quartal {
    type Error = String;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Quartal::parse(&s).ok_or_else(|| format!("ungültiges Quartal: {s}"))
    }
}

impl From<Quartal> for String {
    fn from(q: Quartal) -> String {
        q.to_string()
    }
}

/// Indexreihe, z. B. Baupreisindex Landschaftsbauarbeiten.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PriceIndex {
    pub label: String,
    pub werte: BTreeMap<Quartal, f64>,
}

impl PriceIndex {
    /// Wert des letzten Quartals mit Wert bis einschließlich zum Quartal von `datum`.
    fn wert_bis(&self, datum: NaiveDate) -> Option<(Quartal, f64)> {
        self.werte
            .range(..=Quartal::of(datum))
            .next_back()
            .map(|(q, v)| (*q, *v))
            .filter(|(_, v)| *v > 0.0)
    }

    /// Faktor von `referenz` auf `stichtag` mit Erklärtext; ohne passende Werte 1.
    pub fn faktor(&self, referenz: NaiveDate, stichtag: NaiveDate) -> (f64, String) {
        match (self.wert_bis(referenz), self.wert_bis(stichtag)) {
            (Some((qa, alt)), Some((qz, ziel))) => {
                let f = ziel / alt;
                let text = format!("{qa}→{qz}: {}/{} = {}", de(ziel, 1), de(alt, 1), de(f, 3));
                (f, text)
            }
            _ => (1.0, KEIN_INDEX.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn datum(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn q(jahr: i32, q: u8) -> Quartal {
        Quartal::new(jahr, q).unwrap()
    }

    #[test]
    fn quartal_lesen_und_anzeigen() {
        assert_eq!(Quartal::parse("2024Q1"), Some(q(2024, 1)));
        assert_eq!(Quartal::parse("2024-q3"), Some(q(2024, 3)));
        assert_eq!(Quartal::parse("Q1/2024"), Some(q(2024, 1)));
        assert_eq!(Quartal::parse(" q4 / 2019 "), Some(q(2019, 4)));
        assert_eq!(Quartal::parse("Q4 2019"), Some(q(2019, 4)));
        assert_eq!(Quartal::parse("Q5/2024"), None);
        assert_eq!(Quartal::parse("2024"), None);
        assert_eq!(q(2024, 1).to_string(), "Q1/2024");
        assert_eq!(Quartal::of(datum("2019-06-30")), q(2019, 2));
        assert_eq!(Quartal::of(datum("2019-07-01")), q(2019, 3));
        assert!(q(2019, 4) < q(2020, 1));
    }

    #[test]
    fn faktor_und_text() {
        let ix = PriceIndex {
            label: "Landschaftsbau".into(),
            werte: [
                (q(2019, 2), 118.4),
                (q(2026, 1), 150.0),
                (q(2026, 2), 152.1),
            ]
            .into(),
        };
        let (f, text) = ix.faktor(datum("2019-05-15"), datum("2026-06-01"));
        assert!((f - 152.1 / 118.4).abs() < 1e-12);
        assert_eq!(text, "Q2/2019→Q2/2026: 152,1/118,4 = 1,285");
        // Zielquartal ohne Wert: nächstliegender früherer (Q2/2026), Referenz ebenso (Q2/2019).
        let (_, text) = ix.faktor(datum("2020-02-01"), datum("2026-12-01"));
        assert_eq!(text, "Q2/2019→Q2/2026: 152,1/118,4 = 1,285");
        // Referenz vor dem ersten Wert: kein Faktor.
        let (f, text) = ix.faktor(datum("2018-01-01"), datum("2026-06-01"));
        assert!((f - 1.0).abs() < 1e-12);
        assert_eq!(text, KEIN_INDEX);
        let leer = PriceIndex::default().faktor(datum("2020-01-01"), datum("2026-01-01"));
        assert_eq!(leer.1, KEIN_INDEX);
    }

    #[test]
    fn serde_mit_quartal_als_schluessel() {
        let ix = PriceIndex {
            label: "X".into(),
            werte: [(q(2024, 1), 100.0)].into(),
        };
        let json = serde_json::to_string(&ix).unwrap();
        assert_eq!(json, r#"{"label":"X","werte":{"Q1/2024":100.0}}"#);
        assert_eq!(serde_json::from_str::<PriceIndex>(&json).unwrap(), ix);
        assert!(serde_json::from_str::<Quartal>(r#""Q9/2024""#).is_err());
    }
}
