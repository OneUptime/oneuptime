import { afterEach, describe, expect, test } from "@jest/globals";
import MetricDriftDetector, {
  METRIC_DRIFT_MAX_INSIGHTS,
  METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW,
  METRIC_DRIFT_ROWS_PER_WINDOW,
  METRIC_DRIFT_SCAN_HOUR_IN_UTC,
  MetricDriftFinding,
} from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/MetricDriftDetector";
import { InsightCandidate } from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import MetricBaselineService, {
  MetricDriftWindowRow,
} from "../../../../../Server/Services/MetricBaselineService";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import ObjectID from "../../../../../Types/ObjectID";

/*
 * Invariant under test: the MetricDrift detector's join-in-JS decision
 * pairs (metric name, entity) cells across the recent/prior week windows
 * and fires exactly when BOTH windows have >= 100 samples AND the relative
 * mean change is >= 50% (zero prior means excluded — undefined change),
 * returning at most the top 5 movers, always at severity Low, and never
 * anything but a "look here" signal. No LLM is ever involved.
 */

const projectId: ObjectID = ObjectID.generate();
/*
 * The scanner's first tick of the detector's hour, as Workers stagger its
 * cron (minute 5, second 59): the one tick of the day it reads on.
 */
const now: Date = new Date("2026-07-14T05:05:59.000Z");

function row(input: {
  name: string;
  entityId?: string;
  mean: number;
  sampleCount?: number;
  window: "recent" | "prior";
}): MetricDriftWindowRow {
  return {
    name: input.name,
    primaryEntityId: input.entityId ?? "svc-1",
    mean: input.mean,
    sampleCount: input.sampleCount ?? 1000,
    window: input.window,
  };
}

