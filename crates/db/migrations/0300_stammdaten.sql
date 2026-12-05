-- Stammdaten und Angebotsverwaltung: Kunden, Projekte (Bauvorhaben), Nummernkreise und
-- Wiedervorlagen. Das LV (Tabelle lv) wird zum Angebot mit Projekt, Status, Abgabetermin,
-- Angebotsnummer und Nachlass.

CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- Fortlaufende Nummern je Kreis und Jahr, z. B. Projekte P-2026-0001, Angebote A-2026-0001.
CREATE TABLE counter (
    kind   text NOT NULL,
    year   integer NOT NULL,
    value  integer NOT NULL CHECK (value > 0),
    PRIMARY KEY (kind, year)
);

CREATE SEQUENCE customer_nr_seq START WITH 10001;

CREATE TABLE customer (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    -- Kundennummer, fortlaufend ab 10001.
    nr          integer NOT NULL UNIQUE DEFAULT nextval('customer_nr_seq'),
    kind        text NOT NULL DEFAULT 'privat'
                CHECK (kind IN ('privat', 'gewerblich', 'oeffentlich')),
    -- Firma oder „Nachname, Vorname“.
    name        text NOT NULL CHECK (btrim(name) <> ''),
    -- Ansprechpartner.
    contact     text NOT NULL DEFAULT '',
    street      text NOT NULL DEFAULT '',
    zip         text NOT NULL DEFAULT '',
    city        text NOT NULL DEFAULT '',
    phone       text NOT NULL DEFAULT '',
    mobile      text NOT NULL DEFAULT '',
    email       text NOT NULL DEFAULT '',
    notes       text NOT NULL DEFAULT '',
    archived    boolean NOT NULL DEFAULT false,
    created_by  uuid REFERENCES app_user (id) ON DELETE SET NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);
ALTER SEQUENCE customer_nr_seq OWNED BY customer.nr;
CREATE INDEX customer_search_idx ON customer
    USING gin ((name || ' ' || contact || ' ' || city || ' ' || email) gin_trgm_ops);

CREATE TABLE project (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    -- Projektnummer P-JJJJ-NNNN (Tabelle counter).
    nr           text NOT NULL UNIQUE,
    name         text NOT NULL CHECK (btrim(name) <> ''),
    -- Kunden mit Projekten lassen sich nicht löschen, nur archivieren.
    customer_id  uuid REFERENCES customer (id) ON DELETE RESTRICT,
    status       text NOT NULL DEFAULT 'anfrage'
                 CHECK (status IN ('anfrage', 'angebot', 'auftrag', 'ausfuehrung',
                                   'abgerechnet', 'abgeschlossen', 'verloren')),
    -- Anschrift der Baustelle.
    street       text NOT NULL DEFAULT '',
    zip          text NOT NULL DEFAULT '',
    city         text NOT NULL DEFAULT '',
    start_date   date,
    end_date     date,
    notes        text NOT NULL DEFAULT '',
    archived     boolean NOT NULL DEFAULT false,
    created_by   uuid REFERENCES app_user (id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    CHECK (end_date IS NULL OR start_date IS NULL OR end_date >= start_date)
);
CREATE INDEX project_customer_idx ON project (customer_id);
CREATE INDEX project_search_idx ON project
    USING gin ((nr || ' ' || name || ' ' || city) gin_trgm_ops);

ALTER TABLE lv
    -- Projekte mit Angeboten lassen sich nicht löschen, nur archivieren.
    ADD COLUMN project_id    uuid REFERENCES project (id) ON DELETE RESTRICT,
    ADD COLUMN status        text NOT NULL DEFAULT 'entwurf'
                             CHECK (status IN ('entwurf', 'abgegeben', 'beauftragt',
                                               'verloren', 'zurueckgezogen')),
    -- Angebotsnummer A-JJJJ-NNNN, vergeben beim Abgeben oder Drucken.
    ADD COLUMN offer_nr      text UNIQUE,
    -- Abgabetermin der Ausschreibung.
    ADD COLUMN due_at        timestamptz,
    ADD COLUMN submitted_at  timestamptz,
    -- Letzter Statuswechsel (Auswertung „beauftragt/verloren in 12 Monaten“).
    ADD COLUMN status_changed_at timestamptz,
    ADD COLUMN discount_pct  numeric(5, 2) NOT NULL DEFAULT 0
                             CHECK (discount_pct >= 0 AND discount_pct < 100),
    ADD COLUMN notes         text NOT NULL DEFAULT '';
CREATE INDEX lv_project_idx ON lv (project_id);
CREATE INDEX lv_status_idx ON lv (status);

-- Wiedervorlagen (Aufgaben mit Datum), optional an Kunde, Projekt oder Angebot gebunden.
CREATE TABLE reminder (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    title        text NOT NULL CHECK (btrim(title) <> ''),
    due_date     date NOT NULL,
    done_at      timestamptz,
    customer_id  uuid REFERENCES customer (id) ON DELETE CASCADE,
    project_id   uuid REFERENCES project (id) ON DELETE CASCADE,
    lv_id        uuid REFERENCES lv (id) ON DELETE CASCADE,
    assigned_to  uuid REFERENCES app_user (id) ON DELETE SET NULL,
    created_by   uuid REFERENCES app_user (id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX reminder_open_idx ON reminder (due_date) WHERE done_at IS NULL;
CREATE INDEX reminder_project_idx ON reminder (project_id);
CREATE INDEX reminder_customer_idx ON reminder (customer_id);
CREATE INDEX reminder_lv_idx ON reminder (lv_id);
