import { DataSource, QueryRunner } from "typeorm";
import Entities from "../../../Models/DatabaseModels/Index";
import TelemetrySourceMap from "../../../Models/DatabaseModels/TelemetrySourceMap";
import TelemetrySourceMapService from "../../../Server/Services/TelemetrySourceMapService";
import TelemetrySourceMapContentService, {
  SOURCE_MAP_CONTENT_RETENTION_DAYS,
  StoredSourceMapName,
} from "../../../Server/Services/TelemetrySourceMapContentService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import SourceMapCache from "../../../Server/Utils/Telemetry/SourceMapCache";
import SourceMapStorage from "../../../Server/Utils/Telemetry/SourceMapStorage";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import {
  MinifiedStackFrame,
  ResolveStackTraceResult,
} from "../../../Types/Telemetry/SourceMap";
import { bundleSourceMap } from "../Utils/Telemetry/Fixtures/BundleSourceMap";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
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

/*
 * A SOURCE MAP'S JSON, KEPT ONCE FOR ITS SERVICE, ON POSTGRES (#12293).
 *
 * On real TelemetrySourceMap and TelemetrySourceMapContent tables: what an
 * upload stores, measured with pg_column_size - what is on disk and in the
 * WAL - against the text column it used to be; what a second release's
 * upload of the same JSON adds; frames resolved through it; and the two
 * deletes of the JSON - once no map names it, and the daily purge - racing
 * a map that names it again.
 *
 * Opt in with RUN_POSTGRES_SOURCE_MAP_TESTS=true against a migrated
 * database (SOURCE_MAP_TEST_DATABASE_HOST, _PORT, _NAME). The suite writes
 * to a schema of its own, both tables cloned from public's structure, and
 * drops it afterwards.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SOURCE_MAP_TESTS"] === "true"
    ? describe
    : describe.skip;

const PROJECT_ID: ObjectID = ObjectID.generate();
const SERVICE_ID: ObjectID = ObjectID.generate();

// A real map: column 46 of line 1 is `functionName` in src/greet.ts (see SourceMapResolver.test.ts).
function mapNaming(functionName: string): string {
  return JSON.stringify({
    version: 3,
    file: "main.abc123.js",
    names: ["greet", "name", functionName],
    sources: ["webpack://my-app/./src/greet.ts"],
    sourcesContent: [
      "export function greet(user) {\n  const name = user.name;\n  return `Hello, ${name}!`;\n}\n\nexport function onSelect(item) {\n  return greet(item.owner);\n}",
    ],
    mappings: "AAAgBA,oBACRC,yBAIQC,eACPF",
  });
}

const FRAMES: Array<MinifiedStackFrame> = [
  {
    functionName: "e.onSelect",
    fileName: "https://shop.example.com/assets/main.abc123.js",
    lineNumber: 1,
    columnNumber: 46,
    inApp: true,
  },
];

describePostgres("a source map's JSON, kept once, on Postgres", () => {
  const schema: string = `source_map_content_test_${ObjectID.generate().toString().replace(/-/g, "")}`;
  let database: DataSource;

  async function upload(data: {
    release: string;
    content: string;
    bundlePath?: string;
  }): Promise<TelemetrySourceMap> {
    return await TelemetrySourceMapService.replaceSourceMap({
      projectId: PROJECT_ID,
      serviceId: SERVICE_ID,
      serviceVersion: data.release,
      bundlePath: data.bundlePath || "assets/main.abc123.js",
      content: data.content,
    });
  }

  /*
   * A map's row written straight to the table: holding its JSON, as maps
   * were kept before #12293, or naming it by hash, as one saved now.
   */
  async function insertMap(data: {
    release: string;
    content?: string | undefined;
    contentHash?: string | undefined;
  }): Promise<ObjectID> {
    const id: ObjectID = ObjectID.generate();

    await database.query(
      `INSERT INTO "${schema}"."TelemetrySourceMap"
        ("_id", "version", "projectId", "serviceId", "serviceVersion", "bundlePath", "content", "contentHash", "sizeInBytes")
       VALUES ($1, 1, $2, $3, $4, 'assets/main.abc123.js', $5, $6, $7)`,
      [
        id.toString(),
        PROJECT_ID.toString(),
        SERVICE_ID.toString(),
        data.release,
        data.content ?? null,
        data.contentHash ?? null,
        data.content ? Buffer.byteLength(data.content, "utf8") : null,
      ],
    );

    return id;
  }

  async function count(table: string): Promise<number> {
    const rows: Array<{ count: string }> = await database.query(
      `SELECT count(*) AS "count" FROM "${schema}"."${table}"`,
    );

    return Number(rows[0]!.count);
  }

  async function keptRows(): Promise<
    Array<{ _id: string; contentHash: string; stored: number; updatedAt: Date }>
  > {
    return await database.query(
      `SELECT "_id", "contentHash", pg_column_size("compressedContent") AS "stored", "updatedAt"
         FROM "${schema}"."TelemetrySourceMapContent" ORDER BY "contentHash"`,
    );
  }

  // The bytes the JSON's table keeps out of line (TOAST), where a map's JSON goes.
  async function toastBytes(): Promise<number> {
    const rows: Array<{ bytes: string }> = await database.query(
      `SELECT pg_relation_size("reltoastrelid") AS "bytes" FROM pg_class
        WHERE "oid" = '"${schema}"."TelemetrySourceMapContent"'::regclass`,
    );

    return Number(rows[0]!.bytes);
  }

  function nameOf(content: string): StoredSourceMapName {
    return {
      projectId: PROJECT_ID,
      serviceId: SERVICE_ID,
      contentHash: SourceMapStorage.hashOf(content),
    };
  }

  /*
   * Waits until a statement like `pattern` (LIKE's) waits for a row lock.
   * A statement TypeORM builds names the table with its schema.
   */
  async function untilWaitingOnALock(pattern: string): Promise<void> {
    for (let attempt: number = 0; attempt < 200; attempt++) {
      const rows: Array<{ waiting: string }> = await database.query(
        `SELECT count(*) AS "waiting" FROM pg_stat_activity
          WHERE "datname" = current_database() AND "wait_event_type" = 'Lock' AND "query" LIKE $1`,
        [pattern],
      );

      if (Number(rows[0]!.waiting) > 0) {
        return;
      }

      await new Promise((resolve: (value: unknown) => void) => {
        setTimeout(resolve, 25);
      });
    }

    throw new Error(`Nothing waited on a lock: ${pattern}`);
  }

  /*
   * keep, as an upload runs it - its own statements - inside a transaction
   * of `runner`'s left open, so the JSON's row stays locked until the test
   * commits it.
   */
  async function keepInOpenTransaction(
    runner: QueryRunner,
    content: string,
  ): Promise<void> {
    await runner.startTransaction();

    const repository: ReturnType<
      typeof TelemetrySourceMapContentService.getRepository
    > = TelemetrySourceMapContentService.getRepository();
    const spy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(TelemetrySourceMapContentService, "getRepository")
      .mockReturnValue({ ...repository, manager: runner.manager } as never);

    try {
      await TelemetrySourceMapContentService.keep({
        ...nameOf(content),
        content: content,
      });
    } finally {
      spy.mockRestore();
    }
  }

  // Makes the JSON's row as old as one the daily purge deletes.
  async function ageKeptRows(): Promise<void> {
    await database.query(
      `UPDATE "${schema}"."TelemetrySourceMapContent"
          SET "updatedAt" = now() - interval '${SOURCE_MAP_CONTENT_RETENTION_DAYS + 5} days'`,
    );
  }

  // The daily purge's batch of the JSON's table (OlderRowsPurge.purgeBatch).
  async function purgeOldJson(): Promise<number> {
    return await TelemetrySourceMapContentService.hardDeleteBy({
      query: {
        updatedAt: QueryHelper.lessThan(
          OneUptimeDate.getSomeDaysAgo(SOURCE_MAP_CONTENT_RETENTION_DAYS),
        ),
      },
      limit: 1000,
      skip: 0,
      unordered: true,
      props: {
        isRoot: true,
      },
    });
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["SOURCE_MAP_TEST_DATABASE_HOST"] || "localhost",
      port: Number(process.env["SOURCE_MAP_TEST_DATABASE_PORT"] || "5400"),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["SOURCE_MAP_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      /*
       * No schema of TypeORM's own: every statement names its tables
       * unqualified, as the service's own statements do, and search_path
       * finds the two tables here and every other table in public - the
       * projects, services and users a delete's audit snapshot reads.
       */
      synchronize: false,
      extra: { options: `-c search_path=${schema},public`, max: 6 },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    // LIKE copies no foreign key: a map needs no project or service row here.
    await database.query(
      `CREATE TABLE "${schema}"."TelemetrySourceMap" (LIKE public."TelemetrySourceMap" INCLUDING ALL)`,
    );
    await database.query(
      `CREATE TABLE "${schema}"."TelemetrySourceMapContent" (LIKE public."TelemetrySourceMapContent" INCLUDING ALL)`,
    );
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
  });

  beforeEach(async () => {
    stubProjectDirectory({});
    SourceMapCache.clear();
    await database.query(
      `TRUNCATE "${schema}"."TelemetrySourceMap", "${schema}"."TelemetrySourceMapContent"`,
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
  });

  afterAll(async () => {
    jest.restoreAllMocks();
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  test("a bundle's map is stored in at most a quarter of its bytes, well under what the text column kept", async () => {
    const json: string = bundleSourceMap();
    const sizeInBytes: number = Buffer.byteLength(json, "utf8");

    const before: ObjectID = await insertMap({
      release: "4.1.0",
      content: json,
    });
    await upload({ release: "4.2.0", content: json });

    const asText: Array<{ stored: number }> = await database.query(
      `SELECT pg_column_size("content") AS "stored" FROM "${schema}"."TelemetrySourceMap" WHERE "_id" = $1`,
      [before.toString()],
    );
    const kept: Array<{ stored: number }> = await keptRows();

    expect(kept).toHaveLength(1);
    // The map's row holds no JSON now.
    await expect(
      database.query(
        `SELECT "content", "contentHash" FROM "${schema}"."TelemetrySourceMap" WHERE "serviceVersion" = '4.2.0'`,
      ),
    ).resolves.toEqual([
      { content: null, contentHash: SourceMapStorage.hashOf(json) },
    ]);
    /*
     * Measured: 113,749 bytes for 493,829 of JSON (23%), where Postgres's
     * own compression of the same text kept 167,090 (34%).
     */
    expect(kept[0]!.stored).toBeLessThanOrEqual(sizeInBytes * 0.25);
    expect(kept[0]!.stored).toBeLessThan(asText[0]!.stored * 0.8);
  });

  test("re-uploading an unchanged bundle for a new release adds a map row and no JSON", async () => {
    const json: string = bundleSourceMap();

    await upload({ release: "4.2.0", content: json });

    const keptBefore: Array<{ _id: string; stored: number }> = await keptRows();
    const toastBefore: number = await toastBytes();

    await upload({ release: "4.3.0", content: json });
    await upload({ release: "4.4.0", content: json });

    const keptAfter: Array<{ _id: string; stored: number }> = await keptRows();

    expect(await count("TelemetrySourceMap")).toBe(3);
    expect(keptAfter).toHaveLength(1);
    expect(keptAfter[0]!.stored).toBe(keptBefore[0]!.stored);
    // Not a byte of JSON written again: the row is written with a new id, its JSON where it was.
    expect(await toastBytes()).toBe(toastBefore);
    expect(keptAfter[0]!._id).not.toBe(keptBefore[0]!._id);
  });

  test("frames resolve through it as they did through the JSON on the row", async () => {
    await insertMap({ release: "4.1.0", content: mapNaming("onSelect") });
    await upload({ release: "4.2.0", content: mapNaming("onSelect") });

    const before: ResolveStackTraceResult =
      await TelemetrySourceMapService.resolveFramesForService({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        serviceVersion: "4.1.0",
        frames: FRAMES,
      });
    const now: ResolveStackTraceResult =
      await TelemetrySourceMapService.resolveFramesForService({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        serviceVersion: "4.2.0",
        frames: FRAMES,
      });

    expect(before.resolvedCount).toBe(1);
    expect(before.frames[0]!.originalFunctionName).toBe("onSelect");
    expect(now).toEqual(before);
  });

  test("a read that selects a map's JSON gets it, as it did when the row held it", async () => {
    await insertMap({ release: "4.1.0", content: mapNaming("before") });
    await upload({ release: "4.2.0", content: mapNaming("now") });

    const read: Array<TelemetrySourceMap> =
      await TelemetrySourceMapService.findBy({
        query: { projectId: PROJECT_ID },
        select: { serviceVersion: true, content: true },
        sort: { serviceVersion: SortOrder.Ascending },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

    expect(
      read.map((map: TelemetrySourceMap): [string, string] => {
        return [map.serviceVersion!, map.content!];
      }),
    ).toEqual([
      ["4.1.0", mapNaming("before")],
      ["4.2.0", mapNaming("now")],
    ]);
  });

  test("deleting maps deletes the JSON no map names any more, and keeps what another still names", async () => {
    const shared: string = mapNaming("onSelect");
    const own: string = mapNaming("vendorSelect");

    await upload({ release: "4.2.0", content: shared });
    await upload({ release: "4.3.0", content: shared });
    await upload({
      release: "4.3.0",
      content: own,
      bundlePath: "assets/vendor.def456.js",
    });

    await TelemetrySourceMapService.deleteBy({
      query: { projectId: PROJECT_ID, serviceVersion: "4.3.0" },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });

    expect(
      (await keptRows()).map((row: { contentHash: string }): string => {
        return row.contentHash;
      }),
    ).toEqual([SourceMapStorage.hashOf(shared)]);

    // The retention purge of the maps takes the last one, and its JSON with it.
    await database.query(
      `UPDATE "${schema}"."TelemetrySourceMap" SET "createdAt" = now() - interval '400 days'`,
    );
    await TelemetrySourceMapService.hardDeleteBy({
      query: {
        createdAt: QueryHelper.lessThan(OneUptimeDate.getSomeDaysAgo(300)),
      },
      limit: 1000,
      skip: 0,
      unordered: true,
      props: { isRoot: true },
    });

    expect(await count("TelemetrySourceMap")).toBe(0);
    expect(await count("TelemetrySourceMapContent")).toBe(0);
  });

  test("JSON a map names while its delete waits is kept: the delete sees the map", async () => {
    const json: string = mapNaming("onSelect");

    await upload({ release: "4.2.0", content: json });
    // Its map deleted without the hooks: the JSON is named by none.
    await database.query(`DELETE FROM "${schema}"."TelemetrySourceMap"`);

    const upload43: QueryRunner = database.createQueryRunner();

    try {
      // A new release's upload keeps the JSON: its row locked, not committed yet.
      await keepInOpenTransaction(upload43, json);

      const forgotten: Promise<number> =
        TelemetrySourceMapContentService.forgetUnnamed([nameOf(json)]);

      await untilWaitingOnALock('SELECT "content"."_id" FROM %');
      // Meanwhile another release's map naming it is saved.
      await insertMap({
        release: "4.3.0",
        contentHash: SourceMapStorage.hashOf(json),
      });
      await upload43.commitTransaction();

      await expect(forgotten).resolves.toBe(0);
    } finally {
      await upload43.release();
    }

    expect(await count("TelemetrySourceMapContent")).toBe(1);

    // And once no map names it, it goes.
    await database.query(`DELETE FROM "${schema}"."TelemetrySourceMap"`);
    await expect(
      TelemetrySourceMapContentService.forgetUnnamed([nameOf(json)]),
    ).resolves.toBe(1);
  });

  test("the daily purge leaves JSON a map named while the purge waited", async () => {
    const json: string = mapNaming("onSelect");

    await upload({ release: "4.2.0", content: json });
    await ageKeptRows();

    const upload43: QueryRunner = database.createQueryRunner();
    const fastPath: ReturnType<typeof jest.spyOn> = jest.spyOn(
      DatabaseService.prototype as unknown as {
        tryDirectHardDeleteFastPath: () => Promise<number | null>;
      },
      "tryDirectHardDeleteFastPath",
    );

    try {
      // A new release's upload names it again: its row locked, written with a new id and the time now.
      await keepInOpenTransaction(upload43, json);

      const purged: Promise<number> = purgeOldJson();

      await untilWaitingOnALock('DELETE FROM %"TelemetrySourceMapContent"%');
      await upload43.commitTransaction();

      await expect(purged).resolves.toBe(0);
    } finally {
      await upload43.release();
    }

    // The purge took its one-statement way, which picks rows by id.
    await expect(fastPath.mock.results[0]!.value).resolves.toBe(0);
    expect(await count("TelemetrySourceMapContent")).toBe(1);
  });

  test("where a write that keeps the row's id would have lost it: the purge's pick is by id", async () => {
    const json: string = mapNaming("onSelect");

    await upload({ release: "4.2.0", content: json });
    await ageKeptRows();

    const writer: QueryRunner = database.createQueryRunner();

    try {
      await writer.startTransaction();
      // The time now, the id kept: what keep would do without a new id.
      await writer.query(
        `UPDATE "TelemetrySourceMapContent" SET "updatedAt" = now() WHERE "contentHash" = $1`,
        [SourceMapStorage.hashOf(json)],
      );

      const purged: Promise<number> = purgeOldJson();

      await untilWaitingOnALock('DELETE FROM %"TelemetrySourceMapContent"%');
      await writer.commitTransaction();

      await expect(purged).resolves.toBe(1);
    } finally {
      await writer.release();
    }

    expect(await count("TelemetrySourceMapContent")).toBe(0);
  });

  test("JSON no map has named for the purge's days goes with the daily purge", async () => {
    await upload({ release: "4.2.0", content: mapNaming("onSelect") });
    await database.query(`DELETE FROM "${schema}"."TelemetrySourceMap"`);

    await expect(purgeOldJson()).resolves.toBe(0);

    await ageKeptRows();

    await expect(purgeOldJson()).resolves.toBe(1);
    expect(await count("TelemetrySourceMapContent")).toBe(0);
  });
});
