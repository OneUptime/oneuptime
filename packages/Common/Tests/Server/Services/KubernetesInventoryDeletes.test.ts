import KubernetesContainerService from "../../../Server/Services/KubernetesContainerService";
import KubernetesResourceService, {
  KubernetesInventoryObjectRef,
  getKubernetesInventoryKey,
} from "../../../Server/Services/KubernetesResourceService";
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
 * WHAT A WATCH'S DELETED RECORDS ASK OF POSTGRES (#12488).
 *
 * The statements the deletions send, the driver stood in for: one per 500
 * objects, pinned to the project and the cluster, every value bound and
 * clamped as the upsert clamps it, a row holding another object of the
 * name (another uid) kept; and the cluster's inventory marked changed only
 * when a row went. KubernetesInventoryWritesPostgres runs them against
 * real rows.
 */

const PROJECT: ObjectID = new ObjectID("10000000-0000-4000-8000-000000000001");
const CLUSTER: ObjectID = new ObjectID("20000000-0000-4000-8000-000000000002");

type QueryFunction = (
  sql: string,
  parameters: Array<unknown>,
) => Promise<unknown>;

// The statement that deletes inventory rows.
const DELETES_RESOURCES: RegExp = /^\s*DELETE FROM "KubernetesResource"/;

let resourceQuery: Mock<QueryFunction>;
let containerQuery: Mock<QueryFunction>;

// The rows a DELETE ... RETURNING sends back, as the pg driver shapes them.
function deletedRows(
  rows: Array<KubernetesInventoryObjectRef>,
): [Array<KubernetesInventoryObjectRef>, number] {
  return [rows, rows.length];
}

function objectRef(
  name: string,
  uid: string | null,
): KubernetesInventoryObjectRef {
  return { kind: "Role", namespaceKey: "payments", name: name, uid: uid };
}

function statementsLike(
  query: Mock<QueryFunction>,
  pattern: RegExp,
): Array<[string, Array<unknown>]> {
  return query.mock.calls.filter((call: [string, Array<unknown>]): boolean => {
    return pattern.test(call[0]);
  });
}

