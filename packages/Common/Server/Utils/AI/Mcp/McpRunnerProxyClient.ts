import crypto from "crypto";
import Runner from "../../../../Models/DatabaseModels/Runner";
import RunnerJob from "../../../../Models/DatabaseModels/RunnerJob";
import { ExternalMcpServerFailureKind } from "../../../../Types/AI/ExternalMcpServer/ExternalMcpServerConnectionCheck";
import {
  MAX_EXTERNAL_MCP_RESPONSE_BYTES,
  MAX_EXTERNAL_MCP_SERVER_TOOL_PAGES,
  MAX_EXTERNAL_MCP_SERVER_TOOLS,
} from "../../../../Types/AI/ExternalMcpServer/ExternalMcpServerLimits";
import ExternalMcpServerTransport from "../../../../Types/AI/ExternalMcpServer/ExternalMcpServerTransport";
import {
  ExternalMcpToolMarkFingerprint,
  ExternalMcpToolReadOnlyStatus,
  getExternalMcpToolReadOnlyStatus,
  isExternalMcpToolReadOnly,
} from "../../../../Types/AI/ExternalMcpServer/ExternalMcpToolReadOnlyMark";
import {
  DEFAULT_MCP_PROXY_CLAIM_TIMEOUT_MS,
  MCP_PROXY_PROTOCOL_VERSION,
  McpProxyOperation,
  McpProxyRequest,
  McpProxyResponse,
  McpProxyTransportMode,
  McpRunnerProxyConfig,
  ValidationResult,
  clampMcpProxyClaimTimeoutMs,
  clampMcpProxyResponseBytes,
  clampMcpProxyTimeoutMs,
  parseMcpProxyResponse,
  redactJsonValueRecursively,
  redactSecretValuesInString,
  validateMcpProxyHttpUrl,
  validateMcpRunnerProxyConfig,
} from "../../../../Types/AI/ExternalMcpServer/McpRunnerProxy";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import RunnerJobStatus from "../../../../Types/Runbook/RunnerJobStatus";
import ExternalMcpServerService from "../../../Services/ExternalMcpServerService";
import RunnerJobService from "../../../Services/RunnerJobService";
import RunnerService, {
  Service as RunnerServiceClass,
} from "../../../Services/RunnerService";
import AiCommandKillSwitch, {
  AI_MCP_CALLS_OFF_MESSAGE,
  AI_MCP_CALLS_UNCONFIRMED_MESSAGE,
} from "../AiCommandKillSwitch";
import {
  getExternalMcpConnectTimeoutMs,
  getExternalMcpListTimeoutMs,
  getExternalMcpToolCallTimeoutMs,
} from "./ExternalMcpTimeouts";
import {
  JSON_RPC_METHOD_NOT_FOUND,
  MCP_CLIENT_PROTOCOL_VERSION,
  McpClientInfo,
  McpProxyTransportClient,
  McpServerHandshake,
  McpToolCallResultJson,
  McpToolDescription,
  McpToolList,
  readMcpToolDescription,
} from "./McpClient";
import McpClientError from "./McpClientError";
import { describeMcpToolForStatus } from "./McpToolFingerprint";

/*
 * SERVER-SIDE EXTERNAL MCP PROXY CLIENT OVER ONEUPTIME RUNNER (issue #13206).
 *
 * Implements the same client contract as McpClient (connect, listTools,
 * callTool, ping, close, redact) while routing every operation as a bounded
 * `McpProxy` RunnerJob to a customer's own project Runner.
 *
 * Security boundaries enforced server-side before ANY job is dispatched:
 *   1. Kill switches: Project.enableAi (fail-closed, exempt only for explicit
 *      Test connection checks) and ExternalMcpServer.isEnabled.
 *   2. Strict tenant isolation: the target Runner MUST exist, MUST NOT be a
 *      Global Runner, MUST belong to the exact same projectId, MUST NOT be an
 *      in-cluster kubernetes-agent Runner, and MUST have job execution enabled.
 *   3. Read-only marks & rug-pull fingerprinting: tools discovered through
 *      the proxy are parsed through readMcpToolDescription and fingerprinted
 *      with describeMcpToolForStatus identically to direct HTTP MCP servers.
 *      When read-only enforcement or marks are supplied, mutated tools
 *      (MarkLapsed) and non-read-only tools are refused BEFORE any CallTool
 *      job leaves OneUptime.
 *   4. Bounded execution & redaction: strict timeout, claim timeout, caller
 *      AbortSignal, response byte ceiling, and deep secret redaction.
 */

