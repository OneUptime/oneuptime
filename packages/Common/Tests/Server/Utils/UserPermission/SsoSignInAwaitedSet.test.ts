import DatabaseRequestType from "../../../../Server/Types/BaseDatabase/DatabaseRequestType";
import QueryPermission from "../../../../Server/Types/Database/Permissions/QueryPermission";
import SelectPermission from "../../../../Server/Types/Database/Permissions/SelectPermission";
import SortValidator from "../../../../Server/Types/Database/Permissions/SortValidator";
import TablePermission from "../../../../Server/Types/Database/Permissions/TablePermission";
import CallerPermission from "../../../../Server/Utils/Permission/CallerPermission";
import UserPermissionUtil from "../../../../Server/Utils/UserPermission/UserPermission";
import Label from "../../../../Models/DatabaseModels/Label";
import Project from "../../../../Models/DatabaseModels/Project";
import ProjectSSO from "../../../../Models/DatabaseModels/ProjectSso";
import TeamMember from "../../../../Models/DatabaseModels/TeamMember";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import DatabaseCommonInteractionPropsUtil, {
  PermissionType,
} from "../../../../Types/BaseDatabase/DatabaseCommonInteractionPropsUtil";
import FilterGroups from "../../../../Types/BaseDatabase/FilterGroups";
import MultiSearch from "../../../../Types/BaseDatabase/MultiSearch";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../../Types/Permission";
import Reseller from "../../../../Models/DatabaseModels/Reseller";
import {
  PROJECT_LIST_COLUMNS_BEFORE_SSO_SIGN_IN,
  getProjectBeforeSsoSignIn,
} from "../../../../Utils/Project/ProjectBeforeSsoSignIn";
import { ON_HIGHEST_PLAN } from "../../TestingUtils/RequestPlan";
import { describe, expect, test } from "@jest/globals";

/*
 * THE SET A REQUEST ACROSS PROJECTS GIVES A PROJECT WHOSE SSO REQUIREMENT
 * THE SESSION HAS NOT MET (#11653).
 *
 * It held the rows every set starts with - Logged in User and the SSO
 * marker - and was weighed with the caller's global permissions beside
 * them, so the project answered whatever named the marker (nearly every
 * setting) and whatever every signed-in user reads (their own rows). It
 * holds the marker alone now, flagged, and every check weighs it alone: the
 * CRUD path (DatabaseCommonInteractionPropsUtil) and the route guards
 * (CallerPermission), which no longer take it for membership.
 */

const AWAITING: ObjectID = new ObjectID("6a000000-0000-4000-8000-0000000000a1");
const MEMBER_OF: ObjectID = new ObjectID(
  "6a000000-0000-4000-8000-0000000000a2",
);
const USER_ID: ObjectID = new ObjectID("6a000000-0000-4000-8000-0000000000b1");

const SIGNED_IN: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];

const row: (permission: Permission) => UserPermission = (
  permission: Permission,
): UserPermission => {
  return {
    permission,
    labelIds: [],
    isBlockPermission: false,
    _type: "UserPermission",
  };
};

const memberSet: (projectId: ObjectID) => UserTenantAccessPermission = (
  projectId: ObjectID,
): UserTenantAccessPermission => {
  const defaults: UserTenantAccessPermission =
    UserPermissionUtil.getDefaultUserTenantAccessPermission(projectId);

  return UserPermissionUtil.withProjectUserPermission({
    ...defaults,
    permissions: [...defaults.permissions, row(Permission.ProjectMember)],
  });
};

// A request across projects, as the middleware leaves it, weighed in `tenantId`.
const acrossProjectsIn: (
  tenantId: ObjectID,
  awaitingSet?: UserTenantAccessPermission,
) => DatabaseCommonInteractionProps = (
  tenantId: ObjectID,
  awaitingSet?: UserTenantAccessPermission,
): DatabaseCommonInteractionProps => {
  return {
    userId: USER_ID,
    tenantId: tenantId,
    ...ON_HIGHEST_PLAN,
    userGlobalAccessPermission: {
      projectIds: [AWAITING, MEMBER_OF],
      globalPermissions: [...SIGNED_IN],
      _type: "UserGlobalAccessPermission",
    },
    userTenantAccessPermission: {
      [AWAITING.toString()]:
        awaitingSet ||
        UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission(AWAITING),
      [MEMBER_OF.toString()]: memberSet(MEMBER_OF),
    },
  };
};

const permissionsOf: (rows: Array<UserPermission>) => Array<string> = (
  rows: Array<UserPermission>,
): Array<string> => {
  return rows
    .map((item: UserPermission): string => {
      return item.permission;
    })
    .sort();
};

