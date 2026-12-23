-- Wer hat welchen Inhalt kürzlich selbst hochgeladen? Nur damit oder mit Zugriff
-- auf eine Datei, die ihn schon verwendet, darf jemand ihn für eine Datei nutzen.
-- Bis die Datei im Verlauf steht, schützt die Zeile den Inhalt vor dem Aufräumen.
-- Danach verfällt sie.
CREATE TABLE uploaded_contents (
    account BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    -- Prüfsumme, unter der er in der Dateiablage liegt.
    hash BLOB NOT NULL,
    size INTEGER NOT NULL,
    -- Millisekunden seit 1970.
    uploaded_at INTEGER NOT NULL,
    PRIMARY KEY (account, hash, size)
) STRICT, WITHOUT ROWID;

-- Findet schnell, welche Dateien einen Inhalt verwenden.
CREATE INDEX file_contents ON changes (value) WHERE field = 'file.content';
