import { useCallback, useContext, useMemo } from "react";
import {
  QueryClient,
  QueryClientContext,
  useQueries,
  useQuery,
  type UseQueryResult,
} from "@tanstack/react-query";
import { useActiveProject, useSelectedProjectId } from "./useProject";
import { useProductsOffOnServer } from "./useProductsOffOnServer";
import { AppProduct } from "../api/serverProducts";
import {
  fetchActiveScheduledMaintenanceSummary,
  fetchScheduledMaintenanceById,
  fetchScheduledMaintenanceFeed,
  fetchScheduledMaintenanceInternalNotes,
  fetchScheduledMaintenancePublicNotes,
  fetchScheduledMaintenances,
  fetchScheduledMaintenanceStates,
  isMaintenanceUnavailableError,
  type ProjectScheduledMaintenanceItem,
  type ScheduledMaintenanceItem,
  type ScheduledMaintenanceStateItem,
  type ScheduledMaintenanceSummary,
} from "../api/scheduledMaintenance";
import type { FeedItem, NoteItem, ProjectItem } from "../api/types";

/*
 * HomeScreen and MonitorsScreen tests render without a QueryClientProvider.
 * Using a disabled query against a fallback client when no context client
 * exists keeps hook call order valid without firing live network requests.
 */
const FALLBACK_QUERY_CLIENT: QueryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: false,
      gcTime: 0,
    },
  },
});

function retryUnlessUnavailable(failureCount: number, error: Error): boolean {
  return !isMaintenanceUnavailableError(error) && failureCount < 1;
}

export interface UseScheduledMaintenanceSummaryResult {
  ongoingCount: number;
  upcomingCount: number;
  totalActiveCount: number;
  isAvailable: boolean;
  isLoading: boolean;
  isError: boolean;
  refetch: () => Promise<void>;
}

/**
 * Summarizes ongoing and upcoming maintenance across the selected project
 * (or every project when viewing All Projects). Hidden when Scheduled
 * Maintenance is switched off on the server or inaccessible to the user.
 */
export function useScheduledMaintenanceSummary(): UseScheduledMaintenanceSummaryResult {
  const contextClient: QueryClient | undefined = useContext(QueryClientContext);
  const projectId: string | null = useSelectedProjectId();
  const isSwitchedOff: boolean = useProductsOffOnServer().isOff(
    AppProduct.ScheduledMaintenance,
  );

  const enabled: boolean =
    Boolean(contextClient) && Boolean(projectId) && !isSwitchedOff;

  const query: UseQueryResult<ScheduledMaintenanceSummary, Error> = useQuery(
    {
      queryKey: ["scheduled-maintenance-summary", projectId],
      queryFn: () => {
        return fetchActiveScheduledMaintenanceSummary(projectId as string);
      },
      enabled,
      staleTime: 60 * 1000,
      retry: retryUnlessUnavailable,
    },
    contextClient ?? FALLBACK_QUERY_CLIENT,
  );

  const refetch: () => Promise<void> = useCallback(async (): Promise<void> => {
    if (!enabled) {
      return;
    }
    await query.refetch();
  }, [enabled, query]);

  return useMemo((): UseScheduledMaintenanceSummaryResult => {
    if (!enabled) {
      return {
        ongoingCount: 0,
        upcomingCount: 0,
        totalActiveCount: 0,
        isAvailable: false,
        isLoading: false,
        isError: false,
        refetch,
      };
    }

    const available: boolean = Boolean(query.data?.available);
    const ongoingCount: number = available ? query.data?.ongoingCount ?? 0 : 0;
    const upcomingCount: number = available
      ? query.data?.upcomingCount ?? 0
      : 0;

    return {
      ongoingCount,
      upcomingCount,
      totalActiveCount: ongoingCount + upcomingCount,
      isAvailable: available,
      isLoading: query.isLoading,
      isError: query.isError && !available,
      refetch,
    };
  }, [enabled, query.data, query.isLoading, query.isError, refetch]);
}

