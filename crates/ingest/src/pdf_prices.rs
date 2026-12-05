//! Preise aus eigenen Angeboten im PDF-Format (Druck aus der AVA: „Ordnungszahl
//! Leistungsbeschreibung Menge Einheitspreis Gesamtbetrag“). Gelesen wird der fertige
//! Dokumenttext (Textebene und OCR), damit auch gescannte Angebote zählen.
//!
//! Aufbau einer Position im Druck:
//! ```text
//! 02.01 Auf- und Abtrag, für Belagsflächen      ← OZ + Kurztext
//! Boden im Bereich des Baufeldes lösen …        ← Langtext
//! 120,00 m2 25,50 3.060,00                       ← Menge Einheit EP GP (GP fehlt bei Bedarf)
//! ```
//! Titel haben eine OZ, aber keine Mengenzeile vor der nächsten OZ und fallen dadurch weg.
//! Die „Zusammenstellung“ (Titelsummen) am Ende wird übersprungen.

use lv_model::Unit;

use crate::extract::{PRICE_LANGTEXT_MAX, PriceRow};

/// Nur eigene Angebote: Dateiname enthält „Angebot“, Lieferantenangebote sind ausgenommen.
pub fn is_offer_path(rel_path: &str) -> bool {
    let lower = rel_path.to_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    lower.ends_with(".pdf") && name.contains("angebot") && !lower.contains("lieferant")
}

/// Setzt den Dokumenttext aus den gespeicherten Chunks (nach `ord` sortiert) wieder zusammen.
/// Aufeinanderfolgende Chunks einer Seite überlappen um einen Absatz; der wird übersprungen.
pub fn text_from_chunks(chunks: &[(Option<i32>, String)]) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut prev: Option<(Option<i32>, &str)> = None;
    for (page, text) in chunks {
        let mut units: Vec<&str> = text.split("\n\n").collect();
        if let Some((p, last)) = prev
            && p == *page
            && units.first() == Some(&last)
        {
            units.remove(0);
        }
        prev = text.rsplit("\n\n").next().map(|l| (*page, l));
        out.extend(units);
    }
    out.join("\n\n")
}

/// Liest alle Positionen mit Einheitspreis aus dem Text eines Angebots.
pub fn parse_offer(text: &str, lv_name: &str) -> Vec<PriceRow> {
    if !text.contains("Einheitspreis") {
        return Vec::new();
    }
    let mut rows = Vec::new();
    let mut cur: Option<Open> = None;
    // Zwischen „Übertrag“ am Seitenende und dem Tabellenkopf der nächsten Seite stehen Fußzeile
    // und Briefkopf; die gehören nicht in den Langtext.
    let mut skipping = false;
    let mut after_header = false;
    // Schreibweise der ersten OZ nach dem Tabellenkopf (davor stehen Briefkopf und Datum);
    // spätere OZ müssen dazu passen.
    let mut seen_header = false;
    let mut style: Option<OzStyle> = None;

    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.starts_with("Ordnungszahl") {
            skipping = false;
            after_header = true;
            seen_header = true;
            continue;
        }
        if line.starts_with("Übertrag") {
            if !after_header {
                skipping = true;
            }
            continue;
        }
        after_header = false;
        // Titelsummen wie „01 Vorarbeiten 700,00“ sind keine Positionen.
        if line.starts_with("Zusammenstellung") {
            cur = None;
            skipping = true;
            continue;
        }
        // Mengenzeile vor OZ: „1.200 Stück 2,10 2.520,00“ ist keine OZ 1.200. Sie beendet auch
        // das Überspringen der Fußzeile, wenn die Folgeseite keinen Tabellenkopf wiederholt.
        if let Some(open) = cur.as_ref()
            && let Some(q) = qty_line(line)
        {
            let oz = open.oz.clone();
            if let Some(row) = cur.take().and_then(|o| o.finish(q, lv_name)) {
                rows.push(row);
            }
            // Pflanzlisten: unter einer OZ folgen weitere Artikel mit eigener Mengenzeile.
            cur = Some(Open::continuation(&oz));
            skipping = false;
            continue;
        }
        if let Some((oz, rest)) = oz_line(line, style.as_ref()) {
            if seen_header && style.is_none() {
                style = Some(OzStyle::of(line));
            }
            skipping = false;
            cur = Some(Open::new(oz, rest));
            continue;
        }
        if skipping || line.starts_with("Summe") {
            continue;
        }
        if let Some(open) = cur.as_mut() {
            open.push(line);
        }
    }
    rows
}

