import { describe, expect, test } from "@jest/globals";
import { ExternalMcpServerFailureKind } from "../../../../Types/AI/ExternalMcpServer/ExternalMcpServerConnectionCheck";
import {
  DEFAULT_MCP_PROXY_CLAIM_TIMEOUT_MS,
  DEFAULT_MCP_PROXY_RESPONSE_BYTES,
  DEFAULT_MCP_PROXY_TIMEOUT_MS,
  MAX_MCP_PROXY_CLAIM_TIMEOUT_MS,
  MAX_MCP_PROXY_RESPONSE_BYTES,
  MAX_MCP_PROXY_STDIO_ARGS,
  MAX_MCP_PROXY_STDIO_ENV_ENTRIES,
  MAX_MCP_PROXY_TIMEOUT_MS,
  MCP_PROXY_PROTOCOL_VERSION,
  MCP_PROXY_REDACTED_PLACEHOLDER,
  MCP_RUNNER_PROXY_METADATA_KEY,
  MIN_MCP_PROXY_CLAIM_TIMEOUT_MS,
  MIN_MCP_PROXY_RESPONSE_BYTES,
  MIN_MCP_PROXY_TIMEOUT_MS,
  McpProxyOperation,
  McpProxyRequest,
  McpProxyResponse,
  McpProxyTransportMode,
  McpRunnerProxyConfig,
  attachMcpRunnerProxyConfigToHeaders,
  clampMcpProxyClaimTimeoutMs,
  clampMcpProxyResponseBytes,
  clampMcpProxyTimeoutMs,
  extractMcpRunnerProxyConfig,
  isBlockedMcpStdioEnvName,
  isBlockedMetadataHostname,
  isMcpProxyOperation,
  isMcpProxyTransportMode,
  isMcpStdioCommandAllowed,
  parseMcpProxyResponse,
  parseMcpStdioAllowlist,
  redactJsonValueRecursively,
  redactSecretValuesInString,
  serializeMcpProxyResponse,
  validateMcpProxyHttpUrl,
  validateMcpProxyRequest,
  validateMcpRunnerProxyConfig,
  validateMcpStdioCommand,
  validateMcpStdioSpec,
} from "../../../../Types/AI/ExternalMcpServer/McpRunnerProxy";

const RUNNER_UUID: string = "11111111-1111-4111-8111-111111111111";
const SERVER_UUID: string = "22222222-2222-4222-8222-222222222222";

