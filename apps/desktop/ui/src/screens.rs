//! Vollbild-Ansichten: Start, Einrichtung, Anmeldung, Wartungssperre, Pflicht-Update, Server
//! nicht erreichbar.

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::components::{Ic, Icon};
use crate::state::{Ctx, Screen, start};
use crate::tauri;
use crate::updates::UpdatePanel;

#[component]
fn Brand() -> impl IntoView {
    view! { <div class="brand"><div class="logo">"GL"</div><span>"GaLa-AI"</span></div> }
}

#[component]
pub fn BootScreen() -> impl IntoView {
    view! {
        <div class="center"><div class="stack" style="align-items:center">
            <div class="logo" style="width:48px;height:48px;font-size:1.1rem">"GL"</div>
            <span class="spinner lg"></span>
        </div></div>
    }
}

#[component]
pub fn SetupScreen() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let initial = ctx.server.get_untracked();
    let url = RwSignal::new(if initial.is_empty() {
        "https://gala-coordinator".to_owned()
    } else {
        initial
    });
    let status = RwSignal::new(None::<(bool, String)>);
    let busy = RwSignal::new(false);
    let can_cancel = !ctx.server.get_untracked().is_empty();
    // Zeigt den Knopf "Server-Zertifikat installieren" (Fehler `untrusted_cert`).
    let cert = RwSignal::new(false);

    let run_test = move || async move {
        match tauri::test_connection(&url.get_untracked()).await {
            Ok(h) => {
                cert.set(false);
                status.set(Some((
                    true,
                    format!("Verbindung steht. Server-Version {}.", h.server_version),
                )));
            }
            Err(e) => {
                cert.set(e.code == "untrusted_cert");
                status.set(Some((false, e.message)));
            }
        }
    };
    let test = move |_| {
        busy.set(true);
        status.set(None);
        spawn_local(async move {
            run_test().await;
            busy.set(false);
        });
    };
    let install_ca = move |_| {
        busy.set(true);
        spawn_local(async move {
            match tauri::install_server_ca(Some(&url.get_untracked())).await {
                Ok(()) => run_test().await,
                Err(e) => status.set(Some((false, e.message))),
            }
            busy.set(false);
        });
    };
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        spawn_local(async move {
            let before = ctx.server.get_untracked();
            match tauri::save_server_url(&url.get_untracked()).await {
                Ok(saved) => {
                    // Anderer Server: nichts vom bisherigen Nutzer stehen lassen.
                    if saved != before {
                        ctx.reset_session();
                    }
                    start(ctx).await;
                }
                Err(e) => status.set(Some((false, e.message))),
            }
            busy.set(false);
        });
    };
    let cancel = move |_| {
        ctx.screen.set(if ctx.user.get_untracked().is_some() {
            Screen::Main
        } else {
            Screen::Login
        });
    };

    view! {
        <div class="center"><form class="card auth" on:submit=save>
            <Brand/>
            <h1>"Server einrichten"</h1>
            <p class="muted">"Adresse des GaLa-AI-Servers im Firmennetz, z. B. https://gala-coordinator."</p>
            <label class="field">
                <span class="field-label">"Server-Adresse"</span>
                <input type="url" autofocus prop:value=move || url.get()
                    on:input:target=move |ev| url.set(ev.target().value())/>
            </label>
            {move || status.get().map(|(ok, text)| view! { <div class="msg" class:ok=ok class:err=!ok>{text}</div> })}
            {move || cert.get().then(|| view! {
                <p class="muted small">"Windows fragt gleich nach. Der angezeigte Fingerabdruck (SHA-1) muss mit dem auf der Startseite des Servers übereinstimmen."</p>
                <button class="btn secondary block" type="button" disabled=move || busy.get() on:click=install_ca>
                    <Icon icon=Ic::Download size=16/>"Server-Zertifikat installieren"
                </button>
            })}
            <div class="row">
                <button class="btn" type="submit" disabled=move || busy.get() || url.get().trim().is_empty()>"Speichern und weiter"</button>
                <button class="btn secondary" type="button" disabled=move || busy.get() on:click=test>"Verbindung testen"</button>
                {can_cancel.then(|| view! { <button class="btn ghost" type="button" on:click=cancel>"Abbrechen"</button> })}
                {move || busy.get().then(|| view! { <span class="spinner"></span> })}
            </div>
        </form></div>
    }
}

