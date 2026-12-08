import Models from "../../../Models/DatabaseModels/Index";
import StatusPageMonitorGroupRule from "../../../Models/DatabaseModels/StatusPageMonitorGroupRule";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Migrations from "../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import Permission, {
  PermissionGroup,
  PermissionProps,
} from "../../../Types/Permission";
import { PermissionHelper } from "../../../Types/PermissionHelper";
import {
  getRuleCriteriaFieldsForModel,
  isRuleCriteriaConditionRequired,
} from "../../../Types/Rules/RuleCriteriaFieldRegistry";
import {
  RuleRunAction,
  RuleRunType,
  RuleRunTypeUtil,
} from "../../../Types/Rules/RuleRun";
import { describe, expect, it } from "@jest/globals";

/*
 * Schema-level guarantees behind status page monitor group rules (#13167),
 * the monitor rule's twin for monitor groups. Each is something the engine's
 * tests cannot see: they pass as happily against a model that is
 * unreachable over the API, writable by the wrong person, or missing from
 * Terraform.
 */

describe("StatusPageMonitorGroupRule model", () => {
  const model: StatusPageMonitorGroupRule = new StatusPageMonitorGroupRule();

  it("is registered in the model index, so its table is created and its API is mounted", () => {
    expect(
      Models.some((registered: { new (): BaseModel }) => {
        return registered === StatusPageMonitorGroupRule;
      }),
    ).toBe(true);
  });

  it("is scoped to a project", () => {
    expect(model.getTenantColumn()).toBe("projectId");
  });

  /*
   * The CRUD endpoint, documented, is what the OpenAPI spec and so the
   * Terraform provider are generated from: oneuptime_status_page_monitor_group_rule.
   */
  it("is served from its own documented CRUD endpoint", () => {
    expect(model.getCrudApiPath()?.toString()).toBe(
      "/status-page-monitor-group-rule",
    );
    expect(model.enableDocumentation).toBe(true);
    expect(model.tableName).toBe("StatusPageMonitorGroupRule");
  });

  it("declares every field the rule form writes", () => {
    const columns: Array<string> = model.getTableColumns().columns;

    for (const column of [
      "statusPageId",
      "statusPageGroupId",
      "name",
      "description",
      "isEnabled",
      "monitorGroupLabels",
      "monitorGroupNamePattern",
      "criteria",
      "showCurrentStatus",
      "showUptimePercent",
      "uptimePercentPrecision",
      "showStatusHistoryChart",
    ]) {
      expect(columns).toContain(column);
    }
  });

  it("matches monitor groups by labels and name only", () => {
    expect(model.getTableColumns().columns).not.toContain(
      "monitorGroupDescriptionPattern",
    );
    expect(getRuleCriteriaFieldsForModel("StatusPageMonitorGroupRule")).toEqual(
      ["monitorGroupLabels", "monitorGroupNamePattern"],
    );
  });

  it("needs a condition before it matches anything, as a monitor rule does", () => {
    expect(isRuleCriteriaConditionRequired("StatusPageMonitorGroupRule")).toBe(
      true,
    );
  });

  it("is gated behind status page permissions of its own", () => {
    expect(model.getCreatePermissions()).toContain(
      Permission.CreateStatusPageMonitorGroupRule,
    );
    expect(model.getCreatePermissions()).toContain(Permission.StatusPageAdmin);
    expect(model.getReadPermissions()).toContain(
      Permission.ReadStatusPageMonitorGroupRule,
    );
    expect(model.getUpdatePermissions()).toContain(
      Permission.EditStatusPageMonitorGroupRule,
    );
    expect(model.getDeletePermissions()).toContain(
      Permission.DeleteStatusPageMonitorGroupRule,
    );
    expect(model.getUpdatePermissions()).not.toContain(Permission.Viewer);
  });

  it("does not let a saved rule be re-pointed at another status page", () => {
    const accessControl: Record<string, ColumnAccessControl> =
      model.getColumnAccessControlForAllColumns();

    expect(accessControl["statusPageId"]?.update).toEqual([]);
    expect(accessControl["statusPageId"]?.create?.length).toBeGreaterThan(0);
  });

  it("lets the destination group be changed on a saved rule", () => {
    const accessControl: Record<string, ColumnAccessControl> =
      model.getColumnAccessControlForAllColumns();

    expect(accessControl["statusPageGroupId"]?.update).toContain(
      Permission.EditStatusPageMonitorGroupRule,
    );
  });

  it("is scoped by the status page it belongs to", () => {
    expect(model.canAccessIfCanReadOn).toBe("statusPage");
  });

  it("can be run now, re-syncing its page as a monitor rule does", () => {
    expect(
      RuleRunTypeUtil.getAction(RuleRunType.StatusPageMonitorGroupRule),
    ).toBe(RuleRunAction.SyncStatusPageMonitors);
    expect(
      RuleRunTypeUtil.getMetadata(RuleRunType.StatusPageMonitorGroupRule)
        .resourcePlural,
    ).toBe("monitor groups");
  });
});

