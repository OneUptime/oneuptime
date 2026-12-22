import AsyncStorage from "@react-native-async-storage/async-storage";
import NetInfo, { type NetInfoState } from "@react-native-community/netinfo";
import axios from "axios";
import type { QueryClient } from "@tanstack/react-query";
import { getFriendlyErrorMessage } from "../utils/error";

/*
 * Persistent Offline Mutation Queue.
 *
 * On-call engineers routinely tap Acknowledge, change state, or add a note in
 * an elevator, subway, or basement server room. Rather than silently losing
 * the tap or forcing them to retry manually once signal returns, network-failed
 * actions are persisted to AsyncStorage, reflected optimistically in the UI
 * with a clear "Queued — will sync when online" indicator, and replayed FIFO
 * as soon as connectivity returns.
 *
 * Server rejections (HTTP 4xx/5xx responses) are NEVER queued: they fail
 * immediately when online, and if a queued item is rejected by the server on
 * reconnect, it is dropped (so it cannot block subsequent actions) and surfaced
 * via `lastRejection` using `getFriendlyErrorMessage`.
 */

export const OFFLINE_MUTATION_QUEUE_KEY: string =
  "oneuptime_offline_mutation_queue_v1";

export type OfflineMutationPayload =
  | {
      type: "incident-state-change";
      projectId: string;
      incidentId: string;
      incidentStateId: string;
      stateName: string;
    }
  | {
      type: "alert-state-change";
      projectId: string;
      alertId: string;
      alertStateId: string;
      stateName: string;
    }
  | {
      type: "incident-episode-state-change";
      projectId: string;
      episodeId: string;
      incidentStateId: string;
      stateName: string;
    }
  | {
      type: "alert-episode-state-change";
      projectId: string;
      episodeId: string;
      alertStateId: string;
      stateName: string;
    }
  | {
      type: "incident-note";
      projectId: string;
      incidentId: string;
      note: string;
      isPublic?: boolean;
      notifySubscribers?: boolean;
    }
  | {
      type: "alert-note";
      projectId: string;
      alertId: string;
      note: string;
    }
  | {
      type: "incident-episode-note";
      projectId: string;
      episodeId: string;
      note: string;
      isPublic?: boolean;
      notifySubscribers?: boolean;
    }
  | {
      type: "alert-episode-note";
      projectId: string;
      episodeId: string;
      note: string;
    };

export interface QueuedOfflineMutation {
  id: string;
  createdAt: string;
  payload: OfflineMutationPayload;
}

export interface OfflineMutationRejection {
  id: string;
  label: string;
  message: string;
}

export interface OfflineMutationQueueSnapshot {
  items: QueuedOfflineMutation[];
  isFlushing: boolean;
  waitingToRetry: boolean;
  lastRejection: OfflineMutationRejection | null;
}

export type ExecuteOrQueueResult =
  | { status: "completed" }
  | { status: "queued"; item: QueuedOfflineMutation };

let queueItems: QueuedOfflineMutation[] = [];
let hydrated: boolean = false;
let hydrationPromise: Promise<QueuedOfflineMutation[]> | null = null;
let queueGeneration: number = 0;
let isFlushingQueue: boolean = false;
let waitingToRetryQueue: boolean = false;
let lastRejectionNotice: OfflineMutationRejection | null = null;
let networkOnline: boolean = true;
let activeFlushPromise: Promise<void> | null = null;
let idCounter: number = 0;

let cachedSnapshot: OfflineMutationQueueSnapshot = {
  items: queueItems,
  isFlushing: isFlushingQueue,
  waitingToRetry: waitingToRetryQueue,
  lastRejection: lastRejectionNotice,
};

const listeners: Set<() => void> = new Set();

function emitChange(): void {
  cachedSnapshot = {
    items: [...queueItems],
    isFlushing: isFlushingQueue,
    waitingToRetry: waitingToRetryQueue,
    lastRejection: lastRejectionNotice,
  };
  listeners.forEach((listener: () => void): void => {
    listener();
  });
}

async function persistQueue(): Promise<void> {
  try {
    if (queueItems.length === 0) {
      await AsyncStorage.removeItem(OFFLINE_MUTATION_QUEUE_KEY);
    } else {
      await AsyncStorage.setItem(
        OFFLINE_MUTATION_QUEUE_KEY,
        JSON.stringify(queueItems),
      );
    }
  } catch {
    // Storage failures should never crash UI mutations.
  }
}

