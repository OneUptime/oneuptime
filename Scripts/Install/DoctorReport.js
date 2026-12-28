// What `npm run doctor -- --json` prints: the run as one JSON document (#12821).

const path = require("path");
const { FINDING_ID_PATTERN, FINDING_LEVELS } = require("./DoctorFinding");
const { uncheckedChecksOf } = require("./UncheckedChecks");

/*
 * WHY
 *
 * The doctors printed words for a person, worst first, in colour: a cron
 * job, a monitoring system or a support engineer could only scrape them.
 * With --json, `npm run doctor`, HelmChart/Public/diagnose.sh and the
 * quickstart's doctor print one JSON document instead, of one shape for
 * the three (DoctorReport.schema.json, beside this file), and exit with the
 * code they exit with without it. Each finding has its stable id
 * (DoctorFinding.js), and the server's findings keep the id OneUptime gave
 * them (InstallationHealthFindingId), so two runs can be compared, and one
 * finding alerted on or muted.
 *
 * THE SHAPE (schemaVersion 1)
 *
 *   {
 *     schemaVersion: 1,
 *     tool: "npm-run-doctor" | "diagnose-sh" | "quickstart-doctor",
 *     toolVersion?: the OneUptime release the doctor came from (optional;
 *                   diagnose.sh writes its release or "unreleased")
 *     version:   the OneUptime version the server says it runs, or null
 *     checkedAt: when the run began (ISO 8601)
 *     target: { kind: "docker-compose" | "docker-compose-quickstart"
 *               | "kubernetes", context, namespace, release, folder,
 *               host }: what was checked; null where it does not apply
 *     findings: [{ id, level: "fix" | "warn" | "note" | "ok",
 *                  source: "host" | "server", component, title, fix,
 *                  details }]
 *     skipped:  [{ id, source, component, title, fix }]: the checks that
 *               could not run, and why
 *     summary:  the last line the run prints for a person
 *     exitCode: 0, 1 (something to fix) or 2 (checks could not run)
 *   }
 *
 * `title` is what was found, in one English sentence; `component` what it
 * is about (a service, a pod, a datastore, the server's own title of its
 * finding), when two findings of one id would otherwise read alike. The
 * level of a finding of diagnose.sh's CRITICAL is "fix", of its WARNING
 * "warn", of its INFO "note".
 *
 * The shape is only added to. A field keeps its name and its meaning, and
 * an id the thing it names; a reader ignores a field it does not know. A
 * change that is not an addition comes with schemaVersion 2. The scheduled
 * doctor and the support bundle read it (#12820, #12797).
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const DOCTOR_REPORT_SCHEMA_VERSION = 1;
const DOCTOR_REPORT_SCHEMA_FILE = path.join(
  __dirname,
  "DoctorReport.schema.json",
);

// The id of a finding made without one: a fault of the doctor's, which Tests/Ops/DoctorReport.test.js keeps out.
const UNIDENTIFIED_ID = "unidentified";

/*
 * Pure: an id as the report has it, kebab-case: as it is, a server's
 * written another way made kebab-case, and none "unidentified".
 */
const reportIdOf = (id) => {
  const text = String(id === undefined || id === null ? "" : id);

  if (FINDING_ID_PATTERN.test(text)) {
    return text;
  }

  return (
    text
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "") || UNIDENTIFIED_ID
  );
};

const textOrNull = (value) => {
  return value === undefined || value === null || value === ""
    ? null
    : String(value);
};

/*
 * Pure: a finding of the doctor's as the report has it. A finding the
 * server answered is titled with its own sentence, its title (PostgreSQL)
 * being its component.
 */
const reportFindingOf = (entry) => {
  return {
    id: reportIdOf(entry.id),
    level: entry.level,
    source: entry.source === "server" ? "server" : "host",
    component: textOrNull(entry.component),
    title: String(entry.sentence || entry.message || ""),
    fix: textOrNull(entry.fix),
    details: (Array.isArray(entry.details) ? entry.details : []).map(String),
  };
};

/*
 * Pure: the report of a run of `npm run doctor` (or of another doctor
 * that makes its findings as it does). given: { tool, checkedAt (a Date),
 * target, findings, answer (the server's answer to POST
 * /api/admin/health/doctor, or null when it gave none), skipped (the
 * doctor's own checks that could not run: { id, component, title, fix }),
 * summary, exitCode }. The notes that name checks of the server's that
 * could not run are the report's `skipped`, a check at a time, rather than
 * findings; the doctor's own follow them.
 */
const doctorReportOf = (given) => {
  const answer =
    given.answer && typeof given.answer === "object" ? given.answer : null;
  const version =
    answer &&
    answer.version &&
    typeof answer.version.current === "string" &&
    answer.version.current
      ? answer.version.current
      : null;
  const target = given.target || {};

  return {
    schemaVersion: DOCTOR_REPORT_SCHEMA_VERSION,
    tool: given.tool,
    version: version,
    checkedAt:
      given.checkedAt instanceof Date
        ? given.checkedAt.toISOString()
        : new Date().toISOString(),
    target: {
      kind: target.kind,
      context: textOrNull(target.context),
      namespace: textOrNull(target.namespace),
      release: textOrNull(target.release),
      folder: textOrNull(target.folder),
      host: textOrNull(target.host),
    },
    findings: (given.findings || [])
      .filter((entry) => {
        return (
          entry &&
          FINDING_LEVELS.indexOf(entry.level) !== -1 &&
          !(entry.uncheckedCount > 0)
        );
      })
      .map(reportFindingOf),
    skipped: uncheckedChecksOf(answer)
      .map((entry) => {
        return {
          id: reportIdOf(entry.check),
          source: "server",
          component: textOrNull(entry.title),
          title: entry.sentence,
          fix: null,
        };
      })
      .concat(
        // The doctor's own checks that could not run (oneuptime doctor --kubernetes, #12819).
        (given.skipped || []).map((entry) => {
          return {
            id: reportIdOf(entry.id),
            source: "host",
            component: textOrNull(entry.component),
            title: String(entry.title || entry.message || ""),
            fix: textOrNull(entry.fix),
          };
        }),
      ),
    summary: String(given.summary || ""),
    exitCode: given.exitCode,
  };
};

/*
 * Pure: what --quiet prints: nothing when no finding is to fix or worth a
 * look and every check ran, else those findings, worst first, then the
 * notes that name checks that could not run, and the summary. `linesOf`
 * is the doctor's own (a finding's lines, as it prints them).
 */
const quietLinesOf = (findings, summary, linesOf) => {
  const ofLevel = (level) => {
    return findings.filter((entry) => {
      return entry && entry.level === level;
    });
  };
  const attention = ofLevel("fix")
    .concat(ofLevel("warn"))
    .concat(
      ofLevel("note").filter((entry) => {
        return entry.uncheckedCount > 0;
      }),
    );

  if (attention.length === 0) {
    return [];
  }

  return ["What needs attention on this server:"]
    .concat(
      attention.map((entry) => {
        return linesOf(entry).join("\n");
      }),
    )
    .concat(["", summary]);
};

module.exports = {
  DOCTOR_REPORT_SCHEMA_VERSION,
  DOCTOR_REPORT_SCHEMA_FILE,
  UNIDENTIFIED_ID,
  reportIdOf,
  reportFindingOf,
  doctorReportOf,
  quietLinesOf,
};
