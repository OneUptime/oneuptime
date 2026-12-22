import { useContext, useEffect, useState } from "react";
import {
  QueryClientContext,
  QueryObserver,
  type Query,
  type QueryClient,
} from "@tanstack/react-query";
import { fetchIncidents, fetchIncidentStates } from "../api/incidents";
import { fetchAlerts, fetchAlertStates } from "../api/alerts";
import type {
  AlertItem,
  AlertState,
  IncidentItem,
  IncidentState,
  ListResponse,
} from "../api/types";
import { useSelectedProjectId } from "./useProject";
import {
  useProductsOffOnServer,
  type ProductsOffOnServer,
} from "./useProductsOffOnServer";
import { AppProduct } from "../api/serverProducts";

export interface InboxCategoryCounts {
  incidents: number;
  alerts: number;
  security: number;
}

/*
 * How the badge's two counts stay current. A new incident or alert that
 * pages this phone arrives as a push, and the push refreshes them at once
 * (notifications/pushRefresh). Asking the server on a timer is the safety
 * net for what no push says - someone else resolving one, an incident that
 * paged nobody here - so it asks once every two minutes: two requests, one
 * a minute.
 *
 * Which incidents and alerts are open is by the project's states
 * (utils/resolvedState), which the counts read from react-query's cache:
 * asked again once they are ten minutes old, rather than with every count.
 * The timer asked eight times a minute before - each count and the states
 * it was counted by, every 30 seconds.
 *
 * Only while the app is on the screen and the phone has a network
 * (api/queryManagers): the timer asks nothing in the background, and nothing
 * offline. Coming back to the app, or the network coming back, catches the
 * badge up when its counts are more than half a minute old.
 */
export const BADGE_POLL_INTERVAL_MS: number = 2 * 60 * 1000;
export const BADGE_STALE_AFTER_MS: number = 30 * 1000;
export const BADGE_STATES_STALE_AFTER_MS: number = 10 * 60 * 1000;

const BADGE_QUERY_OPTIONS: {
  staleTime: number;
  refetchInterval: number;
  refetchOnWindowFocus: boolean;
  refetchOnReconnect: boolean;
  networkMode: "online";
} = {
  staleTime: BADGE_STALE_AFTER_MS,
  refetchInterval: BADGE_POLL_INTERVAL_MS,
  refetchOnWindowFocus: true,
  refetchOnReconnect: true,
  networkMode: "online",
};

function readOpenSecurityCountFromCache(
  queryClient: QueryClient,
  projectId: string,
): number {
  const matches: Array<Query> = queryClient.getQueryCache().findAll({
    queryKey: ["security-cases-open-count", projectId],
  });
  for (const query of matches) {
    const data: unknown = query.state.data;
    if (typeof data === "number" && Number.isFinite(data) && data > 0) {
      return data;
    }
  }
  return 0;
}

/**
 * Live unresolved counts per Inbox category (incidents, alerts, and open
 * security cases when Security Events is active).
 *
 * Uses `QueryObserver` against the same `["incidents", "unresolved-count", projectId]`
 * and `["alerts", "unresolved-count", projectId]` keys as Home's `useAllProjectCounts`
 * so requests are deduplicated and updates reflect immediately after an acknowledge,
 * resolve, or new incident declaration. Security case counts are read passively from
 * React Query's cache so non-security users never trigger unauthorized requests.
 *
 * Returns zeroes safely when rendered outside a `QueryClientProvider` or `ProjectProvider`.
 */
