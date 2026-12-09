import {
  CHART_FINDINGS_LIMIT,
  CHART_FINDING_TEXT_LIMIT,
  InstallationHealthChartFinding,
  judgeChartFindings,
  parseChartFindings,
} from "../../../Types/InstallationHealth/ChartFindings";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT THE HELM CHART FOUND WRONG WITH ITS VALUES, ON THE HEALTH PAGE (#12860).
 *
 * helm install and helm upgrade print the chart's warnings once, at the
 * end of their output (NOTES.txt), and Argo CD never shows them. The chart
 * renders the same warnings into a ConfigMap the app mounts
 * (HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_chart-findings.tpl), and the
 * Health page and POST /api/admin/health/doctor list each one: in the
 * chart's words, with its fix and the value to change.
 *
 * Here: the file as the app reads it, which of the chart's findings the
 * page says beside the app's own, and the findings it shows.
 * Tests/Ops/HelmChartFindings.test.js renders the file with helm.
 */

// findings.json as the chart renders it, for inboundEmail.domain without a webhook secret.
const RENDERED: string =
  '{"findings":[{"covers":"inbound-email-secret-missing","fix":"Set inboundEmail.webhookSecret to the long random value the Destination URL in SendGrid\'s Inbound Parse settings ends with, and run helm upgrade. If it ends with none, first change it to https://oneuptime.example.com/incoming-email/sendgrid/ and a new long random value (openssl rand -hex 32 makes one). Details: https://oneuptime.com/docs/self-hosted/sendgrid-inbound-email","id":"inbound-email-webhook-secret-missing","setting":"inboundEmail.webhookSecret","severity":"fix","words":"inboundEmail.domain is set, but inboundEmail.webhookSecret is empty or a placeholder, so incoming email is refused: OneUptime answers every email SendGrid delivers with 503, and none reaches an Incoming Email monitor or a workflow. SendGrid retries a refused email for up to three days."},{"fix":"Set image.tag to a version (the published chart sets the one it was released with) and image.pullPolicy: IfNotPresent, and run helm upgrade.","id":"image-tag-floating","setting":"image.tag","severity":"warn","words":"image.tag is release, which moves to every new OneUptime release: a pod that restarts - a node drain, an eviction - can come back on a newer version than the others before helm upgrade has run that version\'s migrations, and helm rollback cannot take the code back."}],"version":1}';

const INBOUND_EMAIL: InstallationHealthChartFinding = {
  id: "inbound-email-webhook-secret-missing",
  level: "fix",
  words:
    "inboundEmail.domain is set, but inboundEmail.webhookSecret is empty or a placeholder, so incoming email is refused.",
  fix: "Set inboundEmail.webhookSecret and run helm upgrade.",
  setting: "inboundEmail.webhookSecret",
  covers: "inbound-email-secret-missing",
};

const IMAGE_TAG: InstallationHealthChartFinding = {
  id: "image-tag-floating",
  level: "warn",
  words: "image.tag is release, which moves to every new OneUptime release.",
  fix: "Set image.tag to a version and run helm upgrade.",
  setting: "image.tag",
  covers: null,
};

function facts(
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [{ name: "WorkerCritical", waiting: 0, workers: 2, overdue: 0 }],
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

function ids(findings: Array<InstallationHealthFinding>): Array<string> {
  return findings.map((finding: InstallationHealthFinding): string => {
    return finding.id;
  });
}

describe("the chart's findings, as the app reads them", () => {
  test("are read from the file the chart renders, each with its fix and the value to change", () => {
    expect(parseChartFindings(JSON.parse(RENDERED))).toEqual([
      {
        id: "inbound-email-webhook-secret-missing",
        level: "fix",
        words: expect.stringContaining(
          "inboundEmail.domain is set, but inboundEmail.webhookSecret is empty or a placeholder, so incoming email is refused",
        ),
        fix: expect.stringContaining(
          "https://oneuptime.example.com/incoming-email/sendgrid/",
        ),
        setting: "inboundEmail.webhookSecret",
        covers: "inbound-email-secret-missing",
      },
      {
        id: "image-tag-floating",
        level: "warn",
        words: expect.stringContaining("image.tag is release"),
        fix: expect.stringContaining("Set image.tag to a version"),
        setting: "image.tag",
        covers: null,
      },
    ]);
  });

  test("an empty list is nothing to say, which is not the same as not read", () => {
    expect(parseChartFindings({ version: 1, findings: [] })).toEqual([]);
  });

  test("a file that is not the chart's is not read, never taken for nothing to say", () => {
    for (const value of [
      null,
      "findings",
      [],
      {},
      { version: 1 },
      { version: 1, findings: {} },
      { findings: [] },
      { version: 0, findings: [] },
      { version: "1", findings: [] },
      { version: 1.5, findings: [] },
    ]) {
      expect(parseChartFindings(value)).toBe(null);
    }
  });

  test("a later version is read for the fields this one knows", () => {
    expect(
      parseChartFindings({
        version: 2,
        findings: [
          {
            id: "a-later-finding",
            severity: "fix",
            words: "Something new is wrong.",
            fix: "Change it.",
            setting: "something.new",
            more: "a field this version does not know",
          },
        ],
      }),
    ).toEqual([
      {
        id: "a-later-finding",
        level: "fix",
        words: "Something new is wrong.",
        fix: "Change it.",
        setting: "something.new",
        covers: null,
      },
    ]);
  });

  test("leaves out an entry without an id or words, a malformed id, and an id said twice", () => {
    expect(
      parseChartFindings({
        version: 1,
        findings: [
          "not an entry",
          null,
          { severity: "fix", words: "No id." },
          { id: "no-words", severity: "fix" },
          { id: "blank-words", severity: "fix", words: "   " },
          { id: "Upper-Case", words: "An id the chart does not write." },
          { id: "with space", words: "An id the chart does not write." },
          { id: "-leading-dash", words: "An id the chart does not write." },
          { id: "a".repeat(101), words: "An id longer than the chart writes." },
          { id: "kept", words: "The first." },
          { id: "kept", words: "The same id again." },
        ],
      }),
    ).toEqual([
      {
        id: "kept",
        level: "warn",
        words: "The first.",
        fix: null,
        setting: null,
        covers: null,
      },
    ]);
  });

  test("only what the chart marks fix is something to fix; a covers that is no id is dropped", () => {
    const findings: Array<InstallationHealthChartFinding> | null =
      parseChartFindings({
        version: 1,
        findings: [
          { id: "said-fix", severity: "fix", words: "Broken." },
          { id: "said-warn", severity: "warn", words: "Worth a look." },
          { id: "said-other", severity: "FIX", words: "Not the chart's." },
          { id: "said-none", words: "No severity." },
          {
            id: "covers-bad",
            words: "Covers what is no id.",
            covers: "Not An Id",
            fix: "  ",
          },
        ],
      });

    expect(
      findings!.map((finding: InstallationHealthChartFinding): string => {
        return `${finding.id}:${finding.level}`;
      }),
    ).toEqual([
      "said-fix:fix",
      "said-warn:warn",
      "said-other:warn",
      "said-none:warn",
      "covers-bad:warn",
    ]);
    expect(findings![4]!.covers).toBe(null);
    expect(findings![4]!.fix).toBe(null);
  });

  test("keeps a file from swamping the page: a limit on findings and on each text", () => {
    const findings: Array<InstallationHealthChartFinding> | null =
      parseChartFindings({
        version: 1,
        findings: Array.from(
          { length: CHART_FINDINGS_LIMIT + 10 },
          (_value: unknown, index: number): Record<string, string> => {
            return {
              id: `finding-${index}`,
              words: ` ${"w".repeat(CHART_FINDING_TEXT_LIMIT + 50)} `,
            };
          },
        ),
      });

    expect(findings).toHaveLength(CHART_FINDINGS_LIMIT);
    expect(findings![0]!.words).toBe("w".repeat(CHART_FINDING_TEXT_LIMIT));
  });
});

describe("which of them the Health page says, beside the app's own", () => {
  test("one the app found too stands in for the app's, so it is said once", () => {
    expect(
      judgeChartFindings({
        chartFindings: [INBOUND_EMAIL, IMAGE_TAG],
        appSays: { "inbound-email-secret-missing": true },
      }),
    ).toEqual({
      say: [INBOUND_EMAIL, IMAGE_TAG],
      replaces: ["inbound-email-secret-missing"],
    });
  });

  test("one the app read and found fine is left out: the app knows what it runs with", () => {
    expect(
      judgeChartFindings({
        chartFindings: [INBOUND_EMAIL, IMAGE_TAG],
        appSays: { "inbound-email-secret-missing": false },
      }),
    ).toEqual({ say: [IMAGE_TAG], replaces: [] });
  });

  test("one the app did not read is said, and replaces nothing", () => {
    expect(
      judgeChartFindings({
        chartFindings: [INBOUND_EMAIL, IMAGE_TAG],
        appSays: {},
      }),
    ).toEqual({ say: [INBOUND_EMAIL, IMAGE_TAG], replaces: [] });
  });
});

describe("the findings the Health page and the doctor show", () => {
  test("each in the chart's words, with its fix and the value to change: ACTION REQUIRED is something to fix, and first", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          runtimeConfig: {
            chartFindings: parseChartFindings(JSON.parse(RENDERED)),
          },
        }),
      );

    expect(ids(findings)).toEqual([
      "chart-configuration-inbound-email-webhook-secret-missing",
      "chart-configuration-image-tag-floating",
    ]);
    expect(findings[0]).toMatchObject({
      level: InstallationHealthLevel.Fix,
      title: "Helm chart",
      values: { setting: "inboundEmail.webhookSecret" },
    });
    // For the terminals (npm run doctor's answer, diagnose.sh), whole.
    expect(findings[0]!.sentence).toContain(
      "inboundEmail.domain is set, but inboundEmail.webhookSecret is empty or a placeholder, so incoming email is refused",
    );
    expect(findings[0]!.fixSentence).toContain(
      "Set inboundEmail.webhookSecret to the long random value",
    );
    expect(findings[1]).toMatchObject({
      level: InstallationHealthLevel.Warn,
      title: "Helm chart",
      values: { setting: "image.tag" },
    });
  });

  test("incoming email refused is said once, in the chart's words, with the guide the app's finding links", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          runtimeConfig: {
            isInboundEmailSecretMissing: true,
            chartFindings: [INBOUND_EMAIL],
          },
        }),
      );

    expect(ids(findings)).toEqual([
      "chart-configuration-inbound-email-webhook-secret-missing",
    ]);
    expect(findings[0]).toMatchObject({
      level: InstallationHealthLevel.Fix,
      sentence: INBOUND_EMAIL.words,
      fixSentence: INBOUND_EMAIL.fix,
      guidePath: INSTALLATION_HEALTH_GUIDES.inboundEmailSecret,
    });
  });

  test("the chart's word on incoming email gives way to the app's, which reads a secret set around the chart's values", () => {
    expect(
      InstallationHealthUtil.evaluate(
        facts({
          runtimeConfig: {
            isInboundEmailSecretMissing: false,
            chartFindings: [INBOUND_EMAIL],
          },
        }),
      ),
    ).toEqual([]);
  });

  test("without the chart's word, the app's own finding is as before", () => {
    expect(
      ids(
        InstallationHealthUtil.evaluate(
          facts({
            runtimeConfig: {
              isInboundEmailSecretMissing: true,
              chartFindings: [IMAGE_TAG],
            },
          }),
        ),
      ),
    ).toEqual([
      InstallationHealthFindingId.InboundEmailSecretMissing,
      "chart-configuration-image-tag-floating",
    ]);
  });

  test("findings the chart wrote and that could not be read are said, worth a look, never taken for none", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({ runtimeConfig: { chartFindings: null } }),
      );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.ChartConfiguration,
      level: InstallationHealthLevel.Warn,
      title: "Helm chart",
      words:
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ChartConfiguration
        ].words,
    });
    expect(findings[0]!.fixSentence).toContain("helm upgrade");
  });

  test("nothing where no chart wrote them, or it found nothing", () => {
    for (const chartFindings of [undefined, []]) {
      expect(
        InstallationHealthUtil.evaluate(
          facts({ runtimeConfig: { chartFindings } }),
        ),
      ).toEqual([]);
    }
  });
});
