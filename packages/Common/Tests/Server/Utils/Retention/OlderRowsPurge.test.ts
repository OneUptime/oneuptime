import AlertLabelRule from "../../../../Models/DatabaseModels/AlertLabelRule";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import WhatsAppLog from "../../../../Models/DatabaseModels/WhatsAppLog";
import WorkflowLog from "../../../../Models/DatabaseModels/WorkflowLog";
import DatabaseService, {
  ServerLogRetentionOfTable,
} from "../../../../Server/Services/DatabaseService";
import Services from "../../../../Server/Services/Index";
import OnCallDutyPolicyExecutionLogService, {
  ON_CALL_POLICY_RUN_IN_FLIGHT_STATUSES,
} from "../../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import SecurityEventConnectionRunService from "../../../../Server/Services/SecurityEventConnectionRunService";
import UserSessionService from "../../../../Server/Services/UserSessionService";
import WorkflowLogService, {
  WORKFLOW_RUN_IN_FLIGHT_STATUSES,
} from "../../../../Server/Services/WorkflowLogService";
import DeleteBy from "../../../../Server/Types/Database/DeleteBy";
import Query from "../../../../Server/Types/Database/Query";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import OnCallDutyPolicyStatus from "../../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import {
  LOG_RETENTION_POLICIES,
  LogRetentionKind,
} from "../../../../Types/Retention/LogRetention";
import { MONITOR_STATUS_HISTORY_RETENTION } from "../../../../Types/Retention/MonitorStatusHistoryRetention";
import MonitorFeed from "../../../../Models/DatabaseModels/MonitorFeed";
import MonitorStatusTimeline from "../../../../Models/DatabaseModels/MonitorStatusTimeline";
import MonitorFeedService from "../../../../Server/Services/MonitorFeedService";
import MonitorStatusTimelineService from "../../../../Server/Services/MonitorStatusTimelineService";
import WorkflowStatus from "../../../../Types/Workflow/WorkflowStatus";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import logger from "../../../../Server/Utils/Logger";
import OlderRowsPurge, {
  OLDER_ROWS_PURGE_BATCH_SIZE,
  OLDER_ROWS_PURGE_TIME_BUDGET_MS,
  OlderRowsPurgeOfTable,
  OlderRowsPurgeSummary,
} from "../../../../Server/Utils/Retention/OlderRowsPurge";
import { SOFT_DELETED_ROWS_PURGE_BATCH_SIZE } from "../../../../Server/Utils/Retention/SoftDeletedRowsPurge";
import LIMIT_MAX from "../../../../Types/Database/LimitMax";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import { FindOperator } from "typeorm";

/*
 * DELETING THE ROWS OLDER THAN THEIR TABLE KEEPS THEM (issue #8894):
 * Server/Utils/Retention/OlderRowsPurge, which the daily Workers job
 * HardDelete:HardDeleteOlderItemsInDatabase runs.
 *
 * It used to delete 10,000 rows a statement (LIMIT_MAX) until a statement
 * deleted nothing, with no time budget: on a big table one DELETE and its
 * cascades held locks for long, and a backlog could outlive the job's time
 * limit, so the tables after it were never reached.
 *
 * Here, without a database, over services whose hardDeleteBy is a stand-in:
 * which services have rows to delete by age (a column and a window of more
 * than 0 days, nothing else), what a batch asks hardDeleteBy for (the rows
 * whose column is older than the service's own window, 1000 of them, as
 * OneUptime), and how a run walks the tables: each until a batch removes
 * nothing, within its time budget, every table left still getting one
 * batch, stopped by the job's deadline, one table's failure logged while the
 * rest go on. The job's own suite (App Tests/Workers/Jobs/HardDelete) pins
 * the wiring; OlderRowsPurgePostgres the statements on Postgres.
 */

type HardDeleteBy = (deleteBy: DeleteBy<BaseModel>) => Promise<number>;

type FakeService = DatabaseService<BaseModel> & {
  hardDeleteBy: Mock<HardDeleteBy>;
};

const MINUTE_MS: number = 60 * 1000;
const DAY_MS: number = 24 * 60 * MINUTE_MS;
const START: Date = new Date("2026-11-16T03:00:00.000Z");

// Calls a fake's "endless" backlog answers, far more than any run makes.
const MAX_ENDLESS_CALLS: number = 1000;

let clock: Date = START;
const realNow: () => Date = OlderRowsPurge.now;
let errorLog: SpyInstance<typeof logger.error>;

function fakeService(options: {
  model?: { new (): BaseModel };
  // The column and the window the service declares; none when left out.
  column?: string;
  days?: number;
  // What each call answers, in order; 0 once they run out.
  answers?: Array<unknown>;
  // Every call answers a full batch.
  isEndless?: boolean;
  // How far the clock moves during each call.
  minutesPerCall?: number;
  // Called during each call, with its number (1-based).
  onCall?: (call: number) => void;
  // The call (1-based) that throws.
  throwsOnCall?: number;
}): FakeService {
  const service: FakeService = new DatabaseService<BaseModel>(
    (options.model || AlertLabelRule) as { new (): BaseModel },
  ) as FakeService;

  if (options.column !== undefined && options.days !== undefined) {
    service.hardDeleteItemsOlderThanInDays(options.column, options.days);
  }

  const answers: Array<unknown> = [...(options.answers || [0])];
  let calls: number = 0;

  service.hardDeleteBy = jest.fn<HardDeleteBy>(
    async (_deleteBy: DeleteBy<BaseModel>): Promise<number> => {
      calls += 1;

      if (options.minutesPerCall) {
        clock = new Date(clock.getTime() + options.minutesPerCall * MINUTE_MS);
      }

      options.onCall?.(calls);

      if (options.throwsOnCall === calls) {
        throw new Error("connection reset");
      }

      // Runs out after MAX_ENDLESS_CALLS: a purge that never stops fails, not hangs.
      if (options.isEndless) {
        return calls > MAX_ENDLESS_CALLS ? 0 : OLDER_ROWS_PURGE_BATCH_SIZE;
      }

      return (answers.length > 0 ? answers.shift() : 0) as number;
    },
  );

  return service;
}

