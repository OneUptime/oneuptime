import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ServedRecords, { ServedRecord } from "../../Helpers/ServedRecords";

/*
 * What a duplicate has, for every kind of record the Dashboard duplicates:
 * its plan (App's Utils/DuplicatePlans), run by the real engine on records
 * kept as the API keeps them (ServedRecords).
 *
 * The plans are held to the models. A setting, or a kind of record that
 * belongs to one of these, added to a model fails here until its copies have
 * it or it is named as left with the original.
 */

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [Permission.ProjectOwner];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<Permission> } => {
        return { globalPermissions: [Permission.ProjectOwner] };
      },
    },
  };
});

let mockServer: ServedRecords = new ServedRecords();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (request: never): unknown => {
        return mockServer.getItem(request);
      },
      getList: (request: never): unknown => {
        return mockServer.getList(request);
      },
      create: (request: never): unknown => {
        return mockServer.create(request);
      },
      updateById: (request: never): unknown => {
        return mockServer.updateById(request);
      },
      deleteItem: (request: never): unknown => {
        return mockServer.deleteItem(request);
      },
    },
  };
});

import DashboardDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/DashboardDuplicatePlan";
import FormDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/FormDuplicatePlan";
import MonitorDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/MonitorDuplicatePlan";
import OnCallDutyPolicyDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/OnCallDutyPolicyDuplicatePlan";
import OnCallDutyScheduleDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/OnCallDutyScheduleDuplicatePlan";
import RunbookDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/RunbookDuplicatePlan";
import SloDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/SloDuplicatePlan";
import StatusPageDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/StatusPageDuplicatePlan";
import WorkflowDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/WorkflowDuplicatePlan";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AllModelTypes from "../../../Models/DatabaseModels/Index";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorProbe from "../../../Models/DatabaseModels/MonitorProbe";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRuleSchedule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyEscalationRuleTeam from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleTeam";
import OnCallDutyPolicyEscalationRuleUser from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleUser";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import Runbook from "../../../Models/DatabaseModels/Runbook";
import RunbookVariable from "../../../Models/DatabaseModels/RunbookVariable";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageMonitorGroupRule from "../../../Models/DatabaseModels/StatusPageMonitorGroupRule";
import StatusPageMonitorRule from "../../../Models/DatabaseModels/StatusPageMonitorRule";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import URL from "../../../Types/API/URL";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import Color from "../../../Types/Color";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import Dictionary from "../../../Types/Dictionary";
import FormTargetType from "../../../Types/Form/FormTargetType";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import Permission from "../../../Types/Permission";
import {
  DuplicatePart,
  DuplicatePlan,
  getCopiedColumns,
} from "../../../UI/Components/DuplicateModel/DuplicatePlan";
import { duplicateRecord } from "../../../UI/Components/DuplicateModel/DuplicateRecord";
import { getSingleRelations } from "../../../Utils/NewRecordColumns";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

const PLANS_FOLDER: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans",
);

const COPY_NAME: string = "Shop 2";

// The most a dialog's description may have (ShortDescriptionsGuard).
const LONGEST_DESCRIPTION: number = 150;

// Why records of a kind that name the original are not in its copy.
const OWNERS: string = "whose the copy is, is said for the copy itself";
const HISTORY: string = "what happened to the original, or was said of it";
const NAMES_IT: string = "a record of its own that goes on naming the original";
const PUBLIC_ACCESS: string =
  "where the original is public, and who may see it";

/*
 * Settings a person may change that no new record is given, a copy
 * included: OneUptime gives each its own.
 */
const EVERY_RECORDS_OWN: ReadonlyArray<string> = [
  "_id",
  "createdAt",
  "updatedAt",
  "deletedAt",
  "projectId",
  "slug",
  "isArchived",
];

interface PlanCase {
  // The plan's file in PLANS_FOLDER.
  file: string;
  plan: DuplicatePlan<BaseModel>;
  /*
   * The kinds of record that name one of these, or a part of one, and that
   * somebody can add: each is a part of the copy or here, with the reason.
   */
  staying: Dictionary<string>;
  // As EVERY_RECORDS_OWN, for this kind alone.
  own: Array<string>;
  // What the original's columns hold where the plan reads into them.
  values: Dictionary<unknown>;
  // Copied columns that differ in the copy, each with a test of its own below.
  changed: Array<string>;
  // Left out of what is copied, and given to the copy anew.
  givenAnew: Array<string>;
}

