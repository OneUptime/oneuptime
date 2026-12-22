import { JSONObject } from "../../JSON";
import {
  ExternalMcpServerFailureKind,
  isExternalMcpServerFailureKind,
} from "./ExternalMcpServerConnectionCheck";
import {
  EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
  MAX_EXTERNAL_MCP_RESPONSE_BYTES,
  MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
  MAX_EXTERNAL_MCP_URL_CHARS,
  MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
} from "./ExternalMcpServerLimits";

/*
 * FRAMED MCP PROXY TUNNEL THROUGH ONEUPTIME RUNNER (issue #13206).
 *
 * External MCP connections on OneUptime Cloud normally speak public HTTP/SSE
 * only (blocking RFC1918 addresses) and cannot spawn local stdio MCP servers.
 * Routing an ExternalMcpServer through a customer's own project Runner via an
 * `McpProxy` RunnerJob lets OneUptime AI reach private-VPC HTTP/SSE servers
 * and strictly allowlisted stdio MCP servers inside the customer's network,
 * while keeping all read-only marks, rug-pull fingerprinting, approval cards,
 * and Project.enableAi kill-switch checks enforced server-side.
 *
 * Shared by Common Server and packages/Runner, so it imports only pure types
 * and has zero Node/server dependencies.
 */

export type McpProxyProtocolVersion = 1;
export const MCP_PROXY_PROTOCOL_VERSION: McpProxyProtocolVersion = 1;

/*
 * Reserved key inside ExternalMcpServer.headers (JSONB, encrypted at rest)
 * where a server's optional Runner proxy configuration may be stored without
 * adding Postgres columns. readExternalMcpServerHeaders ignores non-string
 * entries, so this metadata is never forwarded as an HTTP header.
 */
export const MCP_RUNNER_PROXY_METADATA_KEY: string = "_oneuptimeRunnerProxy";

// Ephemeral claim-time credential envelope carrying sign-in headers to the Runner.
export const MCP_PROXY_CREDENTIAL_TYPE: string = "McpProxyHeaders";

/*
 * Runner environment variable listing executables approved for stdio MCP
 * execution (comma, semicolon, or newline separated). Unset or empty refuses
 * every stdio MCP call (fail-closed).
 */
export const MCP_PROXY_STDIO_ALLOWLIST_ENV_VAR: string =
  "ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST";

export const MIN_MCP_PROXY_TIMEOUT_MS: number =
  MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS;
export const DEFAULT_MCP_PROXY_TIMEOUT_MS: number = 30 * 1000;
export const MAX_MCP_PROXY_TIMEOUT_MS: number =
  MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS;
export const DEFAULT_MCP_PROXY_TOOL_CALL_TIMEOUT_MS: number =
  EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS;

export const MIN_MCP_PROXY_CLAIM_TIMEOUT_MS: number = 5 * 1000;
export const DEFAULT_MCP_PROXY_CLAIM_TIMEOUT_MS: number = 30 * 1000;
export const MAX_MCP_PROXY_CLAIM_TIMEOUT_MS: number = 5 * 60 * 1000;

export const MIN_MCP_PROXY_RESPONSE_BYTES: number = 1024;
export const DEFAULT_MCP_PROXY_RESPONSE_BYTES: number =
  MAX_EXTERNAL_MCP_RESPONSE_BYTES;
export const MAX_MCP_PROXY_RESPONSE_BYTES: number =
  MAX_EXTERNAL_MCP_RESPONSE_BYTES;

export const MAX_MCP_PROXY_STDIO_COMMAND_CHARS: number = 512;
export const MAX_MCP_PROXY_STDIO_ARGS: number = 64;
export const MAX_MCP_PROXY_STDIO_ARG_CHARS: number = 4096;
export const MAX_MCP_PROXY_STDIO_WORKDIR_CHARS: number = 1024;
export const MAX_MCP_PROXY_STDIO_ENV_ENTRIES: number = 32;
export const MAX_MCP_PROXY_STDIO_ENV_KEY_CHARS: number = 128;
export const MAX_MCP_PROXY_STDIO_ENV_VALUE_CHARS: number = 4096;

export const MCP_PROXY_REDACTED_PLACEHOLDER: string = "[REDACTED]";

export enum McpProxyTransportMode {
  PrivateHttp = "PrivateHttp",
  Stdio = "Stdio",
}

export enum McpProxyOperation {
  Initialize = "Initialize",
  ListTools = "ListTools",
  CallTool = "CallTool",
  Ping = "Ping",
}

export interface McpProxyHttpTarget {
  url: string;
  /*
   * Explicit opt-in for customer RFC1918 / ULA private VPC addresses inside
   * the Runner's network. Cloud metadata (169.254.169.254, fd00:ec2::254,
   * etc.), link-local, loopback, and reserved ranges remain ALWAYS blocked.
   */
  allowPrivateNetwork: boolean;
}

export interface McpProxyStdioSpec {
  command: string;
  args?: Array<string> | undefined;
  workingDirectory?: string | undefined;
  env?: Record<string, string> | undefined;
}

export interface McpRunnerProxyConfig {
  runnerId: string;
  transportMode: McpProxyTransportMode;
  targetUrl?: string | undefined;
  allowPrivateNetwork?: boolean | undefined;
  stdio?: McpProxyStdioSpec | undefined;
  claimTimeoutMs?: number | undefined;
}

export interface McpProxyClientInfoPayload {
  name: string;
  title?: string | undefined;
  version: string;
}

