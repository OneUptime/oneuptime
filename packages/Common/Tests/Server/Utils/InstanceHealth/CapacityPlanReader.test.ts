import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import MonitorService from "../../../../Server/Services/MonitorService";
import {
  getCapacityPlan,
  readCapacityPlanCounts,
  readCapacityPlanTelemetry,
  toCapacityPlanTelemetryFacts,
} from "../../../../Server/Utils/InstanceHealth/CapacityPlanReader";
import * as InstanceCapacityReader from "../../../../Server/Utils/InstanceHealth/InstanceCapacityReader";
import logger from "../../../../Server/Utils/Logger";
import {
  CapacityPlan,
  CapacityPlanFit,
  CapacityPlanFitRow,
  CapacityPlanReason,
  CapacityPlanTelemetryFacts,
  CapacityPlanWindow,
  getCapacityPlanWindow,
} from "../../../../Types/Capacity/CapacityPlan";
import { ScaleProfileName } from "../../../../Types/Capacity/ScaleProfiles";
import PositiveNumber from "../../../../Types/PositiveNumber";
import { ServerInstallKind } from "../../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * THE CAPACITY PLAN'S READS (#12915): the telemetry of the last 30 complete
 * UTC days from the usage counts, the monitors and probes, and the capacity
 * checks - each on its own, so one that cannot be read is Unknown and the
 * others still count.
 */

const NOW: Date = new Date(Date.UTC(2026, 11, 6, 9, 30, 0));
const WINDOW: CapacityPlanWindow = getCapacityPlanWindow(NOW);

const at: (day: string) => Date = (day: string): Date => {
  return new Date(`${day}T00:00:00.000Z`);
};

type Query = (sql: string, params?: unknown) => Promise<unknown>;

// A PostgreSQL that answers each query with the rows `answer` gives it.
const postgresAnswering: (answer: (sql: string) => unknown) => Mock<Query> = (
  answer: (sql: string) => unknown,
): Mock<Query> => {
  const query: Mock<Query> = jest.fn<Query>(
    async (sql: string): Promise<unknown> => {
      return answer(sql);
    },
  );

  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
    isInitialized: true,
    query: query,
  } as never);

  return query;
};

// MonitorService counting `monitors` with active monitoring.
const monitorsCounted: (monitors: number) => SpyInstance = (
  monitors: number,
): SpyInstance => {
  return jest
    .spyOn(MonitorService, "countBy")
    .mockResolvedValue(new PositiveNumber(monitors)) as unknown as SpyInstance;
};

beforeEach(() => {
  jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the telemetry counted", () => {
  test("is each day's, all projects together, from the first day counted to the last", () => {
    const facts: CapacityPlanTelemetryFacts = toCapacityPlanTelemetryFacts({
      window: WINDOW,
      dailyRows: [
        { at: at("2026-11-20"), gb: 4 },
        { at: at("2026-11-21"), gb: "6.5" },
        // A row written at another hour of its day counts for that day.
        { at: new Date("2026-11-21T08:00:00.000Z"), gb: 1 },
        { at: at("2026-12-05"), gb: 3 },
        // Outside the window, or not a count: left out.
        { at: at("2026-12-06"), gb: 100 },
        { at: at("2026-11-05"), gb: 100 },
        { at: "not a date", gb: 1 },
        { at: at("2026-11-22"), gb: "lots" },
      ],
      onDiskRows: [{ gbDays: 232 }],
    });

    expect(facts).toEqual({
      startDay: "2026-11-20",
      endDay: "2026-12-05",
      days: 16,
      dailyGb: [
        { day: "2026-11-20", gb: 4 },
        { day: "2026-11-21", gb: 7.5 },
        { day: "2026-12-05", gb: 3 },
      ],
      gbDaysOnDisk: 232,
    });
  });

  test("none counted: the whole window, of nothing", () => {
    expect(
      toCapacityPlanTelemetryFacts({
        window: WINDOW,
        dailyRows: [],
        onDiskRows: [{ gbDays: null }],
      }),
    ).toEqual({
      startDay: "2026-11-06",
      endDay: "2026-12-05",
      days: 30,
      dailyGb: [],
      gbDaysOnDisk: 0,
    });
  });

  test("is read over the window, with the default retention for a row without one", async () => {
    const query: Mock<Query> = postgresAnswering((sql: string): unknown => {
      return sql.includes('"gbDays"')
        ? [{ gbDays: 48 }]
        : [{ at: at("2026-12-05"), gb: 3 }];
    });

    expect(await readCapacityPlanTelemetry(WINDOW)).toMatchObject({
      days: 1,
      gbDaysOnDisk: 48,
    });
    expect(
      query.mock.calls.map((call: Array<unknown>): unknown => {
        return call[1];
      }),
    ).toEqual([
      [WINDOW.start, WINDOW.end],
      [WINDOW.start, WINDOW.end, 15],
    ]);
  });

  test("is null while PostgreSQL is away, or when the counts cannot be read", async () => {
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);

    expect(await readCapacityPlanTelemetry(WINDOW)).toBeNull();

    postgresAnswering((): unknown => {
      throw new Error("relation does not exist");
    });

    expect(await readCapacityPlanTelemetry(WINDOW)).toBeNull();
  });
});

