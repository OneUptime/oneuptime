import { AgentKind } from "../AgentVersion/AgentKind";
import type { AgentUpgradeGuideContext } from "../AgentVersion/AgentUpgradeGuides";
import Probe from "Common/Models/DatabaseModels/Probe";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { FilterButtonOption } from "Common/UI/Components/FilterButtons/FilterButtons";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * INVENTORY > FLEET: WHAT IS LISTED, AND HOW IT IS FILTERED AND SORTED
 * (#11670, #11262).
 *
 * Every agent, probe, Runner and connection of a project, each a row of its
 * own: a host that runs a collector, a Docker agent and an AI agent is three.
 *
 * Pure and React-free, so unit tests hold every count, filter, sort and word
 * without a DOM.
 */

/*
 * What a row is. The value is what the address says (?type=docker-agent), so
 * never rename one, only add.
 */
export enum FleetKind {
  HostCollector = "host-collector",
  AndroidAgent = "android-agent",
  // Feeds a Server / VM monitor.
  InfrastructureAgent = "infrastructure-agent",
  KubernetesAgent = "kubernetes-agent",
  DockerAgent = "docker-agent",
  PodmanAgent = "podman-agent",
  DockerSwarmAgent = "docker-swarm-agent",
  ProxmoxAgent = "proxmox-agent",
  VMwareAgent = "vmware-agent",
  XcpNgAgent = "xcp-ng-agent",
  OpenStackAgent = "openstack-agent",
  CephAgent = "ceph-agent",
  StorageArrayAgent = "storage-array-agent",
  DatabaseAgent = "database-agent",
  AiAgent = "ai-agent",
  Probe = "probe",
  Runner = "runner",
  // Read by a probe, with nothing installed.
  AgentlessHost = "agentless-host",
  AgentlessVCenter = "agentless-vcenter",
  AgentlessOpenStackCloud = "agentless-openstack-cloud",
  XcpNgConnection = "xcp-ng-connection",
  StorageArrayConnection = "storage-array-connection",
  // Read by OneUptime itself.
  CloudConnection = "cloud-connection",
  SecurityEventConnection = "security-event-connection",
  BiTool = "bi-tool",
  DeviceManagementConnection = "device-management-connection",
  NetworkControllerConnection = "network-controller-connection",
  AiConnection = "ai-connection",
}

export enum FleetConnectionStatus {
  Connected = "connected",
  Disconnected = "disconnected",
  Error = "error",
  Paused = "paused",
}

export enum FleetTroubleshootKind {
  Collector = "collector",
  AndroidAgent = "android-agent",
  InfrastructureAgent = "infrastructure-agent",
  Probe = "probe",
  Runner = "runner",
  AiAgent = "ai_agent",
  // A probe reads it.
  ReadByProbe = "read-by-probe",
  // OneUptime reads it.
  Connection = "connection",
}

export interface FleetKindDefinition {
  // What the Type column and its filter call it.
  label: string;
  icon: IconProp;
  troubleshootKind: FleetTroubleshootKind;
}

export const FLEET_KINDS: Readonly<Record<FleetKind, FleetKindDefinition>> = {
  [FleetKind.HostCollector]: {
    label: translationKey("Host Collector"),
    icon: IconProp.ServerStack,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.AndroidAgent]: {
    label: translationKey("Android Agent"),
    icon: IconProp.DevicePhoneMobile,
    troubleshootKind: FleetTroubleshootKind.AndroidAgent,
  },
  [FleetKind.InfrastructureAgent]: {
    label: translationKey("Infrastructure Agent"),
    icon: IconProp.Server,
    troubleshootKind: FleetTroubleshootKind.InfrastructureAgent,
  },
  [FleetKind.KubernetesAgent]: {
    label: translationKey("Kubernetes Agent"),
    icon: IconProp.Kubernetes,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.DockerAgent]: {
    label: translationKey("Docker Agent"),
    icon: IconProp.Docker,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.PodmanAgent]: {
    label: translationKey("Podman Agent"),
    icon: IconProp.Cube,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.DockerSwarmAgent]: {
    label: translationKey("Docker Swarm Agent"),
    icon: IconProp.DockerSwarm,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.ProxmoxAgent]: {
    label: translationKey("Proxmox Agent"),
    icon: IconProp.ServerStack,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.VMwareAgent]: {
    label: translationKey("VMware Agent"),
    icon: IconProp.Server,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.XcpNgAgent]: {
    label: translationKey("XCP-ng Agent"),
    icon: IconProp.Cube,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.OpenStackAgent]: {
    label: translationKey("OpenStack Agent"),
    icon: IconProp.Cloud,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.CephAgent]: {
    label: translationKey("Ceph Agent"),
    icon: IconProp.Database,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.StorageArrayAgent]: {
    label: translationKey("Storage Array Agent"),
    icon: IconProp.ServerStack,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.DatabaseAgent]: {
    label: translationKey("Database Agent"),
    icon: IconProp.Database,
    troubleshootKind: FleetTroubleshootKind.Collector,
  },
  [FleetKind.AiAgent]: {
    label: translationKey("AI Agent"),
    icon: IconProp.Sparkles,
    troubleshootKind: FleetTroubleshootKind.AiAgent,
  },
  [FleetKind.Probe]: {
    label: translationKey("Custom Probe"),
    icon: IconProp.Signal,
    troubleshootKind: FleetTroubleshootKind.Probe,
  },
  [FleetKind.Runner]: {
    label: translationKey("Runner"),
    icon: IconProp.Terminal,
    troubleshootKind: FleetTroubleshootKind.Runner,
  },
  [FleetKind.AgentlessHost]: {
    label: translationKey("Agentless Host"),
    icon: IconProp.ServerStack,
    troubleshootKind: FleetTroubleshootKind.ReadByProbe,
  },
  [FleetKind.AgentlessVCenter]: {
    label: translationKey("Agentless vCenter"),
    icon: IconProp.Server,
    troubleshootKind: FleetTroubleshootKind.ReadByProbe,
  },
  [FleetKind.AgentlessOpenStackCloud]: {
    label: translationKey("Agentless OpenStack Cloud"),
    icon: IconProp.Cloud,
    troubleshootKind: FleetTroubleshootKind.ReadByProbe,
  },
  [FleetKind.XcpNgConnection]: {
    label: translationKey("XCP-ng Connection"),
    icon: IconProp.Cube,
    troubleshootKind: FleetTroubleshootKind.ReadByProbe,
  },
  [FleetKind.StorageArrayConnection]: {
    label: translationKey("Storage Array Connection"),
    icon: IconProp.ServerStack,
    troubleshootKind: FleetTroubleshootKind.ReadByProbe,
  },
  [FleetKind.CloudConnection]: {
    label: translationKey("Cloud Connection"),
    icon: IconProp.Cloud,
    troubleshootKind: FleetTroubleshootKind.Connection,
  },
  [FleetKind.SecurityEventConnection]: {
    label: translationKey("Security Event Connection"),
    icon: IconProp.ShieldCheck,
    troubleshootKind: FleetTroubleshootKind.Connection,
  },
  [FleetKind.BiTool]: {
    label: translationKey("BI Tool"),
    icon: IconProp.ChartBar,
    troubleshootKind: FleetTroubleshootKind.Connection,
  },
  [FleetKind.DeviceManagementConnection]: {
    label: translationKey("Device Management Connection"),
    icon: IconProp.DevicePhoneMobile,
    troubleshootKind: FleetTroubleshootKind.Connection,
  },
  [FleetKind.NetworkControllerConnection]: {
    label: translationKey("Network Controller Connection"),
    icon: IconProp.Wifi,
    troubleshootKind: FleetTroubleshootKind.Connection,
  },
  [FleetKind.AiConnection]: {
    label: translationKey("AI Connection"),
    icon: IconProp.Sparkles,
    troubleshootKind: FleetTroubleshootKind.Connection,
  },
};

export interface FleetItem {
  // Unique among the page's rows: "docker-agent:<record id>".
  id: string;
  name: string;
  kind: FleetKind;
  status: FleetConnectionStatus;
  // What its last read or sync failed with, as it was reported.
  statusDetail?: string | undefined;
  // The version it reported, for AgentVersion (never drawn raw).
  version?: string | null | undefined;
  agentKind?: AgentKind | undefined;
  // What the upgrade guide needs to know to give this agent's own commands.
  upgradeGuideContext?: AgentUpgradeGuideContext | undefined;
  // A probe's record, for ProbeVersionElement.
  probeRecord?: Probe | undefined;
  isOutdated: boolean;
  latestVersion?: string | null | undefined;
  lastSeenAt?: Date | null | undefined;
  resourceRoute: Route;
  setupGuideRoute?: Route | undefined;
}

/*
 * Which rows are shown, by how they are doing. The value is what the address
 * says (?show=needs-attention), so never rename one.
 */
export enum FleetShow {
  All = "all",
  NeedsAttention = "needs-attention",
  UpdateAvailable = "update-available",
  Connected = "connected",
  Paused = "paused",
}

export type FleetCounts = Readonly<Record<FleetShow, number>>;

export interface FleetFilters {
  show: FleetShow;
  kind: FleetKind | null;
  search: string;
}

/*
 * The columns a reader can sort by, as FleetItem's keys: the shared table
 * names a column by the field it draws.
 */
export type FleetSortColumn =
  | "name"
  | "kind"
  | "status"
  | "version"
  | "lastSeenAt";

export interface FleetSort {
  column: FleetSortColumn;
  isDescending: boolean;
}

// What needs someone first (sortFleetItems).
export const DEFAULT_FLEET_SORT: FleetSort = {
  column: "status",
  isDescending: false,
};

export const FLEET_STATUS_LABELS: Readonly<
  Record<FleetConnectionStatus, string>
> = {
  [FleetConnectionStatus.Connected]: translationKey("Connected"),
  [FleetConnectionStatus.Disconnected]: translationKey("Disconnected"),
  [FleetConnectionStatus.Error]: translationKey("Error"),
  [FleetConnectionStatus.Paused]: translationKey("Paused"),
};

export const FLEET_STATUS_TONES: Readonly<
  Record<FleetConnectionStatus, PillTone>
> = {
  [FleetConnectionStatus.Connected]: PillTone.Success,
  [FleetConnectionStatus.Disconnected]: PillTone.Warning,
  [FleetConnectionStatus.Error]: PillTone.Danger,
  [FleetConnectionStatus.Paused]: PillTone.Paused,
};

export const FLEET_SHOW_LABELS: Readonly<Record<FleetShow, string>> = {
  [FleetShow.All]: translationKey("All"),
  [FleetShow.NeedsAttention]: translationKey("Needs Attention"),
  [FleetShow.UpdateAvailable]: translationKey("Update Available"),
  [FleetShow.Connected]: translationKey("Connected"),
  [FleetShow.Paused]: translationKey("Paused"),
};

export const FLEET_CONSOLE_COPY: Readonly<{
  title: string;
  description: string;
  connectButton: string;
  manageProbes: string;
  manageRunners: string;
  refreshButton: string;
  autoRefreshLabel: string;
  showLabel: string;
  searchPlaceholder: string;
  kindPlaceholder: string;
  kindLabel: string;
  singularLabel: string;
  pluralLabel: string;
  colName: string;
  colType: string;
  colStatus: string;
  colVersion: string;
  colLastSeen: string;
  actionUpgrade: string;
  actionTroubleshoot: string;
  emptyTitle: string;
  emptyDescription: string;
  filteredEmptyTitle: string;
  filteredEmptyDescription: string;
  allClearTitle: string;
  allClearDescription: string;
  allUpToDateTitle: string;
  allUpToDateDescription: string;
  loadError: string;
  troubleshootModalTitle: string;
  troubleshootLastSeen: string;
  troubleshootErrorLabel: string;
  troubleshootStepsTitle: string;
  troubleshootOpenResource: string;
  troubleshootOpenGuide: string;
  troubleshootUpgradeInstead: string;
  tabTroubleshoot: string;
  tabUpgrade: string;
  probeUpgradeTitle: string;
  probeUpgradeIntro: string;
  probeUpgradeStepsTitle: string;
  probeUpgradeSteps: ReadonlyArray<string>;
}> = {
  title: translationKey("Agents, Probes & Connections"),
  description: translationKey(
    "Everything you installed or connected for this project, and whether it still reports.",
  ),
  connectButton: translationKey("Connect Data Sources"),
  manageProbes: translationKey("Custom Probes"),
  manageRunners: translationKey("Project Runners"),
  refreshButton: translationKey("Refresh"),
  autoRefreshLabel: translationKey("Auto-refresh (30s)"),
  showLabel: translationKey("Status"),
  searchPlaceholder: translationKey("Filter by name, type, or version…"),
  kindPlaceholder: translationKey("All types"),
  kindLabel: translationKey("Type"),
  singularLabel: translationKey("Item"),
  pluralLabel: translationKey("Items"),
  colName: translationKey("Name"),
  colType: translationKey("Type"),
  colStatus: translationKey("Status"),
  colVersion: translationKey("Version"),
  colLastSeen: translationKey("Last Seen"),
  actionUpgrade: translationKey("Upgrade"),
  actionTroubleshoot: translationKey("Troubleshoot"),
  emptyTitle: translationKey("No agents, probes, or connections yet"),
  emptyDescription: translationKey(
    "Connect a server, Kubernetes cluster, cloud account, custom probe, or runner to track its health and version here.",
  ),
  filteredEmptyTitle: translationKey("No matches"),
  filteredEmptyDescription: translationKey(
    "Nothing in your fleet matches this search and these filters.",
  ),
  allClearTitle: translationKey("Nothing needs attention"),
  allClearDescription: translationKey(
    "Everything that is turned on reports to OneUptime.",
  ),
  allUpToDateTitle: translationKey("Everything is up to date"),
  allUpToDateDescription: translationKey(
    "No agent, probe or Runner here is older than the newest version OneUptime knows.",
  ),
  loadError: translationKey(
    "Could not be loaded, so they are missing here: {{kinds}}. Refresh to try again.",
  ),
  troubleshootModalTitle: translationKey("Troubleshoot {{name}}"),
  troubleshootLastSeen: translationKey("Last Seen"),
  troubleshootErrorLabel: translationKey("Last reported error"),
  troubleshootStepsTitle: translationKey("What to check"),
  troubleshootOpenResource: translationKey("Open resource"),
  troubleshootOpenGuide: translationKey("Open setup guide"),
  troubleshootUpgradeInstead: translationKey("View upgrade instructions"),
  tabTroubleshoot: translationKey("Troubleshoot"),
  tabUpgrade: translationKey("Upgrade"),
  probeUpgradeTitle: translationKey("Upgrade {{name}}"),
  probeUpgradeIntro: translationKey(
    "This custom probe is running an older release than this OneUptime instance. Update the probe container or package to get the latest checks and fixes.",
  ),
  probeUpgradeStepsTitle: translationKey("How to update this probe"),
  probeUpgradeSteps: [
    translationKey(
      "Pull the latest OneUptime Probe container image or Helm chart matching this OneUptime release.",
    ),
    translationKey(
      "Restart the probe keeping your existing PROBE_ID and PROBE_KEY environment variables.",
    ),
    translationKey(
      "Confirm the probe reconnects and reports the new version on this Fleet Console or under Monitors → Settings → Probes.",
    ),
  ],
};

export const FLEET_TROUBLESHOOT_STEPS: Readonly<
  Record<FleetTroubleshootKind, ReadonlyArray<string>>
> = {
  [FleetTroubleshootKind.Collector]: [
    translationKey(
      "Verify the agent or collector service is running on the host or cluster.",
    ),
    translationKey(
      "Confirm ONEUPTIME_URL and ONEUPTIME_INGESTION_KEY match an active ingestion key in Project Settings.",
    ),
    translationKey(
      "Check outbound HTTPS access (port 443) and inspect the collector logs for export or TLS errors.",
    ),
  ],
  [FleetTroubleshootKind.AndroidAgent]: [
    translationKey(
      "Check that the device is switched on and has a network connection.",
    ),
    translationKey(
      "Open the agent on the device: its screen says what is wrong, such as an ingestion key OneUptime refused or an upload that failed.",
    ),
    translationKey(
      "Check that Android lets the agent run in the background, as its setup guide says.",
    ),
  ],
  [FleetTroubleshootKind.InfrastructureAgent]: [
    translationKey(
      "Check that the server is running, and the agent on it: oneuptime-infrastructure-agent status.",
    ),
    translationKey(
      "Read the agent's log for what it could not do: oneuptime-infrastructure-agent logs -n 50.",
    ),
    translationKey(
      "Check that its secret key is the one in the monitor's Settings, and that the server can reach OneUptime over HTTPS.",
    ),
  ],
  [FleetTroubleshootKind.Probe]: [
    translationKey(
      "Verify the custom probe container or process is running and can reach this OneUptime instance.",
    ),
    translationKey(
      "Confirm PROBE_ID and PROBE_KEY match the probe credentials under Monitors → Settings → Probes.",
    ),
    translationKey(
      "Check the probe logs for authentication, DNS, or proxy errors.",
    ),
  ],
  [FleetTroubleshootKind.Runner]: [
    translationKey(
      "Verify the Runner process or Kubernetes pod is running and healthy.",
    ),
    translationKey(
      "Confirm RUNNER_ID and RUNNER_KEY match the Runner under Runbooks → Runners.",
    ),
    translationKey(
      "Check outbound connectivity from the Runner network to OneUptime and inspect its logs.",
    ),
  ],
  [FleetTroubleshootKind.AiAgent]: [
    translationKey(
      "Verify the Resource AI Agent container is running beside its collector and has not exited.",
    ),
    translationKey(
      "Confirm the ingestion key used by the AI agent is enabled and not expired.",
    ),
    translationKey(
      "Open the resource's AI Agent tab to check registration posture and verification status.",
    ),
  ],
  [FleetTroubleshootKind.ReadByProbe]: [
    translationKey(
      "Check that the probe that reads it is connected. Your probes are in this list too.",
    ),
    translationKey(
      "Check that the account it logs in with still works, and may still read.",
    ),
    translationKey(
      "Check that the probe's network can reach its address, and that no certificate has changed.",
    ),
  ],
  [FleetTroubleshootKind.Connection]: [
    translationKey(
      "Confirm the connection is enabled and its credentials or IAM role have not expired or been revoked.",
    ),
    translationKey(
      "Review the last reported error above and test the connection from its Connections page.",
    ),
    translationKey(
      "Verify required read permissions and network/firewall allowlists for the upstream API.",
    ),
  ],
};

// Whether a row needs someone: it stopped reporting, or its last read failed.
export function doesFleetItemNeedAttention(item: FleetItem): boolean {
  return (
    item.status === FleetConnectionStatus.Error ||
    item.status === FleetConnectionStatus.Disconnected
  );
}

// Whether Fleet can say how to upgrade a row that is outdated.
export function canFleetItemUpgrade(item: FleetItem): boolean {
  if (!item.isOutdated) {
    return false;
  }

  return Boolean(
    (item.agentKind && item.version && item.latestVersion) || item.probeRecord,
  );
}

function isShown(item: FleetItem, show: FleetShow): boolean {
  switch (show) {
    case FleetShow.NeedsAttention:
      return doesFleetItemNeedAttention(item);
    case FleetShow.UpdateAvailable:
      return item.isOutdated;
    case FleetShow.Connected:
      return item.status === FleetConnectionStatus.Connected;
    case FleetShow.Paused:
      return item.status === FleetConnectionStatus.Paused;
    case FleetShow.All:
      return true;
  }
}

export function getFleetCounts(items: ReadonlyArray<FleetItem>): FleetCounts {
  const counts: Record<FleetShow, number> = {
    [FleetShow.All]: 0,
    [FleetShow.NeedsAttention]: 0,
    [FleetShow.UpdateAvailable]: 0,
    [FleetShow.Connected]: 0,
    [FleetShow.Paused]: 0,
  };

  for (const item of items) {
    for (const show of Object.values(FleetShow)) {
      if (isShown(item, show)) {
        counts[show] += 1;
      }
    }
  }

  return counts;
}

/*
 * The choices above the list, each with how many rows it shows. Paused is one
 * only while something is, so that All is what the others add up to: most
 * projects never pause a connection.
 */
export function getFleetShowOptions(
  counts: FleetCounts,
  selected: FleetShow,
): Array<FilterButtonOption> {
  return Object.values(FleetShow)
    .filter((show: FleetShow): boolean => {
      return show !== FleetShow.Paused || counts[show] > 0 || selected === show;
    })
    .map((show: FleetShow): FilterButtonOption => {
      return {
        value: show,
        label: FLEET_SHOW_LABELS[show],
        badge: counts[show],
      };
    });
}

type Translate = (text: string) => string;

const asWritten: Translate = (text: string): string => {
  return text;
};

/*
 * The kinds the fleet has, in the order of their names in the reader's
 * language. The one picked stays in the list when nothing of it is left.
 */
export function getFleetKinds(
  items: ReadonlyArray<FleetItem>,
  selected: FleetKind | null,
  translate: Translate = asWritten,
): Array<FleetKind> {
  const kinds: Set<FleetKind> = new Set<FleetKind>(
    items.map((item: FleetItem): FleetKind => {
      return item.kind;
    }),
  );

  if (selected) {
    kinds.add(selected);
  }

  return [...kinds].sort((a: FleetKind, b: FleetKind): number => {
    return translate(FLEET_KINDS[a].label).localeCompare(
      translate(FLEET_KINDS[b].label),
    );
  });
}

/*
 * The rows of a type and a search, whatever `show` is: what the choices above
 * the list count, so that a choice's figure is the number of rows it shows.
 */
export function matchFleetItems(
  items: ReadonlyArray<FleetItem>,
  filters: Pick<FleetFilters, "kind" | "search">,
  translate: Translate = asWritten,
): Array<FleetItem> {
  const search: string = filters.search.trim().toLowerCase();

  return items.filter((item: FleetItem): boolean => {
    if (filters.kind && item.kind !== filters.kind) {
      return false;
    }

    if (!search) {
      return true;
    }

    const label: string = FLEET_KINDS[item.kind].label;

    return [
      item.name,
      label,
      translate(label),
      item.version || "",
      item.statusDetail || "",
    ].some((text: string): boolean => {
      return text.toLowerCase().includes(search);
    });
  });
}

export function filterFleetItems(
  items: ReadonlyArray<FleetItem>,
  filters: FleetFilters,
  translate: Translate = asWritten,
): Array<FleetItem> {
  return matchFleetItems(items, filters, translate).filter(
    (item: FleetItem): boolean => {
      return isShown(item, filters.show);
    },
  );
}

// Worst first.
const STATUS_RANK: Readonly<Record<FleetConnectionStatus, number>> = {
  [FleetConnectionStatus.Error]: 0,
  [FleetConnectionStatus.Disconnected]: 1,
  [FleetConnectionStatus.Paused]: 2,
  [FleetConnectionStatus.Connected]: 3,
};

/*
 * A comparison of two values, one of which may be unknown. The unknown one
 * goes last whichever way the column is sorted: nothing can be said of it.
 */
function compareKnown<T>(
  a: T | null | undefined,
  b: T | null | undefined,
  isDescending: boolean,
  compare: (a: T, b: T) => number,
): number {
  const isAKnown: boolean = a !== null && a !== undefined && a !== "";
  const isBKnown: boolean = b !== null && b !== undefined && b !== "";

  if (!isAKnown || !isBKnown) {
    return Number(isBKnown) - Number(isAKnown);
  }

  return compare(a as T, b as T) * (isDescending ? -1 : 1);
}

/*
 * The rows in the order asked for, ties by name.
 *
 * By status, the rows of one status are in the order they are worth looking
 * at: what stopped reporting an hour ago before what has been silent for
 * months, and among the connected ones those with an update first.
 */
export function sortFleetItems(
  items: ReadonlyArray<FleetItem>,
  sort: FleetSort = DEFAULT_FLEET_SORT,
  translate: Translate = asWritten,
): Array<FleetItem> {
  // One collator for the whole list: localeCompare makes one per comparison.
  const collator: Intl.Collator = new Intl.Collator(undefined, {
    numeric: true,
  });
  const compareText: (a: string, b: string) => number = (
    a: string,
    b: string,
  ): number => {
    return collator.compare(a, b);
  };
  const compareTime: (a: Date, b: Date) => number = (
    a: Date,
    b: Date,
  ): number => {
    return a.getTime() - b.getTime();
  };
  const kindNames: Map<FleetKind, string> = new Map<FleetKind, string>(
    Object.values(FleetKind).map((kind: FleetKind): [FleetKind, string] => {
      return [kind, translate(FLEET_KINDS[kind].label)];
    }),
  );
  const direction: number = sort.isDescending ? -1 : 1;

  const compare: (a: FleetItem, b: FleetItem) => number = (
    a: FleetItem,
    b: FleetItem,
  ): number => {
    switch (sort.column) {
      case "name":
        return compareText(a.name, b.name) * direction;
      case "kind":
        return (
          compareText(kindNames.get(a.kind)!, kindNames.get(b.kind)!) *
          direction
        );
      case "version":
        return compareKnown(
          a.version,
          b.version,
          sort.isDescending,
          compareText,
        );
      case "lastSeenAt":
        return compareKnown(
          a.lastSeenAt,
          b.lastSeenAt,
          sort.isDescending,
          compareTime,
        );
      case "status":
        return (
          (STATUS_RANK[a.status] - STATUS_RANK[b.status]) * direction ||
          (doesFleetItemNeedAttention(a)
            ? compareKnown(a.lastSeenAt, b.lastSeenAt, true, compareTime)
            : Number(b.isOutdated) - Number(a.isOutdated))
        );
    }
  };

  return [...items].sort((a: FleetItem, b: FleetItem): number => {
    return (
      compare(a, b) || compareText(a.name, b.name) || compareText(a.id, b.id)
    );
  });
}
