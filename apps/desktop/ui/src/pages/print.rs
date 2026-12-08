//! Angebotsschreiben: druckfertiger Brief (DIN A4) zum Angebot, gedruckt über `window.print()`
//! (WebView2 druckt und speichert als PDF). Briefkopf, Empfänger, Positionen mit Titelsummen,
//! Summenblock und Fußzeile je Seite.

use api_types::client::{
    ApiError, Company, Customer, CustomerKind, LvDetail, Project, offer_totals,
};
use gloo_timers::future::TimeoutFuture;
use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use lv_model::{Decimal, Lv, Node, Position, PositionsArt, Unit};
use uuid::Uuid;

use crate::api;
use crate::components::{CheckField, EmptyState, Ic, Icon, LoadError, PageHeader, Skeleton};
use crate::fmt;
use crate::state::{Ctx, Route, storage_get, storage_set};

// --- Daten -----------------------------------------------------------------------------------

#[derive(Clone)]
struct Letter {
    detail: LvDetail,
    company: Company,
    project: Option<Project>,
    customer: Option<Customer>,
    /// Warum das Empfängerfeld leer bleibt.
    recipient_note: Option<String>,
}

async fn load_letter(id: Uuid) -> Result<Letter, ApiError> {
    let (detail, company) = futures::join!(api::lv(id), api::company());
    let mut letter = Letter {
        detail: detail?,
        company: company?,
        project: None,
        customer: None,
        recipient_note: None,
    };
    let Some(pid) = letter.detail.summary.project.as_ref().map(|p| p.id) else {
        letter.recipient_note = Some(
            "Das Angebot ist keinem Projekt zugeordnet; das Empfängerfeld bleibt leer.".into(),
        );
        return Ok(letter);
    };
    match api::project(pid).await {
        Err(e) => {
            letter.recipient_note = Some(format!(
                "Projekt und Kundenanschrift konnten nicht geladen werden: {}",
                e.message
            ));
        }
        Ok(p) => {
            let cid = p.project.customer.as_ref().map(|c| c.id);
            letter.project = Some(p.project);
            match cid {
                None => {
                    letter.recipient_note = Some(
                        "Das Projekt hat keinen Kunden; das Empfängerfeld bleibt leer.".into(),
                    );
                }
                Some(cid) => match api::customer(cid).await {
                    Ok(c) => letter.customer = Some(c.customer),
                    Err(e) => {
                        letter.recipient_note = Some(format!(
                            "Die Kundenanschrift konnte nicht geladen werden: {}",
                            e.message
                        ));
                    }
                },
            }
        }
    }
    Ok(letter)
}

/// Vergibt die Angebotsnummer, falls noch keine da ist. Lädt vorher frisch, weil `meta_of` alle
/// Angebotsdaten zurückschreibt: ein alter Stand würde fremde Änderungen überschreiben.
async fn assign_offer_nr(id: Uuid) -> Result<LvDetail, ApiError> {
    let mut detail = api::lv(id).await?;
    if detail.summary.offer_nr.is_none() {
        let mut meta = api::meta_of(&detail.summary);
        meta.assign_offer_nr = true;
        detail.summary = api::lv_meta(id, &meta).await?;
    }
    Ok(detail)
}

