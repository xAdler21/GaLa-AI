//! Attribute aus Kurz- und Langtext (Maße, Dicke, DN, Körnung, Betonklasse, Pflanzqualität,
//! Material, Farbe) und ihr Vergleich. Eigener kleiner Tokenizer statt Regex.

use serde::{Deserialize, Serialize};

use crate::de_kurz;

/// Vom Langtext zählen nur die ersten Wörter (Anfrage = Kurztext + Anfang des Langtexts).
const LANGTEXT_WOERTER: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttrKind {
    Masse,
    Dicke,
    Dn,
    Koernung,
    Betonklasse,
    Stu,
    Hoehe,
    /// Verpflanzungen, z. B. `3xv`.
    Qualitaet,
    /// Heister, Solitär, Hochstamm …
    Pflanzform,
    /// mB, oB, mDb, Container.
    Ballen,
    Material,
    Farbe,
}

impl AttrKind {
    pub fn label(self) -> &'static str {
        match self {
            AttrKind::Masse => "Maße",
            AttrKind::Dicke => "Dicke",
            AttrKind::Dn => "DN",
            AttrKind::Koernung => "Körnung",
            AttrKind::Betonklasse => "Betonklasse",
            AttrKind::Stu => "StU",
            AttrKind::Hoehe => "Höhe",
            AttrKind::Qualitaet => "Qualität",
            AttrKind::Pflanzform => "Pflanzform",
            AttrKind::Ballen => "Ballen",
            AttrKind::Material => "Material",
            AttrKind::Farbe => "Farbe",
        }
    }

    /// Ein Widerspruch schließt die Referenz aus; sonst gibt er nur einen Abzug.
    pub fn kritisch(self) -> bool {
        !matches!(
            self,
            AttrKind::Ballen | AttrKind::Material | AttrKind::Farbe
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Attr {
    pub kind: AttrKind,
    /// Vergleichswert, z. B. `80` (mm) oder `200x100x80`.
    pub key: String,
    /// Anzeige, z. B. `8 cm`.
    pub text: String,
    /// Aus dem Langtext: Widersprüche zählen nur weich, weil Langtexte oft Nebenleistungen nennen.
    #[serde(default)]
    pub langtext: bool,
}

/// Ergebnis von [`compare`]; Texte für die Erklärung, z. B. „Dicke 8 cm ≠ 10 cm“.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AttrVergleich {
    pub treffer: Vec<String>,
    pub weich: Vec<String>,
    pub kritisch: Vec<String>,
    /// Bestätigter Anteil der Anfrage-Attribute (kritische zählen doppelt), 0–1.
    pub anteil: f64,
}

/// Attribute eines Texts (Kurztext einer Referenz).
pub fn attributes(text: &str) -> Vec<Attr> {
    parse(text, false)
}

/// Attribute der Anfrage: Kurztext, dazu aus dem Langtext die Arten, die der Kurztext nicht nennt.
pub fn query_attributes(kurztext: &str, langtext: &str) -> Vec<Attr> {
    let mut out = parse(kurztext, false);
    let lang = langtext
        .split_whitespace()
        .take(LANGTEXT_WOERTER)
        .collect::<Vec<_>>()
        .join(" ");
    let extra: Vec<Attr> = parse(&lang, true)
        .into_iter()
        .filter(|a| !out.iter().any(|k| k.kind == a.kind))
        .map(|a| Attr {
            langtext: true,
            ..a
        })
        .collect();
    out.extend(extra);
    out
}

/// Vergleicht Anfrage- mit Referenz-Attributen. Kritische Art: Widerspruch, wenn kein Wert passt.
/// Weiche Art: Widerspruch, wenn beide Seiten etwas nennen, das die andere nicht hat.
pub fn compare(query: &[Attr], kand: &[Attr]) -> AttrVergleich {
    let mut v = AttrVergleich::default();
    let (mut soll, mut ist) = (0.0, 0.0);
    let mut arten: Vec<AttrKind> = query.iter().map(|a| a.kind).collect();
    arten.sort();
    arten.dedup();
    for kind in arten {
        let q: Vec<&Attr> = query.iter().filter(|a| a.kind == kind).collect();
        let k: Vec<&Attr> = kand.iter().filter(|a| a.kind == kind).collect();
        let gewicht = if kind.kritisch() { 2.0 } else { 1.0 };
        soll += gewicht;
        if k.is_empty() {
            continue;
        }
        let passt = |a: &Attr, b: &Attr| {
            if kind == AttrKind::Masse {
                masse_passt(&a.key, &b.key)
            } else {
                a.key == b.key
            }
        };
        let ohne_gegenstueck = |xs: &[&Attr], ys: &[&Attr]| -> Vec<String> {
            xs.iter()
                .filter(|x| !ys.iter().any(|y| passt(x, y)))
                .map(|x| x.text.clone())
                .collect()
        };
        let gemeinsam: Vec<String> = q
            .iter()
            .filter(|a| k.iter().any(|b| passt(a, b)))
            .map(|a| a.text.clone())
            .collect();
        let (nur_q, nur_k) = (ohne_gegenstueck(&q, &k), ohne_gegenstueck(&k, &q));
        if !gemeinsam.is_empty() {
            ist += gewicht;
            v.treffer
                .push(format!("{} {}", kind.label(), gemeinsam.join(", ")));
        }
        let widerspruch = if kind.kritisch() {
            gemeinsam.is_empty()
        } else {
            !nur_q.is_empty() && !nur_k.is_empty()
        };
        if widerspruch {
            let text = format!(
                "{} {} ≠ {}",
                kind.label(),
                nur_q.join(", "),
                nur_k.join(", ")
            );
            if kind.kritisch() && !q[0].langtext {
                v.kritisch.push(text);
            } else {
                v.weich.push(text);
            }
        }
    }
    v.anteil = if soll > 0.0 { ist / soll } else { 0.0 };
    v
}

/// Maße passen, wenn die kürzere Angabe in der längeren steckt (20×10 passt zu 20×10×8).
fn masse_passt(a: &str, b: &str) -> bool {
    let (mut x, mut y) = (masse_werte(a), masse_werte(b));
    if x.len() > y.len() {
        std::mem::swap(&mut x, &mut y);
    }
    x.iter()
        .all(|v| match y.iter().position(|w| (v - w).abs() < 0.5) {
            Some(p) => {
                y.remove(p);
                true
            }
            None => false,
        })
}

fn masse_werte(key: &str) -> Vec<f64> {
    key.split('x').filter_map(|s| s.parse().ok()).collect()
}

// ---------------------------------------------------------------------------------------------
// Tokenizer

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    /// `lc` kleingeschrieben mit ß → ss; `raw` für Kürzel wie „mB“/„oB“.
    Wort {
        lc: String,
        raw: String,
    },
    Sym(char),
}

