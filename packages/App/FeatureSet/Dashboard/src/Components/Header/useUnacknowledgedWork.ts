import {
  HEADER_COUNT_EVENT_TYPES,
  HEADER_COUNT_REFRESH_INTERVAL_IN_MS,
  HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS,
  HEADER_OWNER_EVENT_TYPES,
  listenToHeaderCountChanges,
  readHeaderCounts,
} from "./HeaderLiveCounts";
import {
  NOTHING_UNACKNOWLEDGED,
  UnacknowledgedWork,
  readUnacknowledgedWork,
} from "./UnacknowledgedWork";
import {
  ActiveRecordsView,
  getActiveRecordsModelType,
  getActiveRecordsQuery,
} from "../ActiveRecords/ActiveRecords";
import {
  getLiveProjectIds,
  getLiveProjectsKey,
} from "../../Utils/LiveProjects";
import AlertOwnerTeam from "Common/Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "Common/Models/DatabaseModels/AlertOwnerUser";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import Project from "Common/Models/DatabaseModels/Project";
import {
  BELL_KINDS,
  BellKind,
} from "Common/Types/Dashboard/DashboardHeaderCounts";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ModelEventType from "Common/Types/Realtime/ModelEventType";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import CoalescedRefresh from "Common/UI/Utils/CoalescedRefresh";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  MutableRefObject,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * WHAT NOBODY HAS ACKNOWLEDGED, KEPT UP TO DATE (UnacknowledgedWork.ts).
 *
 * The header's first request counts every kind along with the rest of the
 * bell (Header.tsx), and hands the answer here. From then on a change in any
 * of the person's projects reads the kinds that changed again, all in one
 * request, at most once every HEADER_COUNT_REFRESH_INTERVAL_IN_MS: a bulk
 * action that resolves thousands of alerts sends an event for every one.
 *
 * What moves without a word - an on-call shift that ends, an owner given in
 * a project that is not open - is caught by reading every kind again now and
 * then, while the page is on screen, and on coming back to it.
 */

/*
 * What says that somebody was given a record of a kind, or lost it. Heard in
 * the open project alone, to keep the rooms the header joins few; the owners
 * of an episode are announced to nobody.
 */
const OWNERS_ANNOUNCED: ReadonlyArray<[BellKind, { new (): BaseModel }]> = [
  [BellKind.Incidents, IncidentOwnerUser],
  [BellKind.Incidents, IncidentOwnerTeam],
  [BellKind.Alerts, AlertOwnerUser],
  [BellKind.Alerts, AlertOwnerTeam],
];

/*
 * One kind, counted by itself: from a server without the header's batched
 * counts. It does not say whose they are, so all of them are the reader's.
 */
const countAlone: (kind: BellKind) => Promise<JSONObject> = async (
  kind: BellKind,
): Promise<JSONObject> => {
  try {
    return {
      [`${kind}Count`]: await ModelAPI.count<BaseModel>({
        modelType: getActiveRecordsModelType(kind),
        query: getActiveRecordsQuery<BaseModel>(
          kind,
          ActiveRecordsView.NotAcknowledged,
        ),
        requestOptions: {
          isMultiTenantRequest: true,
        },
      }),
    };
  } catch {
    // What the bell last knew of the kind stays.
    return {};
  }
};

export interface UnacknowledgedWorkState {
  work: UnacknowledgedWork;
  /*
   * Starts a read made elsewhere, and returns what takes its answer in. An
   * answer to a read that started before the last one taken in is late: it
   * is left out, kind by kind.
   */
  startRead: () => (answer: JSONObject) => void;
  // Counts `kinds` one by one (countAlone).
  readAlone: (kinds: ReadonlyArray<BellKind>) => Promise<void>;
}

