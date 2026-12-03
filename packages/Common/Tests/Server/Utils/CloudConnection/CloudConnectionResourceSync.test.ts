import CloudConnectionResourceSync, {
  CloudConnectionSyncResult,
  IDENTIFIERS_PER_LOOKUP,
  LINKED_ROWS_PER_PAGE,
  MAX_NEW_RESOURCES_PER_READ,
} from "../../../../Server/Utils/CloudConnection/CloudConnectionResourceSync";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import {
  CloudDiscoveredResource,
  CloudKnownResource,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import {
  CloudMonitoredResource,
  CloudMonitoringSource,
  buildCloudMonitoredResourceIdentifier,
} from "../../../../Types/Cloud/CloudMonitoredResource";
import { CloudResourceKind } from "../../../../Types/Cloud/CloudResourceKind";
import { JSONObject } from "../../../../Types/JSON";
import LIMIT_MAX from "../../../../Types/Database/LimitMax";
import ObjectID from "../../../../Types/ObjectID";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { HEARTBEAT_ROW_PRESENT } from "../../../../Server/Utils/Telemetry/ResourceHeartbeat";
import logger from "../../../../Server/Utils/Logger";

/*
 * The resources a connection holds, kept in step with what its reads find:
 * a new one is found or created under the name the cloud gives it and
 * linked only while no other connection holds it; a resource an account
 * listed in full is seen; one that account no longer lists is archived;
 * and what the connection holds is counted by the database, a row per type
 * and Region (#12360). A read's rows come without the tags and the
 * listing's hash only an inventory compares. A
 * resource another connection holds is left to it, a row no connection
 * holds is linked without a create, the connection's own archived row is
 * held, every live row is read however many there are, and a read at the
 * project's resource budget stops there rather than reading again within
 * a minute (#12341). `jest` is the global one.
 */

const PROJECT: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const CONNECTION: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const OTHER_CONNECTION: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const SUBSCRIPTION: string = "aaaaaaaa-0000-4000-8000-000000000001";
const OTHER_SUBSCRIPTION: string = "aaaaaaaa-0000-4000-8000-000000000002";

let idCounter: number = 0;

function nextId(): ObjectID {
  idCounter++;
  return new ObjectID(
    `00000000-0000-4000-8000-${idCounter.toString().padStart(12, "0")}`,
  );
}

function azureVm(
  name: string,
  account: string = SUBSCRIPTION,
): CloudMonitoredResource {
  const id: string = `/subscriptions/${account}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/${name}`;

  return {
    provider: CloudProvider.Azure,
    source: CloudMonitoringSource.AzureMonitor,
    resourceType: "Microsoft.Compute/virtualMachines",
    name,
    providerResourceId: id,
    accountId: account,
    region: "westeurope",
    resourceGroup: "rg",
    identityKey: id.toLowerCase(),
    telemetryAttributes: { "azuremonitor.resource_id": id },
  };
}

function ec2(instance: string): CloudMonitoredResource {
  const arn: string = `arn:aws:ec2:us-east-1:123456789012:instance/${instance}`;

  return {
    provider: CloudProvider.AWS,
    source: CloudMonitoringSource.AwsCloudWatch,
    resourceType: "AWS::EC2::Instance",
    name: instance,
    providerResourceId: arn,
    accountId: "123456789012",
    region: "us-east-1",
    resourceGroup: "",
    identityKey: arn,
    telemetryAttributes: { "Dimensions.InstanceId": instance },
  };
}

interface Row {
  id: ObjectID;
  resourceIdentifier: string;
  providerResourceId: string;
  cloudResourceType: string;
  name: string;
  cloudRegion: string;
  cloudAccountId: string;
  cloudResourceGroup: string;
  isArchived: boolean;
  cloudTags: Record<string, string>;
  cloudInventoryFingerprint: string;
}

function rowOf(
  resource: CloudMonitoredResource,
  isArchived: boolean = false,
): Row {
  return {
    id: nextId(),
    resourceIdentifier: buildCloudMonitoredResourceIdentifier(resource),
    providerResourceId: resource.providerResourceId,
    cloudResourceType: resource.resourceType,
    name: resource.name,
    cloudRegion: resource.region,
    cloudAccountId: resource.accountId,
    cloudResourceGroup: resource.resourceGroup,
    isArchived,
    cloudTags: {},
    cloudInventoryFingerprint: "",
  };
}

function modelOf(
  row: Row,
  holder: ObjectID | null = CONNECTION,
): CloudResource {
  const model: CloudResource = new CloudResource();
  model.id = row.id;
  if (holder) {
    model.cloudConnectionId = holder;
  }
  model.resourceIdentifier = row.resourceIdentifier;
  model.providerResourceId = row.providerResourceId;
  model.cloudResourceType = row.cloudResourceType;
  model.name = row.name;
  model.cloudRegion = row.cloudRegion;
  model.cloudAccountId = row.cloudAccountId;
  model.cloudResourceGroup = row.cloudResourceGroup;
  model.isArchived = row.isArchived;
  return model;
}

function discovered(
  resource: CloudMonitoredResource,
  displayName?: string,
): CloudDiscoveredResource {
  return displayName ? { resource, displayName } : { resource };
}

// What the connection holds when the sync counts it at the end.
let heldAfter: Array<Row>;
/*
 * The project's other rows a lookup by identifier finds: another
 * connection's, ones no connection holds (holder null), and the
 * connection's own it does not hold live (archived).
 */
let others: Array<{ row: Row; holder: ObjectID | null }>;
let created: Array<CloudMonitoredResource>;
let findBy: jest.SpiedFunction<typeof CloudResourceService.findBy>;
let findOrCreate: jest.SpiedFunction<
  typeof CloudResourceService.findOrCreateMonitoredResource
>;
let sighting: jest.SpiedFunction<
  typeof CloudResourceService.recordMonitoredResourceSighting
>;
let query: jest.Mock;

function queries(): Array<{ sql: string; parameters: Array<unknown> }> {
  return query.mock.calls.map((call: Array<unknown>) => {
    return { sql: call[0] as string, parameters: call[1] as Array<unknown> };
  });
}

function linkQueries(): Array<{ sql: string; parameters: Array<unknown> }> {
  return queries().filter((item: { sql: string }): boolean => {
    return item.sql.includes(`SET "cloudConnectionId" = $1`);
  });
}

function archiveQueries(): Array<{ sql: string; parameters: Array<unknown> }> {
  return queries().filter((item: { sql: string }): boolean => {
    return item.sql.includes(`SET "isArchived" = true`);
  });
}

function countQueries(): Array<{ sql: string; parameters: Array<unknown> }> {
  return queries().filter((item: { sql: string }): boolean => {
    return item.sql.includes("GROUP BY");
  });
}

/*
 * What Postgres answers the count with: the connection's live rows, a row
 * per type and Region - an empty one for a row without either.
 */
function countedRows(rows: Array<Row>): Array<JSONObject> {
  const counts: Map<string, JSONObject> = new Map();

  for (const row of rows) {
    if (row.isArchived) {
      continue;
    }

    const key: string = `${row.cloudResourceType}\n${row.cloudRegion}`;
    const entry: JSONObject = counts.get(key) || {
      cloudResourceType: row.cloudResourceType,
      cloudRegion: row.cloudRegion,
      count: 0,
    };

    entry["count"] = (entry["count"] as number) + 1;
    counts.set(key, entry);
  }

  return Array.from(counts.values());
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

interface FindRequest {
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort?: Record<string, unknown> | undefined;
  limit: number;
  props: JSONObject;
}

function findRequests(): Array<FindRequest> {
  return findBy.mock.calls.map((call: Array<unknown>): FindRequest => {
    return call[0] as FindRequest;
  });
}

// The lookups of rows by identifier, whoever holds them.
function lookups(): Array<FindRequest> {
  return findRequests().filter((request: FindRequest): boolean => {
    return request.query["resourceIdentifier"] !== undefined;
  });
}

/*
 * The project's rows as Postgres answers the sync's reads of them: by
 * identifier, whoever holds them; or the connection's own, live or
 * archived, a page at a time by id.
 */
function answer(request: FindRequest): Array<CloudResource> {
  const query: Record<string, unknown> = request.query;
  let rows: Array<{ row: Row; holder: ObjectID | null }>;

  if (query["resourceIdentifier"] !== undefined) {
    const wanted: Set<string> = new Set(
      operatorValues(query["resourceIdentifier"]),
    );

    rows = [
      ...heldAfter.map((row: Row) => {
        return { row, holder: CONNECTION };
      }),
      ...others,
    ].filter((entry: { row: Row }): boolean => {
      return wanted.has(entry.row.resourceIdentifier);
    });
  } else {
    rows = heldAfter
      .filter((row: Row): boolean => {
        return (
          query["isArchived"] === undefined ||
          row.isArchived === query["isArchived"]
        );
      })
      .map((row: Row) => {
        return { row, holder: CONNECTION };
      });

    if (query["_id"] !== undefined) {
      const after: string = operatorValues(query["_id"])[0]!;

      rows = rows.filter((entry: { row: Row }): boolean => {
        return entry.row.id.toString() > after;
      });
    }

    rows.sort((one: { row: Row }, other: { row: Row }): number => {
      return one.row.id.toString().localeCompare(other.row.id.toString());
    });
  }

  return rows
    .slice(0, Number(request.limit))
    .map((entry: { row: Row; holder: ObjectID | null }) => {
      return modelOf(entry.row, entry.holder);
    });
}

beforeEach(() => {
  idCounter = 0;
  heldAfter = [];
  others = [];
  created = [];

  findBy = jest
    .spyOn(CloudResourceService, "findBy")
    .mockImplementation((async (request: FindRequest) => {
      return answer(request);
    }) as never);
  findOrCreate = jest
    .spyOn(CloudResourceService, "findOrCreateMonitoredResource")
    .mockImplementation(async (data: { resource: CloudMonitoredResource }) => {
      created.push(data.resource);
      const model: CloudResource = new CloudResource();
      model.id = nextId();
      return { cloudResource: model, created: true };
    });
  sighting = jest
    .spyOn(CloudResourceService, "recordMonitoredResourceSighting")
    .mockResolvedValue(HEARTBEAT_ROW_PRESENT);
  query = jest.fn(async (sql: string, parameters: Array<unknown>) => {
    if (sql.includes("GROUP BY")) {
      return countedRows(heldAfter);
    }

    // UPDATE ... RETURNING answers [rows, count] through TypeORM's query().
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

async function sync(data: {
  linked?: Array<Row>;
  discovered: Array<CloudDiscoveredResource>;
  completelyListedAccounts?: Array<string>;
}): Promise<CloudConnectionSyncResult> {
  return CloudConnectionResourceSync.sync({
    projectId: PROJECT,
    connectionId: CONNECTION,
    linked: data.linked || [],
    discovered: data.discovered,
    completelyListedAccounts: data.completelyListedAccounts || [],
  });
}

describe("new resources", () => {
  test("are found or created under the cloud's name for them, then linked", async () => {
    await sync({
      discovered: [
        discovered(ec2("i-0abc"), "checkout-web-1"),
        discovered(ec2("i-0def")),
      ],
    });

    expect(
      created.map((resource: CloudMonitoredResource) => {
        return resource.name;
      }),
    ).toEqual(["checkout-web-1", "i-0def"]);
    // Only the name: the identity is the ingest's.
    expect(created[0]!.identityKey).toBe(ec2("i-0abc").identityKey);
    expect(findOrCreate.mock.calls[0]![0].projectId).toBe(PROJECT);

    expect(linkQueries()).toHaveLength(1);
    const link: { sql: string; parameters: Array<unknown> } = linkQueries()[0]!;
    expect(link.parameters[0]).toBe(CONNECTION.toString());
    expect(link.parameters[1]).toBe(PROJECT.toString());
    expect(link.parameters[2]).toEqual([
      "00000000-0000-4000-8000-000000000001",
      "00000000-0000-4000-8000-000000000002",
    ]);
  });

  test("are linked only while no other connection holds them, in this project, not deleted", async () => {
    await sync({ discovered: [discovered(ec2("i-0abc"))] });

    const sql: string = linkQueries()[0]!.sql;
    expect(sql).toContain(`"cloudConnectionId" IS NULL`);
    expect(sql).toContain(`"projectId" = $2`);
    expect(sql).toContain(`"deletedAt" IS NULL`);
  });

  test("count what was linked, not what was asked", async () => {
    query.mockResolvedValueOnce([[{ _id: "x" }], 1]);

    const result: CloudConnectionSyncResult = await sync({
      discovered: [discovered(ec2("i-1")), discovered(ec2("i-2"))],
    });

    expect(result.newResources).toBe(1);

    query.mockResolvedValueOnce([{ _id: "x" }, { _id: "y" }]);
    expect(
      (
        await sync({
          discovered: [discovered(ec2("i-3")), discovered(ec2("i-4"))],
        })
      ).newResources,
    ).toBe(2);
  });

  test("one already held is not created again; one seen twice is created once", async () => {
    const held: Row = rowOf(ec2("i-held"));

    await sync({
      linked: [held],
      discovered: [
        discovered(ec2("i-held")),
        discovered(ec2("i-new")),
        discovered(ec2("i-new"), "the same one, again"),
      ],
    });

    expect(
      created.map((resource: CloudMonitoredResource) => {
        return resource.name;
      }),
    ).toEqual(["i-new"]);
  });

  test("one that cannot be saved, or comes back without a row, does not stop the others, and is not linked", async () => {
    findOrCreate.mockRejectedValueOnce(new Error("database unavailable"));
    findOrCreate.mockResolvedValueOnce({ cloudResource: null, created: false });

    await sync({
      discovered: [
        discovered(ec2("i-1")),
        discovered(ec2("i-2")),
        discovered(ec2("i-3")),
      ],
    });

    expect(findOrCreate).toHaveBeenCalledTimes(3);
    expect(linkQueries()[0]!.parameters[2]).toEqual([
      "00000000-0000-4000-8000-000000000001",
    ]);
  });

  test("nothing new links nothing", async () => {
    const held: Row = rowOf(ec2("i-held"));

    const result: CloudConnectionSyncResult = await sync({
      linked: [held],
      discovered: [discovered(ec2("i-held"))],
    });

    expect(linkQueries()).toHaveLength(0);
    expect(result.newResources).toBe(0);
  });

  test(`one read creates ${MAX_NEW_RESOURCES_PER_READ} at most; the next creates the rest`, async () => {
    const many: Array<CloudDiscoveredResource> = [];

    for (
      let index: number = 0;
      index < MAX_NEW_RESOURCES_PER_READ + 3;
      index++
    ) {
      many.push(discovered(ec2(`i-${index}`)));
    }

    const result: CloudConnectionSyncResult = await sync({ discovered: many });

    expect(findOrCreate).toHaveBeenCalledTimes(MAX_NEW_RESOURCES_PER_READ);
    expect(result.hasMore).toBe(true);
    expect(result.budgetReached).toBe(false);
    expect(
      (await sync({ discovered: many.slice(0, MAX_NEW_RESOURCES_PER_READ) }))
        .hasMore,
    ).toBe(false);
  });

  test("past the limit, a read none of whose new resources could be saved has no more to add: it is not read again within a minute", async () => {
    findOrCreate.mockRejectedValue(new Error("database unavailable"));
    jest.spyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);

    const result: CloudConnectionSyncResult = await sync({
      discovered: Array.from(
        { length: MAX_NEW_RESOURCES_PER_READ + 100 },
        (_value: unknown, index: number): CloudDiscoveredResource => {
          return discovered(ec2(`i-${index}`));
        },
      ),
    });

    expect(findOrCreate).toHaveBeenCalledTimes(MAX_NEW_RESOURCES_PER_READ);
    expect(linkQueries()).toHaveLength(0);
    expect(result.newResources).toBe(0);
    expect(result.hasMore).toBe(false);
  });

  test("are looked up by their identifiers in the project, a statement per IDENTIFIERS_PER_LOOKUP", async () => {
    const many: Array<CloudDiscoveredResource> = Array.from(
      { length: 2 * IDENTIFIERS_PER_LOOKUP + 500 },
      (_value: unknown, index: number): CloudDiscoveredResource => {
        return discovered(ec2(`i-${index}`));
      },
    );

    await sync({ discovered: many });

    expect(
      lookups().map((request: FindRequest): number => {
        return operatorValues(request.query["resourceIdentifier"]).length;
      }),
    ).toEqual([IDENTIFIERS_PER_LOOKUP, IDENTIFIERS_PER_LOOKUP, 500]);

    const first: FindRequest = lookups()[0]!;
    expect(first.query["projectId"]).toBe(PROJECT);
    // Whoever holds them: no connection in the lookup.
    expect(first.query["cloudConnectionId"]).toBeUndefined();
    expect(operatorValues(first.query["resourceIdentifier"])[0]).toBe(
      buildCloudMonitoredResourceIdentifier(ec2("i-0")),
    );
    expect(first.select).toEqual(
      expect.objectContaining({
        _id: true,
        resourceIdentifier: true,
        cloudConnectionId: true,
        isArchived: true,
      }),
    );
    expect(first.limit).toBe(IDENTIFIERS_PER_LOOKUP);
    expect(first.props).toEqual({ isRoot: true });
  });

  test("none held, none looked up: a read that finds only what the connection holds makes no lookup", async () => {
    const held: Row = rowOf(ec2("i-held"));

    await sync({ linked: [held], discovered: [discovered(ec2("i-held"))] });

    expect(lookups()).toHaveLength(0);
  });
});

/*
 * #12341: two connections over one account, an account ingest found first,
 * and a connection's own archived rows. Until then each of these was
 * "new" to every read: up to 500 find-or-creates a read, nothing created,
 * and - past 500 - a read every minute for ever.
 */
describe("a resource a row exists for already", () => {
  test("that another connection holds is left to it: not created, not linked, and nothing more to add", async () => {
    const theirs: Array<Row> = Array.from(
      { length: 2000 },
      (_value: unknown, index: number): Row => {
        return rowOf(ec2(`i-theirs-${index}`));
      },
    );
    others = theirs.map((row: Row) => {
      return { row, holder: OTHER_CONNECTION };
    });

    const result: CloudConnectionSyncResult = await sync({
      discovered: Array.from(
        { length: 2000 },
        (_value: unknown, index: number): CloudDiscoveredResource => {
          return discovered(ec2(`i-theirs-${index}`));
        },
      ),
      completelyListedAccounts: ["123456789012"],
    });

    expect(findOrCreate).not.toHaveBeenCalled();
    expect(linkQueries()).toHaveLength(0);
    // Their sightings are their connection's to record.
    expect(sighting).not.toHaveBeenCalled();
    expect(result.newResources).toBe(0);
    expect(result.hasMore).toBe(false);
  });

  test("that no connection holds (ingest's) is linked as it is - no create - before new ones are created", async () => {
    const ingests: Row = rowOf(ec2("i-ingest"));
    others = [{ row: ingests, holder: null }];

    const result: CloudConnectionSyncResult = await sync({
      discovered: [discovered(ec2("i-new")), discovered(ec2("i-ingest"))],
    });

    expect(
      created.map((resource: CloudMonitoredResource) => {
        return resource.name;
      }),
    ).toEqual(["i-new"]);
    expect(linkQueries()).toHaveLength(1);
    // Ingest's row first: it takes nothing from the project's budget.
    expect(linkQueries()[0]!.parameters[2]).toEqual([
      ingests.id.toString(),
      "00000000-0000-4000-8000-000000000002",
    ]);
    expect(linkQueries()[0]!.sql).toContain(`"cloudConnectionId" IS NULL`);
    expect(result.newResources).toBe(2);
  });

  test("that the connection archived is held: not created, not linked, and seen when its account was listed in full - so it comes back", async () => {
    const archived: Row = rowOf(azureVm("vm-back"), true);
    others = [{ row: archived, holder: CONNECTION }];

    const result: CloudConnectionSyncResult = await sync({
      discovered: [discovered(azureVm("vm-back"))],
      completelyListedAccounts: [SUBSCRIPTION],
    });

    expect(findOrCreate).not.toHaveBeenCalled();
    expect(linkQueries()).toHaveLength(0);
    expect(sighting).toHaveBeenCalledTimes(1);
    expect(sighting.mock.calls[0]![0].cloudResourceId.toString()).toBe(
      archived.id.toString(),
    );
    expect(result.newResources).toBe(0);
    expect(result.hasMore).toBe(false);
  });
});

describe("at the project's resource budget", () => {
  test("a read stops creating at the first refusal, says so, and has no more to add: it is read again on its interval", async () => {
    let answered: number = 0;
    findOrCreate.mockImplementation(async () => {
      answered++;

      if (answered > 3) {
        return { cloudResource: null, created: false, isOverBudget: true };
      }

      const model: CloudResource = new CloudResource();
      model.id = nextId();
      return { cloudResource: model, created: true };
    });

    const result: CloudConnectionSyncResult = await sync({
      discovered: Array.from(
        { length: 2000 },
        (_value: unknown, index: number): CloudDiscoveredResource => {
          return discovered(ec2(`i-${index}`));
        },
      ),
    });

    // Three created, the fourth refused: no 496 more refusals.
    expect(findOrCreate).toHaveBeenCalledTimes(4);
    expect(linkQueries()[0]!.parameters[2]).toHaveLength(3);
    expect(result.newResources).toBe(3);
    expect(result.budgetReached).toBe(true);
    expect(result.hasMore).toBe(false);
  });

  test("rows no connection holds are still linked: they are not new", async () => {
    findOrCreate.mockResolvedValue({
      cloudResource: null,
      created: false,
      isOverBudget: true,
    });
    const ingests: Array<Row> = [rowOf(ec2("i-a")), rowOf(ec2("i-b"))];
    others = ingests.map((row: Row) => {
      return { row, holder: null };
    });

    const result: CloudConnectionSyncResult = await sync({
      discovered: [
        ...Array.from(
          { length: 600 },
          (_value: unknown, index: number): CloudDiscoveredResource => {
            return discovered(ec2(`i-new-${index}`));
          },
        ),
        discovered(ec2("i-a")),
        discovered(ec2("i-b")),
      ],
    });

    expect(findOrCreate).toHaveBeenCalledTimes(1);
    expect(linkQueries()[0]!.parameters[2]).toEqual(
      ingests.map((row: Row): string => {
        return row.id.toString();
      }),
    );
    expect(result.newResources).toBe(2);
    expect(result.budgetReached).toBe(true);
    expect(result.hasMore).toBe(false);
  });
});

describe("whether a read has more to add", () => {
  test("only past the limit, having added some, and not at the budget", () => {
    const over: number = MAX_NEW_RESOURCES_PER_READ + 1;

    expect(
      CloudConnectionResourceSync.hasMore({
        toAdd: over,
        added: 1,
        budgetReached: false,
      }),
    ).toBe(true);
    expect(
      CloudConnectionResourceSync.hasMore({
        toAdd: MAX_NEW_RESOURCES_PER_READ,
        added: MAX_NEW_RESOURCES_PER_READ,
        budgetReached: false,
      }),
    ).toBe(false);
    expect(
      CloudConnectionResourceSync.hasMore({
        toAdd: over,
        added: 0,
        budgetReached: false,
      }),
    ).toBe(false);
    expect(
      CloudConnectionResourceSync.hasMore({
        toAdd: over,
        added: 3,
        budgetReached: true,
      }),
    ).toBe(false);
  });
});

describe("listed resources are seen", () => {
  test("a held resource an account listed in full is seen; one only measured is not", async () => {
    const vm: Row = rowOf(azureVm("vm-1"));
    const instance: Row = rowOf(ec2("i-1"));

    await sync({
      linked: [vm, instance],
      discovered: [discovered(azureVm("vm-1")), discovered(ec2("i-1"))],
      completelyListedAccounts: [SUBSCRIPTION.toUpperCase()],
    });

    expect(sighting).toHaveBeenCalledTimes(1);
    expect(sighting.mock.calls[0]![0].cloudResourceId).toBe(vm.id);
    expect(sighting.mock.calls[0]![0].resource.providerResourceId).toBe(
      azureVm("vm-1").providerResourceId,
    );
  });

  test("a sighting that fails does not stop the sync", async () => {
    sighting.mockRejectedValue(new Error("redis unavailable"));
    const vm: Row = rowOf(azureVm("vm-1"));
    heldAfter = [vm];

    const result: CloudConnectionSyncResult = await sync({
      linked: [vm],
      discovered: [discovered(azureVm("vm-1"))],
      completelyListedAccounts: [SUBSCRIPTION],
    });

    expect(result.resourceCount).toBe(1);
  });
});

describe("gone resources", () => {
  test("a held resource an account listed in full no longer has is archived, the way the silence sweep archives one", async () => {
    const kept: Row = rowOf(azureVm("vm-kept"));
    const gone: Row = rowOf(azureVm("vm-gone"));
    const alreadyArchived: Row = rowOf(azureVm("vm-old"), true);
    const otherSubscription: Row = rowOf(
      azureVm("vm-other", OTHER_SUBSCRIPTION),
    );

    const result: CloudConnectionSyncResult = await sync({
      linked: [kept, gone, alreadyArchived, otherSubscription],
      discovered: [discovered(azureVm("vm-kept"))],
      completelyListedAccounts: [SUBSCRIPTION],
    });

    expect(archiveQueries()).toHaveLength(1);
    const archive: { sql: string; parameters: Array<unknown> } =
      archiveQueries()[0]!;
    expect(archive.parameters[0]).toBe(PROJECT.toString());
    // Not one of another subscription this read did not list in full.
    expect(archive.parameters[1]).toEqual([gone.id.toString()]);
    expect(archive.parameters[2]).toBeInstanceOf(Date);
    // Marked as archived by OneUptime, so it comes back if it reports again.
    expect(archive.sql).toContain(`"autoArchivedAt" = $3`);
    expect(archive.sql).toContain(`"archivedByUserId" = NULL`);
    expect(archive.sql).toContain(`"isArchived" = false`);
    expect(result.archivedResources).toBe(1);
  });

  test("resources found from their metrics are never archived here: quiet is not deleted", async () => {
    const quiet: Row = rowOf(ec2("i-quiet"));

    const result: CloudConnectionSyncResult = await sync({
      linked: [quiet],
      discovered: [],
      completelyListedAccounts: [],
    });

    expect(archiveQueries()).toHaveLength(0);
    expect(result.archivedResources).toBe(0);
  });
});

describe("what the connection holds", () => {
  test("is counted by the database after the sync, a row per type and Region: no row is read back", async () => {
    heldAfter = [
      rowOf(azureVm("vm-1")),
      rowOf(azureVm("vm-2")),
      { ...rowOf(azureVm("vm-3")), cloudRegion: "eastus" },
      rowOf(azureVm("vm-archived"), true),
      {
        ...rowOf(azureVm("db-1")),
        cloudResourceType: "Microsoft.Sql/servers/databases",
      },
    ];

    const result: CloudConnectionSyncResult = await sync({ discovered: [] });

    expect(result.resourceCount).toBe(4);
    expect(result.resourceTypes).toEqual([
      { type: "Microsoft.Compute/virtualMachines", count: 3 },
      { type: "Microsoft.Sql/servers/databases", count: 1 },
    ]);
    expect(result.regions).toEqual([
      { region: "westeurope", count: 3 },
      { region: "eastus", count: 1 },
    ]);

    // Not a row read back to be counted: one statement, whatever the connection holds.
    expect(findRequests()).toHaveLength(0);
    expect(countQueries()).toHaveLength(1);

    const count: { sql: string; parameters: Array<unknown> } =
      countQueries()[0]!;
    expect(count.parameters).toEqual([
      PROJECT.toString(),
      CONNECTION.toString(),
      CloudResourceKind.Resource,
    ]);
    // The connection's live rows of this project, not deleted, by type and Region.
    expect(count.sql).toContain(`"projectId" = $1`);
    expect(count.sql).toContain(`"cloudConnectionId" = $2`);
    expect(count.sql).toContain(`"cloudResourceKind" = $3`);
    expect(count.sql).toContain(`"isArchived" = false`);
    expect(count.sql).toContain(`"deletedAt" IS NULL`);
    expect(count.sql).toContain(`COUNT(*)::int AS "count"`);
    expect(count.sql).toContain("GROUP BY 1, 2");
  });

  test("sums what the database counted: a type over its Regions, a Region over its types; a row without either counts toward the total only", async () => {
    query.mockImplementation(async (sql: string) => {
      return sql.includes("GROUP BY")
        ? [
            {
              cloudResourceType: "AWS::EC2::Instance",
              cloudRegion: "us-east-1",
              count: 6000,
            },
            {
              cloudResourceType: "AWS::EC2::Instance",
              cloudRegion: "eu-west-1",
              count: 1000,
            },
            {
              cloudResourceType: "AWS::SQS::Queue",
              cloudRegion: "us-east-1",
              count: 3000,
            },
            // COALESCE: a row without a type or a Region.
            { cloudResourceType: "", cloudRegion: "", count: 5 },
            // node-postgres gives a bigint as text: COUNT(*)::int is a number, this reads either.
            {
              cloudResourceType: "AWS::S3::Bucket",
              cloudRegion: "eu-west-1",
              count: "2",
            },
          ]
        : [[], 0];
    });

    const result: CloudConnectionSyncResult = await sync({ discovered: [] });

    expect(result.resourceCount).toBe(10007);
    expect(result.resourceTypes).toEqual([
      { type: "AWS::EC2::Instance", count: 7000 },
      { type: "AWS::SQS::Queue", count: 3000 },
      { type: "AWS::S3::Bucket", count: 2 },
    ]);
    expect(result.regions).toEqual([
      { region: "us-east-1", count: 9000 },
      { region: "eu-west-1", count: 1002 },
    ]);
  });

  test("a connection that holds nothing counts none, without an error", async () => {
    query.mockImplementation(async (sql: string) => {
      return sql.includes("GROUP BY") ? [] : [[], 0];
    });

    const result: CloudConnectionSyncResult = await sync({ discovered: [] });

    expect(result.resourceCount).toBe(0);
    expect(result.resourceTypes).toEqual([]);
    expect(result.regions).toEqual([]);
  });

  test("past 10,000 rows (2,000 archived), every live row is linked: a read that finds them all adds none", async () => {
    const live: Array<Row> = Array.from(
      { length: 10000 },
      (_value: unknown, index: number): Row => {
        return rowOf(ec2(`i-${index}`));
      },
    );
    // Archived last: the 10,000 rows created last were all a read had.
    const archived: Array<Row> = Array.from(
      { length: 2000 },
      (_value: unknown, index: number): Row => {
        return rowOf(ec2(`i-gone-${index}`), true);
      },
    );
    heldAfter = [...live, ...archived];

    const linked: Array<Row> = (await CloudConnectionResourceSync.loadHeld({
      projectId: PROJECT,
      connectionId: CONNECTION,
    })) as never;

    expect(linked).toHaveLength(10000);
    expect(
      linked.every((row: Row): boolean => {
        return !row.isArchived;
      }),
    ).toBe(true);

    findBy.mockClear();

    const result: CloudConnectionSyncResult = await sync({
      linked,
      discovered: live.map((row: Row, index: number) => {
        return discovered(ec2(`i-${index}`), row.name);
      }),
    });

    expect(findOrCreate).not.toHaveBeenCalled();
    expect(lookups()).toHaveLength(0);
    expect(linkQueries()).toHaveLength(0);
    // Counted in one statement: none of the 10,000 rows is read again.
    expect(findRequests()).toHaveLength(0);
    expect(countQueries()).toHaveLength(1);
    expect(result.resourceCount).toBe(10000);
    expect(result.hasMore).toBe(false);
  });
});

describe("the rows a connection holds", () => {
  test("as a read knows them: its live rows, a page at a time by id, without the tags or the listing's hash", async () => {
    heldAfter = [
      ...Array.from(
        { length: LINKED_ROWS_PER_PAGE + 3 },
        (_value: unknown, index: number): Row => {
          return {
            ...rowOf(ec2(`i-${index}`)),
            cloudTags: { team: "web" },
            cloudInventoryFingerprint: "f".repeat(64),
          };
        },
      ),
      rowOf(ec2("i-archived"), true),
    ];

    const held: Array<Record<string, unknown>> =
      (await CloudConnectionResourceSync.loadHeld({
        projectId: PROJECT,
        connectionId: CONNECTION,
      })) as never;

    expect(held).toHaveLength(LINKED_ROWS_PER_PAGE + 3);
    expect(findRequests()).toHaveLength(2);

    for (const request of findRequests()) {
      expect(request.query).toEqual(
        expect.objectContaining({
          projectId: PROJECT,
          cloudConnectionId: CONNECTION,
          cloudResourceKind: CloudResourceKind.Resource,
          isArchived: false,
        }),
      );
      expect(request.limit).toBe(LINKED_ROWS_PER_PAGE);
      expect(request.sort).toEqual({ _id: SortOrder.Ascending });
      // What a read compares and tells the connector: not the tags, nor the listing's hash.
      expect(request.select).toEqual({
        _id: true,
        resourceIdentifier: true,
        providerResourceId: true,
        cloudResourceType: true,
        name: true,
        cloudRegion: true,
        cloudAccountId: true,
        cloudResourceGroup: true,
        isArchived: true,
      });
    }

    expect(Object.keys(held[0]!).sort()).toEqual([
      "cloudAccountId",
      "cloudRegion",
      "cloudResourceGroup",
      "cloudResourceType",
      "id",
      "isArchived",
      "name",
      "providerResourceId",
      "resourceIdentifier",
    ]);
  });

  test("as an inventory compares them: with the tags and the listing's hash", async () => {
    heldAfter = [rowOf(ec2("i-1"))];

    await CloudConnectionResourceSync.loadLinked({
      projectId: PROJECT,
      connectionId: CONNECTION,
    });

    expect(findRequests()[0]!.select).toEqual(
      expect.objectContaining({
        resourceIdentifier: true,
        cloudTags: true,
        cloudInventoryFingerprint: true,
      }),
    );
  });

  test("are its live rows, a page at a time by id, however many", async () => {
    heldAfter = [
      ...Array.from(
        { length: 2 * LINKED_ROWS_PER_PAGE + 7 },
        (_value: unknown, index: number): Row => {
          return rowOf(ec2(`i-${index}`));
        },
      ),
      rowOf(ec2("i-archived"), true),
    ];

    const linked: Array<Row> = (await CloudConnectionResourceSync.loadLinked({
      projectId: PROJECT,
      connectionId: CONNECTION,
    })) as never;

    expect(linked).toHaveLength(2 * LINKED_ROWS_PER_PAGE + 7);
    expect(findRequests()).toHaveLength(3);

    for (const request of findRequests()) {
      expect(request.query).toEqual(
        expect.objectContaining({
          projectId: PROJECT,
          cloudConnectionId: CONNECTION,
          cloudResourceKind: CloudResourceKind.Resource,
          isArchived: false,
        }),
      );
      expect(request.limit).toBe(LINKED_ROWS_PER_PAGE);
      expect(request.sort).toEqual({ _id: SortOrder.Ascending });
    }
  });

  test("for a read of costs, those it archived lately too - first, so a live row's tags win - newest archived first, LIMIT_MAX at most", async () => {
    const live: Row = rowOf(ec2("i-live"));
    const archived: Row = rowOf(ec2("i-archived"), true);
    heldAfter = [live, archived];

    const linked: Array<Row> = (await CloudConnectionResourceSync.loadLinked({
      projectId: PROJECT,
      connectionId: CONNECTION,
      withRecentlyArchived: true,
    })) as never;

    expect(
      linked.map((row: Row): string => {
        return row.id.toString();
      }),
    ).toEqual([archived.id.toString(), live.id.toString()]);

    const request: FindRequest = findRequests()[0]!;
    expect(request.query).toEqual(
      expect.objectContaining({ isArchived: true }),
    );
    expect(request.sort).toEqual({ archivedAt: SortOrder.Descending });
    expect(request.limit).toBe(LIMIT_MAX);
  });

  test("the live rows are what a connector reads between two listings", () => {
    const live: Row = rowOf(azureVm("vm-1"));

    expect(
      CloudConnectionResourceSync.toKnownResources([
        live,
        rowOf(azureVm("vm-archived"), true),
        { ...rowOf(azureVm("vm-no-id")), providerResourceId: "" },
      ]),
    ).toEqual([
      {
        providerResourceId: live.providerResourceId,
        resourceType: "Microsoft.Compute/virtualMachines",
        name: "vm-1",
        region: "westeurope",
        accountId: SUBSCRIPTION,
        resourceGroup: "rg",
      },
    ] as Array<CloudKnownResource>);
  });
});
