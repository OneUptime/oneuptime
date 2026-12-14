// The backup an upgrade takes before its migrations, had taken on Docker
// Compose by `npm run update` while the release that runs is still up
// (#12908).

const fs = require("fs");
const os = require("os");
const path = require("path");
const { databaseOf } = require("./DoctorInContainers");

/*
 * WHY
 *
 * With the Enterprise Edition's backups set up, an upgrade's schema
 * migrations wait for a backup taken just before them (Common's
 * Server/Infrastructure/Postgres/PreUpgradeBackup.ts): a BackupRun queued
 * with the trigger before-upgrade, which the worker of the release that runs
 * takes. On Kubernetes the old pods run while the migrate Job waits. On
 * Docker Compose one app container runs everything, and `docker compose up`
 * replaces it with the new release's, whose migrations then find no worker
 * to take the backup: they wait three minutes for one, and migrate without.
 *
 * So `npm run update` has the backup taken first, while the app that runs is
 * still up: it queues the run in PostgreSQL and waits for it, as the new app
 * would. The new app finds that backup as it starts - it covers the database,
 * as no migration ran since - and migrates at once.
 *
 * HOW
 *
 * - Only migrations make the backup needed: those the release updated to
 *   lists (SchemaMigrations/Index.ts, at the commit the checkout moves to)
 *   that the database has not run (public.migrations). With none, none is
 *   taken - unless `--run-backup` asks for one.
 * - psql runs in the postgres container, as the doctor's checks do
 *   (DoctorInContainers.js): DATABASE_PASSWORD on standard input, never on a
 *   command line, and the SQL after it.
 * - What a run's row means is Common's judgement
 *   (Types/Backup/PreUpgradeBackup.ts), with the same times: a run that no
 *   worker took in three minutes is withdrawn, and the update goes on
 *   without it; one that failed or was cancelled, or whose worker stopped
 *   answering for five minutes, stops the update with its error; after
 *   DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES (60) it is asked to stop, and
 *   so does the update.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect - psql, git, the clock - is passed in.
 */

// The mark each line psql prints for this script starts with.
const MARK = "oneuptime-pre-upgrade-backup:";

// As Common's BackupRunTypes and PreUpgradeBackup have them.
const LICENSE_REQUIRED_MESSAGE =
  "Backups need an Enterprise license that includes backups. Restoring and deleting backups still work.";
const COVERS_FOR_MS = 6 * 60 * 60 * 1000;
const UNCLAIMED_AFTER_MS = 3 * 60 * 1000;
const STOPPED_AFTER_MS = 5 * 60 * 1000;
const DEFAULT_TIMEOUT_MINUTES = 60;
const TIMEOUT_SETTING = "DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES";
const SKIP_SETTING = "SKIP_PRE_UPGRADE_BACKUP";
const STATE_KEY = "beforeUpgrade";

// How often the run's row is read, and its progress said.
const POLL_INTERVAL_MS = 5 * 1000;
const LOG_INTERVAL_MS = 30 * 1000;
// How long reads of it may fail in a row before the wait gives up.
const READ_FAILURE_TOLERANCE_MS = 60 * 1000;
// How long one psql may take.
const PSQL_TIMEOUT_MS = 60 * 1000;

// Where a release lists its schema migrations: Rust baseline TSV first, then historical TypeScript paths.
const MIGRATIONS_INDEX_FILES = [
  "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv",
  "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts",
  "Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts",
];

/*
 * Run by sh in the postgres container. DATABASE_PASSWORD is the first line
 * of standard input, the SQL the rest; host, port, user and database are its
 * arguments, as the doctor's check has them.
 */
const PSQL_SCRIPT = [
  "IFS= read -r PGPASSWORD",
  "export PGPASSWORD",
  "export PGCONNECT_TIMEOUT=5",
  'exec psql -X -w -q -t -A -v ON_ERROR_STOP=1 -h "$1" -p "$2" -U "$3" -d "$4"',
].join("\n");

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

