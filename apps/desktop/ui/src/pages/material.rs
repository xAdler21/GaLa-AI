//! Angebot, Reiter „Material und Einkauf“: Materialbedarf je Position (vom Sprachmodell
//! ausgelesen oder von Hand), Aufgliederung des EP in Lohn, Material, Gerät und Fremdleistung,
//! Gesamtbedarf und Preisanfragen an Lieferanten.

use std::sync::Arc;

use api_types::client::{
    Breakdown, BreakdownInput, Company, Inquiry, InquiryCreate, InquiryGroup, InquiryItem,
    JobState, LvMaterial, LvMaterialInput, LvMaterials, MATERIAL_CATEGORIES, MaterialPrice,
    MaterialSource, Supplier, SupplierPrice, breakdown_sum, category_label,
};
use chrono::NaiveDate;
use leptos::prelude::*;
use leptos::task::spawn_local;
use lv_model::Decimal;
use uuid::Uuid;

use crate::api;
use crate::components::{
    Badge, DateField, DecimalField, EmptyState, Ic, Icon, LoadError, Modal, SelectField, Skeleton,
    TextArea, TextField,
};
use crate::fmt;
use crate::pages::inquiries::{inquiries, status_tone};
use crate::pages::suppliers::{serves, suppliers};
use crate::state::{Ctx, Route, next_id};

/// Position des LV, wie der Reiter sie braucht.
#[derive(Clone, PartialEq, Debug)]
pub struct PosInfo {
    pub oz: String,
    pub kurztext: String,
    pub menge: Option<Decimal>,
    pub einheit: String,
}

/// Gesamtbedarf eines Materials über alle Positionen.
#[derive(Clone, PartialEq, Debug)]
pub struct Need {
    pub kategorie: String,
    pub bezeichnung: String,
    pub einheit: String,
    /// Mit Verlust, auf zwei Stellen aufgerundet.
    pub menge: Decimal,
    pub positions: Vec<String>,
    /// Materialzeilen dieses Bedarfs (für den besten Preis).
    pub materials: Vec<Uuid>,
}

/// Fasst gleiche Materialien (Warengruppe, Bezeichnung, Einheit; ohne Groß-/Kleinschreibung)
/// zusammen: Menge = Σ Menge je Einheit · (1 + Verlust) · Menge der Position. Positionen ohne
/// Menge zählen nicht mit.
pub fn needs(materials: &[LvMaterial], positions: &[PosInfo]) -> Vec<Need> {
    let mut out: Vec<Need> = Vec::new();
    for m in materials {
        let Some(qty) = positions
            .iter()
            .find(|p| p.oz == m.oz)
            .and_then(|p| p.menge)
            .filter(|q| *q > Decimal::ZERO)
        else {
            continue;
        };
        let menge = m.menge_mit_verlust() * qty;
        let same = |n: &Need| {
            n.kategorie == m.kategorie
                && n.bezeichnung.trim().to_lowercase() == m.bezeichnung.trim().to_lowercase()
                && n.einheit.trim().to_lowercase() == m.einheit.trim().to_lowercase()
        };
        match out.iter_mut().find(|n| same(n)) {
            Some(n) => {
                n.menge += menge;
                if !n.positions.contains(&m.oz) {
                    n.positions.push(m.oz.clone());
                }
                n.materials.push(m.id);
            }
            None => out.push(Need {
                kategorie: m.kategorie.clone(),
                bezeichnung: m.bezeichnung.trim().to_string(),
                einheit: m.einheit.trim().to_string(),
                menge,
                positions: vec![m.oz.clone()],
                materials: vec![m.id],
            }),
        }
    }
    let order = |k: &str| MATERIAL_CATEGORIES.iter().position(|(c, _)| *c == k);
    for n in &mut out {
        n.menge = (n.menge * Decimal::ONE_HUNDRED).ceil() / Decimal::ONE_HUNDRED;
    }
    out.retain(|n| n.menge > Decimal::ZERO);
    out.sort_by(|a, b| {
        (order(&a.kategorie), a.bezeichnung.to_lowercase())
            .cmp(&(order(&b.kategorie), b.bezeichnung.to_lowercase()))
    });
    out
}

/// Bester Preis eines Bedarfs: der erste (günstigste gültige) Treffer der Materialzeilen.
fn best_price<'a>(need: &Need, data: &'a LvMaterials) -> Option<&'a SupplierPrice> {
    data.prices
        .iter()
        .filter(|h| need.materials.contains(&h.material_id))
        .filter_map(|h| h.prices.first())
        .min_by(|a, b| a.ep.cmp(&b.ep))
}

fn hits(data: &LvMaterials, material: Uuid) -> &[SupplierPrice] {
    data.prices
        .iter()
        .find(|h| h.material_id == material)
        .map_or(&[], |h| h.prices.as_slice())
}

fn job_busy(d: &LvMaterials) -> bool {
    d.job
        .as_ref()
        .is_some_and(|j| matches!(j.state, JobState::Wartet | JobState::Laeuft))
}

fn price_label(p: &SupplierPrice, needed_until: NaiveDate) -> String {
    let valid = match p.gueltig_bis {
        Some(d) if d < needed_until => format!(", nur bis {}", fmt::date(d)),
        Some(d) => format!(", bis {}", fmt::date(d)),
        None => String::new(),
    };
    format!(
        "{}: {} €/{}{valid}",
        p.supplier.name,
        fmt::ep(p.ep),
        p.einheit
    )
}

