import { describe, expect, test } from "@jest/globals";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import {
  createTranslator,
  DEFAULT_LANGUAGE,
  getListSeparator,
  PluralTemplate,
  Translator,
} from "../../../Types/Translator";
import { formatNameList } from "../../../UI/Utils/NameList";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  isWordedInDashboardLocale,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import {
  buildSetupChecklist,
  getSetupStepDetailText,
  SetupChecklist,
  SetupChecklistInput,
  SetupSection,
  SetupStep,
  SetupStepDetailCopy,
  SetupStepDetailWords,
} from "../../../../App/FeatureSet/Dashboard/src/Components/UserSettings/SetupChecklist/ChecklistModel";
import { getChannelWordOfLabel } from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/NotificationChannelWords";
import {
  ReadinessCoverageCellWire,
  ReadinessMethodWire,
  UserReadinessWire,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/Readiness/ReadinessTypes";

/*
 * THE SETUP CHECKLIST SAYS WHAT IS LEFT TO DO IN THE READER'S LANGUAGE
 * (#11523).
 *
 * User Settings > Setup Checklist names what is wrong with each step: how
 * many methods wait to be verified, which severities have no rule, which
 * channels are switched on with nothing behind them. Each was an English
 * sentence glued from its values - "2 methods are still waiting to be
 * verified." - which no locale has a key for, and the tile looked it up:
 * every language read it in English, on a page a new person meets early.
 * So did the steps' fixed sentences ("You have no notification methods on
 * this project."), which no extraction had made keys either.
 *
 * A step carries its sentence now (SetupStepDetailWords): a key, a "one"
 * form where its words depend on a count, and its values, which are the
 * reader's words too - a severity OneUptime named in their language, one
 * the project named as written, a Notification Settings column as the page
 * draws it, the names joined as their language lists them.
 */

type Locale = Record<string, string>;

const ENGLISH: Locale = readDashboardLocale("en");
const ENGLISH_TRANSLATOR: Translator = createTranslator(
  undefined,
  DEFAULT_LANGUAGE,
);

// The isolates a sentence drawn on a page sets its values apart in.
const ISOLATES: RegExp = /[⁦-⁩]/g;

function method(
  methodType: string,
  isVerified: boolean,
  index: number = 0,
): ReadinessMethodWire {
  return {
    methodId: `method-${methodType}-${index}`,
    methodType: methodType,
    maskedIdentifier: "•••",
    isVerified: isVerified,
  };
}

function cell(
  ruleType: NotificationRuleType,
  severityName: string,
  hasRule: boolean,
  index: number,
): ReadinessCoverageCellWire {
  return {
    ruleType: ruleType,
    severityId: `${ruleType}-${index}`,
    severityName: severityName,
    hasRule: hasRule,
    isOptOut: false,
  };
}

function readiness(params: {
  methods: Array<ReadinessMethodWire>;
  coverage: Array<ReadinessCoverageCellWire>;
}): UserReadinessWire {
  return {
    userId: "99999999-9999-4999-8999-999999999999",
    userName: "Ada Lovelace",
    userEmail: "ada@example.com",
    status: params.methods.length > 0 ? "PartiallyReady" : "NotReachable",
    methods: params.methods,
    coverage: params.coverage,
    reasons: [],
    reachedVia: ["Schedule"],
    teams: [],
  };
}

/*
 * Every step with something to say: unverified methods, a severity of a
 * project's own with no rule (Sev2), two of OneUptime's default alert
 * severities (High, Low), four incident episode severities (three named
 * and one more), no alert episode severities at all, two channels switched
 * on with nothing behind them, and every optional step outstanding.
 */
function everyDetail(params: {
  unverified: number;
  emptyFields: number;
}): SetupChecklistInput {
  const methods: Array<ReadinessMethodWire> = [method("Email", true)];

  for (let index: number = 0; index < params.unverified; index++) {
    methods.push(method("SMS", false, index));
  }

  return {
    readiness: readiness({
      methods: methods,
      coverage: [
        cell(NotificationRuleType.ON_CALL_EXECUTED_INCIDENT, "Sev1", true, 1),
        cell(NotificationRuleType.ON_CALL_EXECUTED_INCIDENT, "Sev2", false, 2),
        ...["Sev1", "Sev2", "Sev3", "Sev4"].map(
          (name: string, index: number): ReadinessCoverageCellWire => {
            return cell(
              NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
              name,
              false,
              index,
            );
          },
        ),
        cell(NotificationRuleType.ON_CALL_EXECUTED_ALERT, "High", false, 1),
        cell(NotificationRuleType.ON_CALL_EXECUTED_ALERT, "Low", false, 2),
      ],
    }),
    isFallbackEnabled: true,
    isFallbackKnown: true,
    onCallShiftAlerts: { isKnown: true, hasAnyChannelEnabled: false },
    deliverableSettings: {
      isKnown: true,
      undeliverableChannels: ["SMS", "Call"],
    },
    incomingCall: {
      isKnown: true,
      hasPolicyInProject: true,
      hasVerifiedNumber: false,
    },
    slack: {
      isKnown: true,
      isConnectedForProject: true,
      isConnectedForUser: false,
    },
    microsoftTeams: {
      isKnown: true,
      isConnectedForProject: true,
      isConnectedForUser: false,
    },
    customFields: {
      isKnown: true,
      fieldCount: params.emptyFields,
      filledFieldCount: 0,
    },
    calendarFeed: { isKnown: true, hasEnabledLink: false },
  };
}

// Nothing added yet, and severities whose names did not come with the gap.
function nothingAdded(): SetupChecklistInput {
  return {
    ...everyDetail({ unverified: 0, emptyFields: 1 }),
    readiness: readiness({
      methods: [],
      coverage: [
        cell(NotificationRuleType.ON_CALL_EXECUTED_INCIDENT, "", false, 1),
        cell(NotificationRuleType.ON_CALL_EXECUTED_INCIDENT, "", false, 2),
        cell(NotificationRuleType.ON_CALL_EXECUTED_ALERT, "", false, 3),
      ],
    }),
  };
}

// A project with no severities of any kind: every rule type says so.
function noSeverities(): SetupChecklistInput {
  return {
    ...everyDetail({ unverified: 1, emptyFields: 1 }),
    readiness: readiness({ methods: [method("Email", true)], coverage: [] }),
  };
}

// Severities whose rules cannot page: through a channel that is off, and by a device that no longer receives (#18293).
function rulesThatCannotPage(): SetupChecklistInput {
  return {
    ...everyDetail({ unverified: 1, emptyFields: 1 }),
    readiness: readiness({
      methods: [method("Email", true)],
      coverage: [
        {
          ...cell(
            NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
            "Critical Incident",
            false,
            1,
          ),
          hasUnusableRule: true,
          channelsOff: ["SMS", "Call"],
        },
        {
          ...cell(
            NotificationRuleType.ON_CALL_EXECUTED_ALERT,
            "High",
            false,
            2,
          ),
          hasUnusableRule: true,
        },
      ],
    }),
  };
}

function stepsOf(checklist: SetupChecklist): Array<SetupStep> {
  return checklist.sections.flatMap(
    (section: SetupSection): Array<SetupStep> => {
      return section.steps;
    },
  );
}

function detailOf(input: SetupChecklistInput, key: string): SetupStep {
  const step: SetupStep | undefined = stepsOf(buildSetupChecklist(input)).find(
    (candidate: SetupStep): boolean => {
      return candidate.key === key;
    },
  );

  expect({ key, found: Boolean(step) }).toEqual({ key, found: true });

  return step!;
}

// Every step that has something to say, across the fixtures.
const STEPS_WITH_DETAILS: Array<SetupStep> = [
  ...stepsOf(
    buildSetupChecklist(everyDetail({ unverified: 2, emptyFields: 2 })),
  ),
  ...stepsOf(
    buildSetupChecklist(everyDetail({ unverified: 1, emptyFields: 1 })),
  ),
  ...stepsOf(buildSetupChecklist(nothingAdded())),
  ...stepsOf(buildSetupChecklist(noSeverities())),
  ...stepsOf(buildSetupChecklist(rulesThatCannotPage())),
].filter((step: SetupStep): boolean => {
  return step.detail.length > 0;
});

// The key a step's sentence is, and its English one form where it has one.
function keyOf(words: SetupStepDetailWords): string {
  return typeof words.sentence === "string"
    ? words.sentence
    : words.sentence.other;
}

// What a sentence must never say in another language: the English's own words.
const ENGLISH_PHRASES: ReadonlyArray<string> = [
  "You have no",
  "You have not generated",
  "still waiting to be verified",
  "No channel is switched on",
  "You switched on",
  "but have no verified method",
  "This project has no",
  "severities yet",
  "has no rule",
  "have no rule",
  "no rule works",
  "Switched off",
  "is not linked yet",
  "is still empty",
  "are still empty",
];

describe("each step's detail is a sentence of the locales", () => {
  test("the fixtures say every kind of detail there is", () => {
    const keys: Set<string> = new Set(
      STEPS_WITH_DETAILS.map((step: SetupStep): string => {
        return keyOf(step.detailWords!);
      }),
    );

    for (const sentence of [
      SetupStepDetailCopy.unverifiedMethods,
      SetupStepDetailCopy.unnamedSeveritiesWithoutRule,
      SetupStepDetailCopy.severitiesWithoutRule,
      SetupStepDetailCopy.moreSeveritiesWithoutRule,
      SetupStepDetailCopy.severitiesWithoutWorkingRule,
      SetupStepDetailCopy.severitiesWithChannelsOff,
      SetupStepDetailCopy.undeliverableChannels,
      SetupStepDetailCopy.emptyFields,
    ]) {
      const key: string =
        typeof sentence === "string" ? sentence : sentence.other;

      expect({ key, said: keys.has(key) }).toEqual({ key, said: true });
    }

    // And the fixed ones: no method yet, each rule type with no severities, the workspaces.
    for (const fixed of [
      "You have no notification methods on this project.",
      "This project has no incident severities yet.",
      "This project has no incident episode severities yet.",
      "This project has no alert severities yet.",
      "This project has no alert episode severities yet.",
      "No channel is switched on for the on-call roster notification, so your shift will start without telling you.",
      "You have no verified incoming call number on this project.",
      "This project is connected to Slack, but your account is not linked yet.",
      "This project is connected to Microsoft Teams, but your account is not linked yet.",
      "You have not generated a calendar link for this project yet.",
    ]) {
      expect({ fixed, said: keys.has(fixed) }).toEqual({ fixed, said: true });
    }
  });

  test("every detail is a key of the English locale, its one form beside it", () => {
    for (const step of STEPS_WITH_DETAILS) {
      const words: SetupStepDetailWords = step.detailWords!;
      const key: string = keyOf(words);

      expect({ step: step.key, key, english: ENGLISH[key] }).toEqual({
        step: step.key,
        key,
        english: key,
      });

      if (typeof words.sentence !== "string") {
        const plural: PluralTemplate = words.sentence;

        expect({ key, one: ENGLISH[`${key}_one`] }).toEqual({
          key,
          one: plural.one,
        });
        expect(typeof words.count).toBe("number");
      }
    }
  });

  test("its English, `detail`, is the same sentence filled, word for word as before", () => {
    for (const step of STEPS_WITH_DETAILS) {
      expect(step.detail).toBe(
        getSetupStepDetailText(step.detailWords!, ENGLISH_TRANSLATOR),
      );
    }

    const input: SetupChecklistInput = everyDetail({
      unverified: 2,
      emptyFields: 2,
    });

    expect(detailOf(input, "verify-methods").detail).toBe(
      "2 methods are still waiting to be verified.",
    );
    expect(detailOf(input, "incident-rules").detail).toBe("Sev2 has no rule.");
    expect(detailOf(input, "alert-rules").detail).toBe(
      "High and Low have no rule.",
    );
    expect(detailOf(input, "incident-episode-rules").detail).toBe(
      "Sev1, Sev2, Sev3 and 1 more have no rule.",
    );
    expect(detailOf(input, "alert-episode-rules").detail).toBe(
      "This project has no alert episode severities yet.",
    );
    expect(detailOf(input, "deliverable-settings").detail).toBe(
      "You switched on SMS and Call, but have no verified method there, so those updates are not sent.",
    );
    expect(detailOf(input, "custom-fields").detail).toBe(
      "2 fields are still empty.",
    );
    expect(detailOf(nothingAdded(), "incident-rules").detail).toBe(
      "2 severities have no rule.",
    );
    expect(detailOf(nothingAdded(), "add-method").detail).toBe(
      "You have no notification methods on this project.",
    );
  });

  test("a step with nothing to say has no words", () => {
    const complete: Array<SetupStep> = stepsOf(
      buildSetupChecklist(everyDetail({ unverified: 0, emptyFields: 0 })),
    ).filter((step: SetupStep): boolean => {
      return step.detail.length === 0;
    });

    expect(complete.length).toBeGreaterThan(0);

    for (const step of complete) {
      expect({ step: step.key, words: step.detailWords }).toEqual({
        step: step.key,
        words: null,
      });
    }
  });

  /*
   * What the tile did before: it looked `detail` up. A sentence glued from
   * its values is no key, so every language read it in English.
   */
  test("the glued English is no key, and looking it up reads English in every language (the bug)", () => {
    const glued: Array<string> = [
      "2 methods are still waiting to be verified.",
      "Sev2 has no rule.",
      "High and Low have no rule.",
      "You switched on SMS and Call, but have no verified method there, so those updates are not sent.",
      "2 fields are still empty.",
      "This project has no alert episode severities yet.",
    ];

    for (const english of glued.slice(0, 5)) {
      expect({ english, key: ENGLISH[english] }).toEqual({
        english,
        key: undefined,
      });
      expect(dashboardTranslator("de").translateText(english)).toBe(english);
    }

    // The fixed sentence is a key now, which it was not either.
    expect(ENGLISH[glued[5]!]).toBe(glued[5]);
  });
});

describe.each(DASHBOARD_LANGUAGES)("the details in %s", (language: string) => {
  const translator: Translator = dashboardTranslator(language);
  const words: Locale = readDashboardLocale(language);

  test("every detail is worded, its values in, no English left", () => {
    for (const step of STEPS_WITH_DETAILS) {
      const sentence: SetupStepDetailWords = step.detailWords!;
      const text: string = getSetupStepDetailText(sentence, translator, {
        setsValuesApart: true,
      }).replace(ISOLATES, "");

      expect({
        step: step.key,
        worded: isWordedInDashboardLocale(keyOf(sentence), language),
        isEnglish: text === step.detail,
      }).toEqual({ step: step.key, worded: true, isEnglish: false });

      for (const phrase of ENGLISH_PHRASES) {
        expect({
          step: step.key,
          text,
          phrase,
          says: text.includes(phrase),
        }).toEqual({ step: step.key, text, phrase, says: false });
      }

      // A severity the project named reads as written in every language.
      if (step.detail.startsWith("Sev2 has")) {
        expect(text).toContain("Sev2");
      }
    }
  });

  test("the channels are named as Notification Settings draws its columns", () => {
    const text: string = getSetupStepDetailText(
      detailOf(
        everyDetail({ unverified: 1, emptyFields: 1 }),
        "deliverable-settings",
      ).detailWords!,
      translator,
    );
    const call: string = words[getChannelWordOfLabel("Call")]!;

    expect(getChannelWordOfLabel("Call")).toBe("Call (phone call)");
    expect(getChannelWordOfLabel("SMS")).toBe("SMS");
    expect(text).toContain(call);
    expect(text).toContain(translator.translateTerm("SMS"));
  });

  test("OneUptime's default severities read in the language, joined as it lists names", () => {
    const text: string = getSetupStepDetailText(
      detailOf(everyDetail({ unverified: 1, emptyFields: 1 }), "alert-rules")
        .detailWords!,
      translator,
    );

    expect(text).toContain(words["High"]!);
    expect(text).toContain(words["Low"]!);
    expect(text).toContain(
      formatNameList([words["High"]!, words["Low"]!], "and", translator),
    );
  });

  test("three names and the rest: listed with the language's own separator", () => {
    const text: string = getSetupStepDetailText(
      detailOf(
        everyDetail({ unverified: 1, emptyFields: 1 }),
        "incident-episode-rules",
      ).detailWords!,
      translator,
    );

    expect(text).toContain(
      ["Sev1", "Sev2", "Sev3"].join(getListSeparator(language)),
    );
    expect(text).not.toContain("Sev4");
  });
});

/*
 * Each count-dependent sentence in the form its language reads at that
 * count (Intl.PluralRules): the "one" form at 1, and at 21 in Russian; the
 * general form at 2, 5 and 11, and at every count in Japanese and Chinese.
 */
const PLURAL_LANGUAGES: ReadonlyArray<string> = [
  "de",
  "fr",
  "ru",
  "ar",
  "hi",
  "ja",
  "zh-CN",
];

const LANGUAGES_WITHOUT_ONE: ReadonlyArray<string> = [
  "ja",
  "ko",
  "zh-CN",
  "zh-TW",
];

function expectedForm(
  language: string,
  plural: PluralTemplate,
  count: number,
  translator: Translator,
): string {
  const words: Locale = readDashboardLocale(language);
  const isOne: boolean =
    !LANGUAGES_WITHOUT_ONE.includes(language) &&
    new Intl.PluralRules(language).select(count) === "one";
  const form: string = isOne
    ? words[`${plural.other}_one`]!
    : words[plural.other]!;

  return form.split("{{count}}").join(translator.formatNumber(count));
}

describe.each(PLURAL_LANGUAGES)("the counts in %s", (language: string) => {
  const translator: Translator = dashboardTranslator(language);

  test.each([1, 2, 5, 11, 21])(
    "%i methods waiting, and %i fields empty, in the form the count takes",
    (count: number) => {
      const input: SetupChecklistInput = everyDetail({
        unverified: count,
        emptyFields: count,
      });

      for (const [key, plural] of [
        ["verify-methods", SetupStepDetailCopy.unverifiedMethods],
        ["custom-fields", SetupStepDetailCopy.emptyFields],
      ] as Array<[string, PluralTemplate]>) {
        const text: string = getSetupStepDetailText(
          detailOf(input, key).detailWords!,
          translator,
        );

        expect({ language, key, count, text }).toEqual({
          language,
          key,
          count,
          text: expectedForm(language, plural, count, translator),
        });
      }
    },
  );

  test("one severity named reads the one form, two the general one", () => {
    const one: string = getSetupStepDetailText(
      detailOf(everyDetail({ unverified: 1, emptyFields: 1 }), "incident-rules")
        .detailWords!,
      translator,
    );
    const two: string = getSetupStepDetailText(
      detailOf(everyDetail({ unverified: 1, emptyFields: 1 }), "alert-rules")
        .detailWords!,
      translator,
    );
    const words: Locale = readDashboardLocale(language);
    const key: string = SetupStepDetailCopy.severitiesWithoutRule.other;

    expect(one).toBe(
      (LANGUAGES_WITHOUT_ONE.includes(language)
        ? words[key]!
        : words[`${key}_one`]!
      )
        .split("{{names}}")
        .join("Sev2"),
    );
    expect(two).toBe(
      words[key]!.split("{{names}}").join(
        formatNameList([words["High"]!, words["Low"]!], "and", translator),
      ),
    );
  });
});

describe("four or more names are listed with the language's own separator", () => {
  const NAMES: Array<string> = ["a", "b", "c", "d"];

  test("in English, as before", () => {
    expect(formatNameList(NAMES, "and", ENGLISH_TRANSLATOR)).toBe(
      "a, b, c and d",
    );
  });

  test.each([
    ["fa", "a، b، c و d"],
    ["ar", "a، b، c وd"],
    ["zh-CN", "a、b、c 和 d"],
    ["ja", "a、b、c、d"],
    ["de", "a, b, c und d"],
  ])("in %s: %s", (language: string, expected: string) => {
    expect(
      formatNameList(NAMES, "and", dashboardTranslator(language)).replace(
        ISOLATES,
        "",
      ),
    ).toBe(expected);
  });
});
