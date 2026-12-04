import Models from "../../../Models/DatabaseModels/Index";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import TelemetryExceptionActivity from "../../../Models/DatabaseModels/TelemetryExceptionActivity";
import User from "../../../Models/DatabaseModels/User";
import UserAttribution from "../../../Types/Database/UserAttribution";
import { beforeAll, describe, expect, test } from "@jest/globals";
import { DataSource } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";
import { EntityMetadata } from "typeorm/metadata/EntityMetadata";
import { ForeignKeyMetadata } from "typeorm/metadata/ForeignKeyMetadata";
import { IndexMetadata } from "typeorm/metadata/IndexMetadata";
import { RelationMetadata } from "typeorm/metadata/RelationMetadata";
import { UniqueMetadata } from "typeorm/metadata/UniqueMetadata";

/*
 * EVERY KEY TO "USER" IS ONE DELETING AN ACCOUNT CAN AFFORD (#12212).
 *
 * Deleting an account runs, for each foreign key to "User", the key's own
 * statement: delete the rows that name the person (ON DELETE CASCADE) or
 * clear the column (SET NULL). With no index that leads with the column,
 * that statement reads the whole table, inside the one DELETE. 683 keys had
 * none - one on every column that says who did something, on the largest
 * tables there are - and an account's delete read 667 tables from end to
 * end: 3 to 4 seconds on 10 million feed and timeline rows, past the app's
 * statement timeout on a large install.
 *
 * So, for every model:
 *
 *   - a column that says who did something (UserAttribution) keeps no key:
 *     who did it stays true when the account goes, so the record keeps
 *     naming the person, as `lastModifiedByUserId` always has;
 *   - nor does the person on a feed's item, nor the person and the assignee
 *     an exception's activity names: OneUptime writes each as the act
 *     happens, as the history of the record;
 *   - every other key to "User" deletes or clears - none stops the delete -
 *     and has an index that leads with its column, which the key's
 *     statement reads.
 *
 * Metadata only, from TypeORM's own build of the models: the keys and the
 * indexes the schema drift check holds the database to. No connection.
 */

let dataSource: DataSource;

beforeAll(async () => {
  /*
   * A data source that never connects: initialize() would build the same
   * metadata, then connect. The method is protected.
   */
  dataSource = new DataSource({
    type: "postgres",
    entities: Models,
  });

  await (
    dataSource as unknown as { buildMetadatas: () => Promise<void> }
  ).buildMetadatas();
});

interface RelationToUser {
  label: string;
  table: string;
  column: string;
  entity: EntityMetadata;
  relation: RelationMetadata;
}

interface KeyToUser {
  label: string;
  table: string;
  column: string;
  entity: EntityMetadata;
  foreignKey: ForeignKeyMetadata;
}

function isUser(entity: EntityMetadata | undefined): boolean {
  return entity?.target === User;
}

// Every relation of a model that holds a user's id in a column of its own.
function relationsToUser(): Array<RelationToUser> {
  return dataSource.entityMetadatas.flatMap(
    (entity: EntityMetadata): Array<RelationToUser> => {
      return entity.relations
        .filter((relation: RelationMetadata): boolean => {
          return (
            relation.isOwning &&
            relation.joinColumns.length === 1 &&
            isUser(relation.inverseEntityMetadata)
          );
        })
        .map((relation: RelationMetadata): RelationToUser => {
          const column: string = relation.joinColumns[0]!.databaseName;

          return {
            label: `${entity.tableName}.${column}`,
            table: entity.tableName,
            column,
            entity,
            relation,
          };
        });
    },
  );
}

// Every foreign key the database keeps to "User", junction tables' too.
function keysToUser(): Array<KeyToUser> {
  return dataSource.entityMetadatas.flatMap(
    (entity: EntityMetadata): Array<KeyToUser> => {
      return entity.foreignKeys
        .filter((foreignKey: ForeignKeyMetadata): boolean => {
          return isUser(foreignKey.referencedEntityMetadata);
        })
        .map((foreignKey: ForeignKeyMetadata): KeyToUser => {
          const column: string = foreignKey.columnNames.join(",");

          return {
            label: `${entity.tableName}.${column}`,
            table: entity.tableName,
            column,
            entity,
            foreignKey,
          };
        });
    },
  );
}

function firstColumnOf(columns: Array<ColumnMetadata>): string | undefined {
  return columns[0]?.databaseName;
}

/*
 * Whether the key's statement - WHERE the column = the person - can read an
 * index rather than the table: one that leads with the column, whole, or
 * partial on the column being set, which that WHERE implies.
 */
