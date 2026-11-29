import { useCallback, useSyncExternalStore } from "react";
import {
  dismissOfflineMutationRejection,
  getOfflineMutationQueueSnapshot,
  hasPendingMutationForRecord,
  subscribeOfflineMutationQueue,
  type OfflineMutationQueueSnapshot,
  type OfflineMutationRejection,
  type QueuedOfflineMutation,
} from "../api/offlineMutationQueue";

export interface UseOfflineMutationQueueResult {
  items: QueuedOfflineMutation[];
  queuedCount: number;
  isFlushing: boolean;
  lastRejection: OfflineMutationRejection | null;
  dismissRejection: () => void;
  hasPendingForRecord: (
    kind: "incident" | "alert",
    recordId: string,
  ) => boolean;
}

export function useOfflineMutationQueue(): UseOfflineMutationQueueResult {
  const snapshot: OfflineMutationQueueSnapshot = useSyncExternalStore(
    subscribeOfflineMutationQueue,
    getOfflineMutationQueueSnapshot,
    getOfflineMutationQueueSnapshot,
  );

  const hasPendingForRecord: (
    kind: "incident" | "alert",
    recordId: string,
  ) => boolean = useCallback(
    (kind: "incident" | "alert", recordId: string): boolean => {
      return hasPendingMutationForRecord(snapshot.items, kind, recordId);
    },
    [snapshot.items],
  );

  return {
    items: snapshot.items,
    queuedCount: snapshot.items.length,
    isFlushing: snapshot.isFlushing,
    lastRejection: snapshot.lastRejection,
    dismissRejection: dismissOfflineMutationRejection,
    hasPendingForRecord,
  };
}
