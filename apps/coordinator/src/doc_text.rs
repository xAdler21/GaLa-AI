//! Text aus Anhängen von Lieferanten-Antworten: PDF (Textebene über PDFium), Excel (xlsx/xlsm)
//! und Textdateien. Gescannte PDFs ohne Textebene liefern keinen Text (keine OCR im Coordinator).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc;

use calamine::{DataRef, Reader, Xlsx, XlsxError};
use tokio::sync::oneshot;

/// Mehr Seiten stehen in einem Lieferantenangebot praktisch nie.
const MAX_PDF_PAGES: u32 = 30;
/// Längste Wartezeit auf den Text eines PDFs (30 Seiten brauchen wenige Sekunden).
const PDF_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

type PdfJob = (PathBuf, oneshot::Sender<Result<String, String>>);

/// PDFium ist nicht thread-safe: ein eigener Thread besitzt die Engine und arbeitet die
/// Aufträge nacheinander ab.
fn pdf_worker() -> &'static mpsc::Sender<PdfJob> {
    static PDF: OnceLock<mpsc::Sender<PdfJob>> = OnceLock::new();
    PDF.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<PdfJob>();
        let spawned = std::thread::Builder::new()
            .name("pdf-text".into())
            .spawn(move || {
                let dir = std::env::var_os("PDFIUM_DIR").map(PathBuf::from);
                let engine = pdf::PdfEngine::load(dir.as_deref()).map_err(|e| e.to_string());
                if let Err(e) = &engine {
                    tracing::warn!(error = %e, "PDFium nicht ladbar: PDF-Anhänge werden nicht gelesen");
                }
                for (path, reply) in rx {
                    let text = match &engine {
                        Ok(engine) => pdf_text(engine, &path),
                        Err(e) => Err(format!("PDFium nicht verfügbar ({e})")),
                    };
                    let _ = reply.send(text);
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "PDF-Thread nicht startbar");
        }
        tx
    })
}

fn pdf_text(engine: &pdf::PdfEngine, path: &Path) -> Result<String, String> {
    let doc = engine.open(path).map_err(|e| e.to_string())?;
    let mut pages = Vec::new();
    for i in 0..doc.page_count().min(MAX_PDF_PAGES) {
        let (page, _) = doc.text_layer(i).map_err(|e| e.to_string())?;
        let lines = doc_ir::group_lines(page.tokens);
        let text: Vec<String> = lines.iter().map(doc_ir::Line::text).collect();
        pages.push(text.join("\n"));
    }
    Ok(pages.join("\n\n"))
}

/// Obergrenzen für Tabellen aus fremden Dateien: Zellen mit Inhalt und Zeichen insgesamt.
const MAX_CELLS: usize = 20_000;
const MAX_SHEET_CHARS: usize = 200_000;
/// Mehr leere Spalten zwischen zwei Zellen werden nicht als Trenner ausgegeben.
const MAX_GAP: u32 = 20;

fn cell_text(v: &DataRef<'_>) -> String {
    match v {
        DataRef::Int(i) => i.to_string(),
        DataRef::Float(f) => f.to_string(),
        DataRef::String(s) | DataRef::DateTimeIso(s) | DataRef::DurationIso(s) => s.clone(),
        DataRef::SharedString(s) => (*s).to_string(),
        DataRef::Bool(b) => b.to_string(),
        // Sonst stünde die Excel-Seriennummer im Text (z. B. 46477 statt 2027-03-31).
        DataRef::DateTime(d) if d.is_datetime() => {
            let (y, mo, day, h, mi, ..) = d.to_ymd_hms_milli();
            match (d.as_f64() < 1.0, h == 0 && mi == 0) {
                (true, _) => format!("{h:02}:{mi:02}"),
                (false, true) => format!("{y:04}-{mo:02}-{day:02}"),
                (false, false) => format!("{y:04}-{mo:02}-{day:02} {h:02}:{mi:02}"),
            }
        }
        DataRef::DateTime(d) => d.as_f64().to_string(),
        DataRef::Error(e) => e.to_string(),
        DataRef::Empty => String::new(),
    }
}

