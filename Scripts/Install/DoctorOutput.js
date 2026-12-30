/*
 * How every doctor prints what it found (#12819): `npm run doctor`
 * (Doctor.js) and the standalone quickstart's doctor (QuickstartDoctor.js,
 * which the App image carries with this file) print a finding, and end a
 * run, the same way, and so does `oneuptime doctor --kubernetes`
 * (rust/crates/ou-ops/src/doctor/).
 *
 * A finding is DoctorFinding.js's: its level (fix, warn, note or ok), what
 * was found, the lines that show it, its fix and the guide that explains
 * it. Each prints as a mark - ✗ to fix, ! worth a look, • worth knowing,
 * ✓ passed - and what was found, then its details, fix and guide indented
 * under it. The run ends with one line that counts what is to fix and what
 * is worth a look, and never says all is well while a check could not run.
 *
 * CommonJS with no dependencies but its neighbours, and no syntax newer
 * than Node.js 12, as the other install scripts.
 */

const { MARKS } = require("./StartOutput");
const { uncheckedSummaryOf } = require("./UncheckedChecks");

// "1 thing to fix.", "3 things to fix, and 2 worth a look.", "Everything looks right."
const summaryOf = (findings) => {
  const toFix = findings.filter((entry) => {
    return entry.level === "fix";
  }).length;
  const toWarn = findings.filter((entry) => {
    return entry.level === "warn";
  }).length;
  const things = (count) => {
    return `${count} ${count === 1 ? "thing" : "things"}`;
  };

  if (toFix > 0 && toWarn > 0) {
    return `${things(toFix)} to fix, and ${toWarn} worth a look.`;
  }

  if (toFix > 0) {
    return `${things(toFix)} to fix.`;
  }

  if (toWarn > 0) {
    return `Nothing to fix. ${things(toWarn)} worth a look.`;
  }

  // Never while a check of the server's could not run (#12759).
  const unchecked = uncheckedSummaryOf(findings);

  if (unchecked) {
    return unchecked;
  }

  return "Everything looks right.";
};

// The mark of a note: neither a fault nor a pass.
const NOTE_MARK = "•";

// A finding's lines: the mark and what is wrong, then its details and its fix, indented.
const linesOf = (entry) => {
  const mark =
    entry.level === "fix"
      ? MARKS.stop
      : entry.level === "ok"
        ? MARKS.ok
        : entry.level === "note"
          ? NOTE_MARK
          : MARKS.warn;
  const lines = [`  ${mark} ${entry.message}`];

  for (const detail of entry.details) {
    lines.push(`        ${detail}`);
  }

  if (entry.fix) {
    lines.push(`      Fix: ${entry.fix}`);
  }

  // Where it is explained, with the commands that confirm and fix it (#12794).
  if (entry.guide) {
    lines.push(`      Guide: ${entry.guide}`);
  }

  return lines;
};

module.exports = {
  NOTE_MARK,
  summaryOf,
  linesOf,
};
