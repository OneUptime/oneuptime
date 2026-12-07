import {
  AI_SRE,
  ASK_AI,
  CODE_PAGE,
  EXTERNAL_MCP_SERVERS,
  GITHUB_APP,
  INFRASTRUCTURE_AI_AGENTS,
  LLM_PROVIDERS,
  MCP_SERVER,
} from "./AiDocsPages";
import { tables } from "./DocsPageShape";
import {
  MCP_CLIENTS,
  MCP_CLIENT_NAMES,
  MCP_SIGN_IN_ANSWERS,
  McpClient,
  McpConnectSetupStep,
  getMcpConnectSetup,
} from "../../../FeatureSet/Dashboard/src/Components/Mcp/McpConnectSetup";
import { escapeRegExp } from "./DocsTranslationChecks";
import {
  PACKAGES_DIR,
  bold,
  codeIn,
  englishPage,
  englishSection,
  readRepoFile,
  rowStartingWith,
  sourceFilesUnder,
  tableWithHeader,
} from "./InventoryAndApiDocsSupport";
import AIChatPermissionMode, {
  AIChatPermissionModeHelper,
} from "Common/Types/AI/AIChatPermissionMode";
import { AUTOMATIC_FIX_SWITCH_COLUMNS } from "Common/Types/AI/AutomaticFixPullRequests";
import {
  DEFAULT_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES,
  DEFAULT_AI_RUN_TIME_LIMIT_IN_MINUTES,
  MAX_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES,
} from "Common/Types/AI/AIAgentRunLimits";
import { PROJECT_AI_RUN_COMMAND_TIME_LIMIT_COLUMN } from "Common/Types/AI/ProjectAiRunLimits";
import {
  PROJECT_AI_RUN_LIMIT_FIELDS,
  ProjectAiRunLimitField,
  ProjectAiRunLimitsCopy,
} from "../../../FeatureSet/Dashboard/src/Components/AISettings/ProjectAiSettingsCopy";
import { INCIDENT_AND_ALERT_TRIGGER_ENTITIES } from "Common/Types/AutoRemediation/AutoRemediationTriggerEntity";
import {
  REMEDIATION_ROUND_TRY_AGAIN_REFUSALS,
  RemediationRoundTryAgainRefusal,
} from "Common/Types/AutoRemediation/RemediationRound";
import AutoRemediationRoundRateLimit, {
  AutoRemediationRoundRateLimitBucket,
} from "Common/Server/Middleware/AutoRemediationRoundRateLimit";
import {
  REMEDIATION_FIX_STEP_COPY,
  REMEDIATION_ROUND_COPY,
} from "../../../FeatureSet/Dashboard/src/Components/AutoRemediation/RemediationStepCopy";
import { REMEDIATION_STEP_STATUS_TEXT } from "../../../FeatureSet/Dashboard/src/Components/AutoRemediation/RemediationStepStatus";
import {
  CODE_TASK_LIMITS,
  CODE_TASK_LOG_WINDOWS_IN_HOURS,
} from "Common/Types/AI/CodeTask";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "Common/Types/AI/CodeFixTaskType";
import {
  CODE_TASK_MAX_ATTEMPTS,
  CODE_TASK_RETRY_DELAYS_IN_MINUTES,
} from "Common/Types/AI/CodeTaskRetry";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import {
  CodeHost,
  CodeHostCapability,
} from "Common/Types/CodeRepository/CodeHost";
import CodeRepositoryType from "Common/Types/CodeRepository/CodeRepositoryType";
import {
  PRODUCTION_REVIEW_LIMITS,
  PRODUCTION_REVIEW_WINDOWS,
  ProductionReviewPosting,
  ProductionReviewPullRequestContent,
  ProductionReviewSection,
  ProductionReviewUtil,
} from "Common/Types/CodeRepository/ProductionReview";
import {
  NOT_SENSITIVE_MARKER,
  SENSITIVE_DATA_LIMITS,
  SensitiveDataLeakKind,
  SensitiveDataPosting,
  SensitiveDataSink,
} from "Common/Types/CodeRepository/ProductionReviewSensitiveData";
import DataSensitivity from "Common/Types/DataSecurity/DataSensitivity";
import SecuritySeverity from "Common/Types/SecuritySeverity";
import LlmType from "Common/Types/LLM/LlmType";
import {
  CodeRepositoryRunnerChoiceKind,
  decideCodeRepositoryRunner,
} from "Common/Types/Runner/CodeRepositoryRunner";
import {
  CodeRepositorySetting,
  getCodeRepositorySettingsPath,
} from "Common/Types/CodeRepository/CodeRepositorySetting";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Docs overhaul task 27: what the AI pages say, held to the code that makes
 * it true. AiDocsTranslations holds the 16 translations to these English
 * pages, line for line, so a fact that changes here changes in every
 * language with the English.
 *
 * The suite reads the product's sources as text where they are React or
 * server code a docs test cannot load, and imports the small Common types
 * that decide a fact. Each fact names the source that makes it true, so a
 * change there fails the fact until the page says the new thing.
 *
 * The older suites keep holding what they already held (the Kubernetes AI
 * agent, the daily limits, the fixing switches, the LLM provider guide's
 * examples, the resource AI agents' policy tables); this one holds what the
 * rewrite added or changed: where each thing opens, the conversation's
 * modes and controls, every way a fix task starts, the budgets and timers
 * of a fix run, the GitHub commands, which provider AI uses, the MCP
 * server's tools and limits, and the plans.
 */

const DASHBOARD: string = "App/FeatureSet/Dashboard/src";

function dashboardSource(relativePath: string): string {
  return readRepoFile(`${DASHBOARD}/${relativePath}`);
}

// One line of text: a page's paragraph or a source's statement, unwrapped.
function flat(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

/*
 * Whether the repository's Settings page draws what the marker names inside
 * its More settings (AdvancedPageSection): what the pages say is "under
 * More settings" must be there.
 */
function isUnderMoreSettings(settings: string, marker: string): boolean {
  const opens: number = settings.indexOf("<AdvancedPageSection");
  const closes: number = settings.indexOf("</AdvancedPageSection>");
  const at: number = settings.indexOf(marker);

  return opens !== -1 && at > opens && at < closes;
}

// The first number a source assigns to a named constant.
function numberConstant(source: string, name: string): number {
  const match: RegExpMatchArray | null = source.match(
    new RegExp(`${escapeRegExp(name)}: number = ([\\d_ *]+);`),
  );

  if (!match) {
    throw new Error(`No number constant ${name}`);
  }

  // A product of digit literals: "15 * 60 * 1000", "100_000".
  return Number(
    (match[1] as string)
      .replace(/_/g, "")
      .split("*")
      .reduce((product: number, factor: string): number => {
        return product * Number(factor.trim());
      }, 1),
  );
}

// The string a source assigns to a named constant.
function stringConstant(source: string, name: string): string {
  const match: RegExpMatchArray | null = source.match(
    new RegExp(`${escapeRegExp(name)}: string = "([^"]+)";`),
  );

  if (!match) {
    throw new Error(`No string constant ${name}`);
  }

  return match[1] as string;
}

describe("Ask AI", () => {
  const page: string = englishPage(ASK_AI);
  const open: Array<Array<string>> = tableWithHeader(
    englishSection(ASK_AI, "## Open Ask AI"),
    "Where",
  );

  it("opens from the header's Ask AI button and Ctrl/Cmd + I, but leaves the keys to a text box being typed in", () => {
    const header: string = dashboardSource("Components/Header/AskAI.tsx");
    const dialog: string = dashboardSource("Components/AIChat/AskAiPanel.tsx");
    // The keys the panel and what stands in for it read (#12412).
    const shortcut: string = dashboardSource(
      "Components/AIChat/AskAiShortcut.ts",
    );
    const anyPage: string = rowStartingWith(open, "Any page").join(" | ");

    // The button's name is the docs' "Ask AI", in the reader's language.
    expect(header).toContain(
      'ASK_AI_BUTTON_LABEL: string = translationKey("Ask AI")',
    );
    expect(header).toContain("name={label}");
    expect(header).toContain('shortcut={[KeyboardKey.Mod, "I"]}');
    expect(dialog).toContain("isAskAiShortcut(event)");
    expect(shortcut).toContain('event.key.toLowerCase() !== "i"');
    expect(shortcut).toContain('target.tagName === "TEXTAREA"');
    expect(shortcut).toContain("target.isContentEditable");
    expect(anyPage).toContain(`Click ${bold("Ask AI")} in the header`);
    expect(anyPage).toContain("`Ctrl` + `I` (`Cmd` + `I` on a Mac)");
    expect(anyPage).toContain(
      "While you type in a text box or an editor, the keys stay the editor's italics shortcut.",
    );
  });

  it("is an action of the command palette, which opens with Ctrl/Cmd + K", () => {
    const palette: string = dashboardSource(
      "Components/CommandPalette/DashboardCommandPalette.tsx",
    );
    const search: string = dashboardSource("Components/Header/Search.tsx");

    expect(palette).toContain('t("commandPalette.actions.askAi", "Ask AI")');
    expect(search).toContain('shortcut={[KeyboardKey.Mod, "K"]}');
    expect(rowStartingWith(open, "The command palette").join(" | ")).toContain(
      `\`Ctrl\` + \`K\` (\`Cmd\` + \`K\` on a Mac) and choose ${bold("Ask AI")}`,
    );
  });

  it("opens with the evidence from a log error pattern and a chart's findings, through Explain with AI", () => {
    for (const source of [
      "Components/Logs/ErrorPatternDetail.tsx",
      "Components/Telemetry/InvestigationDrawer.tsx",
    ]) {
      const text: string = dashboardSource(source);

      expect({ source, explains: text.includes("Explain with AI") }).toEqual({
        source,
        explains: true,
      });
      expect(text).toContain("EventName.AI_CHAT_TOGGLE");
    }

    expect(
      rowStartingWith(open, "A log error pattern, or a chart's findings")[1],
    ).toContain(`Click ${bold("Explain with AI")}`);
  });

  /*
   * A saved /ai/chat conversation address opens the Ask AI panel beside the
   * page the person was on (Pages/AICopilot passes the browser back to it),
   * not a second full-page design, while Ask AI itself opens from the header
   * and command palette rather than as a Products menu redirect stub.
   */
  it("opens from a saved conversation address beside the page you were on", () => {
    const routes: string = flat(dashboardSource("Utils/RouteMap.ts"));
    const address: string = dashboardSource("Pages/AICopilot/AICopilot.tsx");

    expect(routes).toContain(
      "[PageMap.AI_COPILOT_CONVERSATION]: new Route( `/dashboard/${RouteParams.ProjectID}/ai/chat/${RouteParams.ModelID}`, )",
    );
    expect(address).toContain("openAskAi({");
    expect(address).toContain("Navigation.goBack();");
    expect(rowStartingWith(open, "A conversation link")[1]).toContain(
      "Open a saved conversation address (`/ai/chat`). Ask AI opens beside the page you were on. Each conversation has its own address",
    );
  });

  /*
   * Docked at the side of the window, the page making room for it; a sheet
   * over the page where there is no room for both, the whole screen on a
   * phone; its edge drags; Esc or Ask AI again gives the page the window
   * back; the conversation is kept; and an answer still being written when it
   * closed says when it is ready (AskAiResumeButton).
   */
  it("opens beside the page, which makes room for it, and closing it loses nothing", () => {
    const panel: string = dashboardSource("Components/AIChat/AskAiPanel.tsx");
    const layout: string = dashboardSource(
      "Components/AIChat/AskAiPanelLayout.ts",
    );
    const dock: string = readRepoFile("Common/UI/Utils/PageDock.ts");
    const resume: string = dashboardSource(
      "Components/AIChat/AskAiResumeButton.tsx",
    );
    const said: string = flat(englishSection(ASK_AI, "## Open Ask AI"));

    expect(panel).toContain(
      "usePageDock(props.isDocked ? props.width : null);",
    );
    expect(dock).toContain("padding-inline-end");
    expect(panel).toContain("<AskAiResizeHandle");
    expect(panel).toContain(
      'role={props.isDocked ? "complementary" : "dialog"}',
    );
    expect(layout).toContain("ASK_AI_DOCK_MIN_WINDOW_WIDTH: number = 1024");
    expect(panel).toContain('"inset-0 sm:start-auto sm:w-[28rem]');
    expect(panel).toContain('event.key === "Escape"');
    expect(panel).toContain("<AskAiResumeButton");
    expect(resume).toContain('translator.translateText("Ask AI has answered")');
    expect(said).toContain(
      "Ask AI opens at the side of the window, and the page makes room for it: nothing is hidden behind it, so you can keep working on the page, move to other pages and ask again. Drag its edge to make it wider or narrower. Press `Esc` in it, or click **Ask AI** again, to give the page the whole window back. With it open, `Ctrl` + `I` (`Cmd` + `I` on a Mac) goes from the page to the box you type in, and from there closes it. The conversation stays where you left it: open Ask AI again to carry on. If you close it while it is still answering, a reminder in the corner says when the answer is ready, and opens it. On a tablet or a phone, where there is no room for both, it opens over the page, and on a phone it fills the screen.",
    );
  });

  /*
   * The start offers the page's own questions, and the context chip can be
   * removed and added back (PageContextChip's attach button).
   */
  it("suggests the page's own questions, and the chip can be removed and added back", () => {
    const start: string = dashboardSource("Components/AIChat/ChatHomeView.tsx");
    const chip: string = dashboardSource(
      "Components/AIChat/PageContextChip.tsx",
    );
    const said: string = flat(englishSection(ASK_AI, "## Page context"));

    expect(start).toContain(
      "PageContextUtil.getSuggestions(context, translator)",
    );
    expect(chip).toContain('translateText("Remove page context")');
    expect(chip).toContain('"Attach this page as context for your questions"');
    expect(said).toContain(
      "the composer shows a chip with the page's subject, and the questions it suggests are that page's own. Remove the chip to ask about the whole project instead, and add it back the same way. Open Ask AI on another page and the context follows you.",
    );
  });

  /*
   * The questions follow where the record on screen stands (the follow-up
   * #5273 listed): the read that names the chip also reads the record's
   * state, each time Ask AI opens (useAiChat's resolveEntity) - resolved
   * and where a maintenance event is in its life asked of the one rule
   * (ResolvedStateUtil, ScheduledMaintenanceStartUtil) - and the states
   * named here are the ones PageEntityState gives questions of their own.
   */
  it("says the questions follow where the record stands, read each time Ask AI opens", () => {
    const context: string = flat(
      dashboardSource("Components/AIChat/PageContext.ts"),
    );
    const states: string = dashboardSource(
      "Components/AIChat/PageEntityState.ts",
    );
    const hook: string = dashboardSource("Components/AIChat/useAiChat.ts");
    const said: string = flat(englishSection(ASK_AI, "## Page context"));

    expect(hook).toContain("PageContextUtil.resolveEntity(detected)");
    for (const stateRead of [
      "currentIncidentStateId: true",
      "currentAlertStateId: true",
      "currentMonitorStatus: { isOperationalState: true }",
      "currentScheduledMaintenanceStateId: true",
      "ResolvedStateUtil.isResolved({",
      "ScheduledMaintenanceStartUtil.getPhase({",
    ]) {
      expect(context).toContain(stateRead);
    }
    for (const [state, title] of [
      ["Incident && state === PageEntityState.Resolved", "Prevent a repeat"],
      ["Alert && state === PageEntityState.Resolved", "Was it real?"],
      [
        "Monitor && state === PageEntityState.NotOperational",
        "Why not operational?",
      ],
      [
        "ScheduledMaintenanceEvent && state === PageEntityState.Upcoming",
        "Healthy before it starts?",
      ],
      [
        "ScheduledMaintenanceEvent && state === PageEntityState.Ended",
        "Back to normal?",
      ],
    ]) {
      expect(flat(states)).toContain(state);
      expect(states).toContain(`title: "${title}"`);
    }

    expect(said).toContain(
      "On an incident, an alert, a monitor or a maintenance event, the questions also follow where that record stands, read each time Ask AI opens on it. A resolved incident asks how the response went and what would stop it happening again, a resolved alert whether it was a real problem and how often alerts like it fire, and a monitor that is not operational asks why. A maintenance event that has not started asks whether its monitors are healthy before it does, and one that has ended whether they are back to normal.",
    );
  });

  it("asks before it acts by default, and names the modes as the picker does", () => {
    const picker: string = dashboardSource(
      "Components/AIChat/PermissionModePicker.tsx",
    );
    const modes: Array<Array<string>> = tableWithHeader(
      englishSection(ASK_AI, "## Actions and permission modes"),
      "Mode",
    );

    expect(AIChatPermissionModeHelper.getDefault()).toBe(
      AIChatPermissionMode.AskForApproval,
    );

    for (const [mode, label] of [
      [AIChatPermissionMode.AskForApproval, "Ask to act"],
      [AIChatPermissionMode.AutoRun, "Auto-run"],
      [AIChatPermissionMode.ReadOnly, "Read-only"],
    ] as Array<[AIChatPermissionMode, string]>) {
      expect(picker).toContain(
        `[AIChatPermissionMode.${mode}]: translationKey("${label}")`,
      );
    }

    expect(
      modes.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual([bold("Ask to act"), bold("Auto-run"), bold("Read-only")]);
    expect(rowStartingWith(modes, bold("Ask to act"))[1]).toContain(
      "The default.",
    );
  });

  it("names the approval card's buttons as the card draws them", () => {
    const card: string = dashboardSource(
      "Components/AIChat/ToolApprovalCard.tsx",
    );
    const row: string = englishSection(
      ASK_AI,
      "## Actions and permission modes",
    );

    for (const button of ["Allow", "Skip", "Deny all"]) {
      expect(card).toContain(`translator.translateText("${button}")`);
      expect(row).toContain(bold(button));
    }
  });

  it("lists an action for every change the AI toolbox can make", () => {
    const toolbox: string = readRepoFile(
      "Common/Server/Utils/AI/Toolbox/Index.ts",
    );
    const actions: string = flat(
      englishSection(ASK_AI, "## Actions and permission modes"),
    );

    for (const [tool, says] of [
      ["CreateIncidentTool", "Create an incident"],
      // An alert, as an incident (#5301).
      ["CreateAlertTool", "Create an incident or an alert"],
      [
        "AddIncidentAffectedResourcesTool",
        "Link an incident or an alert to the infrastructure and services it is about",
      ],
      [
        "AddAlertAffectedResourcesTool",
        "Link an incident or an alert to the infrastructure and services it is about",
      ],
      [
        "AcknowledgeIncidentTool",
        "acknowledge or resolve incidents and alerts",
      ],
      ["ResolveAlertTool", "acknowledge or resolve incidents and alerts"],
      ["ChangeIncidentSeverityTool", "change an incident's severity"],
      [
        "CreateIncidentNoteTool",
        "Post an internal note on an incident or an alert",
      ],
      [
        "CreateAlertNoteTool",
        "Post an internal note on an incident or an alert",
      ],
      [
        "PostIncidentStatusUpdateTool",
        "Post a public status update on an incident",
      ],
      ["PageOnCallPolicyTool", "Page an on-call policy"],
      ["RunRunbookTool", "run a runbook"],
      [
        "StartInvestigationTool",
        "start an AI investigation of an incident or alert",
      ],
      [
        "CommitCodeToBranchTool",
        "commit to a new branch of a repository on GitHub, GitLab, Forgejo or Gitea",
      ],
      ["OpenCodePullRequestTool", "open a pull request"],
    ] as Array<[string, string]>) {
      expect({ tool, inToolbox: toolbox.includes(`    ${tool},`) }).toEqual({
        tool,
        inToolbox: true,
      });
      expect({ tool, said: actions.includes(says) }).toEqual({
        tool,
        said: true,
      });
    }

    /*
     * Chat-authored commits never land where nobody has to merge them: said
     * in the Code changes section the list of actions points to (#6983).
     */
    expect(toolbox).toContain("These never touch the default or a protected");
    expect(actions).toContain("See [Code changes](#code-changes).");
    expect(flat(englishSection(ASK_AI, "## Code changes"))).toContain(
      "Ask AI never writes to the default branch or a protected one, so a person still merges the change.",
    );

    /*
     * Any host with pull requests: GitHub through the App, GitLab, Forgejo
     * and Gitea through the repository's connection - a Git server has
     * none to open (CodeWriteTools).
     */
    const writeTools: string = flat(
      readRepoFile("Common/Server/Utils/AI/Toolbox/CodeWriteTools.ts"),
    );
    expect(writeTools).toContain(
      "if (type === CodeRepositoryType.Git) { throw new BadDataException(",
    );
    expect(writeTools).toContain(
      "is on a Git server, which has no pull requests for chat to open.",
    );
    expect(actions).toContain(
      "open a pull request (a merge request on GitLab)",
    );
  });

  it("offers the project's providers and the global ones, the default first chosen", () => {
    const service: string = readRepoFile(
      "Common/Server/Services/LlmProviderService.ts",
    );
    const chat: string = dashboardSource("Components/AIChat/useAiChat.ts");
    const steering: string = flat(
      englishSection(ASK_AI, "## Steering a conversation"),
    );

    expect(service).toContain(
      "every provider configured for the project plus every global provider",
    );
    expect(chat).toContain(
      '(data["defaultProviderId"] as string) || undefined',
    );
    // Only when there is a choice: one provider draws no picker at all.
    expect(dashboardSource("Components/AIChat/AskAiPanel.tsx")).toContain(
      "chat.providers.length > 1 ? (",
    );
    expect(steering).toContain(
      "When your project can use more than one LLM provider, the composer's provider picker lists your project's LLM providers and the global ones, with the default marked. A new conversation uses the default.",
    );
  });

  // The live line: what it does now, and its steps a click away.
  it("says what it is doing in one line, which opens into its steps", () => {
    const messages: string = dashboardSource(
      "Components/AIChat/ChatMessageList.tsx",
    );
    const steering: string = flat(
      englishSection(ASK_AI, "## Steering a conversation"),
    );

    expect(messages).toContain('data-testid="ai-chat-live-step"');
    expect(messages).toContain(
      '{ one: "{{count}} step", other: "{{count}} steps" }',
    );
    expect(steering).toContain(
      "While it answers, one line says what it is doing now, such as searching logs. Click the number of steps beside it to see each step.",
    );
  });

  // The history: All conversations in the header, the last three on the start.
  it("keeps every conversation a click away, and the last three on the start", () => {
    const dialog: string = dashboardSource("Components/AIChat/AskAiPanel.tsx");
    const start: string = dashboardSource("Components/AIChat/ChatHomeView.tsx");
    const steering: string = flat(
      englishSection(ASK_AI, "## Steering a conversation"),
    );

    expect(dialog).toContain('translator.translateText("All conversations")');
    expect(numberConstant(start, "RECENT_CONVERSATIONS_SHOWN")).toBe(3);
    expect(steering).toContain(
      `${bold("All conversations")}, in Ask AI's header, lists your conversations, newest first, to open again or delete. A new conversation's start shows the last three.`,
    );
  });

  it("names the rating, cost and download controls as the conversation draws them", () => {
    const messages: string = dashboardSource(
      "Components/AIChat/ChatMessageList.tsx",
    );
    const download: string = dashboardSource(
      "Components/AIChat/ChatDownloadMenu.tsx",
    );
    const steering: string = englishSection(
      ASK_AI,
      "## Steering a conversation",
    );

    for (const title of ["Good answer", "Poor answer"]) {
      expect(messages).toContain(`translator.translateText("${title}")`);
      expect(steering).toContain(bold(title));
    }

    for (const text of [
      "Download conversation",
      "Download as Markdown",
      "Download as PDF",
    ]) {
      expect(download).toContain(`text="${text}"`);
      expect(steering).toContain(bold(text));
    }

    // Under an answer, its sources; the newest one's cost, tokens and queries.
    expect(messages).toContain(
      '{ one: "{{count}} source", other: "{{count}} sources" }',
    );
    expect(messages).toContain("totalCostInUSDCents");
    expect(messages).toContain('other: "{{count}} tokens"');
    expect(messages).toContain('other: "{{count}} queries"');
    expect(flat(steering)).toContain(
      "Under each answer, its sources open into the queries it ran, and the newest answer's also say how many queries it ran, its tokens and its cost.",
    );
  });

  it("needs the Growth plan on OneUptime Cloud, Enable AI and a provider, and says so in that order", () => {
    const gate: string = dashboardSource("Components/AI/AIPlanGate.tsx");
    const availability: string = dashboardSource(
      "Components/AIChat/AIChatAvailability.ts",
    );
    const requirements: string = flat(
      englishSection(ASK_AI, "## Requirements"),
    );
    const troubleshooting: string = flat(
      englishSection(ASK_AI, "## Troubleshooting"),
    );

    expect(gate).toContain("PlanType.Growth,");
    expect(PlanType.Growth).toBe("Growth");
    expect(requirements).toContain(
      bold("The Growth plan, on OneUptime Cloud."),
    );
    expect(requirements).toContain(
      `${bold("Enable AI")}, on ${bold("Project Settings → AI → AI Features")}, turns every AI feature of the project off, Ask AI included.`,
    );

    // Ask AI says why before anything is typed, in this order.
    const order: Array<number> = [
      "PlanUpgradeRequired = ",
      "DisabledForProject = ",
      "NoProviderConfigured = ",
    ].map((reason: string): number => {
      return availability.indexOf(reason);
    });

    expect(order).toEqual(
      [...order].sort((a: number, b: number): number => {
        return a - b;
      }),
    );
    expect(troubleshooting).toContain(
      `the project's plan does not include AI, ${bold("Enable AI")} is off, or the project has no LLM provider`,
    );
  });

  it("links the incident's own conversation to the AI SRE section about it", () => {
    expect(page).toContain(
      "[Talk to OneUptime AI about the incident](/docs/ai/ai-sre#talk-to-oneuptime-ai-about-the-incident)",
    );
    expect(englishPage(AI_SRE).split("\n")).toContain(
      "## Talk to OneUptime AI about the incident",
    );
  });

  /*
   * Issue #5259: on a host's page Ask AI answered that it had no tool to run
   * a command, though the Host AI agent was connected. The section says what
   * it runs now, through which agent, for whom - and what never runs.
   */
  it("runs the page's resource's read-only commands through its AI agent, for the resources you may view", () => {
    const api: string = readRepoFile("Common/Server/API/AIChatAPI.ts");
    const access: string = flat(
      readRepoFile("Common/Server/Utils/AI/Chat/ChatInfrastructureAccess.ts"),
    );
    const section: string = flat(
      englishSection(ASK_AI, "## Commands on your infrastructure"),
    );

    // Every turn the chat API starts, and every one it resumes, asks for it.
    expect(api.split("offersPageInfrastructure: true,").length - 1).toBe(2);
    expect(section).toContain(
      "Ask AI runs commands on it through that agent when you ask",
    );

    // The resource or cluster on the page, or what an incident or alert links.
    expect(access).toContain("ResourceAiAccessService.getStatusForResource({");
    expect(access).toContain(
      "KubernetesClusterAiAccessService.getStatusForCluster({",
    );
    expect(access).toContain("ResourceAiAccessService.getStatusesForSubject({");
    expect(section).toContain("or a Kubernetes cluster)");
    expect(section).toContain(
      "Opened on an incident or an alert, it reaches the resources linked to it.",
    );

    // An investigation's own read-only toolkits: never a change.
    expect(access).toContain("new KubectlInvestigationToolkit(");
    expect(access).toContain("new InfrastructureInvestigationToolkit(");
    expect(access).not.toContain("isMutation: true");
    expect(section).toContain(
      "It runs only the read-only commands an AI investigation may run on that kind of resource",
    );
    expect(section).toContain(
      "A change through the agent, such as restarting a service, never runs from Ask AI: it gives you the exact command instead",
    );

    /*
     * As many as the answer needs (#6440): no count of its own, only a cap
     * a caller passes, through each kind of agent's toolkit, and none does.
     */
    expect(access).not.toContain("MAX_INFRASTRUCTURE_COMMANDS_PER_ANSWER");
    expect(access).toContain("maxCommands?: number | undefined;");
    expect(access.split("maxCommands: data.maxCommands,").length - 1).toBe(2);
    expect(api).not.toContain("maxCommands");
    expect(section).toContain(
      "as many as the answer needs, checked by OneUptime and again by the agent",
    );
    expect(section).not.toMatch(/at most \d+ for one answer/);

    /*
     * The commands only read; Ask AI's own actions - a runbook among them -
     * are the permission mode's, which the next section describes.
     */
    expect(readRepoFile("Common/Server/Utils/AI/Toolbox/Index.ts")).toContain(
      "    RunRunbookTool,",
    );
    expect(section).toContain(
      "Ask AI's own actions, such as running a runbook, follow the conversation's permission mode, as below.",
    );

    // When it cannot: why, and what would change it.
    expect(access).toContain("this.buildWithoutAccessSection(tools.viewable),");
    expect(section).toContain("it says so, with what to change");

    // Only what the person asking may view.
    expect(access).toContain(
      "KubernetesClusterAiAccessService.getStatusesViewableBy({",
    );
    expect(access).toContain("ResourceAiAccessService.getStatusesViewableBy({");
    expect(section).toContain(
      "It reaches only the resources you may view, and only while AI investigation is on for the resource.",
    );

    expect(section).toContain(
      "[Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents)",
    );
    expect(englishPage(INFRASTRUCTURE_AI_AGENTS).split("\n")[2]).toContain(
      "Ask AI, opened on the resource's page, runs the same read-only commands when you ask it to (see [Ask AI](/docs/ai/ask-ai)).",
    );
  });
});

describe("Code", () => {
  const starts: Array<Array<string>> = tableWithHeader(
    englishSection(CODE_PAGE, "## Where fix tasks start"),
    "Where",
  );

  it("opens Code from Products, a repository's Tasks and Settings, and each turn's Log", () => {
    const items: string = flat(dashboardSource("Utils/NavigationItems.tsx"));
    const repositoryMenu: string = dashboardSource(
      "Pages/Code/Repository/SideMenu.tsx",
    );
    const turn: string = dashboardSource("Components/Code/CodeTaskTurn.tsx");
    const page: string = flat(englishPage(CODE_PAGE));

    expect(items).toContain('title: t("navbar.items.codeTitle", "Code")');
    expect(items).toContain("category: aiCategory,");
    expect(items).not.toContain("navbar.items.aiAgentsTitle");
    expect(repositoryMenu).toContain('title: "Tasks"');
    expect(repositoryMenu).toContain('title: "Settings"');
    expect(turn).toContain('translator.translateText("Log")');

    expect(page).toContain(
      `Every task is listed in its repository under ${bold("Products → Code")}`,
    );
    expect(page).toContain(`each turn's ${bold("Log")} has a line`);
    // Code is one product: no Tasks page under it, and nothing under AI.
    expect(page).not.toContain("Products → Code → Tasks");
    expect(page).not.toContain("**AI** > **Tasks**");
  });

  it("says a task's Log page picks between its turns, once it has more than one", () => {
    const log: string = flat(dashboardSource("Pages/Code/Task/Log.tsx"));
    const turns: string = flat(
      dashboardSource("Components/Code/CodeTaskLogTurns.ts"),
    );

    /*
     * The picker lists the task's turns, and shows only with more than one
     * listed - a long task's turn a link names among them (issue #7130).
     */
    expect(turns).toContain('label: translationKey("Turn"),');
    expect(log).toContain("{listedTurnCount > 1 ? ( <CodeTaskLogTurnPicker");
    expect(
      flat(englishSection(CODE_PAGE, "## A task's conversation")),
    ).toContain(
      `On a task with more than one turn, a picker at the top of the ${bold("Log")} page moves between its turns.`,
    );
  });

  /*
   * Issue #9882: one fix at a time sees a reply working in the task, and is
   * decided again with the task's INSERT, under the project's lock.
   */
  it("says every trigger finds a fix task on its way, a reply in it too, and that two at the same moment start one", () => {
    const rule: string = flat(
      readRepoFile("Common/Server/Utils/AI/CodeFix/CodeFixOnItsWay.ts"),
    );
    const subject: string = flat(
      readRepoFile("Common/Server/Utils/AI/SRE/SubjectCodeFixRun.ts"),
    );
    const runs: string = flat(
      readRepoFile("Common/Server/Services/AIRunService.ts"),
    );

    // A turn on its way that is a fix of the record, or whose task's first turn is: a reply.
    expect(rule).toContain(
      "AND ($" + '{isFixOf("turn")} OR $' + '{isFixOf("task")})',
    );
    // The incident's and alert's triggers and their button ask that rule.
    expect(subject).toContain(
      "return await CodeFixOnItsWay.findTurn(CodeFixOnItsWay.ofSubject(data));",
    );
    // And it is asked again as the task is written, under the project's lock.
    expect(runs).toContain(
      "return CodeFixOnItsWay.getCreateLimit(createBy.data);",
    );
    expect(rule).toContain("limitName: CODE_FIX_ON_ITS_WAY_LIMIT_NAME,");

    expect(flat(englishPage(CODE_PAGE))).toContain(
      "Every trigger first looks for a fix task already queued or running for the same incident or alert, also when what runs is a reply in the task, so an automatic trigger and a click become one task, not two pull requests. The check is made again as the task is written, under a lock, so two triggers at the very same moment start one task.",
    );
  });

  // Issue #6529: a task kept open past what one read of its turns takes.
  it("says a long task's page shows its first turn and its newest, with a line for the turns between, and counts every turn", () => {
    const thread: string = flat(
      readRepoFile("Common/Server/Utils/AI/CodeTask/CodeTaskThread.ts"),
    );
    const presenter: string = flat(
      readRepoFile("Common/Server/Utils/AI/CodeTask/CodeTaskPresenter.ts"),
    );
    const conversation: string = flat(
      dashboardSource("Pages/Code/Task/Conversation.tsx"),
    );
    const notShown: string = flat(
      dashboardSource("Components/Code/CodeTaskTurnsNotShown.tsx"),
    );

    // A conversation reads its first turn and its newest replies, at most MAX_TURNS_PER_TASK in all.
    const declaration: string = "export const MAX_TURNS_PER_TASK: number = ";
    const declaredAt: number = thread.indexOf(declaration);
    expect(declaredAt).toBeGreaterThanOrEqual(0);
    const maxTurns: number = parseInt(
      thread.substring(declaredAt + declaration.length),
      10,
    );
    expect(maxTurns).toBeGreaterThan(1);
    expect(thread).toContain(
      "sort: { createdAt: SortOrder.Descending }, limit: MAX_TURNS_PER_TASK - 1,",
    );

    // Between the first turn and the newest, a line says how many are not shown.
    expect(notShown).toContain(
      'other: "{{count}} earlier turns are not shown",',
    );
    expect(conversation).toContain(
      "const entries: Array<CodeTaskConversationEntry> = getConversationEntries({ turns, turnsNotShown: data.turnsNotShown?.count || 0, earlier, });",
    );
    expect(conversation).toContain("count={entry.count}");

    /*
     * Show earlier turns (#7128): the line reads the turns before the ones
     * shown, MAX_EARLIER_TURNS_PER_READ at a time, and the Log page's
     * picker lists them; Jump to newest (#7129) takes the reader to the
     * newest turn.
     */
    const types: string = flat(readRepoFile("Common/Types/AI/CodeTask.ts"));
    const perRead: string =
      "export const MAX_EARLIER_TURNS_PER_READ: number = ";
    const perReadAt: number = types.indexOf(perRead);
    expect(perReadAt).toBeGreaterThanOrEqual(0);
    const turnsPerRead: number = parseInt(
      types.substring(perReadAt + perRead.length),
      10,
    );
    expect(turnsPerRead).toBeGreaterThan(1);
    expect(notShown).toContain(
      'CODE_TASK_SHOW_EARLIER_TURNS: string = translationKey("Show earlier turns");',
    );
    expect(conversation).toContain(
      "void showEarlierTurns(entry.beforeRunId, line);",
    );
    expect(flat(dashboardSource("Pages/Code/Task/Log.tsx"))).toContain(
      "earlierTurns: task ? getKeptEarlierTurns(taskKey) : [],",
    );
    expect(
      flat(dashboardSource("Components/Code/CodeTaskJumpToNewest.tsx")),
    ).toContain(
      'CODE_TASK_JUMP_TO_NEWEST: string = translationKey("Jump to newest");',
    );
    expect(conversation).toContain("<CodeTaskJumpToNewest");
    expect(
      flat(englishSection(CODE_PAGE, "## A task's conversation")),
    ).toContain(
      `${bold("Show earlier turns")}, under that line, shows the ${turnsPerRead} turns before the ones shown, each time you press it, and the ${bold("Log")} page's picker lists them too. A task opens at its top; while its newest turn is out of view, ${bold("Jump to newest")} above the reply box takes you there.`,
    );

    // The top of the page counts every turn: the ones not shown too.
    expect(presenter).toContain(
      "turnCount: turns.length + read.olderTurnsLeftOut,",
    );
    expect(conversation).toContain(
      "notShownMilliseconds={data.turnsNotShown?.workMilliseconds}",
    );

    expect(
      flat(englishSection(CODE_PAGE, "## A task's conversation")),
    ).toContain(
      `A task with more than ${maxTurns} turns shows its first turn and its newest ${maxTurns - 1}, with a line between them that says how many earlier turns are not shown. The top of the page still counts every turn.`,
    );
  });

  it("asks AI with the words Code's pages draw: the question, the pickers, the examples", () => {
    const home: string = dashboardSource("Pages/Code/Code.tsx");
    const askBox: string = dashboardSource("Components/Code/CodeAskBox.tsx");
    const sideMenu: string = dashboardSource(
      "Components/Code/CodeSideMenu.tsx",
    );
    const copy: string = dashboardSource("Components/Code/CodeTaskCopy.ts");
    const composer: string = dashboardSource(
      "Components/Code/CodeComposer.tsx",
    );
    const connect: string = dashboardSource(
      "Components/Code/GitHubConnect.tsx",
    );
    const ask: string = flat(
      englishSection(CODE_PAGE, "## Ask AI in a repository"),
    );

    // Code opens on the question, over the box where it is asked.
    expect(home).toContain('translator.translateText("What should AI do?")');
    expect(home).toContain("<CodeAskBox");
    expect(askBox).toContain('translator.translateTemplate("Try asking")');
    expect(askBox).toContain(
      'sendLabel={translator.translateTemplate("Start task")}',
    );
    // The repository picked last is the one the box starts on.
    expect(askBox).toContain(
      "getRememberedRepositoryKey(projectId.toString())",
    );
    // Repositories is in Code's side menu; the main branch is badged Default.
    expect(sideMenu).toContain('title: "Repositories"');
    expect(copy).toContain('branchDefaultBadge: translationKey("Default"),');
    expect(composer).toContain('translator.translateText("Add context")');
    // Enter sends; Shift + Enter starts a new line.
    expect(composer).toContain('event.key === "Enter" &&');
    expect(composer).toContain("!event.shiftKey &&");
    expect(connect).toContain('translator.translateText("Connect GitHub")');

    for (const label of [
      "Products → Code",
      "What should AI do?",
      "Connect GitHub",
      "Repositories",
      "Default",
      "Try asking",
      "Add context",
      "Start task",
    ]) {
      expect(ask).toContain(bold(label));
    }

    expect(ask).toContain(`Click ${bold("Start task")}, or press Enter.`);
    expect(ask).toContain("The box starts on the repository you picked last.");
  });

  it("lists every kind of context as Add context offers it, with the limits the server holds", () => {
    const copy: string = dashboardSource("Components/Code/CodeTaskCopy.ts");
    const builder: string = readRepoFile(
      "Common/Server/Utils/AI/CodeTask/CodeTaskContextBuilder.ts",
    );
    const ask: string = englishSection(CODE_PAGE, "## Ask AI in a repository");
    const rows: Array<Array<string>> = tableWithHeader(ask, "Context");
    const labels: Array<string> = [
      "File or folder",
      "Note",
      "Link",
      "Incident",
      "Alert",
      "Exception",
      "Monitor",
      "Trace",
      "Logs",
      "Performance profile",
    ];

    for (const label of labels) {
      expect(copy).toContain(`label: translationKey("${label}"),`);
    }

    // In the menu's order, the incident and the alert in one row.
    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual([
      bold("File or folder"),
      bold("Note"),
      bold("Link"),
      `${bold("Incident")} or ${bold("Alert")}`,
      bold("Exception"),
      bold("Monitor"),
      bold("Trace"),
      bold("Logs"),
      bold("Performance profile"),
    ]);
    // What the Add context dialog says a profile gives AI.
    expect(dashboardSource("Components/Code/CodeContextModal.tsx")).toContain(
      "\"AI reads where the function's time goes in the service's profiles: who calls it, what it calls and its hottest lines.\"",
    );
    expect(rowStartingWith(rows, bold("Performance profile"))[1]).toBe(
      "Where a function's time goes in its service's profiles: who calls it, what it calls and its hottest lines.",
    );

    expect(numberConstant(builder, "LOG_LINES")).toBe(20);
    expect(CODE_TASK_LOG_WINDOWS_IN_HOURS).toEqual([1, 24, 168]);
    expect(rowStartingWith(rows, bold("Logs"))[1]).toBe(
      "The latest 20 log lines that contain your search, from the last hour, day or week.",
    );
    expect(flat(ask)).toContain(
      `A request carries at most ${CODE_TASK_LIMITS.maxContextItems} pieces of context.`,
    );
    // What AI reads of a record is redacted as the AI toolbox redacts.
    expect(builder).toContain(
      "ToolResultSerializer.redactAndOmitEmbeddedData(text).text",
    );
    expect(flat(ask)).toContain(
      "Tokens, keys, passwords, email addresses, phone numbers and Social Security numbers in what OneUptime reads are redacted before AI sees them",
    );
  });

  it("names a task's states as its page draws them, with Stop and Try again", () => {
    const copy: string = dashboardSource("Components/Code/CodeTaskCopy.ts");
    const conversation: string = dashboardSource(
      "Pages/Code/Task/Conversation.tsx",
    );
    const turn: string = dashboardSource("Components/Code/CodeTaskTurn.tsx");
    const states: Array<Array<string>> = tableWithHeader(
      englishSection(CODE_PAGE, "## A task's conversation"),
      "State",
    );

    expect(copy).toContain(
      'export const QUEUED_LABEL: string = translationKey("Queued");',
    );

    for (const state of [
      "Working…",
      "Waiting for you",
      "Done",
      "Failed",
      "Stopped",
    ]) {
      expect(copy).toContain(`label: translationKey("${state}"),`);
    }

    /*
     * A turn queued for an attempt AI makes by itself says Retrying, as its
     * list row and an insight's card do (CodeTaskStateBadge).
     */
    expect(dashboardSource("Components/Code/CodeTaskStatusCopy.ts")).toContain(
      'label: translationKey("Retrying"),',
    );
    expect(dashboardSource("Components/Code/CodeTaskStateBadge.tsx")).toContain(
      "CODE_TASK_STAGE_COPY[CodeTaskStage.Retrying]",
    );

    expect(
      states.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(
      [
        "Queued",
        "Retrying",
        "Working…",
        "Waiting for you",
        "Done",
        "Failed",
        "Stopped",
      ].map(bold),
    );
    expect(rowStartingWith(states, bold("Queued"))[1]).toBe(
      "It waits for a Runner to pick it up.",
    );
    expect(conversation).toContain('translator.translateText("Stop")');
    expect(turn).toContain('translator.translateText("Try again")');
    expect(rowStartingWith(states, bold("Working…"))[1]).toContain(
      `${bold("Stop")} stops it`,
    );
    expect(rowStartingWith(states, bold("Failed"))[1]).toContain(
      `${bold("Try again")} asks the same again.`,
    );

    /*
     * A fix OneUptime started is asked again too (#6509), unless it may
     * already have written: the server's own words say why
     * (CodeTaskFixRetry).
     */
    expect(rowStartingWith(states, bold("Failed"))[1]).toContain(
      "A fix OneUptime started is asked again with what it started from, unless it may already have pushed a branch or opened a pull request: then the turn says so instead.",
    );
    expect(readRepoFile("Common/Types/AI/CodeFixTaskType.ts")).toContain(
      "public static getTaskTypesAskedAgain(): Array<CodeFixTaskType> {",
    );
    expect(readRepoFile("Common/Types/AI/CodeTaskTryAgain.ts")).toContain(
      '"OneUptime AI may already have pushed a branch or opened a pull request for this task, so it does not start it again: that could open a second one. Reply with what you want AI to do instead.";',
    );
  });

  it("continues a task on its pull request's branch, and lets only editors ask, reply, stop and read the diff", () => {
    const handler: string = readRepoFile(
      "Runner/TaskHandlers/CodeRequestTaskHandler.ts",
    );
    const api: string = readRepoFile("Common/Server/API/CodeTaskAPI.ts");
    const access: string = readRepoFile(
      "Common/Server/Utils/AI/CodeTask/CodeTaskAccess.ts",
    );
    const section: string = flat(
      englishSection(CODE_PAGE, "## A task's conversation"),
    );

    expect(handler).toContain(
      "const branchName: string = details.workingBranch || details.newBranchName;",
    );
    expect(section).toContain(
      "Each reply is the next turn of the same task: it works on the same branch and pushes to the same pull request while that is open.",
    );
    expect(access).toContain(
      "await ModelPermission.checkUpdatePermissionByModel<CodeRepository>({",
    );
    expect(api).toContain("canSeeChanges: canAsk,");
    expect(section).toContain(
      "Anyone who can read a repository reads its tasks. Asking AI, replying and stopping a task take permission to edit the repository, and so does seeing a change's diff: everyone else sees which files changed.",
    );
  });

  it("names every button that starts a fix task, as the Dashboard draws it", () => {
    const exceptionTasks: string = dashboardSource(
      "Utils/ExceptionAIAssistance.ts",
    );
    // The investigation's fix in the code is the AI card's Remediation step's.
    const remediationStep: string = dashboardSource(
      "Components/AutoRemediation/RemediationStepCopy.ts",
    );
    // The trace's button is drawn by its finding strip, beside the finding.
    const trace: string = dashboardSource(
      "Components/Traces/TraceDetail/TracePerformanceSuggestionCopy.ts",
    );
    const telemetry: string = dashboardSource(
      "Components/AI/TelemetryImprovementCard.tsx",
    );

    /*
     * An exception's Fix with AI page: its one task, and Start on each of
     * the others folded under Other AI tasks.
     */
    expect(exceptionTasks).toContain(
      'startActionName: translationKey("Fix with AI"),',
    );
    expect(exceptionTasks).toContain(
      'startActionName: translationKey("Start"),',
    );
    for (const title of [
      "Write a regression test",
      "Fix the code",
      "Handle the error better",
    ]) {
      expect(exceptionTasks).toContain(`title: "${title}",`);
    }

    expect(remediationStep).toContain(
      'openPullRequest: translationKey("Open fix pull request"),',
    );
    expect(trace).toContain('"Fix performance with AI"');
    expect(telemetry).toContain('translationKey("Improve Logging")');
    expect(telemetry).toContain('translationKey("Improve Tracing")');
    // The Profiler's function panel, beside the function's finding.
    expect(dashboardSource("Components/Profiles/ProfileCopy.ts")).toContain(
      'export const FIX_WITH_AI: string = translationKey("Fix with AI");',
    );

    expect(
      starts.map((row: Array<string>): string => {
        return row[1] as string;
      }),
    ).toEqual([
      bold("Fix with AI"),
      `${bold("Start")} on ${bold("Write a regression test")}`,
      `${bold("Start")} on ${bold("Fix the code")} or ${bold("Handle the error better")}`,
      ...[
        "Open fix pull request",
        "Fix performance with AI",
        "Improve Logging",
        "Improve Tracing",
        "Fix with AI",
      ].map(bold),
    ]);
  });

  it("offers a function's Fix with AI only on own code that takes a real share, or grew, as the shared rule decides", () => {
    const rule: string = flat(
      readRepoFile("Common/Utils/Suggestions/ProfileFixSuggestion.ts"),
    );

    expect(rule).toContain(
      "export const PROFILE_FIX_MIN_OWN_SHARE_PERCENT: number = 5;",
    );
    expect(rule).toContain(
      "export const PROFILE_FIX_MIN_GROWTH_POINTS: number = 3;",
    );
    expect(flat(englishPage(CODE_PAGE))).toContain(
      `A function's ${bold("Fix with AI")} shows only on the application's own code that takes at least 5% of the profile's time or memory, or whose share grew by 3 points or more since the window it is compared with`,
    );
  });

  it("puts the logging and tracing improvements on a service's Logs and Traces pages", () => {
    expect(dashboardSource("Pages/Service/View/Logs.tsx")).toContain(
      'taskType="ImproveLogging"',
    );
    expect(dashboardSource("Pages/Service/View/Traces.tsx")).toContain(
      'taskType="ImproveTracing"',
    );
    expect(
      rowStartingWith(starts, `A service's ${bold("Logs")} page`),
    ).toBeDefined();
    expect(
      rowStartingWith(starts, `A service's ${bold("Traces")} page`),
    ).toBeDefined();
  });

  it("says the buttons show only where they can start a task, as the Dashboard decides it", () => {
    const section: string = flat(
      englishSection(CODE_PAGE, "## Where fix tasks start"),
    );
    const menu: string = flat(
      dashboardSource("Pages/Exceptions/View/SideMenu.tsx"),
    );
    const assistance: string = flat(
      dashboardSource("Components/Exceptions/ExceptionAIAssistance.tsx"),
    );
    const telemetry: string = flat(
      dashboardSource("Components/AI/TelemetryImprovementCard.tsx"),
    );
    const remediationStep: string = flat(
      dashboardSource("Components/AutoRemediation/RemediationStep.tsx"),
    );
    const traceExplorer: string = flat(
      dashboardSource("Components/Traces/TraceExplorer.tsx"),
    );
    const telemetryRule: string = readRepoFile(
      "Common/Utils/Suggestions/TelemetryImprovementSuggestion.ts",
    );

    // AI off: the exception menu leaves Fix with AI out, and its page says so.
    expect(menu).toContain("const isAiOffered: boolean = useAiOffered();");
    expect(menu).toContain(
      '{isAiOffered ? ( <SideMenuSection title="Resolve">',
    );
    expect(assistance).toContain("if (!isAiOffered) {");
    /*
     * AI off: the investigation's fix in the code - the Remediation step
     * asks nothing about it - and the trace's suggestion too.
     */
    expect(remediationStep).toContain(
      "const isCodeFixRecommended: boolean = Boolean(props.codeFix?.isRecommended) && isAiOnNow !== false;",
    );
    expect(traceExplorer).toContain("if (!isAiOfferedForSelectedProject()) {");
    // Improve Logging / Tracing: AI on and a repository, never a setup link.
    expect(telemetry).toContain("if (!isAiOffered) { return; }");
    expect(telemetryRule).toContain("isBackedByEvidence: false,");
    /*
     * ... and nothing Code's gate says stops the run (CodeFixStartGate: the
     * plan, AI credits, a Runner online): the card is not drawn then
     * either, for the same reason.
     */
    expect(telemetryRule).toContain("isBlocked: input.isBlocked,");
    expect(
      readRepoFile(
        "Common/Server/Utils/AI/SRE/TelemetryImprovementTaskTrigger.ts",
      ),
    ).toContain("CodeFixStartGate.check(");

    expect(section).toContain(
      `These buttons show only where they can start a task. With AI switched off for the project, none of them is shown and an exception's side menu has no ${bold("Fix with AI")}. ${bold("Improve Logging")} and ${bold("Improve Tracing")} show once a repository is connected and nothing stops AI working in it (such as the plan, used-up AI credits or no Runner online), and ${bold("Fix performance with AI")} only on a trace worth fixing (see [Traces Explorer](/docs/telemetry/traces-explorer)).`,
    );
    expect(rowStartingWith(starts, "A trace worth fixing")?.[2]).toBe(
      "Fixes the slow pattern the button names, such as an N+1 query or calls that could run in parallel.",
    );
  });

  /*
   * #11075, #11209: the buttons that start a code task in the person's name
   * outside Code are held to the repositories they may use there - read,
   * and ask OneUptime AI to work in - by one rule on the server
   * (CodeFixPersonRepository), which asks for a pick when several are
   * theirs and none matched, pins the run to the repository decided, and
   * leaves the fixes OneUptime AI opens on its own to their AI rules.
   */
  it("says the buttons that start a task in your name work only in a repository you may use in Code, as the server holds them", () => {
    const section: string = flat(
      englishSection(CODE_PAGE, "## Where fix tasks start"),
    );
    const rule: string = readRepoFile(
      "Common/Server/Utils/AI/CodeFix/CodeFixPersonRepository.ts",
    );
    const routes: string = readRepoFile(
      "Common/Server/API/AIInvestigationAPI.ts",
    );

    // One rule, for each of the four buttons' triggers.
    for (const trigger of [
      "FixPerformanceTaskTrigger",
      "FixFromIncidentTaskTrigger",
      "TelemetryImprovementTaskTrigger",
    ]) {
      expect(
        readRepoFile(`Common/Server/Utils/AI/SRE/${trigger}.ts`),
      ).toContain("CodeFixPersonRepository.decideRepository({");
    }

    // Read it, and ask AI in it; none theirs, a pick to make, the pin.
    expect(rule).toContain("CodeTaskAccess.listReadableRepositoriesByIds({");
    expect(rule).toContain("CodeTaskAccess.keepAskableRepositories<");
    expect(rule).toContain(
      "refusal = new NotAuthorizedException(NO_REPOSITORY_YOU_MAY_USE_MESSAGE);",
    );
    expect(rule).toContain(
      "throw new BadDataException(data.refusals.pickARepository);",
    );
    expect(rule).toContain(
      "data.taskContext.pickedCodeRepositoryId = repositoryId;",
    );
    // And held to it when the run starts, the improvements' included.
    expect(
      readRepoFile("Common/Server/API/AIAgentDataAPI.ts").split(
        "allowance: getRunRepositoryAllowance(run.taskContext),",
      ).length - 1,
    ).toBeGreaterThanOrEqual(3);

    // The three create routes take the pick the page asks for.
    for (const route of [
      '"/ai-investigation/create-performance-fix-task"',
      '"/ai-investigation/create-fix-task"',
      '"/ai-investigation/create-telemetry-improvement-task"',
    ]) {
      const handler: string = routes.slice(routes.indexOf(route));
      expect(handler.slice(0, handler.indexOf("router.post(", 1))).toContain(
        "readPickedRepositoryId(",
      );
    }

    // Each page asks which repository holds the code, in one question.
    for (const page of [
      "Components/Traces/TraceDetail/TracePerformanceSuggestion.tsx",
      "Components/AutoRemediation/RemediationCodeFix.tsx",
      "Components/AI/TelemetryImprovementCard.tsx",
    ]) {
      const source: string = dashboardSource(page);
      expect(source).toContain("TELEMETRY_AI_FIX_COPY.pickRepository");
      expect(source).toContain("isAskableOnly={true}");
    }

    expect(section).toContain(
      `${bold("Open fix pull request")}, ${bold("Fix performance with AI")}, ${bold("Improve Logging")} and ${bold("Improve Tracing")} start a task in your name, so each works only in a repository you may use in Code: one you can read and may ask OneUptime AI to work in, which takes permission to edit it. If you may use none of the connected repositories, you are not offered them. With several of yours connected and none matched to the incident's or alert's monitor, the trace's service or code, or the service, the button first asks which repository holds the code, and offers only yours. The task stays in that repository, even if the repositories change before it starts. The fix pull requests OneUptime AI opens on its own (see below) work in the repositories their AI rules allow instead.`,
    );
    expect(
      flat(
        englishSection(
          CODE_PAGE,
          "## Automatic code fixes from investigations",
        ),
      ),
    ).toContain(
      `A fix that opens on its own works in the repositories the matching rules name, or any connected one when they name none. ${bold("Open fix pull request")} works only in a repository the person who presses it may use in Code, and asks which one first when several are theirs and none is named like the monitor (see [Where fix tasks start](#where-fix-tasks-start)).`,
    );
    expect(flat(englishPage(AI_SRE))).toContain(
      `${bold("Open fix pull request")} works only in a repository you may use in Code: one you can read and may ask OneUptime AI to work in, which takes permission to edit it. With several of yours connected and none named like the incident's or alert's monitor, the step first asks which repository holds the code, and offers only yours. If you may use none of the connected repositories, the step does not offer it. See [Where fix tasks start](/docs/ai/ai-agent#where-fix-tasks-start).`,
    );
  });

  it("opens an exception's Fix with AI page from its side menu, under Resolve", () => {
    const menu: string = flat(
      dashboardSource("Pages/Exceptions/View/SideMenu.tsx"),
    );

    expect(menu).toContain('<SideMenuSection title="Resolve">');
    expect(menu.indexOf('title: "Fix with AI"')).toBeGreaterThan(
      menu.indexOf('<SideMenuSection title="Resolve">'),
    );
    expect(
      flat(englishSection(CODE_PAGE, "## Where fix tasks start")),
    ).toContain(
      `open the exception under ${bold("Products → Observability → Exceptions")} and choose ${bold("Fix with AI")} in its side menu`,
    );
  });

  /*
   * Issue #6440: a run has no count of its own, only its time limit and the
   * project's limits per run; a Runner from before still winds down on the
   * numbers the server tells it.
   */
  it("states the run's limits as the server enforces them, and an older Runner's", () => {
    const completion: string = readRepoFile(
      "Common/Server/Utils/AI/CodeFix/CodeFixAgentCompletion.ts",
    );
    const run: string = flat(
      englishSection(CODE_PAGE, "## How a fix run works"),
    );
    const calls: number = numberConstant(
      completion,
      "LEGACY_MAX_COMPLETION_CALLS",
    );
    const tokens: number = numberConstant(
      completion,
      "LEGACY_MAX_OUTPUT_TOKENS",
    );

    expect(completion).not.toMatch(
      /MAX_COMPLETION_CALLS_PER_RUN|MAX_OUTPUT_TOKENS_PER_RUN|MAX_TELEMETRY_TOOL_CALLS_PER_RUN/,
    );
    expect(run).toContain(
      `A run makes as many LLM calls and production telemetry queries as its work needs, within its time limit: ${DEFAULT_AI_RUN_TIME_LIMIT_IN_MINUTES} minutes unless the project sets its own.`,
    );
    expect(run).toContain(
      `The project can hold every run to less in ${bold("Limits per run")}, under ${bold("More settings")} on ${bold("Project Settings → AI → AI Features")}; a run that reaches a limit finishes with a summary of the work so far.`,
    );
    expect(run).toContain(
      `A Runner from before this release still stops a run at ${calls} LLM calls and ${tokens.toLocaleString("en-US")} output tokens: upgrade it to lift them.`,
    );
    expect(run).not.toMatch(/budget|at most \*\*\d/i);

    // A production query is one tool call of the run.
    expect(
      flat(englishSection(CODE_PAGE, "## Production telemetry in a fix")),
    ).toContain(
      `${bold("Bounded.")} By the run's time limit, and by ${bold("Tool Calls per Run")} when the project sets it: each query is one tool call.`,
    );
    expect(flat(englishPage(CODE_PAGE))).not.toMatch(/budget/i);
  });

  it("names an exception fix's branch as the Runner names it", () => {
    const handler: string = readRepoFile(
      "Runner/TaskHandlers/FixExceptionTaskHandler.ts",
    );
    const prefix: string = stringConstant(handler, "branchPrefix");

    expect(flat(englishSection(CODE_PAGE, "## How a fix run works"))).toContain(
      `A fix of an exception is named \`${prefix}\` followed by the first characters of the run's id.`,
    );
  });

  it("verifies a change with up to 15 minutes a command, CI=true and two repairs", () => {
    const verification: string = readRepoFile(
      "Runner/Utils/BuildVerification.ts",
    );
    const section: string = flat(
      englishSection(CODE_PAGE, "## Verification before the pull request"),
    );
    const minutes: number =
      numberConstant(verification, "VERIFICATION_COMMAND_TIMEOUT_MS") / 60000;
    const repairs: number = numberConstant(verification, "MAX_REPAIR_ATTEMPTS");

    // CI=true, in the environment every code-fix command gets.
    expect(verification).toContain("env: getCodeFixCommandEnvironment(),");
    expect(readRepoFile("Runner/Utils/RunnerOwnEnvironment.ts")).toContain(
      'environment["CI"] = "true";',
    );
    expect(section).toContain(
      `Each one gets up to ${minutes} minutes and runs with \`CI=true\``,
    );
    expect(section).toContain(
      `It makes at most ${bold(String(repairs))} repair attempts.`,
    );
  });

  it("says the code agent reads the repository's AGENTS.md, else its CLAUDE.md, and where it looks without either, as the Runner's prompt does", () => {
    const instructions: string = flat(
      readRepoFile("Runner/Utils/RepositoryInstructions.ts"),
    );
    const section: string = flat(
      englishSection(CODE_PAGE, "## Verification before the pull request"),
    );

    expect(instructions).toContain(
      'export const REPOSITORY_INSTRUCTION_FILES: ReadonlyArray<string> = [ "AGENTS.md", "CLAUDE.md", ];',
    );
    expect(section).toContain(
      "Before the code agent changes anything, it reads the repository's `AGENTS.md` (or its `CLAUDE.md`, when it has no `AGENTS.md`) from the branch the task starts from, and works the way it says.",
    );

    // Where the prompt sends the agent when the repository has neither.
    for (const place of [
      "CONTRIBUTING.md",
      "the README",
      "the package scripts (package.json)",
      "a Makefile",
      "the CI workflows under .github/workflows",
    ]) {
      expect(instructions).toContain(place);
    }

    expect(section).toContain(
      "With neither, it learns how from the repository's `CONTRIBUTING.md`, README, package scripts, `Makefile` or CI workflows. There is nothing to set up in OneUptime.",
    );
  });

  it("has a Runner of the project's own build and test the change, 2 minutes a command or up to 10 when asked - or the project's Time Limit per Command - without its credentials, and Global Runner run no command", () => {
    const agent: string = readRepoFile("Runner/CodeAgents/InHouseCodeAgent.ts");
    const limits: string = readRepoFile("Runner/Utils/AgentCommandLimits.ts");
    const checks: Array<Array<string>> = tableWithHeader(
      englishSection(CODE_PAGE, "## Verification before the pull request"),
      "Where AI works",
    );
    const minutes: number =
      numberConstant(limits, "DEFAULT_AGENT_COMMAND_TIMEOUT_SECONDS") / 60;
    // Ten minutes unless the project set its own (issue #6532).
    const mostMinutes: number = DEFAULT_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES;
    const commandField: ProjectAiRunLimitField =
      PROJECT_AI_RUN_LIMIT_FIELDS.find(
        (field: ProjectAiRunLimitField): boolean => {
          return field.column === PROJECT_AI_RUN_COMMAND_TIME_LIMIT_COLUMN;
        },
      )!;

    // The Runner's most is the setting's default, and its ceiling the setting's.
    expect(flat(limits)).toContain(
      "export const MAX_AGENT_COMMAND_TIMEOUT_SECONDS: number = DEFAULT_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES * 60;",
    );
    expect(flat(limits)).toContain(
      "export const CEILING_AGENT_COMMAND_TIMEOUT_SECONDS: number = MAX_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES * 60;",
    );
    // The agent holds each command to the project's setting, as the server sends it.
    expect(flat(agent)).toContain(
      "commandTimeLimitInMinutes: this.runLimits?.commandTimeLimitInMinutes,",
    );

    // The agent's commands take their time from the limits, and may ask for more.
    expect(agent).toContain("getAgentCommandTimeoutMs(");
    expect(agent).toContain("[AGENT_COMMAND_TIMEOUT_ARGUMENT]");

    // Told to check its change only where it can run commands at all.
    expect(flat(agent)).toContain(
      "canRunCommands: runsProjectAuthoredCommands(),",
    );

    /*
     * A command the model composed runs without the Runner's own settings -
     * its key and id among them - nor the pipeline's git credentials.
     */
    const environment: string = flat(
      readRepoFile("Runner/Utils/RunnerOwnEnvironment.ts"),
    );

    expect(flat(agent)).toContain("return getCodeFixCommandEnvironment();");
    expect(environment).toContain(
      'export const RUNNER_OWN_ENVIRONMENT_PREFIX: string = "ONEUPTIME_RUNNER_";',
    );
    expect(environment).toContain(
      'export const CODE_FIX_PIPELINE_ENVIRONMENT_NAMES: ReadonlyArray<string> = [ "GIT_ASKPASS", "ONEUPTIME_GIT_ACCESS_TOKEN", ];',
    );

    expect(rowStartingWith(checks, "One of your Runners")[1]).toContain(
      `Each command it runs gets ${minutes} minutes, or up to ${mostMinutes} for a slow install, build or test suite, without the Runner's own credentials in its environment.`,
    );
    expect(rowStartingWith(checks, "One of your Runners")[1]).toContain(
      `${bold(commandField.title)}, in the project's ${bold(ProjectAiRunLimitsCopy.cardTitle)}, lets a command run up to ${MAX_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES} minutes, never past the run's time limit.`,
    );
    expect(rowStartingWith(checks, bold("Global Runner"))[1]).toBe(
      "Runs no command: it writes the change and opens the pull request, and your repository's own CI checks it.",
    );
  });

  it("names the commands an operator set as the repository's settings draw them: read-only under More settings, with Remove Commands", () => {
    const copy: string = flat(
      dashboardSource("Components/Code/CodeRepositorySettingsCopy.ts"),
    );
    const card: string = flat(
      dashboardSource("Components/Code/CodeRepositoryCommandsCard.tsx"),
    );
    const section: string = flat(
      englishSection(CODE_PAGE, "### Commands set on a repository"),
    );

    expect(copy).toContain(
      'commandsCardTitle: translationKey("Build and Test Commands"),',
    );
    expect(copy).toContain(
      'removeCommandsButton: translationKey("Remove Commands"),',
    );

    // The card shows them; nothing on the page asks for them any more.
    for (const title of ["Setup Command", "Build Command", "Test Command"]) {
      expect(card).toContain(`title: "${title}" }`);
    }

    expect(dashboardSource("Pages/Code/Repository/Settings.tsx")).not.toMatch(
      /setupCommand: true,\s*\},\s*title:/,
    );
    expect(section).toContain(
      `They show read-only on the ${bold("Build and Test Commands")} card, under ${bold("More settings")} on the repository's ${bold("Settings")} page, and ${bold("Remove Commands")} removes all three.`,
    );
  });

  it("tries a run that stops reporting after 12 minutes again only when it pushed nothing, and fails a task no Runner takes after 30", () => {
    const stuck: string = readRepoFile(
      "App/FeatureSet/Workers/Jobs/AIChat/TimeoutStuckRuns.ts",
    );
    const queue: string = readRepoFile(
      "Common/Server/Utils/AI/CodeFix/CodeFixRunQueue.ts",
    );
    const fails: string = flat(
      englishSection(CODE_PAGE, "## When a fix fails"),
    );

    expect(numberConstant(stuck, "RUN_HEARTBEAT_TIMEOUT_MINUTES")).toBe(12);
    expect(stuck).toContain("CodeFixRunQueue.markStaleRunAsError");
    expect(numberConstant(queue, "ORPHANED_QUEUED_TIMEOUT_MINUTES")).toBe(30);
    // The sweeper asks CodeFixAutoRetry first, as a Runner that went away.
    expect(queue).toContain("CodeFixAutoRetry.tryAgainLater({");
    expect(queue).toContain("kind: TransientAIFailureKind.RunnerWentAway,");
    expect(fails).toContain(
      "A run whose heartbeat has been silent for more than 12 minutes is tried again by itself in the same way when it has pushed nothing, its task has no pull request, and it has attempts left. Otherwise it fails with an error, because the Runner may already have pushed part of a fix branch",
    );
    expect(fails).toContain(
      "A task that waits more than 30 minutes while the Runner that should take it is not connected - the one its repository picks, the project's default Runner for a repository that picks none, or a global Runner - fails, with a message that says which",
    );
    // The sweeper says which: the repository's Runner, or a global one.
    expect(queue).toContain("describeRepositoryRunnerStatus(");
  });

  it("keeps a run's heartbeat going while a command of the code agent runs, well inside the 12 minutes", () => {
    const stuck: string = readRepoFile(
      "App/FeatureSet/Workers/Jobs/AIChat/TimeoutStuckRuns.ts",
    );
    const limits: string = readRepoFile("Runner/Utils/AgentCommandLimits.ts");
    const agent: string = flat(
      readRepoFile("Runner/CodeAgents/InHouseCodeAgent.ts"),
    );

    // A beat at least every interval, and a long command never outlives it.
    expect(
      numberConstant(limits, "AGENT_COMMAND_KEEP_ALIVE_INTERVAL_MS"),
    ).toBeLessThan(
      numberConstant(stuck, "RUN_HEARTBEAT_TIMEOUT_MINUTES") * 60 * 1000,
    );
    expect(agent).toContain("startAgentCommandKeepAlive({");
    expect(agent).toContain(
      "await this.backendAPI.updateTaskStatus( this.config.taskId, AIAgentTaskStatus.InProgress, );",
    );
    expect(flat(englishSection(CODE_PAGE, "## When a fix fails"))).toContain(
      "A command the code agent runs keeps the heartbeat going while it runs, so a long build or test suite is not taken for a stopped Runner.",
    );
  });

  it("tries a failure that may pass again by itself, as many times and after the waits Types/AI/CodeTaskRetry sets, and says so on the task", () => {
    const fails: string = flat(
      englishSection(CODE_PAGE, "## When a fix fails"),
    );
    const conversation: string = flat(
      englishSection(CODE_PAGE, "## A task's conversation"),
    );
    const ask: string = flat(
      englishSection(CODE_PAGE, "## Ask AI in a repository"),
    );
    const retry: string = readRepoFile(
      "Common/Server/Utils/AI/CodeFix/CodeFixAutoRetry.ts",
    );

    // One wait before each attempt after the first.
    expect(CODE_TASK_RETRY_DELAYS_IN_MINUTES).toHaveLength(
      CODE_TASK_MAX_ATTEMPTS - 1,
    );
    expect(fails).toContain(
      `is tried again by itself, up to ${CODE_TASK_MAX_ATTEMPTS} attempts in all, the second after ${CODE_TASK_RETRY_DELAYS_IN_MINUTES[0]} minute and the third after ${CODE_TASK_RETRY_DELAYS_IN_MINUTES[1]}, unless the run may already have pushed a branch or opened a pull request.`,
    );
    // Never a second push or pull request: what it may have written stops it.
    expect(retry).toContain("CodeFixAutoRetry.mayHaveWritten({");
    // What may pass, and what would happen again, is the shared classifier's.
    expect(retry).toContain("TransientAIFailure.classify(data.failure)");

    // A Retrying turn says which attempt comes next, and may start now.
    expect(conversation).toContain(
      `${bold("Retrying")} | A turn AI tries again by itself says which attempt comes next and when; ${bold("Retry now")} starts it at once.`,
    );
    expect(dashboardSource("Components/Code/CodeTaskStatusCopy.ts")).toContain(
      'CODE_TASK_RETRY_NOW: string = translationKey("Retry now")',
    );
    expect(conversation).toContain(
      "and after how many attempts when AI tried it again by itself.",
    );

    /*
     * The list's filters, its search and Retry selected - on Code's own
     * page too, across repositories (#6508): a row offers it where the
     * server says the reader may try its task again (CodeTaskTryAgain).
     */
    expect(ask).toContain(
      "filter them by how they stand, each filter with its count, or search them by title or number.",
    );
    expect(ask).toContain(
      `On both pages you can tick the tasks that failed or were stopped, in the repositories where you may ask AI, and try them all again with ${bold("Retry selected")}; a task that cannot be tried again says why.`,
    );
    expect(flat(dashboardSource("Components/Code/CodeTaskList.tsx"))).toContain(
      "task.canTryAgain === true &&",
    );
    expect(flat(readRepoFile("Common/Server/API/CodeTaskAPI.ts"))).toContain(
      "await CodeTaskTryAgain.markWhoMayTryAgain({",
    );
    // The shared Button translates its title (302656298df).
    expect(dashboardSource("Components/Code/CodeTaskList.tsx")).toMatch(
      /<Button\s+title="Retry selected"/,
    );
    expect(dashboardSource("Pages/Code/Repository/Tasks.tsx")).toContain(
      "canRetry={repository.canAsk && !repository.blocker}",
    );
    // The task's header: its files and lines, and how long AI worked on it.
    expect(conversation).toContain(
      "how many files and lines it changed, how long AI has worked on it,",
    );
  });

  it("never hands a request from Code to a Runner older than Code", () => {
    const claim: string = flat(
      readRepoFile("Common/Server/Services/AIRunService.ts"),
    );

    // A Runner that does not say what it supports is one older than Code.
    expect(claim).toContain(
      "data.supportedTaskTypes || CodeFixTaskTypeHelper.getTaskTypesForRunnersThatDoNotSay();",
    );
    expect(
      CodeFixTaskTypeHelper.getTaskTypesForRunnersThatDoNotSay(),
    ).not.toContain(CodeFixTaskType.CodeRequest);
    expect(flat(englishSection(CODE_PAGE, "## When a fix fails"))).toContain(
      "A Runner older than Code is never handed a request from Code: update a Runner you run yourself along with the server.",
    );
  });

  it("prints the Runner's setup command as the Runner's page builds it", () => {
    const image: string = dashboardSource("Components/Runner/RunnerImage.ts");
    const install: string = dashboardSource(
      "Components/Runner/InstallInstructions.tsx",
    );
    const container: string = stringConstant(image, "RUNNER_CONTAINER_NAME");
    /*
     * The image of the release the OneUptime that serves the docs runs, as
     * the page's command names the release it runs (#13062).
     */
    const command: string = `docker run --name ${container} --restart unless-stopped \\
  -e ONEUPTIME_RUNNER_ID=<runner-id> \\
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \\
  -e ONEUPTIME_URL=<your-oneuptime-url> \\
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}`;

    expect(install).toContain(
      "const dockerCommand: string = `docker run --name ${RUNNER_CONTAINER_NAME} --restart unless-stopped \\\\",
    );
    expect(install).toContain("  -d ${getRunnerImage(AppVersion)}`;");
    expect(englishPage(CODE_PAGE)).toContain(command);
    expect(install).toContain(
      "only a Project Owner, Project Admin or Runbook Admin can read it",
    );
    expect(flat(englishPage(CODE_PAGE))).toContain(
      "The command embeds the Runner's secret key, which only a Project Owner, Project Admin or Runbook Admin can read.",
    );
    // The key is not shown once and lost: those roles can read it again.
    expect(englishPage(CODE_PAGE)).not.toContain("The key is shown once");
  });

  it("says a repository picks its Runner on its Settings page, and that the bundled global Runner runs by default", () => {
    const runner: string = flat(
      readRepoFile("Common/Models/DatabaseModels/Runner.ts"),
    );
    const repository: string = flat(
      readRepoFile("Common/Models/DatabaseModels/CodeRepository.ts"),
    );
    const settings: string = flat(
      dashboardSource("Pages/Code/Repository/Settings.tsx"),
    );
    const field: string = flat(
      dashboardSource("Components/Code/CodeRepositoryRunner.tsx"),
    );
    const values: string = fs.readFileSync(
      path.join(PACKAGES_DIR, "..", "HelmChart/Public/oneuptime/values.yaml"),
      "utf8",
    );
    const compose: string = fs.readFileSync(
      path.join(PACKAGES_DIR, "..", "docker-compose.yml"),
      "utf8",
    );
    const page: string = flat(englishPage(CODE_PAGE));

    // A Runner has no switch for code fixes: a repository picks its Runner.
    expect(runner).not.toContain("canRunCodeFixTasks");
    expect(repository).toContain("public runnerId?: ObjectID = undefined;");
    // The Runner card, with its own Edit: no dialog of steps any more.
    expect(settings).toContain(
      'name="Repository > Runner" cardProps={{ title: CODE_REPOSITORY_SETTINGS_COPY.runnerCardTitle,',
    );
    // Folded under More settings, as the page says.
    expect(isUnderMoreSettings(settings, 'name="Repository > Runner"')).toBe(
      true,
    );
    expect(settings).toContain('editButtonText="Edit"');
    expect(settings).not.toContain('editButtonText="Edit Settings"');
    expect(
      flat(dashboardSource("Components/Code/CodeRepositorySettingsCopy.ts")),
    ).toContain('runnerCardTitle: translationKey("Runner"),');
    expect(field).toContain('fieldTitle: translationKey("Runner"),');
    expect(page).toContain(
      `On the repository's ${bold("Settings")} page in Code, open ${bold("More settings")}, click ${bold("Edit")} on the ${bold("Runner")} card and pick the Runner.`,
    );
    expect(page).toContain(
      `Each repository picks the Runner AI works in it on: on its ${bold("Settings")} page in Code, open ${bold("More settings")}, click ${bold("Edit")} on the ${bold("Runner")} card and pick one.`,
    );

    // The bundled global Runner, on by default, does the code fixes.
    expect(values).toContain("\nglobalRunner:\n  enabled: true");
    expect(compose).toContain("  global-runner:\n");
    expect(compose).not.toContain("  runner:\n");
    expect(page).toContain(
      "the bundled global Runner (`global-runner` in Docker Compose, `globalRunner` in the Helm chart, on by default) runs AI code fixes in every repository that works on a global Runner",
    );
  });

  it("says a repository that picks no Runner follows the project's default Runner, else works on Global Runner, which does not build or test, as the picker offers it", () => {
    const picker: string = flat(
      dashboardSource("Components/Runner/RunnerPickerModel.ts"),
    );
    const section: string = flat(
      englishSection(CODE_PAGE, "### Pick the repository's Runner"),
    );
    const defaultRunnerId: string = "6c4a9f3e-2b1d-4e8a-9f7c-1d2e3f4a5b6c";
    const pickedRunnerId: string = "0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e";

    // The rule every reader of a repository's Runner goes by.
    expect(
      decideCodeRepositoryRunner({
        repositoryRunnerId: null,
        projectDefaultRunnerId: defaultRunnerId,
        projectUsesGlobalRunners: true,
      }),
    ).toEqual({
      kind: CodeRepositoryRunnerChoiceKind.ProjectDefault,
      runnerId: defaultRunnerId,
    });
    // Picking Global Runner keeps a repository on it beside a default.
    expect(
      decideCodeRepositoryRunner({
        repositoryRunnerId: null,
        picksGlobalRunner: true,
        projectDefaultRunnerId: defaultRunnerId,
        projectUsesGlobalRunners: true,
      }),
    ).toEqual({ kind: CodeRepositoryRunnerChoiceKind.Global });
    // With no default, a repository that picks none is on Global Runner.
    expect(
      decideCodeRepositoryRunner({
        repositoryRunnerId: null,
        projectUsesGlobalRunners: true,
      }),
    ).toEqual({ kind: CodeRepositoryRunnerChoiceKind.Global });
    // A pick always wins.
    expect(
      decideCodeRepositoryRunner({
        repositoryRunnerId: pickedRunnerId,
        projectDefaultRunnerId: defaultRunnerId,
        projectUsesGlobalRunners: true,
      }),
    ).toEqual({
      kind: CodeRepositoryRunnerChoiceKind.Custom,
      runnerId: pickedRunnerId,
    });

    expect(picker).toContain(
      'GLOBAL_RUNNER_CHOICE_LABEL: string = translationKey("Global Runner");',
    );
    expect(picker).toContain(
      'PROJECT_DEFAULT_TAG: string = translationKey("Project default");',
    );
    expect(picker).toContain(
      `"Run by OneUptime for every project. It does not build or test AI's change before the pull request opens."`,
    );
    expect(section).toContain(
      `A repository that picks none works on the project's [default Runner](/docs/runbooks/agents#the-projects-default-runner), the first choice, marked ${bold("Project default")}, and moves with it when another Runner becomes the default. In a project with no default Runner, it works on ${bold("Global Runner")}, which OneUptime runs for every project. To keep a repository on ${bold("Global Runner")} while the project has a default Runner, pick it.`,
    );
    expect(section).toContain(
      "Only the Runner a repository works on is handed its tasks and a token for it.",
    );
    expect(section).toContain(
      "every repository needs one of the project's own Runners: the one it picks, or the project's default Runner.",
    );
    // An un-sandboxed global Runner never runs a repository's commands; only a verified container/microVM sandbox enables them.
    expect(
      flat(readRepoFile("Runner/Config.ts")).includes(
        "export function runsProjectAuthoredCommands(): boolean { return !GlobalRunnerMode.isActive() || isVerifiedCodeFixSandboxActive(); }",
      ),
    ).toBe(true);
    expect(
      rowStartingWith(
        tableWithHeader(
          englishSection(CODE_PAGE, "### Pick the repository's Runner"),
          "Runner",
        ),
        bold("Global Runner"),
      )[1],
    ).toContain("without building or testing it");
  });

  it("copies no Runner into a repository the GitHub App imports: it follows the project's default Runner like any other", () => {
    const service: string = flat(
      readRepoFile("Common/Server/Services/CodeRepositoryService.ts"),
    );

    // The import writes the switches' defaults, and no Runner.
    expect(service).not.toContain("findProjectDefaultRunnerId(");
    expect(service).toContain(
      "public static getNewRepositoryDefaults(): NewRepositoryDefaults { return { isGitHubCommandsEnabled: true, isProductionReviewEnabled: true, }; }",
    );
    expect(flat(englishPage(CODE_PAGE))).not.toContain(
      "A repository the GitHub App imports starts on",
    );
  });

  it("finds the repository the way the resolver does: the stack trace, then the name, then the only one", () => {
    const resolver: string = readRepoFile(
      "Common/Server/Utils/CodeRepository/StackTraceRepoResolver.ts",
    );
    const before: string = flat(
      englishSection(CODE_PAGE, "## Before you begin"),
    );

    expect(resolver).toContain(
      'method: "stack-trace" | "name-match" | "only-repository";',
    );
    expect(before).toContain(
      "OneUptime finds the repository by matching the file paths of the exception's stack trace against your connected repositories. When nothing matches, it falls back to a repository named like the service, and then to the project's only repository when there is just one.",
    );
  });

  it("needs the Growth plan to connect GitHub on OneUptime Cloud", () => {
    const repository: string = flat(
      readRepoFile("Common/Models/DatabaseModels/CodeRepository.ts"),
    );
    const prerequisites: Array<Array<string>> = tableWithHeader(
      englishSection(CODE_PAGE, "## Before you begin"),
      "What",
    );

    expect(repository).toContain(
      "@TableBillingAccessControl({ create: PlanType.Growth,",
    );
    expect(
      rowStartingWith(
        prerequisites,
        "A repository connected through the GitHub App",
      )[1],
    ).toContain("Needs the Growth plan.");
  });

  it("sends an account that already has the app to Connect an existing installation", () => {
    const prerequisites: Array<Array<string>> = tableWithHeader(
      englishSection(CODE_PAGE, "## Before you begin"),
      "What",
    );

    expect(dashboardSource("Components/Code/GitHubConnect.tsx")).toContain(
      '"Connect an existing installation"',
    );
    expect(
      rowStartingWith(
        prerequisites,
        "A repository connected through the GitHub App",
      )[1],
    ).toContain(
      `If the app is already installed on the GitHub account, click ${bold("Connect an existing installation")} instead: installing it again does not connect it.`,
    );
  });

  it("keeps the first 300 characters of each step's output in the run's log", () => {
    const agent: string = readRepoFile("Runner/CodeAgents/InHouseCodeAgent.ts");

    expect(agent).toContain("toolResult.substring(0, 300)");
    expect(flat(englishSection(CODE_PAGE, "## Privacy"))).toContain(
      "The task's log keeps the first 300 characters of each step's output",
    );
  });

  it("names the Base URL of the Ollama example as an address the server can reach", () => {
    expect(englishPage(CODE_PAGE)).toContain(
      "GLOBAL_LLM_PROVIDER_BASE_URL=http://ollama:11434",
    );
  });
});

describe("GitHub App", () => {
  const parser: string = readRepoFile(
    "Common/Server/Utils/CodeRepository/GitHub/GitHubCommandParser.ts",
  );

  // The phrases the parser reads as a command, by the command's first one.
  function phrases(first: string): Array<string> {
    const group: RegExpMatchArray | null = flat(parser).match(
      new RegExp(`phrases: \\[([^\\]]*"${escapeRegExp(first)}"[^\\]]*)\\]`),
    );

    if (!group) {
      throw new Error(`No phrase group holds "${first}"`);
    }

    return Array.from((group[1] as string).matchAll(/"([^"]+)"/g)).map(
      (match: RegExpMatchArray): string => {
        return match[1] as string;
      },
    );
  }

  /*
   * Every row of a commands table: its command, and the phrases its "Also
   * understood" cell lists.
   */
  function commandRows(heading: string): Array<[string, Array<string>]> {
    return tableWithHeader(englishSection(GITHUB_APP, heading), "Command").map(
      (row: Array<string>): [string, Array<string>] => {
        return [
          codeIn(row[0] as string)[0] as string,
          codeIn(row[2] as string),
        ];
      },
    );
  }

  it("lists only phrases the parser reads as each command", () => {
    const rows: Array<[string, Array<string>]> = [
      ...commandRows("### On a pull request"),
      ...commandRows("### On an issue"),
      ...commandRows("### Anywhere"),
    ];

    for (const [command, understood] of rows) {
      if (understood.length === 0) {
        continue;
      }

      const verb: string = command.split(" ")[1] as string;
      const group: Array<string> = phrases(
        verb === "revise"
          ? "revise this"
          : verb === "implement"
            ? "implement this"
            : verb === "production"
              ? "production review"
              : verb,
      );

      for (const phrase of understood) {
        expect({ command, phrase, read: group.includes(phrase) }).toEqual({
          command,
          phrase,
          read: true,
        });
      }
    }
  });

  it("says help, status and cancel start no agent run", () => {
    const types: string = readRepoFile(
      "Common/Types/CodeRepository/GitHubCommand.ts",
    );

    expect(flat(types)).toContain(
      "commandType === GitHubCommandType.Help || commandType === GitHubCommandType.Status || commandType === GitHubCommandType.Cancel",
    );
    expect(englishPage(GITHUB_APP)).toContain(
      "`help`, `status` and `cancel` never start an agent run, so they cost nothing.",
    );
  });

  /*
   * An edit to a comment that already addressed the app was answered when
   * the comment was written: only an edit that adds the mention asks again.
   */
  it("says editing a comment that already mentions the app does not run it again", () => {
    const handler: string = readRepoFile(
      "Common/Server/Utils/CodeRepository/GitHub/GitHubWebhookHandler.ts",
    );

    expect(handler).toContain(
      'return NOT_HANDLED("mention-already-there-before-edit");',
    );
    expect(englishPage(GITHUB_APP)).toContain(
      "Editing a comment that already mentions the app does not run it again: to change your request, write a new comment. An edit that adds the mention is a new request.",
    );
  });

  it("sends an account that already has the app to Connect an existing installation", () => {
    expect(dashboardSource("Components/Code/GitHubConnect.tsx")).toContain(
      '"Connect an existing installation"',
    );
    expect(englishPage(GITHUB_APP)).toContain(
      `click ${bold("Connect an existing installation")} there instead of installing it again.`,
    );
  });

  it("names the repository's settings as its Settings page draws them, with the trigger label's default", () => {
    const settings: string = flat(
      dashboardSource("Pages/Code/Repository/Settings.tsx"),
    );
    const copy: string = flat(
      dashboardSource("Components/Code/CodeRepositorySettingsCopy.ts"),
    );
    const page: string = flat(englishPage(GITHUB_APP));

    expect(copy).toContain(
      'gitHubCommandsSwitchTitle: translationKey("Respond to GitHub Commands"),',
    );
    expect(copy).toContain(
      'triggerLabelCardTitle: translationKey("GitHub Trigger Label"),',
    );
    // The limit's number, under its GitHub words (FixPullRequestLimit).
    expect(
      flat(dashboardSource("Components/CodeRepository/FixPullRequestLimit.ts")),
    ).toContain(
      'MAX_OPEN_FIX_PULL_REQUESTS_TITLE: string = translationKey( "Max Open Fix Pull Requests", );',
    );
    expect(settings).toContain("title: limitCopy.maxFieldTitle,");

    for (const title of [
      "Respond to GitHub Commands",
      "GitHub Trigger Label",
      "Max Open Fix Pull Requests",
    ]) {
      expect(page).toContain(bold(title));
    }

    // The switch is on until someone turns it off, and saves on its own.
    expect(
      flat(readRepoFile("Common/Models/DatabaseModels/CodeRepository.ts")),
    ).toContain(
      'type: TableColumnType.Boolean, isDefaultValueColumn: true, defaultValue: true, title: "Respond to GitHub Commands",',
    );
    expect(settings).toContain('column="isGitHubCommandsEnabled"');
    expect(
      isUnderMoreSettings(settings, 'column="isGitHubCommandsEnabled"'),
    ).toBe(true);
    expect(page).toContain(
      `Each repository has a switch: ${bold("Respond to GitHub Commands")}, under ${bold("More settings")} on the repository's ${bold("Settings")} page. It is on for every repository and saves the moment you flip it.`,
    );
    // The GitHub App's own answer, where commands are off, says where too.
    expect(
      flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/GitHub/GitHubCommandAuthorizer.ts",
        ),
      ),
    ).toContain(
      "A Project Admin can turn them back on in OneUptime under Code → this repository → Settings → More settings.",
    );
    // ... with a link that opens More settings at the switch itself.
    expect(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/GitHub/GitHubReplyComposer.ts",
      ),
    ).toContain("[Respond to GitHub Commands](${data.settingsUrl})");
    expect(
      flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/GitHub/GitHubWebhookHandler.ts",
        ),
      ),
    ).toContain("setting: CodeRepositorySetting.GitHubCommands,");
    expect(
      getCodeRepositorySettingsPath({
        projectId: "project",
        codeRepositoryId: "repository",
        setting: CodeRepositorySetting.GitHubCommands,
      }),
    ).toBe("/project/code/repositories/repository/settings#github-commands");
    // ... where the switch's card takes that place on the page.
    expect(settings).toContain("cardId={CodeRepositorySetting.GitHubCommands}");
    expect(page).toContain(
      "With it off, the app ignores mentions, assignments and the trigger label in that repository, and answers anyone who asks with a link to the switch.",
    );

    // What most never change is folded under More settings.
    expect(
      isUnderMoreSettings(settings, 'name="Repository > GitHub Trigger Label"'),
    ).toBe(true);
    expect(page).toContain(
      `The same page holds the ${bold("GitHub Trigger Label")}, under ${bold("More settings")}, if you want a label other than \`oneuptime\`.`,
    );

    expect(copy).toContain(
      'DEFAULT_GITHUB_TRIGGER_LABEL: string = "oneuptime";',
    );
    expect(settings).toContain("placeholder: DEFAULT_GITHUB_TRIGGER_LABEL,");
    expect(page).toContain(
      "the repository's trigger label, `oneuptime` unless you changed it",
    );

    // The cap is one choice: no limit, a limit, or none.
    const limit: string = flat(
      dashboardSource("Components/CodeRepository/FixPullRequestLimit.ts"),
    );

    for (const word of [
      "AI Fix Pull Requests",
      "No limit",
      "A limit",
      "None",
    ]) {
      expect(limit).toMatch(
        new RegExp(`translationKey\\(\\s*"${escapeRegExp(word)}",?\\s*\\)`),
      );
    }

    expect(settings).toContain(
      "overrideFieldKey: FIX_PULL_REQUEST_LIMIT_FIELD_KEY, formOnly: true,",
    );
    expect(page).toContain(
      `${bold("AI Fix Pull Requests")} is ${bold("No limit")} until you choose ${bold("A limit")}, or ${bold("None")}, which blocks AI fix pull requests on that repository.`,
    );
  });

  it("states a run's limits as a fix task's", () => {
    const page: string = flat(englishPage(GITHUB_APP));

    expect(page).toContain(
      `a clone, as many LLM calls as the work needs within the run's time limit (${DEFAULT_AI_RUN_TIME_LIMIT_IN_MINUTES} minutes unless the project sets its own)`,
    );
    expect(page).toContain(
      "A review's production queries count as tool calls toward the project's limits per run.",
    );
    expect(page).toContain(
      "It is the same agent and the same Runner as in [Code](/docs/ai/ai-agent), with the same limits; only the trigger differs.",
    );
    expect(page).not.toMatch(/budget/i);
  });

  it("connects a repository in Products → Code", () => {
    const page: string = englishPage(GITHUB_APP);

    expect(page).toContain(`connect it in ${bold("Products → Code")}.`);
    expect(page).not.toContain("Code Repositories");
  });
});

