import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import Project from "../../../../Models/DatabaseModels/Project";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import AIAgentTaskPullRequestService from "../../../../Server/Services/AIAgentTaskPullRequestService";
import AIRunEventService from "../../../../Server/Services/AIRunEventService";
import AIRunService from "../../../../Server/Services/AIRunService";
import AIService from "../../../../Server/Services/AIService";
import CodeRepositoryService from "../../../../Server/Services/CodeRepositoryService";
import ProjectService from "../../../../Server/Services/ProjectService";
import CiFailureAutoRepair, {
  CiFailureAutoRepairExistingRunsSummary,
  CiFailureAutoRepairGateDecision,
  CiFailureAutoRepairGateInput,
  CiFailureAutoRepairOutcome,
  CiFailureAutoRepairResult,
  MAX_CI_REPAIR_ATTEMPTS,
} from "../../../../Server/Utils/AI/CodeFix/CiFailureAutoRepair";
import CiFailureLogSanitizer, {
  CI_LOG_TRUNCATION_BANNER,
  RedactedLogTailResult,
} from "../../../../Server/Utils/AI/CodeFix/CiFailureLogSanitizer";
import FixRunBudget from "../../../../Server/Utils/AI/CodeFix/FixRunBudget";
import CodeHostAccess, {
  CodeHostConnectionApi,
} from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostAccess";
import {
  CodeHostHttpRequest,
  CodeHostHttpResponse,
} from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostHttp";
import ForgejoApi, {
  ForgejoFailingStatusReport,
} from "../../../../Server/Utils/CodeRepository/CodeHost/ForgejoApi";
import GitLabApi, {
  GitLabFailingPipelineReport,
} from "../../../../Server/Utils/CodeRepository/CodeHost/GitLabApi";
import GitHubUtil, {
  GitHubFailingCheckDetail,
  GitHubFailingChecksReport,
  GitHubInstallationToken,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubConversation from "../../../../Server/Utils/CodeRepository/GitHub/GitHubConversation";
import GitHubInstallationBinding from "../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import GitHubRunReply, {
  GitHubOutcomeDelivery,
  GitHubOutcomeDeliveryStatus,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubRunReply";
import GitHubWebhookHandler, {
  GitHubWebhookHandlingResult,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubWebhookHandler";
import logger from "../../../../Server/Utils/Logger";
import McpEventBroadcaster from "../../../../Server/Utils/Mcp/McpEventBroadcaster";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import {
  CiFailureRepairTriggerSource,
  getCiFailureAutoRepairTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import CodeFixTaskType from "../../../../Types/AI/CodeFixTaskType";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import URL from "../../../../Types/API/URL";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import GitHubCommandType from "../../../../Types/CodeRepository/GitHubCommand";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import API from "../../../../Utils/API";

const HEAD_SHA_1: string = "1111111111111111111111111111111111111111";
const HEAD_SHA_2: string = "2222222222222222222222222222222222222222";
const INSTALLATION_ID: string = "424242";
const ORG: string = "acme";
const REPO: string = "checkout";

function baseGateInput(
  overrides?: Partial<CiFailureAutoRepairGateInput>,
): CiFailureAutoRepairGateInput {
  return {
    projectEnableAi: true,
    projectHasAutoFixOptIn: true,
    repositoryHostedAt: CodeRepositoryType.GitHub,
    isGitHubCommandsEnabled: true,
    maxOpenFixPullRequests: 5,
    pullRequestState: PullRequestState.Open,
    isOneUptimeAuthored: true,
    headRefName: "oneuptime/fix-null-check",
    baseRefName: "main",
    originatingTaskType: CodeFixTaskType.FixException,
    priorRepairAttempts: 0,
    hasActiveRepairRun: false,
    alreadyAttemptedHeadSha: false,
    dailyBudgetAllowed: true,
    projectDailyAiLimitReached: false,
    ...overrides,
  };
}

describe("CiFailureLogSanitizer", () => {
  test("strips ANSI escape codes, GitLab section markers, and control characters", () => {
    const raw: string =
      "\u001b[31mFAIL\u001b[0m src/checkout.test.ts\r\nsection_start:1700000000:step_script\r\u001b]0;title\u0007Expected true\u0000 to be false\nsection_end:1700000001:step_script";

    const stripped: string =
      CiFailureLogSanitizer.stripAnsiAndControlSequences(raw);

    expect(stripped).not.toContain("\u001b");
    expect(stripped).not.toContain("section_start");
    expect(stripped).not.toContain("section_end");
    expect(stripped).not.toContain("\u0000");
    expect(stripped).toContain("FAIL src/checkout.test.ts");
    expect(stripped).toContain("Expected true to be false");
  });

  test("redacts GitHub, GitLab, AWS, npm, sk-*, Bearer, JWT, PEM, URL auth, email, and IP secrets", () => {
    const raw: string = [
      "Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature12345",
      "GITHUB_TOKEN=ghp_1234567890abcdefghijklmnopqrstuvwxyz1234",
      "GITLAB_TOKEN=glpat-AbCdEf1234567890xyz",
      "AWS_KEY=AKIAIOSFODNN7EXAMPLE",
      "OPENAI=sk-proj-abcdefghijklmnopqrstuvwxyz123456",
      "NPM_TOKEN=npm_abcdefghijklmnopqrstuvwxyz123456",
      "DB=postgres://admin:supersecretpass@db.internal:5432/app",
      "Contact: alice@example.com from 203.0.113.42",
      "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAtestkeymaterial\n-----END RSA PRIVATE KEY-----",
      "TypeError: Cannot read properties of undefined (reading 'id')",
    ].join("\n");

    const redacted: string = CiFailureLogSanitizer.redactText(raw);

    expect(redacted).not.toContain("ghp_1234567890");
    expect(redacted).not.toContain("glpat-AbCdEf");
    expect(redacted).not.toContain("AKIAIOSFODNN7EXAMPLE");
    expect(redacted).not.toContain("sk-proj-abcdef");
    expect(redacted).not.toContain("npm_abcdef");
    expect(redacted).not.toContain("supersecretpass");
    expect(redacted).not.toContain("alice@example.com");
    expect(redacted).not.toContain("203.0.113.42");
    expect(redacted).not.toContain("MIIEpAIBAAKCAQEAtestkeymaterial");
    expect(redacted).not.toContain("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9");
    expect(redacted).toContain(
      "TypeError: Cannot read properties of undefined (reading 'id')",
    );
  });

  test("scrubs an orphan private key tail when raw slicing cut off the BEGIN line", () => {
    const raw: string =
      "MIIEpAIBAAKCAQEAkeymaterial\n-----END PRIVATE KEY-----\nFAIL src/cart.test.ts: expected 1 to equal 2";

    const redacted: string = CiFailureLogSanitizer.redactText(raw);

    expect(redacted).not.toContain("MIIEpAIBAAKCAQEAkeymaterial");
    expect(redacted).toContain("FAIL src/cart.test.ts: expected 1 to equal 2");
  });

  test("truncates to tail lines and characters with truncation banner while preserving recent errors", () => {
    const lines: Array<string> = [];
    for (let i: number = 1; i <= 200; i++) {
      lines.push(`line ${i}: running test suite step ${i}`);
    }
    lines.push(
      "ERROR: src/index.ts(42,5): error TS2322: Type 'string' is not assignable to type 'number'.",
    );

    const result: RedactedLogTailResult =
      CiFailureLogSanitizer.extractRedactedLogTail(lines.join("\n"), {
        maxLines: 20,
        maxChars: 1200,
      });

    expect(result.truncated).toBe(true);
    expect(result.text.startsWith(CI_LOG_TRUNCATION_BANNER)).toBe(true);
    expect(result.text.length).toBeLessThanOrEqual(1200);
    expect(result.text).toContain("error TS2322");
    expect(result.text).not.toContain("line 1:");
  });

  test("redacts secrets BEFORE taking final character tail so no secret fragment survives truncation", () => {
    const padding: string = "a".repeat(300);
    const raw: string = `${padding}\nsecret_token=ghp_SuperSecretTokenValue1234567890abcdef\nerror: lint failed at line 9`;

    const result: RedactedLogTailResult =
      CiFailureLogSanitizer.extractRedactedLogTail(raw, {
        maxChars: 220,
        maxLines: 10,
      });

    expect(result.text).not.toContain("SuperSecretTokenValue");
    expect(result.text).toContain("error: lint failed at line 9");
  });

  test("formatFailureSummary caps total length and redacts every section", () => {
    const summary: string = CiFailureLogSanitizer.formatFailureSummary(
      [
        {
          title:
            "Job: lint (token=ghp_1234567890abcdefghijklmnopqrstuvwxyz1234)",
          body: "src/foo.ts:10 unused variable\n".repeat(40),
        },
        {
          title: "Job: test",
          body: "FAIL test/bar.test.ts",
        },
      ],
      350,
    );

    expect(summary.length).toBeLessThanOrEqual(350);
    expect(summary).not.toContain("ghp_1234567890");
    expect(summary).toContain("… [truncated]");
  });
});

describe("GitHubUtil failing check & job log readers", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("isAllowedActionsLogRedirectUrl accepts GitHub / Azure Blob HTTPS hosts and rejects others", () => {
    expect(
      GitHubUtil.isAllowedActionsLogRedirectUrl(
        "https://pipelines.actions.githubusercontent.com/abc/logs?sig=123",
      ),
    ).toBe(true);
    expect(
      GitHubUtil.isAllowedActionsLogRedirectUrl(
        "https://productionresultssa0.blob.core.windows.net/actions-results/log.txt",
      ),
    ).toBe(true);
    expect(
      GitHubUtil.isAllowedActionsLogRedirectUrl(
        "http://pipelines.actions.githubusercontent.com/log.txt",
      ),
    ).toBe(false);
    expect(
      GitHubUtil.isAllowedActionsLogRedirectUrl("https://evil.example.com/log"),
    ).toBe(false);
    expect(
      GitHubUtil.isAllowedActionsLogRedirectUrl(
        "https://user:pass@pipelines.actions.githubusercontent.com/log",
      ),
    ).toBe(false);
    expect(
      GitHubUtil.isAllowedActionsLogRedirectUrl(
        "http://169.254.169.254/latest",
      ),
    ).toBe(false);
    expect(GitHubUtil.isAllowedActionsLogRedirectUrl("not-a-url")).toBe(false);
  });

  test("extractFailingCheckRuns keeps completed failing checks, skips passing/cancelled/self-app, caps count", () => {
    const checks: JSONArray = [
      {
        id: 1,
        name: "lint",
        status: "completed",
        conclusion: "success",
        head_sha: HEAD_SHA_1,
      },
      {
        id: 2,
        name: "cancelled-job",
        status: "completed",
        conclusion: "cancelled",
        head_sha: HEAD_SHA_1,
      },
      {
        id: 3,
        name: "OneUptime Production Review",
        status: "completed",
        conclusion: "failure",
        head_sha: HEAD_SHA_1,
        app: { slug: "oneuptime" },
      },
      {
        id: 4,
        name: "typecheck",
        status: "completed",
        conclusion: "failure",
        head_sha: HEAD_SHA_1,
        app: { slug: "github-actions" },
        output: {
          title: "TS2322",
          summary:
            "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig123456",
        },
      },
      {
        id: 5,
        name: "unit-tests",
        status: "completed",
        conclusion: "failure",
        head_sha: HEAD_SHA_1,
      },
      {
        id: 6,
        name: "extra-job",
        status: "completed",
        conclusion: "failure",
        head_sha: HEAD_SHA_1,
      },
    ];

    const extracted: Array<GitHubFailingCheckDetail> =
      GitHubUtil.extractFailingCheckRuns(checks, {
        maxChecks: 2,
        excludeAppSlug: "oneuptime",
      });

    expect(
      extracted.map((c: GitHubFailingCheckDetail) => {
        return c.name;
      }),
    ).toEqual(["typecheck", "unit-tests"]);
    expect(extracted[0]?.outputSummary).not.toContain("eyJhbGciOiJIUzI1Ni");
  });

  test("getActionsJobLogTailWithToken follows 302 to allowlisted host WITHOUT forwarding Authorization header", async () => {
    const getSpy: jest.SpyInstance = jest
      .spyOn(API, "get")
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          302,
          {},
          {
            location:
              "https://pipelines.actions.githubusercontent.com/job-77/logs?sig=abc",
          },
        ),
      )
      .mockResolvedValueOnce(
        new HTTPResponse(
          200,
          "Running tests...\nAPI_KEY=ghp_1234567890abcdefghijklmnopqrstuvwxyz1234\nFAIL src/cart.test.ts" as unknown as JSONObject,
          {},
        ),
      );

    const logTail: string | null =
      await GitHubUtil.getActionsJobLogTailWithToken({
        token: "ghs_secret_install_token",
        organizationName: ORG,
        repositoryName: REPO,
        jobId: 77,
      });

    expect(getSpy).toHaveBeenCalledTimes(2);
    // Second request (redirect target) must NOT receive the Authorization header!
    expect(getSpy.mock.calls[1]![0].headers).toEqual({
      Accept: "text/plain",
    });
    expect(logTail).toContain("FAIL src/cart.test.ts");
    expect(logTail).not.toContain("ghp_1234567890");
  });

  test("getActionsJobLogTailWithToken blocks redirect to non-allowlisted host", async () => {
    const getSpy: jest.SpyInstance = jest
      .spyOn(API, "get")
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          302,
          {},
          { location: "https://attacker.example.com/steal" },
        ),
      );

    const logTail: string | null =
      await GitHubUtil.getActionsJobLogTailWithToken({
        token: "ghs_secret_install_token",
        organizationName: ORG,
        repositoryName: REPO,
        jobId: 77,
      });

    expect(getSpy).toHaveBeenCalledTimes(1);
    expect(logTail).toBeNull();
  });

  test("getFailingCheckDetails falls back cleanly when actions:read token mint fails with 422", async () => {
    const tokenSpy: jest.SpyInstance = jest
      .spyOn(GitHubUtil, "getRepositoryAccessToken")
      .mockRejectedValueOnce(
        new HTTPErrorResponse(422, { message: "actions not granted" }, {}),
      )
      .mockResolvedValueOnce({
        token: "ghs_checks_only",
        expiresAt: new Date(Date.now() + 3600_000),
      } as GitHubInstallationToken);

    jest
      .spyOn(API, "get")
      .mockImplementation(async (args: Parameters<typeof API.get>[0]) => {
        const url: string = args.url.toString();

        if (url.includes("/check-runs?per_page=100")) {
          return new HTTPResponse(
            200,
            {
              check_runs: [
                {
                  id: 501,
                  name: "eslint",
                  status: "completed",
                  conclusion: "failure",
                  head_sha: HEAD_SHA_1,
                  output: { title: "1 lint error" },
                },
              ],
            } as JSONObject,
            {},
          );
        }

        if (url.includes("/check-runs/501/annotations")) {
          return new HTTPResponse(
            200,
            [
              {
                path: "src/service.ts",
                start_line: 14,
                end_line: 14,
                annotation_level: "failure",
                message: "Unexpected any. Specify a different type.",
              },
            ] as unknown as JSONObject,
            {},
          );
        }

        throw new Error(`Unexpected URL: ${url}`);
      });

    const report: GitHubFailingChecksReport =
      await GitHubUtil.getFailingCheckDetails({
        installationId: INSTALLATION_ID,
        organizationName: ORG,
        repositoryName: REPO,
        headRefName: HEAD_SHA_1,
        workflowRunId: 9001,
      });

    expect(tokenSpy).toHaveBeenCalledTimes(2);
    expect(report.failingCheckNames).toEqual(["eslint"]);
    expect(report.headSha).toBe(HEAD_SHA_1);
    expect(report.summaryText).toContain("src/service.ts:14");
    expect(report.summaryText).toContain("Unexpected any.");
  });
});

