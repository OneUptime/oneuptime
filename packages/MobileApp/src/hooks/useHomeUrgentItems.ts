import { useCallback, useMemo } from "react";
import { useQuery, type UseQueryResult } from "@tanstack/react-query";
import { useActiveProject } from "./useProject";
import { fetchIncidents, fetchIncidentStates } from "../api/incidents";
import { fetchAlerts, fetchAlertStates } from "../api/alerts";
import type {
  AlertItem,
  AlertState,
  IncidentItem,
  IncidentState,
  ListResponse,
  ProjectItem,
} from "../api/types";
import { getResolvedStateIds, toStateIdKey } from "../utils/resolvedState";
import { isAcknowledgedById } from "../utils/acknowledgedState";
import { rgbToHex } from "../utils/color";

const FETCH_LIMIT: number = 100;
const DEFAULT_MAX_ITEMS: number = 3;

export interface HomeUrgentItem {
  kind: "incident" | "alert";
  id: string;
  projectId: string;
  number?: string;
  title: string;
  stateName: string;
  stateColor: string;
  isAcknowledged: boolean;
  severityName?: string;
  severityColor?: string;
  createdAt?: string;
}

export interface UseHomeUrgentItemsOptions {
  showIncidents: boolean;
  showAlerts: boolean;
  hasActiveIncidents: boolean;
  hasActiveAlerts: boolean;
  maxItems?: number;
}

export interface UseHomeUrgentItemsResult {
  items: HomeUrgentItem[];
  isLoading: boolean;
  refetch: () => Promise<void>;
}

function getSeverityRank(name: string | undefined): number {
  if (!name) {
    return 5;
  }
  const lower: string = name.trim().toLowerCase();
  if (
    lower.includes("critical") ||
    lower.includes("sev 0") ||
    lower.includes("sev0") ||
    lower.includes("p0") ||
    lower.includes("urgent")
  ) {
    return 0;
  }
  if (
    lower.includes("major") ||
    lower.includes("high") ||
    lower.includes("sev 1") ||
    lower.includes("sev1") ||
    lower.includes("p1")
  ) {
    return 1;
  }
  if (
    lower.includes("warning") ||
    lower.includes("medium") ||
    lower.includes("sev 2") ||
    lower.includes("sev2") ||
    lower.includes("p2")
  ) {
    return 2;
  }
  if (
    lower.includes("minor") ||
    lower.includes("low") ||
    lower.includes("sev 3") ||
    lower.includes("sev3") ||
    lower.includes("p3")
  ) {
    return 3;
  }
  if (lower.includes("info")) {
    return 4;
  }
  return 5;
}

function parseTimestampMs(dateString: string | undefined): number {
  if (!dateString) {
    return 0;
  }
  const parsed: number = Date.parse(dateString);
  return Number.isFinite(parsed) ? parsed : 0;
}

export function selectUrgentItems(input: {
  projectId: string;
  incidents: IncidentItem[];
  incidentStates: IncidentState[];
  alerts: AlertItem[];
  alertStates: AlertState[];
  maxItems?: number;
}): HomeUrgentItem[] {
  const {
    projectId,
    incidents,
    incidentStates,
    alerts,
    alertStates,
    maxItems = DEFAULT_MAX_ITEMS,
  } = input;

  const resolvedIncidentIds: Set<string> = new Set(
    getResolvedStateIds(incidentStates).map(toStateIdKey),
  );
  const resolvedAlertIds: Set<string> = new Set(
    getResolvedStateIds(alertStates).map(toStateIdKey),
  );

  interface UrgentCandidate {
    item: HomeUrgentItem;
    severityRank: number;
    createdMs: number;
  }

  const candidates: Array<UrgentCandidate> = [];

  for (const incident of incidents) {
    if (incident.projectId && incident.projectId !== projectId) {
      continue;
    }
    const stateId: string | undefined = incident.currentIncidentState?._id;
    if (stateId && resolvedIncidentIds.has(toStateIdKey(stateId))) {
      continue;
    }
    const acked: boolean = isAcknowledgedById(incidentStates, stateId);
    const number: string | undefined =
      incident.incidentNumberWithPrefix ||
      (incident.incidentNumber ? `#${incident.incidentNumber}` : undefined);
    const createdAt: string | undefined =
      incident.declaredAt || incident.createdAt;
    candidates.push({
      item: {
        kind: "incident",
        id: incident._id,
        projectId,
        number,
        title: incident.title,
        stateName: incident.currentIncidentState?.name || "Active",
        stateColor: rgbToHex(incident.currentIncidentState?.color),
        isAcknowledged: acked,
        severityName: incident.incidentSeverity?.name,
        severityColor: incident.incidentSeverity?.color
          ? rgbToHex(incident.incidentSeverity.color)
          : undefined,
        createdAt,
      },
      severityRank: getSeverityRank(incident.incidentSeverity?.name),
      createdMs: parseTimestampMs(createdAt),
    });
  }

  for (const alert of alerts) {
    if (alert.projectId && alert.projectId !== projectId) {
      continue;
    }
    const stateId: string | undefined = alert.currentAlertState?._id;
    if (stateId && resolvedAlertIds.has(toStateIdKey(stateId))) {
      continue;
    }
    const acked: boolean = isAcknowledgedById(alertStates, stateId);
    const number: string | undefined =
      alert.alertNumberWithPrefix ||
      (alert.alertNumber ? `#${alert.alertNumber}` : undefined);
    candidates.push({
      item: {
        kind: "alert",
        id: alert._id,
        projectId,
        number,
        title: alert.title,
        stateName: alert.currentAlertState?.name || "Active",
        stateColor: rgbToHex(alert.currentAlertState?.color),
        isAcknowledged: acked,
        severityName: alert.alertSeverity?.name,
        severityColor: alert.alertSeverity?.color
          ? rgbToHex(alert.alertSeverity.color)
          : undefined,
        createdAt: alert.createdAt,
      },
      severityRank: getSeverityRank(alert.alertSeverity?.name),
      createdMs: parseTimestampMs(alert.createdAt),
    });
  }

  candidates.sort((a: UrgentCandidate, b: UrgentCandidate) => {
    if (a.item.isAcknowledged !== b.item.isAcknowledged) {
      return a.item.isAcknowledged ? 1 : -1;
    }
    if (a.item.kind !== b.item.kind) {
      return a.item.kind === "incident" ? -1 : 1;
    }
    if (a.severityRank !== b.severityRank) {
      return a.severityRank - b.severityRank;
    }
    return b.createdMs - a.createdMs;
  });

  return candidates.slice(0, maxItems).map((entry: UrgentCandidate) => {
    return entry.item;
  });
}

