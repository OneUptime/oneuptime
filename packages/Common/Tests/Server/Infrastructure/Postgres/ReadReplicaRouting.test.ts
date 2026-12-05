import Entities from "../../../../Models/DatabaseModels/Index";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ReadReplicaRouting from "../../../../Server/Infrastructure/Postgres/ReadReplicaRouting";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { QueryRunner } from "typeorm";

/*
 * Which of the API's reads the read replica serves (#12186): only with a
 * replica, only one project's read by someone, and not while that someone
 * - or anyone writing to the table in the project - wrote in the window;
 * only from a replica close behind the primary; and the primary's whenever
 * Valkey cannot say. Valkey is a fake here that keeps its keys' time to
 * live by Date.now, which the tests move.
 */

type StoredMark = { value: string; expiresAt: number };

class FakeValkey {
  public marks: Map<string, StoredMark> = new Map<string, StoredMark>();
  public mgetCalls: Array<Array<string>> = [];
  public setCalls: Array<{ key: string; value: string; px: number }> = [];
  public failMget: Error | null = null;
  public hangMget: boolean = false;
  public failExec: Error | null = null;
  public failOneSet: Error | null = null;
  public hangExec: boolean = false;

  public mget(...keys: Array<string>): Promise<Array<string | null>> {
    this.mgetCalls.push(keys);

    if (this.hangMget) {
      return new Promise<Array<string | null>>(() => {});
    }

    if (this.failMget) {
      return Promise.reject(this.failMget);
    }

    return Promise.resolve(
      keys.map((key: string): string | null => {
        const mark: StoredMark | undefined = this.marks.get(key);

        if (!mark || mark.expiresAt <= Date.now()) {
          return null;
        }

        return mark.value;
      }),
    );
  }

  public pipeline(): {
    set: (key: string, value: string, mode: string, px: number) => unknown;
    exec: () => Promise<Array<[Error | null, unknown]> | null>;
  } {
    const queued: Array<{ key: string; value: string; px: number }> = [];

    const pipeline: {
      set: (key: string, value: string, mode: string, px: number) => unknown;
      exec: () => Promise<Array<[Error | null, unknown]> | null>;
    } = {
      set: (key: string, value: string, mode: string, px: number): unknown => {
        expect(mode).toBe("PX");
        queued.push({ key, value, px });
        return pipeline;
      },
      exec: (): Promise<Array<[Error | null, unknown]> | null> => {
        if (this.hangExec) {
          return new Promise<Array<[Error | null, unknown]> | null>(() => {});
        }

        if (this.failExec) {
          return Promise.reject(this.failExec);
        }

        const results: Array<[Error | null, unknown]> = [];

        for (const entry of queued) {
          this.setCalls.push(entry);

          if (this.failOneSet && results.length === 0) {
            results.push([this.failOneSet, null]);
            continue;
          }

          this.marks.set(entry.key, {
            value: entry.value,
            expiresAt: Date.now() + entry.px,
          });
          results.push([null, "OK"]);
        }

        return Promise.resolve(results);
      },
    };

    return pipeline;
  }
}

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-0000-4000-8000-000000000002",
);
const USER_ID: ObjectID = new ObjectID("bbbbbbbb-0000-4000-8000-000000000001");
const OTHER_USER_ID: ObjectID = new ObjectID(
  "bbbbbbbb-0000-4000-8000-000000000002",
);
const API_KEY_ID: ObjectID = new ObjectID(
  "cccccccc-0000-4000-8000-000000000001",
);

let valkey: FakeValkey;
let now: number;
let hasReadReplica: boolean;
let valkeyConnected: boolean;

function userProps(
  overrides?: Partial<DatabaseCommonInteractionProps>,
): DatabaseCommonInteractionProps {
  return { userId: USER_ID, tenantId: PROJECT_ID, ...(overrides || {}) };
}

beforeEach(() => {
  ReadReplicaRouting.resetForTests();
  valkey = new FakeValkey();
  now = Date.UTC(2026, 11, 3, 12, 0, 0);
  hasReadReplica = true;
  valkeyConnected = true;

  jest.spyOn(Date, "now").mockImplementation((): number => {
    return now;
  });
  jest
    .spyOn(PostgresAppInstance, "hasReadReplica")
    .mockImplementation((): boolean => {
      return hasReadReplica;
    });
  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
    return valkey as unknown as ClientType;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return valkeyConnected;
  });
  jest.spyOn(logger, "warn").mockImplementation((): void => {});
  jest.spyOn(logger, "debug").mockImplementation((): void => {});
});

