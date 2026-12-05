//! Gemeinsame Schleife aller Rollen: Aufgabe holen, bearbeiten, Lease verlängern, abschließen.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ingest::store::{self, QueueConfig};
use ingest::{Task, TaskKind};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

/// Wartezeit, wenn keine Aufgabe ansteht.
const POLL: Duration = Duration::from_secs(3);
/// Wartezeit nach einem Datenbankfehler beim Holen.
const DB_ERROR_WAIT: Duration = Duration::from_secs(10);
/// Abstand der Prüfungen, ob das Netzlaufwerk wieder da ist.
const ARCHIVE_WAIT: Duration = Duration::from_secs(30);

/// Höchstdauer einer Aufgabe. Hängt sie länger (z. B. in PDFium oder der OCR, die sich nicht
/// abbrechen lassen), beendet sich der Prozess und Docker startet ihn neu.
fn task_timeout(kind: TaskKind) -> Duration {
    Duration::from_secs(60)
        * match kind {
            TaskKind::Extract => 60,
            TaskKind::OcrPage => 30,
            // Fortschritt bleibt gespeichert: ein neuer Versuch bettet nur den Rest ein.
            TaskKind::Embed => 120,
        }
}

/// Gemeinsamer Zustand der Aufgabenbearbeitung.
pub struct Ctx {
    pub pool: PgPool,
    pub name: String,
    pub queue: QueueConfig,
    /// Wurzel des Netzlaufwerks: Scheitert eine Aufgabe, während es fehlt, zählt der Versuch nicht.
    pub archive_root: PathBuf,
}

/// Netzlaufwerk eingebunden und nicht leer (ein leerer Einhängepunkt heißt: nicht eingebunden).
pub fn archive_mounted(root: &Path) -> bool {
    std::fs::read_dir(root).is_ok_and(|mut d| d.next().is_some())
}

/// Wie [`archive_mounted`], blockierende Dateizugriffe (CIFS) außerhalb der Laufzeit.
async fn archive_available(root: &Path) -> bool {
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || archive_mounted(&root))
        .await
        .unwrap_or(false)
}

/// Bearbeitet Aufgaben bestimmter Arten.
pub trait Handler: Send + Sync + 'static {
    fn kinds(&self) -> &'static [TaskKind];
    fn handle(&self, task: &Task) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// Startet `concurrency` Schleifen und kehrt zurück, wenn alle nach `stop` beendet sind.
/// Eine laufende Aufgabe wird noch zu Ende geführt.
pub async fn run<H: Handler>(
    ctx: Arc<Ctx>,
    handler: Arc<H>,
    concurrency: usize,
    stop: CancellationToken,
) {
    let mut set = tokio::task::JoinSet::new();
    for n in 0..concurrency.max(1) {
        set.spawn(worker_loop(n, ctx.clone(), handler.clone(), stop.clone()));
    }
    while set.join_next().await.is_some() {}
}

async fn worker_loop<H: Handler>(
    n: usize,
    ctx: Arc<Ctx>,
    handler: Arc<H>,
    stop: CancellationToken,
) {
    tracing::info!(schleife = n, arten = ?handler.kinds(), "Aufgabenschleife gestartet");
    while !stop.is_cancelled() {
        match store::claim(&ctx.pool, handler.kinds(), &ctx.name, &ctx.queue).await {
            Ok(Some(task)) => process(&ctx, &handler, task, &stop).await,
            Ok(None) => sleep_or_stop(POLL, &stop).await,
            Err(err) => {
                tracing::warn!(%err, "Aufgabe konnte nicht geholt werden");
                sleep_or_stop(DB_ERROR_WAIT, &stop).await;
            }
        }
    }
    tracing::info!(schleife = n, "Aufgabenschleife beendet");
}

/// Fehler samt Ursachenkette als eine Zeile (`a: b: c`).
pub fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(inner) = src {
        s.push_str(": ");
        s.push_str(&inner.to_string());
        src = inner.source();
    }
    s
}

pub async fn sleep_or_stop(d: Duration, stop: &CancellationToken) {
    tokio::select! {
        () = stop.cancelled() => {},
        () = tokio::time::sleep(d) => {},
    }
}

