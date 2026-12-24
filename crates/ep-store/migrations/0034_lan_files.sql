-- Nur auf dem Server: Daraus entstehen Kennung und Schlüssel jedes Dateiinhalts für den
-- temporären Server.
CREATE TABLE lan_files_secret (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    secret BLOB NOT NULL
) STRICT;
