-- Alle unterschriebenen Serverlisten, die höchste gilt. Ältere bleiben, weil ein
-- Gerät verpasste Listen der Reihe nach braucht. Leer, solange es keinen zweiten
-- Hauptserver gibt.
CREATE TABLE server_lists (
    promotions INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    first_key BLOB NOT NULL,
    first_address TEXT NOT NULL,
    second_key BLOB,
    second_address TEXT,
    signer BLOB NOT NULL,
    signature BLOB NOT NULL,
    PRIMARY KEY (promotions, revision),
    CHECK ((second_key IS NULL) = (second_address IS NULL))
) STRICT;

-- Steigt mit jeder Änderung an einer Tabelle aus `server_copy.rs`. Die Auslöser
-- dafür legt das Programm bei jedem Öffnen an.
CREATE TABLE copy_revision (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    revision INTEGER NOT NULL
) STRICT;
INSERT INTO copy_revision (only_row, revision) VALUES (1, 0);
