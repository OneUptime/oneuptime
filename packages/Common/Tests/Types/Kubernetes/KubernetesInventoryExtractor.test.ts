import {
  ExtractedInventoryRecord,
  INVENTORIED_RESOURCE_TYPES,
  KUBECTL_LAST_APPLIED_ANNOTATION,
  KUBERNETES_ANNOTATION_MAX_STORED_LENGTH,
  ParsedKubernetesContainerRow,
  extractContainersFromPod,
  extractInventoryResource,
  getStoredKubernetesAnnotations,
  kindFromResourceType,
} from "../../../Types/Kubernetes/KubernetesInventoryExtractor";
import { KubernetesPodObject } from "../../../Types/Kubernetes/KubernetesObjectParser";
import {
  PlainValue,
  toOtlpAnyValue,
} from "../../Helpers/KubernetesEventRecords";
import { describe, expect, test } from "@jest/globals";

const lastSeenAt: Date = new Date("2026-07-31T12:00:00.000Z");

// Build a minimally-typed Pod object; only the fields the extractor reads.
const makePod: (input: unknown) => KubernetesPodObject = (
  input: unknown,
): KubernetesPodObject => {
  return input as KubernetesPodObject;
};

describe("kindFromResourceType", () => {
  test("maps every inventoried plural resource type to its PascalCase Kind", () => {
    expect(kindFromResourceType("pods")).toBe("Pod");
    expect(kindFromResourceType("nodes")).toBe("Node");
    expect(kindFromResourceType("namespaces")).toBe("Namespace");
    expect(kindFromResourceType("deployments")).toBe("Deployment");
    expect(kindFromResourceType("statefulsets")).toBe("StatefulSet");
    expect(kindFromResourceType("daemonsets")).toBe("DaemonSet");
    expect(kindFromResourceType("jobs")).toBe("Job");
    expect(kindFromResourceType("cronjobs")).toBe("CronJob");
    // A ReplicaSet a collector sends is kept with its pod template (#9880).
    expect(kindFromResourceType("replicasets")).toBe("ReplicaSet");
    expect(kindFromResourceType("persistentvolumeclaims")).toBe(
      "PersistentVolumeClaim",
    );
    expect(kindFromResourceType("persistentvolumes")).toBe("PersistentVolume");
    expect(kindFromResourceType("horizontalpodautoscalers")).toBe(
      "HorizontalPodAutoscaler",
    );
    expect(kindFromResourceType("verticalpodautoscalers")).toBe(
      "VerticalPodAutoscaler",
    );
  });

  test("maps OpenShift's own resource types, from the openshift preset", () => {
    expect(kindFromResourceType("routes")).toBe("Route");
    expect(kindFromResourceType("deploymentconfigs")).toBe("DeploymentConfig");
    expect(kindFromResourceType("clusteroperators")).toBe("ClusterOperator");
    expect(kindFromResourceType("clusterversions")).toBe("ClusterVersion");
  });

  test("is case-insensitive on the resource type", () => {
    expect(kindFromResourceType("Pods")).toBe("Pod");
    expect(kindFromResourceType("CRONJOBS")).toBe("CronJob");
    expect(kindFromResourceType("ClusterOperators")).toBe("ClusterOperator");
  });

  test("returns null for unrecognized resource types", () => {
    expect(kindFromResourceType("secrets")).toBeNull();
    expect(kindFromResourceType("")).toBeNull();
    expect(kindFromResourceType("configmaps")).toBeNull();
    // OpenShift objects the chart does not pull.
    expect(kindFromResourceType("imagestreams")).toBeNull();
    expect(kindFromResourceType("buildconfigs")).toBeNull();
  });

  test("never answers with an Object.prototype member for a type off the wire", () => {
    for (const resourceType of [
      "constructor",
      "__proto__",
      "toString",
      "hasOwnProperty",
      "valueOf",
    ]) {
      expect(kindFromResourceType(resourceType)).toBeNull();
    }
  });

  test("INVENTORIED_RESOURCE_TYPES only contains recognized types", () => {
    for (const resourceType of INVENTORIED_RESOURCE_TYPES) {
      expect(kindFromResourceType(resourceType)).not.toBeNull();
    }
    expect(INVENTORIED_RESOURCE_TYPES).toContain("pods");
    expect(INVENTORIED_RESOURCE_TYPES.length).toBe(24);
  });

  test("maps RBAC, ServiceAccounts and NetworkPolicies, for the cluster's Compliance page", () => {
    expect(kindFromResourceType("roles")).toBe("Role");
    expect(kindFromResourceType("clusterroles")).toBe("ClusterRole");
    expect(kindFromResourceType("rolebindings")).toBe("RoleBinding");
    expect(kindFromResourceType("clusterrolebindings")).toBe(
      "ClusterRoleBinding",
    );
    expect(kindFromResourceType("serviceaccounts")).toBe("ServiceAccount");
    expect(kindFromResourceType("networkpolicies")).toBe("NetworkPolicy");
    for (const resourceType of [
      "roles",
      "clusterroles",
      "rolebindings",
      "clusterrolebindings",
      "serviceaccounts",
      "networkpolicies",
    ]) {
      expect(INVENTORIED_RESOURCE_TYPES).toContain(resourceType);
    }
  });

  test("INVENTORIED_RESOURCE_TYPES includes OpenShift's four, last", () => {
    expect(INVENTORIED_RESOURCE_TYPES.slice(-4)).toEqual([
      "routes",
      "deploymentconfigs",
      "clusteroperators",
      "clusterversions",
    ]);
  });
});