// --- Reine Logik -----------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Title {
        depth: usize,
        oz: String,
        label: String,
    },
    Pos(Line),
    /// Titelsumme nach dem letzten Kind.
    Sum {
        oz: String,
        label: String,
        sum: Decimal,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct Line {
    oz: String,
    kurztext: String,
    langtext: String,
    menge: Option<Decimal>,
    einheit: String,
    ep: Option<Decimal>,
    gp: Option<Decimal>,
    art: PositionsArt,
    grund_oz: Option<String>,
}

/// GP wie in `Lv::total`: GP, ersatzweise Menge × EP, ohne Menge (Pauschale) der EP.
fn line_gp(p: &Position) -> Option<Decimal> {
    p.gp.value
        .or_else(|| p.computed_gp())
        .or_else(|| p.ep.value.map(|ep| fmt::round(ep, 2)))
}

fn unit_label(p: &Position) -> String {
    match p.einheit.value {
        Some(Unit::M2) => "m²".into(),
        Some(Unit::M3) => "m³".into(),
        Some(u) => u.symbol().into(),
        None => p.einheit.raw.clone().unwrap_or_default(),
    }
}

/// Zeilen der Positionstabelle und Angebotssumme netto. Titelsummen zählen wie `Lv::total` nur
/// Positionen, die in die Summe eingehen; `only_priced` blendet Positionen ohne EP und dadurch
/// leere Titel aus, ändert aber keine Summe (ohne Preis zählt 0).
fn rows(lv: &Lv, only_priced: bool) -> (Vec<Row>, Decimal) {
    fn walk(nodes: &[Node], depth: usize, only_priced: bool, out: &mut Vec<Row>) -> Decimal {
        let mut sum = Decimal::ZERO;
        for n in nodes {
            match n {
                Node::Titel(t) => {
                    let oz = t.oz.value.as_ref().map(ToString::to_string);
                    let oz = oz.unwrap_or_default();
                    let label = t.bezeichnung.value.clone().unwrap_or_default();
                    let start = out.len();
                    out.push(Row::Title {
                        depth,
                        oz: oz.clone(),
                        label: label.clone(),
                    });
                    let s = walk(&t.children, depth + 1, only_priced, out);
                    sum += s;
                    if out[start..].iter().any(|r| matches!(r, Row::Pos(_))) {
                        out.push(Row::Sum { oz, label, sum: s });
                    } else {
                        out.truncate(start);
                    }
                }
                Node::Position(p) => {
                    let gp = line_gp(p);
                    if p.art.counts_towards_total() {
                        sum += gp.unwrap_or_default();
                    }
                    if only_priced && p.ep.value.is_none() {
                        continue;
                    }
                    out.push(Row::Pos(Line {
                        oz: p
                            .oz
                            .value
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_default(),
                        kurztext: p.kurztext.value.clone().unwrap_or_default(),
                        langtext: p.langtext.value.clone().unwrap_or_default(),
                        menge: p.menge.value,
                        einheit: unit_label(p),
                        ep: p.ep.value,
                        gp,
                        art: p.art,
                        grund_oz: p.grund_oz.as_ref().map(ToString::to_string),
                    }));
                }
                Node::Vorbemerkung(_) => {}
            }
        }
        sum
    }
    let mut out = Vec::new();
    let total = walk(&lv.nodes, 0, only_priced, &mut out);
    (out, total)
}

fn art_note(l: &Line) -> Option<String> {
    let base = match l.art {
        PositionsArt::Normal => return None,
        PositionsArt::Bedarf => "Bedarfsposition",
        PositionsArt::Alternativ => "Wahlposition",
        PositionsArt::Zulage => "Zulage",
        PositionsArt::Stundenlohn => "Stundenlohnarbeiten",
    };
    let mut note = match &l.grund_oz {
        Some(g) => format!("{base} zu {g}"),
        None => base.to_string(),
    };
    if !l.art.counts_towards_total() {
        note.push_str(", nicht in der Summe");
    }
    Some(note)
}

/// Nicht leere Teile, getrimmt, mit `sep` verbunden.
fn join<'a>(parts: impl IntoIterator<Item = &'a str>, sep: &str) -> String {
    parts
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(sep)
}

fn labeled(label: &str, value: &str) -> String {
    if value.trim().is_empty() {
        String::new()
    } else {
        format!("{label} {}", value.trim())
    }
}

/// Privatkunden stehen als „Nachname, Vorname“ in der Kartei; im Brief „Vorname Nachname“.
fn person_name(name: &str) -> String {
    match name.split_once(',') {
        Some((last, first))
            if !first.contains(',') && !last.trim().is_empty() && !first.trim().is_empty() =>
        {
            format!("{} {}", first.trim(), last.trim())
        }
        _ => name.trim().to_string(),
    }
}

/// Anschriftzeilen: Name, Ansprechpartner, Straße, PLZ Ort (leere entfallen).
fn recipient_lines(c: &Customer) -> Vec<String> {
    let name = if c.kind == CustomerKind::Privat {
        person_name(&c.name)
    } else {
        c.name.trim().to_string()
    };
    [
        name,
        c.contact.trim().to_string(),
        c.street.trim().to_string(),
        join([c.zip.as_str(), c.city.as_str()], " "),
    ]
    .into_iter()
    .filter(|l| !l.is_empty())
    .collect()
}

