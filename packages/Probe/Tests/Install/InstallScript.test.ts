import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { SpawnSyncReturns, spawnSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import escapeRegExp from "Common/Utils/RegExpEscape";

/*
 * install.sh and the update.sh it writes, run by the real bash with the real
 * sed, awk and grep, in a folder of their own (#12960).
 *
 * A probe installed with install.sh runs the release its OneUptime runs, so
 * the Compose file it writes names that release. Pulling that file again -
 * what the docs' Docker Compose tab said to do - pulled the same release, and
 * the probe's page kept saying Update available. update.sh asks OneUptime
 * which release it runs and moves the probe to it, and changes nothing when
 * it cannot tell.
 *
 * docker, curl and crontab are stubs that write down what they were asked:
 * curl answers /api/version with SERVER_VERSION_ANSWER (nothing and exit 7,
 * as for a refused connection, when it is empty), and docker fails a pull
 * when DOCKER_PULL_FAILS is set. The scripts' PATH is one folder holding the
 * stubs and links to the few system tools they use, and nothing else: a
 * script that reached this machine's own crontab or docker would change it.
 */

const INSTALL_SCRIPT: string = path.resolve(
  __dirname,
  "..",
  "..",
  "Install",
  "install.sh",
);

const DOCKER_STUB: string = `#!/bin/bash
printf '%s | %s | %s\\n' "$PWD" "\${PROBE_IMAGE_TAG:-}" "$*" >> "$STUB_LOG_DIR/docker.log"
case "$*" in
  "compose version"*) echo "Docker Compose version v2.29.7" ;;
  "compose pull"*) [ -n "\${DOCKER_PULL_FAILS:-}" ] && exit 1 ;;
esac
exit 0
`;

const CURL_STUB: string = `#!/bin/bash
printf '%s\\n' "$*" >> "$STUB_LOG_DIR/curl.log"
if [ -z "\${SERVER_VERSION_ANSWER:-}" ]; then
  exit 7
fi
printf '%s' "$SERVER_VERSION_ANSWER"
`;

const CRONTAB_STUB: string = `#!/bin/bash
if [ "$1" = "-l" ]; then
  [ -f "$STUB_LOG_DIR/crontab" ] || exit 1
  cat "$STUB_LOG_DIR/crontab"
  exit 0
fi
cat > "$STUB_LOG_DIR/crontab"
`;

const PROBE_ID: string = "6f1d3c0e-7a52-4c1a-9a7e-0b7f2c3d4e5f";
const PROBE_KEY: string = "probe-key-for-tests";
const ONEUPTIME_URL: string = "https://oneuptime.example.com";

function answerFor(version: string): string {
  return JSON.stringify({ server: "oneuptime", version: version });
}

// The system tools install.sh and update.sh use, besides bash's builtins.
const SYSTEM_TOOLS: ReadonlyArray<string> = [
  "bash",
  "sed",
  "awk",
  "grep",
  "head",
  "cat",
  "mkdir",
  "chmod",
  "dirname",
  "mv",
];

const SYSTEM_TOOL_FOLDERS: ReadonlyArray<string> = [
  "/usr/bin",
  "/bin",
  "/usr/local/bin",
];

function findSystemTool(tool: string): string {
  for (const folder of SYSTEM_TOOL_FOLDERS) {
    const candidate: string = path.join(folder, tool);

    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }

  throw new Error(`${tool} is needed to run install.sh, and is not installed`);
}

let work: string;
let tools: string;
let toolsWithoutCrontab: string;

function writeStub(directory: string, name: string, body: string): void {
  fs.writeFileSync(path.join(directory, name), body, { mode: 0o755 });
}

beforeEach(() => {
  // Its real path, so the folders the scripts name are the ones read here.
  work = fs.realpathSync(
    fs.mkdtempSync(path.join(os.tmpdir(), "probe-install-")),
  );
  tools = path.join(work, "tools");
  toolsWithoutCrontab = path.join(work, "tools-without-crontab");

  for (const directory of [tools, toolsWithoutCrontab]) {
    fs.mkdirSync(directory);
    writeStub(directory, "docker", DOCKER_STUB);
    writeStub(directory, "curl", CURL_STUB);

    for (const tool of SYSTEM_TOOLS) {
      fs.symlinkSync(findSystemTool(tool), path.join(directory, tool));
    }
  }

  writeStub(tools, "crontab", CRONTAB_STUB);
});

afterEach(() => {
  fs.rmSync(work, { recursive: true, force: true });
});

interface Run {
  status: number | null;
  stdout: string;
  stderr: string;
}

function run(data: {
  command: Array<string>;
  cwd?: string | undefined;
  env?: Record<string, string> | undefined;
  withoutCrontab?: boolean | undefined;
}): Run {
  const toolFolder: string = data.withoutCrontab ? toolsWithoutCrontab : tools;
  const result: SpawnSyncReturns<string> = spawnSync(
    path.join(toolFolder, "bash"),
    data.command,
    {
      cwd: data.cwd || work,
      encoding: "utf8",
      env: {
        PATH: toolFolder,
        HOME: work,
        STUB_LOG_DIR: work,
        ...(data.env || {}),
      },
    },
  );

  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
  };
}