interface ProjectMaintenanceBundle {
  projectId: string;
  projectName: string;
  items: ScheduledMaintenanceItem[];
  states: ScheduledMaintenanceStateItem[];
  denied: boolean;
}

export interface UseAllProjectScheduledMaintenancesResult {
  items: ProjectScheduledMaintenanceItem[];
  statesByProject: Record<string, ScheduledMaintenanceStateItem[]>;
  isLoading: boolean;
  isError: boolean;
  isDenied: boolean;
  error: Error | null;
  refetch: () => Promise<void>;
}

export function useAllProjectScheduledMaintenances(): UseAllProjectScheduledMaintenancesResult {
  const contextClient: QueryClient | undefined = useContext(QueryClientContext);
  const { activeProject, isLoadingProjects } = useActiveProject();
  const isSwitchedOff: boolean = useProductsOffOnServer().isOff(
    AppProduct.ScheduledMaintenance,
  );

  const targetProjects: ProjectItem[] = useMemo((): ProjectItem[] => {
    return activeProject ? [activeProject] : [];
  }, [activeProject]);

  const enabled: boolean =
    Boolean(contextClient) &&
    !isLoadingProjects &&
    !isSwitchedOff &&
    targetProjects.length > 0;

  const queries: Array<UseQueryResult<ProjectMaintenanceBundle, Error>> =
    useQueries(
      {
        queries: enabled
          ? targetProjects.map((project: ProjectItem) => {
              return {
                queryKey: ["scheduled-maintenances", project._id],
                queryFn: async (): Promise<ProjectMaintenanceBundle> => {
                  try {
                    const [list, states]: [
                      { data: ScheduledMaintenanceItem[] },
                      ScheduledMaintenanceStateItem[],
                    ] = await Promise.all([
                      fetchScheduledMaintenances(project._id, {
                        skip: 0,
                        limit: 100,
                      }),
                      fetchScheduledMaintenanceStates(project._id),
                    ]);
                    return {
                      projectId: project._id,
                      projectName: project.name,
                      items: list.data,
                      states,
                      denied: false,
                    };
                  } catch (err: unknown) {
                    if (isMaintenanceUnavailableError(err)) {
                      return {
                        projectId: project._id,
                        projectName: project.name,
                        items: [],
                        states: [],
                        denied: true,
                      };
                    }
                    throw err;
                  }
                },
                staleTime: 30 * 1000,
                retry: retryUnlessUnavailable,
              };
            })
          : [],
      },
      contextClient ?? FALLBACK_QUERY_CLIENT,
    );

  const refetch: () => Promise<void> = useCallback(async (): Promise<void> => {
    if (!enabled) {
      return;
    }
    await Promise.all(
      queries.map((q: UseQueryResult<ProjectMaintenanceBundle, Error>) => {
        return q.refetch();
      }),
    );
  }, [enabled, queries]);

  return useMemo((): UseAllProjectScheduledMaintenancesResult => {
    if (!enabled) {
      return {
        items: [],
        statesByProject: {},
        isLoading: isLoadingProjects,
        isError: false,
        isDenied: false,
        error: null,
        refetch,
      };
    }

    const items: ProjectScheduledMaintenanceItem[] = [];
    const statesByProject: Record<string, ScheduledMaintenanceStateItem[]> = {};
    let anyLoading: boolean = false;
    let firstError: Error | null = null;
    let allErrored: boolean = queries.length > 0;
    let allDenied: boolean = queries.length > 0;

    for (const q of queries) {
      if (q.isLoading) {
        anyLoading = true;
        allDenied = false;
      }
      if (q.isError) {
        if (!firstError && q.error) {
          firstError = q.error;
        }
        allDenied = false;
      } else {
        allErrored = false;
      }
      if (q.data) {
        if (!q.data.denied) {
          allDenied = false;
          statesByProject[q.data.projectId] = q.data.states;
          for (const item of q.data.items) {
            items.push({
              item,
              projectId: q.data.projectId,
              projectName: q.data.projectName,
            });
          }
        }
      }
    }

    return {
      items,
      statesByProject,
      isLoading: anyLoading && items.length === 0,
      isError: allErrored && items.length === 0,
      isDenied: allDenied && !anyLoading && !allErrored,
      error: firstError,
      refetch,
    };
  }, [enabled, isLoadingProjects, queries, refetch]);
}

