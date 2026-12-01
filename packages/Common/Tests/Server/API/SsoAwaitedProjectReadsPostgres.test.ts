import { mockRouter } from "./Helpers";
import PostgresListRouteHarness, {
  ListedPage,
  valuesOf,
} from "./PostgresListRouteHarness";
import ProjectAPI from "../../../Server/API/ProjectAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ProjectService from "../../../Server/Services/ProjectService";
import APIKeyAccessPermission from "../../../Server/Utils/APIKey/AccessPermission";
import HashedApiKey from "../../../Server/Utils/APIKey/HashedApiKey";
import SsoSignInMethods from "../../../Server/Utils/SsoSignInMethods";
import UserPermissionUtil from "../../../Server/Utils/UserPermission/UserPermission";
import GreaterThan from "../../../Types/BaseDatabase/GreaterThan";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Project from "../../../Models/DatabaseModels/Project";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import TableColumnType from "../../../Types/Database/TableColumnType";
import Dictionary from "../../../Types/Dictionary";
import SsoAuthorizationException from "../../../Types/Exception/SsoAuthorizationException";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "../../../Types/HeldPermissions";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import { ProjectSignInMethods } from "../../../Types/SSO/SignInMethods";
import { PROJECT_LIST_COLUMNS_BEFORE_SSO_SIGN_IN } from "../../../Utils/Project/ProjectBeforeSsoSignIn";
import { LISTS_READ_BEFORE_SSO_SIGN_IN } from "../../Models/DatabaseModels/UnAuthorizedSsoUserReads";
import { EXCLUDED_COLUMN_NAMES } from "../../../../App/Tests/Dashboard/RelationSelectScan";
import { getJestSpyOn } from "../../Spy";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A MEMBER WHO HAS NOT SIGNED IN WITH THE SSO THEIR PROJECT REQUIRES, IN A
 * REQUEST ACROSS PROJECTS, THROUGH THE REAL SERVER ON MIGRATED POSTGRES
 * (#11653).
 *
 * A request in that one project refuses them (SsoAuthorizationException).
 * Across projects the project was answered with the rows every caller's
 * set starts with - and the SSO marker among them opened nearly every
 * setting of the project: POST /project/get-list across projects answered
 * its Trusted Proxies, its risk-case threshold, its plan and its balance.
 * Here a person in two projects - one that requires SSO, one that does
 * not - reads both through the routes the app registers: the real user
 * middleware reading their teams and the projects' sign-in rules from the
 * tables (ProjectService.getRequireSsoForLogin is not stood in for), the
 * permission pipeline and TypeORM.
 *
 * On the code before #11653 - the marker back on the settings' lists, the
 * project given the rows every set starts with - the settings are read.
 * Now the project answers only what sends them to sign in with SSO: its id,
 * name and slug, and its sign-in rules, as the mobile app reads its project
 * list; every other column leaves it out. Once they sign in with SSO, and
 * in the project that does not require it, they read what they read before;
 * so do the project's API keys, which SSO does not apply to. The
 * Dashboard's project list (list-user-projects, read as root) names the
 * project for its picker and tells nothing else of it before the sign-in,
 * a request in it still sends them to the SSO page, and that page's
 * providers are read as before.
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true (see the harness).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_PICKER_SEARCH_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

jest.mock("../../../Server/Utils/Express", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/Utils/Express",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      ...((actual["default"] as Record<string, unknown>) || {}),
      getRouter: () => {
        return mockRouter;
      },
    },
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEntityResponse: jest.fn(),
      sendEntityArrayResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
      sendEmptySuccessResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      setNoCacheHeaders: jest.fn(),
    },
  };
});

// The data source is the harness's; the app's own needs no migrations.
jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

// The settings both projects hold, as stored: what a read that answers must say.
const SETTINGS: JSONObject = {
  securityTrustedProxies: "10.20.0.0/16",
  securityTrustPrivateAddresses: true,
  securityRiskCaseThreshold: 65,
  enableAi: true,
  paymentProviderPlanId: "plan_scale_monthly",
  incidentNumberPrefix: "PAY-",
  smsOrCallCurrentBalanceInUSDCents: 4200,
  letCustomerSupportAccessProject: true,
};

