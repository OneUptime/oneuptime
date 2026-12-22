import { JSONObject } from "../../../Types/JSON";
import {
  NetworkTopologyEdge,
  NetworkTopologyEdgeEndpoint,
  getKnownSpeedInMbps,
} from "../../../Types/Monitor/SnmpMonitor/NetworkTopology";
import NetworkTopologyUtil, {
  TopologyBuildResult,
  TopologyDeviceInput,
  TopologyEndpointInput,
  TopologyInterfaceInput,
} from "../../../Utils/Monitor/NetworkTopologyUtil";
import { describe, expect, test } from "@jest/globals";

/*
 * THE SPEED EACH END OF A LINK NEGOTIATED (OneUptime issue #13659).
 *
 * A port that came up at 100 Mbps where 1 Gbps was expected is the classic
 * cabling or negotiation fault, and the interface row has always known it
 * (NetworkInterface.speedInMbps, from ifHighSpeed or ifSpeed). These pin that
 * every link the map draws carries it to both of its ends - however the link
 * was found - that merging two reports of one end keeps the first speed known,
 * and that a speed nobody knows (0, a negative, NaN, NULL) reaches no end.
 */

const NOW: Date = new Date("2026-12-10T12:00:00Z");
const FRESH: Date = new Date("2026-12-10T11:55:00Z");

function device(
  id: string,
  extra: Partial<TopologyDeviceInput> = {},
): TopologyDeviceInput {
  return { id, name: id, sysName: id, lastSeenAt: FRESH, ...extra };
}

function port(
  networkDeviceId: string,
  interfaceIndex: number,
  name: string,
  speedInMbps: number | null | undefined,
): TopologyInterfaceInput {
  return {
    networkDeviceId,
    interfaceIndex,
    name,
    isOperationallyUp: true,
    speedInMbps,
  };
}

function edgeBetween(
  result: TopologyBuildResult,
  a: string,
  b: string,
): NetworkTopologyEdge {
  const edge: NetworkTopologyEdge | undefined = result.edges.find(
    (candidate: NetworkTopologyEdge) => {
      return (
        (candidate.fromNodeId === a && candidate.toNodeId === b) ||
        (candidate.fromNodeId === b && candidate.toNodeId === a)
      );
    },
  );
  expect(edge).toBeDefined();
  return edge!;
}

// The end of `edge` at `nodeId`, whichever way round the edge is stored.
function endAt(
  edge: NetworkTopologyEdge,
  nodeId: string,
): NetworkTopologyEdgeEndpoint | undefined {
  return edge.fromNodeId === nodeId ? edge.fromInterface : edge.toInterface;
}

describe("getKnownSpeedInMbps", () => {
  test.each([[10], [100], [1000], [2500], [400000], [0.064]])(
    "keeps %p Mbps as it is",
    (speed: number) => {
      expect(getKnownSpeedInMbps(speed)).toBe(speed);
    },
  );

  test.each([[0], [-1], [-1000], [NaN], [Infinity], [-Infinity]])(
    "reads %p as no speed at all",
    (speed: number) => {
      expect(getKnownSpeedInMbps(speed)).toBeUndefined();
    },
  );

  test("reads the NULL of a row with none, and a missing value, as no speed", () => {
    expect(getKnownSpeedInMbps(null)).toBeUndefined();
    expect(getKnownSpeedInMbps(undefined)).toBeUndefined();
  });
});

