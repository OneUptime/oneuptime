import {
  KUBERNETES_MANAGED_FIELDS_KEY,
  isKubernetesObjectLogRecord,
  trimKubernetesObjectLogBody,
} from "../../../Types/Kubernetes/KubernetesObjectTrim";
import {
  KUBECTL_LAST_APPLIED_ANNOTATION,
  extractInventoryResource,
  ExtractedInventoryRecord,
} from "../../../Types/Kubernetes/KubernetesInventoryExtractor";
import { JSONObject } from "../../../Types/JSON";
import {
  PlainValue,
  toOtlpAnyValue,
} from "../../Helpers/KubernetesEventRecords";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A KUBERNETES OBJECT'S RECORD IS STORED WITHOUT (#12489).
 *
 * An agent from before #12451 sends each object with its managedFields and
 * kubectl's last-applied copy; an upgraded one drops both
 * (transform/k8s-object-trim). Ingest drops them from the same places, so
 * the record an old agent sends is stored as an upgraded agent's is, and
 * nothing else about it changes.
 */

type PlainObject = { [key: string]: PlainValue };

const LAST_APPLIED: string = JSON.stringify({
  apiVersion: "apps/v1",
  kind: "Deployment",
  metadata: { name: "checkout", namespace: "payments" },
  spec: { replicas: 3 },
});

const MANAGED_FIELDS: Array<PlainValue> = [
  {
    manager: "kubectl-client-side-apply",
    operation: "Update",
    apiVersion: "apps/v1",
    time: "2026-12-01T08:00:00Z",
    fieldsType: "FieldsV1",
    fieldsV1: {
      "f:metadata": { "f:annotations": { ".": {} } },
      "f:spec": { "f:replicas": {} },
    },
  },
  {
    manager: "kube-controller-manager",
    operation: "Update",
    apiVersion: "apps/v1",
    time: "2026-12-01T08:00:05Z",
    fieldsType: "FieldsV1",
    subresource: "status",
    fieldsV1: { "f:status": { "f:replicas": {} } },
  },
];

// A Deployment as the API server serves it: what an agent before #12451 sends.
function deploymentAsServed(
  annotations: PlainObject = {
    "deployment.kubernetes.io/revision": "7",
    [KUBECTL_LAST_APPLIED_ANNOTATION]: LAST_APPLIED,
    "meta.helm.sh/release-name": "checkout",
  },
): PlainObject {
  return {
    apiVersion: "apps/v1",
    kind: "Deployment",
    metadata: {
      name: "checkout",
      namespace: "payments",
      uid: "deploy-uid-1",
      resourceVersion: "4242",
      generation: 7,
      creationTimestamp: "2026-11-01T00:00:00Z",
      labels: { app: "checkout" },
      annotations: annotations,
      managedFields: MANAGED_FIELDS,
    },
    spec: {
      replicas: 3,
      selector: { matchLabels: { app: "checkout" } },
      template: {
        metadata: {
          labels: { app: "checkout" },
          // A pod template's own annotations are the pods', and kept.
          annotations: {
            [KUBECTL_LAST_APPLIED_ANNOTATION]: "{}",
            "prometheus.io/scrape": "true",
          },
        },
        spec: {
          containers: [{ name: "checkout", image: "registry/checkout:1.4.2" }],
        },
      },
    },
    status: { replicas: 3, readyReplicas: 3, availableReplicas: 3 },
  };
}

// The same Deployment as an upgraded agent sends it: both dropped, nothing else.
function deploymentAsTrimmedByTheAgent(): PlainObject {
  const object: PlainObject = deploymentAsServed();
  const metadata: PlainObject = { ...(object["metadata"] as PlainObject) };
  delete metadata["managedFields"];
  const annotations: PlainObject = {
    ...(metadata["annotations"] as PlainObject),
  };
  delete annotations[KUBECTL_LAST_APPLIED_ANNOTATION];
  metadata["annotations"] = annotations;
  return { ...object, metadata: metadata };
}

// The body's AnyValue with every camelCase key snake_case, as protobufjs decodes a protobuf request.
function snakeCased(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(snakeCased);
  }
  if (value && typeof value === "object") {
    const out: JSONObject = {};
    for (const [key, inner] of Object.entries(value as JSONObject)) {
      out[
        key.replace(/[A-Z]/g, (letter: string): string => {
          return `_${letter.toLowerCase()}`;
        })
      ] = snakeCased(inner) as JSONObject;
    }
    return out;
  }
  return value;
}

function stored(body: JSONObject): string {
  return JSON.stringify(body);
}

