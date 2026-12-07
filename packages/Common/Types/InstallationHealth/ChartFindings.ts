/*
 * What the Helm chart found wrong with its values as it rendered (#12860):
 * the warnings helm install and helm upgrade print once, in NOTES.txt, which
 * scroll away in a CI log and which Argo CD, rendering with helm template,
 * never shows. The chart also renders them into the ConfigMap
 * <release>-chart-findings (HelmChart/Public/oneuptime/templates/
 * _chart-findings.tpl), which the app pod mounts. The app reads them from
 * there (Server/Utils/InstanceHealth/ChartFindings), and the OneUptime
 * Health page and POST /api/admin/health/doctor list each one, in the
 * chart's words (InstallationHealth's ChartConfiguration).
 *
 * Pure, with no Node or browser APIs.
 */

// How bad: "fix" where the chart says ACTION REQUIRED, "warn" otherwise.
export type InstallationHealthChartFindingLevel = "fix" | "warn";

export interface InstallationHealthChartFinding {
  // The chart's id, the same on every render: "inbound-email-webhook-secret-missing".
  id: string;
  level: InstallationHealthChartFindingLevel;
  // What is wrong and why, in the chart's words (English).
  words: string;
  // What to change, and that helm upgrade applies it; null where the chart gives none.
  fix: string | null;
  // The Helm value to change: "inboundEmail.webhookSecret".
  setting: string | null;
  /*
   * The id of the app's own finding that says the same, which the Health
   * page then says once, in the chart's words.
   */
  covers: string | null;
}

// The findings.json the chart writes is this version; a later one adds fields.
export const CHART_FINDINGS_VERSION: number = 1;

// The most findings read, and the longest text kept, so a file cannot swamp the page.
export const CHART_FINDINGS_LIMIT: number = 50;
export const CHART_FINDING_TEXT_LIMIT: number = 2000;

// An id as the chart writes them: lower case words joined by dashes.
const CHART_FINDING_ID: RegExp = /^[a-z0-9][a-z0-9-]{0,99}$/;

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return typeof value === "object" && value !== null && !Array.isArray(value);
};

const textOf: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text ? text.slice(0, CHART_FINDING_TEXT_LIMIT) : null;
};

/*
 * The findings in a findings.json the chart rendered:
 * {"version": 1, "findings": [{id, severity, words, fix, setting, covers}]}.
 *
 * null when it is not one - not an object, no findings list, or a version
 * from before this one - so the reader says the findings could not be read,
 * never that there are none. An entry without an id or words is left out,
 * and a severity other than "fix" reads as a warning: nothing the chart did
 * not mark as broken reads as broken here.
 */
export function parseChartFindings(
  value: unknown,
): Array<InstallationHealthChartFinding> | null {
  if (!isObject(value) || !Array.isArray(value["findings"])) {
    return null;
  }

  const version: unknown = value["version"];

  if (
    typeof version !== "number" ||
    !Number.isInteger(version) ||
    version < CHART_FINDINGS_VERSION
  ) {
    return null;
  }

  const findings: Array<InstallationHealthChartFinding> = [];
  const seen: Set<string> = new Set<string>();

  for (const entry of value["findings"] as Array<unknown>) {
    if (findings.length >= CHART_FINDINGS_LIMIT) {
      break;
    }

    if (!isObject(entry)) {
      continue;
    }

    const id: string | null = textOf(entry["id"]);
    const words: string | null = textOf(entry["words"]);

    if (!id || !CHART_FINDING_ID.test(id) || !words || seen.has(id)) {
      continue;
    }

    seen.add(id);

    const covers: string | null = textOf(entry["covers"]);

    findings.push({
      id: id,
      level: entry["severity"] === "fix" ? "fix" : "warn",
      words: words,
      fix: textOf(entry["fix"]),
      setting: textOf(entry["setting"]),
      covers: covers && CHART_FINDING_ID.test(covers) ? covers : null,
    });
  }

  return findings;
}

/*
 * Which of the chart's findings the Health page says, beside the app's own.
 * The chart knows its values, and the app what it runs with, which can
 * differ: a setting in extraEnv or a Secret of the operator's own reaches
 * the app around the chart's values. So a chart finding that covers one of
 * the app's own is left out where the app read that and found it fine
 * (appSays false), and stands in for the app's where the app found it too
 * (appSays true): `replaces` names those, so the page says it once, in the
 * chart's words, which name the Helm value to change. Where the app did not
 * read it (undefined), the chart's is said.
 */
export function judgeChartFindings(data: {
  chartFindings: Array<InstallationHealthChartFinding>;
  // What the app read itself, by its finding's id: true found, false fine.
  appSays: Readonly<Record<string, boolean | undefined>>;
}): {
  say: Array<InstallationHealthChartFinding>;
  replaces: Array<string>;
} {
  const say: Array<InstallationHealthChartFinding> = [];
  const replaces: Array<string> = [];

  for (const finding of data.chartFindings) {
    const appSays: boolean | undefined = finding.covers
      ? data.appSays[finding.covers]
      : undefined;

    if (appSays === false) {
      continue;
    }

    if (appSays === true && !replaces.includes(finding.covers as string)) {
      replaces.push(finding.covers as string);
    }

    say.push(finding);
  }

  return { say: say, replaces: replaces };
}
