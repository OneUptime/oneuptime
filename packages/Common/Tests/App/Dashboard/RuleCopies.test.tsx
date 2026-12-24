import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import answerSelect from "../../Helpers/AnswerSelect";
import { PROJECT_ID, goTo } from "./SideMenuHarness";

/*
 * Duplicate in the menu of a rule, on every list of rules that offers it:
 * the copy saved as its form opens is the original under a name of its own.
 * The real page, table and form run; the API alone is stood in for, and
 * answers what it is asked for and nothing more (Helpers/AnswerSelect) - so
 * a column the copy's form does not ask for is missing here as it would be
 * from the copy.
 */

interface ApiRequest {
  modelType: { new (): BaseModel };
  id?: ObjectID;
  select?: unknown;
}

// The rule the list has, by column.
let original: Dictionary<unknown> = {};
let originalType: { new (): BaseModel } | null = null;
let saved: { model: BaseModel; miscDataProps: unknown } | null = null;

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [Permission.ProjectOwner, Permission.User];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<Permission> } => {
        return {
          globalPermissions: [Permission.ProjectOwner, Permission.User],
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: async (request: ApiRequest): Promise<unknown> => {
        return answerSelect({
          modelType: request.modelType,
          record: original,
          select: request.select,
        });
      },
      getList: async (request: ApiRequest): Promise<unknown> => {
        const records: Array<unknown> =
          request.modelType === originalType
            ? [
                answerSelect({
                  modelType: request.modelType,
                  record: original,
                  select: request.select,
                }),
              ]
            : getRelatedRecords(request.modelType);

        return { data: records, count: records.length, skip: 0, limit: 10 };
      },
      count: async (): Promise<number> => {
        return 1;
      },
      getCommonHeaders: (): Dictionary<string> => {
        return {};
      },
      createOrUpdate: async (request: {
        model: BaseModel;
        miscDataProps: unknown;
      }): Promise<{ data: BaseModel }> => {
        saved = request;
        return { data: request.model };
      },
    },
  };
});

// What the detection rules' page reads beside its list has tests of its own.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/Retention/UseSecurityEventRetention",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/LateArrivals/LateArrivalsNotice",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/Uncounted/useDetectionRulesUncounted",
  () => {
    return {
      __esModule: true,
      default: (): Map<string, unknown> => {
        return new Map<string, unknown>();
      },
    };
  },
);

import AlertGroupingRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertGroupingRules";
import AlertLabelRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertLabelRules";
import AlertOwnerRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertOwnerRules";
import IncidentGroupingRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentGroupingRules";
import IncidentLabelRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentLabelRules";
import IncidentOwnerRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentOwnerRules";
import MonitorLabelRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Settings/MonitorLabelRules";
import MonitorOwnerRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Settings/MonitorOwnerRules";
import DetectionRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/SecurityEvents/DetectionRules";
import AlertEpisodeLabelRule from "../../../Models/DatabaseModels/AlertEpisodeLabelRule";
import AlertEpisodeOwnerRule from "../../../Models/DatabaseModels/AlertEpisodeOwnerRule";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import AlertLabelRule from "../../../Models/DatabaseModels/AlertLabelRule";
import AlertOwnerRule from "../../../Models/DatabaseModels/AlertOwnerRule";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DetectionRule from "../../../Models/DatabaseModels/DetectionRule";
import IncidentEpisodeLabelRule from "../../../Models/DatabaseModels/IncidentEpisodeLabelRule";
import IncidentEpisodeOwnerRule from "../../../Models/DatabaseModels/IncidentEpisodeOwnerRule";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentLabelRule from "../../../Models/DatabaseModels/IncidentLabelRule";
import IncidentOwnerRule from "../../../Models/DatabaseModels/IncidentOwnerRule";
import MonitorLabelRule from "../../../Models/DatabaseModels/MonitorLabelRule";
import MonitorOwnerRule from "../../../Models/DatabaseModels/MonitorOwnerRule";
import Route from "../../../Types/API/Route";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import Dictionary from "../../../Types/Dictionary";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import RuleCriteria, {
  RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN,
  RULE_CRITERIA_SCHEMA_VERSION,
  RuleCriteriaOperator,
} from "../../../Types/Rules/RuleCriteria";
import { getRuleCriteriaFieldsForModel } from "../../../Types/Rules/RuleCriteriaFieldRegistry";
import { DetectionRuleResponsePhase } from "../../../Types/SecurityEvent/DetectionRuleResponseSteps";

