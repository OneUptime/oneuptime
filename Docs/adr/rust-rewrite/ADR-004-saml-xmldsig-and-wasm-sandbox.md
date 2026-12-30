# ADR-004: SAML 2.0 XML-DSig Verification & QuickJS-in-WASM Customer Script Sandbox

- **Status:** Amended (QuickJS-in-WASM implemented as decided; SAML 2.0 XML-DSig implemented in pure Rust inside `ou-auth`, without `xmlsec1`/`libxml2` FFI)
- **Date:** 2026-12-11 (amended 2026-12-28)
- **Tracking:** `#13708` (Parent: `#13707`, Master Epic: `#13706`), `#21828`

## Implementation Update: SAML 2.0 XML-DSig Verification

The `xmlsec1` / `libxml2` FFI crate (`ou-auth-saml`), `SamlVerifier` trait, and `pure-rust-saml` feature flag described in the original decision below were **not** built. Instead, SAML 2.0 XML-DSig verification is implemented directly in pure Rust inside **`rust/crates/ou-auth`** (`src/xml_dsig.rs` and `src/saml.rs`) with `#![forbid(unsafe_code)]`:

- **Why:** Eliminates C `libxml2` / `libxmlsec1` memory-safety vulnerabilities and native shared-library packaging from the distroless `oneuptime` server image and Iron Bank hardening pipeline while keeping full control over strict XML parsing (refusing DTDs, entity expansion, and XXE by construction), Exclusive C14N canonicalization, RSA-SHA256 / RSA-SHA1 / ECDSA signature verification (via audited RustCrypto / OpenSSL primitives), and strict XSW checks (single signed `Response` or `Assertion`, rejecting duplicate/unsigned wrappers, enforcing `InResponseTo`, `NotBefore`, `NotOnOrAfter`, `Audience`, and `Destination`).
- **Verification corpus:** Guarded by unit and integration test suites in `rust/crates/ou-auth/src/xml_dsig.rs`, `src/saml.rs`, `tests/integration/f4_saml_response.rs`, `tests/integration/f4_saml_slo.rs`, `tests/integration/r2_sso_saml_sign_out.rs`, and `tests/integration/r2_sso_slo_request_id.rs` covering XSW variants, XXE/DTD rejection, signed assertions vs. signed responses, SLO signed redirects, certificate rotation, and IdP interoperability cases.
- **QuickJS-in-WASM (`ou-sandbox` + `ou-js-engine`):** Implemented as written below.

The original decision record follows below for historical context.

## Context

Two security-critical boundaries in OneUptime require specialized runtime isolation and cryptographic correctness:

1. **SAML 2.0 XML Digital Signature (XML-DSig) & Canonicalization (C14N):** XML signature wrapping (XSW) attacks, XML External Entity (XXE) injection, exclusive C14N namespace subtleties, and encrypted assertion handling are historically notorious sources of authentication bypasses. Pure-Rust XML-DSig crates are still young and have limited enterprise IdP interoperability audits (Okta, Microsoft Entra ID, PingFederate, ADFS, Google Workspace, JumpCloud).
2. **Customer-Authored JavaScript Execution:** Existing customers run custom JavaScript in **Workflows** (`CustomJavaScriptCode` component) and **Synthetic / Custom Code Monitors** (`CustomCodeMonitor`). Today this runs inside Node's `isolated-vm` (V8 isolates), which carries heavy memory overhead and native C++ ABI fragility across Node upgrades. Existing customer scripts must continue working without requiring customers to rewrite them.

## Decision

1. **SAML 2.0 XML-DSig Verification (`ou-auth-saml`):**

   - Use an **audited `xmlsec1` (libxml2 + OpenSSL/gcrypt) binding** behind a strict `SamlVerifier` trait as the production default verifier, enforcing:
     - Disabled external entity resolution / DTD loading (`XML_PARSE_NONET`, no XXE).
     - Strict schema & XSW defense (verifying the signed element is the exact root `Response` or single expected `Assertion` node, rejecting multiple assertions/unsigned wrappers, enforcing `InResponseTo`, `NotBefore`, `NotOnOrAfter`, `Audience`, and `Destination`).
   - Keep a feature-gated pure-Rust verifier path (`pure-rust-saml`) behind the same `SamlVerifier` trait so OneUptime can migrate to an audited pure-Rust verifier once it passes our full IdP interoperability and XSW regression corpus.
   - Document `libxml2` / `xmlsec1` shared library inclusion in distroless and Iron Bank container builds (only ~3–4 MB added to the core server image; not linked into `oneuptime-home`, `oneuptime-probe`, `oneuptime-agent`, or `oneuptime-cli`).

