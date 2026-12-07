import OnlineDdl, {
  OnlineDdlLimits,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import SchemaMigrationRunnerLock, {
  SCHEMA_MIGRATION_ADVISORY_LOCK_CLASS_ID,
  SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
  SCHEMA_MIGRATION_ADVISORY_LOCK_OBJ_ID,
  SchemaMigrationRunnerLockPolicy,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrationRunnerLock";
import SchemaMigrationRunner, {
  SchemaMigrationLockPolicy,
  SchemaMigrationLockTimeoutError,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrationRunner";
import {
  PostgresAdvisoryLockOptions,
  withPostgresAdvisoryLock,
} from "../../../../Server/Utils/Database/PostgresAdvisoryLock";
import logger, { OPERATOR_NOTICE } from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Client } from "pg";
import {
  DataSource,
  DataSourceOptions,
  MigrationInterface,
  QueryRunner,
} from "typeorm";

/*
 * Schema migrations against a busy table, on a real Postgres.
 *
 * What happened in 14.0.13: the migrate Job's ALTER TABLE "Monitor" needed
 * ACCESS EXCLUSIVE, a transaction already held "Monitor", and the ALTER
 * waited - with no lock_timeout - at the head of the table's lock queue.
 * Every query on "Monitor" that arrived after it queued behind it and failed
 * on its own 3 s lock_timeout, for as long as the ALTER waited.
 *
 * Here a session holds a table open in a transaction, as that one did, while
 * an "app" connection (the runtime pool's lock_timeout) reads the table in a
 * loop, and the migrations run through SchemaMigrationRunner:
 *
 *  - unbounded (lock wait 0, the old migration path) the app's reads fail for
 *    as long as the holder lives - the incident, reproduced;
 *  - bounded, the migration gives up first, rolls back and steps aside, the
 *    reads go on (slowed, never failed), and the migration is applied once
 *    the holder is gone;
 *  - a holder that never goes away fails the run after the retry window,
 *    with nothing applied and nothing recorded;
 *  - `SET lock_timeout = DEFAULT` inside a migration keeps the bound;
 *  - OnlineDdl builds an index and validates a foreign key while writes run
 *    beside them, and both run again harmlessly.
 *
 * Opt in with RUN_POSTGRES_SCHEMA_MIGRATION_LOCK_TESTS=true:
 *
 *   RUN_POSTGRES_SCHEMA_MIGRATION_LOCK_TESTS=true \
 *   SCHEMA_MIGRATION_LOCK_TEST_DATABASE_HOST=127.0.0.1 \
 *   SCHEMA_MIGRATION_LOCK_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Infrastructure/Postgres/SchemaMigrationLockRetryPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Everything it
 * creates lives in a uniquely named schema that is dropped afterwards; it
 * needs no migrated tables.
 *
 * The last part holds the data migrations' lock as the data and startup
 * migrations take it (withPostgresAdvisoryLock, #13032).
 */
// describe.skip's type is the one both branches share.
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SCHEMA_MIGRATION_LOCK_TESTS"] === "true"
    ? describe
    : describe.skip;

const CONNECTION: {
  host: string;
  port: number;
  user: string;
  password: string;
  database: string;
} = {
  host: process.env["SCHEMA_MIGRATION_LOCK_TEST_DATABASE_HOST"] || "localhost",
  port: Number(
    process.env["SCHEMA_MIGRATION_LOCK_TEST_DATABASE_PORT"] || "5400",
  ),
  user: process.env["DATABASE_USERNAME"] || "postgres",
  password: process.env["DATABASE_PASSWORD"] || "password",
  database:
    process.env["SCHEMA_MIGRATION_LOCK_TEST_DATABASE_NAME"] ||
    process.env["DATABASE_NAME"] ||
    "oneuptimedb",
};

/* The app pool's lock_timeout, scaled down with everything else here. */
const APP_LOCK_TIMEOUT_MS: number = 1000;

/* The migration bound: below the app's, as in production (2 s vs 3 s). */
const POLICY: SchemaMigrationLockPolicy = {
  lockTimeoutInMs: 300,
  retryTimeoutInMs: 30_000,
  firstRetryDelayInMs: 100,
  maxRetryDelayInMs: 400,
};

const ONLINE_LIMITS: OnlineDdlLimits = {
  statementTimeoutInMs: 60_000,
  lockTimeoutInMs: 10_000,
  clientTimeoutMarginInMs: 10_000,
  buildPollIntervalInMs: 100,
};

/*
 * Migrations are classes TypeORM instantiates; these build them around the
 * test schema's tables.
 */
type MigrationClass = new () => MigrationInterface;

function migration(
  name: string,
  up: (queryRunner: QueryRunner) => Promise<void>,
  options: { transaction?: boolean } = {},
): MigrationClass {
  return class implements MigrationInterface {
    public name: string = name;
    // Optional on MigrationInterface, so it is set only when given.
    public transaction?: boolean;
    public constructor() {
      if (options.transaction !== undefined) {
        this.transaction = options.transaction;
      }
    }
    public async up(queryRunner: QueryRunner): Promise<void> {
      await up(queryRunner);
    }
    public async down(): Promise<void> {
      return undefined;
    }
  } as MigrationClass;
}

/* Resolves once `condition` holds; fails the test if it does not in time. */
async function until(
  condition: () => boolean | Promise<boolean>,
  timeoutInMs: number = 20_000,
): Promise<void> {
  const startedAt: number = Date.now();
  while (!(await condition())) {
    if (Date.now() - startedAt > timeoutInMs) {
      throw new Error(`Condition not met within ${timeoutInMs} ms`);
    }
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 50);
    });
  }
}

