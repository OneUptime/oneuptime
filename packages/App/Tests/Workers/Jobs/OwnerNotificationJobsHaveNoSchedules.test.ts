import { EVERY_MINUTE } from "Common/Utils/CronTime";
import JobDictionary from "../../../FeatureSet/Workers/Utils/JobDictionary";
import { OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME } from "../../../FeatureSet/Workers/Utils/OwnerNotificationJobs";
import { describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE OWNER NOTIFICATION JOBS ADD NO SCHEDULES; THEIR DISPATCHER ADDS ONE
 * (#12153).
 *
 * Each of the 65 owner notification jobs added a schedule of its own, every
 * minute: 93,600 queue jobs a day, nearly all of which found nothing to
 * tell. Here every job file of the Workers that tells owners through the
 * owner backlogs or the delivery table registers its jobs through the real
 * RunCron, on a queue that records what it is asked to add: the only
 * schedule every minute among them is OwnerNotifications:Dispatch's, and
 * each owner notification job is registered to run when its dispatcher
 * queues it - with no run at startup either.
 */

interface MockRegistered {
  jobName: string;
  schedule: string;
}

// Declared before the hoisted jest.mock below, which may only close over "mock" names.
const mockRegistered: Array<MockRegistered> = [];
const mockAddJob: jest.Mock = jest.fn(
  async (): Promise<void> => {},
) as unknown as jest.Mock;

// The real RunCron, with each registration written down on the way through.
jest.mock("../../../FeatureSet/Workers/Utils/Cron", () => {
  const actual: Record<string, unknown> & {
    default: (jobName: string, options: unknown, run: unknown) => void;
  } = jest.requireActual("../../../FeatureSet/Workers/Utils/Cron") as Record<
    string,
    unknown
  > & {
    default: (jobName: string, options: unknown, run: unknown) => void;
  };

  return {
    ...actual,
    __esModule: true,
    default: (
      jobName: string,
      options: { schedule: string },
      run: unknown,
    ): void => {
      mockRegistered.push({ jobName: jobName, schedule: options.schedule });
      actual.default(jobName, options, run);
    },
  };
});

jest.mock("Common/Server/Infrastructure/Queue", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Infrastructure/Queue",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: {
      addJob: mockAddJob,
      removeRepeatableByName: jest.fn(async (): Promise<number> => {
        return 0;
      }),
    },
  };
});

// A process that works the queues registers its crons.
jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    DisableQueueWorkers: false,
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

const JOBS_FOLDER: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Workers/Jobs",
);

// What a job that tells owners through the owner backlogs or the delivery table uses.
const TELLS_OWNERS: RegExp =
  /OwnerNotificationBacklog\.|OwnerReminderBacklog\.|\btellOwnersAdded\b|\brunResourceOwnerAddedJob\b|OwnerNotificationDeliveries\.resume\(/;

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

for (const file of [
  ...OWNER_JOB_FILES,
  path.join(JOBS_FOLDER, "OwnerNotifications", "Dispatch.ts"),
]) {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  require(file);
}

// What RunCron asked the queue to add, by job: [queue, id, name, data, options].
function addsOf(
  options: (added: Record<string, unknown>) => boolean,
): Array<string> {
  return mockAddJob.mock.calls
    .filter((call: Array<unknown>): boolean => {
      return options((call[4] || {}) as Record<string, unknown>);
    })
    .map((call: Array<unknown>): string => {
      return String(call[2]);
    });
}

describe("the owner notification jobs, registered as a worker registers them", () => {
  const everyMinute: Array<string> = mockRegistered
    .filter((registered: MockRegistered): boolean => {
      return (
        registered.schedule === EVERY_MINUTE &&
        registered.jobName !== OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME
      );
    })
    .map((registered: MockRegistered): string => {
      return registered.jobName;
    });

  test("add no schedule every minute: the dispatcher adds the one", () => {
    expect(everyMinute.length).toBeGreaterThanOrEqual(65);

    expect(
      addsOf((options: Record<string, unknown>): boolean => {
        return options["scheduleAt"] === EVERY_MINUTE;
      }),
    ).toEqual([OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME]);
  });

  test("each is registered to run when its dispatcher queues it", () => {
    for (const jobName of everyMinute) {
      expect({ jobName, has: JobDictionary.has(jobName) }).toEqual({
        jobName,
        has: true,
      });
      expect({
        jobName,
        dispatched: JobDictionary.isDispatched(jobName),
      }).toEqual({ jobName, dispatched: true });
    }

    expect(
      JobDictionary.isDispatched(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME),
    ).toBe(false);
  });

  test("none adds a run at startup or anything else to the queue", () => {
    const addedByOwnerJobs: Array<string> = mockAddJob.mock.calls
      .map((call: Array<unknown>): string => {
        return String(call[2]);
      })
      .filter((jobName: string): boolean => {
        return everyMinute.includes(jobName);
      });

    expect(addedByOwnerJobs).toEqual([]);
  });

  test("a job run less often than every minute keeps its own schedule", () => {
    const lessOften: Array<string> = mockRegistered
      .filter((registered: MockRegistered): boolean => {
        return registered.schedule !== EVERY_MINUTE;
      })
      .map((registered: MockRegistered): string => {
        return registered.jobName;
      });

    for (const jobName of lessOften) {
      expect(JobDictionary.isDispatched(jobName)).toBe(false);
      expect(
        addsOf((options: Record<string, unknown>): boolean => {
          return Boolean(options["scheduleAt"]);
        }),
      ).toContain(jobName);
    }
  });
});