describe("MetricDriftDetector.evaluateDrift (pure decision matrix)", () => {
  test("exactly +50% relative change qualifies; just under does not", () => {
    const qualifying: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift([
        row({ name: "cpu", mean: 15, window: "recent" }),
        row({ name: "cpu", mean: 10, window: "prior" }),
      ]);
    expect(qualifying).toHaveLength(1);
    expect(qualifying[0]!.relativeChange).toBe(0.5);

    const notQualifying: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift([
        row({ name: "cpu", mean: 14.99, window: "recent" }),
        row({ name: "cpu", mean: 10, window: "prior" }),
      ]);
    expect(notQualifying).toEqual([]);
  });

  test("negative drift qualifies symmetrically (-50%)", () => {
    const findings: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift([
        row({ name: "throughput", mean: 5, window: "recent" }),
        row({ name: "throughput", mean: 10, window: "prior" }),
      ]);
    expect(findings).toHaveLength(1);
    expect(findings[0]!.relativeChange).toBe(-0.5);
  });

  test("negative prior means compare on absolute value", () => {
    // prior -10 → recent -20 is a -100% change relative to |prior|.
    const findings: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift([
        row({ name: "delta", mean: -20, window: "recent" }),
        row({ name: "delta", mean: -10, window: "prior" }),
      ]);
    expect(findings).toHaveLength(1);
    expect(findings[0]!.relativeChange).toBe(-1);
  });

  test("sample-count gate applies to BOTH windows at exactly the threshold", () => {
    const recentThin: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift([
        row({
          name: "cpu",
          mean: 20,
          sampleCount: METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW - 1,
          window: "recent",
        }),
        row({ name: "cpu", mean: 10, window: "prior" }),
      ]);
    expect(recentThin).toEqual([]);

    const priorThin: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift([
        row({ name: "cpu", mean: 20, window: "recent" }),
        row({
          name: "cpu",
          mean: 10,
          sampleCount: METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW - 1,
          window: "prior",
        }),
      ]);
    expect(priorThin).toEqual([]);

    const bothAtThreshold: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift([
        row({
          name: "cpu",
          mean: 20,
          sampleCount: METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW,
          window: "recent",
        }),
        row({
          name: "cpu",
          mean: 10,
          sampleCount: METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW,
          window: "prior",
        }),
      ]);
    expect(bothAtThreshold).toHaveLength(1);
  });

  test("zero prior mean is skipped — relative change is undefined there", () => {
    const findings: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift([
        row({ name: "new-metric", mean: 100, window: "recent" }),
        row({ name: "new-metric", mean: 0, window: "prior" }),
      ]);
    expect(findings).toEqual([]);
  });

  test("cells present in only one window are skipped", () => {
    const findings: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift([
        row({ name: "only-recent", mean: 100, window: "recent" }),
        row({ name: "only-prior", mean: 100, window: "prior" }),
      ]);
    expect(findings).toEqual([]);
  });

  test("same metric name on different entities joins per-entity, not across", () => {
    const findings: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift([
        row({ name: "cpu", entityId: "svc-a", mean: 20, window: "recent" }),
        row({ name: "cpu", entityId: "svc-b", mean: 10, window: "prior" }),
      ]);
    expect(findings).toEqual([]);
  });

  test("caps at the top movers ranked by |relative change|", () => {
    const rows: Array<MetricDriftWindowRow> = [];
    for (let i: number = 0; i < METRIC_DRIFT_MAX_INSIGHTS + 3; i++) {
      // Metric i drifts by (100 + i*10)% — bigger i, bigger drift.
      rows.push(
        row({
          name: `metric-${i}`,
          mean: 10 * (2 + i * 0.1),
          window: "recent",
        }),
      );
      rows.push(row({ name: `metric-${i}`, mean: 10, window: "prior" }));
    }

    const findings: Array<MetricDriftFinding> =
      MetricDriftDetector.evaluateDrift(rows);

    expect(findings).toHaveLength(METRIC_DRIFT_MAX_INSIGHTS);
    // Largest mover first.
    expect(findings[0]!.metricName).toBe(
      `metric-${METRIC_DRIFT_MAX_INSIGHTS + 2}`,
    );
    const changes: Array<number> = findings.map((f: MetricDriftFinding) => {
      return Math.abs(f.relativeChange);
    });
    const sorted: Array<number> = [...changes].sort((a: number, b: number) => {
      return b - a;
    });
    expect(changes).toEqual(sorted);
  });
});

describe("MetricDriftDetector.formatChangePercent (pure)", () => {
  test("signs and rounds the percent label", () => {
    expect(MetricDriftDetector.formatChangePercent(0.62)).toBe("+62%");
    expect(MetricDriftDetector.formatChangePercent(-0.714)).toBe("-71%");
    expect(MetricDriftDetector.formatChangePercent(0)).toBe("+0%");
  });
});

describe("MetricDriftDetector.buildFingerprint (pure)", () => {
  test("wire-contract fingerprint format", () => {
    expect(MetricDriftDetector.buildFingerprint("cpu.usage", "svc-1")).toBe(
      "metric-drift:cpu.usage:svc-1",
    );
  });
});

