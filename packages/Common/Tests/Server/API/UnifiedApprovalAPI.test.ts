import { mockRouter } from "./Helpers";
import {
  UNIFIED_APPROVAL_DECIDE_PATH,
  UNIFIED_APPROVAL_LIST_PATH,
  UNIFIED_APPROVAL_PENDING_PATH,
  parseUnifiedApprovalDecisionBody,
  parseUnifiedApprovalListOptions,
} from "../../../Server/API/UnifiedApprovalAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import UnifiedApprovalService from "../../../Server/Utils/Approval/UnifiedApprovalService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalDecisionResult,
  UnifiedApprovalEngine,
  UnifiedApprovalListResult,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
  buildUnifiedApprovalId,
  createEmptyCountsByEngine,
} from "../../../Types/Approval/UnifiedApproval";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendJsonObjectResponse: jest.fn(),
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const USER_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const RECORD_ID: string = "33333333-3333-4333-8333-333333333333";

function buildMemberProps(
  projectId: ObjectID = PROJECT_ID,
  permissions: Array<Permission> = [Permission.ProjectAdmin],
): DatabaseCommonInteractionProps {
  const rows: Array<UserPermission> = permissions.map(
    (permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission,
        labelIds: [],
      };
    },
  );
  const tenantAccess: UserTenantAccessPermission = {
    _type: "UserTenantAccessPermission",
    projectId,
    permissions: rows,
  };

  return {
    tenantId: projectId,
    userId: USER_ID,
    userType: UserType.User,
    userTenantAccessPermission: {
      [projectId.toString()]: tenantAccess,
    },
    isMultiTenantRequest: true,
  };
}

function createReq(data: {
  body?: JSONObject | undefined;
  query?: Record<string, unknown> | undefined;
}): ExpressRequest {
  return {
    body: data.body || {},
    query: data.query || {},
    params: {},
    headers: {},
  } as unknown as ExpressRequest;
}

describe("UnifiedApprovalAPI parsers", () => {
  test("parseUnifiedApprovalListOptions parses comma-separated & array filters and caps limit", () => {
    expect(
      parseUnifiedApprovalListOptions({
        engines: "AutoRemediation,RunbookStep,AutoRemediation",
        riskLevels: ["High", "Critical"],
        onlyActionableByCurrentUser: "true",
        limit: "999",
      }),
    ).toEqual({
      engines: [
        UnifiedApprovalEngine.AutoRemediation,
        UnifiedApprovalEngine.RunbookStep,
      ],
      riskLevels: [
        UnifiedApprovalRiskLevel.High,
        UnifiedApprovalRiskLevel.Critical,
      ],
      onlyActionableByCurrentUser: true,
      limit: 200,
    });

    expect(() => {
      parseUnifiedApprovalListOptions({ engines: "DoesNotExist" });
    }).toThrow(BadDataException);

    expect(() => {
      parseUnifiedApprovalListOptions({ riskLevels: "Extreme" });
    }).toThrow(BadDataException);
  });

  test("parseUnifiedApprovalDecisionBody validates engine, sourceRecordId, action, fingerprint, targets, toolDecisions, and workspace", () => {
    const parsed: ReturnType<typeof parseUnifiedApprovalDecisionBody> =
      parseUnifiedApprovalDecisionBody({
        engine: UnifiedApprovalEngine.AskAi,
        sourceRecordId: ` ${RECORD_ID} `,
        action: UnifiedApprovalDecisionAction.Approve,
        planFingerprint: " 0123456789abcdef ",
        reason: "Looks safe",
        targets: ["10.0.0.1"],
        toolDecisions: [{ toolCallId: "call_1", approved: true }],
        from: WorkspaceType.Slack,
      });

    expect(parsed).toEqual({
      engine: UnifiedApprovalEngine.AskAi,
      sourceRecordId: RECORD_ID,
      request: {
        action: UnifiedApprovalDecisionAction.Approve,
        planFingerprint: "0123456789abcdef",
        reason: "Looks safe",
        targets: ["10.0.0.1"],
        toolDecisions: [{ toolCallId: "call_1", approved: true }],
        from: WorkspaceType.Slack,
      },
    });

    expect(() => {
      parseUnifiedApprovalDecisionBody({
        engine: "Unknown",
        sourceRecordId: RECORD_ID,
        action: "Approve",
      });
    }).toThrow(BadDataException);

    expect(() => {
      parseUnifiedApprovalDecisionBody({
        engine: UnifiedApprovalEngine.AutoRemediation,
        sourceRecordId: "   ",
        action: "Approve",
      });
    }).toThrow(BadDataException);

    expect(() => {
      parseUnifiedApprovalDecisionBody({
        engine: UnifiedApprovalEngine.AutoRemediation,
        sourceRecordId: RECORD_ID,
        action: "Delete",
      });
    }).toThrow(BadDataException);

    expect(() => {
      parseUnifiedApprovalDecisionBody({
        engine: UnifiedApprovalEngine.SecurityPlaybook,
        sourceRecordId: RECORD_ID,
        action: "Approve",
        targets: [123 as unknown as string],
      });
    }).toThrow(BadDataException);

    expect(() => {
      parseUnifiedApprovalDecisionBody({
        engine: UnifiedApprovalEngine.AskAi,
        sourceRecordId: RECORD_ID,
        action: "Approve",
        toolDecisions: [{ toolCallId: "", approved: true }],
      });
    }).toThrow(BadDataException);

    expect(() => {
      parseUnifiedApprovalDecisionBody({
        engine: UnifiedApprovalEngine.PublicNote,
        sourceRecordId: RECORD_ID,
        action: "Approve",
        from: "Discord",
      });
    }).toThrow(BadDataException);
  });
});

