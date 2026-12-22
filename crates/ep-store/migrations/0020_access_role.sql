-- Nur wer diese Rolle oder die Adminrolle hat, darf sich über den OIDC-Anbieter
-- anmelden. Fehlt sie, kommen nur Admins hinein.
ALTER TABLE oidc_settings ADD COLUMN access_role TEXT;
-- Die eingestellte Zugangsrolle, falls das letzte Token sie enthielt. Bei älteren
-- Anmeldungen ist das unbekannt. Diese Personen melden sich einmal neu an.
ALTER TABLE oidc_logins ADD COLUMN access_role TEXT;
