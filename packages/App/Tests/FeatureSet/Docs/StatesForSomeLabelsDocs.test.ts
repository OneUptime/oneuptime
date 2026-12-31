import {
  STATE_SETTINGS_COPY,
  StateSettingsOnlyForLabelsCopy,
} from "../../../FeatureSet/Dashboard/src/Components/StateSettings/StateSettingsCopy";
import { RULE_CRITERIA_FIELDS_BY_MODEL } from "Common/Types/Rules/RuleCriteriaFieldRegistry";
import { ONLY_FOR_LABELS_COLUMN } from "Common/Utils/StateLabels";
import { StateListType } from "Common/Utils/StateOrder";
import {
  DOCS_LANGUAGES,
  TRANSLATED_LANGUAGES,
  readPage,
} from "./DocsContentSupport";
import { drawnDashboardLabel, isDashboardLabel } from "./DocsDashboardLabels";
import { describe, expect, test } from "@jest/globals";

/*
 * A state can be for some labels alone (#13775). Both states pages have a
 * section that walks through it: label the records, give the state the
 * label. Markdown is not compiled, so these checks hold the sections to the
 * settings page's own words, in every language, and the rule pages to the
 * rules that can match a monitor's type - what gives a certificate's alerts
 * their label.
 */

interface StatesPage {
  page: string;
  heading: string;
  copy: StateSettingsOnlyForLabelsCopy;
  // The screens the section walks to, as the side menu names them.
  paths: Array<string>;
}

const STATES_PAGES: Array<StatesPage> = [
  {
    page: "alerts/states-and-severities",
    heading: "Limiting a state to some alerts",
    copy: STATE_SETTINGS_COPY[StateListType.AlertState].onlyForLabels!,
    paths: [
      "Alerts → Rules → Label Rules",
      "Alerts → Settings → States & Severities → Alert State",
    ],
  },
  {
    page: "incidents/states-and-severities",
    heading: "Limiting a state to some incidents",
    copy: STATE_SETTINGS_COPY[StateListType.IncidentState].onlyForLabels!,
    paths: [
      "Incidents → Rules → Label Rules",
      "Incidents → Settings → States & Severities → Incident State",
    ],
  },
];

const HEADING: RegExp = /^## (.+)$/;
const BOLD: RegExp = /\*\*([^*]+)\*\*/g;
const LIST_ITEM_LEAD: RegExp = /^- \*\*[^*]+\*\*/;

// A page's sections, each its lines under one second-level heading.
function sectionsOf(language: string, page: string): Array<Array<string>> {
  const sections: Array<Array<string>> = [];

  for (const line of readPage(language, page).split("\n")) {
    if (HEADING.test(line)) {
      sections.push([]);
    }

    sections[sections.length - 1]?.push(line);
  }

  return sections;
}

// The section in a language: a translation keeps the English page's sections in their places.
function sectionIn(language: string, states: StatesPage): Array<string> {
  const place: number = sectionsOf("en", states.page).findIndex(
    (section: Array<string>): boolean => {
      return section[0] === `## ${states.heading}`;
    },
  );

  expect(`${states.page} ${states.heading}: ${place >= 0}`).toBe(
    `${states.page} ${states.heading}: true`,
  );

  return sectionsOf(language, states.page)[place] || [];
}

// What the lines name in bold, without a list item's own lead: names of the Dashboard.
function namesIn(lines: Array<string>): Array<string> {
  return lines.flatMap((line: string): Array<string> => {
    return Array.from(line.replace(LIST_ITEM_LEAD, "-").matchAll(BOLD)).map(
      (match: RegExpMatchArray): string => {
        return match[1]!;
      },
    );
  });
}

// A name or a path of names as the language's Dashboard draws it.
function drawn(language: string, name: string): string {
  return name
    .split(" → ")
    .map((step: string): string => {
      return drawnDashboardLabel(language, step);
    })
    .join(language === "fa" ? " ← " : " → ");
}

function rulesThatMatchMonitorType(kind: string): Array<string> {
  return Object.keys(RULE_CRITERIA_FIELDS_BY_MODEL)
    .filter((model: string): boolean => {
      return (
        model.startsWith(kind) &&
        RULE_CRITERIA_FIELDS_BY_MODEL[model]!.includes("monitorType")
      );
    })
    .sort();
}

describe.each(STATES_PAGES)(
  "$page on a state for some labels",
  (states: StatesPage) => {
    test("names the field, the column and the value of a state without labels", () => {
      const names: Array<string> = namesIn(sectionIn("en", states));

      expect(names).toContain(states.copy.fieldTitle);
      expect(names).toContain(states.copy.columnTitle);
      expect(names).toContain(states.copy.every);
      expect(names).toEqual(expect.arrayContaining(states.paths));
    });

    test("names nothing the Dashboard does not draw", () => {
      for (const name of namesIn(sectionIn("en", states))) {
        for (const step of name.split(" → ")) {
          expect(`${step}: ${isDashboardLabel(step)}`).toBe(`${step}: true`);
        }
      }
    });

    test.each(TRANSLATED_LANGUAGES)(
      "names each of them in %s as its Dashboard does",
      (language: string) => {
        const expected: Array<string> = namesIn(sectionIn("en", states)).map(
          (name: string): string => {
            return drawn(language, name);
          },
        );

        expect(namesIn(sectionIn(language, states)).sort()).toEqual(
          expected.sort(),
        );
      },
    );

    test.each(DOCS_LANGUAGES)(
      "names the API's field in %s",
      (language: string) => {
        expect(sectionIn(language, states).join("\n")).toContain(
          `\`${ONLY_FOR_LABELS_COLUMN}\``,
        );
      },
    );
  },
);

describe("the rules that can match a monitor's type", () => {
  test("are the label, owner and privacy rules of alerts and incidents, and the grouping rules of alerts", () => {
    expect(rulesThatMatchMonitorType("Alert")).toEqual([
      "AlertGroupingRule",
      "AlertLabelRule",
      "AlertOwnerRule",
      "AlertPrivacyRule",
    ]);
    expect(rulesThatMatchMonitorType("Incident")).toEqual([
      "IncidentLabelRule",
      "IncidentOwnerRule",
      "IncidentPrivacyRule",
    ]);
  });

  test("are the ones the English pages name", () => {
    expect(readPage("en", "alerts/settings")).toContain(
      "| **Monitor Type**, in label, owner, privacy and grouping rules |",
    );
    expect(readPage("en", "incidents/settings")).toContain(
      "Label, owner and privacy rules can match by **Monitor Type** too: an incident matches when one of its monitors is of that type.",
    );
    expect(readPage("en", "configuration/label-and-owner-rules")).toContain(
      "An incident or alert rule can match by **Monitor Type** too",
    );
  });

  test.each(TRANSLATED_LANGUAGES)(
    "are named in %s as its Dashboard does",
    (language: string) => {
      const name: string = `**${drawnDashboardLabel(language, "Monitor Type")}**`;

      for (const page of [
        "alerts/settings",
        "incidents/settings",
        "configuration/label-and-owner-rules",
      ]) {
        const found: boolean = readPage(language, page).includes(name);

        expect(`${language}/${page} ${name}: ${found}`).toBe(
          `${language}/${page} ${name}: true`,
        );
      }
    },
  );
});
