import AnalyticsModels from "../../../Models/AnalyticsModels/Index";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import DatabaseModels from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import Dictionary from "../../../Types/Dictionary";
import Permission from "../../../Types/Permission";

/*
 * EVERY LIST THAT NAMES THE SSO MARKER IS READ BEFORE THE SSO SIGN-IN A
 * PROJECT REQUIRES (#11653).
 *
 * A session that has not signed in with the SSO its project requires holds
 * Permission.UnAuthorizedSsoUser alone in that project, in a request across
 * projects (UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission),
 * and every other caller holds it too. So a table or a column whose list
 * names it is read by such a session, and only what it needs to be sent to
 * sign in with SSO may: the project in its project list, and the project's
 * sign-in rules. Each list allowed is named below with the reason.
 *
 * Before #11653 the table and 149 of Project's columns named it - the
 * paging ladder, Trusted Proxies, the incident defaults, the billing record
 * - and so did ProjectSSO, ProjectOIDC and PromoCode: copied from list to
 * list as "everyone in the project", which it was, the session that had not
 * signed in with SSO included. Those lists name Project User instead, which
 * every member who may open the project holds, and Project API Key, which
 * every API key holds.
 *
 * Shared by the guard (UnAuthorizedSsoUserReadsGuard) and the suites that
 * read through the real server.
 */

/*
 * The lists that may name it, each with why a session that has not signed
 * in with the SSO its project requires reads it. "<Model> table <operation>"
 * is the table's own list, "<Model>.<column> <operation>" a column's.
 */
export const LISTS_READ_BEFORE_SSO_SIGN_IN: Readonly<Dictionary<string>> = {
  "Project table read":
    "The project in the person's project list, across projects (POST /project/get-list with is-multi-tenant-query): the mobile app's projects screen lists it and offers the SSO sign-in from it. Every column it may then read names the marker too, below.",
  "Project._id read":
    "The project's id: which project to sign in to. A mirror of the table's list, as every table's _id is.",
  "Project.createdAt read":
    "A mirror of the table's list (DatabaseBaseModel.getColumnAccessControlForAllColumns), as every table's is. The select check never weighs it (ColumnPermissions.getExcludedColumnNames).",
  "Project.updatedAt read":
    "A mirror of the table's list, as every table's is. The select check never weighs it.",
  "Project.deletedAt read":
    "A mirror of the table's list, as every table's is. The select check never weighs it.",
  "Project.name read":
    "The project's name in that list, which the list is sorted by.",
  "Project.slug read":
    "Read with the name by the mobile app's project list (MobileApp/src/api/projects.ts), and made from it.",
  "Project.requireSsoForLogin read":
    "Whether the project requires SSO: the mobile app reads it to call only the projects it may, and to offer the SSO sign-in for the others (MobileApp/src/hooks/authorizedProjects.ts).",
  "Project.requireSsoWithSsoProviderId read":
    "Which provider the SSO sign-in the project requires must be made with: one of its sign-in rules.",
  "Project.manageSignInWithSso read":
    "Whether the project manages its people's sign-in with SSO while it requires SSO: one of its sign-in rules.",
};

// What every table's metadata columns read: the table's own lists.
export const COLUMNS_THAT_MIRROR_THE_TABLE: ReadonlyArray<string> = [
  "_id",
  "createdAt",
  "deletedAt",
  "updatedAt",
];

type Operation = "create" | "read" | "update" | "delete";

// A model's permission lists, by the key the allowlist names them by.
export interface ModelLists {
  model: string;
  // "<Model> table <operation>" or "<Model>.<column> <operation>": the list.
  lists: Dictionary<Array<Permission>>;
  // Whether a session holding the marker alone gets past the table's read list.
  tableReadNamesMarker: boolean;
}

type AnyModel = BaseModel | AnalyticsBaseModel;

const modelNameOf: (model: AnyModel) => string = (model: AnyModel): string => {
  return model.tableName || model.constructor.name;
};

