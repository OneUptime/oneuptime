import InsightScanner, {
  INSIGHT_SCAN_PAGE_SIZE,
} from "../../../../../Server/Utils/AI/SRE/Insights/InsightScanner";
import InsightStore, {
  UpsertCandidatesResult,
} from "../../../../../Server/Utils/AI/SRE/Insights/InsightStore";
import InsightDetectors from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/Index";
import MetricDriftDetector from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/MetricDriftDetector";
import MetricBaselineService from "../../../../../Server/Services/MetricBaselineService";
import InsightFixRouting from "../../../../../Server/Utils/AI/SRE/Insights/FixRouting";
import InsightTriage from "../../../../../Server/Utils/AI/SRE/Insights/Triage";
import {
  InsightCandidate,
  InsightDetector,
  InsightScanContext,
} from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import FixRunBudget, {
  FixRunBudgetDecision,
} from "../../../../../Server/Utils/AI/CodeFix/FixRunBudget";
import ProjectService from "../../../../../Server/Services/ProjectService";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import TelemetryExceptionService from "../../../../../Server/Services/TelemetryExceptionService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import Project from "../../../../../Models/DatabaseModels/Project";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import AIInsightStatus from "../../../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import LIMIT_MAX from "../../../../../Types/Database/LimitMax";
import SortOrder from "../../../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../../../Types/ObjectID";
import OneUptimeDate from "../../../../../Types/Date";
import { TelemetryAiLane } from "../../../../../Types/AI/TelemetryAi";
import TelemetryAiRouting from "../../../../../Server/Utils/AI/TelemetryAi/TelemetryAiRouting";
import { describe, expect, test, afterEach, beforeEach } from "@jest/globals";

/*
 * The scanner is the watch loop's orchestration and must uphold the quiet,
 * opt-in posture: only projects with enableAiInsights=true are ever
 * scanned (the flag query IS the gate), every layer fails in isolation (one
 * broken project, detector or insight never stops the rest), only NEWLY
 * created insights are routed — refreshed rows keep their status — and a
 * new insight always leaves the defensive Detected state in the same tick:
 * ActionRequired, with its triage enqueued. TRIAGE GATES THE FIX: the
 * scanner NEVER calls fix routing — the automatic fix decision moved to
 * the triage runner, which routes a fix only on a code-fault verdict.
 *
 * Plus the self-heal sweep: a row an earlier tick created but never routed
 * (pod death, failed status write) is stranded in Detected forever — the
 * refresh path never re-routes it, and its fingerprint stays pinned. The
 * sweep re-routes it on the next tick, runs BEFORE the detectors (so this
 * tick's own rows cannot be routed twice), never breaks the scan when it
 * fails, and cannot double-create work (the triage dedupe holds).
 */

const projectId: ObjectID = ObjectID.generate();

// The first page of the projects the scan reads.
const FIRST_PAGE: { afterId: ObjectID | null; limit: number } = {
  afterId: null,
  limit: INSIGHT_SCAN_PAGE_SIZE,
};

function fakeProject(overrides?: { id?: ObjectID }): Project {
  return {
    id: overrides?.id ?? projectId,
    enableAiInsights: true,
    enableInsightFixTasks: false,
    enableAi: true,
  } as unknown as Project;
}

function makeCandidate(
  overrides?: Partial<InsightCandidate>,
): InsightCandidate {
  return {
    insightType: AIInsightType.NewException,
    fingerprint: "new-exception:abc",
    title: "New exception in checkout",
    detailMarkdown: "**3 occurrences** in the last 24 hours.",
    severity: AIInsightSeverity.Medium,
    evidence: { exception: { recentOccurrenceCount: 3 } },
    ...overrides,
  };
}

function fakeInsight(): AIInsight {
  return {
    id: ObjectID.generate(),
    projectId,
    status: AIInsightStatus.Detected,
  } as unknown as AIInsight;
}

function fakeDetector(data: {
  insightType?: AIInsightType;
  candidates?: Array<InsightCandidate>;
  error?: Error;
}): InsightDetector {
  return {
    insightType: data.insightType ?? AIInsightType.NewException,
    detect: (
      _context: InsightScanContext,
    ): Promise<Array<InsightCandidate>> => {
      if (data.error) {
        return Promise.reject(data.error);
      }
      return Promise.resolve(data.candidates || []);
    },
  };
}

function emptyUpsertResult(
  overrides?: Partial<UpsertCandidatesResult>,
): UpsertCandidatesResult {
  return {
    created: [],
    refreshed: 0,
    suppressed: 0,
    droppedByCap: 0,
    ...overrides,
  };
}

describe("InsightScanner.scanAllProjects — flag gating and isolation", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("reads the projects a page at a time in id order, as root, and scans each opted-in one", async () => {
    const projectA: Project = fakeProject({ id: ObjectID.generate() });
    const projectB: Project = fakeProject({ id: ObjectID.generate() });
    const optedOut: Project = {
      ...fakeProject({ id: ObjectID.generate() }),
      enableAiInsights: false,
    } as unknown as Project;
    const findBy: jest.SpyInstance = jest
      .spyOn(ProjectService, "findBy")
      .mockResolvedValue([projectA, optedOut, projectB]);
    const scanProject: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await InsightScanner.scanAllProjects();

    expect(findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: {},
        select: expect.objectContaining({
          _id: true,
          enableAiInsights: true,
          enableInsightFixTasks: true,
          enableAi: true,
        }),
        sort: { _id: SortOrder.Ascending },
        limit: INSIGHT_SCAN_PAGE_SIZE,
        props: expect.objectContaining({ isRoot: true }),
      }),
    );
    expect(scanProject).toHaveBeenCalledTimes(2);
    expect(scanProject).toHaveBeenCalledWith(projectA, expect.any(Date));
    expect(scanProject).toHaveBeenCalledWith(projectB, expect.any(Date));
  });

  test("every project of one sweep gets the sweep's start, taken before the first scan", async () => {
    const projectA: Project = fakeProject({ id: ObjectID.generate() });
    const projectB: Project = fakeProject({ id: ObjectID.generate() });
    jest
      .spyOn(ProjectService, "findBy")
      .mockResolvedValue([projectA, projectB]);
    const scanStartedAt: Array<number> = [];
    const scanProject: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockImplementation((): Promise<void> => {
        scanStartedAt.push(Date.now());
        return Promise.resolve();
      });

    await InsightScanner.scanAllProjects();

    expect(scanProject).toHaveBeenCalledTimes(2);
    const tickA: Date = scanProject.mock.calls[0][1] as Date;
    const tickB: Date = scanProject.mock.calls[1][1] as Date;
    expect(tickA).toBeInstanceOf(Date);
    // One clock for the whole sweep, however long it takes to reach B.
    expect(tickB).toBe(tickA);
    expect(tickA.getTime()).toBeLessThanOrEqual(scanStartedAt[0]!);
  });

  test("no opted-in projects → no scans", async () => {
    jest.spyOn(ProjectService, "findBy").mockResolvedValue([]);
    const scanProject: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await InsightScanner.scanAllProjects();

    expect(scanProject).not.toHaveBeenCalled();
  });

  test("one project's scan failure does not stop the sweep — the rest still scan", async () => {
    const projectA: Project = fakeProject({ id: ObjectID.generate() });
    const projectB: Project = fakeProject({ id: ObjectID.generate() });
    jest
      .spyOn(ProjectService, "findBy")
      .mockResolvedValue([projectA, projectB]);
    const scanProject: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockRejectedValueOnce(new Error("clickhouse down for tenant A"))
      .mockResolvedValueOnce(undefined);

    await expect(InsightScanner.scanAllProjects()).resolves.toBeUndefined();

    expect(scanProject).toHaveBeenCalledTimes(2);
    expect(scanProject).toHaveBeenCalledWith(projectB, expect.any(Date));
  });

  test("never throws into the cron caller — even the project listing failing resolves quietly", async () => {
    jest
      .spyOn(ProjectService, "findBy")
      .mockRejectedValue(new Error("db down"));
    const scanProject: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await expect(InsightScanner.scanAllProjects()).resolves.toBeUndefined();

    expect(scanProject).not.toHaveBeenCalled();
  });
});

