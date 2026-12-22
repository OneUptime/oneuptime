import {
  NetworkQuickAction,
  getNetworkQuickActionRoute,
} from "../Network/NetworkQuickActions";
import NetworkDeviceGraph from "./NetworkDeviceGraph";
import OneUptimeDate from "Common/Types/Date";
import NetworkTopologyToolbar from "./NetworkTopologyToolbar";
import {
  canChangeProjectDefaultLayout,
  fetchProjectDefaultLayout,
  saveProjectDefaultLayout,
} from "./NetworkTopologyDefaultLayout";
import NetworkTopologyEmptyState from "./NetworkTopologyEmptyState";
import NetworkDeviceDetailPanel from "./NetworkDeviceDetailPanel";
import AddNeighborToMonitoringModal from "./AddNeighborToMonitoringModal";
import { isAdoptableNode } from "./AdoptNeighborUtil";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkDeviceDiagnostic from "Common/Models/DatabaseModels/NetworkDeviceDiagnostic";
import NetworkEndpoint from "Common/Models/DatabaseModels/NetworkEndpoint";
import AddDiscoveredDevicesDialog from "../NetworkDevice/DiscoveredDevices/AddDiscoveredDevicesDialog";
import { showEverythingOnMap } from "../NetworkDevice/DiscoveredDevices/DiscoveredDeviceApi";
import {
  DiscoveredDeviceItem,
  getDiscoveredDeviceItemForNode,
} from "../NetworkDevice/DiscoveredDevices/DiscoveredDeviceItems";
import useDiscoveredDeviceCount from "../NetworkDevice/DiscoveredDevices/useDiscoveredDeviceCount";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import NetworkLinkDetailPanel from "./NetworkLinkDetailPanel";
import { edgeKeyForEdge } from "./NetworkTopologyMeta";
import {
  ALL_NODE_KINDS,
  TopologyNodeKind,
  kindOfNode,
} from "./NetworkTopologyViewModel";
import { StatusChipOption } from "../Filters/StatusChipGroup";
import {
  TopologyHealthFilterMode,
  TopologyHealthSummary,
  buildHealthFilterOptions,
  healthCountForMode,
  summarizeTopologyHealth,
} from "./TopologyHealthFilter";
import {
  ArrangementPersistence,
  PositionOverrides,
  TopologyLayoutMode,
  TopologyOverrideStorage,
  createArrangementPersistence,
  positionOverridesStorageKey,
  prunePositionOverrides,
} from "./TopologyPositionOverrides";
import { isEndpointNode } from "../NetworkDevice/EndpointNodeUtil";
import {
  TopologyHierarchy,
  TopologyLayoutModel,
} from "../NetworkDevice/TopologyLayout";
import {
  collapsedBranchesStorageKey,
  countDescendants,
  hasBranch,
  pruneCollapsedBranches,
  readCollapsedBranches,
  writeCollapsedBranches,
} from "./TopologyBranches";
import { exportNetworkTopologyAsPdf } from "./Export/NetworkTopologyPdfExport";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import {
  TopologyLinkRuleWarning,
  TopologyLinkRuleWarningSite,
  describeSiteListToggle,
  describeWarningSite,
  hiddenSiteCount,
  parseLinkRuleWarnings,
} from "./LinkRuleWarningUtil";
import NetworkTopology, {
  NetworkTopologyEdge,
  NetworkTopologyNode,
} from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";
import Card from "Common/UI/Components/Card/Card";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Link from "Common/UI/Components/Link/Link";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import NetworkTopologySuppression from "Common/Models/DatabaseModels/NetworkTopologySuppression";
import ProjectUtil from "Common/UI/Utils/Project";
import { Logger } from "Common/UI/Utils/Logger";
import useTranslateValue from "Common/UI/Utils/Translation";
import { APP_API_URL } from "Common/UI/Config";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ErrorSentence, {
  ErrorInSentence,
} from "Common/UI/Components/ErrorMessage/ErrorSentence";

/*
 * Self-contained live network topology view: fetch + auto-refresh + search
 * + graph + node/link detail panels. Rendered from two entry points — the
 * Network Devices section (the network engineer's home) and the Topology
 * page's Network tab (the unified maps hub) — so the fetch/render logic
 * lives here once. The topology endpoint is polled every 60 seconds while
 * the tab is shown; background refreshes swap data in place without a
 * loader, and the graph's internal pan/zoom state keeps the viewport where
 * the user left it.
 */

export interface ComponentProps {
  /*
   * Scope the topology to one network site's devices. Omitted, the whole
   * project's map is shown.
   */
  siteId?: string | undefined;
  /*
   * The layout the view opens on when the project has no default layout of
   * its own (issue #5378: Project.defaultNetworkTopologyLayout, which wins
   * wherever the map is shown). The user can switch between force, tiered,
   * radial, star and parent-child from the toolbar afterwards, for as long
   * as they look.
   */
  layoutMode?: TopologyLayoutMode | undefined;
  /*
   * Where the scoped site sits in the hierarchy, top first ("North
   * America", "East", "Store 1042"). Names the exported PDF; omitted for
   * the map of every device in the project.
   */
  scopeNames?: Array<string> | undefined;
  /*
   * How many devices and peers the map holds, each time it is read: what is
   * around the map can stop talking about it when there is nothing on it
   * (the explorer's "every device in one map" note).
   */
  onNodeCountChange?: ((nodeCount: number) => void) | undefined;
}

/*
 * NetworkTopology plus the endpoint-loss indicators the topology endpoint
 * reports alongside the graph.
 */