describe("GitLabApi failing pipeline & job log readers", () => {
  test("reads failed non-allow_failure jobs and redacted trace tails, degrading gracefully on trace 403", async () => {
    const requests: Array<CodeHostHttpRequest> = [];
    const api: GitLabApi = new GitLabApi({
      hostUrl: "https://gitlab.example.com",
      token: "glpat-SecretGitLabToken123456",
      transport: async (
        req: CodeHostHttpRequest,
      ): Promise<CodeHostHttpResponse> => {
        requests.push(req);

        if (req.url.endsWith("/projects/42/merge_requests/7")) {
          return {
            statusCode: 200,
            headers: {},
            bodyText: "",
            bodyJson: {
              iid: 7,
              sha: HEAD_SHA_1,
              head_pipeline: {
                id: 800,
                status: "failed",
                sha: HEAD_SHA_1,
              },
            },
          };
        }

        if (req.url.includes("/projects/42/pipelines/800/jobs")) {
          return {
            statusCode: 200,
            headers: {},
            bodyText: "",
            bodyJson: [
              {
                id: 901,
                name: "unit_tests",
                stage: "test",
                status: "failed",
                allow_failure: false,
                failure_reason: "script_failure",
              },
              {
                id: 902,
                name: "optional_lint",
                stage: "lint",
                status: "failed",
                allow_failure: true,
              },
              {
                id: 903,
                name: "typecheck",
                stage: "build",
                status: "failed",
                allow_failure: false,
                failure_reason: "script_failure",
              },
              {
                id: 904,
                name: "passed_job",
                stage: "test",
                status: "success",
              },
            ],
          };
        }

        if (req.url.endsWith("/projects/42/jobs/901/trace")) {
          return {
            statusCode: 200,
            headers: {},
            bodyText:
              "\u001b[31msection_start:1700000000:script\rTOKEN=glpat-SecretGitLabToken123456\nFAIL spec/order.spec.ts: Expected 200 got 500\u001b[0m",
            bodyJson: null,
          };
        }

        if (req.url.endsWith("/projects/42/jobs/903/trace")) {
          return {
            statusCode: 403,
            headers: {},
            bodyText: "",
            bodyJson: { message: "403 Forbidden" },
          };
        }

        throw new Error(`Unexpected URL: ${req.url}`);
      },
    });

    const report: GitLabFailingPipelineReport =
      await api.getFailingPipelineReport({
        project: "42",
        iid: 7,
      });

    expect(report.pipelineId).toBe(800);
    expect(report.headSha).toBe(HEAD_SHA_1);
    // allow_failure: true job (902) and success job (904) are excluded!
    expect(report.failingJobNames).toEqual(["unit_tests", "typecheck"]);
    expect(report.summaryText).toContain("FAIL spec/order.spec.ts");
    expect(report.summaryText).not.toContain("glpat-SecretGitLabToken123456");
    expect(report.summaryText).not.toContain("section_start");
    expect(report.summaryText).toContain("GitLab Job: typecheck");
    expect(requests.length).toBe(4);
  });

  test("returns empty jobs when head_pipeline is canceled or passing", async () => {
    const api: GitLabApi = new GitLabApi({
      hostUrl: "https://gitlab.example.com",
      token: "glpat-SecretGitLabToken123456",
      transport: async (): Promise<CodeHostHttpResponse> => {
        return {
          statusCode: 200,
          headers: {},
          bodyText: "",
          bodyJson: {
            iid: 7,
            head_pipeline: { id: 800, status: "canceled", sha: HEAD_SHA_1 },
          },
        };
      },
    });

    const report: GitLabFailingPipelineReport =
      await api.getFailingPipelineReport({ project: "42", iid: 7 });

    expect(report.failingJobNames).toEqual([]);
    expect(report.summaryText).toBe("");
  });
});

