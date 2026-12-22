#!/usr/bin/env bash
# Startet den Server mit compose.yaml und prüft, dass er antwortet, nicht als root
# läuft und seine Daten jeden Neustart überstehen.
#
# Nutzt ein eigenes Compose-Projekt und löscht am Ende nur dessen Daten.
set -euo pipefail
cd "$(dirname "$0")/.."

project=event-planner-test
export EP_PUBLISH=127.0.0.1:${EP_TEST_PORT:-18080}
# Das Bild des Servers hat keine Werkzeuge. Dieses liest und schreibt die Datenbank.
python=gcr.io/distroless/python3-debian13:nonroot

compose() { docker compose --project-name "$project" "$@"; }

cleanup() {
    status=$?
    if [ "$status" -ne 0 ]; then
        compose logs || true
    fi
    compose down --volumes
    exit "$status"
}
trap cleanup EXIT

fail() {
    echo "Fehler: $*" >&2
    exit 1
}

start() {
    compose up --detach --wait --wait-timeout 90
    curl --fail --silent --show-error --max-time 5 "http://$EP_PUBLISH/health"
}

database() {
    docker run --rm --volume "${project}_data:/data" "$python" -c "
import sqlite3
db = sqlite3.connect('file:/data/event-planner.db?mode=rw', uri=True)
$1
db.commit()
db.close()"
}

expect_data() {
    found=$(database "print(*(row[0] for row in db.execute('SELECT value FROM changes')))")
    [ "$found" = "bleibt" ] || fail "$1: gespeichert ist „$found“"
    echo "$1: Daten noch da"
}

# Schickt JSON und liefert nur den Status der Antwort.
post() {
    curl --silent --show-error --max-time 10 --output /dev/null --write-out '%{http_code}' \
        --json "$2" "http://$EP_PUBLISH$1"
}

expect_login() {
    status=$(post /api/session '{"name":"Kim","password":"nur-fuer-diesen-test"}')
    [ "$status" = "204" ] || fail "$1: Die Anmeldung endet mit $status"
    echo "$1: Anmeldung geht"
}

echo "== Erster Start"
start
container=$(compose ps --quiet server)
# Fragt den laufenden Prozess, nicht nur die Einstellung des Bildes.
user=$(docker top "$container" -eo uid,pid | awk 'NR > 1 { print $1 }')
[ "$user" = "65532" ] || fail "Der Prozess läuft als Nutzer „$user“"
echo "Der Prozess läuft als Nutzer $user"

# Die Tabelle hat der Server angelegt. Eine Schnittstelle zum Speichern gibt es
# noch nicht, deshalb kommt die Zeile direkt hinein.
database "db.execute('''INSERT INTO changes
    (id, timestamp, author, project, object, action, field, value, seen, confirmed)
    VALUES (x'01', x'01', x'01', x'01', x'01', 0, 'title', 'bleibt', x'', 1)''')"

echo "== Website"
curl --fail --silent --show-error --max-time 10 "http://$EP_PUBLISH/" | grep --quiet "Event Planner" ||
    fail "Der Server liefert die Website nicht aus"
echo "Der Server liefert die Website aus"

echo "== Einrichtung"
code=$(compose logs --no-log-prefix server | sed -n 's/.*Einmalcode.*: //p' | tail -n 1)
setup='{"code":"'$code'","name":"Kim","password":"nur-fuer-diesen-test"}'
[ "$(post /api/setup '{"code":"falsch","name":"Kim","password":"nur-fuer-diesen-test"}')" = "403" ] ||
    fail "Ein falscher Einmalcode wird nicht abgelehnt"
[ "$(post /api/setup "$setup")" = "201" ] || fail "Die Einrichtung scheitert"
[ "$(post /api/setup "$setup")" = "409" ] || fail "Eine zweite Einrichtung ist möglich"
expect_login "Nach der Einrichtung"

echo "== Passwort des Admins neu setzen"
echo "nur-fuer-diesen-test-2" | compose exec -T server ep-server reset-admin-password
[ "$(post /api/session '{"name":"Kim","password":"nur-fuer-diesen-test"}')" = "401" ] ||
    fail "Das alte Passwort gilt noch"
echo "nur-fuer-diesen-test" | compose exec -T server ep-server reset-admin-password
expect_login "Nach dem Zurücksetzen"

echo "== Absturz"
compose kill
start
expect_data "Nach einem Absturz"

echo "== Sauberes Beenden"
compose stop
code=$(docker inspect --format '{{.State.ExitCode}}' "$container")
[ "$code" = "0" ] || fail "Der Server endet mit Code $code"
start
expect_data "Nach dem Beenden"

echo "== Neuer Container"
compose down
start
[ "$(compose ps --quiet server)" != "$container" ] || fail "Der Container ist nicht neu"
expect_data "In einem neuen Container"
expect_login "In einem neuen Container"
