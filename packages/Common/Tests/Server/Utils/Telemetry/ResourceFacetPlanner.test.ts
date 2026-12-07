import ResourceFacetPlanner, {
  ListedResourceFacets,
  PlannedFacetValue,
  ResourceFacetsCounter,
} from "../../../../Server/Utils/Telemetry/ResourceFacetPlanner";
import { TelemetryReadScope } from "../../../../Server/Utils/Telemetry/TelemetryReadScope";
import ResourceFacetResolver, {
  ResolvedFacetValue,
  ResourceFacetEntity,
  ResourceFacetListSpec,
} from "../../../../Server/Utils/Telemetry/ResourceFacetResolver";
import ObjectID from "../../../../Types/ObjectID";
import { RESOURCE_FACET_CATALOG_KEYS } from "../../../../Types/Telemetry/ResourceFacetCatalog";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * The planner decides which ClickHouse count queries a facets request
 * actually runs. The contract that matters: a resource facet whose Postgres
 * listing is empty answers [] WITHOUT a count query (the explorers request
 * every catalog resource type, and most projects have few of them), while
 * everything else keeps the response it had before — plain facets counted
 * as-is, resource facets as the listed rows with counts merged in, and every
 * failure contained to its own facet.
 *
 * The Postgres listing is stubbed at ResourceFacetResolver.listEntities; the
 * merge is the real one.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();

interface ListEntitiesSpy {
  mock: { calls: Array<Array<unknown>> };
  mockImplementation: (
    implementation: (
      projectId: ObjectID,
      specs: Array<ResourceFacetListSpec>,
    ) => Promise<ListedResourceFacets>,
  ) => unknown;
}

let listEntitiesSpy: ListEntitiesSpy;
let listedRows: ListedResourceFacets;

function entity(id: string, displayName: string): ResourceFacetEntity {
  return { id, displayName };
}

function specsListed(): Array<ResourceFacetListSpec> {
  const call: Array<unknown> | undefined = listEntitiesSpy.mock.calls[0];
  return (call ? call[1] : []) as Array<ResourceFacetListSpec>;
}

/*
 * A counter that records which facets were counted and answers from a
 * fixture table (or throws for keys listed in `failing`).
 */
function makeCounter(data: {
  values?: Record<string, Array<PlannedFacetValue>>;
  failing?: Array<string>;
}): {
  counted: Array<string>;
  countFacet: (facetKey: string) => Promise<Array<PlannedFacetValue>>;
} {
  const counted: Array<string> = [];

  return {
    counted,
    countFacet: async (facetKey: string): Promise<Array<PlannedFacetValue>> => {
      counted.push(facetKey);

      if ((data.failing || []).includes(facetKey)) {
        throw new Error(`clickhouse timeout for ${facetKey}`);
      }

      return (data.values || {})[facetKey] || [];
    },
  };
}

beforeEach(() => {
  listedRows = {};

  listEntitiesSpy = jest
    .spyOn(ResourceFacetResolver, "listEntities")
    .mockImplementation(
      async (
        _projectId: ObjectID,
        specs: Array<ResourceFacetListSpec>,
      ): Promise<ListedResourceFacets> => {
        return Object.fromEntries(
          specs.map(
            (
              spec: ResourceFacetListSpec,
            ): [string, Array<ResourceFacetEntity>] => {
              return [spec.facetKey, listedRows[spec.facetKey] || []];
            },
          ),
        );
      },
    ) as unknown as ListEntitiesSpy;
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ResourceFacetPlanner.getResourceFacetKeys", () => {
  test("keeps only resolver keys, de-duplicated, in request order", () => {
    expect(
      ResourceFacetPlanner.getResourceFacetKeys([
        "severityText",
        "kubernetesClusterId",
        "primaryEntityId",
        "kubernetesClusterId",
        "resource.host.name",
        "iotFleetId",
      ]),
    ).toEqual(["kubernetesClusterId", "primaryEntityId", "iotFleetId"]);
  });

  test("every catalog key is a resource facet key", () => {
    expect(
      ResourceFacetPlanner.getResourceFacetKeys([
        ...RESOURCE_FACET_CATALOG_KEYS,
      ]),
    ).toEqual([...RESOURCE_FACET_CATALOG_KEYS]);
  });

  test("uniqueFacetKeys keeps the first occurrence of each key", () => {
    expect(
      ResourceFacetPlanner.uniqueFacetKeys(["b", "a", "b", "c", "a"]),
    ).toEqual(["b", "a", "c"]);
  });
});