const RULE_ID: string = "11111111-1111-4111-8111-111111111111";

// One made-up record of every kind of record, under an id of its own.
function idOf(tableName: string): string {
  const digits: string = Array.from(tableName)
    .reduce((sum: number, letter: string): number => {
      return (sum * 31 + letter.charCodeAt(0)) % 0xffffffff;
    }, 7)
    .toString(16)
    .padStart(8, "0");

  return `${digits}-2222-4222-8222-222222222222`;
}

function getRelatedRecords(modelType: { new (): BaseModel }): Array<BaseModel> {
  const record: BaseModel = new modelType();
  record._id = idOf(record.tableName!);

  if (record.hasColumn("name")) {
    record.setValue("name", `A ${record.singularName}`);
  }

  return [record];
}

// Where a list's rules keep a condition on records and one on a text.
interface RuleConditions {
  relation: string;
  pattern: string;
}

interface RuleList {
  title: string;
  page: React.ComponentType<any>;
  // The tab the list is on, where its page has two.
  tab?: string;
  modelType: { new (): BaseModel };
  // A detection rule has none: its Sigma rule says what it matches.
  conditions?: RuleConditions;
  // What a made-up text would not be a value of.
  values?: Dictionary<unknown>;
  // Settings the copy goes without, and why that changes nothing.
  leftOut?: Dictionary<string>;
}

const GROUPING_LEFT_OUT: Dictionary<string> = {
  matchCriteria: "no part of a rule since it has conditions",
  groupByFields: "nothing reads it: a group is made by the switches",
  priority: "the copy is a new rule, tried after the ones there are",
};

const SIGMA_RULE: string = [
  "title: Failed sign-ins of the shop",
  "logsource:",
  "  category: authentication",
  "detection:",
  "  selection:",
  "    outcome: failure",
  "  condition: selection",
  "level: high",
].join("\n");

const RULE_LISTS: Array<RuleList> = [
  {
    title: "Incident Label Rule",
    page: IncidentLabelRulesPage,
    modelType: IncidentLabelRule,
    conditions: { relation: "monitors", pattern: "incidentTitlePattern" },
  },
  {
    title: "Incident Episode Label Rule",
    page: IncidentLabelRulesPage,
    tab: "Episode Rules",
    modelType: IncidentEpisodeLabelRule,
    conditions: {
      relation: "incidentSeverities",
      pattern: "episodeTitlePattern",
    },
  },
  {
    title: "Incident Owner Rule",
    page: IncidentOwnerRulesPage,
    modelType: IncidentOwnerRule,
    conditions: { relation: "monitors", pattern: "incidentTitlePattern" },
  },
  {
    title: "Incident Episode Owner Rule",
    page: IncidentOwnerRulesPage,
    tab: "Episode Rules",
    modelType: IncidentEpisodeOwnerRule,
    conditions: {
      relation: "incidentSeverities",
      pattern: "episodeTitlePattern",
    },
  },
  {
    title: "Incident Grouping Rule",
    page: IncidentGroupingRulesPage,
    modelType: IncidentGroupingRule,
    conditions: { relation: "monitors", pattern: "incidentTitlePattern" },
    leftOut: {
      ...GROUPING_LEFT_OUT,
      episodeMemberRoles: "nothing reads it: the roles are beside each person",
    },
  },
  {
    title: "Alert Label Rule",
    page: AlertLabelRulesPage,
    modelType: AlertLabelRule,
    conditions: { relation: "monitors", pattern: "alertTitlePattern" },
  },
  {
    title: "Alert Episode Label Rule",
    page: AlertLabelRulesPage,
    tab: "Episode Rules",
    modelType: AlertEpisodeLabelRule,
    conditions: { relation: "alertSeverities", pattern: "episodeTitlePattern" },
  },
  {
    title: "Alert Owner Rule",
    page: AlertOwnerRulesPage,
    modelType: AlertOwnerRule,
    conditions: { relation: "monitors", pattern: "alertTitlePattern" },
  },
  {
    title: "Alert Episode Owner Rule",
    page: AlertOwnerRulesPage,
    tab: "Episode Rules",
    modelType: AlertEpisodeOwnerRule,
    conditions: { relation: "alertSeverities", pattern: "episodeTitlePattern" },
  },
  {
    title: "Alert Grouping Rule",
    page: AlertGroupingRulesPage,
    modelType: AlertGroupingRule,
    conditions: { relation: "monitors", pattern: "alertTitlePattern" },
    leftOut: GROUPING_LEFT_OUT,
  },
  {
    title: "Monitor Label Rule",
    page: MonitorLabelRulesPage,
    modelType: MonitorLabelRule,
    conditions: { relation: "monitorLabels", pattern: "monitorNamePattern" },
  },
  {
    title: "Monitor Owner Rule",
    page: MonitorOwnerRulesPage,
    modelType: MonitorOwnerRule,
    conditions: { relation: "monitorLabels", pattern: "monitorNamePattern" },
  },
  {
    title: "Detection Rule",
    page: DetectionRulesPage,
    modelType: DetectionRule,
    values: {
      sigmaRuleYaml: SIGMA_RULE,
      responseSteps: [
        {
          id: "lock-the-account",
          phase: DetectionRuleResponsePhase.Contain,
          text: "Lock the account.",
        },
      ],
    },
  },
];

