import CloudConnectionResourceSync, {
  CloudConnectionSyncResult,
  MAX_NEW_RESOURCES_PER_READ,
  getInventoryFingerprint,
  isGoneFromListing,
} from "../../../../Server/Utils/CloudConnection/CloudConnectionResourceSync";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import CloudResourceLabelRuleEngineService from "../../../../Server/Services/CloudResourceLabelRuleEngineService";
import CloudResourceOwnerRuleEngineService from "../../../../Server/Services/CloudResourceOwnerRuleEngineService";
import {
  CloudCompleteListing,
  CloudInventoryItem,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import { CloudRelationshipKind } from "../../../../Types/Cloud/CloudInventory";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import {
  CloudMonitoredResource,
  CloudMonitoringSource,
  buildCloudMonitoredResourceIdentifier,
} from "../../../../Types/Cloud/CloudMonitoredResource";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * What an inventory listed, kept on the connection's resources: a listed
 * resource it holds gets what the listing knows of it; one it does not is
 * created with its tags already on it and linked; and one of a type listed
 * in full for its account, which the listing lacks, is archived - while a
 * type listed only in part, or another account's resource, is left alone.
 * One another connection holds is left to it, one no connection holds is
 * linked without a create, the connection's own archived one is held, and
 * a listing at the project's resource budget stops there rather than
 * listing again within a minute (#12341). `jest` is the global one.
 */

const PROJECT: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const CONNECTION: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const OTHER_CONNECTION: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const ACCOUNT: string = "123456789012";
const LISTED_AT: Date = new Date("2026-10-26T10:00:00.000Z");
const HEX_64: RegExp = /^[0-9a-f]{64}$/;

let idCounter: number = 0;

function nextId(): ObjectID {
  idCounter++;
  return new ObjectID(
    `00000000-0000-4000-8000-${idCounter.toString().padStart(12, "0")}`,
  );
}

function resourceOf(
  type: string,
  id: string,
  account: string = ACCOUNT,
  region: string = "us-east-1",
): CloudMonitoredResource {
  const arn: string = `arn:aws:x:${region}:${account}:${id}`;

  return {
    provider: CloudProvider.AWS,
    source: CloudMonitoringSource.AwsCloudWatch,
    resourceType: type,
    name: id,
    providerResourceId: arn,
    accountId: account,
    region,
    resourceGroup: "",
    identityKey: `aws|${account}|${region}|${type}|id=${id}`.toLowerCase(),
    telemetryAttributes: {},
  };
}

function itemOf(
  resource: CloudMonitoredResource,
  extra: Partial<CloudInventoryItem> = {},
): CloudInventoryItem {
  return {
    resource,
    tags: { team: "payments" },
    properties: { InstanceType: "m5.large" },
    relationships: [{ kind: CloudRelationshipKind.RunsIn, target: "subnet-1" }],
    endpoints: ["web.example.com"],
    ...extra,
  };
}

interface Held {
  id: ObjectID;
  resource: CloudMonitoredResource;
  isArchived: boolean;
  tags?: Record<string, string> | undefined;
  fingerprint?: string | undefined;
}

function held(
  resource: CloudMonitoredResource,
  isArchived: boolean = false,
  tags?: Record<string, string>,
  fingerprint?: string,
): Held {
  return { id: nextId(), resource, isArchived, tags, fingerprint };
}

function modelOf(
  row: Held,
  holder: ObjectID | null = CONNECTION,
): CloudResource {
  const model: CloudResource = new CloudResource();
  model.id = row.id;
  if (holder) {
    model.cloudConnectionId = holder;
  }
  model.resourceIdentifier = buildCloudMonitoredResourceIdentifier(
    row.resource,
  );
  model.providerResourceId = row.resource.providerResourceId;
  model.cloudResourceType = row.resource.resourceType;
  model.name = row.resource.name;
  model.cloudRegion = row.resource.region;
  model.cloudAccountId = row.resource.accountId;
  model.cloudResourceGroup = "";
  model.isArchived = row.isArchived;
  if (row.tags) {
    model.cloudTags = row.tags;
  }
  if (row.fingerprint) {
    model.cloudInventoryFingerprint = row.fingerprint;
  }
  return model;
}

function markedListedIds(): Array<string> {
  return query.mock.calls
    .filter((call: Array<unknown>): boolean => {
      return String(call[0]).includes(`SET "inventoriedAt" = $3`);
    })
    .flatMap((call: Array<unknown>): Array<string> => {
      return ((call[1] as Array<unknown>)[1] as Array<string>) || [];
    });
}

let holding: Array<Held>;
// The project's rows the connection does not hold: whose they are, or null.
let others: Array<{ row: Held; holder: ObjectID | null }>;
let createdCalls: Array<{
  resource: CloudMonitoredResource;
  inventory: unknown;
}>;
let listingCalls: Array<{ cloudResourceId: ObjectID; inventory: unknown }>;
let createdAnswer: boolean;
let ruleRuns: Array<string>;
let query: jest.Mock;

function archivedIds(): Array<string> {
  return query.mock.calls
    .filter((call: Array<unknown>): boolean => {
      return String(call[0]).includes(`SET "isArchived" = true`);
    })
    .flatMap((call: Array<unknown>): Array<string> => {
      return ((call[1] as Array<unknown>)[1] as Array<string>) || [];
    });
}

function linkedIds(): Array<string> {
  return query.mock.calls
    .filter((call: Array<unknown>): boolean => {
      return String(call[0]).includes(`SET "cloudConnectionId" = $1`);
    })
    .flatMap((call: Array<unknown>): Array<string> => {
      return ((call[1] as Array<unknown>)[2] as Array<string>) || [];
    });
}

// What a QueryHelper operator carries: a Raw one's parameters.
function operatorValues(operator: unknown): Array<string> {
  const parameters: Record<string, unknown> =
    (operator as { _objectLiteralParameters?: Record<string, unknown> })
      ._objectLiteralParameters || {};

  return Object.values(parameters).flatMap((value: unknown): Array<string> => {
    return Array.isArray(value) ? value.map(String) : [String(value)];
  });
}

/*
 * The project's rows as Postgres answers the sync's reads of them: by
 * identifier, whoever holds them; or the connection's own, live or
 * archived, a page at a time by id.
 */
function answer(request: {
  query: Record<string, unknown>;
  limit: number;
}): Array<CloudResource> {
  const query: Record<string, unknown> = request.query;
  let rows: Array<{ row: Held; holder: ObjectID | null }>;

  if (query["resourceIdentifier"] !== undefined) {
    const wanted: Set<string> = new Set(
      operatorValues(query["resourceIdentifier"]),
    );

    rows = [
      ...holding.map((row: Held) => {
        return { row, holder: CONNECTION };
      }),
      ...others,
    ].filter((entry: { row: Held }): boolean => {
      return wanted.has(
        buildCloudMonitoredResourceIdentifier(entry.row.resource),
      );
    });
  } else {
    rows = holding
      .filter((row: Held): boolean => {
        return (
          query["isArchived"] === undefined ||
          row.isArchived === query["isArchived"]
        );
      })
      .map((row: Held) => {
        return { row, holder: CONNECTION };
      });

    if (query["_id"] !== undefined) {
      const after: string = operatorValues(query["_id"])[0]!;

      rows = rows.filter((entry: { row: Held }): boolean => {
        return entry.row.id.toString() > after;
      });
    }

    rows.sort((one: { row: Held }, other: { row: Held }): number => {
      return one.row.id.toString().localeCompare(other.row.id.toString());
    });
  }

  return rows
    .slice(0, Number(request.limit))
    .map((entry: { row: Held; holder: ObjectID | null }) => {
      return modelOf(entry.row, entry.holder);
    });
}

let findOrCreate: jest.SpiedFunction<
  typeof CloudResourceService.findOrCreateMonitoredResource
>;

beforeEach(() => {
  idCounter = 100;
  holding = [];
  others = [];
  createdCalls = [];
  listingCalls = [];
  createdAnswer = true;

  jest
    .spyOn(CloudResourceService, "findBy")
    .mockImplementation((async (request: {
      query: Record<string, unknown>;
      limit: number;
    }) => {
      return answer(request);
    }) as never);
  findOrCreate = jest
    .spyOn(CloudResourceService, "findOrCreateMonitoredResource")
    .mockImplementation(
      async (data: {
        resource: CloudMonitoredResource;
        inventory?: unknown;
      }) => {
        createdCalls.push({
          resource: data.resource,
          inventory: data.inventory,
        });
        const model: CloudResource = new CloudResource();
        model.id = nextId();
        return { cloudResource: model, created: createdAnswer };
      },
    );
  ruleRuns = [];
  jest
    .spyOn(CloudResourceLabelRuleEngineService, "applyRulesToCloudResource")
    .mockImplementation(async (resource: CloudResource) => {
      ruleRuns.push(`label:${resource.id!.toString()}`);
    });
  jest
    .spyOn(CloudResourceOwnerRuleEngineService, "applyRulesToCloudResource")
    .mockImplementation(async (resource: CloudResource) => {
      ruleRuns.push(`owner:${resource.id!.toString()}`);
    });
  jest
    .spyOn(CloudResourceService, "recordInventoryListing")
    .mockImplementation(
      async (data: { cloudResourceId: ObjectID; inventory: unknown }) => {
        listingCalls.push({
          cloudResourceId: data.cloudResourceId,
          inventory: data.inventory,
        });
      },
    );
  query = jest.fn(async (sql: string, parameters: Array<unknown>) => {
    // The count of what the connection holds: its live rows, a row per type and Region.
    if (sql.includes("GROUP BY")) {
      const counts: Map<string, JSONObject> = new Map();

      for (const row of holding) {
        if (row.isArchived) {
          continue;
        }

        const key: string = `${row.resource.resourceType}\n${row.resource.region}`;
        const entry: JSONObject = counts.get(key) || {
          cloudResourceType: row.resource.resourceType,
          cloudRegion: row.resource.region,
          count: 0,
        };

        entry["count"] = (entry["count"] as number) + 1;
        counts.set(key, entry);
      }

      return Array.from(counts.values());
    }

    const ids: Array<string> = (parameters.find(Array.isArray) ||
      []) as Array<string>;
    return [
      ids.map((id: string) => {
        return { _id: id };
      }),
      ids.length,
    ];
  });
  jest
    .spyOn(CloudResourceService, "getRepository")
    .mockReturnValue({ manager: { query } } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function syncInventory(data: {
  items: Array<CloudInventoryItem>;
  completelyListed?: Array<CloudCompleteListing>;
}): Promise<CloudConnectionSyncResult> {
  return CloudConnectionResourceSync.syncInventory({
    projectId: PROJECT,
    connectionId: CONNECTION,
    items: data.items,
    completelyListed: data.completelyListed || [],
    listedAt: LISTED_AT,
  });
}

describe("a listed resource the connection holds", () => {
  test("gets what the listing knows of it, and is not created again", async () => {
    const instance: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-1",
    );
    const row: Held = held(instance);
    holding = [row];

    await syncInventory({ items: [itemOf(instance)] });

    expect(createdCalls).toHaveLength(0);
    expect(listingCalls).toEqual([
      {
        cloudResourceId: row.id,
        inventory: {
          cloudTags: { team: "payments" },
          cloudProperties: { InstanceType: "m5.large" },
          cloudRelationships: [
            { kind: CloudRelationshipKind.RunsIn, target: "subnet-1" },
          ],
          cloudEndpoints: ["web.example.com"],
          cloudInventoryFingerprint: getInventoryFingerprint(itemOf(instance)),
        },
      },
    ]);
    expect(markedListedIds()).toEqual([]);
  });

  test("that the listing says the same of as last time is only marked listed, with the others, in one statement", async () => {
    const same: Array<Held> = [1, 2, 3].map((index: number): Held => {
      const resource: CloudMonitoredResource = resourceOf(
        "AWS::EC2::Instance",
        `i-${index}`,
      );
      return held(
        resource,
        false,
        { team: "payments" },
        getInventoryFingerprint(itemOf(resource)),
      );
    });
    const changedResource: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-changed",
    );
    const changed: Held = held(
      changedResource,
      false,
      { team: "payments" },
      getInventoryFingerprint(
        itemOf(changedResource, { properties: { InstanceType: "t3.small" } }),
      ),
    );
    holding = [...same, changed];

    await syncInventory({
      items: [...same, changed].map((row: Held): CloudInventoryItem => {
        return itemOf(row.resource);
      }),
    });

    // Only the one that changed is written in full.
    expect(
      listingCalls.map((call: { cloudResourceId: ObjectID }): string => {
        return call.cloudResourceId.toString();
      }),
    ).toEqual([changed.id.toString()]);
    expect(markedListedIds()).toEqual(
      same.map((row: Held): string => {
        return row.id.toString();
      }),
    );

    const mark: Array<unknown> = query.mock.calls.find(
      (call: Array<unknown>): boolean => {
        return String(call[0]).includes(`SET "inventoriedAt" = $3`);
      },
    )!;
    // Pinned to the project, and listed at the listing's time.
    expect((mark[1] as Array<unknown>)[0]).toBe(PROJECT.toString());
    expect((mark[1] as Array<unknown>)[2]).toEqual(LISTED_AT);
    expect(String(mark[0])).toContain(`"projectId" = $1`);
    // A listing never moves lastSeenAt back.
    expect(String(mark[0])).toContain("GREATEST");
  });

  test("a thousand rows a statement: a big account is a few statements, not thousands", async () => {
    const rows: Array<Held> = [];

    for (let index: number = 0; index < 2500; index++) {
      const resource: CloudMonitoredResource = resourceOf(
        "AWS::SQS::Queue",
        `q-${index}`,
      );
      rows.push(
        held(
          resource,
          false,
          { team: "payments" },
          getInventoryFingerprint(itemOf(resource)),
        ),
      );
    }

    holding = rows;

    await syncInventory({
      items: rows.map((row: Held): CloudInventoryItem => {
        return itemOf(row.resource);
      }),
    });

    expect(listingCalls).toEqual([]);
    expect(
      query.mock.calls.filter((call: Array<unknown>): boolean => {
        return String(call[0]).includes(`SET "inventoriedAt" = $3`);
      }),
    ).toHaveLength(3);
    expect(markedListedIds()).toHaveLength(2500);
  });

  test("listed twice in one listing is written once", async () => {
    const instance: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-1",
    );
    holding = [held(instance)];

    await syncInventory({ items: [itemOf(instance), itemOf(instance)] });

    expect(listingCalls).toHaveLength(1);
  });
});

describe("label and owner rules", () => {
  test("run on a held resource whose listing brings tags it did not have", async () => {
    const instance: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-1",
    );
    const row: Held = held(instance);
    holding = [row];

    await syncInventory({ items: [itemOf(instance)] });

    expect(ruleRuns).toEqual([
      `label:${row.id.toString()}`,
      `owner:${row.id.toString()}`,
    ]);
  });

  test("run when a tag's value changed, not when the tags are the same in another order", async () => {
    const changed: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-1",
    );
    const same: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-2",
    );
    const changedRow: Held = held(changed, false, { team: "search" });
    holding = [
      changedRow,
      held(same, false, { env: "prod", team: "payments" }),
    ];

    await syncInventory({
      items: [
        itemOf(changed),
        itemOf(same, { tags: { team: "payments", env: "prod" } }),
      ],
    });

    expect(ruleRuns).toEqual([
      `label:${changedRow.id.toString()}`,
      `owner:${changedRow.id.toString()}`,
    ]);
  });

  test("do not run for a resource listed without tags", async () => {
    const instance: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-1",
    );
    holding = [held(instance)];

    await syncInventory({ items: [itemOf(instance, { tags: {} })] });

    expect(ruleRuns).toEqual([]);
  });
});

