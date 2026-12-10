import User from "../../../Models/DatabaseModels/User";
import UserAPI from "../../../Server/API/UserAPI";
import MasterAdminAuthorization from "../../../Server/Middleware/MasterAdminAuthorization";
import UserService from "../../../Server/Services/UserService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import UserTotpAuthService from "../../../Server/Services/UserTotpAuthService";
import UserWebAuthnService from "../../../Server/Services/UserWebAuthnService";
import PositiveNumber from "../../../Types/PositiveNumber";
import { SSO_MANAGED_SIGN_IN_MESSAGE } from "../../../Types/SSO/SsoManagedSignIn";
import {
  TWO_FACTOR_AUTH_NEEDS_A_METHOD_MESSAGE,
  TWO_FACTOR_AUTH_OWN_ACCOUNT_ON_MESSAGE,
} from "../../../Types/TwoFactorAuthSetup";
import FindBy from "../../../Server/Types/Database/FindBy";
import {
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import Response from "../../../Server/Utils/Response";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import JsonWebTokenPurpose from "../../../Types/JsonWebTokenPurpose";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";
import { mockRouter } from "./Helpers";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { FindOperator } from "typeorm";
import { treatEverySessionAsLive } from "../TestingUtils/LiveSessions";
import {
  managingProject,
  MemberProjectsStandIn,
  passwordProject,
  standInMemberProjects,
} from "../TestingUtils/SsoManagedProjects";
import { confirmEverySession } from "../TestingUtils/ReauthenticationConfirmed";

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendEmptySuccessResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
  };
});

const OWNER_ID: string = "11111111-1111-4111-8111-111111111111";
const OTHER_ID: string = "22222222-2222-4222-8222-222222222222";
const ADMIN_ROUTE: string = "/user/:userId/set-two-factor-auth-required";

interface RequestOptions {
  id?: string;
  userType?: UserType;
  anonymous?: boolean;
  body?: JSONObject;
}

/*
 * Run the real API deserialization, request-to-permission props, service hook,
 * owner/table/column permissions, scalar update and success response together.
 * Only the Postgres find/write boundaries and HTTP response transport are
 * replaced. In particular, neither getDatabaseCommonInteractionProps nor any
 * permission check is stubbed, so a forged body cannot become caller identity.
 */
/*
 * UserService's own read is private, and jest.spyOn names only public
 * methods: the spy goes through this view of it, typed as it is declared.
 */
interface UserReads {
  _findBy: (typeof UserService)["_findBy"];
}

