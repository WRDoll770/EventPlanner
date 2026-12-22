-- Eigene Zugänge für Kalender-Apps. Sie gelten nur für den Kalender.
CREATE TABLE app_passwords (
    -- Zufällig und nur für diesen Zugang, in Kleinbuchstaben.
    user_name TEXT PRIMARY KEY NOT NULL,
    account BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    -- Woran die Person den Zugang erkennt, zum Beispiel „iPhone“.
    label TEXT NOT NULL,
    -- Nur die Prüfsumme. Wer die Datenbank liest, kann sich damit nicht anmelden.
    password_hash BLOB NOT NULL,
    -- Millisekunden seit 1970.
    created_at INTEGER NOT NULL
) STRICT;

CREATE INDEX app_passwords_by_account ON app_passwords (account);

-- Damit der Kalender nicht bei jedem Abruf alle Änderungen durchsuchen muss.
CREATE INDEX project_details ON changes (project) WHERE project = object;
