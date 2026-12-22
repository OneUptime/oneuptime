import MonitorNotCheckedReason from "../MonitorNotCheckedReason";
import { NetworkDeviceRoleIcon } from "../../NetworkDevice/NetworkDeviceRoleIcon";

/*
 * A derived view of the network topology for one project, built server-side
 * from the LLDP and CDP neighbor data each device reports (and, when
 * endpoint collection is enabled, the ARP/FDB endpoint data). Nodes are
 * devices; unmanaged neighbors (discovery-protocol peers with no matching
 * NetworkDevice) appear as lightweight nodes so the graph doesn't dead-end,
 * and discovered endpoints appear as "endpoint" nodes attached via "fdb"
 * links.
 * Edges are physical links — one per device pair even when both ends (or
 * both protocols) report it — annotated with the operational state of the
 * interface at each end when the neighbor entry identifies it.
 */
export type NetworkTopologyNodeStatus = "up" | "down" | "unknown";

/*
 * Which source(s) reported a link — a discovery protocol, the bridge
 * forwarding database (endpoint attachment), or a person.
 *
 * "manual" is a NetworkDeviceLink an operator drew: a cable neither protocol
 * can see, because one end has discovery disabled, does not speak LLDP or
 * CDP, or is monitored by ping alone. It is a protocol like the others so a
 * hand-drawn link and a later-discovered one MERGE into a single edge
 * carrying both, rather than doubling the line on the map.
 */
export type NetworkTopologyLinkProtocol = "lldp" | "cdp" | "fdb" | "manual";

/*
 * What a node represents. Older payloads carry no kind — readers should
 * derive it from isManaged ("device" when true, "unmanaged" otherwise).
 * "endpoint" nodes are non-network hosts (POS terminals, cameras, kiosks)
 * discovered from ARP/FDB data.
 */
export type NetworkTopologyNodeKind = "device" | "unmanaged" | "endpoint";

/*
 * What the node DOES on the network, as opposed to what we know about it
 * (`kind`). Derived server-side from the identity SNMP and the discovery
 * protocols already report — sysObjectId, sysDescr, model/platform, and
 * finally the hostname — because a map on which a router, a switch and a
 * camera are the same circle cannot be read at a glance.
 *
 * "unknown" is a real answer, not a failure: guessing a role from thin
 * evidence is worse than drawing a neutral node, so the classifier only
 * commits when the evidence names a product family or says the word.
 */
export type NetworkTopologyDeviceRole =
  | "router"
  | "switch"
  | "firewall"
  | "wirelessAccessPoint"
  | "loadBalancer"
  | "server"
  | "storage"
  | "printer"
  | "camera"
  | "phone"
  | "host"
  | "unknown";

/*
 * The silhouette a node is drawn with on the topology map.
 *
 * It lives here, next to the roles, rather than in the renderer that owns
 * the geometry, because a project's device roles are configurable
 * (NetworkDeviceRole) and each one stores the shape it is drawn with. The
 * renderer re-exports this type, so every existing import of it still
 * resolves to exactly this union.
 */
export type NetworkTopologyNodeShape =
  | "circle"
  | "rounded-square"
  | "diamond"
  | "triangle"
  | "hexagon"
  | "tower"
  | "cylinder"
  | "rect";

/*
 * Why a device is drawn with no links.
 *
 * "The router is not linked to any device" is a report we could previously
 * only answer with a shrug — the map showed an isolated box and nothing about
 * which of the several possible causes was the real one. These fields turn
 * that into a sentence: discovery never ran, or it ran and the device
 * reported nothing, or it reported neighbours that matched nothing we manage
 * (and here is what they called themselves).
 *
 * Present on managed device nodes only; absent on older payloads.
 */
export interface NetworkTopologyNodeDiagnostics {
  /*
   * False when the device's interface walk is off. LLDP and CDP ride along
   * with that walk, so a device with it disabled can never report a
   * neighbour, however well it speaks either protocol.
   */
  isNeighborDiscoveryEnabled?: boolean | undefined;
  // How many neighbour entries the device's last poll reported.
  reportedNeighborCount: number;
  /*
   * What the unresolved neighbours called themselves. This is the actionable
   * half: an operator reading "advertised OLD-CORE-SW1" knows immediately
   * that a device was renamed, which no amount of "no links found" conveys.
   */
  unmatchedNeighborIdentifiers: Array<string>;
  /*
   * What placing a device that reports no neighbours depends on, so the
   * drawer can name the piece that is missing rather than list them all.
   * Absent on older payloads.
   */
  placement?: NetworkTopologyNodePlacementDiagnostics | undefined;
}

export interface NetworkTopologyNodePlacementDiagnostics {
  // A MAC is declared or learned: any forwarding table can name the device.
  hasMacAddress: boolean;
  /*
   * Its hostname is an IPv4 literal: a client list or an ARP table can name
   * it by address. A DNS name gives neither anything to match.
   */
  hasAddressKey: boolean;
  // Devices at its site that walk their ARP and forwarding tables.
  siteEndpointCollectorCount: number;
  // Devices at its site a network controller (Meraki) describes.
  siteControllerDeviceCount: number;
}

