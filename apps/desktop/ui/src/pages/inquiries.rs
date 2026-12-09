//! Preisanfragen: Liste mit Status, Detailseite mit Positionen, Versand (Mail oder von Hand),
//! Antworten der Lieferanten (Upload, IMAP) und den ausgelesenen Preisen zum Prüfen und
//! Bestätigen.

use api_types::client::{
    Inquiry, InquiryDetail, InquiryItem, InquiryReply, InquiryStatus, InquiryUpdate, JobState,
    ReplyUpload, SupplierPrice, SupplierPriceInput, SupplierPriceStatus,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::NaiveDate;
use leptos::prelude::*;
use leptos::task::spawn_local;
use lv_model::Decimal;
use uuid::Uuid;

use crate::api;
use crate::components::{
    Badge, EmptyState, Ic, Icon, KeyValues, LoadError, PageHeader, Skeleton, TextArea, Tone,
    copy_to_clipboard,
};
use crate::fmt;
use crate::state::{Ctx, Route};
use crate::tauri::{self, Res};

/// Hochgeladene Antwort-Dateien (wie `MAX_FILE` im Coordinator).
const MAX_FILE: u64 = 25 * 1024 * 1024;

pub fn status_tone(s: InquiryStatus) -> Tone {
    match s {
        InquiryStatus::Entwurf => Tone::Neutral,
        InquiryStatus::Versendet => Tone::Info,
        InquiryStatus::Beantwortet => Tone::Accent,
        InquiryStatus::Erledigt => Tone::Ok,
    }
}

pub async fn inquiries(lv: Option<Uuid>, status: Option<InquiryStatus>) -> Res<Vec<Inquiry>> {
    let q = api::query(&[
        ("lv_id", lv.map(|l| l.to_string()).unwrap_or_default()),
        (
            "status",
            status.map(|s| s.as_str().to_string()).unwrap_or_default(),
        ),
    ]);
    api::get(&format!("/inquiries{q}")).await
}

/// Lädt eine Datei der API in den Download-Ordner und meldet den Pfad.
pub fn download(ctx: Ctx, path: String) {
    spawn_local(async move {
        match tauri::download_file(&path).await {
            Ok(p) => ctx.ok(format!("Gespeichert: {p}")),
            Err(e) => ctx.error(&e),
        }
    });
}

#[component]
pub fn InquiriesPage() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let status = RwSignal::new(None::<InquiryStatus>);
    let list = RwSignal::new(None::<Vec<Inquiry>>);
    let load_error = RwSignal::new(None::<String>);
    let load = move || {
        let s = status.get_untracked();
        spawn_local(async move {
            match inquiries(None, s).await {
                Ok(v) => {
                    list.try_set(Some(v));
                    load_error.try_set(None);
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    load_error.try_set(Some(e.message));
                }
            }
        });
    };
    Effect::new(move |_| {
        status.track();
        ctx.refresh.track();
        load();
    });
    let chip = move |s: Option<InquiryStatus>, label: &'static str| {
        let active = move || status.get() == s;
        view! {
            <button type="button" class="chip" class:active=active
                aria-pressed=move || if active() { "true" } else { "false" }
                on:click=move |_| status.set(s)>{label}</button>
        }
    };
    let subtitle = Signal::derive(move || {
        list.with(|l| l.as_ref().map(Vec::len))
            .map(|n| match n {
                1 => "1 Anfrage".to_string(),
                n => format!("{n} Anfragen"),
            })
            .unwrap_or_default()
    });

    view! {
        <div class="page">
            <PageHeader title="Preisanfragen".to_string() subtitle=subtitle/>
            <div class="chips buy-chips" role="group" aria-label="Status">
                {chip(None, "Alle")}
                {InquiryStatus::ALL.iter().map(|s| chip(Some(*s), s.label())).collect_view()}
            </div>
            {move || load_error.get().map(|m| view! { <LoadError message=m on_retry=Callback::new(move |_| load())/> })}
            {move || match list.get() {
                None if load_error.with(Option::is_some) => ().into_any(),
                None => view! { <div class="table-wrap"><Skeleton/></div> }.into_any(),
                Some(l) if l.is_empty() => view! {
                    <div class="card">
                        <EmptyState icon=Ic::Mail title="Keine Preisanfragen"
                            text="Anfragen entstehen im Angebot unter „Material“: Bedarf auslesen, dann „Anfragen erstellen“."/>
                    </div>
                }.into_any(),
                Some(l) => view! {
                    <div class="table-wrap">
                        <table class="data">
                            <thead><tr>
                                <th>"Nr"</th><th>"Lieferant"</th><th>"Angebot"</th><th>"Status"</th>
                                <th class="num">"Positionen"</th><th class="num">"Antworten"</th><th>"Antwort bis"</th>
                            </tr></thead>
                            <tbody>
                                {l.into_iter().map(|i| {
                                    let id = i.id;
                                    let open = move || ctx.go(Route::Inquiry(id));
                                    view! {
                                        <tr class="click" tabindex="0" on:click=move |_| open()
                                            on:keydown=move |e| if e.key() == "Enter" { open() }>
                                            <td class="mono nowrap">{i.nr.clone()}</td>
                                            <td>{i.supplier.name.clone()}</td>
                                            <td>{i.lv.as_ref().map(|l| l.name.clone()).unwrap_or_else(|| "–".into())}</td>
                                            <td><Badge tone=status_tone(i.status) label=i.status.label()/></td>
                                            <td class="num">{i.item_count}</td>
                                            <td class="num">{i.reply_count}</td>
                                            <td>{i.reply_by.map(fmt::date).unwrap_or_else(|| "–".into())}</td>
                                        </tr>
                                    }
                                }).collect_view()}
                            </tbody>
                        </table>
                    </div>
                }.into_any(),
            }}
        </div>
    }
}

