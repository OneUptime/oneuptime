import {
  getFirstLiveAddress,
  getPublicAddresses,
  PublicAddress,
  PublicAddressDomainInput,
  PublicAddressKind,
} from "../CustomDomain/PublicAddressCopy";
import { CustomDomainInstallation } from "../CustomDomain/CustomDomainCopy";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import { Green } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import { formatReaderFigure } from "Common/Types/DateLanguage";
import StatusPageVisualTheme from "Common/Types/StatusPage/StatusPageVisualTheme";
import UptimePrecision from "Common/Types/StatusPage/UptimePrecision";
import {
  PluralTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import {
  getBarColorForUptimePercent,
  HistoryChartBarColorRuleInput,
  MAINTENANCE_MARK_COLOR,
} from "Common/Utils/StatusPage/HistoryChartBarColors";
import {
  getStatusTextColorOnDark,
  getUptimeBarEdgeOnDark,
} from "Common/Utils/StatusPage/StatusColorsOnDark";

/*
 * Pure model, layout rules, safe Markdown parser, and scoped theme stylesheet
 * for StatusPageLivePreview.
 *
 * Kept free of React so every rule - real resource grouping, bar color rule
 * matching, scenario simulation, address resolution, Markdown parsing, and
 * dark-mode-isolated preview CSS - can be unit-tested cleanly on its own.
 */

export type StatusPagePreviewViewport = "desktop" | "mobile";
export type StatusPagePreviewScenario = "live" | "incident" | "maintenance";
export type StatusPagePreviewColorMode = "light" | "dark";
export type PreviewHeroKind = "operational" | "degraded" | "maintenance";

export const INLINE_DESKTOP_BAR_COUNT: number = 30;
export const EXPANDED_DESKTOP_BAR_COUNT: number = 45;
export const MOBILE_BAR_COUNT: number = 20;
export const MAX_INLINE_PREVIEW_RESOURCES: number = 6;
export const MAX_EXPANDED_PREVIEW_RESOURCES: number = 12;

export const OPERATIONAL_ACCENT_HEX: string = "#10b981";
export const OPERATIONAL_TEXT_LIGHT_HEX: string = "#047857";
export const INCIDENT_ACCENT_HEX: string = "#dc2626";
export const DEGRADED_FALLBACK_HEX: string = "#f59e0b";
export const MAINTENANCE_ACCENT_HEX: string = MAINTENANCE_MARK_COLOR.toString();

export function getPreviewStatusTextColor(
  colorHex: string,
  isDark: boolean,
): string {
  if (isDark) {
    return getStatusTextColorOnDark(colorHex) || colorHex;
  }

  if (colorHex.trim().toLowerCase() === OPERATIONAL_ACCENT_HEX) {
    return OPERATIONAL_TEXT_LIGHT_HEX;
  }

  return colorHex;
}

export function getPreviewBarEdgeColor(
  colorHex: string,
  isDark: boolean,
): string | null {
  if (!isDark) {
    return null;
  }

  return getUptimeBarEdgeOnDark(colorHex);
}

export const StatusPageLivePreviewCopy: {
  title: string;
  subtitle: string;
  previewThemeLabel: string;
  previewViewportLabel: string;
  previewStateLabel: string;
  refreshPreview: string;
  openLivePage: string;
  expandPreview: string;
  close: string;
  light: string;
  dark: string;
  desktop: string;
  mobile: string;
  live: string;
  incident: string;
  maintenance: string;
  overview: string;
  incidents: string;
  announcements: string;
  scheduledMaintenance: string;
  subscribe: string;
  signOut: string;
  rssFeed: string;
  poweredByOneUptime: string;
  allSystemsOperational: string;
  partialSystemOutage: string;
  scheduledMaintenanceInProgress: string;
  updatedJustNow: string;
  operational: string;
  degraded: string;
  underMaintenance: string;
  investigating: string;
  ongoing: string;
  justNow: string;
  today: string;
  privateBadge: string;
  sampleServicesLabel: string;
  sampleApi: string;
  sampleWebApp: string;
  statusPageFallback: string;
  uptimeWindowLabel: string;
  incidentCardTitle: string;
  incidentCardBody: string;
  maintenanceCardTitle: string;
  maintenanceCardBody: string;
  showingSubsetResources: string;
  incidentsHiddenNote: string;
  maintenanceHiddenNote: string;
} = {
  title: translationKey("Live Preview"),
  subtitle: translationKey(
    "Updates when you save. Links are disabled in preview.",
  ),
  previewThemeLabel: translationKey("Preview theme"),
  previewViewportLabel: translationKey("Preview viewport"),
  previewStateLabel: translationKey("Preview state"),
  refreshPreview: translationKey("Refresh preview"),
  openLivePage: translationKey("Open live page"),
  expandPreview: translationKey("Expand preview"),
  close: translationKey("Close"),
  light: translationKey("Light"),
  dark: translationKey("Dark"),
  desktop: translationKey("Desktop"),
  mobile: translationKey("Mobile"),
  live: translationKey("Live"),
  incident: translationKey("Incident"),
  maintenance: translationKey("Maintenance"),
  overview: translationKey("Overview"),
  incidents: translationKey("Incidents"),
  announcements: translationKey("Announcements"),
  scheduledMaintenance: translationKey("Scheduled Maintenance"),
  subscribe: translationKey("Subscribe"),
  signOut: translationKey("Sign Out"),
  rssFeed: translationKey("RSS Feed"),
  poweredByOneUptime: translationKey("Powered by OneUptime"),
  allSystemsOperational: translationKey("All Systems Operational"),
  partialSystemOutage: translationKey("Partial System Outage"),
  scheduledMaintenanceInProgress: translationKey(
    "Scheduled Maintenance in Progress",
  ),
  updatedJustNow: translationKey("Updated just now"),
  operational: translationKey("Operational"),
  degraded: translationKey("Degraded"),
  underMaintenance: translationKey("Under maintenance"),
  investigating: translationKey("Investigating"),
  ongoing: translationKey("Ongoing"),
  justNow: translationKey("Just now"),
  today: translationKey("Today"),
  privateBadge: translationKey("Private"),
  sampleServicesLabel: translationKey("Sample services"),
  sampleApi: translationKey("API"),
  sampleWebApp: translationKey("Web Application"),
  statusPageFallback: translationKey("Status Page"),
  uptimeWindowLabel: translationKey("{{days}}-day uptime"),
  incidentCardTitle: translationKey("Degraded performance on {{resource}}"),
  incidentCardBody: translationKey(
    "Elevated latency detected on {{resource}}. Our team is investigating.",
  ),
  maintenanceCardTitle: translationKey(
    "Scheduled maintenance for {{resource}}",
  ),
  maintenanceCardBody: translationKey(
    "Planned infrastructure maintenance affecting {{resource}}.",
  ),
  showingSubsetResources: translationKey(
    "Showing {{shown}} of {{total}} resources",
  ),
  incidentsHiddenNote: translationKey("Incidents are hidden in Settings."),
  maintenanceHiddenNote: translationKey(
    "Maintenance events are hidden in Settings.",
  ),
};

export const PREVIEW_DAYS_AGO_PLURAL: PluralTemplate = {
  one: "{{count}} day ago",
  other: "{{count}} days ago",
};

export interface PreviewAddressInfo {
  displayAddress: string;
  openUrl: string;
  isCustomDomain: boolean;
}

export function resolvePreviewAddress<
  TDomain extends PublicAddressDomainInput,
>(data: {
  domains: ReadonlyArray<TDomain>;
  oneUptimeUrl: string;
  installation?: CustomDomainInstallation | undefined;
}): PreviewAddressInfo {
  const addresses: Array<PublicAddress<TDomain>> = getPublicAddresses<TDomain>({
    domains: data.domains,
    oneUptimeUrl: data.oneUptimeUrl,
    installation: data.installation,
  });
  const firstLive: PublicAddress<TDomain> | undefined =
    getFirstLiveAddress<TDomain>(addresses);

  if (firstLive) {
    return {
      displayAddress: `${firstLive.host}${firstLive.path}`,
      openUrl: firstLive.url,
      isCustomDomain: firstLive.kind === PublicAddressKind.CustomDomain,
    };
  }

  const stripped: string = data.oneUptimeUrl.replace(/^https?:\/\//i, "");
  return {
    displayAddress: stripped,
    openUrl: data.oneUptimeUrl,
    isCustomDomain: false,
  };
}

export function getDecimalsForPrecision(precision: UptimePrecision): number {
  switch (precision) {
    case UptimePrecision.NO_DECIMAL:
      return 0;
    case UptimePrecision.ONE_DECIMAL:
      return 1;
    case UptimePrecision.THREE_DECIMAL:
      return 3;
    case UptimePrecision.TWO_DECIMAL:
    default:
      return 2;
  }
}

export function formatPreviewUptimePercent(data: {
  percent: number;
  precision: UptimePrecision;
  language: string;
}): string {
  const decimals: number = getDecimalsForPrecision(data.precision);
  return formatReaderFigure(data.percent, {
    decimals,
    isPercent: true,
    language: data.language,
  });
}

export interface PreviewBarSegment {
  colorHex: string;
  isMaintenance?: boolean | undefined;
}

export interface PreviewResourceItem {
  id: string;
  name: string;
  isSampleName: boolean;
  description?: string | undefined;
  statusLabel: string;
  isStatusTranslatable: boolean;
  statusColorHex: string;
  isOperational: boolean;
  isUnderMaintenance: boolean;
  showCurrentStatus: boolean;
  showUptimePercent: boolean;
  uptimePercent: number;
  uptimePrecision: UptimePrecision;
  showHistoryChart: boolean;
  bars: Array<PreviewBarSegment>;
}

export interface PreviewResourceSection {
  id: string;
  groupName?: string | undefined;
  groupDescription?: string | undefined;
  isExpanded: boolean;
  showGroupStatus: boolean;
  showGroupUptime: boolean;
  groupStatusLabel: string;
  isGroupStatusTranslatable: boolean;
  groupStatusColorHex: string;
  groupUptimePercent: number;
  groupUptimePrecision: UptimePrecision;
  resources: Array<PreviewResourceItem>;
}

export interface PreviewResourceModel {
  sections: Array<PreviewResourceSection>;
  isSampleData: boolean;
  totalResourceCount: number;
  shownResourceCount: number;
  primaryResourceName: string;
  isPrimaryResourceSample: boolean;
  worstLiveStatus: {
    name: string;
    colorHex: string;
    isTranslatable: boolean;
  } | null;
}

function resolveDayBarColor(data: {
  dayUptime: number;
  barColorRules: ReadonlyArray<HistoryChartBarColorRuleInput>;
  fallbackBarColorHex: string;
  statusFallbackHex?: string | undefined;
}): string {
  if (data.barColorRules.length > 0) {
    const matched: Color | null = getBarColorForUptimePercent(
      data.barColorRules,
      data.dayUptime,
    );
    if (matched) {
      return matched.toString();
    }
    return data.fallbackBarColorHex;
  }

  if (data.dayUptime < 100 && data.statusFallbackHex) {
    return data.statusFallbackHex;
  }

  return data.fallbackBarColorHex;
}

function buildResourceBars(data: {
  barCount: number;
  barColorRules: ReadonlyArray<HistoryChartBarColorRuleInput>;
  fallbackBarColorHex: string;
  scenario: StatusPagePreviewScenario;
  isPrimaryResource: boolean;
  isLiveDegraded: boolean;
  liveStatusColorHex: string;
}): Array<PreviewBarSegment> {
  const bars: Array<PreviewBarSegment> = [];
  const lastIndex: number = data.barCount - 1;

  for (let index: number = 0; index < data.barCount; index += 1) {
    let dayUptime: number = 100;
    let statusFallbackHex: string | undefined = undefined;
    let isMaintenance: boolean = false;

    if (data.scenario === "incident" && data.isPrimaryResource) {
      if (index === lastIndex) {
        dayUptime = 84;
        statusFallbackHex = INCIDENT_ACCENT_HEX;
      } else if (index === lastIndex - 4) {
        dayUptime = 97.5;
        statusFallbackHex = DEGRADED_FALLBACK_HEX;
      } else if (index === Math.floor(data.barCount * 0.45)) {
        dayUptime = 99.4;
        statusFallbackHex = DEGRADED_FALLBACK_HEX;
      }
    } else if (data.scenario === "maintenance" && data.isPrimaryResource) {
      if (index === lastIndex) {
        isMaintenance = true;
      }
    } else if (data.scenario === "live" && data.isLiveDegraded) {
      if (index === lastIndex) {
        dayUptime = 92;
        statusFallbackHex = data.liveStatusColorHex;
      }
    }

    bars.push({
      colorHex: resolveDayBarColor({
        dayUptime,
        barColorRules: data.barColorRules,
        fallbackBarColorHex: data.fallbackBarColorHex,
        statusFallbackHex,
      }),
      isMaintenance,
    });
  }

  return bars;
}

export function buildPreviewResourceModel(data: {
  resources: ReadonlyArray<StatusPageResource>;
  groups: ReadonlyArray<StatusPageGroup>;
  monitorsById: ReadonlyMap<string, Monitor>;
  scenario: StatusPagePreviewScenario;
  fallbackBarColorHex: string;
  barColorRules: ReadonlyArray<HistoryChartBarColorRuleInput>;
  viewport: StatusPagePreviewViewport;
  isExpanded: boolean;
}): PreviewResourceModel {
  const barCount: number =
    data.viewport === "mobile"
      ? MOBILE_BAR_COUNT
      : data.isExpanded
        ? EXPANDED_DESKTOP_BAR_COUNT
        : INLINE_DESKTOP_BAR_COUNT;

  const fallbackHex: string =
    data.fallbackBarColorHex.trim() || Green.toString();

  const maxResources: number = data.isExpanded
    ? MAX_EXPANDED_PREVIEW_RESOURCES
    : MAX_INLINE_PREVIEW_RESOURCES;

  // Empty status page fallback: show two clean sample services labeled honestly.
  if (data.resources.length === 0) {
    const sampleNames: ReadonlyArray<{ id: string; key: string }> = [
      { id: "sample-api", key: StatusPageLivePreviewCopy.sampleApi },
      { id: "sample-web", key: StatusPageLivePreviewCopy.sampleWebApp },
    ];

    const sampleItems: Array<PreviewResourceItem> = sampleNames.map(
      (sample: { id: string; key: string }, idx: number) => {
        const isPrimary: boolean = idx === 0;
        const isIncidentAffected: boolean =
          data.scenario === "incident" && isPrimary;
        const isMaintAffected: boolean =
          data.scenario === "maintenance" && isPrimary;

        return {
          id: sample.id,
          name: sample.key,
          isSampleName: true,
          statusLabel: isIncidentAffected
            ? StatusPageLivePreviewCopy.degraded
            : StatusPageLivePreviewCopy.operational,
          isStatusTranslatable: true,
          statusColorHex: isIncidentAffected
            ? INCIDENT_ACCENT_HEX
            : OPERATIONAL_ACCENT_HEX,
          isOperational: !isIncidentAffected,
          isUnderMaintenance: isMaintAffected,
          showCurrentStatus: true,
          showUptimePercent: false,
          uptimePercent: isIncidentAffected ? 99.12 : 99.98,
          uptimePrecision: UptimePrecision.TWO_DECIMAL,
          showHistoryChart: true,
          bars: buildResourceBars({
            barCount,
            barColorRules: data.barColorRules,
            fallbackBarColorHex: fallbackHex,
            scenario: data.scenario,
            isPrimaryResource: isPrimary,
            isLiveDegraded: false,
            liveStatusColorHex: OPERATIONAL_ACCENT_HEX,
          }),
        };
      },
    );

    return {
      sections: [
        {
          id: "sample-section",
          isExpanded: true,
          showGroupStatus: false,
          showGroupUptime: false,
          groupStatusLabel: StatusPageLivePreviewCopy.operational,
          isGroupStatusTranslatable: true,
          groupStatusColorHex: OPERATIONAL_ACCENT_HEX,
          groupUptimePercent: 99.98,
          groupUptimePrecision: UptimePrecision.TWO_DECIMAL,
          resources: sampleItems,
        },
      ],
      isSampleData: true,
      totalResourceCount: 0,
      shownResourceCount: 0,
      primaryResourceName: StatusPageLivePreviewCopy.sampleApi,
      isPrimaryResourceSample: true,
      worstLiveStatus: null,
    };
  }

  // Sort real resources by order ascending.
  const sortedResources: Array<StatusPageResource> = [...data.resources].sort(
    (a: StatusPageResource, b: StatusPageResource): number => {
      return (a.order ?? 0) - (b.order ?? 0);
    },
  );

  // Track worst live status across ALL real resources (even ones past the cap).
  let worstStatus: MonitorStatus | null = null;
  let worstPriority: number = -Infinity;

  for (const res of sortedResources) {
    const monId: string = res.monitorId?.toString() || "";
    const mon: Monitor | undefined = monId
      ? data.monitorsById.get(monId)
      : undefined;
    const status: MonitorStatus | undefined = mon?.currentMonitorStatus;

    if (status && !status.isOperationalState) {
      const priority: number =
        typeof status.priority === "number" ? status.priority : 0;
      if (!worstStatus || priority >= worstPriority) {
        worstStatus = status;
        worstPriority = priority;
      }
    }
  }

  const visibleResources: Array<StatusPageResource> = sortedResources.slice(
    0,
    maxResources,
  );

  const primaryResource: StatusPageResource = sortedResources[0]!;
  const primaryMonitor: Monitor | undefined = primaryResource.monitorId
    ? data.monitorsById.get(primaryResource.monitorId.toString())
    : undefined;
  const primaryResourceName: string =
    (primaryResource.displayName || "").trim() ||
    (primaryMonitor?.name || "").trim() ||
    (primaryResource.monitorGroup?.name || "").trim() ||
    StatusPageLivePreviewCopy.sampleApi;

  const isPrimaryResourceSample: boolean =
    !(primaryResource.displayName || "").trim() &&
    !(primaryMonitor?.name || "").trim() &&
    !(primaryResource.monitorGroup?.name || "").trim();

  const toPreviewItem: (
    res: StatusPageResource,
    globalIndex: number,
  ) => PreviewResourceItem = (
    res: StatusPageResource,
    globalIndex: number,
  ): PreviewResourceItem => {
    const monId: string = res.monitorId?.toString() || "";
    const mon: Monitor | undefined = monId
      ? data.monitorsById.get(monId)
      : undefined;
    const liveStatus: MonitorStatus | undefined = mon?.currentMonitorStatus;
    const isLiveDegraded: boolean = Boolean(
      liveStatus && !liveStatus.isOperationalState,
    );
    const liveStatusColorHex: string =
      liveStatus?.color?.toString() || OPERATIONAL_ACCENT_HEX;

    const isPrimary: boolean = globalIndex === 0;
    const isIncidentAffected: boolean =
      data.scenario === "incident" && isPrimary;
    const isMaintAffected: boolean =
      data.scenario === "maintenance" && isPrimary;

    let statusLabel: string = StatusPageLivePreviewCopy.operational;
    let isStatusTranslatable: boolean = true;
    let statusColorHex: string = OPERATIONAL_ACCENT_HEX;
    let isOperational: boolean = true;

    if (isIncidentAffected) {
      statusLabel = StatusPageLivePreviewCopy.degraded;
      isStatusTranslatable = true;
      statusColorHex = INCIDENT_ACCENT_HEX;
      isOperational = false;
    } else if (data.scenario === "live" && liveStatus) {
      statusLabel = liveStatus.name || StatusPageLivePreviewCopy.operational;
      isStatusTranslatable = false;
      statusColorHex = liveStatusColorHex;
      isOperational = Boolean(liveStatus.isOperationalState);
    }

    const name: string =
      (res.displayName || "").trim() ||
      (mon?.name || "").trim() ||
      (res.monitorGroup?.name || "").trim() ||
      StatusPageLivePreviewCopy.sampleApi;
    const isSampleName: boolean =
      !(res.displayName || "").trim() &&
      !(mon?.name || "").trim() &&
      !(res.monitorGroup?.name || "").trim();

    return {
      id: res._id?.toString() || `res-${globalIndex}`,
      name,
      isSampleName,
      description: (res.displayDescription || "").trim() || undefined,
      statusLabel,
      isStatusTranslatable,
      statusColorHex,
      isOperational,
      isUnderMaintenance: isMaintAffected,
      showCurrentStatus: res.showCurrentStatus !== false,
      showUptimePercent: Boolean(res.showUptimePercent),
      uptimePercent:
        isIncidentAffected || (data.scenario === "live" && isLiveDegraded)
          ? 99.12
          : 99.98,
      uptimePrecision:
        res.uptimePercentPrecision || UptimePrecision.TWO_DECIMAL,
      showHistoryChart: res.showStatusHistoryChart !== false,
      bars: buildResourceBars({
        barCount,
        barColorRules: data.barColorRules,
        fallbackBarColorHex: fallbackHex,
        scenario: data.scenario,
        isPrimaryResource: isPrimary,
        isLiveDegraded,
        liveStatusColorHex,
      }),
    };
  };

  // Group visible resources by StatusPageGroup, keeping ungrouped resources first.
  const groupById: Map<string, StatusPageGroup> = new Map();
  for (const group of data.groups) {
    if (group._id) {
      groupById.set(group._id.toString(), group);
    }
  }

  const ungrouped: Array<PreviewResourceItem> = [];
  const groupedItems: Map<string, Array<PreviewResourceItem>> = new Map();

  visibleResources.forEach((res: StatusPageResource, idx: number) => {
    const item: PreviewResourceItem = toPreviewItem(res, idx);
    const gid: string = res.statusPageGroupId?.toString() || "";
    if (gid && groupById.has(gid)) {
      const bucket: Array<PreviewResourceItem> = groupedItems.get(gid) || [];
      bucket.push(item);
      groupedItems.set(gid, bucket);
    } else {
      ungrouped.push(item);
    }
  });

  const sections: Array<PreviewResourceSection> = [];

  if (ungrouped.length > 0) {
    sections.push({
      id: "ungrouped-resources",
      isExpanded: true,
      showGroupStatus: false,
      showGroupUptime: false,
      groupStatusLabel: StatusPageLivePreviewCopy.operational,
      isGroupStatusTranslatable: true,
      groupStatusColorHex: OPERATIONAL_ACCENT_HEX,
      groupUptimePercent: 99.98,
      groupUptimePrecision: UptimePrecision.TWO_DECIMAL,
      resources: ungrouped,
    });
  }

  const sortedGroups: Array<StatusPageGroup> = [...data.groups].sort(
    (a: StatusPageGroup, b: StatusPageGroup): number => {
      return (a.order ?? 0) - (b.order ?? 0);
    },
  );

  for (const group of sortedGroups) {
    const gid: string = group._id?.toString() || "";
    const items: Array<PreviewResourceItem> | undefined = groupedItems.get(gid);
    if (!items || items.length === 0) {
      continue;
    }

    const worstChild: PreviewResourceItem | undefined = items.find(
      (item: PreviewResourceItem): boolean => {
        return !item.isOperational;
      },
    );

    sections.push({
      id: `group-${gid}`,
      groupName: group.name || "",
      groupDescription: (group.description || "").trim() || undefined,
      isExpanded: group.isExpandedByDefault !== false,
      showGroupStatus: group.showCurrentStatus !== false,
      showGroupUptime: Boolean(group.showUptimePercent),
      groupStatusLabel: worstChild
        ? worstChild.statusLabel
        : StatusPageLivePreviewCopy.operational,
      isGroupStatusTranslatable: worstChild
        ? worstChild.isStatusTranslatable
        : true,
      groupStatusColorHex: worstChild
        ? worstChild.statusColorHex
        : OPERATIONAL_ACCENT_HEX,
      groupUptimePercent: worstChild ? 99.12 : 99.98,
      groupUptimePrecision:
        group.uptimePercentPrecision || UptimePrecision.TWO_DECIMAL,
      resources: items,
    });
  }

  return {
    sections,
    isSampleData: false,
    totalResourceCount: sortedResources.length,
    shownResourceCount: visibleResources.length,
    primaryResourceName,
    isPrimaryResourceSample,
    worstLiveStatus: worstStatus
      ? {
          name: worstStatus.name || StatusPageLivePreviewCopy.degraded,
          colorHex: worstStatus.color?.toString() || INCIDENT_ACCENT_HEX,
          isTranslatable: false,
        }
      : null,
  };
}

export interface PreviewHeroState {
  kind: PreviewHeroKind;
  accentHex: string;
  title: string;
  isTitleTranslatable: boolean;
  subtitle: string;
  showUptimeStat: boolean;
  badgeText?: string | undefined;
}

export function computePreviewHeroState(data: {
  scenario: StatusPagePreviewScenario;
  worstLiveStatus: PreviewResourceModel["worstLiveStatus"];
  showOverallUptimePercent: boolean;
}): PreviewHeroState {
  if (data.scenario === "incident") {
    return {
      kind: "degraded",
      accentHex: INCIDENT_ACCENT_HEX,
      title: StatusPageLivePreviewCopy.partialSystemOutage,
      isTitleTranslatable: true,
      subtitle: StatusPageLivePreviewCopy.updatedJustNow,
      showUptimeStat: false,
      badgeText: StatusPageLivePreviewCopy.investigating,
    };
  }

  if (data.scenario === "maintenance") {
    return {
      kind: "maintenance",
      accentHex: MAINTENANCE_ACCENT_HEX,
      title: StatusPageLivePreviewCopy.scheduledMaintenanceInProgress,
      isTitleTranslatable: true,
      subtitle: StatusPageLivePreviewCopy.updatedJustNow,
      showUptimeStat: false,
      badgeText: StatusPageLivePreviewCopy.ongoing,
    };
  }

  if (data.worstLiveStatus) {
    return {
      kind: "degraded",
      accentHex: data.worstLiveStatus.colorHex,
      title: data.worstLiveStatus.name,
      isTitleTranslatable: data.worstLiveStatus.isTranslatable,
      subtitle: StatusPageLivePreviewCopy.updatedJustNow,
      showUptimeStat: false,
    };
  }

  return {
    kind: "operational",
    accentHex: OPERATIONAL_ACCENT_HEX,
    title: StatusPageLivePreviewCopy.allSystemsOperational,
    isTitleTranslatable: true,
    subtitle: StatusPageLivePreviewCopy.updatedJustNow,
    showUptimeStat: data.showOverallUptimePercent,
  };
}

export interface PreviewMarkdownInlineToken {
  kind: "text" | "bold" | "italic" | "code" | "link";
  value: string;
}

export interface PreviewMarkdownBlock {
  kind: "heading" | "paragraph" | "list";
  items?: Array<Array<PreviewMarkdownInlineToken>> | undefined;
  tokens?: Array<PreviewMarkdownInlineToken> | undefined;
}

const INLINE_MARKDOWN_REGEX: RegExp =
  /(\*\*[^*]+\*\*|`[^`]+`|\[[^\]]+\]\([^)]+\)|\*[^*]+\*)/g;

export function parsePreviewMarkdownInline(
  line: string,
): Array<PreviewMarkdownInlineToken> {
  const tokens: Array<PreviewMarkdownInlineToken> = [];
  let cursor: number = 0;

  for (const match of line.matchAll(INLINE_MARKDOWN_REGEX)) {
    const start: number = match.index ?? 0;
    const raw: string = match[0];

    if (start > cursor) {
      tokens.push({ kind: "text", value: line.slice(cursor, start) });
    }

    if (raw.startsWith("**") && raw.endsWith("**")) {
      tokens.push({ kind: "bold", value: raw.slice(2, -2) });
    } else if (raw.startsWith("`") && raw.endsWith("`")) {
      tokens.push({ kind: "code", value: raw.slice(1, -1) });
    } else if (raw.startsWith("[")) {
      const labelEnd: number = raw.indexOf("]");
      tokens.push({
        kind: "link",
        value: labelEnd > 1 ? raw.slice(1, labelEnd) : raw,
      });
    } else if (raw.startsWith("*") && raw.endsWith("*")) {
      tokens.push({ kind: "italic", value: raw.slice(1, -1) });
    } else {
      tokens.push({ kind: "text", value: raw });
    }

    cursor = start + raw.length;
  }

  if (cursor < line.length) {
    tokens.push({ kind: "text", value: line.slice(cursor) });
  }

  return tokens;
}

/**
 * Lightweight, synchronous, XSS-safe Markdown parser for intro text inside
 * the live preview. Renders links as styled inert text so clicking inside
 * preview never navigates away and never inherits Dashboard dark remaps.
 */
export function parsePreviewMarkdown(
  rawText: string | null | undefined,
): Array<PreviewMarkdownBlock> {
  const text: string = (rawText || "").trim();
  if (!text) {
    return [];
  }

  const lines: Array<string> = text.split(/\r?\n/);
  const blocks: Array<PreviewMarkdownBlock> = [];
  let listItems: Array<Array<PreviewMarkdownInlineToken>> = [];

  const flushList: () => void = (): void => {
    if (listItems.length > 0) {
      blocks.push({ kind: "list", items: listItems });
      listItems = [];
    }
  };

  const headingRegex: RegExp = /^#{1,4}\s+/;
  const listRegex: RegExp = /^[-*+]\s+/;

  for (const rawLine of lines) {
    const line: string = rawLine.trim();
    if (!line) {
      flushList();
      continue;
    }

    if (headingRegex.test(line)) {
      flushList();
      blocks.push({
        kind: "heading",
        tokens: parsePreviewMarkdownInline(line.replace(headingRegex, "")),
      });
      continue;
    }

    if (listRegex.test(line)) {
      listItems.push(parsePreviewMarkdownInline(line.replace(listRegex, "")));
      continue;
    }

    flushList();
    blocks.push({
      kind: "paragraph",
      tokens: parsePreviewMarkdownInline(line),
    });
  }

  flushList();
  return blocks;
}

/**
 * Scoped base stylesheet for the Status Page Live Preview canvas.
 *
 * Uses explicit hex/rgba palette tokens and semantic Status Page class names
 * (`.status-page-shell`, `.status-page-masthead`, `.status-hero-banner`,
 * `.status-page-card`, `.status-page-footer-band`, etc.) instead of named
 * Tailwind color classes so that:
 *   1. Dashboard's `html.dark` `Theme.css` remaps NEVER bleed into a Light
 *      preview or distort a Dark preview.
 *   2. User Custom CSS injected right after this stylesheet naturally wins
 *      with matching selectors like `.status-hero-banner` or `header`.
 *   3. All four curated visual themes (Modern, Bold, Minimal, Compact) match
 *      the real Status Page (`StatusPageNeutral.css` & `StatusPageThemes.css`).
 */
export function getPreviewThemeStyleSheet(data: {
  scopeClass: string;
  darkClass: string;
}): string {
  const s: string = `.${data.scopeClass}`;
  const d: string = `.${data.scopeClass}.${data.darkClass}`;
  const bold: string = `${s}[data-preview-style="${StatusPageVisualTheme.Bold.toLowerCase()}"]`;
  const minimal: string = `${s}[data-preview-style="${StatusPageVisualTheme.Minimal.toLowerCase()}"]`;
  const compact: string = `${s}[data-preview-style="${StatusPageVisualTheme.Compact.toLowerCase()}"]`;

  return `
${s} {
  --sp-canvas: #f8fafc;
  --sp-surface: #ffffff;
  --sp-surface-subtle: #f8fafc;
  --sp-border: rgba(15, 23, 42, 0.08);
  --sp-border-strong: rgba(15, 23, 42, 0.14);
  --sp-divider: rgba(15, 23, 42, 0.07);
  --sp-text: #0f172a;
  --sp-text-secondary: #475569;
  --sp-text-muted: #64748b;
  --sp-brand-bg: #0f172a;
  --sp-brand-fg: #ffffff;
  --sp-subscribe-bg: #0f172a;
  --sp-subscribe-fg: #ffffff;
  --sp-card-shadow: 0 1px 2px rgba(15, 23, 42, 0.04);
  --sp-pill-bg: #f1f5f9;
  --sp-pill-border: rgba(15, 23, 42, 0.1);
  --sp-pill-text: #334155;
  --sp-code-bg: rgba(15, 23, 42, 0.06);
  background-color: var(--sp-canvas);
  color: var(--sp-text);
  color-scheme: light;
}

${d} {
  --sp-canvas: #0f172a;
  --sp-surface: #172033;
  --sp-surface-subtle: #1e293b;
  --sp-border: rgba(148, 163, 184, 0.16);
  --sp-border-strong: rgba(148, 163, 184, 0.28);
  --sp-divider: rgba(148, 163, 184, 0.14);
  --sp-text: #f8fafc;
  --sp-text-secondary: #cbd5e1;
  --sp-text-muted: #94a3b8;
  --sp-brand-bg: #f1f5f9;
  --sp-brand-fg: #0f172a;
  --sp-subscribe-bg: #f8fafc;
  --sp-subscribe-fg: #0f172a;
  --sp-card-shadow: 0 1px 2px rgba(0, 0, 0, 0.25);
  --sp-pill-bg: rgba(30, 41, 59, 0.75);
  --sp-pill-border: rgba(148, 163, 184, 0.2);
  --sp-pill-text: #e2e8f0;
  --sp-code-bg: rgba(148, 163, 184, 0.16);
  background-color: var(--sp-canvas);
  color: var(--sp-text);
  color-scheme: dark;
}

${s} .status-page-shell {
  background-color: var(--sp-canvas);
  color: var(--sp-text);
}

${s} .status-page-masthead {
  background-color: var(--sp-surface);
  border-bottom: 1px solid var(--sp-border);
}

${s} .status-page-brand-mark {
  background-color: var(--sp-brand-bg);
  color: var(--sp-brand-fg);
}

${s} .status-page-brand-title {
  color: var(--sp-text);
}

${s} .status-page-header-link {
  color: var(--sp-text-secondary);
}

${s} .status-page-header-subscribe {
  background-color: var(--sp-subscribe-bg);
  color: var(--sp-subscribe-fg);
}

${s} .status-page-header-mobile-btn {
  background-color: var(--sp-surface);
  border: 1px solid var(--sp-border-strong);
  color: var(--sp-text-secondary);
}

${s} .status-page-logo-plate {
  background-color: rgba(255, 255, 255, 0.96);
  box-shadow: 0 0 0 1px rgba(255, 255, 255, 0.22);
}

${s} .status-page-nav-item {
  color: var(--sp-text-muted);
  border-bottom: 2px solid transparent;
}

${s} .status-page-nav-item[data-active="true"] {
  color: var(--sp-text);
  border-bottom-color: var(--sp-text);
}

${s} .status-page-cover-banner {
  border: 1px solid var(--sp-border);
  box-shadow: var(--sp-card-shadow);
}

${s} .status-page-intro {
  color: var(--sp-text-secondary);
}

${s} .status-page-intro-heading {
  color: var(--sp-text);
}

${s} .status-page-intro-code {
  background-color: var(--sp-code-bg);
  color: var(--sp-text);
}

${s} .status-page-intro-link {
  color: var(--sp-text);
  text-decoration: underline;
  text-underline-offset: 2px;
}

${s} .status-hero-banner {
  background-color: var(--sp-surface);
  border: 1px solid var(--sp-border);
  border-radius: 0.875rem;
  box-shadow: var(--sp-card-shadow);
}

${s} .status-hero-emblem {
  background-color: color-mix(in srgb, var(--ou-hero-accent, #10b981) 14%, transparent);
}

${d} .status-hero-emblem {
  background-color: color-mix(in srgb, var(--ou-hero-accent, #10b981) 24%, transparent);
}

${s} .status-hero-core {
  background-color: var(--ou-hero-accent, #10b981);
  color: #ffffff;
}

${s} .status-hero-title {
  color: var(--sp-text);
}

${s} .status-hero-subtitle {
  color: var(--sp-text-muted);
}

${s} .status-hero-stat {
  border-color: var(--sp-border);
}

${s} .status-hero-stat-label {
  color: var(--sp-text-muted);
}

${s} .status-hero-stat-value {
  color: var(--sp-text);
}

${s} .status-hero-badge {
  background-color: var(--sp-surface);
  border: 1px solid var(--sp-border-strong);
  color: var(--sp-text);
}

${s} .status-page-card {
  background-color: var(--sp-surface);
  border: 1px solid var(--sp-border);
  border-radius: 0.75rem;
  box-shadow: var(--sp-card-shadow);
}

${s} .status-page-card-divider {
  border-color: var(--sp-divider);
}

${s} .status-page-group-header {
  border-bottom: 1px solid var(--sp-divider);
}

${s} .status-page-group-chevron {
  background-color: var(--sp-surface-subtle);
  color: var(--sp-text-muted);
}

${s} .status-page-resource-title {
  color: var(--sp-text);
}

${s} .status-page-resource-desc {
  color: var(--sp-text-muted);
}

${s} .status-page-uptime-axis {
  color: var(--sp-text-muted);
}

${s} .status-page-uptime-axis-line {
  background-color: var(--sp-divider);
}

${s} .status-page-event-badge {
  border: 1px solid color-mix(in srgb, var(--sp-badge-accent, #dc2626) 30%, transparent);
  background-color: color-mix(in srgb, var(--sp-badge-accent, #dc2626) 12%, transparent);
  color: var(--sp-badge-text, #991b1b);
}

${d} .status-page-event-badge {
  border-color: color-mix(in srgb, var(--sp-badge-accent, #dc2626) 42%, transparent);
  background-color: color-mix(in srgb, var(--sp-badge-accent, #dc2626) 22%, transparent);
  color: var(--sp-badge-dark-text, #fecaca);
}

${s} .status-page-sample-note {
  color: var(--sp-text-muted);
}

${s} .status-page-footer-band {
  background-color: transparent;
  border-top: 1px solid var(--sp-border);
}

${s} .status-page-footer-divider {
  border-top: 1px solid var(--sp-divider);
}

${s} .status-page-footer-link {
  color: var(--sp-text-secondary);
}

${s} .status-page-footer-sep {
  background-color: var(--sp-border-strong);
}

${s} .status-page-footer-muted {
  color: var(--sp-text-muted);
}

${s} .status-page-footer-pill {
  background-color: var(--sp-pill-bg);
  border: 1px solid var(--sp-pill-border);
  color: var(--sp-pill-text);
}

/* --- Bold Visual Theme --- */
${bold}:not(.${data.darkClass}) {
  --sp-canvas: #f1f5f9;
}

${bold} .status-hero-banner {
  background-color: color-mix(in srgb, var(--ou-hero-accent, #10b981) 78%, #020617);
  background-image:
    radial-gradient(ellipse 60% 150% at 10% 0%, rgba(255, 255, 255, 0.22) 0%, transparent 65%),
    linear-gradient(135deg,
      color-mix(in srgb, var(--ou-hero-accent, #10b981) 74%, #020617) 0%,
      color-mix(in srgb, var(--ou-hero-accent, #10b981) 86%, #020617) 52%,
      color-mix(in srgb, var(--ou-hero-accent, #10b981) 72%, #0f172a) 100%);
  border-color: color-mix(in srgb, var(--ou-hero-accent, #10b981) 58%, #020617);
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.25), 0 10px 24px -12px color-mix(in srgb, var(--ou-hero-accent, #10b981) 55%, rgba(2, 6, 23, 0.4));
}

${bold} .status-hero-mesh {
  background-image: radial-gradient(rgba(255, 255, 255, 0.45) 1px, transparent 1px);
  background-size: 16px 16px;
  opacity: 0.16;
}

${bold} .status-hero-emblem {
  background-color: rgba(255, 255, 255, 0.16);
  box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.24);
}

${bold} .status-hero-core {
  background-color: rgba(255, 255, 255, 0.24);
  color: #ffffff;
}

${bold} .status-hero-title {
  color: #ffffff;
}

${bold} .status-hero-subtitle,
${bold} .status-hero-stat-label {
  color: rgba(255, 255, 255, 0.86);
}

${bold} .status-hero-stat-value {
  color: #ffffff;
}

${bold} .status-hero-stat,
${bold} .status-hero-badge {
  background-color: rgba(255, 255, 255, 0.14);
  border: 1px solid rgba(255, 255, 255, 0.28);
  color: #ffffff;
}

${bold} .status-hero-stat {
  border-radius: 0.625rem;
  padding: 0.375rem 0.75rem;
}

${bold} .status-hero-stat-dot {
  background-color: #ffffff !important;
}

/* --- Minimal Visual Theme --- */
${minimal}:not(.${data.darkClass}) {
  --sp-canvas: #ffffff;
  --sp-surface: #ffffff;
  --sp-border: #e4e4e7;
  --sp-border-strong: #d4d4d8;
  --sp-divider: #e4e4e7;
  --sp-card-shadow: none;
}

${minimal}.${data.darkClass} {
  --sp-canvas: #09090b;
  --sp-surface: #111113;
  --sp-surface-subtle: #18181b;
  --sp-border: #27272a;
  --sp-border-strong: #3f3f46;
  --sp-divider: #27272a;
  --sp-card-shadow: none;
}

${minimal} .status-hero-banner {
  background-color: transparent;
  border-width: 0 0 1px 0;
  border-radius: 0;
  box-shadow: none;
}

${minimal} .status-page-card {
  border-radius: 0.5rem;
  box-shadow: none;
}

/* --- Compact Visual Theme --- */
${compact} .status-hero-banner {
  border-radius: 0.625rem;
}

${compact} .status-hero-accent-rail {
  height: 2px;
  background-color: var(--ou-hero-accent, #10b981);
}

${compact} .status-page-card {
  border-radius: 0.625rem;
}
`.trim();
}