describe("ResourceFacetPlanner.listResourceFacets", () => {
  test("lists only the requested resource facets, with their search text and the limit", async () => {
    listedRows = { hostId: [entity("h1", "web-1")] };

    const listed: ListedResourceFacets =
      await ResourceFacetPlanner.listResourceFacets({
        projectId: PROJECT_ID,
        facetKeys: ["severityText", "hostId", "cephClusterId", "hostId"],
        facetSearchText: { hostId: "web", severityText: "err" },
        limit: 200,
      });

    expect(listed).toEqual({
      hostId: [entity("h1", "web-1")],
      cephClusterId: [],
    });
    expect(listEntitiesSpy.mock.calls).toHaveLength(1);
    expect(listEntitiesSpy.mock.calls[0]![0]).toBe(PROJECT_ID);
    expect(specsListed()).toEqual([
      { facetKey: "hostId", searchText: "web", limit: 200 },
      { facetKey: "cephClusterId", searchText: undefined, limit: 200 },
    ]);
  });

  test("no resource facet requested means no Postgres round trip", async () => {
    const listed: ListedResourceFacets =
      await ResourceFacetPlanner.listResourceFacets({
        projectId: PROJECT_ID,
        facetKeys: ["severityText", "statusCode"],
        limit: 500,
      });

    expect(listed).toEqual({});
    expect(listEntitiesSpy.mock.calls).toHaveLength(0);
  });

  test("never rejects: an unexpected listing failure lists nothing", async () => {
    listEntitiesSpy.mockImplementation(
      async (): Promise<ListedResourceFacets> => {
        throw new Error("unexpected");
      },
    );

    await expect(
      ResourceFacetPlanner.listResourceFacets({
        projectId: PROJECT_ID,
        facetKeys: ["hostId"],
        limit: 500,
      }),
    ).resolves.toEqual({});
  });

  test("never rejects on a malformed key list either", async () => {
    await expect(
      ResourceFacetPlanner.listResourceFacets({
        projectId: PROJECT_ID,
        facetKeys: 42 as unknown as Array<string>,
        limit: 500,
      }),
    ).resolves.toEqual({});
  });
});

