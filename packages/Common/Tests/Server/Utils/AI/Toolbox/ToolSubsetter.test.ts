import { describe, expect, test } from "@jest/globals";
import AIToolbox from "../../../../../Server/Utils/AI/Toolbox/Index";
import {
  CORE_TOOL_NAMES,
  DEFAULT_MAX_TOOLS_PER_TURN,
  TOOL_DOMAIN_MEMBERS,
  ToolDomain,
  ToolSubsetResult,
  extractToolSubsetSignalsFromMessages,
  getDomainsForPageContext,
  getDomainsForPrompt,
  selectRelevantToolsForTurn,
  selectRelevantToolsWithReason,
} from "../../../../../Server/Utils/AI/Toolbox/ToolSubsetter";
import {
  LLMMessage,
  LLMToolDefinition,
} from "../../../../../Server/Utils/LLM/LLMService";
import AIChatPageContextType from "../../../../../Types/AI/AIChatPageContext";
import AIChatPermissionMode from "../../../../../Types/AI/AIChatPermissionMode";
import {
  APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
  SET_UP_MONITOR_TOOL_NAME,
  SET_UP_SLO_TOOL_NAME,
  SET_UP_WEBSITE_MONITORING_TOOL_NAME,
} from "../../../../../Types/AI/AISetupActions";

/*
 * CONTEXT-AWARE ASK AI TOOL SUBSETTING (#11669):
 * verifies that standard turns receive <= 25 focused tools (instead of all
 * 100+ schemas), always keep core lightweight tools, respect permission mode,
 * route by both page context and prompt intent, preserve recently-used tools,
 * and fall back gracefully on broad multi-domain audits.
 */

const ALL_WRITE_TOOLS: ReadonlyArray<LLMToolDefinition> =
  AIToolbox.getLlmToolDefinitions(AIChatPermissionMode.AskForApproval);
const ALL_READONLY_TOOLS: ReadonlyArray<LLMToolDefinition> =
  AIToolbox.getLlmToolDefinitions(AIChatPermissionMode.ReadOnly);

function namesOf(defs: ReadonlyArray<LLMToolDefinition>): Array<string> {
  return defs.map((d: LLMToolDefinition): string => {
    return d.name;
  });
}

