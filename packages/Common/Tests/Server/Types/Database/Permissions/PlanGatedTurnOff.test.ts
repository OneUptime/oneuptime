import AllAnalyticsModelTypes from "../../../../../Models/AnalyticsModels/Index";
import AnalyticsBaseModel from "../../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel from "../../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AllModelTypes from "../../../../../Models/DatabaseModels/Index";
import Dashboard from "../../../../../Models/DatabaseModels/Dashboard";
import Project from "../../../../../Models/DatabaseModels/Project";
import StatusPage from "../../../../../Models/DatabaseModels/StatusPage";
import Team from "../../../../../Models/DatabaseModels/Team";
import DatabaseRequestType from "../../../../../Server/Types/BaseDatabase/DatabaseRequestType";
import BillingPermissions from "../../../../../Server/Types/Database/Permissions/BillingPermission";
import ColumnPermissions from "../../../../../Server/Types/Database/Permissions/ColumnPermission";
import logger from "../../../../../Server/Utils/Logger";
import { ColumnAccessControl } from "../../../../../Types/BaseDatabase/AccessControl";
import ColumnBillingAccessControl from "../../../../../Types/BaseDatabase/ColumnBillingAccessControl";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  EMPTY_TEXT_COLUMN_TYPES,
  isAnalyticsPlanGatedColumnDefault,
  isPlanGatedColumnDefault,
} from "../../../../../Types/Billing/PlanGatedColumnDefault";
import SubscriptionPlan, {
  PlanType,
} from "../../../../../Types/Billing/SubscriptionPlan";
import { getColumnBillingAccessControlForAllColumns } from "../../../../../Types/Database/AccessControl/ColumnBillingAccessControl";
import { TableColumnMetadata } from "../../../../../Types/Database/TableColumn";
import TableColumnType from "../../../../../Types/Database/TableColumnType";
import Dictionary from "../../../../../Types/Dictionary";
import PaymentRequiredException from "../../../../../Types/Exception/PaymentRequiredException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import Permission, {
  UserTenantAccessPermission,
} from "../../../../../Types/Permission";
import { setTestBillingEnabled } from "../../../Enterprise/TestBillingFlag";
import AnalyticsModelPermission from "../../../../../Server/Types/AnalyticsDatabase/ModelPermission";
import AnalyticsTableColumn from "../../../../../Types/AnalyticsDatabase/TableColumn";
import AnalyticsTableColumnType from "../../../../../Types/AnalyticsDatabase/TableColumnType";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import type { RelationMetadataArgs } from "typeorm/metadata-args/RelationMetadataArgs";

/*
 * A paid feature can always be switched off, on any plan.
 *
 * Every column with @ColumnBillingAccessControl holds a feature a plan
 * sells. On OneUptime Cloud (billing on) a write to it needs that plan -
 * except a write that puts it back to its default, the feature off, which
 * every plan's records start with (Types/Billing/PlanGatedColumnDefault).
 * So a project whose trial ended, or that moved to a lower plan, can switch
 * off a status page's email reports, make a public dashboard private again,
 * empty an IP allowlist, remove custom code or a retention override - and
 * still cannot switch any of them on.
 *
 * This sweeps EVERY plan-gated column of every model, so a new one is
 * covered the day it is added:
 *   - its default is one the database agrees with (the @Column default is
 *     the @TableColumn defaultValue), or it has none and is nullable, so the
 *     value the rule lets through is one the column can hold;
 *   - its default is written on every plan, by create and by update, with
 *     billing on;
 *   - anything else needs the plan, and below it is refused with the plan's
 *     name;
 *   - with billing off (every self-hosted install), nothing is refused.
 *
 * A plan-gated list of related records - the forms a status page attaches
 * (#13478) - is no column: TypeORM keeps it as a many-to-many relation, its
 * records in a join table. Every record starts with none attached, so that
 * is its default: the empty list, which the dashboard writes when it takes
 * the last one off, or null, which TypeORM takes alike (both remove every
 * row of the join table). It declares no default of its own, and has no
 * column default to agree with. Attaching one is the feature on.
 *
 * Analytics models carry no column-level plan gates today. Their column
 * check (AnalyticsDatabase/ModelPermission) holds the same rule all the
 * same (isAnalyticsPlanGatedColumnDefault), pinned below on a model made
 * for the test, so the first plan-gated analytics column switches off the
 * way a database column does.
 */