describe("ResourceFacetPlanner.countPerFacet", () => {
  test("a resource facet with no listed rows answers [] and skips its count query", async () => {
    listedRows = { hostId: [entity("h1", "web-1")] };
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: { hostId: [{ value: "h1", count: 7 }] },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["hostId", "proxmoxClusterId", "iotFleetId"],
      limit: 500,
      countFacet: counter.countFacet,
    });

    expect(facets).toEqual({
      hostId: [{ value: "h1", count: 7, displayName: "web-1" }],
      proxmoxClusterId: [],
      iotFleetId: [],
    });
    expect(counter.counted).toEqual(["hostId"]);
  });

  test("requesting every catalog type in a project with none of them runs no resource count at all", async () => {
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: { severityText: [{ value: "Error", count: 3 }] },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["severityText", ...RESOURCE_FACET_CATALOG_KEYS],
      limit: 500,
      countFacet: counter.countFacet,
    });

    expect(counter.counted).toEqual(["severityText"]);
    expect(facets["severityText"]).toEqual([{ value: "Error", count: 3 }]);
    for (const facetKey of RESOURCE_FACET_CATALOG_KEYS) {
      expect(facets[facetKey]).toEqual([]);
    }
  });

  test("non-resource facets are always counted and returned as the counter gave them", async () => {
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: {
        severityText: [
          { value: "Error", count: 3 },
          { value: "Info", count: 9 },
        ],
        "resource.host.name": [{ value: "web-1", count: 2 }],
      },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["severityText", "resource.host.name"],
      limit: 500,
      countFacet: counter.countFacet,
    });

    // Order and shape untouched: only resource facets are re-sorted.
    expect(facets).toEqual({
      severityText: [
        { value: "Error", count: 3 },
        { value: "Info", count: 9 },
      ],
      "resource.host.name": [{ value: "web-1", count: 2 }],
    });
    expect(counter.counted.sort()).toEqual([
      "resource.host.name",
      "severityText",
    ]);
    expect(listEntitiesSpy.mock.calls).toHaveLength(0);
  });

  test("merges counts into the listed rows: count 0 for quiet rows, busiest first, unlisted ids ignored", async () => {
    listedRows = {
      kubernetesClusterId: [
        entity("c1", "alpha"),
        entity("c2", "beta"),
        entity("c3", "gamma"),
      ],
    };
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: {
        kubernetesClusterId: [
          { value: "c3", count: 40 },
          { value: "c1", count: 5 },
          { value: "not-a-project-cluster", count: 99 },
        ],
      },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["kubernetesClusterId"],
      limit: 500,
      countFacet: counter.countFacet,
    });

    expect(facets["kubernetesClusterId"]).toEqual([
      { value: "c3", count: 40, displayName: "gamma" },
      { value: "c1", count: 5, displayName: "alpha" },
      { value: "c2", count: 0, displayName: "beta" },
    ]);
  });

  test("a failing count degrades a plain facet to []", async () => {
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: { environment: [{ value: "prod", count: 1 }] },
      failing: ["exceptionType"],
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["exceptionType", "environment"],
      limit: 500,
      countFacet: counter.countFacet,
    });

    expect(facets).toEqual({
      exceptionType: [],
      environment: [{ value: "prod", count: 1 }],
    });
  });

  test("a failing count keeps a resource facet's listed rows, at count 0", async () => {
    listedRows = {
      primaryEntityId: [entity("s2", "checkout"), entity("s1", "api")],
    };
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      failing: ["primaryEntityId"],
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["primaryEntityId"],
      limit: 500,
      countFacet: counter.countFacet,
    });

    expect(counter.counted).toEqual(["primaryEntityId"]);
    expect(facets["primaryEntityId"]).toEqual([
      { value: "s1", count: 0, displayName: "api" },
      { value: "s2", count: 0, displayName: "checkout" },
    ]);
  });

  test("a synchronously throwing counter is contained too", async () => {
    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["severityText"],
      limit: 500,
      countFacet: (): Promise<Array<PlannedFacetValue>> => {
        throw new Error("invalid facetKey");
      },
    });

    expect(facets).toEqual({ severityText: [] });
  });

  test("a failed listing answers [] for every resource facet and counts none of them", async () => {
    listEntitiesSpy.mockImplementation(
      async (): Promise<ListedResourceFacets> => {
        throw new Error("postgres down");
      },
    );
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: {
        hostId: [{ value: "h1", count: 7 }],
        severityText: [{ value: "Error", count: 1 }],
      },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["hostId", "severityText"],
      limit: 500,
      countFacet: counter.countFacet,
    });

    expect(facets).toEqual({
      hostId: [],
      severityText: [{ value: "Error", count: 1 }],
    });
    expect(counter.counted).toEqual(["severityText"]);
  });

  test("facet search text reaches the listing, and a search that matched nothing skips the count", async () => {
    listedRows = {};
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: { vmwareVCenterId: [{ value: "v1", count: 3 }] },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["vmwareVCenterId"],
      facetSearchText: { vmwareVCenterId: "no-such-vcenter" },
      limit: 25,
      countFacet: counter.countFacet,
    });

    expect(specsListed()).toEqual([
      {
        facetKey: "vmwareVCenterId",
        searchText: "no-such-vcenter",
        limit: 25,
      },
    ]);
    expect(facets).toEqual({ vmwareVCenterId: [] });
    expect(counter.counted).toEqual([]);
  });

  test("lists all resource facets in ONE batched listing call", async () => {
    const counter: ReturnType<typeof makeCounter> = makeCounter({});

    await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["primaryEntityId", "hostId", "severityText", "iotFleetId"],
      limit: 500,
      countFacet: counter.countFacet,
    });

    expect(listEntitiesSpy.mock.calls).toHaveLength(1);
    expect(
      specsListed().map((spec: ResourceFacetListSpec): string => {
        return spec.facetKey;
      }),
    ).toEqual(["primaryEntityId", "hostId", "iotFleetId"]);
  });

  test("a repeated key is counted once and appears once", async () => {
    listedRows = { hostId: [entity("h1", "web-1")] };
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: {
        hostId: [{ value: "h1", count: 1 }],
        severityText: [{ value: "Error", count: 1 }],
      },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["hostId", "severityText", "hostId", "severityText"],
      limit: 500,
      countFacet: counter.countFacet,
    });

    expect(Object.keys(facets).sort()).toEqual(["hostId", "severityText"]);
    expect(counter.counted.sort()).toEqual(["hostId", "severityText"]);
  });

  test("an empty request answers {} and runs nothing", async () => {
    const counter: ReturnType<typeof makeCounter> = makeCounter({});

    await expect(
      ResourceFacetPlanner.countPerFacet({
        projectId: PROJECT_ID,
        facetKeys: [],
        limit: 500,
        countFacet: counter.countFacet,
      }),
    ).resolves.toEqual({});
    expect(counter.counted).toEqual([]);
    expect(listEntitiesSpy.mock.calls).toHaveLength(0);
  });

  test("plain facets are counted without waiting for the Postgres listing", async () => {
    const listing: { release: () => void } = {
      release: (): void => {
        // replaced below
      },
    };

    listEntitiesSpy.mockImplementation(
      (
        _projectId: ObjectID,
        specs: Array<ResourceFacetListSpec>,
      ): Promise<ListedResourceFacets> => {
        return new Promise<ListedResourceFacets>(
          (resolve: (value: ListedResourceFacets) => void): void => {
            listing.release = (): void => {
              resolve(
                Object.fromEntries(
                  specs.map(
                    (
                      spec: ResourceFacetListSpec,
                    ): [string, Array<ResourceFacetEntity>] => {
                      return [spec.facetKey, [entity("h1", "web-1")]];
                    },
                  ),
                ),
              );
            };
          },
        );
      },
    );

    const counter: ReturnType<typeof makeCounter> = makeCounter({});

    const pending: Promise<Record<string, Array<PlannedFacetValue>>> =
      ResourceFacetPlanner.countPerFacet({
        projectId: PROJECT_ID,
        facetKeys: ["hostId", "severityText"],
        limit: 500,
        countFacet: counter.countFacet,
      });

    // Let every already-runnable continuation run.
    for (let tick: number = 0; tick < 10; tick++) {
      await Promise.resolve();
    }

    // The plain facet is already counting; the resource facet is not.
    expect(counter.counted).toEqual(["severityText"]);

    listing.release();

    await expect(pending).resolves.toEqual({
      hostId: [{ value: "h1", count: 0, displayName: "web-1" }],
      severityText: [],
    });
    expect(counter.counted).toEqual(["severityText", "hostId"]);
  });
});

