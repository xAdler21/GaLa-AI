-- Einkauf: Lieferanten, Materialbedarf der Angebote, Preisanfragen mit Antworten,
-- Lieferantenpreise (Preis-Cache mit Gültigkeit) und Aufgliederung der Einheitspreise.

CREATE EXTENSION IF NOT EXISTS pg_trgm;

CREATE TABLE supplier (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name        text NOT NULL CHECK (btrim(name) <> ''),
    contact     text NOT NULL DEFAULT '',
    street      text NOT NULL DEFAULT '',
    zip         text NOT NULL DEFAULT '',
    city        text NOT NULL DEFAULT '',
    phone       text NOT NULL DEFAULT '',
    email       text NOT NULL DEFAULT '',
    -- Warengruppen (Schlüssel wie lv_material.kategorie), z. B. {pflaster,schuettgut}.
    categories  text[] NOT NULL DEFAULT '{}',
    notes       text NOT NULL DEFAULT '',
    archived    boolean NOT NULL DEFAULT false,
    created_by  uuid REFERENCES app_user (id) ON DELETE SET NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX supplier_search_idx ON supplier
    USING gin ((name || ' ' || contact || ' ' || city || ' ' || email) gin_trgm_ops);

-- Materialbedarf je Position: Menge Material je Einheit der Position, plus Verlust.
CREATE TABLE lv_material (
    id                uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    lv_id             uuid NOT NULL REFERENCES lv (id) ON DELETE CASCADE,
    oz                text NOT NULL,
    kategorie         text NOT NULL,
    bezeichnung       text NOT NULL CHECK (btrim(bezeichnung) <> ''),
    einheit           text NOT NULL,
    menge_je_einheit  numeric NOT NULL CHECK (menge_je_einheit > 0),
    verlust_pct       numeric NOT NULL DEFAULT 0 CHECK (verlust_pct >= 0 AND verlust_pct < 100),
    -- Gewählter Einkaufspreis je Materialeinheit (Aufgliederung), sonst NULL.
    preis             numeric CHECK (preis >= 0),
    -- Herkunft des Preises: Lieferantenpreis (supplier_price.id) oder von Hand.
    preis_ref         uuid,
    source            text NOT NULL CHECK (source IN ('llm', 'manuell')),
    created_at        timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX lv_material_lv_idx ON lv_material (lv_id, oz);

-- Auslesen des Materialbedarfs mit dem LLM (eine Zeile je Angebot, abgearbeitet vom Coordinator).
CREATE TABLE lv_material_job (
    lv_id         uuid PRIMARY KEY REFERENCES lv (id) ON DELETE CASCADE,
    state         text NOT NULL CHECK (state IN ('wartet', 'laeuft', 'fertig', 'fehler')),
    done          integer NOT NULL DEFAULT 0,
    total         integer NOT NULL DEFAULT 0,
    error         text,
    requested_by  uuid REFERENCES app_user (id) ON DELETE SET NULL,
    requested_at  timestamptz NOT NULL DEFAULT now(),
    finished_at   timestamptz
);

-- Preisanfrage an einen Lieferanten, Nummer ANF-JJJJ-NNNN (Tabelle counter).
CREATE TABLE inquiry (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    nr           text NOT NULL UNIQUE,
    lv_id        uuid REFERENCES lv (id) ON DELETE SET NULL,
    -- Lieferanten mit Anfragen lassen sich nicht löschen, nur archivieren.
    supplier_id  uuid NOT NULL REFERENCES supplier (id) ON DELETE RESTRICT,
    status       text NOT NULL DEFAULT 'entwurf'
                 CHECK (status IN ('entwurf', 'versendet', 'beantwortet', 'erledigt')),
    -- Antwort erbeten bis.
    reply_by     date,
    -- Preise benötigt gültig bis (Bindefrist des Angebots).
    valid_until  date,
    -- Begleittext der Anfrage.
    message      text NOT NULL DEFAULT '',
    sent_at      timestamptz,
    -- 'mail': vom Coordinator verschickt, 'selbst': vom Nutzer.
    sent_via     text CHECK (sent_via IN ('mail', 'selbst')),
    sent_to      text,
    created_by   uuid REFERENCES app_user (id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX inquiry_lv_idx ON inquiry (lv_id);
CREATE INDEX inquiry_supplier_idx ON inquiry (supplier_id);

CREATE TABLE inquiry_item (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    inquiry_id   uuid NOT NULL REFERENCES inquiry (id) ON DELETE CASCADE,
    ord          integer NOT NULL,
    bezeichnung  text NOT NULL,
    einheit      text NOT NULL,
    menge        numeric NOT NULL CHECK (menge > 0),
    UNIQUE (inquiry_id, ord)
);

-- Antwort eines Lieferanten (Mail aus dem IMAP-Postfach oder von Hand hochgeladen).
CREATE TABLE inquiry_reply (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    inquiry_id    uuid NOT NULL REFERENCES inquiry (id) ON DELETE CASCADE,
    source        text NOT NULL CHECK (source IN ('mail', 'upload')),
    -- Message-ID der Mail: dieselbe Mail wird nur einmal übernommen.
    message_id    text UNIQUE,
    from_addr     text NOT NULL DEFAULT '',
    subject       text NOT NULL DEFAULT '',
    received_at   timestamptz NOT NULL DEFAULT now(),
    body          text NOT NULL DEFAULT '',
    -- Anhänge: [{"name", "path" (relativ zu GALA_DATA_DIR), "size"}].
    files         jsonb NOT NULL DEFAULT '[]',
    -- Text für das Auslesen der Preise (Mailtext und Text der Anhänge).
    text          text NOT NULL DEFAULT '',
    parse_state   text NOT NULL DEFAULT 'wartet'
                  CHECK (parse_state IN ('wartet', 'laeuft', 'fertig', 'fehler')),
    parse_error   text,
    created_by    uuid REFERENCES app_user (id) ON DELETE SET NULL
);
CREATE INDEX inquiry_reply_inquiry_idx ON inquiry_reply (inquiry_id);
CREATE INDEX inquiry_reply_parse_idx ON inquiry_reply (received_at) WHERE parse_state = 'wartet';

-- Lieferantenpreise (Preis-Cache): ausgelesen aus Antworten (Vorschlag) oder von Hand; zählen
-- für Aufgliederung und Anfragen erst bestätigt.
CREATE TABLE supplier_price (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    supplier_id   uuid NOT NULL REFERENCES supplier (id) ON DELETE CASCADE,
    inquiry_id    uuid REFERENCES inquiry (id) ON DELETE SET NULL,
    reply_id      uuid REFERENCES inquiry_reply (id) ON DELETE SET NULL,
    bezeichnung   text NOT NULL CHECK (btrim(bezeichnung) <> ''),
    einheit       text NOT NULL DEFAULT '',
    ep            numeric NOT NULL CHECK (ep > 0),
    mindestmenge  numeric CHECK (mindestmenge > 0),
    gueltig_bis   date,
    -- Fracht, Staffel, Lieferzeit usw. als Text.
    hinweis       text NOT NULL DEFAULT '',
    status        text NOT NULL CHECK (status IN ('vorschlag', 'bestaetigt')),
    confirmed_by  uuid REFERENCES app_user (id) ON DELETE SET NULL,
    confirmed_at  timestamptz,
    created_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX supplier_price_supplier_idx ON supplier_price (supplier_id);
CREATE INDEX supplier_price_reply_idx ON supplier_price (reply_id);
CREATE INDEX supplier_price_text_idx ON supplier_price USING gin (bezeichnung gin_trgm_ops);

-- Aufgliederung eines Einheitspreises: EP = (Lohn + Material + Gerät + Fremd) · (1 + Zuschlag).
-- Material kommt aus lv_material (Menge je Einheit · (1 + Verlust) · Preis).
CREATE TABLE lv_breakdown (
    lv_id       uuid NOT NULL REFERENCES lv (id) ON DELETE CASCADE,
    oz          text NOT NULL,
    -- Lohnminuten je Einheit.
    minuten     numeric NOT NULL DEFAULT 0 CHECK (minuten >= 0),
    -- Gerät und Fremdleistung in Euro je Einheit.
    geraet      numeric NOT NULL DEFAULT 0 CHECK (geraet >= 0),
    fremd       numeric NOT NULL DEFAULT 0 CHECK (fremd >= 0),
    updated_by  uuid REFERENCES app_user (id) ON DELETE SET NULL,
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (lv_id, oz)
);
