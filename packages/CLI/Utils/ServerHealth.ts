import type {
  InstallationHealthAnswer,
  InstallationHealthFinding,
  InstallationHealthUnchecked,
} from "Common/Types/InstallationHealth/InstallationHealth";

/*
 * WHAT `oneuptime doctor` SAYS OF THE SERVER'S OWN HEALTH (#12810).
 *
 * With a master API key the doctor asks GET /api/admin/health/doctor: the
 * answer the Admin Dashboard's OneUptime Health overview and `npm run
 * doctor` show, an InstallationHealthAnswer. It lists what is wrong with
 * this OneUptime, each finding with its stable id, its level ("fix" or
 * "warn"), what is wrong and how to fix it, and the checks that could not
 * run. The doctor used to read a `status` the answer does not have, and so
 * said "healthy" whatever the findings were.
 *
 * Now its server-health check fails when a finding is to fix, warns when
 * one is worth a look or when a check of the server's could not run, and
 * passes only when the server found nothing wrong in the checks it ran.
 * Each finding is listed, and is in --json with its id.
 *
 * Only types come from Common: the answer is read here, so the CLI's
 * bundle does not take in the server's health code. Where a finding is
 * fixed is the doctors' own rule, Scripts/Install/ServerFindings.js, which
 * says it for npm run doctor, diagnose.sh and oneuptime doctor --kubernetes
 * (#12819), and which the bundle holds.
 */

