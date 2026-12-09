import FixLlmQualityTaskHandler from "../../TaskHandlers/FixLlmQualityTaskHandler";
import {
  TaskContext,
  TaskResult,
} from "../../TaskHandlers/TaskHandlerInterface";
import BackendAPI, {
  CodeRepositoryInfo,
  SubjectTaskDetails,
} from "../../Utils/BackendAPI";
import * as RunnerConfig from "../../Config";
import PullRequestOpener from "../../Utils/PullRequestOpener";
import RepositoryManager from "../../Utils/RepositoryManager";
import ReproductionVerification, {
  ReproductionSubject,
} from "../../Utils/ReproductionVerification";
import TaskLogger from "../../Utils/TaskLogger";
import WorkspaceManager from "../../Utils/WorkspaceManager";
import { CodeAgentFactory } from "../../CodeAgents/Index";
import {
  CodeAgent,
  CodeAgentResult,
  CodeAgentTask,
} from "../../CodeAgents/CodeAgentInterface";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import {
  LlmQualityFailureMode,
  LlmQualityFixCategory,
  LlmQualityFixTaskContext,
} from "Common/Types/AI/CodeFixTaskContext";
import FixReproductionStatus, {
  FixReproductionEvidence,
} from "Common/Types/AI/FixReproductionStatus";
import ObjectID from "Common/Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

interface HandlerSeam {
  buildPrompt: (
    details: SubjectTaskDetails,
    servicePathInRepository: string | null,
  ) => string;
  getPrompt: (
    details: SubjectTaskDetails,
    servicePathInRepository: string | null,
  ) => string;
  buildPullRequestBody: (
    details: SubjectTaskDetails,
    agentSummary: string,
  ) => string;
  buildPullRequestTitle: (details: SubjectTaskDetails) => string;
  buildCommitMessage: (details: SubjectTaskDetails) => string;
  usesProductionTelemetry: boolean;
  usesReproductionVerification: boolean;
  reproductionSubject: ReproductionSubject;
}

const REPO: CodeRepositoryInfo = {
  id: "13210000-0000-4000-8000-0000000000aa",
  name: "support-copilot",
  repositoryHostedAt: "GitHub",
  organizationName: "acme",
  repositoryName: "support-copilot",
  mainBranchName: "main",
  setupCommand: null,
  buildCommand: null,
  testCommand: null,
  servicePathInRepository: "services/copilot",
  gitHubAppInstallationId: "123456",
};

function badAnswerFix(
  overrides: Partial<LlmQualityFixTaskContext> = {},
): LlmQualityFixTaskContext {
  return {
    title: "Fix LLM bad-answer spike (CutOff) for chat on gpt-4o",
    request:
      "Synthesize deterministic golden eval regression tests and increase max_tokens for chat on gpt-4o.",
    primaryFailureMode: LlmQualityFailureMode.BadAnswerSpike,
    serviceId: "33333333-3333-4333-8333-333333333333",
    serviceName: "support-copilot",
    model: "gpt-4o",
    operationName: "chat",
    provider: "openai",
    primaryInsightId: "55555555-5555-4555-8555-555555555551",
    insightIds: ["55555555-5555-4555-8555-555555555551"],
    clusters: [
      {
        clusterId: "llm-cluster:bad-answer:abc123456789",
        failureMode: LlmQualityFailureMode.BadAnswerSpike,
        insightType: "LlmBadAnswerSpike",
        model: "gpt-4o",
        operationName: "chat",
        provider: "openai",
        callCount: 120,
        badAnswerCount: 30,
        badAnswerRatePercent: 25,
        baselineBadAnswerRatePercent: 3,
        topIssue: "CutOff",
        finishReasons: [{ reason: "length", count: 25 }],
        evalNotes: ["JSON answer truncated before closing brace"],
        recommendedFixCategories: [
          LlmQualityFixCategory.MaxTokensAdjustment,
          LlmQualityFixCategory.PromptRefinement,
          LlmQualityFixCategory.OutputValidation,
        ],
      },
    ],
    recommendedFixCategories: [
      LlmQualityFixCategory.MaxTokensAdjustment,
      LlmQualityFixCategory.PromptRefinement,
      LlmQualityFixCategory.OutputValidation,
    ],
    targetPaths: ["services/copilot/src/prompts/chatPrompt.ts"],
    evalFrameworkHint: "jest",
    insightUrl:
      "https://oneuptime.example/dashboard/p/ai/insights/55555555-5555-4555-8555-555555555551",
    privacyRedacted: true,
    ...overrides,
  };
}