#[component]
pub fn LoginScreen() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let username = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let caps = RwSignal::new(false);

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if busy.get_untracked()
            || username.get_untracked().trim().is_empty()
            || password.get_untracked().is_empty()
        {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match tauri::login(&username.get_untracked(), &password.get_untracked()).await {
                Ok(user) => {
                    password.set(String::new());
                    ctx.notice.set(None);
                    // Anderer Nutzer als zuvor: dessen Verlauf und Seite nicht übernehmen.
                    let same = ctx.user.get_untracked().is_some_and(|u| u.id == user.id);
                    if !same {
                        ctx.reset_session();
                    }
                    ctx.user.set(Some(user));
                    ctx.screen.set(Screen::Main);
                }
                // Kein `handle_error`: ein 401 hier heißt „Passwort falsch“, nicht „Sitzung abgelaufen“.
                Err(e) => {
                    if e.code == "maintenance" {
                        ctx.handle_error(&e);
                    }
                    error.set(Some(e.message));
                }
            }
            busy.set(false);
        });
    };
    let caps_check = move |ev: leptos::ev::KeyboardEvent| {
        caps.set(ev.get_modifier_state("CapsLock"));
    };

    view! {
        <div class="center"><form class="card auth" on:submit=submit>
            <Brand/>
            <h1>"Anmelden"</h1>
            <p class="muted small">{move || ctx.server.get()}</p>
            {move || ctx.notice.get().map(|n| view! { <div class="msg warn">{n}</div> })}
            {move || error.get().map(|e| view! { <div class="msg err">{e}</div> })}
            <label class="field">
                <span class="field-label">"Benutzername"</span>
                <input type="text" autocomplete="username" autofocus prop:value=move || username.get()
                    on:input:target=move |ev| username.set(ev.target().value())/>
            </label>
            <label class="field">
                <span class="field-label">"Passwort"</span>
                <input type="password" autocomplete="current-password" prop:value=move || password.get()
                    on:keyup=caps_check
                    on:input:target=move |ev| password.set(ev.target().value())/>
                {move || caps.get().then(|| view! { <span class="field-hint warn-text">"Feststelltaste ist aktiv."</span> })}
            </label>
            <button class="btn block lg" type="submit"
                disabled=move || busy.get() || username.get().trim().is_empty() || password.get().is_empty()>
                {move || if busy.get() { "Anmeldung läuft …" } else { "Anmelden" }}
            </button>
            <div class="row" style="justify-content:center;margin-top:1rem">
                <button class="link small" type="button" on:click=move |_| ctx.screen.set(Screen::Setup)>
                    "Anderen Server wählen"
                </button>
            </div>
        </form></div>
    }
}

#[component]
pub fn MaintenanceScreen() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let message = move || {
        ctx.maintenance()
            .and_then(|m| m.message)
            .unwrap_or_else(|| "Der Server wird gerade gewartet.".to_owned())
    };
    view! {
        <div class="center"><div class="card auth lock">
            <div class="lock-icon"><Icon icon=Ic::Clock size=26/></div>
            <h1>"Wartungsarbeiten"</h1>
            <p>{message}</p>
            <p class="muted small">"Die App entsperrt sich automatisch, sobald die Wartung beendet ist."</p>
            <span class="spinner"></span>
        </div></div>
    }
}

#[component]
pub fn ForceUpdateScreen() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let min = move || {
        ctx.health
            .get()
            .and_then(|h| h.min_client_version)
            .unwrap_or_default()
    };
    view! {
        <div class="center"><div class="card auth wide">
            <Brand/>
            <h1>"Update erforderlich"</h1>
            <p>
                {move || format!("Der Server benötigt mindestens Version {}. Installiert ist {}.", min(), ctx.version.get())}
            </p>
            <UpdatePanel auto_check=true/>
        </div></div>
    }
}

#[component]
pub fn UnreachableScreen() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let install_ca = move |_| {
        spawn_local(async move {
            match tauri::install_server_ca(None).await {
                Ok(()) => start(ctx).await,
                Err(e) => ctx.fatal.set(e),
            }
        });
    };
    view! {
        <div class="center"><div class="card auth">
            <Brand/>
            <h1>"Server nicht erreichbar"</h1>
            <div class="msg err">{move || ctx.fatal.get().message}</div>
            {move || (ctx.fatal.get().code == "untrusted_cert").then(|| view! {
                <p class="muted small">"Windows fragt gleich nach. Der angezeigte Fingerabdruck (SHA-1) muss mit dem auf der Startseite des Servers übereinstimmen."</p>
                <div class="row">
                    <button class="btn" on:click=install_ca>"Server-Zertifikat installieren"</button>
                </div>
            })}
            <div class="row">
                <button class="btn" on:click=move |_| { spawn_local(start(ctx)); }><Icon icon=Ic::Refresh size=16/>"Erneut versuchen"</button>
                <button class="btn secondary" on:click=move |_| ctx.screen.set(Screen::Setup)>"Server ändern"</button>
            </div>
        </div></div>
    }
}
