import KubernetesInventoryBatch from "../../FeatureSet/Telemetry/Utils/KubernetesInventoryBatch";
import KubernetesContainerService, {
  KubernetesPodRef,
  ParsedKubernetesContainer,
} from "Common/Server/Services/KubernetesContainerService";
import KubernetesResourceService, {
  KubernetesInventoryObjectRef,
  getKubernetesInventoryKey,
} from "Common/Server/Services/KubernetesResourceService";
import logger from "Common/Server/Utils/Logger";
import {
  ExtractedInventoryRecord,
  ParsedKubernetesResource,
} from "Common/Types/Kubernetes/KubernetesInventoryExtractor";
import { JSONObject } from "Common/Types/JSON";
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
 *   - a failure is logged and never thrown, and the rest is still written;
 *   - the Log row of a live object's record with a version waits for the
 *     batch to ask which objects are unchanged since their rows were last
 *     written in full: theirs go, and they are not written again; every
 *     other row is given back to be stored, and its object written.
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
  touched: Array<{
    clusterId: string;
    resources: Array<ParsedKubernetesResource>;
  }>;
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
// What the stood-in touchUnchanged finds unchanged: nothing, unless told.
let unchanged: ((resource: ParsedKubernetesResource) => boolean) | null;

beforeEach(() => {
  calls = {
    order: [],
    touched: [],
    upserted: [],
    deleted: [],
    podsDeleted: [],
    containers: [],
  };
  gone = null;
  unchanged = null;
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
    .spyOn(KubernetesResourceService, "touchUnchanged")
    .mockImplementation(
      async (data: {
        kubernetesClusterId: ObjectID;
        resources: Array<ParsedKubernetesResource>;
      }) => {
        calls.order.push(`touch:${data.kubernetesClusterId.toString()}`);
        calls.touched.push({
          clusterId: data.kubernetesClusterId.toString(),
          resources: data.resources,
        });
        return new Set(
          data.resources
            .filter((resource: ParsedKubernetesResource): boolean => {
              return unchanged ? unchanged(resource) : false;
            })
            .map((resource: ParsedKubernetesResource): string => {
              return getKubernetesInventoryKey(resource);
            }),
        );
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

// A record's Log row as the ingest walk built it: only its body is read here.
function logRow(body: string): JSONObject {
  return { body: body };
}

function bodiesOf(rows: Array<JSONObject>): Array<string> {
  return rows
    .map((row: JSONObject): string => {
      return row["body"] as string;
    })
    .sort();
}

// Add a record to the batch, holding its Log row when it may be held, as ingest does.
function addAndHold(
  batch: KubernetesInventoryBatch,
  clusterId: ObjectID,
  record: ExtractedInventoryRecord,
  body: string,
  stored: Array<JSONObject>,
): void {
  batch.add({ kubernetesClusterId: clusterId, record: record });
  if (KubernetesInventoryBatch.canHoldLogRow(record)) {
    batch.holdLogRow({
      kubernetesClusterId: clusterId,
      record: record,
      row: logRow(body),
    });
  } else {
    stored.push(logRow(body));
  }
}

function upsertedNames(): Array<string> {
  return calls.upserted
    .flatMap((u: { resources: Array<ParsedKubernetesResource> }) => {
      return u.resources;
    })
    .map((r: ParsedKubernetesResource): string => {
      return r.name;
    })
    .sort();
}

function all(): boolean {
  return true;
}

describe("KubernetesInventoryBatch: the Log rows of unchanged objects (#12488)", () => {
  test("a live object's record with a version may wait; a deletion, or a record with no version, never does", () => {
    expect(
      KubernetesInventoryBatch.canHoldLogRow(
        podRecord("web-0", "web:1", { resourceVersion: "41" }),
      ),
    ).toBe(true);
    expect(
      KubernetesInventoryBatch.canHoldLogRow(podRecord("web-0", "web:1")),
    ).toBe(false);
    expect(
      KubernetesInventoryBatch.canHoldLogRow(
        podRecord("web-0", "web:1", { resourceVersion: "" }),
      ),
    ).toBe(false);
    expect(
      KubernetesInventoryBatch.canHoldLogRow(
        podRecord("web-0", "web:1", { resourceVersion: null }),
      ),
    ).toBe(false);
    const deleted: ExtractedInventoryRecord = deletion(
      "Pod",
      "web-0",
      "web-0-uid",
    );
    deleted.resource.resourceVersion = "42";
    expect(KubernetesInventoryBatch.canHoldLogRow(deleted)).toBe(false);
  });

  test("a steady pull: every unchanged object is only touched, keeps no Log row and is not written again; its pod's containers are", async () => {
    unchanged = all;
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    const stored: Array<JSONObject> = [];
    for (let index: number = 0; index < 50; index++) {
      addAndHold(
        batch,
        CLUSTER_ID,
        podRecord(`web-${index}`, "web:1", { resourceVersion: `${index}` }),
        `web-${index}`,
        stored,
      );
    }

    const released: Array<JSONObject> = await batch.releaseLogRows({
      projectId: PROJECT_ID,
    });
    await flush(batch);

    expect(stored).toEqual([]);
    expect(released).toEqual([]);
    expect(calls.touched).toHaveLength(1);
    expect(calls.touched[0]!.resources).toHaveLength(50);
    expect(calls.upserted).toEqual([]);
    expect(calls.containers).toHaveLength(1);
    expect(calls.containers[0]!.containers).toHaveLength(50);
    expect(calls.order).toEqual([
      `touch:${CLUSTER_ID.toString()}`,
      `containers:${CLUSTER_ID.toString()}`,
    ]);
  });

  test("the objects that changed keep their Log rows and are written in full; the rest are only touched", async () => {
    unchanged = (resource: ParsedKubernetesResource): boolean => {
      return resource.name !== "web-3" && resource.name !== "web-7";
    };
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    const stored: Array<JSONObject> = [];
    for (let index: number = 0; index < 10; index++) {
      addAndHold(
        batch,
        CLUSTER_ID,
        podRecord(`web-${index}`, "web:1", { resourceVersion: `${index}` }),
        `web-${index}`,
        stored,
      );
    }

    const released: Array<JSONObject> = await batch.releaseLogRows({
      projectId: PROJECT_ID,
    });
    await flush(batch);

    expect(bodiesOf(released)).toEqual(["web-3", "web-7"]);
    expect(upsertedNames()).toEqual(["web-3", "web-7"]);
    expect(calls.containers[0]!.containers).toHaveLength(10);
    expect(calls.order).toEqual([
      `touch:${CLUSTER_ID.toString()}`,
      `upsert:${CLUSTER_ID.toString()}`,
      `containers:${CLUSTER_ID.toString()}`,
    ]);
  });

  test("only the live objects with a version are asked about; a deletion and a record without one are stored and written as they come", async () => {
    unchanged = all;
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    const stored: Array<JSONObject> = [];
    addAndHold(
      batch,
      CLUSTER_ID,
      podRecord("web-0", "web:1", { resourceVersion: "10" }),
      "web-0",
      stored,
    );
    addAndHold(
      batch,
      CLUSTER_ID,
      podRecord("legacy-0", "legacy:1"),
      "legacy-0",
      stored,
    );
    addAndHold(
      batch,
      CLUSTER_ID,
      deletion("Role", "pod-reader", "role-uid"),
      "pod-reader deleted",
      stored,
    );

    const released: Array<JSONObject> = await batch.releaseLogRows({
      projectId: PROJECT_ID,
    });
    await flush(batch);

    expect(
      calls.touched[0]!.resources.map((r: ParsedKubernetesResource) => {
        return r.name;
      }),
    ).toEqual(["web-0"]);
    expect(bodiesOf(stored)).toEqual(["legacy-0", "pod-reader deleted"]);
    expect(released).toEqual([]);
    expect(upsertedNames()).toEqual(["legacy-0"]);
    expect(calls.deleted[0]!.objects[0]!.name).toBe("pod-reader");
  });

  test("an object sent twice in a batch: only the rows of the version its row holds go; the other version's is stored", async () => {
    unchanged = (resource: ParsedKubernetesResource): boolean => {
      return resource.resourceVersion === "21";
    };
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    const stored: Array<JSONObject> = [];
    addAndHold(
      batch,
      CLUSTER_ID,
      podRecord("web-0", "web:1", { resourceVersion: "20" }),
      "web-0 at 20",
      stored,
    );
    addAndHold(
      batch,
      CLUSTER_ID,
      podRecord("web-0", "web:1", { resourceVersion: "21" }),
      "web-0 at 21",
      stored,
    );
    addAndHold(
      batch,
      CLUSTER_ID,
      podRecord("web-0", "web:1", { resourceVersion: "21" }),
      "web-0 at 21 again",
      stored,
    );

    const released: Array<JSONObject> = await batch.releaseLogRows({
      projectId: PROJECT_ID,
    });

    // The latest record, once.
    expect(
      calls.touched[0]!.resources.map((r: ParsedKubernetesResource) => {
        return r.resourceVersion;
      }),
    ).toEqual(["21"]);
    expect(bodiesOf(released)).toEqual(["web-0 at 20"]);
  });

  test("a record of another object of the name, at the same version, keeps its row", async () => {
    unchanged = all;
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    const stored: Array<JSONObject> = [];
    addAndHold(
      batch,
      CLUSTER_ID,
      podRecord("web-0", "web:1", { resourceVersion: "5", uid: "old-uid" }),
      "old web-0",
      stored,
    );
    addAndHold(
      batch,
      CLUSTER_ID,
      podRecord("web-0", "web:1", { resourceVersion: "5", uid: "new-uid" }),
      "new web-0",
      stored,
    );

    expect(
      bodiesOf(await batch.releaseLogRows({ projectId: PROJECT_ID })),
    ).toEqual(["old web-0"]);
  });

  test("an object that changed and was then deleted in one batch: every row is stored, and it is deleted", async () => {
    unchanged = all;
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    const stored: Array<JSONObject> = [];
    addAndHold(
      batch,
      CLUSTER_ID,
      podRecord("job-a", "job:1", { resourceVersion: "30" }),
      "job-a at 30",
      stored,
    );
    addAndHold(
      batch,
      CLUSTER_ID,
      deletion("Pod", "job-a", "job-a-uid"),
      "job-a deleted",
      stored,
    );

    const released: Array<JSONObject> = await batch.releaseLogRows({
      projectId: PROJECT_ID,
    });
    await flush(batch);

    // The deletion is the latest record: nothing is asked about.
    expect(calls.touched).toEqual([]);
    expect(bodiesOf([...stored, ...released])).toEqual([
      "job-a at 30",
      "job-a deleted",
    ]);
    expect(calls.upserted).toEqual([]);
    expect(calls.deleted[0]!.objects[0]!.name).toBe("job-a");
  });

  test("each cluster is asked about on its own", async () => {
    unchanged = (resource: ParsedKubernetesResource): boolean => {
      return resource.name === "web-0";
    };
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    const stored: Array<JSONObject> = [];
    addAndHold(
      batch,
      CLUSTER_ID,
      podRecord("web-0", "web:1", { resourceVersion: "1" }),
      "web-0 of one",
      stored,
    );
    addAndHold(
      batch,
      OTHER_CLUSTER_ID,
      podRecord("web-1", "web:1", { resourceVersion: "1" }),
      "web-1 of the other",
      stored,
    );

    const released: Array<JSONObject> = await batch.releaseLogRows({
      projectId: PROJECT_ID,
    });

    expect(
      calls.touched.map((t: { clusterId: string }) => {
        return t.clusterId;
      }),
    ).toEqual([CLUSTER_ID.toString(), OTHER_CLUSTER_ID.toString()]);
    expect(bodiesOf(released)).toEqual(["web-1 of the other"]);
  });

  test("a touch that fails is logged, and the batch is stored and written as it was before #12488", async () => {
    jest
      .spyOn(KubernetesResourceService, "touchUnchanged")
      .mockRejectedValue(new Error("canceling statement due to lock timeout"));
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    const stored: Array<JSONObject> = [];
    for (let index: number = 0; index < 3; index++) {
      addAndHold(
        batch,
        CLUSTER_ID,
        podRecord(`web-${index}`, "web:1", { resourceVersion: `${index}` }),
        `web-${index}`,
        stored,
      );
    }

    const released: Array<JSONObject> = await batch.releaseLogRows({
      projectId: PROJECT_ID,
    });
    await flush(batch);

    expect(bodiesOf(released)).toEqual(["web-0", "web-1", "web-2"]);
    expect(upsertedNames()).toEqual(["web-0", "web-1", "web-2"]);
    expect(loggedErrors.join("\n")).toContain(
      `Error writing unchanged KubernetesResource inventory for cluster ${CLUSTER_ID.toString()}: canceling statement due to lock timeout`,
    );
  });

  test("a batch flushed without being asked about writes every object in full", async () => {
    unchanged = all;
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    batch.add({
      kubernetesClusterId: CLUSTER_ID,
      record: podRecord("web-0", "web:1", { resourceVersion: "1" }),
    });

    await flush(batch);

    expect(calls.touched).toEqual([]);
    expect(upsertedNames()).toEqual(["web-0"]);
  });

  test("a batch gives its held rows back once: a second release gives none", async () => {
    const batch: KubernetesInventoryBatch = new KubernetesInventoryBatch();
    const stored: Array<JSONObject> = [];
    addAndHold(
      batch,
      CLUSTER_ID,
      podRecord("web-0", "web:1", { resourceVersion: "1" }),
      "web-0",
      stored,
    );

    expect(
      bodiesOf(await batch.releaseLogRows({ projectId: PROJECT_ID })),
    ).toEqual(["web-0"]);
    expect(await batch.releaseLogRows({ projectId: PROJECT_ID })).toEqual([]);
  });
});
