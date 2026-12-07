// A finding of `npm run doctor`'s, with the stable id its --json names it by (#12821).

/*
 * WHY
 *
 * The doctor's findings were { level, message, fix, details }: words for a
 * person, and nothing a script could hold on to. A monitoring system, a
 * cron job or a support engineer could not diff two runs, alert on one
 * finding or mute one they know of, and the server's own findings lost the
 * stable id OneUptime gives each (InstallationHealthFindingId).
 *
 * Each finding now has an id: kebab-case, the same from run to run and
 * from release to release, whatever its words say. Where the server has an
 * id for the same problem ("encryption-secret-mismatch", "valkey-memory"),
 * the doctor's finding on this host takes it too. A finding that can be
 * said of more than one thing in a run - a service, a datastore - also
 * names that thing, its component, so two of them are told apart.
 *
 *   finding("disk-low", "fix", message, fix, details)
 *   finding({ id: "service-restarting", component: "app" }, "fix", ...)
 *
 * The form from before ids, finding(level, message, fix, details), still
 * makes a finding, without an id: Tests/Ops/DoctorReport.test.js holds
 * every finding the install scripts make to having one.
 *
 * Shared by Doctor.js and the modules that make findings of their own
 * (BackupSchedule.js, BackupOffsiteCheck.js); the others are handed it.
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

// What a finding can be: to fix, worth a look, worth knowing, or right.
const FINDING_LEVELS = ["fix", "warn", "note", "ok"];

// What an id looks like: kebab-case, as the server's own are.
const FINDING_ID_PATTERN = /^[a-z0-9]+(-[a-z0-9]+)*$/;

/*
 * A finding: { id, component, level, message, fix, details }. `fix` is
 * the exact fix, on the line under it; `details` are lines shown under
 * that (a service's log). A note is a fact worth knowing that is no fault
 * - a product an admin switched off: always shown, after what needs
 * attention, and never counted. `identity` is the id, or { id, component };
 * a first argument that is a level makes one without an id.
 */
const finding = function () {
  const given = Array.prototype.slice.call(arguments);
  const identity =
    FINDING_LEVELS.indexOf(given[0]) === -1 ? given.shift() : null;
  const made = {
    level: given[0],
    message: given[1],
    fix: given[2] || null,
    details: given[3] || [],
  };
  const id = identity && typeof identity === "object" ? identity.id : identity;

  if (typeof id === "string" && id) {
    made.id = id;
  }

  if (identity && typeof identity === "object" && identity.component) {
    made.component = String(identity.component);
  }

  return made;
};

module.exports = {
  FINDING_LEVELS,
  FINDING_ID_PATTERN,
  finding,
};