describe("LLM Providers", () => {
  it("draws the order AI picks a provider in: the project's default, then a global one", () => {
    const service: string = flat(
      readRepoFile("Common/Server/Services/LlmProviderService.ts"),
    );
    const which: string = flat(
      englishSection(LLM_PROVIDERS, "## Which provider AI uses"),
    );

    expect(service).toContain(
      "// First try to get the default provider for the project let provider: Model | null = await this.findOneBy({ query: { projectId: projectId, isDefault: true, },",
    );
    expect(service).toContain(
      "// If no default provider, get any global provider for the project.",
    );
    expect(which).toContain(
      "AI features use the project's default provider. A project with no default provider uses the global provider, when there is one.",
    );
    expect(which).toContain(
      `A provider is a project's default when ${bold("Set as Default")} is on, which it is for every new provider.`,
    );
  });

  /*
   * The form a project's provider is created and edited with: the shared
   * one (Common/UI/Components/AI/LlmProviderFormFields), which the page
   * draws.
   */
  function providerForm(): string {
    expect(dashboardSource("Pages/Settings/LlmProviders.tsx")).toContain(
      "formFields={getProjectLlmProviderFormFields()}",
    );

    return flat(
      readRepoFile("Common/UI/Components/AI/LlmProviderFormFields.tsx"),
    );
  }

  it("starts a new provider as the default, in the form and on the server", () => {
    const service: string = flat(
      readRepoFile("Common/Server/Services/LlmProviderService.ts"),
    );
    const form: string = providerForm();

    expect(service).toContain(
      "if (createBy.data.isDefault === undefined) { createBy.data.isDefault = true;",
    );
    expect(form).toContain(
      'field: { isDefault: true, }, title: "Set as Default",',
    );
    expect(form).toContain("defaultValue: true,");
  });

  it("walks the create form's two steps by their titles, with each step's fields", () => {
    const form: string = providerForm();
    const setUp: string = flat(
      englishSection(LLM_PROVIDERS, "## Setting Up an LLM Provider"),
    );

    for (const [step, id] of [
      ["Provider", "provider"],
      ["Connection", "connection"],
    ] as Array<[string, string]>) {
      expect(form).toContain(`{ title: "${step}", id: "${id}" }`);
      expect(setUp).toContain(`On ${bold(step)}`);
    }

    // The provider is picked first, then named after it.
    expect(setUp).toContain(`pick your ${bold("LLM Provider")}`);
    expect(form).toContain("getLlmProviderNameAfterPick");
    expect(setUp).toContain(
      `${bold("Name")}: the provider's name until you type your own`,
    );
    expect(setUp).toContain(`a ${bold("Description")}`);
  });

  it("lists every provider type the form offers, in a table row of its own", () => {
    const providers: Array<Array<string>> = tableWithHeader(
      englishSection(LLM_PROVIDERS, "## Supported Providers"),
      "Provider",
    );
    const labels: Array<string> = providers.map(
      (row: Array<string>): string => {
        return row[0] as string;
      },
    );

    expect(labels).toHaveLength(Object.values(LlmType).length);
    expect(labels).toContain(bold("Azure OpenAI / Microsoft Foundry"));
    expect(labels).toContain(bold("OpenAI Compatible"));
  });

  it("names the Draft with AI button the note composer draws", () => {
    expect(
      dashboardSource("Components/EventNotes/EventNoteComposer.tsx"),
    ).toContain('tx("Draft with AI")');
    expect(englishPage(LLM_PROVIDERS)).toContain(bold("Draft with AI"));
  });
});

