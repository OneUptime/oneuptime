import { useContext } from "react";
import {
  QueryClient,
  QueryClientContext,
  useQuery,
  type UseQueryResult,
} from "@tanstack/react-query";
import {
  fetchMonitorOpenIssues,
  fetchMonitorUptimeSummary,
  type MonitorOpenIssueItem,
  type MonitorUptimeSummaryData,
} from "../api/monitors";

/*
 * MonitorDetailScreen tests render without a QueryClientProvider. Using a
 * disabled query against a fallback client when no context client exists keeps
 * hook call order valid while preventing background fetches or open handles.
 */
const FALLBACK_QUERY_CLIENT: QueryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: false,
      gcTime: 0,
    },
  },
});

export function useMonitorUptimeSummary(
  projectId: string,
  monitorId: string,
): UseQueryResult<MonitorUptimeSummaryData | null, Error> {
  const contextClient: QueryClient | undefined = useContext(QueryClientContext);
  const enabled: boolean =
    Boolean(contextClient) && Boolean(projectId) && Boolean(monitorId);

  return useQuery(
    {
      queryKey: ["monitor-uptime-summary", projectId, monitorId],
      queryFn: () => {
        return fetchMonitorUptimeSummary(projectId, monitorId);
      },
      enabled,
      staleTime: 60 * 1000,
    },
    contextClient ?? FALLBACK_QUERY_CLIENT,
  );
}

export function useMonitorOpenIssues(
  projectId: string,
  monitorId: string,
): UseQueryResult<MonitorOpenIssueItem[], Error> {
  const contextClient: QueryClient | undefined = useContext(QueryClientContext);
  const enabled: boolean =
    Boolean(contextClient) && Boolean(projectId) && Boolean(monitorId);

  return useQuery(
    {
      queryKey: ["monitor-open-issues", projectId, monitorId],
      queryFn: () => {
        return fetchMonitorOpenIssues(projectId, monitorId);
      },
      enabled,
      staleTime: 30 * 1000,
    },
    contextClient ?? FALLBACK_QUERY_CLIENT,
  );
}
