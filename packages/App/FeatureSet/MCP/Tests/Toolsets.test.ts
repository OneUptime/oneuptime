/**
 * Tests for MCP toolsets / profiles (?toolsets=core,incidents,monitors,...).
 */

import { afterAll, beforeAll, describe, expect, it, jest } from "@jest/globals";
import http from "http";
import { AddressInfo } from "net";

jest.mock("../Services/OneUptimeApiService");
jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
      debug: jest.fn(),
      trace: jest.fn(),
    },
  };
});
jest.mock("../Utils/MCPLogger");

import { createExpressApp } from "Common/Server/Utils/Express";
import { setupMCPRoutes } from "../Handlers/RouteHandler";
import { generateAllTools } from "../Tools/ToolGenerator";
import {
  AVAILABLE_TOOLSET_NAMES,
  CORE_TOOL_NAMES,
  CORE_TOOLSET_MAX_TOOLS,
  filterToolsByToolsets,
  McpToolsetName,
  ParsedToolsets,
  parseToolsetsQuery,
  ResolvedRequestTools,
  resolveRequestTools,
} from "../Tools/Toolsets";
import { McpToolInfo } from "../Types/McpTypes";

describe("MCP Toolsets", () => {
  const allTools: McpToolInfo[] = generateAllTools();
  const allToolNames: Set<string> = new Set(
    allTools.map((tool: McpToolInfo): string => {
      return tool.name;
    }),
  );

  describe("catalog integrity", () => {
    it("every name in CORE_TOOL_NAMES exists in generateAllTools()", () => {
      const missing: string[] = [...CORE_TOOL_NAMES].filter(
        (name: string): boolean => {
          return !allToolNames.has(name);
        },
      );
      expect(missing).toEqual([]);
    });

    it("core toolset has at most 60 tools and includes key SRE tools", () => {
      const core: McpToolInfo[] = filterToolsByToolsets(allTools, ["core"]);
      const coreNames: Set<string> = new Set(
        core.map((t: McpToolInfo): string => {
          return t.name;
        }),
      );

      expect(core.length).toBeLessThanOrEqual(CORE_TOOLSET_MAX_TOOLS);
      expect(core.length).toBeGreaterThanOrEqual(40);

      for (const expected of [
        "list_incidents",
        "list_incident_internal_notes",
        "acknowledge_incident",
        "list_monitors",
        "list_monitor_status_events",
        "list_logs",
        "list_change_events",
        "get_trace",
        "baseline_anomaly",
        "top_exceptions",
        "log_histogram",
        "get_profile_hotspots",
        "recent_changes",
        "list_service_level_objectives",
        "list_on_call_duty_policy_schedules",
        "list_workflows",
        "list_runbooks",
        "list_services",
        "list_hosts",
        "get_setup_health",
        "search_docs",
        "read_docs",
        "oneuptime_help",
        "oneuptime_whoami",
        "oneuptime_call_read_tool",
      ]) {
        expect(coreNames.has(expected)).toBe(true);
      }
    });

    it("every tool in generateAllTools() belongs to at least one domain toolset", () => {
      const nonAllToolsets: McpToolsetName[] = AVAILABLE_TOOLSET_NAMES.filter(
        (name: McpToolsetName): boolean => {
          return name !== "all";
        },
      );
      const covered: Set<string> = new Set(
        filterToolsByToolsets(allTools, nonAllToolsets).map(
          (t: McpToolInfo): string => {
            return t.name;
          },
        ),
      );
      const uncovered: string[] = allTools
        .map((t: McpToolInfo): string => {
          return t.name;
        })
        .filter((name: string): boolean => {
          return !covered.has(name);
        });

      expect(uncovered).toEqual([]);
    });
  });

  describe("parseToolsetsQuery", () => {
    it("defaults to non-explicit core when omitted or blank", () => {
      expect(parseToolsetsQuery(undefined)).toEqual({
        explicit: false,
        toolsets: ["core"],
        invalid: [],
      });
      expect(parseToolsetsQuery("")).toEqual({
        explicit: false,
        toolsets: ["core"],
        invalid: [],
      });
    });

    it("parses comma-separated, case-insensitive lists and deduplicates", () => {
      expect(
        parseToolsetsQuery("Core, incidents, MONITORS, incidents"),
      ).toEqual({
        explicit: true,
        toolsets: ["core", "incidents", "monitors"],
        invalid: [],
      });
    });

    it("normalizes the intelligence alias to sre and deduplicates", () => {
      expect(parseToolsetsQuery("intelligence")).toEqual({
        explicit: true,
        toolsets: ["sre"],
        invalid: [],
      });
      expect(parseToolsetsQuery("SRE, intelligence")).toEqual({
        explicit: true,
        toolsets: ["sre"],
        invalid: [],
      });
    });

    it("normalizes the ai alias to closed-loop and deduplicates", () => {
      expect(parseToolsetsQuery("ai")).toEqual({
        explicit: true,
        toolsets: ["closed-loop"],
        invalid: [],
      });
      expect(parseToolsetsQuery("CLOSED-LOOP, ai")).toEqual({
        explicit: true,
        toolsets: ["closed-loop"],
        invalid: [],
      });
    });

    it("reports unknown toolsets cleanly", () => {
      const parsed: ParsedToolsets = parseToolsetsQuery(
        "core,not-a-toolset,also-fake",
      );
      expect(parsed.explicit).toBe(true);
      expect(parsed.toolsets).toEqual(["core"]);
      expect(parsed.invalid).toEqual(["not-a-toolset", "also-fake"]);
    });
  });

  describe("resolveRequestTools", () => {
    it("defaults to listing core while keeping all tools callable on the full catalog", () => {
      const resolved: ResolvedRequestTools = resolveRequestTools(
        allTools,
        undefined,
      );
      expect(resolved.activeToolsets).toEqual(["core"]);
      expect(resolved.listedTools.length).toBeLessThanOrEqual(
        CORE_TOOLSET_MAX_TOOLS,
      );
      expect(resolved.callableTools.length).toBe(allTools.length);
    });

    it("strictly scopes both listed and callable tools when toolsets are explicitly passed", () => {
      const resolved: ResolvedRequestTools = resolveRequestTools(
        allTools,
        "cloud-costs",
      );
      expect(resolved.activeToolsets).toEqual(["cloud-costs"]);
      expect(resolved.listedTools.length).toBe(resolved.callableTools.length);
      expect(
        resolved.listedTools.some((t: McpToolInfo) => {
          return t.name === "list_cloud_budgets";
        }),
      ).toBe(true);
      expect(
        resolved.listedTools.some((t: McpToolInfo) => {
          return t.name === "create_incident";
        }),
      ).toBe(false);
    });

    it("does not leak hand-written workflow tools into ?toolsets=workflows", () => {
      const resolved: ResolvedRequestTools = resolveRequestTools(
        allTools,
        "workflows",
      );
      const names: Set<string> = new Set(
        resolved.listedTools.map((t: McpToolInfo): string => {
          return t.name;
        }),
      );

      expect(names.has("list_workflows")).toBe(true);
      expect(names.has("list_runbooks")).toBe(true);
      expect(names.has("trigger_runbook")).toBe(true);
      expect(names.has("trigger_workflow")).toBe(true);
      expect(names.has("scrub_data_security_finding")).toBe(false);
      expect(names.has("acknowledge_incident")).toBe(false);
      expect(names.has("invite_people")).toBe(false);
    });

    it("returns the full catalog for ?toolsets=all", () => {
      const resolved: ResolvedRequestTools = resolveRequestTools(
        allTools,
        "all",
      );
      expect(resolved.listedTools.length).toBe(allTools.length);
      expect(resolved.callableTools.length).toBe(allTools.length);
    });
  });

  describe("HTTP integration over /mcp and /mcp/tools", () => {
    let server: http.Server;
    let port: number;

    beforeAll(async () => {
      const app: ReturnType<typeof createExpressApp> = createExpressApp();
      setupMCPRoutes(app, allTools);
      await new Promise<void>((resolve: () => void) => {
        server = http.createServer(app);
        server.listen(0, "127.0.0.1", () => {
          port = (server.address() as AddressInfo).port;
          resolve();
        });
      });
    });

    afterAll(async () => {
      await new Promise<void>((resolve: () => void) => {
        server.close(() => {
          resolve();
        });
      });
    });

    async function postToolsList(queryString: string): Promise<{
      status: number;
      json: any;
    }> {
      const res: Response = await fetch(
        `http://127.0.0.1:${port}/mcp${queryString}`,
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Accept: "application/json",
          },
          body: JSON.stringify({
            jsonrpc: "2.0",
            id: 1,
            method: "tools/list",
          }),
        },
      );
      return { status: res.status, json: await res.json() };
    }

    it("POST /mcp without ?toolsets= returns the curated core profile (<= 60 tools)", async () => {
      const { status, json } = await postToolsList("");
      expect(status).toBe(200);
      expect(json.result.tools.length).toBeLessThanOrEqual(
        CORE_TOOLSET_MAX_TOOLS,
      );
      expect(json.result.tools.length).toBeGreaterThanOrEqual(40);
    });

    it("POST /mcp?toolsets=all returns every generated tool", async () => {
      const { status, json } = await postToolsList("?toolsets=all");
      expect(status).toBe(200);
      expect(json.result.tools.length).toBe(allTools.length);
    });

    it("POST /mcp?toolsets=incidents,monitors returns the union of incidents and monitors", async () => {
      const { status, json } = await postToolsList(
        "?toolsets=incidents,monitors",
      );
      expect(status).toBe(200);
      const names: string[] = json.result.tools.map((t: { name: string }) => {
        return t.name;
      });
      expect(names).toContain("create_incident");
      expect(names).toContain("list_monitors");
      expect(names).not.toContain("list_cloud_budgets");
    });

    it("POST /mcp?toolsets=sre and ?toolsets=intelligence return the curated read-only SRE intelligence toolset", async () => {
      const sreRes: { status: number; json: any } =
        await postToolsList("?toolsets=sre");
      const intelligenceRes: { status: number; json: any } =
        await postToolsList("?toolsets=intelligence");

      expect(sreRes.status).toBe(200);
      expect(intelligenceRes.status).toBe(200);

      const sreNames: string[] = sreRes.json.result.tools.map(
        (t: { name: string }) => {
          return t.name;
        },
      );
      const intelligenceNames: string[] = intelligenceRes.json.result.tools.map(
        (t: { name: string }) => {
          return t.name;
        },
      );

      expect(sreNames).toEqual(intelligenceNames);
      expect(sreNames).toContain("get_trace");
      expect(sreNames).toContain("baseline_anomaly");
      expect(sreNames).toContain("top_exceptions");
      expect(sreNames).toContain("log_histogram");
      expect(sreNames).toContain("get_profile_hotspots");
      expect(sreNames).toContain("compare_profiles");
      expect(sreNames).toContain("recent_changes");
      expect(sreNames).toContain("find_code_for_exception");
      expect(sreNames).toContain("query_slos");
      expect(sreNames).toContain("get_ai_investigation");
      expect(sreNames).toContain("list_ai_insights");
      expect(sreNames).toContain("list_code_tasks");
      expect(sreNames).toContain("list_auto_remediation_suggestions");
      expect(sreNames).toContain("get_ai_outcomes");
      expect(sreNames).not.toContain("create_incident");
      expect(sreNames).not.toContain("record_deployment");
      expect(sreNames).not.toContain("trigger_runbook");
      expect(sreNames).not.toContain("trigger_workflow");
      expect(sreNames).not.toContain("confirm_or_dismiss_insight");
      expect(sreNames).not.toContain("start_code_task");

      for (const tool of sreRes.json.result.tools) {
        expect(tool.annotations?.readOnlyHint).toBe(true);
        expect(tool.annotations?.destructiveHint).toBe(false);
      }
    });

    it("POST /mcp?toolsets=closed-loop and ?toolsets=ai return the closed-loop AI SRE and automation tools", async () => {
      const closedLoopRes: { status: number; json: any } = await postToolsList(
        "?toolsets=closed-loop",
      );
      const aiRes: { status: number; json: any } =
        await postToolsList("?toolsets=ai");

      expect(closedLoopRes.status).toBe(200);
      expect(aiRes.status).toBe(200);

      const closedLoopNames: string[] = closedLoopRes.json.result.tools.map(
        (t: { name: string }) => {
          return t.name;
        },
      );
      const aiNames: string[] = aiRes.json.result.tools.map(
        (t: { name: string }) => {
          return t.name;
        },
      );

      expect(closedLoopNames).toEqual(aiNames);
      for (const expected of [
        "get_ai_investigation",
        "list_ai_insights",
        "list_code_tasks",
        "list_auto_remediation_suggestions",
        "get_ai_outcomes",
        "record_deployment",
        "trigger_runbook",
        "trigger_workflow",
        "confirm_or_dismiss_insight",
        "start_code_task",
      ]) {
        expect(closedLoopNames).toContain(expected);
      }
      expect(closedLoopNames).not.toContain("create_incident");
    });

    it("POST /mcp?toolsets=invalid returns 400 listing valid toolsets", async () => {
      const { status, json } = await postToolsList("?toolsets=bogus");
      expect(status).toBe(400);
      expect(json.error.message).toContain("bogus");
      expect(json.error.data.availableToolsets).toContain("core");
      expect(json.error.data.availableToolsets).toContain("all");
    });

    it("GET /mcp/tools supports ?toolsets= filtering and advertises availableToolsets", async () => {
      const defaultRes: Response = await fetch(
        `http://127.0.0.1:${port}/mcp/tools`,
      );
      const defaultJson: any = await defaultRes.json();
      expect(defaultRes.status).toBe(200);
      expect(defaultJson.activeToolsets).toEqual(["core"]);
      expect(defaultJson.count).toBeLessThanOrEqual(CORE_TOOLSET_MAX_TOOLS);
      expect(defaultJson.availableToolsets).toContain("telemetry");

      const allRes: Response = await fetch(
        `http://127.0.0.1:${port}/mcp/tools?toolsets=all`,
      );
      const allJson: any = await allRes.json();
      expect(allRes.status).toBe(200);
      expect(allJson.count).toBe(allTools.length);

      const badRes: Response = await fetch(
        `http://127.0.0.1:${port}/mcp/tools?toolsets=nonexistent`,
      );
      expect(badRes.status).toBe(400);
    });
  });
});
