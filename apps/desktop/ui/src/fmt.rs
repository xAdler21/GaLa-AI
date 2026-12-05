//! Deutsche Schreibweisen für Zahlen, Beträge und Datumsangaben sowie das Einlesen von
//! Zahleneingaben. Gerundet wird überall kaufmännisch (wie im Server).

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Utc};
use lv_model::{Decimal, RoundingStrategy};

/// Kaufmännisch auf `dp` Stellen.
pub fn round(d: Decimal, dp: u32) -> Decimal {
    d.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero)
}

/// Deutsche Schreibweise mit Tausenderpunkt, mindestens `min_dp` Nachkommastellen.
pub fn num(d: Decimal, min_dp: u32) -> String {
    let d = d.normalize();
    let dp = d.scale().max(min_dp) as usize;
    let s = format!("{d:.dp$}");
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let (sign, digits) = int.strip_prefix('-').map_or(("", int), |r| ("-", r));
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(c);
    }
    let sign = if grouped.chars().all(|c| c == '0' || c == '.') && frac.chars().all(|c| c == '0') {
        ""
    } else {
        sign
    };
    if frac.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped},{frac}")
    }
}

/// Betrag ohne Währungszeichen, 2 Stellen: `1.234,50`.
pub fn amount(d: Decimal) -> String {
    num(round(d, 2), 2)
}

/// Betrag mit Euro: `1.234,50 €`.
pub fn money(d: Decimal) -> String {
    format!("{} €", amount(d))
}

/// Einheitspreis: 2 Stellen, eine dritte nur wenn nötig (`12,345`).
pub fn ep(d: Decimal) -> String {
    num(round(d, 3), 2)
}

/// Prozent: `2,5 %`.
pub fn pct(d: Decimal) -> String {
    format!("{} %", num(d, 0))
}

/// Kurze Beträge für Kennzahlen: `12,3 Tsd. €`, `1,25 Mio. €`.
pub fn money_short(d: Decimal) -> String {
    let abs = d.abs();
    if abs >= Decimal::from(1_000_000) {
        format!("{} Mio. €", num(round(d / Decimal::from(1_000_000), 2), 0))
    } else if abs >= Decimal::from(10_000) {
        format!("{} Tsd. €", num(round(d / Decimal::from(1_000), 1), 0))
    } else {
        money(d)
    }
}

/// `03.12.2026`
pub fn date(d: NaiveDate) -> String {
    d.format("%d.%m.%Y").to_string()
}

/// Zeitpunkt in Ortszeit des Rechners.
pub fn local(t: DateTime<Utc>) -> NaiveDateTime {
    let ms = t.timestamp_millis() as f64;
    // Offset zum Zeitpunkt selbst (Sommer-/Winterzeit), in Minuten westlich von UTC.
    let offset_min = js_offset_minutes(ms);
    t.naive_utc() - chrono::Duration::minutes(offset_min)
}

#[cfg(target_arch = "wasm32")]
fn js_offset_minutes(ms: f64) -> i64 {
    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms)).get_timezone_offset() as i64
}

#[cfg(not(target_arch = "wasm32"))]
fn js_offset_minutes(_ms: f64) -> i64 {
    0
}

/// Jetzt (UTC). chrono hat ohne `clock`-Feature keine Uhr; im Browser liefert sie `Date.now()`.
pub fn now() -> DateTime<Utc> {
    #[cfg(target_arch = "wasm32")]
    let ms = js_sys::Date::now() as i64;
    #[cfg(not(target_arch = "wasm32"))]
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

/// Heutiges Datum in Ortszeit.
pub fn today() -> NaiveDate {
    local(now()).date()
}

/// `03.12.2026, 14:05`
pub fn datetime(t: DateTime<Utc>) -> String {
    local(t).format("%d.%m.%Y, %H:%M").to_string()
}

/// Datum relativ zu `today`: „heute“, „morgen“, „in 3 Tagen“, „vor 2 Tagen“, sonst Datum.
pub fn relative(d: NaiveDate, today: NaiveDate) -> String {
    let days = (d - today).num_days();
    match days {
        0 => "heute".into(),
        1 => "morgen".into(),
        -1 => "gestern".into(),
        2..=13 => format!("in {days} Tagen"),
        -13..=-2 => format!("vor {} Tagen", -days),
        _ => date(d),
    }
}

/// Wochentag kurz: „Mo“ … „So“.
pub fn weekday(d: NaiveDate) -> &'static str {
    ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"][d.weekday().num_days_from_monday() as usize]
}

/// Liest eine Zahleneingabe: `1.234,56`, `1234,56`, `1234.56`, `0.125`, `12,30 €`, `2,5 %`.
/// Ein Punkt gilt nur als Tausendertrenner, wenn kein Komma vorkommt und er saubere
/// Dreiergruppen nach einer Ziffer 1–9 trennt (`1.234`); sonst ist er das Dezimalzeichen.
pub fn parse_decimal(raw: &str) -> Option<Decimal> {
    let t: String = raw
        .trim()
        .trim_end_matches(['€', '%'])
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | '\u{a0}' | '\u{202f}'))
        .collect();
    if t.is_empty() {
        return None;
    }
    let (neg, body) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.as_str()),
    };
    if body.is_empty()
        || !body
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == ',')
    {
        return None;
    }
    let canonical = if body.contains(',') {
        let (int, frac) = body.split_once(',')?;
        if frac.contains(',') || frac.contains('.') || !grouped_or_plain(int) {
            return None;
        }
        format!("{}.{frac}", int.replace('.', ""))
    } else if is_thousands(body) {
        body.replace('.', "")
    } else {
        if body.matches('.').count() > 1 {
            return None;
        }
        body.to_string()
    };
    let canonical = canonical.trim_end_matches('.');
    let canonical = if canonical.starts_with('.') {
        format!("0{canonical}")
    } else {
        canonical.to_string()
    };
    let d: Decimal = canonical.parse().ok()?;
    Some(if neg { -d } else { d })
}

