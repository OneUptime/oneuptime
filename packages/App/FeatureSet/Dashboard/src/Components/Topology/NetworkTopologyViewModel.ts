import {
  NetworkTopologyDeviceRole,
  NetworkTopologyEdge,
  NetworkTopologyMonitorNotChecked,
  NetworkTopologyNode,
} from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";
import { NetworkDeviceRoleIcon } from "Common/Types/NetworkDevice/NetworkDeviceRoleIcon";
import {
  iconForNode,
  isUnclassifiedNode,
  roleLabelForNode,
  roleOfNode,
} from "../NetworkDevice/TopologyNodeShape";
import { TOPOLOGY_DRAWING_STYLE } from "./NetworkTopologyDrawing";
import {
  endpointTooltipForNode,
  isEndpointNode,
  isFdbEdge,
} from "../NetworkDevice/EndpointNodeUtil";
import {
  ENDPOINT_NODE_FILL,
  ENDPOINT_NODE_ICON_COLOR,
  ENDPOINT_NODE_STROKE,
  LINK_STATE_COLORS,
  NODE_STATUS_COLORS,
  NetworkLinkState,
  accessibleLabelForEdge,
  accessibleLabelForNode,
  edgeKeyForEdge,
  edgeStrokeWidthForEdge,
  linkStateForEdge,
  monitorNotCheckedForNode,
  nodeMatchesSearch,
} from "./NetworkTopologyMeta";
import {
  MonitorNotCheckedQualifier,
  getMonitorNotCheckedQualifier,
} from "../NetworkDevice/DeviceStatusUtil";
import {
  TopologyNodeFootprint,
  footprintForNode,
  hasSecondaryLabelLine,
  labelLinesForNode,
} from "../NetworkDevice/TopologyFootprint";
import {
  TopologyHealthFilterMode,
  TopologyHealthState,
  TopologyHealthVisibility,
  isHealthFilterActive,
  resolveHealthVisibility,
} from "./TopologyHealthFilter";
import { TopologyPoint } from "../NetworkDevice/TopologyGraphUtil";
import { TopologyLeafBlock } from "../NetworkDevice/TopologyModel";
import {
  EMPTY_LEAF_BLOCK_CONNECTORS,
  LeafBlockComb,
  LeafBlockConnectors,
  TopologyConnectorSegment,
  buildLeafBlockConnectors,
} from "./LeafBlockConnectors";

/*
 * Everything the graph needs to draw, computed without react.
 *
 * The .tsx used to decide colour, dash pattern, dimming, tooltip text and
 * label wrapping inline while rendering, which put all of it beyond the
 * reach of the test suite — App/Tests cannot render a component. Moving
 * those decisions here makes them assertions instead of hopes, and leaves
 * the component as a mapper from descriptors to SVG elements.
 */

export type TopologyNodeKind = "device" | "unmanaged" | "endpoint";

