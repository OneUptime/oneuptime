import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import path from "path";
import React from "react";
import { Orange } from "../../../Types/BrandColors";
import { StateListType } from "../../../Utils/StateOrder";
import EventSeverityPicker, {
  EventSeverityOption,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventSeverityPicker";

/*
 * The severity picker on an incident's or an alert's page tells a screen
 * reader what it does and what the severity is now. It was built as
 * `${t("Change severity")}: ${name}`: a translated phrase with the name
 * glued on after English's colon, in English's order, in every language
 * (#12092). It is one sentence with the severity as its placeholder, so
 * each language words it whole: the name where the language puts it, with
 * the language's own punctuation.
 */

const KEY: string = "Change severity: {{severity}}";

// A severity its owner named: drawn as written, never looked up.
const SEVERITY_NAME: string = "Payments P1";

const LOCALES_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

let mockWordings: Record<string, string> = {};
let mockLanguage: string = "en";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return mockWordings[key] ?? options?.defaultValue ?? key;
        },
        i18n: { language: mockLanguage },
      };
    },
  };
});

const readLocale: (language: string) => Record<string, string> = (
  language: string,
): Record<string, string> => {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIRECTORY, `${language}.json`), "utf8"),
  ) as Record<string, string>;
};

const renderTrigger: () => HTMLElement = (): HTMLElement => {
  render(
    <EventSeverityPicker
      severity={{ name: SEVERITY_NAME, color: Orange }}
      config={{
        currentSeverityId: "sev-1",
        severityList: StateListType.IncidentSeverity,
        loadSeverities: async (): Promise<Array<EventSeverityOption>> => {
          return [];
        },
        onSelect: async (): Promise<void> => {},
      }}
    />,
  );

  return screen.getByTestId("event-severity-picker-trigger");
};

describe("the severity picker's name for a screen reader (#12092)", () => {
  afterEach(() => {
    cleanup();
    mockWordings = {};
    mockLanguage = "en";
  });

  test("reads the severity in English's sentence", () => {
    mockWordings = readLocale("en");

    expect(renderTrigger()).toHaveAttribute(
      "aria-label",
      "Change severity: Payments P1",
    );
  });

  test("puts the severity where the language's sentence puts it", () => {
    mockLanguage = "ja";
    mockWordings = { [KEY]: "{{severity}} の重大度を変更" };

    expect(renderTrigger()).toHaveAttribute(
      "aria-label",
      "Payments P1 の重大度を変更",
    );
  });

  test("every Dashboard language words the sentence whole, and the picker reads it", () => {
    const languages: Array<string> = fs
      .readdirSync(LOCALES_DIRECTORY)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      })
      .map((file: string): string => {
        return file.replace(/\.json$/, "");
      });

    expect(languages).toContain("en");
    expect(languages.length).toBeGreaterThanOrEqual(18);

    for (const language of languages) {
      const wordings: Record<string, string> = readLocale(language);
      const wording: string | undefined = wordings[KEY];

      expect({ language, wording }).toEqual({
        language,
        wording: expect.stringContaining("{{severity}}"),
      });

      mockLanguage = language;
      mockWordings = wordings;

      /*
       * The words of the language's sentence. The translator holds French's
       * colon to the word before it with a no-break space; which space it
       * is doesn't change what a screen reader says.
       */
      expect({
        language,
        name: (renderTrigger().getAttribute("aria-label") || "").replace(
          /[\u00a0\u202f]/g,
          " ",
        ),
      }).toEqual({
        language,
        name: (wording as string).replace("{{severity}}", SEVERITY_NAME),
      });

      cleanup();
    }
  });
});
