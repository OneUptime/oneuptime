import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import MetricPipelineRuleService, {
  MetricRulesForProject,
} from "../../FeatureSet/Telemetry/Services/MetricPipelineRuleService";
import Redis from "Common/Server/Infrastructure/Redis";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import VMwareVCenterFeedService from "Common/Server/Services/VMwareVCenterFeedService";
import VMwareVCenterService from "Common/Server/Services/VMwareVCenterService";
import XcpNgPoolFeedService from "Common/Server/Services/XcpNgPoolFeedService";
import XcpNgPoolService from "Common/Server/Services/XcpNgPoolService";
import XcpNgResourceService, {
  XcpNgInventorySummary,
} from "Common/Server/Services/XcpNgResourceService";
import logger from "Common/Server/Utils/Logger";
import ProbeReadAgentData from "Common/Server/Utils/Telemetry/ProbeReadAgentData";
import { HEARTBEAT_ROW_PRESENT } from "Common/Server/Utils/Telemetry/ResourceHeartbeat";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgConnection from "Common/Models/DatabaseModels/XcpNgConnection";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import VMwareCollectionMethod from "Common/Types/VMware/VMwareCollectionMethod";
import XcpNgCollectionMethod from "Common/Types/XcpNg/XcpNgCollectionMethod";
import { XCP_NG_POOL_ID_ATTRIBUTE } from "Common/Types/XcpNg/XcpNgTelemetry";
import {
  PRODUCTION_POOL_ID,
  SCRAPE_1_NOW_SECONDS,
  UNNAMED_POOL_ID,
  XCP_NG_AGENT_VERSION,
  parseOpenMetrics,
  readRecordedScrape,
  toAgentResourceMetrics,
} from "Common/Tests/Server/Utils/Telemetry/XcpNgScrapeFixture";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * THE AGENT'S DATA FOR A POOL A PROBE READS IS LEFT OUT (#11317), through
 * the real metrics ingest: the recorded Xen Orchestra scrape of two pools,
 * as the XCP-ng Agent sends it (oneuptime.agent.version on every resource),
 * goes through the real OTLP walk, discovery seam, normalizer, fold and
 * flush. The production pool is read by a probe connection that took it
 * over; the unnamed pool is still the agent's. Only the Postgres seams, the
 * pools' lookups and feeds, Valkey and the unrelated backends are stubbed.
 *
 * The forgotten agent's data for the production pool is not stored at all
 * - no row, no discovery, no heartbeat, no inventory - while the probe's
 * read of the same pool is stored as ever, and the unnamed pool's agent data
 * as ever. What was left out is counted and said on the pool's feed, once.
 * The same holds for a vCenter a probe collects.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11317000-0000-4000-8000-0000000000aa",
);
const PRODUCTION_ID: ObjectID = new ObjectID(
  "11317000-0000-4000-8000-0000000000b1",
);
const UNNAMED_ID: ObjectID = new ObjectID(
  "11317000-0000-4000-8000-0000000000b2",
);
const CONNECTION_ID: ObjectID = new ObjectID(
  "11317000-0000-4000-8000-0000000000d1",
);
const VCENTER_ID: ObjectID = new ObjectID(
  "11317000-0000-4000-8000-0000000000c1",
);

const SUMMARY: XcpNgInventorySummary = {
  hostCount: 3,
  runningHostCount: 2,
  disabledHostCount: 1,
  vmCount: 4,
  runningVmCount: 2,
  storageRepositoryCount: 3,
  vdiCount: 3,
  storageCapacityBytes: 0,
  storageUsedBytes: 0,
};

const OTHER_DISCOVERIES: Array<string> = [
  "autoDiscoverKubernetesCluster",
  "autoDiscoverDockerHost",
  "autoDiscoverPodmanHost",
  "autoDiscoverProxmoxCluster",
  "autoDiscoverCephCluster",
  "autoDiscoverStorageArray",
  "autoDiscoverDockerSwarmCluster",
  "autoDiscoverIoTFleet",
  "autoDiscoverHost",
  "autoDiscoverServerless",
  "autoDiscoverCloudResource",
  "autoDiscoverRum",
  "autoDiscoverDatabaseServer",
  "autoDiscoverOpenStackCloud",
];