interface Reads {
  stop: () => Promise<void>;
  failures: Array<string>;
  count: () => number;
}

describePostgres("Schema migrations on a busy table, against Postgres", () => {
  const schema: string = `schema_migration_lock_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  let admin: Client;
  let migrationsTable: number = 0;

  function client(extra: Record<string, unknown> = {}): Client {
    return new Client({
      ...CONNECTION,
      options: `-c search_path=${schema}`,
      ...extra,
    });
  }

  /* An app connection reading `table` in a loop until stopped. */
  async function readContinuously(table: string): Promise<Reads> {
    const app: Client = client({ lock_timeout: APP_LOCK_TIMEOUT_MS });
    await app.connect();

    const failures: Array<string> = [];
    let count: number = 0;
    let running: boolean = true;

    const loop: Promise<void> = (async () => {
      while (running) {
        try {
          await app.query(`SELECT count(*) FROM "${table}"`);
          count++;
        } catch (error) {
          failures.push((error as Error).message);
        }
        await new Promise((resolve: (value: unknown) => void) => {
          setTimeout(resolve, 20);
        });
      }
    })();

    return {
      failures,
      count: () => {
        return count;
      },
      stop: async () => {
        running = false;
        await loop;
        await app.end();
      },
    };
  }

  /* Whether an ALTER TABLE on `table` is waiting in its lock queue now. */
  async function isAlterWaitingForLock(table: string): Promise<boolean> {
    const rows: Array<unknown> = (
      await admin.query(
        `SELECT 1 FROM pg_stat_activity
          WHERE datname = current_database() AND wait_event_type = 'Lock'
            AND query LIKE $1`,
        [`ALTER TABLE "${table}"%`],
      )
    ).rows;
    return rows.length > 0;
  }

  /* A session holding `table` (ACCESS SHARE) inside an open transaction. */
  async function holdOpen(table: string): Promise<Client> {
    const holder: Client = client();
    await holder.connect();
    await holder.query("BEGIN");
    await holder.query(`SELECT 1 FROM "${table}" LIMIT 1`);
    return holder;
  }

  function options(migrations: Array<MigrationClass>): DataSourceOptions {
    migrationsTable++;
    return {
      type: "postgres",
      host: CONNECTION.host,
      port: CONNECTION.port,
      username: CONNECTION.user,
      password: CONNECTION.password,
      database: CONNECTION.database,
      schema,
      entities: [],
      synchronize: false,
      migrations,
      migrationsTableName: `migrations_${migrationsTable}`,
      migrationsTransactionMode: "each",
      migrationsRun: true,
      // The app pool's other deadlines, as the migrate Job has them.
      extra: {
        options: `-c search_path=${schema}`,
        statement_timeout: 30_000,
        query_timeout: 35_000,
      },
    } as DataSourceOptions;
  }

  async function applied(table: string): Promise<Array<string>> {
    const rows: Array<{ name: string }> = (
      await admin.query(`SELECT name FROM "${schema}"."${table}" ORDER BY id`)
    ).rows;
    return rows.map((row: { name: string }) => {
      return row.name;
    });
  }

  async function columns(table: string): Promise<Array<string>> {
    const rows: Array<{ column_name: string }> = (
      await admin.query(
        `SELECT column_name FROM information_schema.columns
          WHERE table_schema = $1 AND table_name = $2 ORDER BY ordinal_position`,
        [schema, table],
      )
    ).rows;
    return rows.map((row: { column_name: string }) => {
      return row.column_name;
    });
  }

  beforeAll(async () => {
    admin = new Client(CONNECTION);
    await admin.connect();
    await admin.query(`CREATE SCHEMA "${schema}"`);
  });

  afterAll(async () => {
    if (admin) {
      await admin.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await admin.end();
    }
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }
    await admin.query(`DROP TABLE IF EXISTS "${schema}"."Hot" CASCADE`);
    await admin.query(`DROP TABLE IF EXISTS "${schema}"."Owner" CASCADE`);
    await admin.query(
      `CREATE TABLE "${schema}"."Hot" ("_id" serial PRIMARY KEY, "projectId" uuid, "ownerId" integer)`,
    );
    await admin.query(
      `INSERT INTO "${schema}"."Hot" ("projectId") SELECT gen_random_uuid() FROM generate_series(1, 2000)`,
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const ADD_COLUMN: MigrationClass = migration(
    "AddIsArchivedToHot1799000000001",
    async (queryRunner: QueryRunner) => {
      await queryRunner.query(
        `ALTER TABLE "Hot" ADD "isArchived" boolean NOT NULL DEFAULT false`,
      );
    },
  );

  test("unbounded, as the migrate Job used to run, an ALTER waiting for its lock fails the app's reads for as long as it waits", async () => {
    const holder: Client = await holdOpen("Hot");
    const reads: Reads = await readContinuously("Hot");

    const run: Promise<Array<string>> =
      SchemaMigrationRunner.runPendingMigrations(options([ADD_COLUMN]), {
        ...POLICY,
        lockTimeoutInMs: 0,
      });

    // The ALTER sits in the lock queue behind the holder...
    await until(() => {
      return isAlterWaitingForLock("Hot");
    });
    // ...and the reads that arrive now queue behind the ALTER, and time out.
    await until(() => {
      return reads.failures.length >= 2;
    });
    await holder.query("COMMIT");
    await holder.end();

    await expect(run).resolves.toEqual(["AddIsArchivedToHot1799000000001"]);
    await reads.stop();

    expect(reads.failures[0]).toContain("lock timeout");
  });

  test("a migration waiting for its lock says whose, and once applied how long it took, at LOG_LEVEL=ERROR (#12884)", async () => {
    const said: Array<{ message: string; attributes: unknown }> = [];
    jest
      .spyOn(logger, "info")
      .mockImplementation((message: unknown, attributes?: unknown) => {
        said.push({ message: String(message), attributes: attributes });
      });
    const holder: Client = await holdOpen("Hot");
    const holderPid: number = (
      await holder.query("SELECT pg_backend_pid() AS pid")
    ).rows[0].pid;
    // The app's pool, in production; here a connection of the test's own.
    const observer: DataSource = {
      isInitialized: true,
      query: async (sql: string, parameters?: Array<unknown>) => {
        return (await admin.query(sql, parameters)).rows;
      },
    } as unknown as DataSource;
    const waitingFor: string = `waiting for a lock held by pid ${holderPid} (`;

    const run: Promise<Array<string>> =
      SchemaMigrationRunner.runPendingMigrations(
        options([ADD_COLUMN]),
        { ...POLICY, lockTimeoutInMs: 0 },
        { observer: observer, heartbeatIntervalInMs: 200 },
      );

    await until(() => {
      return said.some((line: { message: string }) => {
        return line.message.includes(waitingFor);
      });
    });
    await holder.query("COMMIT");
    await holder.end();

    await expect(run).resolves.toEqual(["AddIsArchivedToHot1799000000001"]);

    const messages: Array<string> = said.map((line: { message: string }) => {
      return line.message;
    });
    const heartbeat: string = messages.find((message: string) => {
      return message.includes(waitingFor);
    })!;

    expect(messages).toContain(
      "Applying schema migration AddIsArchivedToHot1799000000001 (1 of 1).",
    );
    expect(heartbeat).toMatch(
      /^Still applying schema migration AddIsArchivedToHot1799000000001 \(1 of 1\), \d+(ms|s) so far: waiting for a lock held by pid \d+ \(.*idle in transaction, in a transaction open \d+(ms|s)\)\.$/,
    );
    const applied: RegExp =
      /^Applied schema migration AddIsArchivedToHot1799000000001 \(1 of 1\) in \d+(ms|s)\.$/;
    expect(
      messages.some((message: string) => {
        return applied.test(message);
      }),
    ).toBe(true);
    // Each said at every LOG_LEVEL but OFF.
    for (const line of said) {
      if (line.message.includes("schema migration")) {
        expect(line.attributes).toBe(OPERATOR_NOTICE);
      }
    }
  });

  test("bounded, the migration steps aside: the app's reads never fail, and it is applied once the holder is gone", async () => {
    const warn: Array<string> = [];
    jest.spyOn(logger, "warn").mockImplementation((message: unknown) => {
      warn.push(String(message));
    });
    const rolledBack: () => number = (): number => {
      return warn.filter((message: string) => {
        return message.startsWith(
          "Schema migration AddIsArchivedToHot1799000000001 rolled back: canceling statement due to lock timeout",
        );
      }).length;
    };
    const holder: Client = await holdOpen("Hot");
    const reads: Reads = await readContinuously("Hot");

    const run: Promise<Array<string>> =
      SchemaMigrationRunner.runPendingMigrations(options([ADD_COLUMN]), POLICY);

    // Let go only once it has given up, stepped aside and come back a few times.
    await until(() => {
      return rolledBack() >= 3;
    });
    const migratingWhileHeld: Array<string> = await columns("Hot");
    await holder.query("COMMIT");
    await holder.end();

    await expect(run).resolves.toEqual(["AddIsArchivedToHot1799000000001"]);
    await reads.stop();

    expect(migratingWhileHeld).not.toContain("isArchived");
    expect(await columns("Hot")).toContain("isArchived");
    /*
     * Postgres enforces the reads' own lock_timeout, so none failing means
     * none waited that long for a lock: each was held up by one migration
     * attempt at most - its 300 ms wait.
     */
    expect(reads.failures).toEqual([]);
    expect(reads.count()).toBeGreaterThan(10);
    // It tried, rolled back and tried again.
    expect(rolledBack()).toBeGreaterThanOrEqual(3);
    // And named the transaction it waited for.
    expect(
      warn.some((message: string) => {
        return (
          message.includes("idle in transaction") && message.includes("Hot")
        );
      }),
    ).toBe(true);
  });

  test("a holder that never lets go fails the run after the window, with nothing applied", async () => {
    const holder: Client = await holdOpen("Hot");
    const reads: Reads = await readContinuously("Hot");

    try {
      const name: string = `migrations_${migrationsTable + 1}`;

      await expect(
        SchemaMigrationRunner.runPendingMigrations(options([ADD_COLUMN]), {
          ...POLICY,
          retryTimeoutInMs: 1500,
        }),
      ).rejects.toBeInstanceOf(SchemaMigrationLockTimeoutError);

      expect(await applied(name)).toEqual([]);
      expect(await columns("Hot")).not.toContain("isArchived");
    } finally {
      await holder.query("ROLLBACK");
      await holder.end();
      await reads.stop();
    }

    expect(reads.failures).toEqual([]);
  });

  /*
   * 1798300000000 ends its build with `SET lock_timeout = DEFAULT`. Had the
   * bound been a SET, that would have switched it off for every migration
   * after; as a startup parameter, DEFAULT is the bound.
   */
  test("SET lock_timeout = DEFAULT inside a migration keeps the bound for the ones after it", async () => {
    const seen: Array<string> = [];
    const record: (queryRunner: QueryRunner) => Promise<void> = async (
      queryRunner: QueryRunner,
    ) => {
      seen.push(
        (
          await queryRunner.query(`SELECT current_setting('lock_timeout') AS v`)
        )[0].v,
      );
    };

    await SchemaMigrationRunner.runPendingMigrations(
      options([
        migration("ReadsTheBound1799000000002", record),
        migration(
          "ResetsItsOwnTimeout1799000000003",
          async (queryRunner: QueryRunner) => {
            await queryRunner.query(`SET lock_timeout = 120000`);
            await queryRunner.query(`SET lock_timeout = DEFAULT`);
          },
          { transaction: false },
        ),
        migration("ReadsTheBoundAfter1799000000004", record),
      ]),
      POLICY,
    );

    expect(seen).toEqual(["300ms", "300ms"]);
  });

  describe("OnlineDdl beside writes", () => {
    async function writeContinuously(): Promise<Reads> {
      const app: Client = client({ lock_timeout: APP_LOCK_TIMEOUT_MS });
      await app.connect();
      const failures: Array<string> = [];
      let count: number = 0;
      let running: boolean = true;

      const loop: Promise<void> = (async () => {
        while (running) {
          try {
            await app.query(
              `INSERT INTO "Hot" ("projectId") VALUES (gen_random_uuid())`,
            );
            count++;
          } catch (error) {
            failures.push((error as Error).message);
          }
          await new Promise((resolve: (value: unknown) => void) => {
            setTimeout(resolve, 10);
          });
        }
      })();

      return {
        failures,
        count: () => {
          return count;
        },
        stop: async () => {
          running = false;
          await loop;
          await app.end();
        },
      };
    }

    async function index(
      name: string,
    ): Promise<{ isValid: boolean; definition: string } | undefined> {
      return (
        await admin.query(
          `SELECT x.indisvalid AS "isValid", pg_get_indexdef(x.indexrelid) AS definition
             FROM pg_index x JOIN pg_class c ON c.oid = x.indexrelid
             JOIN pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = $1 AND c.relname = $2`,
          [schema, name],
        )
      ).rows[0];
    }

    const CREATE_INDEX: string = `CREATE INDEX "IDX_hot_project" ON "Hot" ("projectId") `;

    test("builds the index while inserts carry on, through the runner, and does nothing the second time", async () => {
      const writes: Reads = await writeContinuously();
      const AddIndex: MigrationClass = migration(
        "AddHotProjectIndex1799000000005",
        async (queryRunner: QueryRunner) => {
          await OnlineDdl.createIndex(queryRunner, CREATE_INDEX, ONLINE_LIMITS);
        },
        { transaction: false },
      );

      try {
        await expect(
          SchemaMigrationRunner.runPendingMigrations(
            options([AddIndex]),
            POLICY,
          ),
        ).resolves.toEqual(["AddHotProjectIndex1799000000005"]);
      } finally {
        await writes.stop();
      }

      expect(writes.failures).toEqual([]);
      expect(writes.count()).toBeGreaterThan(0);
      expect(await index("IDX_hot_project")).toEqual({
        isValid: true,
        definition: expect.stringMatching(
          /^CREATE INDEX "IDX_hot_project" ON .*"Hot" USING btree \("projectId"\)$/,
        ),
      });

      // Run again (a retry, or a second runner): the valid index stays.
      const runner: Client = client();
      await runner.connect();
      try {
        await OnlineDdl.createIndex(
          {
            isTransactionActive: false,
            query: async (sql: string, parameters?: Array<unknown>) => {
              return (await runner.query(sql, parameters)).rows;
            },
            connect: async () => {
              return runner;
            },
          } as unknown as QueryRunner,
          CREATE_INDEX,
          ONLINE_LIMITS,
        );
      } finally {
        await runner.end();
      }
      expect((await index("IDX_hot_project"))!.isValid).toBe(true);
    });

    test("rebuilds the INVALID index a stopped build left", async () => {
      // A unique build over duplicates fails and leaves an INVALID index.
      await admin.query(
        `INSERT INTO "${schema}"."Hot" ("projectId") VALUES ('00000000-0000-4000-8000-000000000001'), ('00000000-0000-4000-8000-000000000001')`,
      );
      await expect(
        admin.query(
          `CREATE UNIQUE INDEX CONCURRENTLY "IDX_hot_unique" ON "${schema}"."Hot" ("projectId")`,
        ),
      ).rejects.toThrow();
      expect((await index("IDX_hot_unique"))!.isValid).toBe(false);
      await admin.query(
        `DELETE FROM "${schema}"."Hot" WHERE "projectId" = '00000000-0000-4000-8000-000000000001'`,
      );

      await SchemaMigrationRunner.runPendingMigrations(
        options([
          migration(
            "AddHotUniqueIndex1799000000006",
            async (queryRunner: QueryRunner) => {
              await OnlineDdl.createIndex(
                queryRunner,
                `CREATE UNIQUE INDEX "IDX_hot_unique" ON "Hot" ("projectId") `,
                ONLINE_LIMITS,
              );
            },
            { transaction: false },
          ),
        ]),
        POLICY,
      );

      expect((await index("IDX_hot_unique"))!.isValid).toBe(true);
    });

    test("adds a foreign key NOT VALID and validates it while inserts carry on", async () => {
      await admin.query(
        `CREATE TABLE "${schema}"."Owner" ("_id" serial PRIMARY KEY)`,
      );
      await admin.query(
        `INSERT INTO "${schema}"."Owner" SELECT FROM generate_series(1, 10)`,
      );
      await admin.query(`UPDATE "${schema}"."Hot" SET "ownerId" = 1`);
      const writes: Reads = await writeContinuously();

      try {
        await SchemaMigrationRunner.runPendingMigrations(
          options([
            migration(
              "AddHotOwnerForeignKey1799000000007",
              async (queryRunner: QueryRunner) => {
                await OnlineDdl.addForeignKey(
                  queryRunner,
                  `ALTER TABLE "Hot" ADD CONSTRAINT "FK_hot_owner" FOREIGN KEY ("ownerId") REFERENCES "Owner"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
                  ONLINE_LIMITS,
                );
              },
              { transaction: false },
            ),
          ]),
          POLICY,
        );
      } finally {
        await writes.stop();
      }

      expect(writes.failures).toEqual([]);
      const constraint: { validated: boolean; definition: string } = (
        await admin.query(
          `SELECT convalidated AS validated, pg_get_constraintdef(oid) AS definition
             FROM pg_constraint WHERE conname = 'FK_hot_owner'
              AND connamespace = $1::regnamespace`,
          [schema],
        )
      ).rows[0];
      expect(constraint).toEqual({
        validated: true,
        definition: expect.stringMatching(
          /^FOREIGN KEY \("ownerId"\) REFERENCES .*"Owner"\(_id\) ON DELETE SET NULL$/,
        ),
      });
    });

    test("a foreign key existing rows violate is not left behind", async () => {
      await admin.query(
        `CREATE TABLE "${schema}"."Owner" ("_id" serial PRIMARY KEY)`,
      );
      await admin.query(`UPDATE "${schema}"."Hot" SET "ownerId" = 999`);

      await expect(
        SchemaMigrationRunner.runPendingMigrations(
          options([
            migration(
              "AddHotOwnerForeignKey1799000000008",
              async (queryRunner: QueryRunner) => {
                await OnlineDdl.addForeignKey(
                  queryRunner,
                  `ALTER TABLE "Hot" ADD CONSTRAINT "FK_hot_owner_bad" FOREIGN KEY ("ownerId") REFERENCES "Owner"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
                  ONLINE_LIMITS,
                );
              },
              { transaction: false },
            ),
          ]),
          POLICY,
        ),
      ).rejects.toThrow('Rows of "Hot" violate "FK_hot_owner_bad"');

      expect(
        (
          await admin.query(
            `SELECT 1 FROM pg_constraint WHERE conname = 'FK_hot_owner_bad'`,
          )
        ).rows,
      ).toEqual([]);
    });
  });
});

/*
 * Processes that apply the schema migrations when they start take turns at
 * them (#12890), on a real Postgres.
 *
 * Replicas of docker compose, or of the Helm chart with migrate.enabled:
 * false, start together and each apply the migrations. They used to run them
 * at once: both read a migration as pending and ran it, and the one whose
 * CREATE TABLE lost failed ("already exists"; almost no migration says IF NOT
 * EXISTS). Here:
 *
 *  - two runners started together apply each migration once, and neither
 *    fails;
 *  - a runner that finds the lock held waits, names the session holding it,
 *    and once it has the lock finds nothing left to apply;
 *  - the lock outlives the idle_session_timeout the app's connections carry
 *    while the migrations run on their own connection;
 *  - a holder whose session ends - its process crashed - hands it on.
 */
describePostgres(
  "Runners started together take turns at the schema migrations, against Postgres (#12890)",
  () => {
    const schema: string = `schema_migration_turns_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    let admin: Client;
    let install: number = 0;
    let said: Array<string>;

    // For the lock alone: a try every 100 ms, a word every second.
    const LOCK_POLICY: SchemaMigrationRunnerLockPolicy = {
      waitTimeoutInMs: 20_000,
      pollIntervalInMs: 100,
      logIntervalInMs: 1000,
    };

    /* The options of one install: its migrations, recorded in its table. */
    function options(
      migrationsTable: string,
      migrations: Array<MigrationClass>,
      startupOptions: string = "",
    ): DataSourceOptions {
      return {
        type: "postgres",
        host: CONNECTION.host,
        port: CONNECTION.port,
        username: CONNECTION.user,
        password: CONNECTION.password,
        database: CONNECTION.database,
        schema,
        entities: [],
        synchronize: false,
        migrations,
        migrationsTableName: migrationsTable,
        migrationsTransactionMode: "each",
        migrationsRun: true,
        extra: {
          options: `-c search_path=${schema} ${startupOptions}`.trim(),
          statement_timeout: 30_000,
          query_timeout: 35_000,
        },
      } as DataSourceOptions;
    }

    /* A migration creating a table as OneUptime's do: no IF NOT EXISTS. */
    function createTable(table: string, timestamp: number): MigrationClass {
      return migration(
        `Create${table}${timestamp}`,
        async (queryRunner: QueryRunner) => {
          await queryRunner.query(
            `CREATE TABLE "${table}" ("_id" serial PRIMARY KEY)`,
          );
          // Long enough for the other runner to read it as pending.
          await queryRunner.query("SELECT pg_sleep(0.2)");
        },
      );
    }

    async function recorded(migrationsTable: string): Promise<Array<string>> {
      const rows: Array<{ name: string }> = (
        await admin.query(
          `SELECT name FROM "${schema}"."${migrationsTable}" ORDER BY id`,
        )
      ).rows;
      return rows.map((row: { name: string }) => {
        return row.name;
      });
    }

    /* The sessions holding the schema migration lock, as pg_locks lists it. */
    async function lockHolders(): Promise<
      Array<{ pid: number; classid: string; objid: string }>
    > {
      return (
        await admin.query(
          `SELECT pid, classid::bigint::text AS classid, objid::bigint::text AS objid
             FROM pg_locks
            WHERE locktype = 'advisory' AND granted AND objsubid = 1
              AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
              AND classid = $1 AND objid = $2`,
          [
            SCHEMA_MIGRATION_ADVISORY_LOCK_CLASS_ID,
            SCHEMA_MIGRATION_ADVISORY_LOCK_OBJ_ID,
          ],
        )
      ).rows;
    }

    beforeAll(async () => {
      admin = new Client(CONNECTION);
      await admin.connect();
      await admin.query(`CREATE SCHEMA "${schema}"`);
    });

    afterAll(async () => {
      if (admin) {
        await admin.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await admin.end();
      }
    });

    beforeEach(() => {
      install++;
      said = [];
      for (const level of ["debug", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation(() => {
          return undefined as never;
        });
      }
      jest.spyOn(logger, "info").mockImplementation((message: unknown) => {
        said.push(String(message));
        return undefined as never;
      });
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("two runners started together against an empty schema apply each migration once, and neither fails", async () => {
      const migrationsTable: string = `migrations_turns_${install}`;
      const migrations: Array<MigrationClass> = [
        createTable(`First${install}`, 1799100000001),
        createTable(`Second${install}`, 1799100000002),
        createTable(`Third${install}`, 1799100000003),
      ];
      const names: Array<string> = migrations.map(
        (migrationClass: MigrationClass) => {
          return new migrationClass().name as string;
        },
      );

      const runs: Array<Array<string>> = await Promise.all([
        SchemaMigrationRunner.runPendingMigrations(
          options(migrationsTable, migrations),
          POLICY,
        ),
        SchemaMigrationRunner.runPendingMigrations(
          options(migrationsTable, migrations),
          POLICY,
        ),
      ]);

      // One applied them all in its turn; the other found none left.
      expect(
        runs.sort((a: Array<string>, b: Array<string>) => {
          return b.length - a.length;
        }),
      ).toEqual([names, []]);
      expect(await recorded(migrationsTable)).toEqual(names);
      // And the lock is free again.
      expect(await lockHolders()).toEqual([]);
    });

    test("a runner that finds the lock held waits, names the session holding it, and once it has it finds nothing left to apply", async () => {
      const migrationsTable: string = `migrations_turns_${install}`;
      const table: string = `Waited${install}`;
      const migrationClass: MigrationClass = createTable(table, 1799100000004);
      const name: string = new migrationClass().name as string;

      // Another process, applying the migrations.
      const holder: Client = new Client(CONNECTION);
      await holder.connect();

      try {
        await holder.query("SELECT pg_advisory_lock($1::bigint)", [
          SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
        ]);
        const holderPid: number = (
          await holder.query("SELECT pg_backend_pid() AS pid")
        ).rows[0].pid;

        // pg_locks lists it as the timeout error says.
        expect(await lockHolders()).toEqual([
          {
            pid: holderPid,
            classid: String(SCHEMA_MIGRATION_ADVISORY_LOCK_CLASS_ID),
            objid: String(SCHEMA_MIGRATION_ADVISORY_LOCK_OBJ_ID),
          },
        ]);

        const run: Promise<Array<string>> =
          SchemaMigrationRunner.runPendingMigrations(
            options(migrationsTable, [migrationClass]),
            POLICY,
          );

        await until(() => {
          return said.some((message: string) => {
            return message.startsWith(
              "Waiting for another OneUptime process to finish the schema migrations",
            );
          });
        });
        expect(said[0]).toContain(`Postgres session ${holderPid}`);

        // The other process applies the migration, as TypeORM records it.
        await admin.query(
          `CREATE TABLE "${schema}"."${table}" ("_id" serial PRIMARY KEY)`,
        );
        await admin.query(
          `CREATE TABLE "${schema}"."${migrationsTable}" ("id" SERIAL NOT NULL PRIMARY KEY, "timestamp" bigint NOT NULL, "name" character varying NOT NULL)`,
        );
        await admin.query(
          `INSERT INTO "${schema}"."${migrationsTable}" ("timestamp", "name") VALUES ($1, $2)`,
          [1799100000004, name],
        );
        await holder.query("SELECT pg_advisory_unlock($1::bigint)", [
          SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
        ]);

        expect(await run).toEqual([]);
        expect(said[said.length - 1]).toMatch(
          /^Another OneUptime process applied the schema migrations while this one waited \d+ s for its turn: none is pending now\.$/,
        );
        expect(await recorded(migrationsTable)).toEqual([name]);
      } finally {
        await holder.end();
      }
    });

    test("the lock outlives the idle_session_timeout the app's connections carry, while the migrations run on their own connection", async () => {
      // DATABASE_IDLE_SESSION_TIMEOUT_MS, 5 minutes, scaled down to 1 s.
      const lockOptions: DataSourceOptions = options(
        `migrations_turns_${install}`,
        [],
        "-c idle_session_timeout=1000",
      );

      await SchemaMigrationRunnerLock.whileHeld(
        lockOptions,
        async () => {
          await new Promise((resolve: (value: unknown) => void) => {
            setTimeout(resolve, 2500);
          });
          // Still held, by the session that took it.
          expect((await lockHolders()).length).toBe(1);
        },
        LOCK_POLICY,
      );

      // Given up in its session: nothing to warn of.
      expect(logger.warn).not.toHaveBeenCalled();
      expect(await lockHolders()).toEqual([]);
    });

    test("a holder whose session ends - its process crashed - hands the lock on", async () => {
      const lockOptions: DataSourceOptions = options(
        `migrations_turns_${install}`,
        [],
      );
      let carryOn: () => void = () => {
        return undefined;
      };
      let holding: boolean = false;

      const first: Promise<void> = SchemaMigrationRunnerLock.whileHeld(
        lockOptions,
        async () => {
          holding = true;
          await new Promise<void>((resolve: () => void) => {
            carryOn = resolve;
          });
        },
        LOCK_POLICY,
      );

      await until(() => {
        return holding;
      });
      const holders: Array<{ pid: number }> = await lockHolders();
      expect(holders.length).toBe(1);

      // The process is gone: Postgres ends its session.
      await admin.query("SELECT pg_terminate_backend($1)", [holders[0]!.pid]);

      const waitedInMs: number = await SchemaMigrationRunnerLock.whileHeld(
        lockOptions,
        async (waited: number) => {
          return waited;
        },
        LOCK_POLICY,
      );
      expect(waitedInMs).toBeLessThan(LOCK_POLICY.waitTimeoutInMs);

      carryOn();
      await first;
      expect(await lockHolders()).toEqual([]);
    });
  },
);

/*
 * #13032. The data and startup migrations take their turns as the schema
 * migrations do. Their lock sat on a connection of the app's pool, which
 * Postgres ends after 5 idle minutes (DATABASE_IDLE_SESSION_TIMEOUT_MS), and
 * a long run of migrations lost it to the next process; and a process that
 * found it held waited in pg_advisory_lock, which the pool's lock_timeout
 * cancelled every 3 s, each time with an error in Postgres's log.
 */
describePostgres(
  "The data migrations take their turns under a lock that holds, against Postgres (#13032)",
  () => {
    // As pg_locks lists the data migrations' key, 0x6f6e64e2_94998001.
    const DATA_MIGRATION_LOCK_CLASS_ID: number = 0x6f6e64e2;
    const DATA_MIGRATION_LOCK_OBJ_ID: number = 0x94998001;

    // A try every 100 ms, a word every second.
    const DATA_MIGRATION_LOCK: PostgresAdvisoryLockOptions = {
      lockId: "8029466109966647297",
      lock: "the data migration lock",
      work: "the data migrations",
      acquireTimeoutMs: 20_000,
      pollIntervalMs: 100,
      logIntervalMs: 1000,
    };

    let admin: Client;
    let app: DataSource;
    let said: Array<string>;

    /* The sessions holding the lock, or waiting in Postgres for it. */
    async function lockSessions(granted: boolean): Promise<Array<number>> {
      return (
        await admin.query(
          `SELECT pid FROM pg_locks
            WHERE locktype = 'advisory' AND granted = $3 AND objsubid = 1
              AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
              AND classid = $1 AND objid = $2`,
          [DATA_MIGRATION_LOCK_CLASS_ID, DATA_MIGRATION_LOCK_OBJ_ID, granted],
        )
      ).rows.map((row: { pid: number }) => {
        return row.pid;
      });
    }

    beforeAll(async () => {
      admin = new Client(CONNECTION);
      await admin.connect();

      /*
       * The app's connection, as PostgresDatabase.getDataSource() has it:
       * its idle_session_timeout of 5 minutes scaled down to 1 s, its
       * lock_timeout of 3 s to 300 ms.
       */
      app = new DataSource({
        type: "postgres",
        host: CONNECTION.host,
        port: CONNECTION.port,
        username: CONNECTION.user,
        password: CONNECTION.password,
        database: CONNECTION.database,
        entities: [],
        synchronize: false,
        extra: {
          options: "-c idle_session_timeout=1000 -c lock_timeout=300",
        },
      } as DataSourceOptions);
      await app.initialize();
    });

    afterAll(async () => {
      if (app?.isInitialized) {
        await app.destroy();
      }
      if (admin) {
        await admin.end();
      }
    });

    beforeEach(() => {
      said = [];
      for (const level of ["debug", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation(() => {
          return undefined as never;
        });
      }
      jest.spyOn(logger, "info").mockImplementation((message: unknown) => {
        said.push(String(message));
        return undefined as never;
      });
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("the lock outlives the idle_session_timeout of the app's connections, while the migrations run", async () => {
      await withPostgresAdvisoryLock(app, DATA_MIGRATION_LOCK, async () => {
        await new Promise((resolve: (value: unknown) => void) => {
          setTimeout(resolve, 2500);
        });
        // Still held, by the session that took it.
        expect((await lockSessions(true)).length).toBe(1);
      });

      // Given up in its session: nothing to warn of.
      expect(logger.warn).not.toHaveBeenCalled();
      expect(logger.error).not.toHaveBeenCalled();
      expect(await lockSessions(true)).toEqual([]);
    });

    test("a process that finds it held tries it rather than wait in Postgres, says whose it is, and takes its turn once it is free", async () => {
      // Another process, running the data migrations.
      const holder: Client = new Client(CONNECTION);
      await holder.connect();

      try {
        await holder.query("SELECT pg_advisory_lock($1::bigint)", [
          DATA_MIGRATION_LOCK.lockId,
        ]);
        const holderPid: number = (
          await holder.query("SELECT pg_backend_pid() AS pid")
        ).rows[0].pid;

        let ran: boolean = false;
        const turn: Promise<void> = withPostgresAdvisoryLock(
          app,
          DATA_MIGRATION_LOCK,
          async () => {
            ran = true;
          },
        );

        await until(() => {
          return said.some((message: string) => {
            return message.startsWith(
              "Waiting for another OneUptime process to finish the data migrations",
            );
          });
        });
        expect(said[0]).toContain(`Postgres session ${holderPid}`);

        // Past several of the app's lock timeouts, no session waits in Postgres for it.
        for (let sample: number = 0; sample < 10; sample++) {
          expect(await lockSessions(false)).toEqual([]);
          await new Promise((resolve: (value: unknown) => void) => {
            setTimeout(resolve, 100);
          });
        }
        expect(ran).toBe(false);

        await holder.query("SELECT pg_advisory_unlock($1::bigint)", [
          DATA_MIGRATION_LOCK.lockId,
        ]);
        await turn;

        expect(ran).toBe(true);
        expect(await lockSessions(true)).toEqual([]);
      } finally {
        await holder.end();
      }
    });
  },
);