// What no form asks of any record: its id, its project, when and by whom.
const SYSTEM_COLUMNS: ReadonlySet<string> = new Set<string>([
  "_id",
  "projectId",
  "project",
  "createdAt",
  "createdByUserId",
  "createdByUser",
  "updatedAt",
  "deletedAt",
  "deletedByUserId",
  "deletedByUser",
  "version",
  "slug",
]);

function getMetadata(model: BaseModel, column: string): TableColumnMetadata {
  return model.getTableColumnMetadata(column);
}

/*
 * What a person can set of a rule. A relation to one record is asked by the
 * relation or by its id's column: the relation stands for both.
 */
function getSettings(model: BaseModel): Array<string> {
  const access: Dictionary<{ create: Array<unknown> }> =
    model.getColumnAccessControlForAllColumns() as unknown as Dictionary<{
      create: Array<unknown>;
    }>;
  const idColumns: Set<string> = new Set<string>();

  for (const column of model.getTableColumns().columns) {
    const idColumn: string | undefined = getMetadata(
      model,
      column,
    ).manyToOneRelationColumn;

    if (idColumn) {
      idColumns.add(idColumn);
    }
  }

  return model.getTableColumns().columns.filter((column: string): boolean => {
    return (
      (access[column]?.create || []).length > 0 &&
      !SYSTEM_COLUMNS.has(column) &&
      !idColumns.has(column)
    );
  });
}

/*
 * How a rule says what it matches, by who saved it. The columns rules
 * matched by before they had conditions are empty beside them, but for a
 * pattern that matches nothing, which a Dashboard of an older version left
 * in one of them.
 */
enum SavedBy {
  OlderDashboard = "saved in a Dashboard of an older version",
  Api = "written over the API",
  BeforeConditions = "from before rules had conditions",
}

/*
 * A rule with an answer of its own in every setting: each switch the other
 * way from its default, each number and text its own, each relation one
 * record.
 */
function getOriginal(
  list: RuleList,
  savedBy: SavedBy = SavedBy.OlderDashboard,
): Dictionary<unknown> {
  const model: BaseModel = new list.modelType();
  const record: Dictionary<unknown> = { _id: RULE_ID };
  let number: number = 20;

  for (const column of getSettings(model)) {
    const metadata: TableColumnMetadata = getMetadata(model, column);
    number += 1;

    if (list.values?.[column] !== undefined) {
      record[column] = list.values[column];
    } else if (column === "name") {
      record[column] = "Rule of the shop";
    } else if (isOldMatchColumn(column, list)) {
      record[column] =
        metadata.type === TableColumnType.EntityArray ? [] : null;
    } else if (metadata.type === TableColumnType.EntityArray) {
      record[column] = getRelated(metadata);
    } else if (metadata.type === TableColumnType.Entity) {
      const related: Dictionary<unknown> = getRelated(metadata)[0]!;
      record[column] = related;
      record[metadata.manyToOneRelationColumn!] = related["_id"];
    } else if (metadata.type === TableColumnType.Boolean) {
      record[column] = metadata.defaultValue !== true;
    } else if (metadata.type === TableColumnType.Number) {
      record[column] = number;
    } else if (metadata.type === TableColumnType.JSON) {
      record[column] = [{ _id: idOf(column), text: column }];
    } else {
      record[column] = `The ${column} of the shop`;
    }
  }

  record["isEnabled"] = false;

  return { ...record, ...getMatchColumns(list, savedBy) };
}

