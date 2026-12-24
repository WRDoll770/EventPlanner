-- Prüfsumme des Eintrags an einem vorenthaltenen Platz. Bringt ihn später ein anderes
-- Gerät noch einmal, wird er nicht gespeichert. Bei älteren Plätzen fehlt sie.
ALTER TABLE withheld_confirmations ADD COLUMN entry BLOB;

CREATE INDEX withheld_entries ON withheld_confirmations (entry);