export async function hydrateOfflineMutationQueue(): Promise<
  QueuedOfflineMutation[]
> {
  if (hydrated) {
    return [...queueItems];
  }
  if (hydrationPromise) {
    return hydrationPromise;
  }

  const startedGeneration: number = queueGeneration;

  hydrationPromise = (async (): Promise<QueuedOfflineMutation[]> => {
    try {
      const raw: string | null = await AsyncStorage.getItem(
        OFFLINE_MUTATION_QUEUE_KEY,
      );
      if (startedGeneration !== queueGeneration) {
        return [...queueItems];
      }
      if (raw) {
        const parsed: unknown = JSON.parse(raw);
        if (Array.isArray(parsed)) {
          const restored: QueuedOfflineMutation[] = parsed.filter(
            (entry: unknown): entry is QueuedOfflineMutation => {
              return (
                Boolean(entry) &&
                typeof entry === "object" &&
                typeof (entry as QueuedOfflineMutation).id === "string" &&
                Boolean((entry as QueuedOfflineMutation).payload)
              );
            },
          );
          if (restored.length > 0) {
            const existingIds: Set<string> = new Set(
              queueItems.map((entry: QueuedOfflineMutation) => {
                return entry.id;
              }),
            );
            const merged: QueuedOfflineMutation[] = [
              ...restored.filter((entry: QueuedOfflineMutation) => {
                return !existingIds.has(entry.id);
              }),
              ...queueItems,
            ];
            queueItems = merged;
            emitChange();
          }
        }
      }
    } catch {
      if (startedGeneration === queueGeneration && queueItems.length === 0) {
        queueItems = [];
      }
    } finally {
      if (startedGeneration === queueGeneration) {
        hydrated = true;
      }
      hydrationPromise = null;
    }
    return [...queueItems];
  })();

  return hydrationPromise;
}

export function setNetworkOnline(online: boolean): void {
  const changed: boolean = networkOnline !== online;
  networkOnline = online;
  if (changed && waitingToRetryQueue) {
    waitingToRetryQueue = false;
    emitChange();
  }
}

export function isNetworkOnline(): boolean {
  return networkOnline;
}

/**
 * True when the device is currently offline or Axios failed without receiving
 * an HTTP response (timeout, DNS failure, dropped connection).
 *
 * HTTP 4xx/5xx responses return false so genuine server rejections roll back
 * optimistic UI instead of retrying forever.
 */
export function isOfflineOrNetworkError(err: unknown): boolean {
  if (!networkOnline) {
    return true;
  }

  if (axios.isAxiosError(err)) {
    return !err.response;
  }

  if (
    err &&
    typeof err === "object" &&
    "isAxiosError" in err &&
    (err as { isAxiosError?: unknown }).isAxiosError === true
  ) {
    return !("response" in err && (err as { response?: unknown }).response);
  }

  return false;
}

function describePayload(payload: OfflineMutationPayload): string {
  switch (payload.type) {
    case "incident-state-change":
      return `Incident state change to ${payload.stateName}`;
    case "alert-state-change":
      return `Alert state change to ${payload.stateName}`;
    case "incident-episode-state-change":
      return `Incident episode state change to ${payload.stateName}`;
    case "alert-episode-state-change":
      return `Alert episode state change to ${payload.stateName}`;
    case "incident-note":
      return payload.isPublic ? "Public status update" : "Incident note";
    case "alert-note":
      return "Alert note";
    case "incident-episode-note":
      return payload.isPublic
        ? "Public status update"
        : "Incident episode note";
    case "alert-episode-note":
      return "Alert episode note";
  }
}

export async function enqueueOfflineMutation(
  payload: OfflineMutationPayload,
): Promise<QueuedOfflineMutation> {
  await hydrateOfflineMutationQueue();
  idCounter += 1;
  const item: QueuedOfflineMutation = {
    id: `offline-${Date.now()}-${idCounter}`,
    createdAt: new Date().toISOString(),
    payload,
  };
  queueItems = [...queueItems, item];
  emitChange();
  await persistQueue();
  return item;
}

/**
 * Runs `executeFn` immediately when online, or enqueues `payload` for replay
 * on reconnect when offline or when a network-level failure occurs.
 *
 * Non-network errors (e.g., HTTP 400/403/500) are rethrown immediately.
 */
