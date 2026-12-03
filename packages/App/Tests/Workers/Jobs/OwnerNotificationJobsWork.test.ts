import Entities from "Common/Models/DatabaseModels/Index";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import DatabaseService from "Common/Server/Services/DatabaseService";
import OwnerNotificationDeliveryService from "Common/Server/Services/OwnerNotificationDeliveryService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import ServerProducts from "Common/Server/Utils/ServerProducts/ServerProducts";
import ObjectID from "Common/Types/ObjectID";
import { OwnerNotificationKind } from "Common/Types/Notification/OwnerNotificationDelivery";
import ProductKey from "Common/Types/Product/ProductKey";
import { ServerProductOffReason } from "Common/Types/Product/ServerProducts";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import { CronOptions } from "../../../FeatureSet/Workers/Utils/Cron";
import OwnerNotificationDispatch, {
  OwnerNotificationProbe,
} from "../../../FeatureSet/Workers/Utils/OwnerNotificationDispatch";
import OwnerNotificationJobs, {
  DispatchedOwnerNotificationJob,
  OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
  OwnerNotificationRows,
} from "../../../FeatureSet/Workers/Utils/OwnerNotificationJobs";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource } from "Common/node_modules/typeorm";
import fs from "fs";
import path from "path";

/*
 * EVERY OWNER NOTIFICATION JOB IS RUN BY THE DISPATCHER, WHICH LOOKS FOR
 * EXACTLY WHAT THE JOB READS (#12153).
 *
 * The owner notification jobs have no schedules of their own any more: one
 * job a minute looks for the work of all of them, in one statement, and
 * queues the ones that have some (OwnerNotificationJobs,
 * OwnerNotificationDispatch). A job runs only when a row of what it says it
 * reads - where it registers, whenThereIsWork - is there, or a notification
 * of a kind it says it resumes was left part way. Were a job to read a
 * table, or a condition, it does not say, the dispatcher would never look
 * there, and nobody would be told of what is there. So here every job runs
 * with nothing to tell - its services answer every read with nothing - at
 * a minute held still, and:
 *
 *   - the rows it reads to find what to tell - each table, by its query -
 *     are exactly the rows it says, and it reads nothing else;
 *   - the kinds of notification it resumes, and the feed items it writes
 *     again, are exactly the kinds it says;
 *   - it waits for products switched off on the server (isOff) exactly
 *     when its run reads nothing because of them;
 *   - the dispatcher writes what each says as SQL, every row of it;
 *   - every job of the Workers that runs every minute and tells owners
 *     through the owner backlogs or the delivery table is one of them, run
 *     by the dispatcher - and the dispatcher itself has a schedule, every
 *     minute.
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

interface MockCapturedJob {
  jobName: string;
  file: string;
  options: CronOptions;
  run: CronHandler;
}

// Declared before the hoisted jest.mock below, which may only close over "mock" names.
const mockCapturedJobs: Array<MockCapturedJob> = [];
const mockLoading: { file: string } = { file: "" };

jest.mock("../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: CronOptions, runFunction: CronHandler) => {
        mockCapturedJobs.push({
          jobName: jobName,
          file: mockLoading.file,
          options: options,
          run: runFunction,
        });
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

// A pre-existing TS5.9 diagnostic in PasswordHash fails any suite that loads it.
jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: { hash: jest.fn(), verify: jest.fn() },
  };
});

// What is switched off on the server, as each test says.
jest.mock("Common/Server/Utils/ServerProducts/ServerProducts", () => {
  return {
    __esModule: true,
    default: {
      getOffProductOfServerWorkTable: jest.fn(),
      getOffReasonOfServerWork: jest.fn(),
    },
  };
});

const JOBS_FOLDER: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Workers/Jobs",
);

// What a job that tells owners through the owner backlogs or the delivery table uses.
const TELLS_OWNERS: RegExp =
  /OwnerNotificationBacklog\.|OwnerReminderBacklog\.|\btellOwnersAdded\b|\brunResourceOwnerAddedJob\b|OwnerNotificationDeliveries\.resume\(|OwnerNotificationJobs\.whenThereIsWork\(/;

function sourceFilesUnder(folder: string): Array<string> {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
    const entryPath: string = path.join(folder, entry.name);

    if (entry.isDirectory()) {
      files.push(...sourceFilesUnder(entryPath));
    } else if (entry.name.endsWith(".ts") && !entry.name.endsWith(".d.ts")) {
      files.push(entryPath);
    }
  }

  return files.sort();
}

const OWNER_JOB_FILES: Array<string> = sourceFilesUnder(JOBS_FOLDER).filter(
  (file: string): boolean => {
    return TELLS_OWNERS.test(fs.readFileSync(file, "utf8"));
  },
);

const DISPATCH_JOB_FILE: string = path.join(
  JOBS_FOLDER,
  "OwnerNotifications",
  "Dispatch.ts",
);

// Each job file registers its jobs as it loads: RunCron (mocked above) records them.
for (const file of [...OWNER_JOB_FILES, DISPATCH_JOB_FILE]) {
  mockLoading.file = path.relative(JOBS_FOLDER, file);
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  require(file);
}

/*
 * What RunCron does with a job's dispatcher (Cron.dispatch): hands it the
 * job, on the queue its schedule used. Every owner job is on the Worker
 * queue (resolveCronQueueName).
 */
