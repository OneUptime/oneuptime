import { ChildProcess, spawn } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import { JSONObject } from "Common/Types/JSON";
import ExternalMcpServerAuthType from "Common/Types/AI/ExternalMcpServer/ExternalMcpServerAuthType";
import { ExternalMcpServerFailureKind } from "Common/Types/AI/ExternalMcpServer/ExternalMcpServerConnectionCheck";
import {
  RESERVED_EXTERNAL_MCP_HEADER_NAMES,
  isValidExternalMcpHeaderName,
  isValidExternalMcpHeaderValue,
} from "Common/Types/AI/ExternalMcpServer/ExternalMcpServerSettingsCheck";
import {
  MCP_PROXY_CREDENTIAL_TYPE,
  MCP_PROXY_PROTOCOL_VERSION,
  MCP_PROXY_REDACTED_PLACEHOLDER,
  MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR,
  McpProxyErrorPayload,
  McpProxyOAuthCredentialPayload,
  McpProxyOperation,
  McpProxyRequest,
  McpProxyResponse,
  McpProxyStdioSpec,
  McpProxyTransportMode,
  ValidationResult,
  clampMcpProxyResponseBytes,
  clampMcpProxyTimeoutMs,
  isBlockedMcpStdioEnvName,
  isBlockedMetadataHostname,
  isMcpStdioCommandAllowed,
  parseMcpProxyResponse,
  parseMcpStdioAllowlist,
  redactJsonValueRecursively,
  redactSecretValuesInString,
  serializeMcpProxyResponse,
  validateMcpProxyHttpUrl,
  validateMcpProxyRequest,
} from "Common/Types/AI/ExternalMcpServer/McpRunnerProxy";
import { EgressResolveFunction } from "Common/Server/Utils/DataSource/EgressGuard";
import McpClient, {
  JSON_RPC_METHOD_NOT_FOUND,
  MCP_CLIENT_PROTOCOL_VERSION,
  McpServerHandshake,
} from "Common/Server/Utils/AI/Mcp/McpClient";
import McpClientError from "Common/Server/Utils/AI/Mcp/McpClientError";
import GuardedMcpHttpTransport, {
  McpHttpTransport,
} from "Common/Server/Utils/AI/Mcp/McpHttpTransport";
import McpSignIn from "Common/Server/Utils/AI/Mcp/McpSignIn";
import GlobalRunnerMode from "../Utils/GlobalRunnerMode";
import KubernetesAgentMode from "../Utils/KubernetesAgentMode";
import {
  getRunnerOwnCredentialValues,
  redactRunnerOwnCredentials,
} from "../Utils/RunnerCredentialRedaction";
import { isRunnerOwnEnvironmentName } from "../Utils/RunnerOwnEnvironment";

/*
 * RUNNER-SIDE EXECUTOR FOR `McpProxy` JOBS (issue #13206).
 *
 * Proxies one framed external MCP JSON-RPC operation (Initialize, ListTools,
 * CallTool, or Ping) inside the customer's network over either:
 *
 *   1. PrivateHttp: Streamable HTTP / HTTP+SSE via GuardedMcpHttpTransport.
 *      Permits RFC1918 private VPC targets when explicitly requested while
 *      ALWAYS blocking cloud metadata IPs (169.254.169.254, fd00:ec2::254,
 *      100.100.100.200, 168.63.129.16, 192.0.0.192), metadata hostnames,
 *      link-local, loopback, broadcast, multicast, and HTTP 3xx redirects.
 *
 *   2. Stdio: Spawns a strictly allowlisted executable (configured via
 *      ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST; unset/empty fails closed!) with
 *      `shell: false`, stripped environment, private temp HOME, JSON-RPC 2.0
 *      newline framing over stdin/stdout, strict stdout byte cap, and full
 *      process-group timeout & cleanup.
 *
 * Defense in depth: ALWAYS refuses execution on Global Runners and in-cluster
 * Kubernetes-agent Runners, and deep-redacts every auth header, OAuth secret,
 * stdio env value, and Runner credential from both output and error messages.
 */

export interface McpProxyExecResult {
  success: boolean;
  output: string;
  exitCode?: number | undefined;
  errorMessage?: string | undefined;
}

export interface McpProxyExecuteOptions {
  payload: JSONObject;
  credential?: JSONObject | undefined;
  timeoutInMs: number;
  // Injectable seams for unit testing without mutating global state.
  env?: NodeJS.ProcessEnv | undefined;
  httpTransport?: McpHttpTransport | undefined;
  resolveFunction?: EgressResolveFunction | undefined;
}

// Baseline safe OS environment variables forwarded to stdio MCP processes.
const SAFE_STDIO_BASE_ENV_NAMES: ReadonlyArray<string> = [
  "PATH",
  "LANG",
  "LC_ALL",
  "LC_CTYPE",
  "TZ",
  "TMPDIR",
  "TEMP",
  "TMP",
  "SYSTEMROOT",
];