const SETTINGS_SELECT: JSONObject = {
  _id: true,
  name: true,
  ...Object.fromEntries(
    Object.keys(SETTINGS).map((column: string): [string, boolean] => {
      return [column, true];
    }),
  ),
};

// What the mobile app's project list asks for (MobileApp/src/api/projects.ts).
const MOBILE_APP_SELECT: JSONObject = {
  _id: true,
  name: true,
  slug: true,
  requireSsoForLogin: true,
};

const PROJECT: Project = new Project();

// Every column of the project a select names one by one: not a relation.
const SELECTABLE_COLUMNS: Array<string> = Object.keys(
  PROJECT.getColumnAccessControlForAllColumns(),
)
  .filter((column: string): boolean => {
    const type: TableColumnType | undefined =
      PROJECT.getTableColumnMetadata(column)?.type;

    return (
      Boolean(type) &&
      type !== TableColumnType.Entity &&
      type !== TableColumnType.EntityArray &&
      !EXCLUDED_COLUMN_NAMES.includes(column)
    );
  })
  .sort();

// The project's columns a session that has not signed in with SSO may read.
const ALLOWED_COLUMNS: Array<string> = SELECTABLE_COLUMNS.filter(
  (column: string): boolean => {
    return Boolean(LISTS_READ_BEFORE_SSO_SIGN_IN[`Project.${column} read`]);
  },
);

const selectOf: (columns: Array<string>) => JSONObject = (
  columns: Array<string>,
): JSONObject => {
  const select: JSONObject = { _id: true };

  for (const column of columns) {
    select[column] = true;
  }

  return select;
};

/*
 * The project's lists as they were before #11653: the SSO marker where
 * Project API Key stands. Put in place of the model's own for a test.
 */
const putTheListsBefore11653Back: () => void = (): void => {
  const columnsOf: () => Dictionary<ColumnAccessControl> =
    Project.prototype.getColumnAccessControlForAllColumns;

  getJestSpyOn(
    Project.prototype,
    "getColumnAccessControlForAllColumns",
  ).mockImplementation(function (
    this: Project,
  ): Dictionary<ColumnAccessControl> {
    const columns: Dictionary<ColumnAccessControl> = columnsOf.call(this);
    const before: Dictionary<ColumnAccessControl> = {};

    for (const [column, control] of Object.entries(columns)) {
      before[column] = {
        ...control,
        read: ((control?.read as Array<Permission>) || []).map(
          (permission: Permission): Permission => {
            return permission === Permission.ProjectApiKey
              ? Permission.UnAuthorizedSsoUser
              : permission;
          },
        ),
      } as ColumnAccessControl;
    }

    return before;
  } as never);
};

/*
 * And the set a project awaiting the sign-in was given across projects
 * before #11653: the rows every caller's set starts with.
 */
const giveTheSetBefore11653: () => void = (): void => {
  getJestSpyOn(
    UserPermissionUtil,
    "getSsoSignInAwaitedTenantAccessPermission",
  ).mockImplementation(((projectId: ObjectID): UserTenantAccessPermission => {
    return UserPermissionUtil.getDefaultUserTenantAccessPermission(projectId);
  }) as never);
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

// The project's columns `held` may read, by the server's rule, with the lists as they are.
const readableBy: (held: HeldPermissions) => Array<string> = (
  held: HeldPermissions,
): Array<string> => {
  const columns: Dictionary<ColumnAccessControl> =
    PROJECT.getColumnAccessControlForAllColumns();

  return SELECTABLE_COLUMNS.filter((column: string): boolean => {
    return HeldPermissionsUtil.canSelectColumn(held, {
      column,
      isOperationalResource: PROJECT.isOperationalResource,
      tablePermissions: PROJECT.getReadPermissions(),
      readPermissions: (columns[column]?.read as Array<Permission>) || [],
    });
  });
};

const KEY_GLOBALS: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
  Permission.AuthenticatedRequest,
];

