import { describe, expect, it } from "@jest/globals";
import {
  CloudCostDimension,
  isCloudCostColumnDimension,
} from "Common/Types/Cloud/CloudCostBreakdowns";
import {
  BREAKDOWN_NAMED_IN_DESCRIPTION,
  getCloudCostDimensionOptions,
} from "../../../FeatureSet/Dashboard/src/Components/Cloud/CloudCostBreakdown";
import { CLOUD_COSTS } from "./CloudDocsPages";
import { TRANSLATED_LANGUAGES, readPage } from "./DocsContentSupport";
import { escapeRegExp } from "./DocsTranslationChecks";

/*
 * THE COSTS DOCS SAY EVERY WAY "WHERE THE MONEY GOES" BREAKS THE SPEND
 * DOWN (#11570).
 *
 * The card offers eight breakdowns: four columns of the costs (service,
 * Region, account, resource) and four more (App Platforms environment,
 * app, tag and cost group). Its section on the Costs page lists them by
 * hand, and said "three more ways" after Cost groups came, as the card's
 * own description named seven of the eight. The section names each
 * breakdown as the card's description does (BREAKDOWN_NAMED_IN_DESCRIPTION),
 * a bullet each for the four that are no column, and every translation
 * keeps a bullet for each.
 */

const HEADING: string = "## Where the money goes";

// The number words the section counts its bullets in.
const COUNTS: Readonly<Record<string, number>> = {
  two: 2,
  three: 3,
  four: 4,
  five: 5,
  six: 6,
  seven: 7,
};

// The breakdowns the card offers over every account, by kind.
const OFFERED: Array<CloudCostDimension> = getCloudCostDimensionOptions(
  false,
).map((option: { value: CloudCostDimension }): CloudCostDimension => {
  return option.value;
});
const COLUMNS: Array<CloudCostDimension> = OFFERED.filter(
  (dimension: CloudCostDimension): boolean => {
    return isCloudCostColumnDimension(dimension);
  },
);
const MORE_WAYS: Array<CloudCostDimension> = OFFERED.filter(
  (dimension: CloudCostDimension): boolean => {
    return !isCloudCostColumnDimension(dimension);
  },
);

interface Section {
  start: number;
  lines: Array<string>;
}

// The section a heading opens, up to the next heading of its level.
function sectionAt(page: string, start: number): Section {
  const lines: Array<string> = page.split("\n");
  const body: Array<string> = [];

  for (let index: number = start + 1; index < lines.length; index++) {
    if (lines[index]!.startsWith("## ")) {
      break;
    }

    body.push(lines[index]!);
  }

  return { start, lines: body };
}

function bulletsOf(section: Section): Array<string> {
  return section.lines.filter((line: string): boolean => {
    return line.startsWith("- ");
  });
}

function names(text: string, dimension: CloudCostDimension): boolean {
  return new RegExp(
    `(?<!\\p{L})${escapeRegExp(BREAKDOWN_NAMED_IN_DESCRIPTION[dimension])}(?!\\p{L})`,
    "u",
  ).test(text);
}

const ENGLISH: string = readPage("en", CLOUD_COSTS);
const START: number = ENGLISH.split("\n").indexOf(HEADING);

describe("the Costs docs' breakdown section", () => {
  it("is on the English page", () => {
    expect(START).toBeGreaterThan(0);
    expect(COLUMNS).toHaveLength(4);
    expect(MORE_WAYS).toEqual(["environment", "app", "tag", "group"]);
  });

  it("names the four columns in its lead, and counts the rest as its bullets do", () => {
    const section: Section = sectionAt(ENGLISH, START);
    const lead: string = section.lines.find((line: string): boolean => {
      return line.trim().length > 0;
    })!;
    const count: RegExpMatchArray | null = lead.match(/\b(\w+) more ways:$/);

    for (const column of COLUMNS) {
      expect({ column, named: names(lead, column) }).toEqual({
        column,
        named: true,
      });
    }

    expect(count).not.toBeNull();
    expect(COUNTS[count![1]!]).toBe(MORE_WAYS.length);
    expect(bulletsOf(section)).toHaveLength(MORE_WAYS.length);
  });

  it("gives each breakdown that is no column a bullet of its own, in the card's order", () => {
    const bullets: Array<string> = bulletsOf(sectionAt(ENGLISH, START));

    MORE_WAYS.forEach((dimension: CloudCostDimension, index: number): void => {
      const lead: string = (bullets[index] || "").split(":")[0]!;

      expect({ dimension, lead, named: names(lead, dimension) }).toEqual({
        dimension,
        lead,
        named: true,
      });
    });
  });

  it("says what the rest came to for each of them, cost groups too", () => {
    const rest: string | undefined = sectionAt(ENGLISH, START).lines.find(
      (line: string): boolean => {
        return line.startsWith("Under the list,");
      },
    );

    expect(rest).toContain("what is in no group");
  });

  it("finds a breakdown the section leaves out (the section before #11570)", () => {
    const before: string = ENGLISH.split("\n")
      .filter((line: string): boolean => {
        return !line.startsWith("- By cost group:");
      })
      .join("\n")
      .replace("and four more ways:", "and three more ways:");
    const section: Section = sectionAt(before, START);

    expect(bulletsOf(section)).toHaveLength(MORE_WAYS.length - 1);
  });

  it.each(TRANSLATED_LANGUAGES)(
    "%s keeps a bullet for each, at the English page's place",
    (language: string) => {
      const page: string = readPage(language, CLOUD_COSTS);

      expect(page.split("\n")[START]!.startsWith("## ")).toBe(true);
      expect(bulletsOf(sectionAt(page, START))).toHaveLength(MORE_WAYS.length);
    },
  );
});
