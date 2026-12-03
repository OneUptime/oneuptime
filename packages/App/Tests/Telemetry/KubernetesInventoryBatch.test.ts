import KubernetesInventoryBatch from "../../FeatureSet/Telemetry/Utils/KubernetesInventoryBatch";
import KubernetesContainerService, {
  KubernetesPodRef,
  ParsedKubernetesContainer,
} from "Common/Server/Services/KubernetesContainerService";
import KubernetesResourceService, {
  KubernetesInventoryObjectRef,
} from "Common/Server/Services/KubernetesResourceService";
import logger from "Common/Server/Utils/Logger";
import {
  ExtractedInventoryRecord,
  ParsedKubernetesResource,
} from "Common/Types/Kubernetes/KubernetesInventoryExtractor";
import ObjectID from "Common/Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHAT A BATCH OF K8SOBJECTS RECORDS WRITES TO THE INVENTORY (#12488).
 *
 * The services are stood in for; what is read is what each is asked to
 * write, and in which order:
 *
 *   - an object sent twice in a batch - a watch sends one for each change -
 *     is written once, as its latest record says: two rows of one key in
 *     one INSERT ... ON CONFLICT fail the whole statement;
 *   - a watch's DELETED record deletes the object's row, by its key and
 *     uid, after the batch's upserts, and is never upserted; the pods that
 *     went take their containers with them, the ones that did not keep
 *     theirs;
 *   - containers are written after their pods, from each pod's latest
 *     record, on the cluster the pods were written to;
 *   - a failure is logged and never thrown, and the rest is still written.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const CLUSTER_ID: ObjectID = ObjectID.generate();
const OTHER_CLUSTER_ID: ObjectID = ObjectID.generate();
const SEEN_AT: Date = new Date("2026-12-03T12:00:00.000Z");

function resource(
  kind: string,
  name: string,
  overrides: Partial<ParsedKubernetesResource> = {},
): ParsedKubernetesResource {
  return {
    kind,
    namespaceKey: kind === "ClusterRole" ? "" : "payments",
    name,
    uid: `${name}-uid`,
    phase: kind === "Pod" ? "Running" : null,
    isReady: null,
    hasMemoryPressure: null,
    hasDiskPressure: null,
    hasPidPressure: null,
    labels: null,
    annotations: null,
    ownerReferences: null,
    spec: null,
    containerCount: kind === "Pod" ? 1 : null,
    status: null,
    lastSeenAt: SEEN_AT,
    resourceCreationTimestamp: null,
    healthSeverity: null,
    ...overrides,
  };
}

function podRecord(
  name: string,
  image: string,
  overrides: Partial<ParsedKubernetesResource> = {},
): ExtractedInventoryRecord {
  return {
    resource: resource("Pod", name, overrides),
    containers: [
      {
        podNamespaceKey: "payments",
        podName: name,
        name: "app",
        image: image,
        state: "running",
        reason: null,
        isReady: true,
        restartCount: 0,
        memoryLimitBytes: null,
        lastSeenAt: SEEN_AT,
      },
    ],
    deleted: false,
  };
}

function deletion(
  kind: string,
  name: string,
  uid: string | null,
): ExtractedInventoryRecord {
  return {
    resource: resource(kind, name, { uid }),
    containers: [],
    deleted: true,
  };
}

interface Calls {
  order: Array<string>;
  upserted: Array<{
    clusterId: string;
    resources: Array<ParsedKubernetesResource>;
  }>;
  deleted: Array<{
    clusterId: string;
    objects: Array<KubernetesInventoryObjectRef>;
  }>;
  podsDeleted: Array<{ clusterId: string; pods: Array<KubernetesPodRef> }>;
  containers: Array<{
    clusterId: string;
    containers: Array<ParsedKubernetesContainer>;
  }>;
}

let calls: Calls;
// What the stood-in deleteObjects says went: every object asked, unless told.
let gone:
  | ((
      objects: Array<KubernetesInventoryObjectRef>,
    ) => Array<KubernetesInventoryObjectRef>)
  | null;
let loggedErrors: Array<string>;

