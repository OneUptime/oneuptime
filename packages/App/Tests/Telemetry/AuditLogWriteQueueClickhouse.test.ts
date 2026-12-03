import AuditLog from "Common/Models/AnalyticsModels/AuditLog";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import AuditLogAction from "Common/Types/AuditLog/AuditLogAction";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import UserType from "Common/Types/UserType";
import { WorkflowRunAs } from "Common/Types/Workflow/WorkflowRunAs";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * ------------------------------------------------------------------
 * WHAT A WORKER STORES IS WHAT THE CREATE STORED (#12230), against a real
 * ClickHouse.
 *
 * An audited change hands its entries to the AuditLogWrite queue, each as
 * the row ClickHouse stores (AuditLogWriteQueue.toRow), and a worker stores
 * a job's rows with one insert (AuditLogWriteQueue.run, through
 * AuditLogService.insertJsonRows). The recorder used to write each entry
 * with AuditLogService.create, an INSERT ... VALUES, and still does when
 * the queue cannot take it. Here the same entries are written both ways,
 * into a table built from the real AuditLog model, and the suite shows:
 *
 *   1. Every column the worker stores holds what the create stored, for an
 *      entry with every column set, and for one with only what an entry
 *      must have (no value, and an empty one, are both NULL; changes nobody
 *      set are []). Only the id and the time differ.
 *   2. The worker times an entry when it stores it, as the create did. An
 *      audit log export whose cursor is already past the moment the entry
 *      was recorded - stored late, after ClickHouse refused it for a while -
 *      still reads it.
 *   3. A job of 100 entries is stored by one insert, and every entry is
 *      read back as it was recorded.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server
 * (from packages/App):
 *
 *   docker run -d --rm -p 18126:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18126 \
 *     npx jest Tests/Telemetry/AuditLogWriteQueueClickhouse.test.ts
 *
 * The App Test workflow provides it; the guard at the bottom fails the run
 * there if it ever goes missing.
 * ------------------------------------------------------------------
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

