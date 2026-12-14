"use strict";

/**
 * The backup an upgrade takes before its migrations, had taken on Docker
 * Compose by `npm run update` while the release that runs is still up
 * (Scripts/Install/PreUpgradeBackup.js, #12908): how many migrations the
 * release updated to has that the database has not run, the run it queues
 * in PostgreSQL, and what each state of that run means - as Common's
 * judgement of it (Types/Backup/PreUpgradeBackup.ts) has it.
 *
 * The psql script runs here for real, against a stand-in psql that records
 * what it was given. Nothing here starts Docker or PostgreSQL.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const PreUpgradeBackup = require("../../Scripts/Install/PreUpgradeBackup");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const {
  MARK,
  PSQL_SCRIPT,
  READ_FACTS_SQL,
  factsOf,
  migrationTimestampsOf,
  pendingCountOf,
  targetMigrationsOf,
  runSqlWith,
  queueRunSql,
  readRunSql,
  judge,
  refusalOf,
  timeoutMinutesOf,
  takeBackupBeforeUpdate,
} = PreUpgradeBackup;

const ROOT = path.join(__dirname, "..", "..");
const COMMON_TYPES = path.join(ROOT, "packages", "Common", "Types", "Backup");
const MINUTE = 60 * 1000;
const NOW = Date.UTC(2026, 11, 6, 9, 0, 0);
const PASSWORD = "p4ss word with $ and 'quotes\" and \\ too";

// An expression of Common's TypeScript, such as `6 * 60 * 60 * 1000`, as a number.
const constantOf = (source, name) => {
  const found = new RegExp(
    `export const ${name}: (?:number|string) =\\s*([^;]+);`,
  ).exec(source);

  expect({ name, found: Boolean(found) }).toEqual({ name, found: true });

  // eslint-disable-next-line no-new-func
  return new Function(`return (${found[1]});`)();
};

describe("what the host script shares with Common's judgement", () => {
  test("the times, the settings and the license's refusal are Common's own", () => {
    const judgement = fs.readFileSync(
      path.join(COMMON_TYPES, "PreUpgradeBackup.ts"),
      "utf8",
    );
    const types = fs.readFileSync(
      path.join(COMMON_TYPES, "BackupRunTypes.ts"),
      "utf8",
    );

    expect(PreUpgradeBackup.COVERS_FOR_MS).toBe(
      constantOf(judgement, "PRE_UPGRADE_BACKUP_COVERS_FOR_MS"),
    );
    expect(PreUpgradeBackup.UNCLAIMED_AFTER_MS).toBe(
      constantOf(judgement, "PRE_UPGRADE_BACKUP_UNCLAIMED_AFTER_MS"),
    );
    expect(PreUpgradeBackup.STOPPED_AFTER_MS).toBe(
      constantOf(judgement, "PRE_UPGRADE_BACKUP_STOPPED_AFTER_MS"),
    );
    expect(PreUpgradeBackup.DEFAULT_TIMEOUT_MINUTES).toBe(
      constantOf(judgement, "DEFAULT_PRE_UPGRADE_BACKUP_TIMEOUT_MINUTES"),
    );
    expect(PreUpgradeBackup.TIMEOUT_SETTING).toBe(
      constantOf(judgement, "PRE_UPGRADE_BACKUP_TIMEOUT_SETTING"),
    );
    expect(PreUpgradeBackup.SKIP_SETTING).toBe(
      constantOf(judgement, "SKIP_PRE_UPGRADE_BACKUP_SETTING"),
    );
    expect(PreUpgradeBackup.STATE_KEY).toBe(
      constantOf(judgement, "PRE_UPGRADE_BACKUP_STATE_KEY"),
    );
    expect(PreUpgradeBackup.LICENSE_REQUIRED_MESSAGE).toBe(
      constantOf(types, "BACKUP_LICENSE_REQUIRED_MESSAGE"),
    );
    expect(types).toContain('BeforeUpgrade = "before-upgrade"');
  });

  test("the file it reads a release's migrations from is where this checkout keeps them", () => {
    expect(
      fs.existsSync(
        path.join(ROOT, PreUpgradeBackup.MIGRATIONS_INDEX_FILES[0]),
      ),
    ).toBe(true);
  });
});

describe("the migrations the release updated to has that the database has not run", () => {
  test("a release's list is read from typeorm_migrations.tsv, by its 13-digit timestamps", () => {
    const source = fs.readFileSync(
      path.join(ROOT, PreUpgradeBackup.MIGRATIONS_INDEX_FILES[0]),
      "utf8",
    );
    const timestamps = migrationTimestampsOf(source);
    const listed = source
      .trim()
      .split(/\r?\n/)
      .filter((line) => {
        return /^\d{13}\t/.test(line.trim());
      });

    expect(timestamps.length).toBe(listed.length);
    expect(timestamps.length).toBeGreaterThan(1000);
    expect(timestamps).toContain(1717678334852);
    expect(timestamps.every(Number.isInteger)).toBe(true);
  });

  test("imports above the list and comments in it are not migrations; a file without the list lists none", () => {
    const source = [
      'import { AddFoo1700000000000 } from "./1700000000000-AddFoo";',
      "export default [",
      "  InitialMigration,",
      "  // AddDropped1700000000001, taken out",
      "  /* AddOther1700000000002 */",
      "  AddFoo1700000000000,",
      "  AddBar1700000000003,",
      "];",
    ].join("\n");

    expect(migrationTimestampsOf(source)).toEqual([
      1700000000000, 1700000000003,
    ]);
    expect(migrationTimestampsOf("export const x = 1;")).toBe(null);
  });

  test("pending: those not run; unknown when either side is", () => {
    expect(pendingCountOf([1, 2, 3], [1, 2])).toBe(1);
    expect(pendingCountOf([1, 2], [1, 2, 3])).toBe(0);
    expect(pendingCountOf(null, [1])).toBe(null);
    expect(pendingCountOf([1], null)).toBe(null);
  });

  test("the release a checkout moves to is read at its commit, in the folder it has the file in; the checkout's own when it stays", () => {
    const asked = [];
    const runGit = (args) => {
      asked.push(args.join(" "));

      return args[1].indexOf("packages/") !== -1 ||
        args[1].indexOf("rust/") !== -1
        ? { status: 128, stdout: "", stderr: "fatal: path does not exist" }
        : {
            status: 0,
            stdout: "export default [\n  AddFoo1700000000000,\n];\n",
            stderr: "",
          };
    };

    expect(
      targetMigrationsOf({ cwd: "/srv/oneuptime", runGit, commit: "abc123" }),
    ).toEqual([1700000000000]);
    expect(asked).toEqual([
      "show abc123:rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv",
      "show abc123:packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts",
      "show abc123:Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts",
    ]);

    const checkout = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-pre-"));

    try {
      const file = path.join(
        checkout,
        PreUpgradeBackup.MIGRATIONS_INDEX_FILES[0],
      );

      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, "export default [\n  AddBar1700000000001,\n];\n");

      expect(
        targetMigrationsOf({ cwd: checkout, runGit, commit: null }),
      ).toEqual([1700000000001]);
      expect(
        targetMigrationsOf({
          cwd: path.join(checkout, "nothing-here"),
          runGit,
          commit: null,
        }),
      ).toBe(null);
    } finally {
      fs.rmSync(checkout, { recursive: true, force: true });
    }
  });
});

