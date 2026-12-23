-- Benachrichtigungen bei geschlossener Website, über den Push-Dienst des Browsers.
-- Ohne Zeile gilt der Anfang: erlaubt, noch kein Schlüssel. Ein leerer Server muss
-- leer bleiben, bis er seine Daten von Server 1 bekommt.
CREATE TABLE push_settings (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    -- Ein Admin kann es für alle abschalten.
    allowed INTEGER NOT NULL DEFAULT 1 CHECK (allowed IN (0, 1)),
    -- Damit weist sich der Server beim Push-Dienst aus. Geheim. Fehlt, bis ihn
    -- jemand braucht.
    secret BLOB
) STRICT;

-- Welche Browser benachrichtigt werden wollen. Mit der Anmeldung endet auch das.
CREATE TABLE push_subscriptions (
    token_hash BLOB PRIMARY KEY NOT NULL
        REFERENCES sessions (token_hash) ON DELETE CASCADE,
    -- Die Adresse beim Push-Dienst. Wer sie und den Schlüssel kennt, kann den
    -- Browser wecken.
    endpoint TEXT NOT NULL UNIQUE
) STRICT;
