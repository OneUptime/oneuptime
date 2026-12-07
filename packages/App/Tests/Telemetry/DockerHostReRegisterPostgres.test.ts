import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import OtelIngestBaseService from "../../FeatureSet/Telemetry/Services/OtelIngestBaseService";
import MetricPipelineRuleService from "../../FeatureSet/Telemetry/Services/MetricPipelineRuleService";
import Entities from "Common/Models/DatabaseModels/Index";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import DockerHostFeedService from "Common/Server/Services/DockerHostFeedService";
import DockerHostLabelRuleEngineService from "Common/Server/Services/DockerHostLabelRuleEngineService";
import DockerHostOwnerRuleEngineService from "Common/Server/Services/DockerHostOwnerRuleEngineService";
import DockerHostService from "Common/Server/Services/DockerHostService";
import DockerResourceService from "Common/Server/Services/DockerResourceService";
import LabelService from "Common/Server/Services/LabelService";
import PodmanResourceService from "Common/Server/Services/PodmanResourceService";
import ServerlessFunctionInstanceService from "Common/Server/Services/ServerlessFunctionInstanceService";
import CloudResourceInstanceService from "Common/Server/Services/CloudResourceInstanceService";
import { HostStaleCutoff } from "Common/Server/Utils/Database/HostInventorySweep";
import ResourceAiDeleteCleanup from "Common/Server/Utils/AI/ResourceAccess/ResourceAiDeleteCleanup";
import DiscoveredResourceIdCache from "Common/Server/Utils/Telemetry/DiscoveredResourceIdCache";
import logger from "Common/Server/Utils/Logger";
import ResourceHeartbeat from "Common/Server/Utils/Telemetry/ResourceHeartbeat";
import SingleFlight from "Common/Server/Utils/SingleFlight";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { DataSource } from "Common/node_modules/typeorm";
import {
  CAPTURED_CONTAINERS,
  CAPTURE_HOST_NAME,
  CapturedContainer,
  capturedResourceMetrics,
} from "../Fixtures/DockerStatsCapture";

/*
 * ISSUE #5214, END TO END THROUGH THE METRICS INGEST, ON POSTGRES.
 *
 * A self-hosted customer deleted the Docker host "test01" in the Dashboard
 * and ran its agent again: no host came back, because the ingest caches kept
 * the deleted host's id for a day - every batch's heartbeat updated nothing
 * and its containers were refused by DockerResource's foreign key (the
 * Postgres log in the issue). After a restart, the agent's first batches
 * created the host twice. Here the real docker_stats capture goes through
 * OtelMetricsIngestService.processMetricsFromQueue, with the real
 * autoDiscoverDockerHost, DockerHostService, ResourceHeartbeat and
 * DockerResource upsert against cloned DockerHost / DockerResource /
 * DockerHostLabel / Label tables (their foreign keys included); Redis is a
 * Map with GlobalCache's semantics, and ClickHouse is not reached. Pinned:
 *
 *   1. Deleted in the Dashboard while the agent runs, the host comes back on
 *      the agent's next batch - one new host, connected, with its
 *      containers, its heartbeat and its labels.
 *   2. Deleted before this fix (Redis still holds the deleted id) and the
 *      server restarted (this process's L1 empty): the next batch's
 *      containers are refused by the foreign key, the id is forgotten, and
 *      they land on a new host - with the fence held, so nothing but the
 *      refusal could tell; and with the fence open, the heartbeat tells.
 *   3. A re-installed agent's batches arriving together create one host.
 *
 * Opt in with RUN_POSTGRES_DOCKER_HOST_REREGISTER_TESTS=true against a
 * Postgres migrated to the current head - the Postgres Schema Drift
 * workflow's database right after its drift check. The tables' STRUCTURE is
 * cloned into a unique schema, dropped afterwards. Credentials from
 * DATABASE_USERNAME / DATABASE_PASSWORD, database from
 * DOCKER_HOST_REREGISTER_TEST_DATABASE_NAME or DATABASE_NAME, endpoint from
 * DOCKER_HOST_REREGISTER_TEST_DATABASE_HOST / _PORT (default localhost:5400).
 */
const describePostgres: typeof describe =
  process.env["RUN_POSTGRES_DOCKER_HOST_REREGISTER_TESTS"] === "true"
    ? describe
    : describe.skip;

const DASHES: RegExp = /-/g;

const TABLES: Array<string> = [
  "DockerHost",
  "DockerResource",
  "DockerHostLabel",
  "Label",
  /*
   * Read by every delete of an audited record: it reads the whole of each
   * row it removes, the rows it links to included (its project, who created
   * or deleted it), for the audit log's entry.
   */
  "Project",
  "User",
];

const OTHER_DISCOVERIES_RETURNING_NULL: Array<string> = [
  "autoDiscoverKubernetesCluster",
  "autoDiscoverPodmanHost",
  "autoDiscoverProxmoxCluster",
  "autoDiscoverCephCluster",
  "autoDiscoverStorageArray",
  "autoDiscoverDockerSwarmCluster",
  "autoDiscoverIoTFleet",
  "autoDiscoverVMwareVCenter",
  "autoDiscoverHost",
  "autoDiscoverServerless",
  "autoDiscoverCloudResource",
  "autoDiscoverRum",
  "autoDiscoverDatabaseServer",
];

