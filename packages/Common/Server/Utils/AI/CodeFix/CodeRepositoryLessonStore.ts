import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import Incident from "../../../../Models/DatabaseModels/Incident";
import AIRunType from "../../../../Types/AI/AIRunType";
import CarriedRecords, {
  CarriedRecordIds,
} from "../../../../Types/AI/CarriedRecords";
import {
  CONFIRMED_LESSON_TTL_DAYS,
  CodeRepositoryLesson,
  CodeRepositoryLessonCandidate,
  CodeRepositoryLessonCategory,
  CodeRepositoryLessonSource,
  DEFAULT_LESSON_TTL_DAYS,
  MAX_LESSONS_PER_REPOSITORY,
  MIN_ACTIVE_LESSON_CONFIDENCE,
  MergeCodeRepositoryLessonResult,
  RankedCodeRepositoryLesson,
  clampLessonConfidence,
  computeDecayedConfidence,
  createCodeRepositoryLesson,
  isLessonExpired,
  mergeOrReinforceLesson,
  parseCodeRepositoryLesson,
  rankLessonsForFiles,
} from "../../../../Types/AI/CodeRepositoryLesson";
import {
  CodeTaskFileChange,
  CodeTaskFileDiff,
} from "../../../../Types/AI/CodeTask";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import { CodeHost } from "../../../../Types/CodeRepository/CodeHost";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import AIRunService from "../../../Services/AIRunService";
import AlertService from "../../../Services/AlertService";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import IncidentService from "../../../Services/IncidentService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import CodeHostAccess, {
  CODE_HOST_REPOSITORY_SELECT,
  CodeHostConnectionApi,
} from "../../CodeRepository/CodeHost/CodeHostAccess";
import {
  CodeHostChangedFile,
  CodeHostCommitFile,
  CodeHostCommitRange,
  CodeHostCommitSummary,
} from "../../CodeRepository/CodeHost/CodeHostTypes";
import ForgejoApi from "../../CodeRepository/CodeHost/ForgejoApi";
import GitLabApi from "../../CodeRepository/CodeHost/GitLabApi";
import GitHubUtil, {
  GitHubInstallationToken,
} from "../../CodeRepository/GitHub/GitHub";
import GitHubCommits, {
  GitHubChangedFileWithPatch,
  GitHubCommitSummary,
  GitHubPullRequestComment,
  GitHubPullRequestCommit,
} from "../../CodeRepository/GitHub/GitHubCommits";
import GitHubInstallationBinding from "../../CodeRepository/GitHub/GitHubInstallationBinding";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import { DATA_SECURITY_FIX_TASK_TYPES } from "../AIRunOutputReadFilter";
import CodeRepositoryLessonExtractor, {
  ChangedFileSnapshot,
  HumanCommitSnapshot,
  HumanFollowUpCommitsResult,
  PullRequestReviewCommentInput,
} from "./CodeRepositoryLessonExtractor";

/*
 * Tenant- and repository-scoped PR learning memory store (Issue #13190).
 *
 * Persists bounded, redacted engineering lessons per (projectId,
 * codeRepositoryId) in GlobalCache with durable TTL (zero Postgres schema
 * changes) plus an optional injectable storage backend for deterministic tests
 * and future persistence swaps.
 *
 * Privacy guarantees (fail-closed):
 *   - Strictly partitioned by (projectId, codeRepositoryId) on both key and
 *     deserialized record validation.
 *   - Skips any PR without a CodeFix AIRun (personal chat PRs), any PR from a
 *     security case or Data Security issue, and any PR whose originating run or
 *     row carries private or deleted incidents/alerts.
 */

export const CODE_REPOSITORY_LESSON_CACHE_NAMESPACE: string =
  "code-repository-lessons";

export const DEFAULT_LESSON_STORE_TTL_SECONDS: number =
  DEFAULT_LESSON_TTL_DAYS * 24 * 60 * 60;

export const CONFIRMED_LESSON_STORE_TTL_SECONDS: number =
  CONFIRMED_LESSON_TTL_DAYS * 24 * 60 * 60;

const MAX_INDIVIDUAL_COMMIT_FETCHES: number = 5;
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

export interface CodeRepositoryLessonStorageBackend {
  get(namespace: string, key: string): Promise<string | null>;
  set(
    namespace: string,
    key: string,
    value: string,
    expiresInSeconds: number,
  ): Promise<void>;
  delete?(namespace: string, key: string): Promise<void>;
}

export interface LessonPrivacyCheckInput {
  hasPrivateCarriedRecords?: boolean | undefined;
  carriedIncidentIds?: ReadonlyArray<string> | undefined;
  carriedAlertIds?: ReadonlyArray<string> | undefined;
  verifiedNonPrivate?: boolean | undefined;
  securityCaseId?: string | undefined;
  dataSecurityIssueId?: string | undefined;
  runType?: AIRunType | undefined;
}

export interface RecordLessonsResult {
  recorded: Array<CodeRepositoryLesson>;
  addedCount: number;
  reinforcedCount: number;
  evictedCount: number;
  skippedReason?: string | undefined;
}

export interface PullRequestLearningEligibility {
  eligible: boolean;
  reason?: string | undefined;
  originalRun?: AIRun | null | undefined;
}

export interface PullRequestLearningReader {
  botLogins?: ReadonlyArray<string> | undefined;
  listCommits(): Promise<Array<HumanCommitSnapshot>>;
  compareWithPatches(data: {
    base: string;
    head: string;
  }): Promise<Array<ChangedFileSnapshot>>;
  getCommitWithPatches(sha: string): Promise<Array<ChangedFileSnapshot>>;
  listReviewComments(): Promise<Array<PullRequestReviewCommentInput>>;
}

// In-memory backend for unit tests and isolated execution.
export function createInMemoryLessonStorageBackend(): CodeRepositoryLessonStorageBackend {
  const entries: Map<string, { value: string; expiresAtMs: number }> =
    new Map();

  return {
    get: async (namespace: string, key: string): Promise<string | null> => {
      const fullKey: string = `${namespace}:${key}`;
      const found: { value: string; expiresAtMs: number } | undefined =
        entries.get(fullKey);

      if (!found) {
        return null;
      }

      if (found.expiresAtMs > 0 && Date.now() > found.expiresAtMs) {
        entries.delete(fullKey);
        return null;
      }

      return found.value;
    },
    set: async (
      namespace: string,
      key: string,
      value: string,
      expiresInSeconds: number,
    ): Promise<void> => {
      const fullKey: string = `${namespace}:${key}`;
      entries.set(fullKey, {
        value,
        expiresAtMs:
          expiresInSeconds > 0 ? Date.now() + expiresInSeconds * 1000 : 0,
      });
    },
    delete: async (namespace: string, key: string): Promise<void> => {
      entries.delete(`${namespace}:${key}`);
    },
  };
}

