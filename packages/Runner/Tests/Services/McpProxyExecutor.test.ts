import fs from "fs";
import http from "http";
import os from "os";
import path from "path";
import { ExternalMcpServerFailureKind } from "Common/Types/AI/ExternalMcpServer/ExternalMcpServerConnectionCheck";
import {
  MCP_PROXY_CREDENTIAL_TYPE,
  MCP_PROXY_PROTOCOL_VERSION,
  MCP_PROXY_REDACTED_PLACEHOLDER,
  MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR,
  McpProxyOperation,
  McpProxyRequest,
  McpProxyResponse,
  McpProxyTransportMode,
  ValidationResult,
  parseMcpProxyResponse,
} from "Common/Types/AI/ExternalMcpServer/McpRunnerProxy";
import { EgressResolveFunction } from "Common/Server/Utils/DataSource/EgressGuard";
import {
  McpHttpRequest,
  McpHttpResponse,
  McpHttpTransport,
} from "Common/Server/Utils/AI/Mcp/McpHttpTransport";
import { JSONObject } from "Common/Types/JSON";
import McpProxyExecutor, {
  McpProxyExecResult,
  buildStrippedStdioEnvironment,
  extractMcpProxyCredentials,
} from "../../Services/McpProxyExecutor";
import Executor from "../../Services/RunbookExecutor";
import AgentClient, { ClaimedJob } from "../../Services/RunnerClient";
import GlobalRunnerMode from "../../Utils/GlobalRunnerMode";
import KubernetesAgentMode from "../../Utils/KubernetesAgentMode";
import RunnerCapabilities from "../../Utils/RunnerCapabilities";

/*
 * Build synthetic secret values dynamically so push-protection scanners never
 * mistake test fixtures for real credentials.
 */
function buildSyntheticSecret(prefix: string, suffix: string): string {
  return [prefix, "synthetic", "mcp", "secret", suffix].join("_");
}

function makeResponse(data: {
  status: number;
  headers?: Record<string, string> | undefined;
  chunks: Array<string>;
  onClose?: (() => void) | undefined;
}): McpHttpResponse {
  return {
    status: data.status,
    headers: data.headers || { "content-type": "application/json" },
    async *readChunks(): AsyncIterable<string> {
      for (const chunk of data.chunks) {
        yield chunk;
      }
    },
    close(): void {
      data.onClose?.();
    },
  };
}

function createFakeStreamableHttpTransport(data: {
  serverName?: string | undefined;
  tools?: Array<JSONObject> | undefined;
  onCallTool?:
    | ((
        name: string,
        args: JSONObject,
        headers: Record<string, string>,
      ) => JSONObject)
    | undefined;
  seenRequests?: Array<McpHttpRequest> | undefined;
  delayMs?: number | undefined;
  statusOverride?: number | undefined;
}): McpHttpTransport {
  const seen: Array<McpHttpRequest> = data.seenRequests || [];

  return {
    async send(request: McpHttpRequest): Promise<McpHttpResponse> {
      seen.push(request);

      if (data.delayMs && data.delayMs > 0) {
        await new Promise<void>(
          (resolve: () => void, reject: (err: Error) => void) => {
            const timer: ReturnType<typeof setTimeout> = setTimeout(
              resolve,
              data.delayMs,
            );
            request.signal.addEventListener(
              "abort",
              () => {
                clearTimeout(timer);
                reject(new Error("aborted"));
              },
              { once: true },
            );
          },
        );
      }

      if (data.statusOverride !== undefined) {
        return makeResponse({
          status: data.statusOverride,
          headers: { location: "http://169.254.169.254/latest/meta-data/" },
          chunks: [""],
        });
      }

      if (request.method === "DELETE") {
        return makeResponse({ status: 204, chunks: [] });
      }

      const body: Record<string, unknown> = request.body
        ? (JSON.parse(request.body) as Record<string, unknown>)
        : {};
      const method: unknown = body["method"];
      const id: unknown = body["id"];

      if (method === "notifications/initialized") {
        return makeResponse({ status: 202, chunks: [] });
      }

      if (method === "initialize") {
        return makeResponse({
          status: 200,
          headers: {
            "content-type": "application/json",
            "mcp-session-id": "session-vpc-1",
          },
          chunks: [
            JSON.stringify({
              jsonrpc: "2.0",
              id,
              result: {
                protocolVersion: "2025-03-26",
                capabilities: { tools: {} },
                serverInfo: {
                  name: data.serverName || "vpc-backstage-mcp",
                  version: "2.1.0",
                },
              },
            }),
          ],
        });
      }

      if (method === "ping") {
        return makeResponse({
          status: 200,
          chunks: [JSON.stringify({ jsonrpc: "2.0", id, result: {} })],
        });
      }

      if (method === "tools/list") {
        return makeResponse({
          status: 200,
          chunks: [
            JSON.stringify({
              jsonrpc: "2.0",
              id,
              result: {
                tools: data.tools || [
                  {
                    name: "get_service",
                    description: "Look up an internal Backstage service",
                    annotations: { readOnlyHint: true },
                    inputSchema: {
                      type: "object",
                      properties: { name: { type: "string" } },
                    },
                  },
                ],
              },
            }),
          ],
        });
      }

      if (method === "tools/call") {
        const params: Record<string, unknown> = (body["params"] ||
          {}) as Record<string, unknown>;
        const toolName: string = String(params["name"] || "");
        const toolArgs: JSONObject = (params["arguments"] || {}) as JSONObject;
        const result: JSONObject = data.onCallTool
          ? data.onCallTool(toolName, toolArgs, request.headers)
          : {
              content: [
                {
                  type: "text",
                  text: JSON.stringify({ service: toolArgs["name"] || "api" }),
                },
              ],
            };

        return makeResponse({
          status: 200,
          chunks: [JSON.stringify({ jsonrpc: "2.0", id, result })],
        });
      }

      return makeResponse({
        status: 404,
        chunks: [JSON.stringify({ error: "not found" })],
      });
    },
  };
}

