import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import { getAcknowledgedSentence } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/OnCallTestPageWords";
import TranslatedSentence from "../../../UI/Components/TranslatedSentence/TranslatedSentence";
import {
  createTranslator,
  getTemplatePlaceholders,
  Translator,
} from "../../../UI/Utils/TranslateTemplate";
import { withPlainSpaces } from "../../../Types/NoBreakSpaces";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * A SENTENCE ENDS IN ONE FULL STOP, WHATEVER VALUE IT ENDS IN.
 *
 * Russian writes 14 seconds "14 сек.", German 5 minutes "5 Min.", and a
 * sentence that ended in one read "Ada Lovelace подтвердил по электронной
 * почте через 14 сек.." (#21832). Each front end's file has hundreds of
 * sentences in every language that end in a value, and no translator can
 * know which will be handed a shortened word, so the Translator writes one
 * full stop where the value brings its own (withOneFullStop), and a
 * sentence with the value drawn as an element does the same
 * (TranslatedSentence). This fills every such sentence of every front end
 * and language with a shortened unit.
 */

const PACKAGES: string = path.resolve(__dirname, "..", "..", "..", "..");

const FRONTEND_LOCALE_DIRS: Record<string, string> = {
  Dashboard: "App/FeatureSet/Dashboard/src/Locales",
  StatusPage: "App/FeatureSet/StatusPage/src/Locales",
  Accounts: "App/FeatureSet/Accounts/src/Locales",
  AdminDashboard: "App/FeatureSet/AdminDashboard/src/Locales",
  PublicDashboard: "App/FeatureSet/PublicDashboard/src/Locales",
};

// A value, then the sentence's own full stop.
const VALUE_THEN_FULL_STOP: RegExp =
  /\{\{\s*([\w.]+)\s*\}\}\.(?=[\s"'»”’)\]]|$)/gu;

// Two full stops, and not the three of an ellipsis.
const TWO_FULL_STOPS: RegExp = /(?<!\.)\.[\u2069\s]*\.(?!\.)/u;

// Shortened units as Russian, Intl's German and a 12-hour clock write them.
const SHORTENED: ReadonlyArray<string> = ["14 сек.", "5 Min.", "9:49 a. m."];

interface Sentence {
  app: string;
  language: string;
  key: string;
  text: string;
  // The values the sentence writes its full stop after.
  endingIn: Array<string>;
  translator: Translator;
}

const SENTENCES: Array<Sentence> = Object.entries(FRONTEND_LOCALE_DIRS).flatMap(
  ([app, directory]: [string, string]): Array<Sentence> => {
    const folder: string = path.join(PACKAGES, directory);

    return fs
      .readdirSync(folder)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      })
      .flatMap((file: string): Array<Sentence> => {
        const language: string = file.slice(0, -".json".length);
        const words: Record<string, unknown> = JSON.parse(
          fs.readFileSync(path.join(folder, file), "utf8"),
        ) as Record<string, unknown>;
        const translator: Translator = createTranslator(
          (text: string): string | undefined => {
            const value: unknown = words[text];

            return typeof value === "string" ? value : undefined;
          },
          language,
          { drawsOnPage: true },
        );

        return Object.entries(words).flatMap(
          ([key, text]: [string, unknown]): Array<Sentence> => {
            const endingIn: Array<string> =
              typeof text === "string"
                ? Array.from(text.matchAll(VALUE_THEN_FULL_STOP)).map(
                    (match: RegExpMatchArray): string => {
                      return match[1] as string;
                    },
                  )
                : [];

            return endingIn.length > 0
              ? [
                  {
                    app,
                    language,
                    key,
                    text: text as string,
                    endingIn,
                    translator,
                  },
                ]
              : [];
          },
        );
      });
  },
);

const valuesFor: (
  sentence: Sentence,
  shortened: string,
) => Record<string, string> = (
  sentence: Sentence,
  shortened: string,
): Record<string, string> => {
  const values: Record<string, string> = {};

  for (const name of getTemplatePlaceholders(sentence.text)) {
    values[name] = sentence.endingIn.includes(name) ? shortened : "x";
  }

  return values;
};

afterEach(() => {
  cleanup();
});

describe("a sentence that ends in a value", () => {
  test("there are hundreds in the Dashboard's Russian, and the value's full stop with the sentence's made two", () => {
    const inRussian: Array<Sentence> = SENTENCES.filter(
      (sentence: Sentence): boolean => {
        return sentence.app === "Dashboard" && sentence.language === "ru";
      },
    );

    expect(inRussian.length).toBeGreaterThan(1000);

    // Filled by hand, as the Translator did.
    for (const sentence of inRussian.slice(0, 20)) {
      const byHand: string = sentence.text.replace(
        VALUE_THEN_FULL_STOP,
        "14 сек..",
      );

      expect(byHand).toMatch(TWO_FULL_STOPS);
    }
  });

  test("has one full stop in every front end and language, its values set apart or not", () => {
    const twoFullStops: Array<string> = [];

    for (const sentence of SENTENCES) {
      for (const shortened of SHORTENED) {
        for (const setsValuesApart of [false, true]) {
          const read: string = sentence.translator.translateTemplate(
            sentence.key,
            valuesFor(sentence, shortened),
            { setsValuesApart },
          );

          if (TWO_FULL_STOPS.test(read)) {
            twoFullStops.push(`${sentence.app} ${sentence.language}: ${read}`);
          }
        }
      }
    }

    expect(twoFullStops).toEqual([]);
  });
});

