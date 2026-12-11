import Models from "../../../../Models/DatabaseModels/Index";
import User from "../../../../Models/DatabaseModels/User";
import { IndexOnlyRowsStillToNotify1809188880000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188880000-IndexOnlyRowsStillToNotify";
import {
  DropWhoDidItKeysToUser1809189200000,
  WHO_DID_IT_KEYS,
  WHO_DID_IT_KEYS_THAT_CASCADED,
  getDropWhoDidItKeysStatement,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189200000-DropWhoDidItKeysToUser";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import UserAttribution from "../../../../Types/Database/UserAttribution";
import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { DataSource, DefaultNamingStrategy, QueryRunner } from "typeorm";
import { EntityMetadata } from "typeorm/metadata/EntityMetadata";
import { RelationMetadata } from "typeorm/metadata/RelationMetadata";

/*
 * THE KEYS TO "USER" OF THE COLUMNS THAT SAY WHO DID SOMETHING GO (#12212).
 *
 * Each of these columns had a foreign key to "User" and no index, so
 * deleting an account read every table that has one from end to end,
 * inside the DELETE - 667 tables, 3 to 4 seconds on 10 million rows - to
 * clear a column that is better left naming the person. The models now
 * give each of these relations createForeignKeyConstraints: false
 * (KeysToUser.test.ts), and this migration drops the keys from a database:
 * a statement per table, outside a transaction, so no table - and not
 * "User", which every key's triggers are on - is held while another waits,
 * and a run that stopped part way starts again from the top without asking
 * the tables it finished for their locks. These pin that shape, the keys it
 * names, and its place among the migrations.
 * KeysToUserPostgres.test.ts runs it on Postgres.
 */

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

const TABLES: Array<string> = Object.keys(WHO_DID_IT_KEYS);

interface Key {
  table: string;
  column: string;
  name: string;
}

const KEYS: Array<Key> = TABLES.flatMap((table: string): Array<Key> => {
  return Object.keys(WHO_DID_IT_KEYS[table]!).map((column: string): Key => {
    return { table, column, name: WHO_DID_IT_KEYS[table]![column]! };
  });
});

function labelOf(key: { table: string; column: string }): string {
  return `${key.table}.${key.column}`;
}

/*
 * The tables made after this migration, each by a migration of its own
 * that makes its columns that say who did something with no key to "User"
 * from the start: this one has none of theirs to drop.
 */
const MADE_WITH_NO_KEY: ReadonlyArray<{
  table: string;
  migration: string;
}> = [
  // The holiday calendars a schedule layer and a working-hours rule name (#12639).
  ...["HolidayCalendar", "Holiday"].map(
    (table: string): { table: string; migration: string } => {
      return { table, migration: "1809189480000-AddHolidayCalendars.ts" };
    },
  ),
  // The rules that add monitor groups to a status page (#13167, #13431).
  {
    table: "StatusPageMonitorGroupRule",
    migration: "1809345000000-AddStatusPageMonitorGroupRule.ts",
  },
  /*
   * The credential profiles a probe signs in to an agentless host with,
   * and the connection tests that try them (#13569, #13586).
   */
  ...["HostCredentialProfile", "HostConnectionTest"].map(
    (table: string): { table: string; migration: string } => {
      return {
        table,
        migration: "1809350000000-AddAgentlessHostCollection.ts",
      };
    },
  ),
];

const MIGRATIONS_FOLDER: string = path.resolve(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

// The person an event feed's item is about.
const FEED_ITEM_PERSON: RegExp = /Feed\.userId$/;

// The table a statement changes.
const ALTERED_TABLE: RegExp = /^ALTER TABLE "([^"]+)"/;

// The catalog's answer, as the migration asks for it: a key to "User".
interface KeyRow {
  table: string;
  column: string;
  name: string;
}

type Recorded = {
  runner: QueryRunner;
  statements: Array<string>;
  lookups: Array<string>;
};

/*
 * A query runner that records each statement, and answers the lookup of
 * the keys to "User" still there with `remaining`, as rows; with nothing
 * at all when there is none, as the migration tests' runners answer.
 */
function recordQueries(remaining?: Array<KeyRow>): Recorded {
  const statements: Array<string> = [];
  const lookups: Array<string> = [];

  return {
    statements,
    lookups,
    runner: {
      query: async (statement: string): Promise<unknown> => {
        if (statement.includes('"pg_catalog"."pg_constraint"')) {
          lookups.push(statement);
          return remaining;
        }

        statements.push(statement);
        return undefined;
      },
    } as unknown as QueryRunner,
  };
}

function rowsOf(keys: Array<Key>): Array<KeyRow> {
  return keys.map((key: Key): KeyRow => {
    return { table: key.table, column: key.column, name: key.name };
  });
}

let dataSource: DataSource;

beforeAll(async () => {
  // The models as TypeORM builds them, without a connection.
  dataSource = new DataSource({
    type: "postgres",
    entities: Models,
  });

  await (
    dataSource as unknown as { buildMetadatas: () => Promise<void> }
  ).buildMetadatas();
});

// The models' relations to "User" that keep no key, by table and column.
function relationsToUserWithNoKey(): Array<string> {
  return dataSource.entityMetadatas.flatMap(
    (entity: EntityMetadata): Array<string> => {
      return entity.relations
        .filter((relation: RelationMetadata): boolean => {
          return (
            relation.isOwning &&
            relation.joinColumns.length === 1 &&
            relation.inverseEntityMetadata.target === User &&
            relation.createForeignKeyConstraints === false
          );
        })
        .map((relation: RelationMetadata): string => {
          return labelOf({
            table: entity.tableName,
            column: relation.joinColumns[0]!.databaseName,
          });
        });
    },
  );
}

describe("which keys", () => {
  test("683 keys on 580 tables, each once", () => {
    expect(TABLES).toHaveLength(580);
    expect(KEYS).toHaveLength(683);
    expect(new Set(TABLES).size).toBe(TABLES.length);
    expect(
      new Set(
        KEYS.map((key: Key): string => {
          return key.name;
        }),
      ).size,
    ).toBe(KEYS.length);
  });

  test("the tables in the order the generator wrote them: by name", () => {
    expect(TABLES).toEqual([...TABLES].sort());
  });

  test('each is a relation of a model to "User" that keeps no key now, and every such relation is here - but who last changed a record, which never had one, and the tables made after it, made with none', () => {
    const lastModifiedBy: Array<string> = relationsToUserWithNoKey().filter(
      (label: string): boolean => {
        return label.endsWith(".lastModifiedByUserId");
      },
    );

    // On every model, from the base model; not on a many-to-many's links.
    expect(lastModifiedBy.length).toBe(
      dataSource.entityMetadatas.filter((entity: EntityMetadata): boolean => {
        return entity.tableType !== "junction";
      }).length,
    );

    const madeWithNoKey: Array<string> = MADE_WITH_NO_KEY.map(
      (made: { table: string }): string => {
        return made.table;
      },
    );

    expect(
      relationsToUserWithNoKey()
        .filter((label: string): boolean => {
          return (
            !label.endsWith(".lastModifiedByUserId") &&
            !madeWithNoKey.includes(label.split(".")[0]!)
          );
        })
        .sort(),
    ).toEqual(KEYS.map(labelOf).sort());
  });

  test('a table made after it is made with no key to "User", by a migration registered after it', () => {
    const names: Array<string> = SchemaMigrations.map(
      (migration: { name: string }): string => {
        return migration.name;
      },
    );

    for (const made of MADE_WITH_NO_KEY) {
      const source: string = fs.readFileSync(
        path.join(MIGRATIONS_FOLDER, made.migration),
        "utf8",
      );

      // Made there, and none of its keys is one this migration drops.
      expect(source).toContain(`CREATE TABLE "${made.table}"`);
      expect(TABLES).not.toContain(made.table);

      // Neither its up nor its down gives the table a key to "User".
      expect(
        source.split("\n").filter((line: string): boolean => {
          return (
            line.includes(`"${made.table}"`) &&
            line.includes('REFERENCES "User"')
          );
        }),
      ).toEqual([]);

      const className: string = `${made.migration
        .replace(/^\d+-/, "")
        .replace(/\.ts$/, "")}${made.migration.split("-")[0]}`;

      expect(names.indexOf(className)).toBeGreaterThan(
        names.indexOf("DropWhoDidItKeysToUser1809189200000"),
      );
    }
  });

  test("who did something, the person on each feed's item, and the people on an exception's activity", () => {
    const others: Array<string> = KEYS.filter((key: Key): boolean => {
      return !UserAttribution.isColumn(key.column);
    }).map(labelOf);

    expect(
      others.filter((label: string): boolean => {
        return !FEED_ITEM_PERSON.test(label);
      }),
    ).toEqual([
      "TelemetryExceptionActivity.assigneeUserId",
      "TelemetryExceptionActivity.userId",
    ]);
    expect(
      others.filter((label: string): boolean => {
        return FEED_ITEM_PERSON.test(label);
      }),
    ).toHaveLength(27);

    expect(KEYS.map(labelOf)).toEqual(
      expect.arrayContaining([
        "Monitor.createdByUserId",
        "Monitor.archivedByUserId",
        "IncidentStateTimeline.createdByUserId",
        "OnCallDutyPolicyExecutionLog.acknowledgedByUserId",
        "AlertFeed.userId",
        "TelemetryException.markedAsResolvedByUserId",
        "TelemetryException.markedAsArchivedByUserId",
      ]),
    );
  });

  /*
   * TypeORM's own name for each key, but the one its model named itself
   * (foreignKeyConstraintName): the database has that one.
   */
  test("each by the name the generator gave it, as the database has it", () => {
    const NAMED_BY_ITS_MODEL: Record<string, string> = {
      "NetworkDeviceAutoImportRule.createdByUserId":
        "FK_nd_auto_import_rule_createdByUserId",
    };

    for (const key of KEYS) {
      expect({ key: labelOf(key), name: key.name }).toEqual({
        key: labelOf(key),
        name:
          NAMED_BY_ITS_MODEL[labelOf(key)] ||
          NAMING.foreignKeyName(key.table, [key.column]),
      });
    }
  });

  test("the two that deleted the record with the person: who resolved and who archived an exception", () => {
    expect([...WHO_DID_IT_KEYS_THAT_CASCADED].sort()).toEqual(
      [
        NAMING.foreignKeyName("TelemetryException", [
          "markedAsResolvedByUserId",
        ]),
        NAMING.foreignKeyName("TelemetryException", [
          "markedAsArchivedByUserId",
        ]),
      ].sort(),
    );
    expect(WHO_DID_IT_KEYS["TelemetryException"]).toEqual(
      expect.objectContaining({
        markedAsResolvedByUserId: NAMING.foreignKeyName("TelemetryException", [
          "markedAsResolvedByUserId",
        ]),
        markedAsArchivedByUserId: NAMING.foreignKeyName("TelemetryException", [
          "markedAsArchivedByUserId",
        ]),
      }),
    );
  });

  test("none of the keys that stay: whom a request chose, and a person's own rows", () => {
    const kept: Array<string> = [
      "TelemetryException.assignToUserId",
      "TeamMember.userId",
      "UserNotificationRule.userId",
      "OnCallDutyPolicyScheduleLayerUser.userId",
      "AlertEpisode.assignedToUserId",
    ];

    for (const label of kept) {
      expect([label, KEYS.map(labelOf).includes(label)]).toEqual([
        label,
        false,
      ]);
    }
  });
});

describe("up", () => {
  test('runs outside a transaction, so each table and "User" are held for one statement alone', () => {
    expect(new DropWhoDidItKeysToUser1809189200000().transaction).toBe(false);
  });

  test("from a runner that answers nothing, as the migration tests' do, drops every key: a statement per table, as generated", async () => {
    const { runner, statements, lookups } = recordQueries(undefined);

    await new DropWhoDidItKeysToUser1809189200000().up(runner);

    expect(lookups).toHaveLength(1);
    expect(statements).toEqual(
      TABLES.map((table: string): string => {
        return getDropWhoDidItKeysStatement(
          table,
          Object.values(WHO_DID_IT_KEYS[table]!),
        );
      }),
    );
    expect(statements).toContain(
      `ALTER TABLE "Monitor" DROP CONSTRAINT IF EXISTS "${NAMING.foreignKeyName("Monitor", ["archivedByUserId"])}", DROP CONSTRAINT IF EXISTS "${NAMING.foreignKeyName("Monitor", ["createdByUserId"])}"`,
    );
    expect(statements).toContain(
      `ALTER TABLE "AIAgent" DROP CONSTRAINT IF EXISTS "${NAMING.foreignKeyName("AIAgent", ["createdByUserId"])}"`,
    );
  });

  test("each statement alters one table, drops only its keys, and asks for nothing else", async () => {
    const { runner, statements } = recordQueries(undefined);

    await new DropWhoDidItKeysToUser1809189200000().up(runner);

    for (const statement of statements) {
      expect(statement.match(/ALTER TABLE/g)).toHaveLength(1);
      expect(statement).not.toMatch(/ ADD |VALIDATE|INDEX|COLUMN|CASCADE/);
    }

    expect(
      statements.flatMap((statement: string): Array<string> => {
        return [...statement.matchAll(/DROP CONSTRAINT IF EXISTS "([^"]+)"/g)]
          .map((match: RegExpMatchArray): string => {
            return match[1]!;
          })
          .sort();
      }),
    ).toHaveLength(KEYS.length);
  });

  test('asks first which keys to "User" are still there, by table and column, in the migration\'s schema', async () => {
    const { runner, lookups } = recordQueries(undefined);

    await new DropWhoDidItKeysToUser1809189200000().up(runner);

    expect(lookups[0]).toContain("current_schema()");
    expect(lookups[0]).toContain(`'"User"'::regclass`);
    expect(lookups[0]).toContain(`con."contype" = 'f'`);
    // A key of one column: those are the ones it drops.
    expect(lookups[0]).toContain(`cardinality(con."conkey") = 1`);
    expect(lookups[0]).toMatch(/^SELECT /);
  });

  test("run again after a stop part way, alters only the tables with a key left, and passes the rest without asking for their locks", async () => {
    const left: Array<Key> = KEYS.slice(400);
    const { runner, statements } = recordQueries(rowsOf(left));

    await new DropWhoDidItKeysToUser1809189200000().up(runner);

    const tablesLeft: Array<string> = [
      ...new Set(
        left.map((key: Key): string => {
          return key.table;
        }),
      ),
    ];

    expect(
      statements.map((statement: string): string => {
        return ALTERED_TABLE.exec(statement)![1]!;
      }),
    ).toEqual(tablesLeft);
    expect(statements.length).toBeLessThan(TABLES.length);
  });

  test("drops a table's keys that are left, not the ones a stopped run dropped", async () => {
    const monitorKeys: Array<Key> = KEYS.filter((key: Key): boolean => {
      return key.table === "Monitor";
    });

    expect(monitorKeys.length).toBeGreaterThan(1);

    const { runner, statements } = recordQueries(rowsOf([monitorKeys[0]!]));

    await new DropWhoDidItKeysToUser1809189200000().up(runner);

    expect(statements).toEqual([
      `ALTER TABLE "Monitor" DROP CONSTRAINT IF EXISTS "${monitorKeys[0]!.name}"`,
    ]);
  });

  test("finds a key by its table and column, whatever it was named", async () => {
    const { runner, statements } = recordQueries([
      {
        table: "AlertFeed",
        column: "createdByUserId",
        name: "FK_named_by_hand",
      },
    ]);

    await new DropWhoDidItKeysToUser1809189200000().up(runner);

    expect(statements).toEqual([
      'ALTER TABLE "AlertFeed" DROP CONSTRAINT IF EXISTS "FK_named_by_hand"',
    ]);
  });

  test("leaves every other key to \"User\": whom a request chose, a person's own rows, and the old tables' keys", async () => {
    const { runner, statements } = recordQueries([
      {
        table: "TelemetryException",
        column: "assignToUserId",
        name: NAMING.foreignKeyName("TelemetryException", ["assignToUserId"]),
      },
      {
        table: "TelemetryException",
        column: "createdByUserId",
        name: WHO_DID_IT_KEYS["TelemetryException"]!["createdByUserId"]!,
      },
      {
        table: "TeamMember",
        column: "userId",
        name: NAMING.foreignKeyName("TeamMember", ["userId"]),
      },
      // A table of a model that is gone, with its own moves.
      {
        table: "ProjectUser",
        column: "createdByUserId",
        name: "FK_project_user_created_by",
      },
    ]);

    await new DropWhoDidItKeysToUser1809189200000().up(runner);

    expect(statements).toEqual([
      `ALTER TABLE "TelemetryException" DROP CONSTRAINT IF EXISTS "${WHO_DID_IT_KEYS["TelemetryException"]!["createdByUserId"]!}"`,
    ]);
  });

  test("run again once every key is gone, drops nothing", async () => {
    const { runner, statements } = recordQueries([]);

    await new DropWhoDidItKeysToUser1809189200000().up(runner);

    expect(statements).toEqual([]);
  });
});

describe("down", () => {
  test("puts every key back, last table first, each after clearing the column where it names an account deleted since", async () => {
    const { runner, statements } = recordQueries(undefined);

    await new DropWhoDidItKeysToUser1809189200000().down(runner);

    const expected: Array<string> = [...TABLES]
      .reverse()
      .flatMap((table: string): Array<string> => {
        return Object.keys(WHO_DID_IT_KEYS[table]!).flatMap(
          (column: string): Array<string> => {
            const name: string = WHO_DID_IT_KEYS[table]![column]!;
            const onDelete: string = WHO_DID_IT_KEYS_THAT_CASCADED.has(name)
              ? "CASCADE"
              : "SET NULL";

            return [
              `UPDATE "${table}" SET "${column}" = NULL WHERE "${column}" IS NOT NULL AND NOT EXISTS (SELECT 1 FROM "User" WHERE "User"."_id" = "${table}"."${column}")`,
              `ALTER TABLE "${table}" ADD CONSTRAINT "${name}" FOREIGN KEY ("${column}") REFERENCES "User"("_id") ON DELETE ${onDelete} ON UPDATE NO ACTION`,
            ];
          },
        );
      });

    expect(statements).toEqual(expected);
    expect(statements).toHaveLength(KEYS.length * 2);
  });

  test("each key as the generator wrote it: SET NULL, but the exception's two, which deleted it", async () => {
    const { runner, statements } = recordQueries(undefined);

    await new DropWhoDidItKeysToUser1809189200000().down(runner);

    expect(statements).toContain(
      `ALTER TABLE "Monitor" ADD CONSTRAINT "${NAMING.foreignKeyName("Monitor", ["createdByUserId"])}" FOREIGN KEY ("createdByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    expect(statements).toContain(
      `ALTER TABLE "TelemetryException" ADD CONSTRAINT "${NAMING.foreignKeyName("TelemetryException", ["markedAsResolvedByUserId"])}" FOREIGN KEY ("markedAsResolvedByUserId") REFERENCES "User"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    expect(
      statements.filter((statement: string): boolean => {
        return statement.includes("ON DELETE CASCADE");
      }),
    ).toHaveLength(2);
  });
});

describe("its place among the migrations", () => {
  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      DropWhoDidItKeysToUser1809189200000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === DropWhoDidItKeysToUser1809189200000;
      }),
    ).toHaveLength(1);
    expect(position).toBeGreaterThan(
      registered.indexOf(IndexOnlyRowsStillToNotify1809188880000),
    );
    expect(new DropWhoDidItKeysToUser1809189200000().name).toBe(
      "DropWhoDidItKeysToUser1809189200000",
    );

    const TIMESTAMP: RegExp = /(\d{13})$/;
    // Its own, from its name: a renumbering on a rebase moves both.
    const own: number = Number(
      TIMESTAMP.exec(new DropWhoDidItKeysToUser1809189200000().name)![1],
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