describe("MetricDriftDetector.detect (IO wiring)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("fetches both windows once and maps findings to Low-severity candidates", async () => {
    const driftSpy: jest.SpyInstance = jest
      .spyOn(MetricBaselineService, "getWeekOverWeekDrift")
      .mockResolvedValue([
        row({ name: "http.server.duration", mean: 16.2, window: "recent" }),
        row({ name: "http.server.duration", mean: 10, window: "prior" }),
      ]);

    const detector: MetricDriftDetector = new MetricDriftDetector();
    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId,
      now,
    });

    expect(driftSpy).toHaveBeenCalledWith({
      projectId: projectId,
      limitPerWindow: METRIC_DRIFT_ROWS_PER_WINDOW,
    });

    expect(candidates).toHaveLength(1);
    const candidate: InsightCandidate = candidates[0]!;
    expect(candidate.insightType).toBe(AIInsightType.MetricDrift);
    expect(candidate.fingerprint).toBe(
      "metric-drift:http.server.duration:svc-1",
    );
    expect(candidate.title).toBe(
      "Metric drift: http.server.duration +62% week-over-week",
    );
    expect(candidate.severity).toBe(AIInsightSeverity.Low);
    expect(candidate.metricName).toBe("http.server.duration");
    expect(candidate.evidence.metricDrift).toEqual(
      expect.objectContaining({
        metricName: "http.server.duration",
        primaryEntityId: "svc-1",
        recentWeekMean: 16.2,
        priorWeekMean: 10,
        recentSampleCount: 1000,
        priorSampleCount: 1000,
      }),
    );
    expect(candidate.evidence.metricDrift!.relativeChangePercent).toBeCloseTo(
      62,
      6,
    );
    expect(candidate.detailMarkdown).toContain("Relative change: +62%");
  });

  test("no qualifying drift → no candidates", async () => {
    jest
      .spyOn(MetricBaselineService, "getWeekOverWeekDrift")
      .mockResolvedValue([
        row({ name: "stable", mean: 10.1, window: "recent" }),
        row({ name: "stable", mean: 10, window: "prior" }),
      ]);

    const detector: MetricDriftDetector = new MetricDriftDetector();
    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId,
      now,
    });

    expect(candidates).toEqual([]);
  });

  test("detect propagates baseline-store errors — the scanner isolates detectors", async () => {
    jest
      .spyOn(MetricBaselineService, "getWeekOverWeekDrift")
      .mockRejectedValue(new Error("clickhouse down"));

    const detector: MetricDriftDetector = new MetricDriftDetector();
    await expect(detector.detect({ projectId, now })).rejects.toThrow(
      "clickhouse down",
    );
  });
});

/*
 * #12253: the weeks the detector compares move by the day, so it reads them
 * once a day - on the scanner's first tick of its hour, judged by when the
 * tick's sweep began - and on that tick it finds exactly what it always did.
 */