describe("Status page monitor group rule permissions", () => {
  const permissions: Array<Permission> = [
    Permission.CreateStatusPageMonitorGroupRule,
    Permission.DeleteStatusPageMonitorGroupRule,
    Permission.EditStatusPageMonitorGroupRule,
    Permission.ReadStatusPageMonitorGroupRule,
  ];

  it("are listed, assignable, and filed under Status Page", () => {
    const all: Array<PermissionProps> =
      PermissionHelper.getAllPermissionProps();

    for (const permission of permissions) {
      const props: PermissionProps | undefined = all.find(
        (candidate: PermissionProps) => {
          return candidate.permission === permission;
        },
      );

      expect(props).toBeDefined();
      expect(props?.isAssignableToTenant).toBe(true);
      expect(props?.group).toBe(PermissionGroup.StatusPage);
    }
  });
});

describe("Status page monitor group rule migrations", () => {
  it("are registered, the table first, so it is actually created", () => {
    const registeredNames: Array<string> = (
      Migrations as unknown as Array<{ name: string }>
    ).map((migration: { name: string }) => {
      return migration.name;
    });

    const table: number = registeredNames.indexOf(
      "AddStatusPageMonitorGroupRule1809345000000",
    );
    const indexAndKey: number = registeredNames.indexOf(
      "AddStatusPageMonitorGroupRuleResourceIndexAndKey1809345010000",
    );

    expect(table).toBeGreaterThanOrEqual(0);
    expect(indexAndKey).toBeGreaterThan(table);
  });
});

describe("StatusPageResource.statusPageMonitorGroupRuleId - the ownership marker", () => {
  const resource: StatusPageResource = new StatusPageResource();
  const accessControl: Record<string, ColumnAccessControl> =
    resource.getColumnAccessControlForAllColumns();

  it("exists on the resource, beside the monitor rule's", () => {
    expect(resource.getTableColumns().columns).toContain(
      "statusPageMonitorGroupRuleId",
    );
    expect(resource.getTableColumns().columns).toContain(
      "statusPageMonitorRuleId",
    );
  });

  /*
   * Writable over the API, anyone could stamp a rule onto a hand-made row,
   * which the rule would then delete the next time it stopped matching.
   */
  it("cannot be set through the API, on create or on update", () => {
    expect(accessControl["statusPageMonitorGroupRuleId"]?.create).toEqual([]);
    expect(accessControl["statusPageMonitorGroupRuleId"]?.update).toEqual([]);
    expect(accessControl["statusPageMonitorGroupRule"]?.create).toEqual([]);
    expect(accessControl["statusPageMonitorGroupRule"]?.update).toEqual([]);
  });

  it("can be read by whoever can read the resource, to tell rule rows from hand-made ones", () => {
    expect(accessControl["statusPageMonitorGroupRuleId"]?.read).toContain(
      Permission.ReadStatusPageResource,
    );
  });
});
