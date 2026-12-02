import type { AxiosError, AxiosResponse } from "axios";
import apiClient from "./client";
import { isRefusedSelect } from "./refusedSelect";
import type { ColorField, FeedItem, ListResponse, NoteItem } from "./types";
import {
  formatDuration,
  formatShiftWindow,
  toTimestamp,
} from "../utils/duration";

export interface ScheduledMaintenanceStateItem {
  _id: string;
  name: string;
  color: ColorField;
  order: number;
  isScheduledState?: boolean;
  isOngoingState?: boolean;
  isEndedState?: boolean;
  isResolvedState?: boolean;
  isArchived?: boolean;
}

export interface ScheduledMaintenanceItem {
  _id: string;
  title: string;
  description?: string;
  scheduledMaintenanceNumber?: number;
  scheduledMaintenanceNumberWithPrefix?: string;
  startsAt?: string;
  endsAt?: string;
  createdAt: string;
  projectId: string;
  currentScheduledMaintenanceStateId?: string;
  currentScheduledMaintenanceState?: ScheduledMaintenanceStateItem;
  monitors?: Array<{ _id: string; name: string }>;
  statusPages?: Array<{ _id: string; name: string }>;
  labels?: Array<{ _id: string; name: string; color?: ColorField }>;
  isVisibleOnStatusPage?: boolean;
}

export interface ProjectScheduledMaintenanceItem {
  item: ScheduledMaintenanceItem;
  projectId: string;
  projectName: string;
}

export type ScheduledMaintenancePhase = "ongoing" | "scheduled" | "ended";

export interface ScheduledMaintenanceSummary {
  ongoingCount: number;
  upcomingCount: number;
  totalActiveCount: number;
  available: boolean;
}

const MAINTENANCE_BASE_SELECT: Record<string, unknown> = {
  _id: true,
  title: true,
  description: true,
  scheduledMaintenanceNumber: true,
  startsAt: true,
  endsAt: true,
  createdAt: true,
  projectId: true,
  currentScheduledMaintenanceStateId: true,
  currentScheduledMaintenanceState: {
    _id: true,
    name: true,
    color: true,
    order: true,
    isScheduledState: true,
    isOngoingState: true,
    isEndedState: true,
    isResolvedState: true,
  },
  monitors: {
    _id: true,
    name: true,
  },
  statusPages: {
    _id: true,
    name: true,
  },
  labels: {
    _id: true,
    name: true,
    color: true,
  },
  isVisibleOnStatusPage: true,
};

const MAINTENANCE_WITH_PREFIX_SELECT: Record<string, unknown> = {
  ...MAINTENANCE_BASE_SELECT,
  scheduledMaintenanceNumberWithPrefix: true,
};

const STATE_BASE_SELECT: Record<string, unknown> = {
  _id: true,
  name: true,
  color: true,
  order: true,
  isScheduledState: true,
  isOngoingState: true,
  isEndedState: true,
  isResolvedState: true,
};

const STATE_WITH_ARCHIVED_SELECT: Record<string, unknown> = {
  ...STATE_BASE_SELECT,
  isArchived: true,
};

/**
 * Whether a scheduled maintenance read failed because the user lacks
 * permission (403/422) or an older server does not expose the endpoint (404).
 */
export function isMaintenanceUnavailableError(error: unknown): boolean {
  const status: number | undefined = (error as AxiosError | null)?.response
    ?.status;
  return status === 403 || status === 404 || status === 422;
}

export function isScheduledMaintenanceCompletedState(
  state: ScheduledMaintenanceStateItem | undefined,
): boolean {
  return Boolean(state?.isEndedState || state?.isResolvedState);
}

/**
 * Resolves the lifecycle phase of a maintenance event: "ongoing", "scheduled",
 * or "ended". Semantic flags on the state take precedence over wall-clock
 * timestamps so manual transitions ("Mark Ongoing", "Mark Completed") take
 * effect immediately regardless of the scheduled window.
 */