describe("MetricDriftDetector.detect — one look a day", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  // The scanner's ticks of one UTC day, as Workers stagger its cron.
  function ticksOfDay(data: {
    minuteOffset: number;
    secondOffset: number;
  }): Array<Date> {
    const ticks: Array<Date> = [];

    for (let minuteOfDay: number = 0; minuteOfDay < 24 * 60; minuteOfDay++) {
      if (minuteOfDay % 15 !== data.minuteOffset) {
        continue;
      }

      ticks.push(
        new Date(
          Date.UTC(
            2026,
            6,
            14,
            Math.floor(minuteOfDay / 60),
            minuteOfDay % 60,
            data.secondOffset,
          ),
        ),
      );
    }

    return ticks;
  }

  // Every statement answers with no rows: the test counts statements.
  function spyOnStatements(): jest.SpyInstance {
    return jest
      .spyOn(MetricBaselineService, "executeQuery")
      .mockImplementation(() => {
        return Promise.resolve({
          json: () => {
            return Promise.resolve({ data: [] });
          },
        }) as unknown as ReturnType<typeof MetricBaselineService.executeQuery>;
      });
  }

  test("over a whole day of the scanner's ticks, ClickHouse is read on one tick only, at its hour", async () => {
    const statements: jest.SpyInstance = spyOnStatements();
    const detector: MetricDriftDetector = new MetricDriftDetector();
    const ticksThatRead: Array<string> = [];

    const ticks: Array<Date> = ticksOfDay({
      minuteOffset: 5,
      secondOffset: 59,
    });
    expect(ticks).toHaveLength(96);

    for (const tick of ticks) {
      const statementsBefore: number = statements.mock.calls.length;

      await detector.detect({ projectId, now: tick, tickStartedAt: tick });

      if (statements.mock.calls.length > statementsBefore) {
        ticksThatRead.push(tick.toISOString());
      }
    }

    expect(METRIC_DRIFT_SCAN_HOUR_IN_UTC).toBe(5);
    expect(ticksThatRead).toEqual(["2026-07-14T05:05:59.000Z"]);
    // Both weeks, on that one tick: two statements a day instead of 192.
    expect(statements).toHaveBeenCalledTimes(2);
  });

  test("off its tick, detect returns no candidates and never asks the baseline store", async () => {
    const drift: jest.SpyInstance = jest
      .spyOn(MetricBaselineService, "getWeekOverWeekDrift")
      .mockResolvedValue([
        row({ name: "http.server.duration", mean: 16.2, window: "recent" }),
        row({ name: "http.server.duration", mean: 10, window: "prior" }),
      ]);
    const detector: MetricDriftDetector = new MetricDriftDetector();

    for (const offTick of [
      "2026-07-14T05:20:59.000Z", // the hour's second tick
      "2026-07-14T04:50:59.000Z", // the tick before the hour
      "2026-07-14T06:05:59.000Z", // the next hour's first tick
      "2026-07-14T12:00:00.000Z",
    ]) {
      const tick: Date = new Date(offTick);

      await expect(
        detector.detect({ projectId, now: tick, tickStartedAt: tick }),
      ).resolves.toEqual([]);
    }

    expect(drift).not.toHaveBeenCalled();
  });

  test("a project a long sweep reaches after the window closed still gets its look, by the sweep's start", async () => {
    const drift: jest.SpyInstance = jest
      .spyOn(MetricBaselineService, "getWeekOverWeekDrift")
      .mockResolvedValue([
        row({ name: "http.server.duration", mean: 16.2, window: "recent" }),
        row({ name: "http.server.duration", mean: 10, window: "prior" }),
      ]);
    const detector: MetricDriftDetector = new MetricDriftDetector();

    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId,
      // Reached 25 minutes into the sweep that began at the hour's first tick.
      now: new Date("2026-07-14T05:31:00.000Z"),
      tickStartedAt: new Date("2026-07-14T05:05:59.000Z"),
    });

    expect(drift).toHaveBeenCalledTimes(1);
    expect(candidates).toHaveLength(1);
  });

  test("a project's own clock inside the window does not look when its sweep began on the tick before", async () => {
    const drift: jest.SpyInstance = jest.spyOn(
      MetricBaselineService,
      "getWeekOverWeekDrift",
    );
    const detector: MetricDriftDetector = new MetricDriftDetector();

    await expect(
      detector.detect({
        projectId,
        now: new Date("2026-07-14T05:03:00.000Z"),
        tickStartedAt: new Date("2026-07-14T04:50:59.000Z"),
      }),
    ).resolves.toEqual([]);

    expect(drift).not.toHaveBeenCalled();
  });

  test("called without the sweep's start (a direct call), its own clock decides", async () => {
    const drift: jest.SpyInstance = jest
      .spyOn(MetricBaselineService, "getWeekOverWeekDrift")
      .mockResolvedValue([]);
    const detector: MetricDriftDetector = new MetricDriftDetector();

    await detector.detect({
      projectId,
      now: new Date("2026-07-14T05:20:59.000Z"),
    });
    expect(drift).not.toHaveBeenCalled();

    await detector.detect({ projectId, now });
    expect(drift).toHaveBeenCalledTimes(1);
  });

  test("on its tick, the findings and fingerprints are exactly those the two weeks give", async () => {
    jest
      .spyOn(MetricBaselineService, "getWeekOverWeekDrift")
      .mockResolvedValue([
        row({ name: "http.server.duration", mean: 16.2, window: "recent" }),
        row({ name: "http.server.duration", mean: 10, window: "prior" }),
        row({
          name: "queue.depth",
          entityId: "svc-2",
          mean: 2,
          sampleCount: 400,
          window: "recent",
        }),
        row({
          name: "queue.depth",
          entityId: "svc-2",
          mean: 10,
          sampleCount: 300,
          window: "prior",
        }),
        row({ name: "cpu.usage", entityId: "", mean: 30, window: "recent" }),
        row({ name: "cpu.usage", entityId: "", mean: 15, window: "prior" }),
        // Steady, too thin, or with nothing to compare against: no finding.
        row({ name: "stable", mean: 10.1, window: "recent" }),
        row({ name: "stable", mean: 10, window: "prior" }),
        row({ name: "thin", mean: 50, sampleCount: 99, window: "recent" }),
        row({ name: "thin", mean: 10, window: "prior" }),
        row({ name: "only.recent", mean: 50, window: "recent" }),
      ]);
    const detector: MetricDriftDetector = new MetricDriftDetector();

    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId,
      now,
      tickStartedAt: now,
    });

    const footer: string =
      "Direction and goodness are metric-specific — this is a heads-up, not an alarm.";

    expect(candidates).toEqual([
      {
        insightType: AIInsightType.MetricDrift,
        fingerprint: "metric-drift:cpu.usage:",
        title: "Metric drift: cpu.usage +100% week-over-week",
        detailMarkdown: [
          "**Metric drift detected (week-over-week)**",
          "",
          "- Metric: `cpu.usage`",
          "- Recent 7-day mean: 30.0000 (1000 samples)",
          "- Prior 7-day mean: 15.0000 (1000 samples)",
          "- Relative change: +100%",
          "",
          footer,
        ].join("\n"),
        severity: AIInsightSeverity.Low,
        metricName: "cpu.usage",
        evidence: {
          metricDrift: {
            metricName: "cpu.usage",
            primaryEntityId: undefined,
            recentWeekMean: 30,
            priorWeekMean: 15,
            relativeChangePercent: ((30 - 15) / 15) * 100,
            recentSampleCount: 1000,
            priorSampleCount: 1000,
          },
        },
      },
      {
        insightType: AIInsightType.MetricDrift,
        fingerprint: "metric-drift:queue.depth:svc-2",
        title: "Metric drift: queue.depth -80% week-over-week",
        detailMarkdown: [
          "**Metric drift detected (week-over-week)**",
          "",
          "- Metric: `queue.depth`",
          "- Entity: `svc-2`",
          "- Recent 7-day mean: 2.0000 (400 samples)",
          "- Prior 7-day mean: 10.0000 (300 samples)",
          "- Relative change: -80%",
          "",
          footer,
        ].join("\n"),
        severity: AIInsightSeverity.Low,
        metricName: "queue.depth",
        evidence: {
          metricDrift: {
            metricName: "queue.depth",
            primaryEntityId: "svc-2",
            recentWeekMean: 2,
            priorWeekMean: 10,
            relativeChangePercent: ((2 - 10) / 10) * 100,
            recentSampleCount: 400,
            priorSampleCount: 300,
          },
        },
      },
      {
        insightType: AIInsightType.MetricDrift,
        fingerprint: "metric-drift:http.server.duration:svc-1",
        title: "Metric drift: http.server.duration +62% week-over-week",
        detailMarkdown: [
          "**Metric drift detected (week-over-week)**",
          "",
          "- Metric: `http.server.duration`",
          "- Entity: `svc-1`",
          "- Recent 7-day mean: 16.2000 (1000 samples)",
          "- Prior 7-day mean: 10.0000 (1000 samples)",
          "- Relative change: +62%",
          "",
          footer,
        ].join("\n"),
        severity: AIInsightSeverity.Low,
        metricName: "http.server.duration",
        evidence: {
          metricDrift: {
            metricName: "http.server.duration",
            primaryEntityId: "svc-1",
            recentWeekMean: 16.2,
            priorWeekMean: 10,
            relativeChangePercent: ((16.2 - 10) / 10) * 100,
            recentSampleCount: 1000,
            priorSampleCount: 1000,
          },
        },
      },
    ]);
  });
});