const CONTAINER_NAMES: Array<string> = CAPTURED_CONTAINERS.map(
  (container: CapturedContainer): string => {
    return container.name;
  },
).sort();

describePostgres(
  "issue #5214: a Docker host deleted while its agent runs comes back, once",
  () => {
    const schema: string = `docker_host_reregister_${ObjectID.generate()
      .toString()
      .replace(DASHES, "")}`;
    let database: DataSource;
    let redis: Map<string, string>;
    let labelId: string;

    /* eslint-disable @typescript-eslint/no-explicit-any */
    const ingest: Record<string, any> =
      OtelMetricsIngestService as unknown as Record<string, any>;
    /* eslint-enable @typescript-eslint/no-explicit-any */

    function batch(projectId: ObjectID): TelemetryRequest {
      return {
        projectId: projectId,
        body: {
          resourceMetrics: CAPTURED_CONTAINERS.map(
            (container: CapturedContainer): JSONObject => {
              const block: JSONObject = capturedResourceMetrics(container);
              const attributes: Array<JSONObject> = (
                block["resource"] as JSONObject
              )["attributes"] as Array<JSONObject>;
              // The agent's label, which ingest promotes onto the host.
              attributes.push({
                key: "oneuptime.label.team",
                value: { stringValue: "platform" },
              });
              return block;
            },
          ),
        },
        headers: {},
      } as unknown as TelemetryRequest;
    }

    async function liveHosts(
      projectId: ObjectID,
    ): Promise<Array<{ id: string; status: string; lastSeenAt: Date | null }>> {
      return await database.query(
        `SELECT "_id"::text AS "id", "otelCollectorStatus" AS "status", "lastSeenAt"
           FROM "${schema}"."DockerHost"
          WHERE "projectId" = $1 AND "deletedAt" IS NULL`,
        [projectId.toString()],
      );
    }

    async function containersOf(hostId: string): Promise<Array<string>> {
      const rows: Array<{ name: string }> = await database.query(
        `SELECT "name" FROM "${schema}"."DockerResource"
          WHERE "dockerHostId" = $1 AND "kind" = 'Container' ORDER BY 1`,
        [hostId],
      );
      return rows.map((row: { name: string }): string => {
        return row.name;
      });
    }

    async function labelsOf(hostId: string): Promise<Array<string>> {
      const rows: Array<{ labelId: string }> = await database.query(
        `SELECT "labelId"::text AS "labelId" FROM "${schema}"."DockerHostLabel"
          WHERE "dockerHostId" = $1`,
        [hostId],
      );
      return rows.map((row: { labelId: string }): string => {
        return row.labelId;
      });
    }

    async function send(projectId: ObjectID): Promise<void> {
      await OtelMetricsIngestService.processMetricsFromQueue(batch(projectId));
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["DOCKER_HOST_REREGISTER_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["DOCKER_HOST_REREGISTER_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["DOCKER_HOST_REREGISTER_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema: schema,
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      // The foreign keys the issue's log names, as public has them.
      await database.query(
        `ALTER TABLE "${schema}"."DockerResource" ADD FOREIGN KEY ("dockerHostId") REFERENCES "${schema}"."DockerHost"("_id") ON DELETE CASCADE`,
      );
      await database.query(
        `ALTER TABLE "${schema}"."DockerHostLabel" ADD FOREIGN KEY ("dockerHostId") REFERENCES "${schema}"."DockerHost"("_id") ON DELETE CASCADE`,
      );
      await database.query(
        `ALTER TABLE "${schema}"."DockerHostLabel" ADD FOREIGN KEY ("labelId") REFERENCES "${schema}"."Label"("_id") ON DELETE CASCADE`,
      );

      labelId = ObjectID.generate().toString();
      await database.query(
        `INSERT INTO "${schema}"."Label" ("_id", "version", "projectId", "name", "slug", "color")
         VALUES ($1, 1, $2, 'team:platform', $3, '#000000')`,
        [
          labelId,
          ObjectID.generate().toString(),
          `team-platform-${ObjectID.generate().toString()}`,
        ],
      );
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(() => {
      redis = new Map<string, string>();

      OtelIngestBaseService.clearInProcessMemos();
      SingleFlight.clear();
      ResourceHeartbeat.clearRecentHeartbeatMemo();

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database as never);

      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation(() => {
          return undefined as never;
        });
      }

      // Redis, with GlobalCache's semantics.
      jest
        .spyOn(GlobalCache, "getString")
        .mockImplementation(async (ns: string, key: string) => {
          return redis.get(`${ns}:${key}`) ?? null;
        });
      jest
        .spyOn(GlobalCache, "setString")
        .mockImplementation(async (ns: string, key: string, value: string) => {
          redis.set(`${ns}:${key}`, value);
        });
      jest
        .spyOn(GlobalCache, "deleteKey")
        .mockImplementation(async (ns: string, key: string) => {
          redis.delete(`${ns}:${key}`);
        });
      jest
        .spyOn(GlobalCache, "deleteKeyIfValue")
        .mockImplementation(async (ns: string, key: string, value: string) => {
          if (redis.get(`${ns}:${key}`) !== value) {
            return false;
          }
          redis.delete(`${ns}:${key}`);
          return true;
        });
      jest
        .spyOn(GlobalCache, "setStringIfNotExists")
        .mockImplementation(async (ns: string, key: string, value: string) => {
          if (redis.has(`${ns}:${key}`)) {
            return false;
          }
          redis.set(`${ns}:${key}`, value);
          return true;
        });
      jest
        .spyOn(GlobalCache, "setStringIfChanged")
        .mockImplementation(async (ns: string, key: string, value: string) => {
          if (redis.get(`${ns}:${key}`) === value) {
            return false;
          }
          redis.set(`${ns}:${key}`, value);
          return true;
        });

      // Everything a batch touches besides the Docker host's own path.
      jest.spyOn(ingest, "runBatchHostEnrichment").mockResolvedValue(undefined);
      jest.spyOn(ingest, "submitMetricsBuffer").mockResolvedValue(undefined);
      for (const method of OTHER_DISCOVERIES_RETURNING_NULL) {
        jest.spyOn(ingest, method).mockResolvedValue(null);
      }
      jest.spyOn(ingest, "resolveTelemetryResource").mockResolvedValue({
        serviceName: CAPTURE_HOST_NAME,
        primaryEntityId: ObjectID.generate(),
        primaryEntityType: ServiceType.DockerHost,
        dataRententionInDays: 15,
        serviceRetentionConfig: null,
        serviceRetentionInDays: null,
        projectRetentionConfig: null,
        projectRetentionInDays: 15,
      });
      jest
        .spyOn(MetricPipelineRuleService, "loadRules")
        .mockResolvedValue({ projectRules: [], rulesByServiceId: new Map() });
      jest
        .spyOn(TelemetryUtil, "indexMetricNameServiceNameMap")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(LabelService, "findOrCreateLabelsByNames")
        .mockImplementation(async () => {
          return [new ObjectID(labelId)];
        });

      // What creating and deleting a host sets off elsewhere.
      jest
        .spyOn(DockerHostService, "onTriggerWorkflow")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DockerHostService, "onTriggerRealtime" as never)
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DockerHostLabelRuleEngineService, "applyRulesToDockerHost")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DockerHostOwnerRuleEngineService, "applyRulesToDockerHost")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DockerHostFeedService, "createDockerHostFeedItem")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(ResourceAiDeleteCleanup, "beforeDelete")
        .mockResolvedValue(null as never);
      jest
        .spyOn(ResourceAiDeleteCleanup, "afterDelete")
        .mockResolvedValue(undefined as never);
    });

    afterEach(() => {
      jest.restoreAllMocks();
      OtelIngestBaseService.clearInProcessMemos();
    });

    test("first contact: one host, connected, with its containers and its label", async () => {
      const projectId: ObjectID = ObjectID.generate();

      await send(projectId);

      const hosts: Array<{ id: string; status: string }> =
        await liveHosts(projectId);
      expect(hosts).toHaveLength(1);
      expect(hosts[0]!.status).toBe("connected");
      expect(await containersOf(hosts[0]!.id)).toEqual(CONTAINER_NAMES);
      expect(await labelsOf(hosts[0]!.id)).toEqual([labelId]);
    });

    test("deleted in the Dashboard while the agent runs, it comes back on the next batch - with its heartbeat, containers and label", async () => {
      const projectId: ObjectID = ObjectID.generate();

      await send(projectId);
      const [first] = await liveHosts(projectId);

      // The Dashboard's delete of the host, through the service.
      await DockerHostService.deleteOneById({
        id: new ObjectID(first!.id),
        props: { isRoot: true },
      });
      expect(await liveHosts(projectId)).toHaveLength(0);
      // Its containers went with it (ON DELETE CASCADE).
      expect(await containersOf(first!.id)).toEqual([]);

      // The heartbeat window of the deleted host has run out.
      redis.delete(`docker-host-last-seen:${first!.id}`);

      await send(projectId);

      const hosts: Array<{
        id: string;
        status: string;
        lastSeenAt: Date | null;
      }> = await liveHosts(projectId);
      expect(hosts).toHaveLength(1);
      expect(hosts[0]!.id).not.toBe(first!.id);
      expect(hosts[0]!.status).toBe("connected");
      expect(hosts[0]!.lastSeenAt).not.toBeNull();
      expect(await containersOf(hosts[0]!.id)).toEqual(CONTAINER_NAMES);
      expect(await labelsOf(hosts[0]!.id)).toEqual([labelId]);

      // The cache now names the new host.
      expect(
        redis.get(
          `docker-host-id:${DiscoveredResourceIdCache.keyFor(
            projectId,
            CAPTURE_HOST_NAME,
          )}`,
        ),
      ).toBe(hosts[0]!.id);

      // And later batches keep writing to it.
      await send(projectId);
      expect(await liveHosts(projectId)).toHaveLength(1);
      expect((await liveHosts(projectId))[0]!.id).toBe(hosts[0]!.id);
    });

    test("deleted before this fix and the server restarted (Redis kept the id), with the fence held: the refused containers resolve the host again", async () => {
      const projectId: ObjectID = ObjectID.generate();

      await send(projectId);
      const [first] = await liveHosts(projectId);

      // A delete nothing told the caches about.
      await database.query(
        `DELETE FROM "${schema}"."DockerHost" WHERE "_id" = $1`,
        [first!.id],
      );

      // A restart: this process's memos are empty, Redis is not.
      OtelIngestBaseService.clearInProcessMemos();
      ResourceHeartbeat.clearRecentHeartbeatMemo();
      expect(
        redis.get(
          `docker-host-id:${DiscoveredResourceIdCache.keyFor(
            projectId,
            CAPTURE_HOST_NAME,
          )}`,
        ),
      ).toBe(first!.id);
      // The deleted id's maintenance fence is held - only the refusal can tell.
      expect(redis.has(`otel-maintenance-fence:docker-host:${first!.id}`)).toBe(
        true,
      );

      await send(projectId);

      const hosts: Array<{ id: string; status: string }> =
        await liveHosts(projectId);
      expect(hosts).toHaveLength(1);
      expect(hosts[0]!.id).not.toBe(first!.id);
      expect(hosts[0]!.status).toBe("connected");
      expect(await containersOf(hosts[0]!.id)).toEqual(CONTAINER_NAMES);
      expect(
        redis.get(
          `docker-host-id:${DiscoveredResourceIdCache.keyFor(
            projectId,
            CAPTURE_HOST_NAME,
          )}`,
        ),
      ).toBe(hosts[0]!.id);

      // The next batch writes the heartbeat and the label to the new host.
      await send(projectId);
      expect(await labelsOf(hosts[0]!.id)).toEqual([labelId]);
    });

    test("the same, with the fence open: the heartbeat finds the row gone first", async () => {
      const projectId: ObjectID = ObjectID.generate();

      await send(projectId);
      const [first] = await liveHosts(projectId);

      await database.query(
        `DELETE FROM "${schema}"."DockerHost" WHERE "_id" = $1`,
        [first!.id],
      );

      OtelIngestBaseService.clearInProcessMemos();
      ResourceHeartbeat.clearRecentHeartbeatMemo();
      redis.delete(`otel-maintenance-fence:docker-host:${first!.id}`);
      redis.delete(`docker-host-last-seen:${first!.id}`);

      await send(projectId);

      const hosts: Array<{ id: string }> = await liveHosts(projectId);
      expect(hosts).toHaveLength(1);
      expect(hosts[0]!.id).not.toBe(first!.id);
      expect(await containersOf(hosts[0]!.id)).toEqual(CONTAINER_NAMES);
      expect(await labelsOf(hosts[0]!.id)).toEqual([labelId]);
    });

    test("a re-installed agent's batches arriving together create one host", async () => {
      const projectId: ObjectID = ObjectID.generate();

      await Promise.all(
        Array.from({ length: 6 }, () => {
          return send(projectId);
        }),
      );

      const hosts: Array<{ id: string }> = await liveHosts(projectId);
      expect(hosts).toHaveLength(1);
      expect(await containersOf(hosts[0]!.id)).toEqual(CONTAINER_NAMES);
    });

    test("batches from separate workers (each with an empty L1) arriving together create one host", async () => {
      const projectId: ObjectID = ObjectID.generate();

      /*
       * A worker of its own per batch: no shared L1, no shared SingleFlight
       * - only Postgres's unique index between them.
       */
      const sends: Array<Promise<void>> = [];
      for (let worker: number = 0; worker < 6; worker++) {
        OtelIngestBaseService.clearInProcessMemos();
        SingleFlight.clear();
        sends.push(send(projectId));
      }
      await Promise.all(sends);

      const hosts: Array<{ id: string }> = await liveHosts(projectId);
      expect(hosts).toHaveLength(1);
      expect(await containersOf(hosts[0]!.id)).toEqual(CONTAINER_NAMES);
    });
  },
);

