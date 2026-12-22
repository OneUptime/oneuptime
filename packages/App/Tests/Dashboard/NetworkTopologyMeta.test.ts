import { describe, expect, test } from "@jest/globals";
import {
  NetworkTopologyEdge,
  NetworkTopologyEdgeEndpoint,
  NetworkTopologyNode,
  NetworkTopologyNodePlacementDiagnostics,
} from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";
import {
  LINK_SATURATION_THRESHOLD_PERCENT,
  LINK_STATE_COLORS,
  TOPOLOGY_LEGEND,
  TopologyLegendEntry,
  accessibleLabelForEdge,
  accessibleLabelForNode,
  buildTopologyLegend,
  describeEndpoint,
  edgeKeyForEdge,
  edgeStrokeWidthForEdge,
  formatLinkSpeed,
  formatMbps,
  formatUtilization,
  isolationReasonForNode,
  linkSourceLabelsForEdge,
  linkSpeedInMbps,
  linkStateForEdge,
  maxUtilizationForEdge,
  nodeMatchesSearch,
} from "../../FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyMeta";

/*
 * Complements TopologyLayout.test.ts, which already pins the headline
 * link-state precedence (down beats saturated beats healthy, unknown
 * without data), the 80%-either-end saturation trigger, the 1.5px default /
 * 5px max stroke, and case-insensitive search across name/sysName/vendor.
 * This file covers the rest of the surface: max-utilization selection,
 * classification edge cases, clamping, edge keys, search trimming, and the
 * tooltip formatting helpers, a port's negotiated speed among them.
 */

const baseEdge: NetworkTopologyEdge = {
  fromNodeId: "a",
  toNodeId: "b",
};

function edgeWith(
  fromInterface?: NetworkTopologyEdgeEndpoint,
  toInterface?: NetworkTopologyEdgeEndpoint,
): NetworkTopologyEdge {
  return { ...baseEdge, fromInterface, toInterface };
}

describe("maxUtilizationForEdge", () => {
  test("returns the busier of the two ends", () => {
    expect(
      maxUtilizationForEdge(
        edgeWith({ utilizationPercent: 30 }, { utilizationPercent: 70 }),
      ),
    ).toBe(70);
  });

  test("works when only the to-end reports utilization", () => {
    expect(
      maxUtilizationForEdge(edgeWith(undefined, { utilizationPercent: 55 })),
    ).toBe(55);
  });

  test("treats 0% as real data, not as missing", () => {
    expect(maxUtilizationForEdge(edgeWith({ utilizationPercent: 0 }))).toBe(0);
  });

  test("ignores an end without utilization instead of clobbering the max", () => {
    expect(
      maxUtilizationForEdge(
        edgeWith({ utilizationPercent: 45 }, { isOperationallyUp: true }),
      ),
    ).toBe(45);
  });

  test("is undefined when endpoints exist but neither reports utilization", () => {
    expect(
      maxUtilizationForEdge(
        edgeWith({ isOperationallyUp: true }, { isOperationallyUp: true }),
      ),
    ).toBeUndefined();
  });
});

describe("why a device that reports no neighbours floats", () => {
  const reasonFor: (
    placement: NetworkTopologyNodePlacementDiagnostics,
  ) => string | undefined = (
    placement: NetworkTopologyNodePlacementDiagnostics,
  ): string | undefined => {
    return isolationReasonForNode(
      {
        id: "kds",
        name: "wb-0660-kds01",
        isManaged: true,
        kind: "device",
        status: "up",
        diagnostics: {
          isNeighborDiscoveryEnabled: true,
          reportedNeighborCount: 0,
          unmatchedNeighborIdentifiers: [],
          placement,
        },
      },
      false,
    );
  };

  const ping: NetworkTopologyNodePlacementDiagnostics = {
    hasMacAddress: false,
    hasAddressKey: true,
    siteEndpointCollectorCount: 0,
    siteControllerDeviceCount: 0,
  };

  test("nothing to recognise it by comes first: nothing else could help", () => {
    const reason: string | undefined = reasonFor({
      ...ping,
      hasAddressKey: false,
      siteEndpointCollectorCount: 3,
      siteControllerDeviceCount: 3,
    });

    expect(reason).toContain("it has no MAC address");
    expect(reason).toContain("Set its MAC address");
    expect(reason).not.toContain("Meraki");
  });

  test("a site Meraki describes says Meraki has not listed it, by what it looked for", () => {
    const byAddress: string | undefined = reasonFor({
      ...ping,
      siteControllerDeviceCount: 3,
    });

    expect(byAddress).toContain(
      "lists no client with this device's IP address",
    );
    expect(byAddress).toContain("every two hours");
    expect(byAddress).toContain("same site as this device");
    expect(
      reasonFor({
        ...ping,
        hasMacAddress: true,
        siteControllerDeviceCount: 3,
      }),
    ).toContain("lists no client with this device's MAC address");
  });

  test("a Meraki answer wins over collectors: it is what would have placed the device", () => {
    expect(
      reasonFor({
        ...ping,
        siteControllerDeviceCount: 1,
        siteEndpointCollectorCount: 5,
      }),
    ).toContain("Meraki describes devices at this site");
  });

  test("nothing at the site reports anything: both ways to fix that", () => {
    const reason: string | undefined = reasonFor(ping);

    expect(reason).toContain("Nothing at this site reports");
    expect(reason).toContain("Collect Connected Endpoints");
    expect(reason).toContain("Meraki organization");
  });

  test("the site reports, but nothing has said which MAC is this device's", () => {
    const reason: string | undefined = reasonFor({
      ...ping,
      siteEndpointCollectorCount: 2,
    });

    expect(reason).toContain("which MAC address is this device's");
    expect(reason).toContain("router");
  });

  test("its MAC is known, and no table at the site has it", () => {
    expect(
      reasonFor({
        ...ping,
        hasMacAddress: true,
        siteEndpointCollectorCount: 2,
      }),
    ).toContain(
      "no device at this site that collects endpoints has learned it",
    );
  });

  test("a device with links needs none of it", () => {
    expect(
      isolationReasonForNode(
        {
          id: "kds",
          name: "x",
          isManaged: true,
          kind: "device",
          status: "up",
          diagnostics: {
            reportedNeighborCount: 0,
            unmatchedNeighborIdentifiers: [],
            placement: ping,
          },
        },
        true,
      ),
    ).toBeUndefined();
  });
});

