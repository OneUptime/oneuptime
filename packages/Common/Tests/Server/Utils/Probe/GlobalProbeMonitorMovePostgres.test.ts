import Probe from "../../../../Models/DatabaseModels/Probe";
import ProbeService from "../../../../Server/Services/ProbeService";
import logger from "../../../../Server/Utils/Logger";
import GlobalProbeMonitorMove from "../../../../Server/Utils/Probe/GlobalProbeMonitorMove";
import ObjectID from "../../../../Types/ObjectID";
import { GlobalProbeMonitorMoveResult } from "../../../../Types/Probe/GlobalProbeMonitorMove";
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
import { SpyInstance } from "jest-mock";
import { DataSource } from "typeorm";

/*
 * MOVE MONITORS OF A GLOBAL PROBE TO ANOTHER, ON POSTGRES (#12952).
 *
 * A global probe that came back under a new key is a new row of its name,
 * and its monitors stay on the old one. Move Monitors moves them in one
 * statement (Server/Utils/Probe/GlobalProbeMonitorMove), and this runs that
 * statement, in the transaction and under the lock the server runs it in,
 * on the MonitorProbe table as the migrations made it:
 *
 *   - every monitor of the probe moved from runs on the probe moved to,
 *     reset as a row whose probe changes always was, its switch, project
 *     and monitor kept, and marked as changed by the master admin;
 *   - a monitor that already ran on both is left as it was, and counted;
 *   - a deleted row, and every other probe's, are left alone;
 *   - moving again moves nothing more;
 *   - two probes moved to one at the same time never give a monitor that
 *     ran on both two rows of it.
 *
 * Opt in with RUN_POSTGRES_GLOBAL_PROBE_MONITOR_MOVE_TESTS=true against a
 * Postgres migrated to the current head - the Postgres Schema Drift
 * workflow's database right after its drift check. The MonitorProbe table's
 * STRUCTURE is cloned into a unique schema (search_path holds only that
 * schema) that is dropped afterwards; every row is synthetic. Credentials
 * from DATABASE_USERNAME / DATABASE_PASSWORD, database from
 * GLOBAL_PROBE_MONITOR_MOVE_TEST_DATABASE_NAME or DATABASE_NAME, endpoint
 * from GLOBAL_PROBE_MONITOR_MOVE_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_GLOBAL_PROBE_MONITOR_MOVE_TESTS"] === "true"
    ? describe
    : describe.skip;

const DASHES: RegExp = /-/g;

// A move that waits for another fails within this, never hangs.
const LOCK_TIMEOUT_MS: number = 10000;

interface MonitorProbeRow {
  _id: string;
  monitorId: string;
  probeId: string;
  projectId: string;
  isEnabled: boolean;
  version: number;
  lastMonitoringLog: unknown;
  lastCheckTimes: unknown;
  nextPingAt: Date | null;
  deletedAt: Date | null;
  lastModifiedByActorType: string | null;
  lastModifiedByUserId: string | null;
}

function globalProbe(id: ObjectID): Probe {
  const probe: Probe = new Probe();
  probe.id = id;
  probe.name = "Probe-1";
  probe.isGlobalProbe = true;
  return probe;
}

describePostgres(
  "Move Monitors of a global probe to another (#12952), on Postgres",
  () => {
    const schema: string = `global_probe_move_${ObjectID.generate()
      .toString()
      .replace(DASHES, "")}`;
    let database: DataSource;

    const PROJECT_ID: string = ObjectID.generate().toString();
    const ADMIN_ID: ObjectID = ObjectID.generate();

    let followUp: SpyInstance<typeof GlobalProbeMonitorMove.followUp>;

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
        // Several connections, so moves made at once are made at once.
        extra: {
          options: `-c search_path=${schema} -c lock_timeout=${LOCK_TIMEOUT_MS}`,
          max: 4,
          connectionTimeoutMillis: 20000,
        },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      // LIKE copies no foreign key: a row names a monitor and a probe alone.
      await database.query(
        `CREATE TABLE "${schema}"."MonitorProbe" (LIKE public."MonitorProbe" INCLUDING ALL)`,
      );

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

      followUp = jest
        .spyOn(GlobalProbeMonitorMove, "followUp")
        .mockResolvedValue(undefined);

      await database.query(`DELETE FROM "${schema}"."MonitorProbe"`);
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    // The probes the move reads: every one global.
    function probesAre(...ids: Array<ObjectID>): void {
      jest.spyOn(ProbeService, "findBy").mockResolvedValue(
        ids.map((id: ObjectID) => {
          return globalProbe(id);
        }),
      );
    }

    async function insertRow(data: {
      monitorId: string;
      probeId: ObjectID;
      isEnabled?: boolean | undefined;
      createdAt?: Date | undefined;
      deletedAt?: Date | undefined;
    }): Promise<string> {
      const id: string = ObjectID.generate().toString();

      await database.query(
        `INSERT INTO "${schema}"."MonitorProbe"
           ("_id", "projectId", "monitorId", "probeId", "isEnabled", "version",
            "createdAt", "deletedAt", "lastMonitoringLog", "lastCheckTimes",
            "lastPingAt", "nextPingAt")
         VALUES ($1, $2, $3, $4, $5, 3, $6, $7,
            '{"responseStatusCode": 200}'::jsonb, '{"step": "2026-01-01T00:00:00.000Z"}'::jsonb,
            '2026-01-01T00:00:00.000Z', '2026-01-01T00:01:00.000Z')`,
        [
          id,
          PROJECT_ID,
          data.monitorId,
          data.probeId.toString(),
          data.isEnabled ?? true,
          data.createdAt || new Date("2026-01-01T00:00:00.000Z"),
          data.deletedAt || null,
        ],
      );

      return id;
    }

    async function rowsOf(monitorId: string): Promise<Array<MonitorProbeRow>> {
      return await database.query(
        `SELECT "_id"::text AS "_id", "monitorId"::text AS "monitorId",
           "probeId"::text AS "probeId", "projectId"::text AS "projectId",
           "isEnabled", "version", "lastMonitoringLog", "lastCheckTimes",
           "nextPingAt", "deletedAt", "lastModifiedByActorType",
           "lastModifiedByUserId"::text AS "lastModifiedByUserId"
         FROM "${schema}"."MonitorProbe"
         WHERE "monitorId" = $1
         ORDER BY "createdAt" ASC, "_id" ASC`,
        [monitorId],
      );
    }

    async function move(data: {
      fromProbeId: ObjectID;
      toProbeId: ObjectID;
    }): Promise<GlobalProbeMonitorMoveResult> {
      return await GlobalProbeMonitorMove.move({
        fromProbeId: data.fromProbeId,
        toProbeId: data.toProbeId,
        movedByUserId: ADMIN_ID,
        runQuery: GlobalProbeMonitorMove.inOneTransaction(database.manager),
      });
    }

    test("moves every monitor of the probe moved from, and leaves one that ran on both, a deleted row and every other probe's alone", async () => {
      const OLD: ObjectID = ObjectID.generate();
      const NEW: ObjectID = ObjectID.generate();
      const OTHER: ObjectID = ObjectID.generate();
      probesAre(OLD, NEW);

      const enabled: string = ObjectID.generate().toString();
      const switchedOff: string = ObjectID.generate().toString();
      const onBoth: string = ObjectID.generate().toString();
      const elsewhere: string = ObjectID.generate().toString();
      const deleted: string = ObjectID.generate().toString();

      const enabledRow: string = await insertRow({
        monitorId: enabled,
        probeId: OLD,
      });
      await insertRow({
        monitorId: switchedOff,
        probeId: OLD,
        isEnabled: false,
      });
      const onBothOldRow: string = await insertRow({
        monitorId: onBoth,
        probeId: OLD,
      });
      await insertRow({ monitorId: onBoth, probeId: NEW });
      await insertRow({ monitorId: elsewhere, probeId: OTHER });
      await insertRow({
        monitorId: deleted,
        probeId: OLD,
        deletedAt: new Date("2026-02-01T00:00:00.000Z"),
      });

      const before: number = Date.now();
      const result: GlobalProbeMonitorMoveResult = await move({
        fromProbeId: OLD,
        toProbeId: NEW,
      });

      expect(result).toEqual({
        movedMonitorCount: 2,
        alreadyOnTargetMonitorCount: 1,
      });

      // The row itself moves: its id, its project and its switch kept.
      const [moved] = await rowsOf(enabled);
      expect(moved!._id).toBe(enabledRow);
      expect(moved!.probeId).toBe(NEW.toString());
      expect(moved!.projectId).toBe(PROJECT_ID);
      expect(moved!.isEnabled).toBe(true);
      // Reset as a row whose probe changes, and due now.
      expect(moved!.lastMonitoringLog).toEqual({});
      expect(moved!.lastCheckTimes).toEqual({});
      expect(moved!.nextPingAt!.getTime()).toBeGreaterThanOrEqual(
        before - 1000,
      );
      expect(moved!.version).toBe(4);
      // Changed by the server admin who asked.
      expect(moved!.lastModifiedByActorType).toBe("MasterAdmin");
      expect(moved!.lastModifiedByUserId).toBe(ADMIN_ID.toString());

      const [off] = await rowsOf(switchedOff);
      expect(off!.probeId).toBe(NEW.toString());
      expect(off!.isEnabled).toBe(false);

      // Ran on both: both rows as they were.
      const both: Array<MonitorProbeRow> = await rowsOf(onBoth);
      expect(
        both
          .map((row: MonitorProbeRow) => {
            return [row._id === onBothOldRow, row.probeId, row.version];
          })
          .sort(),
      ).toEqual(
        [
          [true, OLD.toString(), 3],
          [false, NEW.toString(), 3],
        ].sort(),
      );

      expect((await rowsOf(elsewhere))[0]!.probeId).toBe(OTHER.toString());
      expect((await rowsOf(deleted))[0]!.probeId).toBe(OLD.toString());

      // What follows: the probe moved to, and the monitors moved, once each.
      expect(followUp).toHaveBeenCalledTimes(1);
      const followed: {
        toProbeId: ObjectID;
        movedMonitorIds: Array<ObjectID>;
      } = followUp.mock.calls[0]![0];
      expect(followed.toProbeId.toString()).toBe(NEW.toString());
      expect(
        followed.movedMonitorIds
          .map((id: ObjectID) => {
            return id.toString();
          })
          .sort(),
      ).toEqual([enabled, switchedOff].sort());
    });

    test("moving again moves nothing more", async () => {
      const OLD: ObjectID = ObjectID.generate();
      const NEW: ObjectID = ObjectID.generate();
      probesAre(OLD, NEW);

      const monitor: string = ObjectID.generate().toString();
      const onBoth: string = ObjectID.generate().toString();
      await insertRow({ monitorId: monitor, probeId: OLD });
      await insertRow({ monitorId: onBoth, probeId: OLD });
      await insertRow({ monitorId: onBoth, probeId: NEW });

      expect(await move({ fromProbeId: OLD, toProbeId: NEW })).toEqual({
        movedMonitorCount: 1,
        alreadyOnTargetMonitorCount: 1,
      });

      const versionAfterFirst: number = (await rowsOf(monitor))[0]!.version;

      expect(await move({ fromProbeId: OLD, toProbeId: NEW })).toEqual({
        movedMonitorCount: 0,
        alreadyOnTargetMonitorCount: 1,
      });

      // Nothing written the second time, and nothing followed up.
      expect((await rowsOf(monitor))[0]!.version).toBe(versionAfterFirst);
      expect(followUp).toHaveBeenCalledTimes(1);
    });

    test("a monitor with two rows of the probe moved from gets one row of the probe moved to, its oldest", async () => {
      const OLD: ObjectID = ObjectID.generate();
      const NEW: ObjectID = ObjectID.generate();
      probesAre(OLD, NEW);

      const monitor: string = ObjectID.generate().toString();
      const oldest: string = await insertRow({
        monitorId: monitor,
        probeId: OLD,
        createdAt: new Date("2026-01-01T00:00:00.000Z"),
      });
      await insertRow({
        monitorId: monitor,
        probeId: OLD,
        createdAt: new Date("2026-01-02T00:00:00.000Z"),
      });

      expect(await move({ fromProbeId: OLD, toProbeId: NEW })).toEqual({
        movedMonitorCount: 1,
        alreadyOnTargetMonitorCount: 0,
      });

      const rows: Array<MonitorProbeRow> = await rowsOf(monitor);
      expect(
        rows.map((row: MonitorProbeRow) => {
          return [row._id === oldest, row.probeId];
        }),
      ).toEqual([
        [true, NEW.toString()],
        [false, OLD.toString()],
      ]);

      // The one left runs on both now, and is never moved onto the first.
      expect(await move({ fromProbeId: OLD, toProbeId: NEW })).toEqual({
        movedMonitorCount: 0,
        alreadyOnTargetMonitorCount: 1,
      });
    });

    test("two probes moved to one at the same time never give a monitor that ran on both two rows of it", async () => {
      const FIRST: ObjectID = ObjectID.generate();
      const SECOND: ObjectID = ObjectID.generate();
      const NEW: ObjectID = ObjectID.generate();
      probesAre(FIRST, SECOND, NEW);

      const onBoth: Array<string> = [];

      for (let index: number = 0; index < 20; index++) {
        const monitor: string = ObjectID.generate().toString();
        onBoth.push(monitor);
        await insertRow({ monitorId: monitor, probeId: FIRST });
        await insertRow({ monitorId: monitor, probeId: SECOND });
      }

      const onFirst: string = ObjectID.generate().toString();
      const onSecond: string = ObjectID.generate().toString();
      await insertRow({ monitorId: onFirst, probeId: FIRST });
      await insertRow({ monitorId: onSecond, probeId: SECOND });

      const results: Array<GlobalProbeMonitorMoveResult> = await Promise.all([
        move({ fromProbeId: FIRST, toProbeId: NEW }),
        move({ fromProbeId: SECOND, toProbeId: NEW }),
      ]);

      // Each monitor moved once, by one move or the other.
      expect(
        results[0]!.movedMonitorCount + results[1]!.movedMonitorCount,
      ).toBe(onBoth.length + 2);
      expect(
        results[0]!.alreadyOnTargetMonitorCount +
          results[1]!.alreadyOnTargetMonitorCount,
      ).toBe(onBoth.length);

      for (const monitor of [...onBoth, onFirst, onSecond]) {
        const onNew: Array<MonitorProbeRow> = (await rowsOf(monitor)).filter(
          (row: MonitorProbeRow) => {
            return row.probeId === NEW.toString();
          },
        );
        expect(onNew).toHaveLength(1);
      }
    });
  },
);