// A service with a window, as most declare it: createdAt, 3 days.
function windowed(
  options: Omit<Parameters<typeof fakeService>[0], "column" | "days"> = {},
): FakeService {
  return fakeService({ column: "createdAt", days: 3, ...options });
}

/*
 * A log table's service: it says which kind of log the table holds by
 * overriding DatabaseService.serverLogRetention, as each log service does
 * (#12202).
 */
function holdingLogs(
  service: FakeService,
  kind: LogRetentionKind,
  columnName: string = "createdAt",
): FakeService {
  const declared: ServerLogRetentionOfTable = {
    kind: kind,
    columnName: columnName,
  };

  Object.defineProperty(service, "serverLogRetention", {
    get: (): ServerLogRetentionOfTable => {
      return declared;
    },
  });

  return service;
}

function requestOf(
  service: FakeService,
  index: number = 0,
): DeleteBy<BaseModel> {
  return service.hardDeleteBy.mock.calls[index]![0];
}

function operatorOf(
  request: DeleteBy<BaseModel>,
  column: string,
): FindOperator<unknown> {
  return (request.query as Record<string, unknown>)[
    column
  ] as FindOperator<unknown>;
}

function cutoffOf(request: DeleteBy<BaseModel>, column: string): Date {
  return Object.values(
    operatorOf(request, column).objectLiteralParameters as Record<string, Date>,
  )[0] as Date;
}

const neverOutOfTime: () => boolean = (): boolean => {
  return false;
};

beforeEach(() => {
  clock = START;
  OlderRowsPurge.now = (): Date => {
    return clock;
  };
  errorLog = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  OlderRowsPurge.now = realNow;
  jest.restoreAllMocks();
});

describe("how much goes at a time", () => {
  test("a statement deletes 1000 rows at most, a tenth of what it used to (LIMIT_MAX)", () => {
    expect(OLDER_ROWS_PURGE_BATCH_SIZE).toBe(1000);
    expect(OLDER_ROWS_PURGE_BATCH_SIZE).toBeLessThan(LIMIT_MAX);
    expect(LIMIT_MAX / OLDER_ROWS_PURGE_BATCH_SIZE).toBe(10);
  });

  test("as many as the purge of soft-deleted rows deletes a statement", () => {
    expect(OLDER_ROWS_PURGE_BATCH_SIZE).toBe(
      SOFT_DELETED_ROWS_PURGE_BATCH_SIZE,
    );
  });

  test("a run drains backlogs for 20 minutes at most", () => {
    expect(OLDER_ROWS_PURGE_TIME_BUDGET_MS).toBe(20 * MINUTE_MS);
  });

  test.each([
    ["createdAt", 3],
    ["createdAt", 3 * 365],
    ["refreshTokenExpiresAt", 30],
    ["startsAt", 2],
  ])(
    "the cut-off of a table kept by %s for %p days is that many days before the clock",
    (column: string, days: number) => {
      expect(
        OlderRowsPurge.getCutoff(fakeService({ column: column, days: days })),
      ).toEqual(new Date(START.getTime() - days * DAY_MS));
    },
  );
});

describe("which services have rows to delete by age", () => {
  test("one that names a column and a window of more than 0 days", () => {
    expect(OlderRowsPurge.isPurged(windowed())).toBe(true);
    expect(
      OlderRowsPurge.isPurged(
        fakeService({ column: "refreshTokenExpiresAt", days: 30 }),
      ),
    ).toBe(true);
    expect(
      OlderRowsPurge.isPurged(fakeService({ column: "createdAt", days: 0.5 })),
    ).toBe(true);
  });

  test("one that declares no window", () => {
    expect(OlderRowsPurge.isPurged(fakeService({}))).toBe(false);
  });

  test("one with a column but no window, or a window but no column", () => {
    const columnOnly: FakeService = fakeService({});
    columnOnly.hardDeleteItemByColumnName = "createdAt";

    const windowOnly: FakeService = fakeService({});
    windowOnly.hardDeleteItemsOlderThanDays = 3;

    expect(OlderRowsPurge.isPurged(columnOnly)).toBe(false);
    expect(OlderRowsPurge.isPurged(windowOnly)).toBe(false);
  });

  /*
   * A window that is not a positive number of days would put the cut-off at
   * or after now, and take every row of the table.
   */
  test.each([0, -3, Number.NaN, Number.POSITIVE_INFINITY, "3", null])(
    "never one whose window is %p",
    (days: unknown) => {
      const service: FakeService = fakeService({});
      service.hardDeleteItemByColumnName = "createdAt";
      service.hardDeleteItemsOlderThanDays = days as number;

      expect(OlderRowsPurge.isPurged(service)).toBe(false);
    },
  );

  test("nothing that is not a database service", () => {
    for (const entry of [
      undefined,
      null,
      {},
      {
        hardDeleteItemByColumnName: "createdAt",
        hardDeleteItemsOlderThanDays: 3,
        hardDeleteBy: jest.fn(),
      },
    ]) {
      expect(OlderRowsPurge.isPurged(entry)).toBe(false);
    }
  });

  test("the sessions keep their window on every install: 30 days after the refresh token expired", () => {
    expect(OlderRowsPurge.isPurged(UserSessionService)).toBe(true);
    expect(UserSessionService.hardDeleteItemByColumnName).toBe(
      "refreshTokenExpiresAt",
    );
    expect(UserSessionService.hardDeleteItemsOlderThanDays).toBe(30);
  });

  /*
   * The registry the job walks: every database service with a window, as
   * the services declare them, and nothing else. The windows are the
   * services' own; this only reads them.
   */
  test("of every service the job walks, those with a window, and only those", () => {
    const purged: Array<unknown> = Services.filter((service: unknown) => {
      return OlderRowsPurge.isPurged(service);
    });

    expect(purged.length).toBeGreaterThan(5);
    expect(purged).toContain(UserSessionService);
    expect(purged).toEqual(
      Services.filter((service: unknown) => {
        return (
          service instanceof DatabaseService &&
          Boolean(service.hardDeleteItemByColumnName) &&
          service.hardDeleteItemsOlderThanDays > 0
        );
      }),
    );
  });
});

