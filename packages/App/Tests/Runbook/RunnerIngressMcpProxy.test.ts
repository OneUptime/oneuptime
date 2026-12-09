import ExternalMcpServer from "Common/Models/DatabaseModels/ExternalMcpServer";
import Runner from "Common/Models/DatabaseModels/Runner";
import RunnerJob from "Common/Models/DatabaseModels/RunnerJob";
import ExternalMcpServerService from "Common/Server/Services/ExternalMcpServerService";
import RunnerJobService from "Common/Server/Services/RunnerJobService";
import AiCommandKillSwitch, {
  AI_COMMANDS_OFF_CLAIM_MESSAGE,
} from "Common/Server/Utils/AI/AiCommandKillSwitch";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import ExternalMcpServerAuthType from "Common/Types/AI/ExternalMcpServer/ExternalMcpServerAuthType";
import {
  MCP_PROXY_CREDENTIAL_TYPE,
  MCP_PROXY_PROTOCOL_VERSION,
  MCP_RUNNER_PROXY_METADATA_KEY,
  McpProxyOperation,
  McpProxyRequest,
  McpProxyTransportMode,
} from "Common/Types/AI/ExternalMcpServer/McpRunnerProxy";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import { RUNNER_FEATURE_MCP_PROXY } from "Common/Types/Runbook/RunnerFeatures";
import RunnerJobOrigin from "Common/Types/Runbook/RunnerJobOrigin";
import { GLOBAL_RUNNER_STEP_TYPES } from "Common/Types/Runner/GlobalRunnerWork";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import RunnerIngressAPI from "../../FeatureSet/Runbook/API/RunnerIngress";
import RunnerAuthorization from "../../FeatureSet/Runbook/Middleware/RunnerAuthorization";
import { RunnerExpressRequest } from "../../FeatureSet/Runbook/Types/Request";

type RouterFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

type MockRoute = {
  method: string;
  uri: string;
  handlerFunction: RouterFunction;
};

function buildSyntheticSecret(prefix: string, suffix: string): string {
  return [prefix, "synthetic", "ingress", "secret", suffix].join("_");
}

const CLAIM_ROUTE: string = "/claim-next-job";
const SUBMIT_ROUTE: string = "/job/:jobId/result";

