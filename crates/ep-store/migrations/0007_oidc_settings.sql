-- Einstellungen für die Anmeldung über einen OIDC-Anbieter. Ohne Zeile hat noch
-- niemand etwas gespeichert. Dann gelten die Umgebungsvariablen.
CREATE TABLE oidc_settings (
    -- „active“ gilt gerade, „draft“ wartet auf Test und Aktivierung.
    state TEXT PRIMARY KEY NOT NULL CHECK (state IN ('active', 'draft')),
    issuer TEXT NOT NULL,
    client_id TEXT NOT NULL,
    -- Verschlüsselt. Der Schlüssel liegt nicht in der Datenbank.
    client_secret BLOB,
    -- Durch Leerzeichen getrennt.
    redirect_urls TEXT NOT NULL,
    admin_role TEXT,
    roles_claim TEXT NOT NULL,
    -- Ergebnis der Probeanmeldung, nur beim Entwurf.
    trial_name TEXT,
    trial_has_admin_role INTEGER CHECK (trial_has_admin_role IN (0, 1)),
    CHECK ((trial_name IS NULL) = (trial_has_admin_role IS NULL)),
    CHECK (state = 'draft' OR trial_name IS NULL)
) STRICT;