describe("what reported a link", () => {
  const edgeOf: (
    change: Partial<NetworkTopologyEdge>,
  ) => NetworkTopologyEdge = (
    change: Partial<NetworkTopologyEdge>,
  ): NetworkTopologyEdge => {
    return { fromNodeId: "a", toNodeId: "b", ...change };
  };

  test("the protocols, as they always read", () => {
    expect(
      linkSourceLabelsForEdge(edgeOf({ protocols: ["lldp", "cdp"] })),
    ).toEqual(["LLDP", "CDP"]);
    expect(linkSourceLabelsForEdge(edgeOf({ protocols: ["fdb"] }))).toEqual([
      "FDB",
    ]);
    expect(linkSourceLabelsForEdge(edgeOf({}))).toEqual([]);
  });

  test("a neighbour Meraki reported is that neighbour, by way of Meraki", () => {
    expect(
      linkSourceLabelsForEdge(
        edgeOf({ protocols: ["lldp"], reportedBy: "meraki" }),
      ),
    ).toEqual(["LLDP", "Meraki"]);
  });

  test("a client on a port came from Meraki's list, not from a table OneUptime walked", () => {
    expect(
      linkSourceLabelsForEdge(
        edgeOf({ protocols: ["fdb"], reportedBy: "meraki" }),
      ),
    ).toEqual(["Meraki"]);
  });

  test("a link Meraki says nothing else about is still Meraki's", () => {
    expect(
      linkSourceLabelsForEdge(edgeOf({ protocols: [], reportedBy: "meraki" })),
    ).toEqual(["Meraki"]);
  });

  test("a hand-drawn link keeps its label beside it", () => {
    expect(
      linkSourceLabelsForEdge(
        edgeOf({ protocols: ["manual", "lldp"], reportedBy: "meraki" }),
      ),
    ).toEqual(["MANUAL", "LLDP", "Meraki"]);
  });

  test("a controller OneUptime does not know names nothing", () => {
    expect(
      linkSourceLabelsForEdge(
        edgeOf({ protocols: ["fdb"], reportedBy: "somebody" }),
      ),
    ).toEqual(["FDB"]);
  });

  test("the tooltip says where it was read from", () => {
    expect(
      accessibleLabelForEdge(
        edgeOf({ protocols: ["lldp"], reportedBy: "meraki" }),
        "sw",
        "rtr",
      ),
    ).toContain("read from Meraki");
    expect(
      accessibleLabelForEdge(edgeOf({ protocols: ["lldp"] }), "sw", "rtr"),
    ).not.toContain("Meraki");
  });
});

