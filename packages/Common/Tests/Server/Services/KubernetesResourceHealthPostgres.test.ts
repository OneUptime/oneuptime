import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import KubernetesResourceService, {
  KubernetesNeedsAttention,
  KubernetesPart,
  KubernetesPartRow,
} from "../../../Server/Services/KubernetesResourceService";
import logger from "../../../Server/Utils/Logger";
import { JSONObject } from "../../../Types/JSON";
import {
  ExtractedInventoryRecord,
  ParsedKubernetesResource,
  extractInventoryResource,
} from "../../../Types/Kubernetes/KubernetesInventoryExtractor";
import {
  KubernetesHealthSeverity,
  KubernetesPodStatusBucket,
  KubernetesPodStatusBucketOf,
  getKubernetesHealthSeverity,
  getKubernetesPodStatusBucket,
} from "../../../Types/Kubernetes/KubernetesHealth";
import ObjectID from "../../../Types/ObjectID";
import { DataSource, QueryRunner } from "typeorm";

/*
 * The Kubernetes inventory's health verdicts and the reads built on them,
 * executed on Postgres against the migrated "KubernetesResource" table.
 *
 * Opt in with RUN_POSTGRES_KUBERNETES_HEALTH_TESTS=true against a database
 * the registered migrations (1808800000000-AddKubernetesResourceHealthSeverity
 * and its online index included) have been applied to, e.g. from
 * packages/Common:
 *
 *   RUN_POSTGRES_KUBERNETES_HEALTH_TESTS=true \
 *   KUBERNETES_HEALTH_TEST_DATABASE_HOST=127.0.0.1 \
 *   KUBERNETES_HEALTH_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/Services/KubernetesResourceHealthPostgres.test.ts --forceExit
 *
 * Without the flag the suite is skipped, so the Common test job - whose
 * Postgres is not migrated - never runs it. CI runs it in
 * .github/workflows/postgres-schema-drift.yaml, right after that job has
 * applied every registered migration to an empty database.
 *
 * Why a real Postgres: the reads are hand-written SQL that the unit suite
 * (KubernetesResourceServiceNeedsAttention) only pins as text - a partial
 * index predicate, JavaScript arrays bound to `= ANY($n)`, JSON path
 * queries with `starts with` and containment on owner references, and a
 * node's name read out of a pod's spec. Here Postgres runs them.
 *
 * It works on a structure-only clone (LIKE ... INCLUDING ALL, so the unique
 * index ON CONFLICT names and the partial index come along) of
 * "KubernetesResource" in a uniquely named schema that is the connection's
 * first search_path entry and is dropped afterwards. Every row is
 * synthetic; the production service runs unchanged against the clone.
 */