export interface TopologyNodeView {
  id: string;
  x: number;
  y: number;
  kind: TopologyNodeKind;
  /** What the node does on the network — this is what picks its shape. */
  role: NetworkTopologyDeviceRole;
  /** The role's display name, e.g. "Switch". */
  roleLabel: string;
  status: string;
  fill: string;
  stroke: string;
  strokeDashArray: string | undefined;
  /** Glyph geometry, shared with the layout so the two cannot drift. */
  footprint: TopologyNodeFootprint;
  labelLines: Array<string>;
  /*
   * The last of labelLines is the line under the name - an address, or an
   * unnamed device's maker - drawn a shade lighter (issue #5775).
   */
  hasSecondaryLabelLine: boolean;
  /*
   * Interface counts badge, when the payload carries them and the node has
   * no icon. An icon takes the middle of the node (#12555): what a device is
   * reads at a glance, where "24/20" mostly counts ports nothing is plugged
   * into. The counts stay in the tooltip, the drawer, the screen reader's
   * label and the PDF's table.
   */
  badge: string | undefined;
  /*
   * The role's icon, drawn inside the silhouette (#12555), and the colour it
   * is drawn in: white on a filled node, the outline's colour on a hollow
   * one. Undefined for a node whose role has none.
   */
  icon: NetworkDeviceRoleIcon | undefined;
  iconColor: string;
  isDimmed: boolean;
  isSelected: boolean;
  isPinned: boolean;
  /*
   * True for the search match the reader stepped to (issue #6606): the map
   * rings it so the eye lands on it among the other matches.
   */
  isLocated: boolean;
  /** down / degraded / healthy / unknown — what the health chips count. */
  health: TopologyHealthState;
  /*
   * True when this node is what the health filter was asked for, as
   * opposed to a neighbour kept to explain where it sits. Drives the
   * attention halo — see NetworkDeviceGraph.
   */
  isHealthMatch: boolean;
  ariaLabel: string;
  tooltip: string;
  /*
   * Why the node reads "unknown", for a monitor-backed device whose bound
   * monitor nothing checks (issue #7346): the device pages' Pending
   * sentence for it ("Nothing checks this device - monitoring is turned off
   * for the monitor bound to it."), as an English key the graph translates
   * and puts on the tooltip's second line. Undefined for every other node.
   */
  statusNote: string | undefined;
  testId: string;
}

export interface TopologyEdgeView {
  key: string;
  fromNodeId: string;
  toNodeId: string;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  state: NetworkLinkState;
  color: string;
  strokeWidth: number;
  strokeDashArray: string | undefined;
  isDimmed: boolean;
  isSelected: boolean;
  /*
   * True when the link is drawn as a stub off its leaf block's comb (issue
   * #6606) rather than as a line between the two node centres: x1/y1 is
   * then the point on the column's spine.
   */
  isOnComb: boolean;
  ariaLabel: string;
  testId: string;
}

/*
 * One leaf block's shared wiring - trunk, bus and spines - as drawn (see
 * LeafBlockConnectors). It belongs to no single link, so it is painted in
 * what its links have in common: their colour when they all share one,
 * the healthy neutral otherwise, and dashed only when every one of them
 * was learned from a forwarding table.
 */
export interface TopologyCombView {
  key: string;
  parentId: string;
  segments: Array<TopologyConnectorSegment>;
  color: string;
  strokeDashArray: string | undefined;
  // Dimmed only when every link hanging from it is.
  isDimmed: boolean;
}

export interface TopologyViewModelInput {
  nodes: Array<NetworkTopologyNode>;
  edges: Array<NetworkTopologyEdge>;
  positions: ReadonlyMap<string, TopologyPoint>;
  searchText: string;
  /** Node kinds the user has left switched on. */
  visibleKinds: ReadonlySet<TopologyNodeKind>;
  /*
   * What the health control is narrowed to. "all" is the default and
   * costs nothing; anything else removes healthy nodes and keeps their
   * directly-linked network neighbours as dimmed context.
   */
  healthFilterMode: TopologyHealthFilterMode;
  /** Nodes to keep at full strength; empty means "dim nothing". */
  focusNodeIds: ReadonlySet<string>;
  selectedNodeId: string | null;
  selectedEdgeKey: string | null;
  pinnedNodeIds: ReadonlySet<string>;
  /*
   * Nodes a search keeps at full strength although they do not match it
   * (issue #6606): in the parent-child layout, every node on the path from
   * a match's root down to it, so the reader sees where in the hierarchy
   * each match sits. Absent or empty, only the matches stay bright.
   */
  searchContextNodeIds?: ReadonlySet<string> | undefined;
  // The search match the reader stepped to, ringed on the map.
  locatedNodeId?: string | null | undefined;
  /*
   * Leaf-block wiring (parent-child layout, issue #6606): the grids the
   * layout packed leaves into, and where it put every node before any was
   * dragged. The links that still hang from a comb are drawn as their
   * stubs, and the combs come back as views. Built here, after every
   * filter, so a spine never reaches down to a device that is not drawn.
   */
  leafBlocks?: ReadonlyArray<TopologyLeafBlock> | undefined;
  layoutPositions?: ReadonlyMap<string, TopologyPoint> | undefined;
}