function planCase<TBaseModel extends BaseModel>(
  data: Partial<Omit<PlanCase, "plan">> & {
    file: string;
    plan: DuplicatePlan<TBaseModel>;
    staying: Dictionary<string>;
  },
): PlanCase {
  return {
    own: [],
    values: {},
    changed: [],
    givenAnew: [],
    ...data,
    plan: data.plan as unknown as DuplicatePlan<BaseModel>,
  };
}

const PICKED_MONITOR: string = "a1a1a1a1-0000-4000-8000-000000000001";
const MONITOR_OF_RULE: string = "a1a1a1a1-0000-4000-8000-000000000002";
const GROUP_OF_RULE: string = "a1a1a1a1-0000-4000-8000-000000000003";

const CASES: Array<PlanCase> = [
  planCase({
    file: "DashboardDuplicatePlan.ts",
    plan: DashboardDuplicatePlan,
    staying: {
      DashboardOwnerTeam: OWNERS,
      DashboardOwnerUser: OWNERS,
      DashboardDomain: PUBLIC_ACCESS,
      DashboardPrivateUser: PUBLIC_ACCESS,
      DashboardSSO: PUBLIC_ACCESS,
      DashboardOIDC: PUBLIC_ACCESS,
    },
  }),
  planCase({
    file: "FormDuplicatePlan.ts",
    plan: FormDuplicatePlan,
    staying: {
      FormDomain: PUBLIC_ACCESS,
      FormPrivateUser: PUBLIC_ACCESS,
      FormSSO: PUBLIC_ACCESS,
      FormOIDC: PUBLIC_ACCESS,
    },
    // Its link.
    own: ["shareKey"],
    values: {
      targetType: FormTargetType.Incident,
      fields: [],
      templates: [],
      targetSettings: {},
    },
    givenAnew: ["isEnabled"],
  }),
  planCase({
    file: "MonitorDuplicatePlan.ts",
    plan: MonitorDuplicatePlan,
    staying: {
      MonitorOwnerTeam: OWNERS,
      MonitorOwnerUser: OWNERS,
      MonitorFeed: HISTORY,
      MonitorStatusTimeline: HISTORY,
      MonitorTest: HISTORY,
      Alert: HISTORY,
      IncidentPostmortemActionItem: HISTORY,
      OnCallDutyPolicyExecutionLog: HISTORY,
      MonitorProbe: "given to the copy as it is created: see its probes below",
      MonitorGroupResource: NAMES_IT,
      StatusPageResource: NAMES_IT,
      DataCheck: NAMES_IT,
      DataProduct: NAMES_IT,
      DataReconciliation: NAMES_IT,
      NetworkDevice: NAMES_IT,
      NetworkDeviceLink: NAMES_IT,
      NetworkSiteLink: NAMES_IT,
    },
    own: [
      // What its checks found.
      "currentMonitorStatusId",
      "incomingRequestMonitorHeartbeatCheckedAt",
      "serverMonitorRequestReceivedAt",
      "serverMonitorResponse",
      "telemetryMonitorLastMonitorAt",
      "telemetryMonitorNextMonitorAt",
      // The keys that what it watches signs in with.
      "incomingEmailSecretKey",
      "incomingRequestSecretKey",
      "serverMonitorSecretKey",
    ],
    values: { monitorSteps: new MonitorSteps() },
    changed: ["disableActiveMonitoring"],
  }),
  planCase({
    file: "OnCallDutyPolicyDuplicatePlan.ts",
    plan: OnCallDutyPolicyDuplicatePlan,
    staying: {
      OnCallDutyPolicyOwnerTeam: OWNERS,
      OnCallDutyPolicyOwnerUser: OWNERS,
      OnCallDutyPolicyFeed: HISTORY,
      OnCallDutyPolicyExecutionLog: HISTORY,
      OnCallDutyPolicyUserOverride:
        "for some days: somebody stands in for a colleague on the original",
      Service: NAMES_IT,
    },
  }),
  planCase({
    file: "OnCallDutyScheduleDuplicatePlan.ts",
    plan: OnCallDutyScheduleDuplicatePlan,
    staying: {
      OnCallDutyPolicyScheduleOwnerTeam: OWNERS,
      OnCallDutyPolicyScheduleOwnerUser: OWNERS,
      OnCallDutyPolicyScheduleCalendarFeed:
        "a link somebody gave their calendar, to the original's shifts",
      OnCallDutyPolicyUserOverride:
        "for some days: somebody stands in for a colleague on the original",
      OnCallDutyPolicyEscalationRuleSchedule: NAMES_IT,
      IncomingCallPolicyEscalationRule: NAMES_IT,
    },
  }),
  planCase({
    file: "RunbookDuplicatePlan.ts",
    plan: RunbookDuplicatePlan,
    staying: {
      RunbookOwnerTeam: OWNERS,
      RunbookOwnerUser: OWNERS,
      RunbookExecution: HISTORY,
    },
  }),
  planCase({
    file: "SloDuplicatePlan.ts",
    plan: SloDuplicatePlan,
    staying: {
      ServiceLevelObjectiveOwnerTeam: OWNERS,
      ServiceLevelObjectiveOwnerUser: OWNERS,
      ServiceLevelObjectiveFeed: HISTORY,
      DataProduct: NAMES_IT,
    },
    values: {
      monitors: [{ _id: PICKED_MONITOR }, { _id: MONITOR_OF_RULE }],
      autoAddedMonitors: [{ _id: MONITOR_OF_RULE }],
    },
    changed: ["monitors", "isEnabled"],
  }),
  planCase({
    file: "StatusPageDuplicatePlan.ts",
    plan: StatusPageDuplicatePlan,
    staying: {
      StatusPageOwnerTeam: OWNERS,
      StatusPageOwnerUser: OWNERS,
      StatusPageDomain: PUBLIC_ACCESS,
      StatusPagePrivateUser: PUBLIC_ACCESS,
      StatusPageSSO: PUBLIC_ACCESS,
      StatusPageOIDC: PUBLIC_ACCESS,
      StatusPageSCIM: PUBLIC_ACCESS,
      StatusPageSubscriber: "people who asked for news of the original",
      OpenStackProjectNotice: NAMES_IT,
    },
    // When its next report is due, from the date the reports start on.
    own: ["sendNextReportBy"],
    givenAnew: ["embeddedOverallStatusToken"],
  }),
  planCase({
    file: "WorkflowDuplicatePlan.ts",
    plan: WorkflowDuplicatePlan,
    staying: {
      WorkflowOwnerTeam: OWNERS,
      WorkflowOwnerUser: OWNERS,
      WorkflowLog: HISTORY,
      WorkflowVariable: "nobody can read what one holds",
    },
  }),
];