const describePostgres: typeof describe =
  process.env["RUN_POSTGRES_KUBERNETES_HEALTH_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLE: string = "KubernetesResource";
const PARTIAL_INDEX: string = "IDX_f66e3c6498c4e546755c7cc6ed";

const PROJECT_ID: ObjectID = ObjectID.generate();
const OTHER_PROJECT_ID: ObjectID = ObjectID.generate();
const CLUSTER_ID: ObjectID = ObjectID.generate();
const OTHER_CLUSTER_ID: ObjectID = ObjectID.generate();

const SEEN: Date = new Date("2026-11-01T12:00:00.000Z");
const MINUTE: number = 60 * 1000;

function ago(minutes: number): Date {
  return new Date(SEEN.getTime() - minutes * MINUTE);
}

function owners(...items: Array<[string, string]>): JSONObject {
  return {
    items: items.map(([kind, name]: [string, string]) => {
      return { kind: kind, name: name, uid: `${kind}-${name}` };
    }),
  } as unknown as JSONObject;
}

// A row as the extractor builds it: the verdict worked out the same way.
function resource(
  fields: Partial<ParsedKubernetesResource> & { kind: string; name: string },
): ParsedKubernetesResource {
  const row: ParsedKubernetesResource = {
    namespaceKey: "payments",
    uid: null,
    phase: null,
    isReady: null,
    hasMemoryPressure: null,
    hasDiskPressure: null,
    hasPidPressure: null,
    labels: null,
    annotations: null,
    ownerReferences: null,
    spec: null,
    containerCount: null,
    status: null,
    lastSeenAt: SEEN,
    resourceCreationTimestamp: ago(600),
    ...fields,
  };
  row.healthSeverity = getKubernetesHealthSeverity(row);
  return row;
}

function pod(
  name: string,
  fields: {
    namespace?: string;
    owner?: [string, string];
    nodeName?: string;
    waitingReason?: string;
    labels?: Record<string, string>;
    lastSeenAt?: Date;
  } = {},
): ParsedKubernetesResource {
  return resource({
    kind: "Pod",
    name: name,
    namespaceKey: fields.namespace ?? "payments",
    phase: "Running",
    labels: (fields.labels ?? null) as JSONObject | null,
    ownerReferences: fields.owner ? owners(fields.owner) : null,
    lastSeenAt: fields.lastSeenAt ?? SEEN,
    spec: {
      nodeName: fields.nodeName ?? "node-1",
      containers: [],
    } as unknown as JSONObject,
    status: {
      phase: "Running",
      conditions: [],
      containerStatuses: [
        fields.waitingReason
          ? {
              name: "app",
              ready: false,
              restartCount: 7,
              state: "waiting",
              reason: fields.waitingReason,
              image: "app:1",
            }
          : {
              name: "app",
              ready: true,
              restartCount: 0,
              state: "running",
              reason: "",
              image: "app:1",
            },
      ],
      initContainerStatuses: [],
    } as unknown as JSONObject,
  });
}

function deployment(
  name: string,
  available: number,
  namespace: string = "payments",
): ParsedKubernetesResource {
  return resource({
    kind: "Deployment",
    name: name,
    namespaceKey: namespace,
    spec: { replicas: 3, strategy: "RollingUpdate" } as unknown as JSONObject,
    status: {
      availableReplicas: available,
      readyReplicas: available,
      conditions: [
        {
          type: "Progressing",
          status: "True",
          reason: "NewReplicaSetAvailable",
          message: "",
          lastTransitionTime: ago(900).toISOString(),
        },
      ],
    } as unknown as JSONObject,
  });
}

describePostgres("KubernetesResource health on Postgres", () => {
  const schema: string = `k8s_health_${ObjectID.generate().toString().replace(/-/g, "")}`;
  let database: DataSource;

  async function upsert(
    resources: Array<ParsedKubernetesResource>,
    clusterId: ObjectID = CLUSTER_ID,
    projectId: ObjectID = PROJECT_ID,
  ): Promise<void> {
    await KubernetesResourceService.bulkUpsert({
      projectId: projectId,
      kubernetesClusterId: clusterId,
      resources: resources,
    });
  }

  async function storedSeverity(
    kind: string,
    name: string,
    namespace: string = "payments",
  ): Promise<string | null> {
    const rows: Array<{ healthSeverity: string | null }> = await database.query(
      `SELECT "healthSeverity" FROM "${schema}"."${TABLE}"
       WHERE "kubernetesClusterId" = $1 AND "kind" = $2 AND "name" = $3 AND "namespaceKey" = $4`,
      [CLUSTER_ID.toString(), kind, name, namespace],
    );
    expect(rows).toHaveLength(1);
    return rows[0]!.healthSeverity;
  }

  async function needsAttention(): Promise<KubernetesNeedsAttention> {
    return KubernetesResourceService.getNeedsAttention({
      projectId: PROJECT_ID,
      kubernetesClusterId: CLUSTER_ID,
    });
  }

  async function part(data: {
    kind: string;
    name: string;
    namespace?: string;
  }): Promise<KubernetesPart> {
    return KubernetesResourceService.getPart({
      projectId: PROJECT_ID,
      kubernetesClusterId: CLUSTER_ID,
      ...data,
    });
  }

  function names(rows: Array<KubernetesPartRow>): Array<string> {
    return rows
      .map((row: KubernetesPartRow): string => {
        return row.name || "";
      })
      .sort();
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["KUBERNETES_HEALTH_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["KUBERNETES_HEALTH_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["KUBERNETES_HEALTH_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema},public` },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    await database.query(
      `CREATE TABLE "${schema}"."${TABLE}" (LIKE public."${TABLE}" INCLUDING ALL)`,
    );
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
    await database.query(`DELETE FROM "${schema}"."${TABLE}"`);
  });

  afterEach(() => {
    jest.restoreAllMocks();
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

  describe("the stored verdict", () => {
    test("comes from the snapshot the agent sends, through the extractor and the upsert", async () => {
      const crashing: ExtractedInventoryRecord | null =
        extractInventoryResource({
          resourceType: "pods",
          lastSeenAt: SEEN,
          logBody: JSON.stringify({
            kvlistValue: {
              values: [
                { key: "kind", value: { stringValue: "Pod" } },
                {
                  key: "metadata",
                  value: {
                    kvlistValue: {
                      values: [
                        { key: "name", value: { stringValue: "crasher" } },
                        {
                          key: "namespace",
                          value: { stringValue: "payments" },
                        },
                      ],
                    },
                  },
                },
                {
                  key: "status",
                  value: {
                    kvlistValue: {
                      values: [
                        { key: "phase", value: { stringValue: "Running" } },
                        {
                          key: "containerStatuses",
                          value: {
                            arrayValue: {
                              values: [
                                {
                                  kvlistValue: {
                                    values: [
                                      {
                                        key: "name",
                                        value: { stringValue: "app" },
                                      },
                                      {
                                        key: "state",
                                        value: {
                                          kvlistValue: {
                                            values: [
                                              {
                                                key: "waiting",
                                                value: {
                                                  kvlistValue: {
                                                    values: [
                                                      {
                                                        key: "reason",
                                                        value: {
                                                          stringValue:
                                                            "ImagePullBackOff",
                                                        },
                                                      },
                                                    ],
                                                  },
                                                },
                                              },
                                            ],
                                          },
                                        },
                                      },
                                    ],
                                  },
                                },
                              ],
                            },
                          },
                        },
                      ],
                    },
                  },
                },
              ],
            },
          }),
        });
      expect(crashing).not.toBeNull();

      await upsert([crashing!.resource, pod("healthy"), deployment("api", 1)]);

      expect(await storedSeverity("Pod", "crasher")).toBe("critical");
      expect(await storedSeverity("Pod", "healthy")).toBeNull();
      expect(await storedSeverity("Deployment", "api")).toBe("warning");
    });

    test("follows each newer snapshot, back to none, and an older one never overwrites it", async () => {
      await upsert([deployment("api", 0)]);
      expect(await storedSeverity("Deployment", "api")).toBe("critical");

      await upsert([{ ...deployment("api", 3), lastSeenAt: ago(-5) }]);
      expect(await storedSeverity("Deployment", "api")).toBeNull();

      // Delivered late: an older snapshot of the broken state.
      await upsert([{ ...deployment("api", 0), lastSeenAt: ago(30) }]);
      expect(await storedSeverity("Deployment", "api")).toBeNull();
    });

    test("is clamped to the column like every other bounded value", async () => {
      const odd: ParsedKubernetesResource = {
        ...pod("odd"),
        healthSeverity: "x".repeat(400) as unknown as KubernetesHealthSeverity,
      };
      await upsert([odd]);
      expect((await storedSeverity("Pod", "odd"))!.length).toBe(100);
    });
  });

  describe("what needs attention", () => {
    test("reads the flagged objects through the partial index, the migrated one", async () => {
      const indexes: Array<{ indexdef: string }> = await database.query(
        `SELECT indexdef FROM pg_indexes WHERE schemaname = $1 AND tablename = $2`,
        [schema, TABLE],
      );
      const partial: Array<string> = indexes
        .map((row: { indexdef: string }): string => {
          return row.indexdef;
        })
        .filter((definition: string): boolean => {
          return definition.includes(`"healthSeverity" IS NOT NULL`);
        });
      expect(partial).toHaveLength(1);
      expect(partial[0]).toContain(`("kubernetesClusterId")`);
      expect(partial[0]).toContain(`"deletedAt" IS NULL`);

      const migrated: Array<{ indexname: string }> = await database.query(
        `SELECT indexname FROM pg_indexes WHERE schemaname = 'public' AND tablename = $1 AND indexname = $2`,
        [TABLE, PARTIAL_INDEX],
      );
      expect(migrated).toHaveLength(1);

      /*
       * With sequential scans off, the read's own predicate uses it.
       * enable_seqscan is a setting of the session: it is turned off,
       * planned under and reset on one connection, not on whichever one the
       * pool hands each statement (#13524).
       */
      const queryRunner: QueryRunner = database.createQueryRunner();
      await queryRunner.connect();

      try {
        await queryRunner.query("SET enable_seqscan = off");

        const plan: Array<{ "QUERY PLAN": string }> = await queryRunner.query(
          `EXPLAIN SELECT "name" FROM "${schema}"."${TABLE}"
           WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
             AND "deletedAt" IS NULL AND "healthSeverity" IS NOT NULL`,
          [PROJECT_ID.toString(), CLUSTER_ID.toString()],
        );
        const text: string = plan
          .map((line: { "QUERY PLAN": string }): string => {
            return line["QUERY PLAN"];
          })
          .join("\n");
        expect(text).toMatch(/Index|Bitmap/);
        expect(text).not.toContain("Seq Scan");
      } finally {
        await queryRunner.query("RESET enable_seqscan");
        await queryRunner.release();
      }
    });

    test("folds the crash-looping pods into their Deployment, read from the namespace's workloads", async () => {
      await upsert([
        deployment("checkout", 1),
        pod("checkout-7d9f8b6c5-aaaaa", {
          owner: ["ReplicaSet", "checkout-7d9f8b6c5"],
          labels: { "pod-template-hash": "7d9f8b6c5" },
          waitingReason: "CrashLoopBackOff",
        }),
        pod("checkout-7d9f8b6c5-bbbbb", {
          owner: ["ReplicaSet", "checkout-7d9f8b6c5"],
          labels: { "pod-template-hash": "7d9f8b6c5" },
          waitingReason: "CrashLoopBackOff",
        }),
        pod("checkout-7d9f8b6c5-ccccc", {
          owner: ["ReplicaSet", "checkout-7d9f8b6c5"],
          labels: { "pod-template-hash": "7d9f8b6c5" },
        }),
      ]);

      const result: KubernetesNeedsAttention = await needsAttention();

      expect(result.isTruncated).toBe(false);
      expect(
        result.findings.map(
          (finding: { key: string; podCount?: number | undefined }) => {
            return [finding.key, finding.podCount];
          },
        ),
      ).toEqual([["Deployment:payments/checkout", 2]]);
    });

    test("never reads another cluster's, another project's or a deleted row", async () => {
      await upsert([deployment("ours", 0)]);
      await upsert([deployment("theirs", 0)], OTHER_CLUSTER_ID);
      await upsert([deployment("elsewhere", 0)], CLUSTER_ID, OTHER_PROJECT_ID);
      await upsert([deployment("gone", 0)]);
      await database.query(
        `UPDATE "${schema}"."${TABLE}" SET "deletedAt" = now() WHERE "name" = 'gone'`,
      );

      expect(
        (await needsAttention()).findings.map((finding: { key: string }) => {
          return finding.key;
        }),
      ).toEqual(["Deployment:payments/ours"]);
    });

    test("binds the namespaces and kinds as arrays: a pod folds only into its own namespace's workload", async () => {
      await upsert([
        deployment("checkout", 3, "shop"),
        deployment("checkout", 3, "payments"),
        pod("checkout-7d9f8b6c5-aaaaa", {
          namespace: "payments",
          owner: ["ReplicaSet", "checkout-7d9f8b6c5"],
          waitingReason: "ErrImagePull",
        }),
      ]);

      expect(
        (await needsAttention()).findings.map((finding: { key: string }) => {
          return finding.key;
        }),
      ).toEqual(["Deployment:payments/checkout"]);
    });
  });

  describe("an object's own page", () => {
    beforeEach(async () => {
      await upsert([
        deployment("checkout", 3),
        deployment("checkout-v2", 3),
        deployment("checkout", 3, "shop"),
        pod("checkout-7d9f8b6c5-aaaaa", {
          owner: ["ReplicaSet", "checkout-7d9f8b6c5"],
          labels: { "pod-template-hash": "7d9f8b6c5" },
          nodeName: "node-1",
        }),
        pod("checkout-v2-5c8d7f9b4-bbbbb", {
          owner: ["ReplicaSet", "checkout-v2-5c8d7f9b4"],
          labels: { "pod-template-hash": "5c8d7f9b4" },
          nodeName: "node-2",
        }),
        pod("checkout-7d9f8b6c5-shop1", {
          namespace: "shop",
          owner: ["ReplicaSet", "checkout-7d9f8b6c5"],
          nodeName: "node-1",
        }),
        resource({
          kind: "StatefulSet",
          name: "postgres",
          spec: { replicas: 2 } as unknown as JSONObject,
          status: { readyReplicas: 2 } as unknown as JSONObject,
        }),
        pod("postgres-0", {
          owner: ["StatefulSet", "postgres"],
          nodeName: "node-2",
        }),
        pod("postgres-1", {
          owner: ["StatefulSet", "postgres"],
          nodeName: "node-1",
        }),
        pod("postgres-backup-0", {
          owner: ["StatefulSet", "postgres-backup"],
          nodeName: "node-1",
        }),
        resource({
          kind: "Node",
          name: "node-1",
          namespaceKey: "",
          isReady: true,
        }),
        resource({
          kind: "CronJob",
          name: "invoice-run",
          spec: { schedule: "0 2 * * *" } as unknown as JSONObject,
        }),
        resource({
          kind: "Job",
          name: "invoice-run-28845600",
          ownerReferences: owners(["CronJob", "invoice-run"]),
          resourceCreationTimestamp: ago(60),
        }),
        resource({
          kind: "Job",
          name: "invoice-run-v2-28845600",
          ownerReferences: owners(["CronJob", "invoice-run-v2"]),
        }),
        pod("invoice-run-28845600-q8xz2", {
          owner: ["Job", "invoice-run-28845600"],
          nodeName: "node-2",
        }),
        pod("invoice-run-v2-28845600-zz9", {
          owner: ["Job", "invoice-run-v2-28845600"],
          nodeName: "node-2",
        }),
      ]);
    });

    test("a Deployment's pods are its ReplicaSets' - never a longer-named neighbour's or another namespace's", async () => {
      const result: KubernetesPart = await part({
        kind: "Deployment",
        name: "checkout",
        namespace: "payments",
      });
      expect(result.part?.namespaceKey).toBe("payments");
      expect(names(result.pods)).toEqual(["checkout-7d9f8b6c5-aaaaa"]);
      expect(result.jobs).toEqual([]);
      expect(result.isPodsTruncated).toBe(false);

      const inShop: KubernetesPart = await part({
        kind: "Deployment",
        name: "checkout",
        namespace: "shop",
      });
      expect(names(inShop.pods)).toEqual(["checkout-7d9f8b6c5-shop1"]);
    });

    test("without a namespace it is always the first of that name, by namespace", async () => {
      const result: KubernetesPart = await part({
        kind: "Deployment",
        name: "checkout",
      });
      expect(result.part?.namespaceKey).toBe("payments");
    });

    test("a StatefulSet owns its pods by name", async () => {
      expect(
        names(
          (
            await part({
              kind: "StatefulSet",
              name: "postgres",
              namespace: "payments",
            })
          ).pods,
        ),
      ).toEqual(["postgres-0", "postgres-1"]);
    });

    test("a node's pods are the ones scheduled on it, in every namespace", async () => {
      const result: KubernetesPart = await part({
        kind: "Node",
        name: "node-1",
      });
      expect(result.part?.kind).toBe("Node");
      expect(names(result.pods)).toEqual([
        "checkout-7d9f8b6c5-aaaaa",
        "checkout-7d9f8b6c5-shop1",
        "postgres-1",
        "postgres-backup-0",
      ]);
    });

    test("a CronJob's page reads its Jobs and their pods, not another CronJob's", async () => {
      const result: KubernetesPart = await part({
        kind: "CronJob",
        name: "invoice-run",
        namespace: "payments",
      });
      expect(names(result.jobs)).toEqual(["invoice-run-28845600"]);
      expect(names(result.pods)).toEqual(["invoice-run-28845600-q8xz2"]);
    });

    test("an object that is not in the inventory reads as none, with nothing it runs", async () => {
      expect(
        await part({
          kind: "Deployment",
          name: "missing",
          namespace: "payments",
        }),
      ).toEqual({
        part: null,
        pods: [],
        jobs: [],
        objects: [],
        isPodsTruncated: false,
      });
    });

    test("the longer-named neighbour's page has its own pods, and only those", async () => {
      const result: KubernetesPart = await part({
        kind: "Deployment",
        name: "checkout-v2",
        namespace: "payments",
      });
      expect(names(result.pods)).toEqual(["checkout-v2-5c8d7f9b4-bbbbb"]);
    });

    test("a kind that runs no pods reads only itself", async () => {
      const result: KubernetesPart = await part({
        kind: "PersistentVolumeClaim",
        name: "data",
        namespace: "payments",
      });
      expect(result).toEqual({
        part: null,
        pods: [],
        jobs: [],
        objects: [],
        isPodsTruncated: false,
      });

      await upsert([
        resource({
          kind: "PersistentVolumeClaim",
          name: "data",
          status: { phase: "Bound" } as unknown as JSONObject,
        }),
      ]);
      const claim: KubernetesPart = await part({
        kind: "PersistentVolumeClaim",
        name: "data",
        namespace: "payments",
      });
      expect(claim.part?.name).toBe("data");
      expect(claim.pods).toEqual([]);
      expect(claim.jobs).toEqual([]);
      expect(claim.objects).toEqual([]);
    });

    /*
     * A namespace's page counts what in it needs attention and lists it
     * (#9595): its flagged pods, the worst first, and its other flagged
     * objects - with every workload a pod's finding folds into when a pod
     * is flagged, the kinds bound as an array.
     */
    test("a namespace reads its flagged pods, the worst first, and its flagged objects with the workloads a pod folds into", async () => {
      await upsert([
        resource({ kind: "Namespace", name: "payments", namespaceKey: "" }),
        // Not ready for hours: a warning, seen last.
        pod("checkout-7d9f8b6c5-notready", {
          owner: ["ReplicaSet", "checkout-7d9f8b6c5"],
          labels: { "pod-template-hash": "7d9f8b6c5" },
          waitingReason: "ContainerCreating",
        }),
        // Cannot run: critical, so first though seen earlier.
        pod("checkout-v2-5c8d7f9b4-crash", {
          owner: ["ReplicaSet", "checkout-v2-5c8d7f9b4"],
          labels: { "pod-template-hash": "5c8d7f9b4" },
          waitingReason: "CrashLoopBackOff",
          lastSeenAt: ago(30),
        }),
        // A claim flagged on its own, and a healthy one, which is not read.
        resource({
          kind: "PersistentVolumeClaim",
          name: "ledger",
          status: { phase: "Lost" } as unknown as JSONObject,
        }),
        resource({
          kind: "PersistentVolumeClaim",
          name: "data",
          status: { phase: "Bound" } as unknown as JSONObject,
        }),
        // Another namespace's.
        pod("checkout-7d9f8b6c5-shopcrash", {
          namespace: "shop",
          owner: ["ReplicaSet", "checkout-7d9f8b6c5"],
          waitingReason: "CrashLoopBackOff",
        }),
      ]);
      // Another cluster's, and a deleted row.
      await upsert(
        [
          pod("checkout-7d9f8b6c5-theirs", {
            waitingReason: "CrashLoopBackOff",
          }),
        ],
        OTHER_CLUSTER_ID,
      );
      await upsert([
        pod("checkout-7d9f8b6c5-gone", { waitingReason: "CrashLoopBackOff" }),
      ]);
      await database.query(
        `UPDATE "${schema}"."${TABLE}" SET "deletedAt" = now() WHERE "name" = 'checkout-7d9f8b6c5-gone'`,
      );

      const result: KubernetesPart = await part({
        kind: "Namespace",
        name: "payments",
      });

      expect(result.part?.kind).toBe("Namespace");
      expect(
        result.pods.map((row: KubernetesPartRow): string => {
          return row.name || "";
        }),
      ).toEqual(["checkout-v2-5c8d7f9b4-crash", "checkout-7d9f8b6c5-notready"]);
      expect(result.jobs).toEqual([]);
      expect(result.isPodsTruncated).toBe(false);

      // The flagged claim first, then the namespace's workloads; never shop's.
      expect(result.objects[0]?.name).toBe("ledger");
      expect(names(result.objects)).toEqual([
        "checkout",
        "checkout-v2",
        "invoice-run",
        "invoice-run-28845600",
        "invoice-run-v2-28845600",
        "ledger",
        "postgres",
      ]);
      expect(
        result.objects.filter((row: KubernetesPartRow): boolean => {
          return row.namespaceKey !== "payments";
        }),
      ).toEqual([]);
    });

    test("a namespace with no pod that needs attention reads only its flagged objects, not its workloads", async () => {
      await upsert([
        resource({ kind: "Namespace", name: "payments", namespaceKey: "" }),
        resource({
          kind: "PersistentVolumeClaim",
          name: "ledger",
          status: { phase: "Lost" } as unknown as JSONObject,
        }),
      ]);

      const result: KubernetesPart = await part({
        kind: "Namespace",
        name: "payments",
      });

      expect(result.part?.name).toBe("payments");
      expect(result.pods).toEqual([]);
      expect(names(result.objects)).toEqual(["ledger"]);
    });
  });

  /*
   * A workload list's CPU and memory: each owner's pods' latest readings
   * added up in their own namespace (getLatestMetricsByOwner), keyed
   * <namespace>/<name> - so shop's checkout never counts payments' pods.
   */
  describe("a workload's CPU and memory on its list", () => {
    interface Reading {
      pod: string;
      namespace: string;
      cpu: number;
      memoryMiB: number;
      deployment?: string;
      cronJob?: string;
      minutesAgo?: number;
    }

    async function read(readings: Array<Reading>): Promise<void> {
      await KubernetesResourceService.bulkUpdateLatestMetrics({
        projectId: PROJECT_ID,
        kubernetesClusterId: CLUSTER_ID,
        metrics: readings.map((reading: Reading) => {
          return {
            kind: "Pod",
            namespaceKey: reading.namespace,
            name: reading.pod,
            cpuPercent: reading.cpu,
            memoryBytes: reading.memoryMiB * 1024 * 1024,
            memoryPercent: reading.cpu / 2,
            observedAt: ago(reading.minutesAgo ?? 1),
            controllerDeploymentName: reading.deployment ?? null,
            controllerCronJobName: reading.cronJob ?? null,
          };
        }),
      });
    }

    async function sums(
      ownerKind: string,
    ): Promise<
      Map<
        string,
        { cpuPercent: number; memoryBytes: number; memoryPercent: number }
      >
    > {
      return KubernetesResourceService.getLatestMetricsByOwner({
        projectId: PROJECT_ID,
        kubernetesClusterId: CLUSTER_ID,
        ownerKind: ownerKind,
        staleAfter: ago(15),
      });
    }

    test("two same-named Deployments in two namespaces each add up their own pods", async () => {
      await upsert([
        deployment("checkout", 2, "shop"),
        deployment("checkout", 1, "payments"),
        pod("checkout-7d9f8b6c5-a1b2c", {
          namespace: "shop",
          owner: ["ReplicaSet", "checkout-7d9f8b6c5"],
        }),
        pod("checkout-7d9f8b6c5-d3e4f", {
          namespace: "shop",
          owner: ["ReplicaSet", "checkout-7d9f8b6c5"],
        }),
        pod("checkout-5c8d7f9b4-p1q2r", {
          namespace: "payments",
          owner: ["ReplicaSet", "checkout-5c8d7f9b4"],
        }),
      ]);
      await read([
        {
          pod: "checkout-7d9f8b6c5-a1b2c",
          namespace: "shop",
          cpu: 22,
          memoryMiB: 318,
          deployment: "checkout",
        },
        {
          pod: "checkout-7d9f8b6c5-d3e4f",
          namespace: "shop",
          cpu: 19,
          memoryMiB: 301,
          deployment: "checkout",
        },
        {
          pod: "checkout-5c8d7f9b4-p1q2r",
          namespace: "payments",
          cpu: 14,
          memoryMiB: 210,
          deployment: "checkout",
        },
      ]);

      const result: Map<
        string,
        { cpuPercent: number; memoryBytes: number; memoryPercent: number }
      > = await sums("Deployment");

      expect([...result.keys()].sort()).toEqual([
        "payments/checkout",
        "shop/checkout",
      ]);
      expect(result.get("shop/checkout")).toEqual({
        cpuPercent: 41,
        memoryBytes: (318 + 301) * 1024 * 1024,
        memoryPercent: 20.5,
      });
      expect(result.get("payments/checkout")).toEqual({
        cpuPercent: 14,
        memoryBytes: 210 * 1024 * 1024,
        memoryPercent: 7,
      });
      // Never the name alone, which would mix the two.
      expect(result.has("checkout")).toBe(false);
    });

    test("a StatefulSet's pods, read from their owner references, add up in their own namespace; a stale reading is left out", async () => {
      await upsert([
        pod("postgres-0", {
          namespace: "data",
          owner: ["StatefulSet", "postgres"],
        }),
        pod("postgres-1", {
          namespace: "data",
          owner: ["StatefulSet", "postgres"],
        }),
        pod("postgres-0", {
          namespace: "analytics",
          owner: ["StatefulSet", "postgres"],
        }),
      ]);
      await read([
        { pod: "postgres-0", namespace: "data", cpu: 28, memoryMiB: 1840 },
        // An hour old: past the fifteen minutes, so not "right now".
        {
          pod: "postgres-1",
          namespace: "data",
          cpu: 24,
          memoryMiB: 1712,
          minutesAgo: 60,
        },
        { pod: "postgres-0", namespace: "analytics", cpu: 5, memoryMiB: 400 },
      ]);

      const result: Map<
        string,
        { cpuPercent: number; memoryBytes: number; memoryPercent: number }
      > = await sums("StatefulSet");

      expect(result.get("data/postgres")?.cpuPercent).toBe(28);
      expect(result.get("analytics/postgres")?.cpuPercent).toBe(5);
    });

    test("a CronJob's runs' pods add up under the CronJob, in their own namespace", async () => {
      await upsert([
        pod("nightly-report-29013480-k2j4h", {
          namespace: "shop",
          owner: ["Job", "nightly-report-29013480"],
        }),
        pod("nightly-report-29013480-x9y8z", {
          namespace: "reports",
          owner: ["Job", "nightly-report-29013480"],
        }),
      ]);
      await read([
        {
          pod: "nightly-report-29013480-k2j4h",
          namespace: "shop",
          cpu: 9,
          memoryMiB: 120,
          cronJob: "nightly-report",
        },
        {
          pod: "nightly-report-29013480-x9y8z",
          namespace: "reports",
          cpu: 4,
          memoryMiB: 80,
          cronJob: "nightly-report",
        },
      ]);

      const result: Map<
        string,
        { cpuPercent: number; memoryBytes: number; memoryPercent: number }
      > = await sums("CronJob");

      expect(result.get("shop/nightly-report")?.cpuPercent).toBe(9);
      expect(result.get("reports/nightly-report")?.cpuPercent).toBe(4);
    });
  });

  /*
   * The hero counts each pod once, as kubectl's STATUS says it (#9537): a
   * pod ingest flagged critical is named in SQL by a JSON path that has to
   * agree with the rules' word for it (getKubernetesPodStatusBucket).
   */
  describe("the hero's pod counts", () => {
    function podIn(
      name: string,
      phase: string,
      containers: Array<Record<string, unknown>>,
      initContainers: Array<Record<string, unknown>> = [],
    ): ParsedKubernetesResource {
      return resource({
        kind: "Pod",
        name: name,
        phase: phase,
        resourceCreationTimestamp: ago(30),
        spec: { nodeName: "node-1", containers: [] } as unknown as JSONObject,
        status: {
          phase: phase,
          conditions: [
            {
              type: "Ready",
              status: phase === "Running" ? "True" : "False",
              reason: "",
              message: "",
              lastTransitionTime: ago(10).toISOString(),
            },
          ],
          containerStatuses: containers,
          initContainerStatuses: initContainers,
        } as unknown as JSONObject,
      });
    }

    function waiting(
      reason: string,
      name: string = "app",
    ): Record<string, unknown> {
      return {
        name: name,
        ready: false,
        restartCount: 4,
        state: "waiting",
        reason: reason,
        image: "app:1",
      };
    }

    function ended(
      reason: string,
      exitCode: number,
      name: string = "app",
    ): Record<string, unknown> {
      return {
        name: name,
        ready: false,
        restartCount: 0,
        state: "terminated",
        reason: reason,
        exitCode: exitCode,
        image: "app:1",
      };
    }

    const running: Record<string, unknown> = {
      name: "app",
      ready: true,
      restartCount: 0,
      state: "running",
      reason: "",
      image: "app:1",
    };

    test("names each pod that cannot run as the rules do, and counts the rest by phase", async () => {
      const pods: Array<ParsedKubernetesResource> = [
        podIn("web-1", "Running", [running]),
        podIn("web-2", "Running", [running]),
        podIn("web-3", "Running", [running]),
        podIn("crash-1", "Running", [waiting("CrashLoopBackOff")]),
        podIn("crash-2", "Running", [
          running,
          waiting("CrashLoopBackOff", "sidecar"),
        ]),
        podIn("pull-1", "Pending", [waiting("ImagePullBackOff")]),
        podIn(
          "init-crash",
          "Pending",
          [waiting("PodInitializing")],
          [waiting("CrashLoopBackOff", "migrate")],
        ),
        podIn(
          "init-error",
          "Pending",
          [waiting("PodInitializing")],
          [ended("Completed", 0, "wait"), ended("Error", 1, "migrate")],
        ),
        podIn("starting", "Pending", [waiting("ContainerCreating")]),
        podIn("failed", "Failed", [ended("Error", 1)]),
        podIn("done", "Succeeded", [ended("Completed", 0)]),
        podIn("lost", "Unknown", []),
      ];
      await upsert(pods);

      const summary: Awaited<
        ReturnType<typeof KubernetesResourceService.getInventorySummary>
      > = await KubernetesResourceService.getInventorySummary({
        projectId: PROJECT_ID,
        kubernetesClusterId: CLUSTER_ID,
      });

      expect(summary.podStatusCounts).toEqual({
        running: 3,
        pending: 1,
        failed: 1,
        succeeded: 1,
        unknown: 1,
        cannotRun: [
          { reason: "CrashLoopBackOff", count: 2 },
          { reason: "ImagePullBackOff", count: 1 },
          { reason: "Init:CrashLoopBackOff", count: 1 },
          { reason: "Init:Error", count: 1 },
        ],
      });

      // The SQL's word for each is the rules' word for it.
      const byRules: Map<string, number> = new Map<string, number>();
      for (const pod of pods) {
        const of: KubernetesPodStatusBucketOf =
          getKubernetesPodStatusBucket(pod);
        if (of.bucket === KubernetesPodStatusBucket.CannotRun) {
          byRules.set(of.reason || "", (byRules.get(of.reason || "") || 0) + 1);
        }
      }
      expect(
        new Map<string, number>(
          summary.podStatusCounts.cannotRun.map(
            (row: { reason: string; count: number }): [string, number] => {
              return [row.reason, row.count];
            },
          ),
        ),
      ).toEqual(byRules);

      // The phases are still the phases.
      expect(summary.podPhaseCounts).toEqual({
        running: 5,
        pending: 4,
        failed: 1,
        succeeded: 1,
        unknown: 1,
      });
    });

    test("leaves another cluster's and a deleted pod out", async () => {
      await upsert([
        podIn("crash-1", "Running", [waiting("CrashLoopBackOff")]),
      ]);
      await upsert(
        [podIn("crash-2", "Running", [waiting("CrashLoopBackOff")])],
        OTHER_CLUSTER_ID,
      );
      await upsert([podIn("crash-3", "Running", [waiting("ErrImagePull")])]);
      await database.query(
        `UPDATE "${schema}"."${TABLE}" SET "deletedAt" = now() WHERE "name" = 'crash-3'`,
      );

      const summary: Awaited<
        ReturnType<typeof KubernetesResourceService.getInventorySummary>
      > = await KubernetesResourceService.getInventorySummary({
        projectId: PROJECT_ID,
        kubernetesClusterId: CLUSTER_ID,
      });

      expect(summary.podStatusCounts.cannotRun).toEqual([
        { reason: "CrashLoopBackOff", count: 1 },
      ]);
    });
  });
});
