-- Anmeldung über einen OIDC-Anbieter wie Keycloak. Ein Konto hat entweder diese
-- oder eine lokale Anmeldung, nie beide.
CREATE TABLE oidc_logins (
    account BLOB PRIMARY KEY NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    -- Beides zusammen kennzeichnet die Person. Name und E-Mail sind beim
    -- Anbieter änderbar und taugen dafür nicht.
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL,
    -- Die eingestellte Adminrolle, falls das Token der letzten Anmeldung sie enthielt.
    admin_role TEXT,
    UNIQUE (issuer, subject)
) STRICT;
