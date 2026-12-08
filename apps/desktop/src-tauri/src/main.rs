//! GaLa-AI Desktop: Tauri-Huelle. Die Oberflaeche (Leptos/WASM) spricht nur ueber die
//! Commands in diesem Crate; HTTP zum Coordinator und der Updater laufen im Rust-Teil.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod lvs;
mod net;
mod updates;

use api_types::client::{
    ChatRequest, ChatResponse, ChatStreamEvent, ChatTurn, HealthResponse, LoginRequest,
    LoginResponse, UserInfo,
};
use net::{CmdResult, err};
use reqwest::{Client, Method};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

pub struct AppState {
    pub http: Client,
    /// Gefundenes Update zwischen Pruefung und Installation.
    pub pending_update: std::sync::Mutex<Option<tauri_plugin_updater::Update>>,
}

#[derive(Serialize)]
struct AppInfo {
    version: String,
    server_url: Option<String>,
    has_token: bool,
}

#[tauri::command]
fn app_info(app: AppHandle) -> AppInfo {
    AppInfo {
        version: app.package_info().version.to_string(),
        server_url: net::stored_server(&app),
        has_token: net::stored_token(&app).is_some(),
    }
}

/// Oeffnet das Web-Panel (Admin) des eingerichteten Servers im Standard-Browser.
#[tauri::command]
fn open_web_panel(app: AppHandle) -> CmdResult<()> {
    let base = net::require_server(&app)?;
    if !base.starts_with("https://") && !base.starts_with("http://") {
        return Err(err("invalid_request", "Ungültige Server-Adresse."));
    }
    std::process::Command::new("explorer")
        .arg(format!("{}/admin", base.trim_end_matches('/')))
        .spawn()
        .map(|_| ())
        .map_err(|e| err("io", format!("Browser nicht startbar: {e}")))
}

/// Prueft eine (noch nicht gespeicherte) Server-Adresse. Gibt die Health-Antwort zurueck.
#[tauri::command]
async fn test_connection(state: State<'_, AppState>, url: String) -> CmdResult<HealthResponse> {
    let base = net::normalize_url(&url)?;
    net::health(&state.http, &base).await
}

/// Uebernimmt das CA-Zertifikat des Servers (Adresse aus dem Feld, sonst die gespeicherte).
#[tauri::command]
async fn install_server_ca(app: AppHandle, url: Option<String>) -> CmdResult<()> {
    let base = match url {
        Some(u) => net::normalize_url(&u)?,
        None => net::require_server(&app)?,
    };
    net::install_server_ca(&base).await
}

/// Speichert die Server-Adresse. Bei einer anderen Adresse wird der Token verworfen.
#[tauri::command]
fn save_server_url(app: AppHandle, url: String) -> CmdResult<String> {
    let base = net::normalize_url(&url)?;
    if net::stored_server(&app).as_deref() != Some(base.as_str()) {
        net::save_token(&app, None)?;
    }
    net::save_server(&app, &base)?;
    Ok(base)
}

#[tauri::command]
async fn health(app: AppHandle, state: State<'_, AppState>) -> CmdResult<HealthResponse> {
    let base = net::require_server(&app)?;
    net::health(&state.http, &base).await
}

#[tauri::command]
async fn login(
    app: AppHandle,
    state: State<'_, AppState>,
    username: String,
    password: String,
) -> CmdResult<UserInfo> {
    let base = net::require_server(&app)?;
    let device_name = gethostname::gethostname().to_string_lossy().into_owned();
    let req = LoginRequest {
        username: username.trim().to_owned(),
        password,
        device_name: Some(device_name),
    };
    let resp: LoginResponse = net::post_json_anon(&state.http, &base, "/auth/login", &req)
        .await
        .map_err(|mut e| {
            if e.code == "unauthorized" {
                e.message = "Benutzername oder Passwort ist falsch.".to_owned();
            }
            e
        })?;
    net::save_token(&app, Some(&resp.token))?;
    Ok(resp.user)
}

#[tauri::command]
async fn logout(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    net::logout_remote(&app, &state.http).await;
    net::save_token(&app, None)
}

#[tauri::command]
async fn me(app: AppHandle, state: State<'_, AppState>) -> CmdResult<UserInfo> {
    net::authed(&app, &state.http, Method::GET, "/me", None::<&()>).await
}

/// Ereignis `chat-event` an die Oberflaeche: Status oder Antwort-Stueck zur Frage `id`.
#[derive(Clone, Serialize)]
struct ChatEventMsg {
    id: u32,
    event: ChatStreamEvent,
}

