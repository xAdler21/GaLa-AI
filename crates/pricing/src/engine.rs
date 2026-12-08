//! Vorschlag aus früheren Preisen: harte Filter, Index- und Mengenfaktor, Ausreißer, Gewichte,
//! gewichteter Median mit Spanne P20–P80.

use lv_model::{Compatibility, Decimal, Dimension, RoundingStrategy, Unit};

use crate::attr::{attributes, compare, query_attributes};
use crate::index::PriceIndex;
use crate::{Candidate, Confidence, Params, Proposal, Query, RefScore, de};

/// Mengenverhältnisse außerhalb davon zählen wie die Grenze (Tippfehler, Pauschalmengen).
const MAX_VERHAELTNIS: f64 = 20.0;
/// Ausreißerprüfung erst ab so vielen Referenzen.
const MIN_FUER_AUSREISSER: usize = 4;
/// Untergrenze der Streuung in ln(EP), damit eng beieinander liegende Preise nicht als Ausreißer
/// gelten (≈ 10 %).
const MIN_STREUUNG: f64 = 0.1;
/// Ab dieser Ähnlichkeit gilt die beste Referenz als stark genug für hohe Konfidenz.
const STARKE_AEHNLICHKEIT: f32 = 0.6;
/// Referenzen unter diesem Anteil des stärksten Gewichts zählen nicht: Im gewichteten Quantil
/// würden sie die Spanne sonst weit zu sich ziehen, obwohl sie kaum Gewicht haben.
const MIN_GEWICHT_REL: f64 = 0.05;

pub(crate) const ABGEWAEHLT: &str = "vom Nutzer abgewählt";

