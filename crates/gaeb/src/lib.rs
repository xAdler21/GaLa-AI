//! GAEB DA XML 3.x und GAEB 90: Leistungsverzeichnisse lesen (X81–X86, D81–D86) und die
//! Angebotsabgabe X84 bzw. D84 schreiben.
//!
//! Der Reader ist bewusst tolerant (Namespaces und Versionen 3.1–3.3 werden ignoriert, unbekannte
//! Elemente übersprungen), weil echte Dateien aus AVA-Programmen selten schemakonform sind.
//! Der X84-Writer verändert die Original-X83 nur minimal: Er setzt Einheits- und Gesamtpreise
//! ein und stellt Phase und Namespace um. IDs, Texte und Struktur bleiben unangetastet, damit
//! Vergabeplattformen das Angebot der Ausschreibung zuordnen können.

mod d84;
mod d90;
mod decode;
mod phase;
mod read;
mod text;
mod x84;

pub use d84::{D84Export, write_d84};
pub use decode::decode;
pub use phase::Phase;
pub use read::GaebImport;
pub use x84::{X84Export, write_x84};

#[derive(Debug, thiserror::Error)]
pub enum GaebError {
    #[error("Datei ist kein gültiges XML")]
    Parse(#[from] roxmltree::Error),
    #[error("keine GAEB-DA-XML-Datei (Wurzelelement {0:?})")]
    NotGaeb(String),
    #[error("Pflichtelement fehlt: {0}")]
    Missing(&'static str),
    #[error("Zeichenkodierung {0:?} wird nicht unterstützt")]
    Encoding(String),
    #[error("Angebotsabgabe konnte nicht geschrieben werden: {0}")]
    Write(String),
}

/// Eintrag in `missing_prices` für eine Position ohne gültige OZ (Rohtext der OZ).
pub(crate) fn unnumbered(raw: &str) -> String {
    match raw.trim() {
        "" => "ohne OZ".to_string(),
        raw => raw.to_string(),
    }
}

/// Vermerk des exportierenden Programms statt eines LV- oder Projektnamens (DATAflor schreibt
/// z. B. „GAEB version used: 320“, „DATAflor GAEB-Import“, Benutzer und Dateipfad).
pub(crate) fn is_software_stamp(name: &str) -> bool {
    let n = name.trim().to_lowercase();
    n.is_empty()
        || n.starts_with("gaeb")
        || n.contains("dataflor")
        || n.contains("gaeb-version")
        || n.starts_with("benutzer:")
        || n.starts_with(':')
        || n.contains(":\\")
}

/// Liest eine GAEB-Datei aus Rohbytes (Kodierung laut BOM bzw. XML-Deklaration).
///
/// Erkennt GAEB 90 (D81–D86, Festformat) am Inhalt und liest es ebenfalls; die Dateiendung
/// spielt keine Rolle.
pub fn import(bytes: &[u8]) -> Result<GaebImport, GaebError> {
    if d90::looks_like_d90(bytes) {
        return d90::read_d90(bytes);
    }
    read::read(&decode(bytes)?).map(|(import, _)| import)
}

/// Liest GAEB DA XML aus einem bereits dekodierten String.
pub fn read_xml(xml: &str) -> Result<GaebImport, GaebError> {
    read::read(xml).map(|(import, _)| import)
}
