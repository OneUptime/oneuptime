import TelemetrySourceMapContentService, {
  SOURCE_MAP_CONTENT_RETENTION_DAYS,
  StoredSourceMapName,
  storedSourceMapKey,
} from "../../../Server/Services/TelemetrySourceMapContentService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import TelemetrySourceMapContent from "../../../Models/DatabaseModels/TelemetrySourceMapContent";
import SourceMapStorage from "../../../Server/Utils/Telemetry/SourceMapStorage";
import { SourceMapRetentionInDays } from "../../../Server/EnvironmentConfig";
import logger from "../../../Server/Utils/Logger";
import ObjectID from "../../../Types/ObjectID";
import { useInMemoryTable } from "../TestingUtils/InMemoryRepository";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * The JSON of a service's source maps, kept once (#12293): written by keep,
 * read by readAll, deleted by forgetUnnamed. The statements are checked
 * here as they are sent; TelemetrySourceMapContentPostgres runs them on
 * Postgres.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12293000-0000-4000-8000-000000000001",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "12293000-0000-4000-8000-000000000002",
);
const OTHER_SERVICE_ID: ObjectID = new ObjectID(
  "12293000-0000-4000-8000-000000000003",
);

const MAP_JSON: string = JSON.stringify({
  version: 3,
  file: "main.abc123.js",
  names: ["greet"],
  sources: ["webpack://my-app/./src/greet.ts"],
  sourcesContent: ["export function greet(user) { return user.name; }"],
  mappings: "AAAgBA",
});

const UUID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

interface SentStatement {
  sql: string;
  parameters: Array<unknown>;
}

/*
 * The repository's manager, answering each statement as `answer` says, and
 * keeping what was sent. A transaction runs its statements on the same
 * manager.
 */
function fakeManager(answer: (statement: SentStatement) => unknown): {
  sent: Array<SentStatement>;
  transactions: () => number;
} {
  const sent: Array<SentStatement> = [];
  let transactions: number = 0;

  const manager: Record<string, unknown> = {
    query: async (
      sql: string,
      parameters: Array<unknown>,
    ): Promise<unknown> => {
      const statement: SentStatement = { sql, parameters };
      sent.push(statement);
      return answer(statement);
    },
  };

  manager["transaction"] = async (
    work: (inside: unknown) => Promise<unknown>,
  ): Promise<unknown> => {
    transactions++;
    return await work(manager);
  };

  jest
    .spyOn(TelemetrySourceMapContentService, "getRepository")
    .mockReturnValue({ manager } as never);

  return {
    sent,
    transactions: (): number => {
      return transactions;
    },
  };
}

