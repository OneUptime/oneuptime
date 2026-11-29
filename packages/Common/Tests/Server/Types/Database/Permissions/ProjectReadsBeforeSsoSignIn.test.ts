import APIKeyAccessPermission from "../../../../../Server/Utils/APIKey/AccessPermission";
import UserPermissionUtil from "../../../../../Server/Utils/UserPermission/UserPermission";
import WorkflowPrincipal from "../../../../../Server/Utils/Workflow/WorkflowPrincipal";
import BaseModel from "../../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Project from "../../../../../Models/DatabaseModels/Project";
import ProjectOIDC from "../../../../../Models/DatabaseModels/ProjectOidc";
import ProjectSSO from "../../../../../Models/DatabaseModels/ProjectSso";
import PromoCode from "../../../../../Models/DatabaseModels/PromoCode";
import { ColumnAccessControl } from "../../../../../Types/BaseDatabase/AccessControl";
import Dictionary from "../../../../../Types/Dictionary";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "../../../../../Types/HeldPermissions";
import ObjectID from "../../../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../../../Types/Permission";
import { LISTS_READ_BEFORE_SSO_SIGN_IN } from "../../../../Models/DatabaseModels/UnAuthorizedSsoUserReads";
import { describe, expect, test } from "@jest/globals";

/*
 * WHO READS WHAT OF A PROJECT, BEFORE #11653 AND NOW, BY THE SERVER'S OWN
 * RULE (HeldPermissionsUtil, which TablePermission and SelectPermission
 * follow) AND THE SETS THE SERVER BUILDS.
 *
 * Every list that named the SSO marker, but the project list's and its
 * sign-in rules', names Project User and Project API Key in its place. Every
 * member who may open the project holds Project User, every API key Project
 * API Key, and every caller the marker still. So no member, key or step of
 * a workflow reads one column more or less of Project, ProjectSSO,
 * ProjectOIDC or PromoCode - asked for every permission any of their lists
 * names, and for one none does - and a session that has not signed in with
 * the SSO its project requires reads the project list's columns alone,
 * where it read nearly every setting.
 *
 * The lists as they were are the lists as they are with the marker back
 * where Project API Key stands. #11653 also put Project User on the 19 of
 * Project's lists that named the marker without it; that is left on here,
 * and changes nothing before #11653 either: everyone who holds Project User
 * held the marker too.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "6a000000-0000-4000-8000-000000011653",
);

type ModelType = { new (): BaseModel };

const MODEL_TYPES: Array<ModelType> = [
  Project,
  ProjectSSO,
  ProjectOIDC,
  PromoCode,
];

// A model's read lists: its table's, and each column's.
interface ReadLists {
  table: Array<Permission>;
  columns: Dictionary<Array<Permission>>;
}

const listsNow: (model: BaseModel) => ReadLists = (
  model: BaseModel,
): ReadLists => {
  const columns: Dictionary<Array<Permission>> = {};
  const accessControl: Dictionary<ColumnAccessControl> =
    model.getColumnAccessControlForAllColumns();

  for (const [column, control] of Object.entries(accessControl)) {
    columns[column] = [...((control?.read as Array<Permission>) || [])];
  }

  return { table: [...(model.getReadPermissions() || [])], columns };
};

const withMarkerBack: (permissions: Array<Permission>) => Array<Permission> = (
  permissions: Array<Permission>,
): Array<Permission> => {
  return permissions.map((permission: Permission): Permission => {
    return permission === Permission.ProjectApiKey
      ? Permission.UnAuthorizedSsoUser
      : permission;
  });
};

// The lists before #11653: the marker where Project API Key stands.
const listsBefore: (model: BaseModel) => ReadLists = (
  model: BaseModel,
): ReadLists => {
  const now: ReadLists = listsNow(model);
  const columns: Dictionary<Array<Permission>> = {};

  for (const [column, permissions] of Object.entries(now.columns)) {
    columns[column] = withMarkerBack(permissions);
  }

  return { table: withMarkerBack(now.table), columns };
};

// The columns `held` reads of a model with these lists, as the server decides.
const readable: (
  held: HeldPermissions,
  model: BaseModel,
  lists: ReadLists,
) => Array<string> = (
  held: HeldPermissions,
  model: BaseModel,
  lists: ReadLists,
): Array<string> => {
  if (
    !HeldPermissionsUtil.holdsModelPermission(held, {
      isOperationalResource: model.isOperationalResource,
      operation: "read",
      modelPermissions: lists.table,
    })
  ) {
    return [];
  }

  return Object.keys(lists.columns)
    .filter((column: string): boolean => {
      return HeldPermissionsUtil.canSelectColumn(held, {
        column,
        isOperationalResource: model.isOperationalResource,
        tablePermissions: lists.table,
        readPermissions: lists.columns[column],
      });
    })
    .sort();
};

const rowOf: (permission: Permission) => UserPermission = (
  permission: Permission,
): UserPermission => {
  return {
    permission,
    labelIds: [],
    isBlockPermission: false,
    _type: "UserPermission",
  };
};

const SIGNED_IN: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];

const KEY_GLOBALS: Array<Permission> = [
  ...SIGNED_IN,
  Permission.AuthenticatedRequest,
];

const heldOf: (
  set: UserTenantAccessPermission,
  globalPermissions: Array<Permission>,
) => HeldPermissions = (
  set: UserTenantAccessPermission,
  globalPermissions: Array<Permission>,
): HeldPermissions => {
  return HeldPermissionsUtil.fromRows({
    rows: set.permissions,
    globalPermissions,
  });
};

const defaultsWith: (
  permissions: Array<Permission>,
) => UserTenantAccessPermission = (
  permissions: Array<Permission>,
): UserTenantAccessPermission => {
  const defaults: UserTenantAccessPermission =
    UserPermissionUtil.getDefaultUserTenantAccessPermission(PROJECT_ID);

  return {
    ...defaults,
    permissions: [...defaults.permissions, ...permissions.map(rowOf)],
  };
};

// A member whose teams hold `permissions`: AccessTokenService's set.
const memberHolding: (permissions: Array<Permission>) => HeldPermissions = (
  permissions: Array<Permission>,
): HeldPermissions => {
  return heldOf(
    UserPermissionUtil.withProjectUserPermission(defaultsWith(permissions)),
    SIGNED_IN,
  );
};

// A key given `permissions`, now: APIKeyAccessPermission's set.
const keyHolding: (permissions: Array<Permission>) => HeldPermissions = (
  permissions: Array<Permission>,
): HeldPermissions => {
  return heldOf(
    APIKeyAccessPermission.withApiKeyDefaults(
      PROJECT_ID,
      permissions.map(rowOf),
    ),
    KEY_GLOBALS,
  );
};

// The same key before #11653: the rows every set starts with, and its own.
const keyBeforeHolding: (permissions: Array<Permission>) => HeldPermissions = (
  permissions: Array<Permission>,
): HeldPermissions => {
  return heldOf(defaultsWith(permissions), KEY_GLOBALS);
};

/*
 * Every permission any list of these models names, and one none names: a
 * permission named nowhere reads as holding none, so these are every
 * distinct reader there is.
 */