function hasIndexLeadingWith(entity: EntityMetadata, column: string): boolean {
  const byIndex: boolean = entity.indices.some(
    (index: IndexMetadata): boolean => {
      return (
        firstColumnOf(index.columns) === column &&
        (!index.where || index.where === `"${column}" IS NOT NULL`)
      );
    },
  );

  const byUnique: boolean = entity.uniques.some(
    (unique: UniqueMetadata): boolean => {
      return firstColumnOf(unique.columns) === column;
    },
  );

  const byPrimaryKey: boolean = firstColumnOf(entity.primaryColumns) === column;

  return byIndex || byUnique || byPrimaryKey;
}

/*
 * A record's feed of events - an alert's, an incident's, a monitor's - whose
 * items say what happened, in Markdown. Not a calendar feed, which is a
 * person's own subscription and goes with them.
 */
function isEventFeed(entity: EntityMetadata): boolean {
  return Boolean(entity.findColumnWithPropertyName("feedInfoInMarkdown"));
}

/*
 * The relations to "User", other than who did something, that keep no key:
 * the person a feed's item is about - who acknowledged the alert, who was
 * paged - written by OneUptime as the event happens, and the person and the
 * assignee an exception's activity names, as it was then.
 */
const HISTORY_OF_A_PERSON: ReadonlyArray<string> = [
  "TelemetryExceptionActivity.assigneeUserId",
  "TelemetryExceptionActivity.userId",
];

describe("a column that says who did something keeps no key to the person's account", () => {
  test("the models' relations to User are all seen: who did something, and the rest", () => {
    const relations: Array<RelationToUser> = relationsToUser();

    const attribution: Array<RelationToUser> = relations.filter(
      (relation: RelationToUser): boolean => {
        return UserAttribution.isColumn(relation.column);
      },
    );

    // Every model's creator, and more: the sweep reads every model.
    expect(attribution.length).toBeGreaterThan(600);
    expect(relations.length).toBeGreaterThan(attribution.length + 50);

    expect(
      relations
        .map((relation: RelationToUser): string => {
          return relation.label;
        })
        .filter((label: string): boolean => {
          return label.startsWith("TelemetryException.");
        })
        .sort(),
    ).toEqual(
      expect.arrayContaining([
        "TelemetryException.assignToUserId",
        "TelemetryException.createdByUserId",
        "TelemetryException.markedAsArchivedByUserId",
        "TelemetryException.markedAsResolvedByUserId",
      ]),
    );
  });

  test("none of them keeps one, on any model", () => {
    const keyed: Array<string> = keysToUser()
      .filter((key: KeyToUser): boolean => {
        return UserAttribution.isColumn(key.column);
      })
      .map((key: KeyToUser): string => {
        return key.label;
      });

    expect(keyed).toEqual([]);
  });

  test("each relation over one says so: createForeignKeyConstraints: false", () => {
    const declaresAKey: Array<string> = relationsToUser()
      .filter((relation: RelationToUser): boolean => {
        return (
          UserAttribution.isColumn(relation.column) &&
          relation.relation.createForeignKeyConstraints !== false
        );
      })
      .map((relation: RelationToUser): string => {
        return relation.label;
      });

    expect(declaresAKey).toEqual([]);
  });

  test("so the person's record outlives their account: who resolved or archived an exception keeps it", () => {
    const entity: EntityMetadata = dataSource.getMetadata(TelemetryException);

    // Each was ON DELETE CASCADE: the exception went with the account.
    for (const column of [
      "markedAsResolvedByUserId",
      "markedAsArchivedByUserId",
    ]) {
      expect({
        column,
        keys: entity.foreignKeys
          .filter((foreignKey: ForeignKeyMetadata): boolean => {
            return foreignKey.columnNames.includes(column);
          })
          .map((foreignKey: ForeignKeyMetadata): string => {
            return foreignKey.name;
          }),
      }).toEqual({ column, keys: [] });
    }
  });
});