function toolLoopFix(): LlmQualityFixTaskContext {
  return {
    title: "Fix agent tool loop on lookup_invoice and add golden eval test",
    request:
      "Fix tool schema ambiguity on lookup_invoice and add a loop circuit-breaker.",
    primaryFailureMode: LlmQualityFailureMode.ToolLoop,
    serviceId: "33333333-3333-4333-8333-333333333333",
    serviceName: "support-copilot",
    agentName: "billing-agent",
    model: "claude-sonnet-4",
    provider: "anthropic",
    clusters: [
      {
        clusterId: "llm-cluster:tool-loop:def123456789",
        failureMode: LlmQualityFailureMode.ToolLoop,
        insightType: "LlmToolLoop",
        agentName: "billing-agent",
        model: "claude-sonnet-4",
        provider: "anthropic",
        callCount: 48,
        toolLoopMode: "both",
        loopedToolName: "lookup_invoice",
        loopedSignatureHash: "sig:deadbeef12345678",
        maxConsecutiveRepeats: 6,
        maxRepeatedCallsInConversation: 7,
        affectedConversationCount: 9,
        recentAvgTurnsPerConversation: 12.4,
        baselineAvgTurnsPerConversation: 4.1,
        toolErrorCategories: [
          "SCHEMA_VALIDATION_ERROR: invoice_date must be ISO-8601",
        ],
        recommendedFixCategories: [
          LlmQualityFixCategory.ToolSchemaFix,
          LlmQualityFixCategory.LoopCircuitBreaker,
          LlmQualityFixCategory.PromptRefinement,
        ],
      },
    ],
    recommendedFixCategories: [
      LlmQualityFixCategory.ToolSchemaFix,
      LlmQualityFixCategory.LoopCircuitBreaker,
      LlmQualityFixCategory.PromptRefinement,
    ],
    targetPaths: ["services/copilot/src/tools/lookupInvoice.ts"],
    privacyRedacted: true,
  };
}

function costRegressionFix(): LlmQualityFixTaskContext {
  return {
    title:
      "Fix LLM cost/token regression for summarize_ticket on gpt-4o and add golden eval test",
    request:
      "Trim bloated prompt context and route summarize_ticket to a lower-cost model tier.",
    primaryFailureMode: LlmQualityFailureMode.CostRegression,
    serviceId: "33333333-3333-4333-8333-333333333333",
    serviceName: "support-copilot",
    model: "gpt-4o",
    operationName: "summarize_ticket",
    provider: "openai",
    clusters: [
      {
        clusterId: "llm-cluster:cost:9876543210ab",
        failureMode: LlmQualityFailureMode.CostRegression,
        insightType: "LlmCostRegression",
        model: "gpt-4o",
        operationName: "summarize_ticket",
        provider: "openai",
        callCount: 200,
        regressionDriver: "cost_per_call",
        recentAvgCostPerCallUsd: 0.08,
        baselineAvgCostPerCallUsd: 0.03,
        recentAvgTokensPerCall: 4800,
        baselineAvgTokensPerCall: 1800,
        estimatedDailyCostIncreaseUsd: 240,
        recommendedFixCategories: [
          LlmQualityFixCategory.PromptRefinement,
          LlmQualityFixCategory.MaxTokensAdjustment,
          LlmQualityFixCategory.ModelRouting,
        ],
      },
    ],
    recommendedFixCategories: [
      LlmQualityFixCategory.PromptRefinement,
      LlmQualityFixCategory.MaxTokensAdjustment,
      LlmQualityFixCategory.ModelRouting,
    ],
    privacyRedacted: true,
  };
}

