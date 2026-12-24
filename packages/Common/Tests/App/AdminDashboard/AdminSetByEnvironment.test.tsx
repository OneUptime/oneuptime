import { afterEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import path from "path";
import React, { FunctionComponent, ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import AdminI18n from "../../../../App/FeatureSet/AdminDashboard/src/Utils/i18n";
import {
  CALL_PROVIDER,
  CALL_VOICE,
  EMAIL_SETTINGS,
  GLOBAL_PROBE,
  LLM_PROVIDER,
  markSetByEnvironment,
  PROJECT_CALL_VOICES,
  saySetByEnvironment,
  SetByEnvironment,
  SMS_PROVIDER,
  TWILIO_ACCOUNT,
} from "../../../../App/FeatureSet/AdminDashboard/src/Utils/SetByEnvironment";
import { withoutIsolates } from "../../../UI/Utils/CodeReadsAsWritten";
import { Translator } from "../../../UI/Utils/TranslateTemplate";
import useTranslator from "../../../UI/Utils/UseTranslator";
import {
  ADMIN_DASHBOARD_CODES,
  readAdminDashboardLocale,
} from "../../Helpers/AdminDashboardLocales";
import {
  DrawnLine,
  drawLine,
  getDrawnText,
  isDrawnAsWritten,
} from "../../Helpers/BidiLayout";

/*
 * WHAT AN ENVIRONMENT VARIABLE SETS IS SAID IN ONE SENTENCE (#20647), on
 * every page of the Admin Dashboard: by which variable, and where it is
 * changed. In a list the row has a mark that says it (#20673). That each
 * page says it is in the test of the page.
 */

const SENTENCE: string =
  "Set by {{variable}} in config.env ({{helmValue}} in the Helm chart's values). Change it there and restart OneUptime.";

const MARK: string = "Set by {{variable}}";

// The one with the longer name first, as GLOBAL_TWILIO_* begins it too.
const ALL: Array<SetByEnvironment> = [
  CALL_VOICE,
  PROJECT_CALL_VOICES,
  TWILIO_ACCOUNT,
  EMAIL_SETTINGS,
  SMS_PROVIDER,
  CALL_PROVIDER,
  LLM_PROVIDER,
  GLOBAL_PROBE,
];

interface ListedSetting {
  name: string;
  overridesPage?: string | undefined;
  helmValue?: string | undefined;
}

// The list of settings, as the server is built with it.
const SETTINGS: Array<ListedSetting> = (
  JSON.parse(
    fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../..",
        "rust/crates/ou-config/src/settings_list.json",
      ),
      "utf8",
    ),
  ) as { settings: Array<ListedSetting> }
).settings;

// The sentence, or the mark, as a language's locale file words it, with its values.
const wordIn: (
  language: string,
  by: SetByEnvironment,
  english?: string,
) => string = (
  language: string,
  by: SetByEnvironment,
  english: string = SENTENCE,
): string => {
  return (readAdminDashboardLocale(language)[english] as string)
    .replace("{{variable}}", by.variable)
    .replace("{{helmValue}}", by.helmValue);
};

const Words: FunctionComponent<{ by: SetByEnvironment }> = (props: {
  by: SetByEnvironment;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <>
      <p data-testid="sentence">{saySetByEnvironment(translator, props.by)}</p>
      <p data-testid="mark">{markSetByEnvironment(translator, props.by)}</p>
    </>
  );
};

// Both on a page of the Admin Dashboard, in the language its menu sets: the sentence.
const drawIn: (
  language: string,
  by: SetByEnvironment,
) => Promise<HTMLElement> = async (
  language: string,
  by: SetByEnvironment,
): Promise<HTMLElement> => {
  await act(async () => {
    await AdminI18n.changeLanguage(language);
  });
  expect(AdminI18n.resolvedLanguage).toBe(language);

  render(
    <I18nextProvider i18n={AdminI18n}>
      <Words by={by} />
    </I18nextProvider>,
  );

  return screen.getByTestId("sentence");
};

// What copying an element's text from the page puts on the clipboard.
const copyFromPage: (element: HTMLElement) => string = (
  element: HTMLElement,
): string => {
  const range: Range = document.createRange();

  range.selectNodeContents(element);
  window.getSelection()?.removeAllRanges();
  window.getSelection()?.addRange(range);

  const copied: Record<string, string> = {};
  const event: Event = new Event("copy", { bubbles: true, cancelable: true });

  Object.defineProperty(event, "clipboardData", {
    value: {
      setData: (type: string, data: string): void => {
        copied[type] = data;
      },
    },
  });
  element.dispatchEvent(event);

  // A copy no handler takes is the browser's: the selection as it is.
  return event.defaultPrevented
    ? (copied["text/plain"] as string)
    : (window.getSelection()?.toString() as string);
};