describe("psql, in the postgres container", () => {
  test("the password goes on standard input, never on the command line, and the SQL after it; it connects as config.env says", () => {
    const calls = [];
    const runSql = runSqlWith(
      (command, args, options) => {
        calls.push({ command, args, options });
        return { status: 0, stdout: `${MARK}now:1\n`, stderr: "" };
      },
      readSettings(
        [
          "DATABASE_HOST=db.internal",
          "DATABASE_PORT=6432",
          "DATABASE_USERNAME=oneuptime",
          "DATABASE_NAME=oneuptimedb",
          `DATABASE_PASSWORD=${PASSWORD}`,
        ].join("\n"),
      ),
    );

    expect(runSql("SELECT 1;")).toEqual({ ok: true, output: `${MARK}now:1\n` });
    expect(calls[0].command).toBe("docker");
    expect(calls[0].args).toEqual([
      "compose",
      "exec",
      "-T",
      "postgres",
      "sh",
      "-c",
      PSQL_SCRIPT,
      "oneuptime-pre-upgrade-backup",
      "db.internal",
      "6432",
      "oneuptime",
      "oneuptimedb",
    ]);
    expect(calls[0].args.join(" ")).not.toContain("p4ss");
    expect(calls[0].options.input).toBe(`${PASSWORD}\nSELECT 1;\n`);
  });

  test("what psql said when it failed is the error, without its prefix", () => {
    const runSql = runSqlWith(() => {
      return {
        status: 2,
        stdout: "",
        stderr:
          'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  password authentication failed for user "postgres"\n',
      };
    }, new Map());

    expect(runSql("SELECT 1;")).toEqual({
      ok: false,
      error:
        'connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  password authentication failed for user "postgres"',
    });
  });

  test("the script hands psql the password in PGPASSWORD and the rest of standard input as its SQL", () => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-psql-"));

    try {
      fs.writeFileSync(
        path.join(folder, "psql"),
        [
          "#!/bin/sh",
          `printf '%s\\n' "$*" > "${folder}/args"`,
          `printf '%s' "$PGPASSWORD" > "${folder}/password"`,
          `cat > "${folder}/sql"`,
          "",
        ].join("\n"),
        { mode: 0o755 },
      );

      const result = spawnSync(
        "sh",
        [
          "-c",
          PSQL_SCRIPT,
          "name",
          "postgres",
          "5432",
          "postgres",
          "oneuptimedb",
        ],
        {
          input: `${PASSWORD}\n${READ_FACTS_SQL}\n`,
          env: { PATH: `${folder}${path.delimiter}${process.env.PATH}` },
          encoding: "utf8",
        },
      );

      expect(result.status).toBe(0);
      expect(fs.readFileSync(path.join(folder, "password"), "utf8")).toBe(
        PASSWORD,
      );
      expect(fs.readFileSync(path.join(folder, "sql"), "utf8")).toBe(
        `${READ_FACTS_SQL}\n`,
      );
      expect(fs.readFileSync(path.join(folder, "args"), "utf8").trim()).toBe(
        "-X -w -q -t -A -v ON_ERROR_STOP=1 -h postgres -p 5432 -U postgres -d oneuptimedb",
      );
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }
  });

  test("the run it queues is a PostgreSQL backup before an upgrade, with words no quote can escape from", () => {
    const sql = queueRunSql({
      toVersion: "19.0.0",
      pendingMigrationCount: 3,
      requestedBy: "npm run update on host'); DROP TABLE x; --",
    });

    expect(sql).toContain(
      `VALUES (1, 'backup', 'before-upgrade', 'queued', true, false, '{"beforeUpgrade":{"toVersion":"19.0.0","pendingMigrationCount":3,"requestedBy":"npm run update on host--- DROP TABLE x- --"}}'::jsonb)`,
    );
    expect(() => {
      return readRunSql("1'; DROP TABLE x; --");
    }).toThrow("is no backup's id");
  });

  test("what the database has is read from the lines psql printed with the mark", () => {
    const facts = factsOf(
      [
        `${MARK}now:${NOW}`,
        `${MARK}applied:1700000000000,1700000000001`,
        `${MARK}newest:AddBar1700000000001`,
        `${MARK}setting:{"isEnabled" : true}`,
        `${MARK}run:{"id" : "6f1c3c4e-1d2b-4c3a-9a8b-7c6d5e4f3a2b", "status" : "succeeded", "error" : null, "steps" : null, "createdAtMs" : ${NOW - 600000}, "startedAtMs" : ${NOW - 590000}, "heartbeatAtMs" : null, "finishedAtMs" : ${NOW - 500000}, "lastMigration" : "AddBar1700000000001", "nowMs" : ${NOW}}`,
        "something else psql said",
      ].join("\n"),
    );

    expect(facts.nowMs).toBe(NOW);
    expect(facts.applied).toEqual([1700000000000, 1700000000001]);
    expect(facts.newestMigration).toBe("AddBar1700000000001");
    expect(facts.setting).toEqual({ isEnabled: true });
    expect(facts.runs.map((run) => [run.status, run.lastMigration])).toEqual([
      ["succeeded", "AddBar1700000000001"],
    ]);
    // No migrations table: nothing known of what ran.
    expect(factsOf(`${MARK}now:${NOW}\n`).applied).toBe(null);
  });
});

