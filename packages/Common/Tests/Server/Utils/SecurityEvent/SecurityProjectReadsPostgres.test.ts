import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DetectionRule from "../../../../Models/DatabaseModels/DetectionRule";
import Entities from "../../../../Models/DatabaseModels/Index";
import SecurityEventDestination from "../../../../Models/DatabaseModels/SecurityEventDestination";
import SecurityLogSource from "../../../../Models/DatabaseModels/SecurityLogSource";
import SecurityTelemetrySource from "../../../../Models/DatabaseModels/SecurityTelemetrySource";
import ThreatIntelFeed from "../../../../Models/DatabaseModels/ThreatIntelFeed";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Semaphore from "../../../../Server/Infrastructure/Semaphore";
import SecurityLogSourceService from "../../../../Server/Services/SecurityLogSourceService";
import SecurityEventForwarder from "../../../../Server/Utils/SecurityEvent/Destinations/SecurityEventForwarder";
import DetectionRuleEvaluator, {
  getDetectionRuleDueTime,
} from "../../../../Server/Utils/SecurityEvent/DetectionRuleEvaluator";
import DetectionRuleExceptions from "../../../../Server/Utils/SecurityEvent/DetectionRuleExceptions";
import SecurityLogScanner from "../../../../Server/Utils/SecurityEvent/LogScan/SecurityLogScanner";
import {
  SecurityProjectWatermark,
  SecurityProjectsStatement,
  buildLogScanProjectsStatement,
  readWatermarks,
} from "../../../../Server/Utils/SecurityEvent/SecurityProjectReads";
import SecurityProjectWork from "../../../../Server/Utils/SecurityEvent/SecurityProjectWork";
import SecurityTelemetryScanner from "../../../../Server/Utils/SecurityEvent/TelemetryScan/SecurityTelemetryScanner";
import ThreatIntelFeedPoller, {
  getThreatIntelFeedDueTime,
} from "../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelFeedPoller";
import ThreatIntelMatcher from "../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelMatcher";
import logger from "../../../../Server/Utils/Logger";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import { DETECTION_EVALUATION_DELAY_IN_SECONDS } from "../../../../Types/SecurityEvent/DetectionFindingConstants";
import { SecurityTelemetrySourceKind } from "../../../../Types/SecurityEvent/SecurityTelemetrySource";
import { statementsSentBy } from "../../TestingUtils/Postgres/ClaimRowLocks";
import {
  answerArrivals,
  stampsOf,
} from "../../TestingUtils/SecurityProjectReads";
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
import type { SpyInstance } from "jest-mock";
import { DataSource, EntityMetadata } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";

/*
 * The detection rules' module pulls the native isolated-vm addon through
 * its template renderer; nothing here runs in the sandbox.
 */
jest.mock("isolated-vm", () => {
  return {};
});

/*
 * THE SECURITY CRONS' ONE READ EACH, ON POSTGRES (#12148).
 *
 * Every minute six security crons put the projects with work in their
 * pipelines' lines. Each used to read every enabled row of its table in the
 * instance, a page of rows at a time, to collect the projects; the feeds'
 * and the rules' then kept the due ones in memory. Each now sends one
 * statement (SecurityProjectReads). Run against a real Postgres, through
 * the crons themselves (the line and the arrival stamps are fakes):
 *
 *   - each cron sends one statement, however many rows its table holds;
 *   - the log scan, the telemetry scan, the forwarding and the threat intel
 *     matching read, for each project, the oldest of what its live enabled
 *     rows' turns read through and of their last turns - none when one row
 *     has none, or a cursor no scan wrote - and line up only the projects
 *     with something new since;
 *   - the feeds' polling and the detection rules line up exactly the
 *     projects with a feed or a rule due by getThreatIntelFeedDueTime and
 *     getDetectionRuleDueTime, on every edge of the interval, the default,
 *     an interval of 0 or less, and a failing rule's retry (#10490);
 *   - a row turned off or deleted, and a real-time rule, never line its
 *     project up;
 *   - a project's turn of the detection rules reads exactly its rules due
 *     by getDetectionRuleDueTime, in one statement and without their YAML,
 *     and each due rule's YAML once, by its run (#12382).
 *
 * Needs only a bare Postgres: CI's Common test job sets the flag for the
 * one test-setup.sh starts. The five tables are made from their models'
 * column metadata in a schema of its own (search_path holds only that
 * schema), dropped afterwards. Locally, against a throwaway container:
 *
 *   docker run -d --name security-project-reads-pg -e POSTGRES_PASSWORD=password \
 *     -e POSTGRES_DB=oneuptimedb -p 127.0.0.1:55434:5432 postgres:15
 *   RUN_POSTGRES_SECURITY_PROJECT_READS_TESTS=true \
 *   SECURITY_PROJECT_READS_TEST_DATABASE_HOST=127.0.0.1 \
 *   SECURITY_PROJECT_READS_TEST_DATABASE_PORT=55434 \
 *   DATABASE_PASSWORD=password \
 *     npx jest --runInBand Tests/Server/Utils/SecurityEvent/SecurityProjectReadsPostgres.test.ts
 *   docker rm -f security-project-reads-pg
 */

