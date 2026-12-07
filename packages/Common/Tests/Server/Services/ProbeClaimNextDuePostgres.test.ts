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
import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import MonitorProbeService from "../../../Server/Services/MonitorProbeService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import OpenStackCloudCheckService from "../../../Server/Services/OpenStackCloudCheckService";
import OpenStackCloudService from "../../../Server/Services/OpenStackCloudService";
import StorageArrayConnectionService from "../../../Server/Services/StorageArrayConnectionService";
import VMwareVCenterService from "../../../Server/Services/VMwareVCenterService";
import XcpNgConnectionService from "../../../Server/Services/XcpNgConnectionService";
import logger from "../../../Server/Utils/Logger";
import {
  NEXT_DUE_ROWS_READ,
  getClaimNextDueParameters,
  getClaimNextDueStatement,
} from "../../../Server/Utils/Probe/ClaimNextDue";
import VMwareProbeCollectionStore from "../../../Server/Utils/VMware/VMwareProbeCollectionStore";
import StorageArrayProbeCollectors from "../../../Types/StorageArray/Collection/StorageArrayProbeCollectors";
import { IsBillingEnabled } from "../../../Server/EnvironmentConfig";
import { SubscriptionStatusUtil } from "../../../Types/Billing/SubscriptionStatus";
import ObjectID from "../../../Types/ObjectID";
import OpenStackCollectionMethod from "../../../Types/OpenStack/OpenStackCollectionMethod";
import VMwareCollectionMethod from "../../../Types/VMware/VMwareCollectionMethod";
import XcpNgConnectionType from "../../../Types/XcpNg/XcpNgConnectionType";
import { DataSource, QueryRunner } from "typeorm";
import type { SpyInstance } from "jest-mock";

