import Entities from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorProbe from "../../../Models/DatabaseModels/MonitorProbe";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import { AddProbeMonitorSteps1809188610000 } from "../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188610000-AddProbeMonitorSteps";
import MonitorProbeService, {
  ClaimedMonitorProbe,
  ProbeMonitorStepsToKeep,
} from "../../../Server/Services/MonitorProbeService";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import logger from "../../../Server/Utils/Logger";
import ClaimedMonitor, {
  PROBE_MONITOR_STEPS_VERSION,
} from "../../../Server/Utils/Probe/ClaimedMonitor";
import Hostname from "../../../Types/API/Hostname";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import URL from "../../../Types/API/URL";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import { CheckOn, FilterType } from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteria from "../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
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
import { DataSource, QueryRunner } from "typeorm";

/*
 * A MONITOR'S STEPS AS A PROBE IS HANDED THEM, KEPT ON POSTGRES (#12302).
 *
 * A probe's claim read every claimed monitor's whole steps on every check -
 * TOASTed, criteria, incident and alert templates and all - for the route
 * to take the criteria out again. Now a monitor keeps them as a probe is
 * handed them ("probeMonitorSteps", migration AddProbeMonitorSteps), the
 * claim reads those, and Postgres empties them whenever the steps or the
 * type change. Only a database shows that:
 *
 *   - the migration adds the columns and its triggers, and down() takes
 *     them away again;
 *   - the triggers empty them on an insert that sets them, and on every
 *     write that changes the steps or the type - raw SQL or TypeORM's - and
 *     on no other: not a write of another column, not the same steps
 *     written again, not the claim's own keep;
 *   - for a monitor whose steps have not changed, the claim reads none of
 *     its whole steps - no TOAST block - and 2.5 times fewer bytes at least,
 *     with typical incident and alert criteria (#12302's acceptance);
 *   - the probe is handed, to the byte, what the whole steps hand it, the
 *     first time (made from them) and after (read as kept), for every kind
 *     of steps: the flags worked out from each one's criteria, no steps,
 *     steps that are not steps (#12302's acceptance);
 *   - steps changed after they were kept reach the probe at its next claim;
 *   - probe steps an older release made are made again; a newer release's
 *     are left to it;
 *   - a keep never writes over a row written since its steps were read, nor
 *     over steps another claim kept first, and never waits for a row
 *     another session holds.
 *
 * Opt in with RUN_POSTGRES_PROBE_MONITOR_STEPS_TESTS=true against a Postgres
 * migrated to the current head - the Postgres Schema Drift workflow's
 * database right after its drift check. The Project, Monitor and
 * MonitorProbe tables' structure is cloned into a unique schema (search_path
 * holds only it), the migration's columns and triggers added there by its
 * own up(), and the schema dropped afterwards. Credentials from
 * DATABASE_USERNAME / DATABASE_PASSWORD, database from
 * PROBE_MONITOR_STEPS_TEST_DATABASE_NAME or DATABASE_NAME, endpoint from
 * PROBE_MONITOR_STEPS_TEST_DATABASE_HOST / _PORT (default localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_PROBE_MONITOR_STEPS_TESTS"] === "true"
    ? describe
    : describe.skip;

/*
 * Cloning three migrated tables and initializing two DataSources over every
 * model can outlast Jest's default on a busy machine.
 */
jest.setTimeout(300_000);

const TABLES: Array<string> = ["Project", "Monitor", "MonitorProbe"];

const UUID: RegExp =
  /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;

interface Kept {
  probeMonitorSteps: JSONObject | null;
  probeMonitorStepsVersion: number | null;
}

// What the claim's read of the steps answered for a monitor.
interface StepsReadRow {
  monitorId: string;
  probeMonitorSteps: JSONObject | null;
  monitorSteps: JSONObject | null;
  rowVersion: string | null;
}

/*
 * Steps a monitor of `type` starts with, its incident and alert templates
 * written out as a team writes them - a runbook in each, which no
 * compression folds away - so the whole steps are stored out of line, in
 * TOAST, as a production monitor's usually are.
 */
function typicalSteps(
  type: MonitorType,
  adjust?: (step: MonitorStep) => void,
): JSONObject {
  const steps: MonitorSteps = MonitorSteps.getDefaultMonitorSteps({
    defaultMonitorStatusId: ObjectID.generate(),
    monitorType: type,
    monitorName: "Checkout API (production, eu-west-1)",
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
  });

  const step: MonitorStep = steps.data!.monitorStepsInstanceArray[0]!;

  step.data!.monitorDestination =
    type === MonitorType.Ping || type === MonitorType.DNS
      ? Hostname.fromString("checkout.example.com")
      : URL.fromString("https://checkout.example.com/health");

  for (const instance of step.data!.monitorCriteria.data!
    .monitorCriteriaInstanceArray) {
    for (const template of [
      ...(instance.data?.incidents || []),
      ...(instance.data?.alerts || []),
    ]) {
      template.description = runbook();
    }
  }

  adjust?.(step);

  return JSON.parse(
    JSON.stringify(MonitorSteps.getDatabaseTransformer().to(steps)),
  ) as JSONObject;
}

