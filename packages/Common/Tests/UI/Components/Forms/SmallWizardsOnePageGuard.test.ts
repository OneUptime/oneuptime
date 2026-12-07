// UX rule: Docs/ux/README.md#steps
import { describe, expect, test } from "@jest/globals";
import path from "path";
import {
  listScanRoots,
  listSourceFiles,
} from "../../../ForeignHiddenRuleGuard";
import {
  FormFacts,
  FormFieldFacts,
  FormStepFacts,
  countFormRows,
  findLongFormsWithoutSteps,
  findShortFormsWithSteps,
  scanFormFiles,
} from "../../../Helpers/FormStepsScan";

/*
 * "Please also find similar issues across the project and fix them as well.
 * The idea is to make software as simple as possible to use and reduce
 * decision paralysis." - the maintainer.
 *
 * A wizard step has to earn its place. These forms walked steps that did
 * not: the Admin Dashboard's Global LLM Providers had an Advanced step and,
 * where projects are billed for AI, a Cost step, one field each; Call & SMS
 * split the three values the Twilio console shows together across a Next;
 * WhatsApp asked six things on two steps when a message needs two; Invite
 * User could be finished on its first step without ever showing which team
 * the invitation was for; and a shared calendar link's settings dialog was
 * three steps for five settings, one of them a step of its own.
 *
 * Each is pinned here as it is now, read from the source by the same scan
 * the form guards use (Tests/Helpers/FormStepsScan): which steps it walks,
 * which fields are open and which are folded under Advanced. How they
 * render and save is tested on the real pages (Tests/App/AdminDashboard/
 * AdminSettingsFormsOnePage, Tests/App/Dashboard/
 * OnCallSharedCalendarFeedSettingsForm, Tests/App/AdminDashboard/
 * AdminAddToProjectMembersTeam).
 */

const REPOSITORY_ROOT: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "..",
  "..",
);

const ADMIN_DASHBOARD: string = "packages/App/FeatureSet/AdminDashboard/src";
const DASHBOARD: string = "packages/App/FeatureSet/Dashboard/src";

const files: Array<string> = listScanRoots(REPOSITORY_ROOT).flatMap(
  (root: string): Array<string> => {
    return listSourceFiles(root);
  },
);

const forms: Array<FormFacts> = scanFormFiles({
  repositoryRoot: REPOSITORY_ROOT,
  files,
});

function formIn(file: string, label: string): FormFacts {
  const found: Array<FormFacts> = forms.filter((form: FormFacts): boolean => {
    return form.file === file && form.label === label;
  });

  expect(found).toHaveLength(1);

  return found[0]!;
}

function keysOf(fields: Array<FormFieldFacts>): Array<string> {
  return fields.map((field: FormFieldFacts): string => {
    return field.key;
  });
}

function openFields(form: FormFacts): Array<FormFieldFacts> {
  return form.fields.filter((field: FormFieldFacts): boolean => {
    return field.collapsibleSection === undefined;
  });
}

function foldedFields(form: FormFacts): Array<FormFieldFacts> {
  return form.fields.filter((field: FormFieldFacts): boolean => {
    return field.collapsibleSection !== undefined;
  });
}

// Folded fields are one Advanced section: one header, built once.
function expectOneAdvancedSection(form: FormFacts): void {
  expect(
    Array.from(
      new Set(
        foldedFields(form).map((field: FormFieldFacts): string | undefined => {
          return field.collapsibleSection;
        }),
      ),
    ),
  ).toEqual(["advancedSection"]);

  // At the end, so the open fields read as one block above it.
  const folded: Array<FormFieldFacts> = foldedFields(form);

  expect(form.fields.slice(-folded.length)).toEqual(folded);
}

function expectOnePage(form: FormFacts): void {
  expect(form.hasSteps).toBe(false);
  expect(form.steps).toEqual([]);
  expect(form.uncountableReasons).toEqual([]);
  // No field is left naming a step the form no longer has.
  expect(
    form.fields.filter((field: FormFieldFacts): boolean => {
      return field.stepId !== undefined;
    }),
  ).toEqual([]);
}