jest.mock("../../../../../Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("../../../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../../../Enterprise/TestBillingFlag",
    ) as typeof import("../../../Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("../../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

const PLAN_ENVIRONMENT: Record<string, string> = {
  SUBSCRIPTION_PLAN_BASIC: "Free,price_free_month,price_free_year,0,0,1,0",
  SUBSCRIPTION_PLAN_GROWTH:
    "Growth,price_growth_month,price_growth_year,22,20,2,14",
  SUBSCRIPTION_PLAN_SCALE:
    "Scale,price_scale_month,price_scale_year,99,84,3,14",
  SUBSCRIPTION_PLAN_ENTERPRISE:
    "Enterprise,price_enterprise_month,price_enterprise_year,-1,-1,4,14",
};

const PLANS: ReadonlyArray<PlanType> = [
  PlanType.Free,
  PlanType.Growth,
  PlanType.Scale,
  PlanType.Enterprise,
];

const PROJECT_ID: ObjectID = new ObjectID(
  "5a000000-0000-4000-8000-000000000001",
);
const USER_ID: ObjectID = new ObjectID("5a000000-0000-4000-8000-000000000002");
// A record a plan-gated list attaches: a form, for a status page's forms.
const ATTACHED_RECORD_ID: ObjectID = new ObjectID(
  "5a000000-0000-4000-8000-000000000003",
);

type ModelType = { new (): BaseModel };

interface GatedColumn {
  label: string;
  modelType: ModelType;
  column: string;
  billing: ColumnBillingAccessControl;
  metadata: TableColumnMetadata;
}

const getGatedColumns: () => Array<GatedColumn> = (): Array<GatedColumn> => {
  const columns: Array<GatedColumn> = [];

  for (const modelType of AllModelTypes) {
    const model: BaseModel = new modelType();
    const billing: Dictionary<ColumnBillingAccessControl> =
      getColumnBillingAccessControlForAllColumns(model);

    for (const [column, control] of Object.entries(billing)) {
      columns.push({
        label: `${modelType.name}.${column}`,
        modelType,
        column,
        billing: control,
        metadata: model.getTableColumnMetadata(column),
      });
    }
  }

  return columns.sort((left: GatedColumn, right: GatedColumn): number => {
    return left.label.localeCompare(right.label);
  });
};

const GATED_COLUMNS: Array<GatedColumn> = getGatedColumns();

const GATED_COLUMN_CASES: Array<[string, GatedColumn]> = GATED_COLUMNS.map(
  (gated: GatedColumn): [string, GatedColumn] => {
    return [gated.label, gated];
  },
);

// Whether a plan reaches another, in the plan order the Cloud configures.
const isPlanAtLeast: (required: PlanType, current: PlanType) => boolean = (
  required: PlanType,
  current: PlanType,
): boolean => {
  return SubscriptionPlan.isFeatureAccessibleOnCurrentPlan(
    required,
    current,
    PLAN_ENVIRONMENT as unknown as JSONObject,
  );
};

// The column's @Column options, as TypeORM was told them, if it has any.
const findTypeOrmColumn: (
  gated: GatedColumn,
) => ColumnMetadataArgs | undefined = (
  gated: GatedColumn,
): ColumnMetadataArgs | undefined => {
  return getMetadataArgsStorage().columns.find(
    (candidate: ColumnMetadataArgs): boolean => {
      return (
        candidate.target === gated.modelType &&
        candidate.propertyName === gated.column
      );
    },
  );
};

const getTypeOrmColumn: (gated: GatedColumn) => ColumnMetadataArgs = (
  gated: GatedColumn,
): ColumnMetadataArgs => {
  const args: ColumnMetadataArgs | undefined = findTypeOrmColumn(gated);

  if (!args) {
    throw new Error(
      `${gated.label} has no TypeORM @Column metadata, and is no list of related records (TableColumnType.EntityArray)`,
    );
  }

  return args;
};

// The relation TypeORM was told the property is, if any.
const findTypeOrmRelation: (
  gated: GatedColumn,
) => RelationMetadataArgs | undefined = (
  gated: GatedColumn,
): RelationMetadataArgs | undefined => {
  return getMetadataArgsStorage().relations.find(
    (candidate: RelationMetadataArgs): boolean => {
      return (
        candidate.target === gated.modelType &&
        candidate.propertyName === gated.column
      );
    },
  );
};

// A list of related records (the forms a status page attaches), not a column.
const isListOfRelatedRecords: (gated: GatedColumn) => boolean = (
  gated: GatedColumn,
): boolean => {
  return gated.metadata.type === TableColumnType.EntityArray;
};

// The values that put the column back to its default.
const getDefaultValues: (gated: GatedColumn) => Array<unknown> = (
  gated: GatedColumn,
): Array<unknown> => {
  /*
   * None attached: the empty list the dashboard writes when it takes the
   * last one off, or null, which TypeORM takes alike.
   */
  if (isListOfRelatedRecords(gated)) {
    return [[], null];
  }

  const defaultValue: unknown = gated.metadata.defaultValue;

  if (defaultValue !== undefined && defaultValue !== null) {
    return [defaultValue];
  }

  return EMPTY_TEXT_COLUMN_TYPES.includes(gated.metadata.type)
    ? [null, ""]
    : [null];
};

// A value that switches the feature on: anything but the default.
const getFeatureValue: (gated: GatedColumn) => unknown = (
  gated: GatedColumn,
): unknown => {
  const defaultValue: unknown = gated.metadata.defaultValue;

  switch (gated.metadata.type) {
    // One record attached, by id, as the dashboard writes it.
    case TableColumnType.EntityArray:
      return [ATTACHED_RECORD_ID.toString()];
    case TableColumnType.Boolean:
      return !(defaultValue === true);
    case TableColumnType.Number:
    case TableColumnType.SmallPositiveNumber:
    case TableColumnType.PositiveNumber:
    case TableColumnType.BigPositiveNumber:
    case TableColumnType.SmallNumber:
    case TableColumnType.BigNumber:
      return typeof defaultValue === "number" ? defaultValue + 1 : 30;
    case TableColumnType.Date:
      return new Date("2026-11-01T09:00:00.000Z");
    case TableColumnType.JSON:
      return { logs: { default: 30 } };
    default:
      return typeof defaultValue === "string"
        ? `${defaultValue}-changed`
        : "10.0.0.0/8";
  }
};

// Someone the column's own access control lets write it, on a plan.
const writerOnPlan: (
  gated: GatedColumn,
  requestType: DatabaseRequestType,
  plan: PlanType,
) => DatabaseCommonInteractionProps = (
  gated: GatedColumn,
  requestType: DatabaseRequestType,
  plan: PlanType,
): DatabaseCommonInteractionProps => {
  const access: ColumnAccessControl | undefined =
    new gated.modelType().getColumnAccessControlForAllColumns()[gated.column];

  const allowed: Array<Permission> =
    (requestType === DatabaseRequestType.Create
      ? access?.create
      : access?.update) || [];

  const permission: Permission = allowed.includes(Permission.ProjectOwner)
    ? Permission.ProjectOwner
    : (allowed[0] as Permission);

  return {
    userId: USER_ID,
    tenantId: PROJECT_ID,
    currentPlan: plan,
    isSubscriptionUnpaid: false,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: [
          {
            _type: "UserPermission",
            permission: permission,
            labelIds: [],
            isBlockPermission: false,
          },
        ],
      } as UserTenantAccessPermission,
    },
  };
};

