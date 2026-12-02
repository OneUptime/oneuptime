import {
  useQuery,
  type Query,
  type QueryKey,
  type UseQueryResult,
} from "@tanstack/react-query";
import { useActiveProject } from "./useProject";
import { fetchMyOnCallPages } from "../api/onCallPages";
import { getAuthorizedProjects, projectListKey } from "./authorizedProjects";
import type { OnCallPageItem, ProjectItem } from "../api/types";

export interface UseMyOnCallPagesOptions {
  limit?: number;
}

export interface UseMyOnCallPagesResult {
  pages: OnCallPageItem[];
  isLoading: boolean;
  isFetching?: boolean;
  isError: boolean;
  refetch: () => Promise<void>;
}

const DEFAULT_PAGE_LIMIT: number = 25;

/**
 * Pages sent to this responder in the selected project, newest first.
 */
export function useMyOnCallPages(
  options: UseMyOnCallPagesOptions = {},
): UseMyOnCallPagesResult {
  const { projectList } = useActiveProject();
  const projectKey: string = projectListKey(projectList);
  const limit: number = options.limit ?? DEFAULT_PAGE_LIMIT;

  const query: UseQueryResult<OnCallPageItem[], Error> = useQuery({
    queryKey: ["oncall", "my-pages", projectKey, limit],
    enabled: projectList.length > 0,
    placeholderData: (
      previousData: OnCallPageItem[] | undefined,
      previousQuery:
        | Query<OnCallPageItem[], Error, OnCallPageItem[], QueryKey>
        | undefined,
    ): OnCallPageItem[] | undefined => {
      /*
       * Keep loaded pages on screen while loading a larger page batch for
       * the same project, never across a project switch.
       */
      if (
        !projectKey ||
        !previousQuery ||
        previousQuery.queryKey[2] !== projectKey
      ) {
        return undefined;
      }
      return previousData;
    },
    queryFn: async (): Promise<OnCallPageItem[]> => {
      const authorizedProjects: ProjectItem[] =
        await getAuthorizedProjects(projectList);

      if (projectList.length > 0 && authorizedProjects.length === 0) {
        throw new Error(
          "Sign in with SSO for the selected project to view your pages.",
        );
      }

      const results: PromiseSettledResult<OnCallPageItem[]>[] =
        await Promise.allSettled(
          authorizedProjects.map((project: ProjectItem) => {
            return fetchMyOnCallPages(
              {
                projectId: project._id,
                projectName: project.name,
              },
              { limit },
            );
          }),
        );

      const all: OnCallPageItem[] = [];

      if (
        results.length > 0 &&
        results.every((result: PromiseSettledResult<OnCallPageItem[]>) => {
          return result.status === "rejected";
        })
      ) {
        throw new Error("Could not load pages for the selected project.");
      }

      results.forEach((result: PromiseSettledResult<OnCallPageItem[]>) => {
        if (result.status === "fulfilled") {
          all.push(...result.value);
        }
      });

      return all.sort((a: OnCallPageItem, b: OnCallPageItem) => {
        return (
          new Date(b.createdAt).getTime() - new Date(a.createdAt).getTime()
        );
      });
    },
  });

  return {
    pages: query.data ?? [],
    isLoading: query.isPending && projectList.length > 0,
    isFetching: query.isFetching,
    isError: query.isError,
    refetch: async (): Promise<void> => {
      await query.refetch();
    },
  };
}