describe("isolationReasonForNode", () => {
  const isolatedDevice: (
    diagnostics: NetworkTopologyNode["diagnostics"],
  ) => NetworkTopologyNode = (
    diagnostics: NetworkTopologyNode["diagnostics"],
  ): NetworkTopologyNode => {
    return {
      id: "d1",
      name: "core-rtr-1",
      isManaged: true,
      kind: "device",
      status: "up",
      diagnostics: diagnostics,
    };
  };

  test("a device with links needs no explanation", () => {
    expect(
      isolationReasonForNode(
        isolatedDevice({
          reportedNeighborCount: 0,
          unmatchedNeighborIdentifiers: [],
        }),
        true,
      ),
    ).toBeUndefined();
  });

  test("discovery being off explains everything downstream of it", () => {
    /*
     * Checked first on purpose: a device whose interface walk is off also
     * reports zero neighbours, and "it reported nothing" would send the
     * operator looking at the wrong setting.
     */
    const reason: string | undefined = isolationReasonForNode(
      isolatedDevice({
        isNeighborDiscoveryEnabled: false,
        reportedNeighborCount: 0,
        unmatchedNeighborIdentifiers: [],
      }),
      false,
    );
    expect(reason).toContain("Neighbour discovery never ran");
    expect(reason).toContain("interface monitoring");
  });

  test("a device that reported nothing says so, and offers the manual route", () => {
    const reason: string | undefined = isolationReasonForNode(
      isolatedDevice({
        isNeighborDiscoveryEnabled: true,
        reportedNeighborCount: 0,
        unmatchedNeighborIdentifiers: [],
      }),
      false,
    );
    expect(reason).toContain("reported no LLDP or CDP neighbours");
    /*
     * The learned route comes first: a device that only answers ping can
     * still be placed from its switch's forwarding table once its MAC is
     * known, and that is cheaper than drawing every register by hand.
     */
    expect(reason).toContain("set its MAC address on the device");
    expect(reason).toContain("collects endpoints");
    expect(reason).toContain("forwarding table");
    expect(reason).toContain("Device Links");
  });

  test("names the neighbours that matched nothing — the actionable case", () => {
    const reason: string | undefined = isolationReasonForNode(
      isolatedDevice({
        isNeighborDiscoveryEnabled: true,
        reportedNeighborCount: 2,
        unmatchedNeighborIdentifiers: ["OLD-CORE-SW1", "ap-lobby"],
      }),
      false,
    );
    expect(reason).toContain("OLD-CORE-SW1");
    expect(reason).toContain("ap-lobby");
    expect(reason).toContain("renamed");
  });

  test("caps the list rather than pasting fifty identifiers into a panel", () => {
    const reason: string | undefined = isolationReasonForNode(
      isolatedDevice({
        isNeighborDiscoveryEnabled: true,
        reportedNeighborCount: 8,
        unmatchedNeighborIdentifiers: [
          "n1",
          "n2",
          "n3",
          "n4",
          "n5",
          "n6",
          "n7",
          "n8",
        ],
      }),
      false,
    );
    expect(reason).toContain("n5");
    expect(reason).not.toContain("n6");
    expect(reason).toContain("and 3 more");
  });

  test("says nothing about an unmanaged peer or an old payload", () => {
    expect(
      isolationReasonForNode(
        {
          id: "unmanaged:x",
          name: "x",
          isManaged: false,
          kind: "unmanaged",
          status: "unknown",
        },
        false,
      ),
    ).toBeUndefined();
    // No diagnostics at all — a payload from before this shipped.
    expect(
      isolationReasonForNode(isolatedDevice(undefined), false),
    ).toBeUndefined();
  });
});

describe("linkStateForEdge — a manual link's bound monitor", () => {
  /*
   * A hand-drawn link has no interface counters of its own, so a Monitor is
   * the only thing that knows anything about it. It is read LAST, though:
   * measured state beats a monitor's summary of it, and a monitor watching
   * the pair end-to-end can report "up" while one specific port between them
   * is down.
   */
  test("colors a link that nothing else measures", () => {
    expect(
      linkStateForEdge({
        fromNodeId: "d1",
        toNodeId: "d2",
        protocols: ["manual"],
        monitorState: "down",
      }),
    ).toBe("down");
    expect(
      linkStateForEdge({
        fromNodeId: "d1",
        toNodeId: "d2",
        protocols: ["manual"],
        monitorState: "up",
      }),
    ).toBe("healthy");
  });

  test("never overrides a measured interface state", () => {
    const edge: NetworkTopologyEdge = edgeWith({ isOperationallyUp: false });
    edge.monitorState = "up";
    expect(linkStateForEdge(edge)).toBe("down");

    const busy: NetworkTopologyEdge = edgeWith({ utilizationPercent: 95 });
    busy.monitorState = "up";
    expect(linkStateForEdge(busy)).toBe("saturated");
  });

  test("a link with neither counters nor a monitor stays unknown", () => {
    expect(
      linkStateForEdge({
        fromNodeId: "d1",
        toNodeId: "d2",
        protocols: ["manual"],
      }),
    ).toBe("unknown");
  });
});

