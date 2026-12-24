-- Nur auf Server 1: Was der festgelegte PC zuletzt über seine Dateien gemeldet hat.
CREATE TABLE lan_files_report (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    device BLOB NOT NULL,
    files INTEGER NOT NULL,
    size INTEGER NOT NULL,
    missing_files INTEGER NOT NULL,
    missing_size INTEGER NOT NULL,
    is_disk_full INTEGER NOT NULL CHECK (is_disk_full IN (0, 1)),
    reported_at INTEGER NOT NULL
) STRICT;
