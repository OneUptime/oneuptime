import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentInternalNote from "Common/Models/DatabaseModels/IncidentInternalNote";
import IncidentPublicNote from "Common/Models/DatabaseModels/IncidentPublicNote";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ModelEventType from "Common/Types/Realtime/ModelEventType";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Realtime from "Common/UI/Utils/Realtime";
import { useEffect, useState } from "react";

/*
 * WHAT THE POSTMORTEM IS WRITTEN FROM (#12075): the incident - its number
 * and title, when it was declared, its severity and state, the
 * postmortem's status and what it said when last written back - the
 * project's incident states, and the incident's
 * state timeline, for the key facts; and, read only when someone inserts the
 * incident's timeline, its notes.
 *
 * Read again whenever the incident changes (its realtime events, for this
 * one incident alone): it is resolved while the postmortem is written, or
 * the postmortem's status moves by itself once it is written back.
 */

export interface PostmortemIncidentFacts {
  incident: Incident | null;
  states: Array<IncidentState>;
  timelines: Array<IncidentStateTimeline>;
  hasLoaded: boolean;
}

const usePostmortemIncidentFacts: (data: {
  projectId: ObjectID | null;
  incidentId: ObjectID;
  refreshToken: string;
}) => PostmortemIncidentFacts = (data: {
  projectId: ObjectID | null;
  incidentId: ObjectID;
  refreshToken: string;
}): PostmortemIncidentFacts => {
  const [facts, setFacts] = useState<PostmortemIncidentFacts>({
    incident: null,
    states: [],
    timelines: [],
    hasLoaded: false,
  });
  // Bumped by the incident's realtime events: the facts are read again.
  const [changeCount, setChangeCount] = useState<number>(0);

  useEffect(() => {
    if (!data.projectId || !Realtime.isStarted()) {
      return;
    }

    return Realtime.listenToModelEvent<Incident>(
      {
        modelType: Incident,
        eventType: ModelEventType.Update,
        tenantId: data.projectId,
        modelId: data.incidentId,
      },
      (): void => {
        setChangeCount((count: number): number => {
          return count + 1;
        });
      },
    );
  }, [data.incidentId.toString(), data.projectId?.toString()]);

  useEffect(() => {
    let isCurrent: boolean = true;

    const read: () => Promise<void> = async (): Promise<void> => {
      try {
        const [incident, states, timelines]: [
          Incident | null,
          ListResult<IncidentState>,
          ListResult<IncidentStateTimeline>,
        ] = await Promise.all([
          ModelAPI.getItem<Incident>({
            modelType: Incident,
            id: data.incidentId,
            select: {
              _id: true,
              incidentNumber: true,
              // The incident a postmortem written full screen names in its bar (#12705).
              incidentNumberWithPrefix: true,
              title: true,
              declaredAt: true,
              createdAt: true,
              incidentSeverity: { _id: true, name: true, color: true },
              currentIncidentState: { _id: true, name: true, color: true },
              postmortemStatusId: true,
              postmortemNote: true,
            },
          }),
          ModelAPI.getList<IncidentState>({
            modelType: IncidentState,
            query: data.projectId ? { projectId: data.projectId } : {},
            select: {
              _id: true,
              name: true,
              color: true,
              order: true,
              isAcknowledgedState: true,
              isResolvedState: true,
            },
            sort: { order: SortOrder.Ascending },
            skip: 0,
            limit: 100,
          }),
          ModelAPI.getList<IncidentStateTimeline>({
            modelType: IncidentStateTimeline,
            query: { incidentId: data.incidentId },
            select: {
              _id: true,
              startsAt: true,
              incidentStateId: true,
              incidentState: { _id: true, name: true },
            },
            sort: { startsAt: SortOrder.Ascending },
            skip: 0,
            limit: 200,
          }),
        ]);

        if (isCurrent) {
          setFacts({
            incident: incident,
            states: states.data,
            timelines: timelines.data,
            hasLoaded: true,
          });
        }
      } catch {
        // Facts beside the postmortem; the postmortem works without them.
        if (isCurrent) {
          setFacts(
            (current: PostmortemIncidentFacts): PostmortemIncidentFacts => {
              return { ...current, hasLoaded: true };
            },
          );
        }
      }
    };

    void read();

    return (): void => {
      isCurrent = false;
    };
  }, [
    data.incidentId.toString(),
    data.projectId?.toString(),
    data.refreshToken,
    changeCount,
  ]);

  return facts;
};

export interface PostmortemIncidentNote {
  at: Date;
  note: string;
  isPublic: boolean;
}

// The incident's notes, for its timeline: the oldest first.
export const readIncidentNotes: (
  incidentId: ObjectID,
) => Promise<Array<PostmortemIncidentNote>> = async (
  incidentId: ObjectID,
): Promise<Array<PostmortemIncidentNote>> => {
  const [internal, published]: [
    ListResult<IncidentInternalNote>,
    ListResult<IncidentPublicNote>,
  ] = await Promise.all([
    ModelAPI.getList<IncidentInternalNote>({
      modelType: IncidentInternalNote,
      query: { incidentId: incidentId },
      select: { _id: true, note: true, createdAt: true },
      sort: { createdAt: SortOrder.Ascending },
      skip: 0,
      limit: 100,
    }),
    ModelAPI.getList<IncidentPublicNote>({
      modelType: IncidentPublicNote,
      query: { incidentId: incidentId },
      select: { _id: true, note: true, createdAt: true, postedAt: true },
      sort: { createdAt: SortOrder.Ascending },
      skip: 0,
      limit: 100,
    }),
  ]);

  return [
    ...internal.data.map(
      (note: IncidentInternalNote): PostmortemIncidentNote => {
        return {
          at: new Date(note.createdAt!),
          note: note.note || "",
          isPublic: false,
        };
      },
    ),
    ...published.data.map(
      (note: IncidentPublicNote): PostmortemIncidentNote => {
        return {
          at: new Date(note.postedAt || note.createdAt!),
          note: note.note || "",
          isPublic: true,
        };
      },
    ),
  ];
};

export default usePostmortemIncidentFacts;
