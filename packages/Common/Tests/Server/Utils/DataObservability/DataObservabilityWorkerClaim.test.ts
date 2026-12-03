import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../../../Server/Infrastructure/Queue";
import DataStoreService from "../../../../Server/Services/DataStoreService";
import { DATA_OBSERVABILITY_KINDS } from "../../../../Server/Utils/DataObservability/DataObservabilityEngines";
import { TABLE_HEALTH_CLAIM_IN_MINUTES } from "../../../../Server/Utils/DataObservability/DataObservabilityProbeCollect";
import DataObservabilityRunner, {
  CLAIM_DUE_WORKER_STORES_STATEMENT,
  CLAIM_RUN_BUDGET_IN_MS,
  DueStoreCollection,
  MOST_STORES_CLAIMED_PER_RUN,
  STORES_CLAIMED_PER_CLAIM,
} from "../../../../Server/Utils/DataObservability/DataObservabilityRunner";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import logger from "../../../../Server/Utils/Logger";
import { OBJECT_STORE_KINDS } from "../../../../Types/DataObservability/StoragePaths";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";

/*
 * How the schedule hands out the stores its workers collect (#12367).
 *
 * It claimed 100 stores a run, five minutes apart, for the whole
 * installation, in whatever order Postgres returned them: with 1,000
 * stores due on the workers, each was collected about every 50 minutes,
 * not every 5, and the store that had waited longest might wait longer
 * still. Now a run claims every store due, oldest due first, a claim at a
 * time, and queues each claim's collections in one round trip. These tests
 * pin what the run asks Postgres and the queue; the claim statement itself
 * runs against Postgres in DataObservabilityStoreLifecyclePostgres.
 */

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

interface Claim {
  sql: string;
  parameters: Array<unknown>;
}