describe("CiFailureAutoRepair.evaluateGate (pure gate)", () => {
  test("allows eligible first and second attempts up to MAX_CI_REPAIR_ATTEMPTS = 2", () => {
    expect(MAX_CI_REPAIR_ATTEMPTS).toBe(2);

    const first: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ priorRepairAttempts: 0 }),
      );
    expect(first.allowed).toBe(true);
    expect(first.nextAttemptNumber).toBe(1);

    const second: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ priorRepairAttempts: 1 }),
      );
    expect(second.allowed).toBe(true);
    expect(second.nextAttemptNumber).toBe(2);

    const third: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ priorRepairAttempts: 2 }),
      );
    expect(third.allowed).toBe(false);
    expect(third.outcome).toBe(CiFailureAutoRepairOutcome.MaxAttemptsReached);
  });

  test("blocks when Project.enableAi is false", () => {
    const decision: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ projectEnableAi: false }),
      );

    expect(decision.allowed).toBe(false);
    expect(decision.outcome).toBe(CiFailureAutoRepairOutcome.ProjectAiDisabled);
  });

  test("blocks when repository disables GitHub commands or sets maxOpenFixPullRequests to 0", () => {
    const commandsOff: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ isGitHubCommandsEnabled: false }),
      );
    expect(commandsOff.allowed).toBe(false);
    expect(commandsOff.outcome).toBe(
      CiFailureAutoRepairOutcome.RepositoryDisabled,
    );

    const zeroCap: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ maxOpenFixPullRequests: 0 }),
      );
    expect(zeroCap.allowed).toBe(false);
    expect(zeroCap.outcome).toBe(CiFailureAutoRepairOutcome.RepositoryDisabled);
  });

  test("enforces project/repo opt-in: blocks FixException when project has not opted in, allows GitHubIssueFix when GitHub commands enabled", () => {
    const notOptedIn: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({
          projectHasAutoFixOptIn: false,
          originatingTaskType: CodeFixTaskType.FixException,
        }),
      );
    expect(notOptedIn.allowed).toBe(false);
    expect(notOptedIn.outcome).toBe(CiFailureAutoRepairOutcome.NotOptedIn);

    const githubCommandPr: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({
          projectHasAutoFixOptIn: false,
          originatingTaskType: CodeFixTaskType.GitHubIssueFix,
          isGitHubCommandsEnabled: true,
        }),
      );
    expect(githubCommandPr.allowed).toBe(true);

    const gitlabNotOptedIn: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({
          repositoryHostedAt: CodeRepositoryType.GitLab,
          projectHasAutoFixOptIn: false,
          originatingTaskType: CodeFixTaskType.FixException,
        }),
      );
    expect(gitlabNotOptedIn.allowed).toBe(false);
    expect(gitlabNotOptedIn.outcome).toBe(
      CiFailureAutoRepairOutcome.NotOptedIn,
    );
  });

  test("skips WriteRegressionTest because red CI is the expected signal", () => {
    const decision: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({
          originatingTaskType: CodeFixTaskType.WriteRegressionTest,
        }),
      );

    expect(decision.allowed).toBe(false);
    expect(decision.outcome).toBe(
      CiFailureAutoRepairOutcome.ExpectedFailureTaskType,
    );
  });

  test("blocks closed/merged PRs, non-OneUptime-authored PRs, missing headRefName, and headRefName === baseRefName", () => {
    expect(
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ pullRequestState: PullRequestState.Merged }),
      ).outcome,
    ).toBe(CiFailureAutoRepairOutcome.PullRequestNotOpen);

    expect(
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ isOneUptimeAuthored: false }),
      ).outcome,
    ).toBe(CiFailureAutoRepairOutcome.NotOneUptimeAuthored);

    expect(
      CiFailureAutoRepair.evaluateGate(baseGateInput({ headRefName: "" }))
        .outcome,
    ).toBe(CiFailureAutoRepairOutcome.MissingHeadBranch);

    expect(
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ headRefName: "main", baseRefName: "main" }),
      ).outcome,
    ).toBe(CiFailureAutoRepairOutcome.MissingHeadBranch);
  });

  test("dedupes active repair runs and already-attempted commit SHAs", () => {
    expect(
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ hasActiveRepairRun: true }),
      ).outcome,
    ).toBe(CiFailureAutoRepairOutcome.ActiveRepairExists);

    expect(
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ alreadyAttemptedHeadSha: true }),
      ).outcome,
    ).toBe(CiFailureAutoRepairOutcome.AlreadyAttemptedCommit);
  });

  test("enforces both lane daily fix-run budget and project daily AI limit", () => {
    expect(
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ dailyBudgetAllowed: false }),
      ).outcome,
    ).toBe(CiFailureAutoRepairOutcome.DailyBudgetExceeded);

    expect(
      CiFailureAutoRepair.evaluateGate(
        baseGateInput({ projectDailyAiLimitReached: true }),
      ).outcome,
    ).toBe(CiFailureAutoRepairOutcome.DailyBudgetExceeded);
  });

  test("hasProjectAutoFixOptIn recognizes all project opt-in switches and defaults to false", () => {
    expect(CiFailureAutoRepair.hasProjectAutoFixOptIn(null)).toBe(false);
    expect(CiFailureAutoRepair.hasProjectAutoFixOptIn({})).toBe(false);
    expect(
      CiFailureAutoRepair.hasProjectAutoFixOptIn({
        enableInsightFixTasks: true,
      }),
    ).toBe(true);
    expect(
      CiFailureAutoRepair.hasProjectAutoFixOptIn({
        enableAutomaticExceptionRemediation: true,
      }),
    ).toBe(true);
    expect(
      CiFailureAutoRepair.hasProjectAutoFixOptIn({
        enableAutomaticIncidentRemediation: true,
      }),
    ).toBe(true);
  });
});

