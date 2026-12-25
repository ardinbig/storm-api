# Storm API fuel pilot — operator and release runbook

## Boundary and authorities

Use `STORM_API_MODE=pilot` only with a dedicated database, random signing secret and TLS termination. Legacy mode is for isolated demo/development only. Pilot mode never invokes the legacy consumption, bonus, wallet, cash-out or commission routes. Neither a fill nor an external ticket reference verifies that money changed hands. The station’s existing payment system is the settlement authority. No offline writes, automatic backdating, wallet, inventory, or pump integration are part of this release.

A system account with the live `user` role serves as its own station-manager identity after explicit database enrollment in `pilot_stations`; live agents must have a credential and current enabled station assignment. Platform administrators are not automatically station managers. Enroll and disable accounts through reviewed operations, not a public bootstrap endpoint. No shared station credential should be given to an agent. Pilot login returns only `{id, role, token}` for enabled, enrolled station identities; it does not return agent balances or legacy profile data. Each successful login creates an independent session. Pilot JWT revocation is persisted in PostgreSQL using a token fingerprint; Redis outages do not resurrect a revoked token. An operation already admitted before logout can finish. Disabling the station or clearing an agent’s station assignment prevents new scoped operations and receipt access. `/api/v1/users/me` describes the session and is not a station entitlement.

## Start safely

1. Pin the release artifact and checksum. Set `STORM_API_MODE=pilot`, an explicitly generated `JWT_SECRET`, and a deployment-owned `DATABASE_URL`. Never start pilot in the legacy Compose-initialized database. Use separate migrator and non-owner runtime roles. Limit the runtime role to required reads and narrow inserts/updates; do not grant `TRUNCATE`, deletes of immutable pilot data, DDL, or updates of previous price/sale records. Only operations should be able to change enrollment, catalog and the pause control. Run [`ops/pilot-runtime-grants.sql`](../ops/pilot-runtime-grants.sql) as the migrator with `-v runtime_role=<existing unprivileged login>` after migrating. Never grant this login object ownership or the migrator role. Dedicated lock functions let the API hold transactional locks without UPDATE on pilot controls, enrollment, catalog or legacy financial tables.
2. Run `sqlx migrate run --source migrations` with the approved migrator against the verified database. For an old manually initialized database, stop and confirm lineage; do not manufacture applied-migration rows. The pilot will not start with an owner credential, missing runtime grants, or an unexpected migration ledger. `/ready` rechecks PostgreSQL, the compiled checksums, and runtime privileges. Redis is not contacted by the pilot process. Keep `/health` for process liveness only. TLS, ingress limits and restricted access to database and diagnostics are deployment requirements.
3. Use the approved product codes and exact catalog amounts, entering CDF per liter in millionths. Publish a new price as an append-only price row, then change the product’s `active_price_id` in the same transaction. Never change an old price row or backfill legacy floating-point amounts without an approved reconciliation. Use only an explicitly enrolled station. New databases are paused. Keep writes paused until the deployment owner, station manager and support contact sign off.
4. The write-pause control is `pilot_controls.writes_paused` for the singleton row. Have the authorized operations role set it to `true` when stopping writes, and verify readback plus a refused synthetic new write. It is not an HTTP toggle. Scope and authorization still apply to the recovery of already committed receipts. Plan revocation-expiry maintenance with operations; old expired fingerprints may be purged by an authorized maintenance role once they can no longer authorize any request.

## Field workflow

- Manager opens a shift; the station can have only one open at a time. Pass the returned shift ID to that station’s assigned operator through the approved shift handoff; it identifies the shift, not the operator’s authority. The operator gets the current catalog, then records positive quantity with up to three fractional digits in liters. The server rounds **once, half-up to whole CDF**, snapshots the sale, and returns the receipt. There is no business maximum for liters; the exact integer types still impose a technical range. The catalog is shared in CDF. Any station-specific USD presentation is non-authoritative and is not part of a sale total.
- Reuse the same operation key after a transport failure. A matching retry recovers the same receipt even when the price or shift has changed or pilot writes are paused. Treat a timeout (`408`) or transport loss as ambiguous. A recovery `404` can mean the original request is still in flight; do not switch keys. Retry the original request with the same key or keep the ticket pending for a supervisor. `GET /api/v1/fuel-sales/operations/{key}` is an authorized recovery route. On `PRICE_CHANGED` for an uncommitted fill, obtain the new catalog price, ask the operator to reconfirm and then use a new key for that new intent. On `IDEMPOTENCY_CONFLICT`, stop and recover the original operation; do not submit a new one just to get a success response.
- The station’s agreed numbered-ticket fallback remains external until connectivity returns. Do not feed a late ticket into a different shift to hide an exception. A manager can append one reasoned void to an open-shift sale; the original receipt stays intact, no cash refund occurs, and a late or closed-shift correction needs separate supervisor review. Keep exceptional tickets in the station’s approved exception register.
- Compare independent liters by product and whole CDF from the approved POS/ticket report with `POST /api/v1/station-shifts/{id}/reconcile`. A discrepancy returns `matches: false`, not an error or an instruction to edit sales. The comparison is read-only, is not payment evidence, and does not save a sign-off; retain it with the station’s approved shift records. Close ends new recording; it does not approve a shift or waive a discrepancy, and it cannot be undone. After close, compare the stable totals and use `GET /api/v1/station-shifts/{id}/receipts?limit=100` (manager only) to audit all receipts and their optional void record. Pass `next_after_id` as `after_id` until it is `null`. A matching aggregate can hide an omitted and duplicated equal-value ticket.
- The station manager compares each original receipt and void with the approved POS/ticket register before signing off outside Storm. In that register, record the shift ID, term/source report, ticket or operation reference, occurrence and entry times, disposition and reviewer. Keep duplicate, missing, late, voided and unresolved/unknown tickets separate; no unexplained difference is eligible for sign-off. Never create a replacement merely to get a `matches: true`, and never rewrite or reopen a closed shift. Use no customer personal data in free-text fields.