/**
 * Surfaces up to a handful of the highest-priority active incidents and alerts
 * on Home so an on-call responder can jump straight into what needs action
 * without navigating through extra tabs first. Reuses the Inbox query keys and
 * only fetches when Home knows active incidents or alerts exist.
 */
export function useHomeUrgentItems({
  showIncidents,
  showAlerts,
  hasActiveIncidents,
  hasActiveAlerts,
  maxItems = DEFAULT_MAX_ITEMS,
}: UseHomeUrgentItemsOptions): UseHomeUrgentItemsResult {
  const { projectList, isLoadingProjects } = useActiveProject();
  const project: ProjectItem | undefined = projectList[0];
  const projectId: string | undefined = project?._id;

  const incidentsEnabled: boolean =
    Boolean(projectId) &&
    !isLoadingProjects &&
    showIncidents &&
    hasActiveIncidents;
  const alertsEnabled: boolean =
    Boolean(projectId) && !isLoadingProjects && showAlerts && hasActiveAlerts;

  const incidentsQuery: UseQueryResult<
    ListResponse<IncidentItem>,
    Error
  > = useQuery({
    queryKey: ["incidents", projectId],
    queryFn: () => {
      return fetchIncidents(projectId!, { skip: 0, limit: FETCH_LIMIT });
    },
    enabled: incidentsEnabled,
  });

  const incidentStatesQuery: UseQueryResult<IncidentState[], Error> = useQuery({
    queryKey: ["incident-states", projectId],
    queryFn: () => {
      return fetchIncidentStates(projectId!);
    },
    enabled: incidentsEnabled,
  });

  const alertsQuery: UseQueryResult<ListResponse<AlertItem>, Error> = useQuery({
    queryKey: ["alerts", projectId],
    queryFn: () => {
      return fetchAlerts(projectId!, { skip: 0, limit: FETCH_LIMIT });
    },
    enabled: alertsEnabled,
  });

  const alertStatesQuery: UseQueryResult<AlertState[], Error> = useQuery({
    queryKey: ["alert-states", projectId],
    queryFn: () => {
      return fetchAlertStates(projectId!);
    },
    enabled: alertsEnabled,
  });

  const items: HomeUrgentItem[] = useMemo(() => {
    if (!projectId) {
      return [];
    }
    const incidents: IncidentItem[] =
      incidentsEnabled &&
      Array.isArray(incidentsQuery.data?.data) &&
      Array.isArray(incidentStatesQuery.data)
        ? incidentsQuery.data.data
        : [];
    const alerts: AlertItem[] =
      alertsEnabled &&
      Array.isArray(alertsQuery.data?.data) &&
      Array.isArray(alertStatesQuery.data)
        ? alertsQuery.data.data
        : [];

    return selectUrgentItems({
      projectId,
      incidents,
      incidentStates: incidentStatesQuery.data ?? [],
      alerts,
      alertStates: alertStatesQuery.data ?? [],
      maxItems,
    });
  }, [
    projectId,
    incidentsEnabled,
    alertsEnabled,
    incidentsQuery.data,
    incidentStatesQuery.data,
    alertsQuery.data,
    alertStatesQuery.data,
    maxItems,
  ]);

  const isLoading: boolean =
    (incidentsEnabled &&
      (incidentsQuery.isLoading || incidentStatesQuery.isLoading)) ||
    (alertsEnabled && (alertsQuery.isLoading || alertStatesQuery.isLoading));

  const refetch: () => Promise<void> = useCallback(async (): Promise<void> => {
    const tasks: Array<Promise<unknown>> = [];
    if (incidentsEnabled) {
      tasks.push(incidentsQuery.refetch());
    }
    if (alertsEnabled) {
      tasks.push(alertsQuery.refetch());
    }
    await Promise.allSettled(tasks);
  }, [incidentsEnabled, alertsEnabled, incidentsQuery, alertsQuery]);

  return {
    items,
    isLoading,
    refetch,
  };
}
