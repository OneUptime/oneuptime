import Entities from "../../../Models/DatabaseModels/Index";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../Server/Services/DatabaseService";
import MonitorService from "../../../Server/Services/MonitorService";
import StatusPageResourceService from "../../../Server/Services/StatusPageResourceService";
import WorkspaceNotificationRuleService, {
  Service as WorkspaceNotificationRules,
} from "../../../Server/Services/WorkspaceNotificationRuleService";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import { OnDelete } from "../../../Server/Types/Database/Hooks";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { getJestSpyOn } from "../../Spy";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import { stubReadableParents } from "../TestingUtils/ReadableParents";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, Logger, QueryRunner } from "typeorm";

jest.mock("../../../Server/Utils/Logger");

/*
 * DELETING MANY MONITORS CLEANS UP AFTER THEM TOGETHER, AGAINST POSTGRES
 * (#12198).
 *
 * Before monitors are deleted, MonitorService.onBeforeDelete deletes their
 * status page resources and archives the workspace channels they post to.
 * It did both one monitor at a time: a delete of each monitor's resources
 * (their read, the check of what they name, their DELETE) and an archive
 * that read the monitor again for each workspace type to find its channels
 * - six statements a monitor, so a delete of a network alert policy's 1,000
 * monitors made some 6,000 before the monitors' own DELETE.
 *
 * Now the resources of up to MONITORS_CLEANED_UP_PER_DELETE monitors go in
 * one delete, the channels each monitor posts to are read with the
 * monitors themselves, and only a monitor that posts to one is archived.
 * These run the hook on real rows and check the statements it makes (a
 * few, however many monitors), that every resource of the monitors goes
 * and no other, that a delete of more resources than one read holds still
 * takes them all, and that it takes less time than one monitor at a time.
 *
 * Only workflows and realtime are stubbed, and the archive where a test
 * says. The real services run in a uniquely named schema holding
 * structure-only clones (LIKE ... INCLUDING ALL) of the tables they read
 * and write; the schema is dropped afterwards.
 *
 * Opt in with RUN_POSTGRES_MONITOR_DELETE_CLEAN_UP_TESTS=true against a
 * database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_MONITOR_DELETE_CLEAN_UP_TESTS=true \
 *   MONITOR_DELETE_CLEAN_UP_TEST_DATABASE_HOST=127.0.0.1 \
 *   MONITOR_DELETE_CLEAN_UP_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/MonitorDeleteCleanUpPostgres.test.ts
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MONITOR_DELETE_CLEAN_UP_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = [
  "Project",
  "Monitor",
  "StatusPage",
  "StatusPageResource",
  "NetworkDevice",
];

// Statements that open, close or name a transaction, not kept.
const TRANSACTION_CONTROL: RegExp =
  /^\s*(START TRANSACTION|BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE SAVEPOINT|SET )/i;

// A DELETE of status page resources, under the test's schema.
const DELETE_OF_RESOURCES: RegExp =
  /^\s*DELETE FROM (\S+\.)?"StatusPageResource"/;
// A read of the table's own rows (FROM "Monitor" "Monitor"), not a check naming it.
const READ_OF_MONITORS: RegExp =
  /^\s*SELECT\b.*\bFROM (\S+\.)?"Monitor" "Monitor"/s;
const READ_OF_RESOURCES: RegExp =
  /^\s*SELECT\b.*\bFROM (\S+\.)?"StatusPageResource" "StatusPageResource"/s;

interface Statement {
  sql: string;
  parameters: Array<unknown>;
}

// One timed clean up: how long it took, and the statements it made.
interface TimedCleanUp {
  ms: number;
  statements: number;
}

// Every statement the DataSource runs while keeping is on.
class StatementLog implements Logger {
  public statements: Array<Statement> = [];
  public isKeeping: boolean = false;

  public logQuery(
    query: string,
    parameters?: Array<unknown>,
    _queryRunner?: QueryRunner,
  ): void {
    if (this.isKeeping && !TRANSACTION_CONTROL.test(query)) {
      this.statements.push({ sql: query, parameters: parameters || [] });
    }
  }

  public logQueryError(): void {}
  public logQuerySlow(): void {}
  public logSchemaBuild(): void {}
  public logMigration(): void {}
  public log(): void {}
}

describePostgres(
  "Deleting many monitors cleans up after them together, against Postgres (#12198)",
  () => {
    const schema: string = `monitor_delete_clean_up_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    const statementLog: StatementLog = new StatementLog();

    let database: DataSource;
    let projectId: ObjectID;
    let statusPageIds: Array<ObjectID>;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["MONITOR_DELETE_CLEAN_UP_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["MONITOR_DELETE_CLEAN_UP_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["MONITOR_DELETE_CLEAN_UP_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        logging: ["query"],
        logger: statementLog,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();

      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      const currentSchema: Array<{ current_schema: string }> =
        await database.query("SELECT current_schema()");
      expect(currentSchema[0]?.current_schema).toBe(schema);
    });

    beforeEach(async () => {
      jest.restoreAllMocks();

      getJestSpyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      getJestSpyOn(PostgresAppInstance, "getDataSource").mockReturnValue(
        database as never,
      );

      stubProjectDirectory({});
      stubReadableParents();

      getJestSpyOn(
        DatabaseService.prototype,
        "onTriggerWorkflow",
      ).mockResolvedValue(undefined as never);
      getJestSpyOn(
        DatabaseService.prototype,
        "onTriggerRealtime",
      ).mockResolvedValue(undefined as never);

      await database.query(
        TABLES.map((table: string): string => {
          return `DELETE FROM "${schema}"."${table}"`;
        }).join("; "),
      );

      statementLog.isKeeping = false;
      statementLog.statements = [];

      projectId = ObjectID.generate();

      await database.query(
        `INSERT INTO "Project" ("_id", "name", "slug", "version")
         VALUES ($1, 'Monitor delete clean up test', $2, 1)`,
        [projectId.toString(), `monitor-delete-${projectId.toString()}`],
      );

      // Two status pages; each monitor shows on both.
      statusPageIds = [ObjectID.generate(), ObjectID.generate()];

      for (const statusPageId of statusPageIds) {
        await database.query(
          `INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'Acme Status', $3, 1)`,
          [
            statusPageId.toString(),
            projectId.toString(),
            `status-${statusPageId.toString()}`,
          ],
        );
      }
    });

    afterAll(async () => {
      jest.restoreAllMocks();
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    function texts(ids: Array<ObjectID>): Array<string> {
      return ids.map((id: ObjectID): string => {
        return id.toString();
      });
    }

    // Monitors that post to no channel: one statement for all of them.
    async function seedMonitors(count: number): Promise<Array<ObjectID>> {
      const ids: Array<ObjectID> = Array.from({ length: count }, () => {
        return ObjectID.generate();
      });

      await database.query(
        `INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version")
         SELECT id, $2, 'Checkout API', 'checkout-api-' || id::text, 'API', $3, 1
         FROM unnest($1::uuid[]) AS id`,
        [texts(ids), projectId.toString(), ObjectID.generate().toString()],
      );

      return ids;
    }

    // Each monitor's resources: `perPage` on each status page.
    async function seedResources(
      monitorIds: Array<ObjectID>,
      perPage: number = 1,
    ): Promise<void> {
      for (const statusPageId of statusPageIds) {
        await database.query(
          `INSERT INTO "StatusPageResource" ("version", "projectId", "statusPageId", "displayName", "order", "monitorId")
           SELECT 1, $2, $3, 'Checkout API', ROW_NUMBER() OVER (), monitor
           FROM unnest($1::uuid[]) AS monitor, generate_series(1, $4) AS copy`,
          [
            texts(monitorIds),
            projectId.toString(),
            statusPageId.toString(),
            perPage,
          ],
        );
      }
    }

    async function resourcesOf(monitorIds: Array<ObjectID>): Promise<number> {
      const rows: Array<{ count: string }> = await database.query(
        `SELECT COUNT(*)::text AS count FROM "StatusPageResource" WHERE "monitorId" = ANY($1::uuid[])`,
        [texts(monitorIds)],
      );
      return Number(rows[0]!.count);
    }

    function deleteOf(monitorIds: Array<ObjectID>): DeleteBy<Monitor> {
      return {
        query: {
          _id: QueryHelper.any(monitorIds),
          projectId: projectId,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      } as DeleteBy<Monitor>;
    }

    function runOnBeforeDelete(
      deleteBy: DeleteBy<Monitor>,
    ): Promise<OnDelete<Monitor>> {
      return (
        MonitorService as unknown as {
          onBeforeDelete: (
            deleteBy: DeleteBy<Monitor>,
          ) => Promise<OnDelete<Monitor>>;
        }
      ).onBeforeDelete(deleteBy);
    }

    // The code before #12198: each monitor's resources, then its channels.
    async function cleanUpOneAtATime(
      monitorIds: Array<ObjectID>,
    ): Promise<void> {
      for (const monitorId of monitorIds) {
        await StatusPageResourceService.deleteBy({
          query: {
            monitorId: monitorId,
          },
          limit: LIMIT_MAX,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

        await WorkspaceNotificationRuleService.archiveWorkspaceChannels({
          projectId: projectId,
          notificationFor: {
            monitorId: monitorId,
          },
          sendMessageBeforeArchiving: {
            _type: "WorkspacePayloadMarkdown",
            text: `🗑️ This monitor is deleted. The channel is being archived.`,
          },
        });
      }
    }

    async function keeping<T>(work: () => Promise<T>): Promise<T> {
      statementLog.statements = [];
      statementLog.isKeeping = true;

      try {
        return await work();
      } finally {
        statementLog.isKeeping = false;
      }
    }

    function matching(pattern: RegExp): Array<Statement> {
      return statementLog.statements.filter((statement: Statement): boolean => {
        return pattern.test(statement.sql);
      });
    }

    function counted(pattern: RegExp): number {
      return matching(pattern).length;
    }

    test("300 monitors with no channel: their resources in one DELETE, and the same few statements as for 30", async () => {
      const few: Array<ObjectID> = await seedMonitors(30);
      const many: Array<ObjectID> = await seedMonitors(300);
      const others: Array<ObjectID> = await seedMonitors(2);
      await seedResources([...few, ...many, ...others]);

      expect(await resourcesOf(many)).toBe(600);

      await keeping(() => {
        return runOnBeforeDelete(deleteOf(few));
      });
      const statementsForFew: number = statementLog.statements.length;

      const onDelete: OnDelete<Monitor> = await keeping(() => {
        return runOnBeforeDelete(deleteOf(many));
      });

      // However many monitors: the same statements, not some for each.
      expect(statementLog.statements.length).toBe(statementsForFew);
      expect(statementLog.statements.length).toBeLessThan(10);

      expect(counted(DELETE_OF_RESOURCES)).toBe(1);
      // The one read of the monitors the delete is held to: none for each monitor.
      expect(counted(READ_OF_MONITORS)).toBe(1);

      // The resources of all 300 read with one uuid[] parameter.
      const readsOfResources: Array<Statement> = matching(READ_OF_RESOURCES);
      expect(readsOfResources).toHaveLength(1);
      expect(readsOfResources[0]!.sql).toContain(
        `"StatusPageResource"."monitorId" = ANY(`,
      );
      expect(readsOfResources[0]!.parameters).toHaveLength(1);

      // Every resource of the monitors deleted, and no other.
      expect(await resourcesOf(few)).toBe(0);
      expect(await resourcesOf(many)).toBe(0);
      expect(await resourcesOf(others)).toBe(4);

      // The monitors themselves are still there for their own DELETE.
      const monitorsLeft: Array<{ count: string }> = await database.query(
        `SELECT COUNT(*)::text AS count FROM "Monitor" WHERE "_id" = ANY($1::uuid[])`,
        [texts(many)],
      );
      expect(Number(monitorsLeft[0]!.count)).toBe(300);
      expect(onDelete.carryForward.monitors).toHaveLength(300);
    });

    test("the same clean up one monitor at a time, as before, made statements for each monitor, and took longer", async () => {
      const togetherSets: Array<Array<ObjectID>> = [
        await seedMonitors(200),
        await seedMonitors(200),
        await seedMonitors(200),
      ];
      const oneAtATime: Array<ObjectID> = await seedMonitors(200);
      await seedResources([...togetherSets.flat(), ...oneAtATime]);

      /*
       * Together is timed on three fresh sets, and its fastest run counts:
       * one stall of the runner outlasted a single run of some 50 ms
       * (1,061 ms against 1,666 one at a time, for the same statements, on
       * drift 9/9 of #13515's checks). A stall now has to slow all three.
       */
      const togetherRuns: Array<TimedCleanUp> = [];

      for (const together of togetherSets) {
        const started: number = Date.now();
        await keeping(() => {
          return runOnBeforeDelete(deleteOf(together));
        });
        togetherRuns.push({
          ms: Date.now() - started,
          statements: statementLog.statements.length,
        });
      }

      const togetherMs: number = Math.min(
        ...togetherRuns.map((run: TimedCleanUp): number => {
          return run.ms;
        }),
      );

      const oneAtATimeStarted: number = Date.now();
      await keeping(() => {
        return cleanUpOneAtATime(oneAtATime);
      });
      const oneAtATimeMs: number = Date.now() - oneAtATimeStarted;

      /*
       * Each monitor: its resources read, checked and deleted, and the
       * monitor read again for each workspace type to find no channel.
       */
      const workspaceTypes: number =
        WorkspaceNotificationRules.getAllWorkspaceTypes().length;
      expect(workspaceTypes).toBeGreaterThanOrEqual(3);
      expect(counted(DELETE_OF_RESOURCES)).toBe(200);
      expect(counted(READ_OF_RESOURCES)).toBe(200);
      expect(counted(READ_OF_MONITORS)).toBe(200 * workspaceTypes);
      expect(statementLog.statements.length).toBeGreaterThanOrEqual(
        200 * (3 + workspaceTypes),
      );
      for (const run of togetherRuns) {
        expect(run.statements).toBeLessThan(10);
      }

      // Both leave the same rows: every resource of the monitors gone.
      expect(await resourcesOf(togetherSets.flat())).toBe(0);
      expect(await resourcesOf(oneAtATime)).toBe(0);

      const togetherRunsLogged: string = togetherRuns
        .map((run: TimedCleanUp): string => {
          return `${run.ms} ms with ${run.statements} statements`;
        })
        .join(", ");

      // eslint-disable-next-line no-console
      console.info(
        `#12198: 200 monitors cleaned up together in ${togetherRunsLogged}; ${oneAtATimeMs} ms with ${statementLog.statements.length} one at a time.`,
      );
      expect(togetherMs).toBeLessThan(oneAtATimeMs * 0.5);
    });

    test("only the monitor that posts to a channel is archived, with its channels as stored", async () => {
      const monitorIds: Array<ObjectID> = await seedMonitors(5);
      await seedResources(monitorIds);

      const channels: Array<{
        id: string;
        name: string;
        workspaceType: WorkspaceType;
        notificationRuleId: string;
      }> = [
        {
          id: "C-MONITOR-2",
          name: "monitor-2",
          workspaceType: WorkspaceType.Slack,
          notificationRuleId: ObjectID.generate().toString(),
        },
      ];
      await database.query(
        `UPDATE "Monitor" SET "postUpdatesToWorkspaceChannels" = $2::jsonb WHERE "_id" = $1`,
        [monitorIds[1]!.toString(), JSON.stringify(channels)],
      );
      // One whose channels were all archived before: an empty list.
      await database.query(
        `UPDATE "Monitor" SET "postUpdatesToWorkspaceChannels" = '[]'::jsonb WHERE "_id" = $1`,
        [monitorIds[3]!.toString()],
      );

      const archived: Array<string> = [];
      getJestSpyOn(
        WorkspaceNotificationRuleService,
        "archiveWorkspaceChannels",
      ).mockImplementation((async (data: {
        notificationFor: { monitorId: ObjectID };
      }): Promise<void> => {
        archived.push(data.notificationFor.monitorId.toString());
      }) as never);

      const onDelete: OnDelete<Monitor> = await runOnBeforeDelete(
        deleteOf(monitorIds),
      );

      expect(archived).toEqual([monitorIds[1]!.toString()]);
      expect(await resourcesOf(monitorIds)).toBe(0);

      const readWithChannels: Monitor | undefined = (
        onDelete.carryForward.monitors as Array<Monitor>
      ).find((monitor: Monitor): boolean => {
        return monitor.id?.toString() === monitorIds[1]!.toString();
      });
      expect(
        (readWithChannels?.postUpdatesToWorkspaceChannels || []).map(
          (channel: { id: string }): string => {
            return channel.id;
          },
        ),
      ).toEqual(["C-MONITOR-2"]);
    });

    test("more resources than one delete takes: every one of them goes, in as many deletes as it takes", async () => {
      const monitorIds: Array<ObjectID> = await seedMonitors(3);
      const kept: Array<ObjectID> = await seedMonitors(1);
      // 3 monitors x 2 status pages x 1,700 = 10,200 resources: more than LIMIT_MAX.
      await seedResources(monitorIds, 1700);
      await seedResources(kept);

      expect(await resourcesOf(monitorIds)).toBe(10200);
      expect(10200).toBeGreaterThan(LIMIT_MAX);

      await keeping(() => {
        return runOnBeforeDelete(deleteOf(monitorIds));
      });

      expect(counted(DELETE_OF_RESOURCES)).toBe(2);
      expect(await resourcesOf(monitorIds)).toBe(0);
      expect(await resourcesOf(kept)).toBe(2);
    });
  },
);