struct Open {
    oz: String,
    kurztext: String,
    langtext: Vec<String>,
    art: &'static str,
    /// Weiterer Artikel unter derselben OZ (nach einer Mengenzeile).
    continuation: bool,
}

impl Open {
    fn new(oz: &str, rest: &str) -> Self {
        // „***Bedarfsposition ohne Ges.-Betrag“: Kennzeichen statt Kurztext, der folgt danach.
        let (art, kurztext) = match rest.strip_prefix("***") {
            Some(mark) => {
                let m = mark.to_lowercase();
                let art = if m.contains("bedarf") {
                    "bedarf"
                } else if m.contains("wahl") || m.contains("alternativ") {
                    "alternativ"
                } else if m.contains("zulage") {
                    "zulage"
                } else {
                    "normal"
                };
                (art, String::new())
            }
            None => ("normal", rest.to_string()),
        };
        Self {
            oz: oz.to_string(),
            kurztext,
            langtext: Vec::new(),
            art,
            continuation: false,
        }
    }

    fn continuation(oz: &str) -> Self {
        Self {
            continuation: true,
            ..Self::new(oz, "")
        }
    }

    fn push(&mut self, line: &str) {
        if self.kurztext.is_empty() && line.starts_with("***") {
            self.art = Self::new(&self.oz, line).art;
        } else if self.kurztext.is_empty() {
            self.kurztext = line.to_string();
        } else {
            self.langtext.push(line.to_string());
        }
    }

    fn finish(self, q: Qty, lv_name: &str) -> Option<PriceRow> {
        if self.kurztext.is_empty() || q.ep <= 0.0 {
            return None;
        }
        // Weitere Artikel unter einer OZ nur mit (passendem) Gesamtbetrag: sonst sähen auch
        // Summenzeilen wie „01 Vorarbeiten 700,00“ nach Menge, Einheit und EP aus.
        if self.continuation && self.art == "normal" && q.gp.is_none() {
            return None;
        }
        // Mit Gesamtbetrag: Menge × EP muss passen, sonst ist die Zeile falsch gelesen (OCR).
        if let (Some(menge), Some(gp)) = (q.menge_f, q.gp)
            && (menge * q.ep - gp).abs() > (gp.abs() * 0.01).max(0.05)
        {
            return None;
        }
        let langtext: String = self
            .langtext
            .join("\n")
            .chars()
            .take(PRICE_LANGTEXT_MAX)
            .collect();
        Some(PriceRow {
            phase: 84,
            lv_name: lv_name.to_string(),
            oz: self.oz,
            kurztext: self.kurztext,
            langtext,
            menge: q.menge,
            einheit: Some(q.einheit),
            ep: q.ep_s,
            art: self.art.to_string(),
        })
    }
}

/// OZ am Zeilenanfang (mindestens zwei Ebenen wie `01.02` oder `1.2.30`) und Text danach.
/// Einstufige Nummern wie „1 Stk Linde“ im Langtext sind damit keine Position, ebenso Zahlen
/// mit Einheit („2.50 m breit“) und OZ in anderer Schreibweise als `style` („15.03. bis …“).
fn oz_line<'a>(line: &'a str, style: Option<&OzStyle>) -> Option<(&'a str, &'a str)> {
    let (first, rest) = line.split_once(char::is_whitespace)?;
    let oz = first.strip_suffix('.').unwrap_or(first);
    let segs: Vec<&str> = oz.split('.').collect();
    let ok = segs.len() >= 2
        && segs
            .iter()
            .all(|s| (1..=4).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()));
    let rest = rest.trim();
    let starts_text = rest
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '*');
    let unit_follows = rest
        .split_whitespace()
        .next()
        .is_some_and(|w| Unit::parse(w).is_some());
    let fits = style.is_none_or(|s| s.fits(line));
    (ok && starts_text && !unit_follows && fits && !is_date(&segs)).then_some((oz, rest))
}