describe("the other relations to User that keep no key", () => {
  test("are the person on each feed's item, and the people on an exception's activity - nothing else", () => {
    const unkeyed: Array<RelationToUser> = relationsToUser().filter(
      (relation: RelationToUser): boolean => {
        return (
          relation.relation.createForeignKeyConstraints === false &&
          !UserAttribution.isColumn(relation.column)
        );
      },
    );

    const labelsOf: (relations: Array<RelationToUser>) => Array<string> = (
      relations: Array<RelationToUser>,
    ): Array<string> => {
      return relations
        .map((relation: RelationToUser): string => {
          return relation.label;
        })
        .sort();
    };

    const feeds: Array<RelationToUser> = unkeyed.filter(
      (relation: RelationToUser): boolean => {
        return isEventFeed(relation.entity);
      },
    );

    expect(feeds.length).toBe(27);
    expect(
      labelsOf(feeds).filter((label: string): boolean => {
        return !label.endsWith(".userId");
      }),
    ).toEqual([]);
    expect(labelsOf(feeds)).toEqual(
      expect.arrayContaining([
        "AlertFeed.userId",
        "IncidentFeed.userId",
        "MonitorFeed.userId",
        "ScheduledMaintenanceFeed.userId",
      ]),
    );

    expect(
      labelsOf(
        unkeyed.filter((relation: RelationToUser): boolean => {
          return !isEventFeed(relation.entity);
        }),
      ),
    ).toEqual([...HISTORY_OF_A_PERSON].sort());
  });

  test("every feed's item keeps none, a feed added later too", () => {
    const keyed: Array<string> = relationsToUser()
      .filter((relation: RelationToUser): boolean => {
        return (
          isEventFeed(relation.entity) &&
          relation.relation.createForeignKeyConstraints !== false
        );
      })
      .map((relation: RelationToUser): string => {
        return relation.label;
      });

    expect(keyed).toEqual([]);
  });

  test("an exception's activity keeps the person and the assignee it names", () => {
    const entity: EntityMetadata = dataSource.getMetadata(
      TelemetryExceptionActivity,
    );

    expect(
      entity.foreignKeys
        .filter((foreignKey: ForeignKeyMetadata): boolean => {
          return isUser(foreignKey.referencedEntityMetadata);
        })
        .map((foreignKey: ForeignKeyMetadata): string => {
          return foreignKey.columnNames.join(",");
        }),
    ).toEqual([]);
  });
});

describe("every key to User that stays", () => {
  test("deletes the rows that name the person, or clears the column: none stops an account's delete", () => {
    const blocking: Array<string> = keysToUser()
      .filter((key: KeyToUser): boolean => {
        return (
          key.foreignKey.onDelete !== "CASCADE" &&
          key.foreignKey.onDelete !== "SET NULL"
        );
      })
      .map((key: KeyToUser): string => {
        return `${key.label}: ${key.foreignKey.onDelete}`;
      });

    expect(blocking).toEqual([]);
  });

  test("has an index that leads with its column, which the key's statement reads", () => {
    const keys: Array<KeyToUser> = keysToUser();

    // A person's memberships, notification rules, on-call logs and more.
    expect(keys.length).toBeGreaterThan(80);

    const unindexed: Array<string> = keys
      .filter((key: KeyToUser): boolean => {
        return !hasIndexLeadingWith(key.entity, key.column);
      })
      .map((key: KeyToUser): string => {
        return key.label;
      });

    expect(unindexed).toEqual([]);
  });

  test("the check takes an index whole or partial on the column being set, leading with the column - no other", () => {
    const columnOf: (databaseName: string) => ColumnMetadata = (
      databaseName: string,
    ): ColumnMetadata => {
      return { databaseName } as ColumnMetadata;
    };

    const tableWith: (index: {
      columns: Array<string>;
      where?: string | undefined;
    }) => EntityMetadata = (index: {
      columns: Array<string>;
      where?: string | undefined;
    }): EntityMetadata => {
      return {
        indices: [
          {
            columns: index.columns.map(columnOf),
            where: index.where,
          } as IndexMetadata,
        ],
        uniques: [],
        primaryColumns: [columnOf("_id")],
      } as unknown as EntityMetadata;
    };

    expect(
      hasIndexLeadingWith(tableWith({ columns: ["userId"] }), "userId"),
    ).toBe(true);
    expect(
      hasIndexLeadingWith(
        tableWith({ columns: ["userId"], where: '"userId" IS NOT NULL' }),
        "userId",
      ),
    ).toBe(true);
    expect(
      hasIndexLeadingWith(
        tableWith({ columns: ["userId", "createdAt"] }),
        "userId",
      ),
    ).toBe(true);
    // The key's statement implies no other predicate.
    expect(
      hasIndexLeadingWith(
        tableWith({ columns: ["userId"], where: '"isResolved" = false' }),
        "userId",
      ),
    ).toBe(false);
    // Nor can it read an index that leads with another column.
    expect(
      hasIndexLeadingWith(
        tableWith({ columns: ["projectId", "userId"] }),
        "userId",
      ),
    ).toBe(false);
  });

  test("an exception assigned to someone whose account goes stays, assigned to no one", () => {
    const entity: EntityMetadata = dataSource.getMetadata(TelemetryException);

    const keys: Array<ForeignKeyMetadata> = entity.foreignKeys.filter(
      (foreignKey: ForeignKeyMetadata): boolean => {
        return foreignKey.columnNames.join(",") === "assignToUserId";
      },
    );

    expect(
      keys.map((foreignKey: ForeignKeyMetadata) => {
        return { name: foreignKey.name, onDelete: foreignKey.onDelete };
      }),
    ).toEqual([
      { name: "FK_f7ec3f51dae2b4963cfb8fe5c46", onDelete: "SET NULL" },
    ]);
  });
});
