import { mockRouter } from "./Helpers";
import {
  parseClosedLoopAutonomyBody,
  parseClosedLoopSummaryBody,
} from "../../../Server/API/ClosedLoopOverviewAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ClosedLoopOverviewReader from "../../../Server/Utils/AI/Outcomes/ClosedLoopOverviewReader";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import ServerProductRoutes from "../../../Server/Utils/ServerProducts/ServerProductRoutes";
import { AutonomyTrustLevel } from "../../../Types/AI/AutonomyTrustLevel";
import {
  CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH,
  CLOSED_LOOP_OVERVIEW_SUMMARY_PATH,
  ClosedLoopAutonomyAdjustmentResponse,
  ClosedLoopOverviewData,
  parseClosedLoopOverviewData,
} from "../../../Types/AI/ClosedLoopOverview";
import CodeFixTaskType from "../../../Types/AI/CodeFixTaskType";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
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
const REPO_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const USER_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");

function buildPrincipalProps(data?: {
  projectId?: ObjectID | undefined;
  userId?: ObjectID | undefined;
  userType?: UserType | undefined;
  permissions?: Array<Permission> | undefined;
}): DatabaseCommonInteractionProps {
  const projectId: ObjectID = data?.projectId || PROJECT_ID;
  const permissions: Array<Permission> = data?.permissions || [
    Permission.ProjectAdmin,
  ];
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
    userId: data && "userId" in data ? data.userId : USER_ID,
    userType: data?.userType || UserType.User,
    userTenantAccessPermission: {
      [projectId.toString()]: tenantAccess,
    },
    isMultiTenantRequest: true,
  };
}

function createReq(body: JSONObject = {}): ExpressRequest {
  return {
    body,
    query: {},
    params: {},
    headers: {},
  } as unknown as ExpressRequest;
}

function sampleOverview(): ClosedLoopOverviewData {
  return {
    projectId: PROJECT_ID.toString(),
    generatedAt: "2026-12-07T18:00:00.000Z",
    windowDays: 90,
    canManageAutonomy: true,
    pendingApprovals: [],
    pendingApprovalsTotalCount: 0,
    funnel: {
      windowDays: 90,
      detected: 12,
      fixed: 8,
      openFixes: 2,
      verifiedInProduction: 7,
      regressedInProduction: 1,
      lessonsLearned: 4,
      verificationRatePercent: 88,
    },
    autonomyLanes: [],
    advancedSettings: {
      projectAiEnabled: true,
      projectAutoMergeOptIn: false,
      optedInTaskTypes: [],
      sloDeploymentsAllowed: true,
      frozenSloCount: 0,
      evaluatedSloCount: 2,
      activePolicyRuleCount: 1,
      autoRemediationRuleCount: 1,
      connectedRepositoryCount: 1,
      productionReviewEnabledRepositoryCount: 1,
      sandboxMode: "isolated-container",
      sandboxRuntimeLabel: "Docker",
    },
    degradedSources: [],
  };
}

function sampleAdjustmentResponse(): ClosedLoopAutonomyAdjustmentResponse {
  return {
    lane: {
      taskType: CodeFixTaskType.ImproveLogging,
      label: "Logging Hygiene",
      earnedLevel: AutonomyTrustLevel.AutoMergeCanary,
      earnedLevelLabel: "Level 3: Policy-Gated Auto-Merge into Canary",
      activeLevel: AutonomyTrustLevel.AutoMergeCanary,
      activeLevelLabel: "Level 3: Policy-Gated Auto-Merge into Canary",
      verifiedStreak: 22,
      sampleCount: 22,
      verifiedCount: 22,
      regressedCount: 0,
      verifiedRatePercent: 100,
      acceptanceRatePercent: 100,
      isAllowlisted: true,
      isOptedIn: true,
      isDemoted: false,
      demotionReason: null,
      nextLevel: null,
      nextLevelLabel: null,
      nextLevelSummary: null,
      requirementsMet: 1,
      requirementsTotal: 1,
      canLoosen: false,
      canTighten: true,
    },
    projectAutoMergeOptIn: true,
    optedInTaskTypes: [CodeFixTaskType.ImproveLogging],
  };
}

