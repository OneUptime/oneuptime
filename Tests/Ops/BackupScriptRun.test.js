"use strict";

/**
 * `npm run backup` tells the server how it went (Scripts/Install/
 * BackupScriptRun.js, #7026), so the Admin Dashboard's Server Setup measures
 * the server's backups instead of asking.
 *
 * Its rules, each tested here:
 *   - a backup is a dump pg_dump finished that is not empty; what the server
 *     is told is that, and the dump's size, nothing else;
 *   - it asks the ingress on this server (ONEUPTIME_HTTP_PORT), never HOST,
 *     where it is published and under the name localhost, which the ingress
 *     serves OneUptime under whatever address it listens on (#10024),
 *     with the cluster key from config.env in the clusterkey header,
 *     URI-encoded - and with no key of its own (empty, or still the
 *     placeholder) it asks nothing;
 *   - rollout: an older server (404), a key it refuses, a server that is
 *     down, each said in one line, and never a failed backup; a redirect is
 *     never followed, so the key's header goes nowhere else;
 *   - it never changes how the backup went: backup.sh ignores its exit code
 *     (BackupRestoreScripts holds that).
 *
 * The whole run once with stubs, and as backup.sh runs it - the script,
 * with node, its settings in the environment - against real HTTP servers.
 */

const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { execFile } = require("child_process");
const {
  BACKUP_SCRIPT_RUN_PATH,
  CLICKHOUSE_OUTCOMES,
  OFFSITE_OUTCOMES,
  REFUSALS,
  VERIFY_OUTCOMES,
  backupOutcomeOf,
  describeAnswer,
  optionsOf,
  run,
} = require("../../Scripts/Install/BackupScriptRun");

const REPO_ROOT = path.resolve(__dirname, "../..");
const TOOL = path.join(REPO_ROOT, "Scripts/Install/BackupScriptRun.js");
const SECRET = "Ab+c/d=e@f&g%h-" + "a".repeat(40);