function install(
  env: Record<string, string> = {},
  withoutCrontab?: boolean,
): Run {
  return run({
    command: [INSTALL_SCRIPT],
    env: {
      ONEUPTIME_URL: ONEUPTIME_URL,
      PROBE_ID: PROBE_ID,
      PROBE_KEY: PROBE_KEY,
      SERVER_VERSION_ANSWER: answerFor("18.3.0"),
      ...env,
    },
    withoutCrontab: withoutCrontab,
  });
}

function probeDirectory(): string {
  return path.join(work, "oneuptime-probe");
}

function readProbeFile(name: string): string {
  return fs.readFileSync(path.join(probeDirectory(), name), "utf8");
}

function dockerCalls(): Array<string> {
  const log: string = path.join(work, "docker.log");

  return fs.existsSync(log)
    ? fs
        .readFileSync(log, "utf8")
        .split("\n")
        .filter((line: string): boolean => {
          return line.length > 0 && !line.includes("| compose version");
        })
    : [];
}

function forgetDockerCalls(): void {
  fs.rmSync(path.join(work, "docker.log"), { force: true });
}

describe("install.sh", () => {
  test("runs the release OneUptime runs, on the host's network, restarted unless stopped", () => {
    const result: Run = install();

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    expect(readProbeFile(".env")).toContain("PROBE_IMAGE_TAG=18.3.0\n");
    expect(readProbeFile("docker-compose.yml")).toContain(
      "image: oneuptime/probe:${PROBE_IMAGE_TAG:-release}",
    );
    expect(readProbeFile("docker-compose.yml")).toContain("network_mode: host");
    expect(readProbeFile("docker-compose.yml")).toContain(
      "restart: unless-stopped",
    );
    expect(dockerCalls()).toEqual([
      `${probeDirectory()} |  | compose pull`,
      `${probeDirectory()} |  | compose up -d`,
    ]);
    expect(fs.readFileSync(path.join(work, "curl.log"), "utf8")).toContain(
      `${ONEUPTIME_URL}/api/version`,
    );
  });

  test("writes update.sh beside the probe's .env, and says how to run it", () => {
    const result: Run = install();
    const updateScript: string = path.join(probeDirectory(), "update.sh");

    expect(result.status).toBe(0);
    expect(fs.statSync(updateScript).mode & 0o111).not.toBe(0);
    expect(result.stdout).toContain(
      `To update it to the release OneUptime runs, run: ${updateScript}`,
    );
    // Not unless asked.
    expect(fs.existsSync(path.join(work, "crontab"))).toBe(false);
  });

  test("keeps the probe's key where only its owner reads it", () => {
    install();

    expect(fs.statSync(path.join(probeDirectory(), ".env")).mode & 0o777).toBe(
      0o600,
    );
  });

  test("names the newest release when OneUptime cannot say which it runs", () => {
    const result: Run = install({ SERVER_VERSION_ANSWER: "" });

    expect(result.status).toBe(0);
    expect(readProbeFile(".env")).toContain("PROBE_IMAGE_TAG=release\n");
  });

  test("runs update.sh once a day when asked, replacing the line an earlier run added", () => {
    fs.writeFileSync(
      path.join(work, "crontab"),
      "0 1 * * * /usr/local/bin/backup\n",
    );

    const first: Run = install({ ONEUPTIME_PROBE_DAILY_UPDATE: "true" });
    const second: Run = install({ ONEUPTIME_PROBE_DAILY_UPDATE: "true" });
    const updateScript: string = path.join(probeDirectory(), "update.sh");
    const updateLog: string = path.join(probeDirectory(), "update.log");
    const lines: Array<string> = fs
      .readFileSync(path.join(work, "crontab"), "utf8")
      .split("\n")
      .filter(Boolean);

    expect(first.status).toBe(0);
    expect(second.status).toBe(0);
    expect(second.stdout).toContain(
      "update.sh runs once a day from your crontab",
    );
    expect(lines).toHaveLength(2);
    expect(lines[0]).toBe("0 1 * * * /usr/local/bin/backup");
    expect(lines[1]).toMatch(
      new RegExp(
        `^\\d{1,2} 4 \\* \\* \\* ${escapeRegExp(
          `PATH=/usr/local/bin:/usr/bin:/bin "${updateScript}" >> "${updateLog}" 2>&1`,
        )}$`,
      ),
    );
  });

  test("says so when it cannot run update.sh once a day", () => {
    const result: Run = install({ ONEUPTIME_PROBE_DAILY_UPDATE: "true" }, true);

    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      "Could not schedule the daily update: crontab is not installed.",
    );
  });
});