const MAX_STDIO_STDERR_BYTES: number = 8 * 1024;
const STDIO_GRACEFUL_EXIT_WAIT_MS: number = 100;
const STDIO_SIGKILL_ESCALATION_MS: number = 200;

interface ParsedProxyCredentials {
  headers: Record<string, string>;
  oauth?: McpProxyOAuthCredentialPayload | undefined;
  secretValues: Array<string>;
}

interface JsonRpcMessage {
  jsonrpc?: unknown;
  id?: unknown;
  method?: unknown;
  params?: unknown;
  result?: unknown;
  error?: {
    code?: unknown;
    message?: unknown;
  };
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function extractTokenSubstrings(value: string): Array<string> {
  const tokens: Array<string> = [value];
  const trimmed: string = value.trim();

  if (trimmed.toLowerCase().startsWith("bearer ")) {
    const token: string = trimmed.slice(7).trim();

    if (token.length >= 4) {
      tokens.push(token);
    }
  } else if (trimmed.toLowerCase().startsWith("basic ")) {
    const token: string = trimmed.slice(6).trim();

    if (token.length >= 4) {
      tokens.push(token);
    }
  }

  return tokens;
}

export function extractMcpProxyCredentials(
  credential: unknown,
): ValidationResult<ParsedProxyCredentials> {
  if (credential === undefined || credential === null) {
    return {
      ok: true,
      value: {
        headers: {},
        secretValues: [],
      },
    };
  }

  if (!isPlainObject(credential)) {
    return { ok: false, error: "MCP proxy credential must be an object." };
  }

  if (credential["credentialType"] !== MCP_PROXY_CREDENTIAL_TYPE) {
    return {
      ok: false,
      error: "MCP proxy received an unrecognized credential type.",
    };
  }

  const headers: Record<string, string> = {};
  const secretValues: Array<string> = [];

  if (credential["headers"] !== undefined) {
    if (!isPlainObject(credential["headers"])) {
      return {
        ok: false,
        error: "MCP proxy credential headers must be an object.",
      };
    }

    for (const [rawName, rawValue] of Object.entries(credential["headers"])) {
      if (typeof rawValue !== "string") {
        continue;
      }

      const name: string = rawName.trim();
      const value: string = rawValue.trim();

      if (!name || !value) {
        continue;
      }

      if (
        !isValidExternalMcpHeaderName(name) ||
        RESERVED_EXTERNAL_MCP_HEADER_NAMES.includes(name.toLowerCase()) ||
        !isValidExternalMcpHeaderValue(value)
      ) {
        return {
          ok: false,
          error: `MCP proxy credential contained a disallowed or invalid header "${name.slice(0, 40)}".`,
        };
      }

      headers[name] = value;
      secretValues.push(...extractTokenSubstrings(value));
    }
  }

  let oauth: McpProxyOAuthCredentialPayload | undefined = undefined;

  if (credential["oauth"] !== undefined) {
    if (!isPlainObject(credential["oauth"])) {
      return {
        ok: false,
        error: "MCP proxy OAuth credential must be an object.",
      };
    }

    const tokenUrlCheck: ValidationResult<string> = validateMcpProxyHttpUrl(
      credential["oauth"]["tokenUrl"],
    );

    if (!tokenUrlCheck.ok) {
      return {
        ok: false,
        error: `MCP proxy OAuth tokenUrl is invalid: ${tokenUrlCheck.error}`,
      };
    }

    const clientId: unknown = credential["oauth"]["clientId"];
    const clientSecret: unknown = credential["oauth"]["clientSecret"];

    if (
      typeof clientId !== "string" ||
      !clientId.trim() ||
      typeof clientSecret !== "string" ||
      !clientSecret.trim()
    ) {
      return {
        ok: false,
        error: "MCP proxy OAuth credential requires clientId and clientSecret.",
      };
    }

    oauth = {
      tokenUrl: tokenUrlCheck.value,
      clientId: clientId.trim(),
      clientSecret: clientSecret.trim(),
      ...(typeof credential["oauth"]["scope"] === "string" &&
      credential["oauth"]["scope"].trim()
        ? { scope: credential["oauth"]["scope"].trim() }
        : {}),
      ...(typeof credential["oauth"]["audience"] === "string" &&
      credential["oauth"]["audience"].trim()
        ? { audience: credential["oauth"]["audience"].trim() }
        : {}),
    };

    secretValues.push(oauth.clientSecret);
  }

  return {
    ok: true,
    value: {
      headers,
      ...(oauth ? { oauth } : {}),
      secretValues,
    },
  };
}

/*
 * Builds the stripped environment handed to a stdio MCP child process:
 * only safe OS baseline variables, a private temporary HOME directory, and
 * validated non-blocked env entries from the request. Never leaks Runner
 * credentials or dynamic-linker / runtime injection variables.
 */
export function buildStrippedStdioEnvironment(data: {
  baseEnv: NodeJS.ProcessEnv;
  tempHomeDir: string;
  requestEnv?: Record<string, string> | undefined;
}): NodeJS.ProcessEnv {
  const childEnv: NodeJS.ProcessEnv = {};

  for (const name of SAFE_STDIO_BASE_ENV_NAMES) {
    const value: string | undefined = data.baseEnv[name];

    if (typeof value === "string") {
      childEnv[name] = value;
    }
  }

  childEnv["HOME"] = data.tempHomeDir;

  if (data.requestEnv) {
    for (const [key, value] of Object.entries(data.requestEnv)) {
      if (isBlockedMcpStdioEnvName(key) || isRunnerOwnEnvironmentName(key)) {
        continue;
      }

      childEnv[key] = value;
    }
  }

  return childEnv;
}

function killProcessGroup(
  child: ChildProcess,
  immediateKill: boolean = false,
): void {
  const pid: number | undefined = child.pid;

  if (pid === undefined || pid <= 0) {
    try {
      child.kill("SIGKILL");
    } catch {
      // Already exited.
    }
    return;
  }

  const sendSignal: (signal: NodeJS.Signals) => void = (
    signal: NodeJS.Signals,
  ): void => {
    if (process.platform !== "win32") {
      try {
        process.kill(-pid, signal);
      } catch {
        // Process group may already be gone; fall back to direct child kill.
      }
    }

    try {
      child.kill(signal);
    } catch {
      // Already exited.
    }
  };

  if (immediateKill) {
    sendSignal("SIGKILL");
    return;
  }

  sendSignal("SIGTERM");

  const escalation: ReturnType<typeof setTimeout> = setTimeout(() => {
    sendSignal("SIGKILL");
  }, STDIO_SIGKILL_ESCALATION_MS);

  if (typeof escalation.unref === "function") {
    escalation.unref();
  }
}

function toFailureEnvelope(data: {
  requestId: string;
  operation: McpProxyOperation;
  transportMode: McpProxyTransportMode;
  error: McpProxyErrorPayload;
  maxResponseBytes: number;
  durationMs: number;
  secretValues: ReadonlyArray<string>;
  env: NodeJS.ProcessEnv;
}): McpProxyExecResult {
  const safeMessage: string = redactRunnerOwnCredentials(
    redactSecretValuesInString(
      data.error.message,
      data.secretValues,
      MCP_PROXY_REDACTED_PLACEHOLDER,
    ),
    data.env,
  );

  const response: McpProxyResponse = {
    version: MCP_PROXY_PROTOCOL_VERSION,
    requestId: data.requestId,
    ok: false,
    operation: data.operation,
    transportMode: data.transportMode,
    error: {
      kind: data.error.kind,
      message: safeMessage,
      ...(data.error.status !== undefined ? { status: data.error.status } : {}),
      ...(data.error.rpcCode !== undefined
        ? { rpcCode: data.error.rpcCode }
        : {}),
    },
    durationMs: data.durationMs,
  };

  return {
    success: false,
    output: serializeMcpProxyResponse(response, data.maxResponseBytes),
    errorMessage: safeMessage,
  };
}

function toSuccessEnvelope(data: {
  requestId: string;
  operation: McpProxyOperation;
  transportMode: McpProxyTransportMode;
  resolvedHttpTransport?: "StreamableHttp" | "Sse" | undefined;
  result: JSONObject;
  maxResponseBytes: number;
  durationMs: number;
  secretValues: ReadonlyArray<string>;
  env: NodeJS.ProcessEnv;
}): McpProxyExecResult {
  const allSecrets: Array<string> = [
    ...data.secretValues,
    ...getRunnerOwnCredentialValues(data.env),
  ];
  const redactedResult: JSONObject = redactJsonValueRecursively(
    data.result,
    allSecrets,
    MCP_PROXY_REDACTED_PLACEHOLDER,
  );

  const response: McpProxyResponse = {
    version: MCP_PROXY_PROTOCOL_VERSION,
    requestId: data.requestId,
    ok: true,
    operation: data.operation,
    transportMode: data.transportMode,
    ...(data.resolvedHttpTransport
      ? { resolvedHttpTransport: data.resolvedHttpTransport }
      : {}),
    result: redactedResult,
    durationMs: data.durationMs,
  };

  const serialized: string = serializeMcpProxyResponse(
    response,
    data.maxResponseBytes,
  );

  // If serializeMcpProxyResponse downgraded to a TooLarge error envelope, reflect failure.
  const parsedSerialized: ValidationResult<McpProxyResponse> =
    parseMcpProxyResponse(serialized, data.maxResponseBytes);

  if (parsedSerialized.ok && !parsedSerialized.value.ok) {
    const fallbackMessage: string =
      parsedSerialized.value.error?.message ||
      `The MCP server sent more than ${Math.round(
        data.maxResponseBytes / 1024,
      )} KB in one answer, more than OneUptime reads.`;

    return {
      success: false,
      output: serialized,
      errorMessage: fallbackMessage,
    };
  }

  return {
    success: true,
    output: serialized,
    exitCode: 0,
  };
}

function toErrorPayload(error: unknown): McpProxyErrorPayload {
  if (error instanceof McpClientError) {
    return {
      kind: error.kind,
      message: error.message,
      ...(error.status !== undefined ? { status: error.status } : {}),
      ...(error.rpcCode !== undefined ? { rpcCode: error.rpcCode } : {}),
    };
  }

  return {
    kind: ExternalMcpServerFailureKind.Other,
    message: error instanceof Error ? error.message : String(error),
  };
}

function handshakeToJson(handshake: McpServerHandshake): JSONObject {
  const serverInfo: JSONObject = {};

  if (handshake.serverName) {
    serverInfo["name"] = handshake.serverName;
  }

  if (handshake.serverTitle) {
    serverInfo["title"] = handshake.serverTitle;
  }

  if (handshake.serverVersion) {
    serverInfo["version"] = handshake.serverVersion;
  }

  return {
    protocolVersion: handshake.protocolVersion,
    serverInfo,
    capabilities: handshake.offersTools ? { tools: {} } : {},
    ...(handshake.instructions ? { instructions: handshake.instructions } : {}),
  };
}

export default class McpProxyExecutor {
  public static async execute(
    options: McpProxyExecuteOptions,
  ): Promise<McpProxyExecResult> {
    const startedAtMs: number = Date.now();
    const env: NodeJS.ProcessEnv = options.env || process.env;

    const rawRequestId: string =
      isPlainObject(options.payload) &&
      typeof options.payload["requestId"] === "string" &&
      options.payload["requestId"].trim()
        ? options.payload["requestId"].trim().slice(0, 128)
        : "unknown";
    const fallbackOperation: McpProxyOperation =
      isPlainObject(options.payload) &&
      typeof options.payload["operation"] === "string" &&
      Object.values(McpProxyOperation).includes(
        options.payload["operation"] as McpProxyOperation,
      )
        ? (options.payload["operation"] as McpProxyOperation)
        : McpProxyOperation.Initialize;
    const fallbackTransport: McpProxyTransportMode =
      isPlainObject(options.payload) &&
      options.payload["transportMode"] === McpProxyTransportMode.Stdio
        ? McpProxyTransportMode.Stdio
        : McpProxyTransportMode.PrivateHttp;

    // 1. Fail-closed: NEVER execute MCP proxy jobs on a Global Runner.
    if (GlobalRunnerMode.isActive()) {
      return toFailureEnvelope({
        requestId: rawRequestId,
        operation: fallbackOperation,
        transportMode: fallbackTransport,
        error: {
          kind: ExternalMcpServerFailureKind.AddressNotAllowed,
          message:
            "Global Runners never execute MCP proxy jobs. Select one of your project's own Runners.",
        },
        maxResponseBytes: clampMcpProxyResponseBytes(undefined),
        durationMs: Date.now() - startedAtMs,
        secretValues: [],
        env,
      });
    }

    // 2. Fail-closed: NEVER execute MCP proxy jobs on an in-cluster k8s-agent Runner.
    if (KubernetesAgentMode.isActive()) {
      return toFailureEnvelope({
        requestId: rawRequestId,
        operation: fallbackOperation,
        transportMode: fallbackTransport,
        error: {
          kind: ExternalMcpServerFailureKind.AddressNotAllowed,
          message:
            "An in-cluster Kubernetes agent Runner cannot execute MCP proxy jobs.",
        },
        maxResponseBytes: clampMcpProxyResponseBytes(undefined),
        durationMs: Date.now() - startedAtMs,
        secretValues: [],
        env,
      });
    }

    // 3. Validate request envelope.
    const requestCheck: ValidationResult<McpProxyRequest> =
      validateMcpProxyRequest(options.payload);

    if (!requestCheck.ok) {
      return toFailureEnvelope({
        requestId: rawRequestId,
        operation: fallbackOperation,
        transportMode: fallbackTransport,
        error: {
          kind: ExternalMcpServerFailureKind.Other,
          message: requestCheck.error,
        },
        maxResponseBytes: clampMcpProxyResponseBytes(undefined),
        durationMs: Date.now() - startedAtMs,
        secretValues: [],
        env,
      });
    }

    const request: McpProxyRequest = requestCheck.value;
    const effectiveTimeoutMs: number = Math.min(
      request.timeoutMs,
      clampMcpProxyTimeoutMs(options.timeoutInMs, request.timeoutMs),
    );
    const maxResponseBytes: number = clampMcpProxyResponseBytes(
      request.maxResponseBytes,
    );

    // 4. Validate ephemeral credential payload.
    const credCheck: ValidationResult<ParsedProxyCredentials> =
      extractMcpProxyCredentials(options.credential);

    if (!credCheck.ok) {
      return toFailureEnvelope({
        requestId: request.requestId,
        operation: request.operation,
        transportMode: request.transportMode,
        error: {
          kind: ExternalMcpServerFailureKind.SignInRefused,
          message: credCheck.error,
        },
        maxResponseBytes,
        durationMs: Date.now() - startedAtMs,
        secretValues: [],
        env,
      });
    }

    const credentials: ParsedProxyCredentials = credCheck.value;
    const secretValues: Array<string> = [...credentials.secretValues];

    if (request.stdio?.env) {
      for (const val of Object.values(request.stdio.env)) {
        if (val.length >= 4) {
          secretValues.push(val);
        }
      }
    }

    try {
      if (request.transportMode === McpProxyTransportMode.PrivateHttp) {
        const httpOutcome: {
          result: JSONObject;
          resolvedHttpTransport: "StreamableHttp" | "Sse";
        } = await McpProxyExecutor.executePrivateHttp({
          request,
          credentials,
          timeoutMs: effectiveTimeoutMs,
          maxResponseBytes,
          secretValues,
          httpTransport: options.httpTransport,
          resolveFunction: options.resolveFunction,
        });

        return toSuccessEnvelope({
          requestId: request.requestId,
          operation: request.operation,
          transportMode: request.transportMode,
          resolvedHttpTransport: httpOutcome.resolvedHttpTransport,
          result: httpOutcome.result,
          maxResponseBytes,
          durationMs: Date.now() - startedAtMs,
          secretValues,
          env,
        });
      }

      const stdioResult: JSONObject = await McpProxyExecutor.executeStdio({
        request,
        timeoutMs: effectiveTimeoutMs,
        maxResponseBytes,
        env,
      });

      return toSuccessEnvelope({
        requestId: request.requestId,
        operation: request.operation,
        transportMode: request.transportMode,
        result: stdioResult,
        maxResponseBytes,
        durationMs: Date.now() - startedAtMs,
        secretValues,
        env,
      });
    } catch (error) {
      return toFailureEnvelope({
        requestId: request.requestId,
        operation: request.operation,
        transportMode: request.transportMode,
        error: toErrorPayload(error),
        maxResponseBytes,
        durationMs: Date.now() - startedAtMs,
        secretValues,
        env,
      });
    }
  }

