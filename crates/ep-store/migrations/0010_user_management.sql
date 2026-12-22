-- Mit einem gesperrten Konto kann sich niemand anmelden.
ALTER TABLE local_logins
    ADD COLUMN blocked INTEGER NOT NULL DEFAULT 0 CHECK (blocked IN (0, 1));

-- Wer wann welches Recht geändert hat. Zeilen kommen nur dazu.
CREATE TABLE permission_log (
    number INTEGER PRIMARY KEY,
    -- Millisekunden seit 1970.
    changed_at INTEGER NOT NULL,
    -- Kein CASCADE: Das Protokoll verhindert, dass ein Konto daraus verschwindet.
    author BLOB NOT NULL REFERENCES accounts (id),
    account BLOB NOT NULL REFERENCES accounts (id),
    permission INTEGER NOT NULL,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1))
) STRICT;
