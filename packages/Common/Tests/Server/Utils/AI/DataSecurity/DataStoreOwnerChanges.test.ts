import { Results } from "../../../../../Server/Services/AnalyticsDatabaseService";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import DataStoreOwnerEvidenceReader, {
  DataStoreForChangesRead,
  MAX_CHANGE_ROWS_PER_STORE,
  MAX_STORES_PER_CHANGES_READ,
  OWNER_CHANGE_LOOKBACK_IN_DAYS,
} from "../../../../../Server/Utils/AI/DataSecurity/Owners/DataStoreOwnerEvidenceReader";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import logger from "../../../../../Server/Utils/Logger";
import OneUptimeDate from "../../../../../Types/Date";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { DataStoreOwnerChangeFact } from "../../../../../Utils/DataSecurity/DataStoreOwnerEvidence";
import {
  ChangeEventAttribute,
  ChangeEventSource,
} from "../../../../../Utils/Telemetry/ChangeEventFields";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * WHO CHANGED EACH STORE, READ FOR MANY STORES AT ONCE (#12269).
 *
 * OneUptime AI's owners run read the cloud's change log once for every
 * store it planned for: up to 2,000 reads of the project's last 90 days of
 * changes, the stores that came to nothing included. Now one read asks
 * about MAX_STORES_PER_CHANGES_READ stores, by every id a change names them
 * by, and each store's facts are worked out from its rows.
 *
 * Here the change log is a list of changes, and each read is answered as
 * ClickHouse answers its statement: a store's own read (buildChangesStatement)
 * by actor, a read of many (buildChangesOfStoresStatement) by the ids a
 * change names and its actor. Each store's facts from the read of many must
 * be what its own read finds. DataStoreOwnerChangesClickhouseIntegration
 * runs both statements against a real ClickHouse.
 */

const PROJECT: ObjectID = new ObjectID("12269000-0000-4000-8000-000000000001");
const NOW: Date = new Date("2026-12-03T12:00:00.000Z");
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

interface Change {
  // oneuptime.resource.id: the store's Cloud Resource.
  resourceId?: string;
  // cloud.resource_id: its id at the provider.
  providerId?: string;
  actor: string;
  operation: string;
  daysAgo: number;
  // The change's minute in the day: changes of a day kept apart.
  minute?: number;
  source?: string;
  projectId?: ObjectID;
}

function timeOf(change: Change): number {
  return (
    NOW.getTime() - change.daysAgo * DAY_IN_MS + (change.minute || 0) * 60000
  );
}

// What both statements ask of every change, before which store it is.
function isRead(change: Change): boolean {
  return (
    (change.projectId || PROJECT).toString() === PROJECT.toString() &&
    timeOf(change) >=
      NOW.getTime() - OWNER_CHANGE_LOOKBACK_IN_DAYS * DAY_IN_MS &&
    (change.source || ChangeEventSource.Cloud) === ChangeEventSource.Cloud &&
    change.actor !== ""
  );
}

// A store's id at the provider, and its last segment.
function providerIdsOf(store: DataStoreForChangesRead): Array<string> {
  const id: string = (store.providerResourceId || "").trim();

  if (!id) {
    return [];
  }

  const segment: string = id.split(/[/:]/).pop()?.trim() || "";

  return segment && segment !== id ? [id, segment] : [id];
}

interface Group {
  key: Array<string>;
  operation: string;
  operationAt: number;
  changes: number;
  last: number;
}

// GROUP BY the keys: argMax(operation, time), count(), max(time).
function groupBy(
  changes: Array<Change>,
  keyOf: (change: Change) => Array<string>,
): Array<Group> {
  const groups: Map<string, Group> = new Map();

  for (const change of changes) {
    const key: Array<string> = keyOf(change);
    const at: number = timeOf(change);
    const group: Group = groups.get(JSON.stringify(key)) || {
      key,
      operation: change.operation,
      operationAt: at,
      changes: 0,
      last: at,
    };

    group.changes++;
    group.last = Math.max(group.last, at);

    if (at > group.operationAt) {
      group.operation = change.operation;
      group.operationAt = at;
    }

    groups.set(JSON.stringify(key), group);
  }

  return Array.from(groups.values()).sort((a: Group, b: Group): number => {
    return b.changes - a.changes || b.last - a.last;
  });
}

// A store's own read, as ClickHouse answers buildChangesStatement: 64-bit numbers quoted.
function ownRows(
  log: Array<Change>,
  store: DataStoreForChangesRead,
): Array<JSONObject> {
  const cloudResourceId: string = store.cloudResourceId?.toString() || "";
  const providerIds: Array<string> = providerIdsOf(store);

  return groupBy(
    log.filter((change: Change): boolean => {
      return (
        isRead(change) &&
        ((cloudResourceId !== "" && change.resourceId === cloudResourceId) ||
          providerIds.includes(change.providerId || ""))
      );
    }),
    (change: Change): Array<string> => {
      return [change.actor];
    },
  )
    .slice(0, 10)
    .map((group: Group): JSONObject => {
      return {
        actor: group.key[0]!,
        operation: group.operation,
        changes: String(group.changes),
        lastChangedAtInMs: String(group.last),
      };
    });
}

// A read of many stores, as ClickHouse answers buildChangesOfStoresStatement.
function manyRows(
  log: Array<Change>,
  stores: Array<DataStoreForChangesRead>,
): Array<JSONObject> {
  const cloudResourceIds: Set<string> = new Set(
    stores
      .map((store: DataStoreForChangesRead): string => {
        return store.cloudResourceId?.toString() || "";
      })
      .filter(Boolean),
  );
  const providerIds: Set<string> = new Set(stores.flatMap(providerIdsOf));

  return groupBy(
    log.filter((change: Change): boolean => {
      return (
        isRead(change) &&
        (cloudResourceIds.has(change.resourceId || "") ||
          providerIds.has(change.providerId || ""))
      );
    }),
    (change: Change): Array<string> => {
      return [change.resourceId || "", change.providerId || "", change.actor];
    },
  )
    .slice(0, stores.length * MAX_CHANGE_ROWS_PER_STORE)
    .map((group: Group): JSONObject => {
      return {
        cloudResourceId: group.key[0]!,
        providerResourceId: group.key[1]!,
        actor: group.key[2]!,
        operation: group.operation,
        changes: String(group.changes),
        lastChangedAtInMs: String(group.last),
      };
    });
}

function answer(rows: Array<JSONObject>): Results {
  return {
    json: async () => {
      return { data: rows };
    },
  } as unknown as Results;
}

function storeOf(
  name: string,
  ids: { cloudResourceId?: string; providerResourceId?: string },
): DataStoreForChangesRead {
  return {
    id: new ObjectID(`12269000-0000-4000-8000-${name.padStart(12, "0")}`),
    cloudResourceId: ids.cloudResourceId
      ? new ObjectID(ids.cloudResourceId)
      : undefined,
    providerResourceId: ids.providerResourceId,
  } as DataStoreForChangesRead;
}

const CLOUD_A: string = "12269000-0000-4000-8000-0000000c000a";
const CLOUD_C: string = "12269000-0000-4000-8000-0000000c000c";

const A: DataStoreForChangesRead = storeOf("a", {
  cloudResourceId: CLOUD_A,
  providerResourceId: "arn:aws:s3:::bucket-a",
});
const B: DataStoreForChangesRead = storeOf("b", {
  providerResourceId: "arn:aws:s3:::bucket-b",
});
const C: DataStoreForChangesRead = storeOf("c", { cloudResourceId: CLOUD_C });
// D's last segment is E's whole id: a change of `orders` is each one's, as each own read finds it.
const D: DataStoreForChangesRead = storeOf("d", {
  providerResourceId: "arn:aws:dynamodb:us-east-1:1:table/orders",
});
const E: DataStoreForChangesRead = storeOf("e", {
  providerResourceId: " orders ",
});
// Nothing the change log could name it by.
const F: DataStoreForChangesRead = storeOf("f", {});
const G: DataStoreForChangesRead = storeOf("1a", {
  providerResourceId: "projects/p/buckets/busy",
});

const STORES: Array<DataStoreForChangesRead> = [A, B, C, D, E, F, G];

const LOG: Array<Change> = [
  // A, named both ways by one change: counted once.
  {
    resourceId: CLOUD_A,
    providerId: "bucket-a",
    actor: "user/alice",
    operation: "PutBucketPolicy",
    daysAgo: 3,
  },
  // A by its Cloud Resource alone, later: the last operation.
  {
    resourceId: CLOUD_A,
    actor: "user/alice",
    operation: "PutBucketTagging",
    daysAgo: 1,
  },
  // A by its whole ARN.
  {
    providerId: "arn:aws:s3:::bucket-a",
    actor: "role/terraform-ci",
    operation: "PutBucketEncryption",
    daysAgo: 10,
  },
  {
    providerId: "arn:aws:s3:::bucket-a",
    actor: "role/terraform-ci",
    operation: "PutBucketVersioning",
    daysAgo: 9,
  },
  {
    providerId: "bucket-a",
    actor: "role/terraform-ci",
    operation: "PutBucketAcl",
    daysAgo: 8,
  },
  // A's Cloud Resource, B's ARN: one change of each store's.
  {
    resourceId: CLOUD_A,
    providerId: "arn:aws:s3:::bucket-b",
    actor: "user/bob",
    operation: "PutBucketCors",
    daysAgo: 2,
  },
  // A blank actor after trimming: counted, and left out after the limit.
  {
    resourceId: CLOUD_A,
    actor: "   ",
    operation: "PutBucketLogging",
    daysAgo: 4,
  },
  // Not read: another project, not the cloud's, before the 90 days, no actor.
  {
    resourceId: CLOUD_A,
    actor: "user/mallory",
    operation: "DeleteBucket",
    daysAgo: 1,
    projectId: new ObjectID("12269000-0000-4000-8000-000000000002"),
  },
  {
    resourceId: CLOUD_A,
    actor: "user/mallory",
    operation: "Deploy",
    daysAgo: 1,
    source: "deploy",
  },
  {
    providerId: "bucket-a",
    actor: "user/old",
    operation: "CreateBucket",
    daysAgo: 91,
  },
  {
    providerId: "bucket-a",
    actor: "",
    operation: "PutBucketTagging",
    daysAgo: 1,
  },
  // B by its last segment.
  {
    providerId: "bucket-b",
    actor: "user/carol",
    operation: "PutBucketPolicy",
    daysAgo: 5,
  },
  // C by its Cloud Resource; a change of another resource is nobody's here.
  {
    resourceId: CLOUD_C,
    actor: "role/db-admin",
    operation: "ModifyDBInstance",
    daysAgo: 6,
  },
  {
    resourceId: "12269000-0000-4000-8000-0000000c00ff",
    actor: "role/db-admin",
    operation: "ModifyDBInstance",
    daysAgo: 6,
  },
  // D's whole ARN, and `orders`: D's and E's.
  {
    providerId: "arn:aws:dynamodb:us-east-1:1:table/orders",
    actor: "role/app",
    operation: "UpdateTable",
    daysAgo: 7,
  },
  {
    providerId: "orders",
    actor: "role/app",
    operation: "UpdateTimeToLive",
    daysAgo: 6,
  },
  {
    providerId: "orders",
    actor: "user/dave",
    operation: "TagResource",
    daysAgo: 6,
    minute: 30,
  },
];

// G: twelve actors, each with as many changes as its number - the ten most kept.
for (let actor: number = 1; actor <= 12; actor++) {
  for (let change: number = 0; change < actor; change++) {
    LOG.push({
      providerId: "busy",
      actor: `user/${String(actor).padStart(2, "0")}`,
      operation: change === actor - 1 ? "SetIamPolicy" : "PatchBucket",
      daysAgo: 20 - change,
      minute: actor,
    });
  }
}

// As many changes of G as user/03, all before its last: the eleventh, left out.
for (const daysAgo of [30, 29, 28]) {
  LOG.push({
    providerId: "projects/p/buckets/busy",
    actor: "user/tie-early",
    operation: "PatchBucket",
    daysAgo,
  });
}

let execute: SpyInstance<typeof ChangeEventService.executeQuery>;

beforeEach(() => {
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
  execute = jest.spyOn(ChangeEventService, "executeQuery");
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined as never;
  });
  jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

// Each store's facts, as its own read finds them.
async function ownReads(
  log: Array<Change>,
  stores: Array<DataStoreForChangesRead>,
): Promise<Record<string, Array<DataStoreOwnerChangeFact>>> {
  const facts: Record<string, Array<DataStoreOwnerChangeFact>> = {};

  for (const store of stores) {
    // A store with no id the change log could name asks nothing.
    if (store.cloudResourceId || providerIdsOf(store).length > 0) {
      execute.mockResolvedValueOnce(answer(ownRows(log, store)));
    }

    facts[store.id!.toString()] =
      await DataStoreOwnerEvidenceReader.readChanges({
        projectId: PROJECT,
        store,
      });
  }

  return facts;
}

describe("who changed each store, read for many stores at once (#12269)", () => {
  test("each store's facts are what its own read finds", async () => {
    const own: Record<string, Array<DataStoreOwnerChangeFact>> = await ownReads(
      LOG,
      STORES,
    );

    // F has no id the change log could name: its own read asks nothing.
    expect(execute).toHaveBeenCalledTimes(STORES.length - 1);

    execute.mockReset();
    execute.mockImplementation((async () => {
      return answer(manyRows(LOG, STORES));
    }) as never);

    const many: Map<
      string,
      Array<DataStoreOwnerChangeFact>
    > = await DataStoreOwnerEvidenceReader.readChangesOfStores({
      projectId: PROJECT,
      stores: STORES,
    });

    expect(execute).toHaveBeenCalledTimes(1);
    expect(Object.fromEntries(many)).toEqual(own);
  });

  test("what the stores' facts are, as the change log has them", async () => {
    execute.mockImplementation((async () => {
      return answer(manyRows(LOG, STORES));
    }) as never);

    const many: Map<
      string,
      Array<DataStoreOwnerChangeFact>
    > = await DataStoreOwnerEvidenceReader.readChangesOfStores({
      projectId: PROJECT,
      stores: STORES,
    });
    const at: (daysAgo: number, minute?: number) => string = (
      daysAgo: number,
      minute: number = 0,
    ): string => {
      return new Date(
        NOW.getTime() - daysAgo * DAY_IN_MS + minute * 60000,
      ).toISOString();
    };

    expect(many.get(A.id!.toString())).toEqual([
      // Its three changes by its ARN, whole or by its name.
      {
        actor: "role/terraform-ci",
        operation: "PutBucketAcl",
        changeCount: 3,
        lastChangedAt: at(8),
      },
      // Named both ways by one change, and by its Cloud Resource by another: two, the last one's operation.
      {
        actor: "user/alice",
        operation: "PutBucketTagging",
        changeCount: 2,
        lastChangedAt: at(1),
      },
      {
        actor: "user/bob",
        operation: "PutBucketCors",
        changeCount: 1,
        lastChangedAt: at(2),
      },
    ]);
    expect(many.get(B.id!.toString())).toEqual([
      {
        actor: "user/bob",
        operation: "PutBucketCors",
        changeCount: 1,
        lastChangedAt: at(2),
      },
      {
        actor: "user/carol",
        operation: "PutBucketPolicy",
        changeCount: 1,
        lastChangedAt: at(5),
      },
    ]);
    expect(many.get(C.id!.toString())).toEqual([
      {
        actor: "role/db-admin",
        operation: "ModifyDBInstance",
        changeCount: 1,
        lastChangedAt: at(6),
      },
    ]);
    expect(many.get(D.id!.toString())).toEqual([
      {
        actor: "role/app",
        operation: "UpdateTimeToLive",
        changeCount: 2,
        lastChangedAt: at(6),
      },
      {
        actor: "user/dave",
        operation: "TagResource",
        changeCount: 1,
        lastChangedAt: at(6, 30),
      },
    ]);
    // `orders` alone: one change each, the later first.
    expect(many.get(E.id!.toString())).toEqual([
      {
        actor: "user/dave",
        operation: "TagResource",
        changeCount: 1,
        lastChangedAt: at(6, 30),
      },
      {
        actor: "role/app",
        operation: "UpdateTimeToLive",
        changeCount: 1,
        lastChangedAt: at(6),
      },
    ]);
    expect(many.get(F.id!.toString())).toEqual([]);

    // The ten with the most changes; of two with as many, the later (user/03, not user/tie-early).
    expect(
      many.get(G.id!.toString())!.map((fact: DataStoreOwnerChangeFact) => {
        return [fact.actor, fact.changeCount];
      }),
    ).toEqual([
      ["user/12", 12],
      ["user/11", 11],
      ["user/10", 10],
      ["user/09", 9],
      ["user/08", 8],
      ["user/07", 7],
      ["user/06", 6],
      ["user/05", 5],
      ["user/04", 4],
      ["user/03", 3],
    ]);
  });

  test("asks about every store's ids at once, as parameters, by the ids a change names and its actor", () => {
    const since: Date = new Date(NOW.getTime() - 90 * DAY_IN_MS);
    const statement: Statement | null =
      DataStoreOwnerEvidenceReader.buildChangesOfStoresStatement({
        projectId: PROJECT,
        stores: [A, B, D, E, F],
        since,
      });

    expect(statement).not.toBeNull();

    const query: string = statement!.query.replace(/\s+/g, " ");

    expect(query).toContain(
      "GROUP BY cloudResourceId, providerResourceId, actor ORDER BY changes DESC, lastChangedAtInMs DESC LIMIT",
    );
    expect(query).toContain("argMax(");
    expect(query).toContain("count() AS changes");
    expect(query).toContain("retentionDate >= now()");
    expect(query).toContain("max_execution_time");
    expect(query).not.toContain("bucket-a");

    const values: Array<unknown> = Object.values(statement!.query_params);

    expect(values).toContainEqual(PROJECT.toString());
    expect(values).toContainEqual(ChangeEventAttribute.ResourceId);
    expect(values).toContainEqual(ChangeEventAttribute.CloudResourceId);
    expect(values).toContainEqual(ChangeEventAttribute.CloudActor);
    expect(values).toContainEqual(ChangeEventSource.Cloud);
    expect(values).toContainEqual([CLOUD_A]);
    // Each id once, however many stores it names.
    expect(values).toContainEqual([
      "arn:aws:s3:::bucket-a",
      "bucket-a",
      "arn:aws:s3:::bucket-b",
      "bucket-b",
      "arn:aws:dynamodb:us-east-1:1:table/orders",
      "orders",
    ]);
    // A row for each actor of each store under each pair of ids, at most.
    expect(values).toContainEqual(5 * MAX_CHANGE_ROWS_PER_STORE);
  });

  test("stores with no id the change log could name ask nothing", async () => {
    expect(
      DataStoreOwnerEvidenceReader.buildChangesOfStoresStatement({
        projectId: PROJECT,
        stores: [F, storeOf("ff", { providerResourceId: "  " })],
        since: NOW,
      }),
    ).toBeNull();

    const many: Map<
      string,
      Array<DataStoreOwnerChangeFact>
    > = await DataStoreOwnerEvidenceReader.readChangesOfStores({
      projectId: PROJECT,
      stores: [F, { id: null } as DataStoreForChangesRead],
    });

    expect(execute).not.toHaveBeenCalled();
    // A store without an id of its own is not answered for.
    expect(Object.fromEntries(many)).toEqual({ [F.id!.toString()]: [] });
  });

  test("2,000 stores: four reads of the change log, MAX_STORES_PER_CHANGES_READ stores each", async () => {
    const stores: Array<DataStoreForChangesRead> = Array.from(
      { length: 2000 },
      (_: unknown, index: number): DataStoreForChangesRead => {
        return storeOf(`b${index}`, {
          providerResourceId: `arn:aws:s3:::bucket-${index}`,
        });
      },
    );
    const log: Array<Change> = stores.map(
      (_: DataStoreForChangesRead, index: number): Change => {
        return {
          providerId: `bucket-${index}`,
          actor: `user/${index % 7}`,
          operation: "PutBucketPolicy",
          daysAgo: 1 + (index % 30),
        };
      },
    );

    execute.mockImplementation((async (statement: Statement | string) => {
      const asked: Set<string> = new Set(
        (Object.values((statement as Statement).query_params).find(
          (value: unknown): boolean => {
            return Array.isArray(value) && String(value[0]).startsWith("arn:");
          },
        ) || []) as Array<string>,
      );

      return answer(
        manyRows(
          log,
          stores.filter((store: DataStoreForChangesRead): boolean => {
            return asked.has(store.providerResourceId!);
          }),
        ),
      );
    }) as never);

    const many: Map<
      string,
      Array<DataStoreOwnerChangeFact>
    > = await DataStoreOwnerEvidenceReader.readChangesOfStores({
      projectId: PROJECT,
      stores,
    });

    expect(MAX_STORES_PER_CHANGES_READ).toBe(500);
    expect(execute).toHaveBeenCalledTimes(4);
    expect(many.size).toBe(2000);
    expect(many.get(stores[1999]!.id!.toString())).toEqual([
      {
        actor: "user/4",
        operation: "PutBucketPolicy",
        changeCount: 1,
        lastChangedAt: new Date(
          NOW.getTime() - (1 + (1999 % 30)) * DAY_IN_MS,
        ).toISOString(),
      },
    ]);
  });

  test("a read that fails leaves its stores with no changes, as a store's own read does, and the others are read", async () => {
    const stores: Array<DataStoreForChangesRead> = Array.from(
      { length: MAX_STORES_PER_CHANGES_READ + 2 },
      (_: unknown, index: number): DataStoreForChangesRead => {
        return storeOf(`c${index}`, { providerResourceId: `bucket-${index}` });
      },
    );
    const log: Array<Change> = [
      { providerId: "bucket-0", actor: "user/a", operation: "Put", daysAgo: 1 },
      {
        providerId: `bucket-${MAX_STORES_PER_CHANGES_READ + 1}`,
        actor: "user/b",
        operation: "Put",
        daysAgo: 1,
      },
    ];

    execute
      .mockRejectedValueOnce(new Error("ClickHouse is down") as never)
      .mockResolvedValueOnce(
        answer(manyRows(log, stores.slice(MAX_STORES_PER_CHANGES_READ))),
      );

    const many: Map<
      string,
      Array<DataStoreOwnerChangeFact>
    > = await DataStoreOwnerEvidenceReader.readChangesOfStores({
      projectId: PROJECT,
      stores,
    });

    expect(execute).toHaveBeenCalledTimes(2);
    expect(many.get(stores[0]!.id!.toString())).toEqual([]);
    expect(
      many.get(stores[MAX_STORES_PER_CHANGES_READ + 1]!.id!.toString()),
    ).toEqual([
      {
        actor: "user/b",
        operation: "Put",
        changeCount: 1,
        lastChangedAt: new Date(NOW.getTime() - DAY_IN_MS).toISOString(),
      },
    ]);
    expect(logger.error).toHaveBeenCalledTimes(1);
    expect(logger.error).toHaveBeenCalledWith(
      `DataSecurity owners: could not read who changed ${MAX_STORES_PER_CHANGES_READ} stores of project ${PROJECT.toString()}: Error: ClickHouse is down`,
    );
  });

  test("a read that fills its rows says so", async () => {
    execute.mockResolvedValueOnce(
      answer(
        Array.from(
          { length: 2 * MAX_CHANGE_ROWS_PER_STORE },
          (_: unknown, index: number): JSONObject => {
            return {
              cloudResourceId: "",
              providerResourceId: "bucket-b",
              actor: `user/${index}`,
              operation: "Put",
              changes: "1",
              lastChangedAtInMs: String(NOW.getTime()),
            };
          },
        ),
      ),
    );

    const many: Map<
      string,
      Array<DataStoreOwnerChangeFact>
    > = await DataStoreOwnerEvidenceReader.readChangesOfStores({
      projectId: PROJECT,
      stores: [A, B],
    });

    expect(many.get(B.id!.toString())).toHaveLength(10);
    expect(logger.warn).toHaveBeenCalledWith(
      `DataSecurity owners: who changed 2 stores of project ${PROJECT.toString()} filled the read; the actors with the fewest changes may be left out`,
    );
  });
});
