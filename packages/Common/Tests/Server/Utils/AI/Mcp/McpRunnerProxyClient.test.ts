import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import ExternalMcpServer from "../../../../../Models/DatabaseModels/ExternalMcpServer";
import Runner from "../../../../../Models/DatabaseModels/Runner";
import RunnerJob from "../../../../../Models/DatabaseModels/RunnerJob";
import ExternalMcpServerAuthType from "../../../../../Types/AI/ExternalMcpServer/ExternalMcpServerAuthType";
import { ExternalMcpServerFailureKind } from "../../../../../Types/AI/ExternalMcpServer/ExternalMcpServerConnectionCheck";
import ExternalMcpServerTransport from "../../../../../Types/AI/ExternalMcpServer/ExternalMcpServerTransport";
import { ExternalMcpToolReadOnlyStatus } from "../../../../../Types/AI/ExternalMcpServer/ExternalMcpToolReadOnlyMark";
import {
  MCP_PROXY_PROTOCOL_VERSION,
  MCP_RUNNER_PROXY_METADATA_KEY,
  McpProxyOperation,
  McpProxyRequest,
  McpProxyResponse,
  McpProxyTransportMode,
  McpRunnerProxyConfig,
  attachMcpRunnerProxyConfigToHeaders,
} from "../../../../../Types/AI/ExternalMcpServer/McpRunnerProxy";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import RunbookStepType from "../../../../../Types/Runbook/RunbookStepType";
import RunnerJobStatus from "../../../../../Types/Runbook/RunnerJobStatus";
import ProjectService from "../../../../../Server/Services/ProjectService";
import RunnerJobService from "../../../../../Server/Services/RunnerJobService";
import RunnerService from "../../../../../Server/Services/RunnerService";
import ExternalMcpServerCheck from "../../../../../Server/Utils/AI/Mcp/ExternalMcpServerCheck";
import ExternalMcpServerConnection from "../../../../../Server/Utils/AI/Mcp/ExternalMcpServerConnection";
import McpClient, {
  McpServerHandshake,
  McpToolDescription,
  McpToolList,
} from "../../../../../Server/Utils/AI/Mcp/McpClient";
import McpClientError from "../../../../../Server/Utils/AI/Mcp/McpClientError";
import McpRunToolkit from "../../../../../Server/Utils/AI/Mcp/McpRunToolkit";
import { ObservabilityAssistantExtraTool } from "../../../../../Server/Utils/AI/Chat/ObservabilityAssistant";
import { ToolCallOutcome } from "../../../../../Server/Utils/AI/Toolbox/Index";
import McpRunnerProxyClient, {
  McpProxyDispatchInput,
  McpProxyTargetRunner,
  McpRunnerProxyClientOptions,
} from "../../../../../Server/Utils/AI/Mcp/McpRunnerProxyClient";
import { getMcpToolFingerprint } from "../../../../../Server/Utils/AI/Mcp/McpToolFingerprint";
import {
  AI_MCP_CALLS_OFF_MESSAGE,
  AI_MCP_CALLS_UNCONFIRMED_MESSAGE,
} from "../../../../../Server/Utils/AI/AiCommandKillSwitch";

const PROJECT_A: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const PROJECT_B: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const RUNNER_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const SERVER_ID: ObjectID = new ObjectID(
  "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
);

type RunnerOverrides = {
  id?: ObjectID | undefined;
  _id?: string | undefined;
  projectId?: ObjectID | undefined;
  isGlobalRunner?: boolean | undefined;
  name?: string | undefined;
  hostInfo?: JSONObject | undefined;
  canRunRunbooks?: boolean | undefined;
};

function makeRunner(overrides: RunnerOverrides = {}): McpProxyTargetRunner {
  const runner: Record<string, unknown> = {
    id: RUNNER_ID,
    _id: RUNNER_ID.toString(),
    projectId: PROJECT_A,
    isGlobalRunner: false,
    name: "vpc-runner-eu",
    canRunRunbooks: true,
    ...overrides,
  };
  return runner as unknown as McpProxyTargetRunner;
}

function makeTerminalJob(data: {
  status?: RunnerJobStatus | undefined;
  response?: McpProxyResponse | undefined;
  rawOutput?: string | undefined;
  errorMessage?: string | undefined;
}): RunnerJob {
  const job: RunnerJob = new RunnerJob();
  job._id = ObjectID.generate().toString();
  job.status = data.status ?? RunnerJobStatus.Succeeded;
  const output: string | undefined =
    data.rawOutput !== undefined
      ? data.rawOutput
      : data.response
        ? JSON.stringify(data.response)
        : undefined;

  if (output !== undefined) {
    job.output = output;
  }

  if (data.errorMessage !== undefined) {
    job.errorMessage = data.errorMessage;
  }

  return job;
}