function makeDetails(
  fix: LlmQualityFixTaskContext,
  overrides: Partial<SubjectTaskDetails> = {},
): SubjectTaskDetails {
  return {
    subjectType: "service",
    subjectTitle: fix.title,
    analysisMarkdown: fix.request,
    serviceName: fix.serviceName || null,
    subjectIsPrivate: false,
    repositories: [REPO],
    resolutionError: null,
    traceId: null,
    performanceFindings: [],
    spanSummaries: [],
    llmQualityFix: fix,
    ...overrides,
  };
}

function buildExecutionContext(details: SubjectTaskDetails): {
  context: TaskContext;
  recordPullRequestMock: Mock<() => Promise<string>>;
} {
  const recordPullRequestMock: Mock<() => Promise<string>> = jest.fn(
    async () => {
      return "pr-record-id";
    },
  );
  const backendAPI: BackendAPI = {
    getSubjectTaskDetails: jest.fn(async () => {
      return details;
    }),
    getRepositoryToken: jest.fn(async () => {
      return {
        token: ["ghs", "test", "token", "123456"].join("_"),
        expiresAt: new Date(Date.now() + 3600_000),
        repositoryUrl: "https://github.com/acme/support-copilot.git",
        organizationName: "acme",
        repositoryName: "support-copilot",
      };
    }),
    recordPullRequest: recordPullRequestMock,
    getRunnerAgentLimits: jest.fn(async () => {
      return undefined;
    }),
  } as unknown as BackendAPI;

  const context: TaskContext = {
    taskId: ObjectID.generate(),
    projectId: ObjectID.generate(),
    taskType: CodeFixTaskType.FixLlmQuality,
    logger: {
      info: jest.fn(async () => {}),
      debug: jest.fn(async () => {}),
      warning: jest.fn(async () => {}),
      error: jest.fn(async () => {}),
      flush: jest.fn(async () => {}),
      logProcessOutput: jest.fn(),
    } as unknown as TaskLogger,
    backendAPI,
    startedAt: new Date(0),
  };

  return { context, recordPullRequestMock };
}

