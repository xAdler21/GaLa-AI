// GaLa-AI Vorführmodus – Kern.
//
// Ersetzt `window.__TAURI__` (invoke/listen), damit die Leptos-Oberfläche ohne Tauri und ohne
// Server im Browser läuft. Nur in mock.html eingebunden; in der echten App existiert
// `window.__TAURI__` schon, dann bleibt alles hier inaktiv.
//
// URL-Parameter `mock` (mehrere mit Komma, z. B. `?mock=empty,admin`):
//   (leer)   eingerichtet und angemeldet als Kalkulator
//   login    Anmeldung zeigen (jedes Passwort außer „falsch“)
//   setup    Ersteinrichtung (noch keine Server-Adresse)
//   offline  Server nicht erreichbar
//   empty    keine Kunden, Projekte, Angebote, Wiedervorlagen, Preise
//   admin    angemeldet als Administrator
//   update   ein Update ist verfügbar (Download mit Fortschritt)
//
// Bausteine für die Bereichsdateien (mock/*.js):
//   GalaMock.route(method, "/pfad/:id", handler)  Route der Desktop-API (`/api/v1` + Pfad)
//   GalaMock.command(name, handler)               eigener Tauri-Command (z. B. lv_get)
//   GalaMock.emit(event, payload)                 Ereignis an die listen-Callbacks
//   GalaMock.fail(code, message)                  Fehler wie der echte Command (ApiError)
// Handler bekommen `req` = { method, path, params, query, body, user } bzw. die Command-Argumente
// und geben das JSON der Antwort zurück (`undefined` = 204 ohne Inhalt → `null`).
(function () {
  "use strict";

  const params = new URLSearchParams(location.search);
  const modes = new Set(
    (params.get("mock") || "")
      .split(",")
      .map((s) => s.trim().toLowerCase())
      .filter(Boolean),
  );

  const M = (window.GalaMock = window.GalaMock || {});
  M.modes = modes;
  M.has = (mode) => modes.has(mode);
  M.active = !window.__TAURI__;
  M.version = "0.1.6";

  // --- Fehler ------------------------------------------------------------------------------

  // Echte Commands lehnen mit dem serialisierten `ApiError` ab: { code, message }.
  class MockFehler extends Error {
    constructor(code, message) {
      super(message);
      this.code = code;
    }
  }
  M.fail = (code, message) => new MockFehler(code, message);
  // Server-Codes aus apps/coordinator/src/error.rs (bad_request ist der Validierungsfehler).
  M.badRequest = (message) => M.fail("bad_request", message);
  M.notFound = (message) => M.fail("not_found", message);
  M.forbidden = (message) => M.fail("forbidden", message);
  M.inUse = (message) => M.fail("in_use", message);
  M.conflict = (message) => M.fail("conflict", message);
  M.unauthorized = (message) => M.fail("unauthorized", message);

  // --- Hilfen ------------------------------------------------------------------------------

  M.sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  M.latency = () => M.sleep(150 + Math.random() * 250);
  M.clone = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));

  const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
  M.isUuid = (s) => typeof s === "string" && UUID_RE.test(s);

  /** UUID aus einem Pfad-Parameter (axum: 400 „Ungültige Adresse“). */
  M.pathUuid = (s) => {
    if (!M.isUuid(s)) {
      throw M.badRequest(`Ungültige Adresse: Cannot parse \`${s}\` as UUID`);
    }
    return s.toLowerCase();
  };

  /** Optionale UUID aus der Query (axum: 400 „Ungültige Parameter“). */
  M.queryUuid = (req, name) => {
    const v = req.query[name];
    if (v === undefined || v === "") return null;
    if (!M.isUuid(v)) {
      throw M.badRequest(`Ungültige Parameter: Failed to deserialize query string: ${name}: UUID parsing failed`);
    }
    return v.toLowerCase();
  };

  /** Bool aus der Query: nur `true`/`false` wie bei serde. */
  M.queryBool = (req, name) => {
    const v = req.query[name];
    if (v === undefined || v === "" || v === "false") return false;
    if (v === "true") return true;
    throw M.badRequest(`Ungültige Parameter: Failed to deserialize query string: ${name}: provided string was not \`true\` or \`false\``);
  };

  /** Optionales Datum JJJJ-MM-TT aus der Query. */
  M.queryDate = (req, name) => {
    const v = req.query[name];
    if (v === undefined || v === "") return null;
    if (!/^\d{4}-\d{2}-\d{2}$/.test(v) || isNaN(Date.parse(v))) {
      throw M.badRequest(`Ungültige Parameter: Failed to deserialize query string: ${name}: input contains invalid characters`);
    }
    return v;
  };

  // --- Zustand -----------------------------------------------------------------------------

  M.state = {
    serverUrl: M.has("setup") ? null : "https://gala-coordinator",
    token: M.has("setup") || M.has("login") ? null : "vorfuehr-token",
    userName: M.has("admin") ? "k.mustermann" : "m.berger",
    user: null,
    updateFound: false,
  };

  /** Angemeldeter Nutzer als `UserInfo` (Nutzerliste aus data.js). */
  M.me = () => {
    if (!M.state.user) {
      const u = (M.db.users || []).find((x) => x.username === M.state.userName);
      M.state.user = u
        ? { id: u.id, username: u.username, role: u.role }
        : { id: M.uuid(), username: M.state.userName, role: M.has("admin") ? "admin" : "kalkulator" };
    }
    return M.state.user;
  };

  const NETWORK = () =>
    M.fail(
      "network",
      "Der Server ist nicht erreichbar. (tcp connect error: Es konnte keine Verbindung hergestellt werden, " +
        "da der Zielcomputer die Verbindung verweigerte. (os error 10061))",
    );

  function requireServer() {
    if (!M.state.serverUrl) throw M.fail("no_server", "Es ist noch kein Server eingerichtet.");
    if (M.has("offline")) throw NETWORK();
    return M.state.serverUrl;
  }

  /** Wie `net::authed`: Server, Erreichbarkeit, Token. */
  M.authed = () => {
    requireServer();
    if (!M.state.token) throw M.unauthorized("Bitte anmelden.");
    return M.me();
  };

  // Port von `net::normalize_url`.
  function normalizeUrl(raw) {
    let s = String(raw || "").trim().replace(/\/+$/, "");
    if (!s) throw M.fail("invalid_url", "Bitte eine Server-Adresse eingeben.");
    if (!s.includes("://")) s = "https://" + s;
    let url;
    try {
      url = new URL(s);
    } catch (_) {
      throw M.fail("invalid_url", "Die Server-Adresse ist ungueltig.");
    }
    if (!["http:", "https:"].includes(url.protocol) || !url.hostname) {
      throw M.fail("invalid_url", "Die Server-Adresse muss mit https:// beginnen.");
    }
    return s;
  }

  function healthResponse() {
    return {
      server_version: M.version,
      maintenance: { enabled: false, message: null, since: null },
      min_client_version: null,
    };
  }

  // --- Ereignisse --------------------------------------------------------------------------

  const listeners = {};
  let eventId = 0;
  M.emit = (event, payload) => {
    for (const cb of listeners[event] || []) {
      try {
        cb({ event, id: ++eventId, payload: M.clone(payload) });
      } catch (e) {
        console.error("[Vorführmodus] Fehler im Ereignis-Callback", event, e);
      }
    }
  };

  async function listen(event, handler) {
    (listeners[event] = listeners[event] || []).push(handler);
    return () => {
      listeners[event] = (listeners[event] || []).filter((h) => h !== handler);
    };
  }

  // --- Routen der Desktop-API --------------------------------------------------------------

  const routes = [];
  M.route = (method, pattern, handler) => {
    const names = [];
    const re = new RegExp(
      "^" +
        pattern.replace(/[.*+?^${}()|[\]\\]/g, "\\$&").replace(/:([a-z_]+)/gi, (_, n) => {
          names.push(n);
          return "([^/]+)";
        }) +
        "$",
    );
    routes.push({ method, pattern, re, names, handler });
  };

  // Port von `check_api_path` (src-tauri/src/main.rs).
  function checkApiPath(path) {
    const ok =
      typeof path === "string" &&
      path.startsWith("/") &&
      !path.startsWith("//") &&
      path.length <= 2048 &&
      !path.includes("..") &&
      !path.includes("://") &&
      ![...path].some((c) => /[\u0000-\u001f\u007f-\u009f\s#\\]/.test(c));
    if (!ok) throw M.fail("invalid_request", "Ungültiger API-Pfad.");
    return path;
  }

  async function apiCommand(args) {
    const method = args.method;
    if (!["GET", "POST", "PUT", "PATCH", "DELETE"].includes(method)) {
      throw M.fail("invalid_request", "Unbekannte HTTP-Methode.");
    }
    const full = checkApiPath(args.path);
    const user = M.authed();
    const qi = full.indexOf("?");
    const path = qi < 0 ? full : full.slice(0, qi);
    const query = {};
    if (qi >= 0) new URLSearchParams(full.slice(qi + 1)).forEach((v, k) => (query[k] = v));

    let pathMatched = false;
    for (const r of routes) {
      const m = r.re.exec(path);
      if (!m) continue;
      pathMatched = true;
      if (r.method !== method) continue;
      const p = {};
      r.names.forEach((n, i) => (p[n] = decodeURIComponent(m[i + 1])));
      const body = args.body === undefined ? null : M.clone(args.body);
      return r.handler({ method, path, params: p, query, body, user });
    }
    // axum antwortet ohne JSON-Körper; `net::parse` macht daraus `http_<status>`.
    if (pathMatched) {
      throw M.fail("http_405", "Unerwartete Antwort vom Server (HTTP 405 Method Not Allowed).");
    }
    throw M.fail("http_404", "Unerwartete Antwort vom Server (HTTP 404 Not Found).");
  }

  // --- Commands ----------------------------------------------------------------------------

  const commands = {};
  /** Registriert einen Command. `authed: false` für Commands ohne Anmeldung. */
  M.command = (name, handler, opts) => {
    commands[name] = { handler, authed: !(opts && opts.authed === false) };
  };

  M.command(
    "app_info",
    () => ({ version: M.version, server_url: M.state.serverUrl, has_token: !!M.state.token }),
    { authed: false },
  );

  M.command(
    "test_connection",
    ({ url }) => {
      const base = normalizeUrl(url);
      if (M.has("offline")) throw NETWORK();
      // Zum Vorführen des Zertifikat-Dialogs: Adresse mit „unsicher“.
      if (base.includes("unsicher")) {
        throw M.fail(
          "untrusted_cert",
          "Dieser PC vertraut dem Zertifikat des Servers noch nicht. " +
            "Mit „Server-Zertifikat installieren“ wird es übernommen.",
        );
      }
      return healthResponse();
    },
    { authed: false },
  );

  M.command(
    "install_server_ca",
    ({ url }) => {
      if (url) normalizeUrl(url);
      else requireServer();
      if (M.has("offline")) throw NETWORK();
      return null;
    },
    { authed: false },
  );

  M.command(
    "save_server_url",
    ({ url }) => {
      const base = normalizeUrl(url);
      if (M.state.serverUrl !== base) M.state.token = null;
      M.state.serverUrl = base;
      return base;
    },
    { authed: false },
  );

  M.command(
    "health",
    () => {
      requireServer();
      return healthResponse();
    },
    { authed: false },
  );

  M.command(
    "login",
    ({ username, password }) => {
      requireServer();
      const name = String(username || "").trim();
      if (!name || !password) throw M.badRequest("Benutzername und Passwort erforderlich");
      if (password === "falsch") throw M.unauthorized("Benutzername oder Passwort ist falsch.");
      const known = (M.db.users || []).find((u) => u.username.toLowerCase() === name.toLowerCase());
      M.state.userName = known ? known.username : name;
      M.state.user = null;
      M.state.token = "vorfuehr-token";
      return M.me();
    },
    { authed: false },
  );

  M.command(
    "logout",
    () => {
      M.state.token = null;
      return null;
    },
    { authed: false },
  );

  M.command("me", () => M.me());

  M.command(
    "check_update",
    () => {
      requireServer();
      if (!M.has("update")) return null;
      M.state.updateFound = true;
      return {
        version: "0.1.7",
        current_version: M.version,
        notes: "Angebote: Nachlass im Druck, schnellere Preisvorschläge.\nKleinere Fehlerbehebungen.",
        date: new Date(Date.now() - 2 * 86400000).toISOString(),
      };
    },
    { authed: false },
  );

  M.command(
    "install_update",
    async () => {
      if (!M.state.updateFound) {
        throw M.fail("update", "Es wurde kein Update gefunden. Bitte erneut nach Updates suchen.");
      }
      const total = 14_680_064;
      for (let done = 0; done < total; ) {
        await M.sleep(200);
        done = Math.min(total, done + 1_048_576);
        M.emit("update-progress", { downloaded: done, total });
      }
      // Die echte App startet nach der Installation neu.
      await M.sleep(500);
      location.reload();
      return null;
    },
    { authed: false },
  );

  M.command(
    "open_web_panel",
    () => {
      requireServer();
      console.info("[Vorführmodus] Web-Panel würde geöffnet:", M.state.serverUrl + "/admin");
      return null;
    },
    { authed: false },
  );

  M.command("api", apiCommand, { authed: false });

  // --- invoke ------------------------------------------------------------------------------

  async function invoke(cmd, args) {
    const c = commands[cmd];
    await M.latency();
    if (!c) {
      // So lehnt Tauri unbekannte Commands ab (Text, kein ApiError).
      throw `Command ${cmd} not found`;
    }
    try {
      if (c.authed) M.authed();
      const out = await c.handler(args || {});
      console.debug("[Vorführmodus]", cmd, args, "→", out);
      return M.clone(out);
    } catch (e) {
      if (e instanceof MockFehler) {
        console.debug("[Vorführmodus]", cmd, args, "→ Fehler", e.code, e.message);
        throw { code: e.code, message: e.message };
      }
      console.error("[Vorführmodus] Fehler im Mock", cmd, args, e);
      throw { code: "internal", message: `Vorführmodus: ${e && e.message ? e.message : e}` };
    }
  }

  if (M.active) {
    window.__TAURI__ = { core: { invoke }, event: { listen } };
    console.info("[Vorführmodus] aktiv, Modi:", [...modes].join(", ") || "Standard");
  }
})();
