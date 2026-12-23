-- Lesen und Schreiben sind jetzt in jedem Bereich getrennte Rechte. Alle Konten
-- dürfen danach genau das, was sie vorher durften. Bedeutung der Zahlen siehe
-- `encoding.rs`.

-- Bisher las jedes Konto Projekte (8), Material (10), Wiki (11), die Chats der
-- Projekte (12) und seine Direktnachrichten (13). Freigegebene Dateien durfte es
-- sehen (15) und herunterladen (16).
INSERT INTO permissions (account, permission)
SELECT accounts.id, new.permission
FROM accounts, (
    SELECT 8 AS permission
    UNION ALL SELECT 10
    UNION ALL SELECT 11
    UNION ALL SELECT 12
    UNION ALL SELECT 13
    UNION ALL SELECT 15
    UNION ALL SELECT 16
) AS new
WHERE accounts.deleted = 0;

-- Wer Projekte bearbeiten durfte (1), durfte auch Dateien schreiben (9).
INSERT INTO permissions (account, permission)
SELECT account, 9 FROM permissions WHERE permission = 1;

-- „Chatten“ (7) galt auch für Direktnachrichten (14).
INSERT INTO permissions (account, permission)
SELECT account, 14 FROM permissions WHERE permission = 7;
