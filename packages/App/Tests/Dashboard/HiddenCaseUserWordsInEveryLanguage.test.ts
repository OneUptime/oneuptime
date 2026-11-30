import { describe, expect, test } from "@jest/globals";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  placeholdersOf,
  readDashboardLocale,
} from "Common/Tests/Helpers/DashboardLocales";
import {
  ADDRESS_HIDDEN_FROM_CASE,
  STEP_FIND_HIDDEN_ADDRESS,
  STEP_FIND_HIDDEN_USER,
  USER_HIDDEN_FROM_CASE,
} from "Common/Utils/SecurityCase/ResponsePlan/ResponsePlanWords";

/*
 * THE WORDS OF A CASE WHOSE USER A SCRUB RULE HID, IN EVERY LANGUAGE THE
 * DASHBOARD SHIPS - read from its locale files as they ship.
 *
 * Where a case's Response Plan would say to suspend the account, a case
 * whose every event had its user hidden by a scrub rule says to find the
 * account where its sign-ins are still written, and that a scrub rule hid
 * it (#10435). Both are worded in each language, and never as the step and
 * the line of an address a rule hid (#10397), which stand beside them on
 * the same plan: a reader is told which of the two the rule hid.
 */

const SENTENCES: ReadonlyArray<string> = [
  STEP_FIND_HIDDEN_USER,
  USER_HIDDEN_FROM_CASE,
];

describe("the words of a case whose user a scrub rule hid", () => {
  test("are each an English key the Dashboard's locales hold", () => {
    const english: Record<string, string> = readDashboardLocale("en");

    for (const sentence of SENTENCES) {
      expect({ sentence, english: english[sentence] }).toEqual({
        sentence,
        english: sentence,
      });
    }
  });

  test("are worded in every language, each keeping its placeholders", () => {
    const unworded: Array<string> = [];

    for (const language of DASHBOARD_LANGUAGES) {
      const words: Record<string, string> = readDashboardLocale(language);

      for (const sentence of SENTENCES) {
        if (!isWordedInDashboardLocale(sentence, language)) {
          unworded.push(`${language}: ${sentence}`);
          continue;
        }

        expect({
          language,
          sentence,
          placeholders: placeholdersOf(words[sentence] || ""),
        }).toEqual({
          language,
          sentence,
          placeholders: placeholdersOf(sentence),
        });
      }
    }

    expect(unworded).toEqual([]);
  });

  test("never read as the step and the line of an address a scrub rule hid", () => {
    for (const language of DASHBOARD_LANGUAGES) {
      const words: Record<string, string> = readDashboardLocale(language);

      expect({
        language,
        sameStep:
          words[STEP_FIND_HIDDEN_USER] === words[STEP_FIND_HIDDEN_ADDRESS],
        sameLine:
          words[USER_HIDDEN_FROM_CASE] === words[ADDRESS_HIDDEN_FROM_CASE],
      }).toEqual({ language, sameStep: false, sameLine: false });
    }
  });
});
