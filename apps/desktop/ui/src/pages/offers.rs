//! Angebote: Liste mit Status-Filter, Suche und Sortierung, Import von GAEB-Dateien
//! (Knopf oder Ziehen und Ablegen), Duplizieren und Löschen.

use std::cmp::Reverse;
use std::sync::Arc;

use api_types::client::{LvDuplicateRequest, LvStatus, LvSummary, Project, offer_totals};
use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use lv_model::Decimal;
use uuid::Uuid;
use wasm_bindgen::JsValue;

use crate::api;
use crate::components::{
    CheckField, DueBadge, EmptyState, Ic, Icon, LoadError, LvStatusBadge, Modal, PageHeader,
    SearchBox, SelectField, Skeleton, TextField,
};
use crate::fmt;
use crate::state::{Ctx, Intent, Route, ToastKind, storage_get, storage_set};
use crate::tauri;

/// Wie der Server (`MAX_FILE` im Coordinator): größere Dateien lehnt er ohnehin ab.
const MAX_FILE: u64 = 30 * 1024 * 1024;
const ACCEPT: &str = ".x81,.x82,.x83,.x84,.x85,.x86,.d81,.d82,.d83,.d84,.d85,.d86,.xml";
const FORMATS: &str = "X81–X86 oder D81–D86 (GAEB DA XML oder GAEB 90)";
/// Mehr Zeilen machen die Tabelle beim Tippen träge; darüber hilft nur Eingrenzen.
const MAX_ROWS: usize = 300;

// --- Filter, Suche, Sortierung ---------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Filter {
    Open,
    Is(LvStatus),
    All,
}

impl Filter {
    const ALL: [Filter; 7] = [
        Filter::Open,
        Filter::Is(LvStatus::Entwurf),
        Filter::Is(LvStatus::Abgegeben),
        Filter::Is(LvStatus::Beauftragt),
        Filter::Is(LvStatus::Verloren),
        Filter::Is(LvStatus::Zurueckgezogen),
        Filter::All,
    ];

