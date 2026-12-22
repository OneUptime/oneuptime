// UX rule: Docs/ux/README.md#names
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { EXPLAIN_NO_FIX_TOOL_NAME } from "../../../Types/AutoRemediation/RemediationRound";
import {
  CALL_MCP_TOOL_TOOL_NAME,
  CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME,
  LIST_MCP_TOOLS_TOOL_NAME,
} from "../../../Types/AI/ExternalMcpServer/ExternalMcpToolNames";
import {
  LIST_CLUSTER_ACCESS_TOOL_NAME,
  RUN_KUBECTL_TOOL_NAME,
} from "../../../Types/Kubernetes/KubernetesClusterAiAccessToolNames";
import AIRunEvent from "../../../Models/DatabaseModels/AIRunEvent";
import AIRunEventType from "../../../Types/AI/AIRunEventType";
import ObjectID from "../../../Types/ObjectID";
import { Translator } from "../../../Types/Translator";
import {
  describeLiveActivity,
  friendlyToolNames,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/ChatActivityFeed";
import {
  EvidenceToolDescription,
  getKnownEvidenceTool,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/InvestigationEvidenceFormat";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  isWordedInDashboardLocale,
  placeholdersOf,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

/*
 * EVERY STEP OneUptime AI TAKES READS AS WHAT IT DOES, IN THE READER'S
 * LANGUAGE.
 *
 * While Ask AI answers, its live line names the step it is on ("Checking
 * SLOs"), and an investigation's activity and its Evidence checked list
 * say each step again once it ran ("Checked SLOs"). Both read the tool a
 * step ran from two lists of the Dashboard - ChatActivityFeed's step
 * labels and InvestigationEvidenceFormat's evidence lines - and a tool
 * missing from them read as its own name: "Running query_slos", "Ran
 * query slos", in English on every page.
 *
 * So every tool a run can call - each of the toolbox's, and each one a
 * run adds beside it (kubectl, infrastructure commands, fixes and their
 * rollback, the project's MCP servers, the rest of a long output) - has a
 * step label and an evidence line, and each of those is worded in the
 * sixteen languages the Dashboard speaks. A new tool, or a new word, that
 * skips either fails here, not on a reader's screen.
 */

const RUST_AI_AGENTIC_FILE: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-ai/src/agentic.rs",
);

const RUST_TOOL_LIST_BLOCK: RegExp =
  /pub const AGENTIC_OBSERVABILITY_TOOL_NAMES:\s*&\[&str\]\s*=\s*&\[([\s\S]*?)\];/;
const QUOTED_TOOL_NAME: RegExp = /"([a-z][a-z0-9_]*)"/g;

function rustObservabilityToolNames(): Array<string> {
  const source: string = fs.readFileSync(RUST_AI_AGENTIC_FILE, "utf8");
  const match: RegExpExecArray | null = RUST_TOOL_LIST_BLOCK.exec(source);

  if (!match) {
    return [];
  }

  return Array.from(match[1]!.matchAll(QUOTED_TOOL_NAME)).map(
    (entry: RegExpMatchArray): string => {
      return entry[1]!;
    },
  );
}

const KNOWN_SHARED_TOOLS: ReadonlyArray<string> = [
  RUN_KUBECTL_TOOL_NAME,
  LIST_CLUSTER_ACCESS_TOOL_NAME,
  LIST_MCP_TOOLS_TOOL_NAME,
  CALL_MCP_TOOL_TOOL_NAME,
  CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME,
  EXPLAIN_NO_FIX_TOOL_NAME,
  "read_tool_output",
  "roll_back_change",
  "list_command_targets",
  "execute_remediation_command",
  "propose_remediation_commands",
];

const EVERY_TOOL: Array<string> = Array.from(
  new Set([
    ...rustObservabilityToolNames(),
    ...KNOWN_SHARED_TOOLS,
    ...Object.keys(friendlyToolNames),
  ]),
).sort();

function stepLabel(tool: string): string | undefined {
  return Object.prototype.hasOwnProperty.call(friendlyToolNames, tool)
    ? friendlyToolNames[tool]
    : undefined;
}

function evidenceLine(tool: string): string | undefined {
  const known: EvidenceToolDescription | null = getKnownEvidenceTool(tool);

  return known ? known.description : undefined;
}

// The step a run is on while it calls `tool`, as Ask AI's live line says it.
function liveStep(tool: string, translator: Translator): string {
  const event: AIRunEvent = new AIRunEvent(ObjectID.generate());
  event.eventType = AIRunEventType.ToolCallStarted;
  event.toolName = tool;

  return describeLiveActivity([event], translator).text;
}

describe("every tool a run can call is checked", () => {
  test("the Rust observability toolbox and shared tools are read", () => {
    expect(rustObservabilityToolNames().length).toBeGreaterThanOrEqual(20);
    expect(EVERY_TOOL.length).toBeGreaterThanOrEqual(60);
    expect(EVERY_TOOL).toEqual(expect.arrayContaining([...KNOWN_SHARED_TOOLS]));
  });
});

describe("every tool says what it does while it runs and what it did once it ran", () => {
  test.each(EVERY_TOOL)("%s has a step label", (tool: string) => {
    expect({ tool, label: stepLabel(tool) }).toEqual({
      tool,
      label: expect.any(String),
    });
  });

  test.each(EVERY_TOOL)("%s has an evidence line", (tool: string) => {
    expect({ tool, line: evidenceLine(tool) }).toEqual({
      tool,
      line: expect.any(String),
    });
  });

  test.each(EVERY_TOOL)(
    "%s is never named by its own name in either",
    (tool: string) => {
      for (const words of [stepLabel(tool), evidenceLine(tool)]) {
        expect(words).toBeDefined();
        expect(words).not.toContain(tool);
        // A tool's name, or any part of one ("query_slos").
        expect(words).not.toContain("_");
      }
    },
  );
});

describe("every step label and evidence line is the Dashboard's English", () => {
  const english: Record<string, string> = readDashboardLocale("en");

  test.each(EVERY_TOOL)(
    "%s's words are keys English holds as themselves",
    (tool: string) => {
      for (const words of [stepLabel(tool)!, evidenceLine(tool)!]) {
        expect({ key: words, english: english[words] }).toEqual({
          key: words,
          english: words,
        });
      }
    },
  );
});

describe.each(DASHBOARD_LANGUAGES)("in %s", (language: string) => {
  const words: Record<string, string> = readDashboardLocale(language);

  test.each(EVERY_TOOL)(
    "%s's step and evidence line are worded",
    (tool: string) => {
      for (const key of [stepLabel(tool)!, evidenceLine(tool)!]) {
        expect({
          key,
          worded: isWordedInDashboardLocale(key, language),
        }).toEqual({ key, worded: true });
        expect(placeholdersOf(words[key]!)).toEqual(placeholdersOf(key));
      }
    },
  );

  test("the live line says each step in the reader's words, never the tool's name", () => {
    const translator: Translator = dashboardTranslator(language);

    for (const tool of EVERY_TOOL) {
      const said: string = liveStep(tool, translator);

      expect({ tool, said }).toEqual({ tool, said: words[stepLabel(tool)!] });
      expect(said).not.toContain(tool);
    }
  });
});

describe("a tool the lists do not know still reads as a step", () => {
  test("named in a sentence, never left blank", () => {
    const translator: Translator = dashboardTranslator("de");

    expect(liveStep("some_new_tool", translator)).toBe(
      translator.translateTemplate("Running {{tool}}", {
        tool: "some_new_tool",
      }),
    );
    expect(evidenceLine("some_new_tool")).toBeUndefined();
  });
});