describe("linkStateForEdge — classification edge cases", () => {
  test("saturation threshold is 80%", () => {
    expect(LINK_SATURATION_THRESHOLD_PERCENT).toBe(80);
  });

  test("down when only the to-end is operationally down", () => {
    expect(
      linkStateForEdge(
        edgeWith({ isOperationallyUp: true }, { isOperationallyUp: false }),
      ),
    ).toBe("down");
  });

  test("an undefined isOperationallyUp does not count as down", () => {
    expect(
      linkStateForEdge(
        edgeWith({ isOperationallyUp: undefined, utilizationPercent: 10 }),
      ),
    ).toBe("healthy");
  });

  test("just below the threshold is healthy, not saturated", () => {
    expect(linkStateForEdge(edgeWith({ utilizationPercent: 79.9 }))).toBe(
      "healthy",
    );
  });

  test("an idle link at 0% utilization is healthy", () => {
    expect(linkStateForEdge(edgeWith({ utilizationPercent: 0 }))).toBe(
      "healthy",
    );
  });

  test("rate-only data (no utilization, no oper status) still reads healthy", () => {
    expect(linkStateForEdge(edgeWith({ inRateMbps: 0, outRateMbps: 0 }))).toBe(
      "healthy",
    );
  });

  test("endpoint objects with every field undefined stay unknown", () => {
    expect(linkStateForEdge(edgeWith({}, {}))).toBe("unknown");
  });
});

describe("edgeStrokeWidthForEdge — scaling and clamping", () => {
  test("0% utilization draws at the 1.5px base width", () => {
    expect(edgeStrokeWidthForEdge(edgeWith({ utilizationPercent: 0 }))).toBe(
      1.5,
    );
  });

  test("50% utilization lands exactly halfway up the ramp", () => {
    expect(edgeStrokeWidthForEdge(edgeWith({ utilizationPercent: 50 }))).toBe(
      3.25,
    );
  });

  test("utilization above 100% clamps to the 5px maximum", () => {
    expect(edgeStrokeWidthForEdge(edgeWith({ utilizationPercent: 250 }))).toBe(
      5,
    );
  });

  test("negative utilization clamps to the base width", () => {
    expect(edgeStrokeWidthForEdge(edgeWith({ utilizationPercent: -20 }))).toBe(
      1.5,
    );
  });

  test("scales by the busier end", () => {
    expect(
      edgeStrokeWidthForEdge(
        edgeWith({ utilizationPercent: 20 }, { utilizationPercent: 100 }),
      ),
    ).toBe(5);
  });
});

describe("LINK_STATE_COLORS", () => {
  test("down and saturated are fixed semantic colors", () => {
    expect(LINK_STATE_COLORS.down).toBe("#dc2626");
    expect(LINK_STATE_COLORS.saturated).toBe("#f59e0b");
  });

  test("healthy and unknown defer to theme variables so dark mode works", () => {
    expect(LINK_STATE_COLORS.healthy).toContain("var(--");
    expect(LINK_STATE_COLORS.unknown).toContain("var(--");
  });
});

describe("edgeKeyForEdge", () => {
  test("is stable regardless of edge direction", () => {
    const forward: NetworkTopologyEdge = { fromNodeId: "a", toNodeId: "b" };
    const reverse: NetworkTopologyEdge = { fromNodeId: "b", toNodeId: "a" };

    expect(edgeKeyForEdge(forward)).toBe("a::b");
    expect(edgeKeyForEdge(reverse)).toBe(edgeKeyForEdge(forward));
  });

  test("distinct pairs get distinct keys", () => {
    expect(edgeKeyForEdge({ fromNodeId: "a", toNodeId: "b" })).not.toBe(
      edgeKeyForEdge({ fromNodeId: "a", toNodeId: "c" }),
    );
  });
});

describe("nodeMatchesSearch — trimming and missing fields", () => {
  const sparseNode: NetworkTopologyNode = {
    id: "unmanaged:ap-lobby-01",
    name: "ap-lobby-01",
    isManaged: false,
    status: "unknown",
  };

  test("whitespace-only search matches everything", () => {
    expect(nodeMatchesSearch(sparseNode, "   ")).toBe(true);
  });

  test("surrounding whitespace in the query is trimmed before matching", () => {
    expect(nodeMatchesSearch(sparseNode, "  LOBBY  ")).toBe(true);
  });

  test("a node without sysName or vendor neither crashes nor false-matches", () => {
    expect(nodeMatchesSearch(sparseNode, "cisco")).toBe(false);
  });

  test("the node id is not part of the searchable text", () => {
    expect(nodeMatchesSearch(sparseNode, "unmanaged:")).toBe(false);
  });
});

describe("formatMbps", () => {
  test("renders a dash for missing data", () => {
    expect(formatMbps(undefined)).toBe("—");
  });

  test("keeps one decimal below 10 Mbps, including zero", () => {
    expect(formatMbps(0)).toBe("0.0\u00A0Mbps");
    expect(formatMbps(2.5)).toBe("2.5\u00A0Mbps");
  });

  test("rounds to whole Mbps from 10 up", () => {
    expect(formatMbps(10)).toBe("10\u00A0Mbps");
    expect(formatMbps(999.4)).toBe("999\u00A0Mbps");
  });

  test("stays in Mbps just under the Gbps cutover, even when rounding hits 1000", () => {
    // The >= 1000 tier check runs on the raw value, before rounding.
    expect(formatMbps(999.6)).toBe("1000\u00A0Mbps");
  });

  test("switches to Gbps with two decimals from 1000 Mbps", () => {
    expect(formatMbps(1000)).toBe("1.00\u00A0Gbps");
    expect(formatMbps(1500)).toBe("1.50\u00A0Gbps");
    expect(formatMbps(100000)).toBe("100.00\u00A0Gbps");
  });
});