interface TopologyViewData extends NetworkTopology {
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

const EMPTY_TOPOLOGY: TopologyViewData = { nodes: [], edges: [] };

const REFRESH_INTERVAL_MS: number = 60 * 1000;

// Sentinel for the VLAN filter's default "show everything" option.
const ALL_VLANS: string = "all";

// Narrow an untyped API payload into a NetworkTopology, dropping malformed rows.
const parseTopologyResponse: (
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

const NetworkTopologyLiveView: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();
  const [topology, setTopology] = useState<TopologyViewData>(EMPTY_TOPOLOGY);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [lastUpdated, setLastUpdated] = useState<Date | null>(null);
  const [searchText, setSearchText] = useState<string>("");
  const [selectedVlan, setSelectedVlan] = useState<string>(ALL_VLANS);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [selectedEdgeKey, setSelectedEdgeKey] = useState<string | null>(null);
  const [suppressionError, setSuppressionError] = useState<string>("");
  /*
   * The unmanaged neighbour the "Add to Monitoring" dialog is open for.
   * Held as the node rather than as a boolean so the dialog is mounted only
   * once it has something to pre-fill from — its form reads its initial
   * values exactly once, on the render in which it first appears.
   */
  const [nodeToAdopt, setNodeToAdopt] = useState<NetworkTopologyNode | null>(
    null,
  );
  /*
   * The discovered device (an endpoint node) the Discovered Devices list's
   * Add to monitoring is open for (issue #5775): the discovery import's own
   * dialog, for the one device.
   */
  const [endpointToAdd, setEndpointToAdd] =
    useState<DiscoveredDeviceItem | null>(null);
  /*
   * How many discovered devices are not monitored, for the button to their
   * list: read again whenever the map changes what is monitored or hidden.
   */
  const [discoveredCountKey, setDiscoveredCountKey] = useState<number>(0);
  const canReadDiscoveredDevices: boolean = PermissionGate.check(
    new NetworkEndpoint(),
    ModelAction.Read,
  ).isAllowed;
  const discoveredCount: number | null = useDiscoveredDeviceCount({
    siteId: props.siteId,
    isEnabled: canReadDiscoveredDevices,
    refreshKey: discoveredCountKey,
  });
  /*
   * Issue #5378: the layout the project opens its network maps on, so the
   * whole team reads the network the same way. undefined until it has been
   * read - the map waits for it rather than drawing one layout and jumping
   * to another - and null when the project has chosen none, or it could not
   * be read: the map then opens on its own default, as it always did.
   */
  const [projectDefaultLayout, setProjectDefaultLayout] = useState<
    TopologyLayoutMode | null | undefined
  >(undefined);
  /*
   * The layout picked on this visit, if any. Never remembered: the next
   * visit opens on the default again, which is how a reader gets back to
   * the team's picture without a control of its own.
   */
  const [chosenLayoutMode, setChosenLayoutMode] =
    useState<TopologyLayoutMode | null>(null);
  const [isSavingDefaultLayout, setIsSavingDefaultLayout] =
    useState<boolean>(false);
  const [defaultLayoutError, setDefaultLayoutError] = useState<string>("");
  const defaultLayoutMode: TopologyLayoutMode =
    projectDefaultLayout || props.layoutMode || "force";
  const layoutMode: TopologyLayoutMode = chosenLayoutMode || defaultLayoutMode;
  const [visibleKinds, setVisibleKinds] =
    useState<ReadonlySet<TopologyNodeKind> | null>(null);
  /*
   * Issue #3261: which health states the map is narrowed to. Opens on
   * "all" — a map that hid two thirds of the network before anybody asked
   * it to would be a different feature.
   */
  const [healthFilterMode, setHealthFilterMode] =
    useState<TopologyHealthFilterMode>("all");
  /*
   * Node positions the user established by dragging. Owned here rather
   * than in the graph so they survive the graph remounting, and — more
   * importantly — so pruning runs against the UNFILTERED node set.
   * Pruning against the VLAN-filtered set would throw away the
   * arrangement of every endpoint outside the selected VLAN the moment
   * somebody touched the dropdown.
   */
  const [positionOverrides, setPositionOverrides] = useState<PositionOverrides>(
    new Map(),
  );
  /*
   * Issue #6606: the device whose branch the map is narrowed to, from the
   * drawer's "Show only this branch". Never remembered: the next visit
   * opens on the whole map.
   */
  const [focusedBranchNodeId, setFocusedBranchNodeId] = useState<string | null>(
    null,
  );
  /*
   * Issue #6606: the map drawn as computed, with the dragged positions kept
   * aside. Never remembered either: a custom layout is the one a reader
   * comes back to.
   */
  const [isShowingOriginalLayout, setIsShowingOriginalLayout] =
    useState<boolean>(false);
  // Goes up by one for every Enter in the search box (issue #6606).
  const [locateNextMatchRequest, setLocateNextMatchRequest] =
    useState<number>(0);
  /*
   * The hierarchy the parent-child layout drew, as the graph reported it:
   * the drawer offers "Show only this branch" for a device with something
   * below it.
   */
  const [layoutHierarchy, setLayoutHierarchy] = useState<
    TopologyHierarchy | undefined
  >(undefined);
  // Issue #4616: the PDF export, which runs in the browser and can take a moment.
  const [isExporting, setIsExporting] = useState<boolean>(false);
  const [exportError, setExportError] = useState<string>("");
  /*
   * The layout the graph is drawing, as it reported it. The export draws
   * from this rather than recomputing it, so the PDF is the map on screen
   * even when a poll has changed something the layout is not redrawn for.
   */
  const layoutModelRef: React.MutableRefObject<TopologyLayoutModel | null> =
    useRef<TopologyLayoutModel | null>(null);

  // A background poll must not clobber the view if the component is gone.
  const isMounted: React.MutableRefObject<boolean> = useRef<boolean>(true);
  useEffect(() => {
    isMounted.current = true;
    return () => {
      isMounted.current = false;
    };
  }, []);

  /*
   * Read the project's default layout alongside the first topology fetch.
   * A failure is not the reader's problem: the map opens on its own default
   * and the reason goes to the console.
   */
  useEffect(() => {
    fetchProjectDefaultLayout()
      .then((layout: TopologyLayoutMode | null) => {
        if (isMounted.current) {
          setProjectDefaultLayout(layout);
        }
      })
      .catch((err: unknown) => {
        Logger.error(
          `Could not read the project's default network topology layout: ${API.getFriendlyMessage(err)}`,
        );
        if (isMounted.current) {
          setProjectDefaultLayout(null);
        }
      });
  }, []);

  const fetchTopology: (isBackgroundRefresh: boolean) => Promise<void> =
    useCallback(
      async (isBackgroundRefresh: boolean): Promise<void> => {
        if (!isBackgroundRefresh) {
          setIsLoading(true);
          setError("");
        }

        try {
          const url: URL = URL.fromString(APP_API_URL.toString()).addRoute(
            "/network-device/topology",
          );

          /*
           * Project scoping is attached automatically via the tenantid header
           * that ModelAPI.getCommonHeaders() sets from the current project.
           */
          const requestBody: JSONObject = {
            projectId: ProjectUtil.getCurrentProjectId()?.toString(),
          };
          if (props.siteId) {
            // Scope the graph to one site's devices (plus their endpoints).
            requestBody["siteId"] = props.siteId;
          }

          const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
            await API.post<JSONObject>({
              url,
              data: requestBody,
              headers: { ...ModelAPI.getCommonHeaders() },
            });

          if (response instanceof HTTPErrorResponse) {
            throw response;
          }

          if (isMounted.current) {
            setTopology(parseTopologyResponse(response.data));
            setLastUpdated(new Date());
            setError("");
          }
        } catch (err) {
          /*
           * A failed background poll keeps showing the last good graph —
           * explain that it could not be refreshed without removing the map.
           */
          if (isMounted.current) {
            setError(API.getFriendlyMessage(err));
          }
        }

        if (isMounted.current && !isBackgroundRefresh) {
          setIsLoading(false);
        }
      },
      [props.siteId],
    );

  useEffect(() => {
    fetchTopology(false).catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, [fetchTopology]);

  /*
   * Auto-refresh: the graph preserves its viewport across data swaps. Each
   * read builds the site's whole graph on the server, so it runs only while
   * the tab is shown (#12441): none while it is hidden, one on coming back,
   * and never on top of a read still running.
   */
  useVisibilityAwareInterval((): Promise<void> => {
    return fetchTopology(true).catch(() => {
      // Background refresh failures are non-fatal; keep the last graph.
    });
  }, REFRESH_INTERVAL_MS);

  /*
   * Hiding and restoring nodes. Both refetch rather than mutating local
   * state: suppression is a project-wide fact resolved server-side, and
   * guessing at the result here would show this user a map nobody else has.
   */
  const hideNode: (node: NetworkTopologyNode) => void = useCallback(
    (node: NetworkTopologyNode): void => {
      const suppression: NetworkTopologySuppression =
        new NetworkTopologySuppression();
      suppression.projectId = ProjectUtil.getCurrentProjectId()!;
      suppression.nodeKey = node.id;
      suppression.nodeName = node.name;

      setSuppressionError("");
      setSelectedNodeId(null);

      ModelAPI.create<NetworkTopologySuppression>({
        model: suppression,
        modelType: NetworkTopologySuppression,
      })
        .then(() => {
          setDiscoveredCountKey((key: number): number => {
            return key + 1;
          });
          return fetchTopology(true);
        })
        .catch((err: Error) => {
          setSuppressionError(API.getFriendlyMessage(err));
        });
    },
    [fetchTopology],
  );

  /*
   * Whether this user may create a device at all. Checked here rather than
   * inside the panel so the action is simply absent for a viewer, instead of
   * opening a form that renders as a permission error — and hidden, not
   * disabled, when the gate has nothing honest to say (the permission
   * snapshot lands on a response header, so it is empty for the first paint
   * after a login or a project switch).
   */
  const canCreateDevice: boolean = PermissionGate.check(
    new NetworkDevice(),
    ModelAction.Create,
  ).isAllowed;

  /*
   * Same rule for the drawer's Ping / Traceroute buttons: an operator who
   * may not create a diagnostic row gets no button, not a button that fails.
   */
  const canRunDiagnostics: boolean = PermissionGate.check(
    new NetworkDeviceDiagnostic(),
    ModelAction.Create,
  ).isAllowed;

  /*
   * Every hidden node shown again, in one request (issue #5775): it used to
   * delete the project's hidden nodes one request at a time, which a few
   * thousand devices hidden from the Discovered Devices list would have made
   * minutes.
   */
  const restoreAllHiddenNodes: () => void = useCallback((): void => {
    setSuppressionError("");

    showEverythingOnMap()
      .then(() => {
        setDiscoveredCountKey((key: number): number => {
          return key + 1;
        });
        return fetchTopology(true);
      })
      .catch((err: unknown) => {
        setSuppressionError(API.getFriendlyMessage(err));
      });
  }, [fetchTopology]);

  /*
   * VLAN filter options: the distinct VLANs the current payload's endpoint
   * nodes carry, plus the "All VLANs" default. Device and unmanaged nodes
   * never contribute — only discovered endpoints know their VLAN.
   */
  const vlanOptions: Array<DropdownOption> = useMemo(() => {
    const vlanIds: Set<number> = new Set<number>();
    for (const node of topology.nodes) {
      if (isEndpointNode(node) && typeof node.vlanId === "number") {
        vlanIds.add(node.vlanId);
      }
    }
    const sorted: Array<number> = Array.from(vlanIds).sort(
      (a: number, b: number) => {
        return a - b;
      },
    );
    return [
      {
        value: ALL_VLANS,
        label: translateString("All VLANs") || "",
      },
      ...sorted.map((vlanId: number): DropdownOption => {
        return {
          value: vlanId.toString(),
          label: translator.translateTemplate("VLAN {{vlanId}}", {
            vlanId: vlanId,
          }),
        };
      }),
    ];
  }, [topology, translateString, translator.language]);

  /*
   * If the selected VLAN disappears from a refresh (its endpoints aged
   * out), fall back to All VLANs — otherwise the filter would keep hiding
   * every endpoint while the dropdown claims "All VLANs", with no way to
   * clear it once the dropdown unmounts.
   */
  useEffect(() => {
    if (
      selectedVlan !== ALL_VLANS &&
      !vlanOptions.some((option: DropdownOption) => {
        return option.value === selectedVlan;
      })
    ) {
      setSelectedVlan(ALL_VLANS);
    }
  }, [vlanOptions, selectedVlan]);

  /*
   * The topology the graph and panels actually see. A selected VLAN hides
   * endpoint nodes outside it (including endpoints with no known VLAN) and
   * the FDB edges that hang off them; device and unmanaged nodes are never
   * hidden, so the physical fabric stays visible for context.
   */
  const visibleTopology: TopologyViewData = useMemo(() => {
    if (selectedVlan === ALL_VLANS) {
      return topology;
    }
    const selectedVlanId: number = Number(selectedVlan);
    const hiddenNodeIds: Set<string> = new Set<string>();
    for (const node of topology.nodes) {
      if (isEndpointNode(node) && node.vlanId !== selectedVlanId) {
        hiddenNodeIds.add(node.id);
      }
    }
    if (hiddenNodeIds.size === 0) {
      return topology;
    }
    return {
      ...topology,
      nodes: topology.nodes.filter((node: NetworkTopologyNode) => {
        return !hiddenNodeIds.has(node.id);
      }),
      edges: topology.edges.filter((edge: NetworkTopologyEdge) => {
        return (
          !hiddenNodeIds.has(edge.fromNodeId) &&
          !hiddenNodeIds.has(edge.toNodeId)
        );
      }),
    };
  }, [topology, selectedVlan]);

  const nodeById: Map<string, NetworkTopologyNode> = useMemo(() => {
    const map: Map<string, NetworkTopologyNode> = new Map<
      string,
      NetworkTopologyNode
    >();
    for (const node of visibleTopology.nodes) {
      map.set(node.id, node);
    }
    return map;
  }, [visibleTopology]);

  /*
   * Which node kinds exist in this payload at all. The kind filters only
   * offer what is actually there — a checkbox for "endpoints" on a
   * network that has none is noise.
   */
  const availableKinds: Set<TopologyNodeKind> = useMemo(() => {
    const kinds: Set<TopologyNodeKind> = new Set<TopologyNodeKind>();
    for (const node of topology.nodes) {
      kinds.add(kindOfNode(node));
    }
    return kinds;
  }, [topology]);

  const effectiveVisibleKinds: ReadonlySet<TopologyNodeKind> =
    visibleKinds || ALL_NODE_KINDS;

  /*
   * The counts on the health chips describe what is ON THE MAP, not what
   * came back from the endpoint: they are computed after the VLAN filter
   * and after the kind filter, in that order, because a chip claiming
   * "3 down" over a map showing none of them is worse than no chip at
   * all.
   */
  const healthSummary: TopologyHealthSummary = useMemo(() => {
    return summarizeTopologyHealth(
      visibleTopology.nodes.filter((node: NetworkTopologyNode) => {
        return effectiveVisibleKinds.has(kindOfNode(node));
      }),
      visibleTopology.edges,
    );
  }, [visibleTopology, effectiveVisibleKinds]);

  const healthFilterMatchCount: number = healthCountForMode(
    healthSummary,
    healthFilterMode,
  );
  const healthChipOptions: Array<StatusChipOption> = useMemo(() => {
    return buildHealthFilterOptions(healthSummary);
  }, [healthSummary]);

  /*
   * Whether the map draws anything at all. The export is offered only then:
   * a PDF of an empty frame is a file nobody asked for.
   */
  const hasNodesToExport: boolean =
    healthSummary.total > 0 &&
    (healthFilterMode === "all" || healthFilterMatchCount > 0);

  /*
   * Issue #5378: make a layout everyone's default, or clear the project's
   * default with null. The map on screen stays where it is either way - the
   * default decides where the map OPENS - so the layout being looked at is
   * pinned as this visit's choice before the default moves under it.
   */
  const canChangeDefaultLayout: boolean = canChangeProjectDefaultLayout();

  const saveDefaultLayout: (layout: TopologyLayoutMode | null) => void = (
    layout: TopologyLayoutMode | null,
  ): void => {
    if (isSavingDefaultLayout) {
      return;
    }
    setDefaultLayoutError("");
    setIsSavingDefaultLayout(true);
    setChosenLayoutMode(layoutMode);
    saveProjectDefaultLayout(layout)
      .then(() => {
        if (isMounted.current) {
          setProjectDefaultLayout(layout);
        }
      })
      .catch((err: unknown) => {
        Logger.error(
          `Could not change the project's default network topology layout: ${API.getFriendlyMessage(err)}`,
        );
        if (isMounted.current) {
          setDefaultLayoutError(
            translateString(
              "We couldn't change the default layout. Try again.",
            ) || "",
          );
        }
      })
      .finally(() => {
        if (isMounted.current) {
          setIsSavingDefaultLayout(false);
        }
      });
  };

  /*
   * Export what the reader is looking at: the same nodes after the VLAN
   * filter, the same layout and dragged positions, the same type, health and
   * search filters — and the whole map, not the part inside the viewport.
   */
  const exportPdf: () => void = (): void => {
    if (isExporting) {
      return;
    }
    setExportError("");
    setIsExporting(true);
    exportNetworkTopologyAsPdf({
      topology: visibleTopology,
      layoutModel: layoutModelRef.current || undefined,
      layoutMode: layoutMode,
      // The positions on screen: none while the original layout is shown.
      positionOverrides: isShowingOriginalLayout
        ? new Map()
        : positionOverrides,
      collapsedNodeIds: collapsedNodeIds,
      focusedBranchNodeId: focusedBranchNodeId,
      searchText: searchText,
      visibleKinds: effectiveVisibleKinds,
      availableKinds: availableKinds,
      healthFilterMode: healthFilterMode,
      vlanId: selectedVlan === ALL_VLANS ? null : Number(selectedVlan),
      projectName: ProjectUtil.getCurrentProject()?.name || undefined,
      scopeNames: props.scopeNames || [],
      notices: {
        isTruncated: topology.isTruncated,
        endpointsTruncated: topology.endpointsTruncated,
        droppedEndpointCount: topology.droppedEndpointCount,
        suppressedNodeCount: topology.suppressedNodeCount,
      },
    })
      .catch((err: unknown) => {
        /*
         * The reader is told in a sentence they can act on; the reason —
         * a library chunk that did not load, a page jsPDF refused — goes to
         * the console, where it can be diagnosed.
         */
        Logger.error(
          `Could not export the network topology as a PDF: ${API.getFriendlyMessage(err)}`,
        );
        if (isMounted.current) {
          setExportError(
            translateString("We couldn't create the PDF. Try again.") || "",
          );
        }
      })
      .finally(() => {
        if (isMounted.current) {
          setIsExporting(false);
        }
      });
  };

  /*
   * ------------------------------------------------------------------
   * Saved arrangements
   * ------------------------------------------------------------------
   */

  const overrideStorage: TopologyOverrideStorage | null = useMemo(() => {
    /*
     * Feature-detected rather than assumed: Safari in private mode throws
     * on access, and the module is written to work with no storage at all
     * so a saved arrangement is a bonus rather than a dependency.
     */
    try {
      return typeof window !== "undefined" && window.localStorage
        ? window.localStorage
        : null;
    } catch {
      return null;
    }
  }, []);

  /*
   * ------------------------------------------------------------------
   * Folded branches (issue #6606)
   * ------------------------------------------------------------------
   *
   * Remembered per browser and per site, like a custom layout, and written
   * as they change: a fold is one click, not a stream of drag frames, so
   * there is nothing to debounce.
   */
  const collapsedStorageKey: string = useMemo(() => {
    return collapsedBranchesStorageKey(
      ProjectUtil.getCurrentProjectId()?.toString() || "",
      props.siteId,
    );
  }, [props.siteId]);

  const [collapsedNodeIds, setCollapsedNodeIds] = useState<ReadonlySet<string>>(
    (): ReadonlySet<string> => {
      return readCollapsedBranches(overrideStorage, collapsedStorageKey);
    },
  );
  // The key the folds on screen were read from and are written back to.
  const collapsedKeyInUse: React.MutableRefObject<string> =
    useRef<string>(collapsedStorageKey);

  useEffect(() => {
    if (collapsedKeyInUse.current === collapsedStorageKey) {
      return;
    }
    collapsedKeyInUse.current = collapsedStorageKey;
    setCollapsedNodeIds(
      readCollapsedBranches(overrideStorage, collapsedStorageKey),
    );
  }, [collapsedStorageKey, overrideStorage]);

  const changeCollapsedNodeIds: (next: ReadonlySet<string>) => void =
    useCallback(
      (next: ReadonlySet<string>): void => {
        setCollapsedNodeIds(next);
        writeCollapsedBranches(
          overrideStorage,
          collapsedKeyInUse.current,
          next,
        );
      },
      [overrideStorage],
    );

  /*
   * Forget folds for devices that left the network - against the
   * unfiltered node set, and never before the first read, which would see
   * every fold as stale (see the same guard on dragged positions below).
   */
  useEffect(() => {
    if (topology.nodes.length === 0) {
      return;
    }
    const liveNodeIds: Set<string> = new Set<string>(
      topology.nodes.map((node: NetworkTopologyNode): string => {
        return node.id;
      }),
    );
    const pruned: ReadonlySet<string> = pruneCollapsedBranches(
      collapsedNodeIds,
      liveNodeIds,
    );
    if (pruned !== collapsedNodeIds) {
      changeCollapsedNodeIds(pruned);
    }
    /*
     * A branch in focus that left the network narrows nothing any more:
     * let go of it rather than keep a path chip for a device that is gone.
     */
    if (focusedBranchNodeId && !liveNodeIds.has(focusedBranchNodeId)) {
      setFocusedBranchNodeId(null);
    }
  }, [topology]);

  // Only the parent-child layout draws branches, so only it can be narrowed.
  useEffect(() => {
    if (layoutMode !== "parentChild") {
      setFocusedBranchNodeId(null);
    }
    // Each layout keeps its own custom layout: show it in the new one.
    setIsShowingOriginalLayout(false);
  }, [layoutMode]);

  /*
   * With nothing dragged there is no custom layout to set aside, and the
   * next drag must show where it went rather than be drawn as computed.
   */
  useEffect(() => {
    if (positionOverrides.size === 0) {
      setIsShowingOriginalLayout(false);
    }
  }, [positionOverrides]);

  const overridesStorageKey: string = useMemo(() => {
    return positionOverridesStorageKey(
      ProjectUtil.getCurrentProjectId()?.toString() || "",
      props.siteId,
      layoutMode,
    );
  }, [props.siteId, layoutMode]);

  /*
   * Which arrangement is pending a write, and which key it belongs to.
   * Kept in one object precisely so the two cannot drift apart — see
   * ArrangementPersistence for what happens when they do. Built once and
   * held in a ref: the storage handle is feature-detected once at mount
   * and never changes, so there is nothing here to rebuild.
   */
  const persistenceRef: React.MutableRefObject<ArrangementPersistence | null> =
    useRef<ArrangementPersistence | null>(null);
  if (persistenceRef.current === null) {
    persistenceRef.current = createArrangementPersistence(
      overrideStorage,
      overridesStorageKey,
    );
  }
  const persistence: ArrangementPersistence = persistenceRef.current;

  /*
   * Render phase: refresh the coordinates a flush would write, and
   * nothing else. `overridesStorageKey` has ALREADY advanced to the mode
   * the user just picked while `positionOverrides` still holds the
   * outgoing mode's coordinates, so the key must not be touched here;
   * only `adopt` below moves it, and only alongside the arrangement it
   * belongs to.
   */
  persistence.hold(positionOverrides);

  /*
   * Load the saved arrangement for this (project, site, layout mode).
   * Each layout is its own coordinate system, so switching modes loads a
   * different arrangement rather than reinterpreting the current one.
   */
  useEffect(() => {
    setPositionOverrides(persistence.adopt(overridesStorageKey));
  }, [persistence, overridesStorageKey]);

  // Persist, debounced, so a drag does not write on every commit.
  useEffect(() => {
    const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
      persistence.flush();
    }, 500);
    return () => {
      clearTimeout(timer);
    };
  }, [persistence, overridesStorageKey, positionOverrides]);