/// `TT.MM.JJJJ` (Langtext, Briefkopf): `fits` prüft nur so viele Stufen, wie der Stil hat, und
/// ließe „15.03.2025 Beginn …“ bei Stil `01.01` als OZ durch.
/// shortcut: eine echte OZ wie `01.12.2020` (Position 1900–2099) gilt dann auch als Datum;
/// erst ändern, wenn solche LV auftauchen.
fn is_date(segs: &[&str]) -> bool {
    let num = |s: &str, lo: u32, hi: u32| s.parse::<u32>().is_ok_and(|n| (lo..=hi).contains(&n));
    matches!(segs, [d, m, y] if d.len() == 2 && m.len() == 2 && y.len() == 4
        && num(d, 1, 31) && num(m, 1, 12) && num(y, 1900, 2099))
}

/// Schreibweise einer OZ: Punkt am Ende und Breite der mit Null aufgefüllten Stufen
/// (`01.02.0010` → 2, 2, 4; `1.10` legt keine Breite fest).
struct OzStyle {
    dot: bool,
    widths: Vec<Option<usize>>,
}

impl OzStyle {
    fn segments(line: &str) -> (bool, std::str::Split<'_, char>) {
        let first = line.split(char::is_whitespace).next().unwrap_or("");
        match first.strip_suffix('.') {
            Some(oz) => (true, oz.split('.')),
            None => (false, first.split('.')),
        }
    }

    fn of(line: &str) -> Self {
        let (dot, segs) = Self::segments(line);
        let widths = segs
            .map(|s| (s.len() > 1 && s.starts_with('0')).then_some(s.len()))
            .collect();
        Self { dot, widths }
    }

    fn fits(&self, line: &str) -> bool {
        let (dot, segs) = Self::segments(line);
        dot == self.dot
            && segs
                .zip(&self.widths)
                .all(|(s, w)| w.is_none_or(|w| s.len() == w))
    }
}

struct Qty {
    menge: Option<String>,
    menge_f: Option<f64>,
    einheit: String,
    ep: f64,
    ep_s: String,
    gp: Option<f64>,
}

/// Mengenzeile: `120,00 m2 25,50 [3.060,00]` oder `pauschal 1.000,00` / `psch 700,00 [700,00]`.
fn qty_line(line: &str) -> Option<Qty> {
    let toks: Vec<&str> = line
        .split_whitespace()
        .filter(|t| *t != "€")
        .skip_while(|t| t.eq_ignore_ascii_case("ca."))
        .collect();
    let (menge, unit, prices) = match toks.as_slice() {
        [m, u, p @ ..] if quantity(m).is_some() && de_num(u).is_none() => (Some(*m), *u, p),
        [u, p @ ..] if de_num(u).is_none() && is_lump(u) => (None, *u, p),
        _ => return None,
    };
    let (ep, gp) = match prices {
        [ep] => (*ep, None),
        [ep, gp] => (*ep, Some(*gp)),
        _ => return None,
    };
    let (ep_s, ep) = de_num(ep)?;
    let gp = match gp {
        Some(g) => Some(de_num(g)?.1),
        None => None,
    };
    let (menge, menge_f) = match menge {
        Some(m) => {
            let (s, f) = quantity(m)?;
            (Some(s), Some(f))
        }
        None => (Some("1".to_string()), Some(1.0)),
    };
    // Wie in GAEB-Dateien schreiben (m² → m2, Stück → St); „Ifm“ ist ein OCR-Lesefehler für lfm.
    let einheit = Unit::parse(if unit == "Ifm" { "lfm" } else { unit })
        .map_or_else(|| unit.to_string(), |u| u.symbol().to_string());
    Some(Qty {
        menge,
        menge_f,
        einheit,
        ep,
        ep_s,
        gp,
    })
}

