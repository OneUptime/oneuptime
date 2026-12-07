import { mockRouter } from "./Helpers";
import AIAgentTaskPullRequestAPI from "../../../Server/API/AIAgentTaskPullRequestAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ExternalPullRequestWatch, {
  PullRequestProductionVerdictResult,
  WatchPullRequestResult,
} from "../../../Server/Utils/AI/CodeFix/ExternalPullRequestWatch";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import ServerProductRoutes from "../../../Server/Utils/ServerProducts/ServerProductRoutes";
import { ExternalPullRequestWatchMode } from "../../../Types/AI/FixProductionBaseline";
import FixProductionCheck from "../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../Types/AI/FixProductionStatus";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PullRequestState from "../../../Types/CodeRepository/PullRequestState";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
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
  "b1111111-1111-4111-8111-111111111111",
);
const USER_ID: ObjectID = new ObjectID("b2222222-2222-4222-8222-222222222222");
const REPO_ID: ObjectID = new ObjectID("b3333333-3333-4333-8333-333333333333");
const PR_ID: ObjectID = new ObjectID("b4444444-4444-4444-8444-444444444444");

const WATCH_URI: string = "/ai-agent-task-pull-request/watch-pull-request";
const VERDICT_URI: string =
  "/ai-agent-task-pull-request/get-production-verdict";

