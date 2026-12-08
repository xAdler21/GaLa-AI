-- Preis-Engine (M4): Preise aus eigenen Angeboten der App fließen in die Historie. Eine Zeile
-- stammt entweder aus einem Dokument im Archiv oder aus einem Angebot (lv).

ALTER TABLE price_ref
    ALTER COLUMN document_id DROP NOT NULL,
    ADD COLUMN lv_id uuid REFERENCES lv (id) ON DELETE CASCADE,
    -- Angebotsdatum bei Zeilen aus der App; bei Dokumenten gilt das Dateidatum.
    ADD COLUMN offer_date date,
    ADD CONSTRAINT price_ref_herkunft_chk CHECK (document_id IS NOT NULL OR lv_id IS NOT NULL);
CREATE INDEX price_ref_lv_idx ON price_ref (lv_id) WHERE lv_id IS NOT NULL;
