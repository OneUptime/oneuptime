import {
  DropWhoDidItKeysToUser1809189200000,
  WHO_DID_IT_KEYS,
  WHO_DID_IT_KEYS_THAT_CASCADED,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189200000-DropWhoDidItKeysToUser";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import { DataSource, DefaultNamingStrategy, QueryRunner } from "typeorm";

/*
 * WHAT DELETING AN ACCOUNT DOES, ON POSTGRES, AFTER THE MIGRATIONS OF #12212.
 *
 * Deleting an account runs, for each foreign key to "User", the key's own
 * statement - delete the rows that name the person, or clear the column -
 * and with no index that leads with the column, that statement reads its
 * whole table, inside the DELETE. Which statements run, and what each
 * reads, only a database answers, so each part runs its migration on
 * copies of the tables it changes, as the migrations before it made them:
 *
 *   - DropWhoDidItKeysToUser: the keys of the columns that say who did
 *     something go, a statement per table, and the keys that stay stay;
 *     the account's delete then runs the kept keys' statements alone, and
 *     the records keep naming the person - the exceptions they resolved
 *     too, which their delete took with it. Run again, or after a stop part
 *     way, or behind a reader of "User", it finishes what is left. down()
 *     puts the keys back, clearing first a column that names an account
 *     deleted since.
 *
 * Opt in with RUN_POSTGRES_KEYS_TO_USER_TESTS=true and the normal database
 * credentials; KEYS_TO_USER_TEST_DATABASE_HOST / _PORT / _NAME point it at
 * a database other than the local development one. It needs nothing
 * migrated: each part works in a schema of its own, with a "User" table and
 * the copies, and drops the schema afterwards.
 *
 * Locally, against a throwaway container:
 *
 *   docker run -d --name keys-to-user-pg -e POSTGRES_PASSWORD=password \
 *     -e POSTGRES_DB=oneuptimedb -p 127.0.0.1:55434:5432 postgres:15
 *   RUN_POSTGRES_KEYS_TO_USER_TESTS=true \
 *   KEYS_TO_USER_TEST_DATABASE_HOST=127.0.0.1 \
 *   KEYS_TO_USER_TEST_DATABASE_PORT=55434 \
 *   DATABASE_PASSWORD=password \
 *     npx jest Tests/Server/Infrastructure/Postgres/KeysToUserPostgres.test.ts
 *   docker rm -f -v keys-to-user-pg
 */

// describe.skip's type is the one both branches share.
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_KEYS_TO_USER_TESTS"] === "true"
    ? describe
    : describe.skip;

const LOCK_NOT_AVAILABLE: string = "55P03";

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

function connect(schema: string): DataSource {
  return new DataSource({
    type: "postgres",
    host: process.env["KEYS_TO_USER_TEST_DATABASE_HOST"] || "localhost",
    port: Number(process.env["KEYS_TO_USER_TEST_DATABASE_PORT"] || "5400"),
    username: process.env["DATABASE_USERNAME"] || "postgres",
    password: process.env["DATABASE_PASSWORD"] || "password",
    database:
      process.env["KEYS_TO_USER_TEST_DATABASE_NAME"] ||
      process.env["DATABASE_NAME"] ||
      "oneuptimedb",
    synchronize: false,
    extra: { options: `-c search_path=${schema},public` },
  });
}

function schemaFor(part: string): string {
  return `keys_to_user_${part}_${Date.now().toString(36)}`;
}

// A key to "User", as the catalog has it.
interface KeyRow {
  table: string;
  column: string;
  name: string;
  // confdeltype: "c" CASCADE, "n" SET NULL.
  onDelete: string;
  isValidated: boolean;
}

async function keysToUserIn(
  database: DataSource,
  schema: string,
): Promise<Array<KeyRow>> {
  return await database.query(
    `SELECT cls.relname AS "table", att.attname AS "column", con.conname AS "name",
            con.confdeltype AS "onDelete", con.convalidated AS "isValidated"
       FROM pg_constraint con
       JOIN pg_class cls ON cls.oid = con.conrelid
       JOIN pg_namespace ns ON ns.oid = cls.relnamespace
       JOIN pg_attribute att ON att.attrelid = con.conrelid AND att.attnum = con.conkey[1]
       JOIN pg_class ref ON ref.oid = con.confrelid
      WHERE ns.nspname = $1 AND con.contype = 'f' AND ref.relname = 'User'
      ORDER BY 1, 2, 3`,
    [schema],
  );
}

function labelsOf(keys: Array<KeyRow>): Array<string> {
  return keys.map((key: KeyRow): string => {
    return `${key.table}.${key.column} ${key.name} ${key.onDelete}`;
  });
}

const SCHEMA_CHANGE: RegExp = /^\s*(CREATE|ALTER|DROP|UPDATE|DELETE)\b/i;

// The table a migration's UPDATE or ALTER TABLE changes.
const CHANGED_TABLE: RegExp = /^(?:UPDATE|ALTER TABLE) "([^"]+)"/;