/// `1.234.567` (Dreiergruppen, erste Gruppe beginnt mit 1–9).
fn is_thousands(s: &str) -> bool {
    let mut parts = s.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    let rest: Vec<&str> = parts.collect();
    !rest.is_empty()
        && (1..=3).contains(&first.len())
        && !first.starts_with('0')
        && rest.iter().all(|p| p.len() == 3)
}

/// Ganzzahlteil vor dem Komma: ohne Punkte oder sauber gruppiert.
fn grouped_or_plain(int: &str) -> bool {
    !int.contains('.') || is_thousands(int)
}

/// Einheitspreis-Eingabe: leer = kein Preis; `Err` bei unlesbarer oder negativer Zahl.
/// Auf 3 Stellen kaufmännisch gerundet.
pub fn parse_ep(raw: &str) -> Result<Option<Decimal>, ()> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    match parse_decimal(raw) {
        Some(d) if d >= Decimal::ZERO => Ok(Some(round(d, 3))),
        _ => Err(()),
    }
}

/// Initialen für Avatare: „Anna Huber“ → „AH“, „admin“ → „AD“.
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c == '.' || c == '-' || c == '_' || c == ',')
        .filter(|w| !w.is_empty())
        .collect();
    let s: String = match words.as_slice() {
        [] => "?".into(),
        [one] => one.chars().take(2).collect(),
        [first, .., last] => first.chars().take(1).chain(last.chars().take(1)).collect(),
    };
    s.to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    #[test]
    fn german_numbers() {
        assert_eq!(num(d("1234567.89"), 2), "1.234.567,89");
        assert_eq!(num(d("12.5"), 0), "12,5");
        assert_eq!(num(d("12.345"), 2), "12,345");
        assert_eq!(num(d("-1000"), 2), "-1.000,00");
        assert_eq!(num(d("-0.00"), 2), "0,00");
        assert_eq!(amount(d("0.125")), "0,13");
        assert_eq!(amount(d("2.675")), "2,68");
        assert_eq!(money(d("1234.5")), "1.234,50 €");
        assert_eq!(ep(d("12.3445")), "12,345");
        assert_eq!(ep(d("12.3")), "12,30");
        assert_eq!(pct(d("2.50")), "2,5 %");
        assert_eq!(money_short(d("12345")), "12,3 Tsd. €");
        assert_eq!(money_short(d("1250000")), "1,25 Mio. €");
        assert_eq!(money_short(d("950")), "950,00 €");
    }

    #[test]
    fn parses_inputs() {
        assert_eq!(parse_decimal("1.234,5"), Some(d("1234.5")));
        assert_eq!(parse_decimal(" 12,30 € "), Some(d("12.30")));
        assert_eq!(parse_decimal("1234.56"), Some(d("1234.56")));
        assert_eq!(parse_decimal("0.125"), Some(d("0.125")));
        assert_eq!(parse_decimal("1.234"), Some(d("1234")));
        assert_eq!(parse_decimal("1.234.567"), Some(d("1234567")));
        assert_eq!(parse_decimal("12.5"), Some(d("12.5")));
        assert_eq!(parse_decimal(",5"), Some(d("0.5")));
        assert_eq!(parse_decimal("2,5 %"), Some(d("2.5")));
        assert_eq!(parse_decimal("-3"), Some(d("-3")));
        assert_eq!(parse_decimal("1 234,50"), Some(d("1234.50")));
        for bad in [
            "", "abc", "1,2,3", "1.2.3", "12.34,5", "1,234.5", "-", "1e5",
        ] {
            assert_eq!(parse_decimal(bad), None, "{bad}");
        }
        assert_eq!(parse_ep("12,3456"), Ok(Some(d("12.346"))));
        assert_eq!(parse_ep(""), Ok(None));
        assert_eq!(parse_ep("-3"), Err(()));
        assert_eq!(parse_ep("x"), Err(()));
    }

    #[test]
    fn dates() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        assert_eq!(date(today), "03.12.2026");
        assert_eq!(relative(today, today), "heute");
        assert_eq!(relative(today + chrono::Duration::days(1), today), "morgen");
        assert_eq!(
            relative(today + chrono::Duration::days(5), today),
            "in 5 Tagen"
        );
        assert_eq!(
            relative(today - chrono::Duration::days(3), today),
            "vor 3 Tagen"
        );
        assert_eq!(
            relative(today + chrono::Duration::days(30), today),
            "02.01.2027"
        );
        assert_eq!(weekday(today), "Do");
        assert_eq!(initials("Anna Huber"), "AH");
        assert_eq!(initials("admin"), "AD");
        assert_eq!(initials(""), "?");
    }
}
