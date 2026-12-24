-- Nur in der Desktop-App: wer welchen neuen Inhalt selbst zum temporären Server gebracht hat.
-- Wer nur die Prüfsumme kennt, steht hier nicht.
CREATE TABLE brought_contents (
    account BLOB NOT NULL,
    hash BLOB NOT NULL,
    size INTEGER NOT NULL,
    PRIMARY KEY (hash, size, account)
) STRICT;