export interface McpProxyRequest {
  version: 1;
  requestId: string;
  serverId: string;
  transportMode: McpProxyTransportMode;
  operation: McpProxyOperation;
  timeoutMs: number;
  maxResponseBytes: number;
  isConnectionTest?: boolean | undefined;
  clientInfo?: McpProxyClientInfoPayload | undefined;
  userAgent?: string | undefined;
  http?: McpProxyHttpTarget | undefined;
  stdio?: McpProxyStdioSpec | undefined;
  params?: JSONObject | undefined;
}

export interface McpProxyErrorPayload {
  kind: ExternalMcpServerFailureKind;
  message: string;
  status?: number | undefined;
  rpcCode?: number | undefined;
}

export interface McpProxyResponse {
  version: 1;
  requestId: string;
  ok: boolean;
  operation: McpProxyOperation;
  transportMode: McpProxyTransportMode;
  resolvedHttpTransport?: "StreamableHttp" | "Sse" | undefined;
  result?: JSONObject | undefined;
  error?: McpProxyErrorPayload | undefined;
  responseBytes?: number | undefined;
  durationMs?: number | undefined;
}

export interface McpProxyOAuthCredentialPayload {
  tokenUrl: string;
  clientId: string;
  clientSecret: string;
  scope?: string | undefined;
  audience?: string | undefined;
}

export interface McpProxyCredentialPayload {
  credentialType: typeof MCP_PROXY_CREDENTIAL_TYPE;
  headers?: Record<string, string> | undefined;
  oauth?: McpProxyOAuthCredentialPayload | undefined;
}

export type ValidationResult<T> =
  | { ok: true; value: T }
  | { ok: false; error: string };

/*
 * Environment variables that a stdio MCP configuration may NEVER supply:
 * the Runner's own credentials, dynamic linker / runtime code-injection hooks,
 * shell startup hooks, or PATH/HOME overrides.
 */
export const MCP_PROXY_BLOCKED_STDIO_ENV_PREFIXES: ReadonlyArray<string> = [
  "ONEUPTIME_RUNNER_",
  "LD_",
  "DYLD_",
  "BASH_FUNC_",
];

export const MCP_PROXY_BLOCKED_STDIO_ENV_NAMES: ReadonlyArray<string> = [
  "ONEUPTIME_INGESTION_KEY",
  "ONEUPTIME_SECRET",
  "ONEUPTIME_GIT_ACCESS_TOKEN",
  "GIT_ASKPASS",
  "SSH_ASKPASS",
  "PATH",
  "HOME",
  "SHELL",
  "NODE_OPTIONS",
  "NODE_PATH",
  "NODE_EXTRA_CA_CERTS",
  "NODE_TLS_REJECT_UNAUTHORIZED",
  "PYTHONPATH",
  "PYTHONSTARTUP",
  "PYTHONHOME",
  "RUBYOPT",
  "RUBYLIB",
  "PERL5OPT",
  "PERL5LIB",
  "BASH_ENV",
  "ENV",
  "CDPATH",
  "IFS",
  "PROMPT_COMMAND",
  "SHELLOPTS",
  "ZDOTDIR",
  "GCONV_PATH",
  "HOSTALIASES",
  "LOCALDOMAIN",
  "RES_OPTIONS",
];

// Cloud metadata hostnames & literal IPs always blocked before any DNS lookup.
export const MCP_PROXY_BLOCKED_METADATA_HOSTNAMES: ReadonlyArray<string> = [
  "metadata.google.internal",
  "metadata.goog",
  "metadata",
  "instance-data",
  "instance-data.ec2.internal",
  "metadata.azure.internal",
  "metadata.tencentyun.com",
  "metadata.packet.net",
  "metadata.platformequinix.com",
  "169.254.169.254",
  "169.254.169.253",
  "169.254.170.2",
  "100.100.100.200",
  "168.63.129.16",
  "192.0.0.192",
  "fd00:ec2::254",
  "fd20:ce::254",
  "::ffff:169.254.169.254",
  "::ffff:a9fe:a9fe",
];

const UUID_REGEX: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

const ENV_KEY_REGEX: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;

// Shell metacharacters / globbing characters forbidden in executable names.
const SHELL_METACHARACTERS: ReadonlyArray<string> = [
  ";",
  "|",
  "&",
  "$",
  "`",
  "(",
  ")",
  "<",
  ">",
  '"',
  "'",
  "\\",
  "*",
  "?",
  "[",
  "]",
  "{",
  "}",
  "~",
  "!",
  "#",
  "\n",
  "\r",
  "\t",
  " ",
];

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function hasControlCharacters(text: string): boolean {
  for (let index: number = 0; index < text.length; index++) {
    const code: number = text.charCodeAt(index);

    if (code < 32 || code === 127) {
      return true;
    }
  }

  return false;
}

function hasNullByte(text: string): boolean {
  return text.indexOf("\u0000") !== -1;
}

function utf8ByteLength(text: string): number {
  if (
    typeof Buffer !== "undefined" &&
    typeof Buffer.byteLength === "function"
  ) {
    return Buffer.byteLength(text, "utf8");
  }

  return new TextEncoder().encode(text).length;
}

export function isValidUuid(value: unknown): value is string {
  return typeof value === "string" && UUID_REGEX.test(value.trim());
}

export function isMcpProxyTransportMode(
  value: unknown,
): value is McpProxyTransportMode {
  return (
    value === McpProxyTransportMode.PrivateHttp ||
    value === McpProxyTransportMode.Stdio
  );
}

