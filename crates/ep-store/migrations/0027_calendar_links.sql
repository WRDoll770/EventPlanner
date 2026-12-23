-- Persönliche Links, über die Kalender-Apps die Projekte abonnieren.
CREATE TABLE calendar_links (
    -- Je Konto höchstens einer. Erneuern ersetzt ihn.
    account BLOB PRIMARY KEY NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    -- Nur die Prüfsumme. Wer die Datenbank liest, kennt den Link nicht.
    token_hash BLOB NOT NULL UNIQUE,
    -- Millisekunden seit 1970.
    created_at INTEGER NOT NULL
) STRICT;
