import { describe, expect, test } from "@jest/globals";
import {
  CLOUD_COST_DIMENSIONS,
  CloudCostDimension,
} from "../../../Types/Cloud/CloudCostBreakdowns";
import escapeRegExp from "../../../Utils/RegExpEscape";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  placeholdersOf,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import {
  BREAKDOWN_DESCRIPTION,
  BREAKDOWN_DESCRIPTION_ONE_ACCOUNT,
  BREAKDOWN_NAMED_IN_DESCRIPTION,
  CLOUD_COST_DIMENSION_OPTIONS,
  getBreakdownDescription,
  getCloudCostDimensionOptions,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudCostBreakdown";

/*
 * WHERE THE MONEY GOES SAYS EVERY WAY IT BREAKS THE SPEND DOWN (#11570).
 *
 * The Costs page's breakdown card offers eight choices - Services,
 * Regions, Accounts, Resources, Environments, Apps, Tags and Cost groups -
 * and says in its description what it breaks the spend down by. The
 * description is written by hand: Cost groups came after it, and it named
 * the first seven in every Dashboard language.
 *
 * Each choice says how the description names it
 * (BREAKDOWN_NAMED_IN_DESCRIPTION, a Record over every breakdown, so a new
 * one does not compile until it does), and each description names exactly
 * the choices its card offers: every one over every account, and every one
 * but Accounts on an account's own Costs.
 */

// The breakdowns a text names, by the words it names each with.
function breakdownsNamedIn(text: string): Array<CloudCostDimension> {
  return (
    Object.keys(BREAKDOWN_NAMED_IN_DESCRIPTION) as Array<CloudCostDimension>
  )
    .filter((dimension: CloudCostDimension): boolean => {
      return new RegExp(
        `(?<!\\p{L})${escapeRegExp(BREAKDOWN_NAMED_IN_DESCRIPTION[dimension])}(?!\\p{L})`,
        "u",
      ).test(text);
    })
    .sort();
}

function offered(isOneAccount: boolean): Array<CloudCostDimension> {
  return getCloudCostDimensionOptions(isOneAccount)
    .map((option: { value: CloudCostDimension }): CloudCostDimension => {
      return option.value;
    })
    .sort();
}

// The descriptions before #11570, which named seven of the eight.
const BEFORE: ReadonlyArray<string> = [
  "What cost the most: by service, Region, account or resource, by App Platforms environment or app, or by tag.",
  "What cost the most: by service, Region or resource, by App Platforms environment or app, or by tag.",
];

describe("the breakdown card's description", () => {
  test("names every breakdown the card offers over every account, and no other", () => {
    expect(offered(false)).toHaveLength(8);
    expect(getBreakdownDescription(false)).toBe(BREAKDOWN_DESCRIPTION);
    expect(breakdownsNamedIn(BREAKDOWN_DESCRIPTION)).toEqual(offered(false));
  });

  test("names every breakdown on an account's own Costs, which offers no Accounts", () => {
    expect(offered(true)).not.toContain("cloudAccountId");
    expect(offered(true)).toHaveLength(7);
    expect(getBreakdownDescription(true)).toBe(
      BREAKDOWN_DESCRIPTION_ONE_ACCOUNT,
    );
    expect(breakdownsNamedIn(BREAKDOWN_DESCRIPTION_ONE_ACCOUNT)).toEqual(
      offered(true),
    );
  });

  test("names cost groups, the breakdown it left out", () => {
    for (const description of [
      BREAKDOWN_DESCRIPTION,
      BREAKDOWN_DESCRIPTION_ONE_ACCOUNT,
    ]) {
      expect(description).toContain("or by cost group.");
    }
  });

  test("says how it names every breakdown there is, and every choice is one", () => {
    const named: Array<string> = Object.keys(
      BREAKDOWN_NAMED_IN_DESCRIPTION,
    ).sort();

    expect(named).toEqual([...CLOUD_COST_DIMENSIONS].sort());
    expect(
      CLOUD_COST_DIMENSION_OPTIONS.map(
        (option: { value: CloudCostDimension }): string => {
          return option.value;
        },
      ).sort(),
    ).toEqual(named);
  });

  test("finds the breakdown a description leaves out (the descriptions before #11570)", () => {
    expect(breakdownsNamedIn(BEFORE[0]!)).toEqual(
      offered(false).filter((dimension: CloudCostDimension): boolean => {
        return dimension !== "group";
      }),
    );
    expect(breakdownsNamedIn(BEFORE[1]!)).toEqual(
      offered(true).filter((dimension: CloudCostDimension): boolean => {
        return dimension !== "group";
      }),
    );
    // An app's name is no App Platforms: the word is held whole and cased.
    expect(breakdownsNamedIn("Group by App Platforms only.")).toEqual([]);
  });
});

describe("the breakdown card's description, in every Dashboard language", () => {
  const english: Record<string, string> = readDashboardLocale("en");

  test("each is a key of its own, and the descriptions before it are gone", () => {
    for (const description of [
      BREAKDOWN_DESCRIPTION,
      BREAKDOWN_DESCRIPTION_ONE_ACCOUNT,
    ]) {
      expect(english[description]).toBe(description);
    }

    for (const before of BEFORE) {
      expect(english[before]).toBeUndefined();
    }
  });

  test.each(DASHBOARD_LANGUAGES)(
    "%s words both, in words of its own",
    (language: string) => {
      const words: Record<string, string> = readDashboardLocale(language);

      for (const description of [
        BREAKDOWN_DESCRIPTION,
        BREAKDOWN_DESCRIPTION_ONE_ACCOUNT,
      ]) {
        expect({
          description,
          worded: isWordedInDashboardLocale(description, language),
          ownWords: words[description] !== description,
          placeholders: placeholdersOf(words[description] || ""),
        }).toEqual({
          description,
          worded: true,
          ownWords: true,
          placeholders: [],
        });
      }

      // The two say different things: one of them names the accounts.
      expect(words[BREAKDOWN_DESCRIPTION]).not.toBe(
        words[BREAKDOWN_DESCRIPTION_ONE_ACCOUNT],
      );
    },
  );
});
