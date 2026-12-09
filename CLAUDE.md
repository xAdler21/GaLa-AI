# GaLa-AI – Hinweise für Claude Code

Lokales KI-System für einen GaLaBau-Betrieb:
1. **Angebotsautomatisierung:** LVs einlesen (PDF, Scan, GAEB, Excel), Preise aus Alt-LVs vorschlagen, Material bei Lieferanten anfragen, Angebot als X84/PDF/Excel.
2. **Dokumenten-Chatbot:** indexiert das Netzlaufwerk (überwiegend gescanntes Papier) und beantwortet Fragen mit Quellen.

Fachliche Architektur, Preis-Engine und Meilensteine stehen in [docs/ARCHITEKTUR.md](docs/ARCHITEKTUR.md). Betrieb und VMs stehen in [docs/BETRIEB.md](docs/BETRIEB.md). Diese Datei enthält die Verträge zwischen den Teilen.

## Clients

- **Desktop-App** (`apps/desktop`, Tauri 2 + Leptos CSR) mit NSIS-Installer und signiertem Auto-Updater. Das ist die einzige Nutzeroberfläche. Es gibt **keine** Web-App für Endnutzer.
- **Web-Panel** auf dem Coordinator (server-gerendert, askama + HTMX):
  - öffentliche Startseite mit Download des Installers und des CA-Zertifikats
  - Admin-Login mit Server-Update, Wartungsmodus, Desktop-Releases, dem Schalter für den Claude-Zugang und dem Zustand des Dokumenten-Index (Worker, Warteschlange)

## VMs

| Host | GPU | Läuft dort |
|---|---|---|
| `gala-coordinator` | keine | Postgres 17 + pgvector, `coordinator` (axum), Caddy (TLS), `worker --role cpu`, Datei-Store `/srv/gala/data` (per NFS an gala-ocr) |
| `gala-ocr` | keine | `worker --role vision`: OCR (oar-ocr) und Embeddings (BGE-M3), beides auf der CPU |
| `gala-llm` | RTX 3070 + GTX 1070 (16 GB, Layer-Split, Treiber 580) | `llama-server` (OpenAI-kompatibel) auf `:8080`, Reranker (zweiter llama-server) auf `:8082` |

Das Netzlaufwerk (NAS) ist auf gala-coordinator und gala-ocr read-only unter `/mnt/archiv` eingebunden.

Die Prozesse kommunizieren **nur über Postgres, den Datei-Store und HTTP zu llama-server**. Es gibt keinen Message-Broker.

### Ports

| Dienst | Adresse | Zugriff |
|---|---|---|
| Caddy (TLS, interne CA) | `gala-coordinator:443` | LAN/VPN |
| Coordinator, öffentlich | `127.0.0.1:8080` | nur über Caddy |
| Coordinator, intern (`/internal/*`) | `0.0.0.0:8081` | Firewall: nur die drei VMs |
| Postgres | `gala-coordinator:5432` | Firewall: nur gala-ocr |
| llama-server | `gala-llm:8080` | Firewall: nur gala-coordinator und gala-ocr |
| Reranker (llama-server `--reranking`) | `gala-llm:8082` | Firewall: nur gala-coordinator |

## Verträge

### Desktop-API (`/api/v1`)
Die DTOs stehen in `crates/api-types/src/client.rs` und sind die einzige Quelle der Wahrheit.

