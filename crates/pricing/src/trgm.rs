//! Trigramm-Ähnlichkeit mit derselben Definition wie `pg_trgm.similarity`.

/// Trigramme wie pg_trgm: kleingeschrieben, Wörter aus Buchstaben und Ziffern, je Wort zwei
/// Leerzeichen davor und eines danach; sortiert und ohne Dubletten.
pub(crate) fn trigramme(text: &str) -> Vec<[char; 3]> {
    let lower = text.to_lowercase();
    let mut out = Vec::new();
    for wort in lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let cs: Vec<char> = "  ".chars().chain(wort.chars()).chain([' ']).collect();
        out.extend(cs.windows(3).map(|w| [w[0], w[1], w[2]]));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Gemeinsame / alle Trigramme zweier sortierter Mengen (0 bei leerer Menge, wie pg_trgm).
pub(crate) fn jaccard<T: Ord>(a: &[T], b: &[T]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (mut i, mut j, mut gemeinsam) = (0, 0, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                gemeinsam += 1;
                i += 1;
                j += 1;
            }
        }
    }
    gemeinsam as f32 / (a.len() + b.len() - gemeinsam) as f32
}

/// Entspricht `similarity(a, b)` aus pg_trgm.
pub fn trigram_similarity(a: &str, b: &str) -> f32 {
    jaccard(&trigramme(a), &trigramme(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nah(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn wie_pg_trgm() {
        // Beispiele aus der PostgreSQL-Doku bzw. von Hand nachgezählt.
        assert_eq!(trigramme("word").len(), 5);
        assert!(nah(trigram_similarity("word", "two words"), 4.0 / 11.0));
        assert!(nah(trigram_similarity("abc", "abcd"), 0.5));
        assert!(nah(trigram_similarity("Lärche", "LÄRCHE"), 1.0));
        assert!(nah(
            trigram_similarity("Pflaster", "Pflaster, verlegen"),
            9.0 / 18.0
        ));
        assert!(nah(trigram_similarity("", "abc"), 0.0));
        assert!(nah(trigram_similarity("---", "---"), 0.0));
        // Satzzeichen trennen Wörter, „20x10x8“ ist ein Wort.
        assert_eq!(trigramme("20x10x8").len(), 8);
        assert!(nah(trigram_similarity("a-b", "a b"), 1.0));
    }
}