const useUnacknowledgedWork: (data: {
  projects: ReadonlyArray<Project>;
}) => UnacknowledgedWorkState = (data: {
  projects: ReadonlyArray<Project>;
}): UnacknowledgedWorkState => {
  const [work, setWork] = useState<UnacknowledgedWork>(NOTHING_UNACKNOWLEDGED);

  const lastReadRef: MutableRefObject<number> = useRef<number>(0);
  // The read each kind shown was taken in from.
  const takenInRef: MutableRefObject<Partial<Record<BellKind, number>>> =
    useRef<Partial<Record<BellKind, number>>>({});

  const startRead: () => (answer: JSONObject) => void = useCallback((): ((
    answer: JSONObject,
  ) => void) => {
    lastReadRef.current += 1;
    const read: number = lastReadRef.current;

    return (answer: JSONObject): void => {
      const counted: Partial<UnacknowledgedWork> =
        readUnacknowledgedWork(answer);

      for (const kind of BELL_KINDS) {
        if (read < (takenInRef.current[kind] || 0)) {
          delete counted[kind];
        } else if (counted[kind]) {
          takenInRef.current[kind] = read;
        }
      }

      setWork((shown: UnacknowledgedWork): UnacknowledgedWork => {
        return { ...shown, ...counted };
      });
    };
  }, []);

  const readAlone: (kinds: ReadonlyArray<BellKind>) => Promise<void> =
    useCallback(
      async (kinds: ReadonlyArray<BellKind>): Promise<void> => {
        const takeIn: (answer: JSONObject) => void = startRead();
        const answers: Array<JSONObject> = await Promise.all(
          kinds.map(countAlone),
        );

        takeIn(Object.assign({}, ...answers) as JSONObject);
      },
      [startRead],
    );

  // What changed since the last read, and the read that is asked for it.
  const changedRef: MutableRefObject<Set<BellKind>> = useRef<Set<BellKind>>(
    new Set<BellKind>(),
  );
  const refreshRef: MutableRefObject<CoalescedRefresh | null> =
    useRef<CoalescedRefresh | null>(null);

  const changed: (kinds: ReadonlyArray<BellKind>) => void = useCallback(
    (kinds: ReadonlyArray<BellKind>): void => {
      for (const kind of kinds) {
        changedRef.current.add(kind);
      }

      refreshRef.current?.request();
    },
    [],
  );

  useEffect(() => {
    const refresh: CoalescedRefresh = new CoalescedRefresh({
      minIntervalInMs: HEADER_COUNT_REFRESH_INTERVAL_IN_MS,
      refresh: async (): Promise<void> => {
        const kinds: Array<BellKind> = BELL_KINDS.filter(
          (kind: BellKind): boolean => {
            return changedRef.current.has(kind);
          },
        );
        changedRef.current.clear();

        const takeIn: (answer: JSONObject) => void = startRead();
        const answer: JSONObject | null = await readHeaderCounts({
          kinds: kinds,
        });

        if (answer) {
          takeIn(answer);
        } else {
          await readAlone(kinds);
        }
      },
    });

    refreshRef.current = refresh;

    return () => {
      refreshRef.current = null;
      refresh.stop();
    };
  }, [startRead, readAlone]);

  useVisibilityAwareInterval((): void => {
    changed(BELL_KINDS);
  }, HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS);

  // Hears the changes of some records in some projects, until it is let go.
  const listen: (
    heard: ReadonlyArray<[BellKind, { new (): BaseModel }]>,
    eventTypes: ReadonlyArray<ModelEventType>,
    projectIds: ReadonlyArray<string>,
  ) => () => void = (
    heard: ReadonlyArray<[BellKind, { new (): BaseModel }]>,
    eventTypes: ReadonlyArray<ModelEventType>,
    projectIds: ReadonlyArray<string>,
  ): (() => void) => {
    const stops: Array<() => void> = heard.map(
      ([kind, modelType]: [BellKind, { new (): BaseModel }]): (() => void) => {
        return listenToHeaderCountChanges({
          modelType: modelType,
          eventTypes: eventTypes,
          projectIds: projectIds,
          onChange: () => {
            changed([kind]);
          },
        });
      },
    );

    return (): void => {
      for (const stop of stops) {
        stop();
      }
    };
  };

  /*
   * The projects whose changes the counts hear: every project the person
   * belongs to, the open one first (Utils/LiveProjects). Read on every
   * render, so the projects loading after the header - the first page of a
   * session - and the project opened without a reload are heard; the rooms
   * are joined again only when the projects themselves change.
   */
  const openProjectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const projectIds: Array<string> = getLiveProjectIds({
    projects: data.projects,
    currentProjectId: openProjectId,
  });

  useEffect(() => {
    return listen(
      BELL_KINDS.map((kind: BellKind): [BellKind, { new (): BaseModel }] => {
        return [kind, getActiveRecordsModelType(kind)];
      }),
      HEADER_COUNT_EVENT_TYPES,
      projectIds,
    );
  }, [getLiveProjectsKey(projectIds)]);

  useEffect(() => {
    return listen(
      OWNERS_ANNOUNCED,
      HEADER_OWNER_EVENT_TYPES,
      getLiveProjectIds({ projects: [], currentProjectId: openProjectId }),
    );
  }, [openProjectId?.toString()]);

  return { work: work, startRead: startRead, readAlone: readAlone };
};

export default useUnacknowledgedWork;