export function getScheduledMaintenancePhase(
  event: Pick<
    ScheduledMaintenanceItem,
    | "currentScheduledMaintenanceState"
    | "currentScheduledMaintenanceStateId"
    | "startsAt"
    | "endsAt"
  >,
  states: ReadonlyArray<ScheduledMaintenanceStateItem> = [],
  now: number = Date.now(),
): ScheduledMaintenancePhase {
  const stateId: string | undefined =
    event.currentScheduledMaintenanceState?._id ??
    event.currentScheduledMaintenanceStateId;
  const resolvedState: ScheduledMaintenanceStateItem | undefined =
    (stateId
      ? states.find((s: ScheduledMaintenanceStateItem): boolean => {
          return s._id === stateId;
        })
      : undefined) ?? event.currentScheduledMaintenanceState;

  if (resolvedState) {
    if (isScheduledMaintenanceCompletedState(resolvedState)) {
      return "ended";
    }
    if (resolvedState.isOngoingState) {
      return "ongoing";
    }
    if (resolvedState.isScheduledState) {
      return "scheduled";
    }

    // Custom intermediate state: infer phase from state order relative to semantic milestones.
    if (typeof resolvedState.order === "number" && states.length > 0) {
      const endedState: ScheduledMaintenanceStateItem | undefined = states.find(
        (s: ScheduledMaintenanceStateItem): boolean => {
          return isScheduledMaintenanceCompletedState(s);
        },
      );
      if (
        endedState &&
        typeof endedState.order === "number" &&
        resolvedState.order >= endedState.order
      ) {
        return "ended";
      }
      const ongoingState: ScheduledMaintenanceStateItem | undefined =
        states.find((s: ScheduledMaintenanceStateItem): boolean => {
          return Boolean(s.isOngoingState);
        });
      if (
        ongoingState &&
        typeof ongoingState.order === "number" &&
        resolvedState.order >= ongoingState.order
      ) {
        return "ongoing";
      }
    }
  }

  const startMs: number | null = toTimestamp(event.startsAt);
  const endMs: number | null = toTimestamp(event.endsAt);

  if (endMs !== null && endMs <= now) {
    return "ended";
  }
  if (startMs !== null && startMs <= now) {
    return "ongoing";
  }
  return "scheduled";
}

export function getOngoingMaintenanceState(
  states: ReadonlyArray<ScheduledMaintenanceStateItem>,
): ScheduledMaintenanceStateItem | undefined {
  return (
    states.find((s: ScheduledMaintenanceStateItem): boolean => {
      return Boolean(s.isOngoingState) && !s.isArchived;
    }) ??
    states.find((s: ScheduledMaintenanceStateItem): boolean => {
      return Boolean(s.isOngoingState);
    })
  );
}

/**
 * Picks the canonical completion state for quick "Mark Completed" actions.
 * Prefers the resolved/completed state over the ended state when both exist.
 */
export function getCompletedMaintenanceState(
  states: ReadonlyArray<ScheduledMaintenanceStateItem>,
): ScheduledMaintenanceStateItem | undefined {
  return (
    states.find((s: ScheduledMaintenanceStateItem): boolean => {
      return Boolean(s.isResolvedState) && !s.isArchived;
    }) ??
    states.find((s: ScheduledMaintenanceStateItem): boolean => {
      return Boolean(s.isEndedState) && !s.isArchived;
    }) ??
    states.find((s: ScheduledMaintenanceStateItem): boolean => {
      return Boolean(s.isResolvedState);
    }) ??
    states.find((s: ScheduledMaintenanceStateItem): boolean => {
      return Boolean(s.isEndedState);
    })
  );
}

export function formatMaintenanceNumber(
  event: Pick<
    ScheduledMaintenanceItem,
    "scheduledMaintenanceNumber" | "scheduledMaintenanceNumberWithPrefix"
  >,
): string | undefined {
  const prefixed: string | undefined =
    event.scheduledMaintenanceNumberWithPrefix?.trim();
  if (prefixed) {
    return prefixed;
  }
  if (typeof event.scheduledMaintenanceNumber === "number") {
    return `#${event.scheduledMaintenanceNumber}`;
  }
  return undefined;
}

export function formatMaintenanceWindow(
  startsAt: string | undefined,
  endsAt: string | undefined,
  now: number = Date.now(),
): string | null {
  return formatShiftWindow(startsAt, endsAt, now);
}

export function describeMaintenanceTiming(
  phase: ScheduledMaintenancePhase,
  startsAt: string | undefined,
  endsAt: string | undefined,
  now: number = Date.now(),
): string | undefined {
  const startMs: number | null = toTimestamp(startsAt);
  const endMs: number | null = toTimestamp(endsAt);

  if (phase === "ongoing") {
    if (endMs !== null) {
      const remaining: number = endMs - now;
      if (remaining > 0) {
        return `Ends in ${formatDuration(remaining)}`;
      }
      return `Window passed ${formatDuration(-remaining)} ago`;
    }
    if (startMs !== null && now >= startMs) {
      return `Started ${formatDuration(now - startMs)} ago`;
    }
    return "In progress";
  }

  if (phase === "scheduled") {
    if (startMs !== null) {
      const until: number = startMs - now;
      if (until > 0) {
        return `Starts in ${formatDuration(until)}`;
      }
      return "Scheduled start passed";
    }
    return "Scheduled";
  }

  if (endMs !== null) {
    const elapsed: number = now - endMs;
    if (elapsed > 0) {
      return `Ended ${formatDuration(elapsed)} ago`;
    }
  }
  return undefined;
}