describe("MCP Server", () => {
  // The singular names of the models under a folder whose source holds a marker.
  function modelsMarked(folder: string, marker: string): Array<string> {
    return sourceFilesUnder(folder)
      .filter((file: string): boolean => {
        return readRepoFile(file).includes(marker);
      })
      .map((file: string): string => {
        const match: RegExpMatchArray | null = readRepoFile(file).match(
          /singularName: "([^"]+)"/,
        );

        if (!match) {
          throw new Error(`${file} has no singular name`);
        }

        return match[1] as string;
      })
      .sort();
  }

  // The records the MCP server makes CRUD tools for.
  function records(): Array<string> {
    return modelsMarked("Common/Models/DatabaseModels", "@EnableMCP()");
  }

  // The telemetry the MCP server makes list and count tools for.
  function telemetry(): Array<string> {
    return modelsMarked("Common/Models/AnalyticsModels", "enableMCP: true");
  }

  function tools(): string {
    return readRepoFile("App/FeatureSet/MCP/Tools/ToolGenerator.ts");
  }

  /*
   * The names the section's tables list, row by row: the first table the
   * records with CRUD tools, the second the telemetry.
   */
  function namesIn(table: number): Array<string> {
    const rows: Array<Array<string>> = (
      tables(englishSection(MCP_SERVER, "## Available Resources"))[table] || []
    ).slice(1);

    return rows
      .flatMap((row: Array<string>): Array<string> => {
        return (row[1] as string).split(", ");
      })
      .sort();
  }

  /*
   * The two MCP pages point at each other: this one is about assistants
   * that connect to OneUptime, External MCP Servers about the servers
   * OneUptime AI connects to - as the Dashboard's MCP Server page points to
   * External MCP Servers.
   */
  it("points the other way, to External MCP Servers, as that page points here and the Dashboard's page does", () => {
    const opening: string = englishPage(MCP_SERVER).split("\n## ")[0] || "";

    expect(opening).toContain(
      "This page is about AI assistants that connect to OneUptime. To let OneUptime AI use the tools of other MCP servers instead, such as AWS's or GitHub's, see [External MCP Servers](/docs/ai/external-mcp-servers).",
    );
    expect(
      (englishPage(EXTERNAL_MCP_SERVERS).split("\n## ")[0] || "").includes(
        "](/docs/ai/mcp-server)",
      ),
    ).toBe(true);

    const dashboardPage: string = readRepoFile(
      "App/FeatureSet/Dashboard/src/Pages/Settings/McpServer.tsx",
    );

    expect(dashboardPage).toContain(
      "RouteMap[PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVERS]",
    );
    expect(dashboardPage).toContain(
      "To let OneUptime AI use the tools of other MCP servers, such as AWS's or GitHub's, add them in {{externalServersLink}}.",
    );
  });

  it("lists every record with CRUD tools, by its model's name", () => {
    /*
     * Postmortem Status, the 28th, came with the Postmortems list; Security
     * Case Priority and Security Case Status with Security Events > Settings;
     * Security Case Task and Security Case Evidence with a case's Tasks and
     * Evidence pages; Data Security's ten records - its stores, their
     * findings and access, flows, issues, scans, settings, check settings,
     * custom data types and residency rules - with the product, and the
     * identities that reach its stores (Data Security Identity) after it;
     * and Data Observability's watched tables (Data Asset, #5647), the
     * checks on their values (Data Check), its settings, and what is built
     * on tables: pipelines, data products, reconciliations, BI tools and
     * dashboards, and warehouse jobs; and Cloud's monthly budgets (Cloud
     * Budget), so agents manage them as people do; and a postmortem's action
     * items (Postmortem Action Item, #6801), so an agent can track what an
     * incident's postmortem says the team will do; and the compliance
     * frameworks and requirements a resource turned off (Compliance Setting,
     * #9555, #9708), a Data Security setting like Check Setting, so an agent
     * can say what is off where and why, as Data Security's Integrations
     * page promises; and Cloud's cost views, groups and custom line items
     * (Cloud Cost View, Cloud Cost Group, Cloud Cost Line Item, #11006), so
     * finance and agents sort the spend as the Cost Groups pages do; and
     * the tags Cloud requires (Required Tag, #11012), set the way Cloud
     * Budget is; and Cloud's scheduled cost reports (Cloud Cost Report,
     * #11229), so an agent sets up who gets what the clouds cost, weekly or
     * monthly, as the Cost Reports page does; and the six missing core SRE
     * the six missing core SRE models (Service Level Objective, On-Call
     * Schedule, Workflow, Runbook, Service, Host, #11689); and postmortem
     * collaboration comments and version history (Postmortem Comment,
     * Postmortem Version, #12110).
     */
    expect(records()).toHaveLength(68);
    expect(namesIn(0)).toEqual(records());
    /*
     * Every database model with MCP on gets these tools, the update tool
     * when it has a field to change (Tools/ToolGenerator).
     */
    for (const tool of [
      "createCreateTool(",
      "createReadTool(",
      "createListTool(",
      "createUpdateTool(",
      "createDeleteTool(",
      "createCountTool(",
    ]) {
      expect(tools()).toContain(tool);
    }
  });

  it("lists every kind of telemetry with list and count tools only", () => {
    expect(telemetry()).toHaveLength(9);
    expect(namesIn(1)).toEqual(telemetry());
    expect(tools()).toContain(
      "const analyticsTools: McpToolInfo[] = generateAnalyticsModelTools();",
    );
  });

  it("counts the records and the telemetry as the tables do", () => {
    expect(
      flat(englishSection(MCP_SERVER, "## What the tools cover")),
    ).toContain(
      `There are create, get, list, update, delete and count tools for ${records().length} kinds of record, list and count tools for ${telemetry().length} kinds of telemetry, and tools made for incident response.`,
    );
  });

  it("names the public tools and the tools made for incident response by the server's own names", () => {
    const helper: string = readRepoFile(
      "App/FeatureSet/MCP/Tools/HelperTools.ts",
    );
    const docs: string = readRepoFile("App/FeatureSet/MCP/Tools/DocsTools.ts");
    const status: string = readRepoFile(
      "App/FeatureSet/MCP/Tools/PublicStatusPageTools.ts",
    );
    const workflow: string = readRepoFile(
      "App/FeatureSet/MCP/Tools/WorkflowTools.ts",
    );
    const page: string = englishPage(MCP_SERVER);

    for (const [source, names] of [
      [
        helper,
        [
          "oneuptime_help",
          "oneuptime_list_resources",
          "oneuptime_describe_resource",
        ],
      ],
      [docs, ["search_docs", "read_docs"]],
      [
        status,
        [
          "get_public_status_page_overview",
          "get_public_status_page_incidents",
          "get_public_status_page_scheduled_maintenance",
          "get_public_status_page_announcements",
        ],
      ],
      [
        workflow,
        [
          "acknowledge_incident",
          "resolve_incident",
          "acknowledge_alert",
          "resolve_alert",
          "add_incident_note",
          "add_alert_note",
          "get_data_table_freshness",
          "get_data_table_lineage",
          "oneuptime_whoami",
          "get_setup_health",
        ],
      ],
    ] as Array<[string, Array<string>]>) {
      for (const name of names) {
        expect({
          name,
          served:
            source.includes(`name: "${name}"`) ||
            source.includes(`= "${name}"`),
        }).toEqual({
          name,
          served: true,
        });
        expect({ name, named: page.includes(`**\`${name}\`**`) }).toEqual({
          name,
          named: true,
        });
      }
    }
  });

  /*
   * The move of a row of an ordered list (#9651): one tool for every list,
   * named by the server's constant, taking the arguments the page names, and
   * doing what the page says - the API's move, as the dashboard's drag.
   */
  it("names the tool that moves a row of an ordered list by the server's own name, with the arguments it takes", () => {
    const move: string = readRepoFile("App/FeatureSet/MCP/Tools/MoveInList.ts");
    const paragraph: string =
      englishSection(MCP_SERVER, "## Tools for incident response")
        .split("\n")
        .find((line: string): boolean => {
          return line.includes("**`oneuptime_move_in_list`**");
        }) || "";

    expect(move).toContain(
      'MOVE_IN_LIST_TOOL_NAME: string = "oneuptime_move_in_list"',
    );
    expect(move).toContain('required: ["resource", "id", "placeOfId"]');
    // The API's move request, as the dashboard's drag sends it.
    expect(move).toContain("${getMoveInListRoute(id)}");
    expect(move).toContain("body: { placeOfId: placeOfId }");

    for (const argument of ["`resource`", "`id`", "`placeOfId`"]) {
      expect({ argument, named: paragraph.includes(argument) }).toEqual({
        argument,
        named: true,
      });
    }

    expect(paragraph).toContain("as dragging it in the dashboard does");
    expect(paragraph).toContain("such as `Incident Severity`");
    expect(paragraph).toContain(
      "Writing a row's number with its `update_` tool places only that row",
    );
  });

  it("names the read-only cross-domain tool by the server's own name, with the arguments it takes", () => {
    const callRead: string = readRepoFile(
      "App/FeatureSet/MCP/Tools/CallReadTool.ts",
    );
    const paragraph: string =
      englishSection(MCP_SERVER, "## Tools for incident response")
        .split("\n")
        .find((line: string): boolean => {
          return line.includes("**`oneuptime_call_read_tool`**");
        }) || "";

    expect(callRead).toContain(
      'CALL_READ_TOOL_NAME: string = "oneuptime_call_read_tool"',
    );
    expect(callRead).toContain('required: ["tool"]');
    expect(callRead).toContain("readOnly: true");

    for (const argument of ["`tool`", "`arguments`"]) {
      expect({ argument, named: paragraph.includes(argument) }).toEqual({
        argument,
        named: true,
      });
    }

    expect(paragraph).toContain("refuses write tools");
  });

  it("pages lists with the server's default and largest limit", () => {
    const config: string = readRepoFile(
      "App/FeatureSet/MCP/Config/ServerConfig.ts",
    );

    expect(numberConstant(config, "LIST_DEFAULT_LIMIT")).toBe(10);
    expect(numberConstant(config, "LIST_MAX_LIMIT")).toBe(100);
    expect(
      flat(englishSection(MCP_SERVER, "## Field Selection and Pagination")),
    ).toContain(
      "List tools page with `limit` (10 by default, 100 at most) and `skip`",
    );
  });

  it("states the tokens' lifetimes as the authorization server issues them", () => {
    const config: string = readRepoFile(
      "Common/Server/Utils/Mcp/McpOAuthConfig.ts",
    );
    const signIn: string = flat(
      englishSection(MCP_SERVER, "### Signing In (OAuth 2.1)"),
    );

    expect(numberConstant(config, "ACCESS_TOKEN_TTL_SECONDS")).toBe(60 * 60);
    expect(numberConstant(config, "REFRESH_TOKEN_TTL_SECONDS")).toBe(
      30 * 24 * 60 * 60,
    );
    expect(signIn).toContain(
      "an access token lasts one hour. A refresh token lasts 30 days",
    );
  });

  it("gives the same connect steps as the MCP Server settings page", () => {
    /*
     * The page builds every setup from McpConnectSetup, for a client and a
     * way of signing in; with the cloud's address, each snippet is the
     * docs' own, word for word.
     */
    const page: string = englishPage(MCP_SERVER);
    const cloudUrl: string = "https://oneuptime.com/mcp";
    const snippets: Array<string> = [];

    for (const client of MCP_CLIENTS) {
      for (const signIn of MCP_SIGN_IN_ANSWERS) {
        const setup: McpConnectSetupStep = getMcpConnectSetup({
          client,
          signIn,
          mcpUrl: cloudUrl,
        });

        if (setup.code) {
          snippets.push(setup.code.text);
          expect({
            client,
            signIn,
            inDocs: page.includes(setup.code.text),
          }).toEqual({
            client,
            signIn,
            inDocs: true,
          });
        }
      }
    }

    // Every client except Claude Desktop's and ChatGPT's sign-in (menus, not files) has one.
    expect(snippets).toHaveLength(MCP_CLIENTS.length * 2 - 2);
    expect(page).toContain(
      "claude mcp add --transport http oneuptime https://oneuptime.com/mcp\n",
    );

    // Claude's menu, named on the page as the docs name it.
    const card: string = dashboardSource("Components/Mcp/McpServerCard.tsx");

    expect(card).toContain(
      'translator.translateText("Customize → Connectors")',
    );
    expect(card).toContain('translator.translateText("Add custom connector")');
    expect(page).toContain(
      `open ${bold("Customize → Connectors")}, choose ${bold("Add custom connector")}`,
    );
  });

  it("names a tab on the page for every client the docs give a setup for", () => {
    const tabsOf: (heading: string) => Array<string> = (
      heading: string,
    ): Array<string> => {
      return englishSection(MCP_SERVER, heading)
        .split("\n")
        .filter((line: string): boolean => {
          return line.startsWith("@tab ");
        })
        .map((line: string): string => {
          return line.slice("@tab ".length);
        });
    };

    // Claude Desktop signs in through Claude's own connector menu: "Claude".
    expect(tabsOf("## Connect a client")).toEqual([
      MCP_CLIENT_NAMES[McpClient.ClaudeCode],
      "Claude",
      MCP_CLIENT_NAMES[McpClient.VsCode],
      MCP_CLIENT_NAMES[McpClient.Cursor],
      MCP_CLIENT_NAMES[McpClient.ChatGpt],
      MCP_CLIENT_NAMES[McpClient.CodexCli],
      MCP_CLIENT_NAMES[McpClient.Windsurf],
    ]);
    expect(tabsOf("## Connecting with an API key")).toEqual(
      MCP_CLIENTS.map((client: McpClient): string => {
        return MCP_CLIENT_NAMES[client];
      }),
    );
  });

  it("lists connected clients on Project Settings → AI → MCP Server, under Connected MCP Clients", () => {
    const menu: string = flat(dashboardSource("Pages/Settings/SideMenu.tsx"));
    const settings: string = dashboardSource("Pages/Settings/McpServer.tsx");

    expect(menu.indexOf('title: "MCP Server"')).toBeGreaterThan(
      menu.indexOf('title: "AI",'),
    );
    expect(settings).toContain('title: "Connected MCP Clients"');
    expect(flat(englishPage(MCP_SERVER))).toContain(
      `listed on ${bold("Project Settings → AI → MCP Server")}, under ${bold("Connected MCP Clients")}`,
    );
  });

  /*
   * MCP is a tab on Sharing & Reports in Advanced (its one-entry "AI" section
   * went in #9216, and Reports / Embedded Status / MCP consolidated into
   * Sharing & Reports). The menu's JSX comments are dropped before reading.
   */
  it("turns a status page's MCP access off on the MCP tab of Sharing & Reports in the Advanced section of its menu", () => {
    const menu: string = flat(
      dashboardSource("Pages/StatusPages/View/SideMenu.tsx").replace(
        /\{\/\*[\s\S]*?\*\/\}/g,
        "",
      ),
    );
    const sharingAndReports: string = dashboardSource(
      "Pages/StatusPages/View/SharingAndReports.tsx",
    );
    const tabs: string = dashboardSource(
      "Components/StatusPage/StatusPageViewTabs.ts",
    );
    const mcp: string = dashboardSource("Pages/StatusPages/View/Mcp.tsx");

    expect(menu).toContain('<SideMenuSection title="Advanced">');
    expect(menu).toContain('title: "Sharing & Reports",');
    expect(menu).not.toContain('<SideMenuSection title="AI">');
    expect(tabs).toContain(
      '[StatusPageSharingReportsTab.Mcp]: translationKey("MCP")',
    );
    expect(sharingAndReports).toContain("StatusPageSharingReportsTab.Mcp");
    expect(sharingAndReports).toContain("<StatusPageMcp");
    expect(mcp).toContain('title="Enable MCP Server"');
    expect(flat(englishPage(MCP_SERVER))).toContain(
      `open ${bold("Sharing & Reports")} in the ${bold("Advanced")} section of its side menu, open the ${bold("MCP")} tab, and switch off ${bold("Enable MCP Server")}`,
    );
  });

  it("takes the consent page's choices from the Accounts app", () => {
    const accounts: Record<string, Record<string, string>> = JSON.parse(
      readRepoFile("App/FeatureSet/Accounts/src/Locales/en.json"),
    ) as Record<string, Record<string, string>>;
    const consent: Record<string, string> = accounts["mcpAuthorize"] as Record<
      string,
      string
    >;

    expect(
      flat(englishSection(MCP_SERVER, "## Signing In with OneUptime")),
    ).toContain(
      `Choose ${bold(consent["accessWriteTitle"] as string)}, or ${bold(consent["accessReadTitle"] as string)}.`,
    );
    expect(englishPage(MCP_SERVER)).toContain(
      `Click ${bold(consent["authorizeButton"] as string)}.`,
    );
  });

  it("needs the Growth plan on OneUptime Cloud for API keys and connected clients", () => {
    expect(flat(englishPage(MCP_SERVER))).toContain(
      "On OneUptime Cloud, the Growth plan or higher: connecting an MCP client is available on the same plans as API keys.",
    );
  });
});

