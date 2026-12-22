-- Antworten auf Konflikte.
CREATE TABLE decisions (
    number INTEGER PRIMARY KEY,
    timestamp BLOB NOT NULL,
    author BLOB NOT NULL,
    project BLOB NOT NULL,
    object BLOB NOT NULL,
    conflict BLOB NOT NULL,
    -- NULL: Es geht darum, ob das Objekt gelöscht ist.
    field TEXT,
    contenders BLOB NOT NULL,
    keep BLOB NOT NULL,
    signature BLOB,
    -- Wie bei `changes`.
    confirmed INTEGER NOT NULL CHECK (confirmed IN (0, 1))
) STRICT;

-- Endgültige Bestätigungen des Hauptservers, auf ihm selbst und auf jedem Gerät.
CREATE TABLE confirmations (
    -- Reihenfolge am Hauptserver, ohne Lücke ab 1.
    number INTEGER PRIMARY KEY,
    -- Serverliste, die dabei galt.
    promotions INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    change INTEGER UNIQUE REFERENCES changes (number),
    decision INTEGER UNIQUE REFERENCES decisions (number),
    -- Zeitstempel des Geräts. Der endgültige steht beim Eintrag.
    written_at BLOB NOT NULL,
    may_resolve INTEGER NOT NULL CHECK (may_resolve IN (0, 1)),
    -- Unterschrift des Hauptservers.
    signature BLOB NOT NULL,
    CHECK ((change IS NULL) <> (decision IS NULL))
) STRICT;

-- Was der Hauptserver abgelehnt hat. Es bleibt sichtbar, zählt aber nicht mehr.
-- Bedeutung der Zahlen siehe `encoding.rs`.
CREATE TABLE refused_changes (
    change INTEGER PRIMARY KEY REFERENCES changes (number) ON DELETE CASCADE,
    reason INTEGER NOT NULL
) STRICT;
CREATE TABLE refused_decisions (
    decision INTEGER PRIMARY KEY REFERENCES decisions (number) ON DELETE CASCADE,
    reason INTEGER NOT NULL
) STRICT;

-- Geheimer Schlüssel dieses Geräts oder Servers.
CREATE TABLE own_key (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    secret BLOB NOT NULL
) STRICT;

-- Nur auf Geräten: der Hauptserver, dem dieses Gerät vertraut.
CREATE TABLE main_server (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    public_key BLOB NOT NULL,
    -- Neueste Serverliste, die das Gerät kennt.
    promotions INTEGER NOT NULL,
    revision INTEGER NOT NULL
) STRICT;

-- Nur auf dem Server: Geräte, die sich schon einmal ausgewiesen haben.
CREATE TABLE devices (
    id BLOB PRIMARY KEY NOT NULL,
    public_key BLOB NOT NULL
) STRICT;

CREATE TABLE permissions (
    account BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    permission INTEGER NOT NULL,
    PRIMARY KEY (account, permission)
) STRICT;

CREATE INDEX changes_by_object ON changes (project, object);
CREATE INDEX changes_by_timestamp ON changes (timestamp);
CREATE INDEX decisions_by_object ON decisions (project, object);
CREATE INDEX decisions_by_timestamp ON decisions (timestamp);
CREATE INDEX decision_outbox ON decisions (number) WHERE confirmed = 0;
