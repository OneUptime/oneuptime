/*
 * PasswordHash has a known, pre-existing TS5.9 compile failure under
 * ts-jest (Buffer vs BinaryLike) that breaks every suite whose import
 * graph reaches it. Nothing here touches password hashing; stub the module
 * before the service import graph drags it into compilation.
 */
jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: class PasswordHashStub {},
  };
});

import OtelLogsIngestService from "../../FeatureSet/Telemetry/Services/OtelLogsIngestService";
import LogDropFilterService from "../../FeatureSet/Telemetry/Services/LogDropFilterService";
import LogScrubRuleService from "../../FeatureSet/Telemetry/Services/LogScrubRuleService";
import LogPipelineService from "../../FeatureSet/Telemetry/Services/LogPipelineService";
import Entities from "Common/Models/DatabaseModels/Index";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import KubernetesResourceService from "Common/Server/Services/KubernetesResourceService";
import { ParsedKubernetesResource } from "Common/Types/Kubernetes/KubernetesInventoryExtractor";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import {
  PlainValue,
  toOtlpAnyValue,
} from "Common/Tests/Helpers/KubernetesEventRecords";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import { DataSource } from "Common/node_modules/typeorm";

/*
 * WHAT A KUBERNETES AGENT'S PULLS WRITE, END TO END ON POSTGRES (#12488).
 *
 * The agent's k8sobjects records go through the real logs ingest - the
 * OTLP walk, the inventory extractor, KubernetesInventoryBatch - into
 * copies of the migrated KubernetesCluster, KubernetesResource and
 * KubernetesContainer tables, on a clock stood in for, five minutes a
 * pull. Only what has nothing to do with the inventory is stood in for:
 * ClickHouse (the Log rows are counted where they would be written), the
 * cluster's discovery and the batch's service.
 *
 *   - a steady cluster's pulls keep a Log row for each of its objects
 *     about once an hour, not every five minutes: more than 90% fewer;
 *   - its verdicts still turn on time: a pod pending for five minutes is
 *     Warning on the pull that sees it so, a container OOMKilled an hour
 *     ago no longer is;
 *   - an agent that pulls everything (every chart released so far) has
 *     the inventory, pull by pull, it had before #12488;
 *   - a watched kind's row, sent with its hourly refresh interval,
 *     outlives the stale sweep three hours, and its DELETED record
 *     removes it.
 *
 * Opt in with RUN_POSTGRES_KUBERNETES_OBJECTS_INGEST_TESTS=true against a
 * Postgres migrated to the current head (the Postgres Schema Drift
 * workflow's database right after its drift check). Credentials from
 * DATABASE_USERNAME / DATABASE_PASSWORD, database from
 * KUBERNETES_OBJECTS_INGEST_TEST_DATABASE_NAME or DATABASE_NAME, endpoint
 * from KUBERNETES_OBJECTS_INGEST_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400). The tables' structure is cloned into a unique schema,
 * dropped afterwards.
 */
// describe.skip's type is the one both branches share.
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_KUBERNETES_OBJECTS_INGEST_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = [
  "KubernetesCluster",
  "KubernetesResource",
  "KubernetesContainer",
];

// Columns every row the services write fills; every other NOT NULL is relaxed.
const KEPT_NOT_NULL: Array<string> = [
  "_id",
  "createdAt",
  "updatedAt",
  "version",
  "projectId",
];

const AUTO_DISCOVERY_RETURNING_NULL: Array<string> = [
  "autoDiscoverDockerHost",
  "autoDiscoverPodmanHost",
  "autoDiscoverProxmoxCluster",
  "autoDiscoverVMwareVCenter",
  "autoDiscoverCephCluster",
  "autoDiscoverStorageArray",
  "autoDiscoverDockerSwarmCluster",
  "autoDiscoverHost",
  "autoDiscoverServerless",
  "autoDiscoverCloudResource",
  "autoDiscoverRum",
  "autoDiscoverDatabaseServer",
];

