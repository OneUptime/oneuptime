import { describe, expect, test } from "@jest/globals";
import {
  SCHEDULE_OVERRIDE_ALL_POLICIES_LABEL,
  SCHEDULE_OVERRIDE_EVERYWHERE_TEXT,
  SCHEDULE_OVERRIDE_ON_POLICY_TEXT,
  SCHEDULE_OVERRIDE_ON_SCHEDULE_TEXT,
  SCHEDULE_OVERRIDE_THIS_SCHEDULE_LABEL,
  ScheduleOverrideScope,
  describeScheduleOverrideScope,
  findScheduleOverrideScope,
  getSavedOverrideScopeKey,
  getScheduleOverrideScopeKey,
  getScheduleOverrideScopes,
  getScheduleOverrideTarget,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/ScheduleOverrideScopes";
import { UserOverridePolicy } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/UserOverridePolicies";
import OnCallDutyPolicyUserOverride from "../../../Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import ObjectID from "../../../Types/ObjectID";
import { UserOverrideAddAccess } from "../../../Types/OnCallDutyPolicy/UserOverrideAddAccess";
import { UserOverrideScope } from "../../../Types/OnCallDutyPolicy/UserOverrideUtil";
import { Translator } from "../../../Types/Translator";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  isWordedInDashboardLocale,
  placeholdersOf,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

/*
 * WHERE AN OVERRIDE ADDED FROM A SCHEDULE MAY GO (issue #16273;
 * Dashboard/src/Components/OnCallPolicy/UserOverrides/ScheduleOverrideScopes).
 *
 * This schedule first, then every policy, then each policy that uses the
 * schedule - and of those only what the server lets the reader add. What is
 * saved names the schedule, or the policy, or neither: never both, which the
 * server refuses.
 */

const SECONDARY: string = "1627a000-0000-4000-8000-0000000000e1";
const PRIMARY: string = "1627a000-0000-4000-8000-0000000000e2";

const PAYMENTS: UserOverridePolicy = {
  id: "1627a000-0000-4000-8000-0000000000d1",
  name: "Payments",
};
const CHECKOUT: UserOverridePolicy = {
  id: "1627a000-0000-4000-8000-0000000000d2",
  name: "Checkout",
};

const ENGLISH: Translator = dashboardTranslator("en");

function scopesFor(
  access: Partial<UserOverrideAddAccess> | null,
  policies: Array<UserOverridePolicy> = [PAYMENTS, CHECKOUT],
): Array<ScheduleOverrideScope> {
  return getScheduleOverrideScopes({
    onCallDutyPolicyScheduleId: SECONDARY,
    policies: policies,
    access: access && {
      global: false,
      onCallDutyPolicyIds: [],
      onCallDutyPolicyScheduleIds: [],
      ...access,
    },
  });
}

// What a list of scopes offers, in words short enough to compare.
function offered(scopes: Array<ScheduleOverrideScope>): Array<string> {
  return scopes.map((scope: ScheduleOverrideScope): string => {
    return scope.policy ? scope.policy.name : scope.kind;
  });
}

function saved(data: {
  policy?: string | undefined;
  schedule?: string | undefined;
}): OnCallDutyPolicyUserOverride {
  const override: OnCallDutyPolicyUserOverride =
    new OnCallDutyPolicyUserOverride();

  if (data.policy) {
    override.onCallDutyPolicyId = new ObjectID(data.policy);
  }

  if (data.schedule) {
    override.onCallDutyPolicyScheduleId = new ObjectID(data.schedule);
  }

  return override;
}

describe("what is offered", () => {
  test("to somebody who may add anywhere: the schedule first, then every policy, then each that uses it", () => {
    expect(offered(scopesFor(null))).toEqual([
      UserOverrideScope.Schedule,
      UserOverrideScope.Global,
      "Payments",
      "Checkout",
    ]);
  });

  test("a policy that names the schedule in several escalation rules is offered once", () => {
    expect(
      offered(
        scopesFor(null, [
          PAYMENTS,
          { ...PAYMENTS, id: PAYMENTS.id.toUpperCase() },
        ]),
      ),
    ).toEqual([
      UserOverrideScope.Schedule,
      UserOverrideScope.Global,
      "Payments",
    ]);
  });

  test("a schedule no policy uses can still be covered: on itself, or everywhere", () => {
    expect(offered(scopesFor(null, []))).toEqual([
      UserOverrideScope.Schedule,
      UserOverrideScope.Global,
    ]);
  });

  test.each([
    { may: "nothing", access: {}, offers: [] },
    {
      may: "the schedule only",
      access: { onCallDutyPolicyScheduleIds: [SECONDARY] },
      offers: [UserOverrideScope.Schedule],
    },
    {
      may: "the schedule, spelled in other letters",
      access: { onCallDutyPolicyScheduleIds: [SECONDARY.toUpperCase()] },
      offers: [UserOverrideScope.Schedule],
    },
    {
      may: "another schedule",
      access: { onCallDutyPolicyScheduleIds: [PRIMARY] },
      offers: [],
    },
    {
      may: "one of the policies",
      access: { onCallDutyPolicyIds: [CHECKOUT.id] },
      offers: ["Checkout"],
    },
    {
      may: "a policy that does not use the schedule",
      access: { onCallDutyPolicyIds: ["1627a000-0000-4000-8000-0000000000d9"] },
      offers: [],
    },
    {
      may: "the schedule and one of the policies",
      access: {
        onCallDutyPolicyIds: [PAYMENTS.id],
        onCallDutyPolicyScheduleIds: [SECONDARY],
      },
      offers: [UserOverrideScope.Schedule, "Payments"],
    },
    {
      may: "every policy at once, but not the schedule",
      access: { global: true },
      offers: [UserOverrideScope.Global],
    },
  ])(
    "to somebody the server lets add on $may",
    ({
      access,
      offers,
    }: {
      access: Partial<UserOverrideAddAccess>;
      offers: Array<string>;
    }) => {
      expect(offered(scopesFor(access))).toEqual(offers);
    },
  );
});

describe("what a scope is saved for", () => {
  const [onSchedule, everywhere, onPayments] = scopesFor(null) as [
    ScheduleOverrideScope,
    ScheduleOverrideScope,
    ScheduleOverrideScope,
  ];

  test("the schedule, neither, or the policy: never both", () => {
    expect(getScheduleOverrideTarget(onSchedule, SECONDARY)).toEqual({
      onCallDutyPolicyId: null,
      onCallDutyPolicyScheduleId: SECONDARY,
    });
    expect(getScheduleOverrideTarget(everywhere, SECONDARY)).toEqual({
      onCallDutyPolicyId: null,
      onCallDutyPolicyScheduleId: null,
    });
    expect(getScheduleOverrideTarget(onPayments, SECONDARY)).toEqual({
      onCallDutyPolicyId: PAYMENTS.id,
      onCallDutyPolicyScheduleId: null,
    });
  });

  test("a saved override's scope is the same value a filter and a picker hold", () => {
    expect(getSavedOverrideScopeKey(saved({ schedule: SECONDARY }))).toBe(
      getScheduleOverrideScopeKey(onSchedule),
    );
    expect(getSavedOverrideScopeKey(saved({}))).toBe(
      getScheduleOverrideScopeKey(everywhere),
    );
    expect(
      getSavedOverrideScopeKey(saved({ policy: PAYMENTS.id.toUpperCase() })),
    ).toBe(getScheduleOverrideScopeKey(onPayments));
  });

  test("a value nobody offers falls back to the scope the dialog starts on", () => {
    const scopes: Array<ScheduleOverrideScope> = scopesFor(null);

    expect(findScheduleOverrideScope(scopes, PAYMENTS.id)).toEqual(onPayments);
    expect(
      findScheduleOverrideScope(scopes, "1627a000-0000-4000-8000-0000000000d9"),
    ).toEqual(onSchedule);
    expect(findScheduleOverrideScope(scopes, null)).toEqual(onSchedule);
    expect(findScheduleOverrideScope([], null)).toBeUndefined();
  });
});

describe("what a scope says of itself", () => {
  test("each says how far it reaches", () => {
    expect(
      scopesFor(null).map((scope: ScheduleOverrideScope): string => {
        return describeScheduleOverrideScope(scope, ENGLISH);
      }),
    ).toEqual([
      "Only shifts on this schedule, whichever policies use it. No other schedule changes.",
      "Every schedule and every policy that pages the person who is away.",
      "Only pages from Payments, on every schedule it uses.",
      "Only pages from Checkout, on every schedule it uses.",
    ]);
  });

  test("a policy named like one of the page's own words keeps its name, in every language", () => {
    const scope: ScheduleOverrideScope = {
      kind: UserOverrideScope.Policy,
      policy: { id: PAYMENTS.id, name: "All policies" },
    };

    for (const language of DASHBOARD_LANGUAGES) {
      expect({
        language: language,
        text: describeScheduleOverrideScope(
          scope,
          dashboardTranslator(language),
        ),
      }).toEqual({
        language: language,
        text: expect.stringContaining("All policies"),
      });
    }
  });

  test.each(
    DASHBOARD_LANGUAGES.filter((language: string): boolean => {
      return language !== "en";
    }),
  )(
    "%s: every choice and what it says is worded in the language",
    (language: string) => {
      const words: Record<string, string> = readDashboardLocale(language);

      for (const key of [
        SCHEDULE_OVERRIDE_THIS_SCHEDULE_LABEL,
        SCHEDULE_OVERRIDE_ALL_POLICIES_LABEL,
        SCHEDULE_OVERRIDE_ON_SCHEDULE_TEXT,
        SCHEDULE_OVERRIDE_EVERYWHERE_TEXT,
        SCHEDULE_OVERRIDE_ON_POLICY_TEXT,
      ]) {
        expect({
          key: key,
          worded: isWordedInDashboardLocale(key, language),
          placeholders: placeholdersOf(words[key] || ""),
        }).toEqual({
          key: key,
          worded: true,
          placeholders: placeholdersOf(key),
        });
      }
    },
  );
});
