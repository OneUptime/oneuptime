import AcknowledgedStateUtil from "Common/Utils/AcknowledgedState";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import ScheduledMaintenanceStartUtil from "Common/Utils/ScheduledMaintenanceStart";
import StateLabelsUtil, { RecordLabels } from "Common/Utils/StateLabels";
import StateMoveUtil, { StateMoveList } from "Common/Utils/StateMove";
import { StateListType } from "Common/Utils/StateOrder";
import {
  ALREADY_ACKNOWLEDGED,
  ALREADY_AT_OR_PAST_STATE,
  ALREADY_RESOLVED,
  EventStateKindDefinition,
  EventStateQuickMove,
  STATE_IS_FOR_OTHER_LABELS,
} from "./EventStateKinds";

/*
 * Which moves a list offers a record, and why it leaves one alone, and the
 * state buttons of the record's own header - read from the project's states
 * by the one rule every state timeline holds (Common/Utils/StateMove), and
 * from the labels a state may be only for (Common/Utils/StateLabels). No
 * React and no requests here: the hook that draws a list's actions
 * (useEventStateActions), the header's buttons (EventHeaderStateActions) and
 * the tests read the same answers.
 *
 * Whoever asks for a state to move a record into says what labels the
 * record has, or that it did not read them (RecordLabels): a step of a
 * certificate's renewal is never the next one of a full disk (#13775).
 */

/*
 * A project's state as a list reads it: its id, name and place, its archive
 * switch, the built-in flags that say which one Acknowledge, Resolve or a
 * maintenance move goes to, and the labels it is only for. A model or its
 * JSON will do.
 */
export interface EventStateLike {
  id?: { toString: () => string } | string | null | undefined;
  _id?: { toString: () => string } | string | null | undefined;
  name?: string | null | undefined;
  order?: number | null | undefined;
  isArchived?: boolean | null | undefined;
  onlyForLabels?: RecordLabels;
}

export const getStateId: (
  state: EventStateLike | null | undefined,
) => string = (state: EventStateLike | null | undefined): string => {
  if (!state) {
    return "";
  }

  return (state.id || state._id)?.toString() || "";
};

// The state a named move goes to in this project, or null when it has none.
export const getQuickMoveTarget: <T extends EventStateLike>(data: {
  definition: EventStateKindDefinition;
  states: Array<T>;
  move: EventStateQuickMove;
}) => T | null = <T extends EventStateLike>(data: {
  definition: EventStateKindDefinition;
  states: Array<T>;
  move: EventStateQuickMove;
}): T | null => {
  const list: StateMoveList = data.definition.stateList;

  switch (data.move) {
    case EventStateQuickMove.Acknowledge:
      if (list === StateListType.ScheduledMaintenanceState) {
        return null;
      }

      return AcknowledgedStateUtil.getAcknowledgedState<T>({
        list: list,
        states: data.states,
      });
    case EventStateQuickMove.Resolve:
      if (list === StateListType.ScheduledMaintenanceState) {
        return null;
      }

      return ResolvedStateUtil.getResolvedState<T>({
        list: list,
        states: data.states,
      });
    case EventStateQuickMove.Start:
      return ScheduledMaintenanceStartUtil.getOngoingState<T>({
        states: data.states,
      });
    case EventStateQuickMove.End:
      return (
        ScheduledMaintenanceStartUtil.getEndedState<T>({
          states: data.states,
        }) ||
        ScheduledMaintenanceStartUtil.getCompletedState<T>({
          states: data.states,
        })
      );
  }
};

/*
 * Why a record in `currentStateId` is not moved to `target`, in English, or
 * null when it may be: it is acknowledged or resolved already (for those two
 * moves), the move would put it in the state it is in or back up the list,
 * or the state is only for labels it has none of. The words are Dashboard
 * keys; {{state}} names the target.
 */