type PostgresClient = {
  query: (...args: Array<unknown>) => Promise<unknown>;
};

/*
 * A migration, as SchemaMigrationRunner runs one with transaction = false:
 * on a connection of its own, in no transaction, with `lockTimeoutInMs` if
 * given. Returns the statements it sent that change something - OnlineDdl's
 * long ones too, which it sends on the connection's client itself.
 *
 * Its statements name its tables as the public schema has them; here they
 * are this schema's: "public". becomes the schema, and with `onlyTables` a
 * statement on a table this schema has no copy of is passed over.
 */
async function runMigration(
  database: DataSource,
  schema: string,
  migrate: (runner: QueryRunner) => Promise<void>,
  options?: { lockTimeoutInMs?: number; onlyTables?: Array<string> },
): Promise<Array<string>> {
  const runner: QueryRunner = database.createQueryRunner();
  const changes: Array<string> = [];

  try {
    if (options?.lockTimeoutInMs) {
      await runner.query(`SET lock_timeout = ${options.lockTimeoutInMs}`);
    }

    // Every statement reaches the database through the client.
    const connect: QueryRunner["connect"] = runner.connect.bind(runner);

    runner.connect = (async (): Promise<unknown> => {
      const client: PostgresClient = (await connect()) as PostgresClient;

      return new Proxy(client, {
        get: (target: PostgresClient, property: string | symbol): unknown => {
          if (property !== "query") {
            const value: unknown = Reflect.get(target, property);

            return typeof value === "function" ? value.bind(target) : value;
          }

          return (...args: Array<unknown>): Promise<unknown> => {
            const text: unknown =
              typeof args[0] === "string"
                ? args[0]
                : (args[0] as { text?: unknown } | undefined)?.text;

            if (typeof text === "string" && SCHEMA_CHANGE.test(text)) {
              changes.push(text);
            }

            return target.query(...args);
          };
        },
      });
    }) as QueryRunner["connect"];

    const query: QueryRunner["query"] = runner.query.bind(runner);

    runner.query = (async (
      statement: string,
      parameters?: Array<unknown>,
    ): Promise<unknown> => {
      const local: string = statement.replace(/"public"\./g, `"${schema}".`);

      if (options?.onlyTables) {
        const table: string | undefined = CHANGED_TABLE.exec(local)?.[1];

        if (table && !options.onlyTables.includes(table)) {
          return [];
        }
      }

      return await query(local, parameters);
    }) as QueryRunner["query"];

    await migrate(runner);
  } finally {
    // The pool's next user of this connection waits as long as it did.
    if (options?.lockTimeoutInMs) {
      await runner.query(`RESET lock_timeout`);
    }

    await runner.release();
  }

  return changes;
}

async function createUserTable(
  database: DataSource,
  schema: string,
): Promise<{ alexId: string; samId: string }> {
  await database.query(`CREATE SCHEMA "${schema}"`);
  await database.query(
    `CREATE TABLE "${schema}"."User" ("_id" uuid NOT NULL DEFAULT gen_random_uuid(), "name" character varying, CONSTRAINT "PK_${schema}_user" PRIMARY KEY ("_id"))`,
  );

  const users: Array<{ _id: string; name: string }> = await database.query(
    `INSERT INTO "${schema}"."User" ("name") VALUES ('Alex'), ('Sam') RETURNING "_id", "name"`,
  );

  return {
    alexId: users.find((user: { name: string }): boolean => {
      return user.name === "Alex";
    })!._id,
    samId: users.find((user: { name: string }): boolean => {
      return user.name === "Sam";
    })!._id,
  };
}

/*
 * PART 1 - THE KEYS OF THE COLUMNS THAT SAY WHO DID SOMETHING GO.
 */

// Four tables the migration drops keys from, each with its columns.
const WHO_TABLES: Array<string> = [
  "AlertFeed",
  "Monitor",
  "OnCallDutyPolicyScheduleLayerUser",
  "TelemetryException",
];

// The keys on them that stay: whom a request chose, and a person's own row.
interface KeptKey {
  table: string;
  column: string;
  onDelete: "CASCADE" | "SET NULL";
}

