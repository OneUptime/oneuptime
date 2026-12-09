import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import CodeRepositoryConnection from "../../../../Models/DatabaseModels/CodeRepositoryConnection";
import LlmLog from "../../../../Models/DatabaseModels/LlmLog";
import Project from "../../../../Models/DatabaseModels/Project";
import Service from "../../../../Models/DatabaseModels/Service";
import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import AIInsightService from "../../../../Server/Services/AIInsightService";
import AIService, {
  AILogRequest,
  AILogResponse,
} from "../../../../Server/Services/AIService";
import ChangeEventService from "../../../../Server/Services/ChangeEventService";
import CodeRepositoryConnectionService, {
  Service as CodeRepositoryConnectionServiceClass,
} from "../../../../Server/Services/CodeRepositoryConnectionService";
import CodeRepositoryService, {
  Service as CodeRepositoryServiceClass,
} from "../../../../Server/Services/CodeRepositoryService";
import ExceptionInstanceService from "../../../../Server/Services/ExceptionInstanceService";
import ProjectService from "../../../../Server/Services/ProjectService";
import ServiceService from "../../../../Server/Services/ServiceService";
import TelemetryExceptionService from "../../../../Server/Services/TelemetryExceptionService";
import Semaphore from "../../../../Server/Infrastructure/Semaphore";
import AiContextReader from "../../../../Server/Utils/AI/AiContext/AiContextReader";
import CodeFixPullRequestOpener, {
  FixPullRequestRequest,
  OpenedFixPullRequest,
} from "../../../../Server/Utils/AI/CodeFix/CodeFixPullRequestOpener";
import AIInvestigationEngine, {
  InvestigationRequest,
} from "../../../../Server/Utils/AI/SRE/AIInvestigationEngine";
import InsightTriageRunner from "../../../../Server/Utils/AI/SRE/Insights/InsightTriageRunner";
import { ObservabilityAssistantResult } from "../../../../Server/Utils/AI/Chat/ObservabilityAssistant";
import ExceptionExplainer from "../../../../Server/Utils/AI/TelemetryAi/ExceptionExplanation";
import {
  ExceptionExplanationEvidence,
  buildExceptionExplanationPrompt,
} from "../../../../Server/Utils/AI/TelemetryAi/ExceptionExplanationPrompt";
import CodeHostAccess from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostAccess";
import { CodeHostHttpRequest } from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostHttp";
import CodeOwnersResolver from "../../../../Server/Utils/CodeRepository/CodeOwnersResolver";
import CodeOwnersTriageContext, {
  CodeOwnersTriageRouting,
  extractCandidatePathsFromInsight,
  formatCodeOwnersForTriageContext,
  formatCodeOwnersNotificationSummary,
  mapCandidatePathsToTreePaths,
} from "../../../../Server/Utils/CodeRepository/CodeOwnersTriageContext";
import GitHubUtil from "../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubInstallationBinding from "../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import { ResolvableRepository } from "../../../../Server/Utils/CodeRepository/StackTraceRepoResolver";
import ReadAudienceReader from "../../../../Server/Utils/ReadAudience/ReadAudienceReader";
import AIInsightSeverity from "../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import URL from "../../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  EVERY_CODE_REPOSITORY,
  NO_CODE_REPOSITORY,
} from "../../../../Types/CodeRepository/CodeRepositoryAllowance";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import ObjectID from "../../../../Types/ObjectID";
import {
  ExceptionAIExplanation,
  readExceptionAIExplanation,
} from "../../../../Types/Telemetry/ExceptionAIExplanation";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import { readAudienceOf } from "../../../Helpers/ReadAudienceFixtures";
import { FakeCodeHost, fakeCodeHost } from "./CodeHost/FakeCodeHost";

