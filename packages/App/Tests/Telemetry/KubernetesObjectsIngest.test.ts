/*
 * PasswordHash has a known, pre-existing TS5.9 compile failure under
 * ts-jest (Buffer vs BinaryLike) that breaks every suite whose import
 * graph reaches it — including all full-loop telemetry suites. Nothing in
 * this suite touches password hashing; stub the module before the service
 * import graph drags it into compilation.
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
import KubernetesContainerService, {
  KubernetesPodRef,
  ParsedKubernetesContainer,
} from "Common/Server/Services/KubernetesContainerService";
import KubernetesResourceService, {
  KubernetesInventoryObjectRef,
  getKubernetesInventoryKey,
} from "Common/Server/Services/KubernetesResourceService";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { JSONObject } from "Common/Types/JSON";
import {
  KUBECTL_LAST_APPLIED_ANNOTATION,
  ParsedKubernetesResource,
} from "Common/Types/Kubernetes/KubernetesInventoryExtractor";
import {
  PlainValue,
  toOtlpAnyValue,
} from "Common/Tests/Helpers/KubernetesEventRecords";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * WHAT INGEST MAKES OF A PULLED OR WATCHED KUBERNETES OBJECT (#12488).
 *
 * The REAL OTLP walk (processLogsFromQueue), every backend touchpoint
 * stood in for, with the agent's k8sobjects records - an object pulled
 * (its body the object) or watched (its body the watch event,
 * {type, object}) - and what ingest hands the log writer and the
 * inventory:
 *
 *   - a watch's DELETED record deletes the object's row, by its key and
 *     uid, and is never stored as a live object; it stays in Logs;
 *   - an object a watch sends twice in one batch is written once, as its
 *     latest record says, so the batch's upsert never meets a row twice;
 *   - an agent that pulls every object (every chart released so far) is
 *     written as before;
 *   - an object whose row already holds the version a record says, written
 *     in full less than about an hour ago, is only touched, and its record
 *     keeps no Log row - but a ClusterOperator's or ClusterVersion's, which
 *     the OpenShift alert templates count, always does;
 *   - a watched kind's record says how often its agent sends it, which its
 *     row keeps for the stale sweep; any other kind's is ignored;
 *   - an object from an agent not yet upgraded is stored, and written to
 *     the inventory, without its managedFields and kubectl's last-applied
 *     copy, as an upgraded agent's is (#12489); no other log is changed.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const SERVICE_ID: ObjectID = ObjectID.generate();
const CLUSTER_ID: ObjectID = ObjectID.generate();
const CLUSTER_NAME: string = "prod-eu";
const SERVICE_NAME: string = `kubernetes-agent-${CLUSTER_NAME}`;
const OBSERVED_TIME_NANO: string = "1796299200000000000";

const AUTO_DISCOVERY_MOCKS_RETURNING_NULL: Array<string> = [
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

type OtlpAttribute = { key: string; value: { stringValue: string } };

function stringAttribute(key: string, value: string): OtlpAttribute {
  return { key: key, value: { stringValue: value } };
}

function record(
  resourceName: string,
  body: PlainValue,
  attributes: Array<OtlpAttribute> = [],
): JSONObject {
  return {
    observedTimeUnixNano: OBSERVED_TIME_NANO,
    severityNumber: 9,
    severityText: "INFO",
    attributes: [
      stringAttribute("event.domain", "k8s"),
      stringAttribute("k8s.resource.name", resourceName),
      ...attributes,
    ],
    body: toOtlpAnyValue(body),
  };
}

// An object the receiver pulled: its body is the object.
function pulled(resourceName: string, object: PlainValue): JSONObject {
  return record(resourceName, object);
}

// An object the receiver watched: its body is the watch event.
function watched(
  resourceName: string,
  type: "ADDED" | "MODIFIED" | "DELETED",
  object: PlainValue,
): JSONObject {
  return record(resourceName, { type: type, object: object });
}

function agentRequest(records: Array<JSONObject>): TelemetryRequest {
  return {
    projectId: PROJECT_ID,
    body: {
      resourceLogs: [
        {
          resource: {
            attributes: [
              stringAttribute("k8s.cluster.name", CLUSTER_NAME),
              stringAttribute("service.name", SERVICE_NAME),
            ],
          },
          scopeLogs: [
            {
              scope: {
                name: "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/k8sobjectsreceiver",
              },
              logRecords: records,
            },
          ],
        },
      ],
    },
    headers: {},
  } as unknown as TelemetryRequest;
}

interface Captured {
  rows: Array<JSONObject>;
  touched: Array<ParsedKubernetesResource>;
  upserted: Array<ParsedKubernetesResource>;
  deleted: Array<KubernetesInventoryObjectRef>;
  containers: Array<ParsedKubernetesContainer>;
  podsDeleted: Array<KubernetesPodRef>;
}

/*
 * unchanged: which objects the stood-in touchUnchanged finds as their rows
 * hold them; none when absent, so every object is written in full.
 */
