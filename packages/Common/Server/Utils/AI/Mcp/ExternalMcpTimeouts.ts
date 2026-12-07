import {
  EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
  EXTERNAL_MCP_LIST_TIMEOUT_MS,
  EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
  MAX_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
  MAX_EXTERNAL_MCP_LIST_TIMEOUT_MS,
  MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
  MIN_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
  MIN_EXTERNAL_MCP_LIST_TIMEOUT_MS,
  MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
} from "../../../../Types/AI/ExternalMcpServer/ExternalMcpServerLimits";
import { readExternalMcpServerToolCallTimeoutMs } from "../../../../Types/AI/ExternalMcpServer/ExternalMcpServerSettingsCheck";
import { parseIntEnvVar } from "../../../EnvironmentConfig";

/*
 * RUNTIME TIMEOUT RESOLUTION FOR EXTERNAL MCP SERVERS (issue #13148).
 *
 * Precedence for a single tools/call request:
 *   1. The server's own Tool Call Timeout (ExternalMcpServer.toolCallTimeoutInSeconds),
 *      when configured (clamped to [MIN, MAX]).
 *   2. The deployment's global EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS environment
 *      variable (default 5 minutes, validated strictly against [MIN, MAX]).
 *   3. Always capped by the AI run's remaining deadline (runDeadlineAtMs), so
 *      a tool call never outlives the run that invoked it.
 *
 * Reading process.env at call time matches DataSourceEgressGuard and
 * ClusterConfig: identical to boot-time constants in production (where the
 * container environment is fixed), and cleanly testable without module reloads.
 * Startup warnings for invalid values are recorded once by EnvironmentConfig.
 */

export const EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR: string =
  "EXTERNAL_MCP_CONNECT_TIMEOUT_MS";
export const EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR: string =
  "EXTERNAL_MCP_LIST_TIMEOUT_MS";
export const EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR: string =
  "EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS";

export function getExternalMcpConnectTimeoutMs(
  env: NodeJS.ProcessEnv = process.env,
): number {
  return parseIntEnvVar(
    EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR,
    EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
    {
      min: MIN_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
      max: MAX_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
      env,
      recordWarning: false,
      logWarning: false,
    },
  );
}

export function getExternalMcpListTimeoutMs(
  env: NodeJS.ProcessEnv = process.env,
): number {
  return parseIntEnvVar(
    EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR,
    EXTERNAL_MCP_LIST_TIMEOUT_MS,
    {
      min: MIN_EXTERNAL_MCP_LIST_TIMEOUT_MS,
      max: MAX_EXTERNAL_MCP_LIST_TIMEOUT_MS,
      env,
      recordWarning: false,
      logWarning: false,
    },
  );
}

export function getExternalMcpToolCallTimeoutMs(
  env: NodeJS.ProcessEnv = process.env,
): number {
  return parseIntEnvVar(
    EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR,
    EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
    {
      min: MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
      max: MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
      env,
      recordWarning: false,
      logWarning: false,
    },
  );
}

export function resolveExternalMcpToolCallTimeoutMs(data?: {
  serverTimeoutInSeconds?: unknown;
  env?: NodeJS.ProcessEnv | undefined;
}): number {
  const perServerMs: number | undefined =
    readExternalMcpServerToolCallTimeoutMs(data?.serverTimeoutInSeconds);

  if (perServerMs !== undefined) {
    return perServerMs;
  }

  return getExternalMcpToolCallTimeoutMs(data?.env);
}