beforeEach(() => {
  calls = {
    order: [],
    upserted: [],
    deleted: [],
    podsDeleted: [],
    containers: [],
  };
  gone = null;
  loggedErrors = [];
  jest.spyOn(logger, "error").mockImplementation((message: unknown) => {
    loggedErrors.push(String(message));
    return undefined as never;
  });
  jest
    .spyOn(KubernetesResourceService, "bulkUpsert")
    .mockImplementation(
      async (data: {
        kubernetesClusterId: ObjectID;
        resources: Array<ParsedKubernetesResource>;
      }) => {
        calls.order.push(`upsert:${data.kubernetesClusterId.toString()}`);
        calls.upserted.push({
          clusterId: data.kubernetesClusterId.toString(),
          resources: data.resources,
        });
      },
    );
  jest
    .spyOn(KubernetesResourceService, "deleteObjects")
    .mockImplementation(
      async (data: {
        kubernetesClusterId: ObjectID;
        objects: Array<KubernetesInventoryObjectRef>;
      }) => {
        calls.order.push(`delete:${data.kubernetesClusterId.toString()}`);
        calls.deleted.push({
          clusterId: data.kubernetesClusterId.toString(),
          objects: data.objects,
        });
        return gone ? gone(data.objects) : data.objects;
      },
    );
  jest
    .spyOn(KubernetesContainerService, "deleteForPods")
    .mockImplementation(
      async (data: {
        kubernetesClusterId: ObjectID;
        pods: Array<KubernetesPodRef>;
      }) => {
        calls.order.push(`deletePods:${data.kubernetesClusterId.toString()}`);
        calls.podsDeleted.push({
          clusterId: data.kubernetesClusterId.toString(),
          pods: data.pods,
        });
        return data.pods.length;
      },
    );
  jest
    .spyOn(KubernetesContainerService, "bulkUpsert")
    .mockImplementation(
      async (data: {
        kubernetesClusterId: ObjectID;
        containers: Array<ParsedKubernetesContainer>;
      }) => {
        calls.order.push(`containers:${data.kubernetesClusterId.toString()}`);
        calls.containers.push({
          clusterId: data.kubernetesClusterId.toString(),
          containers: data.containers,
        });
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

// writeForDiscoveredResource as it is when the cluster is still there.
async function writeToCluster(
  clusterIdStr: string,
  write: (kubernetesClusterId: ObjectID) => Promise<void>,
): Promise<string> {
  await write(new ObjectID(clusterIdStr));
  return clusterIdStr;
}

async function flush(batch: KubernetesInventoryBatch): Promise<void> {
  await batch.flush({ projectId: PROJECT_ID, write: writeToCluster });
}

describe("KubernetesInventoryBatch", () => {
  test("an empty batch writes nothing", async () => {
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    expect(batch.isEmpty()).toBe(true);

    await flush(batch);

    expect(calls.order).toEqual([]);
  });

  test("an object sent twice in a batch is written once, as its latest record says", async () => {
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("web-0", "web:1"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("web-1", "web:1"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("web-0", "web:2", { phase: "Pending" }),
    });

    await flush(batch);

    expect(calls.upserted).toHaveLength(1);
    const written: Array<ParsedKubernetesResource> =
      calls.upserted[0]!.resources;
    expect(
      written
        .map((r: ParsedKubernetesResource) => {
          return r.name;
        })
        .sort(),
    ).toEqual(["web-0", "web-1"]);
    expect(
      written.find((r: ParsedKubernetesResource) => {
        return r.name === "web-0";
      })!.phase,
    ).toBe("Pending");

    // The containers are the latest record's, once each.
    expect(calls.containers).toHaveLength(1);
    expect(
      calls.containers[0]!.containers.map((c: ParsedKubernetesContainer) => {
        return `${c.podName}:${c.image}`;
      }).sort(),
    ).toEqual(["web-0:web:2", "web-1:web:1"]);
    expect(calls.order).toEqual([
      `upsert:${CLUSTER_ID.toString()}`,
      `containers:${CLUSTER_ID.toString()}`,
    ]);
  });

  test("two objects whose names clamp to the same key are one row: the upsert never meets a key twice", async () => {
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    const long: string = "x".repeat(600);
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord(`${long}-a`, "a:1"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord(`${long}-b`, "b:1"),
    });

    await flush(batch);

    expect(calls.upserted[0]!.resources).toHaveLength(1);
    expect(calls.upserted[0]!.resources[0]!.name).toBe(`${long}-b`);
  });

  test("a DELETED record deletes the object by its key and uid, after the upserts, and is never upserted", async () => {
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("web-0", "web:1"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: deletion("ClusterRole", "ci-deployer", "cr-uid-1"),
    });

    await flush(batch);

    expect(
      calls.upserted[0]!.resources.map((r: ParsedKubernetesResource) => {
        return r.name;
      }),
    ).toEqual(["web-0"]);
    expect(calls.deleted).toEqual([
      {
        clusterId: CLUSTER_ID.toString(),
        objects: [
          {
            kind: "ClusterRole",
            namespaceKey: "",
            name: "ci-deployer",
            uid: "cr-uid-1",
          },
        ],
      },
    ]);
    expect(calls.order).toEqual([
      `upsert:${CLUSTER_ID.toString()}`,
      `delete:${CLUSTER_ID.toString()}`,
      `containers:${CLUSTER_ID.toString()}`,
    ]);
    // A ClusterRole has no containers to delete.
    expect(calls.podsDeleted).toEqual([]);
  });

  test("an object changed and then deleted in one batch is deleted; one deleted and made again is written", async () => {
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("job-a", "job:1"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: deletion("Pod", "job-a", "job-a-uid"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: deletion("Pod", "web-0", "web-0-old-uid"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("web-0", "web:2", { uid: "web-0-new-uid" }),
    });

    await flush(batch);

    expect(
      calls.upserted[0]!.resources.map((r: ParsedKubernetesResource) => {
        return `${r.name}:${r.uid}`;
      }),
    ).toEqual(["web-0:web-0-new-uid"]);
    expect(
      calls.deleted[0]!.objects.map((o: KubernetesInventoryObjectRef) => {
        return `${o.name}:${o.uid}`;
      }),
    ).toEqual(["job-a:job-a-uid"]);
    expect(
      calls.containers[0]!.containers.map((c: ParsedKubernetesContainer) => {
        return c.podName;
      }),
    ).toEqual(["web-0"]);
  });

  test("the pods that went take their containers; a pod whose row held another object of its name keeps them", async () => {
    gone = (
      objects: Array<KubernetesInventoryObjectRef>,
    ): Array<KubernetesInventoryObjectRef> => {
      // web-1's row holds the pod made since, under another uid: it stays.
      return objects.filter((o: KubernetesInventoryObjectRef) => {
        return o.name !== "web-1";
      });
    };
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: deletion("Pod", "web-0", "web-0-uid"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: deletion("Pod", "web-1", "web-1-old-uid"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: deletion("Deployment", "web", "web-uid"),
    });

    await flush(batch);

    expect(calls.upserted).toEqual([]);
    expect(calls.podsDeleted).toEqual([
      {
        clusterId: CLUSTER_ID.toString(),
        pods: [{ podNamespaceKey: "payments", podName: "web-0" }],
      },
    ]);
    expect(calls.containers).toEqual([]);
    expect(calls.order).toEqual([
      `delete:${CLUSTER_ID.toString()}`,
      `deletePods:${CLUSTER_ID.toString()}`,
    ]);
  });

  test("each cluster is written on its own", async () => {
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("web-0", "web:1"),
    });
    batch.add({
      kubernetesClusterId: OTHER_CLUSTER_ID,
      record: podRecord("web-0", "web:9"),
    });

    await flush(batch);

    expect(
      calls.upserted.map((u: { clusterId: string }) => {
        return u.clusterId;
      }),
    ).toEqual([CLUSTER_ID.toString(), OTHER_CLUSTER_ID.toString()]);
    expect(
      calls.containers.map(
        (c: {
          clusterId: string;
          containers: Array<ParsedKubernetesContainer>;
        }) => {
          return `${c.clusterId}:${c.containers[0]!.image}`;
        },
      ),
    ).toEqual([
      `${CLUSTER_ID.toString()}:web:1`,
      `${OTHER_CLUSTER_ID.toString()}:web:9`,
    ]);
  });

  test("deletions and containers go to the cluster the objects landed on, when the write moved to another", async () => {
    const replacement: ObjectID = ObjectID.generate();
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("web-0", "web:1"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: deletion("Pod", "web-9", "web-9-uid"),
    });

    await batch.flush({
      projectId: PROJECT_ID,
      write: async (
        clusterIdStr: string,
        write: (kubernetesClusterId: ObjectID) => Promise<void>,
      ): Promise<string> => {
        // The cluster was deleted and found again under another id.
        const landedOn: string =
          clusterIdStr === CLUSTER_ID.toString()
            ? replacement.toString()
            : clusterIdStr;
        await write(new ObjectID(landedOn));
        return landedOn;
      },
    });

    expect(calls.order).toEqual([
      `upsert:${replacement.toString()}`,
      `delete:${replacement.toString()}`,
      `deletePods:${replacement.toString()}`,
      `containers:${replacement.toString()}`,
    ]);
  });

  test("a write that says nowhere it landed leaves the cluster as it was", async () => {
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("web-0", "web:1"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: deletion("Pod", "web-9", "web-9-uid"),
    });

    await batch.flush({
      projectId: PROJECT_ID,
      write: async (
        clusterIdStr: string,
        write: (kubernetesClusterId: ObjectID) => Promise<void>,
      ): Promise<void> => {
        await write(new ObjectID(clusterIdStr));
      },
    });

    expect(calls.deleted[0]!.clusterId).toBe(CLUSTER_ID.toString());
  });

  test("a failure is logged, never thrown, and the rest is still written", async () => {
    jest
      .spyOn(KubernetesResourceService, "bulkUpsert")
      .mockRejectedValue(new Error("deadlock detected"));
    jest
      .spyOn(KubernetesResourceService, "deleteObjects")
      .mockRejectedValue(new Error("connection reset"));
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("web-0", "web:1"),
    });
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: deletion("Pod", "web-9", "web-9-uid"),
    });

    await expect(flush(batch)).resolves.toBeUndefined();

    expect(calls.containers).toHaveLength(1);
    const logged: string = loggedErrors.join("\n");
    expect(logged).toContain(
      `Error upserting KubernetesResource inventory for cluster ${CLUSTER_ID.toString()}: deadlock detected`,
    );
    expect(logged).toContain(
      `Error deleting KubernetesResource inventory for cluster ${CLUSTER_ID.toString()}: connection reset`,
    );
  });
});
