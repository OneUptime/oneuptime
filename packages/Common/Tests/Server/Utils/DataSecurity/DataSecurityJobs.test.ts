import {
  DATA_SECURITY_DISCOVER_PROJECT_JOB,
  DATA_SECURITY_EVALUATE_PROJECT_JOB,
  DATA_SECURITY_READ_CONNECTION_JOB,
  DATA_SECURITY_SCAN_STORE_JOB,
  DATA_SECURITY_SCAN_TELEMETRY_JOB,
  DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB,
  StoreToRead,
  getStoreReadAccountIds,
  queueDataSecurityConnectionRead,
  queueDataSecurityConnectionReadForEach,
  queueDataSecurityDiscovery,
  queueDataSecurityDiscoveryForEach,
  queueDataSecurityEvaluation,
  queueDataSecurityEvaluationForEach,
  queueDataSecurityFieldSuggestions,
  queueDataSecurityRecordDrafts,
  queueDataSecurityRecordDraftsForEach,
  queueDataSecurityTelemetryScan,
  queueDataSecurityTelemetryScanForEach,
  queueDataStoreOwnerProposals,
  queueDataStoreOwnerProposalsForEach,
  queueDataStoreScan,
  queueDataStoreScanForEach,
  queueDataTypeDiscovery,
  queueDataTypeDiscoveryForEach,
  readConnectionReadAccountIds,
} from "../../../../Server/Utils/DataSecurity/DataSecurityJobs";
import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import logger from "../../../../Server/Utils/Logger";
import { DataStoreProvider } from "../../../../Types/DataSecurity/DataStoreKind";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * Data Security's work is split into queue jobs (DataSecurityJobs): one
 * per project, store or connection, each deduplicated by what it is
 * about - so five settings saved in a row queue one evaluation - and
 * queued best effort. The queue is stood in for and its calls read back.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const STORE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const CONNECTION_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

interface QueuedJob {
  queueName: QueueName;
  jobId: string;
  jobName: string;
  payload: Record<string, string>;
  options: {
    deduplication: { id: string; keepLastIfActive: boolean };
    removeWhenDone: boolean;
  };
}

let queueSpy: jest.SpyInstance;
let errorSpy: jest.SpyInstance;

