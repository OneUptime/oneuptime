import CodeHostWebhookAPI from "../../../Server/API/CodeHostWebhookAPI";
import CodeHostWebhookHandler from "../../../Server/Utils/CodeRepository/CodeHost/CodeHostWebhookHandler";
import ForgejoWebhookParser from "../../../Server/Utils/CodeRepository/CodeHost/ForgejoWebhookParser";
import CodeRepositoryService from "../../../Server/Services/CodeRepositoryService";
import Response from "../../../Server/Utils/Response";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import { mockRouter } from "./Helpers";
import CodeRepository from "../../../Models/DatabaseModels/CodeRepository";
import URL from "../../../Types/API/URL";
import CodeRepositoryType from "../../../Types/CodeRepository/CodeRepositoryType";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendJsonObjectResponse: jest.fn().mockImplementation((...args: []) => {
      return args;
    }),
    sendEmptySuccessResponse: jest.fn(),
    sendEntityResponse: jest.fn().mockImplementation((...args: []) => {
      return args;
    }),
    sendErrorResponse: jest.fn().mockImplementation((...args: []) => {
      return args;
    }),
    redirect: jest.fn().mockImplementation((...args: []) => {
      return args;
    }),
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const REPO_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const SECRET: string = "code-host-webhook-secret-xyz";

function makeRepo(
  provider: CodeRepositoryType.GitLab | CodeRepositoryType.Forgejo,
): CodeRepository {
  const repo: CodeRepository = new CodeRepository();
  repo.id = REPO_ID;
  repo.projectId = PROJECT_ID;
  repo.repositoryHostedAt = provider;
  repo.organizationName = "acme";
  repo.repositoryName = "api";
  repo.repositoryUrl = URL.fromString(
    provider === CodeRepositoryType.GitLab
      ? "https://gitlab.example.com/acme/api"
      : "https://codeberg.org/acme/api",
  );
  if (provider === CodeRepositoryType.GitLab) {
    repo.gitLabProjectId = "42";
  }
  repo.secretToken = SECRET;
  return repo;
}

function errorMessage(): string | undefined {
  const sendErrorResponse: jest.Mock =
    Response.sendErrorResponse as unknown as jest.Mock;

  if (sendErrorResponse.mock.calls.length === 0) {
    return undefined;
  }

  return (sendErrorResponse.mock.calls[0]![2] as Error).message;
}

function successBody(): JSONObject | undefined {
  const sendJsonObjectResponse: jest.Mock =
    Response.sendJsonObjectResponse as unknown as jest.Mock;

  if (sendJsonObjectResponse.mock.calls.length === 0) {
    return undefined;
  }

  return sendJsonObjectResponse.mock.calls[0]![2] as JSONObject;
}

async function callRoute(data: {
  route: string;
  params?: Record<string, string>;
  rawBody: string | undefined;
  parsedBody: JSONObject;
  headers?: Record<string, string>;
}): Promise<void> {
  const req: ExpressRequest = {
    params: data.params || {},
    query: {},
    body: data.parsedBody,
    rawBody: data.rawBody,
    headers: data.headers || {},
  } as unknown as ExpressRequest;

  const res: ExpressResponse = {
    send: jest.fn(),
    json: jest.fn(),
    status: jest.fn().mockReturnThis(),
    redirect: jest.fn(),
  } as unknown as ExpressResponse;

  const next: jest.Mock = jest.fn();

  await mockRouter
    .match("POST", data.route)
    .handlerFunction(req, res, next as unknown as NextFunction);
}