export function isMcpProxyOperation(
  value: unknown,
): value is McpProxyOperation {
  return (
    value === McpProxyOperation.Initialize ||
    value === McpProxyOperation.ListTools ||
    value === McpProxyOperation.CallTool ||
    value === McpProxyOperation.Ping
  );
}

export function clampMcpProxyTimeoutMs(
  value: unknown,
  fallback: number = DEFAULT_MCP_PROXY_TIMEOUT_MS,
): number {
  const safeFallback: number = Math.min(
    MAX_MCP_PROXY_TIMEOUT_MS,
    Math.max(MIN_MCP_PROXY_TIMEOUT_MS, Math.round(fallback)),
  );

  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return safeFallback;
  }

  return Math.min(
    MAX_MCP_PROXY_TIMEOUT_MS,
    Math.max(MIN_MCP_PROXY_TIMEOUT_MS, Math.round(value)),
  );
}

export function clampMcpProxyClaimTimeoutMs(
  value: unknown,
  fallback: number = DEFAULT_MCP_PROXY_CLAIM_TIMEOUT_MS,
): number {
  const safeFallback: number = Math.min(
    MAX_MCP_PROXY_CLAIM_TIMEOUT_MS,
    Math.max(MIN_MCP_PROXY_CLAIM_TIMEOUT_MS, Math.round(fallback)),
  );

  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return safeFallback;
  }

  return Math.min(
    MAX_MCP_PROXY_CLAIM_TIMEOUT_MS,
    Math.max(MIN_MCP_PROXY_CLAIM_TIMEOUT_MS, Math.round(value)),
  );
}

export function clampMcpProxyResponseBytes(
  value: unknown,
  fallback: number = DEFAULT_MCP_PROXY_RESPONSE_BYTES,
): number {
  const safeFallback: number = Math.min(
    MAX_MCP_PROXY_RESPONSE_BYTES,
    Math.max(MIN_MCP_PROXY_RESPONSE_BYTES, Math.round(fallback)),
  );

  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return safeFallback;
  }

  return Math.min(
    MAX_MCP_PROXY_RESPONSE_BYTES,
    Math.max(MIN_MCP_PROXY_RESPONSE_BYTES, Math.round(value)),
  );
}

export function isBlockedMetadataHostname(hostname: string): boolean {
  const normalized: string = hostname
    .trim()
    .toLowerCase()
    .replace(/\.+$/, "")
    .replace(/^\[|\]$/g, "");

  if (!normalized) {
    return true;
  }

  if (MCP_PROXY_BLOCKED_METADATA_HOSTNAMES.includes(normalized)) {
    return true;
  }

  if (
    normalized.startsWith("169.254.") ||
    normalized.startsWith("fd00:ec2:") ||
    normalized.endsWith(".metadata.google.internal") ||
    normalized.endsWith(".metadata.goog") ||
    normalized.endsWith(".metadata.azure.internal")
  ) {
    return true;
  }

  return false;
}

export function isBlockedMcpStdioEnvName(name: string): boolean {
  const upper: string = name.trim().toUpperCase();

  if (!upper) {
    return true;
  }

  if (MCP_PROXY_BLOCKED_STDIO_ENV_NAMES.includes(upper)) {
    return true;
  }

  return MCP_PROXY_BLOCKED_STDIO_ENV_PREFIXES.some((prefix: string) => {
    return upper.startsWith(prefix);
  });
}

/*
 * Validates a stdio executable name or path: no shell metacharacters, no
 * whitespace, no control/null chars, no leading dash, and no relative parent
 * traversal (".."). Relative paths with slashes (e.g. "./bin/mcp") are
 * refused: use either a bare executable name or an absolute path.
 */
export function validateMcpStdioCommand(
  value: unknown,
): ValidationResult<string> {
  if (typeof value !== "string") {
    return { ok: false, error: "Stdio command must be a non-empty string." };
  }

  const command: string = value.trim();

  if (!command) {
    return { ok: false, error: "Stdio command is required." };
  }

  if (command.length > MAX_MCP_PROXY_STDIO_COMMAND_CHARS) {
    return {
      ok: false,
      error: `Stdio command can be at most ${MAX_MCP_PROXY_STDIO_COMMAND_CHARS} characters long.`,
    };
  }

  if (hasNullByte(command) || hasControlCharacters(command)) {
    return {
      ok: false,
      error: "Stdio command cannot contain control characters or null bytes.",
    };
  }

  for (const ch of SHELL_METACHARACTERS) {
    if (command.includes(ch)) {
      return {
        ok: false,
        error:
          "Stdio command cannot contain whitespace, quotes, or shell metacharacters.",
      };
    }
  }

  if (command.startsWith("-")) {
    return { ok: false, error: "Stdio command cannot start with '-'." };
  }

  if (command.includes("/")) {
    if (!command.startsWith("/")) {
      return {
        ok: false,
        error:
          "Stdio command with a path separator must be an absolute path starting with '/'.",
      };
    }

    const segments: Array<string> = command.split("/");

    if (
      segments.some((segment: string): boolean => {
        return segment === ".." || segment === ".";
      }) ||
      command.endsWith("/")
    ) {
      return {
        ok: false,
        error:
          "Stdio command path cannot contain '.' or '..' traversal segments or end with '/'.",
      };
    }
  }

  return { ok: true, value: command };
}

