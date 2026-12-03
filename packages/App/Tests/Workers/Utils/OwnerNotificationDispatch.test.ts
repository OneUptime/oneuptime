import Entities from "Common/Models/DatabaseModels/Index";
import Incident from "Common/Models/DatabaseModels/Incident";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "Common/Server/Infrastructure/Queue";
import IncidentInternalNoteService from "Common/Server/Services/IncidentInternalNoteService";
import IncidentOwnerTeamService from "Common/Server/Services/IncidentOwnerTeamService";
import IncidentOwnerUserService from "Common/Server/Services/IncidentOwnerUserService";
import IncidentPublicNoteService from "Common/Server/Services/IncidentPublicNoteService";
import IncidentService from "Common/Server/Services/IncidentService";
import logger from "Common/Server/Utils/Logger";
import OwnerNotificationDeliveries from "Common/Server/Utils/Notification/OwnerNotificationDeliveries";
import { OwnerNotificationKind } from "Common/Types/Notification/OwnerNotificationDelivery";
import OwnerNotificationDispatch, {
  OwnerNotificationProbe,
} from "../../../FeatureSet/Workers/Utils/OwnerNotificationDispatch";
import {
  DispatchedOwnerNotificationJob,
  OwnerNotificationRows,
  rowsOf,
} from "../../../FeatureSet/Workers/Utils/OwnerNotificationJobs";
import OwnerReminderBacklog from "../../../FeatureSet/Workers/Utils/OwnerReminderBacklog";
import { ownersAddedWork } from "../../../FeatureSet/Workers/Utils/OwnersAdded";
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

/*
 * THE OWNER NOTIFICATION JOBS' DISPATCHER (#12153): every minute, one
 * statement looks for the work of every owner notification job, and each
 * job that has some is queued, as its schedule queued it.
 *
 * TypeORM writes each job's reads as SQL here, from the real metadata,
 * built without a database; Postgres's answer and the queue are played as
 * each test says (OwnerNotificationDispatchPostgres.test.ts asks a real
 * Postgres, OwnerNotificationRunsValkey.test.ts queues on a real Valkey).
 *
 *   - with nothing to tell, one statement, and nothing queued;
 *   - a job is queued when a row of one of its tables is there, or one of
 *     its kinds was left part way, under its own name, on its queue, with
 *     its name as the deduplication id - never beside a run of it still
 *     waiting or going - and ahead of the jobs waiting there;
 *   - a job whose products are all switched off waits; whether it waits is
 *     asked only once it has work, and a job is run when that cannot be
 *     told;
 *   - every job runs when the statement fails, a job whose rows cannot be
 *     written as SQL runs anyway, and nothing is queued without a
 *     database;
 *   - the statement binds the time a notification left part way is
 *     resumed after, then each table's own parameters, renumbered.
 */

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

jest.mock("Common/Server/Infrastructure/Queue", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Infrastructure/Queue",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: {
      addJobs: jest.fn(async (): Promise<Array<unknown>> => {
        return [];
      }),
    },
  };
});

type AnyMock = jest.Mock;

const addJobs: AnyMock = Queue.addJobs as unknown as AnyMock;

const NOW: Date = new Date("2026-12-03T10:15:30.000Z");
const MINUTE: number = 60 * 1000;
const MINUTE_OF_NOW: number = Math.floor(NOW.getTime() / MINUTE);

const NOTE_JOB_NAME: string = "IncidentOwner:SendsNotePostedEmail";
const REMINDER_JOB_NAME: string = "IncidentOwner:SendUnresolvedReminder";
const OWNERS_JOB_NAME: string = "IncidentOwner:SendOwnerAddedEmail";

// Two tables: the sources 0 and 1 of the statement, when it comes first.
function noteJob(): DispatchedOwnerNotificationJob {
  return {
    jobName: NOTE_JOB_NAME,
    queueName: QueueName.Worker,
    work: {
      kinds: [
        OwnerNotificationKind.IncidentPublicNotePosted,
        OwnerNotificationKind.IncidentInternalNotePosted,
      ],
      rows: (): Array<OwnerNotificationRows> => {
        return [
          rowsOf(IncidentPublicNoteService, {
            isOwnerNotified: false,
            isPublished: true,
          }),
          rowsOf(IncidentInternalNoteService, { isOwnerNotified: false }),
        ];
      },
    },
  };
}

