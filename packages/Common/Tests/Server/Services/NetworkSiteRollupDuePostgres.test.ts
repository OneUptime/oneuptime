import Entities from "../../../Models/DatabaseModels/Index";
import NetworkSite from "../../../Models/DatabaseModels/NetworkSite";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import AuditLogService from "../../../Server/Services/AuditLogService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import MonitorStatusService from "../../../Server/Services/MonitorStatusService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import NetworkSiteService, {
  SiteOfProject,
} from "../../../Server/Services/NetworkSiteService";
import NetworkSiteStatusTimelineService from "../../../Server/Services/NetworkSiteStatusTimelineService";
import ContiguousOrder from "../../../Server/Utils/Database/ContiguousOrder";
import logger from "../../../Server/Utils/Logger";
import { DeviceHealthGroup } from "../../../Server/Utils/NetworkDevice/DeviceHealthAggregation";
import NetworkSiteMaintenanceSuppression from "../../../Server/Utils/NetworkSite/NetworkSiteMaintenanceSuppression";
import {
  NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS,
  nextSafetyNetAt,
} from "../../../Server/Utils/NetworkSite/NetworkSiteRollupDue";
import Color from "../../../Types/Color";
import OneUptimeDate from "../../../Types/Date";
import NetworkDeviceMonitoringMethod from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import ObjectID from "../../../Types/ObjectID";
import DeviceReachabilityUtil, {
  NetworkDeviceReachability,
} from "../../../Utils/NetworkDevice/DeviceReachabilityUtil";
import MaterializedPathUtil from "../../../Utils/NetworkSite/MaterializedPathUtil";
import { getJestSpyOn } from "../../Spy";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";
import { DataSource, Logger as QueryLogger } from "typeorm";

/*
 * A NETWORK SITE'S ROLLUP IS DUE WHEN ITS ANSWER CAN CHANGE, ON POSTGRES
 * (#12374).
 *
 * The stale-rollup sweep (NetworkSite:RecomputeStaleRollups) used to roll
 * every site up again ten minutes after its last rollup - every site of
 * every estate, every ten minutes, each aggregating its whole subtree,
 * almost always to the answer it already had. Each rollup now writes when
 * its answer can next change with no event (NetworkSite.nextRollupDueAt):
 * when its first device on the freshness fallback goes stale, or the site's
 * safety net. The sweep rolls up only the sites whose moment has come, each
 * by itself. These run the real paths - the rollup, the sweep's read, the
 * job's walk, a probe's verdict - on real rows, against the migrated schema:
 *
 *   - the column is filled in by the database, never NULL, and the sweep's
 *     read is served by its index;
 *   - Postgres names the very moment the TypeScript reachability rule turns
 *     a device on the freshness fallback from up to down, for every kind of
 *     polling interval, and nothing for a device time does not change;
 *   - a site whose device goes stale turns down, with every site above it,
 *     within one sweep of the moment, while a site of monitor-backed devices
 *     is not read again until its safety net;
 *   - a quiet estate of 5,000 sites has about 35 of them rolled up a sweep,
 *     never the 500 the sweep could take;
 *   - a site whose rollup failed is due at once;
 *   - a probe's verdict marks its device's site due exactly when it changes
 *     the device's reachability, read from the row as it was before;
 *   - a status of the project given another priority, by a write or a drag,
 *     makes every site of the project due, and the next sweep rolls a site
 *     up to the status it now rolls up to; a new name or color makes none
 *     due (#12649).
 *
 * The clock is OneUptimeDate's, held by the suite. Maintenance windows read
 * as none, and a status change's realtime and workflow notices are stubbed;
 * the status timeline is written for real.
 *
 * Opt in with RUN_POSTGRES_NETWORK_SITE_ROLLUP_DUE_TESTS=true against a
 * database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_NETWORK_SITE_ROLLUP_DUE_TESTS=true \
 *   NETWORK_SITE_ROLLUP_DUE_TEST_DATABASE_HOST=127.0.0.1 \
 *   NETWORK_SITE_ROLLUP_DUE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/NetworkSiteRollupDuePostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. Only the
 * tables' definitions are copied from public into a uniquely named schema
 * (search_path holds only it) that is dropped afterwards; every row is
 * synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_NETWORK_SITE_ROLLUP_DUE_TESTS"] === "true"
    ? describe
    : describe.skip;

const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

const SWEEP_JOB_PATH: string =
  "packages/App/FeatureSet/Workers/Jobs/NetworkSite/RecomputeStaleRollups.ts";

// What one sweep takes at most (MAX_SITES_PER_RUN in the job; read from it below).
const SWEEP_LIMIT: number = 500;

const MINUTE: number = 60 * 1000;
const SWEEP_EVERY: number = 5 * MINUTE;
const PERIOD: number = NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS * 60 * MINUTE;

const T0: Date = new Date("2026-12-03T10:00:00.000Z");

/*
 * The sites of the tests that follow a clock have ids of their own: a
 * site's safety net falls at a moment its id decides (nextSafetyNetAt), and
 * each of these falls hours after T0, clear of the minutes the tests watch
 * (each test asserts so first).
 */
const ROOT_ID: string = "12374000-0000-4000-8000-0000000000a1";
const REGION_ID: string = "12374000-0000-4000-8000-0000000000a3";
const STORE_ON_FALLBACK_ID: string = "12374000-0000-4000-8000-0000000000a4";
const STORE_OF_MONITORS_ID: string = "12374000-0000-4000-8000-0000000000b1";

const TABLES: Array<string> = [
  "Project",
  "MonitorStatus",
  "NetworkSite",
  "NetworkDevice",
  "NetworkSiteStatusTimeline",
];

describe("The sweep the Postgres suite stands in for", () => {
  test("takes at most as many sites a run as the suite's sweep, the due ones, each to roll up by itself", () => {
    const job: string = fs.readFileSync(
      path.join(REPOSITORY_ROOT, SWEEP_JOB_PATH),
      "utf8",
    );
    const code: string = job.replace(/\s+/g, "");

    expect(code).toContain(`constMAX_SITES_PER_RUN:number=${SWEEP_LIMIT};`);
    expect(code).toContain(
      "awaitNetworkSiteService.findSitesDueForRollup({limit:MAX_SITES_PER_RUN,now:OneUptimeDate.getCurrentDate(),});",
    );
    expect(code).toContain(
      "awaitNetworkSiteRollupQueue.markDue({...project,alone:true})",
    );
  });
});

interface SiteRow {
  currentMonitorStatusId: string | null;
  lastRollupAt: Date | null;
  nextRollupDueAt: Date;
}

interface TimelineRow {
  monitorStatusId: string;
  startsAt: Date;
  endsAt: Date | null;
}