/// Größte entpackte Größe eines Teils der Datei. Die zip-Crate bricht beim Lesen über der
/// angegebenen Größe ab, die Angabe begrenzt also den Speicher: calamine liest Teile wie
/// sharedStrings.xml und styles.xml beim Öffnen ganz ein und jede Zelle samt Wert am Stück.
const MAX_PART_BYTES: u64 = 20_000_000;
/// Tabellenblätter werden gestreamt; größere Blätter enthält kein Lieferantenangebot.
const MAX_SHEET_BYTES: u64 = 100_000_000;
/// calamine reserviert beim Öffnen Platz nach `uniqueCount` aus sharedStrings.xml.
const MAX_SHARED_STRINGS: u64 = 1_000_000;
/// Auch leere Zellen kosten Zeit: so viele werden je Datei höchstens durchgesehen.
const MAX_SCANNED_CELLS: usize = 2_000_000;
/// Mehr Zeichen einer einzelnen Zelle gehen nicht in den Text.
const MAX_CELL_CHARS: usize = 2_000;

/// Größte `uniqueCount`-Angabe irgendwo im Text. Bewusst grob (auch in Kommentaren und mit
/// Leerzeichen um `=`), damit keine Schreibweise durchrutscht, die calamine noch annimmt.
fn max_unique_count(xml: &[u8]) -> u64 {
    const KEY: &[u8] = b"uniqueCount";
    let mut max = 0;
    let mut i = 0;
    while let Some(p) = xml[i..].windows(KEY.len()).position(|w| w == KEY) {
        let mut j = i + p + KEY.len();
        while xml
            .get(j)
            .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'=' | b'"' | b'\'' | b'+'))
        {
            j += 1;
        }
        let digits = xml[j..].iter().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 {
            let n = std::str::from_utf8(&xml[j..j + digits])
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(u64::MAX);
            max = max.max(n);
        }
        i = j;
    }
    max
}

/// Vorprüfung vor `open_workbook`: Eine präparierte Datei (riesiges `uniqueCount`, Zip-Bombe in
/// einem Teil, eine Zelle mit Gigabytes Text) bräche sonst den ganzen Prozess per
/// Speicherfehler ab.
fn check_xlsx_parts(path: &Path) -> Result<(), String> {
    use std::io::Read;
    let too_big = || "Tabelle zu groß oder beschädigt".to_string();
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
    let mut sst = Vec::new();
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(|e| e.to_string())?;
        let name = f
            .name()
            .map_err(|e| e.to_string())?
            .replace('\\', "/")
            .to_ascii_lowercase();
        let limit = if name.contains("/worksheets/sheet") {
            MAX_SHEET_BYTES
        } else {
            MAX_PART_BYTES
        };
        if f.size() > limit {
            return Err(too_big());
        }
        // Alle Kandidaten: Welchen calamine liest, hängt von _rels/.rels ab.
        if name.ends_with("sharedstrings.xml") {
            sst.push(i);
        }
    }
    for i in sst {
        let mut xml = Vec::new();
        zip.by_index(i)
            .map_err(|e| e.to_string())?
            .read_to_end(&mut xml)
            .map_err(|_| too_big())?;
        if max_unique_count(&xml) > MAX_SHARED_STRINGS {
            return Err(too_big());
        }
    }
    Ok(())
}