describe("how the run went", () => {
  test("a backup is a dump pg_dump finished that is not empty", () => {
    expect(backupOutcomeOf("0", 4096)).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
    });
    expect(backupOutcomeOf(0, 1)).toEqual({ succeeded: true, sizeInBytes: 1 });
  });

  test("pg_dump failed, wrote nothing, or wrote an empty file: a failed run, with no size", () => {
    expect(backupOutcomeOf("1", 4096)).toEqual({
      succeeded: false,
      sizeInBytes: null,
    });
    expect(backupOutcomeOf("0", 0)).toEqual({
      succeeded: false,
      sizeInBytes: null,
    });
    expect(backupOutcomeOf("0", null)).toEqual({
      succeeded: false,
      sizeInBytes: null,
    });
    expect(backupOutcomeOf(undefined, 10)).toEqual({
      succeeded: false,
      sizeInBytes: null,
    });
  });

  /*
   * #12910: the ClickHouse part used to change backup.sh's exit status
   * alone, so the server heard "succeeded" from a run whose telemetry
   * backup failed. `succeeded` stays pg_dump's; ClickHouse is said beside it.
   */
  test("how the ClickHouse part went is said beside pg_dump's outcome, never in place of it", () => {
    expect(backupOutcomeOf("0", 4096, "failed")).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
      clickhouse: "failed",
    });
    expect(backupOutcomeOf("0", 4096, "ok")).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
      clickhouse: "ok",
    });
    expect(backupOutcomeOf("1", null, "skipped")).toEqual({
      succeeded: false,
      sizeInBytes: null,
      clickhouse: "skipped",
    });
  });

  test("a ClickHouse outcome that is not ok, failed or skipped is left out, as an older backup.sh leaves it out", () => {
    expect(CLICKHOUSE_OUTCOMES).toEqual(["ok", "failed", "skipped"]);

    for (const clickhouse of [undefined, "", "FAILED", "true", "1"]) {
      expect(backupOutcomeOf("0", 10, clickhouse)).toEqual({
        succeeded: true,
        sizeInBytes: 10,
      });
    }
  });

  test("why a run made no dump - no room for it (#12897) - is said of a failed run alone, and only as one of the reasons there are", () => {
    expect(REFUSALS).toEqual(["no-room"]);
    expect(backupOutcomeOf("1", null, "skipped", "no-room")).toEqual({
      succeeded: false,
      sizeInBytes: null,
      clickhouse: "skipped",
      refused: "no-room",
    });

    // A run that made its dump was not refused; a reason that is none is left out.
    expect(backupOutcomeOf("0", 10, "skipped", "no-room")).toEqual({
      succeeded: true,
      sizeInBytes: 10,
      clickhouse: "skipped",
    });
    for (const refused of [undefined, "", "NO-ROOM", "disk"]) {
      expect(backupOutcomeOf("1", null, undefined, refused)).toEqual({
        succeeded: false,
        sizeInBytes: null,
      });
    }
  });

  /*
   * #12899: a copy off the server that failed is no failed backup:
   * `succeeded` stays pg_dump's, and how the copy went is said beside it.
   */
  test("how the copy off the server went is said beside pg_dump's outcome, never in place of it", () => {
    expect(OFFSITE_OUTCOMES).toEqual([
      "ok",
      "failed",
      "skipped",
      "clickhouse-not-copied",
    ]);
    expect(backupOutcomeOf("0", 4096, "skipped", undefined, "failed")).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
      clickhouse: "skipped",
      offsite: "failed",
    });
    expect(backupOutcomeOf("0", 4096, "ok", undefined, "ok")).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
      clickhouse: "ok",
      offsite: "ok",
    });
    expect(backupOutcomeOf("1", null, "skipped", "no-room", "skipped")).toEqual(
      {
        succeeded: false,
        sizeInBytes: null,
        clickhouse: "skipped",
        refused: "no-room",
        offsite: "skipped",
      },
    );

    // #13028: copied, with ClickHouse's native backup where ClickHouse wrote it.
    expect(
      backupOutcomeOf("0", 4096, "ok", undefined, "clickhouse-not-copied"),
    ).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
      clickhouse: "ok",
      offsite: "clickhouse-not-copied",
    });

    // One that is not ok, failed or skipped is left out, as an older backup.sh leaves it out.
    for (const offsite of [undefined, "", "true", "FAILED"]) {
      expect(backupOutcomeOf("0", 10, undefined, undefined, offsite)).toEqual({
        succeeded: true,
        sizeInBytes: 10,
      });
    }
  });

  test("the options after the dump are --name=value; anything else is ignored", () => {
    expect(
      optionsOf(["--clickhouse=failed", "stray", "-x", "--offsite=true"]),
    ).toEqual({ clickhouse: "failed", offsite: "true" });
    expect(optionsOf(undefined)).toEqual({});
  });

  test("how the restore check went is said of a run that made its dump, with its whole seconds, and whether checks run weekly (#12907)", () => {
    expect(VERIFY_OUTCOMES).toEqual(["ok", "failed", "unchecked"]);
    expect(
      backupOutcomeOf("0", 4096, "skipped", undefined, "skipped", {
        verified: "ok",
        verifySeconds: "754",
        verifyWeekly: "true",
      }),
    ).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
      clickhouse: "skipped",
      offsite: "skipped",
      verified: "ok",
      verifySeconds: 754,
      verifyWeekly: true,
    });
    expect(
      backupOutcomeOf("0", 4096, undefined, undefined, undefined, {
        verified: "failed",
        verifySeconds: "3",
      }),
    ).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
      verified: "failed",
      verifySeconds: 3,
    });

    // A check that could not run took no time to restore.
    expect(
      backupOutcomeOf("0", 4096, undefined, undefined, undefined, {
        verified: "unchecked",
        verifySeconds: "3",
      }),
    ).toEqual({ succeeded: true, sizeInBytes: 4096, verified: "unchecked" });

    // A run that made no dump checked nothing; weekly checks are still said.
    expect(
      backupOutcomeOf("1", null, undefined, undefined, undefined, {
        verified: "ok",
        verifySeconds: "3",
        verifyWeekly: "true",
      }),
    ).toEqual({ succeeded: false, sizeInBytes: null, verifyWeekly: true });

    // What is not one of them is left out, as an older backup.sh leaves it out.
    for (const verify of [
      undefined,
      {},
      { verified: "OK" },
      { verified: "passed", verifySeconds: "3" },
      { verifyWeekly: "yes" },
    ]) {
      expect(
        backupOutcomeOf("0", 10, undefined, undefined, undefined, verify),
      ).toEqual({ succeeded: true, sizeInBytes: 10 });
    }

    for (const verifySeconds of ["", "-1", "1.5", "12s", "1234567890"]) {
      expect(
        backupOutcomeOf("0", 10, undefined, undefined, undefined, {
          verified: "ok",
          verifySeconds,
        }),
      ).toEqual({ succeeded: true, sizeInBytes: 10, verified: "ok" });
    }
  });
});