describe("what a run's state means, as Common judges it", () => {
  const run = (fields) => {
    return Object.assign(
      {
        status: "queued",
        error: null,
        createdAtMs: NOW,
        startedAtMs: null,
        heartbeatAtMs: null,
        finishedAtMs: null,
      },
      fields,
    );
  };
  const at = (fields, options) => {
    return judge(
      Object.assign(
        {
          run: run(fields),
          nowMs: NOW,
          waitedMs: 0,
          timeoutMs: 60 * MINUTE,
          lastWorkerSignMs: null,
        },
        options,
      ),
    );
  };

  test.each([
    ["succeeded", { status: "succeeded" }, {}, "succeeded"],
    ["failed", { status: "failed", error: "pg_dump failed." }, {}, "failed"],
    [
      "refused for the license",
      {
        status: "failed",
        error: PreUpgradeBackup.LICENSE_REQUIRED_MESSAGE,
      },
      {},
      "not-licensed",
    ],
    ["cancelled", { status: "cancelled" }, {}, "cancelled"],
    ["queued a minute", {}, { nowMs: NOW + MINUTE }, "wait"],
    ["queued three minutes", {}, { nowMs: NOW + 3 * MINUTE }, "no-worker"],
    [
      "queued three minutes, a worker busy a minute ago",
      {},
      { nowMs: NOW + 3 * MINUTE, lastWorkerSignMs: NOW + 2 * MINUTE },
      "wait",
    ],
    [
      "running, heartbeat a minute ago",
      { status: "running", startedAtMs: NOW, heartbeatAtMs: NOW + MINUTE },
      { nowMs: NOW + 2 * MINUTE },
      "wait",
    ],
    [
      "running, heartbeat six minutes ago",
      { status: "running", startedAtMs: NOW, heartbeatAtMs: NOW },
      { nowMs: NOW + 6 * MINUTE },
      "stopped",
    ],
    [
      "running past the time allowed",
      { status: "running", heartbeatAtMs: NOW },
      { waitedMs: 60 * MINUTE },
      "timed-out",
    ],
  ])("%s: %s", (_name, fields, options, verdict) => {
    expect(at(fields, options)).toBe(verdict);
  });

  test("why the update stops names the backup's own error, where to see it, and how to update without it", () => {
    expect(
      refusalOf("failed", "The bucket does not exist (NoSuchBucket).", 60),
    ).toBe(
      "The backup taken before the new release's migrations did not succeed, as it failed: The bucket does not exist (NoSuchBucket). Settings > Backups in the Admin Dashboard shows it. Fix what stopped it and run npm run update again, or skip that backup for this one update: SKIP_PRE_UPGRADE_BACKUP=true npm run update",
    );
    expect(refusalOf("timed-out", null, 90)).toContain(
      "as it did not finish within 90 minutes (DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES).",
    );
  });

  test("the wait is DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES, from the shell or config.env, else 60 minutes", () => {
    const settings = readSettings(
      "DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES=120\n",
    );

    expect(timeoutMinutesOf(settings, {})).toBe(120);
    expect(
      timeoutMinutesOf(settings, {
        DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES: "15",
      }),
    ).toBe(15);
    expect(timeoutMinutesOf(new Map(), {})).toBe(60);
    expect(
      timeoutMinutesOf(
        readSettings("DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES=0\n"),
        {},
      ),
    ).toBe(60);
  });
});