fn is_lump(u: &str) -> bool {
    Unit::parse(u) == Some(Unit::Psch)
}

/// Menge: deutsche Zahl mit Nachkommastellen oder ganze Stückzahl (`290`, `1.200`).
fn quantity(s: &str) -> Option<(String, f64)> {
    if (1..=6).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()) {
        return Some((s.to_string(), s.parse().ok()?));
    }
    let groups: Vec<&str> = s.split('.').collect();
    let grouped = groups.len() > 1
        && (1..=3).contains(&groups[0].len())
        && groups[1..].iter().all(|g| g.len() == 3)
        && groups.iter().all(|g| g.bytes().all(|b| b.is_ascii_digit()));
    if grouped {
        let plain = groups.concat();
        return Some((plain.clone(), plain.parse().ok()?));
    }
    de_num(s)
}

/// Deutsche Zahl mit 2–3 Nachkommastellen (`1.234,56`) → (`"1234.56"`, Wert).
fn de_num(s: &str) -> Option<(String, f64)> {
    let (int, frac) = s.split_once(',')?;
    if !(2..=3).contains(&frac.len()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let groups: Vec<&str> = int.split('.').collect();
    let ok = !groups[0].is_empty()
        && groups[0].len() <= if groups.len() > 1 { 3 } else { 9 }
        && groups[1..].iter().all(|g| g.len() == 3)
        && groups.iter().all(|g| g.bytes().all(|b| b.is_ascii_digit()));
    if !ok {
        return None;
    }
    let plain = format!("{}.{frac}", groups.concat());
    let v = plain.parse().ok()?;
    Some((plain, v))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFER: &str = "Angebot

Ordnungszahl Leistungsbeschreibung Menge Einheitspreis (€) Gesamtbetrag (€)

01 Vorarbeiten

01.01 Baustelleneinrichtung
Einmaliges Einrichten und Räumen der Baustelle.

1,00 psch 700,00 700,00

01.02 ***Bedarfsposition ohne Ges.-Betrag

Verkehrsrechtliche Anordnung einholen,
vorhalten für die Dauer der Baumaßnahme.

Übertrag: 700,00

Mitglied im Verband ARTINGER GmbH & Co. KG
IBAN: DE00 0000

Angebot
Seite 2 / 33

Ordnungszahl Leistungsbeschreibung Menge Einheitspreis (€) Gesamtbetrag (€)

Übertrag: 700,00

1,00 psch 530,00

Summe 01 Vorarbeiten 700,00

02 Erdarbeiten

02.01 Auf- und Abtrag
lt. Baubeschreibung:
1 Stk Winter-Linde 1. Wuchsordnung
1 m3 = 1,50 to lose Masse

1.200,00 m² 25,50 30.600,00

02.02 Falsch gelesen
10,00 m2 5,00 99,00

02.03 Pauschale
pauschal 1.000,00

03.01 Gräser
Miscanthus giganteus
Tb
ca. 290 Stück 5,70 1.653,00
Phragmites australis
380 Stück 2,45 931,00
***Alternativposition
Typha latifolia
380 Stück (2,95 ) (1.121,00 )
";

    #[test]
    fn reads_positions_across_page_break() {
        let rows = parse_offer(OFFER, "Angebot Test");
        let got: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.oz.as_str(),
                    r.kurztext.as_str(),
                    r.menge.as_deref(),
                    r.einheit.as_deref(),
                    r.ep.as_str(),
                    r.art.as_str(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (
                    "01.01",
                    "Baustelleneinrichtung",
                    Some("1.00"),
                    Some("psch"),
                    "700.00",
                    "normal"
                ),
                (
                    "01.02",
                    "Verkehrsrechtliche Anordnung einholen,",
                    Some("1.00"),
                    Some("psch"),
                    "530.00",
                    "bedarf"
                ),
                (
                    "02.01",
                    "Auf- und Abtrag",
                    Some("1200.00"),
                    Some("m2"),
                    "25.50",
                    "normal"
                ),
                (
                    "02.03",
                    "Pauschale",
                    Some("1"),
                    Some("psch"),
                    "1000.00",
                    "normal"
                ),
                ("03.01", "Gräser", Some("290"), Some("St"), "5.70", "normal"),
                (
                    "03.01",
                    "Phragmites australis",
                    Some("380"),
                    Some("St"),
                    "2.45",
                    "normal"
                ),
            ]
        );
        // Fußzeile und Briefkopf der Folgeseite gehören nicht in den Langtext.
        assert_eq!(rows[1].langtext, "vorhalten für die Dauer der Baumaßnahme.");
        assert!(rows[2].langtext.contains("1 Stk Winter-Linde"));
    }

    fn summary(rows: &[PriceRow]) -> Vec<(&str, &str, Option<&str>, &str)> {
        rows.iter()
            .map(|r| {
                (
                    r.oz.as_str(),
                    r.kurztext.as_str(),
                    r.menge.as_deref(),
                    r.ep.as_str(),
                )
            })
            .collect()
    }

    const HEAD: &str =
        "Ordnungszahl Leistungsbeschreibung Menge Einheitspreis (€) Gesamtbetrag (€)";

    /// `1.200 Stück 2,10 2.520,00`: gruppierte Stückzahl, keine OZ 1.200.
    #[test]
    fn grouped_integer_quantity_is_not_an_oz() {
        let text = format!(
            "{HEAD}\n04.01 Bodendecker\nCotoneaster dammeri\n1.200 Stück 2,10 2.520,00\n\
             04.02 Stauden\n50 Stück 4,00 200,00"
        );
        assert_eq!(
            summary(&parse_offer(&text, "x")),
            [
                ("04.01", "Bodendecker", Some("1200"), "2.10"),
                ("04.02", "Stauden", Some("50"), "4.00"),
            ]
        );
        assert_eq!(quantity("1.200").unwrap().0, "1200");
        assert_eq!(quantity("12.345.678").unwrap().0, "12345678");
        assert!(quantity("1.20").is_none());
        assert!(quantity("01.02").is_none());
    }

    /// Langtextzeilen mit Maß oder Datum sind keine OZ; das Datum im Briefkopf (vor dem
    /// Tabellenkopf) legt die OZ-Schreibweise nicht fest.
    #[test]
    fn langtext_numbers_and_dates_are_not_oz() {
        let text = format!(
            "28.02.2025 Angebot Kita\n{HEAD}\n01.01 Pflanzarbeiten\nStreifen 2.50 m breit\n\
             2.50 m breit, Pflanzzeit\n15.03. bis 30.04. pflanzen\n1.5 Tonnen Kompost\n\
             15.03.2025 Beginn der Pflanzzeit\n120,00 m2 8,00 960,00"
        );
        let rows = parse_offer(&text, "x");
        assert_eq!(
            summary(&rows),
            [("01.01", "Pflanzarbeiten", Some("120.00"), "8.00")]
        );
        assert!(rows[0].langtext.contains("15.03. bis 30.04. pflanzen"));
        assert!(rows[0].langtext.contains("2.50 m breit, Pflanzzeit"));
        assert!(rows[0].langtext.contains("1.5 Tonnen Kompost"));
        assert!(
            rows[0]
                .langtext
                .contains("15.03.2025 Beginn der Pflanzzeit")
        );
    }

    /// Zusammenstellung nach einer Pflanzliste: Titelsummen werden keine Preise.
    #[test]
    fn summary_block_yields_no_rows() {
        let text = format!(
            "{HEAD}\n03.01 Gräser\n290 Stück 5,70 1.653,00\nPhragmites australis\n\
             380 Stück 2,45 931,00\nZusammenstellung\n01 Vorarbeiten 700,00\n\
             02 Erdarbeiten 30.600,00\n03 Pflanzarbeiten 2.584,00\nGesamtsumme netto 33.884,00"
        );
        assert_eq!(
            summary(&parse_offer(&text, "x")),
            [
                ("03.01", "Gräser", Some("290"), "5.70"),
                ("03.01", "Phragmites australis", Some("380"), "2.45"),
            ]
        );
        // Weiterer Artikel ohne Gesamtbetrag zählt nicht (außer Bedarf/Wahl).
        let text = format!(
            "{HEAD}\n03.01 Gräser\n290 Stück 5,70 1.653,00\nTitelsumme\n01 Vorarbeiten 700,00\n\
             ***Bedarfsposition\nTypha latifolia\n10 Stück 3,00"
        );
        let rows = parse_offer(&text, "x");
        assert_eq!(
            summary(&rows),
            [
                ("03.01", "Gräser", Some("290"), "5.70"),
                ("03.01", "Typha latifolia", Some("10"), "3.00"),
            ]
        );
        assert_eq!(rows[1].art, "bedarf");
    }

    /// Seitenumbruch ohne wiederholten Tabellenkopf: die Mengenzeile nach der Fußzeile gehört
    /// noch zur offenen Position, die Fußzeile nicht in den Langtext.
    #[test]
    fn page_break_without_repeated_header() {
        let text = format!(
            "{HEAD}\n05.01 Rasen ansäen\nSaatgut RSM 7.1.2\nÜbertrag: 1.000,00\n\
             Musterfirma GmbH Amtsgericht Regensburg\nSeite 3 / 10\nÜbertrag: 1.000,00\n\
             500,00 m2 1,20 600,00\n05.02 Mähen\n3 St 50,00 150,00"
        );
        let rows = parse_offer(&text, "x");
        assert_eq!(
            summary(&rows),
            [
                ("05.01", "Rasen ansäen", Some("500.00"), "1.20"),
                ("05.02", "Mähen", Some("3"), "50.00"),
            ]
        );
        assert_eq!(rows[0].langtext, "Saatgut RSM 7.1.2");
    }

    /// Wie `refresh_pdf_prices` den Text liest: aus den gespeicherten Chunks. Die Überlappung
    /// der Chunks darf weder fehlen noch doppelt erscheinen.
    #[test]
    fn text_from_chunks_roundtrip() {
        let cfg = crate::ChunkConfig {
            target: 60,
            max: 120,
        };
        let page = |n: u32| crate::PageText {
            page: Some(n),
            text: (1..=12)
                .map(|i| format!("S{n} Absatz {i}"))
                .collect::<Vec<_>>()
                .join("\n\n"),
        };
        let pages = [page(1), page(2)];
        let chunks: Vec<(Option<i32>, String)> = crate::chunk_pages(&pages, &cfg)
            .into_iter()
            .map(|c| (c.page.map(|p| p as i32), c.text))
            .collect();
        assert!(chunks.len() > 4, "Test braucht überlappende Chunks");
        let expected = format!("{}\n\n{}", pages[0].text, pages[1].text);
        assert_eq!(text_from_chunks(&chunks), expected);
    }

    #[test]
    fn no_header_no_prices() {
        assert!(parse_offer("01.01 Pflaster\n10,00 m2 5,00 50,00", "x").is_empty());
    }

    #[test]
    fn offer_paths() {
        assert!(is_offer_path(
            "2025/MADER/01_Ausführung/Angebot Fa. Artinger - 28.02.25.pdf"
        ));
        assert!(!is_offer_path(
            "2020/X/04_Lieferantendokumentation/Angebote/Baustoff Angebot.pdf"
        ));
        assert!(!is_offer_path("2020/Angebote/LV.pdf"));
        assert!(!is_offer_path("2020/X/Angebot.d84"));
    }

    #[test]
    fn german_numbers() {
        assert_eq!(de_num("1.234,56").unwrap().0, "1234.56");
        assert_eq!(de_num("12,500").unwrap().0, "12.500");
        assert!(de_num("1234").is_none());
        assert!(de_num("12.34,56").is_none());
        assert!(de_num("m2").is_none());
    }

    #[test]
    fn chunks_overlap_is_dropped() {
        let chunks = vec![
            (Some(1), "A\n\nB".to_string()),
            (Some(1), "B\n\nC".to_string()),
            (Some(2), "C\n\nD".to_string()),
        ];
        assert_eq!(text_from_chunks(&chunks), "A\n\nB\n\nC\n\nC\n\nD");
    }
}
