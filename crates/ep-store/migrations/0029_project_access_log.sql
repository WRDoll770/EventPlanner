-- Wer wann den Zugriff auf ein Projekt geändert hat, mit dem Stand davor und danach.
-- Zeilen kommen nur dazu. Mit `account` geht es um eine Person, ohne um eine Rolle.
CREATE TABLE project_access_log (
    number INTEGER PRIMARY KEY,
    project BLOB NOT NULL,
    -- Millisekunden seit 1970.
    changed_at INTEGER NOT NULL,
    -- Kein CASCADE: Das Protokoll verhindert, dass ein Konto daraus verschwindet.
    author BLOB NOT NULL REFERENCES accounts (id),
    account BLOB REFERENCES accounts (id),
    -- War die Person Owner?
    before_owner INTEGER NOT NULL CHECK (before_owner IN (0, 1)),
    -- Name der Rolle, um die es geht oder die die Person hatte. Rollen werden
    -- umbenannt und gelöscht, darum steht hier keine Kennung.
    before_role TEXT,
    -- Rechte der Rolle, bei einer Person die zusätzlichen. Leer, wenn es die Rolle
    -- oder den Eintrag nicht gab. Bedeutung der Zahlen siehe `encoding.rs`.
    before_granted INTEGER,
    -- Rechte, die der Person trotz ihrer Rolle fehlten.
    before_revoked INTEGER,
    after_owner INTEGER NOT NULL CHECK (after_owner IN (0, 1)),
    after_role TEXT,
    after_granted INTEGER,
    after_revoked INTEGER
) STRICT;

CREATE INDEX project_access_log_by_project ON project_access_log (project, number);