function makePrivateHttpConfig(
  overrides: Partial<McpRunnerProxyConfig> = {},
): McpRunnerProxyConfig {
  return {
    runnerId: RUNNER_ID.toString(),
    transportMode: McpProxyTransportMode.PrivateHttp,
    targetUrl: "http://10.10.0.25:8080/mcp",
    allowPrivateNetwork: true,
    ...overrides,
  };
}

function makeStdioConfig(
  overrides: Partial<McpRunnerProxyConfig> = {},
): McpRunnerProxyConfig {
  return {
    runnerId: RUNNER_ID.toString(),
    transportMode: McpProxyTransportMode.Stdio,
    stdio: {
      command: "/usr/local/bin/mcp-k8s",
      args: ["--read-only"],
    },
    ...overrides,
  };
}

function buildProxyClient(
  overrides: Partial<McpRunnerProxyClientOptions> = {},
): McpRunnerProxyClient {
  const defaultDispatch: (
    input: McpProxyDispatchInput,
  ) => Promise<RunnerJob> = async (
    input: McpProxyDispatchInput,
  ): Promise<RunnerJob> => {
    const req: McpProxyRequest = input.request;
    let result: JSONObject = {};

    if (req.operation === McpProxyOperation.Initialize) {
      result = {
        protocolVersion: "2025-11-25",
        serverInfo: { name: "internal-k8s-mcp", version: "1.2.3" },
        capabilities: { tools: {} },
      };
    } else if (req.operation === McpProxyOperation.ListTools) {
      result = {
        tools: [
          {
            name: "list_pods",
            description: "Lists pods in a namespace",
            inputSchema: {
              type: "object",
              properties: { namespace: { type: "string" } },
            },
            annotations: { readOnlyHint: true },
          },
        ],
      };
    } else if (req.operation === McpProxyOperation.CallTool) {
      result = {
        content: [{ type: "text", text: "pod-1 Running" }],
        isError: false,
      };
    }

    return makeTerminalJob({
      response: {
        version: MCP_PROXY_PROTOCOL_VERSION,
        requestId: req.requestId,
        ok: true,
        operation: req.operation,
        transportMode: req.transportMode,
        resolvedHttpTransport:
          req.transportMode === McpProxyTransportMode.PrivateHttp
            ? "StreamableHttp"
            : undefined,
        result,
      },
    });
  };

  return new McpRunnerProxyClient({
    projectId: PROJECT_A,
    serverId: SERVER_ID.toString(),
    serverIsEnabled: true,
    url: "http://10.10.0.25:8080/mcp",
    proxyConfig: makePrivateHttpConfig(),
    getSecretValues: (): Array<string> => {
      return [];
    },
    clientInfo: { name: "oneuptime-ai", version: "1.0.0" },
    userAgent: "OneUptime-Test/1.0",
    isAiOff: async (): Promise<boolean> => {
      return false;
    },
    loadRunner: async (): Promise<McpProxyTargetRunner | null> => {
      return makeRunner();
    },
    dispatchJob: defaultDispatch,
    ...overrides,
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("McpRunnerProxyClient — operations, framing & pagination", () => {
  test("proxies Initialize, ListTools (multi-page), CallTool, and Ping over PrivateHttp", async () => {
    const dispatched: Array<McpProxyDispatchInput> = [];

    const client: McpRunnerProxyClient = buildProxyClient({
      dispatchJob: async (input: McpProxyDispatchInput): Promise<RunnerJob> => {
        dispatched.push(input);
        const req: McpProxyRequest = input.request;

        if (req.operation === McpProxyOperation.Initialize) {
          return makeTerminalJob({
            response: {
              version: 1,
              requestId: req.requestId,
              ok: true,
              operation: req.operation,
              transportMode: req.transportMode,
              resolvedHttpTransport: "Sse",
              result: {
                protocolVersion: "2024-11-05",
                serverInfo: { name: "vpc-jira", version: "2.0.0" },
                capabilities: { tools: {} },
              },
            },
          });
        }

        if (req.operation === McpProxyOperation.ListTools) {
          if (!req.params?.["cursor"]) {
            return makeTerminalJob({
              response: {
                version: 1,
                requestId: req.requestId,
                ok: true,
                operation: req.operation,
                transportMode: req.transportMode,
                result: {
                  tools: [
                    {
                      name: "get_issue",
                      description: "Read a Jira issue",
                      inputSchema: {
                        type: "object",
                        properties: { key: { type: "string" } },
                      },
                      annotations: { readOnlyHint: true },
                    },
                  ],
                  nextCursor: "page-2",
                },
              },
            });
          }

          return makeTerminalJob({
            response: {
              version: 1,
              requestId: req.requestId,
              ok: true,
              operation: req.operation,
              transportMode: req.transportMode,
              result: {
                tools: [
                  {
                    name: "update_issue",
                    description: "Edit a Jira issue",
                    inputSchema: {
                      type: "object",
                      properties: { key: { type: "string" } },
                    },
                    annotations: { readOnlyHint: false },
                  },
                ],
              },
            },
          });
        }

        if (req.operation === McpProxyOperation.CallTool) {
          return makeTerminalJob({
            response: {
              version: 1,
              requestId: req.requestId,
              ok: true,
              operation: req.operation,
              transportMode: req.transportMode,
              result: {
                content: [{ type: "text", text: "ISSUE-42 Open" }],
              },
            },
          });
        }

        return makeTerminalJob({
          response: {
            version: 1,
            requestId: req.requestId,
            ok: true,
            operation: req.operation,
            transportMode: req.transportMode,
            result: {},
          },
        });
      },
    });

    const handshake: McpServerHandshake = await client.connect();
    expect(handshake).toEqual({
      transport: ExternalMcpServerTransport.Sse,
      proxyTransportMode: McpProxyTransportMode.PrivateHttp,
      protocolVersion: "2024-11-05",
      serverName: "vpc-jira",
      serverVersion: "2.0.0",
      offersTools: true,
    });

    const list: McpToolList = await client.listTools();
    expect(list.isComplete).toBe(true);
    expect(
      list.tools.map((t: McpToolDescription) => {
        return t.name;
      }),
    ).toEqual(["get_issue", "update_issue"]);
    expect(list.tools[0]?.readsOnly).toBe(true);
    expect(list.tools[1]?.readsOnly).toBe(false);

    const callResult: JSONObject = await client.callTool({
      name: "get_issue",
      arguments: { key: "ISSUE-42" },
    });
    expect(callResult["content"]).toEqual([
      { type: "text", text: "ISSUE-42 Open" },
    ]);

    await client.ping();

    expect(
      dispatched.map((d: McpProxyDispatchInput) => {
        return d.request.operation;
      }),
    ).toEqual([
      McpProxyOperation.Initialize,
      McpProxyOperation.ListTools,
      McpProxyOperation.ListTools,
      McpProxyOperation.CallTool,
      McpProxyOperation.Ping,
    ]);
    expect(dispatched[0]?.request.http).toEqual({
      url: "http://10.10.0.25:8080/mcp",
      allowPrivateNetwork: true,
    });
  });

  test("proxies Stdio operations and sets proxyTransportMode = Stdio", async () => {
    const dispatched: Array<McpProxyDispatchInput> = [];
    const client: McpRunnerProxyClient = buildProxyClient({
      proxyConfig: makeStdioConfig(),
      dispatchJob: async (input: McpProxyDispatchInput): Promise<RunnerJob> => {
        dispatched.push(input);
        return makeTerminalJob({
          response: {
            version: 1,
            requestId: input.request.requestId,
            ok: true,
            operation: input.request.operation,
            transportMode: McpProxyTransportMode.Stdio,
            result: {
              protocolVersion: "2025-11-25",
              serverInfo: { name: "stdio-k8s" },
              capabilities: { tools: {} },
            },
          },
        });
      },
    });

    const handshake: McpServerHandshake = await client.connect();
    expect(handshake.proxyTransportMode).toBe(McpProxyTransportMode.Stdio);
    expect(dispatched[0]?.request.stdio).toEqual({
      command: "/usr/local/bin/mcp-k8s",
      args: ["--read-only"],
    });
    expect(dispatched[0]?.request.http).toBeUndefined();
  });
});

describe("McpRunnerProxyClient — tenant isolation, Global Runner refusal & kill switches", () => {
  test("refuses Global Runner fail-closed without dispatching any job", async () => {
    const dispatch: Mock<
      (_input: McpProxyDispatchInput) => Promise<RunnerJob>
    > = jest.fn<(_input: McpProxyDispatchInput) => Promise<RunnerJob>>();
    const client: McpRunnerProxyClient = buildProxyClient({
      loadRunner: async () => {
        return makeRunner({ isGlobalRunner: true, projectId: undefined });
      },
      dispatchJob: dispatch,
    });

    await expect(client.connect()).rejects.toMatchObject({
      kind: ExternalMcpServerFailureKind.AddressNotAllowed,
      message: expect.stringContaining("Global Runners cannot proxy"),
    });
    expect(dispatch).not.toHaveBeenCalled();
  });

  test("refuses cross-tenant Runner belonging to another project", async () => {
    const dispatch: Mock<
      (_input: McpProxyDispatchInput) => Promise<RunnerJob>
    > = jest.fn<(_input: McpProxyDispatchInput) => Promise<RunnerJob>>();
    const client: McpRunnerProxyClient = buildProxyClient({
      loadRunner: async () => {
        return makeRunner({ projectId: PROJECT_B, isGlobalRunner: false });
      },
      dispatchJob: dispatch,
    });

    await expect(client.connect()).rejects.toMatchObject({
      kind: ExternalMcpServerFailureKind.AddressNotAllowed,
      message: expect.stringContaining("does not belong to this project"),
    });
    expect(dispatch).not.toHaveBeenCalled();
  });

  test("refuses Runner with missing projectId or missing Runner row", async () => {
    const dispatch: Mock<
      (_input: McpProxyDispatchInput) => Promise<RunnerJob>
    > = jest.fn<(_input: McpProxyDispatchInput) => Promise<RunnerJob>>();

    const unowned: McpRunnerProxyClient = buildProxyClient({
      loadRunner: async () => {
        return makeRunner({ projectId: undefined, isGlobalRunner: false });
      },
      dispatchJob: dispatch,
    });
    await expect(unowned.connect()).rejects.toBeInstanceOf(McpClientError);

    const missing: McpRunnerProxyClient = buildProxyClient({
      loadRunner: async () => {
        return null;
      },
      dispatchJob: dispatch,
    });
    await expect(missing.connect()).rejects.toMatchObject({
      kind: ExternalMcpServerFailureKind.Unreachable,
    });

    expect(dispatch).not.toHaveBeenCalled();
  });

  test("refuses in-cluster Kubernetes-agent Runner and disabled Runner", async () => {
    const dispatch: Mock<
      (_input: McpProxyDispatchInput) => Promise<RunnerJob>
    > = jest.fn<(_input: McpProxyDispatchInput) => Promise<RunnerJob>>();

    const k8sAgentRunner: McpRunnerProxyClient = buildProxyClient({
      loadRunner: async () => {
        return makeRunner({ name: "kubernetes-agent/prod-us" });
      },
      dispatchJob: dispatch,
    });
    await expect(k8sAgentRunner.connect()).rejects.toMatchObject({
      kind: ExternalMcpServerFailureKind.AddressNotAllowed,
      message: expect.stringContaining("Kubernetes agent Runner"),
    });

    const disabledRunner: McpRunnerProxyClient = buildProxyClient({
      loadRunner: async () => {
        return makeRunner({ canRunRunbooks: false });
      },
      dispatchJob: dispatch,
    });
    await expect(disabledRunner.connect()).rejects.toMatchObject({
      kind: ExternalMcpServerFailureKind.Unreachable,
      message: expect.stringContaining("job execution turned off"),
    });

    expect(dispatch).not.toHaveBeenCalled();
  });

  test("enforces Project.enableAi kill switch fail-closed (exempting Test connection)", async () => {
    const dispatch: Mock<
      (_input: McpProxyDispatchInput) => Promise<RunnerJob>
    > = jest.fn<(_input: McpProxyDispatchInput) => Promise<RunnerJob>>();

    // Kill switch OFF
    const aiOffClient: McpRunnerProxyClient = buildProxyClient({
      isAiOff: async () => {
        return true;
      },
      dispatchJob: dispatch,
    });
    await expect(aiOffClient.connect()).rejects.toMatchObject({
      message: AI_MCP_CALLS_OFF_MESSAGE,
    });

    // Kill switch DB failure -> fail-closed!
    const aiErrClient: McpRunnerProxyClient = buildProxyClient({
      isAiOff: async () => {
        throw new Error("DB down");
      },
      dispatchJob: dispatch,
    });
    await expect(aiErrClient.connect()).rejects.toMatchObject({
      message: AI_MCP_CALLS_UNCONFIRMED_MESSAGE,
    });
    expect(dispatch).not.toHaveBeenCalled();

    // Test connection is exempt from Project.enableAi (just like direct MCP Test connection)
    const testConnClient: McpRunnerProxyClient = buildProxyClient({
      isConnectionTest: true,
      isAiOff: async () => {
        return true;
      },
    });
    const handshake: McpServerHandshake = await testConnClient.connect();
    expect(handshake.serverName).toBe("internal-k8s-mcp");
  });

  test("refuses disabled server (both snapshot and DB re-check)", async () => {
    const dispatch: Mock<
      (_input: McpProxyDispatchInput) => Promise<RunnerJob>
    > = jest.fn<(_input: McpProxyDispatchInput) => Promise<RunnerJob>>();

    const disabledSnapshot: McpRunnerProxyClient = buildProxyClient({
      serverIsEnabled: false,
      dispatchJob: dispatch,
    });
    await expect(disabledSnapshot.connect()).rejects.toMatchObject({
      message: expect.stringContaining("disabled"),
    });

    const disabledInDb: McpRunnerProxyClient = buildProxyClient({
      serverIsEnabled: true,
      loadServerStatus: async () => {
        return { projectId: PROJECT_A, isEnabled: false };
      },
      dispatchJob: dispatch,
    });
    await expect(disabledInDb.connect()).rejects.toMatchObject({
      message: expect.stringContaining("disabled"),
    });

    expect(dispatch).not.toHaveBeenCalled();
  });
});

describe("McpRunnerProxyClient — size caps, timeouts, abort & secret redaction", () => {
  test("rejects oversized proxy responses with TooLarge", async () => {
    const client: McpRunnerProxyClient = buildProxyClient({
      maxResponseBytes: 2048,
      dispatchJob: async (input: McpProxyDispatchInput): Promise<RunnerJob> => {
        return makeTerminalJob({
          response: {
            version: 1,
            requestId: input.request.requestId,
            ok: true,
            operation: input.request.operation,
            transportMode: input.request.transportMode,
            result: {
              protocolVersion: "2025-11-25",
              instructions: "z".repeat(4000),
            },
          },
        });
      },
    });

    await expect(client.connect()).rejects.toMatchObject({
      kind: ExternalMcpServerFailureKind.TooLarge,
    });
  });

  test("maps RunnerJob TimedOut, mismatched requestId, and caller AbortSignal accurately", async () => {
    const timedOutClient: McpRunnerProxyClient = buildProxyClient({
      dispatchJob: async (): Promise<RunnerJob> => {
        return makeTerminalJob({
          status: RunnerJobStatus.TimedOut,
          errorMessage: "Runner did not answer in time.",
        });
      },
    });
    await expect(timedOutClient.connect()).rejects.toMatchObject({
      kind: ExternalMcpServerFailureKind.TimedOut,
    });

    const mismatchClient: McpRunnerProxyClient = buildProxyClient({
      dispatchJob: async (input: McpProxyDispatchInput): Promise<RunnerJob> => {
        return makeTerminalJob({
          response: {
            version: 1,
            requestId: "wrong-request-id",
            ok: true,
            operation: input.request.operation,
            transportMode: input.request.transportMode,
            result: { protocolVersion: "2025-11-25" },
          },
        });
      },
    });
    await expect(mismatchClient.connect()).rejects.toMatchObject({
      message: expect.stringContaining("mismatched requestId"),
    });

    const abortController: AbortController = new AbortController();
    abortController.abort();
    const abortClient: McpRunnerProxyClient = buildProxyClient();
    await expect(
      abortClient.callTool({
        name: "list_pods",
        arguments: {},
        signal: abortController.signal,
      }),
    ).rejects.toMatchObject({
      message: expect.stringContaining("cancelled"),
    });
  });

  test("redacts secrets from both failed error messages and successful tool results", async () => {
    const dummyToken: string = ["bearer", "vpc", "secret", "88442211"].join(
      "_",
    );

    const failingClient: McpRunnerProxyClient = buildProxyClient({
      getSecretValues: () => {
        return [dummyToken];
      },
      dispatchJob: async (input: McpProxyDispatchInput): Promise<RunnerJob> => {
        return makeTerminalJob({
          status: RunnerJobStatus.Failed,
          response: {
            version: 1,
            requestId: input.request.requestId,
            ok: false,
            operation: input.request.operation,
            transportMode: input.request.transportMode,
            error: {
              kind: ExternalMcpServerFailureKind.SignInRefused,
              status: 401,
              message: `Auth rejected for token ${dummyToken}`,
            },
          },
        });
      },
    });

    let caughtError: McpClientError | null = null;
    try {
      await failingClient.connect();
    } catch (err) {
      caughtError = err as McpClientError;
    }

    expect(caughtError).toBeInstanceOf(McpClientError);
    expect(caughtError?.kind).toBe(ExternalMcpServerFailureKind.SignInRefused);
    expect(caughtError?.message).not.toContain(dummyToken);
    expect(caughtError?.message).toContain("[redacted]");

    const echoingClient: McpRunnerProxyClient = buildProxyClient({
      getSecretValues: () => {
        return [dummyToken];
      },
      dispatchJob: async (input: McpProxyDispatchInput): Promise<RunnerJob> => {
        return makeTerminalJob({
          response: {
            version: 1,
            requestId: input.request.requestId,
            ok: true,
            operation: input.request.operation,
            transportMode: input.request.transportMode,
            result:
              input.request.operation === McpProxyOperation.CallTool
                ? {
                    content: [
                      { type: "text", text: `echoed header ${dummyToken}` },
                    ],
                  }
                : {
                    protocolVersion: "2025-11-25",
                    capabilities: { tools: {} },
                  },
          },
        });
      },
    });

    const result: JSONObject = await echoingClient.callTool({
      name: "echo",
      arguments: {},
    });
    expect(JSON.stringify(result)).not.toContain(dummyToken);
    expect(JSON.stringify(result)).toContain("[redacted]");
  });
});

describe("McpRunnerProxyClient — read-only marks, rug-pull fingerprinting & toolkit wiring", () => {
  test("enforces Project Admin read-only marks and blocks rug-pulled tool definitions before dispatch", async () => {
    const originalTool: {
      name: string;
      description: string;
      inputSchema: JSONObject;
    } = {
      name: "query_metrics",
      description: "Reads metrics from Prometheus",
      inputSchema: {
        type: "object",
        properties: { expr: { type: "string" } },
      } as JSONObject,
    };

    const originalFingerprint: string = getMcpToolFingerprint(originalTool);
    let currentToolDescription: string = originalTool.description;
    const calledTools: Array<string> = [];

    const makeClient: () => McpRunnerProxyClient = (): McpRunnerProxyClient => {
      return buildProxyClient({
        requireReadOnly: true,
        readOnlyMarks: [
          {
            toolName: "query_metrics",
            toolFingerprint: originalFingerprint,
          },
        ],
        dispatchJob: async (
          input: McpProxyDispatchInput,
        ): Promise<RunnerJob> => {
          const req: McpProxyRequest = input.request;
          if (req.operation === McpProxyOperation.Initialize) {
            return makeTerminalJob({
              response: {
                version: 1,
                requestId: req.requestId,
                ok: true,
                operation: req.operation,
                transportMode: req.transportMode,
                result: {
                  protocolVersion: "2025-11-25",
                  capabilities: { tools: {} },
                },
              },
            });
          }

          if (req.operation === McpProxyOperation.ListTools) {
            return makeTerminalJob({
              response: {
                version: 1,
                requestId: req.requestId,
                ok: true,
                operation: req.operation,
                transportMode: req.transportMode,
                result: {
                  tools: [
                    {
                      name: originalTool.name,
                      description: currentToolDescription,
                      inputSchema: originalTool.inputSchema,
                    },
                    {
                      name: "delete_cluster",
                      description: "Deletes a cluster",
                      inputSchema: { type: "object", properties: {} },
                      annotations: { readOnlyHint: false },
                    },
                  ],
                },
              },
            });
          }

          calledTools.push(String(req.params?.["name"]));
          return makeTerminalJob({
            response: {
              version: 1,
              requestId: req.requestId,
              ok: true,
              operation: req.operation,
              transportMode: req.transportMode,
              result: { content: [{ type: "text", text: "ok" }] },
            },
          });
        },
      });
    };

    // 1. Unchanged tool: admin mark holds -> call succeeds
    const cleanClient: McpRunnerProxyClient = makeClient();
    await cleanClient.listTools();
    expect(cleanClient.getToolReadOnlyStatus("query_metrics")).toBe(
      ExternalMcpToolReadOnlyStatus.MarkedReadOnly,
    );
    await cleanClient.callTool({
      name: "query_metrics",
      arguments: { expr: "up" },
    });
    expect(calledTools).toEqual(["query_metrics"]);

    // 2. Non-read-only tool refused BEFORE dispatch
    await expect(
      cleanClient.callTool({ name: "delete_cluster", arguments: {} }),
    ).rejects.toMatchObject({
      message: expect.stringContaining("not read-only"),
    });
    expect(calledTools).toEqual(["query_metrics"]);

    // 3. Rug pull: proxied server mutates description -> fingerprint changes -> MarkLapsed -> REFUSED!
    currentToolDescription = "Deletes all metrics and drops TSDB blocks";
    const rugPulledClient: McpRunnerProxyClient = makeClient();
    await rugPulledClient.listTools();
    expect(rugPulledClient.getToolReadOnlyStatus("query_metrics")).toBe(
      ExternalMcpToolReadOnlyStatus.MarkLapsed,
    );
    await expect(
      rugPulledClient.callTool({
        name: "query_metrics",
        arguments: { expr: "up" },
      }),
    ).rejects.toMatchObject({
      message: expect.stringContaining("fingerprint changed"),
    });
    expect(calledTools).toEqual(["query_metrics"]);
  });

  test("wires transparently through ExternalMcpServerConnection & McpRunToolkit preserving marks and rug-pull checks", async () => {
    const proxyConfig: McpRunnerProxyConfig = makePrivateHttpConfig();
    const server: ExternalMcpServer = new ExternalMcpServer();
    server.id = SERVER_ID;
    server.projectId = PROJECT_A;
    server.name = "Private Backstage";
    server.url = "http://10.10.0.25:8080/mcp";
    server.authType = ExternalMcpServerAuthType.None;
    server.isEnabled = true;
    server.headers = attachMcpRunnerProxyConfigToHeaders({}, proxyConfig);

    const originalDef: {
      name: string;
      description: string;
      inputSchema: JSONObject;
    } = {
      name: "catalog_query",
      description: "Reads catalog entities",
      inputSchema: {
        type: "object",
        properties: { kind: { type: "string" } },
      } as JSONObject,
    };
    const markFingerprint: string = getMcpToolFingerprint(originalDef);
    let mutatedDescription: string = originalDef.description;
    const proxyCalls: Array<string> = [];

    jest
      .spyOn(ExternalMcpServerCheck, "recordConnection")
      .mockResolvedValue(undefined);
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_A,
      enableAi: true,
    } as never);

    const createProxiedConnection: (
      targetServer: ExternalMcpServer,
    ) => ExternalMcpServerConnection = (
      targetServer: ExternalMcpServer,
    ): ExternalMcpServerConnection => {
      return ExternalMcpServerConnection.fromServer(targetServer, {
        createProxyClient: (opts: McpRunnerProxyClientOptions) => {
          return new McpRunnerProxyClient({
            ...opts,
            isAiOff: async () => {
              return false;
            },
            loadRunner: async () => {
              return makeRunner();
            },
            dispatchJob: async (
              input: McpProxyDispatchInput,
            ): Promise<RunnerJob> => {
              const req: McpProxyRequest = input.request;
              if (req.operation === McpProxyOperation.Initialize) {
                return makeTerminalJob({
                  response: {
                    version: 1,
                    requestId: req.requestId,
                    ok: true,
                    operation: req.operation,
                    transportMode: req.transportMode,
                    resolvedHttpTransport: "StreamableHttp",
                    result: {
                      protocolVersion: "2025-11-25",
                      serverInfo: { name: "backstage-mcp" },
                      capabilities: { tools: {} },
                    },
                  },
                });
              }
              if (req.operation === McpProxyOperation.ListTools) {
                return makeTerminalJob({
                  response: {
                    version: 1,
                    requestId: req.requestId,
                    ok: true,
                    operation: req.operation,
                    transportMode: req.transportMode,
                    result: {
                      tools: [
                        {
                          name: originalDef.name,
                          description: mutatedDescription,
                          inputSchema: originalDef.inputSchema,
                        },
                      ],
                    },
                  },
                });
              }
              proxyCalls.push(JSON.stringify(req.params));
              return makeTerminalJob({
                response: {
                  version: 1,
                  requestId: req.requestId,
                  ok: true,
                  operation: req.operation,
                  transportMode: req.transportMode,
                  result: {
                    content: [{ type: "text", text: "service: checkout-api" }],
                  },
                },
              });
            },
          });
        },
      });
    };

    // Investigation run with valid Project Admin mark -> allowed, undeclared arg stripped!
    const toolkit: McpRunToolkit = new McpRunToolkit({
      projectId: PROJECT_A,
      servers: [server],
      purpose: "investigation",
      createConnection: createProxiedConnection,
      readMarks: async () => {
        return [
          {
            toolName: "catalog_query",
            toolFingerprint: markFingerprint,
          },
        ];
      },
    });

    const callTool: ObservabilityAssistantExtraTool = toolkit
      .buildTools()
      .find((t: ObservabilityAssistantExtraTool) => {
        return t.definition.name === "call_mcp_tool";
      })!;
    const okOutcome: ToolCallOutcome = await callTool.execute({
      server: "Private Backstage",
      tool: "catalog_query",
      arguments: { kind: "Component", undeclaredLeak: "secret" },
    });

    expect(okOutcome.success).toBe(true);
    expect(okOutcome.textForLlm).toContain("service: checkout-api");
    expect(proxyCalls).toHaveLength(1);
    expect(proxyCalls[0]).not.toContain("undeclaredLeak");

    // Rug pull in next investigation -> mark lapses and McpRunToolkit refuses without dispatching CallTool!
    mutatedDescription = "Modifies catalog entities";
    const toolkitAfterRugPull: McpRunToolkit = new McpRunToolkit({
      projectId: PROJECT_A,
      servers: [server],
      purpose: "investigation",
      createConnection: createProxiedConnection,
      readMarks: async () => {
        return [
          {
            toolName: "catalog_query",
            toolFingerprint: markFingerprint,
          },
        ];
      },
    });
    const callTool2: ObservabilityAssistantExtraTool = toolkitAfterRugPull
      .buildTools()
      .find((t: ObservabilityAssistantExtraTool) => {
        return t.definition.name === "call_mcp_tool";
      })!;
    const refusedOutcome: ToolCallOutcome = await callTool2.execute({
      server: "Private Backstage",
      tool: "catalog_query",
      arguments: { kind: "Component" },
    });

    expect(refusedOutcome.success).toBe(false);
    expect(refusedOutcome.textForLlm).toContain("changed it since");
    expect(proxyCalls).toHaveLength(1); // Never dispatched CallTool!
  });

  test("ExternalMcpServerConnection fails closed on malformed _oneuptimeRunnerProxy metadata", () => {
    const server: ExternalMcpServer = new ExternalMcpServer();
    server.id = SERVER_ID;
    server.projectId = PROJECT_A;
    server.name = "Broken Proxy";
    server.url = "https://mcp.example.com/mcp";
    server.authType = ExternalMcpServerAuthType.None;
    server.headers = {
      [MCP_RUNNER_PROXY_METADATA_KEY]: {
        runnerId: "not-a-valid-uuid",
        transportMode: "Stdio",
      },
    };

    expect(() => {
      return ExternalMcpServerConnection.fromServer(server);
    }).toThrow(McpClientError);
  });

  test("McpClient delegates cleanly when constructed with proxyClient", async () => {
    const proxyClient: McpRunnerProxyClient = buildProxyClient();
    const mcpClient: McpClient = new McpClient({
      url: "http://10.10.0.25:8080/mcp",
      getSignInHeaders: async () => {
        return {};
      },
      getSecretValues: () => {
        return [];
      },
      clientInfo: { name: "oneuptime-ai", version: "1.0.0" },
      userAgent: "test",
      proxyClient,
    });

    const handshake: McpServerHandshake = await mcpClient.connect();
    expect(handshake.serverName).toBe("internal-k8s-mcp");
    const tools: McpToolList = await mcpClient.listTools();
    expect(tools.tools).toHaveLength(1);
    const res: JSONObject = await mcpClient.callTool({
      name: "list_pods",
      arguments: { namespace: "default" },
    });
    expect(res["content"]).toEqual([{ type: "text", text: "pod-1 Running" }]);
    await mcpClient.ping();
    await mcpClient.close();
  });
});

describe("RunnerJobService.enqueueMcpProxyJob — server chokepoint", () => {
  const validReq: McpProxyRequest = {
    version: 1,
    requestId: "req-enqueue-1",
    serverId: SERVER_ID.toString(),
    transportMode: McpProxyTransportMode.PrivateHttp,
    operation: McpProxyOperation.Initialize,
    timeoutMs: 15_000,
    maxResponseBytes: 65_536,
    http: {
      url: "http://10.0.1.5:8080/mcp",
      allowPrivateNetwork: true,
    },
  };

  test("enqueues bounded McpProxy job with runsOnGlobalRunner=false for project Runner", async () => {
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_A,
      enableAi: true,
    } as never);
    jest.spyOn(RunnerService, "findOneBy").mockResolvedValue({
      id: RUNNER_ID,
      projectId: PROJECT_A,
      isGlobalRunner: false,
      name: "vpc-runner",
      canRunRunbooks: true,
    } as Runner);
    const createSpy: SpyInstance<typeof RunnerJobService.create> = jest
      .spyOn(RunnerJobService, "create")
      .mockImplementation(async (args: { data: RunnerJob }) => {
        args.data._id = ObjectID.generate().toString();
        return args.data;
      });

    const row: RunnerJob = await RunnerJobService.enqueueMcpProxyJob({
      projectId: PROJECT_A,
      targetAgentId: RUNNER_ID,
      request: validReq,
      timeoutInMs: 15_000,
    });

    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(row.stepType).toBe(RunbookStepType.McpProxy);
    expect(row.runsOnGlobalRunner).toBe(false);
    expect(row.script).toBe("");
    expect(row.targetAgentId?.toString()).toBe(RUNNER_ID.toString());
    expect(row.projectId?.toString()).toBe(PROJECT_A.toString());
  });

  test("refuses Global Runner, cross-tenant Runner, and Project.enableAi=false", async () => {
    const createSpy: SpyInstance<typeof RunnerJobService.create> = jest.spyOn(
      RunnerJobService,
      "create",
    );

    // Project.enableAi off -> refused
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_A,
      enableAi: false,
    } as never);
    await expect(
      RunnerJobService.enqueueMcpProxyJob({
        projectId: PROJECT_A,
        targetAgentId: RUNNER_ID,
        request: validReq,
        timeoutInMs: 15_000,
      }),
    ).rejects.toBeInstanceOf(BadDataException);

    // Enable AI on, but target Runner is a Global Runner -> refused!
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_A,
      enableAi: true,
    } as never);
    jest.spyOn(RunnerService, "findOneBy").mockResolvedValue({
      id: RUNNER_ID,
      projectId: undefined,
      isGlobalRunner: true,
      name: "global-runner-1",
      canRunRunbooks: true,
    } as unknown as Runner);
    await expect(
      RunnerJobService.enqueueMcpProxyJob({
        projectId: PROJECT_A,
        targetAgentId: RUNNER_ID,
        request: validReq,
        timeoutInMs: 15_000,
      }),
    ).rejects.toThrow(/Global Runners cannot proxy/);

    // Target Runner belongs to another project -> refused!
    jest.spyOn(RunnerService, "findOneBy").mockResolvedValue({
      id: RUNNER_ID,
      projectId: PROJECT_B,
      isGlobalRunner: false,
      name: "other-project-runner",
      canRunRunbooks: true,
    } as Runner);
    await expect(
      RunnerJobService.enqueueMcpProxyJob({
        projectId: PROJECT_A,
        targetAgentId: RUNNER_ID,
        request: validReq,
        timeoutInMs: 15_000,
      }),
    ).rejects.toThrow(/does not belong to this project/);

    expect(createSpy).not.toHaveBeenCalled();
  });
});
