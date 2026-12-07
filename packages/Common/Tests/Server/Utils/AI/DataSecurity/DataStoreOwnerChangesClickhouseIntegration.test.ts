import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ChangeEvent from "../../../../../Models/AnalyticsModels/ChangeEvent";
import ClickhouseDatabase from "../../../../../Server/Infrastructure/ClickhouseDatabase";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import DataStoreOwnerEvidenceReader, {
  DataStoreForChangesRead,
  MAX_STORES_PER_CHANGES_READ,
} from "../../../../../Server/Utils/AI/DataSecurity/Owners/DataStoreOwnerEvidenceReader";
import { getClickhouseDatabaseName } from "../../../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import logger from "../../../../../Server/Utils/Logger";
import OneUptimeDate from "../../../../../Types/Date";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { DataStoreOwnerChangeFact } from "../../../../../Utils/DataSecurity/DataStoreOwnerEvidence";

/*
 * WHO CHANGED EACH STORE, READ FOR MANY STORES AT ONCE, IN A REAL
 * CLICKHOUSE (#12269).
 *
 * OneUptime AI's owners run read the change log once for every store it
 * planned for. Now one read asks about up to MAX_STORES_PER_CHANGES_READ
 * stores (buildChangesOfStoresStatement), and each store's facts are
 * worked out from its rows (matchChangeRows). Here both statements run
 * against the change table the model builds, with changes as
 * CloudChangeRecorder writes them, and each store's facts from the read of
 * many must be what its own read (buildChangesStatement) finds:
 *
 *  - a change that names a store both ways counts once, and one that names
 *    two stores counts for each;
 *  - a last segment one store's ARN ends in, and another store's whole id,
 *    is each one's;
 *  - another project's changes, other sources', those older than 90 days
 *    and those with no actor are nobody's;
 *  - the ten actors with the most changes, the later first of two with as
 *    many;
 *  - 1,001 stores take three reads.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `owner_changes_${process.pid}_${Date.now()}`;
// The database the product's statements name, swapped for this suite's own.
const defaultDatabase: string = getClickhouseDatabaseName();

const PROJECT_ID: ObjectID = new ObjectID(
  "12269000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12269000-0000-4000-8000-000000000002",
);
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
// Whole seconds: the change table keeps nanoseconds, the facts milliseconds.
const NOW: Date = new Date(Math.floor(Date.now() / 1000) * 1000);

const CLOUD_A: string = "12269000-0000-4000-8000-0000000c000a";
const CLOUD_C: string = "12269000-0000-4000-8000-0000000c000c";

let client: ClickHouseClient;
let reads: number = 0;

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

const A: DataStoreForChangesRead = storeOf("a", {
  cloudResourceId: CLOUD_A,
  providerResourceId: "arn:aws:s3:::bucket-a",
});
const B: DataStoreForChangesRead = storeOf("b", {
  providerResourceId: "arn:aws:s3:::bucket-b",
});
const C: DataStoreForChangesRead = storeOf("c", { cloudResourceId: CLOUD_C });
const D: DataStoreForChangesRead = storeOf("d", {
  providerResourceId: "arn:aws:dynamodb:us-east-1:1:table/orders",
});
const E: DataStoreForChangesRead = storeOf("e", {
  providerResourceId: "orders",
});
const F: DataStoreForChangesRead = storeOf("f", {});
const G: DataStoreForChangesRead = storeOf("1a", {
  providerResourceId: "projects/p/buckets/busy",
});

const STORES: Array<DataStoreForChangesRead> = [A, B, C, D, E, F, G];

/*
 * 1,001 stores: three reads. Every third one's whole id is the name the
 * ARN before it ends in - store 500's is store 499's, in the read before.
 */
const MANY: Array<DataStoreForChangesRead> = Array.from(
  { length: 2 * MAX_STORES_PER_CHANGES_READ + 1 },
  (_: unknown, index: number): DataStoreForChangesRead => {
    return storeOf(`b${index}`, {
      providerResourceId:
        index % 3 === 2 ? `logs-${index - 1}` : `arn:aws:s3:::logs-${index}`,
    });
  },
);

interface Change {
  resourceId?: string;
  providerId?: string;
  actor: string;
  operation: string;
  daysAgo: number;
  minute?: number;
  source?: string;
  projectId?: ObjectID;
}

// ClickHouse's own DateTime64(9) text, in UTC.
function clickhouseTime(date: Date): string {
  return `${date.toISOString().replace("T", " ").replace("Z", "")}000000`;
}

let rowNumber: number = 0;

