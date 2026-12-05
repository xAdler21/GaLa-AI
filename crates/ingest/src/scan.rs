//! Netzlaufwerk durchlaufen: Dateien erkennen, Temp-/versteckte Dateien überspringen,
//! SHA-256 streamend berechnen und gegen die `document`-Zeilen abgleichen.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::IngestError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DocKind {
    Pdf,
    Xlsx,
    Gaeb,
    Text,
    /// Gescanntes Bild (TIFF), alle Seiten per OCR.
    Tiff,
}

impl DocKind {
    /// Wert in `document.kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            DocKind::Pdf => "pdf",
            DocKind::Xlsx => "xlsx",
            DocKind::Gaeb => "gaeb",
            DocKind::Text => "text",
            DocKind::Tiff => "tiff",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pdf" => DocKind::Pdf,
            "xlsx" => DocKind::Xlsx,
            "gaeb" => DocKind::Gaeb,
            "text" => DocKind::Text,
            "tiff" => DocKind::Tiff,
            _ => return None,
        })
    }
}

/// Dokumentart anhand der Dateiendung.
pub fn detect_kind(path: &Path) -> Option<DocKind> {
    let ext = path.extension()?.to_str()?.to_lowercase();
    Some(match ext.as_str() {
        "pdf" => DocKind::Pdf,
        "xlsx" | "xls" | "xlsm" => DocKind::Xlsx,
        "x81" | "x82" | "x83" | "x84" | "x85" | "x86" | "d81" | "d82" | "d83" | "d84" | "d85"
        | "d86" => DocKind::Gaeb,
        "txt" | "md" => DocKind::Text,
        "tif" | "tiff" => DocKind::Tiff,
        _ => return None,
    })
}

/// Dateien, die nie indiziert werden: versteckt, Office-Sperrdateien, Thumbnails, Temp.
pub fn is_ignored_file(name: &str) -> bool {
    let lower = name.to_lowercase();
    name.starts_with('.')
        || name.starts_with("~$")
        || name.ends_with('~')
        || lower == "thumbs.db"
        || lower == "desktop.ini"
        || lower.ends_with(".tmp")
}

/// Verzeichnisse, in die nicht abgestiegen wird (versteckt, Papierkörbe, NAS-Metadaten).
pub fn is_ignored_dir(name: &str) -> bool {
    let lower = name.to_lowercase();
    name.starts_with('.')
        || lower == "$recycle.bin"
        || lower == "#recycle"
        || lower == "@eadir"
        || lower == "system volume information"
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFile {
    /// Relativ zur Wurzel, immer mit `/`.
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub size: u64,
    pub mtime: DateTime<Utc>,
    pub kind: DocKind,
}

/// Ergebnis eines Scans.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Scan {
    pub files: Vec<ScannedFile>,
    /// Relative Pfade (Verzeichnisse oder Dateien), die nicht lesbar waren, z. B. bei einem
    /// Aussetzer des Netzlaufwerks. Was darunter liegt, ist unbekannt und gilt nicht als
    /// gelöscht. `""` steht für die ganze Wurzel.
    pub unreadable: Vec<String>,
}

impl Scan {
    /// `true`, wenn `rel_path` in einem nicht lesbaren Teil des Baums liegt.
    pub fn is_uncertain(&self, rel_path: &str) -> bool {
        self.unreadable.iter().any(|u| {
            u.is_empty()
                || rel_path
                    .strip_prefix(u.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }
}

/// Pfad relativ zur Wurzel, immer mit `/`.
fn rel_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    Some(
        rel.components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
    )
}

/// Durchläuft `root` rekursiv (ohne Symlinks zu folgen). Einzelne unlesbare Einträge werden
/// protokolliert und in [`Scan::unreadable`] vermerkt; ist die Wurzel selbst nicht lesbar, ist
/// das ein Fehler.
pub fn scan_dir(root: &Path) -> Result<Scan, IngestError> {
    std::fs::read_dir(root).map_err(|source| IngestError::Io {
        path: root.to_path_buf(),
        source,
    })?;

    let walker = WalkDir::new(root)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || !is_ignored_dir(&e.file_name().to_string_lossy())
        });

    let mut scan = Scan::default();
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                tracing::warn!(%err, "Eintrag beim Scannen nicht lesbar, darunter wird nichts gelöscht");
                // Ohne Pfad (sollte nicht vorkommen) ist der ganze Baum unsicher.
                let rel = err
                    .path()
                    .and_then(|p| rel_path(root, p))
                    .unwrap_or_default();
                scan.unreadable.push(rel);
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if is_ignored_file(&name) {
            continue;
        }
        let Some(kind) = detect_kind(entry.path()) else {
            continue;
        };
        let Some(rel_path) = rel_path(root, entry.path()) else {
            continue;
        };
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(err) => {
                tracing::warn!(%err, path = %entry.path().display(), "Metadaten nicht lesbar");
                scan.unreadable.push(rel_path);
                continue;
            }
        };
        scan.files.push(ScannedFile {
            rel_path,
            abs_path: entry.path().to_path_buf(),
            size: meta.len(),
            mtime: DateTime::<Utc>::from(meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)),
            kind,
        });
    }
    Ok(scan)
}