/*
 * ISSUE #12362: THE STALE-CLEANUP WORKERS' PAGE STATEMENTS, ON POSTGRES.
 *
 * Docker:CleanupStaleResources and Podman:CleanupStaleResources sweep a
 * page of up to 10,000 connected hosts with one DELETE and one UPDATE
 * (HostInventorySweep), and Serverless:CleanupStaleResources and
 * Cloud:CleanupStaleResources prune a page of functions or environments
 * with one DELETE. Here they run through the services the workers call,
 * against cloned DockerHost / DockerResource / PodmanHost / PodmanResource
 * / ServerlessFunctionInstance / CloudResourceInstance tables. Pinned:
 *
 *   1. Each host loses only its own rows last seen before its own cutoff.
 *      A row seen at the cutoff stays, and a host outside the page keeps
 *      all of its rows. The rows are counted per host, for the warning.
 *   2. The counts are a host's live containers by state in its own
 *      project, as getContainerCountsForHost counts them for one host. A
 *      host with none left counts zero.
 *   3. A host whose counts did not move is not written: same row version,
 *      same updatedAt. A host whose counts moved gets a new version and a
 *      new updatedAt, as the ORM's update gave it.
 *   4. A page of 10,000 hosts is one statement for each.
 *   5. Podman's statements do the same on Podman's tables.
 *   6. Each function, and each cloud environment, loses only its own
 *      instances last seen before its own cutoff.
 *
 * Same opt-in and database as the test above.
 */