describe("the monitors and probes", () => {
  test("the monitors by the one rule for active monitoring, which leaves archived and paused ones out, and the probes in one read", async () => {
    const countBy: SpyInstance = monitorsCounted(120);

    postgresAnswering((): unknown => {
      return [{ probes: 3, connectedProbes: 2 }];
    });

    expect(await readCapacityPlanCounts()).toEqual({
      monitors: 120,
      probes: { total: 3, connected: 2 },
    });
    expect(countBy).toHaveBeenCalledWith({
      query: MonitorService.getEnabledMonitorQuery(),
      props: { isRoot: true },
    });
  });

  test("are null when they cannot be counted", async () => {
    monitorsCounted(120);
    postgresAnswering((): unknown => {
      return [];
    });

    expect(await readCapacityPlanCounts()).toBeNull();

    jest
      .spyOn(MonitorService, "countBy")
      .mockRejectedValue(new Error("relation does not exist"));
    postgresAnswering((): unknown => {
      return [{ probes: 3, connectedProbes: 2 }];
    });

    expect(await readCapacityPlanCounts()).toBeNull();
  });
});

describe("the plan", () => {
  test("from the reads, with the install the server's settings tell", async () => {
    monitorsCounted(40);
    postgresAnswering((sql: string): unknown => {
      if (sql.includes('"connectedProbes"')) {
        return [{ probes: 1, connectedProbes: 1 }];
      }

      if (sql.includes('"gbDays"')) {
        return [{ gbDays: 12 * 30 * 16 }];
      }

      const rows: Array<{ at: Date; gb: number }> = [];

      for (let day: number = 6; day <= 30; day++) {
        rows.push({
          at: at(`2026-11-${String(day).padStart(2, "0")}`),
          gb: 12,
        });
      }

      for (let day: number = 1; day <= 5; day++) {
        rows.push({ at: at(`2026-12-0${day}`), gb: 12 });
      }

      return rows;
    });
    jest
      .spyOn(InstanceCapacityReader, "readInstanceCapacity")
      .mockResolvedValue({
        results: [],
        latestLogs: {} as never,
        facts: { clickhouseDisks: null } as never,
      });

    const plan: CapacityPlan = await getCapacityPlan({
      now: NOW,
      env: { INSTALLED_WITH: "docker-compose" },
    });

    expect(plan.install.kind).toBe(ServerInstallKind.DockerCompose);
    expect(plan.measured.telemetry).toMatchObject({
      startDay: "2026-11-06",
      endDay: "2026-12-05",
      days: 30,
      perDayGb: 12,
    });
    expect(plan.measured.monitors).toBe(40);
    expect(plan.current).toBe(ScaleProfileName.Small);
    expect(plan.recommended).toBe(ScaleProfileName.Medium);
  });

  test("names no profile, and claims nothing OK, while the datastores are away", async () => {
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);
    jest
      .spyOn(InstanceCapacityReader, "readInstanceCapacity")
      .mockRejectedValue(new Error("Valkey is away"));

    const plan: CapacityPlan = await getCapacityPlan({ now: NOW, env: {} });

    expect(plan.recommended).toBeNull();
    expect(plan.reason).toBe(CapacityPlanReason.Unknown);
    expect(plan.measured.monitors).toBeNull();
    expect(
      plan.fits.map((row: CapacityPlanFitRow): CapacityPlanFit => {
        return row.fit;
      }),
    ).toEqual([CapacityPlanFit.Unknown, CapacityPlanFit.Unknown]);
  });
});
