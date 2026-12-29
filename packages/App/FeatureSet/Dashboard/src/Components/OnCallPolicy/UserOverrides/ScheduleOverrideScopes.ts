import { UserOverrideDialogTarget } from "./UserOverrideOverlapCheck";
import {
  UserOverridePolicy,
  getDistinctPolicies,
  getPoliciesToOffer,
} from "./UserOverridePolicies";
import OnCallDutyPolicyUserOverride from "Common/Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import UserOverrideAddAccessUtil, {
  UserOverrideAddAccess,
} from "Common/Types/OnCallDutyPolicy/UserOverrideAddAccess";
import UserOverrideUtil, {
  UserOverrideScope,
} from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import {
  SentenceOptions,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * WHERE AN OVERRIDE ADDED FROM A SCHEDULE APPLIES (issue #16273).
 *
 * Cover could only be booked for one on-call policy or for all of them, and a
 * policy pages every schedule it uses: covering one shift on Secondary could
 * change who is on call for Primary. So an override added from a schedule -
 * on its Overrides page, with "Skip until..." on its layers, from a shift on
 * a calendar or with "Get cover" - is for that schedule, unless whoever adds
 * it says otherwise:
 *
 *   - This schedule: the shifts on it, whichever policies use it, now or
 *     later, and nothing else. Every dialog starts on it.
 *   - All policies: a global override, for somebody who is away altogether.
 *   - One policy that uses the schedule: the pages from it, on every
 *     schedule it uses.
 *
 * Only what the reader may add is offered (UserOverridePolicies): somebody
 * whose permission covers one team's policies and schedules finds those.
 *
 * React-free, so its tests read it without a page.
 */

export interface ScheduleOverrideScope {
  kind: UserOverrideScope;
  // The policy, for the kind that is for one.
  policy?: UserOverridePolicy | undefined;
}

export const SCHEDULE_OVERRIDE_THIS_SCHEDULE_LABEL: string =
  translationKey("This schedule");

export const SCHEDULE_OVERRIDE_ALL_POLICIES_LABEL: string =
  translationKey("All policies");

export const SCHEDULE_OVERRIDE_ON_SCHEDULE_TEXT: string = translationKey(
  "Only shifts on this schedule, whichever policies use it. No other schedule changes.",
);

export const SCHEDULE_OVERRIDE_EVERYWHERE_TEXT: string = translationKey(
  "Every schedule and every policy that pages the person who is away.",
);

export const SCHEDULE_OVERRIDE_ON_POLICY_TEXT: string = translationKey(
  "Only pages from {{policy}}, on every schedule it uses.",
);

/*
 * Where the reader may add an override from a schedule, the one a dialog
 * starts on first: the schedule, every policy, then each policy that uses
 * the schedule.
 */
export const getScheduleOverrideScopes: (data: {
  onCallDutyPolicyScheduleId: string;
  // The policies that page through the schedule.
  policies: Array<UserOverridePolicy>;
  /*
   * What the server lets the reader add, for one whose permission covers
   * only some policies and schedules; null for one who may add anywhere.
   */
  access: UserOverrideAddAccess | null;
}) => Array<ScheduleOverrideScope> = (data: {
  onCallDutyPolicyScheduleId: string;
  policies: Array<UserOverridePolicy>;
  access: UserOverrideAddAccess | null;
}): Array<ScheduleOverrideScope> => {
  const access: UserOverrideAddAccess | null = data.access;
  const scopes: Array<ScheduleOverrideScope> = [];

  if (
    !access ||
    UserOverrideAddAccessUtil.mayAddOnSchedule(
      access,
      data.onCallDutyPolicyScheduleId,
    )
  ) {
    scopes.push({ kind: UserOverrideScope.Schedule });
  }

  if (!access || access.global) {
    scopes.push({ kind: UserOverrideScope.Global });
  }

  const policies: Array<UserOverridePolicy> = access
    ? getPoliciesToOffer({ policies: data.policies, access: access })
    : getDistinctPolicies(data.policies);

  for (const policy of policies) {
    scopes.push({ kind: UserOverrideScope.Policy, policy: policy });
  }

  return scopes;
};

/*
 * A scope as one value: what a picker's option and a filter hold. A policy's
 * is its id, which no word below is.
 */
export const getScheduleOverrideScopeKey: (
  scope: ScheduleOverrideScope,
) => string = (scope: ScheduleOverrideScope): string => {
  return scope.policy ? scope.policy.id.toLowerCase() : scope.kind;
};

// A saved override's scope as the same value: its policy's id, or the kind.
export const getSavedOverrideScopeKey: (
  override: OnCallDutyPolicyUserOverride,
) => string = (override: OnCallDutyPolicyUserOverride): string => {
  const policyId: string = override.onCallDutyPolicyId?.toString() || "";

  return (
    policyId.toLowerCase() ||
    UserOverrideUtil.getScope({
      onCallDutyPolicyScheduleId:
        override.onCallDutyPolicyScheduleId?.toString() || null,
    })
  );
};

// The scope `key` names among `scopes`, or the one a dialog starts on.
export const findScheduleOverrideScope: (
  scopes: Array<ScheduleOverrideScope>,
  key: string | null,
) => ScheduleOverrideScope | undefined = (
  scopes: Array<ScheduleOverrideScope>,
  key: string | null,
): ScheduleOverrideScope | undefined => {
  return (
    scopes.find((scope: ScheduleOverrideScope): boolean => {
      return getScheduleOverrideScopeKey(scope) === key;
    }) || scopes[0]
  );
};

// What an override with that scope is saved for: the schedule, the policy, or neither.
export const getScheduleOverrideTarget: (
  scope: ScheduleOverrideScope,
  onCallDutyPolicyScheduleId: string,
) => UserOverrideDialogTarget = (
  scope: ScheduleOverrideScope,
  onCallDutyPolicyScheduleId: string,
): UserOverrideDialogTarget => {
  return {
    onCallDutyPolicyId: scope.policy?.id || null,
    onCallDutyPolicyScheduleId:
      scope.kind === UserOverrideScope.Schedule
        ? onCallDutyPolicyScheduleId
        : null,
  };
};

/*
 * A policy's name keeps its own direction inside the sentence, on a page
 * read right to left too.
 */
const NAME_IN_SENTENCE: SentenceOptions = { setsValuesApart: true };

// What an override with that scope changes, in the reader's language.
export const describeScheduleOverrideScope: (
  scope: ScheduleOverrideScope,
  translator: Translator,
) => string = (
  scope: ScheduleOverrideScope,
  translator: Translator,
): string => {
  if (scope.policy) {
    return translator.translateTemplate(
      SCHEDULE_OVERRIDE_ON_POLICY_TEXT,
      { policy: scope.policy.name },
      NAME_IN_SENTENCE,
    );
  }

  return translator.translateTemplate(
    scope.kind === UserOverrideScope.Schedule
      ? SCHEDULE_OVERRIDE_ON_SCHEDULE_TEXT
      : SCHEDULE_OVERRIDE_EVERYWHERE_TEXT,
  );
};