describe("RunnerIngressAPI McpProxy claim & credential delivery", () => {
  const routes: Array<MockRoute> = [];

  let projectId: ObjectID;
  let runnerId: ObjectID;
  let serverId: ObjectID;
  let jobId: ObjectID;

  let sendJsonSpy: jest.SpyInstance;
  let claimNextJobSpy: jest.SpyInstance;
  let claimNextGlobalJobSpy: jest.SpyInstance;
  let submitResultSpy: jest.SpyInstance;
  let aiOffSpy: jest.SpyInstance;
  let findServerSpy: jest.SpyInstance;

  function registerRoute(
    method: string,
  ): (
    uri: string,
    middleware: RouterFunction,
    handlerFunction?: RouterFunction,
  ) => void {
    return (
      uri: string,
      middleware: RouterFunction,
      handlerFunction?: RouterFunction,
    ): void => {
      routes.push({
        method: method.toUpperCase(),
        uri,
        handlerFunction: handlerFunction || middleware,
      });
    };
  }

  function matchRoute(method: string, uri: string): MockRoute {
    const found: MockRoute | undefined = routes.find((r: MockRoute) => {
      return r.method === method.toUpperCase() && r.uri === uri;
    });

    if (!found) {
      throw new Error(`Route ${method} ${uri} not found`);
    }

    return found;
  }

  async function invokePost(data: {
    uri: string;
    agent: Runner;
    body?: JSONObject | undefined;
    params?: Dictionary<string> | undefined;
    headers?: Record<string, string> | undefined;
  }): Promise<{ thrown: unknown; nextCount: number }> {
    const req: RunnerExpressRequest = {
      params: data.params || ({} as Dictionary<string>),
      query: {},
      body: data.body || {},
      headers: data.headers || {},
      runner: data.agent,
    } as unknown as RunnerExpressRequest;

    const res: ExpressResponse = {
      send: jest.fn(),
      json: jest.fn(),
      status: jest.fn().mockReturnThis(),
    } as unknown as ExpressResponse;

    const next: jest.Mock = jest.fn();

    await matchRoute("POST", data.uri).handlerFunction(
      req,
      res,
      next as unknown as NextFunction,
    );

    return {
      thrown: next.mock.calls[0]?.[0],
      nextCount: next.mock.calls.length,
    };
  }

  function lastJsonResponse(): JSONObject {
    expect(sendJsonSpy).toHaveBeenCalled();
    return sendJsonSpy.mock.calls[
      sendJsonSpy.mock.calls.length - 1
    ]![2] as JSONObject;
  }

  function makeProjectRunner(overrides: Partial<Runner> = {}): Runner {
    return {
      id: runnerId,
      projectId,
      name: "vpc-runner-1",
      isGlobalRunner: false,
      canRunRunbooks: true,
      canRunAiCommands: false,
      ...overrides,
    } as unknown as Runner;
  }

  function makeMcpProxyJob(
    requestOverrides: Partial<McpProxyRequest> = {},
  ): RunnerJob {
    const payload: McpProxyRequest = {
      version: MCP_PROXY_PROTOCOL_VERSION,
      requestId: "req-ingress-1",
      serverId: serverId.toString(),
      operation: McpProxyOperation.CallTool,
      transportMode: McpProxyTransportMode.PrivateHttp,
      http: {
        url: "http://mcp.vpc.internal:8080/mcp",
        allowPrivateNetwork: true,
      },
      params: { name: "get_service", arguments: { name: "billing" } },
      timeoutMs: 15_000,
      maxResponseBytes: 512 * 1024,
      ...requestOverrides,
    };

    const job: RunnerJob = new RunnerJob();
    job.id = jobId;
    job.projectId = projectId;
    job.origin = RunnerJobOrigin.Runbook;
    job.stepId = `mcp-proxy-${payload.requestId}`;
    job.stepType = RunbookStepType.McpProxy;
    job.script = "";
    job.timeoutInMs = 15_000;
    job.payload = payload as unknown as JSONObject;
    return job;
  }

  function makeExternalMcpServer(
    overrides: Partial<ExternalMcpServer> = {},
  ): ExternalMcpServer {
    const server: ExternalMcpServer = new ExternalMcpServer();
    server.id = serverId;
    server.projectId = projectId;
    server.isEnabled = true;
    server.authType = ExternalMcpServerAuthType.None;
    Object.assign(server, overrides);
    return server;
  }

  beforeAll(() => {
    routes.length = 0;
    const mockRouter: Record<string, jest.Mock> = {
      get: jest.fn().mockImplementation(registerRoute("get")),
      post: jest.fn().mockImplementation(registerRoute("post")),
      put: jest.fn().mockImplementation(registerRoute("put")),
      delete: jest.fn().mockImplementation(registerRoute("delete")),
    };
    const routerSpy: jest.SpyInstance = jest
      .spyOn(Express, "getRouter")
      .mockReturnValue(mockRouter as unknown as ExpressRouter);

    new RunnerIngressAPI();
    routerSpy.mockRestore();
  });

  beforeEach(() => {
    projectId = ObjectID.generate();
    runnerId = ObjectID.generate();
    serverId = ObjectID.generate();
    jobId = ObjectID.generate();

    sendJsonSpy = jest
      .spyOn(Response, "sendJsonObjectResponse")
      .mockImplementation(() => {
        return undefined;
      });
    claimNextJobSpy = jest
      .spyOn(RunnerJobService, "claimNextJob")
      .mockResolvedValue(null);
    claimNextGlobalJobSpy = jest
      .spyOn(RunnerJobService, "claimNextGlobalJob")
      .mockResolvedValue(null);
    submitResultSpy = jest
      .spyOn(RunnerJobService, "submitResult")
      .mockResolvedValue(true);
    aiOffSpy = jest
      .spyOn(AiCommandKillSwitch, "isAiOff")
      .mockResolvedValue(false);
    findServerSpy = jest
      .spyOn(ExternalMcpServerService, "findOneBy")
      .mockResolvedValue(makeExternalMcpServer());
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("Global Runner NEVER claims McpProxy jobs even when explicitly requesting stepTypes: [McpProxy]", async () => {
    const globalRunner: Runner = {
      id: runnerId,
      name: "global-runner-1",
      isGlobalRunner: true,
      canRunRunbooks: true,
    } as unknown as Runner;

    // Explicit request for McpProxy gets filtered down to empty -> never hits DB
    await invokePost({
      uri: CLAIM_ROUTE,
      agent: globalRunner,
      body: {
        stepTypes: [RunbookStepType.McpProxy],
        features: [RUNNER_FEATURE_MCP_PROXY],
      },
    });

    expect(claimNextGlobalJobSpy).not.toHaveBeenCalled();
    expect(claimNextJobSpy).not.toHaveBeenCalled();
    expect(lastJsonResponse()).toEqual({ job: null });

    // Default claim on Global Runner only passes GLOBAL_RUNNER_STEP_TYPES (JavaScript only)
    await invokePost({
      uri: CLAIM_ROUTE,
      agent: globalRunner,
      body: {
        features: [RUNNER_FEATURE_MCP_PROXY],
      },
    });

    expect(claimNextGlobalJobSpy).toHaveBeenCalledWith({
      agentId: runnerId,
      allowedStepTypes: [...GLOBAL_RUNNER_STEP_TYPES],
    });
    expect(GLOBAL_RUNNER_STEP_TYPES).not.toContain(RunbookStepType.McpProxy);
  });

  test("Kubernetes-agent Runner is narrowed to Kubectl only and prepareMcpProxyClaim fails closed", async () => {
    const k8sAgentRunner: Runner = makeProjectRunner({
      name: "kubernetes-agent-prod-cluster",
      hostInfo: {
        kubernetes: {
          inCluster: true,
          clusterIdentifier: "prod-cluster",
        },
      },
    });

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: k8sAgentRunner,
      body: {
        stepTypes: [RunbookStepType.McpProxy],
        features: [RUNNER_FEATURE_MCP_PROXY],
      },
    });

    expect(claimNextJobSpy).not.toHaveBeenCalled();
    expect(lastJsonResponse()).toEqual({ job: null });

    // Direct defense-in-depth check on prepareMcpProxyClaim
    const refusal: {
      refusal?: string | undefined;
      credential?: JSONObject | undefined;
      secretValues?: Array<string> | undefined;
    } = await RunnerIngressAPI.prepareMcpProxyClaim({
      job: makeMcpProxyJob(),
      projectId,
      isAgentRunnerRow: true,
      features: [RUNNER_FEATURE_MCP_PROXY],
    });
    expect(refusal.refusal).toContain("Kubernetes agent Runner");
  });

  test("refuses older Runner without mcp-proxy feature and fails the job", async () => {
    claimNextJobSpy.mockResolvedValue(makeMcpProxyJob());

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: {
        features: ["kubectl-script", "ssh-host-key"],
      },
    });

    expect(submitResultSpy).toHaveBeenCalledWith({
      jobId,
      agentId: runnerId,
      success: false,
      errorMessage: RunnerIngressAPI.MCP_PROXY_NEEDS_NEWER_RUNNER,
    });
    expect(findServerSpy).not.toHaveBeenCalled();
    expect(lastJsonResponse()).toEqual({ job: null });
  });

  test("refuses McpProxy claim when Project.enableAi is off (kill switch) and fails closed on lookup error", async () => {
    claimNextJobSpy.mockResolvedValue(makeMcpProxyJob());
    aiOffSpy.mockResolvedValue(true);

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: { features: [RUNNER_FEATURE_MCP_PROXY] },
    });

    expect(submitResultSpy).toHaveBeenCalledWith({
      jobId,
      agentId: runnerId,
      success: false,
      errorMessage: AI_COMMANDS_OFF_CLAIM_MESSAGE,
    });
    expect(findServerSpy).not.toHaveBeenCalled();
    expect(lastJsonResponse()).toEqual({ job: null });

    // Kill-switch read failure fails closed!
    submitResultSpy.mockClear();
    aiOffSpy.mockRejectedValue(new Error("db down"));

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: { features: [RUNNER_FEATURE_MCP_PROXY] },
    });

    expect(submitResultSpy).toHaveBeenCalledTimes(1);
    expect(submitResultSpy.mock.calls[0]![0]["success"]).toBe(false);
    expect(String(submitResultSpy.mock.calls[0]![0]["errorMessage"])).toContain(
      "could not confirm that OneUptime AI is enabled",
    );
    expect(lastJsonResponse()).toEqual({ job: null });
  });

  test("allows isConnectionTest: true even when Project.enableAi is off", async () => {
    claimNextJobSpy.mockResolvedValue(
      makeMcpProxyJob({
        operation: McpProxyOperation.Initialize,
        isConnectionTest: true,
      }),
    );
    aiOffSpy.mockResolvedValue(true);

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: { features: [RUNNER_FEATURE_MCP_PROXY] },
    });

    expect(aiOffSpy).not.toHaveBeenCalled();
    expect(submitResultSpy).not.toHaveBeenCalled();
    const res: JSONObject = lastJsonResponse();
    expect(res["job"]).toBeTruthy();
  });

  test("refuses cross-tenant or missing ExternalMcpServer and disabled ExternalMcpServer", async () => {
    claimNextJobSpy.mockResolvedValue(makeMcpProxyJob());

    // 1. Server missing in project
    findServerSpy.mockResolvedValue(null);

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: { features: [RUNNER_FEATURE_MCP_PROXY] },
    });

    expect(submitResultSpy).toHaveBeenCalledTimes(1);
    expect(String(submitResultSpy.mock.calls[0]![0]["errorMessage"])).toContain(
      "not found in this project",
    );
    expect(lastJsonResponse()).toEqual({ job: null });

    // 2. Server belongs to a different project (defense in depth)
    submitResultSpy.mockClear();
    findServerSpy.mockResolvedValue(
      makeExternalMcpServer({
        projectId: ObjectID.generate(),
      }),
    );

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: { features: [RUNNER_FEATURE_MCP_PROXY] },
    });

    expect(submitResultSpy).toHaveBeenCalledTimes(1);
    expect(String(submitResultSpy.mock.calls[0]![0]["errorMessage"])).toContain(
      "not found in this project",
    );
    expect(lastJsonResponse()).toEqual({ job: null });

    // 3. Server disabled
    submitResultSpy.mockClear();
    findServerSpy.mockResolvedValue(
      makeExternalMcpServer({
        isEnabled: false,
      }),
    );

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: { features: [RUNNER_FEATURE_MCP_PROXY] },
    });

    expect(submitResultSpy).toHaveBeenCalledTimes(1);
    expect(String(submitResultSpy.mock.calls[0]![0]["errorMessage"])).toContain(
      "disabled",
    );
    expect(lastJsonResponse()).toEqual({ job: null });
  });

  test("resolves ephemeral BearerToken, Headers (excluding runner proxy metadata), and OAuthClientCredentials at claim time", async () => {
    // 1. BearerToken
    const bearerSecret: string = buildSyntheticSecret("bearer", "101");
    claimNextJobSpy.mockResolvedValue(makeMcpProxyJob());
    findServerSpy.mockResolvedValue(
      makeExternalMcpServer({
        authType: ExternalMcpServerAuthType.BearerToken,
        bearerToken: bearerSecret,
      }),
    );

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: { features: [RUNNER_FEATURE_MCP_PROXY] },
    });

    let claimed: JSONObject = lastJsonResponse()["job"] as JSONObject;
    expect(claimed["credential"]).toEqual({
      credentialType: MCP_PROXY_CREDENTIAL_TYPE,
      headers: {
        Authorization: `Bearer ${bearerSecret}`,
      },
    });
    expect(claimed["secretValues"]).toEqual([bearerSecret]);
    // Payload itself carries no secrets.
    expect(JSON.stringify(claimed["payload"])).not.toContain(bearerSecret);

    // 2. Custom Headers (must NOT include _oneuptimeRunnerProxy JSONB metadata object as a header!)
    const headerSecret: string = buildSyntheticSecret("hdr", "202");
    findServerSpy.mockResolvedValue(
      makeExternalMcpServer({
        authType: ExternalMcpServerAuthType.Headers,
        headers: {
          "X-Api-Key": headerSecret,
          [MCP_RUNNER_PROXY_METADATA_KEY]: {
            runnerId: runnerId.toString(),
            transportMode: McpProxyTransportMode.PrivateHttp,
          },
        } as unknown as JSONObject,
      }),
    );

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: { features: [RUNNER_FEATURE_MCP_PROXY] },
    });

    claimed = lastJsonResponse()["job"] as JSONObject;
    expect(claimed["credential"]).toEqual({
      credentialType: MCP_PROXY_CREDENTIAL_TYPE,
      headers: {
        "X-Api-Key": headerSecret,
      },
    });
    expect(claimed["secretValues"]).toEqual([headerSecret]);

    // 3. OAuthClientCredentials
    const oauthSecret: string = buildSyntheticSecret("oauth", "303");
    findServerSpy.mockResolvedValue(
      makeExternalMcpServer({
        authType: ExternalMcpServerAuthType.OAuthClientCredentials,
        oauthTokenUrl: "https://idp.internal.vpc/oauth/token",
        oauthClientId: "oneuptime-client",
        oauthClientSecret: oauthSecret,
        oauthScope: "mcp:read",
        oauthAudience: "https://mcp.internal.vpc",
      }),
    );

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: { features: [RUNNER_FEATURE_MCP_PROXY] },
    });

    claimed = lastJsonResponse()["job"] as JSONObject;
    expect(claimed["credential"]).toEqual({
      credentialType: MCP_PROXY_CREDENTIAL_TYPE,
      oauth: {
        tokenUrl: "https://idp.internal.vpc/oauth/token",
        clientId: "oneuptime-client",
        clientSecret: oauthSecret,
        scope: "mcp:read",
        audience: "https://mcp.internal.vpc",
      },
    });
    expect(claimed["secretValues"]).toEqual([oauthSecret]);
  });

  test("serves Stdio McpProxy job without HTTP credentials while enforcing server ownership and feature flag", async () => {
    claimNextJobSpy.mockResolvedValue(
      makeMcpProxyJob({
        transportMode: McpProxyTransportMode.Stdio,
        http: undefined,
        stdio: {
          command: "mcp-k8s",
          args: ["--read-only"],
        },
      }),
    );
    findServerSpy.mockResolvedValue(makeExternalMcpServer());

    await invokePost({
      uri: CLAIM_ROUTE,
      agent: makeProjectRunner(),
      body: { features: [RUNNER_FEATURE_MCP_PROXY] },
    });

    const claimed: JSONObject = lastJsonResponse()["job"] as JSONObject;
    expect(claimed["stepType"]).toBe(RunbookStepType.McpProxy);
    expect(claimed["credential"]).toBeUndefined();
  });

  test("submitJobResult fetches McpProxy secrets via getSecretValuesGivenToJob for server-side redaction", async () => {
    const mcpSecret: string = buildSyntheticSecret("submit", "404");
    const runnerKey: string = buildSyntheticSecret("runner", "505");

    const getSecretsSpy: jest.SpyInstance = jest
      .spyOn(RunnerJobService, "getSecretValuesGivenToJob")
      .mockResolvedValue([mcpSecret]);
    jest
      .spyOn(RunnerAuthorization, "getPresentedKey")
      .mockReturnValue(runnerKey);

    await invokePost({
      uri: SUBMIT_ROUTE,
      agent: makeProjectRunner(),
      params: { jobId: jobId.toString() },
      body: {
        success: true,
        output: `raw output containing ${mcpSecret}`,
        exitCode: 0,
      },
    });

    expect(getSecretsSpy).toHaveBeenCalledWith({
      jobId,
      agentId: runnerId,
    });
    expect(submitResultSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        jobId,
        agentId: runnerId,
        success: true,
        secretValues: [mcpSecret, runnerKey],
      }),
    );
  });
});
