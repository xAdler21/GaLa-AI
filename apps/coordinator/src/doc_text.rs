//! Text aus Anhängen von Lieferanten-Antworten: PDF (Textebene über PDFium), Excel/ODS und
//! Textdateien. Gescannte PDFs ohne Textebene liefern keinen Text (keine OCR im Coordinator).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc;

use calamine::Reader;
use tokio::sync::oneshot;

/// Mehr Seiten stehen in einem Lieferantenangebot praktisch nie.
const MAX_PDF_PAGES: u32 = 30;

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

fn sheet_text(path: &Path) -> Result<String, String> {
    let mut wb = calamine::open_workbook_auto(path).map_err(|e| e.to_string())?;
    let mut out = String::new();
    for (name, range) in wb.worksheets() {
        out.push_str(&format!("[Blatt {name}]\n"));
        for row in range.rows() {
            let cells: Vec<String> = row.iter().map(ToString::to_string).collect();
            if cells.iter().any(|c| !c.trim().is_empty()) {
                out.push_str(cells.join(" | ").trim_end_matches([' ', '|']));
                out.push('\n');
            }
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

/// Kann [`file_text`] aus Dateien mit diesem Namen Text gewinnen?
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
            let text = rx
                .await
                .map_err(|_| "PDF-Auslesen abgebrochen".to_string())??;
            if text.trim().is_empty() {
                return Err("PDF ohne Textebene (Scan): Preise bitte von Hand erfassen".into());
            }
            Ok(text)
        }
        "xlsx" | "xlsm" | "xls" | "ods" => tokio::task::spawn_blocking(move || sheet_text(&path))
            .await
            .map_err(|_| "Excel-Auslesen abgebrochen".to_string())?,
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
}