export const getMoveRefusal: (data: {
  definition: EventStateKindDefinition;
  states: Array<EventStateLike>;
  move: EventStateQuickMove | null;
  currentStateId: string | null | undefined;
  targetStateId: string;
  labels: RecordLabels;
}) => string | null = (data: {
  definition: EventStateKindDefinition;
  states: Array<EventStateLike>;
  move: EventStateQuickMove | null;
  currentStateId: string | null | undefined;
  targetStateId: string;
  labels: RecordLabels;
}): string | null => {
  const list: StateMoveList = data.definition.stateList;

  if (
    data.move === EventStateQuickMove.Acknowledge &&
    list !== StateListType.ScheduledMaintenanceState &&
    AcknowledgedStateUtil.isAcknowledged({
      list: list,
      states: data.states,
      stateId: data.currentStateId,
    })
  ) {
    return ALREADY_ACKNOWLEDGED;
  }

  if (
    data.move === EventStateQuickMove.Resolve &&
    list !== StateListType.ScheduledMaintenanceState &&
    ResolvedStateUtil.isResolved({
      list: list,
      states: data.states,
      stateId: data.currentStateId,
    })
  ) {
    return ALREADY_RESOLVED;
  }

  if (
    !StateMoveUtil.isMoveAllowed({
      list: data.definition.stateList,
      states: data.states,
      fromStateId: data.currentStateId,
      toStateId: data.targetStateId,
    })
  ) {
    return ALREADY_AT_OR_PAST_STATE;
  }

  const target: EventStateLike | undefined = data.states.find(
    (state: EventStateLike): boolean => {
      return getStateId(state) === data.targetStateId;
    },
  );

  if (!StateLabelsUtil.isOfferedOn({ state: target, labels: data.labels })) {
    return STATE_IS_FOR_OTHER_LABELS;
  }

  return null;
};

/*
 * Whether a row is offered a named move: its project has the state the move
 * goes to, and the row may go there now. A row whose state the list did not
 * read is offered it, and the move asks the server what state it is in.
 */
export const isQuickMoveOffered: (data: {
  definition: EventStateKindDefinition;
  states: Array<EventStateLike>;
  move: EventStateQuickMove;
  currentStateId: string | null | undefined;
}) => boolean = (data: {
  definition: EventStateKindDefinition;
  states: Array<EventStateLike>;
  move: EventStateQuickMove;
  currentStateId: string | null | undefined;
}): boolean => {
  const target: EventStateLike | null = getQuickMoveTarget({
    definition: data.definition,
    states: data.states,
    move: data.move,
  });

  if (!target || !getStateId(target)) {
    return false;
  }

  return (
    getMoveRefusal({
      definition: data.definition,
      states: data.states,
      move: data.move,
      currentStateId: data.currentStateId,
      targetStateId: getStateId(target),
      // A named move goes to a built-in state, which is for every record.
      labels: null,
    }) === null
  );
};

/*
 * The states a row's Change State offers: the ones it may move into next,
 * by the state timeline's rule, less the archived ones - nobody moves a
 * record into an archived state (Common/Utils/ArchivableValues) - and the
 * ones only for labels it has none of (Common/Utils/StateLabels). Every live
 * state for a row whose state the list did not read, and for one whose
 * labels it did not.
 */
export const getStatesToOffer: <T extends EventStateLike>(data: {
  definition: EventStateKindDefinition;
  states: Array<T>;
  currentStateId: string | null | undefined;
  labels: RecordLabels;
}) => Array<T> = <T extends EventStateLike>(data: {
  definition: EventStateKindDefinition;
  states: Array<T>;
  currentStateId: string | null | undefined;
  labels: RecordLabels;
}): Array<T> => {
  return StateMoveUtil.getStatesToMoveTo<T>({
    list: data.definition.stateList,
    states: data.states,
    currentStateId: data.currentStateId,
  }).filter((state: T): boolean => {
    return (
      state.isArchived !== true &&
      StateLabelsUtil.isOfferedOn({ state: state, labels: data.labels })
    );
  });
};

/*
 * The states Change State offers the records selected on a list: every live
 * one that is for at least one of them. Where each of them stands is not
 * asked: a record that is there already, or whose labels the state is not
 * for, is left alone, and the result says why (getMoveRefusal).
 */
export const getStatesToOfferSelection: <T extends EventStateLike>(data: {
  states: Array<T>;
  // The labels of each record.
  labels: Array<RecordLabels>;
}) => Array<T> = <T extends EventStateLike>(data: {
  states: Array<T>;
  labels: Array<RecordLabels>;
}): Array<T> => {
  return data.states.filter((state: T): boolean => {
    return (
      state.isArchived !== true &&
      data.labels.some((labels: RecordLabels): boolean => {
        return StateLabelsUtil.isOfferedOn({ state: state, labels: labels });
      })
    );
  });
};

// A state button of a record's own header.
export interface EventStateButton<T> {
  state: T;
  /*
   * The named move it makes - Acknowledge, Resolve, a maintenance event's
   * start and end - or null for any other state of the project's.
   */
  move: EventStateQuickMove | null;
  isPrimary: boolean;
}