/*
 * A shared count of every resource facet that listed rows (#12274): records
 * each call's keys, answers from a fixture table, or fails.
 */
function makeSharedCounter(data: {
  values?: Record<string, Array<PlannedFacetValue>>;
  fails?: "rejects" | "throws" | undefined;
}): {
  calls: Array<Array<string>>;
  countResourceFacets: ResourceFacetsCounter;
} {
  const calls: Array<Array<string>> = [];

  return {
    calls,
    countResourceFacets: (
      facetKeys: Array<string>,
    ): Promise<Record<string, Array<PlannedFacetValue>>> => {
      calls.push([...facetKeys]);

      if (data.fails === "throws") {
        throw new Error("shared count threw");
      }

      if (data.fails === "rejects") {
        return Promise.reject(new Error("shared count timed out"));
      }

      return Promise.resolve(
        Object.fromEntries(
          facetKeys.map(
            (facetKey: string): [string, Array<PlannedFacetValue>] => {
              return [facetKey, (data.values || {})[facetKey] || []];
            },
          ),
        ),
      );
    },
  };
}

describe("ResourceFacetPlanner.countPerFacet with one shared resource count (#12274)", () => {
  test("Services and every resource type that listed rows are counted by ONE call; plain facets each by their own", async () => {
    listedRows = {
      primaryEntityId: [entity("s1", "checkout"), entity("s2", "billing")],
      hostId: [entity("h1", "web-1")],
      rumApplicationId: [entity("r1", "storefront")],
      kubernetesClusterId: [entity("c1", "prod")],
    };
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: { exceptionType: [{ value: "TypeError", count: 4 }] },
    });
    const shared: ReturnType<typeof makeSharedCounter> = makeSharedCounter({
      values: {
        primaryEntityId: [
          { value: "s2", count: 30 },
          { value: "s1", count: 8 },
        ],
        hostId: [{ value: "h1", count: 5 }],
        rumApplicationId: [{ value: "r1", count: 12 }],
      },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: [
        "primaryEntityId",
        ...RESOURCE_FACET_CATALOG_KEYS,
        "exceptionType",
      ],
      limit: 500,
      countFacet: counter.countFacet,
      countResourceFacets: shared.countResourceFacets,
    });

    // One call, of the facets that listed rows, in request order.
    expect(shared.calls).toEqual([
      ["primaryEntityId", "hostId", "kubernetesClusterId", "rumApplicationId"],
    ]);
    // No resource facet is counted on its own.
    expect(counter.counted).toEqual(["exceptionType"]);

    expect(facets["primaryEntityId"]).toEqual([
      { value: "s2", count: 30, displayName: "billing" },
      { value: "s1", count: 8, displayName: "checkout" },
    ]);
    expect(facets["hostId"]).toEqual([
      { value: "h1", count: 5, displayName: "web-1" },
    ]);
    expect(facets["rumApplicationId"]).toEqual([
      { value: "r1", count: 12, displayName: "storefront" },
    ]);
    // Listed, and nothing in the window: its rows at count 0.
    expect(facets["kubernetesClusterId"]).toEqual([
      { value: "c1", count: 0, displayName: "prod" },
    ]);
    // Listed nothing: [], as before.
    expect(facets["dockerSwarmClusterId"]).toEqual([]);
    expect(facets["exceptionType"]).toEqual([{ value: "TypeError", count: 4 }]);
    expect(Object.keys(facets)).toEqual([
      "primaryEntityId",
      ...RESOURCE_FACET_CATALOG_KEYS,
      "exceptionType",
    ]);
  });

  test("answers what a count per facet answers, for the same counts", async () => {
    listedRows = {
      primaryEntityId: [entity("s1", "checkout"), entity("s2", "billing")],
      hostId: [entity("h1", "web-1"), entity("h2", "web-2")],
      iotFleetId: [entity("f1", "sensors")],
    };
    const values: Record<string, Array<PlannedFacetValue>> = {
      primaryEntityId: [
        { value: "s1", count: 3 },
        { value: "unlisted", count: 99 },
      ],
      hostId: [{ value: "h2", count: 6 }],
      environment: [{ value: "prod", count: 9 }],
    };
    const facetKeys: Array<string> = [
      "primaryEntityId",
      "hostId",
      "iotFleetId",
      "proxmoxClusterId",
      "environment",
    ];

    const perFacet: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys,
      limit: 500,
      countFacet: makeCounter({ values }).countFacet,
    });
    const sharedFacets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys,
      limit: 500,
      countFacet: makeCounter({ values }).countFacet,
      countResourceFacets: makeSharedCounter({ values }).countResourceFacets,
    });

    expect(sharedFacets).toEqual(perFacet);
  });

  test("nothing listed: the shared count never runs", async () => {
    const shared: ReturnType<typeof makeSharedCounter> = makeSharedCounter({});
    const counter: ReturnType<typeof makeCounter> = makeCounter({});

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS],
      limit: 500,
      countFacet: counter.countFacet,
      countResourceFacets: shared.countResourceFacets,
    });

    expect(shared.calls).toEqual([]);
    expect(counter.counted).toEqual([]);
    for (const facetKey of [
      "primaryEntityId",
      ...RESOURCE_FACET_CATALOG_KEYS,
    ]) {
      expect(facets[facetKey]).toEqual([]);
    }
  });

  test("no resource facet asked for: no listing and no shared count", async () => {
    const shared: ReturnType<typeof makeSharedCounter> = makeSharedCounter({});
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: { environment: [{ value: "prod", count: 2 }] },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["exceptionType", "environment"],
      limit: 500,
      countFacet: counter.countFacet,
      countResourceFacets: shared.countResourceFacets,
    });

    expect(facets).toEqual({
      exceptionType: [],
      environment: [{ value: "prod", count: 2 }],
    });
    expect(shared.calls).toEqual([]);
    expect(listEntitiesSpy.mock.calls).toHaveLength(0);
  });

  test.each(["rejects", "throws"] as const)(
    "a shared count that %s keeps every listed facet's rows, at count 0",
    async (fails: "rejects" | "throws") => {
      listedRows = {
        primaryEntityId: [entity("s1", "checkout")],
        hostId: [entity("h1", "web-1")],
      };
      const counter: ReturnType<typeof makeCounter> = makeCounter({
        values: { environment: [{ value: "prod", count: 2 }] },
      });

      const facets: Record<
        string,
        Array<PlannedFacetValue>
      > = await ResourceFacetPlanner.countPerFacet({
        projectId: PROJECT_ID,
        facetKeys: ["primaryEntityId", "hostId", "environment"],
        limit: 500,
        countFacet: counter.countFacet,
        countResourceFacets: makeSharedCounter({ fails }).countResourceFacets,
      });

      expect(facets).toEqual({
        primaryEntityId: [{ value: "s1", count: 0, displayName: "checkout" }],
        hostId: [{ value: "h1", count: 0, displayName: "web-1" }],
        // A plain facet is not touched by it.
        environment: [{ value: "prod", count: 2 }],
      });
    },
  );

  test("a facet the shared count did not answer keeps its rows at count 0", async () => {
    listedRows = {
      primaryEntityId: [entity("s1", "checkout")],
      hostId: [entity("h1", "web-1")],
    };

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["primaryEntityId", "hostId"],
      limit: 500,
      countFacet: makeCounter({}).countFacet,
      countResourceFacets: (): Promise<
        Record<string, Array<PlannedFacetValue>>
      > => {
        return Promise.resolve({
          primaryEntityId: [{ value: "s1", count: 4 }],
        });
      },
    });

    expect(facets).toEqual({
      primaryEntityId: [{ value: "s1", count: 4, displayName: "checkout" }],
      hostId: [{ value: "h1", count: 0, displayName: "web-1" }],
    });
  });

  test("a key asked for twice is counted once and answered once", async () => {
    listedRows = {
      hostId: [entity("h1", "web-1")],
      primaryEntityId: [entity("s1", "checkout")],
    };
    const shared: ReturnType<typeof makeSharedCounter> = makeSharedCounter({
      values: {
        hostId: [{ value: "h1", count: 2 }],
        primaryEntityId: [{ value: "s1", count: 6 }],
      },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["hostId", "hostId", "primaryEntityId"],
      limit: 500,
      countFacet: makeCounter({}).countFacet,
      countResourceFacets: shared.countResourceFacets,
    });

    expect(shared.calls).toEqual([["hostId", "primaryEntityId"]]);
    expect(facets).toEqual({
      hostId: [{ value: "h1", count: 2, displayName: "web-1" }],
      primaryEntityId: [{ value: "s1", count: 6, displayName: "checkout" }],
    });
  });

  test("the shared count runs beside the plain facets' counts, not after them", async () => {
    listedRows = {
      hostId: [entity("h1", "web-1")],
      kubernetesClusterId: [entity("c1", "prod")],
    };

    const sharedStarted: { resolve: () => void; promise: Promise<void> } =
      ((): { resolve: () => void; promise: Promise<void> } => {
        let resolve: () => void = (): void => {
          // replaced below
        };
        const promise: Promise<void> = new Promise<void>(
          (done: () => void): void => {
            resolve = done;
          },
        );
        return {
          promise,
          resolve: (): void => {
            resolve();
          },
        };
      })();

    // The plain facet answers only once the shared count has started.
    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["environment", "hostId", "kubernetesClusterId"],
      limit: 500,
      countFacet: async (): Promise<Array<PlannedFacetValue>> => {
        await sharedStarted.promise;
        return [{ value: "prod", count: 1 }];
      },
      countResourceFacets: (
        facetKeys: Array<string>,
      ): Promise<Record<string, Array<PlannedFacetValue>>> => {
        sharedStarted.resolve();
        return Promise.resolve({
          [facetKeys[0]!]: [{ value: "h1", count: 3 }],
        });
      },
    });

    expect(facets).toEqual({
      environment: [{ value: "prod", count: 1 }],
      hostId: [{ value: "h1", count: 3, displayName: "web-1" }],
      // The shared count answered the first key only.
      kubernetesClusterId: [{ value: "c1", count: 0, displayName: "prod" }],
    });
  });

  test("a caller's limited scope keeps only what it may read, as with a count per facet", async () => {
    listedRows = {
      hostId: [
        entity("h1", "web-1"),
        entity("h2", "web-2"),
        entity("h3", "web-3"),
      ],
      kubernetesClusterId: [entity("c1", "prod"), entity("c2", "staging")],
    };
    /*
     * h2's telemetry is the caller's to read; h1 is kept because rows the
     * caller reads name it; h3 is neither.
     */
    const scope: TelemetryReadScope = { readableIds: ["h2"], blockedIds: [] };
    const values: Record<string, Array<PlannedFacetValue>> = {
      hostId: [{ value: "h1", count: 4 }],
      kubernetesClusterId: [{ value: "c2", count: 1 }],
    };
    const shared: ReturnType<typeof makeSharedCounter> = makeSharedCounter({
      values,
    });

    const perFacet: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["hostId", "kubernetesClusterId"],
      limit: 500,
      scope,
      countFacet: makeCounter({ values }).countFacet,
    });
    const sharedFacets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["hostId", "kubernetesClusterId"],
      limit: 500,
      scope,
      countFacet: makeCounter({}).countFacet,
      countResourceFacets: shared.countResourceFacets,
    });

    expect(shared.calls).toEqual([["hostId", "kubernetesClusterId"]]);
    expect(sharedFacets).toEqual(perFacet);
    expect(sharedFacets["kubernetesClusterId"]).toEqual([
      { value: "c2", count: 1, displayName: "staging" },
    ]);
    expect(sharedFacets["hostId"]).toEqual([
      { value: "h1", count: 4, displayName: "web-1" },
      { value: "h2", count: 0, displayName: "web-2" },
    ]);
  });
});