/*
 * A once-a-day detector (MetricDrift) looks on each project's first scan of
 * its day (InsightScanSchedule's claims, InsightScannerRounds.test.ts).
 * Without Valkey - as here - it looks on the scanner's first run of its
 * hour, judged by when the run began: a run that takes longer than the
 * hour's first fifteen minutes to reach a project still gives it the look,
 * and a run that began on another tick gives none.
 */
describe("InsightScanner — a once-a-day detector in a sweep that outlasts its tick", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function sweep(data: {
    sweepStart: Date;
    reachedAt: Date;
  }): Promise<{ projects: Array<Project>; drift: jest.SpyInstance }> {
    let clock: Date = data.sweepStart;
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
      return clock;
    });

    const projects: Array<Project> = [
      fakeProject({ id: ObjectID.generate() }),
      fakeProject({ id: ObjectID.generate() }),
    ];
    jest.spyOn(ProjectService, "findBy").mockImplementation(() => {
      // Listed: the projects' scans come later in the sweep.
      clock = data.reachedAt;
      return Promise.resolve(projects);
    });
    // Nothing stranded: the self-heal sweep is a no-op.
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([new MetricDriftDetector()]);
    const drift: jest.SpyInstance = jest
      .spyOn(MetricBaselineService, "getWeekOverWeekDrift")
      .mockResolvedValue([]);

    await InsightScanner.scanAllProjects();

    return { projects, drift };
  }

  test("every project gets MetricDrift's daily look, even those reached after the hour's first fifteen minutes", async () => {
    const { projects, drift } = await sweep({
      sweepStart: new Date("2026-12-03T05:05:59.000Z"),
      reachedAt: new Date("2026-12-03T05:31:00.000Z"),
    });

    expect(drift).toHaveBeenCalledTimes(2);
    for (const project of projects) {
      expect(drift).toHaveBeenCalledWith(
        expect.objectContaining({ projectId: project.id }),
      );
    }
  });

  test("a sweep that began on the hour's second tick gives no project the look", async () => {
    const { drift } = await sweep({
      sweepStart: new Date("2026-12-03T05:20:59.000Z"),
      reachedAt: new Date("2026-12-03T05:21:30.000Z"),
    });

    expect(drift).not.toHaveBeenCalled();
  });

  test("a sweep that began just before the hour gives no project the look, though it reaches them inside the window", async () => {
    const { drift } = await sweep({
      sweepStart: new Date("2026-12-03T04:50:59.000Z"),
      reachedAt: new Date("2026-12-03T05:02:00.000Z"),
    });

    expect(drift).not.toHaveBeenCalled();
  });
});

describe("InsightScanner.scanProjectForInsights — detectors and the store", () => {
  beforeEach(() => {
    // Nothing stranded: the self-heal sweep is a no-op for these tests.
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("one throwing detector does not prevent the others — the survivors' candidates still reach the store", async () => {
    const survivorCandidate: InsightCandidate = makeCandidate({
      insightType: AIInsightType.ErrorLogSpike,
      fingerprint: "error-log-spike:svc",
    });
    jest.spyOn(InsightDetectors, "getAllDetectors").mockReturnValue([
      fakeDetector({
        insightType: AIInsightType.NewException,
        error: new Error("query timeout"),
      }),
      fakeDetector({
        insightType: AIInsightType.ErrorLogSpike,
        candidates: [survivorCandidate],
      }),
    ]);
    const upsert: jest.SpyInstance = jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult());

    await expect(
      InsightScanner.scanProjectForInsights(fakeProject()),
    ).resolves.toBeUndefined();

    expect(upsert).toHaveBeenCalledTimes(1);
    expect(upsert).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId,
        candidates: [
          expect.objectContaining({
            ...survivorCandidate,
            evidence: expect.objectContaining({
              ...survivorCandidate.evidence,
              impactPriority: expect.objectContaining({
                score: expect.any(Number),
              }),
            }),
          }),
        ],
        now: expect.any(Date),
      }),
    );
  });

  test("every detector gets the projectId and the tick's single clock", async () => {
    const seenContexts: Array<InsightScanContext> = [];

    function recordingDetector(insightType: AIInsightType): InsightDetector {
      return {
        insightType,
        detect: (
          context: InsightScanContext,
        ): Promise<Array<InsightCandidate>> => {
          seenContexts.push(context);
          return Promise.resolve([]);
        },
      };
    }

    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([
        recordingDetector(AIInsightType.NewException),
        recordingDetector(AIInsightType.MetricDrift),
      ]);
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult());

    await InsightScanner.scanProjectForInsights(fakeProject());

    expect(seenContexts).toHaveLength(2);
    expect(seenContexts[0]?.projectId).toBe(projectId);
    expect(seenContexts[0]?.now).toBeInstanceOf(Date);
    // Same clock for every detector — windows must line up across sensors.
    expect(seenContexts[1]?.now).toBe(seenContexts[0]?.now);
    // Scanned on its own, the project's clock is the tick's too.
    expect(seenContexts[0]?.tickStartedAt).toBe(seenContexts[0]?.now);
  });

  test("every detector gets the sweep's start beside the project's own clock", async () => {
    const seenContexts: Array<InsightScanContext> = [];
    const sweepStart: Date = new Date("2026-12-03T05:05:59.000Z");

    jest.spyOn(InsightDetectors, "getAllDetectors").mockReturnValue([
      {
        insightType: AIInsightType.MetricDrift,
        detect: (
          context: InsightScanContext,
        ): Promise<Array<InsightCandidate>> => {
          seenContexts.push(context);
          return Promise.resolve([]);
        },
      },
    ]);
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult());

    await InsightScanner.scanProjectForInsights(fakeProject(), sweepStart);

    expect(seenContexts).toHaveLength(1);
    expect(seenContexts[0]?.tickStartedAt).toBe(sweepStart);
    // The windows still end at the project's own clock.
    expect(seenContexts[0]?.now).not.toBe(sweepStart);
    expect(seenContexts[0]!.now.getTime()).toBeGreaterThan(
      sweepStart.getTime(),
    );
  });

  test("no candidates → the store is never touched", async () => {
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([fakeDetector({ candidates: [] })]);
    const upsert: jest.SpyInstance = jest.spyOn(
      InsightStore,
      "upsertCandidates",
    );

    await InsightScanner.scanProjectForInsights(fakeProject());

    expect(upsert).not.toHaveBeenCalled();
  });
});