/*
 * Parses ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST into a deduplicated list of
 * valid executable names or absolute paths. Invalid entries (wildcards, shell
 * metacharacters, traversal) are ignored so a typo can never widen policy.
 * Empty or unset returns [] (fail-closed).
 */
export function parseMcpStdioAllowlist(
  raw: string | null | undefined,
): Array<string> {
  if (typeof raw !== "string" || !raw.trim()) {
    return [];
  }

  const allowed: Array<string> = [];
  const seen: Set<string> = new Set<string>();

  for (const part of raw.split(/[,;\r\n]+/)) {
    const trimmed: string = part.trim();

    if (!trimmed) {
      continue;
    }

    const checked: ValidationResult<string> = validateMcpStdioCommand(trimmed);

    if (!checked.ok) {
      continue;
    }

    if (!seen.has(checked.value)) {
      seen.add(checked.value);
      allowed.push(checked.value);
    }
  }

  return allowed;
}

/*
 * Strict exact allowlist check (fail-closed). An empty allowlist denies every
 * executable. Exact string equality prevents path-hijacking (a bare name in
 * the allowlist never approves an arbitrary absolute path, and vice versa).
 */
export function isMcpStdioCommandAllowed(
  command: string,
  allowlist: ReadonlyArray<string>,
): boolean {
  if (!Array.isArray(allowlist) || allowlist.length === 0) {
    return false;
  }

  const checked: ValidationResult<string> = validateMcpStdioCommand(command);

  if (!checked.ok) {
    return false;
  }

  return allowlist.includes(checked.value);
}

export function validateMcpStdioSpec(
  raw: unknown,
): ValidationResult<McpProxyStdioSpec> {
  if (!isPlainObject(raw)) {
    return { ok: false, error: "Stdio configuration must be an object." };
  }

  const commandResult: ValidationResult<string> = validateMcpStdioCommand(
    raw["command"],
  );

  if (!commandResult.ok) {
    return commandResult;
  }

  let args: Array<string> | undefined = undefined;

  if (raw["args"] !== undefined) {
    if (!Array.isArray(raw["args"])) {
      return { ok: false, error: "Stdio args must be an array of strings." };
    }

    if (raw["args"].length > MAX_MCP_PROXY_STDIO_ARGS) {
      return {
        ok: false,
        error: `Stdio args can have at most ${MAX_MCP_PROXY_STDIO_ARGS} entries.`,
      };
    }

    args = [];

    for (const item of raw["args"]) {
      if (typeof item !== "string") {
        return { ok: false, error: "Each stdio argument must be a string." };
      }

      if (item.length > MAX_MCP_PROXY_STDIO_ARG_CHARS) {
        return {
          ok: false,
          error: `Each stdio argument can be at most ${MAX_MCP_PROXY_STDIO_ARG_CHARS} characters long.`,
        };
      }

      if (hasNullByte(item)) {
        return {
          ok: false,
          error: "Stdio arguments cannot contain null bytes.",
        };
      }

      args.push(item);
    }
  }

  let workingDirectory: string | undefined = undefined;

  if (raw["workingDirectory"] !== undefined && raw["workingDirectory"] !== "") {
    if (typeof raw["workingDirectory"] !== "string") {
      return {
        ok: false,
        error: "Stdio workingDirectory must be an absolute path string.",
      };
    }

    const dir: string = raw["workingDirectory"].trim();

    if (dir.length > MAX_MCP_PROXY_STDIO_WORKDIR_CHARS) {
      return {
        ok: false,
        error: `Stdio workingDirectory can be at most ${MAX_MCP_PROXY_STDIO_WORKDIR_CHARS} characters long.`,
      };
    }

    if (hasNullByte(dir) || hasControlCharacters(dir)) {
      return {
        ok: false,
        error:
          "Stdio workingDirectory cannot contain control characters or null bytes.",
      };
    }

    if (!dir.startsWith("/")) {
      return {
        ok: false,
        error: "Stdio workingDirectory must be an absolute path.",
      };
    }

    const segments: Array<string> = dir.split("/");

    if (
      segments.some((segment: string): boolean => {
        return segment === "..";
      })
    ) {
      return {
        ok: false,
        error: "Stdio workingDirectory cannot contain '..' traversal segments.",
      };
    }

    workingDirectory = dir;
  }

  /*
   * The environment the configuration gives the command. Not named env:
   * in the server's code, env[name] reads OneUptime's own environment
   * (Tests/Ops/ComposeSettingsByName.test.js).
   */
  let stdioEnv: Record<string, string> | undefined = undefined;

  if (raw["env"] !== undefined) {
    if (!isPlainObject(raw["env"])) {
      return {
        ok: false,
        error: "Stdio env must be an object of string names and values.",
      };
    }

    const entries: Array<[string, unknown]> = Object.entries(raw["env"]);

    if (entries.length > MAX_MCP_PROXY_STDIO_ENV_ENTRIES) {
      return {
        ok: false,
        error: `Stdio env can have at most ${MAX_MCP_PROXY_STDIO_ENV_ENTRIES} entries.`,
      };
    }

    stdioEnv = {};

    for (const [rawKey, rawVal] of entries) {
      const key: string = rawKey.trim();

      if (
        !key ||
        key.length > MAX_MCP_PROXY_STDIO_ENV_KEY_CHARS ||
        !ENV_KEY_REGEX.test(key)
      ) {
        return {
          ok: false,
          error: `Stdio env key "${key.slice(0, 40)}" is not a valid environment variable name.`,
        };
      }

      if (isBlockedMcpStdioEnvName(key)) {
        return {
          ok: false,
          error: `Stdio env key "${key}" is reserved and cannot be set by an MCP server configuration.`,
        };
      }

      if (typeof rawVal !== "string") {
        return {
          ok: false,
          error: `Stdio env value for "${key}" must be a string.`,
        };
      }

      if (rawVal.length > MAX_MCP_PROXY_STDIO_ENV_VALUE_CHARS) {
        return {
          ok: false,
          error: `Stdio env value for "${key}" can be at most ${MAX_MCP_PROXY_STDIO_ENV_VALUE_CHARS} characters long.`,
        };
      }

      if (hasNullByte(rawVal)) {
        return {
          ok: false,
          error: `Stdio env value for "${key}" cannot contain null bytes.`,
        };
      }

      stdioEnv[key] = rawVal;
    }
  }

  return {
    ok: true,
    value: {
      command: commandResult.value,
      ...(args !== undefined ? { args } : {}),
      ...(workingDirectory !== undefined ? { workingDirectory } : {}),
      ...(stdioEnv !== undefined ? { env: stdioEnv } : {}),
    },
  };
}