describe("formatUtilization", () => {
  test("renders a dash for missing data", () => {
    expect(formatUtilization(undefined)).toBe("—");
  });

  test("renders zero as 0%", () => {
    expect(formatUtilization(0)).toBe("0%");
  });

  test("rounds to whole percent", () => {
    expect(formatUtilization(84.4)).toBe("84%");
    expect(formatUtilization(99.5)).toBe("100%");
  });
});

/*
 * The speed a port negotiated (#13659), as a network engineer says it: a
 * port at "100 Mbps" where "1 Gbps" was expected is the cabling or
 * auto-negotiation fault the link drawer is opened to find.
 */
describe("formatLinkSpeed", () => {
  test.each([
    [10, "10\u00A0Mbps"],
    [100, "100\u00A0Mbps"],
    [155, "155\u00A0Mbps"],
    [1000, "1\u00A0Gbps"],
    [1200, "1.2\u00A0Gbps"],
    [2500, "2.5\u00A0Gbps"],
    [10000, "10\u00A0Gbps"],
    [400000, "400\u00A0Gbps"],
  ])(
    "writes %p Mbps as %p, with no trailing zeros",
    (mbps: number, written: string) => {
      expect(formatLinkSpeed(mbps)).toBe(written);
    },
  );

  test("keeps one decimal at most", () => {
    // An OC-3's 155.52 Mbps, a T1's 1.544 Mbps.
    expect(formatLinkSpeed(155.52)).toBe("155.5\u00A0Mbps");
    expect(formatLinkSpeed(1.544)).toBe("1.5\u00A0Mbps");
    expect(formatLinkSpeed(2.048)).toBe("2\u00A0Mbps");
  });

  test("moves to the next unit when the figure rounds up to a thousand", () => {
    expect(formatLinkSpeed(999.96)).toBe("1\u00A0Gbps");
    expect(formatLinkSpeed(999.94)).toBe("999.9\u00A0Mbps");
    expect(formatLinkSpeed(0.99996)).toBe("1\u00A0Mbps");
  });

  test("writes a speed below 1 Mbps in kbps, never as a fraction of a megabit", () => {
    expect(formatLinkSpeed(0.064)).toBe("64\u00A0kbps");
    expect(formatLinkSpeed(0.9999)).toBe("999.9\u00A0kbps");
  });

  test("writes even the smallest speed an agent reports as more than 0", () => {
    // The row holds ifSpeed's bits per second over a million, unrounded.
    expect(formatLinkSpeed(0.000001)).toBe("1\u00A0bps");
    expect(formatLinkSpeed(0.00003)).toBe("30\u00A0bps");
  });

  test("writes a 1.6 Tbps port or port channel in Tbps", () => {
    expect(formatLinkSpeed(1600000)).toBe("1.6\u00A0Tbps");
    expect(formatLinkSpeed(999999.96)).toBe("1\u00A0Tbps");
  });

  test("keeps the figure and its unit on one line", () => {
    expect(formatLinkSpeed(2500)).not.toContain(" ");
  });

  test.each([[0], [-1], [-1000], [NaN], [Infinity], [undefined], [null]])(
    "writes nothing for a speed nobody knows: %p",
    (mbps: number | null | undefined) => {
      expect(formatLinkSpeed(mbps)).toBeUndefined();
    },
  );
});

describe("linkSpeedInMbps", () => {
  test("is this end's own speed, even when the far end reports another", () => {
    expect(linkSpeedInMbps({ speedInMbps: 100 }, { speedInMbps: 1000 })).toBe(
      100,
    );
  });

  test("is the far end's when this end reports none", () => {
    // An access point nothing polls, on a switch port that knows its speed.
    expect(linkSpeedInMbps(undefined, { speedInMbps: 1000 })).toBe(1000);
    expect(linkSpeedInMbps({ interfaceIndex: 3 }, { speedInMbps: 1000 })).toBe(
      1000,
    );
  });

  test("reads a 0 at this end as no speed, so the far end's stands", () => {
    expect(linkSpeedInMbps({ speedInMbps: 0 }, { speedInMbps: 100 })).toBe(100);
  });

  test("is undefined when neither end knows", () => {
    expect(linkSpeedInMbps(undefined, undefined)).toBeUndefined();
    expect(linkSpeedInMbps({ interfaceIndex: 1 }, undefined)).toBeUndefined();
    expect(
      linkSpeedInMbps({ speedInMbps: 0 }, { speedInMbps: NaN }),
    ).toBeUndefined();
  });
});

