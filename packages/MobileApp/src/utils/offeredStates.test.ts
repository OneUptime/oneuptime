import { describe, expect, test } from "@jest/globals";
import {
  getOfferedStates,
  isForLabels,
  type OfferedRuleState,
} from "./offeredStates";

/*
 * What a record's Change State offers. Common's StateLabelsMobileParity runs
 * this file next to what the dashboard offers; the cases here are the ones a
 * responder meets.
 */

const TLS: string = "label-tls";
const DISK: string = "label-disk";

const CREATED: OfferedRuleState = {
  _id: "created",
  order: 1,
  isCreatedState: true,
};
const ACKNOWLEDGED: OfferedRuleState = {
  _id: "acknowledged",
  order: 2,
  isAcknowledgedState: true,
};
const CSR_SENT: OfferedRuleState = {
  _id: "csr-sent",
  order: 3,
  onlyForLabels: [{ _id: TLS }],
};
const WAITING: OfferedRuleState = {
  _id: "waiting",
  order: 4,
  onlyForLabels: [],
};
const RETIRED: OfferedRuleState = {
  _id: "retired",
  order: 5,
  isArchived: true,
};
const RESOLVED: OfferedRuleState = {
  _id: "resolved",
  order: 6,
  isResolvedState: true,
};
const CLOSED: OfferedRuleState = { _id: "closed", order: 7 };

const STATES: Array<OfferedRuleState> = [
  CREATED,
  ACKNOWLEDGED,
  CSR_SENT,
  WAITING,
  RETIRED,
  RESOLVED,
  CLOSED,
];

function offered(
  labelIds: Array<string> | null | undefined,
  currentStateId?: string | null,
  states: Array<OfferedRuleState> = STATES,
): Array<string> {
  return getOfferedStates({
    states,
    labelIds,
    currentStateId,
  }).map((state: OfferedRuleState): string => {
    return state._id;
  });
}

describe("the states a record is offered go on down its list", () => {
  test("not the one it is in, nor any above it", () => {
    expect(offered([], "created")).toEqual([
      "acknowledged",
      "waiting",
      "resolved",
      "closed",
    ]);
    expect(offered([], "acknowledged")).toEqual([
      "waiting",
      "resolved",
      "closed",
    ]);
    expect(offered([], "waiting")).toEqual(["resolved", "closed"]);
  });

  test("a resolved one is offered the states placed after it, and never reopened", () => {
    expect(offered([], "resolved")).toEqual(["closed"]);
  });

  test("one in the last state is offered nothing", () => {
    expect(offered([], "closed")).toEqual([]);
    expect(offered([], "resolved", STATES.slice(0, 6))).toEqual([]);
  });

  test("one whose later states are all archived or for other labels neither", () => {
    expect(
      offered([DISK], "acknowledged", [ACKNOWLEDGED, CSR_SENT, RETIRED]),
    ).toEqual([]);
  });

  test("the places decide, whatever order the list arrives in", () => {
    expect(offered([], "waiting", [...STATES].reverse())).toEqual([
      "closed",
      "resolved",
    ]);
  });

  test("the state it is in is found whatever the case of its id", () => {
    expect(offered([], "WAITING")).toEqual(["resolved", "closed"]);
  });

  test("a state without a place is compared by its id alone, as on the server", () => {
    const unplaced: OfferedRuleState = { _id: "unplaced" };

    expect(offered([], "resolved", [...STATES, unplaced])).toEqual([
      "closed",
      "unplaced",
    ]);
    expect(offered([], "unplaced", [CREATED, unplaced, RESOLVED])).toEqual([
      "created",
      "resolved",
    ]);
  });

  test("one in a state its project's list does not hold is offered every state", () => {
    for (const unknown of ["deleted-state", null, undefined]) {
      expect(offered([], unknown)).toEqual([
        "created",
        "acknowledged",
        "waiting",
        "resolved",
        "closed",
      ]);
    }
  });
});

describe("and are the ones for its labels", () => {
  test("a certificate's alert is offered the steps of its renewal", () => {
    expect(offered([TLS, DISK], "acknowledged")).toEqual([
      "csr-sent",
      "waiting",
      "resolved",
      "closed",
    ]);
  });

  test("a full disk's is not, with another label or with none", () => {
    for (const labels of [[DISK], []]) {
      expect(offered(labels, "acknowledged")).toEqual([
        "waiting",
        "resolved",
        "closed",
      ]);
    }
  });

  test("one that stands in a state for other labels, or in an archived one, moves on from it", () => {
    expect(offered([DISK], "csr-sent")).toEqual([
      "waiting",
      "resolved",
      "closed",
    ]);
    expect(offered([DISK], "retired")).toEqual(["resolved", "closed"]);
  });

  test("an archived state is offered on none", () => {
    for (const labels of [[TLS], [], undefined]) {
      expect(offered(labels, "created")).not.toContain("retired");
    }
  });

  test("while its labels are not read, a record is offered the states of every label", () => {
    for (const unread of [undefined, null]) {
      expect(offered(unread, "acknowledged")).toEqual([
        "csr-sent",
        "waiting",
        "resolved",
        "closed",
      ]);
    }
  });

  test("the states OneUptime moves records into are for every record", () => {
    for (const flag of [
      "isCreatedState",
      "isAcknowledgedState",
      "isResolvedState",
    ]) {
      expect(isForLabels({ ...CSR_SENT, [flag]: true }, [])).toBe(true);
      expect(isForLabels({ ...CSR_SENT, [flag]: false }, [])).toBe(false);
    }
  });

  test("a server that does not say leaves every state offered", () => {
    expect(isForLabels({ _id: "waiting" }, [])).toBe(true);
    expect(isForLabels({ _id: "waiting", onlyForLabels: null }, [])).toBe(true);
  });
});