describe("a link's speed reaches both of its ends", () => {
  test("an LLDP link carries each end's own negotiated speed", () => {
    const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
      [
        device("access", {
          lldpNeighbors: [
            {
              localInterfaceIndex: 1,
              remoteSysName: "core",
              remotePortId: "Gi1/0/24",
            },
          ],
        }),
        device("core"),
      ],
      NOW,
      [port("access", 1, "Gi0/1", 100), port("core", 24, "Gi1/0/24", 1000)],
    );

    const edge: NetworkTopologyEdge = edgeBetween(result, "access", "core");
    expect(edge.protocols).toEqual(["lldp"]);
    expect(endAt(edge, "access")?.speedInMbps).toBe(100);
    expect(endAt(edge, "core")?.speedInMbps).toBe(1000);
  });

  test("a CDP link does the same", () => {
    const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
      [
        device("dist", {
          cdpNeighbors: [
            {
              localInterfaceIndex: 2,
              remoteDeviceId: "core",
              remotePortId: "Te1/1/1",
            },
          ],
        }),
        device("core"),
      ],
      NOW,
      [port("dist", 2, "Te1/0/2", 10000), port("core", 7, "Te1/1/1", 25000)],
    );

    const edge: NetworkTopologyEdge = edgeBetween(result, "dist", "core");
    expect(edge.protocols).toEqual(["cdp"]);
    expect(endAt(edge, "dist")?.speedInMbps).toBe(10000);
    expect(endAt(edge, "core")?.speedInMbps).toBe(25000);
  });

  test("one cable reported from both ends by both protocols is one edge, with both speeds", () => {
    const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
      [
        device("access", {
          lldpNeighbors: [
            {
              localInterfaceIndex: 1,
              remoteSysName: "core",
              remotePortId: "Gi1/0/24",
            },
          ],
        }),
        device("core", {
          cdpNeighbors: [
            {
              localInterfaceIndex: 24,
              remoteDeviceId: "access",
              remotePortId: "Gi0/1",
            },
          ],
        }),
      ],
      NOW,
      [port("access", 1, "Gi0/1", 1000), port("core", 24, "Gi1/0/24", 1000)],
    );

    expect(result.edges).toHaveLength(1);
    const edge: NetworkTopologyEdge = result.edges[0]!;
    expect(edge.protocols).toEqual(["lldp", "cdp"]);
    expect(endAt(edge, "access")?.speedInMbps).toBe(1000);
    expect(endAt(edge, "core")?.speedInMbps).toBe(1000);
  });

  test("an unmanaged peer's end has no row, so only the walked end has a speed", () => {
    const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
      [
        device("access", {
          lldpNeighbors: [
            {
              localInterfaceIndex: 4,
              remoteSysName: "lobby-ap",
              remotePortId: "eth0",
            },
          ],
        }),
      ],
      NOW,
      [port("access", 4, "Gi1/0/4", 100)],
    );

    const edge: NetworkTopologyEdge = edgeBetween(
      result,
      "access",
      "unmanaged:lobby-ap",
    );
    expect(endAt(edge, "access")?.speedInMbps).toBe(100);
    expect(endAt(edge, "unmanaged:lobby-ap")).toBeUndefined();
  });

  test("an endpoint a switch learned hangs off a port whose speed the switch end carries", () => {
    const camera: TopologyEndpointInput = {
      id: "cam-1",
      macAddress: "aa:bb:cc:00:00:01",
      attachedNetworkDeviceId: "access",
      attachedInterfaceIndex: 7,
      lastSeenAt: FRESH,
    };

    const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
      [device("access")],
      NOW,
      [port("access", 7, "Gi1/0/7", 100)],
      [camera],
    );

    const edge: NetworkTopologyEdge = edgeBetween(
      result,
      "access",
      "endpoint:cam-1",
    );
    expect(edge.protocols).toEqual(["fdb"]);
    expect(endAt(edge, "access")?.speedInMbps).toBe(100);
    expect(endAt(edge, "endpoint:cam-1")).toBeUndefined();
  });

  test("a managed device a forwarding table placed carries the speed of the port it was learned on", () => {
    const tillRow: TopologyEndpointInput = {
      id: "row-till",
      macAddress: "aa:bb:cc:00:00:02",
      ipAddress: "10.0.0.5",
      attachedNetworkDeviceId: "access",
      attachedInterfaceIndex: 9,
      lastSeenAt: FRESH,
    };

    const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
      [
        device("access", { deviceRole: "switch" }),
        device("till", { hostname: "10.0.0.5" }),
      ],
      NOW,
      [port("access", 9, "Gi1/0/9", 1000)],
      [tillRow],
    );

    expect(result.adoptedEndpointCount).toBe(1);
    const edge: NetworkTopologyEdge = edgeBetween(result, "access", "till");
    expect(edge.protocols).toEqual(["fdb"]);
    expect(endAt(edge, "access")?.speedInMbps).toBe(1000);
    expect(endAt(edge, "till")).toBeUndefined();
  });

  test("a link a network controller reports finds the speed of each port it names", () => {
    const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
      [
        device("sw", {
          controllerLinks: [
            {
              port: "Port 49",
              peerDeviceId: "core",
              peerPort: "Port 1",
              protocols: ["lldp"],
            },
          ],
          controllerProvider: "meraki",
        }),
        device("core"),
      ],
      NOW,
      [port("sw", 49, "port49", 10000), port("core", 1, "1", 1000)],
    );

    const edge: NetworkTopologyEdge = edgeBetween(result, "sw", "core");
    expect(edge.reportedBy).toBe("meraki");
    expect(endAt(edge, "sw")?.speedInMbps).toBe(10000);
    expect(endAt(edge, "core")?.speedInMbps).toBe(1000);
  });

  test("a hand-drawn link a forwarding table confirms takes the measured port's speed", () => {
    const tillRow: TopologyEndpointInput = {
      id: "row-till",
      macAddress: "aa:bb:cc:00:00:02",
      ipAddress: "10.0.0.5",
      attachedNetworkDeviceId: "access",
      attachedInterfaceIndex: 9,
      lastSeenAt: FRESH,
    };

    const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
      [
        device("access", { deviceRole: "switch" }),
        device("till", { hostname: "10.0.0.5" }),
      ],
      NOW,
      [port("access", 9, "Gi1/0/9", 100)],
      [tillRow],
      [{ fromDeviceId: "till", toDeviceId: "access", toPortName: "port 9" }],
    );

    expect(result.edges).toHaveLength(1);
    const edge: NetworkTopologyEdge = edgeBetween(result, "access", "till");
    expect(edge.protocols).toEqual(["manual", "fdb"]);
    expect(endAt(edge, "access")?.speedInMbps).toBe(100);
  });

  test("an LLDP link a forwarding table also reports keeps the port's speed", () => {
    const tillRow: TopologyEndpointInput = {
      id: "row-till",
      macAddress: "aa:bb:cc:00:00:02",
      ipAddress: "10.0.0.5",
      attachedNetworkDeviceId: "access",
      attachedInterfaceIndex: 9,
      lastSeenAt: FRESH,
    };

    const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
      [
        device("access", {
          deviceRole: "switch",
          lldpNeighbors: [{ localInterfaceIndex: 9, remoteSysName: "till" }],
        }),
        device("till", { hostname: "10.0.0.5" }),
      ],
      NOW,
      [port("access", 9, "Gi1/0/9", 1000)],
      [tillRow],
    );

    const edge: NetworkTopologyEdge = edgeBetween(result, "access", "till");
    expect(edge.protocols).toEqual(["lldp", "fdb"]);
    expect(endAt(edge, "access")?.speedInMbps).toBe(1000);
  });
});