// The records a copy is made of, each kind once with the columns it lacks.
function getCopiedKinds(
  plan: DuplicatePlan<BaseModel>,
): Array<{ modelType: DatabaseBaseModelType; leftOut: ReadonlyArray<string> }> {
  const kinds: Map<DatabaseBaseModelType, ReadonlyArray<string>> = new Map<
    DatabaseBaseModelType,
    ReadonlyArray<string>
  >([[plan.modelType, plan.leftOut]]);

  for (const part of plan.parts) {
    kinds.set(part.modelType, part.leftOut || []);
  }

  return [...kinds].map(
    ([modelType, leftOut]: [DatabaseBaseModelType, ReadonlyArray<string>]) => {
      return { modelType, leftOut };
    },
  );
}

function getTableName(modelType: DatabaseBaseModelType): string {
  return new modelType().tableName || "";
}

// What a column of a record in use may hold.
function getSomeValue(model: BaseModel, column: string): unknown {
  if (model.isEntityColumn(column)) {
    return [
      { _id: ObjectID.generate().toString() },
      { _id: ObjectID.generate().toString() },
    ];
  }

  switch (model.getTableColumnMetadata(column).type) {
    case TableColumnType.Boolean:
      return true;
    case TableColumnType.Number:
      return 7;
    case TableColumnType.Date:
      return new Date("2026-12-07T07:00:00.000Z");
    case TableColumnType.Color:
      return new Color("#1a2b3c");
    case TableColumnType.ShortURL:
      return URL.fromString("https://example.com/shop");
    case TableColumnType.ObjectID:
      return ObjectID.generate();
    case TableColumnType.JSON:
      return { heldIn: column };
    case TableColumnType.MonitorType:
      return MonitorType.Website;
    default:
      return `Some ${column}`;
  }
}

/*
 * Puts a record there with a value in each of its columns that a copy is
 * given or left without. Where it names a record of a kind there is already,
 * it names the last of them; the first of its kind is in none of its kind.
 */
