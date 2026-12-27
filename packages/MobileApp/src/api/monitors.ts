import type { AxiosError, AxiosResponse } from "axios";
import apiClient from "./client";
import { isRefusedSelect } from "./refusedSelect";
import { postFilteredList, type ListFilter } from "./recordFilters";
import { fetchIncidentStates } from "./incidents";
import { fetchAlertStates } from "./alerts";
import { getUnresolvedStateIds, toStateIdsQuery } from "../utils/resolvedState";
import { toPlainText } from "../utils/text";
import type {
  ColorField,
  ListResponse,
  MonitorItem,
  MonitorStatusItem,
  FeedItem,
} from "./types";
import {
  getDisabledMonitorsQuery,
  getListedMonitorsQuery,
  getMonitorIssuesQuery,
  getMonitorRowStatusSelect,
} from "../utils/monitorHealth";

/*
 * What the Monitors screen and a monitor's own screen read of a monitor: the
 * monitor, and every field the row rule reads (utils/monitorHealth) - the
 * flags that say nothing checks it, whether anything has measured it yet,
 * when it was created and how often it is checked - so the app says of it
 * what the web says: Waiting for data, No results yet, Paused, No Probe
 * Enabled, Probes Disconnected or No Probe Can Check where no check stands
 * behind its status.
 */
function getMonitorSelect(withProjectId: boolean): Record<string, unknown> {
  const rowStatusSelect: Record<string, unknown> = getMonitorRowStatusSelect();

  return {
    _id: true,
    name: true,
    description: true,
    updatedAt: true,
    ...rowStatusSelect,
    currentMonitorStatus: {
      _id: true,
      ...(rowStatusSelect["currentMonitorStatus"] as Record<string, unknown>),
    },
    ...(withProjectId ? { projectId: true } : {}),
  };
}

/*
 * What the app read before Monitor.firstMeasuredAt (#8899), for a server
 * older than it: each monitor then says its status as it always did.
 */
function getLegacyMonitorSelect(
  withProjectId: boolean,
): Record<string, unknown> {
  return {
    _id: true,
    name: true,
    description: true,
    monitorType: true,
    currentMonitorStatus: {
      _id: true,
      name: true,
      color: true,
      isOperationalState: true,
    },
    disableActiveMonitoring: true,
    createdAt: true,
    ...(withProjectId ? { projectId: true } : {}),
  };
}

/*
 * What monitors are read with, the newest server's select first. A server
 * refuses a select that names a column it does not have, as a bad request,
 * and is asked again with the next.
 */
function getMonitorSelects(
  withProjectId: boolean,
): Array<Record<string, unknown>> {
  const select: Record<string, unknown> = getMonitorSelect(withProjectId);

  return [
    { ...select, noProbeCanCheckReason: true },
    select,
    getLegacyMonitorSelect(withProjectId),
  ];
}

// A page of monitors, read as the row rule needs them, or as before.
async function postMonitorList(data: {
  projectId: string;
  url: string;
  getQuery: () => Record<string, unknown>;
  sort: Record<string, unknown>;
  withProjectId: boolean;
}): Promise<AxiosResponse> {
  const post: (select: Record<string, unknown>) => Promise<AxiosResponse> = (
    select: Record<string, unknown>,
  ): Promise<AxiosResponse> => {
    return apiClient.post(
      data.url,
      { query: data.getQuery(), select: select, sort: data.sort },
      { headers: { tenantid: data.projectId } },
    );
  };

  const selects: Array<Record<string, unknown>> = getMonitorSelects(
    data.withProjectId,
  );

  for (const select of selects.slice(0, -1)) {
    try {
      return await post(select);
    } catch (error: unknown) {
      if (!isRefusedSelect(error)) {
        throw error;
      }
    }
  }

  return await post(selects[selects.length - 1]!);
}

/*
 * The Monitors screen's list. Archived monitors are left out, as from every
 * monitor list on the web: the count Home shows for Monitors leaves them out
 * too, and Monitor issues counts none of them, so the screen a count opens
 * lists the monitors it counted (utils/monitorHealth).
 */
export type MonitorHealthFilter = "all" | "issues" | "operational" | "disabled";

function getBaseQueryForHealthFilter(
  healthFilter: MonitorHealthFilter,
): Record<string, unknown> {
  switch (healthFilter) {
    case "issues":
      return getMonitorIssuesQuery();
    case "disabled":
      return getDisabledMonitorsQuery();
    case "operational":
      return {
        ...getListedMonitorsQuery(),
        disableActiveMonitoring: false,
      };
    case "all":
    default:
      return getListedMonitorsQuery();
  }
}