// One table, read as of the minute: the source 2.
function reminderJob(): DispatchedOwnerNotificationJob {
  return {
    jobName: REMINDER_JOB_NAME,
    queueName: QueueName.Worker,
    work: {
      kinds: [OwnerNotificationKind.IncidentReminder],
      rows: (now: Date): Array<OwnerNotificationRows> => {
        return [
          rowsOf(
            IncidentService,
            OwnerReminderBacklog.getDueQuery<Incident>(now),
          ),
        ];
      },
    },
  };
}

// Its team rows and user rows: the sources 3 and 4.
function ownersJob(
  isOff?: (() => Promise<boolean>) | undefined,
): DispatchedOwnerNotificationJob {
  return {
    jobName: OWNERS_JOB_NAME,
    queueName: QueueName.Worker,
    work: ownersAddedWork({
      kind: OwnerNotificationKind.IncidentOwnerAdded,
      teamService: IncidentOwnerTeamService,
      userService: IncidentOwnerUserService,
      isOff: isOff,
    }),
  };
}

function namesOf(jobs: Array<DispatchedOwnerNotificationJob>): Array<string> {
  return jobs.map((job: DispatchedOwnerNotificationJob): string => {
    return job.jobName;
  });
}

// A run queued as the dispatcher queues it: see queueRuns.
function runOf(
  jobName: string,
  minute: number = MINUTE_OF_NOW,
): QueueBulkJobInput {
  return {
    jobId: `owner-notification-run-${jobName}-${minute}`,
    jobName: jobName,
    data: {},
    options: {
      deduplication: {
        id: `owner-notification-run-${jobName}`,
      },
      // Ahead of the jobs waiting: the dispatcher's run waited its turn.
      lifo: true,
    },
  };
}

// The positional parameters a piece of SQL names, in order.
function positionsIn(sql: string): Array<number> {
  return Array.from(sql.matchAll(/\$(\d+)/g)).map(
    (match: RegExpMatchArray): number => {
      return Number(match[1]);
    },
  );
}