afterEach(async () => {
  cleanup();
  window.getSelection()?.removeAllRanges();
  await act(async () => {
    await AdminI18n.changeLanguage("en");
  });
});

describe("What an environment variable sets", () => {
  test("is named for every setting that decides over a page, as the list of settings names it", () => {
    const deciding: Array<ListedSetting> = SETTINGS.filter(
      (setting: ListedSetting): boolean => {
        return Boolean(setting.overridesPage);
      },
    );
    const named: Set<SetByEnvironment> = new Set<SetByEnvironment>();

    for (const setting of deciding) {
      const by: SetByEnvironment | undefined = ALL.find(
        (candidate: SetByEnvironment): boolean => {
          return setting.name.startsWith(candidate.variable.replace("*", ""));
        },
      );

      expect({
        setting: setting.name,
        isNamed: Boolean(
          by && (setting.helmValue || by.helmValue).startsWith(by.helmValue),
        ),
      }).toEqual({ setting: setting.name, isNamed: true });
      named.add(by!);
    }

    // And nothing is named that no setting decides over.
    expect(
      ALL.filter((by: SetByEnvironment): boolean => {
        return !named.has(by);
      }),
    ).toEqual([]);
  });

  test("is said in English with the variable and its place in the Helm chart", async () => {
    expect((await drawIn("en", SMS_PROVIDER)).textContent).toBe(
      "Set by GLOBAL_SMS_PROVIDER in config.env (smsProvider in the Helm chart's values). Change it there and restart OneUptime.",
    );
    expect(screen.getByTestId("mark").textContent).toBe(
      "Set by GLOBAL_SMS_PROVIDER",
    );
  });

  test.each(
    ADMIN_DASHBOARD_CODES.filter((language: string): boolean => {
      return language !== "en";
    }),
  )("is said in the reader's words: %s", async (language: string) => {
    const worded: string = wordIn(language, CALL_VOICE);

    expect(worded).not.toBe(wordIn("en", CALL_VOICE));

    for (const asWritten of [
      CALL_VOICE.variable,
      CALL_VOICE.helmValue,
      "config.env",
      "Helm",
      "OneUptime",
    ]) {
      expect(worded).toContain(asWritten);
    }

    expect(
      withoutIsolates(
        (await drawIn(language, CALL_VOICE)).textContent as string,
      ),
    ).toBe(worded);

    const marked: string = wordIn(language, CALL_VOICE, MARK);

    expect(marked).not.toBe(wordIn("en", CALL_VOICE, MARK));
    expect(marked).toContain(CALL_VOICE.variable);
    expect(
      withoutIsolates(screen.getByTestId("mark").textContent as string),
    ).toBe(marked);
  });

  /*
   * Between a Latin word and Persian or Arabic text, the last characters of
   * GLOBAL_EMAIL_* take the line's direction, and are drawn before the word
   * (#7804). So the page sets the name apart, and leaves the marks that do
   * so out of what is copied: a name pasted into config.env is the name.
   */
  test.each(
    ["fa", "ar"].flatMap((language: string) => {
      return ALL.map((by: SetByEnvironment): [string, string, string] => {
        return [language, by.variable, by.helmValue];
      });
    }),
  )(
    "is drawn and copied as it is written in a right-to-left language: %s, %s",
    async (language: string, variable: string, helmValue: string) => {
      const by: SetByEnvironment = { variable, helmValue };

      await drawIn(language, by);

      for (const [testId, english, codes] of [
        ["sentence", SENTENCE, [variable, "config.env", helmValue]],
        ["mark", MARK, [variable]],
      ] as Array<[string, string, Array<string>]>) {
        const words: HTMLElement = screen.getByTestId(testId);
        const shown: string = words.textContent as string;
        const line: DrawnLine = drawLine(shown, "rtl");

        for (const code of codes) {
          const at: number = shown.indexOf(code);

          expect({
            code,
            drawn: getDrawnText(line),
            isDrawnAsWritten: isDrawnAsWritten(line, at, at + code.length),
          }).toEqual({
            code,
            drawn: getDrawnText(line),
            isDrawnAsWritten: true,
          });
        }

        const worded: string = wordIn(language, by, english);

        expect(copyFromPage(words)).toBe(worded);

        // The negative control: not set apart, the name's end is drawn first.
        if (variable.endsWith("_*")) {
          expect(getDrawnText(drawLine(worded, "rtl"))).toContain(
            `*_${variable.replace("_*", "")}`,
          );
        }
      }
    },
  );
});
