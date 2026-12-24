import {
  parseLinkRuleWarnings,
  TopologyLinkRuleWarning,
} from "./LinkRuleWarningUtil";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import NetworkTopology, {
  NetworkTopologyEdge,
  NetworkTopologyNode,
} from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";

/*
 * What /network-device/topology answers, and the parser that reads it. Kept
 * out of the map's component so that a test can read the server's answers
 * with it.
 */

/*
 * NetworkTopology plus the endpoint-loss indicators the topology endpoint
 * reports alongside the graph.
 */
export interface TopologyViewData extends NetworkTopology {
  endpointsTruncated?: boolean | undefined;
  droppedEndpointCount?: number | undefined;
  // Nodes the project has hidden; drives the "N hidden — show them" note.
  suppressedNodeCount?: number | undefined;
  /*
   * Link rules with something to explain, at most one line each: a rule that
   * drew nothing at all, or a site-scoped one that drew in some sites and
   * could not in others. Not "rules that resolved to nothing" — a site-scoped
   * rule can draw thirteen sites' uplinks and still owe an account of the
   * fourteenth.
   */
  linkRuleWarnings?: Array<TopologyLinkRuleWarning> | undefined;
}

export const EMPTY_TOPOLOGY: TopologyViewData = { nodes: [], edges: [] };

// Narrow an untyped API payload into a NetworkTopology, dropping malformed rows.
export const parseTopologyResponse: (
  data: JSONObject | undefined,
) => TopologyViewData = (data: JSONObject | undefined): TopologyViewData => {
  const rawNodes: JSONArray = Array.isArray(data?.["nodes"])
    ? (data!["nodes"] as JSONArray)
    : [];
  const rawEdges: JSONArray = Array.isArray(data?.["edges"])
    ? (data!["edges"] as JSONArray)
    : [];

  const nodes: Array<NetworkTopologyNode> = rawNodes
    .map((row: unknown): NetworkTopologyNode | null => {
      const node: JSONObject = (row || {}) as JSONObject;
      if (!node["id"]) {
        return null;
      }
      return node as unknown as NetworkTopologyNode;
    })
    .filter((n: NetworkTopologyNode | null): n is NetworkTopologyNode => {
      return n !== null;
    });

  const edges: Array<NetworkTopologyEdge> = rawEdges
    .map((row: unknown): NetworkTopologyEdge | null => {
      const edge: JSONObject = (row || {}) as JSONObject;
      if (!edge["fromNodeId"] || !edge["toNodeId"]) {
        return null;
      }
      return edge as unknown as NetworkTopologyEdge;
    })
    .filter((e: NetworkTopologyEdge | null): e is NetworkTopologyEdge => {
      return e !== null;
    });

  const droppedEndpointCountRaw: unknown = data?.["droppedEndpointCount"];
  const suppressedNodeCountRaw: unknown = data?.["suppressedNodeCount"];

  const linkRuleWarnings: Array<TopologyLinkRuleWarning> =
    parseLinkRuleWarnings(data?.["linkRuleWarnings"]);

  return {
    nodes,
    edges,
    isTruncated: Boolean(data?.["isTruncated"]),
    endpointsTruncated: Boolean(data?.["endpointsTruncated"]),
    droppedEndpointCount:
      typeof droppedEndpointCountRaw === "number" &&
      Number.isFinite(droppedEndpointCountRaw)
        ? droppedEndpointCountRaw
        : undefined,
    suppressedNodeCount:
      typeof suppressedNodeCountRaw === "number" &&
      Number.isFinite(suppressedNodeCountRaw)
        ? suppressedNodeCountRaw
        : undefined,
    linkRuleWarnings: linkRuleWarnings,
  };
};
