import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import Permission, { isScopeApplicable } from "../../../Types/Permission";
import { PermissionHelper } from "../../../Types/PermissionHelper";
import {
  API_KEY_ALREADY_HAS_ROLE_MESSAGE,
  CUSTOM_ROLE_NOT_READABLE_MESSAGE,
  getApiKeyRoleCopyChangeRefusedMessage,
  getCustomRoleDuplicatePermissionMessage,
  getCustomRoleGrantRefusedMessage,
  getCustomRolePermissionProblem,
  getPermissionGrantRefusedMessage,
  getRoleCopyChangeRefusedMessage,
  getTenantPermissionProblem,
  PermissionHolder,
  TEAM_ALREADY_HAS_ROLE_MESSAGE,
  TEAM_NOT_EDITABLE_FOR_ROLES_MESSAGE,
} from "../../../Types/Team/CustomRole";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST SERVER HANDS ON THE PERMISSIONS NODE'S DID, AND REFUSES THE REST
 * IN THE SAME WORDS.
 *
 * Rust's ou-db-pg decides which permissions a team, an API key or a custom
 * role may be given, and says why it refuses one
 * (ou_db_pg::grant_ceiling), with its own list of the permissions no picker
 * offers (NEVER_GIVEN_TO_TEAMS_OR_API_KEYS) and its own copy of the
 * refusals of Types/Team/CustomRole. Its tests hold them to what the
 * TypeScript answers, kept in rust/crates/ou-db-pg/tests/fixtures/
 * node_tenant_permissions.json. This holds the file to what the TypeScript
 * answers now: a permission added, or one the pickers start or stop
 * offering, or a refusal worded anew, fails this until the file is written
 * again with what this prints - and then the Rust tests fail until the Rust
 * list and words say the same.
 */

const REPOSITORY_DIRECTORY: string = path.resolve(__dirname, "../../../../..");
const RUST_FIXTURE_FILE: string = path.join(
  REPOSITORY_DIRECTORY,
  "rust/crates/ou-db-pg/tests/fixtures/node_tenant_permissions.json",
);

// The values the Rust tests read Node's refusal of: none, text, not text.
const PERMISSIONS_ASKED: Array<unknown> = [
  Permission.ProjectOwner,
  Permission.ReadProjectIncident,
  Permission.CustomerSupport,
  Permission.Public,
  Permission.CurrentUser,
  "NoSuchPermission",
  "",
  "   ",
  null,
  3,
  { read: true },
];

// Roles and permissions the Rust tests read Node's words of.
const REFUSALS_ASKED: Array<{
  roleName: string | undefined;
  permission: string;
}> = [
  { roleName: "Deploy Reporter", permission: Permission.IncidentMember },
  { roleName: "", permission: Permission.ProjectAdmin },
  { roleName: undefined, permission: Permission.MonitorViewer },
  { roleName: "Readers", permission: "NoSuchPermission" },
];

// Permissions, scopes and label counts the Rust tests read a role's refusal of.
const ROLE_PERMISSIONS_ASKED: Array<{
  permission: unknown;
  scope: unknown;
  labelCount: number;
}> = [
  {
    permission: Permission.IncidentMember,
    scope: PermissionScope.All,
    labelCount: 0,
  },
  { permission: Permission.IncidentMember, scope: null, labelCount: 0 },
  {
    permission: Permission.IncidentMember,
    scope: PermissionScope.Labels,
    labelCount: 2,
  },
  {
    permission: Permission.IncidentMember,
    scope: PermissionScope.Labels,
    labelCount: 0,
  },
  {
    permission: Permission.IncidentMember,
    scope: PermissionScope.Owned,
    labelCount: 1,
  },
  {
    permission: Permission.IncidentMember,
    scope: PermissionScope.All,
    labelCount: 1,
  },
  { permission: Permission.IncidentMember, scope: "Everything", labelCount: 0 },
  {
    permission: Permission.ProjectAdmin,
    scope: PermissionScope.Labels,
    labelCount: 1,
  },
  {
    permission: Permission.ProjectAdmin,
    scope: PermissionScope.All,
    labelCount: 0,
  },
  {
    permission: Permission.ProjectOwner,
    scope: PermissionScope.All,
    labelCount: 0,
  },
  {
    permission: Permission.CustomerSupport,
    scope: PermissionScope.All,
    labelCount: 0,
  },
  { permission: "", scope: PermissionScope.All, labelCount: 0 },
  { permission: { read: true }, scope: PermissionScope.All, labelCount: 0 },
];

