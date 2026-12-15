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

- Linux x64 (`x86_64-unknown-linux-gnu`)
- Linux arm64 (`aarch64-unknown-linux-gnu`)
- macOS x64 (`x86_64-apple-darwin`)
- macOS arm64 (`aarch64-apple-darwin`)
- Windows x64 (`x86_64-pc-windows-msvc`)

## Environment overrides

- `ONEUPTIME_CLI_BINARY_PATH` — path to an existing `oneuptime-cli` binary (skips download).
- `ONEUPTIME_CLI_DOWNLOAD_BASE_URL` — mirror URL containing the release archives for air-gapped or private environments.
- `ONEUPTIME_CLI_SKIP_DOWNLOAD=1` — skip downloading the binary during `postinstall`.

## Quick start

```bash
oneuptime login --api-key "$ONEUPTIME_API_KEY" --url https://oneuptime.com
oneuptime whoami
oneuptime incident list
```

## License

Apache-2.0