describe("a listed resource the connection does not hold", () => {
  test("is created with its tags already on it - so label and owner rules see them - under its cloud name, then linked", async () => {
    const instance: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-2",
    );

    const result: CloudConnectionSyncResult = await syncInventory({
      items: [itemOf(instance, { displayName: "web-2" })],
    });

    expect(createdCalls).toHaveLength(1);
    expect(createdCalls[0]!.resource.name).toBe("web-2");
    expect(createdCalls[0]!.resource.identityKey).toBe(instance.identityKey);
    expect(createdCalls[0]!.inventory).toEqual(
      expect.objectContaining({ cloudTags: { team: "payments" } }),
    );
    expect(linkedIds()).toEqual(["00000000-0000-4000-8000-000000000101"]);
    expect(result.newResources).toBe(1);
    // A row it created carries the listing already: written once.
    expect(listingCalls).toHaveLength(0);
  });

  test("that had a row made since it was looked up gets the listing too", async () => {
    createdAnswer = false;

    await syncInventory({
      items: [itemOf(resourceOf("AWS::EC2::Instance", "i-3"))],
    });

    expect(listingCalls).toHaveLength(1);
  });

  test("that no connection holds (ingest's) is linked as it is - no create - and gets the listing", async () => {
    const ingests: Held = held(resourceOf("AWS::EC2::Instance", "i-ingest"));
    others = [{ row: ingests, holder: null }];

    const result: CloudConnectionSyncResult = await syncInventory({
      items: [itemOf(ingests.resource)],
    });

    expect(createdCalls).toHaveLength(0);
    expect(linkedIds()).toEqual([ingests.id.toString()]);
    expect(
      listingCalls.map((call: { cloudResourceId: ObjectID }): string => {
        return call.cloudResourceId.toString();
      }),
    ).toEqual([ingests.id.toString()]);
    expect(result.newResources).toBe(1);
  });

  test("that another connection holds is left to it: not created, not linked, not written - 2,000 of them, nothing more to add", async () => {
    const theirs: Array<Held> = Array.from(
      { length: 2000 },
      (_value: unknown, index: number): Held => {
        return held(resourceOf("AWS::SQS::Queue", `q-theirs-${index}`));
      },
    );
    others = theirs.map((row: Held) => {
      return { row, holder: OTHER_CONNECTION };
    });

    const result: CloudConnectionSyncResult = await syncInventory({
      items: theirs.map((row: Held): CloudInventoryItem => {
        return itemOf(row.resource);
      }),
    });

    expect(findOrCreate).not.toHaveBeenCalled();
    expect(listingCalls).toEqual([]);
    expect(markedListedIds()).toEqual([]);
    expect(linkedIds()).toEqual([]);
    expect(ruleRuns).toEqual([]);
    expect(result.newResources).toBe(0);
    expect(result.hasMore).toBe(false);
  });

  test("past MAX_NEW_RESOURCES_PER_READ waits for the next listing", async () => {
    const items: Array<CloudInventoryItem> = [];

    for (
      let index: number = 0;
      index < MAX_NEW_RESOURCES_PER_READ + 3;
      index++
    ) {
      items.push(itemOf(resourceOf("AWS::SQS::Queue", `q-${index}`)));
    }

    const result: CloudConnectionSyncResult = await syncInventory({ items });

    expect(createdCalls).toHaveLength(MAX_NEW_RESOURCES_PER_READ);
    expect(result.hasMore).toBe(true);
    expect(result.budgetReached).toBe(false);
  });

  test("at the project's resource budget, stops creating at the first refusal and has no more to add: the next listing is on its interval", async () => {
    findOrCreate.mockImplementation(async () => {
      return { cloudResource: null, created: false, isOverBudget: true };
    });
    const ingests: Held = held(resourceOf("AWS::SQS::Queue", "q-ingest"));
    others = [{ row: ingests, holder: null }];

    const result: CloudConnectionSyncResult = await syncInventory({
      items: [
        ...Array.from(
          { length: 2000 },
          (_value: unknown, index: number): CloudInventoryItem => {
            return itemOf(resourceOf("AWS::SQS::Queue", `q-${index}`));
          },
        ),
        itemOf(ingests.resource),
      ],
    });

    // One refusal, not 500.
    expect(findOrCreate).toHaveBeenCalledTimes(1);
    // A row no connection holds is not new: linked at the budget too.
    expect(linkedIds()).toEqual([ingests.id.toString()]);
    expect(result.budgetReached).toBe(true);
    expect(result.hasMore).toBe(false);
  });
});