- **Routen:**
  - `GET /health`
  - `POST /auth/login`, `POST /auth/logout`
  - `GET /me`
  - `POST /chat`, `POST /chat/stream` (gleiche Anfrage; Antwort als NDJSON, je Zeile ein `ChatStreamEvent`: `status`, `delta`, `reset`, zuletzt `done` oder `error`. Die App fällt bei 404 auf `/chat` zurück)
  - `GET /lvs`, `POST /lvs` (Import, Datei als Base64), `GET /lvs/{id}`, `DELETE /lvs/{id}`
  - `PUT /lvs/{id}/prices` (EP setzen, mit `revision`; veraltet → 409 `conflict`)
  - `GET /lvs/{id}/export/{x84|d84|xlsx}` (JSON mit Base64; X84 nur aus X8x, D84 nur aus D8x)
  - `GET /lvs/{id}/suggestions` (frühere EPs zu ähnlichen Kurztexten aus der Preis-Historie)
  - `PUT /lvs/{id}/meta` (`LvMetaUpdate`: Name, Projekt, Status, Fälligkeit, Nachlass, Notizen, Angebotsnummer), `POST /lvs/{id}/duplicate` (`LvDuplicateRequest`, optional ohne Preise)
  - `GET /prices/search?q=` (Preis-Historie durchsuchen, ab 3 Zeichen)
  - `GET /prices/engine` (`PriceEngineInfo`: Baupreisindex, Stellschrauben, Stichtag; die App rechnet Vorschläge damit selbst)
  - `GET /customers`, `POST /customers`, `GET|PUT|DELETE /customers/{id}`; ebenso `/projects` und `/projects/{id}`. Löschen eines noch verwendeten Datensatzes → 409 `in_use`
  - `GET /reminders`, `POST /reminders`, `PUT|DELETE /reminders/{id}` (Wiedervorlagen)
  - `GET /dashboard` (Kennzahlen, fällige Angebote und Wiedervorlagen), `GET /users`
  - `GET /company`, `PUT /company` (Firmendaten; nur Admins, sonst 403 `forbidden`)
  - Einkauf (siehe „Einkauf“):
    - `GET|POST /suppliers` (`?q=&archived=`), `GET|PUT|DELETE /suppliers/{id}` (Lieferanten; Löschen mit Anfragen → 409 `in_use`)
    - `GET|POST /lvs/{id}/materials`, `PUT|DELETE /lvs/{id}/materials/{material_id}`, `POST /lvs/{id}/materials/extract`, `PUT /lvs/{id}/breakdown/{oz}` (alle antworten mit `LvMaterials`)
    - `GET|POST /inquiries` (`?lv_id=&supplier_id=&status=`; POST legt je Lieferant eine Anfrage an), `GET|PUT|DELETE /inquiries/{id}`, `GET /inquiries/{id}/document` (Excel), `POST /inquiries/{id}/send` (SMTP), `POST /inquiries/{id}/sent` (von Hand versendet)
    - `POST /inquiries/{id}/replies` (Upload, `ReplyUpload`), `POST /inquiries/{id}/replies/{reply_id}/parse` (neu auslesen), `GET /inquiries/{id}/replies/{reply_id}/files/{index}`
    - `GET|POST /supplier-prices` (`?q=&supplier_id=`; POST legt bestätigt an), `PUT|DELETE /supplier-prices/{id}` (PUT ändert und bestätigt)
    - Datei-Antworten sind `FileDownload` (Base64); die App speichert sie mit dem Tauri-Command `download_file` im Download-Ordner.
  - `GET /updates/{target}/{arch}/{current_version}`
- **Auth:** `Authorization: Bearer <token>`. In der DB liegt nur der SHA-256-Hash des Tokens.
- **Wartungsmodus:** Alles außer `health`, `auth/*` und `updates/*` antwortet mit 503 und `ApiError { code: "maintenance" }`.
- **Netzwerk:** Die App macht alle HTTP-Aufrufe im Rust-Teil (reqwest, Windows-Zertifikatsspeicher). Der Coordinator braucht deshalb kein CORS. Neue Routen ruft die Oberfläche über den allgemeinen Tauri-Command `api` (`method`, `path`, `body`) auf; er nimmt nur Pfade unter `/api/v1` an und hängt das Token an.
- **Allgemeine Fehlercodes:** `forbidden` (403): Aktion nur für Admins. `in_use` (409): Kunde, Projekt oder Lieferant wird noch verwendet und lässt sich nicht löschen.

### Desktop-Updates (Tauri-Updater, dynamisches Format)
- **Updater-Abfrage:** `GET /api/v1/updates/{target}/{arch}/{current_version}`.
  - `204`, wenn kein neueres veröffentlichtes Release existiert.
  - Sonst `200` mit `{version, notes, pub_date, url, signature}`.
- **Releases:** Im Admin-Panel werden Version, Notizen, `*-setup.exe` und der Inhalt der `.sig` hochgeladen, oder per SSH mit `coordinator release add --version --installer --signature [--notes] [--publish]` (im Container, Dateien unter `$GALA_DATA_DIR`). Gebaut wird mit `apps/desktop/build-release.ps1`, signiert mit `%USERPROFILE%/.tauri/gala-updater.key` (ohne Passwort, nicht im Repo).
  - Ablage: `$GALA_DATA_DIR/releases/<version>/`.
  - Erst nach „Veröffentlichen“ sichtbar.