// A time of the database's, in ms since 1970.
const msOf = (expression) => {
  return `floor(extract(epoch FROM ${expression}) * 1000)`;
};

const RUN_FIELDS = [
  `'id', r."_id"`,
  `'status', r."status"`,
  `'error', r."error"`,
  `'steps', r."steps"`,
  `'createdAtMs', ${msOf('r."createdAt"')}`,
  `'startedAtMs', ${msOf('r."startedAt"')}`,
  `'heartbeatAtMs', ${msOf('r."heartbeatAt"')}`,
  `'finishedAtMs', ${msOf('r."finishedAt"')}`,
  `'lastMigration', r."manifest" -> 'postgres' ->> 'lastMigration'`,
].join(", ");

/*
 * What the database has, in one psql run: its clock, the migrations it ran,
 * the newest of them (as a backup's manifest records it), the backup
 * setting, and the last backups taken before an upgrade. A table that is not
 * there yet is read as nothing.
 */
const READ_FACTS_SQL = [
  `SELECT '${MARK}now:' || ${msOf("now()")};`,
  `SELECT to_regclass('"BackupSetting"') IS NOT NULL AND to_regclass('"BackupRun"') IS NOT NULL AS has_backups, to_regclass('public.migrations') IS NOT NULL AS has_migrations \\gset`,
  "\\if :has_migrations",
  `SELECT '${MARK}applied:' || coalesce(string_agg("timestamp"::text, ','), '') FROM public.migrations;`,
  `SELECT '${MARK}newest:' || name FROM public.migrations ORDER BY "timestamp" DESC, id DESC LIMIT 1;`,
  "\\endif",
  "\\if :has_backups",
  `SELECT '${MARK}setting:' || json_build_object('isEnabled', "isEnabled")::text FROM "BackupSetting" WHERE "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT 1;`,
  `SELECT '${MARK}run:' || json_build_object(${RUN_FIELDS}, 'nowMs', ${msOf("now()")})::text FROM "BackupRun" r WHERE r."kind" = 'backup' AND r."trigger" = 'before-upgrade' AND r."deletedAt" IS NULL ORDER BY r."createdAt" DESC LIMIT 10;`,
  "\\endif",
].join("\n");

const uuidOf = (id) => {
  if (!UUID.test(String(id || ""))) {
    throw new Error(`${id} is no backup's id`);
  }

  return String(id).toLowerCase();
};

// The run, and the last sign of a worker at work on another run: a heartbeat, or a run that ended.
const readRunSql = (id) => {
  return `SELECT '${MARK}run:' || json_build_object(${RUN_FIELDS}, 'nowMs', ${msOf("now()")}, 'otherActivityAtMs', (SELECT ${msOf('max(GREATEST(o."heartbeatAt", o."finishedAt"))')} FROM "BackupRun" o WHERE o."_id" <> r."_id" AND o."deletedAt" IS NULL))::text FROM "BackupRun" r WHERE r."_id" = '${uuidOf(id)}';`;
};

// Words a runnerState may hold: no quote or backslash, whatever SQL reads them as.
const wordOf = (value) => {
  return String(value === undefined || value === null ? "" : value)
    .replace(/[^A-Za-z0-9 ._:@/+-]/g, "-")
    .slice(0, 200);
};

const queueRunSql = (state) => {
  const runnerState = JSON.stringify({
    [STATE_KEY]: {
      toVersion: wordOf(state.toVersion) || "unknown",
      pendingMigrationCount:
        typeof state.pendingMigrationCount === "number"
          ? state.pendingMigrationCount
          : null,
      requestedBy: wordOf(state.requestedBy),
    },
  });

  return `WITH queued AS (INSERT INTO "BackupRun" ("version", "kind", "trigger", "status", "includesPostgres", "includesClickhouse", "runnerState") VALUES (1, 'backup', 'before-upgrade', 'queued', true, false, '${runnerState}'::jsonb) RETURNING "_id") SELECT '${MARK}queued:' || "_id"::text FROM queued;`;
};