// Every list a model has: its table's four, and each column's three.
export const getModelLists: (model: AnyModel) => ModelLists = (
  model: AnyModel,
): ModelLists => {
  const name: string = modelNameOf(model);
  const lists: Dictionary<Array<Permission>> = {};

  const tableLists: Record<Operation, Array<Permission>> = {
    create: model.getCreatePermissions() || [],
    read: model.getReadPermissions() || [],
    update: model.getUpdatePermissions() || [],
    delete: model.getDeletePermissions() || [],
  };

  for (const [operation, permissions] of Object.entries(tableLists)) {
    lists[`${name} table ${operation}`] = [...permissions];
  }

  const columns: Dictionary<ColumnAccessControl> =
    model.getColumnAccessControlForAllColumns();

  for (const [column, accessControl] of Object.entries(columns)) {
    for (const operation of ["create", "read", "update"] as const) {
      lists[`${name}.${column} ${operation}`] = [
        ...((accessControl?.[operation] as Array<Permission> | undefined) ||
          []),
      ];
    }
  }

  return {
    model: name,
    lists: lists,
    tableReadNamesMarker: tableLists.read.includes(
      Permission.UnAuthorizedSsoUser,
    ),
  };
};

// Every model the API reads: the Postgres ones and the analytics ones.
export const getAllModelLists: () => Array<ModelLists> =
  (): Array<ModelLists> => {
    return [
      ...(DatabaseModels as Array<{ new (): BaseModel }>).map(
        (modelType: { new (): BaseModel }): ModelLists => {
          return getModelLists(new modelType());
        },
      ),
      ...(AnalyticsModels as Array<{ new (): AnalyticsBaseModel }>).map(
        (modelType: { new (): AnalyticsBaseModel }): ModelLists => {
          return getModelLists(new modelType());
        },
      ),
    ];
  };

// The keys of every list that names `permission`.
export const getListsNaming: (
  models: Array<ModelLists>,
  permission: Permission,
) => Array<string> = (
  models: Array<ModelLists>,
  permission: Permission,
): Array<string> => {
  const keys: Array<string> = [];

  for (const model of models) {
    for (const [key, permissions] of Object.entries(model.lists)) {
      if (permissions.includes(permission)) {
        keys.push(key);
      }
    }
  }

  return keys.sort();
};

/*
 * THE GUARD: every list that names the SSO marker and is not on the
 * allowlist, as a finding that says what to do.
 */
export const findListsOffTheAllowlist: (
  models: Array<ModelLists>,
) => Array<string> = (models: Array<ModelLists>): Array<string> => {
  return getListsNaming(models, Permission.UnAuthorizedSsoUser)
    .filter((key: string): boolean => {
      return !LISTS_READ_BEFORE_SSO_SIGN_IN[key];
    })
    .map((key: string): string => {
      return (
        `${key} names Permission.UnAuthorizedSsoUser, so a session that has ` +
        `not signed in with the SSO its project requires reads it. Name ` +
        `Permission.ProjectUser (every member who may open the project) and ` +
        `Permission.ProjectApiKey (every API key) instead - or, when such a ` +
        `session needs it to be sent to sign in with SSO, add it to ` +
        `LISTS_READ_BEFORE_SSO_SIGN_IN with the reason.`
      );
    });
};

/*
 * The column check lets everyone past a table's gate read a column whose
 * list names Public (HeldPermissionsUtil.holdsColumnPermission). So on a
 * table such a session may open, a Public column is read before the SSO
 * sign-in too, and must be allowed by name.
 */
export const findPublicColumnsOffTheAllowlist: (
  models: Array<ModelLists>,
) => Array<string> = (models: Array<ModelLists>): Array<string> => {
  const findings: Array<string> = [];

  for (const model of models) {
    if (!model.tableReadNamesMarker) {
      continue;
    }

    for (const [key, permissions] of Object.entries(model.lists)) {
      if (
        key.startsWith(`${model.model}.`) &&
        key.endsWith(" read") &&
        permissions.includes(Permission.Public) &&
        !LISTS_READ_BEFORE_SSO_SIGN_IN[key]
      ) {
        findings.push(
          `${key} names Permission.Public on a table a session that has not ` +
            `signed in with the SSO its project requires may open, so it ` +
            `reads it.`,
        );
      }
    }
  }

  return findings.sort();
};

/*
 * The lists as they were before #11653: every list that names Project API
 * Key named the SSO marker in its place, the ones it stood on for everyone.
 */
export const getListsBefore11653: (
  models: Array<ModelLists>,
) => Array<ModelLists> = (models: Array<ModelLists>): Array<ModelLists> => {
  return models.map((model: ModelLists): ModelLists => {
    const lists: Dictionary<Array<Permission>> = {};

    for (const [key, permissions] of Object.entries(model.lists)) {
      lists[key] = permissions.map((permission: Permission): Permission => {
        return permission === Permission.ProjectApiKey
          ? Permission.UnAuthorizedSsoUser
          : permission;
      });
    }

    return { ...model, lists: lists };
  });
};
