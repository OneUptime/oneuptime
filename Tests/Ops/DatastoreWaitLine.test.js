"use strict";

/**
 * While the app starts, it waits for PostgreSQL, Valkey and ClickHouse until
 * each answers, and logs one line each round that says which one, why, and
 * what to check (#12920, packages/Common/Server/Infrastructure/DatastoreWait.ts).
 * `npm run doctor` (Scripts/Install/DatastoreWaitLine.js) and, on
 * Kubernetes, HelmChart/Public/diagnose.sh read that line and say the same
 * cause. These feed both the lines the app logs.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  datastoreWaitOf,
  linesSinceDatastoreWait,
  composeCheckOf,
  datastoreWaitFindingOf,
} = require("../../Scripts/Install/DatastoreWaitLine");
const { serviceFindings } = require("../../Scripts/Install/Doctor");

const REPO_ROOT = path.resolve(__dirname, "../..");
const DIAGNOSE = path.join(REPO_ROOT, "HelmChart/Public/diagnose.sh");

// The line the issue gives as its example: a wrong Valkey password.
const WRONG_PASSWORD =
  "Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.";

// ClickHouse still starting after a reboot: refused, with what to check.
const CLICKHOUSE_REFUSED =
  "Waiting for ClickHouse at clickhouse:8123: connection refused (ECONNREFUSED). Check that ClickHouse is running, and CLICKHOUSE_HOST and CLICKHOUSE_PORT in config.env (Helm: externalClickhouse.host and externalClickhouse.port). Trying again in 30 s.";

// PostgreSQL starting up: nothing to check, only to wait.
const POSTGRES_STARTING =
  "Waiting for PostgreSQL at postgres:5432: starting up (57P03). Trying again in 5 s.";

// A connection pooler that loses the server's prepared statements (#17259).
const POOLER_LOSES_STATEMENTS =
  "Waiting for PostgreSQL at pooler.example.com:6432: the connection pooler in front of it does not keep prepared statements (42P05). Check max_prepared_statements in PgBouncer, and set it to 200 (PgBouncer 1.21 or later), or connect to PostgreSQL directly with DATABASE_HOST and DATABASE_PORT in config.env (Helm: externalPostgres.host and externalPostgres.port). Trying again in 5 s.";

// A cause the app could not place keeps its own dots.
const UNKNOWN_WITH_DOTS =
  "Waiting for ClickHouse at ch.example.com:8443: unexpected error: getaddrinfo EBUSY ch.example.com. Trying again in 5 s.";

// A schema migration started, and not done (MigrationProgressLog.ts, #12884).
const MIGRATION_STARTED =
  "Applying schema migration AddFooIndex1809230000000 (3 of 12).";

// The doctor's own, which gives each finding its id (#12821).
const { finding } = require("../../Scripts/Install/DoctorFinding");

describe("the doctor reads the line", () => {
  test("which datastore, where, why, what to check, and when it tries again", () => {
    expect(datastoreWaitOf([WRONG_PASSWORD])).toEqual({
      datastore: "Valkey",
      address: "valkey:6379",
      cause: "authentication failed (WRONGPASS)",
      check:
        "Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret).",
      retrySeconds: 20,
    });
    expect(datastoreWaitOf([POSTGRES_STARTING])).toEqual({
      datastore: "PostgreSQL",
      address: "postgres:5432",
      cause: "starting up (57P03)",
      check: "",
      retrySeconds: 5,
    });
    const pooler = datastoreWaitOf([POOLER_LOSES_STATEMENTS]);

    expect(pooler.cause).toBe(
      "the connection pooler in front of it does not keep prepared statements (42P05)",
    );
    expect(composeCheckOf(pooler.check)).toBe(
      "Check max_prepared_statements in PgBouncer, and set it to 200 (PgBouncer 1.21 or later), or connect to PostgreSQL directly with DATABASE_HOST and DATABASE_PORT in config.env.",
    );
    expect(datastoreWaitOf([UNKNOWN_WITH_DOTS]).cause).toBe(
      "unexpected error: getaddrinfo EBUSY ch.example.com",
    );
  });

  test("the last such line of the log, wherever the logger put it on the line", () => {
    expect(
      datastoreWaitOf([
        `2026-12-04T10:00:00Z ERROR ${WRONG_PASSWORD}`,
        "some other line",
        `{"level":"error","message":"${CLICKHOUSE_REFUSED}"}`,
        "and another",
      ]).datastore,
    ).toBe("ClickHouse");
    expect(datastoreWaitOf(["nothing about a datastore"])).toBeNull();
    expect(datastoreWaitOf(undefined)).toBeNull();
  });

  test("what the service said since its last wait: all of it when it never waited", () => {
    expect(
      linesSinceDatastoreWait([MIGRATION_STARTED, POSTGRES_STARTING, "a"]),
    ).toEqual(["a"]);
    expect(linesSinceDatastoreWait([WRONG_PASSWORD])).toEqual([]);
    expect(linesSinceDatastoreWait(["a", MIGRATION_STARTED])).toEqual([
      "a",
      MIGRATION_STARTED,
    ]);
    expect(linesSinceDatastoreWait(undefined)).toEqual([]);
  });

  test("what to check reads without the Helm chart's settings on Docker Compose", () => {
    expect(
      composeCheckOf(
        "Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret).",
      ),
    ).toBe("Check VALKEY_PASSWORD in config.env.");
  });

  test("a finding that names the datastore, the cause and the setting", () => {
    expect(
      datastoreWaitFindingOf("app", [WRONG_PASSWORD], "fix", finding),
    ).toEqual(
      finding(
        { id: "service-waiting-for-datastore", component: "app" },
        "fix",
        "The app service is waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Its last lines:",
        "Check VALKEY_PASSWORD in config.env. Then run npm start. Valkey's own log: npm run logs -- valkey.",
        [WRONG_PASSWORD],
      ),
    );
    expect(
      datastoreWaitFindingOf("app", [POSTGRES_STARTING], "warn", finding).fix,
    ).toBe(
      "Wait a minute, then run npm run doctor again. PostgreSQL's own log: npm run logs -- postgres.",
    );
    expect(datastoreWaitFindingOf("app", ["fine"], "warn", finding)).toBeNull();
  });
});

describe("npm run doctor says why the app is not healthy yet", () => {
  const app = (health) => {
    return {
      Service: "app",
      State: "running",
      Health: health,
      ExitCode: 0,
    };
  };

  test("failing its health check while it waits for Valkey: something to fix, with the setting", () => {
    const findings = serviceFindings(["app"], [app("unhealthy")], () => {
      return ["Starting OneUptime", WRONG_PASSWORD];
    });

    expect(findings).toHaveLength(1);
    expect(findings[0].level).toBe("fix");
    expect(findings[0].message).toBe(
      "The app service is waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Its last lines:",
    );
    expect(findings[0].fix).toContain("Check VALKEY_PASSWORD in config.env.");
  });

  test("still starting while ClickHouse starts: worth a look, with the cause", () => {
    const findings = serviceFindings(["app"], [app("starting")], () => {
      return [CLICKHOUSE_REFUSED];
    });

    expect(findings).toHaveLength(1);
    expect(findings[0].level).toBe("warn");
    expect(findings[0].message).toBe(
      "The app service is waiting for ClickHouse at clickhouse:8123: connection refused (ECONNREFUSED). Its last lines:",
    );
  });

  /*
   * A migration in progress is said too (MigrationProgress.js, #12884):
   * whichever of the two the service said last is what it does now.
   */
  test("waited, connected, and now applies a migration: the migration", () => {
    const findings = serviceFindings(["app"], [app("starting")], () => {
      return [POSTGRES_STARTING, MIGRATION_STARTED];
    });

    expect(findings).toHaveLength(1);
    expect(findings[0].message).toBe(
      "The app service is applying schema migration AddFooIndex1809230000000 (3 of 12), and answers once the migrations are done. Its last lines:",
    );
  });

  test("a migration cut short by a lost PostgreSQL, then a wait for it: the wait", () => {
    const findings = serviceFindings(["app"], [app("unhealthy")], () => {
      return [MIGRATION_STARTED, POSTGRES_STARTING];
    });

    expect(findings).toHaveLength(1);
    expect(findings[0].message).toBe(
      "The app service is waiting for PostgreSQL at postgres:5432: starting up (57P03). Its last lines:",
    );
  });

  test("a service whose log says no such thing is told as before", () => {
    const unhealthy = serviceFindings(["app"], [app("unhealthy")], () => {
      return ["something else"];
    });
    const starting = serviceFindings(["app"], [app("starting")], () => {
      return [];
    });

    expect(unhealthy[0].message).toBe(
      "The app service runs, but fails its health check. Its last lines:",
    );
    expect(starting[0].message).toBe("The app service is still starting.");
  });
});

