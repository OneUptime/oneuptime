import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../../Models/DatabaseModels/Incident";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import AlertService from "../../../../../Server/Services/AlertService";
import IncidentService from "../../../../../Server/Services/IncidentService";
import CodeRepositoryLessonStore, {
  CODE_REPOSITORY_LESSON_CACHE_NAMESPACE,
  CodeRepositoryLessonStorageBackend,
  PullRequestLearningEligibility,
  PullRequestLearningReader,
  RecordLessonsResult,
  createInMemoryLessonStorageBackend,
} from "../../../../../Server/Utils/AI/CodeFix/CodeRepositoryLessonStore";
import FixProductionVerifier, {
  VerifierRun,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import FixRegressionFollowUp from "../../../../../Server/Utils/AI/CodeFix/FixRegressionFollowUp";
import logger from "../../../../../Server/Utils/Logger";
import AIRunType from "../../../../../Types/AI/AIRunType";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import {
  CodeRepositoryLesson,
  CodeRepositoryLessonCategory,
  CodeRepositoryLessonSource,
  RankedCodeRepositoryLesson,
} from "../../../../../Types/AI/CodeRepositoryLesson";
import { CodeTaskFileStatus } from "../../../../../Types/AI/CodeTask";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import URL from "../../../../../Types/API/URL";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import ObjectID from "../../../../../Types/ObjectID";

const PROJECT_A: ObjectID = new ObjectID(
  "aaaa0000-0000-4000-8000-000000000001",
);
const PROJECT_B: ObjectID = new ObjectID(
  "bbbb0000-0000-4000-8000-000000000002",
);
const REPO_1: ObjectID = new ObjectID("11110000-0000-4000-8000-000000000001");
const REPO_2: ObjectID = new ObjectID("22220000-0000-4000-8000-000000000002");
const RUN_ID: ObjectID = new ObjectID("33330000-0000-4000-8000-000000000003");
const FIRST_TURN_ID: ObjectID = new ObjectID(
  "44440000-0000-4000-8000-000000000004",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "55550000-0000-4000-8000-000000000005",
);
const ALERT_ID: ObjectID = new ObjectID("66660000-0000-4000-8000-000000000006");
const SECURITY_CASE_ID: ObjectID = new ObjectID(
  "77770000-0000-4000-8000-000000000007",
);
const NOW: Date = new Date("2026-12-01T12:00:00.000Z");

function addDays(base: Date, days: number): Date {
  return new Date(base.getTime() + days * 24 * 60 * 60 * 1000);
}

function makePullRequest(
  overrides: Partial<AIAgentTaskPullRequest> = {},
): AIAgentTaskPullRequest {
  const pr: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
  pr.id = ObjectID.generate();
  pr.projectId = PROJECT_A;
  pr.codeRepositoryId = REPO_1;
  pr.aiRunId = RUN_ID;
  pr.pullRequestNumber = 42;
  pr.pullRequestUrl = URL.fromString("https://github.com/acme/api/pull/42");
  pr.title = "Fix null checkout total";
  pr.pullRequestState = PullRequestState.Open;
  pr.productionCheck = FixProductionCheck.Exception;
  Object.assign(pr, overrides);
  return pr;
}

function makeCodeFixRun(overrides: Partial<AIRun> = {}): AIRun {
  const run: AIRun = new AIRun();
  run.id = RUN_ID;
  run._id = RUN_ID.toString();
  run.projectId = PROJECT_A;
  run.runType = AIRunType.CodeFix;
  run.codeFixTaskType = CodeFixTaskType.FixException;
  run.codeChanges = {
    isTruncated: false,
    files: [
      {
        path: "src/payments/checkout.ts",
        status: CodeTaskFileStatus.Modified,
        additions: 8,
        deletions: 2,
        patch: "@@ -1,2 +1,4 @@\n+const total = cart?.total ?? 0;",
      },
    ],
  };
  Object.assign(run, overrides);
  return run;
}

describe("CodeRepositoryLessonStore", () => {
  let backend: CodeRepositoryLessonStorageBackend;

  beforeEach(() => {
    backend = createInMemoryLessonStorageBackend();
    CodeRepositoryLessonStore.setStorageBackendForTests(backend);

    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
  });

  afterEach(() => {
    CodeRepositoryLessonStore.setStorageBackendForTests(null);
    jest.restoreAllMocks();
  });

  test("records, deduplicates/reinforces, confirms, dismisses, and ranks lessons for target files", async () => {
    const first: RecordLessonsResult =
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_A,
        codeRepositoryId: REPO_1,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.CodingConvention,
            summary: "Use OneUptimeDate.getCurrentDate() instead of new Date()",
            guidance:
              "Always call OneUptimeDate.getCurrentDate() so tests can deterministically mock clocks.",
            filePatterns: ["packages/Common/Server/Services"],
            pullRequestNumber: 10,
            confidence: 0.65,
          },
          {
            source: CodeRepositoryLessonSource.HumanMergedEdit,
            category: CodeRepositoryLessonCategory.TestPattern,
            summary:
              "Add unit tests in packages/Common/Tests for service fixes",
            guidance:
              "Include deterministic unit tests under packages/Common/Tests whenever changing services.",
            filePatterns: ["packages/Common/Server/Services/OrderService.ts"],
            pullRequestNumber: 10,
            confidence: 0.75,
          },
        ],
      });

    expect(first.addedCount).toBe(2);
    expect(first.reinforcedCount).toBe(0);

    // Recording the same convention on a later PR reinforces rather than duplicates.
    const second: RecordLessonsResult =
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_A,
        codeRepositoryId: REPO_1,
        now: addDays(NOW, 10),
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.CodingConvention,
            summary: "Use OneUptimeDate.getCurrentDate() instead of new Date()",
            guidance:
              "Always call OneUptimeDate.getCurrentDate() so tests can deterministically mock clocks.",
            filePatterns: ["packages/Common/Server/Utils"],
            pullRequestNumber: 25,
            confidence: 0.65,
          },
        ],
      });

    expect(second.addedCount).toBe(0);
    expect(second.reinforcedCount).toBe(1);

    const listed: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.listLessons(PROJECT_A, REPO_1, {
        now: addDays(NOW, 10),
      });
    expect(listed).toHaveLength(2);

    const reinforced: CodeRepositoryLesson = listed.find(
      (item: CodeRepositoryLesson): boolean => {
        return item.category === CodeRepositoryLessonCategory.CodingConvention;
      },
    )!;
    expect(reinforced.reinforcementCount).toBe(2);
    expect(reinforced.filePatterns).toEqual([
      "packages/Common/Server/Services",
      "packages/Common/Server/Utils",
    ]);

    // Confirming boosts confidence, sets humanConfirmed, and extends TTL.
    const confirmed: CodeRepositoryLesson | null =
      await CodeRepositoryLessonStore.confirmLesson({
        projectId: PROJECT_A,
        codeRepositoryId: REPO_1,
        lessonId: reinforced.id,
        now: addDays(NOW, 15),
      });
    expect(confirmed).not.toBeNull();
    expect(confirmed!.humanConfirmed).toBe(true);
    expect(confirmed!.confidence).toBeGreaterThanOrEqual(0.95);

    const ranked: Array<RankedCodeRepositoryLesson> =
      await CodeRepositoryLessonStore.getTopLessonsForFiles(
        PROJECT_A,
        REPO_1,
        ["packages/Common/Server/Services/OrderService.ts"],
        5,
        { now: addDays(NOW, 15) },
      );
    expect(ranked).toHaveLength(2);

    // Dismissing removes the lesson cleanly.
    const dismissed: boolean = await CodeRepositoryLessonStore.dismissLesson({
      projectId: PROJECT_A,
      codeRepositoryId: REPO_1,
      lessonId: reinforced.id,
    });
    expect(dismissed).toBe(true);
    expect(
      await CodeRepositoryLessonStore.dismissLesson({
        projectId: PROJECT_A,
        codeRepositoryId: REPO_1,
        lessonId: "non-existent-id",
      }),
    ).toBe(false);

    const remaining: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.listLessons(PROJECT_A, REPO_1, {
        now: addDays(NOW, 15),
      });
    expect(remaining).toHaveLength(1);
    expect(remaining[0]!.category).toBe(
      CodeRepositoryLessonCategory.TestPattern,
    );
  });

  test("strictly isolates lessons by (projectId, codeRepositoryId) and rejects cross-tenant deserialized entries", async () => {
    await CodeRepositoryLessonStore.recordLessons({
      projectId: PROJECT_A,
      codeRepositoryId: REPO_1,
      now: NOW,
      candidates: [
        {
          source: CodeRepositoryLessonSource.ReviewComment,
          category: CodeRepositoryLessonCategory.DomainInvariant,
          summary: "Project A Repo 1 secret rule",
          guidance: "Project A specific invariant.",
          confidence: 0.8,
        },
      ],
    });

    // Different project or different repository cannot see Project A / Repo 1 lessons.
    expect(
      await CodeRepositoryLessonStore.listLessons(PROJECT_B, REPO_1, {
        now: NOW,
      }),
    ).toEqual([]);
    expect(
      await CodeRepositoryLessonStore.listLessons(PROJECT_A, REPO_2, {
        now: NOW,
      }),
    ).toEqual([]);

    // Even if cache storage is tampered with a foreign projectId entry, listLessons filters it out.
    const repo2Key: string = CodeRepositoryLessonStore.getStorageKey(
      PROJECT_A,
      REPO_2,
    )!;
    await backend.set(
      CODE_REPOSITORY_LESSON_CACHE_NAMESPACE,
      repo2Key,
      JSON.stringify([
        {
          id: "tampered-1",
          fingerprint: "fp_tampered",
          projectId: PROJECT_B.toString().toLowerCase(),
          codeRepositoryId: REPO_2.toString().toLowerCase(),
          source: CodeRepositoryLessonSource.ReviewComment,
          category: CodeRepositoryLessonCategory.Other,
          summary: "Foreign tenant lesson",
          guidance: "Must never be visible to Project A.",
          filePatterns: [],
          confidence: 0.9,
          reinforcementCount: 1,
          humanConfirmed: false,
          createdAt: NOW.toISOString(),
          updatedAt: NOW.toISOString(),
          lastReinforcedAt: NOW.toISOString(),
          expiresAt: addDays(NOW, 180).toISOString(),
        },
      ]),
      3600,
    );

    expect(
      await CodeRepositoryLessonStore.listLessons(PROJECT_A, REPO_2, {
        now: NOW,
      }),
    ).toEqual([]);
  });

  test("fences private incidents, private alerts, deleted carried records, security cases, and personal chats", async () => {
    // 1. Direct privacy guard on recordLessons.
    const directBlocked: RecordLessonsResult =
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_A,
        codeRepositoryId: REPO_1,
        now: NOW,
        privacy: { hasPrivateCarriedRecords: true },
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.Other,
            summary: "Should not be stored",
            guidance: "Private incident detail",
          },
        ],
      });
    expect(directBlocked.recorded).toEqual([]);
    expect(directBlocked.skippedReason).toBe("private-carried-records");

    const unverifiedCarried: RecordLessonsResult =
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_A,
        codeRepositoryId: REPO_1,
        now: NOW,
        privacy: { carriedIncidentIds: [INCIDENT_ID.toString()] },
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.Other,
            summary: "Unverified carried incident",
            guidance: "Must fail closed.",
          },
        ],
      });
    expect(unverifiedCarried.recorded).toEqual([]);
    expect(unverifiedCarried.skippedReason).toBe("unverified-carried-records");

    // 2. Chat PR without aiRunId is ineligible.
    const chatPr: AIAgentTaskPullRequest = makePullRequest();
    delete chatPr.aiRunId;
    expect(
      (await CodeRepositoryLessonStore.checkPullRequestEligibility(chatPr))
        .eligible,
    ).toBe(false);

    // 3. Security case PR is ineligible.
    const secPr: AIAgentTaskPullRequest = makePullRequest({
      securityCaseId: SECURITY_CASE_ID,
    });
    expect(
      (await CodeRepositoryLessonStore.checkPullRequestEligibility(secPr))
        .eligible,
    ).toBe(false);

    // 4. PR carrying a private incident is ineligible.
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(
      makeCodeFixRun({
        triggeredByIncidentId: INCIDENT_ID,
      }) as never,
    );
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([
      {
        _id: INCIDENT_ID.toString(),
        isPrivate: true,
      } as unknown as Incident,
    ]);

    const privateIncidentResult: PullRequestLearningEligibility =
      await CodeRepositoryLessonStore.checkPullRequestEligibility(
        makePullRequest(),
      );
    expect(privateIncidentResult.eligible).toBe(false);
    expect(privateIncidentResult.reason).toBe("private-or-missing-incident");

    // 5. Deleted/missing incident fails closed.
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([]);
    expect(
      (
        await CodeRepositoryLessonStore.checkPullRequestEligibility(
          makePullRequest(),
        )
      ).eligible,
    ).toBe(false);

    // 6. Private alert on reply turn's first turn is ineligible.
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(
      makeCodeFixRun({
        codeTaskId: FIRST_TURN_ID,
      }) as never,
    );
    jest.spyOn(AIRunService, "findOneBy").mockResolvedValue({
      _id: FIRST_TURN_ID.toString(),
      runType: AIRunType.CodeFix,
      carriedAlertIds: [ALERT_ID.toString()],
    } as never);
    jest.spyOn(AlertService, "findBy").mockResolvedValue([
      {
        _id: ALERT_ID.toString(),
        isPrivate: true,
      } as unknown as Alert,
    ]);

    const privateAlertResult: PullRequestLearningEligibility =
      await CodeRepositoryLessonStore.checkPullRequestEligibility(
        makePullRequest(),
      );
    expect(privateAlertResult.eligible).toBe(false);
    expect(privateAlertResult.reason).toBe("private-or-missing-alert");

    // 7. Explicitly non-private incident in same project IS eligible.
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(
      makeCodeFixRun({
        triggeredByIncidentId: INCIDENT_ID,
      }) as never,
    );
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([
      {
        _id: INCIDENT_ID.toString(),
        isPrivate: false,
      } as unknown as Incident,
    ]);

    const publicIncidentResult: PullRequestLearningEligibility =
      await CodeRepositoryLessonStore.checkPullRequestEligibility(
        makePullRequest(),
      );
    expect(publicIncidentResult.eligible).toBe(true);
  });

  test("captureFromPullRequestTransition extracts lessons on Merged human edits and Closed review rejections", async () => {
    jest
      .spyOn(AIRunService, "findOneById")
      .mockResolvedValue(makeCodeFixRun() as never);

    // Merged PR with intermediate main merge + human commit adding tests & switching to OneUptimeDate.
    const mergedReader: PullRequestLearningReader = {
      listCommits: async () => {
        return [
          {
            sha: "1111111111111111111111111111111111111111",
            message: "fix: guard null cart",
            authorName: "OneUptime AI Agent",
            authorEmail: "ai-agent@oneuptime.com",
          },
          {
            sha: "2222222222222222222222222222222222222222",
            message: "Merge branch 'main' into oneuptime-fix-42",
            authorName: "Alice",
            authorLogin: "alice",
          },
          {
            sha: "3333333333333333333333333333333333333333",
            message: "fix: use OneUptimeDate and add checkout unit tests",
            authorName: "Alice",
            authorLogin: "alice",
          },
        ];
      },
      compareWithPatches: jest.fn(async () => {
        throw new Error(
          "compareWithPatches must not run when an intermediate branch merge occurred",
        );
      }),
      getCommitWithPatches: jest.fn(async () => {
        return [
          {
            path: "src/payments/checkout.ts",
            status: "modified",
            additions: 2,
            deletions: 1,
            patch:
              "@@ -5,1 +5,2 @@\n-const now = new Date();\n+const now = OneUptimeDate.getCurrentDate();",
          },
          {
            path: "src/payments/checkout.test.ts",
            status: "added",
            additions: 30,
            deletions: 0,
            patch: "@@ -0,0 +1,2 @@\n+test('handles null cart', () => {});",
          },
        ];
      }),
      listReviewComments: async () => {
        return [];
      },
    };

    const mergedResult: RecordLessonsResult =
      await CodeRepositoryLessonStore.captureFromPullRequestTransition({
        pullRequest: makePullRequest({ pullRequestNumber: 42 }),
        newState: PullRequestState.Merged,
        reader: mergedReader,
        now: NOW,
      });

    expect(mergedResult.addedCount).toBeGreaterThanOrEqual(2);
    expect(mergedReader.compareWithPatches).not.toHaveBeenCalled();
    expect(mergedReader.getCommitWithPatches).toHaveBeenCalledWith(
      "3333333333333333333333333333333333333333",
    );

    // Closed unmerged PR with human rejection comment.
    const closedReader: PullRequestLearningReader = {
      listCommits: async () => {
        return [];
      },
      compareWithPatches: async () => {
        return [];
      },
      getCommitWithPatches: async () => {
        return [];
      },
      listReviewComments: async () => {
        return [
          {
            body: "Never bypass the IdempotencyGuard when retrying payment captures in src/payments/checkout.ts.",
            authorLogin: "bob",
            filePath: "src/payments/checkout.ts",
            reviewState: "CHANGES_REQUESTED",
          },
        ];
      },
    };

    const closedResult: RecordLessonsResult =
      await CodeRepositoryLessonStore.captureFromPullRequestTransition({
        pullRequest: makePullRequest({ pullRequestNumber: 43 }),
        newState: PullRequestState.Closed,
        reader: closedReader,
        now: NOW,
      });

    expect(closedResult.addedCount).toBe(1);
    expect(closedResult.recorded[0]!.source).toBe(
      CodeRepositoryLessonSource.RejectedPullRequest,
    );
    expect(closedResult.recorded[0]!.category).toBe(
      CodeRepositoryLessonCategory.ForbiddenPattern,
    );
  });

  test("FixProductionVerifier.settle captures ProductionRegression lessons on Regressed and skips Verified or private PRs", async () => {
    jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(FixRegressionFollowUp, "onVerdictSettled")
      .mockResolvedValue({ comment: { posted: false } });
    jest
      .spyOn(AIRunService, "findOneById")
      .mockResolvedValue(makeCodeFixRun() as never);

    const run: VerifierRun = {
      now: NOW,
      tokens: new Map(),
      failedCompares: new Set(),
    };

    const regressedFix: AIAgentTaskPullRequest = makePullRequest({
      pullRequestState: PullRequestState.Merged,
      productionStatus: FixProductionStatus.Watching,
      productionCheck: FixProductionCheck.Exception,
      deployedVersion: "v3.1.0",
    });

    await FixProductionVerifier.settle(regressedFix, run, {
      status: FixProductionStatus.Regressed,
      summary:
        "TypeError recurred 18 times in version v3.1.0 within 4 hours of deploy",
    });

    const lessons: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.listLessons(PROJECT_A, REPO_1, {
        now: NOW,
      });

    expect(lessons).toHaveLength(1);
    expect(lessons[0]!.source).toBe(
      CodeRepositoryLessonSource.ProductionRegression,
    );
    expect(lessons[0]!.filePatterns).toContain("src/payments/checkout.ts");
    expect(lessons[0]!.guidance).toContain("v3.1.0");

    // Verified verdict must not create a regression lesson.
    const verifiedFix: AIAgentTaskPullRequest = makePullRequest({
      codeRepositoryId: REPO_2,
      pullRequestState: PullRequestState.Merged,
      productionStatus: FixProductionStatus.Watching,
    });

    await FixProductionVerifier.settle(verifiedFix, run, {
      status: FixProductionStatus.Verified,
      summary: "Zero occurrences after 7 days in production.",
    });

    expect(
      await CodeRepositoryLessonStore.listLessons(PROJECT_A, REPO_2, {
        now: NOW,
      }),
    ).toEqual([]);

    // Private-incident fix transitioning to Regressed must be fenced out of shared repo memory.
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(
      makeCodeFixRun({
        carriedIncidentIds: [INCIDENT_ID.toString()],
      }) as never,
    );
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([
      {
        _id: INCIDENT_ID.toString(),
        isPrivate: true,
      } as unknown as Incident,
    ]);

    const privateRegressedFix: AIAgentTaskPullRequest = makePullRequest({
      codeRepositoryId: REPO_2,
      pullRequestState: PullRequestState.Merged,
      productionStatus: FixProductionStatus.Watching,
    });

    await FixProductionVerifier.settle(privateRegressedFix, run, {
      status: FixProductionStatus.Regressed,
      summary: "Private incident regression details must not leak",
    });

    expect(
      await CodeRepositoryLessonStore.listLessons(PROJECT_A, REPO_2, {
        now: NOW,
      }),
    ).toEqual([]);
  });
});
