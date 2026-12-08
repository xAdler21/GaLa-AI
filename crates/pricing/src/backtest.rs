//! Backtest ohne Datenleck: jede Position wird nur aus Positionen vorhergesagt, die zeitlich davor
//! liegen und aus einem anderen Dokument bzw. LV stammen. Kennzahlen: Abdeckung, Median-APE,
//! Trefferquote innerhalb ±15 %.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDate;
use lv_model::Decimal;
use serde::{Deserialize, Serialize};

use crate::index::PriceIndex;
use crate::trgm::trigramme;
use crate::{Candidate, Params, Quelle, Query, propose};

/// Vorauswahl wie in der Datenbank (`pg_trgm.similarity_threshold`).
const MIN_AEHNLICHKEIT: f32 = 0.3;
/// Abweichung, bis zu der ein Vorschlag als Treffer zählt.
const TREFFER_GRENZE: f64 = 0.15;

/// Eine Position der Historie.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistItem {
    pub key: String,
    /// Quelldokument bzw. LV: Positionen derselben Gruppe sagen sich nicht gegenseitig vorher.
    pub group: String,
    pub kurztext: String,
    #[serde(default)]
    pub langtext: String,
    pub einheit: Option<String>,
    pub menge: Option<Decimal>,
    pub ep: Decimal,
    pub datum: NaiveDate,
    pub quelle: Quelle,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Kennzahlen {
    /// Positionen mit EP > 0.
    pub n: usize,
    pub mit_vorschlag: usize,
    /// `mit_vorschlag / n`.
    pub abdeckung: f64,
    /// Median von |Vorschlag − EP| / EP über die Positionen mit Vorschlag.
    pub median_ape: Option<f64>,
    /// Anteil der Vorschläge innerhalb ±15 %.
    pub trefferquote: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BacktestReport {
    pub params: Params,
    pub gesamt: Kennzahlen,
    /// Je Einheit (wie geschrieben, klein), die häufigsten zuerst.
    pub je_einheit: Vec<(String, Kennzahlen)>,
}

/// Backtest mit festen Parametern.
pub fn backtest(history: &[HistItem], index: &PriceIndex, params: &Params) -> BacktestReport {
    let vorauswahl = Vorauswahl::new(history, params.max_kandidaten);
    auswerten(history, &vorauswahl, index, params)
}

/// Bestes Ergebnis aus `grid` nach Trefferquote, bei Gleichstand nach Median-APE; die
/// Kandidaten-Vorauswahl wird nur einmal berechnet (mit `max_kandidaten` des ersten Eintrags).
pub fn tune(history: &[HistItem], index: &PriceIndex, grid: &[Params]) -> Option<BacktestReport> {
    let max = grid.first()?.max_kandidaten;
    let vorauswahl = Vorauswahl::new(history, max);
    grid.iter()
        .map(|p| auswerten(history, &vorauswahl, index, p))
        .max_by(|a, b| {
            a.gesamt
                .trefferquote
                .total_cmp(&b.gesamt.trefferquote)
                .then_with(|| {
                    let ape = |r: &BacktestReport| r.gesamt.median_ape.unwrap_or(f64::INFINITY);
                    ape(b).total_cmp(&ape(a))
                })
        })
}

/// Kleines Raster um die Standardwerte für [`tune`].
pub fn standard_grid() -> Vec<Params> {
    let basis = Params::default();
    let mut out = Vec::new();
    for tau in [0.1, 0.15, 0.3] {
        for b in [0.25, 0.5, 1.0] {
            for halbwertszeit_jahre in [2.0, 3.0, 5.0] {
                out.push(Params {
                    tau,
                    b,
                    halbwertszeit_jahre,
                    ..basis
                });
            }
        }
    }
    out
}

/// Je Position die Indizes der zulässigen Kandidaten (älter, andere Gruppe, ähnlich), ähnlichste
/// zuerst. Gleicher Kurztext mit gleichem EP und gleicher Einheit zählt einmal (der neueste), wie
/// in der Datenbankabfrage.
struct Vorauswahl {
    je_position: Vec<Vec<(usize, f32)>>,
}

impl Vorauswahl {
    fn new(history: &[HistItem], max: usize) -> Vorauswahl {
        let trgm: Vec<Vec<[char; 3]>> = history.iter().map(|h| trigramme(&h.kurztext)).collect();
        let mut invertiert: BTreeMap<[char; 3], Vec<u32>> = BTreeMap::new();
        for (i, ts) in trgm.iter().enumerate() {
            if history[i].ep > Decimal::ZERO {
                for t in ts {
                    invertiert.entry(*t).or_default().push(i as u32);
                }
            }
        }
        let mut zaehler = vec![0u32; history.len()];
        let mut beruehrt: Vec<u32> = Vec::new();
        let je_position = history
            .iter()
            .enumerate()
            .map(|(i, h)| {
                if h.ep <= Decimal::ZERO {
                    return Vec::new();
                }
                for t in &trgm[i] {
                    for &j in invertiert.get(t).map(Vec::as_slice).unwrap_or_default() {
                        if zaehler[j as usize] == 0 {
                            beruehrt.push(j);
                        }
                        zaehler[j as usize] += 1;
                    }
                }
                let mut treffer: Vec<(usize, f32)> = Vec::new();
                for j in beruehrt.drain(..) {
                    let j = j as usize;
                    let gemeinsam = std::mem::take(&mut zaehler[j]) as usize;
                    let k = &history[j];
                    if k.datum >= h.datum || k.group == h.group {
                        continue;
                    }
                    let sim = gemeinsam as f32 / (trgm[i].len() + trgm[j].len() - gemeinsam) as f32;
                    if sim >= MIN_AEHNLICHKEIT {
                        treffer.push((j, sim));
                    }
                }
                treffer.sort_by(|a, b| {
                    b.1.total_cmp(&a.1)
                        .then(history[b.0].datum.cmp(&history[a.0].datum))
                });
                let mut gesehen = HashSet::new();
                treffer.retain(|&(j, _)| {
                    let k = &history[j];
                    gesehen.insert((&k.kurztext, k.ep, k.einheit.as_deref()))
                });
                treffer.truncate(max);
                treffer
            })
            .collect();
        Vorauswahl { je_position }
    }
}

fn auswerten(
    history: &[HistItem],
    vorauswahl: &Vorauswahl,
    index: &PriceIndex,
    params: &Params,
) -> BacktestReport {
    // Einheit → (n, APEs)
    let mut je: BTreeMap<String, (usize, Vec<f64>)> = BTreeMap::new();
    for (h, kandidaten) in history.iter().zip(&vorauswahl.je_position) {
        let Ok(ist) = f64::try_from(h.ep) else {
            continue;
        };
        if ist <= 0.0 {
            continue;
        }
        let eintrag = je
            .entry(h.einheit.as_deref().unwrap_or("").trim().to_lowercase())
            .or_default();
        eintrag.0 += 1;
        if kandidaten.is_empty() {
            continue;
        }
        let query = Query {
            kurztext: h.kurztext.clone(),
            langtext: h.langtext.clone(),
            einheit: h.einheit.clone(),
            menge: h.menge,
            stichtag: h.datum,
        };
        let cands: Vec<Candidate> = kandidaten
            .iter()
            .map(|&(j, sim)| {
                let k = &history[j];
                Candidate {
                    key: k.key.clone(),
                    kurztext: k.kurztext.clone(),
                    einheit: k.einheit.clone(),
                    menge: k.menge,
                    ep: k.ep,
                    datum: k.datum,
                    quelle: k.quelle,
                    similarity: sim,
                    label: String::new(),
                }
            })
            .collect();
        let p = propose(&query, &cands, index, params, &[]);
        if let Some(v) = p.ep.and_then(|e| f64::try_from(e).ok()) {
            eintrag.1.push((v - ist).abs() / ist);
        }
    }
    let kennzahlen = |n: usize, apes: &[f64]| {
        let mut sortiert = apes.to_vec();
        sortiert.sort_by(f64::total_cmp);
        let m = sortiert.len();
        Kennzahlen {
            n,
            mit_vorschlag: m,
            abdeckung: if n > 0 { m as f64 / n as f64 } else { 0.0 },
            median_ape: (m > 0).then(|| {
                if m % 2 == 1 {
                    sortiert[m / 2]
                } else {
                    (sortiert[m / 2 - 1] + sortiert[m / 2]) / 2.0
                }
            }),
            trefferquote: if m > 0 {
                sortiert
                    .iter()
                    .filter(|a| **a <= TREFFER_GRENZE + 1e-9)
                    .count() as f64
                    / m as f64
            } else {
                0.0
            },
        }
    };
    let n_gesamt: usize = je.values().map(|(n, _)| n).sum();
    let alle: Vec<f64> = je.values().flat_map(|(_, a)| a.iter().copied()).collect();
    let mut je_einheit: Vec<(String, Kennzahlen)> = je
        .iter()
        .map(|(e, (n, a))| (e.clone(), kennzahlen(*n, a)))
        .collect();
    je_einheit.sort_by(|a, b| b.1.n.cmp(&a.1.n).then(a.0.cmp(&b.0)));
    BacktestReport {
        params: *params,
        gesamt: kennzahlen(n_gesamt, &alle),
        je_einheit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str, group: &str, kurz: &str, ep: &str, datum: &str) -> HistItem {
        HistItem {
            key: key.into(),
            group: group.into(),
            kurztext: kurz.into(),
            langtext: String::new(),
            einheit: Some("m2".into()),
            menge: Some(Decimal::from(100)),
            ep: ep.parse().unwrap(),
            datum: datum.parse().unwrap(),
            quelle: Quelle::Abgabe84,
        }
    }

    #[test]
    fn kein_datenleck() {
        let h = vec![
            item("a", "lv1", "Rasen mähen", "1.00", "2024-01-01"),
            item("b", "lv2", "Rasen mähen", "1.10", "2025-01-01"),
            // Gleiches Datum wie c, andere Gruppe: zählt nicht (nur echt früher).
            item("c", "lv3", "Rasen mähen", "5.00", "2026-01-01"),
            item("d", "lv4", "Rasen mähen", "9.00", "2026-01-01"),
            // Gleiche Gruppe wie b: zählt nicht für b.
            item("e", "lv2", "Rasen mähen", "1.20", "2023-06-01"),
        ];
        let v = Vorauswahl::new(&h, 40);
        let keys = |i: usize| -> Vec<&str> {
            let mut k: Vec<&str> = v.je_position[i]
                .iter()
                .map(|&(j, _)| h[j].key.as_str())
                .collect();
            k.sort();
            k
        };
        assert!(keys(4).is_empty(), "e ist das älteste");
        assert!(keys(0).contains(&"e"));
        assert_eq!(keys(1), ["a"]);
        assert_eq!(keys(2), ["a", "b", "e"]);
        assert_eq!(keys(3), ["a", "b", "e"]);
    }

    #[test]
    fn aehnlichkeit_und_dubletten() {
        let h = vec![
            item("a", "lv1", "Rasen mähen", "1.00", "2024-01-01"),
            item("a2", "lv5", "Rasen mähen", "1.00", "2024-03-01"),
            item("x", "lv2", "Bordstein setzen", "30.00", "2024-01-01"),
            item("q", "lv3", "Rasen mähen und düngen", "1.30", "2026-01-01"),
        ];
        let v = Vorauswahl::new(&h, 40);
        let k: Vec<&str> = v.je_position[3]
            .iter()
            .map(|&(j, _)| h[j].key.as_str())
            .collect();
        // Bordstein ist unähnlich, die beiden gleichen Rasen-Preise zählen einmal (der neuere).
        assert_eq!(k, ["a2"]);
        let sim = v.je_position[3][0].1;
        assert!(
            (sim - crate::trigram_similarity("Rasen mähen", "Rasen mähen und düngen")).abs() < 1e-6
        );
    }

    #[test]
    fn kennzahlen_und_tune() {
        let h = vec![
            item("a", "lv1", "Rasen mähen", "1.00", "2024-01-01"),
            item("b", "lv2", "Rasen mähen", "1.10", "2025-01-01"),
            item("c", "lv3", "Rasen mähen", "1.50", "2026-01-01"),
            item("z", "lv4", "Zaun streichen", "8.00", "2026-02-01"),
        ];
        let r = backtest(&h, &PriceIndex::default(), &Params::default());
        assert_eq!(r.gesamt.n, 4);
        // a und z ohne Vorschlag; b aus a (APE 0,0909), c aus a und b (APE > 15 %).
        assert_eq!(r.gesamt.mit_vorschlag, 2);
        assert!((r.gesamt.abdeckung - 0.5).abs() < 1e-9);
        assert!((r.gesamt.trefferquote - 0.5).abs() < 1e-9);
        assert_eq!(r.je_einheit.len(), 1);
        assert_eq!(r.je_einheit[0].0, "m2");
        let best = tune(&h, &PriceIndex::default(), &standard_grid()).unwrap();
        assert!(best.gesamt.trefferquote >= r.gesamt.trefferquote);
        assert_eq!(standard_grid().len(), 27);
        assert!(tune(&h, &PriceIndex::default(), &[]).is_none());
    }
}