/// Bearbeitbare Zeile eines Lieferantenpreises.
#[derive(Clone, Copy)]
struct PriceEdit {
    id: Option<Uuid>,
    status: SupplierPriceStatus,
    bezeichnung: RwSignal<String>,
    einheit: RwSignal<String>,
    ep: RwSignal<String>,
    mindestmenge: RwSignal<String>,
    gueltig_bis: RwSignal<Option<NaiveDate>>,
    hinweis: RwSignal<String>,
}

impl PriceEdit {
    fn of(p: &SupplierPrice) -> Self {
        Self {
            id: Some(p.id),
            status: p.status,
            bezeichnung: RwSignal::new(p.bezeichnung.clone()),
            einheit: RwSignal::new(p.einheit.clone()),
            ep: RwSignal::new(fmt::num(p.ep, 2)),
            mindestmenge: RwSignal::new(p.mindestmenge.map(|m| fmt::num(m, 0)).unwrap_or_default()),
            gueltig_bis: RwSignal::new(p.gueltig_bis),
            hinweis: RwSignal::new(p.hinweis.clone()),
        }
    }

    /// Weicht die Zeile vom Serverstand `p` ab, also von Hand geändert (Formate wie in `of`)?
    fn differs(&self, p: &SupplierPrice) -> bool {
        self.bezeichnung.get_untracked() != p.bezeichnung
            || self.einheit.get_untracked() != p.einheit
            || self.ep.get_untracked() != fmt::num(p.ep, 2)
            || self.mindestmenge.get_untracked()
                != p.mindestmenge.map(|m| fmt::num(m, 0)).unwrap_or_default()
            || self.gueltig_bis.get_untracked() != p.gueltig_bis
            || self.hinweis.get_untracked() != p.hinweis
    }

    /// Neue Zeile, vorbelegt mit einer angefragten Position.
    fn blank(item: Option<&InquiryItem>) -> Self {
        Self {
            id: None,
            status: SupplierPriceStatus::Vorschlag,
            bezeichnung: RwSignal::new(item.map(|i| i.bezeichnung.clone()).unwrap_or_default()),
            einheit: RwSignal::new(item.map(|i| i.einheit.clone()).unwrap_or_default()),
            ep: RwSignal::new(String::new()),
            mindestmenge: RwSignal::new(String::new()),
            gueltig_bis: RwSignal::new(None),
            hinweis: RwSignal::new(String::new()),
        }
    }

    fn input(&self, supplier_id: Uuid, inquiry_id: Uuid) -> Result<SupplierPriceInput, String> {
        let ep = fmt::parse_decimal(&self.ep.get_untracked())
            .filter(|d| *d > Decimal::ZERO)
            .ok_or("Bitte einen Einzelpreis größer 0 angeben.")?;
        let mm = self.mindestmenge.get_untracked();
        let mindestmenge = if mm.trim().is_empty() {
            None
        } else {
            Some(fmt::parse_decimal(&mm).ok_or("Mindestmenge ist keine Zahl.")?)
        };
        Ok(SupplierPriceInput {
            supplier_id,
            inquiry_id: Some(inquiry_id),
            bezeichnung: self.bezeichnung.get_untracked(),
            einheit: self.einheit.get_untracked(),
            ep,
            mindestmenge,
            gueltig_bis: self.gueltig_bis.get_untracked(),
            hinweis: self.hinweis.get_untracked(),
        })
    }
}