const PROJECT_ID: ObjectID = ObjectID.generate();
// The cluster ingest writes as it does now.
const CLUSTER_ID: ObjectID = ObjectID.generate();
// The same pulls, every object written in full and logged, as before #12488.
const BEFORE_ID: ObjectID = ObjectID.generate();
const CLUSTER_BY_NAME: Record<string, ObjectID> = {
  "prod-eu": CLUSTER_ID,
  "before-12488": BEFORE_ID,
};

const T0: Date = new Date("2026-12-03T12:00:00.000Z");
const MINUTE_MS: number = 60 * 1000;
const PULL_MINUTES: number = 5;
const WEB_PODS: number = 40;
const REFRESH_INTERVAL_ATTRIBUTE: string =
  "oneuptime.k8s.object.refresh_interval";

type Body = { [key: string]: PlainValue };
type OtlpAttribute = { key: string; value: { stringValue: string } };

// One record the agent sends: the resource type it pulled or watched, and its body.
interface AgentRecord {
  resourceName: string;
  body: Body;
  attributes?: Array<OtlpAttribute> | undefined;
}

function at(minutes: number): Date {
  return new Date(T0.getTime() + minutes * MINUTE_MS);
}

function stringAttribute(key: string, value: string): OtlpAttribute {
  return { key: key, value: { stringValue: value } };
}

function iso(date: Date): string {
  return date.toISOString().replace(".000Z", "Z");
}

function webPod(index: number, image: string = "registry/web:2.1.0"): Body {
  return {
    apiVersion: "v1",
    kind: "Pod",
    metadata: {
      name: `web-${index}`,
      namespace: "payments",
      uid: `web-${index}-uid`,
      resourceVersion: `${1000 + index}${image.endsWith("2.1.0") ? "" : "9"}`,
      creationTimestamp: "2026-12-01T08:00:00Z",
      labels: { app: "web" },
      ownerReferences: [{ kind: "ReplicaSet", name: "web-7d9f8c6b5d" }],
    },
    spec: {
      nodeName: "node-1",
      containers: [
        {
          name: "web",
          image: image,
          resources: { limits: { memory: "512Mi" } },
        },
      ],
    },
    status: {
      phase: "Running",
      conditions: [{ type: "Ready", status: "True" }],
      containerStatuses: [
        {
          name: "web",
          image: image,
          ready: true,
          restartCount: 0,
          state: { running: { startedAt: "2026-12-01T08:00:30Z" } },
        },
      ],
    },
  };
}

// Made a minute before T0, and never scheduled: Pending, and Warning after five minutes.
function stuckPod(): Body {
  return {
    apiVersion: "v1",
    kind: "Pod",
    metadata: {
      name: "stuck-0",
      namespace: "payments",
      uid: "stuck-0-uid",
      resourceVersion: "2001",
      creationTimestamp: iso(at(-1)),
    },
    spec: { containers: [{ name: "batch", image: "registry/batch:1" }] },
    status: { phase: "Pending" },
  };
}

// Running, its container OOMKilled ten minutes before T0: Warning for the hour after.
function oomKilledPod(): Body {
  return {
    apiVersion: "v1",
    kind: "Pod",
    metadata: {
      name: "oom-0",
      namespace: "payments",
      uid: "oom-0-uid",
      resourceVersion: "2002",
      creationTimestamp: "2026-12-01T08:00:00Z",
    },
    spec: {
      nodeName: "node-1",
      containers: [{ name: "cache", image: "registry/cache:7" }],
    },
    status: {
      phase: "Running",
      conditions: [{ type: "Ready", status: "True" }],
      containerStatuses: [
        {
          name: "cache",
          image: "registry/cache:7",
          ready: true,
          restartCount: 1,
          state: { running: { startedAt: iso(at(-10)) } },
          lastState: {
            terminated: {
              reason: "OOMKilled",
              exitCode: 137,
              finishedAt: iso(at(-10)),
            },
          },
        },
      ],
    },
  };
}