fn tokenize(text: &str) -> Vec<Tok> {
    let cs: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        let start = i;
        if c.is_ascii_digit() {
            while i < cs.len() && cs[i].is_ascii_digit() {
                i += 1;
            }
            let mut s: String = cs[start..i].iter().collect();
            // „1,20“ und „8.5“ sind Dezimalzahlen, „1.000“ ist ein Tausender.
            while i + 1 < cs.len() && matches!(cs[i], ',' | '.') && cs[i + 1].is_ascii_digit() {
                let mut bis = i + 1;
                while bis < cs.len() && cs[bis].is_ascii_digit() {
                    bis += 1;
                }
                let ziffern: String = cs[i + 1..bis].iter().collect();
                if cs[i] == '.' && ziffern.len() == 3 {
                    s.push_str(&ziffern);
                } else if s.contains('.') {
                    break;
                } else {
                    s.push('.');
                    s.push_str(&ziffern);
                }
                i = bis;
            }
            out.push(Tok::Num(s.parse().unwrap_or(0.0)));
        } else if c.is_alphabetic() {
            while i < cs.len() && cs[i].is_alphabetic() {
                i += 1;
            }
            let raw: String = cs[start..i].iter().collect();
            let lc = raw.to_lowercase().replace('ß', "ss");
            out.push(Tok::Wort { lc, raw });
        } else {
            if !c.is_whitespace() {
                out.push(Tok::Sym(match c {
                    '–' | '—' | '‐' => '-',
                    '×' | '*' => 'x',
                    _ => c,
                }));
            }
            i += 1;
        }
    }
    out
}

fn num(t: &[Tok], i: usize) -> Option<f64> {
    match t.get(i) {
        Some(Tok::Num(n)) => Some(*n),
        _ => None,
    }
}

fn wort(t: &[Tok], i: usize) -> Option<&str> {
    match t.get(i) {
        Some(Tok::Wort { lc, .. }) => Some(lc),
        _ => None,
    }
}

fn sym(t: &[Tok], i: usize, c: char) -> bool {
    t.get(i) == Some(&Tok::Sym(c))
}

fn mal(t: &[Tok], i: usize) -> bool {
    sym(t, i, 'x') || wort(t, i) == Some("x")
}

/// Längeneinheit an Stelle `i` als Faktor zu mm.
fn einheit(t: &[Tok], i: usize) -> Option<f64> {
    match wort(t, i)? {
        "mm" => Some(1.0),
        "cm" => Some(10.0),
        "m" => Some(1000.0),
        _ => None,
    }
}

fn ganz(x: f64) -> bool {
    x.fract().abs() < 1e-9
}

/// Überspringt Trenner wie in „StU: 16-18“ oder „d = 8 cm“.
fn nach_trenner(t: &[Tok], mut i: usize) -> usize {
    while matches!(t.get(i), Some(Tok::Sym(':' | '=' | '.' | ','))) {
        i += 1;
    }
    i
}