async fn process<H: Handler>(
    ctx: &Arc<Ctx>,
    handler: &Arc<H>,
    task: Task,
    stop: &CancellationToken,
) {
    tracing::info!(task = task.id, art = task.kind.as_str(), dokument = %task.document_id,
        seite = ?task.page, versuch = task.attempts, "Aufgabe beginnt");
    let started = std::time::Instant::now();

    // Eigener tokio-Task: eine Panik im Handler wird so zum normalen Fehler.
    let mut handle = tokio::spawn({
        let (handler, task) = (handler.clone(), task.clone());
        async move { handler.handle(&task).await }
    });
    let mut beat = tokio::time::interval((ctx.queue.lease / 3).max(Duration::from_secs(1)));
    beat.tick().await;
    let deadline = tokio::time::Instant::now() + task_timeout(task.kind);
    let mut announced_stop = false;
    let outcome = loop {
        tokio::select! {
            res = &mut handle => break res,
            _ = beat.tick() => {
                match store::heartbeat(&ctx.pool, task.id, &ctx.name, &ctx.queue).await {
                    Ok(true) => {}
                    Ok(false) => {
                        // Neu vergeben, als gescheitert markiert oder das Dokument hat sich
                        // geändert: das Ergebnis würde nur Neueres überschreiben.
                        tracing::warn!(task = task.id, "Lease verloren, Aufgabe wird abgebrochen");
                        handle.abort();
                        return;
                    }
                    Err(err) => tracing::warn!(task = task.id, %err, "Heartbeat fehlgeschlagen"),
                }
            }
            () = tokio::time::sleep_until(deadline) => {
                let message = format!(
                    "Zeitlimit von {} min überschritten",
                    task_timeout(task.kind).as_secs() / 60
                );
                tracing::error!(task = task.id, "{message}, Worker beendet sich (Docker startet ihn neu)");
                settle_failure(ctx, &task, &message).await;
                std::process::exit(1);
            }
            () = stop.cancelled(), if !announced_stop => {
                announced_stop = true;
                tracing::info!(task = task.id, "Beenden angefordert, laufende Aufgabe wird noch abgeschlossen");
            }
        }
    };

    let result = match outcome {
        Ok(r) => r,
        Err(join) => Err(anyhow::anyhow!("Aufgabe abgestürzt: {join}")),
    };
    match result {
        Ok(()) => {
            if let Err(err) = store::complete(&ctx.pool, task.id, &ctx.name).await {
                tracing::error!(task = task.id, %err, "Aufgabe konnte nicht abgeschlossen werden");
            }
            tracing::info!(
                task = task.id,
                dauer_ms = started.elapsed().as_millis() as u64,
                "Aufgabe fertig"
            );
            finalize(ctx, task.document_id).await;
        }
        Err(err) => {
            let message = format!("{err:#}");
            if !archive_available(&ctx.archive_root).await {
                // NAS weg: kein Versuch verbrauchen, sonst scheitert in Minuten alles endgültig.
                tracing::warn!(task = task.id, fehler = %message,
                    "Aufgabe fehlgeschlagen, Netzlaufwerk nicht erreichbar: zurückgestellt");
                if let Err(e) =
                    store::release(&ctx.pool, &task, &ctx.name, &message, ARCHIVE_WAIT).await
                {
                    tracing::error!(task = task.id, err = %e, "Aufgabe konnte nicht zurückgestellt werden");
                }
                wait_for_archive(ctx, stop).await;
                return;
            }
            tracing::warn!(task = task.id, fehler = %message, "Aufgabe fehlgeschlagen");
            settle_failure(ctx, &task, &message).await;
        }
    }
}

/// Fehler speichern; bei endgültigem Scheitern Dokument markieren und fertigstellen.
async fn settle_failure(ctx: &Ctx, task: &Task, message: &str) {
    match store::fail(&ctx.pool, task, &ctx.name, message, &ctx.queue).await {
        Ok(true) => {
            if let Err(err) = store::record_failure(&ctx.pool, task, message).await {
                tracing::error!(dokument = %task.document_id, %err, "Fehlernotiz konnte nicht gespeichert werden");
            }
            finalize(ctx, task.document_id).await;
        }
        Ok(false) => {}
        Err(e) => {
            tracing::error!(task = task.id, err = %e, "Fehler konnte nicht gespeichert werden");
        }
    }
}

async fn finalize(ctx: &Ctx, document_id: uuid::Uuid) {
    match store::finalize_document(&ctx.pool, document_id).await {
        Ok(Some(n)) if n > 0 => {
            tracing::info!(dokument = %document_id, preise = n, "PDF-Preise in die Historie übernommen")
        }
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(dokument = %document_id, %err, "Dokument konnte nicht finalisiert werden");
        }
    }
}

/// Pausiert die Schleife, bis das Netzlaufwerk wieder eingebunden ist (oder beendet wird).
async fn wait_for_archive(ctx: &Ctx, stop: &CancellationToken) {
    while !stop.is_cancelled() {
        sleep_or_stop(ARCHIVE_WAIT, stop).await;
        if archive_available(&ctx.archive_root).await {
            tracing::info!("Netzlaufwerk wieder erreichbar, Aufgaben laufen weiter");
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_must_exist_and_not_be_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!archive_mounted(&dir.path().join("fehlt")));
        assert!(!archive_mounted(dir.path()));
        std::fs::write(dir.path().join("a.pdf"), b"x").unwrap();
        assert!(archive_mounted(dir.path()));
    }
}