const PROJECT_ID: ObjectID = new ObjectID(
  "c3000000-0000-4000-8000-000000000001",
);
const REPO_CHECKOUT_ID: ObjectID = new ObjectID(
  "c3000000-0000-4000-8000-000000000002",
);
const REPO_BILLING_ID: ObjectID = new ObjectID(
  "c3000000-0000-4000-8000-000000000003",
);
const CONNECTION_ID: ObjectID = new ObjectID(
  "c3000000-0000-4000-8000-000000000004",
);
const USER_ID: ObjectID = new ObjectID("c3000000-0000-4000-8000-000000000005");
const INSIGHT_ID: ObjectID = new ObjectID(
  "c3000000-0000-4000-8000-000000000006",
);
const EXCEPTION_ID: ObjectID = new ObjectID(
  "c3000000-0000-4000-8000-000000000007",
);
const AI_RUN_ID: ObjectID = new ObjectID(
  "c3000000-0000-4000-8000-000000000008",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "c3000000-0000-4000-8000-000000000009",
);

const CALLER_PROPS: DatabaseCommonInteractionProps = {
  tenantId: PROJECT_ID,
  userId: USER_ID,
};

function makeCodeRepositoryRow(
  id: ObjectID,
  name: string,
  overrides: Partial<CodeRepository> = {},
): CodeRepository {
  const row: CodeRepository = new CodeRepository();
  row._id = id.toString();
  row.projectId = PROJECT_ID;
  row.name = name;
  row.organizationName = "acme";
  row.repositoryName = name;
  row.mainBranchName = "main";
  row.repositoryHostedAt = CodeRepositoryType.GitHub;
  row.gitHubAppInstallationId = "12345";
  Object.assign(row, overrides);
  return row;
}

function makeResolvableRepo(id: ObjectID, name: string): ResolvableRepository {
  return {
    id: id.toString(),
    name,
    organizationName: "acme",
    repositoryName: name,
    mainBranchName: "main",
    gitHubAppInstallationId: "12345",
    repositoryHostedAt: CodeRepositoryType.GitHub,
  };
}

afterEach(() => {
  CodeOwnersResolver.clearCache();
  CodeHostAccess.setTransportForTests(null);
  jest.restoreAllMocks();
});

describe("CodeOwnersTriageContext pure helpers", () => {
  test("extracts normalized candidate file paths from exception, profile, trace, latency, and log insight evidence", () => {
    expect(
      extractCandidatePathsFromInsight({
        evidence: {
          exception: {
            ownCodeFrames: [
              {
                functionName: "chargeCard",
                fileName: "/app/src/payments/charge.ts",
                lineNumber: 42,
              },
              {
                functionName: "expressHandle",
                fileName: "/app/node_modules/express/index.js",
                lineNumber: 12,
              },
            ],
          },
        },
      }),
    ).toEqual(["src/payments/charge.ts"]);

    expect(
      extractCandidatePathsFromInsight({
        evidence: {
          profile: {
            serviceId: SERVICE_ID.toString(),
            functionName: "computeInvoice",
            fileName: "/usr/src/app/src/billing/invoice.ts",
            lineNumber: 90,
            profileType: "cpu",
            category: "cpu",
            reason: "Hot",
            ownShare: 48,
            functionSampleCount: 100,
            windowSampleCount: 200,
            windowStartTime: "2026-12-07T00:00:00Z",
            windowEndTime: "2026-12-07T01:00:00Z",
            callers: [],
            callees: [],
          },
        },
      }),
    ).toEqual(["src/billing/invoice.ts"]);

    expect(
      extractCandidatePathsFromInsight({
        evidence: {
          trace: {
            serviceId: SERVICE_ID.toString(),
            kind: "Failing",
            windowStartTime: "2026-12-07T00:00:00Z",
            windowEndTime: "2026-12-07T01:00:00Z",
            spanCount: 50,
            codeLocations: [
              { filePath: "/app/src/orders/submit.ts", lineNumber: 18 },
            ],
            error: {
              stackTrace:
                "Error: boom\n    at validate (/app/src/orders/validate.ts:9:4)",
              sampleMatches: 10,
              sampleSize: 10,
            },
          },
        },
      }),
    ).toEqual(["src/orders/submit.ts", "src/orders/validate.ts"]);
  });

  test("maps runtime candidate paths onto monorepo tree paths by exact or suffix match", () => {
    const tree: Array<string> = [
      "packages/checkout/src/cart.ts",
      "packages/checkout/src/index.ts",
      "packages/billing/src/index.ts",
      "packages/billing/src/charge.ts",
    ];

    expect(
      mapCandidatePathsToTreePaths(
        ["src/cart.ts", "charge.ts", "index.ts"],
        tree,
      ),
    ).toEqual([
      "packages/checkout/src/cart.ts",
      "packages/billing/src/charge.ts",
    ]);
  });

  test("formats triage markdown context and single-line notification summaries", () => {
    const routing: CodeOwnersTriageRouting = {
      codeRepositoryId: REPO_CHECKOUT_ID.toString(),
      repositoryFullName: "acme/checkout",
      codeOwnersPath: ".github/CODEOWNERS",
      owners: ["@acme/payments", "@alice", "oncall@acme.com"],
      userHandles: ["@alice"],
      teamHandles: ["@acme/payments"],
      emails: ["oncall@acme.com"],
      reviewers: ["alice"],
      teamReviewers: ["payments"],
      matchedFiles: [
        {
          filePath: "src/payments/charge.ts",
          owners: ["@acme/payments", "@alice"],
        },
      ],
    };

    const markdown: string = formatCodeOwnersForTriageContext(routing);
    expect(markdown).toContain("## Code owners (from CODEOWNERS)");
    expect(markdown).toContain(
      "Repository: acme/checkout (.github/CODEOWNERS)",
    );
    expect(markdown).toContain("Owning teams: @acme/payments");
    expect(markdown).toContain("Owning individuals: @alice");
    expect(markdown).toContain("Owning emails: oncall@acme.com");
    expect(markdown).toContain(
      "- src/payments/charge.ts: @acme/payments, @alice",
    );

    expect(formatCodeOwnersNotificationSummary(routing)).toBe(
      "Code owners (acme/checkout): @acme/payments, @alice, oncall@acme.com",
    );
  });
});

