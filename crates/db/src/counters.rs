//! Fortlaufende Nummern je Kreis und Jahr (Tabelle `counter`), z. B. `P-2026-0001`.

use sqlx::PgExecutor;

/// Zieht die nächste Nummer des Kreises `kind` im laufenden Jahr (deutsche Zeit). Läuft in der
/// Transaktion des Aufrufers: wird sie verworfen, entsteht keine Lücke.
pub async fn next<'e>(ex: impl PgExecutor<'e>, kind: &str) -> Result<String, sqlx::Error> {
    let (year, value): (i32, i32) = sqlx::query_as(
        "INSERT INTO counter (kind, year, value) \
         VALUES ($1, extract(year FROM now() AT TIME ZONE 'Europe/Berlin')::int, 1) \
         ON CONFLICT (kind, year) DO UPDATE SET value = counter.value + 1 \
         RETURNING year, value",
    )
    .bind(kind)
    .fetch_one(ex)
    .await?;
    Ok(format(kind, year, value))
}

pub fn format(kind: &str, year: i32, value: i32) -> String {
    format!("{kind}-{year}-{value:04}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn number_is_zero_padded() {
        assert_eq!(super::format("A", 2026, 7), "A-2026-0007");
        assert_eq!(super::format("P", 2026, 12345), "P-2026-12345");
    }
}
