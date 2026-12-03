import DockerResourceService, {
  ParsedDockerContainer,
  ParsedDockerResource,
} from "../../../Server/Services/DockerResourceService";
import DockerSwarmResourceService from "../../../Server/Services/DockerSwarmResourceService";
import KubernetesContainerService from "../../../Server/Services/KubernetesContainerService";
import KubernetesResourceService, {
  KubernetesInventoryJson,
  getKubernetesInventoryJson,
} from "../../../Server/Services/KubernetesResourceService";
import PodmanResourceService from "../../../Server/Services/PodmanResourceService";
import { getCoalescedColumnsChangedSql } from "../../../Server/Utils/Database/InventoryUpsertChange";
import {
  ExtractedInventoryRecord,
  ParsedKubernetesResource,
  extractInventoryResource,
} from "../../../Types/Kubernetes/KubernetesInventoryExtractor";
import { JSONObject } from "../../../Types/JSON";
import { KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES } from "../../../Types/Kubernetes/Compliance/KubernetesComplianceSummary";
import ObjectID from "../../../Types/ObjectID";
import {
  PlainValue,
  toOtlpAnyValue,
} from "../../Helpers/KubernetesEventRecords";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * AN INVENTORY SNAPSHOT THAT SAYS THE SAME AGAIN WRITES ONLY THAT IT WAS
 * SEEN (#12344).
 *
 * The Kubernetes agent sends every object every five minutes, the Docker,
 * Podman and Swarm agents their whole inventory as often, and nearly all of
 * it says the same each time. Each upsert used to write every column of
 * every row on every snapshot: a Kubernetes row's spec and status - often
 * kilobytes, kept out of line in TOAST - again, with the WAL to match, and
 * updatedAt moved every time.
 *
 * These pin the statements with a fake manager.query: the hashes a
 * Kubernetes snapshot is compared by, the columns each upsert writes only
 * when they changed, the updatedAt that moves only then, and the cluster
 * whose inventory changed. KubernetesInventoryWritesPostgres runs them on a
 * migrated Postgres and counts what they write.
 */

type QueryFunction = (
  sql: string,
  parameters: Array<unknown>,
) => Promise<unknown>;

const PROJECT: ObjectID = new ObjectID("10000000-0000-4000-8000-000000000001");
const CLUSTER: ObjectID = new ObjectID("20000000-0000-4000-8000-000000000002");
const SEEN: Date = new Date("2026-12-03T12:00:00.000Z");

const WHITESPACE: RegExp = /\s+/g;
const QUOTES: RegExp = /"/g;
// updatedAt set to now() for every row: the last SET before the WHERE, or one before another.
const UNCONDITIONAL_UPDATED_AT: RegExp = /"updatedAt" = now\(\) (WHERE|,)/;
const SHA1_HEX: RegExp = /^[0-9a-f]{40}$/;

// The columns an upsert names identity by, or writes on every snapshot.
const IDENTITY_AND_SEEN: Array<string> = [
  "projectId",
  "kubernetesClusterId",
  "dockerHostId",
  "podmanHostId",
  "dockerSwarmClusterId",
  "kind",
  "namespaceKey",
  "name",
  "externalId",
  "podNamespaceKey",
  "podName",
  "lastSeenAt",
  "version",
];

let query: Mock<QueryFunction>;

function useQuery(service: { getRepository: () => unknown }): void {
  jest.spyOn(service, "getRepository").mockReturnValue({
    manager: { query },
  } as never);
}

beforeEach(() => {
  query = jest.fn<QueryFunction>().mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function collapsed(sql: string): string {
  return sql.replace(WHITESPACE, " ");
}

// The INSERT's own column list, read out of the statement it sent.
function insertColumns(sql: string): Array<string> {
  const start: number = sql.indexOf("INSERT INTO");
  const open: number = sql.indexOf("(", start);
  return sql
    .substring(open + 1, sql.indexOf(")", open))
    .split(",")
    .map((column: string): string => {
      return column.trim().replace(QUOTES, "");
    });
}

function upsertCall(): [string, Array<unknown>] {
  const call: [string, Array<unknown>] | undefined = query.mock.calls.find(
    (candidate: [string, Array<unknown>]): boolean => {
      return candidate[0].includes("INSERT INTO");
    },
  );
  expect(call).toBeDefined();
  return call!;
}

// The first row's value for a column of the INSERT.
function firstRowValue(column: string): unknown {
  const [sql, params] = upsertCall();
  const index: number = insertColumns(sql).indexOf(column);
  expect(index).toBeGreaterThanOrEqual(0);
  return params[index];
}

function pod(
  fields: Partial<ParsedKubernetesResource> = {},
): ParsedKubernetesResource {
  return {
    kind: "Pod",
    namespaceKey: "payments",
    name: "checkout-7d9f8c6b5d-x2k9p",
    uid: "9f1c2b3a-4d5e-6f70-8192-a3b4c5d6e7f8",
    phase: "Running",
    isReady: null,
    hasMemoryPressure: null,
    hasDiskPressure: null,
    hasPidPressure: null,
    labels: { app: "checkout", "pod-template-hash": "7d9f8c6b5d" },
    annotations: { "checksum/config": "4f1c0e" },
    ownerReferences: {
      items: [{ kind: "ReplicaSet", name: "checkout-7d9f8c6b5d", uid: "rs-1" }],
    } as unknown as JSONObject,
    spec: {
      nodeName: "node-1",
      containers: [{ name: "checkout", image: "registry/checkout:1.4.2" }],
    } as unknown as JSONObject,
    containerCount: 1,
    status: {
      phase: "Running",
      containerStatuses: [{ name: "checkout", restartCount: 0, ready: true }],
    } as unknown as JSONObject,
    lastSeenAt: SEEN,
    resourceCreationTimestamp: new Date("2026-12-01T08:00:00.000Z"),
    healthSeverity: null,
    ...fields,
  };
}

// A pod as the agent's k8sobjects receiver sends it, its maps in the order given.
function pulledPod(data: {
  labels: Record<string, string>;
  annotations: Record<string, string>;
  restartCount?: number | undefined;
  image?: string | undefined;
}): ParsedKubernetesResource {
  const object: PlainValue = {
    apiVersion: "v1",
    kind: "Pod",
    metadata: {
      name: "checkout-7d9f8c6b5d-x2k9p",
      namespace: "payments",
      uid: "9f1c2b3a-4d5e-6f70-8192-a3b4c5d6e7f8",
      creationTimestamp: "2026-12-01T08:00:00Z",
      labels: data.labels,
      annotations: data.annotations,
      ownerReferences: [
        { kind: "ReplicaSet", name: "checkout-7d9f8c6b5d", uid: "rs-1" },
      ],
    },
    spec: {
      nodeName: "node-1",
      serviceAccountName: "checkout",
      containers: [
        {
          name: "checkout",
          image: data.image || "registry/checkout:1.4.2",
          env: [
            { name: "MODE", value: "live" },
            { name: "REGION", value: "eu-west-1" },
          ],
        },
      ],
    },
    status: {
      phase: "Running",
      conditions: [
        {
          type: "Ready",
          status: "True",
          lastTransitionTime: "2026-12-01T08:01:00Z",
        },
      ],
      containerStatuses: [
        {
          name: "checkout",
          ready: true,
          restartCount: data.restartCount ?? 0,
          image: data.image || "registry/checkout:1.4.2",
          state: { running: { startedAt: "2026-12-01T08:00:30Z" } },
        },
      ],
    },
  };

  const record: ExtractedInventoryRecord | null = extractInventoryResource({
    resourceType: "pods",
    logBody: JSON.stringify(toOtlpAnyValue(object)),
    lastSeenAt: SEEN,
  });
  expect(record).not.toBeNull();
  return record!.resource;
}

describe("what a Kubernetes snapshot is compared by", () => {
  test("the same pod pulled again, its maps in another order, writes the same JSON and hashes", () => {
    const first: KubernetesInventoryJson = getKubernetesInventoryJson(
      pulledPod({
        labels: { app: "checkout", tier: "web", "pod-template-hash": "7d9f" },
        annotations: { "checksum/config": "4f1c0e", team: "payments" },
      }),
    );
    const second: KubernetesInventoryJson = getKubernetesInventoryJson(
      pulledPod({
        labels: { "pod-template-hash": "7d9f", tier: "web", app: "checkout" },
        annotations: { team: "payments", "checksum/config": "4f1c0e" },
      }),
    );

    expect(second).toEqual(first);
    expect(first.specFingerprint).toMatch(SHA1_HEX);
    expect(first.statusFingerprint).toMatch(SHA1_HEX);
    // Keys sorted, so the text itself is the same, not only the hash.
    expect(first.labels).toBe(
      '{"app":"checkout","pod-template-hash":"7d9f","tier":"web"}',
    );
  });

  test("a restart changes the status hash alone, a new image both", () => {
    const labels: Record<string, string> = { app: "checkout" };
    const annotations: Record<string, string> = { team: "payments" };
    const steady: KubernetesInventoryJson = getKubernetesInventoryJson(
      pulledPod({ labels, annotations }),
    );
    const restarted: KubernetesInventoryJson = getKubernetesInventoryJson(
      pulledPod({ labels, annotations, restartCount: 1 }),
    );
    const rolledOut: KubernetesInventoryJson = getKubernetesInventoryJson(
      pulledPod({ labels, annotations, image: "registry/checkout:1.4.3" }),
    );

    expect(restarted.specFingerprint).toBe(steady.specFingerprint);
    expect(restarted.statusFingerprint).not.toBe(steady.statusFingerprint);
    expect(rolledOut.specFingerprint).not.toBe(steady.specFingerprint);
    expect(rolledOut.statusFingerprint).not.toBe(steady.statusFingerprint);
  });

  test.each(["labels", "annotations", "ownerReferences", "spec"] as const)(
    "a change to the %s alone changes what the object declares, not its status",
    (column: "labels" | "annotations" | "ownerReferences" | "spec") => {
      const before: KubernetesInventoryJson = getKubernetesInventoryJson(pod());
      const after: KubernetesInventoryJson = getKubernetesInventoryJson(
        pod({ [column]: { changed: "yes" } as JSONObject }),
      );

      expect(after.specFingerprint).not.toBe(before.specFingerprint);
      expect(after.statusFingerprint).toBe(before.statusFingerprint);
    },
  );

  test("a value moved from one declared column to another is a change", () => {
    const asLabel: KubernetesInventoryJson = getKubernetesInventoryJson(
      pod({ labels: { a: "1" }, annotations: null }),
    );
    const asAnnotation: KubernetesInventoryJson = getKubernetesInventoryJson(
      pod({ labels: null, annotations: { a: "1" } }),
    );

    expect(asAnnotation.specFingerprint).not.toBe(asLabel.specFingerprint);
  });

  test("an absent map and an empty one differ, and a list keeps its order", () => {
    expect(
      getKubernetesInventoryJson(pod({ labels: null })).specFingerprint,
    ).not.toBe(getKubernetesInventoryJson(pod({ labels: {} })).specFingerprint);

    const twoContainers: Array<JSONObject> = [
      { name: "app", image: "app:1" },
      { name: "sidecar", image: "proxy:2" },
    ];
    expect(
      getKubernetesInventoryJson(
        pod({ spec: { containers: twoContainers } as unknown as JSONObject }),
      ).specFingerprint,
    ).not.toBe(
      getKubernetesInventoryJson(
        pod({
          spec: {
            containers: [...twoContainers].reverse(),
          } as unknown as JSONObject,
        }),
      ).specFingerprint,
    );
  });

  test("a date in the JSON is hashed by its time", () => {
    const at: (time: string) => string = (time: string): string => {
      return getKubernetesInventoryJson(
        pod({ status: { startedAt: new Date(time) } as unknown as JSONObject }),
      ).statusFingerprint;
    };

    expect(at("2026-12-01T08:00:00.000Z")).toBe(at("2026-12-01T08:00:00.000Z"));
    expect(at("2026-12-01T08:00:00.000Z")).not.toBe(
      at("2026-12-01T09:00:00.000Z"),
    );
  });
});

describe("KubernetesResourceService.bulkUpsert", () => {
  beforeEach(() => {
    useQuery(KubernetesResourceService);
  });

  async function upsert(
    resources: Array<ParsedKubernetesResource>,
  ): Promise<void> {
    await KubernetesResourceService.bulkUpsert({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      resources: resources,
    });
  }

  test("writes what an object declares, and its status, only when its hash changed", async () => {
    await upsert([pod()]);
    const sql: string = collapsed(upsertCall()[0]);

    for (const column of ["labels", "annotations", "ownerReferences", "spec"]) {
      expect(sql).toContain(
        `"${column}" = CASE WHEN EXCLUDED."specFingerprint" IS DISTINCT FROM "KubernetesResource"."specFingerprint" THEN EXCLUDED."${column}" ELSE "KubernetesResource"."${column}" END`,
      );
    }
    expect(sql).toContain(
      `"status" = CASE WHEN EXCLUDED."statusFingerprint" IS DISTINCT FROM "KubernetesResource"."statusFingerprint" THEN EXCLUDED."status" ELSE "KubernetesResource"."status" END`,
    );
    expect(sql).toContain(
      `"specChangedAt" = CASE WHEN EXCLUDED."specFingerprint" IS DISTINCT FROM "KubernetesResource"."specFingerprint" THEN now() ELSE "KubernetesResource"."specChangedAt" END`,
    );
  });

  test("moves lastSeenAt on every snapshot, and updatedAt only when something it writes changed", async () => {
    await upsert([pod()]);
    const [rawSql] = upsertCall();
    const sql: string = collapsed(rawSql);

    expect(sql).toContain(`"lastSeenAt" = EXCLUDED."lastSeenAt"`);
    expect(sql).not.toMatch(UNCONDITIONAL_UPDATED_AT);
    expect(sql).toContain(
      `"updatedAt" = CASE WHEN EXCLUDED."specFingerprint" IS DISTINCT FROM "KubernetesResource"."specFingerprint" OR EXCLUDED."statusFingerprint" IS DISTINCT FROM "KubernetesResource"."statusFingerprint"`,
    );

    /*
     * Every column the snapshot writes is in that test: a column added to
     * the INSERT and left out of it would stop moving updatedAt.
     */
    const hashed: Array<string> = [
      "labels",
      "annotations",
      "ownerReferences",
      "spec",
      "status",
      "specFingerprint",
      "statusFingerprint",
    ];
    /*
     * Which version of the object the row holds, when it was written in
     * full and the refresh interval its agent says (#12488) are the
     * server's own bookkeeping, which no one reads: written on every
     * snapshot, as lastSeenAt is, and never a reason to move updatedAt.
     */
    const bookkeeping: Array<string> = [
      "resourceVersion",
      "snapshotWrittenAt",
      "refreshIntervalMinutes",
    ];
    for (const column of bookkeeping) {
      expect(sql).toContain(`"${column}" = EXCLUDED."${column}"`);
      expect(sql).not.toContain(
        `EXCLUDED."${column}" IS DISTINCT FROM "KubernetesResource"."${column}"`,
      );
    }
    for (const column of insertColumns(rawSql)) {
      if (
        IDENTITY_AND_SEEN.includes(column) ||
        hashed.includes(column) ||
        bookkeeping.includes(column)
      ) {
        continue;
      }
      expect(sql).toContain(
        `EXCLUDED."${column}" IS DISTINCT FROM "KubernetesResource"."${column}"`,
      );
      expect(sql).toContain(`"${column}" = EXCLUDED."${column}"`);
    }
  });

  test("sends the JSON with its keys sorted, and both hashes", async () => {
    const resource: ParsedKubernetesResource = pod({
      labels: { tier: "web", app: "checkout" },
    });
    await upsert([resource]);
    const json: KubernetesInventoryJson = getKubernetesInventoryJson(resource);

    expect(firstRowValue("labels")).toBe('{"app":"checkout","tier":"web"}');
    expect(firstRowValue("spec")).toBe(json.spec);
    expect(firstRowValue("status")).toBe(json.status);
    expect(firstRowValue("specFingerprint")).toBe(json.specFingerprint);
    expect(firstRowValue("statusFingerprint")).toBe(json.statusFingerprint);
  });

  test("leaves the cluster alone when every row was only seen again", async () => {
    query.mockResolvedValueOnce([
      { inventoryChanged: false },
      { inventoryChanged: false },
    ]);

    await upsert([pod(), pod({ name: "checkout-7d9f8c6b5d-q8w2e" })]);

    expect(query).toHaveBeenCalledTimes(1);
  });

  test("marks the cluster's inventory changed once, when an object appeared or what one declares changed, and its compliance due (#12345)", async () => {
    const pods: Array<ParsedKubernetesResource> = [];
    for (let index: number = 0; index < 600; index++) {
      pods.push(pod({ name: `checkout-${index}` }));
    }
    // Two statements of 500 and 100; the second wrote a change.
    query
      .mockResolvedValueOnce([{ inventoryChanged: false }])
      .mockResolvedValueOnce([
        { inventoryChanged: false },
        { inventoryChanged: true },
      ]);

    await upsert(pods);

    expect(query).toHaveBeenCalledTimes(3);
    const [mark, params] = query.mock.calls[2]!;
    /*
     * Due no sooner than the refresh interval after its last scoring, and
     * never later than it was due already.
     */
    expect(collapsed(mark)).toBe(
      `UPDATE "KubernetesCluster" SET "inventoryChangedAt" = now(), "complianceSummaryDueAt" = LEAST( "complianceSummaryDueAt", GREATEST( now(), "complianceSummaryRefreshedAt" + make_interval(mins => $2::int) ) ) WHERE "_id" = $1`,
    );
    expect(params).toEqual([
      CLUSTER.toString(),
      KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES,
    ]);
  });

  test("says a row changed the inventory when it is new or what it declares changed, or a node's status did", async () => {
    await upsert([pod()]);

    expect(collapsed(upsertCall()[0])).toContain(
      `RETURNING ( "specChangedAt" = now() OR ("kind" = 'Node' AND "updatedAt" = now()) ) AS "inventoryChanged"`,
    );
  });

  test("the stale sweep marks the cluster's inventory changed when it removed an object", async () => {
    query.mockResolvedValueOnce([[], 3]);

    const removed: number =
      await KubernetesResourceService.deleteStaleForCluster({
        kubernetesClusterId: CLUSTER,
        olderThan: SEEN,
      });

    expect(removed).toBe(3);
    expect(query).toHaveBeenCalledTimes(2);
    expect(collapsed(query.mock.calls[1]![0])).toBe(
      `UPDATE "KubernetesCluster" SET "inventoryChangedAt" = now(), "complianceSummaryDueAt" = LEAST( "complianceSummaryDueAt", GREATEST( now(), "complianceSummaryRefreshedAt" + make_interval(mins => $2::int) ) ) WHERE "_id" = $1`,
    );
  });

  test("a stale sweep that removed nothing leaves the cluster alone", async () => {
    query.mockResolvedValueOnce([[], 0]);

    await KubernetesResourceService.deleteStaleForCluster({
      kubernetesClusterId: CLUSTER,
      olderThan: SEEN,
    });

    expect(query).toHaveBeenCalledTimes(1);
  });
});

describe("KubernetesContainerService.bulkUpsert", () => {
  test("moves lastSeenAt on every snapshot, and updatedAt only when something it writes changed", async () => {
    useQuery(KubernetesContainerService);

    await KubernetesContainerService.bulkUpsert({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      containers: [
        {
          podNamespaceKey: "payments",
          podName: "checkout-7d9f8c6b5d-x2k9p",
          name: "checkout",
          image: "registry/checkout:1.4.2",
          state: "running",
          reason: null,
          isReady: true,
          restartCount: 0,
          memoryLimitBytes: 512 * 1024 * 1024,
          lastSeenAt: SEEN,
        },
      ],
    });

    const [rawSql] = upsertCall();
    const sql: string = collapsed(rawSql);
    expect(sql).toContain(`"lastSeenAt" = EXCLUDED."lastSeenAt"`);
    expect(sql).not.toMatch(UNCONDITIONAL_UPDATED_AT);
    expect(sql).toContain(`"updatedAt" = CASE WHEN`);

    for (const column of insertColumns(rawSql)) {
      if (IDENTITY_AND_SEEN.includes(column)) {
        continue;
      }
      expect(sql).toContain(
        `EXCLUDED."${column}" IS DISTINCT FROM "KubernetesContainer"."${column}"`,
      );
      expect(sql).toContain(`"${column}" = EXCLUDED."${column}"`);
    }
  });
});

describe.each([
  {
    label: "Docker",
    table: "DockerResource",
    service: DockerResourceService,
    upsert: async (): Promise<void> => {
      await DockerResourceService.bulkUpsert({
        projectId: PROJECT,
        dockerHostId: CLUSTER,
        resources: [snapshotContainer()],
      });
    },
    scrape: async (): Promise<void> => {
      await DockerResourceService.bulkUpsertContainers({
        projectId: PROJECT,
        dockerHostId: CLUSTER,
        containers: [scrapedContainer()],
      });
    },
  },
  {
    label: "Podman",
    table: "PodmanResource",
    service: PodmanResourceService,
    upsert: async (): Promise<void> => {
      await PodmanResourceService.bulkUpsert({
        projectId: PROJECT,
        podmanHostId: CLUSTER,
        resources: [snapshotContainer()],
      });
    },
    scrape: async (): Promise<void> => {
      await PodmanResourceService.bulkUpsertContainers({
        projectId: PROJECT,
        podmanHostId: CLUSTER,
        containers: [scrapedContainer()],
      });
    },
  },
])(
  "$label's inventory upserts",
  (data: {
    label: string;
    table: string;
    service: { getRepository: () => unknown };
    upsert: () => Promise<void>;
    scrape: () => Promise<void>;
  }) => {
    beforeEach(() => {
      useQuery(data.service);
    });

    test("a snapshot writes labels only when they changed, and moves updatedAt only then", async () => {
      await data.upsert();
      const [rawSql] = upsertCall();
      const sql: string = collapsed(rawSql);

      expect(sql).toContain(
        `"labels" = CASE WHEN EXCLUDED."labels" IS NULL OR EXCLUDED."labels" = "${data.table}"."labels" THEN "${data.table}"."labels" ELSE EXCLUDED."labels" END`,
      );
      expect(sql).toContain(`"lastSeenAt" = EXCLUDED."lastSeenAt"`);
      expect(sql).not.toMatch(UNCONDITIONAL_UPDATED_AT);

      const written: Array<string> = insertColumns(rawSql).filter(
        (column: string): boolean => {
          return !IDENTITY_AND_SEEN.includes(column);
        },
      );
      expect(written).toEqual([
        "containerId",
        "imageName",
        "state",
        "labels",
        "resourceCreationTimestamp",
      ]);
      expect(sql).toContain(
        collapsed(
          `"updatedAt" = CASE WHEN ${getCoalescedColumnsChangedSql({
            table: data.table,
            columns: written,
          })} THEN now() ELSE "${data.table}"."updatedAt" END`,
        ),
      );
    });

    test("a scrape keeps the labels the row holds already, rather than merging them into a copy", async () => {
      await data.scrape();
      const sql: string = collapsed(upsertCall()[0]);

      const kept: string = `WHEN jsonb_typeof("${data.table}"."labels") = 'object' AND "${data.table}"."labels" @> EXCLUDED."labels" THEN "${data.table}"."labels"`;
      const merged: string = `THEN "${data.table}"."labels" || EXCLUDED."labels"`;
      expect(sql).toContain(kept);
      expect(sql).toContain(merged);
      // A recreated container's labels still replace the old ones first.
      expect(
        sql.indexOf(
          `lower(left(EXCLUDED."containerId", 12)) <> lower(left("${data.table}"."containerId", 12)) THEN EXCLUDED."labels"`,
        ),
      ).toBeLessThan(sql.indexOf(kept));
      expect(sql.indexOf(kept)).toBeLessThan(sql.indexOf(merged));
    });
  },
);

function snapshotContainer(): ParsedDockerResource {
  return {
    kind: "Container",
    name: "compose-postgres-1",
    containerId: "1b09d4df414d",
    imageName: "postgres:16",
    state: "running",
    labels: { "com.docker.compose.service": "postgres" },
    resourceCreationTimestamp: SEEN,
    lastSeenAt: SEEN,
  };
}

function scrapedContainer(): ParsedDockerContainer {
  return {
    containerName: "compose-postgres-1",
    containerId: "1b09d4df414d",
    imageName: "postgres:16",
    state: "running",
    cpuPercent: 1.5,
    memoryBytes: 1024,
    observedAt: SEEN,
    labels: { "com.docker.compose.service": "postgres" },
    startedAt: SEEN,
  };
}

describe("DockerSwarmResourceService.bulkUpsert", () => {
  test("writes attributes only when they changed, and moves updatedAt only when something it writes did", async () => {
    useQuery(DockerSwarmResourceService);

    await DockerSwarmResourceService.bulkUpsert({
      projectId: PROJECT,
      dockerSwarmClusterId: CLUSTER,
      resources: [
        {
          kind: "Service",
          externalId: "service/k3x9",
          name: "shop_web",
          state: null,
          role: null,
          serviceMode: "replicated",
          desiredReplicas: 3,
          runningReplicas: 3,
          image: "shop/web:2.1",
          stackName: "shop",
          serviceName: "shop_web",
          nodeHostname: null,
          driver: null,
          isReady: true,
          attributes: { ports: "*:80->80/tcp", updateState: "completed" },
          lastSeenAt: SEEN,
        },
      ],
    });

    const [rawSql] = upsertCall();
    const sql: string = collapsed(rawSql);
    expect(sql).toContain(
      `"attributes" = CASE WHEN EXCLUDED."attributes" IS NULL OR EXCLUDED."attributes" = "DockerSwarmResource"."attributes" THEN "DockerSwarmResource"."attributes" ELSE EXCLUDED."attributes" END`,
    );
    expect(sql).toContain(`"lastSeenAt" = EXCLUDED."lastSeenAt"`);
    expect(sql).not.toMatch(UNCONDITIONAL_UPDATED_AT);
    expect(sql).toContain(
      collapsed(
        `"updatedAt" = CASE WHEN ${getCoalescedColumnsChangedSql({
          table: "DockerSwarmResource",
          // Its identity is the kind and externalId; its name is written.
          columns: insertColumns(rawSql).filter((column: string): boolean => {
            return ![
              "projectId",
              "dockerSwarmClusterId",
              "kind",
              "externalId",
              "lastSeenAt",
              "version",
            ].includes(column);
          }),
        })} THEN now() ELSE "DockerSwarmResource"."updatedAt" END`,
      ),
    );
  });
});

describe("getCoalescedColumnsChangedSql", () => {
  test("a column changed when the snapshot brought a value the row does not hold", () => {
    expect(
      collapsed(
        getCoalescedColumnsChangedSql({
          table: "DockerResource",
          columns: ["state", "labels"],
        }),
      ),
    ).toBe(
      `(EXCLUDED."state" IS NOT NULL AND EXCLUDED."state" IS DISTINCT FROM "DockerResource"."state") OR (EXCLUDED."labels" IS NOT NULL AND EXCLUDED."labels" IS DISTINCT FROM "DockerResource"."labels")`,
    );
  });
});