beforeEach(() => {
  queueSpy = jest.spyOn(Queue, "addJob").mockResolvedValue(undefined as never);
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

function queued(): Array<QueuedJob> {
  return queueSpy.mock.calls.map((call: Array<unknown>): QueuedJob => {
    return {
      queueName: call[0] as QueueName,
      jobId: call[1] as string,
      jobName: call[2] as string,
      payload: call[3] as Record<string, string>,
      options: call[4] as QueuedJob["options"],
    };
  });
}

const UUID_SUFFIX: RegExp =
  /-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

const CASES: Array<{
  what: string;
  queue: () => Promise<void>;
  jobName: string;
  key: string;
  payload: Record<string, string>;
}> = [
  {
    what: "a project's discovery",
    queue: () => {
      return queueDataSecurityDiscovery(PROJECT_ID);
    },
    jobName: "DataSecurity:DiscoverProject",
    key: `data-security-discover-${PROJECT_ID.toString()}`,
    payload: { projectId: PROJECT_ID.toString() },
  },
  {
    what: "a project's telemetry scan",
    queue: () => {
      return queueDataSecurityTelemetryScan(PROJECT_ID);
    },
    jobName: "DataSecurity:ScanProjectTelemetry",
    key: `data-security-telemetry-${PROJECT_ID.toString()}`,
    payload: { projectId: PROJECT_ID.toString() },
  },
  {
    what: "a project's evaluation",
    queue: () => {
      return queueDataSecurityEvaluation(PROJECT_ID);
    },
    jobName: "DataSecurity:EvaluateProject",
    key: `data-security-evaluate-${PROJECT_ID.toString()}`,
    payload: { projectId: PROJECT_ID.toString() },
  },
  {
    what: "a store's content scan",
    queue: () => {
      return queueDataStoreScan({
        projectId: PROJECT_ID,
        dataStoreId: STORE_ID,
      });
    },
    jobName: "DataSecurity:ScanStore",
    key: `data-security-scan-${STORE_ID.toString()}`,
    payload: {
      projectId: PROJECT_ID.toString(),
      dataStoreId: STORE_ID.toString(),
    },
  },
  {
    what: "a connection's configuration read",
    queue: () => {
      return queueDataSecurityConnectionRead({
        projectId: PROJECT_ID,
        cloudConnectionId: CONNECTION_ID,
      });
    },
    jobName: "DataSecurity:ReadConnection",
    key: `data-security-read-${CONNECTION_ID.toString()}`,
    payload: {
      projectId: PROJECT_ID.toString(),
      cloudConnectionId: CONNECTION_ID.toString(),
    },
  },
  /*
   * A read of only the accounts whose changes made it due (#12625): a key of
   * its own, so it never keeps a read of every account out of the queue -
   * naming its accounts, so it never keeps a read of other accounts out
   * either (#12694).
   */
  {
    what: "a read of only some of a connection's accounts",
    queue: () => {
      return queueDataSecurityConnectionRead({
        projectId: PROJECT_ID,
        cloudConnectionId: CONNECTION_ID,
        accountIds: ["111111111111", "222222222222"],
      });
    },
    jobName: "DataSecurity:ReadConnection",
    key: `data-security-read-accounts-${CONNECTION_ID.toString()}-111111111111-222222222222`,
    payload: {
      projectId: PROJECT_ID.toString(),
      cloudConnectionId: CONNECTION_ID.toString(),
      accountIds: "111111111111,222222222222",
    },
  },
  {
    what: "a store's field suggestions",
    queue: () => {
      return queueDataSecurityFieldSuggestions({
        projectId: PROJECT_ID,
        dataStoreId: STORE_ID,
      });
    },
    jobName: "DataSecurity:SuggestFieldTypes",
    key: `data-security-suggest-${STORE_ID.toString()}`,
    payload: {
      projectId: PROJECT_ID.toString(),
      dataStoreId: STORE_ID.toString(),
    },
  },
];

describe("the Data Security job names", () => {
  test("are the names the Workers register their functions under", () => {
    expect(DATA_SECURITY_DISCOVER_PROJECT_JOB).toBe(
      "DataSecurity:DiscoverProject",
    );
    // Not the hourly cron's "DataSecurity:ScanTelemetry": the Workers find a job's function by name.
    expect(DATA_SECURITY_SCAN_TELEMETRY_JOB).toBe(
      "DataSecurity:ScanProjectTelemetry",
    );
    expect(DATA_SECURITY_EVALUATE_PROJECT_JOB).toBe(
      "DataSecurity:EvaluateProject",
    );
    expect(DATA_SECURITY_SCAN_STORE_JOB).toBe("DataSecurity:ScanStore");
    expect(DATA_SECURITY_READ_CONNECTION_JOB).toBe(
      "DataSecurity:ReadConnection",
    );
    expect(DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB).toBe(
      "DataSecurity:SuggestFieldTypes",
    );
  });
});

type QueueCase = (typeof CASES)[number];

describe("queueing Data Security's work", () => {
  test.each(CASES)(
    "$what is one Worker job, deduplicated by what it is about",
    async (item: QueueCase) => {
      await item.queue();

      expect(queued()).toHaveLength(1);

      const job: QueuedJob = queued()[0]!;

      expect(job.queueName).toBe(QueueName.Worker);
      expect(job.jobName).toBe(item.jobName);
      expect(job.payload).toEqual(item.payload);
      expect(job.options).toEqual({
        deduplication: { id: item.key, keepLastIfActive: true },
        removeWhenDone: true,
      });
      expect(job.jobId.startsWith(`${item.key}-`)).toBe(true);
      expect(job.jobId).toMatch(UUID_SUFFIX);
    },
  );

  test.each(CASES)(
    "$what asked for twice is two jobs with one deduplication id",
    async (item: QueueCase) => {
      await item.queue();
      await item.queue();

      const [first, second] = queued();

      expect(first!.jobId).not.toBe(second!.jobId);
      expect(first!.options.deduplication.id).toBe(
        second!.options.deduplication.id,
      );
    },
  );

  test.each(CASES)(
    "$what that cannot be queued is logged, never thrown",
    async (item: QueueCase) => {
      queueSpy.mockRejectedValue(new Error("Valkey went away"));

      await expect(item.queue()).resolves.toBeUndefined();
      expect(errorSpy).toHaveBeenCalledTimes(2);
      expect(String(errorSpy.mock.calls[0]![0])).toMatch(
        /^DataSecurity: could not queue the .+:$/,
      );
    },
  );

  test("a read that names no account is a read of every account (#12625)", async () => {
    await queueDataSecurityConnectionRead({
      projectId: PROJECT_ID,
      cloudConnectionId: CONNECTION_ID,
      accountIds: [],
    });

    expect(queued()[0]!.payload).toEqual({
      projectId: PROJECT_ID.toString(),
      cloudConnectionId: CONNECTION_ID.toString(),
    });
    expect(queued()[0]!.options.deduplication.id).toBe(
      `data-security-read-${CONNECTION_ID.toString()}`,
    );
  });

  /*
   * The queue drops a job whose deduplication id is already waiting: a read
   * of one account of a connection waiting kept out Check Now's read of
   * another account of it, which was never read (#12694).
   */
  test("reads of other accounts of one connection are kept apart: one waiting never keeps another out", async () => {
    const readOf: (accountIds: Array<string>) => Promise<string> = async (
      accountIds: Array<string>,
    ): Promise<string> => {
      await queueDataSecurityConnectionRead({
        projectId: PROJECT_ID,
        cloudConnectionId: CONNECTION_ID,
        accountIds: accountIds,
      });

      return queued()[queued().length - 1]!.options.deduplication.id;
    };

    const accountA: string = await readOf(["111111111111"]);
    const accountB: string = await readOf(["222222222222"]);

    expect(accountA).toBe(
      `data-security-read-accounts-${CONNECTION_ID.toString()}-111111111111`,
    );
    expect(accountB).toBe(
      `data-security-read-accounts-${CONNECTION_ID.toString()}-222222222222`,
    );

    // The same accounts, however they are asked for, are one read.
    expect(
      await readOf([" 222222222222", "111111111111", "222222222222"]),
    ).toBe(await readOf(["111111111111", "222222222222"]));
    expect(queued()[queued().length - 1]!.payload).toEqual({
      projectId: PROJECT_ID.toString(),
      cloudConnectionId: CONNECTION_ID.toString(),
      accountIds: "111111111111,222222222222",
    });
  });

  test("a read of more than three accounts is named by a hash of them: the same for the same accounts, in any order", async () => {
    const accounts: Array<string> = [
      "444444444444",
      "111111111111",
      "333333333333",
      "222222222222",
    ];
    const keyOf: (accountIds: Array<string>) => Promise<string> = async (
      accountIds: Array<string>,
    ): Promise<string> => {
      await queueDataSecurityConnectionRead({
        projectId: PROJECT_ID,
        cloudConnectionId: CONNECTION_ID,
        accountIds: accountIds,
      });

      return queued()[queued().length - 1]!.options.deduplication.id;
    };

    const key: string = await keyOf(accounts);

    expect(key).toMatch(
      new RegExp(
        `^data-security-read-accounts-${CONNECTION_ID.toString()}-[0-9a-f]{32}$`,
      ),
    );
    expect(await keyOf([...accounts].reverse())).toBe(key);
    expect(await keyOf(accounts.slice(0, 3).concat("555555555555"))).not.toBe(
      key,
    );
    // Every account is still in the job, for the Worker to read.
    expect(queued()[0]!.payload["accountIds"]).toBe(
      "111111111111,222222222222,333333333333,444444444444",
    );
  });

  test("each kind of work has its own deduplication id, so one never holds another back", async () => {
    for (const item of CASES) {
      await item.queue();
    }

    expect(
      new Set(
        queued().map((job: QueuedJob): string => {
          return job.options.deduplication.id;
        }),
      ).size,
    ).toBe(CASES.length);
  });
});

/*
 * The schedules' half (#12156): the work of every project, store or
 * connection a schedule found goes to the queue in one call - a thousand
 * jobs to a round trip (Queue.addJobs) - where it went a job at a time, each
 * job the one that queueing it alone adds.
 */
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const OTHER_STORE_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const OTHER_CONNECTION_ID: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);

interface BulkJob {
  jobId: string;
  jobName: string;
  data: Record<string, string>;
  options: Record<string, unknown>;
}

const FOR_EACH_CASES: Array<{
  what: string;
  queueOne: () => Promise<void>;
  queueEach: () => Promise<number>;
  queueNone: () => Promise<number>;
}> = [
  {
    what: "each project's discovery",
    queueOne: () => {
      return queueDataSecurityDiscovery(PROJECT_ID);
    },
    queueEach: () => {
      return queueDataSecurityDiscoveryForEach([PROJECT_ID, OTHER_PROJECT_ID]);
    },
    queueNone: () => {
      return queueDataSecurityDiscoveryForEach([]);
    },
  },
  {
    what: "each project's telemetry scan",
    queueOne: () => {
      return queueDataSecurityTelemetryScan(PROJECT_ID);
    },
    queueEach: () => {
      return queueDataSecurityTelemetryScanForEach([
        PROJECT_ID,
        OTHER_PROJECT_ID,
      ]);
    },
    queueNone: () => {
      return queueDataSecurityTelemetryScanForEach([]);
    },
  },
  {
    what: "each project's evaluation",
    queueOne: () => {
      return queueDataSecurityEvaluation(PROJECT_ID);
    },
    queueEach: () => {
      return queueDataSecurityEvaluationForEach([PROJECT_ID, OTHER_PROJECT_ID]);
    },
    queueNone: () => {
      return queueDataSecurityEvaluationForEach([]);
    },
  },
  {
    what: "each due store's content scan",
    queueOne: () => {
      return queueDataStoreScan({
        projectId: PROJECT_ID,
        dataStoreId: STORE_ID,
      });
    },
    queueEach: () => {
      return queueDataStoreScanForEach([
        { projectId: PROJECT_ID, dataStoreId: STORE_ID },
        { projectId: OTHER_PROJECT_ID, dataStoreId: OTHER_STORE_ID },
      ]);
    },
    queueNone: () => {
      return queueDataStoreScanForEach([]);
    },
  },
  {
    what: "each due connection's configuration read",
    queueOne: () => {
      return queueDataSecurityConnectionRead({
        projectId: PROJECT_ID,
        cloudConnectionId: CONNECTION_ID,
      });
    },
    queueEach: () => {
      return queueDataSecurityConnectionReadForEach([
        { projectId: PROJECT_ID, cloudConnectionId: CONNECTION_ID },
        { projectId: OTHER_PROJECT_ID, cloudConnectionId: OTHER_CONNECTION_ID },
      ]);
    },
    queueNone: () => {
      return queueDataSecurityConnectionReadForEach([]);
    },
  },
  {
    what: "each due connection's read of only some of its accounts (#12625)",
    queueOne: () => {
      return queueDataSecurityConnectionRead({
        projectId: PROJECT_ID,
        cloudConnectionId: CONNECTION_ID,
        accountIds: ["111111111111"],
      });
    },
    queueEach: () => {
      return queueDataSecurityConnectionReadForEach([
        {
          projectId: PROJECT_ID,
          cloudConnectionId: CONNECTION_ID,
          accountIds: ["111111111111"],
        },
        {
          projectId: OTHER_PROJECT_ID,
          cloudConnectionId: OTHER_CONNECTION_ID,
          accountIds: ["333333333333", "444444444444"],
        },
      ]);
    },
    queueNone: () => {
      return queueDataSecurityConnectionReadForEach([]);
    },
  },
  {
    what: "each project's data type discovery, a little later",
    queueOne: () => {
      return queueDataTypeDiscovery(PROJECT_ID);
    },
    queueEach: () => {
      return queueDataTypeDiscoveryForEach([PROJECT_ID, OTHER_PROJECT_ID]);
    },
    queueNone: () => {
      return queueDataTypeDiscoveryForEach([]);
    },
  },
  {
    what: "each project's store owner proposals",
    queueOne: () => {
      return queueDataStoreOwnerProposals({ projectId: PROJECT_ID });
    },
    queueEach: () => {
      return queueDataStoreOwnerProposalsForEach([
        PROJECT_ID,
        OTHER_PROJECT_ID,
      ]);
    },
    queueNone: () => {
      return queueDataStoreOwnerProposalsForEach([]);
    },
  },
  {
    what: "each project's record of processing drafts",
    queueOne: () => {
      return queueDataSecurityRecordDrafts(PROJECT_ID);
    },
    queueEach: () => {
      return queueDataSecurityRecordDraftsForEach([
        PROJECT_ID,
        OTHER_PROJECT_ID,
      ]);
    },
    queueNone: () => {
      return queueDataSecurityRecordDraftsForEach([]);
    },
  },
];

type ForEachCase = (typeof FOR_EACH_CASES)[number];

describe("queueing Data Security's scheduled work, all at once", () => {
  let addJobsSpy: jest.SpyInstance;

  beforeEach(() => {
    addJobsSpy = jest.spyOn(Queue, "addJobs").mockResolvedValue([] as never);
  });

  function queuedTogether(): Array<BulkJob> {
    expect(addJobsSpy).toHaveBeenCalledTimes(1);
    expect(addJobsSpy.mock.calls[0]![0]).toBe(QueueName.Worker);

    return addJobsSpy.mock.calls[0]![1] as Array<BulkJob>;
  }

  test.each(FOR_EACH_CASES)(
    "$what is one call to the queue, and each job is the one queued alone",
    async (item: ForEachCase) => {
      expect(await item.queueEach()).toBe(2);

      const [first, second] = queuedTogether();

      await item.queueOne();

      const alone: QueuedJob = queued()[0]!;
      const key: string = alone.jobId.replace(UUID_SUFFIX, "");

      expect(first!.jobName).toBe(alone.jobName);
      expect(first!.data).toEqual(alone.payload);
      expect(first!.options).toEqual(alone.options);
      expect(first!.jobId.startsWith(`${key}-`)).toBe(true);
      expect(first!.jobId).toMatch(UUID_SUFFIX);
      expect(first!.jobId).not.toBe(alone.jobId);

      // The second is about something else: a deduplication id of its own.
      expect(second!.jobName).toBe(alone.jobName);
      expect((second!.options["deduplication"] as { id: string }).id).not.toBe(
        (first!.options["deduplication"] as { id: string }).id,
      );
      // Never a job at a time.
      expect(queueSpy).toHaveBeenCalledTimes(1);
    },
  );

  test.each(FOR_EACH_CASES)(
    "$what with nothing found makes no call to the queue",
    async (item: ForEachCase) => {
      expect(await item.queueNone()).toBe(0);
      expect(addJobsSpy).not.toHaveBeenCalled();
    },
  );

  test.each(FOR_EACH_CASES)(
    "$what that the queue cannot take is logged, never thrown",
    async (item: ForEachCase) => {
      addJobsSpy.mockRejectedValue(new Error("Valkey went away"));

      await expect(item.queueEach()).resolves.toBe(0);
      expect(errorSpy).toHaveBeenCalledTimes(2);
      expect(String(errorSpy.mock.calls[0]![0])).toMatch(
        /^DataSecurity: could not queue .+ 2 (projects|stores|connections):$/,
      );
    },
  );
});

/*
 * The Worker's half of a read of only some accounts (#12625): the ids its
 * payload carries, one text, comma separated.
 */
describe("the accounts a connection read's payload names", () => {
  test("each id, trimmed, in the order queued", () => {
    expect(
      readConnectionReadAccountIds({
        projectId: PROJECT_ID.toString(),
        cloudConnectionId: CONNECTION_ID.toString(),
        accountIds: " 222222222222,111111111111 ,,",
      }),
    ).toEqual(["222222222222", "111111111111"]);
  });

  test("none for a read of every account, or a payload that is not one", () => {
    expect(
      readConnectionReadAccountIds({
        projectId: PROJECT_ID.toString(),
        cloudConnectionId: CONNECTION_ID.toString(),
      }),
    ).toEqual([]);
    expect(readConnectionReadAccountIds({ accountIds: " , " })).toEqual([]);
    expect(readConnectionReadAccountIds({ accountIds: 111111111111 })).toEqual(
      [],
    );
    expect(readConnectionReadAccountIds(undefined)).toEqual([]);
    expect(readConnectionReadAccountIds("111111111111")).toEqual([]);
  });

  test("what a queued read carries is what the Worker reads back", async () => {
    await queueDataSecurityConnectionRead({
      projectId: PROJECT_ID,
      cloudConnectionId: CONNECTION_ID,
      accountIds: ["111111111111", "222222222222"],
    });

    expect(readConnectionReadAccountIds(queued()[0]!.payload)).toEqual([
      "111111111111",
      "222222222222",
    ]);
  });
});

/*
 * Check Now on a store, a response action that changed one, and a fix
 * watch read the connection of their stores (#12694): of an AWS
 * organization, only those stores' own accounts - one bucket's Check Now
 * read every account of the organization, 200 in an organization of 200.
 */
describe("the accounts a read of some stores' connection is of", () => {
  const aws: (accountNumber?: string | undefined) => StoreToRead = (
    accountNumber?: string | undefined,
  ): StoreToRead => {
    return {
      provider: DataStoreProvider.Aws,
      cloudAccountNumber: accountNumber,
    };
  };

  test("an AWS store's own account", () => {
    expect(getStoreReadAccountIds([aws("111111111111")])).toEqual([
      "111111111111",
    ]);
    expect(getStoreReadAccountIds([aws(" 111111111111 ")])).toEqual([
      "111111111111",
    ]);
  });

  test("several stores: each of their accounts, once, in order", () => {
    expect(
      getStoreReadAccountIds([
        aws("222222222222"),
        aws("111111111111"),
        aws("222222222222"),
      ]),
    ).toEqual(["111111111111", "222222222222"]);
  });

  test("every account, when any store is not an AWS store with an account id", () => {
    for (const store of [
      aws(),
      aws(""),
      aws("1111-1111-1111"),
      aws("11111111111"),
      aws("arn:aws:iam::111111111111:root"),
      {
        provider: DataStoreProvider.Azure,
        cloudAccountNumber: "d0cfe6b2-9ac0-4464-9919-dccaee2e48c0",
      },
      { provider: DataStoreProvider.Gcp, cloudAccountNumber: "acme-prod" },
      { provider: DataStoreProvider.SelfManaged },
      { cloudAccountNumber: "111111111111" },
    ]) {
      expect(getStoreReadAccountIds([store])).toBeUndefined();
      expect(
        getStoreReadAccountIds([aws("111111111111"), store]),
      ).toBeUndefined();
    }
  });

  test("no store: every account", () => {
    expect(getStoreReadAccountIds([])).toBeUndefined();
  });
});