describePostgres(
  "a member who has not signed in with the SSO their project requires, across projects, through the real server (#11653)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "sso_awaited_reads",
      tables: [
        "ApiKey",
        "ApiKeyPermission",
        "ApiKeyPermissionLabel",
        "ApiKeyCustomRole",
        "ProjectSSO",
        "ProjectOIDC",
      ],
    });

    // The routes, as the app registers them.
    new ProjectAPI();

    const ssoProjectId: ObjectID = ObjectID.generate();
    const openProjectId: ObjectID = ObjectID.generate();

    // A Project Member in both projects, and one whose one role is a domain's.
    const person: ObjectID = ObjectID.generate();
    const monitorViewer: ObjectID = ObjectID.generate();

    // Two keys of the project that requires SSO: one given nothing, one a domain role.
    const bareKey: ObjectID = ObjectID.generate();
    const monitorViewerKey: ObjectID = ObjectID.generate();
    const monitorViewerKeyId: ObjectID = ObjectID.generate();

    const rowFor: (
      page: ListedPage<BaseModel>,
      projectId: ObjectID,
    ) => Dictionary<unknown> | undefined = (
      page: ListedPage<BaseModel>,
      projectId: ObjectID,
    ): Dictionary<unknown> | undefined => {
      return page.rows.find((row: BaseModel): boolean => {
        return row._id?.toString() === projectId.toString();
      }) as unknown as Dictionary<unknown> | undefined;
    };

    // The projects a list across projects answered, by id.
    const projectsIn: (page: ListedPage<BaseModel>) => Array<string> = (
      page: ListedPage<BaseModel>,
    ): Array<string> => {
      return valuesOf(page, "_id").sort();
    };

    const signInWithSso: () => void = (): void => {
      getJestSpyOn(
        UserMiddleware,
        "isSsoSatisfiedForProject",
      ).mockResolvedValue(true as never);
    };

    beforeAll(async () => {
      await harness.setUp();

      // The projects' own sign-in rules are read from the table (#11653).
      jest.mocked(ProjectService.getRequireSsoForLogin).mockRestore();
      ProjectService.forgetSignInRules();

      for (const [projectId, name, requiresSso] of [
        [ssoProjectId, "Payments", true],
        [openProjectId, "Search", false],
      ] as Array<[ObjectID, string, boolean]>) {
        await harness.insertProject(projectId, name);
        await harness.query(
          `UPDATE "${harness.schema}"."Project"
           SET "requireSsoForLogin" = $2,
               "securityTrustedProxies" = $3,
               "securityTrustPrivateAddresses" = $4,
               "securityRiskCaseThreshold" = $5,
               "enableAi" = $6,
               "paymentProviderPlanId" = $7,
               "incidentNumberPrefix" = $8,
               "smsOrCallCurrentBalanceInUSDCents" = $9,
               "letCustomerSupportAccessProject" = $10,
               "trialEndsAt" = $11,
               "productSettings" = $12
           WHERE "_id" = $1`,
          [
            projectId.toString(),
            requiresSso,
            SETTINGS["securityTrustedProxies"],
            SETTINGS["securityTrustPrivateAddresses"],
            SETTINGS["securityRiskCaseThreshold"],
            SETTINGS["enableAi"],
            SETTINGS["paymentProviderPlanId"],
            SETTINGS["incidentNumberPrefix"],
            SETTINGS["smsOrCallCurrentBalanceInUSDCents"],
            SETTINGS["letCustomerSupportAccessProject"],
            new Date("2026-12-24T00:00:00.000Z"),
            JSON.stringify({ hidden: ["Logs"] }),
          ],
        );
      }

      await harness.insertMember({
        userId: person,
        projectId: ssoProjectId,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
      });
      await harness.insertTeamPermission({
        userId: person,
        projectId: openProjectId,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
      });
      await harness.insertMember({
        userId: monitorViewer,
        projectId: ssoProjectId,
        teamId: ObjectID.generate(),
        permission: Permission.MonitorViewer,
      });

      for (const [key, id, name] of [
        [bareKey, ObjectID.generate(), "Terraform"],
        [monitorViewerKey, monitorViewerKeyId, "Status board"],
      ] as Array<[ObjectID, ObjectID, string]>) {
        await harness.insert("ApiKey", {
          _id: id,
          projectId: ssoProjectId,
          name: name,
          slug: `key-${id.toString()}`,
          apiKey: HashedApiKey.hash(key),
          expiresAt: new Date(Date.now() + 24 * 60 * 60 * 1000),
          version: 1,
        });
      }

      await harness.insert("ApiKeyPermission", {
        _id: ObjectID.generate(),
        projectId: ssoProjectId,
        apiKeyId: monitorViewerKeyId,
        permission: Permission.MonitorViewer,
        isBlockPermission: false,
        version: 1,
      });

      // The provider the SSO page offers.
      await harness.insert("ProjectSSO", {
        _id: ObjectID.generate(),
        projectId: ssoProjectId,
        name: "Okta",
        description: "Sign in with the company's Okta",
        signatureMethod: "RSA-SHA256",
        digestMethod: "SHA256",
        signOnURL: "https://example.okta.com/app/sso/saml",
        issuerURL: "https://example.okta.com",
        publicCertificate: "-----BEGIN CERTIFICATE-----",
        isEnabled: true,
        version: 1,
      });
    }, 600000);

    afterEach(() => {
      // This suite's own stand-ins; the harness's stay until tearDown.
      for (const restore of [
        (): void => {
          jest.mocked(UserMiddleware.isSsoSatisfiedForProject).mockRestore?.();
        },
        (): void => {
          jest
            .mocked(Project.prototype.getColumnAccessControlForAllColumns)
            .mockRestore?.();
        },
        (): void => {
          jest
            .mocked(
              UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission,
            )
            .mockRestore?.();
        },
        (): void => {
          jest
            .mocked(UserMiddleware.getProjectsAwaitingSsoSignIn)
            .mockRestore?.();
        },
      ]) {
        restore();
      }
    });

    afterAll(async () => {
      await harness.tearDown();
    });

    test("the suite weighs every column of the project, and the allowlist's are among them", () => {
      expect(SELECTABLE_COLUMNS.length).toBeGreaterThan(150);
      expect(ALLOWED_COLUMNS).toEqual(
        [
          "manageSignInWithSso",
          "name",
          "requireSsoForLogin",
          "requireSsoWithSsoProviderId",
          "slug",
        ].sort(),
      );
    });

    describe("on the code before #11653, the project's settings were read across projects", () => {
      test("POST /project/get-list across projects answers the project that requires SSO with its Trusted Proxies, risk-case threshold, plan and balance", async () => {
        putTheListsBefore11653Back();
        giveTheSetBefore11653();

        const page: ListedPage<BaseModel> = await harness.listAcrossProjects({
          path: "/project",
          query: {},
          select: SETTINGS_SELECT,
          limit: 10,
          userId: person,
        });

        expect(projectsIn(page)).toEqual(
          [ssoProjectId.toString(), openProjectId.toString()].sort(),
        );
        expect(rowFor(page, ssoProjectId)).toMatchObject({
          name: "Payments",
          ...SETTINGS,
        });
      });
    });

    describe("now, before the person signs in with that project's SSO", () => {
      test("the settings' read leaves the project out, and answers the project that does not require SSO in full", async () => {
        const page: ListedPage<BaseModel> = await harness.listAcrossProjects({
          path: "/project",
          query: {},
          select: SETTINGS_SELECT,
          limit: 10,
          userId: person,
        });

        expect(projectsIn(page)).toEqual([openProjectId.toString()]);
        expect(rowFor(page, openProjectId)).toMatchObject({
          name: "Search",
          ...SETTINGS,
        });
      });

      test("its project-list columns are answered: its id, name and slug, and its sign-in rules", async () => {
        const page: ListedPage<BaseModel> = await harness.listAcrossProjects({
          path: "/project",
          query: {},
          select: selectOf(ALLOWED_COLUMNS),
          limit: 10,
          userId: person,
        });

        expect(projectsIn(page)).toEqual(
          [ssoProjectId.toString(), openProjectId.toString()].sort(),
        );

        const row: Dictionary<unknown> = rowFor(page, ssoProjectId)!;

        expect(row).toMatchObject({
          name: "Payments",
          slug: ssoProjectId.toString(),
          requireSsoForLogin: true,
          manageSignInWithSso: false,
        });
        expect(row["securityTrustedProxies"]).toBeUndefined();
      });

      test("the mobile app's project list - its select, sorted by name - lists the project, so the app can offer the SSO sign-in", async () => {
        const page: ListedPage<BaseModel> = await harness.listAcrossProjects({
          path: "/project",
          query: {},
          select: MOBILE_APP_SELECT,
          sort: { name: "ASC" },
          limit: 100,
          userId: person,
        });

        expect(valuesOf(page, "name")).toEqual(["Payments", "Search"]);
        expect(valuesOf(page, "requireSsoForLogin")).toEqual(["true", "false"]);
      });

      test("every other column, one by one, leaves the project out", async () => {
        const leaked: Array<string> = [];

        for (const column of SELECTABLE_COLUMNS) {
          if (ALLOWED_COLUMNS.includes(column)) {
            continue;
          }

          let answered: Array<string> = [];

          try {
            answered = projectsIn(
              await harness.listAcrossProjects({
                path: "/project",
                query: {},
                select: { _id: true, name: true, [column]: true },
                limit: 10,
                userId: person,
              }),
            );
          } catch {
            // Refused in every project: a column no member reads.
            answered = [];
          }

          if (answered.includes(ssoProjectId.toString())) {
            leaked.push(column);
          }
        }

        expect(leaked).toEqual([]);
      }, 600000);

      test("a filter or a sort on a setting leaves it out too: where it falls says what it holds", async () => {
        const filtered: ListedPage<BaseModel> =
          await harness.listAcrossProjects({
            path: "/project",
            query: { enableAi: true },
            select: { _id: true, name: true },
            limit: 10,
            userId: person,
          });

        expect(projectsIn(filtered)).toEqual([openProjectId.toString()]);

        const sorted: ListedPage<BaseModel> = await harness.listAcrossProjects({
          path: "/project",
          query: {},
          select: { _id: true, name: true },
          sort: { securityRiskCaseThreshold: "ASC" },
          limit: 10,
          userId: person,
        });

        expect(projectsIn(sorted)).toEqual([openProjectId.toString()]);
      });

      test("row metadata columns (createdAt, updatedAt, deletedAt, version) leave the SSO-awaited project out in select, filter and sort (#11705)", async () => {
        for (const column of [
          "createdAt",
          "updatedAt",
          "deletedAt",
          "version",
        ]) {
          const selected: ListedPage<BaseModel> =
            await harness.listAcrossProjects({
              path: "/project",
              query: {},
              select: { _id: true, name: true, [column]: true },
              limit: 10,
              userId: person,
            });

          expect({ column, projects: projectsIn(selected) }).toEqual({
            column,
            projects: [openProjectId.toString()],
          });

          const filterValue: unknown =
            column === "version"
              ? 1
              : column === "deletedAt"
                ? new IsNull()
                : new GreaterThan(new Date("2020-01-01"));

          const filtered: ListedPage<BaseModel> =
            await harness.listAcrossProjects({
              path: "/project",
              query: {
                [column]: filterValue,
              },
              select: { _id: true, name: true },
              limit: 10,
              userId: person,
            });

          expect({ column, projects: projectsIn(filtered) }).toEqual({
            column,
            projects: [openProjectId.toString()],
          });

          const sorted: ListedPage<BaseModel> =
            await harness.listAcrossProjects({
              path: "/project",
              query: {},
              select: { _id: true, name: true },
              sort: { [column]: "DESC" },
              limit: 10,
              userId: person,
            });

          expect({ column, projects: projectsIn(sorted) }).toEqual({
            column,
            projects: [openProjectId.toString()],
          });
        }
      });

      test("a request in that one project still refuses them, which is what sends the Dashboard to its SSO page", async () => {
        await expect(
          harness.getItem({
            path: "/project",
            id: ssoProjectId,
            select: { _id: true, name: true },
            userId: person,
            projectId: ssoProjectId,
          }),
        ).rejects.toThrow(new SsoAuthorizationException().message);
      });

      test("the SSO page's providers are read as before: as root, by the project's id", async () => {
        const methods: ProjectSignInMethods =
          await SsoSignInMethods.getProjectSignInMethods(ssoProjectId);

        expect(
          methods.ssoProviders.map((provider: { name: string }) => {
            return provider.name;
          }),
        ).toEqual(["Okta"]);
      });
    });

    describe("the Dashboard's project list (list-user-projects, read as root)", () => {
      test("names the project for its picker - its id, its name, whether it is blocked - and tells nothing else of it", async () => {
        const projects: Array<BaseModel> = await harness.listUserProjects({
          userId: person,
        });

        const awaiting: Dictionary<unknown> = projects.find(
          (project: BaseModel): boolean => {
            return project._id?.toString() === ssoProjectId.toString();
          },
        ) as unknown as Dictionary<unknown>;

        expect(awaiting).toBeDefined();
        expect(awaiting["name"]).toBe("Payments");
        expect(awaiting["isBlocked"]).toBe(false);

        // Every column of the project it carries a value in.
        const told: Array<string> = Object.keys(awaiting).filter(
          (column: string): boolean => {
            return (
              PROJECT.isTableColumn(column) && awaiting[column] !== undefined
            );
          },
        );

        expect(told.sort()).toEqual(
          [...PROJECT_LIST_COLUMNS_BEFORE_SSO_SIGN_IN].sort(),
        );

        // The project that does not require SSO, as before.
        const open: Dictionary<unknown> = projects.find(
          (project: BaseModel): boolean => {
            return project._id?.toString() === openProjectId.toString();
          },
        ) as unknown as Dictionary<unknown>;

        expect(open).toMatchObject({
          name: "Search",
          paymentProviderPlanId: SETTINGS["paymentProviderPlanId"],
          enableAi: true,
          trialEndsAt: new Date("2026-12-24T00:00:00.000Z"),
        });
      });

      test("before #11653 it told them the project's plan, trial, products and AI switch", async () => {
        getJestSpyOn(
          UserMiddleware,
          "getProjectsAwaitingSsoSignIn",
        ).mockResolvedValue(new Set<string>() as never);

        const projects: Array<BaseModel> = await harness.listUserProjects({
          userId: person,
        });

        expect(
          projects.find((project: BaseModel): boolean => {
            return project._id?.toString() === ssoProjectId.toString();
          }),
        ).toMatchObject({
          name: "Payments",
          paymentProviderPlanId: SETTINGS["paymentProviderPlanId"],
          enableAi: true,
          trialEndsAt: new Date("2026-12-24T00:00:00.000Z"),
        });
      });

      test("once they sign in with its SSO, it is listed in full", async () => {
        signInWithSso();

        const projects: Array<BaseModel> = await harness.listUserProjects({
          userId: person,
        });

        expect(
          projects.find((project: BaseModel): boolean => {
            return project._id?.toString() === ssoProjectId.toString();
          }),
        ).toMatchObject({
          name: "Payments",
          paymentProviderPlanId: SETTINGS["paymentProviderPlanId"],
          enableAi: true,
        });
      });
    });

    describe("nothing anyone may read changes", () => {
      test.each([
        ["a Project Member", Permission.ProjectMember],
        ["a person whose one role is Monitor Viewer", Permission.MonitorViewer],
      ])(
        "%s who has signed in with the project's SSO reads every column they may, across projects and in the project, with the settings as stored",
        async (_who: string, role: Permission) => {
          signInWithSso();

          const userId: ObjectID =
            role === Permission.ProjectMember ? person : monitorViewer;

          const defaults: UserTenantAccessPermission =
            UserPermissionUtil.getDefaultUserTenantAccessPermission(
              ssoProjectId,
            );
          const held: HeldPermissions = HeldPermissionsUtil.fromRows({
            rows: UserPermissionUtil.withProjectUserPermission({
              ...defaults,
              permissions: [...defaults.permissions, rowOf(role)],
            }).permissions,
            globalPermissions: [
              Permission.Public,
              Permission.User,
              Permission.CurrentUser,
            ],
          });

          const columns: Array<string> = readableBy(held);

          // Every setting this suite stores is among them: every member reads it.
          expect(columns).toEqual(
            expect.arrayContaining(Object.keys(SETTINGS)),
          );

          const page: ListedPage<BaseModel> = await harness.listAcrossProjects({
            path: "/project",
            query: {},
            select: selectOf(columns),
            limit: 10,
            userId: userId,
          });

          expect(rowFor(page, ssoProjectId)).toMatchObject(SETTINGS);

          const item: BaseModel | null = await harness.getItem({
            path: "/project",
            id: ssoProjectId,
            select: selectOf(columns),
            userId: userId,
            projectId: ssoProjectId,
          });

          expect(item).toMatchObject(SETTINGS);
        },
      );

      test("in the project that does not require SSO, a person who never signed in with SSO reads every column they may, as before", async () => {
        const defaults: UserTenantAccessPermission =
          UserPermissionUtil.getDefaultUserTenantAccessPermission(
            openProjectId,
          );
        const columns: Array<string> = readableBy(
          HeldPermissionsUtil.fromRows({
            rows: UserPermissionUtil.withProjectUserPermission({
              ...defaults,
              permissions: [
                ...defaults.permissions,
                rowOf(Permission.ProjectMember),
              ],
            }).permissions,
            globalPermissions: [
              Permission.Public,
              Permission.User,
              Permission.CurrentUser,
            ],
          }),
        );

        const item: BaseModel | null = await harness.getItem({
          path: "/project",
          id: openProjectId,
          select: selectOf(columns),
          userId: person,
          projectId: openProjectId,
        });

        expect(item).toMatchObject({ name: "Search", ...SETTINGS });
      });

      test.each([
        ["given nothing", "bare"],
        ["given only Monitor Viewer", "monitorViewer"],
      ])(
        "an API key of the project that requires SSO, %s, reads every column it read before #11653, with the settings as stored",
        async (_given: string, which: string) => {
          const key: ObjectID = which === "bare" ? bareKey : monitorViewerKey;
          const own: Array<UserPermission> =
            which === "bare" ? [] : [rowOf(Permission.MonitorViewer)];

          // What the key reads now, and what it read before, by the server's rule.
          const now: Array<string> = readableBy(
            HeldPermissionsUtil.fromRows({
              rows: APIKeyAccessPermission.withApiKeyDefaults(ssoProjectId, own)
                .permissions,
              globalPermissions: KEY_GLOBALS,
            }),
          );

          putTheListsBefore11653Back();

          const before: Array<string> = readableBy(
            HeldPermissionsUtil.fromRows({
              rows: [
                ...UserPermissionUtil.getDefaultUserTenantAccessPermission(
                  ssoProjectId,
                ).permissions,
                ...own,
              ],
              globalPermissions: KEY_GLOBALS,
            }),
          );

          jest
            .mocked(Project.prototype.getColumnAccessControlForAllColumns)
            .mockRestore();

          expect(now).toEqual(before);
          expect(now).toEqual(expect.arrayContaining(Object.keys(SETTINGS)));

          // Through the real routes, as the key: every one in one read.
          const item: BaseModel | null = await harness.getItem({
            path: "/project",
            id: ssoProjectId,
            select: selectOf(now),
            userId: person,
            projectId: ssoProjectId,
            apiKey: key,
          });

          expect(item).toMatchObject({ name: "Payments", ...SETTINGS });
        },
      );
    });
  },
);
