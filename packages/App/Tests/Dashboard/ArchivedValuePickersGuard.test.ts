// UX rule: Docs/ux/README.md#settings-and-danger
import {
  ARCHIVABLE_VALUE_DEFINITIONS,
  ArchivableValueDefinition,
  ArchivableValueType,
} from "Common/Utils/ArchivableValues";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * ARCHIVED VALUES ARE NEVER OFFERED FOR A NEW PICK (Common/Utils/
 * ArchivableValues), and every value can be archived from its settings page.
 *
 * Forms and entity dropdowns leave archived values out by themselves
 * (ArchivedValuePicker, through ModelForm and EntityDropdown). A Dashboard
 * file that lists one of the eight value models itself - ModelAPI.getList,
 * ModelListCache - has to say what it does about them: narrow to the live
 * ones, keep the archived ones a record already has, or read them for
 * something else entirely (a filter, a display, a count). This holds every
 * such file to one of those: it mentions the archive switch, or it is listed
 * below with why it may read every value. A new picker that lists values
 * without either fails here.
 *
 * And every kind of value has its settings page wired to the archive hook,
 * so a value added to the registry is archivable where it is managed.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const MODELS: Array<string> = ARCHIVABLE_VALUE_DEFINITIONS.map(
  (definition: ArchivableValueDefinition): string => {
    return definition.tableName;
  },
);

// A list read of a value model: the read, then its model within the call.
const VALUE_READ: RegExp = new RegExp(
  `(ModelAPI|ModelListCache)\\.(getList|getListAll|getAll|get)\\b[\\s\\S]{0,200}?modelType:\\s*(${MODELS.join("|")})\\b`,
  "g",
);

// What a file that handles archived values mentions.
const HANDLES_ARCHIVED: Array<string> = [
  "isArchived",
  "ArchivedValuePicker",
  "getPickableIncidentRoleChoices",
  // A list's filter: every value, the archived ones last under "Archived".
  "getArchivableValueFacetOptions",
];

/*
 * Files that read every value, archived ones too, for something that is not
 * a new pick - and why.
 *
 * The Affected Resources picker's Labels tab no longer reads the labels
 * itself: it searches them on the server as it is typed in, through
 * Common's useLabelSearch (#10646), by name alone, so a label still on a
 * monitor finds it, archived or not, as it did.
 *
 * An incident's and an alert's page no longer read their project's states
 * themselves either: they take them from IncidentStateUtil's and
 * AlertStateUtil's getIncidentStatesToDraw / getAlertStatesToDraw, through
 * the cache, and hand them to the header (#12443). Those read the archive
 * switch too, so the header's state menu still leaves archived states out
 * - which is why neither util is listed here any more.
 */
