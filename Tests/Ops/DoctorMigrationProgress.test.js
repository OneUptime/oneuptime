"use strict";

/*
 * `npm run doctor` while the app applies a database migration (#12884).
 * An upgrade's migrations run before the app answers, so Docker marks it
 * starting, then unhealthy, for as long as a long one runs; an operator
 * who could not tell busy from hung restarted it, which rolls the
 * migration back and starts it over. The app says each migration as it
 * starts and is done, and every 30 seconds while one runs longer
 * (MigrationProgressLog.ts); the doctor reads those lines and says which
 * migration runs, and to let it finish.
 */

const fs = require("fs");
const path = require("path");
const { finding, serviceFindings } = require("../../Scripts/Install/Doctor");
const {
  migrationInProgressOf,
  migrationInProgressFinding,
} = require("../../Scripts/Install/MigrationProgress");

const REPO_ROOT = path.resolve(__dirname, "../..");

const source = (relativePath) => {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
};

const running = (service, extra) => {
  return Object.assign(
    { Service: service, State: "running", Health: "", ExitCode: 0 },
    extra || {},
  );
};

const STARTED = "Applying schema migration AddFooIndex1809230000000 (3 of 12).";
const STILL =
  "Still applying schema migration AddFooIndex1809230000000 (3 of 12), 4m30s so far: running, not waiting for a lock.";
const LOCKED =
  'Still applying schema migration AddFooIndex1809230000000 (3 of 12), 5m00s so far: waiting for a lock held by pid 4321 ("psql", idle in transaction, in a transaction open 12m00s).';
const DONE =
  "Applied schema migration AddFooIndex1809230000000 (3 of 12) in 5m12s.";

describe("migrationInProgressOf", () => {
  test("a migration started, or still running, and not done since, is in progress", () => {
    expect(migrationInProgressOf([STARTED])).toEqual({
      kind: "schema",
      name: "AddFooIndex1809230000000",
      place: " (3 of 12)",
      waitsForLock: false,
    });
    expect(
      migrationInProgressOf(["Postgres pool: 50 connections.", STARTED, STILL]),
    ).toEqual({
      kind: "schema",
      name: "AddFooIndex1809230000000",
      place: " (3 of 12)",
      waitsForLock: false,
    });
    expect(migrationInProgressOf([STARTED, LOCKED]).waitsForLock).toBe(true);
  });

  test("one done is not, nor any when no migration is said", () => {
    expect(migrationInProgressOf([STARTED, STILL, DONE])).toBeNull();
    expect(migrationInProgressOf([])).toBeNull();
    expect(migrationInProgressOf(undefined)).toBeNull();
    expect(
      migrationInProgressOf([
        "Applying 12 pending schema migration(s), AddFooIndex1809230000000 first. A statement waits at most 2000 ms for a lock; a migration that runs out is rolled back and retried.",
        "Applied 12 schema migration(s) in 312 s.",
      ]),
    ).toBeNull();
  });

  test("the latest migration said decides: the next one started is in progress", () => {
    expect(
      migrationInProgressOf([
        STARTED,
        DONE,
        "Applying data migration AddDefaultThings (1 of 2).",
      ]),
    ).toEqual({
      kind: "data",
      name: "AddDefaultThings",
      place: " (1 of 2)",
      waitsForLock: false,
    });
    expect(
      migrationInProgressOf(["Applying startup migration SeedThing."]),
    ).toEqual({
      kind: "startup",
      name: "SeedThing",
      place: "",
      waitsForLock: false,
    });
  });

  test("the name of a repair is read whole, with its colon", () => {
    expect(
      migrationInProgressOf([
        "Applying data migration Repair:KubernetesCostsCountedOnce (2 of 5).",
      ]),
    ).toEqual({
      kind: "data",
      name: "Repair:KubernetesCostsCountedOnce",
      place: " (2 of 5)",
      waitsForLock: false,
    });
  });

  test("a failure said after it means it is over", () => {
    for (const failure of [
      "Database Migration Failed:AddDefaultThings",
      "Startup Migration Failed: SeedThing",
      "Postgres Database Connection Failed",
      'Data migration "AddDefaultThings" failed; halting the migration chain (every migration after it is skipped until this one succeeds).',
      "Schema migration AddFooIndex1809230000000 could not get its locks: 30 attempt(s) over 600 s",
    ]) {
      expect(migrationInProgressOf([STARTED, STILL, failure])).toBeNull();
    }
  });

  test("a prefix before the words, or a JSON line, does not hide them", () => {
    expect(
      migrationInProgressOf([`2026-12-04T10:00:00.000Z INFO ${STILL}`]).name,
    ).toBe("AddFooIndex1809230000000");
    expect(
      migrationInProgressOf([
        JSON.stringify({ level: "INFO", message: LOCKED }),
      ]),
    ).toEqual({
      kind: "schema",
      name: "AddFooIndex1809230000000",
      place: " (3 of 12)",
      waitsForLock: true,
    });
  });
});

