-- Alte Änderungen kannten noch keine Entscheidungen.
ALTER TABLE changes ADD COLUMN seen_decisions BLOB NOT NULL DEFAULT x'';