function setupIngestMocks(
  unchanged?: (resource: ParsedKubernetesResource) => boolean,
): Captured {
  const captured: Captured = {
    rows: [],
    touched: [],
    upserted: [],
    deleted: [],
    containers: [],
    podsDeleted: [],
  };

  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const service: Record<string, any> = OtelLogsIngestService as unknown as {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    [key: string]: any;
  };

  for (const method of AUTO_DISCOVERY_MOCKS_RETURNING_NULL) {
    jest.spyOn(service, method).mockResolvedValue(null);
  }
  // The cluster is known, so the inventory hook runs.
  jest
    .spyOn(service, "autoDiscoverKubernetesCluster")
    .mockResolvedValue(CLUSTER_ID);
  jest
    .spyOn(service, "writeForDiscoveredResource")
    .mockImplementation(async (...args: Array<unknown>): Promise<string> => {
      const input: { id: string; write: (id: ObjectID) => Promise<void> } =
        args[0] as { id: string; write: (id: ObjectID) => Promise<void> };
      await input.write(new ObjectID(input.id));
      return input.id;
    });

  jest.spyOn(service, "resolveTelemetryResource").mockResolvedValue({
    serviceName: SERVICE_NAME,
    primaryEntityId: SERVICE_ID,
    primaryEntityType: ServiceType.OpenTelemetry,
    dataRententionInDays: 15,
    serviceRetentionConfig: null,
    serviceRetentionInDays: null,
    projectRetentionConfig: null,
    projectRetentionInDays: 15,
  });

  jest
    .spyOn(service, "submitLogsBuffer")
    .mockImplementation((...args: Array<unknown>): Promise<void> => {
      const rows: Array<JSONObject> = args[0] as Array<JSONObject>;
      captured.rows.push(...rows.splice(0, rows.length));
      return Promise.resolve();
    });
  jest
    .spyOn(service, "submitExceptionsBuffer")
    .mockImplementation((...args: Array<unknown>): Promise<void> => {
      const rows: Array<JSONObject> = args[0] as Array<JSONObject>;
      rows.splice(0, rows.length);
      return Promise.resolve();
    });

  jest
    .spyOn(KubernetesResourceService, "bulkUpsert")
    .mockImplementation(async (...args: Array<unknown>): Promise<void> => {
      const input: { resources: Array<ParsedKubernetesResource> } = args[0] as {
        resources: Array<ParsedKubernetesResource>;
      };
      captured.upserted.push(...input.resources);
    });
  jest
    .spyOn(KubernetesResourceService, "touchUnchanged")
    .mockImplementation(
      async (...args: Array<unknown>): Promise<Set<string>> => {
        const input: { resources: Array<ParsedKubernetesResource> } =
          args[0] as {
            resources: Array<ParsedKubernetesResource>;
          };
        captured.touched.push(...input.resources);
        return new Set(
          input.resources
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
      async (
        ...args: Array<unknown>
      ): Promise<Array<KubernetesInventoryObjectRef>> => {
        const input: { objects: Array<KubernetesInventoryObjectRef> } =
          args[0] as { objects: Array<KubernetesInventoryObjectRef> };
        captured.deleted.push(...input.objects);
        return input.objects;
      },
    );
  jest
    .spyOn(KubernetesContainerService, "bulkUpsert")
    .mockImplementation(async (...args: Array<unknown>): Promise<void> => {
      const input: { containers: Array<ParsedKubernetesContainer> } =
        args[0] as { containers: Array<ParsedKubernetesContainer> };
      captured.containers.push(...input.containers);
    });
  jest
    .spyOn(KubernetesContainerService, "deleteForPods")
    .mockImplementation(async (...args: Array<unknown>): Promise<number> => {
      const input: { pods: Array<KubernetesPodRef> } = args[0] as {
        pods: Array<KubernetesPodRef>;
      };
      captured.podsDeleted.push(...input.pods);
      return input.pods.length;
    });

  jest.spyOn(LogDropFilterService, "loadDropFilters").mockResolvedValue([]);
  jest
    .spyOn(LogScrubRuleService, "loadScrubRules")
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    .mockResolvedValue([] as any);
  jest
    .spyOn(LogPipelineService, "loadPipelines")
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    .mockResolvedValue([] as any);

  return captured;
}

afterEach(() => {
  jest.restoreAllMocks();
});

function pod(
  name: string,
  options: {
    uid?: string;
    resourceVersion?: string;
    image?: string;
    phase?: string;
  } = {},
): { [key: string]: PlainValue } {
  const image: string = options.image || "registry/checkout:1.4.2";
  return {
    apiVersion: "v1",
    kind: "Pod",
    metadata: {
      name: name,
      namespace: "payments",
      uid: options.uid || `${name}-uid`,
      resourceVersion: options.resourceVersion || "1000",
      creationTimestamp: "2026-12-01T08:00:00Z",
      labels: { app: "checkout" },
    },
    spec: {
      nodeName: "node-1",
      containers: [{ name: "checkout", image: image }],
    },
    status: {
      phase: options.phase || "Running",
      containerStatuses: [
        {
          name: "checkout",
          image: image,
          ready: true,
          restartCount: 0,
          state: { running: { startedAt: "2026-12-01T08:00:30Z" } },
        },
      ],
    },
  };
}

function role(
  name: string,
  resourceVersion: string,
): { [key: string]: PlainValue } {
  return {
    apiVersion: "rbac.authorization.k8s.io/v1",
    kind: "Role",
    metadata: {
      name: name,
      namespace: "payments",
      uid: `${name}-uid`,
      resourceVersion: resourceVersion,
    },
    rules: [{ apiGroups: [""], resources: ["pods"], verbs: ["get", "list"] }],
  };
}

function resourceNamesOf(rows: Array<JSONObject>): Array<string> {
  return rows.map((row: JSONObject): string => {
    return String((row["attributes"] as JSONObject)["k8s.resource.name"]);
  });
}

describe("a watch's DELETED record", () => {
  test("deletes the object's row by its key and uid, and is never stored as a live object", async () => {
    const captured: Captured = setupIngestMocks();

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([watched("roles", "DELETED", role("pod-reader", "77"))]),
    );

    expect(captured.upserted).toEqual([]);
    expect(captured.deleted).toEqual([
      {
        kind: "Role",
        namespaceKey: "payments",
        name: "pod-reader",
        uid: "pod-reader-uid",
      },
    ]);
  });

  test("of a pod deletes its containers with it, and writes none", async () => {
    const captured: Captured = setupIngestMocks();

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([watched("pods", "DELETED", pod("checkout-0"))]),
    );

    expect(captured.upserted).toEqual([]);
    expect(captured.containers).toEqual([]);
    expect(captured.podsDeleted).toEqual([
      { podNamespaceKey: "payments", podName: "checkout-0" },
    ]);
  });

  test("stays in Logs: the deletion is something that happened", async () => {
    const captured: Captured = setupIngestMocks();

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([watched("roles", "DELETED", role("pod-reader", "77"))]),
    );

    expect(resourceNamesOf(captured.rows)).toEqual(["roles"]);
    expect(String(captured.rows[0]!["body"])).toContain("DELETED");
  });

  test("after the object's other records in the batch, deletes it; before a newer one, leaves that one written", async () => {
    const captured: Captured = setupIngestMocks();

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([
        watched("pods", "ADDED", pod("job-a", { resourceVersion: "5" })),
        watched("pods", "DELETED", pod("job-a", { resourceVersion: "6" })),
        watched(
          "pods",
          "DELETED",
          pod("web-0", { uid: "old", resourceVersion: "7" }),
        ),
        watched(
          "pods",
          "ADDED",
          pod("web-0", { uid: "new", resourceVersion: "8" }),
        ),
      ]),
    );

    expect(
      captured.upserted.map((r: ParsedKubernetesResource): string => {
        return `${r.name}:${r.uid}`;
      }),
    ).toEqual(["web-0:new"]);
    expect(
      captured.deleted.map((o: KubernetesInventoryObjectRef): string => {
        return `${o.name}:${o.uid}`;
      }),
    ).toEqual(["job-a:job-a-uid"]);
    // Every record is still in Logs.
    expect(captured.rows).toHaveLength(4);
  });
});