describe("InsightScanner — routing newly created insights", () => {
  let updateOneById: jest.SpyInstance;
  let routeInsightFix: jest.SpyInstance;
  let enqueueInsightTriage: jest.SpyInstance;

  beforeEach(() => {
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([fakeDetector({ candidates: [makeCandidate()] })]);
    // Nothing stranded: the self-heal sweep is a no-op for these tests.
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    updateOneById = jest
      .spyOn(AIInsightService, "updateOneById")
      .mockResolvedValue(1);
    routeInsightFix = jest
      .spyOn(InsightFixRouting, "routeInsightFix")
      .mockResolvedValue({});
    enqueueInsightTriage = jest
      .spyOn(InsightTriage, "enqueueInsightTriage")
      .mockResolvedValue({});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a new insight lands on ActionRequired — the scanner NEVER calls fix routing (triage gates the fix)", async () => {
    const insight: AIInsight = fakeInsight();
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [insight] }));

    await InsightScanner.scanProjectForInsights(fakeProject());

    expect(routeInsightFix).not.toHaveBeenCalled();
    expect(updateOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        id: insight.id,
        data: expect.objectContaining({
          status: AIInsightStatus.ActionRequired,
        }),
        props: expect.objectContaining({ isRoot: true }),
      }),
    );
    expect(enqueueInsightTriage).toHaveBeenCalledWith({ insight });
  });

  test("triage run enqueued → triageAiRunId persisted", async () => {
    const insight: AIInsight = fakeInsight();
    const triageAiRunId: ObjectID = ObjectID.generate();
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [insight] }));
    enqueueInsightTriage.mockResolvedValue({ triageAiRunId });

    await InsightScanner.scanProjectForInsights(fakeProject());

    expect(enqueueInsightTriage).toHaveBeenCalledWith({ insight });
    expect(updateOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        id: insight.id,
        data: expect.objectContaining({ triageAiRunId }),
        props: expect.objectContaining({ isRoot: true }),
      }),
    );
  });

  test("no triage run enqueued (quiet skip) → no triageAiRunId write", async () => {
    const insight: AIInsight = fakeInsight();
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [insight] }));

    await InsightScanner.scanProjectForInsights(fakeProject());

    // Exactly one write: the ActionRequired status routing.
    expect(updateOneById).toHaveBeenCalledTimes(1);
  });

  test("triage runs for fix and non-fix insights alike — it enriches both", async () => {
    const fixable: AIInsight = fakeInsight();
    const nonFixable: AIInsight = fakeInsight();
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [fixable, nonFixable] }));
    routeInsightFix
      .mockResolvedValueOnce({ fixAiRunId: ObjectID.generate() })
      .mockResolvedValueOnce({});

    await InsightScanner.scanProjectForInsights(fakeProject());

    expect(enqueueInsightTriage).toHaveBeenCalledTimes(2);
    expect(enqueueInsightTriage).toHaveBeenCalledWith({ insight: fixable });
    expect(enqueueInsightTriage).toHaveBeenCalledWith({ insight: nonFixable });
  });

  test("refresh-only upsert result routes NOTHING: no fix, no triage, no status writes, no creates", async () => {
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ refreshed: 3 }));
    const create: jest.SpyInstance = jest.spyOn(AIInsightService, "create");

    await InsightScanner.scanProjectForInsights(fakeProject());

    expect(routeInsightFix).not.toHaveBeenCalled();
    expect(enqueueInsightTriage).not.toHaveBeenCalled();
    expect(updateOneById).not.toHaveBeenCalled();
    // The scanner itself never creates rows — only the store does.
    expect(create).not.toHaveBeenCalled();
  });

  test("triage rejecting (contract breach) does not fail the scan — the status was already routed", async () => {
    const insight: AIInsight = fakeInsight();
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [insight] }));
    enqueueInsightTriage.mockRejectedValue(new Error("queue down"));

    await expect(
      InsightScanner.scanProjectForInsights(fakeProject()),
    ).resolves.toBeUndefined();

    expect(updateOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        data: expect.objectContaining({
          status: AIInsightStatus.ActionRequired,
        }),
      }),
    );
  });

  test("per-insight isolation: a failing status write on the first insight does not stop routing the second", async () => {
    const first: AIInsight = fakeInsight();
    const second: AIInsight = fakeInsight();
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [first, second] }));
    updateOneById
      .mockRejectedValueOnce(new Error("write conflict"))
      .mockResolvedValue(undefined);

    await expect(
      InsightScanner.scanProjectForInsights(fakeProject()),
    ).resolves.toBeUndefined();

    expect(enqueueInsightTriage).toHaveBeenCalledWith({ insight: second });
    expect(updateOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        id: second.id,
        data: expect.objectContaining({
          status: AIInsightStatus.ActionRequired,
        }),
      }),
    );
  });
});