// A change as CloudChangeRecorder writes it.
function changeRow(change: Change): JSONObject {
  const at: Date = new Date(
    NOW.getTime() - change.daysAgo * DAY_IN_MS + (change.minute || 0) * 60000,
  );
  const attributes: Record<string, string> = {
    "oneuptime.change.source": change.source || "cloud",
    "oneuptime.cloud.actor": change.actor,
    "oneuptime.cloud.operation": change.operation,
    "oneuptime.resource.type": "CloudResource",
    ...(change.resourceId
      ? { "oneuptime.resource.id": change.resourceId }
      : {}),
    ...(change.providerId ? { "cloud.resource_id": change.providerId } : {}),
  };

  rowNumber++;

  return {
    _id: `12269000-0000-4000-9000-${String(rowNumber).padStart(12, "0")}`,
    projectId: (change.projectId || PROJECT_ID).toString(),
    primaryEntityId: "",
    primaryEntityType: "",
    time: clickhouseTime(at),
    eventType: "cloud-change",
    title: `${change.operation} by ${change.actor}`,
    description: "",
    attributes,
    attributeKeys: Object.keys(attributes),
    // Kept: the reads leave out rows past their retention.
    retentionDate: clickhouseTime(new Date(Date.now() + 30 * DAY_IN_MS)).slice(
      0,
      19,
    ),
    createdAt: clickhouseTime(at).slice(0, 19),
    updatedAt: clickhouseTime(at).slice(0, 19),
  };
}

const LOG: Array<Change> = [
  // A, named both ways by one change, and by its Cloud Resource alone, later.
  {
    resourceId: CLOUD_A,
    providerId: "bucket-a",
    actor: "user/alice",
    operation: "PutBucketPolicy",
    daysAgo: 3,
  },
  {
    resourceId: CLOUD_A,
    actor: "user/alice",
    operation: "PutBucketTagging",
    daysAgo: 1,
  },
  // A by its ARN, whole or by its name.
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
  // A's Cloud Resource and B's ARN: one change of each store's.
  {
    resourceId: CLOUD_A,
    providerId: "arn:aws:s3:::bucket-b",
    actor: "user/bob",
    operation: "PutBucketCors",
    daysAgo: 2,
  },
  // A blank actor after trimming: left out after the ten are taken.
  {
    resourceId: CLOUD_A,
    actor: "   ",
    operation: "PutBucketLogging",
    daysAgo: 4,
  },
  // Nobody's: another project, not the cloud's, before the 90 days, no actor.
  {
    resourceId: CLOUD_A,
    actor: "user/mallory",
    operation: "DeleteBucket",
    daysAgo: 1,
    projectId: OTHER_PROJECT_ID,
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
  {
    providerId: "bucket-b",
    actor: "user/carol",
    operation: "PutBucketPolicy",
    daysAgo: 5,
  },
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
  // D's ARN, and `orders`: D's and E's.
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

// G: twelve actors, each with as many changes as its number.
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

// As many changes of G as user/03, all before its last: the eleventh.
for (const daysAgo of [30, 29, 28]) {
  LOG.push({
    providerId: "projects/p/buckets/busy",
    actor: "user/tie-early",
    operation: "PatchBucket",
    daysAgo,
  });
}

// The 1,001 stores: a change or three each, some by another store's name.
MANY.forEach((_: DataStoreForChangesRead, index: number): void => {
  for (let change: number = 0; change <= index % 3; change++) {
    LOG.push({
      providerId: change === 1 ? `arn:aws:s3:::logs-${index}` : `logs-${index}`,
      actor: `user/${(index + change) % 5}`,
      operation: change === 0 ? "PutBucketPolicy" : "PutBucketTagging",
      daysAgo: 1 + ((index + change) % 60),
      minute: change,
    });
  }
});

async function run(statement: Statement): Promise<Array<JSONObject>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: statement.query.split(`${defaultDatabase}.`).join(`${database}.`),
    query_params: Object.fromEntries(
      Object.entries(statement.query_params).map(
        ([key, value]: [string, unknown]): [string, unknown] => {
          return [key, value === defaultDatabase ? database : value];
        },
      ),
    ),
    format: "JSON",
  });

  return ((await result.json()) as { data: Array<JSONObject> }).data;
}

// Each store's facts, as its own read finds them.
async function ownReads(
  stores: Array<DataStoreForChangesRead>,
): Promise<Record<string, Array<DataStoreOwnerChangeFact>>> {
  const facts: Record<string, Array<DataStoreOwnerChangeFact>> = {};

  for (const store of stores) {
    facts[store.id!.toString()] =
      await DataStoreOwnerEvidenceReader.readChanges({
        projectId: PROJECT_ID,
        store,
      });
  }

  return facts;
}

