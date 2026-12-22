import NetworkTopology, {
  NetworkTopologyDeviceRole,
  NetworkTopologyEdge,
  NetworkTopologyEdgeEndpoint,
  NetworkTopologyLinkProtocol,
  NetworkTopologyMonitorNotChecked,
  NetworkTopologyNode,
  NetworkTopologyNodeStatus,
  getKnownSpeedInMbps,
} from "../../Types/Monitor/SnmpMonitor/NetworkTopology";
import LldpNeighbor from "../../Types/Monitor/SnmpMonitor/LldpNeighbor";
import CdpNeighbor from "../../Types/Monitor/SnmpMonitor/CdpNeighbor";
import EndpointAttachmentUtil, {
  ENDPOINT_WALK_WINDOW_MS,
  normalizeMac,
} from "./EndpointAttachmentUtil";
import {
  MerakiAdvertisedName,
  getCiscoPhoneMac,
  parseMerakiAdvertisedName,
} from "./NeighborIdentityUtil";
import {
  classifyDeviceRole,
  classifyEndpointRole,
  resolveDeviceRole,
} from "./NetworkDeviceRoleUtil";
import {
  TopologyDeviceRoleInput,
  applyRoleStamp,
  buildDeviceRoleIndex,
  roleKeyForNode,
  stampForRoleKey,
} from "./NetworkDeviceRoleCatalog";
import { siteKeyOf } from "./DeviceMacLearningUtil";
import DeviceReachabilityUtil, {
  NetworkDeviceReachability,
} from "../NetworkDevice/DeviceReachabilityUtil";
import { NetworkDeviceControllerLink } from "../../Types/NetworkDevice/NetworkDeviceDiscoveredDetails";
import {
  getDiscoveredDeviceName,
  isIpAddressLiteral,
} from "../NetworkDevice/DiscoveredDeviceIdentity";

export interface TopologyDeviceInput {
  id: string;
  name: string;
  hostname?: string | undefined;
  sysName?: string | undefined;
  /*
   * Reachability inputs, all three of them. `isReachable` is the outcome of
   * the last poll and is what actually decides up/down; `lastPolledAt` and
   * `pollingIntervalInMinutes` only size the "we have stopped polling
   * entirely" backstop. Passing lastSeenAt alone still works (that is the
   * legacy path for rows written before the columns existed) but re-creates
   * the bug where a fleet the probe cannot keep up with draws all-red.
   */
  isReachable?: boolean | undefined;
  lastPolledAt?: Date | undefined;
  lastSeenAt?: Date | undefined;
  pollingIntervalInMinutes?: number | undefined;
  /*
   * How this device's health is established. NULL, empty and anything
   * unrecognised read as Probe — see NetworkDeviceMonitoringMethodUtil.parse,
   * which is why an omitted value keeps every existing caller on the poll
   * rule unchanged.
   *
   * Read only when `monitorStatus` below is absent, and load-bearing there:
   * a monitor-backed device (monitoringMethod "Monitor") with nothing
   * stamped yet is drawn "unknown", which is what the device list says
   * about it too. Without this the poll columns above would decide — and on
   * a device switched over from SNMP they hold the last thing a probe found
   * before it stopped asking, so a months-old lastSeenAt would draw the node
   * red while its row in the device list reads Pending.
   */
  monitoringMethod?: string | null | undefined;
  interfacesUp?: number | undefined;
  interfacesDown?: number | undefined;
  vendor?: string | undefined;
  deviceModel?: string | undefined;
  /*
   * SNMP identity, carried purely so the node can be classified into a
   * role (router/switch/firewall/...). Neither is rendered directly.
   */
  sysDescr?: string | undefined;
  sysObjectId?: string | undefined;
  /*
   * The KEY of the role the operator assigned this device, when they
   * assigned one. Outranks the classifier below, because it is the only
   * statement about the role that is not an inference — and on a device
   * nothing walks it is the ONLY statement available at all, the classifier
   * having nothing but a hostname to go on.
   *
   * A key, not a name: roles are per-project rows an operator can rename, so
   * the caller reads it off the assigned row (NetworkDevice.networkDeviceRole)
   * rather than passing a label. It may be a key outside the built-in twelve
   * — a role the project invented — in which case `role` on the node falls
   * back to the classifier and the node's roleKey/roleLabel/roleShape carry
   * the configured answer instead. See buildTopology's deviceRoles argument.
   */
  deviceRole?: string | undefined;
  /*
   * ENTITY-MIB chassis serial. Not rendered — it is here because LLDP
   * chassis-id subtype 7 ("locally assigned") is very often exactly this
   * string, so without it a peer we already manage is drawn as a stranger.
   */
  serialNumber?: string | undefined;
  /*
   * Health as reported by a Monitor watching this device, already reduced to
   * the map's three states by the caller. Load-bearing for monitor-backed
   * devices (monitoringMethod "Monitor"): nothing ever polls them, so their
   * lastSeenAt is permanently absent and freshness alone would draw every
   * one of them as "unknown" forever.
   */
  monitorStatus?: NetworkTopologyNodeStatus | undefined;
  /*
   * Whether the device's interface walk is on. LLDP and CDP ride along with
   * it, so a device with it off can never report a neighbour — which is one
   * of the ways a device ends up drawn floating, and one the map has no
   * other way to explain.
   */
  isNeighborDiscoveryEnabled?: boolean | undefined;
  /*
   * Every interface MAC this device reports. Not rendered either: LLDP
   * chassis-id subtype 4 IS a MAC, and it is frequently the only thing a
   * peer advertises about itself.
   */
  macAddresses?: Array<string> | undefined;
  /*
   * The device's OWN MAC, as declared by an operator or learned from a
   * router's ARP table (NetworkDevice.macAddress). Distinct from the
   * interface MACs above, which a walk reports and only a walked device
   * has: this one exists precisely for the device nothing walks. It is a
   * match key twice over - for an LLDP chassis id like the interface MACs,
   * and for the endpoint inventory, where a switch's forwarding table
   * having learned it on an access port is what puts the device on that
   * port. See adoptEndpointsIntoDevices.
   */
  macAddress?: string | undefined;
  /*
   * Which site the device belongs to. ALWAYS a string, never an ObjectID -
   * the endpoint adoption below keys a Map on it, and an ObjectID instance
   * would compare by identity. Read only to scope the by-address match:
   * every branch site has a 10.0.0.5, so an endpoint's ARP-learned address
   * may only name a device in the SAME site as the switch that learned it.
   */
  siteId?: string | undefined;
  lldpNeighbors?: Array<LldpNeighbor> | undefined;
  cdpNeighbors?: Array<CdpNeighbor> | undefined;
  /*
   * What a network controller says this device is cabled to: Meraki's link
   * layer topology, the caller having dropped a reading too old to vouch for
   * (getCurrentControllerLinks). The same claims a walk's neighbours make, so
   * they resolve and merge the same way - one cable reported by a walk and by
   * Meraki is one line.
   */
  controllerLinks?: Array<NetworkDeviceControllerLink> | undefined;
  // The controller that reported them: a NetworkControllerProvider.
  controllerProvider?: string | undefined;
  /*
   * Read only by the diagnostics. Whether this device's walk collects the ARP
   * and forwarding tables (Collect Connected Endpoints), and whether a
   * network controller describes it: the two things that can place a
   * ping-only device at the same site, so they are what its drawer has to
   * name when nothing did.
   */
  isEndpointCollectionEnabled?: boolean | undefined;
  isDescribedByController?: boolean | undefined;
  /*
   * The bound monitor of a monitor-backed device, when nothing checks it
   * (issue #7346), decided by the caller from the monitor's own columns
   * (Utils/NetworkDevice/BoundMonitorNotChecked). Copied onto the node as it
   * is, so the map's drawer and the node's tooltip can say why the device
   * reads "unknown" and open that monitor. It decides nothing here: the
   * status is the stamp's, and the server leaves the stamp empty for a
   * monitor nothing checks.
   */
  monitorNotChecked?: NetworkTopologyMonitorNotChecked | undefined;
}

/*
 * One NetworkInterface row, reduced to what edge enrichment needs. The
 * caller queries interfaces for all devices in the graph in one go and
 * passes them here; matching happens in memory.
 */
export interface TopologyInterfaceInput {
  networkDeviceId: string;
  interfaceIndex: number;
  name?: string | undefined;
  isOperationallyUp?: boolean | undefined;
  isAdministrativelyUp?: boolean | undefined;
  /*
   * The negotiated speed, in Mbps. NULL as the database hands back a row
   * with none, and 0 from an agent that reports none: both reach the edge
   * as no speed at all.
   */
  speedInMbps?: number | null | undefined;
  utilizationPercent?: number | undefined;
  inRateMbps?: number | undefined;
  outRateMbps?: number | undefined;
  errorsPerSecond?: number | undefined;
}

/*
 * One discovered endpoint row (NetworkEndpoint), reduced to what rendering
 * needs. Endpoints attach to their switch via an "fdb" edge; rows without a
 * resolvable attachment are dropped (and counted) rather than floated.
 */
export interface TopologyEndpointInput {
  id: string;
  macAddress: string;
  ipAddress?: string | undefined;
  vendor?: string | undefined;
  classification?: string | undefined;
  vlanId?: number | undefined;
  attachedNetworkDeviceId?: string | undefined;
  attachedInterfaceIndex?: number | undefined;
  attachedPortName?: string | undefined;
  lastSeenAt?: Date | undefined;
  /*
   * The site of the switch that learned this MAC, stamped by the endpoint
   * service when the attachment was written. A string for the same reason
   * TopologyDeviceInput.siteId is one.
   */
  siteId?: string | undefined;
  // What a network controller calls it. See NetworkEndpoint.hostname.
  hostname?: string | undefined;
  /*
   * The controller that reported where it is, when one did. Decides how long
   * lastSeenAt counts as current: a controller is read far less often than a
   * switch is walked.
   */
  attachmentSource?: string | undefined;
}

/*
 * One operator-declared link (NetworkDeviceLink), reduced to what the graph
 * needs. These exist for cables neither discovery protocol can see: a device
 * with LLDP/CDP disabled, one that speaks neither, or a monitor-backed device
 * that is never walked at all.
 */
export interface TopologyManualLinkInput {
  fromDeviceId: string;
  toDeviceId: string;
  name?: string | undefined;
  fromPortName?: string | undefined;
  toPortName?: string | undefined;
  // Health from a bound Monitor, already reduced by the caller.
  monitorStatus?: "up" | "down" | undefined;
  /*
   * Whichever end the operator declared the parent, when they declared
   * one. Must be `fromDeviceId` or `toDeviceId`; anything else is dropped
   * rather than drawn, because a parent that is not on the link cannot be
   * rendered as one and a wrong hierarchy is worse than an inferred one.
   */
  parentDeviceId?: string | undefined;
}

/*
 * buildTopology's result: the wire-format NetworkTopology plus endpoint
 * bookkeeping. The extra fields are optional on the wire type, so older
 * readers are unaffected.
 */
export interface TopologyBuildResult extends NetworkTopology {
  // Endpoints skipped because they had no attachment in the graph.
  droppedEndpointCount?: number | undefined;
  // True when more attachable endpoints existed than the render cap allows.
  endpointsTruncated?: boolean | undefined;
  /*
   * Endpoints that turned out to BE a managed device - matched to one by
   * MAC or by site-scoped address - and were therefore drawn as a link to
   * that device's own node rather than as a node of their own. Reported so
   * the count of what the switches learned still adds up: rendered +
   * dropped + adopted is every row the caller passed in (less truncation).
   * A row that turned out to be a peer a neighbour protocol already drew is
   * counted here too: it is the same box, and it mints no node either.
   */
  adoptedEndpointCount?: number | undefined;
  /*
   * Nodes removed because the project hid them. Always reported, even when
   * zero: a map that quietly drops things is the same failure as a map that
   * quietly invents them, and this is what the "N hidden — show" affordance
   * counts.
   */
  suppressedNodeCount?: number | undefined;
}

/*
 * A neighbor claim from either discovery protocol, normalized so LLDP and
 * CDP entries flow through the same match/dedupe/enrich pipeline.
 */
