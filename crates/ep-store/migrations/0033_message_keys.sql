-- Nur auf dem Server: womit andere etwas für dieses Gerät verschließen. Mit der Sitzung
-- verschwindet auch der Schlüssel.
CREATE TABLE message_keys (
    device BLOB PRIMARY KEY NOT NULL,
    public_key BLOB NOT NULL,
    account BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    token_hash BLOB NOT NULL REFERENCES sessions (token_hash) ON DELETE CASCADE,
    sealing_key BLOB NOT NULL
) STRICT;

CREATE INDEX message_keys_by_session ON message_keys (token_hash);

-- Nur auf Geräten: der geheime Schlüssel, mit dem es Umschläge öffnet.
CREATE TABLE message_key (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    secret BLOB NOT NULL
) STRICT;

-- Nur auf Geräten: die Schlüssel der anderen, unterschrieben vom Hauptserver.
CREATE TABLE message_key_list (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    content TEXT NOT NULL,
    signature BLOB NOT NULL
) STRICT;

-- Nur auf dem PC für den temporären Server: verschlossene Direktnachrichten. Lesen kann
-- er sie nicht.
CREATE TABLE envelopes (
    number INTEGER PRIMARY KEY AUTOINCREMENT,
    change BLOB NOT NULL,
    from_device BLOB NOT NULL,
    from_account BLOB NOT NULL,
    to_account BLOB NOT NULL,
    -- Nur dieses Gerät kann ihn öffnen.
    device BLOB NOT NULL,
    -- Fehlt, sobald das Gerät ihn hat. Der Rest bleibt, damit er nicht noch einmal kommt.
    content BLOB,
    -- Millisekunden seit 1970.
    received_at INTEGER NOT NULL,
    UNIQUE (change, from_device, device)
) STRICT;

CREATE INDEX envelopes_by_device ON envelopes (device, number) WHERE content IS NOT NULL;
CREATE INDEX envelopes_by_sender ON envelopes (from_device) WHERE content IS NOT NULL;
