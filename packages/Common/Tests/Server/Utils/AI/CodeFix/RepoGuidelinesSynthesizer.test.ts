import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import Project from "../../../../../Models/DatabaseModels/Project";
import Service from "../../../../../Models/DatabaseModels/Service";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import CodeRepositoryLessonStore, {
  CodeRepositoryLessonStorageBackend,
  createInMemoryLessonStorageBackend,
} from "../../../../../Server/Utils/AI/CodeFix/CodeRepositoryLessonStore";
import RepoGuidelinesSynthesizer, {
  AGENTS_MD_FILE_PATH,
  EligibleRepositoryLesson,
  GUIDELINES_BRANCH_PREFIX,
  GUIDELINES_POLICY_ACTION,
  GuidelinesCooldownStorageBackend,
  PostmortemPreventionGuideline,
  ProjectGuidelinesSynthesisSummary,
  SynthesizeGuidelinesResult,
  createInMemoryGuidelinesCooldownBackend,
  extractRecurringPostmortemGuidelines,
  extractRecurringPostmortemGuidelinesFromIncidents,
  sanitizeReadAudienceForGuidelines,
  selectEligibleLessons,
} from "../../../../../Server/Utils/AI/CodeFix/RepoGuidelinesSynthesizer";
import ServiceKnowledge, {
  LearnedCase,
  ServiceLessons,
} from "../../../../../Server/Utils/AI/SRE/ServiceKnowledge";
import { CodeHostReader } from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostAccess";
import { CodeHostWriter } from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostWriter";
import logger from "../../../../../Server/Utils/Logger";
import PolicyGatewayService from "../../../../../Server/Utils/Policy/PolicyGatewayService";
import ReadAudienceReader from "../../../../../Server/Utils/ReadAudience/ReadAudienceReader";
import {
  CodeRepositoryLesson,
  CodeRepositoryLessonCandidate,
  CodeRepositoryLessonCategory,
  CodeRepositoryLessonSource,
  createCodeRepositoryLesson,
} from "../../../../../Types/AI/CodeRepositoryLesson";
import URL from "../../../../../Types/API/URL";
import ReadAudience from "../../../../../Types/BaseDatabase/ReadAudience";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import ObjectID from "../../../../../Types/ObjectID";
import {
  PolicyDecisionEffect,
  PolicyEvaluationRequest,
  PolicyExecutionPlane,
} from "../../../../../Types/Policy/PolicyGateway";
import PositiveNumber from "../../../../../Types/PositiveNumber";
import AgentsMdUpdater, {
  AGENTS_MD_END_MARKER,
  AGENTS_MD_START_MARKER,
  AgentsMdGuidelineCategory,
} from "../../../../../Utils/AI/AgentsMdUpdater";

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaa0000-0000-4000-8000-000000000001",
);
const REPO_ID: ObjectID = new ObjectID("11110000-0000-4000-8000-000000000001");
const SERVICE_ID: ObjectID = new ObjectID(
  "22220000-0000-4000-8000-000000000002",
);
const NOW: Date = new Date("2026-12-07T12:00:00.000Z");

function addDays(base: Date, days: number): Date {
  return new Date(base.getTime() + days * 24 * 60 * 60 * 1000);
}

function makeProject(enableAi: boolean = true): Project {
  const project: Project = new Project();
  project.id = PROJECT_ID;
  project._id = PROJECT_ID.toString();
  project.enableAi = enableAi;
  return project;
}

function makeRepository(
  overrides: Partial<CodeRepository> = {},
): CodeRepository {
  const repo: CodeRepository = new CodeRepository();
  repo.id = REPO_ID;
  repo._id = REPO_ID.toString();
  repo.projectId = PROJECT_ID;
  repo.name = "checkout-api";
  repo.repositoryHostedAt = CodeRepositoryType.GitHub;
  repo.organizationName = "acme";
  repo.repositoryName = "checkout-api";
  repo.mainBranchName = "main";
  repo.gitHubAppInstallationId = "12345";
  Object.assign(repo, overrides);
  return repo;
}

function makeReadAudience(overrides: Partial<ReadAudience> = {}): ReadAudience {
  return {
    _type: "ReadAudience",
    projectId: PROJECT_ID.toString(),
    ownedOnlyPermissions: [],
    labelledPermissions: [],
    named: {},
    telemetryBlockedIds: [],
    ...overrides,
  };
}

function makeLesson(overrides: {
  id?: string;
  source?: CodeRepositoryLessonSource;
  category?: CodeRepositoryLessonCategory;
  summary?: string;
  guidance?: string;
  filePatterns?: Array<string>;
  confidence?: number;
  reinforcementCount?: number;
  humanConfirmed?: boolean;
  lastReinforcedAt?: Date;
  expiresAt?: Date;
}): CodeRepositoryLesson {
  const created: CodeRepositoryLesson | null = createCodeRepositoryLesson({
    id: overrides.id,
    projectId: PROJECT_ID.toString(),
    codeRepositoryId: REPO_ID.toString(),
    now: overrides.lastReinforcedAt || NOW,
    candidate: {
      source: overrides.source ?? CodeRepositoryLessonSource.ReviewComment,
      category:
        overrides.category ?? CodeRepositoryLessonCategory.CodingConvention,
      summary: overrides.summary ?? "Use OneUptimeDate.getCurrentDate()",
      guidance:
        overrides.guidance ??
        "Call OneUptimeDate.getCurrentDate() instead of new Date() so clocks are mockable.",
      filePatterns: overrides.filePatterns,
      confidence: overrides.confidence ?? 0.85,
      humanConfirmed: overrides.humanConfirmed ?? false,
    },
  });

  if (!created) {
    throw new Error("Expected valid lesson.");
  }

  return {
    ...created,
    reinforcementCount: overrides.reinforcementCount ?? 1,
    ...(overrides.expiresAt
      ? { expiresAt: overrides.expiresAt.toISOString() }
      : {}),
  };
}

