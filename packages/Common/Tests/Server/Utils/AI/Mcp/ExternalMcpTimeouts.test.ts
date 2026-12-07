import { describe, expect, test } from "@jest/globals";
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
} from "../../../../../Types/AI/ExternalMcpServer/ExternalMcpServerLimits";
import {
  EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR,
  EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR,
  EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR,
  getExternalMcpConnectTimeoutMs,
  getExternalMcpListTimeoutMs,
  getExternalMcpToolCallTimeoutMs,
  resolveExternalMcpToolCallTimeoutMs,
} from "../../../../../Server/Utils/AI/Mcp/ExternalMcpTimeouts";
import {
  ExternalMcpConnectTimeoutMs,
  ExternalMcpListTimeoutMs,
  ExternalMcpToolCallTimeoutMs,
} from "../../../../../Server/EnvironmentConfig";

describe("ExternalMcpTimeouts", () => {
  test("built-in defaults raise tool call timeout to 5 minutes while keeping connect 20s and list 30s", () => {
    expect(EXTERNAL_MCP_CONNECT_TIMEOUT_MS).toBe(20 * 1000);
    expect(EXTERNAL_MCP_LIST_TIMEOUT_MS).toBe(30 * 1000);
    expect(EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS).toBe(5 * 60 * 1000);

    expect(getExternalMcpConnectTimeoutMs({})).toBe(20 * 1000);
    expect(getExternalMcpListTimeoutMs({})).toBe(30 * 1000);
    expect(getExternalMcpToolCallTimeoutMs({})).toBe(5 * 60 * 1000);
  });

  test("EnvironmentConfig exports boot-time defaults within valid bounds", () => {
    expect(ExternalMcpConnectTimeoutMs).toBeGreaterThanOrEqual(
      MIN_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
    );
    expect(ExternalMcpConnectTimeoutMs).toBeLessThanOrEqual(
      MAX_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
    );
    expect(ExternalMcpListTimeoutMs).toBeGreaterThanOrEqual(
      MIN_EXTERNAL_MCP_LIST_TIMEOUT_MS,
    );
    expect(ExternalMcpListTimeoutMs).toBeLessThanOrEqual(
      MAX_EXTERNAL_MCP_LIST_TIMEOUT_MS,
    );
    expect(ExternalMcpToolCallTimeoutMs).toBeGreaterThanOrEqual(
      MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
    );
    expect(ExternalMcpToolCallTimeoutMs).toBeLessThanOrEqual(
      MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
    );
  });

  test("reads valid global environment overrides for connect, list, and tool calls", () => {
    const env: NodeJS.ProcessEnv = {
      [EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR]: "45000",
      [EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR]: "90000",
      [EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR]: "1800000",
    };

    expect(getExternalMcpConnectTimeoutMs(env)).toBe(45_000);
    expect(getExternalMcpListTimeoutMs(env)).toBe(90_000);
    expect(getExternalMcpToolCallTimeoutMs(env)).toBe(1_800_000);
  });

  test("accepts boundary values and rejects values below min or above max", () => {
    expect(
      getExternalMcpConnectTimeoutMs({
        [EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR]: String(
          MIN_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
        ),
      }),
    ).toBe(MIN_EXTERNAL_MCP_CONNECT_TIMEOUT_MS);
    expect(
      getExternalMcpConnectTimeoutMs({
        [EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR]: String(
          MAX_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
        ),
      }),
    ).toBe(MAX_EXTERNAL_MCP_CONNECT_TIMEOUT_MS);

    expect(
      getExternalMcpToolCallTimeoutMs({
        [EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR]: String(
          MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
        ),
      }),
    ).toBe(MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS);
    expect(
      getExternalMcpToolCallTimeoutMs({
        [EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR]: String(
          MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
        ),
      }),
    ).toBe(MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS);

    // Out-of-range values fall back to defaults instead of accepting 0 or unbounded waits.
    for (const invalid of [
      "0",
      "-5000",
      "999",
      String(MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS + 1),
      "abc",
      "60s",
      "12.5",
      "1e5",
      "",
      "   ",
    ]) {
      expect(
        getExternalMcpToolCallTimeoutMs({
          [EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR]: invalid,
        }),
      ).toBe(EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS);
    }

    expect(
      getExternalMcpConnectTimeoutMs({
        [EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR]: String(
          MAX_EXTERNAL_MCP_CONNECT_TIMEOUT_MS + 1,
        ),
      }),
    ).toBe(EXTERNAL_MCP_CONNECT_TIMEOUT_MS);

    expect(
      getExternalMcpListTimeoutMs({
        [EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR]: String(
          MAX_EXTERNAL_MCP_LIST_TIMEOUT_MS + 1,
        ),
      }),
    ).toBe(EXTERNAL_MCP_LIST_TIMEOUT_MS);
  });

  test("resolveExternalMcpToolCallTimeoutMs gives per-server override precedence over global env over 5m default", () => {
    const globalEnv: NodeJS.ProcessEnv = {
      [EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR]: "600000",
    };

    // 1. Per-server override wins over both global env and default.
    expect(
      resolveExternalMcpToolCallTimeoutMs({
        serverTimeoutInSeconds: 1200,
        env: globalEnv,
      }),
    ).toBe(1_200_000);

    // Per-server override can also be shorter than global env.
    expect(
      resolveExternalMcpToolCallTimeoutMs({
        serverTimeoutInSeconds: 45,
        env: globalEnv,
      }),
    ).toBe(45_000);

    // 2. Unset/null/blank per-server falls back to global env.
    for (const unset of [undefined, null, "", 0, -10]) {
      expect(
        resolveExternalMcpToolCallTimeoutMs({
          serverTimeoutInSeconds: unset,
          env: globalEnv,
        }),
      ).toBe(600_000);
    }

    // 3. With neither set, falls back to 5 minutes (300000 ms).
    expect(resolveExternalMcpToolCallTimeoutMs({ env: {} })).toBe(300_000);

    // 4. Stored per-server value above max is clamped to 1 hour.
    expect(
      resolveExternalMcpToolCallTimeoutMs({
        serverTimeoutInSeconds: 99_999,
        env: {},
      }),
    ).toBe(MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS);
  });
});