describe("McpRunnerProxy framing, bounds & validators", () => {
  test("recognizes transport modes and operations strictly", () => {
    expect(isMcpProxyTransportMode(McpProxyTransportMode.PrivateHttp)).toBe(
      true,
    );
    expect(isMcpProxyTransportMode(McpProxyTransportMode.Stdio)).toBe(true);
    expect(isMcpProxyTransportMode("StreamableHttp")).toBe(false);
    expect(isMcpProxyTransportMode("")).toBe(false);
    expect(isMcpProxyTransportMode(null)).toBe(false);

    for (const op of [
      McpProxyOperation.Initialize,
      McpProxyOperation.ListTools,
      McpProxyOperation.CallTool,
      McpProxyOperation.Ping,
    ]) {
      expect(isMcpProxyOperation(op)).toBe(true);
    }

    expect(isMcpProxyOperation("Execute")).toBe(false);
    expect(isMcpProxyOperation(undefined)).toBe(false);
  });

  test("clamps timeouts, claim timeouts, and response byte limits into safe bounds", () => {
    expect(clampMcpProxyTimeoutMs(undefined)).toBe(
      DEFAULT_MCP_PROXY_TIMEOUT_MS,
    );
    expect(clampMcpProxyTimeoutMs(-100)).toBe(DEFAULT_MCP_PROXY_TIMEOUT_MS);
    expect(clampMcpProxyTimeoutMs(Number.NaN)).toBe(
      DEFAULT_MCP_PROXY_TIMEOUT_MS,
    );
    expect(clampMcpProxyTimeoutMs(50)).toBe(MIN_MCP_PROXY_TIMEOUT_MS);
    expect(clampMcpProxyTimeoutMs(999_999_999)).toBe(MAX_MCP_PROXY_TIMEOUT_MS);
    expect(clampMcpProxyTimeoutMs(15_000)).toBe(15_000);

    expect(clampMcpProxyClaimTimeoutMs(undefined)).toBe(
      DEFAULT_MCP_PROXY_CLAIM_TIMEOUT_MS,
    );
    expect(clampMcpProxyClaimTimeoutMs(100)).toBe(
      MIN_MCP_PROXY_CLAIM_TIMEOUT_MS,
    );
    expect(clampMcpProxyClaimTimeoutMs(99_999_999)).toBe(
      MAX_MCP_PROXY_CLAIM_TIMEOUT_MS,
    );

    expect(clampMcpProxyResponseBytes(undefined)).toBe(
      DEFAULT_MCP_PROXY_RESPONSE_BYTES,
    );
    expect(clampMcpProxyResponseBytes(10)).toBe(MIN_MCP_PROXY_RESPONSE_BYTES);
    expect(clampMcpProxyResponseBytes(100 * 1024 * 1024)).toBe(
      MAX_MCP_PROXY_RESPONSE_BYTES,
    );
    expect(clampMcpProxyResponseBytes(65536)).toBe(65536);
  });

  test("blocks cloud metadata hostnames in PrivateHttp URLs while permitting private VPC URLs", () => {
    for (const blockedHost of [
      "metadata.google.internal",
      "METADATA.GOOGLE.INTERNAL.",
      "foo.metadata.google.internal",
      "metadata.goog",
      "instance-data",
      "instance-data.ec2.internal",
      "metadata.azure.internal",
      "metadata",
    ]) {
      expect(isBlockedMetadataHostname(blockedHost)).toBe(true);
      expect(
        validateMcpProxyHttpUrl(`http://${blockedHost}/computeMetadata/v1/`).ok,
      ).toBe(false);
    }

    expect(isBlockedMetadataHostname("mcp.internal.corp")).toBe(false);
    expect(validateMcpProxyHttpUrl("http://10.20.30.40:8080/mcp")).toEqual({
      ok: true,
      value: "http://10.20.30.40:8080/mcp",
    });
    expect(
      validateMcpProxyHttpUrl("https://jira-mcp.vpc.internal/sse"),
    ).toEqual({
      ok: true,
      value: "https://jira-mcp.vpc.internal/sse",
    });
    expect(validateMcpProxyHttpUrl("https://user:pass@10.0.0.1/mcp").ok).toBe(
      false,
    );
    expect(validateMcpProxyHttpUrl("file:///etc/passwd").ok).toBe(false);
    expect(
      validateMcpProxyHttpUrl("http://10.0.0.1/mcp\r\nX-Inject: 1").ok,
    ).toBe(false);
  });

  test("validates stdio commands and blocks shell metacharacters, traversal, and relative paths", () => {
    expect(validateMcpStdioCommand("mcp-k8s-server")).toEqual({
      ok: true,
      value: "mcp-k8s-server",
    });
    expect(validateMcpStdioCommand("/usr/local/bin/mcp-k8s")).toEqual({
      ok: true,
      value: "/usr/local/bin/mcp-k8s",
    });

    const badCommands: Array<string> = [
      "",
      "   ",
      "sh -c id",
      "mcp;rm -rf /",
      "mcp|cat /etc/passwd",
      "mcp&id",
      "$(whoami)",
      "`id`",
      "mcp\nid",
      "mcp\u0000bin",
      "./local-bin",
      "../escape",
      "/usr/local/bin/../../bin/sh",
      "/usr/local/bin/./sh",
      "/usr/local/bin/",
      "--option",
      "mcp*",
      "mcp?",
    ];

    for (const cmd of badCommands) {
      expect({ cmd, ok: validateMcpStdioCommand(cmd).ok }).toEqual({
        cmd,
        ok: false,
      });
    }
  });

  test("parses ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST fail-closed and enforces exact matching", () => {
    expect(parseMcpStdioAllowlist(undefined)).toEqual([]);
    expect(parseMcpStdioAllowlist("")).toEqual([]);
    expect(parseMcpStdioAllowlist("   ")).toEqual([]);
    expect(isMcpStdioCommandAllowed("mcp-k8s", [])).toBe(false);

    const parsed: Array<string> = parseMcpStdioAllowlist(
      "mcp-k8s, /opt/mcp/bin/jira-mcp; *, sh -c id\n/opt/mcp/bin/jira-mcp\n../bad",
    );

    expect(parsed).toEqual(["mcp-k8s", "/opt/mcp/bin/jira-mcp"]);
    expect(isMcpStdioCommandAllowed("mcp-k8s", parsed)).toBe(true);
    expect(isMcpStdioCommandAllowed("/opt/mcp/bin/jira-mcp", parsed)).toBe(
      true,
    );
    // Exact match only: bare name must NOT allow arbitrary path, and path must NOT allow bare name!
    expect(isMcpStdioCommandAllowed("/tmp/evil/mcp-k8s", parsed)).toBe(false);
    expect(isMcpStdioCommandAllowed("jira-mcp", parsed)).toBe(false);
    expect(isMcpStdioCommandAllowed("bash", parsed)).toBe(false);
  });

  test("validates stdio spec args, workdir, and blocked env vars", () => {
    expect(
      validateMcpStdioSpec({
        command: "/usr/local/bin/mcp-backstage",
        args: ["--read-only", "--catalog=prod"],
        workingDirectory: "/srv/mcp",
        env: { BACKSTAGE_CLUSTER: "eu-west-1" },
      }),
    ).toEqual({
      ok: true,
      value: {
        command: "/usr/local/bin/mcp-backstage",
        args: ["--read-only", "--catalog=prod"],
        workingDirectory: "/srv/mcp",
        env: { BACKSTAGE_CLUSTER: "eu-west-1" },
      },
    });

    // Too many args
    expect(
      validateMcpStdioSpec({
        command: "mcp-ok",
        args: Array(MAX_MCP_PROXY_STDIO_ARGS + 1).fill("--x"),
      }).ok,
    ).toBe(false);

    // Null byte in arg
    expect(
      validateMcpStdioSpec({
        command: "mcp-ok",
        args: ["good", "bad\u0000arg"],
      }).ok,
    ).toBe(false);

    // Relative / traversal workingDirectory
    expect(
      validateMcpStdioSpec({
        command: "mcp-ok",
        workingDirectory: "relative/dir",
      }).ok,
    ).toBe(false);
    expect(
      validateMcpStdioSpec({
        command: "mcp-ok",
        workingDirectory: "/srv/../etc",
      }).ok,
    ).toBe(false);

    // Blocked env vars
    for (const dangerous of [
      "ONEUPTIME_RUNNER_KEY",
      "ONEUPTIME_RUNNER_ID",
      "ONEUPTIME_INGESTION_KEY",
      "ONEUPTIME_SECRET",
      "LD_PRELOAD",
      "LD_LIBRARY_PATH",
      "DYLD_INSERT_LIBRARIES",
      "NODE_OPTIONS",
      "PATH",
      "HOME",
      "BASH_ENV",
      "PYTHONPATH",
      "IFS",
    ]) {
      expect(isBlockedMcpStdioEnvName(dangerous)).toBe(true);
      expect(
        validateMcpStdioSpec({
          command: "mcp-ok",
          env: { [dangerous]: "evil" },
        }).ok,
      ).toBe(false);
    }

    // Too many env entries
    const manyEnv: Record<string, string> = {};
    for (let i: number = 0; i < MAX_MCP_PROXY_STDIO_ENV_ENTRIES + 1; i++) {
      manyEnv[`VAR_${i}`] = "1";
    }
    expect(validateMcpStdioSpec({ command: "mcp-ok", env: manyEnv }).ok).toBe(
      false,
    );
  });

  test("validates McpRunnerProxyConfig and extracts/attaches metadata fail-closed", () => {
    const validHttp: McpRunnerProxyConfig = {
      runnerId: RUNNER_UUID,
      transportMode: McpProxyTransportMode.PrivateHttp,
      targetUrl: "http://10.0.5.12:8080/mcp",
      allowPrivateNetwork: true,
    };

    expect(validateMcpRunnerProxyConfig(validHttp)).toEqual({
      ok: true,
      value: validHttp,
    });

    // Invalid runnerId UUID rejected
    expect(
      validateMcpRunnerProxyConfig({
        runnerId: "not-a-uuid",
        transportMode: McpProxyTransportMode.PrivateHttp,
      }).ok,
    ).toBe(false);

    // Stdio mode requires stdio spec; PrivateHttp forbids stdio spec
    expect(
      validateMcpRunnerProxyConfig({
        runnerId: RUNNER_UUID,
        transportMode: McpProxyTransportMode.Stdio,
      }).ok,
    ).toBe(false);
    expect(
      validateMcpRunnerProxyConfig({
        runnerId: RUNNER_UUID,
        transportMode: McpProxyTransportMode.PrivateHttp,
        stdio: { command: "mcp-ok" },
      }).ok,
    ).toBe(false);

    // Attach to headers JSONB and extract cleanly
    const headers: ReturnType<typeof attachMcpRunnerProxyConfigToHeaders> =
      attachMcpRunnerProxyConfigToHeaders({ "X-Custom": "val" }, validHttp);
    expect(headers["X-Custom"]).toBe("val");
    expect(headers[MCP_RUNNER_PROXY_METADATA_KEY]).toEqual(validHttp);
    expect(extractMcpRunnerProxyConfig({ server: { headers } })).toEqual({
      kind: "valid",
      config: validHttp,
    });

    // Unconfigured returns kind: "none"
    expect(
      extractMcpRunnerProxyConfig({
        server: { headers: { "X-Api-Key": "k" } },
      }),
    ).toEqual({ kind: "none" });

    // Malformed metadata fails closed (kind: "invalid") instead of kind: "none"
    const malformed: ReturnType<typeof extractMcpRunnerProxyConfig> =
      extractMcpRunnerProxyConfig({
        server: {
          headers: {
            [MCP_RUNNER_PROXY_METADATA_KEY]: {
              runnerId: "bad",
              transportMode: "Stdio",
            },
          },
        },
      });
    expect(malformed.kind).toBe("invalid");
  });

  test("validates McpProxyRequest for PrivateHttp and Stdio and rejects mismatched shapes", () => {
    const validCallReq: McpProxyRequest = {
      version: MCP_PROXY_PROTOCOL_VERSION as 1,
      requestId: "req-1",
      serverId: SERVER_UUID,
      transportMode: McpProxyTransportMode.PrivateHttp,
      operation: McpProxyOperation.CallTool,
      timeoutMs: 10_000,
      maxResponseBytes: 65_536,
      http: {
        url: "http://192.168.1.50:3000/mcp",
        allowPrivateNetwork: true,
      },
      params: {
        name: "list_pods",
        arguments: { namespace: "default" },
      },
    };

    expect(validateMcpProxyRequest(validCallReq).ok).toBe(true);

    // CallTool without tool name rejected
    expect(
      validateMcpProxyRequest({
        ...validCallReq,
        params: { arguments: {} },
      }).ok,
    ).toBe(false);

    // Out-of-range timeout or response cap rejected
    expect(validateMcpProxyRequest({ ...validCallReq, timeoutMs: 10 }).ok).toBe(
      false,
    );
    expect(
      validateMcpProxyRequest({
        ...validCallReq,
        maxResponseBytes: MAX_MCP_PROXY_RESPONSE_BYTES + 1,
      }).ok,
    ).toBe(false);

    // Cross-mode mixing rejected
    expect(
      validateMcpProxyRequest({
        ...validCallReq,
        stdio: { command: "mcp-ok" },
      }).ok,
    ).toBe(false);

    // Wrong protocol version rejected
    expect(validateMcpProxyRequest({ ...validCallReq, version: 2 }).ok).toBe(
      false,
    );
  });

  test("parses and serializes McpProxyResponse with strict byte cap enforcement", () => {
    const okResp: McpProxyResponse = {
      version: 1,
      requestId: "req-42",
      ok: true,
      operation: McpProxyOperation.ListTools,
      transportMode: McpProxyTransportMode.Stdio,
      result: { tools: [{ name: "get_status" }] },
    };

    const raw: string = serializeMcpProxyResponse(okResp, 65_536);
    expect(parseMcpProxyResponse(raw, 65_536)).toEqual({
      ok: true,
      value: okResp,
    });

    // Oversized response fails parse with size limit error
    const bigResp: McpProxyResponse = {
      ...okResp,
      result: { blob: "x".repeat(4000) },
    };
    const bigRaw: string = JSON.stringify(bigResp);
    const parsedBig: ReturnType<typeof parseMcpProxyResponse> =
      parseMcpProxyResponse(bigRaw, 2048);
    expect(parsedBig.ok).toBe(false);
    if (!parsedBig.ok) {
      expect(parsedBig.error).toContain("size limit");
    }

    // serializeMcpProxyResponse downgrades oversized response into bounded TooLarge envelope
    const downgraded: string = serializeMcpProxyResponse(bigResp, 2048);
    const parsedDowngraded: ReturnType<typeof parseMcpProxyResponse> =
      parseMcpProxyResponse(downgraded, 2048);
    expect(parsedDowngraded.ok).toBe(true);
    if (parsedDowngraded.ok) {
      expect(parsedDowngraded.value.ok).toBe(false);
      expect(parsedDowngraded.value.error?.kind).toBe(
        ExternalMcpServerFailureKind.TooLarge,
      );
    }
  });

  test("deeply redacts secrets from strings and nested JSON without breaking JSON", () => {
    // Dynamically constructed dummy tokens (no literal secret signatures in source).
    const secretA: string = ["tok", "private", "vpc", "99887766"].join("_");
    const secretB: string = ["api", "key", 'quoted"slash\\value'].join("_");

    expect(
      redactSecretValuesInString(`Bearer ${secretA} failed with ${secretB}`, [
        secretA,
        secretB,
      ]),
    ).toBe(
      `Bearer ${MCP_PROXY_REDACTED_PLACEHOLDER} failed with ${MCP_PROXY_REDACTED_PLACEHOLDER}`,
    );

    const payload: {
      content: Array<{ type: string; text: string }>;
      nested: { deeper: Array<string | number | boolean> };
    } = {
      content: [
        { type: "text", text: `echo ${secretA}` },
        { type: "text", text: `nested ${secretB}` },
      ],
      nested: { deeper: [secretA, 42, true] },
    };
    const redacted: typeof payload = redactJsonValueRecursively(payload, [
      secretA,
      secretB,
    ]);
    const roundTripped: typeof payload = JSON.parse(
      JSON.stringify(redacted),
    ) as typeof payload;

    expect(JSON.stringify(roundTripped)).not.toContain(secretA);
    expect(JSON.stringify(roundTripped)).not.toContain(secretB);
    expect(roundTripped.content[0]?.text).toBe(
      `echo ${MCP_PROXY_REDACTED_PLACEHOLDER}`,
    );
    expect(roundTripped.content[1]?.text).toBe(
      `nested ${MCP_PROXY_REDACTED_PLACEHOLDER}`,
    );
    expect(roundTripped.nested.deeper).toEqual([
      MCP_PROXY_REDACTED_PLACEHOLDER,
      42,
      true,
    ]);
  });
});
