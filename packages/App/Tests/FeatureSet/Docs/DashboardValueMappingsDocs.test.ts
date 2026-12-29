import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import { ComponentArgument } from "Common/Types/Dashboard/DashboardComponents/ComponentArgument";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import {
  DashboardValueMapping,
  DashboardValueMappingMatch,
} from "Common/Types/Dashboard/DashboardValueMapping";
import DashboardComponentsUtil from "Common/Utils/Dashboard/Components/Index";
import { findValueMapping } from "Common/Utils/Dashboard/ValueMappings";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The dashboards guides' value mappings, a widget that follows a monitor,
 * and the columns of a Data Source table (issues #22006 and #16498), held to
 * the product: every setting is named as the Dashboard draws it in the
 * page's language, the readings they give as examples are read by the rule
 * the widgets read theirs by, and the widgets they name are the ones that
 * have the setting. Markdown is not compiled, so a guide that drifts from
 * any of them fails here.
 */

const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

const LANGUAGES: Array<string> = Array.from(
  new Set<string>(["en", ...SUPPORTED_DOCS_LANGUAGE_CODES]),
);

const WIDGETS_PAGE: string = "dashboards/widgets";
const DATA_SOURCES_PAGE: string = "dashboards/data-sources";

// A heading of the page or of one of its sections, and what it is called.
const HEADING: RegExp = /^(#{1,6}) (.+)$/;

function readPage(language: string, page: string): string {
  return fs.readFileSync(
    path.join(CONTENT_DIR, language, `${page}.md`),
    "utf8",
  );
}

function headingLines(page: string): Array<{ level: number; line: number }> {
  return page
    .split("\n")
    .map((text: string, line: number) => {
      return { level: HEADING.exec(text)?.[1]?.length || 0, line };
    })
    .filter((heading: { level: number }): boolean => {
      return heading.level > 0;
    });
}

/*
 * A section of a page in any language: the one that stands where the English
 * page has the section of this name. The pages are translated line for line.
 */
function sectionOf(language: string, page: string, title: string): string {
  const english: string = readPage("en", page);
  const start: number = english.split("\n").indexOf(title);

  expect({ title, isThere: start >= 0 }).toEqual({ title, isThere: true });

  const translated: string = readPage(language, page);
  const headings: Array<{ level: number; line: number }> =
    headingLines(translated);
  const place: number = headings.findIndex(
    (heading: { line: number }): boolean => {
      return heading.line === start;
    },
  );

  expect({ language, title, isHeading: place >= 0 }).toEqual({
    language,
    title,
    isHeading: true,
  });

  return translated
    .split("\n")
    .slice(start + 1, headings[place + 1]?.line)
    .join("\n");
}

const VALUE_MAPPINGS: string = "### Value mappings";
const FOLLOW_A_MONITOR: string = "### Follow a monitor";

function widgetsWith(argumentId: string): Array<DashboardComponentType> {
  return Object.values(DashboardComponentType)
    .filter((type: DashboardComponentType): boolean => {
      return DashboardComponentsUtil.getComponentSettingsArguments(type).some(
        (argument: ComponentArgument<DashboardBaseComponent>): boolean => {
          return (argument.id as string) === argumentId;
        },
      );
    })
    .sort();
}

const DOWN: DashboardValueMapping = {
  match: DashboardValueMappingMatch.Value,
  value: "101",
  text: "DOWN",
};

function range(
  from: number | undefined,
  to: number | undefined,
): DashboardValueMapping {
  return { match: DashboardValueMappingMatch.Range, from, to };
}

describe("the names of the settings, in every language", () => {
  it.each(LANGUAGES)("%s: as the Dashboard draws them", (language: string) => {
    const mappings: string = sectionOf(language, WIDGETS_PAGE, VALUE_MAPPINGS);

    for (const label of [
      "Value Mappings",
      "Value",
      "Range (of values)",
      "No data",
      "Show the value beside its text",
    ]) {
      expect(mappings).toContain(`**${drawnDashboardLabel(language, label)}**`);
    }

    expect(sectionOf(language, WIDGETS_PAGE, FOLLOW_A_MONITOR)).toContain(
      `**${drawnDashboardLabel(language, "Monitor Status")}**`,
    );
    expect(readPage(language, DATA_SOURCES_PAGE)).toContain(
      `**${drawnDashboardLabel(language, "Columns")}**`,
    );
  });

  it.each(LANGUAGES)(
    "%s: with the same examples, which are never translated",
    (language: string) => {
      const mappings: string = sectionOf(
        language,
        WIDGETS_PAGE,
        VALUE_MAPPINGS,
      );

      for (const example of ["`DOWN`", "`UNKNOWN`", "`failed`"]) {
        expect(mappings).toContain(example);
      }

      expect(readPage(language, DATA_SOURCES_PAGE)).toContain("`timestamp`");
    },
  );
});

describe("what the English page says a mapping does", () => {
  const section: string = sectionOf("en", WIDGETS_PAGE, VALUE_MAPPINGS);

  it("the first in the list wins: 80 is in the first of two ranges that share it", () => {
    expect(section).toContain(
      "When two fit the same value, the first in the list wins",
    );
    expect(section).toContain(
      "With ranges from 0 to 80 and from 80 to 95, a reading of 80 is in the first.",
    );

    const low: DashboardValueMapping = range(0, 80);
    const high: DashboardValueMapping = range(80, 95);

    expect(
      findValueMapping({ value: 80, mappings: { mappings: [low, high] } }),
    ).toMatchObject({ from: 0, to: 80 });
    expect(
      findValueMapping({ value: 80, mappings: { mappings: [high, low] } }),
    ).toMatchObject({ from: 80, to: 95 });
  });

  it("a value is one number or one text", () => {
    expect(section).toContain(
      "one number or one text, such as 101 or `failed`",
    );
    expect(
      findValueMapping({ value: 101, mappings: { mappings: [DOWN] } }),
    ).toMatchObject({ text: "DOWN" });
    expect(
      findValueMapping({
        value: "failed",
        mappings: {
          mappings: [{ ...DOWN, value: "failed", text: "Broken" }],
        },
      }),
    ).toMatchObject({ text: "Broken" });
  });

  it("a range has both its ends, and an empty end is no limit", () => {
    expect(section).toContain(
      "every number from one to another, both included. Leave one end empty for no limit on that side.",
    );

    for (const value of [0, 80]) {
      expect(
        findValueMapping({ value, mappings: { mappings: [range(0, 80)] } }),
      ).not.toBeNull();
    }

    expect(
      findValueMapping({
        value: 1000000,
        mappings: { mappings: [range(80, undefined)] },
      }),
    ).not.toBeNull();
    expect(
      findValueMapping({
        value: -5,
        mappings: { mappings: [range(undefined, 80)] },
      }),
    ).not.toBeNull();
  });

  it("no data is its own: no range holds it", () => {
    const noData: DashboardValueMapping = {
      match: DashboardValueMappingMatch.NoData,
      text: "UNKNOWN",
    };

    expect(
      findValueMapping({
        value: null,
        mappings: { mappings: [range(0, undefined), noData] },
      }),
    ).toMatchObject({ text: "UNKNOWN" });
  });
});

describe("the widgets the pages name", () => {
  it("a value has value mappings of its own", () => {
    expect(widgetsWith("valueMappings")).toEqual([
      DashboardComponentType.DataSourceValue,
      DashboardComponentType.Value,
    ]);
  });

  it("a value and a chart can follow a monitor, and no other widget", () => {
    expect(sectionOf("en", WIDGETS_PAGE, FOLLOW_A_MONITOR)).toContain(
      "in the settings of a value or a chart",
    );
    expect(widgetsWith("statusMonitorId")).toEqual(
      [
        DashboardComponentType.Chart,
        DashboardComponentType.DataSourceChart,
        DashboardComponentType.DataSourceValue,
        DashboardComponentType.Value,
      ].sort(),
    );
  });
});