export async function fetchScheduledMaintenanceStates(
  projectId: string,
): Promise<ScheduledMaintenanceStateItem[]> {
  const run: (
    select: Record<string, unknown>,
  ) => Promise<ScheduledMaintenanceStateItem[]> = async (
    select: Record<string, unknown>,
  ): Promise<ScheduledMaintenanceStateItem[]> => {
    const response: AxiosResponse = await apiClient.post(
      "/api/scheduled-maintenance-state/get-list",
      {
        query: { projectId },
        select,
        sort: { order: "ASC" },
        skip: 0,
        limit: 50,
      },
      { headers: { tenantid: projectId } },
    );
    return (response.data?.data ?? []) as ScheduledMaintenanceStateItem[];
  };

  try {
    return await run(STATE_WITH_ARCHIVED_SELECT);
  } catch (err: unknown) {
    if (isRefusedSelect(err)) {
      return run(STATE_BASE_SELECT);
    }
    throw err;
  }
}

export async function fetchScheduledMaintenances(
  projectId: string,
  options: { skip?: number; limit?: number } = {},
): Promise<ListResponse<ScheduledMaintenanceItem>> {
  const { skip = 0, limit = 100 } = options;

  const run: (
    select: Record<string, unknown>,
  ) => Promise<ListResponse<ScheduledMaintenanceItem>> = async (
    select: Record<string, unknown>,
  ): Promise<ListResponse<ScheduledMaintenanceItem>> => {
    const response: AxiosResponse = await apiClient.post(
      "/api/scheduled-maintenance/get-list",
      {
        query: { projectId },
        select,
        sort: { startsAt: "DESC" },
        skip,
        limit,
      },
      { headers: { tenantid: projectId } },
    );
    return {
      data: (response.data?.data ?? []) as ScheduledMaintenanceItem[],
      count: Number(response.data?.count ?? 0),
      skip: Number(response.data?.skip ?? skip),
      limit: Number(response.data?.limit ?? limit),
    };
  };

  try {
    return await run(MAINTENANCE_WITH_PREFIX_SELECT);
  } catch (err: unknown) {
    if (isRefusedSelect(err)) {
      return run(MAINTENANCE_BASE_SELECT);
    }
    throw err;
  }
}

export async function fetchScheduledMaintenanceById(
  projectId: string,
  maintenanceId: string,
): Promise<ScheduledMaintenanceItem | null> {
  const run: (
    select: Record<string, unknown>,
  ) => Promise<ScheduledMaintenanceItem | null> = async (
    select: Record<string, unknown>,
  ): Promise<ScheduledMaintenanceItem | null> => {
    const response: AxiosResponse = await apiClient.post(
      "/api/scheduled-maintenance/get-list",
      {
        query: { _id: maintenanceId, projectId },
        select,
        skip: 0,
        limit: 1,
      },
      { headers: { tenantid: projectId } },
    );
    const items: ScheduledMaintenanceItem[] = (response.data?.data ??
      []) as ScheduledMaintenanceItem[];
    return items[0] ?? null;
  };

  try {
    return await run(MAINTENANCE_WITH_PREFIX_SELECT);
  } catch (err: unknown) {
    if (isRefusedSelect(err)) {
      return run(MAINTENANCE_BASE_SELECT);
    }
    throw err;
  }
}

/**
 * Counts ongoing and upcoming scheduled maintenance events for one project.
 * Soft-degrades to `{ available: false }` on 403/404/422 so responders without
 * maintenance read access or on older servers see no error noise.
 */
export async function fetchActiveScheduledMaintenanceSummary(
  projectId: string,
): Promise<ScheduledMaintenanceSummary> {
  try {
    const [states, list]: [
      ScheduledMaintenanceStateItem[],
      ListResponse<ScheduledMaintenanceItem>,
    ] = await Promise.all([
      fetchScheduledMaintenanceStates(projectId),
      fetchScheduledMaintenances(projectId, { skip: 0, limit: 100 }),
    ]);

    let ongoingCount: number = 0;
    let upcomingCount: number = 0;

    for (const item of list.data) {
      const phase: ScheduledMaintenancePhase = getScheduledMaintenancePhase(
        item,
        states,
      );
      if (phase === "ongoing") {
        ongoingCount += 1;
      } else if (phase === "scheduled") {
        upcomingCount += 1;
      }
    }

    return {
      ongoingCount,
      upcomingCount,
      totalActiveCount: ongoingCount + upcomingCount,
      available: true,
    };
  } catch (err: unknown) {
    if (isMaintenanceUnavailableError(err)) {
      return {
        ongoingCount: 0,
        upcomingCount: 0,
        totalActiveCount: 0,
        available: false,
      };
    }
    throw err;
  }
}