function getMatchColumns(
  list: RuleList,
  savedBy: SavedBy,
): Dictionary<unknown> {
  if (!list.conditions) {
    return {};
  }

  const { relation, pattern } = list.conditions;

  if (savedBy === SavedBy.BeforeConditions) {
    return {
      criteria: null,
      [relation]: getRelated(getMetadata(new list.modelType(), relation)),
      [pattern]: "^shop",
    };
  }

  return {
    criteria: getCriteria(list, FilterCondition.Any, "Contains", "shop"),
    [pattern]:
      savedBy === SavedBy.OlderDashboard
        ? RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN
        : null,
  };
}

function getRelated(metadata: TableColumnMetadata): Array<Dictionary<unknown>> {
  return getRelatedRecords(metadata.modelType!).map(
    (record: BaseModel): Dictionary<unknown> => {
      return { _id: record._id, name: record.getValue("name") };
    },
  );
}

// A condition on one record and one on a text.
function getCriteria(
  list: RuleList,
  filterCondition: FilterCondition,
  textOperator: keyof typeof RuleCriteriaOperator,
  text: string,
): RuleCriteria {
  const { relation, pattern } = list.conditions!;
  const related: Array<Dictionary<unknown>> = getRelated(
    getMetadata(new list.modelType(), relation),
  );

  return {
    schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
    filterCondition: filterCondition,
    filters: [
      {
        field: relation,
        operator: RuleCriteriaOperator.HasAnyOf,
        value: [related[0]!["_id"] as string],
      },
      {
        field: pattern,
        operator: RuleCriteriaOperator[textOperator],
        value: text,
      },
    ],
  };
}

// Whether rules of the list matched by the column before they had conditions.
function isOldMatchColumn(column: string, list: RuleList): boolean {
  const tableName: string = new list.modelType().tableName!;

  return Boolean(getRuleCriteriaFieldsForModel(tableName)?.includes(column));
}

// A value as it is compared: a record by its id, however it is held.
function toComparable(value: unknown): unknown {
  if (value === undefined || value === null) {
    return null;
  }

  if (Array.isArray(value)) {
    return value.map(toComparable);
  }

  if (value instanceof ObjectID) {
    return value.toString();
  }

  if (value instanceof BaseModel) {
    return value._id;
  }

  return JSON.parse(JSON.stringify(value));
}

function getSaved(column: string): unknown {
  const model: BaseModel = saved!.model;
  const idColumn: string | undefined = getMetadata(
    model,
    column,
  ).manyToOneRelationColumn;

  return toComparable(
    model.getValue(column) ?? (idColumn ? model.getValue(idColumn) : undefined),
  );
}

function getHeld(column: string): unknown {
  const value: unknown = original[column];
  const metadata: TableColumnMetadata = getMetadata(
    new originalType!(),
    column,
  );

  if (metadata.type === TableColumnType.EntityArray) {
    return (value as Array<Dictionary<unknown>>).map(
      (record: Dictionary<unknown>): unknown => {
        return record["_id"];
      },
    );
  }

  return metadata.type === TableColumnType.Entity
    ? (value as Dictionary<unknown>)["_id"]
    : toComparable(value);
}

