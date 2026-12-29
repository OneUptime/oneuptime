import type { OnCallOverrideItem } from "../api/types";

/*
 * WHAT AN OVERRIDE APPLIES TO, AS THE APP READS AND SAYS IT.
 *
 * One schedule (#16273), one policy, or - naming neither - every policy in
 * the project. The app's copy of the server's rule (Common/Types/
 * OnCallDutyPolicy/UserOverrideUtil), which it does not import: a screen
 * that reads only the policy says "All on-call policies" of cover arranged
 * for one schedule, and nobody checks the others.
 */
export type OverrideScope = "schedule" | "policy" | "global";

// The policy or the schedule an override names, as a saved one is read.
export function getOverrideScopeIds(
  override: Pick<
    OnCallOverrideItem,
    | "onCallDutyPolicy"
    | "onCallDutyPolicyId"
    | "onCallDutyPolicySchedule"
    | "onCallDutyPolicyScheduleId"
  >,
): {
  onCallDutyPolicyId: string | null;
  onCallDutyPolicyScheduleId: string | null;
} {
  return {
    onCallDutyPolicyId:
      override.onCallDutyPolicyId || override.onCallDutyPolicy?._id || null,
    onCallDutyPolicyScheduleId:
      override.onCallDutyPolicyScheduleId ||
      override.onCallDutyPolicySchedule?._id ||
      null,
  };
}

export function getOverrideScope(ids: {
  onCallDutyPolicyId?: string | null | undefined;
  onCallDutyPolicyScheduleId?: string | null | undefined;
}): OverrideScope {
  if (ids.onCallDutyPolicyScheduleId) {
    return "schedule";
  }

  return ids.onCallDutyPolicyId ? "policy" : "global";
}

/*
 * The line a card and the edit sheet say it with: the schedule or the policy
 * by name, or that it is one when the reader may not read its name - never
 * that it is every policy.
 */
export function describeOverrideScope(override: OnCallOverrideItem): string {
  const scheduleName: string = override.onCallDutyPolicySchedule?.name || "";

  switch (getOverrideScope(getOverrideScopeIds(override))) {
    case "schedule":
      return scheduleName
        ? describeScheduleScope(scheduleName)
        : "Only on one schedule";
    case "policy":
      return override.onCallDutyPolicy?.name || "Only on one on-call policy";
    default:
      return "All on-call policies";
  }
}

// "Only on the schedule Payments Secondary".
export function describeScheduleScope(scheduleName: string): string {
  return `Only on the schedule ${scheduleName}`;
}