const READERS: Array<Permission> = Array.from(
  new Set<Permission>([
    ...MODEL_TYPES.flatMap((modelType: ModelType): Array<Permission> => {
      const lists: ReadLists = listsNow(new modelType());

      return [...lists.table, ...Object.values(lists.columns).flat()];
    }),
    Permission.MonitorViewer,
  ]),
)
  .filter((permission: Permission): boolean => {
    return (
      permission !== Permission.UnAuthorizedSsoUser &&
      permission !== Permission.ProjectApiKey
    );
  })
  .sort();

// What the allowlist lets a session that has not signed in with SSO read of a model.
const allowedColumnsOf: (model: string) => Array<string> = (
  model: string,
): Array<string> => {
  return Object.keys(LISTS_READ_BEFORE_SSO_SIGN_IN)
    .filter((key: string): boolean => {
      return key.startsWith(`${model}.`) && key.endsWith(" read");
    })
    .map((key: string): string => {
      return key.slice(model.length + 1, -" read".length);
    })
    .sort();
};

describe("no member, key or workflow step reads a column more or less than before #11653", () => {
  test("there are readers to weigh: every permission the lists name", () => {
    expect(READERS.length).toBeGreaterThan(15);
    expect(READERS).toEqual(
      expect.arrayContaining([
        Permission.ProjectUser,
        Permission.ProjectMember,
        Permission.BillingViewer,
        Permission.SecurityAdmin,
        Permission.MonitorViewer,
      ]),
    );
  });

  test.each(
    MODEL_TYPES.map((modelType: ModelType): [string, ModelType] => {
      return [modelType.name, modelType];
    }),
  )(
    "%s: a member, whatever one permission their teams hold, reads the same columns",
    (_name: string, modelType: ModelType) => {
      const model: BaseModel = new modelType();

      for (const reader of [undefined, ...READERS]) {
        const held: HeldPermissions = memberHolding(reader ? [reader] : []);

        expect({
          reader: reader || "none",
          columns: readable(held, model, listsNow(model)),
        }).toEqual({
          reader: reader || "none",
          columns: readable(held, model, listsBefore(model)),
        });
      }
    },
  );

  test.each(
    MODEL_TYPES.map((modelType: ModelType): [string, ModelType] => {
      return [modelType.name, modelType];
    }),
  )(
    "%s: an API key, whatever one permission it was given, reads the same columns - through Project API Key where it read through the SSO marker",
    (_name: string, modelType: ModelType) => {
      const model: BaseModel = new modelType();

      for (const reader of [undefined, ...READERS]) {
        const permissions: Array<Permission> = reader ? [reader] : [];

        expect({
          reader: reader || "none",
          columns: readable(keyHolding(permissions), model, listsNow(model)),
        }).toEqual({
          reader: reader || "none",
          columns: readable(
            keyBeforeHolding(permissions),
            model,
            listsBefore(model),
          ),
        });
      }
    },
  );

  test("a key given nothing still reads every setting it read through the SSO marker: the project's, and its SSO providers' names", () => {
    const project: Project = new Project();
    const now: Array<string> = readable(
      keyHolding([]),
      project,
      listsNow(project),
    );

    expect(now).toEqual(
      expect.arrayContaining([
        "securityTrustedProxies",
        "securityRiskCaseThreshold",
        "defaultPagingLadder",
        "enableAi",
        "incidentNumberPrefix",
        "smsOrCallCurrentBalanceInUSDCents",
      ]),
    );
    expect(now.length).toBeGreaterThan(150);

    const sso: ProjectSSO = new ProjectSSO();

    expect(readable(keyHolding([]), sso, listsNow(sso))).toEqual(
      expect.arrayContaining(["name", "description", "isEnabled"]),
    );
  });

  test("the master key's set reads the same columns", async () => {
    const master: UserTenantAccessPermission =
      await APIKeyAccessPermission.getMasterApiTenantAccessPermission(
        PROJECT_ID,
      );

    for (const modelType of MODEL_TYPES) {
      const model: BaseModel = new modelType();

      expect(
        readable(heldOf(master, KEY_GLOBALS), model, listsNow(model)),
      ).toEqual(
        readable(
          heldOf(defaultsWith([Permission.ProjectOwner]), KEY_GLOBALS),
          model,
          listsBefore(model),
        ),
      );
    }
  });

  test("a workflow's step, which holds Project User as a member does, reads the same columns", () => {
    const step: UserTenantAccessPermission =
      WorkflowPrincipal.getTenantAccessPermission(PROJECT_ID);

    for (const modelType of MODEL_TYPES) {
      const model: BaseModel = new modelType();
      const held: HeldPermissions = heldOf(step, KEY_GLOBALS);

      expect(readable(held, model, listsNow(model))).toEqual(
        readable(held, model, listsBefore(model)),
      );
    }
  });
});

