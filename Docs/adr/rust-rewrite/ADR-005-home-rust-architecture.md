# ADR-005: Marketing Site & Blog (`packages/Home` → `ou-home` / `oneuptime-home`) Architecture

- **Status:** Implemented (`ou-home` / `oneuptime-home` directly owns `rust/crates/ou-home/templates/**/*.html.j2` and its embedded JSON catalogs; the one-time EJS/data conversion scripts are retired)
- **Date:** 2026-12-11 (updated 2026-12-28)
- **Tracking:** `#13708`, `#13770` (Parent: `#13707`, Master Epic: `#13706`), `#21828`

## Implementation Update

The migration to `ou-home` and `oneuptime-home` (`packages/Home/Dockerfile`) is complete:

- `rust/crates/ou-home/templates/**/*.html.j2` is now the single source of truth for the website templates, edited directly rather than regenerated from EJS.
- The one-time extraction/conversion scripts (`ExtractHomeData.ts`, which has been removed, and `ConvertEjsToMinijinja.js`, which would overwrite post-migration template fixes if re-run) are retired.

The original decision record follows below.

## Context

`packages/Home` serves `oneuptime.com` (294 `.ejs` templates plus `AnalyticsConsent.ejs`, 41 product pages, 29 competitor comparisons, 43 OpenTelemetry integration guides, 12 air-gapped topic pages, 29 legal pages, books EPUB reader API, blog Markdown & git-history engine, dynamic XML sitemaps, RSS feeds, `/llms.txt` & Markdown AI discovery, `.well-known/*`, and the reseller inquiry API). It connects to **zero databases and zero caches**, making it the ideal first production Rust pilot (Phase 1, `#13770`).

Two architectural decisions govern Phase 1:

1. **Template engine:** `minijinja` vs. `askama` for migrating the 295 EJS templates.
2. **Binary packaging:** standalone `oneuptime-home` binary vs. `oneuptime --role=home`.

## Decision

1. **Template Engine — `minijinja` (over `askama`):**
   - `packages/Home/Views` relies heavily on dynamic partial dispatch (`include('./icons/' + icon)`, `include('./home-mocks/' + card.mock)`), nested scoped partial rendering (`include('./Partials/home-mocks/mock-openshift', { kubernetesIcon: include(...) })`), and optional per-include local variable overrides across 295 templates.
   - `askama` requires statically known template paths and explicit Rust struct definitions per template, which causes combinatorial monomorphization and slow rebuild times across ~300 templates and cannot natively express dynamic partial names without hand-written match dispatchers.
   - `minijinja` compiles all 295 templates cleanly at startup (enforcing boot-time validation with zero missing partials), supports dynamic includes and custom `include_partial(path, overrides)` scoped helpers cleanly, keeps incremental compile times under 3 seconds, and renders pages in sub-millisecond time (`<5 ms` SSR p99).
2. **Packaging — Shared Library Crate `crates/ou-home` Exposed Through Both Entrypoints:**
   - All marketing, blog, books, SEO, AI discovery, sitemap, RSS, and reseller-inquiry code lives in `crates/ou-home`.
   - **`bins/oneuptime-home`** is a dedicated ultra-lean standalone binary (`<50 MB` distroless image, `<30 MB` idle RSS) deployed to `oneuptime.com` with zero Postgres/ClickHouse/Valkey/SAML dependencies linked in.
   - **`bins/oneuptime --role=home`** (and `APP_ROLE=home`) also wires `ou-home` so single-binary self-hosted or all-in-one deployments can serve Home without maintaining separate logic.
3. **Structured Catalog Extraction:**
   - Structured marketing catalogs (29 competitor matrices, 43 OpenTelemetry framework guides + verification metadata, 70+ SEO descriptors, 12 air-gapped topics, claims, pricing, reviews, OSS friends, resellers, databases, queues, cloud marketplaces, provider SVG marks) are extracted deterministically from `packages/Home/Utils/*` via `Scripts/RustCodegen/ExtractHomeData.ts` into embedded JSON datasets consumed by strongly-typed Rust structs in `ou-home`, guaranteeing 100% content parity with zero manual transcription drift.
   - All 295 EJS templates are converted via `Scripts/RustCodegen/ConvertEjsToMinijinja.ts` into `rust/crates/ou-home/templates/**/*.html.j2` and validated at startup and against Node EJS HTML parity snapshots.

## Consequences

### Positive

- Proves the Rust workspace, `axum`, `minijinja`, `pulldown-cmark`, `tower-http`, CI caching, and `<50 MB` distroless image pipeline in production on `oneuptime.com` with zero database blast radius.
- Delivers `<5 ms` SSR p99 latency and `<30 MB` idle RSS (down from a ~512 MiB Node.js pod).
- Zero Node.js runtime dependency for `oneuptime-home`.

### Trade-Offs

- Template type errors that `askama` catches at compile time are caught at `ou-home` boot validation and automated template-render tests (which render every route and verify zero template errors).
- Until Phase 8 removes `packages/Home`, `Scripts/RustCodegen/ExtractHomeData.ts` and `ConvertEjsToMinijinja.ts` keep Rust templates and catalogs synchronized with any upstream marketing edits.

## Rollback & Escape Hatch

- **Instant Traffic Rollback:** `oneuptime-home` exposes the exact same port (`1444`), health probes (`/status/live`, `/status/ready`), routes, and static asset URLs as `packages/Home`. Rolling back `oneuptime.com` to the legacy Node `packages/Home` image is a single Helm image tag revert with zero database or state migration.
- **Standalone vs. Unified Binary:** Because `ou-home` is a pure library crate, deploying `oneuptime-home` or `oneuptime --role=home` requires no code changes.
