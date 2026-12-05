// GaLa-AI Vorführmodus – Startseite und Nutzerliste.
// Vorbild: apps/coordinator/src/dashboard.rs (Routen /dashboard, /users), Kennzahlen wie
// db::lvs::offer_stats. Antworten: `Dashboard`, `Vec<UserBrief>`.
(function () {
  "use strict";
  const M = window.GalaMock;
  const db = M.db;

  const YEAR_MS = 365 * 86400000;

  // GET /dashboard
  M.route("GET", "/dashboard", () => {
    const recent12 = (l) => Date.now() - Date.parse(l.status_changed_at || l.updated_at) < YEAR_MS;
    const sum = (list) => M.money(list.reduce((s, l) => s + M.lvNet(l), 0));
    const drafts = db.lvs.filter((l) => l.status === "entwurf");
    const submitted = db.lvs.filter((l) => l.status === "abgegeben");
    const won = db.lvs.filter((l) => l.status === "beauftragt" && recent12(l));
    const lost = db.lvs.filter((l) => l.status === "verloren" && recent12(l));

    // Entwürfe mit Abgabe in den nächsten 14 Tagen oder überfällig, nächster Termin zuerst.
    const limit = Date.now() + 14 * 86400000;
    const dueSoon = drafts
      .filter((l) => l.due_at && Date.parse(l.due_at) <= limit)
      .sort((a, b) => a.due_at.localeCompare(b.due_at) || b.updated_at.localeCompare(a.updated_at))
      .slice(0, 20)
      .map(M.dto.summary);

    return {
      draft_count: drafts.length,
      draft_total: sum(drafts),
      submitted_count: submitted.length,
      submitted_total: sum(submitted),
      won_count: won.length,
      won_total: sum(won),
      lost_count: lost.length,
      active_projects: db.projects.filter((p) => ["auftrag", "ausfuehrung"].includes(p.status) && !p.archived).length,
      due_soon: dueSoon,
      reminders: M.listReminders({ openOnly: true, until: M.dateIn(7), limit: 50 }),
      recent: M.listLvs().slice(0, 8),
    };
  });

  // GET /users – aktive Nutzer, nach Name sortiert.
  M.route("GET", "/users", () =>
    db.users
      .filter((u) => !u.disabled)
      .sort((a, b) => a.username.localeCompare(b.username))
      .map(M.dto.user),
  );
})();