- **Downloads:**
  - `GET /download` liefert den neuesten veröffentlichten Installer.
  - `GET /releases/{version}/{file}` liefert eine bestimmte Datei.

### Einstellungen (Tabelle `setting`, Key → jsonb)
- `maintenance` = `{"enabled": bool, "message": string|null, "since": rfc3339|null}`
- `claude_access` = `{"enabled": bool, "changed_at": rfc3339|null, "changed_by": string|null}`. Standard ist `false`.
- `bidder_name` = string: Bieter in Satz 04 der D84. Fehlt er, bleibt der Satz 04 der D83 stehen.
- `min_client_version` = string (Versionsnummer, leer = keine Grenze): im Admin-Panel setzbar, steht in `GET /health`. Ältere Desktop-Apps erzwingen das Update.
- `company` = jsonb mit den Feldern von `Company` (Firmendaten, dazu `mittellohn` und `zuschlag_pct` für die Aufgliederung), gesetzt über `PUT /api/v1/company`. Unabhängig von `bidder_name`.
- `inquiry_mode` = `"documents_only"` (Standard: Excel und Mailtext, Versand von Hand) oder `"approve_then_send"` (Versand per Klick über SMTP), im Admin-Panel.
- `price_index` = `pricing::PriceIndex` (`{"label", "werte": {"Q1/2024": 118.4, …}}`): Baupreisindex für die Preis-Engine, im Admin-Panel gepflegt. Fehlt er, werden Preise nicht fortgeschrieben.
- `price_params` = `pricing::Params` (Stellschrauben der Preis-Engine), geschrieben von `coordinator backtest --tune --save`. Fehlt es, gelten die Standardwerte.

Jede Änderung landet in `audit_log`.

### Claude-Zugang auf den VMs
Jede VM hat den Linux-Nutzer `claude` mit sudo (NOPASSWD). Den Schlüssel liefert sshd nur aus, wenn der Schalter im Admin-Panel an ist:
- **Schalter abfragen:** `GET http://gala-coordinator:8081/internal/claude-access` liefert `{"enabled": bool, "changed_at": ...}`.
- **Schlüssel ausliefern:** sshd ruft per `AuthorizedKeysCommand` `/usr/local/lib/gala/claude-keys %u` auf (als `nobody`). Das Skript gibt `/etc/gala/claude_authorized_keys` nur aus, wenn `enabled` true ist.
- **Coordinator nicht erreichbar:** Standard ist fail-closed. Das lässt sich pro VM in `/etc/gala/claude-access.conf` umstellen (`FAIL_MODE=open`).
- **Sitzungen beenden:** Der Timer `gala-claude-reaper.timer` (alle 30 s) beendet laufende `claude`-Sitzungen, sobald der Schalter sicher aus ist (`enabled: false`) oder der Coordinator bei fail-closed länger als 2 Minuten nicht erreichbar ist. Ein einzelner Netzfehler beendet nichts.
- **Aktualisieren:** Die `update.sh` der VMs gleichen `claude-keys`, `claude-reaper`, deren Units und `docker-firewall.sh` bei jedem Update mit dem Repo ab (`deploy/common/sync-host.sh`, nur schon installierte Dateien).
- **Admin-Zugang:** Der eigene Admin-Zugang des Betreibers ist davon nie betroffen.

### Server-Update aus dem Admin-Panel
- **Anstoßen:** Der Coordinator (läuft nicht als root) schreibt `$GALA_STATE_DIR/update-request.json`:
  `{"requested_by", "requested_at", "ref", "maintenance": bool}`.
- **Ausführen:** `gala-update.path` (systemd) startet `gala-update.service`. Der Dienst führt `deploy/coordinator/update.sh` als root aus. Das Skript schreibt erst `running` und löscht dann die Anfrage. Es lädt die Images des Commits (siehe „Images“) und wartet dabei, falls die CI sie noch baut.
- **Abbruch:** Bei Fehler, Signal oder unerwartetem Ende schreibt das Skript `failed` und räumt die Anfrage weg. Ein verwaistes `running` (hart beendeter Lauf) setzt der nächste Lauf auf `failed`.
- **Status:** Das Skript schreibt `$GALA_STATE_DIR/update-status.json`:
  `{"state": "idle|running|succeeded|failed", "ref", "started_at", "finished_at", "message", "log_tail"}`.