  /*
   * Flush a pending write when the key changes or the view goes away.
   * Without this, a drag committed inside the 500ms debounce window is
   * simply lost if the user then switches layout mode or navigates — and
   * "I moved it and it did not save" is the whole feature failing.
   *
   * Deliberately NOT folded into the debounce effect above: that one
   * depends on `positionOverrides`, so its cleanup fires on every commit
   * and would write on each one, defeating the debounce. This cleanup
   * runs only on a key change or unmount, and because every cleanup runs
   * before any effect body, it happens before the `adopt` that switches
   * modes — so the outgoing arrangement is still the held one.
   */
  useEffect(() => {
    return () => {
      persistence.flush();
    };
  }, [persistence, overridesStorageKey]);

  // The map's size, once it is read, for whatever is around the map.
  useEffect(() => {
    if (!isLoading) {
      props.onNodeCountChange?.(topology.nodes.length);
    }
  }, [topology, isLoading]);

  /*
   * Forget positions for devices that have left the topology. Runs
   * against the unfiltered node set, and returns the same map instance
   * when nothing was dropped so the sixty-second poll does not re-render
   * the graph for no reason.
   */
  useEffect(() => {
    /*
     * Nothing has been fetched yet, so EVERY id would look stale. Without
     * this guard the mount flush prunes the just-loaded arrangement down
     * to nothing — React applies the load effect's value first and this
     * updater second — and the debounced write then DELETES the stored
     * entry half a second later. Dragging would never survive a reload.
     */
    if (topology.nodes.length === 0) {
      return;
    }
    const liveNodeIds: Set<string> = new Set<string>(
      topology.nodes.map((node: NetworkTopologyNode) => {
        return node.id;
      }),
    );
    setPositionOverrides((current: PositionOverrides): PositionOverrides => {
      return prunePositionOverrides(current, liveNodeIds);
    });
  }, [topology]);

