import InsightScanner, {
  INSIGHT_SCAN_CONCURRENCY,
  INSIGHT_SCAN_PAGE_SIZE,
  INSIGHT_SCAN_START_RESERVE_IN_MS,
  INSIGHT_SCAN_TIME_LIMIT_IN_MS,
} from "../../../../../Server/Utils/AI/SRE/Insights/InsightScanner";
import InsightScanSchedule, {
  InsightProjectScanLease,
} from "../../../../../Server/Utils/AI/SRE/Insights/InsightScanSchedule";
import InsightDetectors from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/Index";
import DataDriftDetector, {
  DATA_DRIFT_LOOK,
} from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/DataDriftDetector";
import { METRIC_DRIFT_LOOK } from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/MetricDriftDetector";
import {
  InsightCandidate,
  InsightDetector,
  InsightScanContext,
} from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import MetricService from "../../../../../Server/Services/MetricService";
import TelemetryAiRouting from "../../../../../Server/Utils/AI/TelemetryAi/TelemetryAiRouting";
import JobDeadline from "../../../../../Server/Utils/JobDeadline";
import Project from "../../../../../Models/DatabaseModels/Project";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import { TelemetryAiLane } from "../../../../../Types/AI/TelemetryAi";
import OneUptimeDate from "../../../../../Types/Date";
import ObjectID from "../../../../../Types/ObjectID";
import InsightScanCacheFake from "./InsightScanCacheFake";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * THE SCAN GOES ROUND EVERY PROJECT, HOWEVER MANY THERE ARE.
 *
 * It used to walk every project one after another from the top of the list
 * on every run, with no deadline: on a large server a run went on for hours
 * past its time limit, the next runs started beside it from the same top,
 * the last projects were reached late or never, and a lane's hourly look -
 * read off the clock when a project's turn came - ran only for the projects
 * reached in the first minutes of the hour. Now a run scans a few projects
 * at a time, starts none once its deadline is near, the next run carries on
 * after the last project it started, and each project's hourly and daily
 * looks are claimed on its own first scan of the period.
 */

const MINUTE: number = 60 * 1000;

let nowMs: number = 0;
let cache: InsightScanCacheFake;

function projectAt(
  index: number,
  overrides: Record<string, unknown> = {},
): Project {
  const id: string = `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`;

  return {
    _id: id,
    id: new ObjectID(id),
    enableAiInsights: true,
    enableInsightFixTasks: false,
    enableAi: true,
    ...overrides,
  } as unknown as Project;
}

function projectsList(
  count: number,
  overrides: Record<string, unknown> = {},
): Array<Project> {
  const projects: Array<Project> = [];

  for (let index: number = 1; index <= count; index++) {
    projects.push(projectAt(index, overrides));
  }

  return projects;
}

/*
 * The projects table, read a page at a time in id order, as
 * listProjectsToScan reads it: `projects` are in id order.
 */
function serveProjects(projects: Array<Project>): jest.SpyInstance {
  return jest
    .spyOn(InsightScanner, "listProjectsToScan")
    .mockImplementation(
      async (data: {
        afterId: ObjectID | null;
        limit: number;
      }): Promise<Array<Project>> => {
        const after: string = data.afterId ? data.afterId.toString() : "";
        const start: number = projects.findIndex(
          (project: Project): boolean => {
            return project.id!.toString() > after;
          },
        );

        return start === -1 ? [] : projects.slice(start, start + data.limit);
      },
    );
}

// A run's deadline: its time limit from now, as RunCron hands it.
function runDeadline(): JobDeadline {
  return new JobDeadline({
    endsAt: new Date(nowMs + INSIGHT_SCAN_TIME_LIMIT_IN_MS),
  });
}

function idsOf(calls: Array<Array<unknown>>): Array<string> {
  return calls.map((call: Array<unknown>): string => {
    return (call[0] as Project).id!.toString();
  });
}

