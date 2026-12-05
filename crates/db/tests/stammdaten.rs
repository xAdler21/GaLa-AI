//! Kunden, Projekte, Angebotsdaten, Wiedervorlagen und Preisauskunft gegen eine echte
//! Datenbank. Läuft nur mit `GALA_TEST_DATABASE_URL` (Wegwerf-Datenbank, wird migriert).
//! Andere Tests laufen evtl. gleichzeitig: geprüft werden nur eigene Datensätze, globale
//! Kennzahlen nur auf Lesbarkeit (fremde Läufe ändern sie jederzeit).

use chrono::{Duration, Utc};
use db::PgPool;
use db::customers::CustomerData;
use db::lvs::{LvFilter, LvMeta, LvStats, NewLv};
use db::projects::{ProjectData, ProjectFilter};
use db::reminders::{ReminderData, ReminderFilter};
use uuid::Uuid;

async fn pool() -> Option<PgPool> {
    let url = std::env::var("GALA_TEST_DATABASE_URL").ok()?;
    let pool = db::connect(&url).await.unwrap();
    db::migrate(&pool).await.unwrap();
    Some(pool)
}

/// Eindeutiges Kürzel, damit sich parallele Läufe nicht in die Quere kommen.
fn tag() -> String {
    Uuid::new_v4().simple().to_string()[22..].to_string()
}