/*
 * The monitor bound to a monitor-backed device, when nothing checks it: its
 * monitoring is turned off, or it is archived (issue #7346). Such a device
 * takes no status from its monitor, so it is drawn "unknown"; this says why,
 * and which monitor to open to put it right. Decided on the server by
 * Utils/NetworkDevice/BoundMonitorNotChecked, the rule the device pages'
 * "Monitoring off" and "Monitor archived" qualifiers read.
 */
export interface NetworkTopologyMonitorNotChecked {
  // The bound monitor's id.
  monitorId: string;
  // Archived wins over turned off (MonitoringOff.getNotCheckedReason).
  reason: MonitorNotCheckedReason;
}

export interface NetworkTopologyNode {
  // Device id for managed nodes; a synthetic "unmanaged:<key>" id otherwise.
  id: string;
  name: string;
  isManaged: boolean;
  status: NetworkTopologyNodeStatus;
  /*
   * Managed, monitor-backed device nodes only, and only while their bound
   * monitor is not checked - absent otherwise, and on older payloads.
   */
  monitorNotChecked?: NetworkTopologyMonitorNotChecked | undefined;
  // Missing on older payloads — derive from isManaged.
  kind?: NetworkTopologyNodeKind | undefined;
  /*
   * What the node does on the network (router, switch, firewall, ...).
   * Missing on older payloads, and "unknown" when the evidence did not
   * name one — readers must treat both the same way.
   */
  role?: NetworkTopologyDeviceRole | undefined;
  /*
   * The project's OWN role for this node, from the configurable
   * NetworkDeviceRole table (Network > Settings > Device Roles).
   *
   * `role` above is the built-in vocabulary the classifier speaks and can
   * only ever be one of the twelve values in NetworkTopologyDeviceRole.
   * A project may rename those roles or add roles of its own ("PoS
   * Terminal", "SD-WAN Edge"), and neither survives that union — so the
   * four fields here carry the configured answer alongside it.
   *
   * They are additive and every one of them is optional: a payload built
   * before this existed, or for a project with no roles configured, simply
   * omits them and every reader falls back to `role` exactly as before.
   * When present they WIN, because they are what the operator configured.
   *
   * `roleKey` is the role's stable key — the built-in key ("switch") for a
   * built-in role however it has been renamed, or a derived key for a
   * custom one. It is what the legend groups by and what search matches.
   */
  roleKey?: string | undefined;
  // The configured display name, e.g. "Edge Router" for a renamed "router".
  roleLabel?: string | undefined;
  // The configured silhouette. Falls back to the built-in shape for `role`.
  roleShape?: NetworkTopologyNodeShape | undefined;
  /*
   * The configured icon drawn inside the silhouette (#12555). Absent means no
   * icon: the node is drawn as its shape alone, as every node was before
   * roles had icons. There is no built-in fallback, because "no icon" is an
   * answer a project can give (a Host has none).
   */
  roleIcon?: NetworkDeviceRoleIcon | undefined;
  /*
   * Whether devices of this role sit at the top of the network. Load-bearing:
   * the tiered and radial layouts band by it, so a custom role can be placed
   * at core level without the layout having to recognise its name.
   */
  isCoreLayerRole?: boolean | undefined;
  /*
   * Whether devices of this role are worth walking with SNMP. Read by the
   * adopt-a-neighbour flow to decide whether it opens on SNMP polling or on
   * a monitor.
   */
  isSnmpWalkableRole?: boolean | undefined;
  /*
   * The NetworkDeviceRole row's id, so a form can preselect the role the map
   * already shows without resolving the key itself. Absent when the project
   * has no row for this role.
   */
  roleId?: string | undefined;
  interfacesUp?: number | undefined;
  interfacesDown?: number | undefined;
  // Extra device identity for search and the detail panel (managed nodes).
  sysName?: string | undefined;
  vendor?: string | undefined;
  // For unmanaged CDP peers this carries the reported platform string.
  deviceModel?: string | undefined;
  /*
   * Endpoint identity, all best-effort: MAC from the FDB, IP from the ARP
   * join, classification from OUI/heuristics (e.g. "pos-terminal",
   * "camera", "printer"), VLAN from the FDB entry that learned the MAC.
   * Optional so older payloads stay valid.
   *
   * `ipAddress` is the exception to "endpoint nodes only": an UNMANAGED
   * peer carries it too, from the management address its neighbours
   * advertise for it (CDP cdpCacheAddress / LLDP lldpRemManAddrTable). It
   * is the field that makes such a peer actionable rather than merely
   * visible — nothing can be monitored without an address — so a reader
   * must not assume a node with an ipAddress is an endpoint. A MANAGED
   * device carries it as well (issue #5775): the IP it is polled at, or
   * the one a switch's endpoint row saw it at, which the map draws under
   * its name.
   */
  macAddress?: string | undefined;
  ipAddress?: string | undefined;
  classification?: string | undefined;
  vlanId?: number | undefined;
  /*
   * What a network controller calls this node, when it differs from `name`:
   * the name of a Meraki client. Best-effort, like the fields above.
   */
  hostname?: string | undefined;
  // Why this device has no links. Managed device nodes only.
  diagnostics?: NetworkTopologyNodeDiagnostics | undefined;
}

