# @oneuptime/cli

The official OneUptime command-line interface, powered by the native Rust `oneuptime-cli` binary.

## Installation

```bash
npm install -g @oneuptime/cli
```

Or run directly without a global install:

```bash
npx @oneuptime/cli --help
```

On install, npm installs the matching prebuilt native `oneuptime-cli` binary package for your platform directly from the npm registry via `optionalDependencies` (`@oneuptime/cli-linux-x64`, `@oneuptime/cli-linux-arm64`, `@oneuptime/cli-darwin-x64`, `@oneuptime/cli-darwin-arm64`, `@oneuptime/cli-win32-x64`, `@oneuptime/cli-win32-arm64`), so `npm install -g @oneuptime/cli --ignore-scripts` and npm mirrors work without downloading from GitHub. If the optional platform package was not installed (for example with `--no-optional`), `@oneuptime/cli` falls back to downloading the binary from the matching GitHub Release and verifying its SHA-256 checksum against the digest embedded in this package.

## Supported platforms

- Linux x64 (`x86_64-unknown-linux-musl`)
- Linux arm64 (`aarch64-unknown-linux-musl`)
- macOS x64 (`x86_64-apple-darwin`)
- macOS arm64 (`aarch64-apple-darwin`)
- Windows x64 (`x86_64-pc-windows-msvc`)
- Windows arm64 (`aarch64-pc-windows-msvc`)

The Linux builds are static: they bring everything they need, so they run on any Linux distribution of their CPU, whatever its C library and its age, such as Alpine Linux, Debian 12 and Ubuntu 22.04. On any other system the install stops and says so; build `oneuptime-cli` from source there (`rust/bins/oneuptime-cli`) and set `ONEUPTIME_CLI_BINARY_PATH` to it.

## Behind a proxy

The download goes through a proxy when one is set. For an `https://` download it is the first of npm's `https-proxy` setting, `HTTPS_PROXY`, npm's `proxy` setting and `HTTP_PROXY` that is set; for an `http://` one, npm's `proxy` setting or `HTTP_PROXY`. The variables are read in lower or upper case. Hosts that npm's `noproxy` setting or `NO_PROXY` lists are reached directly. A proxy URL may carry a user name and password (`http://user:password@proxy.example.com:3128`); errors show the proxy without them.

## Environment overrides

- `ONEUPTIME_CLI_BINARY_PATH` — path to an existing `oneuptime-cli` binary (skips download).
- `ONEUPTIME_CLI_DOWNLOAD_BASE_URL` — mirror URL containing the release archives for air-gapped or private environments.
- `ONEUPTIME_CLI_SKIP_DOWNLOAD=1` — skip downloading the binary during `postinstall`.

## Signals

The `oneuptime` command runs the native binary and passes `SIGINT`, `SIGTERM`, `SIGHUP` and `SIGQUIT` on to it, so stopping the command stops the CLI. It exits with the CLI's exit code, or by the signal that ended it.

## Quick start

```bash
oneuptime login --api-key "$ONEUPTIME_API_KEY" --url https://oneuptime.com
oneuptime whoami
oneuptime incident list
```

## License

Apache-2.0
