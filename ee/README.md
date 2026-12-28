# OneUptime Enterprise Edition (`ee/`)

This directory holds the OneUptime Enterprise Edition: the code that the
Enterprise image adds on top of the Community Edition. Everything else in the
repository is the Community Edition.

## License

Everything in `ee/` is licensed under the
[OneUptime Enterprise License](./LICENSE), **not** under the Apache License 2.0
that covers the rest of the repository:

- You may copy and modify this code for development and testing without a
  subscription.
- Running it in production requires agreeing to the
  [OneUptime Terms of Service](https://oneuptime.com/legal/terms) (or another
  agreement with OneUptime) and a valid OneUptime Enterprise license for the
  correct number of user seats.
- You may modify it and publish patches, but modifications and patches to
  `ee/` belong to OneUptime and may only be used with a valid Enterprise
  license.
- Otherwise, you may not copy, merge, publish, distribute, sublicense or sell
  the code in `ee/`.
- Third-party components keep their own licenses.

Content outside `ee/` stays Apache-2.0. The preamble of the root
[`LICENSE`](../LICENSE) file sets out this split: `ee/` is under `ee/LICENSE`,
third-party components keep their own licenses, and everything else is under
the Apache License 2.0, whose unmodified text follows the preamble. The root
[`NOTICE`](../NOTICE) file repeats the split. Contributions to `ee/` are
covered in [CONTRIBUTING](../.github/CONTRIBUTING.md#licensing-of-contributions).

## What lives here

| Path | What it is |
| --- | --- |
| `Rust/ou-ee/src/server.rs` | The Rust Enterprise server module (`ou-ee` crate), assembled from the enterprise areas below and wired into the Enterprise `oneuptime` server build (`ee/Rust/Cargo.toml`). |
| `Rust/ou-ee/src/scim.rs`, `pg_scim.rs`, `scim_routes.rs`, `scim_people.rs`, `scim_log.rs` | SCIM provisioning for projects and status pages. Route paths match the historical endpoints customer identity providers configure, and every route checks the active SCIM license entitlement. Single sign-on (SAML, OIDC, global SSO and "Require SSO to sign in") is not here: it is core, Apache-2.0, in `rust/crates/ou-auth`, and served in every edition. |
| `Rust/ou-ee/src/team_compliance.rs` | Team compliance settings and the compliance status route. |
| `Rust/ou-ee/src/governance.rs`, `pg_governance/` | Audit-log recording (model changes and user sessions), white-labelling entitlement and branding settings, custom roles enforcement helpers, IP allowlist management, and session length rules (`session_length.rs`, `session_length_change.rs`). See [White-labelling](#white-labelling). |
| `Rust/ou-ee/src/audit_export.rs`, `audit_export/` | Audit log export: scheduled exporter sending enabled project and instance exports since their cursor to S3/S3-compatible storage, Google Cloud Storage, Azure Blob Storage, webhooks, or syslog, plus destination test routes. The `AuditLogExport` model and destination catalog (`packages/Common/Types/AuditLog/Export/`) stay in core. |
| `Rust/ou-ee/src/license.rs`, `license/`, `pg_license.rs`, `pg_license/` | The license client and license server: Ed25519 JWS token verification (`PRODUCTION_LICENSE_KEY_ID` and trusted signing keys), license snapshots, activation, refresh, seat accounting, marketplace license classification, and the license server mounted when billing is enabled. |
| `Rust/ou-ee/src/admin_health.rs`, `admin_health_clickhouse.rs`, `admin_query_console.rs` | The live OneUptime Health dashboards (overview, queues, Valkey, logs, ClickHouse cluster, telemetry ingestion, Postgres cluster and activity) and the query console. Core keeps the every-edition routes and returns 402 for enterprise paths when unlicensed. |
| `Rust/ou-ee/src/marketplace.rs`, `marketplace_api.rs`, `pg_marketplace.rs`, `pg_marketplace/`, `marketplace_clients/` | Self-hosted and cloud marketplace billing and usage reporting (AWS, Azure, Google Cloud, and Vercel marketplaces), along with `cloud_marketplace_*.rs` and `vercel_marketplace_*.rs`. See [OneUptime Cloud billing](#oneuptime-cloud-billing) and [Cloud marketplace installations](#cloud-marketplace-installations). |
| `Rust/ou-ee/src/workers.rs`, `instance_health.rs`, `custom_channel_rules.rs` | Enterprise scheduled jobs (PostgreSQL and Valkey health evaluation, session expiry, audit export, license sync, usage reports, and custom notification channel rule wiring). |
| `Rust/ou-ee/src/backup_*.rs`, `restore_*.rs` | Enterprise managed backup scheduling, storage destinations, restore previews, restore runners, and restore drills. |
| `Rust/ou-ee/src/help_and_support.rs` | Help and Support customisation (`EnterpriseFeature::HelpAndSupport`): cached provider, first-boot seeding from `HELP_AND_SUPPORT_*`, and `/global-config/help-and-support` routes. Core returns OneUptime defaults on Community Edition or when unlicensed. |
| `Rust/ou-ee/src/billing.rs`, `pg_billing.rs`, `pg_billing/`, `stripe_*.rs`, `watched_table_billing.rs`, `self_hosted_billing.rs` | OneUptime Cloud card billing: Stripe client, webhook handlers, subscription reconciliation, watched-table billing, and metered telemetry usage reporting. Only active when billing is enabled. |
| `Dashboard/`, `AdminDashboard/` | The Enterprise UI plugins for the two frontends, each assembled from per-area `Plugins.ts(x)` files. `Dashboard/TelemetryRetention/` holds the retention override cards; `Dashboard/Identity/` holds the SCIM screens, license banner, and **Reset Bearer Token** action; `Dashboard/AuditLogs/` and `Dashboard/AuditLogExport/` hold audit log screens and export settings (shared with `AdminDashboard/AuditLogExport/`); `Dashboard/CustomRoles/` holds custom role screens; `Dashboard/IpAllowlists/` holds the shared IP allowlist card; `Dashboard/StatusPageAccessControls/` and `Dashboard/StatusPageBranding/` hold status page access and branding controls; `Dashboard/EnterpriseSettings/` holds the license notice. `AdminDashboard/License/LicenseDetails.tsx` is shared with the Dashboard; `AdminDashboard/WhiteLabel/`, `AdminDashboard/HelpAndSupport/`, and `AdminDashboard/CustomChannels/` hold Enterprise Admin Settings screens. |
| `ee/Tests/UI/` | The Enterprise UI Jest test suite (`ee/jest.config.js`). |

Models, migrations, CRUD services, the audit-log table, the license columns
and every enforcement site stay in core (Apache-2.0). That includes the
retention overrides, custom roles, IP allowlists, and status page access
controls: their tables and columns stay in core, core enforces what is set in
every edition, and core gates enterprise writes through `rust/crates/ou-app/src/licensing/edition_gate.rs`.
`ee/` holds behaviour, not schema, so switching editions never needs a migration.

## How core finds `ee/`

Core never imports `ee/`. `ee/` UI code imports core only through the package
specifiers `Common/...`, `@oneuptime/dashboard/...`, and
`@oneuptime/admin-dashboard/...`, never through `../packages/...` paths.
An eslint rule and `packages/App/Tests/EnterpriseImportGuard.test.ts` enforce
the boundary in both directions. In Rust, `ee/Rust` is its own Cargo workspace
that depends on `rust/crates/*` by path, while `rust/` never depends on `ee/Rust`.

### Server: Rust edition wiring

The Rust server reads `ONEUPTIME_EDITION` in `rust/crates/ou-app/src/edition.rs`
at boot:

| Value | Behaviour |
| --- | --- |
| `auto` (default) | Enable Enterprise features when built with `ou-ee`, otherwise run the Community Edition. |
| `community` | Run as Community Edition even in an Enterprise build. |
| `enterprise` | Require `ou-ee` to be linked and active; stop boot if Enterprise Edition is absent. The Enterprise image sets this, so a broken image can never run silently as the Community Edition. |

Failure policy: a broken build or misconfigured edition fails fast (the process
exits). That covers an unknown `ONEUPTIME_EDITION`, `ONEUPTIME_EDITION=enterprise`
without `ou-ee`, `IS_ENTERPRISE_EDITION=true` on a Community image, and billing
without Enterprise Edition (unless `ALLOW_BILLING_WITHOUT_ENTERPRISE=true` is set
for local development). Runtime problems such as an initial license refresh
timeout are logged without taking core monitoring down.

Database migrations run with Community Edition defaults and record no audit-log rows.

### Frontends: the plugins

The Dashboard and the Admin Dashboard each import their Enterprise UI through
one bare specifier, from one file (`src/Enterprise/Plugins.ts`):

| Frontend | Specifier | Resolves to |
| --- | --- | --- |
| Dashboard | `@oneuptime/ee-dashboard` | `ee/Dashboard/Index.tsx` |
| Admin Dashboard | `@oneuptime/ee-admin-dashboard` | `ee/AdminDashboard/Index.tsx` |

`packages/Common/UI/esbuild-enterprise.js` decides what the specifier means
for each build, using the same `ONEUPTIME_EDITION` and `ONEUPTIME_EE_DIR`
settings as the server:

- **Enterprise:** when `ee/<Frontend>/Index.tsx` exists (in the repository or
  in the image) and `ONEUPTIME_EDITION` is not `community`.
- **Community:** the frontend's own empty stub, `src/Enterprise/CommunityPlugins.ts`.
  Type-checking and jest always use this stub.
- **Build error:** `ONEUPTIME_EDITION=enterprise` and the plugin file is missing.

Each plugin exports a sentinel string (`ONEUPTIME_EE_DASHBOARD_PLUGIN_v1`,
`ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1`). The Enterprise image build fails when
it is missing from the bundle, and the Community build fails when it is present.
Core reads plugins only inside render or function bodies, through
`getDashboardPlugins()` / `getAdminDashboardPlugins()`. Reading them at module
load creates an import cycle that crashes the Enterprise bundle.

## Which check to use: loaded, active or available

The Enterprise licensing layer (`rust/crates/ou-app/src/edition.rs` and
`ee/Rust/ou-ee/src/license.rs`) answers three different questions:

- **Loaded:** is the Enterprise module compiled and active in this process? It
  says nothing about the license. It decides which enterprise routers and jobs
  exist and which edition operators are told they run.
- **Active:** does the feature's runtime behaviour run right now? This governs
  SCIM provisioning and SCIM Push Groups team locks (`SCIM`), audit-log
  recording (`AuditLogs`), telemetry retention overrides (`TelemetryRetention`),
  hiding "Powered by OneUptime" (`StatusPageBranding`), custom notification
  channels (`CustomNotificationChannels`), and custom Help and Support links and
  copy (`HelpAndSupport`).
- **Available:** may enterprise configuration be created or changed now? This
  governs enterprise configuration writes (including tighten-only updates such
  as SCIM bearer-token rotation), the enterprise admin Health dashboards, and
  the query console. It fails closed.

Single sign-on asks none of these questions. SAML and OIDC sign-in (projects,
status pages, the whole instance and the mobile flows), the provider listings
and "Require SSO to sign in" (project, instance-wide and status page) are core
in `rust/crates/ou-auth`, so they behave the same in every edition and every
license state.

With billing on (OneUptime Cloud) both license questions answer yes whenever
Enterprise Edition is active, and plan tiers gate the features. Self-hosted, a
feature is active and available while the license covers it: valid, in the
30-day grace period after it expired, or, with no license at all, inside the
14-day trial. The two lengths are `ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS` and
`ENTERPRISE_LICENSE_TRIAL_PERIOD_IN_DAYS`
(`packages/Common/Types/EnterpriseLicense/EnterpriseLicensePeriods.ts`).

### When the license lapses

A self-hosted license has lapsed for a feature when the trial is over and no
license is installed, when the license expired more than 30 days ago, when it
is invalid, or when its feature list leaves the feature out. Then:

- **SCIM stops.** Every SCIM endpoint (project and status page) answers 403
  with a SCIM error body naming the lapsed license, and the SCIM Push Groups
  team locks relax so teams can be managed in OneUptime.
- **Audit logging stops recording, and audit log export stops sending.**
  Each export keeps its place and carries on from it once a license that
  includes audit logs is active.
- **Retention overrides stop applying.** New telemetry gets the project's
  default retention; rows already written keep theirs.
- **Status pages show "Powered by OneUptime" again**, whatever their switch
  says. The switch is kept, so the line goes again with a license.
- **Custom channels stop.** Nothing is sent to a custom notification
  channel, and none is offered or counted (readiness, the fallback). The
  channels and the on-call rules that use them are kept.
- **Help and Support returns to OneUptime's defaults.** Every link, address,
  feedback destination, mobile app prompt and sign-in message reverts to
  OneUptime's default, and `POST /api/global-config/help-and-support` answers
  402. Saved settings are kept and apply again as soon as a license is
  activated.
- Enterprise configuration becomes read-only. For retention overrides, custom
  roles, IP allowlists, and status page access controls, writes setting an
  enterprise column are refused while clearing it remains allowed, and existing
  settings keep applying. The Health dashboards and team compliance keep their
  own rules.

Single sign-on is not affected: its routes have no license gate, and "Require
SSO to sign in" stays enforced whatever the license state.

Nothing is deleted or changed. When a license is activated, everything resumes
without a restart. Each process reads the license once a minute
(`rust/crates/ou-app/src/licensing/watch.rs`) and logs a warning once when
features stop and an info line when they resume, with the projects whose SCIM
team locks are lifted or enforced again.

An **unknown** license state never stops SCIM or audit logging or relaxes the
SCIM team locks: before the first license snapshot has loaded, or when reading
the cached snapshot fails, runtime enforcement stays active and logs a warning
once per process, while configuration writes fail closed.

A license names the features it entitles with the `EnterpriseFeature` values
(`packages/Common/Types/EnterpriseLicense/EnterpriseFeature.ts`), or `*` for all
of them. `sso` is retired (`RETIRED_ENTERPRISE_FEATURE_VALUES`): single sign-on
moved to core, and a license that still lists `sso` parses as before, but the
name grants nothing and must never name another feature. The license server
(`ee/Rust/ou-ee/src/pg_license.rs`) keeps issuing `*`, because releases up to
14.0.10 gate single sign-on on the `sso` claim (or `*`); a narrower feature list
must keep `sso` while those releases are supported.

## Working on `ee/`

### Rust (`ee/Rust/`)

`ee/Rust/` holds the Enterprise server crate (`ou-ee`), under `ee/LICENSE` like
the rest of `ee/`. It is a Cargo workspace of its own with its own `Cargo.lock`
and `deny.toml`, and depends on `rust/crates/*` by path. Nothing in `rust/`
depends on `ee/Rust/`, so a Community Edition build of `rust/` never needs `ee/`.

```bash
cd ee/Rust
cargo fmt --all -- --check
RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo deny check bans licenses sources
cargo nextest run --workspace   # with the OU_TEST_* datastores rust/crates/ou-testkit reads
```

The `ee-lint` and `ee-test` jobs of `.github/workflows/rust.yml` run these,
and hold `ou-ee` to full line coverage.

### Frontend UI plugins (`ee/Dashboard/`, `ee/AdminDashboard/`)

`ee/` has its own `package.json`, on the same jest major as `packages/Common`
(29 today). It links `packages/Common` and `packages/App` with `file:`
dependencies, so install those packages first:

```bash
cd ee
npm ci --ignore-scripts   # always --ignore-scripts: it would otherwise run the linked packages' lifecycle scripts
npm test                  # runs the UI Jest project in ee/jest.config.js
npm run compile           # tsc for Dashboard and Admin Dashboard Enterprise UI
```

- `npm run compile` type-checks `ee/Dashboard/tsconfig.json`,
  `ee/AdminDashboard/tsconfig.json`, and `ee/Tests/UI/tsconfig.json`, which take
  their types from the Dashboard and Admin Dashboard frontend installs
  (install those frontends too before compiling).
- Run one UI test file with
  `node node_modules/.bin/jest Tests/UI/<path>` from `ee/`. Never use the
  repository root's jest 30.
- Every test gets Common's test timeout (60 seconds), set at the top level of
  `ee/jest.config.js`, along with `workerIdleMemoryLimit`.
- Core CI jobs run with `ee/` deleted, so core tests must never depend on it.
  Tests for UI plugins in `ee/` live in `ee/Tests/UI/`.
- Core guards that scan the repository run with `ee/` present in
  `.github/workflows/test.ee.yaml` (`Tests/Ops/EnterpriseEditionBuild.test.js`
  verifies guard steps never block ee's own tests).

### Running the Enterprise Edition from a checkout

Build and run the Enterprise binary from `ee/Rust/` (or set
`ONEUPTIME_EDITION=enterprise` when building images). Set
`ONEUPTIME_EDITION=community` to run as the Community Edition.
`ONEUPTIME_EE_DIR=/path/to/ee` points frontend builds at another `ee/` directory.

An unlicensed Enterprise install gets a 14-day trial, counted from the first
time it ran the Enterprise Edition (`GlobalConfig.enterpriseEditionFirstSeenAt`).
After that, enterprise configuration becomes read-only and SCIM and audit
logging stop until a license is activated (see
[When the license lapses](#when-the-license-lapses)). The trial is for
evaluation. Production use needs a subscription.

### End-to-end CI for the Enterprise stack

Three CI jobs boot a whole stack from `docker-compose.yml` with published
images, and only one of them is the self-hosted Enterprise Edition:

| job (`test-release.yaml` on main, `release.yml` on a release) | App tag | billing | what it is |
| --- | --- | --- | --- |
| `test-e2e-{test,release}-saas` | `enterprise-<version>` | on | OneUptime Cloud. Plan tiers gate features instead of a self-hosted license. |
| `test-e2e-{test,release}-self-hosted` | `<version>` | off | Community Edition. No `ee/` in the image at all, so every enterprise route (SCIM included) 404s, while the single sign-on routes, which are core, answer as on every other stack. |
| `test-e2e-{test,release}-enterprise` | `enterprise-<version>` | off | Self-hosted Enterprise. The **license** decides whether SCIM and audit logging run. |

The enterprise job runs the suite twice against one booted stack:

- **Phase A, licensed** (`npm run test-enterprise-licensed`). A fresh Enterprise
  install is inside its unlicensed trial, so everything is on. This proves the
  identity routes answer through nginx, the shipped UI bundles carry the ee
  plugins so the dashboard renders the SCIM and audit-log screens instead of
  the upsell, and the audit recorder writes real rows to ClickHouse.
- **Phase B, lapsed** (`npm run test-enterprise-lapsed`). Same stack, same data,
  lapsed license: the SCIM gates refuse with 403 rather than 404 — the routes
  are still mounted, which is what tells "no `ee/`" apart from "`ee/` with a
  dead license" — while the single sign-on routes answer exactly as in phase A,
  enterprise configuration becomes read-only, and password sign-in still
  works.

Between the phases the job makes the license lapse. There is deliberately **no
test hook, env var or API** for faking a license state: a switch that could say
"pretend this install is licensed" is a switch an unlicensed install could flip.
So the job reaches the lapsed state the way a real install does, by letting the
trial run out — it backdates `GlobalConfig.enterpriseEditionFirstSeenAt` with
`psql` inside the compose `postgres` service. That is stable because
`ee/Rust/ou-ee/src/pg_license.rs` stamps the column **only when it is missing**,
so a backdated value is never overwritten. The job then polls
`GET /api/global-config/license` until it reports `status: "missing"` and
`licenseValid: false` before starting phase B.

`Tests/Ops/ReleaseImageEditionChecks.test.js` pins that shape — both phases, in
order, with the expiry step between them and the poll after it — and
`Tests/Ops/EnterpriseEditionBuild.test.js` pins that these jobs stay on an
enterprise tag with billing off. A phase that quietly stopped running would
otherwise leave the job green.

## The license-signing key ceremony

Licenses are compact JWS tokens signed with Ed25519
(`ee/Rust/ou-ee/src/license.rs`). An install trusts only the public keys
compiled into its own build (`PRODUCTION_LICENSE_KEY_ID` and trusted keys in
`ee/Rust/ou-ee/src/license.rs`).

**Step 1 of the ceremony has shipped:** the list holds the OneUptime Cloud
signing key (`kid` `vvbOO2N2qmM6A7D1L5NK7NHaAEauC42jGJcqO6mdLmM`), so a release
built from this commit onwards can verify a license signed with it. Licenses
issued before the matching private key is set on oneuptime.com still classify as
"unverified" and are accepted only because legacy acceptance is on (next
section).

The steps, in this order (1 and 2 are done; 3 and 4 are the deploy):

1. **Generate the key pair** on a trusted machine, writing the Ed25519 PKCS#8
   private key outside the repository (mode `0600`; never inside `ee/` or the
   repository checkout, since `ee/` is copied into Enterprise builds) and derive
   its RFC 7638 JWK thumbprint (`kid`).
2. **Add the public key** to `ee/Rust/ou-ee/src/license.rs`, merge it and
   publish a release. `ou-ee`'s license tests verify every trusted key parses as
   Ed25519 and has `kid` equal to its thumbprint.
3. **Deploy that release to oneuptime.com.**
4. **Set `ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY`** on oneuptime.com: on the
   app deployment only, from a secret. The value can be a PEM, a PEM with
   literal `\n` escapes, or base64. The license server reads it at boot and
   signs with EdDSA only when the derived key id is in its own build's trusted
   keys.

The order matters. Installs verify licenses offline against the keys in their
own build, so a key must ship in a release before anything is signed with it.
Installs refuse to replace a stored license with one that classifies worse
("never downgrade"), and the license server refuses to sign with a key its own
build does not trust. Together these keep a mistake in the ceremony from
switching off enterprise features on customer installs.

To rotate a key, add the new key next to the old one, and remove a key only
once no supported release trusts that key alone.

## Sunsetting unverified legacy licenses

`ACCEPT_UNVERIFIED_LEGACY_LICENSES` (read by `ee/Rust/ou-ee/src/license.rs`)
controls whether legacy HS256 licenses and tokens signed by a key this build
does not trust are accepted as "unverified", with their expiry and seat limit
taken from the stored license columns and the same 30-day grace period.

Turn it off only in a separate, announced release, after:

1. a release that trusts the production signing key has shipped, and
   oneuptime.com signs with it;
2. enough time has passed for online installs to pick up signed tokens through
   the daily license sync or a refresh, and every supported release trusts the
   key;
3. the date is published in the upgrade notes, with guidance for offline
   installs, which need a new signed token.

Once it is off, an unverified license classifies as invalid, with no grace
period. On any install still holding one, enterprise configuration becomes
read-only and SCIM and audit logging stop (see
[When the license lapses](#when-the-license-lapses)) until a signed license is
activated. The upgrade notes must say so.

## oneuptime.com must run the Enterprise image

OneUptime Cloud (`BILLING_ENABLED=true`) must run the Enterprise image.

- The Community image has no SCIM or audit logging, and no license server, so
  every self-hosted activation would fail.
- The boot therefore refuses billing without Enterprise Edition.
  `ALLOW_BILLING_WITHOUT_ENTERPRISE=true` overrides this, but only for local
  development.
- The SaaS end-to-end jobs run the `enterprise-<version>` tag for the same
  reason.
- With billing on, the license server routes (`/api/enterprise-license/...`)
  are mounted, and plan checks (not the license) gate enterprise features.
- OneUptime Cloud's own billing is in `ee/` as well (next section): a billing
  process without `ee/` has no Stripe client, no marketplace routes, and no
  billing jobs.

## OneUptime Cloud billing

OneUptime Cloud (`BILLING_ENABLED=true`) bills its customers from `ee/`. None
of it is in the Community image, and with billing off the Enterprise Edition
switches all of it off: no route, no job, no Stripe client.

| Path | What it is |
| --- | --- |
| `Rust/ou-ee/src/billing.rs`, `pg_billing.rs`, `pg_billing/`, `stripe_*.rs`, `watched_table_billing.rs` | The Stripe client, webhooks, subscription status reconciliation, plan name sync, seat counts, overdue notices, watched-table billing, and metered telemetry usage reporting. |
| `Rust/ou-ee/src/cloud_marketplace_*.rs`, `vercel_marketplace_*.rs`, `marketplace_clients/` | OneUptime Cloud sold on AWS Marketplace, Microsoft Marketplace, and Vercel Marketplace (Google Cloud Marketplace integration is built but not listed): clients, adapters, inbound handling, routes, purchase linking, hourly usage reporting, and scheduled jobs. The guides are [cloud-marketplace.md](../Docs/releasing/cloud-marketplace.md) and [vercel-marketplace.md](../Docs/releasing/vercel-marketplace.md). |

What every edition uses stays in core (`rust/crates/*`): models, migrations,
plan limits, and the community edition stubs when billing or Enterprise Edition
is disabled.

## Cloud marketplace installations

Self-hosted OneUptime Enterprise is also sold on AWS Marketplace (Amazon EKS),
Microsoft Marketplace (AKS) and Google Cloud Marketplace (GKE), billed per
user-hour through the marketplace, with no license key. The marketplace
editions of the Helm chart set `ENTERPRISE_MARKETPLACE` (`aws`, `azure` or
`google-cloud`) and what that marketplace needs. The listings, the packaging
and the release steps are in
[the self-hosted marketplace guide](../Docs/releasing/self-hosted-marketplace.md).

- **Billing (`Rust/ou-ee/src/marketplace.rs`, `pg_marketplace.rs`).** The job
  `EnterpriseMarketplace:ReportUsage` is registered only on a self-hosted
  installation that names a marketplace. It runs every 15 minutes and at
  startup, under a Valkey lock: it notes the installation's user count and
  reports each clock hour once, at the most users seen, through the marketplace
  clients in `Rust/ou-ee/src/marketplace_clients/`. Its state is the root-only
  license column `GlobalConfig.enterpriseMarketplaceBilling`. Each report is
  claimed before it is sent and carries an idempotency key derived from the
  installation and the hour, so no hour is billed twice.
- **Licensing (`Rust/ou-ee/src/license.rs`, `license/provider.rs`).** An
  accepted report is the marketplace's word that the buyer is subscribed. It
  classifies as a valid license for 72 hours, with every feature and no seat
  limit, then as the usual grace period, then as expired. A refusal (the buyer
  is not subscribed) classifies as expired at once. Nothing in the environment
  grants it: `ENTERPRISE_MARKETPLACE` only says which marketplace to ask. The
  license provider runs on whichever of a license key and the marketplace
  license classifies better, so a refused purchase never takes away a valid key.
  White-labelling still needs a verified key that grants it.
- **What operators see.** The edition label names the marketplace ("Licensed
  through AWS Marketplace", "Marketplace Reports Failing", "Marketplace
  Subscription Ended"), master admins get `marketplaceBilling` from
  `GET /api/global-config/license`, and Settings > License has no **Refresh
  license** button for a marketplace license, which has no key to refresh.

## White-labelling

A license can let the customer white-label their own installation: replace
OneUptime's name and logo with theirs. It is for resellers, and it is not
advertised anywhere - no public docs, no Home site, no release notes, no
mention in the product of an installation whose license does not allow it.
This section is the documentation. Outside `ee/`, the words for it appear only
in the schema of the license switch.

### On oneuptime.com (the license server)

**Can be white-labelled** on the license form (Admin Dashboard > Enterprise
Licenses, create or edit) is `EnterpriseLicense.canBeWhiteLabelled`, off by
default. The license list shows a **White-label** badge beside the license
type.

The switch travels in the signed license token only, as the claim
`canBeWhiteLabelled: true`: the token `/validate` and `/report-user-count`
return, and the offline token. A license without the switch gets exactly the
token it got before the switch existed - no claim at all, not even `false` -
and the JSON answers never name it, on or off. So an installation learns it
only by verifying a token signed for a license that has it, and nobody can
grant it without the signing key.

That means it needs EdDSA signing (see the key ceremony above): a license
server still issuing legacy HS256 tokens cannot give anyone white-labelling,
because no installation can verify those. The switch reaches a customer's
installation at its next license refresh: the daily usage report, or
**Refresh license** on its Settings > License page in the Admin Dashboard. An
offline installation needs a new offline token.

### On the customer's installation

`ee/Rust/ou-ee/src/governance.rs` decides from the license this process holds.
Allowed only when ALL hold:

- self-hosted (billing off): OneUptime Cloud is never white-labelled;
- the license token is **verified** - signed by a key this build trusts.
  An unverified legacy license, a token signed by an unknown key, a tampered
  or malformed token, a token bound to another instance and the unlicensed
  trial never allow it;
- the license is usable: valid, or expired and inside its 30-day grace
  period (nothing changes until grace ends, as for every enterprise feature);
- the token carries `canBeWhiteLabelled: true`.

Everything else is no, and an unknown license state (not read yet) is no.

While it is allowed, **Admin Dashboard > Settings > White Label** (master
admins) sets:

| Setting | What it changes |
| --- | --- |
| Product name (up to 50 characters, no line breaks or `< > { }`) | Every place the product names itself: page titles, the sign-in pages, the product's own sentences in every language (the Dashboard, Accounts and status pages replace "OneUptime" as a word in every translated string, interpolated values included), emails (header, footer, sign-off, subjects, the templates' own sentences), SMS, voice calls and push notifications, "Powered by" on status pages and public dashboards, `llms.txt`, server-rendered pages, the web app manifest. With a name set, the Dashboard footer and the sign-in page also drop OneUptime's support and legal links and the edition pill. |
| Website (optional, http or https) | Where "Powered by <name>" links, in emails and on status pages and public dashboards. Without it the line has no link. |
| Logo for light backgrounds (PNG, JPEG, GIF, WebP or SVG, up to 512 KB) | The Dashboard and Admin Dashboard headers, the sign-in pages, form pages without a logo of their own, server-rendered pages, and the top of emails when it is a PNG, JPEG or GIF (many mail clients draw neither SVG nor WebP; the product name stands in). |
| Logo for dark backgrounds (optional, same rules) | The headers in dark mode; without it the light-background logo is used. |
| Browser tab icon (PNG, JPEG, GIF, WebP, SVG or ICO, up to 128 KB) | The favicon of every frontend and server-rendered page, the web app manifest's icon, and web push notifications' icon. |

Uploads are typed from their own bytes, never from the browser's claim; an SVG
with scripts, event handlers, embedded HTML, `javascript:` or entity
declarations is refused. Stored values are read back under the same rules, so
a value that would not pass today is never served.

What deliberately stays OneUptime: the Admin Dashboard's own sentences, its
edition dialog and its license page (where the installation's operators manage
the OneUptime license - a license notice names its licensor), the public docs
and the API reference served at `/docs` and `/reference`, the license emails
oneuptime.com sends, the mobile app, Slack, Microsoft Teams and other workspace messages,
WhatsApp messages (their templates are approved with Meta under the operator's
own account), and every command, package, image and URL (`oneuptime`,
`ONEUPTIME_*`, `oneuptime.com`).

### How it is wired

- **Schema (core):** `EnterpriseLicense.canBeWhiteLabelled`, and
  `GlobalConfig.branding*` (name, website, the three images as `data:` URLs,
  the time of the last change). Core refuses writes to the branding columns from
  anyone but OneUptime itself and drops them from every read that is not, so a
  value stored while white-labelling was allowed is never served by the generic
  API once it is not.
- **The routes (`ee/Rust/ou-ee/src/pg_governance/`):**
  `GET`/`PUT /api/branding/settings` (master admins) and the public image
  routes `/api/branding/logo`, `/dark-logo` and `/favicon`. Every route checks
  the white-label entitlement first, so an installation whose license does not
  allow white-labelling answers the same as a missing path.
- **What core shows:** the server passes a neutral `ProductBranding`
  (`packages/Common/Types/Branding/ProductBranding.ts`) or `null` while it is
  not allowed into `env.js`, server-rendered pages, emails, and paging messages.
- **The settings page (`AdminDashboard/WhiteLabel/`):** an Enterprise settings
  page (`SettingsPages`, `SettingsSideMenuItems`). It knows whether white-labelling
  is allowed from `env.js` alone, so an installation whose license does not
  allow it never sends a request that names it. Its text is English only: it
  stays out of the shared locale files, which ship to every installation.

### When the license changes

Turning the switch off on oneuptime.com takes effect at the installation's
next license refresh: the new token has no claim, so white-labelling stops,
and the product shows OneUptime's name and logo again at once - pages on
their next load, emails and messages from the next one sent. The settings are
kept, not deleted, and come back as they were if the license gets the switch
again. The same happens when the license lapses past its grace period, and
comes back when it is renewed.

## Contributing

Contributions to `ee/` are licensed under `ee/LICENSE` and require agreeing
that OneUptime may use them commercially. See
[CONTRIBUTING](../.github/CONTRIBUTING.md#licensing-of-contributions).