describe("an object a watch sends twice in one batch", () => {
  test("is written once, as its latest record says", async () => {
    const captured: Captured = setupIngestMocks();

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([
        watched(
          "pods",
          "MODIFIED",
          pod("checkout-0", { resourceVersion: "10", phase: "Pending" }),
        ),
        watched(
          "pods",
          "MODIFIED",
          pod("checkout-0", {
            resourceVersion: "11",
            image: "registry/checkout:1.4.3",
          }),
        ),
      ]),
    );

    expect(captured.upserted).toHaveLength(1);
    expect(captured.upserted[0]!.phase).toBe("Running");
    expect(
      captured.containers.map((c: ParsedKubernetesContainer): string => {
        return c.image || "";
      }),
    ).toEqual(["registry/checkout:1.4.3"]);
  });
});

describe("an agent that pulls every object (every chart released so far)", () => {
  test("has every object written, with its containers, and every record in Logs, as before", async () => {
    const captured: Captured = setupIngestMocks();

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([
        pulled("pods", pod("checkout-0")),
        pulled("pods", pod("checkout-1")),
        pulled("roles", role("pod-reader", "77")),
      ]),
    );

    expect(
      captured.upserted
        .map((r: ParsedKubernetesResource): string => {
          return `${r.kind}/${r.name}`;
        })
        .sort(),
    ).toEqual(["Pod/checkout-0", "Pod/checkout-1", "Role/pod-reader"]);
    expect(captured.containers).toHaveLength(2);
    expect(captured.deleted).toEqual([]);
    expect(resourceNamesOf(captured.rows).sort()).toEqual([
      "pods",
      "pods",
      "roles",
    ]);
  });
});

