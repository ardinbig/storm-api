#!/usr/bin/env bash
# Local, disposable rehearsal only. Never point this script at staging or production.
set -euo pipefail

verify_image() {
    local revision=$1 image=$2 metadata
    [[ $revision =~ ^[a-f0-9]{40}$ && $image =~ ^sha256:[a-f0-9]{64}$ ]] || return 1
    metadata=$(docker image inspect --format '{{.Id}} {{index .Config.Labels "org.opencontainers.image.revision"}} {{.Config.User}}' "$image") || return 1
    [[ $metadata == "$image $revision appuser" ]]
}

loopback_port() {
    [[ $1 =~ ^127\.0\.0\.1:([1-9][0-9]{0,4})$ ]] && (( BASH_REMATCH[1] <= 65535 ))
}

finish_status() {
    if [[ $1 != 0 ]]; then return "$1"; fi
    [[ $2 == true ]]
}

check_contract() {
    local expected actual
    expected=$(jq -ceS --arg version "$3" '.info.version = $version' "$1") || return 1
    actual=$(jq -ceS . "$2") || return 1
    [[ $expected == "$actual" ]]
}

trusted_endpoint() { [[ $1 == "unix://$HOME/.docker/desktop/docker.sock" ]]; }

verify_runtime() {
    local status
    # The image execs storm-api as PID 1. Read that process, not the UID of docker exec.
    status=$(docker exec "$1" cat /proc/1/status) || return 1
    awk '$1 == "Name:" { api = ($2 == "storm-api") }
         $1 == "Uid:" { nonroot = ($3 ~ /^[1-9][0-9]*$/) }
         END { exit !(api && nonroot) }' <<< "$status"
}

wait_stopped() {
    local exit_status
    exit_status=$(timeout 12 docker --host "$socket" wait "$1") || return 1
    [[ $exit_status == 0 ]]
}

cleanup_fixture() {
    local kind=$1 name=$2 owner=$3 id actual filter
    if [[ $kind == container ]]; then
        filter="name=^/${name}$"
        id=$(docker container ls -aq --filter "$filter") || return 1
    else
        filter="name=^${name}$"
        id=$(docker network ls -q --filter "$filter") || return 1
    fi
    [[ -n $id ]] || return 0
    [[ $id =~ ^[0-9a-f]{12,64}$ ]] || return 1
    if [[ $kind == container ]]; then
        actual=$(docker container inspect --format '{{index .Config.Labels "storm.pilot-rehearsal"}}' "$id") || return 1
    else
        actual=$(docker network inspect --format '{{index .Labels "storm.pilot-rehearsal"}}' "$id") || return 1
    fi
    [[ $actual == "$owner" ]] || return 1
    if [[ $kind == container ]]; then docker container rm -f -v "$id" >/dev/null
    else docker network rm "$id" >/dev/null; fi
}

