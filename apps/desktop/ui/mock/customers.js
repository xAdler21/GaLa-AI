// GaLa-AI Vorführmodus – Kunden.
// Vorbild: apps/coordinator/src/customers.rs und db::customers.
//   GET    /customers?q=&archived=true   Suche in Name, Ansprechpartner, Ort, E-Mail oder Kundennummer;
//                                        ohne `archived` nur aktive; Sortierung archiviert, Name, Nummer
//   GET    /customers/:id                `CustomerDetail` mit allen Projekten und Wiedervorlagen
//   POST   /customers                    anlegen, Kundennummer fortlaufend ab 10001
//   PUT    /customers/:id                ändern (auch archivieren)
//   DELETE /customers/:id                nur ohne Projekte, sonst 409 `in_use`; Wiedervorlagen fallen weg
(function () {
  "use strict";
  const M = window.GalaMock;
  const db = M.db;

  const KINDS = ["privat", "gewerblich", "oeffentlich"];
  const NOT_FOUND = "Kunde nicht gefunden";

  /** `CustomerInput` prüfen wie `data()` im Server (serde(default): fehlende Felder leer). */
  function input(body) {
    const i = body || {};
    const kind = i.kind === undefined ? "privat" : i.kind;
    if (!KINDS.includes(kind)) {
      throw M.badRequest(
        `Ungültige Anfrage: Failed to deserialize the JSON body into the target type: kind: unknown variant \`${kind}\`, expected one of \`privat\`, \`gewerblich\`, \`oeffentlich\``,
      );
    }
    return {
      kind,
      name: M.check.required("Name", i.name, 200),
      contact: M.check.line("Ansprechpartner", i.contact, 200),
      street: M.check.line("Straße", i.street, 200),
      zip: M.check.line("PLZ", i.zip, 10),
      city: M.check.line("Ort", i.city, 100),
      phone: M.check.line("Telefon", i.phone, 50),
      mobile: M.check.line("Mobil", i.mobile, 50),
      email: M.check.email(i.email),
      notes: M.check.multiline("Notizen", i.notes, 10000),
      archived: !!i.archived,
    };
  }

  function load(id) {
    const c = M.find.customer(M.pathUuid(id));
    if (!c) throw M.notFound(NOT_FOUND);
    return c;
  }

  M.route("GET", "/customers", (req) => {
    const q = (req.query.q || "").trim();
    const archived = M.queryBool(req, "archived");
    const needle = q.toLowerCase();
    return db.customers
      .filter((c) => archived || !c.archived)
      .filter(
        (c) =>
          !q ||
          `${c.name} ${c.contact} ${c.city} ${c.email}`.toLowerCase().includes(needle) ||
          String(c.nr) === q,
      )
      .sort(
        (a, b) =>
          Number(a.archived) - Number(b.archived) ||
          a.name.toLowerCase().localeCompare(b.name.toLowerCase(), "de") ||
          a.nr - b.nr,
      )
      .slice(0, 1000)
      .map(M.dto.customer);
  });

  M.route("GET", "/customers/:id", (req) => {
    const c = load(req.params.id);
    const projects = db.projects
      .filter((p) => p.customer_id === c.id)
      .sort((a, b) => Number(a.archived) - Number(b.archived) || b.updated_at.localeCompare(a.updated_at))
      .slice(0, 500)
      .map(M.dto.project);
    return {
      customer: M.dto.customer(c),
      projects,
      reminders: M.listReminders({ customer: c.id, limit: 200 }),
    };
  });

  M.route("POST", "/customers", (req) => {
    const d = input(req.body);
    const now = M.now();
    const c = Object.assign(
      { id: M.uuid(), nr: db.customers.reduce((n, x) => Math.max(n, x.nr), 10000) + 1 },
      d,
      { created_at: now, updated_at: now },
    );
    db.customers.push(c);
    return M.dto.customer(c);
  });

  M.route("PUT", "/customers/:id", (req) => {
    M.pathUuid(req.params.id); // axum prüft den Pfad vor dem Körper
    const d = input(req.body);
    const c = load(req.params.id);
    Object.assign(c, d, { updated_at: M.now() });
    return M.dto.customer(c);
  });

  M.route("DELETE", "/customers/:id", (req) => {
    const c = load(req.params.id);
    if (db.projects.some((p) => p.customer_id === c.id)) {
      throw M.inUse(
        "Der Kunde hat noch Projekte und lässt sich nicht löschen. Archivieren Sie ihn stattdessen.",
      );
    }
    db.customers.splice(db.customers.indexOf(c), 1);
    // ON DELETE CASCADE
    db.reminders = db.reminders.filter((r) => r.customer_id !== c.id);
    return undefined;
  });
})();