describe("one batch", () => {
  test("asks for the rows whose column is older than the service's window, as OneUptime, 1000 at most, from the first", async () => {
    const service: FakeService = fakeService({
      column: "refreshTokenExpiresAt",
      days: 30,
      answers: [7],
    });

    expect(await OlderRowsPurge.purgeBatch(service)).toBe(7);

    expect(service.hardDeleteBy).toHaveBeenCalledTimes(1);

    const request: DeleteBy<BaseModel> = requestOf(service);

    expect(Object.keys(request.query)).toEqual(["refreshTokenExpiresAt"]);
    expect(
      operatorOf(request, "refreshTokenExpiresAt").getSql!("expires"),
    ).toMatch(/^\(expires < :\w+\)$/);
    expect(cutoffOf(request, "refreshTokenExpiresAt")).toEqual(
      new Date(START.getTime() - 30 * DAY_MS),
    );
    expect(request.props).toEqual({ isRoot: true });
    expect(request.limit).toBe(1000);
    expect(request.skip).toBe(0);
  });

  test("each service is cut off by its own window", async () => {
    const shortLived: FakeService = windowed({ answers: [1] });
    const longLived: FakeService = fakeService({
      column: "createdAt",
      days: 3 * 365,
      answers: [1],
    });

    await OlderRowsPurge.purgeBatch(shortLived);
    await OlderRowsPurge.purgeBatch(longLived);

    expect(cutoffOf(requestOf(shortLived), "createdAt")).toEqual(
      new Date(START.getTime() - 3 * DAY_MS),
    );
    expect(cutoffOf(requestOf(longLived), "createdAt")).toEqual(
      new Date(START.getTime() - 3 * 365 * DAY_MS),
    );
  });

  test("hands every batch a request of its own, cut off from the clock as it starts", async () => {
    const service: FakeService = windowed({ answers: [1, 1] });

    await OlderRowsPurge.purgeBatch(service);
    clock = new Date(START.getTime() + 5 * MINUTE_MS);
    await OlderRowsPurge.purgeBatch(service);

    expect(requestOf(service, 0)).not.toBe(requestOf(service, 1));
    expect(requestOf(service, 0).query).not.toBe(requestOf(service, 1).query);
    expect(cutoffOf(requestOf(service, 1), "createdAt")).toEqual(
      new Date(START.getTime() + 5 * MINUTE_MS - 3 * DAY_MS),
    );
  });

  test.each([
    [undefined, 0],
    [null, 0],
    [Number.NaN, 0],
    [-3, 0],
    [2.7, 2],
    ["12", 12],
  ])(
    "reads what hardDeleteBy answers (%p) as a count (%p)",
    async (answer: unknown, count: number) => {
      const service: FakeService = windowed({ answers: [answer] });

      expect(await OlderRowsPurge.purgeBatch(service)).toBe(count);
    },
  );
});

describe("one table", () => {
  test("goes a batch at a time until a batch removes nothing", async () => {
    const service: FakeService = windowed({
      answers: [1000, 1000, 400, 0],
    });

    const result: OlderRowsPurgeOfTable = await OlderRowsPurge.purgeTable({
      service: service,
      isOutOfTime: neverOutOfTime,
    });

    expect(service.hardDeleteBy).toHaveBeenCalledTimes(4);
    expect(result).toEqual({ purged: 2400, isCutShort: false });
  });

  // A state timeline keeps its current rows from a delete by query: a batch can come up short.
  test("a batch smaller than the batch size does not end it", async () => {
    const service: FakeService = windowed({ answers: [2, 1, 1, 0] });

    const result: OlderRowsPurgeOfTable = await OlderRowsPurge.purgeTable({
      service: service,
      isOutOfTime: neverOutOfTime,
    });

    expect(service.hardDeleteBy).toHaveBeenCalledTimes(4);
    expect(result).toEqual({ purged: 4, isCutShort: false });
  });

  test("one with nothing due costs one batch", async () => {
    const service: FakeService = windowed({});

    expect(
      await OlderRowsPurge.purgeTable({
        service: service,
        isOutOfTime: neverOutOfTime,
      }),
    ).toEqual({ purged: 0, isCutShort: false });
    expect(service.hardDeleteBy).toHaveBeenCalledTimes(1);
  });

  test("stops after the batch that finds the run out of time, and says rows may be left", async () => {
    const service: FakeService = windowed({ isEndless: true });
    let checks: number = 0;

    const result: OlderRowsPurgeOfTable = await OlderRowsPurge.purgeTable({
      service: service,
      isOutOfTime: (): boolean => {
        checks += 1;
        return checks >= 3;
      },
    });

    expect(service.hardDeleteBy).toHaveBeenCalledTimes(3);
    expect(result).toEqual({ purged: 3000, isCutShort: true });
  });

  test("gets one batch even when the run is out of time before it starts", async () => {
    const service: FakeService = windowed({ answers: [1000, 1000] });

    const result: OlderRowsPurgeOfTable = await OlderRowsPurge.purgeTable({
      service: service,
      isOutOfTime: (): boolean => {
        return true;
      },
    });

    expect(service.hardDeleteBy).toHaveBeenCalledTimes(1);
    expect(result).toEqual({ purged: 1000, isCutShort: true });
  });

  test("a table drained by its one batch is not cut short", async () => {
    const service: FakeService = windowed({ answers: [0] });

    expect(
      await OlderRowsPurge.purgeTable({
        service: service,
        isOutOfTime: (): boolean => {
          return true;
        },
      }),
    ).toEqual({ purged: 0, isCutShort: false });
  });

  test("throws a batch that fails, to the run", async () => {
    const service: FakeService = windowed({
      answers: [1000],
      throwsOnCall: 2,
    });

    await expect(
      OlderRowsPurge.purgeTable({
        service: service,
        isOutOfTime: neverOutOfTime,
      }),
    ).rejects.toThrow("connection reset");
    expect(service.hardDeleteBy).toHaveBeenCalledTimes(2);
  });
});