/// Schlägt einen EP für `query` vor. `abgewaehlt` sind Schlüssel von Referenzen, die der Nutzer
/// ausgeschlossen hat; sie bleiben mit Begründung in der Erklärung.
pub fn propose(
    query: &Query,
    kandidaten: &[Candidate],
    index: &PriceIndex,
    params: &Params,
    abgewaehlt: &[String],
) -> Proposal {
    let q_attrs = query_attributes(&query.kurztext, &query.langtext);
    let q_unit = query.einheit.as_deref().and_then(Unit::parse);
    let beta = params.beta.clamp(0.85, 1.0);
    let hwz = params.halbwertszeit_jahre.max(0.1);
    // Stunden-, Tages- und Mietsätze sowie Pauschalen werden nicht mit der Menge billiger.
    let mengeneffekt = !q_unit.is_some_and(|u| {
        matches!(
            u.dimension(),
            Dimension::Time | Dimension::Lump | Dimension::CountTime | Dimension::LengthTime
        )
    });

    struct Bewertet {
        r: RefScore,
        adj: f64,
        alter: f64,
        quelle: f64,
        similarity: f32,
    }

    let mut alle: Vec<Bewertet> = kandidaten
        .iter()
        .map(|k| {
            let v = compare(&q_attrs, &attributes(&k.kurztext));
            let (f_unit, unit_grund, menge_alt) = einheit(query, q_unit, k);
            let (f_index, index_text) = index.faktor(k.datum, query.stichtag);
            let verhaeltnis = match (query.menge.and_then(f64_of), menge_alt) {
                (Some(neu), Some(alt)) if mengeneffekt && neu > 0.0 && alt > 0.0 => {
                    Some((neu / alt).clamp(1.0 / MAX_VERHAELTNIS, MAX_VERHAELTNIS))
                }
                _ => None,
            };
            let f_qty = verhaeltnis.map_or(1.0, |r| r.powf(beta - 1.0));
            let ep_raw = f64_of(k.ep).unwrap_or(0.0);
            let adj = ep_raw * f_unit * f_index * f_qty;
            let alter = ((query.stichtag - k.datum).num_days() as f64 / 365.25).max(0.0);
            let aktualitaet = 0.5_f64.powf(alter / hwz);
            let score = params.a * f64::from(k.similarity) + params.b * v.anteil
                - params.c * v.weich.len() as f64
                + params.d * aktualitaet
                - params.e * verhaeltnis.map_or(0.0, |r| r.ln().abs());
            let excluded = if ep_raw <= 0.0 {
                Some("kein EP".to_string())
            } else if let Some(grund) = unit_grund {
                Some(grund)
            } else if !v.kritisch.is_empty() {
                Some(format!("Widerspruch: {}", v.kritisch.join("; ")))
            } else if abgewaehlt.contains(&k.key) {
                Some(ABGEWAEHLT.to_string())
            } else {
                None
            };
            let mut attr_conflicts = v.kritisch;
            attr_conflicts.extend(v.weich);
            Bewertet {
                r: RefScore {
                    key: k.key.clone(),
                    score,
                    weight: 0.0,
                    ep_raw: k.ep,
                    f_unit,
                    f_index,
                    index_text,
                    f_qty,
                    ep_adj: cent(adj),
                    excluded,
                    attr_matches: v.treffer,
                    attr_conflicts,
                },
                adj,
                alter,
                quelle: k.quelle.gewicht(),
                similarity: k.similarity,
            }
        })
        .collect();

    // Ausreißer: robuster z-Wert auf ln(ep_adj) über die verbliebenen Referenzen.
    let aktiv: Vec<usize> = (0..alle.len())
        .filter(|&i| alle[i].r.excluded.is_none())
        .collect();
    if aktiv.len() >= MIN_FUER_AUSREISSER {
        let logs: Vec<f64> = aktiv.iter().map(|&i| alle[i].adj.ln()).collect();
        let med = median(&logs);
        let abw: Vec<f64> = logs.iter().map(|x| (x - med).abs()).collect();
        let sigma = (median(&abw) * 1.4826).max(MIN_STREUUNG);
        for (&i, x) in aktiv.iter().zip(&logs) {
            let z = (x - med) / sigma;
            if z.abs() > 3.0 {
                let richtung = if z > 0.0 { "höher" } else { "niedriger" };
                let pct = ((x - med).exp() - 1.0).abs() * 100.0;
                alle[i].r.excluded = Some(format!(
                    "Ausreißer: {} % {richtung} als der Median",
                    de(pct, 0)
                ));
            }
        }
    }

    // Gewichte: softmax(s/τ) · Alter · Quelle, auf Summe 1 normiert.
    let tau = params.tau.max(1e-3);
    let max_s = alle
        .iter()
        .filter(|b| b.r.excluded.is_none())
        .map(|b| b.r.score)
        .fold(f64::NEG_INFINITY, f64::max);
    for b in alle.iter_mut().filter(|b| b.r.excluded.is_none()) {
        b.r.weight = ((b.r.score - max_s) / tau).exp() * 0.5_f64.powf(b.alter / hwz) * b.quelle;
    }
    let max_w = alle.iter().map(|b| b.r.weight).fold(0.0, f64::max);
    for b in &mut alle {
        if b.r.weight < max_w * MIN_GEWICHT_REL {
            b.r.weight = 0.0;
        }
    }
    let summe: f64 = alle.iter().map(|b| b.r.weight).sum();
    if summe > 0.0 && summe.is_finite() {
        for b in &mut alle {
            b.r.weight /= summe;
        }
    }

    let mut punkte: Vec<(f64, f64)> = alle
        .iter()
        .filter(|b| b.r.excluded.is_none() && b.r.weight > 0.0)
        .map(|b| (b.adj, b.r.weight))
        .collect();
    punkte.sort_by(|a, b| a.0.total_cmp(&b.0));
    let staerkste = alle
        .iter()
        .filter(|b| b.r.excluded.is_none())
        .max_by(|a, b| a.r.weight.total_cmp(&b.r.weight))
        .map(|b| b.similarity);

    alle.sort_by(|a, b| {
        a.r.excluded
            .is_some()
            .cmp(&b.r.excluded.is_some())
            .then(b.r.weight.total_cmp(&a.r.weight))
            .then(b.r.score.total_cmp(&a.r.score))
    });
    let refs: Vec<RefScore> = alle.into_iter().map(|b| b.r).collect();

    if punkte.is_empty() {
        return Proposal {
            ep: None,
            p20: None,
            p80: None,
            confidence: Confidence::Keine,
            n_eff: 0.0,
            refs,
        };
    }
    let n_eff = 1.0 / punkte.iter().map(|(_, w)| w * w).sum::<f64>();
    let (p20, ep, p80) = (
        quantil(&punkte, 0.2),
        quantil(&punkte, 0.5),
        quantil(&punkte, 0.8),
    );
    let spanne = if ep > 0.0 {
        (p80 - p20) / ep
    } else {
        f64::INFINITY
    };
    let confidence =
        if n_eff >= 3.0 && staerkste.is_some_and(|s| s >= STARKE_AEHNLICHKEIT) && spanne <= 0.25 {
            Confidence::Hoch
        } else if n_eff >= 1.5 {
            Confidence::Mittel
        } else {
            Confidence::Niedrig
        };
    Proposal {
        ep: Some(cent(ep)),
        p20: Some(cent(p20)),
        p80: Some(cent(p80)),
        confidence,
        n_eff,
        refs,
    }
}