  /*
   * Selection stores stable keys, not objects — after a background refresh
   * the panels re-resolve against the fresh topology so their numbers are
   * live too. A node/link that disappeared closes its panel gracefully.
   */
  const selectedNode: NetworkTopologyNode | null =
    (selectedNodeId && nodeById.get(selectedNodeId)) || null;
  /*
   * The selected node as a row of the Discovered Devices list, when it is a
   * discovered device (an endpoint) with an address to add it by: the drawer
   * offers Add to monitoring for it, through the discovery import (issue
   * #5775).
   */
  const selectedEndpoint: DiscoveredDeviceItem | null = selectedNode
    ? getDiscoveredDeviceItemForNode(selectedNode)
    : null;
  const selectedEdge: NetworkTopologyEdge | null = useMemo(() => {
    if (!selectedEdgeKey) {
      return null;
    }
    return (
      visibleTopology.edges.find((edge: NetworkTopologyEdge) => {
        return edgeKeyForEdge(edge) === selectedEdgeKey;
      }) || null
    );
  }, [visibleTopology, selectedEdgeKey]);

  /*
   * Only replace the whole card while there is genuinely nothing to show.
   * Unmounting the graph to display a loader throws away the viewport the
   * user framed and the fullscreen state, so hitting Refresh after zooming
   * into a rack used to snap the map back to fit-all; and swapping in an
   * error message removed the Refresh button along with the map, leaving
   * no way back until the next poll succeeded.
   */
  if (isLoading && topology.nodes.length === 0) {
    return <PageSkeleton />;
  }

