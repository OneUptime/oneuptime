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
  AlertItem,
  AlertState,
  StateTimelineItem,
  FeedItem,
} from "./types";

export async function fetchAlerts(
  projectId: string,
  options: {
    skip?: number;
    limit?: number;
    unresolvedOnly?: boolean;
    resolvedOnly?: boolean;
    // The list's filters, asked of the server (api/recordFilters.ts).
    filter?: ListFilter;
    /*
     * The project's alert states, when the caller has them: read from
     * the server otherwise.
     */
    states?: AlertState[];
  } = {},
): Promise<ListResponse<AlertItem>> {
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
     * Open alerts: in a state that is not resolved by the project's
     * rule (utils/resolvedState). A state placed after Resolved is not
     * open, flagged or not, so the project's states are read first.
     */
    query.currentAlertStateId = toStateIdsQuery(
      getUnresolvedStateIds(states ?? (await fetchAlertStates(projectId))),
    );
  } else if (resolvedOnly && !unresolvedOnly) {
    query.currentAlertStateId = toStateIdsQuery(
      getResolvedStateIds(states ?? (await fetchAlertStates(projectId))),
    );
  }

  const post: (listQuery: Record<string, unknown>) => Promise<AxiosResponse> = (
    listQuery: Record<string, unknown>,
  ): Promise<AxiosResponse> => {
    return apiClient.post(
      `/api/alert/get-list?skip=${skip}&limit=${limit}`,
      {
        query: listQuery,
        select: {
          _id: true,
          title: true,
          alertNumber: true,
          alertNumberWithPrefix: true,
          description: true,
          rootCause: true,
          createdAt: true,
          currentAlertState: { _id: true, name: true, color: true },
          alertSeverity: { _id: true, name: true, color: true },
          monitor: { _id: true, name: true },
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
        list: "alerts",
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
 * Every project's alerts, newest first. Open ones only is a
 * per-project question - which states count as resolved is each project's
 * own (utils/resolvedState) - so it is fetchAlerts's unresolvedOnly.
 */
export async function fetchAllAlerts(
  options: { skip?: number; limit?: number } = {},
): Promise<ListResponse<AlertItem>> {
  const { skip = 0, limit = 100 } = options;

  const query: Record<string, unknown> = {};

  const response: AxiosResponse = await apiClient.post(
    `/api/alert/get-list?skip=${skip}&limit=${limit}`,
    {
      query,
      select: {
        _id: true,
        title: true,
        alertNumber: true,
        alertNumberWithPrefix: true,
        description: true,
        rootCause: true,
        createdAt: true,
        currentAlertState: { _id: true, name: true, color: true },
        alertSeverity: { _id: true, name: true, color: true },
        monitor: { _id: true, name: true },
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

export async function fetchAlertById(
  projectId: string,
  alertId: string,
): Promise<AlertItem | null> {
  const baseSelect: Record<string, unknown> = {
    _id: true,
    title: true,
    alertNumber: true,
    alertNumberWithPrefix: true,
    description: true,
    rootCause: true,
    createdAt: true,
    currentAlertState: { _id: true, name: true, color: true },
    alertSeverity: { _id: true, name: true, color: true },
    monitor: { _id: true, name: true },
  };

  let response: AxiosResponse;
  try {
    response = await apiClient.post(
      "/api/alert/get-list?skip=0&limit=1",
      {
        query: { _id: alertId },
        select: {
          ...baseSelect,
          remediationNotes: true,
          alertEpisodeId: true,
          alertEpisode: {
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
      "/api/alert/get-list?skip=0&limit=1",
      {
        query: { _id: alertId },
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
   * An alert that has been deleted - or that belongs to a project this
   * responder has lost access to - answers with an empty list from a request
   * that SUCCEEDED, so `data[0]` is `undefined`. React Query v5 refuses to put
   * `undefined` in its cache: it rejects the query with a synthetic
   * `<queryHash> data is undefined` error instead, and a deleted alert then
   * reaches the detail screen wearing the same clothes as a 502. `null` is a
   * value the cache accepts, so the miss settles as ordinary data and
   * `isError` goes back to meaning the request failed. Anyone writing the next
   * by-id fetcher: `undefined` here is a trap, not a style choice.
   */
  return response.data.data[0] ?? null;
}

export async function fetchAlertStates(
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

export async function fetchAlertStateTimeline(
  projectId: string,
  alertId: string,
): Promise<StateTimelineItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/alert-state-timeline/get-list?skip=0&limit=50",
    {
      query: { alertId },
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

export async function fetchAlertFeed(
  projectId: string,
  alertId: string,
): Promise<FeedItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/alert-feed/get-list?skip=0&limit=50",
    {
      query: { alertId },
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

export async function changeAlertState(
  projectId: string,
  alertId: string,
  alertStateId: string,
): Promise<void> {
  await apiClient.post(
    "/api/alert-state-timeline",
    {
      data: {
        alertId,
        alertStateId,
        projectId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}

export async function updateAlertRootCauseAndRemediation(
  projectId: string,
  alertId: string,
  data: { rootCause?: string; remediationNotes?: string },
): Promise<void> {
  await apiClient.put(
    `/api/alert/${encodeURIComponent(alertId)}`,
    { data },
    {
      headers: { tenantid: projectId },
    },
  );
}
