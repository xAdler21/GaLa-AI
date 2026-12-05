//! Rolle `vision` (OCR-VM): OCR von Seiten ohne Textebene und Embeddings (BGE-M3).

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use anyhow::{Context, anyhow};
use doc_ir::Page;
use ingest::extract::ocr_page_to_text;
use ingest::{Chunk, ChunkConfig, DocKind, Task, TaskKind, chunk_text, store};
use ocr::{Device, OcrEngine, PaddleOcr, PageImage, Preset};
use pdf::PdfEngine;
use retrieval::{Embedder, FastEmbedder, PgVectorStore};
use sqlx::PgPool;

use crate::actor::Actor;
use crate::embed::embed_document;
use crate::queue::{Handler, error_chain};

/// Auflösung, mit der Seiten für die OCR gerendert werden.
const OCR_DPI: u32 = 300;

/// `cpu`, `cuda` oder `cuda:N`.
pub fn parse_device(s: &str) -> Result<Device, String> {
    match s {
        "cpu" => Ok(Device::Cpu),
        "cuda" => Ok(Device::Cuda { device_id: 0 }),
        _ => s
            .strip_prefix("cuda:")
            .and_then(|n| n.parse().ok())
            .map(|device_id| Device::Cuda { device_id })
            .ok_or_else(|| "erwartet cpu, cuda oder cuda:N".to_string()),
    }
}

pub fn parse_preset(s: &str) -> Result<Preset, String> {
    Preset::from_str(s).map_err(|e| e.to_string())
}

pub struct VisionOptions {
    pub device: Device,
    pub preset: Preset,
    pub ocr_model_dir: Option<PathBuf>,
    pub embed_cache_dir: Option<PathBuf>,
    /// Name dieses Workers (`index_task.worker`): OCR-Ergebnisse werden nur gespeichert,
    /// solange die Aufgabe ihm gehört.
    pub worker: String,
}

pub struct VisionHandler {
    pool: PgPool,
    worker: String,
    archive_root: PathBuf,
    pdf: Arc<Actor<PdfEngine>>,
    ocr: Actor<PaddleOcr>,
    embedder: Arc<dyn Embedder>,
    store: PgVectorStore,
    chunking: ChunkConfig,
}

impl VisionHandler {
    /// Lädt OCR-Modelle und Embedding-Modell (blockierend, dauert beim ersten Start länger).
    pub async fn new(
        pool: PgPool,
        archive_root: PathBuf,
        pdf: Arc<Actor<PdfEngine>>,
        opts: VisionOptions,
    ) -> anyhow::Result<Self> {
        tracing::info!(preset = opts.preset.name(), geraet = ?opts.device, "OCR-Modelle werden geladen");
        let VisionOptions {
            device,
            preset,
            ocr_model_dir,
            embed_cache_dir,
            worker,
        } = opts;
        let ocr = Actor::spawn("ocr", move || {
            PaddleOcr::new(preset, device, ocr_model_dir).map_err(|e| anyhow!(e.to_string()))
        })
        .context("OCR-Engine nicht ladbar")?;

        tracing::info!("Embedding-Modell (BGE-M3) wird geladen");
        let embedder = tokio::task::spawn_blocking(move || FastEmbedder::new(embed_cache_dir))
            .await
            .context("Lade-Thread abgestürzt")?
            .map_err(|e| anyhow!(e.to_string()))
            .context("Embedding-Modell nicht ladbar")?;
        Ok(Self {
            store: PgVectorStore::new(pool.clone()),
            pool,
            worker,
            archive_root,
            pdf,
            ocr,
            embedder: Arc::new(embedder),
            chunking: ChunkConfig::default(),
        })
    }

    async fn ocr_page(&self, task: &Task) -> anyhow::Result<()> {
        let page = task.page.context("ocr_page ohne Seitennummer")?;
        let id = task.document_id;
        let Some(info) = store::document_info(&self.pool, id).await? else {
            return Ok(());
        };
        let path = self.archive_root.join(&info.rel_path);
        let index = page.saturating_sub(1);

        let (image, dpi) = match info.kind {
            DocKind::Pdf => {
                self.pdf
                    .call(move |engine| {
                        let doc = engine.open(&path).map_err(|e| error_chain(&e))?;
                        // Große Pläne mit weniger dpi (Speicher); die OCR muss die echte kennen.
                        let (w, h) = doc.page_size_pt(index).map_err(|e| error_chain(&e))?;
                        let dpi = pdf::capped_dpi(w, h, OCR_DPI);
                        let image = doc.render(index, dpi).map_err(|e| error_chain(&e))?;
                        Ok((image, dpi))
                    })
                    .await?
            }
            // Scans haben ihre eigene Auflösung; OCR_DPI rechnet nur Koordinaten um.
            DocKind::Tiff => tokio::task::spawn_blocking(move || {
                ingest::tiff::tiff_page(&path, index)
                    .map(|image| (image, OCR_DPI))
                    .map_err(|e| error_chain(&e))
            })
            .await
            .context("TIFF-Thread abgestürzt")?,
            kind => {
                return Err(anyhow!(
                    "OCR nur für PDF und TIFF möglich, nicht für {}",
                    kind.as_str()
                ));
            }
        }
        .map_err(|m| anyhow!("Seite {page} nicht lesbar: {m}"))?;

        let pages: Vec<Page> = self
            .ocr
            .call(move |engine| {
                engine
                    .recognize(vec![PageImage {
                        page: index,
                        dpi,
                        image,
                    }])
                    .map_err(|e| e.to_string())
            })
            .await?
            .map_err(|m| anyhow!(m))?;

        let text = pages.first().map(ocr_page_to_text).unwrap_or_default();
        let chunks: Vec<Chunk> = chunk_text(&text, &self.chunking)
            .into_iter()
            .map(|text| Chunk {
                page: Some(page),
                text,
            })
            .collect();
        // Idempotent bei Wiederholung: Chunks dieser Seite werden ersetzt. Veraltete Ergebnisse
        // (Aufgabe inzwischen neu vergeben oder Dokument geändert) überschreiben nichts.
        if !store::replace_page_chunks(&self.pool, task, &self.worker, page, &chunks).await? {
            tracing::warn!(dokument = %info.rel_path, seite = page,
                "Aufgabe gehört nicht mehr diesem Worker, OCR-Ergebnis verworfen");
            return Ok(());
        }
        let n = chunks.len();
        if n > 0 {
            store::enqueue_embed_once(&self.pool, id).await?;
        }
        tracing::info!(dokument = %info.rel_path, seite = page, chunks = n, "OCR abgeschlossen");
        Ok(())
    }
}

impl Handler for VisionHandler {
    fn kinds(&self) -> &'static [TaskKind] {
        &[TaskKind::OcrPage, TaskKind::Embed]
    }

    async fn handle(&self, task: &Task) -> anyhow::Result<()> {
        match task.kind {
            TaskKind::OcrPage => self.ocr_page(task).await,
            TaskKind::Embed => {
                let n = embed_document(&self.store, &self.embedder, task.document_id).await?;
                tracing::info!(dokument = %task.document_id, chunks = n, "Embeddings gespeichert");
                Ok(())
            }
            TaskKind::Extract => Err(anyhow!("extract gehört nicht zur Rolle vision")),
        }
    }
}