describe("AI SRE and the infrastructure AI agents", () => {
  it("says investigations start on and fixing starts off, as new projects do", () => {
    const service: string = readRepoFile(
      "Common/Server/Services/ProjectService.ts",
    );
    const defaults: string = service.slice(
      service.indexOf("export const NEW_PROJECT_AI_DEFAULT_COLUMNS"),
      service.indexOf(
        "];",
        service.indexOf("export const NEW_PROJECT_AI_DEFAULT_COLUMNS"),
      ),
    );
    const how: string = flat(englishSection(AI_SRE, "## How it works"));

    for (const signal of INCIDENT_AND_ALERT_TRIGGER_ENTITIES) {
      expect(defaults).not.toContain(
        `"${AUTOMATIC_FIX_SWITCH_COLUMNS[signal]}"`,
      );
    }

    expect(defaults).toContain('"enableAutomaticIncidentInvestigation"');
    expect(defaults).toContain('"enableAutomaticAlertInvestigation"');
    expect(how).toContain(`${bold("It investigates")} (on by default).`);
    expect(how).toContain(`${bold("It fixes")} (off by default).`);
  });

  it("draws the three checks the command policy runs in the order the page describes them", () => {
    const section: string = englishSection(
      AI_SRE,
      "### What an investigation may run",
    );

    expect(section).toContain("1. The AI tool:");
    expect(section).toContain("2. The server, before");
    expect(section).toContain("3. The AI agent, before");
    expect(flat(section)).toContain(
      "Three independent checks keep it read-only: the policy that tiers every command, the server that refuses to enqueue anything else for an investigation, and the AI agent, which re-checks the same policy before spawning kubectl.",
    );
  });

  /*
   * Test connection, Reset agent and approving a fix take an edit of the
   * very cluster or resource, decided for its own row: the routes ask the
   * one check per record (assertCallerMayChangeCluster, built on
   * findOneUpdatableById, and assertCallerMayChangeResource), never the
   * table half alone (TableHalfWriteGuard in Common holds that).
   */
  it("says Test connection, Reset agent and approving a fix take an edit of that very cluster or resource, as the routes decide it", () => {
    const clusterRoutes: string = readRepoFile(
      "Common/Server/API/KubernetesClusterAiAccessAPI.ts",
    );
    const resourceRoutes: string = readRepoFile(
      "Common/Server/API/ResourceAiAccessAPI.ts",
    );
    // Approve on the card, and in Slack and Microsoft Teams, decide it here.
    const approval: string = readRepoFile(
      "Common/Server/Utils/AutoRemediation/RemediationApproval.ts",
    );
    const clusterCheck: string = readRepoFile(
      "Common/Server/Services/KubernetesClusterAiAccessService.ts",
    );

    // The test and the reset of a cluster, and the cluster's own row.
    expect(clusterRoutes).toContain("await assertCanEditCluster({");
    expect(clusterRoutes).toContain(
      "await assertCanChangeClusterToResetAgent({",
    );
    expect(
      clusterRoutes.split(
        "KubernetesClusterAiAccessService.assertCallerMayChangeCluster(",
      ).length - 1,
    ).toBe(2);
    expect(clusterCheck).toContain(
      "await KubernetesClusterService.findOneUpdatableById({",
    );

    // The test and the reset of a resource.
    expect(resourceRoutes).toContain("await assertCanEditResource({");
    expect(resourceRoutes).toContain(
      "await assertCanChangeResourceToResetAgent({",
    );

    // Approving: every cluster and every resource the plan changes.
    expect(approval).toContain("await assertApproverMayChangeClusters({");
    expect(approval).toContain("await assertApproverMayChangeResources({");

    const clusterRule: string = flat(
      englishSection(AI_SRE, "### Who may change it"),
    );
    expect(clusterRule).toContain(
      `is open to anyone who may edit the cluster, and so are ${bold("Test connection")} and approving a fix OneUptime AI proposes for it. All of these take permission to edit that very cluster: a permission limited to some labels, or to the clusters you or your teams own, reaches only those clusters, and a block with labels takes away the clusters that carry them.`,
    );

    const resourceRule: string = flat(
      englishSection(INFRASTRUCTURE_AI_AGENTS, "### Who may change it"),
    );
    expect(resourceRule).toContain(
      `are open to anyone who may edit the resource, and so are ${bold("Test connection")} and approving a fix OneUptime AI proposes for it. All of these take permission to edit that very resource: a permission limited to some labels, or to the resources you or your teams own, reaches only those resources, and a block with labels takes away the resources that carry them.`,
    );
  });

  /*
   * The incident's conversation is a terminal the person asking steers: its
   * read-only kubectl and infrastructure commands reach only the linked
   * clusters and resources that person may view. The thread keeps those
   * alone, with the asking person's props (or the deciding person's on a
   * paused answer), before it builds the turn's tools.
   */
  it("says the conversation's commands reach only the clusters and resources the person asking may view, as the thread builds them", () => {
    const thread: string = flat(
      readRepoFile("Common/Server/Utils/AI/SRE/InvestigationThread.ts"),
    );
    const threadService: string = flat(
      readRepoFile("Common/Server/Utils/AI/SRE/InvestigationThreadService.ts"),
    );
    // The thread's tools are built where Ask AI's are, for the person asking.
    const access: string = flat(
      readRepoFile("Common/Server/Utils/AI/Chat/ChatInfrastructureAccess.ts"),
    );

    expect(thread).toContain(
      "await ChatInfrastructureAccess.buildTools({ projectId: data.projectId, aiRunId: data.aiRunId, props: data.props,",
    );
    expect(access).toContain(
      "await KubernetesClusterAiAccessService.getStatusesViewableBy({ props: data.props,",
    );
    expect(access).toContain(
      "await ResourceAiAccessService.getStatusesViewableBy({ props: data.props,",
    );
    expect(threadService).toContain("props: data.turn.props,");

    const conversation: string = flat(
      englishSection(AI_SRE, "## Talk to OneUptime AI about the incident"),
    );

    expect(conversation).toContain(
      "(and runs read-only kubectl or infrastructure commands where it has access, on the clusters and resources you may view)",
    );
  });

  /*
   * A cloud account is investigated with no agent: OneUptime reads it live
   * through the connection it was connected with, so a missing agent blocks
   * only its fixes and a missing connection only its investigation. Its
   * fixes are the Cloud AI agent's, which runs in the account.
   */
  it("says a cloud account is investigated with no agent and fixed by its Cloud AI agent, as the readiness and the investigation tool decide it", () => {
    const access: string = flat(
      readRepoFile("Common/Server/Services/ResourceAiAccessService.ts"),
    );
    const toolkit: string = flat(
      readRepoFile(
        "Common/Server/Utils/AI/ResourceAccess/InfrastructureInvestigationToolkit.ts",
      ),
    );
    const types: string = readRepoFile(
      "Common/Types/ResourceAiAgent/AiResourceType.ts",
    );
    const lead: string = englishPage(INFRASTRUCTURE_AI_AGENTS).split(
      "\n",
    )[4] as string;

    expect(access).toContain(
      "const agentGapBlocksInvestigation: boolean = !isCloudAccount;",
    );
    expect(access).toContain(
      'code: "cloud_connection_missing", title: `No cloud connection reads this ${noun}`,',
    );
    expect(toolkit).toContain(
      "isCloudAiResourceType(resource.resourceType) && isCloudServerRead({ resourceType: resource.resourceType, command })",
    );
    // The three clouds' agent, by the name the AI agent pages give it.
    expect(types.split('agentDisplayName: "Cloud AI agent",').length - 1).toBe(
      3,
    );
    expect(lead).toBe(
      "An AWS account, an Azure subscription or a Google Cloud project needs no agent to be investigated: OneUptime reads it live, through the read-only connection it was connected with. Only its fixes need one, the Cloud AI agent, which runs in the account itself and is set up with one command from the account's page (see [In a cloud account](#in-a-cloud-account)).",
    );
  });

  it("says the resource AI agent waits for its work up to 25 seconds, as its claims and OneUptime do (#12448)", () => {
    const config: string = fs.readFileSync(
      path.join(PACKAGES_DIR, "..", "agents/ResourceAIAgent/Config.ts"),
      "utf8",
    );
    const longPoll: string = fs.readFileSync(
      path.join(
        PACKAGES_DIR,
        "Common/Server/Utils/Runner/AgentClaimLongPoll.ts",
      ),
      "utf8",
    );
    const connecting: string = flat(
      englishSection(INFRASTRUCTURE_AI_AGENTS, "### Connecting to OneUptime"),
    );

    // The wait the agent asks for, and the longest OneUptime holds a claim.
    expect(numberConstant(config, "DEFAULT_CLAIM_WAIT_SECONDS")).toBe(25);
    expect(numberConstant(longPoll, "MAX_AGENT_CLAIM_WAIT_SECONDS")).toBe(25);
    expect(connecting).toContain(
      "asks for work and waits for it (OneUptime holds each request up to 25 seconds and answers the moment a command is queued for the agent",
    );
    // Without the wait, the claim every poll interval it always made.
    expect(numberConstant(config, "DEFAULT_POLL_INTERVAL_MS")).toBe(3000);
    expect(connecting).toContain(
      "the agent waits less, or asks every 3 seconds)",
    );
    expect(
      flat(englishSection(INFRASTRUCTURE_AI_AGENTS, "## How it works")),
    ).toContain("The agent, waiting<br/>for work, takes it");
  });
});