// Whether someone may write the column at all (columns no one may write skip).
const isWritable: (
  gated: GatedColumn,
  requestType: DatabaseRequestType,
) => boolean = (
  gated: GatedColumn,
  requestType: DatabaseRequestType,
): boolean => {
  const access: ColumnAccessControl | undefined =
    new gated.modelType().getColumnAccessControlForAllColumns()[gated.column];

  const allowed: Array<Permission> | undefined =
    requestType === DatabaseRequestType.Create
      ? access?.create
      : access?.update;

  return Boolean(allowed && allowed.length > 0);
};

const getGate: (
  gated: GatedColumn,
  requestType: DatabaseRequestType,
) => PlanType | undefined = (
  gated: GatedColumn,
  requestType: DatabaseRequestType,
): PlanType | undefined => {
  return requestType === DatabaseRequestType.Create
    ? gated.billing.create
    : gated.billing.update;
};

// What the column check says about a write: "allowed", or its refusal.
const checkWrite: (input: {
  gated: GatedColumn;
  requestType: DatabaseRequestType;
  plan: PlanType;
  value: unknown;
}) => string = (input: {
  gated: GatedColumn;
  requestType: DatabaseRequestType;
  plan: PlanType;
  value: unknown;
}): string => {
  const data: Record<string, unknown> = {
    [input.gated.column]: input.value,
  };

  try {
    ColumnPermissions.checkDataColumnPermissions(
      input.gated.modelType,
      data as unknown as BaseModel,
      writerOnPlan(input.gated, input.requestType, input.plan),
      input.requestType,
    );

    return "allowed";
  } catch (err) {
    if (err instanceof PaymentRequiredException) {
      return err.message;
    }

    throw err;
  }
};

const refusalFor: (plan: PlanType) => string = (plan: PlanType): string => {
  return `This feature needs the ${plan} plan or above. Upgrade the project's plan in Project Settings > Billing and Invoices > Billing, then try again.`;
};

const savedPlanEnvironment: Record<string, string | undefined> = {};