/*
 * A database as psql shows it to the script: the facts, the runs, and a
 * worker that moves a run on as time passes.
 */
const fakeDatabase = (given) => {
  const db = Object.assign(
    {
      nowMs: NOW,
      applied: [1700000000000],
      newest: "AddFoo1700000000000",
      setting: { isEnabled: true },
      runs: [],
      otherActivityAtMs: null,
      unreachable: null,
      // (run, db) => void: what the worker does by db.nowMs.
      worker: () => {},
      calls: [],
    },
    given,
  );
  let next = 0;

  const json = (run, extra) => {
    return JSON.stringify(
      Object.assign(
        {
          id: run.id,
          status: run.status,
          error: run.error || null,
          steps: run.steps || null,
          createdAtMs: run.createdAtMs,
          startedAtMs: run.startedAtMs === undefined ? null : run.startedAtMs,
          heartbeatAtMs:
            run.heartbeatAtMs === undefined ? null : run.heartbeatAtMs,
          finishedAtMs:
            run.finishedAtMs === undefined ? null : run.finishedAtMs,
          lastMigration: run.lastMigration || null,
          nowMs: db.nowMs,
        },
        extra || {},
      ),
    );
  };

  db.runSql = (sql) => {
    db.calls.push(sql);

    if (db.unreachable) {
      return { ok: false, error: db.unreachable };
    }

    if (sql === READ_FACTS_SQL) {
      const lines = [`${MARK}now:${db.nowMs}`];

      if (db.applied) {
        lines.push(`${MARK}applied:${db.applied.join(",")}`);
        lines.push(`${MARK}newest:${db.newest}`);
      }

      if (db.setting) {
        lines.push(`${MARK}setting:${JSON.stringify(db.setting)}`);
      }

      for (const run of db.runs) {
        lines.push(`${MARK}run:${json(run)}`);
      }

      return { ok: true, output: lines.join("\n") };
    }

    if (sql.indexOf("WITH queued AS") === 0) {
      next += 1;

      const run = {
        id: `00000000-0000-4000-8000-${String(next).padStart(12, "0")}`,
        status: "queued",
        createdAtMs: db.nowMs,
        state: JSON.parse(/'(\{.*\})'::jsonb/.exec(sql)[1]),
      };

      db.runs.unshift(run);
      return { ok: true, output: `${MARK}queued:${run.id}\n` };
    }

    const id = (/"_id" = '([0-9a-f-]+)'/.exec(sql) || [])[1];
    const run = db.runs.filter((candidate) => {
      return candidate.id === id;
    })[0];

    if (sql.indexOf("WITH withdrawn AS") === 0) {
      const withdrawn = run && run.status === "queued" ? 1 : 0;

      db.runs = db.runs.filter((candidate) => {
        return !(withdrawn && candidate === run);
      });
      return { ok: true, output: `${MARK}withdrawn:${withdrawn}\n` };
    }

    if (sql.indexOf('UPDATE "BackupRun" SET "cancelRequestedAt"') === 0) {
      if (run) {
        run.cancelRequested = true;
      }

      return { ok: true, output: "" };
    }

    // The run, as a poll reads it.
    if (!run) {
      return { ok: true, output: "" };
    }

    db.worker(run, db);
    return {
      ok: true,
      output: `${MARK}run:${json(run, { otherActivityAtMs: db.otherActivityAtMs })}\n`,
    };
  };

  return db;
};

