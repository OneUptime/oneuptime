// The checks OneUptime could not run, as npm run doctor says them (#12759).

/*
 * WHY
 *
 * OneUptime's answer to POST /api/admin/health/doctor lists its findings,
 * and the doctor said "Everything looks right." when it listed none. But a
 * check whose read failed - ClickHouse's disks while a replica is away, a
 * query that ran into its limit, a datastore it needs that does not answer
 * - found nothing either, and read as a pass. The answer now names each
 * check that could not run (`unchecked`, Common/Types/InstallationHealth),
 * with why:
 *
 *   - a check whose own read failed is a finding of its own, worth a look,
 *     which the doctor prints as every other;
 *   - the rest - left out for a datastore that does not answer, or for
 *     Valkey not listing its connections - are said here, a note for each
 *     reason, naming its checks.
 *
 * While one could not run, the summary is never "Everything looks right.":
 * it says how many of the server's checks found nothing, of how many, and
 * how many could not run, as the Admin Dashboard's card does. An answer
 * from a server older than the list names none, and the doctor says what
 * it said before.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

// A check whose own read failed is the finding "unchecked-<check>".
const UNCHECKED_FINDING_PREFIX = "unchecked-";

/*
 * Pure: the checks the server's answer says could not run and are no
 * finding of their own, one note for each reason - "ClickHouse disk,
 * ClickHouse health: Could not be checked, as ClickHouse does not answer."
 * - each with how many checks it names (`count`), and how many of the
 * server's checks ran (`checkedCount`); its checks' titles (`title`) and
 * its reason (`sentence`) apart too, as diagnose.sh lists them (#12819).
 * Empty when every check ran, and from a server older than the list.
 */
const uncheckedNotesOf = (answer) => {
  if (!answer || !Array.isArray(answer.unchecked)) {
    return [];
  }

  const findingIds = (Array.isArray(answer.findings) ? answer.findings : [])
    .filter((entry) => {
      return entry && typeof entry.id === "string";
    })
    .map((entry) => {
      return entry.id;
    });
  const checkedCount = Array.isArray(answer.checked)
    ? answer.checked.length
    : 0;
  const groups = [];

  for (const entry of answer.unchecked) {
    if (
      !entry ||
      typeof entry.sentence !== "string" ||
      !entry.sentence ||
      findingIds.indexOf(`${UNCHECKED_FINDING_PREFIX}${entry.check}`) !== -1
    ) {
      continue;
    }

    const title =
      typeof entry.title === "string" && entry.title
        ? entry.title
        : String(entry.check || "");
    const group = groups.find((other) => {
      return other.sentence === entry.sentence;
    });

    if (group) {
      group.titles.push(title);
    } else {
      groups.push({ sentence: entry.sentence, titles: [title] });
    }
  }

  return groups.map((group) => {
    return {
      message: `${group.titles.join(", ")}: ${group.sentence}`,
      count: group.titles.length,
      checkedCount: checkedCount,
      title: group.titles.join(", "),
      sentence: group.sentence,
    };
  });
};

/*
 * Pure: the same checks one by one, as --json lists them under `skipped`
 * (#12821): { check, title, sentence } each, in the answer's order. Empty
 * when every check ran, and from a server older than the list.
 */
const uncheckedChecksOf = (answer) => {
  if (!answer || !Array.isArray(answer.unchecked)) {
    return [];
  }

  const findingIds = (Array.isArray(answer.findings) ? answer.findings : [])
    .filter((entry) => {
      return entry && typeof entry.id === "string";
    })
    .map((entry) => {
      return entry.id;
    });

  return answer.unchecked
    .filter((entry) => {
      return (
        entry &&
        typeof entry.sentence === "string" &&
        entry.sentence &&
        findingIds.indexOf(`${UNCHECKED_FINDING_PREFIX}${entry.check}`) === -1
      );
    })
    .map((entry) => {
      return {
        check: String(entry.check || ""),
        title:
          typeof entry.title === "string" && entry.title
            ? entry.title
            : String(entry.check || ""),
        sentence: entry.sentence,
      };
    });
};

// Pure: how many checks the notes among `findings` say could not run.
const uncheckedCountOf = (findings) => {
  return findings.reduce((count, entry) => {
    return (
      count + (entry && entry.uncheckedCount > 0 ? entry.uncheckedCount : 0)
    );
  }, 0);
};

/*
 * Pure: the summary when nothing is to fix or worth a look but checks of
 * the server's could not run - "Nothing wrong found in 22 of the server's
 * 24 checks; 2 could not run." - and null when every check ran.
 */
const uncheckedSummaryOf = (findings) => {
  const count = uncheckedCountOf(findings);

  if (count === 0) {
    return null;
  }

  const note = findings.find((entry) => {
    return entry && entry.uncheckedCount > 0;
  });
  const checked =
    note && note.serverCheckedCount > 0 ? note.serverCheckedCount : 0;

  return `Nothing wrong found in ${checked} of the server's ${checked + count} checks; ${count} could not run.`;
};

module.exports = {
  UNCHECKED_FINDING_PREFIX,
  uncheckedNotesOf,
  uncheckedChecksOf,
  uncheckedCountOf,
  uncheckedSummaryOf,
};