  /*
   * The way forward from an empty map: the Add Device form itself, opened by
   * the Devices list (NetworkQuickActions), rather than the list with a
   * button on it somewhere.
   */
  const addDeviceLink: ReactElement = (
    <Link
      to={getNetworkQuickActionRoute(NetworkQuickAction.AddDevice)}
      className="text-sm font-medium text-indigo-600 hover:text-indigo-800"
    >
      {/*
       * Looked up here: Link draws its children as they are given, so a
       * bare string stayed English in every language.
       */}
      {translateString("Add a device")}
    </Link>
  );

  /*
   * Nothing on the network yet: the card is its empty state and nothing
   * else. The search, the layout options, a health filter of four zeros,
   * the "Read the map" guide and Export PDF all described a map that is not
   * there, and pushed the one thing to do below them.
   */
  if (!isLoading && !error && topology.nodes.length === 0) {
    return (
      <Card
        title="Network Topology"
        description="See how your network devices connect. Select a device to inspect its health, or a connection to inspect its ports."
      >
        <NetworkTopologyEmptyState footer={addDeviceLink} />
      </Card>
    );
  }

  /*
   * A map to draw, but not yet the layout to draw it in: wait the moment it
   * takes to read the project's default rather than draw the map's own
   * default and jump.
   */
  if (projectDefaultLayout === undefined && topology.nodes.length > 0) {
    return <PageSkeleton />;
  }

