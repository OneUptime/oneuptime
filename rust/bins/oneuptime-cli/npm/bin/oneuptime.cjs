#!/usr/bin/env node
"use strict";

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");

const {
  SUPPORTED_PLATFORMS_TEXT,
  binaryFileName,
  findPlatformPackageBinary,
} = require("../lib/platform.cjs");
const { installBinary } = require("../lib/install.cjs");

/*
 * The signals the launcher passes on to the CLI, so that whatever stops the
 * launcher (a CI runner's SIGTERM, a supervisor's SIGINT or SIGHUP) stops the
 * CLI too, rather than leaving it to run on alone. On Windows a console's
 * Ctrl+C reaches the CLI by itself, and kill() would end it at once there, so
 * the launcher only waits for the CLI to finish.
 */
const FORWARDED_SIGNALS =
  process.platform === "win32"
    ? []
    : ["SIGINT", "SIGTERM", "SIGHUP", "SIGQUIT"];
const AWAITED_SIGNALS =
  process.platform === "win32" ? ["SIGINT", "SIGBREAK"] : [];

// Runs the CLI, and resolves with how it ended: `{ code, signal }` or `{ error }`.
function run(binaryPath, args) {
  return new Promise((resolve) => {
    const child = spawn(binaryPath, args, {
      stdio: "inherit",
      env: process.env,
    });
    const listeners = [];
    for (const signal of FORWARDED_SIGNALS) {
      const forward = () => {
        if (child.exitCode === null && child.signalCode === null) {
          try {
            child.kill(signal);
          } catch {
            // The CLI ended as the signal came.
          }
        }
      };
      listeners.push([signal, forward]);
      process.on(signal, forward);
    }
    for (const signal of AWAITED_SIGNALS) {
      const wait = () => {};
      listeners.push([signal, wait]);
      process.on(signal, wait);
    }

    let settled = false;
    const settle = (result) => {
      if (settled) {
        return;
      }
      settled = true;
      for (const [signal, listener] of listeners) {
        process.removeListener(signal, listener);
      }
      resolve(result);
    };
    child.once("error", (error) => {
      settle({ error });
    });
    child.once("exit", (code, signal) => {
      settle({ code, signal });
    });
  });
}

async function main() {
  const packageDir = path.resolve(__dirname, "..");
  let binaryPath =
    process.env.ONEUPTIME_CLI_BINARY_PATH &&
    process.env.ONEUPTIME_CLI_BINARY_PATH.trim()
      ? process.env.ONEUPTIME_CLI_BINARY_PATH.trim()
      : null;

  if (!binaryPath) {
    const packaged = findPlatformPackageBinary({ packageDir });
    if (packaged) {
      binaryPath = packaged.binaryPath;
    } else {
      binaryPath = path.join(
        packageDir,
        "vendor",
        binaryFileName(process.platform),
      );
    }
  }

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

  const result = await run(binaryPath, process.argv.slice(2));

  if (result.error) {
    let reason = result.error.message;
    /*
     * A binary that is there but cannot be started was built for another
     * system: the release's Linux builds are static and start on any Linux,
     * so it is one ONEUPTIME_CLI_BINARY_PATH names, built against a C library
     * this Linux does not have.
     */
    if (
      process.platform === "linux" &&
      result.error.code === "ENOENT" &&
      fs.existsSync(binaryPath)
    ) {
      reason += `. The binary is there, but this Linux cannot start it: it was built for another system. The CLI's own builds are for ${SUPPORTED_PLATFORMS_TEXT}`;
    }
    console.error(`Failed to launch oneuptime-cli (${binaryPath}): ${reason}`);
    process.exit(1);
  }

  if (result.signal) {
    // End as the CLI ended, so the shell sees the same status (128 + n).
    process.kill(process.pid, result.signal);
    // A signal this process ignores leaves it running: exit with the status it would give.
    process.exitCode = 128 + (os.constants.signals[result.signal] || 0);
    return;
  }

  process.exit(result.code === null ? 1 : result.code);
}

main().catch((err) => {
  console.error(`@oneuptime/cli error: ${err.message}`);
  process.exit(1);
});