    fn label(self) -> &'static str {
        match self {
            Filter::Open => "Alle offen",
            Filter::Is(s) => s.label(),
            Filter::All => "Alle",
        }
    }

    fn accepts(self, s: LvStatus) -> bool {
        match self {
            Filter::Open => s.is_open(),
            Filter::Is(x) => x == s,
            Filter::All => true,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Filter::Open => "open",
            Filter::Is(s) => s.as_str(),
            Filter::All => "all",
        }
    }

    fn from_key(k: &str) -> Option<Filter> {
        match k {
            "open" => Some(Filter::Open),
            "all" => Some(Filter::All),
            _ => LvStatus::parse(k).map(Filter::Is),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sort {
    Updated,
    Due,
    Total,
    Name,
}

impl Sort {
    const ALL: [(Sort, &'static str, &'static str); 4] = [
        (Sort::Updated, "updated", "Zuletzt geändert"),
        (Sort::Due, "due", "Abgabetermin"),
        (Sort::Total, "total", "Summe (größte zuerst)"),
        (Sort::Name, "name", "Name A–Z"),
    ];

    fn key(self) -> &'static str {
        Sort::ALL
            .iter()
            .find(|s| s.0 == self)
            .map_or("updated", |s| s.1)
    }

    fn from_key(k: &str) -> Option<Sort> {
        Sort::ALL.iter().find(|s| s.1 == k).map(|s| s.0)
    }
}

/// Angebotssumme netto nach Nachlass, kaufmännisch auf Cent (wie Server und Druck).
pub fn net_total(s: &LvSummary) -> Decimal {
    offer_totals(s.total, s.discount_pct, Decimal::ZERO).net_after_discount
}

fn words(q: &str) -> Vec<String> {
    q.split_whitespace().map(str::to_lowercase).collect()
}

/// Alle Suchwörter kommen in Name, Angebotsnummer, Datei, Projekt oder Kunde vor.
fn matches(s: &LvSummary, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let mut hay = format!(
        "{} {} {}",
        s.name,
        s.offer_nr.as_deref().unwrap_or_default(),
        s.file_name
    );
    if let Some(p) = &s.project {
        hay.push_str(&format!(
            " {} {} {}",
            p.nr,
            p.name,
            p.customer_name.as_deref().unwrap_or_default()
        ));
    }
    let hay = hay.to_lowercase();
    words.iter().all(|w| hay.contains(w.as_str()))
}

fn sort_rows(v: &mut [LvSummary], sort: Sort) {
    match sort {
        Sort::Updated => v.sort_by_key(|s| Reverse(s.updated_at)),
        // Offene mit Termin zuerst (nächster oben), dann offene ohne Termin, dann der Rest.
        Sort::Due => v.sort_by(|a, b| {
            let key = |s: &LvSummary| (!s.status.is_open(), s.due_at.is_none(), s.due_at);
            key(a).cmp(&key(b)).then(b.updated_at.cmp(&a.updated_at))
        }),
        Sort::Total => v.sort_by_cached_key(|s| Reverse(net_total(s))),
        Sort::Name => v.sort_by_cached_key(|s| s.name.to_lowercase()),
    }
}

fn visible(list: &[LvSummary], filter: Filter, q: &str, sort: Sort) -> Vec<LvSummary> {
    let words = words(q);
    let mut out: Vec<LvSummary> = list
        .iter()
        .filter(|s| filter.accepts(s.status) && matches(s, &words))
        .cloned()
        .collect();
    sort_rows(&mut out, sort);
    out
}

/// Anzahl je Filter-Chip (in der Reihenfolge von `Filter::ALL`), nach der Suche.
fn counts(list: &[LvSummary], q: &str) -> [usize; 7] {
    let words = words(q);
    let mut c = [0; 7];
    for s in list.iter().filter(|s| matches(s, &words)) {
        for (i, f) in Filter::ALL.iter().enumerate() {
            if f.accepts(s.status) {
                c[i] += 1;
            }
        }
    }
    c
}

/// Anzahl und Netto-Summe der offenen Angebote.
fn open_sum(rows: &[LvSummary]) -> (usize, Decimal) {
    rows.iter()
        .filter(|s| s.status.is_open())
        .fold((0, Decimal::ZERO), |(n, sum), s| {
            (n + 1, sum + net_total(s))
        })
}

fn priced_pct(priced: u32, positions: u32) -> u32 {
    if positions == 0 {
        0
    } else {
        (u64::from(priced.min(positions)) * 100 / u64::from(positions)) as u32
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Vorschlag für den Namen der Kopie, wie der Server ihn bei leerem Namen bildet.
fn copy_name(name: &str) -> String {
    let base: String = name.chars().take(190).collect();
    format!("{base} (Kopie)")
}

// --- Dateien ---------------------------------------------------------------------------------

/// Endung X81–X86, D81–D86 oder XML. Der Server erkennt das Format am Inhalt; die Prüfung
/// fängt nur offensichtliche Fehlgriffe (PDF, Excel) mit einer klaren Meldung ab.
fn is_gaeb_name(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    if ext == "xml" {
        return true;
    }
    matches!(ext.as_bytes(), [b'x' | b'd', b'8', b'1'..=b'6'])
}

fn size_label(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    } else {
        let tenths = (bytes * 10 + 512 * 1024) / (1024 * 1024);
        format!("{},{} MB", tenths / 10, tenths % 10)
    }
}

fn check_file(name: &str, size: u64) -> Result<(), String> {
    if !is_gaeb_name(name) {
        Err(format!(
            "„{name}“ ist keine GAEB-Datei. Möglich sind {FORMATS}."
        ))
    } else if size == 0 {
        Err(format!("„{name}“ ist leer."))
    } else if size > MAX_FILE {
        Err(format!(
            "„{name}“ ist {} groß; möglich sind höchstens {} MB.",
            size_label(size),
            MAX_FILE / 1024 / 1024
        ))
    } else {
        Ok(())
    }
}

/// Eingelesene Datei für den Import.
#[derive(Clone)]
struct Picked {
    name: String,
    size: u64,
    bytes: Arc<Vec<u8>>,
}

async fn read_file(file: web_sys::File) -> Result<Picked, String> {
    let name = file.name();
    let size = file.size() as u64;
    check_file(&name, size)?;
    let buf = wasm_bindgen_futures::JsFuture::from(file.array_buffer())
        .await
        .map_err(|_| format!("„{name}“ ließ sich nicht lesen."))?;
    Ok(Picked {
        name,
        size,
        bytes: Arc::new(js_sys::Uint8Array::new(&buf).to_vec()),
    })
}

/// Liest die Datei ein und legt sie in `picked`; Fehler landen in `err`.
fn pick_file(file: web_sys::File, picked: RwSignal<Option<Picked>>, err: RwSignal<Option<String>>) {
    spawn_local(async move {
        match read_file(file).await {
            Ok(p) => {
                err.try_set(None);
                picked.try_set(Some(p));
            }
            Err(m) => {
                err.try_set(Some(m));
            }
        }
    });
}

fn has_files(e: &web_sys::DragEvent) -> bool {
    e.data_transfer()
        .is_some_and(|dt| dt.types().includes(&JsValue::from_str("Files"), 0))
}

// --- Seite -----------------------------------------------------------------------------------

#[component]
pub fn OffersPage() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let items = RwSignal::new(None::<Result<Vec<LvSummary>, String>>);
    let filter = RwSignal::new(
        storage_get("offers.filter")
            .and_then(|k| Filter::from_key(&k))
            .unwrap_or(Filter::Open),
    );
    let sort = RwSignal::new(
        storage_get("offers.sort")
            .and_then(|k| Sort::from_key(&k))
            .unwrap_or(Sort::Updated),
    );
    let q = RwSignal::new(String::new());
    // SearchBox übernimmt `q` nur beim Einhängen; zum Leeren neu einhängen.
    let search_gen = RwSignal::new(0u32);

    let dup = RwSignal::new(None::<LvSummary>);
    // Some(Projekt-Vorbelegung) = Import-Dialog offen.
    let import = RwSignal::new(None::<Option<Uuid>>);
    let picked = RwSignal::new(None::<Picked>);
    let file_err = RwSignal::new(None::<String>);
    let import_busy = RwSignal::new(false);
    let dragging = RwSignal::new(false);

    let generation = StoredValue::new(0u64);
    let load = move || {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        spawn_local(async move {
            let r = api::lvs().await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
            match r {
                Ok(list) => {
                    items.try_set(Some(Ok(list)));
                }
                Err(e) => {
                    // Liste schon da: stehen lassen und nur melden.
                    let had = items
                        .try_with_untracked(|i| matches!(i, Some(Ok(_))))
                        .unwrap_or(false);
                    if had {
                        ctx.error(&e);
                    } else {
                        ctx.handle_error(&e);
                        items.try_set(Some(Err(e.message)));
                    }
                }
            }
        });
    };
    Effect::new(move |_| {
        ctx.refresh.track();
        load();
    });

    let open_import = move |project: Option<Uuid>| {
        picked.set(None);
        file_err.set(None);
        import.set(Some(project));
    };
    // Auch bei schon offener Seite (go_with setzt nur `intent`).
    Effect::new(move |_| {
        if let Some(Intent::ImportLv { project }) = ctx.intent.get() {
            ctx.intent.set(None);
            open_import(project);
        }
    });

    // Ziehen und Ablegen auf das ganze Fenster, solange die Seite offen ist. Ohne
    // preventDefault öffnet die WebView die Datei selbst und die App wäre weg.
    let drag_depth = StoredValue::new(0i32);
    let accepts_drop = move || {
        dup.get_untracked().is_none()
            && ctx.confirm_req.get_untracked().is_none()
            && !import_busy.get_untracked()
    };
    let h_enter = window_event_listener(ev::dragenter, move |e| {
        if has_files(&e) {
            drag_depth.update_value(|d| *d += 1);
            dragging.set(true);
        }
    });
    let h_leave = window_event_listener(ev::dragleave, move |e| {
        if !has_files(&e) {
            return;
        }
        drag_depth.update_value(|d| *d -= 1);
        if drag_depth.get_value() <= 0 || e.related_target().is_none() {
            drag_depth.set_value(0);
            dragging.set(false);
        }
    });
    let h_over = window_event_listener(ev::dragover, move |e| {
        if !has_files(&e) {
            return;
        }
        e.prevent_default();
        if let Some(dt) = e.data_transfer() {
            dt.set_drop_effect(if accepts_drop() { "copy" } else { "none" });
        }
    });
    let h_drop = window_event_listener(ev::drop, move |e| {
        if !has_files(&e) {
            return;
        }
        e.prevent_default();
        drag_depth.set_value(0);
        dragging.set(false);
        if !accepts_drop() {
            return;
        }
        let Some(files) = e.data_transfer().and_then(|dt| dt.files()) else {
            return;
        };
        let Some(file) = files.get(0) else {
            return;
        };
        if files.length() > 1 {
            ctx.info("Es wird nur die erste Datei importiert.");
        }
        let open = import.get_untracked().is_some();
        if let Err(m) = check_file(&file.name(), file.size() as u64) {
            if open {
                file_err.set(Some(m));
            } else {
                ctx.toast(ToastKind::Error, m);
            }
            return;
        }
        if !open {
            import.set(Some(None));
        }
        pick_file(file, picked, file_err);
    });
    on_cleanup(move || {
        h_enter.remove();
        h_leave.remove();
        h_over.remove();
        h_drop.remove();
    });

    let set_filter = move |f: Filter| {
        filter.set(f);
        storage_set("offers.filter", f.key());
    };
    let reset_filters = move || {
        q.set(String::new());
        search_gen.update(|g| *g += 1);
        set_filter(Filter::All);
    };

    let on_dup = Callback::new(move |s: LvSummary| dup.set(Some(s)));
    let on_del = Callback::new(move |s: LvSummary| {
        let id = s.id;
        ctx.confirm(
            "Angebot löschen",
            format!(
                "„{}“ wird endgültig gelöscht, mit allen Preisen und den Wiedervorlagen zu diesem Angebot. Das lässt sich nicht rückgängig machen.",
                s.name
            ),
            "Endgültig löschen",
            true,
            move || {
                spawn_local(async move {
                    match tauri::lv_delete(&id.to_string()).await {
                        Ok(()) => {
                            items.try_update(|i| {
                                if let Some(Ok(l)) = i {
                                    l.retain(|x| x.id != id);
                                }
                            });
                            ctx.ok("Angebot gelöscht.");
                            // Wiedervorlagen sind mit weg (Abzeichen in der Seitenleiste).
                            ctx.bump();
                        }
                        Err(e) => {
                            ctx.error(&e);
                            if e.code == "not_found" {
                                load();
                            }
                        }
                    }
                });
            },
        );
    });

    // Nur der Zustand, nicht die Liste: sonst baute jedes Neuladen Werkzeugleiste und
    // Suchfeld neu auf (Fokus weg).
    #[derive(Clone, PartialEq)]
    enum Phase {
        Loading,
        Failed(String),
        Empty,
        List,
    }
    let phase = Memo::new(move |_| {
        items.with(|i| match i {
            None => Phase::Loading,
            Some(Err(m)) => Phase::Failed(m.clone()),
            Some(Ok(l)) if l.is_empty() => Phase::Empty,
            Some(Ok(_)) => Phase::List,
        })
    });
    let rows = Memo::new(move |_| {
        let (f, s) = (filter.get(), sort.get());
        q.with(|q| {
            items.with(|i| match i {
                Some(Ok(l)) => visible(l, f, q, s),
                _ => Vec::new(),
            })
        })
    });
    let chip_counts = Memo::new(move |_| {
        q.with(|q| {
            items.with(|i| match i {
                Some(Ok(l)) => counts(l, q),
                _ => [0; 7],
            })
        })
    });
    let no_rows = Memo::new(move |_| rows.with(Vec::is_empty));
    let foot = Memo::new(move |_| rows.with(|r| (r.len(), open_sum(r))));

    let subtitle = Signal::derive(move || {
        items.with(|i| match i {
            Some(Ok(l)) => {
                let open = l.iter().filter(|s| s.status.is_open()).count();
                format!("{} · {} offen", count(l.len(), "Angebot", "Angebote"), open)
            }
            _ => "Leistungsverzeichnisse importieren, bepreisen und abgeben".into(),
        })
    });

    let toolbar = move || {
        view! {
            <div class="toolbar offers-toolbar">
                <div class="chips" role="group" aria-label="Nach Status filtern">
                    {Filter::ALL.iter().enumerate().map(|(i, &f)| view! {
                        <button class="chip" class:active=move || filter.get() == f
                            aria-pressed=move || (filter.get() == f).to_string()
                            on:click=move |_| set_filter(f)>
                            {f.label()}
                            <span class="count">{move || chip_counts.with(|c| c[i])}</span>
                        </button>
                    }).collect_view()}
                </div>
                <div class="right row nowrap">
                    {move || {
                        search_gen.track();
                        view! { <SearchBox value=q placeholder="Name, Angebotsnr., Projekt, Kunde, Datei …"/> }
                    }}
                    <select class="offers-sort" aria-label="Sortierung" title="Sortierung"
                        prop:value=move || sort.get().key()
                        on:change=move |e| {
                            if let Some(s) = Sort::from_key(&event_target_value(&e)) {
                                sort.set(s);
                                storage_set("offers.sort", s.key());
                            }
                        }>
                        {Sort::ALL.iter().map(|&(s, k, l)| view! {
                            <option value=k selected=sort.get_untracked() == s>{l}</option>
                        }).collect_view()}
                    </select>
                </div>
            </div>
        }
    };

    let table = move || {
        view! {
            <div class="table-wrap">
                <table class="data offers-table">
                    <thead><tr>
                        <th>"Angebot"</th>
                        <th>"Projekt / Kunde"</th>
                        <th>"Status"</th>
                        <th>"Abgabe"</th>
                        <th>"Bepreisung"</th>
                        <th class="num">"Summe netto"</th>
                        <th>"Geändert"</th>
                        <th><span class="hidden">"Aktionen"</span></th>
                    </tr></thead>
                    <tbody>
                        {move || rows.with(|r| {
                            let more = r.len().saturating_sub(MAX_ROWS);
                            view! {
                                {r.iter().take(MAX_ROWS).cloned().map(|s| view! { <OfferRow s on_dup on_del/> }).collect_view()}
                                {(more > 0).then(|| view! {
                                    <tr class="offers-more"><td colspan="8" class="faint small">
                                        {format!("{} ausgeblendet. Bitte Suche oder Filter eingrenzen.", count(more, "weiteres Angebot", "weitere Angebote"))}
                                    </td></tr>
                                })}
                            }
                        })}
                    </tbody>
                    <tfoot><tr>
                        <td colspan="5">
                            <div class="offers-foot">
                                <span>{move || count(foot.get().0, "Angebot", "Angebote")}</span>
                                <span>{move || format!("Summe offene ({})", foot.get().1.0)}</span>
                            </div>
                        </td>
                        <td class="num">{move || fmt::money(foot.get().1.1)}</td>
                        <td colspan="2"></td>
                    </tr></tfoot>
                </table>
            </div>
        }
    };

    view! {
        <div class="page offers">
            <PageHeader title="Angebote".to_string() subtitle=subtitle>
                <button class="icon-btn" title="Neu laden" aria-label="Neu laden" on:click=move |_| load()>
                    <Icon icon=Ic::Refresh/>
                </button>
                <button class="btn" title="GAEB-Datei importieren (oder auf das Fenster ziehen)"
                    on:click=move |_| open_import(None)>
                    <Icon icon=Ic::Upload size=16/>"LV importieren"
                </button>
            </PageHeader>
            {move || match phase.get() {
                Phase::Loading => view! { <div class="table-wrap"><Skeleton rows=8/></div> }.into_any(),
                Phase::Failed(m) => view! {
                    <LoadError message=m on_retry=Callback::new(move |_| { items.set(None); load(); })/>
                }.into_any(),
                Phase::Empty => view! {
                    <div class="card">
                        <EmptyState icon=Ic::Upload title="Noch keine Angebote"
                            text="Importieren Sie eine Ausschreibung als GAEB-Datei (z. B. X83 oder D83) oder ziehen Sie die Datei einfach auf dieses Fenster.">
                            <button class="btn" on:click=move |_| open_import(None)>
                                <Icon icon=Ic::Upload size=16/>"LV importieren"
                            </button>
                        </EmptyState>
                    </div>
                }.into_any(),
                Phase::List => view! {
                    {toolbar}
                    {move || if no_rows.get() {
                        let text = if q.with(|q| q.trim().is_empty()) {
                            "In dieser Ansicht gibt es keine Angebote.".to_string()
                        } else {
                            format!("Für „{}“ wurde nichts gefunden.", q.get_untracked().trim())
                        };
                        view! {
                            <div class="card">
                                <EmptyState icon=Ic::Search title="Keine passenden Angebote" text=text>
                                    <button class="btn secondary" on:click=move |_| reset_filters()>"Alle Angebote zeigen"</button>
                                </EmptyState>
                            </div>
                        }.into_any()
                    } else {
                        table().into_any()
                    }}
                }.into_any(),
            }}
            {move || (dragging.get() && import.with(Option::is_none) && dup.with(Option::is_none)).then(|| view! {
                <div class="offers-drop" aria-hidden="true">
                    <div class="offers-drop-box">
                        <Icon icon=Ic::Upload size=32/>
                        <span>"Loslassen, um das LV zu importieren"</span>
                        <span class="faint small">{FORMATS}</span>
                    </div>
                </div>
            })}
            {move || dup.get().map(|s| view! {
                <DuplicateDialog src=s on_close=Callback::new(move |_| dup.set(None))/>
            })}
            {move || import.get().map(|project| view! {
                <ImportDialog project picked file_err busy=import_busy dragging
                    on_close=Callback::new(move |_| {
                        import.set(None);
                        picked.set(None);
                        file_err.set(None);
                    })/>
            })}
        </div>
    }
}

#[component]
fn OfferRow(
    s: LvSummary,
    on_dup: Callback<LvSummary>,
    on_del: Callback<LvSummary>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let id = s.id;
    let open = move || ctx.go(Route::Offer(id));
    let sub = [
        s.offer_nr.clone(),
        Some(s.format.clone()),
        Some(s.file_name.clone()),
    ]
    .into_iter()
    .flatten()
    .filter(|x| !x.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    // Termin nur, solange noch abzugeben ist; danach zählt das Abgabedatum.
    let due = match s.status {
        LvStatus::Entwurf => s
            .due_at
            .map(|d| view! { <DueBadge due=fmt::local(d).date()/> }.into_any()),
        LvStatus::Abgegeben => s.submitted_at.map(|d| {
            view! { <span class="faint small">{format!("abgegeben {}", fmt::date(fmt::local(d).date()))}</span> }
                .into_any()
        }),
        _ => None,
    }
    .unwrap_or_else(|| view! { <span class="faint">"–"</span> }.into_any());
    let project = match s.project.clone() {
        Some(p) => {
            let pid = p.id;
            view! {
                <button class="link ellipsis" title="Projekt öffnen"
                    on:click=move |e| { e.stop_propagation(); ctx.go(Route::Project(pid)); }>
                    {format!("{} {}", p.nr, p.name)}
                </button>
                <div class="cell-sub ellipsis">{p.customer_name.unwrap_or_default()}</div>
            }
            .into_any()
        }
        None => view! { <span class="faint">"Kein Projekt"</span> }.into_any(),
    };
    let pct = priced_pct(s.priced, s.positions);
    let pricing = if s.positions == 0 {
        view! { <span class="faint small">"keine Positionen"</span> }.into_any()
    } else {
        view! {
            <div class="offers-pricing" class:done=pct == 100
                title=format!("{} von {} Positionen bepreist", s.priced, s.positions)>
                <div class="meter"><div style=format!("width:{pct}%")></div></div>
                <span class="tiny muted num">{format!("{}/{}", s.priced, s.positions)}</span>
            </div>
        }
        .into_any()
    };
    let net = net_total(&s);
    let discount = (s.discount_pct > Decimal::ZERO).then(|| {
        view! { <div class="cell-sub">{format!("nach {} Nachlass", fmt::pct(s.discount_pct))}</div> }
    });
    let changed = fmt::relative(fmt::local(s.updated_at).date(), fmt::today());
    let changed_title = fmt::datetime(s.updated_at);
    let sub_title = sub.clone();
    let (dup_s, del_s) = (s.clone(), s.clone());
    view! {
        <tr class="click" tabindex="0"
            on:click=move |_| open()
            on:keydown=move |e| {
                // Nur die Zeile selbst; Enter auf den Knöpfen darin löst deren Klick aus.
                if e.key() == "Enter" && e.target() == e.current_target() {
                    e.prevent_default();
                    open();
                }
            }>
            <td class="offers-name">
                <div class="cell-title ellipsis" title=s.name.clone()>{s.name.clone()}</div>
                <div class="cell-sub ellipsis" title=sub_title>{sub}</div>
            </td>
            <td class="offers-project">{project}</td>
            <td><LvStatusBadge status=s.status/></td>
            <td class="nowrap">{due}</td>
            <td>{pricing}</td>
            <td class="num"><div class="strong">{fmt::money(net)}</div>{discount}</td>
            <td class="nowrap muted" title=changed_title>{changed}</td>
            <td class="actions">
                <button class="icon-btn" title="Duplizieren" aria-label="Duplizieren"
                    on:click=move |e| { e.stop_propagation(); on_dup.run(dup_s.clone()); }>
                    <Icon icon=Ic::Copy size=16/>
                </button>
                <button class="icon-btn offers-del" title="Löschen" aria-label="Löschen"
                    on:click=move |e| { e.stop_propagation(); on_del.run(del_s.clone()); }>
                    <Icon icon=Ic::Trash size=16/>
                </button>
            </td>
        </tr>
    }
}

// --- Duplizieren -----------------------------------------------------------------------------

#[component]
pub fn DuplicateDialog(src: LvSummary, on_close: Callback<()>) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let id = src.id;
    let name = RwSignal::new(copy_name(&src.name));
    let without = RwSignal::new(false);
    let busy = RwSignal::new(false);
    Effect::new(move |prev: Option<()>| {
        name.track();
        without.track();
        if prev.is_some() {
            ctx.dirty.set(true);
        }
    });
    on_cleanup(move || ctx.dirty.set(false));

    let close = Callback::new(move |_| {
        if !busy.get_untracked() {
            on_close.run(());
        }
    });
    let submit = move |e: ev::SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let n = name.get_untracked().trim().to_string();
        let req = LvDuplicateRequest {
            name: (!n.is_empty()).then_some(n),
            without_prices: without.get_untracked(),
        };
        spawn_local(async move {
            match api::lv_duplicate(id, &req).await {
                Ok(d) => {
                    ctx.ok(format!("Kopie „{}“ angelegt.", d.summary.name));
                    // Seite inzwischen verlassen: nicht zurückholen.
                    if busy.try_set(false).is_none() {
                        ctx.dirty.set(false);
                        ctx.go(Route::Offer(d.summary.id));
                    }
                }
                Err(e) => {
                    busy.try_set(false);
                    ctx.error(&e);
                }
            }
        });
    };

    view! {
        <Modal title="Angebot duplizieren".to_string() on_close=close>
            <form on:submit=submit>
                <p class="muted small">
                    "Die Kopie ist ein neuer Entwurf ohne Angebotsnummer und Abgabetermin. Projekt, Nachlass und Notizen werden übernommen."
                </p>
                <TextField label="Bezeichnung der Kopie" value=name maxlength=200 autofocus=true
                    hint="Leer lassen für „(Kopie)“ hinter dem bisherigen Namen."/>
                <CheckField label="Ohne Preise (alle Einheitspreise leer, z. B. für eine neue Ausschreibung)" value=without/>
                <div class="modal-foot inline">
                    <button type="button" class="btn ghost" on:click=move |_| close.run(())>"Abbrechen"</button>
                    <button type="submit" class="btn" disabled=move || busy.get()>
                        {move || if busy.get() {
                            view! { <span class="spinner"></span>"Wird kopiert …" }.into_any()
                        } else {
                            view! { <Icon icon=Ic::Copy size=16/>"Duplizieren" }.into_any()
                        }}
                    </button>
                </div>
            </form>
        </Modal>
    }
}