describe("ResourceFacetPlanner.countPerFacet: one shared count only for two or more listed facets (#12698)", () => {
  /*
   * The shared read groups by type and id, a facet's own read by the id
   * alone: for one facet alone, its own read is cheaper.
   */
  test("the threshold is two", () => {
    expect(ResourceFacetPlanner.SHARED_COUNT_MIN_FACETS).toBe(2);
  });

  test("one listed resource facet is counted by its own read, not the shared one", async () => {
    listedRows = {
      primaryEntityId: [entity("s1", "checkout"), entity("s2", "billing")],
    };
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: {
        primaryEntityId: [
          { value: "s2", count: 7 },
          { value: "s1", count: 3 },
        ],
        severityText: [{ value: "Error", count: 10 }],
      },
    });
    const shared: ReturnType<typeof makeSharedCounter> = makeSharedCounter({});

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      // The explorers ask for every catalog type; this project has none.
      facetKeys: [
        "primaryEntityId",
        ...RESOURCE_FACET_CATALOG_KEYS,
        "severityText",
      ],
      limit: 500,
      countFacet: counter.countFacet,
      countResourceFacets: shared.countResourceFacets,
    });

    expect(shared.calls).toEqual([]);
    expect([...counter.counted].sort()).toEqual([
      "primaryEntityId",
      "severityText",
    ]);
    expect(facets["primaryEntityId"]).toEqual([
      { value: "s2", count: 7, displayName: "billing" },
      { value: "s1", count: 3, displayName: "checkout" },
    ]);
    expect(facets["hostId"]).toEqual([]);
    expect(facets["severityText"]).toEqual([{ value: "Error", count: 10 }]);
  });

  test("a resource type alone is counted by its own read too", async () => {
    listedRows = { hostId: [entity("h1", "web-1")] };
    const counter: ReturnType<typeof makeCounter> = makeCounter({
      values: { hostId: [{ value: "h1", count: 2 }] },
    });
    const shared: ReturnType<typeof makeSharedCounter> = makeSharedCounter({});

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      // Asked for, listed nothing: not one of the two.
      facetKeys: ["primaryEntityId", "hostId", "kubernetesClusterId"],
      limit: 500,
      countFacet: counter.countFacet,
      countResourceFacets: shared.countResourceFacets,
    });

    expect(shared.calls).toEqual([]);
    expect(counter.counted).toEqual(["hostId"]);
    expect(facets).toEqual({
      primaryEntityId: [],
      hostId: [{ value: "h1", count: 2, displayName: "web-1" }],
      kubernetesClusterId: [],
    });
  });

  test("two listed resource facets are counted by one shared read, and no own read", async () => {
    listedRows = {
      primaryEntityId: [entity("s1", "checkout")],
      hostId: [entity("h1", "web-1")],
    };
    const counter: ReturnType<typeof makeCounter> = makeCounter({});
    const shared: ReturnType<typeof makeSharedCounter> = makeSharedCounter({
      values: {
        primaryEntityId: [{ value: "s1", count: 40 }],
        hostId: [{ value: "h1", count: 9 }],
      },
    });

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS],
      limit: 500,
      countFacet: counter.countFacet,
      countResourceFacets: shared.countResourceFacets,
    });

    expect(shared.calls).toEqual([["primaryEntityId", "hostId"]]);
    expect(counter.counted).toEqual([]);
    expect(facets["primaryEntityId"]).toEqual([
      { value: "s1", count: 40, displayName: "checkout" },
    ]);
    expect(facets["hostId"]).toEqual([
      { value: "h1", count: 9, displayName: "web-1" },
    ]);
  });

  test("one listed facet answers what it answers without a shared counter", async () => {
    listedRows = {
      kubernetesClusterId: [entity("c1", "prod"), entity("c2", "staging")],
    };
    const values: Record<string, Array<PlannedFacetValue>> = {
      kubernetesClusterId: [{ value: "c2", count: 5 }],
    };
    const facetKeys: Array<string> = [
      "primaryEntityId",
      "kubernetesClusterId",
      "environment",
    ];

    const withoutShared: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys,
      limit: 500,
      countFacet: makeCounter({ values }).countFacet,
    });
    const withShared: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys,
      limit: 500,
      countFacet: makeCounter({ values }).countFacet,
      countResourceFacets: makeSharedCounter({}).countResourceFacets,
    });

    expect(withShared).toEqual(withoutShared);
    expect(withShared["kubernetesClusterId"]).toEqual([
      { value: "c2", count: 5, displayName: "staging" },
      { value: "c1", count: 0, displayName: "prod" },
    ]);
  });

  test("one listed facet whose own read fails keeps its rows, at count 0", async () => {
    listedRows = { hostId: [entity("h1", "web-1")] };
    const shared: ReturnType<typeof makeSharedCounter> = makeSharedCounter({});

    const facets: Record<
      string,
      Array<PlannedFacetValue>
    > = await ResourceFacetPlanner.countPerFacet({
      projectId: PROJECT_ID,
      facetKeys: ["primaryEntityId", "hostId"],
      limit: 500,
      countFacet: makeCounter({ failing: ["hostId"] }).countFacet,
      countResourceFacets: shared.countResourceFacets,
    });

    expect(shared.calls).toEqual([]);
    expect(facets).toEqual({
      primaryEntityId: [],
      hostId: [{ value: "h1", count: 0, displayName: "web-1" }],
    });
  });
});

