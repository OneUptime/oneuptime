import Entities from "../../../../Models/DatabaseModels/Index";
import UserOnCallLog from "../../../../Models/DatabaseModels/UserOnCallLog";
import UserTotpAuth from "../../../../Models/DatabaseModels/UserTotpAuth";
import UserWebAuthn from "../../../../Models/DatabaseModels/UserWebAuthn";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import { AddTwoFactorAndForeignKeyIndexes1809188550000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188550000-AddTwoFactorAndForeignKeyIndexes";
import UserOnCallLogService from "../../../../Server/Services/UserOnCallLogService";
import UserTotpAuthService from "../../../../Server/Services/UserTotpAuthService";
import UserTwoFactorBackupCodeService from "../../../../Server/Services/UserTwoFactorBackupCodeService";
import UserWebAuthnService from "../../../../Server/Services/UserWebAuthnService";
import logger from "../../../../Server/Utils/Logger";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import { JSONObject } from "../../../../Types/JSON";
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
import crypto from "crypto";
import { DataSource, Logger as TypeOrmLogger, QueryRunner } from "typeorm";

/*
 * TWO-FACTOR SIGN-IN, A PERSON'S ON-CALL LOGS, AND THE DELETES THAT REACH
 * THE LOGS READ AN INDEX, ON POSTGRES (#12206).
 *
 * Which index a read can use only a database answers. So this copies the
 * tables AddTwoFactorAndForeignKeyIndexes1809188550000 indexes from a
 * database migrated to the current head, without those indexes - main as it
 * was - fills them as a server that has run for a while has them, and asks
 * Postgres how it runs:
 *
 *   - each sign-in's read of the person's authenticator apps and security
 *     keys (fetchTotpAuthList, as the sign-in sends it);
 *   - a person's On-Call Logs: the page's read, newest first, and its count;
 *   - the database's own query when a user, a team, an on-call schedule, an
 *     exception, an escalation rule, a threat intelligence feed, a security
 *     event connection, a playbook run or a monitor is deleted: the rows
 *     that name it are deleted (ON DELETE CASCADE) or cleared (SET NULL).
 *     Planned generic, as the database plans it, and run for real, with
 *     each copy's sequential scans counted (pg_stat_user_tables);
 *
 * then runs the migration on the copy, as it is, and asks again. Without
 * the indexes each of those reads its whole table; with them each reads
 * its index, and answers the same. The backup codes' count is read through
 * ("userId", "codeHash") both times, which is why the migration builds no
 * index on them.
 *
 * Opt in with RUN_POSTGRES_FOREIGN_KEY_INDEX_TESTS=true against a database
 * the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_FOREIGN_KEY_INDEX_TESTS=true \
 *   FOREIGN_KEY_INDEX_TEST_DATABASE_HOST=127.0.0.1 \
 *   FOREIGN_KEY_INDEX_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Infrastructure/Postgres/AddTwoFactorAndForeignKeyIndexesPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Only the
 * tables' definitions are copied from public, into a uniquely named schema
 * that is dropped afterwards; every row is synthetic, and the tables the
 * keys name are stand-ins holding an id alone. One connection, so a
 * statement's counts are flushed before they are read
 * (pg_stat_force_next_flush).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_FOREIGN_KEY_INDEX_TESTS"] === "true"
    ? describe
    : describe.skip;

/*
 * A foreign key the migration indexes: the log, its column, the table whose
 * delete reaches it and what the database does then, and the index built.
 */
interface IndexedKey {
  table: string;
  column: string;
  parent: string;
  action: "CASCADE" | "SET NULL";
  index: string;
}

const INDEXED_KEYS: ReadonlyArray<IndexedKey> = [
  {
    table: "UserTotpAuth",
    column: "userId",
    parent: "User",
    action: "CASCADE",
    index: "IDX_8c94bc539b77568f698068160a",
  },
  {
    table: "UserWebAuthn",
    column: "userId",
    parent: "User",
    action: "CASCADE",
    index: "IDX_e7a7d2869a90899c5f76ec997c",
  },
  {
    table: "UserOnCallLog",
    column: "userId",
    parent: "User",
    action: "CASCADE",
    index: "IDX_dcf65f8a3ef4b100b1df62b318",
  },
  {
    table: "UserOnCallLog",
    column: "userBelongsToTeamId",
    parent: "Team",
    action: "SET NULL",
    index: "IDX_b8fbf144b2bbfa1c7e402fcc05",
  },
  {
    table: "UserOnCallLog",
    column: "onCallDutyScheduleId",
    parent: "OnCallDutyPolicySchedule",
    action: "SET NULL",
    index: "IDX_d14288d35f9086642c4871cc6f",
  },
  {
    table: "UserOnCallLogTimeline",
    column: "userBelongsToTeamId",
    parent: "Team",
    action: "SET NULL",
    index: "IDX_f38e7bc678da783f06e009e3ed",
  },
  {
    table: "OnCallDutyPolicyExecutionLog",
    column: "acknowledgedByTeamId",
    parent: "Team",
    action: "SET NULL",
    index: "IDX_326a53d5625296c7218797592a",
  },
  {
    table: "OnCallDutyPolicyExecutionLogTimeline",
    column: "userBelongsToTeamId",
    parent: "Team",
    action: "SET NULL",
    index: "IDX_035b71c3b6da2e153e52271f7e",
  },
  {
    table: "OnCallDutyPolicyExecutionLogTimeline",
    column: "onCallDutyScheduleId",
    parent: "OnCallDutyPolicySchedule",
    action: "SET NULL",
    index: "IDX_84ebdf902c6f62dadf18e16c8a",
  },
  {
    table: "TelemetryExceptionActivity",
    column: "assigneeTeamId",
    parent: "Team",
    action: "SET NULL",
    index: "IDX_2ca0e8f1a16a20be5d84296ba8",
  },
  {
    table: "TelemetryExceptionActivity",
    column: "relatedTelemetryExceptionId",
    parent: "TelemetryException",
    action: "SET NULL",
    index: "IDX_009e49a14c2ab2a89266a37dc5",
  },
  {
    table: "IncomingCallLogItem",
    column: "incomingCallPolicyEscalationRuleId",
    parent: "IncomingCallPolicyEscalationRule",
    action: "SET NULL",
    index: "IDX_905dd4b6f626b46450042090bc",
  },
  {
    table: "SecurityDetection",
    column: "threatIntelFeedId",
    parent: "ThreatIntelFeed",
    action: "SET NULL",
    index: "IDX_f7aae7e792012dbdce9a06a054",
  },
  {
    table: "SecurityDetection",
    column: "securityEventConnectionId",
    parent: "SecurityEventConnection",
    action: "SET NULL",
    index: "IDX_1729bcd26dbddbe8568f95e9dd",
  },
  {
    table: "SecurityBlock",
    column: "securityPlaybookRunId",
    parent: "SecurityPlaybookRun",
    action: "SET NULL",
    index: "IDX_a9c64dd418798c6f5a47e6a057",
  },
  {
    table: "NetworkDeviceLink",
    column: "monitorId",
    parent: "Monitor",
    action: "SET NULL",
    index: "IDX_3f4c3963de330e775c13cfd177",
  },
  {
    table: "NetworkSiteLink",
    column: "monitorId",
    parent: "Monitor",
    action: "SET NULL",
    index: "IDX_5861a01e82c29a5adc64d4603f",
  },
];

// The index on the person's On-Call Logs leads with userId, then createdAt.
const ON_CALL_LOG_PAGE_INDEX: string = "IDX_dcf65f8a3ef4b100b1df62b318";

// The backup codes' index, there before the migration: ("userId", "codeHash").
const BACKUP_CODE_TABLE: string = "UserTwoFactorBackupCode";

// The tables copied: the logs, and the backup codes.
const LOG_TABLES: ReadonlyArray<string> = [
  ...new Set<string>(
    INDEXED_KEYS.map((key: IndexedKey): string => {
      return key.table;
    }),
  ),
  BACKUP_CODE_TABLE,
];

// The tables the keys name: a stand-in each, an id alone.
const PARENT_TABLES: ReadonlyArray<string> = [
  ...new Set<string>(
    INDEXED_KEYS.map((key: IndexedKey): string => {
      return key.parent;
    }),
  ),
];

// Rows in each log, and how many of each table the keys name.
const ROWS: number = 20000;
const PAGES_OF_ON_CALL: number = 40000;
const PEOPLE: number = 10000;
const PEOPLE_PAGED: number = 2000;
const PARENTS: number = 200;

// One project holds nine pages in ten: a busy project's On-Call Logs.
const BUSY_PROJECT: string = "Project-0";
const OTHER_PROJECTS: number = 19;

/*
 * The person whose sign-in and On-Call Logs are read: two authenticator
 * apps and two security keys, both verified, ten backup codes of which
 * three are used, and twenty pages, eighteen of them in the busy project.
 */
const PERSON: number = 1230;

// Deleted while the logs have no index on their keys; then with them.
const DELETED_WITHOUT: number = 3;
const DELETED_WITH: number = 4;

// What each log's key column holds in row n: the parent named in 1 row in 10.
function keyOf(key: IndexedKey, slot: number): string {
  if (key.parent === "User") {
    return key.table === "UserOnCallLog"
      ? `md5('User-' || (n % ${PEOPLE_PAGED}))::uuid`
      : `md5('User-' || (n % ${PEOPLE}))::uuid`;
  }

  return `CASE WHEN n % 10 = ${slot} THEN md5('${key.parent}-' || ((n / 10) % ${PARENTS}))::uuid END`;
}

function idOf(table: string, n: number): string {
  /*
   * md5('<table>-<n>')::uuid, as the seed writes it, from Node: Postgres
   * prints the md5's 32 hex digits as a uuid.
   */
  const hex: string = crypto
    .createHash("md5")
    .update(`${table}-${n}`)
    .digest("hex");

  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

interface Captured {
  sql: string;
  parameters: Array<unknown>;
}

interface IndexRow {
  name: string;
  columns: string;
  predicate: string | null;
  isValid: boolean;
}

interface ScanCounts {
  [table: string]: { sequential: number; index: number };
}

const SELECT_STATEMENT: RegExp = /^\s*SELECT\b/i;

/*
 * Records the statements the services send while `capturing` is on, so the
 * test plans exactly those, with their parameters.
 */
class CapturingLogger implements TypeOrmLogger {
  public capturing: boolean = false;
  public captured: Array<Captured> = [];

  public logQuery(query: string, parameters?: Array<unknown>): void {
    if (this.capturing) {
      this.captured.push({ sql: query, parameters: parameters || [] });
    }
  }

  public logQueryError(): void {
    return undefined;
  }

  public logQuerySlow(): void {
    return undefined;
  }

  public logSchemaBuild(): void {
    return undefined;
  }

  public logMigration(): void {
    return undefined;
  }

  public log(): void {
    return undefined;
  }
}

// Every node of a plan, depth first.
function nodesOf(plan: JSONObject): Array<JSONObject> {
  return [
    plan,
    ...((plan["Plans"] as Array<JSONObject> | undefined) || []).flatMap(
      (child: JSONObject): Array<JSONObject> => {
        return nodesOf(child);
      },
    ),
  ];
}

// A node that reads a table or an index: "Seq Scan", "Index Scan", ...
const SCAN_NODE: RegExp = /Scan$/;

// How a plan reads `table`: "Seq Scan", "Index Scan using IDX_...", ...
function readsOf(plan: JSONObject, table: string): Array<string> {
  return nodesOf(plan)
    .filter((node: JSONObject): boolean => {
      return (
        SCAN_NODE.test(node["Node Type"] as string) &&
        (node["Relation Name"] === table ||
          node["Node Type"] === "Bitmap Index Scan")
      );
    })
    .map((node: JSONObject): string => {
      return typeof node["Index Name"] === "string"
        ? `${node["Node Type"] as string} using ${node["Index Name"] as string}`
        : (node["Node Type"] as string);
    });
}

function indexesUsedBy(plan: JSONObject): Array<string> {
  return nodesOf(plan)
    .filter((node: JSONObject): boolean => {
      return typeof node["Index Name"] === "string";
    })
    .map((node: JSONObject): string => {
      return node["Index Name"] as string;
    });
}

function nodeTypesOf(plan: JSONObject): Array<string> {
  return nodesOf(plan).map((node: JSONObject): string => {
    return node["Node Type"] as string;
  });
}

describePostgres(
  "Two-factor sign-in, a person's On-Call Logs and the deletes that reach the logs read an index, on Postgres (#12206)",
  () => {
    const schema: string = `foreign_key_indexes_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    const captureLogger: CapturingLogger = new CapturingLogger();
    let database: DataSource;

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    // A table's indexes: name, columns in order, WHERE as Postgres prints it.
    const indexesOf: (quotedTable: string) => Promise<Array<IndexRow>> = async (
      quotedTable: string,
    ): Promise<Array<IndexRow>> => {
      return await query(
        `SELECT ic.relname AS name,
                  (SELECT string_agg(a.attname, ',' ORDER BY k.position)
                     FROM unnest(i.indkey) WITH ORDINALITY AS k(attnum, position)
                     JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
                  ) AS columns,
                  pg_get_expr(i.indpred, i.indrelid) AS predicate,
                  i.indisvalid AS "isValid"
             FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass
            ORDER BY 1`,
        [quotedTable],
      );
    };

    // The columns and WHERE the migration's index on a key has.
    const shapeOf: (key: IndexedKey) => {
      columns: string;
      predicate: string | null;
    } = (key: IndexedKey): { columns: string; predicate: string | null } => {
      if (key.index === ON_CALL_LOG_PAGE_INDEX) {
        return { columns: "userId,createdAt", predicate: null };
      }

      if (key.action === "CASCADE") {
        return { columns: key.column, predicate: null };
      }

      return {
        columns: key.column,
        predicate: `("${key.column}" IS NOT NULL)`,
      };
    };

    // The SELECTs one call sends that read `table`.
    const selectsOf: (
      table: string,
      run: () => Promise<unknown>,
    ) => Promise<{ statements: Array<Captured>; answer: unknown }> = async (
      table: string,
      run: () => Promise<unknown>,
    ): Promise<{ statements: Array<Captured>; answer: unknown }> => {
      captureLogger.captured = [];
      captureLogger.capturing = true;

      let answer: unknown;

      try {
        answer = await run();
      } finally {
        captureLogger.capturing = false;
      }

      return {
        statements: captureLogger.captured.filter(
          (statement: Captured): boolean => {
            return (
              SELECT_STATEMENT.test(statement.sql) &&
              statement.sql.includes(`"${table}"`)
            );
          },
        ),
        answer,
      };
    };

    const explain: (
      statement: Captured,
      options?: string,
    ) => Promise<JSONObject> = async (
      statement: Captured,
      options?: string,
    ): Promise<JSONObject> => {
      const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
        await query(
          `EXPLAIN (${options || ""}FORMAT JSON) ${statement.sql}`,
          statement.parameters,
        );

      return rows[0]!["QUERY PLAN"][0]!.Plan;
    };

    /*
     * The database's own statement for a key when the row it names is
     * deleted, planned generic, as it plans it.
     */
    const planOfDelete: (key: IndexedKey) => Promise<JSONObject> = async (
      key: IndexedKey,
    ): Promise<JSONObject> => {
      const statement: string =
        key.action === "CASCADE"
          ? `DELETE FROM ONLY "${schema}"."${key.table}" WHERE $1 OPERATOR(pg_catalog.=) "${key.column}"`
          : `UPDATE ONLY "${schema}"."${key.table}" SET "${key.column}" = NULL WHERE $1 OPERATOR(pg_catalog.=) "${key.column}"`;

      await query("SET plan_cache_mode = force_generic_plan");
      await query(`PREPARE key_of_delete(uuid) AS ${statement}`);

      try {
        const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
          await query(
            `EXPLAIN (FORMAT JSON) EXECUTE key_of_delete('${idOf(key.parent, 0)}')`,
          );

        return rows[0]!["QUERY PLAN"][0]!.Plan;
      } finally {
        await query("DEALLOCATE key_of_delete");
        await query("SET plan_cache_mode = auto");
      }
    };

    // Each copy's scans so far, every statement before flushed first.
    const scanCounts: () => Promise<ScanCounts> =
      async (): Promise<ScanCounts> => {
        await query("SELECT pg_stat_force_next_flush()");
        await query("SELECT pg_stat_clear_snapshot()");

        const rows: Array<{
          relname: string;
          sequential: number;
          index: number;
        }> = await query(
          `SELECT relname, seq_scan::int AS sequential, COALESCE(idx_scan, 0)::int AS index
             FROM pg_stat_user_tables WHERE schemaname = $1`,
          [schema],
        );

        const counts: ScanCounts = {};

        for (const row of rows) {
          counts[row.relname] = {
            sequential: row.sequential,
            index: row.index,
          };
        }

        return counts;
      };

    // What deleting row n of each table the keys name does to each log.
    const deleteEachParent: (n: number) => Promise<
      Array<{
        parent: string;
        table: string;
        sequential: number;
        index: number;
      }>
    > = async (
      n: number,
    ): Promise<
      Array<{
        parent: string;
        table: string;
        sequential: number;
        index: number;
      }>
    > => {
      const scans: Array<{
        parent: string;
        table: string;
        sequential: number;
        index: number;
      }> = [];

      for (const parent of PARENT_TABLES) {
        const before: ScanCounts = await scanCounts();

        await query(`DELETE FROM "${schema}"."${parent}" WHERE "_id" = $1`, [
          idOf(parent, n),
        ]);

        const after: ScanCounts = await scanCounts();

        for (const table of new Set<string>(
          INDEXED_KEYS.filter((key: IndexedKey): boolean => {
            return key.parent === parent;
          }).map((key: IndexedKey): string => {
            return key.table;
          }),
        )) {
          scans.push({
            parent,
            table,
            sequential: after[table]!.sequential - before[table]!.sequential,
            index: after[table]!.index - before[table]!.index,
          });
        }
      }

      return scans;
    };

    // How many rows of each log name row n of the table its key names.
    const rowsNaming: (n: number) => Promise<Map<IndexedKey, number>> = async (
      n: number,
    ): Promise<Map<IndexedKey, number>> => {
      const counts: Map<IndexedKey, number> = new Map<IndexedKey, number>();

      for (const key of INDEXED_KEYS) {
        const rows: Array<{ count: number }> = await query(
          `SELECT count(*)::int AS count FROM "${schema}"."${key.table}" WHERE "${key.column}" = $1`,
          [idOf(key.parent, n)],
        );
        counts.set(key, rows[0]!.count);
      }

      return counts;
    };

    // How many rows each log holds.
    const rowsOfLogs: () => Promise<Map<string, number>> = async (): Promise<
      Map<string, number>
    > => {
      const counts: Map<string, number> = new Map<string, number>();

      for (const table of LOG_TABLES) {
        const rows: Array<{ count: number }> = await query(
          `SELECT count(*)::int AS count FROM "${schema}"."${table}"`,
        );
        counts.set(table, rows[0]!.count);
      }

      return counts;
    };

    /*
     * Deleting row n of each table the keys name leaves no row naming it,
     * and takes away exactly the rows that went with their user: the rows a
     * delete clears (SET NULL) stay.
     */
    const expectEachDeleteDone: (data: {
      n: number;
      namingBefore: Map<IndexedKey, number>;
      rowsBefore: Map<string, number>;
    }) => Promise<void> = async (data: {
      n: number;
      namingBefore: Map<IndexedKey, number>;
      rowsBefore: Map<string, number>;
    }): Promise<void> => {
      const namingAfter: Map<IndexedKey, number> = await rowsNaming(data.n);
      const rowsAfter: Map<string, number> = await rowsOfLogs();

      for (const key of INDEXED_KEYS) {
        expect({
          key: `${key.table}.${key.column}`,
          naming: namingAfter.get(key),
        }).toEqual({ key: `${key.table}.${key.column}`, naming: 0 });
      }

      for (const table of LOG_TABLES) {
        const goneWithTheirUser: number = INDEXED_KEYS.filter(
          (key: IndexedKey): boolean => {
            return key.table === table && key.action === "CASCADE";
          },
        ).reduce((sum: number, key: IndexedKey): number => {
          return sum + data.namingBefore.get(key)!;
        }, 0);

        expect({ table, rows: rowsAfter.get(table) }).toEqual({
          table,
          rows:
            data.rowsBefore.get(table)! -
            goneWithTheirUser -
            (table === BACKUP_CODE_TABLE ? 10 : 0),
        });
      }
    };

    // The sign-in's read of a person's authenticators, as it sends it.
    const signInLookups: (person: string) => Promise<{
      totp: { statements: Array<Captured>; answer: unknown };
      webAuthn: { statements: Array<Captured>; answer: unknown };
      backupCodes: { statements: Array<Captured>; answer: unknown };
    }> = async (
      person: string,
    ): Promise<{
      totp: { statements: Array<Captured>; answer: unknown };
      webAuthn: { statements: Array<Captured>; answer: unknown };
      backupCodes: { statements: Array<Captured>; answer: unknown };
    }> => {
      const userId: ObjectID = new ObjectID(person);

      return {
        totp: await selectsOf("UserTotpAuth", async () => {
          const found: Array<UserTotpAuth> = await UserTotpAuthService.findBy({
            query: { userId: userId, isVerified: true },
            select: { _id: true, userId: true, name: true },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            props: { isRoot: true },
          });
          return found
            .map((item: UserTotpAuth): string => {
              return item.id!.toString();
            })
            .sort();
        }),
        webAuthn: await selectsOf("UserWebAuthn", async () => {
          const found: Array<UserWebAuthn> = await UserWebAuthnService.findBy({
            query: { userId: userId, isVerified: true },
            select: { _id: true, userId: true, name: true, isPasskey: true },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            props: { isRoot: true },
          });
          return found
            .map((item: UserWebAuthn): string => {
              return item.id!.toString();
            })
            .sort();
        }),
        backupCodes: await selectsOf(BACKUP_CODE_TABLE, async () => {
          return await UserTwoFactorBackupCodeService.countUnusedForUser({
            userId: userId,
          });
        }),
      };
    };

    // The person's On-Call Logs: the page's first page, then its count.
    const onCallLogsPage: () => Promise<{
      page: { statements: Array<Captured>; answer: unknown };
      count: { statements: Array<Captured>; answer: unknown };
    }> = async (): Promise<{
      page: { statements: Array<Captured>; answer: unknown };
      count: { statements: Array<Captured>; answer: unknown };
    }> => {
      const projectId: ObjectID = new ObjectID(idOf("Project", 0));
      const userId: ObjectID = new ObjectID(idOf("User", PERSON));

      return {
        page: await selectsOf("UserOnCallLog", async () => {
          const found: Array<UserOnCallLog> = await UserOnCallLogService.findBy(
            {
              query: { projectId: projectId, userId: userId },
              select: {
                _id: true,
                createdAt: true,
                status: true,
                statusMessage: true,
                userNotificationEventType: true,
              },
              limit: 10,
              skip: 0,
              props: { isRoot: true },
            },
          );
          return found.map((item: UserOnCallLog): string => {
            return item.id!.toString();
          });
        }),
        count: await selectsOf("UserOnCallLog", async () => {
          return (
            await UserOnCallLogService.countBy({
              query: { projectId: projectId, userId: userId },
              props: { isRoot: true },
            })
          ).toNumber();
        }),
      };
    };

    // What main answered, without the indexes, to compare with after.
    let signInWithout: Awaited<ReturnType<typeof signInLookups>>;
    let pageWithout: Awaited<ReturnType<typeof onCallLogsPage>>;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["FOREIGN_KEY_INDEX_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["FOREIGN_KEY_INDEX_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["FOREIGN_KEY_INDEX_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        logging: true,
        logger: captureLogger,
        // One connection: a statement's counts are flushed before it answers.
        extra: { options: `-c search_path=${schema}`, max: 1 },
      });
      await database.initialize();
      await query(`CREATE SCHEMA "${schema}"`);

      expect((await query("SELECT current_schema()"))[0].current_schema).toBe(
        schema,
      );

      for (const table of LOG_TABLES) {
        await query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );

        // A fixture names only what the statements touch.
        const required: Array<{ column_name: string }> = await query(
          `SELECT column_name FROM information_schema.columns
            WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'
              AND column_name <> '_id'`,
          [schema, table],
        );

        for (const column of required) {
          await query(
            `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
          );
        }
      }

      /*
       * Main as it was: the copies without the migration's indexes, which
       * LIKE copied under names of their own.
       */
      for (const key of INDEXED_KEYS) {
        const shape: { columns: string; predicate: string | null } =
          shapeOf(key);

        for (const copied of await indexesOf(`"${schema}"."${key.table}"`)) {
          if (
            copied.columns === shape.columns &&
            copied.predicate === shape.predicate
          ) {
            await query(`DROP INDEX "${schema}"."${copied.name}"`);
          }
        }
      }

      for (const parent of PARENT_TABLES) {
        await query(
          `CREATE TABLE "${schema}"."${parent}" ("_id" uuid PRIMARY KEY)`,
        );
        await query(
          `INSERT INTO "${schema}"."${parent}" ("_id")
           SELECT md5('${parent}-' || k)::uuid
             FROM generate_series(0, ${parent === "User" ? PEOPLE - 1 : PARENTS - 1}) AS k`,
        );
      }

      // The logs, a row a minute, each key naming its parent as above.
      for (const table of LOG_TABLES) {
        const keys: Array<IndexedKey> = INDEXED_KEYS.filter(
          (key: IndexedKey): boolean => {
            return key.table === table;
          },
        );
        const columns: Array<string> = [
          `"_id"`,
          `"createdAt"`,
          `"updatedAt"`,
          `"version"`,
        ];
        const values: Array<string> = [
          `md5('${table}-' || n)::uuid`,
          `timestamptz '2026-01-01' + n * interval '1 minute'`,
          `timestamptz '2026-01-01' + n * interval '1 minute'`,
          "1",
        ];

        keys.forEach((key: IndexedKey, position: number) => {
          columns.push(`"${key.column}"`);
          values.push(keyOf(key, position + 1));
        });

        let rows: number = ROWS;

        if (table === "UserOnCallLog") {
          rows = PAGES_OF_ON_CALL;
          columns.push(`"projectId"`);
          values.push(
            `CASE WHEN (n / ${PEOPLE_PAGED}) % 10 = 9 THEN md5('Project-' || (1 + n % ${OTHER_PROJECTS}))::uuid ELSE md5('${BUSY_PROJECT}')::uuid END`,
          );
        }

        if (table === "UserTotpAuth" || table === "UserWebAuthn") {
          // Most verified; one in five set up and never confirmed.
          columns.push(`"isVerified"`, `"name"`);
          values.push(`n % 5 <> 4`, `'Authenticator ' || n`);
        }

        if (table === "UserWebAuthn") {
          columns.push(`"credentialId"`, `"isPasskey"`);
          values.push(`'credential-' || n`, `n % 2 = 0`);
        }

        if (table === BACKUP_CODE_TABLE) {
          // Ten codes each, three of them used.
          columns.push(`"userId"`, `"codeHash"`, `"usedAt"`);
          values.push(
            `md5('User-' || (n % ${PEOPLE}))::uuid`,
            `md5('code-' || n)`,
            `CASE WHEN n / ${PEOPLE} < 3 THEN timestamptz '2026-06-01' END`,
          );
          rows = PEOPLE * 10;
        }

        await query(
          `INSERT INTO "${schema}"."${table}" (${columns.join(", ")})
           SELECT ${values.join(", ")} FROM generate_series(0, ${rows - 1}) AS n`,
        );
      }

      /*
       * Each key as the migrated database has it - ON DELETE CASCADE or SET
       * NULL, as the first test checks - pointing at its stand-in. The
       * backup codes go with their user, as they do there.
       */
      for (const [position, key] of [
        ...INDEXED_KEYS,
        {
          table: BACKUP_CODE_TABLE,
          column: "userId",
          parent: "User",
          action: "CASCADE",
          index: "",
        } as IndexedKey,
      ].entries()) {
        await query(
          `ALTER TABLE "${schema}"."${key.table}" ADD CONSTRAINT "key_${position}" FOREIGN KEY ("${key.column}") REFERENCES "${schema}"."${key.parent}" ("_id") ON DELETE ${key.action}`,
        );
      }

      for (const table of [...LOG_TABLES, ...PARENT_TABLES]) {
        await query(`ANALYZE "${schema}"."${table}"`);
      }
      // Copying and filling every table outlasts the 60 s default on a busy runner.
    }, 600_000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(() => {
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);

      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    describe("the migrated database", () => {
      test("carries each index the migration builds, valid, with the columns and WHERE it says", async () => {
        for (const key of INDEXED_KEYS) {
          const found: Array<IndexRow> = (
            await indexesOf(`public."${key.table}"`)
          ).filter((index: IndexRow): boolean => {
            return index.name === key.index;
          });

          expect({ key: `${key.table}.${key.column}`, found }).toEqual({
            key: `${key.table}.${key.column}`,
            found: [{ name: key.index, ...shapeOf(key), isValid: true }],
          });
        }
      });

      test("and each key it serves goes with, or is cleared with, the row it names, as the copies here do", async () => {
        const actions: Array<{
          table: string;
          column: string;
          parent: string;
          action: string;
        }> = await query(
          `SELECT child.relname::text AS "table", a.attname::text AS "column",
                  parent.relname::text AS parent,
                  CASE c.confdeltype WHEN 'c' THEN 'CASCADE' WHEN 'n' THEN 'SET NULL' ELSE c.confdeltype::text END AS action
             FROM pg_constraint c
             JOIN pg_class child ON child.oid = c.conrelid
             JOIN pg_class parent ON parent.oid = c.confrelid
             JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1]
            WHERE c.contype = 'f' AND child.relnamespace = 'public'::regnamespace
              AND array_length(c.conkey, 1) = 1`,
        );

        for (const key of INDEXED_KEYS) {
          expect(
            actions
              .filter((row: { table: string; column: string }): boolean => {
                return row.table === key.table && row.column === key.column;
              })
              .map((row: { parent: string; action: string }): string => {
                return `${row.parent} ${row.action}`;
              }),
          ).toEqual([`${key.parent} ${key.action}`]);
        }
      });
    });

    /*
     * In order: the copies as main had them; then the migration builds its
     * indexes on them; then the same reads and deletes again.
     */
    describe("without the indexes, as main had them", () => {
      test("the copies have none of them", async () => {
        for (const key of INDEXED_KEYS) {
          const shape: { columns: string; predicate: string | null } =
            shapeOf(key);

          expect(
            (await indexesOf(`"${schema}"."${key.table}"`)).filter(
              (index: IndexRow): boolean => {
                return (
                  index.columns === shape.columns &&
                  index.predicate === shape.predicate
                );
              },
            ),
          ).toEqual([]);
        }
      });

      test("two-factor sign-in reads every authenticator app and every security key there is", async () => {
        signInWithout = await signInLookups(idOf("User", PERSON));

        for (const [table, lookup] of [
          ["UserTotpAuth", signInWithout.totp],
          ["UserWebAuthn", signInWithout.webAuthn],
        ] as const) {
          expect(lookup.statements).toHaveLength(1);
          expect(readsOf(await explain(lookup.statements[0]!), table)).toEqual([
            "Seq Scan",
          ]);
        }

        // The person's own: two of each, both verified.
        expect((signInWithout.totp.answer as Array<string>).length).toBe(2);
        expect((signInWithout.webAuthn.answer as Array<string>).length).toBe(2);
      });

      test("the backup codes are counted through (userId, codeHash) already", async () => {
        expect(signInWithout.backupCodes.statements).toHaveLength(1);
        expect(signInWithout.backupCodes.answer).toBe(7);

        const plan: JSONObject = await explain(
          signInWithout.backupCodes.statements[0]!,
        );
        const used: Array<string> = indexesUsedBy(plan);

        expect(used).toHaveLength(1);
        expect(
          (await indexesOf(`"${schema}"."${BACKUP_CODE_TABLE}"`)).find(
            (index: IndexRow): boolean => {
              return index.name === used[0];
            },
          )?.columns,
        ).toBe("userId,codeHash");
        expect(readsOf(plan, BACKUP_CODE_TABLE)).not.toContain("Seq Scan");
      });

      test("a person's On-Call Logs read other people's pages too, then sort them", async () => {
        pageWithout = await onCallLogsPage();

        expect(pageWithout.page.statements).toHaveLength(1);

        const plan: JSONObject = await explain(
          pageWithout.page.statements[0]!,
          "ANALYZE, BUFFERS, ",
        );

        expect(indexesUsedBy(plan)).not.toContain(ON_CALL_LOG_PAGE_INDEX);

        /*
         * The busy project's pages, read and then sorted - or, since the
         * logs' B-tree on "createdAt" (#12736), which the copies carry,
         * every project's pages walked newest first through it, and the
         * pages of one moment put in order of id. Either way nothing bounds
         * the read by the person: other people's pages are read, and thrown
         * away, to find theirs.
         */
        expect(
          nodeTypesOf(plan).filter((type: string): boolean => {
            return type === "Sort" || type === "Incremental Sort";
          }),
        ).toHaveLength(1);
        for (const node of nodesOf(plan)) {
          expect(String(node["Index Cond"] || "")).not.toContain('"userId"');
        }
        expect(
          nodesOf(plan).reduce((removed: number, node: JSONObject): number => {
            return removed + Number(node["Rows Removed by Filter"] || 0);
          }, 0),
        ).toBeGreaterThan(0);

        // The person's 18 pages in the busy project, newest first.
        expect(pageWithout.page.answer as Array<string>).toHaveLength(10);
        expect(pageWithout.count.answer).toBe(18);
      });

      test("each delete's own statement reads its whole log", async () => {
        for (const key of INDEXED_KEYS) {
          expect({
            key: `${key.table}.${key.column}`,
            reads: readsOf(await planOfDelete(key), key.table),
          }).toEqual({
            key: `${key.table}.${key.column}`,
            reads: ["Seq Scan"],
          });
        }
      });

      test("deleting a user, a team, a schedule, an exception, an escalation rule, a feed, a connection, a playbook run or a monitor reads each log it reaches from end to end", async () => {
        const namingBefore: Map<IndexedKey, number> =
          await rowsNaming(DELETED_WITHOUT);
        const rowsBefore: Map<string, number> = await rowsOfLogs();

        // Each deleted row is named by a handful of rows of each log.
        for (const key of INDEXED_KEYS) {
          expect(namingBefore.get(key)).toBeGreaterThan(0);
        }

        const scans: Array<{
          parent: string;
          table: string;
          sequential: number;
          index: number;
        }> = await deleteEachParent(DELETED_WITHOUT);

        expect(scans).toHaveLength(INDEXED_KEYS.length);

        for (const scan of scans) {
          expect({
            parent: scan.parent,
            table: scan.table,
            sequential: scan.sequential,
          }).toEqual({ parent: scan.parent, table: scan.table, sequential: 1 });
        }

        await expectEachDeleteDone({
          n: DELETED_WITHOUT,
          namingBefore,
          rowsBefore,
        });
      });
    });

    describe("the migration", () => {
      test("builds each index online, on the copies, as it is", async () => {
        const runner: QueryRunner = database.createQueryRunner();

        try {
          await runner.connect();
          await new AddTwoFactorAndForeignKeyIndexes1809188550000().up(runner);
        } finally {
          await runner.release();
        }

        for (const key of INDEXED_KEYS) {
          expect(
            (await indexesOf(`"${schema}"."${key.table}"`)).filter(
              (index: IndexRow): boolean => {
                return index.name === key.index;
              },
            ),
          ).toEqual([{ name: key.index, ...shapeOf(key), isValid: true }]);
        }
      });

      // As each build counted its entries: read before a delete clears a key.
      test("each partial index holds only the rows that name one", async () => {
        for (const key of INDEXED_KEYS) {
          if (key.action !== "SET NULL") {
            continue;
          }

          const counts: Array<{
            entries: number;
            naming: number;
            rows: number;
          }> = await query(
            `SELECT (SELECT reltuples::int FROM pg_class WHERE oid = $1::regclass) AS entries,
                      (SELECT count(*)::int FROM "${schema}"."${key.table}" WHERE "${key.column}" IS NOT NULL) AS naming,
                      (SELECT count(*)::int FROM "${schema}"."${key.table}") AS rows`,
            [`"${schema}"."${key.index}"`],
          );

          expect({
            key: `${key.table}.${key.column}`,
            entries: counts[0]!.entries,
          }).toEqual({
            key: `${key.table}.${key.column}`,
            entries: counts[0]!.naming,
          });

          expect(counts[0]!.naming * 5).toBeLessThan(counts[0]!.rows);
        }
      });
    });

    describe("with the indexes", () => {
      test("two-factor sign-in reads the person's own rows through them, and finds the same", async () => {
        const signInWith: Awaited<ReturnType<typeof signInLookups>> =
          await signInLookups(idOf("User", PERSON));

        for (const [table, index, lookup] of [
          ["UserTotpAuth", "IDX_8c94bc539b77568f698068160a", signInWith.totp],
          [
            "UserWebAuthn",
            "IDX_e7a7d2869a90899c5f76ec997c",
            signInWith.webAuthn,
          ],
        ] as const) {
          expect(lookup.statements).toHaveLength(1);

          const plan: JSONObject = await explain(lookup.statements[0]!);

          expect(indexesUsedBy(plan)).toEqual([index]);
          expect(readsOf(plan, table)).not.toContain("Seq Scan");
        }

        expect(signInWith.totp.answer).toEqual(signInWithout.totp.answer);
        expect(signInWith.webAuthn.answer).toEqual(
          signInWithout.webAuthn.answer,
        );
        expect(signInWith.backupCodes.answer).toBe(
          signInWithout.backupCodes.answer,
        );
      });

      test("a person's On-Call Logs come newest first from (userId, createdAt), the project's pages never sorted, and the same page", async () => {
        const pageWith: Awaited<ReturnType<typeof onCallLogsPage>> =
          await onCallLogsPage();

        expect(pageWith.page.statements).toHaveLength(1);

        const plan: JSONObject = await explain(
          pageWith.page.statements[0]!,
          "ANALYZE, BUFFERS, ",
        );

        expect(indexesUsedBy(plan)).toEqual([ON_CALL_LOG_PAGE_INDEX]);
        expect(nodeTypesOf(plan)).not.toContain("Sort");

        /*
         * The page is ordered by ("createdAt" DESC, _id): the index hands the
         * person's pages over newest first, walked backward, and only pages
         * written at the same moment are put in order of id among themselves.
         */
        for (const node of nodesOf(plan)) {
          if (node["Node Type"] === "Incremental Sort") {
            expect(node["Presorted Key"]).toEqual(['"createdAt"']);
          }

          if (node["Index Name"] === ON_CALL_LOG_PAGE_INDEX) {
            expect(node["Scan Direction"]).toBe("Backward");
          }
        }
        expect(readsOf(plan, "UserOnCallLog")).not.toContain("Seq Scan");

        expect(pageWith.page.answer).toEqual(pageWithout.page.answer);
        expect(pageWith.count.answer).toBe(pageWithout.count.answer);

        // The count reads the person's entries too.
        expect(pageWith.count.statements).toHaveLength(1);
        expect(
          indexesUsedBy(await explain(pageWith.count.statements[0]!)),
        ).toContain(ON_CALL_LOG_PAGE_INDEX);
      });

      test("each delete's own statement reads through its index", async () => {
        for (const key of INDEXED_KEYS) {
          const plan: JSONObject = await planOfDelete(key);

          expect({
            key: `${key.table}.${key.column}`,
            indexes: indexesUsedBy(plan),
            sequential: readsOf(plan, key.table).includes("Seq Scan"),
          }).toEqual({
            key: `${key.table}.${key.column}`,
            indexes: [key.index],
            sequential: false,
          });
        }
      });

      test("deleting each reads no log from end to end, and still clears or deletes every row that names it", async () => {
        const namingBefore: Map<IndexedKey, number> =
          await rowsNaming(DELETED_WITH);
        const rowsBefore: Map<string, number> = await rowsOfLogs();

        for (const key of INDEXED_KEYS) {
          expect(namingBefore.get(key)).toBeGreaterThan(0);
        }

        const scans: Array<{
          parent: string;
          table: string;
          sequential: number;
          index: number;
        }> = await deleteEachParent(DELETED_WITH);

        for (const scan of scans) {
          expect({
            parent: scan.parent,
            table: scan.table,
            sequential: scan.sequential,
            readTheIndex: scan.index >= 1,
          }).toEqual({
            parent: scan.parent,
            table: scan.table,
            sequential: 0,
            readTheIndex: true,
          });
        }

        expect(scans).toHaveLength(INDEXED_KEYS.length);

        await expectEachDeleteDone({
          n: DELETED_WITH,
          namingBefore,
          rowsBefore,
        });
      });
    });
  },
);