describe("UnifiedApprovalAPI routes", () => {
  const res: ExpressResponse = {} as ExpressResponse;

  beforeEach(() => {
    jest.clearAllMocks();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers GET /pending, POST /list, and POST /decide behind UserMiddleware.getUserMiddleware", () => {
    const pendingRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "GET",
      UNIFIED_APPROVAL_PENDING_PATH,
    );
    const listRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "POST",
      UNIFIED_APPROVAL_LIST_PATH,
    );
    const decideRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "POST",
      UNIFIED_APPROVAL_DECIDE_PATH,
    );

    expect(pendingRoute.middleware).toBe(UserMiddleware.getUserMiddleware);
    expect(listRoute.middleware).toBe(UserMiddleware.getUserMiddleware);
    expect(decideRoute.middleware).toBe(UserMiddleware.getUserMiddleware);
  });

  test("rejects anonymous / expired sessions with 401 NotAuthenticatedException before querying any engine", async () => {
    const listSpy: SpyInstance<
      typeof UnifiedApprovalService.listPendingApprovals
    > = jest.spyOn(UnifiedApprovalService, "listPendingApprovals");
    const decideSpy: SpyInstance<typeof UnifiedApprovalService.decideApproval> =
      jest.spyOn(UnifiedApprovalService, "decideApproval");

    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue({
        tenantId: PROJECT_ID,
        userType: UserType.Public,
      });

    for (const [method, uri] of [
      ["GET", UNIFIED_APPROVAL_PENDING_PATH],
      ["POST", UNIFIED_APPROVAL_LIST_PATH],
      ["POST", UNIFIED_APPROVAL_DECIDE_PATH],
    ] as const) {
      const next: Mock = jest.fn();
      await mockRouter
        .match(method, uri)
        .handlerFunction(createReq({}), res, next as unknown as NextFunction);

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(NotAuthenticatedException);
    }

    expect(listSpy).not.toHaveBeenCalled();
    expect(decideSpy).not.toHaveBeenCalled();
  });

  test("rejects API-key callers (no human userId) and non-members with NotAuthorizedException", async () => {
    const decideSpy: SpyInstance<typeof UnifiedApprovalService.decideApproval> =
      jest.spyOn(UnifiedApprovalService, "decideApproval");

    // 1. Project API key without userId.
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue({
        tenantId: PROJECT_ID,
        userType: UserType.API,
        userTenantAccessPermission: {
          [PROJECT_ID.toString()]: {
            _type: "UserTenantAccessPermission",
            projectId: PROJECT_ID,
            permissions: [],
          },
        },
      });

    const apiKeyNext: Mock = jest.fn();
    await mockRouter
      .match("POST", UNIFIED_APPROVAL_DECIDE_PATH)
      .handlerFunction(
        createReq({
          body: {
            engine: UnifiedApprovalEngine.AutoRemediation,
            sourceRecordId: RECORD_ID,
            action: UnifiedApprovalDecisionAction.Approve,
          },
        }),
        res,
        apiKeyNext as unknown as NextFunction,
      );
    expect(apiKeyNext.mock.calls[0]![0]).toBeInstanceOf(NotAuthorizedException);

    // 2. Authenticated user naming another project in tenantid header.
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue({
        tenantId: OTHER_PROJECT_ID,
        userId: USER_ID,
        userType: UserType.User,
        userTenantAccessPermission: {
          [PROJECT_ID.toString()]: {
            _type: "UserTenantAccessPermission",
            projectId: PROJECT_ID,
            permissions: [],
          },
        },
      });

    const crossTenantNext: Mock = jest.fn();
    await mockRouter
      .match("GET", UNIFIED_APPROVAL_PENDING_PATH)
      .handlerFunction(
        createReq({}),
        res,
        crossTenantNext as unknown as NextFunction,
      );
    expect(crossTenantNext.mock.calls[0]![0]).toBeInstanceOf(
      NotAuthorizedException,
    );
    expect(decideSpy).not.toHaveBeenCalled();
  });

  test("GET /unified-approval/pending and POST /unified-approval/list pin tenant props and return inbox payload", async () => {
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(buildMemberProps());

    const emptyResult: UnifiedApprovalListResult = {
      items: [],
      totalCount: 0,
      countsByEngine: createEmptyCountsByEngine(),
      degradedEngines: [],
    };
    const listSpy: SpyInstance<
      typeof UnifiedApprovalService.listPendingApprovals
    > = jest
      .spyOn(UnifiedApprovalService, "listPendingApprovals")
      .mockResolvedValue(emptyResult);

    const getReq: ExpressRequest = createReq({
      query: {
        engines: "AutoRemediation,PublicNote",
        onlyActionableByCurrentUser: "true",
        limit: "25",
      },
    });
    const getNext: Mock = jest.fn();
    await mockRouter
      .match("GET", UNIFIED_APPROVAL_PENDING_PATH)
      .handlerFunction(getReq, res, getNext as unknown as NextFunction);

    expect(getNext).not.toHaveBeenCalled();
    expect(listSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        userId: USER_ID,
        props: expect.objectContaining({ isMultiTenantRequest: false }),
        options: {
          engines: [
            UnifiedApprovalEngine.AutoRemediation,
            UnifiedApprovalEngine.PublicNote,
          ],
          onlyActionableByCurrentUser: true,
          limit: 25,
        },
      }),
    );
    expect(Response.sendJsonObjectResponse).toHaveBeenCalledWith(
      getReq,
      res,
      emptyResult,
    );

    const postReq: ExpressRequest = createReq({
      body: {
        riskLevels: [UnifiedApprovalRiskLevel.Critical],
        limit: 10,
      },
    });
    const postNext: Mock = jest.fn();
    await mockRouter
      .match("POST", UNIFIED_APPROVAL_LIST_PATH)
      .handlerFunction(postReq, res, postNext as unknown as NextFunction);

    expect(postNext).not.toHaveBeenCalled();
    expect(listSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        options: {
          riskLevels: [UnifiedApprovalRiskLevel.Critical],
          limit: 10,
        },
      }),
    );
  });

  test("POST /unified-approval/decide delegates valid decisions and propagates service errors to next()", async () => {
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(buildMemberProps());

    const decisionResult: UnifiedApprovalDecisionResult = {
      id: buildUnifiedApprovalId(
        UnifiedApprovalEngine.AutoRemediation,
        RECORD_ID,
      ),
      engine: UnifiedApprovalEngine.AutoRemediation,
      sourceRecordId: RECORD_ID,
      action: UnifiedApprovalDecisionAction.Approve,
      status: UnifiedApprovalStatus.Approved,
      receivedApprovals: 1,
      requiredApprovals: 1,
      isAwaitingMoreApprovals: false,
      decidedByUserId: USER_ID.toString(),
      decidedAt: "2026-06-01T12:00:00.000Z",
      message: "Approved.",
    };
    const decideSpy: SpyInstance<typeof UnifiedApprovalService.decideApproval> =
      jest
        .spyOn(UnifiedApprovalService, "decideApproval")
        .mockResolvedValue(decisionResult);

    const okReq: ExpressRequest = createReq({
      body: {
        engine: UnifiedApprovalEngine.AutoRemediation,
        sourceRecordId: RECORD_ID,
        action: UnifiedApprovalDecisionAction.Approve,
        planFingerprint: "0123456789abcdef",
        from: WorkspaceType.MicrosoftTeams,
      },
    });
    const okNext: Mock = jest.fn();
    await mockRouter
      .match("POST", UNIFIED_APPROVAL_DECIDE_PATH)
      .handlerFunction(okReq, res, okNext as unknown as NextFunction);

    expect(okNext).not.toHaveBeenCalled();
    expect(decideSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.AutoRemediation,
        sourceRecordId: RECORD_ID,
        userId: USER_ID,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: "0123456789abcdef",
          from: WorkspaceType.MicrosoftTeams,
        },
      }),
    );
    expect(Response.sendJsonObjectResponse).toHaveBeenCalledWith(
      okReq,
      res,
      decisionResult,
    );

    // Service error (e.g. NotFoundException) forwarded cleanly to next().
    decideSpy.mockRejectedValueOnce(new NotFoundException("Not found"));
    const errNext: Mock = jest.fn();
    await mockRouter
      .match("POST", UNIFIED_APPROVAL_DECIDE_PATH)
      .handlerFunction(okReq, res, errNext as unknown as NextFunction);

    expect(errNext).toHaveBeenCalledTimes(1);
    expect(errNext.mock.calls[0]![0]).toBeInstanceOf(NotFoundException);
  });
});