interface NeighborClaim {
  /*
   * Which protocols reported it: one for a walk's neighbour entry. A
   * controller says both, one or - when it says nothing about how it knows -
   * neither, which readers take to mean a discovered link all the same.
   */
  protocols: Array<NetworkTopologyLinkProtocol>;
  /*
   * Every identifier this report offers for the peer, strongest source
   * first — LLDP's remoteSysName ahead of its remoteChassisId, CDP's
   * remoteDeviceId on its own. Plural because a chassis id is frequently
   * the ONLY thing a peer advertises, and it names a device we already
   * manage exactly as well as a sysName does.
   */
  identifiers: Array<string>;
  displayName: string | undefined;
  // True when displayName came from an advertised name, not a chassis id.
  hasAdvertisedName: boolean;
  /*
   * The name as it was advertised, when displayName is a reading of it.
   * Unmanaged node ids are built from this, so reading a Meraki name does not
   * move the peers that were pinned or hidden under the name as it arrives.
   */
  advertisedName: string | undefined;
  localInterfaceIndex: number | undefined;
  // A controller names this end's port rather than giving its ifIndex.
  localPortName: string | undefined;
  remotePortId: string | undefined;
  // CDP-only: the platform string the neighbor advertises about itself.
  remotePlatform: string | undefined;
  /*
   * The management address the peer advertises (CDP cdpCacheAddress, LLDP
   * lldpRemManAddrTable). Deliberately NOT one of `identifiers`: it is a
   * match key of its own kind, because an address and a name are not
   * interchangeable evidence — see MatchKeyKind "ip".
   */
  remoteIpAddress: string | undefined;
  /*
   * The device at the far end, when whoever reported this already knows:
   * a controller, which matched it by serial number when it was read.
   */
  peerDeviceId: string | undefined;
  // The controller that reported it, when one did.
  reportedBy: string | undefined;
}

/*
 * How a device can be recognized, strongest evidence first.
 *
 * "name"      — something the device answers to (sysName, hostname, or the
 *               row's own name); what both discovery protocols advertise.
 * "serial"    — the ENTITY-MIB chassis serial, which is what LLDP
 *               chassis-id subtype 7 ("locally assigned") usually carries.
 * "mac"       — an interface MAC; LLDP chassis-id subtype 4 IS a MAC.
 * "ip"        — a management address: the device's own hostname when that
 *               hostname is an address, against the address a neighbor
 *               advertises for itself. This is how a device imported from
 *               a subnet sweep — hostname `10.0.0.7`, name whatever its
 *               sysName said — stops being drawn as a stranger by the
 *               switch it hangs off, which advertises its address and
 *               nothing that looks like its name.
 * "shortHost" — the first label of an FQDN, so `sw01.corp.local` and
 *               `sw01` are read as one device. Deliberately weakest: it
 *               throws information away, so it may only decide a match no
 *               stronger key could.
 */
type MatchKeyKind = "name" | "serial" | "mac" | "ip" | "shortHost";

const MATCH_KEY_KINDS_STRONGEST_FIRST: ReadonlyArray<MatchKeyKind> = [
  "name",
  "serial",
  "mac",
  "ip",
  "shortHost",
];

/*
 * The kinds strong enough to say "these two reports describe one peer".
 *
 * shortHost is excluded on purpose: `sw01.site-a` and `sw01.site-b` share
 * one, and merging those would invent a device nobody owns. Against a
 * MANAGED device the same key is safe, because a key two devices both
 * claim is dropped from the index entirely rather than guessed at.
 *
 * "ip" is excluded for exactly the same reason and more sharply: every
 * branch site in an estate has a `10.0.0.1`, so merging on an address
 * would fuse one gateway per site into a single node on a project-wide
 * map. The ambiguity guard makes the same key safe against managed
 * devices — a key two of them claim is deleted rather than guessed at —
 * but there is no such guard between two strangers.
 */
const PEER_IDENTITY_KINDS: ReadonlySet<MatchKeyKind> = new Set<MatchKeyKind>([
  "name",
  "serial",
  "mac",
]);

interface MatchKey {
  kind: MatchKeyKind;
  value: string;
}

/*
 * One neighbor report, with its peer already resolved. Claims are resolved
 * in a pass of their own because the identity of an UNMANAGED peer is not
 * knowable from a single report: two switches can describe the same
 * stranger by different identifiers, and only the whole set says they meant
 * one box.
 */
interface ResolvedClaim {
  device: TopologyDeviceInput;
  claim: NeighborClaim;
  // Set when the claim named a device in this graph.
  matchedDeviceId: string | undefined;
  // Populated otherwise: the keys this unmanaged peer is known by.
  peerAliases: Array<MatchKey>;
}

/*
 * One endpoint row recognised as a managed device, and by which evidence.
 * See planEndpointAdoption.
 */
interface AdoptionMatch {
  device: TopologyDeviceInput;
  matchedByMac: boolean;
}

interface AdoptionCandidate {
  endpoint: TopologyEndpointInput;
  matchedByMac: boolean;
}

interface EndpointAdoptionPlan {
  // Every endpoint that IS a managed device, whether or not it draws.
  deviceByEndpointId: Map<string, TopologyDeviceInput>;
  // The one endpoint per device that draws its cable.
  drawnEndpointIds: Set<string>;
}

/*
 * Hoisted so the literal is not the object of a member expression, which
 * `wrap-regex` and Prettier cannot agree on.
 */
const IPV4_PATTERN: RegExp = /^\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}$/;

/*
 * A port's number, however a switch spells it: "Port 3", "port3", "3" or
 * "port 03" are one port. Meraki's dashboard names a port by its number
 * while its SNMP agent says "port3", and without this a link it reports
 * cannot find the interface row that holds the port's state. Anything with
 * more structure ("Gi0/3") stays what it is.
 */
const NUMBERED_PORT_PATTERN: RegExp = /^(?:port)?\s?0*(\d{1,6})$/;

/*
 * Whether a string really is a v4 address, octet bounds included.
 *
 * IPV4_PATTERN above is deliberately left as the loose shape check it has
 * always been — it decides only whether shortening a name to its first
 * label would be nonsense, and "999.999.999.999" is nonsense to shorten
 * either way. This is the strict test, used wherever the value is treated
 * AS an address: as a match key, and as the address the map shows for a
 * peer and the create form pre-fills a hostname from. A neighbour report is
 * whatever the far end chose to advertise, so a v6 literal, a hostname or a
 * malformed quad can all arrive here, and none of them is something a probe
 * can be pointed at.
 */
function isIpv4Address(value: string | undefined): boolean {
  if (!value || !IPV4_PATTERN.test(value)) {
    return false;
  }

  return value.split(".").every((octet: string) => {
    return parseInt(octet, 10) <= 255;
  });
}

// Endpoint nodes rendered per graph; the slice is deterministic (by MAC).
const ENDPOINT_RENDER_CAP: number = 2000;

/*
 * The built-in roles that sit at the top of a network, for the parent rule
 * in drawAdoptedEndpoint when the project has not stamped its own answer.
 * Mirrors the isCoreLayer flags in DEFAULT_NETWORK_DEVICE_ROLES, which is
 * the seed every project's role table starts from.
 */
const BUILT_IN_CORE_LAYER_ROLES: ReadonlySet<string> = new Set<string>([
  "router",
  "firewall",
  "loadBalancer",
]);

/*
 * How long an ARP/FDB-learned endpoint keeps its "up" colour after the last
 * walk that saw it. Shares ENDPOINT_WALK_WINDOW_MS with EndpointAttachmentUtil
 * and the device Overview's "Connected to" card so every surface ages
 * endpoints out on the exact same 60-minute window.
 */
const ENDPOINT_FRESH_WINDOW_MS: number = ENDPOINT_WALK_WINDOW_MS;

/*
 * How long one endpoint row's sighting stays current, by who saw it: the
 * window the map keeps an endpoint "up" for and adopts one by its address
 * within. The Discovered Devices list asks here too (issue #5775), so the
 * list and the map agree about which rows are current, and so about which
 * are monitored.
 */
export function getEndpointSightingWindowMs(
  attachmentSource: string | undefined,
): number {
  return EndpointAttachmentUtil.getSightingWindowMs(
    attachmentSource,
    ENDPOINT_FRESH_WINDOW_MS,
  );
}