describe("CiFailureAutoRepair.summarizeExistingRunsForPullRequest", () => {
  test("counts prior CI repair runs across statuses, detects active human revisions, and tracks head SHA", () => {
    const repoId: string = ObjectID.generate().toString();
    const prRecordId: string = ObjectID.generate().toString();

    const completedRepair: AIRun = new AIRun();
    completedRepair.status = AIRunStatus.Completed;
    completedRepair.taskContext = {
      ciFailureAutoRepair: {
        pullRequestRecordId: prRecordId,
        codeRepositoryId: repoId,
        pullRequestNumber: 42,
        headRefName: "oneuptime/fix-42",
        headSha: HEAD_SHA_1,
        attemptNumber: 1,
        maxAttempts: MAX_CI_REPAIR_ATTEMPTS,
        triggerSource: CiFailureRepairTriggerSource.GitHubCheckRun,
        failingCheckNames: ["lint"],
        failureSummary: "lint failed",
      },
    };

    const activeHumanRevision: AIRun = new AIRun();
    activeHumanRevision.status = AIRunStatus.Running;
    activeHumanRevision.taskContext = {
      github: {
        codeRepositoryId: repoId,
        installationId: INSTALLATION_ID,
        organizationName: ORG,
        repositoryName: REPO,
        commandType: GitHubCommandType.Revise,
        instruction: "please rename variable",
        pullRequestNumber: 42,
        pullRequestHeadRefName: "oneuptime/fix-42",
      },
    };

    const otherPrRepair: AIRun = new AIRun();
    otherPrRepair.status = AIRunStatus.Queued;
    otherPrRepair.taskContext = {
      ciFailureAutoRepair: {
        pullRequestRecordId: ObjectID.generate().toString(),
        codeRepositoryId: repoId,
        pullRequestNumber: 99,
        headRefName: "oneuptime/fix-99",
        headSha: HEAD_SHA_1,
        attemptNumber: 1,
        maxAttempts: MAX_CI_REPAIR_ATTEMPTS,
        triggerSource: CiFailureRepairTriggerSource.GitHubCheckRun,
        failingCheckNames: ["test"],
        failureSummary: "test failed",
      },
    };

    const sameSha: CiFailureAutoRepairExistingRunsSummary =
      CiFailureAutoRepair.summarizeExistingRunsForPullRequest(
        [completedRepair, activeHumanRevision, otherPrRepair],
        {
          codeRepositoryId: repoId,
          pullRequestNumber: 42,
          pullRequestRecordId: prRecordId,
          headSha: HEAD_SHA_1,
        },
      );

    expect(sameSha).toEqual({
      priorRepairAttempts: 1,
      hasActiveRepairRun: true,
      alreadyAttemptedHeadSha: true,
    });

    const newSha: CiFailureAutoRepairExistingRunsSummary =
      CiFailureAutoRepair.summarizeExistingRunsForPullRequest(
        [completedRepair, otherPrRepair],
        {
          codeRepositoryId: repoId,
          pullRequestNumber: 42,
          pullRequestRecordId: prRecordId,
          headSha: HEAD_SHA_2,
        },
      );

    expect(newSha).toEqual({
      priorRepairAttempts: 1,
      hasActiveRepairRun: false,
      alreadyAttemptedHeadSha: false,
    });
  });
});

