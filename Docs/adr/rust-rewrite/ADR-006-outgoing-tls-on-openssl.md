# ADR-006: OpenSSL for the TLS Connections the Server and the Probe Open to Others

- **Status:** Accepted
- **Date:** 2026-12-24
- **Tracking:** `#17370`, `#17371`, `#18645` (Parent: `#13707`, Master Epic: `#13706`)

## Context

The first Rust server made every outgoing TLS connection with `rustls`. Node made them with OpenSSL, and people relied on what OpenSSL takes:

- **Servers.** `rustls` has no RSA key exchange, no cipher in CBC mode and no Diffie-Hellman group of a server's own. Older mail servers, appliances and Windows servers speak nothing else, so mail stopped going out and healthy sites showed as offline.
- **Certificates.** `rustls` reads no certificate of X.509 version 1, no Common Name, and takes no certificate that is itself in the list of trusted ones. These are what `openssl` makes by default, and what people run in front of PostgreSQL, Valkey and ClickHouse, so a server did not start after the upgrade.

Neither can be set in `rustls`. A second attempt after a failed handshake would mean two sets of rules, and code of our own that judges certificates.

## Decision

1. **The server, the probe, the Runner, the ingress' own calls, the SIP gateway and the home page open TLS connections with OpenSSL**, through the crate `rust/crates/ou-tls`. It sets Node 26's level in one place: TLS 1.2 and 1.3, Node's ciphers and key exchanges, security level 2, OpenSSL's own check of certificates, and Node's rules for the host a certificate names, with Node's codes and OpenSSL's words.
2. **Libraries that open their own connections use the same code.** `reqwest`, `sqlx`, `fred` and `tiberius` know the crate `native-tls`. `[patch.crates-io]` puts `rust/crates/native-tls` in its place, which hands every connection to `ou-tls`. A client nobody thought of is at the same level. `rust/crates/hyper-tls` stands in for another crate in the same way: through it `reqwest` opens its connections, and it tries a server's addresses as `rust/crates/ou-connect` does for every other connection. An authority a person names for one server (`DATABASE_SSL_CA`) is trusted alone, as Node's `ca` was, also where a library can only add one.
3. **OpenSSL is built into the programs** (`openssl-src`), not taken from the image. The level needs OpenSSL 3.5 or newer, the base images have 3.0, and an image that is not rebuilt would hold its fixes back. Tests, CI and every image, on both architectures, have the same one.
4. **`rustls` stays** for incoming TLS (ADR-001) and for the programs people install on their own machines, the agent and the CLI: they are built for Windows, macOS and FreeBSD too. These two open their connections through `rust/crates/ou-rustls`. It has the interface of `ou-tls` and takes the certificates Node took: one that is itself trusted, one of X.509 version 1, and one whose name stands in the Common Name alone. `rustls` and `webpki` check every signature. It offers a MySQL the key exchange DHE as well, in the group MySQL 5.7 has: Oracle builds that version without elliptic curves, and `rustls` knows no other key exchange. What else is decided there is ours, and its tests ask `ou-tls` about the same servers.

## Consequences

### Positive

- What Node reached and took is reached and taken again, and what it refused stays refused: a wrong authority, a wrong name, an expired certificate, TLS 1.0 and 1.1, weak keys.
- Whether a certificate is good is judged by OpenSSL alone. The one rule of ours is which hosts a name stands for (`*.example.com`). Node had its own for that as well, and ours was compared with it on 290,000 pairs of a name and a host: it takes nothing Node refused.

### Trade-Offs

- C code reads what servers send. The crates that call it forbid `unsafe` themselves.
- Customers give private keys as well, and nothing ends what OpenSSL computes for one. `ou-tls` takes RSA keys of up to 8192 bits, of up to 4096 if they are encrypted, and a passphrase that goes through up to a million rounds of hashing.
- **OpenSSL's security releases are ours to take**: `cargo update -p openssl-src` in `rust/`, the same version in `ee/Rust/Cargo.lock`, then a release. A higher number of the crate is not always the newer fix: 400.0.3 holds OpenSSL 4.0.4 with the fixes of 1 December 2026, and 400.1.0 holds 4.1.0 without them. A test in `ou-tls` names the oldest versions that may be used.
- OpenSSL 4.0 is supported until 14 May 2027, 4.1 until 23 November 2027. The version moves on before then.
- The agent and the CLI reach no server that speaks only what `rustls` does not know: RSA key exchange, ciphers in CBC mode, a Diffie-Hellman group of its own.
- A build needs Perl, `make` and a C compiler, which every builder image has.
- The OpenSSL built in has no FIPS 140 module, as Node's had none (`hardening.md` says so). A validated one would have to be built and loaded beside it, for these connections as well as for `rustls`.

## Rollback & Escape Hatch

- `ou-http-kit` keeps its client on `rustls` for the agent and the CLI. Without its feature `openssl`, a program is back on `rustls`.