export function validateMcpProxyHttpUrl(
  value: unknown,
): ValidationResult<string> {
  if (typeof value !== "string" || !value.trim()) {
    return { ok: false, error: "Private HTTP MCP target URL is required." };
  }

  const trimmed: string = value.trim();

  if (trimmed.length > MAX_EXTERNAL_MCP_URL_CHARS) {
    return {
      ok: false,
      error: `Private HTTP MCP target URL can be at most ${MAX_EXTERNAL_MCP_URL_CHARS} characters long.`,
    };
  }

  if (hasNullByte(trimmed) || hasControlCharacters(trimmed)) {
    return {
      ok: false,
      error:
        "Private HTTP MCP target URL cannot contain control characters or null bytes.",
    };
  }

  let parsed: URL;

  try {
    parsed = new URL(trimmed);
  } catch {
    return {
      ok: false,
      error: "Private HTTP MCP target URL is not a valid URL.",
    };
  }

  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return {
      ok: false,
      error: "Private HTTP MCP target URL must use http:// or https://.",
    };
  }

  if (!parsed.hostname) {
    return {
      ok: false,
      error: "Private HTTP MCP target URL must include a hostname.",
    };
  }

  if (parsed.username || parsed.password) {
    return {
      ok: false,
      error:
        "Private HTTP MCP target URL cannot contain embedded credentials. Configure Authentication instead.",
    };
  }

  if (isBlockedMetadataHostname(parsed.hostname)) {
    return {
      ok: false,
      error:
        "Private HTTP MCP target URL points to a blocked cloud metadata host.",
    };
  }

  return { ok: true, value: trimmed };
}

export function validateMcpRunnerProxyConfig(
  raw: unknown,
): ValidationResult<McpRunnerProxyConfig> {
  if (!isPlainObject(raw)) {
    return {
      ok: false,
      error: "Runner proxy configuration must be an object.",
    };
  }

  if (!isValidUuid(raw["runnerId"])) {
    return {
      ok: false,
      error: "Runner proxy configuration requires a valid runnerId UUID.",
    };
  }

  const runnerId: string = (raw["runnerId"] as string).trim();
  const transportMode: unknown = raw["transportMode"];

  if (!isMcpProxyTransportMode(transportMode)) {
    return {
      ok: false,
      error: "Runner proxy transportMode must be PrivateHttp or Stdio.",
    };
  }

  let targetUrl: string | undefined = undefined;

  if (raw["targetUrl"] !== undefined && raw["targetUrl"] !== "") {
    const urlCheck: ValidationResult<string> = validateMcpProxyHttpUrl(
      raw["targetUrl"],
    );

    if (!urlCheck.ok) {
      return urlCheck;
    }

    targetUrl = urlCheck.value;
  }

  let allowPrivateNetwork: boolean | undefined = undefined;

  if (raw["allowPrivateNetwork"] !== undefined) {
    if (typeof raw["allowPrivateNetwork"] !== "boolean") {
      return {
        ok: false,
        error: "Runner proxy allowPrivateNetwork must be a boolean.",
      };
    }

    allowPrivateNetwork = raw["allowPrivateNetwork"];
  }

  let stdio: McpProxyStdioSpec | undefined = undefined;

  if (transportMode === McpProxyTransportMode.Stdio) {
    const stdioCheck: ValidationResult<McpProxyStdioSpec> =
      validateMcpStdioSpec(raw["stdio"]);

    if (!stdioCheck.ok) {
      return stdioCheck;
    }

    stdio = stdioCheck.value;
  } else if (raw["stdio"] !== undefined) {
    return {
      ok: false,
      error: "Stdio configuration is only allowed when transportMode is Stdio.",
    };
  }

  let claimTimeoutMs: number | undefined = undefined;

  if (raw["claimTimeoutMs"] !== undefined) {
    if (
      typeof raw["claimTimeoutMs"] !== "number" ||
      !Number.isFinite(raw["claimTimeoutMs"]) ||
      raw["claimTimeoutMs"] <= 0
    ) {
      return {
        ok: false,
        error: "Runner proxy claimTimeoutMs must be a positive number.",
      };
    }

    claimTimeoutMs = clampMcpProxyClaimTimeoutMs(raw["claimTimeoutMs"]);
  }

  return {
    ok: true,
    value: {
      runnerId,
      transportMode,
      ...(targetUrl !== undefined ? { targetUrl } : {}),
      ...(allowPrivateNetwork !== undefined ? { allowPrivateNetwork } : {}),
      ...(stdio !== undefined ? { stdio } : {}),
      ...(claimTimeoutMs !== undefined ? { claimTimeoutMs } : {}),
    },
  };
}

