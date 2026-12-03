import TelemetrySourceMap from "../../../../Models/DatabaseModels/TelemetrySourceMap";
import TelemetrySourceMapContent from "../../../../Models/DatabaseModels/TelemetrySourceMapContent";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddTelemetrySourceMapContent1809188900000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188900000-AddTelemetrySourceMapContent";
import { AddTelemetrySourceMapContentHashIndex1809188910000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188910000-AddTelemetrySourceMapContentHashIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import ServerOwned from "../../../../Types/Database/ServerOwned";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * A SOURCE MAP'S JSON, KEPT ONCE FOR ITS SERVICE (#12293).
 *
 * The JSON of a map now lives once for its service in
 * TelemetrySourceMapContent, compressed, under the SHA-256 the map's row
 * names it by (TelemetrySourceMap.contentHash); the map's row keeps none,
 * so "content" loses its NOT NULL. The new table is empty, so its indexes
 * and keys are built in the migration's transaction. The index on the
 * maps' hash is on a table every upload writes, so it is built online, in
 * a migration of its own. Pure SQL-contract assertions against a fake
 * QueryRunner; OnlineDdl's own steps are recorded as "online: <statement>".
 * TelemetrySourceMapContentPostgres runs both on Postgres.
 */

const CONTENT_INDEX_NAME: string = "IDX_ddfc31c2f73743ccf5940f69d4";
const CREATE_CONTENT_INDEX: string = `CREATE INDEX "${CONTENT_INDEX_NAME}" ON "TelemetrySourceMap" ("contentHash") `;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const step of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, step).mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ) => {
      statements.push(`online: ${statement}`);
    }) as never);
  }

  await run({
    isTransactionActive: false,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

function storedColumn(
  model: typeof TelemetrySourceMap | typeof TelemetrySourceMapContent,
  propertyName: string,
): ColumnMetadataArgs {
  const declared: Array<ColumnMetadataArgs> =
    getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
      return column.target === model && column.propertyName === propertyName;
    });

  expect(declared).toHaveLength(1);

  return declared[0]!;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("AddTelemetrySourceMapContent1809188900000", () => {
  test("creates the JSON's table with its keys, names the JSON on the maps' rows, and lets their content be empty", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddTelemetrySourceMapContent1809188900000().up(runner);
      },
    );

    expect(statements).toHaveLength(7);
    expect(statements[0]).toMatch(
      /^CREATE TABLE "TelemetrySourceMapContent" \(.*"projectId" uuid NOT NULL, "serviceId" uuid NOT NULL, "contentHash" character varying\(100\) NOT NULL, "sizeInBytes" integer NOT NULL, "compressedContent" bytea NOT NULL, CONSTRAINT "PK_1f1a75371f17ddd1ec9e4d852c5" PRIMARY KEY \("_id"\)\)$/,
    );
    expect(statements.slice(1)).toEqual([
      `CREATE INDEX "IDX_977dd7c6c0a770a464c40fcc44" ON "TelemetrySourceMapContent" ("serviceId") `,
      `CREATE UNIQUE INDEX "IDX_7da4a60c1e8cdb28d576d5a6bc" ON "TelemetrySourceMapContent" ("projectId", "serviceId", "contentHash") `,
      `ALTER TABLE "TelemetrySourceMap" ADD "contentHash" character varying(100)`,
      `ALTER TABLE "TelemetrySourceMap" ALTER COLUMN "content" DROP NOT NULL`,
      `ALTER TABLE "TelemetrySourceMapContent" ADD CONSTRAINT "FK_a6c6ea24d6645ffa22d2991932a" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
      `ALTER TABLE "TelemetrySourceMapContent" ADD CONSTRAINT "FK_977dd7c6c0a770a464c40fcc443" FOREIGN KEY ("serviceId") REFERENCES "Service"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    ]);
  });

  test("reads and rewrites no map: on their table, a column with no default and a dropped NOT NULL, and no index", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddTelemetrySourceMapContent1809188900000().up(runner);
      },
    );

    for (const statement of statements.filter((sql: string) => {
      return sql.includes(`"TelemetrySourceMap" `);
    })) {
      expect(statement).not.toMatch(
        /UPDATE |DELETE |DEFAULT|INDEX|SET NOT NULL/,
      );
    }
  });

  test("down() takes it all away, with the maps that hold no JSON to go back to", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddTelemetrySourceMapContent1809188900000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "TelemetrySourceMapContent" DROP CONSTRAINT "FK_977dd7c6c0a770a464c40fcc443"`,
      `ALTER TABLE "TelemetrySourceMapContent" DROP CONSTRAINT "FK_a6c6ea24d6645ffa22d2991932a"`,
      `DELETE FROM "TelemetrySourceMap" WHERE "content" IS NULL`,
      `ALTER TABLE "TelemetrySourceMap" ALTER COLUMN "content" SET NOT NULL`,
      `ALTER TABLE "TelemetrySourceMap" DROP COLUMN "contentHash"`,
      `DROP INDEX "public"."IDX_7da4a60c1e8cdb28d576d5a6bc"`,
      `DROP INDEX "public"."IDX_977dd7c6c0a770a464c40fcc44"`,
      `DROP TABLE "TelemetrySourceMapContent"`,
    ]);
  });
});

describe("AddTelemetrySourceMapContentHashIndex1809188910000", () => {
  test("the index is named as TypeORM names it: the drift check finds nothing", () => {
    expect(
      new DefaultNamingStrategy().indexName("TelemetrySourceMap", [
        "contentHash",
      ]),
    ).toBe(CONTENT_INDEX_NAME);
  });

  test("builds it online, outside a transaction - and nothing else", async () => {
    const migration: AddTelemetrySourceMapContentHashIndex1809188910000 =
      new AddTelemetrySourceMapContentHashIndex1809188910000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([`online: ${CREATE_CONTENT_INDEX}`]);
  });

  test("OnlineDdl reads the build as one it can run concurrently", () => {
    const parsed: OnlineIndex =
      OnlineDdl.parseCreateIndex(CREATE_CONTENT_INDEX);

    expect(parsed.name).toBe(CONTENT_INDEX_NAME);
    expect(parsed.quotedTable).toBe(`"TelemetrySourceMap"`);
    expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(parsed.build).toContain(`("contentHash")`);
  });

  test("down() takes it away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddTelemetrySourceMapContentHashIndex1809188910000().down(
          runner,
        );
      }),
    ).toEqual([`online: DROP INDEX "public"."${CONTENT_INDEX_NAME}"`]);
  });
});

describe("the two are registered", () => {
  test("each once, the index right after the table, each named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    for (const migration of [
      AddTelemetrySourceMapContent1809188900000,
      AddTelemetrySourceMapContentHashIndex1809188910000,
    ]) {
      expect(
        registered.filter((candidate: unknown): boolean => {
          return candidate === migration;
        }),
      ).toHaveLength(1);
      expect(new migration().name).toBe(migration.name);
    }

    expect(
      registered.indexOf(AddTelemetrySourceMapContentHashIndex1809188910000),
    ).toBe(registered.indexOf(AddTelemetrySourceMapContent1809188900000) + 1);
  });
});

describe("the models say the same", () => {
  test("a map's content may be empty, and its hash is a nullable short text, indexed once", () => {
    expect(storedColumn(TelemetrySourceMap, "content").options.nullable).toBe(
      true,
    );

    const contentHash: ColumnMetadataArgs = storedColumn(
      TelemetrySourceMap,
      "contentHash",
    );

    expect(contentHash.options.nullable).toBe(true);
    expect(contentHash.options.length).toBe(100);
    expect(
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === TelemetrySourceMap &&
          (index.columns as Array<string> | undefined)?.join(",") ===
            "contentHash"
        );
      }),
    ).toHaveLength(1);
  });

  test("the hash is written by OneUptime alone, and read with the JSON's own permissions", () => {
    const map: TelemetrySourceMap = new TelemetrySourceMap();

    expect(map.getTableColumnMetadata("contentHash").serverOwned).toBe(
      ServerOwned.Always,
    );
    expect(map.getColumnAccessControlFor("contentHash")).toEqual(
      map.getColumnAccessControlFor("content"),
    );
  });

  test("the JSON's table is unique on (project, service, hash), its JSON a bytea, and nobody reads or writes it through the API", () => {
    const unique: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return index.target === TelemetrySourceMapContent && index.unique;
      });

    expect(unique).toHaveLength(1);
    expect(unique[0]!.columns).toEqual([
      "projectId",
      "serviceId",
      "contentHash",
    ]);
    expect(
      storedColumn(TelemetrySourceMapContent, "compressedContent").options.type,
    ).toBe("bytea");

    const content: TelemetrySourceMapContent = new TelemetrySourceMapContent();

    for (const column of [
      "projectId",
      "serviceId",
      "contentHash",
      "sizeInBytes",
      "compressedContent",
    ]) {
      expect(content.getColumnAccessControlFor(column)).toEqual({
        create: [],
        read: [],
        update: [],
      });
    }
  });
});