function addWholeRecord(
  modelType: DatabaseBaseModelType,
  values: Dictionary<unknown>,
): ObjectID {
  const model: BaseModel = new modelType();
  const singleRelations: Map<string, string> = getSingleRelations(modelType);
  const whole: Dictionary<unknown> = {};

  for (const column of getCopiedColumns(modelType)) {
    const relation: string | undefined = singleRelations.get(column);
    const relationType: unknown = relation
      ? model.getTableColumnMetadata(relation).modelType
      : undefined;
    const named: ServedRecord | undefined = [...mockServer.records]
      .reverse()
      .find((record: ServedRecord): boolean => {
        return record.modelType === relationType;
      });

    if (named) {
      whole[column] = new ObjectID(String(named.values["_id"]));
    } else if (relationType !== modelType) {
      whole[column] = getSomeValue(model, column);
    }
  }

  return mockServer.add(modelType, { ...whole, ...values });
}

interface PageRule {
  modelType: DatabaseBaseModelType;
  // Where a resource names the rule that added it.
  column: string;
}

// The rules that put resources on a status page by themselves.
const PAGE_RULES: Array<PageRule> = [
  { modelType: StatusPageMonitorRule, column: "statusPageMonitorRuleId" },
  {
    modelType: StatusPageMonitorGroupRule,
    column: "statusPageMonitorGroupRuleId",
  },
];

function getResourceOfRule(
  rule: PageRule,
  values: Dictionary<unknown>,
): Dictionary<unknown> {
  return {
    statusPageId: values["statusPageId"],
    [rule.column]: new ObjectID(String(values["_id"])),
    monitorId: MONITOR_OF_RULE,
    monitorGroupId: GROUP_OF_RULE,
  };
}

/*
 * A record that uses every setting and has two of each of its parts, one
 * naming another as a real one does.
 */
function addWholeOriginal(planCase: PlanCase): ObjectID {
  const { plan, values } = planCase;
  const originalId: ObjectID = addWholeRecord(plan.modelType, {
    ...values,
    name: "Shop",
  });

  for (const part of plan.parts) {
    const rule: PageRule | undefined = PAGE_RULES.find(
      (pageRule: PageRule): boolean => {
        return part.query?.[pageRule.column] instanceof NotNull;
      },
    );

    if (rule) {
      for (const values of mockServer.of(rule.modelType)) {
        addWholeRecord(part.modelType, getResourceOfRule(rule, values));
      }
      continue;
    }

    const asked: Dictionary<unknown> = {};

    for (const [column, wanted] of Object.entries(part.query || {})) {
      if (!(wanted instanceof NotNull)) {
        asked[column] = wanted instanceof IsNull ? undefined : wanted;
      }
    }

    addWholeRecord(part.modelType, asked);
    addWholeRecord(part.modelType, asked);
  }

  return originalId;
}

// What a status page's rules do by themselves once they are there.
function addResourcesOfRules(record: ServedRecord): void {
  const rule: PageRule | undefined = PAGE_RULES.find(
    (pageRule: PageRule): boolean => {
      return pageRule.modelType === record.modelType;
    },
  );

  if (rule) {
    mockServer.add(StatusPageResource, getResourceOfRule(rule, record.values));
  }
}

// What the dialog answers when nothing but the name is typed.
function getAnswers(plan: DuplicatePlan<BaseModel>): Dictionary<unknown> {
  const answers: Dictionary<unknown> = {};

  for (const field of plan.fields) {
    const column: string = Object.keys(field.field || {})[0]!;
    answers[column] = column === "name" ? COPY_NAME : field.defaultValue;
  }

  return answers;
}

async function makeCopy(
  planCase: PlanCase,
  originalId: ObjectID,
): Promise<ObjectID> {
  const copy: BaseModel = await duplicateRecord({
    plan: planCase.plan,
    recordId: originalId,
    answers: getAnswers(planCase.plan),
  });

  return copy.id!;
}

// The records of a part that belong to a record, in the order they were added.
async function getPartIds(
  part: DuplicatePart,
  recordId: ObjectID,
): Promise<Array<ObjectID>> {
  const { data } = await mockServer.getList({
    modelType: part.modelType,
    query: { ...part.query, [part.recordColumn]: recordId },
    select: { _id: true },
    skip: 0,
    limit: 100,
    sort: {},
  });

  return data.map((record: BaseModel): ObjectID => {
    return record.id!;
  });
}

/*
 * A record and its parts, column by column, as the API answers them. The ids
 * of the record itself and of its parts are told as their place in it, so a
 * copy reads as its original does.
 */