export async function fetchMonitors(
  projectId: string,
  options: {
    skip?: number;
    limit?: number;
    healthFilter?: MonitorHealthFilter;
    // The list's filters, asked of the server (api/recordFilters.ts).
    filter?: ListFilter;
  } = {},
): Promise<ListResponse<MonitorItem>> {
  const { skip = 0, limit = 100, healthFilter = "all", filter } = options;
  const baseQuery: Record<string, unknown> =
    getBaseQueryForHealthFilter(healthFilter);

  const post: (query: Record<string, unknown>) => Promise<AxiosResponse> = (
    query: Record<string, unknown>,
  ): Promise<AxiosResponse> => {
    return postMonitorList({
      projectId: projectId,
      url: `/api/monitor/get-list?skip=${skip}&limit=${limit}`,
      getQuery: (): Record<string, unknown> => {
        return { ...query };
      },
      sort: { createdAt: "DESC" },
      withProjectId: true,
    });
  };

  const response: AxiosResponse = filter
    ? await postFilteredList({
        projectId: projectId,
        list: "monitors",
        filters: filter.filters,
        owners: filter.owners,
        baseQuery: baseQuery,
        post: post,
        limit: limit,
      })
    : await post(baseQuery);
  return response.data;
}

export async function fetchMonitorById(
  projectId: string,
  monitorId: string,
): Promise<MonitorItem | null> {
  const response: AxiosResponse = await postMonitorList({
    projectId: projectId,
    url: "/api/monitor/get-list?skip=0&limit=1",
    getQuery: (): Record<string, unknown> => {
      return { _id: monitorId };
    },
    sort: {},
    withProjectId: false,
  });

  /*
   * `null` for a row that is not there, and never `undefined`.
   *
   * A monitor that was deleted, or that sits in a project this responder
   * cannot see, answers with an empty list from a request that SUCCEEDED, so
   * `data[0]` is `undefined`. React Query v5 refuses to cache `undefined` and
   * rejects the query with a synthetic `<queryHash> data is undefined` error,
   * which would turn "no such monitor" into an apparent request failure.
   * `null` caches happily and reaches MonitorDetailScreen as settled data.
   * `undefined` here is a trap, not a style choice.
   */
  return response.data.data[0] ?? null;
}

