-- Nur in der Desktop-App: Eine Zeile steht hier, solange unter den unbestätigten Änderungen
-- welche sein können, die dieses Gerät als temporärer Server nur für andere angenommen hat.
CREATE TABLE collected_changes (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1)
) STRICT;
