import AlertState from "../../Models/DatabaseModels/AlertState";
import IncidentState from "../../Models/DatabaseModels/IncidentState";
import Label from "../../Models/DatabaseModels/Label";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ScheduledMaintenanceState from "../../Models/DatabaseModels/ScheduledMaintenanceState";
import TableColumnType from "../../Types/Database/TableColumnType";
import ObjectID from "../../Types/ObjectID";
import StateLabelsUtil, {
  ONLY_FOR_LABELS_COLUMN,
  ONLY_FOR_LABELS_SELECT,
  RecordLabels,
} from "../../Utils/StateLabels";
import { describe, expect, test } from "@jest/globals";

/*
 * THE RECORDS A STATE IS OFFERED ON (#13775).
 *
 * The steps of a certificate's renewal are for the alerts of certificates: a
 * state of the project's own that names labels is offered only on a record
 * with one of them. The states OneUptime moves records into by itself, and
 * the states that name none, are offered on every record as they always
 * were.
 */

const SSL: string = "a0000000-0000-4000-8000-000000000001";
const CDN: string = "a0000000-0000-4000-8000-000000000002";
const DISK: string = "a0000000-0000-4000-8000-000000000003";

interface State {
  _id: string;
  name: string;
  isCreatedState?: boolean;
  isAcknowledgedState?: boolean;
  isResolvedState?: boolean;
  onlyForLabels?: Array<{ _id: string }>;
}

const label: (id: string) => { _id: string } = (id: string) => {
  return { _id: id };
};

// The issue's own list: three steps of a renewal, and one for every alert.
const STATES: Array<State> = [
  { _id: "created", name: "Created", isCreatedState: true },
  { _id: "acknowledged", name: "Acknowledged", isAcknowledgedState: true },
  { _id: "csr", name: "CSR sent to customer", onlyForLabels: [label(SSL)] },
  {
    _id: "received",
    name: "Certificate received",
    onlyForLabels: [label(SSL), label(CDN)],
  },
  { _id: "waiting", name: "Waiting", onlyForLabels: [] },
  { _id: "resolved", name: "Resolved", isResolvedState: true },
];

const offered: (
  labels: RecordLabels,
  currentStateId?: string | ObjectID | null,
) => Array<string> = (
  labels: RecordLabels,
  currentStateId?: string | ObjectID | null,
): Array<string> => {
  return StateLabelsUtil.getStatesOfferedOn<State>({
    states: STATES,
    labels: labels,
    currentStateId: currentStateId,
  }).map((state: State): string => {
    return state._id;
  });
};