export default class NetworkTopologyUtil {
  /*
   * Builds the topology graph from every device in a project. Nodes are the
   * devices; LLDP and CDP neighbors that match another device (by name,
   * serial, interface MAC or FQDN short form — see MatchKeyKind) become
   * edges, and neighbors that match nothing become lightweight "unmanaged"
   * nodes so links don't dead-end. Reports that share an identity-grade
   * alias are one unmanaged node, however many switches saw it. Edges are
   * undirected and deduplicated — a link reported from both ends, or by
   * both protocols, appears once with the union of what each report knew
   * (ports, protocols, per-end interface state). Undirected in the sense
   * that neither end is privileged by how the edge was discovered: an edge
   * carries a direction only where an operator declared one, as
   * `parentNodeId`. When `interfaces` rows are
   * provided, each edge end whose interface is identifiable carries its
   * operational state (up/down, utilization, rates). When `endpoints` rows
   * are provided, each one that attaches to a device in the graph becomes an
   * "endpoint" node linked by an "fdb" edge (capped, deterministic by MAC);
   * the rest are dropped and counted in droppedEndpointCount.
   */
  public static buildTopology(
    devices: Array<TopologyDeviceInput>,
    now: Date,
    interfaces: Array<TopologyInterfaceInput> = [],
    endpoints: Array<TopologyEndpointInput> = [],
    manualLinks: Array<TopologyManualLinkInput> = [],
    suppressedNodeKeys: ReadonlySet<string> = new Set<string>(),
    deviceRoles: ReadonlyArray<TopologyDeviceRoleInput> = [],
  ): TopologyBuildResult {
    const nodes: Array<NetworkTopologyNode> = [];

    /*
     * The project's configured roles, indexed by key. Passing none is a
     * supported case - the nodes then carry no role stamp and every consumer
     * falls back to the built-in labels, shapes and core set, which is exactly
     * the map drawn before roles were configurable.
     */
    const roleIndex: Map<string, TopologyDeviceRoleInput> =
      buildDeviceRoleIndex(deviceRoles);

    /*
     * Index managed devices by every identifier a neighbor entry could
     * reference. A key TWO devices both claim is deleted rather than
     * resolved: last-writer-wins would quietly draw the link to whichever
     * device happened to be indexed second, and a wrong cable on a network
     * map is worse than a missing one.
     */
    const deviceByMatchKey: Map<string, TopologyDeviceInput> = new Map();
    const ambiguousMatchKeyIds: Set<string> = new Set<string>();
    for (const device of devices) {
      for (const key of NetworkTopologyUtil.matchKeysForDevice(device)) {
        const keyId: string = NetworkTopologyUtil.matchKeyId(key);
        const existing: TopologyDeviceInput | undefined =
          deviceByMatchKey.get(keyId);
        if (existing && existing.id !== device.id) {
          ambiguousMatchKeyIds.add(keyId);
          continue;
        }
        deviceByMatchKey.set(keyId, device);
      }
    }
    for (const keyId of ambiguousMatchKeyIds) {
      deviceByMatchKey.delete(keyId);
    }

    // Index interface rows by (device, index) and by (device, name).
    const interfaceByDeviceAndIndex: Map<string, TopologyInterfaceInput> =
      new Map();
    const interfaceByDeviceAndName: Map<string, TopologyInterfaceInput> =
      new Map();
    for (const row of interfaces) {
      interfaceByDeviceAndIndex.set(
        `${row.networkDeviceId}::${row.interfaceIndex}`,
        row,
      );
      const nameKey: string | undefined = NetworkTopologyUtil.normalizeKey(
        row.name,
      );
      if (nameKey) {
        interfaceByDeviceAndName.set(`${row.networkDeviceId}::${nameKey}`, row);
      }
    }

    /*
     * The same rows by port number, for an end that was named rather than
     * indexed. A number two interfaces of one device answer to is nobody's:
     * a port's state drawn on the wrong port is worse than none.
     */
    const interfaceByDeviceAndPort: Map<string, TopologyInterfaceInput> =
      new Map();
    const ambiguousPortKeys: Set<string> = new Set<string>();
    for (const row of interfaces) {
      const portNumber: string | undefined = NetworkTopologyUtil.portNumberOf(
        row.name,
      );
      if (!portNumber) {
        continue;
      }
      const portKey: string = `${row.networkDeviceId}::${portNumber}`;
      if (interfaceByDeviceAndPort.has(portKey)) {
        ambiguousPortKeys.add(portKey);
      }
      interfaceByDeviceAndPort.set(portKey, row);
    }
    for (const portKey of ambiguousPortKeys) {
      interfaceByDeviceAndPort.delete(portKey);
    }

    // Kept aside so the diagnostics pass below can read it back per node.
    const isNeighborDiscoveryEnabledById: Map<string, boolean | undefined> =
      new Map<string, boolean | undefined>();

    /*
     * Managed nodes by id, for the endpoint adoption pass: a device found
     * in a switch's forwarding table is stamped with what the table knew
     * about it (MAC, address, VLAN), and the parent rule reads its role.
     */
    const deviceNodeById: Map<string, NetworkTopologyNode> = new Map<
      string,
      NetworkTopologyNode
    >();

    for (const device of devices) {
      isNeighborDiscoveryEnabledById.set(
        device.id,
        device.isNeighborDiscoveryEnabled,
      );
      const deviceRole: NetworkTopologyDeviceRole = resolveDeviceRole(
        device.deviceRole,
        {
          sysDescr: device.sysDescr,
          sysObjectId: device.sysObjectId,
          vendor: device.vendor,
          deviceModel: device.deviceModel,
          name: device.name,
          sysName: device.sysName || device.hostname,
        },
      );

      const deviceNode: NetworkTopologyNode = {
        id: device.id,
        name: device.name,
        isManaged: true,
        kind: "device",
        role: deviceRole,
        status: NetworkTopologyUtil.deviceStatus(device, now),
        interfacesUp: device.interfacesUp,
        interfacesDown: device.interfacesDown,
        sysName: device.sysName,
        vendor: device.vendor,
        deviceModel: device.deviceModel,
        /*
         * The declared or learned MAC, whether or not a forwarding table
         * has found it yet: the drawer shows it, and an operator checking
         * why a device floats wants to see what the map was looking for.
         * Normalised so it reads the same as the endpoint rows beside it.
         */
        macAddress: normalizeMac(device.macAddress),
      };

      /*
       * Only when there is one, so a node whose monitor is checked - and
       * every node of an older caller - carries no such field at all.
       */
      if (device.monitorNotChecked) {
        deviceNode.monitorNotChecked = {
          monitorId: device.monitorNotChecked.monitorId,
          reason: device.monitorNotChecked.reason,
        };
      }

      /*
       * The address it is polled at, when that is an IP: drawn under its
       * name and searched by (issue #5775). A device registered by a DNS
       * name has no address of its own to show here - the endpoint row a
       * switch learned for it may still lend it one (stampAdoptedIdentity).
       */
      const polledAddress: string = (device.hostname || "").trim();
      if (isIpAddressLiteral(polledAddress)) {
        deviceNode.ipAddress = polledAddress;
      }

      /*
       * The configured role, when the project has one for this key. The
       * assignment is looked up ahead of the classifier's answer, so a device
       * an operator gave a CUSTOM role ("PoS Terminal") is drawn as that role
       * even though `role` above can only ever be one of the built-in twelve.
       */
      applyRoleStamp(
        deviceNode,
        stampForRoleKey(
          roleKeyForNode(device.deviceRole, deviceRole),
          roleIndex,
        ),
      );

      nodes.push(deviceNode);
      deviceNodeById.set(device.id, deviceNode);
    }

    const edgeByKey: Map<string, NetworkTopologyEdge> = new Map();

    const deviceById: Map<string, TopologyDeviceInput> = new Map<
      string,
      TopologyDeviceInput
    >();
    for (const device of devices) {
      deviceById.set(device.id, device);
    }

    /*
     * Resolve every neighbor report before drawing anything.
     *
     * A managed match is decidable from one report, but the IDENTITY of an
     * unmanaged peer is not: the switch at one end may know its neighbor's
     * sysName while the switch at the other end knows only its chassis MAC,
     * and only the whole set of reports says those two describe one box.
     */
    const resolvedClaims: Array<ResolvedClaim> = [];
    for (const device of devices) {
      for (const claim of NetworkTopologyUtil.neighborClaimsForDevice(device)) {
        const candidates: Array<MatchKey> =
          NetworkTopologyUtil.candidateKeysForClaim(claim);

        // Whoever knows the far end for certain outranks any key.
        let matched: TopologyDeviceInput | undefined = claim.peerDeviceId
          ? deviceById.get(claim.peerDeviceId)
          : undefined;

        if (!matched && candidates.length === 0) {
          continue;
        }

        // Candidates arrive strongest-first, so the first hit is the best one.
        for (const candidate of candidates) {
          if (matched) {
            break;
          }
          matched = deviceByMatchKey.get(
            NetworkTopologyUtil.matchKeyId(candidate),
          );
        }

        if (matched && matched.id === device.id) {
          // Self-referential neighbor entry; skip.
          continue;
        }

        /*
         * Recorded on MATCHED claims too, not just unmatched ones.
         *
         * They are what says "these two reports are about one box", and
         * that question is now asked of matched claims as well: a claim can
         * match by an address its sibling does not carry, and without the
         * aliases there is nothing to carry the answer back along. See
         * propagateMatchesAcrossPeerGroups.
         */
        resolvedClaims.push({
          device: device,
          claim: claim,
          matchedDeviceId: matched ? matched.id : undefined,
          peerAliases: candidates.filter((candidate: MatchKey) => {
            return PEER_IDENTITY_KINDS.has(candidate.kind);
          }),
        });
      }
    }

    const settledClaims: Array<ResolvedClaim> =
      NetworkTopologyUtil.propagateMatchesAcrossPeerGroups(resolvedClaims);

    const peerNodeIdByClaim: Map<ResolvedClaim, string> =
      NetworkTopologyUtil.buildUnmanagedPeerNodes(
        settledClaims,
        nodes,
        roleIndex,
      );

    for (const resolved of settledClaims) {
      const device: TopologyDeviceInput = resolved.device;
      const claim: NeighborClaim = resolved.claim;
      const matchedId: string | undefined = resolved.matchedDeviceId;
      const toNodeId: string | undefined =
        matchedId || peerNodeIdByClaim.get(resolved);
      if (!toNodeId) {
        continue;
      }

      // The reporting device's own end, enriched from its interface row.
      let localEndpoint: NetworkTopologyEdgeEndpoint | undefined = undefined;
      let localPortLabel: string | undefined = undefined;
      if (claim.localInterfaceIndex !== undefined) {
        const localInterface: TopologyInterfaceInput | undefined =
          interfaceByDeviceAndIndex.get(
            `${device.id}::${claim.localInterfaceIndex}`,
          );
        /*
         * The row's state, copied as every other end's is, under the index
         * the claim names - which stands even when no row has it yet.
         */
        localEndpoint = {
          ...NetworkTopologyUtil.endpointOfInterface(localInterface),
          interfaceIndex: claim.localInterfaceIndex,
        };
        localPortLabel =
          localInterface?.name || `if${claim.localInterfaceIndex}`;
      } else if (claim.localPortName) {
        // A controller's end: named, and a walk may know that port's state.
        localEndpoint = NetworkTopologyUtil.endpointOfInterface(
          NetworkTopologyUtil.interfaceForPortLabel(
            device.id,
            claim.localPortName,
            interfaceByDeviceAndName,
            interfaceByDeviceAndPort,
          ),
        );
        localPortLabel = localEndpoint?.interfaceName || claim.localPortName;
      }

      /*
       * The far end: best-effort — the advertised remote port id often
       * matches the remote device's interface name (e.g. "GigabitEthernet
       * 0/1"). Only attach data when it does; a bare port id string stays
       * in toPort.
       */
      let remoteEndpoint: NetworkTopologyEdgeEndpoint | undefined = undefined;
      if (matchedId && claim.remotePortId) {
        remoteEndpoint = NetworkTopologyUtil.endpointOfInterface(
          NetworkTopologyUtil.interfaceForPortLabel(
            matchedId,
            claim.remotePortId,
            interfaceByDeviceAndName,
            interfaceByDeviceAndPort,
          ),
        );
      }

      // Undirected dedupe: canonicalize the endpoint pair.
      const edgeKey: string = [device.id, toNodeId].sort().join("::");
      const existing: NetworkTopologyEdge | undefined = edgeByKey.get(edgeKey);

      if (!existing) {
        edgeByKey.set(edgeKey, {
          fromNodeId: device.id,
          toNodeId: toNodeId,
          fromPort: localPortLabel,
          toPort: claim.remotePortId,
          protocols: [...claim.protocols],
          fromInterface: localEndpoint,
          toInterface: remoteEndpoint,
          reportedBy: claim.reportedBy,
        });
        continue;
      }

      /*
       * Same link reported again — from the other end, or by the other
       * protocol. Merge instead of dropping so both ends keep the best
       * data anyone reported about them.
       */
      for (const protocol of claim.protocols) {
        if (existing.protocols && !existing.protocols.includes(protocol)) {
          existing.protocols.push(protocol);
        }
      }
      existing.reportedBy = existing.reportedBy || claim.reportedBy;

      if (existing.fromNodeId === device.id) {
        existing.fromPort = existing.fromPort || localPortLabel;
        existing.toPort = existing.toPort || claim.remotePortId;
        existing.fromInterface = NetworkTopologyUtil.mergeEndpoints(
          existing.fromInterface,
          localEndpoint,
        );
        existing.toInterface = NetworkTopologyUtil.mergeEndpoints(
          existing.toInterface,
          remoteEndpoint,
        );
      } else {
        existing.toPort = existing.toPort || localPortLabel;
        existing.fromPort = existing.fromPort || claim.remotePortId;
        existing.toInterface = NetworkTopologyUtil.mergeEndpoints(
          existing.toInterface,
          localEndpoint,
        );
        existing.fromInterface = NetworkTopologyUtil.mergeEndpoints(
          existing.fromInterface,
          remoteEndpoint,
        );
      }
    }

    const deviceNodeIds: Set<string> = new Set(
      devices.map((device: TopologyDeviceInput) => {
        return device.id;
      }),
    );

    /*
     * --- Operator-declared links ---
     *
     * Merged into the SAME edge map the discovery protocols write to, so a
     * cable somebody drew by hand and the same cable LLDP later reports are
     * one line carrying both protocols — not two lines between one pair of
     * boxes, which is exactly the duplicate an operator would read as a
     * second physical link.
     *
     * Ends outside this graph are skipped rather than drawn: a link to a
     * device in another site (or one since archived) has nothing to attach
     * to here.
     */
    for (const link of manualLinks) {
      if (
        !deviceNodeIds.has(link.fromDeviceId) ||
        !deviceNodeIds.has(link.toDeviceId) ||
        link.fromDeviceId === link.toDeviceId
      ) {
        continue;
      }

      /*
       * A declared parent is only meaningful if it is one of the two ends.
       * The service refuses anything else at write time, so this is a
       * second line rather than the only one — it also covers rule-derived
       * links, which never pass through that service.
       */
      const declaredParentId: string | undefined =
        link.parentDeviceId === link.fromDeviceId ||
        link.parentDeviceId === link.toDeviceId
          ? link.parentDeviceId
          : undefined;

      const edgeKey: string = [link.fromDeviceId, link.toDeviceId]
        .sort()
        .join("::");
      const existing: NetworkTopologyEdge | undefined = edgeByKey.get(edgeKey);

      if (!existing) {
        edgeByKey.set(edgeKey, {
          fromNodeId: link.fromDeviceId,
          toNodeId: link.toDeviceId,
          fromPort: link.fromPortName,
          toPort: link.toPortName,
          protocols: ["manual"],
          monitorState: link.monitorStatus,
          name: link.name,
          parentNodeId: declaredParentId,
        });
        continue;
      }

      if (existing.protocols && !existing.protocols.includes("manual")) {
        existing.protocols.push("manual");
      }

      /*
       * Discovered data wins on the shared fields — it is measured, and the
       * hand-typed port is a best recollection. The operator's name and the
       * monitor's verdict have no discovered counterpart, so they always
       * apply.
       */
      if (existing.fromNodeId === link.fromDeviceId) {
        existing.fromPort = existing.fromPort || link.fromPortName;
        existing.toPort = existing.toPort || link.toPortName;
      } else {
        existing.toPort = existing.toPort || link.fromPortName;
        existing.fromPort = existing.fromPort || link.toPortName;
      }
      existing.name = existing.name || link.name;
      existing.monitorState = existing.monitorState ?? link.monitorStatus;
      /*
       * First declaration wins, matching the ordering the caller already
       * relies on: explicit links are merged before rule-derived ones, so
       * a hierarchy somebody set on the link itself beats a rule that
       * happens to cover the same pair. The specific statement beats the
       * general one — the same precedence the ports and the name use.
       */
      existing.parentNodeId = existing.parentNodeId || declaredParentId;
    }

    const edges: Array<NetworkTopologyEdge> = Array.from(edgeByKey.values());

    /*
     * --- Why a device has no links ---
     *
     * Attached to every managed node, so the detail panel can answer "the
     * router is not linked to anything" with a cause instead of a shrug.
     * Built from the claims that were just resolved: the unmatched ones are
     * the actionable evidence — a renamed peer, a device nobody has added
     * yet — and they are otherwise thrown away here.
     */
    const reportedNeighborCountByDeviceId: Map<string, number> = new Map<
      string,
      number
    >();
    const unmatchedIdentifiersByDeviceId: Map<string, Array<string>> = new Map<
      string,
      Array<string>
    >();

    for (const resolved of settledClaims) {
      const deviceId: string = resolved.device.id;
      reportedNeighborCountByDeviceId.set(
        deviceId,
        (reportedNeighborCountByDeviceId.get(deviceId) || 0) + 1,
      );

      if (resolved.matchedDeviceId) {
        continue;
      }

      /*
       * The address is the last resort, and it is a real answer: a report
       * that carried nothing but a management address still counts as a
       * neighbour, and "none of them matched: 10.0.0.42" is something an
       * operator can act on. Without it such a device reports a neighbour
       * count with nothing to show for it, and the panel — which needs one
       * of these two to say anything at all — falls silent on exactly the
       * isolated device somebody opened the drawer to ask about.
       */
      const identifier: string | undefined =
        resolved.claim.displayName ||
        resolved.claim.identifiers[0] ||
        resolved.claim.remoteIpAddress;
      if (!identifier) {
        continue;
      }
      const bucket: Array<string> | undefined =
        unmatchedIdentifiersByDeviceId.get(deviceId);
      if (bucket) {
        if (!bucket.includes(identifier)) {
          bucket.push(identifier);
        }
      } else {
        unmatchedIdentifiersByDeviceId.set(deviceId, [identifier]);
      }
    }

    /*
     * What could have placed a device that reports nobody, site by site. An
     * explanation has to be about the device's own site: a project-wide count
     * would tell a store with no collector that everything is in order
     * because a store across the country has one.
     */
    const collectorCountBySite: Map<string, number> = new Map<string, number>();
    const controllerCountBySite: Map<string, number> = new Map<
      string,
      number
    >();
    for (const device of devices) {
      const siteKey: string = siteKeyOf(device.siteId);
      if (device.isEndpointCollectionEnabled) {
        collectorCountBySite.set(
          siteKey,
          (collectorCountBySite.get(siteKey) || 0) + 1,
        );
      }
      if (device.isDescribedByController) {
        controllerCountBySite.set(
          siteKey,
          (controllerCountBySite.get(siteKey) || 0) + 1,
        );
      }
    }

    for (const node of nodes) {
      if (node.kind !== "device") {
        continue;
      }
      const device: TopologyDeviceInput | undefined = deviceById.get(node.id);
      const siteKey: string = siteKeyOf(device?.siteId);
      node.diagnostics = {
        isNeighborDiscoveryEnabled: isNeighborDiscoveryEnabledById.get(node.id),
        reportedNeighborCount:
          reportedNeighborCountByDeviceId.get(node.id) || 0,
        unmatchedNeighborIdentifiers:
          unmatchedIdentifiersByDeviceId.get(node.id) || [],
        placement: {
          hasMacAddress: Boolean(normalizeMac(device?.macAddress)),
          hasAddressKey: isIpv4Address(
            NetworkTopologyUtil.normalizeKey(device?.hostname),
          ),
          siteEndpointCollectorCount: collectorCountBySite.get(siteKey) || 0,
          siteControllerDeviceCount: controllerCountBySite.get(siteKey) || 0,
        },
      };
    }

    // --- Endpoint nodes + fdb edges ---

    /*
     * Deterministic render order: by normalized MAC, then id, so the capped
     * slice is stable across rebuilds regardless of query order.
     */
    const sortedEndpoints: Array<TopologyEndpointInput> = [...endpoints].sort(
      (a: TopologyEndpointInput, b: TopologyEndpointInput) => {
        const aMac: string = normalizeMac(a.macAddress) || a.macAddress;
        const bMac: string = normalizeMac(b.macAddress) || b.macAddress;
        if (aMac !== bMac) {
          return aMac < bMac ? -1 : 1;
        }
        return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
      },
    );

    let droppedEndpointCount: number = 0;
    let renderedEndpointCount: number = 0;
    let endpointsTruncated: boolean = false;
    let adoptedEndpointCount: number = 0;

    /*
     * --- Endpoints that ARE managed devices ---
     *
     * A ping-only register, handset or kiosk is a NetworkDevice with a node
     * of its own, and it is ALSO a MAC some switch learned on an access
     * port - which until now was drawn as a second, anonymous node hanging
     * off that switch while the device's own node floated with no link at
     * all (issue #3489). The index below is what lets the two be recognised
     * as one box, so the forwarding-table evidence draws the device's cable
     * instead of a stranger's.
     */
    const adoption: EndpointAdoptionPlan =
      NetworkTopologyUtil.planEndpointAdoption(
        devices,
        sortedEndpoints,
        deviceNodeIds,
        now,
      );

    /*
     * --- Endpoints that ARE a peer already on the map ---
     *
     * A desk phone speaks LLDP, so its switch reports it as a neighbour; and
     * it is a client on a port, so Meraki lists it too. Those two sources are
     * one handset, and left alone the map draws it twice, on one port. The
     * neighbour keeps its node - it says more about the link - and takes
     * what the endpoint row knows.
     */
    const peerNodeByMac: Map<string, NetworkTopologyNode> =
      NetworkTopologyUtil.indexPeerNodesByMac(peerNodeIdByClaim, nodes);

    for (const endpoint of sortedEndpoints) {
      if (
        !endpoint.attachedNetworkDeviceId ||
        !deviceNodeIds.has(endpoint.attachedNetworkDeviceId)
      ) {
        // No attachment in this graph — nothing to hang the node off.
        droppedEndpointCount++;
        continue;
      }

      const adoptedDevice: TopologyDeviceInput | undefined =
        adoption.deviceByEndpointId.get(endpoint.id);

      if (adoptedDevice) {
        /*
         * Counted before the render cap, and never against it: an adopted
         * endpoint mints no node, so it cannot crowd out one that does.
         */
        adoptedEndpointCount++;

        if (adoption.drawnEndpointIds.has(endpoint.id)) {
          NetworkTopologyUtil.drawAdoptedEndpoint({
            endpoint: endpoint,
            device: adoptedDevice,
            deviceNode: deviceNodeById.get(adoptedDevice.id),
            edgeByKey: edgeByKey,
            edges: edges,
            interfaceByDeviceAndIndex: interfaceByDeviceAndIndex,
            interfaceByDeviceAndName: interfaceByDeviceAndName,
            interfaceByDeviceAndPort: interfaceByDeviceAndPort,
          });
        }
        continue;
      }

      const peerNode: NetworkTopologyNode | undefined = peerNodeByMac.get(
        normalizeMac(endpoint.macAddress) || endpoint.macAddress,
      );

      if (peerNode) {
        adoptedEndpointCount++;
        NetworkTopologyUtil.stampPeerIdentity(peerNode, endpoint);
        continue;
      }

      if (renderedEndpointCount >= ENDPOINT_RENDER_CAP) {
        endpointsTruncated = true;
        continue;
      }
      renderedEndpointCount++;

      const nodeId: string = `endpoint:${endpoint.id}`;
      /*
       * What somebody called it, then what it can be told by: a person's
       * classification, the name it has in its controller, its address, its
       * MAC. Never its maker's name, which every register in a store shares
       * (issue #5775: a map of identical "Verifone" boxes) - the maker is
       * the line under an unnamed device's address instead.
       */
      const endpointName: string =
        getDiscoveredDeviceName(endpoint) || endpoint.macAddress;
      const endpointRole: NetworkTopologyDeviceRole = classifyEndpointRole({
        classification: endpoint.classification,
        vendor: endpoint.vendor,
        name: endpointName,
      });

      const endpointNode: NetworkTopologyNode = {
        id: nodeId,
        name: endpointName,
        isManaged: false,
        kind: "endpoint",
        role: endpointRole,
        status: NetworkTopologyUtil.statusFromLastSeen(
          endpoint.lastSeenAt,
          now,
          endpoint.attachmentSource,
        ),
        vendor: endpoint.vendor,
        macAddress: endpoint.macAddress,
        ipAddress: endpoint.ipAddress,
        classification: endpoint.classification,
        vlanId: endpoint.vlanId,
        hostname: endpoint.hostname,
      };

      /*
       * Endpoints are stamped too, so a project that renamed "IP phone" sees
       * the new name on the handsets its switches learned. It cannot change
       * where they sit: the layouts put every endpoint in its switch's group
       * box before they ever look at a role, so isCoreLayerRole is inert here
       * by construction rather than by omission.
       */
      applyRoleStamp(
        endpointNode,
        stampForRoleKey(roleKeyForNode(undefined, endpointRole), roleIndex),
      );

      nodes.push(endpointNode);

      // Port label + interface state on the switch end, when identifiable.
      const switchInterface: TopologyInterfaceInput | undefined =
        NetworkTopologyUtil.interfaceOfAttachment(
          endpoint,
          interfaceByDeviceAndIndex,
          interfaceByDeviceAndName,
          interfaceByDeviceAndPort,
        );
      let fromPort: string | undefined =
        endpoint.attachedPortName || switchInterface?.name;
      if (!fromPort && typeof endpoint.attachedInterfaceIndex === "number") {
        fromPort = `if${endpoint.attachedInterfaceIndex}`;
      }

      edges.push({
        fromNodeId: endpoint.attachedNetworkDeviceId,
        toNodeId: nodeId,
        fromPort: fromPort,
        protocols: ["fdb"],
        learnedByNodeId: endpoint.attachedNetworkDeviceId,
        fromInterface: NetworkTopologyUtil.endpointOfInterface(switchInterface),
        reportedBy: endpoint.attachmentSource,
      });
    }

    /*
     * --- Hidden nodes ---
     *
     * Applied last, on the finished graph, so a suppressed node cannot
     * change how anything else resolved. Hiding a switch must not silently
     * re-route its neighbours' links or turn its peers into strangers — it
     * takes the box off the map and nothing more. Its edges go with it,
     * because a line to a node that is not drawn is a line into empty space.
     */
    if (suppressedNodeKeys.size === 0) {
      return {
        nodes,
        edges,
        droppedEndpointCount,
        endpointsTruncated,
        adoptedEndpointCount,
        suppressedNodeCount: 0,
      };
    }

    const visibleNodes: Array<NetworkTopologyNode> = nodes.filter(
      (node: NetworkTopologyNode) => {
        return !suppressedNodeKeys.has(node.id);
      },
    );
    const visibleNodeIds: Set<string> = new Set<string>(
      visibleNodes.map((node: NetworkTopologyNode) => {
        return node.id;
      }),
    );

    return {
      nodes: visibleNodes,
      edges: edges.filter((edge: NetworkTopologyEdge) => {
        return (
          visibleNodeIds.has(edge.fromNodeId) &&
          visibleNodeIds.has(edge.toNodeId)
        );
      }),
      droppedEndpointCount,
      endpointsTruncated,
      adoptedEndpointCount,
      suppressedNodeCount: nodes.length - visibleNodes.length,
    };
  }