describe("ClosedLoopOverviewAPI parsers", () => {
  test("parseClosedLoopSummaryBody validates optional windowDays and codeRepositoryId", () => {
    expect(parseClosedLoopSummaryBody({})).toEqual({});
    expect(
      parseClosedLoopSummaryBody({
        windowDays: 30,
        codeRepositoryId: REPO_ID.toString(),
      }),
    ).toEqual({
      windowDays: 30,
      codeRepositoryId: REPO_ID,
    });

    expect(() => {
      parseClosedLoopSummaryBody({ windowDays: 3 });
    }).toThrow(BadDataException);
    expect(() => {
      parseClosedLoopSummaryBody({ windowDays: 14.5 });
    }).toThrow(BadDataException);
    expect(() => {
      parseClosedLoopSummaryBody({ codeRepositoryId: "not-a-uuid" });
    }).toThrow(BadDataException);
  });

  test("parseClosedLoopAutonomyBody validates taskType, targetLevel, and optional fields", () => {
    expect(
      parseClosedLoopAutonomyBody({
        taskType: CodeFixTaskType.ImproveLogging,
        targetLevel: AutonomyTrustLevel.AutoMergeCanary,
        codeRepositoryId: REPO_ID.toString(),
        windowDays: 60,
      }),
    ).toEqual({
      request: {
        taskType: CodeFixTaskType.ImproveLogging,
        targetLevel: AutonomyTrustLevel.AutoMergeCanary,
        codeRepositoryId: REPO_ID.toString(),
      },
      windowDays: 60,
    });

    expect(() => {
      parseClosedLoopAutonomyBody({
        taskType: "InvalidTask",
        targetLevel: 1,
      });
    }).toThrow(BadDataException);

    expect(() => {
      parseClosedLoopAutonomyBody({
        taskType: CodeFixTaskType.ImproveLogging,
        targetLevel: 4,
      });
    }).toThrow(BadDataException);
  });
});

