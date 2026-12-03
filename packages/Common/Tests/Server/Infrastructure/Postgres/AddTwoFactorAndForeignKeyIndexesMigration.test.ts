import IncomingCallLogItem from "../../../../Models/DatabaseModels/IncomingCallLogItem";
import NetworkDeviceLink from "../../../../Models/DatabaseModels/NetworkDeviceLink";
import NetworkSiteLink from "../../../../Models/DatabaseModels/NetworkSiteLink";
import OnCallDutyPolicyExecutionLog from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogTimeline from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import SecurityBlock from "../../../../Models/DatabaseModels/SecurityBlock";
import SecurityDetection from "../../../../Models/DatabaseModels/SecurityDetection";
import TelemetryExceptionActivity from "../../../../Models/DatabaseModels/TelemetryExceptionActivity";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import User from "../../../../Models/DatabaseModels/User";
import UserOnCallLog from "../../../../Models/DatabaseModels/UserOnCallLog";
import UserOnCallLogTimeline from "../../../../Models/DatabaseModels/UserOnCallLogTimeline";
import UserTotpAuth from "../../../../Models/DatabaseModels/UserTotpAuth";
import UserTwoFactorBackupCode from "../../../../Models/DatabaseModels/UserTwoFactorBackupCode";
import UserWebAuthn from "../../../../Models/DatabaseModels/UserWebAuthn";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddTwoFactorAndForeignKeyIndexes1809188550000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188550000-AddTwoFactorAndForeignKeyIndexes";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import type { JoinColumnMetadataArgs } from "typeorm/metadata-args/JoinColumnMetadataArgs";
import type { RelationMetadataArgs } from "typeorm/metadata-args/RelationMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE INDEXES TWO-FACTOR SIGN-IN, A PERSON'S ON-CALL LOGS AND THE DELETES
 * THAT REACH THE LOGS READ (#12206).
 *
 * Each sign-in with two-factor authentication read every authenticator app
 * and every security key there is to find the person's: "UserTotpAuth" and
 * "UserWebAuthn" had their primary key alone. A person's On-Call Logs read
 * every page of the project, then sorted them. And deleting a user, a team,
 * an on-call schedule, an exception, an escalation rule, a threat
 * intelligence feed, a security event connection, a playbook run or a
 * monitor read each log that names it from end to end - the database's own
 * statement that deletes or clears those rows has no index to use - inside
 * the delete.
 *
 * Named as TypeORM names them from the models' declarations, so the schema
 * drift check finds nothing to change, and built online, outside a
 * transaction (OnlineDdl): every table holds data, and the on-call logs are
 * written with each page sent. Pure SQL-contract assertions against a fake
 * QueryRunner; OnlineDdl's own steps are recorded as "online: <statement>".
 * AddTwoFactorAndForeignKeyIndexesPostgres.test.ts shows the reads and the
 * deletes use them.
 */

type ModelType = { new (): BaseModel };

interface ExpectedIndex {
  model: ModelType;
  table: string;
  columns: Array<string>;
  // Partial on the key: only a row that names one has an entry.
  isPartial: boolean;
  name: string;
  // What the database does to the row when the one its key names goes.
  onDelete: "CASCADE" | "SET NULL";
}

const EXPECTED: ReadonlyArray<ExpectedIndex> = [
  {
    model: UserTotpAuth,
    table: "UserTotpAuth",
    columns: ["userId"],
    isPartial: false,
    name: "IDX_8c94bc539b77568f698068160a",
    onDelete: "CASCADE",
  },
  {
    model: UserWebAuthn,
    table: "UserWebAuthn",
    columns: ["userId"],
    isPartial: false,
    name: "IDX_e7a7d2869a90899c5f76ec997c",
    onDelete: "CASCADE",
  },
  {
    model: UserOnCallLog,
    table: "UserOnCallLog",
    columns: ["userId", "createdAt"],
    isPartial: false,
    name: "IDX_dcf65f8a3ef4b100b1df62b318",
    onDelete: "CASCADE",
  },
  {
    model: UserOnCallLog,
    table: "UserOnCallLog",
    columns: ["userBelongsToTeamId"],
    isPartial: true,
    name: "IDX_b8fbf144b2bbfa1c7e402fcc05",
    onDelete: "SET NULL",
  },
  {
    model: UserOnCallLog,
    table: "UserOnCallLog",
    columns: ["onCallDutyScheduleId"],
    isPartial: true,
    name: "IDX_d14288d35f9086642c4871cc6f",
    onDelete: "SET NULL",
  },
  {
    model: UserOnCallLogTimeline,
    table: "UserOnCallLogTimeline",
    columns: ["userBelongsToTeamId"],
    isPartial: true,
    name: "IDX_f38e7bc678da783f06e009e3ed",
    onDelete: "SET NULL",
  },
  {
    model: OnCallDutyPolicyExecutionLog,
    table: "OnCallDutyPolicyExecutionLog",
    columns: ["acknowledgedByTeamId"],
    isPartial: true,
    name: "IDX_326a53d5625296c7218797592a",
    onDelete: "SET NULL",
  },
  {
    model: OnCallDutyPolicyExecutionLogTimeline,
    table: "OnCallDutyPolicyExecutionLogTimeline",
    columns: ["userBelongsToTeamId"],
    isPartial: true,
    name: "IDX_035b71c3b6da2e153e52271f7e",
    onDelete: "SET NULL",
  },
  {
    model: OnCallDutyPolicyExecutionLogTimeline,
    table: "OnCallDutyPolicyExecutionLogTimeline",
    columns: ["onCallDutyScheduleId"],
    isPartial: true,
    name: "IDX_84ebdf902c6f62dadf18e16c8a",
    onDelete: "SET NULL",
  },
  {
    model: TelemetryExceptionActivity,
    table: "TelemetryExceptionActivity",
    columns: ["assigneeTeamId"],
    isPartial: true,
    name: "IDX_2ca0e8f1a16a20be5d84296ba8",
    onDelete: "SET NULL",
  },
  {
    model: TelemetryExceptionActivity,
    table: "TelemetryExceptionActivity",
    columns: ["relatedTelemetryExceptionId"],
    isPartial: true,
    name: "IDX_009e49a14c2ab2a89266a37dc5",
    onDelete: "SET NULL",
  },
  {
    model: IncomingCallLogItem,
    table: "IncomingCallLogItem",
    columns: ["incomingCallPolicyEscalationRuleId"],
    isPartial: true,
    name: "IDX_905dd4b6f626b46450042090bc",
    onDelete: "SET NULL",
  },
  {
    model: SecurityDetection,
    table: "SecurityDetection",
    columns: ["threatIntelFeedId"],
    isPartial: true,
    name: "IDX_f7aae7e792012dbdce9a06a054",
    onDelete: "SET NULL",
  },
  {
    model: SecurityDetection,
    table: "SecurityDetection",
    columns: ["securityEventConnectionId"],
    isPartial: true,
    name: "IDX_1729bcd26dbddbe8568f95e9dd",
    onDelete: "SET NULL",
  },
  {
    model: SecurityBlock,
    table: "SecurityBlock",
    columns: ["securityPlaybookRunId"],
    isPartial: true,
    name: "IDX_a9c64dd418798c6f5a47e6a057",
    onDelete: "SET NULL",
  },
  {
    model: NetworkDeviceLink,
    table: "NetworkDeviceLink",
    columns: ["monitorId"],
    isPartial: true,
    name: "IDX_3f4c3963de330e775c13cfd177",
    onDelete: "SET NULL",
  },
  {
    model: NetworkSiteLink,
    table: "NetworkSiteLink",
    columns: ["monitorId"],
    isPartial: true,
    name: "IDX_5861a01e82c29a5adc64d4603f",
    onDelete: "SET NULL",
  },
];

// The model each key above names.
const PARENT_TABLES: { [column: string]: string } = {
  userId: "User",
  userBelongsToTeamId: "Team",
  acknowledgedByTeamId: "Team",
  assigneeTeamId: "Team",
  onCallDutyScheduleId: "OnCallDutyPolicySchedule",
  relatedTelemetryExceptionId: "TelemetryException",
  incomingCallPolicyEscalationRuleId: "IncomingCallPolicyEscalationRule",
  threatIntelFeedId: "ThreatIntelFeed",
  securityEventConnectionId: "SecurityEventConnection",
  securityPlaybookRunId: "SecurityPlaybookRun",
  monitorId: "Monitor",
};

function whereOf(expected: ExpectedIndex): string | undefined {
  return expected.isPartial
    ? `"${expected.columns[0]!}" IS NOT NULL`
    : undefined;
}

function createOf(expected: ExpectedIndex): string {
  const columns: string = expected.columns
    .map((column: string): string => {
      return `"${column}"`;
    })
    .join(", ");

  return expected.isPartial
    ? `CREATE INDEX "${expected.name}" ON "${expected.table}" (${columns}) WHERE ${whereOf(expected)!}`
    : `CREATE INDEX "${expected.name}" ON "${expected.table}" (${columns}) `;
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

// The table a model's relation names, and its ON DELETE, by join column.
function keysOf(model: ModelType): Array<{
  column: string;
  parent: string;
  onDelete: string | undefined;
}> {
  const storage: ReturnType<typeof getMetadataArgsStorage> =
    getMetadataArgsStorage();

  const relationOf: (
    joinColumn: JoinColumnMetadataArgs,
  ) => RelationMetadataArgs | undefined = (
    joinColumn: JoinColumnMetadataArgs,
  ): RelationMetadataArgs | undefined => {
    return storage.relations.find(
      (candidate: RelationMetadataArgs): boolean => {
        return (
          candidate.target === model &&
          candidate.propertyName === joinColumn.propertyName
        );
      },
    );
  };

  return (
    storage.joinColumns
      .filter((joinColumn: JoinColumnMetadataArgs): boolean => {
        return joinColumn.target === model && Boolean(joinColumn.name);
      })
      // A relation the database keeps no key for has no delete to serve.
      .filter((joinColumn: JoinColumnMetadataArgs): boolean => {
        return (
          relationOf(joinColumn)?.options?.createForeignKeyConstraints !== false
        );
      })
      .map((joinColumn: JoinColumnMetadataArgs) => {
        const relation: RelationMetadataArgs | undefined =
          relationOf(joinColumn);
        const related: ModelType | undefined = relation
          ? (relation.type as () => ModelType)()
          : undefined;

        return {
          column: joinColumn.name!,
          parent: related?.name || "",
          onDelete: relation?.options?.onDelete,
        };
      })
  );
}

// Every index a model declares, on itself or a column of it.
function indexesOf(model: ModelType): Array<IndexMetadataArgs> {
  return getMetadataArgsStorage().indices.filter(
    (index: IndexMetadataArgs): boolean => {
      return index.target === model;
    },
  );
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("AddTwoFactorAndForeignKeyIndexes1809188550000", () => {
  test("names each index as TypeORM names it from its model: the drift check finds nothing", () => {
    for (const expected of EXPECTED) {
      expect(
        new DefaultNamingStrategy().indexName(
          expected.table,
          expected.columns,
          whereOf(expected),
        ),
      ).toBe(expected.name);
    }
  });

  test("builds each online, outside a transaction - and nothing else", async () => {
    const migration: AddTwoFactorAndForeignKeyIndexes1809188550000 =
      new AddTwoFactorAndForeignKeyIndexes1809188550000();

    expect(migration.transaction).toBe(false);

    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
    );

    expect([...statements].sort()).toEqual(
      EXPECTED.map((expected: ExpectedIndex): string => {
        return `online: ${createOf(expected)}`;
      }).sort(),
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
      expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");

      if (expected.isPartial) {
        expect(parsed.build).toContain(`WHERE ${whereOf(expected)!}`);
      }
    }
  });

  test("down() drops each, as TypeORM reverts a migration: in a transaction", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddTwoFactorAndForeignKeyIndexes1809188550000().down(runner);
      },
    );

    expect([...statements].sort()).toEqual(
      EXPECTED.map((expected: ExpectedIndex): string => {
        return `DROP INDEX "public"."${expected.name}"`;
      }).sort(),
    );
  });

  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      AddTwoFactorAndForeignKeyIndexes1809188550000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddTwoFactorAndForeignKeyIndexes1809188550000;
      }),
    ).toHaveLength(1);
    expect(new AddTwoFactorAndForeignKeyIndexes1809188550000().name).toBe(
      "AddTwoFactorAndForeignKeyIndexes1809188550000",
    );

    const TIMESTAMP: RegExp = /(\d{13})$/;
    // Its own, from its name: a renumbering on a rebase moves both.
    const own: number = Number(
      TIMESTAMP.exec(
        new AddTwoFactorAndForeignKeyIndexes1809188550000().name,
      )![1],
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
  test("each model declares its index, once, partial on the key where the key is cleared", () => {
    for (const expected of EXPECTED) {
      const declared: Array<IndexMetadataArgs> = indexesOf(
        expected.model,
      ).filter((index: IndexMetadataArgs): boolean => {
        return columnsOf(index).join(",") === expected.columns.join(",");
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
    }
  });

  test("each index serves a key the database deletes by, or clears, when the row it names is deleted", () => {
    for (const expected of EXPECTED) {
      const keys: Array<{
        column: string;
        parent: string;
        onDelete: string | undefined;
      }> = keysOf(expected.model).filter((key: { column: string }): boolean => {
        return key.column === expected.columns[0];
      });

      expect({ index: expected.name, keys }).toEqual({
        index: expected.name,
        keys: [
          {
            column: expected.columns[0],
            parent: PARENT_TABLES[expected.columns[0]!],
            onDelete: expected.onDelete,
          },
        ],
      });
    }
  });

  test("the backup codes need none: their (userId, codeHash) index leads with the user", () => {
    expect(
      indexesOf(UserTwoFactorBackupCode).map(
        (index: IndexMetadataArgs): string => {
          return columnsOf(index).join(",");
        },
      ),
    ).toContain("userId,codeHash");
  });

  /*
   * The logs this covers keep growing, and a delete of what their keys name
   * reads them inside its transaction. A key added to one later needs an
   * index that leads with it too - all but the ones naming the user who did
   * something (created it, acknowledged it), which every table has and
   * #12212 deals with across all of them.
   */
  test("on these logs, every key but those naming the user who did something has an index that leads with it", () => {
    const missing: Array<string> = [];

    for (const model of new Set<ModelType>([
      ...EXPECTED.map((expected: ExpectedIndex): ModelType => {
        return expected.model;
      }),
      UserTwoFactorBackupCode,
    ])) {
      const leading: Set<string> = new Set<string>(
        indexesOf(model).map((index: IndexMetadataArgs): string => {
          return columnsOf(index)[0] || "";
        }),
      );

      for (const key of keysOf(model)) {
        const namesWhoDidIt: boolean =
          key.parent === User.name && key.onDelete === "SET NULL";

        if (!namesWhoDidIt && !leading.has(key.column)) {
          missing.push(`${model.name}.${key.column} -> ${key.parent}`);
        }
      }
    }

    expect(missing).toEqual([]);
  });
});