- **Wartungsmodus beenden:** `POST http://gala-coordinator:8081/internal/maintenance` mit Header `X-Gala-Internal-Token: $GALA_INTERNAL_TOKEN` und Body `{"enabled": false}`.

### Images
- **Bauen:** `.github/workflows/images.yml` baut bei jedem Push auf `main` `coordinator`, `worker-cpu`, `worker-vision` und `bench`, testet sie und legt sie als `ghcr.io/<besitzer>/<repo>/<name>:<commit-sha>` ab (zusätzlich die Tags `main` und die Versionsnummer `<major>.<minor>.<lauf>`, z. B. `0.1.12`: major.minor aus `[workspace.package]` in `Cargo.toml`, lauf = Nummer des Workflow-Laufs). Sind alle Images oben, setzt der Workflow das Git-Tag `v0.1.12`. Im Admin-Panel wird per Versionsnummer (oder `main`) aktualisiert; angezeigt werden nur Versionsnummern, keine Commit-Hashes.
- **Bereitstellen:** `deploy/common/images.sh <coordinator|ocr> <commit-sha>` lädt die Images des Commits (oder baut lokal) und schreibt `/etc/gala/image.env` mit `GALA_IMAGE_REPO`, `GALA_IMAGE_TAG`, `GALA_VERSION`. `dc.sh` reicht die Datei an compose weiter; ohne sie gelten `gala/<name>:local`.
- **Einstellungen** in `/etc/gala/hosts.env`: `GALA_IMAGE_SOURCE` = `registry` (Standard) oder `build`, `GALA_IMAGE_REGISTRY`, `GALA_IMAGE_WAIT_MIN`.
- `update.sh` und `install.sh` bauen nicht selbst, sondern rufen `images.sh` auf.

### Worker-Status (Tabelle `worker_status`)
- Jeder Worker schreibt alle 30 s per UPSERT über `name`: `role` (`cpu`|`vision`), `ocr_device` (nur vision, im Betrieb `cpu`), `build_rev`, `started_at`, `last_seen`.
- Das Admin-Panel wertet einen Worker nach 90 s ohne Meldung als ausgefallen (`GET /admin/index/status`, HTMX-Fragment).
- OCR läuft im Betrieb auf der CPU (gala-ocr hat keine Grafikkarte, die Images enthalten kein CUDA). `GALA_OCR_DEVICE=cuda` geht nur mit dem Feature `worker/cuda`; lädt der CUDA-Provider dann nicht, beendet sich der Worker mit Fehler (kein stiller Rückfall auf die CPU).