beforeAll(() => {
  for (const key of Object.keys(process.env)) {
    if (key.startsWith("SUBSCRIPTION_PLAN_")) {
      savedPlanEnvironment[key] = process.env[key];
      delete process.env[key];
    }
  }

  Object.assign(process.env, PLAN_ENVIRONMENT);
});

afterAll(() => {
  for (const key of Object.keys(PLAN_ENVIRONMENT)) {
    delete process.env[key];
  }

  for (const [key, value] of Object.entries(savedPlanEnvironment)) {
    if (value !== undefined) {
      process.env[key] = value;
    }
  }
});

beforeEach(() => {
  setTestBillingEnabled(true);
  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  setTestBillingEnabled(false);
  jest.restoreAllMocks();
});

describe("the plan-gated columns", () => {
  test("the sweep finds them: the status page's, the dashboard's, the project's and every retention override", () => {
    const labels: Array<string> = GATED_COLUMNS.map(
      (gated: GatedColumn): string => {
        return gated.label;
      },
    );

    for (const expected of [
      "StatusPage.isReportEnabled",
      "StatusPage.isPublicStatusPage",
      "StatusPage.enableSmsSubscribers",
      "StatusPage.customJavaScript",
      "StatusPage.ipWhitelist",
      "Dashboard.isPublicDashboard",
      "Dashboard.ipWhitelist",
      "Project.requireSsoForLogin",
      "Project.enableAuditLogs",
      "Project.telemetryRetentionConfig",
      "Service.retainTelemetryDataForDays",
      "Form.ipWhitelist",
      // A list of related records, not a column (#13478).
      "StatusPage.forms",
    ]) {
      expect(labels).toContain(expected);
    }

    expect(GATED_COLUMNS.length).toBeGreaterThanOrEqual(60);
  });

  test.each(GATED_COLUMN_CASES)(
    "%s: its default is one the database holds too",
    (_label: string, gated: GatedColumn) => {
      /*
       * A list of related records: a many-to-many relation, whose records
       * sit in a join table, and no column of its own. Every record starts
       * with none there: that is its default, and it declares no other.
       */
      if (isListOfRelatedRecords(gated)) {
        expect([gated.label, findTypeOrmRelation(gated)?.relationType]).toEqual(
          [gated.label, "many-to-many"],
        );
        expect([gated.label, findTypeOrmColumn(gated)]).toEqual([
          gated.label,
          undefined,
        ]);
        expect([gated.label, gated.metadata.defaultValue]).toEqual([
          gated.label,
          undefined,
        ]);
        return;
      }

      const typeOrm: ColumnMetadataArgs = getTypeOrmColumn(gated);
      const defaultValue: unknown = gated.metadata.defaultValue;

      if (defaultValue === undefined || defaultValue === null) {
        // No default: nothing set is null, so the column must hold null.
        expect([gated.label, typeOrm.options.nullable]).toEqual([
          gated.label,
          true,
        ]);
        expect([gated.label, typeOrm.options.default]).toEqual([
          gated.label,
          undefined,
        ]);
        return;
      }

      // A declared default: the database writes the same one.
      expect([gated.label, typeOrm.options.default]).toEqual([
        gated.label,
        defaultValue,
      ]);
    },
  );

  test.each(GATED_COLUMN_CASES)(
    "%s: a boolean switch has a boolean default to go back to",
    (_label: string, gated: GatedColumn) => {
      if (gated.metadata.type !== TableColumnType.Boolean) {
        return;
      }

      expect([gated.label, typeof gated.metadata.defaultValue]).toEqual([
        gated.label,
        "boolean",
      ]);
    },
  );
});