for (const job of mockCapturedJobs) {
  job.options.dispatchedBy?.add({
    jobName: job.jobName,
    queueName: QueueName.Worker,
    schedule: job.options.schedule,
  });
}

const DISPATCHED: Array<DispatchedOwnerNotificationJob> =
  OwnerNotificationJobs.getJobs();

function capturedJob(jobName: string): MockCapturedJob {
  const job: MockCapturedJob | undefined = mockCapturedJobs.find(
    (captured: MockCapturedJob): boolean => {
      return captured.jobName === jobName;
    },
  );

  if (!job) {
    throw new Error(`${jobName} did not register.`);
  }

  return job;
}

function dispatchedJob(jobName: string): DispatchedOwnerNotificationJob {
  const job: DispatchedOwnerNotificationJob | undefined = DISPATCHED.find(
    (dispatched: DispatchedOwnerNotificationJob): boolean => {
      return dispatched.jobName === jobName;
    },
  );

  if (!job) {
    throw new Error(`${jobName} is not run by the dispatcher.`);
  }

  return job;
}

// The minute every job runs at here, held still.
const NOW: Date = new Date("2026-12-03T10:15:30.000Z");

type AnyFunction = (...args: Array<unknown>) => unknown;

interface Read {
  method: string;
  table: string;
  query: unknown;
}

const reads: Array<Read> = [];
const kindsResumed: Array<OwnerNotificationKind> = [];
const kindsOfFeedItemsWrittenAgain: Array<OwnerNotificationKind> = [];

function tableOf(service: DatabaseService<BaseModel>): string {
  return String(service.getModel().tableName);
}

// TypeORM's FindOperator, whichever copy of TypeORM made it.
interface FindOperatorLike {
  type: string;
  value: unknown;
  objectLiteralParameters?: Record<string, unknown> | undefined;
  getSql?: ((alias: string) => string) | undefined;
}

function isFindOperator(value: unknown): value is FindOperatorLike {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as Record<string, unknown>)["@instanceof"] ===
      Symbol.for("FindOperator")
  );
}

/*
 * A query as a value to compare: a condition QueryHelper writes (a Raw
 * operator, its SQL and its parameters) by what it says, not by the
 * parameter names each call makes up.
 */
