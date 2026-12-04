import type { AxiosResponse } from "axios";
import apiClient from "./client";
import { isRefusedSelect } from "./refusedSelect";
import { postFilteredList, type ListFilter } from "./recordFilters";
import {
  getResolvedStateIds,
  getUnresolvedStateIds,
  toStateIdsQuery,
} from "../utils/resolvedState";
import type {
  ListResponse,
  IncidentItem,
  IncidentState,
  StateTimelineItem,
  FeedItem,
} from "./types";

export async function fetchIncidents(
  projectId: string,
  options: {
    skip?: number;
    limit?: number;
    unresolvedOnly?: boolean;
    resolvedOnly?: boolean;
    // The list's filters, asked of the server (api/recordFilters.ts).
    filter?: ListFilter;
    /*
     * The project's incident states, when the caller has them: read from
     * the server otherwise.
     */
    states?: IncidentState[];
  } = {},
): Promise<ListResponse<IncidentItem>> {
  const {
    skip = 0,
    limit = 20,
    unresolvedOnly = false,
    resolvedOnly = false,
    filter,
    states,
  } = options;

  const query: Record<string, unknown> = {};
  if (unresolvedOnly && !resolvedOnly) {
    /*
     * Open incidents: in a state that is not resolved by the project's
     * rule (utils/resolvedState). A state placed after Resolved is not
     * open, flagged or not, so the project's states are read first.
     */
    query.currentIncidentStateId = toStateIdsQuery(
      getUnresolvedStateIds(states ?? (await fetchIncidentStates(projectId))),
    );
  } else if (resolvedOnly && !unresolvedOnly) {
    query.currentIncidentStateId = toStateIdsQuery(
      getResolvedStateIds(states ?? (await fetchIncidentStates(projectId))),
    );
  }

  const post: (listQuery: Record<string, unknown>) => Promise<AxiosResponse> = (
    listQuery: Record<string, unknown>,
  ): Promise<AxiosResponse> => {
    return apiClient.post(
      `/api/incident/get-list?skip=${skip}&limit=${limit}`,
      {
        query: listQuery,
        select: {
          _id: true,
          title: true,
          incidentNumber: true,
          incidentNumberWithPrefix: true,
          description: true,
          rootCause: true,
          declaredAt: true,
          createdAt: true,
          currentIncidentState: { _id: true, name: true, color: true },
          incidentSeverity: { _id: true, name: true, color: true },
          monitors: { _id: true, name: true },
        },
        sort: { createdAt: "DESC" },
      },
      {
        headers: { tenantid: projectId },
      },
    );
  };

  const response: AxiosResponse = filter
    ? await postFilteredList({
        projectId: projectId,
        list: "incidents",
        filters: filter.filters,
        owners: filter.owners,
        baseQuery: query,
        post: post,
        limit: limit,
      })
    : await post(query);
  return response.data;
}

/*
 * Every project's incidents, newest first. Open ones only is a
 * per-project question - which states count as resolved is each project's
 * own (utils/resolvedState) - so it is fetchIncidents's unresolvedOnly.
 */
export async function fetchAllIncidents(
  options: { skip?: number; limit?: number } = {},
): Promise<ListResponse<IncidentItem>> {
  const { skip = 0, limit = 100 } = options;

  const query: Record<string, unknown> = {};

  const response: AxiosResponse = await apiClient.post(
    `/api/incident/get-list?skip=${skip}&limit=${limit}`,
    {
      query,
      select: {
        _id: true,
        title: true,
        incidentNumber: true,
        incidentNumberWithPrefix: true,
        description: true,
        rootCause: true,
        declaredAt: true,
        createdAt: true,
        currentIncidentState: { _id: true, name: true, color: true },
        incidentSeverity: { _id: true, name: true, color: true },
        monitors: { _id: true, name: true },
        projectId: true,
      },
      sort: { createdAt: "DESC" },
    },
    {
      headers: { "is-multi-tenant-query": "true" },
    },
  );
  return response.data;
}

export async function fetchIncidentById(
  projectId: string,
  incidentId: string,
): Promise<IncidentItem | null> {
  const baseSelect: Record<string, unknown> = {
    _id: true,
    title: true,
    incidentNumber: true,
    incidentNumberWithPrefix: true,
    description: true,
    rootCause: true,
    declaredAt: true,
    createdAt: true,
    currentIncidentState: { _id: true, name: true, color: true },
    incidentSeverity: { _id: true, name: true, color: true },
    monitors: { _id: true, name: true },
  };

  let response: AxiosResponse;
  try {
    response = await apiClient.post(
      "/api/incident/get-list?skip=0&limit=1",
      {
        query: { _id: incidentId },
        select: {
          ...baseSelect,
          remediationNotes: true,
          incidentEpisodeId: true,
          incidentEpisode: {
            _id: true,
            title: true,
            episodeNumber: true,
            episodeNumberWithPrefix: true,
          },
        },
        sort: {},
      },
      {
        headers: { tenantid: projectId },
      },
    );
  } catch (err: unknown) {
    if (!isRefusedSelect(err)) {
      throw err;
    }
    response = await apiClient.post(
      "/api/incident/get-list?skip=0&limit=1",
      {
        query: { _id: incidentId },
        select: baseSelect,
        sort: {},
      },
      {
        headers: { tenantid: projectId },
      },
    );
  }

  /*
   * `null` for a row that is not there, and never `undefined`.
   *
   * A deleted incident, or one in a project this responder no longer belongs
   * to, comes back as an empty list from a request that SUCCEEDED, so
   * `data[0]` is `undefined`. React Query v5 will not cache `undefined` - it
   * rejects the query with a synthetic `<queryHash> data is undefined` error -
   * which would hand the detail screen a missing incident disguised as a
   * network failure. `null` caches, so the miss stays settled data and
   * `isError` keeps its plain meaning. `undefined` here is a trap, not a style
   * choice.
   */
  return response.data.data[0] ?? null;
}

export async function fetchIncidentStates(
  projectId: string,
): Promise<IncidentState[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/incident-state/get-list?skip=0&limit=20",
    {
      query: {},
      select: {
        _id: true,
        name: true,
        color: true,
        isResolvedState: true,
        isAcknowledgedState: true,
        isCreatedState: true,
        order: true,
      },
      sort: { order: "ASC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data.data;
}

export async function fetchIncidentStateTimeline(
  projectId: string,
  incidentId: string,
): Promise<StateTimelineItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/incident-state-timeline/get-list?skip=0&limit=50",
    {
      query: { incidentId },
      select: {
        _id: true,
        createdAt: true,
        incidentState: { _id: true, name: true, color: true },
      },
      sort: { createdAt: "DESC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data.data;
}

export async function fetchIncidentFeed(
  projectId: string,
  incidentId: string,
): Promise<FeedItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/incident-feed/get-list?skip=0&limit=50",
    {
      query: { incidentId },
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

export async function changeIncidentState(
  projectId: string,
  incidentId: string,
  incidentStateId: string,
): Promise<void> {
  await apiClient.post(
    "/api/incident-state-timeline",
    {
      data: {
        incidentId,
        incidentStateId,
        projectId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}

export async function updateIncidentRootCauseAndRemediation(
  projectId: string,
  incidentId: string,
  data: { rootCause?: string; remediationNotes?: string },
): Promise<void> {
  await apiClient.put(
    `/api/incident/${encodeURIComponent(incidentId)}`,
    { data },
    {
      headers: { tenantid: projectId },
    },
  );
}