async function describeWhole(
  plan: DuplicatePlan<BaseModel>,
  recordId: ObjectID,
): Promise<JSONObject> {
  const places: Map<string, string> = new Map<string, string>([
    [recordId.toString(), "the record"],
  ]);
  const whole: JSONObject = {};

  const read: (
    modelType: DatabaseBaseModelType,
    id: ObjectID,
    columns: Array<string>,
  ) => Promise<JSONObject> = async (
    modelType: DatabaseBaseModelType,
    id: ObjectID,
    columns: Array<string>,
  ): Promise<JSONObject> => {
    const model: BaseModel = new modelType();
    const select: Dictionary<unknown> = {};

    for (const column of [...columns].sort()) {
      select[column] = model.isEntityColumn(column) ? { _id: true } : true;
    }

    const record: BaseModel = (await mockServer.getItem({
      modelType,
      id,
      select,
    }))!;

    return BaseModel.toJSON(record, modelType);
  };

  const settings: JSONObject = await read(
    plan.modelType,
    recordId,
    getCopiedColumns(plan.modelType, plan.leftOut),
  );
  delete settings["_id"];
  whole["the record"] = settings;

  for (const [index, part] of plan.parts.entries()) {
    const columns: Array<string> = [
      ...getCopiedColumns(part.modelType, part.leftOut),
      ...(part.addedByItself?.knownBy || []),
    ];

    for (const [place, id] of (await getPartIds(part, recordId)).entries()) {
      const name: string = `part ${index}, ${getTableName(part.modelType)} ${place}`;
      places.set(id.toString(), name);
      const values: JSONObject = await read(part.modelType, id, columns);
      delete values["_id"];
      whole[name] = values;
    }
  }

  let text: string = JSON.stringify(whole);

  for (const [id, place] of places) {
    text = text.split(id).join(place);
  }

  return JSON.parse(text) as JSONObject;
}

beforeEach(() => {
  mockServer = new ServedRecords();
  mockServer.onCreated = addResourcesOfRules;
});

test("every plan of the Dashboard is held to its model here, one for each kind of record", () => {
  expect(fs.readdirSync(PLANS_FOLDER).sort()).toEqual(
    CASES.map((planCase: PlanCase): string => {
      return planCase.file;
    }).sort(),
  );
  expect(
    new Set<DatabaseBaseModelType>(
      CASES.map((planCase: PlanCase): DatabaseBaseModelType => {
        return planCase.plan.modelType;
      }),
    ).size,
  ).toBe(CASES.length);
});