/// Text einer xlsx/xlsm-Datei, je Tabellenzeile eine Zeile, Zellen mit „ | “ getrennt.
/// Liest nur Zellen mit Inhalt: ein ganzer Bereich (`Range`) wird mit zwei weit auseinander
/// liegenden Zellen (A1 und XFD1048576) Hunderte GB groß und bricht den Prozess ab.
fn sheet_text(path: &Path) -> Result<String, String> {
    check_xlsx_parts(path)?;
    let mut wb: Xlsx<_> = calamine::open_workbook(path).map_err(|e: XlsxError| e.to_string())?;
    let mut out = String::new();
    let mut cells = 0;
    let mut scanned = 0;
    'sheets: for name in wb.sheet_names() {
        // Diagramm- und Makroblätter haben keine Zellen.
        let Ok(mut reader) = wb.worksheet_cells_reader(&name) else {
            continue;
        };
        let first_col = reader.dimensions().start.1;
        out.push_str(&format!("[Blatt {name}]\n"));
        // (Zeile, Spalte) der zuletzt ausgegebenen Zelle
        let mut last: Option<(u32, u32)> = None;
        while let Ok(Some(cell)) = reader.next_cell() {
            scanned += 1;
            if scanned > MAX_SCANNED_CELLS {
                out.push_str("\n[… gekürzt]\n");
                break 'sheets;
            }
            let text = cell_text(cell.get_value());
            let text = text.trim();
            let text = match text.char_indices().nth(MAX_CELL_CHARS) {
                Some((end, _)) => &text[..end],
                None => text,
            };
            if text.is_empty() {
                continue;
            }
            if cells >= MAX_CELLS || out.len() >= MAX_SHEET_CHARS {
                out.push_str("\n[… gekürzt]\n");
                break 'sheets;
            }
            cells += 1;
            let (row, col) = cell.get_position();
            let gap = match last {
                Some((r, c)) if r == row => col.saturating_sub(c).max(1),
                Some(_) => {
                    out.push('\n');
                    col.saturating_sub(first_col)
                }
                None => col.saturating_sub(first_col),
            };
            out.push_str(&" | ".repeat(gap.min(MAX_GAP) as usize));
            out.push_str(text);
            last = Some((row, col));
        }
        if last.is_some() {
            out.push('\n');
        }
    }
    Ok(out)
}