const DEFAULT_GLOBAL_CACHE_BACKEND: CodeRepositoryLessonStorageBackend = {
  get: async (namespace: string, key: string): Promise<string | null> => {
    try {
      return await GlobalCache.getString(namespace, key);
    } catch (error) {
      logger.debug(
        `CodeRepositoryLessonStore: cache read unavailable for ${key}: ${error}`,
      );
      return null;
    }
  },
  set: async (
    namespace: string,
    key: string,
    value: string,
    expiresInSeconds: number,
  ): Promise<void> => {
    try {
      await GlobalCache.setString(namespace, key, value, {
        expiresInSeconds,
      });
    } catch (error) {
      logger.debug(
        `CodeRepositoryLessonStore: cache write unavailable for ${key}: ${error}`,
      );
    }
  },
  delete: async (namespace: string, key: string): Promise<void> => {
    try {
      await GlobalCache.deleteKey(namespace, key);
    } catch (error) {
      logger.debug(
        `CodeRepositoryLessonStore: cache delete unavailable for ${key}: ${error}`,
      );
    }
  },
};

function normalizeId(value: ObjectID | string | null | undefined): string {
  if (!value) {
    return "";
  }

  const text: string =
    value instanceof ObjectID ? value.toString() : String(value);

  return text.trim().toLowerCase();
}

export default class CodeRepositoryLessonStore {
  private static storageBackendForTests: CodeRepositoryLessonStorageBackend | null =
    null;

  public static setStorageBackendForTests(
    backend: CodeRepositoryLessonStorageBackend | null,
  ): void {
    CodeRepositoryLessonStore.storageBackendForTests = backend;
  }

  public static getStorageKey(
    projectId: ObjectID | string,
    codeRepositoryId: ObjectID | string,
  ): string | null {
    const normalizedProjectId: string = normalizeId(projectId);
    const normalizedRepoId: string = normalizeId(codeRepositoryId);

    if (!normalizedProjectId || !normalizedRepoId) {
      return null;
    }

    return `${normalizedProjectId}:${normalizedRepoId}`;
  }

  /*
   * Evaluates explicit caller privacy metadata before persisting repository
   * lessons. Fails closed if private or unverified carried incidents/alerts
   * or restricted security scopes are present.
   */
  public static checkPrivacyInput(
    privacy: LessonPrivacyCheckInput | undefined,
  ): string | null {
    if (!privacy) {
      return null;
    }

    if (privacy.hasPrivateCarriedRecords === true) {
      return "private-carried-records";
    }

    if (privacy.securityCaseId) {
      return "security-case-scope";
    }

    if (privacy.dataSecurityIssueId) {
      return "data-security-issue-scope";
    }

    if (privacy.runType && privacy.runType !== AIRunType.CodeFix) {
      return "non-codefix-run";
    }

    const carriedIncidents: number = privacy.carriedIncidentIds?.length || 0;
    const carriedAlerts: number = privacy.carriedAlertIds?.length || 0;

    if (
      (carriedIncidents > 0 || carriedAlerts > 0) &&
      privacy.verifiedNonPrivate !== true
    ) {
      return "unverified-carried-records";
    }

    return null;
  }

  /*
   * Records one or more lesson candidates into the repository's bounded lesson
   * store, deduplicating by fingerprint and reinforcing existing matches.
   */
  @CaptureSpan()
  public static async recordLessons(data: {
    projectId: ObjectID | string;
    codeRepositoryId: ObjectID | string;
    candidates: ReadonlyArray<CodeRepositoryLessonCandidate>;
    now?: Date | undefined;
    maxLessons?: number | undefined;
    ttlDays?: number | undefined;
    privacy?: LessonPrivacyCheckInput | undefined;
    backend?: CodeRepositoryLessonStorageBackend | undefined;
  }): Promise<RecordLessonsResult> {
    const projectId: string = normalizeId(data.projectId);
    const codeRepositoryId: string = normalizeId(data.codeRepositoryId);

    if (!projectId || !codeRepositoryId) {
      return {
        recorded: [],
        addedCount: 0,
        reinforcedCount: 0,
        evictedCount: 0,
        skippedReason: "invalid-scope",
      };
    }

    const privacyBlockReason: string | null =
      CodeRepositoryLessonStore.checkPrivacyInput(data.privacy);

    if (privacyBlockReason) {
      return {
        recorded: [],
        addedCount: 0,
        reinforcedCount: 0,
        evictedCount: 0,
        skippedReason: privacyBlockReason,
      };
    }

    if (!Array.isArray(data.candidates) || data.candidates.length === 0) {
      return {
        recorded: [],
        addedCount: 0,
        reinforcedCount: 0,
        evictedCount: 0,
      };
    }

    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const backend: CodeRepositoryLessonStorageBackend =
      CodeRepositoryLessonStore.resolveBackend(data.backend);
    const maxLessons: number = Math.max(
      1,
      Math.floor(data.maxLessons ?? MAX_LESSONS_PER_REPOSITORY),
    );

    let current: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.readRawLessons({
        projectId,
        codeRepositoryId,
        backend,
      });

    const recorded: Array<CodeRepositoryLesson> = [];
    let addedCount: number = 0;
    let reinforcedCount: number = 0;
    let evictedCount: number = 0;

    for (const candidate of data.candidates) {
      const created: CodeRepositoryLesson | null = createCodeRepositoryLesson({
        projectId,
        codeRepositoryId,
        candidate,
        now,
        ttlDays: data.ttlDays,
      });

      if (!created) {
        continue;
      }

      const merged: MergeCodeRepositoryLessonResult = mergeOrReinforceLesson(
        current,
        created,
        {
          now,
          maxLessons,
          ttlDays: data.ttlDays,
        },
      );

      current = merged.lessons;
      recorded.push(merged.mergedLesson);
      evictedCount += merged.evictedCount;

      if (merged.wasReinforced) {
        reinforcedCount++;
      } else {
        addedCount++;
      }
    }

    if (recorded.length > 0) {
      await CodeRepositoryLessonStore.writeRawLessons({
        projectId,
        codeRepositoryId,
        lessons: current,
        backend,
      });
    }

    return {
      recorded,
      addedCount,
      reinforcedCount,
      evictedCount,
    };
  }

