-- Links nach außen zu einer Datei oder einem Ordner.
--
-- Stehen nicht im Verlauf, weil den auch andere Geräte bekommen. Links zu
-- gelöschten Einträgen bleiben, falls jemand den Eintrag wiederherstellt. Ein
-- zurückgenommener Link wird gelöscht, seine Adresse entsteht nie wieder.
CREATE TABLE file_links (
    id BLOB PRIMARY KEY,
    project BLOB NOT NULL,
    entry BLOB NOT NULL,
    -- 128 Bit Zufall aus der Adresse. Steht hier lesbar, damit sich der Link
    -- später noch einmal kopieren lässt.
    secret BLOB NOT NULL UNIQUE,
    -- Argon2id. Fehlt, wenn der Link kein Passwort verlangt.
    password_hash TEXT,
    needs_sign_in INTEGER NOT NULL CHECK (needs_sign_in IN (0, 1)),
    -- Millisekunden seit 1970. Fehlt, wenn der Link nicht abläuft.
    expires_at INTEGER,
    created_by BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    CHECK (password_hash IS NULL OR needs_sign_in = 0)
) STRICT, WITHOUT ROWID;

CREATE INDEX file_links_by_project ON file_links (project);
CREATE INDEX file_links_by_account ON file_links (created_by);
