// UX rule: Docs/ux/README.md#a-records-overview
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * EVERY PLACE THAT OFFERS AN ALERT'S OR AN INCIDENT'S STATES ASKS WHICH OF
 * THEM FIT ITS LABELS (Common/Utils/StateLabels, #13775).
 *
 * A project's states can be for some labels alone: the steps of a
 * certificate's renewal are no buttons on a full disk. That only holds if
 * every place agrees, and a new picker that lists the states itself offers
 * all of them without anybody noticing. So a file of the Dashboard that lists
 * alert or incident states
 *
 *   1. as a form field's dropdown hands it isOptionOffered (useOfferedStates),
 *   2. and in any other way asks StateLabelsUtil, or is listed below with why
 *      every state belongs there: a filter, a chart, a setting that names a
 *      state for later.
 *
 * Whether a state fits is worked out in that one place, so no other file
 * reads the column.
 */

const PACKAGES: string = path.join(__dirname, "..", "..", "..");

const DASHBOARD_SRC: string = path.join(
  PACKAGES,
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
);

const SCAN_ROOTS: Array<string> = [
  DASHBOARD_SRC,
  path.join(PACKAGES, "Common", "UI"),
  path.join(PACKAGES, "..", "ee", "Dashboard"),
];

// Files that list every state, and why.
const LISTS_EVERY_STATE: Record<string, string> = {
  "Components/Alert/AlertRootCauseMetricChart.tsx":
    "works out an alert's times from its state timeline, for its metrics",
  "Components/Alert/AlertsTable.tsx":
    "the list's State filter and its colours; its Change State is Alert/ChangeState's",
  "Components/AlertEpisode/AlertEpisodeRootCauseMetricChart.tsx":
    "works out an alert episode's times from its state timeline, for its metrics",
  "Components/AlertState/FetchAlertState.tsx":
    "reads states by id, to show the ones records have",
  "Components/Dashboard/Canvas/EntityFilterDropdown.tsx":
    "filters a dashboard's charts, and a record may be, or have been, in any state",
  "Components/FormBuilder/OnSubmit/FormOnSubmitData.ts":
    "names the state a form's alerts start in: which labels they will have is settled by the answers and the label rules",
  "Components/Incident/IncidentRootCauseMetricChart.tsx":
    "works out an incident's times from its state timeline, for its metrics",
  "Components/Incident/IncidentsTable.tsx":
    "the list's State filter and its colours; its Change State is Incident/ChangeState's",
  "Components/Incident/useIncidentStatesForOnCallPolicyRequirement.ts":
    "looks up whether the picked initial state is acknowledged or resolved already",
  "Components/IncidentEpisode/IncidentEpisodeRootCauseMetricChart.tsx":
    "works out an incident episode's times from its state timeline, for its metrics",
  "Components/IncidentState/FetchIncidentState.tsx":
    "reads states by id, to show the ones records have",
  "Components/Postmortem/Document/usePostmortemIncidentFacts.ts":
    "works out an incident's times from its state timeline, for the facts above its postmortem",
  "Components/Postmortem/PostmortemListFacets.ts":
    "filters postmortems by the state of their incident",
  "Components/Workspace/WorkspaceNotificationRulesTable.tsx":
    "names the states a channel is told about, of any record",
  "Components/Workspace/WorkspaceSummaryTable.tsx":
    "names the states a summary counts, of any record",
  "Pages/Alerts/EpisodeView/Alerts.tsx":
    "the filter of an episode's alerts, and their colours",
  "Pages/Alerts/Settings/AlertState.tsx":
    "the page where the states and their labels are set",
  "Pages/Alerts/View/Incidents.tsx":
    "the filter of an alert's incidents, and their colours",
  "Pages/Incidents/EpisodeView/Incidents.tsx":
    "the filter of an episode's incidents, and their colours",
  "Pages/Incidents/Settings/IncidentState.tsx":
    "the page where the states and their labels are set",
  "Pages/Incidents/View/Alerts.tsx":
    "the filter of an incident's alerts, and their colours",
};

interface Source {
  file: string;
  code: string;
}

type WithoutCommentsFunction = (text: string) => string;

const withoutComments: WithoutCommentsFunction = (text: string): string => {
  return text
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|\s)\/\/.*$/gm, "$1");
};

const SOURCE_FILE: RegExp = /\.tsx?$/;

type ListSourcesFunction = (directory: string) => Array<string>;

const listSources: ListSourcesFunction = (directory: string): Array<string> => {
  if (!fs.existsSync(directory)) {
    return [];
  }

  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const full: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        return ["node_modules", "Locales", "build", "dist", "Tests"].includes(
          entry.name,
        )
          ? []
          : listSources(full);
      }

      return SOURCE_FILE.test(entry.name) && !entry.name.includes(".test.")
        ? [full]
        : [];
    });
};

const SOURCES: Array<Source> = SCAN_ROOTS.flatMap(
  (root: string): Array<Source> => {
    return listSources(root).map((full: string): Source => {
      return {
        file: path.relative(DASHBOARD_SRC, full).split(path.sep).join("/"),
        code: withoutComments(fs.readFileSync(full, "utf8")),
      };
    });
  },
);

// A read or a dropdown of the states: its model, wherever it is named as one.
const LISTS_STATES: RegExp =
  /\b(?:modelType|type):\s*(?:AlertState|IncidentState)\b/;

const ASKS_THE_RULE: RegExp =
  /\b(?:StateLabelsUtil|ONLY_FOR_LABELS_SELECT|useStatesForFormLabels|useStateTimelineFormFields)\b/;