// The agent's batch of the recorded scrape: one block per pool.
function agentScrape(): Array<JSONObject> {
  return toAgentResourceMetrics(parseOpenMetrics(readRecordedScrape(1)), {
    scrapeSeconds: SCRAPE_1_NOW_SECONDS,
    xenOrchestraName: "Paris XO",
  });
}

// The same, as a probe sends it: no agent version (XcpNgProbeMetrics).
function probeRead(): Array<JSONObject> {
  return agentScrape().map((block: JSONObject): JSONObject => {
    const resource: JSONObject = block["resource"] as JSONObject;
    return {
      ...block,
      resource: {
        attributes: (resource["attributes"] as JSONArray).filter(
          (attribute: unknown): boolean => {
            return (
              (attribute as JSONObject)["key"] !== "oneuptime.agent.version"
            );
          },
        ),
      },
    };
  });
}

function request(blocks: Array<JSONObject>): TelemetryRequest {
  return {
    projectId: PROJECT_ID,
    body: { resourceMetrics: blocks },
    headers: {},
  } as unknown as TelemetryRequest;
}

function poolIdentifierOf(attributes: JSONArray): string | null {
  for (const entry of attributes) {
    const attribute: JSONObject = entry as JSONObject;
    if (attribute["key"] === XCP_NG_POOL_ID_ATTRIBUTE) {
      return String((attribute["value"] as JSONObject)["stringValue"]);
    }
  }
  return null;
}

function poolIdOf(poolIdentifier: string | null): ObjectID | null {
  if (poolIdentifier === PRODUCTION_POOL_ID) {
    return PRODUCTION_ID;
  }
  if (poolIdentifier === UNNAMED_POOL_ID) {
    return UNNAMED_ID;
  }
  return null;
}

// The pools' rows, as the lookup reads them: production taken over.
function poolRowOf(poolIdentifier: string): XcpNgPool | null {
  if (poolIdentifier === PRODUCTION_POOL_ID) {
    const pool: XcpNgPool = new XcpNgPool(PRODUCTION_ID);
    pool.collectionMethod = XcpNgCollectionMethod.Probe;
    pool.xcpNgConnectionId = CONNECTION_ID;
    const connection: XcpNgConnection = new XcpNgConnection(CONNECTION_ID);
    connection.name = "Paris connection";
    pool.xcpNgConnection = connection;
    return pool;
  }

  if (poolIdentifier === UNNAMED_POOL_ID) {
    const pool: XcpNgPool = new XcpNgPool(UNNAMED_ID);
    pool.collectionMethod = XcpNgCollectionMethod.Agent;
    return pool;
  }

  return null;
}

// Valkey as noteLeftOut asks it: counters, and a key set once a day.
class DayValkey {
  public values: Map<string, number | string> = new Map();

  public async incrby(key: string, by: number): Promise<number> {
    const value: number = Number(this.values.get(key) || 0) + by;
    this.values.set(key, value);
    return value;
  }

  public async decrby(key: string, by: number): Promise<number> {
    return await this.incrby(key, -by);
  }

  public async expire(): Promise<number> {
    return 1;
  }

  public async set(key: string, value: string): Promise<"OK" | null> {
    if (this.values.has(key)) {
      return null;
    }
    this.values.set(key, value);
    return "OK";
  }
}

interface Spies {
  stored: Array<JSONObject>;
  discoverPool: jest.SpyInstance;
  discoverVCenter: jest.SpyInstance;
  poolLookups: jest.SpyInstance;
  updateLastSeen: jest.SpyInstance;
  bulkUpsert: jest.SpyInstance;
  poolFeed: jest.SpyInstance;
  vcenterFeed: jest.SpyInstance;
}

