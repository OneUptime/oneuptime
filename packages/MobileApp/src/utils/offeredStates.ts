import { toStateIdKey } from "./resolvedState";

/*
 * THE STATES A RECORD IS OFFERED - the one rule the server and the dashboard
 * read (Common/Utils/StateLabels), kept here because the app is built without
 * Common's runtime code.
 *
 * A state of the project's own can be for some labels alone: the steps of a
 * certificate's renewal are offered on the alerts of certificates, and not on
 * a full disk's. A record is offered such a state when it has one of its
 * labels. A state without labels is offered on every record, and so are the
 * created, acknowledged and resolved states, which OneUptime moves records
 * into by itself.
 *
 * An archived state is offered on none: nobody can pick it again, and the
 * server refuses it (Common/Utils/ArchivableValues).
 *
 * The state a record is in stays in its list whatever the rule says of it,
 * and a record whose labels are not read - they are asked for beside its
 * detail - is offered the states of every label.
 *
 * Common's test suite runs this file next to Common/Utils/StateLabels over
 * the same cases (StateLabelsMobileParity).
 */

export interface OfferedRuleState {
  _id: string;
  isCreatedState?: boolean | null | undefined;
  isAcknowledgedState?: boolean | null | undefined;
  isResolvedState?: boolean | null | undefined;
  isArchived?: boolean | null | undefined;
  onlyForLabels?: ReadonlyArray<{ _id: string }> | null | undefined;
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
  if (
    !labelIds ||
    state.isCreatedState === true ||
    state.isAcknowledgedState === true ||
    state.isResolvedState === true
  ) {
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
 * The states a record's Change State sheet lists, in the order given: the
 * ones it is offered, and the one it is in.
 */
export function getOfferedStates<T extends OfferedRuleState>(data: {
  states: ReadonlyArray<T>;
  labelIds: ReadonlyArray<string> | null | undefined;
  currentStateId: string | null | undefined;
}): Array<T> {
  const currentStateId: string = toStateIdKey(data.currentStateId);

  return data.states.filter((state: T): boolean => {
    if (currentStateId && toStateIdKey(state._id) === currentStateId) {
      return true;
    }

    return state.isArchived !== true && isForLabels(state, data.labelIds);
  });
}