/// Fußzeile: Bankverbindung und Steuerangaben, je eine Zeile.
fn footer_lines(c: &Company) -> Vec<String> {
    let bank = join(
        [
            c.bank.as_str(),
            &labeled("IBAN", &c.iban),
            &labeled("BIC", &c.bic),
        ],
        " · ",
    );
    let tax = join(
        [
            labeled("USt-IdNr.", &c.ust_id).as_str(),
            &labeled("Steuernummer", &c.tax_nr),
        ],
        " · ",
    );
    [bank, tax].into_iter().filter(|l| !l.is_empty()).collect()
}

/// Die Einleitung beginnt meist klein („vielen Dank …“) und braucht dann eine Anrede davor.
fn needs_salutation(intro: &str) -> bool {
    let t = intro.trim_start().to_lowercase();
    !["sehr geehrte", "guten tag", "hallo", "liebe"]
        .iter()
        .any(|p| t.starts_with(p))
}

/// Persönliche Anrede, wenn der Ansprechpartner mit „Frau“/„Herr“ gepflegt ist, sonst allgemein.
fn salutation(c: Option<&Customer>) -> String {
    let contact = c.map_or("", |c| c.contact.trim());
    if contact.starts_with("Frau ") {
        format!("Sehr geehrte {contact},")
    } else if contact.starts_with("Herr ") {
        format!("Sehr geehrter {contact},")
    } else {
        "Sehr geehrte Damen und Herren,".into()
    }
}

/// CSS-Zeichenkette für `content`; Zeilenumbrüche werden zu `\A`.
fn css_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\A "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Seitenränder mit Fußzeile und Seitenzahl je Druckseite (Seitenrandfelder, Chromium ≥ 131),
/// ab Seite 2 mit Angebotsnummer oben rechts. Liegt im Seiten-DOM, damit es nur hier gilt.
fn page_css(footer: &[String], header: &str) -> String {
    let font = "font: 7.5pt/1.4 \"Segoe UI\", system-ui, sans-serif; color: #555;";
    format!(
        "@media print {{ @page {{ size: A4; margin: 15mm 15mm 24mm 20mm; \
         @top-right {{ content: {h}; {font} vertical-align: bottom; padding-bottom: 4mm; }} \
         @bottom-left {{ content: {f}; {font} white-space: pre-wrap; vertical-align: top; padding-top: 5mm; }} \
         @bottom-right {{ content: \"Seite \" counter(page) \" von \" counter(pages); {font} vertical-align: top; padding-top: 5mm; }} }} \
         @page :first {{ @top-right {{ content: none; }} }} }}",
        h = css_str(header),
        f = css_str(&footer.join("\n")),
    )
}

/// Druckoption, im Browser-Speicher gemerkt.
fn option_signal(key: &'static str, default: bool) -> RwSignal<bool> {
    let s = RwSignal::new(storage_get(key).map_or(default, |v| v == "1"));
    Effect::new(move |_| storage_set(key, if s.get() { "1" } else { "0" }));
    s
}

fn print_now() {
    if let Some(w) = web_sys::window() {
        let _ = w.print();
    }
}

// --- Seite -----------------------------------------------------------------------------------