describe("on OneUptime Cloud (billing on)", () => {
  describe.each([
    ["an update", DatabaseRequestType.Update],
    ["a create", DatabaseRequestType.Create],
  ])("%s", (_name: string, requestType: DatabaseRequestType) => {
    test.each(GATED_COLUMN_CASES)(
      "%s: back to its default on every plan",
      (_label: string, gated: GatedColumn) => {
        if (!isWritable(gated, requestType)) {
          return;
        }

        for (const value of getDefaultValues(gated)) {
          for (const plan of PLANS) {
            expect([
              gated.label,
              plan,
              value,
              checkWrite({ gated, requestType, plan, value }),
            ]).toEqual([gated.label, plan, value, "allowed"]);
          }
        }
      },
    );

    test.each(GATED_COLUMN_CASES)(
      "%s: switched on needs its plan, and below it is refused with the plan's name",
      (_label: string, gated: GatedColumn) => {
        if (!isWritable(gated, requestType)) {
          return;
        }

        const gate: PlanType | undefined = getGate(gated, requestType);
        const value: unknown = getFeatureValue(gated);

        expect(isPlanGatedColumnDefault(gated.metadata, value)).toBe(false);

        for (const plan of PLANS) {
          const isIncluded: boolean = !gate || isPlanAtLeast(gate, plan);

          expect([
            gated.label,
            plan,
            checkWrite({ gated, requestType, plan, value }),
          ]).toEqual([
            gated.label,
            plan,
            isIncluded ? "allowed" : refusalFor(gate as PlanType),
          ]);
        }
      },
    );
  });

  test("a write that turns one feature off and another on is refused: the exception is per column, not per write", () => {
    const data: StatusPage = new StatusPage();
    data.isReportEnabled = false;
    data.enableSmsSubscribers = true;

    expect(() => {
      ColumnPermissions.checkDataColumnPermissions(
        StatusPage,
        data,
        writerOnPlan(
          GATED_COLUMNS.find((gated: GatedColumn): boolean => {
            return gated.label === "StatusPage.isReportEnabled";
          }) as GatedColumn,
          DatabaseRequestType.Update,
          PlanType.Free,
        ),
        DatabaseRequestType.Update,
      );
    }).toThrow(new PaymentRequiredException(refusalFor(PlanType.Growth)));
  });

  test("turning several features off in one write is allowed on Free: reports, SMS subscribers, labels and custom code", () => {
    const data: StatusPage = new StatusPage();
    data.isReportEnabled = false;
    data.enableSmsSubscribers = false;
    data.showIncidentLabelsOnStatusPage = false;
    data.customJavaScript = "";
    data.headerHTML = null as unknown as string;
    data.isPublicStatusPage = true;
    data.hidePoweredByOneUptimeBranding = false;

    expect(() => {
      ColumnPermissions.checkDataColumnPermissions(
        StatusPage,
        data,
        writerOnPlan(
          GATED_COLUMNS.find((gated: GatedColumn): boolean => {
            return gated.label === "StatusPage.isReportEnabled";
          }) as GatedColumn,
          DatabaseRequestType.Update,
          PlanType.Free,
        ),
        DatabaseRequestType.Update,
      );
    }).not.toThrow();
  });

  test("the two cases the report named: email reports off, and a public dashboard private again, on Free", () => {
    const reportsOff: GatedColumn = GATED_COLUMNS.find(
      (gated: GatedColumn): boolean => {
        return gated.label === "StatusPage.isReportEnabled";
      },
    ) as GatedColumn;
    const dashboardPrivate: GatedColumn = GATED_COLUMNS.find(
      (gated: GatedColumn): boolean => {
        return gated.label === "Dashboard.isPublicDashboard";
      },
    ) as GatedColumn;

    for (const gated of [reportsOff, dashboardPrivate]) {
      expect(
        checkWrite({
          gated,
          requestType: DatabaseRequestType.Update,
          plan: PlanType.Free,
          value: false,
        }),
      ).toBe("allowed");
      expect(
        checkWrite({
          gated,
          requestType: DatabaseRequestType.Update,
          plan: PlanType.Free,
          value: true,
        }),
      ).toBe(refusalFor(PlanType.Growth));
    }

    expect(new Dashboard().getTableColumnMetadata("isPublicDashboard")).toEqual(
      expect.objectContaining({ defaultValue: false }),
    );
    expect(new Project().getTableColumnMetadata("requireSsoForLogin")).toEqual(
      expect.objectContaining({ defaultValue: false }),
    );
  });

  /*
   * The first plan-gated list of related records (#13478): a project below
   * Growth - a trial ended, a move to a lower plan - takes its status page's
   * forms off, and cannot attach one. The Forms card writes the whole list,
   * the empty one once the last form goes; an update that takes the last
   * entry off its list (listChanges) is checked as that same write.
   */
  test("a status page's forms: on Free every form comes off (an update) or none is attached (a create), and attaching one needs Growth", () => {
    const forms: GatedColumn | undefined = GATED_COLUMNS.find(
      (gated: GatedColumn): boolean => {
        return gated.label === "StatusPage.forms";
      },
    );

    expect(forms).toBeDefined();

    for (const requestType of [
      DatabaseRequestType.Update,
      DatabaseRequestType.Create,
    ]) {
      for (const value of [[], null]) {
        expect([
          requestType,
          value,
          checkWrite({
            gated: forms!,
            requestType,
            plan: PlanType.Free,
            value,
          }),
        ]).toEqual([requestType, value, "allowed"]);
      }

      const oneAttached: Array<string> = [ATTACHED_RECORD_ID.toString()];

      expect(
        checkWrite({
          gated: forms!,
          requestType,
          plan: PlanType.Free,
          value: oneAttached,
        }),
      ).toBe(refusalFor(PlanType.Growth));
      expect(
        checkWrite({
          gated: forms!,
          requestType,
          plan: PlanType.Growth,
          value: oneAttached,
        }),
      ).toBe("allowed");
    }
  });
});