  /*
   * Which endpoints are managed devices, and which ONE of them draws the
   * device's cable.
   *
   * A device can match more than one row. The common way is hardware that
   * was swapped keeping its address: the old unit's MAC is still a row in
   * the endpoint table (nothing prunes it), stored on the device from the
   * ARP pass, and the new unit's MAC is a fresher row that matches the
   * device by address. Drawing both would put the register on two ports
   * at once, one of them a port nothing has been plugged into for a
   * month. So every matching row is ADOPTED - none of them is minted as a
   * stranger - and the most recently seen one draws the link. A MAC match
   * outranks an address match at equal freshness, and the MAC order the
   * caller already sorted by settles the rest, so the choice never depends
   * on query order.
   *
   * The price is that a genuinely dual-homed device draws one cable. That
   * is rare among the devices this exists for, and it is the honest
   * trade: one current cable beats one current and one stale.
   */
  private static planEndpointAdoption(
    devices: Array<TopologyDeviceInput>,
    sortedEndpoints: Array<TopologyEndpointInput>,
    deviceNodeIds: ReadonlySet<string>,
    now: Date,
  ): EndpointAdoptionPlan {
    const index: Map<string, TopologyDeviceInput> =
      NetworkTopologyUtil.buildEndpointAdoptionIndex(devices);

    const deviceByEndpointId: Map<string, TopologyDeviceInput> = new Map<
      string,
      TopologyDeviceInput
    >();
    const drawnEndpointIds: Set<string> = new Set<string>();

    if (index.size === 0) {
      return { deviceByEndpointId, drawnEndpointIds };
    }

    const candidatesByDeviceId: Map<string, Array<AdoptionCandidate>> = new Map<
      string,
      Array<AdoptionCandidate>
    >();

    for (const endpoint of sortedEndpoints) {
      if (
        !endpoint.attachedNetworkDeviceId ||
        !deviceNodeIds.has(endpoint.attachedNetworkDeviceId)
      ) {
        continue;
      }

      const match: AdoptionMatch | undefined =
        NetworkTopologyUtil.adoptionMatchForEndpoint(endpoint, index);
      if (!match) {
        continue;
      }

      /*
       * An address is only evidence while it is current. A MAC names a
       * box for good, but an address is re-leased: a row the ARP pass
       * bound months ago may name a laptop that held the register's
       * address before the register was plugged in. Such a row is left to
       * be drawn as the stale (down-coloured) endpoint it is, rather than
       * cabling the device to a stranger's port with a live node's
       * confidence. The window is the one endpoint nodes age out on.
       */
      if (
        !match.matchedByMac &&
        !NetworkTopologyUtil.isFreshSighting(endpoint, now)
      ) {
        continue;
      }

      deviceByEndpointId.set(endpoint.id, match.device);

      const bucket: Array<AdoptionCandidate> | undefined =
        candidatesByDeviceId.get(match.device.id);
      const candidate: AdoptionCandidate = {
        endpoint: endpoint,
        matchedByMac: match.matchedByMac,
      };
      if (bucket) {
        bucket.push(candidate);
      } else {
        candidatesByDeviceId.set(match.device.id, [candidate]);
      }
    }

    for (const candidates of candidatesByDeviceId.values()) {
      let chosen: AdoptionCandidate = candidates[0]!;
      for (const candidate of candidates.slice(1)) {
        if (NetworkTopologyUtil.isFresherSighting(candidate, chosen)) {
          chosen = candidate;
        }
      }
      drawnEndpointIds.add(chosen.endpoint.id);
    }

    return { deviceByEndpointId, drawnEndpointIds };
  }

