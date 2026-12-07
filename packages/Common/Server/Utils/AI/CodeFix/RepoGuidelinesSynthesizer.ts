import crypto from "crypto";
import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import Project from "../../../../Models/DatabaseModels/Project";
import Service from "../../../../Models/DatabaseModels/Service";
import {
  CodeRepositoryLesson,
  computeDecayedConfidence,
  isLessonExpired,
  normalizeLessonFilePattern,
} from "../../../../Types/AI/CodeRepositoryLesson";
import URL from "../../../../Types/API/URL";
import ReadAudience from "../../../../Types/BaseDatabase/ReadAudience";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { CodeHost } from "../../../../Types/CodeRepository/CodeHost";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../Types/Date";
import Dictionary from "../../../../Types/Dictionary";
import ObjectID from "../../../../Types/ObjectID";
import {
  DEFAULT_PROTECTED_BRANCH_PATTERNS,
  PolicyActionCategory,
  PolicyEvaluationContext,
  PolicyEvaluationDecision,
  PolicyExecutionPlane,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
} from "../../../../Types/Policy/PolicyGateway";
import AgentsMdUpdater, {
  AGENTS_MD_END_MARKER,
  AGENTS_MD_START_MARKER,
  AgentsMdGuidelineCategory,
  AgentsMdGuidelineInput,
  AgentsMdMergeResult,
} from "../../../../Utils/AI/AgentsMdUpdater";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import ProjectService from "../../../Services/ProjectService";
import ServiceService from "../../../Services/ServiceService";
import ReadAudiencePermission from "../../../Types/Database/Permissions/ReadAudiencePermission";
import QueryHelper from "../../../Types/Database/QueryHelper";
import CodeHostAccess, {
  CODE_HOST_REPOSITORY_SELECT,
  CodeHostReader,
} from "../../CodeRepository/CodeHost/CodeHostAccess";
import CodeHostCommits, {
  RepositoryAddress,
} from "../../CodeRepository/CodeHost/CodeHostCommits";
import {
  CodeHostCommitMade,
  CodeHostFileBlob,
  CodeHostFileContent,
  CodeHostFileExpected,
  CodeHostOpenedPullRequest,
} from "../../CodeRepository/CodeHost/CodeHostTypes";
import CodeHostWriters, {
  CodeHostWriter,
  CodeHostWriterGap,
  CodeHostWriterResult,
} from "../../CodeRepository/CodeHost/CodeHostWriter";
import logger from "../../Logger";
import PolicyGatewayService from "../../Policy/PolicyGatewayService";
import ReadAudienceReader from "../../ReadAudience/ReadAudienceReader";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import PostmortemMemoryExtractor, {
  PostmortemMemoryTakeaway,
} from "../SRE/PostmortemMemoryExtractor";
import ServiceKnowledge, {
  LearnedCase,
  MAX_SERVICES,
  NamedService,
  ServiceLessons,
} from "../SRE/ServiceKnowledge";
import CodeRepositoryLessonStore, {
  CodeRepositoryLessonStorageBackend,
} from "./CodeRepositoryLessonStore";
import OpenPullRequestCap, {
  OpenPullRequestCapDecision,
} from "./OpenPullRequestCap";

/*
 * Repository AGENTS.md Guidelines Synthesizer (Issue #13192 / P2.3).
 *
 * Periodically or on-demand aggregates high-confidence verified engineering
 * lessons from `CodeRepositoryLessonStore` (human-confirmed OR strongly
 * reinforced recurring lessons) plus non-private recurring postmortem
 * prevention takeaways (from `ServiceKnowledge` / `PostmortemMemoryExtractor`,
 * strictly respecting `ReadAudience` and NEVER including private incidents or
 * private alerts), merges them cleanly into the delimited OneUptime managed
 * section of `AGENTS.md` via `AgentsMdUpdater`, and opens a clean, reviewable
 * pull request via `CodeHostWriter`.
 *
 * Safety & opt-in guarantees (fail-closed):
 *   - Enforces `Project.enableAi` (master AI switch).
 *   - Enforces `OpenPullRequestCap` (`CodeRepository.maxOpenFixPullRequests`).
 *   - Enforces at most 1 open `AGENTS.md` guideline PR per repository at any
 *     time AND a per-repository proposal cooldown (default 7 days) backed by
 *     both Postgres `AIAgentTaskPullRequest` records and `GlobalCache`.
 *   - Strictly idempotent: skips without opening a PR when `AgentsMdUpdater`
 *     reports `changed === false`.
 *   - Never writes directly to `main`/default or protected branches; always
 *     creates a dedicated `oneuptime/agents-md-guidelines-...` branch, checks
 *     `PolicyGatewayService` before any mutation, verifies optimistic blob SHA
 *     concurrency, and never overwrites human-written sections.
 */

export const AGENTS_MD_FILE_PATH: string = "AGENTS.md";
export const GUIDELINES_BRANCH_PREFIX: string =
  "oneuptime/agents-md-guidelines-";
export const GUIDELINES_POLICY_ACTION: string =
  "propose_agents_md_guidelines_pr";
export const GUIDELINES_SYNTHESIZER_CACHE_NAMESPACE: string =
  "repo-guidelines-synthesizer";

export const DEFAULT_MIN_REINFORCEMENT_COUNT: number = 2;
export const DEFAULT_MIN_DECAYED_CONFIDENCE: number = 0.75;
export const DEFAULT_MIN_CONFIRMED_DECAYED_CONFIDENCE: number = 0.5;
export const DEFAULT_MIN_POSTMORTEM_RECURRENCE_COUNT: number = 2;
export const DEFAULT_GUIDELINES_COOLDOWN_DAYS: number = 7;
export const MAX_OPEN_GUIDELINE_PRS_PER_REPO: number = 1;
export const MAX_POSTMORTEM_GUIDELINES_PER_REPO: number = 10;
export const MAX_REPOSITORIES_PER_PROJECT_RUN: number = 50;

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const MAX_BRANCH_ALLOCATION_ATTEMPTS: number = 4;
const MAX_SERVICES_DISCOVERY_READ: number = 100;
const MAX_SERVICES_FOR_POSTMORTEMS: number = 6;
const MAX_TRACKED_PULL_REQUESTS_READ: number = 100;
const MAX_RECORD_TITLE_LENGTH: number = 100;
const MAX_RECORD_DESCRIPTION_LENGTH: number = 500;

const PRIVATE_AUDIENCE_MODEL_NAMES: ReadonlySet<string> = new Set<string>([
  "incident",
  "alert",
  "incidentepisode",
  "alertepisode",
]);

export interface GuidelinesCooldownStorageBackend {
  get(namespace: string, key: string): Promise<string | null>;
  set(
    namespace: string,
    key: string,
    value: string,
    expiresInSeconds: number,
  ): Promise<void>;
  delete?(namespace: string, key: string): Promise<void>;
}

export interface EligibleRepositoryLesson {
  lesson: CodeRepositoryLesson;
  decayedConfidence: number;
  eligibilityReason: "human-confirmed" | "recurring-high-confidence";
}

export interface PostmortemPreventionGuideline {
  takeaway: string;
  serviceId: string;
  serviceName: string;
  occurrenceCount: number;
  incidentReferences: Array<string>;
}

export interface RawPostmortemIncidentInput {
  id: string;
  kind?: "incident" | "alert" | undefined;
  isPrivate?: boolean | null | undefined;
  postmortemNote?: string | null | undefined;
  reference?: string | undefined;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
}

export type SynthesizeGuidelinesSkipReason =
  | "invalid-input"
  | "invalid-file-path"
  | "project-ai-disabled"
  | "repository-not-found"
  | "repository-missing-slug"
  | "code-host-no-api"
  | "code-host-writer-unavailable"
  | "code-host-reader-unavailable"
  | "repository-fix-prs-paused"
  | "open-pull-request-cap-reached"
  | "open-guideline-pr-exists"
  | "cooldown-active"
  | "guideline-pr-state-unavailable"
  | "no-eligible-guidelines"
  | "missing-default-branch"
  | "agents-md-read-failed"
  | "already-up-to-date"
  | "dry-run"
  | "policy-denied"
  | "branch-creation-failed"
  | "file-changed-concurrently"
  | "commit-failed"
  | "pull-request-creation-failed";

