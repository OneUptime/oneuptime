import ObjectID from "../Types/ObjectID";

/*
 * THE RECORDS A STATE IS OFFERED ON - ONE RULE, WHEREVER A STATE IS OFFERED.
 *
 * A project has one list of alert states and one of incident states, and all
 * of it used to be offered on every record: the steps of a certificate's
 * renewal were a choice on a full disk too (#13775). A state of the
 * project's own may name labels (`onlyForLabels`), and is then offered only
 * on the alerts, incidents and episodes that carry at least one of them. A
 * state that names none is offered on all of them, as it always was.
 *
 *   - The created, acknowledged and resolved states are offered on every
 *     record: OneUptime moves records into them by itself, so the server
 *     refuses labels on them.
 *   - It limits what people are offered, and no write. A monitor resolves a
 *     record from any state, and a workflow, an API key or Terraform may
 *     move one into any state of its project.
 *   - A record keeps the state it is in, whatever its labels are by then,
 *     and moves on from it by the rule every move is held to
 *     (Common/Utils/StateMove), which reads the project's whole list.
 *   - A record whose labels the caller did not read is offered every state:
 *     a state is left out only where it is known not to be for the record.
 *   - Filters, columns and a record's history name every state, because a
 *     record may be, or may have been, in any of them.
 *
 * Every picker of the dashboard that moves a record asks here, besides the
 * rule of moves and the archive switch (Common/Utils/ArchivableValues): the
 * header of a record - its buttons, its Change state menu and its progress
 * bar -, Change State on the lists, for a row and for the selected ones, the
 * form that adds a state to a timeline, and Initial State where a record is
 * created. Slack, Microsoft Teams and Mattermost ask the same rule on the
 * server (ou-model-hooks' state_labels), and the mobile app, built without
 * Common's runtime code, a copy in MobileApp/src/utils/offeredStates, which
 * StateLabelsMobileParity runs over the same cases.
 *
 * No database and no React in it.
 */

// The column of a state that holds the labels it is only for.
export const ONLY_FOR_LABELS_COLUMN: string = "onlyForLabels";

/*
 * What a picker reads of each state to ask the rule: beside its flags, the
 * ids of its labels.
 */
export const ONLY_FOR_LABELS_SELECT: { onlyForLabels: { _id: true } } = {
  onlyForLabels: { _id: true },
};

// The flags of the states OneUptime moves records into by itself.
export const BUILT_IN_STATE_FLAGS: Array<string> = [
  "isCreatedState",
  "isAcknowledgedState",
  "isResolvedState",
];

/*
 * A record's labels: models, their JSON or their ids. Null and undefined say
 * that they were not read, and an empty list that it has none.
 */
export type RecordLabels = ReadonlyArray<unknown> | null | undefined;

export default class StateLabelsUtil {
  // The ids of the labels a state is only for: none when it names no label.
  public static getOnlyForLabelIds(state: unknown): Array<string> {
    if (!state || typeof state !== "object") {
      return [];
    }

    return this.toIds((state as Record<string, unknown>)["onlyForLabels"]);
  }

  // Whether a state is one OneUptime moves records into by itself.
  public static isBuiltInState(state: unknown): boolean {
    if (!state || typeof state !== "object") {
      return false;
    }

    return BUILT_IN_STATE_FLAGS.some((flag: string): boolean => {
      return (state as Record<string, unknown>)[flag] === true;
    });
  }

  // Whether a record with these labels is offered the state.
  public static isOfferedOn(data: {
    state: unknown;
    labels: RecordLabels;
  }): boolean {
    if (!Array.isArray(data.labels) || this.isBuiltInState(data.state)) {
      return true;
    }

    const onlyForLabelIds: Array<string> = this.getOnlyForLabelIds(data.state);

    if (onlyForLabelIds.length === 0) {
      return true;
    }

    const labelIds: Set<string> = new Set<string>(this.toIds(data.labels));

    return onlyForLabelIds.some((id: string): boolean => {
      return labelIds.has(id);
    });
  }

  /*
   * Whether any of the states is only for some labels. Where none is, every
   * record is offered them all, and its labels need not be read for it.
   */
  public static isAnyOnlyForLabels(states: ReadonlyArray<unknown>): boolean {
    return states.some((state: unknown): boolean => {
      return !this.isOfferedOn({ state: state, labels: [] });
    });
  }

  /*
   * The states a record with these labels is offered, in the order given -
   * and the one it is in (`currentStateId`), where the caller draws that one
   * too: it stays where it is whatever its labels are.
   */
  public static getStatesOfferedOn<T>(data: {
    states: ReadonlyArray<T>;
    labels: RecordLabels;
    currentStateId?: ObjectID | string | null | undefined;
  }): Array<T> {
    const currentStateId: string = this.toId(data.currentStateId);

    return data.states.filter((state: T): boolean => {
      return (
        (currentStateId !== "" && this.toId(state) === currentStateId) ||
        this.isOfferedOn({ state: state, labels: data.labels })
      );
    });
  }

  private static toIds(values: unknown): Array<string> {
    if (!Array.isArray(values)) {
      return [];
    }

    return values
      .map((value: unknown): string => {
        return this.toId(value);
      })
      .filter((id: string): boolean => {
        return id !== "";
      });
  }

  // The id of a model, of its JSON, or the id itself: the same in any case.
  private static toId(value: unknown): string {
    if (value === null || value === undefined) {
      return "";
    }

    if (typeof value === "object" && !(value instanceof ObjectID)) {
      const row: { _id?: unknown; id?: unknown } = value as {
        _id?: unknown;
        id?: unknown;
      };

      return this.toId(row._id || row.id);
    }

    return value.toString().trim().toLowerCase();
  }
}