interface MockCodeHost {
  reader: CodeHostReader;
  writer: CodeHostWriter;
  getFileContent: Mock<CodeHostReader["getFileContent"]>;
  getDefaultBranchName: Mock<CodeHostWriter["getDefaultBranchName"]>;
  createBranch: Mock<CodeHostWriter["createBranch"]>;
  getFileBlobShas: Mock<CodeHostWriter["getFileBlobShas"]>;
  commitFiles: Mock<CodeHostWriter["commitFiles"]>;
  openPullRequest: Mock<CodeHostWriter["openPullRequest"]>;
}

function createMockCodeHost(
  options: {
    defaultBranch?: string;
    existingAgentsMd?: string | null;
    existingBlobSha?: string | null;
    commitBlobSha?: string | null;
  } = {},
): MockCodeHost {
  const defaultBranch: string = options.defaultBranch ?? "main";
  const existingContent: string | null =
    options.existingAgentsMd !== undefined ? options.existingAgentsMd : null;
  const existingBlobSha: string | null =
    options.existingBlobSha !== undefined
      ? options.existingBlobSha
      : existingContent !== null
        ? "blob-sha-initial"
        : null;
  const commitBlobSha: string | null =
    options.commitBlobSha !== undefined
      ? options.commitBlobSha
      : existingBlobSha;

  const getFileContent: Mock<CodeHostReader["getFileContent"]> = jest.fn(
    async () => {
      if (existingContent === null) {
        return null;
      }
      return {
        filePath: AGENTS_MD_FILE_PATH,
        content: existingContent,
        sizeInBytes: Buffer.byteLength(existingContent, "utf8"),
        totalLines: existingContent.split("\n").length,
        htmlUrl: `https://github.com/acme/checkout-api/blob/${defaultBranch}/${AGENTS_MD_FILE_PATH}`,
        ...(existingBlobSha ? { blobSha: existingBlobSha } : {}),
      };
    },
  );

  const getDefaultBranchName: Mock<CodeHostWriter["getDefaultBranchName"]> =
    jest.fn(async () => {
      return defaultBranch;
    });

  const createBranch: Mock<CodeHostWriter["createBranch"]> = jest.fn(
    async () => {
      return true;
    },
  );

  const getFileBlobShas: Mock<CodeHostWriter["getFileBlobShas"]> = jest.fn(
    async () => {
      return [
        {
          filePath: AGENTS_MD_FILE_PATH,
          blobSha: commitBlobSha,
        },
      ];
    },
  );

  const commitFiles: Mock<CodeHostWriter["commitFiles"]> = jest.fn(async () => {
    return {
      commitSha: "commit-sha-9999",
      htmlUrl: "https://github.com/acme/checkout-api/commit/commit-sha-9999",
    };
  });

  const openPullRequest: Mock<CodeHostWriter["openPullRequest"]> = jest.fn(
    async () => {
      return {
        id: 9001,
        number: 77,
        htmlUrl: "https://github.com/acme/checkout-api/pull/77",
        state: PullRequestState.Open,
      };
    },
  );

  const reader: CodeHostReader = {
    repositoryId: REPO_ID.toString(),
    type: CodeRepositoryType.GitHub,
    webUrl: "https://github.com/acme/checkout-api",
    canListBranches: true,
    canReadCode: true,
    canTrackPullRequests: true,
    canCompareCommits: false,
    containsCommit: jest.fn(async () => {
      return false;
    }),
    listBranchNames: jest.fn(async () => {
      return { names: [defaultBranch], isComplete: true };
    }),
    getBranch: jest.fn(async () => {
      return { name: defaultBranch, headSha: "head-1", isProtected: true };
    }),
    getDefaultBranchName,
    getTreePaths: jest.fn(async () => {
      return [];
    }),
    getFileContent,
    getPullRequestState:
      jest.fn() as unknown as CodeHostReader["getPullRequestState"],
    getFileWebUrl: jest.fn(() => {
      return null;
    }),
  };

  const writer: CodeHostWriter = {
    provider: CodeRepositoryType.GitHub,
    pullRequestTerm: "pull request",
    getDefaultBranchName,
    getBranch: jest.fn(async () => {
      return null;
    }),
    createBranch,
    getFileBlobShas,
    commitFiles,
    openPullRequest,
  };

  return {
    reader,
    writer,
    getFileContent,
    getDefaultBranchName,
    createBranch,
    getFileBlobShas,
    commitFiles,
    openPullRequest,
  };
}

