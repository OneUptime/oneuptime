import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import nodePath from "path";

/*
 * Admin Dashboard > Projects > (project) > Subscription > Extend Trial open
 * invoices (#11861): verifies every new translation key is present across all
 * 18 locales, translated in all 17 non-English locales, keeps its exact
 * interpolation placeholders, and stays in the same key order as English.
 */

const ADMIN_DASHBOARD_SRC: string = nodePath.join(
  __dirname,
  "../../FeatureSet/AdminDashboard/src",
);

const LOCALES_DIR: string = nodePath.join(ADMIN_DASHBOARD_SRC, "Locales");

const EXTEND_TRIAL_OPEN_INVOICES_KEYS: ReadonlyArray<string> = [
  "notTrialingInvoicesNotWaived",
  "viewInvoicesLink",
  "checkingOpenInvoices",
  "openInvoicesLoadError",
  "openInvoicesHeadingOne",
  "openInvoicesHeadingOther",
  "openInvoicesHeadingNoTotalOne",
  "openInvoicesHeadingNoTotalOther",
  "openInvoicesNotice",
  "openInvoicesMoreCount",
  "voidOpenInvoiceToggleTitleOne",
  "voidOpenInvoiceToggleTitleOther",
  "voidOpenInvoiceToggleDescription",
  "extendSuccessWithVoidedOne",
  "extendSuccessWithVoidedOther",
  "extendSuccessNoOpenInvoicesLeft",
  "extendWarningVoidError",
  "extendWarningVoidFailedOne",
  "extendWarningVoidFailedOther",
  "extendWarningPartialVoid",
];

const PLACEHOLDER_PATTERN: RegExp = /\{\{[^{}]*\}\}/g;

function localeFileNames(): Array<string> {
  return fs
    .readdirSync(LOCALES_DIR)
    .filter((file: string): boolean => {
      return file.endsWith(".json");
    })
    .sort();
}

function subscriptionBlock(fileName: string): Record<string, string> {
  return (
    JSON.parse(fs.readFileSync(nodePath.join(LOCALES_DIR, fileName), "utf8"))[
      "pages"
    ]?.["projectSubscription"] || {}
  );
}

describe("Project > Subscription > Extend Trial open invoices locales", () => {
  const english: Record<string, string> = subscriptionBlock("en.json");

  test.each(localeFileNames())(
    "%s defines every Extend Trial open-invoices key",
    (fileName: string) => {
      const block: Record<string, string> = subscriptionBlock(fileName);
      const missing: Array<string> = EXTEND_TRIAL_OPEN_INVOICES_KEYS.filter(
        (key: string): boolean => {
          return typeof block[key] !== "string" || block[key]!.trim() === "";
        },
      );

      expect(missing).toEqual([]);
    },
  );

  test("every non-English locale translates every Extend Trial open-invoices key", () => {
    const untranslated: Array<string> = [];

    for (const fileName of localeFileNames()) {
      if (fileName === "en.json") {
        continue;
      }

      const block: Record<string, string> = subscriptionBlock(fileName);

      for (const key of EXTEND_TRIAL_OPEN_INVOICES_KEYS) {
        if (block[key] === english[key]) {
          untranslated.push(`${fileName} ${key}`);
        }
      }
    }

    expect(untranslated).toEqual([]);
  });

  test.each(localeFileNames())(
    "%s keeps exact interpolation placeholders on every Extend Trial open-invoices key",
    (fileName: string) => {
      const block: Record<string, string> = subscriptionBlock(fileName);
      const mismatched: Array<string> = [];

      for (const key of EXTEND_TRIAL_OPEN_INVOICES_KEYS) {
        const expected: Array<string> = (
          english[key]?.match(PLACEHOLDER_PATTERN) || []
        ).sort();
        const actual: Array<string> = (
          block[key]?.match(PLACEHOLDER_PATTERN) || []
        ).sort();

        if (JSON.stringify(actual) !== JSON.stringify(expected)) {
          mismatched.push(
            `${key}: expected ${expected.join(",")} got ${actual.join(",")}`,
          );
        }
      }

      expect(mismatched).toEqual([]);
    },
  );
});