export function useInboxCategoryCounts(): InboxCategoryCounts {
  const queryClient: QueryClient | undefined = useContext(QueryClientContext);
  const projectId: string | null = useSelectedProjectId();
  const productsOff: ProductsOffOnServer = useProductsOffOnServer();
  const includeIncidents: boolean = !productsOff.isOff(AppProduct.Incidents);
  const includeAlerts: boolean = !productsOff.isOff(AppProduct.Alerts);
  const includeSecurity: boolean = !productsOff.isOff(
    AppProduct.SecurityEvents,
  );

  const [incidentCount, setIncidentCount] = useState<number>(0);
  const [alertCount, setAlertCount] = useState<number>(0);
  const [securityCount, setSecurityCount] = useState<number>(0);

  useEffect((): (() => void) | void => {
    if (!queryClient || !projectId || !includeIncidents) {
      setIncidentCount(0);
      return;
    }

    const observer: QueryObserver<
      ListResponse<IncidentItem>,
      Error
    > = new QueryObserver<ListResponse<IncidentItem>, Error>(queryClient, {
      queryKey: ["incidents", "unresolved-count", projectId],
      queryFn: async (): Promise<ListResponse<IncidentItem>> => {
        const states: IncidentState[] = await queryClient.fetchQuery({
          queryKey: ["incident-states", projectId],
          queryFn: (): Promise<IncidentState[]> => {
            return fetchIncidentStates(projectId);
          },
          staleTime: BADGE_STATES_STALE_AFTER_MS,
        });

        return fetchIncidents(projectId, {
          skip: 0,
          limit: 1,
          unresolvedOnly: true,
          states: states,
        });
      },
      ...BADGE_QUERY_OPTIONS,
    });

    setIncidentCount(observer.getCurrentResult().data?.count ?? 0);

    const unsubscribe: () => void = observer.subscribe(
      (result: { data?: ListResponse<IncidentItem> }): void => {
        setIncidentCount(result.data?.count ?? 0);
      },
    );

    return (): void => {
      unsubscribe();
      observer.destroy();
    };
  }, [queryClient, projectId, includeIncidents]);

  useEffect((): (() => void) | void => {
    if (!queryClient || !projectId || !includeAlerts) {
      setAlertCount(0);
      return;
    }

    const observer: QueryObserver<
      ListResponse<AlertItem>,
      Error
    > = new QueryObserver<ListResponse<AlertItem>, Error>(queryClient, {
      queryKey: ["alerts", "unresolved-count", projectId],
      queryFn: async (): Promise<ListResponse<AlertItem>> => {
        const states: AlertState[] = await queryClient.fetchQuery({
          queryKey: ["alert-states", projectId],
          queryFn: (): Promise<AlertState[]> => {
            return fetchAlertStates(projectId);
          },
          staleTime: BADGE_STATES_STALE_AFTER_MS,
        });

        return fetchAlerts(projectId, {
          skip: 0,
          limit: 1,
          unresolvedOnly: true,
          states: states,
        });
      },
      ...BADGE_QUERY_OPTIONS,
    });

    setAlertCount(observer.getCurrentResult().data?.count ?? 0);

    const unsubscribe: () => void = observer.subscribe(
      (result: { data?: ListResponse<AlertItem> }): void => {
        setAlertCount(result.data?.count ?? 0);
      },
    );

    return (): void => {
      unsubscribe();
      observer.destroy();
    };
  }, [queryClient, projectId, includeAlerts]);

  useEffect((): (() => void) | void => {
    if (!queryClient || !projectId || !includeSecurity) {
      setSecurityCount(0);
      return;
    }

    const syncFromCache: () => void = (): void => {
      setSecurityCount(readOpenSecurityCountFromCache(queryClient, projectId));
    };

    syncFromCache();

    const unsubscribe: () => void = queryClient
      .getQueryCache()
      .subscribe((): void => {
        syncFromCache();
      });

    return (): void => {
      unsubscribe();
    };
  }, [queryClient, projectId, includeSecurity]);

  return {
    incidents: incidentCount,
    alerts: alertCount,
    security: securityCount,
  };
}

/**
 * Live unresolved incident + alert + open security case count for the Inbox
 * tab bar badge.
 */
export function useInboxBadgeCount(): number {
  const counts: InboxCategoryCounts = useInboxCategoryCounts();
  return counts.incidents + counts.alerts + counts.security;
}

export function formatInboxBadge(count: number): string | number | undefined {
  if (count <= 0) {
    return undefined;
  }
  if (count > 99) {
    return "99+";
  }
  return count;
}