describe("ToolSubsetter: core invariants & <= 25 budget", () => {
  test("full toolbox exceeds 60 tools while standard turns stay <= 25", () => {
    expect(ALL_WRITE_TOOLS.length).toBeGreaterThan(80);
    expect(ALL_READONLY_TOOLS.length).toBeGreaterThan(55);

    const standardScenarios: Array<{
      label: string;
      prompt: string;
      pageContext?: { type: AIChatPageContextType; entityId?: string };
    }> = [
      {
        label: "docs question",
        prompt: "How do I configure SSO?",
      },
      {
        label: "general triage on Home",
        prompt: "What needs attention right now?",
        pageContext: { type: AIChatPageContextType.Home },
      },
      {
        label: "incident triage on Incident page",
        prompt: "What caused this outage?",
        pageContext: {
          type: AIChatPageContextType.Incident,
          entityId: "inc-1",
        },
      },
      {
        label: "monitor setup",
        prompt:
          "Monitor SSL certificate on api.example.com and port 5432 on db.internal",
      },
      {
        label: "SLO creation",
        prompt: "Create a 99.9% SLO for Checkout",
      },
      {
        label: "Setup Health fix",
        prompt: "Fix my setup health warnings and turn on SMS",
      },
      {
        label: "logs + traces debugging",
        prompt: "Show error logs and slow traces for checkout",
      },
      {
        label: "Data Security review",
        prompt: "Which data stores expose sensitive PII?",
        pageContext: { type: AIChatPageContextType.DataSecurity },
      },
      {
        label: "Workflow authoring",
        prompt: "Build a workflow that triggers when an incident is created",
        pageContext: { type: AIChatPageContextType.Workflow },
      },
    ];

    for (const scenario of standardScenarios) {
      const result: ToolSubsetResult = selectRelevantToolsWithReason(
        ALL_WRITE_TOOLS,
        {
          prompt: scenario.prompt,
          pageContext: scenario.pageContext,
        },
      );

      expect({
        scenario: scenario.label,
        count: result.tools.length,
        fallback: result.usedBroadFallback,
      }).toEqual({
        scenario: scenario.label,
        count: expect.any(Number),
        fallback: false,
      });
      expect(result.tools.length).toBeLessThanOrEqual(
        DEFAULT_MAX_TOOLS_PER_TURN,
      );

      // Core lightweight tools are always present.
      const toolNames: Array<string> = namesOf(result.tools);
      for (const coreName of CORE_TOOL_NAMES) {
        expect(toolNames).toContain(coreName);
      }
    }
  });

  test("ReadOnly permission mode never leaks mutation tools through subsetting or broad fallback", () => {
    const focused: Array<LLMToolDefinition> = selectRelevantToolsForTurn(
      ALL_READONLY_TOOLS,
      {
        prompt: "Monitor example.com and check active monitors",
        pageContext: { type: AIChatPageContextType.MonitorsList },
      },
    );

    expect(focused.length).toBeLessThanOrEqual(DEFAULT_MAX_TOOLS_PER_TURN);
    for (const def of focused) {
      expect(AIToolbox.isMutationTool(def.name)).toBe(false);
    }

    /*
     * Even when a broad multi-domain request falls back to all ReadOnly tools,
     * zero mutation tools can appear.
     */
    const broad: Array<LLMToolDefinition> = selectRelevantToolsForTurn(
      ALL_READONLY_TOOLS,
      {
        prompt:
          "Monitor example.com, create an SLO, and declare an incident now",
        pageContext: { type: AIChatPageContextType.MonitorsList },
      },
    );
    expect(broad.length).toBe(ALL_READONLY_TOOLS.length);
    for (const def of broad) {
      expect(AIToolbox.isMutationTool(def.name)).toBe(false);
    }
  });

  test("every registered toolbox tool belongs to CORE_TOOL_NAMES or at least one ToolDomain", () => {
    const covered: Set<string> = new Set<string>(CORE_TOOL_NAMES);

    for (const members of Object.values(TOOL_DOMAIN_MEMBERS)) {
      for (const name of members) {
        covered.add(name);
      }
    }

    const uncovered: Array<string> = ALL_WRITE_TOOLS.map(
      (d: LLMToolDefinition): string => {
        return d.name;
      },
    ).filter((name: string): boolean => {
      return !covered.has(name);
    });

    expect(uncovered).toEqual([]);
  });
});

