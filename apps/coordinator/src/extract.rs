//! Extraktoren der Desktop-API, die bei ungültigen Anfragen ein JSON-[`ApiErr`] liefern statt
//! der Text-Antworten von axum, und Prüfungen für Texteingaben.

use axum::Json;
use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request};
use axum::http::request::Parts;
use serde::de::DeserializeOwned;

use crate::error::ApiErr;

/// JSON-Körper.
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiErr;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiErr> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(v)| Self(v))
            .map_err(|e| ApiErr::bad_request(format!("Ungültige Anfrage: {}", e.body_text())))
    }
}

/// Pfad-Parameter, z. B. eine UUID.
pub struct ApiPath<T>(pub T);

impl<S, T> FromRequestParts<S> for ApiPath<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Send,
{
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiErr> {
        Path::<T>::from_request_parts(parts, state)
            .await
            .map(|Path(v)| Self(v))
            .map_err(|e| ApiErr::bad_request(format!("Ungültige Adresse: {}", e.body_text())))
    }
}

/// Query-Parameter.
pub struct ApiQuery<T>(pub T);

impl<S, T> FromRequestParts<S> for ApiQuery<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiErr> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(v)| Self(v))
            .map_err(|e| ApiErr::bad_request(format!("Ungültige Parameter: {}", e.body_text())))
    }
}

/// Einzeiliger Text: getrimmt, ohne Steuerzeichen, höchstens `max` Zeichen.
pub fn line(field: &str, value: &str, max: usize) -> Result<String, ApiErr> {
    let v = value.trim();
    if v.chars().any(char::is_control) {
        return Err(ApiErr::bad_request(format!(
            "{field}: Zeilenumbrüche und Steuerzeichen sind nicht erlaubt"
        )));
    }
    if v.chars().count() > max {
        return Err(ApiErr::bad_request(format!(
            "{field}: höchstens {max} Zeichen"
        )));
    }
    Ok(v.to_string())
}

/// Wie [`line`], aber nicht leer.
pub fn required(field: &str, value: &str, max: usize) -> Result<String, ApiErr> {
    let v = line(field, value, max)?;
    if v.is_empty() {
        return Err(ApiErr::bad_request(format!("{field} fehlt")));
    }
    Ok(v)
}

/// Mehrzeiliger Text (Notizen): Zeilenumbrüche und Tabulatoren erlaubt, `\r\n` wird `\n`.
pub fn multiline(field: &str, value: &str, max: usize) -> Result<String, ApiErr> {
    let v = value.replace("\r\n", "\n");
    let v = v.trim();
    if v.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err(ApiErr::bad_request(format!(
            "{field}: Steuerzeichen sind nicht erlaubt"
        )));
    }
    if v.chars().count() > max {
        return Err(ApiErr::bad_request(format!(
            "{field}: höchstens {max} Zeichen"
        )));
    }
    Ok(v.to_string())
}

/// E-Mail-Adresse (leer erlaubt); geprüft wird nur die grobe Form `x@y.z`.
pub fn email(value: &str) -> Result<String, ApiErr> {
    let v = line("E-Mail", value, 200)?;
    if v.is_empty() {
        return Ok(v);
    }
    let ok = v.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && !v.contains(char::is_whitespace)
            && v.matches('@').count() == 1
    });
    if !ok {
        return Err(ApiErr::bad_request(format!(
            "E-Mail „{v}“ ist keine gültige Adresse"
        )));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_trimmed_and_checked() {
        assert_eq!(line("Name", "  Müller  ", 10).unwrap(), "Müller");
        assert!(line("Name", "a\nb", 10).is_err());
        assert!(line("Name", "ääääääääääa", 10).is_err());
        assert_eq!(line("Name", "ääääääääää", 10).unwrap().chars().count(), 10);
        assert!(required("Name", "   ", 10).is_err());
        assert_eq!(multiline("Notiz", " a\r\n\tb \n", 100).unwrap(), "a\n\tb");
        assert!(multiline("Notiz", "a\u{7}b", 100).is_err());
    }

    #[test]
    fn email_shape() {
        assert_eq!(email(" info@gala-bau.de ").unwrap(), "info@gala-bau.de");
        assert_eq!(email("").unwrap(), "");
        for bad in [
            "info", "info@", "@x.de", "a@b", "a b@c.de", "a@@b.de", "a@.de", "a@b.",
        ] {
            assert!(email(bad).is_err(), "{bad}");
        }
    }
}