describe("CodeOwnersTriageContext.resolveForException & RBAC boundaries", () => {
  test("resolves the matching repository and CODEOWNERS strictly under caller props", async () => {
    const findBySpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([
        makeCodeRepositoryRow(REPO_CHECKOUT_ID, "checkout"),
        makeCodeRepositoryRow(REPO_BILLING_ID, "billing"),
      ] as never);

    jest
      .spyOn(CodeRepositoryService, "getResolvableRepositories")
      .mockResolvedValue([
        makeResolvableRepo(REPO_CHECKOUT_ID, "checkout"),
        makeResolvableRepo(REPO_BILLING_ID, "billing"),
      ]);

    const routing: CodeOwnersTriageRouting | null =
      await CodeOwnersTriageContext.resolveForException({
        projectId: PROJECT_ID,
        stackTrace:
          "TypeError: x\n    at charge (/app/src/payments/charge.ts:42:10)",
        serviceName: "billing",
        props: CALLER_PROPS,
        codeRepositoryAllowance: EVERY_CODE_REPOSITORY,
        resolver: new CodeOwnersResolver(),
        getTreePaths: async (
          repo: ResolvableRepository,
        ): Promise<Array<string>> => {
          return repo.id === REPO_BILLING_ID.toString()
            ? ["services/billing/src/payments/charge.ts"]
            : ["src/cart.ts"];
        },
        readFile: async (
          repo: ResolvableRepository,
          filePath: string,
        ): Promise<string | null> => {
          if (
            repo.id === REPO_BILLING_ID.toString() &&
            filePath === ".github/CODEOWNERS"
          ) {
            return "/services/billing/src/payments/ @acme/billing @alice";
          }

          return null;
        },
      });

    // Repositories MUST be read under caller's props, never isRoot.
    expect(findBySpy).toHaveBeenCalledWith(
      expect.objectContaining({
        props: CALLER_PROPS,
      }),
    );

    expect(routing).toEqual({
      codeRepositoryId: REPO_BILLING_ID.toString(),
      repositoryFullName: "acme/billing",
      codeOwnersPath: ".github/CODEOWNERS",
      owners: ["@acme/billing", "@alice"],
      userHandles: ["@alice"],
      teamHandles: ["@acme/billing"],
      emails: [],
      reviewers: ["alice"],
      teamReviewers: ["billing"],
      matchedFiles: [
        {
          filePath: "services/billing/src/payments/charge.ts",
          owners: ["@acme/billing", "@alice"],
        },
      ],
    });
  });

  test("honors NO_CODE_REPOSITORY allowance with zero DB queries", async () => {
    const findBySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      CodeRepositoryService,
      "findBy",
    );

    const routing: CodeOwnersTriageRouting | null =
      await CodeOwnersTriageContext.resolveForException({
        projectId: PROJECT_ID,
        stackTrace: "Error: boom\n    at fn (/app/src/cart.ts:10:2)",
        props: CALLER_PROPS,
        codeRepositoryAllowance: NO_CODE_REPOSITORY,
      });

    expect(routing).toBeNull();
    expect(findBySpy).not.toHaveBeenCalled();
  });

  test("filters repositories by explicit codeRepositoryAllowance", async () => {
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([
        makeCodeRepositoryRow(REPO_CHECKOUT_ID, "checkout"),
        makeCodeRepositoryRow(REPO_BILLING_ID, "billing"),
      ] as never);

    const getResolvableSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(CodeRepositoryService, "getResolvableRepositories")
      .mockResolvedValue([makeResolvableRepo(REPO_CHECKOUT_ID, "checkout")]);

    const routing: CodeOwnersTriageRouting | null =
      await CodeOwnersTriageContext.resolveForException({
        projectId: PROJECT_ID,
        stackTrace: "Error: boom\n    at fn (/app/src/cart.ts:10:2)",
        props: CALLER_PROPS,
        codeRepositoryAllowance: {
          isEveryRepository: false,
          repositoryIds: [REPO_CHECKOUT_ID.toString()],
        },
        resolver: new CodeOwnersResolver(),
        getTreePaths: async (): Promise<Array<string>> => {
          return ["src/cart.ts"];
        },
        readFile: async (
          _repo: ResolvableRepository,
          filePath: string,
        ): Promise<string | null> => {
          return filePath === ".github/CODEOWNERS"
            ? "/src/cart.ts @acme/checkout"
            : null;
        },
      });

    expect(getResolvableSpy).toHaveBeenCalledWith(PROJECT_ID, {
      repositoryIds: [REPO_CHECKOUT_ID.toString()],
    });
    expect(routing?.teamHandles).toEqual(["@acme/checkout"]);
  });

  test("legacy exception insight falls back to linked TelemetryException stackTrace under caller props", async () => {
    const readExceptionSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(TelemetryExceptionService, "findOneById")
      .mockResolvedValue({
        stackTrace: "Error: x\n    at checkout (/app/src/cart.ts:42:1)",
      } as unknown as TelemetryException);

    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([
        makeCodeRepositoryRow(REPO_CHECKOUT_ID, "checkout"),
      ] as never);
    jest
      .spyOn(CodeRepositoryService, "getResolvableRepositories")
      .mockResolvedValue([makeResolvableRepo(REPO_CHECKOUT_ID, "checkout")]);

    const routing: CodeOwnersTriageRouting | null =
      await CodeOwnersTriageContext.resolveForInsight({
        projectId: PROJECT_ID,
        insight: {
          serviceName: "checkout",
          telemetryExceptionId: EXCEPTION_ID,
          evidence: {
            exception: {
              exceptionType: "TypeError",
            },
          },
        },
        props: CALLER_PROPS,
        resolver: new CodeOwnersResolver(),
        getTreePaths: async (): Promise<Array<string>> => {
          return ["src/cart.ts"];
        },
        readFile: async (
          _repo: ResolvableRepository,
          filePath: string,
        ): Promise<string | null> => {
          return filePath === ".github/CODEOWNERS"
            ? "/src/cart.ts @acme/checkout @alice"
            : null;
        },
      });

    expect(readExceptionSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: EXCEPTION_ID,
        props: CALLER_PROPS,
      }),
    );
    expect(routing?.owners).toEqual(["@acme/checkout", "@alice"]);
  });
});

