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

On install, `@oneuptime/cli` downloads the prebuilt native `oneuptime-cli` binary for your platform from the matching GitHub Release and verifies its SHA-256 checksum against the digest embedded in this package.

## Supported platforms

- Linux x64 (`x86_64-unknown-linux-gnu`), with glibc 2.38 or newer
- Linux arm64 (`aarch64-unknown-linux-gnu`), with glibc 2.38 or newer
- macOS x64 (`x86_64-apple-darwin`)
- macOS arm64 (`aarch64-apple-darwin`)
- Windows x64 (`x86_64-pc-windows-msvc`)

The Linux builds need glibc 2.38 or newer: Ubuntu 24.04, Debian 13, Fedora 39, RHEL 10 and later. Alpine Linux and other Linux systems without glibc are not supported yet. On any other system the install stops and says so; build `oneuptime-cli` from source there (`rust/bins/oneuptime-cli`) and set `ONEUPTIME_CLI_BINARY_PATH` to it.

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