describe("what it says", () => {
  const SUCCEEDED = { succeeded: true, sizeInBytes: 10 };
  const FAILED = { succeeded: false, sizeInBytes: null };

  test("told: where to see it", () => {
    expect(
      describeAnswer({ status: 200 }, SUCCEEDED, "http://localhost"),
    ).toEqual({
      told: true,
      line: "OneUptime was told about this backup: Server Setup in the Admin Dashboard shows when the last one finished.",
    });
    expect(
      describeAnswer({ status: 200 }, FAILED, "http://localhost").line,
    ).toBe(
      "OneUptime was told that this backup failed: Server Setup in the Admin Dashboard says so until a backup succeeds.",
    );
  });

  test("told of a run refused for lack of disk space: says so (#12897)", () => {
    expect(
      describeAnswer(
        { status: 200 },
        { succeeded: false, sizeInBytes: null, refused: "no-room" },
        "http://localhost",
      ),
    ).toEqual({
      told: true,
      line: "OneUptime was told that this backup failed for lack of disk space: Server Setup in the Admin Dashboard says so until a backup succeeds.",
    });
  });

  test("told of a ClickHouse part that failed: says so, and that Server Setup shows it", () => {
    expect(
      describeAnswer(
        { status: 200 },
        { succeeded: true, sizeInBytes: 10, clickhouse: "failed" },
        "http://localhost",
      ),
    ).toEqual({
      told: true,
      line: "OneUptime was told that the ClickHouse part of this backup failed: Server Setup in the Admin Dashboard says so until a backup succeeds.",
    });
    // A run whose ClickHouse part was backed up, or not asked for, reads as before.
    for (const clickhouse of ["ok", "skipped"]) {
      expect(
        describeAnswer(
          { status: 200 },
          { succeeded: true, sizeInBytes: 10, clickhouse: clickhouse },
          "http://localhost",
        ).line,
      ).toBe(
        "OneUptime was told about this backup: Server Setup in the Admin Dashboard shows when the last one finished.",
      );
    }
  });

  test("told of a copy off the server that failed: says the backup succeeded, and the copy did not (#12899)", () => {
    expect(
      describeAnswer(
        { status: 200 },
        { succeeded: true, sizeInBytes: 10, offsite: "failed" },
        "http://localhost",
      ),
    ).toEqual({
      told: true,
      line: "OneUptime was told that this backup succeeded, and that copying it off the server failed: Server Setup in the Admin Dashboard says so until a backup is copied.",
    });
    // Copied, or with nowhere to copy to: as before.
    for (const offsite of ["ok", "skipped"]) {
      expect(
        describeAnswer(
          { status: 200 },
          { succeeded: true, sizeInBytes: 10, offsite: offsite },
          "http://localhost",
        ).line,
      ).toBe(
        "OneUptime was told about this backup: Server Setup in the Admin Dashboard shows when the last one finished.",
      );
    }
    // A failed ClickHouse part is said first.
    expect(
      describeAnswer(
        { status: 200 },
        {
          succeeded: true,
          sizeInBytes: 10,
          clickhouse: "failed",
          offsite: "failed",
        },
        "http://localhost",
      ).line,
    ).toContain("the ClickHouse part of this backup failed");
  });

  test("told of a copy whose ClickHouse part stays where ClickHouse wrote it: says so, after anything that went wrong (#13028)", () => {
    expect(
      describeAnswer(
        { status: 200 },
        {
          succeeded: true,
          sizeInBytes: 10,
          clickhouse: "ok",
          offsite: "clickhouse-not-copied",
        },
        "http://localhost",
      ),
    ).toEqual({
      told: true,
      line: "OneUptime was told about this backup, and that its ClickHouse part stays where ClickHouse wrote it: Server Setup in the Admin Dashboard says so.",
    });
    // A restore check that failed is said first.
    expect(
      describeAnswer(
        { status: 200 },
        {
          succeeded: true,
          sizeInBytes: 10,
          offsite: "clickhouse-not-copied",
          verified: "failed",
        },
        "http://localhost",
      ).line,
    ).toContain("this backup does not restore");
  });

  test("told of a restore check: that the backup does not restore, that the check could not run, or that it restores (#12907)", () => {
    const said = (fields) => {
      return describeAnswer(
        { status: 200 },
        Object.assign({ succeeded: true, sizeInBytes: 10 }, fields),
        "http://localhost",
      ).line;
    };

    expect(said({ verified: "failed", verifySeconds: 3 })).toBe(
      "OneUptime was told that this backup does not restore: Server Setup in the Admin Dashboard says so until a restore check passes.",
    );
    expect(said({ verified: "unchecked" })).toBe(
      "OneUptime was told about this backup, and that its restore check could not run: Server Setup in the Admin Dashboard says so until a check passes.",
    );
    expect(said({ verified: "ok", verifySeconds: 3 })).toBe(
      "OneUptime was told about this backup, and that it restores: Server Setup in the Admin Dashboard shows when it was checked.",
    );

    // A backup that does not restore is said before a copy that failed; a check that could not run, after.
    expect(said({ verified: "failed", offsite: "failed" })).toContain(
      "this backup does not restore",
    );
    expect(said({ verified: "unchecked", offsite: "failed" })).toContain(
      "copying it off the server failed",
    );
  });

  test("an older server, a key it refused, one that failed, one that is down: not told, and why", () => {
    expect(
      describeAnswer({ status: 404 }, SUCCEEDED, "http://localhost"),
    ).toEqual({
      told: false,
      line: "This OneUptime does not record backups yet, so Server Setup still asks whether the server is backed up. Update it with npm run update, and the next backup tells it.",
    });
    expect(
      describeAnswer({ status: 400 }, SUCCEEDED, "http://localhost").line,
    ).toBe(
      "OneUptime did not accept ONEUPTIME_SECRET from config.env (HTTP 400), so it was not told about this backup. Run npm run doctor to see why.",
    );
    expect(
      describeAnswer({ status: 503 }, SUCCEEDED, "http://localhost").line,
    ).toBe(
      "OneUptime could not record this backup (HTTP 503). Run npm run doctor to see why.",
    );
    expect(
      describeAnswer(
        { error: "ECONNREFUSED" },
        SUCCEEDED,
        "http://localhost:8080",
      ),
    ).toEqual({
      told: false,
      line: "OneUptime did not answer at http://localhost:8080 (ECONNREFUSED), so it was not told about this backup. Start it with npm start, and the next backup tells it.",
    });
  });

  test("never the key, in any line", () => {
    for (const answer of [
      { status: 200 },
      { status: 400 },
      { status: 404 },
      { status: 500 },
      { error: "ETIMEDOUT" },
    ]) {
      expect(
        describeAnswer(answer, SUCCEEDED, "http://localhost").line,
      ).not.toContain(SECRET);
    }
  });
});

