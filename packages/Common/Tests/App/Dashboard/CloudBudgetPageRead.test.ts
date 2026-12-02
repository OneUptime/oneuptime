import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHAT A BUDGET'S PAGE READS OF THE BUDGET, AS EACH OF ITS READERS MAY
 * (#11628).
 *
 * Cloud > Budgets > a budget says, under Alert At, which thresholds it
 * passed this period: from its alerts' state, CloudBudget.alertState.
 * OneUptime kept that state to itself - nobody but a master admin might
 * read it - and the server refuses a whole read that selects a column its
 * reader may not read (SelectPermission). Asked of every reader, the page
 * was an error for each of them; asked only of who might read it (#11614),
 * the line showed to master admins alone. Every reader of the budget reads
 * it now, as they read its spend, and the page asks each of them for it.
 * The server's own select check weighs the page's read as each reader of a
 * budget, and the old rule, put back, shows the refusal it made.
 */

let isMasterAdminForTest: boolean = false;

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return isMasterAdminForTest;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

import {
  CLOUD_BUDGET_PAGE_SELECT,
  getCloudBudgetPassedThresholds,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Budgets/CloudBudgetReads";
import CloudBudget from "../../../Models/DatabaseModels/CloudBudget";
import ColumnRefusalMessage from "../../../Server/Types/Database/Permissions/ColumnRefusalMessage";
import SelectPermission from "../../../Server/Types/Database/Permissions/SelectPermission";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import PermissionUtil from "../../../UI/Utils/Permission";
import { keepProjectPermissionsInTab } from "../../Helpers/TabProjectPermissions";
import { getJestSpyOn } from "../../Spy";

const PROJECT_ID: ObjectID = new ObjectID(
  "7c000000-0000-4000-8000-0000000cb0d6",
);

const ALERT_STATE_COLUMN: string = "alertState";

// What every person signed in holds, whatever their teams say.
const SIGNED_IN: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];

const rowsOf: (permissions: Array<Permission>) => Array<UserPermission> = (
  permissions: Array<Permission>,
): Array<UserPermission> => {
  return permissions.map((permission: Permission): UserPermission => {
    return {
      _type: "UserPermission",
      permission: permission,
      labelIds: [],
      isBlockPermission: false,
    };
  });
};

// The reader as the server weighs them.
const serverProps: (
  permissions: Array<Permission>,
) => DatabaseCommonInteractionProps = (
  permissions: Array<Permission>,
): DatabaseCommonInteractionProps => {
  const tenantPermission: UserTenantAccessPermission = {
    _type: "UserTenantAccessPermission",
    projectId: PROJECT_ID,
    permissions: rowsOf([...permissions, ...SIGNED_IN]),
  };

  return {
    userId: ObjectID.generate(),
    tenantId: PROJECT_ID,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: tenantPermission,
    },
  };
};

// The reader as their browser keeps them: what the API's permission headers leave.
const keepInBrowser: (permissions: Array<Permission>) => void = (
  permissions: Array<Permission>,
): void => {
  PermissionUtil.setGlobalPermissions({
    _type: "UserGlobalAccessPermission",
    globalPermissions: SIGNED_IN,
    projectIds: [PROJECT_ID],
  });
  keepProjectPermissionsInTab({
    _type: "UserTenantAccessPermission",
    projectId: PROJECT_ID,
    permissions: rowsOf(permissions),
  });
};

/*
 * The alerts' state kept to OneUptime, as it was before #11628, wherever
 * the rule is read: the server's checks and the browser's gate alike.
 */
const keepAlertStateToOneUptime: () => void = (): void => {
  const columnsOf: () => Dictionary<ColumnAccessControl> =
    CloudBudget.prototype.getColumnAccessControlForAllColumns;

  getJestSpyOn(
    CloudBudget.prototype,
    "getColumnAccessControlForAllColumns",
  ).mockImplementation(function (
    this: CloudBudget,
  ): Dictionary<ColumnAccessControl> {
    const columns: Dictionary<ColumnAccessControl> = columnsOf.call(this);

    return {
      ...columns,
      [ALERT_STATE_COLUMN]: {
        ...(columns[ALERT_STATE_COLUMN] as ColumnAccessControl),
        read: [],
      },
    };
  } as never);
};

// Every reader a budget's table lets in, each by the one permission that does.
const BUDGET_READERS: Array<Permission> = Array.from(
  new Set(new CloudBudget().getReadPermissions()),
);

beforeEach(() => {
  isMasterAdminForTest = false;
  localStorage.clear();
  sessionStorage.clear();
  PermissionGate.clearPermissionPropsCache();
});

afterEach(() => {
  jest.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

describe("a budget's page, read as each of its readers", () => {
  test("what the page reads of every reader names the alerts' state, beside the budget's settings and spend", () => {
    expect(CLOUD_BUDGET_PAGE_SELECT).toMatchObject({
      name: true,
      alertThresholds: true,
      spentThisPeriod: true,
      projectedThisPeriod: true,
      [ALERT_STATE_COLUMN]: true,
    });
  });

  test("the alerts' state is read by whoever reads the budget's spend: the same list", () => {
    const budget: CloudBudget = new CloudBudget();

    expect(budget.getColumnAccessControlFor(ALERT_STATE_COLUMN)?.read).toEqual(
      budget.getColumnAccessControlFor("spentThisPeriod")?.read,
    );
    expect(
      [
        ...(budget.getColumnAccessControlFor(ALERT_STATE_COLUMN)?.read || []),
      ].sort(),
    ).toEqual([...BUDGET_READERS].sort());
  });

  test.each(BUDGET_READERS)(
    "a reader with %s is answered the page's read, the alerts' state among it: the server reads every column of it to them",
    (reader: Permission) => {
      expect(() => {
        SelectPermission.checkSelectPermission(
          CloudBudget,
          CLOUD_BUDGET_PAGE_SELECT as never,
          serverProps([reader]),
        );
      }).not.toThrow();
    },
  );

  test.each(BUDGET_READERS)(
    "with the alerts' state kept to OneUptime, as before #11628, the page's read is refused a reader with %s - in the server's own words",
    (reader: Permission) => {
      keepAlertStateToOneUptime();

      expect(() => {
        SelectPermission.checkSelectPermission(
          CloudBudget,
          CLOUD_BUDGET_PAGE_SELECT as never,
          serverProps([reader]),
        );
      }).toThrow(
        ColumnRefusalMessage.getSelectRefusal({
          column: ALERT_STATE_COLUMN,
          permissions:
            new CloudBudget().getColumnAccessControlFor(ALERT_STATE_COLUMN)
              ?.read || [],
        }),
      );
    },
  );

  test.each(BUDGET_READERS)(
    "a reader with %s may read it in their browser too: the gate every other read asks says so",
    (reader: Permission) => {
      keepInBrowser([reader]);

      expect(PermissionGate.hasPermissionSnapshot()).toBe(true);
      expect(
        PermissionGate.canReadColumn(new CloudBudget(), ALERT_STATE_COLUMN),
      ).toBe(true);
    },
  );
});

describe("the thresholds a budget passed this period, as the page says them", () => {
  const budgetWith: (alertState: unknown) => CloudBudget = (
    alertState: unknown,
  ): CloudBudget => {
    const budget: CloudBudget = new CloudBudget();

    budget.alertState = alertState as JSONObject;

    return budget;
  };

  test("until the page knows the period it shows, nothing is said of them - not that none passed", () => {
    for (const windowKey of [null, undefined, ""]) {
      expect(
        getCloudBudgetPassedThresholds({
          budget: budgetWith({ month: "2026-11", thresholds: [80] }),
          windowKey: windowKey,
        }),
      ).toBeNull();
    }
  });

  test("of the period the page shows: the thresholds it passed, or none", () => {
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith({ month: "2026-11", thresholds: [50, 80] }),
        windowKey: "2026-11",
      }),
    ).toEqual([50, 80]);
    // A quarter's window is named as the evaluator names it.
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith({ month: "2026-10/3", thresholds: [100] }),
        windowKey: "2026-10/3",
      }),
    ).toEqual([100]);
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith(undefined),
        windowKey: "2026-11",
      }),
    ).toEqual([]);
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith({ month: "2026-11", thresholds: "80" }),
        windowKey: "2026-11",
      }),
    ).toEqual([]);
  });

  test("a state of another period - the last one's, before the budget is next checked - passed none of this one's yet", () => {
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith({ month: "2026-10", thresholds: [50, 80, 100] }),
        windowKey: "2026-11",
      }),
    ).toEqual([]);
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith({ thresholds: [80] }),
        windowKey: "2026-11",
      }),
    ).toEqual([]);
  });

  test("anything but a percent in the list is left out", () => {
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith({
          month: "2026-11",
          thresholds: [50, "80", null, 100],
        }),
        windowKey: "2026-11",
      }),
    ).toEqual([50, 100]);
  });
});