/// Frage an den Chatbot. Statusmeldungen und Antwort-Stuecke kommen waehrenddessen als
/// Ereignis `chat-event`, die fertige Antwort als Rueckgabewert. Kennt der Server noch kein
/// Streaming, geht die Frage an `/chat`.
#[tauri::command]
async fn chat_stream(
    app: AppHandle,
    state: State<'_, AppState>,
    id: u32,
    question: String,
    history: Vec<ChatTurn>,
) -> CmdResult<ChatResponse> {
    if question.trim().is_empty() {
        return Err(err("invalid_request", "Bitte eine Frage eingeben."));
    }
    let body = ChatRequest { question, history };
    let mut resp = match net::authed_stream(&app, &state.http, "/chat/stream", &body).await {
        Err(e) if matches!(e.code.as_str(), "not_found" | "http_404" | "http_405") => {
            return net::authed(&app, &state.http, Method::POST, "/chat", Some(&body)).await;
        }
        r => r?,
    };
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(net::net_err)? {
        buf.extend_from_slice(&chunk);
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            let Ok(event) = serde_json::from_slice::<ChatStreamEvent>(&line) else {
                continue;
            };
            match event {
                ChatStreamEvent::Done { response } => return Ok(response),
                ChatStreamEvent::Error { error } => return Err(error),
                event => {
                    let _ = app.emit("chat-event", ChatEventMsg { id, event });
                }
            }
        }
    }
    Err(err(
        "network",
        "Die Verbindung zum Server wurde unterbrochen.",
    ))
}

/// Prüft den Pfad für [`api`]: relativ zu `/api/v1`, ohne Schema, Host, Punkt-Segmente oder
/// Steuerzeichen. Im Pfadteil vor `?` ist `%` verboten, weil die URL-Normalisierung `%2e%2e`
/// wie `..` behandelt; die Oberfläche setzt dort nur UUIDs und ASCII ein. Der Query-String darf
/// Prozent-Kodierung und Punkte enthalten (Suchbegriffe).
pub(crate) fn check_api_path(path: &str) -> CmdResult<&str> {
    let route = path.split('?').next().unwrap_or_default();
    let ok = path.starts_with('/')
        && !path.starts_with("//")
        && path.len() <= 2048
        && !route.contains('%')
        && !route.split('/').any(|seg| seg == "." || seg == "..")
        && !path.contains("://")
        && !path
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '#' | '\\'));
    if ok {
        Ok(path)
    } else {
        Err(err("invalid_request", "Ungültiger API-Pfad."))
    }
}

/// Allgemeiner Aufruf der Desktop-API (`/api/v1{path}`, Bearer-Token). Neue Routen brauchen so
/// keinen eigenen Command; die DTOs prüft die Oberfläche beim Auspacken (`api-types`).
#[tauri::command]
async fn api(
    app: AppHandle,
    state: State<'_, AppState>,
    method: String,
    path: String,
    body: Option<serde_json::Value>,
) -> CmdResult<serde_json::Value> {
    let method = match method.as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        "DELETE" => Method::DELETE,
        _ => return Err(err("invalid_request", "Unbekannte HTTP-Methode.")),
    };
    let path = check_api_path(&path)?;
    net::authed(&app, &state.http, method, path, body.as_ref()).await
}

fn main() {
    let state = AppState {
        http: net::build_client(),
        pending_update: std::sync::Mutex::new(None),
    };
    tauri::Builder::default()
        .plugin(tauri_plugin_store::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            app_info,
            open_web_panel,
            test_connection,
            install_server_ca,
            save_server_url,
            health,
            login,
            logout,
            me,
            chat_stream,
            api,
            lvs::lv_import,
            lvs::lv_get,
            lvs::lv_set_prices,
            lvs::lv_delete,
            lvs::lv_suggestions,
            lvs::lv_export,
            lvs::download_file,
            lvs::show_in_folder,
            updates::check_update,
            updates::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("GaLa-AI konnte nicht gestartet werden");
}

#[cfg(test)]
mod tests {
    use super::check_api_path;

    #[test]
    fn api_paths_stay_below_api_v1() {
        for ok in [
            "/customers",
            "/customers?q=M%C3%BCller&archived=true",
            "/lvs/6f1c1d5e-6c43-4f58-9d38-0f4d3d0b3c11/meta",
            "/customers?q=z.B..",
            "/customers?q=a%2E%2E",
        ] {
            assert!(check_api_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "customers",
            "//evil.example/x",
            "/../admin",
            "/a/..",
            "/./x",
            "/%2e%2e/admin",
            "/.%2E/x",
            "/%2E%2e/%2e%2e/admin",
            "/x?u=http://evil",
            "/a b",
            "/a\nb",
            "/a#b",
            r"/a\b",
            "",
        ] {
            assert!(check_api_path(bad).is_err(), "{bad:?}");
        }
    }
}
