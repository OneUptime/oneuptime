import {
  ExtractedInventoryRecord,
  extractInventoryResource,
} from "../../../Types/Kubernetes/KubernetesInventoryExtractor";
import {
  KubernetesObjectLogRecord,
  KubernetesObjectMetadata,
  KubernetesWatchEventType,
  extractObjectFromLogBody,
  extractObjectRecordFromLogBody,
  getKvStringValue,
  getKvValue,
  parseMetadata,
} from "../../../Types/Kubernetes/KubernetesObjectParser";
import { JSONObject } from "../../../Types/JSON";
import {
  PlainValue,
  toOtlpAnyValue,
} from "../../Helpers/KubernetesEventRecords";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A K8SOBJECTS RECORD SAYS, PULLED OR WATCHED (#12488).
 *
 * The agent's k8sobjects receiver sends an object in one of two bodies: in
 * pull mode the object itself, in watch mode the watch event that sent it,
 * {type: ADDED | MODIFIED | DELETED, object}. Ingest read only the object,
 * so a DELETED record was stored as a live object. These pin what the
 * parser and the inventory extractor now read of each: the object, the
 * event, and which version of the object it is (metadata.resourceVersion).
 */

const LAST_SEEN_AT: Date = new Date("2026-12-03T12:00:00.000Z");

function pod(resourceVersion: string): { [key: string]: PlainValue } {
  return {
    apiVersion: "v1",
    kind: "Pod",
    metadata: {
      name: "checkout-0",
      namespace: "payments",
      uid: "pod-uid-1",
      resourceVersion: resourceVersion,
      creationTimestamp: "2026-12-01T08:00:00Z",
      labels: { app: "checkout" },
    },
    spec: {
      nodeName: "node-1",
      containers: [{ name: "checkout", image: "registry/checkout:1.4.2" }],
    },
    status: {
      phase: "Running",
      containerStatuses: [
        {
          name: "checkout",
          ready: true,
          restartCount: 0,
          state: { running: { startedAt: "2026-12-01T08:00:30Z" } },
        },
      ],
    },
  };
}

function pulledBody(object: PlainValue): string {
  return JSON.stringify(toOtlpAnyValue(object));
}

function watchedBody(type: string, object: PlainValue): string {
  return JSON.stringify(toOtlpAnyValue({ type: type, object: object }));
}

function extractedPod(body: string): ExtractedInventoryRecord {
  const record: ExtractedInventoryRecord | null = extractInventoryResource({
    resourceType: "pods",
    logBody: body,
    lastSeenAt: LAST_SEEN_AT,
  });
  expect(record).not.toBeNull();
  return record!;
}

describe("extractObjectRecordFromLogBody: the object, and the watch event that sent it", () => {
  test("a pulled object is the object, sent by no watch event", () => {
    const record: KubernetesObjectLogRecord | null =
      extractObjectRecordFromLogBody(pulledBody(pod("41")));

    expect(record).not.toBeNull();
    expect(record!.watchEventType).toBeNull();
    expect(getKvStringValue(record!.object, "kind")).toBe("Pod");
  });

  test.each([
    KubernetesWatchEventType.Added,
    KubernetesWatchEventType.Modified,
    KubernetesWatchEventType.Deleted,
  ])(
    "a watched object's %s event is read, and the object is the one it carries",
    (type: KubernetesWatchEventType) => {
      const record: KubernetesObjectLogRecord | null =
        extractObjectRecordFromLogBody(watchedBody(type, pod("42")));

      expect(record!.watchEventType).toBe(type);
      expect(getKvStringValue(record!.object, "kind")).toBe("Pod");
      expect(metadataOf(record!.object).resourceVersion).toBe("42");
    },
  );

  test("an object pulled with a field named type of its own - an Event's Normal or Warning, a Secret's Opaque - is not read as a watch event", () => {
    const event: { [key: string]: PlainValue } = {
      apiVersion: "v1",
      kind: "Event",
      type: "Warning",
      reason: "BackOff",
      metadata: { name: "checkout-0.1", namespace: "payments", uid: "ev-1" },
    };

    const record: KubernetesObjectLogRecord | null =
      extractObjectRecordFromLogBody(pulledBody(event));

    expect(record!.watchEventType).toBeNull();
    expect(getKvStringValue(record!.object, "type")).toBe("Warning");
  });

  test("a watch body whose type is missing says no event", () => {
    const record: KubernetesObjectLogRecord | null =
      extractObjectRecordFromLogBody(
        JSON.stringify(toOtlpAnyValue({ object: pod("43") })),
      );

    expect(record!.watchEventType).toBeNull();
    expect(getKvStringValue(record!.object, "kind")).toBe("Pod");
  });

  test("extractObjectFromLogBody still answers the object alone, for both bodies, and null for what is neither", () => {
    expect(
      getKvStringValue(extractObjectFromLogBody(pulledBody(pod("1")))!, "kind"),
    ).toBe("Pod");
    expect(
      getKvStringValue(
        extractObjectFromLogBody(
          watchedBody(KubernetesWatchEventType.Deleted, pod("2")),
        )!,
        "kind",
      ),
    ).toBe("Pod");
    expect(extractObjectFromLogBody("not json")).toBeNull();
    expect(
      extractObjectFromLogBody(JSON.stringify({ stringValue: "x" })),
    ).toBeNull();
    expect(
      extractObjectFromLogBody(JSON.stringify(toOtlpAnyValue({ note: "x" }))),
    ).toBeNull();
    expect(extractObjectRecordFromLogBody("not json")).toBeNull();
  });
});

describe("parseMetadata reads which version of the object a record is", () => {
  test("metadata.resourceVersion is read as it came", () => {
    expect(metadataOf(objectOf(pod("123456"))).resourceVersion).toBe("123456");
  });

  test("an object sent without one has none: an empty string", () => {
    const withoutVersion: { [key: string]: PlainValue } = pod("1");
    delete (withoutVersion["metadata"] as { [key: string]: PlainValue })[
      "resourceVersion"
    ];

    expect(metadataOf(objectOf(withoutVersion)).resourceVersion).toBe("");
  });
});

describe("extractInventoryResource: a watch's DELETED record deletes, and is never a live object", () => {
  test("a pulled pod is a live object, with its containers", () => {
    const record: ExtractedInventoryRecord = extractedPod(
      pulledBody(pod("41")),
    );

    expect(record.deleted).toBe(false);
    expect(record.resource.kind).toBe("Pod");
    expect(record.containers).toHaveLength(1);
  });

  test("a watched pod ADDED or MODIFIED is a live object, with its containers", () => {
    for (const type of [
      KubernetesWatchEventType.Added,
      KubernetesWatchEventType.Modified,
    ]) {
      const record: ExtractedInventoryRecord = extractedPod(
        watchedBody(type, pod("42")),
      );

      expect(record.deleted).toBe(false);
      expect(record.containers).toHaveLength(1);
      expect(record.resource.name).toBe("checkout-0");
    }
  });

  test("a watched pod DELETED is a deletion of that pod - its key and uid - with no containers", () => {
    const record: ExtractedInventoryRecord = extractedPod(
      watchedBody(KubernetesWatchEventType.Deleted, pod("43")),
    );

    expect(record.deleted).toBe(true);
    expect(record.containers).toEqual([]);
    expect(record.resource).toMatchObject({
      kind: "Pod",
      namespaceKey: "payments",
      name: "checkout-0",
      uid: "pod-uid-1",
    });
  });

  test("the event's type is read whatever its case", () => {
    expect(extractedPod(watchedBody("deleted", pod("44"))).deleted).toBe(true);
    expect(extractedPod(watchedBody("Deleted", pod("45"))).deleted).toBe(true);
  });

  test("a cluster-scoped object deleted - a ClusterRole the Compliance page reads - is a deletion too", () => {
    const record: ExtractedInventoryRecord | null = extractInventoryResource({
      resourceType: "clusterroles",
      logBody: watchedBody(KubernetesWatchEventType.Deleted, {
        apiVersion: "rbac.authorization.k8s.io/v1",
        kind: "ClusterRole",
        metadata: {
          name: "ci-deployer",
          uid: "cr-uid-1",
          resourceVersion: "9",
        },
        rules: [{ apiGroups: [""], resources: ["pods"], verbs: ["*"] }],
      }),
      lastSeenAt: LAST_SEEN_AT,
    });

    expect(record?.deleted).toBe(true);
    expect(record?.resource).toMatchObject({
      kind: "ClusterRole",
      namespaceKey: "",
      name: "ci-deployer",
      uid: "cr-uid-1",
    });
  });
});

// The object of a pulled body, as the parser reads it.
function objectOf(object: PlainValue): JSONObject {
  return extractObjectFromLogBody(pulledBody(object))!;
}

// An object's metadata, as the typed parsers read it.
function metadataOf(object: JSONObject): KubernetesObjectMetadata {
  return parseMetadata(getKvValue(object, "metadata") as JSONObject);
}