describe("a run", () => {
  test("works on every table with a window, in order, and on no other", async () => {
    const order: Array<string> = [];
    const first: FakeService = windowed({
      answers: [3, 0],
      onCall: (): void => {
        order.push("first");
      },
    });
    const noWindow: FakeService = fakeService({ answers: [9, 0] });
    const second: FakeService = fakeService({
      model: WhatsAppLog as unknown as { new (): BaseModel },
      column: "createdAt",
      days: 30,
      answers: [5, 0],
      onCall: (): void => {
        order.push("second");
      },
    });

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [first, noWindow, { not: "a service" }, second],
    });

    expect(order).toEqual(["first", "first", "second", "second"]);
    expect(noWindow.hardDeleteBy).not.toHaveBeenCalled();
    expect(summary).toEqual({
      tables: 2,
      purged: 8,
      purgedTables: [
        { table: "AlertLabelRule", purged: 3 },
        { table: "WhatsAppLog", purged: 5 },
      ],
      failedTables: 0,
      isCutShort: false,
    });
  });

  test("with nothing due, says it purged nothing and was not cut short", async () => {
    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [windowed({}), windowed({})],
    });

    expect(summary).toEqual({
      tables: 2,
      purged: 0,
      purgedTables: [],
      failedTables: 0,
      isCutShort: false,
    });
  });

  test("with no table with a window, reads nothing", async () => {
    const noWindow: FakeService = fakeService({ answers: [5, 0] });

    expect(await OlderRowsPurge.run({ services: [noWindow] })).toEqual({
      tables: 0,
      purged: 0,
      purgedTables: [],
      failedTables: 0,
      isCutShort: false,
    });
    expect(noWindow.hardDeleteBy).not.toHaveBeenCalled();
  });

  test("drains for its budget, then gives each table left one batch", async () => {
    const backlog: FakeService = windowed({
      isEndless: true,
      minutesPerCall: 1,
    });
    const secondBacklog: FakeService = windowed({
      isEndless: true,
      minutesPerCall: 1,
    });
    const small: FakeService = windowed({ answers: [20, 0] });

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [backlog, secondBacklog, small],
      timeBudgetMs: 5 * MINUTE_MS,
    });

    expect(backlog.hardDeleteBy).toHaveBeenCalledTimes(5);
    expect(secondBacklog.hardDeleteBy).toHaveBeenCalledTimes(1);
    // One batch: the 20 rows went, and whether more wait is for the next run.
    expect(small.hardDeleteBy).toHaveBeenCalledTimes(1);
    expect(summary.purged).toBe(5000 + 1000 + 20);
    expect(summary.tables).toBe(3);
    expect(summary.isCutShort).toBe(true);
  });

  // The old loop ran a backlog to its end before it looked at the next table.
  test("a backlog that never ends no longer keeps every table after it waiting", async () => {
    const backlog: FakeService = windowed({
      isEndless: true,
      minutesPerCall: 1,
    });
    const after: FakeService = windowed({ answers: [4, 0] });

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [backlog, after],
    });

    expect(backlog.hardDeleteBy.mock.calls.length).toBeLessThan(
      MAX_ENDLESS_CALLS,
    );
    expect(after.hardDeleteBy).toHaveBeenCalledTimes(1);
    expect(summary.purgedTables[1]).toEqual({
      table: "AlertLabelRule",
      purged: 4,
    });
  });

  test("spends 20 minutes unless told otherwise", async () => {
    const backlog: FakeService = windowed({
      isEndless: true,
      minutesPerCall: 1,
    });

    await OlderRowsPurge.run({ services: [backlog] });

    expect(backlog.hardDeleteBy).toHaveBeenCalledTimes(20);
  });

  test("a deadline that has passed stops it before any table", async () => {
    const service: FakeService = windowed({ answers: [10, 0] });
    const deadline: JobDeadline = new JobDeadline();
    deadline.end(new Error("The run lost its lock."));

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [service],
      deadline: deadline,
    });

    expect(service.hardDeleteBy).not.toHaveBeenCalled();
    expect(summary).toEqual({
      tables: 0,
      purged: 0,
      purgedTables: [],
      failedTables: 0,
      isCutShort: true,
    });
  });

  test("a deadline that passes stops it after the batch in flight, and no table after is started", async () => {
    const deadline: JobDeadline = new JobDeadline();
    const first: FakeService = windowed({
      isEndless: true,
      onCall: (call: number): void => {
        if (call === 3) {
          deadline.end(new Error("The job ran out of time."));
        }
      },
    });
    const second: FakeService = windowed({ answers: [10, 0] });

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [first, second],
      deadline: deadline,
    });

    expect(first.hardDeleteBy).toHaveBeenCalledTimes(3);
    expect(second.hardDeleteBy).not.toHaveBeenCalled();
    expect(summary.purged).toBe(3000);
    expect(summary.tables).toBe(1);
    expect(summary.isCutShort).toBe(true);
  });

  test("a deadline that has not passed lets it finish", async () => {
    const service: FakeService = windowed({ answers: [10, 0] });

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [service],
      deadline: new JobDeadline({
        endsAt: new Date(Date.now() + 60 * MINUTE_MS),
      }),
    });

    expect(summary.purged).toBe(10);
    expect(summary.isCutShort).toBe(false);
  });

  test("one table's failure is logged, counted, and the rest go on", async () => {
    const failing: FakeService = fakeService({
      column: "createdAt",
      days: 1095,
      answers: [1000],
      throwsOnCall: 2,
    });
    const healthy: FakeService = fakeService({
      model: WhatsAppLog as unknown as { new (): BaseModel },
      column: "createdAt",
      days: 3,
      answers: [6, 0],
    });

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [failing, healthy],
    });

    expect(healthy.hardDeleteBy).toHaveBeenCalledTimes(2);
    expect(summary.failedTables).toBe(1);
    expect(summary.tables).toBe(2);
    expect(summary.purgedTables).toEqual([{ table: "WhatsAppLog", purged: 6 }]);
    expect(errorLog).toHaveBeenCalledTimes(2);
    expect(errorLog.mock.calls[0]![0]).toBe(
      "Retention: deleting the AlertLabelRule rows older than 1095 days failed. They are tried again next run.",
    );
    expect((errorLog.mock.calls[1]![0] as Error).message).toBe(
      "connection reset",
    );
  });
});