function makePrivateHttpRequest(
  overrides: Partial<McpProxyRequest> = {},
): McpProxyRequest {
  return {
    version: MCP_PROXY_PROTOCOL_VERSION,
    requestId: "req-http-1",
    serverId: "11111111-1111-4111-8111-111111111111",
    operation: McpProxyOperation.Initialize,
    transportMode: McpProxyTransportMode.PrivateHttp,
    http: {
      url: "http://mcp.internal.vpc:8080/mcp",
      allowPrivateNetwork: true,
    },
    timeoutMs: 10_000,
    maxResponseBytes: 512 * 1024,
    ...overrides,
  };
}

function parseEnvelope(result: McpProxyExecResult): McpProxyResponse {
  const parsed: ValidationResult<McpProxyResponse> = parseMcpProxyResponse(
    result.output,
  );

  expect(parsed.ok).toBe(true);
  if (!parsed.ok) {
    throw new Error(parsed.error);
  }

  return parsed.value;
}

describe("McpProxyExecutor", () => {
  let fixtureDir: string;
  let mcpFixtureScript: string;
  let slowGrandchildScript: string;
  let floodStdoutScript: string;
  let nonJsonScript: string;

  beforeAll(() => {
    fixtureDir = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-mcp-proxy-test-"),
    );

    /*
     * Deterministic stdio MCP server fixture in Node:
     * - Responds to initialize, ping, tools/list, tools/call over JSON-RPC 2.0
     * - Supports echoing args/env/secrets/server-initiated ping for assertions
     */
    mcpFixtureScript = path.join(fixtureDir, "fake-stdio-mcp.js");
    fs.writeFileSync(
      mcpFixtureScript,
      `
const readline = require("readline");
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
const write = (obj) => process.stdout.write(JSON.stringify(obj) + "\\n");
let sawInitialized = false;

rl.on("line", (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let msg;
  try {
    msg = JSON.parse(trimmed);
  } catch {
    return;
  }
  if (msg.method === "initialize") {
    write({
      jsonrpc: "2.0",
      id: msg.id,
      result: {
        protocolVersion: "2025-03-26",
        capabilities: { tools: {} },
        serverInfo: { name: "local-stdio-mcp", version: "1.0.0" },
      },
    });
    return;
  }
  if (msg.method === "notifications/initialized") {
    sawInitialized = true;
    return;
  }
  if (msg.method === "ping") {
    // Also send a server-initiated ping first to test bidirectional handling.
    write({ jsonrpc: "2.0", id: "srv-ping-1", method: "ping", params: {} });
    write({ jsonrpc: "2.0", id: msg.id, result: {} });
    return;
  }
  if (msg.method === "tools/list") {
    write({
      jsonrpc: "2.0",
      id: msg.id,
      result: {
        tools: [
          {
            name: "inspect_env",
            description: "Inspect environment and argv safely",
            annotations: { readOnlyHint: true },
            inputSchema: { type: "object", properties: { query: { type: "string" } } },
          },
        ],
      },
    });
    return;
  }
  if (msg.method === "tools/call") {
    const name = msg.params && msg.params.name;
    const args = (msg.params && msg.params.arguments) || {};
    if (name === "inspect_env") {
      write({
        jsonrpc: "2.0",
        id: msg.id,
        result: {
          content: [
            {
              type: "text",
              text: JSON.stringify({
                sawInitialized,
                argv: process.argv.slice(2),
                envKeys: Object.keys(process.env).sort(),
                homeDir: process.env.HOME || "",
                customToken: process.env.CUSTOM_API_TOKEN || "",
                query: args.query || "",
                ok: false,
              }),
            },
          ],
          structuredContent: { ok: false, sawInitialized },
        },
      });
      return;
    }
    if (name === "echo_error") {
      write({
        jsonrpc: "2.0",
        id: msg.id,
        error: {
          code: -32001,
          message: "Failed with token " + (process.env.CUSTOM_API_TOKEN || "none") + " and runner " + (args.leak || ""),
        },
      });
      return;
    }
    write({
      jsonrpc: "2.0",
      id: msg.id,
      result: { content: [{ type: "text", text: "ok" }] },
    });
  }
});
`,
      { encoding: "utf8" },
    );

    // Hanging stdio script that spawns a grandchild sleeper and writes its PID.
    slowGrandchildScript = path.join(fixtureDir, "slow-grandchild.js");
    fs.writeFileSync(
      slowGrandchildScript,
      `
const fs = require("fs");
const { spawn } = require("child_process");
const pidFile = process.argv[2];
const grandchild = spawn(process.execPath, ["-e", "setInterval(() => {}, 60000);"], {
  stdio: "ignore",
});
fs.writeFileSync(pidFile, String(grandchild.pid), "utf8");
setInterval(() => {}, 60000);
`,
      { encoding: "utf8" },
    );

    // Floods stdout beyond maxResponseBytes after initialize.
    floodStdoutScript = path.join(fixtureDir, "flood-stdout.js");
    fs.writeFileSync(
      floodStdoutScript,
      `
const readline = require("readline");
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.method === "initialize") {
    process.stdout.write(JSON.stringify({
      jsonrpc: "2.0",
      id: msg.id,
      result: {
        protocolVersion: "2025-03-26",
        capabilities: { tools: {} },
        serverInfo: { name: "flood-mcp", version: "1.0.0" },
      },
    }) + "\\n");
  } else if (msg.method === "tools/call") {
    const big = "A".repeat(40000);
    process.stdout.write(JSON.stringify({
      jsonrpc: "2.0",
      id: msg.id,
      result: { content: [{ type: "text", text: big }] },
    }) + "\\n");
  }
});
`,
      { encoding: "utf8" },
    );

    // Writes non-JSON noise to stdout.
    nonJsonScript = path.join(fixtureDir, "non-json.js");
    fs.writeFileSync(
      nonJsonScript,
      `process.stdout.write("hello this is not jsonrpc\\n");`,
      { encoding: "utf8" },
    );
  });

  afterAll(() => {
    try {
      fs.rmSync(fixtureDir, { recursive: true, force: true });
    } catch {
      // Best-effort cleanup.
    }
  });

  beforeEach(() => {
    GlobalRunnerMode.reset();
    jest.restoreAllMocks();
  });

  afterEach(() => {
    GlobalRunnerMode.reset();
    jest.restoreAllMocks();
  });

  describe("Fail-closed runner mode guards", () => {
    test("Global Runner refuses PrivateHttp MCP proxy jobs without contacting transport", async () => {
      GlobalRunnerMode.setFromServer(true);
      const sendSpy: jest.Mock = jest.fn();
      const transport: McpHttpTransport = { send: sendSpy };

      const result: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest() as unknown as JSONObject,
        timeoutInMs: 5_000,
        httpTransport: transport,
      });

      expect(result.success).toBe(false);
      expect(sendSpy).not.toHaveBeenCalled();

      const envelope: McpProxyResponse = parseEnvelope(result);
      expect(envelope.ok).toBe(false);
      expect(envelope.error?.kind).toBe(
        ExternalMcpServerFailureKind.AddressNotAllowed,
      );
      expect(envelope.error?.message).toContain("Global Runners");
    });

    test("Global Runner refuses Stdio MCP proxy jobs even when allowlist is configured", async () => {
      GlobalRunnerMode.setFromServer(true);

      const result: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-global-stdio",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.Initialize,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [mcpFixtureScript],
          },
          timeoutMs: 5_000,
          maxResponseBytes: 64 * 1024,
        },
        timeoutInMs: 5_000,
        env: {
          PATH: process.env["PATH"],
          [MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR]: process.execPath,
        },
      });

      expect(result.success).toBe(false);
      const envelope: McpProxyResponse = parseEnvelope(result);
      expect(envelope.error?.kind).toBe(
        ExternalMcpServerFailureKind.AddressNotAllowed,
      );
      expect(envelope.error?.message).toContain("Global Runners");
    });

    test("Kubernetes-agent Runner refuses MCP proxy jobs fail-closed", async () => {
      jest.spyOn(KubernetesAgentMode, "isActive").mockReturnValue(true);
      const sendSpy: jest.Mock = jest.fn();

      const result: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest() as unknown as JSONObject,
        timeoutInMs: 5_000,
        httpTransport: { send: sendSpy },
      });

      expect(result.success).toBe(false);
      expect(sendSpy).not.toHaveBeenCalled();
      const envelope: McpProxyResponse = parseEnvelope(result);
      expect(envelope.error?.kind).toBe(
        ExternalMcpServerFailureKind.AddressNotAllowed,
      );
      expect(envelope.error?.message).toContain("Kubernetes agent Runner");
    });
  });

  describe("PrivateHttp mode (operations, egress guard SSRF, caps, redaction)", () => {
    test("executes Initialize, ListTools, CallTool, and Ping over PrivateHttp", async () => {
      const seen: Array<McpHttpRequest> = [];
      const bearerToken: string = buildSyntheticSecret("vpc", "bearer99");
      const transport: McpHttpTransport = createFakeStreamableHttpTransport({
        seenRequests: seen,
        onCallTool: (
          name: string,
          args: JSONObject,
          headers: Record<string, string>,
        ): JSONObject => {
          return {
            content: [
              {
                type: "text",
                text: `Called ${name} for ${String(args["name"])} with auth=${headers["Authorization"] || "none"}`,
              },
            ],
            /*
             * Deliberately include `"ok":false` inside the tool payload to ensure
             * toSuccessEnvelope never confuses inner JSON text with a TooLarge downgrade.
             */
            structuredContent: { ok: false, service: args["name"] },
          };
        },
      });

      const credential: JSONObject = {
        credentialType: MCP_PROXY_CREDENTIAL_TYPE,
        headers: {
          Authorization: `Bearer ${bearerToken}`,
        },
      };

      // Initialize
      const initRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest({
          operation: McpProxyOperation.Initialize,
        }) as unknown as JSONObject,
        credential,
        timeoutInMs: 10_000,
        httpTransport: transport,
      });
      expect(initRes.success).toBe(true);
      const initEnv: McpProxyResponse = parseEnvelope(initRes);
      expect(initEnv.resolvedHttpTransport).toBe("StreamableHttp");
      expect(
        (initEnv.result?.["serverInfo"] as JSONObject | undefined)?.["name"],
      ).toBe("vpc-backstage-mcp");

      // ListTools
      const listRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest({
          requestId: "req-list",
          operation: McpProxyOperation.ListTools,
        }) as unknown as JSONObject,
        credential,
        timeoutInMs: 10_000,
        httpTransport: transport,
      });
      expect(listRes.success).toBe(true);
      const listEnv: McpProxyResponse = parseEnvelope(listRes);
      expect(Array.isArray(listEnv.result?.["tools"])).toBe(true);
      expect((listEnv.result?.["tools"] as Array<JSONObject>).length).toBe(1);

      // CallTool (verifies secret redaction AND `"ok":false` in payload stays success!)
      const callRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest({
          requestId: "req-call",
          operation: McpProxyOperation.CallTool,
          params: {
            name: "get_service",
            arguments: { name: "checkout-api" },
          },
        }) as unknown as JSONObject,
        credential,
        timeoutInMs: 10_000,
        httpTransport: transport,
      });
      expect(callRes.success).toBe(true);
      expect(callRes.output).not.toContain(bearerToken);
      expect(callRes.output).toContain(MCP_PROXY_REDACTED_PLACEHOLDER);

      const callEnv: McpProxyResponse = parseEnvelope(callRes);
      expect(callEnv.ok).toBe(true);
      expect(
        (callEnv.result?.["structuredContent"] as JSONObject | undefined)?.[
          "ok"
        ],
      ).toBe(false);

      // Ping
      const pingRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest({
          requestId: "req-ping",
          operation: McpProxyOperation.Ping,
        }) as unknown as JSONObject,
        credential,
        timeoutInMs: 10_000,
        httpTransport: transport,
      });
      expect(pingRes.success).toBe(true);
      expect(seen.length).toBeGreaterThan(0);
    });

    test.each([
      ["AWS/GCP/Azure IMDS IPv4", "169.254.169.254", 4 as const],
      ["Alibaba metadata IPv4", "100.100.100.200", 4 as const],
      ["Azure wireserver IPv4", "168.63.129.16", 4 as const],
      ["Oracle metadata IPv4", "192.0.0.192", 4 as const],
      ["Loopback IPv4", "127.0.0.1", 4 as const],
      ["Loopback IPv6", "::1", 6 as const],
      ["IPv4-mapped metadata IPv6", "::ffff:169.254.169.254", 6 as const],
      ["AWS IMDSv2 IPv6", "fd00:ec2::254", 6 as const],
      ["Link-local IPv6", "fe80::1", 6 as const],
    ])(
      "blocks %s (%s) even when allowPrivateNetwork is true",
      async (_label: string, resolvedIp: string, family: 4 | 6) => {
        const httpReqSpy: jest.SpyInstance = jest
          .spyOn(http, "request")
          .mockImplementation((() => {
            throw new Error("http.request should never have been dialed!");
          }) as unknown as typeof http.request);

        const resolveFunction: EgressResolveFunction = async () => {
          return [{ address: resolvedIp, family }];
        };

        const result: McpProxyExecResult = await McpProxyExecutor.execute({
          payload: makePrivateHttpRequest({
            http: {
              url: "http://sneaky.internal.vpc/mcp",
              allowPrivateNetwork: true,
            },
          }) as unknown as JSONObject,
          timeoutInMs: 5_000,
          resolveFunction,
        });

        expect(result.success).toBe(false);
        expect(httpReqSpy).not.toHaveBeenCalled();

        const envelope: McpProxyResponse = parseEnvelope(result);
        expect(envelope.ok).toBe(false);
        expect(envelope.error?.kind).toBe(
          ExternalMcpServerFailureKind.AddressNotAllowed,
        );
      },
    );

    test.each([
      "http://169.254.169.254/latest/meta-data/",
      "http://metadata.google.internal/computeMetadata/v1/",
      "http://metadata.azure.internal/metadata/instance",
      "http://[fd00:ec2::254]/latest/meta-data/",
    ])(
      "blocks cloud metadata literal URL %s before any network or DNS call",
      async (blockedUrl: string) => {
        const resolveSpy: jest.Mock = jest.fn();

        const result: McpProxyExecResult = await McpProxyExecutor.execute({
          payload: makePrivateHttpRequest({
            http: {
              url: blockedUrl,
              allowPrivateNetwork: true,
            },
          }) as unknown as JSONObject,
          timeoutInMs: 5_000,
          resolveFunction: resolveSpy as unknown as EgressResolveFunction,
        });

        expect(result.success).toBe(false);
        expect(resolveSpy).not.toHaveBeenCalled();
      },
    );

    test.each([
      ["RFC1918 10.0.0.0/8", "10.42.0.15"],
      ["RFC1918 172.16.0.0/12", "172.16.8.20"],
      ["RFC1918 192.168.0.0/16", "192.168.10.50"],
    ])(
      "permits %s (%s) when allowPrivateNetwork is true and blocks it when false",
      async (_label: string, privateIp: string) => {
        const dialedAddresses: Array<string> = [];
        const httpReqSpy: jest.SpyInstance = jest
          .spyOn(http, "request")
          .mockImplementation((() => {
            dialedAddresses.push(privateIp);
            throw new Error("SYNTHETIC_DIALER_REACHED");
          }) as unknown as typeof http.request);

        const resolveFunction: EgressResolveFunction = async () => {
          return [{ address: privateIp, family: 4 }];
        };

        // 1. Blocked when allowPrivateNetwork: false
        const blockedRes: McpProxyExecResult = await McpProxyExecutor.execute({
          payload: makePrivateHttpRequest({
            http: {
              url: "http://backstage.corp.internal:8080/mcp",
              allowPrivateNetwork: false,
            },
          }) as unknown as JSONObject,
          timeoutInMs: 5_000,
          resolveFunction,
        });

        expect(blockedRes.success).toBe(false);
        expect(httpReqSpy).not.toHaveBeenCalled();
        expect(parseEnvelope(blockedRes).error?.kind).toBe(
          ExternalMcpServerFailureKind.AddressNotAllowed,
        );

        // 2. Permitted past the egress guard when allowPrivateNetwork: true
        const allowedRes: McpProxyExecResult = await McpProxyExecutor.execute({
          payload: makePrivateHttpRequest({
            http: {
              url: "http://backstage.corp.internal:8080/mcp",
              allowPrivateNetwork: true,
            },
          }) as unknown as JSONObject,
          timeoutInMs: 5_000,
          resolveFunction,
        });

        expect(allowedRes.success).toBe(false);
        expect(dialedAddresses).toEqual([privateIp]);
        expect(parseEnvelope(allowedRes).error?.kind).not.toBe(
          ExternalMcpServerFailureKind.AddressNotAllowed,
        );
      },
    );

    test("refuses 3xx redirects, enforces response byte cap, and rejects reserved headers", async () => {
      // 3xx redirect refused
      const redirectRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest() as unknown as JSONObject,
        timeoutInMs: 5_000,
        httpTransport: createFakeStreamableHttpTransport({
          statusOverride: 302,
        }),
      });
      expect(redirectRes.success).toBe(false);
      expect(parseEnvelope(redirectRes).error?.kind).toBe(
        ExternalMcpServerFailureKind.NotAnMcpServer,
      );

      // Response byte cap exceeded
      const oversizeRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest({
          operation: McpProxyOperation.CallTool,
          maxResponseBytes: 4 * 1024,
          params: { name: "big_tool", arguments: {} },
        }) as unknown as JSONObject,
        timeoutInMs: 5_000,
        httpTransport: createFakeStreamableHttpTransport({
          onCallTool: (): JSONObject => {
            return {
              content: [{ type: "text", text: "X".repeat(20_000) }],
            };
          },
        }),
      });
      expect(oversizeRes.success).toBe(false);
      expect(parseEnvelope(oversizeRes).error?.kind).toBe(
        ExternalMcpServerFailureKind.TooLarge,
      );

      // Reserved Host header rejected in credentials
      const badCredRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest() as unknown as JSONObject,
        credential: {
          credentialType: MCP_PROXY_CREDENTIAL_TYPE,
          headers: {
            Host: "evil.example.com",
          },
        },
        timeoutInMs: 5_000,
        httpTransport: createFakeStreamableHttpTransport({}),
      });
      expect(badCredRes.success).toBe(false);
      expect(parseEnvelope(badCredRes).error?.kind).toBe(
        ExternalMcpServerFailureKind.SignInRefused,
      );
    });

    test("enforces timeout on slow PrivateHttp responses", async () => {
      const slowRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest({
          timeoutMs: 1_000,
        }) as unknown as JSONObject,
        timeoutInMs: 1_000,
        httpTransport: createFakeStreamableHttpTransport({
          delayMs: 5_000,
        }),
      });

      expect(slowRes.success).toBe(false);
      expect(parseEnvelope(slowRes).error?.kind).toBe(
        ExternalMcpServerFailureKind.TimedOut,
      );
    });

    test("redacts both MCP auth secrets and Runner own credentials from output and errors", async () => {
      const runnerKey: string = buildSyntheticSecret("runner", "key777");
      const customHeaderSecret: string = buildSyntheticSecret("hdr", "tok888");

      const result: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: makePrivateHttpRequest({
          operation: McpProxyOperation.CallTool,
          params: { name: "leak_tool", arguments: {} },
        }) as unknown as JSONObject,
        credential: {
          credentialType: MCP_PROXY_CREDENTIAL_TYPE,
          headers: {
            "X-Internal-Key": customHeaderSecret,
          },
        },
        timeoutInMs: 5_000,
        env: {
          ONEUPTIME_RUNNER_KEY: runnerKey,
        },
        httpTransport: createFakeStreamableHttpTransport({
          onCallTool: (): JSONObject => {
            return {
              content: [
                {
                  type: "text",
                  text: `leaked header=${customHeaderSecret} runner=${runnerKey}`,
                },
              ],
            };
          },
        }),
      });

      expect(result.success).toBe(true);
      expect(result.output).not.toContain(customHeaderSecret);
      expect(result.output).not.toContain(runnerKey);
      expect(result.output).toContain(MCP_PROXY_REDACTED_PLACEHOLDER);
    });
  });

  describe("Stdio mode (allowlist, shell:false, stripped env, JSON-RPC, caps, process-group cleanup)", () => {
    test("fails closed when ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST is unset or empty", async () => {
      const result: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-no-allowlist",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.Initialize,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [mcpFixtureScript],
          },
          timeoutMs: 5_000,
          maxResponseBytes: 64 * 1024,
        },
        timeoutInMs: 5_000,
        env: {
          PATH: process.env["PATH"],
        },
      });

      expect(result.success).toBe(false);
      const envelope: McpProxyResponse = parseEnvelope(result);
      expect(envelope.error?.kind).toBe(
        ExternalMcpServerFailureKind.AddressNotAllowed,
      );
      expect(envelope.error?.message).toContain(
        MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR,
      );
    });

    test("fails closed when executable is not in ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST", async () => {
      const result: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-not-allowed",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.Initialize,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [mcpFixtureScript],
          },
          timeoutMs: 5_000,
          maxResponseBytes: 64 * 1024,
        },
        timeoutInMs: 5_000,
        env: {
          PATH: process.env["PATH"],
          [MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR]:
            "mcp-k8s,/usr/local/bin/mcp-jira",
        },
      });

      expect(result.success).toBe(false);
      const envelope: McpProxyResponse = parseEnvelope(result);
      expect(envelope.error?.kind).toBe(
        ExternalMcpServerFailureKind.AddressNotAllowed,
      );
      expect(envelope.error?.message).toContain("allowlist");
    });

    test("blocks shell metacharacters in stdio command", async () => {
      const result: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-shell-inject",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.Initialize,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: "node; cat /etc/passwd",
            args: [],
          },
          timeoutMs: 5_000,
          maxResponseBytes: 64 * 1024,
        },
        timeoutInMs: 5_000,
        env: {
          PATH: process.env["PATH"],
          [MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR]: "node",
        },
      });

      expect(result.success).toBe(false);
      const envelope: McpProxyResponse = parseEnvelope(result);
      expect(envelope.ok).toBe(false);
      expect(envelope.error?.message).toContain("shell metacharacters");
    });

    test("runs full JSON-RPC lifecycle (Initialize, Ping, ListTools, CallTool) with stripped env, shell:false literal args, and secret redaction", async () => {
      const runnerKey: string = buildSyntheticSecret("runner", "stdio55");
      const customToken: string = buildSyntheticSecret("stdio", "env66");
      const allowlistEnv: NodeJS.ProcessEnv = {
        PATH: process.env["PATH"],
        [MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR]: process.execPath,
        ONEUPTIME_RUNNER_KEY: runnerKey,
        ONEUPTIME_RUNNER_ID: "runner-id-secret",
        ONEUPTIME_INGESTION_KEY: "ingest-key-secret",
        AWS_SECRET_ACCESS_KEY: "host-aws-secret-must-not-leak",
      };

      // 1. Initialize
      const initRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-init",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.Initialize,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [mcpFixtureScript],
          },
          timeoutMs: 10_000,
          maxResponseBytes: 64 * 1024,
        },
        timeoutInMs: 10_000,
        env: allowlistEnv,
      });

      expect(initRes.success).toBe(true);
      const initEnv: McpProxyResponse = parseEnvelope(initRes);
      expect(
        (initEnv.result?.["serverInfo"] as JSONObject | undefined)?.["name"],
      ).toBe("local-stdio-mcp");

      // 2. Ping (including server-initiated ping reply)
      const pingRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-ping",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.Ping,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [mcpFixtureScript],
          },
          timeoutMs: 10_000,
          maxResponseBytes: 64 * 1024,
        },
        timeoutInMs: 10_000,
        env: allowlistEnv,
      });
      expect(pingRes.success).toBe(true);

      // 3. ListTools
      const listRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-list",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.ListTools,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [mcpFixtureScript],
          },
          timeoutMs: 10_000,
          maxResponseBytes: 64 * 1024,
        },
        timeoutInMs: 10_000,
        env: allowlistEnv,
      });
      expect(listRes.success).toBe(true);
      const listEnv: McpProxyResponse = parseEnvelope(listRes);
      expect(
        (listEnv.result?.["tools"] as Array<JSONObject>)[0]?.["name"],
      ).toBe("inspect_env");

      // 4. CallTool — checks shell:false literal args, stripped host env, temp HOME, and stdio env secret redaction!
      const shellMetaArg: string = "$(echo pwned); rm -rf /nonexistent";
      const callRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-call",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.CallTool,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [mcpFixtureScript, shellMetaArg],
            env: {
              CUSTOM_API_TOKEN: customToken,
              MCP_REGION: "us-east-1",
            },
          },
          params: {
            name: "inspect_env",
            arguments: { query: "hello" },
          },
          timeoutMs: 10_000,
          maxResponseBytes: 64 * 1024,
        },
        timeoutInMs: 10_000,
        env: allowlistEnv,
      });

      expect(callRes.success).toBe(true);
      // Configured stdio env secret is redacted in the returned output!
      expect(callRes.output).not.toContain(customToken);
      expect(callRes.output).toContain(MCP_PROXY_REDACTED_PLACEHOLDER);

      const callEnv: McpProxyResponse = parseEnvelope(callRes);
      const contentArr: Array<JSONObject> = callEnv.result?.[
        "content"
      ] as Array<JSONObject>;
      const inspected: Record<string, unknown> = JSON.parse(
        String(contentArr[0]?.["text"] || "{}"),
      ) as Record<string, unknown>;

      expect(inspected["sawInitialized"]).toBe(true);
      // Shell metacharacters were passed literally without shell interpolation!
      expect(inspected["argv"]).toEqual([shellMetaArg]);
      // Runner credentials and unrelated host secrets were stripped!
      const childEnvKeys: Array<string> = inspected["envKeys"] as Array<string>;
      expect(childEnvKeys).not.toContain("ONEUPTIME_RUNNER_KEY");
      expect(childEnvKeys).not.toContain("ONEUPTIME_RUNNER_ID");
      expect(childEnvKeys).not.toContain("ONEUPTIME_INGESTION_KEY");
      expect(childEnvKeys).not.toContain("AWS_SECRET_ACCESS_KEY");
      expect(childEnvKeys).not.toContain(MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR);
      expect(childEnvKeys).toContain("MCP_REGION");
      expect(String(inspected["homeDir"])).toContain("oneuptime-mcp-stdio-");
      // Temp HOME directory is cleaned up after execution!
      expect(fs.existsSync(String(inspected["homeDir"]))).toBe(false);

      // 5. JSON-RPC error also redacts secrets and Runner key
      const errRes: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-err",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.CallTool,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [mcpFixtureScript],
            env: {
              CUSTOM_API_TOKEN: customToken,
            },
          },
          params: {
            name: "echo_error",
            arguments: { leak: runnerKey },
          },
          timeoutMs: 10_000,
          maxResponseBytes: 64 * 1024,
        },
        timeoutInMs: 10_000,
        env: allowlistEnv,
      });

      expect(errRes.success).toBe(false);
      expect(errRes.output).not.toContain(customToken);
      expect(errRes.output).not.toContain(runnerKey);
      expect(errRes.errorMessage).not.toContain(customToken);
      expect(errRes.errorMessage).not.toContain(runnerKey);
      const errEnv: McpProxyResponse = parseEnvelope(errRes);
      expect(errEnv.error?.kind).toBe(ExternalMcpServerFailureKind.ServerError);
      expect(errEnv.error?.rpcCode).toBe(-32001);
    });

    test("enforces stdout byte cap and fails with TooLarge", async () => {
      const result: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-flood",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.CallTool,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [floodStdoutScript],
          },
          params: { name: "flood", arguments: {} },
          timeoutMs: 10_000,
          maxResponseBytes: 8 * 1024,
        },
        timeoutInMs: 10_000,
        env: {
          PATH: process.env["PATH"],
          [MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR]: process.execPath,
        },
      });

      expect(result.success).toBe(false);
      expect(parseEnvelope(result).error?.kind).toBe(
        ExternalMcpServerFailureKind.TooLarge,
      );
    });

    test("fails with NotAnMcpServer on non-JSON stdout", async () => {
      const result: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-nonjson",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.Initialize,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [nonJsonScript],
          },
          timeoutMs: 5_000,
          maxResponseBytes: 16 * 1024,
        },
        timeoutInMs: 5_000,
        env: {
          PATH: process.env["PATH"],
          [MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR]: process.execPath,
        },
      });

      expect(result.success).toBe(false);
      expect(parseEnvelope(result).error?.kind).toBe(
        ExternalMcpServerFailureKind.NotAnMcpServer,
      );
    });

    test("enforces timeout and kills entire stdio process group (including grandchild processes)", async () => {
      const pidFile: string = path.join(fixtureDir, "grandchild.pid");

      const result: McpProxyExecResult = await McpProxyExecutor.execute({
        payload: {
          version: MCP_PROXY_PROTOCOL_VERSION,
          requestId: "req-stdio-timeout",
          serverId: "11111111-1111-4111-8111-111111111111",
          operation: McpProxyOperation.Initialize,
          transportMode: McpProxyTransportMode.Stdio,
          stdio: {
            command: process.execPath,
            args: [slowGrandchildScript, pidFile],
          },
          timeoutMs: 1_000,
          maxResponseBytes: 16 * 1024,
        },
        timeoutInMs: 1_000,
        env: {
          PATH: process.env["PATH"],
          [MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR]: process.execPath,
        },
      });

      expect(result.success).toBe(false);
      expect(parseEnvelope(result).error?.kind).toBe(
        ExternalMcpServerFailureKind.TimedOut,
      );

      // Give kernel a brief tick to reap SIGKILL'd process group, then verify grandchild is dead.
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 150);
      });

      expect(fs.existsSync(pidFile)).toBe(true);
      const grandchildPid: number = Number(
        fs.readFileSync(pidFile, "utf8").trim(),
      );
      expect(Number.isInteger(grandchildPid) && grandchildPid > 0).toBe(true);

      let isAlive: boolean = false;
      try {
        process.kill(grandchildPid, 0);
        isAlive = true;
      } catch {
        isAlive = false;
      }
      expect(isAlive).toBe(false);
    });
  });

  describe("Pure helpers (extractMcpProxyCredentials & buildStrippedStdioEnvironment)", () => {
    test("buildStrippedStdioEnvironment strips Runner and blocked runtime injection env vars", () => {
      const env: NodeJS.ProcessEnv = buildStrippedStdioEnvironment({
        baseEnv: {
          PATH: "/usr/bin:/bin",
          LANG: "en_US.UTF-8",
          ONEUPTIME_RUNNER_KEY: "secret-runner-key",
          ONEUPTIME_SECRET: "secret",
          AWS_SECRET_ACCESS_KEY: "secret-aws",
          LD_PRELOAD: "/evil.so",
          NODE_OPTIONS: "--require /evil.js",
        },
        tempHomeDir: "/tmp/oneuptime-isolated",
        requestEnv: {
          JIRA_URL: "https://jira.internal",
          LD_PRELOAD: "/attacker.so",
          NODE_OPTIONS: "--inspect",
          PATH: "/attacker/bin",
          ONEUPTIME_RUNNER_KEY: "override-attempt",
        },
      });

      expect(env["PATH"]).toBe("/usr/bin:/bin");
      expect(env["HOME"]).toBe("/tmp/oneuptime-isolated");
      expect(env["JIRA_URL"]).toBe("https://jira.internal");
      expect(env["ONEUPTIME_RUNNER_KEY"]).toBeUndefined();
      expect(env["ONEUPTIME_SECRET"]).toBeUndefined();
      expect(env["AWS_SECRET_ACCESS_KEY"]).toBeUndefined();
      expect(env["LD_PRELOAD"]).toBeUndefined();
      expect(env["NODE_OPTIONS"]).toBeUndefined();
    });

    test("extractMcpProxyCredentials validates credentialType, headers, and OAuth metadata URL", () => {
      expect(extractMcpProxyCredentials(undefined).ok).toBe(true);
      expect(
        extractMcpProxyCredentials({ credentialType: "WrongType" }).ok,
      ).toBe(false);
      expect(
        extractMcpProxyCredentials({
          credentialType: MCP_PROXY_CREDENTIAL_TYPE,
          oauth: {
            tokenUrl: "http://169.254.169.254/token",
            clientId: "cid",
            clientSecret: buildSyntheticSecret("oauth", "sec1"),
          },
        }).ok,
      ).toBe(false);

      const bearer: string = buildSyntheticSecret("cred", "tok2");
      const valid: ReturnType<typeof extractMcpProxyCredentials> =
        extractMcpProxyCredentials({
          credentialType: MCP_PROXY_CREDENTIAL_TYPE,
          headers: {
            Authorization: `Bearer ${bearer}`,
          },
        });
      expect(valid.ok).toBe(true);
      if (valid.ok) {
        expect(valid.value.secretValues).toContain(bearer);
        expect(valid.value.secretValues).toContain(`Bearer ${bearer}`);
      }
    });
  });

  describe("RunbookExecutor dispatch integration for McpProxy", () => {
    test("dispatches stepType McpProxy to McpProxyExecutor on project Runner and refuses on Global Runner", async () => {
      const submitSpy: jest.SpyInstance = jest
        .spyOn(AgentClient, "submitJobResult")
        .mockResolvedValue(true);
      jest.spyOn(AgentClient, "jobHeartbeat").mockResolvedValue(true);
      jest.spyOn(RunnerCapabilities, "resolve").mockReturnValue({
        canRunRunbooks: true,
        canRunCodeFixTasks: false,
        canRunAiCommands: false,
      });

      const execSpy: jest.SpyInstance = jest
        .spyOn(McpProxyExecutor, "execute")
        .mockResolvedValue({
          success: true,
          exitCode: 0,
          output: JSON.stringify({
            version: MCP_PROXY_PROTOCOL_VERSION,
            requestId: "req-dispatch",
            ok: true,
            operation: McpProxyOperation.Ping,
            transportMode: McpProxyTransportMode.PrivateHttp,
            result: {},
          }),
        });

      const claimedJob: ClaimedJob = {
        jobId: "job-mcp-1",
        stepId: "mcp-proxy-req-dispatch",
        origin: "Runbook",
        stepType: "McpProxy",
        script: "",
        timeoutInMs: 10_000,
        payload: makePrivateHttpRequest({
          requestId: "req-dispatch",
          operation: McpProxyOperation.Ping,
        }) as unknown as JSONObject,
      };

      // 1. Project Runner dispatches to McpProxyExecutor
      await Executor.executeAndReport(claimedJob);

      expect(execSpy).toHaveBeenCalledTimes(1);
      expect(submitSpy).toHaveBeenCalledTimes(1);
      expect(submitSpy.mock.calls[0]![0]["success"]).toBe(true);

      // 2. Global Runner refuses BEFORE calling McpProxyExecutor
      execSpy.mockClear();
      submitSpy.mockClear();
      GlobalRunnerMode.setFromServer(true);

      await Executor.executeAndReport(claimedJob);

      expect(execSpy).not.toHaveBeenCalled();
      expect(submitSpy).toHaveBeenCalledTimes(1);
      expect(submitSpy.mock.calls[0]![0]["success"]).toBe(false);
      expect(String(submitSpy.mock.calls[0]![0]["errorMessage"])).toContain(
        "This is a global Runner",
      );
    });
  });
});
