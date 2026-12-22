-- Jedes Konto, egal wie man sich damit anmeldet.
CREATE TABLE accounts (
    id BLOB PRIMARY KEY NOT NULL,
    name TEXT NOT NULL
) STRICT;

-- Anmeldung mit Name und Passwort.
CREATE TABLE local_logins (
    account BLOB PRIMARY KEY NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    -- Name in Kleinbuchstaben, damit „Kim“ und „kim“ nicht zwei Konten sind.
    name_key TEXT NOT NULL UNIQUE,
    -- Argon2 im PHC-Format, enthält Salz und Einstellungen.
    password_hash TEXT NOT NULL
) STRICT;

-- Höchstens eine Zeile. Gibt es sie, ist die Einrichtung dauerhaft geschlossen.
CREATE TABLE initial_setup (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    -- Kein CASCADE: Der lokale Admin lässt sich nicht löschen.
    local_admin BLOB NOT NULL REFERENCES local_logins (account)
) STRICT;

CREATE TABLE sessions (
    -- Nur die Prüfsumme. Wer die Datenbank liest, kann sich damit nicht anmelden.
    token_hash BLOB PRIMARY KEY NOT NULL,
    account BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    -- Millisekunden seit 1970.
    expires_at INTEGER NOT NULL
) STRICT;

CREATE INDEX sessions_by_account ON sessions (account);