describe("describeEndpoint", () => {
  test("falls back to the port label when there is no endpoint data", () => {
    expect(describeEndpoint(undefined, "Gi0/2")).toBe("Gi0/2");
  });

  test("falls back to ? when nothing identifies the end", () => {
    expect(describeEndpoint(undefined, undefined)).toBe("?");
  });

  test("names an endpoint by if<n> when only the index is known", () => {
    expect(describeEndpoint({ interfaceIndex: 7 }, undefined)).toBe("if7");
  });

  test("prefers the port label over the if<n> fallback", () => {
    expect(describeEndpoint({ interfaceIndex: 3 }, "Gi0/3")).toBe("Gi0/3");
  });

  test("prefers the real interface name over the port label", () => {
    expect(describeEndpoint({ interfaceName: "xe-0/0/7" }, "stale-label")).toBe(
      "xe-0/0/7",
    );
  });

  test("renders the full tooltip line for a down, busy interface", () => {
    expect(
      describeEndpoint(
        {
          interfaceName: "Gi0/1",
          isOperationallyUp: false,
          utilizationPercent: 84,
          inRateMbps: 12,
          outRateMbps: 3,
        },
        undefined,
      ),
    ).toBe("Gi0/1 · down · 84% · ↓12\u00A0Mbps ↑3.0\u00A0Mbps");
  });

  test("omits the down marker for an operationally up interface", () => {
    expect(
      describeEndpoint(
        { interfaceName: "Gi0/1", isOperationallyUp: true },
        undefined,
      ),
    ).toBe("Gi0/1");
  });

  test("includes 0% utilization instead of dropping it as falsy", () => {
    expect(
      describeEndpoint(
        { interfaceName: "Gi0/1", utilizationPercent: 0 },
        undefined,
      ),
    ).toBe("Gi0/1 · 0%");
  });

  test("shows a dash for the missing direction when only one rate is known", () => {
    expect(
      describeEndpoint({ interfaceName: "Gi0/1", inRateMbps: 5 }, undefined),
    ).toBe("Gi0/1 · ↓5.0\u00A0Mbps ↑—");
  });

  test("puts the port's negotiated speed right after its name", () => {
    expect(
      describeEndpoint(
        {
          interfaceName: "Gi0/1",
          speedInMbps: 1000,
          utilizationPercent: 4,
          inRateMbps: 1.2,
          outRateMbps: 0.3,
        },
        undefined,
      ),
    ).toBe("Gi0/1 · 1\u00A0Gbps · 4% · ↓1.2\u00A0Mbps ↑0.3\u00A0Mbps");
  });

  test("keeps the speed of a port that is down beside the down marker", () => {
    expect(
      describeEndpoint(
        { interfaceName: "Gi0/1", isOperationallyUp: false, speedInMbps: 100 },
        undefined,
      ),
    ).toBe("Gi0/1 · 100\u00A0Mbps · down");
  });

  test("takes the far end's speed when this end reports none", () => {
    // An unmanaged phone's end, on a switch port that came up at 100 Mbps.
    expect(describeEndpoint(undefined, "SW PORT", { speedInMbps: 100 })).toBe(
      "SW PORT · 100\u00A0Mbps",
    );
    expect(
      describeEndpoint(
        { interfaceName: "eth0", utilizationPercent: 2 },
        undefined,
        { speedInMbps: 1000 },
      ),
    ).toBe("eth0 · 1\u00A0Gbps · 2%");
  });

  test("keeps this end's own speed over the far end's", () => {
    expect(
      describeEndpoint(
        { interfaceName: "Gi0/1", speedInMbps: 100 },
        undefined,
        {
          speedInMbps: 1000,
        },
      ),
    ).toBe("Gi0/1 · 100\u00A0Mbps");
  });

  test("writes no speed when neither end knows one", () => {
    expect(
      describeEndpoint({ interfaceName: "Gi0/1", speedInMbps: 0 }, undefined, {
        speedInMbps: 0,
      }),
    ).toBe("Gi0/1");
    expect(describeEndpoint({ interfaceName: "Gi0/1" }, undefined)).toBe(
      "Gi0/1",
    );
  });
});

const deviceNode: (
  overrides?: Partial<NetworkTopologyNode>,
) => NetworkTopologyNode = (
  overrides?: Partial<NetworkTopologyNode>,
): NetworkTopologyNode => {
  return {
    id: "d1",
    name: "core-1",
    isManaged: true,
    status: "up",
    kind: "device",
    ...overrides,
  };
};