interface Ladder {
  operational: string;
  degraded: string;
  offline: string;
}

interface DeviceFields {
  siteId: string | null;
  monitoringMethod?: string | null | undefined;
  isReachable?: boolean | null | undefined;
  lastSeenAt?: Date | null | undefined;
  lastPolledAt?: Date | null | undefined;
  pollingIntervalInMinutes?: number | null | undefined;
  currentMonitorStatusId?: string | null | undefined;
}

describePostgres(
  "a network site's rollup is due when its answer can change, on Postgres",
  () => {
    const schema: string = `network_site_rollup_due_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    let database: DataSource;

    // The suite's clock: what OneUptimeDate.getCurrentDate answers.
    let clock: number = T0.getTime();

    // The statements sent, with their parameters, while capturing (sentDuring).
    let sent: Array<{ sql: string; parameters: Array<unknown> }> | null = null;

    const queryCapture: QueryLogger = {
      logQuery: (sql: string, parameters?: Array<unknown>): void => {
        sent?.push({ sql, parameters: parameters || [] });
      },
      logQueryError: (): void => {
        return undefined;
      },
      logQuerySlow: (): void => {
        return undefined;
      },
      logSchemaBuild: (): void => {
        return undefined;
      },
      logMigration: (): void => {
        return undefined;
      },
      log: (): void => {
        return undefined;
      },
    };

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    const at: (offsetInMs: number) => Date = (offsetInMs: number): Date => {
      return new Date(T0.getTime() + offsetInMs);
    };

    const setClock: (moment: Date) => void = (moment: Date): void => {
      clock = moment.getTime();
    };

    const addProject: () => Promise<string> = async (): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)`,
        [id, `Rollup ${id}`, `rollup-${id}`],
      );

      return id;
    };

    // A status of the project.
    const addStatus: (data: {
      projectId: string;
      name: string;
      priority: number;
      operational?: boolean | undefined;
      offline?: boolean | undefined;
    }) => Promise<string> = async (data: {
      projectId: string;
      name: string;
      priority: number;
      operational?: boolean | undefined;
      offline?: boolean | undefined;
    }): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."MonitorStatus"
           ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "version")
         VALUES ($1, $2, $3, $4, '#000000', $5, $6, $7, 1)`,
        [
          id,
          data.projectId,
          data.name,
          `${data.name.toLowerCase().replace(/\s+/g, "-")}-${id}`,
          data.priority,
          Boolean(data.operational),
          Boolean(data.offline),
        ],
      );

      return id;
    };

    // The project's status ladder: operational, one between, offline.
    const addLadder: (projectId: string) => Promise<Ladder> = async (
      projectId: string,
    ): Promise<Ladder> => {
      const add: (
        name: string,
        priority: number,
        flags: { operational: boolean; offline: boolean },
      ) => Promise<string> = async (
        name: string,
        priority: number,
        flags: { operational: boolean; offline: boolean },
      ): Promise<string> => {
        return await addStatus({
          projectId,
          name,
          priority,
          operational: flags.operational,
          offline: flags.offline,
        });
      };

      return {
        operational: await add("Operational", 1, {
          operational: true,
          offline: false,
        }),
        degraded: await add("Degraded", 2, {
          operational: false,
          offline: false,
        }),
        offline: await add("Offline", 3, { operational: false, offline: true }),
      };
    };

    interface AddedSite {
      id: string;
      path: string;
    }

    // A site, under `parent` when given; never rolled up unless the test says.
    const addSite: (data: {
      projectId: string;
      parent?: AddedSite | undefined;
      id?: string | undefined;
      createdAt?: Date | undefined;
      lastRollupAt?: Date | undefined;
      nextRollupDueAt?: Date | undefined;
      deletedAt?: Date | undefined;
    }) => Promise<AddedSite> = async (data: {
      projectId: string;
      parent?: AddedSite | undefined;
      id?: string | undefined;
      createdAt?: Date | undefined;
      lastRollupAt?: Date | undefined;
      nextRollupDueAt?: Date | undefined;
      deletedAt?: Date | undefined;
    }): Promise<AddedSite> => {
      const id: string = data.id || ObjectID.generate().toString();
      const sitePath: string = MaterializedPathUtil.buildPath(
        data.parent?.path || null,
        id,
      );

      await query(
        `INSERT INTO "${schema}"."NetworkSite"
           ("_id", "projectId", "name", "slug", "version", "parentSiteId", "materializedPath", "depth",
            "createdAt", "lastRollupAt", "nextRollupDueAt", "deletedAt")
         VALUES ($1, $2, $3, $4, 1, $5, $6, $7, COALESCE($8, now()), $9, COALESCE($10, now()), $11)`,
        [
          id,
          data.projectId,
          `Site ${id}`,
          `site-${id}`,
          data.parent?.id || null,
          sitePath,
          MaterializedPathUtil.depthOf(sitePath),
          data.createdAt || null,
          data.lastRollupAt || null,
          data.nextRollupDueAt || null,
          data.deletedAt || null,
        ],
      );

      return { id, path: sitePath };
    };

    const addDevice: (
      projectId: string,
      fields: DeviceFields,
    ) => Promise<string> = async (
      projectId: string,
      fields: DeviceFields,
    ): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."NetworkDevice"
             ("_id", "projectId", "name", "slug", "hostname", "version", "siteId", "monitoringMethod",
              "isReachable", "lastSeenAt", "lastPolledAt", "pollingIntervalInMinutes", "currentMonitorStatusId")
           VALUES ($1, $2, $3, $3, '10.0.0.1', 1, $4, $5, $6, $7, $8, $9, $10)`,
        [
          id,
          projectId,
          `device-${id}`,
          fields.siteId,
          fields.monitoringMethod === undefined
            ? NetworkDeviceMonitoringMethod.Probe
            : fields.monitoringMethod,
          fields.isReachable ?? null,
          fields.lastSeenAt || null,
          fields.lastPolledAt || null,
          fields.pollingIntervalInMinutes === undefined
            ? 5
            : fields.pollingIntervalInMinutes,
          fields.currentMonitorStatusId || null,
        ],
      );

      return id;
    };

    const siteRow: (siteId: string) => Promise<SiteRow> = async (
      siteId: string,
    ): Promise<SiteRow> => {
      const rows: Array<SiteRow> = await query(
        `SELECT "currentMonitorStatusId", "lastRollupAt", "nextRollupDueAt"
           FROM "${schema}"."NetworkSite" WHERE "_id" = $1`,
        [siteId],
      );

      expect(rows).toHaveLength(1);

      return {
        currentMonitorStatusId: rows[0]!.currentMonitorStatusId
          ? String(rows[0]!.currentMonitorStatusId)
          : null,
        lastRollupAt: rows[0]!.lastRollupAt,
        nextRollupDueAt: rows[0]!.nextRollupDueAt,
      };
    };

    const timelineOf: (siteId: string) => Promise<Array<TimelineRow>> = async (
      siteId: string,
    ): Promise<Array<TimelineRow>> => {
      const rows: Array<TimelineRow> = await query(
        `SELECT "monitorStatusId", "startsAt", "endsAt"
           FROM "${schema}"."NetworkSiteStatusTimeline"
          WHERE "siteId" = $1 ORDER BY "startsAt" ASC`,
        [siteId],
      );

      return rows.map((row: TimelineRow): TimelineRow => {
        return { ...row, monitorStatusId: String(row.monitorStatusId) };
      });
    };

    // The buckets a rollup of these sites reads at `now`.
    const bucketsAt: (data: {
      projectId: string;
      siteIds: Array<string>;
      now: Date;
      withFreshUntil?: boolean | undefined;
    }) => Promise<Array<DeviceHealthGroup>> = async (data: {
      projectId: string;
      siteIds: Array<string>;
      now: Date;
      withFreshUntil?: boolean | undefined;
    }): Promise<Array<DeviceHealthGroup>> => {
      return await NetworkDeviceService.getHealthGroupsForSites({
        projectId: new ObjectID(data.projectId),
        siteIds: data.siteIds.map((siteId: string): ObjectID => {
          return new ObjectID(siteId);
        }),
        withFreshUntil:
          data.withFreshUntil === undefined ? true : data.withFreshUntil,
        now: data.now,
        props: { isRoot: true },
      });
    };

    // The site's safety net from T0 falls after the first hour.
    const expectSafetyNetClearOfTheFirstHour: (siteId: string) => void = (
      siteId: string,
    ): void => {
      expect(nextSafetyNetAt({ siteId, now: T0 }).getTime()).toBeGreaterThan(
        at(60 * MINUTE).getTime(),
      );
      expect(
        nextSafetyNetAt({ siteId, now: at(15 * MINUTE) }).getTime(),
      ).toBeGreaterThan(at(60 * MINUTE).getTime());
    };

    /*
     * One run of the stale-rollup sweep at the suite's clock, and each
     * project's rollup job's walk over what it marked there
     * (recomputeDueRollups, Valkey aside): the project's due sites, each
     * rolled up by itself. Projects' jobs run side by side, as BullMQ runs
     * them; each project's walks its sites one at a time. The ids the sweep
     * took, in its order.
     */
    const sweep: () => Promise<Array<string>> = async (): Promise<
      Array<string>
    > => {
      const due: Array<NetworkSite> =
        await NetworkSiteService.findSitesDueForRollup({
          limit: SWEEP_LIMIT,
          now: OneUptimeDate.getCurrentDate(),
        });

      const byProject: Map<string, Array<ObjectID>> = new Map();

      for (const site of due) {
        const projectKey: string = site.projectId!.toString();
        byProject.set(projectKey, [
          ...(byProject.get(projectKey) || []),
          site.id!,
        ]);
      }

      await Promise.all(
        Array.from(byProject.values()).map(
          (siteIdsAlone: Array<ObjectID>): Promise<unknown> => {
            return NetworkSiteService.recomputeRollupsForSitesAndAncestors({
              siteIds: [],
              siteIdsAlone: siteIdsAlone,
            });
          },
        ),
      );

      return due.map((site: NetworkSite): string => {
        return site.id!.toString();
      });
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["NETWORK_SITE_ROLLUP_DUE_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["NETWORK_SITE_ROLLUP_DUE_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["NETWORK_SITE_ROLLUP_DUE_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: { options: `-c search_path=${schema}` },
        logger: queryCapture,
      });
      await database.initialize();

      await query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      const currentSchema: Array<{ current_schema: string }> = await query(
        "SELECT current_schema()",
      );
      expect(currentSchema[0]?.current_schema).toBe(schema);
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      for (const table of [...TABLES].reverse()) {
        await query(`DELETE FROM "${schema}"."${table}"`);
      }

      setClock(T0);

      getJestSpyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      getJestSpyOn(PostgresAppInstance, "getDataSource").mockReturnValue(
        database,
      );

      for (const silenced of ["debug", "info"]) {
        getJestSpyOn(logger, silenced).mockImplementation((): void => {
          return undefined;
        });
      }

      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockImplementation(
        (): Date => {
          return new Date(clock);
        },
      );

      // No maintenance window anywhere.
      getJestSpyOn(
        NetworkSiteMaintenanceSuppression,
        "getSiteIdsUnderOngoingMaintenance",
      ).mockResolvedValue(new Set<string>());

      // A status change's notices; the timeline itself is written.
      getJestSpyOn(
        DatabaseService.prototype,
        "onTriggerWorkflow",
      ).mockResolvedValue(undefined);
      getJestSpyOn(
        NetworkSiteStatusTimelineService,
        "onTriggerRealtime",
      ).mockResolvedValue(undefined);
    });

    describe("the column and its index", () => {
      test("a new site is due at once: the database fills the column in, and refuses no value", async () => {
        const projectId: string = await addProject();
        const before: number = Date.now();
        const site: AddedSite = await addSite({ projectId });

        const row: SiteRow = await siteRow(site.id);
        expect(row.lastRollupAt).toBeNull();
        expect(row.nextRollupDueAt).toBeInstanceOf(Date);
        // The database's own now, not the suite's clock.
        expect(row.nextRollupDueAt.getTime()).toBeGreaterThanOrEqual(
          before - 60 * 1000,
        );
        expect(row.nextRollupDueAt.getTime()).toBeLessThanOrEqual(
          Date.now() + 60 * 1000,
        );

        await expect(
          query(
            `UPDATE "${schema}"."NetworkSite" SET "nextRollupDueAt" = NULL WHERE "_id" = $1`,
            [site.id],
          ),
        ).rejects.toThrow(/null value in column "nextRollupDueAt"/);
      });

      test("the sweep's read of the due sites is served by the column's index", async () => {
        const projectId: string = await addProject();

        // Enough sites rolled up and not due that the read has rows to skip.
        await query(
          `INSERT INTO "${schema}"."NetworkSite"
             ("_id", "projectId", "name", "slug", "version", "materializedPath", "depth", "lastRollupAt", "nextRollupDueAt")
           SELECT gen_random_uuid(), $1, 'Quiet ' || n, 'quiet-' || n, 1, '/q' || n || '/', 0,
                  $2::timestamptz, $2::timestamptz + (n || ' seconds')::interval
             FROM generate_series(1, 2000) AS n`,
          [projectId, T0],
        );
        await query(`ANALYZE "${schema}"."NetworkSite"`);

        const captured: Array<{ sql: string; parameters: Array<unknown> }> = [];
        sent = captured;
        try {
          await NetworkSiteService.findSitesDueForRollup({
            limit: SWEEP_LIMIT,
            now: at(10 * MINUTE),
          });
        } finally {
          sent = null;
        }

        const reads: Array<{ sql: string; parameters: Array<unknown> }> =
          captured.filter((statement: { sql: string }): boolean => {
            return statement.sql.includes('"nextRollupDueAt"');
          });

        // The pass over the sites rolled up before (the first is the sites never rolled up).
        const dueRead: { sql: string; parameters: Array<unknown> } | undefined =
          reads.find((statement: { sql: string }): boolean => {
            return statement.sql.includes('"NetworkSite"."nextRollupDueAt" <=');
          });
        expect(dueRead).toBeDefined();

        const indexes: Array<{ indexname: string }> = await query(
          `SELECT indexname FROM pg_indexes
            WHERE schemaname = $1 AND tablename = 'NetworkSite'
              AND indexdef LIKE '%("nextRollupDueAt")%'`,
          [schema],
        );
        expect(indexes).toHaveLength(1);

        const runner: ReturnType<DataSource["createQueryRunner"]> =
          database.createQueryRunner();
        await runner.connect();

        try {
          await runner.query("SET enable_seqscan = off");
          const plan: Array<{ "QUERY PLAN": unknown }> = await runner.query(
            `EXPLAIN (FORMAT JSON) ${dueRead!.sql}`,
            dueRead!.parameters,
          );

          expect(JSON.stringify(plan)).toContain(
            `"Index Name":"${indexes[0]!.indexname}"`,
          );
        } finally {
          await runner.query("RESET enable_seqscan");
          await runner.release();
        }
      });
    });

    describe("when the freshness fallback next changes a device, as Postgres works it out", () => {
      /*
       * Every kind of interval the window is derived from: none, zero and
       * negative (the default's), one and two (floored at ten minutes), the
       * default, an hour, and the largest the column holds - whose moment
       * is thousands of years off and is still named, not an error.
       */
      const INTERVALS: Array<number | null> = [
        null,
        0,
        -3,
        1,
        2,
        5,
        60,
        2147483647,
      ];

      test("names the moment the reachability rule turns the device from up to down, for every kind of interval", async () => {
        const projectId: string = await addProject();
        const lastSeenAt: Date = at(-2 * MINUTE - 345);

        for (const interval of INTERVALS) {
          for (const polledLater of [false, true]) {
            const site: AddedSite = await addSite({ projectId });
            // A poll that got nothing back after the device was last seen moves its last contact.
            const lastPolledAt: Date | null = polledLater
              ? new Date(lastSeenAt.getTime() + 61 * 1000 + 7)
              : null;
            const device: DeviceFields = {
              siteId: site.id,
              isReachable: null,
              lastSeenAt: lastSeenAt,
              lastPolledAt: lastPolledAt,
              pollingIntervalInMinutes: interval,
            };
            await addDevice(projectId, device);

            const lastContact: number = (lastPolledAt || lastSeenAt).getTime();
            const expected: number =
              lastContact +
              DeviceReachabilityUtil.getStaleWindowInMinutes(interval) * MINUTE;

            const buckets: Array<DeviceHealthGroup> = await bucketsAt({
              projectId,
              siteIds: [site.id],
              now: T0,
            });
            expect(buckets).toHaveLength(1);
            expect(buckets[0]!.isStale).toBe(false);
            expect(buckets[0]!.freshUntil?.getTime()).toBe(expected);

            const freshUntil: Date = buckets[0]!.freshUntil!;
            const justAfter: Date = new Date(freshUntil.getTime() + 1);
            const asTheRuleReadsIt: {
              isReachable: null;
              lastSeenAt: Date;
              lastPolledAt: Date | null;
              pollingIntervalInMinutes: number | null;
            } = {
              isReachable: null,
              lastSeenAt,
              lastPolledAt,
              pollingIntervalInMinutes: interval,
            };

            // Up to that moment, by both rules...
            expect(
              DeviceReachabilityUtil.getStatus(asTheRuleReadsIt, freshUntil),
            ).toBe(NetworkDeviceReachability.Up);
            const atTheMoment: Array<DeviceHealthGroup> = await bucketsAt({
              projectId,
              siteIds: [site.id],
              now: freshUntil,
            });
            expect(atTheMoment[0]!.isStale).toBe(false);
            expect(atTheMoment[0]!.freshUntil?.getTime()).toBe(expected);

            // ...and down a millisecond after it, with no moment left to name.
            expect(
              DeviceReachabilityUtil.getStatus(asTheRuleReadsIt, justAfter),
            ).toBe(NetworkDeviceReachability.Down);
            const after: Array<DeviceHealthGroup> = await bucketsAt({
              projectId,
              siteIds: [site.id],
              now: justAfter,
            });
            expect(after[0]!.isStale).toBe(true);
            expect(after[0]!.freshUntil).toBeNull();
          }
        }
      });

      test("names nothing for a device the passing of time does not change", async () => {
        const projectId: string = await addProject();
        const ladder: Ladder = await addLadder(projectId);
        const recent: Date = at(-MINUTE);

        const devices: Array<Omit<DeviceFields, "siteId">> = [
          // A recorded verdict holds however old it is.
          { isReachable: true, lastSeenAt: recent, lastPolledAt: recent },
          { isReachable: false, lastSeenAt: recent, lastPolledAt: recent },
          // Never seen: pending until something is written.
          { isReachable: null, lastSeenAt: null },
          // Stale already: down until something is written.
          { isReachable: null, lastSeenAt: at(-60 * MINUTE) },
          // A monitor's status is its health.
          {
            monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
            currentMonitorStatusId: ladder.operational,
          },
        ];

        for (const fields of devices) {
          const site: AddedSite = await addSite({ projectId });
          await addDevice(projectId, { ...fields, siteId: site.id });

          const buckets: Array<DeviceHealthGroup> = await bucketsAt({
            projectId,
            siteIds: [site.id],
            now: T0,
          });

          expect(buckets).toHaveLength(1);
          expect(buckets[0]!.freshUntil).toBeNull();
        }
      });

      test("names the first of a bucket's devices to go stale", async () => {
        const projectId: string = await addProject();
        const site: AddedSite = await addSite({ projectId });

        for (const minutesAgo of [2, 9, 4]) {
          await addDevice(projectId, {
            siteId: site.id,
            isReachable: null,
            lastSeenAt: at(-minutesAgo * MINUTE),
          });
        }

        const buckets: Array<DeviceHealthGroup> = await bucketsAt({
          projectId,
          siteIds: [site.id],
          now: T0,
        });

        expect(buckets).toHaveLength(1);
        expect(buckets[0]!.deviceCount).toBe(3);
        // Seen nine minutes ago, a window of fifteen: six minutes from now.
        expect(buckets[0]!.freshUntil?.getTime()).toBe(
          at(6 * MINUTE).getTime(),
        );
      });

      test("is selected only by a rollup's read: the other health reads stay as they were", async () => {
        const projectId: string = await addProject();
        const site: AddedSite = await addSite({ projectId });
        await addDevice(projectId, {
          siteId: site.id,
          isReachable: null,
          lastSeenAt: at(-MINUTE),
        });

        const buckets: Array<DeviceHealthGroup> = await bucketsAt({
          projectId,
          siteIds: [site.id],
          now: T0,
          withFreshUntil: false,
        });

        expect(buckets).toHaveLength(1);
        expect("freshUntil" in buckets[0]!).toBe(false);
      });
    });

    describe("what a rollup writes", () => {
      test("a site is due when its first device on the fallback goes stale, every site above it with it, and a site of monitor-backed devices at its safety net", async () => {
        for (const siteId of [
          ROOT_ID,
          STORE_ON_FALLBACK_ID,
          STORE_OF_MONITORS_ID,
        ]) {
          expectSafetyNetClearOfTheFirstHour(siteId);
        }

        const projectId: string = await addProject();
        const ladder: Ladder = await addLadder(projectId);
        const root: AddedSite = await addSite({ projectId, id: ROOT_ID });
        const storeOnFallback: AddedSite = await addSite({
          projectId,
          parent: root,
          id: STORE_ON_FALLBACK_ID,
        });
        const storeOfMonitors: AddedSite = await addSite({
          projectId,
          parent: root,
          id: STORE_OF_MONITORS_ID,
        });

        // Seen a minute ago, a window of fifteen: stale fourteen minutes from now.
        await addDevice(projectId, {
          siteId: storeOnFallback.id,
          isReachable: null,
          lastSeenAt: at(-MINUTE),
        });
        await addDevice(projectId, {
          siteId: storeOfMonitors.id,
          monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
          currentMonitorStatusId: ladder.operational,
        });

        for (const site of [storeOnFallback, storeOfMonitors, root]) {
          await NetworkSiteService.recomputeRollupForSite(
            new ObjectID(site.id),
          );
        }

        for (const site of [storeOnFallback, root]) {
          const row: SiteRow = await siteRow(site.id);
          expect(row.currentMonitorStatusId).toBe(ladder.operational);
          expect(row.lastRollupAt?.getTime()).toBe(T0.getTime());
          expect(row.nextRollupDueAt.getTime()).toBe(at(14 * MINUTE).getTime());
        }

        const monitors: SiteRow = await siteRow(storeOfMonitors.id);
        expect(monitors.currentMonitorStatusId).toBe(ladder.operational);
        expect(monitors.nextRollupDueAt.getTime()).toBe(
          nextSafetyNetAt({ siteId: storeOfMonitors.id, now: T0 }).getTime(),
        );
      });
    });

    describe("the sweep, with a clock", () => {
      test("takes the sites never rolled up first, the oldest first, then the longest due, and no other", async () => {
        const projectId: string = await addProject();

        const neverOlder: AddedSite = await addSite({
          projectId,
          createdAt: at(-3 * 60 * MINUTE),
          // Due later, but never rolled up: first all the same.
          nextRollupDueAt: at(60 * MINUTE),
        });
        const neverNewer: AddedSite = await addSite({
          projectId,
          createdAt: at(-60 * MINUTE),
        });
        const dueLongest: AddedSite = await addSite({
          projectId,
          lastRollupAt: at(-13 * 60 * MINUTE),
          nextRollupDueAt: at(-60 * MINUTE),
        });
        const dueJustNow: AddedSite = await addSite({
          projectId,
          lastRollupAt: at(-12 * 60 * MINUTE),
          nextRollupDueAt: T0,
        });
        // Not due yet, deleted, or both: never.
        await addSite({
          projectId,
          lastRollupAt: at(-MINUTE),
          nextRollupDueAt: at(MINUTE),
        });
        await addSite({
          projectId,
          lastRollupAt: at(-13 * 60 * MINUTE),
          nextRollupDueAt: at(-60 * MINUTE),
          deletedAt: at(-MINUTE),
        });
        await addSite({
          projectId,
          deletedAt: at(-MINUTE),
        });

        const ids: (sites: Array<NetworkSite>) => Array<string> = (
          sites: Array<NetworkSite>,
        ): Array<string> => {
          return sites.map((site: NetworkSite): string => {
            return site.id!.toString();
          });
        };

        expect(
          ids(
            await NetworkSiteService.findSitesDueForRollup({
              limit: SWEEP_LIMIT,
              now: T0,
            }),
          ),
        ).toEqual([neverOlder.id, neverNewer.id, dueLongest.id, dueJustNow.id]);

        // At most `limit`, in that order.
        expect(
          ids(
            await NetworkSiteService.findSitesDueForRollup({
              limit: 3,
              now: T0,
            }),
          ),
        ).toEqual([neverOlder.id, neverNewer.id, dueLongest.id]);
        expect(
          ids(
            await NetworkSiteService.findSitesDueForRollup({
              limit: 1,
              now: T0,
            }),
          ),
        ).toEqual([neverOlder.id]);

        const found: Array<NetworkSite> =
          await NetworkSiteService.findSitesDueForRollup({
            limit: SWEEP_LIMIT,
            now: T0,
          });
        expect(found[0]!.projectId?.toString()).toBe(projectId);
      });

      /*
       * The issue's own cases: a device on the freshness fallback that
       * crosses its window turns its site, and every site above it, down
       * within one sweep of the moment; a site of monitor-backed devices is
       * not read again between events except by its safety net.
       */
      test("turns a site and the sites above it down within a sweep of its device going stale, and leaves a site nothing at changes alone until its safety net", async () => {
        for (const siteId of [
          ROOT_ID,
          REGION_ID,
          STORE_ON_FALLBACK_ID,
          STORE_OF_MONITORS_ID,
        ]) {
          expectSafetyNetClearOfTheFirstHour(siteId);
        }

        const projectId: string = await addProject();
        const ladder: Ladder = await addLadder(projectId);
        const root: AddedSite = await addSite({ projectId, id: ROOT_ID });
        const region: AddedSite = await addSite({
          projectId,
          parent: root,
          id: REGION_ID,
        });
        const storeOnFallback: AddedSite = await addSite({
          projectId,
          parent: region,
          id: STORE_ON_FALLBACK_ID,
        });
        const storeOfMonitors: AddedSite = await addSite({
          projectId,
          parent: region,
          id: STORE_OF_MONITORS_ID,
        });

        // Seen a minute before the first sweep, a window of fifteen: stale after T0 + 14 minutes.
        await addDevice(projectId, {
          siteId: storeOnFallback.id,
          isReachable: null,
          lastSeenAt: at(-MINUTE),
        });
        await addDevice(projectId, {
          siteId: storeOfMonitors.id,
          monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
          currentMonitorStatusId: ladder.operational,
        });

        const safetyNetOfMonitors: number = nextSafetyNetAt({
          siteId: storeOfMonitors.id,
          now: T0,
        }).getTime();

        const everySite: Array<string> = [
          root.id,
          region.id,
          storeOnFallback.id,
          storeOfMonitors.id,
        ];

        // T0: every site is new, and every one is rolled up, each by itself.
        setClock(T0);
        expect([...(await sweep())].sort()).toEqual([...everySite].sort());
        for (const siteId of everySite) {
          expect((await siteRow(siteId)).currentMonitorStatusId).toBe(
            ladder.operational,
          );
        }

        // Each sweep until the device goes stale takes nothing.
        for (const minutes of [5, 10]) {
          setClock(at(minutes * MINUTE));
          expect(await sweep()).toEqual([]);
        }

        // The sweep after it went stale (T0 + 14 minutes): its site and the two above it.
        setClock(at(15 * MINUTE));
        expect([...(await sweep())].sort()).toEqual(
          [root.id, region.id, storeOnFallback.id].sort(),
        );
        for (const siteId of [root.id, region.id, storeOnFallback.id]) {
          const row: SiteRow = await siteRow(siteId);
          expect(row.currentMonitorStatusId).toBe(ladder.offline);
          expect(row.lastRollupAt?.getTime()).toBe(at(15 * MINUTE).getTime());
          // Stale, so nothing about it changes with time any more: the safety net.
          expect(row.nextRollupDueAt.getTime()).toBe(
            nextSafetyNetAt({ siteId, now: at(15 * MINUTE) }).getTime(),
          );
        }
        expect(await timelineOf(storeOnFallback.id)).toEqual([
          {
            monitorStatusId: ladder.operational,
            startsAt: T0,
            endsAt: at(15 * MINUTE),
          },
          {
            monitorStatusId: ladder.offline,
            startsAt: at(15 * MINUTE),
            endsAt: null,
          },
        ]);

        // The store of monitors was not read again: still as the first sweep left it.
        const monitors: SiteRow = await siteRow(storeOfMonitors.id);
        expect(monitors.lastRollupAt?.getTime()).toBe(T0.getTime());
        expect(monitors.currentMonitorStatusId).toBe(ladder.operational);
        expect(monitors.nextRollupDueAt.getTime()).toBe(safetyNetOfMonitors);

        // Every sweep of the next period: each site once more, at its own safety net, and never before.
        const rolledUpAt: Map<string, Array<number>> = new Map();
        for (
          let moment: number = at(20 * MINUTE).getTime();
          moment <= at(15 * MINUTE + PERIOD + SWEEP_EVERY).getTime();
          moment += SWEEP_EVERY
        ) {
          setClock(new Date(moment));
          for (const siteId of await sweep()) {
            rolledUpAt.set(siteId, [...(rolledUpAt.get(siteId) || []), moment]);
          }
        }

        expect([...rolledUpAt.keys()].sort()).toEqual([...everySite].sort());
        for (const [siteId, moments] of rolledUpAt) {
          expect(moments).toHaveLength(1);

          const dueAt: number = nextSafetyNetAt({
            siteId,
            now: siteId === storeOfMonitors.id ? T0 : at(15 * MINUTE),
          }).getTime();

          // The first sweep at or after the moment.
          expect(moments[0]).toBeGreaterThanOrEqual(dueAt);
          expect(moments[0]! - dueAt).toBeLessThan(SWEEP_EVERY);
        }
      });

      /*
       * 5,000 sites nothing at changes. The upgrade makes them all due at
       * once, and the sweep takes them 500 a run. The first sweep after
       * takes the few whose first safety net came round meanwhile. From
       * then on each is due only at its own safety net: a sweep takes about
       * 5,000 x 5 / 720 of them, where the sweep before this rolled every
       * site up again ten minutes after its last rollup - the 500 it could
       * take, every run.
       */
      test("rolls up about 35 of a quiet estate's 5,000 sites a sweep, never 500", async () => {
        // Ten projects of 500 stores, each store a site of its own.
        for (let project: number = 0; project < 10; project++) {
          const projectId: string = await addProject();
          await addLadder(projectId);

          await query(
            `INSERT INTO "${schema}"."NetworkSite"
               ("_id", "projectId", "name", "slug", "version", "materializedPath", "depth", "createdAt")
             SELECT id, $1, 'Store ' || n, 'store-' || id, 1, '/' || id || '/', 0, $2::timestamptz + (n || ' milliseconds')::interval
               FROM (SELECT gen_random_uuid() AS id, n FROM generate_series(1, 500) AS n) AS sites`,
            [projectId, at(-24 * 60 * MINUTE + project * MINUTE)],
          );
        }

        // The upgrade: every site due, 500 a sweep.
        const burst: Array<number> = [];
        for (let run: number = 0; run < 10; run++) {
          setClock(at(run * SWEEP_EVERY));
          burst.push((await sweep()).length);
        }
        expect(burst).toEqual(new Array(10).fill(SWEEP_LIMIT));

        const afterTheBurst: Date = at(10 * SWEEP_EVERY);
        const countWhere: (
          condition: string,
          moment: Date,
        ) => Promise<number> = async (
          condition: string,
          moment: Date,
        ): Promise<number> => {
          const rows: Array<{ count: string }> = await query(
            `SELECT COUNT(*) AS count FROM "${schema}"."NetworkSite" WHERE ${condition}`,
            [moment],
          );
          return Number(rows[0]!.count);
        };

        // The first sweep after: those whose safety net came round during the burst.
        setClock(afterTheBurst);
        const cameRound: number = await countWhere(
          `"nextRollupDueAt" <= $1`,
          afterTheBurst,
        );
        expect(cameRound).toBeLessThan(SWEEP_LIMIT);
        expect((await sweep()).length).toBe(cameRound);

        // Then the rest of a whole period: each site once more, a few a run.
        const perSweep: Array<number> = [];
        for (
          let moment: number = afterTheBurst.getTime() + SWEEP_EVERY;
          moment < afterTheBurst.getTime() + PERIOD;
          moment += SWEEP_EVERY
        ) {
          setClock(new Date(moment));
          perSweep.push((await sweep()).length);
        }

        const average: number =
          perSweep.reduce((a: number, b: number): number => {
            return a + b;
          }, 0) / perSweep.length;

        expect(average).toBeGreaterThan(25);
        expect(average).toBeLessThan(45);
        expect(Math.max(...perSweep)).toBeLessThan(70);

        // Every site's safety net came round within the period.
        expect(
          await countWhere(
            `"lastRollupAt" < $1 OR "lastRollupAt" IS NULL`,
            afterTheBurst,
          ),
        ).toBe(0);
      }, 900000);

      test("makes a site whose rollup failed due at once, for the next sweep", async () => {
        const projectId: string = await addProject();
        await addLadder(projectId);
        const site: AddedSite = await addSite({
          projectId,
          lastRollupAt: at(-60 * MINUTE),
          nextRollupDueAt: at(-MINUTE),
        });

        const rollup: jest.SpyInstance = getJestSpyOn(
          NetworkSiteService,
          "recomputeRollupForSite",
        ).mockRejectedValueOnce(new Error("statement timeout"));
        getJestSpyOn(logger, "error").mockImplementation((): void => {
          return undefined;
        });

        setClock(T0);
        expect(await sweep()).toEqual([site.id]);
        expect(rollup).toHaveBeenCalledTimes(1);

        // Nothing written but that it is due now.
        const failed: SiteRow = await siteRow(site.id);
        expect(failed.lastRollupAt?.getTime()).toBe(at(-60 * MINUTE).getTime());
        expect(failed.nextRollupDueAt.getTime()).toBe(T0.getTime());

        setClock(at(SWEEP_EVERY));
        expect(await sweep()).toEqual([site.id]);
        expect((await siteRow(site.id)).lastRollupAt?.getTime()).toBe(
          at(SWEEP_EVERY).getTime(),
        );
      });
    });

    describe("a probe's verdict", () => {
      test("marks its device's site due exactly when it changes the device's reachability, read from the row as it was", async () => {
        const projectId: string = await addProject();
        const site: AddedSite = await addSite({ projectId });
        const deviceId: string = await addDevice(projectId, {
          siteId: site.id,
          isReachable: null,
        });
        const unsitedDeviceId: string = await addDevice(projectId, {
          siteId: null,
          isReachable: null,
        });

        const marks: jest.SpyInstance = getJestSpyOn(
          NetworkSiteService,
          "requestRollupsForSitesAndAncestors",
        ).mockResolvedValue(undefined);

        const verdict: (data: {
          deviceId: string;
          isReachable: boolean;
          receivedAt: Date;
        }) => Promise<boolean> = (data: {
          deviceId: string;
          isReachable: boolean;
          receivedAt: Date;
        }): Promise<boolean> => {
          return NetworkDeviceService.writePollVerdict({
            projectId: new ObjectID(projectId),
            deviceId: new ObjectID(data.deviceId),
            receivedAt: data.receivedAt,
            processedAt: data.receivedAt,
            verdict: {
              isReachable: data.isReachable,
              isSnmpReachable: data.isReachable,
            },
          });
        };

        const markedSites: () => Array<string> = (): Array<string> => {
          return marks.mock.calls.flatMap(
            (call: Array<unknown>): Array<string> => {
              return (call[0] as Array<SiteOfProject>).map(
                (siteOfProject: SiteOfProject): string => {
                  expect(siteOfProject.projectId.toString()).toBe(projectId);
                  return siteOfProject.siteId.toString();
                },
              );
            },
          );
        };

        // Its first verdict: from nothing recorded to up.
        expect(
          await verdict({ deviceId, isReachable: true, receivedAt: at(0) }),
        ).toBe(true);
        expect(markedSites()).toEqual([site.id]);

        // Up again: nothing the site reads changed.
        expect(
          await verdict({
            deviceId,
            isReachable: true,
            receivedAt: at(MINUTE),
          }),
        ).toBe(true);
        expect(markedSites()).toEqual([site.id]);

        // Down.
        expect(
          await verdict({
            deviceId,
            isReachable: false,
            receivedAt: at(2 * MINUTE),
          }),
        ).toBe(true);
        expect(markedSites()).toEqual([site.id, site.id]);

        // An older poll's verdict is refused, and marks nothing.
        expect(
          await verdict({
            deviceId,
            isReachable: true,
            receivedAt: at(MINUTE + 30 * 1000),
          }),
        ).toBe(false);
        expect(markedSites()).toEqual([site.id, site.id]);

        // A device at no site marks nothing, however its verdict changes.
        expect(
          await verdict({
            deviceId: unsitedDeviceId,
            isReachable: true,
            receivedAt: at(0),
          }),
        ).toBe(true);
        expect(markedSites()).toEqual([site.id, site.id]);

        const rows: Array<{ isReachable: boolean | null }> = await query(
          `SELECT "isReachable" FROM "${schema}"."NetworkDevice" WHERE "_id" = $1`,
          [deviceId],
        );
        expect(rows[0]!.isReachable).toBe(false);
      });
    });

    describe("an edit to the project's monitor statuses (#12649)", () => {
      const STORE_ID: string = "12649000-0000-4000-8000-0000000000c1";
      const SIBLING_ID: string = "12649000-0000-4000-8000-0000000000c2";
      const ELSEWHERE_ID: string = "12649000-0000-4000-8000-0000000000c3";
      const DELETED_ID: string = "12649000-0000-4000-8000-0000000000c4";

      interface Estate {
        projectId: string;
        degraded: string;
        partialOutage: string;
        store: AddedSite;
        sibling: AddedSite;
        elsewhere: AddedSite;
        deleted: AddedSite;
      }

      beforeEach(() => {
        // The status edit's audit entry and realtime notice; the edit itself is written.
        getJestSpyOn(AuditLogService, "recordUpdate").mockResolvedValue(
          undefined,
        );
        getJestSpyOn(
          MonitorStatusService,
          "onTriggerRealtime",
        ).mockResolvedValue(undefined);
      });

      /*
       * A project whose statuses are Operational (1), Degraded (2), Partial
       * Outage (3) and Offline (4). Its store has two monitor-backed devices,
       * one Degraded and one in Partial Outage, and a sibling beside it has
       * none; one of its sites is deleted. Another project has a site of
       * its own. The sweep at T0 rolls each up: the store to Partial Outage,
       * the worse of its devices' statuses.
       */
      const addEstate: () => Promise<Estate> = async (): Promise<Estate> => {
        for (const siteId of [STORE_ID, SIBLING_ID, ELSEWHERE_ID]) {
          expectSafetyNetClearOfTheFirstHour(siteId);
        }

        const projectId: string = await addProject();
        await addStatus({
          projectId,
          name: "Operational",
          priority: 1,
          operational: true,
        });
        const degraded: string = await addStatus({
          projectId,
          name: "Degraded",
          priority: 2,
        });
        const partialOutage: string = await addStatus({
          projectId,
          name: "Partial Outage",
          priority: 3,
        });
        await addStatus({
          projectId,
          name: "Offline",
          priority: 4,
          offline: true,
        });

        const store: AddedSite = await addSite({ projectId, id: STORE_ID });
        const sibling: AddedSite = await addSite({ projectId, id: SIBLING_ID });
        const deleted: AddedSite = await addSite({
          projectId,
          id: DELETED_ID,
          nextRollupDueAt: at(6 * 60 * MINUTE),
          deletedAt: at(-MINUTE),
        });

        for (const status of [degraded, partialOutage]) {
          await addDevice(projectId, {
            siteId: store.id,
            monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
            currentMonitorStatusId: status,
          });
        }

        const otherProjectId: string = await addProject();
        await addLadder(otherProjectId);
        const elsewhere: AddedSite = await addSite({
          projectId: otherProjectId,
          id: ELSEWHERE_ID,
        });

        setClock(T0);
        expect([...(await sweep())].sort()).toEqual(
          [store.id, sibling.id, elsewhere.id].sort(),
        );
        expect((await siteRow(store.id)).currentMonitorStatusId).toBe(
          partialOutage,
        );

        return {
          projectId,
          degraded,
          partialOutage,
          store,
          sibling,
          elsewhere,
          deleted,
        };
      };

      const priorityOf: (statusId: string) => Promise<number> = async (
        statusId: string,
      ): Promise<number> => {
        const rows: Array<{ priority: number }> = await query(
          `SELECT "priority" FROM "${schema}"."MonitorStatus" WHERE "_id" = $1`,
          [statusId],
        );

        return rows[0]!.priority;
      };

      test("a status given another priority makes every site of its project due, and the next sweep rolls the store up to the status it now rolls up to", async () => {
        const estate: Estate = await addEstate();

        // The sibling came due a minute after T0, before the edit; nothing has rolled it up since.
        await query(
          `UPDATE "${schema}"."NetworkSite" SET "nextRollupDueAt" = $2 WHERE "_id" = $1`,
          [estate.sibling.id, at(MINUTE)],
        );
        const elsewhereDueAt: number = (
          await siteRow(estate.elsewhere.id)
        ).nextRollupDueAt.getTime();

        // T0 + 3 minutes: Degraded and Partial Outage swap places, as Terraform writes them: each changed number.
        setClock(at(3 * MINUTE));
        await MonitorStatusService.updateOneById({
          id: new ObjectID(estate.degraded),
          data: { priority: 3 },
          props: { isRoot: true },
        });
        await MonitorStatusService.updateOneById({
          id: new ObjectID(estate.partialOutage),
          data: { priority: 2 },
          props: { isRoot: true },
        });
        expect(await priorityOf(estate.degraded)).toBe(3);
        expect(await priorityOf(estate.partialOutage)).toBe(2);

        // The store is due at the edit. The sibling keeps the earlier moment, and its place before the store.
        expect((await siteRow(estate.store.id)).nextRollupDueAt.getTime()).toBe(
          at(3 * MINUTE).getTime(),
        );
        expect(
          (await siteRow(estate.sibling.id)).nextRollupDueAt.getTime(),
        ).toBe(at(MINUTE).getTime());
        // No site of another project, and no deleted site.
        expect(
          (await siteRow(estate.elsewhere.id)).nextRollupDueAt.getTime(),
        ).toBe(elsewhereDueAt);
        expect(
          (await siteRow(estate.deleted.id)).nextRollupDueAt.getTime(),
        ).toBe(at(6 * 60 * MINUTE).getTime());

        // The next sweep takes the two, the longest due first: the store is Degraded now, the worse of its devices' statuses.
        setClock(at(5 * MINUTE));
        expect(await sweep()).toEqual([estate.sibling.id, estate.store.id]);
        expect((await siteRow(estate.store.id)).currentMonitorStatusId).toBe(
          estate.degraded,
        );
        expect(await timelineOf(estate.store.id)).toEqual([
          {
            monitorStatusId: estate.partialOutage,
            startsAt: T0,
            endsAt: at(5 * MINUTE),
          },
          {
            monitorStatusId: estate.degraded,
            startsAt: at(5 * MINUTE),
            endsAt: null,
          },
        ]);

        // And nothing after it, until a safety net.
        setClock(at(10 * MINUTE));
        expect(await sweep()).toEqual([]);
      });

      test("a status dragged to another place in its list makes them due as well", async () => {
        const estate: Estate = await addEstate();

        // The move's audit entries, which read who made each row: the suite has no users.
        getJestSpyOn(ContiguousOrder, "recordInAuditLog").mockResolvedValue(
          undefined,
        );

        setClock(at(3 * MINUTE));
        await MonitorStatusService.moveInList({
          id: new ObjectID(estate.degraded),
          placeOfId: new ObjectID(estate.partialOutage),
          props: { isRoot: true, tenantId: new ObjectID(estate.projectId) },
        });
        expect(await priorityOf(estate.degraded)).toBe(3);
        expect(await priorityOf(estate.partialOutage)).toBe(2);

        for (const site of [estate.store, estate.sibling]) {
          expect((await siteRow(site.id)).nextRollupDueAt.getTime()).toBe(
            at(3 * MINUTE).getTime(),
          );
        }

        setClock(at(5 * MINUTE));
        expect([...(await sweep())].sort()).toEqual(
          [estate.store.id, estate.sibling.id].sort(),
        );
        expect((await siteRow(estate.store.id)).currentMonitorStatusId).toBe(
          estate.degraded,
        );
      });

      test("a new name or color, or a write of the values a status already has, makes no site due", async () => {
        const estate: Estate = await addEstate();
        const storeDueAt: number = (
          await siteRow(estate.store.id)
        ).nextRollupDueAt.getTime();

        setClock(at(3 * MINUTE));
        await MonitorStatusService.updateOneById({
          id: new ObjectID(estate.degraded),
          data: { name: "Impaired", color: new Color("#ff8800") },
          props: { isRoot: true },
        });
        // As Terraform and the settings form send every value on a save.
        await MonitorStatusService.updateOneById({
          id: new ObjectID(estate.partialOutage),
          data: {
            name: "Partial Outage",
            priority: 3,
            isOperationalState: false,
            isOfflineState: false,
          },
          props: { isRoot: true },
        });

        expect((await siteRow(estate.store.id)).nextRollupDueAt.getTime()).toBe(
          storeDueAt,
        );

        setClock(at(5 * MINUTE));
        expect(await sweep()).toEqual([]);
        expect((await siteRow(estate.store.id)).currentMonitorStatusId).toBe(
          estate.partialOutage,
        );
      });
    });
  },
);
