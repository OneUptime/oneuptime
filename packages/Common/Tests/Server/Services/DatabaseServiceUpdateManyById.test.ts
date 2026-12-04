import DataAssetLineage from "../../../Models/DatabaseModels/DataAssetLineage";
import DataAsset from "../../../Models/DatabaseModels/DataAsset";
import Workflow from "../../../Models/DatabaseModels/Workflow";
import DatabaseService from "../../../Server/Services/DatabaseService";
import Encryption from "../../../Server/Utils/Encryption";
import PresentedKey from "../../../Server/Utils/PresentedKey/PresentedKey";
import PresentedKeysAtRest from "../../../Server/Utils/PresentedKey/PresentedKeysAtRest";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import TelemetryConfigVersions from "../../../Server/Utils/Telemetry/TelemetryConfigVersions";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import TableColumnType from "../../../Types/Database/TableColumnType";
import BadDataException from "../../../Types/Exception/BadDataException";
import HashedString from "../../../Types/HashedString";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import type { SpyInstance } from "jest-mock";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * DatabaseService.updateManyByIdWithoutHooks writes many rows by id in one
 * UPDATE ... FROM (VALUES ...) a chunk, each row with values of its own
 * (#12296). Its statement is pinned here, against a repository that
 * captures what it sends: every value a parameter, cast to its column's
 * type, through the driver's persist path; a column only some rows write
 * set by a flag; the rows in the order of their ids; and each row written
 * as updateColumnsByIdWithoutHooks writes one - its presented keys
 * encrypted with their hashes, its strings clamped - with the caches told
 * once, of every column written. DatabaseServiceUpdateManyByIdPostgres
 * runs it on Postgres.
 */

interface CapturedQuery {
  sql: string;
  params: Array<unknown>;
}

// A column as the fake metadata answers it: what the statement reads of one.
interface FakeColumn {
  databaseName: string;
  propertyName: string;
  type: string;
  isArray: boolean;
}

const ROW_A: ObjectID = new ObjectID("12296000-0000-4000-8000-00000000000a");
const ROW_B: ObjectID = new ObjectID("12296000-0000-4000-8000-00000000000b");
const ROW_C: ObjectID = new ObjectID("12296000-0000-4000-8000-00000000000c");

/*
 * The repository a hook-free write talks to: each column of `types` (by
 * property, its type as TypeORM names it to Postgres), a driver whose
 * persist path marks what it was handed, and a query that captures the
 * statement - and fails the statements `failing` names, by number.
 */
function fakeRepository<T extends BaseModel>(data: {
  service: DatabaseService<T>;
  tableName: string;
  types: Record<string, string>;
  captured: Array<CapturedQuery>;
  failing?: Set<number>;
}): void {
  const columns: Record<string, FakeColumn> = {};

  for (const [propertyName, type] of Object.entries(data.types)) {
    columns[propertyName] = {
      databaseName: propertyName,
      propertyName: propertyName,
      type: type,
      isArray: false,
    };
  }

  getJestSpyOn(data.service, "getRepository").mockReturnValue({
    metadata: {
      tableName: data.tableName,
      findColumnWithPropertyName: (
        propertyName: string,
      ): FakeColumn | undefined => {
        return columns[propertyName];
      },
      updateDateColumn: { databaseName: "updatedAt" },
      primaryColumns: [
        { databaseName: "_id", propertyName: "_id", type: "uuid" },
      ],
    },
    manager: {
      connection: {
        driver: {
          normalizeType: (column: { type: string }): string => {
            return column.type;
          },
          preparePersistentValue: (value: unknown): unknown => {
            if (value instanceof Date || value === null) {
              return value;
            }

            // A hash and an id as their columns' transformers store them.
            if (value instanceof HashedString || value instanceof ObjectID) {
              return `prepared(${value.toString()})`;
            }

            return typeof value === "object"
              ? JSON.stringify(value)
              : `prepared(${String(value)})`;
          },
        },
      },
      query: async (sql: string, params: Array<unknown>): Promise<unknown> => {
        data.captured.push({ sql: sql, params: params });

        if (data.failing?.has(data.captured.length)) {
          throw new Error("canceling statement due to lock timeout");
        }

        return [[], 0];
      },
    },
  } as never);
}

let ruleSetCacheWrites: SpyInstance<typeof RuleSetCache.afterWriteWithoutHooks>;
let configVersionWrites: SpyInstance<
  typeof TelemetryConfigVersions.afterWriteWithoutHooks
>;

beforeEach(() => {
  PresentedKeysAtRest.forget();
  ruleSetCacheWrites = jest
    .spyOn(RuleSetCache, "afterWriteWithoutHooks")
    .mockResolvedValue(undefined);
  configVersionWrites = jest
    .spyOn(TelemetryConfigVersions, "afterWriteWithoutHooks")
    .mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
  PresentedKeysAtRest.forget();
});

const LINEAGE_TYPES: Record<string, string> = {
  lastSeenAt: "timestamp with time zone",
  columnMappings: "jsonb",
  edgeKey: "character varying",
};

describe("DatabaseService.updateManyByIdWithoutHooks", () => {
  test("is one UPDATE ... FROM (VALUES ...): a column every row writes set from the rows, one only some write set where a row's flag says so, each value cast to its column's type", async () => {
    const service: DatabaseService<DataAssetLineage> =
      new DatabaseService<DataAssetLineage>(DataAssetLineage);
    const captured: Array<CapturedQuery> = [];
    const at: Date = new Date("2026-12-04T10:00:00.000Z");

    fakeRepository({
      service,
      tableName: "DataAssetLineage",
      types: LINEAGE_TYPES,
      captured,
    });

    await service.updateManyByIdWithoutHooks({
      rows: [
        // Given out of order: written in the order of their ids.
        {
          id: ROW_B,
          data: { lastSeenAt: at },
        },
        {
          id: ROW_A,
          data: {
            lastSeenAt: at,
            columnMappings: [{ upstreamColumn: "u", downstreamColumn: "d" }],
          } as never,
        },
      ],
    });

    expect(captured).toHaveLength(1);
    expect(captured[0]!.sql).toBe(
      `UPDATE "DataAssetLineage" AS "target" SET "lastSeenAt" = "rows"."value0", ` +
        `"columnMappings" = CASE WHEN "rows"."set1" THEN "rows"."value1" ELSE "target"."columnMappings" END, ` +
        `"updatedAt" = CURRENT_TIMESTAMP ` +
        `FROM (VALUES ($1::uuid, $2::timestamp with time zone, $3::jsonb, $4::boolean), ` +
        `($5::uuid, $6::timestamp with time zone, $7::jsonb, $8::boolean)) ` +
        `AS "rows" ("id", "value0", "value1", "set1") WHERE "target"."_id" = "rows"."id"`,
    );
    expect(captured[0]!.params).toEqual([
      ROW_A.toString(),
      at,
      JSON.stringify([{ upstreamColumn: "u", downstreamColumn: "d" }]),
      true,
      ROW_B.toString(),
      at,
      null,
      false,
    ]);
  });

  test("leaves updatedAt alone when skipUpdateDateColumn says so, and never moves the version", async () => {
    const service: DatabaseService<DataAssetLineage> =
      new DatabaseService<DataAssetLineage>(DataAssetLineage);
    const captured: Array<CapturedQuery> = [];

    fakeRepository({
      service,
      tableName: "DataAssetLineage",
      types: LINEAGE_TYPES,
      captured,
    });

    await service.updateManyByIdWithoutHooks({
      rows: [{ id: ROW_A, data: { edgeKey: "k" } }],
      skipUpdateDateColumn: true,
    });

    expect(captured[0]!.sql).not.toContain("updatedAt");
    expect(captured[0]!.sql).not.toContain("version");
    expect(captured[0]!.sql).toContain(`"edgeKey" = "rows"."value0"`);
    expect(captured[0]!.params).toEqual([ROW_A.toString(), "prepared(k)"]);
  });

  test("a row named twice is one row of the statement: its writes merged in order, the later value of a column kept", async () => {
    const service: DatabaseService<DataAssetLineage> =
      new DatabaseService<DataAssetLineage>(DataAssetLineage);
    const captured: Array<CapturedQuery> = [];
    const first: Date = new Date("2026-12-04T10:00:00.000Z");
    const second: Date = new Date("2026-12-04T11:00:00.000Z");

    fakeRepository({
      service,
      tableName: "DataAssetLineage",
      types: LINEAGE_TYPES,
      captured,
    });

    await service.updateManyByIdWithoutHooks({
      rows: [
        { id: ROW_A, data: { lastSeenAt: first, edgeKey: "first" } },
        { id: ROW_A, data: { lastSeenAt: second } },
      ],
    });

    expect(captured).toHaveLength(1);
    expect(captured[0]!.params).toEqual([
      ROW_A.toString(),
      second,
      "prepared(first)",
    ]);
  });

  test("a chunk a statement, in the order of the rows' ids", async () => {
    const service: DatabaseService<DataAssetLineage> =
      new DatabaseService<DataAssetLineage>(DataAssetLineage);
    const captured: Array<CapturedQuery> = [];

    fakeRepository({
      service,
      tableName: "DataAssetLineage",
      types: LINEAGE_TYPES,
      captured,
    });

    await service.updateManyByIdWithoutHooks({
      rows: [ROW_C, ROW_A, ROW_B].map((id: ObjectID) => {
        return { id: id, data: { edgeKey: id.toString() } };
      }),
      chunkSize: 2,
    });

    expect(captured).toHaveLength(2);
    expect(captured[0]!.params).toEqual([
      ROW_A.toString(),
      `prepared(${ROW_A.toString()})`,
      ROW_B.toString(),
      `prepared(${ROW_B.toString()})`,
    ]);
    expect(captured[1]!.params).toEqual([
      ROW_C.toString(),
      `prepared(${ROW_C.toString()})`,
    ]);
  });

  test("a row given no values is not written, and no rows send nothing and tell nobody", async () => {
    const service: DatabaseService<DataAssetLineage> =
      new DatabaseService<DataAssetLineage>(DataAssetLineage);
    const captured: Array<CapturedQuery> = [];

    fakeRepository({
      service,
      tableName: "DataAssetLineage",
      types: LINEAGE_TYPES,
      captured,
    });

    await service.updateManyByIdWithoutHooks({ rows: [] });
    await service.updateManyByIdWithoutHooks({
      rows: [{ id: ROW_A, data: {} }],
    });

    expect(captured).toEqual([]);
    expect(ruleSetCacheWrites).not.toHaveBeenCalled();
    expect(configVersionWrites).not.toHaveBeenCalled();

    await service.updateManyByIdWithoutHooks({
      rows: [
        { id: ROW_A, data: {} },
        { id: ROW_B, data: { edgeKey: "b" } },
      ],
    });

    expect(captured).toHaveLength(1);
    expect(captured[0]!.params).toEqual([ROW_B.toString(), "prepared(b)"]);
  });

  test("tells the caches once, after its statements, of every column a row wrote", async () => {
    const service: DatabaseService<DataAssetLineage> =
      new DatabaseService<DataAssetLineage>(DataAssetLineage);
    const captured: Array<CapturedQuery> = [];
    const at: Date = new Date("2026-12-04T10:00:00.000Z");

    fakeRepository({
      service,
      tableName: "DataAssetLineage",
      types: LINEAGE_TYPES,
      captured,
    });

    await service.updateManyByIdWithoutHooks({
      rows: [
        { id: ROW_A, data: { lastSeenAt: at } },
        { id: ROW_B, data: { edgeKey: "b" } },
        { id: ROW_C, data: { edgeKey: "c" } },
      ],
      chunkSize: 1,
    });

    expect(captured).toHaveLength(3);
    expect(ruleSetCacheWrites).toHaveBeenCalledTimes(1);
    expect(ruleSetCacheWrites).toHaveBeenCalledWith({
      tableName: "DataAssetLineage",
      written: { lastSeenAt: at, edgeKey: "c" },
    });
    expect(configVersionWrites).toHaveBeenCalledTimes(1);
    expect(configVersionWrites).toHaveBeenCalledWith({
      tableName: "DataAssetLineage",
      written: { lastSeenAt: at, edgeKey: "c" },
    });
  });

  test("a statement that fails is thrown, and the chunks written before it are still told to the caches", async () => {
    const service: DatabaseService<DataAssetLineage> =
      new DatabaseService<DataAssetLineage>(DataAssetLineage);
    const captured: Array<CapturedQuery> = [];

    fakeRepository({
      service,
      tableName: "DataAssetLineage",
      types: LINEAGE_TYPES,
      captured,
      failing: new Set<number>([2]),
    });

    await expect(
      service.updateManyByIdWithoutHooks({
        rows: [ROW_A, ROW_B, ROW_C].map((id: ObjectID) => {
          return { id: id, data: { edgeKey: "k" } };
        }),
        chunkSize: 1,
      }),
    ).rejects.toThrow("lock timeout");

    // The third chunk is never sent.
    expect(captured).toHaveLength(2);
    expect(ruleSetCacheWrites).toHaveBeenCalledTimes(1);

    // A first statement that fails wrote nothing, and tells nobody.
    ruleSetCacheWrites.mockClear();
    captured.length = 0;

    fakeRepository({
      service,
      tableName: "DataAssetLineage",
      types: LINEAGE_TYPES,
      captured,
      failing: new Set<number>([1]),
    });

    await expect(
      service.updateManyByIdWithoutHooks({
        rows: [{ id: ROW_A, data: { edgeKey: "k" } }],
      }),
    ).rejects.toThrow("lock timeout");
    expect(ruleSetCacheWrites).not.toHaveBeenCalled();
  });

  test("refuses a row with no id, an unknown column, a SQL expression and a column it cannot cast, before it sends anything", async () => {
    const service: DatabaseService<DataAssetLineage> =
      new DatabaseService<DataAssetLineage>(DataAssetLineage);
    const captured: Array<CapturedQuery> = [];

    fakeRepository({
      service,
      tableName: "DataAssetLineage",
      types: { ...LINEAGE_TYPES, source: "enum" },
      captured,
    });

    await expect(
      service.updateManyByIdWithoutHooks({
        rows: [
          { id: ROW_A, data: { edgeKey: "a" } },
          { id: undefined as never, data: { edgeKey: "b" } },
        ],
      }),
    ).rejects.toThrow(
      "updateManyByIdWithoutHooks: a row has no id. Give every row the id of the record it writes.",
    );

    await expect(
      service.updateManyByIdWithoutHooks({
        rows: [{ id: ROW_A, data: { notAColumn: "x" } as never }],
      }),
    ).rejects.toThrow(
      'updateManyByIdWithoutHooks: unknown column "notAColumn" on "DataAssetLineage". Write only the columns of its model.',
    );

    await expect(
      service.updateManyByIdWithoutHooks({
        rows: [
          {
            id: ROW_A,
            data: {
              edgeKey: (() => {
                return "NOW()";
              }) as never,
            },
          },
        ],
      }),
    ).rejects.toThrow(/SQL-expression values are not supported/);

    await expect(
      service.updateManyByIdWithoutHooks({
        rows: [{ id: ROW_A, data: { source: "x" } as never }],
      }),
    ).rejects.toThrow(BadDataException);

    expect(captured).toEqual([]);
  });

  test("clamps a string to its column, as the one-row write does", async () => {
    const service: DatabaseService<DataAsset> = new DatabaseService<DataAsset>(
      DataAsset,
    );
    const captured: Array<CapturedQuery> = [];

    fakeRepository({
      service,
      tableName: "DataAsset",
      types: { name: "character varying" },
      captured,
    });

    await service.updateManyByIdWithoutHooks({
      rows: [{ id: ROW_A, data: { name: "n".repeat(700) } }],
    });

    // LongText: 500.
    expect(captured[0]!.params).toEqual([
      ROW_A.toString(),
      `prepared(${"n".repeat(500)})`,
    ]);
  });

  test("stores a presented key encrypted, with its lookup hash, never as written (#9012)", async () => {
    const service: DatabaseService<Workflow> = new DatabaseService<Workflow>(
      Workflow,
    );
    const captured: Array<CapturedQuery> = [];

    fakeRepository({
      service,
      tableName: "Workflow",
      types: {
        name: "character varying",
        webhookSecretKey: "character varying",
        webhookSecretKeyHash: "character varying",
      },
      captured,
    });

    await service.updateManyByIdWithoutHooks({
      rows: [
        { id: ROW_A, data: { webhookSecretKey: "a-webhook-key" } },
        { id: ROW_B, data: { name: "Renamed" } },
      ],
    });

    expect(captured).toHaveLength(1);
    expect(captured[0]!.sql).toContain(`"webhookSecretKey" = CASE WHEN`);
    expect(captured[0]!.sql).toContain(`"webhookSecretKeyHash" = CASE WHEN`);
    expect(JSON.stringify(captured[0]!.params)).not.toContain("a-webhook-key");

    const ciphertext: string = (
      captured[0]!.params.find((param: unknown): boolean => {
        return (
          typeof param === "string" &&
          Encryption.looksEncrypted(param.replace(/^prepared\(|\)$/g, ""))
        );
      }) as string
    ).replace(/^prepared\(|\)$/g, "");

    expect(await Encryption.decrypt(ciphertext)).toBe("a-webhook-key");
    expect(captured[0]!.params).toContain(
      `prepared(${PresentedKey.hash("a-webhook-key", TableColumnType.LongText)})`,
    );
  });
});