describe("ToolSubsetter: domain routing by prompt & page context", () => {
  test("pure docs/how-to question uses a lightweight subset without unrelated mutations", () => {
    const selected: Array<LLMToolDefinition> = selectRelevantToolsForTurn(
      ALL_WRITE_TOOLS,
      { prompt: "Where do I add a custom domain?" },
    );
    const toolNames: Array<string> = namesOf(selected);

    expect(selected.length).toBeLessThanOrEqual(12);
    expect(toolNames).toContain("search_docs");
    expect(toolNames).toContain("read_docs");
    expect(toolNames).toContain("find_dashboard_page");
    expect(toolNames).not.toContain("scrub_data_security_finding");
    expect(toolNames).not.toContain("create_workflow");
  });

  test("setup prompt surfaces website, SSL/Port/Ping/Metric/Log monitor, SLO, and Setup Health fix tools", () => {
    const setupNames: Array<string> = namesOf(
      selectRelevantToolsForTurn(ALL_WRITE_TOOLS, {
        prompt:
          "Set up SSL monitoring for example.com, create a 99.9% SLO, and fix my setup health warnings",
      }),
    );

    expect(setupNames.length).toBeLessThanOrEqual(DEFAULT_MAX_TOOLS_PER_TURN);
    expect(setupNames).toContain(SET_UP_WEBSITE_MONITORING_TOOL_NAME);
    expect(setupNames).toContain(SET_UP_MONITOR_TOOL_NAME);
    expect(setupNames).toContain(SET_UP_SLO_TOOL_NAME);
    expect(setupNames).toContain(APPLY_SETUP_HEALTH_FIX_TOOL_NAME);
  });

  test("page context routes ambiguous 'this' prompts to the page's domain tools", () => {
    const incidentTools: Array<string> = namesOf(
      selectRelevantToolsForTurn(ALL_WRITE_TOOLS, {
        prompt: "What happened here?",
        pageContext: {
          type: AIChatPageContextType.Incident,
          entityId: "inc-42",
        },
      }),
    );

    expect(incidentTools).toContain("query_incidents");
    expect(incidentTools).toContain("get_incident_timeline");
    expect(incidentTools).toContain("get_ai_investigation");
    expect(incidentTools).not.toContain("query_data_stores");

    const sloDomains: Array<ToolDomain> = getDomainsForPageContext({
      type: AIChatPageContextType.Slo,
      entityId: "slo-1",
    });
    expect(sloDomains).toContain(ToolDomain.Slos);

    const securityDomains: Array<ToolDomain> = getDomainsForPageContext({
      type: AIChatPageContextType.SecurityCase,
      entityId: "case-1",
    });
    expect(securityDomains).toContain(ToolDomain.SecurityEvents);
  });

  test("preserves tools used earlier in the conversation on short follow-ups", () => {
    const messages: Array<LLMMessage> = [
      { role: "user", content: "Check our Kubernetes pods and slow traces" },
      {
        role: "assistant",
        content: "",
        toolCalls: [
          { id: "c1", name: "query_telemetry_resources", arguments: {} },
          { id: "c2", name: "query_traces", arguments: {} },
        ],
      },
      { role: "tool", toolCallId: "c1", content: "{}" },
      { role: "tool", toolCallId: "c2", content: "{}" },
      { role: "assistant", content: "Found 2 pods with high p95 latency." },
      { role: "user", content: "Show me more detail on the first one" },
    ];

    const signals: {
      prompt: string;
      recentPrompts: Array<string>;
      recentlyUsedToolNames: Array<string>;
    } = extractToolSubsetSignalsFromMessages(messages);

    expect(signals.prompt).toBe("Show me more detail on the first one");
    expect(signals.recentlyUsedToolNames).toEqual([
      "query_telemetry_resources",
      "query_traces",
    ]);

    const selected: Array<string> = namesOf(
      selectRelevantToolsForTurn(ALL_WRITE_TOOLS, signals),
    );
    expect(selected.length).toBeLessThanOrEqual(DEFAULT_MAX_TOOLS_PER_TURN);
    expect(selected).toContain("query_telemetry_resources");
    expect(selected).toContain("query_traces");
  });

  test("falls back gracefully to the full permission-filtered set on explicit cross-platform audits or 4+ domains", () => {
    const auditResult: ToolSubsetResult = selectRelevantToolsWithReason(
      ALL_WRITE_TOOLS,
      {
        prompt:
          "Give me a full project audit across everything in this project",
      },
    );
    expect(auditResult.usedBroadFallback).toBe(true);
    expect(auditResult.tools.length).toBe(ALL_WRITE_TOOLS.length);

    const multiDomainPrompt: string =
      "Check incidents, error logs, p95 traces, SLO burn rate, security cases, and workflows";
    expect(
      getDomainsForPrompt(multiDomainPrompt).length,
    ).toBeGreaterThanOrEqual(4);

    const multiResult: ToolSubsetResult = selectRelevantToolsWithReason(
      ALL_WRITE_TOOLS,
      {
        prompt: multiDomainPrompt,
      },
    );
    expect(multiResult.usedBroadFallback).toBe(true);
    expect(multiResult.tools.length).toBe(ALL_WRITE_TOOLS.length);
  });
});