describe("what the doctor says", () => {
  const logsOf = (lines) => {
    return jest.fn(() => {
      return lines;
    });
  };

  test("an app still starting while it applies a migration: which one, and to let it finish", () => {
    const findings = serviceFindings(
      ["app"],
      [running("app", { Health: "starting" })],
      logsOf([STARTED, STILL]),
    );

    expect(findings).toEqual([
      finding(
        { id: "service-migrating", component: "app" },
        "warn",
        "The app service is applying schema migration AddFooIndex1809230000000 (3 of 12), and answers once the migrations are done. Its last lines:",
        "Let it finish: stopping or restarting app now rolls this migration back, and the next start runs it again from the beginning. Run npm run doctor again in a minute.",
        [STARTED, STILL],
      ),
    ]);
  });

  test("an app failing its health check while a migration waits for a lock: worth a look, not a fault, and whose lock", () => {
    const findings = serviceFindings(
      ["app"],
      [running("app", { Health: "unhealthy" })],
      logsOf([STARTED, LOCKED]),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0].level).toBe("warn");
    expect(findings[0].message).toBe(
      "The app service is applying schema migration AddFooIndex1809230000000 (3 of 12), and answers once the migrations are done. Its last lines:",
    );
    expect(findings[0].fix).toContain("Let it finish");
    expect(findings[0].fix).toContain(
      "It is waiting for a lock: its last line names the session that holds it",
    );
    expect(findings[0].details).toEqual([STARTED, LOCKED]);
  });

  test("with no migration in progress, a service failing its health check is still something to fix, and its log is read once", () => {
    const read = logsOf(["Error: listen EADDRINUSE"]);
    const findings = serviceFindings(
      ["app"],
      [running("app", { Health: "unhealthy" })],
      read,
    );

    expect(findings.map((entry) => entry.level)).toEqual(["fix"]);
    expect(findings[0].message).toContain("fails its health check");
    expect(findings[0].details).toEqual(["Error: listen EADDRINUSE"]);
    expect(read).toHaveBeenCalledTimes(1);
  });

  test("with no migration in progress, a service starting is as before", () => {
    const findings = serviceFindings(
      ["clickhouse"],
      [running("clickhouse", { Health: "starting" })],
      logsOf([STARTED, DONE]),
    );

    expect(findings).toEqual([
      finding(
        { id: "service-starting", component: "clickhouse" },
        "warn",
        "The clickhouse service is still starting.",
        "Wait a minute, then run npm run doctor again.",
      ),
    ]);
  });

  test("a service that stopped or keeps restarting is said as before, whatever its last lines", () => {
    const findings = serviceFindings(
      ["app", "worker"],
      [
        running("app", { State: "restarting" }),
        running("worker", { State: "exited", ExitCode: 1 }),
      ],
      logsOf([STARTED]),
    );

    expect(findings.map((entry) => entry.level)).toEqual(["fix", "fix"]);
    expect(findings[0].message).toContain("keeps restarting");
    expect(findings[1].message).toContain("stopped (exit code 1)");
  });

  test("migrationInProgressFinding says nothing without a migration in progress", () => {
    expect(migrationInProgressFinding("app", [DONE], finding)).toBeNull();
  });
});

describe("in step with what the app says", () => {
  test("the lines the Rust migration runners write are the ones read here", () => {
    // One place writes them for every kind of migration.
    const lines = source("rust/crates/ou-db-pg/src/migration_progress.rs");

    expect(lines).toContain('"Applying {kind} {name}{place}."');
    expect(lines).toContain('"Applied {kind} {name}{place} in {}."');

    for (const [kind, words, runner] of [
      ["DATA_MIGRATION", "data migration", "data_migrations"],
      ["STARTUP_MIGRATION", "startup migration", "startup"],
    ]) {
      expect(lines).toContain(`pub const ${kind}: &str = "${words}";`);
      expect(source(`rust/crates/ou-setup/src/${runner}.rs`)).toMatch(
        new RegExp(`MigrationProgress::start\\(\\s*${kind},`),
      );
    }
  });

  test("the failures read here are the ones the runners say", () => {
    expect(source("rust/crates/ou-setup/src/data_migrations.rs")).toContain(
      '"Database Migration Failed:{name}"',
    );
    expect(source("rust/crates/ou-setup/src/startup.rs")).toContain(
      '"Startup Migration Failed: {name}"',
    );
    expect(source("rust/bins/oneuptime/src/migrate.rs")).toContain(
      '"Migrate failed:"',
    );
    expect(source("rust/crates/ou-db-pg/src/migration_lock.rs")).toContain(
      "waiting for another OneUptime process to finish",
    );
  });
});
