import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";

// Nothing here runs a sandbox; the native isolated-vm addon need not load.
jest.mock("Common/Server/Utils/VM/VMRunner", () => {
  return { __esModule: true, default: {} };
});

// The worker's queue is never used here.
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn(), getQueue: jest.fn() },
    QueueName: { Telemetry: "Telemetry" },
  };
});

import {
  JUST_STARTED_CRITERIA_ID,
  RESTARTED_CRITERIA_ID,
  TOO_MANY_TASKS_CRITERIA_ID,
  buildGroupedMetricFleet,
} from "./GroupedMetricMonitorFleet";
import {
  CreatedAlertRecord,
  EvaluationRun,
  runFleetEvaluation,
} from "./GroupedMetricMonitorHarness";
import MetricSeriesFingerprint from "Common/Utils/Metrics/MetricSeriesFingerprint";
import { MAX_SERIES_RECORDS_PER_EVALUATION } from "Common/Server/Utils/Monitor/MonitorSeriesRollup";

/*
 * THE ALERT THAT STANDS FOR A STORM'S OTHER SERIES, IN WORDS (#12730).
 *
 * Since #12327 a criteria opens alerts for the first 50 series of a check,
 * and one more alert stands for the rest. That alert was rendered as if for
 * the whole monitor - the series it opens as has no labels - so the #10108
 * fleet's templates, which name each container and its host, went out with
 * their placeholders as written:
 *
 *   "{{resource.host.name}} {{resource.container.name}} holds too many tasks - 100 more series"
 *
 * The fleet's monitor, evaluated on the real path (GroupedMetricMonitorHarness)
 * with more than 50 series breaching each criteria: the alerts of one series
 * each name it, as before, and the alert for the rest says what they all
 * met - the criteria's name - how many they are, and what the template says
 * of the first of them. No alert carries a placeholder as written.
 */

const WINDOW_END_MS: number = Date.UTC(2026, 10, 17, 10, 5, 0);

let run: EvaluationRun;

beforeAll(async () => {
  run = await runFleetEvaluation({
    fleet: buildGroupedMetricFleet({
      seriesCount: 1_000,
      windowEndMs: WINDOW_END_MS,
      // About 150 series of each profile: past the 50 a criteria opens alerts for.
      specialPerThousand: 150,
      seed: 12730,
    }),
  });
}, 600_000);

afterAll(() => {
  jest.restoreAllMocks();
});

function isRollup(alert: CreatedAlertRecord): boolean {
  return MetricSeriesFingerprint.isRollupFingerprint(alert.seriesFingerprint);
}

function alertsOf(criteriaId: string): Array<CreatedAlertRecord> {
  return run.outcome.createdAlerts.filter(
    (alert: CreatedAlertRecord): boolean => {
      return alert.createdCriteriaId === criteriaId;
    },
  );
}

function rollupOf(criteriaId: string): CreatedAlertRecord {
  const rollups: Array<CreatedAlertRecord> =
    alertsOf(criteriaId).filter(isRollup);

  expect(rollups).toHaveLength(1);

  return rollups[0]!;
}

// How many series a title of the alert for the rest says it stands for.
function countIn(title: string | null): number {
  const pattern: RegExp = / - (\d+) more series$/;
  const match: RegExpExecArray | null = pattern.exec(title || "");

  expect(match).not.toBeNull();

  return Number(match![1]);
}

describe("the alert that stands for a storm's other series, on the #10108 fleet", () => {
  test("the check runs, and each criteria opens its first 50 alerts and one more", () => {
    expect(run.error).toBeNull();

    for (const criteriaId of [
      TOO_MANY_TASKS_CRITERIA_ID,
      RESTARTED_CRITERIA_ID,
      JUST_STARTED_CRITERIA_ID,
    ]) {
      expect(alertsOf(criteriaId).filter(isRollup)).toHaveLength(1);
      expect(
        alertsOf(criteriaId).filter((alert: CreatedAlertRecord): boolean => {
          return !isRollup(alert);
        }),
      ).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION);
    }
  });

  test("the alerts of one series each name it, as the template says", () => {
    for (const alert of alertsOf(TOO_MANY_TASKS_CRITERIA_ID)) {
      if (isRollup(alert)) {
        continue;
      }

      expect(alert.title).toMatch(
        /^docker-host-\d{4}\.prod\.fleet\.internal \S+ holds too many tasks$/,
      );
    }
  });

  test("the alert for the rest says what they all met - its criteria's name - and how many they are", () => {
    expect(rollupOf(TOO_MANY_TASKS_CRITERIA_ID).title).toMatch(
      /^Container holds too many tasks - \d+ more series$/,
    );
    expect(rollupOf(RESTARTED_CRITERIA_ID).title).toMatch(
      /^Container restarted - \d+ more series$/,
    );
    expect(rollupOf(JUST_STARTED_CRITERIA_ID).title).toMatch(
      /^Container just started - \d+ more series$/,
    );
  });

  test("its description names them, then says what the template says of the first of them", () => {
    const rollup: CreatedAlertRecord = rollupOf(TOO_MANY_TASKS_CRITERIA_ID);
    const count: number = countIn(rollup.title);
    const description: string = rollup.description || "";

    expect(description.startsWith(`**${count} more series**`)).toBe(true);
    expect(description).toMatch(
      /The first of them, .+:\n\n\S+ on docker-host-\d{4}\.prod\.fleet\.internal held more than 2,000 tasks for the whole window\.$/,
    );
  });

  test("no alert carries a placeholder as written: not its title, its description, nor its remediation notes", () => {
    expect(run.outcome.createdAlerts.length).toBeGreaterThan(150);

    for (const alert of run.outcome.createdAlerts) {
      expect(alert.title || "").not.toContain("{{");
      expect(alert.description || "").not.toContain("{{");
      expect(alert.remediationNotes || "").not.toContain("{{");
    }
  });
});
