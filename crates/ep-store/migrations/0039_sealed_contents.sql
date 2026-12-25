-- Nur in der Desktop-App: womit sich die Dateien an einer Direktnachricht öffnen lassen,
-- solange der Hauptserver sie noch nicht bestätigt hat. Der PC bekommt sie nur verschlüsselt.
CREATE TABLE sealed_contents (
    message BLOB NOT NULL,
    hash BLOB NOT NULL,
    size INTEGER NOT NULL,
    -- Mit dieser Änderung entstand sie, auf diesem Gerät.
    change BLOB NOT NULL,
    from_device BLOB NOT NULL,
    secret BLOB NOT NULL,
    -- Der verschlüsselte Inhalt.
    sealed_hash BLOB NOT NULL,
    sealed_size INTEGER NOT NULL,
    PRIMARY KEY (message, hash, size)
) STRICT;

-- Nur auf dem PC für den temporären Server: verschlüsselte Inhalte zu den Umschlägen einer
-- Änderung. Den Schlüssel kennt er nicht.
CREATE TABLE envelope_contents (
    change BLOB NOT NULL,
    from_device BLOB NOT NULL,
    hash BLOB NOT NULL,
    size INTEGER NOT NULL,
    -- Prüfsumme des Eintrags. Daran erkennt der PC, dass der Hauptserver ihn schon hat.
    entry BLOB NOT NULL,
    PRIMARY KEY (change, from_device, hash, size)
) STRICT;