#[component]
pub fn OfferPrintPage(id: Uuid) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let letter = RwSignal::new(None::<Result<Letter, ApiError>>);
    let busy = RwSignal::new(false);
    let langtext = option_signal("print.langtext", false);
    let only_priced = option_signal("print.only_priced", false);
    let dash = option_signal("print.dash", true);
    // Verwirft veraltete Antworten (Neuladen, Seitenwechsel).
    let generation = StoredValue::new(0u64);

    let load = move || {
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        letter.set(None);
        spawn_local(async move {
            let r = load_letter(id).await;
            if generation.try_get_value() != Some(mine) {
                return;
            }
            match &r {
                Ok(l) => ctx.crumb.set(Some(format!(
                    "{} – Angebotsschreiben",
                    l.detail.summary.name
                ))),
                Err(e) => ctx.handle_error(e),
            }
            letter.try_set(Some(r));
        });
    };
    load();

    let start_print = move || {
        if busy.get_untracked() {
            return;
        }
        let has_nr = letter.with_untracked(|l| match l {
            Some(Ok(l)) => Some(l.detail.summary.offer_nr.is_some()),
            _ => None,
        });
        match has_nr {
            None => {}
            Some(true) => print_now(),
            Some(false) => {
                busy.set(true);
                generation.update_value(|g| *g += 1);
                spawn_local(async move {
                    let r = assign_offer_nr(id).await;
                    if busy.try_set(false).is_some() {
                        return; // Seite schon verlassen
                    }
                    match r {
                        Ok(detail) => {
                            let nr = detail.summary.offer_nr.clone().unwrap_or_default();
                            letter.try_update(|l| {
                                if let Some(Ok(l)) = l {
                                    l.detail = detail;
                                }
                            });
                            ctx.ok(format!("Angebotsnummer {nr} vergeben."));
                            // Erst die Nummer ins Blatt rendern lassen, dann drucken.
                            TimeoutFuture::new(50).await;
                            if busy.try_get_untracked().is_some() {
                                print_now();
                            }
                        }
                        Err(e) => ctx.error(&ApiError {
                            message: format!(
                                "Die Angebotsnummer konnte nicht vergeben werden: {}",
                                e.message
                            ),
                            code: e.code,
                        }),
                    }
                });
            }
        }
    };

    // Strg+P druckt über denselben Weg, damit vorher die Nummer vergeben wird.
    let keys = window_event_listener(ev::keydown, move |e| {
        let ctrl = e.ctrl_key() || e.meta_key();
        if ctrl
            && matches!(e.key().as_str(), "p" | "P")
            && ctx.confirm_req.get_untracked().is_none()
            && !ctx.palette.get_untracked()
        {
            e.prevent_default();
            start_print();
        }
    });
    on_cleanup(move || keys.remove());

    view! {
        <div class="page print-page">
            {move || match letter.get() {
                None => view! {
                    <div class="print-bar no-print"><PageHeader title="Angebotsschreiben".to_string()/></div>
                    <div class="print-sheet"><Skeleton rows=14/></div>
                }.into_any(),
                Some(Err(e)) if e.code == "not_found" => view! {
                    <EmptyState icon=Ic::File title="Angebot nicht gefunden"
                        text="Das Angebot wurde gelöscht oder ist nicht mehr verfügbar.">
                        <button class="btn" on:click=move |_| ctx.go(Route::Offers)>"Zu den Angeboten"</button>
                    </EmptyState>
                }.into_any(),
                Some(Err(e)) => view! {
                    <div class="print-bar no-print">
                        <PageHeader title="Angebotsschreiben".to_string()/>
                        <LoadError message=e.message on_retry=Callback::new(move |_| load())/>
                    </div>
                }.into_any(),
                Some(Ok(l)) => {
                    let s = &l.detail.summary;
                    let name = s.name.clone();
                    let no_nr = s.offer_nr.is_none();
                    let unpriced = s.positions.saturating_sub(s.priced);
                    let positions = s.positions;
                    let no_company = l.company.name.trim().is_empty();
                    let note = l.recipient_note.clone();
                    view! {
                        <div class="print-bar no-print">
                            <PageHeader title="Angebotsschreiben".to_string() subtitle=name>
                                <button class="btn ghost" on:click=move |_| ctx.go(Route::Offer(id))>
                                    <Icon icon=Ic::ChevronLeft size=16/>"Zurück zum Angebot"
                                </button>
                                <button class="btn" disabled=move || busy.get()
                                    title="Drucken oder als PDF speichern (Strg+P)" on:click=move |_| start_print()>
                                    {move || if busy.get() {
                                        view! { <span class="spinner"></span>"Nummer wird vergeben …" }.into_any()
                                    } else {
                                        view! { <Icon icon=Ic::Printer size=16/>"Drucken" }.into_any()
                                    }}
                                </button>
                            </PageHeader>
                            <div class="toolbar print-options">
                                <CheckField label="Langtexte mitdrucken" value=langtext/>
                                <CheckField label="Nur bepreiste Positionen" value=only_priced/>
                                <CheckField label="Positionen ohne Preis als „—“" value=dash/>
                            </div>
                            <div class="print-hints">
                                {no_company.then(|| view! {
                                    <div class="msg warn">
                                        <Icon icon=Ic::Alert size=16/>
                                        <span class="grow">{move || if ctx.is_admin() {
                                            "Die Firmendaten fehlen; Briefkopf und Fußzeile bleiben leer."
                                        } else {
                                            "Die Firmendaten fehlen; Briefkopf und Fußzeile bleiben leer. Ein Administrator kann sie in den Einstellungen pflegen."
                                        }}</span>
                                        {move || ctx.is_admin().then(|| view! {
                                            <button class="link" on:click=move |_| ctx.go(Route::Settings)>
                                                "Firmendaten pflegen"<Icon icon=Ic::ChevronRight size=14/>
                                            </button>
                                        })}
                                    </div>
                                })}
                                {note.map(|n| view! {
                                    <div class="msg warn"><Icon icon=Ic::Alert size=16/><span>{n}</span></div>
                                })}
                                {no_nr.then(|| view! {
                                    <div class="msg info"><Icon icon=Ic::Info size=16/>
                                        <span>"Das Angebot hat noch keine Angebotsnummer. Sie wird beim Drucken vergeben."</span>
                                    </div>
                                })}
                                {(unpriced > 0).then(|| view! {
                                    <div class="msg info"><Icon icon=Ic::Info size=16/>
                                        <span>{format!("{unpriced} von {positions} Positionen haben noch keinen Preis.")}</span>
                                    </div>
                                })}
                            </div>
                        </div>
                        <Sheet letter=l langtext only_priced dash/>
                    }.into_any()
                }
            }}
        </div>
    }
}

