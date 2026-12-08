# Fuel pilot boundary

Storm records fuel operations; the station's existing system settles payments.
Legacy withdrawals, rewards, price mutations and wallet data are not exposed in
pilot mode. The existing development/demo router is retained in `legacy` mode.
Choose `STORM_API_MODE=pilot` or `STORM_API_MODE=legacy` explicitly; invalid or
absent mode stops the binary. For `pilot`, provision a dedicated signing secret
and database URL through deployment settings; the binary never seeds the house
or default administrator for the pilot. Keep the database and the signing key
separate from legacy environments. Never send key/connection values in logs.

Current allowlist: `GET /health`, `GET /ready`, system and agent login, and
JWT-protected `GET /api/v1/users/me`. The latter reports token identity only,
not live station membership or write authority. Logout, registration, balance,
metrics, legacy Swagger and all fuel/financial writes are intentionally absent
in this foundation. Do not launch it for station operators. Durable revocation,
active station checks, readiness/schema validation and a write-pause control
must be established before the first pilot fuel operation is made reachable.

Future approval boundaries: named station manager opens/closes shifts and
reviews corrections; active assigned agents record fuel. The station's payment
system and paper-ticket fallback remain external. No settlement status is
inferred from an operator-entered reference and no legacy monetary endpoint is
restored for pilot convenience.
