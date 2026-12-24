"use strict";

/**
 * Scripts/Install/CheckConnectionPooler.js, a step of `npm start` before
 * Compose replaces anything (#17259): the Rust server cannot start behind a
 * connection pooler that does not keep prepared statements, where the
 * Node.js release before it ran, nor while it refuses the certificate of a
 * datastore (#17370), so an update asks first.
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
const EXPIRED =
  "could not use Valkey at valkey.example.com:6380: TLS failed: its certificate has expired (CERT_HAS_EXPIRED). Check the dates of Valkey's certificate, and renew it if this server's clock is right.";
const NOT_SIGNED =
  "could not use ClickHouse at clickhouse.example.com:8443: TLS failed: no CA this server trusts signed its certificate (UNABLE_TO_VERIFY_LEAF_SIGNATURE). Check CLICKHOUSE_TLS_CA in config.env (Helm: externalClickhouse.tls.ca): it has to hold the CA that signed ClickHouse's certificate, or that certificate itself if it is self-signed.";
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

  test("a certificate this release refuses stops it, each with what to set", () => {
    const result = check(
      "DATABASE_HOST=postgres\nVALKEY_TLS_ENABLED=true\nHOST=oneuptime.example.com\n",
      {
        asked: {
          status: 1,
          stdout: "",
          stderr: ` Container oneuptime-app-run Created\n${NOT_SIGNED}\n${EXPIRED}\n`,
        },
      },
    );

    expect(result.goesOn).toBe(false);
    expect(result.calls).toEqual([ASK_RUNNING, ASK_POOLER]);
    expect(result.text.split("\n")).toEqual([
      // As Compose reads it: without the Helm chart's names.
      "  ✗ This release could not use ClickHouse at clickhouse.example.com:8443: TLS failed: no CA this server trusts signed its certificate (UNABLE_TO_VERIFY_LEAF_SIGNATURE). Check CLICKHOUSE_TLS_CA in config.env: it has to hold the CA that signed ClickHouse's certificate, or that certificate itself if it is self-signed. Then run npm start. The release that runs was left running.",
      "  ✗ This release could not use Valkey at valkey.example.com:6380: TLS failed: its certificate has expired (CERT_HAS_EXPIRED). Check the dates of Valkey's certificate, and renew it if this server's clock is right. Then run npm start. The release that runs was left running.",
    ]);
  });

  test.each([
    ["DATABASE_SSL_ENABLED=true", true],
    ["DATABASE_SSL_CA=-----BEGIN CERTIFICATE-----", true],
    ["VALKEY_TLS_CA=-----BEGIN CERTIFICATE-----", true],
    ["REDIS_TLS_ENABLED=true", true],
    ["CLICKHOUSE_IS_HOST_HTTPS=true", true],
    ["CLICKHOUSE_TLS_CERT=-----BEGIN CERTIFICATE-----", true],
    // As config.example.env has them, with no TLS.
    [
      "DATABASE_SSL_REJECT_UNAUTHORIZED=true\nDATABASE_SSL_ENABLED=\nVALKEY_TLS_ENABLED=false",
      false,
    ],
  ])("with %s, Compose's own datastores are asked: %s", (setting, asked) => {
    const result = check(
      `DATABASE_HOST=postgres\n${setting}\nHOST=oneuptime.example.com\n`,
      { asked: { status: 0, stdout: '{"postgres":"ok"}', stderr: "" } },
    );

    expect(result.goesOn).toBe(true);
    expect(result.calls).toEqual(asked ? [ASK_RUNNING, ASK_POOLER] : []);
  });

  test.each([
    ["one that keeps them", { status: 0, stdout: '{"postgres":"ok"}' }],
    [
      "a PostgreSQL that is away",
      { status: 1, stderr: "could not use PostgreSQL: connection refused" },
    ],
    [
      "one that hung up during the TLS handshake",
      {
        status: 1,
        stderr:
          "could not use PostgreSQL at db.example.com:5432 (DATABASE_HOST, DATABASE_PORT): the connection was closed during the TLS handshake (ECONNRESET)",
      },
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
    for (const [file, words] of [
      ["crates/ou-db-pg/src/pooler.rs", LOST_STATEMENTS],
      ["crates/ou-ops/src/update.rs", LOST_STATEMENTS],
      ["crates/ou-admin/src/datastore_failure.rs", '"TLS failed: '],
      ["bins/oneuptime/src/datastores.rs", '"could not use {} at {target}: '],
      ["crates/ou-ops/src/update.rs", '"could not use "'],
    ]) {
      expect(
        fs.readFileSync(path.join(REPO_ROOT, "rust", file), "utf8"),
      ).toContain(words);
    }
  });
});
