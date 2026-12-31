import { describe, expect, test } from "@jest/globals";
import {
  describeOverrideScope,
  getOverrideScope,
  getOverrideScopeIds,
} from "./overrideScope";
import type { OnCallOverrideItem } from "../api/types";

/*
 * What an override applies to, as the app says it (#16273). The failure to
 * pin down is a card reading "All on-call policies" over cover arranged for
 * one schedule: the person away takes every other schedule for covered.
 */

function override(data: Partial<OnCallOverrideItem>): OnCallOverrideItem {
  return {
    _id: "override-1",
    projectId: "project-1",
    projectName: "Acme",
    overrideUser: null,
    routeAlertsToUser: null,
    onCallDutyPolicy: null,
    startsAt: null,
    endsAt: null,
    createdAt: "2026-11-01T00:00:00.000Z",
    ...data,
  };
}

const FOR_SCHEDULE: OnCallOverrideItem = override({
  onCallDutyPolicyScheduleId: "schedule-1",
  onCallDutyPolicySchedule: { _id: "schedule-1", name: "Secondary" },
});

describe("what an override applies to", () => {
  test("one schedule, by its name", () => {
    expect(getOverrideScope(getOverrideScopeIds(FOR_SCHEDULE))).toBe(
      "schedule",
    );
    expect(describeOverrideScope(FOR_SCHEDULE)).toBe(
      "Only on the schedule Secondary",
    );
  });

  test("one policy, by its name", () => {
    const forPolicy: OnCallOverrideItem = override({
      onCallDutyPolicyId: "policy-1",
      onCallDutyPolicy: { _id: "policy-1", name: "Payments" },
    });

    expect(getOverrideScope(getOverrideScopeIds(forPolicy))).toBe("policy");
    expect(describeOverrideScope(forPolicy)).toBe("Payments");
  });

  test("every policy, when it names neither", () => {
    expect(getOverrideScope(getOverrideScopeIds(override({})))).toBe("global");
    expect(describeOverrideScope(override({}))).toBe("All on-call policies");
    // As a list kept from an older version of the app has it.
    expect(
      describeOverrideScope(
        override({
          onCallDutyPolicyId: null,
          onCallDutyPolicyScheduleId: null,
        }),
      ),
    ).toBe("All on-call policies");
  });

  test("one whose name the reader may not read is never said to be every policy", () => {
    expect(
      describeOverrideScope(
        override({ onCallDutyPolicyScheduleId: "schedule-1" }),
      ),
    ).toBe("Only on one schedule");
    expect(
      describeOverrideScope(override({ onCallDutyPolicyId: "policy-1" })),
    ).toBe("Only on one on-call policy");
  });

  test("the policy or the schedule is known by the relation when its id was not read", () => {
    expect(
      getOverrideScopeIds(
        override({
          onCallDutyPolicySchedule: { _id: "schedule-1", name: "Secondary" },
        }),
      ),
    ).toEqual({
      onCallDutyPolicyId: null,
      onCallDutyPolicyScheduleId: "schedule-1",
    });
    expect(
      getOverrideScopeIds(
        override({ onCallDutyPolicy: { _id: "policy-1", name: "Payments" } }),
      ),
    ).toEqual({
      onCallDutyPolicyId: "policy-1",
      onCallDutyPolicyScheduleId: null,
    });
  });
});