const READS_EVERY_VALUE: Record<string, string> = {
  "Components/Postmortem/Document/usePostmortemIncidentFacts.ts":
    "works out an incident's times to acknowledge and resolve from its state timeline, for the facts above its postmortem, as its overview does: a timeline may name a state archived since",
  "Components/Alert/AlertRootCauseMetricChart.tsx":
    "works out an alert's times and moments from its state timeline, for the ranges and marks of its metrics",
  "Components/AlertEpisode/AlertEpisodeRootCauseMetricChart.tsx":
    "works out an alert episode's times and moments from its state timeline, for the ranges and marks of its metrics",
  "Components/Dashboard/Toolbar/DashboardVariablesModal.tsx":
    "a dashboard variable filters what charts show: records keep archived labels, and stay findable by them",
  "Components/Incident/IncidentRootCauseMetricChart.tsx":
    "works out an incident's times and moments from its state timeline, for the ranges and marks of its metrics",
  "Components/Incident/useIncidentStatesForOnCallPolicyRequirement.ts":
    "looks up whether a picked or template-supplied initial incident state is already acknowledged or resolved, never offering states as a picker",
  "Components/IncidentEpisode/IncidentEpisodeRootCauseMetricChart.tsx":
    "works out an incident episode's times and moments from its state timeline, for the ranges and marks of its metrics",
  "Components/IncidentRole/FetchIncidentRoleAssignments.tsx":
    "reads the roles people hold on an incident, to show them",
  "Components/IncidentSeverity/FetchIncidentSeverity.tsx":
    "reads severities by id, to show the ones records have",
  "Components/Label/FetchLabels.tsx":
    "reads labels by id, to show the ones records have",
  "Components/Monitor/MonitorStatusSummaryCards.tsx":
    "partitions every status into operational, degraded and offline buckets so clicking a summary tile filters monitors to match its count, including monitors still in an archived status",
  "Components/Monitor/MonitorSteps/MonitorSteps.tsx":
    "shows a monitor's saved criteria, whatever they name",
  "Components/MonitorGroup/MonitorGroupStatusReason.ts":
    "reads statuses by id, to say which ones a group's monitors are in and why",
  "Components/MonitorStatus/FetchMonitorStatuses.tsx":
    "reads statuses by id, to show the ones monitors are in",
  "Components/StatusPage/HistoryChartBarColorPreview.tsx":
    "previews the colour of every status a status page's history can show",
  "Pages/Alerts/EpisodeView/Alerts.tsx":
    "shows the states of an episode's alerts",
  "Pages/Alerts/EpisodeView/Index.tsx":
    "works out an episode's times from its state timeline",
  "Pages/Alerts/View/Incidents.tsx": "shows the states of an alert's incidents",
  "Pages/Incidents/EpisodeCreate.tsx":
    "an episode's role cards are drawn by the role picker, which leaves archived roles out (getPickableIncidentRoleChoices)",
  "Pages/Incidents/EpisodeView/Incidents.tsx":
    "shows the states of an episode's incidents",
  "Pages/Incidents/EpisodeView/Index.tsx":
    "works out an episode's times from its state timeline",
  "Pages/Incidents/View/Alerts.tsx": "shows the states of an incident's alerts",
  "Pages/MonitorGroup/View/Index.tsx":
    "works out a group's status from the statuses its monitors are in",
  "Pages/ScheduledMaintenanceEvents/View/Index.tsx":
    "works out an event's times from its state timeline",
  "Utils/ScheduledMaintenanceState.ts":
    "the project's states in order, for where a record is and has been",
};

// Each kind of value's settings page.
const SETTINGS_PAGES: Record<ArchivableValueType, string> = {
  [ArchivableValueType.IncidentState]:
    "Pages/Incidents/Settings/IncidentState.tsx",
  [ArchivableValueType.IncidentSeverity]:
    "Pages/Incidents/Settings/IncidentSeverity.tsx",
  [ArchivableValueType.AlertState]: "Pages/Alerts/Settings/AlertState.tsx",
  [ArchivableValueType.AlertSeverity]:
    "Pages/Alerts/Settings/AlertSeverity.tsx",
  [ArchivableValueType.MonitorStatus]:
    "Pages/Monitor/Settings/MonitorStatus.tsx",
  [ArchivableValueType.ScheduledMaintenanceState]:
    "Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceState.tsx",
  [ArchivableValueType.Label]: "Pages/Settings/Labels.tsx",
  [ArchivableValueType.IncidentRole]:
    "Pages/Incidents/Settings/IncidentRoles.tsx",
  [ArchivableValueType.IncidentPostmortemStatus]:
    "Pages/Incidents/Settings/IncidentPostmortemStatuses.tsx",
  [ArchivableValueType.SecurityCaseStatus]:
    "Pages/SecurityEvents/Settings/CaseStatuses.tsx",
  [ArchivableValueType.SecurityCasePriority]:
    "Pages/SecurityEvents/Settings/CasePriorities.tsx",
};

const SOURCE_FILE: RegExp = /\.(ts|tsx)$/;

const listSources: (directory: string) => Array<string> = (
  directory: string,
): Array<string> => {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const full: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...listSources(full));
    } else if (SOURCE_FILE.test(entry.name)) {
      files.push(full);
    }
  }

  return files;
};

