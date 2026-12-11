import ProjectMiddleware from "../../../Server/Middleware/ProjectAuthorization";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import AccessTokenService from "../../../Server/Services/AccessTokenService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import ProjectService from "../../../Server/Services/ProjectService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import UserService from "../../../Server/Services/UserService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import MultiTenantQuery from "../../../Server/Utils/MultiTenantQuery";
import logger from "../../../Server/Utils/Logger";
import Response from "../../../Server/Utils/Response";
import Dictionary from "../../../Types/Dictionary";
import Email from "../../../Types/Email";
import BadDataException from "../../../Types/Exception/BadDataException";
import ProjectGoneException from "../../../Types/Exception/ProjectGoneException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import SsoAuthorizationException from "../../../Types/Exception/SsoAuthorizationException";
import TenantNotFoundException from "../../../Types/Exception/TenantNotFoundException";
import JSONFunctions from "../../../Types/JSONFunctions";
import JSONWebTokenData from "../../../Types/JsonWebTokenData";
import JsonWebTokenPurpose from "../../../Types/JsonWebTokenPurpose";
import ObjectID from "../../../Types/ObjectID";
import {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import {
  describe,
  expect,
  beforeEach,
  test,
  afterEach,
  jest,
} from "@jest/globals";
import { getJestSpyOn } from "../../../Tests/Spy";
import getJestMockFunction from "../../../Tests/MockType";
import UserPermissionUtil from "../../../Server/Utils/UserPermission/UserPermission";
import { answerMultiTenantReadsProjectByProject } from "../TestingUtils/MultiTenantReads";
import { uninstallEnterpriseModule } from "../Enterprise/FakeEnterpriseModule";
import { setTestBillingEnabled } from "../Enterprise/TestBillingFlag";

jest.mock("../../../Server/Utils/Logger");
jest.mock("../../../Server/Middleware/ProjectAuthorization");
jest.mock("../../../Server/Utils/JsonWebToken");
jest.mock("../../../Server/Services/UserService");
jest.mock("../../../Server/Services/AccessTokenService");
jest.mock("../../../Server/Services/GlobalConfigService");
jest.mock("../../../Server/Utils/Response");
jest.mock("../../../Server/Services/ProjectService");
jest.mock("../../../Server/Services/TeamMemberService");
jest.mock("../../../Types/HashedString");
jest.mock("../../../Types/JSONFunctions");
/*
 * SSO enforcement is part of the Community Edition: a configured requirement
 * is enforced whether or not ee/ is loaded and whatever the license says. The
 * enforcement tests below run with NO enterprise module (the Community
 * Edition) and billing pinned off, which proves they need nothing from ee/,
 * and test the same thing locally and in CI, whose config.env sets
 * BILLING_ENABLED=true. Every other edition and license state is covered by
 * UserAuthorizationSsoEnforcement.test.ts.
 */
jest.mock("../../../Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../Enterprise/TestBillingFlag",
    ) as typeof import("../Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});
/*
 * PasswordHash carries a pre-existing TS5.9 diagnostic that fails any suite
 * whose runtime require graph reaches it (DatabaseService, the base class of
 * every concrete service, imports it). Nothing password-related is under
 * test here, so the module is replaced WITH A FACTORY — an automock would
 * still require (and type-check) the real file.
 */
jest.mock("../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

type StringOrUndefined = string | undefined;

describe("UserMiddleware", () => {
  const mockedAccessToken: string = ObjectID.generate().toString();
  const projectId: ObjectID = ObjectID.generate();
  const userId: ObjectID = ObjectID.generate();

  beforeEach(() => {
    jest.clearAllMocks();
  });

  describe("getAccessTokenFromExpressRequest", () => {
    test("should return access token when authorization token is passed in the cookie", () => {
      const req: ExpressRequest = {
        cookies: { "user-token": mockedAccessToken },
        query: {},
      } as any;

      const result: StringOrUndefined =
        UserMiddleware.getAccessTokenFromExpressRequest(req);

      expect(result).toEqual(mockedAccessToken);
    });

    test("should return null when authorization nor accessToken is passed", () => {
      const req: ExpressRequest = {
        cookies: {},
        headers: {},
        query: {},
      } as ExpressRequest;

      const result: StringOrUndefined =
        UserMiddleware.getAccessTokenFromExpressRequest(req);

      expect(result).toBeUndefined();
    });
  });

  describe("getSsoTokens", () => {
    beforeEach(() => {
      jest.clearAllMocks();
    });

    const req: Partial<ExpressRequest> = {
      cookies: { "sso-token": mockedAccessToken },
      headers: {},
    };

    test("should return an empty object when ssoToken is not passed", () => {
      const result: Dictionary<string> = UserMiddleware.getSsoTokens({
        headers: {},
      } as ExpressRequest);

      expect(result).toEqual({});
    });

    // A refused SSO sign-in is the client's: logged at debug, never as an error (#12175).
    test("should return an empty object when ssoToken cannot be decoded", () => {
      const error: Error = new Error("Invalid token");
      const spyDecode: jest.Spied<typeof JSONWebToken.decode> = jest
        .spyOn(JSONWebToken, "decode")
        .mockImplementationOnce((_: string) => {
          throw error;
        });
      const spyErrorLogger: jest.Spied<typeof logger.error> = jest.spyOn(
        logger,
        "error",
      );
      const spyDebugLogger: jest.Spied<typeof logger.debug> = jest.spyOn(
        logger,
        "debug",
      );

      const result: Dictionary<string> = UserMiddleware.getSsoTokens(
        req as ExpressRequest,
      );

      expect(result).toEqual({});
      expect(spyDecode).toHaveBeenCalledWith(
        mockedAccessToken,
        JsonWebTokenPurpose.SsoSignIn,
      );
      expect(spyDebugLogger).toHaveBeenCalledWith(error, undefined);
      expect(spyErrorLogger).not.toHaveBeenCalled();
    });

    test("should return an empty object when the decoded sso-token object doesn't have projectId property", () => {
      const spyDecode: jest.Spied<typeof JSONWebToken.decode> = jest
        .spyOn(JSONWebToken, "decode")
        .mockReturnValueOnce({} as JSONWebTokenData);
      const spyErrorLogger: jest.Spied<typeof logger.error> = jest.spyOn(
        logger,
        "error",
      );

      const result: Dictionary<string> = UserMiddleware.getSsoTokens(
        req as ExpressRequest,
      );

      expect(result).toEqual({});
      expect(spyDecode).toHaveBeenCalledWith(
        mockedAccessToken,
        JsonWebTokenPurpose.SsoSignIn,
      );
      expect(spyErrorLogger).not.toBeCalled();
    });

    test("should return a dictionary of string with projectId key", () => {
      getJestSpyOn(JSONWebToken, "decode").mockReturnValueOnce({
        projectId,
      } as JSONWebTokenData);

      const result: Dictionary<string> = UserMiddleware.getSsoTokens(
        req as ExpressRequest,
      );

      expect(result).toEqual({
        [projectId.toString()]: mockedAccessToken,
      });
    });
  });

  describe("doesSsoTokenForProjectExist", () => {
    /*
     * getGlobalSsoTokenData reads req.cookies and req.headers, so the request
     * mock must carry both (matching the other blocks in this file).
     */
    const req: ExpressRequest = { cookies: {}, headers: {} } as ExpressRequest;

    beforeAll(() => {
      getJestSpyOn(UserMiddleware, "getSsoTokens").mockReturnValue({
        [projectId.toString()]: mockedAccessToken,
      });
    });

    test("should return false, when getSsoTokens does not return a value", () => {
      /*
       * null is outside getSsoTokens' type: the untyped getJestSpyOn stands
       * it in, for the read that guards against it.
       */
      const spyGetSsoTokens: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
        UserMiddleware,
        "getSsoTokens",
      ).mockImplementationOnce(jest.fn().mockReturnValue(null));

      const result: boolean = UserMiddleware.doesSsoTokenForProjectExist(
        req,
        projectId,
        userId,
      );

      expect(result).toStrictEqual(false);
      expect(spyGetSsoTokens).toHaveBeenCalled();
    });

    test("should return false, when getSsoTokens returns a dictionary that does not contain the projectId's value as key", () => {
      const spyGetSsoTokens: jest.Spied<typeof UserMiddleware.getSsoTokens> =
        jest.spyOn(UserMiddleware, "getSsoTokens").mockReturnValueOnce({});

      const result: boolean = UserMiddleware.doesSsoTokenForProjectExist(
        req,
        projectId,
        userId,
      );

      expect(result).toStrictEqual(false);
      expect(spyGetSsoTokens).toHaveBeenCalledWith(req);
    });

    test("should return false, when decoded JWT object's projectId value does not match with projectId passed as parameter", () => {
      const objectId: ObjectID = ObjectID.generate();

      const spyDecode: jest.Spied<typeof JSONWebToken.decode> = jest
        .spyOn(JSONWebToken, "decode")
        .mockReturnValueOnce({
          projectId: objectId,
          userId,
        } as JSONWebTokenData);

      const result: boolean = UserMiddleware.doesSsoTokenForProjectExist(
        req,
        projectId,
        userId,
      );

      expect(result).toStrictEqual(false);
      expect(spyDecode).toHaveBeenCalledWith(
        mockedAccessToken,
        JsonWebTokenPurpose.SsoSignIn,
      );
    });

    test("should return false, when decoded JWT object's userId does not match with userId passed as parameter", () => {
      const objectId: ObjectID = ObjectID.generate();

      const spyDecode: jest.Spied<typeof JSONWebToken.decode> = jest
        .spyOn(JSONWebToken, "decode")
        .mockReturnValueOnce({
          userId: objectId,
          projectId,
        } as JSONWebTokenData);

      const result: boolean = UserMiddleware.doesSsoTokenForProjectExist(
        req,
        projectId,
        userId,
      );

      expect(result).toStrictEqual(false);
      expect(spyDecode).toHaveBeenCalledWith(
        mockedAccessToken,
        JsonWebTokenPurpose.SsoSignIn,
      );
    });

    test("should return true", () => {
      getJestSpyOn(JSONWebToken, "decode").mockReturnValueOnce({
        userId,
        projectId,
      } as JSONWebTokenData);

      const result: boolean = UserMiddleware.doesSsoTokenForProjectExist(
        req,
        projectId,
        userId,
      );

      expect(result).toStrictEqual(true);
    });
  });

  describe("getUserMiddleware", () => {
    let req: ExpressRequest;
    let res: ExpressResponse;
    const next: NextFunction = getJestMockFunction();

    const hashValue: string = "hash-value";
    const mockedTenantAccessPermission: UserTenantAccessPermission = {
      projectId,
    } as UserTenantAccessPermission;
    const mockedGlobalAccessPermission: UserGlobalAccessPermission = {
      projectIds: [projectId],
    } as UserGlobalAccessPermission;

    const jwtTokenData: JSONWebTokenData = {
      userId,
      isMasterAdmin: true,
      email: new Email("test@gmail.com"),
      isGlobalLogin: true,
    };

    beforeAll(() => {
      getJestSpyOn(ProjectMiddleware, "getProjectId").mockReturnValue(
        projectId,
      );
      getJestSpyOn(ProjectMiddleware, "hasApiKey").mockReturnValue(false);
      getJestSpyOn(
        UserMiddleware,
        "getAccessTokenFromExpressRequest",
      ).mockReturnValue(mockedAccessToken);
      getJestSpyOn(JSONWebToken, "decode").mockReturnValue(jwtTokenData);
      getJestSpyOn(UserPermissionUtil, "computeSha256Hex").mockReturnValue(
        hashValue,
      );
      getJestSpyOn(TeamMemberService, "getTeamIdsForUser").mockResolvedValue(
        [],
      );
    });

    beforeEach(() => {
      req = { headers: {} } as ExpressRequest;

      res = {} as ExpressResponse;
      res.set = jest.fn() as any;
    });

    afterEach(() => {
      jest.clearAllMocks();
    });

    test("should call isValidProjectIdAndApiKeyMiddleware and return when hasApiKey returns true", async () => {
      getJestSpyOn(ProjectMiddleware, "hasApiKey").mockReturnValueOnce(true);

      const spyGetAccessToken: jest.Spied<
        typeof UserMiddleware.getAccessTokenFromExpressRequest
      > = jest.spyOn(UserMiddleware, "getAccessTokenFromExpressRequest");

      await UserMiddleware.getUserMiddleware(req, res, next);

      expect(
        ProjectMiddleware.isValidProjectIdAndApiKeyMiddleware,
      ).toHaveBeenCalledWith(req, res, next);
      expect(spyGetAccessToken).not.toHaveBeenCalled();
    });

    test("should call function 'next' and return, when getAccessTokenFromExpressRequest returns a null value", async () => {
      const spyGetAccessToken: jest.Spied<
        typeof UserMiddleware.getAccessTokenFromExpressRequest
      > = jest
        .spyOn(UserMiddleware, "getAccessTokenFromExpressRequest")
        .mockReturnValueOnce(undefined);

      await UserMiddleware.getUserMiddleware(req, res, next);

      expect(next).toHaveBeenCalled();
      expect(spyGetAccessToken).toHaveBeenCalledWith(req);
      expect(JSONWebToken.decode).not.toHaveBeenCalled();
    });

    test("should call Response.sendErrorResponse with NotAuthenticatedException, when accessToken can not be decoded", async () => {
      const error: Error = new Error("Invalid access token");

      const spyJWTDecode: jest.Spied<typeof JSONWebToken.decode> = jest
        .spyOn(JSONWebToken, "decode")
        .mockImplementationOnce((_: string) => {
          throw error;
        });

      await UserMiddleware.getUserMiddleware(req, res, next);

      expect(Response.sendErrorResponse).toHaveBeenCalledWith(
        req,
        res,
        new NotAuthenticatedException(
          "AccessToken is invalid or expired. Please refresh your token.",
        ),
      );
      expect(next).not.toHaveBeenCalled();
      expect(spyJWTDecode).toHaveBeenCalledWith(
        mockedAccessToken,
        JsonWebTokenPurpose.UserSession,
      );
      expect(UserService.updateOneBy).not.toHaveBeenCalled();
    });

    test("should set global-permissions-hash in the response header, and never the global snapshot itself, when user has global access permission (#13705)", async () => {
      getJestSpyOn(ProjectMiddleware, "getProjectId").mockReturnValueOnce(null);
      getJestSpyOn(JSONFunctions, "serialize").mockReturnValueOnce({});
      const spyGetUserGlobalAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserGlobalAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValueOnce(mockedGlobalAccessPermission);

      await UserMiddleware.getUserMiddleware(req, res, next);

      expect(res.set).not.toHaveBeenCalledWith(
        "global-permissions",
        expect.anything(),
      );
      expect(res.set).toHaveBeenCalledWith(
        "global-permissions-hash",
        hashValue,
      );
      expect(next).toHaveBeenCalled();
      expect(spyGetUserGlobalAccessPermission).toHaveBeenCalledWith(userId);
    });

    test("should not set global-permissions and global-permissions-hash in the response header, when user does not have global access permission", async () => {
      getJestSpyOn(ProjectMiddleware, "getProjectId").mockReturnValueOnce(null);
      const spyGetUserGlobalAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserGlobalAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValueOnce(null);

      await UserMiddleware.getUserMiddleware(req, res, next);

      expect(res.set).not.toHaveBeenCalledWith(
        "global-permissions",
        expect.anything(),
      );
      expect(res.set).not.toHaveBeenCalledWith(
        "global-permissions-hash",
        expect.anything(),
      );
      expect(next).toHaveBeenCalled();
      expect(spyGetUserGlobalAccessPermission).toHaveBeenCalledWith(userId);
    });

    test("should not set global-permissions and global-permissions-hash in the response header, when the global-permissions-hash set in the request header equals the globalPermissionsHash computed from userGlobalAccessPermission", async () => {
      const mockedRequest: Partial<ExpressRequest> = {
        headers: { "global-permissions-hash": hashValue },
      };

      getJestSpyOn(ProjectMiddleware, "getProjectId").mockReturnValueOnce(null);
      getJestSpyOn(JSONFunctions, "serialize").mockReturnValueOnce({});
      const spyGetUserGlobalAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserGlobalAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValueOnce(mockedGlobalAccessPermission);

      await UserMiddleware.getUserMiddleware(
        mockedRequest as ExpressRequest,
        res,
        next,
      );

      expect(res.set).not.toHaveBeenCalledWith(
        "global-permissions",
        expect.anything(),
      );
      expect(res.set).not.toHaveBeenCalledWith(
        "global-permissions-hash",
        expect.anything(),
      );
      expect(next).toHaveBeenCalled();
      expect(spyGetUserGlobalAccessPermission).toHaveBeenCalledWith(userId);
    });

    test("should set only global-permissions-hash in the response header, when the global-permissions-hash set in the request header does not equal the globalPermissionsHash computed from userGlobalAccessPermission", async () => {
      const mockedRequest: Partial<ExpressRequest> = {
        headers: { "global-permissions-hash": "different-hash" },
      };

      getJestSpyOn(ProjectMiddleware, "getProjectId").mockReturnValueOnce(null);
      getJestSpyOn(JSONFunctions, "serialize").mockReturnValueOnce({});
      const spyGetUserGlobalAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserGlobalAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValueOnce(mockedGlobalAccessPermission);

      await UserMiddleware.getUserMiddleware(
        mockedRequest as ExpressRequest,
        res,
        next,
      );

      expect(res.set).not.toHaveBeenCalledWith(
        "global-permissions",
        expect.anything(),
      );
      expect(res.set).toHaveBeenCalledWith(
        "global-permissions-hash",
        hashValue,
      );
      expect(next).toHaveBeenCalled();
      expect(spyGetUserGlobalAccessPermission).toHaveBeenCalledWith(userId);
    });

    test("should call Response.sendErrorResponse, when tenantId is passed in the header and getUserTenantAccessPermissionWithTenantId throws an exception", async () => {
      const spyGetUserTenantAccessPermissionWithTenantId: jest.Spied<
        typeof UserMiddleware.getUserTenantAccessPermissionWithTenantId
      > = jest
        .spyOn(UserMiddleware, "getUserTenantAccessPermissionWithTenantId")
        .mockRejectedValueOnce(new SsoAuthorizationException());

      await UserMiddleware.getUserMiddleware(req, res, next);

      expect(Response.sendErrorResponse).toHaveBeenCalledWith(
        req,
        res,
        new SsoAuthorizationException(),
      );
      expect(spyGetUserTenantAccessPermissionWithTenantId).toHaveBeenCalledWith(
        {
          req,
          tenantId: projectId,
          userId,
        },
      );
      expect(next).not.toBeCalled();
    });

    test("should set project-permissions-hash in the response header, and never the project snapshot itself, when tenantId is passed in the header and user has tenant access permission (#13705)", async () => {
      getJestSpyOn(JSONFunctions, "serialize").mockReturnValueOnce({});
      const spyGetUserTenantAccessPermissionWithTenantId: jest.Spied<
        typeof UserMiddleware.getUserTenantAccessPermissionWithTenantId
      > = jest
        .spyOn(UserMiddleware, "getUserTenantAccessPermissionWithTenantId")
        .mockResolvedValueOnce(mockedTenantAccessPermission);

      await UserMiddleware.getUserMiddleware(req, res, next);

      expect(res.set).not.toHaveBeenCalledWith(
        "project-permissions",
        expect.anything(),
      );
      expect(res.set).toHaveBeenCalledWith(
        "project-permissions-hash",
        hashValue,
      );
      expect(next).toHaveBeenCalled();

      expect(spyGetUserTenantAccessPermissionWithTenantId).toHaveBeenCalledWith(
        {
          req,
          tenantId: projectId,
          userId,
        },
      );
    });

    test("should not call getUserTenantAccessPermissionForMultiTenant, when is-multi-tenant-query is set in the request header and but userGlobalAccessPermission's projectIds length is zero", async () => {
      const mockedRequest: Partial<ExpressRequest> = {
        headers: { "is-multi-tenant-query": "yes" },
      };

      // A request across projects names none (MultiTenantQuery).
      getJestSpyOn(ProjectMiddleware, "getProjectId").mockReturnValueOnce(null);
      getJestSpyOn(
        AccessTokenService,
        "getUserGlobalAccessPermission",
      ).mockResolvedValueOnce({
        ...mockedGlobalAccessPermission,
        projectIds: [],
      });
      const spyGetUserTenantAccessPermissionForMultiTenant: jest.Spied<
        typeof UserMiddleware.getUserTenantAccessPermissionForMultiTenant
      > = jest.spyOn(
        UserMiddleware,
        "getUserTenantAccessPermissionForMultiTenant",
      );

      await UserMiddleware.getUserMiddleware(
        mockedRequest as ExpressRequest,
        res,
        next,
      );

      expect(res.set).not.toHaveBeenCalledWith(
        "project-permissions",
        expect.anything(),
      );
      expect(res.set).not.toHaveBeenCalledWith(
        "project-permissions-hash",
        expect.anything(),
      );
      expect(next).toHaveBeenCalled();
      expect(
        spyGetUserTenantAccessPermissionForMultiTenant,
      ).not.toHaveBeenCalled();
    });

    test("should read the user's permissions in every project of theirs, when is-multi-tenant-query is set in the request header and the request names no project", async () => {
      const mockedRequest: Partial<ExpressRequest> = {
        headers: { "is-multi-tenant-query": "yes" },
      };

      // A request across projects names none (MultiTenantQuery).
      getJestSpyOn(ProjectMiddleware, "getProjectId").mockReturnValueOnce(null);
      getJestSpyOn(JSONFunctions, "serialize").mockReturnValue({});
      getJestSpyOn(
        AccessTokenService,
        "getUserGlobalAccessPermission",
      ).mockResolvedValueOnce(mockedGlobalAccessPermission);
      const spyGetUserTenantAccessPermissionForMultiTenant: jest.Spied<
        typeof UserMiddleware.getUserTenantAccessPermissionForMultiTenant
      > = jest
        .spyOn(UserMiddleware, "getUserTenantAccessPermissionForMultiTenant")
        .mockResolvedValueOnce({
          [projectId.toString()]: mockedTenantAccessPermission,
        });

      await UserMiddleware.getUserMiddleware(
        mockedRequest as ExpressRequest,
        res,
        next,
      );

      expect(
        (mockedRequest as OneUptimeRequest).userTenantAccessPermission,
      ).toEqual({
        [projectId.toString()]: mockedTenantAccessPermission,
      });
      // No one project is named, so there are no one project's permissions to send.
      expect(res.set).not.toHaveBeenCalledWith(
        "project-permissions",
        expect.anything(),
      );
      expect(next).toHaveBeenCalled();
      expect(
        spyGetUserTenantAccessPermissionForMultiTenant,
      ).toHaveBeenCalledWith(
        mockedRequest,
        userId,
        mockedGlobalAccessPermission.projectIds,
        mockedGlobalAccessPermission,
      );
    });

    test("should refuse a request that names a project and sets is-multi-tenant-query with a 400, before anything is read for it", async () => {
      // getProjectId names projectId (beforeAll).
      const mockedRequest: Partial<ExpressRequest> = {
        headers: { "is-multi-tenant-query": "yes" },
      };

      const spyGetUserTenantAccessPermissionWithTenantId: jest.Spied<
        typeof UserMiddleware.getUserTenantAccessPermissionWithTenantId
      > = jest.spyOn(
        UserMiddleware,
        "getUserTenantAccessPermissionWithTenantId",
      );
      const spyGetUserTenantAccessPermissionForMultiTenant: jest.Spied<
        typeof UserMiddleware.getUserTenantAccessPermissionForMultiTenant
      > = jest.spyOn(
        UserMiddleware,
        "getUserTenantAccessPermissionForMultiTenant",
      );

      await UserMiddleware.getUserMiddleware(
        mockedRequest as ExpressRequest,
        res,
        next,
      );

      expect(Response.sendErrorResponse).toHaveBeenCalledWith(
        mockedRequest,
        res,
        new BadDataException(MultiTenantQuery.WITH_PROJECT_MESSAGE),
      );
      expect(next).not.toHaveBeenCalled();
      expect(
        (mockedRequest as OneUptimeRequest).userTenantAccessPermission,
      ).toBeUndefined();
      expect(
        spyGetUserTenantAccessPermissionWithTenantId,
      ).not.toHaveBeenCalled();
      expect(
        spyGetUserTenantAccessPermissionForMultiTenant,
      ).not.toHaveBeenCalled();
      expect(ProjectService.updateLastActive).not.toHaveBeenCalled();
    });

    test("should not set project-permissions and project-permissions-hash in the response header, when the project-permissions-hash set in the request header equals the projectPermissionsHash computed from userTenantAccessPermission", async () => {
      const mockedRequest: Partial<ExpressRequest> = {
        headers: { "project-permissions-hash": hashValue },
      };

      const spyGetUserTenantAccessPermissionWithTenantId: jest.Spied<
        typeof UserMiddleware.getUserTenantAccessPermissionWithTenantId
      > = jest
        .spyOn(UserMiddleware, "getUserTenantAccessPermissionWithTenantId")
        .mockResolvedValueOnce(mockedTenantAccessPermission);

      await UserMiddleware.getUserMiddleware(
        mockedRequest as ExpressRequest,
        res,
        next,
      );

      expect(res.set).not.toHaveBeenCalledWith(
        "project-permissions",
        expect.anything(),
      );
      expect(res.set).not.toHaveBeenCalledWith(
        "project-permissions-hash",
        expect.anything(),
      );
      expect(next).toHaveBeenCalled();

      expect(spyGetUserTenantAccessPermissionWithTenantId).toHaveBeenCalledWith(
        {
          req: mockedRequest,
          tenantId: projectId,
          userId,
        },
      );
    });
    /*
     * AccessTokenService only serves a cached project permission while the
     * user's global permission still lists the project. The middleware is
     * already reading that global permission, so it hands the same pending
     * read to the tenant lookup instead of letting it read the key again.
     */
    test("should hand the global permission it is resolving to the tenant permission lookup", async () => {
      const spyGetUserGlobalAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserGlobalAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValueOnce(mockedGlobalAccessPermission);
      const spyGetUserTenantAccessPermissionWithTenantId: jest.Spied<
        typeof UserMiddleware.getUserTenantAccessPermissionWithTenantId
      > = jest
        .spyOn(UserMiddleware, "getUserTenantAccessPermissionWithTenantId")
        .mockResolvedValueOnce(mockedTenantAccessPermission);

      await UserMiddleware.getUserMiddleware(req, res, next);

      expect(spyGetUserGlobalAccessPermission).toHaveBeenCalledTimes(1);
      expect(
        spyGetUserTenantAccessPermissionWithTenantId,
      ).toHaveBeenCalledTimes(1);

      const handedOver: unknown = (
        spyGetUserTenantAccessPermissionWithTenantId.mock.calls[0]![0] as {
          userGlobalAccessPermission?: unknown;
        }
      ).userGlobalAccessPermission;

      expect(handedOver).toBeInstanceOf(Promise);
      await expect(handedOver).resolves.toBe(mockedGlobalAccessPermission);
      expect(next).toHaveBeenCalled();
    });
  });

  describe("getUserTenantAccessPermissionWithTenantId", () => {
    const req: ExpressRequest = {} as ExpressRequest;

    const spyGetRequireSsoForLogin: jest.Spied<
      typeof ProjectService.getRequireSsoForLogin
    > = jest.spyOn(ProjectService, "getRequireSsoForLogin");
    const spyGetRequireSsoWithSsoProviderId: jest.Spied<
      typeof ProjectService.getRequireSsoWithSsoProviderId
    > = jest.spyOn(ProjectService, "getRequireSsoWithSsoProviderId");
    /*
     * The enforcement entry point is `isSsoSatisfiedForProject`, not the
     * stateless `doesSsoTokenForProjectExist`: a Global SSO token also has to
     * clear the provider-trust and project-governance checks, which need the
     * database. Spying here keeps these tests about the middleware's control
     * flow rather than about SSO token internals.
     */
    const spyIsSsoSatisfiedForProject: jest.Spied<
      typeof UserMiddleware.isSsoSatisfiedForProject
    > = jest.spyOn(UserMiddleware, "isSsoSatisfiedForProject");
    const spyGetGlobalRequireSsoForLogin: jest.Spied<
      typeof GlobalConfigService.getRequireSsoForLogin
    > = jest.spyOn(GlobalConfigService, "getRequireSsoForLogin");

    afterEach(() => {
      jest.clearAllMocks();
      uninstallEnterpriseModule();
    });

    /*
     * By default no project requires a specific SSO provider (discriminator),
     * and the instance-wide "Require SSO to Sign In" flag is off. No
     * enterprise module is loaded: a configured requirement is enforced on
     * the Community Edition too.
     */
    beforeEach(() => {
      setTestBillingEnabled(false);
      uninstallEnterpriseModule();
      spyGetRequireSsoWithSsoProviderId.mockResolvedValue(null);
      spyGetGlobalRequireSsoForLogin.mockResolvedValue(false);
    });

    test("should throw 'Invalid tenantId' error, when project is not found for the tenantId", async () => {
      spyGetRequireSsoForLogin.mockRejectedValueOnce(
        new ProjectGoneException(ObjectID.generate().toString()),
      );

      await expect(
        UserMiddleware.getUserTenantAccessPermissionWithTenantId({
          req,
          tenantId: projectId,
          userId,
        }),
      ).rejects.toThrowError(new TenantNotFoundException("Invalid tenantId"));
      expect(spyGetRequireSsoForLogin).toHaveBeenCalledWith(projectId);
    });

    test("should throw, when the instance-wide sign-in rule cannot be read: never 'not required'", async () => {
      spyGetRequireSsoForLogin.mockResolvedValueOnce(false);
      spyGetGlobalRequireSsoForLogin.mockRejectedValueOnce(
        new Error("database down"),
      );

      await expect(
        UserMiddleware.getUserTenantAccessPermissionWithTenantId({
          req,
          tenantId: projectId,
          userId,
        }),
      ).rejects.toThrow("database down");
      expect(spyIsSsoSatisfiedForProject).not.toHaveBeenCalled();
    });

    test("should throw, when the provider the project pins cannot be read: never 'any provider will do'", async () => {
      spyGetRequireSsoForLogin.mockResolvedValueOnce(true);
      spyGetRequireSsoWithSsoProviderId.mockRejectedValueOnce(
        new Error("database down"),
      );

      await expect(
        UserMiddleware.getUserTenantAccessPermissionWithTenantId({
          req,
          tenantId: projectId,
          userId,
        }),
      ).rejects.toThrow("database down");
      expect(spyIsSsoSatisfiedForProject).not.toHaveBeenCalled();
    });

    test("should throw SsoAuthorizationException error, when sso login is required but sso token for the projectId does not exist", async () => {
      spyGetRequireSsoForLogin.mockResolvedValueOnce(true);

      spyIsSsoSatisfiedForProject.mockResolvedValueOnce(false);

      await expect(
        UserMiddleware.getUserTenantAccessPermissionWithTenantId({
          req,
          tenantId: projectId,
          userId,
        }),
      ).rejects.toThrowError(new SsoAuthorizationException());
      expect(spyIsSsoSatisfiedForProject).toHaveBeenCalledWith({
        req,
        projectId,
        userId,
        requiredSsoProviderId: undefined,
      });
    });

    test("should return null when getUserTenantAccessPermission returns null", async () => {
      spyGetRequireSsoForLogin.mockResolvedValueOnce(false);

      const spyGetUserTenantAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserTenantAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValueOnce(null);

      const result: UserTenantAccessPermission | null =
        await UserMiddleware.getUserTenantAccessPermissionWithTenantId({
          req,
          tenantId: projectId,
          userId,
        });

      expect(result).toBeNull();
      expect(spyGetUserTenantAccessPermission).toHaveBeenLastCalledWith(
        userId,
        projectId,
        { userGlobalAccessPermission: undefined },
      );
    });

    test("should return UserTenantAccessPermission", async () => {
      const mockedUserTenantAccessPermission: UserTenantAccessPermission = {
        projectId,
      } as UserTenantAccessPermission;

      spyGetRequireSsoForLogin.mockResolvedValueOnce(false);

      const spyGetUserTenantAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserTenantAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValueOnce(mockedUserTenantAccessPermission);

      const result: UserTenantAccessPermission | null =
        await UserMiddleware.getUserTenantAccessPermissionWithTenantId({
          req,
          tenantId: projectId,
          userId,
        });

      expect(result).toEqual(mockedUserTenantAccessPermission);
      expect(spyGetUserTenantAccessPermission).toHaveBeenLastCalledWith(
        userId,
        projectId,
        { userGlobalAccessPermission: undefined },
      );
    });
    test("should forward the caller's global permission to AccessTokenService", async () => {
      spyGetRequireSsoForLogin.mockResolvedValueOnce(false);

      const spyGetUserTenantAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserTenantAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValueOnce(null);

      const userGlobalAccessPermission: Promise<UserGlobalAccessPermission | null> =
        Promise.resolve({
          projectIds: [projectId],
        } as UserGlobalAccessPermission);

      await UserMiddleware.getUserTenantAccessPermissionWithTenantId({
        req,
        tenantId: projectId,
        userId,
        userGlobalAccessPermission,
      });

      expect(spyGetUserTenantAccessPermission).toHaveBeenCalledWith(
        userId,
        projectId,
        { userGlobalAccessPermission },
      );
    });
  });

  describe("getUserTenantAccessPermissionForMultiTenant", () => {
    const req: ExpressRequest = {} as ExpressRequest;
    const mockedUserTenantAccessPermission: UserTenantAccessPermission = {
      projectId,
    } as UserTenantAccessPermission;

    const spyGetProjectRequireSsoForLogin: jest.Spied<
      typeof ProjectService.getRequireSsoForLogin
    > = jest.spyOn(ProjectService, "getRequireSsoForLogin");
    const spyGetRequireSsoWithSsoProviderId: jest.Spied<
      typeof ProjectService.getRequireSsoWithSsoProviderId
    > = jest.spyOn(ProjectService, "getRequireSsoWithSsoProviderId");
    /*
     * The enforcement entry point is `isSsoSatisfiedForProject`, not the
     * stateless `doesSsoTokenForProjectExist`: a Global SSO token also has to
     * clear the provider-trust and project-governance checks, which need the
     * database. Spying here keeps these tests about the middleware's control
     * flow rather than about SSO token internals.
     */
    const spyIsSsoSatisfiedForProject: jest.Spied<
      typeof UserMiddleware.isSsoSatisfiedForProject
    > = jest.spyOn(UserMiddleware, "isSsoSatisfiedForProject");
    const spyGetGlobalRequireSsoForLogin: jest.Spied<
      typeof GlobalConfigService.getRequireSsoForLogin
    > = jest.spyOn(GlobalConfigService, "getRequireSsoForLogin");

    afterEach(() => {
      jest.clearAllMocks();
      uninstallEnterpriseModule();
    });

    /*
     * By default neither a project's own nor the instance-wide "Require SSO to
     * Sign In" flag is on, and no project requires a specific SSO provider. No
     * enterprise module is loaded: a configured requirement is enforced on
     * the Community Edition too.
     */
    beforeEach(() => {
      setTestBillingEnabled(false);
      uninstallEnterpriseModule();
      spyGetProjectRequireSsoForLogin.mockResolvedValue(false);
      spyGetRequireSsoWithSsoProviderId.mockResolvedValue(null);
      spyGetGlobalRequireSsoForLogin.mockResolvedValue(false);

      // Answered project by project through the per-project stubs below.
      answerMultiTenantReadsProjectByProject();
    });

    test("should return null, when projectIds length is zero", async () => {
      const result: Dictionary<UserTenantAccessPermission> | null =
        await UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
          req,
          userId,
          [],
        );

      expect(result).toBeNull();
      expect(spyGetProjectRequireSsoForLogin).not.toBeCalled();
    });

    test("should return the SSO marker alone, when project for a projectId is found, sso is required for login, but sso token does not exist for that projectId (#11653)", async () => {
      spyIsSsoSatisfiedForProject.mockResolvedValueOnce(false);
      spyGetProjectRequireSsoForLogin.mockResolvedValueOnce(true);

      const spyGetDefaultUserTenantAccessPermission: jest.Spied<
        typeof UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission
      > = jest
        .spyOn(UserPermissionUtil, "getSsoSignInAwaitedTenantAccessPermission")
        .mockReturnValueOnce(mockedUserTenantAccessPermission);

      const result: Dictionary<UserTenantAccessPermission> | null =
        await UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
          req,
          userId,
          [projectId],
        );

      expect(result).toEqual({
        [projectId.toString()]: mockedUserTenantAccessPermission,
      });
      expect(spyIsSsoSatisfiedForProject).toHaveBeenCalledWith({
        req,
        projectId,
        userId,
        requiredSsoProviderId: undefined,
      });
      expect(spyGetDefaultUserTenantAccessPermission).toHaveBeenCalledWith(
        projectId,
      );
    });

    test("should return user tenant access permission, when project for a projectId is found, sso is not required for login and project level permission exist for the projectId", async () => {
      const spyGetUserTenantAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserTenantAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValueOnce(mockedUserTenantAccessPermission);

      const result: Dictionary<UserTenantAccessPermission> | null =
        await UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
          req,
          userId,
          [projectId],
        );

      expect(result).toEqual({
        [projectId.toString()]: mockedUserTenantAccessPermission,
      });
      expect(spyIsSsoSatisfiedForProject).not.toBeCalled();
      expect(spyGetUserTenantAccessPermission).toHaveBeenCalledWith(
        userId,
        projectId,
        { userGlobalAccessPermission: undefined },
      );
    });

    test("should return null, when project for a projectId is found, sso is not required for login but project level permission does not exist for the projectId", async () => {
      const spyGetUserTenantAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserTenantAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValueOnce(null);

      const result: Dictionary<UserTenantAccessPermission> | null =
        await UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
          req,
          userId,
          [projectId],
        );

      expect(result).toBeNull();
      expect(spyGetUserTenantAccessPermission).toHaveBeenCalledWith(
        userId,
        projectId,
        { userGlobalAccessPermission: undefined },
      );
    });

    test("should leave a project out, when project for a projectId is not found, even when a project level permission is still held for the projectId", async () => {
      spyGetProjectRequireSsoForLogin.mockRejectedValueOnce(
        new ProjectGoneException(ObjectID.generate().toString()),
      );

      // What a permission cache could still hold for a project deleted since.
      const spyGetUserTenantAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserTenantAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValue(mockedUserTenantAccessPermission);

      try {
        const result: Dictionary<UserTenantAccessPermission> | null =
          await UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
            req,
            userId,
            [projectId],
          );

        expect(result).toBeNull();
        expect(spyGetUserTenantAccessPermission).not.toHaveBeenCalled();
      } finally {
        spyGetUserTenantAccessPermission.mockReset();
      }
    });

    test("should return null, when project for a projectId is not found, and project level permission does not exist for the projectId", async () => {
      spyGetProjectRequireSsoForLogin.mockRejectedValueOnce(
        new ProjectGoneException(ObjectID.generate().toString()),
      );

      const spyGetUserTenantAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserTenantAccessPermission
      > = jest.spyOn(AccessTokenService, "getUserTenantAccessPermission");

      const result: Dictionary<UserTenantAccessPermission> | null =
        await UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
          req,
          userId,
          [projectId],
        );

      expect(result).toBeNull();
      expect(spyGetUserTenantAccessPermission).not.toHaveBeenCalled();
    });

    test("should throw, when the sign-in rule of a project cannot be read", async () => {
      spyGetProjectRequireSsoForLogin.mockRejectedValueOnce(
        new Error("database down"),
      );

      await expect(
        UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
          req,
          userId,
          [projectId],
        ),
      ).rejects.toThrow("database down");
    });

    test("should throw, when the instance-wide sign-in rule cannot be read, and not read it for a master admin", async () => {
      spyGetGlobalRequireSsoForLogin.mockRejectedValue(
        new Error("database down"),
      );

      await expect(
        UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
          req,
          userId,
          [projectId],
        ),
      ).rejects.toThrow("database down");

      spyGetGlobalRequireSsoForLogin.mockClear();

      const spyGetUserTenantAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserTenantAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValue(mockedUserTenantAccessPermission);

      try {
        await expect(
          UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
            {
              userAuthorization: { isMasterAdmin: true },
            } as unknown as ExpressRequest,
            userId,
            [projectId],
          ),
        ).resolves.toEqual({
          [projectId.toString()]: mockedUserTenantAccessPermission,
        });
        expect(spyGetGlobalRequireSsoForLogin).not.toHaveBeenCalled();
      } finally {
        spyGetUserTenantAccessPermission.mockReset();
      }
    });

    test("should throw, when the provider a project pins cannot be read", async () => {
      spyGetProjectRequireSsoForLogin.mockResolvedValueOnce(true);
      spyGetRequireSsoWithSsoProviderId.mockRejectedValueOnce(
        new Error("database down"),
      );

      await expect(
        UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
          req,
          userId,
          [projectId],
        ),
      ).rejects.toThrow("database down");
      expect(spyIsSsoSatisfiedForProject).not.toHaveBeenCalled();
    });

    test("should hand every project's lookup the global permission the project list came from", async () => {
      const otherProjectId: ObjectID = ObjectID.generate();
      const userGlobalAccessPermission: UserGlobalAccessPermission = {
        projectIds: [projectId, otherProjectId],
      } as UserGlobalAccessPermission;

      const spyGetUserTenantAccessPermission: jest.Spied<
        typeof AccessTokenService.getUserTenantAccessPermission
      > = jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValue(mockedUserTenantAccessPermission);

      await UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
        req,
        userId,
        userGlobalAccessPermission.projectIds,
        userGlobalAccessPermission,
      );

      // One read for both projects, handed the global permission once.
      expect(
        AccessTokenService.getUserTenantAccessPermissions,
      ).toHaveBeenCalledTimes(1);
      expect(
        AccessTokenService.getUserTenantAccessPermissions,
      ).toHaveBeenCalledWith(userId, [projectId, otherProjectId], {
        userGlobalAccessPermission,
      });
      expect(spyGetUserTenantAccessPermission).toHaveBeenCalledTimes(2);
      expect(spyGetUserTenantAccessPermission).toHaveBeenCalledWith(
        userId,
        projectId,
        { userGlobalAccessPermission },
      );
      expect(spyGetUserTenantAccessPermission).toHaveBeenCalledWith(
        userId,
        otherProjectId,
        { userGlobalAccessPermission },
      );
    });
  });
});
