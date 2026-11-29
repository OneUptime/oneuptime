import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * PasswordHash carries a pre-existing TS5.9 diagnostic that fails any suite
 * whose runtime require graph reaches it, and DatabaseService imports it.
 */
jest.mock("../../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

import Redis from "../../../../Server/Infrastructure/Redis";
import VMwareVCenterFeedService from "../../../../Server/Services/VMwareVCenterFeedService";
import VMwareVCenterService from "../../../../Server/Services/VMwareVCenterService";
import XcpNgPoolFeedService from "../../../../Server/Services/XcpNgPoolFeedService";
import XcpNgPoolService from "../../../../Server/Services/XcpNgPoolService";
import logger from "../../../../Server/Utils/Logger";
import ProbeReadAgentData, {
  AGENT_VERSION_ATTRIBUTE,
  AgentDataLeftOut,
  LEFT_OUT_NOTICE_EVERY_IN_SECONDS,
  ProbeReadAgentDataBatch,
  ProbeReadKind,
  ProbeReadResource,
  countResourceDatapoints,
  formatCount,
  getAgentDataLeftOutFeedLine,
  isVCenterCollectedByProbe,
  isXcpNgPoolReadByProbe,
  readStringAttribute,
} from "../../../../Server/Utils/Telemetry/ProbeReadAgentData";
import VMwareVCenter from "../../../../Models/DatabaseModels/VMwareVCenter";
import { VMwareVCenterFeedEventType } from "../../../../Models/DatabaseModels/VMwareVCenterFeed";
import XcpNgConnection from "../../../../Models/DatabaseModels/XcpNgConnection";
import XcpNgPool from "../../../../Models/DatabaseModels/XcpNgPool";
import { XcpNgPoolFeedEventType } from "../../../../Models/DatabaseModels/XcpNgPoolFeed";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import VMwareCollectionMethod from "../../../../Types/VMware/VMwareCollectionMethod";
import XcpNgCollectionMethod from "../../../../Types/XcpNg/XcpNgCollectionMethod";
import FeedMarkdown from "../../../../Utils/Markdown/FeedMarkdown";

/*
 * THE AGENT'S DATA FOR WHAT A PROBE READS (#11317): which resource of an
 * agent's batch is left out - the shipped agent's, for an XCP-ng pool a
 * connection took over or a vCenter a probe collects - and how it is
 * counted and said on the feed, at most once a day.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11317000-0000-4000-8000-0000000000aa",
);
const POOL_ID: ObjectID = new ObjectID("11317000-0000-4000-8000-0000000000b1");
const VCENTER_ID: ObjectID = new ObjectID(
  "11317000-0000-4000-8000-0000000000c1",
);
const CONNECTION_ID: ObjectID = new ObjectID(
  "11317000-0000-4000-8000-0000000000d1",
);

const POOL_UUID: string = "b7569d99-30f8-178a-7d94-801de3e29b5b";

function stringAttribute(key: string, value: string): JSONObject {
  return { key: key, value: { stringValue: value } };
}

// A resource block as the XCP-ng Agent sends one: stamped with its version.
function agentPoolBlock(
  options: { agentVersion?: string | null; datapoints?: number } = {},
): JSONObject {
  const attributes: JSONArray = [
    stringAttribute("xcp_ng.pool.id", POOL_UUID.toUpperCase()),
    stringAttribute("xen_orchestra.name", "Paris XO"),
  ];

  if (options.agentVersion !== null) {
    attributes.push(
      stringAttribute(
        AGENT_VERSION_ATTRIBUTE,
        options.agentVersion || "0.165.0",
      ),
    );
  }

  return {
    resource: { attributes: attributes },
    scopeMetrics: [
      {
        metrics: [
          {
            name: "xcp_host_cpu_average",
            gauge: {
              dataPoints: Array.from(
                { length: options.datapoints ?? 3 },
                (_: unknown, index: number): JSONObject => {
                  return { timeUnixNano: String(index), asDouble: 0.5 };
                },
              ),
            },
          },
        ],
      },
    ],
  };
}

function agentVCenterBlock(name: string): JSONObject {
  return {
    resource: {
      attributes: [
        stringAttribute("vmware.vcenter.name", name),
        stringAttribute(AGENT_VERSION_ATTRIBUTE, "0.165.0"),
        stringAttribute("vcenter.vm.name", "web-01"),
      ],
    },
    scopeMetrics: [
      {
        metrics: [
          {
            name: "vcenter.vm.cpu.usage",
            gauge: { dataPoints: [{ timeUnixNano: "1", asInt: "42" }] },
          },
          {
            name: "vcenter.vm.memory.usage",
            sum: { dataPoints: [{ timeUnixNano: "1", asInt: "7" }] },
          },
        ],
      },
    ],
  };
}

function probeReadPool(): XcpNgPool {
  const pool: XcpNgPool = new XcpNgPool(POOL_ID);
  pool.collectionMethod = XcpNgCollectionMethod.Probe;
  pool.xcpNgConnectionId = CONNECTION_ID;
  const connection: XcpNgConnection = new XcpNgConnection(CONNECTION_ID);
  connection.name = "Paris connection";
  pool.xcpNgConnection = connection;
  return pool;
}

/*
 * Valkey, for what noteLeftOut asks of it: counters, a key set once with
 * its expiry, on a clock a test moves.
 */
class FakeLeftOutValkey {
  public nowMs: number = 0;
  private values: Map<string, { value: string; expiresAtMs: number | null }> =
    new Map();

  private live(
    key: string,
  ): { value: string; expiresAtMs: number | null } | null {
    const entry: { value: string; expiresAtMs: number | null } | undefined =
      this.values.get(key);

    if (!entry) {
      return null;
    }

    if (entry.expiresAtMs !== null && entry.expiresAtMs <= this.nowMs) {
      this.values.delete(key);
      return null;
    }

    return entry;
  }

  public async incrby(key: string, by: number): Promise<number> {
    const value: number = Number(this.live(key)?.value || 0) + by;
    this.values.set(key, {
      value: String(value),
      expiresAtMs: this.live(key)?.expiresAtMs ?? null,
    });
    return value;
  }

  public async decrby(key: string, by: number): Promise<number> {
    return await this.incrby(key, -by);
  }

  public async expire(key: string, seconds: number): Promise<number> {
    const entry: { value: string; expiresAtMs: number | null } | null =
      this.live(key);

    if (!entry) {
      return 0;
    }

    entry.expiresAtMs = this.nowMs + seconds * 1000;
    return 1;
  }

  public async set(
    key: string,
    value: string,
    mode: string,
    seconds: number,
    condition: string,
  ): Promise<"OK" | null> {
    expect([mode, condition]).toEqual(["EX", "NX"]);

    if (this.live(key)) {
      return null;
    }

    this.values.set(key, {
      value: value,
      expiresAtMs: this.nowMs + seconds * 1000,
    });
    return "OK";
  }

  public read(key: string): string | null {
    return this.live(key)?.value ?? null;
  }
}

let valkey: FakeLeftOutValkey;
let poolFeed: jest.SpyInstance;
let vcenterFeed: jest.SpyInstance;

beforeEach(() => {
  ProbeReadAgentData.clearLookups();
  valkey = new FakeLeftOutValkey();
  jest.spyOn(Redis, "getClient").mockReturnValue(valkey as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  poolFeed = jest
    .spyOn(XcpNgPoolFeedService, "createXcpNgPoolFeedItem")
    .mockResolvedValue(undefined);
  vcenterFeed = jest
    .spyOn(VMwareVCenterFeedService, "createVMwareVCenterFeedItem")
    .mockResolvedValue(undefined);
  jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("which pool or vCenter is a probe's", () => {
  test("an XCP-ng pool, once a connection's read took it over", () => {
    expect(
      isXcpNgPoolReadByProbe({
        collectionMethod: XcpNgCollectionMethod.Probe,
        xcpNgConnectionId: CONNECTION_ID,
      }),
    ).toBe(true);

    // The agent's: registered by it, or switched back to it.
    expect(
      isXcpNgPoolReadByProbe({
        collectionMethod: XcpNgCollectionMethod.Agent,
        xcpNgConnectionId: CONNECTION_ID,
      }),
    ).toBe(false);
    expect(isXcpNgPoolReadByProbe({ collectionMethod: undefined })).toBe(false);

    // Its connection deleted: only the agent reads it, so its data is kept.
    expect(
      isXcpNgPoolReadByProbe({
        collectionMethod: XcpNgCollectionMethod.Probe,
        xcpNgConnectionId: null,
      }),
    ).toBe(false);
    expect(
      isXcpNgPoolReadByProbe({
        collectionMethod: XcpNgCollectionMethod.Probe,
        xcpNgConnectionId: "  ",
      }),
    ).toBe(false);
  });

  test("a vCenter, once a probe collection succeeded since its account was saved", () => {
    const saved: Date = new Date("2026-11-29T08:00:00.000Z");

    expect(
      isVCenterCollectedByProbe({
        collectionMethod: VMwareCollectionMethod.Probe,
        vcenterCredentialsUpdatedAt: saved,
        lastSuccessfulCollectionAt: new Date("2026-11-29T08:01:00.000Z"),
      }),
    ).toBe(true);
    expect(
      isVCenterCollectedByProbe({
        collectionMethod: VMwareCollectionMethod.Probe,
        lastSuccessfulCollectionAt: "2026-11-29T08:01:00.000Z",
      }),
    ).toBe(true);

    // Switched, but nothing collected since: the agent's data is kept.
    expect(
      isVCenterCollectedByProbe({
        collectionMethod: VMwareCollectionMethod.Probe,
        vcenterCredentialsUpdatedAt: saved,
      }),
    ).toBe(false);
    expect(
      isVCenterCollectedByProbe({
        collectionMethod: VMwareCollectionMethod.Probe,
        vcenterCredentialsUpdatedAt: saved,
        lastSuccessfulCollectionAt: new Date("2026-11-28T20:00:00.000Z"),
      }),
    ).toBe(false);

    // The agent's, whatever a probe once collected.
    expect(
      isVCenterCollectedByProbe({
        collectionMethod: VMwareCollectionMethod.Agent,
        lastSuccessfulCollectionAt: new Date("2026-11-29T08:01:00.000Z"),
      }),
    ).toBe(false);
    expect(
      isVCenterCollectedByProbe({
        collectionMethod: VMwareCollectionMethod.Probe,
        lastSuccessfulCollectionAt: "not a date",
      }),
    ).toBe(false);
  });
});

describe("ProbeReadAgentData.findProbeReadResourceOf", () => {
  test("leaves a block alone that is not the shipped agent's, without a lookup", async () => {
    const findPool: jest.SpyInstance = jest.spyOn(
      XcpNgPoolService,
      "findOneBy",
    );

    expect(
      await ProbeReadAgentData.findProbeReadResourceOf({
        projectId: PROJECT_ID,
        attributes: (
          agentPoolBlock({ agentVersion: null })["resource"] as JSONObject
        )["attributes"] as JSONArray,
      }),
    ).toBeNull();
    expect(findPool).not.toHaveBeenCalled();
  });

  test("names the pool a connection reads, found by its UUID as the ingest finds it, case aside", async () => {
    const findPool: jest.SpyInstance = jest
      .spyOn(XcpNgPoolService, "findOneBy")
      .mockResolvedValue(probeReadPool() as never);

    const found: ProbeReadResource | null =
      await ProbeReadAgentData.findProbeReadResourceOf({
        projectId: PROJECT_ID,
        attributes: (agentPoolBlock()["resource"] as JSONObject)[
          "attributes"
        ] as JSONArray,
      });

    expect(found).toEqual({
      kind: ProbeReadKind.XcpNgPool,
      projectId: PROJECT_ID,
      resourceId: POOL_ID,
      connectionName: "Paris connection",
    });

    const call: {
      query: Record<string, unknown>;
      props: { isRoot?: boolean };
    } = findPool.mock.calls[0]![0] as never;

    expect(call.query["projectId"]).toBe(PROJECT_ID);
    expect(JSON.stringify(call.query["poolIdentifier"])).toContain(POOL_UUID);
    expect(call.props.isRoot).toBe(true);
  });

  test("keeps the agent's data for a pool the agent reads, or one not registered yet", async () => {
    const agentPool: XcpNgPool = new XcpNgPool(POOL_ID);
    agentPool.collectionMethod = XcpNgCollectionMethod.Agent;

    for (const answer of [agentPool, null]) {
      ProbeReadAgentData.clearLookups();
      jest
        .spyOn(XcpNgPoolService, "findOneBy")
        .mockResolvedValue(answer as never);

      expect(
        await ProbeReadAgentData.findProbeReadResourceOf({
          projectId: PROJECT_ID,
          attributes: (agentPoolBlock()["resource"] as JSONObject)[
            "attributes"
          ] as JSONArray,
        }),
      ).toBeNull();
    }
  });

  test("asks once a minute per pool, not once per batch", async () => {
    const findPool: jest.SpyInstance = jest
      .spyOn(XcpNgPoolService, "findOneBy")
      .mockResolvedValue(probeReadPool() as never);
    const attributes: JSONArray = (agentPoolBlock()["resource"] as JSONObject)[
      "attributes"
    ] as JSONArray;

    for (let batch: number = 0; batch < 5; batch++) {
      await ProbeReadAgentData.findProbeReadResourceOf({
        projectId: PROJECT_ID,
        attributes: attributes,
      });
    }

    expect(findPool).toHaveBeenCalledTimes(1);
  });

  test("keeps the agent's data when the pool cannot be read, and says why", async () => {
    jest
      .spyOn(XcpNgPoolService, "findOneBy")
      .mockRejectedValue(new Error("the database is away"));

    expect(
      await ProbeReadAgentData.findProbeReadResourceOf({
        projectId: PROJECT_ID,
        attributes: (agentPoolBlock()["resource"] as JSONObject)[
          "attributes"
        ] as JSONArray,
      }),
    ).toBeNull();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("the agent's data for it is kept"),
      { projectId: PROJECT_ID.toString() },
    );
  });

  test("names a vCenter a probe collects, by its name as the ingest finds it", async () => {
    const vcenter: VMwareVCenter = new VMwareVCenter(VCENTER_ID);
    vcenter.collectionMethod = VMwareCollectionMethod.Probe;
    vcenter.vcenterCredentialsUpdatedAt = new Date("2026-11-29T08:00:00.000Z");
    vcenter.lastSuccessfulCollectionAt = new Date("2026-11-29T08:01:00.000Z");

    const findVCenter: jest.SpyInstance = jest
      .spyOn(VMwareVCenterService, "findOneBy")
      .mockResolvedValue(vcenter as never);

    const found: ProbeReadResource | null =
      await ProbeReadAgentData.findProbeReadResourceOf({
        projectId: PROJECT_ID,
        attributes: (
          agentVCenterBlock("Paris vCenter")["resource"] as JSONObject
        )["attributes"] as JSONArray,
      });

    expect(found).toEqual({
      kind: ProbeReadKind.VMwareVCenter,
      projectId: PROJECT_ID,
      resourceId: VCENTER_ID,
      connectionName: "",
    });
    // Case aside, as findOrCreateByName matches it.
    expect(
      JSON.stringify(
        (findVCenter.mock.calls[0]![0] as { query: JSONObject }).query["name"],
      ),
    ).toContain("paris vcenter");
  });

  test("keeps a vCenter's agent data until the probe's first collection since the switch", async () => {
    const vcenter: VMwareVCenter = new VMwareVCenter(VCENTER_ID);
    vcenter.collectionMethod = VMwareCollectionMethod.Probe;
    vcenter.vcenterCredentialsUpdatedAt = new Date("2026-11-29T08:00:00.000Z");

    jest
      .spyOn(VMwareVCenterService, "findOneBy")
      .mockResolvedValue(vcenter as never);

    expect(
      await ProbeReadAgentData.findProbeReadResourceOf({
        projectId: PROJECT_ID,
        attributes: (
          agentVCenterBlock("Paris vCenter")["resource"] as JSONObject
        )["attributes"] as JSONArray,
      }),
    ).toBeNull();
  });
});

describe("what a batch leaves out, and what the feed says of it", () => {
  function leftOutOf(datapoints: number): AgentDataLeftOut {
    return {
      resource: {
        kind: ProbeReadKind.XcpNgPool,
        projectId: PROJECT_ID,
        resourceId: POOL_ID,
        connectionName: "Paris connection",
      },
      datapoints: datapoints,
      agentVersion: "0.165.0",
      xenOrchestraName: "Paris XO",
    };
  }

  test("tallies each pool's blocks, and leaves the rest of the batch alone", async () => {
    jest
      .spyOn(XcpNgPoolService, "findOneBy")
      .mockResolvedValue(probeReadPool() as never);

    const batch: ProbeReadAgentDataBatch = new ProbeReadAgentDataBatch(
      PROJECT_ID,
    );

    expect(await batch.leavesOut(agentPoolBlock({ datapoints: 3 }))).toBe(true);
    expect(await batch.leavesOut(agentPoolBlock({ datapoints: 4 }))).toBe(true);
    // The probe's own read of the pool: no agent version on it.
    expect(await batch.leavesOut(agentPoolBlock({ agentVersion: null }))).toBe(
      false,
    );
    // Something else altogether.
    expect(
      await batch.leavesOut({
        resource: { attributes: [stringAttribute("host.name", "web-01")] },
        scopeMetrics: [],
      }),
    ).toBe(false);

    expect(batch.getLeftOut()).toEqual([
      {
        resource: {
          kind: ProbeReadKind.XcpNgPool,
          projectId: PROJECT_ID,
          resourceId: POOL_ID,
          connectionName: "Paris connection",
        },
        datapoints: 7,
        agentVersion: "0.165.0",
        xenOrchestraName: "Paris XO",
      },
    ]);

    await batch.flush();

    expect(poolFeed).toHaveBeenCalledTimes(1);
    expect(batch.getLeftOut()).toEqual([]);
  });

  test("says so once a day, with all it left out since the line before", async () => {
    await ProbeReadAgentData.noteLeftOut(leftOutOf(120));

    expect(poolFeed).toHaveBeenCalledTimes(1);
    expect(poolFeed.mock.calls[0]![0]).toMatchObject({
      xcpNgPoolId: POOL_ID,
      projectId: PROJECT_ID,
      xcpNgPoolFeedEventType: XcpNgPoolFeedEventType.XcpNgPoolUpdated,
    });
    expect(
      (poolFeed.mock.calls[0]![0] as { feedInfoInMarkdown: string })
        .feedInfoInMarkdown,
    ).toContain("Left out of its latest data: 120 datapoints");

    // The rest of the day: counted, not said.
    valkey.nowMs += 60 * 60 * 1000;
    await ProbeReadAgentData.noteLeftOut(leftOutOf(1000));
    valkey.nowMs += 60 * 60 * 1000;
    await ProbeReadAgentData.noteLeftOut(leftOutOf(2000));

    expect(poolFeed).toHaveBeenCalledTimes(1);

    // A day after the line: said again, with all it counted since.
    valkey.nowMs += LEFT_OUT_NOTICE_EVERY_IN_SECONDS * 1000;
    await ProbeReadAgentData.noteLeftOut(leftOutOf(5));

    expect(poolFeed).toHaveBeenCalledTimes(2);
    expect(
      (poolFeed.mock.calls[1]![0] as { feedInfoInMarkdown: string })
        .feedInfoInMarkdown,
    ).toContain("Left out since this feed last said so: 3,005 datapoints");

    // And counting starts over from that line.
    expect(
      valkey.read(
        `probe-read-agent-data:xcp-ng-pool:${POOL_ID.toString()}:left-out`,
      ),
    ).toBe("0");
  });

  test("a vCenter's line is the vCenter's, on its feed", async () => {
    await ProbeReadAgentData.noteLeftOut({
      resource: {
        kind: ProbeReadKind.VMwareVCenter,
        projectId: PROJECT_ID,
        resourceId: VCENTER_ID,
        connectionName: "",
      },
      datapoints: 1,
      agentVersion: "0.165.0",
      xenOrchestraName: null,
    });

    expect(poolFeed).not.toHaveBeenCalled();
    expect(vcenterFeed).toHaveBeenCalledTimes(1);
    expect(vcenterFeed.mock.calls[0]![0]).toMatchObject({
      vmwareVCenterId: VCENTER_ID,
      projectId: PROJECT_ID,
      vmwareVCenterFeedEventType:
        VMwareVCenterFeedEventType.VMwareVCenterUpdated,
    });
    expect(
      (vcenterFeed.mock.calls[0]![0] as { feedInfoInMarkdown: string })
        .feedInfoInMarkdown,
    ).toContain("Left out of its latest data: 1 datapoint, from VMware agent");
  });

  test("with Valkey out of reach, counts and says nothing, and never throws", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await ProbeReadAgentData.noteLeftOut(leftOutOf(10));

    expect(poolFeed).not.toHaveBeenCalled();
  });

  test("a feed that cannot be written costs the batch nothing", async () => {
    poolFeed.mockRejectedValue(new Error("the feed is away"));

    await expect(
      ProbeReadAgentData.noteLeftOut(leftOutOf(10)),
    ).resolves.toBeUndefined();
    expect(logger.warn).toHaveBeenCalled();
  });

  test("a batch that left nothing out says nothing", async () => {
    await ProbeReadAgentData.noteLeftOut(leftOutOf(0));

    expect(poolFeed).not.toHaveBeenCalled();
  });
});

describe("the feed's words", () => {
  test("an XCP-ng pool's: the agent, the connection reading the pool, how much, and how to stop it", () => {
    const line: ReturnType<typeof getAgentDataLeftOutFeedLine> =
      getAgentDataLeftOutFeedLine({
        kind: ProbeReadKind.XcpNgPool,
        connectionName: "Paris connection",
        agentVersion: "0.165.0",
        xenOrchestraName: "Paris XO",
        leftOutDatapoints: 1234567,
        isSinceLastLine: true,
      });

    expect(line.feedInfo.toString()).toBe(
      "🔌 The XCP-ng Agent still sends this pool's data, and OneUptime leaves it out: a probe reads the pool through `Paris connection`, so every series would arrive twice. Left out since this feed last said so: 1,234,567 datapoints, from XCP-ng Agent `0.165.0`, reading Xen Orchestra `Paris XO`.",
    );
    expect(line.moreInformation.toString()).toContain(
      "choose Use the XCP-ng Agent under Data Collection on the pool's Settings",
    );
    expect(line.moreInformation.toString()).toContain(
      "at most once a day while the agent's data keeps coming",
    );
  });

  test("leaves out the Xen Orchestra an agent does not name, and says one datapoint", () => {
    expect(
      getAgentDataLeftOutFeedLine({
        kind: ProbeReadKind.XcpNgPool,
        connectionName: "Paris connection",
        agentVersion: "0.165.0",
        xenOrchestraName: null,
        leftOutDatapoints: 1,
        isSinceLastLine: false,
      }).feedInfo.toString(),
    ).toContain(
      "Left out of its latest data: 1 datapoint, from XCP-ng Agent `0.165.0`.",
    );
  });

  test("writes a name with Markdown in it as the text it is: in a code span, never a link or emphasis", () => {
    const text: string = getAgentDataLeftOutFeedLine({
      kind: ProbeReadKind.XcpNgPool,
      connectionName: "a `b` [c](d)",
      agentVersion: "0.165.0",
      xenOrchestraName: "x*y*",
      leftOutDatapoints: 2,
      isSinceLastLine: false,
    }).feedInfo.toString();

    expect(text).toContain(FeedMarkdown.code("a `b` [c](d)").toString());
    expect(text).toContain(FeedMarkdown.code("x*y*").toString());
  });

  test("a vCenter's", () => {
    const line: ReturnType<typeof getAgentDataLeftOutFeedLine> =
      getAgentDataLeftOutFeedLine({
        kind: ProbeReadKind.VMwareVCenter,
        connectionName: "",
        agentVersion: "0.165.0",
        xenOrchestraName: null,
        leftOutDatapoints: 42,
        isSinceLastLine: false,
      });

    expect(line.feedInfo.toString()).toBe(
      "🔌 The VMware agent still sends this vCenter's data, and OneUptime leaves it out: a probe collects this vCenter, so every series would arrive twice. Left out of its latest data: 42 datapoints, from VMware agent `0.165.0`.",
    );
    expect(line.moreInformation.toString()).toContain(
      "choose Use the VMware Agent under Data Collection on the vCenter's Settings",
    );
  });
});

describe("the pieces", () => {
  test("a resource's string attribute, trimmed, or null", () => {
    const attributes: JSONArray = [
      stringAttribute("a", "  one  "),
      stringAttribute("b", "   "),
      { key: "c", value: { intValue: 3 } },
      null as never,
    ];

    expect(readStringAttribute(attributes, "a")).toBe("one");
    expect(readStringAttribute(attributes, "b")).toBeNull();
    expect(readStringAttribute(attributes, "c")).toBeNull();
    expect(readStringAttribute(attributes, "d")).toBeNull();
  });

  test("every datapoint of a resource, of whichever kind", () => {
    expect(countResourceDatapoints(agentPoolBlock({ datapoints: 5 }))).toBe(5);
    expect(countResourceDatapoints(agentVCenterBlock("v"))).toBe(2);
    expect(countResourceDatapoints({ scopeMetrics: "nothing" })).toBe(0);
  });

  test("a count in the feed's English", () => {
    expect(formatCount(0)).toBe("0");
    expect(formatCount(1234)).toBe("1,234");
    expect(formatCount(-5)).toBe("0");
  });
});