const NAME: StoredSourceMapName = {
  projectId: PROJECT_ID,
  serviceId: SERVICE_ID,
  contentHash: SourceMapStorage.hashOf(MAP_JSON),
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("retention", () => {
  test("a stored map no source map has named for a day past their own retention is purged", () => {
    expect(SOURCE_MAP_CONTENT_RETENTION_DAYS).toBe(
      SourceMapRetentionInDays + 1,
    );
    expect(TelemetrySourceMapContentService.hardDeleteItemByColumnName).toBe(
      "updatedAt",
    );
    expect(TelemetrySourceMapContentService.hardDeleteItemsOlderThanDays).toBe(
      SOURCE_MAP_CONTENT_RETENTION_DAYS,
    );
  });
});

describe("keep", () => {
  test("JSON the service keeps already is written again with a new id, and nothing is compressed or inserted", async () => {
    const compress: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SourceMapStorage,
      "compress",
    );
    const database: { sent: Array<SentStatement> } = fakeManager(() => {
      // TypeORM's Postgres driver answers an UPDATE ... RETURNING with [rows, count].
      return [[{ _id: ObjectID.generate().toString() }], 1];
    });

    await TelemetrySourceMapContentService.keep({ ...NAME, content: MAP_JSON });

    expect(database.sent).toHaveLength(1);
    expect(database.sent[0]!.sql).toBe(
      'UPDATE "TelemetrySourceMapContent" SET "_id" = $4, "updatedAt" = now(), "version" = "version" + 1 WHERE "projectId" = $1 AND "serviceId" = $2 AND "contentHash" = $3 RETURNING "_id"',
    );
    expect(database.sent[0]!.parameters.slice(0, 3)).toEqual([
      PROJECT_ID.toString(),
      SERVICE_ID.toString(),
      NAME.contentHash,
    ]);
    expect(String(database.sent[0]!.parameters[3])).toMatch(UUID);
    expect(compress).not.toHaveBeenCalled();
  });

  test("JSON the service does not keep yet is compressed and inserted, with its size", async () => {
    const database: { sent: Array<SentStatement> } = fakeManager(
      (statement: SentStatement) => {
        return statement.sql.startsWith("UPDATE") ? [[], 0] : [];
      },
    );

    await TelemetrySourceMapContentService.keep({ ...NAME, content: MAP_JSON });

    expect(database.sent).toHaveLength(2);

    const insert: SentStatement = database.sent[1]!;

    expect(insert.sql).toBe(
      'INSERT INTO "TelemetrySourceMapContent" ("_id", "projectId", "serviceId", "contentHash", "sizeInBytes", "compressedContent", "version") VALUES ($4, $1, $2, $3, $5, $6, 1) ON CONFLICT ("projectId", "serviceId", "contentHash") DO UPDATE SET "_id" = EXCLUDED."_id", "updatedAt" = now(), "version" = "TelemetrySourceMapContent"."version" + 1',
    );
    expect(insert.parameters.slice(0, 3)).toEqual([
      PROJECT_ID.toString(),
      SERVICE_ID.toString(),
      NAME.contentHash,
    ]);
    expect(String(insert.parameters[3])).toMatch(UUID);
    expect(insert.parameters[4]).toBe(Buffer.byteLength(MAP_JSON, "utf8"));
    await expect(
      SourceMapStorage.inflate(
        insert.parameters[5] as Buffer,
        Buffer.byteLength(MAP_JSON, "utf8"),
      ),
    ).resolves.toBe(MAP_JSON);
  });

  test("every write gives the row an id it never had: a purge that picked it before reads it as gone", async () => {
    const database: { sent: Array<SentStatement> } = fakeManager(() => {
      return [[{ _id: "x" }], 1];
    });

    await TelemetrySourceMapContentService.keep({ ...NAME, content: MAP_JSON });
    await TelemetrySourceMapContentService.keep({ ...NAME, content: MAP_JSON });

    expect(database.sent[0]!.parameters[3]).not.toBe(
      database.sent[1]!.parameters[3],
    );
  });
});