  private static isFreshSighting(
    endpoint: TopologyEndpointInput,
    now: Date,
  ): boolean {
    if (!endpoint.lastSeenAt) {
      return false;
    }
    const ageMs: number =
      now.getTime() - new Date(endpoint.lastSeenAt).getTime();
    return (
      ageMs <=
      EndpointAttachmentUtil.getSightingWindowMs(
        endpoint.attachmentSource,
        ENDPOINT_FRESH_WINDOW_MS,
      )
    );
  }

  /*
   * Strictly fresher: later lastSeenAt, then a MAC match over an address
   * match. Equal on both keeps the incumbent, which is the earlier entry
   * in MAC order.
   */
  private static isFresherSighting(
    candidate: AdoptionCandidate,
    incumbent: AdoptionCandidate,
  ): boolean {
    const candidateSeen: number = candidate.endpoint.lastSeenAt
      ? new Date(candidate.endpoint.lastSeenAt).getTime()
      : Number.NEGATIVE_INFINITY;
    const incumbentSeen: number = incumbent.endpoint.lastSeenAt
      ? new Date(incumbent.endpoint.lastSeenAt).getTime()
      : Number.NEGATIVE_INFINITY;

    if (candidateSeen !== incumbentSeen) {
      return candidateSeen > incumbentSeen;
    }

    return candidate.matchedByMac && !incumbent.matchedByMac;
  }

  /*
   * Every key an endpoint could be recognised as a managed device by.
   *
   * Two kinds, strongest first:
   *
   *  "mac" - the device's declared or ARP-learned MAC against the MAC the
   *          switch learned. A MAC is unique per project among endpoints
   *          (the endpoint table enforces it), so this needs no scoping.
   *  "ip"  - the device's hostname, when it is an IPv4 literal, against
   *          the address a router's ARP table bound the MAC to. Scoped to
   *          the SITE: every branch has a 10.0.0.5, and an unscoped match
   *          would cable one register in every store to whichever switch
   *          happened to learn a MAC that answers at that address. No site
   *          on either side is a site of its own, so a project that never
   *          set sites up still matches - project-wide, as it has to.
   *
   * The same ambiguity guard as the neighbour matcher: a key two devices
   * both claim is deleted rather than resolved, because a cable drawn to
   * the wrong box is worse than one not drawn.
   *
   * Interface MACs (TopologyDeviceInput.macAddresses) are deliberately NOT
   * keys here. A walked switch's interface MACs turn up in its uplink
   * neighbours' forwarding tables as transit traffic, and adopting those
   * would redraw every switch-to-switch cable LLDP already reports from a
   * weaker source. The declared MAC is different in kind: an operator (or
   * the ARP pass) put it there to say "this is the box".
   */
  private static buildEndpointAdoptionIndex(
    devices: Array<TopologyDeviceInput>,
  ): Map<string, TopologyDeviceInput> {
    const index: Map<string, TopologyDeviceInput> = new Map<
      string,
      TopologyDeviceInput
    >();
    const ambiguous: Set<string> = new Set<string>();

    for (const device of devices) {
      for (const key of NetworkTopologyUtil.adoptionKeysForDevice(device)) {
        const existing: TopologyDeviceInput | undefined = index.get(key);
        if (existing && existing.id !== device.id) {
          ambiguous.add(key);
          continue;
        }
        index.set(key, device);
      }
    }

    /*
     * A walked device's interface MACs are not adoption keys (see above),
     * but they ARE evidence about who owns a MAC. A declared MAC that some
     * walked device reports as one of its own interfaces is a contradiction
     * - a register registered at a switch's SVI address and stamped with
     * the switch's MAC, say - and the neighbour matcher already refuses
     * that key. Refusing it here too keeps the two from disagreeing about
     * which box a MAC is.
     */
    for (const device of devices) {
      for (const rawMac of device.macAddresses || []) {
        const mac: string | undefined = normalizeMac(rawMac);
        if (!mac) {
          continue;
        }
        const key: string = NetworkTopologyUtil.adoptionMacKey(mac);
        const claimant: TopologyDeviceInput | undefined = index.get(key);
        if (claimant && claimant.id !== device.id) {
          ambiguous.add(key);
        }
      }
    }

    for (const key of ambiguous) {
      index.delete(key);
    }

    return index;
  }

  private static adoptionKeysForDevice(
    device: TopologyDeviceInput,
  ): Array<string> {
    const keys: Array<string> = [];

    const mac: string | undefined = normalizeMac(device.macAddress);
    if (mac) {
      keys.push(NetworkTopologyUtil.adoptionMacKey(mac));
    }

    /*
     * hostname only, never `name`: a name is an operator's label, and one
     * that happens to be an IP literal is not a claim that the device
     * answers there - the same line matchKeysForDevice draws.
     */
    const hostname: string | undefined = NetworkTopologyUtil.normalizeKey(
      device.hostname,
    );
    if (isIpv4Address(hostname)) {
      keys.push(NetworkTopologyUtil.adoptionIpKey(device.siteId, hostname!));
    }

    return keys;
  }

  /*
   * The device this endpoint is, if it is one, and by which evidence. MAC
   * first: it is the stronger claim, and the only one that survives an
   * address change.
   */
  private static adoptionMatchForEndpoint(
    endpoint: TopologyEndpointInput,
    index: Map<string, TopologyDeviceInput>,
  ): AdoptionMatch | undefined {
    const mac: string | undefined = normalizeMac(endpoint.macAddress);
    if (mac) {
      const byMac: TopologyDeviceInput | undefined = index.get(
        NetworkTopologyUtil.adoptionMacKey(mac),
      );
      if (byMac) {
        return { device: byMac, matchedByMac: true };
      }
    }

    const ip: string | undefined = NetworkTopologyUtil.normalizeKey(
      endpoint.ipAddress,
    );
    if (isIpv4Address(ip)) {
      const byIp: TopologyDeviceInput | undefined = index.get(
        NetworkTopologyUtil.adoptionIpKey(endpoint.siteId, ip!),
      );
      if (byIp) {
        return { device: byIp, matchedByMac: false };
      }
    }

    return undefined;
  }

  private static adoptionMacKey(normalizedMac: string): string {
    return `mac\u0000${normalizedMac}`;
  }

  private static adoptionIpKey(
    siteId: string | undefined,
    normalizedIp: string,
  ): string {
    /*
     * null, undefined, "" and whitespace all normalise to the same "no
     * site" key - the convention NetworkDeviceLinkRuleUtil already uses.
     */
    const siteKey: string = (siteId || "").trim();
    return `ip\u0000${siteKey}\u0000${normalizedIp}`;
  }

  /*
   * Draws one adopted endpoint: an "fdb" edge from the switch that learned
   * the MAC to the device's own node, merged into whatever edge already
   * joins that pair, plus the identity the tables knew stamped on the node.
   *
   * A device found in its OWN tables is a self-reference (its address in
   * its own ARP cache, say) and draws nothing - an edge from a node to
   * itself is not a cable. It still counts as adopted: the row is not an
   * endpoint, and it must not be minted as one.
   */
  private static drawAdoptedEndpoint(data: {
    endpoint: TopologyEndpointInput;
    device: TopologyDeviceInput;
    deviceNode: NetworkTopologyNode | undefined;
    edgeByKey: Map<string, NetworkTopologyEdge>;
    edges: Array<NetworkTopologyEdge>;
    interfaceByDeviceAndIndex: Map<string, TopologyInterfaceInput>;
    interfaceByDeviceAndName: Map<string, TopologyInterfaceInput>;
    interfaceByDeviceAndPort: Map<string, TopologyInterfaceInput>;
  }): void {
    const switchId: string = data.endpoint.attachedNetworkDeviceId!;
    const deviceId: string = data.device.id;

    if (data.deviceNode) {
      NetworkTopologyUtil.stampAdoptedIdentity(data.deviceNode, data.endpoint);
    }

    if (switchId === deviceId) {
      return;
    }

    // Port label + interface state on the switch end, when identifiable.
    const switchInterface: TopologyInterfaceInput | undefined =
      NetworkTopologyUtil.interfaceOfAttachment(
        data.endpoint,
        data.interfaceByDeviceAndIndex,
        data.interfaceByDeviceAndName,
        data.interfaceByDeviceAndPort,
      );
    let switchPort: string | undefined =
      data.endpoint.attachedPortName || switchInterface?.name;
    if (
      !switchPort &&
      typeof data.endpoint.attachedInterfaceIndex === "number"
    ) {
      switchPort = `if${data.endpoint.attachedInterfaceIndex}`;
    }
    const switchEndpoint: NetworkTopologyEdgeEndpoint | undefined =
      NetworkTopologyUtil.endpointOfInterface(switchInterface);

    /*
     * Which end is up. A forwarding table is not symmetric the way a
     * neighbour protocol is: the switch LEARNED this MAC on an access
     * port, which is a statement that the device hangs off it - for a
     * register, a phone, a camera, a server. It is no such statement
     * about a router or a firewall, whose MAC a switch learns on the port
     * that leads UPSTREAM, nor about another switch, where the table says
     * nothing about which of the two is nearer the core. Those are left
     * for the layout to infer, exactly as an LLDP edge is.
     */
    const declaredParentId: string | undefined =
      NetworkTopologyUtil.isLearningSwitchTheParent(data.deviceNode)
        ? switchId
        : undefined;

    const edgeKey: string = [switchId, deviceId].sort().join("::");
    const existing: NetworkTopologyEdge | undefined =
      data.edgeByKey.get(edgeKey);

    if (!existing) {
      const edge: NetworkTopologyEdge = {
        fromNodeId: switchId,
        toNodeId: deviceId,
        fromPort: switchPort,
        protocols: ["fdb"],
        fromInterface: switchEndpoint,
        parentNodeId: declaredParentId,
        learnedByNodeId: switchId,
        reportedBy: data.endpoint.attachmentSource,
      };
      data.edgeByKey.set(edgeKey, edge);
      data.edges.push(edge);
      return;
    }

    /*
     * The pair is already joined - by a neighbour protocol, by a link the
     * operator drew, or by both. Merge rather than double the line.
     */
    if (existing.protocols && !existing.protocols.includes("fdb")) {
      existing.protocols.push("fdb");
    }

    /*
     * Which end learned. The existing edge may be stored device→switch,
     * so this is the only reliable statement of which end the table
     * belongs to; the freshest sighting draws, so a later one does not
     * move it.
     */
    existing.learnedByNodeId = existing.learnedByNodeId || switchId;
    existing.reportedBy = existing.reportedBy || data.endpoint.attachmentSource;

    /*
     * The switch-end port. Measured beats typed: against a hand-drawn
     * link the forwarding table's port replaces whatever was typed,
     * because the operator's port is a best recollection and this is
     * what the switch actually reports. Against a neighbour protocol both
     * are measured, and the protocol's is kept - it names the port from
     * both ends, where the table only knows one.
     */
    const isMeasuredAlready: boolean = Boolean(
      existing.protocols?.some((protocol: NetworkTopologyLinkProtocol) => {
        return protocol === "lldp" || protocol === "cdp";
      }),
    );
    const switchIsFromEnd: boolean = existing.fromNodeId === switchId;
    const existingPort: string | undefined = switchIsFromEnd
      ? existing.fromPort
      : existing.toPort;
    const existingInterface: NetworkTopologyEdgeEndpoint | undefined =
      switchIsFromEnd ? existing.fromInterface : existing.toInterface;

    let mergedPort: string | undefined;
    let mergedInterface: NetworkTopologyEdgeEndpoint | undefined;

    if (!isMeasuredAlready) {
      mergedPort = switchPort || existingPort;
      mergedInterface = NetworkTopologyUtil.mergeEndpoints(
        switchEndpoint,
        existingInterface,
      );
    } else if (
      NetworkTopologyUtil.describesSamePort(
        existingInterface,
        existingPort,
        switchEndpoint,
        switchPort,
      )
    ) {
      /*
       * Two reports of ONE port: the protocol's fields are kept and the
       * table fills whatever the protocol's report left blank.
       */
      mergedPort = existingPort || switchPort;
      mergedInterface = NetworkTopologyUtil.mergeEndpoints(
        existingInterface,
        switchEndpoint,
      );
    } else {
      /*
       * Two reports of DIFFERENT ports - the device was re-patched and the
       * table has caught up before the neighbour protocol, or the other
       * way round. Splicing the two field by field would label the
       * protocol's port with the other port's name and paint it with the
       * other port's state, so the protocol's end is left whole and the
       * table's port is not shown until the two agree.
       */
      mergedPort = existingPort;
      mergedInterface = existingInterface;
    }

    if (switchIsFromEnd) {
      existing.fromPort = mergedPort;
      existing.fromInterface = mergedInterface;
    } else {
      existing.toPort = mergedPort;
      existing.toInterface = mergedInterface;
    }

    /*
     * A hierarchy somebody DECLARED - on the link, or through a rule -
     * beats the one the table implies. The specific statement beats the
     * general one, the same precedence the manual-link merge applies.
     */
    existing.parentNodeId = existing.parentNodeId || declaredParentId;
  }

