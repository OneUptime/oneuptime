import CloudBudget from "../../../../../Models/DatabaseModels/CloudBudget";
import DatabaseRequestType from "../../../../../Server/Types/BaseDatabase/DatabaseRequestType";
import ColumnPermissions from "../../../../../Server/Types/Database/Permissions/ColumnPermission";
import SelectPermission from "../../../../../Server/Types/Database/Permissions/SelectPermission";
import TablePermission from "../../../../../Server/Types/Database/Permissions/TablePermission";
import UserPermissionUtil from "../../../../../Server/Utils/UserPermission/UserPermission";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../../../Types/Permission";
import { describe, expect, test } from "@jest/globals";

/*
 * WHO READS A CLOUD BUDGET'S ALERTS' STATE (#11628): everyone who reads the
 * budget, and no one else - and nobody but OneUptime writes it.
 *
 * The state says which thresholds the budget's spend passed this period,
 * whether its projection alerted, which unusual days alerted and which
 * alerts it raised. A budget's page shows the thresholds it passed, so
 * every reader of the budget reads it, as they read its spend; it was
 * OneUptime's alone, and the page showed the line to master admins only.
 *
 * Weighed by the server's own checks (TablePermission, SelectPermission,
 * ColumnPermissions) for every permission OneUptime knows, each held as the
 * server builds a caller's set: a member of the project holds it with
 * Project User and the rows every project's set starts with
 * (UserPermissionUtil, as AccessTokenService builds it), and an API key
 * with those rows but Project User (APIKey AccessPermission).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "7c000000-0000-4000-8000-000000011628",
);

const ALERT_STATE: string = "alertState";

const EVERY_PERMISSION: Array<Permission> = Object.values(
  Permission,
) as Array<Permission>;

// The readers of a budget: its table's read list.
const BUDGET_READERS: Array<Permission> =
  new CloudBudget().getReadPermissions() || [];

const rowOf: (permission: Permission) => UserPermission = (
  permission: Permission,
): UserPermission => {
  return {
    _type: "UserPermission",
    permission: permission,
    labelIds: [],
    isBlockPermission: false,
  };
};

// A caller's rows in the project, as the server builds them.
const rowsOf: (data: {
  permission: Permission;
  asMember: boolean;
}) => Array<UserPermission> = (data: {
  permission: Permission;
  asMember: boolean;
}): Array<UserPermission> => {
  const defaults: UserTenantAccessPermission =
    UserPermissionUtil.getDefaultUserTenantAccessPermission(PROJECT_ID);
  const set: UserTenantAccessPermission = {
    ...defaults,
    permissions: [...defaults.permissions, rowOf(data.permission)],
  };

  return (
    data.asMember ? UserPermissionUtil.withProjectUserPermission(set) : set
  ).permissions;
};

const propsOf: (
  rows: Array<UserPermission>,
) => DatabaseCommonInteractionProps = (
  rows: Array<UserPermission>,
): DatabaseCommonInteractionProps => {
  return {
    userId: ObjectID.generate(),
    tenantId: PROJECT_ID,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: rows,
      },
    },
  };
};

// Whether the server answers a read of a budget's alerts' state to the caller.
const readsAlertState: (rows: Array<UserPermission>) => boolean = (
  rows: Array<UserPermission>,
): boolean => {
  try {
    TablePermission.checkTableLevelPermissions(
      CloudBudget,
      propsOf(rows),
      DatabaseRequestType.Read,
    );
    SelectPermission.checkSelectPermission(
      CloudBudget,
      { _id: true, [ALERT_STATE]: true } as never,
      propsOf(rows),
    );

    return true;
  } catch {
    return false;
  }
};

describe("a Cloud budget's alerts' state, by every permission OneUptime knows", () => {
  test("its readers are the budget's: the project's roles, the settings roles and the cloud roles", () => {
    expect(
      [
        ...(new CloudBudget().getColumnAccessControlFor(ALERT_STATE)?.read ||
          []),
      ].sort(),
    ).toEqual([...BUDGET_READERS].sort());
    expect(BUDGET_READERS).toEqual(
      expect.arrayContaining([
        Permission.ProjectOwner,
        Permission.ProjectMember,
        Permission.Viewer,
        Permission.SettingsViewer,
        Permission.ReadCloudResource,
        Permission.CloudViewer,
      ]),
    );
  });

  test("a member of the project reads it exactly when they read the budget, whatever else they hold", () => {
    const readers: Array<Permission> = EVERY_PERMISSION.filter(
      (permission: Permission): boolean => {
        return readsAlertState(rowsOf({ permission, asMember: true }));
      },
    );

    expect(readers.sort()).toEqual([...BUDGET_READERS].sort());
  });

  test("an API key reads it exactly when it reads the budget", () => {
    const readers: Array<Permission> = EVERY_PERMISSION.filter(
      (permission: Permission): boolean => {
        return readsAlertState(rowsOf({ permission, asMember: false }));
      },
    );

    expect(readers.sort()).toEqual([...BUDGET_READERS].sort());
  });

  test("what every member holds reads none of it: not Project User, nor the rows every project's set starts with", () => {
    expect(
      readsAlertState(
        UserPermissionUtil.withProjectUserPermission(
          UserPermissionUtil.getDefaultUserTenantAccessPermission(PROJECT_ID),
        ).permissions,
      ),
    ).toBe(false);
  });

  test("the billing roles and Security Admin, who read the project, read no budget and none of its state", () => {
    for (const permission of [
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      Permission.SecurityAdmin,
    ]) {
      expect(readsAlertState(rowsOf({ permission, asMember: true }))).toBe(
        false,
      );
    }
  });

  test("nobody writes it: no permission creates or changes it, only OneUptime as it checks the budget", () => {
    for (const permission of EVERY_PERMISSION) {
      const rows: Array<UserPermission> = rowsOf({
        permission,
        asMember: true,
      });

      for (const requestType of [
        DatabaseRequestType.Create,
        DatabaseRequestType.Update,
      ]) {
        expect({
          permission,
          requestType,
          writes: ColumnPermissions.getModelColumnsByPermissions(
            CloudBudget,
            rows,
            requestType,
          ).columns.includes(ALERT_STATE),
        }).toEqual({ permission, requestType, writes: false });
      }
    }
  });
});