describe("CiFailureAutoRepair orchestration (webhooks & polling)", () => {
  let projectId: ObjectID;
  let repoId: ObjectID;
  let prId: ObjectID;
  let originatingRunId: ObjectID;
  let createdRuns: Array<AIRun>;

  function makeRepo(overrides?: Partial<CodeRepository>): CodeRepository {
    const repo: CodeRepository = new CodeRepository();
    repo.id = repoId;
    repo.projectId = projectId;
    repo.organizationName = ORG;
    repo.repositoryName = REPO;
    repo.mainBranchName = "main";
    repo.repositoryHostedAt = CodeRepositoryType.GitHub;
    repo.gitHubAppInstallationId = INSTALLATION_ID;
    repo.isGitHubCommandsEnabled = true;
    Object.assign(repo, overrides || {});
    return repo;
  }

  function makePr(
    overrides?: Partial<AIAgentTaskPullRequest>,
  ): AIAgentTaskPullRequest {
    const pr: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
    pr.id = prId;
    pr.projectId = projectId;
    pr.aiRunId = originatingRunId;
    pr.codeRepositoryId = repoId;
    pr.pullRequestNumber = 42;
    pr.pullRequestState = PullRequestState.Open;
    pr.headRefName = "oneuptime/fix-42";
    pr.baseRefName = "main";
    pr.repoOrganizationName = ORG;
    pr.repoName = REPO;
    Object.assign(pr, overrides || {});
    return pr;
  }

  function makeProject(overrides?: Partial<Project>): Project {
    const project: Project = new Project();
    project.id = projectId;
    project.enableAi = true;
    project.enableInsightFixTasks = true;
    Object.assign(project, overrides || {});
    return project;
  }

  function makeOriginatingRun(overrides?: Partial<AIRun>): AIRun {
    const run: AIRun = new AIRun();
    run.id = originatingRunId;
    run.projectId = projectId;
    run.codeFixTaskType = CodeFixTaskType.FixException;
    Object.assign(run, overrides || {});
    return run;
  }

  beforeEach(() => {
    projectId = ObjectID.generate();
    repoId = ObjectID.generate();
    prId = ObjectID.generate();
    originatingRunId = ObjectID.generate();
    createdRuns = [];

    jest.spyOn(logger, "debug").mockImplementation(() => {});
    jest.spyOn(logger, "info").mockImplementation(() => {});
    jest.spyOn(logger, "warn").mockImplementation(() => {});
    jest.spyOn(logger, "error").mockImplementation(() => {});

    jest.spyOn(CodeRepositoryService, "findBy").mockResolvedValue([makeRepo()]);
    jest
      .spyOn(CodeRepositoryService, "findOneById")
      .mockResolvedValue(makeRepo());
    jest
      .spyOn(GitHubInstallationBinding, "isRepositoryInstallationBound")
      .mockResolvedValue(true);
    jest
      .spyOn(AIAgentTaskPullRequestService, "findBy")
      .mockResolvedValue([makePr()]);
    // The pull request's record, read again for what it carries.
    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneById")
      .mockResolvedValue(makePr());
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(makeProject());
    jest
      .spyOn(AIRunService, "findOneById")
      .mockResolvedValue(makeOriginatingRun());
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(AIRunService, "create")
      .mockImplementation(
        async (args: Parameters<typeof AIRunService.create>[0]) => {
          const created: AIRun = args.data as AIRun;
          created.id = ObjectID.generate();
          createdRuns.push(created);
          return created;
        },
      );
    jest
      .spyOn(AIRunEventService, "appendEventToRun")
      .mockResolvedValue(undefined as never);
    jest.spyOn(FixRunBudget, "getBudgetStatus").mockResolvedValue({
      allowed: true,
      limit: null,
      paused: false,
      runsToday: 0,
    });
    jest
      .spyOn(AIService, "getReachedProjectDailyLimit")
      .mockResolvedValue(null);
    jest.spyOn(GlobalCache, "setStringIfNotExists").mockResolvedValue(true);
    jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined);
    jest.spyOn(GitHubConversation, "getAppSlug").mockResolvedValue("oneuptime");
    jest.spyOn(GitHubUtil, "getFailingCheckDetails").mockResolvedValue({
      headSha: HEAD_SHA_1,
      failingCheckNames: ["Unit Tests"],
      failingChecks: [],
      failingJobs: [],
      summaryText: "### Check: Unit Tests\nExpected 200 got 500",
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("onGitHubCheckRunEvent enqueues attempt 1 with redacted failure summary and pins PR head branch", async () => {
    const publishCiFailureSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      McpEventBroadcaster,
      "publishCiFailure",
    );
    const incidentId: ObjectID = ObjectID.generate();
    jest
      .spyOn(AIRunService, "findOneById")
      .mockResolvedValue(
        makeOriginatingRun({ triggeredByIncidentId: incidentId }),
      );

    const result: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.onGitHubCheckRunEvent({
        deliveryId: "del-1",
        payload: {
          action: "completed",
          repository: { full_name: `${ORG}/${REPO}` },
          installation: { id: Number(INSTALLATION_ID) },
          check_run: {
            id: 300,
            name: "Unit Tests",
            status: "completed",
            conclusion: "failure",
            head_sha: HEAD_SHA_1,
            app: { slug: "github-actions" },
            pull_requests: [{ number: 42, head: { sha: HEAD_SHA_1 } }],
            check_suite: { head_branch: "oneuptime/fix-42" },
          },
        },
      });

    expect(result.enqueued).toBe(true);
    expect(result.outcome).toBe(CiFailureAutoRepairOutcome.Enqueued);
    expect(result.attemptNumber).toBe(1);
    expect(createdRuns).toHaveLength(1);

    const run: AIRun = createdRuns[0]!;
    expect(run.runType).toBe(AIRunType.CodeFix);
    expect(run.codeFixTaskType).toBe(CodeFixTaskType.GitHubPullRequestRevision);
    expect(run.status).toBe(AIRunStatus.Queued);
    expect(run.triggeredByIncidentId?.toString()).toBe(incidentId.toString());
    expect(run.taskContext?.github?.pullRequestNumber).toBe(42);
    expect(run.taskContext?.github?.pullRequestHeadRefName).toBe(
      "oneuptime/fix-42",
    );
    expect(run.taskContext?.github?.triggeredByLogin).toBeUndefined();
    expect(getCiFailureAutoRepairTaskContext(run.taskContext)).toMatchObject({
      pullRequestRecordId: prId.toString(),
      pullRequestNumber: 42,
      headRefName: "oneuptime/fix-42",
      headSha: HEAD_SHA_1,
      attemptNumber: 1,
      maxAttempts: MAX_CI_REPAIR_ATTEMPTS,
      triggerSource: CiFailureRepairTriggerSource.GitHubCheckRun,
      failingCheckNames: ["Unit Tests"],
    });
    expect(AIRunEventService.appendEventToRun).toHaveBeenCalledTimes(1);
    expect(publishCiFailureSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        pullRequestNumber: 42,
        repositoryFullName: `${ORG}/${REPO}`,
        failingCheckNames: ["Unit Tests"],
        attemptNumber: 1,
      }),
    );
  });

  test("a repair carries every record the pull request it revises is read by: its record's, its run's, and the task that run replied in (#9186)", async () => {
    const taskId: ObjectID = ObjectID.generate();
    const replyIncidentId: ObjectID = ObjectID.generate();
    const taskIncidentId: ObjectID = ObjectID.generate();
    const fixIncidentId: ObjectID = ObjectID.generate();
    const recordAlertId: ObjectID = ObjectID.generate();

    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneById")
      .mockResolvedValue(
        makePr({ carriedAlertIds: [recordAlertId.toString()] }),
      );
    // Opened by a reply, in a task that is a fix of an incident.
    jest
      .spyOn(AIRunService, "findOneById")
      .mockImplementation(
        async (args: Parameters<typeof AIRunService.findOneById>[0]) => {
          if (args.id.toString() === taskId.toString()) {
            const task: AIRun = new AIRun();
            task.id = taskId;
            task.triggeredByIncidentId = fixIncidentId;
            task.carriedIncidentIds = [taskIncidentId.toString()];
            return task;
          }

          return makeOriginatingRun({
            codeTaskId: taskId,
            carriedIncidentIds: [replyIncidentId.toString()],
          });
        },
      );

    const result: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.onGitHubCheckRunEvent({
        payload: {
          action: "completed",
          repository: { full_name: `${ORG}/${REPO}` },
          installation: { id: Number(INSTALLATION_ID) },
          check_run: {
            id: 300,
            name: "Unit Tests",
            status: "completed",
            conclusion: "failure",
            head_sha: HEAD_SHA_1,
            app: { slug: "github-actions" },
            pull_requests: [{ number: 42, head: { sha: HEAD_SHA_1 } }],
          },
        },
      });

    expect(result.enqueued).toBe(true);
    expect(createdRuns).toHaveLength(1);

    const run: AIRun = createdRuns[0]!;
    // A reply names no record by a fix's key: the repair carries its task's.
    expect(run.triggeredByIncidentId).toBeUndefined();
    expect(run.carriedIncidentIds).toEqual([
      replyIncidentId.toString().toLowerCase(),
      taskIncidentId.toString().toLowerCase(),
      fixIncidentId.toString().toLowerCase(),
    ]);
    expect(run.carriedAlertIds).toEqual([
      recordAlertId.toString().toLowerCase(),
    ]);
  });

  test("a repair of a pull request a chat opened carries what its record carries, though the sweep read none of it", async () => {
    const incidentId: ObjectID = ObjectID.generate();

    // A pull request a chat opened names no run (CodeWriteTools).
    const swept: AIAgentTaskPullRequest = makePr();
    delete swept.aiRunId;

    const record: AIAgentTaskPullRequest = makePr({
      carriedIncidentIds: [incidentId.toString()],
    });
    delete record.aiRunId;

    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneById")
      .mockResolvedValue(record);

    const result: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.tryEnqueueFromPolling({
        pullRequest: swept,
      });

    expect(result.enqueued).toBe(true);
    expect(AIRunService.findOneById).not.toHaveBeenCalled();
    expect(createdRuns).toHaveLength(1);
    expect(createdRuns[0]!.carriedIncidentIds).toEqual([
      incidentId.toString().toLowerCase(),
    ]);
    expect(createdRuns[0]!.carriedAlertIds).toBeUndefined();
  });

  test("onGitHubCheckRunEvent ignores OneUptime's own check run to prevent self-triggering loops", async () => {
    const result: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.onGitHubCheckRunEvent({
        payload: {
          action: "completed",
          repository: { full_name: `${ORG}/${REPO}` },
          installation: { id: Number(INSTALLATION_ID) },
          check_run: {
            id: 301,
            name: "OneUptime Production Review",
            status: "completed",
            conclusion: "failure",
            head_sha: HEAD_SHA_1,
            app: { slug: "oneuptime" },
            pull_requests: [{ number: 42, head: { sha: HEAD_SHA_1 } }],
          },
        },
      });

    expect(result.enqueued).toBe(false);
    expect(result.outcome).toBe(CiFailureAutoRepairOutcome.SelfCheckIgnored);
    expect(createdRuns).toHaveLength(0);
  });

  test("onGitHubWorkflowRunEvent finds PR via headBranch fallback when workflow_run.pull_requests is empty", async () => {
    const result: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.onGitHubWorkflowRunEvent({
        deliveryId: "del-wf-1",
        payload: {
          action: "completed",
          repository: { full_name: `${ORG}/${REPO}` },
          installation: { id: Number(INSTALLATION_ID) },
          workflow_run: {
            id: 9001,
            name: "CI",
            status: "completed",
            conclusion: "failure",
            head_sha: HEAD_SHA_1,
            head_branch: "oneuptime/fix-42",
            pull_requests: [],
          },
        },
      });

    expect(result.enqueued).toBe(true);
    expect(result.outcome).toBe(CiFailureAutoRepairOutcome.Enqueued);
    expect(GitHubUtil.getFailingCheckDetails).toHaveBeenCalledWith(
      expect.objectContaining({ workflowRunId: 9001 }),
    );
    expect(createdRuns).toHaveLength(1);
  });

  test("onGitHubCheckRunEvent refuses unbound installation (tenant isolation)", async () => {
    jest
      .spyOn(GitHubInstallationBinding, "isRepositoryInstallationBound")
      .mockResolvedValue(false);

    const result: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.onGitHubCheckRunEvent({
        payload: {
          action: "completed",
          repository: { full_name: `${ORG}/${REPO}` },
          installation: { id: Number(INSTALLATION_ID) },
          check_run: {
            id: 300,
            name: "Unit Tests",
            status: "completed",
            conclusion: "failure",
            head_sha: HEAD_SHA_1,
            pull_requests: [{ number: 42, head: { sha: HEAD_SHA_1 } }],
          },
        },
      });

    expect(result.enqueued).toBe(false);
    expect(result.outcome).toBe(
      CiFailureAutoRepairOutcome.NoMatchingPullRequest,
    );
    expect(createdRuns).toHaveLength(0);
  });

  test("skips enqueue when concurrent webhook already holds atomic cache lock", async () => {
    jest.spyOn(GlobalCache, "setStringIfNotExists").mockResolvedValue(false);

    const result: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.onGitHubCheckRunEvent({
        payload: {
          action: "completed",
          repository: { full_name: `${ORG}/${REPO}` },
          installation: { id: Number(INSTALLATION_ID) },
          check_run: {
            id: 300,
            name: "Unit Tests",
            status: "completed",
            conclusion: "failure",
            head_sha: HEAD_SHA_1,
            pull_requests: [{ number: 42, head: { sha: HEAD_SHA_1 } }],
          },
        },
      });

    expect(result.enqueued).toBe(false);
    expect(result.outcome).toBe(CiFailureAutoRepairOutcome.ActiveRepairExists);
    expect(createdRuns).toHaveLength(0);
  });

  test("tryEnqueueFromPolling enqueues GitLab MR repair using codeHostPullRequest and GitLab failing pipeline report", async () => {
    const gitLabRepo: CodeRepository = makeRepo({
      repositoryHostedAt: CodeRepositoryType.GitLab,
      gitLabProjectId: "99",
    });
    delete gitLabRepo.gitHubAppInstallationId;
    jest
      .spyOn(CodeRepositoryService, "findOneById")
      .mockResolvedValue(gitLabRepo);

    const fakeGitLab: Partial<GitLabApi> = {
      getFailingPipelineReport: jest.fn().mockResolvedValue({
        pipelineId: 500,
        headSha: HEAD_SHA_2,
        failingJobNames: ["jest"],
        failingJobs: [],
        summaryText: "### GitLab Job: jest\nFAIL src/billing.test.ts",
      }),
    };

    jest.spyOn(CodeHostAccess, "getConnectionApi").mockResolvedValue({
      repositoryId: repoId.toString(),
      type: CodeRepositoryType.GitLab,
      webUrl: "https://gitlab.example.com/acme/checkout",
      accountLogin: "oneuptime-bot",
      hostProduct: null,
      gitLab: fakeGitLab as GitLabApi,
      gitLabProject: "99",
      forgejo: null,
      owner: ORG,
      name: REPO,
      call: async <T>(work: () => Promise<T>): Promise<T> => {
        return await work();
      },
    } as CodeHostConnectionApi);

    const pr: AIAgentTaskPullRequest = makePr({
      pullRequestUrl: URL.fromString(
        "https://gitlab.example.com/acme/checkout/-/merge_requests/42",
      ),
    });

    const result: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.tryEnqueueFromPolling({
        pullRequest: pr,
      });

    expect(result.enqueued).toBe(true);
    expect(result.outcome).toBe(CiFailureAutoRepairOutcome.Enqueued);
    expect(createdRuns).toHaveLength(1);
    const run: AIRun = createdRuns[0]!;
    expect(run.taskContext?.github).toBeUndefined();
    expect(run.taskContext?.codeHostPullRequest).toEqual({
      codeRepositoryId: repoId.toString(),
      provider: CodeRepositoryType.GitLab,
      pullRequestNumber: 42,
      pullRequestUrl:
        "https://gitlab.example.com/acme/checkout/-/merge_requests/42",
      isPullRequestFromFork: false,
    });
    expect(run.taskContext?.ciFailureAutoRepair?.triggerSource).toBe(
      CiFailureRepairTriggerSource.Polling,
    );
    expect(run.taskContext?.ciFailureAutoRepair?.headSha).toBe(HEAD_SHA_2);
    expect(run.taskContext?.ciFailureAutoRepair?.failingCheckNames).toEqual([
      "jest",
    ]);
  });

  test("tryEnqueueFromPolling enqueues Forgejo PR repair using Forgejo failing statuses", async () => {
    const forgejoRepo: CodeRepository = makeRepo({
      repositoryHostedAt: CodeRepositoryType.Forgejo,
    });
    delete forgejoRepo.gitHubAppInstallationId;
    jest
      .spyOn(CodeRepositoryService, "findOneById")
      .mockResolvedValue(forgejoRepo);

    const fakeForgejo: Partial<ForgejoApi> = {
      getFailingStatuses: jest.fn().mockResolvedValue({
        headSha: HEAD_SHA_2,
        failingCheckNames: ["ci/woodpecker"],
        failingStatuses: [],
        summaryText: "### Status: ci/woodpecker\nState: failure",
      } as ForgejoFailingStatusReport),
    };

    jest.spyOn(CodeHostAccess, "getConnectionApi").mockResolvedValue({
      repositoryId: repoId.toString(),
      type: CodeRepositoryType.Forgejo,
      webUrl: "https://codeberg.org/acme/checkout",
      accountLogin: "oneuptime-bot",
      hostProduct: "Forgejo",
      gitLab: null,
      gitLabProject: "",
      forgejo: fakeForgejo as ForgejoApi,
      owner: ORG,
      name: REPO,
      call: async <T>(work: () => Promise<T>): Promise<T> => {
        return await work();
      },
    } as CodeHostConnectionApi);

    const result: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.tryEnqueueFromPolling({
        pullRequest: makePr(),
      });

    expect(result.enqueued).toBe(true);
    expect(createdRuns[0]?.taskContext?.codeHostPullRequest?.provider).toBe(
      CodeRepositoryType.Forgejo,
    );
  });

  test("tryEnqueueFromPolling skips WriteRegressionTest and enforces tenant ownership", async () => {
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(
      makeOriginatingRun({
        codeFixTaskType: CodeFixTaskType.WriteRegressionTest,
      }),
    );

    const regressionResult: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.tryEnqueueFromPolling({
        pullRequest: makePr(),
      });
    expect(regressionResult.enqueued).toBe(false);
    expect(regressionResult.outcome).toBe(
      CiFailureAutoRepairOutcome.ExpectedFailureTaskType,
    );

    // Cross-tenant repository row must be rejected fail-closed.
    jest.spyOn(CodeRepositoryService, "findOneById").mockResolvedValue(
      makeRepo({
        projectId: ObjectID.generate(),
      }),
    );

    const tenantResult: CiFailureAutoRepairResult =
      await CiFailureAutoRepair.tryEnqueueFromPolling({
        pullRequest: makePr(),
      });
    expect(tenantResult.enqueued).toBe(false);
    expect(tenantResult.outcome).toBe(
      CiFailureAutoRepairOutcome.NoMatchingPullRequest,
    );
  });
});

