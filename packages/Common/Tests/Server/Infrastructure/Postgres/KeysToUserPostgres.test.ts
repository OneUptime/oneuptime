import {
  DropWhoDidItKeysToUser1809189200000,
  WHO_DID_IT_KEYS,
  WHO_DID_IT_KEYS_THAT_CASCADED,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189200000-DropWhoDidItKeysToUser";
import { KeepExceptionsOfADeletedAssignee1809189210000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189210000-KeepExceptionsOfADeletedAssignee";
import { IndexEveryKeyToUser1809189220000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189220000-IndexEveryKeyToUser";
import { JSONObject } from "../../../../Types/JSON";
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
 *     deleted since;
 *   - KeepExceptionsOfADeletedAssignee: deleting an account deleted the
 *     exceptions assigned to it; now the key clears the assignee, by an
 *     index;
 *   - IndexEveryKeyToUser: each of the other keys' statements read its
 *     whole table; now each reads its index, partial or whole.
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

// A schema's indexes, by name: valid or not, and what they say.
async function indexesIn(
  database: DataSource,
  schema: string,
): Promise<
  Array<{ name: string; isValid: boolean; definition: string; oid: number }>
> {
  return await database.query(
    `SELECT c.relname AS "name", x.indisvalid AS "isValid",
            pg_get_indexdef(x.indexrelid) AS "definition", x.indexrelid::int AS "oid"
       FROM pg_index x
       JOIN pg_class c ON c.oid = x.indexrelid
       JOIN pg_namespace ns ON ns.oid = c.relnamespace
      WHERE ns.nspname = $1 AND NOT x.indisprimary
      ORDER BY 1`,
    [schema],
  );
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

/*
 * The plan of a key's own statement when the person it names is deleted -
 * delete their rows (CASCADE) or clear the column (SET NULL) - generic, as
 * the database plans it, with a scan of the whole table made the last
 * resort: an index it can use, it uses.
 */
async function planOfTheKeysStatement(
  database: DataSource,
  schema: string,
  key: { table: string; column: string; onDelete: string },
): Promise<JSONObject> {
  const statement: string =
    key.onDelete === "CASCADE"
      ? `DELETE FROM ONLY "${schema}"."${key.table}" WHERE $1 OPERATOR(pg_catalog.=) "${key.column}"`
      : `UPDATE ONLY "${schema}"."${key.table}" SET "${key.column}" = NULL WHERE $1 OPERATOR(pg_catalog.=) "${key.column}"`;

  const runner: QueryRunner = database.createQueryRunner();

  try {
    await runner.query("SET plan_cache_mode = force_generic_plan");
    await runner.query("SET enable_seqscan = off");
    await runner.query(`PREPARE key_of_delete(uuid) AS ${statement}`);

    try {
      const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
        await runner.query(
          `EXPLAIN (FORMAT JSON) EXECUTE key_of_delete('00000000-0000-4000-8000-000000000000')`,
        );

      return rows[0]!["QUERY PLAN"][0]!.Plan;
    } finally {
      await runner.query("DEALLOCATE key_of_delete");
    }
  } finally {
    await runner.query("RESET enable_seqscan");
    await runner.query("RESET plan_cache_mode");
    await runner.release();
  }
}

// Every index a plan reads, and whether it reads a table from end to end.
function readsOf(plan: JSONObject): {
  indexes: Array<string>;
  scansATable: boolean;
} {
  const indexes: Array<string> = [];
  let scansATable: boolean = false;

  const visit: (node: JSONObject) => void = (node: JSONObject): void => {
    if (typeof node["Index Name"] === "string") {
      indexes.push(node["Index Name"]);
    }

    if (node["Node Type"] === "Seq Scan") {
      scansATable = true;
    }

    for (const child of (node["Plans"] as Array<JSONObject> | undefined) ||
      []) {
      visit(child);
    }
  };

  visit(plan);

  return { indexes: [...new Set(indexes)].sort(), scansATable };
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

/*
 * PART 2 - AN EXCEPTION ASSIGNED TO SOMEONE WHOSE ACCOUNT GOES STAYS.
 */

const ASSIGNEE_INDEX: string = "IDX_9e063cb026d0fa4d791ab5e160";
const ASSIGNEE_KEY: string = "FK_f7ec3f51dae2b4963cfb8fe5c46";

describePostgres(
  "KeepExceptionsOfADeletedAssignee1809189210000: deleting an assignee's account (Postgres)",
  () => {
    const schema: string = schemaFor("assignee");

    let database: DataSource;
    let alexId: string = "";
    let samId: string = "";

    const up: () => Promise<Array<string>> = async (): Promise<
      Array<string>
    > => {
      return await runMigration(database, schema, (runner: QueryRunner) => {
        return new KeepExceptionsOfADeletedAssignee1809189210000().up(runner);
      });
    };

    const assignees: () => Promise<Array<string | null>> = async (): Promise<
      Array<string | null>
    > => {
      const rows: Array<{ assignToUserId: string | null }> =
        await database.query(
          `SELECT "assignToUserId" FROM "${schema}"."TelemetryException" WHERE "name" LIKE 'assigned%' ORDER BY "name"`,
        );

      return rows.map((row: { assignToUserId: string | null }) => {
        return row.assignToUserId;
      });
    };

    const exceptionCount: () => Promise<number> = async (): Promise<number> => {
      const rows: Array<{ count: number }> = await database.query(
        `SELECT COUNT(*)::int AS "count" FROM "${schema}"."TelemetryException"`,
      );

      return rows[0]!.count;
    };

    beforeAll(async () => {
      database = connect(schema);
      await database.initialize();

      ({ alexId, samId } = await createUserTable(database, schema));

      await database.query(
        `CREATE TABLE "${schema}"."TelemetryException" ("_id" uuid NOT NULL DEFAULT gen_random_uuid(), "name" character varying, "assignToUserId" uuid, CONSTRAINT "PK_${schema}_exception" PRIMARY KEY ("_id"))`,
      );
      // Most exceptions are assigned to no one.
      await database.query(
        `INSERT INTO "${schema}"."TelemetryException" ("name") SELECT 'unassigned ' || g FROM generate_series(1, 500) g`,
      );
      await database.query(
        `INSERT INTO "${schema}"."TelemetryException" ("name", "assignToUserId") VALUES ('assigned 1', $1), ('assigned 2', $1), ('assigned 3', $2)`,
        [alexId, samId],
      );
      // As the migrations made it: the exception goes with its assignee.
      await database.query(
        `ALTER TABLE "${schema}"."TelemetryException" ADD CONSTRAINT "${ASSIGNEE_KEY}" FOREIGN KEY ("assignToUserId") REFERENCES "${schema}"."User"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
      );
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    test("before it, deleting the account deleted every exception still assigned to them, reading every exception to find them", async () => {
      const plan: JSONObject = await planOfTheKeysStatement(database, schema, {
        table: "TelemetryException",
        column: "assignToUserId",
        onDelete: "CASCADE",
      });

      expect(readsOf(plan)).toEqual({ indexes: [], scansATable: true });

      const runner: QueryRunner = database.createQueryRunner();
      let left: number = 0;

      try {
        await runner.startTransaction();
        await runner.query(`DELETE FROM "${schema}"."User" WHERE "_id" = $1`, [
          alexId,
        ]);

        const rows: Array<{ count: number }> = await runner.query(
          `SELECT COUNT(*)::int AS "count" FROM "${schema}"."TelemetryException"`,
        );

        left = rows[0]!.count;
      } finally {
        await runner.rollbackTransaction();
        await runner.release();
      }

      expect(left).toBe(503 - 2);
      expect(await exceptionCount()).toBe(503);
    });

    test("up() builds the index online, then swaps the key in one statement for one that clears the assignee, and validates it", async () => {
      expect(await up()).toEqual([
        `CREATE INDEX CONCURRENTLY IF NOT EXISTS "${ASSIGNEE_INDEX}" ON "TelemetryException" ("assignToUserId") WHERE "assignToUserId" IS NOT NULL`,
        `ALTER TABLE "TelemetryException" DROP CONSTRAINT IF EXISTS "${ASSIGNEE_KEY}", ADD CONSTRAINT "${ASSIGNEE_KEY}" FOREIGN KEY ("assignToUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION NOT VALID`,
        `ALTER TABLE "TelemetryException" VALIDATE CONSTRAINT "${ASSIGNEE_KEY}"`,
      ]);

      expect(
        (await indexesIn(database, schema)).map(
          (index: { name: string; isValid: boolean; definition: string }) => {
            return { name: index.name, isValid: index.isValid };
          },
        ),
      ).toEqual([{ name: ASSIGNEE_INDEX, isValid: true }]);
      expect((await indexesIn(database, schema))[0]!.definition).toContain(
        'WHERE ("assignToUserId" IS NOT NULL)',
      );

      expect(await keysToUserIn(database, schema)).toEqual([
        {
          table: "TelemetryException",
          column: "assignToUserId",
          name: ASSIGNEE_KEY,
          onDelete: "n",
          isValidated: true,
        },
      ]);
    });

    test("the key's statement - clear the column where it names the person - reads the index, generic as it is planned", async () => {
      const plan: JSONObject = await planOfTheKeysStatement(database, schema, {
        table: "TelemetryException",
        column: "assignToUserId",
        onDelete: "SET NULL",
      });

      expect(readsOf(plan)).toEqual({
        indexes: [ASSIGNEE_INDEX],
        scansATable: false,
      });
    });

    test("deleting the account leaves the exceptions assigned to them, assigned to no one", async () => {
      await database.query(`DELETE FROM "${schema}"."User" WHERE "_id" = $1`, [
        alexId,
      ]);

      expect(await exceptionCount()).toBe(503);
      expect(await assignees()).toEqual([null, null, samId]);
    });

    test("up() again changes nothing: the index and the key stay as they are", async () => {
      const before: Array<{ oid: number }> = await indexesIn(database, schema);
      const keyBefore: Array<{ oid: number }> = await database.query(
        `SELECT oid::int AS "oid" FROM pg_constraint WHERE conname = $1 AND connamespace = $2::regnamespace`,
        [ASSIGNEE_KEY, schema],
      );

      expect(await up()).toEqual([]);

      expect(await indexesIn(database, schema)).toEqual(before);
      expect(
        await database.query(
          `SELECT oid::int AS "oid" FROM pg_constraint WHERE conname = $1 AND connamespace = $2::regnamespace`,
          [ASSIGNEE_KEY, schema],
        ),
      ).toEqual(keyBefore);
    });

    test("down() puts the key back as it was, and drops the index", async () => {
      expect(
        await runMigration(database, schema, (runner: QueryRunner) => {
          return new KeepExceptionsOfADeletedAssignee1809189210000().down(
            runner,
          );
        }),
      ).toHaveLength(3);

      expect(await keysToUserIn(database, schema)).toEqual([
        {
          table: "TelemetryException",
          column: "assignToUserId",
          name: ASSIGNEE_KEY,
          onDelete: "c",
          isValidated: true,
        },
      ]);
      expect(await indexesIn(database, schema)).toEqual([]);
    });
  },
);

/*
 * PART 3 - EVERY OTHER KEY TO "USER" READS AN INDEX.
 */

interface IndexedKey {
  table: string;
  column: string;
  onDelete: "CASCADE" | "SET NULL";
  index: string;
  isPartial: boolean;
}

// As IndexEveryKeyToUserMigration.test.ts holds the models to them.
const INDEXED_KEYS: Array<IndexedKey> = [
  {
    table: "CloudTagFinding",
    column: "creatorUserId",
    onDelete: "SET NULL",
    index: "IDX_79a0337bf4097b5b647f8a154d",
    isPartial: true,
  },
  {
    table: "ProjectUserPreference",
    column: "userId",
    onDelete: "CASCADE",
    index: "IDX_3335556d45bbe706e099eff0a8",
    isPartial: false,
  },
  {
    table: "OnCallDutyPolicySchedule",
    column: "nextUserIdOnRoster",
    onDelete: "SET NULL",
    index: "IDX_ac12afe42b9c09f68f6c050d50",
    isPartial: true,
  },
  {
    table: "OnCallDutyPolicySchedule",
    column: "currentUserIdOnRoster",
    onDelete: "SET NULL",
    index: "IDX_8a269077a22900f2513513b104",
    isPartial: true,
  },
  {
    table: "EmailVerificationToken",
    column: "userId",
    onDelete: "CASCADE",
    index: "IDX_0b65c7ffb685f6ed78aac195b1",
    isPartial: false,
  },
  {
    table: "OnCallDutyPolicyEscalationRuleUser",
    column: "userId",
    onDelete: "CASCADE",
    index: "IDX_15556d427842091edc8a3cac17",
    isPartial: true,
  },
  {
    table: "OnCallDutyPolicyScheduleLayerUser",
    column: "userId",
    onDelete: "CASCADE",
    index: "IDX_416e830c88f2ecfa149f4cd51c",
    isPartial: false,
  },
  {
    table: "IncomingCallPolicyEscalationRule",
    column: "userId",
    onDelete: "CASCADE",
    index: "IDX_7f848973ef06bdaf34a4b641cf",
    isPartial: true,
  },
  {
    table: "GuidedSetupRun",
    column: "userId",
    onDelete: "CASCADE",
    index: "IDX_0f488ad75e21cac7ed0d3eabaa",
    isPartial: false,
  },
  {
    table: "RunnerOwnerUser",
    column: "userId",
    onDelete: "CASCADE",
    index: "IDX_13a6a4b7a9eff714c666b58c27",
    isPartial: false,
  },
  {
    table: "TeamOwnerUser",
    column: "userId",
    onDelete: "CASCADE",
    index: "IDX_eedf75f4b2ae940c36f996b2bb",
    isPartial: false,
  },
  {
    table: "OnCallDutyPolicyUserOverride",
    column: "overrideUserId",
    onDelete: "CASCADE",
    index: "IDX_4b3f696aaaf327b245ebeb3d14",
    isPartial: false,
  },
  {
    table: "OnCallDutyPolicyUserOverride",
    column: "routeAlertsToUserId",
    onDelete: "CASCADE",
    index: "IDX_dfce6c7a5f93b60359fb56a5f7",
    isPartial: true,
  },
];

const INDEXED_TABLES: Array<string> = [
  ...new Set(
    INDEXED_KEYS.map((key: IndexedKey): string => {
      return key.table;
    }),
  ),
];

function indexedKeysOf(table: string): Array<IndexedKey> {
  return INDEXED_KEYS.filter((key: IndexedKey): boolean => {
    return key.table === table;
  });
}

describePostgres(
  "IndexEveryKeyToUser1809189220000: the kept keys' statements (Postgres)",
  () => {
    const schema: string = schemaFor("indexed");

    let database: DataSource;
    let alexId: string = "";
    let samId: string = "";

    const up: () => Promise<Array<string>> = async (): Promise<
      Array<string>
    > => {
      return await runMigration(database, schema, (runner: QueryRunner) => {
        return new IndexEveryKeyToUser1809189220000().up(runner);
      });
    };

    beforeAll(async () => {
      database = connect(schema);
      await database.initialize();

      ({ alexId, samId } = await createUserTable(database, schema));

      for (const table of INDEXED_TABLES) {
        const keys: Array<IndexedKey> = indexedKeysOf(table);

        await database.query(
          `CREATE TABLE "${schema}"."${table}" ("_id" uuid NOT NULL DEFAULT gen_random_uuid(), "name" character varying, ${keys
            .map((key: IndexedKey): string => {
              return `"${key.column}" uuid`;
            })
            .join(
              ", ",
            )}, CONSTRAINT "PK_${schema}_${table}" PRIMARY KEY ("_id"))`,
        );

        // Alex's row, Sam's, and - where a row may name no one - nobody's.
        for (const [name, userId] of [
          ["of alex", alexId],
          ["of sam", samId],
          ["of nobody", null],
        ] as Array<[string, string | null]>) {
          await database.query(
            `INSERT INTO "${schema}"."${table}" ("name", ${keys
              .map((key: IndexedKey): string => {
                return `"${key.column}"`;
              })
              .join(", ")}) VALUES ($1, ${keys
              .map((): string => {
                return "$2";
              })
              .join(", ")})`,
            [name, userId],
          );
        }

        for (const key of keys) {
          await database.query(
            `ALTER TABLE "${schema}"."${table}" ADD CONSTRAINT "${NAMING.foreignKeyName(table, [key.column])}" FOREIGN KEY ("${key.column}") REFERENCES "${schema}"."User"("_id") ON DELETE ${key.onDelete} ON UPDATE NO ACTION`,
          );
        }
      }
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    test("before it, each key's statement reads its whole table", async () => {
      for (const key of INDEXED_KEYS) {
        expect({
          key: `${key.table}.${key.column}`,
          reads: readsOf(await planOfTheKeysStatement(database, schema, key)),
        }).toEqual({
          key: `${key.table}.${key.column}`,
          reads: { indexes: [], scansATable: true },
        });
      }
    });

    test("up() builds each index online, valid, partial where a row may name no one", async () => {
      expect(await up()).toEqual(
        INDEXED_KEYS.map((key: IndexedKey): string => {
          return key.isPartial
            ? `CREATE INDEX CONCURRENTLY IF NOT EXISTS "${key.index}" ON "${key.table}" ("${key.column}") WHERE "${key.column}" IS NOT NULL`
            : `CREATE INDEX CONCURRENTLY IF NOT EXISTS "${key.index}" ON "${key.table}" ("${key.column}")`;
        }),
      );

      const indexes: Array<{
        name: string;
        isValid: boolean;
        definition: string;
      }> = await indexesIn(database, schema);

      expect(
        indexes.map((index: { name: string; isValid: boolean }) => {
          return { name: index.name, isValid: index.isValid };
        }),
      ).toEqual(
        INDEXED_KEYS.map((key: IndexedKey) => {
          return { name: key.index, isValid: true };
        }).sort((a: { name: string }, b: { name: string }): number => {
          return a.name.localeCompare(b.name);
        }),
      );

      for (const key of INDEXED_KEYS) {
        const definition: string = indexes.find(
          (index: { name: string }): boolean => {
            return index.name === key.index;
          },
        )!.definition;

        expect({ index: key.index, definition }).toEqual({
          index: key.index,
          definition: key.isPartial
            ? `CREATE INDEX "${key.index}" ON ${schema}."${key.table}" USING btree ("${key.column}") WHERE ("${key.column}" IS NOT NULL)`
            : `CREATE INDEX "${key.index}" ON ${schema}."${key.table}" USING btree ("${key.column}")`,
        });
      }
    });

    test("each key's statement - delete the person's rows, or clear the column - reads its index now, generic as it is planned", async () => {
      for (const key of INDEXED_KEYS) {
        expect({
          key: `${key.table}.${key.column}`,
          reads: readsOf(await planOfTheKeysStatement(database, schema, key)),
        }).toEqual({
          key: `${key.table}.${key.column}`,
          reads: { indexes: [key.index], scansATable: false },
        });
      }
    });

    test("deleting an account deletes the rows that are the person's own, and clears the columns that name them", async () => {
      await database.query(`DELETE FROM "${schema}"."User" WHERE "_id" = $1`, [
        alexId,
      ]);

      for (const table of INDEXED_TABLES) {
        const keys: Array<IndexedKey> = indexedKeysOf(table);
        const rows: Array<Record<string, string | null>> = await database.query(
          `SELECT * FROM "${schema}"."${table}" ORDER BY "name"`,
        );

        const deletes: boolean = keys.some((key: IndexedKey): boolean => {
          return key.onDelete === "CASCADE";
        });

        expect({
          table,
          rows: rows.map((row: Record<string, string | null>) => {
            return [
              row["name"],
              ...keys.map((key: IndexedKey): string | null => {
                return row[key.column] ?? null;
              }),
            ];
          }),
        }).toEqual({
          table,
          rows: [
            ...(deletes
              ? []
              : [
                  [
                    "of alex",
                    ...keys.map((): null => {
                      return null;
                    }),
                  ],
                ]),
            [
              "of nobody",
              ...keys.map((): null => {
                return null;
              }),
            ],
            ["of sam", ...new Array<string>(keys.length).fill(samId)],
          ],
        });
      }
    });

    test("up() again builds nothing", async () => {
      const before: Array<{ oid: number }> = await indexesIn(database, schema);

      expect(await up()).toEqual([]);
      expect(await indexesIn(database, schema)).toEqual(before);
    });

    test("down() drops each, last first", async () => {
      expect(
        await runMigration(database, schema, (runner: QueryRunner) => {
          return new IndexEveryKeyToUser1809189220000().down(runner);
        }),
      ).toEqual(
        [...INDEXED_KEYS].reverse().map((key: IndexedKey): string => {
          return `DROP INDEX "${schema}"."${key.index}"`;
        }),
      );
      expect(await indexesIn(database, schema)).toEqual([]);
    });
  },
);