// Opens the list and its rule's Duplicate.
async function openCopy(list: RuleList): Promise<HTMLElement> {
  const url: string = `/dashboard/${PROJECT_ID}/settings/rules`;
  goTo(url);

  render(
    <MemoryRouter initialEntries={[url]}>
      <list.page
        pageRoute={new Route(url)}
        currentProject={null}
        hasPaymentMethod={true}
      />
    </MemoryRouter>,
  );

  if (list.tab) {
    fireEvent.click(await screen.findByText(list.tab));
  }

  await screen.findByText("Rule of the shop");
  fireEvent.click(await screen.findByTestId("row-actions-more-button"));
  fireEvent.click(await screen.findByText("Duplicate"));

  const dialog: HTMLElement = await screen.findByRole("dialog");

  // The dialog opens a moment before its form is drawn.
  await waitFor(() => {
    expect(dialog.querySelector("input, textarea")).not.toBeNull();
  });

  return dialog;
}

// "Step 1 of 2" of a dialog that walks steps.
const STEP_NUMBER: RegExp = /Step (\d+) of/;

function getStep(dialog: HTMLElement): string | undefined {
  return STEP_NUMBER.exec(dialog.textContent || "")?.[1];
}

// Saves the copy as its form opened: every step, then its action.
async function saveCopy(dialog: HTMLElement, title: string): Promise<void> {
  const user: ReturnType<typeof userEvent.setup> = userEvent.setup();
  const next: () => HTMLElement | null = (): HTMLElement | null => {
    return within(dialog).queryByRole("button", { name: "Next" });
  };

  for (let button: HTMLElement | null = next(); button; button = next()) {
    const step: string | undefined = getStep(dialog);
    await user.click(button);
    await waitFor(() => {
      expect(getStep(dialog)).not.toBe(step);
    });
  }

  await user.click(
    within(dialog).getByRole("button", { name: `Duplicate ${title}` }),
  );
  await waitFor(() => {
    expect(saved).not.toBeNull();
  });
}

function getComparedSettings(list: RuleList): Array<string> {
  return getSettings(new list.modelType()).filter((column: string): boolean => {
    return column !== "name" && !list.leftOut?.[column];
  });
}

function getSavedSettings(list: RuleList): Dictionary<unknown> {
  return Object.fromEntries(
    getComparedSettings(list).map((column: string): [string, unknown] => {
      return [column, getSaved(column)];
    }),
  );
}

// Of what a rule matches, its copy is saved with the conditions alone.
function getHeldSettings(list: RuleList): Dictionary<unknown> {
  return Object.fromEntries(
    getComparedSettings(list).map((column: string): [string, unknown] => {
      return [column, isOldMatchColumn(column, list) ? null : getHeld(column)];
    }),
  );
}

function setOriginal(list: RuleList, savedBy: SavedBy): void {
  original = getOriginal(list, savedBy);
  originalType = list.modelType;
}

beforeEach(() => {
  saved = null;
  window.localStorage.clear();
});

afterEach(() => {
  cleanup();
});

describe("Duplicate, saved as its form opens", () => {
  test.each(RULE_LISTS)(
    "makes the same $title, under a name of its own",
    async (list: RuleList) => {
      setOriginal(list, SavedBy.OlderDashboard);

      const dialog: HTMLElement = await openCopy(list);
      expect(
        within(dialog).queryByDisplayValue(
          RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN,
        ),
      ).toBeNull();
      await saveCopy(dialog, list.title);

      expect(getSavedSettings(list)).toEqual(getHeldSettings(list));
      expect(saved!.model.getValue("name")).toBe("Rule of the shop 2");
      expect(saved!.model._id).toBeUndefined();
    },
  );

  // One list of each kind of rule: a label rule, an owner and a grouping one.
  describe.each(
    RULE_LISTS.filter((list: RuleList): boolean => {
      return [
        "Incident Label Rule",
        "Monitor Owner Rule",
        "Alert Grouping Rule",
      ].includes(list.title);
    }),
  )("of an older $title", (list: RuleList) => {
    test("written over the API matches the same", async () => {
      setOriginal(list, SavedBy.Api);
      await saveCopy(await openCopy(list), list.title);

      expect(getSavedSettings(list)["criteria"]).toEqual(
        getHeldSettings(list)["criteria"],
      );
    });

    test("from before rules had conditions has them as conditions", async () => {
      setOriginal(list, SavedBy.BeforeConditions);
      await saveCopy(await openCopy(list), list.title);

      expect(getSavedSettings(list)["criteria"]).toEqual(
        getCriteria(list, FilterCondition.All, "MatchesPattern", "^shop"),
      );
    });
  });
});