describe("StateLabelsUtil", () => {
  test("a certificate's alert is offered the steps of its renewal, in the project's order", () => {
    expect(offered([label(SSL)])).toEqual([
      "created",
      "acknowledged",
      "csr",
      "received",
      "waiting",
      "resolved",
    ]);
  });

  test("a full disk is not, whether it has another label or none", () => {
    const everyAlert: Array<string> = [
      "created",
      "acknowledged",
      "waiting",
      "resolved",
    ];

    expect(offered([label(DISK)])).toEqual(everyAlert);
    expect(offered([])).toEqual(everyAlert);
  });

  test("one of a state's labels is enough", () => {
    expect(offered([label(CDN), label(DISK)])).toEqual([
      "created",
      "acknowledged",
      "received",
      "waiting",
      "resolved",
    ]);
  });

  test("a record whose labels were not read is offered every state", () => {
    const every: Array<string> = STATES.map((state: State): string => {
      return state._id;
    });

    expect(offered(undefined)).toEqual(every);
    expect(offered(null)).toEqual(every);
  });

  test("the state a record is in stays in its list, whatever its labels are by then", () => {
    expect(offered([], "csr")).toEqual([
      "created",
      "acknowledged",
      "csr",
      "waiting",
      "resolved",
    ]);
    // Asked with another state, or none, it is left out.
    expect(offered([], "resolved")).not.toContain("csr");
    expect(offered([], null)).not.toContain("csr");
    expect(offered([], "")).not.toContain("csr");
  });

  test("a state OneUptime moves records into is offered on every record, whatever it names", () => {
    for (const flag of [
      "isCreatedState",
      "isAcknowledgedState",
      "isResolvedState",
    ]) {
      const state: Record<string, unknown> = {
        _id: "state",
        onlyForLabels: [label(SSL)],
        [flag]: true,
      };

      expect(StateLabelsUtil.isBuiltInState(state)).toBe(true);
      expect(StateLabelsUtil.isOfferedOn({ state: state, labels: [] })).toBe(
        true,
      );

      state[flag] = false;

      expect(StateLabelsUtil.isBuiltInState(state)).toBe(false);
      expect(StateLabelsUtil.isOfferedOn({ state: state, labels: [] })).toBe(
        false,
      );
    }
  });

  test("models, their JSON and bare ids say the same, in any case", () => {
    const state: AlertState = new AlertState();
    const sslLabel: Label = new Label();
    sslLabel._id = SSL;
    state._id = "0f0f0f0f-0000-4000-8000-000000000001";
    state.onlyForLabels = [sslLabel];

    expect(StateLabelsUtil.getOnlyForLabelIds(state)).toEqual([SSL]);

    const spellings: Array<unknown> = [
      sslLabel,
      { _id: SSL },
      { id: new ObjectID(SSL) },
      { _id: SSL.toUpperCase() },
      SSL,
      ` ${SSL.toUpperCase()} `,
      new ObjectID(SSL),
      new ObjectID(SSL.toUpperCase()),
    ];

    for (const spelling of spellings) {
      expect(
        StateLabelsUtil.isOfferedOn({ state: state, labels: [spelling] }),
      ).toBe(true);
    }

    expect(StateLabelsUtil.isOfferedOn({ state: state, labels: [DISK] })).toBe(
      false,
    );

    // The state a record is in, by any spelling of its id.
    for (const currentStateId of [
      state._id,
      state._id.toUpperCase(),
      new ObjectID(state._id),
    ]) {
      expect(
        StateLabelsUtil.getStatesOfferedOn({
          states: [state],
          labels: [],
          currentStateId: currentStateId,
        }),
      ).toEqual([state]);
    }
  });

  test("what names no label keeps nobody out, and what names no record matches nothing", () => {
    for (const nothing of [undefined, null, "", {}, { onlyForLabels: null }]) {
      expect(StateLabelsUtil.getOnlyForLabelIds(nothing)).toEqual([]);
      expect(StateLabelsUtil.isOfferedOn({ state: nothing, labels: [] })).toBe(
        true,
      );
    }

    const state: unknown = { onlyForLabels: [label(SSL)] };

    // An entry without an id is no label at all.
    for (const nothing of [undefined, null, "", "  ", {}, { _id: "" }]) {
      expect(
        StateLabelsUtil.isOfferedOn({ state: state, labels: [nothing] }),
      ).toBe(false);
    }

    /*
     * And a state whose entries all name nothing is for every record: a
     * label that cannot be told is not one to wait for.
     */
    expect(
      StateLabelsUtil.isOfferedOn({
        state: { onlyForLabels: [{}, null] },
        labels: [],
      }),
    ).toBe(true);
  });

  /*
   * A list of ten thousand alerts reads their labels before a move only in a
   * project where they decide something.
   */
  test("says whether any state is only for some labels, the built-in ones aside", () => {
    expect(StateLabelsUtil.isAnyOnlyForLabels(STATES)).toBe(true);
    expect(
      StateLabelsUtil.isAnyOnlyForLabels(
        STATES.filter((state: State): boolean => {
          return !state.onlyForLabels?.length;
        }),
      ),
    ).toBe(false);
    // A label on a built-in state limits nothing, so it asks for nothing.
    expect(
      StateLabelsUtil.isAnyOnlyForLabels([
        { _id: "r", isResolvedState: true, onlyForLabels: [label(SSL)] },
      ]),
    ).toBe(false);
    expect(StateLabelsUtil.isAnyOnlyForLabels([])).toBe(false);
  });

  test("the list handed in is not changed", () => {
    const states: Array<State> = [...STATES];

    StateLabelsUtil.getStatesOfferedOn({ states: states, labels: [] });

    expect(states).toEqual(STATES);
  });
});

/*
 * The two lists a record can be kept out of, and the one that has no such
 * column: a scheduled maintenance event walks down all of its states.
 */
describe("the column the rule reads", () => {
  test.each([
    ["alert states", AlertState],
    ["incident states", IncidentState],
  ])("%s name labels", (_name: string, modelType: { new (): BaseModel }) => {
    const model: BaseModel = new modelType();

    expect(model.hasColumn(ONLY_FOR_LABELS_COLUMN)).toBe(true);
    expect(model.getTableColumnMetadata(ONLY_FOR_LABELS_COLUMN)).toEqual(
      expect.objectContaining({
        type: TableColumnType.EntityArray,
        modelType: Label,
        required: false,
      }),
    );
  });

  test("scheduled maintenance states do not", () => {
    expect(
      new ScheduledMaintenanceState().hasColumn(ONLY_FOR_LABELS_COLUMN),
    ).toBe(false);
  });

  /*
   * `labels` on a model says who may see its rows (a label an API key or a
   * team is limited to). A state that named its labels there would vanish
   * from the lists of everyone limited to other labels.
   */
  test("it is not the column that says who may see a row", () => {
    for (const model of [new AlertState(), new IncidentState()]) {
      expect(model.getAccessControlColumn()).toBeFalsy();
    }
  });

  test("a picker reads the ids of the labels, and no more", () => {
    expect(ONLY_FOR_LABELS_SELECT).toEqual({
      [ONLY_FOR_LABELS_COLUMN]: { _id: true },
    });
  });
});
