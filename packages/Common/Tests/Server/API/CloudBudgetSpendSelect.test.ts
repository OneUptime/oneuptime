import { describe, expect, test } from "@jest/globals";
import CloudBudget from "../../../Models/DatabaseModels/CloudBudget";
import { CLOUD_BUDGET_SPEND_SELECT } from "../../../Server/API/CloudBudgetAPI";
import ColumnRefusalMessage from "../../../Server/Types/Database/Permissions/ColumnRefusalMessage";
import QueryPermission from "../../../Server/Types/Database/Permissions/QueryPermission";
import SelectPermission from "../../../Server/Types/Database/Permissions/SelectPermission";
import CloudBudgetEvaluator from "../../../Server/Utils/CloudConnection/CloudBudgetEvaluator";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";

/*
 * A BUDGET'S SPEND, READ AS ITS CALLER MAY READ IT.
 *
 * POST /cloud-budget/:id/spend (CloudBudgetAPI.readSpend) read the budget
 * as its caller with the evaluator's whole select. That names the alerts'
 * state, which OneUptime keeps to itself (CloudBudget.alertState: nobody
 * but a master admin may read it), and the server refuses a whole read
 * that selects a column its reader may not read (SelectPermission): a
 * budget's page could show its spend to no reader of the budget. It reads
 * what the spend is worked out from now, and nothing else.
 *
 * Weighed here by the server's own checks, as each reader the budget's
 * table lets in.
 */

const projectId: ObjectID = ObjectID.generate();

// What every person signed in holds, whatever their teams say.
const SIGNED_IN: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];

const serverProps: (
  permissions: Array<Permission>,
) => DatabaseCommonInteractionProps = (
  permissions: Array<Permission>,
): DatabaseCommonInteractionProps => {
  const rows: Array<UserPermission> = [...permissions, ...SIGNED_IN].map(
    (permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: [],
        isBlockPermission: false,
      };
    },
  );

  const tenantPermission: UserTenantAccessPermission = {
    _type: "UserTenantAccessPermission",
    projectId: projectId,
    permissions: rows,
  };

  return {
    userId: ObjectID.generate(),
    tenantId: projectId,
    userTenantAccessPermission: {
      [projectId.toString()]: tenantPermission,
    },
  };
};

// Every reader a budget's table lets in, each by the one permission that does.
const BUDGET_READERS: Array<Permission> = Array.from(
  new Set(new CloudBudget().getReadPermissions()),
);

describe("a budget's spend, read as its caller", () => {
  test("the readers are the budget's: the project's roles, the settings roles and the cloud roles", () => {
    expect(BUDGET_READERS).toEqual(
      expect.arrayContaining([
        Permission.ProjectOwner,
        Permission.ProjectMember,
        Permission.Viewer,
        Permission.ReadCloudResource,
      ]),
    );
  });

  test.each(BUDGET_READERS)(
    "a reader with %s is answered: every column the spend reads is theirs",
    (reader: Permission) => {
      expect(() => {
        SelectPermission.checkSelectPermission(
          CloudBudget,
          CLOUD_BUDGET_SPEND_SELECT as never,
          serverProps([reader]),
        );
      }).not.toThrow();

      // Nothing read through a relation, which a reader of the budget may not reach.
      expect(() => {
        QueryPermission.checkRelationQueryPermission(
          CloudBudget,
          { _id: ObjectID.generate(), projectId: projectId } as never,
          CLOUD_BUDGET_SPEND_SELECT as never,
          serverProps([reader]),
        );
      }).not.toThrow();
    },
  );

  test("never the alerts' state, nor anything read through a relation", () => {
    expect(Object.keys(CLOUD_BUDGET_SPEND_SELECT)).not.toContain("alertState");

    for (const value of Object.values(CLOUD_BUDGET_SPEND_SELECT)) {
      expect(value).toBe(true);
    }
  });

  test.each(BUDGET_READERS)(
    "the evaluator's whole select, which the spend was read with, is refused a reader with %s - in the server's own words",
    (reader: Permission) => {
      expect(() => {
        SelectPermission.checkSelectPermission(
          CloudBudget,
          CloudBudgetEvaluator.BUDGET_SELECT as never,
          serverProps([reader]),
        );
      }).toThrow(
        ColumnRefusalMessage.getSelectRefusal({
          column: "alertState",
          permissions:
            new CloudBudget().getColumnAccessControlFor("alertState")?.read ||
            [],
        }),
      );
    },
  );

  test("each column the spend reads is one the evaluator reads too: the spend is worked out as the budget is checked", () => {
    for (const column of Object.keys(CLOUD_BUDGET_SPEND_SELECT)) {
      expect(Object.keys(CloudBudgetEvaluator.BUDGET_SELECT)).toContain(column);
    }
  });
});
