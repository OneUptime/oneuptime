/**
 * Tests for the new high-value MCP tools:
 * - search_docs & read_docs (public built-in documentation tools)
 * - get_setup_health (read-only project setup health tool)
 * - CRUD tools generated for ServiceLevelObjective, OnCallDutyPolicySchedule,
 *   Workflow, Runbook, Service, and Host.
 */

import { afterEach, describe, expect, it, jest } from "@jest/globals";

jest.mock("../Utils/MCPLogger");

import AIDocsLibrary, {
  AIDocsPage,
  AIDocsSearchHit,
} from "Common/Server/Utils/AI/Docs/AIDocsLibrary";
import OneUptimeApiService from "../Services/OneUptimeApiService";
import {
  generateDocsTools,
  handleDocsTool,
  isDocsTool,
} from "../Tools/DocsTools";
import { generateAllTools } from "../Tools/ToolGenerator";
import { handleWorkflowTool } from "../Tools/WorkflowTools";
import { McpToolInfo } from "../Types/McpTypes";

describe("DocsTools (search_docs & read_docs)", () => {
  afterEach(() => {
    AIDocsLibrary.setReader(null);
  });

  it("generates search_docs and read_docs as read-only tools", () => {
    const tools: McpToolInfo[] = generateDocsTools();
    expect(
      tools.map((t: McpToolInfo) => {
        return t.name;
      }),
    ).toEqual(["search_docs", "read_docs"]);

    for (const tool of tools) {
      expect(isDocsTool(tool.name)).toBe(true);
      expect(tool.annotations).toEqual({
        readOnlyHint: true,
        destructiveHint: false,
        openWorldHint: false,
      });
    }
  });

  it("search_docs returns matching hits from the registered docs reader", async () => {
    const mockHits: AIDocsSearchHit[] = [
      {
        page: "introduction/which-one",
        title: "Which One Do I Use?",
        group: "Introduction",
        summary: "Pick the right OneUptime product for your use case.",
        language: "en",
        section: {
          title: "Website vs API vs Synthetic",
          anchor: "website-vs-api",
        },
      },
    ];

    AIDocsLibrary.setReader({
      search: jest
        .fn<() => Promise<AIDocsSearchHit[]>>()
        .mockResolvedValue(mockHits),
      readPage: jest
        .fn<() => Promise<AIDocsPage | null>>()
        .mockResolvedValue(null),
    });

    const parsed: {
      success: boolean;
      count: number;
      results: Array<Record<string, unknown>>;
    } = JSON.parse(
      await handleDocsTool("search_docs", {
        query: "website vs synthetic",
        limit: 3,
      }),
    );

    expect(parsed.success).toBe(true);
    expect(parsed.count).toBe(1);
    expect(parsed.results[0]).toEqual({
      page: "introduction/which-one",
      url: "/docs/introduction/which-one#website-vs-api",
      title: "Which One Do I Use?",
      group: "Introduction",
      summary: "Pick the right OneUptime product for your use case.",
      section: {
        title: "Website vs API vs Synthetic",
        anchor: "website-vs-api",
      },
    });
  });

  it("read_docs normalizes paths and returns full markdown", async () => {
    const mockPage: AIDocsPage = {
      page: "ai/mcp-server",
      title: "MCP Server",
      group: "AI",
      language: "en",
      markdown: "## How it works\n\nConnect to `/mcp`.",
      sections: [{ title: "How it works", anchor: "how-it-works" }],
    };

    const readPageCalls: Array<{ page: string; language: string }> = [];

    AIDocsLibrary.setReader({
      search: jest.fn<() => Promise<AIDocsSearchHit[]>>().mockResolvedValue([]),
      readPage: async (data: {
        page: string;
        language: string;
      }): Promise<AIDocsPage | null> => {
        readPageCalls.push(data);
        return mockPage;
      },
    });

    const parsed: {
      success: boolean;
      url: string;
      markdown: string;
    } = JSON.parse(
      await handleDocsTool("read_docs", {
        page: "/docs/ai/mcp-server.md#how-it-works",
      }),
    );

    expect(readPageCalls).toEqual([
      {
        page: "ai/mcp-server",
        language: "en",
      },
    ]);
    expect(parsed.success).toBe(true);
    expect(parsed.url).toBe("/docs/ai/mcp-server");
    expect(parsed.markdown).toContain("Connect to `/mcp`.");
  });

  it("read_docs returns a helpful error when the page does not exist", async () => {
    AIDocsLibrary.setReader({
      search: jest.fn<() => Promise<AIDocsSearchHit[]>>().mockResolvedValue([]),
      readPage: jest
        .fn<() => Promise<AIDocsPage | null>>()
        .mockResolvedValue(null),
    });

    const parsed: { success: boolean; error: string } = JSON.parse(
      await handleDocsTool("read_docs", { page: "does/not-exist" }),
    );
    expect(parsed.success).toBe(false);
    expect(parsed.error).toContain("does/not-exist");
  });
});

describe("get_setup_health workflow tool", () => {
  it("calls GET /api/setup-health with optional refresh=true", async () => {
    const spy: jest.Spied<typeof OneUptimeApiService.makeAuthenticatedApiCall> =
      jest
        .spyOn(OneUptimeApiService, "makeAuthenticatedApiCall")
        .mockResolvedValue({
          findings: [{ code: "monitor-no-on-call", severity: "high" }],
        } as never);

    try {
      const result: Record<string, unknown> = await handleWorkflowTool(
        "get_setup_health",
        { refresh: true },
        "test-api-key",
      );

      expect(spy).toHaveBeenCalledWith({
        method: "GET",
        path: "/api/setup-health",
        params: { refresh: "true" },
        credential: "test-api-key",
        toolName: "get_setup_health",
      });
      expect(result["success"]).toBe(true);
      expect(result["operation"]).toBe("get_setup_health");
    } finally {
      spy.mockRestore();
    }
  });
});

describe("newly enabled high-value SRE resource tools", () => {
  const toolNames: Set<string> = new Set(
    generateAllTools().map((t: McpToolInfo): string => {
      return t.name;
    }),
  );

  it.each([
    "list_service_level_objectives",
    "create_service_level_objective",
    "list_on_call_duty_policy_schedules",
    "create_on_call_policy_schedule",
    "list_workflows",
    "create_workflow",
    "list_runbooks",
    "create_runbook",
    "list_services",
    "create_service",
    "list_hosts",
    "create_host",
    "get_setup_health",
    "search_docs",
    "read_docs",
  ])("exposes %s in generateAllTools()", (toolName: string) => {
    expect(toolNames.has(toolName)).toBe(true);
  });
});
