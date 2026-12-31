## Local development

- OneUptime runs locally under Docker Compose, served at the `HOST` set in `config.env` (copied from `config.example.env`). Database credentials are in `config.env` too.
- Containers run the code their images were built from: nothing reloads when you save a file. Before you test a change, build its service again and start it anew: `npm run build --services=app && npm run dev --services=app` for the server, the dashboards, the status pages and the docs, and the same with `home` for the home page. [Local Development](packages/App/FeatureSet/Docs/Content/en/installation/local-development.md#work-on-the-code) has the rest.

## Writing code

- Put every import at the top of the file. Don't worry about circular dependencies.
- Always use worktrees.

### Keep OneUptime simple to use

Every UI change must be easy to understand and must look great. Show what most people need first, with sensible defaults, and fold advanced settings away (for example into a collapsed Advanced section) so nobody faces choice paralysis.

Before you build or change a page, a form, a dialog, a menu or the words on one, read the UX rulebook, [Docs/ux/README.md](Docs/ux/README.md): every rule, with the guard test that enforces it. A new UX guard starts with `// UX rule: Docs/ux/README.md#<section>` and its rule goes in that section (`UxRulebookInStep` fails otherwise).

### Rust backend, schema SSoT and migrations

- The backend, probe, runner, CLI, ops tooling, ingress certificate sidecar, Home server, and unified agent live in `rust/` (and Enterprise Edition in `ee/Rust/`). Both workspaces forbid `unsafe_code` and deny `clippy::all`, `unwrap_used`, `expect_used`, and `panic`.
- Keep `ee/Rust/Cargo.lock` synced with `rust/Cargo.lock` (`bash Scripts/GHA/check_ee_rust_lock.sh`), and keep `rust/` buildable without `ee/` present. `ee/Rust` enforces `--fail-under-lines 100` under `cargo llvm-cov nextest`.
- Schema ownership lives in Rust (one JSON file for each model in `rust/schema-ir/postgres` and `rust/schema-ir/clickhouse`, read by `rust/crates/ou-schema-ir`). After changing models or schema metadata, validate and regenerate derived artifacts (`@oneuptime/sdk`, OpenAPI 3.1, MCP tool schemas, Terraform/Crossplane inputs) with `cargo run --bin oneuptime -- generate schema-validate` and `cargo run --bin oneuptime -- generate all` (CI verifies `oneuptime generate all --check`).
- Before you change a database model or write a SQL migration (`rust/crates/ou-db-pg`), read the migration guide, [Docs/migrations/README.md](Docs/migrations/README.md). When you add a model, run `packages/Common/Tests/Types/Database/TimeOrderedIds.test.ts` (a feed, a timeline or a log is marked `@TimeOrderedIds()`, and no other model is).

### Sign-in

The server can require two-factor authentication of every master admin, so an account's own `enableTwoFactorAuth` no longer says whether its sign-in needs a second step. A new way to sign in or to start a session (a sign-in route, a second step, a sign-up that signs its account in) checks `ou-auth`'s master-admin two-factor requirement (`rust/crates/ou-auth`), never `enableTwoFactorAuth` alone.

## After you make a change

- Lint only the files you changed with `npm run fix-lint:changed` from the repository root (it lints and fixes every file that differs from `origin/main`, one ESLint process per TypeScript project; for specific paths, run `node Scripts/Lint/LintByProject.js --fix -- <paths>`). Never run `npm run lint`, `npm run fix-lint` or `npm run fix`: they lint the whole project.
- ESLint skips `.js` files (`eslint.config.js` ignores them), such as those in `Scripts/Install` and `Tests/Ops`: run `npx prettier --write` on each one you change. In TypeScript, make a regular expression you call a method on a named constant (`const PATTERN: RegExp = /.../;`): ESLint's `wrap-regex` wants an inline one in parentheses, and Prettier takes them away.
- In `rust/` and `ee/Rust/`, run `cargo fmt --all -- --check`, `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --all-features -- -D warnings`, `cargo deny check bans licenses sources`, and `cargo nextest run` for every crate you changed.
- Run `npm run compile` in every TypeScript package you changed.
- Jest doesn't type-check (ts-jest runs with `isolatedModules`), and `npm run compile` in `packages/Common` leaves its tests out: there, type-check the tests you changed and those that import a module you changed, with `npm run compile-tests -- <their paths from packages/Common>` (with none named, it checks them all). In a test that imports `jest` from `@jest/globals`, type a spy as `SpyInstance<typeof X.fn>` and a mock as `Mock<...>`, both from `jest-mock`.
- Commit often, in small commits of logically related changes with messages that say why: they make a bug easier to trace and cost less when a session is interrupted.

### Tests

- Write extensive tests: unit and integration tests for a new feature, a regression test for a bug fix.
- Run only the tests relevant to your change: the ones you added or changed, and the ones that read or scan the files you changed (search the test folders for those files' paths and names). Never run whole test folders or packages (such as `packages/App/Tests/Dashboard`, `packages/Common/Tests/UI`, `packages/App/Tests/FeatureSet/Docs` or the `packages/Home` tests), and don't re-run them after merging `main` into your branch. CI runs everything, and failures on `main` are fixed together there.
- Guards (`*Guard.test.ts`) scan files across the repository without naming them, so a search for your files' names misses them. They are the one exception to the rule above: run `npx jest Guard` in `packages/Common` and in each package you changed, since a guard in one package reads the files of others.
- In a suite that runs against a real Valkey (`*Valkey.test.ts`), touch only keys under a prefix of the suite's own and remove them: CI runs two suites at once against one Valkey.
- Helm charts (`HelmChart/Public/oneuptime`, the product; `HelmChart/Public/kubernetes-agent`, the Kubernetes agent): `npm run test-helm-chart` runs their helm-unittest tests, and `npm run test-helm-chart-all` adds lint and the KinD-cluster suites in `HelmChart/Tests/suites` ([HelmChart/README.md](HelmChart/README.md) says how to add one). The agent chart writes the OpenTelemetry collector configuration, where a mistake shows up as wrong data rather than a failed deploy: cover a change there with a render assertion.

## Pull requests

### Release notes

`Scripts/Release/GenerateReleaseNotes.js` writes each release's notes from the title of every pull request it ships (and the subject of every commit pushed straight to `main`), so a title is a line people read on the release page. Write it as `type(area): what changed, for the person using OneUptime`, not what the code does.

- `feat`, `fix`, `perf` and `docs` each get a section. `test`, `ci`, `chore`, `refactor`, `style` and `build`, and areas of the repository rather than the product (`fix(ci): ...`; `INTERNAL_AREAS` in the script), go under the folded Maintenance section.
- The area is the product's name (`exceptions`, `on-call`, `status-pages`). A title with no type can open with its area instead (`Workflows: every template in five steps`) and lands under New and improved.
- A `!` after the type or scope (`feat(helm)!: ...`) lists the change under Breaking changes, at the top. Use it whenever an upgrade asks something of the person upgrading.
- A label wins over the title (`bug`, `enhancement`, `documentation`, `dependencies`), and `ignore` leaves a pull request out.

### Follow-ups

File a GitHub issue for anything you notice outside your current task:

- A bug: labels `follow-up` and `bug`.
- Something that should be improved: labels `follow-up` and `enhancement`.

When your current task is done, fix the bug follow-ups you filed, then the important enhancement ones, in pull requests separate from your current one. Enhancement follow-ups that aren't important can stay open as issues.

### Tech debt and refactoring

If you notice a tech debt problem while working on a pull request, fix it in that pull request itself. If you need to refactor code to make it easier to work with, do it in a same pull request and write extenisve tests so we dont break anything. 

### Changing AGENTS.md

Change AGENTS.md only in a pull request of its own, never alongside other work. Put `UPDATE AGENTS.md` in its title (`chore(dev): UPDATE AGENTS.md - <what changed>` keeps it under Maintenance in the release notes), and file a separate issue for the change that the pull request closes.

## Read the guide before you touch these

Apps, listings and consoles outside this repository (Slack, Microsoft Teams, GitHub, Zoom, the marketplaces, Google Cloud) don't change when code merges. Each guide says what to change by hand and in which order, how to test it end to end, and which steps only a maintainer may do.

- **Releases**: [RELEASING.md](RELEASING.md). While a release is in flight, `Scripts/Release/PrioritizeReleaseRuns.sh` cancels every other workflow run.
- **Mobile app builds and store releases**: [packages/MobileApp/RELEASING.md](packages/MobileApp/RELEASING.md).
- **Slack app** (`Docs/releasing/slack-app-manifest.json`, or the scopes and events the code relies on): [Slack guide](Docs/releasing/slack-app.md).
- **Microsoft Teams app** (manifest or the Microsoft Graph permissions the code relies on): [Microsoft Teams guide](Docs/releasing/microsoft-teams.md).
- **GitHub Apps** (a permission, webhook event, callback or route the code needs from them, or their GitHub Marketplace listing): [GitHub App guide](Docs/releasing/github-app.md).
- **Zoom app**, OneUptime Meetings (a scope, redirect URL or event one-click Connect for Zoom needs from it, the `ZOOM_APP_*` settings, or its Zoom App Marketplace listing and review): [Zoom app guide](Docs/releasing/zoom-app.md).
- **OneUptime Cloud on AWS Marketplace, Microsoft Marketplace and Google Cloud Marketplace** (`ee/Rust/ou-ee/src/{marketplace,pg_marketplace}.rs`, usage prices, seller portals): [cloud marketplace guide](Docs/releasing/cloud-marketplace.md). On Google Cloud, a buyer's orders of OneUptime Cloud and of the self-hosted Kubernetes app share one procurement account.
- **Vercel Marketplace** (`ee/Rust/ou-ee/src/{marketplace,pg_marketplace}.rs`, the Telemetry log drain, Vercel's Integration Console): [Vercel Marketplace guide](Docs/releasing/vercel-marketplace.md).
- **Self-hosted OneUptime Enterprise on AWS, Microsoft and Google Cloud marketplaces** (`ee/Rust/ou-ee/src/{marketplace,pg_marketplace,license,pg_license}.rs`, `HelmChart/Marketplace`, the `enterpriseMarketplace` chart values, `.github/workflows/marketplace-release.yml`): [self-hosted marketplace guide](Docs/releasing/self-hosted-marketplace.md).
- **Continue with Google** (`rust/crates/ou-auth`, the Google OAuth client): [Continue with Google guide](Docs/releasing/google-sign-in.md).
- **Agent packages** (`rust/bins/oneuptime-agent`, `Scripts/PackageManagers`, the agent release jobs in `.github/workflows/release.yml`): [package manager guide](Scripts/PackageManagers/README.md).
- **Crossplane provider on the Upbound Marketplace** (`Scripts/CrossplaneProvider`, the `publish-crossplane-provider` and `publish-crossplane-provider-to-upbound` jobs in `.github/workflows/release.yml`, the `UPBOUND_ROBOT_*` repository secrets, the Upbound organization `oneuptime`, its repository and listing): [Scripts/CrossplaneProvider/RELEASING.md](Scripts/CrossplaneProvider/RELEASING.md). Only a maintainer may change the Upbound organization, make or delete its robot's tokens, or set the secrets.
- **Android device agent** (`agents/AndroidAgent`, its signing, the `ANDROID_AGENT_*` repository secrets, the `android-agent-build` job in `.github/workflows/release.yml`, its distribution through device managers and managed Google Play): [agents/AndroidAgent/RELEASING.md](agents/AndroidAgent/RELEASING.md). Only a maintainer may create the signing key, set the secrets or publish the agent on managed Google Play.
- **Iron Bank** (`IronBank/`, `Scripts/IronBank/`, `.github/workflows/iron-bank.yml`): [IronBank/README.md](IronBank/README.md). Its Dockerfiles mirror the release images, so a change to `rust/Dockerfile.app`, `packages/Nginx/Dockerfile.tpl`, `rust/Dockerfile.runner` or `rust/Dockerfile.probe` (anything the image runs, sets, installs, copies or builds) fails `Tests/Ops/IronBankApp.test.js` or `IronBankProjects.test.js` until the matching `IronBank/` Dockerfile does the same.

## Self-hosted install, Helm chart, OneUptime Health and translations

### Settings

- To add a setting the code reads, add it to its group's file in `Scripts/Settings/Config/Settings/`, run `npm run generate-settings` and commit what it changed. Read settings in Rust through `ou-config::EnvSource` parsers rather than ad-hoc string parsing (`Tests/Ops/SettingRegistry.test.js`, `Tests/Ops/ComposeSettingsByName.test.js`).
- Add a new `config.example.env` setting to `SETTINGS` in `Scripts/Install/ExportHelmValues.js` too (`Tests/Ops/ExportHelmValues.test.js`). Hand one the server reads to the app in `docker-compose.base.yml`, as `${NAME}` or in the `x-settings-by-name` block (`Tests/Ops/ComposeSettingsByName.test.js`, whose `BUILT_AT_RUN_TIME` lists the names code builds at run time); list one no container gets in `READ_ELSEWHERE` in `Tests/Ops/ConfigTemplateLayout.test.js`.
- After you change `config.example.env` or `docker-compose.base.yml`, run `node Scripts/Install/GenerateQuickstart.js` and commit `compose.quickstart.yml`. Add a default you change on purpose to `CHANGED_DEFAULTS` in `Scripts/Install/ChangedDefaults.js`, so `npm run update` handles the installs that still hold the old one.

### Docker Compose, the ingress and the Helm chart

- Write every image a compose file or script runs as `${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}name:tag` (`Tests/Ops/ImageRegistry.test.js`). For a tag written `${NAME:-default}`, the air-gapped bundle holds the default and each value `config.example.env` gives `NAME`, set or in a comment (`with_image_defaults` in `HelmChart/AirGap/install.sh`): put any other tag an install may run there. When you change a bundled datastore's image, add a row to the Datastore versions table in `packages/App/FeatureSet/Docs/Content/en/installation/upgrading.md` (`UpgradingDocsFacts.test.ts`).
- Compose files work on Docker Engine 20.10 (`MINIMUM_DOCKER_VERSION` in `Scripts/Install/Preflight.js`): use nothing newer, such as a health check's `start_interval` (`Tests/Ops/ComposeScaleAndQuickstart.test.js`). From a Node script, run `docker compose` with the environment from `composeEnvOf` in `Scripts/Install/ComposeFiles.js`, which sets `COMPOSE_FILE` as `npm start` does. Add an npm script an operator runs on a server to `OPERATOR_SCRIPTS` in `Scripts/Install/OneUptimeCommand.js`, so `./oneuptime` runs it too.
- After you change the ingress (`packages/Nginx`), run its tests inside the ingress base image, as the `image` job of `.github/workflows/test.nginx.yaml` does: on the host, the tests that need a real nginx skip.
- After you change the browser runner (`packages/BrowserRunner`), run its tests inside the `test` stage of its image, as `.github/workflows/test.browser-runner.yaml` does: on the host, the tests that need `gcc` or `strace` skip.
- Everything in `HelmChart/Public` is published at helm-chart.oneuptime.com, so put a shell script there only once the docs give it, and add its name to `allowed` in the "Publish only the shell scripts the docs give" step of `.github/workflows/release.yml` (`Tests/Ops/HelmChartPublishedScripts.test.js`).

### OneUptime Health, `npm run doctor` and the cluster key

- Give a new finding's entry in `INSTALLATION_HEALTH_WORDS` (`packages/Common/Types/InstallationHealth/InstallationHealth.ts`) a guide: a section of `packages/App/FeatureSet/Docs/Content/en/self-hosted/oneuptime-health.md` with a tab for each install the finding shows on (`InstallationHealthGuides.test.ts` in `packages/App/Tests/FeatureSet/Docs` and `packages/Common/Tests/Types/InstallationHealth`). Word a fix that differs by install with `fixOn` (`InstallKindWords.ts`) and add the finding to the list in `InstallKindWords.test.ts`; make a fix that sends the admin to a Health page say where on it, `under <section>` (`FixPagesShowWhatTheyName.test.ts`).
- Filter findings with `InstallationHealthUtil.needsAttention` before you record, count or send them: an info finding asks for nothing.
- Give every finding of `npm run doctor` and `HelmChart/Public/diagnose.sh` a stable kebab-case id, the server's own where it has one: `finding("disk-low", "fix", ...)` from `Scripts/Install/DoctorFinding.js`, `add_finding SEVERITY ID COMPONENT MESSAGE ACTION` in `diagnose.sh` (`Tests/Ops/DoctorReport.test.js`, `Tests/Ops/DiagnoseJson.test.js`). Every doctor renders the server's answer with `Scripts/Install/ServerFindings.js`, of which `diagnose.sh` holds a generated copy: after you change it or a module it requires, run `node Scripts/Install/DiagnoseServerScript.js --write`. Add a command `diagnose.sh` starts to run to `TOOLS` in `Tests/Ops/Utils/FakeKubectl.js`, and a new entry in the troubleshooting list of `packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md` to `TROUBLESHOOTING_COVERAGE` in `Scripts/Install/Doctor.js`.
- Put a new Health page in the side menu (`packages/App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu.tsx`), never as a link on the landing page: the landing page opens a page only from the status tile of the part it is about, or from a finding's title, and never holds a grid of links. Add a page no tile opens to that list in `packages/Common/Tests/App/AdminDashboard/HealthShells.test.tsx`.
- A script that presents the cluster key must read it from the install's own configuration and ask the app at an address of the server itself, never at `HOST`. Use `askTheServer` in `Scripts/Install/Doctor.js` or `ou_ops::doctor` in Rust; in docs, name the key's header in words, never in a command.
- Make anything derived from a secret that leaves its process an HMAC keyed by the secret itself, never the value or a plain hash of it (`rust/crates/ou-workers/src/process_registry.rs`).

### Translations

- Before you change a docs page, read [packages/App/FeatureSet/Docs/README.md](packages/App/FeatureSet/Docs/README.md). Put what you add to an English page into its 16 translations in the same change, at the same place, translated: `npm run i18n:validate` names each sentence left in English. Most translations lie line for line beside the English page: keep them so, since many `*DocsTranslations` suites hold a translation's headings, table rows and code fences on the English page's lines.
- Change a sentence the server sends in its reader's language (an email, a text message, a call, a status page) as [rust/locales/README.md](rust/locales/README.md) says: in a file `SERVER_TEXT_SOURCES` lists, such as `packages/Common/Types/InstanceCapacity/InstanceCapacity.ts` for the capacity emails, then run `npm run i18n:server-sync` from the repository root.
