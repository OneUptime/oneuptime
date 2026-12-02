import AlertInternalNoteService from "../../Services/AlertInternalNoteService";
import AlertService from "../../Services/AlertService";
import AlertStateService from "../../Services/AlertStateService";
import AlertStateTimelineService from "../../Services/AlertStateTimelineService";
import IncidentInternalNoteService from "../../Services/IncidentInternalNoteService";
import IncidentService from "../../Services/IncidentService";
import IncidentStateService from "../../Services/IncidentStateService";
import IncidentStateTimelineService from "../../Services/IncidentStateTimelineService";
import ScheduledMaintenanceInternalNoteService from "../../Services/ScheduledMaintenanceInternalNoteService";
import ScheduledMaintenanceService from "../../Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../../Services/ScheduledMaintenanceStateService";
import ScheduledMaintenanceStateTimelineService from "../../Services/ScheduledMaintenanceStateTimelineService";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertInternalNote from "../../../Models/DatabaseModels/AlertInternalNote";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentInternalNote from "../../../Models/DatabaseModels/IncidentInternalNote";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceInternalNote from "../../../Models/DatabaseModels/ScheduledMaintenanceInternalNote";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "../../../Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  FORM_FOLLOW_UP_STATE_CHANGE_LIMIT,
  FormFollowUpStateList,
  PublicFormRequestState,
  PublicFormRequestStateChange,
} from "../../../Types/Form/FormFollowUp";
import FormTargetType from "../../../Types/Form/FormTargetType";
import ObjectID from "../../../Types/ObjectID";
import { StateListType } from "../../../Utils/StateListType";

/*
 * THE RECORDS A FOLLOW-UP IS ABOUT (Common/Types/Form/FormFollowUp): an
 * incident, an alert or a scheduled maintenance event, each read and
 * written through its own services, so the rules of the record - who may
 * read it, private incidents, label grants - are the rules of its
 * follow-up conversation too.
 *
 *  - findReadable / findUpdatable read the record as the caller: null, or a
 *    NotAuthorized refusal, for somebody who may not read it - or edit it.
 *  - assertMayReadNotes reads the record's private notes as the caller, and
 *    throws the services' refusal for somebody who may not: the
 *    conversation is on those notes.
 *  - addNoteAs writes a private note as the caller - a responder's reply -
 *    held to every rule a note written on the record's page is.
 *  - readFacts reads, as root, what the people following the request are
 *    told about the record: its state's name and color, whether it is
 *    over, and its number - or null once the record is gone.
 *  - readState reads, as root, one state of the record's list the way
 *    readFacts reads the record's own: the state a change moved it into,
 *    which the people following are emailed (FormFollowUp.
 *    tellOfStateChange) - or null for a state that is gone.
 *  - readStateChanges reads, as root, every state the record moved into
 *    after the one it was created in, oldest first - the latest
 *    FORM_FOLLOW_UP_STATE_CHANGE_LIMIT of them - from its state timeline,
 *    the one record of its moves: a row filled in back in the timeline, or
 *    deleted from it, reads as the timeline does.
 *
 * Whether a state is over is decided once for each list, by its own rule
 * (isClosedState), for readFacts and readState alike.
 *
 * Keyed by FormTargetType, so a new target is a compile error here until it
 * says how its records are read.
 */

export interface FormFollowUpRecordKind {
  findReadable: (data: {
    id: ObjectID;
    props: DatabaseCommonInteractionProps;
  }) => Promise<{ id?: ObjectID | null | undefined } | null>;
  findUpdatable: (data: {
    id: ObjectID;
    props: DatabaseCommonInteractionProps;
  }) => Promise<{ id?: ObjectID | null | undefined } | null>;
  assertMayReadNotes: (data: {
    id: ObjectID;
    props: DatabaseCommonInteractionProps;
  }) => Promise<void>;
  addNoteAs: (data: {
    id: ObjectID;
    projectId: ObjectID;
    note: string;
    props: DatabaseCommonInteractionProps;
  }) => Promise<void>;
  readFacts: (id: ObjectID) => Promise<FormFollowUpRecordFacts | null>;
  readState: (data: {
    projectId: ObjectID;
    stateId: ObjectID;
  }) => Promise<PublicFormRequestState | null>;
  readStateChanges: (
    id: ObjectID,
  ) => Promise<Array<PublicFormRequestStateChange>>;
}

/*
 * What the people following a request are told about its record: its
 * state, and its number as the project shows it ("INC-42").
 */
