import CloudTagFinding from "../../../../Models/DatabaseModels/CloudTagFinding";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import EmailVerificationToken from "../../../../Models/DatabaseModels/EmailVerificationToken";
import GuidedSetupRun from "../../../../Models/DatabaseModels/GuidedSetupRun";
import IncomingCallPolicyEscalationRule from "../../../../Models/DatabaseModels/IncomingCallPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleUser from "../../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleUser";
import OnCallDutyPolicySchedule from "../../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayerUser from "../../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "../../../../Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import ProjectUserPreference from "../../../../Models/DatabaseModels/ProjectUserPreference";
import RunnerOwnerUser from "../../../../Models/DatabaseModels/RunnerOwnerUser";
import TeamOwnerUser from "../../../../Models/DatabaseModels/TeamOwnerUser";
import User from "../../../../Models/DatabaseModels/User";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { KeepExceptionsOfADeletedAssignee1809189210000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189210000-KeepExceptionsOfADeletedAssignee";
import { IndexEveryKeyToUser1809189220000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189220000-IndexEveryKeyToUser";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import type { JoinColumnMetadataArgs } from "typeorm/metadata-args/JoinColumnMetadataArgs";
import type { RelationMetadataArgs } from "typeorm/metadata-args/RelationMetadataArgs";

/*
 * EVERY KEY TO "USER" THAT STAYS HAS THE INDEX THE ACCOUNT'S DELETE READS
 * (#12212).
 *
 * Deleting an account runs, for each key to "User", the key's own statement
 * - delete the rows that name the person, or clear the column - and with no
 * index that leads with the column, it reads the whole table, inside the
 * DELETE. These are the keys left with none once the columns that say who
 * did something keep no key (DropWhoDidItKeysToUser) and the exceptions'
 * assignee has its index (KeepExceptionsOfADeletedAssignee).
 *
 * Named as TypeORM names them from the models' declarations, so the schema
 * drift check finds nothing to change, and built online, outside a
 * transaction (OnlineDdl). Full where every row names a person; partial on
 * the column being set where a row may name none - the key's statement asks
 * for the person, which implies it. Pure SQL-contract assertions against a
 * fake QueryRunner; OnlineDdl's steps are recorded as "online: <statement>".
 * KeysToUserPostgres.test.ts shows the key's statements read them.
 */

type ModelType = { new (): BaseModel };

interface ExpectedIndex {
  model: ModelType;
  table: string;
  column: string;
  // Partial on the key: only a row that names someone has an entry.
  isPartial: boolean;
  name: string;
  // What the database does to the row when the person's account goes.
  onDelete: "CASCADE" | "SET NULL";
}

const EXPECTED: ReadonlyArray<ExpectedIndex> = [
  {
    model: CloudTagFinding,
    table: "CloudTagFinding",
    column: "creatorUserId",
    isPartial: true,
    name: "IDX_79a0337bf4097b5b647f8a154d",
    onDelete: "SET NULL",
  },
  {
    model: ProjectUserPreference,
    table: "ProjectUserPreference",
    column: "userId",
    isPartial: false,
    name: "IDX_3335556d45bbe706e099eff0a8",
    onDelete: "CASCADE",
  },
  {
    model: OnCallDutyPolicySchedule,
    table: "OnCallDutyPolicySchedule",
    column: "nextUserIdOnRoster",
    isPartial: true,
    name: "IDX_ac12afe42b9c09f68f6c050d50",
    onDelete: "SET NULL",
  },
  {
    model: OnCallDutyPolicySchedule,
    table: "OnCallDutyPolicySchedule",
    column: "currentUserIdOnRoster",
    isPartial: true,
    name: "IDX_8a269077a22900f2513513b104",
    onDelete: "SET NULL",
  },
  {
    model: EmailVerificationToken,
    table: "EmailVerificationToken",
    column: "userId",
    isPartial: false,
    name: "IDX_0b65c7ffb685f6ed78aac195b1",
    onDelete: "CASCADE",
  },
  {
    model: OnCallDutyPolicyEscalationRuleUser,
    table: "OnCallDutyPolicyEscalationRuleUser",
    column: "userId",
    isPartial: true,
    name: "IDX_15556d427842091edc8a3cac17",
    onDelete: "CASCADE",
  },
  {
    model: OnCallDutyPolicyScheduleLayerUser,
    table: "OnCallDutyPolicyScheduleLayerUser",
    column: "userId",
    isPartial: false,
    name: "IDX_416e830c88f2ecfa149f4cd51c",
    onDelete: "CASCADE",
  },
  {
    model: IncomingCallPolicyEscalationRule,
    table: "IncomingCallPolicyEscalationRule",
    column: "userId",
    isPartial: true,
    name: "IDX_7f848973ef06bdaf34a4b641cf",
    onDelete: "CASCADE",
  },
  {
    model: GuidedSetupRun,
    table: "GuidedSetupRun",
    column: "userId",
    isPartial: false,
    name: "IDX_0f488ad75e21cac7ed0d3eabaa",
    onDelete: "CASCADE",
  },
  {
    model: RunnerOwnerUser,
    table: "RunnerOwnerUser",
    column: "userId",
    isPartial: false,
    name: "IDX_13a6a4b7a9eff714c666b58c27",
    onDelete: "CASCADE",
  },
  {
    model: TeamOwnerUser,
    table: "TeamOwnerUser",
    column: "userId",
    isPartial: false,
    name: "IDX_eedf75f4b2ae940c36f996b2bb",
    onDelete: "CASCADE",
  },
  {
    model: OnCallDutyPolicyUserOverride,
    table: "OnCallDutyPolicyUserOverride",
    column: "overrideUserId",
    isPartial: false,
    name: "IDX_4b3f696aaaf327b245ebeb3d14",
    onDelete: "CASCADE",
  },
  {
    model: OnCallDutyPolicyUserOverride,
    table: "OnCallDutyPolicyUserOverride",
    column: "routeAlertsToUserId",
    isPartial: true,
    name: "IDX_dfce6c7a5f93b60359fb56a5f7",
    onDelete: "CASCADE",
  },
];

function whereOf(expected: ExpectedIndex): string | undefined {
  return expected.isPartial ? `"${expected.column}" IS NOT NULL` : undefined;
}

// As the generator writes it: a full index's statement ends in a space.
function createOf(expected: ExpectedIndex): string {
  return expected.isPartial
    ? `CREATE INDEX "${expected.name}" ON "${expected.table}" ("${expected.column}") WHERE ${whereOf(expected)!}`
    : `CREATE INDEX "${expected.name}" ON "${expected.table}" ("${expected.column}") `;
}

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

// The columns an @Index declares, as the model has them.
function columnsOf(index: IndexMetadataArgs): Array<string> {
  return Array.isArray(index.columns) ? (index.columns as Array<string>) : [];
}

// Every index a model declares, on itself or a column of it.
function indexesOf(model: ModelType): Array<IndexMetadataArgs> {
  return getMetadataArgsStorage().indices.filter(
    (index: IndexMetadataArgs): boolean => {
      return index.target === model;
    },
  );
}

// The relation over a model's join column.
function relationOver(
  model: ModelType,
  column: string,
): RelationMetadataArgs | undefined {
  const joinColumn: JoinColumnMetadataArgs | undefined =
    getMetadataArgsStorage().joinColumns.find(
      (candidate: JoinColumnMetadataArgs): boolean => {
        return candidate.target === model && candidate.name === column;
      },
    );

  return getMetadataArgsStorage().relations.find(
    (candidate: RelationMetadataArgs): boolean => {
      return (
        candidate.target === model &&
        candidate.propertyName === joinColumn?.propertyName
      );
    },
  );
}

// Whether the model's column may hold no one.
function isNullable(model: ModelType, column: string): boolean {
  const declared: ColumnMetadataArgs | undefined =
    getMetadataArgsStorage().columns.find(
      (candidate: ColumnMetadataArgs): boolean => {
        return candidate.target === model && candidate.propertyName === column;
      },
    );

  return Boolean(declared?.options?.nullable);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("IndexEveryKeyToUser1809189220000", () => {
  test("names each index as TypeORM names it from its model: the drift check finds nothing", () => {
    for (const expected of EXPECTED) {
      expect(
        new DefaultNamingStrategy().indexName(
          expected.table,
          [expected.column],
          whereOf(expected),
        ),
      ).toBe(expected.name);
    }
  });

  test("builds each online, outside a transaction - and nothing else", async () => {
    const migration: IndexEveryKeyToUser1809189220000 =
      new IndexEveryKeyToUser1809189220000();

    expect(migration.transaction).toBe(false);

    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
    );

    expect(statements).toEqual(
      EXPECTED.map((expected: ExpectedIndex): string => {
        return `online: ${createOf(expected)}`;
      }),
    );
    expect(new Set<string>(statements).size).toBe(EXPECTED.length);
  });

  test("OnlineDdl reads each build as one it runs concurrently, on its table, with its WHERE", () => {
    for (const expected of EXPECTED) {
      const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(
        createOf(expected),
      );

      expect(parsed.name).toBe(expected.name);
      expect(parsed.quotedTable).toBe(`"${expected.table}"`);
      expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY IF NOT EXISTS");

      if (expected.isPartial) {
        expect(parsed.build).toContain(`WHERE ${whereOf(expected)!}`);
      } else {
        expect(parsed.build).not.toContain("WHERE");
      }
    }
  });

  test("down() drops each, last first, as TypeORM reverts a migration: in a transaction", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new IndexEveryKeyToUser1809189220000().down(runner);
      },
    );

    expect(statements).toEqual(
      [...EXPECTED].reverse().map((expected: ExpectedIndex): string => {
        return `DROP INDEX "public"."${expected.name}"`;
      }),
    );
  });

  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      IndexEveryKeyToUser1809189220000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === IndexEveryKeyToUser1809189220000;
      }),
    ).toHaveLength(1);
    expect(position).toBeGreaterThan(
      registered.indexOf(KeepExceptionsOfADeletedAssignee1809189210000),
    );
    expect(new IndexEveryKeyToUser1809189220000().name).toBe(
      "IndexEveryKeyToUser1809189220000",
    );

    const TIMESTAMP: RegExp = /(\d{13})$/;
    const own: number = Number(
      TIMESTAMP.exec(new IndexEveryKeyToUser1809189220000().name)![1],
    );

    for (const earlier of registered.slice(0, position)) {
      const timestamp: string | undefined = TIMESTAMP.exec(
        (earlier as { name: string }).name,
      )?.[1];

      if (timestamp) {
        expect(Number(timestamp)).toBeLessThan(own);
      }
    }
  });
});