// --- Import ----------------------------------------------------------------------------------

#[derive(Clone)]
struct Imported {
    id: Uuid,
    name: String,
    positions: u32,
    warnings: Vec<String>,
}

fn project_label(p: &Project) -> String {
    let mut s = format!("{} · {}", p.nr, p.name);
    if let Some(c) = &p.customer {
        s.push_str(&format!(" – {}", c.name));
    }
    if p.archived {
        s.push_str(" (archiviert)");
    }
    s
}

#[component]
fn ImportDialog(
    project: Option<Uuid>,
    picked: RwSignal<Option<Picked>>,
    file_err: RwSignal<Option<String>>,
    busy: RwSignal<bool>,
    dragging: RwSignal<bool>,
    on_close: Callback<()>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let project_sel = RwSignal::new(project.map(|p| p.to_string()).unwrap_or_default());
    let projects = RwSignal::new(None::<Result<Vec<Project>, String>>);
    // (Meldung, technische Einzelheit)
    let error = RwSignal::new(None::<(String, Option<String>)>);
    let done = RwSignal::new(None::<Imported>);
    let input = NodeRef::<html::Input>::new();
    let open_btn = NodeRef::<html::Button>::new();

    // Vorbelegtes Projekt kann archiviert sein: dann archivierte mitladen.
    spawn_local(async move {
        let r = api::projects("", None, None, project.is_some()).await;
        projects.try_set(Some(r.map_err(|e| {
            ctx.handle_error(&e);
            e.message
        })));
    });
    let options = Signal::derive(move || {
        let mut o = vec![(String::new(), "Kein Projekt".to_string())];
        projects.with(|p| match p {
            Some(Ok(list)) => o.extend(list.iter().map(|p| (p.id.to_string(), project_label(p)))),
            None if !project_sel.with_untracked(String::is_empty) => {
                o.push((project_sel.get_untracked(), "Wird geladen …".into()));
            }
            _ => {}
        });
        o
    });

    Effect::new(move |_| {
        ctx.dirty
            .set(picked.with(Option::is_some) && done.with(Option::is_none));
    });
    on_cleanup(move || ctx.dirty.set(false));
    Effect::new(move |_| {
        if let Some(b) = open_btn.get() {
            let _ = b.focus();
        }
    });

    let close = Callback::new(move |_| {
        if !busy.get_untracked() {
            on_close.run(());
        }
    });
    let browse = move |_| {
        if let Some(el) = input.get_untracked() {
            el.click();
        }
    };
    let go_offer = move |id: Uuid| {
        ctx.dirty.set(false);
        on_close.run(());
        ctx.go(Route::Offer(id));
    };

    let submit = move |e: ev::SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let Some(p) = picked.get_untracked() else {
            file_err.set(Some("Bitte zuerst eine Datei auswählen.".into()));
            return;
        };
        let project = Uuid::parse_str(&project_sel.get_untracked()).ok();
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            let r = tauri::lv_import(&p.name, &p.bytes, project).await;
            let alive = busy.try_set(false).is_none();
            match r {
                Ok(d) => {
                    let s = d.summary;
                    if !alive {
                        ctx.ok(format!("„{}“ importiert.", s.name));
                    } else if d.warnings.is_empty() {
                        ctx.ok(format!(
                            "„{}“ importiert ({}).",
                            s.name,
                            count(s.positions as usize, "Position", "Positionen")
                        ));
                        go_offer(s.id);
                    } else {
                        done.try_set(Some(Imported {
                            id: s.id,
                            name: s.name,
                            positions: s.positions,
                            warnings: d.warnings,
                        }));
                        // Die Liste dahinter soll das neue Angebot zeigen.
                        ctx.bump();
                    }
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    let msg = if e.code == "invalid_file" {
                        (
                            format!(
                                "„{}“ ist kein lesbares GAEB-Leistungsverzeichnis. Bitte die Ausschreibung als {FORMATS} wählen.",
                                p.name
                            ),
                            Some(e.message),
                        )
                    } else {
                        (e.message, None)
                    };
                    error.try_set(Some(msg));
                }
            }
        });
    };

    let file_box = move || {
        match picked.get() {
        None => view! {
            <div class="offers-dropzone" class:over=move || dragging.get()>
                <Icon icon=Ic::Upload size=26/>
                <div class="strong">"GAEB-Datei hierher ziehen"</div>
                <div class="muted small">"oder"</div>
                <button type="button" class="btn secondary" autofocus=true on:click=browse>
                    <Icon icon=Ic::File size=16/>"Datei auswählen …"
                </button>
                <div class="faint tiny">{format!("{FORMATS}, höchstens {} MB", MAX_FILE / 1024 / 1024)}</div>
            </div>
        }
        .into_any(),
        Some(p) => view! {
            <div class="offers-file" class:over=move || dragging.get()>
                <Icon icon=Ic::File size=22/>
                <div class="grow">
                    <div class="strong ellipsis" title=p.name.clone()>{p.name.clone()}</div>
                    <div class="faint tiny">{size_label(p.size)}</div>
                </div>
                <button type="button" class="btn ghost sm" disabled=move || busy.get() on:click=browse>
                    "Andere Datei …"
                </button>
            </div>
        }
        .into_any(),
    }
    };

    let form = move || {
        view! {
            <form on:submit=submit>
                <input type="file" accept=ACCEPT class="hidden" node_ref=input tabindex="-1"
                    on:change=move |e| {
                        let el = event_target::<web_sys::HtmlInputElement>(&e);
                        let file = el.files().and_then(|f| f.get(0));
                        el.set_value("");
                        if let Some(f) = file {
                            error.set(None);
                            pick_file(f, picked, file_err);
                        }
                    }/>
                {file_box}
                {move || file_err.get().map(|m| view! { <div class="msg err">{m}</div> })}
                <SelectField label="Projekt (optional)" value=project_sel options=options/>
                {move || matches!(projects.get(), Some(Err(_))).then(|| view! {
                    <p class="field-hint offers-hint">"Projekte ließen sich nicht laden. Der Import geht auch ohne Projekt; zuordnen lässt es sich später im Angebot."</p>
                })}
                {move || error.get().map(|(m, detail)| view! {
                    <div class="msg err">
                        {m}
                        {detail.map(|d| view! { <div class="offers-err-detail">{d}</div> })}
                    </div>
                })}
                <div class="modal-foot inline">
                    <button type="button" class="btn ghost" disabled=move || busy.get()
                        on:click=move |_| close.run(())>"Abbrechen"</button>
                    <button type="submit" class="btn" autofocus=picked.with_untracked(Option::is_some)
                        disabled=move || busy.get() || picked.with(Option::is_none)>
                        {move || if busy.get() {
                            view! { <span class="spinner"></span>"Wird importiert …" }.into_any()
                        } else {
                            view! { <Icon icon=Ic::Upload size=16/>"Importieren" }.into_any()
                        }}
                    </button>
                </div>
            </form>
        }
    };

    let title = Signal::derive(move || {
        if done.with(Option::is_some) {
            "LV importiert".to_string()
        } else {
            "Leistungsverzeichnis importieren".to_string()
        }
    });

    view! {
        <Modal title on_close=close>
            {move || match done.get() {
                None => form().into_any(),
                Some(d) => {
                    let id = d.id;
                    view! {
                        <div class="msg ok">
                            {format!("„{}“ wurde importiert ({}).", d.name, count(d.positions as usize, "Position", "Positionen"))}
                        </div>
                        <div class="msg warn">
                            <strong>"Hinweise beim Einlesen"</strong>
                            <ul class="offers-warnings">
                                {d.warnings.into_iter().map(|w| view! { <li>{w}</li> }).collect_view()}
                            </ul>
                        </div>
                        <div class="modal-foot inline">
                            <button class="btn ghost" on:click=move |_| close.run(())>"Schließen"</button>
                            <button class="btn" node_ref=open_btn on:click=move |_| go_offer(id)>
                                "Angebot öffnen"<Icon icon=Ic::ChevronRight size=16/>
                            </button>
                        </div>
                    }
                    .into_any()
                }
            }}
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use api_types::client::ProjectRef;
    use chrono::{DateTime, Utc};

    fn at(day: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_780_000_000 + day * 86_400, 0).unwrap()
    }

    fn lv(n: u128, name: &str, status: LvStatus, total: &str) -> LvSummary {
        LvSummary {
            id: Uuid::from_u128(n),
            name: name.into(),
            format: "X83".into(),
            file_name: format!("{name}.x83"),
            positions: 10,
            priced: 5,
            total: total.parse().unwrap(),
            revision: 1,
            created_by: None,
            created_at: at(0),
            updated_at: at(n as i64),
            status,
            offer_nr: None,
            project: None,
            due_at: None,
            submitted_at: None,
            discount_pct: Decimal::ZERO,
            notes: String::new(),
        }
    }

    fn names(v: &[LvSummary]) -> Vec<&str> {
        v.iter().map(|s| s.name.as_str()).collect()
    }

    fn sample() -> Vec<LvSummary> {
        let mut a = lv(1, "Spielplatz Nord", LvStatus::Entwurf, "1000");
        a.due_at = Some(at(20));
        a.project = Some(ProjectRef {
            id: Uuid::from_u128(99),
            nr: "P-2026-007".into(),
            name: "Schulhof".into(),
            customer_name: Some("Stadt Musterhausen".into()),
        });
        let mut b = lv(2, "Pflasterarbeiten", LvStatus::Abgegeben, "5000");
        b.offer_nr = Some("A-2026-0012".into());
        b.discount_pct = "10".parse().unwrap();
        let mut c = lv(3, "baumpflege", LvStatus::Entwurf, "200");
        c.due_at = Some(at(5));
        let d = lv(4, "Zaunbau", LvStatus::Beauftragt, "9000");
        vec![a, b, c, d]
    }

    #[test]
    fn filter_keys_roundtrip() {
        for f in Filter::ALL {
            assert_eq!(Filter::from_key(f.key()), Some(f));
        }
        for (s, k, _) in Sort::ALL {
            assert_eq!(Sort::from_key(k), Some(s));
            assert_eq!(s.key(), k);
        }
        assert_eq!(Filter::from_key("x"), None);
    }

    #[test]
    fn filters_and_searches() {
        let l = sample();
        assert_eq!(
            names(&visible(&l, Filter::Open, "", Sort::Name)),
            ["baumpflege", "Pflasterarbeiten", "Spielplatz Nord"]
        );
        assert_eq!(
            names(&visible(
                &l,
                Filter::Is(LvStatus::Beauftragt),
                "",
                Sort::Name
            )),
            ["Zaunbau"]
        );
        // Projekt, Kunde, Angebotsnummer, Datei; alle Wörter, ohne Groß/klein.
        assert_eq!(
            names(&visible(&l, Filter::All, "musterhausen", Sort::Name)),
            ["Spielplatz Nord"]
        );
        assert_eq!(
            names(&visible(&l, Filter::All, "p-2026 schulhof", Sort::Name)),
            ["Spielplatz Nord"]
        );
        assert_eq!(
            names(&visible(&l, Filter::All, "a-2026-0012", Sort::Name)),
            ["Pflasterarbeiten"]
        );
        assert_eq!(
            names(&visible(&l, Filter::All, "zaunbau.x83", Sort::Name)),
            ["Zaunbau"]
        );
        assert!(visible(&l, Filter::All, "schulhof zaun", Sort::Name).is_empty());
    }

    #[test]
    fn sorts() {
        let l = sample();
        assert_eq!(
            names(&visible(&l, Filter::All, "", Sort::Updated)),
            [
                "Zaunbau",
                "baumpflege",
                "Pflasterarbeiten",
                "Spielplatz Nord"
            ]
        );
        // Offene mit Termin (nächster zuerst), offene ohne Termin, dann der Rest.
        assert_eq!(
            names(&visible(&l, Filter::All, "", Sort::Due)),
            [
                "baumpflege",
                "Spielplatz Nord",
                "Pflasterarbeiten",
                "Zaunbau"
            ]
        );
        // Nach Nachlass: 5000 − 10 % = 4500.
        assert_eq!(
            names(&visible(&l, Filter::All, "", Sort::Total)),
            [
                "Zaunbau",
                "Pflasterarbeiten",
                "Spielplatz Nord",
                "baumpflege"
            ]
        );
    }

    #[test]
    fn counts_and_sums() {
        let l = sample();
        assert_eq!(counts(&l, ""), [3, 2, 1, 1, 0, 0, 4]);
        assert_eq!(counts(&l, "pflaster"), [1, 0, 1, 0, 0, 0, 1]);
        let (n, sum) = open_sum(&l);
        assert_eq!(n, 3);
        assert_eq!(sum, "5700".parse::<Decimal>().unwrap());
        let mut x = lv(9, "x", LvStatus::Entwurf, "100.005");
        x.discount_pct = "2.5".parse().unwrap();
        // 100,01 − 2,50 (kaufmännisch gerundet)
        assert_eq!(net_total(&x), "97.51".parse::<Decimal>().unwrap());
    }

    #[test]
    fn small_helpers() {
        assert_eq!(priced_pct(0, 0), 0);
        assert_eq!(priced_pct(1, 3), 33);
        assert_eq!(priced_pct(5, 5), 100);
        assert_eq!(priced_pct(7, 5), 100);
        assert_eq!(count(1, "Angebot", "Angebote"), "1 Angebot");
        assert_eq!(count(0, "Angebot", "Angebote"), "0 Angebote");
        assert_eq!(copy_name("LV"), "LV (Kopie)");
        assert_eq!(copy_name(&"a".repeat(300)).chars().count(), 198);
    }

    #[test]
    fn checks_files() {
        assert!(is_gaeb_name("Ausschreibung.X83"));
        assert!(is_gaeb_name("lv.d86"));
        assert!(is_gaeb_name("export.xml"));
        assert!(!is_gaeb_name("lv.x87"));
        assert!(!is_gaeb_name("lv.pdf"));
        assert!(!is_gaeb_name("x83"));
        assert!(check_file("a.x83", 1).is_ok());
        assert!(check_file("a.x83", MAX_FILE).is_ok());
        assert!(check_file("a.x83", 0).unwrap_err().contains("leer"));
        assert!(
            check_file("a.x83", MAX_FILE + 1)
                .unwrap_err()
                .contains("30 MB")
        );
        assert!(
            check_file("a.xlsx", 10)
                .unwrap_err()
                .contains("keine GAEB-Datei")
        );
        assert_eq!(size_label(1), "1 KB");
        assert_eq!(size_label(2048), "2 KB");
        assert_eq!(size_label(1536 * 1024), "1,5 MB");
        assert_eq!(size_label(MAX_FILE + 1), "30,0 MB");
    }
}