beforeEach(() => {
  nowMs = Date.parse("2026-10-24T09:05:59.000Z");
  cache = new InsightScanCacheFake(() => {
    return nowMs;
  });
  cache.install();

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(nowMs);
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a run starts no project once its deadline is near", () => {
  test("it stops with the reserve left, and the next run carries on after the last project it started - round to the top", async () => {
    const projects: Array<Project> = projectsList(40);
    serveProjects(projects);

    // Each scan takes a minute: a run starts about twelve of them.
    const scan: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockImplementation(async (): Promise<void> => {
        nowMs += MINUTE;
      });

    const runs: Array<Array<string>> = [];
    let startedSoFar: number = 0;

    for (let run: number = 0; run < 5; run++) {
      const runStart: number = nowMs;
      const deadline: JobDeadline = runDeadline();

      await InsightScanner.scanAllProjects(deadline);

      const started: Array<string> = idsOf(scan.mock.calls).slice(startedSoFar);
      startedSoFar = scan.mock.calls.length;
      runs.push(started);

      // Every project it started began with at least the reserve left.
      expect(started.length).toBeGreaterThan(0);
      expect(started.length).toBeLessThan(projects.length);

      // The next run, a tick later.
      nowMs = Math.max(nowMs, runStart + 15 * MINUTE);
    }

    // The runs one after another: the list in order, round and round, each project once a round.
    const expected: Array<string> = [];

    for (let index: number = 0; expected.length < startedSoFar; index++) {
      expected.push(projects[index % projects.length]!.id!.toString());
    }

    expect(runs.flat()).toEqual(expected);
  });

  test("no project starts with less than the reserve left of the time limit", async () => {
    serveProjects(projectsList(200));
    const runStart: number = nowMs;
    const startedAt: Array<number> = [];

    /*
     * Twenty seconds a scan, the clock moved once the scan is under way: a
     * scan started beside it does not move the clock between this one's
     * check of its deadline and its start.
     */
    jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockImplementation(async (): Promise<void> => {
        startedAt.push(nowMs);
        await new Promise<void>((resolve: () => void): void => {
          setTimeout(resolve, 0);
        });
        nowMs += 20 * 1000;
      });

    await InsightScanner.scanAllProjects(runDeadline());

    const lastStart: number =
      runStart +
      INSIGHT_SCAN_TIME_LIMIT_IN_MS -
      INSIGHT_SCAN_START_RESERVE_IN_MS;

    expect(startedAt.length).toBeGreaterThan(0);

    for (const at of startedAt) {
      expect(at).toBeLessThanOrEqual(lastStart);
    }

    // And it went on starting projects until then: the reserve, not sooner.
    expect(Math.max(...startedAt)).toBeGreaterThan(lastStart - 20 * 1000 * 2);
  });

  test("a deadline that passed starts nothing, and leaves the cursor where it was", async () => {
    const projects: Array<Project> = projectsList(10);
    serveProjects(projects);
    await InsightScanSchedule.saveCursor(projects[3]!.id!);

    const scan: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    const deadline: JobDeadline = runDeadline();
    deadline.end();

    await InsightScanner.scanAllProjects(deadline);

    expect(scan).not.toHaveBeenCalled();
    expect((await InsightScanSchedule.readCursor())?.toString()).toBe(
      projects[3]!.id!.toString(),
    );
  });

  test("a deadline that passes mid-run (the run lost its lock) stops it at the next project", async () => {
    serveProjects(projectsList(50));
    const deadline: JobDeadline = runDeadline();
    let scans: number = 0;

    jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockImplementation(async (): Promise<void> => {
        scans++;

        if (scans === 7) {
          deadline.end();
        }
      });

    await InsightScanner.scanAllProjects(deadline);

    // The seventh, and the few already started beside it - no more.
    expect(scans).toBeGreaterThanOrEqual(7);
    expect(scans).toBeLessThan(7 + INSIGHT_SCAN_CONCURRENCY);
  });
});