#[component]
pub fn MaterialTab(
    lv: Uuid,
    #[prop(into)] positions: Signal<Vec<PosInfo>>,
    /// EP aus der Aufgliederung in den Editor übernehmen: (OZ, EP).
    on_take_ep: Callback<(String, Decimal)>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let data = RwSignal::new(None::<LvMaterials>);
    let load_error = RwSignal::new(None::<String>);
    let company = RwSignal::new(None::<Company>);
    let lv_inquiries = RwSignal::new(Vec::<Inquiry>::new());
    let edit = RwSignal::new(None::<(Option<Uuid>, LvMaterialInput)>);
    let breakdown_oz = RwSignal::new(None::<String>);
    let ask = RwSignal::new(false);
    let pick_oz = RwSignal::new(String::new());
    let base = format!("/lvs/{lv}/materials");
    let base = StoredValue::new(base);

    let set_data = move |d: LvMaterials| {
        load_error.try_set(None);
        data.try_set(Some(d));
    };
    let load = move || {
        spawn_local(async move {
            match api::get::<LvMaterials>(&base.get_value()).await {
                Ok(d) => set_data(d),
                Err(e) => {
                    ctx.handle_error(&e);
                    load_error.try_set(Some(e.message));
                }
            }
        });
    };
    let load_inquiries = move || {
        spawn_local(async move {
            if let Ok(l) = inquiries(Some(lv), None).await {
                lv_inquiries.try_set(l);
            }
        });
    };
    load();
    load_inquiries();
    spawn_local(async move {
        if let Ok(c) = api::company().await {
            company.try_set(Some(c));
        }
    });
    // Solange ausgelesen wird: alle 3 s nachsehen.
    spawn_local(async move {
        loop {
            gloo_timers::future::TimeoutFuture::new(3000).await;
            if data.is_disposed() {
                break;
            }
            if data.with_untracked(|d| d.as_ref().is_some_and(job_busy))
                && let Ok(d) = api::get::<LvMaterials>(&base.get_value()).await
            {
                set_data(d);
            }
        }
    });

    let extract = move || {
        let has_llm = data.with_untracked(|d| {
            d.as_ref()
                .is_some_and(|d| d.materials.iter().any(|m| m.source == MaterialSource::Llm))
        });
        let run = move || {
            spawn_local(async move {
                match api::post::<_, LvMaterials>(&format!("{}/extract", base.get_value()), &())
                    .await
                {
                    Ok(d) => {
                        set_data(d);
                        ctx.ok("Das Auslesen ist eingeplant");
                    }
                    Err(e) => ctx.error(&e),
                }
            });
        };
        if has_llm {
            ctx.confirm(
                "Material neu auslesen?",
                "Ausgelesene Materialzeilen werden ersetzt. Von Hand erfasste Zeilen und gewählte Preise von Hand bleiben.",
                "Neu auslesen",
                false,
                run,
            );
        } else {
            run();
        }
    };
    let remove = move |m: LvMaterial| {
        ctx.confirm(
            "Materialzeile löschen?",
            format!("„{}“ wird aus Position {} entfernt.", m.bezeichnung, m.oz),
            "Löschen",
            true,
            move || {
                let id = m.id;
                spawn_local(async move {
                    match api::delete(&format!("{}/{id}", base.get_value())).await {
                        // Tab inzwischen geschlossen: nicht mehr nachladen.
                        Ok(()) if data.is_disposed() => {}
                        Ok(()) => load(),
                        Err(e) => ctx.error(&e),
                    }
                });
            },
        );
    };
    let new_material = move |oz: String| {
        edit.set(Some((
            None,
            LvMaterialInput {
                oz,
                kategorie: "sonstiges".into(),
                bezeichnung: String::new(),
                einheit: String::new(),
                menge_je_einheit: Decimal::ZERO,
                verlust_pct: Decimal::ZERO,
            },
        )));
    };

    let job_line = move || {
        let d = data.get()?;
        let j = d.job?;
        Some(match j.state {
            JobState::Wartet => view! {
                <div class="callout"><span class="spinner sm"></span>" Wartet auf das Sprachmodell …"</div>
            }.into_any(),
            JobState::Laeuft => {
                let pct = (j.done * 100).checked_div(j.total).unwrap_or(0);
                view! {
                    <div class="callout">
                        <span class="spinner sm"></span>
                        {format!(" Liest den Materialbedarf aus: {} von {} Positionen", j.done, j.total)}
                        <div class="meter buy-meter"><div style=format!("width:{pct}%")></div></div>
                    </div>
                }.into_any()
            }
            JobState::Fehler => view! {
                <div class="callout danger"><Icon icon=Ic::Alert size=16/>
                    {j.error.unwrap_or_else(|| "Das Auslesen ist fehlgeschlagen.".into())}
                </div>
            }.into_any(),
            JobState::Fertig => view! {
                <p class="small muted">{format!(
                    "Ausgelesen am {}. Bitte Mengen und Verluste prüfen.",
                    j.finished_at.map(fmt::datetime).unwrap_or_default()
                )}</p>
            }.into_any(),
        })
    };

    // Positionen mit Material oder Aufgliederung, in LV-Reihenfolge.
    let table = move || {
        let Some(d) = data.get() else {
            return if load_error.with(Option::is_some) {
                ().into_any()
            } else {
                view! { <Skeleton rows=6/> }.into_any()
            };
        };
        let pos = positions.get();
        let c = company.get().unwrap_or_default();
        let shown: Vec<&PosInfo> = pos
            .iter()
            .filter(|p| {
                d.materials.iter().any(|m| m.oz == p.oz)
                    || d.breakdowns.iter().any(|b| b.oz == p.oz)
            })
            .collect();
        if shown.is_empty() {
            return view! {
                <EmptyState icon=Ic::Sparkles title="Noch kein Materialbedarf"
                    text="„Material auslesen“ lässt das Sprachmodell aus den Positionstexten Material, Menge je Einheit und Verlust bestimmen. Zeilen lassen sich auch von Hand anlegen."/>
            }
            .into_any();
        }
        let rows = shown.into_iter().map(|p| {
            let mats: Vec<LvMaterial> = d.materials.iter().filter(|m| m.oz == p.oz).cloned().collect();
            let b = d.breakdowns.iter().find(|b| b.oz == p.oz).cloned();
            let ep = b.as_ref().map(|b| breakdown_sum(b, &mats.iter().collect::<Vec<_>>(), c.mittellohn, c.zuschlag_pct).ep);
            let (oz1, oz2) = (p.oz.clone(), p.oz.clone());
            let qty = p.menge;
            let pos_einheit = p.einheit.clone();
            view! {
                <tr class="buy-pos">
                    <td class="mono">{p.oz.clone()}</td>
                    <td colspan="4">
                        <span class="cell-title">{p.kurztext.clone()}</span>
                        <span class="faint small">{format!(" · {} {}", p.menge.map(|m| fmt::num(m, 0)).unwrap_or_else(|| "–".into()), p.einheit)}</span>
                    </td>
                    <td class="num">{ep.map(|e| view! { <span title="EP aus der Aufgliederung">{fmt::ep(e)}" €"</span> })}</td>
                    <td class="actions">
                        <button class="btn ghost sm" title="EP aus Lohn, Material, Gerät und Fremdleistung" on:click=move |_| breakdown_oz.set(Some(oz1.clone()))>
                            <Icon icon=Ic::Euro size=14/>"Aufgliedern"
                        </button>
                        <button class="icon-btn" title="Material hinzufügen" on:click=move |_| new_material(oz2.clone())><Icon icon=Ic::Plus size=14/></button>
                    </td>
                </tr>
                {mats.into_iter().map(|m| {
                    let total = qty.map(|q| fmt::round(m.menge_mit_verlust() * q, 2));
                    let n_hits = hits(&d, m.id).len();
                    let (m_edit, m_del) = (m.clone(), m.clone());
                    view! {
                        <tr class="buy-mat">
                            <td></td>
                            <td>
                                {m.bezeichnung.clone()}
                                <span class="faint small">{format!(" · {}", category_label(&m.kategorie))}</span>
                                {(m.source == MaterialSource::Llm).then(|| view! { <span class="faint small" title="vom Sprachmodell ausgelesen">" · ausgelesen"</span> })}
                            </td>
                            <td class="num" title=format!("je {pos_einheit} der Position")>{format!("{} {}", fmt::num(m.menge_je_einheit, 0), m.einheit)}</td>
                            <td class="num">{(m.verlust_pct > Decimal::ZERO).then(|| format!("+{}", fmt::pct(m.verlust_pct)))}</td>
                            <td class="num">{total.map(|t| format!("{} {}", fmt::num(t, 0), m.einheit))}</td>
                            <td class="num">{match m.preis {
                                Some(p) => format!("{} €/{}", fmt::ep(p), m.einheit),
                                None if n_hits > 0 => format!("{n_hits} Preise"),
                                None => "–".into(),
                            }}</td>
                            <td class="actions">
                                <button class="icon-btn" title="Bearbeiten" on:click=move |_| edit.set(Some((Some(m_edit.id), LvMaterialInput {
                                    oz: m_edit.oz.clone(),
                                    kategorie: m_edit.kategorie.clone(),
                                    bezeichnung: m_edit.bezeichnung.clone(),
                                    einheit: m_edit.einheit.clone(),
                                    menge_je_einheit: m_edit.menge_je_einheit,
                                    verlust_pct: m_edit.verlust_pct,
                                })))><Icon icon=Ic::Edit size=14/></button>
                                <button class="icon-btn" title="Löschen" on:click=move |_| remove(m_del.clone())><Icon icon=Ic::Trash size=14/></button>
                            </td>
                        </tr>
                    }
                }).collect_view()}
            }
        }).collect_view();
        view! {
            <div class="table-wrap">
                <table class="data compact buy-materials">
                    <thead><tr>
                        <th>"OZ"</th><th>"Position / Material"</th><th class="num">"je Einheit"</th><th class="num">"Verlust"</th>
                        <th class="num">"Gesamt"</th><th class="num">"Preis"</th><th></th>
                    </tr></thead>
                    <tbody>{rows}</tbody>
                </table>
            </div>
        }
        .into_any()
    };

    let need_table = move || {
        let d = data.get()?;
        let list = positions.with(|p| needs(&d.materials, p));
        if list.is_empty() {
            return None;
        }
        Some(view! {
            <div class="table-wrap">
                <table class="data compact">
                    <thead><tr>
                        <th>"Warengruppe"</th><th>"Material"</th><th class="num">"Menge"</th><th>"Einheit"</th>
                        <th>"Positionen"</th><th class="num">"Bester Preis"</th>
                    </tr></thead>
                    <tbody>
                        {list.iter().map(|n| {
                            let best = best_price(n, &d).map(|p| price_label(p, d.needed_until));
                            view! {
                                <tr>
                                    <td class="small">{category_label(&n.kategorie).to_string()}</td>
                                    <td>{n.bezeichnung.clone()}</td>
                                    <td class="num">{fmt::num(n.menge, 0)}</td>
                                    <td>{n.einheit.clone()}</td>
                                    <td class="small mono">{n.positions.join(", ")}</td>
                                    <td class="num small">{best.unwrap_or_else(|| "–".into())}</td>
                                </tr>
                            }
                        }).collect_view()}
                    </tbody>
                </table>
            </div>
        })
    };

    let inquiry_list = move || {
        let l = lv_inquiries.get();
        (!l.is_empty()).then(|| view! {
            <h3 class="buy-subhead">"Preisanfragen zu diesem Angebot"</h3>
            <div class="table-wrap">
                <table class="data compact">
                    <tbody>
                        {l.into_iter().map(|i| {
                            let id = i.id;
                            view! {
                                <tr class="click" tabindex="0" on:click=move |_| ctx.go(Route::Inquiry(id))
                                    on:keydown=move |e| if e.key() == "Enter" { ctx.go(Route::Inquiry(id)) }>
                                    <td class="mono nowrap">{i.nr.clone()}</td>
                                    <td>{i.supplier.name.clone()}</td>
                                    <td><Badge tone=status_tone(i.status) label=i.status.label()/></td>
                                    <td class="num small">{format!(
                                        "{} {}, {} {}",
                                        i.item_count,
                                        if i.item_count == 1 { "Position" } else { "Positionen" },
                                        i.reply_count,
                                        if i.reply_count == 1 { "Antwort" } else { "Antworten" }
                                    )}</td>
                                </tr>
                            }
                        }).collect_view()}
                    </tbody>
                </table>
            </div>
        })
    };

    let pos_options = Signal::derive(move || {
        positions.with(|p| {
            std::iter::once((String::new(), "Position wählen …".to_string()))
                .chain(
                    p.iter()
                        .map(|p| (p.oz.clone(), format!("{} {}", p.oz, p.kurztext))),
                )
                .collect::<Vec<_>>()
        })
    });
    let busy = move || data.with(|d| d.as_ref().is_some_and(job_busy));
    let has_needs = move || data.with(|d| d.as_ref().is_some_and(|d| !d.materials.is_empty()));
    // Auf Ebene des Reiters angelegt: Schließt der Nutzer den Dialog während des Speicherns,
    // kommt das Ergebnis trotzdem an (sonst fehlt die neue Zeile bzw. Anfrage bis zum Neuladen).
    // Schließen tut sich jeder Dialog selbst, damit ein inzwischen geöffneter offen bleibt.
    let material_saved = Callback::new(set_data);
    let breakdown_saved =
        Callback::new(move |(d, take): (LvMaterials, Option<(String, Decimal)>)| {
            set_data(d);
            if let Some(t) = take {
                on_take_ep.try_run(t);
            }
        });
    let inquiries_saved = Callback::new(move |n: usize| {
        ctx.ok(if n == 1 {
            "1 Preisanfrage angelegt".to_string()
        } else {
            format!("{n} Preisanfragen angelegt")
        });
        load_inquiries();
    });

    view! {
        <div class="buy-tab">
            {move || load_error.get().map(|m| view! { <LoadError message=m on_retry=Callback::new(move |_| load())/> })}
            <div class="card">
                <div class="card-head">
                    <h2>"Materialbedarf"</h2>
                    <span class="grow"></span>
                    <button class="btn secondary sm" disabled=busy on:click=move |_| extract()>
                        <Icon icon=Ic::Sparkles size=14/>{move || if has_needs() { "Neu auslesen" } else { "Material auslesen" }}
                    </button>
                </div>
                <div class="card-body">
                    {job_line}
                    {table}
                    <div class="toolbar buy-pick">
                        <SelectField label="Weitere Position" value=pick_oz options=pos_options/>
                        <button class="btn ghost sm" disabled=move || pick_oz.with(String::is_empty)
                            on:click=move |_| new_material(pick_oz.get_untracked())><Icon icon=Ic::Plus size=14/>"Material"</button>
                        <button class="btn ghost sm" disabled=move || pick_oz.with(String::is_empty)
                            on:click=move |_| breakdown_oz.set(Some(pick_oz.get_untracked()))><Icon icon=Ic::Euro size=14/>"Aufgliedern"</button>
                    </div>
                </div>
            </div>
            <div class="card">
                <div class="card-head">
                    <h2>"Gesamtbedarf und Preisanfragen"</h2>
                    <span class="grow"></span>
                    <button class="btn sm" disabled=move || !has_needs() on:click=move |_| ask.set(true)>
                        <Icon icon=Ic::Mail size=14/>"Preise anfragen …"
                    </button>
                </div>
                <div class="card-body">
                    {move || data.with(|d| d.as_ref().map(|d| d.needed_until)).map(|u| view! {
                        <p class="small muted">{format!("Preise müssen bis {} gelten (Abgabetermin plus Bindefrist).", fmt::date(u))}</p>
                    })}
                    {need_table}
                    {inquiry_list}
                </div>
            </div>
            {move || edit.get().map(|(id, input)| view! {
                <MaterialDialog lv id input positions
                    on_close=Callback::new(move |_| edit.set(None))
                    on_saved=material_saved/>
            })}
            {move || breakdown_oz.get().and_then(|oz| {
                let d = data.get_untracked()?;
                let p = positions.with_untracked(|ps| ps.iter().find(|p| p.oz == oz).cloned())?;
                Some(view! {
                    <BreakdownDialog lv pos=p data=d company=company.get_untracked().unwrap_or_default()
                        on_close=Callback::new(move |_| breakdown_oz.set(None))
                        on_saved=breakdown_saved/>
                })
            })}
            {move || ask.get().then(|| data.get_untracked().map(|d| {
                let list = positions.with_untracked(|p| needs(&d.materials, p));
                view! {
                    <InquiryDialog lv needs=list needed_until=d.needed_until
                        on_close=Callback::new(move |_| ask.set(false))
                        on_saved=inquiries_saved/>
                }
            }))}
        </div>
    }
}