export function validateMcpProxyRequest(
  raw: unknown,
): ValidationResult<McpProxyRequest> {
  if (!isPlainObject(raw)) {
    return { ok: false, error: "MCP proxy request payload must be an object." };
  }

  if (raw["version"] !== MCP_PROXY_PROTOCOL_VERSION) {
    return {
      ok: false,
      error: `Unsupported MCP proxy protocol version: ${String(raw["version"])}.`,
    };
  }

  const requestId: unknown = raw["requestId"];

  if (
    typeof requestId !== "string" ||
    !requestId.trim() ||
    requestId.trim().length > 128
  ) {
    return { ok: false, error: "MCP proxy request requires a requestId." };
  }

  const serverId: unknown = raw["serverId"];

  if (
    typeof serverId !== "string" ||
    !serverId.trim() ||
    serverId.trim().length > 128
  ) {
    return { ok: false, error: "MCP proxy request requires a serverId." };
  }

  const transportMode: unknown = raw["transportMode"];

  if (!isMcpProxyTransportMode(transportMode)) {
    return {
      ok: false,
      error: "MCP proxy request transportMode must be PrivateHttp or Stdio.",
    };
  }

  const operation: unknown = raw["operation"];

  if (!isMcpProxyOperation(operation)) {
    return {
      ok: false,
      error:
        "MCP proxy request operation must be Initialize, ListTools, CallTool, or Ping.",
    };
  }

  if (
    typeof raw["timeoutMs"] !== "number" ||
    !Number.isFinite(raw["timeoutMs"]) ||
    raw["timeoutMs"] < MIN_MCP_PROXY_TIMEOUT_MS ||
    raw["timeoutMs"] > MAX_MCP_PROXY_TIMEOUT_MS
  ) {
    return {
      ok: false,
      error: `MCP proxy request timeoutMs must be between ${MIN_MCP_PROXY_TIMEOUT_MS} and ${MAX_MCP_PROXY_TIMEOUT_MS}.`,
    };
  }

  if (
    typeof raw["maxResponseBytes"] !== "number" ||
    !Number.isFinite(raw["maxResponseBytes"]) ||
    raw["maxResponseBytes"] < MIN_MCP_PROXY_RESPONSE_BYTES ||
    raw["maxResponseBytes"] > MAX_MCP_PROXY_RESPONSE_BYTES
  ) {
    return {
      ok: false,
      error: `MCP proxy request maxResponseBytes must be between ${MIN_MCP_PROXY_RESPONSE_BYTES} and ${MAX_MCP_PROXY_RESPONSE_BYTES}.`,
    };
  }

  let http: McpProxyHttpTarget | undefined = undefined;
  let stdio: McpProxyStdioSpec | undefined = undefined;

  if (transportMode === McpProxyTransportMode.PrivateHttp) {
    if (raw["stdio"] !== undefined) {
      return {
        ok: false,
        error: "PrivateHttp MCP proxy request cannot include stdio config.",
      };
    }

    if (!isPlainObject(raw["http"])) {
      return {
        ok: false,
        error: "PrivateHttp MCP proxy request requires an http target object.",
      };
    }

    const urlCheck: ValidationResult<string> = validateMcpProxyHttpUrl(
      raw["http"]["url"],
    );

    if (!urlCheck.ok) {
      return urlCheck;
    }

    http = {
      url: urlCheck.value,
      allowPrivateNetwork: raw["http"]["allowPrivateNetwork"] === true,
    };
  } else {
    if (raw["http"] !== undefined) {
      return {
        ok: false,
        error: "Stdio MCP proxy request cannot include http config.",
      };
    }

    const stdioCheck: ValidationResult<McpProxyStdioSpec> =
      validateMcpStdioSpec(raw["stdio"]);

    if (!stdioCheck.ok) {
      return stdioCheck;
    }

    stdio = stdioCheck.value;
  }

  let params: JSONObject | undefined = undefined;

  if (raw["params"] !== undefined) {
    if (!isPlainObject(raw["params"])) {
      return {
        ok: false,
        error: "MCP proxy request params must be a JSON object.",
      };
    }

    params = raw["params"] as JSONObject;
  }

  if (operation === McpProxyOperation.CallTool) {
    const toolName: unknown = params?.["name"];

    if (typeof toolName !== "string" || !toolName.trim()) {
      return {
        ok: false,
        error: "CallTool MCP proxy request requires params.name.",
      };
    }

    if (
      params?.["arguments"] !== undefined &&
      !isPlainObject(params["arguments"])
    ) {
      return {
        ok: false,
        error: "CallTool MCP proxy request params.arguments must be an object.",
      };
    }
  }

  let clientInfo: McpProxyClientInfoPayload | undefined = undefined;

  if (raw["clientInfo"] !== undefined) {
    if (
      !isPlainObject(raw["clientInfo"]) ||
      typeof raw["clientInfo"]["name"] !== "string" ||
      typeof raw["clientInfo"]["version"] !== "string"
    ) {
      return {
        ok: false,
        error: "MCP proxy request clientInfo must have name and version.",
      };
    }

    clientInfo = {
      name: raw["clientInfo"]["name"].slice(0, 128),
      version: raw["clientInfo"]["version"].slice(0, 64),
      ...(typeof raw["clientInfo"]["title"] === "string"
        ? { title: raw["clientInfo"]["title"].slice(0, 128) }
        : {}),
    };
  }

  return {
    ok: true,
    value: {
      version: MCP_PROXY_PROTOCOL_VERSION,
      requestId: requestId.trim(),
      serverId: serverId.trim(),
      transportMode,
      operation,
      timeoutMs: Math.round(raw["timeoutMs"]),
      maxResponseBytes: Math.round(raw["maxResponseBytes"]),
      ...(raw["isConnectionTest"] === true ? { isConnectionTest: true } : {}),
      ...(clientInfo ? { clientInfo } : {}),
      ...(typeof raw["userAgent"] === "string" && raw["userAgent"].trim()
        ? { userAgent: raw["userAgent"].trim().slice(0, 256) }
        : {}),
      ...(http ? { http } : {}),
      ...(stdio ? { stdio } : {}),
      ...(params ? { params } : {}),
    },
  };
}