  /*
   * Lists lessons scoped strictly to (projectId, codeRepositoryId). Expired
   * lessons are omitted by default.
   */
  @CaptureSpan()
  public static async listLessons(
    projectId: ObjectID | string,
    codeRepositoryId: ObjectID | string,
    options?: {
      now?: Date | undefined;
      includeExpired?: boolean | undefined;
      minConfidence?: number | undefined;
      categories?: ReadonlyArray<CodeRepositoryLessonCategory> | undefined;
      sources?: ReadonlyArray<CodeRepositoryLessonSource> | undefined;
      limit?: number | undefined;
      backend?: CodeRepositoryLessonStorageBackend | undefined;
    },
  ): Promise<Array<CodeRepositoryLesson>> {
    const normalizedProjectId: string = normalizeId(projectId);
    const normalizedRepoId: string = normalizeId(codeRepositoryId);

    if (!normalizedProjectId || !normalizedRepoId) {
      return [];
    }

    const now: Date = options?.now || OneUptimeDate.getCurrentDate();
    const backend: CodeRepositoryLessonStorageBackend =
      CodeRepositoryLessonStore.resolveBackend(options?.backend);

    const raw: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.readRawLessons({
        projectId: normalizedProjectId,
        codeRepositoryId: normalizedRepoId,
        backend,
      });

    const categorySet: ReadonlySet<CodeRepositoryLessonCategory> | null =
      options?.categories && options.categories.length > 0
        ? new Set<CodeRepositoryLessonCategory>(options.categories)
        : null;
    const sourceSet: ReadonlySet<CodeRepositoryLessonSource> | null =
      options?.sources && options.sources.length > 0
        ? new Set<CodeRepositoryLessonSource>(options.sources)
        : null;

    const filtered: Array<CodeRepositoryLesson> = raw.filter(
      (lesson: CodeRepositoryLesson): boolean => {
        if (!options?.includeExpired && isLessonExpired(lesson, now)) {
          return false;
        }

        if (categorySet && !categorySet.has(lesson.category)) {
          return false;
        }

        if (sourceSet && !sourceSet.has(lesson.source)) {
          return false;
        }

        if (options?.minConfidence !== undefined) {
          const decayed: number = computeDecayedConfidence(lesson, now);

          if (decayed < options.minConfidence) {
            return false;
          }
        }

        return true;
      },
    );

    filtered.sort(
      (a: CodeRepositoryLesson, b: CodeRepositoryLesson): number => {
        if (a.humanConfirmed !== b.humanConfirmed) {
          return a.humanConfirmed ? -1 : 1;
        }

        const confDiff: number =
          computeDecayedConfidence(b, now) - computeDecayedConfidence(a, now);

        if (Math.abs(confDiff) > 0.0001) {
          return confDiff;
        }

        const timeDiff: number =
          Date.parse(b.lastReinforcedAt) - Date.parse(a.lastReinforcedAt);

        if (timeDiff !== 0) {
          return timeDiff;
        }

        return a.fingerprint.localeCompare(b.fingerprint);
      },
    );

    if (options?.limit !== undefined) {
      return filtered.slice(0, Math.max(0, Math.floor(options.limit)));
    }

    return filtered;
  }

  /*
   * Marks a lesson as human-confirmed, boosting its confidence and extending
   * its TTL so verified repository conventions survive longer.
   */
  @CaptureSpan()
  public static async confirmLesson(data: {
    projectId: ObjectID | string;
    codeRepositoryId: ObjectID | string;
    lessonId: string;
    now?: Date | undefined;
    backend?: CodeRepositoryLessonStorageBackend | undefined;
  }): Promise<CodeRepositoryLesson | null> {
    const projectId: string = normalizeId(data.projectId);
    const codeRepositoryId: string = normalizeId(data.codeRepositoryId);
    const targetId: string = (data.lessonId || "").trim();

    if (!projectId || !codeRepositoryId || !targetId) {
      return null;
    }

    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const nowIso: string = now.toISOString();
    const backend: CodeRepositoryLessonStorageBackend =
      CodeRepositoryLessonStore.resolveBackend(data.backend);

    const lessons: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.readRawLessons({
        projectId,
        codeRepositoryId,
        backend,
      });

    const index: number = lessons.findIndex(
      (lesson: CodeRepositoryLesson): boolean => {
        return lesson.id === targetId || lesson.fingerprint === targetId;
      },
    );

    if (index < 0) {
      return null;
    }

    const existing: CodeRepositoryLesson = lessons[index]!;
    const updated: CodeRepositoryLesson = {
      ...existing,
      humanConfirmed: true,
      confidence: clampLessonConfidence(Math.max(existing.confidence, 0.95)),
      updatedAt: nowIso,
      lastReinforcedAt: nowIso,
      expiresAt: new Date(
        now.getTime() + CONFIRMED_LESSON_TTL_DAYS * DAY_IN_MS,
      ).toISOString(),
    };

    lessons[index] = updated;

    await CodeRepositoryLessonStore.writeRawLessons({
      projectId,
      codeRepositoryId,
      lessons,
      backend,
    });

    return updated;
  }

  /*
   * Removes a lesson from the repository store so noisy or outdated guidance
   * is no longer injected into future coding-agent runs.
   */
  @CaptureSpan()
  public static async dismissLesson(data: {
    projectId: ObjectID | string;
    codeRepositoryId: ObjectID | string;
    lessonId: string;
    backend?: CodeRepositoryLessonStorageBackend | undefined;
  }): Promise<boolean> {
    const projectId: string = normalizeId(data.projectId);
    const codeRepositoryId: string = normalizeId(data.codeRepositoryId);
    const targetId: string = (data.lessonId || "").trim();

    if (!projectId || !codeRepositoryId || !targetId) {
      return false;
    }

    const backend: CodeRepositoryLessonStorageBackend =
      CodeRepositoryLessonStore.resolveBackend(data.backend);

    const lessons: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.readRawLessons({
        projectId,
        codeRepositoryId,
        backend,
      });

    const remaining: Array<CodeRepositoryLesson> = lessons.filter(
      (lesson: CodeRepositoryLesson): boolean => {
        return lesson.id !== targetId && lesson.fingerprint !== targetId;
      },
    );

    if (remaining.length === lessons.length) {
      return false;
    }

    await CodeRepositoryLessonStore.writeRawLessons({
      projectId,
      codeRepositoryId,
      lessons: remaining,
      backend,
    });

    return true;
  }