describe("on a self-hosted install (billing off)", () => {
  test.each(GATED_COLUMN_CASES)(
    "%s: no plan is asked, either way",
    (_label: string, gated: GatedColumn) => {
      setTestBillingEnabled(false);

      if (!isWritable(gated, DatabaseRequestType.Update)) {
        return;
      }

      for (const value of [
        ...getDefaultValues(gated),
        getFeatureValue(gated),
      ]) {
        expect([
          gated.label,
          value,
          checkWrite({
            gated,
            requestType: DatabaseRequestType.Update,
            plan: PlanType.Free,
            value,
          }),
        ]).toEqual([gated.label, value, "allowed"]);
      }
    },
  );
});

describe("analytics models", () => {
  test("carry no column-level plan gates today", () => {
    const gated: Array<string> = [];

    for (const modelType of AllAnalyticsModelTypes) {
      const model: AnalyticsBaseModel = new modelType();

      for (const column of model.getTableColumns()) {
        if (column.billingAccessControl) {
          gated.push(`${modelType.name}.${column.key}`);
        }
      }
    }

    /*
     * The first one is covered by the analytics column check's turn-off
     * rule, pinned below; add it to the sweep above when it comes.
     */
    expect(gated).toEqual([]);
  });

  /*
   * A model made for the test, as an analytics model with plan-gated
   * columns would be: a switch, a text column with no default, and a
   * number with one - each gated to Growth for creates and updates.
   */
  const GROWTH_GATED: ColumnBillingAccessControl = {
    read: PlanType.Free,
    create: PlanType.Growth,
    update: PlanType.Growth,
  };

  const OWNER_WRITES: ColumnAccessControl = {
    create: [Permission.ProjectOwner],
    read: [Permission.ProjectOwner],
    update: [Permission.ProjectOwner],
  };

  class GatedAnalyticsRow extends AnalyticsBaseModel {
    public constructor() {
      super({
        tableName: "GatedAnalyticsRowForTest",
        singularName: "Gated Row",
        pluralName: "Gated Rows",
        accessControl: {
          create: [Permission.ProjectOwner],
          read: [Permission.ProjectOwner],
          update: [Permission.ProjectOwner],
          delete: [Permission.ProjectOwner],
        },
        tableColumns: [
          new AnalyticsTableColumn({
            key: "projectId",
            title: "Project ID",
            description: "The project",
            required: true,
            isTenantId: true,
            type: AnalyticsTableColumnType.ObjectID,
            accessControl: OWNER_WRITES,
          }),
          new AnalyticsTableColumn({
            key: "isPinned",
            title: "Pinned",
            description: "A paid switch",
            required: false,
            type: AnalyticsTableColumnType.Boolean,
            defaultValue: false,
            billingAccessControl: GROWTH_GATED,
            accessControl: OWNER_WRITES,
          }),
          new AnalyticsTableColumn({
            key: "note",
            title: "Note",
            description: "Paid text, nothing by default",
            required: false,
            type: AnalyticsTableColumnType.Text,
            billingAccessControl: GROWTH_GATED,
            accessControl: OWNER_WRITES,
          }),
          new AnalyticsTableColumn({
            key: "keepDays",
            title: "Keep days",
            description: "A paid number with a default",
            required: false,
            type: AnalyticsTableColumnType.Number,
            defaultValue: 15,
            billingAccessControl: GROWTH_GATED,
            accessControl: OWNER_WRITES,
          }),
        ],
        primaryKeys: ["projectId"],
        sortKeys: ["projectId"],
        partitionKey: "projectId",
      });
    }
  }

  const ownerOn: (plan: PlanType) => DatabaseCommonInteractionProps = (
    plan: PlanType,
  ): DatabaseCommonInteractionProps => {
    return {
      userId: USER_ID,
      tenantId: PROJECT_ID,
      currentPlan: plan,
      isSubscriptionUnpaid: false,
      userTenantAccessPermission: {
        [PROJECT_ID.toString()]: {
          _type: "UserTenantAccessPermission",
          projectId: PROJECT_ID,
          permissions: [
            {
              _type: "UserPermission",
              permission: Permission.ProjectOwner,
              labelIds: [],
              isBlockPermission: false,
            },
          ],
        } as UserTenantAccessPermission,
      },
    };
  };

  // What the analytics column check says about a write: "allowed", or its refusal.
  const checkAnalyticsWrite: (input: {
    requestType: DatabaseRequestType;
    plan: PlanType;
    data: Record<string, unknown>;
  }) => string = (input: {
    requestType: DatabaseRequestType;
    plan: PlanType;
    data: Record<string, unknown>;
  }): string => {
    try {
      (
        AnalyticsModelPermission as unknown as {
          checkDataColumnPermissions: (
            modelType: { new (): AnalyticsBaseModel },
            data: AnalyticsBaseModel,
            props: DatabaseCommonInteractionProps,
            requestType: DatabaseRequestType,
          ) => void;
        }
      ).checkDataColumnPermissions(
        GatedAnalyticsRow,
        // The record, as the API reads it from a request.
        AnalyticsBaseModel.fromJSON(
          input.data as JSONObject,
          GatedAnalyticsRow,
        ) as AnalyticsBaseModel,
        ownerOn(input.plan),
        input.requestType,
      );

      return "allowed";
    } catch (err) {
      if (err instanceof PaymentRequiredException) {
        return err.message;
      }

      throw err;
    }
  };

  const WRITES: Array<DatabaseRequestType> = [
    DatabaseRequestType.Create,
    DatabaseRequestType.Update,
  ];

  test.each(WRITES)(
    "%s: putting a gated column back to its default needs no plan",
    (requestType: DatabaseRequestType) => {
      for (const data of [
        { isPinned: false },
        { note: null },
        { note: "" },
        { keepDays: 15 },
        /*
         * A number sent as a string is read as the number
         * (CommonModel.setColumnValue), so the record holds the default.
         */
        { keepDays: "15" },
        { isPinned: false, note: "", keepDays: 15 },
      ]) {
        expect([
          data,
          checkAnalyticsWrite({ requestType, plan: PlanType.Free, data }),
        ]).toEqual([data, "allowed"]);
      }
    },
  );

  test.each(WRITES)(
    "%s: anything else written to it needs the plan, and says which",
    (requestType: DatabaseRequestType) => {
      for (const data of [
        { isPinned: true },
        { note: "pinned for the review" },
        { keepDays: 30 },
        // Another type, or a blank where nothing is expected, is no default.
        { isPinned: "false" },
        { note: " " },
        // One switched on among defaults: the write needs the plan.
        { isPinned: false, keepDays: 30 },
      ]) {
        expect([
          data,
          checkAnalyticsWrite({ requestType, plan: PlanType.Free, data }),
        ]).toEqual([data, refusalFor(PlanType.Growth)]);
      }
    },
  );

  test.each(WRITES)(
    "%s: on the plan, anything goes",
    (requestType: DatabaseRequestType) => {
      for (const plan of [PlanType.Growth, PlanType.Scale]) {
        expect(
          checkAnalyticsWrite({
            requestType,
            plan,
            data: { isPinned: true, note: "x", keepDays: 30 },
          }),
        ).toBe("allowed");
      }
    },
  );

  test("billing off (self-hosted): nothing is refused", () => {
    setTestBillingEnabled(false);

    expect(
      checkAnalyticsWrite({
        requestType: DatabaseRequestType.Update,
        plan: PlanType.Free,
        data: { isPinned: true, keepDays: 30 },
      }),
    ).toBe("allowed");
  });

  test("the analytics rule reads a column as the database rule does", () => {
    const column: (
      type: AnalyticsTableColumnType,
      defaultValue?: unknown,
    ) => AnalyticsTableColumn = (
      type: AnalyticsTableColumnType,
      defaultValue?: unknown,
    ): AnalyticsTableColumn => {
      return new AnalyticsTableColumn({
        key: "x",
        title: "X",
        description: "X",
        required: false,
        type,
        defaultValue: defaultValue as never,
      });
    };

    // A switch with no default is off when false or nothing.
    expect(
      isAnalyticsPlanGatedColumnDefault(
        column(AnalyticsTableColumnType.Boolean),
        false,
      ),
    ).toBe(true);
    expect(
      isAnalyticsPlanGatedColumnDefault(
        column(AnalyticsTableColumnType.Boolean),
        true,
      ),
    ).toBe(false);
    // Text with no default: nothing, or the empty string.
    expect(
      isAnalyticsPlanGatedColumnDefault(
        column(AnalyticsTableColumnType.Text),
        "",
      ),
    ).toBe(true);
    // A number with no default: only nothing - an empty string is no number.
    expect(
      isAnalyticsPlanGatedColumnDefault(
        column(AnalyticsTableColumnType.Number),
        "",
      ),
    ).toBe(false);
    expect(
      isAnalyticsPlanGatedColumnDefault(
        column(AnalyticsTableColumnType.Number),
        null,
      ),
    ).toBe(true);
    // A declared default, exactly; JSON in any key order.
    expect(
      isAnalyticsPlanGatedColumnDefault(
        column(AnalyticsTableColumnType.JSON, { a: 1, b: 2 }),
        { b: 2, a: 1 },
      ),
    ).toBe(true);
    expect(
      isAnalyticsPlanGatedColumnDefault(
        column(AnalyticsTableColumnType.Number, 15),
        16,
      ),
    ).toBe(false);
    // A value not written is never the default; nor is a column with no metadata.
    expect(
      isAnalyticsPlanGatedColumnDefault(
        column(AnalyticsTableColumnType.Boolean, false),
        undefined,
      ),
    ).toBe(false);
    expect(isAnalyticsPlanGatedColumnDefault(null, false)).toBe(false);
  });
});