function runbook(): string {
  const lines: Array<string> = [];

  for (let index: number = 1; index <= 24; index++) {
    lines.push(
      `${index}. Check deployment ${ObjectID.generate().toString()} on node ${ObjectID.generate().toString()}, then page the owner.`,
    );
  }

  return lines.join("\n");
}

function criteriaChecking(checkOn: CheckOn): MonitorCriteria {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data!.filters = [
    {
      checkOn: checkOn,
      filterType:
        checkOn === CheckOn.ResponseBody
          ? FilterType.Contains
          : FilterType.True,
      value: checkOn === CheckOn.ResponseBody ? "healthy" : undefined,
    },
  ];

  const criteria: MonitorCriteria = new MonitorCriteria();
  criteria.data!.monitorCriteriaInstanceArray = [instance];

  return criteria;
}

/*
 * What a probe is handed of a monitor: the route takes the criteria out of
 * its steps (ClaimedMonitor.stripCriteriaForProbe) before it answers - the
 * steps the claim hands out already stripped pass through unchanged.
 */
function answerOf(monitor: Monitor): string {
  ClaimedMonitor.stripCriteriaForProbe(monitor);

  return JSON.stringify(BaseModel.toJSON(monitor, Monitor));
}

function withoutIds(answer: string | undefined): string {
  return String(answer).replace(UUID, "<id>");
}

function destinationOf(steps: JSONObject | null): unknown {
  const step: JSONObject = (
    (steps!["value"] as JSONObject)["monitorStepsInstanceArray"] as JSONArray
  )[0] as JSONObject;

  return (step["value"] as JSONObject)["monitorDestination"];
}