describe("RepoGuidelinesSynthesizer", () => {
  let lessonBackend: CodeRepositoryLessonStorageBackend;
  let cooldownBackend: GuidelinesCooldownStorageBackend;
  let createPrSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    lessonBackend = createInMemoryLessonStorageBackend();
    cooldownBackend = createInMemoryGuidelinesCooldownBackend();
    CodeRepositoryLessonStore.setStorageBackendForTests(lessonBackend);
    RepoGuidelinesSynthesizer.setCooldownBackendForTests(cooldownBackend);
    PolicyGatewayService.resetForTests();

    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "info").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });

    jest
      .spyOn(ProjectService, "findOneById")
      .mockResolvedValue(makeProject(true));
    jest
      .spyOn(CodeRepositoryService, "findOneBy")
      .mockResolvedValue(makeRepository());
    jest
      .spyOn(AIAgentTaskPullRequestService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest.spyOn(AIAgentTaskPullRequestService, "findBy").mockResolvedValue([]);
    createPrSpy = jest
      .spyOn(AIAgentTaskPullRequestService, "create")
      .mockResolvedValue(new AIAgentTaskPullRequest());
    jest
      .spyOn(ReadAudienceReader, "forSubject")
      .mockResolvedValue(makeReadAudience());
    jest.spyOn(ServiceService, "findBy").mockResolvedValue([]);
    jest.spyOn(ServiceKnowledge, "read").mockResolvedValue([]);
  });

  afterEach(() => {
    CodeRepositoryLessonStore.setStorageBackendForTests(null);
    RepoGuidelinesSynthesizer.setCooldownBackendForTests(null);
    PolicyGatewayService.resetForTests();
    jest.restoreAllMocks();
  });

  describe("pure eligibility filtering & postmortem extraction", () => {
    test("selectEligibleLessons includes human-confirmed and strongly reinforced high-confidence lessons, and skips low-confidence, single unconfirmed, and expired lessons", () => {
      const confirmed: CodeRepositoryLesson = makeLesson({
        id: "l-confirmed",
        summary: "Human confirmed rule",
        guidance:
          "Always use explicit tenant scoping on every repository query.",
        humanConfirmed: true,
        reinforcementCount: 1,
        confidence: 0.95,
      });

      const strongRecurring: CodeRepositoryLesson = makeLesson({
        id: "l-recurring",
        summary: "Strongly reinforced recurring rule",
        guidance: "Add regression tests for every bug fix pull request.",
        category: CodeRepositoryLessonCategory.TestPattern,
        humanConfirmed: false,
        reinforcementCount: 3,
        confidence: 0.85,
        lastReinforcedAt: addDays(NOW, -2),
      });

      const singleUnconfirmed: CodeRepositoryLesson = makeLesson({
        id: "l-single",
        summary: "Single unconfirmed observation",
        guidance: "Observed once in a single unconfirmed PR.",
        humanConfirmed: false,
        reinforcementCount: 1,
        confidence: 0.9,
      });

      const decayedRecurring: CodeRepositoryLesson = makeLesson({
        id: "l-decayed",
        summary: "Stale decayed recurring lesson",
        guidance:
          "Reinforced long ago so decayed confidence dropped below 0.75.",
        humanConfirmed: false,
        reinforcementCount: 3,
        confidence: 0.85,
        // 90 days ago -> half-life drops 0.85 to ~0.425 (< 0.75)
        lastReinforcedAt: addDays(NOW, -90),
        expiresAt: addDays(NOW, 30),
      });

      const expired: CodeRepositoryLesson = makeLesson({
        id: "l-expired",
        summary: "Expired confirmed lesson",
        guidance: "Should be skipped once expired.",
        humanConfirmed: true,
        reinforcementCount: 5,
        confidence: 0.95,
        expiresAt: addDays(NOW, -1),
      });

      const eligible: Array<EligibleRepositoryLesson> = selectEligibleLessons(
        [
          confirmed,
          strongRecurring,
          singleUnconfirmed,
          decayedRecurring,
          expired,
        ],
        { now: NOW },
      );

      expect(
        eligible.map((item: EligibleRepositoryLesson): string => {
          return item.lesson.id;
        }),
      ).toEqual(["l-confirmed", "l-recurring"]);
      expect(eligible[0]!.eligibilityReason).toBe("human-confirmed");
      expect(eligible[1]!.eligibilityReason).toBe("recurring-high-confidence");
      expect(eligible[1]!.decayedConfidence).toBeGreaterThanOrEqual(0.75);
    });

    test("strictly excludes private incidents and alerts from recurring postmortem prevention findings", () => {
      const fromRaw: Array<PostmortemPreventionGuideline> =
        extractRecurringPostmortemGuidelinesFromIncidents([
          {
            id: "inc-public-1",
            kind: "incident",
            isPrivate: false,
            reference: "incident #101",
            serviceId: SERVICE_ID.toString(),
            serviceName: "checkout",
            postmortemNote:
              "## Prevention\n- Cap Postgres connection pool size per worker pod.\n- Add circuit breaker around payment retries.",
          },
          {
            id: "inc-public-2",
            kind: "incident",
            isPrivate: false,
            reference: "incident #108",
            serviceId: SERVICE_ID.toString(),
            serviceName: "checkout",
            postmortemNote:
              "## Action Items\n- Cap Postgres connection pool size per worker pod.",
          },
          // Private incidents MUST NEVER contribute even when recurring 3x!
          {
            id: "inc-private-1",
            kind: "incident",
            isPrivate: true,
            reference: "incident #201",
            postmortemNote:
              "## Prevention\n- Secret incident takeaway that must never leak.",
          },
          {
            id: "inc-private-2",
            kind: "incident",
            isPrivate: true,
            reference: "incident #202",
            postmortemNote:
              "## Prevention\n- Secret incident takeaway that must never leak.",
          },
          {
            id: "inc-private-3",
            kind: "incident",
            isPrivate: true,
            reference: "incident #203",
            postmortemNote:
              "## Prevention\n- Secret incident takeaway that must never leak.",
          },
          // Alerts MUST NEVER contribute!
          {
            id: "alert-1",
            kind: "alert",
            isPrivate: false,
            postmortemNote: "## Prevention\n- Alert takeaway must never leak.",
          },
          {
            id: "alert-2",
            kind: "alert",
            isPrivate: false,
            postmortemNote: "## Prevention\n- Alert takeaway must never leak.",
          },
        ]);

      expect(fromRaw).toHaveLength(1);
      expect(fromRaw[0]!.takeaway).toBe(
        "Cap Postgres connection pool size per worker pod.",
      );
      expect(fromRaw[0]!.occurrenceCount).toBe(2);

      // Also verify defensive exclusion in extractRecurringPostmortemGuidelines(ServiceLessons).
      const privateCase: LearnedCase & { isPrivate?: boolean } = {
        kind: "incident",
        id: "priv-1",
        number: 501,
        reference: "incident #501",
        title: "Private outage",
        cause: "Classified",
        isConfirmedAnalysis: false,
        fix: null,
        fixDetails: null,
        postmortemTakeaway: {
          rootCause: "Classified",
          contributingFactors: [],
          preventionTakeaways: ["Confidential private incident instruction"],
        },
        happenedAt: NOW,
        isPrivate: true,
      };
      const privateCase2: LearnedCase & { isPrivate?: boolean } = {
        ...privateCase,
        id: "priv-2",
        number: 502,
        reference: "incident #502",
      };
      const alertCase: LearnedCase = {
        kind: "alert",
        id: "al-1",
        number: 901,
        reference: "alert #901",
        title: "Alert noise",
        cause: "Spike",
        isConfirmedAnalysis: false,
        fix: null,
        fixDetails: null,
        postmortemTakeaway: {
          rootCause: null,
          contributingFactors: [],
          preventionTakeaways: ["Alert-sourced takeaway should be ignored"],
        },
        happenedAt: NOW,
      };
      const alertCase2: LearnedCase = {
        ...alertCase,
        id: "al-2",
        number: 902,
        reference: "alert #902",
      };
      const publicCase1: LearnedCase = {
        kind: "incident",
        id: "pub-1",
        number: 11,
        reference: "incident #11",
        title: "Checkout timeout",
        cause: "Missing HTTP timeout",
        isConfirmedAnalysis: false,
        fix: null,
        fixDetails: null,
        postmortemTakeaway: {
          rootCause: "Missing HTTP timeout",
          contributingFactors: [],
          preventionTakeaways: [
            "Enforce explicit request timeouts on every outbound HTTP client.",
          ],
        },
        happenedAt: NOW,
      };
      const publicCase2: LearnedCase = {
        ...publicCase1,
        id: "pub-2",
        number: 12,
        reference: "incident #12",
      };

      const serviceLessons: Array<ServiceLessons> = [
        {
          service: { id: SERVICE_ID.toString(), name: "checkout" },
          failureModes: [
            { cases: [privateCase, privateCase2] },
            { cases: [alertCase, alertCase2] },
            { cases: [publicCase1, publicCase2] },
          ],
        },
      ];

      const extracted: Array<PostmortemPreventionGuideline> =
        extractRecurringPostmortemGuidelines(serviceLessons);

      expect(extracted).toHaveLength(1);
      expect(extracted[0]!.takeaway).toBe(
        "Enforce explicit request timeouts on every outbound HTTP client.",
      );
    });

    test("sanitizeReadAudienceForGuidelines strips Incident/Alert/Episode named overrides so private records can never bypass ReadAudience", () => {
      const dirty: ReadAudience = makeReadAudience({
        ownedOnlyPermissions: ["ReadIncident"],
        named: {
          Incident: ["private-incident-id"],
          Alert: ["private-alert-id"],
          IncidentEpisode: ["ep-1"],
          AlertEpisode: ["aep-1"],
          Service: [SERVICE_ID.toString()],
        },
      });

      const clean: ReadAudience = sanitizeReadAudienceForGuidelines(dirty);

      expect(clean.named["Incident"]).toBeUndefined();
      expect(clean.named["Alert"]).toBeUndefined();
      expect(clean.named["IncidentEpisode"]).toBeUndefined();
      expect(clean.named["AlertEpisode"]).toBeUndefined();
      expect(clean.named["Service"]).toEqual([SERVICE_ID.toString()]);
    });
  });

  describe("end-to-end PR synthesis, PolicyGateway, and CodeHostWriter", () => {
    test("aggregates confirmed lessons + recurring non-private postmortems, checks PolicyGateway, preserves human AGENTS.md content, and opens PR via CodeHostWriter", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.CodingConvention,
            summary: "Use OneUptimeDate.getCurrentDate()",
            guidance:
              "Call OneUptimeDate.getCurrentDate() instead of new Date() in server code.",
            filePatterns: ["packages/Common/Server"],
            humanConfirmed: true,
            confidence: 0.95,
          },
          // Unconfirmed single occurrence -> should NOT be promoted!
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.Other,
            summary: "Low-signal unconfirmed note",
            guidance:
              "Single unconfirmed suggestion that must be filtered out.",
            humanConfirmed: false,
            confidence: 0.65,
          },
        ],
      });

      // Record a second lesson twice so reinforcementCount === 2 and confidence >= 0.75.
      const recurringCandidate: CodeRepositoryLessonCandidate = {
        source: CodeRepositoryLessonSource.HumanMergedEdit,
        category: CodeRepositoryLessonCategory.TestPattern,
        summary: "Avoid unseeded randomness in tests",
        guidance:
          "Use deterministic fixtures rather than unseeded Math.random() in Jest tests.",
        humanConfirmed: false,
        confidence: 0.8,
      };
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: addDays(NOW, -2),
        candidates: [recurringCandidate],
      });
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [recurringCandidate],
      });

      // Mock linked service discovery + recurring non-private postmortem in ServiceKnowledge.
      const linkedService: Service = new Service();
      linkedService.id = SERVICE_ID;
      linkedService.name = "Checkout API";
      linkedService.repositoryUrl = URL.fromString(
        "https://github.com/acme/checkout-api",
      );
      jest.spyOn(ServiceService, "findBy").mockResolvedValue([linkedService]);

      const serviceKnowledgeSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(ServiceKnowledge, "read")
        .mockResolvedValue([
          {
            service: { id: SERVICE_ID.toString(), name: "Checkout API" },
            failureModes: [
              {
                cases: [
                  {
                    kind: "incident",
                    id: "inc-1",
                    number: 41,
                    reference: "incident #41",
                    title: "DB pool exhausted",
                    cause: "Unbounded pool",
                    isConfirmedAnalysis: false,
                    fix: null,
                    fixDetails: null,
                    postmortemTakeaway: {
                      rootCause: "Unbounded pool",
                      contributingFactors: [],
                      preventionTakeaways: [
                        "Always configure explicit statement_timeout on Postgres pools.",
                      ],
                    },
                    happenedAt: NOW,
                  },
                  {
                    kind: "incident",
                    id: "inc-2",
                    number: 45,
                    reference: "incident #45",
                    title: "DB pool exhausted again",
                    cause: "Unbounded pool",
                    isConfirmedAnalysis: false,
                    fix: null,
                    fixDetails: null,
                    postmortemTakeaway: {
                      rootCause: "Unbounded pool",
                      contributingFactors: [],
                      preventionTakeaways: [
                        "Always configure explicit statement_timeout on Postgres pools.",
                      ],
                    },
                    happenedAt: NOW,
                  },
                ],
              },
            ],
          },
        ]);

      const humanAgentsMd: string =
        "# Checkout API Guidelines\n\n- Never commit directly to main.\n";
      const host: MockCodeHost = createMockCodeHost({
        existingAgentsMd: humanAgentsMd,
        existingBlobSha: "sha-existing-1",
      });

      const policySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        PolicyGatewayService,
        "evaluate",
      );

      const result: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          reader: host.reader,
          writer: host.writer,
        });

      expect(result.proposed).toBe(true);
      expect(result.skippedReason).toBeUndefined();
      expect(result.eligibleLessonCount).toBe(2);
      expect(result.humanConfirmedLessonCount).toBe(1);
      expect(result.recurringLessonCount).toBe(1);
      expect(result.eligiblePostmortemCount).toBe(1);
      expect(result.baseBranchName).toBe("main");
      expect(result.branchName?.startsWith(GUIDELINES_BRANCH_PREFIX)).toBe(
        true,
      );
      expect(result.branchName).not.toBe("main");
      expect(result.commitSha).toBe("commit-sha-9999");
      expect(result.pullRequest).toEqual({
        id: 9001,
        number: 77,
        htmlUrl: "https://github.com/acme/checkout-api/pull/77",
        title:
          "docs(agents): update AGENTS.md with verified repository guidelines",
        state: PullRequestState.Open,
      });

      // Verify ServiceKnowledge.read received a sanitized project-wide ReadAudience.
      expect(serviceKnowledgeSpy).toHaveBeenCalledTimes(1);
      const skArgs: { readAudience?: ReadAudience } = serviceKnowledgeSpy.mock
        .calls[0]![0] as {
        readAudience?: ReadAudience;
      };
      expect(skArgs.readAudience?.projectId).toBe(PROJECT_ID.toString());
      expect(skArgs.readAudience?.named).toEqual({});

      // Verify PolicyGatewayService evaluated the write before creating the branch.
      expect(policySpy).toHaveBeenCalledTimes(1);
      const policyReq: PolicyEvaluationRequest = policySpy.mock
        .calls[0]![0] as PolicyEvaluationRequest;
      expect(policyReq.plane).toBe(PolicyExecutionPlane.CodeWrite);
      expect(policyReq.action).toBe(GUIDELINES_POLICY_ACTION);
      expect(policyReq.target?.branchName).toBe(result.branchName);
      expect(policyReq.target?.defaultBranchName).toBe("main");
      expect(policyReq.target?.filePaths).toEqual([AGENTS_MD_FILE_PATH]);
      expect(
        PolicyGatewayService.getRecentAuditRecords(PROJECT_ID).length,
      ).toBe(1);

      // Verify CodeHostWriter branch -> blob check -> commit -> PR flow.
      expect(host.createBranch).toHaveBeenCalledWith({
        branchName: result.branchName,
        fromBranchName: "main",
      });
      expect(host.commitFiles).toHaveBeenCalledTimes(1);
      const commitArg: Parameters<CodeHostWriter["commitFiles"]>[0] =
        host.commitFiles.mock.calls[0]![0];
      expect(commitArg.branchName).toBe(result.branchName);
      expect(commitArg.expected).toEqual([
        { filePath: AGENTS_MD_FILE_PATH, blobSha: "sha-existing-1" },
      ]);
      const committedContent: string = commitArg.files[0]!.content;
      expect(committedContent.startsWith(humanAgentsMd)).toBe(true);
      expect(committedContent).toContain(AGENTS_MD_START_MARKER);
      expect(committedContent).toContain(AGENTS_MD_END_MARKER);
      expect(committedContent).toContain("OneUptimeDate.getCurrentDate()");
      expect(committedContent).toContain("Avoid unseeded randomness in tests");
      expect(committedContent).toContain(
        "Always configure explicit statement_timeout on Postgres pools.",
      );
      expect(committedContent).not.toContain("Low-signal unconfirmed note");

      expect(host.openPullRequest).toHaveBeenCalledTimes(1);
      expect(createPrSpy).toHaveBeenCalledTimes(1);
    });

    test("creates AGENTS.md cleanly when repository does not have one yet", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.DomainInvariant,
            summary: "Validate tenantId on cache reads",
            guidance:
              "Always include projectId in cache keys to avoid cross-tenant reads.",
            humanConfirmed: true,
          },
        ],
      });

      const host: MockCodeHost = createMockCodeHost({
        existingAgentsMd: null,
        existingBlobSha: null,
      });

      const result: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });

      expect(result.proposed).toBe(true);
      expect(result.mergeResult?.createdFile).toBe(true);
      expect(result.pullRequest?.title).toBe(
        "docs(agents): create AGENTS.md with verified repository guidelines",
      );
      expect(host.commitFiles).toHaveBeenCalledTimes(1);
    });

    test("skips cleanly with already-up-to-date when AGENTS.md already contains all eligible lessons (strict idempotency)", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.CodingConvention,
            summary: "Explicit return types",
            guidance:
              "Always declare explicit return types on exported functions.",
            humanConfirmed: true,
          },
        ],
      });

      const existingRendered: string = AgentsMdUpdater.merge({
        existingContent: "# Human Rules\n\n- Keep PRs small.\n",
        guidelines: [
          {
            category: AgentsMdGuidelineCategory.CodingConventions,
            summary: "Explicit return types",
            guidance:
              "Always declare explicit return types on exported functions.",
          },
        ],
      }).content;

      const host: MockCodeHost = createMockCodeHost({
        existingAgentsMd: existingRendered,
      });
      const policySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        PolicyGatewayService,
        "evaluate",
      );

      const result: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });

      expect(result.proposed).toBe(false);
      expect(result.skippedReason).toBe("already-up-to-date");
      expect(result.mergeResult?.changed).toBe(false);
      expect(policySpy).not.toHaveBeenCalled();
      expect(host.createBranch).not.toHaveBeenCalled();
      expect(host.commitFiles).not.toHaveBeenCalled();
      expect(host.openPullRequest).not.toHaveBeenCalled();
    });

    test("blocks branch/commit/PR creation when PolicyGatewayService denies the proposal (e.g., change freeze or deny rule)", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.CodingConvention,
            summary: "Strict imports",
            guidance: "Keep all imports at the top of every TypeScript module.",
            humanConfirmed: true,
          },
        ],
      });

      // Configure an active change-freeze window on PolicyGatewayService.
      PolicyGatewayService.setProjectFreezeWindows(PROJECT_ID, [
        {
          id: "freeze-1",
          name: "Peak Holiday Freeze",
          startsAt: addDays(NOW, -1).toISOString(),
          endsAt: addDays(NOW, 1).toISOString(),
          effect: PolicyDecisionEffect.Deny,
        },
      ]);

      const host: MockCodeHost = createMockCodeHost({
        existingAgentsMd: "# Existing\n",
      });

      const result: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });

      expect(result.proposed).toBe(false);
      expect(result.skippedReason).toBe("policy-denied");
      expect(result.policyDecision?.denied).toBe(true);
      expect(result.detail).toContain("Peak Holiday Freeze");
      expect(host.createBranch).not.toHaveBeenCalled();
      expect(host.commitFiles).not.toHaveBeenCalled();
      expect(host.openPullRequest).not.toHaveBeenCalled();
      expect(createPrSpy).not.toHaveBeenCalled();
    });

    test("retries branch allocation with numeric suffix when initial branch name already exists on host", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.TestPattern,
            summary: "Isolate Jest spies",
            guidance: "Restore all Jest spies in afterEach hooks.",
            humanConfirmed: true,
          },
        ],
      });

      const host: MockCodeHost = createMockCodeHost({
        existingAgentsMd: "# Guide\n",
      });
      host.createBranch
        .mockResolvedValueOnce(false)
        .mockResolvedValueOnce(true);

      const result: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });

      expect(result.proposed).toBe(true);
      expect(host.createBranch).toHaveBeenCalledTimes(2);
      expect(result.branchName?.endsWith("-2")).toBe(true);
    });
  });

  describe("opt-in gates, open-PR cap, cooldown, and fail-closed safety", () => {
    test("skips when Project.enableAi is false", async () => {
      jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(makeProject(false));

      const host: MockCodeHost = createMockCodeHost();

      const result: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          reader: host.reader,
          writer: host.writer,
        });

      expect(result.proposed).toBe(false);
      expect(result.skippedReason).toBe("project-ai-disabled");
      expect(host.getFileContent).not.toHaveBeenCalled();
      expect(host.openPullRequest).not.toHaveBeenCalled();
    });

    test("enforces OpenPullRequestCap (paused when 0, capped when openCount >= limit)", async () => {
      jest
        .spyOn(CodeRepositoryService, "findOneBy")
        .mockResolvedValue(makeRepository({ maxOpenFixPullRequests: 0 }));

      const host: MockCodeHost = createMockCodeHost();
      const paused: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          reader: host.reader,
          writer: host.writer,
        });

      expect(paused.proposed).toBe(false);
      expect(paused.skippedReason).toBe("repository-fix-prs-paused");

      jest
        .spyOn(CodeRepositoryService, "findOneBy")
        .mockResolvedValue(makeRepository({ maxOpenFixPullRequests: 2 }));
      jest
        .spyOn(AIAgentTaskPullRequestService, "countBy")
        .mockResolvedValue(new PositiveNumber(2));

      const capped: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          reader: host.reader,
          writer: host.writer,
        });

      expect(capped.proposed).toBe(false);
      expect(capped.skippedReason).toBe("open-pull-request-cap-reached");
      expect(host.openPullRequest).not.toHaveBeenCalled();
    });

    test("enforces max 1 open AGENTS.md guideline PR per repository while ignoring non-guideline open PRs", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.CodingConvention,
            summary: "Use ObjectID",
            guidance: "Use ObjectID helpers rather than raw UUID strings.",
            humanConfirmed: true,
          },
        ],
      });

      const existingOpenGuidelinePr: AIAgentTaskPullRequest =
        new AIAgentTaskPullRequest();
      existingOpenGuidelinePr.headRefName =
        "oneuptime/agents-md-guidelines-20261120-a1b2c3d4";
      existingOpenGuidelinePr.pullRequestNumber = 55;
      existingOpenGuidelinePr.pullRequestUrl = URL.fromString(
        "https://github.com/acme/checkout-api/pull/55",
      );
      existingOpenGuidelinePr.pullRequestState = PullRequestState.Open;

      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValueOnce([existingOpenGuidelinePr])
        .mockResolvedValueOnce([]);

      const host: MockCodeHost = createMockCodeHost({
        existingAgentsMd: "# Guide\n",
      });

      const blocked: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });

      expect(blocked.proposed).toBe(false);
      expect(blocked.skippedReason).toBe("open-guideline-pr-exists");
      expect(blocked.existingOpenPullRequest?.number).toBe(55);
      expect(host.openPullRequest).not.toHaveBeenCalled();

      // An open regular fix PR should NOT trigger the guideline PR cap.
      const regularFixPr: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
      regularFixPr.headRefName = "oneuptime-fix-exception-deadbeef";
      regularFixPr.pullRequestNumber = 56;
      regularFixPr.pullRequestState = PullRequestState.Open;

      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValueOnce([regularFixPr])
        .mockResolvedValueOnce([]);

      const allowed: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });

      expect(allowed.proposed).toBe(true);
    });

    test("enforces 7-day per-repository cooldown from both Postgres PR history and cooldown cache, and permits proposals after cooldown expires", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.CodingConvention,
            summary: "Keep DTOs strict",
            guidance: "Avoid any on public TypeScript API boundaries.",
            humanConfirmed: true,
          },
        ],
      });

      // 1. Recent merged guideline PR from 3 days ago blocks via Postgres history.
      const recentMergedPr: AIAgentTaskPullRequest =
        new AIAgentTaskPullRequest();
      recentMergedPr.headRefName =
        "oneuptime/agents-md-guidelines-20261204-deadbeef";
      recentMergedPr.pullRequestState = PullRequestState.Merged;
      recentMergedPr.createdAt = addDays(NOW, -3);

      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValueOnce([])
        .mockResolvedValueOnce([recentMergedPr]);

      const host: MockCodeHost = createMockCodeHost({
        existingAgentsMd: "# Guide\n",
      });

      const blockedByDb: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });

      expect(blockedByDb.proposed).toBe(false);
      expect(blockedByDb.skippedReason).toBe("cooldown-active");
      expect(blockedByDb.cooldownEndsAt).toBe(addDays(NOW, 4).toISOString());
      expect(host.openPullRequest).not.toHaveBeenCalled();

      // 2. When no DB rows exist, a successful run writes cooldown cache; a repeat 2 days later is blocked!
      jest.spyOn(AIAgentTaskPullRequestService, "findBy").mockResolvedValue([]);

      const firstRun: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });
      expect(firstRun.proposed).toBe(true);

      const secondRunWithinCooldown: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: addDays(NOW, 2),
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });
      expect(secondRunWithinCooldown.proposed).toBe(false);
      expect(secondRunWithinCooldown.skippedReason).toBe("cooldown-active");

      // 3. After 8 days (> 7-day cooldown), proposal is allowed again!
      const afterCooldown: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: addDays(NOW, 8),
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });
      expect(afterCooldown.proposed).toBe(true);
    });

    test("fails closed when AGENTS.md read throws or blob SHA diverges concurrently, and rejects unsafe file paths", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.DomainInvariant,
            summary: "Validate webhooks",
            guidance:
              "Verify HMAC signatures on every inbound webhook payload.",
            humanConfirmed: true,
          },
        ],
      });

      // Unsafe target path rejected immediately.
      const host: MockCodeHost = createMockCodeHost();
      const badPath: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          filePath: ".github/workflows/ci.yml",
          now: NOW,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });
      expect(badPath.proposed).toBe(false);
      expect(badPath.skippedReason).toBe("invalid-file-path");

      // Transient AGENTS.md read failure fails closed (never overwrites existing human file).
      host.getFileContent.mockRejectedValueOnce(new Error("GitHub 502"));
      const readFailed: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });
      expect(readFailed.proposed).toBe(false);
      expect(readFailed.skippedReason).toBe("agents-md-read-failed");
      expect(host.commitFiles).not.toHaveBeenCalled();

      // Concurrent edit detected via mismatched blob SHA aborts before commit.
      const driftedHost: MockCodeHost = createMockCodeHost({
        existingAgentsMd: "# Human Guide\n",
        existingBlobSha: "sha-old",
        commitBlobSha: "sha-human-just-pushed",
      });
      const drifted: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          includePostmortems: false,
          reader: driftedHost.reader,
          writer: driftedHost.writer,
        });
      expect(drifted.proposed).toBe(false);
      expect(drifted.skippedReason).toBe("file-changed-concurrently");
      expect(driftedHost.commitFiles).not.toHaveBeenCalled();
      expect(driftedHost.openPullRequest).not.toHaveBeenCalled();
    });

    test("fails closed for postmortems when ReadAudienceReader throws without breaking verified lesson synthesis", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.CodingConvention,
            summary: "Prefer strict types",
            guidance: "Enable strict null checks and avoid implicit any.",
            humanConfirmed: true,
          },
        ],
      });

      jest
        .spyOn(ReadAudienceReader, "forSubject")
        .mockRejectedValue(new Error("permission store unavailable"));
      const serviceKnowledgeSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ServiceKnowledge,
        "read",
      );

      const host: MockCodeHost = createMockCodeHost({
        existingAgentsMd: "# Guide\n",
      });

      const result: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          reader: host.reader,
          writer: host.writer,
        });

      expect(result.proposed).toBe(true);
      expect(result.eligiblePostmortemCount).toBe(0);
      expect(serviceKnowledgeSpy).not.toHaveBeenCalled();
    });

    test("supports dryRun mode without touching PolicyGatewayService or CodeHostWriter mutations", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: NOW,
        candidates: [
          {
            source: CodeRepositoryLessonSource.ReviewComment,
            category: CodeRepositoryLessonCategory.TestPattern,
            summary: "Test fail-closed paths",
            guidance:
              "Add unit tests verifying fail-closed behavior on dependency errors.",
            humanConfirmed: true,
          },
        ],
      });

      const host: MockCodeHost = createMockCodeHost({
        existingAgentsMd: "# Human Guide\n",
      });
      const policySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        PolicyGatewayService,
        "evaluate",
      );

      const result: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          dryRun: true,
          includePostmortems: false,
          reader: host.reader,
          writer: host.writer,
        });

      expect(result.proposed).toBe(false);
      expect(result.skippedReason).toBe("dry-run");
      expect(result.mergeResult?.changed).toBe(true);
      expect(result.mergeResult?.addedCount).toBe(1);
      expect(policySpy).not.toHaveBeenCalled();
      expect(host.createBranch).not.toHaveBeenCalled();
      expect(host.commitFiles).not.toHaveBeenCalled();
      expect(host.openPullRequest).not.toHaveBeenCalled();
    });

    test("fails closed when tracked guideline PR lookup throws, rejects plain Git hosts, and respects ReadAudience service narrowing", async () => {
      // 1. Plain Git host without PR API is rejected cleanly.
      jest
        .spyOn(CodeRepositoryService, "findOneBy")
        .mockResolvedValueOnce(
          makeRepository({ repositoryHostedAt: CodeRepositoryType.Git }),
        );
      const gitResult: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
        });
      expect(gitResult.proposed).toBe(false);
      expect(gitResult.skippedReason).toBe("code-host-no-api");

      // 2. DB error while checking existing guideline PRs fails closed.
      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockRejectedValueOnce(new Error("postgres timeout"));
      const host: MockCodeHost = createMockCodeHost();
      const dbErrResult: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          reader: host.reader,
          writer: host.writer,
        });
      expect(dbErrResult.proposed).toBe(false);
      expect(dbErrResult.skippedReason).toBe("guideline-pr-state-unavailable");
      expect(host.openPullRequest).not.toHaveBeenCalled();

      // 3. Explicit caller-supplied services are filtered via ReadAudienceReader.readReadableIds.
      jest.spyOn(AIAgentTaskPullRequestService, "findBy").mockResolvedValue([]);
      const restrictedServiceId: string =
        "33330000-0000-4000-8000-000000000003";
      jest
        .spyOn(ReadAudienceReader, "readReadableIds")
        .mockResolvedValueOnce(new Set<string>([SERVICE_ID.toString()]));
      const skSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(ServiceKnowledge, "read")
        .mockResolvedValueOnce([]);

      const narrowedResult: SynthesizeGuidelinesResult =
        await RepoGuidelinesSynthesizer.proposeForRepository({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          now: NOW,
          services: [
            { id: SERVICE_ID.toString(), name: "Public Service" },
            { id: restrictedServiceId, name: "Restricted Service" },
          ],
          readAudience: makeReadAudience({
            ownedOnlyPermissions: ["ReadService"],
            named: { Incident: ["must-be-stripped"] },
          }),
          reader: host.reader,
          writer: host.writer,
        });

      expect(narrowedResult.proposed).toBe(false);
      expect(narrowedResult.skippedReason).toBe("no-eligible-guidelines");
      expect(skSpy).toHaveBeenCalledTimes(1);
      const passedToSk: {
        services: Array<{ id: string; name: string }>;
        readAudience?: ReadAudience;
      } = skSpy.mock.calls[0]![0] as {
        services: Array<{ id: string; name: string }>;
        readAudience?: ReadAudience;
      };
      expect(passedToSk.services).toEqual([
        { id: SERVICE_ID.toString(), name: "Public Service" },
      ]);
      expect(passedToSk.readAudience?.named["Incident"]).toBeUndefined();
    });

    test("proposeForProject evaluates connected repositories independently and skips when AI is disabled", async () => {
      jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValueOnce(makeProject(false));
      const disabledSummary: ProjectGuidelinesSynthesisSummary =
        await RepoGuidelinesSynthesizer.proposeForProject({
          projectId: PROJECT_ID,
          now: NOW,
        });
      expect(disabledSummary.evaluatedCount).toBe(0);
      expect(disabledSummary.proposedCount).toBe(0);

      jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(makeProject(true));
      jest
        .spyOn(CodeRepositoryService, "findBy")
        .mockResolvedValue([makeRepository()]);
      const repoSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(RepoGuidelinesSynthesizer, "proposeForRepository")
        .mockResolvedValueOnce({
          proposed: true,
          eligibleLessonCount: 2,
          humanConfirmedLessonCount: 1,
          recurringLessonCount: 1,
          eligiblePostmortemCount: 0,
        });

      const summary: ProjectGuidelinesSynthesisSummary =
        await RepoGuidelinesSynthesizer.proposeForProject({
          projectId: PROJECT_ID,
          now: NOW,
        });

      expect(repoSpy).toHaveBeenCalledTimes(1);
      expect(summary.evaluatedCount).toBe(1);
      expect(summary.proposedCount).toBe(1);
    });
  });
});