/*
 * A SELF-HOSTED SERVER'S OWN LENGTHS FOR ITS LOGS (issue #12202): a log table
 * that says which kind it holds (its service's serverLogRetention) and has no
 * window of its own is purged by the length the job hands the run
 * for its kind; a window of its own - OneUptime Cloud's - wins; no length, or
 * 0, keeps every log; a table of no kind is never purged by a length.
 */
describe("a self-hosted server's lengths for its logs", () => {
  // A log table of `kind` with no window of its own, as on a self-hosted server.
  const logTable: (
    kind: LogRetentionKind,
    options?: Parameters<typeof fakeService>[0],
  ) => FakeService = (
    kind: LogRetentionKind,
    options: Parameters<typeof fakeService>[0] = {},
  ): FakeService => {
    return holdingLogs(
      fakeService({
        model: WhatsAppLog as unknown as { new (): BaseModel },
        ...options,
      }),
      kind,
    );
  };

  test("a log table with no window keeps its rows until the run has a length for its kind", () => {
    const service: FakeService = logTable(LogRetentionKind.NotificationLogs);

    expect(service.serverLogRetention).toEqual({
      kind: LogRetentionKind.NotificationLogs,
      columnName: "createdAt",
    });
    expect(OlderRowsPurge.isPurged(service)).toBe(false);
    expect(OlderRowsPurge.isPurged(service, {})).toBe(false);
    expect(
      OlderRowsPurge.getWindow(service, {
        [LogRetentionKind.NotificationLogs]: 30,
      }),
    ).toEqual({ columnName: "createdAt", days: 30 });
  });

  test.each([0, -7, Number.NaN, Number.POSITIVE_INFINITY, undefined])(
    "a length of %p keeps every log of its kind",
    (days: number | undefined) => {
      const service: FakeService = logTable(LogRetentionKind.RunLogs);

      expect(
        OlderRowsPurge.isPurged(service, {
          [LogRetentionKind.RunLogs]: days as number,
        }),
      ).toBe(false);
    },
  );

  test("a length is for its own kind only", () => {
    const runLogs: FakeService = logTable(LogRetentionKind.RunLogs);

    expect(
      OlderRowsPurge.isPurged(runLogs, {
        [LogRetentionKind.NotificationLogs]: 7,
      }),
    ).toBe(false);
    expect(
      OlderRowsPurge.getWindow(runLogs, {
        [LogRetentionKind.NotificationLogs]: 7,
        [LogRetentionKind.RunLogs]: 90,
      }),
    ).toEqual({ columnName: "createdAt", days: 90 });
  });

  test("a window of the service's own - OneUptime Cloud's - wins over the server's length", () => {
    const cloud: FakeService = logTable(LogRetentionKind.NotificationLogs, {
      column: "createdAt",
      days: 3,
    });

    expect(
      OlderRowsPurge.getWindow(cloud, {
        [LogRetentionKind.NotificationLogs]: 30,
      }),
    ).toEqual({ columnName: "createdAt", days: 3 });
    expect(OlderRowsPurge.getWindow(cloud)).toEqual({
      columnName: "createdAt",
      days: 3,
    });
  });

  test("a table of no kind is never purged by a length", () => {
    const rules: FakeService = fakeService({});

    expect(
      OlderRowsPurge.isPurged(rules, {
        [LogRetentionKind.NotificationLogs]: 7,
        [LogRetentionKind.RunLogs]: 90,
      }),
    ).toBe(false);
  });

  test("a batch asks for the logs older than the server's length, as OneUptime, 1000 at most", async () => {
    const service: FakeService = logTable(LogRetentionKind.NotificationLogs, {
      answers: [12],
    });

    expect(
      await OlderRowsPurge.purgeBatch(service, {
        [LogRetentionKind.NotificationLogs]: 30,
      }),
    ).toBe(12);

    const request: DeleteBy<BaseModel> = requestOf(service);

    expect(Object.keys(request.query)).toEqual(["createdAt"]);
    expect(cutoffOf(request, "createdAt")).toEqual(
      new Date(START.getTime() - 30 * DAY_MS),
    );
    expect(request.props.isRoot).toBe(true);
    expect(request.limit).toBe(OLDER_ROWS_PURGE_BATCH_SIZE);
    expect(request.skip).toBe(0);
    expect(request.unordered).toBe(true);
    expect(
      OlderRowsPurge.getCutoff(service, {
        [LogRetentionKind.NotificationLogs]: 30,
      }),
    ).toEqual(new Date(START.getTime() - 30 * DAY_MS));
  });

  /*
   * Regression: a batch of a table with no window used to be cut off at
   * now - 0 days, every row of the table. None is sent now.
   */
  test("a batch of a table that keeps its rows deletes nothing, and asks for nothing", async () => {
    const service: FakeService = logTable(LogRetentionKind.RunLogs, {
      answers: [1000],
    });

    expect(await OlderRowsPurge.purgeBatch(service)).toBe(0);
    expect(
      await OlderRowsPurge.purgeBatch(service, {
        [LogRetentionKind.RunLogs]: 0,
      }),
    ).toBe(0);
    expect(service.hardDeleteBy).not.toHaveBeenCalled();
  });

  test("a run purges the log tables the server keeps for a length, each by its kind, and no other", async () => {
    const notifications: FakeService = logTable(
      LogRetentionKind.NotificationLogs,
      { answers: [4, 0] },
    );
    const runs: FakeService = logTable(LogRetentionKind.RunLogs, {
      model: AlertLabelRule as unknown as { new (): BaseModel },
      answers: [2, 0],
    });
    const rules: FakeService = fakeService({ answers: [9] });

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [rules, notifications, runs],
      logRetention: {
        [LogRetentionKind.NotificationLogs]: 30,
        [LogRetentionKind.RunLogs]: 90,
      },
    });

    expect(rules.hardDeleteBy).not.toHaveBeenCalled();
    expect(cutoffOf(requestOf(notifications), "createdAt")).toEqual(
      new Date(START.getTime() - 30 * DAY_MS),
    );
    expect(cutoffOf(requestOf(runs), "createdAt")).toEqual(
      new Date(START.getTime() - 90 * DAY_MS),
    );
    expect(summary).toEqual({
      tables: 2,
      purged: 6,
      purgedTables: [
        { table: "WhatsAppLog", purged: 4 },
        { table: "AlertLabelRule", purged: 2 },
      ],
      failedTables: 0,
      isCutShort: false,
    });
  });

  test("a run with no lengths - OneUptime Cloud, or a read that failed - purges only the services' own windows", async () => {
    const notifications: FakeService = logTable(
      LogRetentionKind.NotificationLogs,
      { answers: [4] },
    );

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [notifications],
    });

    expect(notifications.hardDeleteBy).not.toHaveBeenCalled();
    expect(summary.tables).toBe(0);
  });

  test("a failed table is logged with the length it was purged by", async () => {
    const failing: FakeService = logTable(LogRetentionKind.RunLogs, {
      throwsOnCall: 1,
    });

    await OlderRowsPurge.run({
      services: [failing],
      logRetention: { [LogRetentionKind.RunLogs]: 180 },
    });

    expect(errorLog.mock.calls[0]![0]).toBe(
      "Retention: deleting the WhatsAppLog rows older than 180 days failed. They are tried again next run.",
    );
  });

  test("every log service the job walks says its kind, as Types/Retention/LogRetention lists it", () => {
    const declared: Map<string, LogRetentionKind> = new Map();
    const columns: Map<string, string> = new Map();

    for (const service of Services) {
      if (!(service instanceof DatabaseService)) {
        continue;
      }

      const typed: DatabaseService<BaseModel> =
        service as DatabaseService<BaseModel>;

      if (!typed.serverLogRetention) {
        continue;
      }

      declared.set(typed.getModel().tableName!, typed.serverLogRetention.kind);
      columns.set(
        typed.getModel().tableName!,
        typed.serverLogRetention.columnName,
      );
    }

    const listed: Map<string, LogRetentionKind> = new Map();

    for (const policy of [
      ...LOG_RETENTION_POLICIES,
      MONITOR_STATUS_HISTORY_RETENTION,
    ]) {
      for (const table of policy.tables) {
        listed.set(table, policy.kind);
      }
    }

    expect(Object.fromEntries(declared)).toEqual(Object.fromEntries(listed));

    // By when each row was written; a status change, by when it ended (#12211).
    for (const [table, column] of columns) {
      expect({ table, column }).toEqual({
        table,
        column: table === "MonitorStatusTimeline" ? "endsAt" : "createdAt",
      });
    }
  });
});