/*
 * The state buttons in the header of a record's own page, by one rule for
 * incidents, alerts, episodes and scheduled maintenance events:
 *
 *   - the main button, first, is the next state in the project's own order,
 *     the one the track under it shows as next (#16340): never an archived
 *     one, nor one only for labels the record has none of
 *     (getStatesToOffer). It was Resolve from Acknowledged on, whatever
 *     states the project had put in between. The one exception: while nobody
 *     has acknowledged an incident, an alert or an episode, its main button
 *     is Acknowledge, even past a state of the project's own before it,
 *     because acknowledging stops the paging;
 *   - the next named move after it has a button of its own beside it: Resolve
 *     beside "Mark as Stable" as beside Acknowledge, a maintenance event's
 *     end beside its start. A short incident goes straight to Resolved from
 *     any state, so Resolve never hides in a menu. When the named move is the
 *     next state itself, it is the main button, alone;
 *   - every other state is in the main button's own menu
 *     (getEventStateMenuStates).
 *
 * A record with every named move behind it goes on to a state placed after
 * Resolved or Ended ("Closed", Completed) with a quiet button: nobody is
 * waiting for it. A record with no state left to move into has no buttons.
 *
 * The states' places decide, not the order the list arrives in; a state
 * without its place takes the one the list gives it, as in the menu. A
 * record in a state the list does not hold is offered every state, as in
 * the menu too - an incident Acknowledge first. Whether such a maintenance
 * event has started is not known, so nothing tells it to start or to end.
 */
export const getStateButtons: <T extends EventStateLike>(data: {
  definition: EventStateKindDefinition;
  states: Array<T>;
  currentStateId: string | null | undefined;
  labels: RecordLabels;
}) => Array<EventStateButton<T>> = <T extends EventStateLike>(data: {
  definition: EventStateKindDefinition;
  states: Array<T>;
  currentStateId: string | null | undefined;
  labels: RecordLabels;
}): Array<EventStateButton<T>> => {
  const placeOf: (state: T) => number = (state: T): number => {
    return state.order ?? data.states.indexOf(state) + 1;
  };
  const currentState: T | undefined = data.states.find((state: T): boolean => {
    return getStateId(state) === data.currentStateId;
  });
  const laterStates: Array<T> = getStatesToOffer<T>(data)
    .filter((state: T): boolean => {
      return !currentState || placeOf(state) > placeOf(currentState);
    })
    .sort((a: T, b: T): number => {
      return placeOf(a) - placeOf(b);
    });
  const nextState: T | undefined = laterStates[0];

  if (!nextState) {
    return [];
  }

  // The named moves it can still make, in the order it makes them.
  const namedMoves: Array<EventStateButton<T>> = [];
  const isStartedUnknown: boolean =
    !currentState &&
    data.definition.stateList === StateListType.ScheduledMaintenanceState;

  for (const move of isStartedUnknown ? [] : data.definition.quickMoves) {
    const target: T | null = getQuickMoveTarget<T>({ ...data, move: move });

    if (
      target &&
      laterStates.includes(target) &&
      isQuickMoveOffered({ ...data, move: move })
    ) {
      namedMoves.push({ state: target, move: move, isPrimary: false });
    }
  }

  const mainMove: EventStateButton<T> | undefined =
    namedMoves.find((button: EventStateButton<T>): boolean => {
      return button.move === EventStateQuickMove.Acknowledge;
    }) ||
    namedMoves.find((button: EventStateButton<T>): boolean => {
      return getStateId(button.state) === getStateId(nextState);
    });

  const moveBeside: EventStateButton<T> | undefined = namedMoves.find(
    (button: EventStateButton<T>): boolean => {
      return button !== mainMove;
    },
  );

  return [
    {
      ...(mainMove || { state: nextState, move: null }),
      isPrimary: namedMoves.length > 0,
    },
    ...(moveBeside ? [moveBeside] : []),
  ];
};

// The id of the state a row is in, read off the list's row.
export const getRowStateId: (data: {
  definition: EventStateKindDefinition;
  item: unknown;
}) => string = (data: {
  definition: EventStateKindDefinition;
  item: unknown;
}): string => {
  if (!data.item || typeof data.item !== "object") {
    return "";
  }

  const current: unknown = (data.item as Record<string, unknown>)[
    data.definition.currentStateColumn
  ];

  if (!current || typeof current !== "object") {
    return "";
  }

  return getStateId(current as EventStateLike);
};

// The labels of a row, or undefined when its list did not read them.
export const getRowLabels: (item: unknown) => RecordLabels = (
  item: unknown,
): RecordLabels => {
  if (!item || typeof item !== "object") {
    return undefined;
  }

  const labels: unknown = (item as Record<string, unknown>)["labels"];

  return Array.isArray(labels) ? labels : undefined;
};