function clusterOperator(resourceVersion: string): {
  [key: string]: PlainValue;
} {
  return {
    apiVersion: "config.openshift.io/v1",
    kind: "ClusterOperator",
    metadata: {
      name: "authentication",
      uid: "co-uid-1",
      resourceVersion: resourceVersion,
    },
    status: {
      conditions: [
        { type: "Available", status: "True" },
        { type: "Degraded", status: "False" },
      ],
    },
  };
}

function everyObject(): boolean {
  return true;
}

function namesOf(resources: Array<ParsedKubernetesResource>): Array<string> {
  return resources
    .map((r: ParsedKubernetesResource): string => {
      return `${r.kind}/${r.name}`;
    })
    .sort();
}

describe("an object that did not change since its row was last written in full (#12488)", () => {
  test("a steady pull: each unchanged object is only touched, keeps no Log row and is not written again; its containers are", async () => {
    const captured: Captured = setupIngestMocks(everyObject);

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([
        pulled("pods", pod("checkout-0")),
        pulled("pods", pod("checkout-1")),
        pulled("roles", role("pod-reader", "77")),
      ]),
    );

    expect(namesOf(captured.touched)).toEqual([
      "Pod/checkout-0",
      "Pod/checkout-1",
      "Role/pod-reader",
    ]);
    expect(captured.rows).toEqual([]);
    expect(captured.upserted).toEqual([]);
    expect(captured.containers).toHaveLength(2);
  });

  test("the objects that changed keep their Log rows and are written in full; the others do not", async () => {
    const captured: Captured = setupIngestMocks(
      (resource: ParsedKubernetesResource): boolean => {
        return resource.name !== "checkout-1";
      },
    );

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([
        pulled("pods", pod("checkout-0")),
        pulled("pods", pod("checkout-1", { resourceVersion: "1001" })),
        pulled("roles", role("pod-reader", "77")),
      ]),
    );

    expect(captured.rows).toHaveLength(1);
    expect(String(captured.rows[0]!["body"])).toContain("checkout-1");
    expect(namesOf(captured.upserted)).toEqual(["Pod/checkout-1"]);
  });

  test("a ClusterOperator's record keeps its Log row though its object did not change: the OpenShift alert templates count them", async () => {
    const captured: Captured = setupIngestMocks(everyObject);

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([
        pulled("clusteroperators", clusterOperator("501")),
        pulled("pods", pod("checkout-0")),
      ]),
    );

    expect(resourceNamesOf(captured.rows)).toEqual(["clusteroperators"]);
    // Its row is only touched, as any other unchanged object's.
    expect(namesOf(captured.touched)).toEqual([
      "ClusterOperator/authentication",
      "Pod/checkout-0",
    ]);
    expect(captured.upserted).toEqual([]);
  });

  test("a record with no version is stored and written as it comes", async () => {
    const captured: Captured = setupIngestMocks(everyObject);
    const versionless: { [key: string]: PlainValue } = role("pod-reader", "1");
    delete (versionless["metadata"] as { [key: string]: PlainValue })[
      "resourceVersion"
    ];

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([pulled("roles", versionless)]),
    );

    expect(captured.touched).toEqual([]);
    expect(resourceNamesOf(captured.rows)).toEqual(["roles"]);
    expect(namesOf(captured.upserted)).toEqual(["Role/pod-reader"]);
  });

  test("a touch that fails is logged, and the batch is stored and written as before", async () => {
    const captured: Captured = setupIngestMocks(everyObject);
    jest
      .spyOn(KubernetesResourceService, "touchUnchanged")
      .mockRejectedValue(new Error("connection terminated unexpectedly"));
    const loggedErrors: Array<string> = [];
    jest.spyOn(logger, "error").mockImplementation((message: unknown) => {
      loggedErrors.push(String(message));
      return undefined as never;
    });

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([
        pulled("pods", pod("checkout-0")),
        pulled("roles", role("pod-reader", "77")),
      ]),
    );

    expect(resourceNamesOf(captured.rows).sort()).toEqual(["pods", "roles"]);
    expect(namesOf(captured.upserted)).toEqual([
      "Pod/checkout-0",
      "Role/pod-reader",
    ]);
    expect(loggedErrors.join("\n")).toContain(
      `Error writing unchanged KubernetesResource inventory for cluster ${CLUSTER_ID.toString()}: connection terminated unexpectedly`,
    );
  });

  test("the Log rows of the objects that changed are stored with the batch's other logs, in one final write", async () => {
    const captured: Captured = setupIngestMocks();

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([
        pulled("pods", pod("checkout-0")),
        watched("roles", "DELETED", role("pod-reader", "78")),
      ]),
    );

    expect(resourceNamesOf(captured.rows).sort()).toEqual(["pods", "roles"]);
  });
});