  /*
   * Retrieves the top ranked lessons relevant to a set of target files for
   * P2.2 CodeAgentMemoryContextBuilder and P2.3 RepoGuidelinesSynthesizer.
   */
  @CaptureSpan()
  public static async getTopLessonsForFiles(
    projectId: ObjectID | string,
    codeRepositoryId: ObjectID | string,
    filePaths: ReadonlyArray<string>,
    limit: number = 10,
    options?: {
      now?: Date | undefined;
      minConfidence?: number | undefined;
      categories?: ReadonlyArray<CodeRepositoryLessonCategory> | undefined;
      sources?: ReadonlyArray<CodeRepositoryLessonSource> | undefined;
      includeUnmatchedFiles?: boolean | undefined;
      backend?: CodeRepositoryLessonStorageBackend | undefined;
    },
  ): Promise<Array<RankedCodeRepositoryLesson>> {
    const now: Date = options?.now || OneUptimeDate.getCurrentDate();
    const activeLessons: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.listLessons(projectId, codeRepositoryId, {
        now,
        backend: options?.backend,
      });

    if (activeLessons.length === 0) {
      return [];
    }

    return rankLessonsForFiles(activeLessons, filePaths, {
      now,
      limit,
      minConfidence: options?.minConfidence ?? MIN_ACTIVE_LESSON_CONFIDENCE,
      categories: options?.categories,
      sources: options?.sources,
      includeUnmatchedFiles: options?.includeUnmatchedFiles,
    });
  }

  /*
   * Fail-closed privacy & scope check before extracting repository-level
   * lessons from a pull request.
   *
   * Skips:
   *   - PRs without a linked CodeFix AIRun (e.g. personal chat PRs);
   *   - PRs linked to a security case or Data Security issue;
   *   - PRs whose row, originating run, or first task turn carries/triggers a
   *     private incident or private alert, or references a deleted incident or
   *     alert whose privacy can no longer be verified.
   */
  @CaptureSpan()
  public static async checkPullRequestEligibility(
    pullRequest: AIAgentTaskPullRequest,
  ): Promise<PullRequestLearningEligibility> {
    if (!pullRequest.projectId) {
      return { eligible: false, reason: "missing-project-id" };
    }

    const repositoryId: string =
      pullRequest.codeRepositoryId?.toString() ||
      pullRequest.codeRepository?._id?.toString() ||
      pullRequest.codeRepository?.id?.toString() ||
      "";

    if (!repositoryId) {
      return { eligible: false, reason: "missing-repository-id" };
    }

    if (pullRequest.securityCaseId) {
      return { eligible: false, reason: "security-case-pull-request" };
    }

    // Personal chat PRs have no aiRunId and must not feed shared repo memory.
    if (!pullRequest.aiRunId) {
      return { eligible: false, reason: "no-codefix-run" };
    }

    let originalRun: AIRun | null = null;

    try {
      originalRun = await AIRunService.findOneById({
        id: pullRequest.aiRunId,
        select: {
          _id: true,
          projectId: true,
          runType: true,
          codeFixTaskType: true,
          codeTaskId: true,
          taskContext: true,
          carriedIncidentIds: true,
          carriedAlertIds: true,
          triggeredByIncidentId: true,
          triggeredByAlertId: true,
          triggeredBySecurityCaseId: true,
          triggeredByDataSecurityIssueId: true,
          codeChanges: true,
          taskOutcome: true,
        },
        props: { isRoot: true },
      });
    } catch (error) {
      logger.debug(
        `CodeRepositoryLessonStore: could not read originating run ${pullRequest.aiRunId.toString()} (fail-closed): ${error}`,
      );
      return { eligible: false, reason: "originating-run-read-failed" };
    }

    if (!originalRun) {
      return { eligible: false, reason: "originating-run-not-found" };
    }

    if (
      originalRun.projectId &&
      originalRun.projectId.toString().toLowerCase() !==
        pullRequest.projectId.toString().toLowerCase()
    ) {
      return { eligible: false, reason: "project-mismatch" };
    }

    if (originalRun.runType && originalRun.runType !== AIRunType.CodeFix) {
      return { eligible: false, reason: "non-codefix-run" };
    }

    if (
      originalRun.triggeredBySecurityCaseId ||
      originalRun.triggeredByDataSecurityIssueId ||
      (originalRun.codeFixTaskType &&
        DATA_SECURITY_FIX_TASK_TYPES.includes(originalRun.codeFixTaskType))
    ) {
      return { eligible: false, reason: "restricted-security-run" };
    }

    // If this run is a reply turn, inherit privacy scope from its first turn.
    let firstTurn: AIRun | null = null;
    const runIdStr: string =
      originalRun.id?.toString() || String(originalRun._id || "");

    if (
      originalRun.codeTaskId &&
      originalRun.codeTaskId.toString() !== runIdStr
    ) {
      try {
        firstTurn = await AIRunService.findOneBy({
          query: {
            _id: originalRun.codeTaskId.toString(),
            projectId: pullRequest.projectId,
          },
          select: {
            _id: true,
            runType: true,
            codeFixTaskType: true,
            taskContext: true,
            carriedIncidentIds: true,
            carriedAlertIds: true,
            triggeredByIncidentId: true,
            triggeredByAlertId: true,
            triggeredBySecurityCaseId: true,
            triggeredByDataSecurityIssueId: true,
          },
          props: { isRoot: true },
        });
      } catch (error) {
        logger.debug(
          `CodeRepositoryLessonStore: could not read first turn ${originalRun.codeTaskId.toString()} (fail-closed): ${error}`,
        );
        return { eligible: false, reason: "first-turn-read-failed" };
      }

      if (!firstTurn) {
        return { eligible: false, reason: "first-turn-not-found" };
      }

      if (
        (firstTurn.runType && firstTurn.runType !== AIRunType.CodeFix) ||
        firstTurn.triggeredBySecurityCaseId ||
        firstTurn.triggeredByDataSecurityIssueId ||
        (firstTurn.codeFixTaskType &&
          DATA_SECURITY_FIX_TASK_TYPES.includes(firstTurn.codeFixTaskType))
      ) {
        return { eligible: false, reason: "restricted-first-turn" };
      }
    }

    const carried: CarriedRecordIds = CarriedRecords.merge(
      CarriedRecords.ofRow(pullRequest),
      CarriedRecords.ofRow(originalRun),
      CarriedRecords.ofTaskContext(originalRun.taskContext),
      CarriedRecords.of({
        incidentIds: [originalRun.triggeredByIncidentId],
        alertIds: [originalRun.triggeredByAlertId],
      }),
      firstTurn ? CarriedRecords.ofRow(firstTurn) : null,
      firstTurn ? CarriedRecords.ofTaskContext(firstTurn.taskContext) : null,
      firstTurn
        ? CarriedRecords.of({
            incidentIds: [firstTurn.triggeredByIncidentId],
            alertIds: [firstTurn.triggeredByAlertId],
          })
        : null,
    );

    if (carried.incidentIds.length > 0) {
      try {
        const incidents: Array<Incident> = await IncidentService.findBy({
          query: {
            _id: QueryHelper.any(
              carried.incidentIds.map((id: string): ObjectID => {
                return new ObjectID(id);
              }),
            ),
            projectId: pullRequest.projectId,
          },
          select: {
            _id: true,
            isPrivate: true,
          },
          limit: carried.incidentIds.length,
          skip: 0,
          props: { isRoot: true },
        });

        // Fail closed if any carried incident is private OR no longer exists.
        if (
          incidents.length < carried.incidentIds.length ||
          incidents.some((incident: Incident): boolean => {
            return incident.isPrivate === true;
          })
        ) {
          return { eligible: false, reason: "private-or-missing-incident" };
        }
      } catch (error) {
        logger.debug(
          `CodeRepositoryLessonStore: failed incident privacy verification (fail-closed): ${error}`,
        );
        return { eligible: false, reason: "incident-privacy-check-failed" };
      }
    }

    if (carried.alertIds.length > 0) {
      try {
        const alerts: Array<Alert> = await AlertService.findBy({
          query: {
            _id: QueryHelper.any(
              carried.alertIds.map((id: string): ObjectID => {
                return new ObjectID(id);
              }),
            ),
            projectId: pullRequest.projectId,
          },
          select: {
            _id: true,
            isPrivate: true,
          },
          limit: carried.alertIds.length,
          skip: 0,
          props: { isRoot: true },
        });

        // Fail closed if any carried alert is private OR no longer exists.
        if (
          alerts.length < carried.alertIds.length ||
          alerts.some((alert: Alert): boolean => {
            return alert.isPrivate === true;
          })
        ) {
          return { eligible: false, reason: "private-or-missing-alert" };
        }
      } catch (error) {
        logger.debug(
          `CodeRepositoryLessonStore: failed alert privacy verification (fail-closed): ${error}`,
        );
        return { eligible: false, reason: "alert-privacy-check-failed" };
      }
    }

    return {
      eligible: true,
      originalRun,
    };
  }

