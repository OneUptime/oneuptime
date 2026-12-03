import CallLog from "../../../../Models/DatabaseModels/CallLog";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import EmailLog from "../../../../Models/DatabaseModels/EmailLog";
import OnCallDutyPolicyExecutionLog from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogTimeline from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import PushNotificationLog from "../../../../Models/DatabaseModels/PushNotificationLog";
import SmsLog from "../../../../Models/DatabaseModels/SmsLog";
import TelegramLog from "../../../../Models/DatabaseModels/TelegramLog";
import User from "../../../../Models/DatabaseModels/User";
import UserOnCallLog from "../../../../Models/DatabaseModels/UserOnCallLog";
import UserOnCallLogTimeline from "../../../../Models/DatabaseModels/UserOnCallLogTimeline";
import WebhookLog from "../../../../Models/DatabaseModels/WebhookLog";
import WhatsAppLog from "../../../../Models/DatabaseModels/WhatsAppLog";
import WorkspaceNotificationLog from "../../../../Models/DatabaseModels/WorkspaceNotificationLog";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { MakeSparseLogKeyIndexesPartial1809188580000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188580000-MakeSparseLogKeyIndexesPartial";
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
 * THE NOTIFICATION AND ON-CALL LOGS INDEX ONLY THE KEYS A ROW SETS (#12207).
 *
 * A log row names the one or two records it is about - an incident, an
 * alert, a status page; the record that paged, and the one channel the page
 * went out on - and holds NULL in each of its other keys. Every one of those
 * keys had a full index, and a Postgres B-tree indexes NULL too, so each
 * row was written into every one of them: 26 indexes on an on-call
 * notification, written again as its status moved, and 18 on an email.
 *
 * Each such index is partial now (WHERE "<key>" IS NOT NULL): every read by
 * one of these keys asks for a value - the database's own when the record
 * it names is deleted, the logs of one record - never NULL. And the indexes
 * nothing reads by (the sender, the cost), or that a composite already
 * leads with ("projectId", ...), go.
 *
 * Named as TypeORM names them from the models' declarations, so the schema
 * drift check finds nothing to change, and built and dropped online,
 * outside a transaction (OnlineDdl), each partial index before the full one
 * it replaces: these logs are written all the time. Pure SQL-contract
 * assertions against a fake QueryRunner; OnlineDdl's own steps are recorded
 * as "online: <statement>". MakeSparseLogKeyIndexesPartialPostgres.test.ts
 * counts the entries and reads the plans.
 */

type ModelType = { new (): BaseModel };

const TRIGGERED_BY: Array<string> = [
  "triggeredByIncidentId",
  "triggeredByAlertId",
  "triggeredByAlertEpisodeId",
  "triggeredByIncidentEpisodeId",
];

const CHANNELS: Array<string> = [
  "userCallId",
  "userSmsId",
  "userWhatsAppId",
  "userTelegramId",
  "userSlackId",
  "userMicrosoftTeamsId",
  "userMattermostId",
  "userWebhookId",
  "customNotificationChannelId",
  "userEmailId",
  "userPushId",
];

const RECORDS: Array<string> = [
  "incidentId",
  "alertId",
  "monitorId",
  "scheduledMaintenanceId",
  "statusPageId",
  "statusPageAnnouncementId",
  "userId",
  "teamId",
  "onCallDutyPolicyId",
  "onCallDutyPolicyEscalationRuleId",
  "onCallDutyPolicyScheduleId",
];

interface Log {
  model: ModelType;
  table: string;
  // The keys a row sets one or two of: each indexed where it is set.
  sparse: Array<string>;
  // The indexes that go, and the composite that leads with the key, if any.
  dropped: Array<{ column: string; servedBy: Array<string> | null }>;
}

const LOGS: ReadonlyArray<Log> = [
  {
    model: UserOnCallLogTimeline,
    table: "UserOnCallLogTimeline",
    sparse: [...TRIGGERED_BY, ...CHANNELS],
    dropped: [
      { column: "projectId", servedBy: ["projectId", "status"] },
      {
        column: "onCallDutyPolicyExecutionLogId",
        servedBy: ["onCallDutyPolicyExecutionLogId", "status"],
      },
    ],
  },
  {
    model: UserOnCallLog,
    table: "UserOnCallLog",
    sparse: TRIGGERED_BY,
    dropped: [],
  },
  {
    model: OnCallDutyPolicyExecutionLog,
    table: "OnCallDutyPolicyExecutionLog",
    sparse: TRIGGERED_BY,
    dropped: [],
  },
  {
    model: OnCallDutyPolicyExecutionLogTimeline,
    table: "OnCallDutyPolicyExecutionLogTimeline",
    sparse: TRIGGERED_BY,
    dropped: [
      { column: "projectId", servedBy: ["projectId", "createdAt"] },
      {
        column: "onCallDutyPolicyExecutionLogId",
        servedBy: ["onCallDutyPolicyExecutionLogId", "createdAt"],
      },
    ],
  },
  {
    model: EmailLog,
    table: "EmailLog",
    sparse: [...RECORDS, "projectSmtpConfigId"],
    dropped: [
      { column: "projectId", servedBy: ["projectId", "createdAt"] },
      { column: "fromEmail", servedBy: null },
    ],
  },
  {
    model: SmsLog,
    table: "SmsLog",
    sparse: [...RECORDS, "userOnCallLogTimelineId"],
    dropped: [
      { column: "projectId", servedBy: ["projectId", "createdAt"] },
      { column: "fromNumber", servedBy: null },
    ],
  },
  {
    model: CallLog,
    table: "CallLog",
    sparse: [...RECORDS, "userOnCallLogTimelineId"],
    dropped: [
      { column: "projectId", servedBy: ["projectId", "createdAt"] },
      { column: "fromNumber", servedBy: null },
    ],
  },
  {
    model: WhatsAppLog,
    table: "WhatsAppLog",
    sparse: [...RECORDS, "userOnCallLogTimelineId"],
    dropped: [
      { column: "projectId", servedBy: ["projectId", "createdAt"] },
      { column: "fromNumber", servedBy: null },
      { column: "whatsAppCostInUSDCents", servedBy: null },
    ],
  },
  {
    model: TelegramLog,
    table: "TelegramLog",
    sparse: RECORDS,
    dropped: [{ column: "telegramCostInUSDCents", servedBy: null }],
  },
  {
    model: WorkspaceNotificationLog,
    table: "WorkspaceNotificationLog",
    sparse: [...RECORDS, "alertEpisodeId", "incidentEpisodeId"],
    dropped: [{ column: "projectId", servedBy: ["projectId", "createdAt"] }],
  },
  {
    model: PushNotificationLog,
    table: "PushNotificationLog",
    sparse: RECORDS,
    dropped: [{ column: "projectId", servedBy: ["projectId", "createdAt"] }],
  },
  {
    model: WebhookLog,
    table: "WebhookLog",
    sparse: RECORDS,
    dropped: [],
  },
];

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

function whereOf(column: string): string {
  return `"${column}" IS NOT NULL`;
}

// The partial index on a sparse key, as TypeORM names and builds it.
function partialIndexOf(
  table: string,
  column: string,
): { name: string; create: string } {
  const name: string = NAMING.indexName(table, [column], whereOf(column));

  return {
    name,
    create: `CREATE INDEX "${name}" ON "${table}" ("${column}") WHERE ${whereOf(column)}`,
  };
}

// The full index a column's own @Index() declared, as TypeORM names it.
function fullIndexOf(
  table: string,
  column: string,
): { name: string; create: string } {
  const name: string = NAMING.indexName(table, [column]);

  return {
    name,
    create: `CREATE INDEX "${name}" ON "${table}" ("${column}") `,
  };
}

function keysGoingPartial(): Array<{ log: Log; column: string }> {
  return LOGS.flatMap((log: Log) => {
    return log.sparse.map((column: string) => {
      return { log, column };
    });
  });
}

function indexesGoing(): Array<{ log: Log; column: string }> {
  return LOGS.flatMap((log: Log) => {
    return [
      ...log.sparse,
      ...log.dropped.map((dropped: { column: string }): string => {
        return dropped.column;
      }),
    ].map((column: string) => {
      return { log, column };
    });
  });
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

afterEach(() => {
  jest.restoreAllMocks();
});

describe("MakeSparseLogKeyIndexesPartial1809188580000", () => {
  test("builds each partial index online, then drops each index it replaces or that goes, online - and nothing else", async () => {
    const migration: MakeSparseLogKeyIndexesPartial1809188580000 =
      new MakeSparseLogKeyIndexesPartial1809188580000();

    expect(migration.transaction).toBe(false);

    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
    );

    const builds: Array<string> = keysGoingPartial().map(
      ({ log, column }: { log: Log; column: string }): string => {
        return `online: ${partialIndexOf(log.table, column).create}`;
      },
    );
    const drops: Array<string> = indexesGoing().map(
      ({ log, column }: { log: Log; column: string }): string => {
        return `online: DROP INDEX "public"."${fullIndexOf(log.table, column).name}"`;
      },
    );

    expect([...statements].sort()).toEqual([...builds, ...drops].sort());
    expect(new Set<string>(statements).size).toBe(statements.length);

    // No key is left without an index on the way: every build comes first.
    const lastBuild: number = Math.max(
      ...builds.map((build: string): number => {
        return statements.indexOf(build);
      }),
    );
    const firstDrop: number = Math.min(
      ...drops.map((drop: string): number => {
        return statements.indexOf(drop);
      }),
    );

    expect(lastBuild).toBeLessThan(firstDrop);
  });

  test("builds 121 partial indexes and drops 137 full ones", () => {
    expect(keysGoingPartial()).toHaveLength(121);
    expect(indexesGoing()).toHaveLength(137);
  });

  test("OnlineDdl reads each build as one it runs concurrently, on its table, with its WHERE", () => {
    for (const { log, column } of keysGoingPartial()) {
      const index: { name: string; create: string } = partialIndexOf(
        log.table,
        column,
      );
      const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(index.create);

      expect(parsed.name).toBe(index.name);
      expect(parsed.quotedTable).toBe(`"${log.table}"`);
      expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");
      expect(parsed.build).toContain(`WHERE ${whereOf(column)}`);
    }
  });

  test("down() puts back each full index and drops each partial one, as TypeORM reverts a migration: in a transaction", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new MakeSparseLogKeyIndexesPartial1809188580000().down(runner);
      },
    );

    expect([...statements].sort()).toEqual(
      [
        ...keysGoingPartial().map(
          ({ log, column }: { log: Log; column: string }): string => {
            return `DROP INDEX "public"."${partialIndexOf(log.table, column).name}"`;
          },
        ),
        ...indexesGoing().map(
          ({ log, column }: { log: Log; column: string }): string => {
            return fullIndexOf(log.table, column).create;
          },
        ),
      ].sort(),
    );
  });

  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      MakeSparseLogKeyIndexesPartial1809188580000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === MakeSparseLogKeyIndexesPartial1809188580000;
      }),
    ).toHaveLength(1);
    expect(new MakeSparseLogKeyIndexesPartial1809188580000().name).toBe(
      "MakeSparseLogKeyIndexesPartial1809188580000",
    );

    const TIMESTAMP: RegExp = /(\d{13})$/;
    // Its own, from its name: a renumbering on a rebase moves both.
    const own: number = Number(
      TIMESTAMP.exec(
        new MakeSparseLogKeyIndexesPartial1809188580000().name,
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

describe("the logs' models declare what the migration leaves", () => {
  test("each sparse key has one index: partial, where it is set", () => {
    for (const { log, column } of keysGoingPartial()) {
      expect({
        key: `${log.table}.${column}`,
        declared: indexesOf(log.model)
          .filter((index: IndexMetadataArgs): boolean => {
            return columnsOf(index)[0] === column;
          })
          .map((index: IndexMetadataArgs) => {
            return {
              columns: columnsOf(index),
              unique: Boolean(index.unique),
              where: index.where,
            };
          }),
      }).toEqual({
        key: `${log.table}.${column}`,
        declared: [
          { columns: [column], unique: false, where: whereOf(column) },
        ],
      });
    }
  });

  test("an index that went is gone, and the composite that served its reads still leads with its column", () => {
    for (const log of LOGS) {
      for (const dropped of log.dropped) {
        const leadingWithIt: Array<Array<string>> = indexesOf(log.model)
          .filter((index: IndexMetadataArgs): boolean => {
            return columnsOf(index)[0] === dropped.column;
          })
          .map(columnsOf);

        expect({
          key: `${log.table}.${dropped.column}`,
          indexedAlone: leadingWithIt.some((columns: Array<string>) => {
            return columns.length === 1;
          }),
          // Nothing reads by the sender or the cost: no index leads with them.
          servedBy: dropped.servedBy
            ? leadingWithIt.find((columns: Array<string>): boolean => {
                return columns.join(",") === dropped.servedBy!.join(",");
              }) || null
            : leadingWithIt,
        }).toEqual({
          key: `${log.table}.${dropped.column}`,
          indexedAlone: false,
          servedBy: dropped.servedBy || [],
        });
      }
    }
  });

  test("each sparse key is a key the database deletes by, or clears, when the record it names is deleted", () => {
    for (const { log, column } of keysGoingPartial()) {
      const key: { onDelete: string | undefined } | undefined = keysOf(
        log.model,
      ).find((candidate: { column: string }): boolean => {
        return candidate.column === column;
      });

      expect({
        key: `${log.table}.${column}`,
        onDelete: key?.onDelete,
      }).toEqual({
        key: `${log.table}.${column}`,
        onDelete: expect.stringMatching(/^(CASCADE|SET NULL)$/),
      });
    }
  });

  /*
   * A key added to one of these logs later needs an index that leads with
   * it too - all but the ones naming the user who did something, which
   * every table has and #12212 deals with across all of them.
   */
  test("on every one of these logs, every key but those naming the user who did something has an index that leads with it", () => {
    const missing: Array<string> = [];

    for (const log of LOGS) {
      const leading: Set<string> = new Set<string>(
        indexesOf(log.model).map((index: IndexMetadataArgs): string => {
          return columnsOf(index)[0] || "";
        }),
      );

      for (const key of keysOf(log.model)) {
        const namesWhoDidIt: boolean =
          key.parent === User.name && key.onDelete === "SET NULL";

        if (!namesWhoDidIt && !leading.has(key.column)) {
          missing.push(`${log.table}.${key.column} -> ${key.parent}`);
        }
      }
    }

    expect(missing).toEqual([]);
  });
});
