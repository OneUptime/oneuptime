# OneUptime Rust Workspace

This directory holds the Rust backend, probe, runner, CLI, operations tooling,
ingress certificate sidecar, Home marketing server, SIP voice gateway, and
unified infrastructure/AI agent (`rust/crates/*` and `rust/bins/*`). Enterprise
Edition crates live in `ee/Rust/` and depend on `rust/crates/*` by path; `rust/`
must always resolve and build without `ee/` present.

## Historical Node.js Server References in Comments

Comments throughout `rust/` and `ee/Rust/` sometimes cite files or symbols from
the legacy Node.js server (for example `packages/Common/Server/...`,
`packages/App/...`, `packages/Probe/...`, or `packages/Runner/...`) to explain
which wire format, error message, or edge-case behavior was preserved on
purpose.

Unless a comment names another revision, those historical paths refer to the
final Node.js server release, **tag `18.7.6`** (commit `9d77202ce4e`). Inspect
any such historical file with:

```bash
git show 18.7.6:<path>
```

New comments that cite a removed Node.js path should include the tag (`18.7.6`)
or commit (`9d77202ce4e`) so readers know where to find it.

## Key Crates and Binaries

- `bins/oneuptime`: unified server, worker, ingest, and `oneuptime` ops CLI
- `bins/oneuptime-home`: standalone marketing website and blog server (`ou-home`)
- `bins/oneuptime-probe`: synthetic and network monitor probe (`ou-probe`)
- `bins/oneuptime-runner`: runbook and code-agent execution runner (`ou-runbook`)
- `bins/oneuptime-agent`: unified host, Kubernetes, and AI daemon agent (`ou-agent`)
- `bins/oneuptime-cli`: end-user OneUptime CLI (`ou-cli`)
- `bins/oneuptime-ingress`: TLS/ACME certificate sync sidecar for `packages/Nginx` (`ou-ingress`)
- `bins/oneuptime-sip-voice-gateway`: SIP voice gateway (`ou-sip-gateway`)
- `schema-ir/`: canonical schema IR (per-model JSON files) consumed by `ou-schema-ir` and `oneuptime generate`

## Verification

From `rust/`:

```bash
cargo fmt --all -- --check
RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo deny check bans licenses sources
cargo nextest run -p <crate> --all-features
```
