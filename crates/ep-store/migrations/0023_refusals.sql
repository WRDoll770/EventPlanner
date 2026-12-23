-- Was dieser Server als Hauptserver endgültig abgelehnt hat. Geräte, die eine
-- solche Änderung über einen anderen Weg bekommen haben, fragen danach.
CREATE TABLE refusals (
    -- Steigt mit jeder neuen Ablehnung.
    number INTEGER PRIMARY KEY,
    -- Prüfsumme des Eintrags.
    entry BLOB NOT NULL UNIQUE,
    reason INTEGER NOT NULL
) STRICT;
