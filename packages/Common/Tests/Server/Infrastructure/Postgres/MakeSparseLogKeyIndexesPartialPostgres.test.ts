import Entities from "../../../../Models/DatabaseModels/Index";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { MakeSparseLogKeyIndexesPartial1809188580000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188580000-MakeSparseLogKeyIndexesPartial";
import logger from "../../../../Server/Utils/Logger";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import IndexEntriesWritten from "./IndexEntriesWritten";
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
import { DataSource, DefaultNamingStrategy, QueryRunner } from "typeorm";

/*
 * THE NOTIFICATION AND ON-CALL LOGS INDEX ONLY THE KEYS A ROW SETS, ON
 * POSTGRES (#12207).
 *
 * A log row names the one or two records it is about and holds NULL in its
 * other keys, and a B-tree indexes NULL too: each row was written into the
 * full index of every key. This copies the twelve logs
 * MakeSparseLogKeyIndexesPartial1809188580000 changes, puts back the
 * indexes main had - a full index on each key, and the ones that go -
 * fills each copy with rows that set one key of each kind (the on-call
 * notifications: the record that paged, and the channel), and then:
 *
 *   - reads from the WAL the index entries a row written adds, and those
 *     of a page sent and of its status moved (pg_walinspect: Postgres
 *     counts no index inserts), and counts the entries each row has;
 *   - plans the database's own statement for each key when the record it
 *     names is deleted, planned generic as the database plans it;
 *   - runs the migration on the copies, as it is, and does all of it again;
 *   - plans the reads by a key the dashboard sends (the logs of one
 *     record), and the delete of a project or an execution log, whose own
 *     index went.
 *
 * Opt in with RUN_POSTGRES_SPARSE_LOG_INDEX_TESTS=true against a Postgres
 * 15 or later, as a superuser (pg_walinspect), the registered migrations
 * applied, e.g.
 *
 *   RUN_POSTGRES_SPARSE_LOG_INDEX_TESTS=true \
 *   SPARSE_LOG_INDEX_TEST_DATABASE_HOST=127.0.0.1 \
 *   SPARSE_LOG_INDEX_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Infrastructure/Postgres/MakeSparseLogKeyIndexesPartialPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Only the
 * tables' definitions and indexes are copied from public, into a uniquely
 * named schema that is dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SPARSE_LOG_INDEX_TESTS"] === "true"
    ? describe
    : describe.skip;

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

interface Dropped {
  column: string;
  // The composite that leads with the column, or none: nothing reads by it.
  servedBy: Array<string> | null;
}

interface Log {
  table: string;
  // Each set of keys a row sets exactly one of.
  setsOneOf: Array<Array<string>>;
  // Keys every row sets, and how many values each takes.
  dense: Record<string, number>;
  // The indexes that go with none in their place.
  dropped: Array<Dropped>;
}

const PROJECTS: number = 50;
const EXECUTION_LOGS: number = 1000;

const LOGS: ReadonlyArray<Log> = [
  {
    table: "UserOnCallLogTimeline",
    setsOneOf: [TRIGGERED_BY, CHANNELS],
    dense: { onCallDutyPolicyExecutionLogId: EXECUTION_LOGS },
    dropped: [
      { column: "projectId", servedBy: ["projectId", "status"] },
      {
        column: "onCallDutyPolicyExecutionLogId",
        servedBy: ["onCallDutyPolicyExecutionLogId", "status"],
      },
    ],
  },
  {
    table: "UserOnCallLog",
    setsOneOf: [TRIGGERED_BY],
    dense: {},
    dropped: [],
  },
  {
    table: "OnCallDutyPolicyExecutionLog",
    setsOneOf: [TRIGGERED_BY],
    dense: {},
    dropped: [],
  },
  {
    table: "OnCallDutyPolicyExecutionLogTimeline",
    setsOneOf: [TRIGGERED_BY],
    dense: { onCallDutyPolicyExecutionLogId: EXECUTION_LOGS },
    dropped: [
      { column: "projectId", servedBy: ["projectId", "createdAt"] },
      {
        column: "onCallDutyPolicyExecutionLogId",
        servedBy: ["onCallDutyPolicyExecutionLogId", "createdAt"],
      },
    ],
  },
  {
    table: "EmailLog",
    setsOneOf: [[...RECORDS, "projectSmtpConfigId"]],
    dense: {},
    dropped: [
      { column: "projectId", servedBy: ["projectId", "createdAt"] },
      { column: "fromEmail", servedBy: null },
    ],
  },
  {
    table: "SmsLog",
    setsOneOf: [[...RECORDS, "userOnCallLogTimelineId"]],
    dense: {},
    dropped: [
      { column: "projectId", servedBy: ["projectId", "createdAt"] },
      { column: "fromNumber", servedBy: null },
    ],
  },
  {
    table: "CallLog",
    setsOneOf: [[...RECORDS, "userOnCallLogTimelineId"]],
    dense: {},
    dropped: [
      { column: "projectId", servedBy: ["projectId", "createdAt"] },
      { column: "fromNumber", servedBy: null },
    ],
  },
  {
    table: "WhatsAppLog",
    setsOneOf: [[...RECORDS, "userOnCallLogTimelineId"]],
    dense: {},
    dropped: [
      { column: "projectId", servedBy: ["projectId", "createdAt"] },
      { column: "fromNumber", servedBy: null },
      { column: "whatsAppCostInUSDCents", servedBy: null },
    ],
  },
  {
    table: "TelegramLog",
    setsOneOf: [RECORDS],
    dense: {},
    dropped: [{ column: "telegramCostInUSDCents", servedBy: null }],
  },
  {
    table: "WorkspaceNotificationLog",
    setsOneOf: [[...RECORDS, "alertEpisodeId", "incidentEpisodeId"]],
    dense: {},
    dropped: [{ column: "projectId", servedBy: ["projectId", "createdAt"] }],
  },
  {
    table: "PushNotificationLog",
    setsOneOf: [RECORDS],
    dense: {},
    dropped: [{ column: "projectId", servedBy: ["projectId", "createdAt"] }],
  },
  {
    table: "WebhookLog",
    setsOneOf: [RECORDS],
    dense: {},
    dropped: [],
  },
];

// Rows in each copy; each key value names a handful of them.
const ROWS: number = 6000;
const VALUES_PER_KEY: number = 300;

// The rows the WAL is read for: one of each log, then a page.
const WRITTEN_ON_MAIN: number = ROWS + 1;
const PAGE_ON_MAIN: number = ROWS + 2;
const WRITTEN_WITH_MIGRATION: number = ROWS + 3;
const PAGE_WITH_MIGRATION: number = ROWS + 4;

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

// pg_get_indexdef's " ON <table> USING ", to point at the copy.
const ON_TABLE: RegExp = / ON (?:public\.)?"?\w+"? USING /;

// Any value: a generic plan does not depend on it.
const ANY_ID: string = "00000000-0000-0000-0000-000000000000";

function sparseKeysOf(log: Log): Array<string> {
  return log.setsOneOf.flat();
}

function droppedColumnsOf(log: Log): Array<string> {
  return log.dropped.map((dropped: Dropped): string => {
    return dropped.column;
  });
}

/*
 * The entries a row has, and a write adds, no more: one per sparse key but
 * the one of each set it sets, and one per index that went.
 */
function fewerPerRow(log: Log): number {
  return sparseKeysOf(log).length - log.setsOneOf.length + log.dropped.length;
}

function partialIndexOf(table: string, column: string): string {
  return NAMING.indexName(table, [column], `"${column}" IS NOT NULL`);
}

function fullIndexOf(table: string, column: string): string {
  return NAMING.indexName(table, [column]);
}

interface IndexRow {
  name: string;
  columns: string;
  predicate: string | null;
  isValid: boolean;
  method: string;
}

interface Page {
  sent: number;
  statusMoved: number;
}

interface Measured {
  written: Map<string, number>;
  held: Map<string, number>;
  page: Page;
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

function indexesUsedBy(plan: JSONObject): Array<string> {
  return nodesOf(plan)
    .filter((node: JSONObject): boolean => {
      return typeof node["Index Name"] === "string";
    })
    .map((node: JSONObject): string => {
      return node["Index Name"] as string;
    });
}

function readsWholeTable(plan: JSONObject): boolean {
  return nodesOf(plan).some((node: JSONObject): boolean => {
    return node["Node Type"] === "Seq Scan";
  });
}

describePostgres(
  "The notification and on-call logs index only the keys a row sets, on Postgres (#12207)",
  () => {
    const schema: string = `sparse_log_indexes_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    let database: DataSource;
    let entriesWritten: IndexEntriesWritten;

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    const copyOf: (table: string) => string = (table: string): string => {
      return `"${schema}"."${table}"`;
    };

    // A copy's indexes: name, columns in order, WHERE as Postgres prints it.
    const indexesOf: (table: string) => Promise<Array<IndexRow>> = async (
      table: string,
    ): Promise<Array<IndexRow>> => {
      return await query(
        `SELECT ic.relname AS name,
                (SELECT string_agg(a.attname, ',' ORDER BY k.position)
                   FROM unnest(i.indkey) WITH ORDINALITY AS k(attnum, position)
                   JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
                ) AS columns,
                pg_get_expr(i.indpred, i.indrelid) AS predicate,
                i.indisvalid AS "isValid",
                am.amname AS method
           FROM pg_index i
           JOIN pg_class ic ON ic.oid = i.indexrelid
           JOIN pg_am am ON am.oid = ic.relam
          WHERE i.indrelid = $1::regclass
          ORDER BY 1`,
        [copyOf(table)],
      );
    };

    // public's indexes on the twelve logs, which the suite never changes.
    const publicIndexes: () => Promise<Array<string>> = async (): Promise<
      Array<string>
    > => {
      return (
        await query(
          `SELECT c.relname || '.' || ic.relname AS name
             FROM pg_index i
             JOIN pg_class c ON c.oid = i.indrelid
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE c.relnamespace = 'public'::regnamespace
              AND c.relname = ANY($1::text[])
            ORDER BY 1`,
          [
            LOGS.map((log: Log): string => {
              return log.table;
            }),
          ],
        )
      ).map((row: { name: string }): string => {
        return row.name;
      });
    };

    /*
     * Rows from..to of a log, a minute apart, each setting one key of each
     * set the log has and every dense key, and the columns `extra` gives.
     */
    const writeRows: (
      log: Log,
      from: number,
      to: number,
      extra?: Record<string, string>,
    ) => Promise<void> = async (
      log: Log,
      from: number,
      to: number,
      extra: Record<string, string> = {},
    ): Promise<void> => {
      const values: Record<string, string> = {
        _id: `md5('${log.table}-' || n)::uuid`,
        createdAt: `timestamptz '2026-01-01' + n * interval '1 minute'`,
        updatedAt: `timestamptz '2026-01-01' + n * interval '1 minute'`,
        version: "1",
        projectId: `md5('Project-' || (n % ${PROJECTS}))::uuid`,
      };

      for (const [key, count] of Object.entries(log.dense)) {
        values[key] = `md5('${key}-' || (n % ${count}))::uuid`;
      }

      for (const set of log.setsOneOf) {
        set.forEach((key: string, slot: number) => {
          values[key] =
            `CASE WHEN n % ${set.length} = ${slot} THEN md5('${key}-' || ((n / ${set.length}) % ${VALUES_PER_KEY}))::uuid END`;
        });
      }

      Object.assign(values, extra);

      await query(
        `INSERT INTO ${copyOf(log.table)} (${Object.keys(values)
          .map((column: string): string => {
            return `"${column}"`;
          })
          .join(", ")})
         SELECT ${Object.values(values).join(", ")}
           FROM generate_series(${from}, ${to}) AS n`,
      );
    };

    /*
     * The entries the copy's rows have in its B-trees, a row on average:
     * every row in each full index, the rows that match in a partial one.
     * (A BRIN index summarizes pages, not rows.)
     */
    const entriesPerRow: (table: string) => Promise<number> = async (
      table: string,
    ): Promise<number> => {
      let entries: number = 0;

      for (const index of await indexesOf(table)) {
        if (index.method !== "btree") {
          continue;
        }

        entries += (
          await query(
            `SELECT count(*)::int AS count FROM ${copyOf(table)} WHERE ${index.predicate || "true"}`,
          )
        )[0].count;
      }

      const rows: number = (
        await query(`SELECT count(*)::int AS count FROM ${copyOf(table)}`)
      )[0].count;

      return entries / rows;
    };

    /*
     * The entries each log's rows have, and those that one more row
     * written adds, and a page sent and its status moved, from the WAL.
     */
    const measure: (
      written: number,
      page: number,
    ) => Promise<Measured> = async (
      written: number,
      page: number,
    ): Promise<Measured> => {
      const measured: Measured = {
        written: new Map<string, number>(),
        held: new Map<string, number>(),
        page: { sent: 0, statusMoved: 0 },
      };

      for (const log of LOGS) {
        measured.held.set(log.table, await entriesPerRow(log.table));
        measured.written.set(
          log.table,
          await entriesWritten.totalOf(copyOf(log.table), () => {
            return writeRows(log, written, written);
          }),
        );
      }

      const timeline: Log = LOGS[0]!;

      // A page goes out Sending, and is Sent once the provider takes it.
      measured.page.sent = await entriesWritten.totalOf(
        copyOf(timeline.table),
        () => {
          return writeRows(timeline, page, page, { status: "'Sending'" });
        },
      );
      measured.page.statusMoved = await entriesWritten.totalOf(
        copyOf(timeline.table),
        () => {
          return query(
            `UPDATE ${copyOf(timeline.table)} SET "status" = 'Sent'
                WHERE "_id" = md5('${timeline.table}-' || ${page})::uuid`,
          );
        },
      );

      return measured;
    };

    // The database's own statement for a key when the record it names goes.
    const planOfDelete: (
      table: string,
      column: string,
      action: string,
    ) => Promise<JSONObject> = async (
      table: string,
      column: string,
      action: string,
    ): Promise<JSONObject> => {
      const statement: string =
        action === "CASCADE"
          ? `DELETE FROM ONLY ${copyOf(table)} WHERE $1 OPERATOR(pg_catalog.=) "${column}"`
          : `UPDATE ONLY ${copyOf(table)} SET "${column}" = NULL WHERE $1 OPERATOR(pg_catalog.=) "${column}"`;

      await query("SET plan_cache_mode = force_generic_plan");
      await query(`PREPARE key_of_delete(uuid) AS ${statement}`);

      try {
        const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
          await query(
            `EXPLAIN (FORMAT JSON) EXECUTE key_of_delete('${ANY_ID}')`,
          );

        return rows[0]!["QUERY PLAN"][0]!.Plan;
      } finally {
        await query("DEALLOCATE key_of_delete");
        await query("SET plan_cache_mode = auto");
      }
    };

    const explain: (sql: string) => Promise<JSONObject> = async (
      sql: string,
    ): Promise<JSONObject> => {
      const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
        await query(`EXPLAIN (FORMAT JSON) ${sql}`);

      return rows[0]!["QUERY PLAN"][0]!.Plan;
    };

    // What the database does to a log row when the record its key names goes.
    const actions: Map<string, string> = new Map<string, string>();

    const actionOf: (table: string, column: string) => string = (
      table: string,
      column: string,
    ): string => {
      const action: string | undefined = actions.get(`${table}.${column}`);

      if (!action) {
        throw new Error(`${table}.${column} is not a foreign key in public.`);
      }

      return action;
    };

    // Measured on main's indexes, before the migration runs on the copies.
    let onMain: Measured | undefined;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host: process.env["SPARSE_LOG_INDEX_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["SPARSE_LOG_INDEX_TEST_DATABASE_PORT"] ||
            process.env["DATABASE_PORT"] ||
            5432,
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["SPARSE_LOG_INDEX_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        // One connection, its search_path on the copies.
        extra: { options: `-c search_path=${schema}`, max: 1 },
      });
      await database.initialize();
      await query(`CREATE SCHEMA "${schema}"`);
      entriesWritten = await IndexEntriesWritten.install(database, schema);

      const keys: Array<{ table: string; column: string; action: string }> =
        await query(
          `SELECT child.relname::text AS "table", a.attname::text AS "column",
                  CASE c.confdeltype WHEN 'c' THEN 'CASCADE' WHEN 'n' THEN 'SET NULL'
                       ELSE c.confdeltype::text END AS action
             FROM pg_constraint c
             JOIN pg_class child ON child.oid = c.conrelid
             JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1]
            WHERE c.contype = 'f' AND child.relnamespace = 'public'::regnamespace
              AND array_length(c.conkey, 1) = 1`,
        );

      for (const key of keys) {
        actions.set(`${key.table}.${key.column}`, key.action);
      }

      for (const log of LOGS) {
        await query(
          `CREATE TABLE ${copyOf(log.table)} (LIKE public."${log.table}" INCLUDING ALL EXCLUDING INDEXES)`,
        );

        // public's indexes, under their own names: the plans name them.
        const definitions: Array<{ definition: string }> = await query(
          `SELECT pg_get_indexdef(indexrelid) AS definition
             FROM pg_index WHERE indrelid = $1::regclass`,
          [`public."${log.table}"`],
        );

        for (const { definition } of definitions) {
          if (!ON_TABLE.test(definition)) {
            throw new Error(
              `Cannot copy an index of ${log.table}: ${definition}`,
            );
          }

          await query(
            definition.replace(ON_TABLE, ` ON ${copyOf(log.table)} USING `),
          );
        }

        // A fixture names only what the statements touch.
        const required: Array<{ column_name: string }> = await query(
          `SELECT column_name FROM information_schema.columns
            WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'
              AND column_name <> '_id'`,
          [schema, log.table],
        );

        for (const column of required) {
          await query(
            `ALTER TABLE ${copyOf(log.table)} ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
          );
        }

        // Main's indexes, whatever public has now: a full one on each key, and those that go.
        for (const column of sparseKeysOf(log)) {
          await query(
            `DROP INDEX IF EXISTS "${schema}"."${partialIndexOf(log.table, column)}"`,
          );
        }

        for (const column of [...sparseKeysOf(log), ...droppedColumnsOf(log)]) {
          await query(
            `CREATE INDEX IF NOT EXISTS "${fullIndexOf(log.table, column)}" ON ${copyOf(log.table)} ("${column}")`,
          );
        }

        await writeRows(log, 0, ROWS - 1);
        await query(`ANALYZE ${copyOf(log.table)}`);
      }
      // Copying, indexing and filling twelve tables outlasts the 60 s default on a busy runner.
    }, 600_000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(() => {
      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("every key the migration makes partial is one the database deletes by, or clears, when the record it names goes", () => {
      for (const log of LOGS) {
        for (const column of sparseKeysOf(log)) {
          expect({
            key: `${log.table}.${column}`,
            action: actions.get(`${log.table}.${column}`),
          }).toEqual({
            key: `${log.table}.${column}`,
            action: expect.stringMatching(/^(CASCADE|SET NULL)$/),
          });
        }
      }
    });

    describe("without the migration, as main had it", () => {
      test("each key has its full index, under the name TypeORM gave it", async () => {
        for (const log of LOGS) {
          const indexes: Array<IndexRow> = await indexesOf(log.table);

          for (const column of [
            ...sparseKeysOf(log),
            ...droppedColumnsOf(log),
          ]) {
            expect({
              column: `${log.table}.${column}`,
              indexes: indexes
                .filter((index: IndexRow): boolean => {
                  return index.columns === column;
                })
                .map((index: IndexRow) => {
                  return { name: index.name, predicate: index.predicate };
                }),
            }).toEqual({
              column: `${log.table}.${column}`,
              indexes: [
                { name: fullIndexOf(log.table, column), predicate: null },
              ],
            });
          }
        }
      });

      test("a row written adds an entry to the index of every key, set or not: 27 for a page sent, 26 more as its status moves, 19 for an email", async () => {
        onMain = await measure(WRITTEN_ON_MAIN, PAGE_ON_MAIN);

        // The page sent also joins the index of the pages still Sending.
        expect(onMain.page).toEqual({ sent: 27, statusMoved: 26 });
        /*
         * An email's 19 include its "createdAt" B-tree, which the daily
         * purge by age reads since #12736 in place of a BRIN index, which
         * held no entry a row.
         */
        expect(onMain.written.get("EmailLog")).toBe(19);
        expect(onMain.held.get("UserOnCallLogTimeline")).toBe(26);
        expect(onMain.held.get("EmailLog")).toBe(19);
      });

      test("the database's own statement for each key reads its full index", async () => {
        for (const log of LOGS) {
          for (const column of sparseKeysOf(log)) {
            expect({
              key: `${log.table}.${column}`,
              indexes: indexesUsedBy(
                await planOfDelete(
                  log.table,
                  column,
                  actionOf(log.table, column),
                ),
              ),
            }).toEqual({
              key: `${log.table}.${column}`,
              indexes: [fullIndexOf(log.table, column)],
            });
          }
        }
      });
    });

    describe("the migration", () => {
      test("builds each partial index and drops each index it replaces or that goes, online, on the copies, as it is", async () => {
        const runner: QueryRunner = database.createQueryRunner();
        const dropIndex: typeof OnlineDdl.dropIndex =
          OnlineDdl.dropIndex.bind(OnlineDdl);
        const publicIndexesBefore: Array<string> = await publicIndexes();

        /*
         * Its builds name a table alone, the copy on this search_path; its
         * DROP INDEX statements name public's indexes: these copies' instead.
         */
        jest.spyOn(OnlineDdl, "dropIndex").mockImplementation(((
          queryRunner: QueryRunner,
          statement: string,
        ): Promise<void> => {
          return dropIndex(
            queryRunner,
            statement.split(`"public".`).join(`"${schema}".`),
          );
        }) as typeof OnlineDdl.dropIndex);

        try {
          await runner.connect();
          await new MakeSparseLogKeyIndexesPartial1809188580000().up(runner);
        } finally {
          await runner.release();
        }

        expect(await publicIndexes()).toEqual(publicIndexesBefore);

        for (const log of LOGS) {
          const indexes: Array<IndexRow> = await indexesOf(log.table);

          for (const column of sparseKeysOf(log)) {
            expect({
              key: `${log.table}.${column}`,
              indexes: indexes
                .filter((index: IndexRow): boolean => {
                  return index.columns === column;
                })
                .map((index: IndexRow) => {
                  return {
                    name: index.name,
                    predicate: index.predicate,
                    isValid: index.isValid,
                  };
                }),
            }).toEqual({
              key: `${log.table}.${column}`,
              indexes: [
                {
                  name: partialIndexOf(log.table, column),
                  predicate: `("${column}" IS NOT NULL)`,
                  isValid: true,
                },
              ],
            });
          }

          for (const column of droppedColumnsOf(log)) {
            expect({
              column: `${log.table}.${column}`,
              indexes: indexes.filter((index: IndexRow): boolean => {
                return index.columns === column;
              }),
            }).toEqual({ column: `${log.table}.${column}`, indexes: [] });
          }
        }
        // Over two hundred online builds and drops, each waiting for the others' transactions.
      }, 600_000);
    });

    describe("with the migration", () => {
      test("a row written adds an entry only to the indexes of the keys it sets: 12 for a page sent, 11 more as its status moves, 6 for an email", async () => {
        const withMigration: Measured = await measure(
          WRITTEN_WITH_MIGRATION,
          PAGE_WITH_MIGRATION,
        );

        for (const log of LOGS) {
          expect({
            table: log.table,
            fewerWritten:
              onMain!.written.get(log.table)! -
              withMigration.written.get(log.table)!,
            fewerHeld:
              onMain!.held.get(log.table)! - withMigration.held.get(log.table)!,
          }).toEqual({
            table: log.table,
            fewerWritten: fewerPerRow(log),
            fewerHeld: fewerPerRow(log),
          });
        }

        expect(withMigration.page).toEqual({ sent: 12, statusMoved: 11 });
        // Its "createdAt" B-tree among them (#12736).
        expect(withMigration.written.get("EmailLog")).toBe(6);
        expect(withMigration.held.get("UserOnCallLogTimeline")).toBe(11);
        expect(withMigration.held.get("EmailLog")).toBe(6);
      });

      test("the database's own statement for each key reads its partial index, never the whole table", async () => {
        for (const log of LOGS) {
          for (const column of sparseKeysOf(log)) {
            const plan: JSONObject = await planOfDelete(
              log.table,
              column,
              actionOf(log.table, column),
            );

            expect({
              key: `${log.table}.${column}`,
              indexes: indexesUsedBy(plan),
              readsWholeTable: readsWholeTable(plan),
            }).toEqual({
              key: `${log.table}.${column}`,
              indexes: [partialIndexOf(log.table, column)],
              readsWholeTable: false,
            });
          }
        }
      });

      test("the logs of one record, newest first, are read through its key's partial index", async () => {
        for (const log of LOGS) {
          for (const column of sparseKeysOf(log)) {
            const plan: JSONObject = await explain(
              `SELECT "_id" FROM ${copyOf(log.table)}
                WHERE "projectId" = md5('Project-0')::uuid
                  AND "${column}" = md5('${column}-0')::uuid
                ORDER BY "createdAt" DESC LIMIT 10`,
            );

            // With a project's index too, at times (a BitmapAnd): its own key's is the one it needs.
            expect({
              key: `${log.table}.${column}`,
              readsItsKeysIndex: indexesUsedBy(plan).includes(
                partialIndexOf(log.table, column),
              ),
              readsWholeTable: readsWholeTable(plan),
            }).toEqual({
              key: `${log.table}.${column}`,
              readsItsKeysIndex: true,
              readsWholeTable: false,
            });
          }
        }
      });

      test("deleting a project, or an execution log, reads the composite that leads with its key, now its own index is gone", async () => {
        for (const log of LOGS) {
          for (const dropped of log.dropped) {
            if (!dropped.servedBy) {
              continue;
            }

            const plan: JSONObject = await planOfDelete(
              log.table,
              dropped.column,
              actionOf(log.table, dropped.column),
            );

            expect({
              key: `${log.table}.${dropped.column}`,
              indexes: indexesUsedBy(plan),
              readsWholeTable: readsWholeTable(plan),
            }).toEqual({
              key: `${log.table}.${dropped.column}`,
              indexes: [NAMING.indexName(log.table, dropped.servedBy)],
              readsWholeTable: false,
            });
          }
        }
      });
    });
  },
);