describe("a run goes round every project once", () => {
  test("from after where the last run stopped to the end, then from the top up to the project it stopped at - scanned then, not again", async () => {
    const projects: Array<Project> = projectsList(25);
    serveProjects(projects);
    await InsightScanSchedule.saveCursor(projects[9]!.id!);

    const scan: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await InsightScanner.scanAllProjects(runDeadline());

    expect(idsOf(scan.mock.calls)).toEqual(
      [...projects.slice(10), ...projects.slice(0, 9)].map(
        (project: Project): string => {
          return project.id!.toString();
        },
      ),
    );

    // It went round: the next run starts from the top.
    await expect(InsightScanSchedule.readCursor()).resolves.toBeNull();
  });

  test("a cursor whose project is gone still goes round every project", async () => {
    const projects: Array<Project> = projectsList(12);
    serveProjects(projects);

    // An id after every project's: the last project in id order, since deleted.
    await InsightScanSchedule.saveCursor(
      new ObjectID("ffffffff-ffff-4fff-bfff-ffffffffffff"),
    );

    const scan: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await InsightScanner.scanAllProjects(runDeadline());

    expect(idsOf(scan.mock.calls)).toEqual(
      projects.map((project: Project): string => {
        return project.id!.toString();
      }),
    );
  });

  test("over several pages, each page's projects in order", async () => {
    const projects: Array<Project> = projectsList(
      INSIGHT_SCAN_PAGE_SIZE * 2 + 17,
    );
    const listing: jest.SpyInstance = serveProjects(projects);

    const scan: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await InsightScanner.scanAllProjects(runDeadline());

    expect(idsOf(scan.mock.calls)).toEqual(
      projects.map((project: Project): string => {
        return project.id!.toString();
      }),
    );
    expect(listing).toHaveBeenCalledTimes(3);
    expect(listing.mock.calls[1]![0]).toEqual({
      afterId: projects[INSIGHT_SCAN_PAGE_SIZE - 1]!.id,
      limit: INSIGHT_SCAN_PAGE_SIZE,
    });
  });

  test("projects with every switch off are passed over, not scanned", async () => {
    const projects: Array<Project> = [
      projectAt(1),
      projectAt(2, { enableAiInsights: false }),
      projectAt(3, {
        enableAiInsights: false,
        enableAutomaticLogRemediation: true,
      }),
    ];
    serveProjects(projects);

    const scan: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await InsightScanner.scanAllProjects(runDeadline());

    expect(idsOf(scan.mock.calls)).toEqual([
      projects[0]!.id!.toString(),
      projects[2]!.id!.toString(),
    ]);
  });

  test("a listing that fails mid-run keeps the cursor where the run got", async () => {
    const projects: Array<Project> = projectsList(INSIGHT_SCAN_PAGE_SIZE + 30);
    let pages: number = 0;

    jest
      .spyOn(InsightScanner, "listProjectsToScan")
      .mockImplementation(async (): Promise<Array<Project>> => {
        pages++;

        if (pages > 1) {
          throw new Error("db down");
        }

        return projects.slice(0, INSIGHT_SCAN_PAGE_SIZE);
      });
    jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await expect(
      InsightScanner.scanAllProjects(runDeadline()),
    ).resolves.toBeUndefined();

    expect((await InsightScanSchedule.readCursor())?.toString()).toBe(
      projects[INSIGHT_SCAN_PAGE_SIZE - 1]!.id!.toString(),
    );
  });

  test("never more than INSIGHT_SCAN_CONCURRENCY projects at once", async () => {
    serveProjects(projectsList(37));
    let running: number = 0;
    let mostAtOnce: number = 0;

    jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockImplementation(async (): Promise<void> => {
        running++;
        mostAtOnce = Math.max(mostAtOnce, running);
        await new Promise<void>((resolve: () => void): void => {
          setTimeout(resolve, 0);
        });
        running--;
      });

    await InsightScanner.scanAllProjects(runDeadline());

    expect(mostAtOnce).toBe(INSIGHT_SCAN_CONCURRENCY);
  });

  test("without Valkey it scans every project from the top, as it did before", async () => {
    cache.isDown = true;
    const projects: Array<Project> = projectsList(12);
    serveProjects(projects);

    const scan: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await expect(
      InsightScanner.scanAllProjects(runDeadline()),
    ).resolves.toBeUndefined();

    expect(scan).toHaveBeenCalledTimes(12);
  });
});