export interface SynthesizeGuidelinesOptions {
  projectId: ObjectID;
  codeRepositoryId: ObjectID;
  now?: Date | undefined;
  filePath?: string | undefined;
  minReinforcementCount?: number | undefined;
  minDecayedConfidence?: number | undefined;
  minConfirmedDecayedConfidence?: number | undefined;
  minPostmortemRecurrenceCount?: number | undefined;
  cooldownDays?: number | undefined;
  maxOpenGuidelinePullRequests?: number | undefined;
  maxTotalBullets?: number | undefined;
  maxBulletsPerCategory?: number | undefined;
  maxBulletLength?: number | undefined;
  includePostmortems?: boolean | undefined;
  services?: ReadonlyArray<NamedService> | undefined;
  readAudience?: ReadAudience | undefined;
  dryRun?: boolean | undefined;
  lessonBackend?: CodeRepositoryLessonStorageBackend | undefined;
  cooldownBackend?: GuidelinesCooldownStorageBackend | undefined;
  reader?: CodeHostReader | undefined;
  writer?: CodeHostWriter | undefined;
  policyContext?: PolicyEvaluationContext | undefined;
}

export interface SynthesizeGuidelinesResult {
  proposed: boolean;
  skippedReason?: SynthesizeGuidelinesSkipReason | undefined;
  detail?: string | undefined;
  eligibleLessonCount: number;
  humanConfirmedLessonCount: number;
  recurringLessonCount: number;
  eligiblePostmortemCount: number;
  mergeResult?: AgentsMdMergeResult | undefined;
  policyDecision?: PolicyEvaluationDecision | undefined;
  existingOpenPullRequest?:
    | {
        number?: number | undefined;
        url?: string | undefined;
        headRefName?: string | undefined;
      }
    | undefined;
  cooldownEndsAt?: string | undefined;
  branchName?: string | undefined;
  baseBranchName?: string | undefined;
  commitSha?: string | undefined;
  pullRequest?:
    | {
        id: number;
        number: number;
        htmlUrl: string;
        title: string;
        state: PullRequestState;
      }
    | undefined;
}

export interface ProjectGuidelinesSynthesisSummary {
  projectId: string;
  evaluatedCount: number;
  proposedCount: number;
  results: Array<{
    codeRepositoryId: string;
    result: SynthesizeGuidelinesResult;
  }>;
}

interface CooldownRecord {
  lastProposedAt: string;
  pullRequestNumber?: number | undefined;
  pullRequestUrl?: string | undefined;
}

