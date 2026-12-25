

# Storm API

> Production-grade Axum + SQLx backend for fuel-station operations, wallet-style card balances, commission workflows, and loyalty-aware transaction processing.

[![API workflow](https://github.com/ardinbig/storm-api/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/ardinbig/storm-api/actions/workflows/ci.yml)
[![codecov](https://codecov.io/github/ardinbig/storm-api/graph/badge.svg?token=WcHmafLVMx)](https://codecov.io/github/ardinbig/storm-api)
[![Rust](https://img.shields.io/badge/Rust-1.100.0%2B-orange.svg)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

`storm-api` is a modular Rust REST API built on [Axum](https://docs.rs/axum), [SQLx](https://docs.rs/sqlx), PostgreSQL, and Redis. It is designed for operational reliability: structured logs, explicit health checks, graceful shutdown, OpenAPI-driven documentation, and a test layout that spans unit, integration, and end-to-end scenarios.

---

## Features

### Auth & Security
- Dual JWT auth flows with Argon2id password hashing.
- JWT revocation via Redis blocklist.
- Idempotency-key support for authenticated mutating endpoints via `X-Idempotency-Key`.

### Cards & Customers
- NFC card registry with PIN-protected balance checks.
- Customer profiles with card linkage and category assignment.

### Agents & Transactions
- Listing agents returns all agents for admins and only owned agents for station users.
- Use a unique `X-Idempotency-Key` per creation and reuse it only on retries; Redis caches replays temporarily after checking the caller's live role.
- Agent detail and transaction history are scoped to the station or the agent's own account. Updating or deleting agents is admin-only.
- Agent-led customer registration with NFC card assignment.
- Cash withdrawal with PIN verification, commission split, and house account tracking.
- Configurable commission tier history with L-1 and L-2 MLM bonuses.

### Fuel & Loyalty
- Fuel consumption logging with pricing per type.
- Fuel prices are shared. All fuel-price and consumption `price` fields are CDF per liter.
- An optional `X-Idempotency-Key` enables bounded Redis replay for price creation.
- 2-level MLM bonus via PostgreSQL trigger on consumption.

### Observability & Operations
- Request counter, tracing, gzip, 30s timeout, CORS, JWT auth, idempotency replay.
- Health probes: `/health` (liveness), `/ready` (readiness), `/metrics` (counter).
- Graceful shutdown on `SIGTERM` with 5s drain window.
- Structured JSON logging via `tracing`.

### Developer Experience
- OpenAPI 3.0 with Swagger UI at `/api/v1/docs`.
- Three-tier tests (unit, integration, e2e) with ≥80% coverage enforced.
- GitHub Actions CI pipeline.

---

## Quickstart

**Prerequisites:** [Rust toolchain](https://www.rust-lang.org/tools/install), [Docker](https://docs.docker.com/get-docker/), `sqlx-cli`.

```bash
# Install sqlx-cli for database migrations
cargo install sqlx-cli --no-default-features --features rustls,postgres

# Clone the repository and set up environment
git clone https://github.com/ardinbig/storm-api.git && cd storm-api
cp .env.example .env

# Start PostgreSQL and Redis services
docker compose up -d database redis

# Run database migrations
sqlx migrate run --source migrations

# Build and run the API server
cargo run
```

- Local API: `http://127.0.0.1:3000`
- Swagger UI: `http://127.0.0.1:3000/api/v1/docs`
- OpenAPI JSON: `http://127.0.0.1:3000/api-doc/openapi.json`

---

## Architecture

```text
storm-api/
├── src/
│   ├── app.rs          # Router + middleware assembly
│   ├── main.rs         # Entry point, graceful shutdown
│   ├── routes/         # HTTP topology per domain
│   ├── handlers/       # Request extraction → service call → response
│   ├── services/       # Business logic + SQLx queries
│   ├── middleware/     # Auth, request counter, idempotency
│   ├── models/         # DTOs and database row types
│   ├── state/          # AppState (pool, Redis, JWT config, counters)
│   ├── errors/         # Unified AppError → JSON response
│   └── utils/          # Password hashing, Redis cache helpers
├── migrations/
├── tests/              # unit / integration / e2e
├── compose.yml
└── Dockerfile
```

### Request Flow

```text
┌────────────────────────────────────────────┐
                      CLIENT                         
└────────────────────────────────────────────┘
                        │
                        ▼
┌────────────────────────────────────────────┐
                   AXUM ROUTER                      
└────────────────────────────────────────────┘
                        │
                        ▼
┌────────────────────────────────────────────┐
                MIDDLEWARE STACK                     
                                                   
  1. Request Counter  — feeds /metrics             
  2. Tracing          — structured JSON logs       
  3. Compression      — gzip                       
  4. Timeout          — 408 after 30s        
  5. CORS             — cross-origin policy   
  6. Auth             — JWT → CurrentUser
                       (protected routes)
  7. Idempotency      — Redis-backed replay/cache
                       (protected mutating routes)
└────────────────────────────────────────────┘
                        │
                        ▼
┌────────────────────────────────────────────┐
                     HANDLER                    
        extract → delegate → shape response        
└────────────────────────────────────────────┘
                        │
                        ▼
┌────────────────────────────────────────────┐
                     SERVICE                    
     Business logic · SQLx queries · &PgPool    
└────────────────────────────────────────────┘
           │                       │
           ▼                       ▼
┌─────────────────┐     ┌────────────────────┐
     PostgreSQL                    Redis
   (SQLx + PgPool)             JWT blocklist + 
                                idempotency  
└─────────────────┘     └────────────────────┘
```
---
## Environment Variables

| Variable             | Description                                              | Default                                          |
|----------------------|----------------------------------------------------------|--------------------------------------------------|
| `DATABASE_URL`       | PostgreSQL connection string.                            | `postgres://postgres:postgres@localhost/stormdb` |
| `REDIS_URL`          | Redis URL. Optional - app degrades gracefully if absent. | `redis://127.0.0.1:6379`                         |
| `JWT_SECRET`         | HMAC secret. **Change in production.**                   | `dev-secret-change-in-production`                |
| `JWT_EXPIRY_HOURS`   | Token validity period in hours.                          | `24`                                             |
| `APP_ADDR`           | Bind address.                                            | `127.0.0.1:3000`                                 |
| `RUST_LOG`           | Log filter.                                              | `storm_api=debug,tower_http=debug`               |
| `MAX_DB_CONNECTIONS` | SQLx pool size.                                          | `10`                                             |

---

## Using Swagger UI

Open `/api/v1/docs/` on the API server. The interactive documentation uses
that server and loads its schema from `/api-doc/openapi.json`. The schema
version comes from `Cargo.toml`, which the [Release-plz](https://release-plz.dev/docs)
release PR updates. Do not bump the Swagger version separately. For protected
operations, sign in with `POST /api/v1/auth/login` (system user) or
`POST /api/v1/agents/login` (agent), copy the `token`, and enter it in
**Authorize** without a `Bearer ` prefix. Swagger UI adds the prefix.

---

## System user provisioning


- **Endpoint:** `POST /api/v1/users` with an admin bearer token and `Content-Type: application/json`.
- **Required header:** `X-Idempotency-Key` (1–128 bytes after trimming, no commas, no duplicate headers).
- **Body:** `name`, `username`, `password`, and `role` (`user` or `admin`); `email` is optional.
- **Permissions:** Admins can create `user` accounts; only the seeded superadmin can create `admin` accounts. Creating another superadmin or using the reserved `suadmin` username is blocked. The caller's database role is checked before any write or replay.
- **Response (`201 Created`):** Returns `id`, `name`, `email`, `username`, and `role`-never a password, hash, or token.
- **Idempotency:** Retrying the exact same normalized payload with the same key returns the existing account ID instead of creating a duplicate. Keys are stored atomically in PostgreSQL (independent of Redis) as long as the account exists and still matches the original fields and password. Changed payloads or duplicate usernames return `409`.

## Idempotency

Except for system user provisioning above, authenticated mutating routes (`POST`, `PUT`, `PATCH`, `DELETE` under the protected router, including `POST /api/v1/auth/logout`) accept an optional `X-Idempotency-Key` header.

- Missing header: request proceeds normally.
- Malformed header, repeated header, or comma-joined value: `400 Bad Request`.
- Duplicate in-flight request for the same authenticated user + key: `409 Conflict`, body `{ "error": "processing", "code": 409 }`, header `Retry-After: 1`.
- Successful cacheable `2xx` response: replay-cached in Redis for 24 hours.
- `4xx`/`5xx` downstream response: not cached; the lock is released immediately.
- Streamed responses or oversized bodies: not cached.
- Redis unavailable while an idempotency key is supplied: `503 Service Unavailable`.

Idempotency scope is per authenticated user and key, not global across all callers.

---

## Development

```bash
# Format code according to Rust conventions
cargo fmt --all

# Lint check for code quality and best practices
cargo clippy --all-targets --all-features -- -D warnings

# Run all tests (unit, integration, e2e)
cargo test --locked

# Build and start all services with Docker
docker compose up --build 
```

### Health probes

| Endpoint       | Description                             | Response                      |
|----------------|-----------------------------------------|-------------------------------|
| `GET /health`  | Liveness                                | `200 OK`                      |
| `GET /ready`   | Readiness - `503` after shutdown signal | `200 ready` / `503 not ready` |
| `GET /metrics` | Request counter                         | `{ "requests": N }`           |

Graceful shutdown listens for `SIGTERM` / `Ctrl+C`, flips the readiness flag to `false`, then waits 5s for in-flight requests to drain.

## Tech Stack

| Layer                 | Technology (crates)                                  |
|-----------------------|------------------------------------------------------|
| Language              | Rust 1.100.0+                                           |
| Web framework         | Axum 0.8 + Tower + tower-http                        |
| Async runtime         | Tokio                                                |
| Database              | PostgreSQL via SQLx                                  |
| Cache / JWT blocklist | Redis via redis-rs (optional - graceful degradation) |
| Authentication        | JWT via jsonwebtoken, Argon2id via argon2            |
| Serialization         | serde + serde_json + uuid + chrono                   |
| Error handling        | thiserror                                            |
| Observability         | tracing + tracing-subscriber (JSON, env-filter)      |
| API docs              | utoipa + utoipa-swagger-ui                           |
| Testing               | sqlx::test, mockall, testcontainers, reqwest         |
| Containerization      | Docker (multi-stage), Docker Compose                 |
| CI                    | GitHub Actions                                       |

### Deployment mode

Set `STORM_API_MODE=legacy` explicitly for existing development/demo workflows.
The separate `pilot` profile records fuel and reconciles shifts without moving money.
See [Pilot policy](docs/pilot-policy.md) and the [runbook](docs/pilot-runbook.md).
The pilot contract is `/api/v1/pilot/openapi.json`; hosted deployment requires separate approval.