describe("a test page's result", () => {
  const seconds: ReadonlyArray<number> = [1, 14, 21, 180, 3600];

  test("Russian says how long it took with one full stop", () => {
    const russian: Translator = dashboardTranslator("ru");
    const readAfter: (after: number) => string = (after: number): string => {
      return withPlainSpaces(
        getAcknowledgedSentence(russian, {
          acknowledgedByName: "Ada Lovelace",
          acknowledgedChannel: OnCallPageChannel.Email,
          acknowledgedAfterSeconds: after,
        }),
      );
    };

    expect(readAfter(14)).toBe(
      "Ada Lovelace подтвердил по электронной почте через 14 сек.",
    );
    expect(readAfter(21)).toBe(
      "Ada Lovelace подтвердил по электронной почте через 21 сек.",
    );
    expect(readAfter(180)).toBe(
      "Ada Lovelace подтвердил по электронной почте через 3 мин.",
    );
  });

  test("so does every language, by every way to answer", () => {
    const twoFullStops: Array<string> = [];

    for (const language of ["en", ...DASHBOARD_LANGUAGES]) {
      const translator: Translator = dashboardTranslator(language);

      for (const channel of Object.values(OnCallPageChannel)) {
        for (const after of seconds) {
          const read: string = getAcknowledgedSentence(translator, {
            acknowledgedByName: "Ada Lovelace",
            acknowledgedChannel: channel,
            acknowledgedAfterSeconds: after,
          });

          if (TWO_FULL_STOPS.test(read)) {
            twoFullStops.push(`${language}: ${read}`);
          }
        }
      }
    }

    expect(twoFullStops).toEqual([]);
  });
});

describe("a sentence whose value is drawn as an element", () => {
  // The on-call policy summary's, its duration in bold (OnCallPolicySummary).
  const CLIMBS: string =
    "The first level is notified immediately; if no one acknowledges, the alert climbs to the final level after {{duration}}.";

  const drawIn: (
    language: string,
    duration: string,
    renderText?: ((text: string) => ReactElement) | undefined,
  ) => Promise<HTMLElement> = async (
    language: string,
    duration: string,
    renderText?: ((text: string) => ReactElement) | undefined,
  ): Promise<HTMLElement> => {
    const instance: i18n = createInstance();

    await instance.init({
      lng: language,
      fallbackLng: "en",
      resources: {
        [language]: { translation: readDashboardLocale(language) },
      },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });

    render(
      <I18nextProvider i18n={instance}>
        <p data-testid="sentence">
          <TranslatedSentence
            template={CLIMBS}
            slots={{
              duration: (
                <strong data-testid="duration">
                  <span>{duration}</span>
                </strong>
              ),
            }}
            renderText={renderText}
          />
        </p>
      </I18nextProvider>,
    );

    return screen.getByTestId("sentence");
  };

  test("ends with the element's full stop, and the element keeps its text", async () => {
    const sentence: HTMLElement = await drawIn("ru", "30 мин.");

    expect(readDashboardLocale("ru")[CLIMBS]).toMatch(
      /через \{\{duration\}\}\.$/,
    );
    expect(sentence.textContent).toMatch(/через 30 мин\.$/);
    expect(screen.getByTestId("duration").textContent).toBe("30 мин.");
  });

  test("in Persian too, outside the marks that set the element apart", async () => {
    const sentence: HTMLElement = await drawIn("fa", "۹:۴۹ ق.ظ.");

    expect(withoutIsolateMarks(sentence.textContent || "")).not.toMatch(
      TWO_FULL_STOPS,
    );
    expect(sentence.textContent).toContain("۹:۴۹ ق.ظ.");
  });

  test("keeps its own full stop after a value with none", async () => {
    const sentence: HTMLElement = await drawIn("de", "30 Minuten");

    expect(sentence.textContent).toMatch(/30 Minuten\b.*\.$/);
  });

  test("draws no empty box where renderText draws the pieces", async () => {
    await drawIn("ru", "30 мин.", (text: string): ReactElement => {
      return <span data-testid="piece">{text}</span>;
    });

    for (const piece of screen.getAllByTestId("piece")) {
      expect(piece.textContent).not.toBe("");
    }
  });
});
