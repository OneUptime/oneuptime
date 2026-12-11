# ADR-001: Built-In TLS/Ingress (`rustls` + `instant-acme` SNI) vs. Separate Nginx Container

- **Status:** Accepted
- **Date:** 2026-12-11
- **Tracking:** `#13708` (Parent: `#13707`, Master Epic: `#13706`)

## Context

Today OneUptime self-hosted installs ship a dedicated `packages/Nginx` ingress container built around a ~120 KB Nginx template, an OpenResty/Lua/Node certificate reload helper, and a separate ACME renewal workflow. Operators must maintain and size an extra container, coordinate custom status-page domain TLS reloads across container boundaries, and debug two layers of timeouts, proxy buffers, and header forwarding.

Meanwhile, high-availability Kubernetes and cloud deployments already terminate TLS at an external Ingress controller, AWS ALB, GCP Load Balancer, or Cloudflare edge.

## Decision

1. **Embed HTTPS + automatic Let's Encrypt ACME/SNI directly inside `oneuptime`** using `axum`, `tokio-rustls`, and `instant-acme` (HTTP-01 / TLS-ALPN-01 challenges with certificate storage in Postgres / `ou-blob` and in-memory SNI resolver cache) for single-node Docker Compose and standalone installs.
2. **Retire `packages/Nginx`** at Phase 8 cutover for default single-node installs, collapsing default self-hosted Docker Compose from 7+ containers to 3 (`oneuptime`, `postgres`, `clickhouse`).
3. **Preserve first-class external reverse-proxy / K8s Ingress / ALB / Cloudflare support** for HA and enterprise clusters:
   - When built-in TLS is disabled (the default behind a Kubernetes Ingress or cloud LB), `oneuptime` binds plain HTTP/1.1 + HTTP/2 (h2c) and honors `TRUSTED_PROXY_HOPS` and forwarded headers identically to today.
   - Custom status-page domain validation (`/api/status-page/custom-domain-allowed` parity) continues to work both for built-in SNI and for external cert-manager / proxy setups.
4. **Enforce strict parity on security headers, body limits, WebSocket/Socket.IO upgrades, and on-call token log redaction** in `axum`/`tower` middleware so removing Nginx introduces zero security regressions.

## Consequences

### Positive

- Eliminates an entire container, Node cert-reload process, and 120 KB template from single-node self-hosted installs.
- Instant in-memory SNI certificate activation without reload grace-period drops or worker restarts.
- End-to-end Rust memory safety across TLS termination (`rustls` + `aws-lc-rs`/ring) and HTTP parsing (`hyper`).

### Trade-Offs

- `oneuptime` owns ACME challenge rate-limit handling, renewal jitter, and multi-replica certificate persistence (backed by Postgres advisory locks + `ou-blob`/DB cache).
- Operators running custom Nginx snippets on single-node Docker Compose must either place their own reverse proxy in front of `oneuptime` or use native `oneuptime` HTTP configuration flags.

## Rollback & Escape Hatch

- **External Reverse Proxy Escape Hatch:** Any operator can disable built-in TLS (`BUILTIN_TLS_ENABLED=false`) at any time and place standard upstream Nginx, Envoy, Caddy, Traefik, or cloud load balancers in front of `oneuptime` with zero code changes—because `oneuptime` always supports standard reverse-proxied HTTP.
- **Pre-Cutover Rollback:** Until Phase 8 (`#13760`), `packages/Nginx` remains completely untouched on `main` and in production Docker/Helm deployments.