// A queued run that nothing took is withdrawn, unless a worker took it meanwhile.
const withdrawRunSql = (id) => {
  return `WITH withdrawn AS (DELETE FROM "BackupRun" WHERE "_id" = '${uuidOf(id)}' AND "status" = 'queued' RETURNING "_id") SELECT '${MARK}withdrawn:' || count(*)::text FROM withdrawn;`;
};

const cancelRunSql = (id) => {
  return `UPDATE "BackupRun" SET "cancelRequestedAt" = now(), "updatedAt" = now() WHERE "_id" = '${uuidOf(id)}' AND "cancelRequestedAt" IS NULL;`;
};

const linesOf = (output) => {
  return String(output || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean);
};

// What psql printed after the mark and `kind:`, a line each.
const valuesOf = (output, kind) => {
  const prefix = `${MARK}${kind}:`;

  return linesOf(output)
    .filter((line) => {
      return line.indexOf(prefix) === 0;
    })
    .map((line) => {
      return line.slice(prefix.length);
    });
};

const jsonOf = (text) => {
  try {
    const value = JSON.parse(text);

    return value && typeof value === "object" ? value : null;
  } catch (_error) {
    return null;
  }
};

const numberOf = (value) => {
  const number = Number(value);

  return value === null || value === undefined || value === "" || isNaN(number)
    ? null
    : number;
};

// A run's row as Common's judgement reads it: times in ms, by the database's clock.
const runOf = (row) => {
  return {
    id: String(row.id || ""),
    status: String(row.status || ""),
    error: typeof row.error === "string" && row.error.trim() ? row.error : null,
    steps: Array.isArray(row.steps) ? row.steps : [],
    createdAtMs: numberOf(row.createdAtMs) || 0,
    startedAtMs: numberOf(row.startedAtMs),
    heartbeatAtMs: numberOf(row.heartbeatAtMs),
    finishedAtMs: numberOf(row.finishedAtMs),
    lastMigration:
      typeof row.lastMigration === "string" && row.lastMigration
        ? row.lastMigration
        : null,
    nowMs: numberOf(row.nowMs),
    otherActivityAtMs: numberOf(row.otherActivityAtMs),
  };
};

// Pure: what READ_FACTS_SQL printed.
const factsOf = (output) => {
  const applied = valuesOf(output, "applied")[0];

  return {
    nowMs: numberOf(valuesOf(output, "now")[0]),
    // null when the database has no migrations table.
    applied:
      applied === undefined
        ? null
        : applied
            .split(",")
            .filter(Boolean)
            .map((timestamp) => {
              return Number(timestamp);
            }),
    newestMigration: valuesOf(output, "newest")[0] || null,
    setting: jsonOf(valuesOf(output, "setting")[0] || ""),
    runs: valuesOf(output, "run").map(jsonOf).filter(Boolean).map(runOf),
  };
};

/*
 * Pure: the timestamps of the migrations a release lists, either in
 * rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv (`<13 digits>\t<name>`)
 * or a historical release's SchemaMigrations/Index.ts (`export default [ ... ]`);
 * null when it lists none either way.
 */
const migrationTimestampsOf = (source) => {
  const raw = String(source || "");
  const text = raw
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/[^\n]*/g, " ");
  const start = text.indexOf("export default [");

  if (start !== -1) {
    const end = text.indexOf("]", start);
    const list = text.slice(
      start + "export default [".length,
      end === -1 ? text.length : end,
    );
    const timestamps = [];

    for (const name of list.match(/[A-Za-z_$][\w$]*/g) || []) {
      const timestamp = /(\d{13})$/.exec(name);

      if (timestamp) {
        timestamps.push(Number(timestamp[1]));
      }
    }

    return timestamps.length > 0 ? timestamps : null;
  }

  // Rust baseline TSV: `<13-digit-timestamp>\t<MigrationName>` per line.
  const tsvTimestamps = [];
  for (const line of raw.split(/\r?\n/)) {
    const match = /^(\d{13})\t\S+/.exec(line.trim());
    if (match) {
      tsvTimestamps.push(Number(match[1]));
    }
  }

  return tsvTimestamps.length > 0 ? tsvTimestamps : null;
};

