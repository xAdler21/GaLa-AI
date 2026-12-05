//! Aufrufe der Desktop-API über den allgemeinen Command `api` (HTTP läuft im Rust-Teil).
//! Die DTOs kommen aus `api_types::client`; neue Routen brauchen hier nur eine Funktion.

use api_types::client::{
    Company, Customer, CustomerDetail, CustomerInput, Dashboard, LvDetail, LvDuplicateRequest,
    LvMetaUpdate, LvSummary, PriceSearch, Project, ProjectDetail, ProjectInput, ProjectStatus,
    Reminder, ReminderInput, UserBrief,
};
use chrono::NaiveDate;
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::tauri::{self, Res};

#[derive(Serialize)]
struct ApiArgs<'a, B: Serialize> {
    method: &'a str,
    path: &'a str,
    body: Option<&'a B>,
}

async fn request<B: Serialize, T: DeserializeOwned>(
    method: &str,
    path: &str,
    body: Option<&B>,
) -> Res<T> {
    tauri::call("api", &ApiArgs { method, path, body }).await
}

pub async fn get<T: DeserializeOwned>(path: &str) -> Res<T> {
    request::<(), T>("GET", path, None).await
}

pub async fn post<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Res<T> {
    request("POST", path, Some(body)).await
}

pub async fn put<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Res<T> {
    request("PUT", path, Some(body)).await
}

pub async fn delete(path: &str) -> Res<()> {
    // 204 kommt als `null` an.
    let _: Option<serde_json::Value> = request::<(), _>("DELETE", path, None).await?;
    Ok(())
}

/// Query-String aus Paaren; leere Werte entfallen. Ergebnis beginnt mit `?` oder ist leer.
pub fn query(pairs: &[(&str, String)]) -> String {
    let parts: Vec<String> = pairs
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

/// Prozent-Kodierung für Query-Werte (RFC 3986, nicht reservierte Zeichen bleiben).
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn flag(b: bool) -> String {
    if b { "true".into() } else { String::new() }
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

// --- Startseite, Nutzer, Firma -------------------------------------------------------------

pub async fn dashboard() -> Res<Dashboard> {
    get("/dashboard").await
}

pub async fn users() -> Res<Vec<UserBrief>> {
    get("/users").await
}

pub async fn company() -> Res<Company> {
    get("/company").await
}

pub async fn company_save(c: &Company) -> Res<Company> {
    put("/company", c).await
}

// --- Kunden -------------------------------------------------------------------------------

pub async fn customers(q: &str, archived: bool) -> Res<Vec<Customer>> {
    get(&format!(
        "/customers{}",
        query(&[("q", q.trim().to_string()), ("archived", flag(archived))])
    ))
    .await
}

pub async fn customer(id: Uuid) -> Res<CustomerDetail> {
    get(&format!("/customers/{id}")).await
}

pub async fn customer_create(input: &CustomerInput) -> Res<Customer> {
    post("/customers", input).await
}

pub async fn customer_update(id: Uuid, input: &CustomerInput) -> Res<Customer> {
    put(&format!("/customers/{id}"), input).await
}

pub async fn customer_delete(id: Uuid) -> Res<()> {
    delete(&format!("/customers/{id}")).await
}

// --- Projekte -----------------------------------------------------------------------------

pub async fn projects(
    q: &str,
    status: Option<ProjectStatus>,
    customer: Option<Uuid>,
    archived: bool,
) -> Res<Vec<Project>> {
    get(&format!(
        "/projects{}",
        query(&[
            ("q", q.trim().to_string()),
            ("status", opt(status.map(ProjectStatus::as_str))),
            ("customer", opt(customer)),
            ("archived", flag(archived)),
        ])
    ))
    .await
}

pub async fn project(id: Uuid) -> Res<ProjectDetail> {
    get(&format!("/projects/{id}")).await
}

pub async fn project_create(input: &ProjectInput) -> Res<Project> {
    post("/projects", input).await
}

pub async fn project_update(id: Uuid, input: &ProjectInput) -> Res<Project> {
    put(&format!("/projects/{id}"), input).await
}

pub async fn project_delete(id: Uuid) -> Res<()> {
    delete(&format!("/projects/{id}")).await
}

// --- Wiedervorlagen -----------------------------------------------------------------------

/// Filter für [`reminders`]; ohne `all` nur offene.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReminderQuery {
    pub all: bool,
    pub until: Option<NaiveDate>,
    pub customer: Option<Uuid>,
    pub project: Option<Uuid>,
    pub lv: Option<Uuid>,
}

pub async fn reminders(f: &ReminderQuery) -> Res<Vec<Reminder>> {
    get(&format!(
        "/reminders{}",
        query(&[
            ("all", flag(f.all)),
            ("until", opt(f.until)),
            ("customer", opt(f.customer)),
            ("project", opt(f.project)),
            ("lv", opt(f.lv)),
        ])
    ))
    .await
}

pub async fn reminder_create(input: &ReminderInput) -> Res<Reminder> {
    post("/reminders", input).await
}

pub async fn reminder_update(id: Uuid, input: &ReminderInput) -> Res<Reminder> {
    put(&format!("/reminders/{id}"), input).await
}

pub async fn reminder_delete(id: Uuid) -> Res<()> {
    delete(&format!("/reminders/{id}")).await
}

// --- Angebote -----------------------------------------------------------------------------

pub async fn lvs() -> Res<Vec<LvSummary>> {
    get("/lvs").await
}

pub async fn lv(id: Uuid) -> Res<LvDetail> {
    get(&format!("/lvs/{id}")).await
}

pub async fn lv_meta(id: Uuid, meta: &LvMetaUpdate) -> Res<LvSummary> {
    put(&format!("/lvs/{id}/meta"), meta).await
}

pub async fn lv_duplicate(id: Uuid, req: &LvDuplicateRequest) -> Res<LvDetail> {
    post(&format!("/lvs/{id}/duplicate"), req).await
}

// --- Preisauskunft ------------------------------------------------------------------------

pub async fn price_search(q: &str) -> Res<PriceSearch> {
    get(&format!(
        "/prices/search{}",
        query(&[("q", q.trim().to_string())])
    ))
    .await
}

/// Metadaten für [`LvMetaUpdate`] aus einer Zusammenfassung (Felder unverändert übernehmen).
pub fn meta_of(s: &LvSummary) -> LvMetaUpdate {
    LvMetaUpdate {
        name: s.name.clone(),
        project_id: s.project.as_ref().map(|p| p.id),
        status: s.status,
        due_at: s.due_at,
        discount_pct: s.discount_pct,
        notes: s.notes.clone(),
        assign_offer_nr: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_encodes_and_skips_empty() {
        assert_eq!(query(&[("q", String::new())]), "");
        assert_eq!(
            query(&[("q", "Müller & Söhne".into()), ("archived", flag(true))]),
            "?q=M%C3%BCller%20%26%20S%C3%B6hne&archived=true"
        );
        assert_eq!(encode("a/b?c#d"), "a%2Fb%3Fc%23d");
    }
}
