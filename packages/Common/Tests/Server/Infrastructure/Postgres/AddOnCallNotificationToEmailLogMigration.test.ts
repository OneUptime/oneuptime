import EmailLog from "../../../../Models/DatabaseModels/EmailLog";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddOnCallNotificationToEmailLog1809341000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809341000000-AddOnCallNotificationToEmailLog";
import { AddOnCallNotificationToEmailLogIndexAndKey1809341010000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809341010000-AddOnCallNotificationToEmailLogIndexAndKey";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import type { RelationMetadataArgs } from "typeorm/metadata-args/RelationMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * AN ON-CALL EMAIL'S PAGE, ON ITS LOG (#13086).
 *
 * Each email's row in its project's Email Log gets the on-call page's
 * notification it was sent for, as an SMS's and a call's logs have theirs
 * (AddCallOutcomeTrackingToCallLog), so a bounce the server's mail service
 * reports later is written back onto that notification. One nullable
 * column, a partial index and a foreign key, named as TypeORM names them,
 * so the schema drift check finds nothing to change. No row is rewritten:
 * a nullable column with no default is added without one.
 *
 * The index and foreign key are built online, in a migration of their own
 * outside a transaction (OnlineDdl): "EmailLog" holds every email of every
 * project, and every email sent writes to it.
 *
 * Pure SQL-contract assertions against a fake QueryRunner; OnlineDdl's own
 * steps are recorded as "online: <statement>".
 */

const naming: DefaultNamingStrategy = new DefaultNamingStrategy();
const INDEX: string = naming.indexName(
  "EmailLog",
  ["userOnCallLogTimelineId"],
  '"userOnCallLogTimelineId" IS NOT NULL',
);
const FOREIGN_KEY: string = naming.foreignKeyName(
  "EmailLog",
  ["userOnCallLogTimelineId"],
  "UserOnCallLogTimeline",
  ["_id"],
);

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const step of ["createIndex", "addForeignKey", "dropIndex"] as const) {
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

afterEach(() => {
  jest.restoreAllMocks();
});

function columnOf(property: string): ColumnMetadataArgs | undefined {
  return getMetadataArgsStorage()
    .columns.filter((args: ColumnMetadataArgs) => {
      return args.target === EmailLog && args.propertyName === property;
    })
    .pop();
}

describe("AddOnCallNotificationToEmailLog1809341000000", () => {
  test("adds the notification - and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddOnCallNotificationToEmailLog1809341000000().up(runner);
      }),
    ).toEqual([`ALTER TABLE "EmailLog" ADD "userOnCallLogTimelineId" uuid`]);
  });

  test("never rewrites the table: the column is nullable, with no default, and nothing is backfilled", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddOnCallNotificationToEmailLog1809341000000().up(runner);
      },
    );

    for (const statement of statements) {
      expect(statement).not.toContain("DEFAULT");
      expect(statement).not.toContain("NOT NULL");
      expect(statement).not.toMatch(/^UPDATE/);
    }
  });

  test("down() takes back exactly what up() added", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddOnCallNotificationToEmailLog1809341000000().down(runner);
      }),
    ).toEqual([`ALTER TABLE "EmailLog" DROP COLUMN "userOnCallLogTimelineId"`]);
  });

  test("is registered after the migrations before it, and named for its class", () => {
    const names: Array<string> = SchemaMigrations.map(
      (migration: unknown): string => {
        return (migration as { name: string }).name;
      },
    );

    const index: number = names.indexOf(
      "AddOnCallNotificationToEmailLog1809341000000",
    );

    expect(index).toBeGreaterThan(-1);

    // After the mail service's ids it is found by (#12950), and the last before it.
    for (const before of [
      "IndexEmailLogProviderMessageId1809314010000",
      "IndexSmsAndCallProviderIds1809330030000",
    ]) {
      expect(names.indexOf(before)).toBeGreaterThan(-1);
      expect(index).toBeGreaterThan(names.indexOf(before));
    }
    expect(new AddOnCallNotificationToEmailLog1809341000000().name).toBe(
      "AddOnCallNotificationToEmailLog1809341000000",
    );
  });
});