## Recovery and go/no-go

- Before any real rollout, prove encrypted backups and restore to a **different isolated database**; compare exact receipt IDs, shift counts and CDF totals. Document the agreed recovery time/data-loss targets and how to account for any post-backup physical tickets or transactions. Don’t restore over legitimate new sales. Check that the restored pause state matches policy before traffic is allowed.
- Use liveness/readiness, host disk/database alarms and bounded application latency/error checks. Test that failure reaches a named responder. Do not log JWTs, credentials, NFC/customer data or raw fuel request bodies. Investigate unresolved outcomes or mismatches without exposing sensitive references to shared logs.
- Keep hosted staging, shadow shift, station report source, alert delivery, real-data import and production enablement as independent sign-offs. No launch on unauthorized scope, duplicate effect, unexplained difference, incorrect migration or failed restore. The client contract is served at `/api/v1/pilot/openapi.json`; legacy Swagger is not the pilot contract.

## Repeat the local release rehearsal

From the clean Storm API checkout, use the exact tested Git SHA and full local image ID (`sha256:…`). The image must carry `org.opencontainers.image.revision` for that SHA and default to `appuser`. This command is **only for disposable local fixtures** on the `desktop-linux` Docker context; it is not a staging or deployment command. It never needs access to an existing database or credentials.

```bash
set -euo pipefail
unset DOCKER_HOST DOCKER_CONTEXT BUILDX_BUILDER
endpoint="unix://$HOME/.docker/desktop/docker.sock"
[[ $(docker context inspect desktop-linux --format '{{.Endpoints.docker.Host}}') == "$endpoint" ]]
[[ -S ${endpoint#unix://} && ! -L ${endpoint#unix://} ]]
builder=$(docker --host "$endpoint" buildx inspect default)
[[ $(awk '$1=="Driver:" {print $2}' <<< "$builder") == docker ]]
[[ $(awk '$1=="Endpoint:" {print $2}' <<< "$builder") == default ]]
bash ops/tests/pilot-rehearse-test.sh
revision=$(git rev-parse --verify HEAD)
build_dir=$(mktemp -d "$HOME/.cache/storm-pilot-build.XXXXXXXX")
git archive "$revision" | tar -xf - -C "$build_dir"
docker --host "$endpoint" buildx build --builder default --load \
  --label "org.opencontainers.image.revision=$revision" \
  --tag "storm-api-pilot-check:local-$revision" "$build_dir"
image_id=$(docker --host "$endpoint" image inspect --format '{{.Id}}' \
  "storm-api-pilot-check:local-$revision")
bash ops/pilot-rehearse.sh "$revision" "$image_id"
```

The isolated build context excludes ignored and untracked files. Invoke the rehearsal from the Git checkout so it can archive the candidate and the migration-007 baseline. The baseline commit `286f0c68416bfa4ef4e4f4982f832a646dbf30d4` must be available locally. Runtime prerequisites: Bash, Docker Desktop with the local `desktop-linux` Unix-socket context, a locally available `postgres:18-bookworm` image, SQLx CLI, curl, jq, OpenSSL, Python 3.11+ with `libargon2.so.1`, ripgrep, and standard Git and GNU coreutils. The runner uses only a new labeled network and containers, loopback API/DB ports, and ephemeral fixture credentials.

Expected: `Synthetic shift rehearsal exit: 0`, a `complete` marker and an `exit-status` containing `0` under the printed private `$HOME/.cache/storm-pilot-rehearsals/run.*` directory. The runner verifies the exact image, fresh installation and upgrade, OpenAPI, lost response/restart and same-receipt replay, mismatch and close, a separate restored database in the disposable PostgreSQL cluster with writes paused, and fixture marker redaction. It removes its own runtime containers/network and discards raw fixture logs and the temporary dump. Record the SHA, local image ID and the sanitized output, not raw data or credentials. A local pass does not approve publishing, deployment, a station shadow shift, or live writes.