type ModelType = { new (): BaseModel };

// Whether the props read `select` of a `modelType` record, as the CRUD path asks.
const reads: (
  modelType: ModelType,
  select: Record<string, boolean>,
  props: DatabaseCommonInteractionProps,
) => boolean = (
  modelType: ModelType,
  select: Record<string, boolean>,
  props: DatabaseCommonInteractionProps,
): boolean => {
  try {
    TablePermission.checkTableLevelPermissions(
      modelType,
      props,
      DatabaseRequestType.Read,
    );
    SelectPermission.checkSelectPermission(modelType, select as never, props);
    return true;
  } catch {
    return false;
  }
};

describe("UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission", () => {
  test("holds the SSO marker alone - not Logged in User, not Project User - and says what it is", () => {
    const set: UserTenantAccessPermission =
      UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission(AWAITING);

    expect(set).toEqual({
      projectId: AWAITING,
      permissions: [row(Permission.UnAuthorizedSsoUser)],
      isBlockPermission: false,
      isSsoSignInAwaited: true,
      _type: "UserTenantAccessPermission",
    });
    expect(UserPermissionUtil.isSsoSignInAwaited(set)).toBe(true);
  });

  test("no other set says so: the rows every set starts with, a member's, none", () => {
    expect(
      UserPermissionUtil.isSsoSignInAwaited(
        UserPermissionUtil.getDefaultUserTenantAccessPermission(MEMBER_OF),
      ),
    ).toBe(false);
    expect(UserPermissionUtil.isSsoSignInAwaited(memberSet(MEMBER_OF))).toBe(
      false,
    );
    expect(UserPermissionUtil.isSsoSignInAwaited(null)).toBe(false);
    expect(UserPermissionUtil.isSsoSignInAwaited(undefined)).toBe(false);
  });

  test("a fresh set each time: changing one changes no other", () => {
    const first: UserTenantAccessPermission =
      UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission(AWAITING);
    first.permissions.push(row(Permission.ProjectAdmin));

    expect(
      permissionsOf(
        UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission(AWAITING)
          .permissions,
      ),
    ).toEqual([Permission.UnAuthorizedSsoUser]);
  });
});