describe("extractContainersFromPod", () => {
  test("returns one row per spec container, merging status by name", () => {
    const pod: KubernetesPodObject = makePod({
      metadata: { name: "web-abc", namespace: "prod" },
      spec: {
        containers: [
          {
            name: "app",
            image: "nginx:1.25",
            resources: { limits: { memory: "256Mi" } },
          },
          { name: "sidecar", image: "envoy:1.29" },
        ],
      },
      status: {
        containerStatuses: [
          {
            name: "app",
            state: "running",
            reason: "",
            ready: true,
            restartCount: 2,
          },
        ],
      },
    });

    const rows: Array<ParsedKubernetesContainerRow> = extractContainersFromPod({
      parsedPod: pod,
      lastSeenAt,
    });

    expect(rows.length).toBe(2);

    const appRow: ParsedKubernetesContainerRow = rows[0]!;
    expect(appRow.podName).toBe("web-abc");
    expect(appRow.podNamespaceKey).toBe("prod");
    expect(appRow.name).toBe("app");
    expect(appRow.image).toBe("nginx:1.25");
    expect(appRow.state).toBe("running");
    expect(appRow.isReady).toBe(true);
    expect(appRow.restartCount).toBe(2);
    expect(appRow.memoryLimitBytes).toBe(256 * 1024 * 1024);
    expect(appRow.lastSeenAt).toBe(lastSeenAt);

    // No status for the sidecar -> status-derived fields stay null.
    const sidecarRow: ParsedKubernetesContainerRow = rows[1]!;
    expect(sidecarRow.name).toBe("sidecar");
    expect(sidecarRow.image).toBe("envoy:1.29");
    expect(sidecarRow.state).toBeNull();
    expect(sidecarRow.isReady).toBeNull();
    expect(sidecarRow.restartCount).toBeNull();
    expect(sidecarRow.memoryLimitBytes).toBeNull();
  });

  test("parses binary and decimal memory units to bytes", () => {
    const expectations: Array<[string, number]> = [
      ["512Ki", 512 * 1024],
      ["1Gi", 1024 * 1024 * 1024],
      ["2Ti", 2 * 1024 * 1024 * 1024 * 1024],
      ["512M", 512 * 1000 * 1000],
      ["1G", 1000 * 1000 * 1000],
      ["2048", 2048],
    ];

    for (const [raw, expected] of expectations) {
      const rows: Array<ParsedKubernetesContainerRow> =
        extractContainersFromPod({
          parsedPod: makePod({
            metadata: { name: "p", namespace: "n" },
            spec: {
              containers: [
                { name: "c", resources: { limits: { memory: raw } } },
              ],
            },
          }),
          lastSeenAt,
        });
      expect(rows[0]!.memoryLimitBytes).toBe(expected);
    }
  });

  test("leaves memoryLimitBytes null for an unparseable memory string", () => {
    const rows: Array<ParsedKubernetesContainerRow> = extractContainersFromPod({
      parsedPod: makePod({
        metadata: { name: "p", namespace: "n" },
        spec: {
          containers: [
            { name: "c", resources: { limits: { memory: "not-a-size" } } },
          ],
        },
      }),
      lastSeenAt,
    });
    expect(rows[0]!.memoryLimitBytes).toBeNull();
  });

  test("falls back to the status image when the spec image is empty", () => {
    const rows: Array<ParsedKubernetesContainerRow> = extractContainersFromPod({
      parsedPod: makePod({
        metadata: { name: "p", namespace: "n" },
        spec: { containers: [{ name: "c", image: "" }] },
        status: {
          containerStatuses: [
            { name: "c", image: "resolved@sha256:abc", ready: false },
          ],
        },
      }),
      lastSeenAt,
    });
    expect(rows[0]!.image).toBe("resolved@sha256:abc");
    expect(rows[0]!.isReady).toBe(false);
  });

  test("skips containers with no name and pods with no metadata name", () => {
    const skippedUnnamed: Array<ParsedKubernetesContainerRow> =
      extractContainersFromPod({
        parsedPod: makePod({
          metadata: { name: "p", namespace: "n" },
          spec: { containers: [{ name: "" }, { name: "real" }] },
        }),
        lastSeenAt,
      });
    expect(
      skippedUnnamed.map((r: ParsedKubernetesContainerRow) => {
        return r.name;
      }),
    ).toEqual(["real"]);

    const noPodName: Array<ParsedKubernetesContainerRow> =
      extractContainersFromPod({
        parsedPod: makePod({ metadata: {}, spec: { containers: [] } }),
        lastSeenAt,
      });
    expect(noPodName).toEqual([]);
  });

  test("defaults the namespace key to empty string when absent", () => {
    const rows: Array<ParsedKubernetesContainerRow> = extractContainersFromPod({
      parsedPod: makePod({
        metadata: { name: "cluster-pod" },
        spec: { containers: [{ name: "c" }] },
      }),
      lastSeenAt,
    });
    expect(rows[0]!.podNamespaceKey).toBe("");
  });
});