const hasBash = spawnSync("bash", ["--version"]).status === 0;
const describeWithBash = hasBash ? describe : describe.skip;

describeWithBash("diagnose.sh says the same cause on Kubernetes", () => {
  // Sources diagnose.sh's functions and runs datastore_wait_finding on a log.
  const findingsFor = (log) => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-wait-"));
    const logFile = path.join(directory, "app.log");
    fs.writeFileSync(logFile, log);

    try {
      const script = [
        `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
        `datastore_wait_finding app "$(cat "${logFile}")"`,
        'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
      ].join("\n");
      const result = spawnSync("bash", ["--norc", "-c", script], {
        cwd: directory,
        encoding: "utf8",
        env: { PATH: process.env.PATH, HOME: directory },
      });

      return result.stdout
        .split("\n")
        .filter((line) => {
          return line.startsWith("FINDING ");
        })
        .map((line) => {
          return line.slice("FINDING ".length);
        });
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  };

  test("a wrong Valkey password: the cause and the setting, from the last line", () => {
    expect(
      findingsFor(
        `${POSTGRES_STARTING}\n{"level":"error","message":"${WRONG_PASSWORD}"}\n`,
      ),
    ).toEqual([
      "CRIT|app|app is waiting for Valkey at valkey:6379: authentication failed (WRONGPASS)|Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). The pod goes on without it until it connects: checks, incidents and paging go on.",
    ]);
  });

  test("nothing to check: says to look at the datastore itself", () => {
    expect(findingsFor(`${POSTGRES_STARTING}\n`)).toEqual([
      "CRIT|app|app is waiting for PostgreSQL at postgres:5432: starting up (57P03)|Check that PostgreSQL is running, and read its log. The pod is live and not ready until it connects.",
    ]);
  });

  test("a cause with dots of its own is kept whole", () => {
    expect(findingsFor(`${UNKNOWN_WITH_DOTS}\n`)[0]).toContain(
      "app is waiting for ClickHouse at ch.example.com:8443: unexpected error: getaddrinfo EBUSY ch.example.com|",
    );
  });

  test("no such line, no finding", () => {
    expect(findingsFor("all good\n")).toEqual([]);
  });
});