function setupIngest(): Spies {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const service: Record<string, any> = OtelMetricsIngestService as unknown as {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    [key: string]: any;
  };

  jest.spyOn(service, "runBatchHostEnrichment").mockResolvedValue(undefined);

  const stored: Array<JSONObject> = [];
  jest
    .spyOn(service, "submitMetricsBuffer")
    .mockImplementation(async (...args: Array<unknown>) => {
      const metrics: Array<JSONObject> = args[0] as Array<JSONObject>;
      stored.push(...metrics.splice(0, metrics.length));
    });

  for (const method of OTHER_DISCOVERIES) {
    jest.spyOn(service, method).mockResolvedValue(null);
  }

  const discoverPool: jest.SpyInstance = jest
    .spyOn(service, "autoDiscoverXcpNgPool")
    .mockImplementation(async (...args: Array<unknown>) => {
      return poolIdOf(
        poolIdentifierOf((args[0] as { attributes: JSONArray }).attributes),
      );
    });
  const discoverVCenter: jest.SpyInstance = jest
    .spyOn(service, "autoDiscoverVMwareVCenter")
    .mockImplementation(async (...args: Array<unknown>) => {
      const attributes: JSONArray = (args[0] as { attributes: JSONArray })
        .attributes;
      return attributes.some((attribute: unknown): boolean => {
        return (attribute as JSONObject)["key"] === "vmware.vcenter.name";
      })
        ? VCENTER_ID
        : null;
    });

  jest
    .spyOn(service, "resolveTelemetryResource")
    .mockImplementation(async (...args: Array<unknown>) => {
      const input: {
        xcpNgPoolId?: ObjectID | null;
        vmwareVCenterId?: ObjectID | null;
      } = (args[0] || {}) as {
        xcpNgPoolId?: ObjectID | null;
        vmwareVCenterId?: ObjectID | null;
      };
      const primary: ObjectID =
        input.xcpNgPoolId || input.vmwareVCenterId || PRODUCTION_ID;
      return {
        serviceName: `resource/${primary.toString()}`,
        primaryEntityId: primary,
        primaryEntityType: input.vmwareVCenterId
          ? ServiceType.VMwareVCenter
          : ServiceType.XcpNgPool,
        dataRententionInDays: 15,
        serviceRetentionConfig: null,
        serviceRetentionInDays: null,
        projectRetentionConfig: null,
        projectRetentionInDays: 15,
      };
    });

  const noRules: MetricRulesForProject = {
    projectRules: [],
    rulesByServiceId: new Map(),
  };
  jest.spyOn(MetricPipelineRuleService, "loadRules").mockResolvedValue(noRules);
  jest
    .spyOn(TelemetryUtil, "indexMetricNameServiceNameMap")
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    .mockResolvedValue(undefined as any);

  const bulkUpsert: jest.SpyInstance = jest
    .spyOn(XcpNgResourceService, "bulkUpsert")
    .mockResolvedValue(undefined);
  jest
    .spyOn(XcpNgResourceService, "getInventorySummary")
    .mockResolvedValue(SUMMARY);
  jest
    .spyOn(XcpNgResourceService, "findVmsThatRanRecently")
    .mockResolvedValue(new Set<string>());
  const updateLastSeen: jest.SpyInstance = jest
    .spyOn(XcpNgPoolService, "updateLastSeen")
    .mockResolvedValue(HEARTBEAT_ROW_PRESENT);
  jest.spyOn(XcpNgPoolService, "recordReportedNames").mockResolvedValue();

  const poolLookups: jest.SpyInstance = jest
    .spyOn(XcpNgPoolService, "findOneBy")
    .mockImplementation(async (input: unknown): Promise<XcpNgPool | null> => {
      const query: JSONObject = (input as { query: JSONObject }).query;
      const identifier: string = JSON.stringify(query["poolIdentifier"]);

      for (const known of [PRODUCTION_POOL_ID, UNNAMED_POOL_ID]) {
        if (identifier.includes(known)) {
          return poolRowOf(known);
        }
      }

      return null;
    });

  const valkey: DayValkey = new DayValkey();
  jest.spyOn(Redis, "getClient").mockReturnValue(valkey as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  const poolFeed: jest.SpyInstance = jest
    .spyOn(XcpNgPoolFeedService, "createXcpNgPoolFeedItem")
    .mockResolvedValue(undefined);
  const vcenterFeed: jest.SpyInstance = jest
    .spyOn(VMwareVCenterFeedService, "createVMwareVCenterFeedItem")
    .mockResolvedValue(undefined);

  return {
    stored,
    discoverPool,
    discoverVCenter,
    poolLookups,
    updateLastSeen,
    bulkUpsert,
    poolFeed,
    vcenterFeed,
  };
}

// The rows stored for a pool: every row carries the pool's UUID.
function rowsOfPool(spies: Spies, poolIdentifier: string): Array<JSONObject> {
  return spies.stored.filter((row: JSONObject): boolean => {
    return JSON.stringify(row["attributes"] || {}).includes(poolIdentifier);
  });
}

function datapointsOfBlock(block: JSONObject): number {
  let count: number = 0;
  for (const scope of block["scopeMetrics"] as Array<JSONObject>) {
    for (const metric of scope["metrics"] as Array<JSONObject>) {
      for (const kind of ["gauge", "sum"]) {
        const body: JSONObject | undefined = metric[kind] as
          | JSONObject
          | undefined;
        count += ((body?.["dataPoints"] || []) as JSONArray).length;
      }
    }
  }
  return count;
}

beforeEach(() => {
  ProbeReadAgentData.clearLookups();
  for (const level of ["warn", "info", "debug"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined as never;
    });
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the XCP-ng Agent's data for a pool a probe connection reads", () => {
  test("is not stored at all: no row, no discovery, no heartbeat, no inventory - the agent's other pool is stored as ever", async () => {
    const spies: Spies = setupIngest();

    await OtelMetricsIngestService.processMetricsFromQueue(
      request(agentScrape()),
    );

    expect(rowsOfPool(spies, PRODUCTION_POOL_ID)).toEqual([]);
    expect(rowsOfPool(spies, UNNAMED_POOL_ID).length).toBeGreaterThan(20);

    // Discovered, heartbeat and folded: the agent's pool alone.
    expect(spies.discoverPool).toHaveBeenCalledTimes(1);
    expect(
      poolIdentifierOf(
        (spies.discoverPool.mock.calls[0]![0] as { attributes: JSONArray })
          .attributes,
      ),
    ).toBe(UNNAMED_POOL_ID);
    for (const call of spies.bulkUpsert.mock.calls) {
      expect(
        (call[0] as { xcpNgPoolId: ObjectID }).xcpNgPoolId.toString(),
      ).toBe(UNNAMED_ID.toString());
    }
    for (const call of spies.updateLastSeen.mock.calls) {
      expect((call[0] as ObjectID).toString()).toBe(UNNAMED_ID.toString());
    }
  });

  test("is said on the pool's feed, once, with how much was left out", async () => {
    const spies: Spies = setupIngest();
    const production: JSONObject = agentScrape().find(
      (block: JSONObject): boolean => {
        return JSON.stringify(block["resource"]).includes(PRODUCTION_POOL_ID);
      },
    )!;

    await OtelMetricsIngestService.processMetricsFromQueue(
      request(agentScrape()),
    );
    await OtelMetricsIngestService.processMetricsFromQueue(
      request(agentScrape()),
    );

    expect(spies.poolFeed).toHaveBeenCalledTimes(1);

    const item: {
      xcpNgPoolId: ObjectID;
      feedInfoInMarkdown: string;
    } = spies.poolFeed.mock.calls[0]![0] as never;

    expect(item.xcpNgPoolId.toString()).toBe(PRODUCTION_ID.toString());
    expect(item.feedInfoInMarkdown).toContain(
      "a probe reads the pool through `Paris connection`",
    );
    expect(item.feedInfoInMarkdown).toContain(
      `Left out of its latest data: ${datapointsOfBlock(production).toLocaleString("en-US")} datapoints, from XCP-ng Agent \`${XCP_NG_AGENT_VERSION}\`, reading Xen Orchestra \`Paris XO\`.`,
    );
  });

  test("leaves the probe's own read of the same pool to be stored as ever", async () => {
    const spies: Spies = setupIngest();

    await OtelMetricsIngestService.processMetricsFromQueue(
      request(probeRead()),
    );

    expect(rowsOfPool(spies, PRODUCTION_POOL_ID).length).toBeGreaterThan(20);
    expect(rowsOfPool(spies, UNNAMED_POOL_ID).length).toBeGreaterThan(20);
    expect(spies.discoverPool).toHaveBeenCalledTimes(2);
    // No pool was looked up: a probe's read carries no agent version.
    expect(spies.poolLookups).not.toHaveBeenCalled();
    expect(spies.poolFeed).not.toHaveBeenCalled();
  });

  test("is kept when it cannot be told whether a probe reads the pool", async () => {
    const spies: Spies = setupIngest();

    spies.poolLookups.mockRejectedValue(new Error("the database is away"));

    await OtelMetricsIngestService.processMetricsFromQueue(
      request(agentScrape()),
    );

    expect(rowsOfPool(spies, PRODUCTION_POOL_ID).length).toBeGreaterThan(20);
    expect(spies.poolFeed).not.toHaveBeenCalled();
  });
});

describe("the VMware agent's data for a vCenter a probe collects", () => {
  function agentVCenterBatch(): Array<JSONObject> {
    return [
      {
        resource: {
          attributes: [
            { key: "vmware.vcenter.name", value: { stringValue: "vcsa-prod" } },
            {
              key: "oneuptime.agent.version",
              value: { stringValue: "0.165.0" },
            },
            { key: "vcenter.vm.name", value: { stringValue: "web-01" } },
            { key: "vcenter.vm.id", value: { stringValue: "vm-101" } },
          ],
        },
        scopeMetrics: [
          {
            scope: { name: "vcenterreceiver" },
            metrics: [
              {
                name: "vcenter.vm.cpu.usage",
                unit: "MHz",
                gauge: {
                  dataPoints: [
                    { timeUnixNano: "1795000000000000000", asInt: "420" },
                  ],
                },
              },
            ],
          },
        ],
      },
    ];
  }

  function vcenterRow(data: {
    method: VMwareCollectionMethod;
    succeededSinceSaved: boolean;
  }): VMwareVCenter {
    const vcenter: VMwareVCenter = new VMwareVCenter(VCENTER_ID);
    vcenter.collectionMethod = data.method;
    vcenter.vcenterCredentialsUpdatedAt = new Date("2026-11-29T08:00:00.000Z");
    vcenter.lastSuccessfulCollectionAt = data.succeededSinceSaved
      ? new Date("2026-11-29T08:01:00.000Z")
      : new Date("2026-11-28T08:00:00.000Z");
    return vcenter;
  }

  function vcenterRows(spies: Spies): Array<JSONObject> {
    return spies.stored.filter((row: JSONObject): boolean => {
      return row["name"] === "vcenter.vm.cpu.usage";
    });
  }

  test("is not stored once a probe collection has succeeded, and the vCenter's feed says so", async () => {
    const spies: Spies = setupIngest();
    jest.spyOn(VMwareVCenterService, "findOneBy").mockResolvedValue(
      vcenterRow({
        method: VMwareCollectionMethod.Probe,
        succeededSinceSaved: true,
      }) as never,
    );

    await OtelMetricsIngestService.processMetricsFromQueue(
      request(agentVCenterBatch()),
    );

    expect(vcenterRows(spies)).toEqual([]);
    expect(spies.discoverVCenter).not.toHaveBeenCalled();
    expect(spies.vcenterFeed).toHaveBeenCalledTimes(1);
    expect(
      (
        spies.vcenterFeed.mock.calls[0]![0] as {
          vmwareVCenterId: ObjectID;
        }
      ).vmwareVCenterId.toString(),
    ).toBe(VCENTER_ID.toString());
  });

  test("is stored until the probe's first collection since the switch, and when the agent collects it", async () => {
    for (const row of [
      vcenterRow({
        method: VMwareCollectionMethod.Probe,
        succeededSinceSaved: false,
      }),
      vcenterRow({
        method: VMwareCollectionMethod.Agent,
        succeededSinceSaved: true,
      }),
    ]) {
      ProbeReadAgentData.clearLookups();
      jest.restoreAllMocks();
      const spies: Spies = setupIngest();
      jest
        .spyOn(VMwareVCenterService, "findOneBy")
        .mockResolvedValue(row as never);

      await OtelMetricsIngestService.processMetricsFromQueue(
        request(agentVCenterBatch()),
      );

      expect(vcenterRows(spies)).toHaveLength(1);
      expect(spies.vcenterFeed).not.toHaveBeenCalled();
    }
  });
});
