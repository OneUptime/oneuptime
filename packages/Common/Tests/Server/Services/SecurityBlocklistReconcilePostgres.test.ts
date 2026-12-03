import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../Server/Services/DatabaseService";
import SecurityBlockEnforcementService from "../../../Server/Services/SecurityBlockEnforcementService";
import SecurityBlockService from "../../../Server/Services/SecurityBlockService";
import logger from "../../../Server/Utils/Logger";
import {
  SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS,
  SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS,
  SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
  SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS,
  SECURITY_BLOCKLIST_SWEEP_MINUTES,
  SecurityBlocklistSweepRange,
  getSecurityBlocklistSweepRange,
} from "../../../Server/Utils/SecurityBlocklist/SecurityBlocklistReconciler";
import CloudflareBlockDestinations, {
  CLOUDFLARE_BLOCKING_CHECK_INTERVAL_IN_MS,
} from "../../../Server/Utils/SecurityEvent/Connectors/Cloudflare/CloudflareBlockDestination";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { SecurityBlockState } from "../../../Types/SecurityBlocklist/SecurityBlock";
import {
  SecurityBlockDestinationProvider,
  SecurityBlockEnforcementState,
} from "../../../Types/SecurityBlocklist/SecurityBlockEnforcement";
import SecurityEventConnectorProvider from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource } from "typeorm";