/// Füllwörter zwischen Schlüsselwort und Zahl.
const FUELL: &[&str] = &[
    "ca",
    "von",
    "bis",
    "mind",
    "mindestens",
    "max",
    "maximal",
    "je",
    "in",
    "mit",
    "aus",
    "und",
    "im",
    "format",
];

/// Das letzte Wort vor Stelle `i` (Satzzeichen und Füllwörter übersprungen, keine Zahl dazwischen).
fn vorwort(t: &[Tok], i: usize) -> Option<&str> {
    for tok in t[..i].iter().rev().take(4) {
        match tok {
            Tok::Sym(_) => {}
            Tok::Wort { lc, .. } if FUELL.contains(&lc.as_str()) => {}
            Tok::Wort { lc, .. } => return Some(lc),
            Tok::Num(_) => return None,
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kontext {
    Stein,
    Korn,
}

const STEIN_KW: &[&str] = &[
    "pflaster", "platte", "stein", "bord", "kante", "rinne", "mauer", "palisade", "stufe",
];
const KORN_KW: &[&str] = &[
    "splitt",
    "kies",
    "schotter",
    "sand",
    "körnung",
    "koernung",
    "gemisch",
    "tragschicht",
    "brech",
    "mineral",
    "frostschutz",
    "granulat",
];

/// Bei Komposita entscheidet das Grundwort (der letzte Bestandteil): „Pflastersplitt“ ist Korn,
/// „Sandsteinpflaster“ ist Stein.
fn kontext_art(w: &str) -> Option<Kontext> {
    let ende = |kws: &[&str]| {
        kws.iter()
            .filter_map(|k| w.rfind(k).map(|p| p + k.len()))
            .max()
    };
    match (ende(STEIN_KW), ende(KORN_KW)) {
        (Some(s), Some(k)) => Some(if k > s { Kontext::Korn } else { Kontext::Stein }),
        (Some(_), None) => Some(Kontext::Stein),
        (None, Some(_)) => Some(Kontext::Korn),
        (None, None) => None,
    }
}

/// Ob „8 cm“ eine Dicke ist: `Some(true)` bei Dicke-Wort, `Some(false)` bei Breite, Tiefe …
fn ist_dicke(t: &[Tok], i: usize) -> Option<bool> {
    const DICKE: &[&str] = &["d", "dick", "dicke", "stark", "stärke", "staerke"];
    const ANDERE_WORT: &[&str] = &["breit", "tief", "hoch", "lang", "h", "b", "l", "t", "ø"];
    const ANDERE_TEIL: &[&str] = &[
        "breite",
        "tiefe",
        "höhe",
        "hoehe",
        "länge",
        "laenge",
        "fuge",
        "bettung",
        "abstand",
        "überdeckung",
        "durchmesser",
        "radius",
    ];
    let andere = |w: &str| ANDERE_WORT.contains(&w) || ANDERE_TEIL.iter().any(|a| w.contains(a));
    if let Some(w) = wort(t, i + 2) {
        if DICKE.contains(&w) {
            return Some(true);
        }
        if andere(w) {
            return Some(false);
        }
    }
    let w = vorwort(t, i)?;
    if DICKE.contains(&w)
        || ["dicke", "stärke", "staerke"]
            .iter()
            .any(|d| w.ends_with(d))
    {
        return Some(true);
    }
    andere(w).then_some(false)
}

/// Prüfsiebe, aus denen Körnungen wie 0/32 oder 2/5 bestehen.
fn sieb(x: f64) -> bool {
    [
        0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 8.0, 11.0, 16.0, 22.0, 32.0, 45.0, 56.0, 63.0,
    ]
    .iter()
    .any(|s| (s - x).abs() < 1e-9)
}

/// „3xv“, „3 x v“, „3x verpflanzt“ an Stelle `j`: Anzahl Tokens.
fn verpflanzt(t: &[Tok], j: usize) -> Option<usize> {
    let n = num(t, j)?;
    if !ganz(n) || !(1.0..=8.0).contains(&n) {
        return None;
    }
    if wort(t, j + 1) == Some("xv") {
        return Some(2);
    }
    (mal(t, j + 1) && wort(t, j + 2).is_some_and(|w| w.starts_with('v'))).then_some(3)
}

/// Zweite Zahl eines Bereichs „a-b“ oder „a/b“ ab Stelle `j` (der ersten Zahl).
fn bereich_ende(t: &[Tok], j: usize) -> Option<f64> {
    if sym(t, j + 1, '-') || sym(t, j + 1, '/') {
        num(t, j + 2)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------------------------
// Parser

fn attr(kind: AttrKind, key: impl Into<String>, text: impl Into<String>) -> Attr {
    Attr {
        kind,
        key: key.into(),
        text: text.into(),
        langtext: false,
    }
}

fn mm_key(mm: f64) -> String {
    de_kurz(mm).replace(',', ".")
}

fn dicke(mm: f64) -> Attr {
    attr(
        AttrKind::Dicke,
        mm_key(mm),
        format!("{} cm", de_kurz(mm / 10.0)),
    )
}

/// Maße in mm; Schlüssel absteigend sortiert, Anzeige in cm in Originalreihenfolge.
fn masse(werte_mm: &[f64]) -> Option<Attr> {
    if werte_mm.iter().any(|v| *v <= 0.0 || *v > 20_000.0) {
        return None;
    }
    let mut s = werte_mm.to_vec();
    s.sort_by(|a, b| b.total_cmp(a));
    let key: Vec<String> = s.iter().map(|v| mm_key(*v)).collect();
    let text: Vec<String> = werte_mm.iter().map(|v| de_kurz(v / 10.0)).collect();
    Some(attr(
        AttrKind::Masse,
        key.join("x"),
        format!("{} cm", text.join("×")),
    ))
}

/// `streng` (Langtext): eine Zahl mit cm/mm gilt nur mit Dicke-Wort als Dicke.
fn parse(text: &str, streng: bool) -> Vec<Attr> {
    let t = tokenize(text);
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        let n = match &t[i] {
            Tok::Num(x) => zahl(&t, i, *x, streng, &mut out),
            Tok::Wort { lc, raw } => wortmuster(&t, i, lc, raw, &mut out),
            Tok::Sym(_) => 0,
        };
        i += n.max(1);
    }
    // Ohne eigene Dicke: kleinster Wert dreiteiliger Maße (20×10×8 → 8 cm).
    if !out.iter().any(|a| a.kind == AttrKind::Dicke) {
        let dicken: Vec<Attr> = out
            .iter()
            .filter(|a| a.kind == AttrKind::Masse)
            .filter_map(|a| {
                let v = masse_werte(&a.key);
                (v.len() == 3).then(|| dicke(v[2]))
            })
            .collect();
        out.extend(dicken);
    }
    out.sort();
    out.dedup();
    out
}

/// Muster ab einer Zahl; gibt die Anzahl verbrauchter Tokens zurück (0 = nichts erkannt).
fn zahl(t: &[Tok], i: usize, a: f64, streng: bool, out: &mut Vec<Attr>) -> usize {
    if let Some(n) = verpflanzt(t, i) {
        let k = format!("{}xv", de_kurz(a));
        out.push(attr(AttrKind::Qualitaet, k.clone(), k));
        return n;
    }
    // Maße mit „x“: 20x10x8, 20 x 10 x 8 cm
    if mal(t, i + 1)
        && let Some(b) = num(t, i + 2)
    {
        let mut werte = vec![a, b];
        let mut j = i + 3;
        if mal(t, j)
            && let Some(c) = num(t, j + 1)
        {
            werte.push(c);
            j += 2;
        }
        let f = einheit(t, j);
        let f = match f {
            Some(f) => {
                j += 1;
                f
            }
            None => 10.0,
        };
        out.extend(masse(&werte.iter().map(|w| w * f).collect::<Vec<_>>()));
        return j - i;
    }
    // Schrägstrich: 20/10/8 (Maße), 0/32 (Körnung), 8/25 cm (Maße)
    if sym(t, i + 1, '/')
        && let Some(b) = num(t, i + 2)
    {
        let mut werte = vec![a, b];
        let mut j = i + 3;
        if sym(t, j, '/')
            && let Some(c) = num(t, j + 1)
        {
            werte.push(c);
            j += 2;
        }
        let f = einheit(t, j);
        let koernung = werte.len() == 2
            && a < b
            && match vorwort(t, i).and_then(kontext_art) {
                Some(Kontext::Korn) => true,
                Some(Kontext::Stein) => false,
                None => sieb(a) && sieb(b) && f.is_none_or(|f| f <= 1.0),
            };
        if koernung {
            let k = format!("{}/{}", de_kurz(a), de_kurz(b));
            out.push(attr(AttrKind::Koernung, k.clone(), k));
        } else {
            let f = f.unwrap_or(10.0);
            out.extend(masse(&werte.iter().map(|w| w * f).collect::<Vec<_>>()));
        }
        return j - i + usize::from(f.is_some());
    }
    // Bereich ohne Schlüsselwort: 16-18 (StU), 150-175 (Höhe)
    if sym(t, i + 1, '-')
        && let Some(b) = num(t, i + 2)
    {
        if einheit(t, i + 3).is_some() {
            return 4; // z. B. „Bettung 3-5 cm“: kein eindeutiges Attribut
        }
        let stein = vorwort(t, i).and_then(kontext_art) == Some(Kontext::Stein);
        if !stein && ganz(a) && ganz(b) && b > a {
            let k = format!("{}-{}", de_kurz(a), de_kurz(b));
            if a >= 6.0 && b <= 50.0 && b - a <= 5.0 {
                out.push(attr(AttrKind::Stu, k.clone(), k));
            } else if a >= 20.0 && b <= 1000.0 && b - a >= 10.0 {
                out.push(attr(AttrKind::Hoehe, k.clone(), k));
            }
        }
        return 3;
    }
    // Dicke: 8 cm, d=8cm, 80 mm
    if let Some(f) = einheit(t, i + 1).filter(|f| *f <= 10.0) {
        if ist_dicke(t, i).unwrap_or(!streng) {
            out.push(dicke(a * f));
        }
        return 2;
    }
    0
}

/// Muster ab einem Wort; gibt die Anzahl verbrauchter Tokens zurück.
fn wortmuster(t: &[Tok], i: usize, lc: &str, raw: &str, out: &mut Vec<Attr>) -> usize {
    match lc {
        "c" | "lc" => {
            if let Some(a) = num(t, i + 1)
                && sym(t, i + 2, '/')
                && let Some(b) = num(t, i + 3)
                && a < b
                && b <= 120.0
            {
                let k = format!("{}{}/{}", lc.to_uppercase(), de_kurz(a), de_kurz(b));
                out.push(attr(AttrKind::Betonklasse, k.to_lowercase(), k));
                return 4;
            }
        }
        "dn" => {
            if let Some(n) = num(t, nach_trenner(t, i + 1)) {
                out.push(attr(AttrKind::Dn, de_kurz(n), de_kurz(n)));
                return nach_trenner(t, i + 1) - i + 1;
            }
        }
        "stu" | "stammumfang" => {
            let j = nach_trenner(t, i + 1);
            if let Some(a) = num(t, j) {
                let (k, n) = match bereich_ende(t, j) {
                    Some(b) => (format!("{}-{}", de_kurz(a), de_kurz(b)), 3),
                    None => (de_kurz(a), 1),
                };
                out.push(attr(AttrKind::Stu, k.clone(), k));
                return j - i + n;
            }
        }
        "h" | "höhe" | "hoehe" if verpflanzt(t, nach_trenner(t, i + 1)).is_none() => {
            let j = nach_trenner(t, i + 1);
            if let Some(a) = num(t, j) {
                if let Some(b) = bereich_ende(t, j) {
                    let k = format!("{}-{}", de_kurz(a), de_kurz(b));
                    out.push(attr(AttrKind::Hoehe, k.clone(), k));
                    return j - i + 3;
                }
                if let Some(f) = einheit(t, j + 1) {
                    let cm = de_kurz(a * f / 10.0);
                    out.push(attr(AttrKind::Hoehe, cm.clone(), format!("{cm} cm")));
                    return j - i + 2;
                }
            }
        }
        _ => {}
    }
    if let Some((k, text)) = pflanzform(t, i, lc) {
        out.push(attr(AttrKind::Pflanzform, k, text));
        return 1;
    }
    if let Some((b, n)) = ballen(t, i, lc, raw) {
        out.push(attr(AttrKind::Ballen, b.to_lowercase(), b));
        return n;
    }
    material_farbe(lc, out);
    1
}

fn pflanzform(t: &[Tok], i: usize, lc: &str) -> Option<(&'static str, &'static str)> {
    // „H“ und „Str“ sind mehrdeutig (Höhe, Straße): nur direkt vor „3xv“.
    let vor_xv = || verpflanzt(t, nach_trenner(t, i + 1)).is_some();
    Some(match lc {
        "hei" | "heister" => ("hei", "Heister"),
        "sol" | "solitär" | "solitaer" => ("sol", "Solitär"),
        "hst" | "hochstamm" => ("hst", "Hochstamm"),
        "stb" | "stammbusch" => ("stb", "Stammbusch"),
        "h" if vor_xv() => ("hst", "Hochstamm"),
        "str" if vor_xv() => ("str", "Strauch"),
        _ => return None,
    })
}

/// Ballenform; „ob“ in Kleinschreibung ist das Wort „ob“, deshalb zählt die Originalschreibung.
fn ballen(t: &[Tok], i: usize, lc: &str, raw: &str) -> Option<(&'static str, usize)> {
    match raw {
        "mB" | "MB" => return Some(("mB", 1)),
        "oB" | "OB" => return Some(("oB", 1)),
        "mDb" | "mDB" | "MDB" => return Some(("mDb", 1)),
        "Co" | "Cont" => return Some(("Co", 1)),
        _ => {}
    }
    if lc == "container" {
        return Some(("Co", 1));
    }
    if sym(t, i + 1, '.')
        && let Some(Tok::Wort { raw: r, .. }) = t.get(i + 2)
    {
        match (lc, r.as_str()) {
            ("m", "B") => return Some(("mB", 3)),
            ("o", "B") => return Some(("oB", 3)),
            ("m", "Db" | "DB") => return Some(("mDb", 3)),
            _ => {}
        }
    }
    match (lc, wort(t, i + 1)?) {
        ("mit", "ballen") => Some(("mB", 2)),
        ("ohne", "ballen") => Some(("oB", 2)),
        ("mit", "drahtballen") => Some(("mDb", 2)),
        _ => None,
    }
}

/// (Wortteil, Anzeige). Komposita zählen („Betonsteinpflaster“ → Beton).
const MATERIAL_TEIL: &[(&str, &str)] = &[
    ("granit", "Granit"),
    ("basalt", "Basalt"),
    ("beton", "Beton"),
    ("klinker", "Klinker"),
    ("naturstein", "Naturstein"),
    ("lärche", "Lärche"),
    ("laerche", "Lärche"),
    ("douglasie", "Douglasie"),
    ("porphyr", "Porphyr"),
    ("grauwacke", "Grauwacke"),
    ("muschelkalk", "Muschelkalk"),
    ("travertin", "Travertin"),
    ("quarzit", "Quarzit"),
    ("sandstein", "Sandstein"),
    ("kalkstein", "Kalkstein"),
    ("diabas", "Diabas"),
    ("robinie", "Robinie"),
    ("bangkirai", "Bangkirai"),
    ("edelstahl", "Edelstahl"),
    ("cortenstahl", "Cortenstahl"),
    ("stahl", "Stahl"),
    ("holz", "Holz"),
    ("asphalt", "Asphalt"),
    ("kunststoff", "Kunststoff"),
    ("aluminium", "Aluminium"),
    ("ziegel", "Ziegel"),
    ("gusseisen", "Gusseisen"),
];
/// Nur am Wortanfang, weil sie in anderen Wörtern stecken („Speicher“, „Weiche“).
const MATERIAL_ANFANG: &[(&str, &str)] = &[
    ("eiche", "Eiche"),
    ("kiefer", "Kiefer"),
    ("fichte", "Fichte"),
];
const MATERIAL_WORT: &[(&str, &str)] = &[
    ("rc", "RC"),
    ("pe", "PE"),
    ("hdpe", "HDPE"),
    ("pvc", "PVC"),
    ("pp", "PP"),
];
/// Farben zählen am Wortende („naturgrau“, „rotbraun“ → braun).
const FARBEN: &[(&str, &str)] = &[
    ("grau", "grau"),
    ("anthrazit", "anthrazit"),
    ("rot", "rot"),
    ("schwarz", "schwarz"),
    ("weiss", "weiß"),
    ("gelb", "gelb"),
    ("braun", "braun"),
    ("beige", "beige"),
    ("ocker", "ocker"),
    ("terracotta", "terracotta"),
    ("terrakotta", "terracotta"),
];

fn material_farbe(lc: &str, out: &mut Vec<Attr>) {
    let material = MATERIAL_TEIL
        .iter()
        .filter(|(m, _)| lc.contains(m))
        .chain(MATERIAL_ANFANG.iter().filter(|(m, _)| lc.starts_with(m)))
        .chain(MATERIAL_WORT.iter().filter(|(m, _)| lc == *m));
    for (_, anzeige) in material {
        out.push(attr(AttrKind::Material, anzeige.to_lowercase(), *anzeige));
    }
    let basis = lc
        .strip_suffix("farben")
        .or_else(|| lc.strip_suffix("farbig"))
        .unwrap_or(lc);
    for (f, anzeige) in FARBEN {
        if basis.ends_with(f) {
            out.push(attr(AttrKind::Farbe, *anzeige, *anzeige));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str, kind: AttrKind) -> Vec<String> {
        attributes(text)
            .into_iter()
            .filter(|a| a.kind == kind)
            .map(|a| a.key)
            .collect()
    }

    fn texte(text: &str, kind: AttrKind) -> Vec<String> {
        attributes(text)
            .into_iter()
            .filter(|a| a.kind == kind)
            .map(|a| a.text)
            .collect()
    }

    #[test]
    fn tokenizer() {
        assert_eq!(
            tokenize("d=8,5cm"),
            vec![
                Tok::Wort {
                    lc: "d".into(),
                    raw: "d".into()
                },
                Tok::Sym('='),
                Tok::Num(8.5),
                Tok::Wort {
                    lc: "cm".into(),
                    raw: "cm".into()
                },
            ]
        );
        assert_eq!(tokenize("1.000")[0], Tok::Num(1000.0));
        assert_eq!(tokenize("1.20")[0], Tok::Num(1.2));
        assert_eq!(tokenize("1.000,50")[0], Tok::Num(1000.5));
        assert_eq!(tokenize("20×10").len(), 3);
    }

    #[test]
    fn masse_schreibweisen_gleich() {
        let soll = vec!["200x100x80".to_string()];
        assert_eq!(keys("Betonsteinpflaster 20x10x8", AttrKind::Masse), soll);
        assert_eq!(keys("Betonsteinpflaster 20/10/8", AttrKind::Masse), soll);
        assert_eq!(keys("Pflaster 20 x 10 x 8 cm", AttrKind::Masse), soll);
        assert_eq!(keys("Pflaster 200 x 100 x 80 mm", AttrKind::Masse), soll);
        assert_eq!(keys("Pflaster 10*20*8", AttrKind::Masse), soll);
        assert_eq!(
            keys("Platte 0,40 x 0,40 m", AttrKind::Masse),
            vec!["400x400"]
        );
        assert_eq!(
            texte("Pflaster 20/10/8", AttrKind::Masse),
            vec!["20×10×8 cm"]
        );
        // dreiteilige Maße liefern die Dicke
        assert_eq!(keys("Pflaster 20x10x8", AttrKind::Dicke), vec!["80"]);
        assert_eq!(
            keys("Tiefbordstein 8/25 cm", AttrKind::Masse),
            vec!["250x80"]
        );
        assert_eq!(
            keys("Granitkleinpflaster 8/11", AttrKind::Masse),
            vec!["110x80"]
        );
    }

    #[test]
    fn dicke() {
        assert_eq!(keys("Betonsteinpflaster 8 cm", AttrKind::Dicke), vec!["80"]);
        assert_eq!(keys("Pflaster, d=8cm", AttrKind::Dicke), vec!["80"]);
        assert_eq!(keys("Platte 80 mm", AttrKind::Dicke), vec!["80"]);
        assert_eq!(keys("Pflaster Dicke 8,5 cm", AttrKind::Dicke), vec!["85"]);
        assert_eq!(texte("Pflaster 80 mm", AttrKind::Dicke), vec!["8 cm"]);
        assert!(keys("Rasenkante Breite 30 cm", AttrKind::Dicke).is_empty());
        assert!(keys("Aushub bis 40 cm tief", AttrKind::Dicke).is_empty());
        assert!(keys("Pflaster, Bettung 4 cm", AttrKind::Dicke).is_empty());
        assert!(keys("Pflaster, Bettung 3-5 cm", AttrKind::Dicke).is_empty());
        // Im Langtext nur mit Dicke-Wort.
        let q = query_attributes(
            "Betonsteinpflaster",
            "Bettung 4 cm, Fugen 5 mm, Steindicke 10 cm",
        );
        let d: Vec<&Attr> = q.iter().filter(|a| a.kind == AttrKind::Dicke).collect();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].key, "100");
        assert!(d[0].langtext);
    }

    #[test]
    fn pflaster_8_gegen_10_cm() {
        let v = compare(
            &attributes("Betonsteinpflaster 8 cm"),
            &attributes("Betonsteinpflaster 10 cm"),
        );
        assert_eq!(v.kritisch, vec!["Dicke 8 cm ≠ 10 cm"]);
        assert_eq!(v.treffer, vec!["Material Beton"]);
    }

    #[test]
    fn dn_koernung_betonklasse() {
        assert_eq!(keys("KG-Rohr DN 100", AttrKind::Dn), vec!["100"]);
        assert_eq!(keys("Rohr DN150", AttrKind::Dn), vec!["150"]);
        let v = compare(
            &attributes("PVC-Rohr DN 100"),
            &attributes("PVC-Rohr DN 150"),
        );
        assert_eq!(v.kritisch, vec!["DN 100 ≠ 150"]);

        assert_eq!(
            keys("Schottertragschicht 0/32", AttrKind::Koernung),
            vec!["0/32"]
        );
        assert_eq!(keys("Splitt 2/5 mm", AttrKind::Koernung), vec!["2/5"]);
        assert_eq!(
            keys("Pflastersplitt 8/11", AttrKind::Koernung),
            vec!["8/11"]
        );
        assert_eq!(
            keys("Mineralgemisch, Körnung 0/45", AttrKind::Koernung),
            vec!["0/45"]
        );
        assert!(keys("Platten 40/40 cm", AttrKind::Koernung).is_empty());
        assert!(
            attributes("Schotter 0/32")
                .iter()
                .all(|a| a.kind != AttrKind::Masse)
        );

        assert_eq!(keys("Beton C20/25", AttrKind::Betonklasse), vec!["c20/25"]);
        assert_eq!(
            texte("Fundament C 25/30", AttrKind::Betonklasse),
            vec!["C25/30"]
        );
        assert!(keys("Beton C20/25", AttrKind::Koernung).is_empty());
        let v = compare(&attributes("Beton C20/25"), &attributes("Beton C25/30"));
        assert_eq!(v.kritisch, vec!["Betonklasse C20/25 ≠ C25/30"]);
    }

    #[test]
    fn pflanzen() {
        let a = attributes("Acer campestre, Hei, 3xv, mB, 150-175");
        let hat = |k: AttrKind, key: &str| a.iter().any(|x| x.kind == k && x.key == key);
        assert!(hat(AttrKind::Pflanzform, "hei"));
        assert!(hat(AttrKind::Qualitaet, "3xv"));
        assert!(hat(AttrKind::Ballen, "mb"));
        assert!(hat(AttrKind::Hoehe, "150-175"));

        let a = attributes("Tilia cordata H 3 x v. m.Db. StU 16-18");
        let hat = |k: AttrKind, key: &str| a.iter().any(|x| x.kind == k && x.key == key);
        assert!(hat(AttrKind::Pflanzform, "hst"));
        assert!(hat(AttrKind::Qualitaet, "3xv"));
        assert!(hat(AttrKind::Ballen, "mdb"));
        assert!(hat(AttrKind::Stu, "16-18"));

        assert_eq!(keys("Hochstamm 18-20 oB", AttrKind::Stu), vec!["18-20"]);
        assert_eq!(keys("Hochstamm 18-20 oB", AttrKind::Ballen), vec!["ob"]);
        assert_eq!(keys("Stammumfang: 20/25 cm", AttrKind::Stu), vec!["20-25"]);
        assert_eq!(
            keys("Strauch, Höhe 60-100", AttrKind::Hoehe),
            vec!["60-100"]
        );
        assert_eq!(
            keys("Stabmattenzaun H = 1,20 m", AttrKind::Hoehe),
            vec!["120"]
        );
        // „ob“ klein ist kein Ballen, „Str.“ ohne Qualität keine Pflanzform.
        assert!(keys("prüfen, ob es passt", AttrKind::Ballen).is_empty());
        assert!(keys("Gartenweg, Str. 5", AttrKind::Pflanzform).is_empty());
        assert_eq!(keys("Pflaster 8 cm hellgrau", AttrKind::Dicke), vec!["80"]);

        let v = compare(
            &attributes("Hei 3xv StU 16-18"),
            &attributes("Sol 4xv StU 18-20"),
        );
        assert_eq!(v.kritisch.len(), 3);
        assert!(v.kritisch.contains(&"StU 16-18 ≠ 18-20".to_string()));
        assert!(v.kritisch.contains(&"Qualität 3xv ≠ 4xv".to_string()));
    }

    #[test]
    fn material_und_farbe() {
        assert_eq!(
            keys("Betonsteinpflaster", AttrKind::Material),
            vec!["beton"]
        );
        assert_eq!(
            keys("Lärchenholz-Palisade", AttrKind::Material),
            vec!["holz", "lärche"]
        );
        assert!(keys("Speicher", AttrKind::Material).is_empty());
        assert_eq!(keys("Pflaster naturgrau", AttrKind::Farbe), vec!["grau"]);
        assert_eq!(keys("Klinker rotbraun", AttrKind::Farbe), vec!["braun"]);
        assert_eq!(keys("anthrazitfarben", AttrKind::Farbe), vec!["anthrazit"]);
        assert!(keys("Grauwacke", AttrKind::Farbe).is_empty());

        // weich: nur Abzug; Holz gemeinsam, Arten verschieden
        let v = compare(
            &attributes("Lärchenholz grau"),
            &attributes("Douglasienholz anthrazit"),
        );
        assert!(v.kritisch.is_empty());
        assert_eq!(
            v.weich,
            vec!["Material Lärche ≠ Douglasie", "Farbe grau ≠ anthrazit"]
        );
        assert_eq!(v.treffer, vec!["Material Holz"]);
        // Teilmenge ist kein Widerspruch
        let v = compare(&attributes("Edelstahl"), &attributes("Stahl"));
        assert!(v.weich.is_empty());
    }

    #[test]
    fn anteil_und_langtext() {
        let q = query_attributes("Betonsteinpflaster 20x10x8 liefern und verlegen", "");
        let gut = compare(&q, &attributes("Betonsteinpflaster 20/10/8 cm"));
        assert!((gut.anteil - 1.0).abs() < 1e-12);
        let rasen = compare(&q, &attributes("Rasenfugenpflaster liefern und verlegen"));
        assert!(rasen.anteil < 1e-12);
        assert!(rasen.kritisch.is_empty());
        let falsch = compare(&q, &attributes("Betonsteinpflaster 20x10x10"));
        assert!(
            falsch
                .kritisch
                .iter()
                .any(|k| k.starts_with("Maße 20×10×8 cm ≠ 20×10×10 cm"))
        );
        // Format im Langtext, Teilmaße passen
        let q = query_attributes(
            "Betonsteinpflaster",
            "Format 20/10 cm, Steindicke 8 cm, Splitt 2/5",
        );
        assert!(
            compare(&q, &attributes("Pflaster 20x10x8"))
                .kritisch
                .is_empty()
        );
        // Widerspruch aus dem Langtext ist nur weich
        let v = compare(&q, &attributes("Pflaster 20x10x10"));
        assert!(v.kritisch.is_empty());
        assert!(v.weich.iter().any(|w| w.starts_with("Dicke")));
    }
}