  /*
   * Best-effort hook invoked by SyncPullRequestStates when an open AI PR
   * transitions to Merged or Closed. Never throws.
   */
  @CaptureSpan()
  public static async captureFromPullRequestTransition(data: {
    pullRequest: AIAgentTaskPullRequest;
    newState: PullRequestState.Merged | PullRequestState.Closed;
    mergeCommitSha?: string | undefined;
    gitHub?:
      | {
          installationId: string;
          organizationName: string;
          repositoryName: string;
        }
      | undefined;
    reader?: PullRequestLearningReader | undefined;
    now?: Date | undefined;
    backend?: CodeRepositoryLessonStorageBackend | undefined;
  }): Promise<RecordLessonsResult> {
    try {
      const { pullRequest, newState } = data;
      const eligibility: PullRequestLearningEligibility =
        await CodeRepositoryLessonStore.checkPullRequestEligibility(
          pullRequest,
        );

      if (!eligibility.eligible) {
        return {
          recorded: [],
          addedCount: 0,
          reinforcedCount: 0,
          evictedCount: 0,
          skippedReason: eligibility.reason || "ineligible",
        };
      }

      const projectId: string = normalizeId(pullRequest.projectId);
      const codeRepositoryId: string = normalizeId(
        pullRequest.codeRepositoryId ||
          pullRequest.codeRepository?._id ||
          pullRequest.codeRepository?.id,
      );

      if (!projectId || !codeRepositoryId || !pullRequest.pullRequestNumber) {
        return {
          recorded: [],
          addedCount: 0,
          reinforcedCount: 0,
          evictedCount: 0,
          skippedReason: "missing-pull-request-metadata",
        };
      }

      const reader: PullRequestLearningReader | null =
        data.reader ||
        (await CodeRepositoryLessonStore.openLearningReader({
          pullRequest,
          gitHub: data.gitHub,
        }));

      if (!reader) {
        return {
          recorded: [],
          addedCount: 0,
          reinforcedCount: 0,
          evictedCount: 0,
          skippedReason: "code-host-reader-unavailable",
        };
      }

      const aiFiles: Array<ChangedFileSnapshot> =
        CodeRepositoryLessonStore.extractAiFilesFromRun(
          eligibility.originalRun || null,
        );
      const aiFilePaths: Array<string> = aiFiles.map(
        (file: ChangedFileSnapshot): string => {
          return file.path;
        },
      );
      const pullRequestUrl: string | undefined =
        pullRequest.pullRequestUrl?.toString();
      const candidates: Array<CodeRepositoryLessonCandidate> = [];

      if (newState === PullRequestState.Merged) {
        try {
          const commits: Array<HumanCommitSnapshot> =
            await reader.listCommits();
          const followUp: HumanFollowUpCommitsResult =
            CodeRepositoryLessonExtractor.findHumanFollowUpCommits(
              commits,
              reader.botLogins,
            );

          if (followUp.aiLastCommitSha && followUp.humanCommits.length > 0) {
            const humanEditFiles: Array<ChangedFileSnapshot> =
              await CodeRepositoryLessonStore.readHumanEditFiles({
                reader,
                aiLastCommitSha: followUp.aiLastCommitSha,
                humanCommits: followUp.humanCommits,
                hasIntermediateBranchMerge: followUp.hasIntermediateBranchMerge,
              });

            if (humanEditFiles.length > 0) {
              candidates.push(
                ...CodeRepositoryLessonExtractor.extractFromHumanMergedEdit({
                  aiFiles,
                  humanEditFiles,
                  humanCommits: followUp.humanCommits,
                  pullRequestNumber: pullRequest.pullRequestNumber,
                  pullRequestUrl,
                  pullRequestTitle: pullRequest.title,
                  botLogins: reader.botLogins,
                }),
              );
            }
          }
        } catch (commitError) {
          logger.debug(
            `CodeRepositoryLessonStore: could not extract human merged edits for PR #${pullRequest.pullRequestNumber}: ${commitError}`,
          );
        }

        try {
          const comments: Array<PullRequestReviewCommentInput> =
            await reader.listReviewComments();

          if (comments.length > 0) {
            candidates.push(
              ...CodeRepositoryLessonExtractor.extractFromReviewComments({
                comments,
                pullRequestOutcome: "merged",
                pullRequestNumber: pullRequest.pullRequestNumber,
                pullRequestUrl,
                pullRequestTitle: pullRequest.title,
                changedFilePaths: aiFilePaths,
                botLogins: reader.botLogins,
              }),
            );
          }
        } catch (commentError) {
          logger.debug(
            `CodeRepositoryLessonStore: could not extract review comments for merged PR #${pullRequest.pullRequestNumber}: ${commentError}`,
          );
        }
      } else if (newState === PullRequestState.Closed) {
        try {
          const comments: Array<PullRequestReviewCommentInput> =
            await reader.listReviewComments();

          if (comments.length > 0) {
            candidates.push(
              ...CodeRepositoryLessonExtractor.extractFromReviewComments({
                comments,
                pullRequestOutcome: "closed_unmerged",
                pullRequestNumber: pullRequest.pullRequestNumber,
                pullRequestUrl,
                pullRequestTitle: pullRequest.title,
                changedFilePaths: aiFilePaths,
                botLogins: reader.botLogins,
              }),
            );
          }
        } catch (commentError) {
          logger.debug(
            `CodeRepositoryLessonStore: could not extract review comments for closed PR #${pullRequest.pullRequestNumber}: ${commentError}`,
          );
        }
      }

      if (candidates.length === 0) {
        return {
          recorded: [],
          addedCount: 0,
          reinforcedCount: 0,
          evictedCount: 0,
        };
      }

      return await CodeRepositoryLessonStore.recordLessons({
        projectId,
        codeRepositoryId,
        candidates,
        now: data.now,
        backend: data.backend,
      });
    } catch (error) {
      logger.warn(
        `CodeRepositoryLessonStore: failed capturing lessons for PR ${data.pullRequest.id?.toString()}: ${error}`,
      );
      return {
        recorded: [],
        addedCount: 0,
        reinforcedCount: 0,
        evictedCount: 0,
        skippedReason: "capture-error",
      };
    }
  }