/// Zusammenführen statt ersetzen: von Hand geänderte Zeilen (gemessen am bisherigen
/// Serverstand `base`) bleiben mit dem neuen Status stehen, ebenso noch nicht gespeicherte
/// neue Zeilen; alles andere kommt aus `new`.
fn merge_prices(
    cur: &[PriceEdit],
    base: &[SupplierPrice],
    new: &[SupplierPrice],
) -> Vec<PriceEdit> {
    let mut v: Vec<PriceEdit> = new
        .iter()
        .map(|p| {
            cur.iter()
                .find(|e| e.id == Some(p.id) && base.iter().any(|b| b.id == p.id && e.differs(b)))
                .map(|e| PriceEdit {
                    status: p.status,
                    ..*e
                })
                .unwrap_or_else(|| PriceEdit::of(p))
        })
        .collect();
    v.extend(cur.iter().filter(|e| e.id.is_none()).copied());
    v
}

#[component]
pub fn InquiryPage(id: Uuid) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let detail = RwSignal::new(None::<InquiryDetail>);
    let load_error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let prices = RwSignal::new(Vec::<PriceEdit>::new());

    let apply = move |d: InquiryDetail| {
        // Seite inzwischen verlassen: weder Brotkrume noch Signale anfassen.
        if detail.is_disposed() {
            return;
        }
        ctx.crumb.set(Some(d.inquiry.nr.clone()));
        let merged = detail.with_untracked(|old| {
            let base = old
                .as_ref()
                .map(|o| o.prices.as_slice())
                .unwrap_or_default();
            prices.with_untracked(|cur| merge_prices(cur, base, &d.prices))
        });
        prices.set(merged);
        detail.set(Some(d));
    };
    // Einmal je Seite: Kinder, die mit `detail` neu entstehen, dürfen ihn nicht entsorgen.
    let on_detail = Callback::new(apply);
    let load = move || {
        spawn_local(async move {
            match api::get::<InquiryDetail>(&format!("/inquiries/{id}")).await {
                Ok(d) => {
                    load_error.try_set(None);
                    apply(d);
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    load_error.try_set(Some(e.message));
                }
            }
        });
    };
    load();
    // Solange Antworten ausgelesen werden: alle 5 s nachsehen.
    let alive = StoredValue::new(());
    spawn_local(async move {
        loop {
            gloo_timers::future::TimeoutFuture::new(5000).await;
            if alive.try_get_value().is_none() {
                break;
            }
            let pending = detail.with_untracked(|d| {
                d.as_ref().is_some_and(|d| {
                    d.replies
                        .iter()
                        .any(|r| matches!(r.parse_state, JobState::Wartet | JobState::Laeuft))
                })
            });
            if pending && let Ok(d) = api::get::<InquiryDetail>(&format!("/inquiries/{id}")).await {
                // Erst wenn alles ausgelesen ist, die Preistabelle neu aufbauen (neue
                // Vorschläge); bis dahin nur die Antworten, damit Eingaben stehen bleiben.
                let replies_done = d
                    .replies
                    .iter()
                    .all(|r| !matches!(r.parse_state, JobState::Wartet | JobState::Laeuft));
                if replies_done {
                    apply(d);
                } else {
                    // Nur bei einer Änderung melden, sonst baut die Seite alle 5 s neu auf.
                    detail.try_maybe_update(|old| match old {
                        Some(o) if o.replies != d.replies => {
                            o.replies = d.replies;
                            (true, ())
                        }
                        _ => (false, ()),
                    });
                }
            }
        }
    });

    // Aktionen, die die ganze Anfrage zurückliefern.
    let act = move |method: &'static str, path: String, done: &'static str| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let res: Res<InquiryDetail> = match method {
                "POST" => api::post(&path, &()).await,
                _ => api::get(&path).await,
            };
            busy.try_set(false);
            match res {
                Ok(d) => {
                    apply(d);
                    ctx.ok(done);
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let set_status = move |s: InquiryStatus| {
        let Some(i) = detail.get_untracked().map(|d| d.inquiry) else {
            return;
        };
        let body = InquiryUpdate {
            status: s,
            reply_by: i.reply_by,
            valid_until: i.valid_until,
            message: i.message,
        };
        spawn_local(async move {
            match api::put::<_, InquiryDetail>(&format!("/inquiries/{id}"), &body).await {
                Ok(d) => {
                    apply(d);
                    ctx.ok(format!("Status: {}", s.label()));
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let remove = move || {
        ctx.confirm(
            "Anfrage löschen?",
            "Die Anfrage, ihre Antworten und Anhänge werden gelöscht. Bestätigte Preise bleiben erhalten.",
            "Löschen",
            true,
            move || {
                spawn_local(async move {
                    match api::delete(&format!("/inquiries/{id}")).await {
                        Ok(()) => {
                            ctx.ok("Anfrage gelöscht");
                            ctx.go(Route::Inquiries);
                        }
                        Err(e) => ctx.error(&e),
                    }
                });
            },
        );
    };

    // Kopf (Anfrage, Versand) und Antworten folgen `detail`; Antwortformular und Preistabelle
    // entstehen nur beim ersten Laden, damit ihre Eingaben bei Änderungen stehen bleiben.
    let head = move || {
        let d = detail.get()?;
        let i = d.inquiry.clone();
        let sent = i.sent_at.map(|t| {
            format!(
                "{} ({})",
                fmt::datetime(t),
                if i.sent_via.as_deref() == Some("mail") {
                    format!("per Mail an {}", i.sent_to.clone().unwrap_or_default())
                } else {
                    "von Hand".to_string()
                }
            )
        });
        let kv = vec![
            ("Lieferant", i.supplier.name.clone()),
            ("E-Mail", i.supplier.email.clone()),
            (
                "Angebot",
                i.lv.as_ref().map(|l| l.name.clone()).unwrap_or_default(),
            ),
            ("Antwort bis", i.reply_by.map(fmt::date).unwrap_or_default()),
            (
                "Preise gültig bis",
                i.valid_until.map(fmt::date).unwrap_or_default(),
            ),
            ("Versendet", sent.unwrap_or_else(|| "noch nicht".into())),
        ];
        let lv = i.lv.clone();
        let mail = d.mail.clone();
        let (subject, text) = (mail.subject.clone(), mail.body.clone());
        let is_draft = i.status == InquiryStatus::Entwurf;
        Some(view! {
                <div class="card">
                    <div class="card-head"><h2>"Anfrage"</h2></div>
                    <div class="card-body">
                    <KeyValues items=kv/>
                    {lv.map(|l| view! {
                        <button class="btn ghost sm" on:click=move |_| ctx.go(Route::Offer(l.id))><Icon icon=Ic::File size=14/>"Zum Angebot"</button>
                    })}
                    <table class="data compact">
                        <thead><tr><th class="num">"Pos"</th><th class="num">"Menge"</th><th>"Einheit"</th><th>"Bezeichnung"</th></tr></thead>
                        <tbody>
                            {d.items.iter().enumerate().map(|(n, it)| view! {
                                <tr><td class="num">{n + 1}</td><td class="num">{fmt::num(it.menge, 0)}</td><td>{it.einheit.clone()}</td><td>{it.bezeichnung.clone()}</td></tr>
                            }).collect_view()}
                        </tbody>
                    </table>
                    </div>
                </div>
                <div class="card">
                    <div class="card-head"><h2>"Versand"</h2></div>
                    <div class="card-body">
                    {mail.reason.clone().map(|r| view! { <p class="small muted">{r}</p> })}
                    <div class="buy-mail">
                        <div class="buy-mail-row"><span class="faint">"An"</span><span>{if mail.to.is_empty() { "–".to_string() } else { mail.to.clone() }}</span></div>
                        <div class="buy-mail-row"><span class="faint">"Betreff"</span><span>{subject.clone()}</span>
                            <button class="icon-btn" title="Betreff kopieren" on:click=move |_| {
                                if copy_to_clipboard(&subject) { ctx.ok("Betreff kopiert") }
                            }><Icon icon=Ic::Copy size=14/></button>
                        </div>
                        <pre class="buy-mail-body">{text.clone()}</pre>
                    </div>
                    <div class="buy-actions">
                        <button class="btn secondary" on:click=move |_| download(ctx, format!("/inquiries/{id}/document"))>
                            <Icon icon=Ic::Download size=16/>"Excel herunterladen"
                        </button>
                        <button class="btn secondary" on:click=move |_| {
                            if copy_to_clipboard(&text) { ctx.ok("Mailtext kopiert") }
                        }><Icon icon=Ic::Copy size=16/>"Mailtext kopieren"</button>
                        {mail.can_send.then(|| view! {
                            <button class="btn" disabled=move || busy.get()
                                on:click=move |_| act("POST", format!("/inquiries/{id}/send"), "Anfrage per Mail verschickt")>
                                <Icon icon=Ic::Mail size=16/>"Per Mail senden"
                            </button>
                        })}
                        {is_draft.then(|| view! {
                            <button class="btn ghost" disabled=move || busy.get()
                                on:click=move |_| act("POST", format!("/inquiries/{id}/sent"), "Als versendet markiert")>
                                <Icon icon=Ic::Check size=16/>"Selbst versendet"
                            </button>
                        })}
                    </div>
                    </div>
                </div>
        })
    };
    // Eigenes Memo: Preisänderungen bauen die Antwortkarten nicht neu (aufgeklappter Text bleibt).
    let reply_list = Memo::new(move |_| {
        detail.with(|d| d.as_ref().map(|d| d.replies.clone()).unwrap_or_default())
    });
    let replies = move || {
        let r = reply_list.get();
        if r.is_empty() {
            view! { <p class="small muted">"Noch keine Antwort. Antworten per Mail kommen automatisch an, wenn der Abruf eingerichtet ist; sonst hier hochladen."</p> }.into_any()
        } else {
            r.into_iter()
                .map(|r| view! { <ReplyCard inquiry=id r on_change=on_detail/> })
                .collect_view()
                .into_any()
        }
    };
    let loaded = Memo::new(move |_| detail.with(Option::is_some));
    let body = move || {
        if !loaded.get() {
            return if load_error.with(Option::is_some) {
                ().into_any()
            } else {
                view! { <Skeleton/> }.into_any()
            };
        }
        let Some(supplier_id) =
            detail.with_untracked(|d| d.as_ref().map(|d| d.inquiry.supplier.id))
        else {
            return ().into_any();
        };
        // „Preis erfassen“: erste angefragte Position ohne Preiszeile vorbelegen.
        let add_price = move || {
            detail.with_untracked(|d| {
                let items = d.as_ref().map(|d| d.items.as_slice()).unwrap_or_default();
                prices.update(|p| {
                    let next = items.iter().find(|it| {
                        !p.iter()
                            .any(|x| x.bezeichnung.get_untracked() == it.bezeichnung)
                    });
                    p.push(PriceEdit::blank(next));
                });
            });
        };
        view! {
            <div class="buy-detail">
                {head}
                <div class="card span-2">
                    <div class="card-head"><h2>"Antworten"</h2></div>
                    <div class="card-body">
                    {replies}
                    <ReplyForm inquiry=id on_saved=on_detail/>
                    </div>
                </div>
                <div class="card span-2">
                    <div class="card-head">
                        <h2>"Preise"</h2>
                        <span class="grow"></span>
                        <button class="btn ghost sm" on:click=move |_| add_price()>
                            <Icon icon=Ic::Plus size=14/>"Preis erfassen"
                        </button>
                    </div>
                    <div class="card-body">
                    <p class="small muted">"Ausgelesene Preise sind Vorschläge. Erst bestätigte Preise erscheinen im Materialbedarf der Angebote."</p>
                    <PriceTable prices supplier_id inquiry=id on_change=Callback::new(move |_| load())/>
                    </div>
                </div>
            </div>
        }
        .into_any()
    };

    let title = Signal::derive(move || {
        detail.with(|d| {
            d.as_ref()
                .map(|d| format!("Anfrage {}", d.inquiry.nr))
                .unwrap_or_else(|| "Anfrage".into())
        })
    });
    let status = move || detail.with(|d| d.as_ref().map(|d| d.inquiry.status));
    // Wieder öffnen auf den Stand, den die Anfrage tatsächlich hat.
    let reopen = move || {
        let s = detail.with_untracked(|d| match d {
            Some(d) if !d.replies.is_empty() => InquiryStatus::Beantwortet,
            Some(d) if d.inquiry.sent_at.is_some() => InquiryStatus::Versendet,
            _ => InquiryStatus::Entwurf,
        });
        set_status(s);
    };
    view! {
        <div class="page">
            <PageHeader title=title>
                {move || status().map(|s| view! { <Badge tone=status_tone(s) label=s.label()/> })}
                {move || match status() {
                    Some(InquiryStatus::Erledigt) => view! {
                        <button class="btn ghost" on:click=move |_| reopen()>"Wieder öffnen"</button>
                    }.into_any(),
                    Some(_) => view! {
                        <button class="btn ghost" on:click=move |_| set_status(InquiryStatus::Erledigt)><Icon icon=Ic::Check size=16/>"Erledigt"</button>
                    }.into_any(),
                    None => ().into_any(),
                }}
                <button class="btn ghost danger" on:click=move |_| remove()><Icon icon=Ic::Trash size=16/>"Löschen"</button>
            </PageHeader>
            {move || load_error.get().map(|m| view! { <LoadError message=m on_retry=Callback::new(move |_| load())/> })}
            {body}
        </div>
    }
}

fn parse_badge(r: &InquiryReply) -> (Tone, String) {
    match r.parse_state {
        JobState::Wartet => (Tone::Neutral, "wartet aufs Auslesen".into()),
        JobState::Laeuft => (Tone::Info, "wird ausgelesen …".into()),
        JobState::Fertig => (Tone::Ok, "ausgelesen".into()),
        JobState::Fehler => (Tone::Danger, "nicht ausgelesen".into()),
    }
}

#[component]
fn ReplyCard(inquiry: Uuid, r: InquiryReply, on_change: Callback<InquiryDetail>) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let rid = r.id;
    let (tone, label) = parse_badge(&r);
    let open = RwSignal::new(false);
    let long = r.body.chars().count() > 400;
    let short: String = r.body.chars().take(400).collect();
    let full = r.body.clone();
    let reparse = move || {
        spawn_local(async move {
            match api::post::<_, InquiryDetail>(
                &format!("/inquiries/{inquiry}/replies/{rid}/parse"),
                &(),
            )
            .await
            {
                Ok(d) => {
                    on_change.try_run(d);
                    ctx.ok("Wird neu ausgelesen");
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let busy = matches!(r.parse_state, JobState::Wartet | JobState::Laeuft);
    view! {
        <div class="buy-reply">
            <div class="buy-reply-head">
                <Badge tone=Tone::Neutral label=if r.source == "mail" { "Mail" } else { "Upload" }/>
                <span class="cell-title">{if r.subject.is_empty() { "(ohne Betreff)".to_string() } else { r.subject.clone() }}</span>
                <span class="faint small">{format!("{} {}", r.from_addr, fmt::datetime(r.received_at)).trim().to_string()}</span>
                <span class="grow"></span>
                <Badge tone label/>
                {(!busy).then(|| view! {
                    <button class="btn ghost sm" title="Preise neu auslesen" on:click=move |_| reparse()><Icon icon=Ic::Refresh size=14/>"Neu auslesen"</button>
                })}
            </div>
            {r.parse_error.clone().map(|e| view! { <div class="msg err">{e}</div> })}
            {(!full.trim().is_empty()).then(|| view! {
                <pre class="buy-reply-body">{move || if open.get() || !long { full.clone() } else { format!("{short} …") }}</pre>
                {long.then(|| view! {
                    <button class="link small" on:click=move |_| open.update(|o| *o = !*o)>
                        {move || if open.get() { "Weniger anzeigen" } else { "Ganzen Text anzeigen" }}
                    </button>
                })}
            })}
            {(!r.files.is_empty()).then(|| view! {
                <div class="buy-files">
                    {r.files.iter().enumerate().map(|(n, f)| {
                        let path = format!("/inquiries/{inquiry}/replies/{rid}/files/{n}");
                        view! {
                            <button class="btn ghost sm" title="In den Download-Ordner speichern"
                                on:click=move |_| download(ctx, path.clone())>
                                <Icon icon=Ic::Download size=14/>{format!("{} ({} KB)", f.name, f.size.div_ceil(1024))}
                            </button>
                        }
                    }).collect_view()}
                </div>
            })}
        </div>
    }
}

#[component]
fn ReplyForm(inquiry: Uuid, on_saved: Callback<InquiryDetail>) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let text = RwSignal::new(String::new());
    let file = RwSignal::new(None::<(String, String)>);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let pick = move |f: web_sys::File| {
        let name = f.name();
        if f.size() as u64 > MAX_FILE {
            error.set(Some(format!("„{name}“ ist größer als 25 MB.")));
            return;
        }
        spawn_local(async move {
            match wasm_bindgen_futures::JsFuture::from(f.array_buffer()).await {
                Ok(buf) => {
                    let bytes = js_sys::Uint8Array::new(&buf).to_vec();
                    error.try_set(None);
                    file.try_set(Some((name, B64.encode(bytes))));
                }
                Err(_) => {
                    error.try_set(Some(format!("„{name}“ ließ sich nicht lesen.")));
                }
            }
        });
    };
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let (file_name, data_base64) = file.get_untracked().unzip();
        let body = ReplyUpload {
            file_name,
            data_base64,
            text: text.get_untracked(),
        };
        if body.file_name.is_none() && body.text.trim().is_empty() {
            error.set(Some(
                "Bitte eine Datei wählen oder den Text der Antwort einfügen.".into(),
            ));
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let res =
                api::post::<_, InquiryDetail>(&format!("/inquiries/{inquiry}/replies"), &body)
                    .await;
            busy.try_set(false);
            match res {
                Ok(d) => {
                    text.try_set(String::new());
                    file.try_set(None);
                    error.try_set(None);
                    on_saved.try_run(d);
                    ctx.ok("Antwort gespeichert, die Preise werden ausgelesen");
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    error.try_set(Some(e.message));
                }
            }
        });
    };
    view! {
        <form class="buy-reply-form" on:submit=submit>
            <h3>"Antwort von Hand erfassen"</h3>
            {move || error.get().map(|m| view! { <div class="msg err">{m}</div> })}
            <div class="buy-actions">
                <label class="btn secondary">
                    <Icon icon=Ic::Upload size=16/>"Datei wählen (PDF, Excel, Mail als .eml)"
                    <input type="file" class="hidden" accept=".pdf,.xlsx,.xlsm,.csv,.txt,.eml"
                        on:change=move |e| {
                            let el = event_target::<web_sys::HtmlInputElement>(&e);
                            let f = el.files().and_then(|f| f.get(0));
                            el.set_value("");
                            if let Some(f) = f { pick(f) }
                        }/>
                </label>
                {move || file.get().map(|(n, _)| view! {
                    <span class="small">{n}</span>
                    <button type="button" class="icon-btn" title="Datei entfernen" on:click=move |_| file.set(None)><Icon icon=Ic::X size=14/></button>
                })}
            </div>
            <TextArea label="Text der Antwort (optional)" value=text rows=3 placeholder="z. B. Mailtext oder telefonisch genannte Preise"/>
            <button type="submit" class="btn" disabled=move || busy.get()><Icon icon=Ic::Check size=16/>"Antwort speichern"</button>
        </form>
    }
}

#[component]
fn PriceTable(
    prices: RwSignal<Vec<PriceEdit>>,
    supplier_id: Uuid,
    inquiry: Uuid,
    on_change: Callback<()>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let busy = RwSignal::new(false);
    let save = move |p: PriceEdit| {
        if busy.get_untracked() {
            return;
        }
        let input = match p.input(supplier_id, inquiry) {
            Ok(i) => i,
            Err(m) => {
                ctx.toast(crate::state::ToastKind::Error, m);
                return;
            }
        };
        busy.set(true);
        spawn_local(async move {
            let res: Res<SupplierPrice> = match p.id {
                Some(id) => api::put(&format!("/supplier-prices/{id}"), &input).await,
                None => api::post("/supplier-prices", &input).await,
            };
            busy.try_set(false);
            match res {
                Ok(saved) => {
                    // Neue Zeile ist ab jetzt die gespeicherte: kein zweites POST, und
                    // nach dem Neuladen steht sie nicht doppelt da.
                    if p.id.is_none() {
                        prices.try_update(|v| {
                            if let Some(x) = v.iter_mut().find(|x| x.ep == p.ep) {
                                x.id = Some(saved.id);
                            }
                        });
                    }
                    ctx.ok("Preis bestätigt");
                    on_change.try_run(());
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let remove = move |idx: usize, p: PriceEdit| match p.id {
        None => prices.update(|v| {
            v.remove(idx);
        }),
        Some(id) => spawn_local(async move {
            match api::delete(&format!("/supplier-prices/{id}")).await {
                Ok(()) => {
                    ctx.ok("Preis gelöscht");
                    on_change.try_run(());
                }
                Err(e) => ctx.error(&e),
            }
        }),
    };
    view! {
        {move || if prices.with(Vec::is_empty) {
            view! { <p class="small muted">"Noch keine Preise."</p> }.into_any()
        } else {
            view! {
                <div class="table-wrap">
                    <table class="data compact buy-prices">
                        <thead><tr>
                            <th>"Bezeichnung"</th><th>"Einheit"</th><th class="num">"EP netto"</th>
                            <th class="num">"Mindestmenge"</th><th>"Gültig bis"</th><th>"Hinweis"</th><th>"Status"</th><th></th>
                        </tr></thead>
                        <tbody>
                            {prices.get().into_iter().enumerate().map(|(idx, p)| {
                                let confirmed = p.status == SupplierPriceStatus::Bestaetigt;
                                view! {
                                    <tr>
                                        <td><input class="cell-input wide" prop:value=move || p.bezeichnung.get() on:input=move |e| p.bezeichnung.set(event_target_value(&e))/></td>
                                        <td><input class="cell-input short" prop:value=move || p.einheit.get() on:input=move |e| p.einheit.set(event_target_value(&e))/></td>
                                        <td class="num"><input class="cell-input num" inputmode="decimal" prop:value=move || p.ep.get() on:input=move |e| p.ep.set(event_target_value(&e))/></td>
                                        <td class="num"><input class="cell-input num" inputmode="decimal" prop:value=move || p.mindestmenge.get() on:input=move |e| p.mindestmenge.set(event_target_value(&e))/></td>
                                        <td><input type="date" class="cell-input"
                                            prop:value=move || p.gueltig_bis.get().map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default()
                                            on:change=move |e| p.gueltig_bis.set(NaiveDate::parse_from_str(&event_target_value(&e), "%Y-%m-%d").ok())/></td>
                                        <td><input class="cell-input wide" prop:value=move || p.hinweis.get() on:input=move |e| p.hinweis.set(event_target_value(&e))/></td>
                                        <td>{if confirmed {
                                            view! { <Badge tone=Tone::Ok label="bestätigt"/> }.into_any()
                                        } else {
                                            view! { <Badge tone=Tone::Warn label="prüfen"/> }.into_any()
                                        }}</td>
                                        <td class="actions">
                                            <button class="btn sm" disabled=move || busy.get() on:click=move |_| save(p)>
                                                <Icon icon=Ic::Check size=14/>{if confirmed { "Speichern" } else { "Bestätigen" }}
                                            </button>
                                            <button class="icon-btn" title="Löschen" on:click=move |_| remove(idx, p)><Icon icon=Ic::Trash size=14/></button>
                                        </td>
                                    </tr>
                                }
                            }).collect_view()}
                        </tbody>
                    </table>
                </div>
            }.into_any()
        }}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use api_types::client::SupplierRef;
    use chrono::{DateTime, Utc};

    fn sp(n: u128, bez: &str, ep: &str, status: SupplierPriceStatus) -> SupplierPrice {
        SupplierPrice {
            id: Uuid::from_u128(n),
            supplier: SupplierRef {
                id: Uuid::nil(),
                name: String::new(),
                email: String::new(),
            },
            inquiry_id: None,
            inquiry_nr: None,
            bezeichnung: bez.into(),
            einheit: "t".into(),
            ep: ep.parse().unwrap(),
            mindestmenge: None,
            gueltig_bis: None,
            hinweis: String::new(),
            status,
            created_at: DateTime::<Utc>::default(),
            similarity: 0.0,
        }
    }

    #[test]
    fn merge_keeps_local_edits_and_new_rows() {
        use SupplierPriceStatus::{Bestaetigt, Vorschlag};
        let base = [
            sp(1, "Schotter", "10", Vorschlag),
            sp(2, "Splitt", "20", Vorschlag),
            sp(3, "Sand", "30", Vorschlag),
        ];
        let mut cur: Vec<PriceEdit> = base.iter().map(PriceEdit::of).collect();
        cur[0].ep.set("12,50".into());
        cur.push(PriceEdit::blank(None));
        // Gerade per POST gespeichert: id lokal gesetzt, im alten Serverstand fehlt sie.
        cur.push(PriceEdit::of(&sp(9, "Mutterboden lokal", "15", Vorschlag)));
        let new = [
            sp(1, "Schotter", "10", Bestaetigt),
            sp(2, "Splitt", "22", Vorschlag),
            sp(4, "Kies", "40", Vorschlag),
            sp(9, "Mutterboden", "15", Bestaetigt),
        ];

        let v = merge_prices(&cur, &base, &new);

        let ids: Vec<_> = v.iter().map(|e| e.id).collect();
        let id = |n| Some(Uuid::from_u128(n));
        assert_eq!(ids, [id(1), id(2), id(4), id(9), None]);
        // Von Hand geändert: Eingabe bleibt, Status kommt vom Server.
        assert_eq!(v[0].ep.get_untracked(), "12,50");
        assert_eq!(v[0].status, Bestaetigt);
        // Unberührt: Serverwert.
        assert_eq!(v[1].ep.get_untracked(), fmt::num(new[1].ep, 2));
        assert_eq!(v[2].bezeichnung.get_untracked(), "Kies");
        // Nach POST: Serverzeile ersetzt die lokale, kein Doppel.
        assert_eq!(v[3].bezeichnung.get_untracked(), "Mutterboden");
        assert_eq!(v[3].status, Bestaetigt);
    }
}