describe("table-level plan gates name the plan the operation needs", () => {
  test("a team (created on Scale, edited on Growth): editing it on Free asks for Growth, not Scale", () => {
    const team: Team = new Team();

    expect(team.createBillingPlan).toBe(PlanType.Scale);
    expect(team.updateBillingPlan).toBe(PlanType.Growth);

    const props: DatabaseCommonInteractionProps = {
      userId: USER_ID,
      tenantId: PROJECT_ID,
      currentPlan: PlanType.Free,
      isSubscriptionUnpaid: false,
    };

    expect(() => {
      BillingPermissions.checkBillingPermissions(
        Team,
        props,
        DatabaseRequestType.Update,
      );
    }).toThrow(new PaymentRequiredException(refusalFor(PlanType.Growth)));

    expect(() => {
      BillingPermissions.checkBillingPermissions(
        Team,
        props,
        DatabaseRequestType.Create,
      );
    }).toThrow(new PaymentRequiredException(refusalFor(PlanType.Scale)));
  });

  /*
   * Creates and updates. What a project may still do with the records a
   * table holds below its plans - read them, switch them off, delete them -
   * is swept table by table in PlanGatedTableLeftovers.test.ts.
   */
  test("every gated create and update of every model is refused below its own plan, naming it", () => {
    const operations: Array<
      [DatabaseRequestType, (model: BaseModel) => PlanType | null]
    > = [
      [
        DatabaseRequestType.Create,
        (model: BaseModel): PlanType | null => {
          return model.getCreateBillingPlan();
        },
      ],
      [
        DatabaseRequestType.Update,
        (model: BaseModel): PlanType | null => {
          return model.getUpdateBillingPlan();
        },
      ],
    ];

    let checked: number = 0;

    for (const modelType of AllModelTypes) {
      const model: BaseModel = new modelType();

      for (const [operation, getPlan] of operations) {
        const plan: PlanType | null = getPlan(model);

        if (!plan || plan === PlanType.Free) {
          continue;
        }

        const props: DatabaseCommonInteractionProps = {
          userId: USER_ID,
          tenantId: PROJECT_ID,
          currentPlan: PlanType.Free,
          isSubscriptionUnpaid: false,
        };

        let message: string = "allowed";

        try {
          BillingPermissions.checkBillingPermissions(
            modelType,
            props,
            operation,
          );
        } catch (err) {
          message = (err as Error).message;
        }

        expect([modelType.name, operation, message]).toEqual([
          modelType.name,
          operation,
          refusalFor(plan),
        ]);

        checked++;
      }
    }

    expect(checked).toBeGreaterThan(100);
  });

  test("reads and deletes of the records a table holds follow the leftovers rule: reads of configuration that keeps working, deletes except where one gives more", () => {
    const props: DatabaseCommonInteractionProps = {
      userId: USER_ID,
      tenantId: PROJECT_ID,
      currentPlan: PlanType.Free,
      isSubscriptionUnpaid: false,
    };

    let checked: number = 0;

    for (const modelType of AllModelTypes) {
      const model: BaseModel = new modelType();

      for (const [operation, plan] of [
        [DatabaseRequestType.Read, model.getReadBillingPlan()],
        [DatabaseRequestType.Delete, model.getDeleteBillingPlan()],
      ] as Array<[DatabaseRequestType, PlanType | null]>) {
        if (!plan || plan === PlanType.Free) {
          continue;
        }

        let message: string = "allowed";

        try {
          BillingPermissions.checkBillingPermissions(
            modelType,
            props,
            operation,
          );
        } catch (err) {
          message = (err as Error).message;
        }

        const staysGated: boolean =
          operation === DatabaseRequestType.Read
            ? !model.readableBelowPlan
            : Boolean(model.deleteStaysGated);

        expect([modelType.name, operation, message]).toEqual([
          modelType.name,
          operation,
          staysGated ? refusalFor(plan) : "allowed",
        ]);

        checked++;
      }
    }

    expect(checked).toBeGreaterThan(50);
  });
});