afterEach(() => {
  jest.restoreAllMocks();
  ReadReplicaRouting.resetForTests();
});

describe("ReadReplicaRouting.getActorKey", () => {
  test("names the person, else the API key, the MCP client or the workflow", () => {
    const grantId: ObjectID = ObjectID.generate();
    const workflowId: ObjectID = ObjectID.generate();

    expect(ReadReplicaRouting.getActorKey({ userId: USER_ID })).toBe(
      `user:${USER_ID.toString()}`,
    );
    expect(
      ReadReplicaRouting.getActorKey({ userId: USER_ID, apiKeyId: API_KEY_ID }),
    ).toBe(`user:${USER_ID.toString()}`);
    expect(ReadReplicaRouting.getActorKey({ apiKeyId: API_KEY_ID })).toBe(
      `api-key:${API_KEY_ID.toString()}`,
    );
    expect(ReadReplicaRouting.getActorKey({ mcpOAuthGrantId: grantId })).toBe(
      `mcp:${grantId.toString()}`,
    );
    expect(ReadReplicaRouting.getActorKey({ workflowId: workflowId })).toBe(
      `workflow:${workflowId.toString()}`,
    );
  });

  test("names no one for a read or write by no one: root jobs, no props", () => {
    expect(ReadReplicaRouting.getActorKey(undefined)).toBeNull();
    expect(ReadReplicaRouting.getActorKey({ isRoot: true })).toBeNull();
    expect(
      ReadReplicaRouting.getActorKey({ isRoot: true, tenantId: PROJECT_ID }),
    ).toBeNull();
  });
});

describe("ReadReplicaRouting.mayReadFromReplica", () => {
  test("with no marks, a project's read by someone may be the replica's - asking for the reader's mark and the table's in one MGET", async () => {
    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(true);

    expect(valkey.mgetCalls).toEqual([
      [
        ReadReplicaRouting.getActorMarkKey(`user:${USER_ID.toString()}`),
        ReadReplicaRouting.getTableMarkKey(PROJECT_ID, "Incident"),
      ],
    ]);
  });

  test("without a read replica it is never the replica's, and Valkey is not asked", async () => {
    hasReadReplica = false;

    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(false);

    expect(valkey.mgetCalls).toEqual([]);
    expect(ReadReplicaRouting.getStats()).toEqual({
      servedByReplica: 0,
      keptOnPrimaryForWrites: 0,
      keptOnPrimaryForLag: 0,
      keptOnPrimaryForMarks: 0,
    });
  });

  test.each([
    ["no props", undefined],
    ["no project", { userId: USER_ID }],
    [
      "a read across projects",
      { userId: USER_ID, tenantId: PROJECT_ID, isMultiTenantRequest: true },
    ],
    ["a read by no one (root)", { isRoot: true, tenantId: PROJECT_ID }],
  ])(
    "%s is the primary's, and Valkey is not asked",
    async (
      _name: string,
      props: DatabaseCommonInteractionProps | undefined,
    ) => {
      await expect(
        ReadReplicaRouting.mayReadFromReplica({
          props: props,
          tableName: "Incident",
        }),
      ).resolves.toBe(false);

      expect(valkey.mgetCalls).toEqual([]);
    },
  );

  test("the reader's own write in the window keeps every read of theirs on the primary - any table, any project", async () => {
    await ReadReplicaRouting.markWrite({
      props: userProps(),
      tableName: "Monitor",
    });

    for (const [tenantId, tableName] of [
      [PROJECT_ID, "Monitor"],
      [PROJECT_ID, "Incident"],
      [OTHER_PROJECT_ID, "IncidentFeed"],
    ] as Array<[ObjectID, string]>) {
      await expect(
        ReadReplicaRouting.mayReadFromReplica({
          props: userProps({ tenantId: tenantId }),
          tableName: tableName,
        }),
      ).resolves.toBe(false);
    }

    expect(ReadReplicaRouting.getStats().keptOnPrimaryForWrites).toBe(3);

    // Another person, another table: the replica's.
    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps({ userId: OTHER_USER_ID }),
        tableName: "Incident",
      }),
    ).resolves.toBe(true);
  });

  test("anyone's write to the table in the project keeps that table's reads in the project on the primary - a job's too", async () => {
    // A job (root, no one) writes an incident feed item in the project.
    await ReadReplicaRouting.markWrite({
      props: { isRoot: true },
      tableName: "IncidentFeed",
      tenantIds: [PROJECT_ID],
    });

    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps({ userId: OTHER_USER_ID }),
        tableName: "IncidentFeed",
      }),
    ).resolves.toBe(false);

    // The table in another project, and another table: the replica's.
    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps({ tenantId: OTHER_PROJECT_ID }),
        tableName: "IncidentFeed",
      }),
    ).resolves.toBe(true);
    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "AlertFeed",
      }),
    ).resolves.toBe(true);
  });

  test("a change announced to the pages open on a table (markTableWrite) keeps their next read on the primary", async () => {
    await ReadReplicaRouting.markTableWrite({
      tenantId: PROJECT_ID,
      tableName: "Incident",
    });

    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(false);
  });

  test("the marks last the window, then the reads are the replica's again", async () => {
    await ReadReplicaRouting.markWrite({
      props: userProps(),
      tableName: "Incident",
    });

    now += ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS - 1;
    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(false);

    now += 1;
    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(true);
  });

  test("Valkey not connected: the primary's, counted, and nothing asked", async () => {
    valkeyConnected = false;

    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(false);

    expect(valkey.mgetCalls).toEqual([]);
    expect(ReadReplicaRouting.getStats().keptOnPrimaryForMarks).toBe(1);
  });

  test("an MGET that fails keeps this process's reads on the primary for the window, without asking again, and warns once", async () => {
    valkey.failMget = new Error("READONLY You can't write against a replica");

    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(false);

    valkey.failMget = null;
    now += ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS - 1;

    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(false);

    expect(valkey.mgetCalls).toHaveLength(1);
    expect(logger.warn).toHaveBeenCalledTimes(1);
    expect(ReadReplicaRouting.getStats().keptOnPrimaryForMarks).toBe(2);

    now += 1;
    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(true);
  });

  test("an MGET that does not answer in MARK_TIMEOUT_IN_MS leaves the read to the primary", async () => {
    valkey.hangMget = true;

    const startedAt: number = performance.now();

    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(false);

    expect(performance.now() - startedAt).toBeGreaterThanOrEqual(
      ReadReplicaRouting.MARK_TIMEOUT_IN_MS - 5,
    );
    expect(performance.now() - startedAt).toBeLessThan(5_000);
    expect(ReadReplicaRouting.getStats().keptOnPrimaryForMarks).toBe(1);
  });
});