  /*
   * Best-effort hook invoked by FixProductionVerifier when a merged AI fix PR
   * settles as FixProductionStatus.Regressed. Never throws.
   */
  @CaptureSpan()
  public static async captureFromProductionRegression(data: {
    fix: AIAgentTaskPullRequest;
    productionSummary: string;
    deployedVersion?: string | undefined;
    deployedCommitSha?: string | undefined;
    now?: Date | undefined;
    backend?: CodeRepositoryLessonStorageBackend | undefined;
  }): Promise<RecordLessonsResult> {
    try {
      const { fix } = data;
      const eligibility: PullRequestLearningEligibility =
        await CodeRepositoryLessonStore.checkPullRequestEligibility(fix);

      if (!eligibility.eligible) {
        return {
          recorded: [],
          addedCount: 0,
          reinforcedCount: 0,
          evictedCount: 0,
          skippedReason: eligibility.reason || "ineligible",
        };
      }

      const projectId: string = normalizeId(fix.projectId);
      const codeRepositoryId: string = normalizeId(
        fix.codeRepositoryId ||
          fix.codeRepository?._id ||
          fix.codeRepository?.id,
      );

      if (!projectId || !codeRepositoryId) {
        return {
          recorded: [],
          addedCount: 0,
          reinforcedCount: 0,
          evictedCount: 0,
          skippedReason: "missing-scope",
        };
      }

      const changedFilePaths: Array<string> =
        CodeRepositoryLessonStore.extractAiFilesFromRun(
          eligibility.originalRun || null,
        ).map((file: ChangedFileSnapshot): string => {
          return file.path;
        });

      const candidates: Array<CodeRepositoryLessonCandidate> =
        CodeRepositoryLessonExtractor.extractFromProductionRegression({
          pullRequestNumber: fix.pullRequestNumber,
          pullRequestUrl: fix.pullRequestUrl?.toString(),
          pullRequestTitle: fix.title,
          productionCheck: fix.productionCheck,
          productionSummary:
            data.productionSummary || fix.productionSummary || "",
          changedFilePaths,
          deployedVersion: data.deployedVersion || fix.deployedVersion,
          deployedCommitSha: data.deployedCommitSha || fix.deployedCommitSha,
        });

      if (candidates.length === 0) {
        return {
          recorded: [],
          addedCount: 0,
          reinforcedCount: 0,
          evictedCount: 0,
        };
      }

      return await CodeRepositoryLessonStore.recordLessons({
        projectId,
        codeRepositoryId,
        candidates,
        now: data.now,
        backend: data.backend,
      });
    } catch (error) {
      logger.warn(
        `CodeRepositoryLessonStore: failed capturing production regression lesson for fix ${data.fix.id?.toString()}: ${error}`,
      );
      return {
        recorded: [],
        addedCount: 0,
        reinforcedCount: 0,
        evictedCount: 0,
        skippedReason: "capture-error",
      };
    }
  }

  private static extractAiFilesFromRun(
    run: AIRun | null,
  ): Array<ChangedFileSnapshot> {
    if (!run) {
      return [];
    }

    if (run.codeChanges?.files && run.codeChanges.files.length > 0) {
      return run.codeChanges.files.map(
        (file: CodeTaskFileDiff): ChangedFileSnapshot => {
          return {
            path: file.path,
            status: file.status.toLowerCase(),
            ...(file.previousPath ? { previousPath: file.previousPath } : {}),
            additions: file.additions,
            deletions: file.deletions,
            patch: file.patch,
          };
        },
      );
    }

    if (
      run.taskOutcome?.filesChanged &&
      run.taskOutcome.filesChanged.length > 0
    ) {
      return run.taskOutcome.filesChanged.map(
        (file: CodeTaskFileChange): ChangedFileSnapshot => {
          return {
            path: file.path,
            status: file.status.toLowerCase(),
            ...(file.previousPath ? { previousPath: file.previousPath } : {}),
            additions: file.additions,
            deletions: file.deletions,
          };
        },
      );
    }

    return [];
  }