describe("update.sh", () => {
  function update(data: {
    serverVersion?: string | null | undefined;
    env?: Record<string, string> | undefined;
    cwd?: string | undefined;
  }): Run {
    return run({
      command: [path.join(probeDirectory(), "update.sh")],
      cwd: data.cwd,
      env: {
        SERVER_VERSION_ANSWER:
          data.serverVersion === null
            ? ""
            : answerFor(data.serverVersion || "18.4.0"),
        ...(data.env || {}),
      },
    });
  }

  beforeEach(() => {
    expect(install().status).toBe(0);
    forgetDockerCalls();
  });

  test("moves the probe to the release OneUptime runs now", () => {
    const envBefore: string = readProbeFile(".env");
    const result: Run = update({ serverVersion: "18.4.0" });

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    // Pulled as 18.4.0, then started from what .env now says.
    expect(dockerCalls()).toEqual([
      `${probeDirectory()} | 18.4.0 | compose pull --quiet`,
      `${probeDirectory()} |  | compose up -d`,
    ]);
    // Only the release changed, in its place.
    expect(readProbeFile(".env")).toBe(
      envBefore.replace("PROBE_IMAGE_TAG=18.3.0\n", "PROBE_IMAGE_TAG=18.4.0\n"),
    );
    expect(fs.statSync(path.join(probeDirectory(), ".env")).mode & 0o777).toBe(
      0o600,
    );
    expect(result.stdout).toContain(
      "OneUptime Custom Probe now runs 18.4.0 (it ran 18.3.0).",
    );
  });

  test("runs from any folder", () => {
    const result: Run = update({ serverVersion: "18.4.0", cwd: os.tmpdir() });

    expect(result.status).toBe(0);
    expect(readProbeFile(".env")).toContain("PROBE_IMAGE_TAG=18.4.0\n");
  });

  test("starts the release it already runs again, and says so", () => {
    const result: Run = update({ serverVersion: "18.3.0" });

    expect(result.status).toBe(0);
    expect(readProbeFile(".env")).toContain("PROBE_IMAGE_TAG=18.3.0\n");
    expect(result.stdout).toContain(
      "OneUptime Custom Probe runs 18.3.0, as it did.",
    );
  });

  test("runs the release ONEUPTIME_PROBE_VERSION names, without asking OneUptime", () => {
    const result: Run = update({
      serverVersion: null,
      env: { ONEUPTIME_PROBE_VERSION: "18.2.1" },
    });

    expect(result.status).toBe(0);
    expect(readProbeFile(".env")).toContain("PROBE_IMAGE_TAG=18.2.1\n");
  });

  test.each([
    [
      "OneUptime cannot be reached",
      null,
      `Could not reach ${ONEUPTIME_URL}/api/version, so the probe stays on 18.3.0.`,
    ],
    [
      "OneUptime runs no release",
      "1.0.0",
      `OneUptime at ${ONEUPTIME_URL} runs no release (it says its version is "1.0.0"), so the probe stays on 18.3.0.`,
    ],
  ])(
    "changes nothing when %s, and says so",
    (_when: string, serverVersion: string | null, said: string) => {
      const envBefore: string = readProbeFile(".env");
      const result: Run = update({ serverVersion: serverVersion });

      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain(said);
      expect(dockerCalls()).toEqual([]);
      expect(readProbeFile(".env")).toBe(envBefore);
    },
  );

  test("leaves .env as it was when the pull fails", () => {
    const envBefore: string = readProbeFile(".env");
    const result: Run = update({
      serverVersion: "18.4.0",
      env: { DOCKER_PULL_FAILS: "1" },
    });

    expect(result.status).not.toBe(0);
    expect(readProbeFile(".env")).toBe(envBefore);
    expect(
      dockerCalls().some((call: string): boolean => {
        return call.endsWith("compose up -d");
      }),
    ).toBe(false);
  });
});