/*
 * HOW LONG A SERVER KEEPS ITS MONITORS' STATUS HISTORY (issue #12211): each
 * monitor's status changes, by when each ended, and its feed, by when each
 * item was written. No installation has a window for the status changes;
 * OneUptime Cloud keeps the feed three years. The server's length applies
 * on every installation, and where it is the shorter it shortens the
 * feed's own window - the one kind of length that ever does.
 */
describe("a server's length for its monitors' status history", () => {
  const statusChanges: (
    options?: Parameters<typeof fakeService>[0],
  ) => FakeService = (
    options: Parameters<typeof fakeService>[0] = {},
  ): FakeService => {
    return holdingLogs(
      fakeService({
        model: MonitorStatusTimeline as unknown as { new (): BaseModel },
        ...options,
      }),
      LogRetentionKind.MonitorStatusHistory,
      "endsAt",
    );
  };

  const feed: (options?: Parameters<typeof fakeService>[0]) => FakeService = (
    options: Parameters<typeof fakeService>[0] = {},
  ): FakeService => {
    return holdingLogs(
      fakeService({
        model: MonitorFeed as unknown as { new (): BaseModel },
        ...options,
      }),
      LogRetentionKind.MonitorStatusHistory,
    );
  };

  test("the status changes and the feed say so, by when a change ended and when an item was written", () => {
    expect(MonitorStatusTimelineService.serverLogRetention).toEqual({
      kind: LogRetentionKind.MonitorStatusHistory,
      columnName: "endsAt",
    });
    expect(MonitorFeedService.serverLogRetention).toEqual({
      kind: LogRetentionKind.MonitorStatusHistory,
      columnName: "createdAt",
    });
    expect(MONITOR_STATUS_HISTORY_RETENTION.tables).toEqual([
      "MonitorStatusTimeline",
      "MonitorFeed",
    ]);
  });

  test("with no length, every status change and feed item stays", () => {
    expect(OlderRowsPurge.isPurged(statusChanges())).toBe(false);
    expect(
      OlderRowsPurge.isPurged(statusChanges(), {
        [LogRetentionKind.MonitorStatusHistory]: 0,
      }),
    ).toBe(false);
    expect(OlderRowsPurge.isPurged(feed())).toBe(false);
  });

  test("with one, a status change is purged by when it ended, and a feed item by when it was written", () => {
    expect(
      OlderRowsPurge.getWindow(statusChanges(), {
        [LogRetentionKind.MonitorStatusHistory]: 400,
      }),
    ).toEqual({ columnName: "endsAt", days: 400 });
    expect(
      OlderRowsPurge.getWindow(feed(), {
        [LogRetentionKind.MonitorStatusHistory]: 730,
      }),
    ).toEqual({ columnName: "createdAt", days: 730 });
  });

  test("a batch asks for the status changes that ended before the cutoff, as OneUptime, 1000 at most", async () => {
    const service: FakeService = statusChanges({ answers: [7] });

    expect(
      await OlderRowsPurge.purgeBatch(service, {
        [LogRetentionKind.MonitorStatusHistory]: 400,
      }),
    ).toBe(7);

    const request: DeleteBy<BaseModel> = requestOf(service);

    expect(Object.keys(request.query)).toEqual(["endsAt"]);
    expect(cutoffOf(request, "endsAt")).toEqual(
      new Date(START.getTime() - 400 * DAY_MS),
    );
    expect(request.props.isRoot).toBe(true);
    expect(request.limit).toBe(OLDER_ROWS_PURGE_BATCH_SIZE);
  });

  test("on OneUptime Cloud, a length shorter than the feed's own three years shortens it; a longer one leaves it", () => {
    const cloudFeed: () => FakeService = (): FakeService => {
      return feed({ column: "createdAt", days: 3 * 365 });
    };

    expect(
      OlderRowsPurge.getWindow(cloudFeed(), {
        [LogRetentionKind.MonitorStatusHistory]: 400,
      }),
    ).toEqual({ columnName: "createdAt", days: 400 });
    expect(
      OlderRowsPurge.getWindow(cloudFeed(), {
        [LogRetentionKind.MonitorStatusHistory]: 1825,
      }),
    ).toEqual({ columnName: "createdAt", days: 1095 });
    expect(
      OlderRowsPurge.getWindow(cloudFeed(), {
        [LogRetentionKind.MonitorStatusHistory]: 0,
      }),
    ).toEqual({ columnName: "createdAt", days: 1095 });
    expect(OlderRowsPurge.getWindow(cloudFeed())).toEqual({
      columnName: "createdAt",
      days: 1095,
    });
  });

  test("a log length never shortens a window of the table's own, even a shorter one handed in", () => {
    const cloudAiHistory: FakeService = holdingLogs(
      fakeService({ column: "createdAt", days: 90 }),
      LogRetentionKind.AIHistory,
    );

    expect(
      OlderRowsPurge.getWindow(cloudAiHistory, {
        [LogRetentionKind.AIHistory]: 30,
      }),
    ).toEqual({ columnName: "createdAt", days: 90 });
  });

  test("a length by another column never stands in for the table's own window", () => {
    const odd: FakeService = holdingLogs(
      fakeService({ column: "createdAt", days: 1095 }),
      LogRetentionKind.MonitorStatusHistory,
      "endsAt",
    );

    expect(
      OlderRowsPurge.getWindow(odd, {
        [LogRetentionKind.MonitorStatusHistory]: 400,
      }),
    ).toEqual({ columnName: "createdAt", days: 1095 });
  });

  test("a run purges the status changes and the feed by the length, and the other tables as before", async () => {
    const changes: FakeService = statusChanges({ answers: [3, 0] });
    const items: FakeService = feed({ answers: [5, 0] });
    const rules: FakeService = fakeService({ answers: [9] });

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [rules, changes, items],
      logRetention: { [LogRetentionKind.MonitorStatusHistory]: 730 },
    });

    expect(rules.hardDeleteBy).not.toHaveBeenCalled();
    expect(cutoffOf(requestOf(changes), "endsAt")).toEqual(
      new Date(START.getTime() - 730 * DAY_MS),
    );
    expect(cutoffOf(requestOf(items), "createdAt")).toEqual(
      new Date(START.getTime() - 730 * DAY_MS),
    );
    expect(summary).toEqual({
      tables: 2,
      purged: 8,
      purgedTables: [
        { table: "MonitorStatusTimeline", purged: 3 },
        { table: "MonitorFeed", purged: 5 },
      ],
      failedTables: 0,
      isCutShort: false,
    });
  });
});