describe("CodeFixPullRequestOpener CODEOWNERS reviewer integration", () => {
  const BRANCH: string = "oneuptime-fix-exception-c3000000";

  test("auto-requests GitHub CODEOWNERS reviewers on a newly opened PR and filters author/bots", async () => {
    jest
      .spyOn(GitHubInstallationBinding, "getBoundInstallationId")
      .mockResolvedValue("12345");
    jest.spyOn(GitHubUtil, "openFixPullRequest").mockResolvedValue({
      id: 700,
      number: 88,
      htmlUrl: "https://github.com/acme/checkout/pull/88",
      title: "fix: resolve TypeError",
      isNew: true,
      authorLogin: "oneuptime[bot]",
    });
    jest
      .spyOn(GitHubUtil, "getFileContent")
      .mockImplementation(async (args: { filePath: string }) => {
        if (args.filePath === ".github/CODEOWNERS") {
          return {
            content:
              "/src/payments/ @acme/payments @alice @oneuptime[bot] ops@acme.com",
            filePath: args.filePath,
            sizeInBytes: 64,
            totalLines: 1,
            htmlUrl:
              "https://github.com/acme/checkout/blob/main/.github/CODEOWNERS",
          };
        }

        return null;
      });
    const requestReviewersSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(GitHubUtil, "requestPullRequestReviewers")
      .mockResolvedValue({
        requestedReviewers: ["alice"],
        requestedTeamReviewers: ["payments"],
      });

    const request: FixPullRequestRequest = CodeFixPullRequestOpener.readRequest(
      {
        codeRepositoryId: REPO_CHECKOUT_ID.toString(),
        headRefName: BRANCH,
        baseRefName: "main",
        title: "fix: resolve TypeError",
        body: "## Fix",
        changedFiles: ["src/payments/charge.ts"],
      },
    );

    const opened: OpenedFixPullRequest = await CodeFixPullRequestOpener.open({
      repository: makeCodeRepositoryRow(REPO_CHECKOUT_ID, "checkout"),
      request,
    });

    expect(opened.number).toBe(88);
    expect(opened.requestedReviewers).toEqual(["alice"]);
    expect(opened.requestedTeamReviewers).toEqual(["payments"]);
    expect(requestReviewersSpy).toHaveBeenCalledWith({
      installationId: "12345",
      organizationName: "acme",
      repositoryName: "checkout",
      pullRequestNumber: 88,
      reviewers: ["alice"],
      teamReviewers: ["payments"],
    });
  });

  test("never fails PR creation when reviewer request fails or is disabled via requestCodeOwnersReview=false", async () => {
    jest
      .spyOn(GitHubInstallationBinding, "getBoundInstallationId")
      .mockResolvedValue("12345");
    jest.spyOn(GitHubUtil, "openFixPullRequest").mockResolvedValue({
      id: 701,
      number: 89,
      htmlUrl: "https://github.com/acme/checkout/pull/89",
      title: "fix: resolve TypeError",
      isNew: true,
    });
    jest.spyOn(GitHubUtil, "getFileContent").mockResolvedValue({
      content: "* @alice",
      filePath: ".github/CODEOWNERS",
      sizeInBytes: 8,
      totalLines: 1,
      htmlUrl: "",
    });
    const requestReviewersSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(GitHubUtil, "requestPullRequestReviewers")
      .mockRejectedValue(new Error("GitHub 500"));

    const openedDespiteError: OpenedFixPullRequest =
      await CodeFixPullRequestOpener.open({
        repository: makeCodeRepositoryRow(REPO_CHECKOUT_ID, "checkout"),
        request: {
          codeRepositoryId: REPO_CHECKOUT_ID,
          headRefName: BRANCH,
          baseRefName: "main",
          title: "fix: resolve TypeError",
          body: "## Fix",
          changedFiles: ["src/a.ts"],
        },
      });

    expect(openedDespiteError.number).toBe(89);
    expect(openedDespiteError.htmlUrl).toBe(
      "https://github.com/acme/checkout/pull/89",
    );

    requestReviewersSpy.mockClear();

    const optedOut: OpenedFixPullRequest = await CodeFixPullRequestOpener.open({
      repository: makeCodeRepositoryRow(REPO_CHECKOUT_ID, "checkout"),
      request: CodeFixPullRequestOpener.readRequest({
        codeRepositoryId: REPO_CHECKOUT_ID.toString(),
        headRefName: BRANCH,
        baseRefName: "main",
        title: "fix: resolve TypeError",
        body: "## Fix",
        changedFiles: ["src/a.ts"],
        requestCodeOwnersReview: false,
      }),
    });

    expect(optedOut.number).toBe(89);
    expect(requestReviewersSpy).not.toHaveBeenCalled();
  });

  test("auto-requests GitLab reviewers on a newly opened MR and excludes the connection author", async () => {
    const connection: CodeRepositoryConnection = new CodeRepositoryConnection();
    connection._id = CONNECTION_ID.toString();
    connection.projectId = PROJECT_ID;
    connection.provider = CodeRepositoryType.GitLab;
    connection.hostUrl = "https://gitlab.example.com";
    connection.accountLogin = "bot-author";
    connection.credentials =
      CodeRepositoryConnectionServiceClass.writeCredentials({
        token: "glpat-test-token",
        username: "bot-author",
      });
    connection.isReachableFromServer = true;

    jest
      .spyOn(CodeHostAccess, "readConnections")
      .mockResolvedValue(new Map([[CONNECTION_ID.toString(), connection]]));
    jest
      .spyOn(CodeRepositoryConnectionService, "markAccepted")
      .mockResolvedValue(undefined);
    jest
      .spyOn(CodeRepositoryConnectionService, "markRefused")
      .mockResolvedValue(undefined);

    const assignedReviewerIds: Array<Array<number>> = [];
    const host: FakeCodeHost = fakeCodeHost({
      apiBaseUrl: "https://gitlab.example.com/api/v4",
      routes: [
        {
          method: "POST",
          path: "/projects/4217/merge_requests",
          answer: () => {
            return {
              status: 201,
              json: {
                id: 9001,
                iid: 14,
                state: "opened",
                web_url:
                  "https://gitlab.example.com/acme/checkout/-/merge_requests/14",
              },
            };
          },
        },
        {
          method: "GET",
          path: "/projects/4217/repository/files/CODEOWNERS",
          answer: () => {
            return {
              json: {
                encoding: "base64",
                size: 40,
                content: Buffer.from(
                  "/src/ @bot-author @alice @acme/backend\n",
                  "utf8",
                ).toString("base64"),
              },
            };
          },
        },
        {
          method: "GET",
          path: "/users",
          answer: (_req: CodeHostHttpRequest, url: globalThis.URL) => {
            if (url.searchParams.get("username") === "alice") {
              return { json: [{ id: 77, username: "alice", state: "active" }] };
            }

            return { json: [] };
          },
        },
        {
          method: "PUT",
          path: "/projects/4217/merge_requests/14",
          answer: (req: CodeHostHttpRequest) => {
            const parsed: { reviewer_ids?: Array<number> } = JSON.parse(
              req.body || "{}",
            );
            assignedReviewerIds.push(parsed.reviewer_ids || []);
            return { json: { iid: 14, state: "opened" } };
          },
        },
      ],
    });
    CodeHostAccess.setTransportForTests(host.transport);

    const opened: OpenedFixPullRequest = await CodeFixPullRequestOpener.open({
      repository: makeCodeRepositoryRow(REPO_CHECKOUT_ID, "checkout", {
        repositoryHostedAt: CodeRepositoryType.GitLab,
        gitLabProjectId: "4217",
        codeRepositoryConnectionId: CONNECTION_ID,
        repositoryUrl: URL.fromString(
          "https://gitlab.example.com/acme/checkout",
        ),
      }),
      request: {
        codeRepositoryId: REPO_CHECKOUT_ID,
        headRefName: BRANCH,
        baseRefName: "main",
        title: "fix: checkout null guard",
        body: "## Fix",
        changedFiles: ["src/cart.ts"],
      },
    });

    expect(opened.number).toBe(14);
    expect(opened.requestedReviewers).toEqual(["alice"]);
    expect(assignedReviewerIds).toEqual([[77]]);
  });
});

