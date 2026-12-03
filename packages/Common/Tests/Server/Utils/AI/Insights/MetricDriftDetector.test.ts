import { afterEach, describe, expect, test } from "@jest/globals";
import MetricDriftDetector, {
  METRIC_DRIFT_MAX_INSIGHTS,
  METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW,
  METRIC_DRIFT_LOOK,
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
 * cron (minute 5, second 59): when a project scanned on every tick gets its
 * look of the day.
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
 * #12253: the weeks the detector compares move by the day, so it looks once
 * a day, from 05:00 UTC. Which scan gives a project that look is the
 * scanner's to decide - the project's first scan from that hour, at whatever
 * minute a long scan reaches it (InsightDailyLooks.test.ts) - and whenever
 * it is run, it finds exactly what the two weeks give.
 */
describe("MetricDriftDetector.detect — one look a day", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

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

  test("its look is once a day, from 05:00 UTC, an hour before Data Drift's", () => {
    expect(METRIC_DRIFT_SCAN_HOUR_IN_UTC).toBe(5);
    expect(METRIC_DRIFT_LOOK).toEqual({
      everyMinutes: 24 * 60,
      offsetMinutes: 5 * 60,
    });
    expect(new MetricDriftDetector().look).toBe(METRIC_DRIFT_LOOK);
  });

  test("run on a project a long scan reached late, it still reads both weeks", async () => {
    const statements: jest.SpyInstance = spyOnStatements();

    await expect(
      new MetricDriftDetector().detect({
        projectId,
        // Reached 25 minutes into the run that began at the hour's first tick.
        now: new Date("2026-07-14T05:31:00.000Z"),
        tickStartedAt: new Date("2026-07-14T05:05:59.000Z"),
      }),
    ).resolves.toEqual([]);

    expect(statements).toHaveBeenCalledTimes(2);
  });

  test("on its look, the findings and fingerprints are exactly those the two weeks give", async () => {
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