  private static async readHumanEditFiles(data: {
    reader: PullRequestLearningReader;
    aiLastCommitSha: string;
    humanCommits: ReadonlyArray<HumanCommitSnapshot>;
    hasIntermediateBranchMerge: boolean;
  }): Promise<Array<ChangedFileSnapshot>> {
    if (!data.hasIntermediateBranchMerge) {
      const lastHumanSha: string =
        data.humanCommits[data.humanCommits.length - 1]!.sha;
      return await data.reader.compareWithPatches({
        base: data.aiLastCommitSha,
        head: lastHumanSha,
      });
    }

    // Avoid pulling unrelated base-branch merge files by reading individual human commits.
    const byPath: Map<string, ChangedFileSnapshot> = new Map();

    for (const commit of data.humanCommits.slice(
      0,
      MAX_INDIVIDUAL_COMMIT_FETCHES,
    )) {
      const files: Array<ChangedFileSnapshot> =
        await data.reader.getCommitWithPatches(commit.sha);

      for (const file of files) {
        const key: string = file.path.toLowerCase();
        const prior: ChangedFileSnapshot | undefined = byPath.get(key);

        if (!prior) {
          byPath.set(key, { ...file });
          continue;
        }

        byPath.set(key, {
          ...prior,
          status: file.status,
          additions: (prior.additions || 0) + (file.additions || 0),
          deletions: (prior.deletions || 0) + (file.deletions || 0),
          patch: [prior.patch, file.patch].filter(Boolean).join("\n") || null,
        });
      }
    }

    return Array.from(byPath.values());
  }

  private static async openLearningReader(data: {
    pullRequest: AIAgentTaskPullRequest;
    gitHub?:
      | {
          installationId: string;
          organizationName: string;
          repositoryName: string;
        }
      | undefined;
  }): Promise<PullRequestLearningReader | null> {
    const pullRequest: AIAgentTaskPullRequest = data.pullRequest;
    const prNumber: number | undefined = pullRequest.pullRequestNumber;

    if (!prNumber || !pullRequest.projectId) {
      return null;
    }

    if (data.gitHub) {
      return await CodeRepositoryLessonStore.createGitHubLearningReader({
        projectId: pullRequest.projectId,
        installationId: data.gitHub.installationId,
        organizationName: data.gitHub.organizationName,
        repositoryName: data.gitHub.repositoryName,
        pullRequestNumber: prNumber,
      });
    }

    const repositoryId: string =
      pullRequest.codeRepositoryId?.toString() ||
      pullRequest.codeRepository?._id?.toString() ||
      pullRequest.codeRepository?.id?.toString() ||
      "";

    if (!repositoryId) {
      return null;
    }

    const repository: CodeRepository | null =
      await CodeRepositoryService.findOneBy({
        query: {
          _id: repositoryId,
          projectId: pullRequest.projectId,
        },
        select: CODE_HOST_REPOSITORY_SELECT,
        props: { isRoot: true },
      });

    if (!repository) {
      return null;
    }

    const hostType: CodeRepositoryType = CodeHost.readType(
      repository.repositoryHostedAt,
    );

    if (hostType === CodeRepositoryType.GitHub) {
      const installationId: string | undefined =
        repository.gitHubAppInstallationId;
      const organizationName: string | undefined =
        pullRequest.repoOrganizationName || repository.organizationName;
      const repositoryName: string | undefined =
        pullRequest.repoName || repository.repositoryName;

      if (!installationId || !organizationName || !repositoryName) {
        return null;
      }

      return await CodeRepositoryLessonStore.createGitHubLearningReader({
        projectId: pullRequest.projectId,
        installationId,
        organizationName,
        repositoryName,
        pullRequestNumber: prNumber,
      });
    }

    if (
      hostType !== CodeRepositoryType.GitLab &&
      hostType !== CodeRepositoryType.Forgejo
    ) {
      return null;
    }

    const api: CodeHostConnectionApi | null =
      await CodeHostAccess.getConnectionApi(repository);

    if (!api) {
      return null;
    }

    const botLogins: Array<string> = api.accountLogin ? [api.accountLogin] : [];

    if (api.gitLab) {
      const gitLab: GitLabApi = api.gitLab;
      const project: string = api.gitLabProject;

      return {
        botLogins,
        listCommits: async (): Promise<Array<HumanCommitSnapshot>> => {
          return await api.call(() => {
            return gitLab.listMergeRequestCommits({ project, iid: prNumber });
          });
        },
        compareWithPatches: async (args: {
          base: string;
          head: string;
        }): Promise<Array<ChangedFileSnapshot>> => {
          const files: Array<CodeHostChangedFile> = await api.call(() => {
            return gitLab.compareCommitsWithPatches({
              project,
              base: args.base,
              head: args.head,
            });
          });
          return files.map((file: CodeHostChangedFile): ChangedFileSnapshot => {
            return {
              path: file.filename,
              status: file.status,
              previousPath: file.previousFilename || undefined,
              additions: file.additions,
              deletions: file.deletions,
              patch: file.patch,
            };
          });
        },
        getCommitWithPatches: async (
          sha: string,
        ): Promise<Array<ChangedFileSnapshot>> => {
          const read: {
            commit: CodeHostCommitSummary;
            files: Array<CodeHostChangedFile>;
          } = await api.call(() => {
            return gitLab.getCommitWithPatches({ project, sha });
          });
          return read.files.map(
            (file: CodeHostChangedFile): ChangedFileSnapshot => {
              return {
                path: file.filename,
                status: file.status,
                previousPath: file.previousFilename || undefined,
                additions: file.additions,
                deletions: file.deletions,
                patch: file.patch,
              };
            },
          );
        },
        listReviewComments: async (): Promise<
          Array<PullRequestReviewCommentInput>
        > => {
          return await api.call(() => {
            return gitLab.listMergeRequestNotes({ project, iid: prNumber });
          });
        },
      };
    }

    if (api.forgejo) {
      const forgejo: ForgejoApi = api.forgejo;
      const owner: string = api.owner;
      const name: string = api.name;

      return {
        botLogins,
        listCommits: async (): Promise<Array<HumanCommitSnapshot>> => {
          return await api.call(() => {
            return forgejo.listPullRequestCommits({
              owner,
              name,
              number: prNumber,
            });
          });
        },
        compareWithPatches: async (args: {
          base: string;
          head: string;
        }): Promise<Array<ChangedFileSnapshot>> => {
          const range: CodeHostCommitRange = await api.call(() => {
            return forgejo.compareCommits({
              owner,
              name,
              base: args.base,
              head: args.head,
            });
          });
          return range.files.map(
            (file: CodeHostCommitFile): ChangedFileSnapshot => {
              return {
                path: file.path,
                status: file.status,
                additions: file.additions,
                deletions: file.deletions,
              };
            },
          );
        },
        getCommitWithPatches: async (
          sha: string,
        ): Promise<Array<ChangedFileSnapshot>> => {
          const read: {
            commit: CodeHostCommitSummary;
            files: Array<CodeHostCommitFile>;
          } = await api.call(() => {
            return forgejo.getCommit({ owner, name, sha });
          });
          return read.files.map(
            (file: CodeHostCommitFile): ChangedFileSnapshot => {
              return {
                path: file.path,
                status: file.status,
                additions: file.additions,
                deletions: file.deletions,
              };
            },
          );
        },
        listReviewComments: async (): Promise<
          Array<PullRequestReviewCommentInput>
        > => {
          return await api.call(() => {
            return forgejo.listPullRequestComments({
              owner,
              name,
              number: prNumber,
            });
          });
        },
      };
    }

    return null;
  }