/*
 * WHEN A PROBE'S NEXT ROW COMES DUE, ON POSTGRES (OneUptime issue #12300).
 *
 * After a claim that handed out nothing, each periodic work route reads when
 * the probe's first claimable row comes due next (Utils/Probe/ClaimNextDue),
 * and the pending-work hints tell the probe to poll then. For each claim's
 * table this runs: the earliest upcoming row the claim would hand out is
 * the answer, rows the claim would not hand out are passed over, other
 * probes' rows and rows due already are not looked at, and the read stops
 * at NEXT_DUE_ROWS_READ rows, answering the last one read when none of
 * them is claimable; EXPLAIN ANALYZE shows it read through the claim's
 * (probe, due) index, stopping at the first claimable row.
 *
 * A probe's monitors too (#12311): after a claim that handed out every
 * monitor that was due, /monitor/list reads when the probe's next one comes
 * due, by the claim's own rule, and the answer tells the probe.
 *
 * Opt in with RUN_POSTGRES_PROBE_CLAIM_NEXT_DUE_TESTS=true against a
 * Postgres migrated to the current head. The tables' STRUCTURE, indexes
 * included, is cloned into a unique schema (search_path holds only that
 * schema), and dropped afterwards. Credentials come from DATABASE_USERNAME
 * / DATABASE_PASSWORD, the database from
 * PROBE_CLAIM_NEXT_DUE_TEST_DATABASE_NAME or DATABASE_NAME, the endpoint
 * from PROBE_CLAIM_NEXT_DUE_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400, Scripts/Dev/docker-compose.dev.yml).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_PROBE_CLAIM_NEXT_DUE_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = [
  "Project",
  "Probe",
  "Monitor",
  "MonitorProbe",
  "NetworkDevice",
  "VMwareVCenter",
  "XcpNgConnection",
  "StorageArrayConnection",
  "OpenStackCloud",
  "OpenStackCloudCheck",
];

const DASHES: RegExp = /-/g;

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");

function minutesFromNow(minutes: number): Date {
  return new Date(NOW.getTime() + minutes * 60 * 1000);
}

interface PlanNode {
  "Node Type": string;
  "Index Name"?: string;
  "Relation Name"?: string;
  "Actual Rows"?: number;
  "Actual Loops"?: number;
  Plans?: Array<PlanNode>;
}

function nodesOf(node: PlanNode): Array<PlanNode> {
  return [
    node,
    ...(node.Plans || []).flatMap((child: PlanNode): Array<PlanNode> => {
      return nodesOf(child);
    }),
  ];
}

describePostgres(
  "when a probe's next row comes due, after a claim found nothing, on Postgres",
  () => {
    const schema: string = `claim_next_due_${ObjectID.generate()
      .toString()
      .replace(DASHES, "")}`;
    let database: DataSource;

    const projectId: ObjectID = ObjectID.generate();
    const probeId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    const otherProbeId: ObjectID = ObjectID.generate();
    const blockedProjectId: ObjectID = ObjectID.generate();
    let count: number = 0;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["PROBE_CLAIM_NEXT_DUE_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["PROBE_CLAIM_NEXT_DUE_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["PROBE_CLAIM_NEXT_DUE_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: {
          options: `-c search_path=${schema}`,
        },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      // A fixture names only what a statement reads; ids stay NOT NULL.
      const columns: Array<{ table_name: string; column_name: string }> =
        await database.query(
          `SELECT table_name, column_name FROM information_schema.columns
           WHERE table_schema = $1 AND is_nullable = 'NO' AND column_name <> '_id'`,
          [schema],
        );

      for (const column of columns) {
        await database.query(
          `ALTER TABLE "${schema}"."${column.table_name}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
        );
      }
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation(() => {
          return undefined as never;
        });
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database as never);

      for (const table of [...TABLES].reverse()) {
        await database.query(`DELETE FROM "${schema}"."${table}"`);
      }

      await insertProject(projectId, false);
      await insertProject(otherProjectId, false);
      await insertProject(blockedProjectId, true);
      await insertProbe(probeId, projectId);
      await insertProbe(otherProbeId, otherProjectId);
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    async function insertProject(
      id: ObjectID,
      isBlocked: boolean,
    ): Promise<void> {
      await database.query(
        `INSERT INTO "${schema}"."Project" ("_id", "name", "isBlocked")
         VALUES ($1, $2, $3)`,
        [id.toString(), `Project ${id.toString()}`, isBlocked],
      );
    }

    async function insertProbe(id: ObjectID, project: ObjectID): Promise<void> {
      await database.query(
        `INSERT INTO "${schema}"."Probe" ("_id", "projectId", "name", "isGlobalProbe")
         VALUES ($1, $2, $3, false)`,
        [id.toString(), project.toString(), `Probe ${id.toString()}`],
      );
    }

    async function insertDevice(data: {
      due: Date;
      claimable?: boolean;
      probe?: ObjectID;
      project?: ObjectID;
    }): Promise<ObjectID> {
      const id: ObjectID = ObjectID.generate();

      await database.query(
        `INSERT INTO "${schema}"."NetworkDevice"
           ("_id", "projectId", "probeId", "name", "hostname", "isPollingEnabled",
            "pollingIntervalInMinutes", "nextPollAt", "monitoringMethod",
            "createdAt", "updatedAt", "version")
         VALUES ($1, $2, $3, 'edge-sw', '10.20.12.7', $4, 5, $5, 'Probe', now(), now(), 1)`,
        [
          id.toString(),
          (data.project || projectId).toString(),
          (data.probe || probeId).toString(),
          // Not claimable: polling switched off.
          data.claimable !== false,
          data.due,
        ],
      );

      return id;
    }

    async function insertVCenter(data: {
      due: Date;
      claimable?: boolean;
      probe?: ObjectID;
      project?: ObjectID;
    }): Promise<ObjectID> {
      const id: ObjectID = ObjectID.generate();
      count++;

      await database.query(
        `INSERT INTO "${schema}"."VMwareVCenter"
          ("_id", "projectId", "name", "collectionMethod", "vcenterUrl", "vcenterUsername",
           "isVCenterPasswordSet", "collectionProbeId", "nextCollectionAt",
           "createdAt", "updatedAt", "version")
         VALUES ($1, $2, $3, $4, $5, 'oneuptime@vsphere.local', true, $6, $7, now(), now(), 1)`,
        [
          id.toString(),
          (data.project || projectId).toString(),
          `vCenter ${count}`,
          // Not claimable: collected by the VMware agent.
          data.claimable === false
            ? VMwareCollectionMethod.Agent
            : VMwareCollectionMethod.Probe,
          `https://vcsa-${count}.example.com`,
          (data.probe || probeId).toString(),
          data.due,
        ],
      );

      return id;
    }

    async function insertXcpNg(data: {
      due: Date;
      claimable?: boolean;
    }): Promise<ObjectID> {
      const id: ObjectID = ObjectID.generate();
      count++;

      await database.query(
        `INSERT INTO "${schema}"."XcpNgConnection"
          ("_id", "projectId", "name", "connectionType", "address", "collectionProbeId",
           "isOpenMetricsSecretSet", "nextCollectionAt", "createdAt", "updatedAt", "version")
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), now(), 1)`,
        [
          id.toString(),
          projectId.toString(),
          `XCP-ng ${count}`,
          XcpNgConnectionType.XenOrchestra,
          `https://xo-${count}.example.com`,
          probeId.toString(),
          // Not claimable: no OpenMetrics secret saved.
          data.claimable !== false,
          data.due,
        ],
      );

      return id;
    }

    async function insertStorageArray(data: {
      due: Date;
      claimable?: boolean;
    }): Promise<ObjectID> {
      const id: ObjectID = ObjectID.generate();
      count++;

      await database.query(
        `INSERT INTO "${schema}"."StorageArrayConnection"
          ("_id", "projectId", "name", "storageSystem", "address", "username",
           "isPasswordSet", "collectionProbeId", "nextCollectionAt",
           "createdAt", "updatedAt", "version")
         VALUES ($1, $2, $3, $4, $5, 'oneuptime-monitor', $6, $7, $8, now(), now(), 1)`,
        [
          id.toString(),
          projectId.toString(),
          `Unisphere ${count}`,
          StorageArrayProbeCollectors.getStorageSystems()[0],
          `https://unisphere-${count}.example.com:8443`,
          // Not claimable: no password saved.
          data.claimable !== false,
          probeId.toString(),
          data.due,
        ],
      );

      return id;
    }

    async function insertCloud(data: {
      due: Date;
      claimable?: boolean;
      probe?: ObjectID;
    }): Promise<ObjectID> {
      const id: ObjectID = ObjectID.generate();
      count++;

      await database.query(
        `INSERT INTO "${schema}"."OpenStackCloud"
          ("_id", "projectId", "name", "collectionMethod", "authUrl", "isCredentialSet",
           "collectionProbeId", "nextCollectionAt", "createdAt", "updatedAt", "version")
         VALUES ($1, $2, $3, $4, 'https://keystone.example.com:5000', $5, $6, $7, now(), now(), 1)`,
        [
          id.toString(),
          projectId.toString(),
          `Cloud ${count}`,
          OpenStackCollectionMethod.Probe,
          // Not claimable: no credential saved.
          data.claimable !== false,
          (data.probe || probeId).toString(),
          data.due,
        ],
      );

      return id;
    }

    /*
     * A check of a cloud. `ownProbe`: the probe it names; null names none,
     * and it runs on its cloud's probe, `cloudProbe`.
     */
    async function insertCheck(data: {
      apiDue: Date;
      lifecycleDue: Date;
      isApiCheckEnabled?: boolean;
      isLifecycleCheckEnabled?: boolean;
      ownProbe: ObjectID | null;
      cloudProbe?: ObjectID;
    }): Promise<ObjectID> {
      const cloud: ObjectID = await insertCloud({
        due: minutesFromNow(600),
        probe: data.cloudProbe || probeId,
      });
      const id: ObjectID = ObjectID.generate();

      await database.query(
        `INSERT INTO "${schema}"."OpenStackCloudCheck"
          ("_id", "projectId", "openStackCloudId", "probeId",
           "isApiCheckEnabled", "nextApiCheckAt",
           "isLifecycleCheckEnabled", "nextLifecycleCheckAt",
           "isSweepPending", "createdAt", "updatedAt", "version")
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, false, now(), now(), 1)`,
        [
          id.toString(),
          projectId.toString(),
          cloud.toString(),
          data.ownProbe ? data.ownProbe.toString() : null,
          data.isApiCheckEnabled !== false,
          data.apiDue,
          data.isLifecycleCheckEnabled !== false,
          data.lifecycleDue,
        ],
      );

      return id;
    }

    /*
     * A monitor, and its row for a probe (#12311). Not claimable: the row
     * switched off or deleted, or its monitor paused or archived.
     */
    async function insertMonitorProbe(data: {
      due: Date;
      probe?: ObjectID;
      project?: ObjectID;
      isEnabled?: boolean;
      monitorPaused?: boolean;
      monitorArchived?: boolean;
      deleted?: boolean;
    }): Promise<ObjectID> {
      const monitorId: ObjectID = ObjectID.generate();
      const id: ObjectID = ObjectID.generate();
      const project: ObjectID = data.project || projectId;
      count++;

      await database.query(
        `INSERT INTO "${schema}"."Monitor"
          ("_id", "projectId", "name", "monitorType", "monitoringInterval",
           "isArchived", "disableActiveMonitoring",
           "disableActiveMonitoringBecauseOfManualIncident",
           "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
           "createdAt", "updatedAt", "version")
         VALUES ($1, $2, $3, 'Website', '*/5 * * * *', $4, $5, false, false,
           now(), now(), 1)`,
        [
          monitorId.toString(),
          project.toString(),
          `Monitor ${count}`,
          data.monitorArchived === true,
          data.monitorPaused === true,
        ],
      );

      await database.query(
        `INSERT INTO "${schema}"."MonitorProbe"
          ("_id", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt",
           "deletedAt", "createdAt", "updatedAt", "version")
         VALUES ($1, $2, $3, $4, $5, $6, $7, now(), now(), 1)`,
        [
          id.toString(),
          project.toString(),
          (data.probe || probeId).toString(),
          monitorId.toString(),
          data.isEnabled !== false,
          data.due,
          data.deleted === true ? NOW : null,
        ],
      );

      return id;
    }

    async function nextMonitorDue(
      probe: ObjectID = probeId,
    ): Promise<Date | null> {
      return await MonitorProbeService.getNextProbeDueAt({
        probeId: probe,
        after: NOW,
      });
    }

    async function nextDeviceDue(
      probe: ObjectID = probeId,
    ): Promise<Date | null> {
      return await NetworkDeviceService.getNextPollDueAt({
        probeId: probe,
        after: NOW,
      });
    }

    async function nextVCenterDue(): Promise<Date | null> {
      return await VMwareVCenterService.getNextCollectionDueAt({
        probeId,
        after: NOW,
      });
    }

    test("devices: the earliest upcoming device the claim would hand out", async () => {
      await insertDevice({ due: minutesFromNow(-3) });
      await insertDevice({ due: NOW });
      await insertDevice({ due: minutesFromNow(1), claimable: false });
      await insertDevice({
        due: minutesFromNow(2),
        probe: otherProbeId,
        project: otherProjectId,
      });
      await insertDevice({ due: minutesFromNow(3), project: blockedProjectId });
      await insertDevice({ due: minutesFromNow(7) });
      await insertDevice({ due: minutesFromNow(4) });

      expect((await nextDeviceDue())?.toISOString()).toBe(
        minutesFromNow(4).toISOString(),
      );
      expect((await nextDeviceDue(otherProbeId))?.toISOString()).toBe(
        minutesFromNow(2).toISOString(),
      );
    });

    test("devices: none when no upcoming device may be polled", async () => {
      expect(await nextDeviceDue()).toBeNull();

      await insertDevice({ due: minutesFromNow(-1) });
      await insertDevice({ due: minutesFromNow(5), claimable: false });
      await insertDevice({ due: minutesFromNow(6), project: blockedProjectId });

      expect(await nextDeviceDue()).toBeNull();
    });

    test("devices: past NEXT_DUE_ROWS_READ rows nothing may poll, the last one read is the due time, and the read goes on from there", async () => {
      const passedOver: Array<Date> = [];

      for (let i: number = 0; i < NEXT_DUE_ROWS_READ + 10; i++) {
        const due: Date = new Date(minutesFromNow(1).getTime() + i * 1000);
        passedOver.push(due);
        await insertDevice({ due, claimable: false });
      }

      const behindThem: Date = minutesFromNow(10);
      await insertDevice({ due: behindThem });

      // Every row read is one nothing may poll: the last one read is when to look again.
      const lookAgainAt: Date | null = await nextDeviceDue();
      expect(lookAgainAt?.toISOString()).toBe(
        passedOver[NEXT_DUE_ROWS_READ - 1]!.toISOString(),
      );

      // The poll then reads on, past the rows it has passed over.
      expect(
        (
          await NetworkDeviceService.getNextPollDueAt({
            probeId,
            after: lookAgainAt!,
          })
        )?.toISOString(),
      ).toBe(behindThem.toISOString());

      // One row fewer than that in front of it, and it is read at once.
      await database.query(
        `DELETE FROM "${schema}"."NetworkDevice"
         WHERE "_id" IN (SELECT "_id" FROM "${schema}"."NetworkDevice"
                         WHERE "isPollingEnabled" = false
                         ORDER BY "nextPollAt" ASC LIMIT 11)`,
      );

      expect((await nextDeviceDue())?.toISOString()).toBe(
        behindThem.toISOString(),
      );
    });

    test("monitors: the earliest upcoming monitor probe the claim would hand out (#12311)", async () => {
      // Due already, or at the poll's start: the claim saw them.
      await insertMonitorProbe({ due: minutesFromNow(-3) });
      await insertMonitorProbe({ due: NOW });
      // Not claimable: switched off, paused, archived, deleted, a blocked project's.
      await insertMonitorProbe({ due: minutesFromNow(1), isEnabled: false });
      await insertMonitorProbe({
        due: minutesFromNow(1.5),
        monitorPaused: true,
      });
      await insertMonitorProbe({
        due: minutesFromNow(2),
        monitorArchived: true,
      });
      await insertMonitorProbe({ due: minutesFromNow(2.5), deleted: true });
      await insertMonitorProbe({
        due: minutesFromNow(3),
        project: blockedProjectId,
      });
      // Another probe's.
      await insertMonitorProbe({
        due: minutesFromNow(0.5),
        probe: otherProbeId,
        project: otherProjectId,
      });
      await insertMonitorProbe({ due: minutesFromNow(10) });
      await insertMonitorProbe({ due: minutesFromNow(4) });

      expect((await nextMonitorDue())?.toISOString()).toBe(
        minutesFromNow(4).toISOString(),
      );
      expect((await nextMonitorDue(otherProbeId))?.toISOString()).toBe(
        minutesFromNow(0.5).toISOString(),
      );
    });

    test("monitors: none when no upcoming monitor probe may be handed out (#12311)", async () => {
      expect(await nextMonitorDue()).toBeNull();

      await insertMonitorProbe({ due: minutesFromNow(-1) });
      await insertMonitorProbe({ due: minutesFromNow(5), monitorPaused: true });
      await insertMonitorProbe({ due: minutesFromNow(6), isEnabled: false });
      await insertMonitorProbe({
        due: minutesFromNow(7),
        project: blockedProjectId,
      });

      expect(await nextMonitorDue()).toBeNull();
    });

    test("monitors: past NEXT_DUE_ROWS_READ paused monitors, the last one read is when to look again, and the read goes on from there (#12311)", async () => {
      const passedOver: Array<Date> = [];

      for (let i: number = 0; i < NEXT_DUE_ROWS_READ + 5; i++) {
        const due: Date = new Date(minutesFromNow(1).getTime() + i * 1000);
        passedOver.push(due);
        await insertMonitorProbe({ due, monitorPaused: true });
      }

      const behindThem: Date = minutesFromNow(30);
      await insertMonitorProbe({ due: behindThem });

      const lookAgainAt: Date | null = await nextMonitorDue();
      expect(lookAgainAt?.toISOString()).toBe(
        passedOver[NEXT_DUE_ROWS_READ - 1]!.toISOString(),
      );
      expect(
        (
          await MonitorProbeService.getNextProbeDueAt({
            probeId,
            after: lookAgainAt!,
          })
        )?.toISOString(),
      ).toBe(behindThem.toISOString());
    });

    test("monitors, EXPLAIN ANALYZE: the statement the service runs reads one row of the claim's index, and each join by primary key (#12311)", async () => {
      // 20 probes of 20 projects, 300 upcoming monitor probes each.
      const owners: Array<{ probe: ObjectID; project: ObjectID }> = [
        { probe: probeId, project: projectId },
      ];

      for (let i: number = 0; i < 19; i++) {
        const project: ObjectID = ObjectID.generate();
        const probe: ObjectID = ObjectID.generate();
        await insertProject(project, false);
        await insertProbe(probe, project);
        owners.push({ probe, project });
      }

      for (const owner of owners) {
        await database.query(
          `INSERT INTO "${schema}"."Monitor"
            ("_id", "projectId", "name", "monitorType", "monitoringInterval",
             "isArchived", "disableActiveMonitoring",
             "disableActiveMonitoringBecauseOfManualIncident",
             "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
             "createdAt", "updatedAt", "version")
           SELECT gen_random_uuid(), $1, 'seed ' || n, 'Website', '*/5 * * * *',
                  false, false, false, false, now(), now(), 1
           FROM generate_series(1, 300) AS n`,
          [owner.project.toString()],
        );
        await database.query(
          `INSERT INTO "${schema}"."MonitorProbe"
            ("_id", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt",
             "createdAt", "updatedAt", "version")
           SELECT gen_random_uuid(), m."projectId", $2, m."_id", true,
                  $3::timestamptz
                    + ((row_number() OVER (ORDER BY m."_id")) || ' seconds')::interval,
                  now(), now(), 1
           FROM "${schema}"."Monitor" m
           WHERE m."projectId" = $1`,
          [owner.project.toString(), owner.probe.toString(), minutesFromNow(1)],
        );
      }

      for (const table of TABLES) {
        await database.query(`ANALYZE "${schema}"."${table}"`);
      }

      // The statement and parameters the service's own read sends.
      const querySpy: SpyInstance<
        (
          query: string,
          parameters?: Array<any>,
          queryRunner?: QueryRunner,
        ) => Promise<unknown>
      > = jest.spyOn(database, "query");
      const nextDueAt: Date | null = await nextMonitorDue();
      expect(querySpy).toHaveBeenCalledTimes(1);
      const statement: string = querySpy.mock.calls[0]![0];
      const parameters: Array<unknown> | undefined = querySpy.mock.calls[0]![1];
      querySpy.mockRestore();

      expect(nextDueAt?.toISOString()).toBe(
        new Date(minutesFromNow(1).getTime() + 1000).toISOString(),
      );

      const plans: Array<{ "QUERY PLAN": Array<{ Plan: PlanNode }> }> =
        await database.query(
          `EXPLAIN (ANALYZE, FORMAT JSON) ${statement}`,
          parameters,
        );

      const nodes: Array<PlanNode> = nodesOf(plans[0]!["QUERY PLAN"][0]!.Plan);
      const monitorProbeScans: Array<PlanNode> = nodes.filter(
        (node: PlanNode) => {
          return node["Relation Name"] === "MonitorProbe";
        },
      );
      const claimIndex: string = (
        await database.query(
          `SELECT indexname FROM pg_indexes WHERE schemaname = $1 AND tablename = 'MonitorProbe'
           AND indexdef LIKE '%("probeId", "isEnabled", "nextPingAt", "lastPingAt")%'`,
          [schema],
        )
      )[0].indexname;

      // The judged read and the read of the NEXT_DUE_ROWS_READ-th row.
      expect(monitorProbeScans.length).toBe(2);
      for (const scan of monitorProbeScans) {
        expect(scan["Node Type"]).toBe("Index Scan");
        expect(scan["Index Name"]).toBe(claimIndex);
      }

      const ran: Array<PlanNode> = monitorProbeScans.filter(
        (node: PlanNode) => {
          return (node["Actual Loops"] || 0) > 0;
        },
      );

      /*
       * One row read, not 300: the first upcoming monitor probe is
       * claimable, and the second read never runs.
       */
      expect(ran.length).toBe(1);
      expect(ran[0]!["Actual Rows"]).toBe(1);
      expect(
        nodes.some((node: PlanNode) => {
          return node["Node Type"] === "Sort";
        }),
      ).toBe(false);

      // Its monitor read by primary key, never all 6,000 of them.
      const monitorScans: Array<PlanNode> = nodes.filter((node: PlanNode) => {
        return (
          node["Relation Name"] === "Monitor" && (node["Actual Loops"] || 0) > 0
        );
      });

      expect(monitorScans.length).toBe(1);
      expect(monitorScans[0]!["Node Type"]).not.toBe("Seq Scan");
      expect(monitorScans[0]!["Actual Rows"]).toBe(1);
    });

    test("vCenters: the earliest upcoming vCenter the claim would collect", async () => {
      await insertVCenter({ due: minutesFromNow(-1) });
      await insertVCenter({ due: minutesFromNow(1), claimable: false });
      await insertVCenter({
        due: minutesFromNow(1.5),
        probe: otherProbeId,
        project: otherProjectId,
      });
      // A vCenter of another project on this probe: the tenancy backstop.
      await insertVCenter({
        due: minutesFromNow(1.75),
        project: otherProjectId,
      });
      await insertVCenter({ due: minutesFromNow(2) });
      await insertVCenter({ due: minutesFromNow(9) });

      expect((await nextVCenterDue())?.toISOString()).toBe(
        minutesFromNow(2).toISOString(),
      );
    });

    test("XCP-ng connections and storage arrays: the earliest upcoming one the claim would collect", async () => {
      await insertXcpNg({ due: minutesFromNow(1), claimable: false });
      await insertXcpNg({ due: minutesFromNow(3) });
      await insertXcpNg({ due: minutesFromNow(-2) });

      expect(
        (
          await XcpNgConnectionService.getNextCollectionDueAt({
            probeId,
            after: NOW,
          })
        )?.toISOString(),
      ).toBe(minutesFromNow(3).toISOString());

      await insertStorageArray({ due: minutesFromNow(2), claimable: false });
      await insertStorageArray({ due: minutesFromNow(6) });

      expect(
        (
          await StorageArrayConnectionService.getNextCollectionDueAt({
            probeId,
            after: NOW,
          })
        )?.toISOString(),
      ).toBe(minutesFromNow(6).toISOString());
    });

    test("OpenStack clouds: the earliest upcoming cloud the claim would collect", async () => {
      await insertCloud({ due: minutesFromNow(1), claimable: false });
      await insertCloud({ due: minutesFromNow(4) });
      await insertCloud({ due: minutesFromNow(2), probe: otherProbeId });

      expect(
        (
          await OpenStackCloudService.getNextCollectionDueAt({
            probeId,
            after: NOW,
          })
        )?.toISOString(),
      ).toBe(minutesFromNow(4).toISOString());
    });

    test("OpenStack checks: the earliest of both kinds, of checks naming the probe and of its clouds' checks naming none", async () => {
      // Names this probe: API at +6, lifecycle off.
      await insertCheck({
        ownProbe: probeId,
        apiDue: minutesFromNow(6),
        lifecycleDue: minutesFromNow(1),
        isLifecycleCheckEnabled: false,
      });
      // Names none, of a cloud this probe collects: lifecycle at +4.
      await insertCheck({
        ownProbe: null,
        apiDue: minutesFromNow(30),
        lifecycleDue: minutesFromNow(4),
      });
      // Names none, of another probe's cloud: never this probe's.
      await insertCheck({
        ownProbe: null,
        cloudProbe: otherProbeId,
        apiDue: minutesFromNow(2),
        lifecycleDue: minutesFromNow(2),
      });
      // Names another probe, of a cloud this probe collects.
      await insertCheck({
        ownProbe: otherProbeId,
        apiDue: minutesFromNow(3),
        lifecycleDue: minutesFromNow(3),
      });

      const read: () => Promise<Date | null> =
        async (): Promise<Date | null> => {
          return await OpenStackCloudCheckService.getNextCheckDueAt({
            probeId,
            after: NOW,
          });
        };

      expect((await read())?.toISOString()).toBe(
        minutesFromNow(4).toISOString(),
      );

      await database.query(
        `UPDATE "${schema}"."OpenStackCloudCheck" SET "isLifecycleCheckEnabled" = false`,
      );

      expect((await read())?.toISOString()).toBe(
        minutesFromNow(6).toISOString(),
      );
    });

    test("EXPLAIN ANALYZE: read through the claim's index, stopping at the first claimable row", async () => {
      /*
       * 40 probes of 40 projects, 300 upcoming vCenters and devices each,
       * and the statistics read, so the planner prices each path as it is.
       */
      const owners: Array<{ probe: ObjectID; project: ObjectID }> = [
        { probe: probeId, project: projectId },
      ];

      for (let i: number = 0; i < 39; i++) {
        const project: ObjectID = ObjectID.generate();
        const probe: ObjectID = ObjectID.generate();
        await insertProject(project, false);
        await insertProbe(probe, project);
        owners.push({ probe, project });
      }

      for (const owner of owners) {
        await database.query(
          `INSERT INTO "${schema}"."VMwareVCenter"
            ("_id", "projectId", "name", "collectionMethod", "vcenterUrl", "vcenterUsername",
             "isVCenterPasswordSet", "collectionProbeId", "nextCollectionAt",
             "createdAt", "updatedAt", "version")
           SELECT gen_random_uuid(), $1, 'seed ' || n, $3, 'https://vcsa.example.com',
                  'oneuptime@vsphere.local', true, $2,
                  $4::timestamptz + (n || ' seconds')::interval, now(), now(), 1
           FROM generate_series(1, 300) AS n`,
          [
            owner.project.toString(),
            owner.probe.toString(),
            VMwareCollectionMethod.Probe,
            minutesFromNow(1),
          ],
        );
        await database.query(
          `INSERT INTO "${schema}"."NetworkDevice"
             ("_id", "projectId", "probeId", "name", "hostname", "isPollingEnabled",
              "pollingIntervalInMinutes", "nextPollAt", "monitoringMethod",
              "createdAt", "updatedAt", "version")
           SELECT gen_random_uuid(), $1, $2, 'seed ' || n, '10.20.12.7', true, 5,
                  $3::timestamptz + (n || ' seconds')::interval, 'Probe', now(), now(), 1
           FROM generate_series(1, 300) AS n`,
          [owner.project.toString(), owner.probe.toString(), minutesFromNow(1)],
        );
      }

      for (const table of TABLES) {
        await database.query(`ANALYZE "${schema}"."${table}"`);
      }

      const vcenterStatement: string = getClaimNextDueStatement({
        due: `vc."nextCollectionAt"`,
        sources: [
          {
            from: `"VMwareVCenter" vc
            INNER JOIN "Project" p ON vc."projectId" = p."_id"
            INNER JOIN "Probe" pr ON vc."collectionProbeId" = pr."_id"`,
            where: `vc."collectionProbeId" = $1`,
          },
        ],
        claimable: VMwareProbeCollectionStore.getCollectableSql({
          collectionMethodParameter: "$4",
          statusesParameter: "$5",
          isBillingEnabledParameter: "$6",
        }),
      });

      const plans: Array<{ "QUERY PLAN": Array<{ Plan: PlanNode }> }> =
        await database.query(
          `EXPLAIN (ANALYZE, FORMAT JSON) ${vcenterStatement}`,
          getClaimNextDueParameters({
            probeId,
            after: NOW,
            ruleParameters: [
              VMwareCollectionMethod.Probe,
              SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
              IsBillingEnabled,
            ],
          }),
        );

      const nodes: Array<PlanNode> = nodesOf(plans[0]!["QUERY PLAN"][0]!.Plan);
      const vcenterScans: Array<PlanNode> = nodes.filter((node: PlanNode) => {
        return node["Relation Name"] === "VMwareVCenter";
      });
      const claimIndex: string = (
        await database.query(
          `SELECT indexname FROM pg_indexes WHERE schemaname = $1 AND tablename = 'VMwareVCenter'
           AND indexdef LIKE '%("collectionProbeId", "nextCollectionAt")%'`,
          [schema],
        )
      )[0].indexname;

      // The judged read and the read of the NEXT_DUE_ROWS_READ-th row.
      expect(vcenterScans.length).toBe(2);
      for (const scan of vcenterScans) {
        expect(scan["Node Type"]).toBe("Index Scan");
        expect(scan["Index Name"]).toBe(claimIndex);
      }

      const ran: Array<PlanNode> = vcenterScans.filter((node: PlanNode) => {
        return (node["Actual Loops"] || 0) > 0;
      });

      /*
       * One row read, not 300: the first upcoming vCenter is claimable,
       * and the second read never runs.
       */
      expect(ran.length).toBe(1);
      expect(ran[0]!["Actual Rows"]).toBe(1);
      expect(
        nodes.some((node: PlanNode) => {
          return node["Node Type"] === "Sort";
        }),
      ).toBe(false);

      // The service's own read answers the first of them.
      expect((await nextVCenterDue())?.toISOString()).toBe(
        new Date(minutesFromNow(1).getTime() + 1000).toISOString(),
      );
      expect((await nextDeviceDue())?.toISOString()).toBe(
        new Date(minutesFromNow(1).getTime() + 1000).toISOString(),
      );
    });
  },
);
