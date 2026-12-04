/** @timezone Asia/Kolkata */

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
import DataAsset from "../../../Models/DatabaseModels/DataAsset";
import DataAssetLineage from "../../../Models/DatabaseModels/DataAssetLineage";
import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../Server/Services/DatabaseService";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import { statementsSentBy } from "../TestingUtils/Postgres/ClaimRowLocks";
import { DataSource, EntityMetadata } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";

/*
 * MANY ROWS BY ID, EACH WITH VALUES OF ITS OWN, IN ONE STATEMENT, ON
 * POSTGRES (#12296).
 *
 * DatabaseService.updateManyByIdWithoutHooks writes many rows by id in one
 * UPDATE ... FROM (VALUES ...) a chunk, each row with values of its own,
 * where updateColumnsByIdWithoutHooks took a statement a row. Run here
 * through the service against real tables, with TypeORM's real metadata,
 * and held to what the one-row write leaves:
 *
 *   - a thousand and a half rows, each written a random set of a data
 *     asset's columns - text past its column's length, JSON, dates, whole
 *     and decimal numbers, a bigint past 2^32, switches, nulls - end
 *     exactly as the same writes one row at a time leave their twins, in
 *     two statements;
 *   - a lineage edge's last sighting, and the columns of the few that
 *     carry new ones, the same;
 *   - a column some rows write is left as it was in the others;
 *   - a row named twice ends as its two writes leave it;
 *   - updatedAt is moved on unless skipUpdateDateColumn says not to, and
 *     the version never is;
 *   - a row that is not there is skipped;
 *   - a chunk is cut short of Postgres' limit of bound parameters;
 *   - a statement that fails writes none of its rows, and the chunks
 *     before it stay written;
 *   - a date is the instant it was, the process in Asia/Kolkata and the
 *     session in America/New_York.
 *
 * The tables are made from the models, in a schema of their own that is
 * dropped afterwards: their columns as TypeORM types them, with their
 * lengths, without the foreign keys. Every row is synthetic.
 *
 * Opt in with RUN_POSTGRES_UPDATE_MANY_BY_ID_TESTS=true against any Postgres,
 * e.g. from packages/Common:
 *
 *   RUN_POSTGRES_UPDATE_MANY_BY_ID_TESTS=true \
 *   UPDATE_MANY_BY_ID_TEST_DATABASE_HOST=127.0.0.1 \
 *   UPDATE_MANY_BY_ID_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=password \
 *   node node_modules/.bin/jest --runInBand \
 *     Tests/Server/Services/DatabaseServiceUpdateManyByIdPostgres.test.ts --forceExit
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_UPDATE_MANY_BY_ID_TESTS"] === "true"
    ? describe
    : describe.skip;

const SESSION_TIME_ZONE: string = "America/New_York";

// An UPDATE, as TypeORM sends it.
const UPDATE_STATEMENT: RegExp = /^\s*UPDATE\b/i;

// A row as Postgres holds it, but for what tells twins apart.
type StoredRow = Record<string, unknown>;

// One row's write: what updateColumnsByIdWithoutHooks and the many-row write are given.
type RowWrite = Record<string, unknown>;

describePostgres(
  "many rows by id, each with values of its own, in one statement (#12296)",
  () => {
    const SCHEMA: string = `update_many_by_id_${ObjectID.generate()
      .toString()
      .split("-")
      .join("")}`;
    const PROJECT_ID: ObjectID = ObjectID.generate();
    const STORE_ID: ObjectID = ObjectID.generate();

    let database: DataSource;
    let assets: DatabaseService<DataAsset>;
    let lineage: DatabaseService<DataAssetLineage>;

    // A model's table, its columns as TypeORM types them, without the foreign keys.
    async function createTable(
      model: typeof DataAsset | typeof DataAssetLineage,
    ): Promise<void> {
      const metadata: EntityMetadata = database.getMetadata(model);
      const columns: Map<string, string> = new Map<string, string>();

      for (const column of metadata.columns as Array<ColumnMetadata>) {
        if (columns.has(column.databaseName)) {
          continue;
        }

        let definition: string = database.driver.normalizeType(column);

        if (column.length) {
          definition += `(${column.length})`;
        }

        if (column.isArray) {
          definition += "[]";
        }

        if (column.isPrimary) {
          definition += " PRIMARY KEY DEFAULT gen_random_uuid()";
        } else if (column.isCreateDate || column.isUpdateDate) {
          definition += " NOT NULL DEFAULT now()";
        } else if (column.isVersion) {
          definition += " NOT NULL DEFAULT 1";
        }

        columns.set(column.databaseName, definition);
      }

      await database.query(
        `CREATE TABLE "${metadata.tableName}" (${Array.from(columns.entries())
          .map(([name, definition]: [string, string]): string => {
            return `"${name}" ${definition}`;
          })
          .join(", ")})`,
      );
    }

    // `count` data assets, as ingest would have made them: their ids, in order.
    async function insertAssets(count: number): Promise<Array<ObjectID>> {
      const ids: Array<ObjectID> = [];

      for (let start: number = 0; start < count; start += 500) {
        const rows: Array<Partial<DataAsset>> = [];

        for (
          let index: number = start;
          index < Math.min(count, start + 500);
          index++
        ) {
          const id: ObjectID = ObjectID.generate();
          ids.push(id);
          rows.push({
            _id: id.toString(),
            projectId: PROJECT_ID,
            dataStoreId: STORE_ID,
            dataStoreName: "warehouse",
            assetKey: `shop.public.t${index}`,
            schemaName: "public",
            name: `t${index}`,
            ...(index % 2 === 0 ? { description: `Table ${index}` } : {}),
            dbtNode: { uniqueId: `model.shop.t${index}` } as never,
            columnCount: index,
            rowCount: index * 1000,
            isDropped: false,
            lastChangedAt: new Date(Date.UTC(2026, 10, 1, 0, 0, index % 60)),
          });
        }

        await database.getRepository(DataAsset).insert(rows as Array<never>);
      }

      return ids;
    }

    async function insertEdges(count: number): Promise<Array<ObjectID>> {
      const ids: Array<ObjectID> = [];
      const rows: Array<Partial<DataAssetLineage>> = [];

      for (let index: number = 0; index < count; index++) {
        const id: ObjectID = ObjectID.generate();
        ids.push(id);
        rows.push({
          _id: id.toString(),
          projectId: PROJECT_ID,
          downstreamDataAssetId: ObjectID.generate(),
          ...(index % 3 === 0
            ? {}
            : { upstreamDataAssetId: ObjectID.generate() }),
          dataPipelineId: ObjectID.generate(),
          edgeKey: `edge-${index}`,
          firstSeenAt: new Date(Date.UTC(2026, 10, 1)),
          lastSeenAt: new Date(Date.UTC(2026, 10, 1)),
          ...(index % 4 === 0
            ? {
                columnMappings: [
                  { upstreamColumn: "a", downstreamColumn: "b" },
                ] as never,
              }
            : {}),
        });
      }

      await database
        .getRepository(DataAssetLineage)
        .insert(rows as Array<never>);

      return ids;
    }

    /*
     * Each row as Postgres holds it (to_jsonb: every column in Postgres'
     * own text), but for its id and its stamps, by id.
     */
    async function storedRows(
      tableName: string,
      ids: Array<ObjectID>,
    ): Promise<Map<string, StoredRow>> {
      const rows: Array<{ id: string; row: StoredRow }> = await database.query(
        `SELECT "_id" AS "id", to_jsonb(t) - '_id' - 'createdAt' - 'updatedAt' AS "row" FROM "${tableName}" t WHERE "_id" = ANY($1::uuid[])`,
        [
          ids.map((id: ObjectID): string => {
            return id.toString();
          }),
        ],
      );
      const byId: Map<string, StoredRow> = new Map<string, StoredRow>();

      for (const row of rows) {
        byId.set(row.id, row.row);
      }

      return byId;
    }

    async function updatedAtOf(
      tableName: string,
      id: ObjectID,
    ): Promise<string> {
      const rows: Array<{ at: string }> = await database.query(
        `SELECT to_char("updatedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US') AS "at" FROM "${tableName}" WHERE "_id" = $1`,
        [id.toString()],
      );

      return rows[0]!.at;
    }

    // The UPDATE statements a write sent.
    function updatesIn(statements: Array<string>): Array<string> {
      return statements.filter((statement: string): boolean => {
        return UPDATE_STATEMENT.test(statement);
      });
    }

    // Text of every kind a column takes, up to `longest` characters.
    function text(random: SeededRandom, longest: number): string {
      const pieces: Array<string> = [
        "plain",
        " spaced ",
        "quote ' and \" and \\ backslash",
        "comma, (paren) and $1 dollar",
        "ünïcödé",
        "日本語のテキスト",
        "emoji 🚀🔥",
        "tab\tand\nnewline",
        "",
      ];
      let value: string = "";
      const length: number = random(longest + 1);

      while (value.length < length) {
        value += pieces[random(pieces.length)]!;
      }

      /*
       * Cut between characters, never inside one: half an emoji is no
       * text a writer sends, and Postgres refuses it in JSON.
       */
      return Array.from(value).slice(0, length).join("");
    }

    function json(random: SeededRandom, depth: number): unknown {
      const kind: number = random(depth > 2 ? 5 : 7);

      switch (kind) {
        case 0:
          return text(random, 40);
        case 1:
          return random(2_000_000) - 1_000_000;
        case 2:
          return random() * 1000;
        case 3:
          return random(2) === 1;
        case 4:
          return null;
        case 5: {
          const items: Array<unknown> = [];

          for (let index: number = random(4); index > 0; index--) {
            items.push(json(random, depth + 1));
          }

          return items;
        }
        default: {
          const object: JSONObject = {};

          for (let index: number = random(5); index > 0; index--) {
            object[`key ${text(random, 8)}`] = json(random, depth + 1) as never;
          }

          return object;
        }
      }
    }

    // A random write of a data asset's columns: what ingest writes, and then some.
    function assetWrite(random: SeededRandom): RowWrite {
      const write: RowWrite = {};
      const maybe: (chance: number) => boolean = (chance: number): boolean => {
        return random() < chance;
      };

      if (maybe(0.5)) {
        // LongText: 500, so a third are clamped.
        write["name"] = text(random, 700);
      }

      if (maybe(0.5)) {
        write["description"] = maybe(0.2) ? null : text(random, 2000);
      }

      if (maybe(0.4)) {
        // ShortText: 100.
        write["dataStoreName"] = text(random, 150);
      }

      if (maybe(0.6)) {
        write["dbtNode"] = {
          uniqueId: `model.shop.${text(random, 20)}`,
          tags: [text(random, 10), text(random, 10)],
          lastRun: maybe(0.5)
            ? null
            : { status: "success", executionTimeInSeconds: random() * 60 },
          extra: json(random, 0),
        };
      }

      if (maybe(0.3)) {
        write["columns"] = [
          { name: text(random, 20), type: "text", ordinal: random(50) },
          { name: text(random, 20), type: "bigint", isNullable: false },
        ];
      }

      if (maybe(0.4)) {
        write["columnCount"] = maybe(0.2) ? null : random(4000) - 2000;
      }

      if (maybe(0.4)) {
        // Past 2^32, as a large table's row count is.
        write["rowCount"] = maybe(0.2)
          ? null
          : random(1_000_000) * 4_294_967_296 + random(4_294_967_296);
      }

      if (maybe(0.3)) {
        write["writeCredits"] = maybe(0.2)
          ? null
          : Math.round(random() * 1_000_000) / 10_000;
      }

      if (maybe(0.5)) {
        write["lastChangedAt"] = maybe(0.2)
          ? null
          : new Date(
              Date.UTC(2026, random(12), 1 + random(28)) + random(86_400_000),
            );
      }

      if (maybe(0.3)) {
        write["isDropped"] = maybe(0.5);
      }

      if (maybe(0.2)) {
        write["freshnessColumn"] = maybe(0.5) ? null : text(random, 120);
      }

      if (maybe(0.05)) {
        // A value left undefined: the one-row write sets it to null.
        write["schemaName"] = undefined;
      }

      // Every write writes something.
      if (Object.keys(write).length === 0) {
        write["isDropped"] = true;
      }

      return write;
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["UPDATE_MANY_BY_ID_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["UPDATE_MANY_BY_ID_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["UPDATE_MANY_BY_ID_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema: SCHEMA,
        synchronize: false,
        extra: {
          options: `-c search_path=${SCHEMA} -c TimeZone=${SESSION_TIME_ZONE}`,
          max: 4,
        },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${SCHEMA}"`);
      await createTable(DataAsset);
      await createTable(DataAssetLineage);
    }, 120_000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${SCHEMA}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      await database.query(`TRUNCATE "DataAsset", "DataAssetLineage"`);

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);

      assets = new DatabaseService<DataAsset>(DataAsset);
      lineage = new DatabaseService<DataAssetLineage>(DataAssetLineage);
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("the premise: a session in New York, a process in Kolkata, and the tables as the models type them", async () => {
      const rows: Array<{ zone: string }> = await database.query(
        "SELECT current_setting('TimeZone') AS zone",
      );

      expect(rows[0]!.zone).toBe(SESSION_TIME_ZONE);
      expect(new Date().getTimezoneOffset()).toBe(-330);

      const types: Array<{ column: string; type: string }> =
        await database.query(
          `SELECT column_name AS "column", data_type AS "type" FROM information_schema.columns WHERE table_schema = $1 AND table_name = 'DataAsset' AND column_name IN ('dbtNode', 'rowCount', 'writeCredits', 'lastChangedAt', 'name', 'description', 'isDropped') ORDER BY column_name`,
          [SCHEMA],
        );

      expect(types).toEqual([
        { column: "dbtNode", type: "jsonb" },
        { column: "description", type: "text" },
        { column: "isDropped", type: "boolean" },
        { column: "lastChangedAt", type: "timestamp with time zone" },
        { column: "name", type: "character varying" },
        { column: "rowCount", type: "bigint" },
        { column: "writeCredits", type: "numeric" },
      ]);
    });

    test("1,500 rows, each written a random set of columns, end as the same writes one row at a time leave their twins - in two statements", async () => {
      const random: SeededRandom = seededRandom(12296);
      const count: number = 1500;
      const twins: Array<ObjectID> = await insertAssets(count);
      const rows: Array<ObjectID> = await insertAssets(count);
      const writes: Array<RowWrite> = [];

      for (let index: number = 0; index < count; index++) {
        writes.push(assetWrite(random));
      }

      // A clamped name, a null, a bigint past 2^32 and a date, at least once.
      expect(
        writes.some((write: RowWrite): boolean => {
          return (
            typeof write["name"] === "string" && write["name"].length > 500
          );
        }),
      ).toBe(true);
      expect(
        writes.some((write: RowWrite): boolean => {
          return write["description"] === null;
        }),
      ).toBe(true);
      expect(
        writes.some((write: RowWrite): boolean => {
          return (
            typeof write["rowCount"] === "number" &&
            write["rowCount"] > 4_294_967_296
          );
        }),
      ).toBe(true);

      // The twins, a statement a row.
      for (let index: number = 0; index < count; index++) {
        await assets.updateColumnsByIdWithoutHooks({
          id: twins[index]!,
          data: { ...writes[index] } as never,
        });
      }

      const sent: { statements: Array<string> } = await statementsSentBy(
        async (): Promise<void> => {
          await assets.updateManyByIdWithoutHooks({
            rows: rows.map((id: ObjectID, index: number) => {
              return { id: id, data: { ...writes[index] } as never };
            }),
          });
        },
      );

      // A thousand rows a statement, and nothing else sent.
      expect(updatesIn(sent.statements)).toHaveLength(2);
      expect(sent.statements).toHaveLength(2);

      const twinRows: Map<string, StoredRow> = await storedRows(
        "DataAsset",
        twins,
      );
      const writtenRows: Map<string, StoredRow> = await storedRows(
        "DataAsset",
        rows,
      );

      for (let index: number = 0; index < count; index++) {
        expect({
          index: index,
          row: writtenRows.get(rows[index]!.toString()),
        }).toEqual({
          index: index,
          row: twinRows.get(twins[index]!.toString()),
        });
      }

      // And it moved on each row's updatedAt, as the one-row write does.
      expect(await updatedAtOf("DataAsset", rows[0]!)).not.toBe(
        "2026-11-01T00:00:00.000000",
      );
    }, 120_000);

    test("a lineage edge's last sighting, and the columns of the few with new ones, end as one row at a time leaves them, in one statement", async () => {
      const count: number = 300;
      const twins: Array<ObjectID> = await insertEdges(count);
      const rows: Array<ObjectID> = await insertEdges(count);
      const at: Date = new Date("2026-12-04T09:30:15.123Z");
      const writes: Array<RowWrite> = [];

      for (let index: number = 0; index < count; index++) {
        writes.push({
          lastSeenAt: at,
          ...(index % 3 === 0
            ? {
                columnMappings: [
                  { upstreamColumn: `u${index}`, downstreamColumn: "d" },
                ],
              }
            : {}),
        });
      }

      for (let index: number = 0; index < count; index++) {
        await lineage.updateColumnsByIdWithoutHooks({
          id: twins[index]!,
          data: { ...writes[index] } as never,
        });
      }

      const sent: { statements: Array<string> } = await statementsSentBy(
        async (): Promise<void> => {
          await lineage.updateManyByIdWithoutHooks({
            rows: rows.map((id: ObjectID, index: number) => {
              return { id: id, data: { ...writes[index] } as never };
            }),
          });
        },
      );

      expect(updatesIn(sent.statements)).toHaveLength(1);
      // The columns only some rows write are kept where a row does not.
      expect(updatesIn(sent.statements)[0]).toContain(
        `"columnMappings" = CASE WHEN`,
      );

      const twinRows: Map<string, StoredRow> = await storedRows(
        "DataAssetLineage",
        twins,
      );
      const writtenRows: Map<string, StoredRow> = await storedRows(
        "DataAssetLineage",
        rows,
      );

      for (let index: number = 0; index < count; index++) {
        const written: StoredRow = writtenRows.get(rows[index]!.toString())!;
        const twin: StoredRow = twinRows.get(twins[index]!.toString())!;

        // The edges themselves differ (ids of their own); what was written is the same.
        expect({
          index: index,
          lastSeenAt: written["lastSeenAt"],
          columnMappings: written["columnMappings"],
          version: written["version"],
        }).toEqual({
          index: index,
          lastSeenAt: twin["lastSeenAt"],
          columnMappings: twin["columnMappings"],
          version: twin["version"],
        });
      }

      // An edge that wrote no columns of its own keeps the ones it had.
      expect(writtenRows.get(rows[4]!.toString())!["columnMappings"]).toEqual([
        { upstreamColumn: "a", downstreamColumn: "b" },
      ]);
      expect(writtenRows.get(rows[1]!.toString())!["columnMappings"]).toBe(
        null,
      );
    });

    test("a column some rows write is left as it was in the others, and a row given nothing is not written", async () => {
      const [first, second, third] = await insertAssets(3);
      const before: Map<string, StoredRow> = await storedRows("DataAsset", [
        first!,
        second!,
        third!,
      ]);
      const thirdUpdatedAt: string = await updatedAtOf("DataAsset", third!);

      await assets.updateManyByIdWithoutHooks({
        rows: [
          { id: first!, data: { description: "first's own" } as never },
          { id: second!, data: { columnCount: 99 } as never },
          { id: third!, data: {} as never },
        ],
      });

      const after: Map<string, StoredRow> = await storedRows("DataAsset", [
        first!,
        second!,
        third!,
      ]);

      expect(after.get(first!.toString())).toEqual({
        ...before.get(first!.toString()),
        description: "first's own",
      });
      expect(after.get(second!.toString())).toEqual({
        ...before.get(second!.toString()),
        columnCount: 99,
      });
      expect(after.get(third!.toString())).toEqual(
        before.get(third!.toString()),
      );
      expect(await updatedAtOf("DataAsset", third!)).toBe(thirdUpdatedAt);
    });

    test("a row named twice ends as its two writes, one after the other, leave it", async () => {
      // Twins: each the first of its insert, so alike but for their ids.
      const [row, other] = await insertAssets(2);
      const [twin] = await insertAssets(1);
      const writes: Array<RowWrite> = [
        { name: "first", description: "kept from the first" },
        { name: "second", columnCount: 3 },
      ];

      for (const write of writes) {
        await assets.updateColumnsByIdWithoutHooks({
          id: twin!,
          data: write as never,
        });
      }

      await assets.updateManyByIdWithoutHooks({
        rows: [
          { id: row!, data: writes[0] as never },
          { id: other!, data: { name: "other" } as never },
          { id: row!, data: writes[1] as never },
        ],
      });

      const stored: Map<string, StoredRow> = await storedRows("DataAsset", [
        row!,
        twin!,
        other!,
      ]);

      expect(stored.get(row!.toString())!["name"]).toBe("second");
      expect(stored.get(row!.toString())!["description"]).toBe(
        "kept from the first",
      );
      expect(stored.get(row!.toString())!["columnCount"]).toBe(3);
      expect(stored.get(row!.toString())).toEqual(stored.get(twin!.toString()));
      expect(stored.get(other!.toString())!["name"]).toBe("other");
    });

    test("updatedAt moves on unless skipUpdateDateColumn says not to; the version never does", async () => {
      const [moved, kept] = await insertAssets(2);

      await database.query(
        `UPDATE "DataAsset" SET "updatedAt" = '2026-11-01T00:00:00Z', "version" = 7`,
      );

      await assets.updateManyByIdWithoutHooks({
        rows: [{ id: moved!, data: { columnCount: 1 } as never }],
      });
      await assets.updateManyByIdWithoutHooks({
        rows: [{ id: kept!, data: { columnCount: 1 } as never }],
        skipUpdateDateColumn: true,
      });

      expect(await updatedAtOf("DataAsset", moved!)).not.toBe(
        "2026-11-01T00:00:00.000000",
      );
      expect(await updatedAtOf("DataAsset", kept!)).toBe(
        "2026-11-01T00:00:00.000000",
      );

      const stored: Map<string, StoredRow> = await storedRows("DataAsset", [
        moved!,
        kept!,
      ]);

      expect(stored.get(moved!.toString())!["version"]).toBe(7);
      expect(stored.get(kept!.toString())!["version"]).toBe(7);
    });

    test("a row that is not there is skipped, and the others are written", async () => {
      const [row] = await insertAssets(1);
      const gone: ObjectID = ObjectID.generate();

      await assets.updateManyByIdWithoutHooks({
        rows: [
          { id: gone, data: { name: "nobody" } as never },
          { id: row!, data: { name: "somebody" } as never },
        ],
      });

      const counted: Array<{ count: string }> = await database.query(
        `SELECT count(*) AS "count" FROM "DataAsset"`,
      );

      expect(counted[0]!.count).toBe("1");
      expect(
        (await storedRows("DataAsset", [row!])).get(row!.toString())!["name"],
      ).toBe("somebody");
    });

    test("a chunk is cut short of Postgres' limit of bound parameters", async () => {
      const count: number = 6000;
      const rows: Array<ObjectID> = await insertAssets(count);
      const at: Date = new Date("2026-12-04T10:00:00.000Z");

      const sent: { statements: Array<string> } = await statementsSentBy(
        async (): Promise<void> => {
          await assets.updateManyByIdWithoutHooks({
            rows: rows.map((id: ObjectID, index: number) => {
              return {
                id: id,
                data: {
                  name: `n${index}`,
                  description: `d${index}`,
                  dataStoreName: `s${index}`,
                  schemaName: "public",
                  freshnessColumn: "at",
                  columnCount: index,
                  rowCount: index,
                  writeCredits: index / 4,
                  lastChangedAt: at,
                  lastReadAt: at,
                  isDropped: false,
                  dbtNode: { index: index },
                } as never,
              };
            }),
            chunkSize: 100_000,
          });
        },
      );

      /*
       * Twelve columns: at most 25 parameters a row (its id, a value and a
       * flag each), so 2,621 rows a statement under 65,535.
       */
      expect(
        Math.floor(DatabaseService.POSTGRES_MAX_BIND_PARAMETERS / 25),
      ).toBe(2621);
      expect(updatesIn(sent.statements)).toHaveLength(Math.ceil(count / 2621));

      const written: Array<{ count: string }> = await database.query(
        `SELECT count(*) AS "count" FROM "DataAsset" WHERE "name" = 'n' || "columnCount"::text AND "dbtNode" = jsonb_build_object('index', "columnCount")`,
      );

      expect(written[0]!.count).toBe(String(count));
    }, 120_000);

    test("a statement that fails writes none of its rows, and the chunks before it stay written", async () => {
      const ids: Array<ObjectID> = await insertAssets(25);
      // The statements take the rows in the order of their ids.
      const ordered: Array<ObjectID> = [...ids].sort(
        (left: ObjectID, right: ObjectID): number => {
          return left.toString() < right.toString() ? -1 : 1;
        },
      );
      // Postgres refuses a NUL in JSON text.
      const failing: ObjectID = ordered[14]!;

      await expect(
        assets.updateManyByIdWithoutHooks({
          rows: ids.map((id: ObjectID) => {
            return {
              id: id,
              data: {
                name: "written",
                dbtNode:
                  id.toString() === failing.toString()
                    ? { message: "a NUL \u0000 in it" }
                    : { message: "fine" },
              } as never,
            };
          }),
          chunkSize: 10,
        }),
      ).rejects.toThrow(/unsupported Unicode escape sequence|\\u0000/);

      const stored: Map<string, StoredRow> = await storedRows("DataAsset", ids);

      expect(
        ordered.map((id: ObjectID): boolean => {
          return stored.get(id.toString())!["name"] === "written";
        }),
      ).toEqual([
        ...Array.from({ length: 10 }, (): boolean => {
          return true;
        }),
        ...Array.from({ length: 15 }, (): boolean => {
          return false;
        }),
      ]);
    });

    test("a date is the instant it was, whatever the process's and the session's time zones", async () => {
      const [row] = await insertAssets(1);
      const at: Date = new Date("2026-03-08T07:30:00.123Z");

      await assets.updateManyByIdWithoutHooks({
        rows: [{ id: row!, data: { lastChangedAt: at } as never }],
      });

      const rows: Array<{ at: string }> = await database.query(
        `SELECT to_char("lastChangedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "at" FROM "DataAsset" WHERE "_id" = $1`,
        [row!.toString()],
      );

      expect(rows[0]!.at).toBe(at.toISOString());

      const read: DataAsset | null = await assets.findOneById({
        id: row!,
        select: { lastChangedAt: true },
        props: { isRoot: true },
      });

      expect(read?.lastChangedAt?.toISOString()).toBe(at.toISOString());
    });
  },
);