2. **Customer JS Sandbox (`ou-sandbox`):**
   - Run customer JavaScript inside **QuickJS compiled to WebAssembly executing under `wasmtime`** (replacing `isolated-vm`).
   - Enforce deterministic resource ceilings via `wasmtime`:
     - **CPU / infinite-loop cap:** fuel metering + epoch interruption timers (`wall_timeout_ms`).
     - **Memory cap:** a hard limit of 128 MB per invocation, as Node's `isolated-vm` had and as the guides to monitors and runbooks say, with zero shared heap across tenants.
     - **Network isolation:** zero direct WASI socket access; outbound HTTP is exposed strictly through a host callback routed through `ou-http-kit` (SSRF-guarded, DNS-pinned, redirect-blocked, response-capped) matching `VMHttpBridge.ts`.
     - **Zero filesystem / env / process access:** pure compute + explicitly bridged OneUptime helper APIs (`console.log` capture, `axios`/`http` bridge, `crypto` helpers).
   - How it is built (`ou-js-engine`):
     - `engine/build.sh` compiles QuickJS-ng at a pinned commit, `engine/quickjs.patch` and `engine/c/` with a pinned `wasi-sdk` into `engine/engine.wasm`, which is checked in, so nobody else needs a C compiler. CI builds it again whenever it changes and compares the two byte by byte.
     - The patch and `engine/c/` give errors V8's words with the names of the script, and make everything that nests too deep an error the script can catch.
     - `wasmtime`'s epoch interruption ends a script when its time is over, wherever it is. The engine counts its own steps as fuel, for a caller that wants a limit on them; the default is the time alone.
     - What the engine asks of the host (time zones and languages, `axios`, `crypto`, timers, the log) goes through one function with bytes in and bytes out.
     - `Temporal`, `WebAssembly`, `Atomics` and modules are left out on purpose.

## Consequences

### Positive

- Eliminates XML-DSig/C14N compatibility surprises across enterprise SAML IdPs while defending rigorously against XSW and XXE.
- Gives every customer JS execution a fresh, memory-capped, fuel-metered WebAssembly sandbox with sub-millisecond cold start (pre-compiled `wasmtime::Module` snapshot), eliminating `isolated-vm` C++ ABI breakage and V8 heap bloat.
- Preserves 100% backward compatibility with existing customer JavaScript in Workflows and `CustomCodeMonitor`.

### Trade-Offs

- Core `oneuptime` server image requires `libxmlsec1` / `libxml2` system packages (kept out of Home, Probe, Agent, and CLI static binaries).
- QuickJS supports ES2023 JavaScript (not full Node.js stdlib modules like `fs`/`child_process`, which `isolated-vm` already prohibited); any bridged helper functions (`fetch`, `http`, `Buffer`, `crypto`, `console`) must be explicitly exposed via host bindings and covered by parity tests.

## Rollback & Escape Hatch

- **SAML Verifier Escape Hatch:** The `SamlVerifier` trait isolates `xmlsec1` FFI behind a single crate boundary. Switching to an audited pure-Rust verifier (or isolating SAML verification into an optional subprocess if a CVE impacts `libxmlsec1`) requires zero changes in `ou-identity` or SSO routes.
- **JS Sandbox Escape Hatch:** Customers requiring full browser/Playwright/Node execution continue to use the isolated optional `oneuptime-browser-runner` sidecar (`#13724`). Because `ou-sandbox` exposes a narrow `ScriptExecutor` trait, the underlying engine can also be swapped or updated independently of Workflow/Probe code.
