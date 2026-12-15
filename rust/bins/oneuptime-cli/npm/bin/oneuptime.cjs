#!/usr/bin/env node
"use strict";

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");

const { binaryFileName } = require("../lib/platform.cjs");
const { installBinary } = require("../lib/install.cjs");

async function main() {
  const packageDir = path.resolve(__dirname, "..");
  let binaryPath =
    process.env.ONEUPTIME_CLI_BINARY_PATH &&
    process.env.ONEUPTIME_CLI_BINARY_PATH.trim()
      ? process.env.ONEUPTIME_CLI_BINARY_PATH.trim()
      : path.join(packageDir, "vendor", binaryFileName(process.platform));

  if (!fs.existsSync(binaryPath)) {
    const installed = await installBinary({ packageDir });
    if (!installed || !installed.binaryPath) {
      console.error(
        "@oneuptime/cli native binary is not installed. Unset ONEUPTIME_CLI_SKIP_DOWNLOAD or point ONEUPTIME_CLI_BINARY_PATH at a compiled oneuptime-cli binary.",
      );
      process.exit(1);
    }
    binaryPath = installed.binaryPath;
  }

  const result = spawnSync(binaryPath, process.argv.slice(2), {
    stdio: "inherit",
    env: process.env,
  });

  if (result.error) {
    console.error(
      `Failed to launch oneuptime-cli (${binaryPath}): ${result.error.message}`,
    );
    process.exit(1);
  }

  if (result.signal) {
    process.kill(process.pid, result.signal);
    return;
  }

  process.exit(result.status === null ? 1 : result.status);
}

main().catch((err) => {
  console.error(`@oneuptime/cli error: ${err.message}`);
  process.exit(1);
});