describe("whom it asks, with what", () => {
  const stubbed = (env, size) => {
    const asked = [];
    const printed = [];

    return {
      asked,
      printed,
      given: {
        argv: ["0", "/srv/oneuptime/Backups/db-17.backup"],
        env: env,
        print: (line) => {
          printed.push(line);
        },
        sizeOf: () => {
          return size;
        },
        request: async (url, options) => {
          asked.push({ url, options });
          return { status: 200, json: { recorded: true } };
        },
      },
    };
  };

  test("the ingress on this server, with the key URI-encoded in the clusterkey header, and how it went as the body", async () => {
    const run_ = stubbed(
      {
        ONEUPTIME_SECRET: SECRET,
        ONEUPTIME_HTTP_PORT: "8080",
        HOST: "oneuptime.example.com",
      },
      7340032,
    );

    expect(await run(run_.given)).toBe(0);
    expect(run_.asked).toEqual([
      {
        url: `http://localhost:8080${BACKUP_SCRIPT_RUN_PATH}`,
        options: {
          method: "POST",
          headers: {
            Host: "localhost:8080",
            clusterkey: encodeURIComponent(SECRET),
          },
          body: { succeeded: true, sizeInBytes: 7340032 },
        },
      },
    ]);
    // Never HOST, and never the key but in its header.
    expect(JSON.stringify(run_.asked)).not.toContain("oneuptime.example.com");
    expect(JSON.stringify(run_.asked[0].options.body)).not.toContain("Ab+c");
    expect(run_.asked[0].url).not.toContain("Ab");
    expect(run_.printed).toEqual([
      "OneUptime was told about this backup: Server Setup in the Admin Dashboard shows when the last one finished.",
    ]);
  });

  test("the ingress where config.env moved it, and port 80 when it says nothing", async () => {
    const moved = stubbed(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: "127.0.0.1:8443" },
      1,
    );
    await run(moved.given);
    // Where it is published, under localhost: by 127.0.0.1 the ingress serves a status page's domain.
    expect(moved.asked[0].url).toBe(
      "http://127.0.0.1:8443/api/admin/health/backup-run",
    );
    expect(moved.asked[0].options.headers.Host).toBe("localhost:8443");

    const unset = stubbed({ ONEUPTIME_SECRET: SECRET }, 1);
    await run(unset.given);
    expect(unset.asked[0].url).toBe(
      "http://localhost/api/admin/health/backup-run",
    );
    expect(unset.asked[0].options.headers.Host).toBe("localhost");
  });

  test.each([
    ["8080", "http://localhost:8080", "localhost:8080"],
    ["0.0.0.0:8080", "http://localhost:8080", "localhost:8080"],
    // Docker publishes :: on IPv6 alone.
    ["[::]:8080", "http://[::1]:8080", "localhost:8080"],
    ["127.0.0.1:80", "http://127.0.0.1", "localhost"],
    ["[::1]:8080", "http://[::1]:8080", "localhost:8080"],
    ["::1:8080", "http://[::1]:8080", "localhost:8080"],
    ["10.0.0.5:8080", "http://10.0.0.5:8080", "localhost:8080"],
    ["2001:db8::5:8080", "http://[2001:db8::5]:8080", "localhost:8080"],
  ])(
    "ONEUPTIME_HTTP_PORT=%s: it connects to %s and sends Host: %s",
    async (setting, origin, host) => {
      const asked = stubbed(
        { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: setting },
        1,
      );

      await run(asked.given);
      expect(asked.asked).toHaveLength(1);
      expect(asked.asked[0].url).toBe(`${origin}${BACKUP_SCRIPT_RUN_PATH}`);
      expect(new URL(asked.asked[0].url).pathname).toBe(BACKUP_SCRIPT_RUN_PATH);
      expect(asked.asked[0].options.headers.Host).toBe(host);
    },
  );

  test("no key of its own - empty, or still the placeholder - and it asks nothing", async () => {
    for (const secret of ["", "   ", "please-change-this-to-random-value"]) {
      const run_ = stubbed({ ONEUPTIME_SECRET: secret }, 10);

      expect(await run(run_.given)).toBe(1);
      expect(run_.asked).toEqual([]);
      expect(run_.printed).toEqual([
        "config.env has no ONEUPTIME_SECRET of its own, so OneUptime was not told about this backup. npm start sets one.",
      ]);
    }
  });
});