describe("one scan of a project at a time", () => {
  test("a project another scan holds is left to it", async () => {
    const projects: Array<Project> = projectsList(4);
    serveProjects(projects);

    const held: InsightProjectScanLease =
      await InsightScanSchedule.takeProjectScan(projects[1]!.id!);
    expect(held.isTaken).toBe(true);

    const scan: jest.SpyInstance = jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockResolvedValue(undefined);

    await InsightScanner.scanAllProjects(runDeadline());

    expect(idsOf(scan.mock.calls)).toEqual([
      projects[0]!.id!.toString(),
      projects[2]!.id!.toString(),
      projects[3]!.id!.toString(),
    ]);

    // The run did not give back a lease it did not take.
    expect(
      (await InsightScanSchedule.takeProjectScan(projects[1]!.id!)).isTaken,
    ).toBe(false);
  });

  test("a scan that fails still gives its project back", async () => {
    const projects: Array<Project> = projectsList(2);
    serveProjects(projects);

    jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockRejectedValue(new Error("clickhouse down"));

    await expect(
      InsightScanner.scanAllProjects(runDeadline()),
    ).resolves.toBeUndefined();

    for (const project of projects) {
      expect(
        (await InsightScanSchedule.takeProjectScan(project.id!)).isTaken,
      ).toBe(true);
    }
  });

  test("a run that starts while the last one's scan of a project still goes leaves that project to it", async () => {
    const projects: Array<Project> = projectsList(3);
    serveProjects(projects);

    let finishSlowScan: () => void = (): void => {};
    const slowScan: Promise<void> = new Promise<void>(
      (resolve: () => void): void => {
        finishSlowScan = resolve;
      },
    );
    const scannedBy: Array<{ run: number; projectId: string }> = [];
    let run: number = 1;

    jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockImplementation(async (project: Project): Promise<void> => {
        scannedBy.push({ run, projectId: project.id!.toString() });

        if (
          run === 1 &&
          project.id!.toString() === projects[0]!.id!.toString()
        ) {
          await slowScan;
        }
      });

    // The first run's scan of the first project goes on past its run's end.
    const firstRun: Promise<void> =
      InsightScanner.scanAllProjects(runDeadline());
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 0);
    });

    run = 2;
    await InsightScanner.scanAllProjects(runDeadline());

    finishSlowScan();
    await firstRun;

    expect(
      scannedBy.filter((entry: { run: number; projectId: string }): boolean => {
        return entry.projectId === projects[0]!.id!.toString();
      }),
    ).toEqual([{ run: 1, projectId: projects[0]!.id!.toString() }]);
    expect(
      scannedBy
        .filter((entry: { run: number }): boolean => {
          return entry.run === 2;
        })
        .map((entry: { projectId: string }): string => {
          return entry.projectId;
        }),
    ).toEqual([projects[1]!.id!.toString(), projects[2]!.id!.toString()]);
  });
});

