// GaLa-AI Vorführmodus – Projekte (Bauvorhaben).
// Vorbild: apps/coordinator/src/projects.rs und db::projects.
//   GET    /projects?q=&status=&customer=&archived=true   Suche in Nummer, Bezeichnung, Ort, Kundenname;
//                                                        Sortierung archiviert, zuletzt geändert
//   GET    /projects/:id     `ProjectDetail` mit Angeboten (neueste zuerst) und allen Wiedervorlagen
//   POST   /projects         anlegen, Projektnummer P-JJJJ-NNNN vergibt der Server
//   PUT    /projects/:id     ändern
//   DELETE /projects/:id     nur ohne Angebote, sonst 409 `in_use`; Wiedervorlagen fallen weg
(function () {
  "use strict";
  const M = window.GalaMock;
  const db = M.db;

  const STATUS = ["anfrage", "angebot", "auftrag", "ausfuehrung", "abgerechnet", "abgeschlossen", "verloren"];
  const NOT_FOUND = "Projekt nicht gefunden";
  const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

  const bodyError = (field, detail) =>
    M.badRequest(`Ungültige Anfrage: Failed to deserialize the JSON body into the target type: ${field}: ${detail}`);

  /** `ProjectInput` prüfen wie `data()` im Server. */
  function input(body) {
    const i = body || {};
    const status = i.status === undefined ? "anfrage" : i.status;
    if (!STATUS.includes(status)) throw bodyError("status", `unknown variant \`${status}\``);
    for (const f of ["start_date", "end_date"]) {
      if (i[f] !== undefined && i[f] !== null && !DATE_RE.test(i[f])) throw bodyError(f, "input contains invalid characters");
    }
    if (i.customer_id !== undefined && i.customer_id !== null && !M.isUuid(i.customer_id)) {
      throw bodyError("customer_id", "UUID parsing failed");
    }
    const start = i.start_date || null;
    const end = i.end_date || null;
    if (start && end && end < start) throw M.badRequest("Das Ende der Ausführung liegt vor dem Beginn");
    const d = {
      name: M.check.required("Bezeichnung", i.name, 200),
      customer_id: i.customer_id ? i.customer_id.toLowerCase() : null,
      status,
      street: M.check.line("Straße", i.street, 200),
      zip: M.check.line("PLZ", i.zip, 10),
      city: M.check.line("Ort", i.city, 100),
      start_date: start,
      end_date: end,
      notes: M.check.multiline("Notizen", i.notes, 10000),
      archived: !!i.archived,
    };
    // Fremdschlüssel verletzt → 400 wie `customer_missing`.
    if (d.customer_id && !M.find.customer(d.customer_id)) throw M.badRequest("Kunde nicht gefunden");
    return d;
  }

  function load(id) {
    const p = M.find.project(M.pathUuid(id));
    if (!p) throw M.notFound(NOT_FOUND);
    return p;
  }

  M.route("GET", "/projects", (req) => {
    const q = (req.query.q || "").trim().toLowerCase();
    const status = req.query.status || null;
    if (status && !STATUS.includes(status)) {
      throw M.badRequest(`Ungültige Parameter: Failed to deserialize query string: status: unknown variant \`${status}\``);
    }
    const customer = M.queryUuid(req, "customer");
    const archived = M.queryBool(req, "archived");
    return db.projects
      .filter((p) => archived || !p.archived)
      .filter((p) => !status || p.status === status)
      .filter((p) => !customer || p.customer_id === customer)
      .filter((p) => {
        if (!q) return true;
        const c = M.find.customer(p.customer_id);
        return `${p.nr} ${p.name} ${p.city}`.toLowerCase().includes(q) || (c && c.name.toLowerCase().includes(q));
      })
      .sort((a, b) => Number(a.archived) - Number(b.archived) || b.updated_at.localeCompare(a.updated_at))
      .slice(0, 1000)
      .map(M.dto.project);
  });

  M.route("GET", "/projects/:id", (req) => {
    const p = load(req.params.id);
    return {
      project: M.dto.project(p),
      offers: M.listLvs((l) => l.project_id === p.id),
      reminders: M.listReminders({ project: p.id, limit: 200 }),
    };
  });

  M.route("POST", "/projects", (req) => {
    const d = input(req.body);
    const now = M.now();
    const p = Object.assign({ id: M.uuid(), nr: M.nextNr("P") }, d, { created_at: now, updated_at: now });
    db.projects.push(p);
    return M.dto.project(p);
  });

  M.route("PUT", "/projects/:id", (req) => {
    M.pathUuid(req.params.id);
    const d = input(req.body);
    const p = load(req.params.id);
    Object.assign(p, d, { updated_at: M.now() });
    return M.dto.project(p);
  });

  M.route("DELETE", "/projects/:id", (req) => {
    const p = load(req.params.id);
    if (db.lvs.some((l) => l.project_id === p.id)) {
      throw M.inUse(
        "Das Projekt hat noch Angebote und lässt sich nicht löschen. Archivieren Sie es stattdessen.",
      );
    }
    db.projects.splice(db.projects.indexOf(p), 1);
    db.reminders = db.reminders.filter((r) => r.project_id !== p.id);
    return undefined;
  });
})();