  /*
   * Whether a neighbour protocol's report of the switch end and the
   * forwarding table's attachment name the same port. By ifIndex when both
   * know it; by port label when the protocol's end has no interface row
   * behind it. Unknown on both sides is not "the same" - it is nothing to
   * compare, and the protocol's end is kept as it was.
   */
  private static describesSamePort(
    existingInterface: NetworkTopologyEdgeEndpoint | undefined,
    existingPort: string | undefined,
    switchEndpoint: NetworkTopologyEdgeEndpoint | undefined,
    switchPort: string | undefined,
  ): boolean {
    if (
      existingInterface?.interfaceIndex !== undefined &&
      switchEndpoint?.interfaceIndex !== undefined
    ) {
      return existingInterface.interfaceIndex === switchEndpoint.interfaceIndex;
    }

    const existingLabel: string | undefined = NetworkTopologyUtil.normalizeKey(
      existingInterface?.interfaceName || existingPort,
    );
    const switchLabel: string | undefined = NetworkTopologyUtil.normalizeKey(
      switchEndpoint?.interfaceName || switchPort,
    );
    return (
      existingLabel !== undefined &&
      switchLabel !== undefined &&
      existingLabel === switchLabel
    );
  }

  /*
   * What the tables knew about the device, onto its node, so the detail
   * drawer can show the MAC, the address and the VLAN it was learned on.
   * Fills gaps only: a MAC the operator declared is already the one that
   * matched, and an address the row carries is left as it is.
   */
  private static stampAdoptedIdentity(
    node: NetworkTopologyNode,
    endpoint: TopologyEndpointInput,
  ): void {
    const mac: string | undefined = normalizeMac(endpoint.macAddress);
    if (mac && !node.macAddress) {
      node.macAddress = mac;
    }
    if (endpoint.ipAddress && !node.ipAddress) {
      node.ipAddress = endpoint.ipAddress;
    }
    if (typeof endpoint.vlanId === "number" && node.vlanId === undefined) {
      node.vlanId = endpoint.vlanId;
    }
    if (
      endpoint.hostname &&
      !node.hostname &&
      endpoint.hostname !== node.name
    ) {
      node.hostname = endpoint.hostname;
    }
  }

  /*
   * A peer a neighbour protocol drew, by every MAC it is known by. Only the
   * peers that ended up as nodes: a claim that matched a device has none.
   */
  private static indexPeerNodesByMac(
    peerNodeIdByClaim: Map<ResolvedClaim, string>,
    nodes: Array<NetworkTopologyNode>,
  ): Map<string, NetworkTopologyNode> {
    const peerNodeByMac: Map<string, NetworkTopologyNode> = new Map<
      string,
      NetworkTopologyNode
    >();

    if (peerNodeIdByClaim.size === 0) {
      return peerNodeByMac;
    }

    const nodeById: Map<string, NetworkTopologyNode> = new Map<
      string,
      NetworkTopologyNode
    >();
    for (const node of nodes) {
      nodeById.set(node.id, node);
    }

    for (const [resolved, nodeId] of peerNodeIdByClaim) {
      const node: NetworkTopologyNode | undefined = nodeById.get(nodeId);
      if (!node) {
        continue;
      }
      for (const alias of resolved.peerAliases) {
        if (alias.kind === "mac") {
          peerNodeByMac.set(alias.value, node);
        }
      }
    }

    return peerNodeByMac;
  }

  /*
   * What an endpoint row knows, onto the peer it turned out to be. A name a
   * controller has for it wins the label: it is the name its operators gave
   * it, where a phone's own is its MAC with SEP in front. What the peer
   * advertised stays, as its system name.
   */
  private static stampPeerIdentity(
    node: NetworkTopologyNode,
    endpoint: TopologyEndpointInput,
  ): void {
    NetworkTopologyUtil.stampAdoptedIdentity(node, endpoint);

    if (endpoint.hostname && endpoint.hostname !== node.name) {
      node.sysName = node.sysName || node.name;
      node.name = endpoint.hostname;
    }

    if (endpoint.vendor && !node.vendor) {
      node.vendor = endpoint.vendor;
    }
  }

  // The interface row a port label names on a device, when one does.
  private static interfaceForPortLabel(
    deviceId: string,
    portLabel: string | undefined,
    interfaceByDeviceAndName: Map<string, TopologyInterfaceInput>,
    interfaceByDeviceAndPort: Map<string, TopologyInterfaceInput>,
  ): TopologyInterfaceInput | undefined {
    const nameKey: string | undefined =
      NetworkTopologyUtil.normalizeKey(portLabel);
    if (!nameKey) {
      return undefined;
    }

    const named: TopologyInterfaceInput | undefined =
      interfaceByDeviceAndName.get(`${deviceId}::${nameKey}`);
    if (named) {
      return named;
    }

    const portNumber: string | undefined =
      NetworkTopologyUtil.portNumberOf(portLabel);
    return portNumber
      ? interfaceByDeviceAndPort.get(`${deviceId}::${portNumber}`)
      : undefined;
  }

  /*
   * The interface row of the port an endpoint is attached to: by the ifIndex
   * a walk left on it, else by the port a controller named. An ifIndex that
   * finds no row is not then looked up by name: a walk that gave one was
   * specific, and its port label is that same interface's. A controller's
   * row has none, which the database hands back as NULL: not a number is
   * the test, not undefined.
   */
  private static interfaceOfAttachment(
    endpoint: TopologyEndpointInput,
    interfaceByDeviceAndIndex: Map<string, TopologyInterfaceInput>,
    interfaceByDeviceAndName: Map<string, TopologyInterfaceInput>,
    interfaceByDeviceAndPort: Map<string, TopologyInterfaceInput>,
  ): TopologyInterfaceInput | undefined {
    const deviceId: string = endpoint.attachedNetworkDeviceId || "";

    if (typeof endpoint.attachedInterfaceIndex === "number") {
      return interfaceByDeviceAndIndex.get(
        `${deviceId}::${endpoint.attachedInterfaceIndex}`,
      );
    }

    return NetworkTopologyUtil.interfaceForPortLabel(
      deviceId,
      endpoint.attachedPortName,
      interfaceByDeviceAndName,
      interfaceByDeviceAndPort,
    );
  }

  private static endpointOfInterface(
    row: TopologyInterfaceInput | undefined,
  ): NetworkTopologyEdgeEndpoint | undefined {
    if (!row) {
      return undefined;
    }

    return {
      interfaceIndex: row.interfaceIndex,
      interfaceName: row.name,
      isOperationallyUp: row.isOperationallyUp,
      isAdministrativelyUp: row.isAdministrativelyUp,
      speedInMbps: getKnownSpeedInMbps(row.speedInMbps),
      utilizationPercent: row.utilizationPercent,
      inRateMbps: row.inRateMbps,
      outRateMbps: row.outRateMbps,
      errorsPerSecond: row.errorsPerSecond,
    };
  }

  // A port's number, however it is spelled. See NUMBERED_PORT_PATTERN.
  private static portNumberOf(name: string | undefined): string | undefined {
    const key: string | undefined = NetworkTopologyUtil.normalizeKey(
      name?.substring(0, 32),
    );
    return key ? NUMBERED_PORT_PATTERN.exec(key)?.[1] : undefined;
  }

  /*
   * Whether a switch that learned this device's MAC on an access port is
   * thereby its parent. True for anything that hangs off a switch; false
   * for a core-layer device (router, firewall, load balancer - or a
   * custom role the project marked core) and for another switch. The
   * configured flag wins where the project set one; the built-in core set
   * is the fallback, as everywhere else the stamp is read.
   */
  private static isLearningSwitchTheParent(
    deviceNode: NetworkTopologyNode | undefined,
  ): boolean {
    if (!deviceNode) {
      return true;
    }

    const isCore: boolean =
      deviceNode.isCoreLayerRole !== undefined
        ? deviceNode.isCoreLayerRole
        : BUILT_IN_CORE_LAYER_ROLES.has(deviceNode.role || "unknown");
    if (isCore) {
      return false;
    }

    const roleKey: string = (deviceNode.roleKey || deviceNode.role || "")
      .trim()
      .toLowerCase();
    return roleKey !== "switch";
  }

  /*
   * Both protocols' neighbor entries, normalized. LLDP first so its
   * (usually richer) identifiers win the first-report slots; CDP then
   * fills gaps or dedupes into the same edge.
   */
  private static neighborClaimsForDevice(
    device: TopologyDeviceInput,
  ): Array<NeighborClaim> {
    const claims: Array<NeighborClaim> = [];

    for (const neighbor of device.lldpNeighbors || []) {
      /*
       * Both identifiers are carried, not just the first non-empty one.
       * The chassis id used to be a fallback that only applied when the
       * peer advertised no sysName; it is in fact an identifier in its own
       * right — a MAC or a serial — and the device it names is very often
       * one we already manage.
       */
      const advertised: MerakiAdvertisedName | undefined =
        parseMerakiAdvertisedName(neighbor.remoteSysName);
      const identifiers: Array<string> = [];
      if (neighbor.remoteSysName) {
        identifiers.push(neighbor.remoteSysName);
      }
      if (advertised) {
        identifiers.push(advertised.name);
      }
      if (neighbor.remoteChassisId) {
        identifiers.push(neighbor.remoteChassisId);
      }

      claims.push({
        protocols: ["lldp"],
        identifiers: identifiers,
        displayName:
          advertised?.name ||
          neighbor.remoteSysName ||
          neighbor.remoteChassisId,
        hasAdvertisedName: Boolean(neighbor.remoteSysName),
        advertisedName: neighbor.remoteSysName,
        localInterfaceIndex: neighbor.localInterfaceIndex,
        localPortName: undefined,
        remotePortId: neighbor.remotePortId,
        remotePlatform: advertised ? `Meraki ${advertised.model}` : undefined,
        remoteIpAddress: NetworkTopologyUtil.normalizeKey(
          neighbor.remoteIpAddress,
        ),
        peerDeviceId: undefined,
        reportedBy: undefined,
      });
    }

    for (const neighbor of device.cdpNeighbors || []) {
      const advertised: MerakiAdvertisedName | undefined =
        parseMerakiAdvertisedName(neighbor.remoteDeviceId);
      const identifiers: Array<string> = [];
      if (neighbor.remoteDeviceId) {
        identifiers.push(neighbor.remoteDeviceId);
      }
      if (advertised) {
        identifiers.push(advertised.name);
      }

      claims.push({
        protocols: ["cdp"],
        identifiers: identifiers,
        displayName: advertised?.name || neighbor.remoteDeviceId,
        hasAdvertisedName: Boolean(neighbor.remoteDeviceId),
        advertisedName: neighbor.remoteDeviceId,
        localInterfaceIndex: neighbor.localInterfaceIndex,
        localPortName: undefined,
        remotePortId: neighbor.remotePortId,
        remotePlatform:
          neighbor.remotePlatform ||
          (advertised ? `Meraki ${advertised.model}` : undefined),
        remoteIpAddress: NetworkTopologyUtil.normalizeKey(
          neighbor.remoteIpAddress,
        ),
        peerDeviceId: undefined,
        reportedBy: undefined,
      });
    }

    /*
     * Last, so what the device's own walk said fills every first-report slot
     * and the controller fills in what it left - a reading hours old should
     * not name a port over one read a minute ago.
     */
    for (const link of device.controllerLinks || []) {
      const advertised: MerakiAdvertisedName | undefined =
        parseMerakiAdvertisedName(link.peerName);
      const identifiers: Array<string> = [];
      if (link.peerName) {
        identifiers.push(link.peerName);
      }
      if (advertised) {
        identifiers.push(advertised.name);
      }
      if (link.peerMac) {
        identifiers.push(link.peerMac);
      }

      claims.push({
        protocols: link.protocols,
        identifiers: identifiers,
        displayName: advertised?.name || link.peerName || link.peerMac,
        hasAdvertisedName: Boolean(link.peerName),
        advertisedName: link.peerName,
        localInterfaceIndex: undefined,
        localPortName: link.port,
        remotePortId: link.peerPort,
        remotePlatform:
          link.peerPlatform ||
          (advertised ? `Meraki ${advertised.model}` : undefined),
        remoteIpAddress: NetworkTopologyUtil.normalizeKey(link.peerIp),
        peerDeviceId: link.peerDeviceId,
        reportedBy: device.controllerProvider,
      });
    }

    return claims;
  }