export type McpProxyTargetRunner = Pick<
  Runner,
  | "id"
  | "_id"
  | "projectId"
  | "isGlobalRunner"
  | "name"
  | "hostInfo"
  | "canRunRunbooks"
>;

export interface McpProxyStoredServerStatus {
  projectId?: ObjectID | undefined;
  isEnabled?: boolean | undefined;
}

export interface McpProxyToolMark extends ExternalMcpToolMarkFingerprint {
  toolName?: string | undefined;
}

export interface McpProxyDispatchInput {
  projectId: ObjectID;
  targetRunnerId: ObjectID;
  request: McpProxyRequest;
  timeoutInMs: number;
  claimTimeoutInMs: number;
  aiRunId?: ObjectID | undefined;
  isConnectionTest?: boolean | undefined;
}

export interface McpRunnerProxyClientOptions {
  projectId: ObjectID;
  serverId: string;
  serverIsEnabled?: boolean | undefined;
  /*
   * When true (default when serverId is a valid UUID and loadServerStatus is
   * provided, or opt-in), re-reads ExternalMcpServer.isEnabled from storage
   * before every proxy operation so disabling a server mid-run takes effect
   * immediately.
   */
  verifyServerEnabledInDb?: boolean | undefined;
  url?: string | undefined;
  proxyConfig: McpRunnerProxyConfig;
  getSecretValues: () => Array<string>;
  clientInfo: McpClientInfo;
  userAgent: string;
  aiRunId?: ObjectID | undefined;
  isConnectionTest?: boolean | undefined;
  connectTimeoutMs?: number | undefined;
  listTimeoutMs?: number | undefined;
  callTimeoutMs?: number | undefined;
  claimTimeoutMs?: number | undefined;
  maxResponseBytes?: number | undefined;
  /*
   * Optional standalone read-only enforcement (in addition to McpRunToolkit).
   * When true, callTool refuses any tool that is neither server-marked
   * readOnlyHint nor covered by a matching Project Admin read-only mark
   * fingerprint (catching rug-pull definition changes).
   */
  requireReadOnly?: boolean | undefined;
  readOnlyMarks?:
    | Array<McpProxyToolMark>
    | (() => Promise<Array<McpProxyToolMark>>)
    | undefined;
  // Injectable seams for unit testing without Postgres/Redis.
  isAiOff?: ((projectId: ObjectID) => Promise<boolean>) | undefined;
  loadRunner?:
    | ((data: {
        runnerId: ObjectID;
        projectId: ObjectID;
      }) => Promise<McpProxyTargetRunner | null>)
    | undefined;
  loadServerStatus?:
    | ((data: {
        serverId: ObjectID;
        projectId: ObjectID;
      }) => Promise<McpProxyStoredServerStatus | null>)
    | undefined;
  dispatchJob?:
    | ((data: McpProxyDispatchInput) => Promise<RunnerJob>)
    | undefined;
}