// Pure: how many of a release's migrations the database has not run; null when either is unknown.
const pendingCountOf = (timestamps, applied) => {
  if (!Array.isArray(timestamps) || !Array.isArray(applied)) {
    return null;
  }

  const ran = {};

  for (const timestamp of applied) {
    ran[timestamp] = true;
  }

  return timestamps.filter((timestamp) => {
    return !ran[timestamp];
  }).length;
};

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

/*
 * The migrations of the release at `commit` (the working tree's when null),
 * by their timestamps; null when it lists none that can be read.
 */
const targetMigrationsOf = (options) => {
  const fileSystem = options.fileSystem || fs;

  for (const file of MIGRATIONS_INDEX_FILES) {
    let source = null;

    if (options.commit) {
      const shown = options.runGit(["show", `${options.commit}:${file}`], {
        cwd: options.cwd,
      });

      source = succeeded(shown) ? String(shown.stdout || "") : null;
    } else {
      try {
        source = fileSystem.readFileSync(path.join(options.cwd, file), "utf8");
      } catch (_error) {
        source = null;
      }
    }

    if (source !== null) {
      return migrationTimestampsOf(source);
    }
  }

  return null;
};

// Why psql did not answer, in a few words: its own, as a rule.
const whyNotOf = (result) => {
  if (!result) {
    return "psql did not run";
  }

  if (result.error) {
    const code = result.error.code || result.error.message || result.error;

    return code === "ETIMEDOUT"
      ? "psql did not finish in time"
      : `psql did not run: ${code}`;
  }

  const said = linesOf(result.stderr)
    .concat(linesOf(result.stdout))
    .map((line) => {
      return line.replace(/^psql:(\S*:)?\s*(error:\s*)?/i, "");
    })[0];

  if (said) {
    return said.length > 200 ? `${said.slice(0, 200)}...` : said;
  }

  return `psql ended with exit code ${result.status}`;
};

/*
 * Runs SQL with psql in the postgres container, as config.env connects:
 * { ok, output } or { ok: false, error }. runCommand has spawnSync's
 * signature, its options taking `input` for standard input.
 */
const runSqlWith = (runCommand, settings) => {
  return (sql) => {
    const database = databaseOf(settings);
    const result = runCommand(
      "docker",
      [
        "compose",
        "exec",
        "-T",
        "postgres",
        "sh",
        "-c",
        PSQL_SCRIPT,
        "oneuptime-pre-upgrade-backup",
        database.host,
        database.port,
        database.user,
        database.name,
      ],
      { input: `${database.password}\n${sql}\n`, timeout: PSQL_TIMEOUT_MS },
    );

    return succeeded(result)
      ? { ok: true, output: String(result.stdout || "") }
      : { ok: false, error: whyNotOf(result) };
  };
};

// Pure: whether a backup taken before an upgrade covers the database as it is (Common's isCoveringPreUpgradeBackup).
const isCovering = (run, newestMigration, nowMs) => {
  return (
    run.status === "succeeded" &&
    Boolean(newestMigration) &&
    run.lastMigration === newestMigration &&
    run.finishedAtMs !== null &&
    nowMs - run.finishedAtMs <= COVERS_FOR_MS
  );
};

const isStopped = (run, nowMs) => {
  const lastSign =
    run.heartbeatAtMs !== null
      ? run.heartbeatAtMs
      : run.startedAtMs !== null
        ? run.startedAtMs
        : run.createdAtMs;

  return nowMs - lastSign > STOPPED_AFTER_MS;
};

// Pure: whether a run queued before is one to wait for rather than queue a second.
const isUnderWay = (run, nowMs) => {
  return (
    run.status === "queued" ||
    (run.status === "running" && !isStopped(run, nowMs))
  );
};