const KEPT_KEYS: Array<KeptKey> = [
  {
    table: "OnCallDutyPolicyScheduleLayerUser",
    column: "userId",
    onDelete: "CASCADE",
  },
  // ON DELETE CASCADE, as the migrations before this one made it.
  {
    table: "TelemetryException",
    column: "assignToUserId",
    onDelete: "CASCADE",
  },
];

function whoDidItColumnsOf(table: string): Array<string> {
  return Object.keys(WHO_DID_IT_KEYS[table]!);
}

function keptColumnsOf(table: string): Array<string> {
  return KEPT_KEYS.filter((key: KeptKey): boolean => {
    return key.table === table;
  }).map((key: KeptKey): string => {
    return key.column;
  });
}

function whoDidItKeyOf(table: string, column: string): KeyRow {
  const name: string = WHO_DID_IT_KEYS[table]![column]!;

  return {
    table,
    column,
    name,
    onDelete: WHO_DID_IT_KEYS_THAT_CASCADED.has(name) ? "c" : "n",
    isValidated: true,
  };
}

function keptKeyRows(): Array<KeyRow> {
  return KEPT_KEYS.map((key: KeptKey): KeyRow => {
    return {
      table: key.table,
      column: key.column,
      name: NAMING.foreignKeyName(key.table, [key.column]),
      onDelete: key.onDelete === "CASCADE" ? "c" : "n",
      isValidated: true,
    };
  });
}

function allWhoDidItKeyRows(): Array<KeyRow> {
  return WHO_TABLES.flatMap((table: string): Array<KeyRow> => {
    return whoDidItColumnsOf(table).map((column: string): KeyRow => {
      return whoDidItKeyOf(table, column);
    });
  });
}

function sortedLabels(keys: Array<KeyRow>): Array<string> {
  return labelsOf(
    [...keys].sort((a: KeyRow, b: KeyRow): number => {
      return `${a.table}.${a.column}.${a.name}`.localeCompare(
        `${b.table}.${b.column}.${b.name}`,
      );
    }),
  );
}

