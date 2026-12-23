-- Hat ein Admin das Passwort vergeben und soll die Person es ersetzen?
ALTER TABLE local_logins
    ADD COLUMN temporary INTEGER NOT NULL DEFAULT 0 CHECK (temporary IN (0, 1));
