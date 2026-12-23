-- Welche Chats eine Person stummgeschaltet hat, als Text aus ep-core.
CREATE TABLE chat_mutes (
    account BLOB PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
    state TEXT NOT NULL
) STRICT, WITHOUT ROWID;

-- Was sie schon gelesen hat. Eine eigene Tabelle, weil es sich viel öfter ändert
-- und Server 2 es nicht braucht.
CREATE TABLE chat_reads (
    account BLOB PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
    state TEXT NOT NULL
) STRICT, WITHOUT ROWID;
