-- Wer in einem Projekt was darf. Ein Eintrag in `project_members` ersetzt dort die
-- allgemeinen Rechte aus `permissions`. Vorhandene Projekte haben zunächst weder
-- Owner noch Einträge, es bleibt also alles, wie es war.
--
-- Steht nicht im Verlauf, damit die Rechte nur der Hauptserver ändert.
CREATE TABLE project_owners (
    project BLOB NOT NULL,
    account BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    PRIMARY KEY (project, account)
) STRICT, WITHOUT ROWID;

CREATE TABLE project_roles (
    id BLOB PRIMARY KEY,
    project BLOB NOT NULL,
    name TEXT NOT NULL,
    -- Name zum Vergleichen, Groß- und Kleinschreibung zählt nicht.
    name_key TEXT NOT NULL,
    UNIQUE (project, name_key)
) STRICT, WITHOUT ROWID;

-- Bedeutung der Zahlen siehe `encoding.rs`.
CREATE TABLE project_role_permissions (
    role BLOB NOT NULL REFERENCES project_roles (id) ON DELETE CASCADE,
    permission INTEGER NOT NULL,
    PRIMARY KEY (role, permission)
) STRICT, WITHOUT ROWID;

CREATE TABLE project_members (
    project BLOB NOT NULL,
    account BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    -- Leer, wenn nur die einzelnen Rechte zählen.
    role BLOB REFERENCES project_roles (id),
    PRIMARY KEY (project, account)
) STRICT, WITHOUT ROWID;

-- Womit eine Person von ihrer Rolle abweicht: 1 gibt das Recht, 0 nimmt es.
CREATE TABLE project_member_permissions (
    project BLOB NOT NULL,
    account BLOB NOT NULL,
    permission INTEGER NOT NULL,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    PRIMARY KEY (project, account, permission),
    FOREIGN KEY (project, account) REFERENCES project_members (project, account)
        ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

CREATE INDEX project_owners_by_account ON project_owners (account);
CREATE INDEX project_members_by_account ON project_members (account);
CREATE INDEX project_members_by_role ON project_members (role);
