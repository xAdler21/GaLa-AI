//! Einkauf: Lieferanten, Materialbedarf, Anfragen, Antworten, Lieferantenpreise, Aufgliederung.
//! Läuft nur mit `GALA_TEST_DATABASE_URL` (Wegwerf-Datenbank, wird migriert).

use chrono::NaiveDate;
use db::inquiries::{InquiryFilter, ItemData, NewInquiry, NewReply, ParsedPrice};
use db::lvs::{LvStats, NewLv};
use db::materials::{BreakdownRow, MaterialData};
use db::suppliers::SupplierData;
use uuid::Uuid;

fn day(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

#[tokio::test]
async fn einkauf_kreislauf() {
    let Ok(url) = std::env::var("GALA_TEST_DATABASE_URL") else {
        return;
    };
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO app_user (username, pw_hash, role) VALUES ('ek-test-' || gen_random_uuid(), 'x', 'kalkulator') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let marker = Uuid::new_v4().simple().to_string();

    // Lieferant
    let sup = db::suppliers::insert(
        &pool,
        &SupplierData {
            name: format!("Baustoff {marker}"),
            email: "angebot@baustoff.test".into(),
            categories: vec!["pflaster".into(), "schuettgut".into()],
            ..Default::default()
        },
        user,
    )
    .await
    .unwrap();
    assert_eq!(sup.categories, ["pflaster", "schuettgut"]);
    let found = db::suppliers::list(&pool, Some(&marker), false, 10)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);

    // Angebot mit Materialbedarf
    let lv = db::lvs::insert(
        &pool,
        NewLv {
            name: "Einkauf-Test",
            format: "X83",
            file_name: "x.x83",
            original: b"x",
            lv: serde_json::json!({}),
            warnings: serde_json::json!([]),
            stats: LvStats {
                positions: 1,
                priced: 0,
                total: "0".into(),
            },
            created_by: user,
            project_id: None,
        },
    )
    .await
    .unwrap();
    let mat = |b: &str, menge: &str| MaterialData {
        oz: "01.0010".into(),
        kategorie: "pflaster".into(),
        bezeichnung: b.into(),
        einheit: "m2".into(),
        menge_je_einheit: menge.into(),
        verlust_pct: "3".into(),
    };
    let manual = db::materials::insert(&pool, lv, &mat("Splitt 2/5", "0.05"), "manuell")
        .await
        .unwrap();
    db::materials::replace_llm(&pool, lv, "01.0010", &[mat("Betonpflaster 20x10x8", "1")])
        .await
        .unwrap();
    // Erneutes Auslesen ersetzt nur die ausgelesenen Zeilen.
    db::materials::replace_llm(
        &pool,
        lv,
        "01.0010",
        &[mat(&format!("Betonpflaster {marker}"), "1.0")],
    )
    .await
    .unwrap();
    let list = db::materials::list(&pool, lv).await.unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(
        list.iter()
            .any(|m| m.id == manual.id && m.source == "manuell")
    );
    let llm_row = list.iter().find(|m| m.source == "llm").unwrap().clone();
    assert_eq!(llm_row.menge_je_einheit, "1.0");

    // Auslesen: anfordern, doppelt anfordern, nehmen, fertig.
    assert!(db::materials::job_request(&pool, lv, user).await.unwrap());
    assert!(!db::materials::job_request(&pool, lv, user).await.unwrap());
    let mut claimed = None;
    while let Some(id) = db::materials::job_claim(&pool).await.unwrap() {
        if id == lv {
            claimed = Some(id);
            break;
        }
        db::materials::job_finish(&pool, id, None).await.unwrap();
    }
    assert_eq!(claimed, Some(lv));
    db::materials::job_progress(&pool, lv, 1, 1).await.unwrap();
    db::materials::job_finish(&pool, lv, None).await.unwrap();
    let job = db::materials::job(&pool, lv).await.unwrap().unwrap();
    assert_eq!((job.state.as_str(), job.done, job.total), ("fertig", 1, 1));
    assert!(db::materials::job_request(&pool, lv, user).await.unwrap());
    db::materials::job_finish(&pool, lv, Some("LLM nicht erreichbar"))
        .await
        .unwrap();

    // Anfrage mit Nummer, Zeilen, Versand
    let items = [ItemData {
        bezeichnung: format!("Betonpflaster {marker}"),
        einheit: "m2".into(),
        menge: "123.6".into(),
    }];
    let ids = db::inquiries::create(
        &pool,
        &[NewInquiry {
            lv_id: Some(lv),
            supplier_id: sup.id,
            reply_by: Some(day("2026-12-20")),
            valid_until: Some(day("2027-02-28")),
            message: "Bitte um Angebot",
            items: &items,
        }],
        user,
    )
    .await
    .unwrap();
    let inq = db::inquiries::get(&pool, ids[0]).await.unwrap().unwrap();
    assert!(inq.nr.starts_with("ANF-"), "{}", inq.nr);
    assert_eq!((inq.status.as_str(), inq.item_count), ("entwurf", 1));
    assert_eq!(inq.lv_name.as_deref(), Some("Einkauf-Test"));
    assert_eq!(
        db::inquiries::find_by_nr(&pool, &inq.nr.to_lowercase())
            .await
            .unwrap(),
        Some(inq.id)
    );
    let it = db::inquiries::items(&pool, inq.id).await.unwrap();
    assert_eq!(it[0].menge, "123.6");
    db::inquiries::mark_sent(&pool, inq.id, "selbst", None)
        .await
        .unwrap();
    let by_lv = db::inquiries::list(
        &pool,
        &InquiryFilter {
            lv_id: Some(lv),
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(by_lv[0].status, "versendet");

    // Antwort: dieselbe Mail nur einmal, Status beantwortet.
    let msg_id = format!("<{marker}@baustoff.test>");
    let reply = NewReply {
        inquiry_id: inq.id,
        source: "mail",
        message_id: Some(&msg_id),
        from_addr: "angebot@baustoff.test",
        subject: &format!("AW: {}", inq.nr),
        received_at: None,
        body: "Pflaster 18,90 €/m²",
        files: serde_json::json!([]),
        text: "Pflaster 18,90 €/m²",
        created_by: None,
    };
    // Abwesenheitsnotiz: gespeichert, aber ohne Statuswechsel und ohne Auslesen.
    let auto_msg = format!("<auto-{marker}@baustoff.test>");
    let auto = NewReply {
        message_id: Some(&auto_msg),
        ..reply.clone()
    };
    let aid = db::inquiries::add_reply(&pool, &auto, Some("Automatische Antwort"))
        .await
        .unwrap()
        .unwrap();
    let a = db::inquiries::reply(&pool, aid).await.unwrap().unwrap();
    assert_eq!(
        (a.parse_state.as_str(), a.parse_error.as_deref()),
        ("fehler", Some("Automatische Antwort"))
    );
    assert_eq!(
        db::inquiries::get(&pool, inq.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "versendet"
    );
    let rid = db::inquiries::add_reply(&pool, &reply, None)
        .await
        .unwrap()
        .unwrap();
    assert!(
        db::inquiries::add_reply(&pool, &reply, None)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        db::inquiries::get(&pool, inq.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "beantwortet"
    );
    // Auslesen: andere offene Antworten (aus früheren Läufen) überspringen.
    let mut got = None;
    while let Some(r) = db::inquiries::claim_reply(&pool).await.unwrap() {
        if r.id == rid {
            got = Some(r);
            break;
        }
        db::inquiries::finish_reply(&pool, r.id, Err("Test"))
            .await
            .unwrap();
    }
    assert_eq!(got.unwrap().parse_state, "laeuft");
    let parsed = [ParsedPrice {
        bezeichnung: format!("Betonpflaster {marker} grau"),
        einheit: "m2".into(),
        ep: "18.90".into(),
        mindestmenge: None,
        gueltig_bis: Some(day("2027-03-31")),
        hinweis: "frei Baustelle".into(),
    }];
    db::inquiries::finish_reply(&pool, rid, Ok(&parsed))
        .await
        .unwrap();
    // Erneutes Auslesen ersetzt die Vorschläge statt zu verdoppeln.
    assert!(db::inquiries::requeue_reply(&pool, rid).await.unwrap());
    db::inquiries::finish_reply(&pool, rid, Ok(&parsed))
        .await
        .unwrap();
    let prices = db::supplier_prices::for_inquiry(&pool, inq.id)
        .await
        .unwrap();
    assert_eq!(prices.len(), 1);
    assert_eq!(prices[0].status, "vorschlag");
    assert_eq!(prices[0].inquiry_nr.as_deref(), Some(inq.nr.as_str()));

    // Vorschläge zählen nicht, erst bestätigt; abgelaufene nicht.
    let texts = [format!("Betonpflaster {marker}")];
    assert!(
        db::supplier_prices::similar(&pool, &texts, day("2027-01-01"), 5)
            .await
            .unwrap()
            .is_empty()
    );
    let mut d = db::supplier_prices::PriceData {
        supplier_id: sup.id,
        inquiry_id: Some(inq.id),
        bezeichnung: prices[0].bezeichnung.clone(),
        einheit: "m2".into(),
        ep: "18.50".into(),
        mindestmenge: Some("100".into()),
        gueltig_bis: Some(day("2027-03-31")),
        hinweis: "frei Baustelle".into(),
    };
    assert!(
        db::supplier_prices::confirm(&pool, prices[0].id, &d, user)
            .await
            .unwrap()
    );
    let hits = db::supplier_prices::similar(&pool, &texts, day("2027-01-01"), 5)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].ep.as_str(), hits[0].query_idx), ("18.50", 1));
    assert!(
        db::supplier_prices::similar(&pool, &texts, day("2027-04-01"), 5)
            .await
            .unwrap()
            .is_empty()
    );
    // Bestätigte Preise überleben ein erneutes Auslesen und kommen nicht als Vorschlag wieder.
    assert!(db::inquiries::requeue_reply(&pool, rid).await.unwrap());
    let again = [ParsedPrice {
        bezeichnung: d.bezeichnung.clone(),
        einheit: "m2".into(),
        ep: "18.5".into(),
        mindestmenge: None,
        gueltig_bis: None,
        hinweis: String::new(),
    }];
    db::inquiries::finish_reply(&pool, rid, Ok(&again))
        .await
        .unwrap();
    assert_eq!(
        db::supplier_prices::for_inquiry(&pool, inq.id)
            .await
            .unwrap()
            .len(),
        1
    );
    let found = db::supplier_prices::search(&pool, Some(&marker), None, 10)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    d.bezeichnung = format!("Splitt {marker}");
    d.inquiry_id = None;
    let manual_price = db::supplier_prices::insert(&pool, &d, user).await.unwrap();

    // Aufgliederung mit Materialpreis aus dem Cache.
    let b = BreakdownRow {
        oz: "01.0010".into(),
        minuten: "12".into(),
        geraet: "1.5".into(),
        fremd: "0".into(),
    };
    db::materials::save_breakdown(
        &pool,
        lv,
        &b,
        &[
            (llm_row.id, Some("18.50".into()), Some(hits[0].id)),
            (manual.id, Some("2".into()), Some(manual_price)),
        ],
        user,
    )
    .await
    .unwrap();
    assert_eq!(db::materials::breakdowns(&pool, lv).await.unwrap(), [b]);
    let list = db::materials::list(&pool, lv).await.unwrap();
    let priced = list.iter().find(|m| m.id == llm_row.id).unwrap();
    assert_eq!(priced.preis.as_deref(), Some("18.50"));
    assert_eq!(priced.preis_ref, Some(hits[0].id));
    // Gelöschter Lieferantenpreis: Betrag bleibt, Verweis nicht.
    assert!(
        db::supplier_prices::delete(&pool, manual_price)
            .await
            .unwrap()
    );
    let list = db::materials::list(&pool, lv).await.unwrap();
    let m = list.iter().find(|m| m.id == manual.id).unwrap();
    assert_eq!((m.preis.as_deref(), m.preis_ref), (Some("2"), None));
    // Neu auslesen: Zeilen mit gewähltem Preis bleiben, ihre Dubletten entfallen.
    db::materials::replace_llm(
        &pool,
        lv,
        "01.0010",
        &[
            mat(&format!("BETONPFLASTER {marker}"), "1.2"),
            mat("Kantenstein 100x25x8", "0.5"),
        ],
    )
    .await
    .unwrap();
    let list = db::materials::list(&pool, lv).await.unwrap();
    assert_eq!(list.len(), 3, "{list:?}");
    let kept = list.iter().find(|m| m.id == llm_row.id).unwrap();
    assert_eq!(kept.preis.as_deref(), Some("18.50"));
    assert!(
        list.iter()
            .any(|m| m.bezeichnung == "Kantenstein 100x25x8" && m.source == "llm")
    );

    // Lieferant mit Anfragen lässt sich nicht löschen.
    let err = db::suppliers::delete(&pool, sup.id).await.unwrap_err();
    assert!(db::is_fk_violation(&err), "{err}");
    // Angebot löschen: Material und Aufgliederung gehen mit, die Anfrage bleibt ohne LV.
    db::lvs::delete(&pool, lv).await.unwrap();
    let inq = db::inquiries::get(&pool, inq.id).await.unwrap().unwrap();
    assert_eq!(inq.lv_id, None);
    assert!(db::materials::list(&pool, lv).await.unwrap().is_empty());
    assert!(db::inquiries::delete(&pool, inq.id).await.unwrap());
    assert!(db::suppliers::delete(&pool, sup.id).await.unwrap());
    sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
}