describe("InsightScanner — the self-heal sweep for insights stranded in Detected", () => {
  let findBy: jest.SpyInstance;
  let updateOneById: jest.SpyInstance;
  let routeInsightFix: jest.SpyInstance;
  let enqueueInsightTriage: jest.SpyInstance;

  /*
   * The sweep now issues THREE findBy queries per tick (Detected rows,
   * untriaged ActionRequired rows, unrouted code-fault rows) — the mock
   * dispatches on the queried status/classification so each test can feed
   * exactly one stranded shape.
   */
  let detectedStranded: Array<AIInsight>;
  let untriagedStranded: Array<AIInsight>;
  let unroutedCodeFaults: Array<AIInsight>;

  beforeEach(() => {
    detectedStranded = [];
    untriagedStranded = [];
    unroutedCodeFaults = [];

    // No candidates this tick: only the sweep is under test.
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([fakeDetector({ candidates: [] })]);
    findBy = jest
      .spyOn(AIInsightService, "findBy")
      .mockImplementation((findByArgs: unknown): Promise<Array<AIInsight>> => {
        const query: Record<string, unknown> =
          (findByArgs as { query: Record<string, unknown> }).query || {};

        if (query["status"] === AIInsightStatus.Detected) {
          return Promise.resolve(detectedStranded);
        }
        if (query["classification"]) {
          return Promise.resolve(unroutedCodeFaults);
        }
        if (query["triageCompletedAt"]) {
          return Promise.resolve(untriagedStranded);
        }
        return Promise.resolve([]);
      });
    updateOneById = jest
      .spyOn(AIInsightService, "updateOneById")
      .mockResolvedValue(1);
    routeInsightFix = jest
      .spyOn(InsightFixRouting, "routeInsightFix")
      .mockResolvedValue({});
    enqueueInsightTriage = jest
      .spyOn(InsightTriage, "enqueueInsightTriage")
      .mockResolvedValue({});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a Detected row left over from an earlier tick is swept up and re-routed to ActionRequired (and triaged)", async () => {
    const stranded: AIInsight = fakeInsight();
    detectedStranded = [stranded];

    await InsightScanner.scanProjectForInsights(fakeProject());

    // Scoped to this project's unrouted rows only, as root.
    expect(findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: expect.objectContaining({
          projectId,
          status: AIInsightStatus.Detected,
        }),
        limit: LIMIT_MAX,
        props: expect.objectContaining({ isRoot: true }),
      }),
    );
    // Fix routing is NOT part of scan-time routing — triage gates the fix.
    expect(routeInsightFix).not.toHaveBeenCalled();
    expect(updateOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        id: stranded.id,
        data: expect.objectContaining({
          status: AIInsightStatus.ActionRequired,
        }),
        props: expect.objectContaining({ isRoot: true }),
      }),
    );
    expect(enqueueInsightTriage).toHaveBeenCalledWith({ insight: stranded });
  });

  test("the sweep runs BEFORE the detectors — so rows created by THIS tick are routed exactly once, never twice", async () => {
    const callOrder: Array<string> = [];
    const created: AIInsight = fakeInsight();

    findBy.mockImplementation(
      (findByArgs: unknown): Promise<Array<AIInsight>> => {
        const query: Record<string, unknown> =
          (findByArgs as { query: Record<string, unknown> }).query || {};
        if (query["status"] === AIInsightStatus.Detected) {
          callOrder.push("sweep");
        }
        // Nothing stranded: the row below does not exist yet at sweep time.
        return Promise.resolve([]);
      },
    );
    jest.spyOn(InsightDetectors, "getAllDetectors").mockReturnValue([
      {
        insightType: AIInsightType.NewException,
        detect: (): Promise<Array<InsightCandidate>> => {
          callOrder.push("detect");
          return Promise.resolve([makeCandidate()]);
        },
      },
    ]);
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [created] }));

    await InsightScanner.scanProjectForInsights(fakeProject());

    expect(callOrder).toEqual(["sweep", "detect"]);
    expect(enqueueInsightTriage).toHaveBeenCalledTimes(1);
    expect(enqueueInsightTriage).toHaveBeenCalledWith({ insight: created });
  });

  test("a sweep failure never breaks the scan — detectors still run and this tick's new insights still route", async () => {
    const created: AIInsight = fakeInsight();
    findBy.mockRejectedValue(new Error("db down"));
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([fakeDetector({ candidates: [makeCandidate()] })]);
    const upsert: jest.SpyInstance = jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [created] }));

    await expect(
      InsightScanner.scanProjectForInsights(fakeProject()),
    ).resolves.toBeUndefined();

    expect(upsert).toHaveBeenCalledTimes(1);
    expect(enqueueInsightTriage).toHaveBeenCalledWith({ insight: created });
  });

  test("one stranded row failing to re-route does not stop the next one", async () => {
    const first: AIInsight = fakeInsight();
    const second: AIInsight = fakeInsight();
    detectedStranded = [first, second];
    updateOneById
      .mockRejectedValueOnce(new Error("write conflict"))
      .mockResolvedValue(undefined);

    await expect(
      InsightScanner.scanProjectForInsights(fakeProject()),
    ).resolves.toBeUndefined();

    expect(enqueueInsightTriage).toHaveBeenCalledWith({ insight: second });
  });

  test("stranded shape 2: an ActionRequired insight with no triage verdict gets its triage re-enqueued (capped on failed attempts)", async () => {
    const untriaged: AIInsight = fakeInsight();
    untriagedStranded = [untriaged];

    // Zero failed attempts: the re-enqueue proceeds.
    const countBy: jest.SpyInstance = jest
      .spyOn(AIRunService, "countBy")
      .mockResolvedValue({
        toNumber: () => {
          return 0;
        },
      } as never);
    const triageAiRunId: ObjectID = ObjectID.generate();
    enqueueInsightTriage.mockResolvedValue({ triageAiRunId });

    await InsightScanner.scanProjectForInsights(fakeProject());

    expect(enqueueInsightTriage).toHaveBeenCalledWith({ insight: untriaged });
    expect(updateOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        id: untriaged.id,
        data: expect.objectContaining({ triageAiRunId }),
      }),
    );

    // Three failed attempts: the insight is left alone (no retry storm).
    enqueueInsightTriage.mockClear();
    countBy.mockResolvedValue({
      toNumber: () => {
        return 3;
      },
    } as never);

    await InsightScanner.scanProjectForInsights(fakeProject());

    expect(enqueueInsightTriage).not.toHaveBeenCalled();
  });

  test("stranded shape 3: a code-fault verdict whose fix never routed is re-routed with a CONDITIONAL FixOpened flip", async () => {
    const unrouted: AIInsight = {
      ...fakeInsight(),
      insightType: AIInsightType.NewException,
    } as AIInsight;
    unroutedCodeFaults = [unrouted];

    const fixAiRunId: ObjectID = ObjectID.generate();
    routeInsightFix.mockResolvedValue({ fixAiRunId });
    const flipStatus: jest.SpyInstance = jest
      .spyOn(AIInsightService, "updateOneBy")
      .mockResolvedValue(undefined as never);

    await InsightScanner.scanProjectForInsights(fakeProject());

    expect(routeInsightFix).toHaveBeenCalledWith(
      expect.objectContaining({ insight: unrouted }),
    );
    expect(flipStatus).toHaveBeenCalledWith(
      expect.objectContaining({
        query: expect.objectContaining({
          status: AIInsightStatus.ActionRequired,
        }),
        data: expect.objectContaining({
          status: AIInsightStatus.FixOpened,
          fixAiRunId,
        }),
      }),
    );
  });
});

/*
 * The safety proof for the post-triage fix path: routing a fix for an
 * insight whose exception ALREADY has a run (the pod died after the run was
 * created but before the insight status write; or triage re-ran) cannot
 * create a second one. The dedupe lives inside the creation path itself —
 * this exercises the REAL InsightFixRouting against it, exactly as the
 * triage runner invokes it on a code-fault verdict.
 */
describe("InsightFixRouting — a dedupe rejection from the creation path is a quiet no-fix", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the creation path's per-(exception, recipe) dedupe rejection yields an empty result and stamps nothing", async () => {
    const insight: AIInsight = {
      id: ObjectID.generate(),
      projectId,
      insightType: AIInsightType.NewException,
      telemetryExceptionId: ObjectID.generate(),
      status: AIInsightStatus.ActionRequired,
    } as unknown as AIInsight;

    const optedInProject: Project = {
      id: projectId,
      enableAiInsights: true,
      // Fix tasks ON and AI ON: every gate ahead of the dedupe is open.
      enableInsightFixTasks: true,
      enableAi: true,
    } as unknown as Project;

    const budget: FixRunBudgetDecision = {
      allowed: true,
      limit: 25,
      paused: false,
      runsToday: 0,
    };

    jest.spyOn(FixRunBudget, "getBudgetStatus").mockResolvedValue(budget);
    jest
      .spyOn(TelemetryExceptionService, "getAIFixReadiness")
      .mockResolvedValue({ ready: true, checks: [] });

    /*
     * The dedupe: a fix run for this exception is still non-terminal, so
     * the creation path refuses a second one.
     */
    const create: jest.SpyInstance = jest
      .spyOn(TelemetryExceptionService, "createCodeFixRunForException")
      .mockRejectedValue(
        new Error(
          "An AI agent task is already in progress for this exception.",
        ),
      );
    const stamp: jest.SpyInstance = jest.spyOn(AIRunService, "updateOneById");

    const result: { fixAiRunId?: ObjectID | undefined } =
      await InsightFixRouting.routeInsightFix({
        insight,
        project: optedInProject,
      });

    // The creation path was asked exactly once — and it refused, quietly.
    expect(create).toHaveBeenCalledTimes(1);
    expect(result.fixAiRunId).toBeUndefined();
    // No second run exists, so nothing was stamped.
    expect(stamp).not.toHaveBeenCalled();
  });
});

/*
 * The telemetry products' AI sections ride on the same loop with switches of
 * their own (Types/AI/TelemetryAi): a project with a lane's switch on is
 * scanned for that lane's problems whatever "Watch telemetry for problems"
 * says, on the lane's own tick, and its open problems are then worked on as
 * its AI rules say (TelemetryAiRouting) - never by AI Insights' own triage
 * and fix paths.
 */
