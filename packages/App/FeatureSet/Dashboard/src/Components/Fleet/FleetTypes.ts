import { AgentKind } from "../AgentVersion/AgentKind";
import Probe from "Common/Models/DatabaseModels/Probe";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * UNIFIED FLEET CONSOLE TYPES, FILTERING, SORTING & COPY (#11670).
 *
 * Pure and React-free so unit tests verify every filter, summary count,
 * status tone, sort order, and troubleshooting step without a DOM.
 */

export enum FleetCategory {
  HostCollector = "host_collector",
  KubernetesAgent = "kubernetes_agent",
  ContainerAgent = "container_agent",
  VirtualizationAgent = "virtualization_agent",
  StorageAndDatabaseAgent = "storage_database_agent",
  ResourceAiAgent = "resource_ai_agent",
  Probe = "probe",
  Runner = "runner",
  CloudAndConnector = "cloud_connector",
}

export enum FleetConnectionStatus {
  Connected = "connected",
  Disconnected = "disconnected",
  Error = "error",
  Paused = "paused",
}

export enum FleetTroubleshootKind {
  Collector = "collector",
  Probe = "probe",
  Runner = "runner",
  AiAgent = "ai_agent",
  Connection = "connection",
}

export interface FleetItem {
  id: string;
  recordId: string;
  name: string;
  // English translation key describing the runtime or connector kind.
  typeLabel: string;
  category: FleetCategory;
  icon: IconProp;
  status: FleetConnectionStatus;
  // Error string from the last sync/poll/registration failure, if any.
  statusDetail?: string | undefined;
  // Self-reported version string for AgentVersion (never drawn raw).
  version?: string | null | undefined;
  agentKind?: AgentKind | undefined;
  // Custom Probe record for ProbeVersionElement.
  probeRecord?: Probe | undefined;
  isOutdated: boolean;
  latestVersion?: string | null | undefined;
  lastSeenAt?: Date | null | undefined;
  resourceRoute: Route;
  setupGuideRoute?: Route | undefined;
  troubleshootKind: FleetTroubleshootKind;
}

export interface FleetSummaryCounts {
  total: number;
  connected: number;
  attention: number;
  outdated: number;
}

export interface FleetFilterState {
  searchQuery: string;
  category: FleetCategory | null;
  status: FleetConnectionStatus | null;
  attentionOnly?: boolean | undefined;
  outdatedOnly: boolean;
}

export type FleetSortColumn =
  | "resource"
  | "type"
  | "status"
  | "version"
  | "lastHeartbeat";

export type FleetSortDirection = "asc" | "desc";

export interface FleetSortState {
  column: FleetSortColumn;
  direction: FleetSortDirection;
}

export const FLEET_CATEGORY_LABELS: Readonly<Record<FleetCategory, string>> = {
  [FleetCategory.HostCollector]: translationKey("Host Collectors"),
  [FleetCategory.KubernetesAgent]: translationKey("Kubernetes Agents"),
  [FleetCategory.ContainerAgent]: translationKey("Container Agents"),
  [FleetCategory.VirtualizationAgent]: translationKey("Virtualization Agents"),
  [FleetCategory.StorageAndDatabaseAgent]: translationKey(
    "Database & Storage Agents",
  ),
  [FleetCategory.ResourceAiAgent]: translationKey("AI Agents"),
  [FleetCategory.Probe]: translationKey("Custom Probes"),
  [FleetCategory.Runner]: translationKey("Project Runners"),
  [FleetCategory.CloudAndConnector]: translationKey("Cloud & Connectors"),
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

export const FLEET_CONSOLE_COPY: Readonly<{
  title: string;
  description: string;
  connectButton: string;
  manageProbes: string;
  manageRunners: string;
  refreshButton: string;
  autoRefreshLabel: string;
  summaryTotal: string;
  summaryConnected: string;
  summaryAttention: string;
  summaryOutdated: string;
  searchPlaceholder: string;
  searchLabel: string;
  categoryPlaceholder: string;
  categoryLabel: string;
  statusPlaceholder: string;
  statusLabel: string;
  outdatedOnlyLabel: string;
  clearFilters: string;
  colResource: string;
  colType: string;
  colStatus: string;
  colVersion: string;
  colLastHeartbeat: string;
  colActions: string;
  actionUpgrade: string;
  actionTroubleshoot: string;
  actionGuide: string;
  emptyTitle: string;
  emptyDescription: string;
  filteredEmptyTitle: string;
  filteredEmptyDescription: string;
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
    "Every collector, agent, custom probe, runner, and cloud or security connector reporting to this project.",
  ),
  connectButton: translationKey("Connect Data Sources"),
  manageProbes: translationKey("Manage Custom Probes"),
  manageRunners: translationKey("Manage Project Runners"),
  refreshButton: translationKey("Refresh"),
  autoRefreshLabel: translationKey("Auto-refresh (30s)"),
  summaryTotal: translationKey("Total Fleet"),
  summaryConnected: translationKey("Connected"),
  summaryAttention: translationKey("Needs Attention"),
  summaryOutdated: translationKey("Update Available"),
  searchPlaceholder: translationKey("Filter by name, type, or version…"),
  searchLabel: translationKey("Filter fleet"),
  categoryPlaceholder: translationKey("All types"),
  categoryLabel: translationKey("Type"),
  statusPlaceholder: translationKey("All statuses"),
  statusLabel: translationKey("Status"),
  outdatedOnlyLabel: translationKey("Updates available"),
  clearFilters: translationKey("Clear filters"),
  colResource: translationKey("Target Resource"),
  colType: translationKey("Type"),
  colStatus: translationKey("Status"),
  colVersion: translationKey("Version"),
  colLastHeartbeat: translationKey("Last Heartbeat"),
  colActions: translationKey("Actions"),
  actionUpgrade: translationKey("Upgrade"),
  actionTroubleshoot: translationKey("Troubleshoot"),
  actionGuide: translationKey("Setup Guide"),
  emptyTitle: translationKey("No agents, probes, or connections yet"),
  emptyDescription: translationKey(
    "Connect a server, Kubernetes cluster, cloud account, custom probe, or runner to track its health and version here.",
  ),
  filteredEmptyTitle: translationKey("No matching fleet items"),
  filteredEmptyDescription: translationKey(
    "Try clearing one of the filters to see the rest of your connected fleet.",
  ),
  loadError: translationKey(
    "Some fleet sources could not be loaded. Refresh to try again.",
  ),
  troubleshootModalTitle: translationKey("Troubleshoot {{name}}"),
  troubleshootLastSeen: translationKey("Last heartbeat"),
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

// Worst-first status rank: Error -> Disconnected -> Paused -> Connected.
const STATUS_SORT_RANK: Readonly<Record<FleetConnectionStatus, number>> = {
  [FleetConnectionStatus.Error]: 0,
  [FleetConnectionStatus.Disconnected]: 1,
  [FleetConnectionStatus.Paused]: 2,
  [FleetConnectionStatus.Connected]: 3,
};

export function getFleetSummaryCounts(
  items: ReadonlyArray<FleetItem>,
): FleetSummaryCounts {
  let connected: number = 0;
  let attention: number = 0;
  let outdated: number = 0;

  for (const item of items) {
    if (item.status === FleetConnectionStatus.Connected) {
      connected += 1;
    } else if (
      item.status === FleetConnectionStatus.Disconnected ||
      item.status === FleetConnectionStatus.Error
    ) {
      attention += 1;
    }

    if (item.isOutdated) {
      outdated += 1;
    }
  }

  return {
    total: items.length,
    connected: connected,
    attention: attention,
    outdated: outdated,
  };
}

export function canFleetItemUpgrade(item: FleetItem): boolean {
  if (!item.isOutdated) {
    return false;
  }

  return Boolean(
    (item.agentKind && item.version && item.latestVersion) || item.probeRecord,
  );
}

export function getFleetRowPrimaryAction(item: FleetItem): {
  label: string;
  mode: "upgrade" | "troubleshoot";
} {
  const isUnhealthy: boolean =
    item.status === FleetConnectionStatus.Error ||
    item.status === FleetConnectionStatus.Disconnected;

  // Never hide error/disconnection troubleshooting behind an Upgrade CTA.
  if (isUnhealthy) {
    return {
      label: FLEET_CONSOLE_COPY.actionTroubleshoot,
      mode: "troubleshoot",
    };
  }

  if (canFleetItemUpgrade(item)) {
    return {
      label: FLEET_CONSOLE_COPY.actionUpgrade,
      mode: "upgrade",
    };
  }

  return {
    label: FLEET_CONSOLE_COPY.actionGuide,
    mode: "troubleshoot",
  };
}

export function sortFleetItemsBy(
  items: ReadonlyArray<FleetItem>,
  sort: FleetSortState,
  translate?: (text: string) => string,
): Array<FleetItem> {
  if (sort.column === "status" && sort.direction === "asc") {
    return sortFleetItems(items);
  }

  const tr: (text: string) => string =
    translate ||
    ((text: string): string => {
      return text;
    });
  const dir: number = sort.direction === "asc" ? 1 : -1;

  return [...items].sort((a: FleetItem, b: FleetItem): number => {
    let diff: number = 0;

    if (sort.column === "resource") {
      diff = a.name.localeCompare(b.name);
    } else if (sort.column === "type") {
      diff = tr(a.typeLabel).localeCompare(tr(b.typeLabel));
    } else if (sort.column === "status") {
      diff = STATUS_SORT_RANK[a.status] - STATUS_SORT_RANK[b.status];
    } else if (sort.column === "version") {
      const aVer: string = a.version || "";
      const bVer: string = b.version || "";
      if (!aVer && bVer) {
        return 1;
      }
      if (aVer && !bVer) {
        return -1;
      }
      diff = aVer.localeCompare(bVer, undefined, { numeric: true });
    } else if (sort.column === "lastHeartbeat") {
      const aTime: number | null = a.lastSeenAt ? a.lastSeenAt.getTime() : null;
      const bTime: number | null = b.lastSeenAt ? b.lastSeenAt.getTime() : null;
      if (aTime === null && bTime !== null) {
        return 1;
      }
      if (aTime !== null && bTime === null) {
        return -1;
      }
      if (aTime !== null && bTime !== null) {
        diff = aTime - bTime;
      }
    }

    if (diff !== 0) {
      return diff * dir;
    }

    return a.name.localeCompare(b.name);
  });
}

export function sortFleetItems(
  items: ReadonlyArray<FleetItem>,
): Array<FleetItem> {
  return [...items].sort((a: FleetItem, b: FleetItem): number => {
    const statusDiff: number =
      STATUS_SORT_RANK[a.status] - STATUS_SORT_RANK[b.status];

    if (statusDiff !== 0) {
      return statusDiff;
    }

    if (a.isOutdated !== b.isOutdated) {
      return a.isOutdated ? -1 : 1;
    }

    return (
      a.name.localeCompare(b.name) || a.typeLabel.localeCompare(b.typeLabel)
    );
  });
}

export function filterFleetItems(
  items: ReadonlyArray<FleetItem>,
  filters: FleetFilterState,
  translate?: (text: string) => string,
): Array<FleetItem> {
  const query: string = filters.searchQuery.trim().toLowerCase();
  const tr: (text: string) => string =
    translate ||
    ((text: string): string => {
      return text;
    });

  return items.filter((item: FleetItem): boolean => {
    if (filters.category && item.category !== filters.category) {
      return false;
    }

    if (filters.status && item.status !== filters.status) {
      return false;
    }

    if (
      filters.attentionOnly &&
      item.status !== FleetConnectionStatus.Disconnected &&
      item.status !== FleetConnectionStatus.Error
    ) {
      return false;
    }

    if (filters.outdatedOnly && !item.isOutdated) {
      return false;
    }

    if (!query) {
      return true;
    }

    const typeTranslated: string = tr(item.typeLabel).toLowerCase();
    const categoryTranslated: string = tr(
      FLEET_CATEGORY_LABELS[item.category],
    ).toLowerCase();

    return (
      item.name.toLowerCase().includes(query) ||
      item.typeLabel.toLowerCase().includes(query) ||
      typeTranslated.includes(query) ||
      categoryTranslated.includes(query) ||
      Boolean(item.version && item.version.toLowerCase().includes(query)) ||
      Boolean(
        item.statusDetail && item.statusDetail.toLowerCase().includes(query),
      )
    );
  });
}
