import { mockRouter } from "./Helpers";
import AIAgentTaskPullRequestAPI from "../../../Server/API/AIAgentTaskPullRequestAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import FixRegressionFollowUp from "../../../Server/Utils/AI/CodeFix/FixRegressionFollowUp";
import GitRevertPullRequest from "../../../Server/Utils/AI/CodeFix/GitRevertPullRequest";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import ServerProductRoutes from "../../../Server/Utils/ServerProducts/ServerProductRoutes";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import UserType from "../../../Types/UserType";
import {
  afterEach,
  beforeAll,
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
    sendErrorResponse: jest.fn(),
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const USER_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const PR_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const RUN_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");

const REVERT_URI: string = "/ai-agent-task-pull-request/revert-pull-request";
const RETRY_URI: string = "/ai-agent-task-pull-request/retry-regressed-fix";

function makeReq(body: Record<string, unknown>): ExpressRequest {
  return {
    body,
    params: {},
    query: {},
    headers: { tenantid: PROJECT_ID.toString() },
  } as unknown as ExpressRequest;
}

function makeRes(): ExpressResponse {
  return {} as unknown as ExpressResponse;
}

function userProps(): DatabaseCommonInteractionProps {
  return {
    userId: USER_ID,
    userType: UserType.User,
    tenantId: PROJECT_ID,
  };
}

function expiredSessionProps(): DatabaseCommonInteractionProps {
  return {
    userType: UserType.Public,
    tenantId: PROJECT_ID,
  };
}

function apiKeyProps(): DatabaseCommonInteractionProps {
  return {
    userType: UserType.API,
    tenantId: PROJECT_ID,
  };
}

describe("AIAgentTaskPullRequestAPI regressed-fix action routes", () => {
  let refuseSpy: SpyInstance<typeof ServerProductRoutes.refuseWhileOff>;
  let createRevertSpy: SpyInstance<
    typeof GitRevertPullRequest.createRevertPullRequest
  >;
  let triggerManualRound2Spy: SpyInstance<
    typeof FixRegressionFollowUp.triggerManualRound2Fix
  >;

  beforeAll(() => {
    refuseSpy = jest.spyOn(ServerProductRoutes, "refuseWhileOff");
    new AIAgentTaskPullRequestAPI();
  });

  beforeEach(() => {
    (Response.sendJsonObjectResponse as jest.Mock).mockClear();
    createRevertSpy = jest
      .spyOn(GitRevertPullRequest, "createRevertPullRequest")
      .mockResolvedValue({
        mode: "Opened",
        alreadyExisted: false,
        branchName: "oneuptime-revert-pr-42-1a2b3c4",
        pullRequestUrl: "https://github.com/acme/app/pull/99",
        pullRequestNumber: 99,
        commitSha: "9f8e7d6c5b4a3f2e1d0c9b8a7f6e5d4c3b2a1f0e",
      });
    triggerManualRound2Spy = jest
      .spyOn(FixRegressionFollowUp, "triggerManualRound2Fix")
      .mockResolvedValue({
        aiRunId: RUN_ID,
        alreadyExisted: false,
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers both routes behind UserMiddleware and ProductKey.Code guard", () => {
    const revertRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "POST",
      REVERT_URI,
    );
    const retryRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "POST",
      RETRY_URI,
    );

    expect(revertRoute.middlewares[0]).toBe(UserMiddleware.getUserMiddleware);
    expect(revertRoute.middlewares.length).toBeGreaterThanOrEqual(2);
    expect(retryRoute.middlewares[0]).toBe(UserMiddleware.getUserMiddleware);
    expect(retryRoute.middlewares.length).toBeGreaterThanOrEqual(2);
    expect(refuseSpy).toHaveBeenCalledWith(ProductKey.Code);
  });

  test.each([REVERT_URI, RETRY_URI])(
    "%s returns 401 NotAuthenticatedException on expired browser session before calling service",
    async (uri: string) => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(expiredSessionProps());

      const next: Mock<NextFunction> = jest.fn<NextFunction>();
      const route: ReturnType<typeof mockRouter.match> = mockRouter.match(
        "POST",
        uri,
      );

      await route.handlerFunction(
        makeReq({ pullRequestId: PR_ID.toString() }),
        makeRes(),
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(NotAuthenticatedException);
      expect(createRevertSpy).not.toHaveBeenCalled();
      expect(triggerManualRound2Spy).not.toHaveBeenCalled();
    },
  );

  test.each([REVERT_URI, RETRY_URI])(
    "%s returns 422 NotAuthorizedException for a project API key before calling service",
    async (uri: string) => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(apiKeyProps());

      const next: Mock<NextFunction> = jest.fn<NextFunction>();
      const route: ReturnType<typeof mockRouter.match> = mockRouter.match(
        "POST",
        uri,
      );

      await route.handlerFunction(
        makeReq({ pullRequestId: PR_ID.toString() }),
        makeRes(),
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(NotAuthorizedException);
      expect(createRevertSpy).not.toHaveBeenCalled();
      expect(triggerManualRound2Spy).not.toHaveBeenCalled();
    },
  );

  test.each([REVERT_URI, RETRY_URI])(
    "%s rejects missing or malformed pullRequestId with BadDataException",
    async (uri: string) => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(userProps());

      const next: Mock<NextFunction> = jest.fn<NextFunction>();
      const route: ReturnType<typeof mockRouter.match> = mockRouter.match(
        "POST",
        uri,
      );

      await route.handlerFunction(
        makeReq({ pullRequestId: "not-a-uuid" }),
        makeRes(),
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(BadDataException);
      expect(createRevertSpy).not.toHaveBeenCalled();
      expect(triggerManualRound2Spy).not.toHaveBeenCalled();
    },
  );

  test("POST /revert-pull-request returns direct Opened revert PR metadata", async () => {
    const props: DatabaseCommonInteractionProps = userProps();
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(props);

    const req: ExpressRequest = makeReq({ pullRequestId: PR_ID.toString() });
    const res: ExpressResponse = makeRes();
    const next: Mock<NextFunction> = jest.fn<NextFunction>();

    await mockRouter
      .match("POST", REVERT_URI)
      .handlerFunction(req, res, next as unknown as NextFunction);

    expect(next).not.toHaveBeenCalled();
    expect(createRevertSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      pullRequestId: PR_ID,
      userId: USER_ID,
      props,
    });
    expect(Response.sendJsonObjectResponse).toHaveBeenCalledWith(req, res, {
      mode: "Opened",
      alreadyExisted: false,
      pullRequestUrl: "https://github.com/acme/app/pull/99",
      pullRequestNumber: 99,
      branchName: "oneuptime-revert-pr-42-1a2b3c4",
      commitSha: "9f8e7d6c5b4a3f2e1d0c9b8a7f6e5d4c3b2a1f0e",
    });
  });

  test("POST /revert-pull-request returns Queued runId when Runner fallback is used", async () => {
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(userProps());
    createRevertSpy.mockResolvedValueOnce({
      mode: "Queued",
      alreadyExisted: true,
      branchName: "oneuptime-revert-pr-42-1a2b3c4",
      aiRunId: RUN_ID,
    });

    const req: ExpressRequest = makeReq({ pullRequestId: PR_ID.toString() });
    const res: ExpressResponse = makeRes();
    const next: Mock<NextFunction> = jest.fn<NextFunction>();

    await mockRouter
      .match("POST", REVERT_URI)
      .handlerFunction(req, res, next as unknown as NextFunction);

    expect(next).not.toHaveBeenCalled();
    expect(Response.sendJsonObjectResponse).toHaveBeenCalledWith(req, res, {
      mode: "Queued",
      alreadyExisted: true,
      branchName: "oneuptime-revert-pr-42-1a2b3c4",
      runId: RUN_ID.toString(),
    });
  });

  test("POST /retry-regressed-fix queues Round-2 code fix and returns runId", async () => {
    const props: DatabaseCommonInteractionProps = userProps();
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(props);

    const req: ExpressRequest = makeReq({ pullRequestId: PR_ID.toString() });
    const res: ExpressResponse = makeRes();
    const next: Mock<NextFunction> = jest.fn<NextFunction>();

    await mockRouter
      .match("POST", RETRY_URI)
      .handlerFunction(req, res, next as unknown as NextFunction);

    expect(next).not.toHaveBeenCalled();
    expect(triggerManualRound2Spy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      pullRequestId: PR_ID,
      userId: USER_ID,
      props,
    });
    expect(Response.sendJsonObjectResponse).toHaveBeenCalledWith(req, res, {
      runId: RUN_ID.toString(),
      alreadyExisted: false,
    });
  });
});
