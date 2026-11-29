import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHAT A BUDGET'S PAGE READS OF THE BUDGET, AS EACH OF ITS READERS MAY.
 *
 * Cloud > Budgets > a budget read the budget with its alerts' state, for
 * the thresholds it passed this period. OneUptime keeps that state to
 * itself - nobody but a master admin may read CloudBudget.alertState - and
 * the server refuses a whole read that selects a column its reader may not
 * read (SelectPermission), so the page was an error for every reader of
 * the budget. It reads the state only for a reader who may read it now
 * (PermissionGate.canReadColumn), and says nothing of the passed
 * thresholds otherwise, rather than that none passed. The server's own
 * select check weighs the page's read as each reader of a budget.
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
  CLOUD_BUDGET_ALERT_STATE_COLUMN,
  CLOUD_BUDGET_PAGE_SELECT,
  getCloudBudgetPassedThresholds,
  readsCloudBudgetPassedThresholds,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Budgets/CloudBudgetReads";
import CloudBudget from "../../../Models/DatabaseModels/CloudBudget";
import ColumnRefusalMessage from "../../../Server/Types/Database/Permissions/ColumnRefusalMessage";
import SelectPermission from "../../../Server/Types/Database/Permissions/SelectPermission";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import PermissionUtil from "../../../UI/Utils/Permission";
import { keepProjectPermissionsInTab } from "../../Helpers/TabProjectPermissions";

const PROJECT_ID: ObjectID = new ObjectID(
  "7c000000-0000-4000-8000-0000000cb0d6",
);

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

// Every reader a budget's table lets in, each by the one permission that does.
const BUDGET_READERS: Array<Permission> = Array.from(
  new Set(new CloudBudget().getReadPermissions()),
);

// The page's read for a reader, as it goes out.
const pageSelectFor: (readsPassed: boolean) => JSONObject = (
  readsPassed: boolean,
): JSONObject => {
  return {
    ...CLOUD_BUDGET_PAGE_SELECT,
    ...(readsPassed ? { [CLOUD_BUDGET_ALERT_STATE_COLUMN]: true } : {}),
  };
};

beforeEach(() => {
  isMasterAdminForTest = false;
  localStorage.clear();
  sessionStorage.clear();
  PermissionGate.clearPermissionPropsCache();
});

afterEach(() => {
  localStorage.clear();
  sessionStorage.clear();
});

describe("a budget's page, read as each of its readers", () => {
  test("what the page reads of every reader never names the alerts' state", () => {
    expect(Object.keys(CLOUD_BUDGET_PAGE_SELECT)).not.toContain(
      CLOUD_BUDGET_ALERT_STATE_COLUMN,
    );
    expect(CLOUD_BUDGET_PAGE_SELECT).toMatchObject({
      name: true,
      alertThresholds: true,
      spentThisPeriod: true,
      projectedThisPeriod: true,
    });
  });

  test.each(BUDGET_READERS)(
    "a reader with %s is answered the page's read: the server reads every column of it to them",
    (reader: Permission) => {
      expect(() => {
        SelectPermission.checkSelectPermission(
          CloudBudget,
          pageSelectFor(false) as never,
          serverProps([reader]),
        );
      }).not.toThrow();
    },
  );

  test.each(BUDGET_READERS)(
    "the page's read with the alerts' state, as it went out before, is refused a reader with %s - in the server's own words",
    (reader: Permission) => {
      expect(() => {
        SelectPermission.checkSelectPermission(
          CloudBudget,
          pageSelectFor(true) as never,
          serverProps([reader]),
        );
      }).toThrow(
        ColumnRefusalMessage.getSelectRefusal({
          column: CLOUD_BUDGET_ALERT_STATE_COLUMN,
          permissions:
            new CloudBudget().getColumnAccessControlFor(
              CLOUD_BUDGET_ALERT_STATE_COLUMN,
            )?.read || [],
        }),
      );
    },
  );

  test.each(BUDGET_READERS)(
    "a reader with %s is never asked for the alerts' state: their browser says they may not read it",
    (reader: Permission) => {
      keepInBrowser([reader]);

      expect(PermissionGate.hasPermissionSnapshot()).toBe(true);
      expect(readsCloudBudgetPassedThresholds()).toBe(false);
    },
  );

  test("until the permission snapshot lands, the state is not asked for either", () => {
    expect(PermissionGate.hasPermissionSnapshot()).toBe(false);
    expect(readsCloudBudgetPassedThresholds()).toBe(false);
  });

  test("a master admin, who reads every column, is asked for it", () => {
    isMasterAdminForTest = true;

    expect(readsCloudBudgetPassedThresholds()).toBe(true);
  });
});

describe("the thresholds a budget passed this period, as the page says them", () => {
  const budgetWith: (alertState: unknown) => CloudBudget = (
    alertState: unknown,
  ): CloudBudget => {
    const budget: CloudBudget = new CloudBudget();

    budget.alertState = alertState as JSONObject;

    return budget;
  };

  test("not read: nothing is said of them - not that none passed", () => {
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith({ thresholds: [80] }),
        isAlertStateRead: false,
      }),
    ).toBeNull();
  });

  test("read: the thresholds it passed, or none", () => {
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith({ month: "2026-11", thresholds: [50, 80] }),
        isAlertStateRead: true,
      }),
    ).toEqual([50, 80]);
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith(undefined),
        isAlertStateRead: true,
      }),
    ).toEqual([]);
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith({ thresholds: "80" }),
        isAlertStateRead: true,
      }),
    ).toEqual([]);
  });

  test("read: anything but a percent in the list is left out", () => {
    expect(
      getCloudBudgetPassedThresholds({
        budget: budgetWith({ thresholds: [50, "80", null, 100] }),
        isAlertStateRead: true,
      }),
    ).toEqual([50, 100]);
  });
});
