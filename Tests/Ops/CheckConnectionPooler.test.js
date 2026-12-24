"use strict";

/**
 * Scripts/Install/CheckConnectionPooler.js, a step of `npm start` before
 * Compose replaces anything (#17259): the Rust server cannot start behind a
 * connection pooler that does not keep prepared statements, where the
 * Node.js release before it ran, so an update asks first.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  CHECK_COMMAND,
  LOST_STATEMENTS,
  checkConnectionPooler,
} = require("../../Scripts/Install/CheckConnectionPooler");
const { startStepsOf } = require("../../Scripts/Install/Upgrade");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ASK_RUNNING = "docker compose ps --quiet app";
const ASK_POOLER = ["docker"].concat(CHECK_COMMAND).join(" ");
const POOLED =
  "DATABASE_HOST=pooler.example.com\nDATABASE_PORT=6432\nHOST=oneuptime.example.com\n";
const REFUSED = {
  status: 1,
  stdout: "",
  stderr:
    "could not use PostgreSQL at pooler.example.com:6432 (DATABASE_HOST, DATABASE_PORT): The connection pooler in front of PostgreSQL does not keep prepared statements.\n",
};

/*
 * The step in a folder with `config` as its config.env, and a Docker whose
 * app container runs or not, and whose new image answers `asked`.
 */
function check(config, given) {
  const world = Object.assign({ runs: true, asked: REFUSED }, given || {});
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-pooler-"));
  const calls = [];
  const lines = [];

  try {
    fs.writeFileSync(path.join(directory, "config.env"), config);
    const goesOn = checkConnectionPooler({
      cwd: directory,
      env: {},
      log: (line) => {
        lines.push(line);
      },
      runCommand: (command, args, options) => {
        const line = [command].concat(args).join(" ");

        calls.push(line);
        expect(options.env.HOST).toBe("oneuptime.example.com");

        return line === ASK_RUNNING
          ? { status: 0, stdout: world.runs ? "a".repeat(64) : "", stderr: "" }
          : world.asked;
      },
    });

    return { goesOn: goesOn, calls: calls, text: lines.join("\n") };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

describe("npm start asks before it replaces a release that runs", () => {
  test("a pooler that keeps no prepared statements stops it, with what to set", () => {
    const result = check(POOLED);

    expect(result.goesOn).toBe(false);
    expect(result.calls).toEqual([ASK_RUNNING, ASK_POOLER]);
    expect(result.text).toContain(
      "✗ The connection pooler at pooler.example.com:6432 (DATABASE_HOST in config.env) does not keep prepared statements",
    );
    expect(result.text).toContain("Set max_prepared_statements to 200");
    expect(result.text).toContain("The release that runs was left running.");
  });

  test.each([
    ["one that keeps them", { status: 0, stdout: '{"postgres":"ok"}' }],
    [
      "a PostgreSQL that is away",
      { status: 1, stderr: "could not use PostgreSQL: connection refused" },
    ],
    [
      "an image that does not know the question",
      { status: 2, stderr: "error: unexpected argument '--check-connection'" },
    ],
    ["a Docker that does not answer", { status: null, error: new Error("") }],
  ])("%s does not", (_name, asked) => {
    const result = check(POOLED, { asked: asked });

    expect(result.calls).toEqual([ASK_RUNNING, ASK_POOLER]);
    expect(result.goesOn).toBe(true);
    expect(result.text).toBe("");
  });

  test("nothing is asked while nothing runs, nor of Compose's own PostgreSQL and PgBouncer", () => {
    expect(check(POOLED, { runs: false }).calls).toEqual([ASK_RUNNING]);

    for (const host of ["postgres", "pgbouncer"]) {
      const result = check(
        `DATABASE_HOST=${host}\nHOST=oneuptime.example.com\n`,
      );

      expect(result.goesOn).toBe(true);
      expect(result.calls).toEqual([]);
    }
  });

  test("it is a step of npm start before anything stops, which npm run update and npm run upgrade run", () => {
    const { before } = startStepsOf(REPO_ROOT, fs);
    const at = before.indexOf(
      "node ./Scripts/Install/CheckConnectionPooler.js",
    );

    expect(at).toBeGreaterThan(-1);
    expect(at).toBeLessThan(
      before.indexOf("node ./Scripts/Install/StopTurnedOffServices.js"),
    );
  });

  test("it knows the answer by the server's own words", () => {
    // Said by the server, and read by oneuptime update as by this step.
    for (const file of ["ou-db-pg/src/pooler.rs", "ou-ops/src/update.rs"]) {
      expect(
        fs.readFileSync(path.join(REPO_ROOT, "rust/crates", file), "utf8"),
      ).toContain(LOST_STATEMENTS);
    }
  });
});
