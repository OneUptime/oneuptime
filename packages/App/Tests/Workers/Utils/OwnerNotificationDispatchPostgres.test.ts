import Entities from "Common/Models/DatabaseModels/Index";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import OwnerNotificationDeliveryService from "Common/Server/Services/OwnerNotificationDeliveryService";
import OwnerNotificationDeliveries from "Common/Server/Utils/Notification/OwnerNotificationDeliveries";
import {
  OwnerNotificationDeliveryStatus,
  OwnerNotificationFeedStatus,
  OwnerNotificationKind,
} from "Common/Types/Notification/OwnerNotificationDelivery";
import ObjectID from "Common/Types/ObjectID";
import { CronOptions } from "../../../FeatureSet/Workers/Utils/Cron";
import OwnerNotificationDispatch from "../../../FeatureSet/Workers/Utils/OwnerNotificationDispatch";
import OwnerNotificationJobs, {
  DispatchedOwnerNotificationJob,
  OwnerNotificationRows,
} from "../../../FeatureSet/Workers/Utils/OwnerNotificationJobs";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  DataSource,
  EntityMetadata,
  Logger,
  QueryRunner,
} from "Common/node_modules/typeorm";
import fs from "fs";
import path from "path";

/*
 * THE DISPATCHER'S ONE STATEMENT, ON A REAL POSTGRES (#12153).
 *
 * Every minute the dispatcher asks Postgres, in one statement, which owner
 * notification jobs have something to tell, and runs only those
 * (OwnerNotificationDispatch). Against copies of every table the 65 jobs
 * read and of the delivery table, through TypeORM as the jobs read:
 *
 *   - with nothing to tell anywhere, one statement, and no job;
 *   - for every table of every job, a row of what the job reads - made
 *     from what the job says it reads - and the dispatcher finds exactly
 *     the jobs whose own read, through their own service, finds a row;
 *   - a row told already, deleted, a public note not published, a
 *     reminder not due yet, an incident created this minute: no job;
 *   - a notification a stopped run left part way, or with its feed item
 *     unwritten, two minutes or more ago: the jobs that resume its kind, as
 *     their resume finds it; one a run is still at: none.
 *
 * Opt in with RUN_POSTGRES_OWNER_NOTIFICATION_JOB_TESTS=true and a migrated
 * database (OWNER_NOTIFICATION_JOB_TEST_DATABASE_HOST, _PORT, _NAME;
 * DATABASE_USERNAME, DATABASE_PASSWORD). Every write is to a schema of its
 * own; only the tables' structure is copied, never their rows.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_OWNER_NOTIFICATION_JOB_TESTS"] === "true"
    ? describe
    : describe.skip;

type CronHandler = () => Promise<void>;

interface MockCapturedJob {
  jobName: string;
  options: CronOptions;
  run: CronHandler;
}

// Declared before the hoisted jest.mock below, which may only close over "mock" names.
const mockCapturedJobs: Array<MockCapturedJob> = [];

jest.mock("../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: CronOptions, runFunction: CronHandler) => {
        mockCapturedJobs.push({
          jobName: jobName,
          options: options,
          run: runFunction,
        });
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      getLogLevel: jest.fn(),
    },
  };
});

// A pre-existing TS5.9 diagnostic in PasswordHash fails any suite that loads it.
jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: { hash: jest.fn(), verify: jest.fn() },
  };
});

const JOBS_FOLDER: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Workers/Jobs",
);

const DELIVERY_TABLE: string = "OwnerNotificationDelivery";

// What a job file the dispatcher runs registers its job with.
const DISPATCHED_JOB_FILE: RegExp =
  /OwnerNotificationJobs\.whenThereIsWork\(|\brunResourceOwnerAddedJob\b/;

// A time a condition holds a column before (QueryHelper.lessThan, lessThanEqualTo).
const BEFORE_A_TIME: RegExp = /^\(value <=? :[A-Za-z0-9_]+\)$/;

const MINUTE: number = 60 * 1000;

const TRANSACTION_CONTROL: RegExp =
  /^\s*(START TRANSACTION|BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE SAVEPOINT)/i;

// Every statement the DataSource runs while counting is on.
class StatementLog implements Logger {
  public statements: Array<string> = [];
  public isCounting: boolean = false;

  public logQuery(
    query: string,
    _parameters?: Array<unknown>,
    _queryRunner?: QueryRunner,
  ): void {
    if (this.isCounting && !TRANSACTION_CONTROL.test(query)) {
      this.statements.push(query);
    }
  }

  public logQueryError(): void {}
  public logQuerySlow(): void {}
  public logSchemaBuild(): void {}
  public logMigration(): void {}
  public log(): void {}
}

// The job files that register the jobs the dispatcher runs.
function loadOwnerNotificationJobs(): Array<DispatchedOwnerNotificationJob> {
  const files: Array<string> = [];
  const folders: Array<string> = [JOBS_FOLDER];

  while (folders.length > 0) {
    const folder: string = folders.pop()!;

    for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
      const entryPath: string = path.join(folder, entry.name);

      if (entry.isDirectory()) {
        folders.push(entryPath);
      } else if (
        entry.name.endsWith(".ts") &&
        DISPATCHED_JOB_FILE.test(fs.readFileSync(entryPath, "utf8"))
      ) {
        files.push(entryPath);
      }
    }
  }

  for (const file of files.sort()) {
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    require(file);
  }

  // As RunCron hands each job to its dispatcher (Cron.dispatch).
  for (const job of mockCapturedJobs) {
    job.options.dispatchedBy?.add({
      jobName: job.jobName,
      queueName: QueueName.Worker,
      schedule: job.options.schedule,
    });
  }

  return OwnerNotificationJobs.getJobs();
}

// TypeORM's FindOperator, whichever copy of TypeORM made it.
interface FindOperatorLike {
  objectLiteralParameters?: Record<string, unknown> | undefined;
  getSql?: ((alias: string) => string) | undefined;
}

function isFindOperator(value: unknown): value is FindOperatorLike {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as Record<string, unknown>)["@instanceof"] ===
      Symbol.for("FindOperator")
  );
}

function namesOf(jobs: Array<DispatchedOwnerNotificationJob>): Array<string> {
  return jobs
    .map((job: DispatchedOwnerNotificationJob): string => {
      return job.jobName;
    })
    .sort();
}

describePostgres("the dispatcher's statement, against Postgres", () => {
  const schema: string = `owner_dispatch_test_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  const statementLog: StatementLog = new StatementLog();
  let database: DataSource;
  let jobs: Array<DispatchedOwnerNotificationJob> = [];
  let tables: Array<string> = [];

  function tableOf(rows: OwnerNotificationRows): string {
    return String(rows.service.getModel().tableName);
  }

  function metadataOf(rows: OwnerNotificationRows): EntityMetadata {
    return database.getMetadata(rows.service.modelType);
  }

  // Each column of the table and its value, in the order written.
  async function insert(
    table: string,
    values: Record<string, unknown>,
  ): Promise<void> {
    const columns: Array<string> = Object.keys(values);

    await database.query(
      `INSERT INTO "${schema}"."${table}" (${columns
        .map((column: string): string => {
          return `"${column}"`;
        })
        .join(", ")}) VALUES (${columns
        .map((_column: string, index: number): string => {
          return `$${index + 1}`;
        })
        .join(", ")})`,
      columns.map((column: string): unknown => {
        return values[column];
      }),
    );
  }

  /*
   * A row of what `rows` reads: each column the query names, as it names
   * it - a minute before the time a condition holds it before - and every
   * other column as the table makes it.
   */
  function rowOf(rows: OwnerNotificationRows): Record<string, unknown> {
    const metadata: EntityMetadata = metadataOf(rows);
    const values: Record<string, unknown> = {
      _id: ObjectID.generate().toString(),
    };

    for (const [property, condition] of Object.entries(
      rows.query as Record<string, unknown>,
    )) {
      const column: string =
        metadata.findColumnWithPropertyName(property)?.databaseName || property;

      if (!isFindOperator(condition)) {
        values[column] = condition;
        continue;
      }

      const sql: string = condition.getSql ? condition.getSql("value") : "";
      const parameters: Array<unknown> = Object.values(
        condition.objectLiteralParameters || {},
      );

      if (!BEFORE_A_TIME.test(sql) || !(parameters[0] instanceof Date)) {
        throw new Error(
          `${tableOf(rows)}.${property}: a condition this test makes no row for (${sql}); teach rowOf it.`,
        );
      }

      values[column] = new Date(parameters[0].getTime() - MINUTE);
    }

    return values;
  }

  // The jobs that read `table`, whose own reads - through their services, as they read - find a row now.
  async function jobsWhoseReadsFind(
    table: string,
    now: Date,
  ): Promise<Array<string>> {
    const found: Array<string> = [];

    for (const job of jobs) {
      for (const rows of job.work.rows(now)) {
        if (tableOf(rows) !== table) {
          continue;
        }

        const read: Array<BaseModel> = await rows.service.findBy({
          query: rows.query,
          select: { _id: true },
          limit: 1,
          skip: 0,
          props: { isRoot: true },
        });

        if (read.length > 0) {
          found.push(job.jobName);
          break;
        }
      }
    }

    return found.sort();
  }

  // The jobs whose resume finds a notification left part way, or its feed item, now.
  async function jobsWhoseResumeFinds(now: Date): Promise<Array<string>> {
    const attemptedBefore: Date =
      OwnerNotificationDeliveries.getLeftAloneSince(now);
    const found: Array<string> = [];

    for (const job of jobs) {
      const leftPartWay: Array<unknown> =
        await OwnerNotificationDeliveryService.findLeftPartWay({
          kinds: job.work.kinds,
          attemptedBefore: attemptedBefore,
          limit: 1,
        });
      const feedItems: Array<unknown> =
        await OwnerNotificationDeliveryService.findFeedItemsLeftUnwritten({
          kinds: job.work.kinds,
          attemptedBefore: attemptedBefore,
          limit: 1,
        });

      if (leftPartWay.length > 0 || feedItems.length > 0) {
        found.push(job.jobName);
      }
    }

    return found.sort();
  }

  async function jobsWithWork(now: Date): Promise<Array<string>> {
    return namesOf(
      await OwnerNotificationDispatch.findJobsWithWork({
        now: now,
        jobs: jobs,
      }),
    );
  }

  // An owner of a notification of `kind`, as the delivery table holds them.
  async function delivery(data: {
    kind: OwnerNotificationKind;
    status: OwnerNotificationDeliveryStatus;
    feedStatus: OwnerNotificationFeedStatus;
    attemptedAt: Date;
    eventId?: ObjectID | undefined;
  }): Promise<ObjectID> {
    const eventId: ObjectID = data.eventId || ObjectID.generate();

    await insert(DELIVERY_TABLE, {
      _id: ObjectID.generate().toString(),
      kind: data.kind,
      projectId: ObjectID.generate().toString(),
      resourceId: ObjectID.generate().toString(),
      eventId: eventId.toString(),
      occurrence: 0,
      userId: ObjectID.generate().toString(),
      status: data.status,
      feedStatus: data.feedStatus,
      attempts: 1,
      attemptedAt: data.attemptedAt,
    });

    return eventId;
  }

  function jobsResuming(kind: OwnerNotificationKind): Array<string> {
    return namesOf(
      jobs.filter((job: DispatchedOwnerNotificationJob): boolean => {
        return job.work.kinds.includes(kind);
      }),
    );
  }

  beforeAll(async () => {
    jobs = loadOwnerNotificationJobs();

    database = new DataSource({
      type: "postgres",
      host:
        process.env["OWNER_NOTIFICATION_JOB_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["OWNER_NOTIFICATION_JOB_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["OWNER_NOTIFICATION_JOB_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      logging: ["query"],
      logger: statementLog,
      extra: { options: `-c search_path=${schema}` },
    });
    await database.initialize();

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    const tableSet: Set<string> = new Set<string>([DELIVERY_TABLE]);

    for (const job of jobs) {
      for (const rows of job.work.rows(new Date())) {
        tableSet.add(tableOf(rows));
      }
    }

    tables = Array.from(tableSet).sort();

    await database.query(`CREATE SCHEMA "${schema}"`);

    for (const table of tables) {
      await database.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );

      // A row names only what the read names; the key stays NOT NULL.
      const columns: Array<{ column_name: string }> = await database.query(
        `SELECT column_name FROM information_schema.columns
           WHERE table_schema = $1 AND table_name = $2
             AND is_nullable = 'NO' AND column_name <> '_id'`,
        [schema, table],
      );

      for (const column of columns) {
        await database.query(
          `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
        );
      }
    }
  }, 600000);

  afterAll(async () => {
    jest.restoreAllMocks();

    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    statementLog.isCounting = false;
    statementLog.statements = [];

    /*
     * DELETE, not TRUNCATE: the tables hold a row or two, and a TRUNCATE of
     * a hundred tables gives each table and index a new file - seconds a
     * test.
     */
    await database.query(
      tables
        .map((table: string): string => {
          return `DELETE FROM "${schema}"."${table}"`;
        })
        .join("; "),
    );
  });

  test("with nothing to tell anywhere, asks once and finds no job", async () => {
    expect(jobs.length).toBeGreaterThanOrEqual(65);

    statementLog.isCounting = true;
    const found: Array<string> = await jobsWithWork(new Date());
    statementLog.isCounting = false;

    expect(found).toEqual([]);
    expect(statementLog.statements).toHaveLength(1);
  });

  test("for a row of every table of every job, finds exactly the jobs whose own read finds it", async () => {
    const mismatches: Array<{
      job: string;
      table: string;
      dispatcher: Array<string>;
      reads: Array<string>;
    }> = [];
    let cases: number = 0;

    for (const job of jobs) {
      for (const rows of job.work.rows(new Date())) {
        await database.query(`DELETE FROM "${schema}"."${tableOf(rows)}"`);

        const now: Date = new Date();
        await insert(tableOf(rows), rowOf(rows));

        const reads: Array<string> = await jobsWhoseReadsFind(
          tableOf(rows),
          now,
        );
        const dispatcher: Array<string> = await jobsWithWork(now);

        cases++;

        if (
          !reads.includes(job.jobName) ||
          JSON.stringify(dispatcher) !== JSON.stringify(reads)
        ) {
          mismatches.push({
            job: job.jobName,
            table: tableOf(rows),
            dispatcher: dispatcher,
            reads: reads,
          });
        }

        await database.query(`DELETE FROM "${schema}"."${tableOf(rows)}"`);
      }
    }

    expect(mismatches).toEqual([]);
    expect(cases).toBeGreaterThanOrEqual(jobs.length);
  }, 600000);

  test("finds no job for rows told already, deleted, not published, not due yet, or created this minute", async () => {
    const now: Date = new Date();

    // A private note whose owners were told.
    await insert("IncidentInternalNote", {
      _id: ObjectID.generate().toString(),
      isOwnerNotified: true,
    });
    // A note still to tell of, deleted.
    await insert("IncidentInternalNote", {
      _id: ObjectID.generate().toString(),
      isOwnerNotified: false,
      deletedAt: new Date(now.getTime() - MINUTE),
    });
    // A public note not published.
    await insert("IncidentPublicNote", {
      _id: ObjectID.generate().toString(),
      isOwnerNotified: false,
      isPublished: false,
    });
    // A reminder due in five minutes, of an incident whose owners were told it was created.
    await insert("Incident", {
      _id: ObjectID.generate().toString(),
      isOwnerNotifiedOfResourceCreation: true,
      nextReminderNotificationAt: new Date(now.getTime() + 5 * MINUTE),
    });
    // An incident created this minute: told of a minute after.
    await insert("Incident", {
      _id: ObjectID.generate().toString(),
      isOwnerNotifiedOfResourceCreation: false,
      createdAt: now,
    });
    // An owner row told already.
    await insert("IncidentOwnerUser", {
      _id: ObjectID.generate().toString(),
      isOwnerNotified: true,
    });

    expect(await jobsWithWork(now)).toEqual([]);

    for (const table of [
      "IncidentInternalNote",
      "IncidentPublicNote",
      "Incident",
      "IncidentOwnerUser",
    ]) {
      expect(await jobsWhoseReadsFind(table, now)).toEqual([]);
    }

    // A minute later, the incident is due to be told of.
    const minuteLater: Date = new Date(now.getTime() + MINUTE + 1000);
    expect(await jobsWithWork(minuteLater)).toEqual(
      await jobsWhoseReadsFind("Incident", minuteLater),
    );
    expect(await jobsWithWork(minuteLater)).toEqual([
      "IncidentOwner:SendCreatedResourceEmail",
    ]);
  });

  test("finds the jobs that resume a notification left part way two minutes ago, as their resume finds it", async () => {
    const now: Date = new Date();

    await delivery({
      kind: OwnerNotificationKind.IncidentStateChanged,
      status: OwnerNotificationDeliveryStatus.Pending,
      feedStatus: OwnerNotificationFeedStatus.Pending,
      attemptedAt: new Date(now.getTime() - 3 * MINUTE),
    });

    expect(await jobsWithWork(now)).toEqual(
      jobsResuming(OwnerNotificationKind.IncidentStateChanged),
    );
    expect(await jobsWhoseResumeFinds(now)).toEqual(
      jobsResuming(OwnerNotificationKind.IncidentStateChanged),
    );
  });

  test("finds the jobs that write again a feed item a stopped run left unwritten", async () => {
    const now: Date = new Date();

    await delivery({
      kind: OwnerNotificationKind.AlertOwnerAdded,
      status: OwnerNotificationDeliveryStatus.Sent,
      feedStatus: OwnerNotificationFeedStatus.Pending,
      attemptedAt: new Date(now.getTime() - 3 * MINUTE),
    });

    expect(await jobsWithWork(now)).toEqual(
      jobsResuming(OwnerNotificationKind.AlertOwnerAdded),
    );
    expect(await jobsWhoseResumeFinds(now)).toEqual(
      jobsResuming(OwnerNotificationKind.AlertOwnerAdded),
    );
  });

  test("finds no job for a notification a run set out on within two minutes, or one told and written", async () => {
    const now: Date = new Date();

    await delivery({
      kind: OwnerNotificationKind.IncidentStateChanged,
      status: OwnerNotificationDeliveryStatus.Pending,
      feedStatus: OwnerNotificationFeedStatus.Pending,
      attemptedAt: new Date(now.getTime() - MINUTE),
    });
    await delivery({
      kind: OwnerNotificationKind.MonitorStatusChanged,
      status: OwnerNotificationDeliveryStatus.Sent,
      feedStatus: OwnerNotificationFeedStatus.Written,
      attemptedAt: new Date(now.getTime() - 10 * MINUTE),
    });
    await delivery({
      kind: OwnerNotificationKind.AlertReminder,
      status: OwnerNotificationDeliveryStatus.Failed,
      feedStatus: OwnerNotificationFeedStatus.NotWritten,
      attemptedAt: new Date(now.getTime() - 10 * MINUTE),
    });

    expect(await jobsWithWork(now)).toEqual([]);
    expect(await jobsWhoseResumeFinds(now)).toEqual([]);
  });
});