const SOURCES: Array<{ file: string; text: string }> = listSources(
  DASHBOARD_SRC,
).map((full: string): { file: string; text: string } => {
  return {
    file: path.relative(DASHBOARD_SRC, full).split(path.sep).join("/"),
    text: fs.readFileSync(full, "utf8"),
  };
});

const dense: (text: string) => string = (text: string): string => {
  return text.replace(/\s+/g, "");
};

/*
 * What dense code hands a prop: the expression inside `<prop>={...}`, read
 * to its matching brace (brackets inside strings do not count). Null when
 * the code gives no such prop.
 */
const propExpression: (code: string, prop: string) => string | null = (
  code: string,
  prop: string,
): string | null => {
  const opening: RegExpExecArray | null = new RegExp(
    `(?<![\\w$])${prop}=\\{`,
  ).exec(code);

  if (!opening) {
    return null;
  }

  const start: number = opening.index + opening[0].length;
  let depth: number = 1;
  let quote: string | null = null;

  for (let index: number = start; index < code.length; index++) {
    const character: string = code.charAt(index);

    if (quote) {
      if (character === "\\") {
        index++;
      } else if (character === quote) {
        quote = null;
      }
    } else if (character === '"' || character === "'" || character === "`") {
      quote = character;
    } else if ("{[(".includes(character)) {
      depth++;
    } else if ("}])".includes(character)) {
      depth--;

      if (depth === 0) {
        return code.slice(start, index);
      }
    }
  }

  return null;
};

/*
 * The items of an array literal, split at its own commas (not those inside
 * an item). Null when the expression is not an array literal.
 */
const arrayItems: (expression: string) => Array<string> | null = (
  expression: string,
): Array<string> | null => {
  if (!expression.startsWith("[") || !expression.endsWith("]")) {
    return null;
  }

  const items: Array<string> = [];
  let depth: number = 0;
  let quote: string | null = null;
  let itemStart: number = 1;

  for (let index: number = 1; index < expression.length - 1; index++) {
    const character: string = expression.charAt(index);

    if (quote) {
      if (character === "\\") {
        index++;
      } else if (character === quote) {
        quote = null;
      }
    } else if (character === '"' || character === "'" || character === "`") {
      quote = character;
    } else if ("{[(".includes(character)) {
      depth++;
    } else if ("}])".includes(character)) {
      depth--;
    } else if (character === "," && depth === 0) {
      items.push(expression.slice(itemStart, index));
      itemStart = index + 1;
    }
  }

  items.push(expression.slice(itemStart, expression.length - 1));

  return items.filter((item: string): boolean => {
    return item.length > 0;
  });
};

/*
 * Whether a settings page hands its table the archive hook's row actions:
 * the hook's list itself, or a list of the page's own with the hook's
 * spread into it - Labels' rows open what uses a label, then Archive
 * (#6813), as the hook's query is handed alone or with the page's own.
 */
const handsTableTheHookActions: (code: string) => boolean = (
  code: string,
): boolean => {
  const given: string | null = propExpression(code, "actionButtons");

  if (given === "archive.actionButtons") {
    return true;
  }

  const items: Array<string> | null = given ? arrayItems(given) : null;

  return Boolean(items && items.includes("...archive.actionButtons"));
};

/*
 * The tables read again after an archive or an unarchive: the hook's
 * toggle, alone or in a toggle of the page's own that also changes with
 * another of its reads (Settings > Labels' shared names, #9856).
 */
const handsTableTheHookToggle: (code: string) => boolean = (
  code: string,
): boolean => {
  const given: string | null = propExpression(code, "refreshToggle");

  if (given === "archive.refreshToggle") {
    return true;
  }

  return Boolean(
    given &&
      given.startsWith("`") &&
      given.endsWith("`") &&
      given.includes("${archive.refreshToggle}"),
  );
};