// What the fixture holds, as the TypeScript answers it now.
const getNodeAnswers: () => JSONObject = (): JSONObject => {
  const permissions: Array<string> = (
    Object.values(Permission) as Array<string>
  ).sort();

  return JSON.parse(
    JSON.stringify({
      permissions: permissions,
      neverGivenToTeamsOrApiKeys: permissions.filter((permission: string) => {
        return !PermissionHelper.isAssignableToTenant(permission);
      }),
      tenantPermissionProblems: PERMISSIONS_ASKED.flatMap(
        (permission: unknown) => {
          return [PermissionHolder.Team, PermissionHolder.ApiKey].map(
            (holder: PermissionHolder) => {
              return {
                permission: permission,
                holder: holder,
                problem: getTenantPermissionProblem({
                  permission: permission,
                  holder: holder,
                }),
              };
            },
          );
        },
      ),
      customRoleGrantRefused: REFUSALS_ASKED.flatMap(
        (asked: (typeof REFUSALS_ASKED)[number]) => {
          return [false, true].map((isWorkflow: boolean) => {
            return {
              roleName: asked.roleName || "this role",
              permission: asked.permission,
              isWorkflow: isWorkflow,
              message: getCustomRoleGrantRefusedMessage({
                roleName: asked.roleName || "this role",
                permission: asked.permission,
                isWorkflow: isWorkflow,
              }),
            };
          });
        },
      ),
      apiKeyRoleCopyChangeRefused: REFUSALS_ASKED.map(
        (asked: (typeof REFUSALS_ASKED)[number]) => {
          return {
            roleName: asked.roleName || null,
            permission: asked.permission,
            message: getApiKeyRoleCopyChangeRefusedMessage({
              roleName: asked.roleName,
              permission: asked.permission,
            }),
          };
        },
      ),
      customRoleNotReadable: CUSTOM_ROLE_NOT_READABLE_MESSAGE,
      apiKeyAlreadyHasRole: API_KEY_ALREADY_HAS_ROLE_MESSAGE,
      scopeNotApplicable: permissions.filter((permission: string) => {
        return !isScopeApplicable(permission as Permission);
      }),
      customRolePermissionProblems: ROLE_PERMISSIONS_ASKED.map(
        (asked: (typeof ROLE_PERMISSIONS_ASKED)[number]) => {
          return {
            ...asked,
            problem: getCustomRolePermissionProblem({
              permission: asked.permission as Permission,
              scope: asked.scope as PermissionScope,
              labelIds: new Array(asked.labelCount).fill("label"),
            }),
          };
        },
      ),
      permissionGrantRefused: REFUSALS_ASKED.flatMap(
        (asked: (typeof REFUSALS_ASKED)[number]) => {
          return [false, true].map((isWorkflow: boolean) => {
            return {
              permission: asked.permission,
              isWorkflow: isWorkflow,
              message: getPermissionGrantRefusedMessage({
                permission: asked.permission,
                isWorkflow: isWorkflow,
              }),
            };
          });
        },
      ),
      teamRoleCopyChangeRefused: REFUSALS_ASKED.map(
        (asked: (typeof REFUSALS_ASKED)[number]) => {
          return {
            roleName: asked.roleName || null,
            permission: asked.permission,
            message: getRoleCopyChangeRefusedMessage({
              roleName: asked.roleName,
              permission: asked.permission,
            }),
          };
        },
      ),
      customRoleDuplicatePermission: REFUSALS_ASKED.map(
        (asked: (typeof REFUSALS_ASKED)[number]) => {
          return {
            roleName: asked.roleName || "This role",
            permission: asked.permission,
            message: getCustomRoleDuplicatePermissionMessage({
              roleName: asked.roleName || "This role",
              permission: asked.permission,
            }),
          };
        },
      ),
      teamAlreadyHasRole: TEAM_ALREADY_HAS_ROLE_MESSAGE,
      teamNotEditableForRoles: TEAM_NOT_EDITABLE_FOR_ROLES_MESSAGE,
    }),
  ) as JSONObject;
};

describe("RustTenantPermissionsGuard", () => {
  test("the Rust tests' copy of the permissions a team or an API key may be given, and of their refusals, is what the TypeScript answers now", () => {
    const fixture: JSONObject = JSON.parse(
      fs.readFileSync(RUST_FIXTURE_FILE, "utf8"),
    ) as JSONObject;

    // On a difference, write this to the fixture: JSON.stringify(answers, null, 1).
    expect(fixture).toEqual(getNodeAnswers());
  });
});
