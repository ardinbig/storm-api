#!/usr/bin/env bash
set -euo pipefail
runner=${1:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)/pilot-rehearse.sh}
tmp=$(mktemp -d "${TMPDIR:-$HOME/.cache}/pilot-runner-test.XXXXXXXX")
trap 'rm -f -- "$tmp/template.json" "$tmp/served.json"; rmdir -- "$tmp"' EXIT
[[ ! -f $runner ]] || source "$runner"

# Only the Docker image metadata lookup is stubbed. No fixture can be provisioned here.
revision=0123456789abcdef0123456789abcdef01234567
image=sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
docker() {
    [[ $# == 5 && $1 == image && $2 == inspect && $3 == --format && $5 == "$image" ]] || return 99
    printf '%s\n' "$fixture_metadata"
}

check() {
    local want=$1 title=$2 rc=0
    shift 2
    "$@" >/dev/null 2>&1 || rc=$?
    if [[ $rc == 127 || ( $want == pass && $rc != 0 ) || ( $want == reject && $rc == 0 ) ]]; then
        printf 'FAIL: %s (exit %s)\n' "$title" "$rc"
        failures=$((failures + 1))
    else
        printf 'PASS: %s\n' "$title"
    fi
}

failures=0
fixture_metadata="$image $revision appuser"
check pass 'accepts matching image ID, revision, and non-root user' verify_image "$revision" "$image"
fixture_metadata="$image 0000000000000000000000000000000000000000 appuser"
check reject 'rejects an image for a different revision' verify_image "$revision" "$image"
fixture_metadata="$image $revision root"
check reject 'rejects a root runtime image' verify_image "$revision" "$image"
check pass 'accepts one loopback port mapping' loopback_port '127.0.0.1:54321'
check reject 'rejects a database binding on all interfaces' loopback_port '0.0.0.0:54321'
check reject 'rejects a mixed loopback and public mapping' loopback_port $'127.0.0.1:54321\n0.0.0.0:54321'
check reject 'missing completion marker cannot yield success' finish_status 0 false
check reject 'a workflow error cannot be hidden by a completion marker' finish_status 7 true
check pass 'completion marker and successful workflow yield success' finish_status 0 true

printf '%s\n' '{"info":{"version":""},"paths":{"/api/v1/fuel-sales":{"post":{}}}}' > "$tmp/template.json"
printf '%s\n' '{"paths":{"/api/v1/fuel-sales":{"post":{}}},"info":{"version":"0.3.0"}}' > "$tmp/served.json"
check pass 'accepts the committed contract with the package version filled in' check_contract "$tmp/template.json" "$tmp/served.json" 0.3.0
check reject 'rejects a different served package version' check_contract "$tmp/template.json" "$tmp/served.json" 0.4.0
printf '%s\n' '{"info":{"version":"0.3.0"},"paths":{"/api/v1/fuel-sales":{"post":{}},"/api/v1/transactions/withdrawal":{"post":{}}}}' > "$tmp/served.json"
check reject 'rejects unexpected served routes' check_contract "$tmp/template.json" "$tmp/served.json" 0.3.0

# Regressions for the final review. Helpers are exercised without a real daemon.
check pass 'accepts the trusted Desktop socket path' trusted_endpoint "unix://$HOME/.docker/desktop/docker.sock"
check reject 'rejects a different local Unix socket' trusted_endpoint 'unix:///var/run/docker.sock'
check reject 'rejects a remote Docker endpoint' trusted_endpoint 'tcp://fixture.invalid:2375'
# A resource returned no ID to the caller; Docker lookup must find it by name.
removed="$tmp/removed"
docker() {
    case "$*" in
        'container ls -aq --filter name=^/fixture-api$') printf '%s\n' 'bbbbbbbbbbbb' ;;
        'container inspect --format '*bbbbbbbbbbbb) printf '%s\n' "$owner_label" ;;
        'container rm -f -v bbbbbbbbbbbb') printf '%s\n' removed > "$removed" ;;
        *) return 99 ;;
    esac
}
owner_label=unrelated-job
check reject 'never removes a container carrying another job label' cleanup_fixture container fixture-api fixture-job
[[ ! -e $removed ]] || { printf 'FAIL: cleanup touched an unrelated resource\n'; failures=$((failures + 1)); }
owner_label=fixture-job
check pass 'removes owned fixture by name even if no create ID was captured' cleanup_fixture container fixture-api fixture-job
[[ -f $removed ]] || { printf 'FAIL: cleanup did not remove owned fixture\n'; failures=$((failures + 1)); }
rm -f -- "$removed"

rc=0; finish_status 7 true || rc=$?
[[ $rc == 7 ]] || { printf 'FAIL: workflow error did not retain exit 7\n'; failures=$((failures + 1)); }

# The shutdown deadline must use the same verified socket as all other commands.
socket="unix://$HOME/.docker/desktop/docker.sock"
timeout() {
    [[ "$*" == "12 docker --host $socket wait fixture-api" ]] || return 99
    printf '0\n'
}
# Do not let the test double fall through to an unrelated Docker context.
check pass 'graceful shutdown wait is bounded and uses the verified socket' wait_stopped fixture-api
unset -f timeout

# Distinguish PID 1 from the Docker exec process, and effective from real UID.
docker() {
    if [[ "$*" == 'exec fixture-api cat /proc/1/status' ]]; then
        printf 'Name:\t%s\nUid:\t%s\t%s\t1001\t1001\n' "$process_name" "$real_uid" "$effective_uid"
    else
        return 99
    fi
}
process_name=storm-api real_uid=0 effective_uid=1001
check pass 'verifies the effective UID of the API as PID 1' verify_runtime fixture-api
real_uid=1001 effective_uid=0
check reject 'rejects an API process with zero effective UID' verify_runtime fixture-api
process_name=unrelated effective_uid=1001
check reject 'a different non-root PID 1 cannot stand in for the API' verify_runtime fixture-api
[[ $failures == 0 ]]