function canonical(value: unknown): unknown {
  if (isFindOperator(value)) {
    const parameters: Record<string, unknown> =
      value.objectLiteralParameters || {};
    const names: Array<string> = Object.keys(parameters);
    let sql: string | undefined =
      typeof value.getSql === "function" ? value.getSql("column") : undefined;

    names.forEach((name: string, index: number): void => {
      sql = sql?.replace(
        new RegExp(`:${name}(?![A-Za-z0-9_])`, "g"),
        `:parameter${index}`,
      );
    });

    return {
      operator: value.type,
      sql: sql,
      parameters: names.map((name: string): unknown => {
        return canonical(parameters[name]);
      }),
      value: canonical(value.value),
    };
  }

  if (value instanceof Date) {
    return { date: value.toISOString() };
  }

  if (value instanceof ObjectID) {
    return { id: value.toString() };
  }

  if (Array.isArray(value)) {
    return value.map(canonical);
  }

  if (typeof value === "object" && value !== null) {
    const result: Record<string, unknown> = {};

    for (const key of Object.keys(value).sort()) {
      result[key] = canonical((value as Record<string, unknown>)[key]);
    }

    return result;
  }

  return value;
}

function describeRows(table: string, query: unknown): string {
  return JSON.stringify({ table: table, query: canonical(query) });
}

function declaredRows(job: DispatchedOwnerNotificationJob): Array<string> {
  return job.work
    .rows(NOW)
    .map((rows: OwnerNotificationRows): string => {
      return describeRows(tableOf(rows.service), rows.query);
    })
    .sort();
}

// The rows a run read to find what to tell: findBy and findAllBy.
function rowsRead(): Array<string> {
  return reads
    .filter((read: Read): boolean => {
      return read.method === "findBy" || read.method === "findAllBy";
    })
    .map((read: Read): string => {
      return describeRows(read.table, read.query);
    })
    .sort();
}

function otherReads(): Array<string> {
  return reads
    .filter((read: Read): boolean => {
      return read.method !== "findBy" && read.method !== "findAllBy";
    })
    .map((read: Read): string => {
      return `${read.method} of ${read.table}`;
    });
}

function uniqueSorted(
  kinds: Array<OwnerNotificationKind>,
): Array<OwnerNotificationKind> {
  return Array.from(new Set<OwnerNotificationKind>(kinds)).sort();
}

function forgetRuns(): void {
  reads.length = 0;
  kindsResumed.length = 0;
  kindsOfFeedItemsWrittenAgain.length = 0;
  (logger.error as unknown as jest.Mock).mockClear();
}

const offProductOfTable: jest.Mock =
  ServerProducts.getOffProductOfServerWorkTable as unknown as jest.Mock;

function switchEveryProduct(on: boolean): void {
  offProductOfTable.mockReset();
  offProductOfTable.mockImplementation(async (): Promise<unknown> => {
    return on
      ? null
      : {
          product: ProductKey.Hosts,
          reason: ServerProductOffReason.SwitchedOff,
        };
  });
}

