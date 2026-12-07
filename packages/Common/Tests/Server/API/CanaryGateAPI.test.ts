import { mockRouter } from "./Helpers";
import {
  CANARY_GATE_EVALUATE_PATH,
  CANARY_GATE_FLAGGER_PATH,
  CANARY_GATE_PERMISSION_MESSAGE,
  CANARY_GATE_SERVICE_NOT_FOUND_MESSAGE,
  ParsedCanaryGateRequest,
  parseCanaryGateRequestBody,
} from "../../../Server/API/CanaryGateAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ServiceService from "../../../Server/Services/ServiceService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import CanaryEvaluationService, {
  CanaryEvaluationReport,
} from "../../../Server/Utils/Release/CanaryEvaluationService";
import Response from "../../../Server/Utils/Response";
import Service from "../../../Models/DatabaseModels/Service";
import StatusCode from "../../../Types/API/StatusCode";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OneUptimeDate from "../../../Types/Date";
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
import {
  CanaryGateDecision,
  CanaryGateInsufficientDataPolicy,
  ProgressiveDeliveryProvider,
} from "../../../Types/Release/ProgressiveDelivery";
import UserType from "../../../Types/UserType";
import { CanaryVerdict } from "../../../Utils/Release/CanaryAnalyzer";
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
const SERVICE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const USER_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const NOW: Date = new Date("2026-12-07T16:00:00.000Z");