describe("InsightTriageRunner & ExceptionExplainer CODEOWNERS routing integration", () => {
  beforeEach(() => {
    jest
      .spyOn(ReadAudienceReader, "forSubject")
      .mockResolvedValue(readAudienceOf({ projectId: PROJECT_ID }));
  });

  test("InsightTriageRunner injects matched CODEOWNERS into contextSummary and persists evidence.codeOwners", async () => {
    const insight: AIInsight = {
      id: INSIGHT_ID,
      projectId: PROJECT_ID,
      insightType: AIInsightType.NewException,
      severity: AIInsightSeverity.High,
      title: "New exception: TypeError in checkout",
      detailMarkdown: "First seen 10 minutes ago.",
      serviceName: "checkout",
      evidence: {
        exception: {
          exceptionType: "TypeError",
          ownCodeFrames: [
            {
              functionName: "chargeCard",
              fileName: "/app/src/payments/charge.ts",
              lineNumber: 42,
            },
          ],
        },
      },
    } as unknown as AIInsight;

    jest.spyOn(AIInsightService, "findOneById").mockResolvedValue(insight);
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      enableAi: true,
      enableAutomaticExceptionRemediation: false,
    } as unknown as Project);
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([
        makeCodeRepositoryRow(REPO_CHECKOUT_ID, "checkout"),
      ] as never);
    jest
      .spyOn(CodeRepositoryService, "getResolvableRepositories")
      .mockResolvedValue([makeResolvableRepo(REPO_CHECKOUT_ID, "checkout")]);
    jest
      .spyOn(CodeRepositoryServiceClass, "getRepositoryTreePaths")
      .mockResolvedValue(["src/payments/charge.ts"]);
    jest
      .spyOn(CodeRepositoryServiceClass, "getRepositoryFileText")
      .mockImplementation(
        async (_repo: ResolvableRepository, filePath: string) => {
          return filePath === ".github/CODEOWNERS"
            ? "/src/payments/ @acme/payments @alice"
            : null;
        },
      );

    const persistedUpdates: Array<Record<string, unknown>> = [];
    jest
      .spyOn(AIInsightService, "updateOneById")
      .mockImplementation((async (args: {
        data: Record<string, unknown>;
      }): Promise<number> => {
        persistedUpdates.push(args.data);
        return 1;
      }) as never);

    let capturedContextSummary: string = "";
    jest
      .spyOn(AIInvestigationEngine, "executeRun")
      .mockImplementation(
        async (data: { request: InvestigationRequest }): Promise<void> => {
          capturedContextSummary = data.request.contextSummary;
          await data.request.postAnalysis({
            analysisMarkdown:
              "Null deref in chargeCard.\n\nClassification: unknown",
            confidence: { confident: true, source: "classification" },
            result: {} as unknown as ObservabilityAssistantResult,
          });
        },
      );

    await InsightTriageRunner.executeTriage({
      aiRunId: AI_RUN_ID,
      projectId: PROJECT_ID,
      sentinelInsightId: INSIGHT_ID,
      attemptCount: 1,
    });

    expect(capturedContextSummary).toContain(
      "## Code owners (from CODEOWNERS)",
    );
    expect(capturedContextSummary).toContain("Owning teams: @acme/payments");
    expect(capturedContextSummary).toContain("Owning individuals: @alice");
    expect(capturedContextSummary).toContain(
      "- src/payments/charge.ts: @acme/payments, @alice",
    );

    expect(persistedUpdates).toHaveLength(1);
    expect(persistedUpdates[0]!["evidence"]).toEqual(
      expect.objectContaining({
        codeOwners: expect.objectContaining({
          repositoryFullName: "acme/checkout",
          codeOwnersPath: ".github/CODEOWNERS",
          teamHandles: ["@acme/payments"],
          userHandles: ["@alice"],
        }),
      }),
    );
  });

  test("ExceptionExplainer surfaces matched CODEOWNERS in prompt (scrubbing emails) and persists explanation.codeOwners", async () => {
    const exception: TelemetryException = new TelemetryException();
    exception._id = EXCEPTION_ID.toString();
    exception.projectId = PROJECT_ID;
    exception.primaryEntityId = SERVICE_ID;
    exception.primaryEntityType = ServiceType.OpenTelemetry;
    exception.fingerprint = "fp-1";
    exception.exceptionType = "TypeError";
    exception.message = "Cannot read properties of undefined";
    exception.stackTrace =
      "TypeError: boom\n    at charge (/app/src/payments/charge.ts:42:10)";
    exception.occuranceCount = 15;

    jest
      .spyOn(TelemetryExceptionService, "findOneById")
      .mockResolvedValue(exception);
    jest
      .spyOn(TelemetryExceptionService, "getGroupFingerprintsOf")
      .mockResolvedValue(["fp-1"]);
    jest.spyOn(ExceptionInstanceService, "findBy").mockResolvedValue([]);
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([]);
    const service: Service = new Service();
    service.name = "checkout";
    jest.spyOn(ServiceService, "findOneById").mockResolvedValue(service);
    jest.spyOn(AIService, "assertProjectAIEnabled").mockResolvedValue();
    jest.spyOn(AiContextReader, "read").mockResolvedValue(null as never);
    jest.spyOn(Semaphore, "lock").mockResolvedValue(null as never);

    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([
        makeCodeRepositoryRow(REPO_CHECKOUT_ID, "checkout"),
      ] as never);
    jest
      .spyOn(CodeRepositoryService, "getResolvableRepositories")
      .mockResolvedValue([makeResolvableRepo(REPO_CHECKOUT_ID, "checkout")]);
    jest
      .spyOn(CodeRepositoryServiceClass, "getRepositoryTreePaths")
      .mockResolvedValue(["src/payments/charge.ts"]);
    jest
      .spyOn(CodeRepositoryServiceClass, "getRepositoryFileText")
      .mockImplementation(
        async (_repo: ResolvableRepository, filePath: string) => {
          return filePath === ".github/CODEOWNERS"
            ? "/src/payments/ @acme/payments @alice ops@acme.com"
            : null;
        },
      );

    let capturedPrompt: string = "";
    jest.spyOn(AIService, "executeWithLogging").mockImplementation((async (
      req: AILogRequest,
    ): Promise<AILogResponse> => {
      capturedPrompt = req.messages[1]?.content || "";
      return {
        content: JSON.stringify({
          summary: "Payment charge fails on missing card.",
          rootCause: "Undefined card object in charge.ts.",
          suggestedFix: "Validate card before charging.",
          confidence: "high",
          category: "code",
          suspectFrames: [
            {
              file: "/app/src/payments/charge.ts",
              line: 42,
              function: "charge",
            },
          ],
          nextSteps: ["Route to @acme/payments."],
        }),
        llmLog: new LlmLog(),
      } as AILogResponse;
    }) as never);

    let savedExplanation: ExceptionAIExplanation | undefined;
    jest
      .spyOn(TelemetryExceptionService, "updateOneById")
      .mockImplementation((async (args: {
        data: { aiExplanation?: ExceptionAIExplanation };
      }): Promise<void> => {
        savedExplanation = args.data.aiExplanation;
      }) as never);

    await ExceptionExplainer.explain({
      telemetryExceptionId: EXCEPTION_ID,
      props: CALLER_PROPS,
    });

    expect(capturedPrompt).toContain("## Code owners (from CODEOWNERS)");
    expect(capturedPrompt).toContain("Owning teams: @acme/payments");
    expect(capturedPrompt).toContain("Owning individuals: @alice");
    // Privacy invariant: raw email addresses are scrubbed before leaving to the LLM.
    expect(capturedPrompt).not.toContain("ops@acme.com");

    expect(savedExplanation?.codeOwners).toEqual({
      repositoryFullName: "acme/checkout",
      codeOwnersPath: ".github/CODEOWNERS",
      owners: ["@acme/payments", "@alice", "ops@acme.com"],
      userHandles: ["@alice"],
      teamHandles: ["@acme/payments"],
      emails: ["ops@acme.com"],
      matchedFiles: [
        {
          filePath: "src/payments/charge.ts",
          owners: ["@acme/payments", "@alice", "ops@acme.com"],
        },
      ],
    });

    // Round-trips cleanly through defensive reader.
    const roundTripped: ExceptionAIExplanation | null =
      readExceptionAIExplanation(savedExplanation);
    expect(roundTripped?.codeOwners).toEqual(savedExplanation?.codeOwners);

    // Direct prompt test confirms email scrubbing in matchedFiles.
    const directPrompt: string = buildExceptionExplanationPrompt({
      exceptionType: "TypeError",
      message: "boom",
      stackTrace: "TypeError: boom\n    at fn (/app/src/a.ts:1:1)",
      occurrenceCount: 1,
      unhandled: true,
      isResolved: false,
      spans: [],
      logs: [],
      changes: [],
      codeOwners: savedExplanation!.codeOwners,
    } as ExceptionExplanationEvidence);

    expect(directPrompt).toContain("@acme/payments");
    expect(directPrompt).not.toContain("ops@acme.com");
  });
});