describe("a listed resource the connection archived", () => {
  test("is held, never created: said the same as last time, it is only marked listed - and so comes back", async () => {
    const resource: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-back",
    );
    const archived: Held = held(
      resource,
      true,
      { team: "payments" },
      getInventoryFingerprint(itemOf(resource)),
    );
    holding = [archived];

    const result: CloudConnectionSyncResult = await syncInventory({
      items: [itemOf(resource)],
    });

    expect(findOrCreate).not.toHaveBeenCalled();
    expect(listingCalls).toEqual([]);
    expect(linkedIds()).toEqual([]);
    expect(markedListedIds()).toEqual([archived.id.toString()]);
    expect(result.newResources).toBe(0);
  });

  test("listed with something new, it gets the listing, as any row it holds does", async () => {
    const resource: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-back",
    );
    const archived: Held = held(resource, true, { team: "payments" }, "old");
    holding = [archived];

    await syncInventory({ items: [itemOf(resource)] });

    expect(findOrCreate).not.toHaveBeenCalled();
    expect(
      listingCalls.map((call: { cloudResourceId: ObjectID }): string => {
        return call.cloudResourceId.toString();
      }),
    ).toEqual([archived.id.toString()]);
  });
});

describe("a held resource the listing lacks", () => {
  test("is archived only in a Region its type was listed in full in", async () => {
    const goneHere: Held = held(
      resourceOf("AWS::EC2::Instance", "i-gone", ACCOUNT, "eu-west-1"),
    );
    // A stopped instance in a Region the listing did not read this time.
    const elsewhere: Held = held(
      resourceOf("AWS::EC2::Instance", "i-stopped", ACCOUNT, "ap-south-1"),
    );
    holding = [goneHere, elsewhere];

    await syncInventory({
      items: [],
      completelyListed: [
        {
          accountId: ACCOUNT,
          regions: ["eu-west-1"],
          resourceTypes: ["AWS::EC2::Instance"],
        },
      ],
    });

    expect(archivedIds()).toEqual([goneHere.id.toString()]);
  });

  test("is gone by account, type and Region alike, in any case", () => {
    const row: {
      cloudAccountId: string;
      cloudResourceType: string;
      cloudRegion: string;
    } = {
      cloudAccountId: ACCOUNT,
      cloudResourceType: "AWS::EC2::Instance",
      cloudRegion: "EU-West-1",
    };

    expect(
      isGoneFromListing({
        row,
        completelyListed: [
          {
            accountId: ACCOUNT,
            regions: ["eu-west-1"],
            resourceTypes: ["aws::ec2::instance"],
          },
        ],
      }),
    ).toBe(true);
    // No Regions named: every Region (an Azure subscription, listed whole).
    expect(
      isGoneFromListing({
        row,
        completelyListed: [
          { accountId: ACCOUNT, resourceTypes: ["AWS::EC2::Instance"] },
        ],
      }),
    ).toBe(true);
    expect(
      isGoneFromListing({
        row,
        completelyListed: [
          {
            accountId: ACCOUNT,
            regions: ["us-east-1"],
            resourceTypes: ["AWS::EC2::Instance"],
          },
        ],
      }),
    ).toBe(false);
    expect(
      isGoneFromListing({
        row,
        completelyListed: [
          {
            accountId: "999999999999",
            resourceTypes: ["AWS::EC2::Instance"],
          },
        ],
      }),
    ).toBe(false);
    expect(isGoneFromListing({ row, completelyListed: [] })).toBe(false);
  });

  test("is archived when its type was listed in full for its account", async () => {
    const gone: Held = held(resourceOf("AWS::EC2::Instance", "i-gone"));
    holding = [gone];

    const result: CloudConnectionSyncResult = await syncInventory({
      items: [],
      completelyListed: [
        { accountId: ACCOUNT, resourceTypes: ["AWS::EC2::Instance"] },
      ],
    });

    expect(archivedIds()).toEqual([gone.id.toString()]);
    expect(result.archivedResources).toBe(1);
  });

  test("matches the account and the type whatever their case", async () => {
    const gone: Held = held(resourceOf("AWS::EC2::Instance", "i-gone"));
    holding = [gone];

    await syncInventory({
      items: [],
      completelyListed: [
        {
          accountId: ACCOUNT.toUpperCase(),
          resourceTypes: ["aws::ec2::instance"],
        },
      ],
    });

    expect(archivedIds()).toEqual([gone.id.toString()]);
  });

  test("stays when its type was listed only in part, or not at all", async () => {
    holding = [
      held(resourceOf("AWS::Lambda::Function", "fn-1")),
      held(resourceOf("AWS::Logs::LogGroup", "group-1")),
    ];

    await syncInventory({
      items: [],
      completelyListed: [
        { accountId: ACCOUNT, resourceTypes: ["AWS::EC2::Instance"] },
      ],
    });

    expect(archivedIds()).toEqual([]);
  });

  test("of another account, or already archived, stays as it is", async () => {
    holding = [
      held(resourceOf("AWS::EC2::Instance", "i-other", "999999999999")),
      held(resourceOf("AWS::EC2::Instance", "i-archived"), true),
    ];

    await syncInventory({
      items: [],
      completelyListed: [
        { accountId: ACCOUNT, resourceTypes: ["AWS::EC2::Instance"] },
      ],
    });

    expect(archivedIds()).toEqual([]);
  });

  test("a listed one of the same type is not archived", async () => {
    const kept: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-1",
    );
    const gone: Held = held(resourceOf("AWS::EC2::Instance", "i-2"));
    holding = [held(kept), gone];

    await syncInventory({
      items: [itemOf(kept)],
      completelyListed: [
        { accountId: ACCOUNT, resourceTypes: ["AWS::EC2::Instance"] },
      ],
    });

    expect(archivedIds()).toEqual([gone.id.toString()]);
  });
});