describe("InsightScanner — the telemetry AI lanes", () => {
  const ON_THE_HOUR: Date = new Date("2026-10-24T09:00:04.000Z");
  const QUARTER_PAST: Date = new Date("2026-10-24T09:15:04.000Z");

  function laneProject(overrides: Record<string, unknown> = {}): Project {
    return {
      id: projectId,
      enableAiInsights: false,
      enableInsightFixTasks: false,
      enableAi: true,
      enableProfileInsights: true,
      enableAutomaticProfileRemediation: false,
      ...overrides,
    } as unknown as Project;
  }

  function profileInsight(): AIInsight {
    return {
      id: ObjectID.generate(),
      projectId,
      insightType: AIInsightType.ProfileHotspot,
      status: AIInsightStatus.Detected,
    } as unknown as AIInsight;
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("scans the projects with AI Insights on, and those with a lane's switch on - each once", async () => {
    const both: Project = laneProject({
      id: new ObjectID("00000000-0000-4000-8000-000000000001"),
      enableAiInsights: true,
    });
    const laneOnly: Project = laneProject({
      id: new ObjectID("00000000-0000-4000-8000-000000000002"),
    });
    const neither: Project = laneProject({
      id: new ObjectID("00000000-0000-4000-8000-000000000003"),
      enableProfileInsights: false,
      enableAutomaticProfileRemediation: true,
    });
    const findBy: jest.SpyInstance = jest
      .spyOn(ProjectService, "findBy")
      .mockResolvedValue([both, laneOnly, neither]);
    const scanProject: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await InsightScanner.scanAllProjects();

    expect(findBy).toHaveBeenCalledTimes(1);
    expect(findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({
          enableAiInsights: true,
          enableProfileInsights: true,
          enableAutomaticProfileRemediation: true,
          enableAi: true,
        }),
        props: expect.objectContaining({ isRoot: true }),
      }),
    );
    expect(
      scanProject.mock.calls.map((call: Array<unknown>): unknown => {
        return call[0];
      }),
    ).toEqual([both, laneOnly]);
    expect(InsightScanner.isScanned(neither)).toBe(false);
  });

  test("the profile detector runs on the lane's tick while the lane is on - and only then", () => {
    const types: (project: Project, now: Date) => Array<AIInsightType> = (
      project: Project,
      now: Date,
    ): Array<AIInsightType> => {
      return InsightScanner.getDetectorsForProject(project, now).map(
        (detector: InsightDetector): AIInsightType => {
          return detector.insightType;
        },
      );
    };

    expect(types(laneProject(), ON_THE_HOUR)).toEqual([
      AIInsightType.ProfileHotspot,
    ]);
    expect(types(laneProject(), QUARTER_PAST)).toEqual([]);
    expect(
      types(laneProject({ enableProfileInsights: false }), ON_THE_HOUR),
    ).toEqual([]);

    // AI Insights' own detectors are its switch's alone.
    const watching: Array<AIInsightType> = types(
      laneProject({
        enableAiInsights: true,
        enableProfileInsights: false,
      }),
      ON_THE_HOUR,
    );
    expect(watching).not.toContain(AIInsightType.ProfileHotspot);
    expect(watching.length).toBeGreaterThan(0);
  });

  test("Traces' three detectors run on its tick while its insights switch is on - apart from the Profiler's", () => {
    const types: (project: Project, now: Date) => Array<AIInsightType> = (
      project: Project,
      now: Date,
    ): Array<AIInsightType> => {
      return InsightScanner.getDetectorsForProject(project, now).map(
        (detector: InsightDetector): AIInsightType => {
          return detector.insightType;
        },
      );
    };

    const tracesOnly: Project = laneProject({
      enableProfileInsights: false,
      enableTraceInsights: true,
    });

    expect(types(tracesOnly, ON_THE_HOUR)).toEqual([
      AIInsightType.TraceFailingOperation,
      AIInsightType.TraceSlowOperation,
      AIInsightType.TraceMissingTracing,
    ]);
    expect(types(tracesOnly, QUARTER_PAST)).toEqual([]);

    expect(
      types(laneProject({ enableTraceInsights: true }), ON_THE_HOUR),
    ).toEqual([
      AIInsightType.ProfileHotspot,
      AIInsightType.TraceFailingOperation,
      AIInsightType.TraceSlowOperation,
      AIInsightType.TraceMissingTracing,
    ]);
  });

  test("Logs' three detectors run on its tick while its insights switch is on - apart from the other lanes'", () => {
    const types: (project: Project, now: Date) => Array<AIInsightType> = (
      project: Project,
      now: Date,
    ): Array<AIInsightType> => {
      return InsightScanner.getDetectorsForProject(project, now).map(
        (detector: InsightDetector): AIInsightType => {
          return detector.insightType;
        },
      );
    };

    const logsOnly: Project = laneProject({
      enableProfileInsights: false,
      enableLogInsights: true,
    });

    expect(types(logsOnly, ON_THE_HOUR)).toEqual([
      AIInsightType.LogErrorPattern,
      AIInsightType.LogMissingLogging,
      AIInsightType.LogNoisyPattern,
    ]);
    expect(types(logsOnly, QUARTER_PAST)).toEqual([]);

    expect(
      types(
        laneProject({
          enableTraceInsights: true,
          enableLogInsights: true,
        }),
        ON_THE_HOUR,
      ),
    ).toEqual([
      AIInsightType.ProfileHotspot,
      AIInsightType.TraceFailingOperation,
      AIInsightType.TraceSlowOperation,
      AIInsightType.TraceMissingTracing,
      AIInsightType.LogErrorPattern,
      AIInsightType.LogMissingLogging,
      AIInsightType.LogNoisyPattern,
    ]);
  });

  test("a project with only Logs' insights switch on is listed, read with every lane's switches", async () => {
    const logsOnly: Project = laneProject({
      enableProfileInsights: false,
      enableLogInsights: true,
    });
    const findBy: jest.SpyInstance = jest
      .spyOn(ProjectService, "findBy")
      .mockResolvedValue([logsOnly]);

    expect(await InsightScanner.listProjectsToScan(FIRST_PAGE)).toEqual([
      logsOnly,
    ]);
    expect(InsightScanner.isScanned(logsOnly)).toBe(true);
    expect(findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({
          enableProfileInsights: true,
          enableTraceInsights: true,
          enableLogInsights: true,
          enableAutomaticProfileRemediation: true,
          enableAutomaticTraceRemediation: true,
          enableAutomaticLogRemediation: true,
        }),
      }),
    );
  });

  test("on Logs' tick, Logs' look runs too", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(ON_THE_HOUR);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(InsightDetectors, "getTelemetryAiDetectors")
      .mockReturnValue([fakeDetector({ candidates: [] })]);
    const sweepLane: jest.SpyInstance = jest
      .spyOn(TelemetryAiRouting, "sweepLane")
      .mockResolvedValue({
        problemsRead: 0,
        investigationsStarted: 0,
        fixesStarted: 0,
        waiting: 0,
        waitingForVerdict: 0,
      });
    const project: Project = laneProject({
      enableProfileInsights: false,
      enableLogInsights: true,
    });

    await InsightScanner.scanProjectForInsights(project);

    expect(sweepLane).toHaveBeenCalledTimes(1);
    expect(sweepLane).toHaveBeenCalledWith({
      project,
      lane: TelemetryAiLane.Log,
      now: ON_THE_HOUR,
    });
  });

  test("a project with only Traces' insights switch on is listed, read with every lane's switches", async () => {
    const tracesOnly: Project = laneProject({
      enableProfileInsights: false,
      enableTraceInsights: true,
    });
    const findBy: jest.SpyInstance = jest
      .spyOn(ProjectService, "findBy")
      .mockResolvedValue([tracesOnly]);

    expect(await InsightScanner.listProjectsToScan(FIRST_PAGE)).toEqual([
      tracesOnly,
    ]);
    expect(InsightScanner.isScanned(tracesOnly)).toBe(true);
    expect(findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({
          enableProfileInsights: true,
          enableTraceInsights: true,
          enableAutomaticProfileRemediation: true,
          enableAutomaticTraceRemediation: true,
        }),
      }),
    );
  });

  test("on Traces' tick, Traces' look runs too", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(ON_THE_HOUR);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(InsightDetectors, "getTelemetryAiDetectors")
      .mockReturnValue([fakeDetector({ candidates: [] })]);
    const sweepLane: jest.SpyInstance = jest
      .spyOn(TelemetryAiRouting, "sweepLane")
      .mockResolvedValue({
        problemsRead: 0,
        investigationsStarted: 0,
        fixesStarted: 0,
        waiting: 0,
        waitingForVerdict: 0,
      });
    const project: Project = laneProject({
      enableProfileInsights: false,
      enableTraceInsights: true,
    });

    await InsightScanner.scanProjectForInsights(project);

    expect(sweepLane).toHaveBeenCalledTimes(1);
    expect(sweepLane).toHaveBeenCalledWith({
      project,
      lane: TelemetryAiLane.Trace,
      now: ON_THE_HOUR,
    });
  });

  test("Metrics' four detectors run on its tick while its insights switch is on - apart from the other lanes'", () => {
    const types: (project: Project, now: Date) => Array<AIInsightType> = (
      project: Project,
      now: Date,
    ): Array<AIInsightType> => {
      return InsightScanner.getDetectorsForProject(project, now).map(
        (detector: InsightDetector): AIInsightType => {
          return detector.insightType;
        },
      );
    };

    const metricsOnly: Project = laneProject({
      enableProfileInsights: false,
      enableMetricInsights: true,
    });

    expect(types(metricsOnly, ON_THE_HOUR)).toEqual([
      AIInsightType.MetricHighCardinality,
      AIInsightType.MetricHistogramBuckets,
      AIInsightType.MetricMissingMetrics,
      AIInsightType.MetricMissingRequestMetrics,
    ]);
    expect(types(metricsOnly, QUARTER_PAST)).toEqual([]);

    // AI Insights' own drift detector is its switch's alone.
    expect(
      types(
        laneProject({
          enableAiInsights: true,
          enableProfileInsights: false,
          enableMetricInsights: false,
        }),
        ON_THE_HOUR,
      ),
    ).not.toContain(AIInsightType.MetricHighCardinality);
  });

  test("a project with only Metrics' insights switch on is listed, read with every lane's switches", async () => {
    const metricsOnly: Project = laneProject({
      enableProfileInsights: false,
      enableMetricInsights: true,
    });
    const findBy: jest.SpyInstance = jest
      .spyOn(ProjectService, "findBy")
      .mockResolvedValue([metricsOnly]);

    expect(await InsightScanner.listProjectsToScan(FIRST_PAGE)).toEqual([
      metricsOnly,
    ]);
    expect(InsightScanner.isScanned(metricsOnly)).toBe(true);
    expect(findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({
          enableTraceInsights: true,
          enableMetricInsights: true,
          enableAutomaticTraceRemediation: true,
          enableAutomaticMetricRemediation: true,
        }),
      }),
    );
  });

  test("on Metrics' tick, Metrics' look runs too", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(ON_THE_HOUR);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(InsightDetectors, "getTelemetryAiDetectors")
      .mockReturnValue([fakeDetector({ candidates: [] })]);
    const sweepLane: jest.SpyInstance = jest
      .spyOn(TelemetryAiRouting, "sweepLane")
      .mockResolvedValue({
        problemsRead: 0,
        investigationsStarted: 0,
        fixesStarted: 0,
        waiting: 0,
        waitingForVerdict: 0,
      });
    const project: Project = laneProject({
      enableProfileInsights: false,
      enableMetricInsights: true,
    });

    await InsightScanner.scanProjectForInsights(project);

    expect(sweepLane).toHaveBeenCalledTimes(1);
    expect(sweepLane).toHaveBeenCalledWith({
      project,
      lane: TelemetryAiLane.Metric,
      now: ON_THE_HOUR,
    });
  });

  test("on the lane's tick, the lane's look runs after the detectors - even with nothing new", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(ON_THE_HOUR);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(InsightDetectors, "getTelemetryAiDetectors")
      .mockReturnValue([fakeDetector({ candidates: [] })]);
    const sweepLane: jest.SpyInstance = jest
      .spyOn(TelemetryAiRouting, "sweepLane")
      .mockResolvedValue({
        problemsRead: 0,
        investigationsStarted: 0,
        fixesStarted: 0,
        waiting: 0,
        waitingForVerdict: 0,
      });
    const project: Project = laneProject();

    await InsightScanner.scanProjectForInsights(project);

    expect(sweepLane).toHaveBeenCalledWith({
      project,
      lane: TelemetryAiLane.Profile,
      now: ON_THE_HOUR,
    });
  });

  test("off the lane's tick, or with the lane off, there is no look", async () => {
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    const sweepLane: jest.SpyInstance = jest.spyOn(
      TelemetryAiRouting,
      "sweepLane",
    );

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(QUARTER_PAST);
    await InsightScanner.scanProjectForInsights(laneProject());

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(ON_THE_HOUR);
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([fakeDetector({ candidates: [] })]);
    await InsightScanner.scanProjectForInsights(
      laneProject({
        enableAiInsights: true,
        enableProfileInsights: false,
        enableAutomaticProfileRemediation: false,
      }),
    );

    expect(sweepLane).not.toHaveBeenCalled();
  });

  test("a failed look never fails the scan", async () => {
    jest.spyOn(console, "error").mockImplementation(() => {});
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(ON_THE_HOUR);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(InsightDetectors, "getTelemetryAiDetectors").mockReturnValue([]);
    jest
      .spyOn(TelemetryAiRouting, "sweepLane")
      .mockRejectedValue(new Error("db down"));

    await expect(
      InsightScanner.scanProjectForInsights(laneProject()),
    ).resolves.toBeUndefined();
  });

  test("a new slow-code insight waits, ActionRequired, for its lane - never triaged or fixed by AI Insights' paths", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(QUARTER_PAST);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([fakeDetector({ candidates: [makeCandidate()] })]);
    const insight: AIInsight = profileInsight();
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [insight] }));
    const updateOneById: jest.SpyInstance = jest
      .spyOn(AIInsightService, "updateOneById")
      .mockResolvedValue(1);
    const triage: jest.SpyInstance = jest
      .spyOn(InsightTriage, "enqueueInsightTriage")
      .mockResolvedValue({});
    const fixRouting: jest.SpyInstance = jest
      .spyOn(InsightFixRouting, "routeInsightFix")
      .mockResolvedValue({});

    await InsightScanner.scanProjectForInsights(
      laneProject({ enableAiInsights: true }),
    );

    expect(updateOneById).toHaveBeenCalledWith({
      id: insight.id,
      data: { status: AIInsightStatus.ActionRequired },
      props: { isRoot: true },
    });
    expect(triage).not.toHaveBeenCalled();
    expect(fixRouting).not.toHaveBeenCalled();
  });

  test("AI Insights' own re-triage and re-fix sweeps leave a lane's insights out", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(QUARTER_PAST);
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([fakeDetector({ candidates: [] })]);
    const findBy: jest.SpyInstance = jest
      .spyOn(AIInsightService, "findBy")
      .mockResolvedValue([]);

    await InsightScanner.scanProjectForInsights(
      laneProject({ enableAiInsights: true }),
    );

    const sweepQueries: Array<Record<string, unknown>> = findBy.mock.calls
      .map((call: Array<unknown>): Record<string, unknown> => {
        return (call[0] as { query: Record<string, unknown> }).query;
      })
      .filter((query: Record<string, unknown>): boolean => {
        return query["status"] === AIInsightStatus.ActionRequired;
      });

    // The untriaged sweep and the unrouted code-fault sweep.
    expect(sweepQueries).toHaveLength(2);

    for (const query of sweepQueries) {
      expect(JSON.stringify(query["insightType"])).toContain(
        AIInsightType.ProfileHotspot,
      );
    }
  });
});