describe("the CRUD path weighs it alone (DatabaseCommonInteractionPropsUtil)", () => {
  test("its allow rows are the marker, and none of the caller's global permissions", () => {
    expect(
      permissionsOf(
        DatabaseCommonInteractionPropsUtil.getUserPermissions(
          acrossProjectsIn(AWAITING),
          PermissionType.Allow,
        ),
      ),
    ).toEqual([Permission.UnAuthorizedSsoUser]);
    expect(
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        acrossProjectsIn(AWAITING),
        PermissionType.Block,
      ),
    ).toEqual([]);
    expect(
      permissionsOf(
        DatabaseCommonInteractionPropsUtil.getPermissionRows(
          acrossProjectsIn(AWAITING),
        ),
      ),
    ).toEqual([Permission.UnAuthorizedSsoUser]);
  });

  test("the caller's other projects are weighed as before: global permissions, then their rows", () => {
    expect(
      permissionsOf(
        DatabaseCommonInteractionPropsUtil.getUserPermissions(
          acrossProjectsIn(MEMBER_OF),
          PermissionType.Allow,
        ),
      ),
    ).toEqual(
      [
        ...SIGNED_IN,
        Permission.CurrentUser,
        Permission.UnAuthorizedSsoUser,
        Permission.ProjectMember,
        Permission.ProjectUser,
      ].sort(),
    );
  });

  test("the set is found only for the project the props are for", () => {
    expect(
      DatabaseCommonInteractionPropsUtil.getSsoSignInAwaitedSet(
        acrossProjectsIn(AWAITING),
      )?.projectId,
    ).toEqual(AWAITING);
    expect(
      DatabaseCommonInteractionPropsUtil.getSsoSignInAwaitedSet(
        acrossProjectsIn(MEMBER_OF),
      ),
    ).toBeUndefined();
    expect(
      DatabaseCommonInteractionPropsUtil.getSsoSignInAwaitedSet({
        ...acrossProjectsIn(AWAITING),
        tenantId: undefined,
      }),
    ).toBeUndefined();
  });

  test("so the project answers its project-list columns, and nothing else of itself", () => {
    const props: DatabaseCommonInteractionProps = acrossProjectsIn(AWAITING);

    expect(
      reads(
        Project,
        {
          _id: true,
          name: true,
          slug: true,
          requireSsoForLogin: true,
          requireSsoWithSsoProviderId: true,
          manageSignInWithSso: true,
        },
        props,
      ),
    ).toBe(true);

    for (const setting of [
      "securityTrustedProxies",
      "securityRiskCaseThreshold",
      "defaultPagingLadder",
      "enableAi",
      "paymentProviderPlanId",
      "incidentNumberPrefix",
      "smsOrCallCurrentBalanceInUSDCents",
      "isBlocked",
      "createdAt",
      "updatedAt",
      "deletedAt",
      "version",
    ]) {
      expect({
        setting,
        read: reads(Project, { [setting]: true }, props),
      }).toEqual({ setting, read: false });
    }
  });

  test("metadata columns (createdAt, updatedAt, deletedAt, version) are refused in select, filter and sort for an SSO-awaited set (#11705), while _id and allowed columns pass", () => {
    const awaitingProps: DatabaseCommonInteractionProps =
      acrossProjectsIn(AWAITING);
    const memberProps: DatabaseCommonInteractionProps =
      acrossProjectsIn(MEMBER_OF);
    const metadataColumns: Array<string> = [
      "createdAt",
      "updatedAt",
      "deletedAt",
      "version",
    ];

    for (const column of metadataColumns) {
      expect(() => {
        SelectPermission.checkSelectPermission(
          Project,
          { _id: true, [column]: true } as never,
          awaitingProps,
        );
      }).toThrow(NotAuthorizedException);

      expect(() => {
        QueryPermission.checkQueryPermission(
          Project,
          { [column]: new Date() } as never,
          awaitingProps,
        );
      }).toThrow(NotAuthorizedException);

      expect(() => {
        QueryPermission.checkQueryPermission(
          Project,
          {
            _search: new MultiSearch({ fields: [column], value: "2026" }),
          } as never,
          awaitingProps,
        );
      }).toThrow(NotAuthorizedException);

      expect(() => {
        QueryPermission.checkQueryPermission(
          Project,
          {
            filterGroups: new FilterGroups({
              groups: [
                {
                  [column]: column === "version" ? 1 : "2026-01-01T00:00:00Z",
                },
              ],
            }),
          } as never,
          awaitingProps,
        );
      }).toThrow(NotAuthorizedException);

      expect(() => {
        SortValidator.checkSortPermission({
          modelType: Project,
          query: {},
          sort: { [column]: SortOrder.Descending },
          props: awaitingProps,
        });
      }).toThrow(NotAuthorizedException);

      // A project the member has signed in to still allows selecting, filtering and sorting them.
      expect(() => {
        SelectPermission.checkSelectPermission(
          Project,
          { _id: true, [column]: true } as never,
          memberProps,
        );
        QueryPermission.checkQueryPermission(
          Project,
          { [column]: new Date() } as never,
          memberProps,
        );
        SortValidator.checkSortPermission({
          modelType: Project,
          query: {},
          sort: { [column]: SortOrder.Descending },
          props: memberProps,
        });
      }).not.toThrow();
    }

    // _id and name remain allowed in select, filter and sort before SSO sign-in.
    expect(() => {
      SelectPermission.checkSelectPermission<Project>(
        Project,
        { _id: true, name: true },
        awaitingProps,
      );
      QueryPermission.checkQueryPermission<Project>(
        Project,
        { _id: AWAITING, name: "Payments" },
        awaitingProps,
      );
      SortValidator.checkSortPermission({
        modelType: Project,
        query: {},
        sort: { _id: SortOrder.Ascending, name: SortOrder.Ascending },
        props: awaitingProps,
      });
    }).not.toThrow();
  });

  test("and no other table: not what every signed-in user reads of their own (TeamMember), not the members' furniture (Label), not its SSO providers", () => {
    const props: DatabaseCommonInteractionProps = acrossProjectsIn(AWAITING);

    expect(reads(TeamMember, { _id: true }, props)).toBe(false);
    expect(reads(Label, { _id: true }, props)).toBe(false);
    expect(reads(ProjectSSO, { _id: true }, props)).toBe(false);
  });

  test("with the set as it was before #11653 - the rows every set starts with, weighed with the global permissions - it read its own rows and the project's settings", () => {
    const before: DatabaseCommonInteractionProps = acrossProjectsIn(
      AWAITING,
      UserPermissionUtil.getDefaultUserTenantAccessPermission(AWAITING),
    );

    // Logged in User, from the set or the global permissions.
    expect(reads(TeamMember, { _id: true }, before)).toBe(true);

    // Name still answers; the settings are kept from it now by their lists.
    expect(reads(Project, { _id: true, name: true }, before)).toBe(true);
  });

  test("a member of the project is answered as before", () => {
    const props: DatabaseCommonInteractionProps = acrossProjectsIn(MEMBER_OF);

    expect(
      reads(
        Project,
        { _id: true, name: true, securityTrustedProxies: true, enableAi: true },
        props,
      ),
    ).toBe(true);
    expect(reads(Label, { _id: true, name: true }, props)).toBe(true);
    expect(reads(TeamMember, { _id: true }, props)).toBe(true);
  });
});