export function parseMcpProxyResponse(
  rawText: string,
  maxBytes: number = DEFAULT_MCP_PROXY_RESPONSE_BYTES,
): ValidationResult<McpProxyResponse> {
  const cap: number = clampMcpProxyResponseBytes(maxBytes);

  if (typeof rawText !== "string" || !rawText.trim()) {
    return {
      ok: false,
      error: "Runner returned an empty MCP proxy response.",
    };
  }

  const byteLen: number = utf8ByteLength(rawText);

  if (byteLen > cap) {
    return {
      ok: false,
      error: `MCP proxy response exceeded the ${Math.round(cap / 1024)} KB size limit.`,
    };
  }

  let parsed: unknown;

  try {
    parsed = JSON.parse(rawText);
  } catch {
    return {
      ok: false,
      error: "Runner returned an invalid JSON MCP proxy response.",
    };
  }

  if (!isPlainObject(parsed)) {
    return {
      ok: false,
      error: "MCP proxy response must be a JSON object.",
    };
  }

  if (parsed["version"] !== MCP_PROXY_PROTOCOL_VERSION) {
    return {
      ok: false,
      error: `Unsupported MCP proxy response version: ${String(parsed["version"])}.`,
    };
  }

  if (typeof parsed["requestId"] !== "string" || !parsed["requestId"].trim()) {
    return {
      ok: false,
      error: "MCP proxy response is missing requestId.",
    };
  }

  if (typeof parsed["ok"] !== "boolean") {
    return {
      ok: false,
      error: "MCP proxy response is missing boolean ok status.",
    };
  }

  if (!isMcpProxyOperation(parsed["operation"])) {
    return {
      ok: false,
      error: "MCP proxy response has an invalid operation.",
    };
  }

  if (!isMcpProxyTransportMode(parsed["transportMode"])) {
    return {
      ok: false,
      error: "MCP proxy response has an invalid transportMode.",
    };
  }

  const resolvedHttpTransport: "StreamableHttp" | "Sse" | undefined =
    parsed["resolvedHttpTransport"] === "StreamableHttp" ||
    parsed["resolvedHttpTransport"] === "Sse"
      ? parsed["resolvedHttpTransport"]
      : undefined;

  let result: JSONObject | undefined = undefined;

  if (parsed["result"] !== undefined) {
    if (!isPlainObject(parsed["result"])) {
      return {
        ok: false,
        error: "MCP proxy response result must be a JSON object.",
      };
    }

    result = parsed["result"] as JSONObject;
  }

  let errorPayload: McpProxyErrorPayload | undefined = undefined;

  if (parsed["error"] !== undefined) {
    if (!isPlainObject(parsed["error"])) {
      return {
        ok: false,
        error: "MCP proxy response error must be an object.",
      };
    }

    const kind: ExternalMcpServerFailureKind = isExternalMcpServerFailureKind(
      parsed["error"]["kind"],
    )
      ? parsed["error"]["kind"]
      : ExternalMcpServerFailureKind.Other;
    const message: string =
      typeof parsed["error"]["message"] === "string" &&
      parsed["error"]["message"].trim()
        ? parsed["error"]["message"].trim()
        : "MCP proxy call failed.";

    errorPayload = {
      kind,
      message,
      ...(typeof parsed["error"]["status"] === "number" &&
      Number.isFinite(parsed["error"]["status"])
        ? { status: parsed["error"]["status"] }
        : {}),
      ...(typeof parsed["error"]["rpcCode"] === "number" &&
      Number.isFinite(parsed["error"]["rpcCode"])
        ? { rpcCode: parsed["error"]["rpcCode"] }
        : {}),
    };
  }

  return {
    ok: true,
    value: {
      version: MCP_PROXY_PROTOCOL_VERSION,
      requestId: parsed["requestId"].trim(),
      ok: parsed["ok"],
      operation: parsed["operation"],
      transportMode: parsed["transportMode"],
      ...(resolvedHttpTransport ? { resolvedHttpTransport } : {}),
      ...(result !== undefined ? { result } : {}),
      ...(errorPayload !== undefined ? { error: errorPayload } : {}),
      ...(typeof parsed["responseBytes"] === "number" &&
      Number.isFinite(parsed["responseBytes"])
        ? { responseBytes: parsed["responseBytes"] }
        : {}),
      ...(typeof parsed["durationMs"] === "number" &&
      Number.isFinite(parsed["durationMs"])
        ? { durationMs: parsed["durationMs"] }
        : {}),
    },
  };
}