describe("a project's hourly and daily looks run on its own first scan of the period", () => {
  const profileDetections: Array<{ projectId: string; at: number }> = [];
  const dataDriftDetections: Array<{ projectId: string; at: number }> = [];
  const metricDriftDetections: Array<{ projectId: string; at: number }> = [];
  const everyScanDetections: Array<{ projectId: string; at: number }> = [];

  // Each scan's work, in virtual time.
  let scanTookMs: number = 0;

  function recordingDetector(
    insightType: AIInsightType,
    into: Array<{ projectId: string; at: number }>,
    extra: Partial<InsightDetector> = {},
  ): InsightDetector {
    return {
      insightType: insightType,
      ...extra,
      detect: async (
        context: InsightScanContext,
      ): Promise<Array<InsightCandidate>> => {
        into.push({
          projectId: context.projectId.toString(),
          at: context.now.getTime(),
        });
        return [];
      },
    };
  }

  beforeEach(() => {
    profileDetections.length = 0;
    dataDriftDetections.length = 0;
    metricDriftDetections.length = 0;
    everyScanDetections.length = 0;
    scanTookMs = 0;

    // Nothing stranded: the self-heal sweeps read nothing.
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);

    const everyScan: InsightDetector = {
      insightType: AIInsightType.NewException,
      detect: async (
        context: InsightScanContext,
      ): Promise<Array<InsightCandidate>> => {
        everyScanDetections.push({
          projectId: context.projectId.toString(),
          at: context.now.getTime(),
        });
        nowMs += scanTookMs;
        return [];
      },
    };

    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockImplementation((): Array<InsightDetector> => {
        return [
          everyScan,
          recordingDetector(AIInsightType.MetricDrift, metricDriftDetections, {
            look: METRIC_DRIFT_LOOK,
          }),
          recordingDetector(AIInsightType.DataDrift, dataDriftDetections, {
            look: DATA_DRIFT_LOOK,
          }),
        ];
      });

    jest
      .spyOn(InsightDetectors, "getTelemetryAiDetectors")
      .mockImplementation((lane: TelemetryAiLane): Array<InsightDetector> => {
        return lane === TelemetryAiLane.Profile
          ? [recordingDetector(AIInsightType.ProfileHotspot, profileDetections)]
          : [];
      });
  });

  function profilesProject(index: number): Project {
    return projectAt(index, { enableAutomaticProfileRemediation: true });
  }

  test("a project reached late in the hour still gets its hourly look - and only once that hour", async () => {
    const sweepLane: jest.SpyInstance = jest
      .spyOn(TelemetryAiRouting, "sweepLane")
      .mockResolvedValue({
        problemsRead: 0,
        investigationsStarted: 0,
        fixesStarted: 0,
        waiting: 0,
        waitingForVerdict: 0,
      });
    const project: Project = profilesProject(1);

    // The run started on the hour's first tick, but reached the project at 09:47.
    nowMs = Date.parse("2026-10-24T09:47:00.000Z");
    await InsightScanner.scanProjectForInsights(
      project,
      new Date("2026-10-24T09:05:59.000Z"),
    );

    nowMs = Date.parse("2026-10-24T09:52:00.000Z");
    await InsightScanner.scanProjectForInsights(project);

    expect(
      profileDetections.map((entry: { at: number }): number => {
        return entry.at;
      }),
    ).toEqual([Date.parse("2026-10-24T09:47:00.000Z")]);
    expect(sweepLane).toHaveBeenCalledTimes(1);
    expect(sweepLane).toHaveBeenCalledWith({
      project,
      lane: TelemetryAiLane.Profile,
      now: new Date("2026-10-24T09:47:00.000Z"),
    });

    // Its next hour's first scan, at whatever minute.
    nowMs = Date.parse("2026-10-24T10:21:00.000Z");
    await InsightScanner.scanProjectForInsights(project);

    expect(profileDetections).toHaveLength(2);
    expect(sweepLane).toHaveBeenCalledTimes(2);

    // AI Insights' own detectors ran on every scan.
    expect(everyScanDetections).toHaveLength(3);
  });

  test("the real Data Drift detector reads whenever the scan runs it - at 06:31 as at 06:05", async () => {
    const executeQuery: jest.SpyInstance = jest
      .spyOn(MetricService, "executeQuery")
      .mockResolvedValue({
        json: async () => {
          return { data: [] };
        },
      } as never);

    await new DataDriftDetector().detect({
      projectId: ObjectID.generate(),
      now: new Date("2026-10-24T06:31:00.000Z"),
    });

    expect(executeQuery).toHaveBeenCalledTimes(1);
  });

  test("10,000 projects: each scanned at least once an hour, each hourly look once an hour, Metric Drift and Data Drift once a day", async () => {
    const PROJECTS: number = 10_000;
    const RUNS: number = 13;

    jest.spyOn(TelemetryAiRouting, "sweepLane").mockResolvedValue({
      problemsRead: 0,
      investigationsStarted: 0,
      fixesStarted: 0,
      waiting: 0,
      waitingForVerdict: 0,
    });

    const projects: Array<Project> = [];

    for (let index: number = 1; index <= PROJECTS; index++) {
      projects.push(profilesProject(index));
    }

    serveProjects(projects);

    // No project is scanned twice at once.
    const scanProject: typeof InsightScanner.scanProjectForInsights =
      InsightScanner.scanProjectForInsights.bind(InsightScanner);
    const inFlight: Set<string> = new Set<string>();
    let overlaps: number = 0;

    jest
      .spyOn(InsightScanner, "scanProjectForInsights")
      .mockImplementation(
        async (
          project: Project,
          tickStartedAt?: Date | undefined,
        ): Promise<void> => {
          const id: string = project.id!.toString();

          if (inFlight.has(id)) {
            overlaps++;
          }

          inFlight.add(id);

          try {
            await scanProject(project, tickStartedAt);
          } finally {
            inFlight.delete(id);
          }
        },
      );

    // A second a project, INSIGHT_SCAN_CONCURRENCY at a time.
    scanTookMs = 1000 / INSIGHT_SCAN_CONCURRENCY;

    // The staggered tick: 05:05:59 UTC, then every 15 minutes - across 06:00.
    const firstRunAt: number = Date.parse("2026-10-24T05:05:59.000Z");
    nowMs = firstRunAt;

    for (let run: number = 0; run < RUNS; run++) {
      const runAt: number = firstRunAt + run * 15 * MINUTE;
      nowMs = Math.max(nowMs, runAt);

      await InsightScanner.scanAllProjects(runDeadline());

      // Every run ends inside its time limit, before the next tick.
      expect(nowMs).toBeLessThan(runAt + INSIGHT_SCAN_TIME_LIMIT_IN_MS);
    }

    const lastRunEndedAt: number = nowMs;

    expect(overlaps).toBe(0);

    const scansOf: Map<string, Array<number>> = new Map<
      string,
      Array<number>
    >();

    for (const entry of everyScanDetections) {
      const scans: Array<number> = scansOf.get(entry.projectId) || [];
      scans.push(entry.at);
      scansOf.set(entry.projectId, scans);
    }

    expect(scansOf.size).toBe(PROJECTS);

    for (const scans of scansOf.values()) {
      // Reached within the first hour, then at least once an hour.
      expect(scans[0]! - firstRunAt).toBeLessThan(60 * MINUTE);

      for (let index: number = 1; index < scans.length; index++) {
        expect(scans[index]! - scans[index - 1]!).toBeLessThanOrEqual(
          60 * MINUTE,
        );
      }

      expect(lastRunEndedAt - scans[scans.length - 1]!).toBeLessThan(
        60 * MINUTE,
      );
    }

    // Each project's hourly look ran in every UTC hour it was scanned in - once.
    const hourOf: (at: number) => number = (at: number): number => {
      return Math.floor(at / (60 * MINUTE));
    };

    const looksOf: Map<string, Array<number>> = new Map<
      string,
      Array<number>
    >();

    for (const entry of profileDetections) {
      const looks: Array<number> = looksOf.get(entry.projectId) || [];
      looks.push(hourOf(entry.at));
      looksOf.set(entry.projectId, looks);
    }

    for (const [projectId, scans] of scansOf) {
      const scannedHours: Array<number> = Array.from(
        new Set<number>(scans.map(hourOf)),
      );

      expect(looksOf.get(projectId)).toEqual(scannedHours);
    }

    /*
     * Metric Drift: once for each project, on its first scan from 05:00 UTC -
     * its first scan of the simulation, reached at whatever minute.
     */
    const metricDriftOf: Map<string, Array<number>> = new Map<
      string,
      Array<number>
    >();

    for (const entry of metricDriftDetections) {
      const drifts: Array<number> = metricDriftOf.get(entry.projectId) || [];
      drifts.push(entry.at);
      metricDriftOf.set(entry.projectId, drifts);
    }

    for (const [projectId, scans] of scansOf) {
      expect(metricDriftOf.get(projectId)).toEqual([scans[0]]);
    }

    // Some projects were reached after the hour's first fifteen minutes.
    expect(
      Array.from(scansOf.values()).some((scans: Array<number>): boolean => {
        return scans[0]! - firstRunAt > 15 * MINUTE;
      }),
    ).toBe(true);

    // Data Drift: once for each project, on its first scan from 06:00 UTC.
    const sixOClock: number = Date.parse("2026-10-24T06:00:00.000Z");
    const driftOf: Map<string, Array<number>> = new Map<
      string,
      Array<number>
    >();

    for (const entry of dataDriftDetections) {
      const drifts: Array<number> = driftOf.get(entry.projectId) || [];
      drifts.push(entry.at);
      driftOf.set(entry.projectId, drifts);
    }

    for (const [projectId, scans] of scansOf) {
      const firstFromSix: number | undefined = scans.find(
        (at: number): boolean => {
          return at >= sixOClock;
        },
      );

      const drifts: Array<number> = (driftOf.get(projectId) || []).filter(
        (at: number): boolean => {
          return at >= sixOClock;
        },
      );

      expect(drifts).toEqual([firstFromSix]);
    }
  }, 300_000);
});
