-- Belege, deren LLM-Ausgabe beim ersten Massenlauf (November 2026) nicht lesbar war, noch einmal
-- auslesen: Ohne Eintrag in `ek_scan` nimmt der Coordinator sie wieder auf. Nachgestellt liefern
-- sie inzwischen gültige Antworten.
DELETE FROM ek_scan WHERE error = 'Antwort passt nicht zum erwarteten Typ';