export function serializeMcpProxyResponse(
  response: McpProxyResponse,
  maxBytes: number = DEFAULT_MCP_PROXY_RESPONSE_BYTES,
): string {
  const cap: number = clampMcpProxyResponseBytes(maxBytes);
  const serialized: string = JSON.stringify(response);

  if (utf8ByteLength(serialized) <= cap) {
    return serialized;
  }

  const tooLargeEnvelope: McpProxyResponse = {
    version: MCP_PROXY_PROTOCOL_VERSION,
    requestId: response.requestId,
    ok: false,
    operation: response.operation,
    transportMode: response.transportMode,
    error: {
      kind: ExternalMcpServerFailureKind.TooLarge,
      message: `The MCP server sent more than ${Math.round(cap / 1024)} KB in one answer, more than OneUptime reads.`,
    },
    ...(response.durationMs !== undefined
      ? { durationMs: response.durationMs }
      : {}),
  };

  return JSON.stringify(tooLargeEnvelope);
}

/*
 * JSON-safe deep secret redaction: replaces every secret value inside every
 * string leaf of an arbitrary JSON value without corrupting JSON escaping.
 */
export function redactSecretValuesInString(
  text: string,
  secretValues: ReadonlyArray<string>,
  placeholder: string = MCP_PROXY_REDACTED_PLACEHOLDER,
): string {
  if (!text || secretValues.length === 0) {
    return text;
  }

  // Sort longest first so a shorter substring never leaves part of a longer secret behind.
  const ordered: Array<string> = Array.from(
    new Set(
      secretValues.filter((value: string): boolean => {
        return typeof value === "string" && value.length >= 4;
      }),
    ),
  ).sort((a: string, b: string): number => {
    return b.length - a.length;
  });

  let redacted: string = text;

  for (const secret of ordered) {
    if (redacted.includes(secret)) {
      redacted = redacted.split(secret).join(placeholder);
    }
  }

  return redacted;
}

export function redactJsonValueRecursively<T>(
  value: T,
  secretValues: ReadonlyArray<string>,
  placeholder: string = MCP_PROXY_REDACTED_PLACEHOLDER,
  depth: number = 0,
): T {
  if (depth > 64 || secretValues.length === 0) {
    return value;
  }

  if (typeof value === "string") {
    return redactSecretValuesInString(
      value,
      secretValues,
      placeholder,
    ) as unknown as T;
  }

  if (Array.isArray(value)) {
    return value.map((item: unknown): unknown => {
      return redactJsonValueRecursively(
        item,
        secretValues,
        placeholder,
        depth + 1,
      );
    }) as unknown as T;
  }

  if (isPlainObject(value)) {
    const copy: Record<string, unknown> = {};

    for (const [key, entry] of Object.entries(value)) {
      copy[key] = redactJsonValueRecursively(
        entry,
        secretValues,
        placeholder,
        depth + 1,
      );
    }

    return copy as T;
  }

  return value;
}

export type ExtractedMcpRunnerProxyConfig =
  | { kind: "none" }
  | { kind: "valid"; config: McpRunnerProxyConfig }
  | { kind: "invalid"; error: string };

/*
 * Extracts optional Runner proxy metadata from an ExternalMcpServer (or
 * explicit caller override). Distinguishes "not configured" from "configured
 * but invalid" so callers fail closed instead of silently falling back to
 * direct public HTTP when proxy metadata is malformed.
 */
export function extractMcpRunnerProxyConfig(data: {
  server?: { headers?: unknown; runnerProxy?: unknown } | undefined;
  explicitConfig?: unknown;
}): ExtractedMcpRunnerProxyConfig {
  let raw: unknown = undefined;

  if (data.explicitConfig !== undefined && data.explicitConfig !== null) {
    raw = data.explicitConfig;
  } else if (
    data.server &&
    data.server.runnerProxy !== undefined &&
    data.server.runnerProxy !== null
  ) {
    raw = data.server.runnerProxy;
  } else if (
    data.server &&
    isPlainObject(data.server.headers) &&
    Object.prototype.hasOwnProperty.call(
      data.server.headers,
      MCP_RUNNER_PROXY_METADATA_KEY,
    )
  ) {
    const stored: unknown = data.server.headers[MCP_RUNNER_PROXY_METADATA_KEY];

    if (stored !== undefined && stored !== null) {
      raw = stored;
    }
  }

  if (raw === undefined) {
    return { kind: "none" };
  }

  const validated: ValidationResult<McpRunnerProxyConfig> =
    validateMcpRunnerProxyConfig(raw);

  if (!validated.ok) {
    return { kind: "invalid", error: validated.error };
  }

  return { kind: "valid", config: validated.value };
}

export function attachMcpRunnerProxyConfigToHeaders(
  headers: JSONObject | null | undefined,
  config: McpRunnerProxyConfig,
): JSONObject {
  const validated: ValidationResult<McpRunnerProxyConfig> =
    validateMcpRunnerProxyConfig(config);

  if (!validated.ok) {
    throw new Error(validated.error);
  }

  const base: JSONObject = isPlainObject(headers)
    ? { ...(headers as JSONObject) }
    : {};

  base[MCP_RUNNER_PROXY_METADATA_KEY] =
    validated.value as unknown as JSONObject;

  return base;
}