/*
 * Two reports of one end that name different interface rows: a far end's
 * LLDP cache still naming the port the cable was in before a re-patch, or an
 * ifIndex renumbered by a reboot before the next walk. The merge keeps each
 * field from the first report that knew it, as it does for every other field.
 */
describe("merging two reports of one end", () => {
  // access says it reaches core's Gi1/0/2; core says its own end is index 3.
  const reports: Array<TopologyDeviceInput> = [
    device("access", {
      lldpNeighbors: [
        {
          localInterfaceIndex: 1,
          remoteSysName: "core",
          remotePortId: "Gi1/0/2",
        },
      ],
    }),
    device("core", {
      cdpNeighbors: [
        {
          localInterfaceIndex: 3,
          remoteDeviceId: "access",
          remotePortId: "Gi0/1",
        },
      ],
    }),
  ];

  test("the first report that knows a speed keeps it", () => {
    const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
      reports,
      NOW,
      [
        port("access", 1, "Gi0/1", 1000),
        port("core", 2, "Gi1/0/2", 1000),
        port("core", 3, "Gi1/0/3", 100),
      ],
    );

    expect(result.edges).toHaveLength(1);
    const coreEnd: NetworkTopologyEdgeEndpoint | undefined = endAt(
      result.edges[0]!,
      "core",
    );
    expect(coreEnd?.interfaceIndex).toBe(2);
    expect(coreEnd?.speedInMbps).toBe(1000);
  });

  test.each([
    ["the known one first", [reports[0]!, reports[1]!]],
    ["the unknown one first", [reports[1]!, reports[0]!]],
  ])(
    "a report with no speed never takes the place of one with a speed, %s",
    (_order: string, devices: Array<TopologyDeviceInput>) => {
      const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
        devices,
        NOW,
        [
          port("access", 1, "Gi0/1", 1000),
          port("core", 2, "Gi1/0/2", 1000),
          // The agent reports 0 for the port core names as its own.
          port("core", 3, "Gi1/0/3", 0),
        ],
      );

      expect(result.edges).toHaveLength(1);
      expect(endAt(result.edges[0]!, "core")?.speedInMbps).toBe(1000);
      expect(endAt(result.edges[0]!, "access")?.speedInMbps).toBe(1000);
    },
  );
});

describe("a speed nobody knows", () => {
  test.each([
    ["0", 0],
    ["a negative", -100],
    ["NaN", NaN],
    ["NULL", null],
    ["missing", undefined],
  ])(
    "a row whose speed is %s gives its end none, and the rest of the end as before",
    (_what: string, speed: number | null | undefined) => {
      const result: TopologyBuildResult = NetworkTopologyUtil.buildTopology(
        [
          device("access", {
            lldpNeighbors: [
              {
                localInterfaceIndex: 1,
                remoteSysName: "core",
                remotePortId: "Gi1/0/24",
              },
            ],
          }),
          device("core"),
        ],
        NOW,
        [
          {
            networkDeviceId: "access",
            interfaceIndex: 1,
            name: "Gi0/1",
            isOperationallyUp: true,
            utilizationPercent: 4,
            speedInMbps: speed,
          },
          port("core", 24, "Gi1/0/24", speed),
        ],
      );

      const edge: NetworkTopologyEdge = edgeBetween(result, "access", "core");
      expect(endAt(edge, "access")).toMatchObject({
        interfaceIndex: 1,
        interfaceName: "Gi0/1",
        isOperationallyUp: true,
        utilizationPercent: 4,
      });
      expect(endAt(edge, "access")?.speedInMbps).toBeUndefined();
      expect(endAt(edge, "core")?.speedInMbps).toBeUndefined();

      // Nothing on the wire either: not a 0, not a null.
      const wire: JSONObject = JSON.parse(JSON.stringify(edge)) as JSONObject;
      expect(wire["fromInterface"]).not.toHaveProperty("speedInMbps");
      expect(wire["toInterface"]).not.toHaveProperty("speedInMbps");
    },
  );
});