/// Faktor auf den EP je Einheit der Anfrage, Ausschlussgrund und Menge in der Einheit der Anfrage.
fn einheit(
    query: &Query,
    q_unit: Option<Unit>,
    k: &Candidate,
) -> (f64, Option<String>, Option<f64>) {
    let menge = k.menge.and_then(f64_of);
    let (Some(q_roh), Some(k_roh)) = (query.einheit.as_deref(), k.einheit.as_deref()) else {
        // Ohne Angabe auf einer Seite lässt sich nichts prüfen.
        return (1.0, None, menge);
    };
    match (q_unit, Unit::parse(k_roh)) {
        (Some(q), Some(ku)) => match ku.compatibility(q) {
            // Menge in q = Menge in ku · f, also EP in q = EP in ku / f.
            Compatibility::Scaled(f) => match f64_of(f).filter(|f| *f > 0.0) {
                Some(f) => (1.0 / f, None, menge.map(|m| m * f)),
                None => (1.0, Some(format!("Einheit {k_roh} ≠ {q_roh}")), menge),
            },
            Compatibility::NeedsDensity => (
                1.0,
                Some(format!(
                    "Einheit {k_roh} ↔ {q_roh} nur mit Dichte vergleichbar"
                )),
                menge,
            ),
            Compatibility::Incompatible => (1.0, Some(format!("Einheit {k_roh} ≠ {q_roh}")), menge),
        },
        _ if q_roh.trim().eq_ignore_ascii_case(k_roh.trim()) => (1.0, None, menge),
        _ => (1.0, Some(format!("Einheit {k_roh} ≠ {q_roh}")), menge),
    }
}

fn f64_of(d: Decimal) -> Option<f64> {
    f64::try_from(d).ok().filter(|x| x.is_finite())
}

