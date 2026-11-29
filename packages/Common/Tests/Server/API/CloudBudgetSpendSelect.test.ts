import { afterEach, describe, expect, jest, test } from "@jest/globals";
import CloudBudget from "../../../Models/DatabaseModels/CloudBudget";
import { CLOUD_BUDGET_SPEND_SELECT } from "../../../Server/API/CloudBudgetAPI";
import ColumnRefusalMessage from "../../../Server/Types/Database/Permissions/ColumnRefusalMessage";
import QueryPermission from "../../../Server/Types/Database/Permissions/QueryPermission";
import SelectPermission from "../../../Server/Types/Database/Permissions/SelectPermission";
import CloudBudgetEvaluator from "../../../Server/Utils/CloudConnection/CloudBudgetEvaluator";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import { getJestSpyOn } from "../../Spy";

/*
 * A BUDGET'S SPEND, READ AS ITS CALLER MAY READ IT.
 *
 * POST /cloud-budget/:id/spend (CloudBudgetAPI.readSpend) read the budget
 * as its caller with the evaluator's whole select. That named the alerts'
 * state, which OneUptime kept to itself until #11628 (CloudBudget
 * .alertState: nobody but a master admin might read it), and the server
 * refuses a whole read that selects a column its reader may not read
 * (SelectPermission): a budget's page could show its spend to no reader of
 * the budget. It reads what the spend is worked out from now, and nothing
 * else: every reader of the budget reads the alerts' state since, but the
 * spend is not worked out from it, nor from anything read through a
 * relation.
 *
 * Weighed here by the server's own checks, as each reader the budget's
 * table lets in.
 */

afterEach(() => {
  jest.restoreAllMocks();
});

// The alerts' state kept to OneUptime, as it was before #11628.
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
      alertState: {
        ...(columns["alertState"] as ColumnAccessControl),
        read: [],
      },
    };
  } as never);
};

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

  test("nothing the spend is not worked out from: not the alerts' state, nor anything read through a relation", () => {
    expect(Object.keys(CLOUD_BUDGET_SPEND_SELECT)).not.toContain("alertState");

    for (const value of Object.values(CLOUD_BUDGET_SPEND_SELECT)) {
      expect(value).toBe(true);
    }
  });

  test.each(BUDGET_READERS)(
    "with the alerts' state kept to OneUptime, as before #11628, the evaluator's whole select, which the spend was read with, is refused a reader with %s - in the server's own words",
    (reader: Permission) => {
      keepAlertStateToOneUptime();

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

  test.each(BUDGET_READERS)(
    "the evaluator's own columns are every one a reader with %s reads now, the alerts' state among them (#11628)",
    (reader: Permission) => {
      expect(() => {
        SelectPermission.checkSelectPermission(
          CloudBudget,
          CloudBudgetEvaluator.BUDGET_SELECT as never,
          serverProps([reader]),
        );
      }).not.toThrow();
    },
  );

  test("each column the spend reads is one the evaluator reads too: the spend is worked out as the budget is checked", () => {
    for (const column of Object.keys(CLOUD_BUDGET_SPEND_SELECT)) {
      expect(Object.keys(CloudBudgetEvaluator.BUDGET_SELECT)).toContain(column);
    }
  });
});
