import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { getNotificationRuleSummary } from "../../../../App/FeatureSet/Dashboard/src/Components/Workspace/NotificationRuleForm/NotificationRuleCopy";
import {
  DESCRIPTION_TO_POST_COPY,
  DESCRIPTION_TO_POST_TITLE,
  DescriptionToPostCopy,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Workspace/NotificationRuleForm/NotificationRuleDescriptionCopy";
import NotificationRuleForm, {
  NotificationRuleFormPart,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Workspace/NotificationRuleForm/NotificationRuleForm";
import NotificationRuleUpdatesForm from "../../../../App/FeatureSet/Dashboard/src/Components/Workspace/NotificationRuleForm/NotificationRuleUpdatesForm";
import { isUpdatesEventType } from "../../../../App/FeatureSet/Dashboard/src/Components/Workspace/NotificationRuleForm/NotificationRuleUpdatesCopy";
import {
  DEFAULT_DASHBOARD_LANGUAGE,
  SUPPORTED_DASHBOARD_LANGUAGE_CODES,
} from "../../../Types/Dashboard/DashboardLanguage";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import {
  canChooseDescription,
  NotificationRuleDescription,
} from "../../../Types/Workspace/NotificationRules/NotificationRuleDescription";
import IncidentNotificationRule from "../../../Types/Workspace/NotificationRules/NotificationRuleTypes/IncidentNotificationRule";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { createTranslator } from "../../../UI/Utils/TranslateTemplate";
import {
  getRuntimeLocale,
  RuntimeLocaleTree,
} from "../../../UI/esbuild-locales";
import { DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

/*
 * HOW MUCH OF A DESCRIPTION A RULE'S MESSAGES SHOW (#14506).
 *
 * A customer's incidents carry long descriptions, and Slack showed all of
 * each: the channel was unreadable. A rule can now show the first lines
 * with a link to the rest, or leave the description out. Most rules want
 * all of it, so the choice is folded under More fields, at the end of the
 * Updates step - or of Destination, for a rule without that step:
 *
 *   > More fields · Description in Messages: First lines
 *
 * The steps as the rule form draws them, handing back the rule they edit;
 * the sentence under the form and on the rule's card; and the words in
 * every language the Dashboard speaks.
 */

const { Full, FirstLines, None } = NotificationRuleDescription;

const ALL_EVENT_TYPES: Array<NotificationRuleEventType> = Object.values(
  NotificationRuleEventType,
);

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

type Locale = Record<string, string>;

function readLocale(code: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${code}.json`), "utf8"),
  ) as Locale;
}

const ENGLISH: string = DEFAULT_DASHBOARD_LANGUAGE;
const fullEnglish: Locale = readLocale(ENGLISH);

// The Dashboard's i18next options (Utils/i18n.ts), its resources given here.
async function dashboardIn(language: string): Promise<i18n> {
  const shipped: (code: string) => { translation: RuntimeLocaleTree } = (
    code: string,
  ): { translation: RuntimeLocaleTree } => {
    return {
      translation: getRuntimeLocale({
        language: code,
        fallbackLanguage: ENGLISH,
        locale: readLocale(code) as unknown as RuntimeLocaleTree,
        fallback: fullEnglish as unknown as RuntimeLocaleTree,
      }),
    };
  };

  const instance: i18n = createInstance();

  await instance.init({
    lng: language,
    resources: { [ENGLISH]: shipped(ENGLISH), [language]: shipped(language) },
    partialBundledLanguages: true,
    fallbackLng: ENGLISH,
    supportedLngs: SUPPORTED_DASHBOARD_LANGUAGE_CODES,
    load: "currentOnly",
    interpolation: { escapeValue: false },
  });

  return instance;
}

function ruleOf(
  fields: Partial<IncidentNotificationRule>,
): IncidentNotificationRule {
  return {
    _type: "IncidentNotificationRule",
    shouldCreateNewChannel: false,
    shouldPostToExistingChannel: true,
    existingChannelNames: "#ops",
    ...fields,
  } as IncidentNotificationRule;
}

// The step of the form a kind of rule is asked on, if it is asked.
type Step = "Updates" | "Destination";

function Form(props: {
  step: Step;
  rule: IncidentNotificationRule;
  eventType: NotificationRuleEventType;
  onChange: (rule: IncidentNotificationRule) => void;
}): ReactElement {
  const [rule, setRule] = useState<IncidentNotificationRule>(props.rule);

  const onChange: (value: IncidentNotificationRule) => void = (
    value: IncidentNotificationRule,
  ): void => {
    setRule(value);
    props.onChange(value);
  };

  if (props.step === "Updates" && isUpdatesEventType(props.eventType)) {
    return (
      <NotificationRuleUpdatesForm
        value={rule}
        onChange={onChange}
        eventType={props.eventType}
        workspaceType={WorkspaceType.Slack}
      />
    );
  }

  return (
    <NotificationRuleForm
      part={NotificationRuleFormPart.Destination}
      value={rule}
      onChange={onChange}
      eventType={props.eventType}
      alertStates={[]}
      alertSeverities={[]}
      incidentSeverities={[]}
      incidentStates={[]}
      scheduledMaintenanceStates={[]}
      monitorStatus={[]}
      workspaceType={WorkspaceType.Slack}
      teams={[]}
      users={[]}
      microsoftTeamsTeams={[]}
      microsoftTeamsChats={[]}
    />
  );
}

// Draws a step, and returns the rules it hands back.
async function renderStep(data: {
  step: Step;
  eventType?: NotificationRuleEventType | undefined;
  rule?: IncidentNotificationRule | undefined;
  language?: string | undefined;
}): Promise<Array<IncidentNotificationRule>> {
  const changes: Array<IncidentNotificationRule> = [];
  const instance: i18n = await dashboardIn(data.language || ENGLISH);

  const App: FunctionComponent = (): ReactElement => {
    return (
      <I18nextProvider i18n={instance}>
        <Form
          step={data.step}
          rule={data.rule || ruleOf({})}
          eventType={data.eventType || NotificationRuleEventType.Incident}
          onChange={(rule: IncidentNotificationRule) => {
            changes.push(rule);
          }}
        />
      </I18nextProvider>
    );
  };

  await act(async (): Promise<void> => {
    render(<App />);
  });

  // BasicForm hands a change up once its initial values have settled.
  await act(async (): Promise<void> => {
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 50);
    });
  });

  return changes;
}

// The choice, open or folded; nothing where a step does not ask.
function choice(): HTMLElement | null {
  return screen.queryByTestId("notification-rule-description");
}

// The fold the choice is in: the last one of its step.
function fold(): HTMLElement {
  const folds: Array<HTMLElement> = screen.getAllByTestId(
    "folded-section-header",
  );

  return folds[folds.length - 1]!;
}

// What the folded line lists.
function foldedLine(): string {
  const lists: Array<HTMLElement> = screen.getAllByTestId(
    "folded-section-contents",
  );

  return (lists[lists.length - 1]!.textContent || "").trim();
}

function answers(): Array<string> {
  return within(choice()!)
    .getAllByRole("radio")
    .map((radio: HTMLElement): string => {
      return (
        document.querySelector(`label[for="${radio.id}"]`)?.textContent || ""
      );
    });
}

function answer(value: NotificationRuleDescription): HTMLElement {
  return within(choice()!).getByTestId(
    `notification-rule-description-${value}`,
  );
}

async function press(element: HTMLElement): Promise<void> {
  await userEvent.setup({ delay: null }).click(element);
}

function sentencesOf(
  eventType: NotificationRuleEventType,
  rule: IncidentNotificationRule,
): Array<string> {
  return getNotificationRuleSummary({
    rule: rule,
    eventType: eventType,
    workspaceType: WorkspaceType.Slack,
    translator: createTranslator((): undefined => {
      return undefined;
    }, "en"),
    userNames: [],
    teamNames: [],
    chatNames: [],
  });
}

afterEach(() => {
  cleanup();
});

describe("where the form asks", () => {
  test.each(ALL_EVENT_TYPES)(
    "a %s rule is asked once, on the step that says what it posts, if its messages carry a description",
    async (eventType: NotificationRuleEventType) => {
      const askedOn: Array<Step> = [];

      for (const step of ["Updates", "Destination"] as const) {
        if (step === "Updates" && !isUpdatesEventType(eventType)) {
          continue;
        }

        await renderStep({ step, eventType });

        if (choice()) {
          askedOn.push(step);
        }

        cleanup();
      }

      const expected: Array<Step> = !canChooseDescription(eventType)
        ? []
        : [isUpdatesEventType(eventType) ? "Updates" : "Destination"];

      expect(askedOn).toEqual(expected);
    },
  );
});

describe.each([
  ["Updates", NotificationRuleEventType.Incident],
  ["Updates", NotificationRuleEventType.OnCallDutyPolicy],
  ["Destination", NotificationRuleEventType.Monitor],
] as Array<[Step, NotificationRuleEventType]>)(
  "on the %s step of a %s rule",
  (step: Step, eventType: NotificationRuleEventType) => {
    test("is folded, on all of the description, and changes nothing by itself", async () => {
      const changes: Array<IncidentNotificationRule> = await renderStep({
        step,
        eventType,
      });

      expect(fold()).toHaveAccessibleName("More fields");
      expect(fold()).toHaveAttribute("aria-expanded", "false");
      expect(foldedLine()).toBe("Description in Messages");
      expect(choice()).not.toBeVisible();

      await press(fold());

      expect(
        within(choice()!).getByRole("radiogroup", {
          name: "Description in Messages",
        }),
      ).toBeVisible();
      expect(answers()).toEqual([
        "Full description",
        "First lines",
        "No description",
      ]);
      expect(answer(Full)).toBeChecked();
      expect(answer(FirstLines)).toHaveAccessibleDescription(
        "The first 5 lines, up to 300 characters, with a link to the rest.",
      );
      // One of the three is always picked: the field is not "(Optional)".
      expect(screen.queryByText(/Optional/)).not.toBeInTheDocument();
      expect(changes).toEqual([]);
    });

    test("a pick is saved on the rule, and Full description takes it off again", async () => {
      const rule: IncidentNotificationRule = ruleOf({
        archiveChannelAutomatically: true,
      });
      const changes: Array<IncidentNotificationRule> = await renderStep({
        step,
        eventType,
        rule,
      });

      await press(fold());
      await press(answer(None));

      await waitFor(() => {
        expect(answer(None)).toBeChecked();
      });
      // The rest of the rule is kept.
      expect(changes[changes.length - 1]).toEqual({
        ...rule,
        descriptionToPost: "None",
      });

      await press(answer(FirstLines));

      await waitFor(() => {
        expect(answer(FirstLines)).toBeChecked();
      });
      expect(changes[changes.length - 1]).toEqual({
        ...rule,
        descriptionToPost: "FirstLines",
      });

      await press(answer(Full));

      await waitFor(() => {
        expect(answer(Full)).toBeChecked();
      });
      // As a rule saved before the choice: no key at all once it is sent.
      expect(
        JSON.parse(JSON.stringify(changes[changes.length - 1])),
      ).not.toHaveProperty("descriptionToPost");
      expect(changes).toHaveLength(3);
    });

    test("a saved rule's choice is named on the folded line", async () => {
      await renderStep({
        step,
        eventType,
        rule: ruleOf({ descriptionToPost: FirstLines }),
      });

      expect(fold()).toHaveAttribute("aria-expanded", "false");
      expect(foldedLine()).toBe("Description in Messages: First lines");

      await press(fold());

      expect(answer(FirstLines)).toBeChecked();
    });
  },
);

test("the updates a rule posts and how much of a description it shows are kept side by side", async () => {
  const changes: Array<IncidentNotificationRule> = await renderStep({
    step: "Updates",
  });

  await press(fold());
  await press(answer(FirstLines));
  await press(screen.getByRole("radio", { name: "Key updates only" }));

  await waitFor(() => {
    expect(changes).toHaveLength(2);
  });
  expect(changes[1]).toEqual({
    ...ruleOf({ descriptionToPost: FirstLines }),
    updatesToPost: [
      "ResolvedAndReopened",
      "SeverityChanges",
      "PublicNotes",
      "Postmortem",
    ],
  });
});

test("a monitor rule's box under the step says what it leaves out as it is picked", async () => {
  await renderStep({
    step: "Destination",
    eventType: NotificationRuleEventType.Monitor,
  });

  const said: () => Array<string> = (): Array<string> => {
    return within(screen.getByTestId("notification-rule-summary"))
      .getAllByRole("listitem")
      .map((item: HTMLElement): string => {
        return item.textContent || "";
      });
  };

  expect(said()).toEqual(["Posts updates in #ops."]);

  await press(fold());
  await press(answer(None));

  await waitFor(() => {
    expect(said()).toEqual([
      "Posts updates in #ops.",
      "Leaves descriptions out of its messages.",
    ]);
  });
});

describe("what a rule says of it, under its form and on its card", () => {
  test.each(ALL_EVENT_TYPES)(
    "a %s rule says when it shows less than all of a description, if it can",
    (eventType: NotificationRuleEventType) => {
      const where: Array<string> = sentencesOf(eventType, ruleOf({}));
      const lessThanAll: (
        descriptionToPost: NotificationRuleDescription,
      ) => Array<string> = (
        descriptionToPost: NotificationRuleDescription,
      ): Array<string> => {
        const said: Array<string> = sentencesOf(
          eventType,
          ruleOf({ descriptionToPost }),
        );

        expect(said.slice(0, where.length)).toEqual(where);

        return said.slice(where.length);
      };
      const canChoose: boolean = canChooseDescription(eventType);

      expect(where.join(" ")).not.toContain("description");
      expect(lessThanAll(Full)).toEqual([]);
      expect(lessThanAll(FirstLines)).toEqual(
        canChoose
          ? [
              "Shows only the first lines of descriptions, with a link to the rest.",
            ]
          : [],
      );
      expect(lessThanAll(None)).toEqual(
        canChoose ? ["Leaves descriptions out of its messages."] : [],
      );
    },
  );

  test("a rule that posts nowhere yet has nothing to say of it", () => {
    expect(
      sentencesOf(
        NotificationRuleEventType.Incident,
        ruleOf({
          shouldPostToExistingChannel: false,
          descriptionToPost: None,
        }),
      ),
    ).toEqual([]);
  });
});

describe("in every language the Dashboard speaks", () => {
  const TEXTS: Array<string> = [
    DESCRIPTION_TO_POST_TITLE,
    ...Object.values(DESCRIPTION_TO_POST_COPY).flatMap(
      (copy: DescriptionToPostCopy): Array<string> => {
        return [copy.title, copy.description, copy.sentence || ""].filter(
          Boolean,
        );
      },
    ),
  ];

  test("en.json holds every sentence as it is written", () => {
    expect(TEXTS).toHaveLength(9);

    for (const text of TEXTS) {
      expect(fullEnglish[text]).toBe(text);
    }
  });

  test.each([...DASHBOARD_LANGUAGES])(
    "%s words every sentence, with the numbers of the first lines",
    (language: string) => {
      const words: Locale = readLocale(language);

      for (const text of TEXTS) {
        expect({ text, words: words[text]?.trim() }).not.toEqual({
          text,
          words: text,
        });
        expect(words[text]?.trim()).toBeTruthy();
      }

      const firstLines: string =
        words[DESCRIPTION_TO_POST_COPY[FirstLines].description] || "";

      expect(firstLines).toMatch(language === "fa" ? /۵.*۳۰۰/ : /5.*300/);
    },
  );

  test("a German reader reads the choice, and what the folded line says of it", async () => {
    await renderStep({
      step: "Updates",
      rule: ruleOf({ descriptionToPost: None }),
      language: "de",
    });

    expect(foldedLine()).toBe(
      "Beschreibung in Nachrichten: Keine Beschreibung",
    );

    await press(fold());

    expect(answers()).toEqual([
      "Vollständige Beschreibung",
      "Erste Zeilen",
      "Keine Beschreibung",
    ]);
    expect(answer(None)).toHaveAccessibleDescription(
      "Der Rest der Nachricht bleibt gleich.",
    );
  });
});