integration(
  "who changed each store, read for many stores at once, in a real ClickHouse (#12269)",
  () => {
    beforeAll(async (): Promise<void> => {
      // The real ClickHouse HTTP client needs Node timers with unref().
      jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
      jest
        .spyOn(globalThis, "clearTimeout")
        .mockImplementation(nodeClearTimeout);

      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      // The credentials the URL names, as CI writes it; else config.env's.
      client = createClient({
        url: `${url.protocol}//${url.host}`,
        username:
          decodeURIComponent(url.username) ||
          process.env["CLICKHOUSE_USER"] ||
          "default",
        password: url.username
          ? decodeURIComponent(url.password)
          : process.env["CLICKHOUSE_PASSWORD"] || "",
        request_timeout: 300000,
      });

      await client.command({ query: `CREATE DATABASE ${database}` });

      // The change table with the model's own columns and keys.
      const model: ChangeEvent = new ChangeEvent();
      const columns: Statement = new StatementGenerator<ChangeEvent>({
        modelType: ChangeEvent,
        database: {
          getDatasourceOptions: (): { database: string } => {
            return { database };
          },
        } as unknown as ClickhouseDatabase,
      }).toColumnsCreateStatement(model.tableColumns);

      await client.command({
        query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
        query_params: columns.query_params,
      });

      await client.insert({
        table: `${database}.${model.tableName}`,
        format: "JSONEachRow",
        values: LOG.map(changeRow),
      });

      // Each read the product makes, sent by the real client to this suite's database.
      jest.spyOn(ChangeEventService, "executeQuery").mockImplementation((async (
        statement: Statement | string,
      ): Promise<unknown> => {
        reads++;

        const data: Array<JSONObject> = await run(statement as Statement);

        return {
          json: (): Promise<unknown> => {
            return Promise.resolve({ data });
          },
        };
      }) as never);
      jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
        return new Date(NOW.getTime());
      });
      jest.spyOn(logger, "error").mockImplementation((): void => {});
      jest.spyOn(logger, "warn").mockImplementation((): void => {});
    });

    afterAll(async (): Promise<void> => {
      // Closed while the client still has Node's timers to close with.
      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
        await client.close();
      }

      jest.restoreAllMocks();
    });

    beforeEach((): void => {
      reads = 0;
    });

    test("each store's facts from one read of many are what its own read finds", async () => {
      const own: Record<
        string,
        Array<DataStoreOwnerChangeFact>
      > = await ownReads(STORES);

      // F has nothing the change log could name it by: its own read asks nothing.
      expect(reads).toBe(STORES.length - 1);

      reads = 0;

      const many: Map<
        string,
        Array<DataStoreOwnerChangeFact>
      > = await DataStoreOwnerEvidenceReader.readChangesOfStores({
        projectId: PROJECT_ID,
        stores: STORES,
      });

      expect(reads).toBe(1);
      expect(Object.fromEntries(many)).toEqual(own);
      expect(logger.error).not.toHaveBeenCalled();
    });

    test("what the stores' facts are, as the change log has them", async () => {
      const many: Map<
        string,
        Array<DataStoreOwnerChangeFact>
      > = await DataStoreOwnerEvidenceReader.readChangesOfStores({
        projectId: PROJECT_ID,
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
        {
          actor: "role/terraform-ci",
          operation: "PutBucketAcl",
          changeCount: 3,
          lastChangedAt: at(8),
        },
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
      expect(
        many.get(B.id!.toString())!.map((fact: DataStoreOwnerChangeFact) => {
          return fact.actor;
        }),
      ).toEqual(["user/bob", "user/carol"]);
      expect(many.get(C.id!.toString())).toHaveLength(1);
      expect(
        many.get(D.id!.toString())!.map((fact: DataStoreOwnerChangeFact) => {
          return [fact.actor, fact.changeCount];
        }),
      ).toEqual([
        ["role/app", 2],
        ["user/dave", 1],
      ]);
      expect(
        many.get(E.id!.toString())!.map((fact: DataStoreOwnerChangeFact) => {
          return [fact.actor, fact.changeCount];
        }),
      ).toEqual([
        ["user/dave", 1],
        ["role/app", 1],
      ]);
      expect(many.get(F.id!.toString())).toEqual([]);
      expect(
        many.get(G.id!.toString())!.map((fact: DataStoreOwnerChangeFact) => {
          return fact.actor;
        }),
      ).toEqual([
        "user/12",
        "user/11",
        "user/10",
        "user/09",
        "user/08",
        "user/07",
        "user/06",
        "user/05",
        "user/04",
        "user/03",
      ]);
    });

    test("1,001 stores: three reads, and each store's facts what its own read finds", async () => {
      const many: Map<
        string,
        Array<DataStoreOwnerChangeFact>
      > = await DataStoreOwnerEvidenceReader.readChangesOfStores({
        projectId: PROJECT_ID,
        stores: MANY,
      });

      expect(reads).toBe(3);
      expect(many.size).toBe(MANY.length);

      // Each read's first and last store, and every 37th, against its own read.
      const sample: Array<DataStoreForChangesRead> = MANY.filter(
        (_: DataStoreForChangesRead, index: number): boolean => {
          return (
            index % 37 === 0 ||
            index % MAX_STORES_PER_CHANGES_READ === 0 ||
            index % MAX_STORES_PER_CHANGES_READ ===
              MAX_STORES_PER_CHANGES_READ - 1
          );
        },
      );
      const own: Record<
        string,
        Array<DataStoreOwnerChangeFact>
      > = await ownReads(sample);

      for (const store of sample) {
        expect([
          store.providerResourceId,
          many.get(store.id!.toString()),
        ]).toEqual([store.providerResourceId, own[store.id!.toString()]]);
      }

      // Every store's own changes are found, and those its name shares with another's ARN.
      expect(
        sample.every((store: DataStoreForChangesRead): boolean => {
          return (many.get(store.id!.toString()) || []).length > 0;
        }),
      ).toBe(true);
    });
  },
);