export interface FormFollowUpRecordFacts {
  state: PublicFormRequestState | null;
  reference?: string | undefined;
}

// A record's number as the project shows it: its prefixed number, else #n.
const getReference: (data: {
  withPrefix?: string | undefined;
  number?: number | undefined;
}) => string | undefined = (data: {
  withPrefix?: string | undefined;
  number?: number | undefined;
}): string | undefined => {
  const withPrefix: string = (data.withPrefix || "").trim();

  if (withPrefix) {
    return withPrefix;
  }

  return typeof data.number === "number" ? `#${data.number}` : undefined;
};

type StateLike = {
  name?: string | undefined;
  color?: { toString(): string } | undefined;
};

// A colour the request's page may draw, as a state's colour is kept.
const STATE_COLOR: RegExp = /^#[0-9a-f]{6}$/i;

// A state as the people following the request read it.
const toRequestState: (data: {
  state: StateLike | undefined;
  list: FormFollowUpStateList;
  isClosed: boolean;
}) => PublicFormRequestState | null = (data: {
  state: StateLike | undefined;
  list: FormFollowUpStateList;
  isClosed: boolean;
}): PublicFormRequestState | null => {
  const name: string = (data.state?.name || "").trim();

  if (!name) {
    return null;
  }

  const state: PublicFormRequestState = {
    name: name,
    list: data.list,
    isClosed: data.isClosed,
  };

  const color: string = data.state?.color ? data.state.color.toString() : "";

  if (STATE_COLOR.test(color)) {
    state.color = color.toLowerCase();
  }

  return state;
};

// One row of a record's state timeline, as readStateChanges reads it.
interface StateTimelineRow {
  id?: ObjectID | null | undefined;
  startsAt?: Date | undefined;
  state?: StateLike | undefined;
}

/*
 * A record's moves into another state, from its timeline read newest first
 * and one row past FORM_FOLLOW_UP_STATE_CHANGE_LIMIT: oldest first, without
 * the oldest row read. When the whole timeline was read, that row is the
 * state the record was created in, which is no move; when it was not, it is
 * the one past the limit. A row whose state or time cannot be read - its
 * state deleted since - is left out.
 */
const toStateChanges: (data: {
  rows: Array<StateTimelineRow>;
  list: FormFollowUpStateList;
}) => Array<PublicFormRequestStateChange> = (data: {
  rows: Array<StateTimelineRow>;
  list: FormFollowUpStateList;
}): Array<PublicFormRequestStateChange> => {
  const changes: Array<PublicFormRequestStateChange> = [];

  for (const row of [...data.rows].reverse().slice(1)) {
    const name: string = (row.state?.name || "").trim();
    const id: string = row.id ? row.id.toString() : "";
    const startsAt: Date | undefined = row.startsAt
      ? new Date(row.startsAt)
      : undefined;

    if (!name || !id || !startsAt || Number.isNaN(startsAt.getTime())) {
      continue;
    }

    const change: PublicFormRequestStateChange = {
      id: id,
      changedAt: startsAt.toISOString(),
      name: name,
      list: data.list,
    };

    const color: string = row.state?.color ? row.state.color.toString() : "";

    if (STATE_COLOR.test(color)) {
      change.color = color.toLowerCase();
    }

    changes.push(change);
  }

  return changes;
};

/*
 * Whether a state is over, by each list's own rule - never by a flag read
 * on its own:
 *
 *  - an incident's or an alert's when the project's rule says it is
 *    resolved (Common/Utils/ResolvedState): a state of the project's own
 *    placed after Resolved ("Closed") too;
 *  - a maintenance event's when the project's events are over in it
 *    (ScheduledMaintenanceStartUtil.hasEnded): ended, completed, or a state
 *    of the project's own after Ended ("Reviewing").
 */
const isClosedIncidentState: (data: {
  projectId: ObjectID;
  stateId: ObjectID;
}) => Promise<boolean> = async (data: {
  projectId: ObjectID;
  stateId: ObjectID;
}): Promise<boolean> => {
  return await IncidentStateService.isResolvedIncidentState({
    projectId: data.projectId,
    incidentStateId: data.stateId,
  });
};

const isClosedAlertState: (data: {
  projectId: ObjectID;
  stateId: ObjectID;
}) => Promise<boolean> = async (data: {
  projectId: ObjectID;
  stateId: ObjectID;
}): Promise<boolean> => {
  return await AlertStateService.isResolvedAlertState({
    projectId: data.projectId,
    alertStateId: data.stateId,
  });
};

