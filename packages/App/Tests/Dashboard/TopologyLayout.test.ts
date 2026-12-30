import { describe, expect, test } from "@jest/globals";
import {
  NetworkTopologyEdge,
  NetworkTopologyNode,
} from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";
import { computeTopologyLayout } from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/TopologyLayout";
import {
  edgeStrokeWidthForEdge,
  linkStateForEdge,
  maxUtilizationForEdge,
  nodeMatchesSearch,
} from "../../FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyMeta";

const WIDTH: number = 1000;
const HEIGHT: number = 700;
const MARGIN: number = 48;

const sampleNodes: Array<NetworkTopologyNode> = [
  { id: "a", name: "Core Switch", isManaged: true, status: "up" },
  { id: "b", name: "Edge Router", isManaged: true, status: "down" },
  {
    id: "unmanaged:c",
    name: "Unknown Peer",
    isManaged: false,
    status: "unknown",
  },
];

const sampleEdges: Array<NetworkTopologyEdge> = [
  { fromNodeId: "a", toNodeId: "b" },
  { fromNodeId: "b", toNodeId: "unmanaged:c" },
];

describe("computeTopologyLayout", () => {
  test("returns finite, in-bounds coordinates for a 3-node/2-edge sample", () => {
    const layout: Map<string, { x: number; y: number }> = computeTopologyLayout(
      sampleNodes,
      sampleEdges,
      WIDTH,
      HEIGHT,
    );

    expect(layout.size).toBe(3);

    for (const node of sampleNodes) {
      const point: { x: number; y: number } | undefined = layout.get(node.id);
      expect(point).toBeDefined();
      expect(Number.isFinite(point!.x)).toBe(true);
      expect(Number.isFinite(point!.y)).toBe(true);
      expect(point!.x).toBeGreaterThanOrEqual(MARGIN);
      expect(point!.x).toBeLessThanOrEqual(WIDTH - MARGIN);
      expect(point!.y).toBeGreaterThanOrEqual(MARGIN);
      expect(point!.y).toBeLessThanOrEqual(HEIGHT - MARGIN);
    }
  });

  test("is deterministic — identical inputs yield identical coordinates", () => {
    const first: Map<string, { x: number; y: number }> = computeTopologyLayout(
      sampleNodes,
      sampleEdges,
      WIDTH,
      HEIGHT,
    );
    const second: Map<string, { x: number; y: number }> = computeTopologyLayout(
      sampleNodes,
      sampleEdges,
      WIDTH,
      HEIGHT,
    );

    for (const node of sampleNodes) {
      expect(first.get(node.id)).toEqual(second.get(node.id));
    }
  });

  test("returns an empty map for empty topology", () => {
    const layout: Map<string, { x: number; y: number }> = computeTopologyLayout(
      [],
      [],
      WIDTH,
      HEIGHT,
    );
    expect(layout.size).toBe(0);
  });

  test("ignores operational enrichment on edges — layout only reads endpoints", () => {
    const enrichedEdges: Array<NetworkTopologyEdge> = sampleEdges.map(
      (edge: NetworkTopologyEdge): NetworkTopologyEdge => {
        return {
          ...edge,
          protocols: ["lldp", "cdp"],
          fromInterface: {
            interfaceIndex: 1,
            interfaceName: "Gi0/1",
            isOperationallyUp: true,
            utilizationPercent: 42,
            inRateMbps: 100,
            outRateMbps: 50,
          },
        };
      },
    );

    const plain: Map<string, { x: number; y: number }> = computeTopologyLayout(
      sampleNodes,
      sampleEdges,
      WIDTH,
      HEIGHT,
    );
    const enriched: Map<string, { x: number; y: number }> =
      computeTopologyLayout(sampleNodes, enrichedEdges, WIDTH, HEIGHT);

    for (const node of sampleNodes) {
      expect(enriched.get(node.id)).toEqual(plain.get(node.id));
    }
  });
});

describe("NetworkTopologyMeta — link state and stroke width", () => {
  const baseEdge: NetworkTopologyEdge = {
    fromNodeId: "a",
    toNodeId: "b",
  };

  test("is unknown without any operational data", () => {
    expect(linkStateForEdge(baseEdge)).toBe("unknown");
    expect(maxUtilizationForEdge(baseEdge)).toBeUndefined();
  });

  test("is healthy with data under the saturation threshold", () => {
    expect(
      linkStateForEdge({
        ...baseEdge,
        fromInterface: { isOperationallyUp: true, utilizationPercent: 40 },
      }),
    ).toBe("healthy");
  });

  test("is saturated at or above 80% utilization on either end", () => {
    expect(
      linkStateForEdge({
        ...baseEdge,
        fromInterface: { isOperationallyUp: true, utilizationPercent: 10 },
        toInterface: { isOperationallyUp: true, utilizationPercent: 80 },
      }),
    ).toBe("saturated");
  });

  test("is down when either end is operationally down — down beats saturated", () => {
    expect(
      linkStateForEdge({
        ...baseEdge,
        fromInterface: { isOperationallyUp: false },
        toInterface: { isOperationallyUp: true, utilizationPercent: 95 },
      }),
    ).toBe("down");
  });

  test("stroke width scales with utilization and defaults without data", () => {
    expect(edgeStrokeWidthForEdge(baseEdge)).toBe(1.5);
    const half: number = edgeStrokeWidthForEdge({
      ...baseEdge,
      fromInterface: { utilizationPercent: 50 },
    });
    const full: number = edgeStrokeWidthForEdge({
      ...baseEdge,
      fromInterface: { utilizationPercent: 100 },
    });
    expect(half).toBeGreaterThan(1.5);
    expect(full).toBeGreaterThan(half);
    expect(full).toBe(5);
  });

  test("nodeMatchesSearch matches name, sysName and vendor case-insensitively", () => {
    const node: NetworkTopologyNode = {
      id: "device-core",
      name: "Core Switch",
      isManaged: true,
      status: "up",
      sysName: "core-1.example.com",
      vendor: "Cisco",
    };
    expect(nodeMatchesSearch(node, "")).toBe(true);
    expect(nodeMatchesSearch(node, "core sw")).toBe(true);
    expect(nodeMatchesSearch(node, "EXAMPLE.COM")).toBe(true);
    expect(nodeMatchesSearch(node, "cisco")).toBe(true);
    expect(nodeMatchesSearch(node, "juniper")).toBe(false);
  });
});