describe("the Dashboard's own lists of values", () => {
  const reading: Array<{ file: string; text: string }> = SOURCES.filter(
    (source: { file: string; text: string }): boolean => {
      VALUE_READ.lastIndex = 0;
      return VALUE_READ.test(source.text);
    },
  );

  test("the sweep finds them", () => {
    expect(reading.length).toBeGreaterThan(40);
  });

  test("each handles archived values, or is listed with why it reads every value", () => {
    const unhandled: Array<string> = reading
      .filter((source: { file: string; text: string }): boolean => {
        return !HANDLES_ARCHIVED.some((word: string): boolean => {
          return source.text.includes(word);
        });
      })
      .map((source: { file: string; text: string }): string => {
        return source.file;
      })
      .filter((file: string): boolean => {
        return !READS_EVERY_VALUE[file];
      });

    expect(unhandled).toEqual([]);
  });

  test("the list names only files that still read every value, each with a reason", () => {
    const stale: Array<string> = Object.keys(READS_EVERY_VALUE).filter(
      (file: string): boolean => {
        const source: { file: string; text: string } | undefined = reading.find(
          (candidate: { file: string; text: string }) => {
            return candidate.file === file;
          },
        );

        return (
          !source ||
          HANDLES_ARCHIVED.some((word: string): boolean => {
            return source.text.includes(word);
          })
        );
      },
    );

    expect(stale).toEqual([]);

    for (const reason of Object.values(READS_EVERY_VALUE)) {
      expect(reason.length).toBeGreaterThan(20);
    }
  });
});

describe("every value is archived where it is managed", () => {
  test.each(Object.values(ArchivableValueType))(
    "%s's settings page draws the archive hook, and hands its table what the hook gives",
    (type: ArchivableValueType) => {
      const file: string = SETTINGS_PAGES[type];
      const code: string = dense(
        fs.readFileSync(path.join(DASHBOARD_SRC, file), "utf8"),
      );

      expect(code).toContain(`type:ArchivableValueType.${type},`);
      expect(code).toContain("useArchivableValues<");

      // The live values only: the hook's query, alone or with the page's own.
      expect({
        file,
        query:
          code.includes("query={archive.query}") ||
          code.includes("...archive.query,"),
      }).toEqual({ file, query: true });

      // Archive and Unarchive in each row: the hook's, alone or with the page's own.
      expect({
        file,
        actionButtons: handsTableTheHookActions(code),
      }).toEqual({ file, actionButtons: true });

      // Read again after an archive: the hook's toggle, alone or in the page's own.
      expect({
        file,
        refreshToggle: handsTableTheHookToggle(code),
      }).toEqual({ file, refreshToggle: true });

      for (const prop of [
        "getDeleteConfirmation={archive.getDeleteConfirmation}",
        /*
         * Bulk Actions > Delete says first what deleting the selected values
         * would do, and leaves out the ones records still have, as a row's
         * Delete does (block 28: it used to delete them unannounced).
         */
        "bulkActions={archive.bulkActions}",
        "{archive.element}",
      ]) {
        expect({ file, prop, wired: code.includes(prop) }).toEqual({
          file,
          prop,
          wired: true,
        });
      }
    },
  );

  test("the toggle check takes the hook's toggle alone or in the page's own, and nothing else", () => {
    expect(
      handsTableTheHookToggle(dense("refreshToggle={archive.refreshToggle}")),
    ).toBe(true);
    expect(
      handsTableTheHookToggle(
        dense(
          "refreshToggle={`${archive.refreshToggle}-${sharedNames.refreshToken}`}",
        ),
      ),
    ).toBe(true);
    expect(
      handsTableTheHookToggle(
        dense("refreshToggle={sharedNames.refreshToken}"),
      ),
    ).toBe(false);
    expect(
      handsTableTheHookToggle(
        dense("refreshToggle={`${other}-${sharedNames.refreshToken}`}"),
      ),
    ).toBe(false);
    expect(handsTableTheHookToggle(dense("query={archive.query}"))).toBe(false);
  });

  test("the pages are the registry's, one each", () => {
    expect(Object.keys(SETTINGS_PAGES).sort()).toEqual(
      Object.values(ArchivableValueType).sort(),
    );
    expect(new Set(Object.values(SETTINGS_PAGES)).size).toBe(
      Object.values(ArchivableValueType).length,
    );
  });
});
