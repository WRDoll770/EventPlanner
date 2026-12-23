-- Die allgemeinen Rechte gelten jetzt auch in jedem Projekt. Der Eintrag einer Person
-- gibt dort nur noch etwas dazu oder verbietet etwas. Bisher ersetzte er die
-- allgemeinen Rechte. Nach dem Umstellen darf jede Person genau dasselbe wie davor.

-- Was jemand allgemein darf, in dem Projekt bisher aber nicht, ist dort jetzt verboten.
-- Die Zahlen sind die Rechte, die es je Projekt gibt, siehe `encoding.rs`. Ein Verbot,
-- das schon dasteht, bleibt.
INSERT OR IGNORE INTO project_member_permissions (project, account, permission, enabled)
SELECT member.project, member.account, general.permission, 0
FROM project_members AS member
JOIN permissions AS general ON general.account = member.account
WHERE general.permission IN (1, 2, 4, 7, 8, 9, 12, 15, 16)
    AND NOT EXISTS (
        SELECT 1 FROM project_role_permissions AS given
        WHERE given.role = member.role AND given.permission = general.permission);

-- Ohne Rolle standen auch die allgemeinen Rechte einzeln im Eintrag. Sie gelten jetzt
-- von selbst, und nimmt sie ein Admin weg, sollen sie auch hier wegfallen.
DELETE FROM project_member_permissions
WHERE enabled = 1
    AND EXISTS (
        SELECT 1 FROM project_members AS member
        WHERE member.project = project_member_permissions.project
            AND member.account = project_member_permissions.account
            AND member.role IS NULL)
    AND EXISTS (
        SELECT 1 FROM permissions AS general
        WHERE general.account = project_member_permissions.account
            AND general.permission = project_member_permissions.permission);

-- Bleibt nichts übrig, braucht es den Eintrag nicht mehr.
DELETE FROM project_members
WHERE role IS NULL
    AND NOT EXISTS (
        SELECT 1 FROM project_member_permissions AS own
        WHERE own.project = project_members.project
            AND own.account = project_members.account);

-- Zeilen von vor dem Umstellen nennen Einträge, die die allgemeinen Rechte ersetzten.
ALTER TABLE project_access_log
    ADD COLUMN replaced_general INTEGER NOT NULL DEFAULT 0 CHECK (replaced_general IN (0, 1));
UPDATE project_access_log SET replaced_general = 1 WHERE account IS NOT NULL;
