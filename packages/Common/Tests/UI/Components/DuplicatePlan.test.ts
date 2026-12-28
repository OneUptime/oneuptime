import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * What a plan says of the copies made by it (DuplicatePlan): the columns
 * they are given, the name they are asked for, and which of their parts the
 * person who makes one may copy.
 */

let mockPermissions: Array<Permission> = [];
let mockPlan: PlanType | null = null;

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return mockPermissions;
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<Permission> } => {
        return { globalPermissions: mockPermissions };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentPlan: (): PlanType | null => {
        return mockPlan;
      },
      getCurrentProjectId: (): null => {
        return null;
      },
    },
  };
});

import Monitor from "../../../Models/DatabaseModels/Monitor";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import RunbookVariable from "../../../Models/DatabaseModels/RunbookVariable";
import Workflow from "../../../Models/DatabaseModels/Workflow";
import { PlanType } from "../../../Types/Billing/SubscriptionPlan";
import { getRequiredUniqueNameTakenRefusal } from "../../../Types/Database/UniqueName";
import Permission from "../../../Types/Permission";
import {
  DuplicatePart,
  getCopiedColumns,
  getCopyNameField,
  getPartsForThisPerson,
} from "../../../UI/Components/DuplicateModel/DuplicatePlan";
import { ModelField } from "../../../UI/Components/Forms/ModelForm";
import PermissionGate from "../../../UI/Utils/PermissionGate";

// Free < Growth < Scale, as an installation with billing names its plans.
const PLAN_ENV: Record<string, string> = {
  SUBSCRIPTION_PLAN_BASIC: "Free,basic-monthly,basic-yearly,0,0,1,0",
  SUBSCRIPTION_PLAN_GROWTH: "Growth,growth-monthly,growth-yearly,22,20,2,14",
  SUBSCRIPTION_PLAN_SCALE: "Scale,scale-monthly,scale-yearly,99,84,3,14",
};

beforeEach(() => {
  mockPermissions = [Permission.ProjectOwner];
  mockPlan = null;
  PermissionGate.clearPermissionPropsCache();
});

beforeAll(() => {
  Object.assign(process.env, PLAN_ENV);
});

afterAll(() => {
  for (const key of Object.keys(PLAN_ENV)) {
    delete process.env[key];
  }
});

describe("the columns a copy is given", () => {
  test("are a record's settings, without a plan having to name them", () => {
    expect(getCopiedColumns(Monitor)).toEqual(
      expect.arrayContaining([
        "name",
        "monitorSteps",
        "minimumProbeAgreement",
        "dependsOnMonitors",
        "keepMonitoringDuringIncidents",
      ]),
    );
  });

  test("are not those its plan leaves out", () => {
    expect(getCopiedColumns(Workflow)).toContain("isEnabled");
    expect(getCopiedColumns(Workflow, ["isEnabled"])).not.toContain(
      "isEnabled",
    );
  });

  test.each([
    // OneUptime's own: the record's id and dates, its project, who made it.
    "_id",
    "createdAt",
    "projectId",
    "project",
    "createdByUserId",
    // Whether a record is put away is no setting of it.
    "isArchived",
    // Made from the copy's own name.
    "slug",
    // Moved on by OneUptime from its first value.
    "currentMonitorStatusId",
  ])("never have %s, which OneUptime gives every record", (column: string) => {
    expect(getCopiedColumns(Monitor)).not.toContain(column);
  });

  test("name a record of another kind by its id alone, not a second time by the record", () => {
    const columns: Array<string> = getCopiedColumns(
      OnCallDutyPolicyEscalationRule,
    );

    expect(columns).toContain("onCallDutyPolicyId");
    expect(columns).not.toContain("onCallDutyPolicy");
  });
});

describe("the name a copy is asked for", () => {
  const field: ModelField<Monitor> =
    getCopyNameField<Monitor>("New Monitor Name");

  test("is the record's name, and has to be given", () => {
    expect(field.field).toEqual({ name: true });
    expect(field.title).toBe("New Monitor Name");
    expect(field.required).toBe(true);
  });

  test("shows under it that another record has it, and no other refusal", () => {
    expect(
      field.ownsServerError?.(
        getRequiredUniqueNameTakenRefusal({
          kindLabel: "Monitor",
          name: "Shop 2",
          isArchived: false,
        }),
      ),
    ).toBe(true);
    expect(field.ownsServerError?.("Please upgrade your plan.")).toBe(false);
  });
});

describe("the parts a person's copy gets", () => {
  const VARIABLES: DuplicatePart = {
    modelType: RunbookVariable,
    recordColumn: "runbookId",
  };
  const VARIABLES_OR_SAID: DuplicatePart = {
    ...VARIABLES,
    staysWhenNotAllowed: "Its variables stay there too.",
  };

  // A person who may make runbooks, and not read or add their variables.
  function mayNotCopyVariables(): void {
    mockPermissions = [Permission.CreateRunbook, Permission.ReadRunbook];
    PermissionGate.clearPermissionPropsCache();
  }

  test("are all of them for a person who may copy them", () => {
    expect(getPartsForThisPerson([VARIABLES_OR_SAID])).toEqual({
      copied: [VARIABLES_OR_SAID],
      staying: [],
    });
  });

  test("are without one the person may not copy, when the plan says so in words", () => {
    mayNotCopyVariables();

    expect(getPartsForThisPerson([VARIABLES_OR_SAID])).toEqual({
      copied: [],
      staying: [VARIABLES_OR_SAID],
    });
  });

  test("still have it when the plan has no words for it: that copy is refused, not made without it", () => {
    mayNotCopyVariables();

    expect(getPartsForThisPerson([VARIABLES])).toEqual({
      copied: [VARIABLES],
      staying: [],
    });
  });

  test("are without a kind of record the project's plan does not include", () => {
    mockPlan = PlanType.Free;

    expect(getPartsForThisPerson([VARIABLES])).toEqual({
      copied: [],
      staying: [],
    });
    expect(getPartsForThisPerson([VARIABLES_OR_SAID])).toEqual({
      copied: [],
      staying: [VARIABLES_OR_SAID],
    });
  });

  test("have it on the plan that includes it", () => {
    mockPlan = PlanType.Growth;

    expect(getPartsForThisPerson([VARIABLES]).copied).toEqual([VARIABLES]);
  });
});