/*
 * The blocklist's every-minute reads against a real Postgres (#12162,
 * #12366, #12379): the hand-written statements the reconciler's unit suite
 * can only stand in for.
 *
 *   - The projects with a row due (findProjectIdsDue): each kind of row due
 *     - a retry, a confirmation five minutes old, a row waiting on its
 *     provider, a feed fetched since - and none that is not, read a page at
 *     a time to the end, however many projects there are.
 *   - The sweep's ranges (findProjectIdsWithWork): Postgres keeps uuids in
 *     the order of their text, so the ten ranges the reconciler works out
 *     find every project once.
 *   - A pass's confirmations (confirmByIds): one statement for many rows,
 *     only a row still Applied, never back in time, its updatedAt left
 *     alone.
 *   - The Cloudflare connections with work of their own: a check due, a
 *     setup or a removal to do - not one checked a minute ago.
 *
 * Opt in with RUN_POSTGRES_SECURITY_BLOCKLIST_RECONCILE_TESTS=true against a
 * Postgres migrated to the current head - the Postgres Schema Drift
 * workflow's database right after its drift check (CI runs it in
 * .github/workflows/postgres-schema-drift.yaml). The tables these reads
 * touch are cloned (their STRUCTURE) into a unique schema, which is the
 * only one on the search_path, and dropped afterwards. Credentials from
 * DATABASE_USERNAME / DATABASE_PASSWORD, database from
 * SECURITY_BLOCKLIST_RECONCILE_TEST_DATABASE_NAME or DATABASE_NAME, endpoint
 * from SECURITY_BLOCKLIST_RECONCILE_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400, Scripts/Dev/docker-compose.dev.yml).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SECURITY_BLOCKLIST_RECONCILE_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = [
  "SecurityBlock",
  "SecurityBlockEnforcement",
  "SecurityBlocklistFeed",
  "SecurityEventConnection",
];

const DASHES: RegExp = /-/g;

const NOW: Date = new Date("2026-11-20T10:42:00.000Z");
const MINUTE: number = 60 * 1000;

function minutesAgo(minutes: number): Date {
  return new Date(NOW.getTime() - minutes * MINUTE);
}

function textsOf(ids: Array<ObjectID>): Array<string> {
  return ids.map((id: ObjectID): string => {
    return id.toString();
  });
}

describePostgres("the blocklist's every-minute reads against Postgres", () => {
  const schema: string = `security_blocklist_${ObjectID.generate()
    .toString()
    .replace(DASHES, "")}`;
  let database: DataSource;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["SECURITY_BLOCKLIST_RECONCILE_TEST_DATABASE_HOST"] ||
        "localhost",
      port: Number(
        process.env["SECURITY_BLOCKLIST_RECONCILE_TEST_DATABASE_PORT"] ||
          "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["SECURITY_BLOCKLIST_RECONCILE_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      logging: false,
      extra: { options: `-c search_path=${schema}` },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);

    for (const table of TABLES) {
      await database.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );
    }

    // A fixture names only what a read looks at; ids stay NOT NULL.
    const columns: Array<{ table_name: string; column_name: string }> =
      await database.query(
        `SELECT table_name, column_name FROM information_schema.columns
         WHERE table_schema = $1 AND is_nullable = 'NO' AND column_name <> '_id'`,
        [schema],
      );

    for (const column of columns) {
      await database.query(
        `ALTER TABLE "${schema}"."${column.table_name}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
      );
    }

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(schema);
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    for (const table of TABLES) {
      await database.query(`DELETE FROM "${schema}"."${table}"`);
    }
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  interface RowData {
    projectId: string;
    state: SecurityBlockEnforcementState;
    provider?: SecurityBlockDestinationProvider | undefined;
    connectionId?: string | null | undefined;
    lastConfirmedAt?: Date | null | undefined;
    retryAt?: Date | null | undefined;
    updatedAt?: Date | undefined;
    deletedAt?: Date | null | undefined;
  }

  async function insertRow(data: RowData): Promise<string> {
    const id: string = ObjectID.generate().toString();

    await database.query(
      `INSERT INTO "${schema}"."SecurityBlockEnforcement"
         ("_id", "projectId", "securityBlockId", "destinationKey", "provider", "connectionId",
          "state", "lastConfirmedAt", "retryAt", "createdAt", "updatedAt", "deletedAt")
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10, $11)`,
      [
        id,
        data.projectId,
        ObjectID.generate().toString(),
        "destination",
        data.provider || SecurityBlockDestinationProvider.AwsWaf,
        data.connectionId || null,
        data.state,
        data.lastConfirmedAt || null,
        data.retryAt || null,
        data.updatedAt || minutesAgo(60),
        data.deletedAt || null,
      ],
    );

    return id;
  }

  async function insertFeed(data: {
    servedConfirmedAt: Date | null;
    deletedAt?: Date | null | undefined;
  }): Promise<string> {
    const id: string = ObjectID.generate().toString();

    await database.query(
      `INSERT INTO "${schema}"."SecurityBlocklistFeed" ("_id", "projectId", "servedConfirmedAt", "deletedAt")
       VALUES ($1, $2, $3, $4)`,
      [
        id,
        ObjectID.generate().toString(),
        data.servedConfirmedAt,
        data.deletedAt || null,
      ],
    );

    return id;
  }

  async function insertBlock(data: {
    projectId: string;
    state: SecurityBlockState;
    deletedAt?: Date | null | undefined;
  }): Promise<string> {
    const id: string = ObjectID.generate().toString();

    await database.query(
      `INSERT INTO "${schema}"."SecurityBlock" ("_id", "projectId", "value", "state", "deletedAt")
       VALUES ($1, $2, $3, $4, $5)`,
      [
        id,
        data.projectId,
        `35.205.11.${Math.floor(Math.random() * 250)}`,
        data.state,
        data.deletedAt || null,
      ],
    );

    return id;
  }

  // The projects with a row due now, a page of them.
  async function projectsDue(data?: {
    after?: ObjectID | null | undefined;
    limit?: number | undefined;
  }): Promise<Array<ObjectID>> {
    return await SecurityBlockEnforcementService.findProjectIdsDue({
      now: NOW,
      readBackBefore: new Date(
        NOW.getTime() - SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS,
      ),
      pendingSince: new Date(
        NOW.getTime() - SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS,
      ),
      feedConfirmationLagInMs: SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS,
      after: data?.after || null,
      limit: data?.limit || SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
    });
  }

  // Every page of a read, each after the last project of the one before.
  async function everyPage(
    readPage: (after: ObjectID | null) => Promise<Array<ObjectID>>,
    pageSize: number,
  ): Promise<{ ids: Array<string>; pages: number }> {
    const ids: Array<string> = [];
    let after: ObjectID | null = null;
    let pages: number = 0;

    for (;;) {
      const page: Array<ObjectID> = await readPage(after);
      pages++;
      ids.push(...textsOf(page));

      if (page.length < pageSize) {
        return { ids, pages };
      }

      after = page[page.length - 1]!;
    }
  }

  interface DueCase {
    name: string;
    isDue: boolean;
    row: Omit<RowData, "projectId">;
    feed?: { servedConfirmedAt: Date | null; deletedAt?: Date | null };
  }

  const DUE_CASES: Array<DueCase> = [
    {
      name: "Applied, confirmed five minutes ago",
      isDue: true,
      row: {
        state: SecurityBlockEnforcementState.Applied,
        lastConfirmedAt: minutesAgo(5),
      },
    },
    {
      name: "Applied, confirmed four minutes ago",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Applied,
        lastConfirmedAt: minutesAgo(4),
      },
    },
    {
      name: "Applied, never confirmed",
      isDue: true,
      row: { state: SecurityBlockEnforcementState.Applied },
    },
    {
      name: "a retry due now",
      isDue: true,
      row: { state: SecurityBlockEnforcementState.Failed, retryAt: NOW },
    },
    {
      name: "a retry waiting, its confirmation however old",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Applied,
        lastConfirmedAt: minutesAgo(30),
        retryAt: minutesAgo(-1),
      },
    },
    {
      name: "failed for good",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Failed,
        updatedAt: minutesAgo(1),
      },
    },
    {
      name: "Pending, changed two minutes ago",
      isDue: true,
      row: {
        state: SecurityBlockEnforcementState.Pending,
        updatedAt: minutesAgo(2),
      },
    },
    {
      name: "Removing, changed fourteen minutes ago",
      isDue: true,
      row: {
        state: SecurityBlockEnforcementState.Removing,
        updatedAt: minutesAgo(14),
      },
    },
    {
      name: "Pending, changed sixteen minutes ago: the sweep's",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Pending,
        updatedAt: minutesAgo(16),
      },
    },
    {
      name: "Removed, whatever it says",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Removed,
        lastConfirmedAt: minutesAgo(60),
        retryAt: minutesAgo(5),
      },
    },
    {
      name: "deleted",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Applied,
        lastConfirmedAt: minutesAgo(60),
        deletedAt: minutesAgo(1),
      },
    },
    {
      name: "at a feed fetched four minutes after the row's confirmation",
      isDue: true,
      row: {
        state: SecurityBlockEnforcementState.Applied,
        provider: SecurityBlockDestinationProvider.Feed,
        lastConfirmedAt: minutesAgo(5),
      },
      feed: { servedConfirmedAt: minutesAgo(1) },
    },
    {
      name: "at a feed fetched two minutes after the row's confirmation",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Applied,
        provider: SecurityBlockDestinationProvider.Feed,
        lastConfirmedAt: minutesAgo(3),
      },
      feed: { servedConfirmedAt: minutesAgo(1) },
    },
    {
      name: "at a feed not fetched since the row's confirmation, however long ago",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Applied,
        provider: SecurityBlockDestinationProvider.Feed,
        lastConfirmedAt: minutesAgo(20),
      },
      feed: { servedConfirmedAt: minutesAgo(20) },
    },
    {
      name: "Pending at a feed fetched since the row changed",
      isDue: true,
      row: {
        state: SecurityBlockEnforcementState.Pending,
        provider: SecurityBlockDestinationProvider.Feed,
        updatedAt: minutesAgo(5),
      },
      feed: { servedConfirmedAt: minutesAgo(1) },
    },
    {
      name: "Pending at a feed fetched before the row changed",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Pending,
        provider: SecurityBlockDestinationProvider.Feed,
        updatedAt: minutesAgo(1),
      },
      feed: { servedConfirmedAt: minutesAgo(2) },
    },
    {
      name: "Pending at a feed never fetched",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Pending,
        provider: SecurityBlockDestinationProvider.Feed,
        updatedAt: minutesAgo(2),
      },
      feed: { servedConfirmedAt: null },
    },
    {
      name: "at a feed deleted",
      isDue: false,
      row: {
        state: SecurityBlockEnforcementState.Applied,
        provider: SecurityBlockDestinationProvider.Feed,
        lastConfirmedAt: minutesAgo(30),
      },
      feed: { servedConfirmedAt: minutesAgo(1), deletedAt: minutesAgo(1) },
    },
    {
      name: "a retry due at a feed",
      isDue: true,
      row: {
        state: SecurityBlockEnforcementState.Failed,
        provider: SecurityBlockDestinationProvider.Feed,
        retryAt: minutesAgo(1),
      },
      feed: { servedConfirmedAt: null },
    },
  ];

  test("finds the projects with a row due - a retry, a confirmation five minutes old, a row waiting on its provider, a feed fetched since - and no other", async () => {
    const projectOf: Map<string, string> = new Map();

    for (const dueCase of DUE_CASES) {
      const projectId: string = ObjectID.generate().toString();
      projectOf.set(dueCase.name, projectId);

      await insertRow({
        ...dueCase.row,
        projectId,
        connectionId: dueCase.feed ? await insertFeed(dueCase.feed) : null,
      });
    }

    const found: Array<string> = textsOf(await projectsDue());

    expect(
      DUE_CASES.filter((dueCase: DueCase): boolean => {
        return found.includes(projectOf.get(dueCase.name)!) !== dueCase.isDue;
      }).map((dueCase: DueCase): string => {
        return `${dueCase.name}: ${dueCase.isDue ? "not found" : "found"}`;
      }),
    ).toEqual([]);

    // Each once, however many of its rows are due, in the order of their ids.
    expect(found).toEqual([...new Set(found)].sort());
  });

  /*
   * #12379: the every-minute pass read the first thousand projects and
   * stopped. Read a page at a time, each after the last id of the one
   * before, every project with a row due is found once.
   */
  test("reads every project with a row due, a page at a time: 2,500 in pages of 1,000 (#12379)", async () => {
    await database.query(
      `INSERT INTO "${schema}"."SecurityBlockEnforcement"
         ("_id", "projectId", "securityBlockId", "destinationKey", "provider", "state", "updatedAt")
       SELECT gen_random_uuid(), gen_random_uuid(), gen_random_uuid(), 'destination', $1, $2, $3
       FROM generate_series(1, 2500)`,
      [
        SecurityBlockDestinationProvider.AwsWaf,
        SecurityBlockEnforcementState.Applied,
        minutesAgo(60),
      ],
    );

    const read: { ids: Array<string>; pages: number } = await everyPage(
      (after: ObjectID | null): Promise<Array<ObjectID>> => {
        return projectsDue({ after });
      },
      SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
    );

    expect(read.pages).toBe(3);
    expect(read.ids).toHaveLength(2500);
    expect(new Set(read.ids).size).toBe(2500);

    const stored: Array<{ projectId: string }> = await database.query(
      `SELECT "projectId"::text AS "projectId" FROM "${schema}"."SecurityBlockEnforcement" ORDER BY "projectId"`,
    );

    // Postgres's order of uuids is the order of their text, which the pages and the sweep's ranges count on.
    expect(read.ids).toEqual(
      stored.map((row: { projectId: string }): string => {
        return row.projectId;
      }),
    );
    expect(read.ids).toEqual([...read.ids].sort());
  });

  test("the sweep's ten ranges find every project with something to keep once, at a range's edges too (#12379)", async () => {
    const projects: Array<string> = [
      "00000000-0000-4000-8000-000000000001",
      // On a boundary: the range it starts.
      "19999999-0000-0000-0000-000000000000",
      "19999998-ffff-4fff-bfff-ffffffffffff",
      "ffffffff-ffff-4fff-bfff-ffffffffffff",
    ];

    for (let index: number = 0; index < 600; index++) {
      projects.push(ObjectID.generate().toString());
    }

    for (const projectId of projects) {
      await insertBlock({ projectId, state: SecurityBlockState.Active });
    }

    const found: Map<string, number> = new Map();

    for (
      let minute: number = 0;
      minute < SECURITY_BLOCKLIST_SWEEP_MINUTES;
      minute++
    ) {
      const range: SecurityBlocklistSweepRange = getSecurityBlocklistSweepRange(
        new Date(NOW.getTime() + minute * MINUTE),
      );

      const read: { ids: Array<string>; pages: number } = await everyPage(
        (after: ObjectID | null): Promise<Array<ObjectID>> => {
          return SecurityBlockService.findProjectIdsWithWork({
            from: range.from,
            to: range.to,
            after,
            limit: 25,
          });
        },
        25,
      );

      for (const projectId of read.ids) {
        found.set(projectId, (found.get(projectId) || 0) + 1);
      }
    }

    expect(found.size).toBe(projects.length);
    expect(
      Array.from(found.entries()).filter(
        ([, times]: [string, number]): boolean => {
          return times !== 1;
        },
      ),
    ).toEqual([]);
  });

  test("a project has something to keep while it has an active block, or a row of an ended one to settle", async () => {
    const active: string = ObjectID.generate().toString();
    const settling: string = ObjectID.generate().toString();
    const settled: string = ObjectID.generate().toString();
    const deleted: string = ObjectID.generate().toString();

    await insertBlock({ projectId: active, state: SecurityBlockState.Active });
    await insertBlock({
      projectId: settling,
      state: SecurityBlockState.Lifted,
    });
    await insertRow({
      projectId: settling,
      state: SecurityBlockEnforcementState.Removing,
    });
    await insertBlock({
      projectId: settled,
      state: SecurityBlockState.Expired,
    });
    await insertRow({
      projectId: settled,
      state: SecurityBlockEnforcementState.Removed,
    });
    await insertBlock({
      projectId: deleted,
      state: SecurityBlockState.Active,
      deletedAt: minutesAgo(1),
    });

    expect(
      textsOf(
        await SecurityBlockService.findProjectIdsWithWork({ limit: 100 }),
      ),
    ).toEqual([active, settling].sort());
  });

  /*
   * #12366: a pass confirmed each row it did not change with a statement
   * of its own. One statement now confirms them all - only those still
   * Applied, never back in time, and without making them look changed.
   */
  test("confirms many rows in one statement: only those still Applied, never back in time, their updatedAt left as it was (#12366)", async () => {
    const projectId: string = ObjectID.generate().toString();
    const stale: string = await insertRow({
      projectId,
      state: SecurityBlockEnforcementState.Applied,
      lastConfirmedAt: minutesAgo(5),
      updatedAt: minutesAgo(60),
    });
    const never: string = await insertRow({
      projectId,
      state: SecurityBlockEnforcementState.Applied,
      updatedAt: minutesAgo(60),
    });
    const ahead: string = await insertRow({
      projectId,
      state: SecurityBlockEnforcementState.Applied,
      lastConfirmedAt: minutesAgo(-1),
    });
    const pending: string = await insertRow({
      projectId,
      state: SecurityBlockEnforcementState.Pending,
    });
    const deleted: string = await insertRow({
      projectId,
      state: SecurityBlockEnforcementState.Applied,
      lastConfirmedAt: minutesAgo(5),
      deletedAt: minutesAgo(1),
    });

    await SecurityBlockEnforcementService.confirmByIds({
      ids: [stale, never, ahead, pending, deleted, stale].map(
        (id: string): ObjectID => {
          return new ObjectID(id);
        },
      ),
      confirmedAt: NOW,
    });

    const rows: Array<JSONObject> = await database.query(
      `SELECT "_id"::text AS "id", "lastConfirmedAt", "updatedAt" FROM "${schema}"."SecurityBlockEnforcement"`,
    );
    const confirmedAt: (id: string) => number | null = (
      id: string,
    ): number | null => {
      const row: JSONObject | undefined = rows.find((candidate: JSONObject) => {
        return candidate["id"] === id;
      });

      return row && row["lastConfirmedAt"]
        ? new Date(row["lastConfirmedAt"] as string).getTime()
        : null;
    };

    expect(confirmedAt(stale)).toBe(NOW.getTime());
    expect(confirmedAt(never)).toBe(NOW.getTime());
    expect(confirmedAt(ahead)).toBe(minutesAgo(-1).getTime());
    expect(confirmedAt(pending)).toBeNull();
    expect(confirmedAt(deleted)).toBe(minutesAgo(5).getTime());

    const staleRow: JSONObject = rows.find((row: JSONObject) => {
      return row["id"] === stale;
    })!;
    expect(new Date(staleRow["updatedAt"] as string).getTime()).toBe(
      minutesAgo(60).getTime(),
    );
  });

  test("confirms more rows than one statement takes, a chunk at a time", async () => {
    await database.query(
      `INSERT INTO "${schema}"."SecurityBlockEnforcement"
         ("_id", "projectId", "securityBlockId", "destinationKey", "provider", "state", "lastConfirmedAt", "updatedAt")
       SELECT gen_random_uuid(), $1, gen_random_uuid(), 'destination', $2, $3, $4, $4
       FROM generate_series(1, $5::int)`,
      [
        ObjectID.generate().toString(),
        SecurityBlockDestinationProvider.AwsWaf,
        SecurityBlockEnforcementState.Applied,
        minutesAgo(10),
        DatabaseService.SET_UPDATE_CHUNK_SIZE * 2 + 1,
      ],
    );

    const ids: Array<{ id: string }> = await database.query(
      `SELECT "_id"::text AS "id" FROM "${schema}"."SecurityBlockEnforcement"`,
    );
    const statements: ReturnType<typeof jest.spyOn> = jest.spyOn(
      database.manager,
      "query",
    );

    await SecurityBlockEnforcementService.confirmByIds({
      ids: ids.map((row: { id: string }): ObjectID => {
        return new ObjectID(row.id);
      }),
      confirmedAt: NOW,
    });

    expect(statements).toHaveBeenCalledTimes(3);
    statements.mockRestore();

    const confirmed: Array<{ count: string }> = await database.query(
      `SELECT count(*)::text AS "count" FROM "${schema}"."SecurityBlockEnforcement" WHERE "lastConfirmedAt" = $1`,
      [NOW],
    );
    expect(Number(confirmed[0]!.count)).toBe(
      DatabaseService.SET_UPDATE_CHUNK_SIZE * 2 + 1,
    );
  });

  test("the Cloudflare connections with work of their own: a check due, a setup or a removal to do - not one checked a minute ago", async () => {
    const checked: (minutes: number) => string = (minutes: number): string => {
      return minutesAgo(minutes).toISOString();
    };

    interface ConnectionCase {
      name: string;
      hasWork: boolean;
      provider?: SecurityEventConnectorProvider;
      settings: JSONObject;
      status: JSONObject | null;
      deletedAt?: Date;
    }

    const cases: Array<ConnectionCase> = [
      {
        name: "blocking on, never checked",
        hasWork: true,
        settings: { isEnabled: true },
        status: null,
      },
      {
        name: "blocking on, checked as long ago as its check interval",
        hasWork: true,
        settings: { isEnabled: true },
        status: {
          checkedAt: checked(CLOUDFLARE_BLOCKING_CHECK_INTERVAL_IN_MS / MINUTE),
        },
      },
      {
        name: "blocking on, checked a minute ago",
        hasWork: false,
        settings: { isEnabled: true, setupRequestedAt: checked(10) },
        status: { checkedAt: checked(1), setupDoneFor: checked(10) },
      },
      {
        name: "blocking on, a setup asked for since the last one",
        hasWork: true,
        settings: { isEnabled: true, setupRequestedAt: checked(0.5) },
        status: { checkedAt: checked(1), setupDoneFor: checked(10) },
      },
      {
        name: "blocking off, its removal not done",
        hasWork: true,
        settings: { isEnabled: false, removalRequestedAt: checked(2) },
        status: { checkedAt: checked(1) },
      },
      {
        name: "blocking off, its removal done",
        hasWork: false,
        settings: { isEnabled: false, removalRequestedAt: checked(20) },
        status: { checkedAt: checked(19), removalDoneFor: checked(20) },
      },
      {
        name: "deleted",
        hasWork: false,
        settings: { isEnabled: true },
        status: null,
        deletedAt: minutesAgo(1),
      },
      {
        name: "another provider",
        hasWork: false,
        provider: SecurityEventConnectorProvider.CrowdSec,
        settings: { isEnabled: true },
        status: null,
      },
    ];

    const projectOf: Map<string, string> = new Map();

    for (const connectionCase of cases) {
      const projectId: string = ObjectID.generate().toString();
      projectOf.set(connectionCase.name, projectId);

      await database.query(
        `INSERT INTO "${schema}"."SecurityEventConnection" ("_id", "projectId", "provider", "blockingSettings", "blockingStatus", "deletedAt")
         VALUES ($1, $2, $3, $4::jsonb, $5::jsonb, $6)`,
        [
          ObjectID.generate().toString(),
          projectId,
          connectionCase.provider || SecurityEventConnectorProvider.Cloudflare,
          JSON.stringify(connectionCase.settings),
          connectionCase.status ? JSON.stringify(connectionCase.status) : null,
          connectionCase.deletedAt || null,
        ],
      );
    }

    const found: Array<string> = textsOf(
      await CloudflareBlockDestinations.findProjectIdsWithWork({
        after: null,
        limit: 100,
        now: NOW,
      }),
    );

    expect(
      cases
        .filter((connectionCase: ConnectionCase): boolean => {
          return (
            found.includes(projectOf.get(connectionCase.name)!) !==
            connectionCase.hasWork
          );
        })
        .map((connectionCase: ConnectionCase): string => {
          return `${connectionCase.name}: ${connectionCase.hasWork ? "not found" : "found"}`;
        }),
    ).toEqual([]);

    // A page after a project starts after it.
    const sorted: Array<string> = [...found].sort();
    expect(
      textsOf(
        await CloudflareBlockDestinations.findProjectIdsWithWork({
          after: new ObjectID(sorted[0]!),
          limit: 100,
          now: NOW,
        }),
      ),
    ).toEqual(sorted.slice(1));
  });
});