describe.each(
  CASES.map((planCase: PlanCase): [string, PlanCase] => {
    return [new planCase.plan.modelType().singularName || "", planCase];
  }),
)("the copy of a %s", (_kind: string, planCase: PlanCase) => {
  const { plan } = planCase;

  test("has every setting there is, but those the plan leaves out by name", () => {
    const unaccounted: Array<string> = [];

    for (const { modelType, leftOut } of getCopiedKinds(plan)) {
      const model: BaseModel = new modelType();
      const singleRelations: Set<string> = new Set<string>(
        getSingleRelations(modelType).values(),
      );
      const accounted: Set<string> = new Set<string>([
        ...getCopiedColumns(modelType, leftOut),
        ...leftOut,
        ...EVERY_RECORDS_OWN,
        ...(modelType === plan.modelType ? planCase.own : []),
      ]);

      for (const column of model.getTableColumns().columns) {
        const access: ColumnAccessControl | null =
          model.getColumnAccessControlFor(column);
        const isSetting: boolean =
          Boolean(access?.create.length) || Boolean(access?.update.length);

        // A relation is copied by the column that holds its id.
        if (
          isSetting &&
          !singleRelations.has(column) &&
          !accounted.has(column)
        ) {
          unaccounted.push(`${getTableName(modelType)}.${column}`);
        }
      }
    }

    /*
     * Each of these can be set by a person, and is not in the copy: copy it,
     * leave it out in the plan, or say here that every record has its own.
     */
    expect(unaccounted).toEqual([]);
  });

  test("is given only what somebody can read of the original", () => {
    for (const { modelType, leftOut } of getCopiedKinds(plan)) {
      const model: BaseModel = new modelType();

      for (const column of getCopiedColumns(modelType, leftOut)) {
        expect({
          column: `${getTableName(modelType)}.${column}`,
          isRead: Boolean(model.getColumnAccessControlFor(column)?.read.length),
        }).toEqual({
          column: `${getTableName(modelType)}.${column}`,
          isRead: true,
        });
      }
    }
  });

  test("leaves out columns the models have, each named once", () => {
    for (const { modelType, leftOut } of getCopiedKinds(plan)) {
      const columns: Array<string> = new modelType().getTableColumns().columns;

      expect(columns).toEqual(expect.arrayContaining([...leftOut]));
      expect(new Set<string>(leftOut).size).toBe(leftOut.length);
    }
  });

  test("has every kind of record that belongs to the original, but those named here", () => {
    const parts: Set<string> = new Set<string>(
      plan.parts.map((part: DuplicatePart): string => {
        return getTableName(part.modelType);
      }),
    );
    const naming: Set<string> = new Set<string>();

    for (const modelType of AllModelTypes) {
      const model: BaseModel = new modelType();

      if (
        parts.has(getTableName(modelType)) ||
        !model.createRecordPermissions.length
      ) {
        continue;
      }

      for (const relation of getSingleRelations(modelType).values()) {
        const metadata: TableColumnMetadata =
          model.getTableColumnMetadata(relation);

        if (metadata.modelType === plan.modelType) {
          naming.add(getTableName(modelType));
        }
      }
    }

    expect([...naming].sort()).toEqual(Object.keys(planCase.staying).sort());
  });

  test("has all of the original's settings and parts, and each part names the copy's own", async () => {
    const originalId: ObjectID = addWholeOriginal(planCase);
    const original: JSONObject = await describeWhole(plan, originalId);

    const copyId: ObjectID = await makeCopy(planCase, originalId);
    const copy: JSONObject = await describeWhole(plan, copyId);

    const settings: JSONObject = copy["the record"] as JSONObject;
    expect(settings["name"]).toBe(COPY_NAME);

    for (const column of ["name", ...planCase.changed]) {
      settings[column] = (original["the record"] as JSONObject)[column]!;
    }

    expect(copy).toEqual(original);

    // The original is as it was, and the copy has as many records as it.
    expect(await describeWhole(plan, originalId)).toEqual(original);
    expect(copyId.toString()).not.toBe(originalId.toString());
  });

  test("starts without what the plan leaves out", async () => {
    const originalId: ObjectID = addWholeOriginal(planCase);
    const copyId: ObjectID = await makeCopy(planCase, originalId);
    const copy: Dictionary<unknown> = mockServer.byId(copyId)!;

    for (const column of plan.leftOut) {
      if (!planCase.givenAnew.includes(column)) {
        expect({ column, value: copy[column] }).toEqual({
          column,
          value: undefined,
        });
      }
    }
  });

  test("is asked for on one page: its name and, at most, whether it starts on", () => {
    expect(Object.keys(plan.fields[0]!.field || {})).toEqual(["name"]);
    expect(plan.fields.length).toBeLessThanOrEqual(2);
  });

  test("is described in one short text, in words the Dashboard has translated", () => {
    const words: Dictionary<string> = readDashboardLocale("en");
    const sentences: Array<string> = [
      plan.description,
      ...plan.parts.map((part: DuplicatePart): string => {
        return part.staysWhenNotAllowed || "";
      }),
      ...plan.fields.flatMap((field: PlanCase["plan"]["fields"][number]) => {
        return [field.title || "", (field.description as string) || ""];
      }),
      // How the dialog calls what it could not add.
      ...plan.parts.map((part: DuplicatePart): string => {
        return new part.modelType().pluralName || "";
      }),
    ].filter(Boolean);

    expect(plan.description.length).toBeLessThanOrEqual(LONGEST_DESCRIPTION);

    for (const sentence of sentences) {
      expect({ sentence, isTerm: sentence in words }).toEqual({
        sentence,
        isTerm: true,
      });
    }
  });
});

function getCase(modelType: DatabaseBaseModelType): PlanCase {
  return CASES.find((planCase: PlanCase): boolean => {
    return planCase.plan.modelType === modelType;
  })!;
}