export function createInMemoryGuidelinesCooldownBackend(): GuidelinesCooldownStorageBackend {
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

const DEFAULT_COOLDOWN_CACHE_BACKEND: GuidelinesCooldownStorageBackend = {
  get: async (namespace: string, key: string): Promise<string | null> => {
    try {
      return await GlobalCache.getString(namespace, key);
    } catch (error) {
      logger.debug(
        `RepoGuidelinesSynthesizer: cooldown cache read unavailable for ${key}: ${error}`,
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
        `RepoGuidelinesSynthesizer: cooldown cache write unavailable for ${key}: ${error}`,
      );
    }
  },
  delete: async (namespace: string, key: string): Promise<void> => {
    try {
      await GlobalCache.deleteKey(namespace, key);
    } catch (error) {
      logger.debug(
        `RepoGuidelinesSynthesizer: cooldown cache delete unavailable for ${key}: ${error}`,
      );
    }
  },
};

function normalizeId(value: ObjectID | string | null | undefined): string {
  if (!value) {
    return "";
  }

  return (value instanceof ObjectID ? value.toString() : String(value))
    .trim()
    .toLowerCase();
}

function normalizeTakeawayKey(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

function truncateText(text: string, maxLength: number): string {
  if (text.length <= maxLength) {
    return text;
  }

  if (maxLength <= 3) {
    return text.slice(0, maxLength);
  }

  return `${text.slice(0, maxLength - 3).trimEnd()}...`;
}

export function isGuidelinePullRequestBranch(
  branchName: string | null | undefined,
): boolean {
  if (!branchName || typeof branchName !== "string") {
    return false;
  }

  return branchName.trim().toLowerCase().startsWith(GUIDELINES_BRANCH_PREFIX);
}

/*
 * Validates that the target file path is strictly an `AGENTS.md` file with
 * no directory traversal or unsafe characters.
 */
export function validateAgentsMdFilePath(
  filePath: string | null | undefined,
): string | null {
  const candidate: string = filePath?.trim() || AGENTS_MD_FILE_PATH;
  const normalized: string | null = normalizeLessonFilePattern(candidate);

  if (!normalized || normalized.includes("*") || normalized.includes("?")) {
    return null;
  }

  const segments: Array<string> = normalized.split("/");
  const baseName: string = segments[segments.length - 1] || "";

  if (baseName !== AGENTS_MD_FILE_PATH) {
    return null;
  }

  return normalized;
}

/*
 * Strips Incident/Alert/Episode overrides from `ReadAudience.named` so a
 * caller-supplied audience can NEVER leak private incidents or private alerts
 * into a shared repository `AGENTS.md`.
 */
export function sanitizeReadAudienceForGuidelines(
  audience: ReadAudience,
): ReadAudience {
  const sanitizedNamed: Dictionary<Array<string>> = {};

  for (const [modelName, ids] of Object.entries(audience.named || {})) {
    if (PRIVATE_AUDIENCE_MODEL_NAMES.has(modelName.trim().toLowerCase())) {
      continue;
    }

    if (Array.isArray(ids) && ids.length > 0) {
      sanitizedNamed[modelName] = [...ids];
    }
  }

  return {
    _type: "ReadAudience",
    projectId: audience.projectId,
    ownedOnlyPermissions: [...(audience.ownedOnlyPermissions || [])],
    labelledPermissions: [...(audience.labelledPermissions || [])],
    named: sanitizedNamed,
    telemetryBlockedIds: [...(audience.telemetryBlockedIds || [])],
  };
}

/*
 * Pure eligibility filter for repository lessons:
 *   - Skips expired lessons and prompt-injection payloads.
 *   - Promotes lessons that are EITHER:
 *       1) `humanConfirmed === true` (with decayed confidence >= floor), OR
 *       2) strongly reinforced recurring lessons
 *          (`reinforcementCount >= minReinforcementCount` AND
 *           `decayedConfidence >= minDecayedConfidence`).
 */
export function selectEligibleLessons(
  lessons: ReadonlyArray<CodeRepositoryLesson>,
  options?: {
    now?: Date | undefined;
    minReinforcementCount?: number | undefined;
    minDecayedConfidence?: number | undefined;
    minConfirmedDecayedConfidence?: number | undefined;
  },
): Array<EligibleRepositoryLesson> {
  const now: Date = options?.now || OneUptimeDate.getCurrentDate();
  const minReinforcementCount: number = Math.max(
    1,
    Math.floor(
      options?.minReinforcementCount ?? DEFAULT_MIN_REINFORCEMENT_COUNT,
    ),
  );
  const minDecayedConfidence: number =
    options?.minDecayedConfidence ?? DEFAULT_MIN_DECAYED_CONFIDENCE;
  const minConfirmedDecayedConfidence: number =
    options?.minConfirmedDecayedConfidence ??
    DEFAULT_MIN_CONFIRMED_DECAYED_CONFIDENCE;

  const eligible: Array<EligibleRepositoryLesson> = [];

  for (const lesson of lessons) {
    if (!lesson || isLessonExpired(lesson, now)) {
      continue;
    }

    if (
      AgentsMdUpdater.containsPromptInjection(lesson.summary) ||
      AgentsMdUpdater.containsPromptInjection(lesson.guidance)
    ) {
      continue;
    }

    const decayedConfidence: number = computeDecayedConfidence(lesson, now);

    if (
      lesson.humanConfirmed === true &&
      decayedConfidence >= minConfirmedDecayedConfidence
    ) {
      eligible.push({
        lesson,
        decayedConfidence,
        eligibilityReason: "human-confirmed",
      });
      continue;
    }

    if (
      lesson.reinforcementCount >= minReinforcementCount &&
      decayedConfidence >= minDecayedConfidence
    ) {
      eligible.push({
        lesson,
        decayedConfidence,
        eligibilityReason: "recurring-high-confidence",
      });
    }
  }

  eligible.sort(
    (a: EligibleRepositoryLesson, b: EligibleRepositoryLesson): number => {
      if (a.lesson.humanConfirmed !== b.lesson.humanConfirmed) {
        return a.lesson.humanConfirmed ? -1 : 1;
      }

      if (Math.abs(b.decayedConfidence - a.decayedConfidence) > 0.0001) {
        return b.decayedConfidence - a.decayedConfidence;
      }

      if (b.lesson.reinforcementCount !== a.lesson.reinforcementCount) {
        return b.lesson.reinforcementCount - a.lesson.reinforcementCount;
      }

      return a.lesson.fingerprint.localeCompare(b.lesson.fingerprint);
    },
  );

  return eligible;
}

/*
 * Pure extractor of recurring non-private postmortem prevention takeaways
 * from `ServiceKnowledge.read(...)` output.
 *
 * Guarantees:
 *   - NEVER reads alerts (only `kind === "incident"`).
 *   - Defensively skips any case marked `isPrivate === true`.
 *   - Promotes prevention takeaways backed by at least `minRecurrenceCount`
 *     distinct non-private incidents (either within a recurring failure mode
 *     or repeated across distinct non-private postmortems).
 */
export function extractRecurringPostmortemGuidelines(
  serviceLessons: ReadonlyArray<ServiceLessons>,
  options?: {
    minRecurrenceCount?: number | undefined;
    maxItems?: number | undefined;
  },
): Array<PostmortemPreventionGuideline> {
  const minRecurrenceCount: number = Math.max(
    1,
    Math.floor(
      options?.minRecurrenceCount ?? DEFAULT_MIN_POSTMORTEM_RECURRENCE_COUNT,
    ),
  );
  const maxItems: number = Math.max(
    1,
    Math.floor(options?.maxItems ?? MAX_POSTMORTEM_GUIDELINES_PER_REPO),
  );

  interface CandidateAccumulator {
    takeaway: string;
    serviceId: string;
    serviceName: string;
    incidentIds: Set<string>;
    incidentReferences: Set<string>;
    modeRecurrenceMax: number;
  }

  const byKey: Map<string, CandidateAccumulator> = new Map();

  for (const serviceLesson of serviceLessons) {
    if (!serviceLesson?.service) {
      continue;
    }

    for (const mode of serviceLesson.failureModes || []) {
      const publicIncidentCases: Array<LearnedCase> = (mode.cases || []).filter(
        (learnedCase: LearnedCase): boolean => {
          const maybePrivate: boolean | undefined = (
            learnedCase as LearnedCase & { isPrivate?: boolean | undefined }
          ).isPrivate;

          return learnedCase.kind === "incident" && maybePrivate !== true;
        },
      );

      const distinctModeIncidentIds: Set<string> = new Set<string>(
        publicIncidentCases
          .map((item: LearnedCase): string => {
            return normalizeId(item.id);
          })
          .filter(Boolean),
      );
      const modeIncidentCount: number = distinctModeIncidentIds.size;

      for (const learnedCase of publicIncidentCases) {
        const takeaways: Array<string> =
          learnedCase.postmortemTakeaway?.preventionTakeaways || [];

        if (takeaways.length === 0) {
          continue;
        }

        const incidentId: string = normalizeId(learnedCase.id);
        if (!incidentId) {
          continue;
        }

        for (const rawTakeaway of takeaways) {
          if (AgentsMdUpdater.containsPromptInjection(rawTakeaway)) {
            continue;
          }

          const sanitized: string | null =
            AgentsMdUpdater.sanitizeBulletText(rawTakeaway);
          if (!sanitized) {
            continue;
          }

          const key: string = normalizeTakeawayKey(sanitized);
          if (!key) {
            continue;
          }

          let acc: CandidateAccumulator | undefined = byKey.get(key);
          if (!acc) {
            acc = {
              takeaway: sanitized,
              serviceId: serviceLesson.service.id,
              serviceName: serviceLesson.service.name,
              incidentIds: new Set<string>(),
              incidentReferences: new Set<string>(),
              modeRecurrenceMax: 0,
            };
            byKey.set(key, acc);
          }

          acc.incidentIds.add(incidentId);
          if (learnedCase.reference) {
            acc.incidentReferences.add(learnedCase.reference);
          }
          if (modeIncidentCount > acc.modeRecurrenceMax) {
            acc.modeRecurrenceMax = modeIncidentCount;
          }
        }
      }
    }
  }

  const recurring: Array<PostmortemPreventionGuideline> = [];

  for (const acc of byKey.values()) {
    const occurrenceCount: number = Math.max(
      acc.incidentIds.size,
      acc.modeRecurrenceMax,
    );

    if (occurrenceCount < minRecurrenceCount) {
      continue;
    }

    recurring.push({
      takeaway: acc.takeaway,
      serviceId: acc.serviceId,
      serviceName: acc.serviceName,
      occurrenceCount,
      incidentReferences: Array.from(acc.incidentReferences).sort(),
    });
  }

  recurring.sort(
    (
      a: PostmortemPreventionGuideline,
      b: PostmortemPreventionGuideline,
    ): number => {
      if (b.occurrenceCount !== a.occurrenceCount) {
        return b.occurrenceCount - a.occurrenceCount;
      }

      return a.takeaway.localeCompare(b.takeaway);
    },
  );

  return recurring.slice(0, maxItems);
}

/*
 * Pure helper that runs `PostmortemMemoryExtractor.extract` across raw
 * incident postmortems, strictly excluding private incidents and alerts, and
 * returning prevention takeaways recurring across >= `minRecurrenceCount`
 * distinct non-private incidents.
 */
export function extractRecurringPostmortemGuidelinesFromIncidents(
  incidents: ReadonlyArray<RawPostmortemIncidentInput>,
  options?: {
    minRecurrenceCount?: number | undefined;
    maxItems?: number | undefined;
  },
): Array<PostmortemPreventionGuideline> {
  const minRecurrenceCount: number = Math.max(
    1,
    Math.floor(
      options?.minRecurrenceCount ?? DEFAULT_MIN_POSTMORTEM_RECURRENCE_COUNT,
    ),
  );
  const maxItems: number = Math.max(
    1,
    Math.floor(options?.maxItems ?? MAX_POSTMORTEM_GUIDELINES_PER_REPO),
  );

  const accByKey: Map<
    string,
    {
      takeaway: string;
      serviceId: string;
      serviceName: string;
      incidentIds: Set<string>;
      references: Set<string>;
    }
  > = new Map();

  for (const incident of incidents) {
    if (
      !incident ||
      incident.isPrivate === true ||
      incident.kind === "alert" ||
      !incident.postmortemNote
    ) {
      continue;
    }

    const incidentId: string = normalizeId(incident.id);
    if (!incidentId) {
      continue;
    }

    const extracted: PostmortemMemoryTakeaway | null =
      PostmortemMemoryExtractor.extract(incident.postmortemNote);

    if (!extracted || extracted.preventionTakeaways.length === 0) {
      continue;
    }

    const uniqueItems: Array<string> =
      PostmortemMemoryExtractor.mergeUniqueItems(
        [extracted.preventionTakeaways],
        extracted.preventionTakeaways.length,
      );

    for (const rawTakeaway of uniqueItems) {
      if (AgentsMdUpdater.containsPromptInjection(rawTakeaway)) {
        continue;
      }

      const sanitized: string | null =
        AgentsMdUpdater.sanitizeBulletText(rawTakeaway);
      if (!sanitized) {
        continue;
      }

      const key: string = normalizeTakeawayKey(sanitized);
      if (!key) {
        continue;
      }

      let existing:
        | {
            takeaway: string;
            serviceId: string;
            serviceName: string;
            incidentIds: Set<string>;
            references: Set<string>;
          }
        | undefined = accByKey.get(key);

      if (!existing) {
        existing = {
          takeaway: sanitized,
          serviceId: normalizeId(incident.serviceId),
          serviceName: (incident.serviceName || "").trim(),
          incidentIds: new Set<string>(),
          references: new Set<string>(),
        };
        accByKey.set(key, existing);
      }

      existing.incidentIds.add(incidentId);
      if (incident.reference) {
        existing.references.add(incident.reference);
      }
    }
  }

  const results: Array<PostmortemPreventionGuideline> = [];

  for (const entry of accByKey.values()) {
    if (entry.incidentIds.size < minRecurrenceCount) {
      continue;
    }

    results.push({
      takeaway: entry.takeaway,
      serviceId: entry.serviceId,
      serviceName: entry.serviceName,
      occurrenceCount: entry.incidentIds.size,
      incidentReferences: Array.from(entry.references).sort(),
    });
  }

  results.sort(
    (
      a: PostmortemPreventionGuideline,
      b: PostmortemPreventionGuideline,
    ): number => {
      if (b.occurrenceCount !== a.occurrenceCount) {
        return b.occurrenceCount - a.occurrenceCount;
      }
      return a.takeaway.localeCompare(b.takeaway);
    },
  );

  return results.slice(0, maxItems);
}

export function buildGuidelinesBranchName(data: {
  content: string;
  now: Date;
  attempt?: number | undefined;
}): string {
  const dateStamp: string = data.now
    .toISOString()
    .slice(0, 10)
    .replace(/-/g, "");
  const digest: string = crypto
    .createHash("sha256")
    .update(data.content, "utf8")
    .digest("hex")
    .slice(0, 8);
  const suffix: string =
    data.attempt && data.attempt > 1 ? `-${data.attempt}` : "";

  return `${GUIDELINES_BRANCH_PREFIX}${dateStamp}-${digest}${suffix}`;
}

export function buildGuidelinesPullRequestTitle(data: {
  filePath: string;
  createdFile: boolean;
}): string {
  if (data.createdFile) {
    return `docs(agents): create ${data.filePath} with verified repository guidelines`;
  }

  return `docs(agents): update ${data.filePath} with verified repository guidelines`;
}

export function buildGuidelinesPullRequestBody(data: {
  filePath: string;
  mergeResult: AgentsMdMergeResult;
  eligibleLessons: ReadonlyArray<EligibleRepositoryLesson>;
  postmortemGuidelines: ReadonlyArray<PostmortemPreventionGuideline>;
}): string {
  const confirmedCount: number = data.eligibleLessons.filter(
    (item: EligibleRepositoryLesson): boolean => {
      return item.eligibilityReason === "human-confirmed";
    },
  ).length;
  const recurringCount: number = data.eligibleLessons.length - confirmedCount;

  const lines: Array<string> = [
    `## Summary`,
    "",
    `Proposes an update to \`${data.filePath}\` from high-confidence, verified engineering lessons and recurring non-private postmortem prevention findings learned in OneUptime.`,
    "",
    `- **Guidelines in managed section:** ${data.mergeResult.totalCount} total (${data.mergeResult.addedCount} newly added)`,
    `- **Sources:** ${confirmedCount} human-confirmed lesson(s), ${recurringCount} strongly reinforced recurring lesson(s), ${data.postmortemGuidelines.length} recurring postmortem prevention finding(s)`,
  ];

  if (data.mergeResult.categoriesUpdated.length > 0) {
    lines.push(
      `- **Categories updated:** ${data.mergeResult.categoriesUpdated.join(", ")}`,
    );
  }

  lines.push(
    "",
    "## Safety & Scope",
    "",
    `- Only the delimited managed block between \`${AGENTS_MD_START_MARKER}\` and \`${AGENTS_MD_END_MARKER}\` was ${data.mergeResult.createdFile ? "created" : "updated"}.`,
    "- All human-written guidelines outside those markers are preserved verbatim.",
    "- Private incidents, private alerts, security cases, and secrets/credentials are strictly excluded.",
    "- Edit, refine, or close this pull request freely — OneUptime will not push to the default branch and enforces a per-repository cooldown between proposals.",
    "",
    "---",
    "_Proposed automatically by OneUptime from verified repository memory._",
  );

  return lines.join("\n");
}

function isProtectedBranchName(
  branchName: string,
  baseBranchName: string,
): boolean {
  const normalized: string = branchName.trim().toLowerCase();

  if (normalized === baseBranchName.trim().toLowerCase()) {
    return true;
  }

  for (const pattern of DEFAULT_PROTECTED_BRANCH_PATTERNS) {
    const lowerPattern: string = pattern.toLowerCase();
    if (lowerPattern.endsWith("/*")) {
      if (normalized.startsWith(lowerPattern.slice(0, -1))) {
        return true;
      }
    } else if (normalized === lowerPattern) {
      return true;
    }
  }

  return false;
}

export default class RepoGuidelinesSynthesizer {
  private static cooldownBackendForTests: GuidelinesCooldownStorageBackend | null =
    null;

  public static setCooldownBackendForTests(
    backend: GuidelinesCooldownStorageBackend | null,
  ): void {
    RepoGuidelinesSynthesizer.cooldownBackendForTests = backend;
  }

  public static getCooldownStorageKey(
    projectId: ObjectID | string,
    codeRepositoryId: ObjectID | string,
  ): string | null {
    const p: string = normalizeId(projectId);
    const r: string = normalizeId(codeRepositoryId);

    if (!p || !r) {
      return null;
    }

    return `${p}:${r}`;
  }

  /*
   * Synthesizes verified lessons + recurring non-private postmortem prevention
   * takeaways into `AGENTS.md` and opens a clean reviewable PR when changes
   * exist and all opt-in, cap, cooldown, and PolicyGateway gates pass.
   */
  @CaptureSpan()
  public static async proposeForRepository(
    options: SynthesizeGuidelinesOptions,
  ): Promise<SynthesizeGuidelinesResult> {
    const emptyCounts: Pick<
      SynthesizeGuidelinesResult,
      | "eligibleLessonCount"
      | "humanConfirmedLessonCount"
      | "recurringLessonCount"
      | "eligiblePostmortemCount"
    > = {
      eligibleLessonCount: 0,
      humanConfirmedLessonCount: 0,
      recurringLessonCount: 0,
      eligiblePostmortemCount: 0,
    };

    if (!options?.projectId || !options?.codeRepositoryId) {
      return {
        proposed: false,
        skippedReason: "invalid-input",
        detail: "Both projectId and codeRepositoryId are required.",
        ...emptyCounts,
      };
    }

    const filePath: string | null = validateAgentsMdFilePath(options.filePath);
    if (!filePath) {
      return {
        proposed: false,
        skippedReason: "invalid-file-path",
        detail: "Target guidelines file path must be a valid AGENTS.md path.",
        ...emptyCounts,
      };
    }

    const now: Date = options.now || OneUptimeDate.getCurrentDate();
    const cooldownDays: number = Math.max(
      0,
      options.cooldownDays ?? DEFAULT_GUIDELINES_COOLDOWN_DAYS,
    );
    const maxOpenGuidelinePrs: number = Math.max(
      0,
      Math.floor(
        options.maxOpenGuidelinePullRequests ?? MAX_OPEN_GUIDELINE_PRS_PER_REPO,
      ),
    );
    const cooldownBackend: GuidelinesCooldownStorageBackend =
      RepoGuidelinesSynthesizer.resolveCooldownBackend(options.cooldownBackend);

    // 1. Project-level AI opt-in check (fail-closed).
    let project: Project | null = null;
    try {
      project = await ProjectService.findOneById({
        id: options.projectId,
        select: { _id: true, enableAi: true },
        props: { isRoot: true },
      });
    } catch (error) {
      logger.warn(
        `RepoGuidelinesSynthesizer: could not read project ${options.projectId.toString()} (fail-closed): ${error}`,
      );
      return {
        proposed: false,
        skippedReason: "project-ai-disabled",
        detail: "Could not verify project AI setting.",
        ...emptyCounts,
      };
    }

    if (!project || project.enableAi === false) {
      return {
        proposed: false,
        skippedReason: "project-ai-disabled",
        detail: "AI features are disabled for this project.",
        ...emptyCounts,
      };
    }

    // 2. Load repository row scoped to this project.
    let repository: CodeRepository | null = null;
    try {
      repository = await CodeRepositoryService.findOneBy({
        query: {
          _id: options.codeRepositoryId.toString(),
          projectId: options.projectId,
        },
        select: {
          ...CODE_HOST_REPOSITORY_SELECT,
          maxOpenFixPullRequests: true,
          name: true,
        },
        props: { isRoot: true },
      });
    } catch (error) {
      logger.warn(
        `RepoGuidelinesSynthesizer: could not read repository ${options.codeRepositoryId.toString()}: ${error}`,
      );
      return {
        proposed: false,
        skippedReason: "repository-not-found",
        detail: "Could not load target code repository.",
        ...emptyCounts,
      };
    }

    if (!repository) {
      return {
        proposed: false,
        skippedReason: "repository-not-found",
        detail: "Code repository not found in this project.",
        ...emptyCounts,
      };
    }

    const organizationName: string = (repository.organizationName || "").trim();
    const repositoryName: string = (repository.repositoryName || "").trim();

    if (!organizationName || !repositoryName) {
      return {
        proposed: false,
        skippedReason: "repository-missing-slug",
        detail:
          "Code repository is missing organizationName or repositoryName.",
        ...emptyCounts,
      };
    }

    const repoFullName: string = `${organizationName}/${repositoryName}`;
    const hostType: CodeRepositoryType = CodeHost.readType(
      repository.repositoryHostedAt,
    );

    if (hostType === CodeRepositoryType.Git && !options.writer) {
      return {
        proposed: false,
        skippedReason: "code-host-no-api",
        detail: `Repository ${repoFullName} uses a plain Git host without a pull request API.`,
        ...emptyCounts,
      };
    }

    // 3. Per-repository OpenPullRequestCap check.
    try {
      const capDecision: OpenPullRequestCapDecision =
        await OpenPullRequestCap.checkForRepository({
          codeRepositoryId: options.codeRepositoryId,
          configuredLimit: repository.maxOpenFixPullRequests,
        });

      if (!capDecision.allowed) {
        return {
          proposed: false,
          skippedReason: capDecision.paused
            ? "repository-fix-prs-paused"
            : "open-pull-request-cap-reached",
          detail: OpenPullRequestCap.describeRejection({
            decision: capDecision,
            repositoryName: repoFullName,
          }),
          ...emptyCounts,
        };
      }
    } catch (error) {
      logger.warn(
        `RepoGuidelinesSynthesizer: open-PR cap check failed for ${repoFullName} (fail-closed): ${error}`,
      );
      return {
        proposed: false,
        skippedReason: "guideline-pr-state-unavailable",
        detail: "Could not verify repository open pull request cap.",
        ...emptyCounts,
      };
    }

    // 4. Per-repository max open guideline PR cap (<= 1) & cooldown gate (fail-closed).
    const rateGate:
      | { allowed: true }
      | {
          allowed: false;
          skippedReason:
            | "open-guideline-pr-exists"
            | "cooldown-active"
            | "guideline-pr-state-unavailable";
          detail: string;
          existingOpenPullRequest?:
            | {
                number?: number | undefined;
                url?: string | undefined;
                headRefName?: string | undefined;
              }
            | undefined;
          cooldownEndsAt?: string | undefined;
        } = await RepoGuidelinesSynthesizer.checkGuidelinePullRequestRateGate({
      projectId: options.projectId,
      codeRepositoryId: options.codeRepositoryId,
      repositoryName: repoFullName,
      now,
      cooldownDays,
      maxOpenGuidelinePrs,
      cooldownBackend,
    });

    if (!rateGate.allowed) {
      return {
        proposed: false,
        skippedReason: rateGate.skippedReason,
        detail: rateGate.detail,
        ...(rateGate.existingOpenPullRequest
          ? { existingOpenPullRequest: rateGate.existingOpenPullRequest }
          : {}),
        ...(rateGate.cooldownEndsAt
          ? { cooldownEndsAt: rateGate.cooldownEndsAt }
          : {}),
        ...emptyCounts,
      };
    }

    // 5. Aggregate eligible lessons from CodeRepositoryLessonStore.
    const storedLessons: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.listLessons(
        options.projectId,
        options.codeRepositoryId,
        {
          now,
          backend: options.lessonBackend,
        },
      );

    const eligibleLessons: Array<EligibleRepositoryLesson> =
      selectEligibleLessons(storedLessons, {
        now,
        minReinforcementCount: options.minReinforcementCount,
        minDecayedConfidence: options.minDecayedConfidence,
        minConfirmedDecayedConfidence: options.minConfirmedDecayedConfidence,
      });

    const humanConfirmedLessonCount: number = eligibleLessons.filter(
      (item: EligibleRepositoryLesson): boolean => {
        return item.eligibilityReason === "human-confirmed";
      },
    ).length;
    const recurringLessonCount: number =
      eligibleLessons.length - humanConfirmedLessonCount;

    // 6. Aggregate non-private recurring postmortem prevention takeaways under ReadAudience.
    const postmortemGuidelines: Array<PostmortemPreventionGuideline> =
      options.includePostmortems === false
        ? []
        : await RepoGuidelinesSynthesizer.loadRecurringPostmortemGuidelines({
            projectId: options.projectId,
            repository,
            services: options.services,
            readAudience: options.readAudience,
            minRecurrenceCount: options.minPostmortemRecurrenceCount,
          });

    const counts: Pick<
      SynthesizeGuidelinesResult,
      | "eligibleLessonCount"
      | "humanConfirmedLessonCount"
      | "recurringLessonCount"
      | "eligiblePostmortemCount"
    > = {
      eligibleLessonCount: eligibleLessons.length,
      humanConfirmedLessonCount,
      recurringLessonCount,
      eligiblePostmortemCount: postmortemGuidelines.length,
    };

    const guidelineInputs: Array<AgentsMdGuidelineInput> = [
      ...eligibleLessons.map(
        (item: EligibleRepositoryLesson): AgentsMdGuidelineInput => {
          return AgentsMdUpdater.fromCodeRepositoryLesson(
            item.lesson,
            (item.lesson.humanConfirmed ? 100 : 50) +
              Math.min(25, item.lesson.reinforcementCount * 5) +
              Math.round(item.decayedConfidence * 10),
          );
        },
      ),
      ...postmortemGuidelines.map(
        (item: PostmortemPreventionGuideline): AgentsMdGuidelineInput => {
          return AgentsMdUpdater.fromPostmortemPrevention({
            takeaway: item.takeaway,
            priority: 80 + Math.min(20, item.occurrenceCount * 4),
          });
        },
      ),
    ];

    if (guidelineInputs.length === 0) {
      return {
        proposed: false,
        skippedReason: "no-eligible-guidelines",
        detail:
          "No human-confirmed lessons, strongly reinforced recurring lessons, or recurring non-private postmortem prevention findings met eligibility thresholds.",
        ...counts,
      };
    }

    // 7. Resolve CodeHostWriter and CodeHostReader.
    let writer: CodeHostWriter | null = options.writer || null;

    if (!writer) {
      const opened: CodeHostWriterResult =
        await CodeHostWriters.open(repository);

      if (!opened.writer) {
        return {
          proposed: false,
          skippedReason:
            opened.gap === CodeHostWriterGap.NoApi
              ? "code-host-no-api"
              : "code-host-writer-unavailable",
          detail: `Could not open code host writer for ${repoFullName} (${opened.gap}).`,
          ...counts,
        };
      }

      writer = opened.writer;
    }

    const reader: CodeHostReader | null =
      options.reader ||
      (await CodeHostAccess.getReaderForRepository(repository));

    if (!reader || !reader.canReadCode) {
      return {
        proposed: false,
        skippedReason: "code-host-reader-unavailable",
        detail: `Could not open code host reader for ${repoFullName}.`,
        ...counts,
      };
    }

    // 8. Determine real default branch from host and read existing AGENTS.md safely.
    let baseBranchName: string = "";
    try {
      baseBranchName =
        (await writer.getDefaultBranchName())?.trim() ||
        (repository.mainBranchName || "").trim();
    } catch (error) {
      logger.warn(
        `RepoGuidelinesSynthesizer: could not read default branch for ${repoFullName}: ${error}`,
      );
      baseBranchName = "";
    }

    if (!baseBranchName) {
      return {
        proposed: false,
        skippedReason: "missing-default-branch",
        detail: `Could not determine default branch for ${repoFullName}.`,
        ...counts,
      };
    }

    let existingFile: CodeHostFileContent | null = null;
    try {
      existingFile = await reader.getFileContent({
        branchName: baseBranchName,
        filePath,
      });
    } catch (error) {
      // Fail closed: never mistake a transient host read error for a missing AGENTS.md file.
      logger.warn(
        `RepoGuidelinesSynthesizer: failed to read ${filePath} on ${repoFullName}@${baseBranchName} (fail-closed): ${error}`,
      );
      return {
        proposed: false,
        skippedReason: "agents-md-read-failed",
        detail: `Could not safely read existing ${filePath} on ${baseBranchName}.`,
        baseBranchName,
        ...counts,
      };
    }

    // 9. Run pure, deterministic AgentsMdUpdater.merge(...) and skip cleanly when unchanged.
    const mergeResult: AgentsMdMergeResult = AgentsMdUpdater.merge({
      existingContent: existingFile?.content ?? null,
      guidelines: guidelineInputs,
      maxTotalBullets: options.maxTotalBullets,
      maxBulletsPerCategory: options.maxBulletsPerCategory,
      maxBulletLength: options.maxBulletLength,
    });

    if (!mergeResult.changed || mergeResult.totalCount === 0) {
      return {
        proposed: false,
        skippedReason: "already-up-to-date",
        detail: `${filePath} already reflects all eligible verified guidelines.`,
        mergeResult,
        baseBranchName,
        ...counts,
      };
    }

    if (options.dryRun === true) {
      return {
        proposed: false,
        skippedReason: "dry-run",
        detail: `Dry run completed with ${mergeResult.addedCount} new guideline(s) (${mergeResult.totalCount} total).`,
        mergeResult,
        baseBranchName,
        ...counts,
      };
    }

    // 10-11. Evaluate PolicyGatewayService and allocate a fresh non-default branch on the code host.
    let allocatedBranchName: string | null = null;
    let lastPolicyDecision: PolicyEvaluationDecision | undefined = undefined;

    for (
      let attempt: number = 1;
      attempt <= MAX_BRANCH_ALLOCATION_ATTEMPTS;
      attempt++
    ) {
      const branchCandidate: string = buildGuidelinesBranchName({
        content: mergeResult.content,
        now,
        attempt,
      });

      if (
        !isGuidelinePullRequestBranch(branchCandidate) ||
        isProtectedBranchName(branchCandidate, baseBranchName)
      ) {
        continue;
      }

      const policyResult: PolicyGatewayEvaluationResult =
        await PolicyGatewayService.evaluate(
          {
            projectId: options.projectId.toString(),
            plane: PolicyExecutionPlane.CodeWrite,
            action: GUIDELINES_POLICY_ACTION,
            riskTier: PolicyRiskTier.LowRiskWrite,
            category: PolicyActionCategory.ConfigurationChange,
            isAutomated: true,
            target: {
              repository: repoFullName,
              repositoryId: options.codeRepositoryId.toString(),
              branchName: branchCandidate,
              defaultBranchName: baseBranchName,
              isBranchProtected: false,
              filePaths: [filePath],
            },
            evaluatedAt: now.toISOString(),
          },
          options.policyContext ? { context: options.policyContext } : {},
        );

      lastPolicyDecision = policyResult.decision;

      if (!policyResult.decision.allowed) {
        return {
          proposed: false,
          skippedReason: "policy-denied",
          detail: policyResult.decision.summary,
          mergeResult,
          policyDecision: policyResult.decision,
          baseBranchName,
          branchName: branchCandidate,
          ...counts,
        };
      }

      try {
        const created: boolean = await writer.createBranch({
          branchName: branchCandidate,
          fromBranchName: baseBranchName,
        });

        if (created) {
          allocatedBranchName = branchCandidate;
          break;
        }
      } catch (error) {
        logger.warn(
          `RepoGuidelinesSynthesizer: branch creation failed for ${repoFullName}/${branchCandidate}: ${error}`,
        );
        return {
          proposed: false,
          skippedReason: "branch-creation-failed",
          detail: `Could not create branch "${branchCandidate}" on ${repoFullName}.`,
          mergeResult,
          policyDecision: lastPolicyDecision,
          baseBranchName,
          ...counts,
        };
      }
    }

    if (!allocatedBranchName) {
      return {
        proposed: false,
        skippedReason: "branch-creation-failed",
        detail: `Could not allocate a unique guidelines branch on ${repoFullName}.`,
        mergeResult,
        ...(lastPolicyDecision ? { policyDecision: lastPolicyDecision } : {}),
        baseBranchName,
        ...counts,
      };
    }

    const policyDecision: PolicyEvaluationDecision | undefined =
      lastPolicyDecision;

    // 12. Verify expected blob SHA (optimistic concurrency) and commit AGENTS.md.
    let expected: Array<CodeHostFileExpected>;
    try {
      const blobs: Array<CodeHostFileBlob> = await writer.getFileBlobShas({
        branchName: allocatedBranchName,
        filePaths: [filePath],
      });

      const blob: CodeHostFileBlob | undefined = blobs[0];
      if (!blob || "failure" in blob) {
        return {
          proposed: false,
          skippedReason: "file-changed-concurrently",
          detail: `Could not verify current ${filePath} blob SHA on ${allocatedBranchName}.`,
          mergeResult,
          policyDecision,
          baseBranchName,
          branchName: allocatedBranchName,
          ...counts,
        };
      }

      if (existingFile === null && blob.blobSha !== null) {
        return {
          proposed: false,
          skippedReason: "file-changed-concurrently",
          detail: `${filePath} was created on ${baseBranchName} after it was read; aborting to avoid overwriting human edits.`,
          mergeResult,
          policyDecision,
          baseBranchName,
          branchName: allocatedBranchName,
          ...counts,
        };
      }

      if (existingFile?.blobSha && blob.blobSha !== existingFile.blobSha) {
        return {
          proposed: false,
          skippedReason: "file-changed-concurrently",
          detail: `${filePath} changed on ${baseBranchName} after it was read; aborting to avoid overwriting human edits.`,
          mergeResult,
          policyDecision,
          baseBranchName,
          branchName: allocatedBranchName,
          ...counts,
        };
      }

      expected = [
        {
          filePath: blob.filePath,
          blobSha: blob.blobSha,
          ...(blob.lastCommitId ? { lastCommitId: blob.lastCommitId } : {}),
        },
      ];
    } catch (error) {
      logger.warn(
        `RepoGuidelinesSynthesizer: blob SHA check failed for ${repoFullName}/${filePath}: ${error}`,
      );
      return {
        proposed: false,
        skippedReason: "file-changed-concurrently",
        detail: `Could not verify ${filePath} before committing.`,
        mergeResult,
        policyDecision,
        baseBranchName,
        branchName: allocatedBranchName,
        ...counts,
      };
    }

    const title: string = buildGuidelinesPullRequestTitle({
      filePath,
      createdFile: mergeResult.createdFile,
    });
    const body: string = buildGuidelinesPullRequestBody({
      filePath,
      mergeResult,
      eligibleLessons,
      postmortemGuidelines,
    });

    let commitMade: CodeHostCommitMade;
    try {
      commitMade = await writer.commitFiles({
        branchName: allocatedBranchName,
        commitMessage: title,
        files: [
          {
            filePath,
            content: mergeResult.content,
          },
        ],
        expected,
      });
    } catch (error) {
      logger.warn(
        `RepoGuidelinesSynthesizer: commit failed for ${repoFullName}/${allocatedBranchName}: ${error}`,
      );
      return {
        proposed: false,
        skippedReason: "commit-failed",
        detail: `Failed to commit ${filePath} update on branch ${allocatedBranchName}.`,
        mergeResult,
        policyDecision,
        baseBranchName,
        branchName: allocatedBranchName,
        ...counts,
      };
    }

    // 13. Open clean reviewable PR via CodeHostWriter.
    let openedPr: CodeHostOpenedPullRequest;
    try {
      openedPr = await writer.openPullRequest({
        baseBranchName,
        headBranchName: allocatedBranchName,
        title,
        body,
      });
    } catch (error) {
      logger.warn(
        `RepoGuidelinesSynthesizer: pull request creation failed for ${repoFullName}/${allocatedBranchName}: ${error}`,
      );
      return {
        proposed: false,
        skippedReason: "pull-request-creation-failed",
        detail: `Failed to open pull request for branch ${allocatedBranchName}.`,
        mergeResult,
        policyDecision,
        baseBranchName,
        branchName: allocatedBranchName,
        commitSha: commitMade.commitSha,
        ...counts,
      };
    }

    // 14. Record tracked PR row so OpenPullRequestCap, SyncPullRequestStates, and cooldown see it.
    await RepoGuidelinesSynthesizer.recordOpenedPullRequest({
      projectId: options.projectId,
      codeRepositoryId: options.codeRepositoryId,
      organizationName,
      repositoryName,
      baseBranchName,
      headBranchName: allocatedBranchName,
      title,
      body,
      openedPr,
    });

    // 15. Record cooldown timestamp in cache backend.
    await RepoGuidelinesSynthesizer.writeCooldownRecord({
      projectId: options.projectId,
      codeRepositoryId: options.codeRepositoryId,
      now,
      cooldownDays,
      pullRequestNumber: openedPr.number,
      pullRequestUrl: openedPr.htmlUrl,
      cooldownBackend,
    });

    return {
      proposed: true,
      mergeResult,
      policyDecision,
      baseBranchName,
      branchName: allocatedBranchName,
      commitSha: commitMade.commitSha,
      pullRequest: {
        id: openedPr.id,
        number: openedPr.number,
        htmlUrl: openedPr.htmlUrl,
        title,
        state: openedPr.state,
      },
      ...counts,
    };
  }

  /*
   * Periodic / batch project-level entry point: evaluates each connected
   * repository in a project independently so one skipped or unreachable repo
   * never blocks others.
   */
  @CaptureSpan()
  public static async proposeForProject(data: {
    projectId: ObjectID;
    now?: Date | undefined;
    maxRepositories?: number | undefined;
    dryRun?: boolean | undefined;
    cooldownDays?: number | undefined;
    lessonBackend?: CodeRepositoryLessonStorageBackend | undefined;
    cooldownBackend?: GuidelinesCooldownStorageBackend | undefined;
  }): Promise<ProjectGuidelinesSynthesisSummary> {
    const projectIdStr: string = data.projectId.toString();
    const limit: number = Math.max(
      1,
      Math.min(
        MAX_REPOSITORIES_PER_PROJECT_RUN,
        Math.floor(data.maxRepositories ?? MAX_REPOSITORIES_PER_PROJECT_RUN),
      ),
    );

    const project: Project | null = await ProjectService.findOneById({
      id: data.projectId,
      select: { _id: true, enableAi: true },
      props: { isRoot: true },
    });

    if (!project || project.enableAi === false) {
      return {
        projectId: projectIdStr,
        evaluatedCount: 0,
        proposedCount: 0,
        results: [],
      };
    }

    const repositories: Array<CodeRepository> =
      await CodeRepositoryService.findBy({
        query: { projectId: data.projectId },
        select: { _id: true },
        limit,
        skip: 0,
        props: { isRoot: true },
      });

    const results: Array<{
      codeRepositoryId: string;
      result: SynthesizeGuidelinesResult;
    }> = [];
    let proposedCount: number = 0;

    for (const repo of repositories) {
      if (!repo.id) {
        continue;
      }

      try {
        const result: SynthesizeGuidelinesResult =
          await RepoGuidelinesSynthesizer.proposeForRepository({
            projectId: data.projectId,
            codeRepositoryId: repo.id,
            now: data.now,
            dryRun: data.dryRun,
            cooldownDays: data.cooldownDays,
            lessonBackend: data.lessonBackend,
            cooldownBackend: data.cooldownBackend,
          });

        results.push({
          codeRepositoryId: repo.id.toString(),
          result,
        });

        if (result.proposed) {
          proposedCount++;
        }
      } catch (error) {
        logger.warn(
          `RepoGuidelinesSynthesizer: unexpected error for repo ${repo.id.toString()}: ${error}`,
        );
      }
    }

    return {
      projectId: projectIdStr,
      evaluatedCount: results.length,
      proposedCount,
      results,
    };
  }

  private static resolveCooldownBackend(
    backend?: GuidelinesCooldownStorageBackend | undefined,
  ): GuidelinesCooldownStorageBackend {
    return (
      backend ||
      RepoGuidelinesSynthesizer.cooldownBackendForTests ||
      DEFAULT_COOLDOWN_CACHE_BACKEND
    );
  }

  private static async checkGuidelinePullRequestRateGate(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    repositoryName: string;
    now: Date;
    cooldownDays: number;
    maxOpenGuidelinePrs: number;
    cooldownBackend: GuidelinesCooldownStorageBackend;
  }): Promise<
    | { allowed: true }
    | {
        allowed: false;
        skippedReason:
          | "open-guideline-pr-exists"
          | "cooldown-active"
          | "guideline-pr-state-unavailable";
        detail: string;
        existingOpenPullRequest?:
          | {
              number?: number | undefined;
              url?: string | undefined;
              headRefName?: string | undefined;
            }
          | undefined;
        cooldownEndsAt?: string | undefined;
      }
  > {
    if (data.maxOpenGuidelinePrs <= 0) {
      return {
        allowed: false,
        skippedReason: "open-guideline-pr-exists",
        detail: `Automatic AGENTS.md guideline pull requests are disabled for ${data.repositoryName} (maxOpenGuidelinePullRequests is 0).`,
      };
    }

    const cooldownMs: number = data.cooldownDays * DAY_IN_MS;
    const cooldownCutoff: Date = new Date(data.now.getTime() - cooldownMs);

    let openPullRequests: Array<AIAgentTaskPullRequest>;
    let recentPullRequests: Array<AIAgentTaskPullRequest>;

    try {
      [openPullRequests, recentPullRequests] = await Promise.all([
        AIAgentTaskPullRequestService.findBy({
          query: {
            projectId: data.projectId,
            codeRepositoryId: data.codeRepositoryId,
            pullRequestState: PullRequestState.Open,
          },
          select: {
            _id: true,
            headRefName: true,
            pullRequestNumber: true,
            pullRequestUrl: true,
            createdAt: true,
          },
          sort: { createdAt: SortOrder.Descending },
          limit: MAX_TRACKED_PULL_REQUESTS_READ,
          skip: 0,
          props: { isRoot: true },
        }),
        cooldownMs > 0
          ? AIAgentTaskPullRequestService.findBy({
              query: {
                projectId: data.projectId,
                codeRepositoryId: data.codeRepositoryId,
                createdAt: QueryHelper.greaterThanEqualTo(cooldownCutoff),
              },
              select: {
                _id: true,
                headRefName: true,
                pullRequestNumber: true,
                pullRequestUrl: true,
                createdAt: true,
              },
              sort: { createdAt: SortOrder.Descending },
              limit: MAX_TRACKED_PULL_REQUESTS_READ,
              skip: 0,
              props: { isRoot: true },
            })
          : Promise.resolve([]),
      ]);
    } catch (error) {
      logger.warn(
        `RepoGuidelinesSynthesizer: could not query tracked guideline PRs for ${data.repositoryName} (fail-closed): ${error}`,
      );
      return {
        allowed: false,
        skippedReason: "guideline-pr-state-unavailable",
        detail: `Could not verify existing guideline pull requests for ${data.repositoryName}.`,
      };
    }

    const openGuidelinePrs: Array<AIAgentTaskPullRequest> =
      openPullRequests.filter((pr: AIAgentTaskPullRequest): boolean => {
        return isGuidelinePullRequestBranch(pr.headRefName);
      });

    if (openGuidelinePrs.length >= data.maxOpenGuidelinePrs) {
      const existing: AIAgentTaskPullRequest = openGuidelinePrs[0]!;
      return {
        allowed: false,
        skippedReason: "open-guideline-pr-exists",
        detail: `Repository ${data.repositoryName} already has ${openGuidelinePrs.length} open AGENTS.md guideline pull request(s) (max ${data.maxOpenGuidelinePrs}).`,
        existingOpenPullRequest: {
          ...(existing.pullRequestNumber !== undefined
            ? { number: existing.pullRequestNumber }
            : {}),
          ...(existing.pullRequestUrl
            ? { url: existing.pullRequestUrl.toString() }
            : {}),
          ...(existing.headRefName
            ? { headRefName: existing.headRefName }
            : {}),
        },
      };
    }

    if (cooldownMs > 0) {
      // Check Postgres history first.
      for (const pr of recentPullRequests) {
        if (!isGuidelinePullRequestBranch(pr.headRefName) || !pr.createdAt) {
          continue;
        }

        const createdMs: number = new Date(pr.createdAt).getTime();
        if (!Number.isFinite(createdMs)) {
          continue;
        }

        const elapsedMs: number = data.now.getTime() - createdMs;
        if (elapsedMs >= 0 && elapsedMs < cooldownMs) {
          const cooldownEndsAt: string = new Date(
            createdMs + cooldownMs,
          ).toISOString();
          return {
            allowed: false,
            skippedReason: "cooldown-active",
            detail: `Repository ${data.repositoryName} is in its ${data.cooldownDays}-day AGENTS.md guideline proposal cooldown until ${cooldownEndsAt}.`,
            cooldownEndsAt,
          };
        }
      }

      // Also check cache cooldown record (covers transient DB write misses or non-DB test flows).
      const cacheKey: string | null =
        RepoGuidelinesSynthesizer.getCooldownStorageKey(
          data.projectId,
          data.codeRepositoryId,
        );

      if (cacheKey) {
        const rawRecord: string | null = await data.cooldownBackend.get(
          GUIDELINES_SYNTHESIZER_CACHE_NAMESPACE,
          cacheKey,
        );

        const lastProposedMs: number | null =
          RepoGuidelinesSynthesizer.parseCooldownTimestampMs(rawRecord);

        if (lastProposedMs !== null) {
          const elapsedMs: number = data.now.getTime() - lastProposedMs;
          if (elapsedMs >= 0 && elapsedMs < cooldownMs) {
            const cooldownEndsAt: string = new Date(
              lastProposedMs + cooldownMs,
            ).toISOString();
            return {
              allowed: false,
              skippedReason: "cooldown-active",
              detail: `Repository ${data.repositoryName} is in its ${data.cooldownDays}-day AGENTS.md guideline proposal cooldown until ${cooldownEndsAt}.`,
              cooldownEndsAt,
            };
          }
        }
      }
    }

    return { allowed: true };
  }

  private static parseCooldownTimestampMs(raw: string | null): number | null {
    if (!raw || typeof raw !== "string") {
      return null;
    }

    const trimmed: string = raw.trim();
    if (!trimmed) {
      return null;
    }

    try {
      const parsed: unknown = JSON.parse(trimmed);
      if (
        parsed &&
        typeof parsed === "object" &&
        typeof (parsed as CooldownRecord).lastProposedAt === "string"
      ) {
        const ms: number = Date.parse(
          (parsed as CooldownRecord).lastProposedAt,
        );
        return Number.isFinite(ms) ? ms : null;
      }
    } catch {
      const ms: number = Date.parse(trimmed);
      return Number.isFinite(ms) ? ms : null;
    }

    return null;
  }

  private static async writeCooldownRecord(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    now: Date;
    cooldownDays: number;
    pullRequestNumber: number;
    pullRequestUrl: string;
    cooldownBackend: GuidelinesCooldownStorageBackend;
  }): Promise<void> {
    if (data.cooldownDays <= 0) {
      return;
    }

    const key: string | null = RepoGuidelinesSynthesizer.getCooldownStorageKey(
      data.projectId,
      data.codeRepositoryId,
    );

    if (!key) {
      return;
    }

    const ttlSeconds: number = Math.max(
      60,
      Math.ceil(data.cooldownDays * 24 * 60 * 60),
    );
    const payload: CooldownRecord = {
      lastProposedAt: data.now.toISOString(),
      pullRequestNumber: data.pullRequestNumber,
      pullRequestUrl: data.pullRequestUrl,
    };

    try {
      await data.cooldownBackend.set(
        GUIDELINES_SYNTHESIZER_CACHE_NAMESPACE,
        key,
        JSON.stringify(payload),
        ttlSeconds,
      );
    } catch (error) {
      logger.debug(
        `RepoGuidelinesSynthesizer: failed to persist cooldown record for ${key}: ${error}`,
      );
    }
  }

  private static async loadRecurringPostmortemGuidelines(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    services?: ReadonlyArray<NamedService> | undefined;
    readAudience?: ReadAudience | undefined;
    minRecurrenceCount?: number | undefined;
  }): Promise<Array<PostmortemPreventionGuideline>> {
    // Always read postmortems strictly through project-wide ReadAudience (fail-closed on errors).
    let readAudience: ReadAudience;
    try {
      const rawAudience: ReadAudience =
        data.readAudience ||
        (await ReadAudienceReader.forSubject(
          { projectId: data.projectId },
          { withTelemetry: false },
        ));

      if (normalizeId(rawAudience.projectId) !== normalizeId(data.projectId)) {
        return [];
      }

      readAudience = sanitizeReadAudienceForGuidelines(rawAudience);
    } catch (error) {
      logger.warn(
        `RepoGuidelinesSynthesizer: could not build ReadAudience for project ${data.projectId.toString()}; skipping postmortems (fail-closed): ${error}`,
      );
      return [];
    }

    let linkedServices: Array<NamedService>;
    if (data.services && data.services.length > 0) {
      const normalizedServices: Array<NamedService> = data.services
        .map((service: NamedService): NamedService => {
          return {
            id: normalizeId(service.id),
            name: (service.name || "").trim() || "Unnamed service",
          };
        })
        .filter((service: NamedService): boolean => {
          return Boolean(service.id);
        })
        .slice(0, MAX_SERVICES_FOR_POSTMORTEMS);

      try {
        const readableServiceIds: Set<string> =
          await ReadAudienceReader.readReadableIds({
            service: ServiceService,
            ids: normalizedServices.map((service: NamedService): string => {
              return service.id;
            }),
            audience: readAudience,
          });

        linkedServices = normalizedServices.filter(
          (service: NamedService): boolean => {
            return readableServiceIds.has(service.id);
          },
        );
      } catch (error) {
        logger.debug(
          `RepoGuidelinesSynthesizer: could not verify readable services under ReadAudience (fail-closed): ${error}`,
        );
        return [];
      }
    } else {
      linkedServices = await RepoGuidelinesSynthesizer.discoverLinkedServices({
        projectId: data.projectId,
        repository: data.repository,
        readAudience,
      });
    }

    if (linkedServices.length === 0) {
      return [];
    }

    const allServiceLessons: Array<ServiceLessons> = [];

    for (
      let start: number = 0;
      start < linkedServices.length;
      start += MAX_SERVICES
    ) {
      const batch: Array<NamedService> = linkedServices.slice(
        start,
        start + MAX_SERVICES,
      );

      try {
        const lessons: Array<ServiceLessons> = await ServiceKnowledge.read({
          projectId: data.projectId,
          services: batch,
          readAudience,
        });
        allServiceLessons.push(...lessons);
      } catch (error) {
        logger.debug(
          `RepoGuidelinesSynthesizer: ServiceKnowledge.read failed for project ${data.projectId.toString()}: ${error}`,
        );
      }
    }

    return extractRecurringPostmortemGuidelines(allServiceLessons, {
      minRecurrenceCount: data.minRecurrenceCount,
    });
  }

  private static async discoverLinkedServices(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    readAudience: ReadAudience;
  }): Promise<Array<NamedService>> {
    try {
      const services: Array<Service> = await ServiceService.findBy({
        query: { projectId: data.projectId },
        select: {
          _id: true,
          name: true,
          repositoryUrl: true,
        },
        limit: MAX_SERVICES_DISCOVERY_READ,
        skip: 0,
        props: ReadAudiencePermission.getReadProps(data.readAudience),
      });

      const matched: Array<NamedService> = [];

      for (const service of services) {
        if (!service.id || !service.repositoryUrl) {
          continue;
        }

        const address: RepositoryAddress | null =
          CodeHostCommits.parseRepositoryAddress(
            service.repositoryUrl.toString(),
          );

        if (
          address &&
          CodeHostCommits.isRepositoryAt(data.repository, address)
        ) {
          matched.push({
            id: normalizeId(service.id),
            name: (service.name || "").trim() || "Unnamed service",
          });

          if (matched.length >= MAX_SERVICES_FOR_POSTMORTEMS) {
            break;
          }
        }
      }

      return matched;
    } catch (error) {
      logger.debug(
        `RepoGuidelinesSynthesizer: service discovery failed (fail-closed): ${error}`,
      );
      return [];
    }
  }

  private static async recordOpenedPullRequest(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    organizationName: string;
    repositoryName: string;
    baseBranchName: string;
    headBranchName: string;
    title: string;
    body: string;
    openedPr: CodeHostOpenedPullRequest;
  }): Promise<void> {
    try {
      const record: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
      record.projectId = data.projectId;
      record.codeRepositoryId = data.codeRepositoryId;
      record.title = truncateText(data.title, MAX_RECORD_TITLE_LENGTH);
      record.description = truncateText(
        data.body,
        MAX_RECORD_DESCRIPTION_LENGTH,
      );
      record.pullRequestId = data.openedPr.id;
      record.pullRequestNumber = data.openedPr.number;
      record.pullRequestState = data.openedPr.state;
      record.headRefName = data.headBranchName;
      record.baseRefName = data.baseBranchName;
      record.repoOrganizationName = data.organizationName;
      record.repoName = data.repositoryName;
      record.pullRequestUrl = URL.fromString(data.openedPr.htmlUrl);

      await AIAgentTaskPullRequestService.create({
        data: record,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.warn(
        `RepoGuidelinesSynthesizer: opened PR #${data.openedPr.number} on ${data.organizationName}/${data.repositoryName}, but failed to persist AIAgentTaskPullRequest record: ${error}`,
      );
    }
  }
}

export { AgentsMdGuidelineCategory };