describe("a Kubernetes object's record from an agent not yet upgraded (#12489)", () => {
  test("a pulled object is stored as an upgraded agent sends it: without managedFields and kubectl's last-applied copy", () => {
    const body: JSONObject = toOtlpAnyValue(deploymentAsServed());

    expect(trimKubernetesObjectLogBody(body)).toBe(true);

    expect(stored(body)).toBe(
      stored(toOtlpAnyValue(deploymentAsTrimmedByTheAgent())),
    );
    expect(stored(body)).not.toContain(KUBERNETES_MANAGED_FIELDS_KEY);
    expect(stored(body)).not.toContain("kubectl-client-side-apply");
  });

  test("a watch record's object is trimmed, and its type kept", () => {
    const body: JSONObject = toOtlpAnyValue({
      type: "MODIFIED",
      object: deploymentAsServed(),
    });

    expect(trimKubernetesObjectLogBody(body)).toBe(true);

    expect(stored(body)).toBe(
      stored(
        toOtlpAnyValue({
          type: "MODIFIED",
          object: deploymentAsTrimmedByTheAgent(),
        }),
      ),
    );
  });

  test("every other annotation stays, in its order, and so do a pod template's own annotations", () => {
    const body: JSONObject = toOtlpAnyValue(deploymentAsServed());
    trimKubernetesObjectLogBody(body);

    const text: string = stored(body);
    expect(text).toContain("deployment.kubernetes.io/revision");
    expect(text).toContain("meta.helm.sh/release-name");
    expect(text.indexOf("deployment.kubernetes.io/revision")).toBeLessThan(
      text.indexOf("meta.helm.sh/release-name"),
    );
    // The template's: one last-applied key left, beside its scrape annotation.
    expect(text.split(KUBECTL_LAST_APPLIED_ANNOTATION)).toHaveLength(2);
    expect(text).toContain("prometheus.io/scrape");
  });

  test("an object whose only annotation was the last-applied copy keeps an empty map, as the agent's transform leaves it", () => {
    const body: JSONObject = toOtlpAnyValue(
      deploymentAsServed({ [KUBECTL_LAST_APPLIED_ANNOTATION]: LAST_APPLIED }),
    );
    trimKubernetesObjectLogBody(body);

    const served: PlainObject = deploymentAsServed({});
    delete (served["metadata"] as PlainObject)["managedFields"];
    expect(stored(body)).toBe(stored(toOtlpAnyValue(served)));
  });

  test("a body protobufjs decoded, snake_case, is trimmed the same", () => {
    const body: JSONObject = snakeCased(
      toOtlpAnyValue({ type: "ADDED", object: deploymentAsServed() }),
    ) as JSONObject;

    expect(trimKubernetesObjectLogBody(body)).toBe(true);
    expect(stored(body)).toBe(
      stored(
        snakeCased(
          toOtlpAnyValue({
            type: "ADDED",
            object: deploymentAsTrimmedByTheAgent(),
          }),
        ) as JSONObject,
      ),
    );
  });

  test("an upgraded agent's record is stored as it arrives", () => {
    const body: JSONObject = toOtlpAnyValue(deploymentAsTrimmedByTheAgent());
    const arrived: string = stored(body);

    expect(trimKubernetesObjectLogBody(body)).toBe(false);
    expect(stored(body)).toBe(arrived);
  });

  test("an object with no annotations, a text body or no body is left alone", () => {
    const bare: JSONObject = toOtlpAnyValue({
      apiVersion: "v1",
      kind: "Namespace",
      metadata: { name: "payments", uid: "ns-uid-1" },
    });
    const bareText: string = stored(bare);
    expect(trimKubernetesObjectLogBody(bare)).toBe(false);
    expect(stored(bare)).toBe(bareText);

    const text: JSONObject = { stringValue: "metadata.managedFields" };
    expect(trimKubernetesObjectLogBody(text)).toBe(false);
    expect(text).toEqual({ stringValue: "metadata.managedFields" });

    for (const nothing of [undefined, null, "", 7, [], {}]) {
      expect(trimKubernetesObjectLogBody(nothing)).toBe(false);
    }
  });

  test("the inventory reads the trimmed object as it read the whole one: neither was ever kept", () => {
    const whole: JSONObject = toOtlpAnyValue(deploymentAsServed());
    const trimmed: JSONObject = toOtlpAnyValue(deploymentAsServed());
    trimKubernetesObjectLogBody(trimmed);
    const seenAt: Date = new Date("2026-12-01T09:00:00.000Z");

    const read: (body: JSONObject) => ExtractedInventoryRecord | null = (
      body: JSONObject,
    ): ExtractedInventoryRecord | null => {
      return extractInventoryResource({
        resourceType: "deployments",
        logBody: stored(body),
        lastSeenAt: seenAt,
      });
    };

    expect(read(trimmed)).not.toBeNull();
    expect(read(trimmed)).toEqual(read(whole));
  });
});

describe("which log records are a Kubernetes object's", () => {
  test("a record the k8sobjects receiver named its resource on: a pulled object, a watch record, an Event", () => {
    for (const resourceName of ["pods", "deployments", "events", "roles"]) {
      expect(
        isKubernetesObjectLogRecord({ "k8s.resource.name": resourceName }),
      ).toBe(true);
    }
  });

  test("no other log is, even one whose body holds metadata.managedFields", () => {
    for (const attributes of [
      undefined,
      null,
      {},
      { "k8s.resource.name": "" },
      { "k8s.resource.name": "  " },
      { "k8s.resource.name": 7 },
      { "resource.k8s.resource.name": "pods" },
      { "k8s.pod.name": "checkout-0", "k8s.namespace.name": "payments" },
    ]) {
      expect(
        isKubernetesObjectLogRecord(
          attributes as Record<string, unknown> | null | undefined,
        ),
      ).toBe(false);
    }
  });
});