describe("the owner notification jobs the dispatcher runs", () => {
  beforeAll(() => {
    // Only the clock: every other timer runs as it does.
    jest.useFakeTimers({
      now: NOW,
      doNotFake: [
        "hrtime",
        "nextTick",
        "performance",
        "queueMicrotask",
        "requestAnimationFrame",
        "cancelAnimationFrame",
        "requestIdleCallback",
        "cancelIdleCallback",
        "setImmediate",
        "clearImmediate",
        "setInterval",
        "clearInterval",
        "setTimeout",
        "clearTimeout",
      ],
    });

    const prototype: Record<string, AnyFunction> =
      DatabaseService.prototype as unknown as Record<string, AnyFunction>;

    const answers: Record<string, () => unknown> = {
      findBy: (): unknown => {
        return [];
      },
      findAllBy: (): unknown => {
        return [];
      },
      findOneBy: (): unknown => {
        return null;
      },
      findOneById: (): unknown => {
        return null;
      },
      countBy: (): unknown => {
        return {
          toNumber: (): number => {
            return 0;
          },
        };
      },
    };

    for (const method of Object.keys(answers)) {
      jest.spyOn(prototype, method).mockImplementation(async function (
        this: DatabaseService<BaseModel>,
        ...args: Array<unknown>
      ): Promise<unknown> {
        const options: { query?: unknown } | undefined = args[0] as
          | { query?: unknown }
          | undefined;

        reads.push({
          method: method,
          table: tableOf(this),
          query: options?.query,
        });

        return answers[method]!();
      } as AnyFunction);
    }

    jest
      .spyOn(OwnerNotificationDeliveryService, "findLeftPartWay")
      .mockImplementation(
        async (data: {
          kinds: Array<OwnerNotificationKind>;
        }): Promise<Array<never>> => {
          kindsResumed.push(...data.kinds);
          return [];
        },
      );

    jest
      .spyOn(OwnerNotificationDeliveryService, "findFeedItemsLeftUnwritten")
      .mockImplementation(
        async (data: {
          kinds: Array<OwnerNotificationKind>;
        }): Promise<Array<never>> => {
          kindsOfFeedItemsWrittenAgain.push(...data.kinds);
          return [];
        },
      );
  });

  afterAll(() => {
    jest.restoreAllMocks();
    jest.useRealTimers();
  });

  beforeEach(() => {
    switchEveryProduct(true);
    forgetRuns();
  });

  test("are every job of the Workers that runs every minute and tells owners, and each runs every minute", () => {
    const everyMinute: Array<string> = mockCapturedJobs
      .filter((job: MockCapturedJob): boolean => {
        return (
          job.jobName !== OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME &&
          job.options.schedule === EVERY_MINUTE
        );
      })
      .map((job: MockCapturedJob): string => {
        return job.jobName;
      })
      .sort();

    const notDispatched: Array<string> = mockCapturedJobs
      .filter((job: MockCapturedJob): boolean => {
        return (
          job.options.schedule === EVERY_MINUTE &&
          job.jobName !== OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME &&
          !job.options.dispatchedBy
        );
      })
      .map((job: MockCapturedJob): string => {
        return `${job.jobName} (${job.file})`;
      });

    // A job that runs every minute to tell owners, with a schedule of its own.
    expect(notDispatched).toEqual([]);

    expect(
      DISPATCHED.map((job: DispatchedOwnerNotificationJob): string => {
        return job.jobName;
      }).sort(),
    ).toEqual(everyMinute);

    // A job run less often would be run every minute: none is.
    for (const job of mockCapturedJobs) {
      if (job.options.dispatchedBy) {
        expect({ job: job.jobName, schedule: job.options.schedule }).toEqual({
          job: job.jobName,
          schedule: EVERY_MINUTE,
        });
        expect(job.options.dispatchedBy.jobName).toBe(
          OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
        );
      }
    }

    // The 65 of #12153, and no job registered twice.
    expect(DISPATCHED.length).toBeGreaterThanOrEqual(65);
    expect(new Set<string>(everyMinute).size).toBe(everyMinute.length);
  });

  test("the dispatcher has a schedule of its own, every minute, and no run at startup", () => {
    const dispatcher: MockCapturedJob = capturedJob(
      OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
    );

    expect(dispatcher.file).toBe(
      path.join("OwnerNotifications", "Dispatch.ts"),
    );
    expect(dispatcher.options.schedule).toBe(EVERY_MINUTE);
    expect(dispatcher.options.runOnStartup).toBe(false);
    expect(dispatcher.options.dispatchedBy).toBeUndefined();
  });

  describe.each(
    DISPATCHED.map((job: DispatchedOwnerNotificationJob): [string] => {
      return [job.jobName];
    }),
  )("%s", (jobName: string) => {
    test("with nothing to tell, reads exactly the rows it says it reads, and resumes exactly the kinds it says", async () => {
      const job: DispatchedOwnerNotificationJob = dispatchedJob(jobName);

      await capturedJob(jobName).run(JobDeadline.none());

      expect(rowsRead()).toEqual(declaredRows(job));
      // Nothing else is read with nothing to tell.
      expect(otherReads()).toEqual([]);

      expect(uniqueSorted(kindsResumed)).toEqual(uniqueSorted(job.work.kinds));
      expect(uniqueSorted(kindsOfFeedItemsWrittenAgain)).toEqual(
        uniqueSorted(job.work.kinds),
      );

      // Every read answered: none failed and was passed over.
      expect(logger.error).not.toHaveBeenCalled();
    });

    test("says it waits for a product switched off exactly when its run reads nothing because of it", async () => {
      const job: DispatchedOwnerNotificationJob = dispatchedJob(jobName);

      switchEveryProduct(false);

      const waits: boolean = job.work.isOff ? await job.work.isOff() : false;
      const tablesAskedByIsOff: Array<unknown> =
        offProductOfTable.mock.calls.map((call: Array<unknown>): unknown => {
          return call[0];
        });
      offProductOfTable.mockClear();

      await capturedJob(jobName).run(JobDeadline.none());

      const readNothing: boolean =
        reads.length === 0 &&
        kindsResumed.length === 0 &&
        kindsOfFeedItemsWrittenAgain.length === 0;

      expect(waits).toBe(readNothing);

      // It asks of the same table as its run does.
      expect(tablesAskedByIsOff).toEqual(
        offProductOfTable.mock.calls.map((call: Array<unknown>): unknown => {
          return call[0];
        }),
      );
    });
  });
});

