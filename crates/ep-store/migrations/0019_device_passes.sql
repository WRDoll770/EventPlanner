-- Nur auf dem Server: Desktop-Apps, die sich einen Ausweis geholt haben. Aus ihnen
-- wählt ein Admin den PC für den temporären Server.
CREATE TABLE app_devices (
    id BLOB PRIMARY KEY NOT NULL,
    public_key BLOB NOT NULL,
    account BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    -- Millisekunden seit 1970, auf etwa eine Stunde genau.
    last_seen INTEGER NOT NULL
) STRICT;

-- Nur auf dem Server: der festgelegte PC. Er steht hier vollständig und verweist
-- nicht auf `app_devices`, weil Server 2 jene Tabelle nicht bekommt.
CREATE TABLE temp_server (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    device BLOB NOT NULL,
    public_key BLOB NOT NULL,
    account BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE
) STRICT;
CREATE TABLE temp_server_projects (
    project BLOB PRIMARY KEY NOT NULL
) STRICT;

-- Nur auf Geräten: der eigene Ausweis, unterschrieben vom Hauptserver.
CREATE TABLE device_pass (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    content TEXT NOT NULL,
    signature BLOB NOT NULL
) STRICT;