export async function executeOrQueueMutation(
  payload: OfflineMutationPayload,
  executeFn: () => Promise<void>,
): Promise<ExecuteOrQueueResult> {
  if (!networkOnline) {
    const item: QueuedOfflineMutation = await enqueueOfflineMutation(payload);
    return { status: "queued", item };
  }

  try {
    await executeFn();
    return { status: "completed" };
  } catch (err: unknown) {
    if (isOfflineOrNetworkError(err)) {
      const item: QueuedOfflineMutation = await enqueueOfflineMutation(payload);
      return { status: "queued", item };
    }
    throw err;
  }
}

export type OfflineMutationExecutor = (
  payload: OfflineMutationPayload,
) => Promise<void>;

let defaultExecutor: OfflineMutationExecutor | null = null;

export function setOfflineMutationExecutor(
  executor: OfflineMutationExecutor | null,
): void {
  defaultExecutor = executor;
}

async function invalidateQueriesForPayload(
  queryClient: QueryClient,
  payload: OfflineMutationPayload,
): Promise<void> {
  switch (payload.type) {
    case "incident-state-change":
      await Promise.allSettled([
        queryClient.invalidateQueries({
          queryKey: ["incident", payload.projectId, payload.incidentId],
        }),
        queryClient.invalidateQueries({
          queryKey: [
            "incident-state-timeline",
            payload.projectId,
            payload.incidentId,
          ],
        }),
        queryClient.invalidateQueries({
          queryKey: ["incident-feed", payload.projectId, payload.incidentId],
        }),
        queryClient.invalidateQueries({ queryKey: ["incidents"] }),
        queryClient.invalidateQueries({ queryKey: ["on-call-pass-on"] }),
        queryClient.invalidateQueries({ queryKey: ["oncall", "my-pages"] }),
      ]);
      return;
    case "alert-state-change":
      await Promise.allSettled([
        queryClient.invalidateQueries({
          queryKey: ["alert", payload.projectId, payload.alertId],
        }),
        queryClient.invalidateQueries({
          queryKey: [
            "alert-state-timeline",
            payload.projectId,
            payload.alertId,
          ],
        }),
        queryClient.invalidateQueries({
          queryKey: ["alert-feed", payload.projectId, payload.alertId],
        }),
        queryClient.invalidateQueries({ queryKey: ["alerts"] }),
        queryClient.invalidateQueries({ queryKey: ["on-call-pass-on"] }),
        queryClient.invalidateQueries({ queryKey: ["oncall", "my-pages"] }),
      ]);
      return;
    case "incident-episode-state-change":
      await Promise.allSettled([
        queryClient.invalidateQueries({
          queryKey: ["incident-episode", payload.projectId, payload.episodeId],
        }),
        queryClient.invalidateQueries({
          queryKey: [
            "incident-episode-state-timeline",
            payload.projectId,
            payload.episodeId,
          ],
        }),
        queryClient.invalidateQueries({
          queryKey: [
            "incident-episode-feed",
            payload.projectId,
            payload.episodeId,
          ],
        }),
        queryClient.invalidateQueries({ queryKey: ["incident-episodes"] }),
        queryClient.invalidateQueries({ queryKey: ["incidents"] }),
        queryClient.invalidateQueries({ queryKey: ["on-call-pass-on"] }),
        queryClient.invalidateQueries({ queryKey: ["oncall", "my-pages"] }),
      ]);
      return;
    case "alert-episode-state-change":
      await Promise.allSettled([
        queryClient.invalidateQueries({
          queryKey: ["alert-episode", payload.projectId, payload.episodeId],
        }),
        queryClient.invalidateQueries({
          queryKey: [
            "alert-episode-state-timeline",
            payload.projectId,
            payload.episodeId,
          ],
        }),
        queryClient.invalidateQueries({
          queryKey: [
            "alert-episode-feed",
            payload.projectId,
            payload.episodeId,
          ],
        }),
        queryClient.invalidateQueries({ queryKey: ["alert-episodes"] }),
        queryClient.invalidateQueries({ queryKey: ["alerts"] }),
        queryClient.invalidateQueries({ queryKey: ["on-call-pass-on"] }),
        queryClient.invalidateQueries({ queryKey: ["oncall", "my-pages"] }),
      ]);
      return;
    case "incident-note":
      await Promise.allSettled([
        queryClient.invalidateQueries({
          queryKey: [
            payload.isPublic ? "incident-public-notes" : "incident-notes",
            payload.projectId,
            payload.incidentId,
          ],
        }),
        queryClient.invalidateQueries({
          queryKey: ["incident-feed", payload.projectId, payload.incidentId],
        }),
      ]);
      return;
    case "alert-note":
      await Promise.allSettled([
        queryClient.invalidateQueries({
          queryKey: ["alert-notes", payload.projectId, payload.alertId],
        }),
        queryClient.invalidateQueries({
          queryKey: ["alert-feed", payload.projectId, payload.alertId],
        }),
      ]);
      return;
    case "incident-episode-note":
      await Promise.allSettled([
        queryClient.invalidateQueries({
          queryKey: [
            payload.isPublic
              ? "incident-episode-public-notes"
              : "incident-episode-notes",
            payload.projectId,
            payload.episodeId,
          ],
        }),
        queryClient.invalidateQueries({
          queryKey: [
            "incident-episode-feed",
            payload.projectId,
            payload.episodeId,
          ],
        }),
      ]);
      return;
    case "alert-episode-note":
      await Promise.allSettled([
        queryClient.invalidateQueries({
          queryKey: [
            "alert-episode-notes",
            payload.projectId,
            payload.episodeId,
          ],
        }),
        queryClient.invalidateQueries({
          queryKey: [
            "alert-episode-feed",
            payload.projectId,
            payload.episodeId,
          ],
        }),
      ]);
      return;
  }
}

