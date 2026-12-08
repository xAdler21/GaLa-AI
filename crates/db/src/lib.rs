//! Postgres-Pool und sqlx-Migrationen. Die Datenbank läuft auf der Coordinator-VM;
//! der Worker auf der OCR-VM verbindet sich über das LAN.
//!
//! Migrationen liegen in `crates/db/migrations/`. Nummernkreise:
//! - `0001`–`0099`: Coordinator (Nutzer, Sitzungen, Einstellungen, Releases, Audit)
//! - `0100`–`0199`: Dokumenten-Index (Dokumente, Chunks, Index-Aufgaben)
//! - `0200`–`0299`: LV-/Preis-Domäne (M1 ff.)
//! - `0300`–`0399`: Stammdaten und Angebotsverwaltung (Kunden, Projekte, Wiedervorlagen)
//! - `0400`–`0499`: Einkauf (Lieferanten, Materialbedarf, Anfragen, Lieferantenpreise,
//!   Aufgliederung)
//!
//! Queries laufen zur Laufzeit (`sqlx::query`), nicht über die `query!`-Makros, damit der
//! Build keine Datenbank braucht.

use anyhow::Context;
pub use sqlx::Error as SqlxError;
pub use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

pub mod audit;
pub mod counters;
pub mod customers;
pub mod ek;
pub mod index_status;
pub mod inquiries;
pub mod lvs;
pub mod materials;
pub mod prices;
pub mod projects;
pub mod releases;
pub mod reminders;
pub mod sessions;
pub mod settings;
pub mod supplier_prices;
pub mod suppliers;
pub mod users;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

pub async fn connect(url: &str) -> anyhow::Result<PgPool> {
    PgPoolOptions::new()
        .max_connections(16)
        .connect(url)
        .await
        .context("Verbindung zu Postgres fehlgeschlagen")
}

/// Pool ohne sofortigen Verbindungsaufbau (für Tests ohne Datenbank).
pub fn connect_lazy(url: &str) -> anyhow::Result<PgPool> {
    PgPoolOptions::new()
        .connect_lazy(url)
        .context("Ungültige Datenbank-URL")
}

pub async fn migrate(pool: &PgPool) -> anyhow::Result<()> {
    MIGRATOR
        .run(pool)
        .await
        .context("Migrationen fehlgeschlagen")?;
    tracing::info!("Datenbank-Migrationen angewendet");
    Ok(())
}

/// Verletzt der Fehler eine UNIQUE-Bedingung (z. B. doppelter Nutzername)?
pub fn is_unique_violation(e: &SqlxError) -> bool {
    e.as_database_error()
        .is_some_and(|d| d.is_unique_violation())
}

/// Verletzt der Fehler eine Fremdschlüssel-Bedingung (z. B. Kunde hat noch Projekte)?
/// `ON DELETE RESTRICT` meldet ab Postgres 18 den eigenen Code 23001 statt 23503.
pub fn is_fk_violation(e: &SqlxError) -> bool {
    e.as_database_error().is_some_and(|d| {
        d.is_foreign_key_violation() || d.code().as_deref() == Some(RESTRICT_VIOLATION)
    })
}

/// SQLSTATE `restrict_violation`.
const RESTRICT_VIOLATION: &str = "23001";

/// Muster für `ILIKE`: Teilwort, `%`, `_` und `\` im Suchtext gelten wörtlich.
pub fn like_pattern(query: &str) -> String {
    let mut out = String::with_capacity(query.len() + 2);
    out.push('%');
    for ch in query.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('%');
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn like_pattern_escapes_wildcards() {
        assert_eq!(super::like_pattern("Müller"), "%Müller%");
        assert_eq!(super::like_pattern(r"10%_a\b"), r"%10\%\_a\\b%");
    }
}
