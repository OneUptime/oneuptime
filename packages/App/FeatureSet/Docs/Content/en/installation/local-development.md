# Local Development

Run OneUptime from source on your own computer to work on it. The development stack builds every service from your checkout. To see a change, build the image of the service it belongs to again.

To run a released version instead, use [Docker Compose](/docs/installation/docker-compose).

## How the development stack works

`npm run dev` prepares your checkout, then starts the stack defined in `Scripts/Dev/docker-compose.dev.yml`:

```mermaid title="What npm run dev does"
flowchart TB
    Dev["npm run dev"] --> Mode["Switch config.env to development"]
    Mode --> Prep["Prepare tools and Dockerfiles"]
    Prep --> Build["Build the images that are missing"]
    Build --> Run["Start the containers"]
    Src["Your source code"] -.->|copied into| Build
    Run --> Change["After a change, build its image again"]
```

| Stage | What happens |
| --- | --- |
| Switch to development | Sets `ENVIRONMENT=development` in `config.env`. |
| Prepare | Asks for your sudo password, installs tools that are missing (Git, curl, Node.js, Docker, gomplate, ts-node), runs `git pull` on your current branch, adds new settings from `config.example.env` to `config.env`, and renders every `Dockerfile.tpl` into a `Dockerfile`. |
| Build | Builds an image from source for each service that has none yet. The first build takes a while. |
| Run | Starts the containers. Each runs the code its image was built from. |
| After a change | Nothing reloads by itself: build the image of the service you changed again, as [Work on the code](#work-on-the-code) says. |

When the repository's `ee/` folder is there, the App loads the Enterprise Edition from it. Set `ONEUPTIME_EDITION=community` in `config.env` to run the Community Edition instead.

## Before you begin

| You need | Notes |
| --- | --- |
| **Docker** | Docker Desktop on macOS and Windows, or Docker Engine with the Docker Compose v2 plugin on Linux. |
| **Node.js 26 or later, and npm** | The version the repository's `package.json` asks for, and the one CI uses. |
| **Git** | To clone the repository. |
| **sudo access** | `npm run dev` asks for your password before it installs anything. |
| **Ports 80 and 443 free** | The stack serves OneUptime on `http://localhost` (port 80), and HTTPS on port 443. |

## Start the development stack

:::steps
### Clone the repository

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Create config.env

```bash
cp config.example.env config.env
```

The example values work as they are for development. You can change them, but you do not have to.

### Start the stack

```bash
npm run dev
```

It asks for your sudo password, then builds the images and starts the containers in the background. Watch the App start with `docker logs -f oneuptime-app-1`.

### Open OneUptime

Open the sign-up link the App writes to its log as it starts, on the line that begins with `Create the admin account at`, and sign up. Only a link that holds the setup token in `config.env` can create the first account. The first account becomes the master admin, who can open the Admin Dashboard at `http://localhost/admin`.
:::

## Work on the code

The containers run the code their images were built from, so saving a file changes nothing yet. Build the image your change belongs to again, and start its container anew:

| You changed | In | Command |
| --- | --- | --- |
| The server | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| A dashboard or the status pages | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| These docs | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| The home page | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

Name any other service as `Scripts/Dev/docker-compose.dev.yml` does, such as `probe-1`. Only `test-server` takes a change as you save it: its source is mounted into its container.

Before you open a pull request, check your change on your computer, outside the containers. Install the dependencies for that once: run `npm install` in the repository root, for ESLint, then `npm run install-modules`, which deletes and reinstalls every package's `node_modules` and takes a while.

:::steps
### Compile what you changed

Run the compiler in each package you changed, for example the App:

```bash
cd packages/App
npm run compile
```

### Lint only your files

From the repository root, lint the files your branch changed, and fix what ESLint can:

```bash
npm run fix-lint:changed
```

It takes every file that differs from `origin/main`, committed or not, and runs ESLint once for each TypeScript project they belong to: one `npx eslint` over the files of several packages runs out of memory. To lint other files the same way, name them after `--`:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

Avoid `npm run lint` and `npm run fix-lint`: they lint the whole repository.

### Run the tests that cover your change

From the package, run the test files that matter rather than the whole suite:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Build the Rust server

The server is written in Rust: its crates are in `rust/`, and the Enterprise Edition's in `ee/Rust/`. The development stack builds it from your checkout in a Linux container (`rust/Dockerfile.app`), on macOS too.

To build it with `cargo` outside the containers, use Linux. On Debian or Ubuntu, install `build-essential`, `pkg-config` and `libssl-dev`, and Rust with rustup, which takes the version from `rust/rust-toolchain.toml`. On macOS, run `cargo` in a Linux VM or a Linux container: a native `cargo build` on macOS does not work yet ([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### Database migrations

[Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md) in the repository says how to write one, and what the release before it needs to keep working. In short:

| Database | How to add a migration |
| --- | --- |
| PostgreSQL | In `rust/`, run `cargo run --bin oneuptime -- generate schema-unpack` and change the schema it writes out. Take it back with `generate schema-pack`, then run `generate all`, both the same way. Write the statements to `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql`, and list the file in `rust_schema_migrations()` in `rust/crates/ou-db-pg/src/release.rs`: it does not run until it is listed there. |
| ClickHouse | Add an entry to `BUILTIN_CLICKHOUSE_MIGRATIONS` in `rust/crates/ou-db-ch/src/schema.rs`, following the existing ones. |

## Reference

### Commands

Run these from the repository root.

| Task | Command |
| --- | --- |
| Start the stack, or apply changes to `config.env` | `npm run dev` |
| See a change to one service, such as `app` | `npm run build --services=app && npm run dev --services=app` |
| Rebuild every image, after a dependency change | `npm run build`, then `npm run dev` |
| Rebuild the images from scratch | `npm run force-build-dev`, then `npm run dev` |
| List the running containers | `docker ps` |
| Follow one service's logs | `docker logs -f oneuptime-app-1` |
| Stop the stack and remove its containers | `npm run down` |

`npm run down` keeps your data: the PostgreSQL and ClickHouse volumes survive it.

### Ports

The development stack publishes the datastores, so you can connect to them with your own tools. The passwords are in `config.env`.

| Service | Address | Sign in with |
| --- | --- | --- |
| OneUptime | `http://localhost` | The account you created |
| PostgreSQL | `localhost:5400` | User `postgres`, database `oneuptimedb`, password `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP), `localhost:9034` (native) | User `default`, database `oneuptime`, password `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | Password `VALKEY_PASSWORD` |

## Troubleshooting

:::details npm run dev stops at git pull
`npm run dev` runs `git pull` on your current branch before it builds. Git refuses on a branch that has no upstream, or when the pull would overwrite your uncommitted changes. Set the branch's upstream (for example by pushing it with `git push -u origin <branch>`), or commit your work, then run `npm run dev` again.
:::

:::details npm run dev stops while it installs a tool
Install that tool yourself, for example gomplate or ts-node, and run `npm run dev` again: it skips every tool that is already installed.
:::

:::details A service fails after you changed its dependencies
The images still hold the old dependencies. Rebuild them with `npm run build`, then start the stack again with `npm run dev`. If that is not enough, rebuild from scratch with `npm run force-build-dev`.
:::

:::details Port 80 or 443 is already in use
Another program on your computer, often a local web server, holds the port. Stop it, then run `npm run dev` again.
:::

## Next steps

:::cards
- [Self-Hosted Architecture](/docs/self-hosted/architecture): How the services you just started fit together.
- [Docker Compose](/docs/installation/docker-compose): Run a released version on a server.
- [API Reference](/docs/api-reference/api-reference): Call the API of your local instance.
:::