export interface TopologyViewModel {
  nodes: Array<TopologyNodeView>;
  edges: Array<TopologyEdgeView>;
  // Leaf-block combs, painted under the links (parent-child layout only).
  combs: Array<TopologyCombView>;
  visibleNodeCount: number;
  totalNodeCount: number;
  /** True when the kind filters have hidden everything. */
  isFilteredEmpty: boolean;
  /*
   * How many drawn nodes matched the search. Zero with a non-empty search
   * means every node on screen is dimmed, which without a message of its
   * own looks exactly like a broken map. Distinct from isFilteredEmpty:
   * search DIMS and filters REMOVE, so the two states need different
   * words — telling somebody to "adjust the search text" when their kind
   * filter is what emptied the canvas sends them to the wrong control.
   */
  searchMatchCount: number;
  /*
   * The drawn nodes that match the search, in reading order - top to
   * bottom, then left to right - which is the order the map's "next match"
   * visits them in. Empty with no search.
   */
  searchMatchNodeIds: Array<string>;
  /*
   * How many drawn nodes the health filter actually asked for (the rest
   * of the drawn nodes are dimmed context neighbours). Zero with an
   * active filter is the "nothing needs attention" state — which is good
   * news, and therefore has to be SAID rather than shown as an empty
   * canvas.
   */
  healthMatchCount: number;
  /** True when the health control is narrowed to anything but "All". */
  isHealthFilterActive: boolean;
  /*
   * How many nodes survived the KIND filter, before health was applied.
   * Zero means the kind (or VLAN) filters are what emptied the canvas —
   * which needs a different message from "nothing needs attention",
   * because pointing somebody at the health control when their node-type
   * filter is the cause sends them to the wrong switch.
   */
  kindFilteredNodeCount: number;
}

export const kindOfNode: (node: NetworkTopologyNode) => TopologyNodeKind = (
  node: NetworkTopologyNode,
): TopologyNodeKind => {
  if (isEndpointNode(node)) {
    return "endpoint";
  }
  return node.isManaged ? "device" : "unmanaged";
};

export const ALL_NODE_KINDS: ReadonlySet<TopologyNodeKind> =
  new Set<TopologyNodeKind>(["device", "unmanaged", "endpoint"]);

const tooltipForNode: (node: NetworkTopologyNode) => string = (
  node: NetworkTopologyNode,
): string => {
  if (isEndpointNode(node)) {
    return endpointTooltipForNode(node);
  }
  const vendorSummary: string = [node.vendor, node.deviceModel]
    .filter(Boolean)
    .join(" ");
  const hasInterfaceCounts: boolean =
    node.interfacesUp !== undefined || node.interfacesDown !== undefined;
  const interfacesSummary: string = hasInterfaceCounts
    ? `${node.interfacesUp ?? 0} up / ${node.interfacesDown ?? 0} down`
    : "";
  /*
   * "core-1 (Switch, up)" — the role leads because the shape is what the
   * reader is trying to confirm when they hover. An unclassified node
   * simply omits it and reads exactly as it always did.
   */
  const descriptor: string = [
    isUnclassifiedNode(node) ? undefined : roleLabelForNode(node),
    node.status,
    node.isManaged ? undefined : "unmanaged",
  ]
    .filter(Boolean)
    .join(", ");
  return `${node.name} (${descriptor})${
    vendorSummary ? ` — ${vendorSummary}` : ""
  }${interfacesSummary ? ` — ${interfacesSummary}` : ""}`;
};