// The labels a state is for, read or asked for by the column's own name.
const READS_THE_COLUMN: RegExp =
  /\.onlyForLabels\b|\[\s*["']onlyForLabels["']\s*\]|\bonlyForLabels:\s*(?:true|\{)/;

// Where the column is set, and shown for what it is.
const STATE_SETTINGS: RegExp =
  /^(?:Components\/StateSettings\/|Pages\/(?:Alerts|Incidents)\/Settings\/(?:Alert|Incident)State\.tsx$)/;

// The hook that hands a timeline's fields their isOptionOffered.
const TIMELINE_FIELDS_HOOK: RegExp = /\buseStateTimelineFormFields\b/;

const DROPDOWN_OF_STATES: RegExp =
  /dropdownModal:\s*\{\s*type:\s*(?:AlertState|IncidentState)\b/g;

type BlockFromFunction = (code: string, open: number) => string;

// The braces that open at `open`, to the one that closes them.
const blockFrom: BlockFromFunction = (code: string, open: number): string => {
  let depth: number = 0;

  for (let index: number = open; index < code.length; index++) {
    const character: string = code.charAt(index);

    if (character === "{") {
      depth++;
    } else if (character === "}") {
      depth--;

      if (depth === 0) {
        return code.slice(open, index + 1);
      }
    }
  }

  return code.slice(open);
};

type FindDropdownsFunction = (code: string) => Array<string>;

const dropdownsOfStates: FindDropdownsFunction = (
  code: string,
): Array<string> => {
  return [...code.matchAll(DROPDOWN_OF_STATES)].map(
    (match: RegExpMatchArray): string => {
      return blockFrom(code, code.indexOf("{", match.index));
    },
  );
};

type OffersEveryStateFunction = (code: string) => boolean;

/*
 * Whether a form of this file offers every state: a dropdown of them without
 * isOptionOffered, in a file whose fields do not get it from
 * useStateTimelineFormFields.
 */
const hasDropdownThatAsksNothing: OffersEveryStateFunction = (
  code: string,
): boolean => {
  return (
    !TIMELINE_FIELDS_HOOK.test(code) &&
    dropdownsOfStates(code).some((block: string): boolean => {
      return !block.includes("isOptionOffered:");
    })
  );
};

type NamesOfFunction = (sources: Array<Source>) => Array<string>;

const namesOf: NamesOfFunction = (sources: Array<Source>): Array<string> => {
  return sources
    .map((source: Source): string => {
      return source.file;
    })
    .sort();
};

describe("states that are only for some labels", () => {
  test("the sweep finds the forms and the files that list states", () => {
    expect(
      SOURCES.flatMap((source: Source): Array<string> => {
        return dropdownsOfStates(source.code);
      }).length,
    ).toBeGreaterThanOrEqual(10);
    expect(
      SOURCES.filter((source: Source): boolean => {
        return LISTS_STATES.test(source.code);
      }).length,
    ).toBeGreaterThan(30);
  });

  test("every form that picks a state offers the ones for the record's labels", () => {
    expect(
      namesOf(
        SOURCES.filter((source: Source): boolean => {
          return hasDropdownThatAsksNothing(source.code);
        }),
      ),
    ).toEqual([]);
  });

  test("every other file that lists states asks too, or says why it lists them all", () => {
    expect(
      namesOf(
        SOURCES.filter((source: Source): boolean => {
          return (
            LISTS_STATES.test(source.code) && !ASKS_THE_RULE.test(source.code)
          );
        }),
      ),
    ).toEqual(Object.keys(LISTS_EVERY_STATE).sort());
  });

  test("no file but the states' settings reads the labels a state is for", () => {
    const readers: Array<string> = namesOf(
      SOURCES.filter((source: Source): boolean => {
        return READS_THE_COLUMN.test(source.code);
      }),
    );

    expect(
      readers.filter((file: string): boolean => {
        return !STATE_SETTINGS.test(file);
      }),
    ).toEqual([]);
    // The settings are found, so the pattern still matches what it is for.
    expect(readers).toContain("Pages/Alerts/Settings/AlertState.tsx");
  });
});

describe("what the sweep takes for a state's dropdown", () => {
  const asking: string = `
    dropdownModal: {
      type: AlertState,
      labelField: "name",
      isOptionOffered: isStateOffered,
    },`;
  const silent: string = `
    dropdownModal: {
      type: IncidentState,
      sort: { order: SortOrder.Ascending },
    },
    isOptionOffered: another,`;

  test("one that asks is fine, alone and in a file of its own hook", () => {
    expect(hasDropdownThatAsksNothing(asking)).toBe(false);
    expect(
      hasDropdownThatAsksNothing(
        `${silent} useStateTimelineFormFields<A, B>({ fields: fields })`,
      ),
    ).toBe(false);
  });

  test("one that does not is found, beside one that does and whatever stands after it", () => {
    expect(hasDropdownThatAsksNothing(silent)).toBe(true);
    expect(hasDropdownThatAsksNothing(asking + silent)).toBe(true);
  });

  test("a dropdown of something else, and a comment, are not", () => {
    expect(
      hasDropdownThatAsksNothing("dropdownModal: { type: AlertSeverity, }"),
    ).toBe(false);
    expect(
      LISTS_STATES.test(
        withoutComments("/* modelType: AlertState */ // type: AlertState"),
      ),
    ).toBe(false);
    expect(LISTS_STATES.test("filterEntityType: AlertState")).toBe(false);
  });

  test.each([
    "state.onlyForLabels",
    'state["onlyForLabels"]',
    "{ onlyForLabels: { _id: true } }",
    "{ onlyForLabels: true }",
  ])("%s reads the labels a state is for", (code: string) => {
    expect(READS_THE_COLUMN.test(code)).toBe(true);
  });

  test("the type of a state that has them does not", () => {
    expect(READS_THE_COLUMN.test("onlyForLabels?: RecordLabels;")).toBe(false);
  });
});
