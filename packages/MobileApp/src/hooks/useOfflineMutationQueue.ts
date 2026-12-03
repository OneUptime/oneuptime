import { useCallback, useSyncExternalStore } from "react";
import {
  dismissOfflineMutationRejection,
  flushOfflineMutationQueue,
  getOfflineMutationQueueSnapshot,
  getPendingNotesForRecord,
  hasPendingMutationForRecord,
  subscribeOfflineMutationQueue,
  type OfflineMutationQueueSnapshot,
  type OfflineMutationRejection,
  type OfflineQueueRecordKind,
  type PendingOfflineNote,
  type QueuedOfflineMutation,
} from "../api/offlineMutationQueue";
import { queryClient } from "../api/queryClient";

export interface UseOfflineMutationQueueResult {
  items: QueuedOfflineMutation[];
  queuedCount: number;
  isFlushing: boolean;
  waitingToRetry: boolean;
  lastRejection: OfflineMutationRejection | null;
  dismissRejection: () => void;
  retryFlush: () => void;
  hasPendingForRecord: (
    kind: OfflineQueueRecordKind,
    recordId: string,
  ) => boolean;
  getPendingNotesForRecord: (
    kind: OfflineQueueRecordKind,
    recordId: string,
    options?: { isPublic?: boolean },
  ) => PendingOfflineNote[];
}

export function useOfflineMutationQueue(): UseOfflineMutationQueueResult {
  const snapshot: OfflineMutationQueueSnapshot = useSyncExternalStore(
    subscribeOfflineMutationQueue,
    getOfflineMutationQueueSnapshot,
    getOfflineMutationQueueSnapshot,
  );

  const hasPendingForRecord: (
    kind: OfflineQueueRecordKind,
    recordId: string,
  ) => boolean = useCallback(
    (kind: OfflineQueueRecordKind, recordId: string): boolean => {
      return hasPendingMutationForRecord(snapshot.items, kind, recordId);
    },
    [snapshot.items],
  );

  const getPendingNotes: (
    kind: OfflineQueueRecordKind,
    recordId: string,
    options?: { isPublic?: boolean },
  ) => PendingOfflineNote[] = useCallback(
    (
      kind: OfflineQueueRecordKind,
      recordId: string,
      options?: { isPublic?: boolean },
    ): PendingOfflineNote[] => {
      return getPendingNotesForRecord(snapshot.items, kind, recordId, options);
    },
    [snapshot.items],
  );

  const retryFlush: () => void = useCallback((): void => {
    void flushOfflineMutationQueue({ queryClient });
  }, []);

  return {
    items: snapshot.items,
    queuedCount: snapshot.items.length,
    isFlushing: snapshot.isFlushing,
    waitingToRetry: snapshot.waitingToRetry,
    lastRejection: snapshot.lastRejection,
    dismissRejection: dismissOfflineMutationRejection,
    retryFlush,
    hasPendingForRecord,
    getPendingNotesForRecord: getPendingNotes,
  };
}
