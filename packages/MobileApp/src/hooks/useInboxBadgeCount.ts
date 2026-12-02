import { useContext, useEffect, useState } from "react";
import {
  QueryClientContext,
  QueryObserver,
  type QueryClient,
} from "@tanstack/react-query";
import { fetchIncidents } from "../api/incidents";
import { fetchAlerts } from "../api/alerts";
import type { AlertItem, IncidentItem, ListResponse } from "../api/types";
import { useSelectedProjectId } from "./useProject";
import {
  useProductsOffOnServer,
  type ProductsOffOnServer,
} from "./useProductsOffOnServer";
import { AppProduct } from "../api/serverProducts";

/**
 * Live unresolved incident + alert count for the Inbox tab bar badge.
 *
 * Uses `QueryObserver` against the same `["incidents", "unresolved-count", projectId]`
 * and `["alerts", "unresolved-count", projectId]` keys as Home's `useAllProjectCounts`
 * so requests are deduplicated and updates reflect immediately after an acknowledge,
 * resolve, or new incident declaration.
 *
 * Returns `0` safely when rendered outside a `QueryClientProvider` or `ProjectProvider`
 * (for example, in isolated navigator unit tests).
 */
export function useInboxBadgeCount(): number {
  const queryClient: QueryClient | undefined = useContext(QueryClientContext);
  const projectId: string | null = useSelectedProjectId();
  const productsOff: ProductsOffOnServer = useProductsOffOnServer();
  const includeIncidents: boolean = !productsOff.isOff(AppProduct.Incidents);
  const includeAlerts: boolean = !productsOff.isOff(AppProduct.Alerts);

  const [incidentCount, setIncidentCount] = useState<number>(0);
  const [alertCount, setAlertCount] = useState<number>(0);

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
      queryFn: (): Promise<ListResponse<IncidentItem>> => {
        return fetchIncidents(projectId, {
          skip: 0,
          limit: 1,
          unresolvedOnly: true,
        });
      },
      staleTime: 30_000,
    });

    setIncidentCount(observer.getCurrentResult().data?.count ?? 0);

    const unsubscribe: () => void = observer.subscribe(
      (result: { data?: ListResponse<IncidentItem> }): void => {
        setIncidentCount(result.data?.count ?? 0);
      },
    );

    return (): void => {
      unsubscribe();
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
      queryFn: (): Promise<ListResponse<AlertItem>> => {
        return fetchAlerts(projectId, {
          skip: 0,
          limit: 1,
          unresolvedOnly: true,
        });
      },
      staleTime: 30_000,
    });

    setAlertCount(observer.getCurrentResult().data?.count ?? 0);

    const unsubscribe: () => void = observer.subscribe(
      (result: { data?: ListResponse<AlertItem> }): void => {
        setAlertCount(result.data?.count ?? 0);
      },
    );

    return (): void => {
      unsubscribe();
    };
  }, [queryClient, projectId, includeAlerts]);

  return incidentCount + alertCount;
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
