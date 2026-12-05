// GaLa-AI Vorführmodus – Angebotsliste: Liste, Import, Löschen, Angebotsdaten, Kopie.
// Vorbild: apps/coordinator/src/lvs.rs (Routen) und apps/desktop/src-tauri/src/lvs.rs (Commands).
//   Commands:  lv_list {} · lv_import { fileName, data, projectId } · lv_delete { id }
//   Routen:    GET /lvs · POST /lvs (LvImportRequest) · DELETE /lvs/:id
//              PUT /lvs/:id/meta (LvMetaUpdate → LvSummary) · POST /lvs/:id/duplicate (→ LvDetail)
// Ein einzelnes LV (Preise, Vorschläge, Export) steht in offer.js.
(function () {
  "use strict";
  const M = window.GalaMock;
  const db = M.db;

  const STATUS = ["entwurf", "abgegeben", "beauftragt", "verloren", "zurueckgezogen"];
  const MAX_FILE = 30 * 1024 * 1024;
  const NOT_FOUND = "LV nicht gefunden";

  /** ID eines LV-Commands: erst `check_id` im Tauri-Teil, dann die UUID-Prüfung des Servers. */
  M.lvId = (id) => {
    if (typeof id !== "string" || !id || !/^[0-9a-fA-F-]+$/.test(id)) {
      throw M.fail("invalid_request", "Ungültige LV-ID.");
    }
    return M.pathUuid(id);
  };

  /** LV-Datensatz oder 404. */
  M.loadLv = (id) => {
    const l = M.find.lv(id);
    if (!l) throw M.notFound(NOT_FOUND);
    return l;
  };

  const bodyError = (detail) =>
    M.badRequest(`Ungültige Anfrage: Failed to deserialize the JSON body into the target type: ${detail}`);

  // --- Import --------------------------------------------------------------------------------

  /** Legt ein LV aus einer „GAEB-Datei“ an. Der Inhalt wird nicht gelesen: der Mock baut ein LV ohne Preise. */
  function importLv(fileName, size, projectId, user) {
    if (!size || size > MAX_FILE) throw M.badRequest(`Datei leer oder größer als ${MAX_FILE / 1024 / 1024} MB`);
    const name = M.check.line("Dateiname", fileName, 255);
    const base = name.split(/[\\/]/).pop();
    const dot = base.lastIndexOf(".");
    const stem = dot > 0 ? base.slice(0, dot) : base;
    const format = dot > 0 ? base.slice(dot + 1).toUpperCase() : "";
    if (!/^[XDP]8[1-6]$/.test(format)) {
      throw M.fail("invalid_file", "Keine lesbare GAEB-Datei: Dateiformat nicht erkannt (erwartet X83, D83, …)");
    }
    if (projectId && !M.find.project(projectId)) throw M.badRequest("Projekt nicht gefunden");
    const titles = ["be", "erd", "ent", "weg", "veg", "aus"].filter((t, i) => i < 2 || M.rnd() > 0.35);
    const now = M.now();
    const rec = {
      id: M.uuid(),
      name: stem,
      format,
      file_name: name,
      revision: 1,
      created_by: user.username,
      created_at: now,
      updated_at: now,
      status: "entwurf",
      status_changed_at: null,
      offer_nr: null,
      project_id: projectId,
      due_at: null,
      submitted_at: null,
      discount_pct: 0,
      notes: "",
      lv: M.buildLv(stem, format, titles, { size: 0.5 + M.rnd(), priced: format.endsWith("4") ? 1 : 0 }),
      warnings: format.startsWith("D") ? ["Satzart 26 (Langtext-Formatierung) in 2 Zeilen ignoriert."] : [],
    };
    db.lvs.push(rec);
    return M.dto.lvDetail(rec);
  }

  M.command("lv_import", ({ fileName, data, projectId }) => {
    let project = typeof projectId === "string" ? projectId.trim() : "";
    if (project && !M.isUuid(project)) throw M.fail("invalid_request", "Ungültige Projekt-ID.");
    const size = data ? data.length ?? data.byteLength ?? 0 : 0;
    return importLv(fileName, size, project ? project.toLowerCase() : null, M.me());
  });

  M.route("POST", "/lvs", (req) => {
    const b = req.body || {};
    if (typeof b.file_name !== "string") throw bodyError("missing field `file_name`");
    if (typeof b.data_base64 !== "string") throw bodyError("missing field `data_base64`");
    let size;
    try {
      size = atob(b.data_base64.trim()).length;
    } catch (_) {
      throw M.badRequest("Dateiinhalt ist kein gültiges Base64");
    }
    if (b.project_id && !M.isUuid(b.project_id)) throw bodyError("project_id: UUID parsing failed");
    return importLv(b.file_name, size, b.project_id ? b.project_id.toLowerCase() : null, req.user);
  });

  // --- Liste und Löschen ---------------------------------------------------------------------

  M.command("lv_list", () => M.listLvs());
  M.route("GET", "/lvs", () => M.listLvs());

  function remove(id) {
    const l = M.loadLv(id);
    db.lvs.splice(db.lvs.indexOf(l), 1);
    db.reminders = db.reminders.filter((r) => r.lv_id !== l.id); // ON DELETE CASCADE
    return undefined;
  }
  M.command("lv_delete", ({ id }) => remove(M.lvId(id)));
  M.route("DELETE", "/lvs/:id", (req) => remove(M.pathUuid(req.params.id)));

  // --- Angebotsdaten (ohne Preise; Revision bleibt) -----------------------------------------

  // Projektstatus rückt mit: abgegeben → „Angebot“, beauftragt → „Auftrag“ (`project_advance`).
  const ADVANCE = {
    abgegeben: [["anfrage"], "angebot"],
    beauftragt: [["anfrage", "angebot"], "auftrag"],
  };

  M.route("PUT", "/lvs/:id/meta", (req) => {
    const id = M.pathUuid(req.params.id);
    const b = req.body || {};
    if (b.name === undefined) throw bodyError("missing field `name`");
    if (b.status === undefined) throw bodyError("missing field `status`");
    if (!STATUS.includes(b.status)) throw bodyError(`status: unknown variant \`${b.status}\``);
    if (b.discount_pct === undefined) throw bodyError("missing field `discount_pct`");
    const discount = M.parseDec(b.discount_pct);
    if (discount === null || Number.isNaN(discount)) throw bodyError("discount_pct: invalid decimal");
    if (b.project_id && !M.isUuid(b.project_id)) throw bodyError("project_id: UUID parsing failed");
    if (b.due_at && Number.isNaN(Date.parse(b.due_at))) throw bodyError("due_at: input contains invalid characters");
    if (discount < 0 || discount >= 100) throw M.badRequest("Nachlass muss zwischen 0 und unter 100 % liegen");
    const name = M.check.required("Bezeichnung", b.name, 200);
    const notes = M.check.multiline("Notizen", b.notes, 10000);

    const l = M.loadLv(id);
    const projectId = b.project_id ? b.project_id.toLowerCase() : null;
    if (projectId && !M.find.project(projectId)) throw M.badRequest("Projekt nicht gefunden");

    const now = M.now();
    const changed = l.status !== b.status;
    if (changed) l.status_changed_at = now;
    if (b.status === "abgegeben" && !l.submitted_at) l.submitted_at = now;
    Object.assign(l, {
      name,
      project_id: projectId,
      status: b.status,
      due_at: b.due_at ? new Date(b.due_at).toISOString() : null,
      discount_pct: M.round(discount, 2),
      notes,
      updated_at: now,
    });
    if ((b.assign_offer_nr || b.status === "abgegeben" || b.status === "beauftragt") && !l.offer_nr) {
      l.offer_nr = M.nextNr("A");
    }
    const adv = ADVANCE[b.status];
    if (changed && projectId && adv) {
      const p = M.find.project(projectId);
      if (adv[0].includes(p.status)) Object.assign(p, { status: adv[1], updated_at: now });
    }
    return M.dto.summary(l);
  });

  // --- Kopie ---------------------------------------------------------------------------------

  M.route("POST", "/lvs/:id/duplicate", (req) => {
    const id = M.pathUuid(req.params.id);
    const b = req.body || {};
    const src = M.loadLv(id);
    const lv = M.clone(src.lv);
    if (b.without_prices) {
      for (const p of M.positions(lv)) {
        p.ep = { value: null, conf: 1 };
        p.gp = { value: null, conf: 1 };
      }
    }
    const requested = M.check.line("Bezeichnung", b.name || "", 200);
    const name = requested || `${[...src.name].slice(0, 190).join("")} (Kopie)`;
    const now = M.now();
    const rec = Object.assign({}, src, {
      id: M.uuid(),
      name,
      lv,
      revision: 1,
      created_by: req.user.username,
      created_at: now,
      updated_at: now,
      status: "entwurf",
      status_changed_at: null,
      offer_nr: null,
      due_at: null,
      submitted_at: null,
      warnings: [...src.warnings],
    });
    db.lvs.push(rec);
    return M.dto.lvDetail(rec);
  });
})();