describe("User two-factor self-service API integration", () => {
  const rows: Map<string, User> = new Map<string, User>();
  let api: UserAPI;
  let find: jest.Spied<UserReads["_findBy"]>;
  let update: MockFunction;
  let response: ExpressResponse;
  /*
   * What turning it on reads (#9666, #9688): the server's Require SSO to
   * Sign In, and the second steps set up behind it - authenticator apps
   * whose code was entered, then security keys and passkeys. One of each
   * kind set up unless a test says otherwise, and SSO not required.
   */
  let getRequireSsoForLogin: jest.Spied<
    typeof GlobalConfigService.getRequireSsoForLogin
  >;
  let countVerifiedApps: jest.Spied<typeof UserTotpAuthService.countBy>;
  let countVerifiedKeys: jest.Spied<typeof UserWebAuthnService.countBy>;
  let memberProjects: MemberProjectsStandIn;

  const requestFor: (data?: RequestOptions) => OneUptimeRequest = (
    data: RequestOptions = {},
  ): OneUptimeRequest => {
    return {
      params: { id: data.id || OWNER_ID },
      query: {},
      headers: {},
      body: data.body || { data: { enableTwoFactorAuth: false } },
      userType: data.userType || UserType.User,
      ...(data.anonymous
        ? {}
        : { userAuthorization: { userId: new ObjectID(OWNER_ID) } }),
      userGlobalAccessPermission: {
        globalPermissions: data.anonymous ? [] : [Permission.CurrentUser],
        projectIds: [],
        _type: "UserGlobalAccessPermission",
      },
    } as unknown as OneUptimeRequest;
  };

  /*
   * Nothing written, and nothing read but the one lookup DatabaseService
   * makes before the update's hooks: which of the rows the request names the
   * caller may update, by id alone (see DatabaseServicePermissionBeforeHooks).
   */
  const expectNoWrite: () => void = (): void => {
    expect(update).not.toHaveBeenCalled();
    const readsOfRowContent: Array<unknown> = find.mock.calls.filter(
      (call: Array<unknown>): boolean => {
        const select: Record<string, unknown> =
          ((call[0] as FindBy<User>).select as Record<string, unknown>) || {};
        return Object.keys(select).some((column: string): boolean => {
          return column !== "_id";
        });
      },
    );
    expect(readsOfRowContent).toHaveLength(0);
    expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(true);
    expect(rows.get(OTHER_ID)?.enableTwoFactorAuth).toBe(true);
    expect(Response.sendEmptySuccessResponse).not.toHaveBeenCalled();
  };

  beforeEach(() => {
    jest.restoreAllMocks();
    jest.clearAllMocks();

    // Every session here has confirmed it's its person's (#10155).
    confirmEverySession();
    mockRouter.routes.length = 0;
    api = new UserAPI();
    response = {} as ExpressResponse;
    rows.clear();
    for (const id of [OWNER_ID, OTHER_ID]) {
      const row: User = new User();
      row._id = id;
      row.enableTwoFactorAuth = true;
      rows.set(id, row);
    }

    find = jest
      .spyOn(UserService as unknown as UserReads, "_findBy")
      .mockImplementation(async (data: FindBy<User>): Promise<Array<User>> => {
        const predicate: unknown = data.query._id;
        let id: string;
        if (predicate instanceof FindOperator) {
          // Ordinary ownership scoping serializes its exact UUID into Raw equality.
          expect(predicate.getSql?.("_id")).toMatch(/^\(_id = :\w+\)$/);
          const values: Array<unknown> = Object.values(
            predicate.objectLiteralParameters || {},
          );
          expect(values).toHaveLength(1);
          id = String(values[0]);
        } else {
          id = String(predicate);
        }
        const row: User | undefined = rows.get(id);
        if (!row) {
          return [];
        }
        /*
         * Copy field by field rather than by assignment: both are optional on
         * User, and under exactOptionalPropertyTypes "set to undefined" is not
         * the same declaration as "absent". A row missing either one should
         * come back missing it, which is what the real find does.
         */
        const snapshot: User = new User();
        if (row._id !== undefined) {
          snapshot._id = row._id;
        }
        if (row.enableTwoFactorAuth !== undefined) {
          snapshot.enableTwoFactorAuth = row.enableTwoFactorAuth;
        }
        if (row.isMasterAdmin !== undefined) {
          snapshot.isMasterAdmin = row.isMasterAdmin;
        }
        return [snapshot];
      });
    update = getJestMockFunction().mockImplementation(
      async (
        where: { _id: string },
        data: { enableTwoFactorAuth: boolean },
      ): Promise<{ affected: number }> => {
        const row: User | undefined = rows.get(where._id);
        if (!row) {
          return { affected: 0 };
        }
        row.enableTwoFactorAuth = data.enableTwoFactorAuth;
        return { affected: 1 };
      },
    );
    getJestSpyOn(UserService, "getRepository").mockReturnValue({ update });

    getRequireSsoForLogin = jest
      .spyOn(GlobalConfigService, "getRequireSsoForLogin")
      .mockResolvedValue(false);
    countVerifiedApps = jest
      .spyOn(UserTotpAuthService, "countBy")
      .mockResolvedValue(new PositiveNumber(1));
    countVerifiedKeys = jest
      .spyOn(UserWebAuthnService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    // The caller's projects (#9763): none, unless a test puts them in some.
    memberProjects = standInMemberProjects([]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  // With an authenticator app set up (beforeEach), turning it on is allowed.
  test.each([false, true])(
    "persists the current user's enableTwoFactorAuth=%s through ordinary CRUD",
    async (enabled: boolean): Promise<void> => {
      rows.get(OWNER_ID)!.enableTwoFactorAuth = !enabled;
      const request: OneUptimeRequest = requestFor({
        body: { data: { enableTwoFactorAuth: enabled } },
      });

      await api.updateItem(request, response);

      expect(update).toHaveBeenCalledTimes(1);
      expect(update).toHaveBeenCalledWith(
        { _id: OWNER_ID },
        expect.objectContaining({ enableTwoFactorAuth: enabled }),
      );
      expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(enabled);
      expect(rows.get(OTHER_ID)?.enableTwoFactorAuth).toBe(true);
      expect(Response.sendEmptySuccessResponse).toHaveBeenCalledWith(
        request,
        response,
      );
    },
  );

  test("allows a master admin to turn off their own setting", async () => {
    await api.updateItem(
      requestFor({ userType: UserType.MasterAdmin }),
      response,
    );

    expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(false);
    expect(rows.get(OTHER_ID)?.enableTwoFactorAuth).toBe(true);
    expect(update).toHaveBeenCalledTimes(1);
  });

  test("rejects an anonymous caller even with forged identity and root flags in the body", async () => {
    await expect(
      api.updateItem(
        requestFor({
          anonymous: true,
          body: {
            data: { enableTwoFactorAuth: false },
            userId: OWNER_ID,
            userAuthorization: { userId: OWNER_ID },
            isRoot: true,
            isMasterAdmin: true,
          },
        }),
        response,
      ),
    ).rejects.toThrow(NotAuthenticatedException);

    expectNoWrite();
  });

  test("a project API caller without user identity cannot turn off a user's setting", async () => {
    const request: OneUptimeRequest = requestFor({
      anonymous: true,
      userType: UserType.API,
    });
    request.userGlobalAccessPermission!.globalPermissions.push(
      Permission.CurrentUser,
    );

    /*
     * Refused before the hook: an account may only be updated by its own
     * user, and the caller has none, so it may update no row at all.
     */
    await expect(api.updateItem(request, response)).rejects.toThrow(
      new NotAuthorizedException("A user session is required to update User."),
    );

    expectNoWrite();
  });

  test("blocks a User from disabling a foreign account through ordinary CRUD", async () => {
    /*
     * The account is not one the user may update, so the request is refused
     * before the hook's own owner guard is reached.
     */
    await expect(
      api.updateItem(
        requestFor({ id: OTHER_ID, userType: UserType.User }),
        response,
      ),
    ).rejects.toThrow(
      new NotAuthorizedException(
        "You do not have permission to access another user's User.",
      ),
    );

    expectNoWrite();
  });

  test("blocks a MasterAdmin from disabling a foreign account through ordinary CRUD", async () => {
    await expect(
      api.updateItem(
        requestFor({ id: OTHER_ID, userType: UserType.MasterAdmin }),
        response,
      ),
    ).rejects.toThrow(
      "You can only turn off two factor authentication for your own account.",
    );

    expectNoWrite();
  });

  test("foreign self-service enabling still obeys the existing row permissions", async () => {
    await expect(
      api.updateItem(
        requestFor({
          id: OTHER_ID,
          body: { data: { enableTwoFactorAuth: true } },
        }),
        response,
      ),
    ).rejects.toThrow(NotAuthorizedException);

    expectNoWrite();
  });

  test("body identity, root props and query operators cannot authorize a foreign target", async () => {
    await expect(
      api.updateItem(
        requestFor({
          id: OTHER_ID,
          body: {
            data: { enableTwoFactorAuth: false },
            userId: OTHER_ID,
            userAuthorization: { userId: OTHER_ID },
            props: { userId: OTHER_ID, isRoot: true, ignoreHooks: true },
            query: { _id: { _type: "NotEqual", value: OWNER_ID } },
          },
        }),
        response,
      ),
    ).rejects.toThrow(NotAuthorizedException);

    expectNoWrite();
  });

  test("a userId inside update data cannot impersonate the foreign target's owner", async () => {
    await expect(
      api.updateItem(
        requestFor({
          id: OTHER_ID,
          body: { data: { enableTwoFactorAuth: false, userId: OTHER_ID } },
        }),
        response,
      ),
    ).rejects.toThrow(NotAuthorizedException);

    expectNoWrite();
  });

  test.each([
    JSON.stringify({ _type: "NotEqual", value: OWNER_ID }),
    JSON.stringify([OWNER_ID, OTHER_ID]),
  ])(
    "rejects an operator-shaped path ID: %s",
    async (id: string): Promise<void> => {
      await expect(
        api.updateItem(requestFor({ id }), response),
      ).rejects.toThrow(BadDataException);

      expectNoWrite();
    },
  );

  test("a body row ID cannot redirect a successful update away from the URL's owner", async () => {
    await api.updateItem(
      requestFor({
        body: { data: { _id: OTHER_ID, enableTwoFactorAuth: false } },
      }),
      response,
    );

    expect(update).toHaveBeenCalledWith(
      { _id: OWNER_ID },
      expect.objectContaining({ enableTwoFactorAuth: false }),
    );
    expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(false);
    expect(rows.get(OTHER_ID)?.enableTwoFactorAuth).toBe(true);
  });

  /*
   * A hand-written "false" is the false the database stores: DatabaseService
   * turns it into false before the service's hook reads it, so it goes
   * through the same exact-false owner check as false - and turns off the
   * caller's own setting like false does.
   */
  test.each(["false", "no", "0", 0])(
    "a hand-written %p turns off the current user's own setting, as false does",
    async (value: unknown): Promise<void> => {
      const request: OneUptimeRequest = requestFor({
        body: { data: { enableTwoFactorAuth: value } as JSONObject },
      });

      await api.updateItem(request, response);

      expect(update).toHaveBeenCalledWith(
        { _id: OWNER_ID },
        expect.objectContaining({ enableTwoFactorAuth: false }),
      );
      expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(false);
      expect(rows.get(OTHER_ID)?.enableTwoFactorAuth).toBe(true);
    },
  );

  test.each([
    { value: null, id: OWNER_ID, userType: UserType.User },
    { value: "maybe", id: OWNER_ID, userType: UserType.User },
    { value: "false", id: OTHER_ID, userType: UserType.MasterAdmin },
    { value: null, id: OTHER_ID, userType: UserType.MasterAdmin },
    { value: "maybe", id: OTHER_ID, userType: UserType.MasterAdmin },
  ])(
    "rejects non-boolean $value for $userType targeting $id before persistence",
    async (data: {
      value: string | null;
      id: string;
      userType: UserType;
    }): Promise<void> => {
      await expect(
        api.updateItem(
          requestFor({
            id: data.id,
            userType: data.userType,
            body: { data: { enableTwoFactorAuth: data.value } },
          }),
          response,
        ),
      ).rejects.toThrow(BadDataException);

      expectNoWrite();
    },
  );

  test.each([false, true])(
    "the dedicated administrator endpoint still enforces a master-admin session: %s",
    async (isMasterAdmin: boolean): Promise<void> => {
      const route: ReturnType<typeof mockRouter.match> = mockRouter.match(
        "POST",
        ADMIN_ROUTE,
      );
      expect(route.middleware).toBe(
        MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      );
      /*
       * The gate reads the session as every route does, asking the person's
       * account whether they are blocked and still a master admin: here they
       * are not blocked, and still are one (MasterAdminAuthorization.test.ts
       * and MasterAdminRemovalOverHttp.test.ts cover the other answers).
       */
      getJestSpyOn(UserService, "isUserBlocked").mockResolvedValue(false);
      treatEverySessionAsLive();
      getJestSpyOn(UserService, "isUserMasterAdmin").mockResolvedValue(true);
      const request: OneUptimeRequest = requestFor();
      request.params = { userId: OTHER_ID };
      request.body = { isRequired: false };
      request.headers["authorization"] = `Bearer ${JSONWebToken.signJsonPayload(
        {
          userId: OWNER_ID,
          email: "self-service-test@oneuptime.invalid",
          name: "Self service test",
          isMasterAdmin,
          isGlobalLogin: true,
          sessionId: ObjectID.generate().toString(),
          purpose: JsonWebTokenPurpose.UserSession,
        },
        60,
      )}`;
      const next: MockFunction = getJestMockFunction();

      await route.middleware(request, response, next as NextFunction);
      if (isMasterAdmin) {
        expect(next).toHaveBeenCalledWith();
        await route.handlerFunction(request, response, next as NextFunction);
        expect(next).toHaveBeenCalledTimes(1);
        expect(Response.sendErrorResponse).not.toHaveBeenCalled();
        expect(Response.sendEmptySuccessResponse).toHaveBeenCalledWith(
          request,
          response,
        );
        expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(true);
        expect(rows.get(OTHER_ID)?.enableTwoFactorAuth).toBe(false);
      } else {
        expect(next).not.toHaveBeenCalled();
        expect(Response.sendErrorResponse).toHaveBeenCalledWith(
          request,
          response,
          expect.any(NotAuthorizedException),
        );
        expectNoWrite();
      }
    },
  );
  /*
   * ISSUE #9666: NO SECOND STEP, NO TWO-FACTOR AUTHENTICATION.
   *
   * Turned on from the profile with nothing set up, the page said "Enabled"
   * over "No security keys added yet", and the account had no second factor
   * at all. The same ordinary CRUD write, the same real hook, refused now
   * until an authenticator app, a security key or a passkey is set up -
   * and, for somebody whose sign-in the server's SSO manages (#9688), not
   * at all.
   */
  describe("turning it on", () => {
    const turnOn: (data?: RequestOptions) => Promise<void> = async (
      data: RequestOptions = {},
    ): Promise<void> => {
      await api.updateItem(
        requestFor({
          body: { data: { enableTwoFactorAuth: true } },
          ...data,
        }),
        response,
      );
    };

    beforeEach(() => {
      rows.get(OWNER_ID)!.enableTwoFactorAuth = false;
    });

    test("is refused with nothing set up behind it, and nothing is written", async () => {
      countVerifiedApps.mockResolvedValue(new PositiveNumber(0));
      countVerifiedKeys.mockResolvedValue(new PositiveNumber(0));

      await expect(turnOn()).rejects.toThrow(
        new BadDataException(TWO_FACTOR_AUTH_NEEDS_A_METHOD_MESSAGE),
      );

      expect(update).not.toHaveBeenCalled();
      expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(false);
      expect(Response.sendEmptySuccessResponse).not.toHaveBeenCalled();
    });

    test("counts only finished setups, of the caller's own account", async () => {
      countVerifiedApps.mockResolvedValue(new PositiveNumber(0));
      countVerifiedKeys.mockResolvedValue(new PositiveNumber(0));

      await expect(turnOn()).rejects.toThrow(BadDataException);

      for (const spy of [countVerifiedApps, countVerifiedKeys]) {
        expect(spy).toHaveBeenCalledTimes(1);
        const query: Record<string, unknown> = (
          spy.mock.calls[0]![0] as { query: Record<string, unknown> }
        ).query;
        expect(String(query["userId"])).toBe(OWNER_ID);
        expect(query["isVerified"]).toBe(true);
      }
    });

    test.each([
      ["an authenticator app", 1, 0],
      ["a security key or a passkey", 0, 1],
      ["several of each", 2, 3],
    ])(
      "is allowed with %s set up",
      async (_label: string, apps: number, keys: number) => {
        countVerifiedApps.mockResolvedValue(new PositiveNumber(apps));
        countVerifiedKeys.mockResolvedValue(new PositiveNumber(keys));

        await turnOn();

        expect(update).toHaveBeenCalledTimes(1);
        expect(update).toHaveBeenCalledWith(
          { _id: OWNER_ID },
          expect.objectContaining({ enableTwoFactorAuth: true }),
        );
        expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(true);
        expect(rows.get(OTHER_ID)?.enableTwoFactorAuth).toBe(true);
      },
    );

    test("a hand-written true is held to the same rule as true", async () => {
      countVerifiedApps.mockResolvedValue(new PositiveNumber(0));
      countVerifiedKeys.mockResolvedValue(new PositiveNumber(0));

      await expect(
        turnOn({ body: { data: { enableTwoFactorAuth: "true" } } }),
      ).rejects.toThrow(TWO_FACTOR_AUTH_NEEDS_A_METHOD_MESSAGE);
      expect(update).not.toHaveBeenCalled();
    });

    test("is refused while the server signs the caller in with SSO, before anything is counted (#9688)", async () => {
      getRequireSsoForLogin.mockResolvedValue(true);

      await expect(turnOn()).rejects.toThrow(
        new BadDataException(SSO_MANAGED_SIGN_IN_MESSAGE),
      );

      expect(countVerifiedApps).not.toHaveBeenCalled();
      expect(countVerifiedKeys).not.toHaveBeenCalled();
      expect(update).not.toHaveBeenCalled();
    });

    test("a master admin turns it on for themselves while the server requires SSO: they are exempt", async () => {
      getRequireSsoForLogin.mockResolvedValue(true);
      rows.get(OWNER_ID)!.isMasterAdmin = true;

      await turnOn({ userType: UserType.MasterAdmin });

      expect(getRequireSsoForLogin).not.toHaveBeenCalled();
      expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(true);
    });

    test("whether the caller is a master admin is read from their account, not their session", async () => {
      getRequireSsoForLogin.mockResolvedValue(true);
      // The session says master admin; the account no longer does.
      rows.get(OWNER_ID)!.isMasterAdmin = false;

      await expect(turnOn({ userType: UserType.MasterAdmin })).rejects.toThrow(
        SSO_MANAGED_SIGN_IN_MESSAGE,
      );
      expect(update).not.toHaveBeenCalled();
    });

    test("a rule that cannot be read refuses, never turning it on as if SSO were not required", async () => {
      getRequireSsoForLogin.mockRejectedValue(new Error("connection refused"));

      await expect(turnOn()).rejects.toThrow("connection refused");
      expect(update).not.toHaveBeenCalled();
    });

    test("is refused while every project the caller is in manages their sign-in with SSO, before anything is counted (#9763)", async () => {
      memberProjects.setProjects([managingProject("Acme")]);

      await expect(turnOn()).rejects.toThrow(
        new BadDataException(SSO_MANAGED_SIGN_IN_MESSAGE),
      );

      expect(countVerifiedApps).not.toHaveBeenCalled();
      expect(countVerifiedKeys).not.toHaveBeenCalled();
      expect(update).not.toHaveBeenCalled();
    });

    test("is theirs again once they are in a project that keeps its own sign-in, an invitation included (#9763)", async () => {
      memberProjects.setProjects([
        managingProject("Acme"),
        { ...passwordProject("Contractors"), isPendingInvitation: true },
      ]);

      await turnOn();

      expect(update).toHaveBeenCalledTimes(1);
      expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(true);
    });

    test("a master admin whose every project manages sign-in is still exempt, their projects never read (#9763)", async () => {
      memberProjects.setProjects([managingProject("Acme")]);
      rows.get(OWNER_ID)!.isMasterAdmin = true;

      await turnOn({ userType: UserType.MasterAdmin });

      expect(memberProjects.memberships).not.toHaveBeenCalled();
      expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(true);
    });

    test("a master admin cannot turn it on for another account through ordinary CRUD", async () => {
      rows.get(OTHER_ID)!.enableTwoFactorAuth = false;

      await expect(
        turnOn({ id: OTHER_ID, userType: UserType.MasterAdmin }),
      ).rejects.toThrow(
        new BadDataException(TWO_FACTOR_AUTH_OWN_ACCOUNT_ON_MESSAGE),
      );

      expect(update).not.toHaveBeenCalled();
      expect(rows.get(OTHER_ID)?.enableTwoFactorAuth).toBe(false);
      expect(countVerifiedApps).not.toHaveBeenCalled();
    });
  });

  describe("turning it off", () => {
    test("needs nothing set up, and is never refused for SSO: anybody can step down from it", async () => {
      getRequireSsoForLogin.mockResolvedValue(true);
      countVerifiedApps.mockResolvedValue(new PositiveNumber(0));
      countVerifiedKeys.mockResolvedValue(new PositiveNumber(0));

      await api.updateItem(requestFor(), response);

      expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(false);
      expect(getRequireSsoForLogin).not.toHaveBeenCalled();
      expect(countVerifiedApps).not.toHaveBeenCalled();
    });

    test("is never refused while every project the caller is in manages their sign-in either (#9763)", async () => {
      memberProjects.setProjects([managingProject("Acme")]);

      await api.updateItem(requestFor(), response);

      expect(rows.get(OWNER_ID)?.enableTwoFactorAuth).toBe(false);
      expect(memberProjects.memberships).not.toHaveBeenCalled();
    });
  });
});