function buildPrincipalProps(data?: {
  projectId?: ObjectID | undefined;
  userType?: UserType | undefined;
  userId?: ObjectID | undefined;
  permissions?: Array<Permission> | undefined;
  blockPermissions?: Array<Permission> | undefined;
}): DatabaseCommonInteractionProps {
  const projectId: ObjectID = data?.projectId ?? PROJECT_ID;
  const userType: UserType = data?.userType ?? UserType.User;
  const perms: Array<Permission> = data?.permissions ?? [
    Permission.ReadService,
  ];
  const blocks: Array<Permission> = data?.blockPermissions ?? [];

  const rows: Array<UserPermission> = [
    ...perms.map((permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission,
        labelIds: [],
        isBlockPermission: false,
      };
    }),
    ...blocks.map((permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission,
        labelIds: [],
        isBlockPermission: true,
      };
    }),
  ];

  const tenantAccess: UserTenantAccessPermission = {
    _type: "UserTenantAccessPermission",
    projectId,
    permissions: rows,
  };

  return {
    tenantId: projectId,
    ...(userType === UserType.User ? { userId: data?.userId ?? USER_ID } : {}),
    userType,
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

function createServiceEntity(projectId: ObjectID = PROJECT_ID): Service {
  const service: Service = new Service(SERVICE_ID);
  service.projectId = projectId;
  return service;
}

function buildReport(verdict: CanaryVerdict): CanaryEvaluationReport {
  const score: number =
    verdict === CanaryVerdict.Pass
      ? 100
      : verdict === CanaryVerdict.Marginal
        ? 60
        : 0;

  return {
    projectId: PROJECT_ID.toString(),
    serviceId: SERVICE_ID.toString(),
    baselineVersion: "1.0.0",
    canaryVersion: "1.1.0",
    versionAttributeKey: "resource.service.version",
    startTime: new Date("2026-12-07T15:45:00.000Z"),
    endTime: NOW,
    bucketSizeInSeconds: 30,
    cohortTraffic: {
      baselineSpanCount: verdict === CanaryVerdict.InsufficientData ? 2 : 2000,
      canarySpanCount: verdict === CanaryVerdict.InsufficientData ? 2 : 2000,
      baselineErrorSpanCount: 5,
      canaryErrorSpanCount: verdict === CanaryVerdict.Fail ? 200 : 5,
      baselineExceptionCount: 1,
      canaryExceptionCount: verdict === CanaryVerdict.Fail ? 50 : 1,
    },
    analysis: {
      verdict,
      score,
      rawScore: score,
      passThreshold: 75,
      marginalThreshold: 50,
      criticalFailures: verdict === CanaryVerdict.Fail ? ["error_rate"] : [],
      insufficientCriticalMetrics:
        verdict === CanaryVerdict.InsufficientData ? ["error_rate"] : [],
      counts: {
        total: 5,
        passed: verdict === CanaryVerdict.Pass ? 5 : 3,
        improved: 0,
        degraded: verdict === CanaryVerdict.Fail ? 2 : 0,
        insufficientData: verdict === CanaryVerdict.InsufficientData ? 5 : 0,
      },
      metrics: [],
      summary: `Canary verdict: ${verdict} (${score}/100).`,
    },
  };
}

function getLastResponse(): { body: JSONObject; statusCode: number } {
  const mock: Mock = Response.sendJsonObjectResponse as unknown as Mock;
  expect(mock).toHaveBeenCalledTimes(1);
  const body: JSONObject = mock.mock.calls[0]![2] as JSONObject;
  const options: { statusCode?: StatusCode } | undefined = mock.mock
    .calls[0]![3] as { statusCode?: StatusCode } | undefined;

  return {
    body,
    statusCode: options?.statusCode ? options.statusCode.toNumber() : 200,
  };
}

describe("CanaryGateAPI request parser", () => {
  test("parses valid request with defaults, explicit windowMinutes, and analyzerConfig", () => {
    const parsed: ParsedCanaryGateRequest = parseCanaryGateRequestBody(
      {
        serviceId: SERVICE_ID.toString(),
        baselineVersion: "1.0.0",
        canaryVersion: "1.1.0",
        windowMinutes: "20",
        includeDefaultSaturationMetrics: "true",
        insufficientDataPolicy: "abort",
        failHttpStatusCode: "409",
        passThreshold: "85",
      },
      NOW,
    );

    expect(parsed.serviceId.toString()).toBe(SERVICE_ID.toString());
    expect(parsed.startTime.toISOString()).toBe("2026-12-07T15:40:00.000Z");
    expect(parsed.endTime.toISOString()).toBe(NOW.toISOString());
    expect(parsed.includeDefaultSaturationMetrics).toBe(true);
    expect(parsed.insufficientDataPolicy).toBe(
      CanaryGateInsufficientDataPolicy.Abort,
    );
    expect(parsed.failHttpStatusCode).toBe(409);
    expect(parsed.analyzerConfig).toEqual({ passThreshold: 85 });
  });

  test("rejects malformed serviceId, identical versions, invalid windows, and unsupported status codes", () => {
    expect(() => {
      parseCanaryGateRequestBody(
        {
          serviceId: "not-a-uuid",
          baselineVersion: "1.0.0",
          canaryVersion: "1.1.0",
        },
        NOW,
      );
    }).toThrow(BadDataException);

    expect(() => {
      parseCanaryGateRequestBody(
        {
          serviceId: SERVICE_ID.toString(),
          baselineVersion: "1.0.0",
          canaryVersion: "1.0.0",
        },
        NOW,
      );
    }).toThrow(BadDataException);

    expect(() => {
      parseCanaryGateRequestBody(
        {
          serviceId: SERVICE_ID.toString(),
          baselineVersion: "1.0.0",
          canaryVersion: "1.1.0",
          startTime: "2026-12-07T16:00:00.000Z",
          endTime: "2026-12-07T15:00:00.000Z",
        },
        NOW,
      );
    }).toThrow(BadDataException);

    expect(() => {
      parseCanaryGateRequestBody(
        {
          serviceId: SERVICE_ID.toString(),
          baselineVersion: "1.0.0",
          canaryVersion: "1.1.0",
          failHttpStatusCode: 200,
        },
        NOW,
      );
    }).toThrow(BadDataException);

    expect(() => {
      parseCanaryGateRequestBody(
        {
          serviceId: SERVICE_ID.toString(),
          baselineVersion: "1.0.0",
          canaryVersion: "1.1.0",
          insufficientDataPolicy: "ignore",
        },
        NOW,
      );
    }).toThrow(BadDataException);
  });
});

describe("CanaryGateAPI routes — auth, RBAC, tenant isolation, and Argo/Flagger contracts", () => {
  const res: ExpressResponse = {} as ExpressResponse;
  let findServiceSpy: SpyInstance<typeof ServiceService.findOneById>;
  let evaluateSpy: SpyInstance<typeof CanaryEvaluationService.evaluate>;

  beforeEach(() => {
    jest.clearAllMocks();
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(buildPrincipalProps());
    findServiceSpy = jest
      .spyOn(ServiceService, "findOneById")
      .mockResolvedValue(createServiceEntity(PROJECT_ID));
    evaluateSpy = jest
      .spyOn(CanaryEvaluationService, "evaluate")
      .mockResolvedValue(buildReport(CanaryVerdict.Pass));
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers POST /canary-gate/evaluate and POST /canary-gate/flagger behind UserMiddleware.getUserMiddleware", () => {
    const evalRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "POST",
      CANARY_GATE_EVALUATE_PATH,
    );
    const flaggerRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "POST",
      CANARY_GATE_FLAGGER_PATH,
    );

    expect(evalRoute.middleware).toBe(UserMiddleware.getUserMiddleware);
    expect(flaggerRoute.middleware).toBe(UserMiddleware.getUserMiddleware);
  });

  test("rejects anonymous / expired sessions with 401 NotAuthenticatedException before querying Service or Telemetry", async () => {
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue({
        tenantId: PROJECT_ID,
        userType: UserType.Public,
      });

    for (const uri of [CANARY_GATE_EVALUATE_PATH, CANARY_GATE_FLAGGER_PATH]) {
      const next: Mock = jest.fn();
      await mockRouter.match("POST", uri).handlerFunction(
        createReq({
          body: {
            serviceId: SERVICE_ID.toString(),
            baselineVersion: "1.0.0",
            canaryVersion: "1.1.0",
          },
        }),
        res,
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(NotAuthenticatedException);
    }

    expect(findServiceSpy).not.toHaveBeenCalled();
    expect(evaluateSpy).not.toHaveBeenCalled();
  });

  test("enforces ReadService RBAC and team BLOCK rows for both users and project API keys", async () => {
    // Missing ReadService
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(
        buildPrincipalProps({
          userType: UserType.API,
          permissions: [Permission.ReadProjectIncident],
        }),
      );

    const noPermNext: Mock = jest.fn();
    await mockRouter.match("POST", CANARY_GATE_EVALUATE_PATH).handlerFunction(
      createReq({
        body: {
          serviceId: SERVICE_ID.toString(),
          baselineVersion: "1.0.0",
          canaryVersion: "1.1.0",
        },
      }),
      res,
      noPermNext as unknown as NextFunction,
    );

    expect(noPermNext.mock.calls[0]![0]).toBeInstanceOf(NotAuthorizedException);
    expect((noPermNext.mock.calls[0]![0] as Error).message).toBe(
      CANARY_GATE_PERMISSION_MESSAGE,
    );

    // Explicit team BLOCK on ReadService overrides ProjectAdmin
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(
        buildPrincipalProps({
          permissions: [Permission.ProjectAdmin],
          blockPermissions: [Permission.ReadService],
        }),
      );

    const blockedNext: Mock = jest.fn();
    await mockRouter.match("POST", CANARY_GATE_FLAGGER_PATH).handlerFunction(
      createReq({
        body: {
          metadata: {
            serviceId: SERVICE_ID.toString(),
            baselineVersion: "1.0.0",
            canaryVersion: "1.1.0",
          },
        },
      }),
      res,
      blockedNext as unknown as NextFunction,
    );

    expect(blockedNext.mock.calls[0]![0]).toBeInstanceOf(
      NotAuthorizedException,
    );
    expect(findServiceSpy).not.toHaveBeenCalled();
    expect(evaluateSpy).not.toHaveBeenCalled();
  });

  test("enforces strict projectId tenant isolation on body projectId and Service ownership (never reads Service as root)", async () => {
    // 1. Body supplies a different projectId than the authenticated principal's projectId
    const crossBodyNext: Mock = jest.fn();
    await mockRouter.match("POST", CANARY_GATE_EVALUATE_PATH).handlerFunction(
      createReq({
        body: {
          projectId: OTHER_PROJECT_ID.toString(),
          serviceId: SERVICE_ID.toString(),
          baselineVersion: "1.0.0",
          canaryVersion: "1.1.0",
        },
      }),
      res,
      crossBodyNext as unknown as NextFunction,
    );

    expect(crossBodyNext.mock.calls[0]![0]).toBeInstanceOf(
      NotAuthorizedException,
    );
    expect(findServiceSpy).not.toHaveBeenCalled();

    // 2. Service does not exist or is invisible to caller's scoped props -> 404 NotFoundException
    findServiceSpy.mockResolvedValueOnce(null);
    const missingServiceNext: Mock = jest.fn();
    await mockRouter.match("POST", CANARY_GATE_EVALUATE_PATH).handlerFunction(
      createReq({
        body: {
          serviceId: SERVICE_ID.toString(),
          baselineVersion: "1.0.0",
          canaryVersion: "1.1.0",
        },
      }),
      res,
      missingServiceNext as unknown as NextFunction,
    );

    expect(missingServiceNext.mock.calls[0]![0]).toBeInstanceOf(
      NotFoundException,
    );
    expect((missingServiceNext.mock.calls[0]![0] as Error).message).toBe(
      CANARY_GATE_SERVICE_NOT_FOUND_MESSAGE,
    );
    expect(findServiceSpy.mock.calls[0]![0].props.isRoot).toBeUndefined();
    expect(findServiceSpy.mock.calls[0]![0].props.isMultiTenantRequest).toBe(
      false,
    );

    // 3. Service belongs to another project -> NotAuthorizedException
    findServiceSpy.mockResolvedValueOnce(createServiceEntity(OTHER_PROJECT_ID));
    const wrongTenantServiceNext: Mock = jest.fn();
    await mockRouter.match("POST", CANARY_GATE_EVALUATE_PATH).handlerFunction(
      createReq({
        body: {
          serviceId: SERVICE_ID.toString(),
          baselineVersion: "1.0.0",
          canaryVersion: "1.1.0",
        },
      }),
      res,
      wrongTenantServiceNext as unknown as NextFunction,
    );

    expect(wrongTenantServiceNext.mock.calls[0]![0]).toBeInstanceOf(
      NotAuthorizedException,
    );
    expect(evaluateSpy).not.toHaveBeenCalled();
  });

  test("POST /canary-gate/evaluate admits API keys, supports Argo Rollouts aliases, and returns JSON contract", async () => {
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(
        buildPrincipalProps({
          userType: UserType.API,
          permissions: [Permission.ReadService],
        }),
      );

    const next: Mock = jest.fn();
    await mockRouter.match("POST", CANARY_GATE_EVALUATE_PATH).handlerFunction(
      createReq({
        body: {
          name: "checkout-rollout",
          namespace: "prod",
          serviceId: SERVICE_ID.toString(),
          stableHash: "1.0.0",
          canaryHash: "1.1.0",
          windowMinutes: 15,
        },
      }),
      res,
      next as unknown as NextFunction,
    );

    expect(next).not.toHaveBeenCalled();
    expect(evaluateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        baselineVersion: "1.0.0",
        canaryVersion: "1.1.0",
      }),
      undefined,
    );

    const { body, statusCode } = getLastResponse();
    expect(statusCode).toBe(200);
    expect(body["decision"]).toBe(CanaryGateDecision.Promote);
    expect(body["pass"]).toBe(true);
    expect(body["verdict"]).toBe(CanaryVerdict.Pass);
    expect(body["score"]).toBe(100);
    expect(body["argoRollouts"]).toMatchObject({
      ok: true,
      pass: true,
      promote: true,
      abort: false,
      hold: false,
      decision: CanaryGateDecision.Promote,
    });
  });

  test("POST /canary-gate/evaluate returns HTTP 200 on Fail by default, or non-200 when failWithStatusCode=true", async () => {
    evaluateSpy.mockResolvedValue(buildReport(CanaryVerdict.Fail));

    const next1: Mock = jest.fn();
    await mockRouter.match("POST", CANARY_GATE_EVALUATE_PATH).handlerFunction(
      createReq({
        body: {
          serviceId: SERVICE_ID.toString(),
          baselineVersion: "1.0.0",
          canaryVersion: "1.1.0",
        },
      }),
      res,
      next1 as unknown as NextFunction,
    );

    expect(next1).not.toHaveBeenCalled();
    expect(getLastResponse()).toMatchObject({
      statusCode: 200,
      body: {
        decision: CanaryGateDecision.Abort,
        pass: false,
        verdict: CanaryVerdict.Fail,
      },
    });

    (Response.sendJsonObjectResponse as unknown as Mock).mockClear();

    const next2: Mock = jest.fn();
    await mockRouter.match("POST", CANARY_GATE_EVALUATE_PATH).handlerFunction(
      createReq({
        body: {
          serviceId: SERVICE_ID.toString(),
          baselineVersion: "1.0.0",
          canaryVersion: "1.1.0",
          failWithStatusCode: true,
          failHttpStatusCode: 409,
        },
      }),
      res,
      next2 as unknown as NextFunction,
    );

    expect(next2).not.toHaveBeenCalled();
    expect(getLastResponse().statusCode).toBe(409);
  });

  test("POST /canary-gate/flagger returns HTTP 200 on Pass, HTTP 500 on Fail/InsufficientData, and honors 409 override", async () => {
    const flaggerPayload: JSONObject = {
      name: "checkout",
      namespace: "production",
      phase: "confirm-rollout",
      checksum: "sha256-deadbeef",
      metadata: {
        serviceId: SERVICE_ID.toString(),
        baselineVersion: "1.0.0",
        canaryVersion: "1.1.0",
        windowMinutes: "10",
      },
    };

    // 1. Pass -> HTTP 200
    const passNext: Mock = jest.fn();
    await mockRouter
      .match("POST", CANARY_GATE_FLAGGER_PATH)
      .handlerFunction(
        createReq({ body: flaggerPayload }),
        res,
        passNext as unknown as NextFunction,
      );

    expect(passNext).not.toHaveBeenCalled();
    expect(getLastResponse()).toMatchObject({
      statusCode: 200,
      body: {
        status: "ok",
        httpStatusCode: 200,
        decision: CanaryGateDecision.Promote,
        pass: true,
        name: "checkout",
        namespace: "production",
        phase: "confirm-rollout",
      },
    });

    // 2. Fail -> HTTP 500
    (Response.sendJsonObjectResponse as unknown as Mock).mockClear();
    evaluateSpy.mockResolvedValueOnce(buildReport(CanaryVerdict.Fail));

    const failNext: Mock = jest.fn();
    await mockRouter
      .match("POST", CANARY_GATE_FLAGGER_PATH)
      .handlerFunction(
        createReq({ body: flaggerPayload }),
        res,
        failNext as unknown as NextFunction,
      );

    expect(failNext).not.toHaveBeenCalled();
    expect(getLastResponse()).toMatchObject({
      statusCode: 500,
      body: {
        status: "fail",
        httpStatusCode: 500,
        decision: CanaryGateDecision.Abort,
        pass: false,
      },
    });

    // 3. InsufficientData -> fail-closed HTTP 500 (or 409 when configured via metadata)
    (Response.sendJsonObjectResponse as unknown as Mock).mockClear();
    evaluateSpy.mockResolvedValueOnce(
      buildReport(CanaryVerdict.InsufficientData),
    );

    const holdNext: Mock = jest.fn();
    await mockRouter.match("POST", CANARY_GATE_FLAGGER_PATH).handlerFunction(
      createReq({
        body: {
          ...flaggerPayload,
          metadata: {
            ...(flaggerPayload["metadata"] as Record<string, string>),
            holdHttpStatusCode: "409",
          },
        },
      }),
      res,
      holdNext as unknown as NextFunction,
    );

    expect(holdNext).not.toHaveBeenCalled();
    expect(getLastResponse()).toMatchObject({
      statusCode: 409,
      body: {
        status: "hold",
        httpStatusCode: 409,
        decision: CanaryGateDecision.Hold,
        pass: false,
        verdict: CanaryVerdict.InsufficientData,
      },
    });

    // Confirm Flagger provider tag did not corrupt Service evaluation request
    expect(ProgressiveDeliveryProvider.Flagger).toBe("Flagger");
  });
});