describe("ReadReplicaRouting.markWrite", () => {
  test("marks the writer, and the table in the caller's project and in the projects given, each for the window", async () => {
    await ReadReplicaRouting.markWrite({
      props: userProps(),
      tableName: "IncidentStateTimeline",
      tenantIds: [OTHER_PROJECT_ID, PROJECT_ID],
    });

    expect(valkey.setCalls).toEqual([
      {
        key: ReadReplicaRouting.getActorMarkKey(`user:${USER_ID.toString()}`),
        value: "1",
        px: ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS,
      },
      {
        key: ReadReplicaRouting.getTableMarkKey(
          OTHER_PROJECT_ID,
          "IncidentStateTimeline",
        ),
        value: "1",
        px: ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS,
      },
      {
        key: ReadReplicaRouting.getTableMarkKey(
          PROJECT_ID,
          "IncidentStateTimeline",
        ),
        value: "1",
        px: ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS,
      },
    ]);
  });

  test("a write by no one in no project marks nothing", async () => {
    await ReadReplicaRouting.markWrite({
      props: { isRoot: true },
      tableName: "Incident",
    });

    expect(valkey.setCalls).toEqual([]);
  });

  test("without a read replica nothing is written", async () => {
    hasReadReplica = false;

    await ReadReplicaRouting.markWrite({
      props: userProps(),
      tableName: "Incident",
      tenantIds: [OTHER_PROJECT_ID],
    });
    await ReadReplicaRouting.markTableWrite({
      tenantId: PROJECT_ID,
      tableName: "Incident",
    });

    expect(valkey.setCalls).toEqual([]);
  });

  test("a mark this process wrote in the last half window is not written again; after it, it is - so a mark always outlasts the write by half a window", async () => {
    await ReadReplicaRouting.markWrite({
      props: userProps(),
      tableName: "Incident",
    });
    expect(valkey.setCalls).toHaveLength(2);

    now += ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS / 2 - 1;
    await ReadReplicaRouting.markWrite({
      props: userProps(),
      tableName: "Incident",
    });
    expect(valkey.setCalls).toHaveLength(2);

    // Still there for more than half a window after this second write.
    const writtenAt: number = now;
    now = writtenAt + ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS / 2;
    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBe(false);

    now = writtenAt;
    now += 1;
    await ReadReplicaRouting.markWrite({
      props: userProps(),
      tableName: "Incident",
    });
    expect(valkey.setCalls).toHaveLength(4);
  });

  test("a mark that fails is never the write's failure: this process reads from the primary for the window, warning once", async () => {
    valkey.failExec = new Error("Connection is closed.");

    await expect(
      ReadReplicaRouting.markWrite({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBeUndefined();

    await expect(
      ReadReplicaRouting.markWrite({
        props: userProps({ userId: OTHER_USER_ID }),
        tableName: "Incident",
      }),
    ).resolves.toBeUndefined();

    valkey.failExec = null;

    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps({ userId: OTHER_USER_ID }),
        tableName: "Alert",
      }),
    ).resolves.toBe(false);
    expect(valkey.mgetCalls).toEqual([]);
    expect(logger.warn).toHaveBeenCalledTimes(1);
  });

  test("one SET of the pipeline refused counts as a failure", async () => {
    valkey.failOneSet = new Error("OOM command not allowed");

    await ReadReplicaRouting.markWrite({
      props: userProps(),
      tableName: "Incident",
    });

    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps({ userId: OTHER_USER_ID }),
        tableName: "Alert",
      }),
    ).resolves.toBe(false);
    expect(logger.warn).toHaveBeenCalledTimes(1);
  });

  test("a pipeline that does not answer in MARK_TIMEOUT_IN_MS lets the write go on", async () => {
    valkey.hangExec = true;

    const startedAt: number = performance.now();

    await expect(
      ReadReplicaRouting.markWrite({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBeUndefined();

    expect(performance.now() - startedAt).toBeLessThan(5_000);

    await expect(
      ReadReplicaRouting.mayReadFromReplica({
        props: userProps({ userId: OTHER_USER_ID }),
        tableName: "Alert",
      }),
    ).resolves.toBe(false);
  });

  test("Valkey not connected: nothing written, and the write goes on", async () => {
    valkeyConnected = false;

    await expect(
      ReadReplicaRouting.markWrite({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBeUndefined();

    expect(valkey.setCalls).toEqual([]);
  });

  test("never throws, even when Valkey's client does", async () => {
    jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
      throw new Error("no client");
    });

    await expect(
      ReadReplicaRouting.markWrite({
        props: userProps(),
        tableName: "Incident",
      }),
    ).resolves.toBeUndefined();
    await expect(
      ReadReplicaRouting.markTableWrite({
        tenantId: PROJECT_ID,
        tableName: "Incident",
      }),
    ).resolves.toBeUndefined();
  });

  test("forgets the marks it remembers once there are too many, writing them again", async () => {
    for (
      let index: number = 0;
      index < ReadReplicaRouting.MAX_REMEMBERED_MARKS;
      index++
    ) {
      await ReadReplicaRouting.markTableWrite({
        tenantId: PROJECT_ID,
        tableName: `Table${index}`,
      });
    }

    expect(valkey.setCalls).toHaveLength(
      ReadReplicaRouting.MAX_REMEMBERED_MARKS,
    );

    // All within the half window: the next mark forgets them all.
    await ReadReplicaRouting.markTableWrite({
      tenantId: PROJECT_ID,
      tableName: "OneMore",
    });
    await ReadReplicaRouting.markTableWrite({
      tenantId: PROJECT_ID,
      tableName: "Table0",
    });

    expect(valkey.setCalls).toHaveLength(
      ReadReplicaRouting.MAX_REMEMBERED_MARKS + 2,
    );
  });
});

describe("ReadReplicaRouting.hasReadReplica", () => {
  test("is PostgresAppInstance's answer, and false - never a throw - when it cannot ask", () => {
    expect(ReadReplicaRouting.hasReadReplica()).toBe(true);

    hasReadReplica = false;
    expect(ReadReplicaRouting.hasReadReplica()).toBe(false);

    jest
      .spyOn(PostgresAppInstance, "hasReadReplica")
      .mockImplementation((): boolean => {
        throw new Error("no data source");
      });
    expect(ReadReplicaRouting.hasReadReplica()).toBe(false);
  });
});

describe("ReadReplicaRouting.isCaughtUp", () => {
  function runnerAnswering(
    answer: () => Promise<unknown>,
  ): QueryRunner & { query: jest.Mock } {
    return {
      query: jest.fn(answer),
    } as unknown as QueryRunner & { query: jest.Mock };
  }

  test.each([
    [0, true],
    ["0", true],
    [999, true],
    [1000, true],
    ["1000", true],
    [1001, false],
    [86_400_000, false],
    [null, false],
    [undefined, false],
    ["", false],
    ["NaN", false],
  ])("lag %p ms: %p", async (lagInMs: unknown, caughtUp: boolean) => {
    const runner: QueryRunner & { query: jest.Mock } = runnerAnswering(
      async () => {
        return [{ lagInMs: lagInMs }];
      },
    );

    await expect(ReadReplicaRouting.isCaughtUp(runner)).resolves.toBe(caughtUp);
    expect(runner.query).toHaveBeenCalledWith(ReadReplicaRouting.LAG_QUERY);
  });

  test("no row: not caught up", async () => {
    await expect(
      ReadReplicaRouting.isCaughtUp(
        runnerAnswering(async () => {
          return [];
        }),
      ),
    ).resolves.toBe(false);
  });

  test("a statement the replica refuses (no such function): not caught up", async () => {
    await expect(
      ReadReplicaRouting.isCaughtUp(
        runnerAnswering(async () => {
          throw Object.assign(new Error("function does not exist"), {
            code: "42883",
          });
        }),
      ),
    ).resolves.toBe(false);
  });

  test("a connection that failed is thrown, for the read's fallback to count", async () => {
    const failure: Error = Object.assign(new Error("connect ECONNREFUSED"), {
      code: "ECONNREFUSED",
    });

    await expect(
      ReadReplicaRouting.isCaughtUp(
        runnerAnswering(async () => {
          throw failure;
        }),
      ),
    ).rejects.toBe(failure);
  });

  test("asks whether it is a standby, whether it streams from a primary, and how far behind its replay is", () => {
    expect(ReadReplicaRouting.LAG_QUERY).toBe(
      [
        `SELECT CASE`,
        `WHEN NOT pg_is_in_recovery() THEN 0`,
        `WHEN NOT EXISTS (SELECT 1 FROM pg_stat_wal_receiver) THEN NULL`,
        `WHEN pg_last_wal_receive_lsn() = pg_last_wal_replay_lsn() THEN 0`,
        `ELSE GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (clock_timestamp() - pg_last_xact_replay_timestamp())) * 1000))`,
        `END AS "lagInMs"`,
      ].join(" "),
    );
  });
});

describe("ReadReplicaRouting.LISTS_FROM_REPLICA", () => {
  const modelsByTable: Map<string, BaseModel> = new Map<string, BaseModel>();

  for (const entity of Entities) {
    const model: BaseModel = new (entity as unknown as { new (): BaseModel })();

    if (model.tableName) {
      modelsByTable.set(model.tableName, model);
    }
  }

  test("names only tables OneUptime has, each one project's - a read routes only with its project", () => {
    expect(ReadReplicaRouting.LISTS_FROM_REPLICA.size).toBeGreaterThan(40);

    for (const tableName of ReadReplicaRouting.LISTS_FROM_REPLICA) {
      const model: BaseModel | undefined = modelsByTable.get(tableName);

      expect({ tableName, known: Boolean(model) }).toEqual({
        tableName,
        known: true,
      });
      expect({ tableName, tenantColumn: model!.getTenantColumn() }).toEqual({
        tableName,
        tenantColumn: "projectId",
      });
    }
  });

  test("leaves out what people edit, though named a feed or a log", () => {
    for (const tableName of [
      "OnCallDutyPolicyScheduleCalendarFeed",
      "ProjectOnCallCalendarFeed",
      "ScheduledMaintenanceCalendarFeed",
      "UserOnCallCalendarFeed",
      "SecurityBlocklistFeed",
      "ThreatIntelFeed",
      "ScheduledMaintenanceExternalCalendarEvent",
      "OnCallDutyPolicyTimeLog",
      "Incident",
      "Alert",
      "Monitor",
      "StatusPage",
    ]) {
      expect({
        tableName,
        listed: ReadReplicaRouting.readsListsFromReplica(tableName),
      }).toEqual({ tableName, listed: false });
    }
  });

  test("names timelines, feeds and logs", () => {
    for (const tableName of [
      "IncidentStateTimeline",
      "AlertStateTimeline",
      "MonitorStatusTimeline",
      "IncidentFeed",
      "AlertFeed",
      "SmsLog",
      "EmailLog",
      "CallLog",
      "WorkflowLog",
      "OnCallDutyPolicyExecutionLog",
    ]) {
      expect(ReadReplicaRouting.readsListsFromReplica(tableName)).toBe(true);
    }
  });
});
