// The workflow runs that wait when OneUptime goes back to a Node.js release,
// which cannot go on with them. `npm run rollback` names them before it
// changes anything (#17074).

const { warn } = require("./StartOutput");
const { compareVersions } = require("./RunningVersion");
const { ROLLING_BACK_URL } = require("./RollbackCheck");

/*
 * WHY
 *
 * A run waits in a Sleep step, or for an approval. The server keeps what
 * wakes it in PostgreSQL (ou_jobs); the releases before 18.8.0 run on Node.js
 * and kept it in Valkey (BullMQ), and look nowhere else. So a run that waits
 * as one of them comes back is never woken: ten minutes after it was due it
 * ends with "Error", and its remaining steps do not run.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. psql is passed in (PreUpgradeBackup.runSqlWith).
 */

const FIRST_RUST_RELEASE = "18.8.0";

// The mark each line psql prints for this script starts with.
const MARK = "oneuptime-waiting-run:";

// How many runs are named, at most.
const NAMED_AT_MOST = 10;

const WAITING_RUNS_SQL = `SELECT '${MARK}' || json_build_object('workflow', w."name", 'project', p."name", 'dueAt', to_char(r."resumeAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), 'all', count(*) OVER ())::text FROM "WorkflowLog" r LEFT JOIN "Workflow" w ON w."_id" = r."workflowId" LEFT JOIN "Project" p ON p."_id" = r."projectId" WHERE r."workflowStatus" = 'Waiting' AND r."deletedAt" IS NULL ORDER BY r."resumeAt", r."_id" LIMIT ${NAMED_AT_MOST};`;

// Whether going back from release `from` to release `target` leaves them behind.
const areLeftBehind = (from, target) => {
  return (
    compareVersions(from, FIRST_RUST_RELEASE) >= 0 &&
    compareVersions(target, FIRST_RUST_RELEASE) < 0
  );
};

// The runs psql printed, the first that is due first.
const runsOf = (output) => {
  return String(output || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter((line) => {
      return line.indexOf(MARK) === 0;
    })
    .map((line) => {
      return JSON.parse(line.slice(MARK.length));
    });
};

// A name somebody gave, on one line of a terminal.
const nameOf = (name) => {
  return (
    String(name || "")
      // eslint-disable-next-line no-control-regex
      .replace(/[\u0000-\u001f\u007f-\u009f]+/g, " ")
      .trim()
      .slice(0, 100) || "a workflow without a name"
  );
};

// Names the runs that wait and what to do about them, or says why it cannot.
const sayWaitingRuns = (options) => {
  const target = options.target;
  const log = options.log;
  const read = options.runSql(WAITING_RUNS_SQL);
  const end =
    'ten minutes after it is due it ends with "Error", without its remaining steps';

  if (!read.ok) {
    log(
      warn(
        `Which workflow runs wait in a Sleep step or for an approval could not be read (${read.error}). OneUptime ${target} cannot go on with such a run: ${end}. How to roll back: ${ROLLING_BACK_URL}`,
      ),
    );
    return;
  }

  const runs = runsOf(read.output);

  if (runs.length === 0) {
    return;
  }

  const all = Number(runs[0].all);

  log(
    warn(
      all === 1
        ? `A workflow run waits in a Sleep step or for an approval, and OneUptime ${target} cannot go on with it: ${end}. Run the workflow again by hand once ${target} runs:`
        : `${all} workflow runs wait in a Sleep step or for an approval, and OneUptime ${target} cannot go on with such a run: ${end}. Run their workflows again by hand once ${target} runs:`,
    ),
  );

  for (const run of runs) {
    log(
      `    ${nameOf(run.workflow)}${run.project ? ` (project ${nameOf(run.project)})` : ""}${run.dueAt ? `, due ${run.dueAt} UTC` : ""}`,
    );
  }

  if (all > runs.length) {
    log(
      `    and ${all - runs.length} more: each project's Workflows > Runs lists its own with the status Waiting.`,
    );
  }
};

module.exports = { WAITING_RUNS_SQL, areLeftBehind, sayWaitingRuns };
