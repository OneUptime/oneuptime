import UserOverrideAddAccessUtil, {
  UserOverrideAddAccess,
} from "../../../Types/OnCallDutyPolicy/UserOverrideAddAccess";
import { describe, expect, test } from "@jest/globals";

/*
 * The question a page asks the server before it offers to add a user
 * override away from a policy's own page, and its answer: where the caller
 * may add one (Types/OnCallDutyPolicy/UserOverrideAddAccess). The server
 * reads the question strictly (oncall_api's own tests); the Dashboard reads
 * the answer so that nothing it does not plainly say grants anything.
 */

const POLICY_A: string = "0dd20000-0000-4000-8000-0000000000a2";
const POLICY_B: string = "0dd20000-0000-4000-8000-0000000000b2";
const SCHEDULE_A: string = "0dd20000-0000-4000-8000-0000000000a3";
const SCHEDULE_B: string = "0dd20000-0000-4000-8000-0000000000b3";

const NOWHERE: UserOverrideAddAccess = {
  global: false,
  onCallDutyPolicyIds: [],
  onCallDutyPolicyScheduleIds: [],
};

describe("the question", () => {
  test("names the policies and the schedules, each under its own key", () => {
    expect(
      UserOverrideAddAccessUtil.requestToJSON({
        onCallDutyPolicyIds: [POLICY_A, POLICY_B],
        onCallDutyPolicyScheduleIds: [SCHEDULE_A],
      }),
    ).toEqual({
      onCallDutyPolicyIds: [POLICY_A, POLICY_B],
      onCallDutyPolicyScheduleIds: [SCHEDULE_A],
    });
  });

  test("asked about none, says so: only whether a global one may be added", () => {
    expect(
      UserOverrideAddAccessUtil.requestToJSON({
        onCallDutyPolicyIds: [],
        onCallDutyPolicyScheduleIds: [],
      }),
    ).toEqual({ onCallDutyPolicyIds: [], onCallDutyPolicyScheduleIds: [] });
  });
});

describe("the answer", () => {
  test("is read as the server writes it", () => {
    expect(
      UserOverrideAddAccessUtil.resultFromJSON({
        global: true,
        onCallDutyPolicyIds: [POLICY_A],
        onCallDutyPolicyScheduleIds: [SCHEDULE_A, SCHEDULE_B],
      }),
    ).toEqual({
      global: true,
      onCallDutyPolicyIds: [POLICY_A],
      onCallDutyPolicyScheduleIds: [SCHEDULE_A, SCHEDULE_B],
    });
  });

  test("grants nothing it does not plainly say", () => {
    expect(UserOverrideAddAccessUtil.resultFromJSON(undefined)).toEqual(
      NOWHERE,
    );
    expect(UserOverrideAddAccessUtil.resultFromJSON(null)).toEqual(NOWHERE);
    expect(UserOverrideAddAccessUtil.resultFromJSON([POLICY_A])).toEqual(
      NOWHERE,
    );
    expect(
      UserOverrideAddAccessUtil.resultFromJSON({
        global: "true",
        onCallDutyPolicyIds: POLICY_A,
        onCallDutyPolicyScheduleIds: { 0: SCHEDULE_A },
      }),
    ).toEqual(NOWHERE);
    expect(
      UserOverrideAddAccessUtil.resultFromJSON({
        global: 1,
        onCallDutyPolicyIds: [POLICY_A, "", 7, null, { id: POLICY_B }],
        onCallDutyPolicyScheduleIds: [" ", SCHEDULE_A, undefined, true],
      }),
    ).toEqual({
      global: false,
      onCallDutyPolicyIds: [POLICY_A],
      onCallDutyPolicyScheduleIds: [SCHEDULE_A],
    });
  });

  test("names a policy or a schedule whatever case either side writes it in", () => {
    const access: UserOverrideAddAccess = {
      global: false,
      onCallDutyPolicyIds: [POLICY_A.toUpperCase()],
      onCallDutyPolicyScheduleIds: [SCHEDULE_A.toUpperCase()],
    };

    expect(UserOverrideAddAccessUtil.mayAddOnPolicy(access, POLICY_A)).toBe(
      true,
    );
    expect(
      UserOverrideAddAccessUtil.mayAddOnPolicy(access, ` ${POLICY_A} `),
    ).toBe(true);
    expect(UserOverrideAddAccessUtil.mayAddOnPolicy(access, POLICY_B)).toBe(
      false,
    );
    expect(UserOverrideAddAccessUtil.mayAddOnSchedule(access, SCHEDULE_A)).toBe(
      true,
    );
    expect(UserOverrideAddAccessUtil.mayAddOnSchedule(access, SCHEDULE_B)).toBe(
      false,
    );
  });

  test("a policy grants nothing on a schedule, a schedule nothing on a policy, and a global override neither", () => {
    const access: UserOverrideAddAccess = {
      global: true,
      onCallDutyPolicyIds: [POLICY_A],
      onCallDutyPolicyScheduleIds: [SCHEDULE_A],
    };

    expect(UserOverrideAddAccessUtil.mayAddOnSchedule(access, POLICY_A)).toBe(
      false,
    );
    expect(UserOverrideAddAccessUtil.mayAddOnPolicy(access, SCHEDULE_A)).toBe(
      false,
    );
    expect(
      UserOverrideAddAccessUtil.mayAddOnSchedule(
        { ...NOWHERE, global: true },
        SCHEDULE_A,
      ),
    ).toBe(false);
  });
});