describe("what a listing says of a resource, hashed", () => {
  test("is the same for the same listing, whatever the order of its tags, lists and endpoints", () => {
    const resource: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-1",
    );

    expect(
      getInventoryFingerprint(
        itemOf(resource, {
          tags: { team: "payments", env: "prod" },
          relationships: [
            { kind: CloudRelationshipKind.RunsIn, target: "subnet-1" },
            { kind: CloudRelationshipKind.ProtectedBy, target: "sg-1" },
          ],
          endpoints: ["a.example.com", "b.example.com"],
          properties: { b: 2, a: 1 },
        }),
      ),
    ).toBe(
      getInventoryFingerprint(
        itemOf(resource, {
          tags: { env: "prod", team: "payments" },
          relationships: [
            { kind: CloudRelationshipKind.ProtectedBy, target: "sg-1" },
            { kind: CloudRelationshipKind.RunsIn, target: "subnet-1" },
          ],
          endpoints: ["b.example.com", "a.example.com"],
          properties: { a: 1, b: 2 },
        }),
      ),
    );
  });

  test("changes with a tag, a property, a relationship, an endpoint or where it lives", () => {
    const resource: CloudMonitoredResource = resourceOf(
      "AWS::EC2::Instance",
      "i-1",
    );
    const base: string = getInventoryFingerprint(itemOf(resource));

    for (const changed of [
      itemOf(resource, { tags: { team: "search" } }),
      itemOf(resource, { properties: { InstanceType: "m5.xlarge" } }),
      itemOf(resource, {
        relationships: [
          { kind: CloudRelationshipKind.RunsIn, target: "subnet-2" },
        ],
      }),
      itemOf(resource, { endpoints: ["api.example.com"] }),
      itemOf({ ...resource, region: "eu-west-1" }),
    ]) {
      expect(getInventoryFingerprint(changed)).not.toBe(base);
    }
  });

  test("is a 64-character hex string, short enough for its column", () => {
    expect(
      getInventoryFingerprint(itemOf(resourceOf("AWS::EC2::Instance", "i-1"))),
    ).toMatch(HEX_64);
  });
});

describe("what it reports", () => {
  test("counts what the connection holds by type and region, in one statement (#12360)", async () => {
    holding = [
      held(resourceOf("AWS::EC2::Instance", "i-1")),
      held(resourceOf("AWS::EC2::Instance", "i-2")),
      held(resourceOf("AWS::SQS::Queue", "q-1")),
      held(resourceOf("AWS::SQS::Queue", "q-old"), true),
    ];

    const result: CloudConnectionSyncResult = await syncInventory({
      items: [],
    });

    expect(result.resourceCount).toBe(3);
    expect(result.resourceTypes).toEqual([
      { type: "AWS::EC2::Instance", count: 2 },
      { type: "AWS::SQS::Queue", count: 1 },
    ]);
    expect(result.regions).toEqual([{ region: "us-east-1", count: 3 }]);
    expect(
      query.mock.calls.filter((call: Array<unknown>): boolean => {
        return String(call[0]).includes("GROUP BY");
      }),
    ).toHaveLength(1);
  });
});