export async function changeScheduledMaintenanceState(
  projectId: string,
  scheduledMaintenanceId: string,
  scheduledMaintenanceStateId: string,
  options: { shouldStatusPageSubscribersBeNotified?: boolean } = {},
): Promise<void> {
  await apiClient.post(
    "/api/scheduled-maintenance-state-timeline",
    {
      data: {
        projectId,
        scheduledMaintenanceId,
        scheduledMaintenanceStateId,
        shouldStatusPageSubscribersBeNotified:
          options.shouldStatusPageSubscribersBeNotified ?? true,
      },
    },
    { headers: { tenantid: projectId } },
  );
}

export async function fetchScheduledMaintenancePublicNotes(
  projectId: string,
  scheduledMaintenanceId: string,
): Promise<NoteItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/scheduled-maintenance-public-note/get-list",
    {
      query: { scheduledMaintenanceId },
      select: {
        _id: true,
        note: true,
        createdAt: true,
        createdByUser: {
          _id: true,
          name: true,
        },
      },
      sort: { createdAt: "DESC" },
      skip: 0,
      limit: 50,
    },
    { headers: { tenantid: projectId } },
  );
  return (response.data?.data ?? []) as NoteItem[];
}

export async function createScheduledMaintenancePublicNote(
  projectId: string,
  scheduledMaintenanceId: string,
  note: string,
  options: { notifySubscribers?: boolean } = {},
): Promise<void> {
  await apiClient.post(
    "/api/scheduled-maintenance-public-note",
    {
      data: {
        projectId,
        scheduledMaintenanceId,
        note,
        shouldStatusPageSubscribersBeNotifiedOnNoteCreated:
          options.notifySubscribers ?? true,
      },
    },
    { headers: { tenantid: projectId } },
  );
}

export async function updateScheduledMaintenancePublicNote(
  projectId: string,
  noteId: string,
  note: string,
): Promise<void> {
  await apiClient.put(
    `/api/scheduled-maintenance-public-note/${encodeURIComponent(noteId)}`,
    {
      data: { note },
    },
    { headers: { tenantid: projectId } },
  );
}

export async function deleteScheduledMaintenancePublicNote(
  projectId: string,
  noteId: string,
): Promise<void> {
  await apiClient.delete(
    `/api/scheduled-maintenance-public-note/${encodeURIComponent(noteId)}`,
    { headers: { tenantid: projectId } },
  );
}

export async function fetchScheduledMaintenanceInternalNotes(
  projectId: string,
  scheduledMaintenanceId: string,
): Promise<NoteItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/scheduled-maintenance-internal-note/get-list",
    {
      query: { scheduledMaintenanceId },
      select: {
        _id: true,
        note: true,
        createdAt: true,
        createdByUser: {
          _id: true,
          name: true,
        },
      },
      sort: { createdAt: "DESC" },
      skip: 0,
      limit: 50,
    },
    { headers: { tenantid: projectId } },
  );
  return (response.data?.data ?? []) as NoteItem[];
}

export async function createScheduledMaintenanceInternalNote(
  projectId: string,
  scheduledMaintenanceId: string,
  note: string,
): Promise<void> {
  await apiClient.post(
    "/api/scheduled-maintenance-internal-note",
    {
      data: {
        projectId,
        scheduledMaintenanceId,
        note,
      },
    },
    { headers: { tenantid: projectId } },
  );
}

export async function updateScheduledMaintenanceInternalNote(
  projectId: string,
  noteId: string,
  note: string,
): Promise<void> {
  await apiClient.put(
    `/api/scheduled-maintenance-internal-note/${encodeURIComponent(noteId)}`,
    {
      data: { note },
    },
    { headers: { tenantid: projectId } },
  );
}

export async function deleteScheduledMaintenanceInternalNote(
  projectId: string,
  noteId: string,
): Promise<void> {
  await apiClient.delete(
    `/api/scheduled-maintenance-internal-note/${encodeURIComponent(noteId)}`,
    { headers: { tenantid: projectId } },
  );
}

export async function fetchScheduledMaintenanceFeed(
  projectId: string,
  scheduledMaintenanceId: string,
): Promise<FeedItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/scheduled-maintenance-feed/get-list",
    {
      query: { scheduledMaintenanceId },
      select: {
        _id: true,
        feedInfoInMarkdown: true,
        moreInformationInMarkdown: true,
        displayColor: true,
        postedAt: true,
        createdAt: true,
      },
      sort: { postedAt: "DESC" },
      skip: 0,
      limit: 50,
    },
    { headers: { tenantid: projectId } },
  );
  return (response.data?.data ?? []) as FeedItem[];
}