  if (error && topology.nodes.length === 0) {
    return (
      <Card
        title="We couldn't load your network"
        description="Try loading the map again. Your saved arrangement is kept."
        buttons={[
          {
            title: "Try again",
            buttonStyle: ButtonStyleType.NORMAL,
            icon: IconProp.Refresh,
            onClick: () => {
              void fetchTopology(false);
            },
          },
        ]}
      >
        <ErrorMessage message={error} />
      </Card>
    );
  }

  return (
    <Card
      title="Network Topology"
      description="See how your network devices connect. Select a device to inspect its health, or a connection to inspect its ports."
      /*
       * A row of controls - when it was updated, Discovered Devices, Export
       * PDF and Refresh - beside the title, and the description under both
       * across the card: beside them it was squeezed into a column a few
       * words wide, seven lines of it in German.
       */
      headerLayout="toolbar"
      rightElement={
        <span
          className="inline-flex items-center gap-2 rounded-full bg-gray-50 px-3 py-1.5 text-xs font-medium text-gray-500"
          role="status"
        >
          <span
            aria-hidden="true"
            className={`h-1.5 w-1.5 rounded-full ${error ? "bg-amber-500" : "bg-emerald-500"}`}
          />
          {error
            ? translator.translateText("Refresh failed")
            : lastUpdated
              ? translator.translateTemplate("Updated {{time}}", {
                  time: OneUptimeDate.getLocalTimeString(lastUpdated, {
                    use12HourFormat: OneUptimeDate.getUserPrefers12HourFormat(),
                  }),
                })
              : translator.translateText("Updates every minute")}
        </span>
      }
      buttons={[
        /*
         * Every discovered device OneUptime does not monitor, a click away
         * (issue #5775): the endpoints on this map, and the ones hidden
         * from it, found by name, address, MAC or vendor and added to
         * monitoring or hidden many at a time.
         */
        ...(canReadDiscoveredDevices
          ? [
              {
                title:
                  discoveredCount === null
                    ? "Discovered Devices"
                    : translator.translateTemplate(
                        "Discovered Devices ({{count}})",
                        { count: translator.formatNumber(discoveredCount) },
                      ),
                buttonStyle: ButtonStyleType.NORMAL,
                icon: IconProp.Squares,
                tooltip:
                  "Every device your switches, routers and network controllers have seen that OneUptime does not monitor yet. Add them to monitoring, or hide them from this map, many at a time.",
                onClick: () => {
                  Navigation.navigate(
                    props.siteId
                      ? RouteUtil.populateRouteParams(
                          RouteMap[
                            PageMap.NETWORK_SITE_VIEW_ENDPOINTS
                          ] as Route,
                          { modelId: new ObjectID(props.siteId) },
                        )
                      : RouteUtil.populateRouteParams(
                          RouteMap[PageMap.NETWORK_DEVICE_ENDPOINTS] as Route,
                        ),
                  );
                },
              },
            ]
          : []),
        {
          title: "Export PDF",
          buttonStyle: ButtonStyleType.NORMAL,
          icon: IconProp.Download,
          isLoading: isExporting,
          disabled: !hasNodesToExport || isExporting,
          tooltip: hasNodesToExport
            ? "Download the whole map as a PDF, with every device and connection listed."
            : "There is nothing on the map to export.",
          onClick: exportPdf,
        },
        {
          title: "Refresh",
          buttonStyle: ButtonStyleType.NORMAL,
          icon: IconProp.Refresh,
          onClick: () => {
            fetchTopology(false).catch((err: Error) => {
              setError(API.getFriendlyMessage(err));
            });
          },
        },
      ]}
    >
      <NetworkTopologyToolbar
        searchText={searchText}
        onSearchChange={setSearchText}
        onSearchEnter={() => {
          setLocateNextMatchRequest((count: number): number => {
            return count + 1;
          });
        }}
        layoutMode={layoutMode}
        onLayoutChange={(mode: TopologyLayoutMode) => {
          setChosenLayoutMode(mode);
          setDefaultLayoutError("");
        }}
        defaultLayout={{
          layoutMode: defaultLayoutMode,
          isSetByProject: Boolean(projectDefaultLayout),
          canChange: canChangeDefaultLayout,
          isSaving: isSavingDefaultLayout,
          error: defaultLayoutError,
          onMakeDefault: () => {
            saveDefaultLayout(layoutMode);
          },
          onClear: () => {
            saveDefaultLayout(null);
          },
        }}
        availableKinds={availableKinds}
        visibleKinds={effectiveVisibleKinds}
        onKindToggle={(kind: TopologyNodeKind) => {
          setVisibleKinds(
            (
              current: ReadonlySet<TopologyNodeKind> | null,
            ): ReadonlySet<TopologyNodeKind> => {
              const next: Set<TopologyNodeKind> = new Set(
                current || ALL_NODE_KINDS,
              );
              if (next.has(kind)) {
                next.delete(kind);
              } else {
                next.add(kind);
              }
              return next;
            },
          );
        }}
        vlanOptions={vlanOptions}
        selectedVlan={selectedVlan}
        onVlanChange={setSelectedVlan}
        healthSummary={healthSummary}
        healthFilterMode={healthFilterMode}
        healthChipOptions={healthChipOptions}
        healthFilterMatchCount={healthFilterMatchCount}
        onHealthChange={setHealthFilterMode}
        onResetFilters={() => {
          setSearchText("");
          setSelectedVlan(ALL_VLANS);
          setVisibleKinds(null);
          setHealthFilterMode("all");
        }}
      />

      {error ? (
        <div
          className="mb-3 rounded-md bg-red-50 border border-red-200 px-4 py-2 text-sm text-red-800"
          data-testid="network-topology-refresh-error"
        >
          <ErrorSentence
            template="{{error}} — showing the last map that loaded."
            error={error}
          />
        </div>
      ) : (
        <></>
      )}

      {topology.isTruncated ? (
        <div className="mb-3 rounded-md bg-amber-50 border border-amber-200 px-4 py-2 text-sm text-amber-800">
          {translateString(
            "This map shows part of a large network. Open a specific site to explore a smaller area.",
          )}
        </div>
      ) : (
        <></>
      )}

      {topology.endpointsTruncated ? (
        <div className="mb-3 rounded-md bg-amber-50 border border-amber-200 px-4 py-2 text-sm text-amber-800">
          {translateString(
            "Showing up to 2,000 endpoints because this network is large.",
          )}
        </div>
      ) : (
        <></>
      )}

      {topology.droppedEndpointCount && topology.droppedEndpointCount > 0 ? (
        <p className="mb-3 text-xs text-gray-500">
          {translator.translatePlural(
            {
              one: "{{count}} endpoint not shown (no attached switch in view)",
              other:
                "{{count}} endpoints not shown (no attached switch in view)",
            },
            topology.droppedEndpointCount,
          )}
        </p>
      ) : (
        <></>
      )}

      {/*
       * Always shown when anything is hidden. A map that quietly drops
       * things is the same failure as one that quietly invents them, and
       * without this a node hidden months ago by somebody else is
       * unfindable.
       */}
      {topology.suppressedNodeCount && topology.suppressedNodeCount > 0 ? (
        <p
          className="mb-3 text-xs text-gray-500"
          data-testid="network-topology-suppressed-note"
        >
          {translator.translatePlural(
            {
              one: "{{count}} node is hidden from this map.",
              other: "{{count}} nodes are hidden from this map.",
            },
            topology.suppressedNodeCount,
          )}{" "}
          <button
            type="button"
            className="font-medium text-indigo-600 underline hover:text-indigo-800"
            onClick={restoreAllHiddenNodes}
          >
            {translateString("Show them")}
          </button>
        </p>
      ) : (
        <></>
      )}

      {suppressionError ? (
        <div className="mb-3 rounded-md border border-red-200 bg-red-50 px-4 py-2 text-sm text-red-800">
          <ErrorInSentence message={suppressionError} showWhereToLook={true} />
        </div>
      ) : (
        <></>
      )}

      {exportError ? (
        <div
          role="alert"
          className="mb-3 rounded-md border border-red-200 bg-red-50 px-4 py-2 text-sm text-red-800"
          data-testid="network-topology-export-error"
        >
          {exportError}
        </div>
      ) : (
        <></>
      )}

      {/*
       * The rules with something to explain — including a site-scoped rule
       * that drew in most of its sites and failed in the rest, so a listed
       * rule has not necessarily drawn nothing. Surfaced on the map rather
       * than only on the rule page: an ambiguous parent is invisible from the
       * rule list, which is exactly where somebody would go looking and find
       * a rule that appears perfectly configured.
       */}
      {topology.linkRuleWarnings && topology.linkRuleWarnings.length > 0 ? (
        <div className="mb-3 rounded-md border border-amber-200 bg-amber-50 px-4 py-2 text-sm text-amber-800">
          <ul className="list-disc space-y-1 pl-4">
            {topology.linkRuleWarnings.map(
              (
                warning: TopologyLinkRuleWarning,
                index: number,
              ): ReactElement => {
                const hidden: number = hiddenSiteCount(warning);

                return (
                  <li key={index}>
                    <span className="font-medium">
                      {warning.ruleName ||
                        translator.translateText("Link rule")}
                    </span>
                    {`: ${warning.message}`}
                    {/*
                     * The sentence above names three sites and then a number.
                     * Collapsed rather than inline because the number can be
                     * in the hundreds — but present, because "694 more sites"
                     * is a blast radius and not a list of buildings anybody
                     * can go and fix (issue #3321).
                     */}
                    {warning.sites && warning.sites.length > 0 ? (
                      <details className="mt-1">
                        <summary className="cursor-pointer select-none text-amber-900 underline">
                          {describeSiteListToggle(warning, translator)}
                        </summary>
                        <ul className="mt-1 list-disc space-y-0.5 pl-4">
                          {warning.sites.map(
                            (
                              site: TopologyLinkRuleWarningSite,
                            ): ReactElement => {
                              return (
                                <li key={site.siteId}>
                                  {describeWarningSite(site, translator)}
                                </li>
                              );
                            },
                          )}
                        </ul>
                        {hidden > 0 ? (
                          <div className="mt-1 italic">
                            {translator.translatePlural(
                              {
                                one: "{{count}} more site not listed here.",
                                other: "{{count}} more sites not listed here.",
                              },
                              hidden,
                            )}
                          </div>
                        ) : (
                          <></>
                        )}
                      </details>
                    ) : (
                      <></>
                    )}
                  </li>
                );
              },
            )}
          </ul>
        </div>
      ) : (
        <></>
      )}

      <div
        className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-lg bg-gray-50 px-3 py-2 text-xs text-gray-500"
        data-testid="network-topology-map-guide"
      >
        {/*
         * In the reader's language, and saying what the numbers on a device
         * are: its ports up and down. The legend names colours and shapes,
         * and nothing on the map explained "7/2".
         */}
        <span>
          <span className="font-medium text-gray-700">
            {translateString("Read the map:")}
          </span>{" "}
          {translateString(
            "devices are nodes, lines are network connections, and the numbers on a device are its ports up / down.",
          )}
        </span>
        <span>
          {translateString(
            "Click to inspect · Drag to arrange · Updates every minute",
          )}
        </span>
      </div>

      <NetworkDeviceGraph
        topology={visibleTopology}
        searchText={searchText}
        layoutMode={layoutMode}
        visibleKinds={effectiveVisibleKinds}
        healthFilterMode={healthFilterMode}
        positionOverrides={positionOverrides}
        onPositionOverridesChange={setPositionOverrides}
        selectedNodeId={selectedNodeId}
        selectedEdgeKey={selectedEdgeKey}
        onNodeClick={(node: NetworkTopologyNode) => {
          /*
           * Panels are exclusive — SideOver has no backdrop, so two would
           * stack on top of each other.
           */
          setSelectedEdgeKey(null);
          setSelectedNodeId(node.id);
        }}
        onEdgeClick={(edge: NetworkTopologyEdge) => {
          setSelectedNodeId(null);
          setSelectedEdgeKey(edgeKeyForEdge(edge));
        }}
        onLayoutModelChange={(model: TopologyLayoutModel) => {
          layoutModelRef.current = model;
          setLayoutHierarchy(model.hierarchy);
        }}
        emptyStateFooter={addDeviceLink}
        collapsedNodeIds={collapsedNodeIds}
        onCollapsedNodeIdsChange={changeCollapsedNodeIds}
        focusedBranchNodeId={focusedBranchNodeId}
        onFocusedBranchChange={setFocusedBranchNodeId}
        isShowingOriginalLayout={isShowingOriginalLayout}
        onShowOriginalLayoutChange={(isShowing: boolean) => {
          /*
           * Only with a custom layout to set aside: shown over nothing, the
           * next drag would be drawn where the layout puts it, not where it
           * was dropped.
           */
          setIsShowingOriginalLayout(isShowing && positionOverrides.size > 0);
        }}
        locateNextMatchRequest={locateNextMatchRequest}
      />

      {selectedNode ? (
        <NetworkDeviceDetailPanel
          node={selectedNode}
          edges={visibleTopology.edges}
          nodeById={nodeById}
          onClose={() => {
            setSelectedNodeId(null);
          }}
          onSelectEdge={(edge: NetworkTopologyEdge) => {
            setSelectedNodeId(null);
            setSelectedEdgeKey(edgeKeyForEdge(edge));
          }}
          onHideNode={hideNode}
          onShowOnlyBranch={
            layoutMode === "parentChild" &&
            hasBranch(layoutHierarchy, selectedNode.id) &&
            focusedBranchNodeId !== selectedNode.id
              ? () => {
                  /*
                   * Close the drawer first: the map re-frames to the
                   * branch, and the drawer would cover half of it.
                   */
                  setSelectedNodeId(null);
                  setFocusedBranchNodeId(selectedNode.id);
                }
              : undefined
          }
          branchDeviceCount={
            layoutHierarchy
              ? countDescendants(layoutHierarchy, selectedNode.id)
              : 0
          }
          canRunDiagnostics={canRunDiagnostics}
          readMapAgain={(): Promise<void> => {
            /*
             * After "Turn monitoring on": the device is stamped with its
             * monitor's status before the save answers, so this read draws
             * it in that status. A failure keeps the last graph, as the
             * minute-by-minute refresh does.
             */
            return fetchTopology(true);
          }}
          onAddToMonitoring={
            canCreateDevice && isAdoptableNode(selectedNode)
              ? (node: NetworkTopologyNode) => {
                  /*
                   * Close the drawer first, the same way hiding a node
                   * does: SideOver has no backdrop, so leaving it open
                   * behind the dialog stacks two surfaces the user can
                   * still click through to.
                   */
                  setSelectedNodeId(null);
                  setNodeToAdopt(node);
                }
              : canCreateDevice && selectedEndpoint
                ? () => {
                    /*
                     * A discovered device (an endpoint) is added through
                     * the discovery import, as from the Discovered Devices
                     * list - the drawer closes first here too.
                     */
                    setSelectedNodeId(null);
                    setEndpointToAdd(selectedEndpoint);
                  }
                : undefined
          }
        />
      ) : (
        <></>
      )}

      {nodeToAdopt ? (
        <AddNeighborToMonitoringModal
          key={nodeToAdopt.id}
          node={nodeToAdopt}
          edges={visibleTopology.edges}
          nodeById={nodeById}
          onClose={() => {
            setNodeToAdopt(null);
          }}
          onSuccess={() => {
            setNodeToAdopt(null);
            /*
             * Refetch rather than patching local state, for the reason
             * hiding a node refetches: whether the new device absorbs the
             * unmanaged node is decided server-side, by re-deriving the
             * whole graph from the neighbour reports. Guessing at it here
             * would show this user a map nobody else has. The BACKGROUND
             * variant, so the viewport and the saved arrangement survive
             * the refresh the operator just triggered — and, like the
             * minute-by-minute refresh, a failure keeps the last graph
             * rather than reporting an error about a device that WAS
             * created.
             */
            fetchTopology(true).catch(() => {
              // Non-fatal: the next scheduled refresh picks the device up.
            });
          }}
        />
      ) : (
        <></>
      )}

      {endpointToAdd ? (
        <AddDiscoveredDevicesDialog
          key={endpointToAdd.id}
          devices={[endpointToAdd]}
          onClose={() => {
            setEndpointToAdd(null);
          }}
          onImportsChanged={() => {
            /*
             * The new device absorbs the endpoint node on the server, as an
             * adopted neighbour does: read the map again, in the background,
             * so the viewport and the arrangement stay.
             */
            setDiscoveredCountKey((key: number): number => {
              return key + 1;
            });
            fetchTopology(true).catch(() => {
              // Non-fatal: the next scheduled refresh picks the device up.
            });
          }}
        />
      ) : (
        <></>
      )}

      {selectedEdge ? (
        <NetworkLinkDetailPanel
          key={selectedEdgeKey}
          edge={selectedEdge}
          fromNode={nodeById.get(selectedEdge.fromNodeId)}
          toNode={nodeById.get(selectedEdge.toNodeId)}
          onClose={() => {
            setSelectedEdgeKey(null);
          }}
        />
      ) : (
        <></>
      )}
    </Card>
  );
};

export default NetworkTopologyLiveView;