describe("extractInventoryResource", () => {
  test("returns null for an unrecognized resource type", () => {
    expect(
      extractInventoryResource({
        resourceType: "secrets",
        logBody: "{}",
        lastSeenAt,
      }),
    ).toBeNull();
  });

  test("returns null when the log body cannot be parsed into an object", () => {
    expect(
      extractInventoryResource({
        resourceType: "pods",
        logBody: "this is not a k8s object",
        lastSeenAt,
      }),
    ).toBeNull();
  });
});

/*
 * What an inventory row keeps of an object's annotations (#12344). Every
 * snapshot of every object stores them, and the agent sends every object
 * every five minutes. kubectl's last-applied-configuration is the whole
 * manifest again, as JSON, on every object `kubectl apply` wrote, beside
 * the spec the row keeps already: not stored, nor is any other value long
 * enough to be another copy of a document.
 */
describe("the annotations an inventory row keeps", () => {
  const manifest: string = JSON.stringify({
    apiVersion: "apps/v1",
    kind: "Deployment",
    metadata: { name: "checkout", namespace: "payments" },
    spec: {
      replicas: 3,
      template: { spec: { containers: [{ name: "checkout" }] } },
    },
  });

  function deployment(annotations: Record<string, string>): PlainValue {
    return {
      apiVersion: "apps/v1",
      kind: "Deployment",
      metadata: {
        name: "checkout",
        namespace: "payments",
        uid: "deploy-uid-1",
        creationTimestamp: "2026-12-01T08:00:00Z",
        labels: { app: "checkout" },
        annotations: annotations,
      },
      spec: {
        replicas: 3,
        strategy: { type: "RollingUpdate" },
        selector: { matchLabels: { app: "checkout" } },
      },
      status: { replicas: 3, readyReplicas: 3, availableReplicas: 3 },
    };
  }

  function extracted(object: PlainValue): ExtractedInventoryRecord {
    const record: ExtractedInventoryRecord | null = extractInventoryResource({
      resourceType: "deployments",
      logBody: JSON.stringify(toOtlpAnyValue(object)),
      lastSeenAt,
    });
    expect(record).not.toBeNull();
    return record!;
  }

  test("a Deployment applied with kubectl keeps its annotations, but not kubectl's copy of its manifest", () => {
    const record: ExtractedInventoryRecord = extracted(
      deployment({
        "deployment.kubernetes.io/revision": "7",
        "meta.helm.sh/release-name": "checkout",
        [KUBECTL_LAST_APPLIED_ANNOTATION]: manifest,
      }),
    );

    expect(record.resource.annotations).toEqual({
      "deployment.kubernetes.io/revision": "7",
      "meta.helm.sh/release-name": "checkout",
    });
    expect(JSON.stringify(record.resource)).not.toContain(
      "last-applied-configuration",
    );
    // What the row declares is untouched.
    expect(record.resource.labels).toEqual({ app: "checkout" });
    expect(record.resource.spec).not.toBeNull();
  });

  test("an object whose only annotation was kubectl's copy keeps none", () => {
    expect(
      extracted(deployment({ [KUBECTL_LAST_APPLIED_ANNOTATION]: manifest }))
        .resource.annotations,
    ).toBeNull();
  });

  test("a value longer than the limit is not kept; one at the limit is", () => {
    expect(
      getStoredKubernetesAnnotations({
        "kopf.zalando.org/last-handled-configuration": "x".repeat(
          KUBERNETES_ANNOTATION_MAX_STORED_LENGTH + 1,
        ),
        "checksum/config": "4f1c0e",
        "example.com/at-the-limit": "y".repeat(
          KUBERNETES_ANNOTATION_MAX_STORED_LENGTH,
        ),
      }),
    ).toEqual({
      "checksum/config": "4f1c0e",
      "example.com/at-the-limit": "y".repeat(
        KUBERNETES_ANNOTATION_MAX_STORED_LENGTH,
      ),
    });
  });

  test("none, or an empty set, is stored as none", () => {
    expect(getStoredKubernetesAnnotations(null)).toBeNull();
    expect(getStoredKubernetesAnnotations(undefined)).toBeNull();
    expect(getStoredKubernetesAnnotations({})).toBeNull();
  });

  test("a pod's AppArmor annotation, which its security reads, is kept", () => {
    const record: ExtractedInventoryRecord | null = extractInventoryResource({
      resourceType: "pods",
      logBody: JSON.stringify(
        toOtlpAnyValue({
          apiVersion: "v1",
          kind: "Pod",
          metadata: {
            name: "checkout-0",
            namespace: "payments",
            uid: "pod-uid-1",
            annotations: {
              "container.apparmor.security.beta.kubernetes.io/checkout":
                "runtime/default",
              [KUBECTL_LAST_APPLIED_ANNOTATION]: manifest,
            },
          },
          spec: { containers: [{ name: "checkout", image: "checkout:1" }] },
          status: { phase: "Running" },
        }),
      ),
      lastSeenAt,
    });

    expect(record?.resource.annotations).toEqual({
      "container.apparmor.security.beta.kubernetes.io/checkout":
        "runtime/default",
    });
  });
});