export async function fetchMonitorStatuses(
  projectId: string,
): Promise<MonitorStatusItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/monitor-status/get-list?skip=0&limit=20",
    {
      query: {},
      select: {
        _id: true,
        name: true,
        color: true,
        isOperationalState: true,
        isOfflineState: true,
        priority: true,
      },
      sort: { priority: "ASC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data.data;
}

export interface MonitorStatusTimelineItem {
  _id: string;
  createdAt: string;
  startsAt?: string;
  endsAt?: string;
  monitorStatus?: {
    _id: string;
    name: string;
    color: { r: number; g: number; b: number };
  };
  rootCause?: string;
}

export async function fetchMonitorStatusTimeline(
  projectId: string,
  monitorId: string,
): Promise<MonitorStatusTimelineItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/monitor-status-timeline/get-list?skip=0&limit=50",
    {
      query: { monitorId },
      select: {
        _id: true,
        createdAt: true,
        startsAt: true,
        endsAt: true,
        monitorStatus: { _id: true, name: true, color: true },
        rootCause: true,
      },
      sort: { createdAt: "DESC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data.data;
}

export async function fetchMonitorFeed(
  projectId: string,
  monitorId: string,
): Promise<FeedItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/monitor-feed/get-list?skip=0&limit=50",
    {
      query: { monitorId },
      select: {
        _id: true,
        feedInfoInMarkdown: true,
        moreInformationInMarkdown: true,
        displayColor: true,
        postedAt: true,
        createdAt: true,
      },
      sort: { postedAt: "DESC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data.data;
}

export interface ProbeMonitorResponse {
  isOnline?: boolean;
  monitorDestination?: string;
  monitorDestinationPort?: number;
  responseTimeInMs?: number;
  responseCode?: number;
  responseHeaders?: Record<string, string>;
  responseBody?: string | Record<string, unknown>;
  failureCause?: string;
  monitoredAt?: string;
  isTimeout?: boolean;
  hostname?: string;
  // Server monitor fields
  basicInfrastructureMetrics?: {
    cpuMetrics?: { percentUsed?: number; cores?: number };
    memoryMetrics?: {
      totalInGB?: number;
      percentUsed?: number;
      percentFree?: number;
    };
    diskMetrics?: Array<{
      diskPath?: string;
      totalInGB?: number;
      percentUsed?: number;
      percentFree?: number;
    }>;
  };
}

export interface MonitorProbeItem {
  _id: string;
  probeId?: string;
  probe?: { _id: string; name: string };
  lastMonitoringLog?: Record<string, ProbeMonitorResponse>;
}

export async function fetchMonitorProbes(
  projectId: string,
  monitorId: string,
): Promise<MonitorProbeItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/monitor-probe/get-list?skip=0&limit=10",
    {
      query: { monitorId },
      select: {
        _id: true,
        probeId: true,
        probe: { _id: true, name: true },
        lastMonitoringLog: true,
      },
      sort: {},
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data.data;
}

// Every listed monitor: the archived ones are not (utils/monitorHealth).
export async function fetchMonitorCount(
  projectId: string,
): Promise<ListResponse<MonitorItem>> {
  const response: AxiosResponse = await apiClient.post(
    "/api/monitor/get-list?skip=0&limit=1",
    {
      query: getListedMonitorsQuery(),
      select: {
        _id: true,
      },
      sort: {},
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data;
}

// The listed monitors whose monitoring is turned off.
export async function fetchDisabledMonitorCount(
  projectId: string,
): Promise<ListResponse<MonitorItem>> {
  const response: AxiosResponse = await apiClient.post(
    "/api/monitor/get-list?skip=0&limit=1",
    {
      query: getDisabledMonitorsQuery(),
      select: {
        _id: true,
      },
      sort: {},
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data;
}

/*
 * Home's Monitor issues: a status that is not operational, among the monitors
 * that are checked - not archived, monitoring on. A monitor whose monitoring
 * is off holds only the status its last check saw, so it is no issue, as on
 * the web (Common/Utils/Monitor/NotOperationalMonitorQuery).
 */
export async function fetchInoperationalMonitorCount(
  projectId: string,
): Promise<ListResponse<MonitorItem>> {
  const response: AxiosResponse = await apiClient.post(
    "/api/monitor/get-list?skip=0&limit=1",
    {
      query: getMonitorIssuesQuery(),
      select: {
        _id: true,
      },
      sort: {},
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data;
}

/**
 * Pause (`disableActiveMonitoring: true`) or resume (`false`) active checks
 * on a monitor so an on-call responder can silence a flapping check without
 * leaving the mobile app.
 */
export async function setMonitorActiveMonitoringDisabled(
  projectId: string,
  monitorId: string,
  disableActiveMonitoring: boolean,
): Promise<void> {
  await apiClient.put(
    `/api/monitor/${monitorId}`,
    {
      data: {
        disableActiveMonitoring,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}

export interface MonitorUptimeSummaryStatusData {
  id: string;
  name: string;
  color: string;
  isOperationalState: boolean;
  isOfflineState: boolean;
  priority: number | null;
}

export interface UptimeStatusDurationData {
  monitorStatusId: string;
  seconds: number;
}

export interface UptimeDayBucketData {
  bucketStart: string;
  bucketEnd: string;
  daySeconds: number;
  coveredSeconds: number;
  statusDurations: UptimeStatusDurationData[];
  monitoringOffSeconds?: number;
  pausedSeconds?: number;
  pausedBy?: string;
}

export interface MonitorUptimeWindowTotalData {
  key: "24h" | "7d" | "30d" | "90d";
  startDate: string;
  endDate: string;
  windowSeconds: number;
  coveredSeconds: number;
  statusDurations: UptimeStatusDurationData[];
}

export interface MonitorUptimeSummaryData {
  monitorId: string;
  timezone: string;
  generatedAt: string;
  startDate: string;
  endDate: string;
  buckets: UptimeDayBucketData[];
  windows: MonitorUptimeWindowTotalData[];
  isComplete: boolean;
  completeFrom: string | null;
  statuses: MonitorUptimeSummaryStatusData[];
}

function getDeviceTimezone(): string {
  try {
    const tz: string | undefined =
      Intl.DateTimeFormat().resolvedOptions().timeZone;
    return tz && tz.trim().length > 0 ? tz.trim() : "UTC";
  } catch {
    return "UTC";
  }
}

function isValidUptimeSummaryPayload(
  raw: unknown,
): raw is MonitorUptimeSummaryData {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return false;
  }
  const obj: Record<string, unknown> = raw as Record<string, unknown>;
  return (
    typeof obj["monitorId"] === "string" &&
    Array.isArray(obj["buckets"]) &&
    Array.isArray(obj["windows"]) &&
    Array.isArray(obj["statuses"])
  );
}

/**
 * Fetches the 90-day server-aggregated uptime summary for a monitor.
 * Returns `null` gracefully on older self-hosted servers (404/501) or when
 * the responder lacks timeline read permissions (403).
 */
export async function fetchMonitorUptimeSummary(
  projectId: string,
  monitorId: string,
  timezone?: string,
): Promise<MonitorUptimeSummaryData | null> {
  const requestedTz: string = timezone?.trim() || getDeviceTimezone();

  const requestWithTimezone: (tz: string) => Promise<AxiosResponse> = (
    tz: string,
  ): Promise<AxiosResponse> => {
    return apiClient.get(
      `/api/monitor/uptime-summary/${encodeURIComponent(monitorId)}?timezone=${encodeURIComponent(tz)}`,
      { headers: { tenantid: projectId } },
    );
  };

  try {
    const response: AxiosResponse = await requestWithTimezone(requestedTz);
    return isValidUptimeSummaryPayload(response.data) ? response.data : null;
  } catch (err: unknown) {
    const status: number | undefined = (err as AxiosError)?.response?.status;
    // Retry once in UTC when the device reports a newer IANA zone unknown to the server.
    if (status === 400 && requestedTz !== "UTC") {
      try {
        const retryResponse: AxiosResponse = await requestWithTimezone("UTC");
        return isValidUptimeSummaryPayload(retryResponse.data)
          ? retryResponse.data
          : null;
      } catch {
        return null;
      }
    }
    if (status === 403 || status === 404 || status === 501) {
      return null;
    }
    return null;
  }
}

export interface MonitorOpenIssueItem {
  kind: "incident" | "alert";
  _id: string;
  title: string;
  number?: string;
  stateName?: string;
  stateColor?: ColorField | string | null;
  severityName?: string;
  severityColor?: ColorField | string | null;
  createdAt?: string;
}

/**
 * Fetches currently open (unresolved) incidents and alerts linked to a monitor.
 * Uses `Promise.allSettled` so missing permissions or disabled products on one
 * entity never prevent the other from displaying.
 */
export async function fetchMonitorOpenIssues(
  projectId: string,
  monitorId: string,
): Promise<MonitorOpenIssueItem[]> {
  const readOpenIncidents: () => Promise<
    MonitorOpenIssueItem[]
  > = async (): Promise<MonitorOpenIssueItem[]> => {
    const states: Awaited<ReturnType<typeof fetchIncidentStates>> =
      await fetchIncidentStates(projectId);
    const unresolvedIds: string[] = getUnresolvedStateIds(states);
    if (unresolvedIds.length === 0) {
      return [];
    }
    const response: AxiosResponse = await apiClient.post(
      "/api/incident/get-list?skip=0&limit=10",
      {
        query: {
          monitors: { _type: "Includes", value: [monitorId] },
          currentIncidentStateId: toStateIdsQuery(unresolvedIds),
        },
        select: {
          _id: true,
          title: true,
          incidentNumber: true,
          incidentNumberWithPrefix: true,
          createdAt: true,
          currentIncidentState: { _id: true, name: true, color: true },
          incidentSeverity: { _id: true, name: true, color: true },
        },
        sort: { createdAt: "DESC" },
      },
      { headers: { tenantid: projectId } },
    );

    const rows: unknown = response.data?.data;
    if (!Array.isArray(rows)) {
      return [];
    }

    const items: MonitorOpenIssueItem[] = [];
    for (const raw of rows) {
      if (!raw || typeof raw !== "object") {
        continue;
      }
      const row: Record<string, unknown> = raw as Record<string, unknown>;
      const id: string = toPlainText(row["_id"]);
      if (!id) {
        continue;
      }
      const state: Record<string, unknown> | null =
        row["currentIncidentState"] &&
        typeof row["currentIncidentState"] === "object"
          ? (row["currentIncidentState"] as Record<string, unknown>)
          : null;
      const severity: Record<string, unknown> | null =
        row["incidentSeverity"] && typeof row["incidentSeverity"] === "object"
          ? (row["incidentSeverity"] as Record<string, unknown>)
          : null;
      const prefixed: string = toPlainText(
        row["incidentNumberWithPrefix"],
      ).trim();
      const rawNum: unknown = row["incidentNumber"];
      items.push({
        kind: "incident",
        _id: id,
        title: toPlainText(row["title"]).trim() || "Untitled incident",
        number:
          prefixed ||
          (typeof rawNum === "number" || typeof rawNum === "string"
            ? `#${rawNum}`
            : undefined),
        stateName: toPlainText(state?.["name"]).trim() || undefined,
        stateColor: (state?.["color"] as ColorField | string | null) ?? null,
        severityName: toPlainText(severity?.["name"]).trim() || undefined,
        severityColor:
          (severity?.["color"] as ColorField | string | null) ?? null,
        createdAt: toPlainText(row["createdAt"]).trim() || undefined,
      });
    }
    return items;
  };

  const readOpenAlerts: () => Promise<
    MonitorOpenIssueItem[]
  > = async (): Promise<MonitorOpenIssueItem[]> => {
    const states: Awaited<ReturnType<typeof fetchAlertStates>> =
      await fetchAlertStates(projectId);
    const unresolvedIds: string[] = getUnresolvedStateIds(states);
    if (unresolvedIds.length === 0) {
      return [];
    }
    const response: AxiosResponse = await apiClient.post(
      "/api/alert/get-list?skip=0&limit=10",
      {
        query: {
          monitorId,
          currentAlertStateId: toStateIdsQuery(unresolvedIds),
        },
        select: {
          _id: true,
          title: true,
          alertNumber: true,
          alertNumberWithPrefix: true,
          createdAt: true,
          currentAlertState: { _id: true, name: true, color: true },
          alertSeverity: { _id: true, name: true, color: true },
        },
        sort: { createdAt: "DESC" },
      },
      { headers: { tenantid: projectId } },
    );

    const rows: unknown = response.data?.data;
    if (!Array.isArray(rows)) {
      return [];
    }

    const items: MonitorOpenIssueItem[] = [];
    for (const raw of rows) {
      if (!raw || typeof raw !== "object") {
        continue;
      }
      const row: Record<string, unknown> = raw as Record<string, unknown>;
      const id: string = toPlainText(row["_id"]);
      if (!id) {
        continue;
      }
      const state: Record<string, unknown> | null =
        row["currentAlertState"] && typeof row["currentAlertState"] === "object"
          ? (row["currentAlertState"] as Record<string, unknown>)
          : null;
      const severity: Record<string, unknown> | null =
        row["alertSeverity"] && typeof row["alertSeverity"] === "object"
          ? (row["alertSeverity"] as Record<string, unknown>)
          : null;
      const prefixed: string = toPlainText(row["alertNumberWithPrefix"]).trim();
      const rawNum: unknown = row["alertNumber"];
      items.push({
        kind: "alert",
        _id: id,
        title: toPlainText(row["title"]).trim() || "Untitled alert",
        number:
          prefixed ||
          (typeof rawNum === "number" || typeof rawNum === "string"
            ? `#${rawNum}`
            : undefined),
        stateName: toPlainText(state?.["name"]).trim() || undefined,
        stateColor: (state?.["color"] as ColorField | string | null) ?? null,
        severityName: toPlainText(severity?.["name"]).trim() || undefined,
        severityColor:
          (severity?.["color"] as ColorField | string | null) ?? null,
        createdAt: toPlainText(row["createdAt"]).trim() || undefined,
      });
    }
    return items;
  };

  const [incidentsRes, alertsRes] = await Promise.allSettled([
    readOpenIncidents(),
    readOpenAlerts(),
  ]);

  const combined: MonitorOpenIssueItem[] = [
    ...(incidentsRes.status === "fulfilled" ? incidentsRes.value : []),
    ...(alertsRes.status === "fulfilled" ? alertsRes.value : []),
  ];

  // Incidents first, then alerts, newest first within each.
  return combined.sort((a: MonitorOpenIssueItem, b: MonitorOpenIssueItem) => {
    if (a.kind !== b.kind) {
      return a.kind === "incident" ? -1 : 1;
    }
    const timeA: number = a.createdAt ? new Date(a.createdAt).getTime() : 0;
    const timeB: number = b.createdAt ? new Date(b.createdAt).getTime() : 0;
    return timeB - timeA;
  });
}
