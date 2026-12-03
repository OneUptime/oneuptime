import BaseAPI from "../../../../Server/API/BaseAPI";
import CommonAPI from "../../../../Server/API/CommonAPI";
import { postgresReplicationOptions } from "../../../../Server/Infrastructure/Postgres/DataSourceOptions";
import ReadReplicaRouting from "../../../../Server/Infrastructure/Postgres/ReadReplicaRouting";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import {
  ExpressRequest,
  ExpressResponse,
} from "../../../../Server/Utils/Express";
import Response from "../../../../Server/Utils/Response";
import WorkflowListeners from "../../../../Server/Utils/Workflow/WorkflowListeners";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Entities from "../../../../Models/DatabaseModels/Index";
import Label from "../../../../Models/DatabaseModels/Label";
import SmsLog from "../../../../Models/DatabaseModels/SmsLog";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotFoundException from "../../../../Types/Exception/NotFoundException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import Phone from "../../../../Types/Phone";
import PositiveNumber from "../../../../Types/PositiveNumber";
import SmsStatus from "../../../../Types/SmsStatus";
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
import { DataSource } from "typeorm";
import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";

/*
 * The API's reads and the read replica, on Postgres (#12186).
 *
 * BaseAPI's get-list, count and get-item, through DatabaseService, against
 * a DataSource built as OneUptime builds it (postgresReplicationOptions):
 * every statement is recorded with the pool it ran on - the replica's only
 * for a runner in "slave" mode of a replicated DataSource, as TypeORM's
 * PostgresQueryRunner.connect picks it - and the runner it ran on.
 *
 *  - Without a replica, every read is the primary's: the same statements,
 *    as many as before, and Valkey (a fake here, keeping its marks' time to
 *    live by Date.now) is never asked.
 *  - With one, a list's count, and a list of a table that only grows, ran
 *    on the replica, each after the replica said how far behind it is on the
 *    same runner; a list of a table people edit has its page from the
 *    primary. Right after a reader's own write - or anyone's to the table in
 *    the project, a job's create, update, bulk create or delete included -
 *    the reads are the primary's, and see the write; after the window they
 *    are the replica's again. Without Valkey they are the primary's.
 *
 * Opt in with RUN_POSTGRES_READ_REPLICA_ROUTING_TESTS=true against a
 * database the registered migrations have run on; the replica is that same
 * database unless READ_REPLICA_ROUTING_TEST_STANDBY_HOST and _PORT name a
 * streaming standby of it, reachable as the same superuser - then the
 * replica is the standby, and the suite also shows a standby that is behind
 * (its replay paused) or cut off from its primary serving no read:
 *
 *   RUN_POSTGRES_READ_REPLICA_ROUTING_TESTS=true \
 *   READ_REPLICA_ROUTING_TEST_DATABASE_PORT=5400 \
 *   READ_REPLICA_ROUTING_TEST_STANDBY_HOST=localhost \
 *   READ_REPLICA_ROUTING_TEST_STANDBY_PORT=5401 \
 *   npx jest Tests/Server/Infrastructure/Postgres/ReadReplicaRoutingPostgres.test.ts
 *
 * The tables are copied from public into a schema of the suite's own; every
 * row is synthetic, and the schema is dropped afterwards.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_READ_REPLICA_ROUTING_TESTS"] === "true"
    ? describe
    : describe.skip;

const STANDBY_HOST: string =
  process.env["READ_REPLICA_ROUTING_TEST_STANDBY_HOST"] || "";
const STANDBY_PORT: number = Number(
  process.env["READ_REPLICA_ROUTING_TEST_STANDBY_PORT"] || "0",
);
const HAS_STANDBY: boolean = Boolean(STANDBY_HOST && STANDBY_PORT);

const describeStandby: typeof describe.skip = HAS_STANDBY
  ? describe
  : describe.skip;

const HOST: string =
  process.env["READ_REPLICA_ROUTING_TEST_DATABASE_HOST"] || "localhost";
const PORT: number = Number(
  process.env["READ_REPLICA_ROUTING_TEST_DATABASE_PORT"] || "5400",
);
const USERNAME: string = process.env["DATABASE_USERNAME"] || "postgres";
const PASSWORD: string = process.env["DATABASE_PASSWORD"] || "password";
const DATABASE_NAME: string =
  process.env["READ_REPLICA_ROUTING_TEST_DATABASE_NAME"] ||
  process.env["DATABASE_NAME"] ||
  "oneuptimedb";

type Pool = "primary" | "replica";

const SELECT_STATEMENT: RegExp = new RegExp("^\\s*SELECT", "i");
const COUNT_STATEMENT: RegExp = new RegExp("COUNT\\(", "i");

type RecordedStatement = {
  pool: Pool;
  runner: PostgresQueryRunner;
  sql: string;
};

type StoredMark = { value: string; expiresAt: number };

// Valkey's MGET and SET ... PX, in memory, by Date.now.
class FakeValkey {
  public marks: Map<string, StoredMark> = new Map<string, StoredMark>();
  public calls: number = 0;

  public mget(...keys: Array<string>): Promise<Array<string | null>> {
    this.calls++;

    return Promise.resolve(
      keys.map((key: string): string | null => {
        const mark: StoredMark | undefined = this.marks.get(key);

        return mark && mark.expiresAt > Date.now() ? mark.value : null;
      }),
    );
  }

  public pipeline(): {
    set: (key: string, value: string, mode: string, px: number) => unknown;
    exec: () => Promise<Array<[Error | null, unknown]>>;
  } {
    const queued: Array<{ key: string; value: string; px: number }> = [];

    const pipeline: {
      set: (key: string, value: string, mode: string, px: number) => unknown;
      exec: () => Promise<Array<[Error | null, unknown]>>;
    } = {
      set: (key: string, value: string, _mode: string, px: number): unknown => {
        queued.push({ key, value, px });
        return pipeline;
      },
      exec: (): Promise<Array<[Error | null, unknown]>> => {
        this.calls++;

        return Promise.resolve(
          queued.map(
            (entry: {
              key: string;
              value: string;
              px: number;
            }): [Error | null, unknown] => {
              this.marks.set(entry.key, {
                value: entry.value,
                expiresAt: Date.now() + entry.px,
              });
              return [null, "OK"];
            },
          ),
        );
      },
    };

    return pipeline;
  }
}

const SMS_LOG_SELECT: JSONObject = {
  _id: true,
  projectId: true,
  toNumber: true,
  status: true,
  createdAt: true,
};

const LABEL_SELECT: JSONObject = {
  _id: true,
  name: true,
  createdAt: true,
};

describePostgres(
  "The API's reads and the read replica, on Postgres (#12186)",
  () => {
    const schema: string = `read_replica_routing_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")
      .slice(0, 16)}`;

    const projectId: string = ObjectID.generate().toString();
    const otherProjectId: string = ObjectID.generate().toString();
    const writerId: ObjectID = ObjectID.generate();
    const readerId: ObjectID = ObjectID.generate();

    const realDateNow: () => number = Date.now;
    let clockOffset: number = 0;

    let plain: DataSource;
    let replicated: DataSource;
    let current: DataSource;
    let valkey: FakeValkey;
    let valkeyConnected: boolean = true;

    const recorded: Array<RecordedStatement> = [];
    let isRecording: boolean = false;

    let reader: DatabaseCommonInteractionProps;
    let sentList: { list: Array<BaseModel>; count: PositiveNumber } | null =
      null;
    let sentCount: number | null = null;
    let sentItem: BaseModel | null = null;

    const smsLogService: DatabaseService<SmsLog> = new DatabaseService<SmsLog>(
      SmsLog,
    );
    const labelService: DatabaseService<Label> = new DatabaseService<Label>(
      Label,
    );
    const smsLogApi: BaseAPI<SmsLog, DatabaseService<SmsLog>> = new BaseAPI<
      SmsLog,
      DatabaseService<SmsLog>
    >(SmsLog, smsLogService);
    const labelApi: BaseAPI<Label, DatabaseService<Label>> = new BaseAPI<
      Label,
      DatabaseService<Label>
    >(Label, labelService);

    const res: ExpressResponse = {} as ExpressResponse;

    function dataSourceOptions(): {
      type: "postgres";
      entities: typeof Entities;
      synchronize: false;
      extra: { options: string };
    } {
      return {
        type: "postgres",
        entities: Entities,
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
      };
    }

    function listRequest(data: {
      query?: JSONObject;
      select: JSONObject;
    }): ExpressRequest {
      return {
        query: {},
        headers: {},
        params: {},
        body: {
          query: data.query || {},
          select: data.select,
          sort: { createdAt: SortOrder.Descending },
        },
      } as unknown as ExpressRequest;
    }

    function itemRequest(id: string): ExpressRequest {
      return {
        query: {},
        headers: {},
        params: { id: id },
        body: { select: SMS_LOG_SELECT },
      } as unknown as ExpressRequest;
    }

    function readerIn(
      tenantId: string,
      userId: ObjectID = readerId,
    ): DatabaseCommonInteractionProps {
      return {
        isRoot: true,
        userId: userId,
        tenantId: new ObjectID(tenantId),
      };
    }

    // The statements fn sends, with the pool and runner of each.
    async function statementsOf(
      fn: () => Promise<unknown>,
    ): Promise<Array<RecordedStatement>> {
      recorded.length = 0;
      isRecording = true;

      try {
        await fn();
      } finally {
        isRecording = false;
      }

      return [...recorded];
    }

    function readsOf(
      statements: Array<RecordedStatement>,
      table: string,
    ): Array<RecordedStatement> {
      return statements.filter((statement: RecordedStatement): boolean => {
        return (
          SELECT_STATEMENT.test(statement.sql) &&
          statement.sql.includes(`"${table}"`)
        );
      });
    }

    function lagQueriesOf(
      statements: Array<RecordedStatement>,
    ): Array<RecordedStatement> {
      return statements.filter((statement: RecordedStatement): boolean => {
        return statement.sql === ReadReplicaRouting.LAG_QUERY;
      });
    }

    // Every read on the replica asked how far behind it is first, on its runner.
    function expectAskedFirst(statements: Array<RecordedStatement>): void {
      for (const [index, statement] of statements.entries()) {
        if (
          statement.pool !== "replica" ||
          statement.sql === ReadReplicaRouting.LAG_QUERY
        ) {
          continue;
        }

        const before: Array<RecordedStatement> = statements
          .slice(0, index)
          .filter((earlier: RecordedStatement): boolean => {
            return earlier.runner === statement.runner;
          });

        expect(before[0]?.sql).toBe(ReadReplicaRouting.LAG_QUERY);
      }
    }

    async function insertSmsLog(
      database: DataSource,
      tenantId: string,
      status: SmsStatus = SmsStatus.Success,
    ): Promise<string> {
      const rows: Array<{ _id: string }> = await database.query(
        `INSERT INTO "${schema}"."SmsLog" ("projectId", "toNumber", "status", "version") VALUES ($1, $2, $3, 1) RETURNING "_id"`,
        [tenantId, "+15550000001", status],
      );

      return rows[0]!._id;
    }

    async function seed(): Promise<void> {
      await plain.query(`DELETE FROM "${schema}"."SmsLog"`);
      await plain.query(`DELETE FROM "${schema}"."Label"`);

      for (const tenantId of [projectId, otherProjectId]) {
        for (let index: number = 0; index < 3; index++) {
          await insertSmsLog(plain, tenantId);
        }

        for (let index: number = 0; index < 2; index++) {
          await plain.query(
            `INSERT INTO "${schema}"."Label" ("projectId", "name", "slug", "color", "version") VALUES ($1, $2, $3, '#000000', 1)`,
            [tenantId, `Label ${index}`, `label-${index}-${tenantId}`],
          );
        }
      }
    }

    async function waitForStandby(
      question: string,
      isDone: (rows: Array<Record<string, unknown>>) => boolean,
    ): Promise<void> {
      const standby: DataSource = replicated;
      const deadline: number = realDateNow() + 20_000;
      let lastAnswer: string = "none";

      for (;;) {
        const runner: PostgresQueryRunner = standby.createQueryRunner(
          "slave",
        ) as PostgresQueryRunner;

        try {
          const rows: Array<Record<string, unknown>> =
            await runner.query(question);

          lastAnswer = JSON.stringify(rows);

          if (isDone(rows)) {
            return;
          }
        } catch (err) {
          // Not there yet.
          lastAnswer = err instanceof Error ? err.message : String(err);
        } finally {
          await runner.release();
        }

        if (realDateNow() > deadline) {
          throw new Error(
            `The standby did not answer in time: ${question} (last answer: ${lastAnswer})`,
          );
        }

        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 100);
        });
      }
    }

    // The standby has replayed everything the primary has written.
    async function waitForStandbyToCatchUp(): Promise<void> {
      if (!HAS_STANDBY) {
        return;
      }

      const rows: Array<{ lsn: string }> = await plain.query(
        `SELECT pg_current_wal_lsn()::text AS "lsn"`,
      );

      await waitForStandby(
        `SELECT pg_last_wal_replay_lsn() >= '${rows[0]!.lsn}'::pg_lsn AS "done"`,
        (answer: Array<Record<string, unknown>>): boolean => {
          return answer[0]?.["done"] === true;
        },
      );
    }

    beforeAll(async () => {
      plain = new DataSource({
        ...dataSourceOptions(),
        host: HOST,
        port: PORT,
        username: USERNAME,
        password: PASSWORD,
        database: DATABASE_NAME,
      });
      await plain.initialize();

      replicated = new DataSource({
        ...dataSourceOptions(),
        ...postgresReplicationOptions({
          masterHost: HOST,
          masterPort: PORT,
          replicaHost: HAS_STANDBY ? STANDBY_HOST : HOST,
          replicaPort: HAS_STANDBY ? STANDBY_PORT : PORT,
          username: USERNAME,
          password: PASSWORD,
          database: DATABASE_NAME,
          ssl: false,
        }),
      } as ConstructorParameters<typeof DataSource>[0]);
      await replicated.initialize();

      await plain.query(`CREATE SCHEMA "${schema}"`);

      for (const table of ["Project", "SmsLog", "Label"]) {
        await plain.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      for (const id of [projectId, otherProjectId]) {
        await plain.query(
          `INSERT INTO "${schema}"."Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)`,
          [id, `Project ${id.slice(0, 4)}`, id],
        );
      }

      current = plain;

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockImplementation((): DataSource => {
          return current;
        });
      jest
        .spyOn(PostgresAppInstance, "hasReadReplica")
        .mockImplementation((): boolean => {
          return Boolean(
            (current.driver as unknown as { isReplicated?: boolean })
              .isReplicated,
          );
        });

      const originalQuery: PostgresQueryRunner["query"] =
        PostgresQueryRunner.prototype.query;

      jest
        .spyOn(PostgresQueryRunner.prototype, "query")
        .mockImplementation(function (
          this: PostgresQueryRunner,
          ...args: Parameters<PostgresQueryRunner["query"]>
        ): ReturnType<PostgresQueryRunner["query"]> {
          if (isRecording) {
            recorded.push({
              pool:
                this.getReplicationMode() === "slave" &&
                this.driver.isReplicated
                  ? "replica"
                  : "primary",
              runner: this,
              sql: String(args[0]),
            });
          }

          return originalQuery.apply(this, args);
        } as PostgresQueryRunner["query"]);

      jest.spyOn(Date, "now").mockImplementation((): number => {
        return realDateNow() + clockOffset;
      });

      jest
        .spyOn(Redis, "getClient")
        .mockImplementation((): ClientType | null => {
          return valkey as unknown as ClientType;
        });
      jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
        return valkeyConnected;
      });

      // No workflow listens: the creates post nothing to the workflow service.
      jest.spyOn(WorkflowListeners, "isAnyListening").mockResolvedValue(false);

      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockImplementation(
          async (): Promise<DatabaseCommonInteractionProps> => {
            return { ...reader };
          },
        );

      jest
        .spyOn(Response, "sendEntityArrayResponse")
        .mockImplementation((...args: Array<unknown>): void => {
          sentList = {
            list: args[2] as Array<BaseModel>,
            count: args[3] as PositiveNumber,
          };
        });
      jest
        .spyOn(Response, "sendJsonObjectResponse")
        .mockImplementation((...args: Array<unknown>): void => {
          sentCount = (args[2] as { count: number }).count;
        });
      jest
        .spyOn(Response, "sendEntityResponse")
        .mockImplementation((...args: Array<unknown>): void => {
          sentItem = args[2] as BaseModel;
        });

      await waitForStandbyToCatchUp();
    });

    beforeEach(async () => {
      ReadReplicaRouting.resetForTests();
      PostgresAppInstance.resetReadReplicaFallbackStats();
      valkey = new FakeValkey();
      valkeyConnected = true;
      clockOffset = 0;
      current = replicated;
      reader = readerIn(projectId);
      sentList = null;
      sentCount = null;
      sentItem = null;
      await seed();
      await waitForStandbyToCatchUp();
    });

    afterEach(() => {
      isRecording = false;
    });

    afterAll(async () => {
      jest.restoreAllMocks();

      if (plain?.isInitialized) {
        await plain.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await plain.destroy();
      }

      if (replicated?.isInitialized) {
        await replicated.destroy();
      }
    });

    describe("without a read replica", () => {
      beforeEach(() => {
        current = plain;
      });

      test("a list and its count, a count and a record are read from the primary alone - the same statements, as many as before - and Valkey is never asked", async () => {
        const listStatements: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.getList(
              listRequest({ select: SMS_LOG_SELECT }),
              res,
            );
          },
        );

        expect(sentList!.list).toHaveLength(3);
        expect(sentList!.count.toNumber()).toBe(3);

        const countStatements: Array<RecordedStatement> = await statementsOf(
          async () => {
            await labelApi.count(listRequest({ select: LABEL_SELECT }), res);
          },
        );

        expect(sentCount).toBe(2);

        const id: string = sentList!.list[0]!._id!.toString();
        const itemStatements: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.getItem(itemRequest(id), res);
          },
        );

        expect(sentItem!._id!.toString()).toBe(id);

        // The page and the count; the count; the record.
        expect(readsOf(listStatements, "SmsLog")).toHaveLength(2);
        expect(listStatements).toHaveLength(2);
        expect(countStatements).toHaveLength(1);
        expect(itemStatements).toHaveLength(1);

        for (const statement of [
          ...listStatements,
          ...countStatements,
          ...itemStatements,
        ]) {
          expect(statement.pool).toBe("primary");
          expect(statement.sql).not.toBe(ReadReplicaRouting.LAG_QUERY);
        }

        expect(valkey.calls).toBe(0);
      });

      test("a write marks nothing", async () => {
        reader = readerIn(projectId, writerId);

        const created: SmsLog = new SmsLog();
        created.projectId = new ObjectID(projectId);
        created.toNumber = new Phone("+15550000002");
        created.status = SmsStatus.Sending;

        await smsLogService.create({
          data: created,
          props: readerIn(projectId, writerId),
        });

        expect(valkey.calls).toBe(0);
        expect(valkey.marks.size).toBe(0);
      });
    });

    describe("with a read replica", () => {
      test("a list of a table that only grows, and its count, are read on the replica - each after asking how far behind it is, on its own runner", async () => {
        const statements: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.getList(
              listRequest({ select: SMS_LOG_SELECT }),
              res,
            );
          },
        );

        expect(sentList!.list).toHaveLength(3);
        expect(sentList!.count.toNumber()).toBe(3);

        const reads: Array<RecordedStatement> = readsOf(statements, "SmsLog");

        expect(reads).toHaveLength(2);

        for (const read of reads) {
          expect(read.pool).toBe("replica");
        }

        expect(lagQueriesOf(statements)).toHaveLength(2);
        expectAskedFirst(statements);
        expect(ReadReplicaRouting.getStats().servedByReplica).toBe(2);
      });

      test("a list of a table people edit: its count on the replica, its page on the primary", async () => {
        const statements: Array<RecordedStatement> = await statementsOf(
          async () => {
            await labelApi.getList(listRequest({ select: LABEL_SELECT }), res);
          },
        );

        expect(sentList!.list).toHaveLength(2);
        expect(sentList!.count.toNumber()).toBe(2);

        const reads: Array<RecordedStatement> = readsOf(statements, "Label");
        const counts: Array<RecordedStatement> = reads.filter(
          (read: RecordedStatement): boolean => {
            return COUNT_STATEMENT.test(read.sql);
          },
        );
        const pages: Array<RecordedStatement> = reads.filter(
          (read: RecordedStatement): boolean => {
            return !COUNT_STATEMENT.test(read.sql);
          },
        );

        expect(counts).toHaveLength(1);
        expect(counts[0]!.pool).toBe("replica");
        expect(pages).toHaveLength(1);
        expect(pages[0]!.pool).toBe("primary");
        expectAskedFirst(statements);
      });

      test("a count of any table is read on the replica", async () => {
        const statements: Array<RecordedStatement> = await statementsOf(
          async () => {
            await labelApi.count(listRequest({ select: LABEL_SELECT }), res);
          },
        );

        expect(sentCount).toBe(2);
        expect(readsOf(statements, "Label")).toHaveLength(1);
        expect(readsOf(statements, "Label")[0]!.pool).toBe("replica");
        expectAskedFirst(statements);
      });

      test("a record of a table that only grows is read on the replica; one it does not have is read again on the primary, then answered as missing", async () => {
        const rows: Array<{ _id: string }> = await plain.query(
          `SELECT "_id" FROM "${schema}"."SmsLog" WHERE "projectId" = $1 LIMIT 1`,
          [projectId],
        );
        const id: string = rows[0]!._id;

        const found: Array<RecordedStatement> = await statementsOf(async () => {
          await smsLogApi.getItem(itemRequest(id), res);
        });

        expect(sentItem!._id!.toString()).toBe(id);
        expect(readsOf(found, "SmsLog")).toHaveLength(1);
        expect(readsOf(found, "SmsLog")[0]!.pool).toBe("replica");

        const missingId: string = ObjectID.generate().toString();
        let error: unknown = null;

        const missing: Array<RecordedStatement> = await statementsOf(
          async () => {
            try {
              await smsLogApi.getItem(itemRequest(missingId), res);
            } catch (err) {
              error = err;
            }
          },
        );

        expect(error).toBeInstanceOf(NotFoundException);
        expect(
          readsOf(missing, "SmsLog").map((read: RecordedStatement): Pool => {
            return read.pool;
          }),
        ).toEqual(["replica", "primary"]);
      });

      test("right after the reader's own create, their reads are the primary's and see it; anyone's reads of the table in the project too; another project's are the replica's", async () => {
        const created: SmsLog = new SmsLog();
        created.projectId = new ObjectID(projectId);
        created.toNumber = new Phone("+15550000003");
        created.status = SmsStatus.Sending;

        await smsLogService.create({
          data: created,
          props: readerIn(projectId, writerId),
        });

        // The writer.
        reader = readerIn(projectId, writerId);
        const own: Array<RecordedStatement> = await statementsOf(async () => {
          await smsLogApi.getList(listRequest({ select: SMS_LOG_SELECT }), res);
        });

        expect(sentList!.list).toHaveLength(4);
        expect(sentList!.count.toNumber()).toBe(4);
        expect(lagQueriesOf(own)).toHaveLength(0);
        for (const read of readsOf(own, "SmsLog")) {
          expect(read.pool).toBe("primary");
        }

        // The writer's other reads: any table, any project.
        reader = readerIn(otherProjectId, writerId);
        const ownElsewhere: Array<RecordedStatement> = await statementsOf(
          async () => {
            await labelApi.count(listRequest({ select: LABEL_SELECT }), res);
          },
        );
        expect(readsOf(ownElsewhere, "Label")[0]!.pool).toBe("primary");

        // Someone else, the table in the project.
        reader = readerIn(projectId, readerId);
        const others: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.getList(
              listRequest({ select: SMS_LOG_SELECT }),
              res,
            );
          },
        );

        expect(sentList!.count.toNumber()).toBe(4);
        for (const read of readsOf(others, "SmsLog")) {
          expect(read.pool).toBe("primary");
        }

        // Someone else, the table in another project.
        reader = readerIn(otherProjectId, readerId);
        const elsewhere: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.getList(
              listRequest({ select: SMS_LOG_SELECT }),
              res,
            );
          },
        );

        expect(sentList!.count.toNumber()).toBe(3);
        for (const read of readsOf(elsewhere, "SmsLog")) {
          expect(read.pool).toBe("replica");
        }

        expect(
          ReadReplicaRouting.getStats().keptOnPrimaryForWrites,
        ).toBeGreaterThanOrEqual(3);
      });

      test("once the window has passed, the writer's reads are the replica's again", async () => {
        const created: SmsLog = new SmsLog();
        created.projectId = new ObjectID(projectId);
        created.toNumber = new Phone("+15550000004");
        created.status = SmsStatus.Sending;

        await smsLogService.create({
          data: created,
          props: readerIn(projectId, writerId),
        });
        await waitForStandbyToCatchUp();

        reader = readerIn(projectId, writerId);
        clockOffset = ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS;

        const statements: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.getList(
              listRequest({ select: SMS_LOG_SELECT }),
              res,
            );
          },
        );

        expect(sentList!.count.toNumber()).toBe(4);
        for (const read of readsOf(statements, "SmsLog")) {
          expect(read.pool).toBe("replica");
        }
      });

      test("a job's update of a row, a project not given, keeps the reads of the table in the row's project on the primary", async () => {
        const rows: Array<{ _id: string }> = await plain.query(
          `SELECT "_id" FROM "${schema}"."SmsLog" WHERE "projectId" = $1 LIMIT 1`,
          [projectId],
        );
        const id: string = rows[0]!._id;

        await smsLogService.updateOneById({
          id: new ObjectID(id),
          data: { status: SmsStatus.Delivered },
          props: { isRoot: true },
        });

        const statements: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.getList(
              listRequest({
                query: { status: SmsStatus.Delivered },
                select: SMS_LOG_SELECT,
              }),
              res,
            );
          },
        );

        expect(sentList!.count.toNumber()).toBe(1);
        for (const read of readsOf(statements, "SmsLog")) {
          expect(read.pool).toBe("primary");
        }

        // The other project's: the replica's.
        reader = readerIn(otherProjectId);
        const elsewhere: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.count(listRequest({ select: SMS_LOG_SELECT }), res);
          },
        );
        expect(readsOf(elsewhere, "SmsLog")[0]!.pool).toBe("replica");
      });

      test("a job's bulk create keeps the reads of the table in each of its rows' projects on the primary", async () => {
        const rows: Array<SmsLog> = [projectId, otherProjectId].map(
          (tenantId: string): SmsLog => {
            const row: SmsLog = new SmsLog();
            row.projectId = new ObjectID(tenantId);
            row.toNumber = new Phone("+15550000005");
            row.status = SmsStatus.Sending;
            return row;
          },
        );

        await smsLogService.createMany({
          items: rows,
          props: { isRoot: true },
        });

        for (const tenantId of [projectId, otherProjectId]) {
          reader = readerIn(tenantId);

          const statements: Array<RecordedStatement> = await statementsOf(
            async () => {
              await smsLogApi.count(
                listRequest({ select: SMS_LOG_SELECT }),
                res,
              );
            },
          );

          expect(sentCount).toBe(4);
          expect(readsOf(statements, "SmsLog")[0]!.pool).toBe("primary");
        }
      });

      test("a job's delete keeps the reads of the table in its rows' project on the primary", async () => {
        await smsLogService.deleteBy({
          query: { projectId: new ObjectID(otherProjectId) },
          limit: 1,
          skip: 0,
          props: { isRoot: true },
        });

        reader = readerIn(otherProjectId);

        const statements: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.count(listRequest({ select: SMS_LOG_SELECT }), res);
          },
        );

        expect(sentCount).toBe(2);
        expect(readsOf(statements, "SmsLog")[0]!.pool).toBe("primary");
      });

      test("without Valkey, every read is the primary's", async () => {
        valkeyConnected = false;

        const statements: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.getList(
              listRequest({ select: SMS_LOG_SELECT }),
              res,
            );
          },
        );

        expect(sentList!.count.toNumber()).toBe(3);
        expect(lagQueriesOf(statements)).toHaveLength(0);
        for (const read of readsOf(statements, "SmsLog")) {
          expect(read.pool).toBe("primary");
        }
        expect(ReadReplicaRouting.getStats().keptOnPrimaryForMarks).toBe(1);
      });

      test("a read across projects, or by no one, is the primary's", async () => {
        for (const props of [
          { ...readerIn(projectId), isMultiTenantRequest: true },
          { isRoot: true, tenantId: new ObjectID(projectId) },
        ] as Array<DatabaseCommonInteractionProps>) {
          reader = props;

          const statements: Array<RecordedStatement> = await statementsOf(
            async () => {
              await smsLogApi.count(
                listRequest({ select: SMS_LOG_SELECT }),
                res,
              );
            },
          );

          expect(readsOf(statements, "SmsLog")[0]!.pool).toBe("primary");
        }

        expect(valkey.calls).toBe(0);
      });
    });

    describeStandby("with a streaming standby as the replica", () => {
      let standbyAdmin: DataSource;

      beforeAll(async () => {
        standbyAdmin = new DataSource({
          type: "postgres",
          host: STANDBY_HOST,
          port: STANDBY_PORT,
          username: USERNAME,
          password: PASSWORD,
          database: DATABASE_NAME,
        });
        await standbyAdmin.initialize();
      });

      afterAll(async () => {
        if (standbyAdmin?.isInitialized) {
          await standbyAdmin.query(`SELECT pg_wal_replay_resume()`);
          await standbyAdmin.destroy();
        }
      });

      test("the replica's runner reaches the standby, which says it is caught up", async () => {
        const runner: PostgresQueryRunner = replicated.createQueryRunner(
          "slave",
        ) as PostgresQueryRunner;

        try {
          const rows: Array<{ inRecovery: boolean }> = await runner.query(
            `SELECT pg_is_in_recovery() AS "inRecovery"`,
          );
          expect(rows[0]!.inRecovery).toBe(true);
          await expect(ReadReplicaRouting.isCaughtUp(runner)).resolves.toBe(
            true,
          );
        } finally {
          await runner.release();
        }
      });

      test("a standby whose replay is paused, further behind than MAX_LAG_IN_MS, serves no read: the primary answers, with the row the standby lacks", async () => {
        await standbyAdmin.query(`SELECT pg_wal_replay_pause()`);

        try {
          // A row nobody marked: written straight to the primary.
          await insertSmsLog(plain, otherProjectId);

          await waitForStandby(
            ReadReplicaRouting.LAG_QUERY,
            (rows: Array<Record<string, unknown>>): boolean => {
              const lag: unknown = rows[0]?.["lagInMs"];
              return (
                lag !== null &&
                lag !== undefined &&
                Number(lag) > ReadReplicaRouting.MAX_LAG_IN_MS
              );
            },
          );

          const onStandby: Array<{ count: string }> = await standbyAdmin.query(
            `SELECT COUNT(*)::text AS "count" FROM "${schema}"."SmsLog" WHERE "projectId" = $1`,
            [otherProjectId],
          );
          expect(onStandby[0]!.count).toBe("3");

          reader = readerIn(otherProjectId);
          const statements: Array<RecordedStatement> = await statementsOf(
            async () => {
              await smsLogApi.getList(
                listRequest({ select: SMS_LOG_SELECT }),
                res,
              );
            },
          );

          expect(sentList!.list).toHaveLength(4);
          expect(sentList!.count.toNumber()).toBe(4);
          expect(lagQueriesOf(statements)).toHaveLength(2);
          for (const read of readsOf(statements, "SmsLog")) {
            expect(read.pool).toBe("primary");
          }
          expect(ReadReplicaRouting.getStats().keptOnPrimaryForLag).toBe(2);
          expect(
            PostgresAppInstance.getReadReplicaFallbackStats().fallbackCount,
          ).toBe(0);
        } finally {
          await standbyAdmin.query(`SELECT pg_wal_replay_resume()`);
        }

        await waitForStandbyToCatchUp();

        const caughtUp: Array<RecordedStatement> = await statementsOf(
          async () => {
            await smsLogApi.getList(
              listRequest({ select: SMS_LOG_SELECT }),
              res,
            );
          },
        );

        expect(sentList!.count.toNumber()).toBe(4);
        for (const read of readsOf(caughtUp, "SmsLog")) {
          expect(read.pool).toBe("replica");
        }
      });

      test("a standby cut off from its primary serves no read, even one that says it has replayed all it received", async () => {
        const settings: Array<{ primary_conninfo: string }> =
          await standbyAdmin.query(`SHOW primary_conninfo`);
        const conninfo: string = settings[0]!.primary_conninfo;

        await standbyAdmin.query(`ALTER SYSTEM SET primary_conninfo = ''`);
        await standbyAdmin.query(`SELECT pg_reload_conf()`);

        try {
          /*
           * Its WAL receiver gone. Cut off between two records - the
           * primary quiet - it says it has replayed all it received, and
           * a measure of its lag that trusted that would say 0 however far
           * behind it falls; cut off in the middle of one - the primary
           * busy - it never replays the rest. Either way how far behind it
           * is cannot be known, and it serves nothing.
           */
          await waitForStandby(
            `SELECT COUNT(*)::int AS "receivers" FROM pg_stat_wal_receiver`,
            (rows: Array<Record<string, unknown>>): boolean => {
              return rows[0]?.["receivers"] === 0;
            },
          );

          const lag: Array<{ lagInMs: unknown }> = await standbyAdmin.query(
            ReadReplicaRouting.LAG_QUERY,
          );
          expect(lag[0]!.lagInMs).toBeNull();

          const statements: Array<RecordedStatement> = await statementsOf(
            async () => {
              await smsLogApi.getList(
                listRequest({ select: SMS_LOG_SELECT }),
                res,
              );
            },
          );

          expect(sentList!.count.toNumber()).toBe(3);
          expect(lagQueriesOf(statements)).toHaveLength(2);
          for (const read of readsOf(statements, "SmsLog")) {
            expect(read.pool).toBe("primary");
          }
          expect(ReadReplicaRouting.getStats().keptOnPrimaryForLag).toBe(2);
        } finally {
          await standbyAdmin.query(
            `ALTER SYSTEM SET primary_conninfo = '${conninfo.replace(/'/g, "''")}'`,
          );
          await standbyAdmin.query(`SELECT pg_reload_conf()`);
        }

        await waitForStandby(
          `SELECT status FROM pg_stat_wal_receiver`,
          (rows: Array<Record<string, unknown>>): boolean => {
            return rows[0]?.["status"] === "streaming";
          },
        );
        await waitForStandbyToCatchUp();
      });
    });
  },
);