/*
 * Pure: what to do about the run after one more look at its row (Common's
 * judgePreUpgradeBackup): wait, succeeded, not-licensed, no-worker, failed,
 * cancelled, stopped or timed-out.
 */
const judge = (options) => {
  const run = options.run;

  if (run.status === "succeeded") {
    return "succeeded";
  }

  if (run.status === "failed") {
    return run.error && run.error.trim() === LICENSE_REQUIRED_MESSAGE
      ? "not-licensed"
      : "failed";
  }

  if (run.status === "cancelled") {
    return "cancelled";
  }

  if (options.waitedMs >= options.timeoutMs) {
    return "timed-out";
  }

  if (run.status === "queued") {
    const unclaimedSince = Math.max(
      run.createdAtMs,
      options.lastWorkerSignMs === null
        ? run.createdAtMs
        : options.lastWorkerSignMs,
    );

    return options.nowMs - unclaimedSince >= UNCLAIMED_AFTER_MS
      ? "no-worker"
      : "wait";
  }

  if (run.status === "running") {
    return isStopped(run, options.nowMs) ? "stopped" : "wait";
  }

  return "wait";
};

// "45 s", "2 min 30 s", "12 min", "1 h 5 min".
const durationOf = (ms) => {
  const seconds = Math.max(0, Math.round(ms / 1000));

  if (seconds < 60) {
    return `${seconds} s`;
  }

  const minutes = Math.floor(seconds / 60);

  if (minutes < 10 && seconds % 60 > 0) {
    return `${minutes} min ${seconds % 60} s`;
  }

  return minutes < 60
    ? `${minutes} min`
    : `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
};

const STEP_WORDS = {
  "check-destination": "checking the destination",
  "back-up-postgres": "backing up PostgreSQL",
  "back-up-clickhouse": "backing up ClickHouse",
  "verify-backup": "checking the backup",
  "delete-old-backups": "deleting the backups older than the retention",
};

const sizeOf = (bytes) => {
  return bytes >= 1024 * 1024 * 1024
    ? `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`
    : `${Math.round(bytes / (1024 * 1024))} MB`;
};

// Pure: where a running backup is, in a few words: "backing up PostgreSQL, 512 MB of 2.0 GB".
const progressOf = (steps) => {
  const running = (Array.isArray(steps) ? steps : []).filter((step) => {
    return step && step.status === "running";
  })[0];

  if (!running) {
    return "";
  }

  const words = STEP_WORDS[running.key] || String(running.key || "");
  const progress = running.progress || {};

  return typeof progress.doneBytes === "number" &&
    typeof progress.totalBytes === "number" &&
    progress.totalBytes > 0
    ? `${words}, ${sizeOf(progress.doneBytes)} of ${sizeOf(progress.totalBytes)}`
    : words;
};

/*
 * Pure: why the update stops, for a run that did not succeed (Common's
 * describePreUpgradeBackupRefusal), and `command` to run again: npm run
 * update, or npm run upgrade, which takes the same backup (#13098).
 */
const refusalOf = (verdict, error, timeoutMinutes, command) => {
  const again = command || "npm run update";
  const reason =
    verdict === "cancelled"
      ? "it was cancelled"
      : verdict === "stopped"
        ? "the worker taking it stopped answering"
        : verdict === "timed-out"
          ? `it did not finish within ${timeoutMinutes} minutes (${TIMEOUT_SETTING})`
          : "it failed";
  const said =
    error && String(error).trim()
      ? `: ${String(error).trim().replace(/\.$/, "")}`
      : "";

  return `The backup taken before the new release's migrations did not succeed, as ${reason}${said}. Settings > Backups in the Admin Dashboard shows it. Fix what stopped it and run ${again} again, or skip that backup for this one update: ${SKIP_SETTING}=true ${again}`;
};

// The wait, as config.env (or the shell) bounds it: DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES.
const timeoutMinutesOf = (settings, env) => {
  const given = String(
    (env && env[TIMEOUT_SETTING]) ||
      (settings && settings.get(TIMEOUT_SETTING)) ||
      "",
  ).trim();
  const minutes = Number(given);

  return /^\d+$/.test(given) && minutes >= 1
    ? minutes
    : DEFAULT_TIMEOUT_MINUTES;
};

