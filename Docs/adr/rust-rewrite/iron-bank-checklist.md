# Iron Bank Compatibility Checklist for Rust Images

This checklist tracks parity requirements between the shipped Rust Dockerfiles (`rust/Dockerfile.app`, `packages/Home/Dockerfile`, `rust/Dockerfile.probe`, `rust/Dockerfile.runner`, `rust/Dockerfile.oneuptime-agent`, `rust/Dockerfile.resource-ai-agent`, `rust/Dockerfile.sip-voice-gateway`, and `packages/Nginx/Dockerfile.tpl`) and OneUptime's Iron Bank Hardening pipeline (`IronBank/`, `Tests/Ops/IronBankApp.test.js`, `Tests/Ops/IronBankProjects.test.js`).

## Mandatory Requirements Before Iron Bank Cutover (Phase 8)

- [ ] **Approved Base Image:** Mirror distroless runtime stages onto Registry One UBI9 micro/minimal base images (`registry1.dso.mil/ironbank/redhat/ubi/ubi9-micro:9.x`) inside `IronBank/` without adding shells or package managers to final stages.
- [ ] **Offline / Vendored Build:** Support `cargo vendor` tarball ingestion in `hardening_manifest.yaml` so Iron Bank builds run with zero outbound internet access during `docker build`.
- [ ] **Non-Root UID/GID:** Final runtime stage executes as fixed non-root UID (`1000` / `65532`) with read-only root filesystem support (writable mounts restricted to WAL, blob storage, and `/tmp`).
- [ ] **Zero Compilers or Dev Tools in Final Stage:** Multi-stage build copies only the stripped static/dynamic binary, CA certificates, timezone data (`tzdata`), and runtime assets; no `rustc`, `cargo`, `gcc`, `apk`, or `apt` in the runtime image.
- [ ] **FIPS 140-3 Crypto Readiness:** Use `aws-lc-rs` (with FIPS mode feature toggle) for `rustls` TLS and symmetric/asymmetric crypto where required by federal deployments; keep `ou-crypto` legacy AES-256-CBC decryption strictly scoped to in-place database migration compatibility.
- [ ] **SBOM & License Audit:** `rust/deny.toml` enforces SPDX-compliant licenses (`Apache-2.0`, `MIT`, `BSD-*`, `ISC`, `MPL-2.0`, `Zlib`, `Unicode-3.0`) and fails CI on known RustSec advisories (`cargo deny check`).
- [ ] **Minimal Shared Libraries:**
  - `oneuptime-home`, `oneuptime-probe`, `oneuptime-agent`, `oneuptime-cli`: fully static or minimal glibc/OpenSSL runtime (`<50 MB`).
  - `oneuptime` server: glibc + `ca-certificates` + `tzdata` + OpenSSL (`ou-auth` verifies SAML 2.0 XML-DSig in pure Rust per the amended ADR-004, so no `libxmlsec1` or `libxml2` is linked).
- [ ] **Zero Secrets or Test Assets in Image:** Never copy `Tests/`, `.git/`, `ee/` (in Community builds), or private keys into any build or runtime stage.