  private static async createGitHubLearningReader(data: {
    projectId: ObjectID;
    installationId: string;
    organizationName: string;
    repositoryName: string;
    pullRequestNumber: number;
  }): Promise<PullRequestLearningReader | null> {
    const isBound: boolean =
      await GitHubInstallationBinding.isRepositoryInstallationBound({
        projectId: data.projectId,
        gitHubAppInstallationId: data.installationId,
      });

    if (!isBound) {
      return null;
    }

    let token: string;

    try {
      const minted: GitHubInstallationToken =
        await GitHubUtil.getInstallationAccessToken(data.installationId, {
          permissions: {
            contents: "read",
            pull_requests: "read",
            issues: "read",
            metadata: "read",
          },
        });
      token = minted.token;
    } catch {
      try {
        const fallback: GitHubInstallationToken =
          await GitHubUtil.getInstallationAccessToken(data.installationId, {
            permissions: {
              contents: "read",
              pull_requests: "read",
              metadata: "read",
            },
          });
        token = fallback.token;
      } catch {
        return null;
      }
    }

    return {
      listCommits: async (): Promise<Array<HumanCommitSnapshot>> => {
        const commits: Array<GitHubPullRequestCommit> =
          await GitHubCommits.listPullRequestCommits({
            token,
            owner: data.organizationName,
            repository: data.repositoryName,
            pullRequestNumber: data.pullRequestNumber,
          });
        return commits;
      },
      compareWithPatches: async (args: {
        base: string;
        head: string;
      }): Promise<Array<ChangedFileSnapshot>> => {
        const range: { files: Array<GitHubChangedFileWithPatch> } =
          await GitHubCommits.compareWithPatches({
            token,
            owner: data.organizationName,
            repository: data.repositoryName,
            base: args.base,
            head: args.head,
          });
        return range.files;
      },
      getCommitWithPatches: async (
        sha: string,
      ): Promise<Array<ChangedFileSnapshot>> => {
        const read: {
          commit: GitHubCommitSummary;
          files: Array<CodeHostChangedFile>;
        } = await GitHubCommits.getCommitWithPatches({
          token,
          owner: data.organizationName,
          repository: data.repositoryName,
          sha,
        });
        return read.files.map(
          (file: CodeHostChangedFile): ChangedFileSnapshot => {
            return {
              path: file.filename,
              status: file.status,
              previousPath: file.previousFilename || undefined,
              additions: file.additions,
              deletions: file.deletions,
              patch: file.patch,
            };
          },
        );
      },
      listReviewComments: async (): Promise<
        Array<PullRequestReviewCommentInput>
      > => {
        const comments: Array<GitHubPullRequestComment> =
          await GitHubCommits.listPullRequestReviewComments({
            token,
            owner: data.organizationName,
            repository: data.repositoryName,
            pullRequestNumber: data.pullRequestNumber,
          });
        return comments;
      },
    };
  }

  private static resolveBackend(
    backend?: CodeRepositoryLessonStorageBackend | undefined,
  ): CodeRepositoryLessonStorageBackend {
    return (
      backend ||
      CodeRepositoryLessonStore.storageBackendForTests ||
      DEFAULT_GLOBAL_CACHE_BACKEND
    );
  }

  private static async readRawLessons(data: {
    projectId: string;
    codeRepositoryId: string;
    backend: CodeRepositoryLessonStorageBackend;
  }): Promise<Array<CodeRepositoryLesson>> {
    const key: string | null = CodeRepositoryLessonStore.getStorageKey(
      data.projectId,
      data.codeRepositoryId,
    );

    if (!key) {
      return [];
    }

    const rawText: string | null = await data.backend.get(
      CODE_REPOSITORY_LESSON_CACHE_NAMESPACE,
      key,
    );

    if (!rawText) {
      return [];
    }

    try {
      const parsed: unknown = JSON.parse(rawText);

      if (!Array.isArray(parsed)) {
        return [];
      }

      const validated: Array<CodeRepositoryLesson> = [];

      for (const entry of parsed) {
        const lesson: CodeRepositoryLesson | null =
          parseCodeRepositoryLesson(entry);

        // Enforce strict tenant + repository isolation on deserialization.
        if (
          lesson &&
          lesson.projectId === data.projectId &&
          lesson.codeRepositoryId === data.codeRepositoryId
        ) {
          validated.push(lesson);
        }
      }

      return validated.slice(0, MAX_LESSONS_PER_REPOSITORY);
    } catch {
      return [];
    }
  }

  private static async writeRawLessons(data: {
    projectId: string;
    codeRepositoryId: string;
    lessons: ReadonlyArray<CodeRepositoryLesson>;
    backend: CodeRepositoryLessonStorageBackend;
  }): Promise<void> {
    const key: string | null = CodeRepositoryLessonStore.getStorageKey(
      data.projectId,
      data.codeRepositoryId,
    );

    if (!key) {
      return;
    }

    const hasConfirmed: boolean = data.lessons.some(
      (lesson: CodeRepositoryLesson): boolean => {
        return lesson.humanConfirmed;
      },
    );
    const ttlSeconds: number = hasConfirmed
      ? CONFIRMED_LESSON_STORE_TTL_SECONDS
      : DEFAULT_LESSON_STORE_TTL_SECONDS;

    await data.backend.set(
      CODE_REPOSITORY_LESSON_CACHE_NAMESPACE,
      key,
      JSON.stringify(data.lessons.slice(0, MAX_LESSONS_PER_REPOSITORY)),
      ttlSeconds,
    );
  }
}