// Takes the backup against `db`, its clock moved on by each wait.
const takeWith = async (db, options) => {
  const lines = [];
  const result = await takeBackupBeforeUpdate(
    Object.assign(
      {
        runSql: db.runSql,
        targetMigrations: [1700000000000, 1700000000001, 1700000000002],
        toVersion: "19.0.0",
        hostName: "oneuptime-1",
        log: (line) => {
          lines.push(line);
        },
        now: () => {
          return db.nowMs;
        },
        sleep: (ms) => {
          db.nowMs += ms;
          return Promise.resolve();
        },
      },
      options,
    ),
  );

  return { result, lines, db };
};

// A worker that takes a queued run at once, and ends it `after` ms after it started.
const workerThat = (outcome, fields) => {
  const given = Object.assign({ after: 90 * 1000 }, fields);

  return (run, db) => {
    if (run.status === "queued") {
      run.status = "running";
      run.startedAtMs = db.nowMs;
    }

    if (run.status === "running") {
      run.heartbeatAtMs = db.nowMs;
      run.steps = [
        {
          key: "back-up-postgres",
          status: "running",
          progress: {
            doneBytes: 512 * 1024 * 1024,
            totalBytes: 2 * 1024 * 1024 * 1024,
          },
        },
      ];

      if (db.nowMs - run.startedAtMs >= given.after) {
        run.status = outcome;
        run.finishedAtMs = db.nowMs;
        run.error = given.error || null;
        run.lastMigration = outcome === "succeeded" ? db.newest : null;
      }
    }
  };
};