function node(ready: boolean = true, resourceVersion: string = "3001"): Body {
  return {
    apiVersion: "v1",
    kind: "Node",
    metadata: {
      name: "node-1",
      uid: "node-1-uid",
      resourceVersion: resourceVersion,
      creationTimestamp: "2026-11-01T00:00:00Z",
    },
    spec: {},
    status: {
      conditions: [
        {
          type: "Ready",
          status: ready ? "True" : "False",
          lastTransitionTime: "2026-12-01T07:00:00Z",
        },
      ],
    },
  };
}

function role(name: string, resourceVersion: string = "4001"): Body {
  return {
    apiVersion: "rbac.authorization.k8s.io/v1",
    kind: "Role",
    metadata: {
      name: name,
      namespace: "payments",
      uid: `${name}-uid`,
      resourceVersion: resourceVersion,
      creationTimestamp: "2026-11-01T00:00:00Z",
    },
    rules: [{ apiGroups: [""], resources: ["pods"], verbs: ["get", "list"] }],
  };
}

function clusterOperator(): Body {
  return {
    apiVersion: "config.openshift.io/v1",
    kind: "ClusterOperator",
    metadata: {
      name: "authentication",
      uid: "co-uid-1",
      resourceVersion: "5001",
    },
    status: {
      conditions: [
        { type: "Available", status: "True" },
        { type: "Degraded", status: "False" },
      ],
    },
  };
}

// What one pull of a steady cluster sends: 45 objects, and a ClusterOperator.
function steadyCluster(): Array<AgentRecord> {
  const records: Array<AgentRecord> = [];
  for (let index: number = 0; index < WEB_PODS; index++) {
    records.push({ resourceName: "pods", body: webPod(index) });
  }
  records.push({ resourceName: "pods", body: stuckPod() });
  records.push({ resourceName: "pods", body: oomKilledPod() });
  records.push({ resourceName: "nodes", body: node() });
  records.push({ resourceName: "roles", body: role("pod-reader") });
  records.push({ resourceName: "roles", body: role("secret-reader") });
  records.push({ resourceName: "clusteroperators", body: clusterOperator() });
  return records;
}

function agentRequest(
  clusterName: string,
  seenAt: Date,
  records: Array<AgentRecord>,
): TelemetryRequest {
  return {
    projectId: PROJECT_ID,
    body: {
      resourceLogs: [
        {
          resource: {
            attributes: [
              stringAttribute("k8s.cluster.name", clusterName),
              stringAttribute(
                "service.name",
                `kubernetes-agent-${clusterName}`,
              ),
            ],
          },
          scopeLogs: [
            {
              scope: {
                name: "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/k8sobjectsreceiver",
              },
              logRecords: records.map((record: AgentRecord): JSONObject => {
                return {
                  observedTimeUnixNano: `${seenAt.getTime()}000000`,
                  severityNumber: 9,
                  severityText: "INFO",
                  attributes: [
                    stringAttribute("event.domain", "k8s"),
                    stringAttribute("k8s.resource.name", record.resourceName),
                    ...(record.attributes || []),
                  ],
                  body: toOtlpAnyValue(record.body),
                };
              }),
            },
          ],
        },
      ],
    },
    headers: {},
  } as unknown as TelemetryRequest;
}

function clusterNameOf(attributes: JSONArray): string {
  for (const attribute of attributes as Array<JSONObject>) {
    if (attribute["key"] === "k8s.cluster.name") {
      return String((attribute["value"] as JSONObject)["stringValue"]);
    }
  }
  return "";
}

/*
 * A body's first "name": its object's metadata.name, the first key of the
 * metadata of every object here. The body is stored as the OTLP value came.
 */
const FIRST_NAME: RegExp = /"key":"name","value":\{"stringValue":"([^"]+)"\}/;

// The Log rows' objects, as "resource type/name".
function objectsOf(rows: Array<JSONObject>): Array<string> {
  return rows
    .map((row: JSONObject): string => {
      const resourceName: string = String(
        (row["attributes"] as JSONObject)["k8s.resource.name"],
      );
      const name: RegExpMatchArray | null = String(row["body"]).match(
        FIRST_NAME,
      );
      return `${resourceName}/${name ? name[1] : "?"}`;
    })
    .sort();
}