export async function flushOfflineMutationQueue(options?: {
  queryClient?: QueryClient;
  executor?: (payload: OfflineMutationPayload) => Promise<void>;
}): Promise<void> {
  if (activeFlushPromise) {
    return activeFlushPromise;
  }

  const flushGeneration: number = queueGeneration;

  activeFlushPromise = (async (): Promise<void> => {
    await hydrateOfflineMutationQueue();

    if (
      flushGeneration !== queueGeneration ||
      !networkOnline ||
      queueItems.length === 0
    ) {
      return;
    }

    const runPayload: OfflineMutationExecutor | null =
      options?.executor ?? defaultExecutor;

    if (!runPayload) {
      return;
    }

    isFlushingQueue = true;
    waitingToRetryQueue = false;
    emitChange();

    try {
      while (
        flushGeneration === queueGeneration &&
        queueItems.length > 0 &&
        networkOnline
      ) {
        const next: QueuedOfflineMutation = queueItems[0]!;
        try {
          await runPayload(next.payload);
          if (flushGeneration !== queueGeneration) {
            break;
          }
          queueItems = queueItems.filter((entry: QueuedOfflineMutation) => {
            return entry.id !== next.id;
          });
          await persistQueue();
          if (options?.queryClient) {
            await invalidateQueriesForPayload(
              options.queryClient,
              next.payload,
            );
          }
          emitChange();
        } catch (err: unknown) {
          if (flushGeneration !== queueGeneration) {
            break;
          }
          if (isOfflineOrNetworkError(err)) {
            // Still unreachable while OS reports online: let the user tap to retry.
            waitingToRetryQueue = networkOnline;
            break;
          }

          /*
           * Server rejected the mutation (4xx/5xx): drop it so it won't wedge the queue,
           * and surface the server's friendly message to the responder.
           */
          queueItems = queueItems.filter((entry: QueuedOfflineMutation) => {
            return entry.id !== next.id;
          });
          lastRejectionNotice = {
            id: next.id,
            label: describePayload(next.payload),
            message: getFriendlyErrorMessage(err),
          };
          await persistQueue();
          if (options?.queryClient) {
            await invalidateQueriesForPayload(
              options.queryClient,
              next.payload,
            );
          }
          emitChange();
        }
      }
      if (queueItems.length === 0) {
        waitingToRetryQueue = false;
      }
    } finally {
      if (flushGeneration === queueGeneration) {
        isFlushingQueue = false;
        emitChange();
      }
      activeFlushPromise = null;
    }
  })();

  return activeFlushPromise;
}

export function dismissOfflineMutationRejection(): void {
  if (lastRejectionNotice !== null) {
    lastRejectionNotice = null;
    emitChange();
  }
}

export function clearOfflineMutationQueue(): void {
  queueGeneration += 1;
  queueItems = [];
  hydrated = true;
  hydrationPromise = null;
  isFlushingQueue = false;
  waitingToRetryQueue = false;
  lastRejectionNotice = null;
  emitChange();
  void AsyncStorage.removeItem(OFFLINE_MUTATION_QUEUE_KEY).catch((): void => {
    // Best-effort disk wipe.
  });
}