describe("GitHubWebhookHandler check_run and workflow_run routing & delivery dedupe", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("routes check_run and workflow_run through delivery dedupe and returns aiRunId when enqueued", async () => {
    const runId: ObjectID = ObjectID.generate();
    const cacheSpy: jest.SpyInstance = jest
      .spyOn(GlobalCache, "setStringIfNotExists")
      .mockResolvedValue(true);
    const checkRunSpy: jest.SpyInstance = jest
      .spyOn(CiFailureAutoRepair, "onGitHubCheckRunEvent")
      .mockResolvedValue({
        enqueued: true,
        outcome: CiFailureAutoRepairOutcome.Enqueued,
        aiRunId: runId,
        attemptNumber: 1,
      });
    const workflowRunSpy: jest.SpyInstance = jest
      .spyOn(CiFailureAutoRepair, "onGitHubWorkflowRunEvent")
      .mockResolvedValue({
        enqueued: false,
        outcome: CiFailureAutoRepairOutcome.NotFailing,
      });

    expect(GitHubWebhookHandler.isInteractiveEvent("check_run")).toBe(true);
    expect(GitHubWebhookHandler.isInteractiveEvent("workflow_run")).toBe(true);

    const checkResult: GitHubWebhookHandlingResult =
      await GitHubWebhookHandler.handleEvent({
        event: "check_run",
        deliveryId: "delivery-check-1",
        payload: { action: "completed" },
      });

    expect(checkResult).toEqual({
      handled: true,
      outcome: CiFailureAutoRepairOutcome.Enqueued,
      aiRunId: runId,
    });
    expect(checkRunSpy).toHaveBeenCalledTimes(1);
    expect(cacheSpy).toHaveBeenCalledTimes(1);

    const wfResult: GitHubWebhookHandlingResult =
      await GitHubWebhookHandler.handleEvent({
        event: "workflow_run",
        deliveryId: "delivery-wf-1",
        payload: { action: "completed" },
      });

    expect(wfResult).toEqual({
      handled: false,
      outcome: CiFailureAutoRepairOutcome.NotFailing,
    });
    expect(workflowRunSpy).toHaveBeenCalledTimes(1);

    // Duplicate delivery is dropped before reaching CiFailureAutoRepair.
    cacheSpy.mockResolvedValue(false);
    const dupResult: GitHubWebhookHandlingResult =
      await GitHubWebhookHandler.handleEvent({
        event: "check_run",
        deliveryId: "delivery-check-1",
        payload: { action: "completed" },
      });

    expect(dupResult).toEqual({
      handled: false,
      outcome: "duplicate-delivery",
    });
    expect(checkRunSpy).toHaveBeenCalledTimes(1);
  });

  test("releases delivery fence when check_run handler throws so GitHub retry can succeed", async () => {
    jest.spyOn(logger, "error").mockImplementation(() => {});
    jest.spyOn(GlobalCache, "setStringIfNotExists").mockResolvedValue(true);
    const deleteSpy: jest.SpyInstance = jest
      .spyOn(GlobalCache, "deleteKey")
      .mockResolvedValue(undefined);
    jest
      .spyOn(CiFailureAutoRepair, "onGitHubCheckRunEvent")
      .mockRejectedValue(new Error("transient db error"));

    const result: GitHubWebhookHandlingResult =
      await GitHubWebhookHandler.handleEvent({
        event: "check_run",
        deliveryId: "delivery-transient-1",
        payload: { action: "completed" },
      });

    expect(result).toEqual({ handled: false, outcome: "error" });
    expect(deleteSpy).toHaveBeenCalledWith(
      "github-webhook-delivery",
      "delivery-transient-1",
    );
  });
});

