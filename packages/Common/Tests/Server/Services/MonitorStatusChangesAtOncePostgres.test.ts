import Entities from "../../../Models/DatabaseModels/Index";
import MonitorStatusTimeline from "../../../Models/DatabaseModels/MonitorStatusTimeline";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore, {
  SemaphoreLockTimeoutError,
} from "../../../Server/Infrastructure/Semaphore";
import DatabaseService from "../../../Server/Services/DatabaseService";
import MonitorService, {
  MONITOR_STATUS_CHANGES_AT_ONCE,
} from "../../../Server/Services/MonitorService";
import MonitorStatusTimelineService from "../../../Server/Services/MonitorStatusTimelineService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { BatchedMonitorStatusChange } from "../../../Server/Utils/Monitor/MonitorStatusChangeBatch";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../../Types/JSON";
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
import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";

jest.mock("../../../Server/Utils/Logger");

/*
 * MANY MONITORS' STATUS CHANGED A FEW AT A TIME, AGAINST POSTGRES (#12189).
 *
 * An incident declared on many monitors, or resolved, and a maintenance
 * event starting or ending, put each of its monitors in a status
 * (MonitorService.changeMonitorStatus). Each monitor's latest status was
 * read, then its status change made - a status timeline row written under
 * the monitor's lock, the row before it closed, the monitor's status
 * written - one monitor after the other: an event on 500 monitors waited
 * for 1,000 reads and 500 status changes in a row.
 *
 * Now the statuses are read in one statement for up to a thousand
 * monitors, and the status changes are made MONITOR_STATUS_CHANGES_AT_ONCE
 * at a time. These run the real MonitorService and
 * MonitorStatusTimelineService on real rows and check that the timelines
 * end as they did one at a time - each monitor's old row closed where its
 * new one starts, one row open, the monitor's status and the row's cause
 * and owner flag - against the code before #12189 run on monitors seeded
 * the same way (oneAtATime below): that the statuses are read in one
 * statement, that no more than MONITOR_STATUS_CHANGES_AT_ONCE status
 * changes are made at once, that they are followed up in the order given,
 * and that they take less time.
 *
 * Only the per-monitor lock (in memory), the monitor's own update hooks,
 * feed items, workflows, realtime and what follows status changes made
 * together (recorded instead) are stubbed. The real services run in a
 * uniquely named schema holding structure-only clones (LIKE ... INCLUDING
 * ALL) of the tables they read and write; the schema is dropped afterwards.
 * The case that times them sends each statement a millisecond after it is
 * asked for, as to a database across a network (see there).
 *
 * Opt in with RUN_POSTGRES_MONITOR_STATUS_CHANGES_AT_ONCE_TESTS=true
 * against a database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_MONITOR_STATUS_CHANGES_AT_ONCE_TESTS=true \
 *   MONITOR_STATUS_CHANGES_AT_ONCE_TEST_DATABASE_HOST=127.0.0.1 \
 *   MONITOR_STATUS_CHANGES_AT_ONCE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/MonitorStatusChangesAtOncePostgres.test.ts
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MONITOR_STATUS_CHANGES_AT_ONCE_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = [
  "Project",
  "MonitorStatus",
  "Monitor",
  "MonitorStatusTimeline",
];

const HOUR_MS: number = 60 * 60 * 1000;

const CAUSE: string = "Changed because of maintenance event: 12189";

// Statements that open, close or name a transaction, not kept.
const TRANSACTION_CONTROL: RegExp =
  /^\s*(START TRANSACTION|BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE SAVEPOINT|SET )/i;

// A read of many monitors' current statuses: the table, under the test's schema.
const FROM_STATUS_TIMELINE: RegExp = /FROM (\S+\.)?"MonitorStatusTimeline"/;
const OPEN_STATUSES_ONLY: RegExp = /"endsAt" IS NULL/;
const ANY_OF_MONITORS: RegExp = /"monitorId" = ANY\(CAST\(/;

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

// A status timeline row as it ends, to compare one way with the other.
interface RowShape {
  status: string;
  isOpen: boolean;
  // Closed where the next row starts (or open, the last).
  endsWhereNextStarts: boolean;
  rootCause: string | null;
  isOwnerNotified: boolean;
  isMonitoringOff: boolean;
}

describePostgres(
  "Many monitors' status changed a few at a time, against Postgres (#12189)",
  () => {
    const schema: string = `status_changes_at_once_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    const statementLog: StatementLog = new StatementLog();

    let database: DataSource;
    let held: Set<string>;
    let projectId: ObjectID;
    let operationalId: ObjectID;
    let maintenanceId: ObjectID;
    let degradedId: ObjectID;

    // What followed status changes made together, as it was handed over.
    let followedUp: Array<Array<BatchedMonitorStatusChange>>;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["MONITOR_STATUS_CHANGES_AT_ONCE_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["MONITOR_STATUS_CHANGES_AT_ONCE_TEST_DATABASE_PORT"] ||
            "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["MONITOR_STATUS_CHANGES_AT_ONCE_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        logging: ["query"],
        logger: statementLog,
        extra: { options: `-c search_path=${schema},public`, max: 20 },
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

      held = new Set<string>();

      getJestSpyOn(Semaphore, "lock").mockImplementation((async (data: {
        key: string;
        namespace: string;
      }): Promise<{ name: string }> => {
        const name: string = `${data.namespace}-${data.key}`;

        if (held.has(name)) {
          throw new SemaphoreLockTimeoutError(`Acquire mutex ${name} timeout`);
        }

        held.add(name);
        return { name: name };
      }) as never);

      getJestSpyOn(Semaphore, "release").mockImplementation((async (mutex: {
        name: string;
      }): Promise<void> => {
        held.delete(mutex.name);
      }) as never);

      stubProjectDirectory({});
      stubReadableParents();

      // The monitor's own update hooks are about other writes.
      getJestSpyOn(
        MonitorService as never,
        "onBeforeUpdate",
      ).mockImplementation((async (updateBy: unknown) => {
        return { updateBy: updateBy, carryForward: null };
      }) as never);
      getJestSpyOn(
        MonitorService as never,
        "onUpdateSuccess",
      ).mockImplementation((async (onUpdate: unknown) => {
        return onUpdate;
      }) as never);

      // What a status change leads to once the lock is given back.
      getJestSpyOn(
        MonitorStatusTimelineService as never,
        "bridgeCurrentStatusToNetworkSites",
      ).mockResolvedValue(undefined as never);
      getJestSpyOn(
        MonitorStatusTimelineService as never,
        "createStatusChangeFeedItem",
      ).mockResolvedValue(null as never);
      getJestSpyOn(
        DatabaseService.prototype,
        "onTriggerWorkflow",
      ).mockResolvedValue(undefined as never);
      getJestSpyOn(
        DatabaseService.prototype,
        "onTriggerRealtime",
      ).mockResolvedValue(undefined as never);

      followedUp = [];
      getJestSpyOn(
        MonitorStatusTimelineService as never,
        "followUpStatusChangesTogether",
      ).mockImplementation((async (
        changes: Array<BatchedMonitorStatusChange>,
      ): Promise<void> => {
        followedUp.push(changes);
      }) as never);

      await database.query(
        TABLES.map((table: string): string => {
          return `DELETE FROM "${schema}"."${table}"`;
        }).join("; "),
      );

      statementLog.isKeeping = false;
      statementLog.statements = [];

      projectId = ObjectID.generate();
      await seedProject();
    });

    afterAll(async () => {
      jest.restoreAllMocks();
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    async function seedProject(): Promise<void> {
      await database.query(
        `INSERT INTO "Project" ("_id", "name", "slug", "version")
         VALUES ($1, 'Status changes at once test', $2, 1)`,
        [
          projectId.toString(),
          `status-changes-at-once-${projectId.toString()}`,
        ],
      );

      operationalId = await seedMonitorStatus("Operational", 0, true);
      maintenanceId = await seedMonitorStatus("Under Maintenance", 1, false);
      degradedId = await seedMonitorStatus("Degraded", 2, false);
    }

    async function seedMonitorStatus(
      name: string,
      priority: number,
      isOperationalState: boolean,
    ): Promise<ObjectID> {
      const id: ObjectID = ObjectID.generate();

      await database.query(
        `INSERT INTO "MonitorStatus"
         ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "version")
         VALUES ($1, $2, $3, $4, '#000000', $5, $6, false, 1)`,
        [
          id.toString(),
          projectId.toString(),
          name,
          `${name.toLowerCase().replace(/ /g, "-")}-${id.toString()}`,
          priority,
          isOperationalState,
        ],
      );

      return id;
    }

    /*
     * Monitors with the same history: their status rows, oldest first, the
     * last open. Written a statement a table, for all of them.
     */
    async function seedMonitors(
      count: number,
      history: Array<ObjectID>,
    ): Promise<Array<ObjectID>> {
      const ids: Array<ObjectID> = Array.from({ length: count }, () => {
        return ObjectID.generate();
      });
      const idValues: Array<string> = ids.map((id: ObjectID): string => {
        return id.toString();
      });
      const statusId: ObjectID = history[history.length - 1] || operationalId;

      await database.query(
        `INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version")
         SELECT id, $2, 'Checkout API', 'checkout-api-' || id::text, 'API', $3, 1
         FROM unnest($1::uuid[]) AS id`,
        [idValues, projectId.toString(), statusId.toString()],
      );

      const starts: Array<Date> = history.map(
        (_statusId: ObjectID, index: number): Date => {
          return new Date(Date.now() - (history.length - index + 1) * HOUR_MS);
        },
      );

      for (const [index, rowStatusId] of history.entries()) {
        await database.query(
          `INSERT INTO "MonitorStatusTimeline"
           ("_id", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "isMonitoringOff", "isOwnerNotified", "version")
           SELECT gen_random_uuid(), $2, id, $3, $4, $5, false, true, 1
           FROM unnest($1::uuid[]) AS id`,
          [
            idValues,
            projectId.toString(),
            rowStatusId.toString(),
            starts[index]!,
            starts[index + 1] || null,
          ],
        );
      }

      return ids;
    }

    async function seedMonitor(history: Array<ObjectID>): Promise<ObjectID> {
      const [id] = await seedMonitors(1, history);

      return id!;
    }

    async function seedRow(data: {
      monitorId: ObjectID;
      statusId: ObjectID;
      startsAt: Date;
      endsAt: Date | null;
    }): Promise<void> {
      await database.query(
        `INSERT INTO "MonitorStatusTimeline"
         ("_id", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "isMonitoringOff", "isOwnerNotified", "version")
         VALUES ($1, $2, $3, $4, $5, $6, false, true, 1)`,
        [
          ObjectID.generate().toString(),
          projectId.toString(),
          data.monitorId.toString(),
          data.statusId.toString(),
          data.startsAt,
          data.endsAt,
        ],
      );
    }

    function rootProps(): DatabaseCommonInteractionProps {
      return { isRoot: true };
    }

    async function changeStatus(
      monitorIds: Array<ObjectID>,
      statusId: ObjectID,
    ): Promise<void> {
      await MonitorService.changeMonitorStatus(
        projectId,
        monitorIds,
        statusId,
        true,
        CAUSE,
        { reason: "12189" } as JSONObject,
        rootProps(),
      );
    }

    /*
     * The code before #12189: each monitor's latest status read, then its
     * status change made, one monitor after the other, in a batch as
     * changeMonitorStatus opens for many.
     */
    async function oneAtATime(
      monitorIds: Array<ObjectID>,
      statusId: ObjectID,
    ): Promise<void> {
      await MonitorService.followUpStatusChangesTogether(
        async (): Promise<void> => {
          for (const monitorId of monitorIds) {
            const last: MonitorStatusTimeline | null =
              await MonitorStatusTimelineService.findOneBy({
                query: { monitorId: monitorId, projectId: projectId },
                select: { _id: true, monitorStatusId: true },
                sort: { startsAt: SortOrder.Descending },
                props: { isRoot: true },
              });

            if (last?.monitorStatusId?.toString() === statusId.toString()) {
              continue;
            }

            await (
              MonitorService as unknown as {
                changeOneMonitorStatus: (data: {
                  projectId: ObjectID;
                  monitorId: ObjectID;
                  monitorStatusId: ObjectID;
                  notifyOwners: boolean;
                  rootCause: string | undefined;
                  statusChangeLog: JSONObject | undefined;
                  props: DatabaseCommonInteractionProps;
                }) => Promise<void>;
              }
            ).changeOneMonitorStatus({
              projectId: projectId,
              monitorId: monitorId,
              monitorStatusId: statusId,
              notifyOwners: true,
              rootCause: CAUSE,
              statusChangeLog: { reason: "12189" } as JSONObject,
              props: rootProps(),
            });
          }
        },
      );
    }

    // Each monitor's rows, oldest first, as they ended.
    async function shapesOf(
      monitorIds: Array<ObjectID>,
    ): Promise<Array<Array<RowShape>>> {
      const shapes: Array<Array<RowShape>> = [];

      for (const monitorId of monitorIds) {
        const rows: Array<{
          monitorStatusId: string;
          startsAt: Date;
          endsAt: Date | null;
          rootCause: string | null;
          isOwnerNotified: boolean;
          isMonitoringOff: boolean;
        }> = await database.query(
          `SELECT "monitorStatusId", "startsAt", "endsAt", "rootCause", "isOwnerNotified", "isMonitoringOff"
           FROM "MonitorStatusTimeline" WHERE "monitorId" = $1 AND "deletedAt" IS NULL
           ORDER BY "startsAt" ASC`,
          [monitorId.toString()],
        );

        shapes.push(
          rows.map(
            (
              row: {
                monitorStatusId: string;
                startsAt: Date;
                endsAt: Date | null;
                rootCause: string | null;
                isOwnerNotified: boolean;
                isMonitoringOff: boolean;
              },
              index: number,
            ): RowShape => {
              const next: { startsAt: Date } | undefined = rows[index + 1];

              return {
                status: nameOf(row.monitorStatusId),
                isOpen: row.endsAt === null,
                endsWhereNextStarts: next
                  ? row.endsAt?.getTime() === next.startsAt.getTime()
                  : row.endsAt === null,
                rootCause: row.rootCause,
                isOwnerNotified: row.isOwnerNotified,
                isMonitoringOff: row.isMonitoringOff,
              };
            },
          ),
        );
      }

      return shapes;
    }

    function nameOf(statusId: string): string {
      return (
        {
          [operationalId.toString()]: "Operational",
          [maintenanceId.toString()]: "Under Maintenance",
          [degradedId.toString()]: "Degraded",
        }[statusId] || statusId
      );
    }

    async function currentStatusesOf(
      monitorIds: Array<ObjectID>,
    ): Promise<Array<string>> {
      const statuses: Array<string> = [];

      for (const monitorId of monitorIds) {
        const rows: Array<{ currentMonitorStatusId: string }> =
          await database.query(
            `SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1`,
            [monitorId.toString()],
          );

        statuses.push(nameOf(rows[0]!.currentMonitorStatusId));
      }

      return statuses;
    }

    // The reads of many monitors' current statuses, among the statements kept.
    function currentStatusReads(): Array<Statement> {
      return statementLog.statements.filter((statement: Statement): boolean => {
        return (
          FROM_STATUS_TIMELINE.test(statement.sql) &&
          OPEN_STATUSES_ONLY.test(statement.sql) &&
          ANY_OF_MONITORS.test(statement.sql)
        );
      });
    }

    // The statements kept that name one of these monitors.
    function statementsNaming(monitorIds: Array<ObjectID>): Array<Statement> {
      const ids: Set<string> = new Set(
        monitorIds.map((id: ObjectID): string => {
          return id.toString();
        }),
      );

      return statementLog.statements.filter((statement: Statement): boolean => {
        return statement.parameters.some((parameter: unknown): boolean => {
          return (
            (typeof parameter === "string" && ids.has(parameter)) ||
            (Array.isArray(parameter) &&
              parameter.some((value: unknown): boolean => {
                return typeof value === "string" && ids.has(value);
              }))
          );
        });
      });
    }

    // Counts the status changes being made at once while `work` runs.
    async function countingAtOnce(
      work: () => Promise<void>,
    ): Promise<{ mostAtOnce: number; made: number }> {
      const create: typeof MonitorStatusTimelineService.create =
        MonitorStatusTimelineService.create.bind(MonitorStatusTimelineService);
      const counts: { running: number; mostAtOnce: number; made: number } = {
        running: 0,
        mostAtOnce: 0,
        made: 0,
      };

      const spy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(MonitorStatusTimelineService, "create")
        .mockImplementation(
          async (
            createBy: CreateBy<MonitorStatusTimeline>,
          ): Promise<MonitorStatusTimeline> => {
            counts.running++;
            counts.made++;
            counts.mostAtOnce = Math.max(counts.mostAtOnce, counts.running);

            try {
              return await create(createBy);
            } finally {
              counts.running--;
            }
          },
        );

      try {
        await work();
      } finally {
        spy.mockRestore();
      }

      return { mostAtOnce: counts.mostAtOnce, made: counts.made };
    }

    test("200 monitors put in a status end as one at a time left them: the old row closed where the new one starts, one row open, the monitor's status, the cause and the owners to be told", async () => {
      const history: Array<ObjectID> = [degradedId, operationalId];
      const changed: Array<ObjectID> = await seedMonitors(200, history);
      const baseline: Array<ObjectID> = await seedMonitors(200, history);

      await changeStatus(changed, maintenanceId);
      await oneAtATime(baseline, maintenanceId);

      const changedShapes: Array<Array<RowShape>> = await shapesOf(changed);

      expect(changedShapes).toEqual(await shapesOf(baseline));

      for (const shape of changedShapes) {
        expect(shape).toEqual([
          {
            status: "Degraded",
            isOpen: false,
            endsWhereNextStarts: true,
            rootCause: null,
            isOwnerNotified: true,
            isMonitoringOff: false,
          },
          {
            status: "Operational",
            isOpen: false,
            endsWhereNextStarts: true,
            rootCause: null,
            isOwnerNotified: true,
            isMonitoringOff: false,
          },
          {
            status: "Under Maintenance",
            isOpen: true,
            endsWhereNextStarts: true,
            rootCause: CAUSE,
            // notifyOwners: the owner notification job tells each monitor's owners.
            isOwnerNotified: false,
            isMonitoringOff: false,
          },
        ]);
      }

      expect(await currentStatusesOf(changed)).toEqual(
        changed.map((): string => {
          return "Under Maintenance";
        }),
      );
      expect(await currentStatusesOf(baseline)).toEqual(
        await currentStatusesOf(changed),
      );

      // The status change log is kept on each new row, as before.
      const logs: Array<{ statusChangeLog: JSONObject | null }> =
        await database.query(
          `SELECT "statusChangeLog" FROM "MonitorStatusTimeline" WHERE "monitorId" = ANY($1) AND "endsAt" IS NULL`,
          [
            changed.map((id: ObjectID): string => {
              return id.toString();
            }),
          ],
        );

      expect(logs).toHaveLength(200);

      for (const log of logs) {
        expect(log.statusChangeLog).toEqual({ reason: "12189" });
      }
    });

    test("their statuses are read in one statement, not one a monitor, and a monitor already in the status is not read or written again", async () => {
      const toChange: Array<ObjectID> = await seedMonitors(60, [operationalId]);
      const alreadyThere: Array<ObjectID> = await seedMonitors(40, [
        operationalId,
        maintenanceId,
      ]);
      const ids: Array<ObjectID> = [...toChange, ...alreadyThere];

      statementLog.isKeeping = true;
      await changeStatus(ids, maintenanceId);
      statementLog.isKeeping = false;

      const reads: Array<Statement> = currentStatusReads();

      expect(reads).toHaveLength(1);
      // Every monitor named, as one array.
      expect(
        reads[0]!.parameters.find((parameter: unknown): boolean => {
          return Array.isArray(parameter);
        }),
      ).toHaveLength(100);

      // Read once for all, and nothing more of them: no lock, no row, no write.
      expect(statementsNaming(alreadyThere)).toEqual(reads);

      const shapes: Array<Array<RowShape>> = await shapesOf(alreadyThere);

      for (const shape of shapes) {
        expect(
          shape.map((row: RowShape): string => {
            return row.status;
          }),
        ).toEqual(["Operational", "Under Maintenance"]);
      }

      expect(
        (await shapesOf(toChange)).map((shape: Array<RowShape>): number => {
          return shape.length;
        }),
      ).toEqual(
        toChange.map((): number => {
          return 2;
        }),
      );
    });

    test("a monitor with more than one row open is left to its status change's own check: no row where its latest is the status, one where it is not", async () => {
      // An orphan left open by a race long since fixed, under the open latest.
      const latestIsTheStatus: ObjectID = await seedMonitor([operationalId]);
      await seedRow({
        monitorId: latestIsTheStatus,
        statusId: maintenanceId,
        startsAt: new Date(Date.now() - HOUR_MS),
        endsAt: null,
      });

      const orphanIsTheStatus: ObjectID = await seedMonitor([maintenanceId]);
      await seedRow({
        monitorId: orphanIsTheStatus,
        statusId: degradedId,
        startsAt: new Date(Date.now() - HOUR_MS),
        endsAt: null,
      });

      statementLog.isKeeping = true;
      await changeStatus([latestIsTheStatus, orphanIsTheStatus], maintenanceId);
      statementLog.isKeeping = false;

      const shapes: Array<Array<RowShape>> = await shapesOf([
        latestIsTheStatus,
        orphanIsTheStatus,
      ]);

      // Its latest is already the status: nothing written, as before.
      expect(
        shapes[0]!.map((row: RowShape): string => {
          return row.status;
        }),
      ).toEqual(["Operational", "Under Maintenance"]);

      // Its latest is not: the status change is made, as before.
      expect(
        shapes[1]!.map((row: RowShape): string => {
          return row.status;
        }),
      ).toEqual(["Under Maintenance", "Degraded", "Under Maintenance"]);
      expect(shapes[1]![2]!.isOpen).toBe(true);
      expect(shapes[1]![1]!.endsWhereNextStarts).toBe(true);

      expect(currentStatusReads()).toHaveLength(1);
    });

    test("never more than MONITOR_STATUS_CHANGES_AT_ONCE at once, followed up in the order given, and quicker than one at a time", async () => {
      const count: number = 160;
      const changed: Array<ObjectID> = await seedMonitors(count, [
        operationalId,
      ]);
      const baseline: Array<ObjectID> = await seedMonitors(count, [
        operationalId,
      ]);

      // Warm: the first create of a process reads its column metadata.
      const warm: Array<ObjectID> = await seedMonitors(2, [operationalId]);
      await changeStatus(warm, degradedId);
      followedUp = [];

      /*
       * What MONITOR_STATUS_CHANGES_AT_ONCE overlaps is each status change's
       * wait for the database: ten statements a monitor (1,601 for the 160
       * at once, with the one read of their statuses; 1,760 one at a time),
       * one after the other, each a round trip. To a database on the same
       * machine, as here and in CI, a round trip costs next to nothing, and
       * a status change spends its time in the server's own work, which one
       * thread does at any concurrency (the event loop was busy 94-96% of
       * the status changes made at once, measured). What was left to
       * overlap was the runner's commits, so the case measured how quick
       * the runner's disk is against its processor: on CI, at once took
       * 0.56 to 0.71 of the time of one at a time on the runs that passed,
       * and failed on two (1,569 ms against 1,617 on 3934a71c84f, 1,520
       * against 1,342 on c95eaabc8ea). So each statement of both measured
       * runs waits a millisecond first, as one to a database across a
       * network does (as #12190's timed release does in
       * MonitorPauseHeldStatusPostgres).
       */
      const ROUND_TRIP_MS: number = 1;
      const realQuery: PostgresQueryRunner["query"] =
        PostgresQueryRunner.prototype.query;
      PostgresQueryRunner.prototype.query = async function (
        this: PostgresQueryRunner,
        ...args: Parameters<PostgresQueryRunner["query"]>
      ): ReturnType<PostgresQueryRunner["query"]> {
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, ROUND_TRIP_MS);
        });
        return realQuery.apply(this, args);
      };

      let atOnceMs: number = 0;
      let oneAtATimeMs: number = 0;
      let counted: { mostAtOnce: number; made: number } = {
        mostAtOnce: 0,
        made: 0,
      };

      try {
        counted = await countingAtOnce(async (): Promise<void> => {
          const startedAt: number = performance.now();
          await changeStatus(changed, maintenanceId);
          atOnceMs = performance.now() - startedAt;
        });

        const startedAt: number = performance.now();
        await oneAtATime(baseline, maintenanceId);
        oneAtATimeMs = performance.now() - startedAt;
      } finally {
        PostgresQueryRunner.prototype.query = realQuery;
      }

      expect(counted.made).toBe(count);
      expect(counted.mostAtOnce).toBe(MONITOR_STATUS_CHANGES_AT_ONCE);

      // Followed up together, in the order given.
      expect(followedUp).toHaveLength(2);
      expect(
        followedUp[0]!.map((change: BatchedMonitorStatusChange): string => {
          return change.monitorId.toString();
        }),
      ).toEqual(
        changed.map((id: ObjectID): string => {
          return id.toString();
        }),
      );
      expect(
        followedUp[0]!.every((change: BatchedMonitorStatusChange): boolean => {
          return (
            change.isCurrent &&
            change.monitorStatusId.toString() === maintenanceId.toString()
          );
        }),
      ).toBe(true);

      expect(await shapesOf(changed)).toEqual(await shapesOf(baseline));

      // eslint-disable-next-line no-console
      console.info(
        `#12189: ${count} monitors' status changed in ${Math.round(atOnceMs)} ms, ${MONITOR_STATUS_CHANGES_AT_ONCE} at a time; ${Math.round(oneAtATimeMs)} ms one at a time; each statement a ${ROUND_TRIP_MS} ms round trip.`,
      );

      /*
       * Each status change's own work in this process is not shared out,
       * only its waits on Postgres are: MONITOR_STATUS_CHANGES_AT_ONCE
       * status changes wait their round trips together, and finish well
       * inside the time of one at a time: 0.15 of it, measured; with
       * commits that wait for no disk and this process on half a core, as
       * on a slow runner, 0.23 (0.77 without the millisecond), and 0.38 on
       * a quarter of a core. Held to a quarter less, for a busy CI runner.
       */
      expect(atOnceMs).toBeLessThan(oneAtATimeMs * 0.75);
    });
  },
);