describe("AddOnCallNotificationToEmailLogIndexAndKey1809341010000", () => {
  test("builds the notification's partial index and foreign key online, outside a transaction", async () => {
    const migration: AddOnCallNotificationToEmailLogIndexAndKey1809341010000 =
      new AddOnCallNotificationToEmailLogIndexAndKey1809341010000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([
      `online: CREATE INDEX "${INDEX}" ON "EmailLog" ("userOnCallLogTimelineId") WHERE "userOnCallLogTimelineId" IS NOT NULL`,
      `online: ALTER TABLE "EmailLog" ADD CONSTRAINT "${FOREIGN_KEY}" FOREIGN KEY ("userOnCallLogTimelineId") REFERENCES "UserOnCallLogTimeline"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    ]);
  });

  test("down() takes the key, then the index, away - the column's migration then the column", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddOnCallNotificationToEmailLogIndexAndKey1809341010000().down(
          runner,
        );
      }),
    ).toEqual([
      `ALTER TABLE "EmailLog" DROP CONSTRAINT "${FOREIGN_KEY}"`,
      `online: DROP INDEX "public"."${INDEX}"`,
    ]);
  });

  test("is registered right after the column's migration, once, named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const at: number = registered.indexOf(
      AddOnCallNotificationToEmailLog1809341000000,
    );

    expect(at).toBeGreaterThan(-1);
    expect(registered[at + 1]).toBe(
      AddOnCallNotificationToEmailLogIndexAndKey1809341010000,
    );
    expect(
      registered.filter((candidate: unknown): boolean => {
        return (
          candidate === AddOnCallNotificationToEmailLogIndexAndKey1809341010000
        );
      }),
    ).toHaveLength(1);
    expect(
      new AddOnCallNotificationToEmailLogIndexAndKey1809341010000().name,
    ).toBe("AddOnCallNotificationToEmailLogIndexAndKey1809341010000");
  });
});

describe("the EmailLog model says the same", () => {
  test("the notification: a nullable id, indexed where it is set, whose row's deletion takes the email's with it, as an SMS's", () => {
    expect(columnOf("userOnCallLogTimelineId")?.options.nullable).toBe(true);

    const indexes: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === EmailLog &&
          JSON.stringify(index.columns) ===
            JSON.stringify(["userOnCallLogTimelineId"])
        );
      });

    expect(indexes).toHaveLength(1);
    expect(indexes[0]!.where).toBe('"userOnCallLogTimelineId" IS NOT NULL');

    const relation: RelationMetadataArgs | undefined = getMetadataArgsStorage()
      .relations.filter((args: RelationMetadataArgs) => {
        return (
          args.target === EmailLog &&
          args.propertyName === "userOnCallLogTimeline"
        );
      })
      .pop();

    expect(relation?.relationType).toBe("many-to-one");
    expect(relation?.options.onDelete).toBe("CASCADE");
    expect(relation?.options.nullable).toBe(true);
  });

  test("read by whoever reads the Email Log, and written by nobody through the API", () => {
    const access: {
      create: Array<unknown>;
      read: Array<unknown>;
      update: Array<unknown>;
    } = new EmailLog().getColumnAccessControlForAllColumns()[
      "userOnCallLogTimelineId"
    ] as {
      create: Array<unknown>;
      read: Array<unknown>;
      update: Array<unknown>;
    };

    expect(access.create).toEqual([]);
    expect(access.update).toEqual([]);
    expect(access.read).toEqual(
      (
        new EmailLog().getColumnAccessControlForAllColumns()["toEmail"] as {
          read: Array<unknown>;
        }
      ).read,
    );
  });
});