/*
 * The Code page's production review of pull requests, held to what the
 * server does (Common/Server/Utils/CodeRepository/ProductionReview) and to
 * the words Code draws: the switch and its default, the windows each part
 * reads, OneUptime AI's daily reads, what a public repository's pull
 * requests show, who starts a review on their own, and the command.
 */
describe("Production review of pull requests", () => {
  const SECTION: string = "## Production review of pull requests";
  const section: string = flat(englishSection(CODE_PAGE, SECTION));
  const reads: Array<Array<string>> = tableWithHeader(
    englishSection(CODE_PAGE, SECTION),
    "It reads",
  );

  it("names the switch, the page, Review again and What to watch as Code draws them", () => {
    const copy: string = flat(
      dashboardSource("Components/Code/CodeProductionReviewCopy.ts"),
    );
    const menu: string = flat(
      dashboardSource("Pages/Code/Repository/SideMenu.tsx"),
    );

    expect(copy).toContain(
      'switchTitle: translationKey("Review Pull Requests Against Production"),',
    );
    expect(copy).toContain('pageTitle: translationKey("Production Reviews"),');
    expect(copy).toContain('reviewAgain: translationKey("Review again"),');
    expect(copy).toContain('pointsTitle: translationKey("What to watch"),');
    expect(menu).toContain('title: "Production Reviews",');
    expect(section).toContain(
      `Turn on ${bold("Review Pull Requests Against Production")}, under ${bold("More settings")} on a repository's ${bold("Settings")} page in Code`,
    );
    // Folded under More settings, as the page says.
    expect(
      isUnderMoreSettings(
        flat(dashboardSource("Pages/Code/Repository/Settings.tsx")),
        'column="isProductionReviewEnabled"',
      ),
    ).toBe(true);
    expect(section).toContain(
      `the repository's ${bold("Production Reviews")} page in Code keeps each review, with ${bold("Review again")}.`,
    );
    expect(section).toContain(
      `adds ${bold("What to watch")}: a few short points`,
    );
  });

  /*
   * The LLM provider OneUptime AI's read uses (the follow-up #5273 listed):
   * the repository's pick, on a card of its own under More settings, else
   * the project's default provider, else a global one - decided as an AI
   * rule's pick is (LlmProviderChoice) and handed to the read's one call.
   */
  it("names the provider pick as the page draws it, and reads with it as the server does", () => {
    const copy: string = flat(
      dashboardSource("Components/Code/CodeProductionReviewCopy.ts"),
    );
    const settings: string = flat(
      dashboardSource("Pages/Code/Repository/Settings.tsx"),
    );
    const runner: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewRunner.ts",
      ),
    );
    const read: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewAI.ts",
      ),
    );

    expect(copy).toContain(
      'providerCardTitle: translationKey("Production Review LLM Provider"),',
    );
    expect(
      isUnderMoreSettings(
        settings,
        "id: CodeRepositorySetting.ProductionReviewLlmProvider",
      ),
    ).toBe(true);
    expect(runner).toContain("productionReviewLlmProviderId: true,");
    expect(runner).toContain(
      "await LlmProviderChoice.decideIfPicked({ projectId, pickedProviderId: data.pickedLlmProviderId, });",
    );
    expect(read).toContain("llmProviderId: data.llmProviderId,");
    expect(section).toContain(
      `It reads with the project's default LLM provider, unless ${bold("Production Review LLM Provider")}, under ${bold("More settings")} on the repository's ${bold("Settings")} page, picks another of the project's providers or a global one.`,
    );
  });

  it("reads each part over the window the server reads it over", () => {
    expect(PRODUCTION_REVIEW_WINDOWS).toEqual({
      exceptionsDays: 7,
      tracesHours: 1,
      profilesHours: 1,
      incidentsDays: 30,
      deploysDays: 7,
    });
    expect(rowStartingWith(reads, bold("Exceptions"))[1]).toContain(
      `in the last ${PRODUCTION_REVIEW_WINDOWS.exceptionsDays} days`,
    );
    expect(rowStartingWith(reads, bold("Operations"))[1]).toContain(
      "in the last hour",
    );
    expect(rowStartingWith(reads, bold("Hot functions"))[1]).toContain(
      "in the last hour",
    );
    expect(rowStartingWith(reads, bold("Incidents"))[1]).toContain(
      `incidents of the last ${PRODUCTION_REVIEW_WINDOWS.incidentsDays} days`,
    );
    expect(rowStartingWith(reads, bold("Deploys"))[1]).toContain(
      `deploys of the last ${PRODUCTION_REVIEW_WINDOWS.deploysDays} days`,
    );
    expect(rowStartingWith(reads, bold("Data"))[1]).toContain(
      "migrations and dbt models",
    );
    // The Sensitive data section reads the diff, not production (#10376).
    expect(rowStartingWith(reads, bold("Sensitive data"))[1]).toContain(
      "The change itself, read from its diff before it merges",
    );
    expect(Object.values(ProductionReviewSection).sort()).toEqual(
      [
        "Data",
        "Deploys",
        "Exceptions",
        "Incidents",
        "Operations",
        "Profiles",
        "SensitiveData",
        "Services",
      ].sort(),
    );
  });

  it("holds OneUptime AI's reads to the server's daily limits, and only while AI is on", () => {
    const runner: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewRunner.ts",
      ),
    );

    expect(PRODUCTION_REVIEW_LIMITS.maxAiReadsPerPullRequestPerDay).toBe(10);
    expect(PRODUCTION_REVIEW_LIMITS.maxAiReadsPerRepositoryPerDay).toBe(100);
    expect(runner).toContain("await AIService.isProjectAIEnabled(projectId)");
    expect(section).toContain(
      `It runs only while AI is on for the project, at most ${PRODUCTION_REVIEW_LIMITS.maxAiReadsPerPullRequestPerDay} times a day for a pull request and ${PRODUCTION_REVIEW_LIMITS.maxAiReadsPerRepositoryPerDay} for a repository`,
    );
    // No comment only when neither production nor the diff's sensitive data says anything.
    const quiet: Parameters<typeof ProductionReviewUtil.hasSignal>[0] = {
      exceptions: [],
      operations: [],
      hotFunctions: [],
      incidents: { total: 0, open: 0, items: [] },
      suspectDeploys: [],
    };

    expect(ProductionReviewUtil.hasSignal(quiet)).toBe(false);
    expect(
      ProductionReviewUtil.hasSignal({
        ...quiet,
        sensitiveData: {
          points: [
            {
              key: "a1b2c3d4e5f60718",
              kind: SensitiveDataLeakKind.Telemetry,
              checkId: "sensitive-data-in-telemetry",
              path: "src/signup.ts",
              line: 12,
              subject: "email",
              dataTypeIds: ["email-address"],
              dataTypeNames: ["Email address"],
              sensitivity: DataSensitivity.Confidential,
              severity: SecuritySeverity.Medium,
              isBlocking: false,
              failsCheck: false,
              text: "Writes an email address to a log: `email`.",
              fix: "Leave `email` out.",
              isAiWorded: false,
            },
          ],
          moreCount: 0,
          droppedCount: 0,
          isFailOn: false,
          isAiRead: false,
        },
      }),
    ).toBe(true);
    expect(section).toContain(
      "When production shows nothing about the change and its diff holds no sensitive data, OneUptime posts no comment.",
    );
  });

  it("posts only a link on a public repository unless the repository chose otherwise, in the words of its choice", () => {
    const copy: string = flat(
      dashboardSource("Components/Code/CodeProductionReviewCopy.ts"),
    );

    expect(
      ProductionReviewUtil.getPosting({ content: undefined, isPublic: true }),
    ).toBe(ProductionReviewPosting.Link);
    expect(
      ProductionReviewUtil.getPosting({ content: undefined, isPublic: false }),
    ).toBe(ProductionReviewPosting.Review);
    expect(
      ProductionReviewUtil.getPosting({
        content: ProductionReviewPullRequestContent.Link,
        isPublic: false,
      }),
    ).toBe(ProductionReviewPosting.Link);
    expect(
      ProductionReviewUtil.getPosting({
        content: ProductionReviewPullRequestContent.ReviewEvenIfPublic,
        isPublic: true,
      }),
    ).toBe(ProductionReviewPosting.Review);

    expect(copy).toContain(
      'contentCardTitle: translationKey("Production Review Comment"),',
    );
    expect(copy).toContain(
      'title: translationKey("Only a link to the review"),',
    );
    expect(copy).toContain(
      'title: translationKey("The review, even on a public repository"),',
    );
    /*
     * The Sensitive data section (#10376): on a public repository, or one
     * whose visibility is unknown, only what the diff shows, whatever the
     * repository chose - and nothing at all with only a link.
     */
    for (const content of [
      undefined,
      ProductionReviewPullRequestContent.ReviewEvenIfPublic,
    ]) {
      expect(
        ProductionReviewUtil.getSensitiveDataPosting({
          content,
          isPublic: true,
        }),
      ).toBe(SensitiveDataPosting.DiffOnly);
      expect(
        ProductionReviewUtil.getSensitiveDataPosting({
          content,
          isPublic: null,
        }),
      ).toBe(SensitiveDataPosting.DiffOnly);
      expect(
        ProductionReviewUtil.getSensitiveDataPosting({
          content,
          isPublic: false,
        }),
      ).toBe(SensitiveDataPosting.Full);
    }
    for (const isPublic of [true, false]) {
      expect(
        ProductionReviewUtil.getSensitiveDataPosting({
          content: ProductionReviewPullRequestContent.Link,
          isPublic,
        }),
      ).toBe(SensitiveDataPosting.None);
    }

    expect(section).toContain(
      "there the comment links to the review in OneUptime, which only the project's members can open, under its Sensitive data section, which says only what the diff shows.",
    );
    expect(section).toContain(
      `${bold("Production Review Comment")}, under ${bold("More settings")} on the repository's ${bold("Settings")} page, can post ${bold("Only a link to the review")} everywhere, with no Sensitive data section, or ${bold("The review, even on a public repository")}.`,
    );
    expect(section).toContain(
      `a public repository's comment says only what the diff shows, even with ${bold("The review, even on a public repository")}, and ${bold("Only a link to the review")} posts no Sensitive data section at all.`,
    );
  });

  it("reviews on its own only for people who can write to the repository; anyone else's is asked for, by number or with the command", () => {
    const trigger: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewGitHubTrigger.ts",
      ),
    );
    const poller: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewPoller.ts",
      ),
    );
    const parser: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/GitHub/GitHubCommandParser.ts",
      ),
    );
    const copy: string = flat(
      dashboardSource("Components/Code/CodeProductionReviewCopy.ts"),
    );
    const page: string = flat(
      dashboardSource("Pages/Code/Repository/ProductionReviews.tsx"),
    );

    expect(trigger).toContain('return notHandled("author-cannot-write");');
    expect(trigger).toContain('return notHandled("sender-cannot-write");');
    expect(trigger).toContain('return notHandled("bot-or-unknown-author");');
    // GitLab, Forgejo and Gitea: never a fork's, nor an author who cannot write.
    expect(poller).toContain(
      "if (pullRequest.isFromFork) { return ProductionReviewPollOutcome.Fork; }",
    );
    expect(poller).toContain(
      "=== AuthorWriteAccess.CannotWrite ) { return ProductionReviewPollOutcome.AuthorCannotWrite; }",
    );
    expect(parser).toContain('"production review",');
    // Review a pull request, on the Production Reviews page, for those who may ask.
    expect(copy).toContain('button: translationKey("Review a pull request"),');
    expect(page).toContain(
      "{repository.canAsk && isConnected ? ( <CodeProductionReviewAsk",
    );
    expect(section).toContain(
      "A pull request is reviewed on its own only when its author, and whoever pushed to it, can write to the repository; on GitLab, Forgejo and Gitea, only one from a branch of the repository itself.",
    );
    expect(section).toContain(
      `${bold("Review a pull request")}, on the repository's ${bold("Production Reviews")} page, takes its number, and on GitHub a comment of \`@oneuptime production review\` on it does the same.`,
    );
    expect(codeIn(section)).toContain("@oneuptime production review");
  });

  /*
   * GitLab, Forgejo and Gitea (#5275's follow-ups): read every minute with
   * the repository's access token, in GitLab's words on GitLab; the comment
   * posted as the token's account, and kept in Code when the server
   * refuses it.
   */
  it("works on GitLab, Forgejo and Gitea, read every minute, in GitLab's words there", () => {
    const job: string = flat(
      readRepoFile(
        "App/FeatureSet/Workers/Jobs/AIAgent/FindPullRequestsToReviewInProduction.ts",
      ),
    );
    const copy: string = flat(
      dashboardSource("Components/Code/CodeProductionReviewCopy.ts"),
    );

    for (const type of [
      CodeRepositoryType.GitHub,
      CodeRepositoryType.GitLab,
      CodeRepositoryType.Forgejo,
    ]) {
      expect(CodeHost.can(type, CodeHostCapability.ProductionReview)).toBe(
        true,
      );
    }
    expect(
      CodeHost.can(CodeRepositoryType.Git, CodeHostCapability.ProductionReview),
    ).toBe(false);
    expect(job).toContain("schedule: EVERY_MINUTE,");
    expect(copy).toContain(
      'translationKey( "Review Merge Requests Against Production", )',
    );
    expect(section).toContain(
      "It works in GitHub, GitLab, Forgejo and Gitea repositories. GitHub tells OneUptime when a pull request opens or changes; a GitLab, Forgejo or Gitea repository is read every minute, through its access token, for the pull requests that changed.",
    );
    expect(section).toContain(
      `On GitLab every word of it is GitLab's: a merge request, and the switch is ${bold("Review Merge Requests Against Production")}.`,
    );
  });

  it("comments with the repository's token there, and keeps the review in Code when the server refuses it", () => {
    const runner: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewRunner.ts",
      ),
    );
    const hostCopy: string = flat(
      dashboardSource("Components/Code/CodeHostCopy.ts"),
    );

    expect(runner).toContain("data.report.isCommentRefused = true;");
    expect(runner).toContain(
      "data.report.posting = ProductionReviewPosting.None;",
    );
    // What the connect dialog asks of a Forgejo or Gitea token.
    expect(hostCopy).toContain(
      "An access token with read and write access to repositories and issues, and read access to the user.",
    );
    expect(section).toContain(
      "On GitLab, Forgejo and Gitea the comment is posted with the repository's access token, as its account. A Forgejo or Gitea token needs write access to issues for that. When the server refuses the comment - a token without it, or a locked discussion - the review is kept in Code only, and its page says so.",
    );
  });

  /*
   * On GitHub a review adds a check to the pull request's commit
   * (GitHubCheckRuns): neutral or success, failing only on a leak in a
   * repository that asked it to (#10376) - and only with the App's Checks
   * permission to write.
   */
  it("adds a check on GitHub that fails a pull request only on a leak the repository asked it to fail on, with the Checks permission to write", () => {
    const checkRuns: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/GitHub/GitHubCheckRuns.ts",
      ),
    );
    const runner: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewRunner.ts",
      ),
    );
    const composer: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewComposer.ts",
      ),
    );

    // Its conclusions: success and neutral, and a failure only on a leak.
    expect(checkRuns).toContain(
      'export enum GitHubCheckConclusion { // Production has nothing to say about the change. Success = "success", // Something in production is worth a look, or the review is elsewhere. Neutral = "neutral", // The change leaks sensitive data, and the repository fails its check on it. Failure = "failure", }',
    );
    expect(composer).toContain(
      "if (ProductionReviewSensitiveDataUtil.failsCheck(report.sensitiveData)) { return { conclusion: GitHubCheckConclusion.Failure,",
    );
    expect(
      composer.split("conclusion: GitHubCheckConclusion.Failure").length - 1,
    ).toBe(1);
    expect(checkRuns).toContain(
      'permissions: { checks: "write", metadata: "read" }',
    );
    // Its name: the product's, then "production review".
    expect(runner).toContain("getProductName()} production review`;");
    expect(composer).toContain(
      'worthALook: "Something in production is worth a look", nothingFound: "Nothing in production runs through these changes",',
    );
    expect(section).toContain(
      `On GitHub, each review also adds a check to the pull request's latest commit, ${bold("OneUptime production review")}, titled ${bold("Something in production is worth a look")} or, when production shows nothing, ${bold("Nothing in production runs through these changes")}, with the review or its link; a review with sensitive data says so in its title. It fails a pull request only on a leak, in a repository that asks it to; otherwise it ends neutral or successful, so no branch rule waits on it.`,
    );
    expect(section).toContain(
      `It needs the GitHub App's ${bold("Checks")} permission with ${bold("Read & write")} (see [Set the permissions](/docs/self-hosted/github-integration#set-the-permissions)); without it, the comment is all a review posts.`,
    );
  });

  /*
   * The Sensitive data section (#10376): found by OneUptime's own rules in
   * the lines a pull request adds, worded by OneUptime AI that may never
   * add a point nor drop one that fails the check, sharpened by what
   * production knows only where that may be read, and failing the check
   * only behind the repository's own switch, off by default.
   */
  describe("its Sensitive data section", () => {
    const SUBSECTION: string = "### Sensitive data in a pull request";
    const sensitive: string = flat(englishSection(CODE_PAGE, SUBSECTION));
    const kinds: Array<Array<string>> = tableWithHeader(
      englishSection(CODE_PAGE, SUBSECTION),
      "The change",
    );

    it("reads the three kinds of change the rules find, in the lines the pull request adds", () => {
      const rules: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/SensitiveData/SensitiveDataRules.ts",
        ),
      );
      const infrastructure: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/SensitiveData/InfrastructureRules.ts",
        ),
      );

      expect(Object.values(SensitiveDataLeakKind).sort()).toEqual(
        ["Infrastructure", "Migration", "Telemetry"].sort(),
      );
      expect(
        kinds.map((row: Array<string>): string => {
          return row[0]!;
        }),
      ).toEqual([
        "Code that writes telemetry",
        "Terraform, CloudFormation, Bicep, ARM, Kubernetes, Pulumi or CDK",
        "A migration or a model",
      ]);

      for (const kind of [
        "Terraform",
        "CloudFormation",
        "Bicep",
        "Arm",
        "Kubernetes",
        "Pulumi",
        "Cdk",
      ]) {
        expect(infrastructure).toContain(`${kind} = "`);
      }

      // Tests, fixtures and generated code: infrastructure only; vendored code: nothing.
      expect(rules).toContain("isVendoredPath(");
      expect(rules).toContain("isTestPath(");
      expect(rules).toContain("isGeneratedPath(");
      expect(sensitive).toContain(
        "Tests, fixtures and generated code are read for their infrastructure only, and vendored code not at all.",
      );

      // The marker an author writes on a line that is no leak.
      expect(NOT_SENSITIVE_MARKER).toBe("oneuptime:not-sensitive");
      expect(codeIn(sensitive)).toContain(NOT_SENSITIVE_MARKER);
    });

    it("lists as many points as the comment does, and suggests each one-line change on GitHub once", () => {
      const runner: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewRunner.ts",
        ),
      );

      expect(SENSITIVE_DATA_LIMITS.maxPointsInComment).toBe(5);
      expect(sensitive).toContain(
        `The comment lists the first ${SENSITIVE_DATA_LIMITS.maxPointsInComment} and links to the rest in OneUptime.`,
      );
      // Once per point: the keys a review already suggested are remembered.
      expect(runner).toContain("return !posted.includes(point.key);");
      expect(sensitive).toContain(
        "Each point whose change fixes one line is also posted on that line, once, in the host's own review comments: on GitHub and GitLab as a suggestion its author can apply, and on Forgejo from version 18 too.",
      );
    });

    /*
     * Each host's own review comments (#10777): GitLab's suggestion block
     * names its line, Forgejo applies one from 18, Gitea none - there the
     * change is a diff - and a line a host refuses stays in the comment.
     */
    it("posts each one-line change on its line in each host's own words, and keeps a refused one in the comment", () => {
      const composer: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewComposer.ts",
        ),
      );
      const host: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewHost.ts",
        ),
      );
      const forgejo: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/CodeHost/ForgejoApi.ts",
        ),
      );

      expect(composer).toContain('? "suggestion:-0+0"');
      expect(host).toContain("createMergeRequestDiffDiscussion(");
      expect(host).toContain("forgejo.createPullRequestReview(");
      expect(forgejo).toContain(
        "export const FORGEJO_SUGGESTIONS_VERSION: number = 18;",
      );
      expect(sensitive).toContain(
        "Gitea and older versions of Forgejo cannot apply a suggestion, so there the change is posted on its line as a diff.",
      );
      expect(sensitive).toContain(
        "A line the host will not take, such as one a later push moved, keeps its change in the comment alone.",
      );
    });

    // Exceptions are telemetry too (#10778), and a field's name is no value.
    it("reads an exception's message and an error tracker's report as telemetry", () => {
      const rules: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/SensitiveData/TelemetryWriteRules.ts",
        ),
      );

      expect(Object.values(SensitiveDataSink)).toContain("Exception");
      expect(rules).toContain('"captureexception",');
      expect(rules).toContain('"recordexception",');
      expect(rules).toContain('"errorf",');
      expect(flat(kinds[0]!.join(" "))).toContain(
        "an exception's message, an error tracker's report or a prompt sent to an LLM",
      );
      expect(flat(kinds[0]!.join(" "))).toContain(
        "and nor does a message that names only the field it is about, such as `email is required`.",
      );
    });

    /*
     * A recorded session's user is telemetry too (#11395): each session
     * recorder and product analytics tool the docs name is one the rules
     * read, an opaque id is no point, and a front end's points are told
     * what its RUM application's session replays held.
     */
    it("reads who a recorded session's user is, by each tool it names, and tells a front end's code apart", () => {
      const rules: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/SensitiveData/TelemetryWriteRules.ts",
        ),
      );
      const scope: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewScope.ts",
        ),
      );
      const sensitiveData: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewSensitiveData.ts",
        ),
      );
      const row: string = flat(kinds[0]!.join(" "));

      expect(Object.values(SensitiveDataSink)).toContain("Session");
      expect(row).toContain(
        "OneUptime's [session recorder](/docs/telemetry/session-replay#identify-your-users), LogRocket, FullStory, PostHog, Datadog RUM, OpenReplay, Hotjar, Smartlook, Mixpanel, Amplitude and Heap, each called as its own documentation calls it (`identify()`, `setUser()`, `setUserId()`)",
      );

      // Each tool the docs name is a receiver the rules read.
      for (const receiver of [
        "oneuptimereplay",
        "logrocket",
        "fs",
        "posthog",
        "datadogrum",
        "tracker",
        "hotjar",
        "smartlook",
        "mixpanel",
        "amplitude",
        "heap",
      ]) {
        expect(rules).toContain(`"${receiver}",`);
      }

      for (const method of ["identify", "setuser", "setuserid"]) {
        expect(rules).toContain(`"${method}",`);
      }

      expect(row).toContain(
        "Nor does a session identified or tagged by an opaque id, such as the user's id or a hash of their email.",
      );

      // A session's tags too (#11458): setTags() and addTag(), on OneUptime's recorder alone.
      expect(row).toContain(
        "So are the tags it gives a session of OneUptime's recorder (`setTags()`, `addTag()`, or the same pushed onto its command queue), which everyone who can list sessions reads.",
      );
      expect(rules).toContain(
        'const SESSION_TAG_METHODS: ReadonlySet<string> = new Set<string>([ "settags", "addtag", ]);',
      );

      // A front end's points: its RUM application's session replays.
      expect(sensitiveData).toContain(
        "[SensitiveDataSink.Session]: [DataStoreKind.TelemetrySessionReplays],",
      );
      expect(sensitive).toContain(
        "For a web or mobile app's code it is where the app's [RUM application](/docs/data-security/telemetry) held it in its session replays: in its browser logs for a log, its browser spans for a span, its sessions' users for who a session is, and its sessions' tags for a session's tags.",
      );
      // A tag's point is told what the sessions' tags held, a user's what their users did.
      expect(sensitiveData).toContain("getRumSessionPart(");
      // How the repository's application is found, and its code told apart.
      expect(scope).toContain(
        "export async function findRumApplicationsOfRepository(",
      );
      expect(sensitive).toContain(
        `A RUM application's code is in the repository when its ${bold("App Identifier")} names the repository or a service the repository serves, or when the repository is the project's only one.`,
      );

      for (const extension of ["go", "py", "rb"]) {
        expect(scope).toContain(`"${extension}",`);
      }

      expect(sensitive).toContain(
        "A changed file is taken for that code unless OneUptime knows it is not: it is outside the application's folder, when OneUptime knows where its code is, or written in a language only a server runs, such as Go, Python or Ruby.",
      );
    });

    // A migration's table (#10779): only in a private repository.
    it("says what Data Security knows of a migration's table in a private repository alone", () => {
      const runner: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewRunner.ts",
        ),
      );
      const sensitiveData: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewSensitiveData.ts",
        ),
      );

      expect(runner).toContain(
        "return (await isRepositoryPublic()) === false;",
      );
      expect(sensitiveData).toContain("(await data.isRepositoryPrivate())");
      expect(sensitive).toContain(
        "For a migration, and only in a private repository, it names the data store the table is in and what that store holds",
      );
      expect(sensitive).toContain(
        "a public repository's review never looks it up.",
      );
    });

    it("has OneUptime AI word the points, never add one or drop one that fails the check, and never read production", () => {
      const read: string = flat(
        readRepoFile(
          "Common/Server/Utils/AI/DataSecurity/PullRequestLeakReview.ts",
        ),
      );
      const runner: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewRunner.ts",
        ),
      );

      expect(read).toContain("DataSecurityAiCall.ask(");
      expect(runner).toContain("data.update.aiReadsToday = readsToday + 1;");
      expect(sensitive).toContain(
        "It never adds a point no rule found, and never leaves out one that fails the check.",
      );
      expect(sensitive).toContain(
        "and never what production holds (see [OneUptime AI in Data Security](/docs/data-security/ai)).",
      );
      expect(sensitive).toContain(
        `It reads with the same LLM provider as ${bold("What to watch")}, within the same daily reads: a review that reads both is one read.`,
      );
    });

    it("says what production knows only where it may be read", () => {
      expect(SENSITIVE_DATA_LIMITS.heldBeforeDays).toBe(7);
      expect(sensitive).toContain(
        `where the service's telemetry held the same kind of data in the last ${SENSITIVE_DATA_LIMITS.heldBeforeDays} days`,
      );
      expect(
        ProductionReviewUtil.getSensitiveDataPosting({
          content: undefined,
          isPublic: false,
        }),
      ).toBe(SensitiveDataPosting.Full);
      expect(sensitive).toContain(
        "That is said only in a private repository's comment, and in Code only to those who may read Data Security's findings",
      );
      expect(sensitive).toContain(
        `A store marked ${bold("Public By Design")} makes no point for being public.`,
      );
    });

    it("fails the check only behind the repository's switch, off by default, and sets a commit status elsewhere only while it is on", () => {
      const copy: string = flat(
        dashboardSource("Components/Code/CodeProductionReviewCopy.ts"),
      );
      const settings: string = flat(
        dashboardSource("Pages/Code/Repository/Settings.tsx"),
      );
      const model: string = flat(
        readRepoFile("Common/Models/DatabaseModels/CodeRepository.ts"),
      );
      const runner: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewRunner.ts",
        ),
      );
      const composer: string = flat(
        readRepoFile(
          "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewComposer.ts",
        ),
      );

      expect(copy).toContain(
        'failOnLeakCardTitle: translationKey("Sensitive Data Check"),',
      );
      expect(copy).toContain(
        'failOnLeakSwitchTitle: translationKey("Fail the Check on a Leak"),',
      );
      expect(
        isUnderMoreSettings(
          settings,
          'column="isProductionReviewFailOnLeakEnabled"',
        ),
      ).toBe(true);
      // Off until a repository turns it on: no default, read as "=== true".
      expect(model).toContain(
        "public isProductionReviewFailOnLeakEnabled?: boolean = undefined;",
      );
      expect(runner).toContain(
        "data.repository.isProductionReviewFailOnLeakEnabled !== true ||",
      );
      expect(composer).toContain(
        'sensitiveDataFails: "Sensitive data in these changes fails this check",',
      );
      expect(sensitive).toContain(
        `A leak leaves the check neutral, unless the repository turns on ${bold("Fail the Check on a Leak")}, under ${bold("Sensitive Data Check")} in ${bold("More settings")} on its ${bold("Settings")} page; it is off by default.`,
      );
      expect(sensitive).toContain(
        `While it is on, the check fails, titled ${bold("Sensitive data in these changes fails this check")}`,
      );
      expect(sensitive).toContain(
        `GitLab, Forgejo and Gitea have no checks: while the switch is on, a review there sets a commit status, ${bold("OneUptime production review")}, success or failed, which a branch rule can require.`,
      );
    });

    it("counts each leak on AI Results, under the card's own name", () => {
      const results: string = flat(
        dashboardSource("Components/AI/Results/AiResultsData.ts"),
      );

      expect(results).toContain(
        'translationKey( "Leaks Caught Before Merge", )',
      );
      expect(sensitive).toContain(
        `on ${bold("Leaks Caught Before Merge")} in ${bold("Project Settings → AI → AI Results")}`,
      );
    });
  });

  it("is on for repositories connected from now on, and off for those connected before it", () => {
    const service: string = flat(
      readRepoFile("Common/Server/Services/CodeRepositoryService.ts"),
    );
    // A GitLab, Forgejo or Gitea connection turns it on where the host has pull requests.
    const connector: string = flat(
      readRepoFile(
        "Common/Server/Utils/CodeRepository/CodeHost/CodeRepositoryConnector.ts",
      ),
    );
    const model: string = flat(
      readRepoFile("Common/Models/DatabaseModels/CodeRepository.ts"),
    );

    expect(service).toContain("isProductionReviewEnabled: true,");
    expect(connector).toContain(
      "row.isProductionReviewEnabled = CodeHost.can(",
    );
    expect(model).toContain(
      "public isProductionReviewEnabled?: boolean = undefined;",
    );
    expect(section).toContain(
      "The switch is on for the repositories connected from now on, through the GitHub App or a GitLab, Forgejo or Gitea connection. A repository connected before it existed keeps it off until you turn it on.",
    );
  });

  it("the GitHub App page names the command and sends people to this section", () => {
    const app: string = flat(englishPage(GITHUB_APP));

    expect(app).toContain(
      "| `@oneuptime production review` | Reviews the pull request against production now, whoever opened it",
    );
    expect(app).toContain(
      `turn on ${bold("Review Pull Requests Against Production")} in the repository's settings: see [Production review of pull requests](/docs/ai/ai-agent#production-review-of-pull-requests).`,
    );
  });
});