describe("claimDueStores: one statement, oldest due first (#12367)", () => {
  let claims: Array<Claim>;
  let rows: Array<unknown>;

  beforeEach(() => {
    claims = [];
    rows = [];

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
      return new Date(NOW.getTime());
    });
    jest.spyOn(DataStoreService, "getRepository").mockReturnValue({
      manager: {
        query: async (sql: string, parameters: Array<unknown>) => {
          claims.push({ sql, parameters });

          return rows;
        },
      },
    } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("asks for the stores a worker collects, due now or never collected, held for the claim's time", async () => {
    const store: string = ObjectID.generate().toString();
    const project: string = ObjectID.generate().toString();
    rows = [{ _id: store, projectId: project }];

    const claimed: Array<DueStoreCollection> =
      await DataObservabilityRunner.claimDueStores(500);

    expect(claims).toEqual([
      {
        sql: CLAIM_DUE_WORKER_STORES_STATEMENT,
        parameters: [
          NOW,
          [...DATA_OBSERVABILITY_KINDS],
          DataStoreKind.GcpBigQueryDataset,
          [...OBJECT_STORE_KINDS],
          500,
          OneUptimeDate.addRemoveMinutes(NOW, TABLE_HEALTH_CLAIM_IN_MINUTES),
        ],
      },
    ]);
    expect(
      claimed.map((due: DueStoreCollection): Array<string> => {
        return [due.dataStoreId.toString(), due.projectId.toString()];
      }),
    ).toEqual([[store, project]]);
  });

  test("hands the stores back in the order claimed, leaving out a row that does not name a store and its project", async () => {
    const first: string = ObjectID.generate().toString();
    const second: string = ObjectID.generate().toString();
    const project: string = ObjectID.generate().toString();
    rows = [
      { _id: first, projectId: project },
      { _id: "not-a-store", projectId: project },
      { _id: ObjectID.generate().toString(), projectId: null },
      { _id: second, projectId: project },
    ];

    expect(
      (await DataObservabilityRunner.claimDueStores(10)).map(
        (due: DueStoreCollection): string => {
          return due.dataStoreId.toString();
        },
      ),
    ).toEqual([first, second]);
  });

  test("asks for nothing when it may claim none", async () => {
    expect(await DataObservabilityRunner.claimDueStores(0)).toEqual([]);
    expect(claims).toEqual([]);
  });

  test("the statement takes the oldest due first, never collected first of all, and skips a store another claim holds", () => {
    expect(CLAIM_DUE_WORKER_STORES_STATEMENT).toContain(
      'ORDER BY ds."nextTableHealthCollectionAt" ASC NULLS FIRST, ds."_id" ASC',
    );
    expect(CLAIM_DUE_WORKER_STORES_STATEMENT).toContain(
      "FOR NO KEY UPDATE OF ds SKIP LOCKED",
    );
    expect(CLAIM_DUE_WORKER_STORES_STATEMENT).toContain(
      '(ds."nextTableHealthCollectionAt" IS NULL OR ds."nextTableHealthCollectionAt" <= $1::timestamptz)',
    );
  });
});

describe("claimAndQueueDueStores: every store due, a claim at a time (#12367)", () => {
  // The stores due, oldest due first, as the claim statement hands them out.
  let backlog: Array<DueStoreCollection>;
  let asked: Array<number>;
  let queued: Array<Array<QueueBulkJobInput>>;
  let queueFails: boolean;

  function due(count: number): Array<DueStoreCollection> {
    const project: ObjectID = ObjectID.generate();

    return Array.from({ length: count }, (): DueStoreCollection => {
      return { projectId: project, dataStoreId: ObjectID.generate() };
    });
  }

  function queuedStores(): Array<string> {
    return queued.flat().map((job: QueueBulkJobInput): string => {
      return String(job.data["dataStoreId"]);
    });
  }

  beforeEach(() => {
    backlog = [];
    asked = [];
    queued = [];
    queueFails = false;

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }

    jest
      .spyOn(DataObservabilityRunner, "claimDueStores")
      .mockImplementation(async (limit: number) => {
        asked.push(limit);

        return backlog.splice(0, limit);
      });
    jest
      .spyOn(Queue, "addJobs")
      .mockImplementation(
        async (_queue: QueueName, jobs: Array<QueueBulkJobInput>) => {
          if (queueFails) {
            throw new Error("Queue is not connected");
          }

          queued.push(jobs);

          return [];
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("1,000 stores due: one run claims and queues every one, oldest first, where it claimed 100", async () => {
    backlog = due(1_000);
    const order: Array<string> = backlog.map(
      (store: DueStoreCollection): string => {
        return store.dataStoreId.toString();
      },
    );

    expect(await DataObservabilityRunner.claimAndQueueDueStores()).toBe(1_000);

    expect(asked).toEqual([
      STORES_CLAIMED_PER_CLAIM,
      STORES_CLAIMED_PER_CLAIM,
      STORES_CLAIMED_PER_CLAIM,
    ]);
    expect(
      queued.map((jobs: Array<QueueBulkJobInput>): number => {
        return jobs.length;
      }),
    ).toEqual([500, 500]);
    expect(queuedStores()).toEqual(order);
  });

  test("a claim that finds fewer than it asked for ends the run", async () => {
    backlog = due(120);

    expect(await DataObservabilityRunner.claimAndQueueDueStores()).toBe(120);
    expect(asked).toEqual([STORES_CLAIMED_PER_CLAIM]);
  });

  test("nothing due: one claim, and nothing queued", async () => {
    expect(await DataObservabilityRunner.claimAndQueueDueStores()).toBe(0);
    expect(asked).toEqual([STORES_CLAIMED_PER_CLAIM]);
    expect(queued).toEqual([]);
  });

  test("a run claims at most MOST_STORES_CLAIMED_PER_RUN, leaves the rest to the next, and says so", async () => {
    backlog = due(MOST_STORES_CLAIMED_PER_RUN + 1_500);

    expect(await DataObservabilityRunner.claimAndQueueDueStores()).toBe(
      MOST_STORES_CLAIMED_PER_RUN,
    );
    expect(asked).toHaveLength(
      MOST_STORES_CLAIMED_PER_RUN / STORES_CLAIMED_PER_CLAIM,
    );
    expect(backlog).toHaveLength(1_500);
    expect(logger.info).toHaveBeenCalledWith(
      `DataObservability: queued ${MOST_STORES_CLAIMED_PER_RUN} collections, the most one run claims; the stores still due are left to the next run.`,
    );
  });

  test("a run stops claiming once its time is up, leaving the rest to the next", async () => {
    backlog = due(2_000);
    let now: number = 1_000_000;
    jest.spyOn(Date, "now").mockImplementation(() => {
      return now;
    });
    jest
      .spyOn(DataObservabilityRunner, "claimDueStores")
      .mockImplementation(async (limit: number) => {
        asked.push(limit);
        // Each claim takes half the run's time.
        now += CLAIM_RUN_BUDGET_IN_MS / 2;

        return backlog.splice(0, limit);
      });

    expect(await DataObservabilityRunner.claimAndQueueDueStores()).toBe(1_000);
    expect(asked).toHaveLength(2);
    expect(backlog).toHaveLength(1_000);
    expect(logger.info).toHaveBeenCalledWith(
      "DataObservability: queued 1000 collections, as many as one run has time for; the stores still due are left to the next run.",
    );
  });

  test("a run whose deadline passes - its lease lost - queues the claim it holds and claims no more", async () => {
    backlog = due(2_000);
    const deadline: JobDeadline = new JobDeadline();
    jest
      .spyOn(DataObservabilityRunner, "claimDueStores")
      .mockImplementation(async (limit: number) => {
        asked.push(limit);
        // The run's lease is lost while its first claim is out.
        deadline.end();

        return backlog.splice(0, limit);
      });

    expect(await DataObservabilityRunner.claimAndQueueDueStores(deadline)).toBe(
      STORES_CLAIMED_PER_CLAIM,
    );
    expect(asked).toEqual([STORES_CLAIMED_PER_CLAIM]);
    expect(queuedStores()).toHaveLength(STORES_CLAIMED_PER_CLAIM);
    expect(backlog).toHaveLength(1_500);
  });

  test("a run whose deadline has passed claims nothing", async () => {
    backlog = due(10);
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    expect(await DataObservabilityRunner.claimAndQueueDueStores(deadline)).toBe(
      0,
    );
    expect(asked).toEqual([]);
  });

  test("a claim the queue cannot take ends the run: its stores stay held, to be claimed again", async () => {
    backlog = due(1_000);
    queueFails = true;

    expect(await DataObservabilityRunner.claimAndQueueDueStores()).toBe(0);
    expect(asked).toEqual([STORES_CLAIMED_PER_CLAIM]);
    expect(logger.error).toHaveBeenCalledWith(
      "DataObservability: could not queue the collection of 500 stores:",
    );
  });
});