describe("how often the agent says it sends a watched kind (#12488)", () => {
  test("a Role's record that says an hour has its row kept for its hourly resync; a pod's is pulled every interval whatever it says", async () => {
    const captured: Captured = setupIngestMocks();
    const hourly: Array<OtlpAttribute> = [
      stringAttribute("oneuptime.k8s.object.refresh_interval", "1h"),
    ];

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([
        record("roles", role("pod-reader", "77"), hourly),
        record("pods", pod("checkout-0"), hourly),
        pulled("rolebindings", {
          apiVersion: "rbac.authorization.k8s.io/v1",
          kind: "RoleBinding",
          metadata: {
            name: "read-pods",
            namespace: "payments",
            uid: "rb-uid",
            resourceVersion: "80",
          },
          roleRef: { kind: "Role", name: "pod-reader" },
        }),
      ]),
    );

    const byName: Map<string, ParsedKubernetesResource> = new Map();
    for (const resource of captured.upserted) {
      byName.set(`${resource.kind}/${resource.name}`, resource);
    }
    expect(byName.get("Role/pod-reader")!.refreshIntervalMinutes).toBe(60);
    expect(byName.get("Pod/checkout-0")!.refreshIntervalMinutes).toBeNull();
    expect(
      byName.get("RoleBinding/read-pods")!.refreshIntervalMinutes,
    ).toBeNull();
  });

  test("said once for the agent's whole watch, on its resource, it is read the same", async () => {
    const captured: Captured = setupIngestMocks();
    const request: TelemetryRequest = agentRequest([
      watched("roles", "MODIFIED", role("pod-reader", "79")),
    ]);
    (
      ((request.body as JSONObject)["resourceLogs"] as Array<JSONObject>)[0]![
        "resource"
      ] as { attributes: Array<OtlpAttribute> }
    ).attributes.push(
      stringAttribute("oneuptime.k8s.object.refresh_interval", "3600"),
    );

    await OtelLogsIngestService.processLogsFromQueue(request);

    expect(captured.upserted[0]!.refreshIntervalMinutes).toBe(60);
  });
});

// A pod as an agent from before #12451 sends it: with managedFields and kubectl's last-applied copy.
function podAsServed(name: string): { [key: string]: PlainValue } {
  const object: { [key: string]: PlainValue } = pod(name);
  const metadata: { [key: string]: PlainValue } = {
    ...(object["metadata"] as { [key: string]: PlainValue }),
  };
  metadata["annotations"] = {
    "kubernetes.io/psp": "restricted",
    [KUBECTL_LAST_APPLIED_ANNOTATION]: JSON.stringify({
      kind: "Pod",
      metadata: { name: name },
    }),
  };
  metadata["managedFields"] = [
    {
      manager: "kubectl-client-side-apply",
      operation: "Update",
      apiVersion: "v1",
      time: "2026-12-01T08:00:00Z",
      fieldsType: "FieldsV1",
      fieldsV1: { "f:metadata": { "f:annotations": {} } },
    },
  ];
  return { ...object, metadata: metadata };
}

