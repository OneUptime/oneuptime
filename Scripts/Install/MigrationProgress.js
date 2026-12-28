// A database migration in progress, read from a service's last log lines: what `npm run doctor` says of an app still starting.

/*
 * WHY
 *
 * An upgrade applies the database migrations before the app answers, and a
 * long one keeps it from answering for minutes: Docker marks it starting,
 * then unhealthy. The doctor said only "still starting", or "fails its
 * health check" with its last lines, so an operator who could not tell
 * busy from hung restarted it - which rolls the migration in progress back,
 * and the next start runs it again from the beginning (#12884).
 *
 * The app says each migration as it starts and is done, and every 30
 * seconds while one runs longer, at every LOG_LEVEL but OFF
 * (Common/Server/Utils/Database/MigrationProgressLog.ts):
 *
 *   Applying schema migration AddFooIndex1809230000000 (3 of 12).
 *   Still applying schema migration AddFooIndex1809230000000 (3 of 12), 4m30s so far: waiting for a lock held by pid 4321 (...).
 *   Applied schema migration AddFooIndex1809230000000 (3 of 12) in 4m42s.
 *
 * So the last lines of a service that is starting, or failing its health
 * check, show whether a migration is in progress: one started or still
 * running, not done since, and no failure said after it. The words are
 * looked for anywhere in a line, so a prefix before them - a time, a level,
 * a JSON field - does not hide them.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const MIGRATION_LINE =
  /\b(Applying|Still applying|Applied) (schema|data|startup) migration ([A-Za-z0-9_$:-]+)( \(\d+(?: of \d+)?\))?/;

/*
 * What a run that failed says after its last migration line: the data and
 * startup runners ("Database Migration Failed:", "Startup Migration
 * Failed:"), a schema migration that could not get its locks, the data
 * migration chain halted, and the Postgres connection that applied the
 * schema migrations giving up.
 */
const MIGRATION_FAILED =
  /Migration Failed|could not get its locks|halting the migration chain|Database Connection Failed/;

/*
 * Pure: the migration in progress in these log lines, or null. `kind` is
 * "schema", "data" or "startup"; `place` " (3 of 12)" or ""; `waitsForLock`
 * whether the last line said of it is that it waits for a lock.
 */
const migrationInProgressOf = (lines) => {
  let last = null;
  let failedSince = false;

  (lines || []).forEach((line) => {
    const text = String(line || "");
    const match = MIGRATION_LINE.exec(text);

    if (match) {
      last = {
        verb: match[1],
        kind: match[2],
        name: match[3],
        place: match[4] || "",
        waitsForLock: /so far: waiting for a lock/.test(text),
      };
      failedSince = false;
      return;
    }

    if (last && MIGRATION_FAILED.test(text)) {
      failedSince = true;
    }
  });

  if (!last || last.verb === "Applied" || failedSince) {
    return null;
  }

  return {
    kind: last.kind,
    name: last.name,
    place: last.place,
    waitsForLock: last.waitsForLock,
  };
};

/*
 * Pure: what the doctor says of a service starting, or failing its health
 * check, while a migration is in progress - null when none is. Made with
 * Doctor.js's `finding`; `serviceLogs` are the service's last lines.
 */
const migrationInProgressFinding = (service, serviceLogs, finding) => {
  const progress = migrationInProgressOf(serviceLogs);

  if (!progress) {
    return null;
  }

  return finding(
    { id: "service-migrating", component: service },
    "warn",
    `The ${service} service is applying ${progress.kind} migration ${progress.name}${progress.place}, and answers once the migrations are done. Its last lines:`,
    `Let it finish: stopping or restarting ${service} now rolls this migration back, and the next start runs it again from the beginning.${
      progress.waitsForLock
        ? " It is waiting for a lock: its last line names the session that holds it, such as a psql or a backup left open in a transaction. Ending that session lets the migration go on."
        : ""
    } Run npm run doctor again in a minute.`,
    serviceLogs,
  );
};

module.exports = {
  migrationInProgressOf,
  migrationInProgressFinding,
};
