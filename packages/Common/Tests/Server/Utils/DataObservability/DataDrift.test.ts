import { afterEach, describe, expect, test } from "@jest/globals";
import AIInsightSeverity from "../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import { DATA_CHECK_METRIC_NAME } from "../../../../Types/DataObservability/DataCheckMetric";
import { DataObservabilityMetricName } from "../../../../Types/DataObservability/DataObservabilityMetric";
import ObjectID from "../../../../Types/ObjectID";
import MetricService from "../../../../Server/Services/MetricService";
import DataDriftDetector, {
  DATA_DRIFT_MAX_INSIGHTS,
  DATA_DRIFT_SCAN_HOUR_IN_UTC,
  DataDriftFinding,
  DataDriftRow,
} from "../../../../Server/Utils/AI/SRE/Insights/Detectors/DataDriftDetector";
import { METRIC_DRIFT_SCAN_HOUR_IN_UTC } from "../../../../Server/Utils/AI/SRE/Insights/Detectors/MetricDriftDetector";
import { InsightCandidate } from "../../../../Server/Utils/AI/SRE/Insights/Types";

/*
 * A table's rows, or a data check's value, moving too slowly for an alert: a
 * look-here in AI Insights, never a page.
 */

function row(overrides: Partial<DataDriftRow> = {}): DataDriftRow {
  return {
    name: DataObservabilityMetricName.RowCount,
    subject: "table-1",
    subjectName: "public.orders",
    recentMean: 700,
    priorMean: 1000,
    recentSamples: 2000,
    priorSamples: 2000,
    ...overrides,
  };
}

describe("what counts as drift", () => {
  test("a table that lost 30% in a week", () => {
    const [finding]: Array<DataDriftFinding> = DataDriftDetector.evaluateDrift([
      row(),
    ]);

    expect(finding?.relativeChange).toBeCloseTo(-0.3);
  });

  test("a small move is ordinary", () => {
    expect(DataDriftDetector.evaluateDrift([row({ recentMean: 900 })])).toEqual(
      [],
    );
  });

  test("a table too new to compare says nothing", () => {
    expect(
      DataDriftDetector.evaluateDrift([row({ priorSamples: 10 })]),
    ).toEqual([]);
    expect(
      DataDriftDetector.evaluateDrift([row({ recentSamples: 10 })]),
    ).toEqual([]);
  });

  test("nothing to compare with is not growth", () => {
    expect(DataDriftDetector.evaluateDrift([row({ priorMean: 0 })])).toEqual(
      [],
    );
  });

  test("the biggest movers, and only a few", () => {
    const findings: Array<DataDriftFinding> = DataDriftDetector.evaluateDrift(
      Array.from({ length: DATA_DRIFT_MAX_INSIGHTS + 3 }).map(
        (_: unknown, index: number) => {
          return row({
            subject: `table-${index}`,
            recentMean: 1000 + 300 + index * 100,
          });
        },
      ),
    );

    expect(findings).toHaveLength(DATA_DRIFT_MAX_INSIGHTS);
    expect(findings[0]?.subject).toBe(`table-${DATA_DRIFT_MAX_INSIGHTS + 2}`);
  });
});

describe("what it says", () => {
  test("a table's rows, as a look-here", () => {
    const candidate: InsightCandidate = DataDriftDetector.toCandidate({
      ...row(),
      relativeChange: -0.3,
    });

    expect(candidate.insightType).toBe(AIInsightType.DataDrift);
    expect(candidate.title).toBe("Rows in public.orders moved -30% in a week");
    expect(candidate.severity).toBe(AIInsightSeverity.Low);
    expect(candidate.fingerprint).toBe(
      `data-drift:${DataObservabilityMetricName.RowCount}:table-1`,
    );
    expect(candidate.evidence.dataDrift?.subject).toBe("public.orders");
  });

  test("a check by its name", () => {
    expect(
      DataDriftDetector.toCandidate({
        ...row({
          name: DATA_CHECK_METRIC_NAME,
          subject: "check-1",
          subjectName: "Emails look right",
        }),
        relativeChange: 0.5,
      }).title,
    ).toBe('Data check "Emails look right" moved +50% in a week');
  });
});

/*
 * Its one read is a day's worth: the scanner's first tick of its hour, by
 * when that tick's sweep began, and an hour apart from MetricDrift's look.
 */
describe("when it looks", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  const projectId: ObjectID = ObjectID.generate();

  function spyOnStatements(
    rows: Array<Record<string, unknown>> = [],
  ): jest.SpyInstance {
    return jest.spyOn(MetricService, "executeQuery").mockImplementation(() => {
      return Promise.resolve({
        json: () => {
          return Promise.resolve({ data: rows });
        },
      }) as unknown as ReturnType<typeof MetricService.executeQuery>;
    });
  }

  test("over a whole day of the scanner's ticks, it reads on one tick only, at its hour", async () => {
    const statements: jest.SpyInstance = spyOnStatements();
    const detector: DataDriftDetector = new DataDriftDetector();
    const ticksThatRead: Array<string> = [];

    for (
      let minuteOfDay: number = 5;
      minuteOfDay < 24 * 60;
      minuteOfDay += 15
    ) {
      const tick: Date = new Date(
        Date.UTC(
          2026,
          11,
          3,
          Math.floor(minuteOfDay / 60),
          minuteOfDay % 60,
          59,
        ),
      );
      const statementsBefore: number = statements.mock.calls.length;

      await detector.detect({ projectId, now: tick, tickStartedAt: tick });

      if (statements.mock.calls.length > statementsBefore) {
        ticksThatRead.push(tick.toISOString());
      }
    }

    expect(DATA_DRIFT_SCAN_HOUR_IN_UTC).toBe(6);
    expect(ticksThatRead).toEqual(["2026-12-03T06:05:59.000Z"]);
    expect(statements).toHaveBeenCalledTimes(1);
  });

  test("its hour is not MetricDrift's, so the two daily reads lengthen different sweeps", () => {
    expect(DATA_DRIFT_SCAN_HOUR_IN_UTC).not.toBe(METRIC_DRIFT_SCAN_HOUR_IN_UTC);
  });

  test("a project a long sweep reaches after the window closed still gets its look, and its findings", async () => {
    const statements: jest.SpyInstance = spyOnStatements([
      {
        name: DataObservabilityMetricName.RowCount,
        subject: "table-1",
        subjectName: "public.orders",
        recentMean: 700,
        priorMean: 1000,
        recentSamples: 2000,
        priorSamples: 2000,
      },
    ]);
    const detector: DataDriftDetector = new DataDriftDetector();

    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId,
      now: new Date("2026-12-03T06:31:00.000Z"),
      tickStartedAt: new Date("2026-12-03T06:05:59.000Z"),
    });

    expect(statements).toHaveBeenCalledTimes(1);
    expect(
      candidates.map((candidate: InsightCandidate) => {
        return candidate.fingerprint;
      }),
    ).toEqual([`data-drift:${DataObservabilityMetricName.RowCount}:table-1`]);
  });

  test("a project's own clock inside the window does not look when its sweep began on the tick before", async () => {
    const statements: jest.SpyInstance = spyOnStatements();
    const detector: DataDriftDetector = new DataDriftDetector();

    await expect(
      detector.detect({
        projectId,
        now: new Date("2026-12-03T06:03:00.000Z"),
        tickStartedAt: new Date("2026-12-03T05:50:59.000Z"),
      }),
    ).resolves.toEqual([]);

    expect(statements).not.toHaveBeenCalled();
  });
});