describe("ResourceFacetPlanner.needsTraceResourceFacetCounts", () => {
  test("statusCode always needs the shared count query", () => {
    expect(
      ResourceFacetPlanner.needsTraceResourceFacetCounts({
        facetKeys: ["statusCode", "hostId"],
        listed: { hostId: [] },
      }),
    ).toBe(true);
    expect(
      ResourceFacetPlanner.needsTraceResourceFacetCounts({
        facetKeys: ["statusCode"],
        listed: {},
      }),
    ).toBe(true);
  });

  test("skipped when every requested resource facet listed nothing", () => {
    expect(
      ResourceFacetPlanner.needsTraceResourceFacetCounts({
        facetKeys: ["hostId", "iotFleetId", "kind", "name"],
        listed: { hostId: [], iotFleetId: [] },
      }),
    ).toBe(false);
  });

  test("needed as soon as one requested resource facet listed a row", () => {
    expect(
      ResourceFacetPlanner.needsTraceResourceFacetCounts({
        facetKeys: ["hostId", "iotFleetId"],
        listed: { hostId: [], iotFleetId: [entity("f1", "sensors")] },
      }),
    ).toBe(true);
  });

  test("a listed row for a facet that was NOT requested does not count", () => {
    expect(
      ResourceFacetPlanner.needsTraceResourceFacetCounts({
        facetKeys: ["hostId"],
        listed: { hostId: [], primaryEntityId: [entity("s1", "api")] },
      }),
    ).toBe(false);
  });

  test("not needed when neither statusCode nor any resource facet is requested", () => {
    expect(
      ResourceFacetPlanner.needsTraceResourceFacetCounts({
        facetKeys: ["kind", "isRootSpan", "hasException"],
        listed: {},
      }),
    ).toBe(false);
  });
});

