//! Preisanfrage an einen Lieferanten als Excel-Datei. Der Lieferant trägt EP und Gültigkeit ein
//! und schickt die Datei zurück; der Rücklauf liest sie wieder ein.

use lv_model::Decimal;
use rust_decimal::prelude::ToPrimitive;
use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Formula, Workbook};

use crate::ExportError;

#[derive(Debug, Clone, Default)]
pub struct InquirySheet {
    /// Anfragenummer (ANF-JJJJ-NNNN).
    pub nr: String,
    /// Absender: Firmenname und Anschrift, je Eintrag eine Zeile.
    pub from: Vec<String>,
    pub supplier: String,
    /// Datum der Anfrage, fertig formatiert.
    pub date: String,
    pub reply_by: Option<String>,
    pub valid_until: Option<String>,
    pub message: String,
    pub items: Vec<InquiryLine>,
}

#[derive(Debug, Clone)]
pub struct InquiryLine {
    pub bezeichnung: String,
    pub einheit: String,
    pub menge: Decimal,
}

pub fn inquiry_to_xlsx(s: &InquirySheet) -> Result<Vec<u8>, ExportError> {
    let bold = Format::new().set_bold();
    let title = Format::new().set_bold().set_font_size(14);
    let header = Format::new()
        .set_bold()
        .set_background_color(Color::RGB(0xD9E1F2))
        .set_border_bottom(FormatBorder::Thin);
    let text = Format::new().set_text_wrap().set_align(FormatAlign::Top);
    // '#,##0.###' zeigt ganze Zahlen mit Komma am Ende („120,“).
    let menge = Format::new()
        .set_num_format("#,##0.###")
        .set_align(FormatAlign::Top);
    let menge_ganz = Format::new()
        .set_num_format("#,##0")
        .set_align(FormatAlign::Top);
    let input = Format::new()
        .set_num_format("#,##0.00")
        .set_background_color(Color::RGB(0xFFF2CC))
        .set_border(FormatBorder::Thin);
    let input_text = Format::new()
        .set_background_color(Color::RGB(0xFFF2CC))
        .set_border(FormatBorder::Thin);
    let money = Format::new().set_num_format("#,##0.00");

    let mut wb = Workbook::new();
    let sh = wb.add_worksheet();
    sh.set_name("Preisanfrage")?;
    sh.write_string_with_format(0, 0, format!("Preisanfrage {}", s.nr), &title)?;

    let mut row = 2;
    let mut head = |label: &str, value: &str, row: &mut u32| -> Result<(), ExportError> {
        sh.write_string_with_format(*row, 0, label, &bold)?;
        sh.write_string(*row, 1, value)?;
        *row += 1;
        Ok(())
    };
    head("Von", &s.from.join(", "), &mut row)?;
    head("An", &s.supplier, &mut row)?;
    head("Datum", &s.date, &mut row)?;
    if let Some(d) = &s.reply_by {
        head("Antwort erbeten bis", d, &mut row)?;
    }
    if let Some(d) = &s.valid_until {
        head("Preise gültig bis mindestens", d, &mut row)?;
    }
    head(
        "Bitte angeben",
        "Netto-Einzelpreis je Einheit, Gültigkeit und ggf. Mindestmenge in den gelben Feldern; \
         bei Antwort per Mail die Anfragenummer im Betreff lassen.",
        &mut row,
    )?;
    if !s.message.trim().is_empty() {
        head("Hinweis", s.message.trim(), &mut row)?;
    }

    // Der Rücklauf sucht die Kopfzeile per Text, nicht per Zeilennummer.
    let hr = row + 1;
    let cols: [(&str, f64); 8] = [
        ("Pos", 6.0),
        ("Bezeichnung", 55.0),
        ("Menge", 11.0),
        ("Einheit", 9.0),
        ("EP netto", 12.0),
        ("GP netto", 13.0),
        ("Gültig bis", 12.0),
        ("Mindestmenge / Hinweis", 28.0),
    ];
    for (c, (label, width)) in (0u16..).zip(cols) {
        sh.write_string_with_format(hr, c, label, &header)?;
        sh.set_column_width(c, width)?;
    }
    for (n, (r, it)) in (1u32..).zip((hr + 1..).zip(&s.items)) {
        sh.write_number(r, 0, n)?;
        sh.write_string_with_format(r, 1, &it.bezeichnung, &text)?;
        let fmt = if it.menge.round_dp(3).fract().is_zero() {
            &menge_ganz
        } else {
            &menge
        };
        sh.write_number_with_format(r, 2, it.menge.to_f64().unwrap_or_default(), fmt)?;
        sh.write_string(r, 3, &it.einheit)?;
        sh.write_blank(r, 4, &input)?;
        let excel_row = r + 1;
        sh.write_formula_with_format(
            r,
            5,
            Formula::new(format!(
                "=IF(E{excel_row}=\"\",\"\",C{excel_row}*E{excel_row})"
            )),
            &money,
        )?;
        sh.write_blank(r, 6, &input_text)?;
        sh.write_blank(r, 7, &input_text)?;
    }
    sh.set_freeze_panes(hr + 1, 0)?;
    sh.set_landscape();
    sh.set_footer("&CSeite &P von &N");
    Ok(wb.save_to_buffer()?)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use calamine::{Data, Reader, Xlsx};

    use super::*;

    #[test]
    fn sheet_has_items_and_input_columns() {
        let s = InquirySheet {
            nr: "ANF-2026-0001".into(),
            from: vec!["Grün GmbH".into(), "Hauptstr. 1".into()],
            supplier: "Baustoff AG".into(),
            date: "08.12.2026".into(),
            valid_until: Some("31.03.2027".into()),
            items: vec![
                InquiryLine {
                    bezeichnung: "Schotter 0/32".into(),
                    einheit: "t".into(),
                    menge: Decimal::new(425, 1),
                },
                InquiryLine {
                    bezeichnung: "Betonpflaster 20x10x8 grau".into(),
                    einheit: "m2".into(),
                    menge: Decimal::from(120),
                },
            ],
            ..InquirySheet::default()
        };
        let bytes = inquiry_to_xlsx(&s).unwrap();
        let mut wb: Xlsx<_> = Xlsx::new(Cursor::new(bytes)).unwrap();
        let range = wb.worksheet_range("Preisanfrage").unwrap();
        let rows: Vec<_> = range.rows().collect();
        let hr = rows
            .iter()
            .position(|r| r.get(1) == Some(&Data::String("Bezeichnung".into())))
            .unwrap();
        assert_eq!(rows[hr + 1][1], Data::String("Schotter 0/32".into()));
        assert_eq!(rows[hr + 1][2], Data::Float(42.5));
        assert_eq!(rows[hr + 2][3], Data::String("m2".into()));
        assert_eq!(
            rows[0][0],
            Data::String("Preisanfrage ANF-2026-0001".into())
        );
    }
}