fn ext(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Liefert [`file_text`] zu Dateien mit diesem Namen Text oder einen Grund, warum nicht?
pub fn readable(name: &str) -> bool {
    matches!(
        ext(name).as_str(),
        "pdf" | "xlsx" | "xlsm" | "xls" | "ods" | "txt" | "csv"
    )
}

/// Text einer gespeicherten Datei; `Err`: Grund für den Nutzer.
pub async fn file_text(path: PathBuf, name: &str) -> Result<String, String> {
    match ext(name).as_str() {
        "pdf" => {
            let (tx, rx) = oneshot::channel();
            pdf_worker()
                .send((path, tx))
                .map_err(|_| "PDF-Auslesen nicht verfügbar".to_string())?;
            // Hängt PDFium an einer Datei, wird die Antwort mit Vermerk gespeichert statt
            // den Abruf aufzuhalten.
            let text = tokio::time::timeout(PDF_TIMEOUT, rx)
                .await
                .map_err(|_| "PDF-Auslesen dauerte zu lange".to_string())?
                .map_err(|_| "PDF-Auslesen abgebrochen".to_string())??;
            if text.trim().is_empty() {
                return Err("PDF ohne Textebene (Scan): Preise bitte von Hand erfassen".into());
            }
            Ok(text)
        }
        "xlsx" | "xlsm" => tokio::task::spawn_blocking(move || sheet_text(&path))
            .await
            .map_err(|_| "Excel-Auslesen abgebrochen".to_string())?,
        "xls" | "ods" => Err(
            "altes Excel- bzw. ODS-Format wird nicht gelesen: bitte als xlsx \
                              oder PDF schicken lassen oder Preise von Hand erfassen"
                .into(),
        ),
        "txt" | "csv" => tokio::fs::read(&path)
            .await
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .map_err(|e| e.to_string()),
        _ => Err("Dateityp wird nicht ausgelesen".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_own_inquiry_sheet_back() {
        let s = export::InquirySheet {
            nr: "ANF-2026-0007".into(),
            supplier: "Baustoff AG".into(),
            items: vec![export::InquiryLine {
                bezeichnung: "Splitt 2/5".into(),
                einheit: "t".into(),
                menge: 12.into(),
            }],
            ..export::InquirySheet::default()
        };
        let dir = std::env::temp_dir().join(format!("gala-doc-text-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("anfrage.xlsx");
        std::fs::write(&path, export::inquiry_to_xlsx(&s).unwrap()).unwrap();
        let text = file_text(path, "Anfrage.XLSX").await.unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(text.contains("Preisanfrage ANF-2026-0007"), "{text}");
        assert!(text.contains("1 | Splitt 2/5 | 12 | t"), "{text}");
        assert!(readable("x.PDF") && !readable("bild.jpg"));
    }

    #[tokio::test]
    async fn sheet_reads_only_used_cells_with_dates_and_cap() {
        use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};
        let mut wb = Workbook::new();
        let sh = wb.add_worksheet();
        sh.write_string(0, 0, "Pos").unwrap();
        sh.write_string(0, 1, "Bezeichnung").unwrap();
        sh.write_string(0, 3, "Gültig bis").unwrap();
        sh.write_number(1, 0, 1).unwrap();
        sh.write_string(1, 1, "Splitt 2/5").unwrap();
        let date = Format::new().set_num_format("dd.mm.yyyy");
        let d = ExcelDateTime::from_ymd(2027, 3, 31).unwrap();
        sh.write_datetime_with_format(1, 3, d, &date).unwrap();
        // Letzte Zelle des Blatts: als ganzer Bereich wären das 17 Mrd. Zellen.
        sh.write_string(1_048_575, 16_383, "Ende").unwrap();
        let big = wb.add_worksheet();
        for r in 0..20_100u32 {
            big.write_number(r, 0, r).unwrap();
        }
        let dir = std::env::temp_dir().join(format!("gala-doc-text-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("antwort.xlsx");
        wb.save(&path).unwrap();
        let text = file_text(path.clone(), "antwort.xlsx").await.unwrap();
        let old = file_text(path, "alt.xls").await.unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            text.contains("Pos | Bezeichnung |  | Gültig bis\n"),
            "{text:.300}"
        );
        assert!(
            text.contains("1 | Splitt 2/5 |  | 2027-03-31\n"),
            "{text:.300}"
        );
        assert!(text.contains(&format!("\n{}Ende\n", " | ".repeat(20))));
        // 7 Zellen im ersten Blatt, dann bis zur Grenze von 20 000.
        assert!(text.contains("\n19992\n") && !text.contains("\n19993\n"));
        assert!(text.ends_with("[… gekürzt]\n"));
        assert!(old.contains("xlsx"), "{old}");
    }

    #[tokio::test]
    async fn crafted_shared_strings_are_refused_before_calamine() {
        use std::io::Write;
        // calamine würde für 1e16 Einträge 240 PB reservieren und den Prozess abbrechen.
        let bomb = r#"<sst uniqueCount = '10000000000000000'><si><t>x</t></si></sst>"#;
        let padded = format!(
            "<?xml version=\"1.0\"?><!-- uniqueCount=\"1\" -->{}{bomb}",
            " ".repeat(5000)
        );
        let variants: [&[(&str, &str)]; 3] = [
            &[("xl/sharedStrings.xml", bomb)],
            &[("xl/sharedStrings.xml", &padded)],
            // Nur der erste Eintrag ist der echte; ein harmloser zweiter darf ihn nicht verdecken.
            &[
                ("xl/sharedStrings.xml", bomb),
                ("docProps/sharedStrings.xml", r#"<sst uniqueCount="1"/>"#),
            ],
        ];
        let dir = std::env::temp_dir().join(format!("gala-doc-text-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for (n, entries) in variants.iter().enumerate() {
            let path = dir.join(format!("bombe{n}.xlsx"));
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for (name, xml) in entries.iter() {
                zip.start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(xml.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
            let err = file_text(path, "bombe.xlsx").await.unwrap_err();
            assert!(err.contains("zu groß"), "{n}: {err}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(max_unique_count(br#"<sst count="9" uniqueCount="7">"#), 7);
        assert_eq!(
            max_unique_count(b"<sst uniqueCount=\"99999999999999999999999\">"),
            u64::MAX
        );
        assert_eq!(max_unique_count(b"<sst>"), 0);
    }
}
