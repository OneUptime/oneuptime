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
  AlertEpisodeItem,
  AlertState,
  StateTimelineItem,
  NoteItem,
  FeedItem,
} from "./types";

export async function fetchAlertEpisodes(
  projectId: string,
  options: {
    skip?: number;
    limit?: number;
    unresolvedOnly?: boolean;
    resolvedOnly?: boolean;
    // The list's filters, asked of the server (api/recordFilters.ts).
    filter?: ListFilter;
  } = {},
): Promise<ListResponse<AlertEpisodeItem>> {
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
    query.currentAlertStateId = toStateIdsQuery(
      getUnresolvedStateIds(await fetchAlertEpisodeStates(projectId)),
    );
  } else if (resolvedOnly && !unresolvedOnly) {
    query.currentAlertStateId = toStateIdsQuery(
      getResolvedStateIds(await fetchAlertEpisodeStates(projectId)),
    );
  }

  const post: (listQuery: Record<string, unknown>) => Promise<AxiosResponse> = (
    listQuery: Record<string, unknown>,
  ): Promise<AxiosResponse> => {
    return apiClient.post(
      `/api/alert-episode/get-list?skip=${skip}&limit=${limit}`,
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
          alertCount: true,
          currentAlertState: { _id: true, name: true, color: true },
          alertSeverity: { _id: true, name: true, color: true },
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
        list: "alertEpisodes",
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
 * own (utils/resolvedState) - so it is fetchAlertEpisodes's unresolvedOnly.
 */
export async function fetchAllAlertEpisodes(
  options: { skip?: number; limit?: number } = {},
): Promise<ListResponse<AlertEpisodeItem>> {
  const { skip = 0, limit = 100 } = options;

  const query: Record<string, unknown> = {};

  const response: AxiosResponse = await apiClient.post(
    `/api/alert-episode/get-list?skip=${skip}&limit=${limit}`,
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
        alertCount: true,
        currentAlertState: { _id: true, name: true, color: true },
        alertSeverity: { _id: true, name: true, color: true },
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

export async function fetchAlertEpisodeById(
  projectId: string,
  episodeId: string,
): Promise<AlertEpisodeItem | null> {
  const baseSelect: Record<string, unknown> = {
    _id: true,
    title: true,
    episodeNumber: true,
    episodeNumberWithPrefix: true,
    description: true,
    rootCause: true,
    createdAt: true,
    alertCount: true,
    currentAlertState: { _id: true, name: true, color: true },
    alertSeverity: { _id: true, name: true, color: true },
  };

  let response: AxiosResponse;
  try {
    response = await apiClient.post(
      "/api/alert-episode/get-list?skip=0&limit=1",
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
      "/api/alert-episode/get-list?skip=0&limit=1",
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
   * A stale push opens an episode that has since been deleted, and the server
   * answers that with an empty list rather than a 404 - so `data[0]` is
   * `undefined` from a request that SUCCEEDED. React Query v5 refuses to cache
   * `undefined`, rejecting the query with a synthetic `<queryHash> data is
   * undefined` error, which is how a missing episode used to arrive at the
   * screen looking like a broken connection. `null` is cacheable, so the miss
   * settles as data. `undefined` here is a trap, not a style choice.
   */
  return response.data.data[0] ?? null;
}

export async function fetchAlertEpisodeStates(
  projectId: string,
): Promise<AlertState[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/alert-state/get-list?skip=0&limit=20",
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

export async function fetchAlertEpisodeStateTimeline(
  projectId: string,
  episodeId: string,
): Promise<StateTimelineItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/alert-episode-state-timeline/get-list?skip=0&limit=50",
    {
      query: { alertEpisodeId: episodeId },
      select: {
        _id: true,
        createdAt: true,
        alertState: { _id: true, name: true, color: true },
      },
      sort: { createdAt: "DESC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return response.data.data;
}

export async function fetchAlertEpisodeFeed(
  projectId: string,
  episodeId: string,
): Promise<FeedItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/alert-episode-feed/get-list?skip=0&limit=50",
    {
      query: { alertEpisodeId: episodeId },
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

export async function changeAlertEpisodeState(
  projectId: string,
  episodeId: string,
  alertStateId: string,
): Promise<void> {
  await apiClient.post(
    "/api/alert-episode-state-timeline",
    {
      data: {
        alertEpisodeId: episodeId,
        alertStateId,
        projectId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}

export async function fetchAlertEpisodeNotes(
  projectId: string,
  episodeId: string,
): Promise<NoteItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/alert-episode-internal-note/get-list?skip=0&limit=50",
    {
      query: { alertEpisodeId: episodeId },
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

export async function createAlertEpisodeNote(
  projectId: string,
  episodeId: string,
  note: string,
): Promise<void> {
  await apiClient.post(
    "/api/alert-episode-internal-note",
    {
      data: {
        alertEpisodeId: episodeId,
        note,
        projectId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}