describe("the models declare what the migration builds", () => {
  test("each model declares its index, once: partial exactly where the column may name no one", () => {
    for (const expected of EXPECTED) {
      const declared: Array<IndexMetadataArgs> = indexesOf(
        expected.model,
      ).filter((index: IndexMetadataArgs): boolean => {
        return columnsOf(index).join(",") === expected.column;
      });

      expect({
        index: expected.name,
        declared: declared.map((index: IndexMetadataArgs) => {
          return { unique: Boolean(index.unique), where: index.where };
        }),
      }).toEqual({
        index: expected.name,
        declared: [{ unique: false, where: whereOf(expected) }],
      });

      expect({
        index: expected.name,
        isPartial: isNullable(expected.model, expected.column),
      }).toEqual({ index: expected.name, isPartial: expected.isPartial });
    }
  });

  test('each serves a key to "User" that deletes the person\'s row, or clears the column, when their account goes', () => {
    for (const expected of EXPECTED) {
      const relation: RelationMetadataArgs | undefined = relationOver(
        expected.model,
        expected.column,
      );

      expect({
        index: expected.name,
        references: relation
          ? (relation.type as () => ModelType)().name
          : undefined,
        keeps: relation?.options?.createForeignKeyConstraints !== false,
        onDelete: relation?.options?.onDelete,
      }).toEqual({
        index: expected.name,
        references: User.name,
        keeps: true,
        onDelete: expected.onDelete,
      });
    }
  });
});