const isClosedScheduledMaintenanceState: (data: {
  projectId: ObjectID;
  stateId: ObjectID;
}) => Promise<boolean> = async (data: {
  projectId: ObjectID;
  stateId: ObjectID;
}): Promise<boolean> => {
  return (
    await ScheduledMaintenanceStateService.getOverScheduledMaintenanceStateIds(
      data.projectId,
    )
  ).some((overId: ObjectID): boolean => {
    return overId.toString() === data.stateId.toString();
  });
};

const RECORD_KINDS: Record<FormTargetType, FormFollowUpRecordKind> = {
  [FormTargetType.Incident]: {
    findReadable: async (data: {
      id: ObjectID;
      props: DatabaseCommonInteractionProps;
    }): Promise<Incident | null> => {
      return await IncidentService.findOneById({
        id: data.id,
        select: { _id: true },
        props: data.props,
      });
    },
    findUpdatable: async (data: {
      id: ObjectID;
      props: DatabaseCommonInteractionProps;
    }): Promise<Incident | null> => {
      return await IncidentService.findOneUpdatableById({
        id: data.id,
        select: { _id: true },
        props: data.props,
      });
    },
    assertMayReadNotes: async (data: {
      id: ObjectID;
      props: DatabaseCommonInteractionProps;
    }): Promise<void> => {
      await IncidentInternalNoteService.findBy({
        query: { incidentId: data.id },
        select: { _id: true },
        limit: 1,
        skip: 0,
        props: data.props,
      });
    },
    addNoteAs: async (data: {
      id: ObjectID;
      projectId: ObjectID;
      note: string;
      props: DatabaseCommonInteractionProps;
    }): Promise<void> => {
      const note: IncidentInternalNote = new IncidentInternalNote();
      note.projectId = data.projectId;
      note.incidentId = data.id;
      note.note = data.note;

      await IncidentInternalNoteService.create({
        data: note,
        props: data.props,
      });
    },
    readFacts: async (
      id: ObjectID,
    ): Promise<FormFollowUpRecordFacts | null> => {
      const incident: Incident | null = await IncidentService.findOneById({
        id: id,
        select: {
          projectId: true,
          incidentNumber: true,
          incidentNumberWithPrefix: true,
          currentIncidentStateId: true,
          currentIncidentState: {
            name: true,
            color: true,
          },
        },
        props: { isRoot: true },
      });

      if (!incident) {
        return null;
      }

      // Resolved by the project's own rule, a state placed after Resolved too.
      const isClosed: boolean =
        incident.projectId && incident.currentIncidentStateId
          ? await isClosedIncidentState({
              projectId: incident.projectId,
              stateId: incident.currentIncidentStateId,
            })
          : false;

      return {
        state: toRequestState({
          state: incident.currentIncidentState,
          list: StateListType.IncidentState,
          isClosed: isClosed,
        }),
        reference: getReference({
          withPrefix: incident.incidentNumberWithPrefix,
          number: incident.incidentNumber,
        }),
      };
    },
    readState: async (data: {
      projectId: ObjectID;
      stateId: ObjectID;
    }): Promise<PublicFormRequestState | null> => {
      const state: IncidentState | null = await IncidentStateService.findOneBy(
        {
          query: { _id: data.stateId.toString(), projectId: data.projectId },
          select: { name: true, color: true },
          props: { isRoot: true },
        },
      );

      if (!state) {
        return null;
      }

      return toRequestState({
        state: state,
        list: StateListType.IncidentState,
        isClosed: await isClosedIncidentState(data),
      });
    },
    readStateChanges: async (
      id: ObjectID,
    ): Promise<Array<PublicFormRequestStateChange>> => {
      const rows: Array<IncidentStateTimeline> =
        await IncidentStateTimelineService.findBy({
          query: { incidentId: id },
          select: {
            _id: true,
            startsAt: true,
            incidentState: { name: true, color: true },
          },
          sort: { startsAt: SortOrder.Descending },
          limit: FORM_FOLLOW_UP_STATE_CHANGE_LIMIT + 1,
          skip: 0,
          props: { isRoot: true },
        });

      return toStateChanges({
        rows: rows.map((row: IncidentStateTimeline): StateTimelineRow => {
          return {
            id: row.id,
            startsAt: row.startsAt,
            state: row.incidentState,
          };
        }),
        list: StateListType.IncidentState,
      });
    },
  },
  [FormTargetType.Alert]: {
    findReadable: async (data: {
      id: ObjectID;
      props: DatabaseCommonInteractionProps;
    }): Promise<Alert | null> => {
      return await AlertService.findOneById({
        id: data.id,
        select: { _id: true },
        props: data.props,
      });
    },
    findUpdatable: async (data: {
      id: ObjectID;
      props: DatabaseCommonInteractionProps;
    }): Promise<Alert | null> => {
      return await AlertService.findOneUpdatableById({
        id: data.id,
        select: { _id: true },
        props: data.props,
      });
    },
    assertMayReadNotes: async (data: {
      id: ObjectID;
      props: DatabaseCommonInteractionProps;
    }): Promise<void> => {
      await AlertInternalNoteService.findBy({
        query: { alertId: data.id },
        select: { _id: true },
        limit: 1,
        skip: 0,
        props: data.props,
      });
    },
    addNoteAs: async (data: {
      id: ObjectID;
      projectId: ObjectID;
      note: string;
      props: DatabaseCommonInteractionProps;
    }): Promise<void> => {
      const note: AlertInternalNote = new AlertInternalNote();
      note.projectId = data.projectId;
      note.alertId = data.id;
      note.note = data.note;

      await AlertInternalNoteService.create({
        data: note,
        props: data.props,
      });
    },
    readFacts: async (
      id: ObjectID,
    ): Promise<FormFollowUpRecordFacts | null> => {
      const alert: Alert | null = await AlertService.findOneById({
        id: id,
        select: {
          projectId: true,
          alertNumber: true,
          alertNumberWithPrefix: true,
          currentAlertStateId: true,
          currentAlertState: {
            name: true,
            color: true,
          },
        },
        props: { isRoot: true },
      });

      if (!alert) {
        return null;
      }

      // Resolved by the project's own rule, a state placed after Resolved too.
      const isClosed: boolean =
        alert.projectId && alert.currentAlertStateId
          ? await isClosedAlertState({
              projectId: alert.projectId,
              stateId: alert.currentAlertStateId,
            })
          : false;

      return {
        state: toRequestState({
          state: alert.currentAlertState,
          list: StateListType.AlertState,
          isClosed: isClosed,
        }),
        reference: getReference({
          withPrefix: alert.alertNumberWithPrefix,
          number: alert.alertNumber,
        }),
      };
    },
    readState: async (data: {
      projectId: ObjectID;
      stateId: ObjectID;
    }): Promise<PublicFormRequestState | null> => {
      const state: AlertState | null = await AlertStateService.findOneBy({
        query: { _id: data.stateId.toString(), projectId: data.projectId },
        select: { name: true, color: true },
        props: { isRoot: true },
      });

      if (!state) {
        return null;
      }

      return toRequestState({
        state: state,
        list: StateListType.AlertState,
        isClosed: await isClosedAlertState(data),
      });
    },
    readStateChanges: async (
      id: ObjectID,
    ): Promise<Array<PublicFormRequestStateChange>> => {
      const rows: Array<AlertStateTimeline> =
        await AlertStateTimelineService.findBy({
          query: { alertId: id },
          select: {
            _id: true,
            startsAt: true,
            alertState: { name: true, color: true },
          },
          sort: { startsAt: SortOrder.Descending },
          limit: FORM_FOLLOW_UP_STATE_CHANGE_LIMIT + 1,
          skip: 0,
          props: { isRoot: true },
        });

      return toStateChanges({
        rows: rows.map((row: AlertStateTimeline): StateTimelineRow => {
          return {
            id: row.id,
            startsAt: row.startsAt,
            state: row.alertState,
          };
        }),
        list: StateListType.AlertState,
      });
    },
  },
  [FormTargetType.ScheduledMaintenance]: {
    findReadable: async (data: {
      id: ObjectID;
      props: DatabaseCommonInteractionProps;
    }): Promise<ScheduledMaintenance | null> => {
      return await ScheduledMaintenanceService.findOneById({
        id: data.id,
        select: { _id: true },
        props: data.props,
      });
    },
    findUpdatable: async (data: {
      id: ObjectID;
      props: DatabaseCommonInteractionProps;
    }): Promise<ScheduledMaintenance | null> => {
      return await ScheduledMaintenanceService.findOneUpdatableById({
        id: data.id,
        select: { _id: true },
        props: data.props,
      });
    },
    assertMayReadNotes: async (data: {
      id: ObjectID;
      props: DatabaseCommonInteractionProps;
    }): Promise<void> => {
      await ScheduledMaintenanceInternalNoteService.findBy({
        query: { scheduledMaintenanceId: data.id },
        select: { _id: true },
        limit: 1,
        skip: 0,
        props: data.props,
      });
    },
    addNoteAs: async (data: {
      id: ObjectID;
      projectId: ObjectID;
      note: string;
      props: DatabaseCommonInteractionProps;
    }): Promise<void> => {
      const note: ScheduledMaintenanceInternalNote =
        new ScheduledMaintenanceInternalNote();
      note.projectId = data.projectId;
      note.scheduledMaintenanceId = data.id;
      note.note = data.note;

      await ScheduledMaintenanceInternalNoteService.create({
        data: note,
        props: data.props,
      });
    },
    readFacts: async (
      id: ObjectID,
    ): Promise<FormFollowUpRecordFacts | null> => {
      const event: ScheduledMaintenance | null =
        await ScheduledMaintenanceService.findOneById({
          id: id,
          select: {
            projectId: true,
            scheduledMaintenanceNumber: true,
            scheduledMaintenanceNumberWithPrefix: true,
            currentScheduledMaintenanceStateId: true,
            currentScheduledMaintenanceState: {
              name: true,
              color: true,
            },
          },
          props: { isRoot: true },
        });

      if (!event) {
        return null;
      }

      /*
       * Over by the project's own rule (ScheduledMaintenanceStartUtil.
       * hasEnded): ended, completed, or a state of its own after Ended.
       */
      const stateId: ObjectID | undefined =
        event.currentScheduledMaintenanceStateId;
      const isClosed: boolean =
        event.projectId && stateId
          ? await isClosedScheduledMaintenanceState({
              projectId: event.projectId,
              stateId: stateId,
            })
          : false;

      return {
        state: toRequestState({
          state: event.currentScheduledMaintenanceState,
          list: StateListType.ScheduledMaintenanceState,
          isClosed: isClosed,
        }),
        reference: getReference({
          withPrefix: event.scheduledMaintenanceNumberWithPrefix,
          number: event.scheduledMaintenanceNumber,
        }),
      };
    },
    readState: async (data: {
      projectId: ObjectID;
      stateId: ObjectID;
    }): Promise<PublicFormRequestState | null> => {
      const state: ScheduledMaintenanceState | null =
        await ScheduledMaintenanceStateService.findOneBy({
          query: { _id: data.stateId.toString(), projectId: data.projectId },
          select: { name: true, color: true },
          props: { isRoot: true },
        });

      if (!state) {
        return null;
      }

      return toRequestState({
        state: state,
        list: StateListType.ScheduledMaintenanceState,
        isClosed: await isClosedScheduledMaintenanceState(data),
      });
    },
    readStateChanges: async (
      id: ObjectID,
    ): Promise<Array<PublicFormRequestStateChange>> => {
      const rows: Array<ScheduledMaintenanceStateTimeline> =
        await ScheduledMaintenanceStateTimelineService.findBy({
          query: { scheduledMaintenanceId: id },
          select: {
            _id: true,
            startsAt: true,
            scheduledMaintenanceState: { name: true, color: true },
          },
          sort: { startsAt: SortOrder.Descending },
          limit: FORM_FOLLOW_UP_STATE_CHANGE_LIMIT + 1,
          skip: 0,
          props: { isRoot: true },
        });

      return toStateChanges({
        rows: rows.map(
          (row: ScheduledMaintenanceStateTimeline): StateTimelineRow => {
            return {
              id: row.id,
              startsAt: row.startsAt,
              state: row.scheduledMaintenanceState,
            };
          },
        ),
        list: StateListType.ScheduledMaintenanceState,
      });
    },
  },
};

export type GetFormFollowUpRecordKindFunction = (
  recordType: FormTargetType,
) => FormFollowUpRecordKind;

export const getFormFollowUpRecordKind: GetFormFollowUpRecordKindFunction = (
  recordType: FormTargetType,
): FormFollowUpRecordKind => {
  return RECORD_KINDS[recordType];
};

export type IsFormFollowUpRecordTypeFunction = (
  value: unknown,
) => value is FormTargetType;

// A record type in a dashboard route's path: one of the form targets.
export const isFormFollowUpRecordType: IsFormFollowUpRecordTypeFunction = (
  value: unknown,
): value is FormTargetType => {
  return (
    typeof value === "string" &&
    (Object.values(FormTargetType) as Array<string>).includes(value)
  );
};
