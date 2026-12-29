import { describe, expect, test } from "@jest/globals";
import {
  getOfferedStates,
  isForLabels,
  type OfferedRuleState,
} from "./offeredStates";

/*
 * What a record's Change State sheet lists. Common's StateLabelsMobileParity
 * runs this file next to the rule the server and the dashboard read; the
 * cases here are the ones a responder meets.
 */

const TLS: string = "label-tls";
const DISK: string = "label-disk";

const CREATED: OfferedRuleState = { _id: "created", isCreatedState: true };
const ACKNOWLEDGED: OfferedRuleState = {
  _id: "acknowledged",
  isAcknowledgedState: true,
};
const CSR_SENT: OfferedRuleState = {
  _id: "csr-sent",
  onlyForLabels: [{ _id: TLS }],
};
const WAITING: OfferedRuleState = { _id: "waiting", onlyForLabels: [] };
const RETIRED: OfferedRuleState = { _id: "retired", isArchived: true };
const RESOLVED: OfferedRuleState = { _id: "resolved", isResolvedState: true };

const STATES: Array<OfferedRuleState> = [
  CREATED,
  ACKNOWLEDGED,
  CSR_SENT,
  WAITING,
  RETIRED,
  RESOLVED,
];

function offered(
  labelIds: Array<string> | null | undefined,
  currentStateId?: string | null,
): Array<string> {
  return getOfferedStates({
    states: STATES,
    labelIds,
    currentStateId,
  }).map((state: OfferedRuleState): string => {
    return state._id;
  });
}

describe("the states a record is offered", () => {
  test("a certificate's alert is offered the steps of its renewal", () => {
    expect(offered([TLS, DISK], "created")).toEqual([
      "created",
      "acknowledged",
      "csr-sent",
      "waiting",
      "resolved",
    ]);
  });

  test("a full disk's is not, with another label or with none", () => {
    for (const labels of [[DISK], []]) {
      expect(offered(labels, "created")).toEqual([
        "created",
        "acknowledged",
        "waiting",
        "resolved",
      ]);
    }
  });

  test("the state a record is in stays in its list, archived or for other labels", () => {
    expect(offered([DISK], "csr-sent")).toContain("csr-sent");
    expect(offered([DISK], "CSR-SENT")).toContain("csr-sent");
    expect(offered([DISK], "retired")).toContain("retired");
  });

  test("an archived state is offered on no other record", () => {
    for (const labels of [[TLS], [], undefined]) {
      expect(offered(labels, "created")).not.toContain("retired");
    }
  });

  test("while its labels are not read, a record is offered the states of every label", () => {
    for (const unread of [undefined, null]) {
      expect(offered(unread, null)).toEqual([
        "created",
        "acknowledged",
        "csr-sent",
        "waiting",
        "resolved",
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