const REDACTED_MARKER: string = "[redacted]";

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function readText(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

export default class McpRunnerProxyClient implements McpProxyTransportClient {
  private readonly options: McpRunnerProxyClientOptions;
  private readonly proxyConfig: McpRunnerProxyConfig;
  private readonly targetRunnerId: ObjectID;
  private readonly connectTimeoutMs: number;
  private readonly listTimeoutMs: number;
  private readonly callTimeoutMs: number;
  private readonly claimTimeoutMs: number;
  private readonly maxResponseBytes: number;

  private handshake: McpServerHandshake | null = null;
  private connecting: Promise<McpServerHandshake> | null = null;
  private isClosed: boolean = false;
  private discoveredTools: Map<string, McpToolDescription> = new Map<
    string,
    McpToolDescription
  >();
  private toolStatuses: Map<string, ExternalMcpToolReadOnlyStatus> = new Map<
    string,
    ExternalMcpToolReadOnlyStatus
  >();

  public constructor(options: McpRunnerProxyClientOptions) {
    const validated: ValidationResult<McpRunnerProxyConfig> =
      validateMcpRunnerProxyConfig(options.proxyConfig);

    if (!validated.ok) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: `Invalid MCP Runner proxy configuration: ${validated.error}`,
      });
    }

    if (!options.projectId) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: "An MCP Runner proxy connection requires a projectId.",
      });
    }

    this.options = options;
    this.proxyConfig = validated.value;
    this.targetRunnerId = new ObjectID(this.proxyConfig.runnerId);
    this.connectTimeoutMs = clampMcpProxyTimeoutMs(
      options.connectTimeoutMs ?? getExternalMcpConnectTimeoutMs(),
    );
    this.listTimeoutMs = clampMcpProxyTimeoutMs(
      options.listTimeoutMs ?? getExternalMcpListTimeoutMs(),
    );
    this.callTimeoutMs = clampMcpProxyTimeoutMs(
      options.callTimeoutMs ?? getExternalMcpToolCallTimeoutMs(),
    );
    this.claimTimeoutMs = clampMcpProxyClaimTimeoutMs(
      options.claimTimeoutMs ??
        this.proxyConfig.claimTimeoutMs ??
        DEFAULT_MCP_PROXY_CLAIM_TIMEOUT_MS,
    );
    this.maxResponseBytes = clampMcpProxyResponseBytes(
      options.maxResponseBytes ?? MAX_EXTERNAL_MCP_RESPONSE_BYTES,
    );
  }

  public getConnectTimeoutMs(): number {
    return this.connectTimeoutMs;
  }

  public getListTimeoutMs(): number {
    return this.listTimeoutMs;
  }

  public getCallTimeoutMs(): number {
    return this.callTimeoutMs;
  }

  public getProxyConfig(): McpRunnerProxyConfig {
    return this.proxyConfig;
  }

  public getToolReadOnlyStatus(
    toolName: string,
  ): ExternalMcpToolReadOnlyStatus | undefined {
    return this.toolStatuses.get(toolName);
  }

  public redact(text: string, maxChars: number = 1000): string {
    const redacted: string = redactSecretValuesInString(
      text || "",
      this.options.getSecretValues(),
      REDACTED_MARKER,
    );

    return redacted.length > maxChars
      ? `${redacted.slice(0, Math.max(1, maxChars - 1))}…`
      : redacted;
  }

  public async connect(): Promise<McpServerHandshake> {
    if (this.isClosed) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: "The connection to the MCP server was closed.",
      });
    }

    if (this.handshake) {
      return this.handshake;
    }

    if (!this.connecting) {
      this.connecting = this.initializeOverProxy().finally(() => {
        this.connecting = null;
      });
    }

    return await this.connecting;
  }

  public async ping(options?: {
    timeoutMs?: number | undefined;
    signal?: AbortSignal | undefined;
  }): Promise<void> {
    this.assertOpen();
    await this.connect();

    await this.sendOperation({
      operation: McpProxyOperation.Ping,
      params: {},
      timeoutMs: clampMcpProxyTimeoutMs(
        options?.timeoutMs ?? this.connectTimeoutMs,
      ),
      signal: options?.signal,
    });
  }

  public async listTools(): Promise<McpToolList> {
    this.assertOpen();
    const handshake: McpServerHandshake = await this.connect();

    if (!handshake.offersTools) {
      this.discoveredTools.clear();
      this.toolStatuses.clear();
      return { tools: [], leftOut: 0, isComplete: true };
    }

    const tools: Array<McpToolDescription> = [];
    const seen: Set<string> = new Set<string>();
    let leftOut: number = 0;
    let cursor: string | undefined = undefined;
    let pages: number = 0;

    try {
      do {
        const response: McpProxyResponse = await this.sendOperation({
          operation: McpProxyOperation.ListTools,
          params: cursor ? { cursor } : {},
          timeoutMs: this.listTimeoutMs,
        });

        pages++;

        const resultObject: Record<string, unknown> = isPlainObject(
          response.result,
        )
          ? response.result
          : {};
        const rawTools: Array<unknown> = Array.isArray(resultObject["tools"])
          ? (resultObject["tools"] as Array<unknown>)
          : [];

        for (const rawTool of rawTools) {
          const tool: McpToolDescription | null =
            readMcpToolDescription(rawTool);

          if (!tool || seen.has(tool.name)) {
            continue;
          }

          seen.add(tool.name);

          if (tools.length >= MAX_EXTERNAL_MCP_SERVER_TOOLS) {
            leftOut++;
            continue;
          }

          tools.push(tool);
        }

        cursor = readText(resultObject["nextCursor"]);

        if (cursor && tools.length >= MAX_EXTERNAL_MCP_SERVER_TOOLS) {
          break;
        }
      } while (cursor && pages < MAX_EXTERNAL_MCP_SERVER_TOOL_PAGES);
    } catch (error) {
      if (
        error instanceof McpClientError &&
        error.rpcCode === JSON_RPC_METHOD_NOT_FOUND
      ) {
        this.discoveredTools.clear();
        this.toolStatuses.clear();
        return { tools: [], leftOut: 0, isComplete: true };
      }

      throw error;
    }

    await this.updateToolFingerprintsAndStatuses(tools);

    return {
      tools,
      leftOut,
      isComplete: !cursor,
    };
  }

  public async callTool(data: {
    name: string;
    arguments: JSONObject;
    timeoutMs?: number | undefined;
    signal?: AbortSignal | undefined;
  }): Promise<McpToolCallResultJson> {
    this.assertOpen();

    if (data.signal?.aborted) {
      throw this.buildCancelledError();
    }

    const toolName: string = (data.name || "").trim();

    if (!toolName) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: "A tool name is required.",
      });
    }

    if (this.options.requireReadOnly || this.options.readOnlyMarks) {
      await this.assertReadOnlyAndFingerprintUnchanged(toolName);
    }

    const response: McpProxyResponse = await this.sendOperation({
      operation: McpProxyOperation.CallTool,
      params: {
        name: toolName,
        arguments: isPlainObject(data.arguments) ? data.arguments : {},
      },
      timeoutMs: clampMcpProxyTimeoutMs(data.timeoutMs ?? this.callTimeoutMs),
      signal: data.signal,
    });

    const result: JSONObject = isPlainObject(response.result)
      ? (response.result as JSONObject)
      : {};

    return redactJsonValueRecursively(
      result,
      this.options.getSecretValues(),
      REDACTED_MARKER,
    );
  }

  public async close(): Promise<void> {
    this.isClosed = true;
    this.handshake = null;
  }

  // ---- security gates -------------------------------------------------------

  private assertOpen(): void {
    if (this.isClosed) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: "The connection to the MCP server was closed.",
      });
    }
  }

  private async assertKillSwitchesAndTenantRunner(): Promise<void> {
    // 1. Project AI kill switch (fail-closed; Test connection is exempt).
    if (!this.options.isConnectionTest) {
      const checkAiOff: (projectId: ObjectID) => Promise<boolean> =
        this.options.isAiOff ||
        ((projectId: ObjectID): Promise<boolean> => {
          return AiCommandKillSwitch.isAiOff(projectId);
        });

      let isOff: boolean;

      try {
        isOff = await checkAiOff(this.options.projectId);
      } catch {
        throw new McpClientError({
          kind: ExternalMcpServerFailureKind.Other,
          message: AI_MCP_CALLS_UNCONFIRMED_MESSAGE,
        });
      }

      if (isOff) {
        throw new McpClientError({
          kind: ExternalMcpServerFailureKind.Other,
          message: AI_MCP_CALLS_OFF_MESSAGE,
        });
      }
    }

    // 2. Server enabled check (in-memory snapshot + optional DB re-check).
    if (this.options.serverIsEnabled === false) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message:
          "This external MCP server is disabled, so nothing was sent through its Runner.",
      });
    }

    if (
      this.options.loadServerStatus ||
      (this.options.verifyServerEnabledInDb === true &&
        ObjectID.isValidUUID(this.options.serverId))
    ) {
      let storedServer: McpProxyStoredServerStatus | null;

      try {
        storedServer = this.options.loadServerStatus
          ? await this.options.loadServerStatus({
              serverId: new ObjectID(this.options.serverId),
              projectId: this.options.projectId,
            })
          : await ExternalMcpServerService.findOneBy({
              query: {
                _id: this.options.serverId,
                projectId: this.options.projectId,
              },
              select: {
                _id: true,
                projectId: true,
                isEnabled: true,
              },
              props: { isRoot: true },
            });
      } catch {
        throw new McpClientError({
          kind: ExternalMcpServerFailureKind.Other,
          message:
            "OneUptime could not confirm that this external MCP server is enabled, so nothing was sent.",
        });
      }

      if (
        !storedServer ||
        (storedServer.projectId &&
          storedServer.projectId.toString() !==
            this.options.projectId.toString())
      ) {
        throw new McpClientError({
          kind: ExternalMcpServerFailureKind.Other,
          message:
            "This external MCP server was not found in this project, so nothing was sent.",
        });
      }

      if (storedServer.isEnabled === false) {
        throw new McpClientError({
          kind: ExternalMcpServerFailureKind.Other,
          message:
            "This external MCP server is disabled, so nothing was sent through its Runner.",
        });
      }
    }

    // 3. Target Runner strict tenant isolation & Global Runner refusal (fail-closed).
    let runner: McpProxyTargetRunner | null;

    try {
      runner = this.options.loadRunner
        ? await this.options.loadRunner({
            runnerId: this.targetRunnerId,
            projectId: this.options.projectId,
          })
        : await RunnerService.findOneBy({
            query: {
              _id: this.targetRunnerId.toString(),
            },
            select: {
              _id: true,
              projectId: true,
              isGlobalRunner: true,
              name: true,
              hostInfo: true,
              canRunRunbooks: true,
            },
            props: { isRoot: true },
          });
    } catch {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message:
          "OneUptime could not verify the target Runner for this MCP server, so nothing was sent.",
      });
    }

    if (!runner) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Unreachable,
        message:
          "The configured Runner for this MCP server was not found or does not belong to this project.",
      });
    }

    if (runner.isGlobalRunner === true) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.AddressNotAllowed,
        message:
          "Global Runners cannot proxy private-network or stdio MCP servers. Select one of your project's own Runners.",
      });
    }

    if (
      !runner.projectId ||
      runner.projectId.toString() !== this.options.projectId.toString()
    ) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.AddressNotAllowed,
        message:
          "The configured Runner does not belong to this project, so nothing was sent.",
      });
    }

    if (RunnerServiceClass.isKubernetesAgentRunnerRow(runner as Runner)) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.AddressNotAllowed,
        message:
          "An in-cluster Kubernetes agent Runner cannot proxy MCP requests. Select a standard project Runner.",
      });
    }

    if (runner.canRunRunbooks === false) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Unreachable,
        message:
          "The configured Runner has job execution turned off, so it cannot proxy this MCP request.",
      });
    }
  }

  private async readMarks(): Promise<Map<string, Array<McpProxyToolMark>>> {
    const byTool: Map<string, Array<McpProxyToolMark>> = new Map<
      string,
      Array<McpProxyToolMark>
    >();

    if (!this.options.readOnlyMarks) {
      return byTool;
    }

    let marks: Array<McpProxyToolMark>;

    try {
      marks =
        typeof this.options.readOnlyMarks === "function"
          ? await this.options.readOnlyMarks()
          : this.options.readOnlyMarks;
    } catch {
      // Fail-closed: unreadable marks treat no tool as admin-marked read-only.
      return byTool;
    }

    for (const mark of marks) {
      if (!mark.toolName) {
        continue;
      }

      const list: Array<McpProxyToolMark> = byTool.get(mark.toolName) || [];
      list.push(mark);
      byTool.set(mark.toolName, list);
    }

    return byTool;
  }

  private async updateToolFingerprintsAndStatuses(
    tools: Array<McpToolDescription>,
  ): Promise<void> {
    this.discoveredTools.clear();
    this.toolStatuses.clear();

    const marksByTool: Map<
      string,
      Array<McpProxyToolMark>
    > = await this.readMarks();

    for (const tool of tools) {
      this.discoveredTools.set(tool.name, tool);

      const status: ExternalMcpToolReadOnlyStatus =
        getExternalMcpToolReadOnlyStatus({
          tool: describeMcpToolForStatus(tool),
          marks: marksByTool.get(tool.name),
        });

      this.toolStatuses.set(tool.name, status);
    }
  }

  private async assertReadOnlyAndFingerprintUnchanged(
    toolName: string,
  ): Promise<void> {
    if (this.discoveredTools.size === 0) {
      await this.listTools();
    }

    const tool: McpToolDescription | undefined =
      this.discoveredTools.get(toolName);

    if (!tool) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: `Refused: tool "${toolName}" was not offered by the MCP server.`,
      });
    }

    const status: ExternalMcpToolReadOnlyStatus =
      this.toolStatuses.get(toolName) ??
      ExternalMcpToolReadOnlyStatus.NotMarked;

    if (status === ExternalMcpToolReadOnlyStatus.MarkLapsed) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: `Refused: "${toolName}" was marked read-only by a Project Admin, but its definition fingerprint changed since it was marked (possible rug pull). Nothing was sent.`,
      });
    }

    if (this.options.requireReadOnly && !isExternalMcpToolReadOnly(status)) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: `Refused: "${toolName}" is not read-only. Nothing was sent.`,
      });
    }
  }

  // ---- protocol & dispatch --------------------------------------------------

  private async initializeOverProxy(): Promise<McpServerHandshake> {
    const clientInfo: JSONObject = {
      name: this.options.clientInfo.name,
      version: this.options.clientInfo.version,
    };

    if (this.options.clientInfo.title) {
      clientInfo["title"] = this.options.clientInfo.title;
    }

    const response: McpProxyResponse = await this.sendOperation({
      operation: McpProxyOperation.Initialize,
      params: {
        protocolVersion: MCP_CLIENT_PROTOCOL_VERSION,
        capabilities: {},
        clientInfo,
      },
      timeoutMs: this.connectTimeoutMs,
    });

    const result: unknown = response.result;

    if (
      !isPlainObject(result) ||
      typeof result["protocolVersion"] !== "string"
    ) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.NotAnMcpServer,
        message:
          "The proxied server answered the InitializeRequest without a protocol version, so it is not an MCP server OneUptime can use.",
      });
    }

    const serverInfo: Record<string, unknown> = isPlainObject(
      result["serverInfo"],
    )
      ? result["serverInfo"]
      : {};
    const capabilities: unknown = result["capabilities"];

    const transport: ExternalMcpServerTransport =
      response.resolvedHttpTransport === "Sse"
        ? ExternalMcpServerTransport.Sse
        : ExternalMcpServerTransport.StreamableHttp;

    const handshake: McpServerHandshake = {
      transport,
      proxyTransportMode: this.proxyConfig.transportMode,
      protocolVersion: String(result["protocolVersion"]).slice(0, 40),
      offersTools:
        !isPlainObject(capabilities) || isPlainObject(capabilities["tools"]),
    };

    const serverName: string | undefined = readText(serverInfo["name"]);
    const serverTitle: string | undefined = readText(serverInfo["title"]);
    const serverVersion: string | undefined = readText(serverInfo["version"]);
    const instructions: string | undefined = readText(result["instructions"]);

    if (serverName) {
      handshake.serverName = serverName.slice(0, 200);
    }

    if (serverTitle) {
      handshake.serverTitle = serverTitle.slice(0, 200);
    }

    if (serverVersion) {
      handshake.serverVersion = serverVersion.slice(0, 60);
    }

    if (instructions) {
      handshake.instructions = instructions.slice(0, 4000);
    }

    this.handshake = handshake;
    return handshake;
  }

  private buildProxyRequest(data: {
    operation: McpProxyOperation;
    params?: JSONObject | undefined;
    timeoutMs: number;
  }): McpProxyRequest {
    const requestId: string = crypto.randomUUID();
    const boundedTimeoutMs: number = clampMcpProxyTimeoutMs(data.timeoutMs);

    if (this.proxyConfig.transportMode === McpProxyTransportMode.PrivateHttp) {
      const targetUrl: string = (
        this.proxyConfig.targetUrl ||
        this.options.url ||
        ""
      ).trim();

      const urlCheck: ValidationResult<string> =
        validateMcpProxyHttpUrl(targetUrl);

      if (!urlCheck.ok) {
        throw new McpClientError({
          kind: ExternalMcpServerFailureKind.AddressNotAllowed,
          message: urlCheck.error,
        });
      }

      return {
        version: MCP_PROXY_PROTOCOL_VERSION,
        requestId,
        serverId: this.options.serverId || "external-mcp-server",
        transportMode: McpProxyTransportMode.PrivateHttp,
        operation: data.operation,
        timeoutMs: boundedTimeoutMs,
        maxResponseBytes: this.maxResponseBytes,
        ...(this.options.isConnectionTest === true
          ? { isConnectionTest: true }
          : {}),
        clientInfo: {
          name: this.options.clientInfo.name,
          version: this.options.clientInfo.version,
          ...(this.options.clientInfo.title
            ? { title: this.options.clientInfo.title }
            : {}),
        },
        userAgent: this.options.userAgent,
        http: {
          url: urlCheck.value,
          allowPrivateNetwork: this.proxyConfig.allowPrivateNetwork !== false,
        },
        ...(data.params ? { params: data.params } : {}),
      };
    }

    if (!this.proxyConfig.stdio) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: "Stdio MCP proxy configuration is missing stdio settings.",
      });
    }

    return {
      version: MCP_PROXY_PROTOCOL_VERSION,
      requestId,
      serverId: this.options.serverId || "external-mcp-server",
      transportMode: McpProxyTransportMode.Stdio,
      operation: data.operation,
      timeoutMs: boundedTimeoutMs,
      maxResponseBytes: this.maxResponseBytes,
      ...(this.options.isConnectionTest === true
        ? { isConnectionTest: true }
        : {}),
      clientInfo: {
        name: this.options.clientInfo.name,
        version: this.options.clientInfo.version,
        ...(this.options.clientInfo.title
          ? { title: this.options.clientInfo.title }
          : {}),
      },
      userAgent: this.options.userAgent,
      stdio: this.proxyConfig.stdio,
      ...(data.params ? { params: data.params } : {}),
    };
  }

  private async sendOperation(data: {
    operation: McpProxyOperation;
    params?: JSONObject | undefined;
    timeoutMs: number;
    signal?: AbortSignal | undefined;
  }): Promise<McpProxyResponse> {
    if (data.signal?.aborted) {
      throw this.buildCancelledError();
    }

    await this.assertKillSwitchesAndTenantRunner();

    if (data.signal?.aborted) {
      throw this.buildCancelledError();
    }

    const request: McpProxyRequest = this.buildProxyRequest(data);

    const terminalJob: RunnerJob = await this.dispatchWithAbort(
      {
        projectId: this.options.projectId,
        targetRunnerId: this.targetRunnerId,
        request,
        timeoutInMs: request.timeoutMs,
        claimTimeoutInMs: this.claimTimeoutMs,
        ...(this.options.aiRunId ? { aiRunId: this.options.aiRunId } : {}),
        ...(this.options.isConnectionTest === true
          ? { isConnectionTest: true }
          : {}),
      },
      data.signal,
    );

    return this.interpretTerminalJob(terminalJob, request);
  }

  private async dispatchWithAbort(
    input: McpProxyDispatchInput,
    signal?: AbortSignal | undefined,
  ): Promise<RunnerJob> {
    const work: Promise<RunnerJob> = this.options.dispatchJob
      ? this.options.dispatchJob(input)
      : this.dispatchViaRunnerJobService(input);

    if (!signal) {
      return await work;
    }

    if (signal.aborted) {
      work.catch(() => {});
      throw this.buildCancelledError();
    }

    return await new Promise<RunnerJob>(
      (resolve: (job: RunnerJob) => void, reject: (error: Error) => void) => {
        const onAbort: () => void = (): void => {
          reject(this.buildCancelledError());
        };

        signal.addEventListener("abort", onAbort, { once: true });

        work.then(
          (job: RunnerJob) => {
            signal.removeEventListener("abort", onAbort);
            resolve(job);
          },
          (error: unknown) => {
            signal.removeEventListener("abort", onAbort);
            reject(error instanceof Error ? error : new Error(String(error)));
          },
        );
      },
    );
  }

  private async dispatchViaRunnerJobService(
    input: McpProxyDispatchInput,
  ): Promise<RunnerJob> {
    const enqueued: RunnerJob = await RunnerJobService.enqueueMcpProxyJob({
      projectId: input.projectId,
      targetAgentId: input.targetRunnerId,
      request: input.request,
      timeoutInMs: input.timeoutInMs,
      claimTimeoutInMs: input.claimTimeoutInMs,
      ...(input.aiRunId ? { aiRunId: input.aiRunId } : {}),
      ...(input.isConnectionTest === true ? { isConnectionTest: true } : {}),
    });

    if (!enqueued.id) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.Other,
        message: "Could not enqueue the MCP proxy job on the Runner.",
      });
    }

    return await RunnerJobService.pollUntilTerminal({
      jobId: enqueued.id,
      claimTimeoutInMs: input.claimTimeoutInMs,
      executionTimeoutInMs: input.timeoutInMs,
    });
  }

  private interpretTerminalJob(
    job: RunnerJob,
    request: McpProxyRequest,
  ): McpProxyResponse {
    if (job.status === RunnerJobStatus.TimedOut) {
      throw new McpClientError({
        kind: ExternalMcpServerFailureKind.TimedOut,
        message: this.redact(
          job.errorMessage ||
            "The Runner did not finish the MCP proxy call in time.",
        ),
      });
    }

    if (job.status === RunnerJobStatus.Cancelled) {
      throw this.buildCancelledError();
    }

    const rawOutput: string = typeof job.output === "string" ? job.output : "";

    if (rawOutput.trim()) {
      const parsed: ValidationResult<McpProxyResponse> = parseMcpProxyResponse(
        rawOutput,
        this.maxResponseBytes,
      );

      if (!parsed.ok) {
        const isTooLarge: boolean = parsed.error
          .toLowerCase()
          .includes("size limit");

        throw new McpClientError({
          kind: isTooLarge
            ? ExternalMcpServerFailureKind.TooLarge
            : ExternalMcpServerFailureKind.NotAnMcpServer,
          message: this.redact(parsed.error),
        });
      }

      const response: McpProxyResponse = parsed.value;

      if (response.requestId !== request.requestId) {
        throw new McpClientError({
          kind: ExternalMcpServerFailureKind.Other,
          message:
            "The Runner returned an MCP proxy response with a mismatched requestId.",
        });
      }

      if (!response.ok || job.status !== RunnerJobStatus.Succeeded) {
        const failureKind: ExternalMcpServerFailureKind =
          response.error?.kind ?? ExternalMcpServerFailureKind.Other;
        const failureMessage: string =
          response.error?.message ||
          job.errorMessage ||
          "The proxied MCP request failed on the Runner.";

        throw new McpClientError({
          kind: failureKind,
          message: this.redact(failureMessage),
          ...(response.error?.status !== undefined
            ? { status: response.error.status }
            : {}),
          ...(response.error?.rpcCode !== undefined
            ? { rpcCode: response.error.rpcCode }
            : {}),
        });
      }

      return response;
    }

    throw new McpClientError({
      kind:
        job.status === RunnerJobStatus.Failed
          ? ExternalMcpServerFailureKind.Unreachable
          : ExternalMcpServerFailureKind.Other,
      message: this.redact(
        job.errorMessage || "The Runner returned no response for the MCP call.",
      ),
    });
  }

  private buildCancelledError(): McpClientError {
    return new McpClientError({
      kind: ExternalMcpServerFailureKind.Other,
      message: "The request was cancelled.",
    });
  }
}