if [[ ${BASH_SOURCE[0]} != "$0" ]]; then return 0; fi
if [[ $# != 2 ]]; then
    printf 'Usage (from storm-api checkout): bash ops/pilot-rehearse.sh COMMIT_SHA LOCAL_IMAGE_ID\n' >&2
    exit 64
fi
umask 077
revision=$1 image=$2
repo=$(git rev-parse --show-toplevel)
[[ $(git -C "$repo" rev-parse --verify "$revision^{commit}") == "$revision" ]]
# This explicit local Docker Desktop context is never inherited from the shell.
unset DOCKER_HOST DOCKER_CONTEXT
socket=$(command docker context inspect desktop-linux --format '{{.Endpoints.docker.Host}}')
trusted_endpoint "$socket" && [[ -S ${socket#unix://} && ! -L ${socket#unix://} ]] || {
    printf 'Expected the local Docker Desktop socket. No fixtures created.\n' >&2; exit 1;
}
docker() { timeout 60 docker --host "$socket" "$@"; }
curl() { command curl -q --noproxy '*' "$@"; }
verify_image "$revision" "$image" || { printf 'Image ID, revision or runtime user did not match. No fixtures created.\n' >&2; exit 1; }

root="$HOME/.cache/storm-pilot-rehearsals"
mkdir -p -- "$root"
job=$(mktemp -d "$root/run.XXXXXXXX")
mkdir -- "$job/tree" "$job/legacy"
git -C "$repo" archive "$revision" | tar -xf - -C "$job/tree"
git -C "$repo" archive 286f0c68416bfa4ef4e4f4982f832a646dbf30d4 migrations | tar -xf - -C "$job/legacy"
printf '%s\n' "$revision" > "$job/revision"
printf '%s\n' "$image" > "$job/image-id"
printf 'Rehearsal evidence: %s\n' "$job"
[[ -f $job/tree/ops/pilot-runtime-grants.sql ]] || {
    printf 'The pinned candidate has no pilot runtime grants file. No fixtures created.\n' >&2; exit 1;
}
label="storm-pilot-${job##*.}"
api_name="$label-api" restored_name="$label-restored" pg_name="$label-db" net="$label"
completed=false
cleanup() {
    local result=$? id
    trap - EXIT
    finish_status "$result" "$completed" || result=$?
    for id in "$api_name" "$restored_name" "$pg_name"; do
        if ! cleanup_fixture container "$id" "$label"; then
            printf 'Could not safely clean up disposable container: %s\n' "$id" >&2
            result=1
        fi
    done
    if ! cleanup_fixture network "$net" "$label"; then
        printf 'Could not safely clean up disposable network: %s\n' "$net" >&2
        result=1
    fi
    # Preserve only redacted evidence and avoid leaving a fixture credential hash in a dump.
    for id in "$job/restore.dump" "$job/api.log"; do
        if [[ -f $id ]]; then rm -f -- "$id" || result=1; fi
    done
    printf '%s\n' "$result" > "$job/exit-status" || result=1
    printf 'Synthetic shift rehearsal exit: %s\n' "$result"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

docker network create --label "storm.pilot-rehearsal=$label" "$net" >/dev/null
pass=$(openssl rand -hex 18); secret=$(openssl rand -hex 32); fixture_pass=$(openssl rand -hex 18)
pg=$(docker run -d --pull never --name "$pg_name" --label "storm.pilot-rehearsal=$label" --network "$net" --network-alias fixture-db -p 127.0.0.1::5432 -e POSTGRES_USER=storm -e POSTGRES_PASSWORD="$pass" -e POSTGRES_DB=storm_test postgres:18-bookworm)
for _ in {1..40}; do if docker exec "$pg" pg_isready -h 127.0.0.1 -U storm -d storm_test >/dev/null 2>&1; then break; fi; sleep 1; done
[[ $(docker inspect --format '{{index .Config.Labels "storm.pilot-rehearsal"}}' "$pg") == "$label" ]]
pg_port=$(docker port "$pg" 5432/tcp)
loopback_port "$pg_port"
export DATABASE_URL="postgres://storm:${pass}@$pg_port/storm_test"
pgcmd() { docker exec -e PGPASSWORD="$pass" "$pg" "$@"; }
pgstream() { docker exec -i -e PGPASSWORD="$pass" "$pg" "$@"; }
query() { pgcmd psql -X -h 127.0.0.1 -U storm -d "${2:-storm_test}" -v ON_ERROR_STOP=1 -tA -c "$1"; }
pgcmd createdb -h 127.0.0.1 -U storm storm_fresh
DATABASE_URL="${DATABASE_URL%/*}/storm_fresh" timeout 45 sqlx migrate run --source "$job/tree/migrations"
count=$(python3 -c 'from pathlib import Path; import sys; print(len(list(Path(sys.argv[1]).glob("*.sql"))))' "$job/tree/migrations")
[[ $(query 'SELECT count(*) FROM _sqlx_migrations WHERE success' storm_fresh) == "$count" && $(query 'SELECT writes_paused FROM pilot_controls' storm_fresh) == t ]]
printf 'Fresh database: %s migrations applied; writes paused.\n' "$count"
phc=$(STORM_FIXTURE_PASSWORD="$fixture_pass" python3 - <<'PY'
import ctypes as c
import os
f = c.CDLL('libargon2.so.1').argon2id_hash_encoded
f.argtypes = [c.c_uint32, c.c_uint32, c.c_uint32, c.c_char_p, c.c_size_t, c.c_char_p, c.c_size_t, c.c_size_t, c.c_char_p, c.c_size_t]
f.restype = c.c_int
p = os.environ['STORM_FIXTURE_PASSWORD'].encode()
s = os.urandom(16)
out = c.create_string_buffer(160)
assert f(2, 19456, 1, p, len(p), s, len(s), 32, out, len(out)) == 0
print(out.value.decode('ascii'))
PY
)
[[ $phc == '$argon2id$'* && $phc != *"'"* ]]
timeout 45 sqlx migrate run --source "$job/legacy/migrations"
query "INSERT INTO users (id,name,username,password) VALUES (gen_random_uuid(),'Fixture station','fixture-station','$phc'); INSERT INTO agent_accounts (id,agent_ref,password,station_id,balance) SELECT gen_random_uuid(),'fixture-agent','$phc',id,250 FROM users WHERE username='fixture-station'" >/dev/null
legacy="SELECT u.id||'|'||a.id||'|'||a.balance FROM users u JOIN agent_accounts a ON a.station_id=u.id WHERE u.username='fixture-station' AND a.agent_ref='fixture-agent'"
before=$(query "$legacy"); [[ $before == *'|250' && $(query 'SELECT count(*) FROM _sqlx_migrations') == 7 ]]
timeout 45 sqlx migrate run --source "$job/tree/migrations"
[[ $(query "$legacy") == "$before" && $(query 'SELECT count(*) FROM _sqlx_migrations') == "$count" && $(query 'SELECT writes_paused FROM pilot_controls') == t ]]
printf 'Disposable SQLx upgrade from 7 to %s migrations preserved legacy identities and balance and remained paused.\n' "$count"
runtime_user=storm_pilot_runtime; runtime_pass=$(openssl rand -hex 18)
query "CREATE ROLE $runtime_user LOGIN PASSWORD '$runtime_pass'" >/dev/null
pgstream psql -X -h 127.0.0.1 -U storm -d storm_test -v ON_ERROR_STOP=1 -v "runtime_role=$runtime_user" < "$job/tree/ops/pilot-runtime-grants.sql" >/dev/null
[[ $(query "SELECT NOT (rolsuper OR rolcreatedb OR rolcreaterole OR rolbypassrls) FROM pg_roles WHERE rolname='$runtime_user'") == t ]]
image_database="postgres://${runtime_user}:${runtime_pass}@fixture-db"
query "INSERT INTO pilot_stations (station_id) SELECT id FROM users WHERE username='fixture-station'; INSERT INTO pilot_fuel_products (code) VALUES ('diesel'); WITH new AS (INSERT INTO pilot_fuel_prices (product_code,unit_price_micro_cdf) VALUES ('diesel',2900000000) RETURNING id) UPDATE pilot_fuel_products SET active_price_id=(SELECT id FROM new) WHERE code='diesel'; UPDATE pilot_controls SET writes_paused=false" >/dev/null
database=storm_test
start_image() {
    docker run -d --pull never --name "$1" --label "storm.pilot-rehearsal=$label" --network "$net" -p 127.0.0.1::3000 -e STORM_API_MODE=pilot -e REDIS_URL=redis://fixture-db:1 -e "JWT_SECRET=$secret" -e "DATABASE_URL=$image_database/$database" "$image"
}
api=$(start_image "$api_name")
[[ $(docker inspect --format '{{.Image}}' "$api") == "$image" ]]
verify_runtime "$api"
ready() {
    local port
    port=$(docker port "${restored_api:-$api}" 3000/tcp)
    loopback_port "$port" || return 1
    url="http://$port"
    for _ in {1..25}; do
        if [[ $(curl -fsS --max-time 2 "$url/ready" 2>/dev/null || true) == ready ]]; then return 0; fi
        sleep 1
    done
    return 1
}
ready
[[ $(curl -fsS --max-time 3 "$url/health") == OK ]]
[[ $(curl -sS --max-time 3 -X POST -o /dev/null -w '%{http_code}' "$url/api/v1/transactions/withdrawal") == 404 ]]
curl -fsS --max-time 3 "$url/api/v1/pilot/openapi.json" > "$job/served-openapi.json"
jq -e '.paths["/api/v1/fuel-sales"].post and (.paths["/api/v1/transactions/withdrawal"] == null)' "$job/served-openapi.json" >/dev/null
api_version=$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["package"]["version"])' "$job/tree/Cargo.toml")
check_contract "$job/tree/src/pilot/openapi.json" "$job/served-openapi.json" "$api_version"
printf 'The live pilot OpenAPI matches the committed contract; the legacy withdrawal route is unavailable.\n'
login() { jq -cn --arg username "$1" --arg password "$fixture_pass" '{username:$username,password:$password}' | curl -fsS --max-time 10 -H 'Content-Type: application/json' -d @- "$url$2" | jq -er '.token | select(length>0)'; }
get() { curl -fsS --max-time 10 -H "Authorization: Bearer $1" "$url$2"; }
post() { curl -fsS --max-time 10 -H "Authorization: Bearer $1" -H "Idempotency-Key: $2" -H 'Content-Type: application/json' -d "$4" "$url$3"; }
key() { python3 -c 'import uuid; print(uuid.uuid4())'; }
base=/api/v1; shifts=$base/station-shifts; sales=$base/fuel-sales
manager=$(login fixture-station "$base/auth/login"); operator=$(login fixture-agent "$base/agents/login")
shift=$(post "$manager" "$(key)" "$shifts" '{}' | jq -er .id)
price=$(get "$operator" "$sales/catalog" | jq -er '.[] | select(.product_code=="diesel") | .price_version_id')
operation=$(key)
fill=$(jq -cn --arg shift "$shift" --arg price "$price" '{shift_id:$shift,product_code:"diesel",quantity_liters:"17.425",price_version_id:$price,external_reference:"fixture-ticket-001"}')
# Deliberately do not retain or parse the original response; assert the database committed before restart.
post "$operator" "$operation" "$sales" "$fill" >/dev/null
id_and_total=$(query "SELECT id||'|'||quantity_ml||'|'||total_cdf FROM fuel_sales WHERE operation_id='$operation'")
[[ $id_and_total =~ ^[0-9a-f-]{36}\|17425\|50533$ ]]
old_pid=$(docker inspect -f '{{.State.Pid}}' "$api"); [[ $old_pid -gt 0 ]]
docker kill --signal=TERM "$api" >/dev/null
for _ in {1..20}; do
    draining=$(curl -s --max-time 1 -o /dev/null -w '%{http_code}' "$url/ready" || true)
    [[ $draining != 503 ]] || break
    sleep 0.2
done
[[ $draining == 503 ]]
wait_stopped "$api"
docker start "$api" >/dev/null; ready
new_pid=$(docker inspect -f '{{.State.Pid}}' "$api")
[[ $new_pid -gt 0 && $new_pid != "$old_pid" ]]
receipt=$(get "$operator" "$sales/operations/$operation" | jq -ecS --arg id "${id_and_total%%|*}" --arg shift "$shift" '. | select(.id==$id and .shift_id==$shift and .total_cdf=="50533" and .quantity_liters=="17.425")')
[[ $(post "$operator" "$operation" "$sales" "$fill" | jq -ecS .) == "$receipt" ]]
[[ $(query 'SELECT count(*) FROM fuel_sales') == 1 && $(query "$legacy") == "$before" ]]
printf 'One 17.425 L / 50,533 CDF sale survived lost-response simulation and process restart; replay recovered the same receipt with no balance movement.\n'
station_report='{"source_reference":"fixture-paper-shift-001","total_cdf":"50533","products":[{"product_code":"diesel","quantity_liters":"17.425","total_cdf":"50533"}]}'
wrong=$(jq -c '.total_cdf="50532" | .products[0].total_cdf="50532"' <<< "$station_report")
post "$manager" "$(key)" "$shifts/$shift/reconcile" "$wrong" | jq -e '.matches==false' >/dev/null
post "$manager" "$(key)" "$shifts/$shift/reconcile" "$station_report" | jq -e '.matches==true' >/dev/null
post "$manager" "$(key)" "$shifts/$shift/close" '{}' | jq -e --arg shift "$shift" '.id==$shift and (.closed_at|length>0)' >/dev/null
get "$manager" "$shifts/$shift/summary" | jq -e '.closed==true and .total_cdf=="50533"' >/dev/null
post "$manager" "$(key)" "$shifts/$shift/reconcile" "$station_report" | jq -e '.matches==true' >/dev/null
audit=$(get "$manager" "$shifts/$shift/receipts" | jq -ecS --argjson receipt "$receipt" 'select(.next_after_id==null and .items==[{receipt:$receipt,correction:null}])')
printf 'Synthetic shift verified at %s: authenticated, opened, recorded, recovered, detected incorrect independent totals, matched, and closed.\n' "$revision"
query 'UPDATE pilot_controls SET writes_paused=true' >/dev/null
pgcmd pg_dump -h 127.0.0.1 -U storm -Fc storm_test > "$job/restore.dump"
database=storm_restored
pgcmd createdb -h 127.0.0.1 -U storm "$database"
pgstream pg_restore -h 127.0.0.1 -U storm -d "$database" --exit-on-error < "$job/restore.dump"
[[ $(query 'SELECT count(*) FROM fuel_sales' "$database") == 1 && $(query 'SELECT writes_paused FROM pilot_controls' "$database") == t ]]
restored_api=$(start_image "$restored_name")
[[ $(docker inspect --format '{{.Image}}' "$restored_api") == "$image" ]]
verify_runtime "$restored_api"
printf 'Both API instances ran with a nonzero UID and a restricted database login.\n'
ready
[[ $(get "$operator" "$sales/operations/$operation" | jq -ecS .) == "$receipt" ]]
[[ $(get "$manager" "$shifts/$shift/receipts" | jq -ecS .) == "$audit" ]]
get "$manager" "$shifts/$shift/summary" | jq -e '.closed==true and .total_cdf=="50533"' >/dev/null
post "$manager" "$(key)" "$shifts/$shift/reconcile" "$station_report" | jq -e '.matches==true' >/dev/null
printf 'Restore verified through the API on a separate database: the exact receipt, match and closed summary survived; writes remain paused.\n'
{ docker logs "$api"; docker logs "$restored_api"; } > "$job/api.log" 2>&1
if printf '%s\n' "$pass" "$secret" "$runtime_pass" "$fixture_pass" "$phc" "$manager" "$operator" 'fixture-agent' 'fixture-station' 'fixture-ticket-001' | rg -F -f - --quiet "$job/api.log"; then
    printf 'Sensitive fixture marker found in API logs; details withheld.\n' >&2; exit 1
else
    [[ $? == 1 ]]
fi
printf 'API logs contain no fixture credential, identity, or ticket markers.\n'
printf 'All rehearsal checks passed.\n' > "$job/complete"
completed=true
