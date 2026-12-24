-- Nur in der Desktop-App: neue Dateiinhalte, die der Hauptserver noch nicht hat. Bis dahin
-- bleiben die Einträge dazu im Postausgang.
CREATE TABLE new_contents (
    hash BLOB NOT NULL,
    size INTEGER NOT NULL,
    PRIMARY KEY (hash, size)
) STRICT;