describe("nodeMatchesSearch — by role", () => {
  test("a role name matches every node of that role", () => {
    expect(nodeMatchesSearch(deviceNode({ role: "switch" }), "switch")).toBe(
      true,
    );
    expect(nodeMatchesSearch(deviceNode({ role: "router" }), "switch")).toBe(
      false,
    );
  });

  test("role search is case-insensitive and matches partially", () => {
    const balancer: NetworkTopologyNode = deviceNode({ role: "loadBalancer" });
    expect(nodeMatchesSearch(balancer, "LOAD")).toBe(true);
    expect(nodeMatchesSearch(balancer, "balancer")).toBe(true);
  });

  test("the display name is matched, not the internal role key", () => {
    const wireless: NetworkTopologyNode = deviceNode({
      role: "wirelessAccessPoint",
    });
    expect(nodeMatchesSearch(wireless, "Wireless AP")).toBe(true);
    expect(nodeMatchesSearch(wireless, "accesspoint")).toBe(false);
  });

  test("searching a role never lights up everything we failed to classify", () => {
    // "Unknown type" must not be a searchable label.
    expect(nodeMatchesSearch(deviceNode({ role: "unknown" }), "unknown")).toBe(
      false,
    );
    expect(nodeMatchesSearch(deviceNode(), "unknown type")).toBe(false);
  });

  test("identity search still works alongside it", () => {
    const node: NetworkTopologyNode = deviceNode({
      name: "core-1",
      sysName: "core-1.example.com",
      vendor: "Cisco",
      role: "switch",
    });
    expect(nodeMatchesSearch(node, "core")).toBe(true);
    expect(nodeMatchesSearch(node, "cisco")).toBe(true);
    expect(nodeMatchesSearch(node, "example.com")).toBe(true);
    expect(nodeMatchesSearch(node, "")).toBe(true);
  });
});

describe("accessibleLabelForNode — roles", () => {
  test("the role is announced, because the shape cannot be", () => {
    expect(
      accessibleLabelForNode(
        deviceNode({ role: "firewall", vendor: "Palo Alto" }),
      ),
    ).toBe("core-1, firewall, managed device, status up, Palo Alto");
  });

  test("an unclassified device announces exactly what it always did", () => {
    expect(accessibleLabelForNode(deviceNode())).toBe(
      "core-1, managed device, status up",
    );
  });

  test("a device announces the address drawn under its name (#5775)", () => {
    expect(accessibleLabelForNode(deviceNode({ ipAddress: "10.0.0.1" }))).toBe(
      "core-1, managed device, 10.0.0.1, status up",
    );
  });

  test("an endpoint called by its address announces it once", () => {
    expect(
      accessibleLabelForNode({
        id: "endpoint:e2",
        name: "10.0.0.6",
        isManaged: false,
        status: "unknown",
        kind: "endpoint",
        role: "host",
        ipAddress: "10.0.0.6",
      }),
    ).toBe("10.0.0.6, endpoint");
  });

  test("a plain endpoint host does not say 'host, endpoint'", () => {
    expect(
      accessibleLabelForNode({
        id: "endpoint:e1",
        name: "pos-1",
        isManaged: false,
        status: "unknown",
        kind: "endpoint",
        role: "host",
        ipAddress: "10.0.0.5",
      }),
    ).toBe("pos-1, endpoint, 10.0.0.5");
  });

  test("an endpoint with a real role announces it", () => {
    expect(
      accessibleLabelForNode({
        id: "endpoint:e2",
        name: "cam-1",
        isManaged: false,
        status: "unknown",
        kind: "endpoint",
        role: "camera",
        vlanId: 12,
      }),
    ).toBe("cam-1, camera, endpoint, VLAN 12");
  });
});

