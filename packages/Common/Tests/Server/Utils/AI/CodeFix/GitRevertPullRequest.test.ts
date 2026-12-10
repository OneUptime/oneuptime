import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import GitRevertPullRequest, {
  GitRevertPullRequestResult,
  MAX_DIRECT_REVERT_FILES,
  REVERT_PULL_REQUEST_NOT_FOUND_MESSAGE,
  buildRevertBranchName,
  buildRevertCommitMessage,
  buildRevertPullRequestBody,
  buildRevertPullRequestTitle,
  buildRevertRunnerPrompt,
  evaluateDirectRevertEligibility,
} from "../../../../../Server/Utils/AI/CodeFix/GitRevertPullRequest";
import CodeTaskAccess, {
  CODE_TASK_ASK_REFUSED_MESSAGE,
} from "../../../../../Server/Utils/AI/CodeTask/CodeTaskAccess";
import CodeTaskGate from "../../../../../Server/Utils/AI/CodeTask/CodeTaskGate";
import CodeTaskRuns from "../../../../../Server/Utils/AI/CodeTask/CodeTaskRuns";
import CodeHostAccess, {
  CodeHostReader,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostAccess";
import CodeHostCommits, {
  CodeHostCommitReader,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostCommits";
import {
  CodeHostCommitFile,
  CodeHostFileContent,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostTypes";
import CodeHostWriters, {
  CodeHostWriter,
  CodeHostWriterGap,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostWriter";
import GitHubInstallationBinding from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import ProductionReviewHosts, {
  ProductionReviewHost,
} from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewHost";
import logger from "../../../../../Server/Utils/Logger";
import AIRunStatus from "../../../../../Types/AI/AIRunStatus";
import { CodeTaskBranchName } from "../../../../../Types/AI/CodeTask";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import URL from "../../../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import { ProductionReviewPosting } from "../../../../../Types/CodeRepository/ProductionReview";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../../Types/Date";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../../../Types/Exception/NotFoundException";
import ObjectID from "../../../../../Types/ObjectID";

const PROJECT_ID: ObjectID = new ObjectID(
  "a1111111-1111-4111-8111-111111111111",
);
const USER_ID: ObjectID = new ObjectID("a2222222-2222-4222-8222-222222222222");
const PR_ID: ObjectID = new ObjectID("a3333333-3333-4333-8333-333333333333");
const RUN_ID: ObjectID = new ObjectID("a4444444-4444-4444-8444-444444444444");
const REPO_ID: ObjectID = new ObjectID("a5555555-5555-4555-8555-555555555555");
const REVERT_RUN_ID: ObjectID = new ObjectID(
  "a6666666-6666-4666-8666-666666666666",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "a7777777-7777-4777-8777-777777777777",
);
const ALERT_ID: ObjectID = new ObjectID("a8888888-8888-4888-8888-888888888888");
const MERGE_SHA: string = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";
const NOW: Date = new Date("2026-12-07T15:00:00.000Z");

const USER_PROPS: DatabaseCommonInteractionProps = {
  tenantId: PROJECT_ID,
  userId: USER_ID,
};

function makePullRequest(
  overrides: Partial<AIAgentTaskPullRequest> = {},
): AIAgentTaskPullRequest {
  return {
    id: PR_ID,
    _id: PR_ID.toString(),
    projectId: PROJECT_ID,
    aiRunId: RUN_ID,
    codeRepositoryId: REPO_ID,
    title: "Fix null check in checkout total",
    pullRequestNumber: 42,
    pullRequestUrl: URL.fromString("https://github.com/acme/checkout/pull/42"),
    pullRequestState: PullRequestState.Merged,
    mergeCommitSha: MERGE_SHA,
    baseRefName: "main",
    headRefName: "oneuptime-fix-checkout-1",
    productionStatus: FixProductionStatus.Regressed,
    productionSummary:
      "Exception happened 18 times in the 3 hours since version 2.4.1 shipped.",
    deployedVersion: "2.4.1",
    deployedCommitSha: MERGE_SHA,
    ...overrides,
  } as unknown as AIAgentTaskPullRequest;
}

function makeRepository(
  overrides: Partial<CodeRepository> = {},
): CodeRepository {
  return {
    id: REPO_ID,
    _id: REPO_ID.toString(),
    projectId: PROJECT_ID,
    name: "checkout",
    organizationName: "acme",
    repositoryName: "checkout",
    mainBranchName: "main",
    repositoryHostedAt: CodeRepositoryType.GitHub,
    gitHubAppInstallationId: "99001",
    ...overrides,
  } as unknown as CodeRepository;
}

function makeFileContent(
  filePath: string,
  content: string,
  blobSha?: string,
): CodeHostFileContent {
  return {
    filePath,
    content,
    sizeInBytes: Buffer.byteLength(content, "utf8"),
    totalLines: content.split("\n").length,
    htmlUrl: `https://github.com/acme/checkout/blob/main/${filePath}`,
    ...(blobSha ? { blobSha } : {}),
  };
}

describe("GitRevertPullRequest pure helpers", () => {
  test("buildRevertBranchName produces deterministic valid branch names", () => {
    const branch: string = buildRevertBranchName({
      pullRequestNumber: 42,
      mergeCommitSha: MERGE_SHA,
    });

    expect(branch).toBe("oneuptime-revert-pr-42-1a2b3c4");
    expect(CodeTaskBranchName.isValid(branch)).toBe(true);

    expect(
      buildRevertBranchName({
        pullRequestNumber: 42,
        mergeCommitSha: MERGE_SHA,
        suffix: 2,
      }),
    ).toBe("oneuptime-revert-pr-42-1a2b3c4-2");

    expect(
      buildRevertBranchName({
        mergeCommitSha: MERGE_SHA,
      }),
    ).toBe("oneuptime-revert-1a2b3c4");
  });

  test("buildRevertPullRequestTitle and buildRevertCommitMessage handle GitHub and GitLab terms", () => {
    expect(
      buildRevertPullRequestTitle({
        pullRequestNumber: 42,
        originalTitle: 'Fix "quoted" crash',
        mergeCommitSha: MERGE_SHA,
        pullRequestTerm: "pull request",
      }),
    ).toBe("Revert \"Fix 'quoted' crash\" (#42)");

    expect(
      buildRevertPullRequestTitle({
        pullRequestNumber: 17,
        originalTitle: "Fix checkout",
        mergeCommitSha: MERGE_SHA,
        pullRequestTerm: "merge request",
      }),
    ).toBe('Revert "Fix checkout" (!17)');

    expect(
      buildRevertCommitMessage({
        pullRequestNumber: 42,
        originalTitle: "Fix checkout",
        mergeCommitSha: MERGE_SHA,
      }),
    ).toBe(`Revert "Fix checkout" (#42)\n\nThis reverts commit ${MERGE_SHA}.`);
  });

  test("buildRevertPullRequestBody respects public-repo Link-only privacy and secret redaction", () => {
    const publicBody: string = buildRevertPullRequestBody({
      pullRequestNumber: 42,
      pullRequestUrl: "https://github.com/acme/checkout/pull/42",
      mergeCommitSha: MERGE_SHA,
      productionSummary: "Secret token sk-live-abcdef1234567890abcdef failed",
      deployedVersion: "2.4.1",
      taskUrl: "https://oneuptime.example/proj/code/tasks/run-1",
      productName: "OneUptime",
      posting: ProductionReviewPosting.Link,
      isPublicRepository: true,
    });

    expect(publicBody).toContain("Revert regressed pull request #42");
    expect(publicBody).toContain(MERGE_SHA);
    expect(publicBody).toContain("Production telemetry is omitted on public");
    expect(publicBody).not.toContain("2.4.1");
    expect(publicBody).not.toContain("sk-live");
    expect(publicBody).not.toContain("Why this revert was opened");

    const privateBody: string = buildRevertPullRequestBody({
      pullRequestNumber: 42,
      mergeCommitSha: MERGE_SHA,
      productionSummary:
        "Error for @everyone with token sk-live-abcdef1234567890abcdef",
      deployedVersion: "2.4.1",
      productName: "OneUptime",
      posting: ProductionReviewPosting.Review,
      isPublicRepository: false,
    });

    expect(privateBody).toContain("Why this revert was opened");
    expect(privateBody).toContain("2.4.1");
    expect(privateBody).not.toContain("sk-live-abcdef1234567890abcdef");
    expect(privateBody).not.toContain("@everyone");

    // Private incident/alert carried: omits telemetry summary even on private repo.
    const carriedBody: string = buildRevertPullRequestBody({
      pullRequestNumber: 42,
      mergeCommitSha: MERGE_SHA,
      productionSummary: "Monitor raised private incident",
      deployedVersion: "2.4.1",
      productName: "OneUptime",
      posting: ProductionReviewPosting.Review,
      isPublicRepository: false,
      omitTelemetrySummary: true,
    });

    expect(carriedBody).not.toContain("Monitor raised private incident");
    expect(carriedBody).not.toContain("Why this revert was opened");
  });

  test("evaluateDirectRevertEligibility accepts modified/removed within cap and rejects added/renamed/unsafe", () => {
    expect(
      evaluateDirectRevertEligibility({
        files: [
          { path: "src/checkout.ts", status: "modified" },
          { path: "src/old.ts", status: "removed" },
        ],
      }),
    ).toEqual({ eligible: true });

    expect(evaluateDirectRevertEligibility({ files: [] }).eligible).toBe(false);

    expect(
      evaluateDirectRevertEligibility({
        files: [{ path: "src/newFile.ts", status: "added" }],
      }).eligible,
    ).toBe(false);

    expect(
      evaluateDirectRevertEligibility({
        files: [{ path: "src/moved.ts", status: "renamed" }],
      }).eligible,
    ).toBe(false);

    expect(
      evaluateDirectRevertEligibility({
        files: [{ path: "../etc/passwd", status: "modified" }],
      }).eligible,
    ).toBe(false);

    const tooMany: Array<CodeHostCommitFile> = Array.from(
      { length: MAX_DIRECT_REVERT_FILES + 1 },
      (_value: unknown, index: number): CodeHostCommitFile => {
        return { path: `src/file-${index}.ts`, status: "modified" };
      },
    );

    expect(evaluateDirectRevertEligibility({ files: tooMany }).eligible).toBe(
      false,
    );
  });

  test("buildRevertRunnerPrompt frames revert instructions cleanly and redacts secrets", () => {
    const prompt: string = buildRevertRunnerPrompt({
      pullRequestNumber: 42,
      originalTitle: "Fix checkout",
      mergeCommitSha: MERGE_SHA,
      baseBranchName: "main",
      revertBranchName: "oneuptime-revert-pr-42-1a2b3c4",
      productionSummary: "Failed with glpat-secret1234567890",
      pullRequestTerm: "merge request",
    });

    expect(prompt).toContain("merge request !42");
    expect(prompt).toContain(`git revert -m 1 ${MERGE_SHA}`);
    expect(prompt).not.toContain("glpat-secret1234567890");
  });
});

describe("GitRevertPullRequest.createRevertPullRequest", () => {
  let prRow: AIAgentTaskPullRequest;
  let repoRow: CodeRepository;
  let updates: Array<Record<string, unknown>>;
  let writerMock: jest.Mocked<CodeHostWriter>;
  let commitReaderMock: jest.Mocked<CodeHostCommitReader>;
  let fileReaderMock: jest.Mocked<CodeHostReader>;
  let hostMock: Partial<ProductionReviewHost>;
  let isRepositoryPublic: jest.Mock<() => Promise<boolean | null>>;
  let startRunSpy: SpyInstance<typeof CodeTaskRuns.start>;

  beforeEach(() => {
    prRow = makePullRequest();
    repoRow = makeRepository();
    updates = [];

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(GlobalCache, "setStringIfNotExists").mockResolvedValue(true);
    jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined);
    jest
      .spyOn(GitHubInstallationBinding, "isInstallationBoundToProject")
      .mockResolvedValue(true);

    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneBy")
      .mockImplementation((async () => {
        return prRow;
      }) as never);
    jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockImplementation((async (data: unknown) => {
        updates.push(data as Record<string, unknown>);
        return prRow;
      }) as never);

    jest
      .spyOn(CodeTaskAccess, "getReadableRepository")
      .mockResolvedValue(repoRow);
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);
    jest.spyOn(CodeTaskGate, "assertCanStart").mockResolvedValue(undefined);
    jest.spyOn(CodeRepositoryService, "findOneBy").mockResolvedValue(repoRow);
    jest.spyOn(AIRunService, "findOneBy").mockResolvedValue({
      id: RUN_ID,
      _id: RUN_ID.toString(),
      projectId: PROJECT_ID,
    } as unknown as AIRun);

    writerMock = {
      provider: CodeRepositoryType.GitHub,
      pullRequestTerm: "pull request",
      getDefaultBranchName: jest
        .fn<CodeHostWriter["getDefaultBranchName"]>()
        .mockResolvedValue("main"),
      getBranch: jest.fn<CodeHostWriter["getBranch"]>().mockResolvedValue({
        name: "main",
        headSha: MERGE_SHA,
        isProtected: true,
      }),
      createBranch: jest
        .fn<CodeHostWriter["createBranch"]>()
        .mockResolvedValue(true),
      getFileBlobShas: jest
        .fn<CodeHostWriter["getFileBlobShas"]>()
        .mockResolvedValue([
          { filePath: "src/checkout.ts", blobSha: "blob-after" },
        ]),
      commitFiles: jest.fn<CodeHostWriter["commitFiles"]>().mockResolvedValue({
        commitSha: "9f8e7d6c5b4a3f2e1d0c9b8a7f6e5d4c3b2a1f0e",
        htmlUrl: "https://github.com/acme/checkout/commit/9f8e7d6",
      }),
      openPullRequest: jest
        .fn<CodeHostWriter["openPullRequest"]>()
        .mockResolvedValue({
          id: 5001,
          number: 99,
          htmlUrl: "https://github.com/acme/checkout/pull/99",
          state: PullRequestState.Open,
        }),
    } as unknown as jest.Mocked<CodeHostWriter>;

    commitReaderMock = {
      provider: CodeRepositoryType.GitHub,
      pullRequestTerm: "pull request",
      compare: jest.fn(),
      getCommit: jest
        .fn<CodeHostCommitReader["getCommit"]>()
        .mockResolvedValue({
          commit: {
            sha: MERGE_SHA,
            message: "Fix null check (#42)",
            authorName: "OneUptime",
            pullRequestNumbers: [42],
          },
          files: [
            {
              path: "src/checkout.ts",
              status: "modified",
              additions: 2,
              deletions: 1,
            },
          ],
        }),
      listPullRequestsForCommit: jest.fn(),
    } as unknown as jest.Mocked<CodeHostCommitReader>;

    fileReaderMock = {
      getFileContent: jest
        .fn<CodeHostReader["getFileContent"]>()
        .mockImplementation(
          async (args: {
            filePath: string;
            branchName?: string | undefined;
          }) => {
            if (args.branchName === `${MERGE_SHA}~1`) {
              return makeFileContent(
                args.filePath,
                "export const total = (x: number) => x;\n",
                "blob-before",
              );
            }
            return makeFileContent(
              args.filePath,
              "export const total = (x: number) => x ?? 0;\n",
              "blob-after",
            );
          },
        ),
    } as unknown as jest.Mocked<CodeHostReader>;

    isRepositoryPublic = jest
      .fn<() => Promise<boolean | null>>()
      .mockResolvedValue(false);
    hostMock = {
      isRepositoryPublic: isRepositoryPublic,
    };

    jest.spyOn(CodeHostWriters, "open").mockResolvedValue({
      writer: writerMock,
      gap: null,
    });
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(commitReaderMock);
    jest
      .spyOn(CodeHostCommits, "openForRepository")
      .mockResolvedValue(commitReaderMock);
    jest
      .spyOn(CodeHostAccess, "getReaderForRepository")
      .mockResolvedValue(fileReaderMock);
    jest
      .spyOn(ProductionReviewHosts, "gitHub")
      .mockReturnValue(hostMock as ProductionReviewHost);
    jest
      .spyOn(ProductionReviewHosts, "openPolled")
      .mockResolvedValue(
        hostMock as unknown as Awaited<
          ReturnType<typeof ProductionReviewHosts.openPolled>
        >,
      );

    startRunSpy = jest.spyOn(CodeTaskRuns, "start").mockResolvedValue({
      id: REVERT_RUN_ID,
      _id: REVERT_RUN_ID.toString(),
    } as unknown as AIRun);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("opens a deterministic revert PR directly via CodeHostWriter when files have zero drift", async () => {
    const result: GitRevertPullRequestResult =
      await GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    expect(result).toEqual({
      mode: "Opened",
      alreadyExisted: false,
      branchName: "oneuptime-revert-pr-42-1a2b3c4",
      pullRequestUrl: "https://github.com/acme/checkout/pull/99",
      pullRequestNumber: 99,
      commitSha: "9f8e7d6c5b4a3f2e1d0c9b8a7f6e5d4c3b2a1f0e",
    });

    expect(writerMock.createBranch).toHaveBeenCalledWith({
      branchName: "oneuptime-revert-pr-42-1a2b3c4",
      fromBranchName: "main",
    });
    expect(writerMock.commitFiles).toHaveBeenCalledWith(
      expect.objectContaining({
        branchName: "oneuptime-revert-pr-42-1a2b3c4",
        files: [
          {
            filePath: "src/checkout.ts",
            content: "export const total = (x: number) => x;\n",
          },
        ],
        expected: [{ filePath: "src/checkout.ts", blobSha: "blob-after" }],
      }),
    );
    expect(writerMock.openPullRequest).toHaveBeenCalledWith(
      expect.objectContaining({
        baseBranchName: "main",
        headBranchName: "oneuptime-revert-pr-42-1a2b3c4",
        title: 'Revert "Fix null check in checkout total" (#42)',
      }),
    );
    expect(startRunSpy).not.toHaveBeenCalled();
    expect(updates).toHaveLength(1);
    expect(prRow.productionBaseline?.revert).toEqual(
      expect.objectContaining({
        mode: "Opened",
        pullRequestUrl: "https://github.com/acme/checkout/pull/99",
        pullRequestNumber: 99,
      }),
    );
  });

  test("retries branch name with suffix when initial revert branch already exists", async () => {
    writerMock.createBranch
      .mockResolvedValueOnce(false)
      .mockResolvedValueOnce(true);

    const result: GitRevertPullRequestResult =
      await GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    expect(result.mode).toBe("Opened");
    expect(result.branchName).toBe("oneuptime-revert-pr-42-1a2b3c4-2");
    expect(writerMock.createBranch).toHaveBeenCalledTimes(2);
  });

  test("omits production summary on public repositories (fail-closed privacy)", async () => {
    isRepositoryPublic.mockResolvedValue(null);

    await GitRevertPullRequest.createRevertPullRequest({
      projectId: PROJECT_ID,
      pullRequestId: PR_ID,
      userId: USER_ID,
      props: USER_PROPS,
    });

    const prArgs: { body: string } = writerMock.openPullRequest.mock
      .calls[0]![0] as { body: string };

    expect(prArgs.body).toContain("Production telemetry is omitted on public");
    expect(prArgs.body).not.toContain("Exception happened 18 times");
    expect(prArgs.body).not.toContain("2.4.1");
  });

  test("falls back to Runner CodeTaskRuns when a subsequent commit modified the file on base branch", async () => {
    fileReaderMock.getFileContent.mockImplementation(
      async (args: { filePath: string; branchName?: string | undefined }) => {
        if (args.branchName === "main") {
          return makeFileContent(
            args.filePath,
            "export const total = (x: number) => x + 1; // edited later\n",
            "blob-later",
          );
        }
        if (args.branchName === `${MERGE_SHA}~1`) {
          return makeFileContent(
            args.filePath,
            "export const total = (x: number) => x;\n",
            "blob-before",
          );
        }
        return makeFileContent(
          args.filePath,
          "export const total = (x: number) => x ?? 0;\n",
          "blob-after",
        );
      },
    );

    const result: GitRevertPullRequestResult =
      await GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    expect(result).toEqual({
      mode: "Queued",
      alreadyExisted: false,
      branchName: "oneuptime-revert-pr-42-1a2b3c4",
      aiRunId: REVERT_RUN_ID,
    });
    expect(writerMock.commitFiles).not.toHaveBeenCalled();
    expect(CodeTaskGate.assertCanStart).toHaveBeenCalledTimes(1);
    expect(startRunSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        userId: USER_ID,
        baseBranch: "main",
        gitRevert: expect.objectContaining({
          originalPullRequestId: PR_ID.toString(),
          originalMergeCommitSha: MERGE_SHA,
        }),
      }),
    );
  });

  test("falls back to Runner when commit added a new file and preserves carried private incident/alert boundaries", async () => {
    commitReaderMock.getCommit.mockResolvedValue({
      commit: {
        sha: MERGE_SHA,
        message: "Add helper (#42)",
        authorName: "OneUptime",
        pullRequestNumbers: [42],
      },
      files: [{ path: "src/newHelper.ts", status: "added" }],
    });
    prRow = makePullRequest({
      carriedIncidentIds: [INCIDENT_ID.toString()],
    });
    jest.spyOn(AIRunService, "findOneBy").mockResolvedValue({
      id: RUN_ID,
      _id: RUN_ID.toString(),
      projectId: PROJECT_ID,
      triggeredByAlertId: ALERT_ID,
    } as unknown as AIRun);

    const result: GitRevertPullRequestResult =
      await GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    expect(result.mode).toBe("Queued");
    const startArg: Record<string, unknown> = startRunSpy.mock
      .calls[0]![0] as Record<string, unknown>;

    expect(startArg["carries"]).toEqual({
      incidentIds: [INCIDENT_ID.toString()],
      alertIds: [ALERT_ID.toString()],
    });
    // Prompt omits production summary when carrying private records.
    expect(String(startArg["message"])).not.toContain(
      "Exception happened 18 times",
    );
  });

  test("falls back to Runner on plain Git host without write API", async () => {
    repoRow = makeRepository({ repositoryHostedAt: CodeRepositoryType.Git });
    jest.spyOn(CodeRepositoryService, "findOneBy").mockResolvedValue(repoRow);
    jest.spyOn(CodeHostWriters, "open").mockResolvedValue({
      writer: null,
      gap: CodeHostWriterGap.NoApi,
    });

    const result: GitRevertPullRequestResult =
      await GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    expect(result.mode).toBe("Queued");
    expect(result.aiRunId?.toString()).toBe(REVERT_RUN_ID.toString());
  });

  test("idempotently returns already-opened revert PR without calling host API again", async () => {
    prRow = makePullRequest({
      productionBaseline: {
        revert: {
          mode: "Opened",
          branchName: "oneuptime-revert-pr-42-1a2b3c4",
          pullRequestUrl: "https://github.com/acme/checkout/pull/99",
          pullRequestNumber: 99,
          commitSha: "9f8e7d6",
          createdAt: NOW.toISOString(),
        },
      },
    });

    const result: GitRevertPullRequestResult =
      await GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    expect(result).toEqual({
      mode: "Opened",
      alreadyExisted: true,
      branchName: "oneuptime-revert-pr-42-1a2b3c4",
      pullRequestUrl: "https://github.com/acme/checkout/pull/99",
      pullRequestNumber: 99,
      commitSha: "9f8e7d6",
    });
    expect(writerMock.createBranch).not.toHaveBeenCalled();
    expect(startRunSpy).not.toHaveBeenCalled();
  });

  test("idempotently returns active queued revert task, and retries if earlier queued revert errored", async () => {
    prRow = makePullRequest({
      productionBaseline: {
        revert: {
          mode: "Queued",
          branchName: "oneuptime-revert-pr-42-1a2b3c4",
          aiRunId: REVERT_RUN_ID.toString(),
          createdAt: NOW.toISOString(),
        },
      },
    });

    jest.spyOn(AIRunService, "findOneBy").mockResolvedValueOnce({
      id: REVERT_RUN_ID,
      status: AIRunStatus.Running,
    } as unknown as AIRun);

    const existing: GitRevertPullRequestResult =
      await GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    expect(existing).toEqual({
      mode: "Queued",
      alreadyExisted: true,
      branchName: "oneuptime-revert-pr-42-1a2b3c4",
      aiRunId: REVERT_RUN_ID,
    });
    expect(writerMock.openPullRequest).not.toHaveBeenCalled();

    // Now simulate an earlier revert task that failed -> allows fresh revert!
    jest
      .spyOn(AIRunService, "findOneBy")
      .mockResolvedValueOnce({
        id: REVERT_RUN_ID,
        status: AIRunStatus.Error,
      } as unknown as AIRun)
      .mockResolvedValueOnce({
        id: RUN_ID,
        projectId: PROJECT_ID,
      } as unknown as AIRun);

    const retried: GitRevertPullRequestResult =
      await GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    expect(retried.alreadyExisted).toBe(false);
    expect(retried.mode).toBe("Opened");
  });

  test("refuses unauthorized caller or unreadable private PR before touching repo/host", async () => {
    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneBy")
      .mockResolvedValueOnce(null);

    await expect(
      GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      }),
    ).rejects.toThrow(
      new NotFoundException(REVERT_PULL_REQUEST_NOT_FOUND_MESSAGE),
    );
    expect(CodeTaskAccess.getReadableRepository).not.toHaveBeenCalled();
    expect(writerMock.createBranch).not.toHaveBeenCalled();

    jest
      .spyOn(CodeTaskAccess, "canAskInRepository")
      .mockResolvedValueOnce(false);

    await expect(
      GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      }),
    ).rejects.toThrow(
      new NotAuthorizedException(CODE_TASK_ASK_REFUSED_MESSAGE),
    );
    expect(writerMock.createBranch).not.toHaveBeenCalled();
  });

  test("refuses non-regressed, non-merged, or commit-less pull requests", async () => {
    prRow = makePullRequest({ productionStatus: FixProductionStatus.Verified });

    await expect(
      GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      }),
    ).rejects.toBeInstanceOf(BadDataException);

    prRow = makePullRequest({ pullRequestState: PullRequestState.Open });

    await expect(
      GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      }),
    ).rejects.toBeInstanceOf(BadDataException);

    prRow = makePullRequest();
    delete prRow.mergeCommitSha;

    await expect(
      GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      }),
    ).rejects.toBeInstanceOf(BadDataException);
  });

  test("refuses direct GitHub read when installation is not bound to project (tenant boundary)", async () => {
    jest
      .spyOn(GitHubInstallationBinding, "isInstallationBoundToProject")
      .mockResolvedValue(false);

    const result: GitRevertPullRequestResult =
      await GitRevertPullRequest.createRevertPullRequest({
        projectId: PROJECT_ID,
        pullRequestId: PR_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    // Direct Tier-1 refused -> fell back to Tier-2 Runner (gated by CodeTaskGate).
    expect(result.mode).toBe("Queued");
    expect(commitReaderMock.getCommit).not.toHaveBeenCalled();
  });
});