beforeEach(() => {
  resourceQuery = jest.fn<QueryFunction>(
    async (sql: string, parameters: Array<unknown>): Promise<unknown> => {
      if (DELETES_RESOURCES.test(sql)) {
        // Every object asked for went, as it was asked for.
        const rows: Array<KubernetesInventoryObjectRef> = [];
        for (let at: number = 2; at < parameters.length; at += 4) {
          rows.push({
            kind: parameters[at] as string,
            namespaceKey: parameters[at + 1] as string,
            name: parameters[at + 2] as string,
            uid: parameters[at + 3] as string | null,
          });
        }
        return deletedRows(rows);
      }
      return [[], 1];
    },
  );
  containerQuery = jest.fn<QueryFunction>(
    async (_sql: string, parameters: Array<unknown>): Promise<unknown> => {
      // Two containers of every pod asked for.
      return [[], ((parameters.length - 2) / 2) * 2];
    },
  );

  jest.spyOn(KubernetesResourceService, "getRepository").mockReturnValue({
    manager: { query: resourceQuery },
  } as never);
  jest.spyOn(KubernetesContainerService, "getRepository").mockReturnValue({
    manager: { query: containerQuery },
  } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("KubernetesResourceService.deleteObjects", () => {
  test("no objects: no statement, and the inventory did not change", async () => {
    expect(
      await KubernetesResourceService.deleteObjects({
        projectId: PROJECT,
        kubernetesClusterId: CLUSTER,
        objects: [],
      }),
    ).toEqual([]);

    expect(resourceQuery).not.toHaveBeenCalled();
  });

  test("one statement, pinned to the project and the cluster, every value bound; a row of another uid stays", async () => {
    const gone: Array<KubernetesInventoryObjectRef> =
      await KubernetesResourceService.deleteObjects({
        projectId: PROJECT,
        kubernetesClusterId: CLUSTER,
        objects: [
          objectRef("pod-reader", "uid-1"),
          { kind: "ClusterRole", namespaceKey: "", name: "admin", uid: null },
        ],
      });

    const deletes: Array<[string, Array<unknown>]> = statementsLike(
      resourceQuery,
      /DELETE FROM "KubernetesResource"/,
    );
    expect(deletes).toHaveLength(1);
    const [sql, parameters] = deletes[0]!;
    expect(sql).toContain(`r."projectId" = $1`);
    expect(sql).toContain(`r."kubernetesClusterId" = $2`);
    expect(sql).toContain(
      `(v."uid" IS NULL OR r."uid" IS NULL OR r."uid" = v."uid")`,
    );
    expect(sql).toContain(
      `RETURNING r."kind", r."namespaceKey", r."name", r."uid"`,
    );
    expect(sql).toContain(
      `($3::text, $4::text, $5::text, $6::text), ($7::text, $8::text, $9::text, $10::text)`,
    );
    expect(parameters).toEqual([
      PROJECT.toString(),
      CLUSTER.toString(),
      "Role",
      "payments",
      "pod-reader",
      "uid-1",
      "ClusterRole",
      "",
      "admin",
      null,
    ]);
    expect(
      gone.map((object: KubernetesInventoryObjectRef): string => {
        return object.name;
      }),
    ).toEqual(["pod-reader", "admin"]);
  });

  test("a name longer than its column is looked for as the upsert clamped it", async () => {
    const longName: string = `pod-${"x".repeat(700)}`;

    await KubernetesResourceService.deleteObjects({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      objects: [
        {
          kind: "Pod",
          namespaceKey: `ns-${"y".repeat(200)}`,
          name: longName,
          uid: `uid-${"z".repeat(200)}`,
        },
      ],
    });

    const parameters: Array<unknown> = statementsLike(
      resourceQuery,
      /DELETE FROM "KubernetesResource"/,
    )[0]![1];
    expect((parameters[3] as string).length).toBe(100);
    expect((parameters[4] as string).length).toBe(500);
    expect((parameters[5] as string).length).toBe(100);
    // The key a batch dedupes by is the one the statement looks for.
    expect(
      getKubernetesInventoryKey({
        kind: "Pod",
        namespaceKey: `ns-${"y".repeat(200)}`,
        name: longName,
      }),
    ).toBe([parameters[2], parameters[3], parameters[4]].join("\u0000"));
  });

  test("1,201 objects: three statements of at most 500, and every row that went is returned", async () => {
    const objects: Array<KubernetesInventoryObjectRef> = [];
    for (let index: number = 0; index < 1201; index++) {
      objects.push(objectRef(`role-${index}`, `uid-${index}`));
    }

    const gone: Array<KubernetesInventoryObjectRef> =
      await KubernetesResourceService.deleteObjects({
        projectId: PROJECT,
        kubernetesClusterId: CLUSTER,
        objects: objects,
      });

    const deletes: Array<[string, Array<unknown>]> = statementsLike(
      resourceQuery,
      /DELETE FROM "KubernetesResource"/,
    );
    expect(
      deletes.map((call: [string, Array<unknown>]): number => {
        return (call[1].length - 2) / 4;
      }),
    ).toEqual([500, 500, 201]);
    expect(gone).toHaveLength(1201);
  });

  test("the cluster's inventory changed when a row went, once, and not when none did", async () => {
    await KubernetesResourceService.deleteObjects({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      objects: [objectRef("a", "uid-a"), objectRef("b", "uid-b")],
    });
    const marks: Array<[string, Array<unknown>]> = statementsLike(
      resourceQuery,
      /UPDATE "KubernetesCluster"/,
    );
    expect(marks).toHaveLength(1);
    expect(marks[0]![0]).toContain(`"inventoryChangedAt" = now()`);
    expect(marks[0]![1][0]).toBe(CLUSTER.toString());

    resourceQuery.mockClear();
    resourceQuery.mockImplementation(async (sql: string): Promise<unknown> => {
      // Nothing matched: the rows hold other objects of these names.
      return DELETES_RESOURCES.test(sql) ? deletedRows([]) : [[], 1];
    });

    expect(
      await KubernetesResourceService.deleteObjects({
        projectId: PROJECT,
        kubernetesClusterId: CLUSTER,
        objects: [objectRef("a", "uid-a-old")],
      }),
    ).toEqual([]);
    expect(statementsLike(resourceQuery, /UPDATE "KubernetesCluster"/)).toEqual(
      [],
    );
  });
});

describe("KubernetesContainerService.deleteForPods", () => {
  test("no pods: no statement", async () => {
    expect(
      await KubernetesContainerService.deleteForPods({
        projectId: PROJECT,
        kubernetesClusterId: CLUSTER,
        pods: [],
      }),
    ).toBe(0);

    expect(containerQuery).not.toHaveBeenCalled();
  });

  test("every container of each pod, pinned to the project and the cluster, its names clamped; how many went", async () => {
    const longPod: string = `pod-${"x".repeat(700)}`;

    const deleted: number = await KubernetesContainerService.deleteForPods({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      pods: [
        { podNamespaceKey: "payments", podName: "checkout-0" },
        { podNamespaceKey: "payments", podName: longPod },
      ],
    });

    expect(containerQuery).toHaveBeenCalledTimes(1);
    const [sql, parameters] = containerQuery.mock.calls[0]!;
    expect(sql).toContain(`DELETE FROM "KubernetesContainer"`);
    expect(sql).toContain(`c."projectId" = $1`);
    expect(sql).toContain(`c."kubernetesClusterId" = $2`);
    expect(sql).toContain(`c."podNamespaceKey" = v."ns"`);
    expect(sql).toContain(`c."podName" = v."pod"`);
    // Not by a container's name: every container of the pod goes.
    expect(sql).not.toContain(`c."name"`);
    expect(parameters.slice(0, 4)).toEqual([
      PROJECT.toString(),
      CLUSTER.toString(),
      "payments",
      "checkout-0",
    ]);
    expect((parameters[5] as string).length).toBe(500);
    expect(deleted).toBe(4);
  });

  test("1,001 pods: statements of at most 500, their counts summed", async () => {
    const pods: Array<{ podNamespaceKey: string; podName: string }> = [];
    for (let index: number = 0; index < 1001; index++) {
      pods.push({ podNamespaceKey: "payments", podName: `web-${index}` });
    }

    const deleted: number = await KubernetesContainerService.deleteForPods({
      projectId: PROJECT,
      kubernetesClusterId: CLUSTER,
      pods: pods,
    });

    expect(
      containerQuery.mock.calls.map(
        (call: [string, Array<unknown>]): number => {
          return (call[1].length - 2) / 2;
        },
      ),
    ).toEqual([500, 500, 1]);
    expect(deleted).toBe(2002);
  });
});
