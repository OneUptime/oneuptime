import { useMemo } from "react";
import { useQuery, UseQueryResult } from "@tanstack/react-query";
import { useActiveProject } from "./useProject";
import { useListFilter, type ListFilterQuery } from "./useListFilter";
import type { ListFilter } from "../api/recordFilters";
import type { RecordFilters } from "../filters/recordFilters";
import { fetchIncidentEpisodes } from "../api/incidentEpisodes";
import type {
  ProjectItem,
  ListResponse,
  IncidentEpisodeItem,
  ProjectIncidentEpisodeItem,
} from "../api/types";
import {
  DEFAULT_LIST_FETCH_LIMIT,
  type RecordStateFilter,
  type UseAllProjectListOptions,
} from "./useAllProjectIncidents";

interface UseAllProjectIncidentEpisodesResult {
  items: ProjectIncidentEpisodeItem[];
  totalCount?: number;
  hasMore?: boolean;
  isFetching?: boolean;
  isLoading: boolean;
  isError: boolean;
  refetch: () => Promise<void>;
}

/** The public name is retained for callers; only the selected project is queried. */
export function useAllProjectIncidentEpisodes(
  // The list's filters (filters/recordFilters.ts), asked of the server.
  filters?: RecordFilters,
  options?: UseAllProjectListOptions,
): UseAllProjectIncidentEpisodesResult {
  const { projectList, isLoadingProjects } = useActiveProject();
  const project: ProjectItem | undefined = projectList[0];
  const projectId: string | undefined = project?._id;
  const listFilter: ListFilterQuery = useListFilter(
    "incidentEpisodes",
    filters,
  );
  const stateFilter: RecordStateFilter = options?.stateFilter ?? "all";
  const limit: number = options?.limit ?? DEFAULT_LIST_FETCH_LIMIT;
  const effectiveStateFilter: RecordStateFilter =
    (filters?.stateIds?.length ?? 0) > 0 ? "all" : stateFilter;

  const extraKeyParts: Array<unknown> = [];
  if (effectiveStateFilter !== "all") {
    extraKeyParts.push(`state:${effectiveStateFilter}`);
  }
  if (limit !== DEFAULT_LIST_FETCH_LIMIT) {
    extraKeyParts.push(`limit:${limit}`);
  }

  const query: UseQueryResult<
    ListResponse<IncidentEpisodeItem>,
    Error
  > = useQuery({
    queryKey: [
      "incident-episodes",
      projectId,
      ...listFilter.keyParts,
      ...extraKeyParts,
    ],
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
      const requestOptions: Parameters<typeof fetchIncidentEpisodes>[1] = {
        skip: 0,
        limit,
        ...(filter ? { filter } : {}),
        ...(effectiveStateFilter === "active" ? { unresolvedOnly: true } : {}),
        ...(effectiveStateFilter === "resolved" ? { resolvedOnly: true } : {}),
      };
      return fetchIncidentEpisodes(projectId, requestOptions);
    },
    enabled: Boolean(projectId) && !isLoadingProjects,
    placeholderData: undefined,
  });

  const items: ProjectIncidentEpisodeItem[] = useMemo(() => {
    const rows: IncidentEpisodeItem[] | undefined = query.data?.data;
    if (!project || !Array.isArray(rows)) {
      return [];
    }
    return rows
      .filter((item: IncidentEpisodeItem) => {
        return !item.projectId || item.projectId === project._id;
      })
      .map((item: IncidentEpisodeItem): ProjectIncidentEpisodeItem => {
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