/// Kaufmännisch auf Cent.
fn cent(x: f64) -> Decimal {
    Decimal::try_from(x)
        .unwrap_or_default()
        .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

fn median(xs: &[f64]) -> f64 {
    let mut v = xs.to_vec();
    v.sort_by(f64::total_cmp);
    let n = v.len();
    match n {
        0 => 0.0,
        _ if n % 2 == 1 => v[n / 2],
        _ => (v[n / 2 - 1] + v[n / 2]) / 2.0,
    }
}

/// Gewichtetes Quantil über nach Wert sortierte Punkte (Wert, Gewicht): jeder Punkt steht in der
/// Mitte seines Gewichtsanteils, dazwischen linear.
pub(crate) fn quantil(punkte: &[(f64, f64)], p: f64) -> f64 {
    let total: f64 = punkte.iter().map(|(_, w)| w).sum();
    let mut kum = 0.0;
    let mitten: Vec<(f64, f64)> = punkte
        .iter()
        .map(|&(v, w)| {
            let c = (kum + w / 2.0) / total;
            kum += w;
            (c, v)
        })
        .collect();
    let (erst, letzt) = (mitten[0], mitten[mitten.len() - 1]);
    if p <= erst.0 {
        return erst.1;
    }
    if p >= letzt.0 {
        return letzt.1;
    }
    for paar in mitten.windows(2) {
        let ((c0, v0), (c1, v1)) = (paar[0], paar[1]);
        if p <= c1 {
            return if c1 > c0 {
                v0 + (v1 - v0) * (p - c0) / (c1 - c0)
            } else {
                v1
            };
        }
    }
    letzt.1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AngebotStatus, Quartal, Quelle};
    use chrono::NaiveDate;

    fn datum(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn query(kurz: &str, einheit: &str, menge: &str) -> Query {
        Query {
            kurztext: kurz.into(),
            langtext: String::new(),
            einheit: Some(einheit.into()),
            menge: Some(dec(menge)),
            stichtag: datum("2026-06-01"),
        }
    }

    fn kand(key: &str, kurz: &str, einheit: &str, menge: &str, ep: &str, sim: f32) -> Candidate {
        Candidate {
            key: key.into(),
            kurztext: kurz.into(),
            einheit: Some(einheit.into()),
            menge: Some(dec(menge)),
            ep: dec(ep),
            datum: datum("2026-01-15"),
            quelle: Quelle::Abgabe84,
            similarity: sim,
            label: "Test".into(),
        }
    }

    fn excluded<'a>(p: &'a Proposal, key: &str) -> Option<&'a str> {
        p.refs
            .iter()
            .find(|r| r.key == key)
            .unwrap()
            .excluded
            .as_deref()
    }

    #[test]
    fn ohne_kandidaten_kein_vorschlag() {
        let p = propose(
            &query("Rasen mähen", "m2", "100"),
            &[],
            &PriceIndex::default(),
            &Params::default(),
            &[],
        );
        assert_eq!(p.ep, None);
        assert_eq!(p.confidence, Confidence::Keine);
        assert!(p.refs.is_empty());
    }

    #[test]
    fn eine_referenz_gleiche_menge_ergibt_ihren_preis() {
        let p = propose(
            &query("Rasen mähen", "m2", "100"),
            &[kand("a", "Rasen mähen", "m2", "100", "1.25", 1.0)],
            &PriceIndex::default(),
            &Params::default(),
            &[],
        );
        assert_eq!(p.ep, Some(dec("1.25")));
        assert_eq!(p.p20, p.ep);
        assert_eq!(p.confidence, Confidence::Niedrig);
        assert!((p.n_eff - 1.0).abs() < 1e-9);
        assert!((p.refs[0].weight - 1.0).abs() < 1e-9);
    }

    #[test]
    fn pflaster_praxisbeispiel() {
        let q = query(
            "Betonsteinpflaster 20x10x8 liefern und verlegen",
            "m2",
            "500",
        );
        let ks = [
            kand(
                "ok1",
                "Betonsteinpflaster 20x10x8 liefern und verlegen",
                "m2",
                "450",
                "42.00",
                1.0,
            ),
            kand(
                "ok2",
                "Betonsteinpflaster 20/10/8 grau verlegen",
                "m2",
                "600",
                "40.00",
                0.55,
            ),
            kand(
                "ok3",
                "Betonpflaster 20x10x8 cm liefern und verlegen",
                "m2",
                "500",
                "44.00",
                0.7,
            ),
            kand(
                "dick",
                "Betonsteinpflaster 20x10x10 liefern und verlegen",
                "m2",
                "500",
                "55.00",
                0.9,
            ),
            kand(
                "rasen",
                "Rasenfugenpflaster liefern und verlegen",
                "m2",
                "500",
                "70.00",
                0.45,
            ),
            kand(
                "std",
                "Betonsteinpflaster verlegen",
                "h",
                "10",
                "58.00",
                0.5,
            ),
        ];
        let p = propose(&q, &ks, &PriceIndex::default(), &Params::default(), &[]);
        assert!(excluded(&p, "dick").unwrap().contains("Maße"), "{p:#?}");
        assert!(excluded(&p, "std").unwrap().starts_with("Einheit h"));
        let ep = p.ep.unwrap();
        assert!(ep >= dec("40") && ep <= dec("45"), "Vorschlag {ep}");
        let rasen = p.refs.iter().find(|r| r.key == "rasen").unwrap();
        let ok1 = p.refs.iter().find(|r| r.key == "ok1").unwrap();
        assert!(
            rasen.weight < ok1.weight / 5.0,
            "Rasenfugenpflaster dominiert: {p:#?}"
        );
        // Ausgeschlossene stehen am Ende.
        assert!(p.refs.iter().rev().take(2).all(|r| r.excluded.is_some()));
    }

    #[test]
    fn index_und_einheit_werden_umgerechnet() {
        let ix = PriceIndex {
            label: "Landschaftsbau".into(),
            werte: [
                (Quartal::new(2020, 1).unwrap(), 100.0),
                (Quartal::new(2026, 2).unwrap(), 150.0),
            ]
            .into(),
        };
        let mut k = kand("kg", "Rasendünger liefern", "kg", "1000", "2.00", 1.0);
        k.datum = datum("2020-02-01");
        let p = propose(
            &query("Rasendünger liefern", "t", "1"),
            &[k],
            &ix,
            &Params::default(),
            &[],
        );
        let r = &p.refs[0];
        assert!((r.f_unit - 1000.0).abs() < 1e-9);
        assert!((r.f_index - 1.5).abs() < 1e-9);
        assert_eq!(r.index_text, "Q1/2020→Q2/2026: 150,0/100,0 = 1,500");
        // 1000 kg = 1 t: gleiche Menge, kein Mengeneffekt.
        assert!((r.f_qty - 1.0).abs() < 1e-9);
        assert_eq!(r.ep_adj, dec("3000.00"));
        assert_eq!(p.ep, Some(dec("3000.00")));
    }

    #[test]
    fn dichte_und_zeit_einheiten_ausgeschlossen() {
        let q = query("Schotter 0/32 liefern", "m3", "10");
        let p = propose(
            &q,
            &[kand("t", "Schotter 0/32 liefern", "t", "10", "20", 1.0)],
            &PriceIndex::default(),
            &Params::default(),
            &[],
        );
        assert!(excluded(&p, "t").unwrap().contains("Dichte"));
        let q = query("Vorarbeiter", "h", "10");
        let p = propose(
            &q,
            &[kand("tag", "Vorarbeiter", "Tag", "2", "400", 1.0)],
            &PriceIndex::default(),
            &Params::default(),
            &[],
        );
        assert!(excluded(&p, "tag").is_some());
        assert_eq!(p.ep, None);
    }

    #[test]
    fn mengeneffekt_richtung_und_grenzen() {
        let params = Params::default();
        // Größere Menge → niedrigerer EP.
        let p = propose(
            &query("Rasen mähen", "m2", "1000"),
            &[kand("a", "Rasen mähen", "m2", "100", "1.00", 1.0)],
            &PriceIndex::default(),
            &params,
            &[],
        );
        let f = p.refs[0].f_qty;
        assert!((f - 10f64.powf(params.beta - 1.0)).abs() < 1e-12);
        assert!(f < 1.0);
        // Verhältnis auf 20 begrenzt, β auf [0,85; 1,0].
        let mut steil = params;
        steil.beta = 0.5;
        let p = propose(
            &query("Rasen mähen", "m2", "1000000"),
            &[kand("a", "Rasen mähen", "m2", "1", "1.00", 1.0)],
            &PriceIndex::default(),
            &steil,
            &[],
        );
        assert!((p.refs[0].f_qty - 20f64.powf(-0.15)).abs() < 1e-12);
        // Kaum gewichtete Referenz zieht die Spanne nicht zu sich.
        let p = propose(
            &query(
                "Betonsteinpflaster 20x10x8 liefern und verlegen",
                "m2",
                "100",
            ),
            &[
                kand(
                    "a",
                    "Betonsteinpflaster 20x10x8 liefern und verlegen",
                    "m2",
                    "100",
                    "40.00",
                    1.0,
                ),
                kand(
                    "b",
                    "Betonsteinpflaster 20x10x8 liefern und verlegen",
                    "m2",
                    "100",
                    "41.00",
                    1.0,
                ),
                kand("c", "Rasenfugenpflaster liefern", "m2", "100", "60.00", 0.3),
            ],
            &PriceIndex::default(),
            &params,
            &[],
        );
        assert_eq!(p.refs.iter().find(|r| r.key == "c").unwrap().weight, 0.0);
        assert!(p.p80.unwrap() <= dec("41.00"), "{:?}", p.p80);
        // Stundensätze und Pauschalen: kein Mengeneffekt.
        for (einheit, neu, alt) in [("h", "10", "40"), ("psch", "1", "3"), ("StWo", "5", "50")] {
            let p = propose(
                &query("Facharbeiterstunde", einheit, neu),
                &[kand("a", "Facharbeiterstunde", einheit, alt, "58.00", 1.0)],
                &PriceIndex::default(),
                &params,
                &[],
            );
            assert_eq!(p.refs[0].f_qty, 1.0, "{einheit}");
            assert_eq!(p.ep, Some(dec("58.00")), "{einheit}");
        }
    }

    #[test]
    fn ausreisser_und_abwahl() {
        let q = query("Rasen mähen", "m2", "100");
        let mut ks: Vec<Candidate> = ["1.00", "1.05", "0.95", "1.02", "9.50"]
            .iter()
            .enumerate()
            .map(|(i, ep)| kand(&format!("k{i}"), "Rasen mähen", "m2", "100", ep, 1.0))
            .collect();
        let p = propose(&q, &ks, &PriceIndex::default(), &Params::default(), &[]);
        assert!(excluded(&p, "k4").unwrap().starts_with("Ausreißer"));
        assert!(p.ep.unwrap() < dec("1.06"));
        // Abgewählt zählt nicht, bleibt aber sichtbar.
        let p = propose(
            &q,
            &ks,
            &PriceIndex::default(),
            &Params::default(),
            &["k0".into()],
        );
        assert_eq!(excluded(&p, "k0"), Some(ABGEWAEHLT));
        assert_eq!(p.refs.iter().filter(|r| r.weight > 0.0).count(), 3);
        // Enge Streuung: nichts wird ausgeschlossen.
        ks.truncate(4);
        let p = propose(&q, &ks, &PriceIndex::default(), &Params::default(), &[]);
        assert!(p.refs.iter().all(|r| r.excluded.is_none()));
        assert!((p.refs.iter().map(|r| r.weight).sum::<f64>() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn konfidenz_stufen() {
        let q = query("Rasen mähen", "m2", "100");
        let gleich: Vec<Candidate> = (0..4)
            .map(|i| kand(&format!("k{i}"), "Rasen mähen", "m2", "100", "1.00", 0.9))
            .collect();
        let p = propose(&q, &gleich, &PriceIndex::default(), &Params::default(), &[]);
        assert_eq!(p.confidence, Confidence::Hoch);
        assert!((p.n_eff - 4.0).abs() < 1e-9);
        let zwei = &gleich[..2];
        let p = propose(&q, zwei, &PriceIndex::default(), &Params::default(), &[]);
        assert_eq!(p.confidence, Confidence::Mittel);
        // Breite Spanne verhindert „hoch“.
        let breit: Vec<Candidate> = ["1.00", "1.30", "1.60", "1.90"]
            .iter()
            .enumerate()
            .map(|(i, ep)| kand(&format!("b{i}"), "Rasen mähen", "m2", "100", ep, 0.9))
            .collect();
        let p = propose(&q, &breit, &PriceIndex::default(), &Params::default(), &[]);
        assert_eq!(p.confidence, Confidence::Mittel);
    }

    #[test]
    fn alter_und_quelle_wirken_aufs_gewicht() {
        let q = query("Rasen mähen", "m2", "100");
        let mut alt = kand("alt", "Rasen mähen", "m2", "100", "1.00", 1.0);
        alt.datum = datum("2017-06-01");
        let mut verloren = kand("verloren", "Rasen mähen", "m2", "100", "1.00", 1.0);
        verloren.quelle = Quelle::EigenesAngebot {
            status: AngebotStatus::Verloren,
        };
        let mut auftrag = kand("auftrag", "Rasen mähen", "m2", "100", "1.00", 1.0);
        auftrag.quelle = Quelle::Auftrag86;
        let p = propose(
            &q,
            &[alt, verloren, auftrag],
            &PriceIndex::default(),
            &Params::default(),
            &[],
        );
        let keys: Vec<&str> = p.refs.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["auftrag", "verloren", "alt"]);
    }

    #[test]
    fn gewichtete_quantile() {
        let pts = [(10.0, 1.0), (20.0, 1.0)];
        assert!((quantil(&pts, 0.5) - 15.0).abs() < 1e-9);
        assert!((quantil(&pts, 0.2) - 10.0).abs() < 1e-9);
        assert!((quantil(&pts, 0.8) - 20.0).abs() < 1e-9);
        let pts = [(10.0, 3.0), (20.0, 1.0)];
        assert!(quantil(&pts, 0.5) < 15.0);
        assert!((quantil(&[(7.0, 0.3)], 0.9) - 7.0).abs() < 1e-9);
        assert!((median(&[3.0, 1.0, 2.0]) - 2.0).abs() < 1e-9);
        assert!((median(&[4.0, 1.0, 2.0, 3.0]) - 2.5).abs() < 1e-9);
    }

    #[test]
    fn rundung_kaufmaennisch() {
        assert_eq!(cent(1.005_000_1), dec("1.01"));
        assert_eq!(cent(2.344), dec("2.34"));
        assert_eq!(cent(f64::NAN), Decimal::ZERO);
    }
}
