import Entities from "../../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import AlertService from "../../../../Server/Services/AlertService";
import IncidentService from "../../../../Server/Services/IncidentService";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import logger from "../../../../Server/Utils/Logger";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import PositiveNumber from "../../../../Types/PositiveNumber";
import UserType from "../../../../Types/UserType";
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
import { DataSource, QueryRunner, Logger as TypeOrmLogger } from "typeorm";

/*
 * REAL-POSTGRES EXPLAIN PLAN REGRESSION SUITE FOR ALERT & INCIDENT COUNT(*)
 * INDEXES (OptimizeAlertAndIncidentCountIndexes1809351000000, #11923).
 *
 * Verifies on a real PostgreSQL database migrated to HEAD that:
 *
 *   - public."Alert" and public."Incident" carry all four partial covering
 *     indexes (valid, exact key + INCLUDE columns, WHERE "deletedAt" IS NULL)
 *     and no longer carry the superseded non-partial (projectId, current*StateId)
 *     indexes;
 *   - single-project active/unresolved Alert and Incident counts use an
 *     Index Only Scan with Heap Fetches: 0 for BOTH admins and non-admin
 *     members subject to AlertPrivacyFilter / IncidentPrivacyFilter;
 *   - single-project all-records counts (both uncapped and CappedCount) use an
 *     Index Only Scan with Heap Fetches: 0 for BOTH admins and non-admin
 *     members;
 *   - multi-project active/created counts (both QueryHelper.anyOfIds as sent by
 *     DashboardHeaderCountsAPI / ActiveIncidentsQuery and the LEFT JOIN *State
 *     shape sent by Header.tsx live refreshes) use an Index Only Scan with
 *     Heap Fetches: 0;
 *   - capped existence checks (upTo: 1) stop after reading at most 2 index
 *     entries with Heap Fetches: 0;
 *   - building and dropping all four partial covering indexes via OnlineDdl
 *     succeeds cleanly and idempotently on non-empty tables.
 *
 * Opt in with RUN_POSTGRES_ALERT_INCIDENT_COUNT_INDEX_TESTS=true against a
 * Postgres migrated to the current head (Postgres Schema Drift workflow).
 * Only clones table structures into a unique schema dropped in afterAll;
 * public tables are never mutated.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_ALERT_INCIDENT_COUNT_INDEX_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = [
  "Alert",
  "AlertState",
  "AlertOwnerUser",
  "AlertOwnerTeam",
  "Incident",
  "IncidentState",
  "IncidentOwnerUser",
  "IncidentOwnerTeam",
  "TeamMember",
];

// 5 projects x 2,000 rows = 10,000 Alerts and 10,000 Incidents.
const PROJECT_COUNT: number = 5;
const RECORDS_PER_PROJECT: number = 2000;
const OWNED_PRIVATE_PER_PROJECT: number = 3;

const SETUP_TIMEOUT_MS: number = 300000;
const TEARDOWN_TIMEOUT_MS: number = 120000;

const NOW: Date = new Date("2026-12-10T10:00:00.000Z");

const SELECT_STATEMENT: RegExp = /^\s*SELECT/i;

interface IndexRow {
  name: string;
  keyColumns: string;
  allColumns: string;
  predicate: string | null;
  isValid: boolean;
}

interface Captured {
  sql: string;
  parameters: Array<unknown>;
}

interface TableScanNode {
  relation: string;
  nodeType: string;
  indexName: string | undefined;
  heapFetches: number | undefined;
  actualRows: number | undefined;
}

interface ProjectSeed {
  projectId: ObjectID;
  alertCreatedStateId: ObjectID;
  alertAckStateId: ObjectID;
  alertResolvedStateId: ObjectID;
  incidentCreatedStateId: ObjectID;
  incidentAckStateId: ObjectID;
  incidentResolvedStateId: ObjectID;
}

class CapturingLogger implements TypeOrmLogger {
  public capturing: boolean = false;
  public captured: Array<Captured> = [];

  public logQuery(query: string, parameters?: Array<unknown>): void {
    if (this.capturing) {
      this.captured.push({ sql: query, parameters: parameters || [] });
    }
  }

  public logQueryError(): void {}
  public logQuerySlow(): void {}
  public logSchemaBuild(): void {}
  public logMigration(): void {}
  public log(): void {}
}

function childrenOf(node: JSONObject): Array<JSONObject> {
  return (node["Plans"] as Array<JSONObject> | undefined) || [];
}

function scansOfTable(plan: JSONObject, table: string): Array<TableScanNode> {
  const scans: Array<TableScanNode> = [];
  const visit: (node: JSONObject) => void = (node: JSONObject): void => {
    if (node["Relation Name"] === table) {
      scans.push({
        relation: table,
        nodeType: node["Node Type"] as string,
        indexName: node["Index Name"] as string | undefined,
        heapFetches: node["Heap Fetches"] as number | undefined,
        actualRows: node["Actual Rows"] as number | undefined,
      });
    }

    for (const child of childrenOf(node)) {
      visit(child);
    }
  };
  visit(plan);
  return scans;
}

function findNode(plan: JSONObject, nodeType: string): JSONObject | undefined {
  if (plan["Node Type"] === nodeType) {
    return plan;
  }

  for (const child of childrenOf(plan)) {
    const found: JSONObject | undefined = findNode(child, nodeType);

    if (found) {
      return found;
    }
  }

  return undefined;
}

describePostgres(
  "Alert and Incident COUNT(*) partial covering indexes, on Postgres (#11923)",
  () => {
    const schema: string = `count_indexes_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    const captureLogger: CapturingLogger = new CapturingLogger();
    let database: DataSource;

    const PROJECTS: Array<ProjectSeed> = Array.from(
      { length: PROJECT_COUNT },
      (): ProjectSeed => {
        return {
          projectId: ObjectID.generate(),
          alertCreatedStateId: ObjectID.generate(),
          alertAckStateId: ObjectID.generate(),
          alertResolvedStateId: ObjectID.generate(),
          incidentCreatedStateId: ObjectID.generate(),
          incidentAckStateId: ObjectID.generate(),
          incidentResolvedStateId: ObjectID.generate(),
        };
      },
    );

    const MEMBER_ID: ObjectID = ObjectID.generate();

    function makeMemberProps(options: {
      projectIds: Array<ObjectID>;
      multiTenant: boolean;
      permission: Permission;
    }): DatabaseCommonInteractionProps {
      const tenantMap: NonNullable<
        DatabaseCommonInteractionProps["userTenantAccessPermission"]
      > = {};

      for (const projectId of options.projectIds) {
        tenantMap[projectId.toString()] = {
          projectId,
          permissions: [
            {
              permission: options.permission,
              labelIds: [],
              _type: "UserPermission",
            },
          ],
          _type: "UserTenantAccessPermission",
        };
      }

      return {
        userId: MEMBER_ID,
        userType: UserType.User,
        isRoot: false,
        isMasterAdmin: false,
        ...(options.multiTenant
          ? {
              isMultiTenantRequest: true,
              userGlobalAccessPermission: {
                projectIds: options.projectIds,
                globalPermissions: [],
                _type: "UserGlobalAccessPermission",
              },
            }
          : {
              tenantId: options.projectIds[0]!,
            }),
        userTenantAccessPermission: tenantMap,
      };
    }

    async function indexesOf(table: string): Promise<Array<IndexRow>> {
      return await database.query(
        `SELECT ic.relname AS name,
                (SELECT string_agg(a.attname, ',' ORDER BY k.position)
                   FROM unnest(i.indkey) WITH ORDINALITY AS k(attnum, position)
                   JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
                  WHERE k.position <= i.indnkeyatts
                ) AS "keyColumns",
                (SELECT string_agg(a.attname, ',' ORDER BY k.position)
                   FROM unnest(i.indkey) WITH ORDINALITY AS k(attnum, position)
                   JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
                ) AS "allColumns",
                pg_get_expr(i.indpred, i.indrelid) AS predicate,
                i.indisvalid AS "isValid"
           FROM pg_index i
           JOIN pg_class ic ON ic.oid = i.indexrelid
          WHERE i.indrelid = $1::regclass
          ORDER BY 1`,
        [table],
      );
    }

    async function cloneIndexName(
      table: "Alert" | "Incident",
      keyColumns: string,
      allColumns: string,
    ): Promise<string> {
      const matches: Array<IndexRow> = (
        await indexesOf(`"${schema}"."${table}"`)
      ).filter((index: IndexRow): boolean => {
        return (
          index.keyColumns === keyColumns &&
          index.allColumns === allColumns &&
          index.predicate === '("deletedAt" IS NULL)'
        );
      });

      expect(matches).toHaveLength(1);
      return matches[0]!.name;
    }

    async function captureTableReads<T>(
      table: "Alert" | "Incident",
      run: () => Promise<T>,
    ): Promise<{ result: T; reads: Array<Captured> }> {
      captureLogger.captured = [];
      captureLogger.capturing = true;
      let result: T;
      try {
        result = await run();
      } finally {
        captureLogger.capturing = false;
      }

      const reads: Array<Captured> = captureLogger.captured.filter(
        (statement: Captured): boolean => {
          return (
            SELECT_STATEMENT.test(statement.sql) &&
            statement.sql.includes(`"${schema}"."${table}"`)
          );
        },
      );

      return { result, reads };
    }

    async function explainAnalyze(
      statement: Captured,
      options: { disableSeqScan?: boolean } = {},
    ): Promise<JSONObject> {
      if (options.disableSeqScan) {
        await database.query("SET enable_seqscan = off");
      }
      try {
        const rows: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
          await database.query(
            `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) ${statement.sql}`,
            statement.parameters,
          );
        return rows[0]!["QUERY PLAN"][0]!.Plan;
      } finally {
        if (options.disableSeqScan) {
          await database.query("SET enable_seqscan = on");
        }
      }
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["ALERT_INCIDENT_COUNT_INDEX_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["ALERT_INCIDENT_COUNT_INDEX_TEST_DATABASE_PORT"] ||
            "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["ALERT_INCIDENT_COUNT_INDEX_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        logging: true,
        logger: captureLogger,
        extra: {
          options: `-c search_path=${schema},public`,
          max: 1,
        },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );

        const columns: Array<{ column_name: string }> = await database.query(
          `SELECT c.column_name FROM information_schema.columns c
           WHERE c.table_schema = $1 AND c.table_name = $2 AND c.is_nullable = 'NO'
             AND NOT EXISTS (
               SELECT 1 FROM pg_index i
               JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY (i.indkey)
               WHERE i.indrelid = format('%I.%I', $1::text, $2::text)::regclass
                 AND i.indisprimary AND a.attname = c.column_name
             )`,
          [schema, table],
        );
        if (columns.length > 0) {
          await database.query(
            `ALTER TABLE "${schema}"."${table}" ${columns
              .map((column: { column_name: string }): string => {
                return `ALTER COLUMN "${column.column_name}" DROP NOT NULL`;
              })
              .join(", ")}`,
          );
        }
      }

      /*
       * Seed 5 projects x 2,000 Alerts & 2,000 Incidents:
       *   - g % 25 = 0  -> Created state (80 rows/project)
       *   - g % 25 = 1  -> Acknowledged state (80 rows/project)
       *   - otherwise   -> Resolved state (1,840 rows/project)
       *   - g % 50 = 7  -> soft-deleted (40 rows/project, all Resolved so active counts stay crisp)
       *   - g % 10 = 0  -> private (200 rows/project; includes half of Created rows since 25 & 10 share multiples of 50)
       *   - First 3 private Created rows per project are owned directly by MEMBER_ID.
       */
      for (const proj of PROJECTS) {
        await database.query(
          `INSERT INTO "${schema}"."AlertState" ("_id", "projectId", "name", "isCreatedState", "isAcknowledgedState", "isResolvedState", "order", "createdAt", "updatedAt", "version")
           VALUES
             ($1, $4, 'Created', true, false, false, 1, $5, $5, 1),
             ($2, $4, 'Acknowledged', false, true, false, 2, $5, $5, 1),
             ($3, $4, 'Resolved', false, false, true, 3, $5, $5, 1)`,
          [
            proj.alertCreatedStateId.toString(),
            proj.alertAckStateId.toString(),
            proj.alertResolvedStateId.toString(),
            proj.projectId.toString(),
            NOW,
          ],
        );

        await database.query(
          `INSERT INTO "${schema}"."IncidentState" ("_id", "projectId", "name", "isCreatedState", "isAcknowledgedState", "isResolvedState", "order", "createdAt", "updatedAt", "version")
           VALUES
             ($1, $4, 'Created', true, false, false, 1, $5, $5, 1),
             ($2, $4, 'Acknowledged', false, true, false, 2, $5, $5, 1),
             ($3, $4, 'Resolved', false, false, true, 3, $5, $5, 1)`,
          [
            proj.incidentCreatedStateId.toString(),
            proj.incidentAckStateId.toString(),
            proj.incidentResolvedStateId.toString(),
            proj.projectId.toString(),
            NOW,
          ],
        );

        await database.query(
          `INSERT INTO "${schema}"."Alert"
             ("_id", "projectId", "currentAlertStateId", "title", "description", "createdAt", "updatedAt", "version", "deletedAt", "isPrivate")
           SELECT gen_random_uuid(), $1::uuid,
                  CASE
                    WHEN g % 25 = 0 THEN $2::uuid
                    WHEN g % 25 = 1 THEN $3::uuid
                    ELSE $4::uuid
                  END,
                  'Alert ' || g,
                  repeat('a', 400),
                  $5::timestamptz - g * INTERVAL '1 minute',
                  $5::timestamptz, 1,
                  CASE WHEN g % 50 = 7 THEN $5::timestamptz ELSE NULL END,
                  (g % 10 = 0)
             FROM generate_series(1, ${RECORDS_PER_PROJECT}) AS g`,
          [
            proj.projectId.toString(),
            proj.alertCreatedStateId.toString(),
            proj.alertAckStateId.toString(),
            proj.alertResolvedStateId.toString(),
            NOW,
          ],
        );

        await database.query(
          `INSERT INTO "${schema}"."AlertOwnerUser" ("_id", "projectId", "alertId", "userId", "createdAt", "updatedAt", "version")
           SELECT gen_random_uuid(), $1::uuid, a."_id", $2::uuid, $4::timestamptz, $4::timestamptz, 1
             FROM "${schema}"."Alert" a
            WHERE a."projectId" = $1::uuid
              AND a."currentAlertStateId" = $3::uuid
              AND a."isPrivate" = true
              AND a."deletedAt" IS NULL
            ORDER BY a."_id"
            LIMIT ${OWNED_PRIVATE_PER_PROJECT}`,
          [
            proj.projectId.toString(),
            MEMBER_ID.toString(),
            proj.alertCreatedStateId.toString(),
            NOW,
          ],
        );

        await database.query(
          `INSERT INTO "${schema}"."Incident"
             ("_id", "projectId", "currentIncidentStateId", "title", "description", "slug", "createdAt", "updatedAt", "version", "deletedAt", "isPrivate")
           SELECT gen_random_uuid(), $1::uuid,
                  CASE
                    WHEN g % 25 = 0 THEN $2::uuid
                    WHEN g % 25 = 1 THEN $3::uuid
                    ELSE $4::uuid
                  END,
                  'Incident ' || g,
                  repeat('i', 400),
                  $1::text || '-' || g,
                  $5::timestamptz - g * INTERVAL '1 minute',
                  $5::timestamptz, 1,
                  CASE WHEN g % 50 = 7 THEN $5::timestamptz ELSE NULL END,
                  (g % 10 = 0)
             FROM generate_series(1, ${RECORDS_PER_PROJECT}) AS g`,
          [
            proj.projectId.toString(),
            proj.incidentCreatedStateId.toString(),
            proj.incidentAckStateId.toString(),
            proj.incidentResolvedStateId.toString(),
            NOW,
          ],
        );

        await database.query(
          `INSERT INTO "${schema}"."IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId", "createdAt", "updatedAt", "version")
           SELECT gen_random_uuid(), $1::uuid, i."_id", $2::uuid, $4::timestamptz, $4::timestamptz, 1
             FROM "${schema}"."Incident" i
            WHERE i."projectId" = $1::uuid
              AND i."currentIncidentStateId" = $3::uuid
              AND i."isPrivate" = true
              AND i."deletedAt" IS NULL
            ORDER BY i."_id"
            LIMIT ${OWNED_PRIVATE_PER_PROJECT}`,
          [
            proj.projectId.toString(),
            MEMBER_ID.toString(),
            proj.incidentCreatedStateId.toString(),
            NOW,
          ],
        );
      }

      // VACUUM ANALYZE builds the visibility map so Index Only Scans report Heap Fetches: 0.
      for (const table of TABLES) {
        await database.query(`VACUUM ANALYZE "${schema}"."${table}"`);
      }
    }, SETUP_TIMEOUT_MS);

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    }, TEARDOWN_TIMEOUT_MS);

    beforeEach(() => {
      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("migrated public Alert and Incident carry all four valid partial covering indexes and no superseded non-partial state indexes", async () => {
      const alertIndexes: Array<IndexRow> = await indexesOf('public."Alert"');
      const incidentIndexes: Array<IndexRow> =
        await indexesOf('public."Incident"');

      expect(
        alertIndexes.find((idx: IndexRow): boolean => {
          return idx.name === "IDX_alert_state_project_active";
        }),
      ).toEqual({
        name: "IDX_alert_state_project_active",
        keyColumns: "currentAlertStateId,projectId",
        allColumns: "currentAlertStateId,projectId,isPrivate,_id",
        predicate: '("deletedAt" IS NULL)',
        isValid: true,
      });

      expect(
        alertIndexes.find((idx: IndexRow): boolean => {
          return idx.name === "IDX_alert_project_active_count";
        }),
      ).toEqual({
        name: "IDX_alert_project_active_count",
        keyColumns: "projectId,isPrivate",
        allColumns: "projectId,isPrivate,_id",
        predicate: '("deletedAt" IS NULL)',
        isValid: true,
      });

      expect(
        incidentIndexes.find((idx: IndexRow): boolean => {
          return idx.name === "IDX_incident_state_project_active";
        }),
      ).toEqual({
        name: "IDX_incident_state_project_active",
        keyColumns: "currentIncidentStateId,projectId",
        allColumns: "currentIncidentStateId,projectId,isPrivate,_id",
        predicate: '("deletedAt" IS NULL)',
        isValid: true,
      });

      expect(
        incidentIndexes.find((idx: IndexRow): boolean => {
          return idx.name === "IDX_incident_project_active_count";
        }),
      ).toEqual({
        name: "IDX_incident_project_active_count",
        keyColumns: "projectId,isPrivate",
        allColumns: "projectId,isPrivate,_id",
        predicate: '("deletedAt" IS NULL)',
        isValid: true,
      });

      // Superseded non-partial indexes were dropped.
      expect(
        alertIndexes.some((idx: IndexRow): boolean => {
          return idx.name === "IDX_0c7286dfa90fd7d8201ec6f217";
        }),
      ).toBe(false);
      expect(
        incidentIndexes.some((idx: IndexRow): boolean => {
          return idx.name === "IDX_d846ce00a02d1073efc07178fa";
        }),
      ).toBe(false);

      // No INVALID indexes left behind on either table.
      expect(
        alertIndexes.filter((idx: IndexRow): boolean => {
          return !idx.isValid;
        }),
      ).toEqual([]);
      expect(
        incidentIndexes.filter((idx: IndexRow): boolean => {
          return !idx.isValid;
        }),
      ).toEqual([]);
    });

    describe("Alert COUNT(*) plans", () => {
      test("single-project active/unresolved Alert count uses an Index Only Scan with 0 heap fetches for admins and non-admin members", async () => {
        const proj: ProjectSeed = PROJECTS[0]!;
        const stateIndex: string = await cloneIndexName(
          "Alert",
          "currentAlertStateId,projectId",
          "currentAlertStateId,projectId,isPrivate,_id",
        );

        // 80 Created + 80 Acknowledged = 160 active alerts (none deleted).
        const adminRead: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Alert", () => {
          return AlertService.countBy({
            query: {
              projectId: proj.projectId,
              currentAlertStateId: new Includes([
                proj.alertCreatedStateId,
                proj.alertAckStateId,
              ]),
            },
            props: { isRoot: true },
          });
        });

        expect(adminRead.result.toNumber()).toBe(160);
        expect(adminRead.reads).toHaveLength(1);

        const adminPlan: JSONObject = await explainAnalyze(adminRead.reads[0]!);
        expect(scansOfTable(adminPlan, "Alert")).toEqual([
          {
            relation: "Alert",
            nodeType: "Index Only Scan",
            indexName: stateIndex,
            heapFetches: 0,
            actualRows: 160,
          },
        ]);

        /*
         * Member sees all 80 non-private Acknowledged rows (g % 25 = 1 is never
         * a multiple of 10), 40 non-private Created rows (g % 25 = 0 & g % 10 != 0),
         * plus the 3 owned private Created rows = 123.
         */
        const memberRead: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Alert", () => {
          return AlertService.countBy({
            query: {
              projectId: proj.projectId,
              currentAlertStateId: new Includes([
                proj.alertCreatedStateId,
                proj.alertAckStateId,
              ]),
            },
            props: makeMemberProps({
              projectIds: [proj.projectId],
              multiTenant: false,
              permission: Permission.ReadAlert,
            }),
          });
        });

        expect(memberRead.result.toNumber()).toBe(123);
        expect(memberRead.reads).toHaveLength(1);

        const memberPlan: JSONObject = await explainAnalyze(
          memberRead.reads[0]!,
        );
        expect(scansOfTable(memberPlan, "Alert")).toEqual([
          {
            relation: "Alert",
            nodeType: "Index Only Scan",
            indexName: stateIndex,
            heapFetches: 0,
            actualRows: 123,
          },
        ]);
      });

      test("single-project all-Alerts count (uncapped and CappedCount) uses an Index Only Scan with 0 heap fetches for admins and non-admin members", async () => {
        const proj: ProjectSeed = PROJECTS[0]!;
        const projectIndex: string = await cloneIndexName(
          "Alert",
          "projectId,isPrivate",
          "projectId,isPrivate,_id",
        );

        // 2,000 rows minus 40 soft-deleted = 1,960.
        const uncappedAdmin: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Alert", () => {
          return AlertService.countBy({
            query: { projectId: proj.projectId },
            props: { isRoot: true },
          });
        });

        expect(uncappedAdmin.result.toNumber()).toBe(1960);
        expect(uncappedAdmin.reads).toHaveLength(1);

        const uncappedAdminPlan: JSONObject = await explainAnalyze(
          uncappedAdmin.reads[0]!,
        );
        expect(scansOfTable(uncappedAdminPlan, "Alert")).toEqual([
          {
            relation: "Alert",
            nodeType: "Index Only Scan",
            indexName: projectIndex,
            heapFetches: 0,
            actualRows: 1960,
          },
        ]);

        // Member: 1,960 non-deleted - 200 private + 3 owned private = 1,763.
        const uncappedMember: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Alert", () => {
          return AlertService.countBy({
            query: { projectId: proj.projectId },
            props: makeMemberProps({
              projectIds: [proj.projectId],
              multiTenant: false,
              permission: Permission.ReadAlert,
            }),
          });
        });

        expect(uncappedMember.result.toNumber()).toBe(1763);
        expect(uncappedMember.reads).toHaveLength(1);

        const uncappedMemberPlan: JSONObject = await explainAnalyze(
          uncappedMember.reads[0]!,
        );
        expect(scansOfTable(uncappedMemberPlan, "Alert")).toEqual([
          {
            relation: "Alert",
            nodeType: "Index Only Scan",
            indexName: projectIndex,
            heapFetches: 0,
            actualRows: 1763,
          },
        ]);

        // CappedCount (upTo: 500) stops at 501 rows via Index Only Scan with 0 heap fetches.
        const capped: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Alert", () => {
          return AlertService.countBy({
            query: { projectId: proj.projectId },
            upTo: 500,
            props: { isRoot: true },
          });
        });

        expect(capped.result.toNumber()).toBe(501);
        expect(capped.reads).toHaveLength(1);

        const cappedPlan: JSONObject = await explainAnalyze(capped.reads[0]!);
        expect(findNode(cappedPlan, "Limit")?.["Actual Rows"]).toBe(501);
        expect(scansOfTable(cappedPlan, "Alert")).toEqual([
          {
            relation: "Alert",
            nodeType: "Index Only Scan",
            indexName: projectIndex,
            heapFetches: 0,
            actualRows: 501,
          },
        ]);
      });

      test("multi-project header bell Alert counts (both resolved state IDs and LEFT JOIN AlertState) use an Index Only Scan with 0 heap fetches", async () => {
        const subset: Array<ProjectSeed> = PROJECTS.slice(0, 3);
        const stateIndex: string = await cloneIndexName(
          "Alert",
          "currentAlertStateId,projectId",
          "currentAlertStateId,projectId,isPrivate,_id",
        );
        const createdStateIds: Array<ObjectID> = subset.map(
          (p: ProjectSeed): ObjectID => {
            return p.alertCreatedStateId;
          },
        );
        const memberMultiTenantProps: DatabaseCommonInteractionProps =
          makeMemberProps({
            projectIds: subset.map((p: ProjectSeed): ObjectID => {
              return p.projectId;
            }),
            multiTenant: true,
            permission: Permission.ReadAlert,
          });

        // 3 projects x (40 non-private Created + 3 owned private Created) = 129.
        const resolvedIdsRead: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Alert", () => {
          return AlertService.countBy({
            query: {
              currentAlertStateId: QueryHelper.anyOfIds(createdStateIds),
            },
            props: memberMultiTenantProps,
          });
        });

        expect(resolvedIdsRead.result.toNumber()).toBe(129);
        expect(resolvedIdsRead.reads).toHaveLength(1);
        expect(resolvedIdsRead.reads[0]!.sql).not.toContain("LEFT JOIN");

        const resolvedPlan: JSONObject = await explainAnalyze(
          resolvedIdsRead.reads[0]!,
        );
        expect(scansOfTable(resolvedPlan, "Alert")).toEqual([
          {
            relation: "Alert",
            nodeType: "Index Only Scan",
            indexName: stateIndex,
            heapFetches: 0,
            actualRows: 129,
          },
        ]);

        // Legacy LEFT JOIN AlertState shape (Header.tsx live refresh) also index-only scans Alert with 0 heap fetches.
        const relationJoinRead: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Alert", () => {
          return AlertService.countBy({
            query: {
              currentAlertState: {
                isCreatedState: true,
              },
            },
            props: memberMultiTenantProps,
          });
        });

        expect(relationJoinRead.result.toNumber()).toBe(129);
        expect(relationJoinRead.reads).toHaveLength(1);

        const relationPlan: JSONObject = await explainAnalyze(
          relationJoinRead.reads[0]!,
          { disableSeqScan: true },
        );
        const alertScans: Array<TableScanNode> = scansOfTable(
          relationPlan,
          "Alert",
        );
        expect(alertScans).toHaveLength(1);
        expect(alertScans[0]!.nodeType).toBe("Index Only Scan");
        expect(alertScans[0]!.indexName).toBe(stateIndex);
        expect(alertScans[0]!.heapFetches).toBe(0);
      });

      test("capped active-Alert existence check (upTo: 1) stops at 2 rows with 0 heap fetches", async () => {
        const proj: ProjectSeed = PROJECTS[0]!;
        const stateIndex: string = await cloneIndexName(
          "Alert",
          "currentAlertStateId,projectId",
          "currentAlertStateId,projectId,isPrivate,_id",
        );

        const check: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Alert", () => {
          return AlertService.countBy({
            query: {
              projectId: proj.projectId,
              currentAlertStateId: QueryHelper.any([
                proj.alertCreatedStateId,
                proj.alertAckStateId,
              ]),
            },
            upTo: 1,
            props: { isRoot: true },
          });
        });

        expect(check.result.toNumber()).toBe(2);
        expect(check.reads).toHaveLength(1);

        const plan: JSONObject = await explainAnalyze(check.reads[0]!);
        expect(findNode(plan, "Limit")?.["Actual Rows"]).toBe(2);
        expect(scansOfTable(plan, "Alert")).toEqual([
          {
            relation: "Alert",
            nodeType: "Index Only Scan",
            indexName: stateIndex,
            heapFetches: 0,
            actualRows: 2,
          },
        ]);
      });
    });

    describe("Incident COUNT(*) plans", () => {
      test("single-project active/unresolved Incident count uses an Index Only Scan with 0 heap fetches for admins and non-admin members", async () => {
        const proj: ProjectSeed = PROJECTS[0]!;
        const stateIndex: string = await cloneIndexName(
          "Incident",
          "currentIncidentStateId,projectId",
          "currentIncidentStateId,projectId,isPrivate,_id",
        );

        const adminRead: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Incident", () => {
          return IncidentService.countBy({
            query: {
              projectId: proj.projectId,
              currentIncidentStateId: new Includes([
                proj.incidentCreatedStateId,
                proj.incidentAckStateId,
              ]),
            },
            props: { isRoot: true },
          });
        });

        expect(adminRead.result.toNumber()).toBe(160);
        expect(adminRead.reads).toHaveLength(1);

        const adminPlan: JSONObject = await explainAnalyze(adminRead.reads[0]!);
        expect(scansOfTable(adminPlan, "Incident")).toEqual([
          {
            relation: "Incident",
            nodeType: "Index Only Scan",
            indexName: stateIndex,
            heapFetches: 0,
            actualRows: 160,
          },
        ]);

        const memberRead: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Incident", () => {
          return IncidentService.countBy({
            query: {
              projectId: proj.projectId,
              currentIncidentStateId: new Includes([
                proj.incidentCreatedStateId,
                proj.incidentAckStateId,
              ]),
            },
            props: makeMemberProps({
              projectIds: [proj.projectId],
              multiTenant: false,
              permission: Permission.ReadProjectIncident,
            }),
          });
        });

        expect(memberRead.result.toNumber()).toBe(123);
        expect(memberRead.reads).toHaveLength(1);

        const memberPlan: JSONObject = await explainAnalyze(
          memberRead.reads[0]!,
        );
        expect(scansOfTable(memberPlan, "Incident")).toEqual([
          {
            relation: "Incident",
            nodeType: "Index Only Scan",
            indexName: stateIndex,
            heapFetches: 0,
            actualRows: 123,
          },
        ]);
      });

      test("single-project all-Incidents count (uncapped and CappedCount) uses an Index Only Scan with 0 heap fetches for admins and non-admin members", async () => {
        const proj: ProjectSeed = PROJECTS[0]!;
        const projectIndex: string = await cloneIndexName(
          "Incident",
          "projectId,isPrivate",
          "projectId,isPrivate,_id",
        );

        const uncappedAdmin: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Incident", () => {
          return IncidentService.countBy({
            query: { projectId: proj.projectId },
            props: { isRoot: true },
          });
        });

        expect(uncappedAdmin.result.toNumber()).toBe(1960);
        expect(uncappedAdmin.reads).toHaveLength(1);

        const uncappedAdminPlan: JSONObject = await explainAnalyze(
          uncappedAdmin.reads[0]!,
        );
        expect(scansOfTable(uncappedAdminPlan, "Incident")).toEqual([
          {
            relation: "Incident",
            nodeType: "Index Only Scan",
            indexName: projectIndex,
            heapFetches: 0,
            actualRows: 1960,
          },
        ]);

        const uncappedMember: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Incident", () => {
          return IncidentService.countBy({
            query: { projectId: proj.projectId },
            props: makeMemberProps({
              projectIds: [proj.projectId],
              multiTenant: false,
              permission: Permission.ReadProjectIncident,
            }),
          });
        });

        expect(uncappedMember.result.toNumber()).toBe(1763);
        expect(uncappedMember.reads).toHaveLength(1);

        const uncappedMemberPlan: JSONObject = await explainAnalyze(
          uncappedMember.reads[0]!,
        );
        expect(scansOfTable(uncappedMemberPlan, "Incident")).toEqual([
          {
            relation: "Incident",
            nodeType: "Index Only Scan",
            indexName: projectIndex,
            heapFetches: 0,
            actualRows: 1763,
          },
        ]);

        const capped: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Incident", () => {
          return IncidentService.countBy({
            query: { projectId: proj.projectId },
            upTo: 500,
            props: { isRoot: true },
          });
        });

        expect(capped.result.toNumber()).toBe(501);
        expect(capped.reads).toHaveLength(1);

        const cappedPlan: JSONObject = await explainAnalyze(capped.reads[0]!);
        expect(findNode(cappedPlan, "Limit")?.["Actual Rows"]).toBe(501);
        expect(scansOfTable(cappedPlan, "Incident")).toEqual([
          {
            relation: "Incident",
            nodeType: "Index Only Scan",
            indexName: projectIndex,
            heapFetches: 0,
            actualRows: 501,
          },
        ]);
      });

      test("multi-project Active Incidents & header bell counts (both resolved state IDs and LEFT JOIN IncidentState) use an Index Only Scan with 0 heap fetches", async () => {
        const subset: Array<ProjectSeed> = PROJECTS.slice(0, 3);
        const stateIndex: string = await cloneIndexName(
          "Incident",
          "currentIncidentStateId,projectId",
          "currentIncidentStateId,projectId,isPrivate,_id",
        );
        const createdStateIds: Array<ObjectID> = subset.map(
          (p: ProjectSeed): ObjectID => {
            return p.incidentCreatedStateId;
          },
        );
        const memberMultiTenantProps: DatabaseCommonInteractionProps =
          makeMemberProps({
            projectIds: subset.map((p: ProjectSeed): ObjectID => {
              return p.projectId;
            }),
            multiTenant: true,
            permission: Permission.ReadProjectIncident,
          });

        const resolvedIdsRead: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Incident", () => {
          return IncidentService.countBy({
            query: {
              currentIncidentStateId: QueryHelper.anyOfIds(createdStateIds),
            },
            props: memberMultiTenantProps,
          });
        });

        expect(resolvedIdsRead.result.toNumber()).toBe(129);
        expect(resolvedIdsRead.reads).toHaveLength(1);
        expect(resolvedIdsRead.reads[0]!.sql).not.toContain("LEFT JOIN");

        const resolvedPlan: JSONObject = await explainAnalyze(
          resolvedIdsRead.reads[0]!,
        );
        expect(scansOfTable(resolvedPlan, "Incident")).toEqual([
          {
            relation: "Incident",
            nodeType: "Index Only Scan",
            indexName: stateIndex,
            heapFetches: 0,
            actualRows: 129,
          },
        ]);

        const relationJoinRead: {
          result: PositiveNumber;
          reads: Array<Captured>;
        } = await captureTableReads("Incident", () => {
          return IncidentService.countBy({
            query: {
              currentIncidentState: {
                isCreatedState: true,
              },
            },
            props: memberMultiTenantProps,
          });
        });

        expect(relationJoinRead.result.toNumber()).toBe(129);
        expect(relationJoinRead.reads).toHaveLength(1);

        const relationPlan: JSONObject = await explainAnalyze(
          relationJoinRead.reads[0]!,
          { disableSeqScan: true },
        );
        const incidentScans: Array<TableScanNode> = scansOfTable(
          relationPlan,
          "Incident",
        );
        expect(incidentScans).toHaveLength(1);
        expect(incidentScans[0]!.nodeType).toBe("Index Only Scan");
        expect(incidentScans[0]!.indexName).toBe(stateIndex);
        expect(incidentScans[0]!.heapFetches).toBe(0);
      });
    });

    test("OnlineDdl builds and drops the partial covering indexes idempotently on non-empty tables", async () => {
      const testAlertIdx: string = `IDX_t_alert_st_${ObjectID.generate().toString().slice(0, 8)}`;
      const testIncidentIdx: string = `IDX_t_inc_pr_${ObjectID.generate().toString().slice(0, 8)}`;

      const createAlertSql: string = `CREATE INDEX "${testAlertIdx}" ON "${schema}"."Alert" ("currentAlertStateId", "projectId") INCLUDE ("isPrivate", "_id") WHERE "deletedAt" IS NULL`;
      const createIncidentSql: string = `CREATE INDEX "${testIncidentIdx}" ON "${schema}"."Incident" ("projectId", "isPrivate") INCLUDE ("_id") WHERE "deletedAt" IS NULL`;

      const buildRunner: QueryRunner = database.createQueryRunner();
      await buildRunner.connect();
      try {
        // First online build on non-empty cloned tables.
        await OnlineDdl.createIndex(buildRunner, createAlertSql);
        await OnlineDdl.createIndex(buildRunner, createIncidentSql);

        // Second online build is idempotent.
        await OnlineDdl.createIndex(buildRunner, createAlertSql);
        await OnlineDdl.createIndex(buildRunner, createIncidentSql);
      } finally {
        await buildRunner.release();
      }

      const alertIndexes: Array<IndexRow> = await indexesOf(
        `"${schema}"."Alert"`,
      );
      const incidentIndexes: Array<IndexRow> = await indexesOf(
        `"${schema}"."Incident"`,
      );

      expect(
        alertIndexes.find((idx: IndexRow): boolean => {
          return idx.name === testAlertIdx;
        })?.isValid,
      ).toBe(true);
      expect(
        incidentIndexes.find((idx: IndexRow): boolean => {
          return idx.name === testIncidentIdx;
        })?.isValid,
      ).toBe(true);

      const dropRunner: QueryRunner = database.createQueryRunner();
      await dropRunner.connect();
      try {
        // Online drop and idempotent second drop.
        await OnlineDdl.dropIndex(
          dropRunner,
          `DROP INDEX "${schema}"."${testAlertIdx}"`,
        );
        await OnlineDdl.dropIndex(
          dropRunner,
          `DROP INDEX "${schema}"."${testAlertIdx}"`,
        );
        await OnlineDdl.dropIndex(
          dropRunner,
          `DROP INDEX "${schema}"."${testIncidentIdx}"`,
        );
      } finally {
        await dropRunner.release();
      }

      expect(
        (await indexesOf(`"${schema}"."Alert"`)).some(
          (idx: IndexRow): boolean => {
            return idx.name === testAlertIdx;
          },
        ),
      ).toBe(false);
      expect(
        (await indexesOf(`"${schema}"."Incident"`)).some(
          (idx: IndexRow): boolean => {
            return idx.name === testIncidentIdx;
          },
        ),
      ).toBe(false);
    });
  },
);