/*
 * As backup.sh runs it - `node ./Scripts/Install/BackupScriptRun.js
 * <status> <file>`, config.env's settings in its environment - against
 * servers on this machine.
 */
describe("run as backup.sh runs it", () => {
  let directory;
  let servers = [];

  const serve = async (handler) => {
    const server = http.createServer(handler);
    await new Promise((resolve) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    servers.push(server);
    return server.address().port;
  };

  const runTool = (env, args) => {
    return new Promise((resolve) => {
      execFile(
        process.execPath,
        [TOOL, ...args],
        {
          cwd: directory,
          encoding: "utf8",
          env: { PATH: process.env.PATH || "", ...env },
          timeout: 30000,
        },
        (error, stdout) => {
          resolve({ code: error ? error.code : 0, stdout: stdout });
        },
      );
    });
  };

  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "backup-script-run-"));
    fs.writeFileSync(path.join(directory, "db-17.backup"), "PGDMP 12345");
  });

  afterEach(async () => {
    for (const server of servers) {
      await new Promise((resolve) => {
        server.close(resolve);
      });
    }
    servers = [];
    fs.rmSync(directory, { recursive: true, force: true });
  });

  test("a new server records it: the body, the header, and the line", async () => {
    const received = [];
    const port = await serve((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        received.push({
          method: req.method,
          url: req.url,
          host: req.headers["host"],
          clusterkey: req.headers["clusterkey"],
          body: JSON.parse(body),
        });
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ recorded: true }));
      });
    });

    const result = await runTool(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: `127.0.0.1:${port}` },
      ["0", path.join(directory, "db-17.backup")],
    );

    expect(result.code).toBe(0);
    expect(result.stdout).toContain("OneUptime was told about this backup");
    expect(received).toEqual([
      {
        method: "POST",
        url: "/api/admin/health/backup-run",
        // At 127.0.0.1, where it is published, under the name the ingress serves OneUptime under.
        host: `localhost:${port}`,
        clusterkey: encodeURIComponent(SECRET),
        body: { succeeded: true, sizeInBytes: "PGDMP 12345".length },
      },
    ]);
  });

  test("a failed dump is told as failed", async () => {
    const received = [];
    const port = await serve((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        received.push(JSON.parse(body));
        res.writeHead(200, { "content-type": "application/json" });
        res.end("{}");
      });
    });

    const result = await runTool(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: `127.0.0.1:${port}` },
      ["1", path.join(directory, "db-17.backup")],
    );

    expect(result.stdout).toContain(
      "OneUptime was told that this backup failed",
    );
    expect(received).toEqual([{ succeeded: false, sizeInBytes: null }]);
  });

  test("a run whose ClickHouse part failed is told so, beside pg_dump's success", async () => {
    const received = [];
    const port = await serve((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        received.push(JSON.parse(body));
        res.writeHead(200, { "content-type": "application/json" });
        res.end("{}");
      });
    });

    const result = await runTool(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: `127.0.0.1:${port}` },
      ["0", path.join(directory, "db-17.backup"), "--clickhouse=failed"],
    );

    expect(result.code).toBe(0);
    expect(result.stdout).toContain(
      "OneUptime was told that the ClickHouse part of this backup failed",
    );
    expect(received).toEqual([
      {
        succeeded: true,
        sizeInBytes: "PGDMP 12345".length,
        clickhouse: "failed",
      },
    ]);
  });

  test("a run refused for lack of disk space is told so (#12897)", async () => {
    const received = [];
    const port = await serve((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        received.push(JSON.parse(body));
        res.writeHead(200, { "content-type": "application/json" });
        res.end("{}");
      });
    });

    const result = await runTool(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: `127.0.0.1:${port}` },
      [
        "1",
        path.join(directory, "db-18.backup"),
        "--clickhouse=skipped",
        "--refused=no-room",
      ],
    );

    expect(result.code).toBe(0);
    expect(result.stdout).toContain(
      "OneUptime was told that this backup failed for lack of disk space",
    );
    expect(received).toEqual([
      {
        succeeded: false,
        sizeInBytes: null,
        clickhouse: "skipped",
        refused: "no-room",
      },
    ]);
  });

  test("a run whose copy off the server failed is told so, beside pg_dump's success (#12899)", async () => {
    const received = [];
    const port = await serve((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        received.push(JSON.parse(body));
        res.writeHead(200, { "content-type": "application/json" });
        res.end("{}");
      });
    });

    const result = await runTool(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: `127.0.0.1:${port}` },
      [
        "0",
        path.join(directory, "db-17.backup"),
        "--clickhouse=skipped",
        "--offsite=failed",
      ],
    );

    expect(result.code).toBe(0);
    expect(result.stdout).toContain(
      "OneUptime was told that this backup succeeded, and that copying it off the server failed",
    );
    expect(received).toEqual([
      {
        succeeded: true,
        sizeInBytes: "PGDMP 12345".length,
        clickhouse: "skipped",
        offsite: "failed",
      },
    ]);
  });

  test("a run whose dump did not restore is told so, with how long the restore ran (#12907)", async () => {
    const received = [];
    const port = await serve((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        received.push(JSON.parse(body));
        res.writeHead(200, { "content-type": "application/json" });
        res.end("{}");
      });
    });

    const result = await runTool(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: `127.0.0.1:${port}` },
      [
        "0",
        path.join(directory, "db-17.backup"),
        "--clickhouse=skipped",
        "--offsite=skipped",
        "--verified=failed",
        "--verify-seconds=41",
        "--verify-weekly=true",
      ],
    );

    expect(result.code).toBe(0);
    expect(result.stdout).toContain(
      "OneUptime was told that this backup does not restore",
    );
    expect(received).toEqual([
      {
        succeeded: true,
        sizeInBytes: "PGDMP 12345".length,
        clickhouse: "skipped",
        offsite: "skipped",
        verified: "failed",
        verifySeconds: 41,
        verifyWeekly: true,
      },
    ]);
  });

  /*
   * An older server reads `succeeded` and `sizeInBytes` and nothing else the
   * body holds (its readBackupScriptCheckIn, before #12910): the newer
   * check-in is taken, and kept, as the run that backed up PostgreSQL.
   */
  test("rollout: an older server still takes the check-in, reading what it always read", async () => {
    const kept = [];
    const port = await serve((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        const parsed = JSON.parse(body);

        if (typeof parsed.succeeded !== "boolean") {
          res.writeHead(400, { "content-type": "application/json" });
          res.end("{}");
          return;
        }

        kept.push({
          succeeded: parsed.succeeded,
          sizeInBytes: parsed.succeeded ? parsed.sizeInBytes : null,
        });
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ recorded: true }));
      });
    });

    const result = await runTool(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: `127.0.0.1:${port}` },
      ["0", path.join(directory, "db-17.backup"), "--clickhouse=ok"],
    );

    expect(result.code).toBe(0);
    expect(kept).toEqual([
      { succeeded: true, sizeInBytes: "PGDMP 12345".length },
    ]);
  });

  test("rollout: a server from before the route answers 404, and the script says to update it", async () => {
    const port = await serve((_req, res) => {
      res.writeHead(404, { "content-type": "text/html" });
      res.end("<html>Page not found</html>");
    });

    const result = await runTool(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: `127.0.0.1:${port}` },
      ["0", path.join(directory, "db-17.backup")],
    );

    expect(result.code).toBe(1);
    expect(result.stdout).toContain(
      "This OneUptime does not record backups yet",
    );
  });

  test("a server that is down: one line, and never the key", async () => {
    const port = await serve(() => {});
    await new Promise((resolve) => {
      servers.pop().close(resolve);
    });

    const result = await runTool(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: `127.0.0.1:${port}` },
      ["0", path.join(directory, "db-17.backup")],
    );

    expect(result.code).toBe(1);
    // Where ONEUPTIME_HTTP_PORT publishes the ingress, as it was asked there.
    expect(result.stdout).toContain(
      `OneUptime did not answer at http://127.0.0.1:${port} (ECONNREFUSED)`,
    );
    expect(result.stdout).not.toContain("Ab+c");
  });

  test("a redirect is never followed: the key's header goes nowhere else", async () => {
    const elsewhere = [];
    const otherPort = await serve((req, res) => {
      elsewhere.push(req.headers["clusterkey"]);
      res.writeHead(200);
      res.end("{}");
    });
    const port = await serve((_req, res) => {
      res.writeHead(307, {
        location: `http://127.0.0.1:${otherPort}/api/admin/health/backup-run`,
      });
      res.end();
    });

    const result = await runTool(
      { ONEUPTIME_SECRET: SECRET, ONEUPTIME_HTTP_PORT: `127.0.0.1:${port}` },
      ["0", path.join(directory, "db-17.backup")],
    );

    expect(elsewhere).toEqual([]);
    expect(result.stdout).toContain("(HTTP 307)");
  });
});
