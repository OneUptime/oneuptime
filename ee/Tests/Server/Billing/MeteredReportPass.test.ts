import ObjectID from "Common/Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The daily metered usage report is a pass over every project that its
 * hourly runs carry on until it is done (ee/Server/Billing/MeteredReportPass,
 * #12340). It used to be one run of a daily job, stopped at five minutes and
 * started again the next day at the lowest project id, so most projects were
 * never reported. These tests drive the pass with a fake clock over a fake
 * fleet: every project is reported exactly once, each run carries on where
 * the last one stopped, and a new pass starts only once the last is done.
 * Only the projects with something to report are visited: the others are
 * passed over, each once, and never handed to the report.
 */

const mockCache: Map<string, { value: string; expiresInSeconds?: number }> =
  new Map();
const mockCacheState: { isDown: boolean } = { isDown: false };

jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: {
      getString: async (
        namespace: string,
        key: string,
      ): Promise<string | null> => {
        if (mockCacheState.isDown) {
          throw new Error("Cache is not connected");
        }

        return mockCache.get(`${namespace}-${key}`)?.value ?? null;
      },
      setString: async (
        namespace: string,
        key: string,
        value: string,
        options?: { expiresInSeconds?: number },
      ): Promise<void> => {
        if (mockCacheState.isDown) {
          throw new Error("Cache is not connected");
        }

        mockCache.set(`${namespace}-${key}`, {
          value: value,
          ...(options?.expiresInSeconds !== undefined
            ? { expiresInSeconds: options.expiresInSeconds }
            : {}),
        });
      },
    },
  };
});

const mockFindBy: jest.Mock = jest.fn();
const mockCountBy: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      findBy: (...args: Array<unknown>): unknown => {
        return mockFindBy(...args);
      },
      countBy: (...args: Array<unknown>): unknown => {
        return mockCountBy(...args);
      },
    },
  };
});

/*
 * The usage of a project that may not incur charges is waived in one
 * statement. Faked, so the services its staging reads are never loaded.
 */
const mockWaive: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/TelemetryUsageBillingService", () => {
  return {
    __esModule: true,
    default: {
      waiveUnreportedUsageBilling: (...args: Array<unknown>): unknown => {
        return mockWaive(...args);
      },
    },
  };
});

const mockLoggerWarn: jest.Mock = jest.fn();
const mockLoggerError: jest.Mock = jest.fn();

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: (...args: Array<unknown>): void => {
        mockLoggerWarn(...args);
      },
      error: (...args: Array<unknown>): void => {
        mockLoggerError(...args);
      },
    },
  };
});

import MeteredReportPass, {
  METERED_REPORT_JOB_TIMEOUT_MS,
  METERED_REPORT_PAGE_SIZE,
  METERED_REPORT_RUN_BUDGET_MS,
  MeteredReportPassRunSummary,
  MeteredReportPassState,
  MeteredReportPassStore,
  ValkeyMeteredReportPassStore,
  countMeteredReportProjectsLeft,
  getMeteredReportProjectQuery,
  getPassDay,
  isNewPassDue,
  parsePassState,
  readMeteredReportProjectPage,
  reportMeteredPlansOfProject,
  serializePassState,
} from "../../../Server/Billing/MeteredReportPass";
import ServerMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/ServerMeteredPlan";
import TelemetryMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan";
import type { MeteredReportAuthorization } from "Common/Server/Types/Billing/MeteredReportAuthorization";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import { SubscriptionStatusUtil } from "Common/Types/Billing/SubscriptionStatus";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import { getJestSpyOn } from "Common/Tests/Spy";

// Project ids in Postgres's uuid order (byte order: the lowercase text order).
function makeProjectIds(count: number): Array<string> {
  const ids: Array<string> = [];

  for (let index: number = 0; index < count; index++) {
    // Scattered, as random UUIDs are, and still distinct (the last group).
    const scattered: number = Math.imul(index + 1, 2654435761) >>> 0;

    ids.push(
      `${scattered.toString(16).padStart(8, "0")}-0000-4000-8000-${index
        .toString(16)
        .padStart(12, "0")}`,
    );
  }

  return ids.sort();
}

// The first index whose id sorts after `afterId`.
function indexAfter(ids: Array<string>, afterId: string | null): number {
  if (afterId === null) {
    return 0;
  }

  let low: number = 0;
  let high: number = ids.length;

  while (low < high) {
    const middle: number = (low + high) >>> 1;

    if (ids[middle]! <= afterId) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }

  return low;
}

class FakeFleet {
  public readonly ids: Array<string>;
  public pageReads: number = 0;
  public failPageRead: ((readNumber: number) => boolean) | null = null;

  public constructor(projectCount: number) {
    this.ids = makeProjectIds(projectCount);
  }

  public readProjectPage = async (data: {
    afterProjectId: string | null;
    limit: number;
  }): Promise<Array<ObjectID>> => {
    this.pageReads++;

    if (this.failPageRead && this.failPageRead(this.pageReads)) {
      throw new Error("The database could not be reached");
    }

    const start: number = indexAfter(this.ids, data.afterProjectId);

    return this.ids
      .slice(start, start + data.limit)
      .map((id: string): ObjectID => {
        return new ObjectID(id);
      });
  };

  public countProjectsLeft = async (
    afterProjectId: string | null,
  ): Promise<number> => {
    return this.ids.length - indexAfter(this.ids, afterProjectId);
  };
}

class FakeClock {
  private time: number;

  public constructor(at: string) {
    this.time = new Date(at).getTime();
  }

  public now = (): Date => {
    return new Date(this.time);
  };

  public set(at: string): void {
    this.time = new Date(at).getTime();
  }

  public advance(ms: number): void {
    this.time += ms;
  }
}

// Kept as Valkey keeps it: as text, so every run reads back what was written.
class MemoryStore implements MeteredReportPassStore {
  public kept: string | null = null;
  public writes: number = 0;
  public failReads: boolean = false;
  public failWrite: ((writeNumber: number) => boolean) | null = null;
  public written: Array<MeteredReportPassState> = [];

  public read = async (): Promise<MeteredReportPassState | null> => {
    if (this.failReads) {
      throw new Error("Cache is not connected");
    }

    return parsePassState(this.kept);
  };

  public write = async (state: MeteredReportPassState): Promise<void> => {
    this.writes++;

    if (this.failWrite && this.failWrite(this.writes)) {
      throw new Error("Cache is not connected");
    }

    this.kept = serializePassState(state);
    this.written.push(parsePassState(this.kept)!);
  };

  public get state(): MeteredReportPassState | null {
    return parsePassState(this.kept);
  }
}

// Lets the run's other workers go on, as a real report's awaits do.
const settle: () => Promise<void> = (): Promise<void> => {
  return new Promise<void>((resolve: () => void) => {
    setImmediate(resolve);
  });
};

const MS_PER_PROJECT: number = 600;

// A paying project's telemetry billing cutoff.
const CUTOFF: Date = new Date("2026-09-09T00:00:00.000Z");