describe("a monitor's copy", () => {
  const PROBE_ON: string = "b1b1b1b1-0000-4000-8000-000000000001";
  const PROBE_OFF: string = "b1b1b1b1-0000-4000-8000-000000000002";

  async function getToldWithCreate(
    probes: Array<{ probeId: string; isEnabled: boolean }>,
  ): Promise<JSONObject | undefined> {
    const originalId: ObjectID = addWholeOriginal(getCase(Monitor));

    for (const { probeId, isEnabled } of probes) {
      mockServer.add(MonitorProbe, {
        monitorId: originalId,
        probeId: new ObjectID(probeId),
        isEnabled,
      });
    }

    // Another monitor's probe is none of the original's.
    mockServer.add(MonitorProbe, {
      monitorId: ObjectID.generate(),
      probeId: ObjectID.generate(),
      isEnabled: true,
    });

    await makeCopy(getCase(Monitor), originalId);

    return mockServer.miscDataProps[0];
  }

  test("is created with the original's probes, each on or off as there", async () => {
    expect(
      await getToldWithCreate([
        { probeId: PROBE_ON, isEnabled: true },
        { probeId: PROBE_OFF, isEnabled: false },
      ]),
    ).toEqual({ probes: [PROBE_ON], probesTurnedOff: [PROBE_OFF] });
  });

  // Not telling it would give the copy the probes every new monitor gets.
  test("is told so when the original has no probes", async () => {
    expect(await getToldWithCreate([])).toEqual({
      probes: [],
      probesTurnedOff: [],
    });
  });

  test("starts with monitoring off unless its maker says otherwise", async () => {
    const originalId: ObjectID = addWholeOriginal(getCase(Monitor));
    mockServer.byId(originalId)!["disableActiveMonitoring"] = false;

    const copyId: ObjectID = await makeCopy(getCase(Monitor), originalId);
    expect(mockServer.byId(copyId)!["disableActiveMonitoring"]).toBe(true);

    const watching: BaseModel = await duplicateRecord({
      plan: MonitorDuplicatePlan,
      recordId: originalId,
      answers: { name: COPY_NAME, disableActiveMonitoring: false },
    });
    expect(mockServer.byId(watching.id!)!["disableActiveMonitoring"]).toBe(
      false,
    );
  });
});

describe("an on-call policy's copy", () => {
  test("goes without rows that name nobody: they page nobody, and none can be added", async () => {
    const planCase: PlanCase = getCase(OnCallDutyPolicy);
    const originalId: ObjectID = addWholeOriginal(planCase);
    const people: Array<[DatabaseBaseModelType, string]> = [
      [OnCallDutyPolicyEscalationRuleSchedule, "onCallDutyPolicyScheduleId"],
      [OnCallDutyPolicyEscalationRuleTeam, "teamId"],
      [OnCallDutyPolicyEscalationRuleUser, "userId"],
    ];

    for (const [modelType, column] of people) {
      addWholeRecord(modelType, {
        onCallDutyPolicyId: originalId,
        [column]: null,
      });
    }

    const copyId: ObjectID = await makeCopy(planCase, originalId);

    for (const [modelType, column] of people) {
      const added: Array<Dictionary<unknown>> = mockServer
        .of(modelType)
        .filter((row: Dictionary<unknown>): boolean => {
          return String(row["onCallDutyPolicyId"]) === copyId.toString();
        });

      expect(added.length).toBeGreaterThan(0);
      expect(
        added.every((row: Dictionary<unknown>): boolean => {
          return Boolean(row[column]);
        }),
      ).toBe(true);
    }
  });
});

describe("a schedule's copy", () => {
  // #12654: who is on call when, holidays included.
  test("has each layer's hours and its holidays", async () => {
    const planCase: PlanCase = getCase(OnCallDutyPolicySchedule);
    const holidayCalendarId: ObjectID = ObjectID.generate();
    const officeHours: RestrictionTimes = new RestrictionTimes();
    officeHours.restrictionType = RestrictionType.Daily;
    officeHours.dayRestrictionTimes = {
      startTime: new Date("2026-12-07T09:00:00.000Z"),
      endTime: new Date("2026-12-07T17:00:00.000Z"),
    };

    const originalId: ObjectID = addWholeRecord(planCase.plan.modelType, {});
    mockServer.add(OnCallDutyPolicyScheduleLayer, {
      onCallDutyPolicyScheduleId: originalId,
      name: "Office hours",
      order: 1,
      restrictionTimes: officeHours,
      holidayCalendarId,
    });

    await makeCopy(planCase, originalId);

    const [original, copy] = mockServer.of(OnCallDutyPolicyScheduleLayer);
    expect(copy!["_id"]).not.toBe(original!["_id"]);
    expect(String(copy!["holidayCalendarId"])).toBe(
      holidayCalendarId.toString(),
    );
    expect(
      JSONFunctions.serialize(copy!["restrictionTimes"] as JSONObject),
    ).toEqual(officeHours.toJSON());
  });
});