describePostgres(
  "a monitor's steps as a probe is handed them, kept on Postgres",
  () => {
    const schema: string = `probe_monitor_steps_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    /*
     * One connection: every statement of a claim runs on it, so what it read
     * of the table's TOAST is this session's alone, flushed to the
     * statistics on demand (pg_stat_force_next_flush).
     */
    let database: DataSource;
    // Another session: holds a row while a keep runs.
    let other: DataSource;

    const PROJECT_ID: ObjectID = ObjectID.generate();
    const PROBE_ID: ObjectID = ObjectID.generate();

    function dataSourceOptions(): ConstructorParameters<typeof DataSource>[0] {
      return {
        type: "postgres",
        host:
          process.env["PROBE_MONITOR_STEPS_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["PROBE_MONITOR_STEPS_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["PROBE_MONITOR_STEPS_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: {
          options: `-c search_path=${schema} -c lock_timeout=10000`,
          max: 1,
          connectionTimeoutMillis: 20000,
        },
      };
    }

    async function runMigration(direction: "up" | "down"): Promise<void> {
      const runner: QueryRunner = database.createQueryRunner();

      try {
        await new AddProbeMonitorSteps1809188610000()[direction](runner);
      } finally {
        await runner.release();
      }
    }

    beforeAll(async () => {
      database = new DataSource(dataSourceOptions());
      other = new DataSource(dataSourceOptions());
      await database.initialize();
      await other.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );

        // A fixture names only what the statements touch.
        const columns: Array<{ column_name: string }> = await database.query(
          `SELECT column_name FROM information_schema.columns
         WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'
           AND column_name NOT IN ('_id', 'isEnabled')`,
          [schema, table],
        );

        for (const column of columns) {
          await database.query(
            `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
          );
        }
      }

      // A clone takes a migrated table's columns but none of its triggers: the migration adds both.
      await database.query(
        `ALTER TABLE "${schema}"."Monitor" DROP COLUMN IF EXISTS "probeMonitorSteps", DROP COLUMN IF EXISTS "probeMonitorStepsVersion"`,
      );
      await runMigration("up");

      /*
       * No autovacuum or autoanalyze of the monitors while a test counts what
       * a claim reads of their TOAST: its reads would be counted too.
       */
      await database.query(
        `ALTER TABLE "${schema}"."Monitor" SET (autovacuum_enabled = false, toast.autovacuum_enabled = false)`,
      );

      expect(
        (await database.query("SELECT current_schema()"))[0].current_schema,
      ).toBe(schema);
    });

    afterAll(async () => {
      if (other?.isInitialized) {
        await other.destroy();
      }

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
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);

      for (const table of [...TABLES].reverse()) {
        await database.query(`DELETE FROM "${schema}"."${table}"`);
      }

      await database.query(
        `INSERT INTO "${schema}"."Project" ("_id", "name", "isBlocked") VALUES ($1, 'Project', false)`,
        [PROJECT_ID.toString()],
      );
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    // A monitor of `type` with `steps` as stored (NULL for none), due on the probe.
    async function insertMonitor(data: {
      monitorType: MonitorType;
      steps: unknown;
      probeMonitorSteps?: unknown;
      probeMonitorStepsVersion?: number | null;
    }): Promise<{ id: ObjectID; monitorId: ObjectID }> {
      const monitorId: ObjectID = ObjectID.generate();

      await database.query(
        `INSERT INTO "Monitor"
         ("_id", "projectId", "name", "monitorType", "monitoringInterval",
          "monitorSteps", "probeMonitorSteps", "probeMonitorStepsVersion",
          "isArchived", "disableActiveMonitoring",
          "disableActiveMonitoringBecauseOfManualIncident",
          "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent")
       VALUES ($1, $2, $3, $4, '* * * * *', $5::jsonb, $6::jsonb, $7, false, false, false, false)`,
        [
          monitorId.toString(),
          PROJECT_ID.toString(),
          `${data.monitorType} monitor`,
          data.monitorType,
          data.steps === null ? null : JSON.stringify(data.steps),
          data.probeMonitorSteps === undefined
            ? null
            : JSON.stringify(data.probeMonitorSteps),
          data.probeMonitorStepsVersion ?? null,
        ],
      );

      const id: ObjectID = ObjectID.generate();

      await database.query(
        `INSERT INTO "MonitorProbe"
         ("_id", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt",
          "createdAt", "updatedAt", "version")
       VALUES ($1, $2, $3, $4, true, now() - interval '1 minute', now(), now(), 1)`,
        [
          id.toString(),
          PROJECT_ID.toString(),
          PROBE_ID.toString(),
          monitorId.toString(),
        ],
      );

      return { id, monitorId };
    }

    async function makeAllDue(): Promise<void> {
      await database.query(
        `UPDATE "MonitorProbe" SET "nextPingAt" = now() - interval '1 minute'`,
      );
    }

    async function keptOf(monitorId: ObjectID): Promise<Kept> {
      const rows: Array<Kept> = await database.query(
        `SELECT "probeMonitorSteps", "probeMonitorStepsVersion" FROM "Monitor" WHERE "_id" = $1`,
        [monitorId.toString()],
      );

      expect(rows).toHaveLength(1);

      return rows[0]!;
    }

    async function setKept(monitorId: ObjectID, kept: Kept): Promise<void> {
      await database.query(
        `UPDATE "Monitor" SET "probeMonitorSteps" = $2::jsonb, "probeMonitorStepsVersion" = $3 WHERE "_id" = $1`,
        [
          monitorId.toString(),
          kept.probeMonitorSteps === null
            ? null
            : JSON.stringify(kept.probeMonitorSteps),
          kept.probeMonitorStepsVersion,
        ],
      );
    }

    async function rowVersionOf(monitorId: ObjectID): Promise<string> {
      const rows: Array<{ rowVersion: string }> = await database.query(
        `SELECT xmin::text AS "rowVersion" FROM "Monitor" WHERE "_id" = $1`,
        [monitorId.toString()],
      );

      return rows[0]!.rowVersion;
    }

    /*
     * A claim of everything due, with what its read of the steps answered for
     * each monitor, by monitor id.
     */
    async function claim(): Promise<{
      claimed: Map<string, ClaimedMonitorProbe>;
      read: Map<string, StepsReadRow>;
    }> {
      const realQuery: (
        sql: string,
        params?: Array<unknown>,
      ) => Promise<unknown> = database.manager.query.bind(database.manager);
      const read: Map<string, StepsReadRow> = new Map();

      const spy: SpyInstance<typeof MonitorProbeService.getRepository> = jest
        .spyOn(MonitorProbeService, "getRepository")
        .mockReturnValue({
          manager: {
            query: async (
              sql: string,
              params?: Array<unknown>,
            ): Promise<unknown> => {
              const answer: unknown = await realQuery(sql, params);

              if (sql.includes('AS "rowVersion"') && Array.isArray(answer)) {
                for (const row of answer as Array<StepsReadRow>) {
                  read.set(String(row.monitorId), row);
                }
              }

              return answer;
            },
          },
        } as never);

      try {
        const claimed: Array<ClaimedMonitorProbe> =
          await MonitorProbeService.claimMonitorProbesForProbing({
            probeId: PROBE_ID,
            limit: 50,
          });

        return {
          claimed: new Map(
            claimed.map(
              (one: ClaimedMonitorProbe): [string, ClaimedMonitorProbe] => {
                return [one.monitorProbeId.toString(), one];
              },
            ),
          ),
          read,
        };
      } finally {
        spy.mockRestore();
      }
    }

    // What the read after the claim handed the probe before #12302, once the route stripped it.
    async function wholeStepsAnswers(
      ids: Array<ObjectID>,
    ): Promise<Map<string, string>> {
      const read: Array<MonitorProbe> = await MonitorProbeService.findBy({
        query: { _id: QueryHelper.any(ids) },
        select: {
          monitorId: true,
          monitor: {
            monitorSteps: true,
            monitorType: true,
            monitoringInterval: true,
            projectId: true,
          },
        },
        limit: ids.length,
        skip: 0,
        props: { isRoot: true },
      });

      return new Map(
        read.map((monitorProbe: MonitorProbe): [string, string] => {
          return [monitorProbe.id!.toString(), answerOf(monitorProbe.monitor!)];
        }),
      );
    }

    /*
     * Blocks of the "Monitor" table's TOAST (heap and index) this database
     * has read, from cache or disk, once this session's counts are flushed.
     */
    async function toastBlocksRead(): Promise<number> {
      await database.query("SELECT pg_stat_force_next_flush()");

      const rows: Array<{ blocks: string }> = await database.query(
        `SELECT (COALESCE(toast_blks_read, 0) + COALESCE(toast_blks_hit, 0)
               + COALESCE(tidx_blks_read, 0) + COALESCE(tidx_blks_hit, 0))::text AS "blocks"
       FROM pg_statio_all_tables
       WHERE schemaname = $1 AND relname = 'Monitor'`,
        [schema],
      );

      expect(rows).toHaveLength(1);

      return Number(rows[0]!.blocks);
    }

    describe("the migration", () => {
      test("up() adds the columns and the triggers, down() takes them away and monitors still save, up() again", async () => {
        const state: () => Promise<{
          columns: Array<string>;
          triggers: Array<string>;
        }> = async (): Promise<{
          columns: Array<string>;
          triggers: Array<string>;
        }> => {
          const columns: Array<{ name: string }> = await database.query(
            `SELECT column_name AS "name" FROM information_schema.columns
             WHERE table_schema = $1 AND table_name = 'Monitor'
               AND column_name IN ('probeMonitorSteps', 'probeMonitorStepsVersion')
             ORDER BY 1`,
            [schema],
          );
          const triggers: Array<{ name: string }> = await database.query(
            `SELECT tgname AS "name" FROM pg_trigger
             WHERE tgrelid = format('%I.%I', $1::text, 'Monitor')::regclass AND NOT tgisinternal
             ORDER BY 1`,
            [schema],
          );

          return {
            columns: columns.map((row: { name: string }): string => {
              return row.name;
            }),
            triggers: triggers.map((row: { name: string }): string => {
              return row.name;
            }),
          };
        };

        expect(await state()).toEqual({
          columns: ["probeMonitorSteps", "probeMonitorStepsVersion"],
          triggers: [
            "TRG_clear_probe_monitor_steps_insert_1809188610000",
            "TRG_clear_probe_monitor_steps_update_1809188610000",
          ],
        });

        await runMigration("down");
        expect(await state()).toEqual({ columns: [], triggers: [] });

        await database.query(
          `INSERT INTO "Monitor" ("_id", "projectId", "name", "monitorType", "monitorSteps")
         VALUES ($1, $2, 'Saved', 'Website', $3::jsonb)`,
          [
            ObjectID.generate().toString(),
            PROJECT_ID.toString(),
            JSON.stringify(typicalSteps(MonitorType.Website)),
          ],
        );
        await database.query(`DELETE FROM "Monitor"`);

        await runMigration("up");
        expect((await state()).triggers).toHaveLength(2);
      });
    });

    describe("Postgres empties them whenever the steps or the type change", () => {
      const READY: Kept = {
        probeMonitorSteps: { kept: true },
        probeMonitorStepsVersion: PROBE_MONITOR_STEPS_VERSION,
      };
      const EMPTY: Kept = {
        probeMonitorSteps: null,
        probeMonitorStepsVersion: null,
      };

      test("a monitor inserted with them - a copy of a whole row, a restore - has them emptied", async () => {
        const { monitorId } = await insertMonitor({
          monitorType: MonitorType.Website,
          steps: typicalSteps(MonitorType.Website),
          probeMonitorSteps: { copied: true },
          probeMonitorStepsVersion: PROBE_MONITOR_STEPS_VERSION,
        });

        expect(await keptOf(monitorId)).toEqual(EMPTY);
      });

      test("a write of the steps or the type that changes them empties them; one that does not, or of another column, keeps them", async () => {
        const steps: JSONObject = typicalSteps(MonitorType.Website);
        const { monitorId } = await insertMonitor({
          monitorType: MonitorType.Website,
          steps: steps,
        });
        const id: string = monitorId.toString();

        const writes: Array<{
          write: string;
          sql: string;
          params: Array<unknown>;
          kept: Kept;
        }> = [
          {
            write: "another column",
            sql: `UPDATE "Monitor" SET "name" = 'Renamed', "disableActiveMonitoring" = false WHERE "_id" = $1`,
            params: [id],
            kept: READY,
          },
          {
            write: "the same steps again",
            sql: `UPDATE "Monitor" SET "monitorSteps" = $2::jsonb WHERE "_id" = $1`,
            params: [id, JSON.stringify(steps)],
            kept: READY,
          },
          {
            write: "the same type again",
            sql: `UPDATE "Monitor" SET "monitorType" = 'Website' WHERE "_id" = $1`,
            params: [id],
            kept: READY,
          },
          {
            write: "other steps",
            sql: `UPDATE "Monitor" SET "monitorSteps" = $2::jsonb WHERE "_id" = $1`,
            params: [id, JSON.stringify(typicalSteps(MonitorType.Website))],
            kept: EMPTY,
          },
          {
            write: "another type",
            sql: `UPDATE "Monitor" SET "monitorType" = 'API' WHERE "_id" = $1`,
            params: [id],
            kept: EMPTY,
          },
          {
            write: "no steps",
            sql: `UPDATE "Monitor" SET "monitorSteps" = NULL WHERE "_id" = $1`,
            params: [id],
            kept: EMPTY,
          },
        ];

        for (const one of writes) {
          await setKept(monitorId, READY);
          // Writing only these two columns fires nothing: they stay as written.
          expect(await keptOf(monitorId)).toEqual(READY);

          await database.query(one.sql, one.params);

          expect({ write: one.write, kept: await keptOf(monitorId) }).toEqual({
            write: one.write,
            kept: one.kept,
          });
        }
      });

      test("a write through TypeORM, as a hook-free service write makes it, empties them too", async () => {
        const { monitorId } = await insertMonitor({
          monitorType: MonitorType.Website,
          steps: typicalSteps(MonitorType.Website),
        });
        await setKept(monitorId, READY);

        /*
         * Cast: checking a literal against QueryDeepPartialEntity<Monitor>
         * is deeper than tsc goes (TS2589).
         */
        await database.getRepository(Monitor).update(
          { _id: monitorId.toString() } as never,
          {
            monitorSteps: MonitorSteps.getDatabaseTransformer().from(
              typicalSteps(MonitorType.Website),
            ) as MonitorSteps,
          } as never,
        );

        expect(await keptOf(monitorId)).toEqual(EMPTY);
      });
    });

    describe("the claim reads them where they are ready, and makes and keeps them where they are not", () => {
      test("for a monitor whose steps have not changed, the claim reads none of its whole steps: no TOAST, and 2.5 times fewer bytes at least", async () => {
        const { id, monitorId } = await insertMonitor({
          monitorType: MonitorType.Website,
          steps: typicalSteps(MonitorType.Website),
        });
        const key: string = monitorId.toString();

        // The first claim reads the whole steps - out of line, in TOAST - and makes and keeps them.
        const blocksBefore: number = await toastBlocksRead();
        const first: Awaited<ReturnType<typeof claim>> = await claim();
        const blocksOfFirst: number = (await toastBlocksRead()) - blocksBefore;

        expect(first.claimed.has(id.toString())).toBe(true);
        expect(first.read.get(key)!.monitorSteps).not.toBeNull();
        expect(first.read.get(key)!.probeMonitorSteps).toBeNull();
        expect(blocksOfFirst).toBeGreaterThan(0);
        expect((await keptOf(monitorId)).probeMonitorStepsVersion).toBe(
          PROBE_MONITOR_STEPS_VERSION,
        );

        // The next reads the kept ones from the monitor's own row, and nothing of its TOAST.
        await makeAllDue();
        const blocksBetween: number = await toastBlocksRead();
        const second: Awaited<ReturnType<typeof claim>> = await claim();
        const blocksOfSecond: number =
          (await toastBlocksRead()) - blocksBetween;

        expect(second.claimed.has(id.toString())).toBe(true);
        expect(second.read.get(key)!.monitorSteps).toBeNull();
        expect(second.read.get(key)!.rowVersion).toBeNull();
        expect(second.read.get(key)!.probeMonitorSteps).not.toBeNull();
        expect(blocksOfSecond).toBe(0);

        // What the read hands over: the kept steps, against the whole ones the first read handed.
        const wholeBytes: number = JSON.stringify(first.read.get(key)).length;
        const keptBytes: number = JSON.stringify(second.read.get(key)).length;
        expect(wholeBytes / keptBytes).toBeGreaterThanOrEqual(2.5);

        // And as stored, as Postgres reads them.
        const sizes: Array<{ whole: number; kept: number }> =
          await database.query(
            `SELECT octet_length("monitorSteps"::text) AS "whole",
                octet_length("probeMonitorSteps"::text) AS "kept"
         FROM "Monitor" WHERE "_id" = $1`,
            [key],
          );
        expect(sizes[0]!.whole / sizes[0]!.kept).toBeGreaterThanOrEqual(2.5);

        // Both claims hand the probe the same, to the byte: what the whole steps hand it.
        const whole: Map<string, string> = await wholeStepsAnswers([id]);
        expect(answerOf(first.claimed.get(id.toString())!.monitor)).toBe(
          whole.get(id.toString()),
        );
        expect(answerOf(second.claimed.get(id.toString())!.monitor)).toBe(
          whole.get(id.toString()),
        );
      });

      test("the probe is handed, to the byte, what the whole steps hand it - made from them, then as kept - whatever the steps", async () => {
        const kinds: Array<{
          name: string;
          monitorType: MonitorType;
          steps: unknown;
          kept: boolean;
        }> = [
          {
            name: "a Website checked with GET",
            monitorType: MonitorType.Website,
            steps: typicalSteps(MonitorType.Website),
            kept: true,
          },
          {
            name: "a Website whose criteria read the body",
            monitorType: MonitorType.Website,
            steps: typicalSteps(MonitorType.Website, (step: MonitorStep) => {
              step.data!.monitorCriteria = criteriaChecking(
                CheckOn.ResponseBody,
              );
            }),
            kept: true,
          },
          {
            name: "a Website checked with POST",
            monitorType: MonitorType.Website,
            steps: typicalSteps(MonitorType.Website, (step: MonitorStep) => {
              step.data!.requestType = HTTPMethod.POST;
            }),
            kept: true,
          },
          {
            name: "an API",
            monitorType: MonitorType.API,
            steps: typicalSteps(MonitorType.API),
            kept: true,
          },
          {
            name: "a Ping",
            monitorType: MonitorType.Ping,
            steps: typicalSteps(MonitorType.Ping),
            kept: true,
          },
          {
            name: "a DNS whose criteria check DNSSEC",
            monitorType: MonitorType.DNS,
            steps: typicalSteps(MonitorType.DNS, (step: MonitorStep) => {
              step.data!.monitorCriteria = criteriaChecking(
                CheckOn.DnssecIsValid,
              );
            }),
            kept: true,
          },
          {
            name: "a DNS whose criteria do not",
            monitorType: MonitorType.DNS,
            steps: typicalSteps(MonitorType.DNS),
            kept: true,
          },
          {
            name: "an SSL certificate",
            monitorType: MonitorType.SSLCertificate,
            steps: typicalSteps(MonitorType.SSLCertificate),
            kept: true,
          },
          {
            name: "no steps",
            monitorType: MonitorType.Port,
            steps: null,
            kept: false,
          },
          {
            name: "steps that are not steps",
            monitorType: MonitorType.Website,
            steps: { not: "monitor steps" },
            kept: false,
          },
        ];

        const rows: Array<{ id: ObjectID; monitorId: ObjectID }> = [];

        for (const kind of kinds) {
          rows.push(
            await insertMonitor({
              monitorType: kind.monitorType,
              steps: kind.steps,
            }),
          );
        }

        const whole: Map<string, string> = await wholeStepsAnswers(
          rows.map((row: { id: ObjectID }): ObjectID => {
            return row.id;
          }),
        );

        for (const round of ["made from the whole steps", "read as kept"]) {
          if (round === "read as kept") {
            await makeAllDue();
          }

          const { claimed, read } = await claim();

          for (let index: number = 0; index < kinds.length; index++) {
            const kind: (typeof kinds)[number] = kinds[index]!;
            const row: { id: ObjectID; monitorId: ObjectID } = rows[index]!;
            const one: ClaimedMonitorProbe | undefined = claimed.get(
              row.id.toString(),
            );

            expect({ round, kind: kind.name, claimed: Boolean(one) }).toEqual({
              round,
              kind: kind.name,
              claimed: true,
            });

            const sent: string = answerOf(one!.monitor);
            const expected: string | undefined = whole.get(row.id.toString());

            // Steps that do not read are read as new steps, with new ids each time.
            expect({
              round,
              kind: kind.name,
              sent: kind.kept ? sent : withoutIds(sent),
            }).toEqual({
              round,
              kind: kind.name,
              sent: kind.kept ? expected : withoutIds(expected),
            });

            // Read as kept the second time, for those that could be kept.
            expect({
              round,
              kind: kind.name,
              readAsKept:
                read.get(row.monitorId.toString())!.probeMonitorSteps !== null,
            }).toEqual({
              round,
              kind: kind.name,
              readAsKept: kind.kept && round === "read as kept",
            });
          }
        }

        for (let index: number = 0; index < kinds.length; index++) {
          expect({
            kind: kinds[index]!.name,
            version: (await keptOf(rows[index]!.monitorId))
              .probeMonitorStepsVersion,
          }).toEqual({
            kind: kinds[index]!.name,
            version: kinds[index]!.kept ? PROBE_MONITOR_STEPS_VERSION : null,
          });
        }
      });

      test("steps changed after they were kept reach the probe at its next claim, and are kept anew; so does a change of type", async () => {
        const { id, monitorId } = await insertMonitor({
          monitorType: MonitorType.Website,
          steps: typicalSteps(MonitorType.Website),
        });
        await claim();
        expect((await keptOf(monitorId)).probeMonitorSteps).not.toBeNull();

        const moved: JSONObject = typicalSteps(
          MonitorType.Website,
          (step: MonitorStep) => {
            step.data!.monitorDestination = URL.fromString(
              "https://checkout.example.com/v2/health",
            );
          },
        );
        await database.query(
          `UPDATE "Monitor" SET "monitorSteps" = $2::jsonb WHERE "_id" = $1`,
          [monitorId.toString(), JSON.stringify(moved)],
        );
        expect((await keptOf(monitorId)).probeMonitorSteps).toBeNull();

        await makeAllDue();
        const afterEdit: Awaited<ReturnType<typeof claim>> = await claim();
        const handed: Monitor = afterEdit.claimed.get(id.toString())!.monitor;

        expect(
          handed.monitorSteps!.data!.monitorStepsInstanceArray[0]!.data!.monitorDestination!.toString(),
        ).toBe("https://checkout.example.com/v2/health");
        expect(
          destinationOf((await keptOf(monitorId)).probeMonitorSteps),
        ).toEqual(destinationOf(moved));
        expect(answerOf(handed)).toBe(
          (await wholeStepsAnswers([id])).get(id.toString()),
        );

        // An API is handed no HEAD flag: the kept Website steps had one.
        await database.query(
          `UPDATE "Monitor" SET "monitorType" = 'API' WHERE "_id" = $1`,
          [monitorId.toString()],
        );
        expect((await keptOf(monitorId)).probeMonitorSteps).toBeNull();

        await makeAllDue();
        const afterType: Awaited<ReturnType<typeof claim>> = await claim();
        const asApi: Monitor = afterType.claimed.get(id.toString())!.monitor;

        expect(asApi.monitorType).toBe(MonitorType.API);
        expect(
          asApi.monitorSteps!.data!.monitorStepsInstanceArray[0]!.data!
            .useHeadRequest,
        ).toBeUndefined();
        expect(answerOf(asApi)).toBe(
          (await wholeStepsAnswers([id])).get(id.toString()),
        );
        expect((await keptOf(monitorId)).probeMonitorStepsVersion).toBe(
          PROBE_MONITOR_STEPS_VERSION,
        );
      });

      test("probe steps an older release made are made again and kept over; a newer release's are left to it, and the whole steps handed out", async () => {
        const older: { id: ObjectID; monitorId: ObjectID } =
          await insertMonitor({
            monitorType: MonitorType.Website,
            steps: typicalSteps(MonitorType.Website),
          });
        const newer: { id: ObjectID; monitorId: ObjectID } =
          await insertMonitor({
            monitorType: MonitorType.Website,
            steps: typicalSteps(MonitorType.Website),
          });
        const STALE: JSONObject = { made: "the older way" };
        const NEWER: JSONObject = { made: "a newer way" };

        await setKept(older.monitorId, {
          probeMonitorSteps: STALE,
          probeMonitorStepsVersion: PROBE_MONITOR_STEPS_VERSION - 1,
        });
        await setKept(newer.monitorId, {
          probeMonitorSteps: NEWER,
          probeMonitorStepsVersion: PROBE_MONITOR_STEPS_VERSION + 1,
        });

        const { claimed, read } = await claim();
        const whole: Map<string, string> = await wholeStepsAnswers([
          older.id,
          newer.id,
        ]);

        for (const row of [older, newer]) {
          // Neither is read as kept: each is handed what its whole steps hand.
          expect(
            read.get(row.monitorId.toString())!.probeMonitorSteps,
          ).toBeNull();
          expect(answerOf(claimed.get(row.id.toString())!.monitor)).toBe(
            whole.get(row.id.toString()),
          );
        }

        const keptOlder: Kept = await keptOf(older.monitorId);
        expect(keptOlder.probeMonitorStepsVersion).toBe(
          PROBE_MONITOR_STEPS_VERSION,
        );
        expect(keptOlder.probeMonitorSteps).not.toEqual(STALE);
        expect(await keptOf(newer.monitorId)).toEqual({
          probeMonitorSteps: NEWER,
          probeMonitorStepsVersion: PROBE_MONITOR_STEPS_VERSION + 1,
        });
      });
    });

    describe("a keep writes over nothing it should not, and waits for nothing", () => {
      async function toKeep(
        monitorId: ObjectID,
        rowVersion?: string,
      ): Promise<ProbeMonitorStepsToKeep> {
        const rows: Array<{ monitorSteps: JSONObject }> = await database.query(
          `SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1`,
          [monitorId.toString()],
        );

        return {
          monitorId: monitorId.toString(),
          rowVersion: rowVersion || (await rowVersionOf(monitorId)),
          probeMonitorSteps: ClaimedMonitor.deriveProbeMonitorSteps({
            monitorSteps: rows[0]!.monitorSteps,
            monitorType: MonitorType.Website,
          })!,
        };
      }

      test("not on a row written since its steps were read: its steps, or anything else", async () => {
        for (const write of [
          `UPDATE "Monitor" SET "name" = 'Renamed' WHERE "_id" = $1`,
          `UPDATE "Monitor" SET "monitorSteps" = $2::jsonb WHERE "_id" = $1`,
        ]) {
          const { monitorId } = await insertMonitor({
            monitorType: MonitorType.Website,
            steps: typicalSteps(MonitorType.Website),
          });
          const readBefore: ProbeMonitorStepsToKeep = await toKeep(monitorId);

          await database.query(
            write,
            write.includes("$2")
              ? [
                  monitorId.toString(),
                  JSON.stringify(typicalSteps(MonitorType.Website)),
                ]
              : [monitorId.toString()],
          );

          await expect(
            MonitorProbeService.keepProbeMonitorSteps([readBefore]),
          ).resolves.toBe(0);
          expect((await keptOf(monitorId)).probeMonitorSteps).toBeNull();
        }
      });

      test("not over steps another claim kept first", async () => {
        const { monitorId } = await insertMonitor({
          monitorType: MonitorType.Website,
          steps: typicalSteps(MonitorType.Website),
        });
        const first: ProbeMonitorStepsToKeep = await toKeep(monitorId);
        const second: ProbeMonitorStepsToKeep = {
          ...first,
          probeMonitorSteps: { second: true },
          // As read before the first keep: the same version of the row.
          rowVersion: first.rowVersion,
        };

        await expect(
          MonitorProbeService.keepProbeMonitorSteps([first]),
        ).resolves.toBe(1);
        await expect(
          MonitorProbeService.keepProbeMonitorSteps([second]),
        ).resolves.toBe(0);

        // Even on the version the first keep wrote: they are this release's already.
        await expect(
          MonitorProbeService.keepProbeMonitorSteps([
            { ...second, rowVersion: await rowVersionOf(monitorId) },
          ]),
        ).resolves.toBe(0);
        expect((await keptOf(monitorId)).probeMonitorSteps).toEqual(
          first.probeMonitorSteps,
        );
      });

      test("a row another session holds is passed over at once, the others kept; once let go, it is kept too", async () => {
        const held: { monitorId: ObjectID } = await insertMonitor({
          monitorType: MonitorType.Website,
          steps: typicalSteps(MonitorType.Website),
        });
        const free: { monitorId: ObjectID } = await insertMonitor({
          monitorType: MonitorType.Website,
          steps: typicalSteps(MonitorType.Website),
        });
        const keeps: Array<ProbeMonitorStepsToKeep> = [
          await toKeep(held.monitorId),
          await toKeep(free.monitorId),
        ];

        const holder: QueryRunner = other.createQueryRunner();
        await holder.connect();
        await holder.startTransaction();

        try {
          await holder.query(
            `SELECT "_id" FROM "Monitor" WHERE "_id" = $1 FOR UPDATE`,
            [held.monitorId.toString()],
          );

          const startedAt: number = Date.now();
          await expect(
            MonitorProbeService.keepProbeMonitorSteps(keeps),
          ).resolves.toBe(1);
          // Far inside the session's lock_timeout (10 s): it never waited.
          expect(Date.now() - startedAt).toBeLessThan(5000);

          expect((await keptOf(held.monitorId)).probeMonitorSteps).toBeNull();
          expect((await keptOf(free.monitorId)).probeMonitorStepsVersion).toBe(
            PROBE_MONITOR_STEPS_VERSION,
          );
        } finally {
          await holder.rollbackTransaction();
          await holder.release();
        }

        await expect(
          MonitorProbeService.keepProbeMonitorSteps([keeps[0]!]),
        ).resolves.toBe(1);
        expect((await keptOf(held.monitorId)).probeMonitorStepsVersion).toBe(
          PROBE_MONITOR_STEPS_VERSION,
        );
      });
    });
  },
);
