"use strict";

/**
 * The root scripts a developer runs on the machine itself reach the stack's
 * PostgreSQL where docker-compose.yml and the dev stack publish it:
 * DATABASE_PUBLISHED_PORT, 5400 unless config.env moves it.
 *
 *   - `npm run ai-eval` pointed DATABASE_PORT at 5400 whatever config.env
 *     said (#5324's follow-ups). It now reads DATABASE_PUBLISHED_PORT once
 *     Scripts/Install/WithConfig.sh has loaded config.env.
 *   - `npm run check-postgres-schema-drift` (Scripts/Postgres/CheckSchemaDrift.sh)
 *     and `npm run generate-postgres-migration` take DATABASE_MIGRATIONS_PORT
 *     first, then DATABASE_PUBLISHED_PORT, then 5400. A new config.env
 *     has no DATABASE_MIGRATIONS_PORT (config.example.env leaves the
 *     settings for developing and testing OneUptime to
 *     config.cloud.example.env, #12851, which has it empty), so it follows
 *     the published port. (The generator's half is Common's
 *     Tests/Server/Infrastructure/Postgres/HostPostgresPort.test.ts.)
 *
 * These run the scripts' own lines - the package.json script as npm runs it,
 * the drift check's config.env loader and port line as bash runs them - with
 * a stand-in node that prints what it was started with.
 *
 * The stand-in is a file of the checkout (Fixtures/StandInNode/node), and the
 * line runs with a PATH of that stand-in and links to the tools it runs
 * besides - its shells and env - so no other node can be found (#11277). The
 * stand-in was written into a temporary folder, and the PATH was the
 * machine's own after it: where that folder's files could not be run, `env`
 * went on down the PATH to the real node, which could not load
 * ts-node/register from there, and the suite failed on a developer's Mac.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);
const DRIFT_SCRIPT = fs.readFileSync(
  path.join(REPO_ROOT, "Scripts", "Postgres", "CheckSchemaDrift.sh"),
  "utf8",
);
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);

/*
 * The drift check's own lines: from loading config.env to choosing the
 * port, run by bash with REPO_ROOT a throwaway folder.
 */
function driftPortLines() {
  const lines = DRIFT_SCRIPT.split("\n");
  const start = lines.indexOf('if [ -f "${REPO_ROOT}/config.env" ]; then');
  const end = lines.findIndex((line) => {
    return line.startsWith("export DATABASE_MIGRATIONS_PORT=");
  });

  expect(start).toBeGreaterThan(-1);
  expect(end).toBeGreaterThan(start);

  return lines.slice(start, end + 1).join("\n");
}

function runDriftPort({ config, env }) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-drift-"));

  try {
    if (config !== null) {
      fs.writeFileSync(path.join(directory, "config.env"), config);
    }

    const result = spawnSync(
      "bash",
      [
        "--norc",
        "-c",
        `set -uo pipefail\nREPO_ROOT="$1"\n${driftPortLines()}\nprintf "%s" "$DATABASE_MIGRATIONS_HOST:$DATABASE_MIGRATIONS_PORT"`,
        "drift",
        directory,
      ],
      {
        encoding: "utf8",
        env: Object.assign({ PATH: process.env.PATH }, env || {}),
      },
    );

    return {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

describe("npm run check-postgres-schema-drift reaches PostgreSQL where the stack publishes it", () => {
  test.each([
    ["no config.env and nothing exported: 5400", null, {}, "localhost:5400"],
    [
      "config.env's DATABASE_PUBLISHED_PORT",
      "DATABASE_PUBLISHED_PORT=5401\n",
      {},
      "localhost:5401",
    ],
    [
      "an empty DATABASE_MIGRATIONS_PORT, as config.cloud.example.env has it, follows the published port",
      "DATABASE_MIGRATIONS_PORT=\nDATABASE_PUBLISHED_PORT=5401\n",
      {},
      "localhost:5401",
    ],
    [
      "DATABASE_MIGRATIONS_PORT in config.env wins",
      "DATABASE_MIGRATIONS_PORT=5402\nDATABASE_PUBLISHED_PORT=5401\n",
      {},
      "localhost:5402",
    ],
    [
      "one exported for a throwaway database wins over config.env (the CI job, a one-off run)",
      "DATABASE_MIGRATIONS_PORT=5402\nDATABASE_PUBLISHED_PORT=5401\n",
      { DATABASE_MIGRATIONS_PORT: "55432" },
      "localhost:55432",
    ],
    ["config.example.env as it is", TEMPLATE, {}, "localhost:5400"],
  ])("%s", (_name, config, env, expected) => {
    const run = runDriftPort({ config, env });

    expect(run.stderr).toBe("");
    expect(run.status).toBe(0);
    expect(run.stdout).toBe(expected);
  });
});

describe("no root script reaches PostgreSQL on a port of its own", () => {
  test("every 5400 in package.json's scripts is DATABASE_PUBLISHED_PORT's default", () => {
    for (const [name, script] of Object.entries(ROOT_PACKAGE.scripts)) {
      const ports = script.split("5400").length - 1;
      const defaults =
        script.split("${DATABASE_PUBLISHED_PORT:-5400}").length - 1;

      expect({ name, ports }).toEqual({ name, ports: defaults });
    }
  });
});