describe("readAll", () => {
  test("reads the JSON named, one read for each service, and leaves out what is not kept", async () => {
    const otherJson: string = MAP_JSON.replace("greet", "farewell");
    const otherName: StoredSourceMapName = {
      projectId: PROJECT_ID,
      serviceId: OTHER_SERVICE_ID,
      contentHash: SourceMapStorage.hashOf(otherJson),
    };
    const missing: StoredSourceMapName = {
      projectId: PROJECT_ID,
      serviceId: SERVICE_ID,
      contentHash: SourceMapStorage.hashOf("never uploaded"),
    };

    const table: ReturnType<typeof useInMemoryTable> = useInMemoryTable(
      TelemetrySourceMapContentService as unknown as DatabaseService<TelemetrySourceMapContent>,
      [
        {
          _id: ObjectID.generate().toString(),
          projectId: PROJECT_ID.toString(),
          serviceId: SERVICE_ID.toString(),
          contentHash: NAME.contentHash,
          sizeInBytes: Buffer.byteLength(MAP_JSON, "utf8"),
          compressedContent: await SourceMapStorage.compress(MAP_JSON),
        },
        {
          _id: ObjectID.generate().toString(),
          projectId: PROJECT_ID.toString(),
          serviceId: OTHER_SERVICE_ID.toString(),
          contentHash: otherName.contentHash,
          sizeInBytes: Buffer.byteLength(otherJson, "utf8"),
          compressedContent: await SourceMapStorage.compress(otherJson),
        },
      ],
      { answersOnlySelectedColumns: true },
    );

    const contents: Map<string, string> =
      await TelemetrySourceMapContentService.readAll([
        NAME,
        otherName,
        missing,
        NAME,
      ]);

    expect(contents.get(storedSourceMapKey(NAME))).toBe(MAP_JSON);
    expect(contents.get(storedSourceMapKey(otherName))).toBe(otherJson);
    expect(contents.has(storedSourceMapKey(missing))).toBe(false);
    expect(table.repository.find).toHaveBeenCalledTimes(2);
  });

  test("JSON another service keeps under the same hash is not read for this one", async () => {
    useInMemoryTable(
      TelemetrySourceMapContentService as unknown as DatabaseService<TelemetrySourceMapContent>,
      [
        {
          _id: ObjectID.generate().toString(),
          projectId: PROJECT_ID.toString(),
          serviceId: OTHER_SERVICE_ID.toString(),
          contentHash: NAME.contentHash,
          sizeInBytes: Buffer.byteLength(MAP_JSON, "utf8"),
          compressedContent: await SourceMapStorage.compress(MAP_JSON),
        },
      ],
      { answersOnlySelectedColumns: true },
    );

    await expect(TelemetrySourceMapContentService.read(NAME)).resolves.toBe(
      null,
    );
  });

  test("a stored map that will not inflate is logged and read as not kept", async () => {
    const logged: ReturnType<typeof jest.spyOn> = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {
        return undefined;
      }) as never);

    useInMemoryTable(
      TelemetrySourceMapContentService as unknown as DatabaseService<TelemetrySourceMapContent>,
      [
        {
          _id: ObjectID.generate().toString(),
          projectId: PROJECT_ID.toString(),
          serviceId: SERVICE_ID.toString(),
          contentHash: NAME.contentHash,
          sizeInBytes: Buffer.byteLength(MAP_JSON, "utf8"),
          compressedContent: Buffer.from("not brotli"),
        },
      ],
      { answersOnlySelectedColumns: true },
    );

    await expect(TelemetrySourceMapContentService.read(NAME)).resolves.toBe(
      null,
    );
    expect(logged).toHaveBeenCalledTimes(1);
  });
});

describe("forgetUnnamed", () => {
  test("locks the JSON named, then deletes in a statement of its own what no source map names", async () => {
    const database: {
      sent: Array<SentStatement>;
      transactions: () => number;
    } = fakeManager((statement: SentStatement) => {
      return statement.sql.startsWith("DELETE")
        ? [[{ _id: ObjectID.generate().toString() }], 1]
        : [];
    });
    const other: StoredSourceMapName = {
      ...NAME,
      serviceId: OTHER_SERVICE_ID,
    };

    await expect(
      TelemetrySourceMapContentService.forgetUnnamed([NAME, other]),
    ).resolves.toBe(1);

    expect(database.transactions()).toBe(1);
    expect(database.sent).toHaveLength(2);

    const [lock, deletion] = database.sent as [SentStatement, SentStatement];
    const named: Array<Array<string>> = [
      [PROJECT_ID.toString(), PROJECT_ID.toString()],
      [SERVICE_ID.toString(), OTHER_SERVICE_ID.toString()],
      [NAME.contentHash, NAME.contentHash],
    ];

    expect(lock.sql).toContain('FOR UPDATE OF "content"');
    expect(lock.sql).toContain('ORDER BY "content"."_id"');
    expect(lock.parameters).toEqual(named);
    expect(deletion.sql).toContain('DELETE FROM "TelemetrySourceMapContent"');
    expect(deletion.sql).toContain(
      'NOT EXISTS (SELECT 1 FROM "TelemetrySourceMap" "map" WHERE "map"."projectId" = "content"."projectId" AND "map"."serviceId" = "content"."serviceId" AND "map"."contentHash" = "content"."contentHash")',
    );
    expect(deletion.parameters).toEqual(named);
  });

  test("names nothing, sends nothing", async () => {
    const database: { sent: Array<SentStatement> } = fakeManager(() => {
      return [];
    });

    await expect(
      TelemetrySourceMapContentService.forgetUnnamed([]),
    ).resolves.toBe(0);
    expect(database.sent).toHaveLength(0);
  });
});
