CREATE TABLE changes (
    -- Reihenfolge, in der die Änderungen hier gespeichert wurden.
    number INTEGER PRIMARY KEY,
    -- Absichtlich nicht eindeutig: Wird eine Kennung fälschlich doppelt
    -- vergeben, bleiben beide Änderungen erhalten.
    id BLOB NOT NULL,
    timestamp BLOB NOT NULL,
    author BLOB NOT NULL,
    project BLOB NOT NULL,
    object BLOB NOT NULL,
    -- Bedeutung der Zahlen siehe `encoding.rs`.
    action INTEGER NOT NULL,
    field TEXT,
    value ANY,
    seen BLOB NOT NULL,
    seen_decisions BLOB NOT NULL,
    signature BLOB,
    -- 0: liegt im Postausgang, 1: vom Hauptserver bestätigt.
    confirmed INTEGER NOT NULL CHECK (confirmed IN (0, 1))
) STRICT;

CREATE INDEX changes_by_id ON changes (id);
CREATE INDEX outbox ON changes (number) WHERE confirmed = 0;