export function useScheduledMaintenanceDetail(
  projectId: string,
  maintenanceId: string,
): UseQueryResult<ScheduledMaintenanceItem | null, Error> {
  const contextClient: QueryClient | undefined = useContext(QueryClientContext);
  const enabled: boolean =
    Boolean(contextClient) && Boolean(projectId) && Boolean(maintenanceId);

  return useQuery(
    {
      queryKey: ["scheduled-maintenance", projectId, maintenanceId],
      queryFn: () => {
        return fetchScheduledMaintenanceById(projectId, maintenanceId);
      },
      enabled,
      retry: retryUnlessUnavailable,
    },
    contextClient ?? FALLBACK_QUERY_CLIENT,
  );
}

export function useScheduledMaintenanceStates(
  projectId: string,
): UseQueryResult<ScheduledMaintenanceStateItem[], Error> {
  const contextClient: QueryClient | undefined = useContext(QueryClientContext);
  const enabled: boolean = Boolean(contextClient) && Boolean(projectId);

  return useQuery(
    {
      queryKey: ["scheduled-maintenance-states", projectId],
      queryFn: () => {
        return fetchScheduledMaintenanceStates(projectId);
      },
      enabled,
      staleTime: 5 * 60 * 1000,
      retry: retryUnlessUnavailable,
    },
    contextClient ?? FALLBACK_QUERY_CLIENT,
  );
}

export function useScheduledMaintenancePublicNotes(
  projectId: string,
  maintenanceId: string,
): UseQueryResult<NoteItem[], Error> {
  const contextClient: QueryClient | undefined = useContext(QueryClientContext);
  const enabled: boolean =
    Boolean(contextClient) && Boolean(projectId) && Boolean(maintenanceId);

  return useQuery(
    {
      queryKey: [
        "scheduled-maintenance-public-notes",
        projectId,
        maintenanceId,
      ],
      queryFn: () => {
        return fetchScheduledMaintenancePublicNotes(projectId, maintenanceId);
      },
      enabled,
      retry: retryUnlessUnavailable,
    },
    contextClient ?? FALLBACK_QUERY_CLIENT,
  );
}

export function useScheduledMaintenanceInternalNotes(
  projectId: string,
  maintenanceId: string,
): UseQueryResult<NoteItem[], Error> {
  const contextClient: QueryClient | undefined = useContext(QueryClientContext);
  const enabled: boolean =
    Boolean(contextClient) && Boolean(projectId) && Boolean(maintenanceId);

  return useQuery(
    {
      queryKey: [
        "scheduled-maintenance-internal-notes",
        projectId,
        maintenanceId,
      ],
      queryFn: () => {
        return fetchScheduledMaintenanceInternalNotes(projectId, maintenanceId);
      },
      enabled,
      retry: retryUnlessUnavailable,
    },
    contextClient ?? FALLBACK_QUERY_CLIENT,
  );
}

export function useScheduledMaintenanceFeed(
  projectId: string,
  maintenanceId: string,
): UseQueryResult<FeedItem[], Error> {
  const contextClient: QueryClient | undefined = useContext(QueryClientContext);
  const enabled: boolean =
    Boolean(contextClient) && Boolean(projectId) && Boolean(maintenanceId);

  return useQuery(
    {
      queryKey: ["scheduled-maintenance-feed", projectId, maintenanceId],
      queryFn: () => {
        return fetchScheduledMaintenanceFeed(projectId, maintenanceId);
      },
      enabled,
      retry: retryUnlessUnavailable,
    },
    contextClient ?? FALLBACK_QUERY_CLIENT,
  );
}
