-- Die Adresse, unter der Geräte im selben Netz diesen Server erreichen. Leer,
-- solange kein Admin eine eingetragen hat.
CREATE TABLE local_address (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    address TEXT NOT NULL
) STRICT;
