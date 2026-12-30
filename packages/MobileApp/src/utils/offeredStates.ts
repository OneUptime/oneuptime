import {
  findState,
  getStateOrder,
  toStateIdKey,
  type ResolvedRuleState,
} from "./resolvedState";

/*
 * THE STATES A RECORD IS OFFERED: the ones its Change State may move it into.
 * They are the rules the server and the dashboard read
 * (Common/Utils/StateMove and Common/Utils/StateLabels), kept here because
 * the app is built without Common's runtime code.
 *
 * A record walks down its project's list of states and never back up. The
 * server refuses the state it is in and every state above it, so neither is
 * offered: a resolved alert was once offered Reopen here, and every tap on it
 * ended in an error (#22076). A record in the last state of its list has
 * nowhere to go, and its page has no Change State. Where a place in the list
 * is not known, of the record's state or of another, two states are compared
 * by their ids alone, as on the server.
 *
 * A state of the project's own can be for some labels alone: the steps of a
 * certificate's renewal are offered on the alerts of certificates, and not on
 * a full disk's. A record is offered such a state when it has one of its
 * labels. A state without labels is offered on every record, and so are the
 * created, acknowledged and resolved states, which OneUptime moves records
 * into by itself. A record whose labels are not read - they are asked for
 * beside its detail - is offered the states of every label.
 *
 * An archived state is offered on none: nobody can pick it again, and the
 * server refuses it (Common/Utils/ArchivableValues).
 *
 * Common's test suite runs this file next to the dashboard's own answer over
 * the same cases (StateLabelsMobileParity).
 */

export interface OfferedRuleState extends ResolvedRuleState {
  isCreatedState?: boolean | null | undefined;
  isAcknowledgedState?: boolean | null | undefined;
  isArchived?: boolean | null | undefined;
  onlyForLabels?: ReadonlyArray<{ _id: string }> | null | undefined;
}

/*
 * The states OneUptime moves records into by itself: these flags on the state
 * itself, whatever its place (as Common/Utils/StateLabels has them).
 */
const BUILT_IN_STATE_FLAGS: ReadonlyArray<keyof OfferedRuleState> = [
  "isCreatedState",
  "isAcknowledgedState",
  "isResolvedState",
];

function isBuiltInState(state: OfferedRuleState): boolean {
  return BUILT_IN_STATE_FLAGS.some((flag: keyof OfferedRuleState): boolean => {
    return state[flag] === true;
  });
}

/**
 * Whether a record with the labels `labelIds` is offered a state, by the
 * labels the state is only for. Null and undefined are labels that were not
 * read.
 */
export function isForLabels(
  state: OfferedRuleState,
  labelIds: ReadonlyArray<string> | null | undefined,
): boolean {
  if (!labelIds || isBuiltInState(state)) {
    return true;
  }

  const onlyFor: Array<string> = (state.onlyForLabels ?? [])
    .map((label: { _id: string }): string => {
      return toStateIdKey(label?._id);
    })
    .filter((id: string): boolean => {
      return id.length > 0;
    });

  if (onlyFor.length === 0) {
    return true;
  }

  const recordLabels: Set<string> = new Set(
    labelIds.map((id: string): string => {
      return toStateIdKey(id);
    }),
  );

  return onlyFor.some((id: string): boolean => {
    return recordLabels.has(id);
  });
}

/**
 * The states a record in `currentStateId` is offered, in the order given.
 * Empty for a record in the last state it can have.
 */
export function getOfferedStates<T extends OfferedRuleState>(data: {
  states: ReadonlyArray<T>;
  labelIds: ReadonlyArray<string> | null | undefined;
  currentStateId: string | null | undefined;
}): Array<T> {
  const currentStateId: string = toStateIdKey(data.currentStateId);
  const currentState: T | undefined = findState(data.states, currentStateId);
  const currentOrder: number | null = currentState
    ? getStateOrder(currentState)
    : null;

  return data.states.filter((state: T): boolean => {
    if (toStateIdKey(state._id) === currentStateId) {
      return false;
    }

    const order: number | null = getStateOrder(state);
    const isAfterCurrent: boolean =
      order === null || currentOrder === null || order > currentOrder;

    return (
      isAfterCurrent &&
      state.isArchived !== true &&
      isForLabels(state, data.labelIds)
    );
  });
}