/*
 * Operational state of one end of a link, resolved from the NetworkInterface
 * row for that (device, interfaceIndex) pair when the neighbor entry carries
 * enough to identify it. All fields optional — enrichment is best-effort.
 */
export interface NetworkTopologyEdgeEndpoint {
  interfaceIndex?: number | undefined;
  interfaceName?: string | undefined;
  isOperationallyUp?: boolean | undefined;
  isAdministrativelyUp?: boolean | undefined;
  /*
   * The speed the port negotiated, in Mbps: the interface row's speedInMbps,
   * from IF-MIB ifHighSpeed (or ifSpeed). A port that came up at 100 Mbps
   * where 1 Gbps was expected is the classic cabling or negotiation fault.
   * Absent when the row has none; a 0, which agents report for a port that
   * negotiated nothing, is no speed and is never sent
   * (getKnownSpeedInMbps).
   */
  speedInMbps?: number | undefined;
  utilizationPercent?: number | undefined;
  inRateMbps?: number | undefined;
  outRateMbps?: number | undefined;
  errorsPerSecond?: number | undefined;
}

/*
 * A port speed worth showing: a positive, finite number of Mbps. Anything
 * else - 0, a negative, NaN, or the NULL a database hands back for a row
 * with none - is unknown, so a reader draws nothing rather than "0 Mbps",
 * and a merge never lets it stand in for a speed another report knew.
 */
export function getKnownSpeedInMbps(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? value
    : undefined;
}

export interface NetworkTopologyEdge {
  fromNodeId: string;
  toNodeId: string;
  fromPort?: string | undefined;
  toPort?: string | undefined;
  // Discovery protocols that reported this link (deduped union).
  protocols?: Array<NetworkTopologyLinkProtocol> | undefined;
  // Operational data at each end, when the endpoint interface is known.
  fromInterface?: NetworkTopologyEdgeEndpoint | undefined;
  toInterface?: NetworkTopologyEdgeEndpoint | undefined;
  /*
   * Health for a link that has no interface counters of its own — a manual
   * link with a Monitor bound to it. Readers prefer real interface data and
   * fall back to this, so a discovered link never loses its measured state
   * to a monitor's summary of it.
   */
  monitorState?: "up" | "down" | undefined;
  // Operator-supplied label, set only on manual links.
  name?: string | undefined;
  /*
   * Which end of this edge is the parent, when somebody has SAID so —
   * either on the link itself or through a link rule, which is stated in
   * child/parent labels and so knows the answer by construction.
   *
   * Always one of `fromNodeId`/`toNodeId`. Absent on every discovered
   * edge: LLDP and CDP report a cable, not a hierarchy, and the direction
   * a neighbour entry happens to be read from says nothing about which
   * box is upstream. Layouts that draw a tree must therefore treat this as
   * a constraint where it is present and keep inferring where it is not —
   * absent is "not stated", never "these are peers".
   */
  parentNodeId?: string | undefined;
  /*
   * On an "fdb" edge, the end whose forwarding table LEARNED the other
   * end's MAC — the switch. Always one of `fromNodeId`/`toNodeId`.
   *
   * Needed because the pair may already have been joined the other way
   * round: a hand-drawn link stored device→switch, or an LLDP edge read
   * from the device's side, keeps its ends when the attachment merges in,
   * so "the switch is the from end" is true of a fresh attachment and
   * false of a merged one. Readers that need to know which end learned
   * (the drawer's "Connected to", the link panel's sentence) read this,
   * and fall back to `fromNodeId` on a payload that predates it.
   */
  learnedByNodeId?: string | undefined;
  /*
   * The network controller that reported this link or attachment, as a
   * NetworkControllerProvider ("meraki"), when one did.
   *
   * Beside `protocols` rather than in it: what Meraki reports IS an LLDP or
   * CDP neighbour, or a client on a port, so `protocols` still says what kind
   * of link this is - which is what the layouts read - and this says who told
   * us. An "fdb" edge with this set came from the controller's client list,
   * not from any forwarding table OneUptime walked.
   */
  reportedBy?: string | undefined;
}

export default interface NetworkTopology {
  nodes: Array<NetworkTopologyNode>;
  edges: Array<NetworkTopologyEdge>;
  // True when the device query hit its per-project cap — graph may be partial.
  isTruncated?: boolean | undefined;
}
