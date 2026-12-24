# Architecture Decision Records — Clean Rust Rewrite

This directory records the foundational architectural decisions for the clean Rust rewrite of OneUptime's backend, probes, runner, CLI, marketing site, and daemon agents (Master Epic `#13706`, Phase 0 `#13707`, Phase 1 `#13770`).

## Index

| ADR                                                 | Title                                                                                | Status   |
| :-------------------------------------------------- | :----------------------------------------------------------------------------------- | :------- |
| [ADR-001](ADR-001-builtin-tls-ingress.md)           | Built-In TLS/Ingress (`rustls` + `instant-acme` SNI) vs. Separate Nginx Container    | Accepted |
| [ADR-002](ADR-002-zero-broker-wal-and-pg-jobs.md)   | Zero-Broker Local-Disk WAL & Native Postgres Job Queue vs. Optional External Brokers | Accepted |
| [ADR-003](ADR-003-unified-rust-agent-scope.md)      | Unified Rust Agent (`oneuptime-agent`) vs. Retained OTel-Collector Wrapper Scope     | Accepted |
| [ADR-004](ADR-004-saml-xmldsig-and-wasm-sandbox.md) | SAML 2.0 XML-DSig Verification & QuickJS-in-WASM Customer Script Sandbox             | Accepted |
| [ADR-005](ADR-005-home-rust-architecture.md)        | Marketing Site & Blog (`packages/Home` → `ou-home` / `oneuptime-home`) Architecture  | Accepted |
| [ADR-006](ADR-006-outgoing-tls-on-openssl.md)       | OpenSSL for the TLS Connections the Server and the Probe Open to Others              | Accepted |

Supporting checklists:

- [Iron Bank Compatibility Checklist](iron-bank-checklist.md)

## Ratified Target Deployment Topologies

### 1. Default Single-Node Self-Hosted Topology (3 Core Containers)

| Container    | Image / Binary                        | Role                                                                                                                                                                                     | Target Idle Footprint         |
| :----------- | :------------------------------------ | :--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | :---------------------------- |
| `oneuptime`  | Distroless `oneuptime` (`--role=all`) | HTTP/gRPC API, built-in HTTPS/ACME SNI ingress, OTLP ingest with bounded local-disk WAL, in-process `moka` cache & Tokio realtime broadcast, native Postgres job workers, built-in probe | `<150 MB` RAM, `<80 MB` image |
| `postgres`   | PostgreSQL 15/16                      | Transactional store + durable `SKIP LOCKED` / `LISTEN` job queue + cron leases                                                                                                           | Shared DB budget              |
| `clickhouse` | ClickHouse 26.x                       | Telemetry & analytics store (logs, traces, metrics, exceptions, profiles, RUM)                                                                                                           | Shared DB budget              |

- **Total target RAM:** `<1.5 GB` (down from 7+ containers and 6–12 GB RAM).
- **Zero mandatory Valkey/Redis, zero mandatory Nginx container, zero mandatory Kafka/NATS/MinIO.**
- **Local persistent volumes** hold the ClickHouse WAL ring buffer and `object_store` blobs (screenshots, replays, source maps).

### 2. High-Availability (HA) & Optional Profiles

| Profile / Add-On                                  | Trigger                                                                                                                  | Behavior                                                                                                                                                         |
| :------------------------------------------------ | :----------------------------------------------------------------------------------------------------------------------- | :--------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **HA Multi-Replica (`valkey` profile)**           | `REDIS_HOST` or `VALKEY_HOST` set                                                                                        | `ou-cache` switches automatically from in-process `moka` + Tokio broadcast to Valkey (`fred`) for cross-replica cache, distributed locks, and Socket.IO pub/sub. |
| **External Object Storage**                       | S3 / GCS / R2 / Azure Blob env vars set                                                                                  | `ou-blob` switches automatically from local filesystem `object_store` to remote bucket storage.                                                                  |
| **External Ingress / LB**                         | Kubernetes Ingress, ALB, or Cloudflare terminates TLS                                                                    | `oneuptime` serves plain HTTP/h2c behind trusted proxy hops (`TRUSTED_PROXY_HOPS`), disabling built-in ACME listeners.                                           |
| **Synthetic Browser Sidecar (`browser` profile)** | Optional `oneuptime-browser-runner` container                                                                            | Runs isolated Playwright/Chromium synthetic browser monitors without inflating core `oneuptime` or `probe` images.                                               |
| **Role-Split Scale-Out**                          | `APP_ROLE` / `--role` (`api`, `ingest`, `telemetry-writer`, `worker`, `critical-worker`, `status-page`, `probe`, `home`) | Same `oneuptime` binary runs specialized horizontally scalable deployments matching existing Helm topologies.                                                    |
