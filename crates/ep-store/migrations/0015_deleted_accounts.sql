-- Gelöschte Konten behalten nur Kennung und Namen, denn beides steht im Verlauf
-- und im Protokoll der Rechteänderungen.
ALTER TABLE accounts ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0 CHECK (deleted IN (0, 1));
