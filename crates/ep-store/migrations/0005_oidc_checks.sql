-- Damit fragt der Server beim OIDC-Anbieter nach, ob Konto und Rolle noch gelten.
-- Fehlt, wenn der Anbieter keines ausgestellt hat, und immer bei lokalen Konten.
ALTER TABLE sessions ADD COLUMN refresh_token TEXT;

-- Wann der Anbieter die Angaben zuletzt bestätigt hat, in Millisekunden seit 1970.
ALTER TABLE oidc_logins ADD COLUMN checked_at INTEGER NOT NULL DEFAULT 0;