/*
 * Exceptions' AI section shares new and spiking exceptions with AI
 * Insights: while its switch is on, the lane files them - with missing
 * stack traces - on every look and works on them as its rules say; while
 * it is off, AI Insights files, triages and fixes them as it always did.
 * Either way each kind is found once a look.
 */
describe("InsightScanner — Exceptions' AI section and AI Insights' exceptions", () => {
  const QUARTER_PAST: Date = new Date("2026-10-24T09:15:04.000Z");

  function exceptionsProject(overrides: Record<string, unknown> = {}): Project {
    return {
      id: projectId,
      enableAiInsights: false,
      enableInsightFixTasks: true,
      enableAi: true,
      enableExceptionInsights: true,
      enableAutomaticExceptionRemediation: true,
      ...overrides,
    } as unknown as Project;
  }

  function exceptionInsight(): AIInsight {
    return {
      id: ObjectID.generate(),
      projectId,
      insightType: AIInsightType.NewException,
      status: AIInsightStatus.Detected,
      telemetryExceptionId: ObjectID.generate(),
    } as unknown as AIInsight;
  }

  function detectorTypes(project: Project, now: Date): Array<AIInsightType> {
    return InsightScanner.getDetectorsForProject(project, now).map(
      (detector: InsightDetector): AIInsightType => {
        return detector.insightType;
      },
    );
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a project with only Exceptions' switch on is listed, read with it", async () => {
    const exceptionsOnly: Project = exceptionsProject();
    const findBy: jest.SpyInstance = jest
      .spyOn(ProjectService, "findBy")
      .mockResolvedValue([exceptionsOnly]);

    expect(await InsightScanner.listProjectsToScan(FIRST_PAGE)).toEqual([
      exceptionsOnly,
    ]);
    expect(InsightScanner.isScanned(exceptionsOnly)).toBe(true);
    expect(findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({
          enableExceptionInsights: true,
          enableAutomaticExceptionRemediation: true,
          enableAiInsights: true,
        }),
      }),
    );
  });

  test("its three detectors run on every look while its insights switch is on", () => {
    for (const now of [
      new Date("2026-10-24T09:00:04.000Z"),
      QUARTER_PAST,
      new Date("2026-10-24T09:47:04.000Z"),
    ]) {
      expect(detectorTypes(exceptionsProject(), now)).toEqual([
        AIInsightType.NewException,
        AIInsightType.ExceptionSpike,
        AIInsightType.ExceptionMissingStackTrace,
      ]);
    }

    expect(
      detectorTypes(
        exceptionsProject({ enableExceptionInsights: false }),
        QUARTER_PAST,
      ),
    ).toEqual([]);
  });

  test("with AI Insights on too, each kind is found once a look", () => {
    const types: Array<AIInsightType> = detectorTypes(
      exceptionsProject({ enableAiInsights: true }),
      QUARTER_PAST,
    );

    expect(new Set(types).size).toBe(types.length);
    expect(types).toContain(AIInsightType.NewException);
    expect(types).toContain(AIInsightType.ExceptionSpike);
    expect(types).toContain(AIInsightType.ExceptionMissingStackTrace);
    expect(types).toContain(AIInsightType.ErrorLogSpike);
  });

  test("with Exceptions' insights switch off, AI Insights still finds new and spiking exceptions - and no missing stack traces", () => {
    const types: Array<AIInsightType> = detectorTypes(
      exceptionsProject({
        enableAiInsights: true,
        enableExceptionInsights: false,
      }),
      QUARTER_PAST,
    );

    expect(types).toContain(AIInsightType.NewException);
    expect(types).toContain(AIInsightType.ExceptionSpike);
    expect(types).not.toContain(AIInsightType.ExceptionMissingStackTrace);
  });

  test("its switch on: a new exception waits, ActionRequired, for the lane - never triaged or fixed by AI Insights", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(QUARTER_PAST);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([fakeDetector({ candidates: [makeCandidate()] })]);
    jest.spyOn(InsightDetectors, "getTelemetryAiDetectors").mockReturnValue([]);
    const insight: AIInsight = exceptionInsight();
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [insight] }));
    const updateOneById: jest.SpyInstance = jest
      .spyOn(AIInsightService, "updateOneById")
      .mockResolvedValue(1);
    const triage: jest.SpyInstance = jest
      .spyOn(InsightTriage, "enqueueInsightTriage")
      .mockResolvedValue({});
    const fixRouting: jest.SpyInstance = jest
      .spyOn(InsightFixRouting, "routeInsightFix")
      .mockResolvedValue({});
    const sweepLane: jest.SpyInstance = jest
      .spyOn(TelemetryAiRouting, "sweepLane")
      .mockResolvedValue({
        problemsRead: 0,
        investigationsStarted: 0,
        fixesStarted: 0,
        waiting: 0,
        waitingForVerdict: 0,
      });

    const project: Project = exceptionsProject({ enableAiInsights: true });

    await InsightScanner.scanProjectForInsights(project);

    expect(updateOneById).toHaveBeenCalledWith({
      id: insight.id,
      data: { status: AIInsightStatus.ActionRequired },
      props: { isRoot: true },
    });
    expect(triage).not.toHaveBeenCalled();
    expect(fixRouting).not.toHaveBeenCalled();
    // The lane's own look, on this very look.
    expect(sweepLane).toHaveBeenCalledWith({
      project,
      lane: TelemetryAiLane.Exception,
      now: QUARTER_PAST,
    });
  });

  test("its switch off: a new exception is triaged by AI Insights, as it always was", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(QUARTER_PAST);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([fakeDetector({ candidates: [makeCandidate()] })]);
    const insight: AIInsight = exceptionInsight();
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [insight] }));
    jest.spyOn(AIInsightService, "updateOneById").mockResolvedValue(1);
    const triage: jest.SpyInstance = jest
      .spyOn(InsightTriage, "enqueueInsightTriage")
      .mockResolvedValue({});
    const sweepLane: jest.SpyInstance = jest.spyOn(
      TelemetryAiRouting,
      "sweepLane",
    );

    await InsightScanner.scanProjectForInsights(
      exceptionsProject({
        enableAiInsights: true,
        enableExceptionInsights: false,
        enableAutomaticExceptionRemediation: false,
      }),
    );

    expect(triage).toHaveBeenCalledWith({ insight });
    expect(sweepLane).not.toHaveBeenCalled();
  });

  test("AI Insights' re-triage and re-fix sweeps leave exceptions alone while the lane handles them, and sweep them while it does not", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(QUARTER_PAST);
    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue([fakeDetector({ candidates: [] })]);
    jest.spyOn(InsightDetectors, "getTelemetryAiDetectors").mockReturnValue([]);
    jest.spyOn(TelemetryAiRouting, "sweepLane").mockResolvedValue({
      problemsRead: 0,
      investigationsStarted: 0,
      fixesStarted: 0,
      waiting: 0,
      waitingForVerdict: 0,
    });

    const sweptTypes: (project: Project) => Promise<Array<string>> = async (
      project: Project,
    ): Promise<Array<string>> => {
      const findBy: jest.SpyInstance = jest
        .spyOn(AIInsightService, "findBy")
        .mockResolvedValue([]);

      await InsightScanner.scanProjectForInsights(project);

      const queries: Array<Record<string, unknown>> = findBy.mock.calls
        .map((call: Array<unknown>): Record<string, unknown> => {
          return (call[0] as { query: Record<string, unknown> }).query;
        })
        .filter((query: Record<string, unknown>): boolean => {
          return query["status"] === AIInsightStatus.ActionRequired;
        });

      findBy.mockRestore();

      expect(queries).toHaveLength(2);

      return queries.map((query: Record<string, unknown>): string => {
        return JSON.stringify(query["insightType"]);
      });
    };

    for (const excluded of await sweptTypes(
      exceptionsProject({ enableAiInsights: true }),
    )) {
      expect(excluded).toContain(AIInsightType.NewException);
      expect(excluded).toContain(AIInsightType.ExceptionSpike);
      expect(excluded).toContain(AIInsightType.ExceptionMissingStackTrace);
    }

    /*
     * With insights on and Exceptions PR fixing off, untriaged sweep excludes
     * them (Exceptions lane triages them) while fix re-sweep leaves them for
     * AI Insights' explicit opt-in switch.
     */
    const [untriagedExcluded, unroutedFixExcluded] = await sweptTypes(
      exceptionsProject({
        enableAiInsights: true,
        enableExceptionInsights: true,
        enableAutomaticExceptionRemediation: false,
      }),
    );
    expect(untriagedExcluded).toContain(AIInsightType.NewException);
    expect(unroutedFixExcluded).not.toContain(
      `"${AIInsightType.NewException}"`,
    );
    expect(unroutedFixExcluded).toContain(
      AIInsightType.ExceptionMissingStackTrace,
    );

    for (const excluded of await sweptTypes(
      exceptionsProject({
        enableAiInsights: true,
        enableExceptionInsights: false,
        enableAutomaticExceptionRemediation: false,
      }),
    )) {
      expect(excluded).not.toContain(`"${AIInsightType.NewException}"`);
      expect(excluded).not.toContain(`"${AIInsightType.ExceptionSpike}"`);
      // The lane's own kind stays the lane's, switch or not.
      expect(excluded).toContain(AIInsightType.ExceptionMissingStackTrace);
      expect(excluded).toContain(AIInsightType.ProfileHotspot);
    }
  });
});

