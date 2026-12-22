-- Welche Datei oder welcher Ordner für welches Konto freigegeben ist.
--
-- Steht nicht im Verlauf, weil den auch Geräte ohne Zugriff bekommen. Freigaben
-- gelöschter Einträge bleiben, falls jemand den Eintrag wiederherstellt.
CREATE TABLE file_shares (
    project BLOB NOT NULL,
    entry BLOB NOT NULL,
    account BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    PRIMARY KEY (project, entry, account)
) STRICT, WITHOUT ROWID;

CREATE INDEX file_shares_by_account ON file_shares (account);
