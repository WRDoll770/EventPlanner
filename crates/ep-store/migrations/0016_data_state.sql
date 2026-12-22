-- Kennung für den Stand der Bestätigungen. Der Hauptserver bekommt eine neue,
-- sobald jemand ein Backup einspielt. Geräte und Server 2 merken sich die des
-- Servers, mit dem sie abgleichen, und erkennen daran den Wechsel.
CREATE TABLE data_state (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    id BLOB NOT NULL
) STRICT;

-- Nur auf Geräten und Server 2: Bestätigungen aus der Zeit vor so einem Wechsel.
-- Sie belegen dem Hauptserver, dass er den Eintrag schon einmal angenommen hat.
-- Eine Zeile verschwindet, sobald er ihn erneut bestätigt oder ablehnt. Bis dahin
-- bleibt der Eintrag auf `confirmed = 1`.
CREATE TABLE former_confirmations (
    -- Reihenfolge, in der sie zurückgehen.
    position INTEGER PRIMARY KEY,
    number INTEGER NOT NULL,
    promotions INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    change INTEGER UNIQUE REFERENCES changes (number) ON DELETE CASCADE,
    decision INTEGER UNIQUE REFERENCES decisions (number) ON DELETE CASCADE,
    written_at BLOB NOT NULL,
    may_resolve INTEGER NOT NULL CHECK (may_resolve IN (0, 1)),
    signature BLOB NOT NULL,
    CHECK ((change IS NULL) <> (decision IS NULL))
) STRICT;

-- Was der Hauptserver zu einem Eintrag festgelegt hat, jetzt oder früher.
CREATE VIEW all_confirmations AS
    SELECT change, decision, written_at, may_resolve FROM confirmations
    UNION ALL
    SELECT change, decision, written_at, may_resolve FROM former_confirmations;