describe("ResourceFacetPlanner.mergeResourceFacetCounts", () => {
  test("one entry per requested resource facet; plain facets are not touched", () => {
    const shared: Map<string, number> = new Map<string, number>([
      ["s1", 10],
      ["h1", 4],
    ]);
    const askedFor: Array<string> = [];
    const countsFor: (facetKey: string) => Map<string, number> = (
      facetKey: string,
    ): Map<string, number> => {
      askedFor.push(facetKey);
      return shared;
    };

    const merged: Record<
      string,
      Array<ResolvedFacetValue>
    > = ResourceFacetPlanner.mergeResourceFacetCounts({
      facetKeys: ["primaryEntityId", "hostId", "cephClusterId", "kind"],
      listed: {
        primaryEntityId: [entity("s2", "cart"), entity("s1", "api")],
        hostId: [entity("h1", "web-1")],
        cephClusterId: [],
      },
      countsFor,
    });

    expect(merged).toEqual({
      primaryEntityId: [
        { value: "s1", count: 10, displayName: "api" },
        { value: "s2", count: 0, displayName: "cart" },
      ],
      hostId: [{ value: "h1", count: 4, displayName: "web-1" }],
      cephClusterId: [],
    });
    // Counts are never consulted for a facet that listed nothing.
    expect(askedFor).toEqual(["primaryEntityId", "hostId"]);
  });

  test("a requested resource facet missing from the listing answers []", () => {
    expect(
      ResourceFacetPlanner.mergeResourceFacetCounts({
        facetKeys: ["hostId"],
        listed: {},
        countsFor: (): Map<string, number> => {
          return new Map<string, number>();
        },
      }),
    ).toEqual({ hostId: [] });
  });
});

describe("ResourceFacetPlanner.toCountMap", () => {
  test("maps each value to its count", () => {
    expect(
      Array.from(
        ResourceFacetPlanner.toCountMap([
          { value: "a", count: 1 },
          { value: "b", count: 2, displayName: "B" },
        ]).entries(),
      ),
    ).toEqual([
      ["a", 1],
      ["b", 2],
    ]);
  });
});