### Umgebungsvariablen
| Variable | Wer | Bedeutung |
|---|---|---|
| `DATABASE_URL` | coordinator, worker | Postgres |
| `GALA_BIND` / `GALA_INTERNAL_BIND` | coordinator | Standard `127.0.0.1:8080` / `0.0.0.0:8081` |
| `GALA_PUBLIC_URL` | coordinator | z. B. `https://gala-coordinator`. Für die Update-URLs liefert sie nur das Schema (und den Rückfall); Host und Port kommen aus dem `Host`-Header der Anfrage |
| `GALA_TRUSTED_PROXIES` | coordinator | Proxys, deren `X-Forwarded-For` zählt (Client-IP für Login-Sperre und Audit): CIDR-Liste, getrennt durch Komma oder Leerzeichen. Leer: Loopback und private Netze. Ein ungültiger Eintrag verhindert den Start |
| `GALA_HEALTH_WAIT_S` | update.sh | Wartezeit auf den Health-Check nach dem Neustart, Standard 900 s |
| `GALA_DATA_DIR` | coordinator, worker | Datei-Store (Releases, Seitenbilder, Exporte) |
| `GALA_STATE_DIR` | coordinator, update.sh | Update-Anfrage und -Status |
| `GALA_INTERNAL_TOKEN` | coordinator, update.sh | Schutz für schreibende `/internal`-Routen |
| `GALA_ARCHIV_ROOT` | worker | Wurzel des Netzlaufwerks, Standard `/mnt/archiv` |
| `GALA_LLM_URL` | coordinator, worker | Standard `http://gala-llm:8080` |
| `GALA_RERANK_URL` | coordinator | Reranker, Standard `http://gala-llm:8082`; `off` schaltet ab |
| `GALA_EK_SCAN` | coordinator | `0` schaltet das Auslesen der Einkaufspreise ab (Standard an) |
| `GALA_EMBED_CACHE_DIR` | coordinator (Feature `embed`), worker (vision) | Modell-Cache für BGE-M3 |
| `PDFIUM_DIR` | coordinator, worker | Ordner mit libpdfium, falls nicht systemweit installiert (das Coordinator-Image bringt sie unter `/usr/local/lib/gala` mit) |
| `GALA_SMTP_URL` | coordinator | Versand der Preisanfragen: `smtps://user:pass@host:465` oder `smtp://user:pass@host:587?tls=required`; leer = kein Versand |
| `GALA_MAIL_FROM` | coordinator | Absender der Preisanfragen (Antworten müssen in dem Postfach landen, das `GALA_IMAP_URL` abruft) |
| `GALA_IMAP_URL` | coordinator | Abruf der Antworten: `imaps://user:pass@host:993/INBOX`; leer = nur Upload in der App |
| `GALA_IMAP_POLL_S` | coordinator | Abrufintervall in Sekunden, 30–86400, Standard 300 |
| `GALA_OCR_DEVICE` | worker (vision) | `cpu` (Standard, in `deploy/ocr/compose.yml` fest gesetzt). `cuda` nur mit Feature `worker/cuda` |
| `GALA_WORKER_NAME` | worker | Name in `index_task.worker` und `worker_status`, Standard Hostname. Die compose-Dateien setzen feste Namen |
| `GALA_VERSION` | coordinator, worker | Versionsnummer des Images, z. B. `0.1.12` (setzt die CI per Build-Argument), erscheint im Admin-Panel. Lokale Builds: `<Cargo-Version>-lokal` |

### Cargo-Features
- `coordinator/embed`: Dokumenten-Chatbot (Frage-Embeddings per fastembed). Ohne das Feature antwortet `POST /api/v1/chat` mit 501. Im Docker-Image ist es standardmäßig an (`GALA_COORDINATOR_FEATURES`).
- `worker/vision`: OCR und Embeddings (CPU) für die Rolle `vision`. Ohne das Feature beendet sich `--role vision` mit einer Meldung.
- `worker/cuda`, `bench/cuda`: OCR auf einer GPU. Im Betrieb ungenutzt und nicht in der CI (das Build-Skript von ort-sys rc.13 bricht damit unter Linux ab).

### Dokumenten-Chatbot (`crates/chat`)
- Das LLM sucht selbst über Werkzeuge (OpenAI-Tool-Calls an llama-server): `suchen` (Hybrid-Suche, danach Reranker, die besten 6), `preise_suchen` (eigene EPs aus `price_ref`, Wortähnlichkeit des Kurztexts ab 0,6, höchstens 8), `seite_lesen` (Pfad, Seite), `ordner_auflisten` (Pfad). Treffer aus Pfaden mit „Lieferant“ tragen den Vermerk „Lieferantenbeleg: Einkaufspreise“.
- Runde 1 erzwingt ein Werkzeug (`tool_choice: required`), höchstens 4 Runden, die letzte ohne Werkzeuge. Quellennummern gelten für die ganze Frage; die Antwort liefert nur die zitierten Quellen (`ChatSource.nr`).
- Rückfall auf den einfachen Weg (eine Suche mit der Frage, Top 8): wenn das Modell in Runde 1 kein Werkzeug nutzt oder der Kontext überläuft.
- Reranker nicht erreichbar: Reihenfolge der Hybrid-Suche, 5 Minuten lang kein neuer Versuch.

### Chat-Fehlercodes
- `not_implemented` (501): Chatbot auf dem Server nicht aktiviert.
- `llm_unavailable` (503): llama-server nicht erreichbar.