describe("InsightScanner - DeployRegression scan-time routing", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("newly detected DeployRegression routes deterministically at scan time and flips to FixOpened when an auto revert PR is queued", async () => {
    const project: Project = Object.assign(fakeProject(), {
      enableAi: true,
      enableAiInsights: true,
      enableInsightFixTasks: true,
    });
    const deployInsight: AIInsight = Object.assign(fakeInsight(), {
      insightType: AIInsightType.DeployRegression,
      serviceName: "checkout",
    });
    const revertRunId: ObjectID = ObjectID.generate();

    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(InsightDetectors, "getAllDetectors").mockReturnValue([
      fakeDetector({
        insightType: AIInsightType.DeployRegression,
        candidates: [
          makeCandidate({ insightType: AIInsightType.DeployRegression }),
        ],
      }),
    ]);
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [deployInsight] }));
    const routeFix: jest.SpyInstance = jest
      .spyOn(InsightFixRouting, "routeInsightFix")
      .mockResolvedValue({ fixAiRunId: revertRunId });
    const updateOneById: jest.SpyInstance = jest
      .spyOn(AIInsightService, "updateOneById")
      .mockResolvedValue(1);
    jest.spyOn(InsightTriage, "enqueueInsightTriage").mockResolvedValue({});

    await InsightScanner.scanProjectForInsights(project);

    expect(routeFix).toHaveBeenCalledWith({
      insight: deployInsight,
      project,
    });
    expect(updateOneById).toHaveBeenCalledWith({
      id: deployInsight.id,
      data: {
        status: AIInsightStatus.FixOpened,
        fixAiRunId: revertRunId,
      },
      props: { isRoot: true },
    });
  });

  test("DeployRegression stays ActionRequired when only a K8s rollback or one-click revert is proposed, and is skipped in code-fault resweep", async () => {
    const project: Project = Object.assign(fakeProject(), {
      enableAi: true,
      enableAiInsights: true,
      enableInsightFixTasks: false,
    });
    const strandedCodeFaultDeploy: AIInsight = Object.assign(fakeInsight(), {
      insightType: AIInsightType.DeployRegression,
      status: AIInsightStatus.ActionRequired,
    });
    const freshDeploy: AIInsight = Object.assign(fakeInsight(), {
      insightType: AIInsightType.DeployRegression,
    });

    /*
     * 1st findBy: Detected stranded -> []
     * 2nd findBy: untriaged -> []
     * 3rd findBy: unrouted code-faults -> [strandedCodeFaultDeploy] (must be skipped!)
     */
    jest
      .spyOn(AIInsightService, "findBy")
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([strandedCodeFaultDeploy]);
    jest.spyOn(InsightDetectors, "getAllDetectors").mockReturnValue([
      fakeDetector({
        insightType: AIInsightType.DeployRegression,
        candidates: [
          makeCandidate({ insightType: AIInsightType.DeployRegression }),
        ],
      }),
    ]);
    jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue(emptyUpsertResult({ created: [freshDeploy] }));
    const routeFix: jest.SpyInstance = jest
      .spyOn(InsightFixRouting, "routeInsightFix")
      .mockResolvedValue({ rollbackSuggestionId: ObjectID.generate() });
    const updateOneById: jest.SpyInstance = jest
      .spyOn(AIInsightService, "updateOneById")
      .mockResolvedValue(1);
    jest.spyOn(InsightTriage, "enqueueInsightTriage").mockResolvedValue({});

    await InsightScanner.scanProjectForInsights(project);

    // Only called ONCE for freshDeploy — never for strandedCodeFaultDeploy.
    expect(routeFix).toHaveBeenCalledTimes(1);
    expect(routeFix).toHaveBeenCalledWith({
      insight: freshDeploy,
      project,
    });
    expect(updateOneById).toHaveBeenCalledWith({
      id: freshDeploy.id,
      data: { status: AIInsightStatus.ActionRequired },
      props: { isRoot: true },
    });
  });
});