  /*
   * Every key a claim could be resolved by, strongest kind first and, within
   * a kind, strongest SOURCE first (an advertised sysName ahead of a chassis
   * id). Sorting by kind before source is deliberate: a MAC read off a
   * chassis id identifies a box far more precisely than the first label of
   * somebody's FQDN, whichever field it arrived in.
   */
  private static candidateKeysForClaim(claim: NeighborClaim): Array<MatchKey> {
    const byKind: Map<MatchKeyKind, Array<MatchKey>> = new Map<
      MatchKeyKind,
      Array<MatchKey>
    >();
    const seen: Set<string> = new Set<string>();

    const addKey: (key: MatchKey) => void = (key: MatchKey): void => {
      const keyId: string = NetworkTopologyUtil.matchKeyId(key);
      if (seen.has(keyId)) {
        return;
      }
      seen.add(keyId);
      const bucket: Array<MatchKey> | undefined = byKind.get(key.kind);
      if (bucket) {
        bucket.push(key);
      } else {
        byKind.set(key.kind, [key]);
      }
    };

    for (const identifier of claim.identifiers) {
      for (const key of NetworkTopologyUtil.candidateKeysForIdentifier(
        identifier,
      )) {
        addKey(key);
      }
    }

    /*
     * The advertised address, as an address and only as an address. It is
     * NOT run through candidateKeysForIdentifier: that helper offers a
     * string as every kind it could be, and an address offered as a "name"
     * would match any device whose NAME happens to be an IP literal —
     * which, on an estate imported from subnet sweeps, is a great many of
     * them, in every site at once.
     */
    if (isIpv4Address(claim.remoteIpAddress)) {
      addKey({ kind: "ip", value: claim.remoteIpAddress! });
    }

    const ordered: Array<MatchKey> = [];
    for (const kind of MATCH_KEY_KINDS_STRONGEST_FIRST) {
      ordered.push(...(byKind.get(kind) || []));
    }
    return ordered;
  }

  /*
   * One identifier string, offered as every kind it could be.
   *
   * A chassis id is just bytes on the wire — nothing in the protocol says
   * whether it is a name, a serial or a MAC — so it is offered as all of
   * them, and only a key some device actually published can match.
   */
  private static candidateKeysForIdentifier(
    raw: string | undefined,
  ): Array<MatchKey> {
    const normalized: string | undefined =
      NetworkTopologyUtil.normalizeKey(raw);
    if (!normalized) {
      return [];
    }

    const keys: Array<MatchKey> = [
      { kind: "name", value: normalized },
      { kind: "serial", value: normalized },
    ];

    /*
     * A Cisco phone's name IS its MAC, so "SEP002F5C7BF3E4" is a MAC key as
     * much as a name: it is what recognises the phone from a device that
     * declares that MAC, and from an endpoint row a client list wrote.
     */
    const mac: string | undefined =
      normalizeMac(normalized) || getCiscoPhoneMac(normalized);
    if (mac) {
      keys.push({ kind: "mac", value: mac });
    }

    const shortHost: string | undefined =
      NetworkTopologyUtil.shortHostKey(normalized);
    if (shortHost) {
      keys.push({ kind: "shortHost", value: shortHost });
    }

    return keys;
  }

  /*
   * The first label of a hostname, or undefined when taking one would be
   * nonsense. An IPv4 literal would shorten to "10" and a MAC to its first
   * octet pair — both of which would collide half the estate into one node,
   * so both are refused outright.
   */
  private static shortHostKey(normalized: string): string | undefined {
    if (IPV4_PATTERN.test(normalized) || normalizeMac(normalized)) {
      return undefined;
    }
    const firstLabel: string = normalized.split(".")[0] || "";
    return firstLabel.length > 0 ? firstLabel : undefined;
  }

  private static matchKeyId(key: MatchKey): string {
    /*
     * A NUL separator, because every kind shares one namespace and a
     * hostname may legitimately contain a colon-ish character.
     */
    return `${key.kind}\u0000${key.value}`;
  }

  // Existing fields win; the incoming report only fills what's missing.
  private static mergeEndpoints(
    existing: NetworkTopologyEdgeEndpoint | undefined,
    incoming: NetworkTopologyEdgeEndpoint | undefined,
  ): NetworkTopologyEdgeEndpoint | undefined {
    if (!existing) {
      return incoming;
    }
    if (!incoming) {
      return existing;
    }
    return {
      interfaceIndex: existing.interfaceIndex ?? incoming.interfaceIndex,
      interfaceName: existing.interfaceName ?? incoming.interfaceName,
      isOperationallyUp:
        existing.isOperationallyUp ?? incoming.isOperationallyUp,
      isAdministrativelyUp:
        existing.isAdministrativelyUp ?? incoming.isAdministrativelyUp,
      /*
       * Read through the known-speed test on both sides, so a 0 that reached
       * an endpoint some other way is still a gap the incoming report fills,
       * never a value that keeps it out.
       */
      speedInMbps:
        getKnownSpeedInMbps(existing.speedInMbps) ??
        getKnownSpeedInMbps(incoming.speedInMbps),
      utilizationPercent:
        existing.utilizationPercent ?? incoming.utilizationPercent,
      inRateMbps: existing.inRateMbps ?? incoming.inRateMbps,
      outRateMbps: existing.outRateMbps ?? incoming.outRateMbps,
      errorsPerSecond: existing.errorsPerSecond ?? incoming.errorsPerSecond,
    };
  }

  /*
   * Every key this device answers to.
   *
   * Unlike a claim's candidates, these are NOT speculative: we know which
   * column each value came from, so a serial is only ever registered as a
   * serial. That asymmetry is the whole point — a claim may offer its
   * chassis id as a name, a serial and a MAC, but only the kind a device
   * actually published can be the one that matches.
   */
  private static matchKeysForDevice(
    device: TopologyDeviceInput,
  ): Array<MatchKey> {
    const keys: Array<MatchKey> = [];
    const seen: Set<string> = new Set<string>();

    const add: (key: MatchKey) => void = (key: MatchKey): void => {
      const keyId: string = NetworkTopologyUtil.matchKeyId(key);
      if (seen.has(keyId)) {
        return;
      }
      seen.add(keyId);
      keys.push(key);
    };

    // sysName / hostname / name — what both protocols advertise.
    for (const candidate of [device.sysName, device.hostname, device.name]) {
      const normalized: string | undefined =
        NetworkTopologyUtil.normalizeKey(candidate);
      if (!normalized) {
        continue;
      }
      add({ kind: "name", value: normalized });
      /*
       * The short form is registered for EVERY name, dotted or not, so the
       * two halves of the comparison meet: an FQDN on the wire has to be
       * able to find a bare sysName here, and a bare name on the wire has
       * to be able to find an FQDN.
       */
      const shortHost: string | undefined =
        NetworkTopologyUtil.shortHostKey(normalized);
      if (shortHost) {
        add({ kind: "shortHost", value: shortHost });
      }
    }

    /*
     * The address the device answers AT, registered as an address so a
     * neighbor that advertises a management address and nothing resembling
     * a name can still find it — the subnet-sweep import shape, where the
     * responding IP is the hostname and the name is its sysName.
     *
     * Read from hostname and sysName only, never from `name`. A name is an
     * operator's label: one that happens to be an IP literal is not a claim
     * that the device answers there, and matching on it would draw a cable
     * to the wrong box — worse, this codebase holds, than drawing none.
     *
     * Only a literal counts. A DNS name is not resolved here: a lookup in
     * the topology builder would be a per-node network call whose answer
     * changes between rebuilds.
     */
    for (const candidate of [device.hostname, device.sysName]) {
      const normalized: string | undefined =
        NetworkTopologyUtil.normalizeKey(candidate);
      if (isIpv4Address(normalized)) {
        add({ kind: "ip", value: normalized! });
      }
    }

    const serial: string | undefined = NetworkTopologyUtil.normalizeKey(
      device.serialNumber,
    );
    if (serial) {
      add({ kind: "serial", value: serial });
    }

    for (const rawMac of device.macAddresses || []) {
      const mac: string | undefined = normalizeMac(rawMac);
      if (mac) {
        add({ kind: "mac", value: mac });
      }
    }

    /*
     * The declared MAC too. A ping-only device has no interface walk to
     * report its MACs from, so this is the only MAC it can answer to when
     * a neighbour advertises it as an LLDP chassis id.
     */
    const declaredMac: string | undefined = normalizeMac(device.macAddress);
    if (declaredMac) {
      add({ kind: "mac", value: declaredMac });
    }

    return keys;
  }

  /*
   * Carries a managed match along a peer group, and drops what that turns
   * into a self-reference.
   *
   * A match is decided per REPORT, but the identity of the thing being
   * reported is decided per PEER — and the two can now disagree, because a
   * report's ADDRESS is a match key its sibling report may not carry. One
   * switch port, one phone, described twice: the CDP entry knows the
   * phone's management address and matches the device somebody adopted it
   * into; the LLDP entry beside it knows only the sysName the operator has
   * since renamed away from, and matches nothing. Left alone, the map draws
   * that one phone as a managed node AND as a leftover stranger, on two
   * lines out of the same port — which is exactly the outcome adopting it
   * was supposed to end.
   *
   * The claims are grouped by the same identity-grade aliases that already
   * decide "these reports are one box", so this asserts nothing new: it
   * only lets every report of a box reach the device any one of them found.
   * A group whose reports matched two DIFFERENT devices is contradictory
   * evidence and is left exactly as it was — a wrong cable is worse than a
   * missing one.
   *
   * Returns the claims to draw from, which is the input minus any claim the
   * propagation turned into a device reporting itself.
   */
  private static propagateMatchesAcrossPeerGroups(
    resolvedClaims: Array<ResolvedClaim>,
  ): Array<ResolvedClaim> {
    const claimsWithAliases: Array<ResolvedClaim> = resolvedClaims.filter(
      (resolved: ResolvedClaim) => {
        return resolved.peerAliases.length > 0;
      },
    );

    if (claimsWithAliases.length === 0) {
      return resolvedClaims;
    }

    const rootByAliasId: Map<string, string> =
      NetworkTopologyUtil.groupPeerAliases(claimsWithAliases);

    const claimsByRoot: Map<string, Array<ResolvedClaim>> = new Map<
      string,
      Array<ResolvedClaim>
    >();
    for (const resolved of claimsWithAliases) {
      const root: string | undefined = rootByAliasId.get(
        NetworkTopologyUtil.matchKeyId(resolved.peerAliases[0]!),
      );
      if (!root) {
        continue;
      }
      const bucket: Array<ResolvedClaim> | undefined = claimsByRoot.get(root);
      if (bucket) {
        bucket.push(resolved);
      } else {
        claimsByRoot.set(root, [resolved]);
      }
    }

    for (const groupClaims of claimsByRoot.values()) {
      const matchedIds: Set<string> = new Set<string>();
      for (const resolved of groupClaims) {
        if (resolved.matchedDeviceId) {
          matchedIds.add(resolved.matchedDeviceId);
        }
      }

      // Nothing to carry, or two answers and no way to choose between them.
      if (matchedIds.size !== 1) {
        continue;
      }

      const matchedDeviceId: string = Array.from(matchedIds)[0]!;
      for (const resolved of groupClaims) {
        if (!resolved.matchedDeviceId) {
          resolved.matchedDeviceId = matchedDeviceId;
        }
      }
    }

    /*
     * A device can now find ITSELF at the far end: it reported a neighbour
     * by a chassis id, and another switch's report of the same box named
     * this device. That is the same self-referential entry the per-claim
     * match already drops, and for the same reason — an edge from a node to
     * itself is not a cable.
     */
    return resolvedClaims.filter((resolved: ResolvedClaim) => {
      return resolved.matchedDeviceId !== resolved.device.id;
    });
  }