### LV-Fehlercodes
- `invalid_file` (422): Import-Datei ist keine lesbare GAEB-Datei.
- `export_failed` (422): Abgabe ließ sich aus dem Original nicht erzeugen.
- `conflict` (409): Das LV wurde seit dem Laden von jemand anderem gespeichert.

### Preis-Historie (Tabelle `price_ref`)
- Der Worker (Rolle `cpu`) schreibt beim Extrahieren einer GAEB-Datei der Phase 84–86 deren Einheitspreise (Positionen mit Kurztext und EP > 0). Fehlen einer D84 die Texte, kommen sie aus einer Ausschreibung (D8x/X8x) im selben Ordner oder eine Ebene darüber, Zuordnung über die OZ.
- PDF-Angebote (Dateiname mit „Angebot“, ohne Lieferantenordner): sobald das Dokument fertig indiziert ist (auch OCR-Seiten), liest `ingest::pdf_prices` den AVA-Druck aus den Chunks (OZ + Kurztext, Mengenzeile `Menge Einheit EP [GP]`, GP muss zu Menge × EP passen). Nachholen für schon indizierte PDFs: `worker --backfill-pdf-prices`.
- Eigene Angebote: Mit Status abgegeben, beauftragt oder verloren stehen ihre EPs in `price_ref` (`lv_id` statt `document_id`, Phase 86 bei beauftragt, sonst 84, `offer_date` = Abgabedatum). Bei jedem Speichern von Preisen oder Status wird abgeglichen, fehlende holt der Coordinator beim Start nach. Ein Angebot schlägt sich nie selbst vor.
- Vorschläge (`GET /lvs/{id}/suggestions`): Trigramm-Ähnlichkeit (`pg_trgm`, ab 0,3) des Kurztexts, je Position 30 Kandidaten; gleicher Kurztext zum gleichen Preis zählt einmal. Die Preis-Engine (`crates/pricing`) wählt daraus die besten 6 und bis zu 3 ausgeschlossene (`PriceRef.key`, `own_status`). Die App rechnet daraus mit `pricing::propose` den Vorschlag (gewichteter Median, Spanne P20–P80, Konfidenz) und rechnet nach dem Abwählen einer Referenz sofort neu.
- Backtest: `coordinator backtest [--min-hit-rate X] [--tune [--save]]` (Median-APE, Trefferquote ±15 %, Abdeckung; ohne Datenleck).

### Einkaufspreise (Tabellen `ek_price`, `ek_scan`)
- Quelle: PDFs im Lieferantenordner (Angebot, Auftragsbestätigung, Preisliste; keine Lieferscheine).
- Der Coordinator liest sie im Hintergrund mit dem LLM (ein Beleg nach dem anderen, neueste zuerst, Text auf 12 000 Zeichen gekürzt). Positionen, deren Gesamtpreis nicht zu Menge × EP passt, fallen weg. `ek_scan` merkt sich die gelesene Fassung (sha256); ändert sich die Datei, wird sie neu gelesen.
- Solange ein Chat läuft und bis 60 s danach pausiert das Auslesen; ein laufender Beleg wird abgebrochen und später neu gelesen.
- Abschalten: `GALA_EK_SCAN=0` am Coordinator.
- Vorschläge: `PriceSuggestion.ek`, Trigramm-Ähnlichkeit der Artikelbezeichnung zum Kurztext, Einheit nicht gefiltert (gleiche Einheit zuerst), je Position höchstens 5.