describe("a session that has not signed in with the SSO its project requires (#11653)", () => {
  // Across projects, as the request middleware gives it: weighed alone.
  const awaiting: HeldPermissions = heldOf(
    UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission(PROJECT_ID),
    [],
  );

  // Before: the rows every set starts with, beside what every signed-in user holds.
  const awaitingBefore: HeldPermissions = heldOf(
    UserPermissionUtil.getDefaultUserTenantAccessPermission(PROJECT_ID),
    SIGNED_IN,
  );

  test("before, it read nearly every setting of the project: Trusted Proxies, the risk-case threshold, the paging ladder, the billing record", () => {
    const project: Project = new Project();
    const before: Array<string> = readable(
      awaitingBefore,
      project,
      listsBefore(project),
    );

    expect(before).toEqual(
      expect.arrayContaining([
        "securityTrustedProxies",
        "securityTrustPrivateAddresses",
        "securityRiskCaseThreshold",
        "defaultPagingLadder",
        "paymentProviderPlanId",
        "smsOrCallCurrentBalanceInUSDCents",
        "enableAi",
      ]),
    );
    expect(before.length).toBeGreaterThan(150);
  });

  test("now it reads the project list's columns alone: its id, name and slug, and its sign-in rules", () => {
    const project: Project = new Project();

    expect(readable(awaiting, project, listsNow(project))).toEqual(
      allowedColumnsOf("Project"),
    );
    expect(allowedColumnsOf("Project")).toEqual(
      [
        "_id",
        "createdAt",
        "deletedAt",
        "manageSignInWithSso",
        "name",
        "requireSsoForLogin",
        "requireSsoWithSsoProviderId",
        "slug",
        "updatedAt",
      ].sort(),
    );
  });

  test("and nothing of the project's SSO providers or promo codes, which the SSO page reads as root", () => {
    for (const modelType of [ProjectSSO, ProjectOIDC, PromoCode]) {
      const model: BaseModel = new modelType();

      expect({
        model: modelType.name,
        columns: readable(awaiting, model, listsNow(model)),
      }).toEqual({ model: modelType.name, columns: [] });
    }
  });

  test("before, it read the SSO providers' tables too", () => {
    const sso: ProjectSSO = new ProjectSSO();

    expect(
      readable(awaitingBefore, sso, listsBefore(sso)).length,
    ).toBeGreaterThan(5);
  });
});