  /*
   * Turns the unmatched claims into unmanaged peer NODES, one per box.
   *
   * Reports are merged when they share any identity-grade alias, so the
   * neighbor one switch knows as "ap-lobby" and another knows only by its
   * chassis MAC lands on a single node instead of the two strangers the map
   * used to draw. Appends the nodes it mints to `nodes` and returns the node
   * id each claim should draw its edge to.
   */
  private static buildUnmanagedPeerNodes(
    resolvedClaims: Array<ResolvedClaim>,
    nodes: Array<NetworkTopologyNode>,
    roleIndex: Map<string, TopologyDeviceRoleInput> = new Map<
      string,
      TopologyDeviceRoleInput
    >(),
  ): Map<ResolvedClaim, string> {
    const unmanagedClaims: Array<ResolvedClaim> = resolvedClaims.filter(
      (resolved: ResolvedClaim) => {
        return !resolved.matchedDeviceId && resolved.peerAliases.length > 0;
      },
    );

    const rootByAliasId: Map<string, string> =
      NetworkTopologyUtil.groupPeerAliases(unmanagedClaims);

    // Claims per peer, in first-encounter order so the output is stable.
    const claimsByRoot: Map<string, Array<ResolvedClaim>> = new Map<
      string,
      Array<ResolvedClaim>
    >();
    for (const resolved of unmanagedClaims) {
      const root: string | undefined = rootByAliasId.get(
        NetworkTopologyUtil.matchKeyId(resolved.peerAliases[0]!),
      );
      if (!root) {
        continue;
      }
      const bucket: Array<ResolvedClaim> | undefined = claimsByRoot.get(root);
      if (bucket) {
        bucket.push(resolved);
      } else {
        claimsByRoot.set(root, [resolved]);
      }
    }

    const nodeIdByClaim: Map<ResolvedClaim, string> = new Map<
      ResolvedClaim,
      string
    >();
    const usedNodeIds: Set<string> = new Set<string>();

    for (const groupClaims of claimsByRoot.values()) {
      /*
       * The nicest label anyone reported: a name the peer advertises about
       * itself beats a bare chassis id, whichever report arrived first.
       */
      let displayName: string | undefined = undefined;
      let advertisedName: string | undefined = undefined;
      let platform: string | undefined = undefined;
      /*
       * The peer's own management address, when any report carried one.
       * Reports are visited in a stable order and the first address wins,
       * so a peer two switches describe differently does not change
       * address between rebuilds.
       */
      let ipAddress: string | undefined = undefined;
      for (const resolved of groupClaims) {
        if (!displayName && resolved.claim.hasAdvertisedName) {
          displayName = resolved.claim.displayName;
          advertisedName = resolved.claim.advertisedName;
        }
        if (!platform && resolved.claim.remotePlatform) {
          platform = resolved.claim.remotePlatform;
        }
        /*
         * Gated, unlike the platform and the name beside it: those are
         * labels and this is an ADDRESS. It is rendered as one in the
         * drawer and pre-fills a hostname in the create form, so a v6
         * literal or a malformed quad arriving from a neighbour's agent
         * would become a device nothing can ever reach.
         */
        if (!ipAddress && isIpv4Address(resolved.claim.remoteIpAddress)) {
          ipAddress = resolved.claim.remoteIpAddress;
        }
      }
      if (!displayName) {
        for (const resolved of groupClaims) {
          if (resolved.claim.displayName) {
            displayName = resolved.claim.displayName;
            break;
          }
        }
      }

      /*
       * The id keeps its historic `unmanaged:<value>` shape — it is the key
       * saved arrangements are stored under, so changing it would scatter
       * every pinned peer on the map. It is named after the label wherever
       * that label is one of the peer's own aliases, so merging a report
       * that knew a sysName with one that knew only a chassis MAC still
       * produces `unmanaged:ap-lobby` rather than an id made of hex.
       */
      const nodeId: string = NetworkTopologyUtil.uniqueNodeId(
        `unmanaged:${NetworkTopologyUtil.canonicalPeerValue(
          groupClaims,
          advertisedName || displayName,
        )}`,
        usedNodeIds,
      );
      usedNodeIds.add(nodeId);

      const unmanagedName: string = displayName || "Unknown device";
      /*
       * Classified from the whole group rather than from whichever
       * report happened to be first: the platform string is usually the
       * only real evidence about a peer, and it may well arrive on the
       * second report of it.
       */
      const unmanagedRole: NetworkTopologyDeviceRole = classifyDeviceRole({
        platform: platform,
        name: unmanagedName,
      });
      const unmanagedNode: NetworkTopologyNode = {
        id: nodeId,
        name: unmanagedName,
        isManaged: false,
        kind: "unmanaged",
        role: unmanagedRole,
        status: "unknown",
        deviceModel: platform,
        /*
         * Rendered in the detail drawer, and the field that makes the peer
         * adoptable: nothing can be monitored without an address, so this
         * is the difference between a node an operator can act on and one
         * they can only look at.
         */
        ipAddress: ipAddress,
      };

      /*
       * Stamped for the adopt-a-neighbour flow above all: isSnmpWalkableRole
       * is what decides whether adopting this peer opens on SNMP polling or on
       * a monitor, and a peer is exactly the node an operator adopts.
       */
      applyRoleStamp(
        unmanagedNode,
        stampForRoleKey(roleKeyForNode(undefined, unmanagedRole), roleIndex),
      );

      nodes.push(unmanagedNode);

      for (const resolved of groupClaims) {
        nodeIdByClaim.set(resolved, nodeId);
      }
    }

    return nodeIdByClaim;
  }

  /*
   * The alias a merged peer is named after.
   *
   * The chosen label wins whenever it is genuinely one of the peer's own
   * aliases; otherwise the strongest kind present decides, and within it
   * the lexicographically smallest value, so the id never depends on which
   * switch happened to be polled first.
   */
  private static canonicalPeerValue(
    groupClaims: Array<ResolvedClaim>,
    displayName: string | undefined,
  ): string {
    const valuesByKind: Map<MatchKeyKind, Array<string>> = new Map<
      MatchKeyKind,
      Array<string>
    >();
    for (const resolved of groupClaims) {
      for (const alias of resolved.peerAliases) {
        const bucket: Array<string> | undefined = valuesByKind.get(alias.kind);
        if (bucket) {
          if (!bucket.includes(alias.value)) {
            bucket.push(alias.value);
          }
        } else {
          valuesByKind.set(alias.kind, [alias.value]);
        }
      }
    }

    const preferred: string | undefined =
      NetworkTopologyUtil.normalizeKey(displayName);
    if (preferred && (valuesByKind.get("name") || []).includes(preferred)) {
      return preferred;
    }

    for (const kind of MATCH_KEY_KINDS_STRONGEST_FIRST) {
      const values: Array<string> | undefined = valuesByKind.get(kind);
      if (values && values.length > 0) {
        return [...values].sort()[0]!;
      }
    }

    return "unknown-peer";
  }

  /*
   * Two peers could in principle canonicalize to the same string (one by
   * name, one by serial). Suffixing rather than merging keeps them the
   * distinct boxes they are.
   */
  private static uniqueNodeId(
    preferred: string,
    used: ReadonlySet<string>,
  ): string {
    if (!used.has(preferred)) {
      return preferred;
    }
    let suffix: number = 2;
    while (used.has(`${preferred}#${suffix}`)) {
      suffix++;
    }
    return `${preferred}#${suffix}`;
  }

  /*
   * Union-find over peer aliases: two reports that share ANY identity-grade
   * alias describe one box. Returns the representative alias id for every
   * alias seen.
   */
  private static groupPeerAliases(
    unmanagedClaims: Array<ResolvedClaim>,
  ): Map<string, string> {
    const parent: Map<string, string> = new Map<string, string>();

    const find: (key: string) => string = (key: string): string => {
      let root: string = key;
      let next: string | undefined = parent.get(root);
      while (next !== undefined && next !== root) {
        root = next;
        next = parent.get(root);
      }
      // Path compression, so repeated lookups stay flat.
      let cursor: string = key;
      while (cursor !== root) {
        const following: string = parent.get(cursor) || root;
        parent.set(cursor, root);
        cursor = following;
      }
      return root;
    };

    const union: (a: string, b: string) => void = (
      a: string,
      b: string,
    ): void => {
      const rootA: string = find(a);
      const rootB: string = find(b);
      if (rootA === rootB) {
        return;
      }
      // Lexicographic tie-break, so the result ignores input order.
      if (rootA < rootB) {
        parent.set(rootB, rootA);
      } else {
        parent.set(rootA, rootB);
      }
    };

    for (const resolved of unmanagedClaims) {
      const aliasIds: Array<string> = resolved.peerAliases.map(
        (alias: MatchKey) => {
          return NetworkTopologyUtil.matchKeyId(alias);
        },
      );
      for (const aliasId of aliasIds) {
        if (!parent.has(aliasId)) {
          parent.set(aliasId, aliasId);
        }
      }
      for (let index: number = 1; index < aliasIds.length; index++) {
        union(aliasIds[0]!, aliasIds[index]!);
      }
    }

    const rootByAliasId: Map<string, string> = new Map<string, string>();
    for (const aliasId of parent.keys()) {
      rootByAliasId.set(aliasId, find(aliasId));
    }
    return rootByAliasId;
  }

  private static normalizeKey(value: string | undefined): string | undefined {
    if (!value) {
      return undefined;
    }
    const trimmed: string = value.trim().toLowerCase();
    return trimmed.length > 0 ? trimmed : undefined;
  }

  /*
   * A stamped monitor status beats SNMP freshness, and freshness is the
   * fallback — the same precedence SiteStatusRollupUtil already applies when
   * it rolls devices up into a site, so a device cannot read "up" on the map
   * and "down" on the site card above it.
   */
  private static deviceStatus(
    device: TopologyDeviceInput,
    now: Date,
  ): NetworkTopologyNodeStatus {
    if (device.monitorStatus) {
      return device.monitorStatus;
    }
    return NetworkTopologyUtil.statusFromPoll(device, now);
  }

  /*
   * Endpoints (ARP/FDB-learned hosts) have no poll of their own: they are
   * re-learned from whichever device's tables they appear in, so freshness
   * really is all there is to go on. The window is the shared default
   * staleness window rather than the old fixed 15 minutes, so a host on a
   * switch its probe polls slowly does not blink out of the map between
   * walks.
   */
  private static statusFromLastSeen(
    lastSeenAt: Date | undefined,
    now: Date,
    attachmentSource?: string | undefined,
  ): NetworkTopologyNodeStatus {
    if (!lastSeenAt) {
      return "unknown";
    }

    const ageMs: number = now.getTime() - new Date(lastSeenAt).getTime();

    return ageMs >
      EndpointAttachmentUtil.getSightingWindowMs(
        attachmentSource,
        ENDPOINT_FRESH_WINDOW_MS,
      )
      ? "down"
      : "up";
  }

  /*
   * The shared reachability rule (DeviceReachabilityUtil), mapped onto the
   * graph's three node states. "Pending" — never polled, or monitor-backed
   * with nothing reported yet — is the graph's "unknown", which is what
   * keeps a device nothing walks from being drawn as a failure.
   *
   * Only reached with no stamped status (deviceStatus took every stamped
   * one), so the monitoring method is the one fact left that tells the rule
   * whether the poll columns are evidence or leftovers.
   */
  private static statusFromPoll(
    device: TopologyDeviceInput,
    now: Date,
  ): NetworkTopologyNodeStatus {
    const status: NetworkDeviceReachability = DeviceReachabilityUtil.getStatus(
      {
        isReachable: device.isReachable,
        lastPolledAt: device.lastPolledAt,
        lastSeenAt: device.lastSeenAt,
        pollingIntervalInMinutes: device.pollingIntervalInMinutes,
        monitoringMethod: device.monitoringMethod,
      },
      now,
    );

    if (status === NetworkDeviceReachability.Pending) {
      return "unknown";
    }

    return status === NetworkDeviceReachability.Up ? "up" : "down";
  }
}