export function resetOfflineMutationQueueForTesting(): void {
  queueGeneration += 1;
  queueItems = [];
  hydrated = false;
  hydrationPromise = null;
  isFlushingQueue = false;
  waitingToRetryQueue = false;
  lastRejectionNotice = null;
  networkOnline = true;
  activeFlushPromise = null;
  idCounter = 0;
  emitChange();
}

export function getOfflineMutationQueueSnapshot(): OfflineMutationQueueSnapshot {
  return cachedSnapshot;
}

export function subscribeOfflineMutationQueue(
  listener: () => void,
): () => void {
  listeners.add(listener);
  return (): void => {
    listeners.delete(listener);
  };
}

export type OfflineQueueRecordKind =
  | "incident"
  | "alert"
  | "incident-episode"
  | "alert-episode";

export interface PendingOfflineNote {
  id: string;
  note: string;
  createdAt: string;
}

export function getPendingNotesForRecord(
  items: QueuedOfflineMutation[],
  kind: OfflineQueueRecordKind,
  recordId: string,
  options?: { isPublic?: boolean },
): PendingOfflineNote[] {
  const wantPublic: boolean = options?.isPublic ?? false;
  const result: PendingOfflineNote[] = [];

  for (const entry of items) {
    const p: OfflineMutationPayload = entry.payload;
    if (
      kind === "incident" &&
      p.type === "incident-note" &&
      p.incidentId === recordId &&
      Boolean(p.isPublic) === wantPublic
    ) {
      result.push({ id: entry.id, note: p.note, createdAt: entry.createdAt });
    } else if (
      kind === "alert" &&
      p.type === "alert-note" &&
      p.alertId === recordId &&
      !wantPublic
    ) {
      result.push({ id: entry.id, note: p.note, createdAt: entry.createdAt });
    } else if (
      kind === "incident-episode" &&
      p.type === "incident-episode-note" &&
      p.episodeId === recordId &&
      Boolean(p.isPublic) === wantPublic
    ) {
      result.push({ id: entry.id, note: p.note, createdAt: entry.createdAt });
    } else if (
      kind === "alert-episode" &&
      p.type === "alert-episode-note" &&
      p.episodeId === recordId &&
      !wantPublic
    ) {
      result.push({ id: entry.id, note: p.note, createdAt: entry.createdAt });
    }
  }

  return result.reverse();
}

export function hasPendingMutationForRecord(
  items: QueuedOfflineMutation[],
  kind: OfflineQueueRecordKind,
  recordId: string,
): boolean {
  return items.some((entry: QueuedOfflineMutation): boolean => {
    const p: OfflineMutationPayload = entry.payload;
    switch (kind) {
      case "incident":
        return (
          (p.type === "incident-state-change" || p.type === "incident-note") &&
          p.incidentId === recordId
        );
      case "alert":
        return (
          (p.type === "alert-state-change" || p.type === "alert-note") &&
          p.alertId === recordId
        );
      case "incident-episode":
        return (
          (p.type === "incident-episode-state-change" ||
            p.type === "incident-episode-note") &&
          p.episodeId === recordId
        );
      case "alert-episode":
        return (
          (p.type === "alert-episode-state-change" ||
            p.type === "alert-episode-note") &&
          p.episodeId === recordId
        );
      default:
        return false;
    }
  });
}

/**
 * Starts listening to NetInfo connectivity changes, hydrates any queued
 * actions persisted from a prior run, and flushes FIFO whenever online.
 */
export function startOfflineMutationSync(queryClient: QueryClient): () => void {
  let active: boolean = true;

  void hydrateOfflineMutationQueue().then(
    (items: QueuedOfflineMutation[]): void => {
      if (active && networkOnline && items.length > 0) {
        void flushOfflineMutationQueue({ queryClient });
      }
    },
  );

  let unsubscribe: (() => void) | null = null;

  if (typeof NetInfo?.addEventListener === "function") {
    unsubscribe = NetInfo.addEventListener((state: NetInfoState): void => {
      const online: boolean =
        (state.isConnected ?? true) && state.isInternetReachable !== false;
      const wasOffline: boolean = !networkOnline;
      setNetworkOnline(online);

      if (active && online && (wasOffline || queueItems.length > 0)) {
        void flushOfflineMutationQueue({ queryClient });
      }
    });
  }

  return (): void => {
    active = false;
    unsubscribe?.();
  };
}