### Einkauf (Lieferanten, Materialbedarf, Preisanfragen, Aufgliederung)
- **Materialbedarf** (`lv_material`): Zeilen je Position mit Warengruppe (`MATERIAL_CATEGORIES`), Menge je Einheit der Position und Verlust. `POST …/materials/extract` stellt einen Job ein; eine Hintergrundschleife im Coordinator (`materials::run`) liest mit dem LLM je 6 Positionen und ersetzt dabei nur Zeilen mit `source = llm`. Der Stand steht in `LvMaterials.job`.
- **Preisanfragen:** Nummer `ANF-JJJJ-NNNN` (`counters`), steht im Betreff. Den Mailtext und den Grund, warum nicht per Klick versendet werden kann, liefert der Server (`InquiryMail`). Das Excel baut `export::inquiry_to_xlsx` (gelbe Spalten zum Eintragen).
- **Antworten:** per IMAP (`mail::run_imap`: `UNSEEN SUBJECT "ANF-"`, neueste zuerst, je Abruf höchstens 50 Mails, je Befehl an den Mailserver höchstens 300 s; Zuordnung über die Nummer; nur zugeordnete Mails werden als gelesen markiert, nicht zugeordnete bis zum Neustart nicht erneut geladen, doppelte Message-IDs zählen einmal) oder als Upload (PDF, Excel, Text, `.eml`). Bricht das Speichern einer Mail den Coordinator zweimal ab (Zähler `$GALA_STATE_DIR/imap-inflight-<uidvalidity>-<uid>`), wird sie ohne Speichern als gelesen markiert und im Log gemeldet. Automatische Antworten (`Auto-Submitted` ≠ `no`, `X-Autoreply`, `X-Autorespond`, `Precedence: auto_reply`, `multipart/report`) werden mit Vermerk gespeichert, ändern den Status nicht und gehen nicht ans LLM. Anhänge liegen unter `$GALA_DATA_DIR/inquiries/<anfrage>/<antwort>/`. Text kommt aus PDF (PDFium, ohne OCR, höchstens 120 s je Datei), xlsx/xlsm (calamine, nur Zellen mit Inhalt, Vorprüfung der Zip-Teile; xls und ods werden nicht gelesen) und Text.
- **Preise auslesen:** `inquiries::run_parser` liest jede Antwort mit dem LLM (`max_tokens` 10 000). Die angefragten Positionen gehen mit höchstens 4 000 Zeichen ein, die Antwort (Anhänge zuerst, vom Mailtext bleiben mindestens 3 000 Zeichen) mit höchstens 12 000. GP muss zu Menge × EP passen (Toleranz 1 % bzw. ein halber Cent je Einheit). Ohne Preise und mit nicht lesbarem Anhang (z. B. Scan) endet das Auslesen mit Fehler und Grund. Ergebnis sind Vorschläge (`supplier_price.status = vorschlag`); erst bestätigte Preise erscheinen in `LvMaterials.prices` (gültig bis `needed_until` zuerst, dann gleiche Einheit, dann günstigster).
- **Aufgliederung** (`lv_breakdown`, `lv_material.preis`): EP = (Lohn + Material + Gerät + Fremd) · (1 + Zuschlag), gerechnet mit `api_types::client::breakdown_sum` in App und Server. Die App übernimmt den EP auf Wunsch in die Position.
- Beide Hintergrundschleifen wachen über `AppState.work` auf (sonst alle 60 s) und pausieren währenddessen das Auslesen der Einkaufspreise.
- **Fehlercodes:** `mail_failed` (502): SMTP-Versand gescheitert. `conflict` (409): dieselbe Mail ist schon als Antwort gespeichert.

### Migrationen
`crates/db/migrations/`, Nummernkreise siehe `crates/db/src/lib.rs` (`0300`–`0399`: Kunden, Projekte, Wiedervorlagen; `0400`–`0499`: Einkauf).

## Konventionen

- **Sprache:** Kommentare, Doku und UI-Texte auf Deutsch, Bezeichner wie im bestehenden Code.
- **Rust:**
  - Edition 2024, `[lints] workspace = true`, `unsafe_code` verboten.
  - `cargo fmt` und `cargo clippy --workspace --all-targets -- -D warnings` müssen sauber sein.
- **sqlx:** nur Laufzeit-Queries (`sqlx::query`/`query_as`), keine `query!`-Makros. `sqlx::migrate!` ist erlaubt.
- **Abhängigkeiten:** Gemeinsam genutzte Abhängigkeiten gehören in `[workspace.dependencies]`.
- **Fehler:** `thiserror` in Libraries, `anyhow` in Apps.
- **Desktop-App:** `apps/desktop` ist ein **eigener** Cargo-Workspace (Tauri und trunk) und bindet `api-types` per Pfad ein.

## Bauen unter Windows

Das Repo liegt auf einem Netzlaufwerk. Das Build-Verzeichnis muss deshalb lokal liegen:

```powershell
$env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\cargo-target\gala"
cargo test --workspace
```

`git` ist in der PowerShell der Claude-Code-Sitzung nicht im PATH.