describe("the route guards weigh it alone, and not as membership (CallerPermission)", () => {
  test("it is not membership: the placeholder that keeps the project in the list", () => {
    const props: DatabaseCommonInteractionProps = acrossProjectsIn(AWAITING);

    expect(CallerPermission.isProjectMember(props, AWAITING)).toBe(false);
    expect(CallerPermission.isProjectMember(props, MEMBER_OF)).toBe(true);
  });

  test("it holds the marker alone there: no Logged in User, no Public, no Project User", () => {
    const props: DatabaseCommonInteractionProps = acrossProjectsIn(AWAITING);

    expect(CallerPermission.getHeld(props, AWAITING).allowed).toEqual([
      Permission.UnAuthorizedSsoUser,
    ]);

    for (const permission of [
      Permission.CurrentUser,
      Permission.User,
      Permission.ProjectUser,
    ]) {
      expect({
        permission,
        holds: CallerPermission.holdsAnyOf(props, [permission], {
          projectId: AWAITING,
        }),
      }).toEqual({ permission, holds: false });
    }
  });

  test("the caller's other projects: the global permissions and their rows, as before", () => {
    const props: DatabaseCommonInteractionProps = acrossProjectsIn(MEMBER_OF);

    expect(
      CallerPermission.holdsAnyOf(props, [Permission.ProjectUser], {
        projectId: MEMBER_OF,
      }),
    ).toBe(true);
    expect(
      CallerPermission.holdsAnyOf(props, [Permission.CurrentUser], {
        projectId: MEMBER_OF,
      }),
    ).toBe(true);
  });
});

describe("the project as the Dashboard's project list answers it before the SSO sign-in (getProjectBeforeSsoSignIn)", () => {
  const fullProject: () => Project = (): Project => {
    const project: Project = new Project();
    project._id = AWAITING.toString();
    project.name = "Payments";
    project.slug = "payments";
    project.isBlocked = false;
    project.trialEndsAt = new Date("2026-12-24T00:00:00.000Z");
    project.paymentProviderPlanId = "plan_scale";
    project.enableAi = true;
    project.requireSsoForLogin = true;
    project.resellerId = ObjectID.generate();
    project.reseller = new Reseller();
    return project;
  };

  test("is what the picker draws: the id, the name, and whether it is blocked", () => {
    expect([...PROJECT_LIST_COLUMNS_BEFORE_SSO_SIGN_IN]).toEqual([
      "_id",
      "name",
      "isBlocked",
    ]);
  });

  test("a new record with those columns alone, a project that is not blocked saying so", () => {
    const original: Project = fullProject();
    const answered: Project = getProjectBeforeSsoSignIn(original);

    expect(answered).not.toBe(original);
    expect(answered).toBeInstanceOf(Project);
    expect(answered._id).toBe(AWAITING.toString());
    expect(answered.id?.toString()).toBe(AWAITING.toString());
    expect(answered.name).toBe("Payments");
    expect(answered.isBlocked).toBe(false);

    for (const column of [
      "slug",
      "trialEndsAt",
      "paymentProviderPlanId",
      "enableAi",
      "requireSsoForLogin",
      "resellerId",
      "reseller",
    ]) {
      expect({
        column,
        value: (answered as unknown as Record<string, unknown>)[column],
      }).toEqual({ column, value: undefined });
    }

    // The original is left as it was.
    expect(original.paymentProviderPlanId).toBe("plan_scale");
  });

  test("a blocked project says it is blocked", () => {
    const original: Project = fullProject();
    original.isBlocked = true;

    expect(getProjectBeforeSsoSignIn(original).isBlocked).toBe(true);
  });

  test("what the project was not read with stays unset", () => {
    const original: Project = new Project();
    original._id = AWAITING.toString();

    const answered: Project = getProjectBeforeSsoSignIn(original);

    expect(answered.name).toBeUndefined();
    expect(answered.isBlocked).toBeUndefined();
  });
});