#[component]
fn MaterialDialog(
    lv: Uuid,
    id: Option<Uuid>,
    input: LvMaterialInput,
    positions: Signal<Vec<PosInfo>>,
    on_close: Callback<()>,
    on_saved: Callback<LvMaterials>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let oz = RwSignal::new(input.oz);
    let kategorie = RwSignal::new(input.kategorie);
    let bezeichnung = RwSignal::new(input.bezeichnung);
    let einheit = RwSignal::new(input.einheit);
    let menge = RwSignal::new(input.menge_je_einheit);
    let verlust = RwSignal::new(input.verlust_pct);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let pos_options = Signal::derive(move || {
        positions.with(|p| {
            p.iter()
                .map(|p| (p.oz.clone(), format!("{} {}", p.oz, p.kurztext)))
                .collect::<Vec<_>>()
        })
    });
    let cat_options: Vec<(String, String)> = MATERIAL_CATEGORIES
        .iter()
        .map(|(k, l)| (k.to_string(), l.to_string()))
        .collect();
    let pos_unit = move || {
        positions.with(|p| {
            p.iter()
                .find(|p| p.oz == oz.get())
                .map(|p| p.einheit.clone())
                .unwrap_or_default()
        })
    };
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let body = LvMaterialInput {
            oz: oz.get_untracked(),
            kategorie: kategorie.get_untracked(),
            bezeichnung: bezeichnung.get_untracked().trim().to_string(),
            einheit: einheit.get_untracked().trim().to_string(),
            menge_je_einheit: menge.get_untracked(),
            verlust_pct: verlust.get_untracked(),
        };
        let msg = if body.bezeichnung.is_empty() || body.einheit.is_empty() {
            Some("Bitte Bezeichnung und Einheit angeben.")
        } else if body.menge_je_einheit <= Decimal::ZERO {
            Some("Die Menge je Einheit muss größer 0 sein.")
        } else if body.verlust_pct < Decimal::ZERO || body.verlust_pct >= Decimal::ONE_HUNDRED {
            Some("Der Verlust muss zwischen 0 und 99 % liegen.")
        } else {
            None
        };
        if let Some(m) = msg {
            error.set(Some(m.into()));
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let res = match id {
                Some(mid) => {
                    api::put::<_, LvMaterials>(&format!("/lvs/{lv}/materials/{mid}"), &body).await
                }
                None => api::post::<_, LvMaterials>(&format!("/lvs/{lv}/materials"), &body).await,
            };
            busy.try_set(false);
            match res {
                Ok(d) => {
                    on_saved.try_run(d);
                    on_close.try_run(());
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    error.try_set(Some(e.message));
                }
            }
        });
    };
    let form_id = format!("mat-form-{}", next_id());
    let form_ref = form_id.clone();
    let footer: ChildrenFn = Arc::new(move || {
        view! {
            <span class="grow"></span>
            <button type="button" class="btn ghost" on:click=move |_| on_close.run(())>"Abbrechen"</button>
            <button type="submit" class="btn" form=form_ref.clone() disabled=move || busy.get()>
                <Icon icon=Ic::Check size=16/>{if id.is_some() { "Speichern" } else { "Anlegen" }}
            </button>
        }
        .into_any()
    });
    let title = if id.is_some() {
        "Material bearbeiten"
    } else {
        "Material hinzufügen"
    };
    view! {
        <Modal title=title.to_string() on_close footer>
            <form id=form_id novalidate=true on:submit=submit>
                {move || error.get().map(|m| view! { <div class="msg err" role="alert">{m}</div> })}
                <div class="form-grid">
                    <div class="span-2"><SelectField label="Position" value=oz options=pos_options/></div>
                    <div class="span-2"><TextField label="Bezeichnung" value=bezeichnung required=true autofocus=true maxlength=300 placeholder="z. B. Schotter 0/32"/></div>
                    <SelectField label="Warengruppe" value=kategorie options=cat_options/>
                    <TextField label="Einheit des Materials" value=einheit required=true maxlength=20 placeholder="t, m³, Stk, m²"/>
                    <div>
                        <DecimalField label="Menge je Einheit der Position" value=menge/>
                        <span class="field-hint">{move || format!("Materialeinheiten je {} der Position, z. B. 0,45 t je m²", pos_unit())}</span>
                    </div>
                    <DecimalField label="Verlust / Verschnitt" value=verlust suffix="%"/>
                </div>
            </form>
        </Modal>
    }
}