// What an inventory row holds of its object, and what is judged of it then.
const COMPARED_COLUMNS: Array<string> = [
  "kind",
  "namespaceKey",
  "name",
  "uid",
  "phase",
  "isReady",
  "hasMemoryPressure",
  "hasDiskPressure",
  "hasPidPressure",
  "labels",
  "annotations",
  "ownerReferences",
  "spec",
  "status",
  "containerCount",
  "lastSeenAt",
  "resourceCreationTimestamp",
  "healthSeverity",
  "specFingerprint",
  "statusFingerprint",
  "resourceVersion",
  "refreshIntervalMinutes",
];

const COMPARED_CONTAINER_COLUMNS: Array<string> = [
  "podNamespaceKey",
  "podName",
  "name",
  "image",
  "state",
  "reason",
  "isReady",
  "restartCount",
  "memoryLimitBytes",
  "lastSeenAt",
];

describePostgres(
  "What a Kubernetes agent's pulls write, through the real ingest, on Postgres",
  () => {
    const schema: string = `k8s_objects_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    let database: DataSource;
    // The clock ingest reads: the pull's time.
    let now: Date = T0;
    // The Log rows ingest hands the log writer.
    let logRows: Array<JSONObject> = [];

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["KUBERNETES_OBJECTS_INGEST_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["KUBERNETES_OBJECTS_INGEST_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["KUBERNETES_OBJECTS_INGEST_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: { options: `-c search_path=${schema}` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);
      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
        const columns: Array<{ column_name: string }> = await database.query(
          `SELECT column_name FROM information_schema.columns
           WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'`,
          [schema, table],
        );
        for (const column of columns) {
          if (!KEPT_NOT_NULL.includes(column.column_name)) {
            await database.query(
              `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
            );
          }
        }
      }
      expect(
        (await database.query("SELECT current_schema()"))[0].current_schema,
      ).toBe(schema);
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        try {
          await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        } finally {
          await database.destroy();
        }
      }
    });

    beforeEach(async () => {
      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database as never);
      jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
        return new Date(now.getTime());
      });

      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const service: Record<string, any> = OtelLogsIngestService as unknown as {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        [key: string]: any;
      };
      for (const method of AUTO_DISCOVERY_RETURNING_NULL) {
        jest.spyOn(service, method).mockResolvedValue(null);
      }
      jest
        .spyOn(service, "autoDiscoverKubernetesCluster")
        .mockImplementation(async (...args: Array<unknown>) => {
          const input: { attributes: JSONArray } = args[0] as {
            attributes: JSONArray;
          };
          return CLUSTER_BY_NAME[clusterNameOf(input.attributes)] || null;
        });
      // The cluster is there: each write goes to it.
      jest
        .spyOn(service, "writeForDiscoveredResource")
        .mockImplementation(async (...args: Array<unknown>) => {
          const input: {
            id: string;
            write: (id: ObjectID) => Promise<void>;
          } = args[0] as {
            id: string;
            write: (id: ObjectID) => Promise<void>;
          };
          await input.write(new ObjectID(input.id));
          return input.id;
        });
      jest.spyOn(service, "resolveTelemetryResource").mockResolvedValue({
        serviceName: "kubernetes-agent",
        primaryEntityId: ObjectID.generate(),
        primaryEntityType: ServiceType.OpenTelemetry,
        dataRententionInDays: 15,
        serviceRetentionConfig: null,
        serviceRetentionInDays: null,
        projectRetentionConfig: null,
        projectRetentionInDays: 15,
      });
      logRows = [];
      jest
        .spyOn(service, "submitLogsBuffer")
        .mockImplementation((...args: Array<unknown>) => {
          const rows: Array<JSONObject> = args[0] as Array<JSONObject>;
          logRows.push(...rows.splice(0, rows.length));
          return Promise.resolve();
        });
      jest
        .spyOn(service, "submitExceptionsBuffer")
        .mockImplementation((...args: Array<unknown>) => {
          const rows: Array<JSONObject> = args[0] as Array<JSONObject>;
          rows.splice(0, rows.length);
          return Promise.resolve();
        });
      jest.spyOn(LogDropFilterService, "loadDropFilters").mockResolvedValue([]);
      jest
        .spyOn(LogScrubRuleService, "loadScrubRules")
        .mockResolvedValue([] as never);
      jest
        .spyOn(LogPipelineService, "loadPipelines")
        .mockResolvedValue([] as never);

      /*
       * The cluster written as before #12488 finds no object unchanged:
       * every object is written in full, and every record logged.
       */
      const touchUnchanged: typeof KubernetesResourceService.touchUnchanged =
        KubernetesResourceService.touchUnchanged.bind(
          KubernetesResourceService,
        );
      jest
        .spyOn(KubernetesResourceService, "touchUnchanged")
        .mockImplementation(
          async (data: {
            projectId: ObjectID;
            kubernetesClusterId: ObjectID;
            resources: Array<ParsedKubernetesResource>;
          }): Promise<Set<string>> => {
            if (data.kubernetesClusterId.toString() === BEFORE_ID.toString()) {
              return new Set();
            }
            return touchUnchanged(data);
          },
        );

      await database.query(
        `TRUNCATE ${TABLES.map((table: string): string => {
          return `"${schema}"."${table}"`;
        }).join(", ")}`,
      );
      for (const [name, id] of Object.entries(CLUSTER_BY_NAME)) {
        await database.query(
          `INSERT INTO "${schema}"."KubernetesCluster"
             ("_id", "projectId", "name", "slug", "clusterIdentifier", "version")
           VALUES ($1, $2, $3, $3, $3, 1)`,
          [id.toString(), PROJECT_ID.toString(), name],
        );
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    // One pull, at that many minutes after T0: the Log rows it kept.
    async function pull(
      clusterName: string,
      minutes: number,
      records: Array<AgentRecord>,
    ): Promise<Array<JSONObject>> {
      now = at(minutes);
      logRows = [];
      await OtelLogsIngestService.processLogsFromQueue(
        agentRequest(clusterName, now, records),
      );
      const kept: Array<JSONObject> = logRows;
      logRows = [];
      return kept;
    }

    // The stale sweep, as CleanupStaleResources runs it at that time.
    async function sweep(
      clusterId: ObjectID,
      minutes: number,
    ): Promise<number> {
      return KubernetesResourceService.deleteStaleForCluster({
        kubernetesClusterId: clusterId,
        olderThan: KubernetesResourceService.getStaleThresholdDate(at(minutes)),
      });
    }

    async function inventory(
      clusterId: ObjectID,
    ): Promise<Map<string, JSONObject>> {
      const stored: Array<JSONObject> = await database.query(
        `SELECT ${COMPARED_COLUMNS.map((column: string): string => {
          return `"${column}"`;
        }).join(", ")}
           FROM "${schema}"."KubernetesResource"
          WHERE "kubernetesClusterId" = $1`,
        [clusterId.toString()],
      );
      const byObject: Map<string, JSONObject> = new Map();
      for (const row of stored) {
        byObject.set(`${row["kind"]}/${row["name"]}`, row);
      }
      return byObject;
    }

    async function containers(
      clusterId: ObjectID,
    ): Promise<Map<string, JSONObject>> {
      const stored: Array<JSONObject> = await database.query(
        `SELECT ${COMPARED_CONTAINER_COLUMNS.map((column: string): string => {
          return `"${column}"`;
        }).join(", ")}
           FROM "${schema}"."KubernetesContainer"
          WHERE "kubernetesClusterId" = $1`,
        [clusterId.toString()],
      );
      const byContainer: Map<string, JSONObject> = new Map();
      for (const row of stored) {
        byContainer.set(`${row["podName"]}/${row["name"]}`, row);
      }
      return byContainer;
    }

    test("a steady cluster pulled every five minutes keeps a Log row of each object about once an hour, and its verdicts turn on time", async () => {
      const records: Array<AgentRecord> = steadyCluster();
      const inventoried: number = records.length - 1;
      const keptByPull: Array<Array<string>> = [];

      for (let minutes: number = 0; minutes <= 120; minutes += PULL_MINUTES) {
        const kept: Array<string> = objectsOf(
          await pull("prod-eu", minutes, records),
        );
        keptByPull.push(kept);

        const stored: Map<string, JSONObject> = await inventory(CLUSTER_ID);
        expect(stored.size).toBe(inventoried + 1);
        // Every object was seen by this pull, kept Log row or not.
        for (const row of stored.values()) {
          expect(row["lastSeenAt"]).toEqual(at(minutes));
        }
        // Pending since a minute before T0: Warning from five minutes on.
        expect(stored.get("Pod/stuck-0")!["healthSeverity"]).toBe(
          minutes === 0 ? null : "warning",
        );
        // OOMKilled ten minutes before T0: Warning for the hour after.
        expect(stored.get("Pod/oom-0")!["healthSeverity"]).toBe(
          minutes <= 50 ? "warning" : null,
        );
        // The OpenShift alert templates count every ClusterOperator record.
        expect(kept).toContain("clusteroperators/authentication");
      }

      // The first pull writes every object.
      expect(keptByPull[0]).toHaveLength(records.length);

      // Each later hour: each object's Log row once, and the ClusterOperator's every pull.
      for (const [first, last] of [
        [1, 12],
        [13, 24],
      ] as Array<[number, number]>) {
        const hour: Array<string> = keptByPull.slice(first, last + 1).flat();
        const objects: Array<string> = hour.filter((kept: string): boolean => {
          return !kept.startsWith("clusteroperators/");
        });
        expect(new Set(objects).size).toBe(inventoried);
        expect(objects).toHaveLength(inventoried);
        expect(hour.length - objects.length).toBe(12);
      }

      // A few at each pull, never the whole cluster in one.
      for (const pulled of keptByPull.slice(1)) {
        expect(pulled.length - 1).toBeLessThan(inventoried / 3);
      }

      const sent: number = 12 * inventoried;
      const keptRows: number = keptByPull
        .slice(13, 25)
        .flat()
        .filter((object: string): boolean => {
          return !object.startsWith("clusteroperators/");
        }).length;
      const fewer: number = 1 - keptRows / sent;
      expect(fewer).toBeGreaterThan(0.9);
      // eslint-disable-next-line no-console
      console.info(
        `A steady cluster of ${inventoried} inventoried objects and a ClusterOperator, pulled every ${PULL_MINUTES} minutes: in its second hour, ${keptRows} Log rows of the ${sent} its objects' records were (${(fewer * 100).toFixed(1)}% fewer), and all 12 of the ClusterOperator's. Per pull: ${keptByPull
          .map((pulled: Array<string>): number => {
            return pulled.length;
          })
          .join(" ")}.`,
      );
    });

    test("an agent that pulls every object has the inventory it had before #12488, pull by pull, as objects change, come and go", async () => {
      for (let minutes: number = 0; minutes <= 70; minutes += PULL_MINUTES) {
        const records: Array<AgentRecord> = steadyCluster().filter(
          (record: AgentRecord): boolean => {
            // web-4 is gone from 30 minutes on.
            return !(
              minutes >= 30 &&
              (record.body["metadata"] as Body)["name"] === "web-4"
            );
          },
        );
        // web-3 rolls out a new image at 20 minutes.
        if (minutes >= 20) {
          records[3] = {
            resourceName: "pods",
            body: webPod(3, "registry/web:2.2.0"),
          };
        }
        // A new pod from 40 minutes.
        if (minutes >= 40) {
          records.push({ resourceName: "pods", body: webPod(99) });
        }
        // The node is not ready from 45 minutes to 55, and ready again after.
        if (minutes >= 45) {
          records[
            records.findIndex((record: AgentRecord): boolean => {
              return record.resourceName === "nodes";
            })
          ] = {
            resourceName: "nodes",
            body: minutes < 60 ? node(false, "3002") : node(true, "3003"),
          };
        }

        const kept: Array<string> = objectsOf(
          await pull("prod-eu", minutes, records),
        );
        const before: Array<string> = objectsOf(
          await pull("before-12488", minutes, records),
        );
        await sweep(CLUSTER_ID, minutes);
        await sweep(BEFORE_ID, minutes);

        expect(before).toHaveLength(records.length);
        // Every Log row kept is one the agent's records would have kept before.
        for (const object of kept) {
          expect(before).toContain(object);
        }

        const now12488: Map<string, JSONObject> = await inventory(CLUSTER_ID);
        const before12488: Map<string, JSONObject> = await inventory(BEFORE_ID);
        expect(Array.from(now12488.keys()).sort()).toEqual(
          Array.from(before12488.keys()).sort(),
        );
        for (const [object, row] of now12488) {
          expect({ object, ...row }).toEqual({
            object,
            ...before12488.get(object)!,
          });
        }
        expect(await containers(CLUSTER_ID)).toEqual(
          await containers(BEFORE_ID),
        );
      }

      const stored: Map<string, JSONObject> = await inventory(CLUSTER_ID);
      expect(stored.has("Pod/web-4")).toBe(false);
      expect(stored.has("Pod/web-99")).toBe(true);
      expect(
        (
          (stored.get("Pod/web-3")!["spec"] as JSONObject)[
            "containers"
          ] as Array<JSONObject>
        )[0]!["image"],
      ).toBe("registry/web:2.2.0");
      expect(stored.get("Node/node-1")!["isReady"]).toBe(true);
    });

    test("a watched Role sent with its hourly refresh interval outlives the stale sweep three hours, and its DELETED record removes it", async () => {
      const hourly: Array<OtlpAttribute> = [
        stringAttribute(REFRESH_INTERVAL_ATTRIBUTE, "1h"),
      ];
      const watched: (type: string, name: string) => AgentRecord = (
        type: string,
        name: string,
      ): AgentRecord => {
        return {
          resourceName: "roles",
          body: { type: type, object: role(name) },
          attributes: hourly,
        };
      };

      await pull("prod-eu", 0, [
        watched("ADDED", "pod-reader"),
        watched("ADDED", "secret-reader"),
        // Pulled, as every chart pulls it: no refresh interval.
        { resourceName: "pods", body: webPod(0) },
      ]);
      expect(
        (await inventory(CLUSTER_ID)).get("Role/pod-reader")![
          "refreshIntervalMinutes"
        ],
      ).toBe(60);

      // The pod not seen since T0 goes at fifteen minutes; the Roles stay.
      expect(await sweep(CLUSTER_ID, 16)).toBe(1);
      expect(Array.from((await inventory(CLUSTER_ID)).keys()).sort()).toEqual([
        "Role/pod-reader",
        "Role/secret-reader",
      ]);

      // The hourly resync pulls them again: written in full, seen at 60 minutes.
      await pull(
        "prod-eu",
        60,
        ["pod-reader", "secret-reader"].map((name: string): AgentRecord => {
          return {
            resourceName: "roles",
            body: role(name),
            attributes: hourly,
          };
        }),
      );
      expect(
        (await inventory(CLUSTER_ID)).get("Role/secret-reader")!["lastSeenAt"],
      ).toEqual(at(60));

      // A watch's DELETED record removes the Role at once, and stays in Logs.
      const kept: Array<string> = objectsOf(
        await pull("prod-eu", 100, [watched("DELETED", "pod-reader")]),
      );
      expect(kept).toEqual(["roles/pod-reader"]);
      expect((await inventory(CLUSTER_ID)).has("Role/pod-reader")).toBe(false);

      // Three hours after the resync, and not before, the sweep takes the other.
      expect(await sweep(CLUSTER_ID, 239)).toBe(0);
      expect((await inventory(CLUSTER_ID)).has("Role/secret-reader")).toBe(
        true,
      );
      expect(await sweep(CLUSTER_ID, 241)).toBe(1);
      expect((await inventory(CLUSTER_ID)).size).toBe(0);
    });
  },
);