describe("ClosedLoopOverviewAPI routes", () => {
  const sendJsonMock: Mock<typeof Response.sendJsonObjectResponse> =
    Response.sendJsonObjectResponse as Mock<
      typeof Response.sendJsonObjectResponse
    >;

  beforeEach(() => {
    sendJsonMock.mockClear();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers both routes with UserMiddleware and product refusal middleware on autonomy writes", () => {
    const summaryRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "POST",
      CLOSED_LOOP_OVERVIEW_SUMMARY_PATH,
    );
    expect(summaryRoute.middlewares[0]).toBe(UserMiddleware.getUserMiddleware);

    const autonomyRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "POST",
      CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH,
    );
    expect(autonomyRoute.middlewares[0]).toBe(UserMiddleware.getUserMiddleware);
    expect(ServerProductRoutes.isRefusal(autonomyRoute.middlewares[1])).toBe(
      true,
    );
  });

  describe("POST /closed-loop-overview/summary", () => {
    function getSummaryHandler(): (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => void | Promise<void> {
      return mockRouter.match("POST", CLOSED_LOOP_OVERVIEW_SUMMARY_PATH)
        .handlerFunction;
    }

    test("rejects anonymous callers with 401 NotAuthenticatedException", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue({
          tenantId: PROJECT_ID,
          userType: UserType.Public,
        });

      const next: Mock<(err?: unknown) => void> = jest.fn();
      await getSummaryHandler()(
        createReq(),
        {} as ExpressResponse,
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledWith(expect.any(NotAuthenticatedException));
      expect(sendJsonMock).not.toHaveBeenCalled();
    });

    test("rejects authenticated callers missing tenant header with 400 BadDataException", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue({
          userId: USER_ID,
          userType: UserType.User,
        });

      const next: Mock<(err?: unknown) => void> = jest.fn();
      await getSummaryHandler()(
        createReq(),
        {} as ExpressResponse,
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledWith(expect.any(BadDataException));
    });

    test("rejects callers who are not members of the tenant project with 422 NotAuthorizedException", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue({
          tenantId: PROJECT_ID,
          userId: USER_ID,
          userType: UserType.User,
          userTenantAccessPermission: {},
        });

      const next: Mock<(err?: unknown) => void> = jest.fn();
      await getSummaryHandler()(
        createReq(),
        {} as ExpressResponse,
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
    });

    test("rejects mismatched body projectId with NotAuthorizedException", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(buildPrincipalProps());

      const next: Mock<(err?: unknown) => void> = jest.fn();
      await getSummaryHandler()(
        createReq({ projectId: OTHER_PROJECT_ID.toString() }),
        {} as ExpressResponse,
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
    });

    test("returns summary for authenticated project members and pins isMultiTenantRequest=false", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(buildPrincipalProps());

      const readerSpy: SpyInstance<
        typeof ClosedLoopOverviewReader.readSummary
      > = jest
        .spyOn(ClosedLoopOverviewReader, "readSummary")
        .mockResolvedValue(sampleOverview());

      const req: ExpressRequest = createReq({ windowDays: 30 });
      const res: ExpressResponse = {} as ExpressResponse;
      const next: Mock<(err?: unknown) => void> = jest.fn();

      await getSummaryHandler()(req, res, next as unknown as NextFunction);

      expect(next).not.toHaveBeenCalled();
      expect(readerSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          projectId: PROJECT_ID,
          windowDays: 30,
          props: expect.objectContaining({
            tenantId: PROJECT_ID,
            isMultiTenantRequest: false,
          }),
        }),
      );
      expect(sendJsonMock).toHaveBeenCalledWith(req, res, sampleOverview());
    });

    /*
     * The project's AI switch its reader could not read (#13481): sent as
     * null with the read marked degraded, so the page says it is unknown -
     * never true, which the page showed as Enabled.
     */
    test("sends an AI switch its reader could not read as null, with the read marked degraded", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(buildPrincipalProps());

      const overview: ClosedLoopOverviewData = sampleOverview();
      const unread: ClosedLoopOverviewData = {
        ...overview,
        advancedSettings: {
          ...overview.advancedSettings,
          projectAiEnabled: null,
        },
        degradedSources: ["project-ai"],
      };

      jest
        .spyOn(ClosedLoopOverviewReader, "readSummary")
        .mockResolvedValue(unread);

      const req: ExpressRequest = createReq();
      const res: ExpressResponse = {} as ExpressResponse;
      const next: Mock<(err?: unknown) => void> = jest.fn();

      await getSummaryHandler()(req, res, next as unknown as NextFunction);

      expect(next).not.toHaveBeenCalled();
      expect(sendJsonMock).toHaveBeenCalledTimes(1);

      // As the page reads it, once it is JSON: null stays null.
      const sent: JSONObject = JSON.parse(
        JSON.stringify(sendJsonMock.mock.calls[0]![2]),
      ) as JSONObject;
      const read: ClosedLoopOverviewData | null =
        parseClosedLoopOverviewData(sent);

      expect(
        (sent["advancedSettings"] as JSONObject)["projectAiEnabled"],
      ).toBeNull();
      expect(read?.advancedSettings.projectAiEnabled).toBeNull();
      expect(read?.degradedSources).toEqual(["project-ai"]);
    });

    /*
     * The AI rules and the Runners its reader could not read (#13507):
     * sent as null with the reads marked degraded, so the page says they
     * are unknown - never 0, which the page showed as "0 rules", or a
     * sandbox Not configured.
     */
    test("sends AI rules and Runners its reader could not read as null, with the reads marked degraded", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(buildPrincipalProps());

      const overview: ClosedLoopOverviewData = sampleOverview();
      const unread: ClosedLoopOverviewData = {
        ...overview,
        advancedSettings: {
          ...overview.advancedSettings,
          activePolicyRuleCount: null,
          autoRemediationRuleCount: null,
          sandboxMode: null,
          sandboxRuntimeLabel: null,
        },
        degradedSources: ["auto-remediation-rules", "runners"],
      };

      jest
        .spyOn(ClosedLoopOverviewReader, "readSummary")
        .mockResolvedValue(unread);

      const req: ExpressRequest = createReq();
      const res: ExpressResponse = {} as ExpressResponse;
      const next: Mock<(err?: unknown) => void> = jest.fn();

      await getSummaryHandler()(req, res, next as unknown as NextFunction);

      expect(next).not.toHaveBeenCalled();
      expect(sendJsonMock).toHaveBeenCalledTimes(1);

      // As the page reads it, once it is JSON: null stays null.
      const sent: JSONObject = JSON.parse(
        JSON.stringify(sendJsonMock.mock.calls[0]![2]),
      ) as JSONObject;
      const read: ClosedLoopOverviewData | null =
        parseClosedLoopOverviewData(sent);

      expect(sent["advancedSettings"]).toMatchObject({
        activePolicyRuleCount: null,
        autoRemediationRuleCount: null,
        sandboxMode: null,
        sandboxRuntimeLabel: null,
      });
      expect(read?.advancedSettings).toMatchObject({
        activePolicyRuleCount: null,
        autoRemediationRuleCount: null,
        sandboxMode: null,
        sandboxRuntimeLabel: null,
      });
      expect(read?.degradedSources).toEqual([
        "auto-remediation-rules",
        "runners",
      ]);
    });

    test("admits authenticated project API keys", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(
          buildPrincipalProps({
            userId: undefined,
            userType: UserType.API,
          }),
        );

      jest
        .spyOn(ClosedLoopOverviewReader, "readSummary")
        .mockResolvedValue(sampleOverview());

      const next: Mock<(err?: unknown) => void> = jest.fn();
      await getSummaryHandler()(
        createReq(),
        {} as ExpressResponse,
        next as unknown as NextFunction,
      );

      expect(next).not.toHaveBeenCalled();
      expect(sendJsonMock).toHaveBeenCalled();
    });
  });

  describe("POST /closed-loop-overview/autonomy", () => {
    function getAutonomyHandler(): (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => void | Promise<void> {
      return mockRouter.match("POST", CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH)
        .handlerFunction;
    }

    test("rejects anonymous callers with NotAuthenticatedException", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue({
          tenantId: PROJECT_ID,
          userType: UserType.Public,
        });

      const next: Mock<(err?: unknown) => void> = jest.fn();
      await getAutonomyHandler()(
        createReq({
          taskType: CodeFixTaskType.ImproveLogging,
          targetLevel: AutonomyTrustLevel.AutoMergeCanary,
        }),
        {} as ExpressResponse,
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledWith(expect.any(NotAuthenticatedException));
    });

    test("rejects unauthorized updates propagated from ClosedLoopOverviewReader", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(
          buildPrincipalProps({ permissions: [Permission.ProjectMember] }),
        );
      jest
        .spyOn(ClosedLoopOverviewReader, "updateAutonomyPreference")
        .mockRejectedValue(
          new NotAuthorizedException(
            "Changing AI autonomy preferences requires Project Owner, Project Admin, or Edit Project permission.",
          ),
        );

      const next: Mock<(err?: unknown) => void> = jest.fn();
      await getAutonomyHandler()(
        createReq({
          taskType: CodeFixTaskType.ImproveLogging,
          targetLevel: AutonomyTrustLevel.Manual,
        }),
        {} as ExpressResponse,
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
      expect(sendJsonMock).not.toHaveBeenCalled();
    });

    test("updates autonomy preference within earned bounds and returns updated lane", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(buildPrincipalProps());

      const updateSpy: SpyInstance<
        typeof ClosedLoopOverviewReader.updateAutonomyPreference
      > = jest
        .spyOn(ClosedLoopOverviewReader, "updateAutonomyPreference")
        .mockResolvedValue(sampleAdjustmentResponse());

      const req: ExpressRequest = createReq({
        taskType: CodeFixTaskType.ImproveLogging,
        targetLevel: AutonomyTrustLevel.AutoMergeCanary,
      });
      const res: ExpressResponse = {} as ExpressResponse;
      const next: Mock<(err?: unknown) => void> = jest.fn();

      await getAutonomyHandler()(req, res, next as unknown as NextFunction);

      expect(next).not.toHaveBeenCalled();
      expect(updateSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          projectId: PROJECT_ID,
          request: {
            taskType: CodeFixTaskType.ImproveLogging,
            targetLevel: AutonomyTrustLevel.AutoMergeCanary,
          },
          props: expect.objectContaining({
            tenantId: PROJECT_ID,
            isMultiTenantRequest: false,
          }),
        }),
      );
      expect(sendJsonMock).toHaveBeenCalledWith(
        req,
        res,
        sampleAdjustmentResponse(),
      );
    });
  });
});
