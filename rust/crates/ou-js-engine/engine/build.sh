#!/usr/bin/env bash
#
# Builds engine.wasm: QuickJS with OneUptime's changes, as WebAssembly. It runs the scripts of customers (ou-js-engine).
#
#   build.sh            writes engine.wasm beside this script
#   build.sh --check    builds it somewhere else, and fails if the one beside this script is not the same
#
# The source of QuickJS is named by its commit and the compiler by its SHA-256, and nothing else goes in: the same files give the
# same bytes on every machine. What is ours: quickjs.patch (corrections, and the places that call our code) and c/ (that code).
# prelude/ is not part of it: the server gives it to the engine when it starts.
#
# Needs git, curl, patch and Linux on x86_64, or WASI_SDK=<folder of the same version> for another machine.
# After a change of c/ or of the patch, run it and commit engine.wasm with the change.

set -euo pipefail

QUICKJS=https://github.com/quickjs-ng/quickjs
QUICKJS_COMMIT=1be9d97be830a174ac53ff64fa3d819d264c62df # v0.19.0
SDK=wasi-sdk-35.0-x86_64-linux
SDK_SHA256=92848e3c1e3ba924d88489232ab916af7e7ff143ae9dd5f0e437ee0ba4e88d72

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

git init --quiet "$work/quickjs"
git -C "$work/quickjs" fetch --quiet --depth 1 "$QUICKJS" "$QUICKJS_COMMIT"
git -C "$work/quickjs" checkout --quiet FETCH_HEAD
patch --quiet --strip 1 --directory "$work/quickjs" < "$here/quickjs.patch"

if [ -z "${WASI_SDK:-}" ]; then
  curl --fail --silent --show-error --location --output "$work/sdk.tar.gz" \
    "https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-35/$SDK.tar.gz"
  echo "$SDK_SHA256  $work/sdk.tar.gz" | sha256sum --check --quiet
  tar -xzf "$work/sdk.tar.gz" -C "$work"
  WASI_SDK=$work/$SDK
fi

source=$work/quickjs
"$WASI_SDK/bin/clang" --target=wasm32-wasip1 --sysroot="$WASI_SDK/share/wasi-sysroot" \
  -O2 -std=gnu11 -mexec-model=reactor -fvisibility=hidden \
  -DNDEBUG -D_GNU_SOURCE -DQUICKJS_NG_BUILD -D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_SIGNAL \
  -I"$here/c" -I"$source" \
  "$source/quickjs.c" "$source/libregexp.c" "$source/libunicode.c" "$source/dtoa.c" "$here/c/door.c" \
  -lm -lwasi-emulated-process-clocks -lwasi-emulated-signal \
  -Wl,-z,stack-size=16777216 -Wl,--stack-first -Wl,--strip-all \
  -o "$work/engine.wasm"

if [ "${1:-}" = --check ]; then
  cmp "$work/engine.wasm" "$here/engine.wasm" || {
    echo "engine.wasm is not what its sources give. Run rust/crates/ou-js-engine/engine/build.sh and commit it." >&2
    exit 1
  }
else
  cp "$work/engine.wasm" "$here/engine.wasm"
fi