// The same pod as an upgraded agent sends it (transform/k8s-object-trim).
function podAsTrimmed(name: string): { [key: string]: PlainValue } {
  const object: { [key: string]: PlainValue } = pod(name);
  const metadata: { [key: string]: PlainValue } = {
    ...(object["metadata"] as { [key: string]: PlainValue }),
  };
  metadata["annotations"] = { "kubernetes.io/psp": "restricted" };
  return { ...object, metadata: metadata };
}

describe("a Kubernetes object from an agent not yet upgraded (#12489)", () => {
  test("is stored as an upgraded agent's: no managedFields, no kubectl last-applied copy, everything else as it came", async () => {
    const captured: Captured = setupIngestMocks();

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([
        pulled("pods", podAsServed("checkout-0")),
        watched("pods", "MODIFIED", podAsServed("checkout-1")),
      ]),
    );

    expect(
      captured.rows.map((row: JSONObject): string => {
        return String(row["body"]);
      }),
    ).toEqual([
      JSON.stringify(toOtlpAnyValue(podAsTrimmed("checkout-0"))),
      JSON.stringify(
        toOtlpAnyValue({
          type: "MODIFIED",
          object: podAsTrimmed("checkout-1"),
        }),
      ),
    ]);
  });

  test("is written to the inventory as an upgraded agent's is", async () => {
    const old: Captured = setupIngestMocks();
    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([pulled("pods", podAsServed("checkout-0"))]),
    );
    const oldUpserted: Array<ParsedKubernetesResource> = old.upserted;
    jest.restoreAllMocks();

    const upgraded: Captured = setupIngestMocks();
    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([pulled("pods", podAsTrimmed("checkout-0"))]),
    );

    // Each batch is seen when it is processed: everything else is the same.
    const withoutSeenAt: (
      rows: Array<ParsedKubernetesResource>,
    ) => Array<Omit<ParsedKubernetesResource, "lastSeenAt">> = (
      rows: Array<ParsedKubernetesResource>,
    ): Array<Omit<ParsedKubernetesResource, "lastSeenAt">> => {
      return rows.map(
        (
          row: ParsedKubernetesResource,
        ): Omit<ParsedKubernetesResource, "lastSeenAt"> => {
          const rest: Partial<ParsedKubernetesResource> = { ...row };
          delete rest.lastSeenAt;
          return rest as Omit<ParsedKubernetesResource, "lastSeenAt">;
        },
      );
    };

    expect(oldUpserted).toHaveLength(1);
    expect(upgraded.upserted).toHaveLength(1);
    expect(withoutSeenAt(oldUpserted)).toEqual(
      withoutSeenAt(upgraded.upserted),
    );
    expect(oldUpserted[0]!.annotations).toEqual({
      "kubernetes.io/psp": "restricted",
    });
  });

  test("an upgraded agent's record is stored byte for byte as it arrived", async () => {
    const captured: Captured = setupIngestMocks();

    await OtelLogsIngestService.processLogsFromQueue(
      agentRequest([pulled("pods", podAsTrimmed("checkout-0"))]),
    );

    expect(String(captured.rows[0]!["body"])).toBe(
      JSON.stringify(toOtlpAnyValue(podAsTrimmed("checkout-0"))),
    );
  });

  test("a log that is no Kubernetes object's record keeps its managedFields", async () => {
    const captured: Captured = setupIngestMocks();
    const appRecord: JSONObject = {
      observedTimeUnixNano: OBSERVED_TIME_NANO,
      severityNumber: 9,
      severityText: "INFO",
      attributes: [stringAttribute("k8s.pod.name", "checkout-0")],
      body: toOtlpAnyValue(podAsServed("checkout-0")),
    };

    await OtelLogsIngestService.processLogsFromQueue(agentRequest([appRecord]));

    expect(String(captured.rows[0]!["body"])).toBe(
      JSON.stringify(toOtlpAnyValue(podAsServed("checkout-0"))),
    );
    expect(captured.upserted).toEqual([]);
  });
});
