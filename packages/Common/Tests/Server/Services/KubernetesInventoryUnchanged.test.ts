import KubernetesResourceService, {
  KUBERNETES_FULL_SNAPSHOT_INTERVAL_MINUTES,
  KUBERNETES_REFRESH_INTERVALS_KEPT,
  getKubernetesFullSnapshotDueAfter,
  getKubernetesFullSnapshotOffsetMs,
  getKubernetesInventoryKey,
} from "../../../Server/Services/KubernetesResourceService";
import { ParsedKubernetesResource } from "../../../Types/Kubernetes/KubernetesInventoryExtractor";
import { KubernetesHealthSeverity } from "../../../Types/Kubernetes/KubernetesHealth";
import ObjectID from "../../../Types/ObjectID";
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
 * WHAT AN UNCHANGED KUBERNETES OBJECT ASKS OF POSTGRES (#12488).
 *
 * The statements touchUnchanged and the stale sweep send, the driver stood
 * in for: an object found as its row holds it - the same version of the
 * same object, written in full since its hour began - has only when it
 * was seen and its verdict written; every value is bound and clamped as
 * the upsert clamps it; each object's hour starts at a second of its own;
 * a watched kind's row is kept three of its refresh intervals.
 * KubernetesInventoryWritesPostgres runs them against real rows.
 */

const PROJECT: ObjectID = new ObjectID("10000000-0000-4000-8000-000000000001");
const CLUSTER: ObjectID = new ObjectID("20000000-0000-4000-8000-000000000002");
const SEEN_AT: Date = new Date("2026-12-03T12:00:00.000Z");
const MINUTE_MS: number = 60 * 1000;

type QueryFunction = (
  sql: string,
  parameters: Array<unknown>,
) => Promise<unknown>;

// The statements that touch, read disks and delete.
const TOUCHES: RegExp = /^\s*UPDATE "KubernetesResource" AS r/;
const READS_DISKS: RegExp = /"latestVolumeCapacityBytes" IS NOT NULL/;
const SWEEPS: RegExp = /^\s*DELETE FROM "KubernetesResource"\s+WHERE/;

let query: Mock<QueryFunction>;
// The keys the stood-in UPDATE says it found: every one asked, unless told.
let found: ((keys: Array<string>) => Array<string>) | null;

function resource(
  kind: string,
  name: string,
  overrides: Partial<ParsedKubernetesResource> = {},
): ParsedKubernetesResource {
  return {
    kind,
    namespaceKey: kind === "Node" ? "" : "payments",
    name,
    uid: `${name}-uid`,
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
    lastSeenAt: SEEN_AT,
    resourceCreationTimestamp: null,
    healthSeverity: null,
    resourceVersion: `${name}-rv`,
    refreshIntervalMinutes: null,
    ...overrides,
  };
}

// A statement on one line, its runs of white space one space each.
function flat(sql: string): string {
  return sql.replace(/\s+/g, " ");
}

function statements(pattern: RegExp): Array<[string, Array<unknown>]> {
  return query.mock.calls.filter((call: [string, Array<unknown>]): boolean => {
    return pattern.test(call[0]);
  });
}

// Each object a touch statement asks for, as its nine bound values.
function askedOf(parameters: Array<unknown>): Array<Array<unknown>> {
  const asked: Array<Array<unknown>> = [];
  for (let at: number = 2; at < parameters.length; at += 9) {
    asked.push(parameters.slice(at, at + 9));
  }
  return asked;
}

beforeEach(() => {
  found = null;
  query = jest.fn<QueryFunction>(
    async (sql: string, parameters: Array<unknown>): Promise<unknown> => {
      if (TOUCHES.test(sql)) {
        const keys: Array<string> = askedOf(parameters).map(
          (values: Array<unknown>): string => {
            return getKubernetesInventoryKey({
              kind: values[0] as string,
              namespaceKey: values[1] as string,
              name: values[2] as string,
            });
          },
        );
        const rows: Array<{
          kind: string;
          namespaceKey: string;
          name: string;
        }> = (found ? found(keys) : keys).map(
          (
            key: string,
          ): { kind: string; namespaceKey: string; name: string } => {
            const [kind, namespaceKey, name] = key.split("\u0000");
            return {
              kind: kind!,
              namespaceKey: namespaceKey!,
              name: name!,
            };
          },
        );
        return [rows, rows.length];
      }
      if (SWEEPS.test(sql)) {
        return [[], 0];
      }
      return [];
    },
  );

  jest.spyOn(KubernetesResourceService, "getRepository").mockReturnValue({
    manager: { query: query },
  } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  delete process.env["K8S_INVENTORY_STALE_MINUTES"];
});

describe("KubernetesResourceService.touchUnchanged", () => {
  test("objects with no version, or none at all: no statement, none unchanged", async () => {
    expect(
      await KubernetesResourceService.touchUnchanged({
        projectId: PROJECT,
        kubernetesClusterId: CLUSTER,
        resources: [],
      }),
    ).toEqual(new Set());
    expect(
      await KubernetesResourceService.touchUnchanged({
        projectId: PROJECT,
        kubernetesClusterId: CLUSTER,
        resources: [
          resource("Pod", "web-0", { resourceVersion: null }),
          resource("Pod", "web-1", { resourceVersion: "" }),
          resource("Pod", "web-2", { resourceVersion: undefined }),
        ],
      }),
    ).toEqual(new Set());

    expect(query).not.toHaveBeenCalled();
  });

  test("one statement for the objects with a version, pinned to the project and the cluster, every value bound", async () => {
    const unchanged: Set<string> =
      await KubernetesResourceService.touchUnchanged({
        projectId: PROJECT,
        kubernetesClusterId: CLUSTER,
        resources: [
          resource("Pod", "web-0", {
            healthSeverity: KubernetesHealthSeverity.Warning,
          }),
          resource("Pod", "web-1", { resourceVersion: null }),
          resource("Role", "pod-reader", { refreshIntervalMinutes: 60 }),
        ],
      });

    const touches: Array<[string, Array<unknown>]> = statements(TOUCHES);
    expect(touches).toHaveLength(1);
    const [sql, parameters] = touches[0]!;

    // Only when it was seen, its verdict and its refresh interval are written.
    const written: string = flat(
      sql.slice(sql.indexOf("SET"), sql.indexOf("FROM (VALUES")),
    );
    expect(written).toBe(
      `SET "lastSeenAt" = v."lastSeenAt", "healthSeverity" = v."healthSeverity", "refreshIntervalMinutes" = v."refreshIntervalMinutes", "updatedAt" = CASE WHEN r."healthSeverity" IS DISTINCT FROM v."healthSeverity" THEN now() ELSE r."updatedAt" END `,
    );
    // Only to the row that holds that version of that object, written in full lately.
    for (const condition of [
      `r."projectId" = $1`,
      `r."kubernetesClusterId" = $2`,
      `r."resourceVersion" = v."resourceVersion"`,
      `r."uid" IS NOT DISTINCT FROM v."uid"`,
      `r."snapshotWrittenAt" >= v."writtenAfter"`,
      `r."lastSeenAt" <= v."lastSeenAt"`,
    ]) {
      expect(sql).toContain(condition);
    }
    expect(sql).toContain(`RETURNING r."kind", r."namespaceKey", r."name"`);

    expect(parameters.slice(0, 2)).toEqual([
      PROJECT.toString(),
      CLUSTER.toString(),
    ]);
    const asked: Array<Array<unknown>> = askedOf(parameters);
    expect(
      asked.map((values: Array<unknown>): unknown => {
        return values.slice(0, 8);
      }),
    ).toEqual([
      [
        "Pod",
        "payments",
        "web-0",
        "web-0-uid",
        "web-0-rv",
        SEEN_AT,
        "warning",
        null,
      ],
      [
        "Role",
        "payments",
        "pod-reader",
        "pod-reader-uid",
        "pod-reader-rv",
        SEEN_AT,
        null,
        60,
      ],
    ]);

    expect(Array.from(unchanged).sort()).toEqual(
      [
        getKubernetesInventoryKey({
          kind: "Pod",
          namespaceKey: "payments",
          name: "web-0",
        }),
        getKubernetesInventoryKey({
          kind: "Role",
          namespaceKey: "payments",
          name: "pod-reader",
        }),
      ].sort(),
    );
  });

  test("an object is unchanged only when its row was written in full since its hour began: the start of its hour is what is asked", async () => {
    const pods: Array<ParsedKubernetesResource> = [];
    for (let index: number = 0; index < 240; index++) {
      pods.push(resource("Pod", `web-${index}`));
    }

    await KubernetesResourceService.touchUnchanged({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      resources: pods,
    });

    const asked: Array<Array<unknown>> = askedOf(statements(TOUCHES)[0]![1]);
    asked.forEach((values: Array<unknown>, index: number) => {
      expect(values[8]).toEqual(
        getKubernetesFullSnapshotDueAfter(
          getKubernetesInventoryKey(pods[index]!),
          SEEN_AT,
        ),
      );
    });

    /*
     * Within the hour before the snapshot, and spread over it: a cluster's
     * objects are due a few at each five-minute pull, not all in one.
     */
    const minutesAgo: Array<number> = asked.map(
      (values: Array<unknown>): number => {
        return (SEEN_AT.getTime() - (values[8] as Date).getTime()) / MINUTE_MS;
      },
    );
    for (const minutes of minutesAgo) {
      expect(minutes).toBeGreaterThanOrEqual(0);
      expect(minutes).toBeLessThan(KUBERNETES_FULL_SNAPSHOT_INTERVAL_MINUTES);
    }
    const duePerPull: Array<number> = [];
    for (let pull: number = 0; pull < 12; pull++) {
      duePerPull.push(0);
    }
    for (const minutes of minutesAgo) {
      const pull: number = Math.floor(minutes / 5);
      duePerPull[pull] = (duePerPull[pull] || 0) + 1;
    }
    for (const due of duePerPull) {
      expect(due).toBeGreaterThan(0);
      expect(due).toBeLessThan(pods.length / 4);
    }
  });

  test("an object's hour: from a second of its own past each whole hour, the same on every server and at every time", () => {
    const key: string = getKubernetesInventoryKey(resource("Pod", "web-7"));
    const offsetMs: number = getKubernetesFullSnapshotOffsetMs(key);
    expect(offsetMs).toBeGreaterThanOrEqual(0);
    expect(offsetMs).toBeLessThan(60 * MINUTE_MS);
    expect(offsetMs % 1000).toBe(0);
    expect(getKubernetesFullSnapshotOffsetMs(key)).toBe(offsetMs);

    const hourStart: Date = new Date(
      Date.UTC(2026, 11, 3, 12, 0, 0) + offsetMs,
    );
    // At the start of its hour, and through it, the start is that.
    for (const after of [0, 1, 5 * MINUTE_MS, 60 * MINUTE_MS - 1]) {
      expect(
        getKubernetesFullSnapshotDueAfter(
          key,
          new Date(hourStart.getTime() + after),
        ),
      ).toEqual(hourStart);
    }
    // A moment before, the hour before; at the next, the next.
    expect(
      getKubernetesFullSnapshotDueAfter(key, new Date(hourStart.getTime() - 1)),
    ).toEqual(new Date(hourStart.getTime() - 60 * MINUTE_MS));
    expect(
      getKubernetesFullSnapshotDueAfter(
        key,
        new Date(hourStart.getTime() + 60 * MINUTE_MS),
      ),
    ).toEqual(new Date(hourStart.getTime() + 60 * MINUTE_MS));
  });

  test("pulled every five minutes, an unchanged object is written in full once an hour, exactly", () => {
    const keys: Array<string> = [];
    for (let index: number = 0; index < 100; index++) {
      keys.push(getKubernetesInventoryKey(resource("Pod", `web-${index}`)));
    }

    for (const key of keys) {
      // Written in full at the first pull; then whenever its hour began since.
      let writtenAt: Date = SEEN_AT;
      const fullWrites: Array<number> = [];
      for (let minutes: number = 5; minutes <= 6 * 60; minutes += 5) {
        const seenAt: Date = new Date(SEEN_AT.getTime() + minutes * MINUTE_MS);
        if (writtenAt < getKubernetesFullSnapshotDueAfter(key, seenAt)) {
          writtenAt = seenAt;
          fullWrites.push(minutes);
        }
      }

      expect(fullWrites).toHaveLength(6);
      fullWrites.slice(1).forEach((minutes: number, index: number) => {
        expect(minutes - fullWrites[index]!).toBe(
          KUBERNETES_FULL_SNAPSHOT_INTERVAL_MINUTES,
        );
      });
    }
  });

  test("a name, uid or version longer than its column is asked for as the upsert clamped it", async () => {
    await KubernetesResourceService.touchUnchanged({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      resources: [
        resource("Pod", `web-${"x".repeat(700)}`, {
          uid: "u".repeat(300),
          resourceVersion: "9".repeat(300),
        }),
      ],
    });

    const values: Array<unknown> = askedOf(statements(TOUCHES)[0]![1])[0]!;
    expect((values[2] as string).length).toBe(500);
    expect((values[3] as string).length).toBe(100);
    expect((values[4] as string).length).toBe(100);
  });

  test("1,201 objects: statements of at most 500, and every unchanged one is returned", async () => {
    const pods: Array<ParsedKubernetesResource> = [];
    for (let index: number = 0; index < 1201; index++) {
      pods.push(resource("Pod", `web-${index}`));
    }
    found = (keys: Array<string>): Array<string> => {
      // Every other object changed.
      return keys.filter((_key: string, index: number): boolean => {
        return index % 2 === 0;
      });
    };

    const unchanged: Set<string> =
      await KubernetesResourceService.touchUnchanged({
        projectId: PROJECT,
        kubernetesClusterId: CLUSTER,
        resources: pods,
      });

    expect(
      statements(TOUCHES).map((call: [string, Array<unknown>]): number => {
        return askedOf(call[1]).length;
      }),
    ).toEqual([500, 500, 201]);
    expect(unchanged.size).toBe(250 + 250 + 101);
  });

  test("a claim's and a node's verdicts are worked out with the disk their rows hold, read once; no other kind reads one", async () => {
    await KubernetesResourceService.touchUnchanged({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      resources: [resource("Pod", "web-0"), resource("Role", "pod-reader")],
    });
    expect(statements(READS_DISKS)).toEqual([]);

    query.mockClear();
    await KubernetesResourceService.touchUnchanged({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      resources: [
        resource("PersistentVolumeClaim", "data-0"),
        resource("Node", "node-1"),
        resource("Pod", "web-0"),
      ],
    });
    const reads: Array<[string, Array<unknown>]> = statements(READS_DISKS);
    expect(reads).toHaveLength(1);
    expect(reads[0]![1][2]).toEqual(["PersistentVolumeClaim", "Node"]);
    expect(reads[0]![1][3]).toEqual(["data-0", "node-1"]);
    // The disks are read before the touch.
    expect(query.mock.calls[0]![0]).toMatch(READS_DISKS);
  });

  test("the cluster's inventory is not marked changed: nothing it declares did", async () => {
    await KubernetesResourceService.touchUnchanged({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      resources: [resource("Pod", "web-0"), resource("Node", "node-1")],
    });

    expect(statements(/UPDATE "KubernetesCluster"/)).toEqual([]);
  });
});

describe("KubernetesResourceService.deleteStaleForCluster", () => {
  test("a row that says no refresh interval goes at the threshold; one that says one is kept three intervals, when that is longer", async () => {
    const olderThan: Date = new Date("2026-12-03T11:45:00.000Z");

    await KubernetesResourceService.deleteStaleForCluster({
      kubernetesClusterId: CLUSTER,
      olderThan: olderThan,
    });

    const sweeps: Array<[string, Array<unknown>]> = statements(SWEEPS);
    expect(sweeps).toHaveLength(1);
    const [sql, parameters] = sweeps[0]!;
    expect(sql).toContain(`"kubernetesClusterId" = $1`);
    expect(sql).toContain(`"lastSeenAt" < $2`);
    expect(sql).toContain(`"refreshIntervalMinutes" IS NULL`);
    expect(flat(sql)).toContain(
      `"lastSeenAt" < $2::timestamptz - make_interval( mins => GREATEST(0, $3::int * "refreshIntervalMinutes" - $4::int) )`,
    );
    expect(parameters).toEqual([
      CLUSTER.toString(),
      olderThan,
      KUBERNETES_REFRESH_INTERVALS_KEPT,
      15,
    ]);
    expect(KUBERNETES_REFRESH_INTERVALS_KEPT).toBe(3);
  });

  test("the threshold an operator set is the one taken off: K8S_INVENTORY_STALE_MINUTES", async () => {
    process.env["K8S_INVENTORY_STALE_MINUTES"] = "30";

    await KubernetesResourceService.deleteStaleForCluster({
      kubernetesClusterId: CLUSTER,
      olderThan: new Date("2026-12-03T11:30:00.000Z"),
    });

    expect(statements(SWEEPS)[0]![1][3]).toBe(30);
  });
});