describe("MeteredReportPass", () => {
  /*
   * The project's payment setup as the real PayAsYouGoBillingService reads
   * it, with its two reads stubbed: may the project incur usage charges,
   * and from when is its telemetry billed. Everything about when a check is
   * reused is the service's own.
   */
  let canUse: jest.SpyInstance;
  let billingStart: jest.SpyInstance;
  const waive: jest.Mock = mockWaive;

  beforeEach(() => {
    mockCache.clear();
    mockCacheState.isDown = false;
    mockFindBy.mockReset();
    mockCountBy.mockReset();
    mockLoggerWarn.mockClear();
    mockLoggerError.mockClear();
    MeteredReportPass.resetProjectsLeftForTests();
    canUse = getJestSpyOn(
      PayAsYouGoBillingService,
      "canUsePayAsYouGo",
    ).mockResolvedValue(true);
    billingStart = getJestSpyOn(
      PayAsYouGoBillingService,
      "getTelemetryBillingStartDate",
    ).mockResolvedValue(CUTOFF);
    waive.mockReset();
    waive.mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("over a fleet of 10,000 projects, with a fake clock", () => {
    let fleet: FakeFleet;
    let clock: FakeClock;
    let store: MemoryStore;
    let timesReported: Map<string, number>;
    let reportedByRun: Array<Array<string>>;

    beforeEach(() => {
      fleet = new FakeFleet(10_000);
      clock = new FakeClock("2026-12-03T09:01:00.000Z");
      store = new MemoryStore();
      timesReported = new Map();
      reportedByRun = [];
    });

    // One run of the job at `at`: each project takes 0.6 s of its time.
    const runAt: (
      at: string,
      options?: { runBudgetMs?: number; concurrency?: number },
    ) => Promise<MeteredReportPassRunSummary> = async (
      at: string,
      options?: { runBudgetMs?: number; concurrency?: number },
    ): Promise<MeteredReportPassRunSummary> => {
      clock.set(at);

      const reported: Array<string> = [];
      reportedByRun.push(reported);

      return MeteredReportPass.run({
        store: store,
        readProjectPage: fleet.readProjectPage,
        countProjectsLeft: fleet.countProjectsLeft,
        reportProject: async (data: {
          projectId: ObjectID;
        }): Promise<boolean> => {
          clock.advance(MS_PER_PROJECT);
          await settle();

          const id: string = data.projectId.toString();
          reported.push(id);
          timesReported.set(id, (timesReported.get(id) || 0) + 1);

          return true;
        },
        mustStop: (): boolean => {
          return false;
        },
        concurrency: options?.concurrency ?? 5,
        now: clock.now,
        ...(options?.runBudgetMs !== undefined
          ? { runBudgetMs: options.runBudgetMs }
          : {}),
      });
    };

    const expectEveryProjectReportedOnce: () => void = (): void => {
      expect(timesReported.size).toBe(fleet.ids.length);

      for (const id of fleet.ids) {
        expect(timesReported.get(id)).toBe(1);
      }
    };

    test("three runs report every project exactly once, each carrying on where the last one stopped", async () => {
      // 45 minutes a run at 0.6 s a project: 4,500 projects a run.
      expect(METERED_REPORT_RUN_BUDGET_MS / MS_PER_PROJECT).toBe(4500);

      const first: MeteredReportPassRunSummary = await runAt(
        "2026-12-03T09:01:00.000Z",
      );

      expect(first).toEqual({
        outcome: "stopped",
        passStartedAt: new Date("2026-12-03T09:01:00.000Z"),
        startedNewPass: true,
        projectsReported: 4500,
        projectsPassedOver: 0,
      });
      expect(store.state).toEqual({
        startedAt: new Date("2026-12-03T09:01:00.000Z"),
        afterProjectId: fleet.ids[4499],
        completedAt: null,
        projectsReported: 4500,
      });
      expect(MeteredReportPass.readProjectsLeftForTests()).toBe(5500);

      const second: MeteredReportPassRunSummary = await runAt(
        "2026-12-03T10:01:00.000Z",
      );

      expect(second).toEqual({
        outcome: "stopped",
        passStartedAt: new Date("2026-12-03T09:01:00.000Z"),
        startedNewPass: false,
        projectsReported: 4500,
        projectsPassedOver: 0,
      });
      expect(MeteredReportPass.readProjectsLeftForTests()).toBe(1000);

      const third: MeteredReportPassRunSummary = await runAt(
        "2026-12-03T11:01:00.000Z",
      );

      expect(third).toEqual({
        outcome: "pass-finished",
        passStartedAt: new Date("2026-12-03T09:01:00.000Z"),
        startedNewPass: false,
        projectsReported: 1000,
        projectsPassedOver: 0,
      });
      expect(MeteredReportPass.readProjectsLeftForTests()).toBe(0);
      expect(store.state).toEqual({
        startedAt: new Date("2026-12-03T09:01:00.000Z"),
        afterProjectId: fleet.ids[9999],
        // 1,000 projects of 0.6 s after 11:01.
        completedAt: new Date("2026-12-03T11:11:00.000Z"),
        projectsReported: 10_000,
      });

      expectEveryProjectReportedOnce();

      // Each run picked up at the project right after the last one's.
      expect([...reportedByRun[0]!].sort()).toEqual(fleet.ids.slice(0, 4500));
      expect([...reportedByRun[1]!].sort()).toEqual(
        fleet.ids.slice(4500, 9000),
      );
      expect([...reportedByRun[2]!].sort()).toEqual(fleet.ids.slice(9000));
    });

    test("a new pass starts on the next pass day once the last is done, and not before", async () => {
      await runAt("2026-12-03T09:01:00.000Z");
      await runAt("2026-12-03T10:01:00.000Z");
      await runAt("2026-12-03T11:01:00.000Z");
      expectEveryProjectReportedOnce();

      const pageReadsWhenDone: number = fleet.pageReads;

      // Later on the same pass day, and before 08:00 UTC the next day.
      for (const at of [
        "2026-12-03T12:01:00.000Z",
        "2026-12-03T23:01:00.000Z",
        "2026-12-04T07:01:00.000Z",
      ]) {
        expect(await runAt(at)).toEqual({
          outcome: "nothing-due",
          passStartedAt: new Date("2026-12-03T09:01:00.000Z"),
          startedNewPass: false,
          projectsReported: 0,
          projectsPassedOver: 0,
        });
      }

      // Nothing was read for them, not even a page.
      expect(fleet.pageReads).toBe(pageReadsWhenDone);
      expect(MeteredReportPass.readProjectsLeftForTests()).toBe(0);

      const nextDay: MeteredReportPassRunSummary = await runAt(
        "2026-12-04T08:01:00.000Z",
      );

      expect(nextDay.startedNewPass).toBe(true);
      expect(nextDay.passStartedAt).toEqual(
        new Date("2026-12-04T08:01:00.000Z"),
      );
      expect(nextDay.projectsReported).toBe(4500);
      expect([...reportedByRun[6]!].sort()).toEqual(fleet.ids.slice(0, 4500));
    });

    test("a pass longer than a day is carried on past the day's end, never started again", async () => {
      // 1,000 projects a run, every six hours: ten runs, two and a half days.
      const runBudgetMs: number = 1000 * MS_PER_PROJECT;
      const summaries: Array<MeteredReportPassRunSummary> = [];

      for (let run: number = 0; run < 10; run++) {
        summaries.push(
          await runAt(
            new Date(
              new Date("2026-12-03T09:01:00.000Z").getTime() +
                run * 6 * 60 * 60 * 1000,
            ).toISOString(),
            { runBudgetMs },
          ),
        );
      }

      /*
       * The tenth run's time ran out with the last project: it still found
       * the pass done, rather than leaving that to the next run.
       */
      expect(
        summaries.map((summary: MeteredReportPassRunSummary): string => {
          return summary.outcome;
        }),
      ).toEqual([...Array(9).fill("stopped"), "pass-finished"]);
      expect(
        summaries.filter((summary: MeteredReportPassRunSummary): boolean => {
          return summary.startedNewPass;
        }),
      ).toHaveLength(1);

      // The run at 09:01 on the 4th, a pass day later, carried the pass on.
      expect(summaries[4]!.startedNewPass).toBe(false);
      expect([...reportedByRun[4]!].sort()).toEqual(
        fleet.ids.slice(4000, 5000),
      );

      expectEveryProjectReportedOnce();

      // Done on the 5th, its start two pass days back: the next run starts one.
      const next: MeteredReportPassRunSummary = await runAt(
        "2026-12-05T21:01:00.000Z",
        { runBudgetMs },
      );

      expect(next.startedNewPass).toBe(true);
      expect([...reportedByRun[10]!].sort()).toEqual(fleet.ids.slice(0, 1000));
    });

    test("projects finishing out of order with five in flight are still each reported once", async () => {
      // Some projects take far longer than others to report.
      const slowEvery: number = 7;
      let started: number = 0;

      const runOutOfOrder: (
        at: string,
      ) => Promise<MeteredReportPassRunSummary> = async (
        at: string,
      ): Promise<MeteredReportPassRunSummary> => {
        clock.set(at);

        return MeteredReportPass.run({
          store: store,
          readProjectPage: fleet.readProjectPage,
          reportProject: async (data: {
            projectId: ObjectID;
          }): Promise<boolean> => {
            clock.advance(MS_PER_PROJECT);

            const ticks: number = started++ % slowEvery === 0 ? 25 : 1;

            for (let tick: number = 0; tick < ticks; tick++) {
              await settle();
            }

            const id: string = data.projectId.toString();
            timesReported.set(id, (timesReported.get(id) || 0) + 1);

            return true;
          },
          mustStop: (): boolean => {
            return false;
          },
          concurrency: 5,
          now: clock.now,
        });
      };

      expect((await runOutOfOrder("2026-12-03T09:01:00.000Z")).outcome).toBe(
        "stopped",
      );
      expect((await runOutOfOrder("2026-12-03T10:01:00.000Z")).outcome).toBe(
        "stopped",
      );
      expect((await runOutOfOrder("2026-12-03T11:01:00.000Z")).outcome).toBe(
        "pass-finished",
      );

      expectEveryProjectReportedOnce();
    });

    test("saves how far it got as it goes, not only at the end of the run", async () => {
      await runAt("2026-12-03T09:01:00.000Z");

      const cursors: Array<number> = store.written.map(
        (state: MeteredReportPassState): number => {
          return indexAfter(fleet.ids, state.afterProjectId);
        },
      );

      expect(cursors[0]).toBe(0);
      expect(cursors[cursors.length - 1]).toBe(4500);

      /*
       * A save about every 15 s of the run: every 25 projects at 0.6 s each,
       * give or take the five in flight. A run that dies loses no more.
       */
      for (let index: number = 1; index < cursors.length; index++) {
        expect(cursors[index]!).toBeGreaterThanOrEqual(cursors[index - 1]!);
        expect(cursors[index]! - cursors[index - 1]!).toBeLessThanOrEqual(30);
      }

      // And a save, wherever it fell, is never past a project not yet done.
      for (const state of store.written) {
        expect(state.projectsReported).toBe(
          indexAfter(fleet.ids, state.afterProjectId),
        );
      }
    });
  });

  describe("projects with nothing to report (#12340)", () => {
    let fleet: FakeFleet;
    let clock: FakeClock;
    let store: MemoryStore;
    let timesReported: Map<string, number>;
    let pagesAsked: Array<Array<string>>;

    // One project in ten has something to report.
    const hasSomethingToReport: (id: string) => boolean = (
      id: string,
    ): boolean => {
      return fleet.ids.indexOf(id) % 10 === 0;
    };

    beforeEach(() => {
      fleet = new FakeFleet(10_000);
      clock = new FakeClock("2026-12-03T09:01:00.000Z");
      store = new MemoryStore();
      timesReported = new Map();
      pagesAsked = [];
    });

    const select: (
      page: Array<ObjectID>,
    ) => Promise<ReadonlySet<string>> = async (
      page: Array<ObjectID>,
    ): Promise<ReadonlySet<string>> => {
      const ids: Array<string> = page.map((projectId: ObjectID): string => {
        return projectId.toString();
      });
      pagesAsked.push(ids);

      return new Set(ids.filter(hasSomethingToReport));
    };

    const runAt: (
      at: string,
      options?: {
        runBudgetMs?: number;
        concurrency?: number;
        selectProjectsToVisit?: (
          page: Array<ObjectID>,
        ) => Promise<ReadonlySet<string>>;
      },
    ) => Promise<MeteredReportPassRunSummary> = async (
      at: string,
      options?: {
        runBudgetMs?: number;
        concurrency?: number;
        selectProjectsToVisit?: (
          page: Array<ObjectID>,
        ) => Promise<ReadonlySet<string>>;
      },
    ): Promise<MeteredReportPassRunSummary> => {
      clock.set(at);

      return MeteredReportPass.run({
        store: store,
        readProjectPage: fleet.readProjectPage,
        reportProject: async (data: {
          projectId: ObjectID;
        }): Promise<boolean> => {
          clock.advance(MS_PER_PROJECT);
          await settle();

          const id: string = data.projectId.toString();
          timesReported.set(id, (timesReported.get(id) || 0) + 1);

          return true;
        },
        selectProjectsToVisit: options?.selectProjectsToVisit ?? select,
        mustStop: (): boolean => {
          return false;
        },
        concurrency: options?.concurrency ?? 5,
        now: clock.now,
        ...(options?.runBudgetMs !== undefined
          ? { runBudgetMs: options.runBudgetMs }
          : {}),
      });
    };

    const visitedIds: () => Array<string> = (): Array<string> => {
      return Array.from(timesReported.keys()).sort();
    };

    test("one run visits each of the 1,000 with something to report once, passes over the other 9,000, and finishes the pass", async () => {
      const summary: MeteredReportPassRunSummary = await runAt(
        "2026-12-03T09:01:00.000Z",
      );

      expect(summary).toEqual({
        outcome: "pass-finished",
        passStartedAt: new Date("2026-12-03T09:01:00.000Z"),
        startedNewPass: true,
        projectsReported: 1000,
        projectsPassedOver: 9000,
      });

      expect(visitedIds()).toEqual(fleet.ids.filter(hasSomethingToReport));
      for (const count of timesReported.values()) {
        expect(count).toBe(1);
      }

      expect(store.state).toEqual({
        startedAt: new Date("2026-12-03T09:01:00.000Z"),
        afterProjectId: fleet.ids[9999],
        // 1,000 projects of 0.6 s: ten minutes.
        completedAt: new Date("2026-12-03T09:11:00.000Z"),
        projectsReported: 1000,
      });
    });

    test("asks once a page, with the page's projects in id order, and hands none it passed over to the report", async () => {
      await runAt("2026-12-03T09:01:00.000Z");

      expect(pagesAsked).toHaveLength(10_000 / METERED_REPORT_PAGE_SIZE);
      expect(pagesAsked.flat()).toEqual(fleet.ids);

      for (const page of pagesAsked) {
        expect(page).toHaveLength(METERED_REPORT_PAGE_SIZE);
      }

      for (const id of timesReported.keys()) {
        expect(hasSomethingToReport(id)).toBe(true);
      }
    });

    test("a page with nothing to report is passed over whole, and the pass moves on", async () => {
      const firstOfSecondPage: string = fleet.ids[METERED_REPORT_PAGE_SIZE]!;

      const summary: MeteredReportPassRunSummary = await runAt(
        "2026-12-03T09:01:00.000Z",
        {
          selectProjectsToVisit: async (
            page: Array<ObjectID>,
          ): Promise<ReadonlySet<string>> => {
            return new Set(
              page
                .map((projectId: ObjectID): string => {
                  return projectId.toString();
                })
                .filter((id: string): boolean => {
                  return id === firstOfSecondPage;
                }),
            );
          },
        },
      );

      expect(summary.outcome).toBe("pass-finished");
      expect(summary.projectsReported).toBe(1);
      expect(summary.projectsPassedOver).toBe(9999);
      expect(visitedIds()).toEqual([firstOfSecondPage]);
      expect(store.state!.afterProjectId).toBe(fleet.ids[9999]);
    });

    test("a run out of time leaves the rest of the page to the next, which visits none twice and passes over none twice", async () => {
      // Three projects' time, one at a time: the projects at 0, 10 and 20.
      const first: MeteredReportPassRunSummary = await runAt(
        "2026-12-03T09:01:00.000Z",
        { runBudgetMs: 3 * MS_PER_PROJECT, concurrency: 1 },
      );

      expect(first).toEqual({
        outcome: "stopped",
        passStartedAt: new Date("2026-12-03T09:01:00.000Z"),
        startedNewPass: true,
        projectsReported: 3,
        // 1 to 9, 11 to 19 and 21 to 29: up to the next one to visit.
        projectsPassedOver: 27,
      });
      expect(visitedIds()).toEqual([
        fleet.ids[0],
        fleet.ids[10],
        fleet.ids[20],
      ]);
      expect(store.state!.afterProjectId).toBe(fleet.ids[29]);

      const second: MeteredReportPassRunSummary = await runAt(
        "2026-12-03T10:01:00.000Z",
      );

      expect(second.outcome).toBe("pass-finished");
      expect(second.projectsReported).toBe(997);
      expect(first.projectsPassedOver + second.projectsPassedOver).toBe(9000);
      expect(visitedIds()).toEqual(fleet.ids.filter(hasSomethingToReport));
      for (const count of timesReported.values()) {
        expect(count).toBe(1);
      }
      expect(store.state!.projectsReported).toBe(1000);
    });

    test("a selection that fails visits its page whole, warned of, and the next page is asked again", async () => {
      let asked: number = 0;

      await runAt("2026-12-03T09:01:00.000Z", {
        selectProjectsToVisit: async (
          page: Array<ObjectID>,
        ): Promise<ReadonlySet<string>> => {
          asked++;

          if (asked === 1) {
            throw new Error("Connection terminated");
          }

          return select(page);
        },
      });

      // The first page whole, then one in ten of the rest.
      expect(timesReported.size).toBe(
        METERED_REPORT_PAGE_SIZE +
          fleet.ids.slice(METERED_REPORT_PAGE_SIZE).filter(hasSomethingToReport)
            .length,
      );
      expect(asked).toBe(10_000 / METERED_REPORT_PAGE_SIZE);
      expect(mockLoggerWarn).toHaveBeenCalledWith(
        "MeteredPlan:ReportTelemetryMeteredPlan: could not read which projects of the page have something to report, so every one of them is visited.",
      );
    });

    test("a selection naming its projects in upper case still has them visited", async () => {
      await runAt("2026-12-03T09:01:00.000Z", {
        selectProjectsToVisit: async (
          page: Array<ObjectID>,
        ): Promise<ReadonlySet<string>> => {
          const selected: ReadonlySet<string> = await select(page);

          return new Set(
            Array.from(selected).map((id: string): string => {
              return id.toUpperCase();
            }),
          );
        },
      });

      expect(visitedIds()).toEqual(fleet.ids.filter(hasSomethingToReport));
    });
  });

  describe("a run that is made to stop", () => {
    const PLANS: Array<string> = ["Logs", "Active Monitoring", "Traces"];

    test("leaves the project in flight to the next run, which reports it from its first plan", async () => {
      const fleet: FakeFleet = new FakeFleet(20);
      const clock: FakeClock = new FakeClock("2026-12-03T09:01:00.000Z");
      const store: MemoryStore = new MemoryStore();
      const reports: Array<string> = [];
      const stop: { afterReports: number | null } = { afterReports: 14 };

      const plans: Array<ServerMeteredPlan> = PLANS.map(
        (productType: string): ServerMeteredPlan => {
          return {
            getProductType: (): string => {
              return productType;
            },
            reportQuantityToBillingProvider: async (
              projectId: ObjectID,
            ): Promise<void> => {
              reports.push(`${projectId.toString()}:${productType}`);
            },
          } as unknown as ServerMeteredPlan;
        },
      );

      const run: () => Promise<MeteredReportPassRunSummary> =
        (): Promise<MeteredReportPassRunSummary> => {
          // The deadline passes, or the lock is lost, after 14 plans.
          const mustStop: () => boolean = (): boolean => {
            return stop.afterReports !== null && reports.length >= 14;
          };

          return MeteredReportPass.run({
            store: store,
            readProjectPage: fleet.readProjectPage,
            reportProject: (data: {
              projectId: ObjectID;
              shouldStop: () => boolean;
            }): Promise<boolean> => {
              return reportMeteredPlansOfProject({
                projectId: data.projectId,
                plans: plans,
                shouldStop: data.shouldStop,
              });
            },
            mustStop: mustStop,
            concurrency: 1,
            now: clock.now,
          });
        };

      const first: MeteredReportPassRunSummary = await run();

      // Four projects of three plans, and two plans of the fifth.
      expect(first.outcome).toBe("stopped");
      expect(first.projectsReported).toBe(4);
      expect(reports).toHaveLength(14);
      expect(store.state!.afterProjectId).toBe(fleet.ids[3]);

      stop.afterReports = null;
      clock.set("2026-12-03T10:01:00.000Z");

      const second: MeteredReportPassRunSummary = await run();

      expect(second.outcome).toBe("pass-finished");
      expect(second.projectsReported).toBe(16);

      const count: (projectIndex: number, productType: string) => number = (
        projectIndex: number,
        productType: string,
      ): number => {
        return reports.filter((report: string): boolean => {
          return report === `${fleet.ids[projectIndex]}:${productType}`;
        }).length;
      };

      // The fifth project again from its first plan; every other once.
      expect(count(4, "Logs")).toBe(2);
      expect(count(4, "Active Monitoring")).toBe(2);
      expect(count(4, "Traces")).toBe(1);

      for (let index: number = 0; index < 20; index++) {
        if (index === 4) {
          continue;
        }

        for (const productType of PLANS) {
          expect(count(index, productType)).toBe(1);
        }
      }

      // The second run began with the fifth project, from its first plan.
      expect(reports[14]).toBe(`${fleet.ids[4]}:Logs`);
    });

    test("only moves past the projects done in order: one still in flight keeps the ones after it", async () => {
      const fleet: FakeFleet = new FakeFleet(10);
      const clock: FakeClock = new FakeClock("2026-12-03T09:01:00.000Z");
      const store: MemoryStore = new MemoryStore();
      const timesReported: Map<string, number> = new Map();
      const state: { isStopped: boolean; finishSlow: (() => void) | null } = {
        isStopped: false,
        finishSlow: null,
      };

      const firstRun: MeteredReportPassRunSummary = await MeteredReportPass.run(
        {
          store: store,
          readProjectPage: fleet.readProjectPage,
          reportProject: async (data: {
            projectId: ObjectID;
            shouldStop: () => boolean;
          }): Promise<boolean> => {
            const id: string = data.projectId.toString();

            if (id === fleet.ids[1]) {
              // The second project is slow, and is stopped before its next plan.
              await new Promise<void>((resolve: () => void) => {
                state.finishSlow = resolve;
              });

              return !data.shouldStop();
            }

            await settle();
            timesReported.set(id, (timesReported.get(id) || 0) + 1);

            if (id === fleet.ids[5]) {
              // The run is made to stop while the second is still going.
              state.isStopped = true;
              state.finishSlow!();
            }

            return true;
          },
          mustStop: (): boolean => {
            return state.isStopped;
          },
          concurrency: 3,
          now: clock.now,
        },
      );

      expect(firstRun.outcome).toBe("stopped");
      // Only the first project is behind the pass: the second was not done.
      expect(store.state!.afterProjectId).toBe(fleet.ids[0]);

      clock.set("2026-12-03T10:01:00.000Z");

      const secondRun: MeteredReportPassRunSummary =
        await MeteredReportPass.run({
          store: store,
          readProjectPage: fleet.readProjectPage,
          reportProject: async (data: {
            projectId: ObjectID;
          }): Promise<boolean> => {
            const id: string = data.projectId.toString();
            timesReported.set(id, (timesReported.get(id) || 0) + 1);
            return true;
          },
          mustStop: (): boolean => {
            return false;
          },
          concurrency: 3,
          now: clock.now,
        });

      expect(secondRun.outcome).toBe("pass-finished");

      // None skipped: the ones done out of order are reported again.
      for (const id of fleet.ids) {
        expect(timesReported.get(id)).toBeGreaterThanOrEqual(1);
      }

      expect(timesReported.get(fleet.ids[0]!)).toBe(1);
      expect(timesReported.get(fleet.ids[1]!)).toBe(1);
    });
  });

  describe("when something fails", () => {
    test("a project that throws is logged and does not hold the pass on it", async () => {
      const fleet: FakeFleet = new FakeFleet(5);
      const store: MemoryStore = new MemoryStore();
      const reported: Array<string> = [];

      const summary: MeteredReportPassRunSummary = await MeteredReportPass.run({
        store: store,
        readProjectPage: fleet.readProjectPage,
        reportProject: async (data: {
          projectId: ObjectID;
        }): Promise<boolean> => {
          if (data.projectId.toString() === fleet.ids[2]) {
            throw new Error("could not read the project");
          }

          reported.push(data.projectId.toString());
          return true;
        },
        mustStop: (): boolean => {
          return false;
        },
        concurrency: 1,
      });

      expect(summary.outcome).toBe("pass-finished");
      expect(reported).toHaveLength(4);
      expect(String(mockLoggerError.mock.calls[0]![0])).toContain(
        fleet.ids[2]!,
      );
    });

    test("where the pass is cannot be read: the run reports nothing", async () => {
      const fleet: FakeFleet = new FakeFleet(5);
      const store: MemoryStore = new MemoryStore();
      store.failReads = true;
      const reportProject: jest.Mock = jest.fn();

      const summary: MeteredReportPassRunSummary = await MeteredReportPass.run({
        store: store,
        readProjectPage: fleet.readProjectPage,
        reportProject: reportProject as never,
        mustStop: (): boolean => {
          return false;
        },
        concurrency: 1,
      });

      expect(summary).toEqual({
        outcome: "pass-unreadable",
        passStartedAt: null,
        startedNewPass: false,
        projectsReported: 0,
        projectsPassedOver: 0,
      });
      expect(fleet.pageReads).toBe(0);
      expect(reportProject).not.toHaveBeenCalled();
      expect(store.writes).toBe(0);
    });

    test("a save that does not land: the run goes on, and the next run carries on from the last save that did", async () => {
      const fleet: FakeFleet = new FakeFleet(1000);
      const clock: FakeClock = new FakeClock("2026-12-03T09:01:00.000Z");
      const store: MemoryStore = new MemoryStore();
      const timesReported: Map<string, number> = new Map();

      // Every save after the fifth fails.
      store.failWrite = (writeNumber: number): boolean => {
        return writeNumber > 5;
      };

      const run: (
        runBudgetMs: number,
      ) => Promise<MeteredReportPassRunSummary> = (
        runBudgetMs: number,
      ): Promise<MeteredReportPassRunSummary> => {
        return MeteredReportPass.run({
          store: store,
          readProjectPage: fleet.readProjectPage,
          reportProject: async (data: {
            projectId: ObjectID;
          }): Promise<boolean> => {
            clock.advance(MS_PER_PROJECT);
            const id: string = data.projectId.toString();
            timesReported.set(id, (timesReported.get(id) || 0) + 1);
            return true;
          },
          mustStop: (): boolean => {
            return false;
          },
          concurrency: 1,
          now: clock.now,
          runBudgetMs: runBudgetMs,
        });
      };

      const first: MeteredReportPassRunSummary = await run(
        500 * MS_PER_PROJECT,
      );

      expect(first.outcome).toBe("stopped");
      expect(first.projectsReported).toBe(500);
      expect(mockLoggerWarn).toHaveBeenCalled();

      // The last save that landed: the pass's start, then four every 25.
      const lastSaved: MeteredReportPassState = store.state!;
      expect(lastSaved.afterProjectId).toBe(fleet.ids[99]);

      store.failWrite = null;
      clock.set("2026-12-03T10:01:00.000Z");

      const second: MeteredReportPassRunSummary = await run(
        METERED_REPORT_RUN_BUDGET_MS,
      );

      expect(second.outcome).toBe("pass-finished");
      expect(second.startedNewPass).toBe(false);

      // Projects 101 to 500 again, and none skipped.
      for (let index: number = 0; index < fleet.ids.length; index++) {
        expect(timesReported.get(fleet.ids[index]!)).toBe(
          index >= 100 && index < 500 ? 2 : 1,
        );
      }
    });

    test("a page that cannot be read ends the run, keeping how far it got", async () => {
      const fleet: FakeFleet = new FakeFleet(1200);
      const store: MemoryStore = new MemoryStore();
      const timesReported: Map<string, number> = new Map();

      fleet.failPageRead = (readNumber: number): boolean => {
        return readNumber === 3;
      };

      const run: () => Promise<MeteredReportPassRunSummary> =
        (): Promise<MeteredReportPassRunSummary> => {
          return MeteredReportPass.run({
            store: store,
            readProjectPage: fleet.readProjectPage,
            reportProject: async (data: {
              projectId: ObjectID;
            }): Promise<boolean> => {
              const id: string = data.projectId.toString();
              timesReported.set(id, (timesReported.get(id) || 0) + 1);
              return true;
            },
            mustStop: (): boolean => {
              return false;
            },
            concurrency: 2,
          });
        };

      await expect(run()).rejects.toThrow("The database could not be reached");
      expect(store.state!.afterProjectId).toBe(
        fleet.ids[2 * METERED_REPORT_PAGE_SIZE - 1],
      );

      const second: MeteredReportPassRunSummary = await run();

      expect(second.outcome).toBe("pass-finished");
      expect(second.projectsReported).toBe(200);

      for (const id of fleet.ids) {
        expect(timesReported.get(id)).toBe(1);
      }
    });
  });

  describe("on a development server", () => {
    test("a new pass starts as soon as the last one is done", async () => {
      const fleet: FakeFleet = new FakeFleet(3);
      const store: MemoryStore = new MemoryStore();
      const clock: FakeClock = new FakeClock("2026-12-03T09:00:00.000Z");
      const reported: Array<string> = [];

      const run: () => Promise<MeteredReportPassRunSummary> =
        (): Promise<MeteredReportPassRunSummary> => {
          clock.advance(5 * 60 * 1000);

          return MeteredReportPass.run({
            store: store,
            readProjectPage: fleet.readProjectPage,
            reportProject: async (data: {
              projectId: ObjectID;
            }): Promise<boolean> => {
              reported.push(data.projectId.toString());
              return true;
            },
            mustStop: (): boolean => {
              return false;
            },
            concurrency: 1,
            now: clock.now,
            startPassWhenDone: true,
          });
        };

      expect((await run()).outcome).toBe("pass-finished");
      expect((await run()).startedNewPass).toBe(true);
      expect(reported).toEqual([...fleet.ids, ...fleet.ids]);
    });
  });

  describe("pass days", () => {
    test("begin at 08:00 UTC, the hour of the daily jobs", () => {
      expect(getPassDay(new Date("2026-12-03T07:59:59.999Z"))).toBe(
        "2026-12-02",
      );
      expect(getPassDay(new Date("2026-12-03T08:00:00.000Z"))).toBe(
        "2026-12-03",
      );
      expect(getPassDay(new Date("2026-12-04T07:59:59.999Z"))).toBe(
        "2026-12-03",
      );
      expect(getPassDay(new Date("2027-01-01T03:00:00.000Z"))).toBe(
        "2026-12-31",
      );
    });

    test("a new pass is due only once the last is done, on a later pass day", () => {
      const startedAt: Date = new Date("2026-12-03T09:01:00.000Z");
      const done: MeteredReportPassState = {
        startedAt: startedAt,
        afterProjectId: "x",
        completedAt: new Date("2026-12-03T11:00:00.000Z"),
        projectsReported: 3,
      };

      expect(
        isNewPassDue({
          previous: done,
          now: new Date("2026-12-04T07:59:00.000Z"),
        }),
      ).toBe(false);
      expect(
        isNewPassDue({
          previous: done,
          now: new Date("2026-12-04T08:01:00.000Z"),
        }),
      ).toBe(true);
      expect(
        isNewPassDue({
          previous: { ...done, completedAt: null },
          now: new Date("2026-12-09T08:01:00.000Z"),
        }),
      ).toBe(false);
      expect(
        isNewPassDue({
          previous: done,
          now: new Date("2026-12-03T12:00:00.000Z"),
          startPassWhenDone: true,
        }),
      ).toBe(true);
    });
  });

  describe("the kept pass", () => {
    test("reads back what was written", () => {
      const state: MeteredReportPassState = {
        startedAt: new Date("2026-12-03T09:01:00.000Z"),
        afterProjectId: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        completedAt: null,
        projectsReported: 42,
      };

      expect(parsePassState(serializePassState(state))).toEqual(state);
      expect(
        parsePassState(
          serializePassState({
            ...state,
            completedAt: new Date("2026-12-03T10:00:00.000Z"),
          }),
        )!.completedAt,
      ).toEqual(new Date("2026-12-03T10:00:00.000Z"));
    });

    test("anything that is not a pass reads as none", () => {
      for (const value of [
        null,
        "",
        "not json",
        "[]",
        "42",
        "null",
        JSON.stringify({ afterProjectId: "x" }),
        JSON.stringify({ startedAt: "not a date" }),
      ]) {
        expect(parsePassState(value)).toBeNull();
      }

      expect(
        parsePassState(
          JSON.stringify({
            startedAt: "2026-12-03T09:01:00.000Z",
            afterProjectId: 7,
            completedAt: "garbage",
            projectsReported: -3,
          }),
        ),
      ).toEqual({
        startedAt: new Date("2026-12-03T09:01:00.000Z"),
        afterProjectId: null,
        completedAt: null,
        projectsReported: 0,
      });
    });

    test("is kept in Valkey for a month, and a kept value that is not a pass is warned of and started over", async () => {
      expect(await ValkeyMeteredReportPassStore.read()).toBeNull();

      const state: MeteredReportPassState = {
        startedAt: new Date("2026-12-03T09:01:00.000Z"),
        afterProjectId: null,
        completedAt: null,
        projectsReported: 0,
      };

      await ValkeyMeteredReportPassStore.write(state);

      expect(mockCache.get("billing-metered-report-pass-v1")).toEqual({
        value: serializePassState(state),
        expiresInSeconds: 30 * 24 * 60 * 60,
      });
      expect(await ValkeyMeteredReportPassStore.read()).toEqual(state);

      mockCache.set("billing-metered-report-pass-v1", { value: "{oops" });

      expect(await ValkeyMeteredReportPassStore.read()).toBeNull();
      expect(mockLoggerWarn).toHaveBeenCalledTimes(1);
    });

    test("Valkey that cannot be reached is not mistaken for no pass", async () => {
      mockCacheState.isDown = true;

      await expect(ValkeyMeteredReportPassStore.read()).rejects.toThrow(
        "Cache is not connected",
      );
    });
  });

  describe("the projects it reads", () => {
    const getSql: (operator: unknown) => string = (
      operator: unknown,
    ): string => {
      return (operator as { getSql: (alias: string) => string }).getSql(
        "column",
      );
    };

    const getParameters: (operator: unknown) => Array<unknown> = (
      operator: unknown,
    ): Array<unknown> => {
      return Object.values(
        (operator as { objectLiteralParameters: Record<string, unknown> })
          .objectLiteralParameters || {},
      );
    };

    test("are the projects with a plan and active subscriptions, after the cursor", () => {
      const query: Record<string, unknown> = getMeteredReportProjectQuery(
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
      ) as Record<string, unknown>;

      expect(getSql(query["paymentProviderPlanId"])).toBe(
        "(column IS NOT NULL)",
      );

      for (const status of [
        "paymentProviderSubscriptionStatus",
        "paymentProviderMeteredSubscriptionStatus",
      ]) {
        // Active, trialing, past due, or no subscription at all.
        expect(getSql(query[status])).toContain("column IS NULL");
        expect(getParameters(query[status]).sort()).toEqual(
          [...SubscriptionStatusUtil.getActiveSubscriptionStatuses()].sort(),
        );
      }

      expect(getSql(query["_id"])).toContain("column >");
      expect(getParameters(query["_id"])).toEqual([
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
      ]);

      // The first page has no cursor.
      expect(getMeteredReportProjectQuery(null)).not.toHaveProperty("_id");
    });

    test("are read a page at a time in id order, ids only", async () => {
      const first: ObjectID = new ObjectID(
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
      );

      mockFindBy.mockResolvedValue([{ id: first }, { id: null }]);

      await expect(
        readMeteredReportProjectPage({ afterProjectId: null, limit: 500 }),
      ).resolves.toEqual([first]);

      expect(mockFindBy).toHaveBeenCalledWith(
        expect.objectContaining({
          select: { _id: true },
          sort: { _id: "ASC" },
          limit: 500,
          skip: 0,
          props: { isRoot: true, ignoreHooks: true },
        }),
      );
    });

    test("are counted, for the projects left in the pass", async () => {
      mockCountBy.mockResolvedValue({
        toNumber: (): number => {
          return 1234;
        },
      });

      await expect(
        countMeteredReportProjectsLeft("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"),
      ).resolves.toBe(1234);
      expect(
        Object.keys(
          (mockCountBy.mock.calls[0]![0] as { query: Record<string, unknown> })
            .query,
        ),
      ).toContain("_id");
    });
  });

  describe("one project's plans", () => {
    const makePlans: (
      productTypes: Array<string>,
      calls: Array<{ productType: string; options: unknown }>,
      failing?: string,
    ) => Array<ServerMeteredPlan> = (
      productTypes: Array<string>,
      calls: Array<{ productType: string; options: unknown }>,
      failing?: string,
    ): Array<ServerMeteredPlan> => {
      return productTypes.map((productType: string): ServerMeteredPlan => {
        return {
          getProductType: (): string => {
            return productType;
          },
          reportQuantityToBillingProvider: async (
            _projectId: ObjectID,
            options: unknown,
          ): Promise<void> => {
            calls.push({ productType, options });

            if (productType === failing) {
              throw new Error(`${productType} report failed`);
            }
          },
        } as unknown as ServerMeteredPlan;
      });
    };

    const PROJECT: ObjectID = new ObjectID(
      "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
    );

    test("are reported in order, each handed the project's payment check and the run's write pacing", async () => {
      const calls: Array<{ productType: string; options: unknown }> = [];
      const beforeUsageWrite: () => Promise<void> =
        async (): Promise<void> => {};

      await expect(
        reportMeteredPlansOfProject({
          projectId: PROJECT,
          plans: makePlans(["Logs", "Metrics", "Traces"], calls),
          shouldStop: (): boolean => {
            return false;
          },
          beforeUsageWrite,
        }),
      ).resolves.toBe(true);

      const authorization: unknown = (
        calls[0]!.options as { authorization: unknown }
      ).authorization;

      expect(calls).toEqual([
        { productType: "Logs", options: { authorization, beforeUsageWrite } },
        {
          productType: "Metrics",
          options: { authorization, beforeUsageWrite },
        },
        {
          productType: "Traces",
          options: { authorization, beforeUsageWrite },
        },
      ]);
      expect(authorization).toEqual({
        projectId: PROJECT.toString(),
        decidedAt: expect.any(Number),
        liveAuthorization: expect.objectContaining({
          projectId: PROJECT.toString(),
        }),
        telemetryBillingStartsAt: CUTOFF,
      });
    });

    test("share one check of the project's payment setup and its billing cutoff (#12351)", async () => {
      const calls: Array<{ productType: string; options: unknown }> = [];
      const authorizeUsageNow: jest.SpyInstance = getJestSpyOn(
        PayAsYouGoBillingService,
        "authorizeUsageNow",
      );

      await reportMeteredPlansOfProject({
        projectId: PROJECT,
        plans: makePlans(
          [
            "Logs",
            "Metrics",
            "Traces",
            "Active Monitoring",
            "Profiles",
            "Session Replay",
            "Security Events",
          ],
          calls,
        ),
        shouldStop: (): boolean => {
          return false;
        },
      });

      expect(calls).toHaveLength(7);
      expect(authorizeUsageNow).toHaveBeenCalledTimes(1);
      expect(canUse).toHaveBeenCalledTimes(1);
      expect(canUse).toHaveBeenCalledWith(PROJECT, { useCache: false });
      expect(billingStart).toHaveBeenCalledTimes(1);

      const token: unknown = await authorizeUsageNow.mock.results[0]!.value;
      expect(token).not.toBeNull();

      for (const call of calls) {
        const authorization: MeteredReportAuthorization = (
          call.options as { authorization: MeteredReportAuthorization }
        ).authorization;
        expect(authorization.liveAuthorization).toBe(token);
      }
    });

    test("check again, once, before a plan that starts after the last check has aged out", async () => {
      const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
        1_000_000,
      );
      const handed: Array<MeteredReportAuthorization> = [];

      const plans: Array<ServerMeteredPlan> = [
        "Logs",
        "Metrics",
        "Traces",
        "Active Monitoring",
      ].map((productType: string): ServerMeteredPlan => {
        return {
          getProductType: (): string => {
            return productType;
          },
          reportQuantityToBillingProvider: async (
            _projectId: ObjectID,
            options: { authorization: MeteredReportAuthorization },
          ): Promise<void> => {
            handed.push(options.authorization);

            // Metrics stages a week of catch-up: 61 s.
            if (productType === "Metrics") {
              now.mockReturnValue(1_061_000);
            }
          },
        } as unknown as ServerMeteredPlan;
      });

      await reportMeteredPlansOfProject({
        projectId: PROJECT,
        plans: plans,
        shouldStop: (): boolean => {
          return false;
        },
      });

      expect(canUse).toHaveBeenCalledTimes(2);
      expect(billingStart).toHaveBeenCalledTimes(2);
      expect(handed[1]).toBe(handed[0]);
      expect(handed[2]).not.toBe(handed[1]);
      expect(handed[2]!.decidedAt).toBe(1_061_000);
      expect(handed[3]).toBe(handed[2]);
    });

    test("of a project that may not incur charges: every product's usage is waived in one statement, and only the plans that bill no telemetry run", async () => {
      canUse.mockResolvedValue(false);
      const calls: Array<{ productType: string; options: unknown }> = [];

      const telemetryPlans: Array<TelemetryMeteredPlan> = [
        ProductType.Logs,
        ProductType.Metrics,
        ProductType.Traces,
      ].map((productType: ProductType): TelemetryMeteredPlan => {
        return new TelemetryMeteredPlan({
          productType: productType,
          unitCostInUSD: 0.1,
        });
      });
      const telemetryReports: Array<jest.SpyInstance> = telemetryPlans.map(
        (plan: TelemetryMeteredPlan): jest.SpyInstance => {
          return getJestSpyOn(
            plan,
            "reportQuantityToBillingProvider",
          ).mockResolvedValue(undefined);
        },
      );
      const activeMonitoring: ServerMeteredPlan = makePlans(
        ["Active Monitoring"],
        calls,
      )[0]!;

      await expect(
        reportMeteredPlansOfProject({
          projectId: PROJECT,
          plans: [
            telemetryPlans[0]!,
            telemetryPlans[1]!,
            activeMonitoring,
            telemetryPlans[2]!,
          ],
          shouldStop: (): boolean => {
            return false;
          },
        }),
      ).resolves.toBe(true);

      expect(canUse).toHaveBeenCalledTimes(1);
      expect(billingStart).not.toHaveBeenCalled();
      expect(waive).toHaveBeenCalledTimes(1);
      expect(waive).toHaveBeenCalledWith({ projectId: PROJECT });

      for (const report of telemetryReports) {
        expect(report).not.toHaveBeenCalled();
      }

      // Active monitoring still counts the project's monitors, and bills none.
      expect(calls).toHaveLength(1);
      expect(
        (calls[0]!.options as { authorization: MeteredReportAuthorization })
          .authorization.liveAuthorization,
      ).toBeNull();
      expect(mockLoggerError).not.toHaveBeenCalled();
    });

    test("of a project that may pay as it goes: no usage is waived here, and the telemetry plans run", async () => {
      const telemetryPlan: TelemetryMeteredPlan = new TelemetryMeteredPlan({
        productType: ProductType.Logs,
        unitCostInUSD: 0.1,
      });
      const report: jest.SpyInstance = getJestSpyOn(
        telemetryPlan,
        "reportQuantityToBillingProvider",
      ).mockResolvedValue(undefined);

      await reportMeteredPlansOfProject({
        projectId: PROJECT,
        plans: [telemetryPlan],
        shouldStop: (): boolean => {
          return false;
        },
      });

      expect(waive).not.toHaveBeenCalled();
      expect(report).toHaveBeenCalledTimes(1);
    });

    test("a waive that fails is logged with its plan, and the next telemetry plan waives again", async () => {
      canUse.mockResolvedValue(false);
      waive.mockRejectedValueOnce(new Error("Database unavailable"));
      const calls: Array<{ productType: string; options: unknown }> = [];

      const telemetryPlans: Array<TelemetryMeteredPlan> = [
        ProductType.Logs,
        ProductType.Metrics,
      ].map((productType: ProductType): TelemetryMeteredPlan => {
        return new TelemetryMeteredPlan({
          productType: productType,
          unitCostInUSD: 0.1,
        });
      });

      await reportMeteredPlansOfProject({
        projectId: PROJECT,
        plans: [
          telemetryPlans[0]!,
          telemetryPlans[1]!,
          ...makePlans(["Active Monitoring"], calls),
        ],
        shouldStop: (): boolean => {
          return false;
        },
      });

      expect(waive).toHaveBeenCalledTimes(2);
      expect(mockLoggerError).toHaveBeenCalledTimes(1);
      expect(String(mockLoggerError.mock.calls[0]![0])).toContain(
        "Database unavailable",
      );
      expect(calls).toHaveLength(1);
    });

    test("a check that fails ends the project's report, logged, for the next pass to make", async () => {
      canUse.mockRejectedValue(new Error("Stripe is down"));
      const calls: Array<{ productType: string; options: unknown }> = [];

      await expect(
        reportMeteredPlansOfProject({
          projectId: PROJECT,
          plans: makePlans(["Logs", "Metrics", "Traces"], calls),
          shouldStop: (): boolean => {
            return false;
          },
        }),
      ).resolves.toBe(true);

      // Checked once, not once a plan.
      expect(canUse).toHaveBeenCalledTimes(1);
      expect(calls).toHaveLength(0);
      expect(mockLoggerError).toHaveBeenCalledTimes(1);

      const message: string = String(mockLoggerError.mock.calls[0]![0]);
      expect(message).toContain(PROJECT.toString());
      expect(message).toContain("Stripe is down");
    });

    test("a check made again that fails stops the plans after it", async () => {
      const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
        1_000_000,
      );
      const calls: Array<string> = [];

      const plans: Array<ServerMeteredPlan> = ["Logs", "Metrics", "Traces"].map(
        (productType: string): ServerMeteredPlan => {
          return {
            getProductType: (): string => {
              return productType;
            },
            reportQuantityToBillingProvider: async (): Promise<void> => {
              calls.push(productType);

              // Logs outlasts the check, and Stripe goes down meanwhile.
              now.mockReturnValue(1_061_000);
              canUse.mockRejectedValue(new Error("Stripe is down"));
            },
          } as unknown as ServerMeteredPlan;
        },
      );

      await expect(
        reportMeteredPlansOfProject({
          projectId: PROJECT,
          plans: plans,
          shouldStop: (): boolean => {
            return false;
          },
        }),
      ).resolves.toBe(true);

      expect(calls).toEqual(["Logs"]);
      expect(canUse).toHaveBeenCalledTimes(2);
      expect(mockLoggerError).toHaveBeenCalledTimes(1);
    });

    test("one that fails is logged, with its project, and the next is reported", async () => {
      const calls: Array<{ productType: string; options: unknown }> = [];

      await expect(
        reportMeteredPlansOfProject({
          projectId: PROJECT,
          plans: makePlans(["Logs", "Metrics", "Traces"], calls, "Metrics"),
          shouldStop: (): boolean => {
            return false;
          },
        }),
      ).resolves.toBe(true);

      expect(
        calls.map((call: { productType: string }): string => {
          return call.productType;
        }),
      ).toEqual(["Logs", "Metrics", "Traces"]);
      expect(mockLoggerError).toHaveBeenCalledTimes(1);

      const message: string = String(mockLoggerError.mock.calls[0]![0]);
      expect(message).toContain("Metrics");
      expect(message).toContain(PROJECT.toString());
      expect(message).toContain("Metrics report failed");
    });

    test("a run made to stop stops before the next plan, and says so", async () => {
      const calls: Array<{ productType: string; options: unknown }> = [];

      await expect(
        reportMeteredPlansOfProject({
          projectId: PROJECT,
          plans: makePlans(["Logs", "Metrics", "Traces"], calls),
          shouldStop: (): boolean => {
            return calls.length >= 2;
          },
        }),
      ).resolves.toBe(false);

      expect(calls).toHaveLength(2);
    });
  });

  test("the run's time limit leaves its projects in flight ten minutes to finish", () => {
    expect(METERED_REPORT_JOB_TIMEOUT_MS - METERED_REPORT_RUN_BUDGET_MS).toBe(
      10 * 60 * 1000,
    );
    // And a run ends before the next hour's starts.
    expect(METERED_REPORT_JOB_TIMEOUT_MS).toBeLessThan(60 * 60 * 1000);
  });
});
