import Probe from "../../../../Models/DatabaseModels/Probe";
import ProbeService from "../../../../Server/Services/ProbeService";
import logger from "../../../../Server/Utils/Logger";
import GlobalProbeAddToMonitors from "../../../../Server/Utils/Probe/GlobalProbeAddToMonitors";
import GlobalProbeMonitorMove from "../../../../Server/Utils/Probe/GlobalProbeMonitorMove";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import {
  GlobalProbeAddToMonitorsPreview,
  GlobalProbeAddToMonitorsResult,
} from "../../../../Types/Probe/GlobalProbeAddToMonitors";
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

/*
 * ADD A GLOBAL PROBE TO THE MONITORS THAT ARE THERE ALREADY, ON POSTGRES
 * (#12954).
 *
 * Add to Existing Monitors counts the monitors a global probe would be
 * added to, then adds it to them in batches
 * (Server/Utils/Probe/GlobalProbeAddToMonitors). This runs both statements,
 * in the transactions and under the lock the server runs them in, on the
 * Monitor, Project and MonitorProbe tables as the migrations made them:
 *
 *   - the probe goes on every monitor that probes check, in every project
 *     that adds global probes to new monitors, as a row a probe added to a
 *     monitor always was, written by the master admin - and on no monitor
 *     of another type, deleted, made for a network device, of a project
 *     that turned global probes off or was deleted, or that has it already;
 *   - the count says how many that is, and adding again adds nothing;
 *   - a batch at a time, until a batch finds fewer;
 *   - two adds at once, or an add and Move Monitors to the same probe, never
 *     give a monitor two rows of it.
 *
 * Opt in with RUN_POSTGRES_GLOBAL_PROBE_MONITOR_MOVE_TESTS=true, as Move
 * Monitors' test (GlobalProbeMonitorMovePostgres.test.ts), whose lock it
 * shares, against a Postgres migrated to the current head - the Postgres
 * Schema Drift workflow's database right after its drift check. The three
 * tables' STRUCTURE is cloned into a unique schema (search_path holds only
 * that schema) that is dropped afterwards; every row is synthetic.
 * Credentials from DATABASE_USERNAME / DATABASE_PASSWORD, database from
 * GLOBAL_PROBE_MONITOR_MOVE_TEST_DATABASE_NAME or DATABASE_NAME, endpoint
 * from GLOBAL_PROBE_MONITOR_MOVE_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_GLOBAL_PROBE_MONITOR_MOVE_TESTS"] === "true"
    ? describe
    : describe.skip;

const DASHES: RegExp = /-/g;

// An add that waits for another fails within this, never hangs.
const LOCK_TIMEOUT_MS: number = 10000;

interface MonitorProbeRow {
  monitorId: string;
  probeId: string;
  projectId: string;
  isEnabled: boolean;
  version: number;
  lastPingAt: Date | null;
  nextPingAt: Date | null;
  deletedAt: Date | null;
  createdByActorType: string | null;
  createdByUserId: string | null;
}

function globalProbe(id: ObjectID): Probe {
  const probe: Probe = new Probe();
  probe.id = id;
  probe.name = "Probe-1";
  probe.isGlobalProbe = true;
  return probe;
}

describePostgres(
  "Add a global probe to the monitors there are already (#12954), on Postgres",
  () => {
    const schema: string = `global_probe_add_${ObjectID.generate()
      .toString()
      .replace(DASHES, "")}`;
    let database: DataSource;

    const ADMIN_ID: ObjectID = ObjectID.generate();
    let slug: number = 0;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["GLOBAL_PROBE_MONITOR_MOVE_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["GLOBAL_PROBE_MONITOR_MOVE_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["GLOBAL_PROBE_MONITOR_MOVE_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: [],
        schema,
        synchronize: false,
        // Several connections, so adds made at once are made at once.
        extra: {
          options: `-c search_path=${schema} -c lock_timeout=${LOCK_TIMEOUT_MS}`,
          max: 4,
          connectionTimeoutMillis: 20000,
        },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      // LIKE copies no foreign key: a row names its monitor, probe and project alone.
      for (const table of ["Project", "Monitor", "MonitorProbe"]) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      expect(
        (await database.query("SELECT current_schema()"))[0].current_schema,
      ).toBe(schema);
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }

      // What follows an add or a move works on the server's own tables.
      jest
        .spyOn(GlobalProbeAddToMonitors, "followUp")
        .mockResolvedValue(undefined);
      jest
        .spyOn(GlobalProbeMonitorMove, "followUp")
        .mockResolvedValue(undefined);

      for (const table of ["MonitorProbe", "Monitor", "Project"]) {
        await database.query(`DELETE FROM "${schema}"."${table}"`);
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    // The probe the add reads: a global one.
    function probeIsGlobal(id: ObjectID): void {
      jest
        .spyOn(ProbeService, "findOneById")
        .mockResolvedValue(globalProbe(id));
    }

    async function insertProject(data?: {
      addsGlobalProbesToNewMonitors?: boolean | undefined;
      deletedAt?: Date | undefined;
    }): Promise<string> {
      const id: string = ObjectID.generate().toString();
      slug++;

      await database.query(
        `INSERT INTO "${schema}"."Project"
           ("_id", "name", "slug", "version",
            "doNotAddGlobalProbesByDefaultOnNewMonitors", "deletedAt")
         VALUES ($1, $2, $3, 1, $4, $5)`,
        [
          id,
          `Project ${slug}`,
          `project-${slug}-${id}`,
          data?.addsGlobalProbesToNewMonitors === false,
          data?.deletedAt || null,
        ],
      );

      return id;
    }

    async function insertMonitor(data: {
      projectId: string;
      monitorType?: MonitorType | undefined;
      deletedAt?: Date | undefined;
      networkDeviceId?: string | undefined;
    }): Promise<string> {
      const id: string = ObjectID.generate().toString();
      slug++;

      await database.query(
        `INSERT INTO "${schema}"."Monitor"
           ("_id", "projectId", "name", "slug", "monitorType",
            "currentMonitorStatusId", "version", "deletedAt",
            "autoProvisionedNetworkDeviceId")
         VALUES ($1, $2, $3, $4, $5, $6, 1, $7, $8)`,
        [
          id,
          data.projectId,
          `Monitor ${slug}`,
          `monitor-${slug}-${id}`,
          data.monitorType || MonitorType.Website,
          ObjectID.generate().toString(),
          data.deletedAt || null,
          data.networkDeviceId || null,
        ],
      );

      return id;
    }

    async function insertMonitorProbe(data: {
      monitorId: string;
      projectId: string;
      probeId: ObjectID;
      deletedAt?: Date | undefined;
    }): Promise<void> {
      await database.query(
        `INSERT INTO "${schema}"."MonitorProbe"
           ("_id", "projectId", "monitorId", "probeId", "isEnabled",
            "version", "deletedAt")
         VALUES ($1, $2, $3, $4, true, 1, $5)`,
        [
          ObjectID.generate().toString(),
          data.projectId,
          data.monitorId,
          data.probeId.toString(),
          data.deletedAt || null,
        ],
      );
    }

    async function rowsOf(data: {
      probeId: ObjectID;
      monitorId?: string | undefined;
    }): Promise<Array<MonitorProbeRow>> {
      return await database.query(
        `SELECT "monitorId"::text AS "monitorId", "probeId"::text AS "probeId",
           "projectId"::text AS "projectId", "isEnabled", "version",
           "lastPingAt", "nextPingAt", "deletedAt", "createdByActorType",
           "createdByUserId"::text AS "createdByUserId"
         FROM "${schema}"."MonitorProbe"
         WHERE "probeId" = $1 AND ($2::uuid IS NULL OR "monitorId" = $2::uuid)
         ORDER BY "monitorId" ASC`,
        [data.probeId.toString(), data.monitorId || null],
      );
    }

    async function count(
      probeId: ObjectID,
    ): Promise<GlobalProbeAddToMonitorsPreview> {
      return await GlobalProbeAddToMonitors.count({
        probeId: probeId,
        runQuery: async (
          sql: string,
          parameters: Array<unknown>,
        ): Promise<unknown> => {
          return await database.query(sql, parameters);
        },
      });
    }

    async function add(
      probeId: ObjectID,
      batchSize?: number,
    ): Promise<GlobalProbeAddToMonitorsResult> {
      return await GlobalProbeAddToMonitors.add({
        probeId: probeId,
        addedByUserId: ADMIN_ID,
        runQuery: GlobalProbeMonitorMove.inOneTransaction(database.manager),
        batchSize: batchSize,
      });
    }

    test("goes on every monitor probes check in the projects that add global probes to new monitors, and on nothing else", async () => {
      const PROBE: ObjectID = ObjectID.generate();
      const OTHER: ObjectID = ObjectID.generate();
      probeIsGlobal(PROBE);

      const project: string = await insertProject();
      const turnedOff: string = await insertProject({
        addsGlobalProbesToNewMonitors: false,
      });
      const deletedProject: string = await insertProject({
        deletedAt: new Date("2026-02-01T00:00:00.000Z"),
      });

      // Get it.
      const website: string = await insertMonitor({ projectId: project });
      const ping: string = await insertMonitor({
        projectId: project,
        monitorType: MonitorType.Ping,
      });
      const onAnotherProbe: string = await insertMonitor({
        projectId: project,
      });
      await insertMonitorProbe({
        monitorId: onAnotherProbe,
        projectId: project,
        probeId: OTHER,
      });
      const takenOffOnce: string = await insertMonitor({ projectId: project });
      await insertMonitorProbe({
        monitorId: takenOffOnce,
        projectId: project,
        probeId: PROBE,
        deletedAt: new Date("2026-02-01T00:00:00.000Z"),
      });

      // Do not.
      const manual: string = await insertMonitor({
        projectId: project,
        monitorType: MonitorType.Manual,
      });
      const incomingRequest: string = await insertMonitor({
        projectId: project,
        monitorType: MonitorType.IncomingRequest,
      });
      const deletedMonitor: string = await insertMonitor({
        projectId: project,
        deletedAt: new Date("2026-02-01T00:00:00.000Z"),
      });
      const madeForADevice: string = await insertMonitor({
        projectId: project,
        monitorType: MonitorType.Ping,
        networkDeviceId: ObjectID.generate().toString(),
      });
      const hasItAlready: string = await insertMonitor({ projectId: project });
      await insertMonitorProbe({
        monitorId: hasItAlready,
        projectId: project,
        probeId: PROBE,
      });
      const inATurnedOffProject: string = await insertMonitor({
        projectId: turnedOff,
      });
      const inADeletedProject: string = await insertMonitor({
        projectId: deletedProject,
      });

      expect(await count(PROBE)).toEqual({ monitorCount: 4 });

      const before: number = Date.now();
      expect(await add(PROBE)).toEqual({ addedMonitorCount: 4 });

      for (const monitorId of [website, ping, onAnotherProbe, takenOffOnce]) {
        const live: Array<MonitorProbeRow> = (
          await rowsOf({ probeId: PROBE, monitorId: monitorId })
        ).filter((row: MonitorProbeRow) => {
          return row.deletedAt === null;
        });

        expect(live).toHaveLength(1);
        const row: MonitorProbeRow = live[0]!;
        // As a probe added to a monitor always was: on, and due now.
        expect(row.projectId).toBe(project);
        expect(row.isEnabled).toBe(true);
        expect(row.version).toBe(1);
        expect(row.nextPingAt!.getTime()).toBeGreaterThanOrEqual(before - 1000);
        expect(row.lastPingAt!.getTime()).toBe(row.nextPingAt!.getTime());
        // Written by the server admin who asked.
        expect(row.createdByActorType).toBe("MasterAdmin");
        expect(row.createdByUserId).toBe(ADMIN_ID.toString());
      }

      for (const monitorId of [
        manual,
        incomingRequest,
        deletedMonitor,
        madeForADevice,
        inATurnedOffProject,
        inADeletedProject,
      ]) {
        expect(await rowsOf({ probeId: PROBE, monitorId: monitorId })).toEqual(
          [],
        );
      }

      // The one that had it keeps its one row.
      expect(
        await rowsOf({ probeId: PROBE, monitorId: hasItAlready }),
      ).toHaveLength(1);
      // Another probe's row is left as it was.
      expect(
        await rowsOf({ probeId: OTHER, monitorId: onAnotherProbe }),
      ).toHaveLength(1);

      // Adding again adds nothing, and there is nothing left to count.
      expect(await count(PROBE)).toEqual({ monitorCount: 0 });
      expect(await add(PROBE)).toEqual({ addedMonitorCount: 0 });
      // The four added, the one it had, and the one taken off once.
      expect(await rowsOf({ probeId: PROBE })).toHaveLength(6);
    });

    test("adds a batch at a time, until a batch finds fewer", async () => {
      const PROBE: ObjectID = ObjectID.generate();
      probeIsGlobal(PROBE);

      const project: string = await insertProject();
      const monitors: Array<string> = [];

      for (let index: number = 0; index < 5; index++) {
        monitors.push(await insertMonitor({ projectId: project }));
      }

      const statements: Array<string> = [];
      const runInOne: (
        sql: string,
        parameters: Array<unknown>,
      ) => Promise<unknown> = GlobalProbeMonitorMove.inOneTransaction(
        database.manager,
      );

      expect(
        await GlobalProbeAddToMonitors.add({
          probeId: PROBE,
          runQuery: async (
            sql: string,
            parameters: Array<unknown>,
          ): Promise<unknown> => {
            statements.push(sql);
            return await runInOne(sql, parameters);
          },
          batchSize: 2,
        }),
      ).toEqual({ addedMonitorCount: 5 });

      // 2, 2 and 1.
      expect(statements).toHaveLength(3);
      expect(
        (await rowsOf({ probeId: PROBE })).map((row: MonitorProbeRow) => {
          return row.monitorId;
        }),
      ).toEqual([...monitors].sort());
    });

    test("two adds at once never give a monitor two rows of the probe", async () => {
      const PROBE: ObjectID = ObjectID.generate();
      probeIsGlobal(PROBE);

      const project: string = await insertProject();

      for (let index: number = 0; index < 20; index++) {
        await insertMonitor({ projectId: project });
      }

      const results: Array<GlobalProbeAddToMonitorsResult> = await Promise.all([
        add(PROBE, 3),
        add(PROBE, 3),
      ]);

      expect(
        results[0]!.addedMonitorCount + results[1]!.addedMonitorCount,
      ).toBe(20);

      const rows: Array<MonitorProbeRow> = await rowsOf({ probeId: PROBE });
      expect(rows).toHaveLength(20);
      expect(
        new Set(
          rows.map((row: MonitorProbeRow) => {
            return row.monitorId;
          }),
        ).size,
      ).toBe(20);
    });

    test("an add and Move Monitors to the same probe at once never give a monitor two rows of it", async () => {
      const OLD: ObjectID = ObjectID.generate();
      const NEW: ObjectID = ObjectID.generate();
      probeIsGlobal(NEW);
      jest
        .spyOn(ProbeService, "findBy")
        .mockResolvedValue([globalProbe(OLD), globalProbe(NEW)]);

      const project: string = await insertProject();
      const monitors: Array<string> = [];

      for (let index: number = 0; index < 20; index++) {
        const monitorId: string = await insertMonitor({ projectId: project });
        monitors.push(monitorId);
        await insertMonitorProbe({
          monitorId: monitorId,
          projectId: project,
          probeId: OLD,
        });
      }

      await Promise.all([
        add(NEW, 3),
        GlobalProbeMonitorMove.move({
          fromProbeId: OLD,
          toProbeId: NEW,
          movedByUserId: ADMIN_ID,
          runQuery: GlobalProbeMonitorMove.inOneTransaction(database.manager),
        }),
      ]);

      for (const monitorId of monitors) {
        expect(
          await rowsOf({ probeId: NEW, monitorId: monitorId }),
        ).toHaveLength(1);
      }
    });
  },
);