/*
 * The sentence the device pages give a Pending whose bound monitor nothing
 * checks, for a node drawn "unknown" for that reason (monitorNotCheckedForNode).
 */
export const statusNoteForNode: (
  node: NetworkTopologyNode,
) => string | undefined = (node: NetworkTopologyNode): string | undefined => {
  const notChecked: NetworkTopologyMonitorNotChecked | undefined =
    monitorNotCheckedForNode(node);

  if (!notChecked) {
    return undefined;
  }

  const qualifier: MonitorNotCheckedQualifier | null =
    getMonitorNotCheckedQualifier(notChecked.reason);

  return qualifier ? qualifier.pendingTooltip : undefined;
};

const NO_NODE_IDS: ReadonlySet<string> = new Set<string>();

/*
 * The leaf-block combs for the nodes actually drawn, from where they are
 * drawn: only links between two drawn nodes can hang from one.
 */
const buildConnectorsFor: (
  input: TopologyViewModelInput,
  nodeViews: ReadonlyArray<TopologyNodeView>,
  placedNodeIds: ReadonlySet<string>,
) => LeafBlockConnectors = (
  input: TopologyViewModelInput,
  nodeViews: ReadonlyArray<TopologyNodeView>,
  placedNodeIds: ReadonlySet<string>,
): LeafBlockConnectors => {
  if (
    !input.leafBlocks ||
    input.leafBlocks.length === 0 ||
    !input.layoutPositions
  ) {
    return EMPTY_LEAF_BLOCK_CONNECTORS;
  }
  const drawnPositions: Map<string, TopologyPoint> = new Map<
    string,
    TopologyPoint
  >();
  for (const view of nodeViews) {
    drawnPositions.set(view.id, { x: view.x, y: view.y });
  }
  const drawnEdgeKeys: Set<string> = new Set<string>();
  for (const edge of input.edges || []) {
    if (
      edge &&
      placedNodeIds.has(edge.fromNodeId) &&
      placedNodeIds.has(edge.toNodeId)
    ) {
      drawnEdgeKeys.add(edgeKeyForEdge(edge));
    }
  }
  return buildLeafBlockConnectors({
    leafBlocks: input.leafBlocks,
    basePositions: input.layoutPositions,
    drawnPositions: drawnPositions,
    drawnEdgeKeys: drawnEdgeKeys,
  });
};

// The dash an FDB-learned link is drawn with.
const LEARNED_LINK_DASH: string = "3 3";

/*
 * The views of the leaf-block combs whose links are drawn. A comb none of
 * whose links survived the filters is not drawn: it would be wiring to
 * nothing.
 */
const buildCombViews: (
  combs: ReadonlyArray<LeafBlockComb>,
  edgeViews: ReadonlyArray<TopologyEdgeView>,
) => Array<TopologyCombView> = (
  combs: ReadonlyArray<LeafBlockComb>,
  edgeViews: ReadonlyArray<TopologyEdgeView>,
): Array<TopologyCombView> => {
  if (combs.length === 0) {
    return [];
  }
  const edgeViewByKey: Map<string, TopologyEdgeView> = new Map<
    string,
    TopologyEdgeView
  >();
  for (const edgeView of edgeViews) {
    if (edgeView.isOnComb) {
      edgeViewByKey.set(edgeView.key, edgeView);
    }
  }

  const views: Array<TopologyCombView> = [];
  for (const comb of combs) {
    const links: Array<TopologyEdgeView> = [];
    for (const edgeKey of comb.edgeKeys) {
      const edgeView: TopologyEdgeView | undefined = edgeViewByKey.get(edgeKey);
      if (edgeView) {
        links.push(edgeView);
      }
    }
    if (links.length === 0) {
      continue;
    }
    const firstState: NetworkLinkState = links[0]!.state;
    const sharesOneState: boolean = links.every(
      (link: TopologyEdgeView): boolean => {
        return link.state === firstState;
      },
    );
    const isAllLearned: boolean = links.every(
      (link: TopologyEdgeView): boolean => {
        return link.strokeDashArray === LEARNED_LINK_DASH;
      },
    );
    views.push({
      key: comb.key,
      parentId: comb.parentId,
      segments: comb.segments,
      color: sharesOneState
        ? LINK_STATE_COLORS[firstState]
        : LINK_STATE_COLORS.healthy,
      strokeDashArray: isAllLearned ? LEARNED_LINK_DASH : undefined,
      isDimmed: links.every((link: TopologyEdgeView): boolean => {
        return link.isDimmed;
      }),
    });
  }
  return views;
};

