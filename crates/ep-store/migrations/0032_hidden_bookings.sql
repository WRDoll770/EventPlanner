-- Nur auf Geräten: was Projekte brauchen, die diese Person nicht lesen darf. Der
-- Hauptserver schickt immer alles, und das Gerät ersetzt den ganzen Inhalt.
-- Gleiche Zeilen sind möglich, denn die Projekte dahinter nennt er nicht.
CREATE TABLE hidden_bookings (
    number INTEGER PRIMARY KEY,
    material BLOB NOT NULL,
    -- In Tagen seit dem 1.1.1970. Beide fehlen, wenn das Projekt keine Dauer hat.
    first_day INTEGER,
    last_day INTEGER,
    quantity INTEGER NOT NULL
) STRICT;
