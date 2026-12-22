import apiClient from "./client";
import { isRefusedSelect } from "./refusedSelect";
import { postFilteredList, type ListFilter } from "./recordFilters";
import {
  getResolvedStateIds,
  getUnresolvedStateIds,
  toStateIdsQuery,
} from "../utils/resolvedState";
import type { AxiosResponse } from "axios";
import type {
  ListResponse,
  IncidentEpisodeItem,
  IncidentState,
  StateTimelineItem,
  NoteItem,
  FeedItem,
} from "./types";

export async function fetchIncidentEpisodes(
  projectId: string,
  options: {
    skip?: number;
    limit?: number;
    unresolvedOnly?: boolean;
    resolvedOnly?: boolean;
    // The list's filters, asked of the server (api/recordFilters.ts).
    filter?: ListFilter;
  } = {},
): Promise<ListResponse<IncidentEpisodeItem>> {
  const {
    skip = 0,
    limit = 20,
    unresolvedOnly = false,
    resolvedOnly = false,
    filter,
  } = options;

  const query: Record<string, unknown> = {};
  if (unresolvedOnly && !resolvedOnly) {
    /*
     * Open episodes: in a state that is not resolved by the project's
     * rule (utils/resolvedState). A state placed after Resolved is not
     * open, flagged or not, so the project's states are read first.
     */
    query.currentIncidentStateId = toStateIdsQuery(
      getUnresolvedStateIds(await fetchIncidentEpisodeStates(projectId)),
    );
  } else if (resolvedOnly && !unresolvedOnly) {
    query.currentIncidentStateId = toStateIdsQuery(
      getResolvedStateIds(await fetchIncidentEpisodeStates(projectId)),
    );
  }

  const post: (listQuery: Record<string, unknown>) => Promise<AxiosResponse> = (
    listQuery: Record<string, unknown>,
  ): Promise<AxiosResponse> => {
    return apiClient.post(
      `/api/incident-episode/get-list?skip=${skip}&limit=${limit}`,
      {
        query: listQuery,
        select: {
          _id: true,
          title: true,
          episodeNumber: true,
          episodeNumberWithPrefix: true,
          description: true,
          rootCause: true,
          createdAt: true,
          declaredAt: true,
          incidentCount: true,
          currentIncidentState: { _id: true, name: true, color: true },
          incidentSeverity: { _id: true, name: true, color: true },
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
        list: "incidentEpisodes",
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
 * Every project's episodes, newest first. Open ones only is a
 * per-project question - which states count as resolved is each project's
 * own (utils/resolvedState) - so it is fetchIncidentEpisodes's unresolvedOnly.
 */
export async function fetchAllIncidentEpisodes(
  options: { skip?: number; limit?: number } = {},
): Promise<ListResponse<IncidentEpisodeItem>> {
  const { skip = 0, limit = 100 } = options;

  const query: Record<string, unknown> = {};

  const response: AxiosResponse = await apiClient.post(
    `/api/incident-episode/get-list?skip=${skip}&limit=${limit}`,
    {
      query,
      select: {
        _id: true,
        title: true,
        episodeNumber: true,
        episodeNumberWithPrefix: true,
        description: true,
        rootCause: true,
        createdAt: true,
        declaredAt: true,
        incidentCount: true,
        currentIncidentState: { _id: true, name: true, color: true },
        incidentSeverity: { _id: true, name: true, color: true },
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

export async function fetchIncidentEpisodeById(
  projectId: string,
  episodeId: string,
): Promise<IncidentEpisodeItem | null> {
  const baseSelect: Record<string, unknown> = {
    _id: true,
    title: true,
    episodeNumber: true,
    episodeNumberWithPrefix: true,
    description: true,
    rootCause: true,
    createdAt: true,
    declaredAt: true,
    incidentCount: true,
    currentIncidentState: { _id: true, name: true, color: true },
    incidentSeverity: { _id: true, name: true, color: true },
  };

  let response: AxiosResponse;
  try {
    response = await apiClient.post(
      "/api/incident-episode/get-list?skip=0&limit=1",
      {
        query: { _id: episodeId },
        select: { ...baseSelect, remediationNotes: true },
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
      "/api/incident-episode/get-list?skip=0&limit=1",
      {
        query: { _id: episodeId },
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
   * An episode the responder has been paged about can be gone by the time they
   * tap through, and the server says so with an empty list from a request that
   * SUCCEEDED - making `data[0]` `undefined`. React Query v5 will not cache
   * `undefined`; it rejects the query with a synthetic `<queryHash> data is
   * undefined` error, which reads downstream as a failed request rather than
   * as a deleted row. `null` caches, so the miss arrives as settled data.
   * `undefined` here is a trap, not a style choice.
   */
  return response.data.data[0] ?? null;
}

export async function fetchIncidentEpisodeStates(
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

export async function fetchIncidentEpisodeStateTimeline(
  projectId: string,
  episodeId: string,
): Promise<StateTimelineItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/incident-episode-state-timeline/get-list?skip=0&limit=50",
    {
      query: { incidentEpisodeId: episodeId },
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

export async function fetchIncidentEpisodeFeed(
  projectId: string,
  episodeId: string,
): Promise<FeedItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/incident-episode-feed/get-list?skip=0&limit=50",
    {
      query: { incidentEpisodeId: episodeId },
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

export async function changeIncidentEpisodeState(
  projectId: string,
  episodeId: string,
  incidentStateId: string,
): Promise<void> {
  await apiClient.post(
    "/api/incident-episode-state-timeline",
    {
      data: {
        incidentEpisodeId: episodeId,
        incidentStateId,
        projectId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}

export async function fetchIncidentEpisodeNotes(
  projectId: string,
  episodeId: string,
): Promise<NoteItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/incident-episode-internal-note/get-list?skip=0&limit=50",
    {
      query: { incidentEpisodeId: episodeId },
      select: {
        _id: true,
        note: true,
        createdAt: true,
        createdByUser: { _id: true, name: true },
      },
      sort: { createdAt: "DESC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data.data;
}

export async function createIncidentEpisodeNote(
  projectId: string,
  episodeId: string,
  note: string,
): Promise<void> {
  await apiClient.post(
    "/api/incident-episode-internal-note",
    {
      data: {
        incidentEpisodeId: episodeId,
        note,
        projectId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}