/**
 * Build the render descriptors for one frame of the graph.
 *
 * Filtering removes nodes outright; search only dims them, because
 * hiding a device the moment its name stops matching would also remove
 * the links that explain where it sits. Edges are dimmed WITH their
 * nodes — searching used to dim nodes only, so a filtered map was a
 * legible handful of devices behind an unchanged hairball of lines.
 *
 * The health filter is the third of the three and behaves like the kind
 * filter (it REMOVES), with one concession: a match's directly-linked
 * network neighbours stay on the map, dimmed, so three dead switches read
 * as three dead switches somewhere rather than as three loose dots. The
 * kind filter is applied FIRST and constrains it — a health filter must
 * never put back a node type the user switched off.
 */
export const buildTopologyViewModel: (
  input: TopologyViewModelInput,
) => TopologyViewModel = (input: TopologyViewModelInput): TopologyViewModel => {
  const searchText: string = (input.searchText || "").trim();
  const hasFocus: boolean = input.focusNodeIds.size > 0;
  const searchContextNodeIds: ReadonlySet<string> =
    input.searchContextNodeIds || NO_NODE_IDS;

  const visibleNodes: Array<NetworkTopologyNode> = [];
  const nodeById: Map<string, NetworkTopologyNode> = new Map<
    string,
    NetworkTopologyNode
  >();
  for (const node of input.nodes || []) {
    if (!node || typeof node.id !== "string") {
      continue;
    }
    nodeById.set(node.id, node);
    if (input.visibleKinds.has(kindOfNode(node))) {
      visibleNodes.push(node);
    }
  }

  /*
   * Health runs against the KIND-FILTERED set: the ids that survived the
   * kind filter are the only ones eligible to match or to be pulled back
   * in as context.
   */
  const eligibleNodeIds: Set<string> = new Set<string>(
    visibleNodes.map((node: NetworkTopologyNode): string => {
      return node.id;
    }),
  );
  const healthVisibility: TopologyHealthVisibility = resolveHealthVisibility({
    nodes: input.nodes || [],
    edges: input.edges || [],
    mode: input.healthFilterMode || "all",
    eligibleNodeIds: eligibleNodeIds,
  });
  const healthFilterIsActive: boolean = isHealthFilterActive(
    input.healthFilterMode || "all",
  );

  const dimmedNodeIds: Set<string> = new Set<string>();
  const nodeViews: Array<TopologyNodeView> = [];
  const searchMatches: Array<TopologyNodeView> = [];
  let searchMatchCount: number = 0;
  let healthMatchCount: number = 0;

  for (const node of visibleNodes) {
    if (healthFilterIsActive && !healthVisibility.visibleNodeIds.has(node.id)) {
      continue;
    }
    const point: TopologyPoint | undefined = input.positions.get(node.id);
    if (!point) {
      continue;
    }
    const kind: TopologyNodeKind = kindOfNode(node);
    const matchesSearch: boolean =
      !searchText || nodeMatchesSearch(node, searchText);
    if (matchesSearch) {
      searchMatchCount++;
    }
    const inFocus: boolean = !hasFocus || input.focusNodeIds.has(node.id);
    /*
     * A context neighbour is dimmed for the same reason a search miss is:
     * it is on the map to be looked PAST. Folding it into the same flag
     * keeps one dimming rule rather than two that have to agree.
     */
    const isHealthMatch: boolean = healthVisibility.matchedNodeIds.has(node.id);
    if (isHealthMatch) {
      healthMatchCount++;
    }
    /*
     * A node on the path down to a match is kept bright with the match: the
     * search answers "where is it", and in a hierarchy that is the path.
     */
    const isSearchContext: boolean =
      !matchesSearch && searchContextNodeIds.has(node.id);
    const isDimmed: boolean =
      (!matchesSearch && !isSearchContext) ||
      !inFocus ||
      (healthFilterIsActive && !isHealthMatch);
    if (isDimmed) {
      dimmedNodeIds.add(node.id);
    }

    const statusColor: string =
      NODE_STATUS_COLORS[node.status] || NODE_STATUS_COLORS.unknown;
    const hasInterfaceCounts: boolean =
      node.interfacesUp !== undefined || node.interfacesDown !== undefined;
    const icon: NetworkDeviceRoleIcon | undefined = iconForNode(node);

    nodeViews.push({
      id: node.id,
      x: point.x,
      y: point.y,
      kind: kind,
      role: roleOfNode(node),
      roleLabel: roleLabelForNode(node),
      status: node.status,
      fill:
        kind === "endpoint"
          ? ENDPOINT_NODE_FILL
          : node.isManaged
            ? statusColor
            : "var(--ou-surface-primary, #ffffff)",
      stroke: kind === "endpoint" ? ENDPOINT_NODE_STROKE : statusColor,
      // A dashed outline is what says "we did not discover this one".
      strokeDashArray: kind === "unmanaged" ? "4 3" : undefined,
      footprint: footprintForNode(node),
      labelLines: labelLinesForNode(node),
      hasSecondaryLabelLine: hasSecondaryLabelLine(node),
      badge:
        !icon && kind !== "endpoint" && hasInterfaceCounts
          ? `${node.interfacesUp ?? 0}/${node.interfacesDown ?? 0}`
          : undefined,
      icon: icon,
      /*
       * White on a status fill. A peer is drawn hollow, so its icon takes
       * the outline's colour; an endpoint's light violet takes a dark one.
       */
      iconColor:
        kind === "unmanaged"
          ? statusColor
          : kind === "endpoint"
            ? ENDPOINT_NODE_ICON_COLOR
            : TOPOLOGY_DRAWING_STYLE.iconOnFillColor,
      isDimmed: isDimmed,
      isSelected: input.selectedNodeId === node.id,
      isPinned: input.pinnedNodeIds.has(node.id),
      isLocated: Boolean(
        input.locatedNodeId && input.locatedNodeId === node.id,
      ),
      health: healthVisibility.stateByNodeId.get(node.id) || "unknown",
      isHealthMatch: isHealthMatch,
      ariaLabel: accessibleLabelForNode(node),
      tooltip: tooltipForNode(node),
      statusNote: statusNoteForNode(node),
      testId: `network-topology-node-${node.id}`,
    });
    if (searchText && matchesSearch) {
      searchMatches.push(nodeViews[nodeViews.length - 1]!);
    }
  }

  /*
   * Reading order: top to bottom, then left to right, then id - so "next
   * match" walks the map the way the eye does, and the same matches always
   * come in the same order.
   */
  searchMatches.sort((a: TopologyNodeView, b: TopologyNodeView): number => {
    if (a.y !== b.y) {
      return a.y - b.y;
    }
    if (a.x !== b.x) {
      return a.x - b.x;
    }
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  });

  const placedNodeIds: Set<string> = new Set<string>(
    nodeViews.map((view: TopologyNodeView): string => {
      return view.id;
    }),
  );

  const connectors: LeafBlockConnectors = buildConnectorsFor(
    input,
    nodeViews,
    placedNodeIds,
  );

  const edgeViews: Array<TopologyEdgeView> = [];
  for (const edge of input.edges || []) {
    if (!edge) {
      continue;
    }
    if (
      !placedNodeIds.has(edge.fromNodeId) ||
      !placedNodeIds.has(edge.toNodeId)
    ) {
      continue;
    }
    const from: TopologyPoint = input.positions.get(edge.fromNodeId)!;
    const to: TopologyPoint = input.positions.get(edge.toNodeId)!;
    const state: NetworkLinkState = linkStateForEdge(edge);
    const key: string = edgeKeyForEdge(edge);
    // A link hanging from a leaf block's comb is drawn as its stub.
    const stub: TopologyConnectorSegment | undefined =
      connectors.stubByEdgeKey.get(key);

    edgeViews.push({
      key: key,
      fromNodeId: edge.fromNodeId,
      toNodeId: edge.toNodeId,
      x1: stub ? stub.x1 : from.x,
      y1: stub ? stub.y1 : from.y,
      x2: stub ? stub.x2 : to.x,
      y2: stub ? stub.y2 : to.y,
      state: state,
      color: LINK_STATE_COLORS[state],
      strokeWidth: edgeStrokeWidthForEdge(edge),
      /*
       * Dash precedence: an operationally-down link keeps its long
       * warning dash; otherwise an FDB attachment gets a short dash so it
       * reads as learned rather than cabled.
       */
      strokeDashArray:
        state === "down"
          ? "6 4"
          : isFdbEdge(edge)
            ? LEARNED_LINK_DASH
            : undefined,
      isDimmed:
        dimmedNodeIds.has(edge.fromNodeId) || dimmedNodeIds.has(edge.toNodeId),
      isSelected: input.selectedEdgeKey === key,
      isOnComb: Boolean(stub),
      ariaLabel: accessibleLabelForEdge(
        edge,
        nodeById.get(edge.fromNodeId)?.name,
        nodeById.get(edge.toNodeId)?.name,
      ),
      testId: `network-topology-edge-${key}`,
    });
  }

  const totalNodeCount: number = nodeById.size;
  return {
    nodes: nodeViews,
    edges: edgeViews,
    combs: buildCombViews(connectors.combs, edgeViews),
    visibleNodeCount: nodeViews.length,
    totalNodeCount: totalNodeCount,
    isFilteredEmpty: totalNodeCount > 0 && nodeViews.length === 0,
    searchMatchCount: searchMatchCount,
    searchMatchNodeIds: searchMatches.map((view: TopologyNodeView): string => {
      return view.id;
    }),
    healthMatchCount: healthMatchCount,
    isHealthFilterActive: healthFilterIsActive,
    kindFilteredNodeCount: eligibleNodeIds.size,
  };
};

/**
 * A fingerprint of the graph's SHAPE — ids and links, nothing else.
 *
 * Used as the layout memo key so a poll that only changes an interface
 * counter or a status does not recompute (and therefore visibly reshuffle
 * nothing, but still burn the frame budget on) the whole layout.
 */
export const topologyStructuralSignature: (
  nodes: Array<NetworkTopologyNode>,
  edges: Array<NetworkTopologyEdge>,
) => string = (
  nodes: Array<NetworkTopologyNode>,
  edges: Array<NetworkTopologyEdge>,
): string => {
  const nodeIds: Array<string> = [];
  for (const node of nodes || []) {
    if (node && typeof node.id === "string") {
      nodeIds.push(node.id);
    }
  }
  const edgeKeys: Array<string> = [];
  for (const edge of edges || []) {
    if (edge && edge.fromNodeId && edge.toNodeId) {
      edgeKeys.push(edgeKeyForEdge(edge));
    }
  }
  // Sorted so a reordered response produces the same signature.
  nodeIds.sort();
  edgeKeys.sort();
  return `${nodeIds.join(",")}|${edgeKeys.join(",")}`;
};