describePostgres(
  "DropWhoDidItKeysToUser1809189200000: deleting an account (Postgres)",
  () => {
    const schema: string = schemaFor("who");

    let database: DataSource;
    let alexId: string = "";
    let samId: string = "";

    // A table's keys of who did something, as the migrations made them.
    const giveKeys: (table: string) => Promise<void> = async (
      table: string,
    ): Promise<void> => {
      for (const column of whoDidItColumnsOf(table)) {
        const key: KeyRow = whoDidItKeyOf(table, column);

        await database.query(
          `ALTER TABLE "${schema}"."${table}" ADD CONSTRAINT "${key.name}" FOREIGN KEY ("${column}") REFERENCES "${schema}"."User"("_id") ON DELETE ${key.onDelete === "c" ? "CASCADE" : "SET NULL"} ON UPDATE NO ACTION`,
        );
      }
    };

    const up: (lockTimeoutInMs?: number) => Promise<Array<string>> = async (
      lockTimeoutInMs?: number,
    ): Promise<Array<string>> => {
      return await runMigration(
        database,
        schema,
        (runner: QueryRunner) => {
          return new DropWhoDidItKeysToUser1809189200000().up(runner);
        },
        lockTimeoutInMs ? { lockTimeoutInMs } : undefined,
      );
    };

    // Each row of a table, with the person each of its columns names.
    const rowsOf: (
      table: string,
    ) => Promise<Array<Record<string, string | null>>> = async (
      table: string,
    ): Promise<Array<Record<string, string | null>>> => {
      return await database.query(
        `SELECT * FROM "${schema}"."${table}" ORDER BY "name"`,
      );
    };

    beforeAll(async () => {
      database = connect(schema);
      await database.initialize();

      ({ alexId, samId } = await createUserTable(database, schema));

      for (const table of WHO_TABLES) {
        const columns: Array<string> = [
          ...whoDidItColumnsOf(table),
          ...keptColumnsOf(table),
        ];

        await database.query(
          `CREATE TABLE "${schema}"."${table}" ("_id" uuid NOT NULL DEFAULT gen_random_uuid(), "name" character varying, ${columns
            .map((column: string): string => {
              return `"${column}" uuid`;
            })
            .join(
              ", ",
            )}, CONSTRAINT "PK_${schema}_${table}" PRIMARY KEY ("_id"))`,
        );

        /*
         * Alex did everything on one row, Sam on the other. The exception
         * Alex resolved is assigned to no one: its assignee's key, as the
         * copy has it, deletes an exception with the account.
         */
        for (const [name, userId] of [
          ["by alex", alexId],
          ["by sam", samId],
        ] as Array<[string, string]>) {
          const values: Array<string | null> = columns.map(
            (column: string): string | null => {
              return table === "TelemetryException" &&
                column === "assignToUserId" &&
                name === "by alex"
                ? null
                : userId;
            },
          );

          await database.query(
            `INSERT INTO "${schema}"."${table}" ("name", ${columns
              .map((column: string): string => {
                return `"${column}"`;
              })
              .join(", ")}) VALUES ($1, ${columns
              .map((_column: string, index: number): string => {
                return `$${index + 2}`;
              })
              .join(", ")})`,
            [name, ...values],
          );
        }

        await giveKeys(table);
      }

      for (const key of KEPT_KEYS) {
        await database.query(
          `ALTER TABLE "${schema}"."${key.table}" ADD CONSTRAINT "${NAMING.foreignKeyName(key.table, [key.column])}" FOREIGN KEY ("${key.column}") REFERENCES "${schema}"."User"("_id") ON DELETE ${key.onDelete} ON UPDATE NO ACTION`,
        );
      }
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    test('the tables start as the migrations made them: a key to "User" on every column that says who did something', async () => {
      expect(labelsOf(await keysToUserIn(database, schema))).toEqual(
        sortedLabels([...allWhoDidItKeyRows(), ...keptKeyRows()]),
      );

      // The two that deleted the exception with the person.
      expect(
        (await keysToUserIn(database, schema))
          .filter((key: KeyRow): boolean => {
            return key.onDelete === "c" && key.table === "TelemetryException";
          })
          .map((key: KeyRow): string => {
            return key.column;
          }),
      ).toEqual([
        "assignToUserId",
        "markedAsArchivedByUserId",
        "markedAsResolvedByUserId",
      ]);
    });

    test("up() drops each of them, a statement per table, and leaves the keys that stay", async () => {
      const altered: Array<string> = await up();

      expect(altered).toHaveLength(WHO_TABLES.length);

      for (const statement of altered) {
        expect(statement.match(/ALTER TABLE/g)).toHaveLength(1);
      }

      expect(labelsOf(await keysToUserIn(database, schema))).toEqual(
        sortedLabels(keptKeyRows()),
      );

      // Every row as it was.
      for (const table of WHO_TABLES) {
        expect([table, (await rowsOf(table)).length]).toEqual([table, 2]);
      }

      // "User" keeps the triggers of the kept keys alone: two a key.
      const triggers: Array<{ count: number }> = await database.query(
        `SELECT COUNT(*)::int AS "count" FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace ns ON ns.oid = c.relnamespace WHERE ns.nspname = $1 AND c.relname = 'User' AND t.tgisinternal`,
        [schema],
      );

      expect(triggers[0]!.count).toBe(KEPT_KEYS.length * 2);
    });

    test("up() again changes nothing, and asks no table for its lock", async () => {
      expect(await up()).toEqual([]);
      expect(labelsOf(await keysToUserIn(database, schema))).toEqual(
        sortedLabels(keptKeyRows()),
      );
    });

    test("a run that stopped part way is finished by the next, which alters only the tables left", async () => {
      await giveKeys("AlertFeed");
      await giveKeys("Monitor");

      // The stopped run had altered Monitor.
      await database.query(
        `ALTER TABLE "${schema}"."Monitor" ${whoDidItColumnsOf("Monitor")
          .map((column: string): string => {
            return `DROP CONSTRAINT "${WHO_DID_IT_KEYS["Monitor"]![column]!}"`;
          })
          .join(", ")}`,
      );

      const altered: Array<string> = await up();

      expect(altered).toEqual([
        `ALTER TABLE "AlertFeed" DROP CONSTRAINT IF EXISTS "${WHO_DID_IT_KEYS["AlertFeed"]!["createdByUserId"]!}", DROP CONSTRAINT IF EXISTS "${WHO_DID_IT_KEYS["AlertFeed"]!["userId"]!}"`,
      ]);
      expect(labelsOf(await keysToUserIn(database, schema))).toEqual(
        sortedLabels(keptKeyRows()),
      );
    });

    test("a key is found by its table and its column, whatever it was named", async () => {
      await database.query(
        `ALTER TABLE "${schema}"."Monitor" ADD CONSTRAINT "FK_named_by_hand" FOREIGN KEY ("createdByUserId") REFERENCES "${schema}"."User"("_id") ON DELETE SET NULL`,
      );

      expect(await up()).toEqual([
        'ALTER TABLE "Monitor" DROP CONSTRAINT IF EXISTS "FK_named_by_hand"',
      ]);
      expect(labelsOf(await keysToUserIn(database, schema))).toEqual(
        sortedLabels(keptKeyRows()),
      );
    });

    test('behind a reader of "User", a statement waits only its lock_timeout and leaves its table as it was; the next run drops its keys', async () => {
      await giveKeys("AlertFeed");

      const reader: QueryRunner = database.createQueryRunner();

      await reader.startTransaction();
      // ACCESS SHARE on "User", held until the reader ends.
      await reader.query(`SELECT COUNT(*) FROM "${schema}"."User"`);

      let error: unknown = null;

      try {
        // What SchemaMigrationRunner gives every migration statement, shorter.
        await up(500);
      } catch (err) {
        error = err;
      }

      await reader.rollbackTransaction();
      await reader.release();

      const code: unknown =
        (error as { code?: unknown } | null)?.code ??
        (error as { driverError?: { code?: unknown } } | null)?.driverError
          ?.code;

      expect(code).toBe(LOCK_NOT_AVAILABLE);

      // Its one statement did nothing: both keys are there.
      expect(
        (await keysToUserIn(database, schema))
          .filter((key: KeyRow): boolean => {
            return key.table === "AlertFeed";
          })
          .map((key: KeyRow): string => {
            return key.column;
          }),
      ).toEqual(["createdByUserId", "userId"]);

      // The next try, with nobody reading "User", drops them.
      expect(await up(500)).toHaveLength(1);
      expect(labelsOf(await keysToUserIn(database, schema))).toEqual(
        sortedLabels(keptKeyRows()),
      );
    });

    test("deleting an account runs the kept keys' statements alone; the records keep naming the person, and the exception they resolved stays", async () => {
      const plan: Array<{
        "QUERY PLAN": Array<{
          Triggers?: Array<{ "Constraint Name"?: string; Calls: number }>;
        }>;
      }> = await database.query(
        `EXPLAIN (ANALYZE, FORMAT JSON) DELETE FROM "${schema}"."User" WHERE "_id" = $1`,
        [alexId],
      );

      const constraints: Array<string> = [
        ...new Set(
          (plan[0]!["QUERY PLAN"][0]!.Triggers || []).map(
            (trigger: { "Constraint Name"?: string }): string => {
              return trigger["Constraint Name"] || "";
            },
          ),
        ),
      ].sort();

      expect(constraints).toEqual(
        keptKeyRows()
          .map((key: KeyRow): string => {
            return key.name;
          })
          .sort(),
      );

      // Every column that said Alex did something still says so.
      for (const table of ["AlertFeed", "Monitor", "TelemetryException"]) {
        const byAlex: Record<string, string | null> | undefined = (
          await rowsOf(table)
        ).find((row: Record<string, string | null>): boolean => {
          return row["name"] === "by alex";
        });

        expect({ table, kept: Boolean(byAlex) }).toEqual({ table, kept: true });

        for (const column of whoDidItColumnsOf(table)) {
          expect({ table, column, names: byAlex![column] }).toEqual({
            table,
            column,
            names: alexId,
          });
        }
      }

      // Alex's own place on a layer goes with Alex: its key stays.
      expect(
        (await rowsOf("OnCallDutyPolicyScheduleLayerUser")).map(
          (row: Record<string, string | null>): string | null => {
            return row["name"]!;
          },
        ),
      ).toEqual(["by sam"]);
    });

    test("down() puts every key back as it was, clearing first a column that names an account deleted since", async () => {
      const statements: Array<string> = await runMigration(
        database,
        schema,
        (runner: QueryRunner) => {
          return new DropWhoDidItKeysToUser1809189200000().down(runner);
        },
        { onlyTables: WHO_TABLES },
      );

      // An UPDATE and an ADD a key, on these tables alone.
      expect(statements).toHaveLength(allWhoDidItKeyRows().length * 2);

      expect(labelsOf(await keysToUserIn(database, schema))).toEqual(
        sortedLabels([...allWhoDidItKeyRows(), ...keptKeyRows()]),
      );

      for (const table of ["AlertFeed", "Monitor", "TelemetryException"]) {
        const rows: Array<Record<string, string | null>> = await rowsOf(table);

        for (const column of whoDidItColumnsOf(table)) {
          expect({
            table,
            column,
            names: rows.map((row: Record<string, string | null>) => {
              return row[column];
            }),
          }).toEqual({
            table,
            column,
            // "by alex", then "by sam".
            names: [null, samId],
          });
        }
      }
    });
  },
);