describe("Admin Dashboard > Settings > Global LLM Providers", () => {
  const form: FormFacts = formIn(
    `${ADMIN_DASHBOARD}/Pages/Settings/LlmProviders/Index.tsx`,
    "ModelTable: Settings > Global LLM Providers",
  );

  /*
   * The form every LLM provider is added with (Common/UI/Components/AI/
   * LlmProviderFormFields): which provider, then how to reach it.
   */
  test("walks which provider, then how to reach it - no Advanced or Cost step", () => {
    expect(
      (form.steps || []).map((step: FormStepFacts) => {
        return { id: step.id, titleTexts: step.titleTexts };
      }),
    ).toEqual([
      { id: "provider", titleTexts: ["Provider"] },
      { id: "connection", titleTexts: ["Connection"] },
    ]);
  });

  test("folds the description, Additional Parameters, the response timeout, the fast model and both costs per million tokens at the end of Connection", () => {
    expect(
      keysOf(
        form.fields.filter((field: FormFieldFacts): boolean => {
          return field.stepId === "provider";
        }),
      ),
    ).toEqual(["llmType"]);
    expect(
      keysOf(
        form.fields.filter((field: FormFieldFacts): boolean => {
          return field.stepId === "connection";
        }),
      ),
    ).toEqual([
      "apiKey",
      "baseUrl",
      "modelName",
      "name",
      "description",
      "additionalParams",
      "requestTimeoutInSeconds",
      "fastModelName",
      "costPerMillionTokensInUSDCents",
      "fastModelCostPerMillionTokensInUSDCents",
    ]);
    expect(keysOf(foldedFields(form))).toEqual([
      "description",
      "additionalParams",
      "requestTimeoutInSeconds",
      "fastModelName",
      "costPerMillionTokensInUSDCents",
      "fastModelCostPerMillionTokensInUSDCents",
    ]);
    expectOneAdvancedSection(form);
  });

  // A global provider is every project's fallback, never one's default.
  test("has no default switch", () => {
    expect(keysOf(form.fields)).not.toContain("isDefault");
  });

  test("reads a free provider's cost of 0 as nothing set, so its Edit form does not say Configured", () => {
    const cost: FormFieldFacts | undefined = form.fields.find(
      (field: FormFieldFacts): boolean => {
        return field.key === "costPerMillionTokensInUSDCents";
      },
    );

    expect(cost?.defaultValue).toBe("0");
  });
});

describe("Admin Dashboard > Settings > Call & SMS", () => {
  const form: FormFacts = formIn(
    `${ADMIN_DASHBOARD}/Pages/Settings/CallSMS/Index.tsx`,
    "CardModelDetail: Call and SMS Settings",
  );

  /*
   * What the account is used for first - calls and SMS, SMS only or calls
   * only - then the account, its token and the number that answer takes:
   * the primary number for calls (written once for calls and SMS and once
   * for calls only, each with its own help), or the SMS numbers, open and
   * required, for SMS only. Each is shown for one answer alone, so the page
   * shows four open rows at most, as before the choice: the answer, the
   * account, its token and one number.
   */
  test("is one page: what the account is for, the account, its token and the number that takes, with the extra numbers folded", () => {
    expectOnePage(form);
    expect(keysOf(openFields(form))).toEqual([
      "twilioUsedFor",
      "twilioAccountSID",
      "twilioAuthToken",
      "twilioPrimaryPhoneNumber",
      "twilioPrimaryPhoneNumber",
      "twilioSmsPhoneNumbers",
    ]);
    // Every number field follows the answer.
    expect(
      openFields(form)
        .slice(3)
        .every((field: FormFieldFacts): boolean => {
          return field.isConditional;
        }),
    ).toBe(true);
    /*
     * Folded with the extra numbers: the numbers SMS go out from instead,
     * for numbers that can only make calls (Singapore's national numbers
     * are voice-only) - on an account used for calls and SMS.
     */
    expect(keysOf(foldedFields(form))).toEqual([
      "twilioSmsPhoneNumbers",
      "twilioSecondaryPhoneNumbers",
    ]);
    expectOneAdvancedSection(form);
    // As the scan reads them: every conditional field a row.
    expect(countFormRows(form)).toBe(7);
  });
});