describe("buildTopologyLegend", () => {
  const labelsOf: (
    entries: Array<TopologyLegendEntry>,
    group: string,
  ) => Array<string> = (
    entries: Array<TopologyLegendEntry>,
    group: string,
  ): Array<string> => {
    return entries
      .filter((entry: TopologyLegendEntry) => {
        return entry.group === group;
      })
      .map((entry: TopologyLegendEntry) => {
        return entry.label;
      });
  };

  test("an unclassified graph gets no type entries at all", () => {
    expect(buildTopologyLegend([deviceNode()])).toEqual(TOPOLOGY_LEGEND);
    expect(buildTopologyLegend([])).toEqual(TOPOLOGY_LEGEND);
    expect(buildTopologyLegend(undefined)).toEqual(TOPOLOGY_LEGEND);
  });

  test("only the types actually on the map are explained", () => {
    const legend: Array<TopologyLegendEntry> = buildTopologyLegend([
      deviceNode({ id: "d1", role: "switch" }),
      deviceNode({ id: "d2", role: "router" }),
      deviceNode({ id: "d3", role: "unknown" }),
    ]);
    expect(labelsOf(legend, "Type")).toEqual(["Router", "Switch"]);
  });

  test("a type present many times is listed once", () => {
    const legend: Array<TopologyLegendEntry> = buildTopologyLegend([
      deviceNode({ id: "d1", role: "switch" }),
      deviceNode({ id: "d2", role: "switch" }),
      deviceNode({ id: "d3", role: "switch" }),
    ]);
    expect(labelsOf(legend, "Type")).toEqual(["Switch"]);
  });

  test("the order is fixed, not encounter order — a poll must not reshuffle the key", () => {
    const forward: Array<TopologyLegendEntry> = buildTopologyLegend([
      deviceNode({ id: "d1", role: "storage" }),
      deviceNode({ id: "d2", role: "router" }),
      deviceNode({ id: "d3", role: "firewall" }),
    ]);
    const reversed: Array<TopologyLegendEntry> = buildTopologyLegend([
      deviceNode({ id: "d3", role: "firewall" }),
      deviceNode({ id: "d2", role: "router" }),
      deviceNode({ id: "d1", role: "storage" }),
    ]);
    expect(labelsOf(forward, "Type")).toEqual([
      "Router",
      "Firewall",
      "Storage",
    ]);
    expect(labelsOf(reversed, "Type")).toEqual(labelsOf(forward, "Type"));
  });

  test("every type entry carries the silhouette its nodes are drawn with", () => {
    const legend: Array<TopologyLegendEntry> = buildTopologyLegend([
      deviceNode({ id: "d1", role: "switch" }),
      deviceNode({ id: "d2", role: "firewall" }),
      deviceNode({ id: "d3", role: "storage" }),
    ]);
    const shapes: Record<string, string | undefined> = {};
    for (const entry of legend) {
      if (entry.group === "Type") {
        shapes[entry.label] = entry.shape;
      }
    }
    expect(shapes["Switch"]).toBe("rounded-square");
    expect(shapes["Firewall"]).toBe("diamond");
    expect(shapes["Storage"]).toBe("cylinder");
  });

  test("the status, kind and link entries are never disturbed", () => {
    const legend: Array<TopologyLegendEntry> = buildTopologyLegend([
      deviceNode({ role: "switch" }),
    ]);
    expect(legend.slice(0, TOPOLOGY_LEGEND.length)).toEqual(TOPOLOGY_LEGEND);
    expect(labelsOf(legend, "Status")).toEqual(["Up", "Down", "Unknown"]);
  });

  test("endpoints without a role are listed as hosts", () => {
    const legend: Array<TopologyLegendEntry> = buildTopologyLegend([
      {
        id: "endpoint:e1",
        name: "pos-1",
        isManaged: false,
        status: "unknown",
        kind: "endpoint",
      },
    ]);
    expect(labelsOf(legend, "Type")).toEqual(["Host"]);
  });

  test("malformed entries in the node list do not break the key", () => {
    const legend: Array<TopologyLegendEntry> = buildTopologyLegend([
      undefined as unknown as NetworkTopologyNode,
      deviceNode({ role: "router" }),
    ]);
    expect(labelsOf(legend, "Type")).toEqual(["Router"]);
  });
});

/*
 * Issue #5775: a device on the map is found by everything it can be told
 * by - its IP, its MAC however a switch printed it, and the name a person
 * or its controller gave it - not only by its name and maker.
 */
describe("nodeMatchesSearch — by address, MAC and given names", () => {
  const register: NetworkTopologyNode = {
    id: "endpoint:e-1",
    name: "10.240.0.21",
    isManaged: false,
    status: "up",
    kind: "endpoint",
    ipAddress: "10.240.0.21",
    macAddress: "00:1a:2b:3c:4d:5e",
    vendor: "Verifone",
  };

  test("an IP address, whole or in part", () => {
    expect(nodeMatchesSearch(register, "10.240.0.21")).toBe(true);
    expect(nodeMatchesSearch(register, "10.240")).toBe(true);
    expect(nodeMatchesSearch(register, "10.241")).toBe(false);
  });

  test("a managed device by the address it is polled at, under another name", () => {
    const device: NetworkTopologyNode = {
      id: "d-1",
      name: "core-switch-01",
      isManaged: true,
      status: "up",
      kind: "device",
      ipAddress: "10.0.0.1",
    };
    expect(nodeMatchesSearch(device, "10.0.0.1")).toBe(true);
  });

  test("a MAC in each of the ways a switch prints one", () => {
    for (const search of [
      "00:1a:2b:3c:4d:5e",
      "00-1A-2B-3C-4D-5E",
      "001a.2b3c.4d5e",
      "001A2B3C4D5E",
      "2b:3c",
      "3C-4D",
      "2b3c.4d",
    ]) {
      expect(nodeMatchesSearch(register, search)).toBe(true);
    }
    expect(nodeMatchesSearch(register, "aa:bb:cc")).toBe(false);
  });

  test("digits alone are an address, not a run of a MAC", () => {
    // "1a2b" has letters and reads as hex; "0012" does not.
    expect(nodeMatchesSearch(register, "1a2b")).toBe(true);
    expect(nodeMatchesSearch(register, "0012")).toBe(false);
  });

  test("the name its controller gives it, and a person's classification", () => {
    const named: NetworkTopologyNode = {
      ...register,
      name: "Front register",
      hostname: "reg-front-01",
      classification: "Front register",
    };
    expect(nodeMatchesSearch(named, "reg-front")).toBe(true);
    expect(nodeMatchesSearch({ ...named, name: "x" }, "front")).toBe(true);
  });

  test("its maker still finds it", () => {
    expect(nodeMatchesSearch(register, "verifone")).toBe(true);
  });
});
