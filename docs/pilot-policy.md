# Fuel pilot boundary

Storm records fuel operations; the station's existing system settles payments.
Legacy withdrawals, rewards, price mutations and wallet data are not exposed in
pilot mode. The existing development/demo router is retained in `legacy` mode.
Choose `STORM_API_MODE=pilot` or `STORM_API_MODE=legacy` explicitly; invalid or
absent mode stops the binary. For `pilot`, provision a dedicated signing secret
and database URL through deployment settings; the binary never seeds the house
or default administrator for the pilot. Keep the database and the signing key
separate from legacy environments. Never send key/connection values in logs.

The pilot allowlist includes liveness/readiness, system and agent login, scoped
identity and logout, the exact CDF catalog, station shifts, fuel receipts and
recovery, supervisor corrections, and read-only reconciliation. The precise
contract is `/api/v1/pilot/openapi.json`. The legacy Swagger, wallet, balance,
commission, reward, and external settlement routes are not mounted. Legacy
registration is not part of the pilot: provision only through the reviewed
station enrollment process. The migration leaves new pilot writes paused.

See [the operations runbook](pilot-runbook.md) for permission, migration, and
field procedures.

Pilot operating boundaries: named station manager opens/closes shifts and
reviews corrections; active assigned agents record fuel. The station's payment
system and paper-ticket fallback remain external. No settlement status is
inferred from an operator-entered reference and no legacy monetary endpoint is
restored for pilot convenience.
