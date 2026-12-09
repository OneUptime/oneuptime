import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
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
} from "Common/Types/AI/ExternalMcpServer/ExternalMcpServerLimits";
import {
  EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR,
  EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR,
  EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR,
} from "Common/Server/Utils/AI/Mcp/ExternalMcpTimeouts";

/*
 * External MCP server timeouts have three operator-facing settings (issue
 * #13148), and a setting that drifts in any deployment layer fails silently:
 *
 *   - EXTERNAL_MCP_CONNECT_TIMEOUT_MS   -> externalMcp.connectTimeoutInMs
 *   - EXTERNAL_MCP_LIST_TIMEOUT_MS      -> externalMcp.listTimeoutInMs
 *   - EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS -> externalMcp.toolCallTimeoutInMs
 *
 * Pin the full chain across config.example.env, docker-compose.base.yml,
 * HelmChart/Public/oneuptime/{values.yaml,values.schema.json,templates/_helpers.tpl,docs/configuration.md},
 * and EnvironmentConfig.ts so defaults and bounds stay in lockstep.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../..");

function readRepoFile(relativePath: string): string {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

interface TimeoutSpec {
  envVar: string;
  helmKey: string;
  defaultMs: number;
  minMs: number;
  maxMs: number;
}

const SPECS: Array<TimeoutSpec> = [
  {
    envVar: EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR,
    helmKey: "connectTimeoutInMs",
    defaultMs: EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
    minMs: MIN_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
    maxMs: MAX_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
  },
  {
    envVar: EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR,
    helmKey: "listTimeoutInMs",
    defaultMs: EXTERNAL_MCP_LIST_TIMEOUT_MS,
    minMs: MIN_EXTERNAL_MCP_LIST_TIMEOUT_MS,
    maxMs: MAX_EXTERNAL_MCP_LIST_TIMEOUT_MS,
  },
  {
    envVar: EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR,
    helmKey: "toolCallTimeoutInMs",
    defaultMs: EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
    minMs: MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
    maxMs: MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
  },
];

describe("External MCP timeout deployment config chain", () => {
  test("config.example.env declares every timeout with its built-in default", () => {
    const exampleEnv: string = readRepoFile("config.example.env");

    for (const spec of SPECS) {
      expect(exampleEnv).toContain(`${spec.envVar}=${spec.defaultMs}`);
    }
  });

  test("docker-compose.base.yml forwards every timeout in x-common-runtime-variables with matching defaults", () => {
    const compose: string = readRepoFile("docker-compose.base.yml");

    for (const spec of SPECS) {
      expect(compose).toContain(
        `${spec.envVar}: \${${spec.envVar}:-${spec.defaultMs}}`,
      );
    }
  });

  test("Helm chart values.yaml, values.schema.json, _helpers.tpl, and docs stay in sync with code limits", () => {
    const valuesYaml: string = readRepoFile(
      "HelmChart/Public/oneuptime/values.yaml",
    );
    const schema: Record<string, unknown> = JSON.parse(
      readRepoFile("HelmChart/Public/oneuptime/values.schema.json"),
    ) as Record<string, unknown>;
    const helpersTpl: string = readRepoFile(
      "HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_helpers.tpl",
    );
    const configDocs: string = readRepoFile(
      "HelmChart/Public/oneuptime/docs/configuration.md",
    );
    const envConfigTs: string = readRepoFile(
      "packages/Common/Server/EnvironmentConfig.ts",
    );

    const properties: Record<string, unknown> = (
      schema["properties"] as Record<string, unknown>
    )["externalMcp"] as Record<string, unknown>;

    expect(properties).toBeDefined();
    expect(properties["type"]).toBe("object");
    expect(properties["additionalProperties"]).toBe(false);

    const keySchemas: Record<string, Record<string, unknown>> = properties[
      "properties"
    ] as Record<string, Record<string, unknown>>;

    for (const spec of SPECS) {
      expect(valuesYaml).toContain(`${spec.helmKey}: ${spec.defaultMs}`);
      expect(keySchemas[spec.helmKey]).toEqual({
        type: "integer",
        minimum: spec.minMs,
        maximum: spec.maxMs,
      });
      expect(helpersTpl).toContain(`- name: ${spec.envVar}`);
      expect(helpersTpl).toContain(
        `dig "${spec.helmKey}" ${spec.defaultMs} ($.Values.externalMcp | default dict) | int64 | squote`,
      );
      expect(configDocs).toContain(`\`externalMcp.${spec.helmKey}\``);
      expect(configDocs).toContain(`\`${spec.envVar}\``);
      expect(envConfigTs).toContain(`"${spec.envVar}"`);
    }
  });
});