describe("Admin Dashboard > Settings > WhatsApp", () => {
  const form: FormFacts = formIn(
    `${ADMIN_DASHBOARD}/Pages/Settings/WhatsApp/Index.tsx`,
    "CardModelDetail: Meta WhatsApp Settings",
  );

  test("is one page: the two values a message is sent with, the rest folded", () => {
    expectOnePage(form);
    expect(keysOf(openFields(form))).toEqual([
      "metaWhatsAppAccessToken",
      "metaWhatsAppPhoneNumberId",
    ]);
    // The webhook's two settings first, then the IDs kept for reference.
    expect(keysOf(foldedFields(form))).toEqual([
      "metaWhatsAppWebhookVerifyToken",
      "metaWhatsAppAppSecret",
      "metaWhatsAppBusinessAccountId",
      "metaWhatsAppAppId",
    ]);
    expectOneAdvancedSection(form);
  });

  test("is a short form: three rows, which needs no allowlist entry", () => {
    expect(countFormRows(form)).toBe(3);
    expect(findLongFormsWithoutSteps([form])).toEqual([]);
    expect(findShortFormsWithSteps([form])).toEqual([]);
  });
});

describe("Admin Dashboard > Project > Users > Invite User", () => {
  const form: FormFacts = formIn(
    `${ADMIN_DASHBOARD}/Pages/Projects/View/Users.tsx`,
    "ModelFormModal: Invite New User",
  );

  test("is one page, as the Dashboard's Invite User is, with the team and the auto-accept box in view", () => {
    expectOnePage(form);
    expect(keysOf(form.fields)).toEqual([
      "email",
      "name",
      "team",
      "hasAcceptedInvitation",
    ]);
    expect(foldedFields(form)).toEqual([]);
    // The name only for a whole address, never for a person picked.
    expect(
      form.fields
        .filter((field: FormFieldFacts): boolean => {
          return field.isConditional;
        })
        .map((field: FormFieldFacts): string => {
          return field.key;
        }),
    ).toEqual(["name"]);
  });

  test("the Dashboard's Invite User is one page too", () => {
    const dashboardInvite: FormFacts = formIn(
      `${DASHBOARD}/Pages/Users/Index.tsx`,
      "ModelFormModal: Invite New User",
    );

    expect(dashboardInvite.hasSteps).toBe(false);
    expect(keysOf(dashboardInvite.fields)).toEqual([
      "email",
      "name",
      "team",
      "phone",
    ]);
  });
});

describe("On-Call > a shared calendar link's settings", () => {
  const form: FormFacts = formIn(
    `${DASHBOARD}/Components/OnCallPolicy/CalendarFeed/SharedCalendarFeedCard.tsx`,
    "CardModelDetail: Shared Calendar Feed > Settings",
  );

  test("are one page, in the order the card lists them", () => {
    expectOnePage(form);
    expect(keysOf(form.fields)).toEqual([
      "includeCoverageGaps",
      "minimumGapMinutes",
      "pastDays",
      "futureDays",
      "rotateWhenMemberLeaves",
    ]);
    expect(foldedFields(form)).toEqual([]);
  });

  test("show the minimum gap only while coverage gaps are shown", () => {
    expect(
      form.fields
        .filter((field: FormFieldFacts): boolean => {
          return field.isConditional;
        })
        .map((field: FormFieldFacts): string => {
          return field.key;
        }),
    ).toEqual(["minimumGapMinutes"]);
  });

  test("match the personal link's settings, which are one page too", () => {
    const personal: FormFacts = formIn(
      `${DASHBOARD}/Components/OnCallPolicy/CalendarFeed/PersonalCalendarFeedCard.tsx`,
      "CardModelDetail: Calendar Feed > Settings",
    );

    expect(personal.hasSteps).toBe(false);
  });
});

/*
 * Three of them show four or five rows, which the long form rule would walk
 * through steps: LongFormStepsGuard lists each in LONG_FORMS_WITHOUT_STEPS
 * with the reason it is better on one page, and fails when an entry stops
 * matching a long form without steps.
 */
describe("the one-page forms above that show more than three rows", () => {
  test.each([
    [
      `${ADMIN_DASHBOARD}/Pages/Settings/CallSMS/Index.tsx`,
      "CardModelDetail: Call and SMS Settings",
    ],
    [
      `${ADMIN_DASHBOARD}/Pages/Projects/View/Users.tsx`,
      "ModelFormModal: Invite New User",
    ],
    [
      `${DASHBOARD}/Components/OnCallPolicy/CalendarFeed/SharedCalendarFeedCard.tsx`,
      "CardModelDetail: Shared Calendar Feed > Settings",
    ],
  ])(
    "%s is read as a long form without steps, which is listed with its reason",
    (file: string, label: string) => {
      expect(findLongFormsWithoutSteps([formIn(file, label)])).toHaveLength(1);
    },
  );
});