const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SECURITY_PROJECT_READS_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA: string = `security_project_reads_${process.pid}_${Date.now()}`;

type SecurityModel = { new (): BaseModel };

const MODELS: Array<SecurityModel> = [
  SecurityLogSource,
  SecurityTelemetrySource,
  SecurityEventDestination,
  ThreatIntelFeed,
  DetectionRule,
];

const NOW: Date = new Date("2026-12-03T10:00:30.000Z");
const MINUTE: number = 60 * 1000;

function before(ms: number, at: Date = NOW): Date {
  return new Date(at.getTime() - ms);
}

// A row: its project, and the columns the statements read.
type Row = { projectId?: string | undefined } & Record<string, unknown>;

describePostgres("the security crons' one read each, on Postgres", () => {
  let database: DataSource;
  // The projects each enqueue put in line, in order.
  let lined: Array<Array<string>>;

  function tableOf(model: SecurityModel): string {
    return `"${SCHEMA}"."${database.getMetadata(model).tableName}"`;
  }

  // Inserts the rows, each with an id and its project (a new one if none).
  async function insert(
    model: SecurityModel,
    rows: Array<Row>,
  ): Promise<Array<string>> {
    const projectIds: Array<string> = [];

    for (const row of rows) {
      const cells: Record<string, unknown> = {
        _id: ObjectID.generate().toString(),
        isEnabled: true,
        ...row,
        projectId: row.projectId || ObjectID.generate().toString(),
      };
      const columns: Array<string> = Object.keys(cells);

      projectIds.push(cells["projectId"] as string);

      await database.query(
        `INSERT INTO ${tableOf(model)} (${columns
          .map((column: string): string => {
            return `"${column}"`;
          })
          .join(", ")}) VALUES (${columns
          .map((_column: string, index: number): string => {
            return `$${index + 1}`;
          })
          .join(", ")})`,
        columns.map((column: string): unknown => {
          const value: unknown = cells[column];
          return value instanceof Date ? value.toISOString() : value;
        }),
      );
    }

    return projectIds;
  }

  async function watermarksOf(
    statement: SecurityProjectsStatement,
  ): Promise<Array<SecurityProjectWatermark>> {
    return readWatermarks(
      await SecurityLogSourceService.getRepository().manager.query(
        statement.sql,
        statement.params,
      ),
    ).sort((a: SecurityProjectWatermark, b: SecurityProjectWatermark) => {
      return (a.projectId + (a.kind || "")).localeCompare(
        b.projectId + (b.kind || ""),
      );
    });
  }

  // What one cron put in line, and how many statements it sent.
  async function lineUp(
    run: () => Promise<number>,
  ): Promise<{ projectIds: Array<string>; statements: number }> {
    const from: number = lined.length;
    const sent: { result: number; statements: Array<string> } =
      await statementsSentBy(run);

    expect(lined.length).toBe(from + 1);

    return {
      projectIds: [...lined[from]!].sort(),
      statements: sent.statements.length,
    };
  }

  function sorted(projectIds: Array<string>): Array<string> {
    return [...projectIds].sort();
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["SECURITY_PROJECT_READS_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["SECURITY_PROJECT_READS_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["SECURITY_PROJECT_READS_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema: SCHEMA,
      synchronize: false,
      extra: {
        options: `-c search_path=${SCHEMA}`,
        max: 2,
      },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${SCHEMA}"`);

    // Each model's own columns, typed as TypeORM types them, without the foreign keys.
    for (const model of MODELS) {
      const metadata: EntityMetadata = database.getMetadata(model);
      const columns: Map<string, string> = new Map<string, string>();

      for (const column of metadata.columns as Array<ColumnMetadata>) {
        if (columns.has(column.databaseName)) {
          continue;
        }

        let definition: string = database.driver.normalizeType(column);

        if (column.isArray) {
          definition += "[]";
        }

        if (column.isPrimary) {
          definition += " PRIMARY KEY";
        } else if (column.isCreateDate || column.isUpdateDate) {
          definition += " NOT NULL DEFAULT now()";
        } else if (column.isVersion) {
          definition += " NOT NULL DEFAULT 1";
        }

        columns.set(column.databaseName, definition);
      }

      await database.query(
        `CREATE TABLE ${tableOf(model)} (${Array.from(columns.entries())
          .map(([name, definition]: [string, string]): string => {
            return `"${name}" ${definition}`;
          })
          .join(", ")})`,
      );
    }

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(SCHEMA);
  }, 120_000);

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${SCHEMA}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const model of MODELS) {
      await database.query(`TRUNCATE ${tableOf(model)}`);
    }

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    lined = [];
    jest
      .spyOn(SecurityProjectWork, "enqueueProjects")
      .mockImplementation((async (
        _work: unknown,
        projectIds: Array<ObjectID>,
      ): Promise<number> => {
        lined.push(
          projectIds.map((projectId: ObjectID): string => {
            return projectId.toString();
          }),
        );
        return projectIds.length;
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("what each project's turns read through", () => {
    test("the oldest cursor and last scan of a project's live enabled sources - none when one has none, or a cursor no scan wrote", async () => {
      const [twoSources] = await insert(SecurityLogSource, [
        {
          cursor: "2026-12-03T09:58:00.000Z",
          lastScannedAt: new Date("2026-12-03T09:59:30.000Z"),
        },
      ]);
      await insert(SecurityLogSource, [
        {
          projectId: twoSources,
          cursor: "2026-12-03T09:59:00.000Z",
          lastScannedAt: new Date("2026-12-03T09:58:30.000Z"),
        },
        // Turned off, and deleted: neither counts.
        {
          projectId: twoSources,
          isEnabled: false,
          cursor: "2026-12-01T00:00:00.000Z",
          lastScannedAt: null,
        },
        {
          projectId: twoSources,
          cursor: "2026-12-01T00:00:00.000Z",
          lastScannedAt: null,
          deletedAt: new Date("2026-12-02T00:00:00.000Z"),
        },
      ]);
      const [neverScanned] = await insert(SecurityLogSource, [
        { cursor: "2026-12-03T09:59:00.000Z", lastScannedAt: NOW },
      ]);
      await insert(SecurityLogSource, [
        { projectId: neverScanned, cursor: null, lastScannedAt: null },
      ]);
      const [cursorNoScanWrote] = await insert(SecurityLogSource, [
        { cursor: "2026-12-03 09:59:00", lastScannedAt: NOW },
      ]);
      const [cursorWithoutMillis] = await insert(SecurityLogSource, [
        { cursor: "1970-01-01T00:00:00Z", lastScannedAt: NOW },
      ]);
      // Only turned off, only deleted: no row at all.
      await insert(SecurityLogSource, [
        { isEnabled: false, cursor: "2026-12-03T09:59:00.000Z" },
        {
          cursor: "2026-12-03T09:59:00.000Z",
          deletedAt: new Date("2026-12-02T00:00:00.000Z"),
        },
      ]);

      expect(await watermarksOf(buildLogScanProjectsStatement())).toEqual(
        [
          {
            projectId: twoSources!,
            kind: null,
            readThrough: new Date("2026-12-03T09:58:00.000Z"),
            lastTurnAt: new Date("2026-12-03T09:58:30.000Z"),
          },
          {
            projectId: neverScanned!,
            kind: null,
            readThrough: null,
            lastTurnAt: null,
          },
          {
            projectId: cursorNoScanWrote!,
            kind: null,
            readThrough: null,
            lastTurnAt: NOW,
          },
          {
            projectId: cursorWithoutMillis!,
            kind: null,
            readThrough: null,
            lastTurnAt: NOW,
          },
        ].sort((a: SecurityProjectWatermark, b: SecurityProjectWatermark) => {
          return a.projectId.localeCompare(b.projectId);
        }),
      );
    });

    test("the log scan lines up, in one statement, only the projects whose logs arrived after what their scans read - and a quiet one every few minutes", async () => {
      const readThrough: Date = before(90 * 1000);
      const source: (lastScannedAt: Date) => Row = (lastScannedAt: Date) => {
        return { cursor: readThrough.toISOString(), lastScannedAt };
      };
      const [arrived, quiet, quietForAWhile, notScannedYet] = await insert(
        SecurityLogSource,
        [
          source(before(30 * 1000)),
          source(before(30 * 1000)),
          source(before(5 * MINUTE)),
          { cursor: null, lastScannedAt: null },
        ],
      );
      // 2,000 more quiet projects: still one statement.
      const others: Array<string> = await insert(
        SecurityLogSource,
        Array.from({ length: 2000 }, (): Row => {
          return source(before(30 * 1000));
        }),
      );
      answerArrivals({
        [AnalyticsTableName.Log]: stampsOf(
          {
            [arrived!]: readThrough.getTime() + 1000,
          },
          readThrough.getTime() - 10 * MINUTE,
        ),
      });

      const run: { projectIds: Array<string>; statements: number } =
        await lineUp((): Promise<number> => {
          return SecurityLogScanner.enqueueProjectsWithEnabledSources(NOW);
        });

      expect(run.statements).toBe(1);
      expect(run.projectIds).toEqual(
        sorted([arrived!, quietForAWhile!, notScannedYet!]),
      );
      expect(run.projectIds).not.toContain(quiet);
      expect(others).toHaveLength(2000);
    });

    test("the telemetry scan reads each kind against its own table, and never a kind it does not scan", async () => {
      const readThrough: Date = before(2 * MINUTE);
      const lastScannedAt: Date = before(MINUTE);
      const [spansArrived] = await insert(SecurityTelemetrySource, [
        {
          kind: SecurityTelemetrySourceKind.AuditLog,
          cursor: readThrough.toISOString(),
          lastScannedAt,
        },
      ]);
      await insert(SecurityTelemetrySource, [
        {
          projectId: spansArrived,
          kind: SecurityTelemetrySourceKind.Traces,
          cursor: readThrough.toISOString(),
          lastScannedAt,
        },
      ]);
      const [allQuiet] = await insert(SecurityTelemetrySource, [
        {
          kind: SecurityTelemetrySourceKind.NetworkFlows,
          cursor: readThrough.toISOString(),
          lastScannedAt,
        },
      ]);
      await insert(SecurityTelemetrySource, [
        {
          projectId: allQuiet,
          kind: SecurityTelemetrySourceKind.RumSessions,
          cursor: readThrough.toISOString(),
          lastScannedAt,
        },
      ]);
      // Cloud audit logs are read with each cloud account's own read: never lined up for.
      const [cloudAuditOnly] = await insert(SecurityTelemetrySource, [
        {
          kind: SecurityTelemetrySourceKind.CloudAudit,
          cursor: null,
          lastScannedAt: null,
        },
      ]);
      const quietSince: number = readThrough.getTime() - 10 * MINUTE;
      const read: ReturnType<typeof answerArrivals> = answerArrivals({
        [AnalyticsTableName.Span]: stampsOf(
          { [spansArrived!]: NOW.getTime() },
          quietSince,
        ),
        [AnalyticsTableName.AuditLog]: stampsOf({}, quietSince),
        [AnalyticsTableName.NetworkFlow]: stampsOf({}, quietSince),
        [AnalyticsTableName.RumSession]: stampsOf({}, quietSince),
      });

      const run: { projectIds: Array<string>; statements: number } =
        await lineUp((): Promise<number> => {
          return SecurityTelemetryScanner.enqueueProjectsWithEnabledSources(
            NOW,
          );
        });

      expect(run.statements).toBe(1);
      expect(run.projectIds).toEqual([spansArrived]);
      expect(
        read.mock.calls.flatMap((call: Array<unknown>): Array<string> => {
          return call[1] as Array<string>;
        }),
      ).not.toContain(cloudAuditOnly);
    });

    test("the forwarding lines up a project with events stored after what its sends read, or a destination never sent to", async () => {
      const readThrough: Date = before(2 * MINUTE);
      const [arrived, quiet, neverSent] = await insert(
        SecurityEventDestination,
        [
          { cursor: readThrough.toISOString(), lastAttemptAt: before(MINUTE) },
          { cursor: readThrough.toISOString(), lastAttemptAt: before(MINUTE) },
          { cursor: null, lastAttemptAt: null },
        ],
      );
      answerArrivals({
        [AnalyticsTableName.SecurityEvent]: stampsOf(
          { [arrived!]: NOW.getTime() - 1000 },
          readThrough.getTime() - 10 * MINUTE,
        ),
      });

      const run: { projectIds: Array<string>; statements: number } =
        await lineUp((): Promise<number> => {
          return SecurityEventForwarder.enqueueProjectsWithEnabledDestinations(
            NOW,
          );
        });

      expect(run.statements).toBe(1);
      expect(run.projectIds).toEqual(sorted([arrived!, neverSent!]));
      expect(run.projectIds).not.toContain(quiet);
    });

    test("the threat intel matching lines up a project with events stored after its feeds' oldest check, or a feed never checked", async () => {
      const lastCheck: Date = before(MINUTE);
      const [arrived, quiet] = await insert(ThreatIntelFeed, [
        { lastEvaluatedAt: lastCheck },
        { lastEvaluatedAt: lastCheck },
      ]);
      await insert(ThreatIntelFeed, [
        { projectId: quiet, lastEvaluatedAt: NOW },
      ]);
      const [oneFeedNeverChecked] = await insert(ThreatIntelFeed, [
        { lastEvaluatedAt: NOW },
      ]);
      await insert(ThreatIntelFeed, [
        { projectId: oneFeedNeverChecked, lastEvaluatedAt: null },
      ]);
      answerArrivals({
        [AnalyticsTableName.SecurityEvent]: stampsOf(
          { [arrived!]: lastCheck.getTime() + 1000 },
          lastCheck.getTime() - 10 * MINUTE,
        ),
      });

      const run: { projectIds: Array<string>; statements: number } =
        await lineUp((): Promise<number> => {
          return ThreatIntelMatcher.enqueueProjectsWithEnabledFeeds(NOW);
        });

      expect(run.statements).toBe(1);
      expect(run.projectIds).toEqual(sorted([arrived!, oneFeedNeverChecked!]));
      expect(run.projectIds).not.toContain(quiet);
    });
  });

  describe("the feeds due a poll", () => {
    test("exactly the projects getThreatIntelFeedDueTime says have a feed due, on every edge of every interval", async () => {
      const feeds: Array<Row> = [];

      for (const interval of [null, 0, -5, 1, 15, 60, 1440]) {
        const effective: number = Math.max(1, interval || 60) * MINUTE;

        feeds.push({ pollIntervalInMinutes: interval, lastPolledAt: null });

        for (const sinceLastPoll of [
          0,
          30 * 1000,
          effective - 1,
          effective,
          effective + 1,
          3 * 24 * 60 * MINUTE,
        ]) {
          feeds.push({
            pollIntervalInMinutes: interval,
            lastPolledAt: before(sinceLastPoll),
          });
        }
      }

      const projectIds: Array<string> = await insert(ThreatIntelFeed, feeds);
      const expected: Array<string> = projectIds.filter(
        (_projectId: string, index: number): boolean => {
          return (
            getThreatIntelFeedDueTime({
              lastPolledAt: feeds[index]!["lastPolledAt"] as Date | null,
              pollIntervalInMinutes: feeds[index]!["pollIntervalInMinutes"] as
                | number
                | null,
            }) <= NOW.getTime()
          );
        },
      );
      // A due feed turned off, or deleted, lines nothing up.
      await insert(ThreatIntelFeed, [
        { isEnabled: false, lastPolledAt: null },
        { lastPolledAt: null, deletedAt: before(MINUTE) },
      ]);

      const run: { projectIds: Array<string>; statements: number } =
        await lineUp((): Promise<number> => {
          return ThreatIntelFeedPoller.enqueueProjectsWithDueFeeds(NOW);
        });

      expect(run.statements).toBe(1);
      expect(expected.length).toBeGreaterThan(10);
      expect(expected.length).toBeLessThan(projectIds.length);
      expect(run.projectIds).toEqual(sorted(expected));
    });

    test("a project with several feeds is lined up once", async () => {
      const [project] = await insert(ThreatIntelFeed, [{ lastPolledAt: null }]);
      await insert(ThreatIntelFeed, [
        { projectId: project, lastPolledAt: null },
        { projectId: project, lastPolledAt: before(2 * 60 * MINUTE) },
      ]);

      const run: { projectIds: Array<string>; statements: number } =
        await lineUp((): Promise<number> => {
          return ThreatIntelFeedPoller.enqueueProjectsWithDueFeeds(NOW);
        });

      expect(run.projectIds).toEqual([project]);
    });
  });

  describe("the detection rules due", () => {
    // The clock rules are due by: DETECTION_EVALUATION_DELAY_IN_SECONDS behind.
    const RULE_CLOCK: Date = before(
      DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000,
    );

    function isDue(rule: Row, clock: Date): boolean {
      return (
        getDetectionRuleDueTime({
          lastEvaluatedAt: rule["lastEvaluatedAt"] as Date | null,
          lastFailedAt: rule["lastFailedAt"] as Date | null,
          evaluationIntervalInMinutes: rule["evaluationIntervalInMinutes"] as
            | number
            | null,
        }) <= clock.getTime()
      );
    }

    test("exactly the projects getDetectionRuleDueTime says have a scheduled rule due: every edge of the interval, and of a failing rule's retry", async () => {
      jest
        .spyOn(OneUptimeDate, "getCurrentDate")
        .mockReturnValue(new Date(NOW.getTime()));

      const rules: Array<Row> = [];

      for (const interval of [null, 0, -3, 1, 5, 60, 1440]) {
        const effective: number = Math.max(1, interval || 1) * MINUTE;
        const retry: number = Math.min(effective, 60 * MINUTE);
        const delay: number = DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000;

        for (const lastEvaluatedAt of [
          null,
          before(0, RULE_CLOCK),
          before(effective - 1, RULE_CLOCK),
          before(effective, RULE_CLOCK),
          before(effective + 1, RULE_CLOCK),
          before(3 * 24 * 60 * MINUTE, RULE_CLOCK),
        ]) {
          for (const lastFailedAt of [
            null,
            // Its retry - less the delay - just after, at, and just before the clock.
            before(retry - delay - 1, RULE_CLOCK),
            before(retry - delay, RULE_CLOCK),
            before(retry - delay + 1, RULE_CLOCK),
            before(30 * MINUTE),
            before(3 * 24 * 60 * MINUTE),
          ]) {
            rules.push({
              evaluationIntervalInMinutes: interval,
              lastEvaluatedAt,
              lastFailedAt,
              isRealTime: false,
            });
          }
        }
      }

      const projectIds: Array<string> = await insert(DetectionRule, rules);
      const expected: Array<string> = projectIds.filter(
        (_projectId: string, index: number): boolean => {
          return isDue(rules[index]!, RULE_CLOCK);
        },
      );
      // Due, but real-time, turned off or deleted: nothing lined up.
      await insert(DetectionRule, [
        { isRealTime: true, lastEvaluatedAt: null },
        { isRealTime: false, isEnabled: false, lastEvaluatedAt: null },
        {
          isRealTime: false,
          lastEvaluatedAt: null,
          deletedAt: before(MINUTE),
        },
      ]);

      const run: { projectIds: Array<string>; statements: number } =
        await lineUp((): Promise<number> => {
          return DetectionRuleEvaluator.enqueueProjectsWithDueRules();
        });

      expect(run.statements).toBe(1);
      expect(rules.length).toBe(7 * 6 * 6);
      expect(expected.length).toBeGreaterThan(20);
      expect(expected.length).toBeLessThan(projectIds.length);
      expect(run.projectIds).toEqual(sorted(expected));
    });

    test("a project is lined up only once one of its failing rules is due again (#10490)", async () => {
      const failedAt: Date = new Date("2026-09-18T11:00:00.000Z");
      const [project] = await insert(DetectionRule, [
        {
          isRealTime: false,
          lastEvaluatedAt: new Date("2026-09-17T08:00:00.000Z"),
          evaluationIntervalInMinutes: 1440,
          lastFailedAt: failedAt,
        },
      ]);
      const clock: SpyInstance<typeof OneUptimeDate.getCurrentDate> =
        jest.spyOn(OneUptimeDate, "getCurrentDate");

      clock.mockReturnValue(new Date(failedAt.getTime() + 30 * MINUTE));
      const halfAnHourOn: { projectIds: Array<string> } = await lineUp(
        (): Promise<number> => {
          return DetectionRuleEvaluator.enqueueProjectsWithDueRules();
        },
      );

      clock.mockReturnValue(new Date(failedAt.getTime() + 60 * MINUTE));
      const anHourOn: { projectIds: Array<string> } = await lineUp(
        (): Promise<number> => {
          return DetectionRuleEvaluator.enqueueProjectsWithDueRules();
        },
      );

      expect(halfAnHourOn.projectIds).toEqual([]);
      expect(anHourOn.projectIds).toEqual([project]);
    });
  });

  describe("a project's turn of the detection rules (#12382)", () => {
    const RULE_CLOCK: Date = before(
      DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000,
    );
    const YAML: string =
      "title: Failed sign-ins\ndetection:\n  s:\n    statusName: Failure\n  condition: s\n";

    function dueTimeOf(rule: Row): number {
      return getDetectionRuleDueTime({
        lastEvaluatedAt: rule["lastEvaluatedAt"] as Date | null,
        lastFailedAt: rule["lastFailedAt"] as Date | null,
        evaluationIntervalInMinutes: rule["evaluationIntervalInMinutes"] as
          | number
          | null,
      });
    }

    // One turn of the project: the rules it ran, in order, and every statement it sent.
    async function turnOf(projectId: string): Promise<{
      ran: Array<string>;
      runs: Array<DetectionRule>;
      statements: Array<string>;
    }> {
      const evaluateRule: SpyInstance<
        typeof DetectionRuleEvaluator.evaluateRule
      > = jest
        .spyOn(DetectionRuleEvaluator, "evaluateRule")
        .mockResolvedValue({} as never);
      const sent: { result: void; statements: Array<string> } =
        await statementsSentBy((): Promise<void> => {
          return DetectionRuleEvaluator.evaluateDueRulesForProject(
            new ObjectID(projectId),
          );
        });
      const runs: Array<DetectionRule> = evaluateRule.mock.calls.map(
        (call: Parameters<typeof DetectionRuleEvaluator.evaluateRule>) => {
          return call[0];
        },
      );

      evaluateRule.mockRestore();

      return {
        ran: runs.map((rule: DetectionRule): string => {
          return rule.id!.toString();
        }),
        runs,
        statements: sent.statements,
      };
    }

    beforeEach(() => {
      // Each rule's own lock is free; the exceptions are DetectionRuleExceptions' suite's.
      jest.spyOn(Semaphore, "lock").mockResolvedValue({} as never);
      jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);
      jest
        .spyOn(DetectionRuleExceptions, "loadForProject")
        .mockResolvedValue(new Map() as never);
    });

    test("reads exactly the rules getDetectionRuleDueTime says are due, in one statement without their YAML, and runs them the longest overdue first", async () => {
      jest
        .spyOn(OneUptimeDate, "getCurrentDate")
        .mockReturnValue(new Date(NOW.getTime()));

      const project: string = ObjectID.generate().toString();
      const rules: Array<Row> = [];

      // Every edge of every interval, and of a failing rule's retry, as the cron's own test has them.
      for (const interval of [null, 0, -3, 1, 5, 15, 60, 1440]) {
        const effective: number = Math.max(1, interval || 1) * MINUTE;
        const retry: number = Math.min(effective, 60 * MINUTE);
        const delay: number = DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000;

        for (const lastEvaluatedAt of [
          null,
          before(0, RULE_CLOCK),
          before(effective - 1, RULE_CLOCK),
          before(effective, RULE_CLOCK),
          before(effective + 1, RULE_CLOCK),
          before(3 * 24 * 60 * MINUTE, RULE_CLOCK),
        ]) {
          for (const lastFailedAt of [
            null,
            before(retry - delay - 1, RULE_CLOCK),
            before(retry - delay, RULE_CLOCK),
            before(retry - delay + 1, RULE_CLOCK),
            before(30 * MINUTE),
          ]) {
            rules.push({
              projectId: project,
              _id: ObjectID.generate().toString(),
              sigmaRuleYaml: YAML,
              evaluationIntervalInMinutes: interval,
              lastEvaluatedAt,
              lastFailedAt,
              isRealTime: false,
            });
          }
        }
      }

      await insert(DetectionRule, rules);
      // Due, but real-time, turned off, deleted, or another project's: never in this turn.
      await insert(DetectionRule, [
        { projectId: project, isRealTime: true, lastEvaluatedAt: null },
        {
          projectId: project,
          isRealTime: false,
          isEnabled: false,
          lastEvaluatedAt: null,
        },
        {
          projectId: project,
          isRealTime: false,
          lastEvaluatedAt: null,
          deletedAt: before(MINUTE),
        },
        { isRealTime: false, lastEvaluatedAt: null },
      ]);

      const due: Array<Row> = rules
        .filter((rule: Row): boolean => {
          return dueTimeOf(rule) <= RULE_CLOCK.getTime();
        })
        .sort((a: Row, b: Row): number => {
          if (dueTimeOf(a) !== dueTimeOf(b)) {
            return dueTimeOf(a) - dueTimeOf(b);
          }

          // Postgres orders ids by their bytes: as their text, in hex.
          return String(a["_id"]) < String(b["_id"]) ? -1 : 1;
        });

      const turn: { ran: Array<string>; statements: Array<string> } =
        await turnOf(project);

      expect(rules.length).toBe(8 * 6 * 5);
      expect(due.length).toBeGreaterThan(20);
      expect(due.length).toBeLessThan(rules.length);
      expect(turn.ran).toEqual(
        due.map((rule: Row): string => {
          return String(rule["_id"]);
        }),
      );

      const reads: Array<string> = turn.statements.filter(
        (statement: string): boolean => {
          return statement.includes(`"DetectionRule"`);
        },
      );
      const turnReads: Array<string> = reads.filter(
        (statement: string): boolean => {
          return statement.includes(`WHERE "projectId" = $4`);
        },
      );

      // Each due rule's YAML once, by its run under its lock; a rule not due is never read.
      expect(
        reads.filter((statement: string): boolean => {
          return statement.includes(`"sigmaRuleYaml"`);
        }),
      ).toHaveLength(due.length);
      // The turn's own read: one statement, no YAML.
      expect(turnReads).toHaveLength(1);
      expect(turnReads[0]).not.toMatch(/sigmaRuleYaml/);
    });

    test("a failing rule is in its project's turn only once its retry is due, and runs from its last good run (#10490)", async () => {
      const failedAt: Date = new Date("2026-09-18T11:00:00.000Z");
      const lastEvaluatedAt: Date = new Date("2026-09-17T08:00:00.000Z");
      const [project] = await insert(DetectionRule, [
        {
          isRealTime: false,
          sigmaRuleYaml: YAML,
          lastEvaluatedAt,
          evaluationIntervalInMinutes: 1440,
          lastFailedAt: failedAt,
        },
      ]);
      const clock: SpyInstance<typeof OneUptimeDate.getCurrentDate> =
        jest.spyOn(OneUptimeDate, "getCurrentDate");

      clock.mockReturnValue(new Date(failedAt.getTime() + 30 * MINUTE));
      const halfAnHourOn: { ran: Array<string> } = await turnOf(project!);

      clock.mockReturnValue(new Date(failedAt.getTime() + 60 * MINUTE));
      const anHourOn: { ran: Array<string>; runs: Array<DetectionRule> } =
        await turnOf(project!);

      expect(halfAnHourOn.ran).toEqual([]);
      expect(anHourOn.ran).toHaveLength(1);
      // Where it got to before it failed: its run judges everything since.
      expect(anHourOn.runs[0]!.lastEvaluatedAt).toEqual(lastEvaluatedAt);
      expect(anHourOn.runs[0]!.lastFailedAt).toEqual(failedAt);
    });
  });
});
