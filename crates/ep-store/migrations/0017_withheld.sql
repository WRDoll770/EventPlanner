-- Nur auf Geräten: Plätze in der Reihenfolge des Hauptservers, deren Eintrag
-- dieses Gerät nicht bekommt, weil die Person keinen Zugriff auf die Datei hat.
CREATE TABLE withheld_confirmations (
    number INTEGER PRIMARY KEY,
    promotions INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    -- Unterschrift der Bestätigung, die dort steht.
    signature BLOB NOT NULL
) STRICT;

-- Findet schnell, welche Objekte Dateien oder Ordner sind.
CREATE INDEX file_changes ON changes (project, object)
    WHERE field GLOB 'file.*' OR field GLOB 'folder.*';