describe("FixLlmQualityTaskHandler", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers under FixLlmQuality with production telemetry disabled and llm-quality reproduction verification enabled", () => {
    const handler: FixLlmQualityTaskHandler = new FixLlmQualityTaskHandler();
    const seam: HandlerSeam = handler as unknown as HandlerSeam;

    expect(handler.taskType).toBe(CodeFixTaskType.FixLlmQuality);
    expect(seam.usesProductionTelemetry).toBe(false);
    expect(seam.usesReproductionVerification).toBe(true);
    expect(seam.reproductionSubject).toBe("llm-quality");
  });

  test("builds prompt with golden-eval synthesis rules, strict privacy guardrails, and max_tokens guidance for BadAnswerSpike", () => {
    const handler: FixLlmQualityTaskHandler = new FixLlmQualityTaskHandler();
    const seam: HandlerSeam = handler as unknown as HandlerSeam;
    const prompt: string = seam.buildPrompt(
      makeDetails(badAnswerFix()),
      "services/copilot",
    );

    expect(prompt).toContain("services/copilot");
    expect(prompt).toContain(
      "Synthesize a deterministic golden eval regression test",
    );
    expect(prompt).toContain("Offline & deterministic");
    expect(prompt).toContain("NEVER require live external LLM API keys");
    expect(prompt).toContain("ZERO RAW USER DATA OR PII");
    expect(prompt).toContain("max_tokens");
    expect(prompt).toContain("length(25)");
    expect(prompt).toContain("DO NOT REGRESS LATENCY");
    expect(prompt).toContain("`jest`");
  });

  test("builds prompt with tool JSON schema and loop circuit-breaker guidance for ToolLoop", () => {
    const handler: FixLlmQualityTaskHandler = new FixLlmQualityTaskHandler();
    const seam: HandlerSeam = handler as unknown as HandlerSeam;
    const prompt: string = seam.buildPrompt(makeDetails(toolLoopFix()), null);

    expect(prompt).toContain("lookup_invoice");
    expect(prompt).toContain("sig:deadbeef12345678");
    expect(prompt).toContain("Tool Schema & Loop Circuit-Breaker Fixes");
    expect(prompt).toContain("SCHEMA_VALIDATION_ERROR");
    expect(prompt).toContain("loop circuit-breaker");
  });

  test("builds prompt with prompt-efficiency and model-routing guidance for CostRegression", () => {
    const handler: FixLlmQualityTaskHandler = new FixLlmQualityTaskHandler();
    const seam: HandlerSeam = handler as unknown as HandlerSeam;
    const prompt: string = seam.buildPrompt(
      makeDetails(costRegressionFix()),
      null,
    );

    expect(prompt).toContain("Prompt Efficiency & Model-Routing Fixes");
    expect(prompt).toContain("$0.0800/call");
    expect(prompt).toContain("4800 tok/call");
    expect(prompt).toContain("prompt caching");
    expect(prompt).toContain("cheaper model tier");
  });

  test("builds escaped PR body with failure cluster table, post-deploy verification guardrails, and review copy", () => {
    const handler: FixLlmQualityTaskHandler = new FixLlmQualityTaskHandler();
    const seam: HandlerSeam = handler as unknown as HandlerSeam;
    const body: string = seam.buildPullRequestBody(
      makeDetails(
        badAnswerFix({
          serviceName: "support|copilot [evil](https://bad.test)",
        }),
      ),
      "Added deterministic golden eval test and raised max_tokens from 512 to 1536.",
    );

    expect(body).toContain("### Privacy-Redacted Production Failure Clusters");
    expect(body).toContain("BadAnswerSpike");
    expect(body).toContain("MaxTokensAdjustment");
    expect(body).toContain("### Post-Deploy Verification Guardrails");
    expect(body).toContain("LLM p99 latency non-regression");
    expect(body).toContain("Service-wide side-effect safety");
    expect(body).toContain("review before merging");
    expect(body).toContain("Nothing is merged automatically.");
    expect(body).not.toContain("[evil](https://bad.test)");
  });

  test("forwards repository memoryBrief into CodeAgentTask.context, persists reproduction evidence, and opens PR", async () => {
    jest
      .spyOn(RunnerConfig, "runsProjectAuthoredCommands")
      .mockReturnValue(true);

    const details: SubjectTaskDetails = makeDetails(badAnswerFix(), {
      memoryBrief:
        "- [Testing] Run `npm test -- evals/` for deterministic prompt eval suites.",
    });
    const { context, recordPullRequestMock } = buildExecutionContext(details);
    const capturedTasks: Array<CodeAgentTask> = [];

    const redToGreenEvidence: FixReproductionEvidence = {
      status: FixReproductionStatus.VerifiedRedToGreen,
      reproductionTestFile:
        "services/copilot/tests/evals/chatCutoff.eval.test.ts",
      reproductionCommand: "npm test -- chatCutoff.eval.test.ts",
      redPhase: {
        confirmed: true,
        exitCode: 1,
        ranOnBaseCode: true,
        summary: "Failed as expected: output truncated at max_tokens=512",
      },
      greenPhase: {
        confirmed: true,
        exitCode: 0,
        summary: "Passed after raising max_tokens to 1536",
      },
    };

    const agent: CodeAgent = {
      name: "InHouse",
      initialize: jest.fn(async () => {}),
      executeTask: jest.fn(
        async (task: CodeAgentTask): Promise<CodeAgentResult> => {
          capturedTasks.push(task);
          return {
            success: true,
            filesModified: [
              "services/copilot/tests/evals/chatCutoff.eval.test.ts",
              "services/copilot/src/prompts/chatPrompt.ts",
            ],
            summary:
              "Added offline golden eval test for JSON truncation and raised max_tokens to 1536.",
            logs: [],
            reproductionEvidence: redToGreenEvidence,
          };
        },
      ),
      onProgress: jest.fn(),
      isAvailable: jest.fn(async () => {
        return true;
      }),
      abort: jest.fn(async () => {}),
      cleanup: jest.fn(async () => {}),
    } as unknown as CodeAgent;

    jest.spyOn(CodeAgentFactory, "createDefaultAgent").mockReturnValue(agent);
    jest
      .spyOn(ReproductionVerification, "finalizeAfterVerification")
      .mockResolvedValue(redToGreenEvidence);
    jest.spyOn(WorkspaceManager, "createWorkspace").mockResolvedValue({
      workspacePath: "/tmp/oneuptime-llm-eval-test",
      taskId: context.taskId.toString(),
      createdAt: new Date(0),
    });
    jest
      .spyOn(WorkspaceManager, "deleteWorkspace")
      .mockResolvedValue(undefined);
    jest
      .spyOn(RepositoryManager.prototype, "cloneRepository")
      .mockResolvedValue({
        repositoryPath: "/tmp/oneuptime-llm-eval-test/support-copilot",
        baseBranch: "main",
      } as never);
    const createBranchSpy: SpyInstance<
      typeof RepositoryManager.prototype.createBranch
    > = jest
      .spyOn(RepositoryManager.prototype, "createBranch")
      .mockResolvedValue(undefined);
    const addPathsSpy: SpyInstance<
      typeof RepositoryManager.prototype.addPaths
    > = jest
      .spyOn(RepositoryManager.prototype, "addPaths")
      .mockResolvedValue(undefined);
    jest
      .spyOn(RepositoryManager.prototype, "commitChanges")
      .mockResolvedValue("abc123def456" as never);
    jest
      .spyOn(RepositoryManager.prototype, "pushBranch")
      .mockResolvedValue(undefined);
    const openPrSpy: SpyInstance<typeof PullRequestOpener.prototype.open> = jest
      .spyOn(PullRequestOpener.prototype, "open")
      .mockResolvedValue({
        id: 101,
        number: 77,
        htmlUrl: "https://github.com/acme/support-copilot/pull/77",
        title: "fix(ai): Fix LLM bad-answer spike (CutOff) for chat on gpt-4o",
        state: "open",
      } as never);

    const handler: FixLlmQualityTaskHandler = new FixLlmQualityTaskHandler();
    const result: TaskResult = await handler.execute(context);

    expect(result.success).toBe(true);
    expect(result.pullRequestUrls).toEqual([
      "https://github.com/acme/support-copilot/pull/77",
    ]);
    expect(capturedTasks).toHaveLength(1);
    expect(capturedTasks[0]!.context).toContain("<repository-memory-brief>");
    expect(capturedTasks[0]!.context).toContain("npm test -- evals/");
    expect(capturedTasks[0]!.productionTelemetry).toBeUndefined();
    expect(capturedTasks[0]!.reproduceBeforeFixing).toBe(true);
    expect(capturedTasks[0]!.prompt).toContain("Reproduce before fixing");
    expect(capturedTasks[0]!.prompt).toContain(
      "deterministic offline golden eval regression test",
    );

    expect(createBranchSpy).toHaveBeenCalledWith(
      expect.any(String),
      expect.stringMatching(/^oneuptime-llm-eval-fix-/),
    );
    expect(addPathsSpy).toHaveBeenCalledWith(expect.any(String), [
      "services/copilot/tests/evals/chatCutoff.eval.test.ts",
      "services/copilot/src/prompts/chatPrompt.ts",
    ]);
    expect(openPrSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        body: expect.stringContaining("Post-Deploy Verification Guardrails"),
      }),
    );
    /*
     * Verifies reproductionEvidence is forwarded to BackendAPI.recordPullRequest
     * (which persists it into AIAgentTaskPullRequest.productionBaseline.reproduction).
     */
    expect(recordPullRequestMock).toHaveBeenCalledWith(
      expect.objectContaining({
        pullRequestNumber: 77,
        reproductionEvidence: redToGreenEvidence,
      }),
    );
  });

  test("returns error cleanly when no connected repository resolved", async () => {
    const details: SubjectTaskDetails = makeDetails(badAnswerFix(), {
      repositories: [],
      resolutionError: "No connected repository matched support-copilot.",
    });
    const { context } = buildExecutionContext(details);
    const handler: FixLlmQualityTaskHandler = new FixLlmQualityTaskHandler();
    const result: TaskResult = await handler.execute(context);

    expect(result.success).toBe(false);
    expect(result.message).toContain("No connected repository matched");
  });
});