  private static async executePrivateHttp(data: {
    request: McpProxyRequest;
    credentials: ParsedProxyCredentials;
    timeoutMs: number;
    maxResponseBytes: number;
    secretValues: Array<string>;
    httpTransport?: McpHttpTransport | undefined;
    resolveFunction?: EgressResolveFunction | undefined;
  }): Promise<{
    result: JSONObject;
    resolvedHttpTransport: "StreamableHttp" | "Sse";
  }> {
    const httpTarget: McpProxyRequest["http"] = data.request.http;

    if (!httpTarget) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: "PrivateHttp MCP proxy request is missing http target.",
      });
    }

    const parsedUrl: URL = new URL(httpTarget.url);

    if (isBlockedMetadataHostname(parsedUrl.hostname)) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.AddressNotAllowed,
        message:
          "Private HTTP MCP target URL points to a blocked cloud metadata host.",
      });
    }

    /*
     * GuardedMcpHttpTransport uses DataSourceEgressGuard.assertUrlAllowedAndPin:
     *   - ALWAYS blocks cloud metadata IPs (169.254.169.254, 169.254.0.0/16,
     *     100.100.100.200, 168.63.129.16, 192.0.0.192, fd00:ec2::/32,
     *     fd20:ce::254, IPv4-mapped/NAT64 equivalents), loopback (127.0.0.0/8,
     *     ::1), link-local (fe80::/10), unspecified, multicast, and broadcast.
     *   - Permits RFC1918 / ULA private VPC targets ONLY when
     *     httpTarget.allowPrivateNetwork is explicitly true.
     *   - Pins resolved IPs to eliminate DNS rebinding and rejects 3xx redirects.
     */
    const transport: McpHttpTransport =
      data.httpTransport ||
      new GuardedMcpHttpTransport({
        egressOptions: {
          blockPrivateAddresses: !httpTarget.allowPrivateNetwork,
          targetLabel: "Private MCP server",
          ...(data.resolveFunction
            ? { resolveFunction: data.resolveFunction }
            : {}),
        },
      });

    let oauthSignIn: McpSignIn | undefined = undefined;

    if (data.credentials.oauth) {
      oauthSignIn = new McpSignIn({
        settings: {
          authType: ExternalMcpServerAuthType.OAuthClientCredentials,
          oauth: data.credentials.oauth,
        },
        cacheKey: `runner-mcp-proxy:${data.request.serverId}:${data.credentials.oauth.tokenUrl}:${data.credentials.oauth.clientId}`,
        transport,
        tokenRequestTimeoutMs: data.timeoutMs,
      });
    }

    const client: McpClient = new McpClient({
      url: httpTarget.url,
      getSignInHeaders: async (): Promise<Record<string, string>> => {
        if (oauthSignIn) {
          const oauthHeaders: Record<string, string> =
            await oauthSignIn.getHeaders();

          for (const secret of oauthSignIn.getSecretValues()) {
            if (!data.secretValues.includes(secret)) {
              data.secretValues.push(secret);
            }
          }

          return {
            ...data.credentials.headers,
            ...oauthHeaders,
          };
        }

        return { ...data.credentials.headers };
      },
      getSecretValues: (): Array<string> => {
        return data.secretValues;
      },
      clientInfo: data.request.clientInfo || {
        name: "oneuptime-ai",
        version: "1.0.0",
      },
      userAgent: data.request.userAgent || "OneUptime-Runner-MCP-Proxy/1.0",
      transport,
      connectTimeoutMs: data.timeoutMs,
      listTimeoutMs: data.timeoutMs,
      callTimeoutMs: data.timeoutMs,
      maxResponseBytes: data.maxResponseBytes,
    });

    try {
      const handshake: McpServerHandshake = await client.connect();
      const resolvedHttpTransport: "StreamableHttp" | "Sse" =
        handshake.transport === "Sse" ? "Sse" : "StreamableHttp";

      switch (data.request.operation) {
        case McpProxyOperation.Initialize:
          return {
            result: handshakeToJson(handshake),
            resolvedHttpTransport,
          };

        case McpProxyOperation.Ping:
          await client.ping({ timeoutMs: data.timeoutMs });
          return {
            result: {},
            resolvedHttpTransport,
          };

        case McpProxyOperation.ListTools: {
          const cursor: string | undefined =
            typeof data.request.params?.["cursor"] === "string" &&
            (data.request.params["cursor"] as string).trim()
              ? (data.request.params["cursor"] as string).trim()
              : undefined;
          const page: {
            tools: Array<JSONObject>;
            nextCursor?: string | undefined;
          } = await client.listRawToolsPage({
            cursor,
            timeoutMs: data.timeoutMs,
          });

          return {
            result: {
              tools: page.tools,
              ...(page.nextCursor ? { nextCursor: page.nextCursor } : {}),
            },
            resolvedHttpTransport,
          };
        }

        case McpProxyOperation.CallTool: {
          const toolName: string = String(
            data.request.params?.["name"] || "",
          ).trim();
          const toolArgs: JSONObject = isPlainObject(
            data.request.params?.["arguments"],
          )
            ? (data.request.params!["arguments"] as JSONObject)
            : {};

          const callResult: JSONObject = await client.callTool({
            name: toolName,
            arguments: toolArgs,
            timeoutMs: data.timeoutMs,
          });

          return {
            result: callResult,
            resolvedHttpTransport,
          };
        }
      }
    } finally {
      await client.close();
    }
  }

  private static async executeStdio(data: {
    request: McpProxyRequest;
    timeoutMs: number;
    maxResponseBytes: number;
    env: NodeJS.ProcessEnv;
  }): Promise<JSONObject> {
    const spec: McpProxyStdioSpec | undefined = data.request.stdio;

    if (!spec) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: "Stdio MCP proxy request is missing stdio configuration.",
      });
    }

    // Strict fail-closed allowlist check via ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST.
    const allowlist: Array<string> = parseMcpStdioAllowlist(
      data.env[MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR],
    );

    if (allowlist.length === 0) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.AddressNotAllowed,
        message: `Stdio MCP execution is disabled on this Runner. Set ${MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR} to allowlist approved executables.`,
      });
    }

    if (!isMcpStdioCommandAllowed(spec.command, allowlist)) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.AddressNotAllowed,
        message: `Executable "${spec.command}" is not in this Runner's ${MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR} allowlist.`,
      });
    }

    const tempHomeDir: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-mcp-stdio-"),
    );

    try {
      fs.chmodSync(tempHomeDir, 0o700);
    } catch {
      // Best-effort on platforms without POSIX chmod.
    }

    const childEnv: NodeJS.ProcessEnv = buildStrippedStdioEnvironment({
      baseEnv: data.env,
      tempHomeDir,
      requestEnv: spec.env,
    });

    const procState: { child: ChildProcess | null } = { child: null };
    let settled: boolean = false;
    let forceKillOnCleanup: boolean = false;

    try {
      const result: JSONObject = await new Promise<JSONObject>(
        (
          resolve: (value: JSONObject) => void,
          reject: (error: Error) => void,
        ) => {
          let stdoutBytes: number = 0;
          let stderrBytes: number = 0;
          let stderrText: string = "";
          let lineBuffer: string = "";
          let phase: "initialize" | "operation" = "initialize";

          const finish: (fn: () => void) => void = (fn: () => void): void => {
            if (settled) {
              return;
            }
            settled = true;
            clearTimeout(timer);
            fn();
          };

          const fail: (error: McpClientError, hardKill?: boolean) => void = (
            error: McpClientError,
            hardKill: boolean = true,
          ): void => {
            if (hardKill) {
              forceKillOnCleanup = true;
            }
            finish(() => {
              if (procState.child) {
                killProcessGroup(procState.child, hardKill);
              }
              reject(error);
            });
          };

          const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
            fail(
              new McpClientError({
                kind: ExternalMcpServerFailureKind.TimedOut,
                message: `Stdio MCP server did not answer within ${data.timeoutMs} ms.`,
              }),
              true,
            );
          }, data.timeoutMs);

          const spawned: ChildProcess = spawn(spec.command, spec.args || [], {
            shell: false,
            detached: process.platform !== "win32",
            stdio: ["pipe", "pipe", "pipe"],
            env: childEnv,
            ...(spec.workingDirectory ? { cwd: spec.workingDirectory } : {}),
          });

          procState.child = spawned;

          const writeMessage: (msg: Record<string, unknown>) => void = (
            msg: Record<string, unknown>,
          ): void => {
            if (!spawned.stdin || spawned.stdin.destroyed) {
              return;
            }

            try {
              spawned.stdin.write(`${JSON.stringify(msg)}\n`, "utf8");
            } catch (writeErr) {
              fail(
                new McpClientError({
                  kind: ExternalMcpServerFailureKind.Unreachable,
                  message: `Could not write JSON-RPC message to stdio MCP server: ${
                    writeErr instanceof Error
                      ? writeErr.message
                      : String(writeErr)
                  }`,
                }),
                true,
              );
            }
          };

          const handleJsonRpcLine: (line: string) => void = (
            line: string,
          ): void => {
            const trimmed: string = line.trim();

            if (!trimmed) {
              return;
            }

            let parsed: unknown;

            try {
              parsed = JSON.parse(trimmed);
            } catch {
              fail(
                new McpClientError({
                  kind: ExternalMcpServerFailureKind.NotAnMcpServer,
                  message:
                    "The stdio MCP server wrote a non-JSON line to stdout.",
                }),
                true,
              );
              return;
            }

            const messages: Array<unknown> = Array.isArray(parsed)
              ? parsed
              : [parsed];

            for (const item of messages) {
              if (!isPlainObject(item)) {
                continue;
              }

              const msg: JsonRpcMessage = item as JsonRpcMessage;

              // Server-initiated request: reply to ping, refuse everything else.
              if (typeof msg.method === "string") {
                if (msg.id !== undefined && msg.id !== null) {
                  if (msg.method === "ping") {
                    writeMessage({
                      jsonrpc: "2.0",
                      id: msg.id,
                      result: {},
                    });
                  } else {
                    writeMessage({
                      jsonrpc: "2.0",
                      id: msg.id,
                      error: {
                        code: JSON_RPC_METHOD_NOT_FOUND,
                        message: "Method not found",
                      },
                    });
                  }
                }
                continue;
              }

              const expectedId: number = phase === "initialize" ? 1 : 2;

              if (String(msg.id) !== String(expectedId)) {
                continue;
              }

              if (isPlainObject(msg.error)) {
                const rpcCode: number | undefined =
                  typeof msg.error.code === "number"
                    ? msg.error.code
                    : undefined;
                const rpcMessage: string =
                  typeof msg.error.message === "string" &&
                  msg.error.message.trim()
                    ? msg.error.message.trim()
                    : "Unknown error";

                fail(
                  new McpClientError({
                    kind: ExternalMcpServerFailureKind.ServerError,
                    message: `The stdio MCP server answered with an error${
                      rpcCode !== undefined ? ` (code ${rpcCode})` : ""
                    }: ${rpcMessage.slice(0, 500)}`,
                    rpcCode,
                  }),
                  false,
                );
                return;
              }

              if (phase === "initialize") {
                if (
                  !isPlainObject(msg.result) ||
                  typeof msg.result["protocolVersion"] !== "string"
                ) {
                  fail(
                    new McpClientError({
                      kind: ExternalMcpServerFailureKind.NotAnMcpServer,
                      message:
                        "The stdio server answered initialize without a protocolVersion.",
                    }),
                    true,
                  );
                  return;
                }

                const initResult: JSONObject = msg.result as JSONObject;

                // Send notifications/initialized per MCP spec.
                writeMessage({
                  jsonrpc: "2.0",
                  method: "notifications/initialized",
                });

                if (data.request.operation === McpProxyOperation.Initialize) {
                  finish(() => {
                    resolve(initResult);
                  });
                  return;
                }

                phase = "operation";

                if (data.request.operation === McpProxyOperation.Ping) {
                  writeMessage({
                    jsonrpc: "2.0",
                    id: 2,
                    method: "ping",
                    params: {},
                  });
                } else if (
                  data.request.operation === McpProxyOperation.ListTools
                ) {
                  const cursor: string | undefined =
                    typeof data.request.params?.["cursor"] === "string" &&
                    (data.request.params["cursor"] as string).trim()
                      ? (data.request.params["cursor"] as string).trim()
                      : undefined;

                  writeMessage({
                    jsonrpc: "2.0",
                    id: 2,
                    method: "tools/list",
                    params: cursor ? { cursor } : {},
                  });
                } else if (
                  data.request.operation === McpProxyOperation.CallTool
                ) {
                  writeMessage({
                    jsonrpc: "2.0",
                    id: 2,
                    method: "tools/call",
                    params: {
                      name: String(data.request.params?.["name"] || "").trim(),
                      arguments: isPlainObject(
                        data.request.params?.["arguments"],
                      )
                        ? data.request.params!["arguments"]
                        : {},
                    },
                  });
                }
                return;
              }

              // Operation response (id === 2).
              const opResult: JSONObject = isPlainObject(msg.result)
                ? (msg.result as JSONObject)
                : {};

              finish(() => {
                resolve(opResult);
              });
              return;
            }
          };

          spawned.on("error", (err: NodeJS.ErrnoException) => {
            const detail: string =
              err.code === "ENOENT"
                ? `Executable "${spec.command}" was not found on this Runner.`
                : err.code === "EACCES"
                  ? `Executable "${spec.command}" is not executable on this Runner.`
                  : `Could not start stdio MCP server: ${err.message}`;

            fail(
              new McpClientError({
                kind: ExternalMcpServerFailureKind.Unreachable,
                message: detail,
              }),
              true,
            );
          });

          spawned.stdout?.on("data", (chunk: Buffer | string) => {
            if (settled) {
              return;
            }

            const chunkBuf: Buffer = Buffer.isBuffer(chunk)
              ? chunk
              : Buffer.from(chunk, "utf8");
            stdoutBytes += chunkBuf.length;

            if (stdoutBytes > data.maxResponseBytes) {
              fail(
                new McpClientError({
                  kind: ExternalMcpServerFailureKind.TooLarge,
                  message: `The stdio MCP server sent more than ${Math.round(
                    data.maxResponseBytes / 1024,
                  )} KB in one answer, more than OneUptime reads.`,
                }),
                true,
              );
              return;
            }

            lineBuffer += chunkBuf.toString("utf8");

            let newlineIndex: number = lineBuffer.indexOf("\n");

            while (newlineIndex !== -1 && !settled) {
              const line: string = lineBuffer.slice(0, newlineIndex);
              lineBuffer = lineBuffer.slice(newlineIndex + 1);
              handleJsonRpcLine(line);
              newlineIndex = lineBuffer.indexOf("\n");
            }
          });

          spawned.stderr?.on("data", (chunk: Buffer | string) => {
            if (stderrBytes >= MAX_STDIO_STDERR_BYTES) {
              return;
            }

            const chunkBuf: Buffer = Buffer.isBuffer(chunk)
              ? chunk
              : Buffer.from(chunk, "utf8");
            const remaining: number = MAX_STDIO_STDERR_BYTES - stderrBytes;
            const slice: Buffer = chunkBuf.subarray(0, remaining);
            stderrBytes += slice.length;
            stderrText += slice.toString("utf8");
          });

          spawned.on("close", (code: number | null, signal: string | null) => {
            if (settled) {
              return;
            }

            // Flush any trailing line without trailing newline.
            if (lineBuffer.trim()) {
              handleJsonRpcLine(lineBuffer);
              lineBuffer = "";

              if (settled) {
                return;
              }
            }

            const excerpt: string = stderrText.trim().slice(0, 300);

            fail(
              new McpClientError({
                kind: ExternalMcpServerFailureKind.Unreachable,
                message: `The stdio MCP server exited before answering (${
                  signal ? `signal ${signal}` : `exit code ${code ?? "unknown"}`
                })${excerpt ? `: ${excerpt}` : "."}`,
              }),
              false,
            );
          });

          // Kick off MCP initialize handshake.
          const clientInfo: JSONObject = {
            name: data.request.clientInfo?.name || "oneuptime-ai",
            version: data.request.clientInfo?.version || "1.0.0",
            ...(data.request.clientInfo?.title
              ? { title: data.request.clientInfo.title }
              : {}),
          };

          writeMessage({
            jsonrpc: "2.0",
            id: 1,
            method: "initialize",
            params: {
              protocolVersion: MCP_CLIENT_PROTOCOL_VERSION,
              capabilities: {},
              clientInfo,
            },
          });
        },
      );

      return result;
    } finally {
      const runningChild: ChildProcess | null = procState.child;

      if (runningChild) {
        try {
          runningChild.stdin?.end();
        } catch {
          // Ignore already closed stdin.
        }

        if (
          runningChild.exitCode === null &&
          runningChild.signalCode === null
        ) {
          if (forceKillOnCleanup) {
            killProcessGroup(runningChild, true);
          } else {
            // Give a well-behaved stdio server a brief moment to exit on EOF, then kill its process group.
            await new Promise<void>((resolve: () => void) => {
              let done: boolean = false;
              const finishWait: () => void = (): void => {
                if (done) {
                  return;
                }
                done = true;
                clearTimeout(waitTimer);
                runningChild.removeListener("close", finishWait);
                resolve();
              };
              const waitTimer: ReturnType<typeof setTimeout> = setTimeout(
                () => {
                  killProcessGroup(runningChild, false);
                  finishWait();
                },
                STDIO_GRACEFUL_EXIT_WAIT_MS,
              );
              runningChild.once("close", finishWait);
            });
          }
        }
      }

      try {
        fs.rmSync(tempHomeDir, { recursive: true, force: true });
      } catch {
        // Best-effort temp directory cleanup.
      }
    }
  }
}