interface ServerFindingsModule {
  GUIDES_ORIGIN: string;
  serverLinkOf: (
    finding: { adminPath?: unknown; guidePath?: unknown },
    publicUrl: string,
  ) => string | null;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const ServerFindings: ServerFindingsModule = require("../../../Scripts/Install/ServerFindings");

// The guides a finding's guidePath is on.
export const GUIDES_ORIGIN: string = ServerFindings.GUIDES_ORIGIN;

// A finding whose check could not run is "unchecked-" and the check (#12759).
const UNCHECKED_FINDING_PREFIX: string = "unchecked-";

export type ServerHealthStatus = "pass" | "warn" | "fail";

// One finding of the server's, as the doctor lists it and as --json has it.
export interface ServerHealthFinding {
  // The server's stable id: an InstallationHealthFindingId, or "setup-" and the setup step's id.
  id: string;
  level: "fix" | "warn";
  // What it is about: "PostgreSQL", "Email".
  title: string;
  // What is wrong and why.
  sentence: string;
  // How to fix it, in the server's words; null when a page is the fix.
  fix: string | null;
  // Where it is fixed: a page of this server's Admin Dashboard, or a guide.
  link: string | null;
}

// A check of the server's that could not run, and why.
export interface ServerHealthUnchecked {
  check: string;
  title: string;
  sentence: string;
}

export interface ServerHealthVerdict {
  status: ServerHealthStatus;
  detail: string;
  findings: Array<ServerHealthFinding>;
  unchecked: Array<ServerHealthUnchecked>;
}

/*
 * The server's answer, or null when it is not one: a proxy's page, or a
 * server whose answer has no findings. What is in it is still read with
 * care, as it came over the network.
 */
export function readInstallationHealthAnswer(
  data: unknown,
): InstallationHealthAnswer | null {
  if (
    !data ||
    typeof data !== "object" ||
    Array.isArray(data) ||
    !Array.isArray((data as { findings?: unknown }).findings)
  ) {
    return null;
  }

  return data as InstallationHealthAnswer;
}

function textOf(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

// The origin of the OneUptime the CLI talks to, which the Admin Dashboard's pages are on.
function originOf(apiUrl: string): string {
  try {
    return new URL(apiUrl).origin;
  } catch {
    return apiUrl.replace(/\/+$/, "");
  }
}

// Where a finding is fixed: its Admin Dashboard page on this OneUptime, else its guide.
function linkOf(
  finding: InstallationHealthFinding,
  apiUrl: string,
): string | null {
  return ServerFindings.serverLinkOf(finding, originOf(apiUrl));
}

// The answer's findings the doctor lists: each with a level of fix or warn, and words.
export function serverHealthFindingsOf(
  answer: InstallationHealthAnswer,
  apiUrl: string,
): Array<ServerHealthFinding> {
  const findings: Array<ServerHealthFinding> = [];

  for (const entry of answer.findings) {
    if (!entry || typeof entry !== "object") {
      continue;
    }

    const level: string = textOf(entry.level);
    const sentence: string = textOf(entry.sentence);

    if ((level !== "fix" && level !== "warn") || !sentence) {
      continue;
    }

    findings.push({
      id: textOf(entry.id),
      level: level,
      title: textOf(entry.title),
      sentence: sentence,
      fix: textOf(entry.fixSentence) || null,
      link: linkOf(entry, apiUrl),
    });
  }

  return findings;
}

/*
 * The checks the answer says could not run and are no finding of their
 * own, as `npm run doctor` says them (Scripts/Install/UncheckedChecks.js).
 * Empty when every check ran, and from a server older than the list.
 */
export function serverHealthUncheckedOf(
  answer: InstallationHealthAnswer,
): Array<ServerHealthUnchecked> {
  if (!Array.isArray(answer.unchecked)) {
    return [];
  }

  const findingIds: Array<string> = answer.findings
    .filter((entry: InstallationHealthFinding): boolean => {
      return Boolean(entry) && typeof entry.id === "string";
    })
    .map((entry: InstallationHealthFinding): string => {
      return entry.id;
    });
  const unchecked: Array<ServerHealthUnchecked> = [];

  for (const entry of answer.unchecked as Array<InstallationHealthUnchecked>) {
    if (!entry || typeof entry !== "object") {
      continue;
    }

    const check: string = textOf(entry.check);
    const sentence: string = textOf(entry.sentence);

    if (
      !sentence ||
      findingIds.includes(`${UNCHECKED_FINDING_PREFIX}${check}`)
    ) {
      continue;
    }

    unchecked.push({
      check: check,
      title: textOf(entry.title) || check,
      sentence: sentence,
    });
  }

  return unchecked;
}

function countOf(count: number, one: string, other: string): string {
  return `${count} ${count === 1 ? one : other}`;
}

/*
 * The server-health check of an answer to GET /api/admin/health/doctor:
 * fail when a finding is to fix, warn when one is worth a look or a check
 * could not run, pass when the server found nothing wrong. An answer that
 * is not one warns: a doctor that cannot tell says so.
 */
export function serverHealthVerdictOf(
  data: unknown,
  apiUrl: string,
): ServerHealthVerdict {
  const answer: InstallationHealthAnswer | null =
    readInstallationHealthAnswer(data);

  if (!answer) {
    return {
      status: "warn",
      detail:
        "The server's answer to /api/admin/health/doctor lists no findings the CLI can read, so it cannot tell how OneUptime is. Open OneUptime Health in the Admin Dashboard.",
      findings: [],
      unchecked: [],
    };
  }

  const findings: Array<ServerHealthFinding> = serverHealthFindingsOf(
    answer,
    apiUrl,
  );
  const unchecked: Array<ServerHealthUnchecked> =
    serverHealthUncheckedOf(answer);
  const toFix: number = findings.filter(
    (finding: ServerHealthFinding): boolean => {
      return finding.level === "fix";
    },
  ).length;
  const worthALook: number = findings.length - toFix;
  const checkedCount: number = Array.isArray(answer.checked)
    ? answer.checked.length
    : 0;
  const notRun: string =
    unchecked.length > 0
      ? `; ${countOf(unchecked.length, "check", "checks")} could not run`
      : "";

  if (findings.length > 0) {
    const counts: Array<string> = [];

    if (toFix > 0) {
      counts.push(`${countOf(toFix, "finding", "findings")} to fix`);
    }

    if (worthALook > 0) {
      counts.push(
        toFix > 0
          ? `${worthALook} worth a look`
          : `${countOf(worthALook, "finding", "findings")} worth a look`,
      );
    }

    return {
      status: toFix > 0 ? "fail" : "warn",
      detail: `The server reports ${counts.join(" and ")}${notRun}.`,
      findings: findings,
      unchecked: unchecked,
    };
  }

  if (unchecked.length > 0) {
    return {
      status: "warn",
      detail: `Nothing wrong found in ${checkedCount} of the server's ${checkedCount + unchecked.length} checks; ${unchecked.length} could not run.`,
      findings: findings,
      unchecked: unchecked,
    };
  }

  return {
    status: "pass",
    detail:
      checkedCount > 0
        ? `The server found nothing wrong in its ${countOf(checkedCount, "check", "checks")}.`
        : "The server found nothing wrong.",
    findings: findings,
    unchecked: unchecked,
  };
}

// The lines the doctor prints under its server-health check: each finding, its fix, and each check that could not run.
export function serverHealthLinesOf(
  findings: Array<ServerHealthFinding>,
  unchecked: Array<ServerHealthUnchecked>,
): Array<string> {
  const lines: Array<string> = [];

  for (const finding of findings) {
    lines.push(
      `    ${finding.level === "fix" ? "To fix" : "Worth a look"}: ${finding.title ? `${finding.title}: ` : ""}${finding.sentence}`,
    );

    const fix: string = [finding.fix, finding.link]
      .filter((part: string | null): boolean => {
        return Boolean(part);
      })
      .join(" ");

    if (fix) {
      lines.push(`      Fix: ${fix}`);
    }
  }

  for (const entry of unchecked) {
    lines.push(`    Not checked: ${entry.title}: ${entry.sentence}`);
  }

  return lines;
}
