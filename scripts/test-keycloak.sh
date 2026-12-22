#!/usr/bin/env bash
# Prüft die Anmeldung mit einem echten Keycloak: Zugangsrolle, Adminrolle, Entzug,
# Sperre samt Kalender, zwei Rücksprungadressen, Einrichten im laufenden Betrieb und
# den Ausfall von Keycloak.
#
# Keycloak läuft in Docker. Liegt es entpackt auf dem Rechner, geht es mit
# EP_TEST_KEYCLOAK_HOME=/pfad/zu/keycloak auch ohne. Alle Konten sind erfunden.
set -euo pipefail
cd "$(dirname "$0")/.."

image=quay.io/keycloak/keycloak:$(cat scripts/keycloak-version.txt)
container=event-planner-test-keycloak
keycloak=http://localhost:18180
server=http://localhost:18081
password=nur-fuer-diesen-test
work=$(mktemp -d)
server_pid=
keycloak_pid=

stop_keycloak() {
    if [ -n "$keycloak_pid" ]; then
        kill "$keycloak_pid" && wait "$keycloak_pid" || true
        keycloak_pid=
    else
        docker rm --force "$container" >/dev/null 2>&1 || true
    fi
}

stop_server() {
    if [ -n "$server_pid" ]; then
        kill "$server_pid" && wait "$server_pid" || true
        server_pid=
    fi
}

cleanup() {
    status=$?
    if [ "$status" -ne 0 ]; then
        cat "$work/server.log" || true
        [ -n "$keycloak_pid" ] || docker logs --tail 50 "$container" || true
    fi
    stop_server
    stop_keycloak
    rm -rf "$work"
    exit "$status"
}
trap cleanup EXIT

fail() {
    echo "Fehler: $*" >&2
    exit 1
}

wait_for() {
    for _ in $(seq 120); do
        if curl --fail --silent --max-time 5 --output /dev/null "$1"; then
            return
        fi
        sleep 1
    done
    fail "$1 antwortet nicht"
}

start_keycloak() {
    local options=(start-dev --import-realm --db=dev-mem)
    export KC_BOOTSTRAP_ADMIN_USERNAME=admin KC_BOOTSTRAP_ADMIN_PASSWORD=$password
    if [ -n "${EP_TEST_KEYCLOAK_HOME:-}" ]; then
        mkdir -p "$EP_TEST_KEYCLOAK_HOME/data/import"
        cp scripts/keycloak/team.json "$EP_TEST_KEYCLOAK_HOME/data/import/"
        "$EP_TEST_KEYCLOAK_HOME/bin/kc.sh" "${options[@]}" --http-port 18180 \
            >"$work/keycloak.log" 2>&1 &
        keycloak_pid=$!
    else
        docker run --detach --name "$container" --publish 127.0.0.1:18180:8080 \
            --env KC_BOOTSTRAP_ADMIN_USERNAME --env KC_BOOTSTRAP_ADMIN_PASSWORD \
            --volume "$PWD/scripts/keycloak:/opt/keycloak/data/import:ro" \
            "$image" "${options[@]}" >/dev/null
    fi
    wait_for "$keycloak/realms/team/.well-known/openid-configuration"
}

start_server() {
    EP_DATA_DIR="$work" EP_LISTEN=127.0.0.1:18081 EP_LOG=debug \
        EP_OIDC_ISSUER="$keycloak/realms/team" \
        EP_OIDC_CLIENT_ID=event-planner \
        EP_OIDC_CLIENT_SECRET=$password \
        EP_OIDC_REDIRECT_URLS="$server/api/oidc/callback http://127.0.0.1:18081/api/oidc/callback" \
        EP_OIDC_ACCESS_ROLE=planner \
        EP_OIDC_ADMIN_ROLE=planner-admin \
        target/debug/ep-server >>"$work/server.log" 2>&1 &
    server_pid=$!
    wait_for "$server/health"
}

# Schickt JSON an den Server und liefert nur den Status.
post() {
    curl --silent --show-error --max-time 10 --output /dev/null --write-out '%{http_code}' \
        "${@:3}" --json "$2" "$server$1"
}