describe("a runbook's copy", () => {
  const planCase: PlanCase = getCase(Runbook);

  test("does not run by itself: its schedule and its webhook start off", async () => {
    const originalId: ObjectID = addWholeOriginal(planCase);
    const copyId: ObjectID = await makeCopy(planCase, originalId);
    const copy: Dictionary<unknown> = mockServer.byId(copyId)!;

    // When it would run is kept: turning the schedule on is one switch.
    expect(copy["scheduleCron"]).toBe("Some scheduleCron");
    expect(copy["isScheduleEnabled"]).toBeUndefined();
    expect(copy["isWebhookEnabled"]).toBeUndefined();
  });

  test("has no secret variable, whose value nobody can read", async () => {
    const originalId: ObjectID = addWholeOriginal(planCase);
    mockServer.add(RunbookVariable, {
      runbookId: originalId,
      name: "SHOP_PASSWORD",
      isSecret: true,
    });

    const copyId: ObjectID = await makeCopy(planCase, originalId);

    expect(
      mockServer
        .of(RunbookVariable)
        .filter((variable: Dictionary<unknown>): boolean => {
          return String(variable["runbookId"]) === copyId.toString();
        })
        .map((variable: Dictionary<unknown>): unknown => {
          return variable["isSecret"];
        }),
    ).toEqual([false, false]);
  });
});

describe("an SLO's copy", () => {
  const planCase: PlanCase = getCase(ServiceLevelObjective);

  test("has the monitors somebody picked: its rules add theirs by themselves", async () => {
    const copyId: ObjectID = await makeCopy(
      planCase,
      addWholeOriginal(planCase),
    );

    expect(
      (mockServer.byId(copyId)!["monitors"] as Array<BaseModel>).map(
        (monitor: BaseModel): string => {
          return String(monitor._id);
        },
      ),
    ).toEqual([PICKED_MONITOR]);
  });

  test("gets the original's burn rate rules in place of the ones a new SLO starts with", async () => {
    await makeCopy(planCase, addWholeOriginal(planCase));

    expect(mockServer.miscDataProps[0]).toEqual({
      withoutDefaultBurnRateRules: true,
    });
  });

  test("is not evaluated, and so alerts nobody, until its maker turns it on", async () => {
    const copyId: ObjectID = await makeCopy(
      planCase,
      addWholeOriginal(planCase),
    );

    expect(mockServer.byId(copyId)!["isEnabled"]).toBe(false);
  });
});

describe("a status page's copy", () => {
  const planCase: PlanCase = getCase(StatusPage);

  test("has a badge of its own when the original has one", async () => {
    const originalId: ObjectID = addWholeOriginal(planCase);
    const copyId: ObjectID = await makeCopy(planCase, originalId);
    const token: unknown =
      mockServer.byId(copyId)!["embeddedOverallStatusToken"];

    expect(ObjectID.isValidUUID(String(token))).toBe(true);
    expect(token).not.toBe(
      mockServer.byId(originalId)!["embeddedOverallStatusToken"],
    );
  });

  test("has none when the original has none", async () => {
    const originalId: ObjectID = addWholeOriginal(planCase);
    mockServer.byId(originalId)!["enableEmbeddedOverallStatus"] = false;
    const copyId: ObjectID = await makeCopy(planCase, originalId);

    expect(
      mockServer.byId(copyId)!["embeddedOverallStatusToken"],
    ).toBeUndefined();
  });

  test("lists each monitor once: a rule's own keeps the place and name it has on the original", async () => {
    const originalId: ObjectID = addWholeOriginal(planCase);
    const copyId: ObjectID = await makeCopy(planCase, originalId);

    const getResources: (pageId: ObjectID) => Array<Dictionary<unknown>> = (
      pageId: ObjectID,
    ): Array<Dictionary<unknown>> => {
      return mockServer
        .of(StatusPageResource)
        .filter((resource: Dictionary<unknown>): boolean => {
          return String(resource["statusPageId"]) === pageId.toString();
        });
    };

    expect(getResources(copyId)).toHaveLength(getResources(originalId).length);

    for (const resource of getResources(copyId)) {
      expect(resource["displayName"]).toBe("Some displayName");
      expect(resource["order"]).toBe(7);
    }
  });
});
