import { useMemo } from "react";
import { useQuery, UseQueryResult } from "@tanstack/react-query";
import { useActiveProject } from "./useProject";
import { useListFilter, type ListFilterQuery } from "./useListFilter";
import type { ListFilter } from "../api/recordFilters";
import type { RecordFilters } from "../filters/recordFilters";
import { fetchMonitors, type MonitorHealthFilter } from "../api/monitors";
import type {
  ProjectItem,
  ListResponse,
  MonitorItem,
  ProjectMonitorItem,
} from "../api/types";
import { DEFAULT_LIST_FETCH_LIMIT } from "./useAllProjectIncidents";

export interface UseAllProjectMonitorsOptions {
  healthFilter?: MonitorHealthFilter;
  limit?: number;
}

interface UseAllProjectMonitorsResult {
  items: ProjectMonitorItem[];
  totalCount?: number;
  hasMore?: boolean;
  isFetching?: boolean;
  isLoading: boolean;
  isError: boolean;
  refetch: () => Promise<void>;
}

/** The public name is retained for callers; only the selected project is queried. */
export function useAllProjectMonitors(
  // The list's filters (filters/recordFilters.ts), asked of the server.
  filters?: RecordFilters,
  options?: UseAllProjectMonitorsOptions,
): UseAllProjectMonitorsResult {
  const { projectList, isLoadingProjects } = useActiveProject();
  const project: ProjectItem | undefined = projectList[0];
  const projectId: string | undefined = project?._id;
  const listFilter: ListFilterQuery = useListFilter("monitors", filters);
  const healthFilter: MonitorHealthFilter = options?.healthFilter ?? "all";
  const limit: number = options?.limit ?? DEFAULT_LIST_FETCH_LIMIT;
  // Explicit status chips from FilterSheet take precedence over health filter.
  const effectiveHealthFilter: MonitorHealthFilter =
    (filters?.stateIds?.length ?? 0) > 0 ? "all" : healthFilter;

  const extraKeyParts: Array<unknown> = [];
  if (effectiveHealthFilter !== "all") {
    extraKeyParts.push(`health:${effectiveHealthFilter}`);
  }
  if (limit !== DEFAULT_LIST_FETCH_LIMIT) {
    extraKeyParts.push(`limit:${limit}`);
  }

  const query: UseQueryResult<ListResponse<MonitorItem>, Error> = useQuery({
    queryKey: ["monitors", projectId, ...listFilter.keyParts, ...extraKeyParts],
    queryFn: async () => {
      if (!projectId) {
        return Promise.resolve({
          data: [],
          count: 0,
          skip: 0,
          limit,
        });
      }
      const filter: ListFilter | undefined =
        await listFilter.resolve(projectId);
      const requestOptions: Parameters<typeof fetchMonitors>[1] = {
        skip: 0,
        limit,
        ...(filter ? { filter } : {}),
        ...(effectiveHealthFilter !== "all"
          ? { healthFilter: effectiveHealthFilter }
          : {}),
      };
      return fetchMonitors(projectId, requestOptions);
    },
    enabled: Boolean(projectId) && !isLoadingProjects,
    placeholderData: undefined,
  });

  const items: ProjectMonitorItem[] = useMemo(() => {
    const rows: MonitorItem[] | undefined = query.data?.data;
    if (!project || !Array.isArray(rows)) {
      return [];
    }
    return rows
      .filter((item: MonitorItem) => {
        return !item.projectId || item.projectId === project._id;
      })
      .map((item: MonitorItem): ProjectMonitorItem => {
        return {
          item,
          projectId: project._id,
          projectName: project.name,
        };
      });
  }, [query.data, project]);

  const totalCount: number =
    typeof query.data?.count === "number" ? query.data.count : items.length;
  const hasMore: boolean = totalCount > items.length;

  const refetch: () => Promise<void> = async (): Promise<void> => {
    if (projectId) {
      await query.refetch();
    }
  };

  return {
    items,
    totalCount,
    hasMore,
    isFetching: query.isFetching,
    isLoading: isLoadingProjects || query.isLoading,
    isError: query.isError,
    refetch,
  };
}
