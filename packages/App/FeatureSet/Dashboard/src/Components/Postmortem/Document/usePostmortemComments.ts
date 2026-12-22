import IncidentPostmortemComment from "Common/Models/DatabaseModels/IncidentPostmortemComment";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import ModelEventType from "Common/Types/Realtime/ModelEventType";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Realtime from "Common/UI/Utils/Realtime";
import {
  MutableRefObject,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * AN INCIDENT'S POSTMORTEM COMMENTS, KEPT CURRENT (#12073).
 *
 * Read once, then again whenever anyone writes, edits, resolves or deletes
 * a comment of the project - the realtime event names the comment, not its
 * incident, so the list is read again and is the truth either way. Reads that
 * arrive while one is on its way are folded into one more read after it.
 */

// The most comments a postmortem shows: a long discussion still fits.
export const MAX_POSTMORTEM_COMMENTS: number = 500;

export interface PostmortemCommentsState {
  comments: Array<IncidentPostmortemComment>;
  hasLoaded: boolean;
  error: string;
  reload: () => Promise<void>;
}

export const POSTMORTEM_COMMENT_SELECT: Record<string, unknown> = {
  _id: true,
  incidentId: true,
  threadId: true,
  note: true,
  quotedText: true,
  mentionedUserIds: true,
  isResolved: true,
  resolvedAt: true,
  resolvedByUser: { _id: true, name: true, email: true },
  editedAt: true,
  createdAt: true,
  createdByUserId: true,
  createdByUser: { _id: true, name: true, email: true },
};

const usePostmortemComments: (data: {
  projectId: ObjectID | null;
  incidentId: ObjectID;
}) => PostmortemCommentsState = (data: {
  projectId: ObjectID | null;
  incidentId: ObjectID;
}): PostmortemCommentsState => {
  const [comments, setComments] = useState<Array<IncidentPostmortemComment>>(
    [],
  );
  const [hasLoaded, setHasLoaded] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const isReading: MutableRefObject<boolean> = useRef<boolean>(false);
  const isReadAgainWanted: MutableRefObject<boolean> = useRef<boolean>(false);

  const reload: () => Promise<void> = useCallback(async (): Promise<void> => {
    if (isReading.current) {
      isReadAgainWanted.current = true;
      return;
    }

    isReading.current = true;

    try {
      do {
        isReadAgainWanted.current = false;

        const result: ListResult<IncidentPostmortemComment> =
          await ModelAPI.getList<IncidentPostmortemComment>({
            modelType: IncidentPostmortemComment,
            query: { incidentId: data.incidentId },
            select: POSTMORTEM_COMMENT_SELECT as never,
            sort: { createdAt: SortOrder.Ascending },
            skip: 0,
            limit: MAX_POSTMORTEM_COMMENTS,
          });

        setComments(result.data);
        setError("");
      } while (isReadAgainWanted.current);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      isReading.current = false;
      setHasLoaded(true);
    }
  }, [data.incidentId.toString()]);

  useEffect(() => {
    void reload();
  }, [reload]);

  useEffect(() => {
    if (!data.projectId || !Realtime.isStarted()) {
      return;
    }

    const stops: Array<() => void> = [
      ModelEventType.Create,
      ModelEventType.Update,
      ModelEventType.Delete,
    ].map((eventType: ModelEventType): (() => void) => {
      return Realtime.listenToModelEvent<IncidentPostmortemComment>(
        {
          modelType: IncidentPostmortemComment,
          eventType: eventType,
          tenantId: data.projectId!,
        },
        (): void => {
          void reload();
        },
      );
    });

    return (): void => {
      for (const stop of stops) {
        stop();
      }
    };
  }, [data.projectId?.toString(), reload]);

  return {
    comments: comments,
    hasLoaded: hasLoaded,
    error: error,
    reload: reload,
  };
};

export default usePostmortemComments;