describe("CodeHostWebhookAPI routes", () => {
  beforeAll(() => {
    mockRouter.routes.length = 0;
    new CodeHostWebhookAPI().getRouter();
  });

  beforeEach(() => {
    jest.clearAllMocks();
    jest
      .spyOn(CodeHostWebhookHandler, "handleRawWebhook")
      .mockResolvedValue({ handled: true, outcome: "stubbed" });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers all six GitLab, Forgejo, and Gitea webhook routes", () => {
    const routes: Array<string> = mockRouter.routes.map(
      (r: { uri: string }) => {
        return r.uri;
      },
    );

    expect(routes).toEqual(
      expect.arrayContaining([
        "/gitlab/webhook",
        "/gitlab/webhook/:codeRepositoryId",
        "/forgejo/webhook",
        "/forgejo/webhook/:codeRepositoryId",
        "/gitea/webhook",
        "/gitea/webhook/:codeRepositoryId",
      ]),
    );
  });

  test("GitLab routes verify X-Gitlab-Token and reject missing or wrong tokens", async () => {
    const repo: CodeRepository = makeRepo(CodeRepositoryType.GitLab);
    jest.spyOn(CodeRepositoryService, "findOneBy").mockResolvedValue(repo);
    jest.spyOn(CodeRepositoryService, "findBy").mockResolvedValue([repo]);

    const body: JSONObject = {
      object_kind: "note",
      project: { id: 42, path_with_namespace: "acme/api" },
    };

    // Missing token -> rejected before dispatch.
    await callRoute({
      route: "/gitlab/webhook",
      rawBody: JSON.stringify(body),
      parsedBody: body,
      headers: { "x-gitlab-event": "Note Hook" },
    });
    expect(errorMessage()).toBe("Missing webhook token.");
    expect(CodeHostWebhookHandler.handleRawWebhook).not.toHaveBeenCalled();

    jest.clearAllMocks();
    jest
      .spyOn(CodeHostWebhookHandler, "handleRawWebhook")
      .mockResolvedValue({ handled: true, outcome: "stubbed" });

    // Wrong token -> rejected.
    await callRoute({
      route: "/gitlab/webhook/:codeRepositoryId",
      params: { codeRepositoryId: REPO_ID.toString() },
      rawBody: JSON.stringify(body),
      parsedBody: body,
      headers: {
        "x-gitlab-event": "Note Hook",
        "x-gitlab-token": "wrong-token",
      },
    });
    expect(errorMessage()).toBe("Invalid webhook token.");
    expect(CodeHostWebhookHandler.handleRawWebhook).not.toHaveBeenCalled();

    jest.clearAllMocks();
    jest
      .spyOn(CodeHostWebhookHandler, "handleRawWebhook")
      .mockResolvedValue({ handled: true, outcome: "queued" });

    // Valid token -> dispatched.
    await callRoute({
      route: "/gitlab/webhook/:codeRepositoryId",
      params: { codeRepositoryId: REPO_ID.toString() },
      rawBody: JSON.stringify(body),
      parsedBody: body,
      headers: {
        "x-gitlab-event": "Note Hook",
        "x-gitlab-token": SECRET,
      },
    });
    expect(errorMessage()).toBeUndefined();
    expect(successBody()).toEqual({
      success: true,
      message: "Webhook received",
      handled: true,
      outcome: "queued",
    });
    expect(CodeHostWebhookHandler.handleRawWebhook).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: CodeRepositoryType.GitLab,
        hostLabel: "GitLab",
        codeRepository: repo,
      }),
    );
  });

  test("Forgejo and Gitea routes verify rawBody HMAC-SHA256 including non-JSON.stringify fixed-point payloads", async () => {
    const repo: CodeRepository = makeRepo(CodeRepositoryType.Forgejo);
    jest.spyOn(CodeRepositoryService, "findOneBy").mockResolvedValue(repo);
    jest.spyOn(CodeRepositoryService, "findBy").mockResolvedValue([repo]);

    const rawBody: string =
      '{"action": "created", "repository":{"full_name":"acme/api"}, "issue":{"title":"caf\\u00e9"}}';
    const parsedBody: JSONObject = JSON.parse(rawBody) as JSONObject;
    expect(JSON.stringify(parsedBody)).not.toBe(rawBody);

    const sigHex: string = ForgejoWebhookParser.computeSignatureHex(
      rawBody,
      SECRET,
    );

    // Valid X-Forgejo-Signature over exact raw bytes.
    await callRoute({
      route: "/forgejo/webhook",
      rawBody,
      parsedBody,
      headers: {
        "x-forgejo-event": "issue_comment",
        "x-forgejo-signature": sigHex,
      },
    });
    expect(errorMessage()).toBeUndefined();
    expect(successBody()?.["success"]).toBe(true);

    jest.clearAllMocks();
    jest
      .spyOn(CodeHostWebhookHandler, "handleRawWebhook")
      .mockResolvedValue({ handled: true, outcome: "stubbed" });

    // Valid X-Gitea-Signature on /gitea/webhook/:codeRepositoryId.
    await callRoute({
      route: "/gitea/webhook/:codeRepositoryId",
      params: { codeRepositoryId: REPO_ID.toString() },
      rawBody,
      parsedBody,
      headers: {
        "x-gitea-event": "pull_request",
        "x-gitea-signature": sigHex,
      },
    });
    expect(errorMessage()).toBeUndefined();
    expect(CodeHostWebhookHandler.handleRawWebhook).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: CodeRepositoryType.Forgejo,
        hostLabel: "Gitea",
      }),
    );

    jest.clearAllMocks();
    jest
      .spyOn(CodeHostWebhookHandler, "handleRawWebhook")
      .mockResolvedValue({ handled: true, outcome: "stubbed" });

    // Missing rawBody fails closed.
    await callRoute({
      route: "/forgejo/webhook",
      rawBody: undefined,
      parsedBody,
      headers: {
        "x-forgejo-event": "issue_comment",
        "x-forgejo-signature": sigHex,
      },
    });
    expect(errorMessage()).toBe("Could not verify webhook signature.");
    expect(CodeHostWebhookHandler.handleRawWebhook).not.toHaveBeenCalled();

    jest.clearAllMocks();
    jest
      .spyOn(CodeHostWebhookHandler, "handleRawWebhook")
      .mockResolvedValue({ handled: true, outcome: "stubbed" });

    // Missing signature header fails closed.
    await callRoute({
      route: "/gitea/webhook",
      rawBody,
      parsedBody,
      headers: { "x-gitea-event": "issue_comment" },
    });
    expect(errorMessage()).toBe("Missing webhook signature.");
    expect(CodeHostWebhookHandler.handleRawWebhook).not.toHaveBeenCalled();
  });

  test("answers with an error response rather than throwing when handler rejects", async () => {
    const repo: CodeRepository = makeRepo(CodeRepositoryType.GitLab);
    jest.spyOn(CodeRepositoryService, "findBy").mockResolvedValue([repo]);
    (
      CodeHostWebhookHandler.handleRawWebhook as unknown as jest.Mock
    ).mockRejectedValue(new Error("Unexpected handler failure."));

    const body: JSONObject = {
      object_kind: "note",
      project: { id: 42, path_with_namespace: "acme/api" },
    };

    await callRoute({
      route: "/gitlab/webhook",
      rawBody: JSON.stringify(body),
      parsedBody: body,
      headers: {
        "x-gitlab-event": "Note Hook",
        "x-gitlab-token": SECRET,
      },
    });

    expect(errorMessage()).toBe("Unexpected handler failure.");
  });
});