function makeReq(body: unknown): ExpressRequest {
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

function apiKeyProps(): DatabaseCommonInteractionProps {
  return {
    userType: UserType.API,
    tenantId: PROJECT_ID,
  };
}

function anonymousProps(): DatabaseCommonInteractionProps {
  return {
    userType: UserType.Public,
    tenantId: PROJECT_ID,
  };
}

describe("AIAgentTaskPullRequestAPI external PR watch & verdict routes", () => {
  let refuseSpy: SpyInstance<typeof ServerProductRoutes.refuseWhileOff>;
  let watchSpy: SpyInstance<typeof ExternalPullRequestWatch.watchPullRequest>;
  let verdictSpy: SpyInstance<
    typeof ExternalPullRequestWatch.getPullRequestVerdict
  >;

  const sampleWatchResult: WatchPullRequestResult = {
    pullRequestId: PR_ID.toString(),
    codeRepositoryId: REPO_ID.toString(),
    pullRequestNumber: 42,
    pullRequestUrl: "https://github.com/acme/checkout/pull/42",
    pullRequestState: PullRequestState.Open,
    status: "NotStarted",
    productionCheck: FixProductionCheck.Exception,
    watchMode: ExternalPullRequestWatchMode.TargetCheck,
    postVerdictComment: true,
    alreadyRegistered: false,
  };

  const sampleVerdictResult: PullRequestProductionVerdictResult = {
    pullRequestId: PR_ID.toString(),
    codeRepositoryId: REPO_ID.toString(),
    pullRequestNumber: 42,
    pullRequestUrl: "https://github.com/acme/checkout/pull/42",
    pullRequestState: PullRequestState.Merged,
    status: "Verified",
    productionStatus: FixProductionStatus.Verified,
    productionCheck: FixProductionCheck.Exception,
    watchMode: ExternalPullRequestWatchMode.TargetCheck,
    productionSummary: "No occurrences in 24 hours since version 1.2.3.",
    deployedAt: "2026-12-06T10:00:00.000Z",
    deployedVersion: "1.2.3",
    productionCheckedAt: "2026-12-07T10:00:00.000Z",
    isFinal: true,
  };

  beforeAll(() => {
    refuseSpy = jest.spyOn(ServerProductRoutes, "refuseWhileOff");
    new AIAgentTaskPullRequestAPI();
  });

  beforeEach(() => {
    (Response.sendJsonObjectResponse as jest.Mock).mockClear();
    watchSpy = jest
      .spyOn(ExternalPullRequestWatch, "watchPullRequest")
      .mockResolvedValue(sampleWatchResult);
    verdictSpy = jest
      .spyOn(ExternalPullRequestWatch, "getPullRequestVerdict")
      .mockResolvedValue(sampleVerdictResult);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers watch-pull-request and get-production-verdict behind UserMiddleware and ProductKey.Code guard", () => {
    const watchRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "POST",
      WATCH_URI,
    );
    const verdictRoute: ReturnType<typeof mockRouter.match> = mockRouter.match(
      "POST",
      VERDICT_URI,
    );

    expect(watchRoute.middlewares[0]).toBe(UserMiddleware.getUserMiddleware);
    expect(watchRoute.middlewares.length).toBeGreaterThanOrEqual(2);
    expect(verdictRoute.middlewares[0]).toBe(UserMiddleware.getUserMiddleware);
    expect(verdictRoute.middlewares.length).toBeGreaterThanOrEqual(2);
    expect(refuseSpy).toHaveBeenCalledWith(ProductKey.Code);
  });

  test.each([WATCH_URI, VERDICT_URI])(
    "%s rejects anonymous/expired session with 401 NotAuthenticatedException before calling service",
    async (uri: string) => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(anonymousProps());

      const next: Mock<NextFunction> = jest.fn<NextFunction>();
      await mockRouter.match("POST", uri).handlerFunction(
        makeReq({
          pullRequestUrl: "https://github.com/acme/checkout/pull/42",
        }),
        makeRes(),
        next as unknown as NextFunction,
      );

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(NotAuthenticatedException);
      expect(watchSpy).not.toHaveBeenCalled();
      expect(verdictSpy).not.toHaveBeenCalled();
    },
  );

  test.each([WATCH_URI, VERDICT_URI])(
    "%s rejects missing tenant scope with BadDataException",
    async (uri: string) => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue({
          userId: USER_ID,
          userType: UserType.User,
        });

      const next: Mock<NextFunction> = jest.fn<NextFunction>();
      await mockRouter
        .match("POST", uri)
        .handlerFunction(
          makeReq({ pullRequestId: PR_ID.toString() }),
          makeRes(),
          next as unknown as NextFunction,
        );

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(BadDataException);
      expect(watchSpy).not.toHaveBeenCalled();
      expect(verdictSpy).not.toHaveBeenCalled();
    },
  );

  test.each([WATCH_URI, VERDICT_URI])(
    "%s rejects non-object JSON body with BadDataException",
    async (uri: string) => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(userProps());

      const next: Mock<NextFunction> = jest.fn<NextFunction>();
      await mockRouter
        .match("POST", uri)
        .handlerFunction(
          makeReq(["not", "an", "object"]),
          makeRes(),
          next as unknown as NextFunction,
        );

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(BadDataException);
      expect(watchSpy).not.toHaveBeenCalled();
      expect(verdictSpy).not.toHaveBeenCalled();
    },
  );

  test("POST /watch-pull-request works for both logged-in users and project API keys", async () => {
    for (const props of [userProps(), apiKeyProps()]) {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValueOnce(props);

      const body: Record<string, unknown> = {
        pullRequestUrl: "https://github.com/acme/checkout/pull/42",
        exceptionFingerprint: "fp-1",
      };
      const req: ExpressRequest = makeReq(body);
      const res: ExpressResponse = makeRes();
      const next: Mock<NextFunction> = jest.fn<NextFunction>();

      await mockRouter
        .match("POST", WATCH_URI)
        .handlerFunction(req, res, next as unknown as NextFunction);

      expect(next).not.toHaveBeenCalled();
      expect(watchSpy).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        props,
        input: body,
      });
      expect(Response.sendJsonObjectResponse).toHaveBeenCalledWith(
        req,
        res,
        sampleWatchResult,
      );
    }
  });

  test("POST /get-production-verdict works for both logged-in users and project API keys", async () => {
    for (const props of [userProps(), apiKeyProps()]) {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValueOnce(props);

      const body: Record<string, unknown> = {
        pullRequestUrl: "https://github.com/acme/checkout/pull/42",
      };
      const req: ExpressRequest = makeReq(body);
      const res: ExpressResponse = makeRes();
      const next: Mock<NextFunction> = jest.fn<NextFunction>();

      await mockRouter
        .match("POST", VERDICT_URI)
        .handlerFunction(req, res, next as unknown as NextFunction);

      expect(next).not.toHaveBeenCalled();
      expect(verdictSpy).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        props,
        input: body,
      });
      expect(Response.sendJsonObjectResponse).toHaveBeenCalledWith(
        req,
        res,
        sampleVerdictResult,
      );
    }
  });
});