async fn user(pool: &PgPool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO app_user (username, pw_hash, role) \
         VALUES ('stamm-' || gen_random_uuid(), 'x', 'kalkulator') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

fn customer(name: &str) -> CustomerData {
    CustomerData {
        kind: "privat".into(),
        name: name.into(),
        city: "Regensburg".into(),
        ..Default::default()
    }
}

fn project(name: &str, customer_id: Option<Uuid>) -> ProjectData {
    ProjectData {
        name: name.into(),
        customer_id,
        status: "anfrage".into(),
        ..Default::default()
    }
}

async fn lv(pool: &PgPool, user: Uuid, project_id: Option<Uuid>, total: &str) -> Uuid {
    db::lvs::insert(
        pool,
        NewLv {
            name: "Außenanlagen",
            format: "X83",
            file_name: "lv.x83",
            original: b"<GAEB/>",
            lv: serde_json::json!({}),
            warnings: serde_json::json!([]),
            stats: LvStats {
                positions: 2,
                priced: 1,
                total: total.into(),
            },
            created_by: user,
            project_id,
        },
    )
    .await
    .unwrap()
}

fn meta(name: &str, project_id: Option<Uuid>, status: &str) -> LvMeta {
    LvMeta {
        name: name.into(),
        project_id,
        status: status.into(),
        due_at: None,
        discount_pct: "0".into(),
        notes: String::new(),
    }
}

#[tokio::test]
async fn customers_search_archive_and_delete() {
    let Some(pool) = pool().await else { return };
    let t = tag();
    let u = user(&pool).await;
    let a = db::customers::insert(&pool, &customer(&format!("Müller {t}")), u)
        .await
        .unwrap();
    let b = db::customers::insert(&pool, &customer(&format!("Bau_{t}")), u)
        .await
        .unwrap();
    let c = db::customers::insert(&pool, &customer(&format!("BauX{t}")), u)
        .await
        .unwrap();
    assert!(a.nr >= 10001 && b.nr > a.nr && c.nr > b.nr);
    assert_eq!((a.project_count, a.archived), (0, false));

    let ids = |rows: Vec<db::customers::CustomerRow>| -> Vec<Uuid> {
        rows.into_iter().map(|r| r.id).collect()
    };
    // Teilwort, Groß-/Kleinschreibung egal.
    let hits = ids(
        db::customers::list(&pool, Some(&format!("MÜLLER {t}")), false, 50)
            .await
            .unwrap(),
    );
    assert_eq!(hits, [a.id]);
    // `_` im Suchtext ist kein Platzhalter.
    let hits = ids(
        db::customers::list(&pool, Some(&format!("bau_{t}")), false, 50)
            .await
            .unwrap(),
    );
    assert_eq!(hits, [b.id]);
    // Kundennummer.
    let hits = ids(
        db::customers::list(&pool, Some(&format!(" {} ", c.nr)), false, 50)
            .await
            .unwrap(),
    );
    assert_eq!(hits, [c.id]);

    // Archivieren blendet aus der Standardliste aus.
    let mut archived = customer(&format!("Müller {t}"));
    archived.archived = true;
    archived.email = "info@mueller.de".into();
    let a2 = db::customers::update(&pool, a.id, &archived)
        .await
        .unwrap()
        .unwrap();
    assert!(a2.archived && a2.updated_at >= a.updated_at);
    assert_eq!(a2.email, "info@mueller.de");
    assert!(
        db::customers::list(&pool, Some(&t), false, 50)
            .await
            .unwrap()
            .iter()
            .all(|r| r.id != a.id)
    );
    assert!(
        db::customers::list(&pool, Some(&t), true, 50)
            .await
            .unwrap()
            .iter()
            .any(|r| r.id == a.id)
    );
    assert!(
        db::customers::update(&pool, Uuid::new_v4(), &archived)
            .await
            .unwrap()
            .is_none()
    );

    // Mit Projekt nicht löschbar, ohne schon.
    let p = db::projects::insert(&pool, &project(&format!("Garten {t}"), Some(b.id)), u)
        .await
        .unwrap();
    assert_eq!(p.customer_name.as_deref(), Some(b.name.as_str()));
    let e = db::customers::delete(&pool, b.id).await.unwrap_err();
    assert!(db::is_fk_violation(&e));
    assert_eq!(
        db::customers::get(&pool, b.id)
            .await
            .unwrap()
            .unwrap()
            .project_count,
        1
    );
    assert!(db::projects::delete(&pool, p.id).await.unwrap());
    assert!(db::customers::delete(&pool, b.id).await.unwrap());
    assert!(!db::customers::delete(&pool, b.id).await.unwrap());
    assert!(db::customers::get(&pool, b.id).await.unwrap().is_none());
}

#[tokio::test]
async fn project_numbers_are_unique_under_concurrency() {
    let Some(pool) = pool().await else { return };
    let t = tag();
    let u = user(&pool).await;
    let year: i32 =
        sqlx::query_scalar("SELECT extract(year FROM now() AT TIME ZONE 'Europe/Berlin')::int")
            .fetch_one(&pool)
            .await
            .unwrap();
    let mut tasks = Vec::new();
    for i in 0..20 {
        let pool = pool.clone();
        let name = format!("Parallel {t} {i}");
        tasks.push(tokio::spawn(async move {
            db::projects::insert(&pool, &project(&name, None), u)
                .await
                .unwrap()
                .nr
        }));
    }
    let mut nrs = Vec::new();
    for task in tasks {
        nrs.push(task.await.unwrap());
    }
    let prefix = format!("P-{year}-");
    assert!(
        nrs.iter()
            .all(|n| n.starts_with(&prefix) && n.len() >= prefix.len() + 4)
    );
    let mut unique = nrs.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 20);

    // Filter: Suche, Status, archiviert.
    let rows = db::projects::list(
        &pool,
        &ProjectFilter {
            query: Some(&format!("parallel {t}")),
            limit: 100,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 20);
    let rows = db::projects::list(
        &pool,
        &ProjectFilter {
            query: Some(&format!("parallel {t}")),
            status: Some("auftrag"),
            limit: 100,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(rows.is_empty());
}

#[tokio::test]
async fn project_dates_must_be_ordered() {
    let Some(pool) = pool().await else { return };
    let u = user(&pool).await;
    let mut d = project(&format!("Termin {}", tag()), None);
    d.start_date = chrono::NaiveDate::from_ymd_opt(2026, 5, 10);
    d.end_date = chrono::NaiveDate::from_ymd_opt(2026, 5, 1);
    assert!(db::projects::insert(&pool, &d, u).await.is_err());
    d.end_date = d.start_date;
    let p = db::projects::insert(&pool, &d, u).await.unwrap();
    assert_eq!(p.end_date, p.start_date);
}

#[tokio::test]
async fn offer_meta_number_status_and_totals() {
    let Some(pool) = pool().await else { return };
    let t = tag();
    let u = user(&pool).await;
    let c = db::customers::insert(&pool, &customer(&format!("Stadt {t}")), u)
        .await
        .unwrap();
    let p = db::projects::insert(&pool, &project(&format!("Schulhof {t}"), Some(c.id)), u)
        .await
        .unwrap();
    let id = lv(&pool, u, Some(p.id), "1000.00").await;

    let row = db::lvs::get_row(&pool, id).await.unwrap().unwrap();
    assert_eq!(row.status, "entwurf");
    assert_eq!(row.project_nr.as_deref(), Some(p.nr.as_str()));
    assert_eq!(row.customer_name.as_deref(), Some(c.name.as_str()));
    assert_eq!(row.discount_pct.parse::<f64>().unwrap(), 0.0);
    assert!(row.offer_nr.is_none() && row.submitted_at.is_none());

    // Nachlass 2,5 %: Projektsumme 975,00.
    let due = Utc::now() + Duration::days(3);
    let mut m = meta("Schulhof Angebot", Some(p.id), "entwurf");
    m.discount_pct = "2.5".into();
    m.due_at = Some(due);
    m.notes = "Zufahrt über Nordtor".into();
    assert!(db::lvs::update_meta(&pool, id, &m).await.unwrap());
    let row = db::lvs::get_row(&pool, id).await.unwrap().unwrap();
    assert_eq!(row.name, "Schulhof Angebot");
    assert_eq!(row.discount_pct, "2.50");
    assert_eq!(row.notes, "Zufahrt über Nordtor");
    assert_eq!(
        db::projects::get(&pool, p.id)
            .await
            .unwrap()
            .unwrap()
            .offer_total,
        "975.00"
    );
    // Revision bleibt (nur Angebotsdaten).
    assert_eq!(row.revision, 1);

    let due_soon = db::lvs::list(
        &pool,
        &LvFilter {
            status: Some("entwurf"),
            due_before: Some(Utc::now() + Duration::days(14)),
            by_due: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(due_soon.iter().any(|r| r.id == id));
    let of_project = db::lvs::list(
        &pool,
        &LvFilter {
            project_id: Some(p.id),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(of_project.len(), 1);

    // Angebotsnummer: einmal vergeben, danach stabil.
    let nr = db::lvs::assign_offer_nr(&pool, id).await.unwrap().unwrap();
    assert!(nr.starts_with("A-"), "{nr}");
    assert_eq!(db::lvs::assign_offer_nr(&pool, id).await.unwrap(), Some(nr));
    assert_eq!(
        db::lvs::assign_offer_nr(&pool, Uuid::new_v4())
            .await
            .unwrap(),
        None
    );

    // Abgeben setzt das Abgabedatum einmal.
    m.status = "abgegeben".into();
    assert!(db::lvs::update_meta(&pool, id, &m).await.unwrap());
    let submitted = db::lvs::get_row(&pool, id)
        .await
        .unwrap()
        .unwrap()
        .submitted_at
        .unwrap();
    assert!(db::lvs::update_meta(&pool, id, &m).await.unwrap());
    assert_eq!(
        db::lvs::get_row(&pool, id)
            .await
            .unwrap()
            .unwrap()
            .submitted_at,
        Some(submitted)
    );
    assert!(
        db::projects::advance_status(&pool, p.id, &["anfrage"], "angebot")
            .await
            .unwrap()
    );
    assert!(
        !db::projects::advance_status(&pool, p.id, &["anfrage"], "angebot")
            .await
            .unwrap()
    );

    // Beauftragt zählt weiter zur Projektsumme. Globale Kennzahlen nur abfragen, nicht
    // vergleichen: parallele Läufe ändern und löschen fremde Angebote.
    m.status = "beauftragt".into();
    assert!(db::lvs::update_meta(&pool, id, &m).await.unwrap());
    let row = db::lvs::get_row(&pool, id).await.unwrap().unwrap();
    assert_eq!(row.status, "beauftragt");
    assert_eq!(
        db::projects::get(&pool, p.id)
            .await
            .unwrap()
            .unwrap()
            .offer_total,
        "975.00"
    );
    db::lvs::offer_stats(&pool).await.unwrap();

    // Ungültige Werte.
    let mut bad = m.clone();
    bad.project_id = Some(Uuid::new_v4());
    assert!(db::is_fk_violation(
        &db::lvs::update_meta(&pool, id, &bad).await.unwrap_err()
    ));
    let mut bad = m.clone();
    bad.status = "erfunden".into();
    assert!(db::lvs::update_meta(&pool, id, &bad).await.is_err());
    let mut bad = m.clone();
    bad.discount_pct = "100".into();
    assert!(db::lvs::update_meta(&pool, id, &bad).await.is_err());
    assert!(
        !db::lvs::update_meta(&pool, Uuid::new_v4(), &m)
            .await
            .unwrap()
    );

    // Projekt mit Angebot nicht löschbar; Wiedervorlage verschwindet mit dem Angebot.
    assert!(db::is_fk_violation(
        &db::projects::delete(&pool, p.id).await.unwrap_err()
    ));
    let r = db::reminders::insert(
        &pool,
        &ReminderData {
            title: "Nachfassen".into(),
            due_date: Utc::now().date_naive(),
            customer_id: None,
            project_id: None,
            lv_id: Some(id),
            assigned_to: Some(u),
            done: false,
        },
        u,
    )
    .await
    .unwrap();
    assert_eq!(r.lv_name.as_deref(), Some("Schulhof Angebot"));
    assert!(db::lvs::delete(&pool, id).await.unwrap());
    assert!(db::reminders::get(&pool, r.id).await.unwrap().is_none());
    assert!(db::projects::delete(&pool, p.id).await.unwrap());
}

/// Gleicher Fall wie im Test von `api_types::client::offer_totals`: 12,50 € − 1 %.
/// Nachlass 0,125 € → 0,13 €, Netto 12,37 € (nicht round(12,375) = 12,38 €).
#[tokio::test]
async fn offer_total_rounds_like_offer_totals() {
    let Some(pool) = pool().await else { return };
    let u = user(&pool).await;
    let p = db::projects::insert(&pool, &project(&format!("Cent {}", tag()), None), u)
        .await
        .unwrap();
    let id = lv(&pool, u, Some(p.id), "12.50").await;
    let mut m = meta("Cent", Some(p.id), "entwurf");
    m.discount_pct = "1".into();
    assert!(db::lvs::update_meta(&pool, id, &m).await.unwrap());
    let total = db::projects::get(&pool, p.id)
        .await
        .unwrap()
        .unwrap()
        .offer_total;
    assert_eq!(total, "12.37");
    assert!(db::lvs::delete(&pool, id).await.unwrap());
    assert!(db::projects::delete(&pool, p.id).await.unwrap());
}

#[tokio::test]
async fn reminders_filter_order_and_done() {
    let Some(pool) = pool().await else { return };
    let t = tag();
    let u = user(&pool).await;
    let p = db::projects::insert(&pool, &project(&format!("Wiedervorlage {t}"), None), u)
        .await
        .unwrap();
    let today = Utc::now().date_naive();
    let new = |title: &str, days: i64, done: bool| ReminderData {
        title: title.into(),
        due_date: today + Duration::days(days),
        customer_id: None,
        project_id: Some(p.id),
        lv_id: None,
        assigned_to: None,
        done,
    };
    let later = db::reminders::insert(&pool, &new("später", 10, false), u)
        .await
        .unwrap();
    let now = db::reminders::insert(&pool, &new("heute", 0, false), u)
        .await
        .unwrap();
    let done = db::reminders::insert(&pool, &new("erledigt", -5, true), u)
        .await
        .unwrap();
    assert!(done.done_at.is_some() && now.done_at.is_none());
    assert_eq!(
        now.project_label.as_deref(),
        Some(format!("{} {}", p.nr, p.name).as_str())
    );
    assert!(now.created_by.as_deref().unwrap().starts_with("stamm-"));

    let titles = |rows: Vec<db::reminders::ReminderRow>| -> Vec<String> {
        rows.into_iter().map(|r| r.title).collect()
    };
    let filter = |open_only, due_until| ReminderFilter {
        open_only,
        due_until,
        project_id: Some(p.id),
        limit: 50,
        ..Default::default()
    };
    assert_eq!(
        titles(
            db::reminders::list(&pool, &filter(true, None))
                .await
                .unwrap()
        ),
        ["heute", "später"]
    );
    assert_eq!(
        titles(
            db::reminders::list(&pool, &filter(false, None))
                .await
                .unwrap()
        ),
        ["heute", "später", "erledigt"]
    );
    assert_eq!(
        titles(
            db::reminders::list(&pool, &filter(true, Some(today)))
                .await
                .unwrap()
        ),
        ["heute"]
    );

    // Erledigt: Zeitpunkt bleibt beim erneuten Speichern, Zurücksetzen löscht ihn.
    let first = db::reminders::update(&pool, later.id, &new("später", 10, true))
        .await
        .unwrap()
        .unwrap()
        .done_at
        .unwrap();
    let again = db::reminders::update(&pool, later.id, &new("später!", 10, true))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (again.done_at, again.title.as_str()),
        (Some(first), "später!")
    );
    let reopened = db::reminders::update(&pool, later.id, &new("später", 10, false))
        .await
        .unwrap()
        .unwrap();
    assert!(reopened.done_at.is_none());

    // Unbekannter Nutzer: Fremdschlüssel.
    let mut bad = new("x", 0, false);
    bad.assigned_to = Some(Uuid::new_v4());
    assert!(db::is_fk_violation(
        &db::reminders::insert(&pool, &bad, u).await.unwrap_err()
    ));
    assert!(
        db::reminders::update(&pool, Uuid::new_v4(), &new("x", 0, false))
            .await
            .unwrap()
            .is_none()
    );
    assert!(db::reminders::delete(&pool, now.id).await.unwrap());
    assert!(!db::reminders::delete(&pool, now.id).await.unwrap());

    // Projekt löschen nimmt die Wiedervorlagen mit.
    assert!(db::projects::delete(&pool, p.id).await.unwrap());
    assert!(db::reminders::get(&pool, done.id).await.unwrap().is_none());
}

#[tokio::test]
async fn price_search_matches_words_and_deduplicates() {
    let Some(pool) = pool().await else { return };
    let t = tag();
    let doc = |path: String, days: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO document (rel_path, size, mtime, sha256, kind, status) \
                 VALUES ($1, 1, now() - make_interval(days => $2::int), 'x', 'gaeb', 'indexed') \
                 RETURNING id",
            )
            .bind(path)
            .bind(days as i32)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let old = doc(format!("2020/{t}/alt.d84"), 900).await;
    let new = doc(format!("2025/{t}/neu.d84"), 10).await;
    let word = format!("rollrasen{t}");
    for (d, ep) in [(old, "6.50"), (new, "6.50"), (new, "7.20")] {
        sqlx::query(
            "INSERT INTO price_ref (document_id, phase, lv_name, oz, kurztext, menge, einheit, ep) \
             VALUES ($1, 84, 'Test', '01.0010', $2, 100, 'm2', $3::numeric)",
        )
        .bind(d)
        .bind(format!("{word} liefern und verlegen"))
        .bind(ep)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO ek_price (document_id, lieferant, bezeichnung, einheit, ep) \
         VALUES ($1, 'Saaten GmbH', $2, 'm2', 3.10)",
    )
    .bind(new)
    .bind(format!("{word} Sportrasen"))
    .execute(&pool)
    .await
    .unwrap();

    let hits = db::prices::search(&pool, &word.to_uppercase(), 10)
        .await
        .unwrap();
    // 6,50 aus zwei Dokumenten zählt einmal, mit dem neueren.
    let mut eps: Vec<(String, String)> = hits
        .iter()
        .map(|h| (h.ep.clone(), h.rel_path.clone()))
        .collect();
    eps.sort();
    assert_eq!(
        eps,
        [
            ("6.50".to_string(), format!("2025/{t}/neu.d84")),
            ("7.20".to_string(), format!("2025/{t}/neu.d84")),
        ]
    );
    assert!(hits.iter().all(|h| h.similarity > 0.99));
    let ek = db::prices::search_ek(&pool, &word, 10).await.unwrap();
    assert_eq!(ek.len(), 1);
    assert_eq!(
        (ek[0].ep.as_str(), ek[0].lieferant.as_str()),
        ("3.10", "Saaten GmbH")
    );
    assert!(
        db::prices::search(&pool, &format!("zzz{t}qqq"), 10)
            .await
            .unwrap()
            .is_empty()
    );
    sqlx::query("DELETE FROM document WHERE id = ANY($1)")
        .bind(vec![old, new])
        .execute(&pool)
        .await
        .unwrap();
}