# Öffnet $4 und meldet sich wie ein Browser bei Keycloak an. Danach steht der
# Rücksprung zum Server in $callback, die Cookies liegen in $1.
through_keycloak() {
    local jar=$1 name=$2 user_password=$3 url=$4 form result
    # Mit --location folgt curl der Weiterleitung zur Anmeldeseite von Keycloak.
    form=$(curl --fail --silent --show-error --max-time 20 --location \
        --cookie "$jar" --cookie-jar "$jar" "$url" |
        sed -n 's/.*<form[^>]*action="\([^"]*\)".*/\1/p' | sed 's/&amp;/\&/g' | head -n 1)
    [ -n "$form" ] || fail "Keycloak zeigt $name kein Anmeldeformular"
    result=$(curl --silent --show-error --max-time 20 --output /dev/null \
        --write-out '%{http_code} %{redirect_url}' --cookie "$jar" --cookie-jar "$jar" \
        --data-urlencode "username=$name" --data-urlencode "password=$user_password" "$form")
    case $result in
    "302 ${url%/api/*}"*"/api/oidc/callback?"*) ;;
    *) fail "Keycloak lehnt die Anmeldung von $name ab: ${result%%\?*}" ;;
    esac
    callback=${result#* }
}

# Meldet sich an. Die Cookies liegen danach in $1.
sign_in() {
    local jar=$1 name=$2 user_password=$3 address=${4:-$server} result
    rm -f "$jar"
    through_keycloak "$jar" "$name" "$user_password" "$address/api/oidc/login"
    result=$(curl --silent --show-error --max-time 20 --output /dev/null \
        --write-out '%{http_code} %{redirect_url}' --cookie "$jar" --cookie-jar "$jar" "$callback")
    [ "$result" = "303 $address/" ] || fail "Der Rücksprung von $name endet mit $result"
}

# Prüft, dass sich $1 bei Keycloak anmelden kann, der Server es aber ablehnt.
expect_refused() {
    local jar=$work/refused status
    rm -f "$jar"
    through_keycloak "$jar" "$1" "$2" "$server/api/oidc/login"
    status=$(curl --silent --show-error --max-time 20 --output "$work/answer" \
        --write-out '%{http_code}' --cookie "$jar" --cookie-jar "$jar" "$callback")
    [ "$status" = "403" ] || fail "Die Anmeldung von $1 endet mit $status"
    grep --quiet "nicht freigeschaltet" "$work/answer" || fail "Der Grund fehlt: $(cat "$work/answer")"
    [ "$(session_status "$jar")" = "401" ] || fail "$1 hat trotzdem eine Sitzung"
    echo "$1 kommt ohne Zugangsrolle nicht hinein"
}

# Schickt eine Anfrage zu den Einstellungen als lokaler Admin und prüft den Status.
settings() {
    local expected=$1 method=$2 path=$3 status
    status=$(curl --silent --show-error --max-time 20 --output "$work/answer" \
        --write-out '%{http_code}' --cookie "$work/kim" --request "$method" "${@:4}" \
        "$server/api/oidc/settings$path")
    [ "$status" = "$expected" ] || fail "$method $path: $status $(cat "$work/answer")"
    ! grep --quiet "$password" "$work/answer" || fail "Die Antwort enthält das Client-Secret"
}

# Speichert mit dem Client-Secret $1, der Adminrolle $2 und der Zugangsrolle $3.
save_settings() {
    settings 200 PUT "" --json '{"issuer":"'"$keycloak/realms/team"'","client_id":"event-planner",
        "client_secret":"'"$1"'","redirect_urls":["'"$server/api/oidc/callback"'"],
        "admin_role":"'"$2"'","access_role":"'"${3:-planner}"'"}'
}

# Macht die Probeanmeldung als robin. Erwartet den Status $1 und den Text $2.
try_settings() {
    local status
    # Ohne die Cookies von Keycloak, sonst fragt es nicht noch einmal nach dem Passwort.
    cp "$work/kim" "$work/trial"
    through_keycloak "$work/trial" robin robins-test-passwort "$server/api/oidc/settings/test-login"
    status=$(curl --silent --show-error --max-time 20 --output "$work/answer" \
        --write-out '%{http_code}' --cookie "$work/trial" "$callback")
    [ "$status" = "$1" ] || fail "Die Probeanmeldung endet mit $status"
    grep --quiet "$2" "$work/answer" || fail "„$2“ fehlt: $(cat "$work/answer")"
}