/// SHA-256 einer Datei, gestreamt (Hex, klein).
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Stand einer Datei laut `document`-Tabelle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownDoc {
    pub rel_path: String,
    pub size: i64,
    pub mtime: DateTime<Utc>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Diff {
    /// Nicht in der Datenbank.
    pub new: Vec<ScannedFile>,
    /// Größe oder Änderungszeit weichen ab (Inhalt per Hash prüfen).
    pub changed: Vec<ScannedFile>,
    /// In der Datenbank, aber nicht mehr auf dem Laufwerk (ohne unlesbare Teilbäume).
    pub deleted: Vec<String>,
}

/// Vergleicht Scan und Datenbank. Die Änderungszeit wird auf Mikrosekunden verglichen
/// (Genauigkeit von `timestamptz`). Dokumente in unlesbaren Teilbäumen gelten nie als gelöscht.
pub fn diff(mut scan: Scan, known: &[KnownDoc]) -> Diff {
    let known_by_path: HashMap<&str, &KnownDoc> =
        known.iter().map(|k| (k.rel_path.as_str(), k)).collect();
    let seen: HashSet<String> = scan.files.iter().map(|f| f.rel_path.clone()).collect();

    let mut out = Diff::default();
    for file in std::mem::take(&mut scan.files) {
        match known_by_path.get(file.rel_path.as_str()) {
            None => out.new.push(file),
            Some(k) => {
                if k.size != file.size as i64
                    || k.mtime.timestamp_micros() != file.mtime.timestamp_micros()
                {
                    out.changed.push(file);
                }
            }
        }
    }
    out.deleted = known
        .iter()
        .filter(|k| !seen.contains(&k.rel_path) && !scan.is_uncertain(&k.rel_path))
        .map(|k| k.rel_path.clone())
        .collect();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn kinds_by_extension() {
        let k = |p: &str| detect_kind(Path::new(p));
        assert_eq!(k("a/B.PDF"), Some(DocKind::Pdf));
        assert_eq!(k("a.xlsx"), Some(DocKind::Xlsx));
        assert_eq!(k("a.XLS"), Some(DocKind::Xlsx));
        assert_eq!(k("lv.x83"), Some(DocKind::Gaeb));
        assert_eq!(k("lv.X84"), Some(DocKind::Gaeb));
        assert_eq!(k("lv.d83"), Some(DocKind::Gaeb));
        assert_eq!(k("n.txt"), Some(DocKind::Text));
        assert_eq!(k("n.md"), Some(DocKind::Text));
        assert_eq!(k("scan.TIF"), Some(DocKind::Tiff));
        assert_eq!(k("scan.tiff"), Some(DocKind::Tiff));
        assert_eq!(k("bild.jpg"), None);
        assert_eq!(k("ohne_endung"), None);
        for kind in [
            DocKind::Pdf,
            DocKind::Xlsx,
            DocKind::Gaeb,
            DocKind::Text,
            DocKind::Tiff,
        ] {
            assert_eq!(DocKind::parse(kind.as_str()), Some(kind));
        }
    }

    #[test]
    fn ignore_filters() {
        for n in [
            "~$Angebot.xlsx",
            ".hidden.pdf",
            "Thumbs.db",
            "thumbs.db",
            "desktop.ini",
            "x.tmp",
            "backup.txt~",
        ] {
            assert!(is_ignored_file(n), "{n}");
        }
        for n in ["Angebot.pdf", "Kita~1.pdf", "tmp.pdf"] {
            assert!(!is_ignored_file(n), "{n}");
        }
        for n in [
            ".git",
            "$RECYCLE.BIN",
            "#recycle",
            "@eaDir",
            "System Volume Information",
        ] {
            assert!(is_ignored_dir(n), "{n}");
        }
        assert!(!is_ignored_dir("2019"));
    }

    #[test]
    fn scans_tree_and_filters() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("Angebote/2019")).unwrap();
        fs::create_dir_all(root.join("@eaDir/x")).unwrap();
        fs::create_dir_all(root.join(".versteckt")).unwrap();
        fs::write(root.join("Angebote/2019/Kita.pdf"), b"%PDF").unwrap();
        fs::write(root.join("Angebote/2019/~$Kita.xlsx"), b"x").unwrap();
        fs::write(root.join("Angebote/Preise.xlsx"), b"x").unwrap();
        fs::write(root.join("Angebote/Thumbs.db"), b"x").unwrap();
        fs::write(root.join("Angebote/foto.jpg"), b"x").unwrap();
        fs::write(root.join("@eaDir/x/a.pdf"), b"x").unwrap();
        fs::write(root.join(".versteckt/b.pdf"), b"x").unwrap();
        fs::write(root.join("notiz.TXT"), b"hallo").unwrap();

        let scan = scan_dir(root).unwrap();
        assert!(scan.unreadable.is_empty());
        let files = scan.files;
        let paths: Vec<&str> = files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "Angebote/2019/Kita.pdf",
                "Angebote/Preise.xlsx",
                "notiz.TXT"
            ]
        );
        assert_eq!(files[2].size, 5);
        assert_eq!(files[2].kind, DocKind::Text);
    }

    #[test]
    fn missing_root_is_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(scan_dir(&dir.path().join("gibtsnicht")).is_err());
    }

    #[test]
    fn sha256_streams_known_value() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.txt");
        fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // größer als der Puffer
        fs::write(&p, vec![b'a'; (1 << 20) + 17]).unwrap();
        assert_eq!(sha256_file(&p).unwrap().len(), 64);
    }

    fn sf(path: &str, size: u64, secs: i64) -> ScannedFile {
        ScannedFile {
            rel_path: path.into(),
            abs_path: PathBuf::from(path),
            size,
            mtime: DateTime::from_timestamp(secs, 0).unwrap(),
            kind: DocKind::Pdf,
        }
    }

    fn kd(path: &str, size: i64, secs: i64) -> KnownDoc {
        KnownDoc {
            rel_path: path.into(),
            size,
            mtime: DateTime::from_timestamp(secs, 0).unwrap(),
        }
    }

    #[test]
    fn diff_detects_new_changed_deleted() {
        let scanned = vec![
            sf("a.pdf", 10, 100),
            sf("b.pdf", 20, 200),
            sf("c.pdf", 31, 300),
            sf("d.pdf", 40, 401),
        ];
        let known = vec![
            kd("a.pdf", 10, 100),
            kd("c.pdf", 30, 300),
            kd("d.pdf", 40, 400),
            kd("gone.pdf", 1, 1),
        ];
        let d = diff(
            Scan {
                files: scanned,
                unreadable: vec![],
            },
            &known,
        );
        assert_eq!(
            d.new
                .iter()
                .map(|f| f.rel_path.as_str())
                .collect::<Vec<_>>(),
            ["b.pdf"]
        );
        assert_eq!(
            d.changed
                .iter()
                .map(|f| f.rel_path.as_str())
                .collect::<Vec<_>>(),
            ["c.pdf", "d.pdf"]
        );
        assert_eq!(d.deleted, ["gone.pdf"]);
    }

    #[test]
    fn diff_empty() {
        assert_eq!(diff(Scan::default(), &[]), Diff::default());
    }

    /// NAS-Aussetzer: ein Unterverzeichnis war nicht lesbar. Was darin liegt, darf nicht als
    /// gelöscht gelten (sonst verschwinden Chunks, OCR und Preise des ganzen Teilbaums).
    #[test]
    fn diff_keeps_documents_in_unreadable_subtrees() {
        let known = vec![
            kd("a/x.pdf", 1, 1),
            kd("b/y.pdf", 1, 1),
            kd("b/c/z.pdf", 1, 1),
            kd("bb/q.pdf", 1, 1),
            kd("datei.pdf", 1, 1),
            kd("weg.pdf", 1, 1),
        ];
        let scan = Scan {
            files: vec![sf("a/x.pdf", 1, 1)],
            unreadable: vec!["b".into(), "datei.pdf".into()],
        };
        assert_eq!(diff(scan, &known).deleted, ["bb/q.pdf", "weg.pdf"]);
        // Fehler ohne Pfad: der ganze Baum ist unsicher.
        let scan = Scan {
            files: vec![sf("a/x.pdf", 1, 1)],
            unreadable: vec![String::new()],
        };
        assert!(diff(scan, &known).deleted.is_empty());
    }

    /// Echter Lesefehler beim Durchlaufen (nur Unix: Verzeichnis ohne Rechte; als root nicht
    /// prüfbar, dann übersprungen).
    #[cfg(unix)]
    #[test]
    fn walk_error_marks_subtree_unreadable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("ok")).unwrap();
        fs::create_dir_all(root.join("zu/tief")).unwrap();
        fs::write(root.join("ok/a.pdf"), b"x").unwrap();
        fs::write(root.join("zu/tief/b.pdf"), b"x").unwrap();
        let locked = root.join("zu");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable_anyway = fs::read_dir(&locked).is_ok();
        let scan = scan_dir(root);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if readable_anyway {
            return;
        }
        let scan = scan.unwrap();
        assert_eq!(scan.unreadable, ["zu"]);
        let known = vec![kd("ok/a.pdf", 1, 1), kd("zu/tief/b.pdf", 1, 1)];
        assert!(diff(scan, &known).deleted.is_empty());
    }
}
