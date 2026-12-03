import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../Server/Services/DatabaseService";
import MonitorService from "../../../Server/Services/MonitorService";
import ScheduledMaintenanceStateTimelineService, {
  MONITORS_PAUSED_PER_WRITE,
} from "../../../Server/Services/ScheduledMaintenanceStateTimelineService";
import ObjectID from "../../../Types/ObjectID";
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
 * A SCHEDULED MAINTENANCE EVENT'S MONITORS PAUSED IN ONE WRITE, AGAINST
 * POSTGRES (#12190).
 *
 * When a maintenance event starts, every monitor it holds stops being
 * probed: Monitor.disableActiveMonitoringBecauseOfScheduledMaintenanceEvent
 * is set on each. So is it on the monitors an edit attaches to an event in
 * progress. It was written one monitor at a time - a full update each, with
 * its read, its UPDATE, Monitor's hooks and its audit entry - so a window
 * over 1,000 monitors paused them over minutes, some already paused while
 * the others still alerted.
 *
 * Now ScheduledMaintenanceStateTimelineService.disableActiveMonitoringForMonitors
 * writes the flag for up to MONITORS_PAUSED_PER_WRITE monitors in one
 * set-based update. These run it on real rows and check the statements it
 * makes (one UPDATE of Monitor a thousand monitors), that the rows end as
 * writing each monitor on its own left them (the same flag, the version
 * moved on once), that a monitor deleted meanwhile is not written, and that
 * it takes less time than one monitor at a time.
 *
 * Only Monitor's own update hooks (recorded instead), workflows and realtime
 * are stubbed. The real services run in a uniquely named schema holding
 * structure-only clones (LIKE ... INCLUDING ALL) of the tables they read
 * and write; the schema is dropped afterwards. Each event start and end
 * through the state timeline, with what follows the flag, is
 * MaintenancePausedTimeUptimePostgres.test.ts's.
 *
 * Opt in with RUN_POSTGRES_MAINTENANCE_MONITORS_PAUSED_TOGETHER_TESTS=true
 * against a database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_MAINTENANCE_MONITORS_PAUSED_TOGETHER_TESTS=true \
 *   MAINTENANCE_MONITORS_PAUSED_TOGETHER_TEST_DATABASE_HOST=127.0.0.1 \
 *   MAINTENANCE_MONITORS_PAUSED_TOGETHER_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/MaintenanceMonitorsPausedTogetherPostgres.test.ts
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MAINTENANCE_MONITORS_PAUSED_TOGETHER_TESTS"] ===
  "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = ["Project", "MonitorStatus", "Monitor"];

// Statements that open, close or name a transaction, not kept.
const TRANSACTION_CONTROL: RegExp =
  /^\s*(START TRANSACTION|BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE SAVEPOINT|SET )/i;

// An UPDATE of Monitor, under the test's schema.
const UPDATE_OF_MONITOR: RegExp = /^\s*UPDATE (\S+\.)?"Monitor"/;
const WRITES_THE_FLAG: RegExp =
  /"disableActiveMonitoringBecauseOfScheduledMaintenanceEvent"/;

interface Statement {
  sql: string;
  parameters: Array<unknown>;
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

// A monitor's row as the write leaves it.
interface MonitorRow {
  id: string;
  isPausedForMaintenance: boolean;
  isTurnedOff: boolean;
  isPausedByIncident: boolean;
  version: number;
  currentMonitorStatusId: string;
  name: string;
}

describePostgres(
  "A scheduled maintenance event's monitors paused in one write, against Postgres (#12190)",
  () => {
    const schema: string = `monitors_paused_together_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    const statementLog: StatementLog = new StatementLog();

    let database: DataSource;
    let projectId: ObjectID;
    let operationalId: ObjectID;

    // The monitors each run of Monitor's update hooks was handed, in order.
    let hookRuns: Array<Array<string>>;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env[
            "MAINTENANCE_MONITORS_PAUSED_TOGETHER_TEST_DATABASE_HOST"
          ] || "localhost",
        port: Number(
          process.env[
            "MAINTENANCE_MONITORS_PAUSED_TOGETHER_TEST_DATABASE_PORT"
          ] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env[
            "MAINTENANCE_MONITORS_PAUSED_TOGETHER_TEST_DATABASE_NAME"
          ] ||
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

      // Monitor's own update hooks are about other writes: recorded.
      hookRuns = [];
      getJestSpyOn(
        MonitorService as never,
        "onBeforeUpdate",
      ).mockImplementation((async (updateBy: unknown) => {
        return { updateBy: updateBy, carryForward: null };
      }) as never);
      getJestSpyOn(
        MonitorService as never,
        "onUpdateSuccess",
      ).mockImplementation((async (
        onUpdate: unknown,
        updatedItemIds: Array<ObjectID>,
      ) => {
        hookRuns.push(
          updatedItemIds.map((id: ObjectID): string => {
            return id.toString();
          }),
        );
        return onUpdate;
      }) as never);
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
      operationalId = ObjectID.generate();

      await database.query(
        `INSERT INTO "Project" ("_id", "name", "slug", "version")
         VALUES ($1, 'Monitors paused together test', $2, 1)`,
        [
          projectId.toString(),
          `monitors-paused-together-${projectId.toString()}`,
        ],
      );

      await database.query(
        `INSERT INTO "MonitorStatus"
         ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "version")
         VALUES ($1, $2, 'Operational', $3, '#000000', 0, true, false, 1)`,
        [
          operationalId.toString(),
          projectId.toString(),
          `operational-${operationalId.toString()}`,
        ],
      );
    });

    afterAll(async () => {
      jest.restoreAllMocks();
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    // Monitors, none paused: one statement for all of them.
    async function seedMonitors(count: number): Promise<Array<ObjectID>> {
      const ids: Array<ObjectID> = Array.from({ length: count }, () => {
        return ObjectID.generate();
      });

      await database.query(
        `INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version")
         SELECT id, $2, 'Checkout API', 'checkout-api-' || id::text, 'API', $3, 1
         FROM unnest($1::uuid[]) AS id`,
        [
          ids.map((id: ObjectID): string => {
            return id.toString();
          }),
          projectId.toString(),
          operationalId.toString(),
        ],
      );

      return ids;
    }

    async function rowsOf(ids: Array<ObjectID>): Promise<Array<MonitorRow>> {
      const rows: Array<{
        _id: string;
        paused: boolean;
        off: boolean;
        incident: boolean;
        version: number;
        currentMonitorStatusId: string;
        name: string;
      }> = await database.query(
        `SELECT "_id",
                "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" AS paused,
                "disableActiveMonitoring" AS off,
                "disableActiveMonitoringBecauseOfManualIncident" AS incident,
                "version", "currentMonitorStatusId", "name"
         FROM "Monitor"
         WHERE "_id" = ANY($1::uuid[])
         ORDER BY array_position($1::uuid[], "_id")`,
        [
          ids.map((id: ObjectID): string => {
            return id.toString();
          }),
        ],
      );

      return rows.map(
        (row: {
          _id: string;
          paused: boolean;
          off: boolean;
          incident: boolean;
          version: number;
          currentMonitorStatusId: string;
          name: string;
        }): MonitorRow => {
          return {
            id: row._id,
            isPausedForMaintenance: row.paused,
            isTurnedOff: row.off,
            isPausedByIncident: row.incident,
            version: Number(row.version),
            currentMonitorStatusId: row.currentMonitorStatusId,
            name: row.name,
          };
        },
      );
    }

    // The UPDATEs of Monitor that wrote the flag, among the statements kept.
    function flagWrites(): Array<Statement> {
      return statementLog.statements.filter((statement: Statement): boolean => {
        return (
          UPDATE_OF_MONITOR.test(statement.sql) &&
          WRITES_THE_FLAG.test(statement.sql)
        );
      });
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

    // The code before #12190: each monitor's flag written on its own.
    async function oneAtATime(ids: Array<ObjectID>): Promise<void> {
      for (const id of ids) {
        await MonitorService.updateOneById({
          id: id,
          data: {
            disableActiveMonitoringBecauseOfScheduledMaintenanceEvent: true,
          },
          props: {
            isRoot: true,
          },
        });
      }
    }

    test("an event's monitors are paused with one UPDATE of Monitor a thousand monitors, and Monitor's hooks run once a write", async () => {
      const count: number = MONITORS_PAUSED_PER_WRITE + 200;
      const ids: Array<ObjectID> = await seedMonitors(count);

      await keeping(() => {
        return ScheduledMaintenanceStateTimelineService.disableActiveMonitoringForMonitors(
          ids,
        );
      });

      expect(flagWrites()).toHaveLength(2);

      // Monitor's hooks: once a write, with its monitors, in the event's order.
      expect(
        hookRuns.map((run: Array<string>): number => {
          return run.length;
        }),
      ).toEqual([MONITORS_PAUSED_PER_WRITE, 200]);
      expect([...hookRuns.flat()].sort()).toEqual(
        ids
          .map((id: ObjectID): string => {
            return id.toString();
          })
          .sort(),
      );

      // Every monitor paused, its version moved on once.
      const rows: Array<MonitorRow> = await rowsOf(ids);

      expect(rows).toHaveLength(count);

      for (const row of rows) {
        expect(row.isPausedForMaintenance).toBe(true);
        expect(row.version).toBe(2);
      }

      // Few statements in all, however many monitors: none a monitor.
      expect(statementLog.statements.length).toBeLessThan(20);
    });

    test("the rows end as writing each monitor on its own left them, in one UPDATE instead of one a monitor, and in less time", async () => {
      const count: number = 120;
      const eachOnItsOwn: Array<ObjectID> = await seedMonitors(count);
      const together: Array<ObjectID> = await seedMonitors(count);

      const oneAtATimeStarted: number = Date.now();
      await keeping(() => {
        return oneAtATime(eachOnItsOwn);
      });
      const oneAtATimeMs: number = Date.now() - oneAtATimeStarted;
      const oneAtATimeWrites: number = flagWrites().length;

      const togetherStarted: number = Date.now();
      await keeping(() => {
        return ScheduledMaintenanceStateTimelineService.disableActiveMonitoringForMonitors(
          together,
        );
      });
      const togetherMs: number = Date.now() - togetherStarted;

      expect(oneAtATimeWrites).toBe(count);
      expect(flagWrites()).toHaveLength(1);

      // The same row, whichever way it was written - but for its own id.
      const shapeOf: (row: MonitorRow) => Omit<MonitorRow, "id"> = (
        row: MonitorRow,
      ): Omit<MonitorRow, "id"> => {
        return {
          isPausedForMaintenance: row.isPausedForMaintenance,
          isTurnedOff: row.isTurnedOff,
          isPausedByIncident: row.isPausedByIncident,
          version: row.version,
          currentMonitorStatusId: row.currentMonitorStatusId,
          name: row.name,
        };
      };

      const before: Array<Omit<MonitorRow, "id">> = (
        await rowsOf(eachOnItsOwn)
      ).map(shapeOf);
      const after: Array<Omit<MonitorRow, "id">> = (await rowsOf(together)).map(
        shapeOf,
      );

      expect(after).toEqual(before);
      expect(after[0]).toEqual({
        isPausedForMaintenance: true,
        isTurnedOff: false,
        isPausedByIncident: false,
        version: 2,
        currentMonitorStatusId: operationalId.toString(),
        name: "Checkout API",
      });

      /*
       * Each monitor on its own is a find and an UPDATE, with Monitor's
       * hooks, a monitor: one write for all of them is well under it on any
       * machine.
       */
      // eslint-disable-next-line no-console
      console.info(
        `#12190: ${count} monitors paused in ${togetherMs} ms in one write; ${oneAtATimeMs} ms one at a time.`,
      );
      expect(togetherMs).toBeLessThan(oneAtATimeMs * 0.5);
    });

    test("a monitor deleted meanwhile is not written, and a monitor not listed is left as it was", async () => {
      const [kept, deleted, notListed] = await seedMonitors(3);

      await database.query(
        `UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" = $1`,
        [deleted!.toString()],
      );

      // One that never was, too: nothing to write, nothing refused.
      const neverWas: ObjectID = ObjectID.generate();

      await keeping(() => {
        return ScheduledMaintenanceStateTimelineService.disableActiveMonitoringForMonitors(
          [kept!, deleted!, neverWas],
        );
      });

      const rows: Array<MonitorRow> = await rowsOf([
        kept!,
        deleted!,
        notListed!,
      ]);

      expect(
        rows.map((row: MonitorRow): [boolean, number] => {
          return [row.isPausedForMaintenance, row.version];
        }),
      ).toEqual([
        [true, 2],
        [false, 1],
        [false, 1],
      ]);

      expect(hookRuns).toEqual([[kept!.toString()]]);
    });

    test("a monitor listed twice is written once", async () => {
      const [monitorId] = await seedMonitors(1);

      await keeping(() => {
        return ScheduledMaintenanceStateTimelineService.disableActiveMonitoringForMonitors(
          [monitorId!, new ObjectID(monitorId!.toString().toUpperCase())],
        );
      });

      expect(flagWrites()).toHaveLength(1);

      const [row] = await rowsOf([monitorId!]);

      expect(row!.isPausedForMaintenance).toBe(true);
      expect(row!.version).toBe(2);
    });
  },
);
