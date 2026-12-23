#!/usr/bin/env bash
# Startet den Server mit compose.yaml und prüft, dass er antwortet, nicht als root
# läuft, seine Daten jeden Neustart überstehen und ein Backup sie zurückbringt.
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
    docker rm --force "$project-full" >/dev/null 2>&1 || true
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
# noch nicht, deshalb kommt die Zeile direkt hinein. Sie muss gültig sein, sonst
# lehnt der Test des Backups sie ab.
database "db.execute('''INSERT INTO changes
    (id, timestamp, author, project, object, action, field, value, seen, confirmed)
    VALUES (zeroblob(16), zeroblob(28), zeroblob(16), zeroblob(16), zeroblob(16),
            4, 'title', 'bleibt', x'', 1)''')"

echo "== Website"
curl --fail --silent --show-error --max-time 10 "http://$EP_PUBLISH/" | grep --quiet "Event Planner" ||
    fail "Der Server liefert die Website nicht aus"
echo "Der Server liefert die Website aus"

echo "== Version"
# Diesen Commit hat der Bau bekommen. Ohne Angabe gilt er als unbekannt.
commit=${EP_COMMIT:-unbekannt}
[ "$commit" = "unbekannt" ] || commit=${commit:0:7}
log=$(compose logs --no-log-prefix server)
grep --quiet "commit=\"$commit\"" <<<"$log" ||
    fail "Im Protokoll fehlt der Commit $commit"
# Die Website nennt ihn in ihrem WebAssembly.
if [ "$commit" != "unbekannt" ]; then
    wasm=$(curl --fail --silent --show-error --max-time 10 "http://$EP_PUBLISH/" |
        grep --only-matching '[A-Za-z0-9_-]*_bg\.wasm' | head -n 1)
    curl --fail --silent --show-error --max-time 30 "http://$EP_PUBLISH/$wasm" |
        grep --text --count "$EP_COMMIT" >/dev/null || fail "Die Website kennt den Commit nicht"
fi
echo "Server und Website nennen den Commit $commit"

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

wait_for_log() {
    for _ in $(seq 60); do
        if "${@:2}" 2>&1 | grep --quiet "$1"; then
            return
        fi
        sleep 0.5
    done
    fail "Im Protokoll fehlt: $1"
}

echo "== Backup vor einem Update"
EP_BACKUP_KEY=$(compose run --rm --no-deps server backup-key)
export EP_BACKUP_KEY
# Als hätte zuletzt eine andere Version diese Daten benutzt.
docker run --rm --volume "${project}_data:/data" "$python" -c "
open('/data/server-version', 'w').write('alt')"
start
wait_for_log "ist fertig und geprüft" compose logs server
backup=$(compose run --rm --no-deps server restore | tail -n 1 | tr -d '\r')
echo "Fertig: $backup"

echo "== Wiederherstellung auf einem leeren Server"
if compose run --rm --no-deps server restore "$backup"; then
    fail "Die Wiederherstellung hat einen laufenden Server ersetzt"
fi
compose down
docker volume rm "${project}_data"
compose run --rm --no-deps server restore "$backup"
start
expect_data "Nach der Wiederherstellung"
expect_login "Nach der Wiederherstellung"

echo "== Voller Speicher für Backups"
docker run --detach --name "$project-full" --tmpfs /backups:size=8k,uid=65532 \
    --env EP_BACKUP_DIR=/backups --env EP_BACKUP_KEY event-planner-server
wait_for_log "Der Speicherplatz reicht nicht" docker logs "$project-full"
echo "Gemeldet"