/*
 * ROWS STILL IN FLIGHT STAY, HOWEVER OLD (issue #12202): a table that says
 * which rows the purge by age may take (getRowsPurgedByAge) has every
 * batch narrowed to them, on every installation - a workflow run waiting on
 * a Sleep, an on-call run still paging, an AI run still going (#12205).
 * The table is told the batch's cutoff, so a row that goes with others - a
 * Code task's turns, a chat's runs - stays while one of them is not due.
 */
describe("rows still in flight", () => {
  const inFlight: (
    getQuery: (cutoff?: Date) => Record<string, unknown>,
  ) => FakeService = (
    getQuery: (cutoff?: Date) => Record<string, unknown>,
  ): FakeService => {
    // As WorkflowLogService says it: by overriding getRowsPurgedByAge.
    class RunsInFlight extends DatabaseService<BaseModel> {
      public constructor() {
        super(WorkflowLog as unknown as { new (): BaseModel });
        this.hardDeleteItemsOlderThanInDays("createdAt", 30);
      }

      public override getRowsPurgedByAge(cutoff?: Date): Query<BaseModel> {
        return getQuery(cutoff) as Query<BaseModel>;
      }
    }

    const service: FakeService = new RunsInFlight() as FakeService;
    service.hardDeleteBy = jest.fn<HardDeleteBy>(async (): Promise<number> => {
      return 3;
    });
    return service;
  };

  const workflowRunsInFlight: () => Record<string, unknown> = (): Record<
    string,
    unknown
  > => {
    return {
      workflowStatus: QueryHelper.notInOrNull([
        ...WORKFLOW_RUN_IN_FLIGHT_STATUSES,
      ]),
    };
  };

  test("a batch takes only the rows the table lets the purge take, older than its window", async () => {
    const service: FakeService = inFlight(workflowRunsInFlight);

    expect(await OlderRowsPurge.purgeBatch(service)).toBe(3);

    const request: DeleteBy<BaseModel> = requestOf(service);

    expect(Object.keys(request.query)).toEqual(["createdAt", "workflowStatus"]);
    expect(cutoffOf(request, "createdAt")).toEqual(
      new Date(START.getTime() - 30 * DAY_MS),
    );

    const status: FindOperator<unknown> = operatorOf(request, "workflowStatus");

    expect(status.getSql!("status")).toMatch(
      /^\(status NOT IN \(:\.\.\.\w+\) or status IS NULL\)$/,
    );
    expect(Object.values(status.objectLiteralParameters!)[0]).toEqual([
      "Scheduled",
      "Running",
      "Waiting",
    ]);
  });

  test("each batch gets operators of its own", async () => {
    let calls: number = 0;
    const service: FakeService = inFlight(() => {
      calls += 1;
      return workflowRunsInFlight();
    });

    await OlderRowsPurge.purgeBatch(service);
    await OlderRowsPurge.purgeBatch(service);

    expect(calls).toBe(2);
    expect(operatorOf(requestOf(service, 0), "workflowStatus")).not.toBe(
      operatorOf(requestOf(service, 1), "workflowStatus"),
    );
  });

  test("the table is told the batch's cutoff: the same instant the batch deletes before", async () => {
    const told: Array<Date | undefined> = [];
    const service: FakeService = inFlight((cutoff?: Date) => {
      told.push(cutoff);
      return workflowRunsInFlight();
    });

    await OlderRowsPurge.purgeBatch(service);

    expect(told).toEqual([new Date(START.getTime() - 30 * DAY_MS)]);
    expect(cutoffOf(requestOf(service), "createdAt")).toEqual(told[0]);
  });

  test("never narrows the age away: a condition on the window's own column is left out", async () => {
    const service: FakeService = inFlight(() => {
      return {
        createdAt: QueryHelper.greaterThan(new Date(0)),
        workflowStatus: QueryHelper.notInOrNull(["Waiting"]),
      };
    });

    await OlderRowsPurge.purgeBatch(service);

    const request: DeleteBy<BaseModel> = requestOf(service);

    expect(operatorOf(request, "createdAt").getSql!("created")).toMatch(
      /^\(created < :\w+\)$/,
    );
    expect(cutoffOf(request, "createdAt")).toEqual(
      new Date(START.getTime() - 30 * DAY_MS),
    );
  });

  test("a workflow run scheduled, running or waiting, and an on-call run waiting or paging, are in flight", () => {
    expect([...WORKFLOW_RUN_IN_FLIGHT_STATUSES]).toEqual([
      WorkflowStatus.Scheduled,
      WorkflowStatus.Running,
      WorkflowStatus.Waiting,
    ]);
    expect([...ON_CALL_POLICY_RUN_IN_FLIGHT_STATUSES]).toEqual([
      OnCallDutyPolicyStatus.Waiting,
      OnCallDutyPolicyStatus.Scheduled,
      OnCallDutyPolicyStatus.Started,
      OnCallDutyPolicyStatus.Executing,
    ]);
  });

  test("the workflow runs, on-call runs, security event connection runs and OneUptime AI's runs and chats the job walks say so; every other table lets it take every row due", () => {
    const workflowRuns: Record<
      string,
      FindOperator<unknown>
    > = (WorkflowLogService.getRowsPurgedByAge() || {}) as Record<
      string,
      FindOperator<unknown>
    >;
    const onCallRuns: Record<
      string,
      FindOperator<unknown>
    > = (OnCallDutyPolicyExecutionLogService.getRowsPurgedByAge() ||
      {}) as Record<string, FindOperator<unknown>>;
    const connectionRuns: Record<
      string,
      FindOperator<unknown>
    > = (SecurityEventConnectionRunService.getRowsPurgedByAge() ||
      {}) as Record<string, FindOperator<unknown>>;

    expect(Object.keys(workflowRuns)).toEqual(["workflowStatus"]);
    expect(
      Object.values(
        workflowRuns["workflowStatus"]!.objectLiteralParameters!,
      )[0],
    ).toEqual(["Scheduled", "Running", "Waiting"]);
    expect(Object.keys(onCallRuns)).toEqual(["status"]);
    expect(
      Object.values(onCallRuns["status"]!.objectLiteralParameters!)[0],
    ).toEqual(["Waiting", "Scheduled", "Started", "Executing"]);
    expect(Object.keys(connectionRuns)).toEqual(["status"]);
    expect(
      Object.values(connectionRuns["status"]!.objectLiteralParameters!)[0],
    ).toEqual(["queued", "running"]);

    const narrowed: Array<string> = [];

    for (const service of Services) {
      if (
        service instanceof DatabaseService &&
        (service as DatabaseService<BaseModel>).getRowsPurgedByAge() !== null
      ) {
        narrowed.push(
          (service as DatabaseService<BaseModel>).getModel().tableName!,
        );
      }
    }

    expect(narrowed.sort()).toEqual([
      "AIConversation",
      "AIRun",
      "OnCallDutyPolicyExecutionLog",
      "SecurityEventConnectionRun",
      "WorkflowLog",
    ]);
  });
});