describePostgres(
  "issue #12362: one statement sweeps a page of hosts, serverless functions or cloud environments",
  () => {
    const schema: string = `host_inventory_sweep_${ObjectID.generate()
      .toString()
      .replace(DASHES, "")}`;
    let database: DataSource;

    const SWEEP_TABLES: Array<string> = [
      "DockerHost",
      "DockerResource",
      "PodmanHost",
      "PodmanResource",
      "ServerlessFunctionInstance",
      "CloudResourceInstance",
    ];

    const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
    const LONG_AGO: string = "2026-01-01T00:00:00.000Z";

    type HostTable = "DockerHost" | "PodmanHost";

    interface Pillar {
      hostTable: HostTable;
      resourceTable: "DockerResource" | "PodmanResource";
      hostColumn: "dockerHostId" | "podmanHostId";
    }

    const DOCKER: Pillar = {
      hostTable: "DockerHost",
      resourceTable: "DockerResource",
      hostColumn: "dockerHostId",
    };

    const PODMAN: Pillar = {
      hostTable: "PodmanHost",
      resourceTable: "PodmanResource",
      hostColumn: "podmanHostId",
    };

    interface Counts {
      running: number;
      stopped: number;
      paused: number;
    }

    interface HostRow extends Counts {
      version: number;
      xmin: string;
      updatedAt: Date;
    }

    interface ResourceRow {
      name: string;
      lastSeenAt: Date;
      kind?: string | undefined;
      state?: string | undefined;
      deletedAt?: Date | undefined;
    }

    function minutesBefore(minutes: number): Date {
      return new Date(NOW.getTime() - minutes * 60 * 1000);
    }

    async function insertHost(
      pillar: Pillar,
      projectId: ObjectID,
      counts: Counts = { running: 0, stopped: 0, paused: 0 },
    ): Promise<ObjectID> {
      const id: ObjectID = ObjectID.generate();
      await database.query(
        `INSERT INTO "${schema}"."${pillar.hostTable}"
           ("_id", "version", "projectId", "name", "slug", "hostIdentifier",
            "containersRunning", "containersStopped", "containersPaused", "updatedAt")
         VALUES ($1, 1, $2, $3, $3, $3, $4, $5, $6, $7)`,
        [
          id.toString(),
          projectId.toString(),
          `host-${id.toString()}`,
          counts.running,
          counts.stopped,
          counts.paused,
          LONG_AGO,
        ],
      );
      return id;
    }

    async function insertResources(
      pillar: Pillar,
      projectId: ObjectID,
      hostId: ObjectID,
      rows: Array<ResourceRow>,
    ): Promise<void> {
      for (const row of rows) {
        await database.query(
          `INSERT INTO "${schema}"."${pillar.resourceTable}"
             ("version", "projectId", "${pillar.hostColumn}", "kind", "name", "state", "lastSeenAt", "deletedAt")
           VALUES (1, $1, $2, $3, $4, $5, $6, $7)`,
          [
            projectId.toString(),
            hostId.toString(),
            row.kind || "Container",
            row.name,
            row.state || null,
            row.lastSeenAt,
            row.deletedAt || null,
          ],
        );
      }
    }

    async function insertStaleContainers(
      pillar: Pillar,
      projectId: ObjectID,
      hostId: ObjectID,
      count: number,
    ): Promise<void> {
      await database.query(
        `INSERT INTO "${schema}"."${pillar.resourceTable}"
           ("version", "projectId", "${pillar.hostColumn}", "kind", "name", "lastSeenAt")
         SELECT 1, $1, $2, 'Container', 'stale-' || n, $3
         FROM generate_series(1, $4::integer) AS n`,
        [projectId.toString(), hostId.toString(), minutesBefore(60), count],
      );
    }

    async function namesOf(
      pillar: Pillar,
      hostId: ObjectID,
    ): Promise<Array<string>> {
      const rows: Array<{ name: string }> = await database.query(
        `SELECT "name" FROM "${schema}"."${pillar.resourceTable}"
          WHERE "${pillar.hostColumn}" = $1 ORDER BY 1`,
        [hostId.toString()],
      );
      return rows.map((row: { name: string }): string => {
        return row.name;
      });
    }

    async function hostRow(pillar: Pillar, hostId: ObjectID): Promise<HostRow> {
      const rows: Array<HostRow> = await database.query(
        `SELECT "containersRunning" AS "running", "containersStopped" AS "stopped",
                "containersPaused" AS "paused", "version", xmin::text AS "xmin", "updatedAt"
           FROM "${schema}"."${pillar.hostTable}" WHERE "_id" = $1`,
        [hostId.toString()],
      );
      return rows[0]!;
    }

    function countsOf(row: HostRow): Counts {
      return { running: row.running, stopped: row.stopped, paused: row.paused };
    }

    interface InstanceTable {
      table: "ServerlessFunctionInstance" | "CloudResourceInstance";
      parentColumn: "serverlessFunctionId" | "cloudResourceId";
    }

    const SERVERLESS_INSTANCES: InstanceTable = {
      table: "ServerlessFunctionInstance",
      parentColumn: "serverlessFunctionId",
    };

    const CLOUD_INSTANCES: InstanceTable = {
      table: "CloudResourceInstance",
      parentColumn: "cloudResourceId",
    };

    async function insertInstances(
      instanceTable: InstanceTable,
      projectId: ObjectID,
      instances: Array<[ObjectID, string, Date]>,
    ): Promise<void> {
      for (const [parentId, instanceName, lastSeenAt] of instances) {
        await database.query(
          `INSERT INTO "${schema}"."${instanceTable.table}"
             ("version", "projectId", "${instanceTable.parentColumn}", "instanceName", "lastSeenAt")
           VALUES (1, $1, $2, $3, $4)`,
          [projectId.toString(), parentId.toString(), instanceName, lastSeenAt],
        );
      }
    }

    async function instancesOf(
      instanceTable: InstanceTable,
      parentId: ObjectID,
    ): Promise<Array<string>> {
      const rows: Array<{ instanceName: string }> = await database.query(
        `SELECT "instanceName" FROM "${schema}"."${instanceTable.table}"
          WHERE "${instanceTable.parentColumn}" = $1 ORDER BY 1`,
        [parentId.toString()],
      );
      return rows.map((row: { instanceName: string }): string => {
        return row.instanceName;
      });
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["DOCKER_HOST_REREGISTER_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["DOCKER_HOST_REREGISTER_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["DOCKER_HOST_REREGISTER_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema: schema,
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of SWEEP_TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(() => {
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database as never);

      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation(() => {
          return undefined as never;
        });
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("each host loses only its own rows last seen before its own cutoff, and a host outside the page keeps all of its rows", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const hostA: ObjectID = await insertHost(DOCKER, projectId);
      const hostB: ObjectID = await insertHost(DOCKER, projectId);
      const outside: ObjectID = await insertHost(DOCKER, projectId);
      const cutoffA: Date = minutesBefore(15);
      // B was last seen earlier, so its cutoff is earlier too.
      const cutoffB: Date = minutesBefore(40);

      await insertResources(DOCKER, projectId, hostA, [
        { name: "a-fresh", lastSeenAt: minutesBefore(1) },
        { name: "a-at-cutoff", lastSeenAt: cutoffA },
        { name: "a-stale", lastSeenAt: minutesBefore(16) },
        { name: "a-stale-image", kind: "Image", lastSeenAt: minutesBefore(30) },
      ]);
      await insertResources(DOCKER, projectId, hostB, [
        // Stale by A's cutoff, but not by B's own.
        { name: "b-before-a-cutoff", lastSeenAt: minutesBefore(30) },
        { name: "b-stale", lastSeenAt: minutesBefore(41) },
      ]);
      await insertResources(DOCKER, projectId, outside, [
        { name: "outside-ancient", lastSeenAt: minutesBefore(600) },
      ]);

      const deleted: number = await DockerResourceService.deleteStaleForHosts([
        { hostId: hostA, olderThan: cutoffA },
        { hostId: hostB, olderThan: cutoffB },
      ]);

      expect(deleted).toBe(3);
      expect(await namesOf(DOCKER, hostA)).toEqual(["a-at-cutoff", "a-fresh"]);
      expect(await namesOf(DOCKER, hostB)).toEqual(["b-before-a-cutoff"]);
      expect(await namesOf(DOCKER, outside)).toEqual(["outside-ancient"]);
      expect(logger.warn).not.toHaveBeenCalled();
    });

    test("only a host that lost more than 100 rows is warned about", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const hundred: ObjectID = await insertHost(DOCKER, projectId);
      const hundredAndOne: ObjectID = await insertHost(DOCKER, projectId);
      await insertStaleContainers(DOCKER, projectId, hundred, 100);
      await insertStaleContainers(DOCKER, projectId, hundredAndOne, 101);

      const deleted: number = await DockerResourceService.deleteStaleForHosts([
        { hostId: hundred, olderThan: minutesBefore(15) },
        { hostId: hundredAndOne, olderThan: minutesBefore(15) },
      ]);

      expect(deleted).toBe(201);
      expect(await namesOf(DOCKER, hundred)).toEqual([]);
      expect(await namesOf(DOCKER, hundredAndOne)).toEqual([]);
      expect(logger.warn).toHaveBeenCalledTimes(1);
      expect(logger.warn).toHaveBeenCalledWith(
        expect.stringContaining(
          `deleted 101 stale rows for host ${hundredAndOne.toString()}`,
        ),
      );
    });

    test("the counts are each host's live containers by state in its own project, and a host with none left counts zero", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const busy: ObjectID = await insertHost(DOCKER, projectId);
      const emptied: ObjectID = await insertHost(DOCKER, projectId, {
        running: 5,
        stopped: 2,
        paused: 1,
      });
      const outside: ObjectID = await insertHost(DOCKER, projectId, {
        running: 9,
        stopped: 9,
        paused: 9,
      });

      await insertResources(DOCKER, projectId, busy, [
        { name: "web", state: "running", lastSeenAt: NOW },
        { name: "worker", state: "Running", lastSeenAt: NOW },
        { name: "migrate", state: "exited", lastSeenAt: NOW },
        { name: "crashed", state: "dead", lastSeenAt: NOW },
        { name: "new", state: "created", lastSeenAt: NOW },
        { name: "held", state: "paused", lastSeenAt: NOW },
        // In no count, as getContainerCountsForHost has it.
        { name: "flapping", state: "restarting", lastSeenAt: NOW },
        // Not counted: not a container, and a removed container.
        {
          name: "nginx:latest",
          kind: "Image",
          state: "running",
          lastSeenAt: NOW,
        },
        { name: "removed", state: "running", lastSeenAt: NOW, deletedAt: NOW },
      ]);
      // Another project's row on the same host id is not counted either.
      await insertResources(DOCKER, ObjectID.generate(), busy, [
        { name: "foreign", state: "running", lastSeenAt: NOW },
      ]);

      const written: number =
        await DockerResourceService.refreshContainerCountsForHosts([
          busy,
          emptied,
        ]);

      expect(written).toBe(2);
      expect(countsOf(await hostRow(DOCKER, busy))).toEqual({
        running: 2,
        stopped: 3,
        paused: 1,
      });
      // The per-host read the worker used before counts the same.
      expect(
        await DockerResourceService.getContainerCountsForHost({
          projectId: projectId,
          dockerHostId: busy,
        }),
      ).toEqual({
        containersRunning: 2,
        containersStopped: 3,
        containersPaused: 1,
      });
      expect(countsOf(await hostRow(DOCKER, emptied))).toEqual({
        running: 0,
        stopped: 0,
        paused: 0,
      });
      expect(countsOf(await hostRow(DOCKER, outside))).toEqual({
        running: 9,
        stopped: 9,
        paused: 9,
      });
    });

    test("a host whose counts did not move is not written, and one whose counts moved gets a new version and updatedAt", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const steady: ObjectID = await insertHost(DOCKER, projectId, {
        running: 1,
        stopped: 0,
        paused: 0,
      });
      const moved: ObjectID = await insertHost(DOCKER, projectId);
      await insertResources(DOCKER, projectId, steady, [
        { name: "web", state: "running", lastSeenAt: NOW },
      ]);
      await insertResources(DOCKER, projectId, moved, [
        { name: "web", state: "running", lastSeenAt: NOW },
      ]);
      const steadyBefore: HostRow = await hostRow(DOCKER, steady);
      const movedBefore: HostRow = await hostRow(DOCKER, moved);

      expect(
        await DockerResourceService.refreshContainerCountsForHosts([
          steady,
          moved,
        ]),
      ).toBe(1);

      const steadyAfter: HostRow = await hostRow(DOCKER, steady);
      expect(steadyAfter.xmin).toBe(steadyBefore.xmin);
      expect(steadyAfter.version).toBe(1);
      expect(new Date(steadyAfter.updatedAt).toISOString()).toBe(LONG_AGO);

      const movedAfter: HostRow = await hostRow(DOCKER, moved);
      expect(countsOf(movedAfter)).toEqual({
        running: 1,
        stopped: 0,
        paused: 0,
      });
      expect(movedAfter.xmin).not.toBe(movedBefore.xmin);
      expect(movedAfter.version).toBe(2);
      expect(new Date(movedAfter.updatedAt).getTime()).toBeGreaterThan(
        new Date(LONG_AGO).getTime(),
      );

      // The next tick, with nothing changed, writes nothing.
      expect(
        await DockerResourceService.refreshContainerCountsForHosts([
          steady,
          moved,
        ]),
      ).toBe(0);
      expect((await hostRow(DOCKER, moved)).xmin).toBe(movedAfter.xmin);
    });

    test("a page of 10,000 hosts is one DELETE and one UPDATE", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const host: ObjectID = await insertHost(DOCKER, projectId);
      await insertResources(DOCKER, projectId, host, [
        { name: "live", state: "running", lastSeenAt: NOW },
        { name: "gone", state: "exited", lastSeenAt: minutesBefore(60) },
      ]);
      const page: Array<HostStaleCutoff> = Array.from(
        { length: 9999 },
        (): HostStaleCutoff => {
          return { hostId: ObjectID.generate(), olderThan: minutesBefore(15) };
        },
      );
      page.splice(5000, 0, { hostId: host, olderThan: minutesBefore(15) });
      const query: jest.SpyInstance = jest.spyOn(database.manager, "query");

      expect(await DockerResourceService.deleteStaleForHosts(page)).toBe(1);
      expect(
        await DockerResourceService.refreshContainerCountsForHosts(
          page.map((cutoff: HostStaleCutoff): ObjectID => {
            return cutoff.hostId;
          }),
        ),
      ).toBe(1);

      expect(query).toHaveBeenCalledTimes(2);
      expect(await namesOf(DOCKER, host)).toEqual(["live"]);
      expect(countsOf(await hostRow(DOCKER, host))).toEqual({
        running: 1,
        stopped: 0,
        paused: 0,
      });
    });

    test("Podman's sweep and counts do the same on Podman's tables", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const host: ObjectID = await insertHost(PODMAN, projectId, {
        running: 3,
        stopped: 3,
        paused: 3,
      });
      const outside: ObjectID = await insertHost(PODMAN, projectId);
      await insertResources(PODMAN, projectId, host, [
        { name: "web", state: "running", lastSeenAt: NOW },
        { name: "db", state: "paused", lastSeenAt: NOW },
        { name: "old", state: "exited", lastSeenAt: minutesBefore(20) },
      ]);
      await insertResources(PODMAN, projectId, outside, [
        { name: "outside-old", state: "exited", lastSeenAt: minutesBefore(20) },
      ]);

      expect(
        await PodmanResourceService.deleteStaleForHosts([
          { hostId: host, olderThan: minutesBefore(15) },
        ]),
      ).toBe(1);
      expect(
        await PodmanResourceService.refreshContainerCountsForHosts([host]),
      ).toBe(1);

      expect(await namesOf(PODMAN, host)).toEqual(["db", "web"]);
      expect(await namesOf(PODMAN, outside)).toEqual(["outside-old"]);
      expect(countsOf(await hostRow(PODMAN, host))).toEqual({
        running: 1,
        stopped: 0,
        paused: 1,
      });
    });

    test("each serverless function loses only its own instances last seen before its own cutoff", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const functionA: ObjectID = ObjectID.generate();
      const functionB: ObjectID = ObjectID.generate();
      const outside: ObjectID = ObjectID.generate();
      const cutoffA: Date = minutesBefore(15);
      const cutoffB: Date = minutesBefore(40);
      await insertInstances(SERVERLESS_INSTANCES, projectId, [
        [functionA, "a-warm", minutesBefore(1)],
        [functionA, "a-at-cutoff", cutoffA],
        [functionA, "a-recycled", minutesBefore(16)],
        // Stale by A's cutoff, but not by B's own.
        [functionB, "b-idle", minutesBefore(30)],
        [functionB, "b-recycled", minutesBefore(41)],
        [outside, "outside-ancient", minutesBefore(600)],
      ]);

      const deleted: number =
        await ServerlessFunctionInstanceService.deleteStaleForFunctions([
          { serverlessFunctionId: functionA, olderThan: cutoffA },
          { serverlessFunctionId: functionB, olderThan: cutoffB },
        ]);

      expect(deleted).toBe(2);
      expect(await instancesOf(SERVERLESS_INSTANCES, functionA)).toEqual([
        "a-at-cutoff",
        "a-warm",
      ]);
      expect(await instancesOf(SERVERLESS_INSTANCES, functionB)).toEqual([
        "b-idle",
      ]);
      expect(await instancesOf(SERVERLESS_INSTANCES, outside)).toEqual([
        "outside-ancient",
      ]);
    });

    test("each cloud environment loses only its own instances last seen before its own cutoff", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const environmentA: ObjectID = ObjectID.generate();
      const environmentB: ObjectID = ObjectID.generate();
      const outside: ObjectID = ObjectID.generate();
      const cutoffA: Date = minutesBefore(15);
      const cutoffB: Date = minutesBefore(40);
      await insertInstances(CLOUD_INSTANCES, projectId, [
        [environmentA, "a-task-running", minutesBefore(1)],
        [environmentA, "a-task-at-cutoff", cutoffA],
        [environmentA, "a-task-stopped", minutesBefore(16)],
        // Stale by A's cutoff, but not by B's own.
        [environmentB, "b-task-quiet", minutesBefore(30)],
        [environmentB, "b-task-stopped", minutesBefore(41)],
        [outside, "outside-ancient", minutesBefore(600)],
      ]);

      const deleted: number =
        await CloudResourceInstanceService.deleteStaleForResources([
          { cloudResourceId: environmentA, olderThan: cutoffA },
          { cloudResourceId: environmentB, olderThan: cutoffB },
        ]);

      expect(deleted).toBe(2);
      expect(await instancesOf(CLOUD_INSTANCES, environmentA)).toEqual([
        "a-task-at-cutoff",
        "a-task-running",
      ]);
      expect(await instancesOf(CLOUD_INSTANCES, environmentB)).toEqual([
        "b-task-quiet",
      ]);
      expect(await instancesOf(CLOUD_INSTANCES, outside)).toEqual([
        "outside-ancient",
      ]);
    });
  },
);