describe("the owner notification jobs' dispatcher", () => {
  let dataSource: DataSource;
  let answer: () => Promise<
    Array<{ source: number | null; kind: string | null }>
  >;
  let query: AnyMock;
  let isConnected: AnyMock;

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

    isConnected = jest
      .spyOn(PostgresAppInstance, "isConnected")
      .mockReturnValue(true) as unknown as AnyMock;
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(dataSource as never);

    // Postgres's answer, as each test says.
    query = jest
      .spyOn(dataSource, "query")
      .mockImplementation((): Promise<never> => {
        return answer() as Promise<never>;
      }) as unknown as AnyMock;
  });

  afterAll(() => {
    jest.restoreAllMocks();
  });

  beforeEach(() => {
    answer = async () => {
      return [];
    };
    isConnected.mockReturnValue(true);
    query.mockClear();
    addJobs.mockClear();
    (logger.error as unknown as AnyMock).mockClear();
    (logger.warn as unknown as AnyMock).mockClear();
  });

  test("with nothing to tell, looks once, in one statement, and queues nothing", async () => {
    const isOff: AnyMock = jest.fn(async (): Promise<boolean> => {
      return false;
    }) as unknown as AnyMock;

    const queued: Array<DispatchedOwnerNotificationJob> =
      await OwnerNotificationDispatch.dispatch({
        now: NOW,
        jobs: [noteJob(), reminderJob(), ownersJob(isOff as never)],
      });

    expect(queued).toEqual([]);
    expect(query).toHaveBeenCalledTimes(1);
    expect(addJobs).not.toHaveBeenCalled();
    // Whether a job waits is no question while it has nothing to do.
    expect(isOff).not.toHaveBeenCalled();
  });

  test("asks Postgres the statement, with its parameters", async () => {
    const jobs: Array<DispatchedOwnerNotificationJob> = [
      noteJob(),
      reminderJob(),
      ownersJob(),
    ];

    await OwnerNotificationDispatch.dispatch({ now: NOW, jobs: jobs });

    const probe: OwnerNotificationProbe = OwnerNotificationDispatch.getProbe({
      now: NOW,
      jobs: jobs,
    });

    expect(query).toHaveBeenCalledWith(probe.sql, probe.parameters);
  });

  test("queues each job a row of whose tables is there, under its own name, on its queue, never beside a run of it still waiting or going", async () => {
    answer = async () => {
      // The note job's private notes, and the owners job's user rows.
      return [
        { source: 1, kind: null },
        { source: 4, kind: null },
      ];
    };

    const queued: Array<DispatchedOwnerNotificationJob> =
      await OwnerNotificationDispatch.dispatch({
        now: NOW,
        jobs: [noteJob(), reminderJob(), ownersJob()],
      });

    expect(namesOf(queued)).toEqual([NOTE_JOB_NAME, OWNERS_JOB_NAME]);
    expect(addJobs).toHaveBeenCalledTimes(1);
    expect(addJobs).toHaveBeenCalledWith(QueueName.Worker, [
      runOf(NOTE_JOB_NAME),
      runOf(OWNERS_JOB_NAME),
    ]);
  });

  test("queues a job one of whose kinds a stopped run left part way, though none of its rows is there", async () => {
    answer = async () => {
      return [
        { source: null, kind: OwnerNotificationKind.IncidentReminder },
        // A kind no job here resumes.
        { source: null, kind: OwnerNotificationKind.AlertReminder },
      ];
    };

    const queued: Array<DispatchedOwnerNotificationJob> =
      await OwnerNotificationDispatch.dispatch({
        now: NOW,
        jobs: [noteJob(), reminderJob(), ownersJob()],
      });

    expect(namesOf(queued)).toEqual([REMINDER_JOB_NAME]);
    expect(addJobs).toHaveBeenCalledWith(QueueName.Worker, [
      runOf(REMINDER_JOB_NAME),
    ]);
  });

  test("queues a job found more than once once", async () => {
    answer = async () => {
      return [
        { source: 0, kind: null },
        { source: 1, kind: null },
        { source: null, kind: OwnerNotificationKind.IncidentPublicNotePosted },
        {
          source: null,
          kind: OwnerNotificationKind.IncidentInternalNotePosted,
        },
      ];
    };

    await OwnerNotificationDispatch.dispatch({
      now: NOW,
      jobs: [noteJob(), reminderJob(), ownersJob()],
    });

    expect(addJobs).toHaveBeenCalledWith(QueueName.Worker, [
      runOf(NOTE_JOB_NAME),
    ]);
  });

  test("a minute later, queues a job under a new id, and the same deduplication id", async () => {
    answer = async () => {
      return [{ source: 2, kind: null }];
    };

    await OwnerNotificationDispatch.dispatch({
      now: NOW,
      jobs: [noteJob(), reminderJob()],
    });
    await OwnerNotificationDispatch.dispatch({
      now: new Date(NOW.getTime() + MINUTE),
      jobs: [noteJob(), reminderJob()],
    });

    expect(addJobs.mock.calls).toEqual([
      [QueueName.Worker, [runOf(REMINDER_JOB_NAME, MINUTE_OF_NOW)]],
      [QueueName.Worker, [runOf(REMINDER_JOB_NAME, MINUTE_OF_NOW + 1)]],
    ]);
  });

  test("queues the jobs of each queue on that queue", async () => {
    answer = async () => {
      return [
        { source: 0, kind: null },
        { source: 2, kind: null },
      ];
    };

    const elsewhere: DispatchedOwnerNotificationJob = {
      ...reminderJob(),
      queueName: QueueName.WorkerNotifications,
    };

    await OwnerNotificationDispatch.dispatch({
      now: NOW,
      jobs: [noteJob(), elsewhere],
    });

    expect(addJobs).toHaveBeenCalledTimes(2);
    expect(addJobs).toHaveBeenCalledWith(QueueName.Worker, [
      runOf(NOTE_JOB_NAME),
    ]);
    expect(addJobs).toHaveBeenCalledWith(QueueName.WorkerNotifications, [
      runOf(REMINDER_JOB_NAME),
    ]);
  });

  test("leaves out a job with work whose products are all switched off, asking once", async () => {
    const isOff: AnyMock = jest.fn(async (): Promise<boolean> => {
      return true;
    }) as unknown as AnyMock;

    answer = async () => {
      return [
        { source: 3, kind: null },
        { source: 4, kind: null },
      ];
    };

    const queued: Array<DispatchedOwnerNotificationJob> =
      await OwnerNotificationDispatch.dispatch({
        now: NOW,
        jobs: [noteJob(), ownersJob(isOff as never)],
      });

    expect(queued).toEqual([]);
    expect(isOff).toHaveBeenCalledTimes(1);
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("runs a job with work whose products are on", async () => {
    answer = async () => {
      return [{ source: 3, kind: null }];
    };

    const queued: Array<DispatchedOwnerNotificationJob> =
      await OwnerNotificationDispatch.dispatch({
        now: NOW,
        jobs: [
          noteJob(),
          ownersJob((async (): Promise<boolean> => {
            return false;
          }) as never),
        ],
      });

    expect(namesOf(queued)).toEqual([OWNERS_JOB_NAME]);
  });

  test("runs a job when it cannot tell whether the job waits: the job asks again itself", async () => {
    answer = async () => {
      // The owners job's user rows: it is the only job here.
      return [{ source: 1, kind: null }];
    };

    const queued: Array<DispatchedOwnerNotificationJob> =
      await OwnerNotificationDispatch.dispatch({
        now: NOW,
        jobs: [
          ownersJob((async (): Promise<boolean> => {
            throw new Error("the products could not be read");
          }) as never),
        ],
      });

    expect(namesOf(queued)).toEqual([OWNERS_JOB_NAME]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("runs every job when it cannot look, as their schedules ran them", async () => {
    answer = async () => {
      throw new Error("canceling statement due to statement timeout");
    };

    const queued: Array<DispatchedOwnerNotificationJob> =
      await OwnerNotificationDispatch.dispatch({
        now: NOW,
        jobs: [noteJob(), reminderJob(), ownersJob()],
      });

    expect(namesOf(queued)).toEqual([
      NOTE_JOB_NAME,
      REMINDER_JOB_NAME,
      OWNERS_JOB_NAME,
    ]);
    expect(addJobs).toHaveBeenCalledWith(QueueName.Worker, [
      runOf(NOTE_JOB_NAME),
      runOf(REMINDER_JOB_NAME),
      runOf(OWNERS_JOB_NAME),
    ]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("looks for nothing and queues nothing without a database, where no job could read either", async () => {
    isConnected.mockReturnValue(false);

    const queued: Array<DispatchedOwnerNotificationJob> =
      await OwnerNotificationDispatch.dispatch({
        now: NOW,
        jobs: [noteJob(), reminderJob(), ownersJob()],
      });

    expect(queued).toEqual([]);
    expect(query).not.toHaveBeenCalled();
    expect(addJobs).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalled();
  });

  test("runs a job whose rows cannot be written as SQL, and still looks for the others", async () => {
    const broken: DispatchedOwnerNotificationJob = {
      jobName: "Broken:Job",
      queueName: QueueName.Worker,
      work: {
        kinds: [],
        rows: (): Array<OwnerNotificationRows> => {
          throw new Error("no such column");
        },
      },
    };

    const queued: Array<DispatchedOwnerNotificationJob> =
      await OwnerNotificationDispatch.dispatch({
        now: NOW,
        jobs: [noteJob(), broken, reminderJob()],
      });

    expect(namesOf(queued)).toEqual(["Broken:Job"]);
    expect(query).toHaveBeenCalledTimes(1);
    expect(logger.error).toHaveBeenCalled();

    const probe: OwnerNotificationProbe = OwnerNotificationDispatch.getProbe({
      now: NOW,
      jobs: [noteJob(), broken, reminderJob()],
    });

    expect(namesOf(probe.unprobed)).toEqual(["Broken:Job"]);
    expect(namesOf(probe.sourceJobs)).toEqual([
      NOTE_JOB_NAME,
      NOTE_JOB_NAME,
      REMINDER_JOB_NAME,
    ]);
  });

  test("with no jobs, asks nothing", async () => {
    expect(
      await OwnerNotificationDispatch.dispatch({ now: NOW, jobs: [] }),
    ).toEqual([]);
    expect(query).not.toHaveBeenCalled();
  });

  describe("the statement", () => {
    test("binds the time a notification left part way is resumed after, then each table's parameters, numbered after those before it", () => {
      const probe: OwnerNotificationProbe = OwnerNotificationDispatch.getProbe({
        now: NOW,
        jobs: [noteJob(), reminderJob(), ownersJob()],
      });

      // A notification no run set out on for two minutes is resumed.
      expect(probe.parameters[0]).toEqual(
        OwnerNotificationDeliveries.getLeftAloneSince(NOW),
      );
      expect(probe.parameters[0]).toEqual(new Date(NOW.getTime() - 2 * MINUTE));

      expect(namesOf(probe.sourceJobs)).toEqual([
        NOTE_JOB_NAME,
        NOTE_JOB_NAME,
        REMINDER_JOB_NAME,
        OWNERS_JOB_NAME,
        OWNERS_JOB_NAME,
      ]);

      const parts: Array<string> = probe.sql.split("\nUNION ALL\n");
      expect(parts).toHaveLength(6);

      // The kinds left part way, or with their feed item unwritten.
      expect(parts[0]).toContain(`"status" = 'Pending'`);
      expect(parts[0]).toContain(`"feedStatus" = 'Pending'`);
      expect(positionsIn(parts[0]!)).toEqual([1, 1]);

      const tables: Array<string> = [
        "IncidentPublicNote",
        "IncidentInternalNote",
        "Incident",
        "IncidentOwnerTeam",
        "IncidentOwnerUser",
      ];

      tables.forEach((table: string, index: number): void => {
        const part: string = parts[index + 1]!;

        expect(part.startsWith(`SELECT ${index}::integer AS "source"`)).toBe(
          true,
        );
        expect(part).toContain(
          `WHERE EXISTS (SELECT 1 FROM "${table}" "pending"`,
        );
        // The rows the job's read leaves out, left out here too.
        expect(part).toContain(`"pending"."deletedAt" IS NULL`);
      });

      // Each part's own parameters, numbered on from those before.
      expect(parts.slice(1).map(positionsIn)).toEqual([
        [2, 3],
        [4],
        [5],
        [6],
        [7],
      ]);
      expect(parts[1]).toContain(`"pending"."isOwnerNotified" = $2`);
      expect(parts[1]).toContain(`"pending"."isPublished" = $3`);
      expect(parts[3]).toContain(`"pending"."nextReminderNotificationAt" < $5`);

      expect(probe.parameters).toEqual([
        new Date(NOW.getTime() - 2 * MINUTE),
        false,
        true,
        false,
        NOW,
        false,
        false,
      ]);
    });

    test("numbers past the ninth parameter, each part's from where the last left off", () => {
      const jobs: Array<DispatchedOwnerNotificationJob> = [];

      for (let index: number = 0; index < 6; index++) {
        jobs.push({ ...noteJob(), jobName: `Note:${index}` });
      }

      const probe: OwnerNotificationProbe = OwnerNotificationDispatch.getProbe({
        now: NOW,
        jobs: jobs,
      });

      // $1, then two for each public note part and one for each private.
      const positions: Array<number> = positionsIn(probe.sql);
      const expected: Array<number> = [1, 1];

      for (let next: number = 2; next <= 19; next++) {
        expected.push(next);
      }

      expect(positions).toEqual(expected);
      expect(probe.parameters).toHaveLength(19);
    });
  });
});
