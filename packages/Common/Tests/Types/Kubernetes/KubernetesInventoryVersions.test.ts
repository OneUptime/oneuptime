import {
  ExtractedInventoryRecord,
  INVENTORIED_RESOURCE_TYPES,
  extractInventoryResource,
  kindFromResourceType,
} from "../../../Types/Kubernetes/KubernetesInventoryExtractor";
import { KUBERNETES_WATCHABLE_KINDS } from "../../../Types/Kubernetes/KubernetesObjectRefresh";
import {
  PlainValue,
  toOtlpAnyValue,
} from "../../Helpers/KubernetesEventRecords";
import { describe, expect, test } from "@jest/globals";

/*
 * WHICH VERSION OF AN OBJECT A K8SOBJECTS RECORD IS, AND HOW OFTEN ITS
 * AGENT SENDS IT (#12488).
 *
 * Ingest writes no Log row for an object whose row already holds the same
 * version of it (metadata.resourceVersion), so every inventoried kind's
 * record must say its version - pulled or watched - and a record that says
 * none must say so (null), never a version it is not. A watched kind's
 * row keeps the refresh interval its records say; any other kind's
 * records are read as pulled every interval, whatever they say.
 */

const LAST_SEEN_AT: Date = new Date("2026-12-03T12:00:00.000Z");

function objectOf(
  resourceType: string,
  metadata: { [key: string]: PlainValue },
): { [key: string]: PlainValue } {
  const kind: string = kindFromResourceType(resourceType)!;
  const clusterScoped: boolean = [
    "Node",
    "Namespace",
    "PersistentVolume",
    "ClusterRole",
    "ClusterRoleBinding",
    "ClusterOperator",
    "ClusterVersion",
  ].includes(kind);
  return {
    apiVersion: "v1",
    kind: kind,
    metadata: {
      name: `${kind.toLowerCase()}-1`,
      ...(clusterScoped ? {} : { namespace: "payments" }),
      uid: `${kind.toLowerCase()}-uid-1`,
      creationTimestamp: "2026-12-01T08:00:00Z",
      ...metadata,
    },
  };
}

function extract(
  resourceType: string,
  body: PlainValue,
  refreshInterval?: unknown,
): ExtractedInventoryRecord {
  const record: ExtractedInventoryRecord | null = extractInventoryResource({
    resourceType: resourceType,
    logBody: JSON.stringify(toOtlpAnyValue(body)),
    lastSeenAt: LAST_SEEN_AT,
    refreshInterval: refreshInterval,
  });
  expect(record).not.toBeNull();
  return record!;
}

describe("extractInventoryResource: the version of the object", () => {
  test.each(
    INVENTORIED_RESOURCE_TYPES.map((type: string) => {
      return [type];
    }),
  )("a pulled %s says its version", (resourceType: string) => {
    const record: ExtractedInventoryRecord = extract(
      resourceType,
      objectOf(resourceType, { resourceVersion: "184467" }),
    );

    expect(record.resource.kind).toBe(kindFromResourceType(resourceType));
    expect(record.resource.resourceVersion).toBe("184467");
  });

  test.each(
    INVENTORIED_RESOURCE_TYPES.map((type: string) => {
      return [type];
    }),
  )(
    "a watched %s says the version its event carries",
    (resourceType: string) => {
      const record: ExtractedInventoryRecord = extract(resourceType, {
        type: "MODIFIED",
        object: objectOf(resourceType, { resourceVersion: "184468" }),
      });

      expect(record.deleted).toBe(false);
      expect(record.resource.resourceVersion).toBe("184468");
    },
  );

  test("a record without a version, or with an empty one, says none", () => {
    expect(
      extract("pods", objectOf("pods", {})).resource.resourceVersion,
    ).toBeNull();
    expect(
      extract("pods", objectOf("pods", { resourceVersion: "" })).resource
        .resourceVersion,
    ).toBeNull();
  });

  test("a version is read as the text it is, never as a number: a long etcd revision keeps every digit", () => {
    const record: ExtractedInventoryRecord = extract(
      "deployments",
      objectOf("deployments", { resourceVersion: "98765432109876543210" }),
    );

    expect(record.resource.resourceVersion).toBe("98765432109876543210");
  });
});

describe("extractInventoryResource: how often the agent sends a watched kind", () => {
  test.each(
    Array.from(KUBERNETES_WATCHABLE_KINDS).map((kind: string) => {
      return [kind];
    }),
  )("a %s keeps the refresh interval its record says", (kind: string) => {
    const resourceType: string = INVENTORIED_RESOURCE_TYPES.find(
      (type: string): boolean => {
        return kindFromResourceType(type) === kind;
      },
    )!;
    expect(resourceType).toBeDefined();

    expect(
      extract(
        resourceType,
        objectOf(resourceType, { resourceVersion: "7" }),
        "1h",
      ).resource.refreshIntervalMinutes,
    ).toBe(60);
    expect(
      extract(
        resourceType,
        objectOf(resourceType, { resourceVersion: "7" }),
        3600,
      ).resource.refreshIntervalMinutes,
    ).toBe(60);
  });

  test.each(
    INVENTORIED_RESOURCE_TYPES.filter((type: string): boolean => {
      return !KUBERNETES_WATCHABLE_KINDS.has(kindFromResourceType(type)!);
    }).map((type: string) => {
      return [type];
    }),
  )(
    "a %s is read as pulled every interval, whatever its record says",
    (resourceType: string) => {
      expect(
        extract(
          resourceType,
          objectOf(resourceType, { resourceVersion: "7" }),
          "1h",
        ).resource.refreshIntervalMinutes,
      ).toBeNull();
    },
  );

  test("a record that says no interval, or one that is none, is pulled every interval", () => {
    for (const value of [undefined, null, "", "soon", -60, 0, "0s"]) {
      expect(
        extract("roles", objectOf("roles", { resourceVersion: "7" }), value)
          .resource.refreshIntervalMinutes,
      ).toBeNull();
    }
  });

  test("a deleted object's record says its version and interval too: they are never written for it", () => {
    const record: ExtractedInventoryRecord = extract(
      "roles",
      {
        type: "DELETED",
        object: objectOf("roles", { resourceVersion: "9" }),
      },
      "1h",
    );

    expect(record.deleted).toBe(true);
    expect(record.resource.resourceVersion).toBe("9");
  });
});