/// Preiswahl einer Materialzeile in der Aufgliederung.
#[derive(Clone, Copy)]
struct PriceChoice {
    material: Uuid,
    /// `none`, `hand` oder die ID eines Lieferantenpreises.
    choice: RwSignal<String>,
    hand: RwSignal<Decimal>,
}

#[component]
fn BreakdownDialog(
    lv: Uuid,
    pos: PosInfo,
    data: LvMaterials,
    company: Company,
    on_close: Callback<()>,
    on_saved: Callback<(LvMaterials, Option<(String, Decimal)>)>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let mats: Vec<LvMaterial> = data
        .materials
        .iter()
        .filter(|m| m.oz == pos.oz)
        .cloned()
        .collect();
    let b = data
        .breakdowns
        .iter()
        .find(|b| b.oz == pos.oz)
        .cloned()
        .unwrap_or_default();
    let minuten = RwSignal::new(b.minuten);
    let geraet = RwSignal::new(b.geraet);
    let fremd = RwSignal::new(b.fremd);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let needed_until = data.needed_until;

    let choices: Vec<PriceChoice> = mats
        .iter()
        .map(|m| {
            let choice = match (m.preis_ref, m.preis) {
                (Some(r), Some(_)) if hits(&data, m.id).iter().any(|p| p.id == r) => r.to_string(),
                (_, Some(_)) => "hand".into(),
                (_, None) => "none".into(),
            };
            PriceChoice {
                material: m.id,
                choice: RwSignal::new(choice),
                hand: RwSignal::new(m.preis.unwrap_or_default()),
            }
        })
        .collect();
    let all_hits: Vec<(Uuid, Vec<SupplierPrice>)> = mats
        .iter()
        .map(|m| (m.id, hits(&data, m.id).to_vec()))
        .collect();
    let all_hits = StoredValue::new(all_hits);
    let choices = StoredValue::new(choices);
    let mats = StoredValue::new(mats);

    // Gewählter Preis je Materialzeile: (Preis, Lieferantenpreis).
    let picked = move |c: &PriceChoice| -> (Option<Decimal>, Option<Uuid>) {
        let v = c.choice.get();
        match v.as_str() {
            "none" => (None, None),
            "hand" => (Some(c.hand.get()), None),
            id => all_hits.with_value(|h| {
                h.iter()
                    .find(|(m, _)| *m == c.material)
                    .and_then(|(_, ps)| ps.iter().find(|p| p.id.to_string() == id))
                    .map_or((None, None), |p| (Some(p.ep), Some(p.id)))
            }),
        }
    };
    let (mittellohn, zuschlag) = (company.mittellohn, company.zuschlag_pct);
    let pos_oz = StoredValue::new(pos.oz.clone());
    let oz = pos.oz.clone();
    let sum = Memo::new(move |_| {
        let priced: Vec<LvMaterial> = mats.with_value(|ms| {
            choices.with_value(|cs| {
                ms.iter()
                    .zip(cs)
                    .map(|(m, c)| LvMaterial {
                        preis: picked(c).0,
                        ..m.clone()
                    })
                    .collect()
            })
        });
        let b = Breakdown {
            oz: oz.clone(),
            minuten: minuten.get(),
            geraet: geraet.get(),
            fremd: fremd.get(),
        };
        breakdown_sum(&b, &priced.iter().collect::<Vec<_>>(), mittellohn, zuschlag)
    });

    let save = move |take: bool| {
        if busy.get_untracked() {
            return;
        }
        let prices: Vec<MaterialPrice> = choices.with_value(|cs| {
            cs.iter()
                .map(|c| {
                    let (preis, preis_ref) = untrack(|| picked(c));
                    MaterialPrice {
                        material_id: c.material,
                        preis,
                        preis_ref,
                    }
                })
                .collect()
        });
        let body = BreakdownInput {
            minuten: minuten.get_untracked(),
            geraet: geraet.get_untracked(),
            fremd: fremd.get_untracked(),
            prices,
        };
        let ep = sum.get_untracked().ep;
        if take && ep <= Decimal::ZERO {
            error.set(Some(
                "Der EP aus der Aufgliederung ist 0 €; nichts zu übernehmen.".into(),
            ));
            return;
        }
        let oz = pos_oz.get_value();
        busy.set(true);
        spawn_local(async move {
            let res = api::put::<_, LvMaterials>(
                &format!("/lvs/{lv}/breakdown/{}", api::encode(&oz)),
                &body,
            )
            .await;
            busy.try_set(false);
            match res {
                Ok(d) => {
                    on_saved.try_run((d, take.then_some((oz, ep))));
                    on_close.try_run(());
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    error.try_set(Some(e.message));
                }
            }
        });
    };

    let footer: ChildrenFn = Arc::new(move || {
        view! {
            <span class="grow"></span>
            <button type="button" class="btn ghost" on:click=move |_| on_close.run(())>"Abbrechen"</button>
            <button type="button" class="btn secondary" disabled=move || busy.get() on:click=move |_| save(false)>"Speichern"</button>
            <button type="button" class="btn" disabled=move || busy.get() on:click=move |_| save(true)>
                <Icon icon=Ic::Check size=16/>"Speichern und EP übernehmen"
            </button>
        }
        .into_any()
    });
    let unit = pos.einheit.clone();
    let title = format!("Aufgliederung {} {}", pos.oz, pos.kurztext);
    let money = |d: Decimal| format!("{} €", fmt::ep(d));
    view! {
        <Modal title on_close wide=true footer>
            {move || error.get().map(|m| view! { <div class="msg err" role="alert">{m}</div> })}
            {(mittellohn <= Decimal::ZERO).then(|| view! {
                <div class="msg warn">"Kein Mittellohn hinterlegt: Der Lohn zählt mit 0 €. Ein Administrator setzt ihn unter Einstellungen → Firmendaten → Kalkulation."</div>
            })}
            <p class="small muted">{format!("Alle Beträge je {} der Position.", if unit.is_empty() { "Einheit" } else { &unit })}</p>
            <div class="form-grid">
                <DecimalField label="Lohn" value=minuten suffix="min" hint=format!("Mittellohn {} €/h", fmt::ep(mittellohn))/>
                <DecimalField label="Gerät" value=geraet suffix="€"/>
                <DecimalField label="Fremdleistung" value=fremd suffix="€"/>
            </div>
            {move || (!mats.with_value(Vec::is_empty)).then(|| view! {
                <table class="data compact buy-bd-mats">
                    <thead><tr><th>"Material"</th><th class="num">"Menge"</th><th>"Preis"</th><th class="num">"Kosten"</th></tr></thead>
                    <tbody>
                        {mats.get_value().into_iter().zip(choices.get_value()).map(|(m, c)| {
                            let options = all_hits.with_value(|h| {
                                let ps = h.iter().find(|(id, _)| *id == m.id).map(|(_, ps)| ps.clone()).unwrap_or_default();
                                std::iter::once(("none".to_string(), "kein Preis".to_string()))
                                    .chain(ps.iter().map(|p| (p.id.to_string(), price_label(p, needed_until))))
                                    .chain(std::iter::once(("hand".to_string(), "von Hand …".to_string())))
                                    .collect::<Vec<_>>()
                            });
                            let menge = m.menge_mit_verlust();
                            let cost = move || picked(&c).0.map(|p| fmt::ep(fmt::round(menge * p, 2)) + " €").unwrap_or_else(|| "–".into());
                            view! {
                                <tr>
                                    <td>{m.bezeichnung.clone()}</td>
                                    <td class="num">{format!("{} {}", fmt::num(fmt::round(menge, 3), 0), m.einheit)}</td>
                                    <td class="buy-bd-price">
                                        <select aria-label="Preis" prop:value=move || c.choice.get() on:change=move |e| c.choice.set(event_target_value(&e))>
                                            {options.into_iter().map(|(v, l)| {
                                                let sel = c.choice.get_untracked() == v;
                                                view! { <option value=v selected=sel>{l}</option> }
                                            }).collect_view()}
                                        </select>
                                        {move || (c.choice.get() == "hand").then(|| view! {
                                            <DecimalField label=format!("€ je {}", m.einheit) value=c.hand/>
                                        })}
                                    </td>
                                    <td class="num">{cost}</td>
                                </tr>
                            }
                        }).collect_view()}
                    </tbody>
                </table>
            })}
            {move || {
                let s = sum.get();
                view! {
                    <dl class="offer-sum buy-bd-sum">
                        <dt>"Lohn"</dt><dd>{money(s.lohn)}</dd>
                        <dt>{if s.ohne_preis > 0 { format!("Material ({} ohne Preis)", s.ohne_preis) } else { "Material".into() }}</dt><dd>{money(s.material)}</dd>
                        <dt>"Gerät"</dt><dd>{money(s.geraet)}</dd>
                        <dt>"Fremdleistung"</dt><dd>{money(s.fremd)}</dd>
                        <dt>{format!("Zuschlag {}", fmt::pct(zuschlag))}</dt>
                        <dd>{money(s.ep - s.lohn - s.material - s.geraet - s.fremd)}</dd>
                        <dt class="strong">"EP"</dt><dd class="strong">{money(s.ep)}</dd>
                    </dl>
                }
            }}
        </Modal>
    }
}