describe("taking it: npm run update's backup before the new release migrates", () => {
  test("with migrations to run, it queues a PostgreSQL backup before an upgrade, says how it goes every 30 seconds, and resolves once the worker took it", async () => {
    const { result, lines, db } = await takeWith(
      fakeDatabase({ worker: workerThat("succeeded", { after: 100 * 1000 }) }),
    );

    expect(result).toEqual({
      outcome: "taken",
      pending: 2,
      backupRunId: "00000000-0000-4000-8000-000000000001",
      ms: 100 * 1000,
    });
    expect(db.runs[0].state).toEqual({
      beforeUpgrade: {
        toVersion: "19.0.0",
        pendingMigrationCount: 2,
        requestedBy: "npm run update on oneuptime-1",
      },
    });
    expect(lines).toEqual([
      "    Backing up PostgreSQL before the 2 schema migration(s) of the new release, while OneUptime still runs: queued backup 00000000-0000-4000-8000-000000000001, which the app's worker takes within a minute. This waits for it, at most 60 minutes (DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES).",
      "    Still backing up: backing up PostgreSQL, 512 MB of 2.0 GB, 30 s so far.",
      "    Still backing up: backing up PostgreSQL, 512 MB of 2.0 GB, 1 min so far.",
      "    Still backing up: backing up PostgreSQL, 512 MB of 2.0 GB, 1 min 30 s so far.",
    ]);
  });

  test("with no migration to run, none is taken, and nothing is queued", async () => {
    const { result, db } = await takeWith(fakeDatabase({}), {
      targetMigrations: [1700000000000],
    });

    expect(result).toEqual({ outcome: "not-needed", pending: 0 });
    expect(db.calls).toEqual([READ_FACTS_SQL]);
  });

  test("--run-backup takes one with no migration to run", async () => {
    const { result } = await takeWith(
      fakeDatabase({ worker: workerThat("succeeded") }),
      { targetMigrations: [1700000000000], force: true },
    );

    expect(result.outcome).toBe("taken");
  });

  test("migrations that cannot be counted are taken to be there: it backs up", async () => {
    const { result } = await takeWith(
      fakeDatabase({ worker: workerThat("succeeded") }),
      { targetMigrations: null },
    );

    expect(result.outcome).toBe("taken");
    expect(result.pending).toBe(null);
  });

  test("backups not set up, or set up with Back up on schedule off: none, and nothing queued", async () => {
    const notSetUp = await takeWith(fakeDatabase({ setting: null }));
    const off = await takeWith(fakeDatabase({ setting: { isEnabled: false } }));

    expect(notSetUp.result.outcome).toBe("not-set-up");
    expect(off.result.outcome).toBe("off");
    expect(notSetUp.db.runs.concat(off.db.runs)).toEqual([]);
  });

  test("a backup taken before an upgrade that covers the database already is the one: none other is queued", async () => {
    const { result, db } = await takeWith(
      fakeDatabase({
        runs: [
          {
            id: "6f1c3c4e-1d2b-4c3a-9a8b-7c6d5e4f3a2b",
            status: "succeeded",
            createdAtMs: NOW - 20 * MINUTE,
            startedAtMs: NOW - 19 * MINUTE,
            finishedAtMs: NOW - 10 * MINUTE,
            lastMigration: "AddFoo1700000000000",
          },
        ],
      }),
    );

    expect(result).toEqual({
      outcome: "already-taken",
      pending: 2,
      backupRunId: "6f1c3c4e-1d2b-4c3a-9a8b-7c6d5e4f3a2b",
      ms: 10 * MINUTE,
    });
    expect(db.runs.length).toBe(1);
  });

  test("one taken before another migration ran, or seven hours ago, covers nothing: another is taken", async () => {
    for (const fields of [
      { lastMigration: "AddOlder1600000000000", finishedAtMs: NOW - MINUTE },
      {
        lastMigration: "AddFoo1700000000000",
        finishedAtMs: NOW - 7 * 60 * MINUTE,
      },
    ]) {
      const { result } = await takeWith(
        fakeDatabase({
          runs: [
            Object.assign(
              {
                id: "6f1c3c4e-1d2b-4c3a-9a8b-7c6d5e4f3a2b",
                status: "succeeded",
                createdAtMs: NOW - 8 * 60 * MINUTE,
              },
              fields,
            ),
          ],
          worker: workerThat("succeeded"),
        }),
      );

      expect(result.outcome).toBe("taken");
      expect(result.backupRunId).not.toBe(
        "6f1c3c4e-1d2b-4c3a-9a8b-7c6d5e4f3a2b",
      );
    }
  });

  test("a run queued by an update before, still under way, is waited for rather than a second queued", async () => {
    const { result, lines, db } = await takeWith(
      fakeDatabase({
        runs: [
          {
            id: "6f1c3c4e-1d2b-4c3a-9a8b-7c6d5e4f3a2b",
            status: "queued",
            createdAtMs: NOW - MINUTE,
          },
        ],
        worker: workerThat("succeeded"),
      }),
    );

    expect(result.backupRunId).toBe("6f1c3c4e-1d2b-4c3a-9a8b-7c6d5e4f3a2b");
    expect(result.outcome).toBe("taken");
    expect(db.runs.length).toBe(1);
    expect(lines[0]).toBe(
      "    Waiting for backup 6f1c3c4e-1d2b-4c3a-9a8b-7c6d5e4f3a2b, queued before an upgrade, to finish before anything is pulled.",
    );
  });

  test("a backup that fails stops the update with its own error", async () => {
    const { result } = await takeWith(
      fakeDatabase({
        worker: workerThat("failed", {
          error: "The bucket oneuptime-backups does not exist (NoSuchBucket).",
        }),
      }),
    );

    expect(result.outcome).toBe("failed");
    expect(result.error).toContain(
      "as it failed: The bucket oneuptime-backups does not exist (NoSuchBucket). Settings > Backups in the Admin Dashboard shows it.",
    );
  });

  test("one cancelled, or whose worker stopped answering, stops it too", async () => {
    const cancelled = await takeWith(
      fakeDatabase({ worker: workerThat("cancelled") }),
    );
    const stopped = await takeWith(
      fakeDatabase({
        worker: (run, db) => {
          if (run.status === "queued") {
            run.status = "running";
            run.startedAtMs = db.nowMs;
            run.heartbeatAtMs = db.nowMs;
          }
        },
      }),
    );

    expect(cancelled.result.error).toContain("as it was cancelled.");
    expect(stopped.result.outcome).toBe("failed");
    expect(stopped.result.error).toContain(
      "as the worker taking it stopped answering.",
    );
  });

  test("out of time, the run is asked to stop, and so is the update", async () => {
    const { result, db } = await takeWith(
      fakeDatabase({
        worker: (run, at) => {
          run.status = "running";
          run.startedAtMs = run.startedAtMs || at.nowMs;
          run.heartbeatAtMs = at.nowMs;
        },
      }),
      { timeoutMinutes: 2 },
    );

    expect(result.outcome).toBe("failed");
    expect(result.error).toContain(
      "as it did not finish within 2 minutes (DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES).",
    );
    expect(db.runs[0].cancelRequested).toBe(true);
  });

  test("refused for the license, it says so, and the update goes on without it", async () => {
    const { result } = await takeWith(
      fakeDatabase({
        worker: workerThat("failed", {
          after: 0,
          error: PreUpgradeBackup.LICENSE_REQUIRED_MESSAGE,
        }),
      }),
    );

    expect(result.outcome).toBe("not-licensed");
  });

  test("taken by no worker in three minutes, it is withdrawn, and the update goes on without it", async () => {
    const { result, db } = await takeWith(fakeDatabase({}));

    expect(result.outcome).toBe("no-worker");
    expect(result.ms).toBe(3 * 60 * 1000);
    expect(db.runs).toEqual([]);
  });

  test("a worker busy with another run keeps it waiting for its turn", async () => {
    const { result } = await takeWith(
      fakeDatabase({
        worker: (run, db) => {
          // Another run's heartbeat until five minutes in, then this one's turn.
          if (db.nowMs - NOW < 5 * MINUTE) {
            db.otherActivityAtMs = db.nowMs;
            return;
          }

          workerThat("succeeded", { after: 0 })(run, db);
        },
      }),
    );

    expect(result.outcome).toBe("taken");
  });

  test("PostgreSQL out of reach: unreachable, with psql's words, and nothing queued", async () => {
    const { result } = await takeWith(
      fakeDatabase({ unreachable: "password authentication failed" }),
    );

    expect(result).toEqual({
      outcome: "unreachable",
      pending: null,
      error: "password authentication failed",
    });
  });

  test("reads of the run that fail for a while are tried again; for a minute, they stop the update", async () => {
    let failing = 0;
    const flaky = fakeDatabase({ worker: workerThat("succeeded") });
    const answer = flaky.runSql;

    flaky.runSql = (sql) => {
      if (sql.indexOf("otherActivityAtMs") !== -1 && failing < 3) {
        failing += 1;
        return { ok: false, error: "the database system is starting up" };
      }

      return answer(sql);
    };

    const recovered = await takeWith(flaky);
    const broken = fakeDatabase({});
    const queueOnly = broken.runSql;

    broken.runSql = (sql) => {
      return sql === READ_FACTS_SQL || sql.indexOf("WITH queued AS") === 0
        ? queueOnly(sql)
        : { ok: false, error: "server closed the connection unexpectedly" };
    };

    const gaveUp = await takeWith(broken);

    expect(recovered.result.outcome).toBe("taken");
    expect(gaveUp.result.outcome).toBe("failed");
    expect(gaveUp.result.error).toContain(
      "its state could not be read: server closed the connection unexpectedly",
    );
  });
});