/// Das Blatt selbst: am Bildschirm ein weißes A4-Blatt, im Druck der ganze Inhalt.
#[component]
fn Sheet(
    letter: Letter,
    langtext: RwSignal<bool>,
    only_priced: RwSignal<bool>,
    dash: RwSignal<bool>,
) -> impl IntoView {
    let Letter {
        detail,
        company: c,
        project,
        customer,
        ..
    } = letter;
    let s = detail.summary;
    let today = fmt::today();
    let valid_until = today + chrono::Duration::days(i64::from(c.offer_validity_days));
    let t = offer_totals(detail.lv.total(), s.discount_pct, c.vat_pct);
    let lv = StoredValue::new(detail.lv);
    let table = Memo::new(move |_| lv.with_value(|lv| rows(lv, only_priced.get()).0));
    let excluded_shown = move || {
        table.with(|r| {
            r.iter()
                .any(|r| matches!(r, Row::Pos(l) if !l.art.counts_towards_total()))
        })
    };

    let zip_city = join([c.zip.as_str(), c.city.as_str()], " ");
    let sender = join([c.name.as_str(), &c.street, &zip_city], " · ");
    let head_address = join([c.street.as_str(), &zip_city], " · ");
    let head_contact = join(
        [
            labeled("Tel.", &c.phone).as_str(),
            c.email.as_str(),
            c.web.as_str(),
        ],
        " · ",
    );
    let recipient = customer.as_ref().map(recipient_lines).unwrap_or_default();
    let header = match &s.offer_nr {
        Some(nr) => format!("Angebot {nr} vom {}", fmt::date(today)),
        None => format!("Angebot vom {}", fmt::date(today)),
    };
    let footer = footer_lines(&c);
    let css = page_css(&footer, &header);

    let info: Vec<(&'static str, String)> = [
        ("Datum", fmt::date(today)),
        ("Bindefrist bis", fmt::date(valid_until)),
        (
            "Projekt-Nr.",
            project.as_ref().map(|p| p.nr.clone()).unwrap_or_default(),
        ),
        (
            "Kunden-Nr.",
            customer
                .as_ref()
                .map(|c| c.nr.to_string())
                .unwrap_or_default(),
        ),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .collect();

    let (bv, leistung) = match &project {
        Some(p) => {
            let site = join(
                [p.street.as_str(), &join([p.zip.as_str(), &p.city], " ")],
                ", ",
            );
            let bv = join([p.name.as_str(), &site], ", ");
            let leistung = (s.name.trim() != p.name.trim()).then(|| s.name.clone());
            (bv, leistung)
        }
        None => (s.name.clone(), None),
    };

    let salutation = needs_salutation(&c.offer_intro).then(|| salutation(customer.as_ref()));
    let intro = (!c.offer_intro.trim().is_empty()).then(|| c.offer_intro.clone());
    let discount_pct = s.discount_pct;
    let vat_pct = c.vat_pct;

    view! {
        <style>{css}</style>
        <article class="print-sheet">
            <header class="print-head">
                <div class="print-company">{c.name.clone()}</div>
                <div class="print-company-lines">
                    <div>{head_address}</div>
                    <div>{head_contact}</div>
                </div>
            </header>

            <div class="print-address-row">
                <div class="print-address">
                    <div class="print-sender">{sender}</div>
                    <div class="print-recipient">
                        {recipient.into_iter().map(|l| view! { <div>{l}</div> }).collect_view()}
                    </div>
                </div>
                <dl class="print-info">
                    <dt>"Angebots-Nr."</dt>
                    <dd>{match s.offer_nr.clone() {
                        Some(nr) => view! { <strong>{nr}</strong> }.into_any(),
                        None => view! { <span class="print-pending no-print">"wird beim Drucken vergeben"</span> }.into_any(),
                    }}</dd>
                    {info.into_iter().map(|(k, v)| view! { <dt>{k}</dt><dd>{v}</dd> }).collect_view()}
                </dl>
            </div>

            <h2 class="print-subject">"Angebot"</h2>
            <p class="print-sub">{format!("Bauvorhaben: {bv}")}</p>
            {leistung.map(|n| view! { <p class="print-sub">{format!("Leistung: {n}")}</p> })}

            {salutation.map(|s| view! { <p class="print-salutation">{s}</p> })}
            {intro.map(|t| view! { <p class="print-text">{t}</p> })}

            <table class="print-table">
                <thead>
                    <tr>
                        <th class="print-oz">"OZ"</th>
                        <th>"Leistung"</th>
                        <th class="num">"Menge"</th>
                        <th>"Einheit"</th>
                        <th class="num">"EP €"</th>
                        <th class="num">"GP €"</th>
                    </tr>
                </thead>
                <tbody>
                    {move || {
                        let (long, dash) = (langtext.get(), dash.get());
                        let rows = table.get();
                        if rows.is_empty() {
                            return view! {
                                <tr><td colspan="6" class="print-empty">"Keine Positionen."</td></tr>
                            }.into_any();
                        }
                        rows.into_iter().map(|r| match r {
                            Row::Title { depth, oz, label } => view! {
                                <tr class=format!("print-title d{}", depth.min(2))>
                                    <td class="print-oz">{oz}</td>
                                    <td colspan="5">{label}</td>
                                </tr>
                            }.into_any(),
                            Row::Sum { oz, label, sum } => view! {
                                <tr class="print-sum">
                                    <td></td>
                                    <td colspan="4">{join(["Summe", oz.as_str(), label.as_str()], " ")}</td>
                                    <td class="num">{fmt::amount(sum)}</td>
                                </tr>
                            }.into_any(),
                            Row::Pos(l) => pos_row(l, long, dash),
                        }).collect_view().into_any()
                    }}
                </tbody>
            </table>
            {move || excluded_shown().then(|| view! {
                <p class="print-legend">"Beträge in Klammern (Bedarfs- und Wahlpositionen) sind in der Angebotssumme nicht enthalten."</p>
            })}

            <table class="print-totals">
                <tbody>
                    <tr><td>"Summe netto"</td><td class="num">{fmt::money(t.net)}</td></tr>
                    {(discount_pct > Decimal::ZERO).then(|| view! {
                        <tr><td>{format!("abzüglich Nachlass {}", fmt::pct(discount_pct))}</td>
                            <td class="num">{format!("− {}", fmt::money(t.discount))}</td></tr>
                        <tr class="print-subtotal"><td>"Summe netto nach Nachlass"</td>
                            <td class="num">{fmt::money(t.net_after_discount)}</td></tr>
                    })}
                    <tr><td>{format!("zuzüglich Umsatzsteuer {}", fmt::pct(vat_pct))}</td>
                        <td class="num">{fmt::money(t.vat)}</td></tr>
                    <tr class="print-grand"><td>"Angebotssumme brutto"</td>
                        <td class="num">{fmt::money(t.gross)}</td></tr>
                </tbody>
            </table>

            <div class="print-closing">
                {(!c.payment_terms.trim().is_empty()).then(|| view! {
                    <p><strong>"Zahlungsbedingungen: "</strong>{c.payment_terms.clone()}</p>
                })}
                <p>{format!("An dieses Angebot halten wir uns bis zum {} gebunden.", fmt::date(valid_until))}</p>
                {(!c.offer_closing.trim().is_empty()).then(|| view! { <p>{c.offer_closing.clone()}</p> })}
                <p class="print-regards">"Mit freundlichen Grüßen"</p>
                <p class="print-signer">{c.name.clone()}</p>
            </div>

            // Am Bildschirm; im Druck übernehmen die Seitenrandfelder (siehe `page_css`).
            <footer class="print-foot">
                {footer.into_iter().map(|l| view! { <div>{l}</div> }).collect_view()}
            </footer>
        </article>
    }
}

fn pos_row(l: Line, long: bool, dash: bool) -> AnyView {
    let excluded = !l.art.counts_towards_total();
    let blank = if dash { "—" } else { "" };
    let ep = l.ep.map_or_else(|| blank.to_string(), fmt::ep);
    let gp = match l.gp {
        Some(g) if excluded => format!("({})", fmt::amount(g)),
        Some(g) => fmt::amount(g),
        None => blank.to_string(),
    };
    let note = art_note(&l);
    let langtext = (long && !l.langtext.trim().is_empty()).then_some(l.langtext);
    let class = if excluded {
        "print-pos print-excluded"
    } else {
        "print-pos"
    };
    view! {
        <tr class=class>
            <td class="print-oz">{l.oz}</td>
            <td>
                <div class="print-kurz">{l.kurztext}</div>
                {note.map(|n| view! { <div class="print-art">{n}</div> })}
                {langtext.map(|t| view! { <div class="print-lang">{t}</div> })}
            </td>
            <td class="num">{l.menge.map(|m| fmt::num(m, 0)).unwrap_or_default()}</td>
            <td>{l.einheit}</td>
            <td class="num">{ep}</td>
            <td class="num">{gp}</td>
        </tr>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lv_model::{Field, LvSource, Oz, Titel};

    fn d(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn pos(oz: &str, menge: Option<&str>, ep: Option<&str>, art: PositionsArt) -> Node {
        let mut p = Position::new(Oz::parse(oz).unwrap(), format!("Pos {oz}"));
        p.menge = menge.map_or_else(Field::absent, |m| Field::certain(d(m)));
        p.ep = ep.map_or_else(Field::absent, |e| Field::certain(d(e)));
        p.einheit = Field::certain(Unit::M2);
        p.art = art;
        Node::Position(Box::new(p))
    }

    fn titel(oz: &str, label: &str, children: Vec<Node>) -> Node {
        Node::Titel(Titel {
            oz: Field::certain(Oz::parse(oz).unwrap()),
            bezeichnung: Field::certain(label.into()),
            children,
        })
    }

    fn sample() -> Lv {
        use PositionsArt::*;
        Lv {
            name: "Kita".into(),
            source: LvSource::Manual,
            currency: "EUR".into(),
            oz_mask: None,
            nodes: vec![
                titel(
                    "01",
                    "Pflaster",
                    vec![
                        titel(
                            "01.01",
                            "Wege",
                            vec![
                                pos("01.01.0010", Some("120"), Some("45.50"), Normal),
                                pos("01.01.0020", Some("10"), Some("99"), Bedarf),
                            ],
                        ),
                        pos("01.0030", Some("3"), Some("12.345"), Normal),
                        pos("01.0040", Some("5"), None, Normal),
                    ],
                ),
                titel(
                    "02",
                    "Pflanzen",
                    vec![pos("02.0010", Some("8"), None, Normal)],
                ),
                // Pauschale ohne Menge: GP = EP auf Cent.
                pos("03.0010", None, Some("500.005"), Normal),
            ],
        }
    }

    fn sums(rows: &[Row]) -> Vec<(String, Decimal)> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Sum { oz, sum, .. } => Some((oz.clone(), *sum)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rows_have_title_sums_like_lv_total() {
        let lv = sample();
        let (rows, total) = rows(&lv, false);
        assert_eq!(total, lv.total());
        // 120 × 45,50 = 5460,00; 3 × 12,345 = 37,04; Bedarf zählt nicht.
        assert_eq!(
            sums(&rows),
            [
                ("01.01".to_string(), d("5460.00")),
                ("01".to_string(), d("5497.04")),
                ("02".to_string(), Decimal::ZERO),
            ]
        );
        assert_eq!(total, d("5997.05"));
        let bedarf = rows.iter().find_map(|r| match r {
            Row::Pos(l) if l.art == PositionsArt::Bedarf => Some(l.clone()),
            _ => None,
        });
        let bedarf = bedarf.unwrap();
        assert_eq!(bedarf.gp, Some(d("990")));
        assert_eq!(
            art_note(&bedarf).as_deref(),
            Some("Bedarfsposition, nicht in der Summe")
        );
        assert_eq!(bedarf.einheit, "m²");
    }

    #[test]
    fn only_priced_hides_unpriced_and_empty_titles() {
        let lv = sample();
        let (rows, total) = rows(&lv, true);
        assert_eq!(total, lv.total());
        let ozs: Vec<String> = rows
            .iter()
            .map(|r| match r {
                Row::Title { oz, .. } => format!("T{oz}"),
                Row::Pos(l) => l.oz.clone(),
                Row::Sum { oz, .. } => format!("S{oz}"),
            })
            .collect();
        assert_eq!(
            ozs,
            [
                "T01",
                "T01.01",
                "01.01.0010",
                "01.01.0020",
                "S01.01",
                "01.0030",
                "S01",
                "03.0010"
            ]
        );
    }

    fn customer(kind: CustomerKind, name: &str, contact: &str) -> Customer {
        Customer {
            id: Uuid::nil(),
            nr: 10001,
            kind,
            name: name.into(),
            contact: contact.into(),
            street: "Gartenweg 3".into(),
            zip: "12345".into(),
            city: "Grünstadt".into(),
            phone: String::new(),
            mobile: String::new(),
            email: String::new(),
            notes: String::new(),
            archived: false,
            project_count: 0,
            created_at: Default::default(),
            updated_at: Default::default(),
        }
    }

    #[test]
    fn recipient_address() {
        assert_eq!(
            recipient_lines(&customer(CustomerKind::Privat, "Huber, Anna", "")),
            ["Anna Huber", "Gartenweg 3", "12345 Grünstadt"]
        );
        assert_eq!(
            recipient_lines(&customer(
                CustomerKind::Gewerblich,
                "Bau, Grün & Co KG",
                "Frau Meier"
            )),
            [
                "Bau, Grün & Co KG",
                "Frau Meier",
                "Gartenweg 3",
                "12345 Grünstadt"
            ]
        );
        let mut c = customer(CustomerKind::Oeffentlich, "Stadt Grünstadt", "");
        c.zip.clear();
        c.street.clear();
        assert_eq!(recipient_lines(&c), ["Stadt Grünstadt", "Grünstadt"]);
        assert_eq!(person_name("Huber"), "Huber");
        assert_eq!(person_name("a, b, c"), "a, b, c");
        assert_eq!(person_name("Huber, "), "Huber,");
    }

    #[test]
    fn salutation_from_contact() {
        let c = |contact| customer(CustomerKind::Gewerblich, "Bau KG", contact);
        assert_eq!(
            salutation(Some(&c(" Frau Meier "))),
            "Sehr geehrte Frau Meier,"
        );
        assert_eq!(
            salutation(Some(&c("Herr Dr. Kurz"))),
            "Sehr geehrter Herr Dr. Kurz,"
        );
        assert_eq!(
            salutation(Some(&c("Anna Meier"))),
            "Sehr geehrte Damen und Herren,"
        );
        assert_eq!(salutation(None), "Sehr geehrte Damen und Herren,");
    }

    #[test]
    fn footer_and_text_helpers() {
        let c = Company {
            bank: "Sparkasse".into(),
            iban: "DE89 3704 0044 0532 0130 00".into(),
            tax_nr: "12/345/67890".into(),
            ..Default::default()
        };
        assert_eq!(
            footer_lines(&c),
            [
                "Sparkasse · IBAN DE89 3704 0044 0532 0130 00",
                "Steuernummer 12/345/67890"
            ]
        );
        assert!(footer_lines(&Company::default()).is_empty());
        assert!(needs_salutation(&Company::default().offer_intro));
        assert!(needs_salutation(""));
        assert!(!needs_salutation("Sehr geehrter Herr Huber,\nvielen Dank"));
        assert_eq!(css_str("a\"b\\c\nd\te"), "\"a\\\"b\\\\c\\A de\"");
        assert!(page_css(&[], "x").contains("counter(pages)"));
    }
}