const defaultSleep = (ms) => {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
};

/*
 * Has the backup taken before the release updated to migrates, or says why
 * none is. Options: runSql (runSqlWith's), targetMigrations (the release's
 * timestamps, or null), force (back up with no migration to run: npm run
 * update's --run-backup), toVersion, timeoutMinutes, log, command (the one
 * the person ran: npm run update, or npm run upgrade), and for the tests
 * now, sleep, pollIntervalInMs, logIntervalInMs. Resolves { outcome,
 * pending, backupRunId, error, ms }; outcome is one of:
 *
 *   not-needed     no migration to run
 *   unreachable    psql could not read the database (error)
 *   not-set-up     no backup setting (the server's answer said otherwise)
 *   off            scheduled backups turned off
 *   already-taken  a backup taken before an upgrade covers the database
 *   taken          taken now
 *   not-licensed   the license does not include backups
 *   no-worker      no worker took it in three minutes: withdrawn
 *   failed         failed, cancelled, its worker gone or out of time (error)
 */
const takeBackupBeforeUpdate = async (options) => {
  const given = options || {};
  const log = given.log || console.log;
  const now =
    given.now ||
    (() => {
      return Date.now();
    });
  const sleep = given.sleep || defaultSleep;
  const timeoutMinutes = given.timeoutMinutes || DEFAULT_TIMEOUT_MINUTES;
  const timeoutMs = timeoutMinutes * 60 * 1000;
  const pollMs = given.pollIntervalInMs || POLL_INTERVAL_MS;
  const logMs = given.logIntervalInMs || LOG_INTERVAL_MS;
  const runSql = given.runSql;
  const command = given.command || "npm run update";

  const read = runSql(READ_FACTS_SQL);

  if (!read.ok) {
    return { outcome: "unreachable", pending: null, error: read.error };
  }

  const facts = factsOf(read.output);
  const pending = pendingCountOf(given.targetMigrations, facts.applied);
  const result = (outcome, extra) => {
    return Object.assign({ outcome: outcome, pending: pending }, extra || {});
  };

  if (pending === 0 && !given.force) {
    return result("not-needed");
  }

  if (!facts.setting) {
    return result("not-set-up");
  }

  if (facts.setting.isEnabled === false) {
    return result("off");
  }

  const factsNowMs = facts.nowMs === null ? now() : facts.nowMs;
  const covering = facts.runs.filter((run) => {
    return isCovering(run, facts.newestMigration, factsNowMs);
  })[0];

  if (covering) {
    return result("already-taken", {
      backupRunId: covering.id,
      ms: factsNowMs - covering.finishedAtMs,
    });
  }

  const underWay = facts.runs.filter((run) => {
    return isUnderWay(run, factsNowMs);
  })[0];
  let id;

  if (underWay) {
    id = underWay.id;
    log(
      `    Waiting for backup ${id}, queued before an upgrade, to finish before anything is pulled.`,
    );
  } else {
    const queued = runSql(
      queueRunSql({
        toVersion: given.toVersion,
        pendingMigrationCount: pending,
        requestedBy: `${command} on ${given.hostName || os.hostname()}`,
      }),
    );
    id = queued.ok ? valuesOf(queued.output, "queued")[0] : null;

    if (!id || !UUID.test(id)) {
      return result("failed", {
        error: `The backup could not be queued: ${queued.ok ? "PostgreSQL returned no id" : queued.error}.`,
      });
    }

    log(
      `    Backing up PostgreSQL before ${pending === null ? "the new release's migrations" : `the ${pending} schema migration(s) of the new release`}, while OneUptime still runs: queued backup ${id}, which the app's worker takes within a minute. This waits for it, at most ${timeoutMinutes} minutes (${TIMEOUT_SETTING}).`,
    );
  }

  const startedAt = now();
  let lastSaidAt = startedAt;
  let lastWorkerSignMs = null;
  let failingSince = null;

  for (;;) {
    const polled = runSql(readRunSql(id));
    const row = polled.ok
      ? jsonOf(valuesOf(polled.output, "run")[0] || "")
      : null;

    if (!polled.ok) {
      failingSince = failingSince === null ? now() : failingSince;

      if (now() - failingSince >= READ_FAILURE_TOLERANCE_MS) {
        return result("failed", {
          backupRunId: id,
          error: refusalOf(
            "failed",
            `its state could not be read: ${polled.error}`,
            timeoutMinutes,
            command,
          ),
        });
      }

      await sleep(pollMs);
      continue;
    }

    failingSince = null;

    if (!row) {
      return result("failed", {
        backupRunId: id,
        error: refusalOf(
          "failed",
          "it is no longer listed",
          timeoutMinutes,
          command,
        ),
      });
    }

    const run = runOf(row);
    const nowMs = run.nowMs === null ? now() : run.nowMs;

    if (
      run.otherActivityAtMs !== null &&
      (lastWorkerSignMs === null || run.otherActivityAtMs > lastWorkerSignMs)
    ) {
      lastWorkerSignMs = run.otherActivityAtMs;
    }

    const verdict = judge({
      run: run,
      nowMs: nowMs,
      waitedMs: now() - startedAt,
      timeoutMs: timeoutMs,
      lastWorkerSignMs: lastWorkerSignMs,
    });

    if (verdict === "wait") {
      if (now() - lastSaidAt >= logMs) {
        lastSaidAt = now();

        const progress = progressOf(run.steps);

        log(
          run.status === "queued"
            ? `    Still waiting for the app's worker to take backup ${id}, ${durationOf(nowMs - run.createdAtMs)} so far.`
            : `    Still backing up${progress ? `: ${progress}` : ""}, ${durationOf(nowMs - (run.startedAtMs === null ? run.createdAtMs : run.startedAtMs))} so far.`,
        );
      }

      await sleep(pollMs);
      continue;
    }

    if (verdict === "succeeded") {
      return result("taken", {
        backupRunId: id,
        ms:
          (run.finishedAtMs === null ? nowMs : run.finishedAtMs) -
          (run.startedAtMs === null ? run.createdAtMs : run.startedAtMs),
      });
    }

    if (verdict === "not-licensed") {
      return result("not-licensed", { backupRunId: id });
    }

    if (verdict === "no-worker") {
      const withdrawn = runSql(withdrawRunSql(id));

      if (withdrawn.ok && valuesOf(withdrawn.output, "withdrawn")[0] === "0") {
        // A worker took it meanwhile.
        continue;
      }

      return result("no-worker", {
        backupRunId: id,
        ms: nowMs - run.createdAtMs,
      });
    }

    if (verdict === "timed-out") {
      runSql(cancelRunSql(id));
    }

    return result("failed", {
      backupRunId: id,
      error: refusalOf(
        verdict,
        verdict === "timed-out" ? null : run.error,
        timeoutMinutes,
        command,
      ),
    });
  }
};

module.exports = {
  MARK,
  LICENSE_REQUIRED_MESSAGE,
  COVERS_FOR_MS,
  UNCLAIMED_AFTER_MS,
  STOPPED_AFTER_MS,
  DEFAULT_TIMEOUT_MINUTES,
  TIMEOUT_SETTING,
  SKIP_SETTING,
  STATE_KEY,
  MIGRATIONS_INDEX_FILES,
  PSQL_SCRIPT,
  READ_FACTS_SQL,
  readRunSql,
  queueRunSql,
  withdrawRunSql,
  cancelRunSql,
  factsOf,
  migrationTimestampsOf,
  pendingCountOf,
  targetMigrationsOf,
  runSqlWith,
  isCovering,
  isUnderWay,
  judge,
  durationOf,
  progressOf,
  refusalOf,
  timeoutMinutesOf,
  takeBackupBeforeUpdate,
};