#[component]
fn InquiryDialog(
    lv: Uuid,
    needs: Vec<Need>,
    needed_until: NaiveDate,
    on_close: Callback<()>,
    on_saved: Callback<usize>,
) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let chosen = RwSignal::new(vec![true; needs.len()]);
    let needs = StoredValue::new(needs);
    let list = RwSignal::new(None::<Vec<Supplier>>);
    let picked = RwSignal::new(Vec::<Uuid>::new());
    let reply_by = RwSignal::new(Some(fmt::today() + chrono::Duration::days(7)));
    let valid_until = RwSignal::new(Some(needed_until));
    let message = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    spawn_local(async move {
        match suppliers("", false).await {
            Ok(l) => {
                list.try_set(Some(l));
            }
            Err(e) => {
                ctx.handle_error(&e);
                error.try_set(Some(e.message));
            }
        }
    });

    // Je gewähltem Lieferanten die gewählten Bedarfe seiner Warengruppen.
    let groups = move || -> Vec<(Supplier, Vec<InquiryItem>)> {
        let sel = chosen.get();
        let p = picked.get();
        list.with(|l| {
            l.iter()
                .flatten()
                .filter(|s| p.contains(&s.id))
                .map(|s| {
                    let items = needs.with_value(|ns| {
                        ns.iter()
                            .zip(&sel)
                            .filter(|(n, on)| **on && serves(s, &n.kategorie))
                            .map(|(n, _)| InquiryItem {
                                bezeichnung: n.bezeichnung.clone(),
                                einheit: n.einheit.clone(),
                                menge: n.menge,
                            })
                            .collect::<Vec<_>>()
                    });
                    (s.clone(), items)
                })
                .collect()
        })
    };
    let submit = move || {
        if busy.get_untracked() {
            return;
        }
        let g: Vec<InquiryGroup> = untrack(groups)
            .into_iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(s, items)| InquiryGroup {
                supplier_id: s.id,
                items,
            })
            .collect();
        if g.is_empty() {
            error.set(Some("Bitte mindestens einen Lieferanten wählen, der eines der gewählten Materialien führt.".into()));
            return;
        }
        let body = InquiryCreate {
            lv_id: Some(lv),
            reply_by: reply_by.get_untracked(),
            valid_until: valid_until.get_untracked(),
            message: message.get_untracked(),
            groups: g,
        };
        busy.set(true);
        spawn_local(async move {
            let res = api::post::<_, Vec<Inquiry>>("/inquiries", &body).await;
            busy.try_set(false);
            match res {
                Ok(l) => {
                    on_saved.try_run(l.len());
                    on_close.try_run(());
                }
                Err(e) => {
                    ctx.handle_error(&e);
                    error.try_set(Some(e.message));
                }
            }
        });
    };
    let toggle = move |id: Uuid| {
        picked.update(|p| {
            if let Some(i) = p.iter().position(|x| *x == id) {
                p.remove(i);
            } else {
                p.push(id);
            }
        });
    };
    let count = move || groups().iter().filter(|(_, i)| !i.is_empty()).count();
    let footer: ChildrenFn = Arc::new(move || {
        view! {
            <span class="muted small">{move || match count() {
                0 => "Noch kein Lieferant gewählt".to_string(),
                1 => "1 Anfrage wird angelegt".to_string(),
                n => format!("{n} Anfragen werden angelegt"),
            }}</span>
            <span class="grow"></span>
            <button type="button" class="btn ghost" on:click=move |_| on_close.run(())>"Abbrechen"</button>
            <button type="button" class="btn" disabled=move || busy.get() || count() == 0 on:click=move |_| submit()>
                <Icon icon=Ic::Check size=16/>"Anfragen anlegen"
            </button>
        }
        .into_any()
    });

    view! {
        <Modal title="Preise anfragen".to_string() on_close wide=true footer>
            {move || error.get().map(|m| view! { <div class="msg err" role="alert">{m}</div> })}
            <p class="small muted">"Je Lieferant entsteht eine Anfrage mit den gewählten Materialien seiner Warengruppen. Versendet wird danach auf der Seite der Anfrage."</p>
            <h3 class="buy-subhead">"Materialien"</h3>
            <div class="buy-checklist">
                {needs.get_value().into_iter().enumerate().map(|(i, n)| view! {
                    <label class="check">
                        <input type="checkbox" prop:checked=move || chosen.with(|c| c[i])
                            on:change=move |e| chosen.update(|c| c[i] = event_target_checked(&e))/>
                        <span>{format!("{} {} {}", fmt::num(n.menge, 0), n.einheit, n.bezeichnung)}</span>
                        <span class="faint small">{category_label(&n.kategorie).to_string()}</span>
                    </label>
                }).collect_view()}
            </div>
            <h3 class="buy-subhead">"Lieferanten"</h3>
            {move || match list.get() {
                None => view! { <Skeleton rows=3/> }.into_any(),
                Some(l) if l.is_empty() => view! {
                    <p class="small muted">"Noch keine Lieferanten. Sie werden unter Einkauf → Lieferanten angelegt."</p>
                }.into_any(),
                Some(l) => view! {
                    <div class="buy-checklist">
                        {l.into_iter().map(|s| {
                            let id = s.id;
                            let n = needs.with_value(|ns| ns.iter().filter(|n| serves(&s, &n.kategorie)).count());
                            let detail = format!(
                                "{} · führt {n} der Materialien",
                                if s.email.is_empty() { "ohne E-Mail" } else { s.email.as_str() }
                            );
                            view! {
                                <label class="check" class:muted=n == 0>
                                    <input type="checkbox" disabled=n == 0 prop:checked=move || picked.with(|p| p.contains(&id))
                                        on:change=move |_| toggle(id)/>
                                    <span>{s.name.clone()}</span>
                                    <span class="faint small">{detail}</span>
                                </label>
                            }
                        }).collect_view()}
                    </div>
                }.into_any(),
            }}
            <div class="form-grid">
                <DateField label="Antwort erbeten bis" value=reply_by/>
                <DateField label="Preise gültig bis mindestens" value=valid_until/>
                <div class="span-2"><TextArea label="Nachricht (optional)" value=message rows=3 placeholder="z. B. Lieferung frei Baustelle in 12345 Musterstadt"/></div>
            </div>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn mat(oz: &str, bez: &str, einheit: &str, je: &str, verlust: &str) -> LvMaterial {
        LvMaterial {
            id: Uuid::from_u128(u128::from(next_id())),
            oz: oz.into(),
            kategorie: "schuettgut".into(),
            bezeichnung: bez.into(),
            einheit: einheit.into(),
            menge_je_einheit: d(je),
            verlust_pct: d(verlust),
            preis: None,
            preis_ref: None,
            source: MaterialSource::Manuell,
        }
    }

    fn pos(oz: &str, menge: Option<&str>) -> PosInfo {
        PosInfo {
            oz: oz.into(),
            kurztext: String::new(),
            menge: menge.map(d),
            einheit: "m2".into(),
        }
    }

    #[test]
    fn needs_are_summed_over_positions() {
        let ms = [
            mat("01.0010", "Schotter 0/32", "t", "0.4", "5"),
            mat("01.0020", " schotter 0/32 ", "T", "0.2", "0"),
            mat("01.0030", "Schotter 0/32", "t", "1", "0"),
            mat("01.0010", "Splitt 2/5", "t", "0.05", "0"),
        ];
        let ps = [
            pos("01.0010", Some("100")),
            pos("01.0020", Some("10")),
            pos("01.0030", None),
        ];
        let n = needs(&ms, &ps);
        assert_eq!(n.len(), 2);
        // 0,4 · 1,05 · 100 + 0,2 · 10 = 44; Position ohne Menge zählt nicht.
        assert_eq!(n[0].bezeichnung, "Schotter 0/32");
        assert_eq!(n[0].menge, d("44"));
        assert_eq!(n[0].positions, vec!["01.0010", "01.0020"]);
        assert_eq!(n[1].menge, d("5"));
        // Aufrunden auf zwei Stellen.
        let n = needs(
            &[mat("01.0010", "Sand", "t", "0.0001", "0")],
            &[pos("01.0010", Some("1"))],
        );
        assert_eq!(n[0].menge, d("0.01"));
    }
}