describe("GitHubRunReply CI auto-repair completion comment", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("notes the automated CI repair attempt when reporting a completed Revise run", async () => {
    const createCommentSpy: jest.SpyInstance = jest
      .spyOn(GitHubConversation, "createIssueComment")
      .mockResolvedValue({
        commentId: 901,
        htmlUrl: "https://github.com/acme/checkout/pull/42#issuecomment-901",
        body: "",
        authorLogin: "oneuptime[bot]",
        isBot: true,
        createdAt: "2026-12-07T00:00:00Z",
      });

    const run: AIRun = new AIRun();
    run.id = ObjectID.generate();
    run.projectId = ObjectID.generate();
    run.status = AIRunStatus.Completed;
    run.codeFixTaskType = CodeFixTaskType.GitHubPullRequestRevision;
    run.taskContext = {
      github: {
        codeRepositoryId: ObjectID.generate().toString(),
        installationId: INSTALLATION_ID,
        organizationName: ORG,
        repositoryName: REPO,
        commandType: GitHubCommandType.Revise,
        pullRequestNumber: 42,
        instruction: "Automated CI repair (attempt 1 of 2)",
      },
      ciFailureAutoRepair: {
        pullRequestRecordId: ObjectID.generate().toString(),
        originatingAiRunId: ObjectID.generate().toString(),
        codeRepositoryId: ObjectID.generate().toString(),
        pullRequestNumber: 42,
        headRefName: "oneuptime/fix-42",
        headSha: HEAD_SHA_1,
        attemptNumber: 1,
        maxAttempts: MAX_CI_REPAIR_ATTEMPTS,
        triggerSource: CiFailureRepairTriggerSource.GitHubCheckRun,
        failingCheckNames: ["Unit Tests"],
        failureSummary: "FAIL src/cart.test.ts",
      },
    };

    const outcome: GitHubOutcomeDelivery = await GitHubRunReply.deliverOutcome({
      run,
      github: run.taskContext.github!,
    });

    expect(outcome.status).toBe(GitHubOutcomeDeliveryStatus.Delivered);
    expect(createCommentSpy).toHaveBeenCalledTimes(1);
    const body: string = createCommentSpy.mock.calls[0]![0].body;
    expect(body).toContain("automated CI repair commit (attempt 1 of 2)");
  });
});