# Meldet sich wie die Desktop-App über den Browser an. Das Cookie liegt danach in $1.
sign_in_app() {
    local jar=$1 name=$2 user_password=$3 secret=geheimnis-der-app state result code
    state=$(printf 'a7%.0s' $(seq 32))
    rm -f "$jar" "$jar.browser"
    through_keycloak "$jar.browser" "$name" "$user_password" \
        "$server/api/oidc/app-login?port=50123&state=$state&challenge=$(printf %s "$secret" | sha256sum | cut -d ' ' -f 1)"
    result=$(curl --silent --show-error --max-time 20 --output /dev/null \
        --write-out '%{http_code} %{redirect_url}' --cookie "$jar.browser" --cookie-jar "$jar.browser" "$callback")
    code=${result##*code=}
    [ "$result" = "303 http://127.0.0.1:50123/?state=$state&code=$code" ] ||
        fail "Der Rücksprung zur App endet mit $result"
    [ "$(session_status "$jar.browser")" = "401" ] || fail "Der Browser hat die Sitzung der App"
    [ "$(post /api/oidc/app-session '{"code":"'"$code"'","secret":"'$secret'"}' --cookie-jar "$jar")" = "204" ] ||
        fail "Die App bekommt keine Sitzung"
    [ "$(post /api/oidc/app-session '{"code":"'"$code"'","secret":"'$secret'"}')" = "400" ] ||
        fail "Der Einmalcode geht zweimal"
}

expect_session() {
    local found
    found=$(curl --silent --show-error --max-time 10 --cookie "$1" "${4:-$server}/api/session" |
        jq --raw-output '"\(.name) \(.is_admin)"')
    [ "$found" = "$2 $3" ] || fail "Erwartet ist „$2 $3“, angemeldet ist „$found“"
    echo "$2 ist angemeldet, Admin: $3"
}

# Liefert über $api und $user den Zugang zur Verwaltung und die Kennung von $1.
find_user() {
    local token
    token=$(curl --fail --silent --show-error --max-time 20 \
        --data "grant_type=password&client_id=admin-cli&username=admin&password=$password" \
        "$keycloak/realms/master/protocol/openid-connect/token" | jq --raw-output .access_token)
    api=("--fail" "--silent" "--show-error" "--max-time" "20" "--header" "Authorization: Bearer $token")
    user=$(curl "${api[@]}" "$keycloak/admin/realms/team/users?username=$1&exact=true" |
        jq --raw-output '.[0].id')
}

# Sperrt das Konto $1 mit `false` und gibt es mit `true` wieder frei.
set_enabled() {
    find_user "$1"
    curl "${api[@]}" --request PUT --json '{"enabled":'"$2"'}' "$keycloak/admin/realms/team/users/$user"
}

# Tut so, als wäre die letzte Bestätigung von Keycloak lange her. Der Server fragt
# dann gleich nach dem Start nach.
restart_server_with_due_checks() {
    stop_server
    python3 - "$work/event-planner.db" <<'PYTHON'
import sqlite3, sys
with sqlite3.connect(sys.argv[1]) as database:
    # Nicht länger, sonst gälten die App-Passwörter schon deshalb nicht mehr.
    database.execute("UPDATE oidc_logins SET checked_at = (unixepoch() - 7200) * 1000")
PYTHON
    start_server
}

# Zählt die Konten, deren Bestätigung nach restart_server_with_due_checks fehlt.
due_accounts() {
    python3 - "$work/event-planner.db" <<'PYTHON'
import sqlite3, sys
due = "SELECT count(*) FROM oidc_logins WHERE checked_at < (unixepoch() - 3600) * 1000"
print(sqlite3.connect(sys.argv[1]).execute(due).fetchone()[0])
PYTHON
}

session_status() {
    curl --silent --max-time 10 --output /dev/null --write-out '%{http_code}' \
        --cookie "$1" "${2:-$server}/api/session"
}

# Legt mit der Sitzung in $1 ein App-Passwort an und speichert die Zugangsdaten in $2.
add_calendar() {
    curl --fail --silent --show-error --max-time 10 --cookie "$1" --json '{"label":"Handy"}' \
        "$server/api/app-passwords" |
        jq --raw-output '"user = \"\(.user):\(.password)\""' >"$2"
}

calendar_status() {
    curl --silent --max-time 10 --output /dev/null --write-out '%{http_code}' \
        --config "$1" --request PROPFIND --header 'Depth: 0' "$server/caldav/"
}

expect_calendar() {
    local status
    status=$(calendar_status "$work/sam-calendar")
    [ "$status" = "$1" ] || fail "Der Kalender von sam antwortet mit $status statt $1"
    echo "Der Kalender von sam antwortet mit $status"
}

# Wartet, bis der Befehl die erwartete Ausgabe liefert.
wait_until() {
    local expected=$1
    shift
    for _ in $(seq 20); do
        [ "$("$@")" != "$expected" ] || return 0
        sleep 0.5
    done
    fail "„$*“ liefert nicht $expected"
}

is_admin() {
    curl --silent --max-time 10 --cookie "$1" "$server/api/session" | jq --raw-output .is_admin
}

# Verbindet sich mit der Sitzung in $1 so, wie App und Website es beim Öffnen tun.
open_page() {
    local status
    # Die Verbindung bleibt offen, bis curl sie beendet.
    status=$(curl --silent --http1.1 --max-time 1 --output /dev/null --write-out '%{http_code}' \
        --cookie "$1" --header 'Connection: Upgrade' --header 'Upgrade: websocket' \
        --header 'Sec-WebSocket-Version: 13' --header 'Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==' \
        "$server/api/sync" || true)
    [ "$status" = "101" ] || fail "Der Abgleich antwortet mit $status"
}

# Entzieht $1 die Rolle $2, mit `POST` als $3 bekommt $1 sie wieder.
change_role() {
    local role
    find_user "$1"
    role=$(curl "${api[@]}" "$keycloak/admin/realms/team/roles/$2")
    curl "${api[@]}" --request "${3:-DELETE}" --json "[$role]" \
        "$keycloak/admin/realms/team/users/$user/role-mappings/realm"
}

cargo build --locked --package ep-server
echo "== Start"
start_keycloak
start_server
code=$(sed -n 's/.*Einmalcode.*: //p' "$work/server.log")
[ "$(post /api/setup '{"code":"'"$code"'","name":"Kim","password":"'$password'"}')" = "201" ] ||
    fail "Die Einrichtung scheitert"

echo "== Anmeldung"
sign_in "$work/robin" robin robins-test-passwort
expect_session "$work/robin" robin true
sign_in "$work/sam" sam sams-test-passwort
expect_session "$work/sam" sam false
sign_in "$work/sam2" sam sams-test-passwort http://127.0.0.1:18081
expect_session "$work/sam2" sam false http://127.0.0.1:18081
echo "Beide Rücksprungadressen gehen"
sign_in_app "$work/app" sam sams-test-passwort
expect_session "$work/app" sam false
echo "Die Desktop-App kann sich anmelden"
expect_refused alex alex-test-passwort
# Der Code im letzten Rücksprung ist verbraucht.
status=$(curl --silent --max-time 20 --output /dev/null --write-out '%{http_code}' "$callback")
[ "$status" = "400" ] || fail "Ein fremder Rücksprung endet mit $status"

echo "== Rolle entzogen, ohne neue Anmeldung"
change_role robin planner-admin
expect_session "$work/robin" robin true
restart_server_with_due_checks
wait_until false is_admin "$work/robin"
expect_session "$work/robin" robin false

echo "== Adminrolle beim Öffnen"
change_role robin planner-admin POST
expect_session "$work/robin" robin false
open_page "$work/robin"
wait_until true is_admin "$work/robin"
change_role robin planner-admin
# So lange löst ein zweites Öffnen keine Nachfrage aus.
sleep 10
open_page "$work/robin"
wait_until false is_admin "$work/robin"
echo "Die Rolle kommt und geht beim Öffnen, ohne neue Anmeldung"

echo "== Zugangsrolle entzogen, ohne neue Anmeldung"
add_calendar "$work/sam" "$work/sam-calendar"
expect_calendar 207
change_role sam planner
expect_session "$work/sam" sam false
restart_server_with_due_checks
wait_until 401 session_status "$work/sam"
wait_until 401 session_status "$work/app"
wait_until 401 session_status "$work/sam2" http://127.0.0.1:18081
expect_calendar 401
expect_refused sam sams-test-passwort
change_role sam planner POST
sign_in "$work/sam" sam sams-test-passwort
sign_in "$work/sam2" sam sams-test-passwort http://127.0.0.1:18081
sign_in_app "$work/app" sam sams-test-passwort
echo "Mit der Rolle kommt sam wieder hinein"

echo "== Konto gesperrt"
expect_calendar 207
set_enabled sam false
expect_session "$work/sam" sam false
restart_server_with_due_checks
wait_until 401 session_status "$work/sam"
wait_until 401 session_status "$work/app"
wait_until 401 session_status "$work/sam2" http://127.0.0.1:18081
echo "sam ist auf allen Geräten abgemeldet"
expect_calendar 401
expect_session "$work/robin" robin false

echo "== Kalender nach der Freigabe, ohne offene Sitzung"
set_enabled sam true
expect_calendar 401
sign_in "$work/sam" sam sams-test-passwort
expect_calendar 207
curl --fail --silent --show-error --max-time 10 --cookie "$work/sam" --request DELETE "$server/api/session"
[ "$(session_status "$work/sam")" = "401" ] || fail "sam ist noch angemeldet"
restart_server_with_due_checks
wait_until 0 due_accounts
expect_calendar 207
set_enabled sam false
restart_server_with_due_checks
wait_until 401 calendar_status "$work/sam-calendar"
echo "Nach der nächsten Sperre zeigt der Kalender nichts mehr"

echo "== Neue Anmeldung nach dem Entzug"
sign_in "$work/robin2" robin robins-test-passwort
expect_session "$work/robin2" robin false
expect_session "$work/robin" robin false

echo "== Einrichten im laufenden Betrieb"
[ "$(post /api/session '{"name":"Kim","password":"'$password'"}' --cookie-jar "$work/kim")" = "204" ] ||
    fail "Die lokale Anmeldung scheitert"
save_settings falsches-secret offline_access
settings 204 POST /test
try_settings 401 Client-Secret
settings 409 POST /activate
save_settings "$password" planner-admin vertippt
try_settings 403 "weder die Zugangsrolle „vertippt“"
settings 409 POST /activate
save_settings "$password" offline_access
try_settings 200 "Erkannter Name: robin"
grep --quiet "Die Adminrolle ist vorhanden" "$work/answer" || fail "Die Adminrolle fehlt"
expect_session "$work/robin" robin false
settings 200 POST /activate
[ "$(session_status "$work/robin")" = "401" ] || fail "robin ist trotz neuer Adminrolle noch angemeldet"
sign_in "$work/robin" robin robins-test-passwort
expect_session "$work/robin" robin true
settings 200 POST /turn-off
[ "$(session_status "$work/robin")" = "401" ] || fail "robin ist nach dem Abschalten noch angemeldet"
# Jetzt gilt nur noch die Datenbank, auch nach einem Neustart.
stop_server
start_server
save_settings "" planner-admin
try_settings 200 "Die Adminrolle hat dieses Konto nicht"
settings 200 POST /activate
sign_in "$work/robin" robin robins-test-passwort
expect_session "$work/robin" robin false

echo "== Keycloak ausgefallen"
stop_keycloak
unavailable='Der Anmeldedienst antwortet nicht richtig'
! grep --quiet "$unavailable" "$work/server.log" || fail "Keycloak war schon vorher nicht erreichbar"
restart_server_with_due_checks
wait_until 0 sh -c "grep --quiet '$unavailable' '$work/server.log'; echo \$?"
expect_session "$work/robin" robin false
echo "Wer angemeldet ist, bleibt es"
[ "$(post /api/session '{"name":"Kim","password":"'$password'"}')" = "204" ] ||
    fail "Die lokale Anmeldung geht ohne Keycloak nicht"
echo "Die lokale Anmeldung geht"
status=$(curl --silent --max-time 20 --output /dev/null --write-out '%{http_code}' "$server/api/oidc/login")
[ "$status" = "503" ] || fail "Ohne Keycloak antwortet die Anmeldung mit $status"

echo "== Protokoll"
stop_server
grep --quiet "INSERT INTO oidc_logins" "$work/server.log" || fail "Das Protokoll ist unvollständig"
session=$(awk '$6 == "__Host-ep_session" { print $7 }' "$work/robin")
[ ${#session} = 64 ] || fail "Das Cookie der Sitzung fehlt"
# „eyJ“ steht am Anfang jedes Tokens von Keycloak.
for secret in "$password" falsches-secret "$session" eyJ "${callback##*code=}"; do
    ! grep --quiet --fixed-strings -- "$secret" "$work/server.log" ||
        fail "Im Protokoll steht ein Geheimnis"
done
echo "Keine Geheimnisse im Protokoll"