/*
 * WHY ONEUPTIME AI FOUND NO FIX, OR STOPPED (#6522): the part of What
 * auto-remediation did that says how the Remediation step explains a fix
 * that found no safe fix (#6436), and Try again on one that stopped
 * (#6487). Its words are the card's own, read from the Dashboard's source,
 * and its refusals are the server's, so the page cannot drift from the
 * card. AiDocsTranslations holds every language to the English lines.
 */
describe("AI SRE: a fix that found no safe fix, or stopped", () => {
  const HEADING: string = "### Why OneUptime AI found no fix, or stopped";

  function part(): string {
    return flat(englishSection(AI_SRE, HEADING));
  }

  it("sits under What auto-remediation did, right before Before you approve a fix", () => {
    const lines: Array<string> = englishPage(AI_SRE).split("\n");
    const at: number = lines.indexOf(HEADING);
    const section: number = lines.lastIndexOf(
      "## What auto-remediation did",
      at,
    );

    expect(at).toBeGreaterThan(0);
    expect(section).toBeGreaterThan(0);
    expect(
      lines.slice(section + 1, at).some((line: string): boolean => {
        return line.startsWith("## ");
      }),
    ).toBe(false);
    expect(
      lines.slice(at + 1).find((line: string): boolean => {
        return line.startsWith("#");
      }),
    ).toBe("### Before you approve a fix");
  });

  it("names the plan step and what opens under it in the card's own words, in the card's order", () => {
    const words: string = part();

    for (const label of [
      REMEDIATION_FIX_STEP_COPY.noSafeFix,
      REMEDIATION_FIX_STEP_COPY.noRunbook,
      REMEDIATION_ROUND_COPY.showFullReasoning,
      REMEDIATION_ROUND_COPY.ruledOutHeading,
      REMEDIATION_ROUND_COPY.checksHeading,
      REMEDIATION_ROUND_COPY.unfinishedFix,
      REMEDIATION_ROUND_COPY.unfinishedRunbook,
      REMEDIATION_STEP_STATUS_TEXT.didNotFinish,
    ]) {
      expect({ label, named: words.includes(bold(label)) }).toEqual({
        label,
        named: true,
      });
    }

    // The fixes it ruled out come before what it checked, as on the card.
    expect(
      words.indexOf(bold(REMEDIATION_ROUND_COPY.ruledOutHeading)),
    ).toBeLessThan(words.indexOf(bold(REMEDIATION_ROUND_COPY.checksHeading)));
    expect(
      flat(
        dashboardSource(
          "Components/AutoRemediation/RemediationRoundDetails.tsx",
        ),
      ),
    ).toContain(
      "{ruledOutFixes.length > 0 ? ( <RuledOutFixList fixes={ruledOutFixes} /> ) : ( <></> )} {round && (round.checks.length > 0 || round.otherCheckCount > 0) ? (",
    );
  });

  it("says that nothing ran and nobody was asked, in the step's words", () => {
    const sentence: string = REMEDIATION_ROUND_COPY.nothingAskedNoFix;

    expect(sentence).toBe(
      "No fix ran, and nobody was asked to approve one: OneUptime AI asks for approval only when it proposes a fix.",
    );
    expect(part()).toContain(
      `the step says that no fix ran and nobody was asked to approve one: ${sentence.slice(sentence.indexOf(": ") + 2)}`,
    );
  });

  it("says the failure notice's Details and Try again as the card draws them, and who may press it", () => {
    const notice: string = dashboardSource(
      "Components/AI/AiRunFailureNotice.tsx",
    );
    const button: string = dashboardSource(
      "Components/AI/AiRunTryAgainButton.tsx",
    );

    expect(notice).toContain('translator.translateText("Details")');
    expect(button).toContain('props.label || "Try again"');
    expect(part()).toContain(
      `the provider's own error under ${bold("Details")}`,
    );
    expect(part()).toContain(
      `${bold("Try again")} starts the fix again with a new run, for anyone who may edit the incident or alert.`,
    );
    // Who may: who may edit the incident or alert, as the server checks it.
    expect(
      readRepoFile("Common/Server/Utils/AutoRemediation/RemediationRound.ts"),
    ).toContain("await IncidentService.findOneUpdatableById({");
  });

  it("says What it checked lists the reads of the project's MCP servers too, as the round's read lists them", () => {
    const round: string = readRepoFile(
      "Common/Server/Utils/AutoRemediation/RemediationRound.ts",
    );

    expect(part()).toContain(
      "each command it ran on the cluster or resource and each tool of the project's MCP servers it read with, with why, when and how it went, and how many times it queried the project's telemetry besides.",
    );
    expect(flat(round)).toContain(
      "const CHECK_TOOL_NAMES: ReadonlyArray<string> = [ ...COMMAND_CHECK_TOOL_NAMES, CALL_MCP_TOOL_TOOL_NAME, ];",
    );
  });

  /*
   * Every refusal of a round's Try again (RemediationRoundTryAgainRefusal)
   * a person can meet once it is offered, each said on the page. A fix no
   * AI run worked out offers no Try again (NoRound), and a queue that took
   * nothing for no reason it could name (NotStarted) says to try again in a
   * few minutes, as any failure does.
   */
  it("lists every reason Try again is refused, from the server's refusals and its limit", () => {
    const words: string = part();
    const limit: { perUserLimit: number; windowSeconds: number } =
      AutoRemediationRoundRateLimit.getConfig(
        AutoRemediationRoundRateLimitBucket.TryAgain,
      );
    const said: Record<RemediationRoundTryAgainRefusal, string | null> = {
      [RemediationRoundTryAgainRefusal.NoRound]: null,
      [RemediationRoundTryAgainRefusal.NotStarted]: null,
      [RemediationRoundTryAgainRefusal.PartlyApplied]:
        "- when the fix made a change before it stopped, since starting it again could make the same change twice: check what it changed, then finish the fix yourself;",
      [RemediationRoundTryAgainRefusal.StillWorking]:
        "- while the fix is still working, or once it has finished;",
      [RemediationRoundTryAgainRefusal.Finished]:
        "- while the fix is still working, or once it has finished;",
      [RemediationRoundTryAgainRefusal.IncidentResolved]:
        "- when the incident or alert is resolved;",
      [RemediationRoundTryAgainRefusal.AlertResolved]:
        "- when the incident or alert is resolved;",
      [RemediationRoundTryAgainRefusal.AiOff]: "- when AI is off,",
      [RemediationRoundTryAgainRefusal.NoProvider]:
        "the project has no LLM provider,",
      [RemediationRoundTryAgainRefusal.CreditsUsedUp]:
        "its AI credits are used up",
      [RemediationRoundTryAgainRefusal.LimitReached]:
        "or it reached a daily AI limit;",
      [RemediationRoundTryAgainRefusal.IncidentTokenLimitPaused]:
        "or it reached a daily AI limit;",
      [RemediationRoundTryAgainRefusal.IncidentTokenLimitUsedUp]:
        "or it reached a daily AI limit;",
      [RemediationRoundTryAgainRefusal.AlertTokenLimitPaused]:
        "or it reached a daily AI limit;",
      [RemediationRoundTryAgainRefusal.AlertTokenLimitUsedUp]:
        "or it reached a daily AI limit;",
      [RemediationRoundTryAgainRefusal.AlreadyStarted]:
        "- when someone else has just pressed it,",
      [RemediationRoundTryAgainRefusal.TooManyTries]: `or you have pressed Try again ${limit.perUserLimit} times in ${limit.windowSeconds / 60} minutes.`,
    };

    expect(Object.keys(said).sort()).toEqual(
      Object.values(RemediationRoundTryAgainRefusal).sort(),
    );

    for (const [refusal, phrase] of Object.entries(said)) {
      if (phrase === null) {
        continue;
      }

      expect({ refusal, said: words.includes(phrase) }).toEqual({
        refusal,
        said: true,
      });
    }

    // The server's own reason for refusing a fix that made a change.
    expect(
      REMEDIATION_ROUND_TRY_AGAIN_REFUSALS[
        RemediationRoundTryAgainRefusal.PartlyApplied
      ],
    ).toContain(
      "that could make the same change twice. Check what it changed, then finish the fix yourself.",
    );
  });
});