import CoreAuditLogService, {
  AuditLogService,
} from "Common/Server/Services/AuditLogService";
import AuditLogWriteQueue from "Common/Server/Utils/AuditLog/AuditLogWriteQueue";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(180000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

// The audit log's table, as the model names it.
const TABLE: string = new AuditLog().tableName;

const database: string = `audit_log_write_queue_test_${process.pid}_${Date.now()}`;

const SECOND: number = 1000;
const HOUR: number = 60 * 60 * SECOND;

const PROJECT: ObjectID = new ObjectID("12230000-0000-4000-8000-0000000000c1");
const MONITOR: ObjectID = new ObjectID("12230000-0000-4000-8000-0000000000c2");
const PERSON: ObjectID = new ObjectID("12230000-0000-4000-8000-0000000000c3");

// Kept until a whole second a month ahead.
const KEPT_UNTIL: Date = new Date(
  Math.floor((Date.now() + 30 * 24 * HOUR) / SECOND) * SECOND,
);

// What a change looks like when it reaches ClickHouse: quotes, a backslash, a list, Unicode.
const CHANGES: Array<JSONObject> = [
  {
    field: "name",
    oldValue: 'Bob\'s "site" \\ (old)',
    newValue: "Ünïcødé — 网站 ✓",
  },
  { field: "labels", oldValue: [], newValue: ["prod", "eu-west"] },
  { field: "isEnabled", oldValue: true, newValue: false },
];

// An entry with every column the recorder can set.
function fullEntry(): AuditLog {
  const entry: AuditLog = new AuditLog();
  entry.projectId = PROJECT;
  entry.resourceType = "Monitor";
  entry.resourceId = MONITOR;
  entry.resourceName = 'Website\'s "home" page';
  entry.rootResourceType = "Monitor";
  entry.rootResourceId = MONITOR;
  entry.action = AuditLogAction.Update;
  entry.userId = PERSON;
  entry.userName = "Jane O'Neil";
  entry.userEmail = "jane@example.com";
  entry.userType = UserType.User;
  entry.apiKeyId = new ObjectID("12230000-0000-4000-8000-0000000000a1");
  entry.apiKeyName = "terraform";
  entry.mcpOAuthGrantId = new ObjectID("12230000-0000-4000-8000-0000000000a2");
  entry.mcpClientName = "Claude";
  entry.workflowId = new ObjectID("12230000-0000-4000-8000-0000000000a3");
  entry.workflowName = "Nightly";
  entry.workflowRunAs = WorkflowRunAs.ProjectOwner;
  entry.workflowRunAsCustomRoleName = "Releasers";
  entry.workflowRunAsGiverUserId = PERSON;
  entry.workflowRunAsGiverApiKeyId = new ObjectID(
    "12230000-0000-4000-8000-0000000000a4",
  );
  entry.workflowRunAsGiverName = "Jane O'Neil";
  entry.changes = CHANGES;
  entry.retentionDate = KEPT_UNTIL;
  return entry;
}

// An entry with only what one must have, an empty name and no changes.
function sparseEntry(): AuditLog {
  const entry: AuditLog = new AuditLog();
  entry.projectId = PROJECT;
  entry.resourceType = "Monitor";
  entry.resourceId = MONITOR;
  entry.resourceName = "";
  entry.action = AuditLogAction.Delete;
  entry.retentionDate = KEPT_UNTIL;
  return entry;
}

function job(rows: Array<JSONObject>): never {
  return { id: "audit-log-write-test", data: { rows } } as never;
}

integration("Audit log entries a worker stores, against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let service: AuditLogService;

  // Every stored row with these ids, by id, as ClickHouse returns them.
  async function storedRows(
    ids: Array<string>,
  ): Promise<Map<string, JSONObject>> {
    const result: { json: () => Promise<Array<JSONObject>> } =
      (await client.query({
        // _id is a String column: a UUID list matches none of it.
        query: `SELECT * FROM ${database}.${TABLE} WHERE _id IN ({ids:Array(String)})`,
        query_params: { ids },
        format: "JSONEachRow",
      })) as unknown as { json: () => Promise<Array<JSONObject>> };

    const rows: Map<string, JSONObject> = new Map();

    for (const row of await result.json()) {
      rows.set(String(row["_id"]), row);
    }

    return rows;
  }

  /*
   * An insert is answered a moment before its rows can be read (as the
   * export read suite found): wait until every one can be.
   */
  async function readWhenStored(
    ids: Array<string>,
  ): Promise<Map<string, JSONObject>> {
    for (let attempt: number = 0; attempt < 120; attempt++) {
      const rows: Map<string, JSONObject> = await storedRows(ids);

      if (rows.size === ids.length) {
        return rows;
      }

      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 250);
      });
    }

    throw new Error(`Not every one of ${ids.length} entries became readable.`);
  }

  // A stored row but for its id and its time: what the entry says.
  function said(row: JSONObject | undefined): JSONObject {
    const copy: JSONObject = { ...row };
    delete copy["_id"];
    delete copy["createdAt"];
    return copy;
  }

  // Written as the recorder writes an entry the queue does not take.
  async function writeThroughCreate(entry: AuditLog): Promise<string> {
    await service.create({ data: entry, props: { isRoot: true } });
    return entry.id!.toString();
  }

  // Queued as the recorder queues an entry, and stored as a worker stores its job.
  async function writeThroughQueue(
    entries: Array<AuditLog>,
  ): Promise<Array<string>> {
    const rows: Array<JSONObject> = entries.map(
      (entry: AuditLog): JSONObject => {
        return AuditLogWriteQueue.toRow(entry);
      },
    );

    await AuditLogWriteQueue.run(job(rows));

    return entries.map((entry: AuditLog): string => {
      return entry.id!.toString();
    });
  }

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 60000,
      // As the App's pools send them.
      compression: { request: true, response: true },
    };

    // connect() creates the database.
    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    /*
     * The model's columns, keys, TTL and settings, on one node: an install
     * creates the same table as a cluster's local table, read through a
     * Distributed one, which this server has no cluster for.
     */
    const model: AuditLog = new AuditLog();
    const columns: Statement = new StatementGenerator<AuditLog>({
      modelType: AuditLog,
      database: clickhouse,
    }).toColumnsCreateStatement(model.tableColumns);

    await client.command({
      query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")}) TTL ${model.ttlExpression} SETTINGS ${model.tableSettings}`,
      query_params: columns.query_params,
    });

    // The create's service, and the service a worker stores through: both on this database.
    service = new AuditLogService(clickhouse);
    service.ingestDatabase = clickhouse;
    service.ingestDatabaseClient = client;
    CoreAuditLogService.ingestDatabase = clickhouse;
    CoreAuditLogService.ingestDatabaseClient = client;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  afterAll(async (): Promise<void> => {
    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  test("an entry with every column set: each column a worker stores holds what the create stored", async () => {
    const created: string = await writeThroughCreate(fullEntry());
    const queued: string = (await writeThroughQueue([fullEntry()]))[0]!;

    const rows: Map<string, JSONObject> = await readWhenStored([
      created,
      queued,
    ]);

    expect(said(rows.get(queued))).toEqual(said(rows.get(created)));

    // Every column the model has, and each with a value.
    const stored: JSONObject = said(rows.get(queued));
    expect(Object.keys(stored).sort()).toEqual(
      new AuditLog()
        .getTableColumns()
        .map((column: { key: string }): string => {
          return column.key;
        })
        .filter((key: string): boolean => {
          return key !== "_id" && key !== "createdAt";
        })
        .sort(),
    );
    expect(
      Object.entries(stored).filter(([, value]: [string, unknown]) => {
        return value === null;
      }),
    ).toEqual([]);
    expect(JSON.parse(String(stored["changes"]))).toEqual(CHANGES);
    expect(stored["resourceName"]).toBe('Website\'s "home" page');
  });

  test("an entry with only what it must have: no value and an empty one are stored as the create stores them, and changes as []", async () => {
    const created: string = await writeThroughCreate(sparseEntry());
    const queued: string = (await writeThroughQueue([sparseEntry()]))[0]!;

    const rows: Map<string, JSONObject> = await readWhenStored([
      created,
      queued,
    ]);

    expect(said(rows.get(queued))).toEqual(said(rows.get(created)));

    const stored: JSONObject = said(rows.get(queued));
    expect(stored["resourceName"]).toBeNull();
    expect(stored["userId"]).toBeNull();
    expect(stored["workflowRunAs"]).toBeNull();
    expect(stored["changes"]).toBe("[]");
  });

  test("a worker times an entry when it stores it, so an export already past the moment it was recorded still reads it", async () => {
    // Recorded two hours ago; stored now, after ClickHouse refused it for a while.
    const storedAtMs: number = Math.floor(Date.now() / SECOND) * SECOND;
    const recordedAtMs: number = storedAtMs - 2 * HOUR;
    const entry: AuditLog = fullEntry();
    const row: JSONObject = AuditLogWriteQueue.toRow(entry);

    jest
      .spyOn(OneUptimeDate, "getCurrentDate")
      .mockReturnValue(new Date(storedAtMs));

    await AuditLogWriteQueue.run(job([row]));

    jest.restoreAllMocks();

    const stored: JSONObject | undefined = (
      await readWhenStored([entry.id!.toString()])
    ).get(entry.id!.toString());

    expect(stored?.["createdAt"]).toBe(
      OneUptimeDate.toClickhouseDateTime(new Date(storedAtMs)),
    );

    // An export whose cursor is an hour past the moment the entry was recorded.
    const read: Array<JSONObject> = await service.findEntriesForExport({
      projectId: PROJECT,
      startsAt: new Date(recordedAtMs - HOUR),
      until: new Date(storedAtMs + SECOND),
      after: {
        createdAt: new Date(recordedAtMs + HOUR),
        id: new ObjectID("00000000-0000-4000-8000-000000000000"),
      },
      limit: 1000,
    });

    expect(
      read.map((exported: JSONObject): string => {
        return String(exported["_id"]);
      }),
    ).toContain(entry.id!.toString());
  });

  test("a job of 100 entries is stored by one insert, every entry as it was recorded", async () => {
    const entries: Array<AuditLog> = Array.from(
      { length: AuditLogWriteQueue.MAX_ENTRIES_PER_JOB },
      (_: unknown, index: number): AuditLog => {
        const entry: AuditLog = fullEntry();
        entry.resourceId = ObjectID.generate();
        entry.resourceName = `Website ${index}`;
        entry.changes = [{ field: "name", newValue: `Website ${index}` }];
        return entry;
      },
    );

    const insert: SpyInstance<typeof CoreAuditLogService.insertJsonRows> =
      jest.spyOn(CoreAuditLogService, "insertJsonRows");

    const ids: Array<string> = await writeThroughQueue(entries);

    expect(insert).toHaveBeenCalledTimes(1);

    const rows: Map<string, JSONObject> = await readWhenStored(ids);

    entries.forEach((entry: AuditLog, index: number): void => {
      const stored: JSONObject | undefined = rows.get(entry.id!.toString());

      expect(stored?.["resourceId"]).toBe(entry.resourceId!.toString());
      expect(stored?.["resourceName"]).toBe(`Website ${index}`);
      expect(JSON.parse(String(stored?.["changes"]))).toEqual([
        { field: "name", newValue: `Website ${index}` },
      ]);
    });
  });
});

describe("AuditLogWriteQueueClickhouse needs its server in CI", () => {
  test("TEST_CLICKHOUSE_URL is set wherever CI runs this suite", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
