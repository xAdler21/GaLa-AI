//! Startseite der App (Kennzahlen, fällige Angebote und Wiedervorlagen), Nutzerliste und
//! Firmendaten (Einstellung `company`).

use api_types::client::{Company, Dashboard, UserBrief};
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{Duration, Utc};
use lv_model::Decimal;

use crate::api::{AuthUser, parse_role};
use crate::error::ApiErr;
use crate::extract::{self, ApiJson};
use crate::state::AppState;

/// Firmendaten (jsonb, Felder wie [`Company`]).
pub const KEY_COMPANY: &str = "company";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/dashboard", get(dashboard))
        .route("/api/v1/users", get(users))
        .route("/api/v1/company", get(company).put(set_company))
}

fn count(n: i64) -> u32 {
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

fn money(s: &str) -> Decimal {
    s.parse().unwrap_or_default()
}

async fn dashboard(
    State(state): State<AppState>,
    _user: AuthUser,
) -> Result<Json<Dashboard>, ApiErr> {
    let s = db::lvs::offer_stats(&state.db).await?;
    let due_soon = db::lvs::list(
        &state.db,
        &db::lvs::LvFilter {
            status: Some("entwurf"),
            due_before: Some(Utc::now() + Duration::days(14)),
            by_due: true,
            limit: 20,
            ..Default::default()
        },
    )
    .await?;
    let recent = db::lvs::list(
        &state.db,
        &db::lvs::LvFilter {
            limit: 8,
            ..Default::default()
        },
    )
    .await?;
    let today = Utc::now().date_naive();
    let reminders = db::reminders::list(
        &state.db,
        &db::reminders::ReminderFilter {
            open_only: true,
            due_until: Some(today + Duration::days(7)),
            limit: 50,
            ..Default::default()
        },
    )
    .await?;
    Ok(Json(Dashboard {
        draft_count: count(s.draft_count),
        draft_total: money(&s.draft_total),
        submitted_count: count(s.submitted_count),
        submitted_total: money(&s.submitted_total),
        won_count: count(s.won_count),
        won_total: money(&s.won_total),
        lost_count: count(s.lost_count),
        active_projects: count(s.active_projects),
        due_soon: due_soon.into_iter().map(crate::lvs::summary).collect(),
        reminders: reminders
            .into_iter()
            .map(crate::reminders::reminder)
            .collect(),
        recent: recent.into_iter().map(crate::lvs::summary).collect(),
    }))
}

async fn users(
    State(state): State<AppState>,
    _user: AuthUser,
) -> Result<Json<Vec<UserBrief>>, ApiErr> {
    let users = db::users::list(&state.db).await?;
    Ok(Json(
        users
            .into_iter()
            .filter(|u| !u.disabled)
            .map(|u| UserBrief {
                id: u.id,
                role: parse_role(&u.role),
                username: u.username,
            })
            .collect(),
    ))
}

/// Firmendaten aus der Einstellung; unlesbare oder fehlende Werte ergeben die Standardwerte.
pub async fn load_company(state: &AppState) -> Result<Company, ApiErr> {
    Ok(db::settings::get_raw(&state.db, KEY_COMPANY)
        .await?
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

async fn company(State(state): State<AppState>, _user: AuthUser) -> Result<Json<Company>, ApiErr> {
    Ok(Json(load_company(&state).await?))
}

fn checked(c: &Company) -> Result<Company, ApiErr> {
    if c.vat_pct < Decimal::ZERO || c.vat_pct > Decimal::from(100) {
        return Err(ApiErr::bad_request(
            "Umsatzsteuer muss zwischen 0 und 100 % liegen",
        ));
    }
    if !(1..=365).contains(&c.offer_validity_days) {
        return Err(ApiErr::bad_request(
            "Bindefrist muss zwischen 1 und 365 Tagen liegen",
        ));
    }
    if c.mittellohn < Decimal::ZERO || c.mittellohn > Decimal::from(1000) {
        return Err(ApiErr::bad_request(
            "Mittellohn muss zwischen 0 und 1000 € je Stunde liegen",
        ));
    }
    if c.zuschlag_pct < Decimal::ZERO || c.zuschlag_pct > Decimal::from(500) {
        return Err(ApiErr::bad_request(
            "Zuschlag muss zwischen 0 und 500 % liegen",
        ));
    }
    let iban: String = c.iban.chars().filter(|ch| !ch.is_whitespace()).collect();
    if !iban.is_empty() && !iban_ok(&iban) {
        return Err(ApiErr::bad_request("Die IBAN ist ungültig (Prüfziffer)"));
    }
    Ok(Company {
        name: extract::line("Firmenname", &c.name, 200)?,
        street: extract::line("Straße", &c.street, 200)?,
        zip: extract::line("PLZ", &c.zip, 10)?,
        city: extract::line("Ort", &c.city, 100)?,
        phone: extract::line("Telefon", &c.phone, 50)?,
        email: extract::email(&c.email)?,
        web: extract::line("Internet", &c.web, 200)?,
        ust_id: extract::line("USt-IdNr.", &c.ust_id, 20)?,
        tax_nr: extract::line("Steuernummer", &c.tax_nr, 30)?,
        bank: extract::line("Bank", &c.bank, 100)?,
        iban: group4(&iban.to_uppercase()),
        bic: extract::line("BIC", &c.bic, 11)?.to_uppercase(),
        vat_pct: c.vat_pct.normalize(),
        offer_validity_days: c.offer_validity_days,
        payment_terms: extract::multiline("Zahlungsbedingungen", &c.payment_terms, 2000)?,
        offer_intro: extract::multiline("Einleitung", &c.offer_intro, 4000)?,
        offer_closing: extract::multiline("Schlusstext", &c.offer_closing, 4000)?,
        mittellohn: c.mittellohn.round_dp(2).normalize(),
        zuschlag_pct: c.zuschlag_pct.round_dp(2).normalize(),
    })
}

/// IBAN-Prüfziffer (ISO 13616, mod 97).
fn iban_ok(iban: &str) -> bool {
    if !(15..=34).contains(&iban.len()) || !iban.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let (head, tail) = iban.split_at(4);
    let mut rem: u32 = 0;
    for c in tail.chars().chain(head.chars()) {
        let digits = match c.to_ascii_uppercase() {
            d @ '0'..='9' => d as u32 - '0' as u32,
            l => l as u32 - 'A' as u32 + 10,
        };
        rem = if digits >= 10 {
            (rem * 100 + digits) % 97
        } else {
            (rem * 10 + digits) % 97
        };
    }
    rem == 1
}

/// „DE89370400440532013000“ → „DE89 3704 0044 0532 0130 00“.
fn group4(s: &str) -> String {
    s.chars()
        .collect::<Vec<_>>()
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

async fn set_company(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(input): ApiJson<Company>,
) -> Result<Json<Company>, ApiErr> {
    if parse_role(&user.role) != api_types::client::Role::Admin {
        return Err(ApiErr::forbidden(
            "Nur Administratoren dürfen die Firmendaten ändern",
        ));
    }
    let c = checked(&input)?;
    let value = serde_json::to_value(&c).map_err(|_| ApiErr::internal())?;
    db::settings::set_raw(&state.db, KEY_COMPANY, &value, Some(&user.username)).await?;
    db::audit::record(
        &state.db,
        Some(user.user_id),
        "setting.company",
        serde_json::json!({ "name": c.name }),
    )
    .await;
    Ok(Json(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iban_checksum() {
        assert!(iban_ok("DE89370400440532013000"));
        assert!(!iban_ok("DE89370400440532013001"));
        assert!(!iban_ok("DE89"));
        assert_eq!(
            group4("DE89370400440532013000"),
            "DE89 3704 0044 0532 0130 00"
        );
    }

    #[test]
    fn company_is_cleaned() {
        let c = Company {
            name: "  Grün & Co  ".into(),
            iban: "de89 3704 0044 0532 0130 00".into(),
            bic: "cobadeffxxx".into(),
            vat_pct: "19.00".parse().unwrap(),
            ..Default::default()
        };
        let out = checked(&c).unwrap();
        assert_eq!(out.name, "Grün & Co");
        assert_eq!(out.iban, "DE89 3704 0044 0532 0130 00");
        assert_eq!(out.bic, "COBADEFFXXX");
        assert_eq!(out.vat_pct.to_string(), "19");
        let bad = Company {
            offer_validity_days: 0,
            ..Default::default()
        };
        assert!(checked(&bad).is_err());
        let bad = Company {
            iban: "DE00 0000".into(),
            ..Default::default()
        };
        assert!(checked(&bad).is_err());
    }
}