describe("the dispatcher's statement for every owner notification job", () => {
  let dataSource: DataSource;

  beforeAll(async () => {
    // TypeORM's metadata of every table, built without a database.
    dataSource = new DataSource({
      type: "postgres",
      entities: Entities,
      synchronize: false,
    });
    await (
      dataSource as unknown as { buildMetadatas: () => Promise<void> }
    ).buildMetadatas();

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(dataSource as never);
  });

  afterAll(() => {
    jest.restoreAllMocks();
  });

  test("writes every row each job says it reads as SQL, each with its own parameters", () => {
    (logger.error as unknown as jest.Mock).mockClear();

    const probe: OwnerNotificationProbe = OwnerNotificationDispatch.getProbe({
      now: NOW,
      jobs: DISPATCHED,
    });

    // No job the dispatcher could not look for, and so would run every minute.
    expect(
      probe.unprobed.map((job: DispatchedOwnerNotificationJob): string => {
        return job.jobName;
      }),
    ).toEqual([]);
    expect(logger.error).not.toHaveBeenCalled();

    // One part for each table of each job.
    const rowsSaid: number = DISPATCHED.reduce(
      (count: number, job: DispatchedOwnerNotificationJob): number => {
        return count + job.work.rows(NOW).length;
      },
      0,
    );
    expect(probe.sourceJobs).toHaveLength(rowsSaid);

    // Every job is looked for.
    expect(new Set<DispatchedOwnerNotificationJob>(probe.sourceJobs).size).toBe(
      DISPATCHED.length,
    );

    // Every parameter bound, and every one used.
    const positions: Array<number> = Array.from(
      probe.sql.matchAll(/\$(\d+)/g),
    ).map((match: RegExpMatchArray): number => {
      return Number(match[1]);
    });
    expect(Math.max(...positions)).toBe(probe.parameters.length);
    expect(new Set<number>(positions).size).toBe(probe.parameters.length);

    // Each table's part is a read of that table, leaving out deleted rows.
    for (const job of DISPATCHED) {
      for (const rows of job.work.rows(NOW)) {
        expect(probe.sql).toContain(`FROM "${tableOf(rows.service)}"`);
      }
    }
    expect(probe.sql).toContain(`"pending"."deletedAt" IS NULL`);
  });
});
