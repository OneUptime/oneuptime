import FixProductionCheck from "../../../../Types/AI/FixProductionCheck";
import {
  CodeRepositoryLessonCandidate,
  CodeRepositoryLessonCategory,
  CodeRepositoryLessonSource,
  MAX_LESSON_GUIDANCE_LENGTH,
  MAX_LESSON_SUMMARY_LENGTH,
  computeLessonFingerprint,
  containsLessonPromptInjection,
  normalizeLessonFilePattern,
  sanitizeLessonFilePatterns,
  sanitizeLessonPullRequestUrl,
  sanitizeLessonText,
} from "../../../../Types/AI/CodeRepositoryLesson";
import { isBotLogin } from "../../CodeRepository/ProductionReview/ProductionReviewHost";
import CiFailureLogSanitizer from "./CiFailureLogSanitizer";

/*
 * Pure, deterministic repository lesson extractor (Issue #13190).
 *
 * Zero mandatory LLM dependency: runs synchronously and deterministically on
 * structured PR diffs, review comments, and production-regression verdicts so
 * lessons are fast, cheap, reproducible, redacted, prompt-injection fenced,
 * and easy to unit-test.
 */

export const MAX_LESSONS_PER_EXTRACTION: number = 5;

export interface ChangedFileSnapshot {
  path: string;
  status: string;
  previousPath?: string | undefined;
  additions?: number | undefined;
  deletions?: number | undefined;
  patch?: string | null | undefined;
}

export interface HumanCommitSnapshot {
  sha: string;
  message: string;
  authorLogin?: string | undefined;
  authorName?: string | undefined;
  authorEmail?: string | undefined;
  isBot?: boolean | undefined;
}

export interface HumanMergedEditInput {
  aiFiles: ReadonlyArray<ChangedFileSnapshot>;
  humanEditFiles: ReadonlyArray<ChangedFileSnapshot>;
  humanCommits?: ReadonlyArray<HumanCommitSnapshot> | undefined;
  pullRequestNumber?: number | undefined;
  pullRequestUrl?: string | undefined;
  pullRequestTitle?: string | undefined;
  botLogins?: ReadonlyArray<string> | undefined;
}

export interface PullRequestReviewCommentInput {
  id?: string | number | undefined;
  body: string;
  authorLogin?: string | undefined;
  isBot?: boolean | undefined;
  filePath?: string | undefined;
  line?: number | undefined;
  createdAt?: string | undefined;
  isReviewSummary?: boolean | undefined;
  reviewState?: string | undefined;
}

export type PullRequestReviewOutcome =
  | "closed_unmerged"
  | "merged"
  | "revised"
  | "open";

export interface ReviewCommentsInput {
  comments: ReadonlyArray<PullRequestReviewCommentInput>;
  pullRequestOutcome: PullRequestReviewOutcome;
  pullRequestNumber?: number | undefined;
  pullRequestUrl?: string | undefined;
  pullRequestTitle?: string | undefined;
  changedFilePaths?: ReadonlyArray<string> | undefined;
  botLogins?: ReadonlyArray<string> | undefined;
}

export interface ProductionRegressionInput {
  pullRequestNumber?: number | undefined;
  pullRequestUrl?: string | undefined;
  pullRequestTitle?: string | undefined;
  productionCheck?: FixProductionCheck | string | undefined;
  productionSummary: string;
  changedFilePaths?: ReadonlyArray<string> | undefined;
  deployedVersion?: string | undefined;
  deployedCommitSha?: string | undefined;
  exceptionType?: string | undefined;
  exceptionMessage?: string | undefined;
}

export interface HumanFollowUpCommitsResult {
  aiLastCommitSha: string | null;
  humanCommits: Array<HumanCommitSnapshot>;
  hasIntermediateBranchMerge: boolean;
}

const KNOWN_BOT_EXACT_LOGINS: ReadonlySet<string> = new Set<string>([
  "oneuptime",
  "oneuptime-ai",
  "oneuptime-ai-bot",
  "dependabot",
  "renovate",
  "github-actions",
  "codecov",
  "sonarcloud",
  "mergify",
  "snyk-bot",
  "kodiak-hq",
  "bors",
  "allcontributors",
]);

const LOCK_OR_GENERATED_FILE_PATTERNS: ReadonlyArray<RegExp> = [
  /(?:^|\/)package-lock\.json$/i,
  /(?:^|\/)yarn\.lock$/i,
  /(?:^|\/)pnpm-lock\.yaml$/i,
  /(?:^|\/)poetry\.lock$/i,
  /(?:^|\/)Cargo\.lock$/i,
  /(?:^|\/)go\.sum$/i,
  /(?:^|\/)Gemfile\.lock$/i,
  /(?:^|\/)composer\.lock$/i,
  /\.min\.(?:js|css)$/i,
];

const TEST_FILE_PATTERNS: ReadonlyArray<RegExp> = [
  /(?:^|\/)(?:__tests__|tests?|spec|specs)\//i,
  /\.(?:test|spec)\.[a-z0-9]+$/i,
  /_test\.go$/i,
  /(?:^|\/)test_[^/]+\.py$/i,
  /_spec\.rb$/i,
  /Test\.(?:java|kt|cs|php)$/i,
];

const GENERIC_NOISE_COMMIT_REGEX: RegExp =
  /^(?:wip|fix|fixes|fixed|lint|linting|format|formatting|prettier|style|typo|typos|nit|nits|cleanup|clean up|rebase|rebased|squash|update|updates|updated|minor|misc|tweaks?|address(?:ing)?\s+(?:review|feedback|comments?)|apply\s+suggestions?|merge\s+(?:branch|remote-tracking\s+branch|pull\s+request)|update\s+branch)$/i;

const MERGE_SYNC_COMMIT_REGEX: RegExp =
  /^(?:merge\s+(?:branch|remote-tracking\s+branch)\s+['"`]?[^'"`\s]+|update\s+branch\s+from\s+)/i;

const NON_ACTIONABLE_COMMENT_REGEX: RegExp =
  /^(?:lgtm|looks\s+good(?:\s+to\s+me)?|ship\s+it|approved|thanks|thank\s+you|thx|ty|nice|great|awesome|cool|sgtm|\+1|👍|🚀|✅|done|fixed|updated|rebased|closing|closed|merged|duplicate|superseded|never\s*mind|nvm|ok|okay|ack)[!.\s]*$/i;

const ONEUPTIME_OWN_COMMENT_MARKERS: ReadonlyArray<string> = [
  "<!-- oneuptime-",
  "<!--oneuptime-",
  "generated by oneuptime",
  "opened by oneuptime ai",
];

const ACTIONABLE_COMMENT_CUE_REGEX: RegExp =
  /\b(?:don'?t|do\s+not|never|avoid|must(?:\s+not)?|should(?:\s+not|n't)?|prefer|instead\s+of|always|please|need(?:s)?\s+to|make\s+sure|ensure|remember|missing|wrong|incorrect|breaks?|broken|failing|fails|guard|validate|check|handle|catch|throw|add\s+(?:a\s+|unit\s+)?test|tests?|spec|mock|helper|use\s+|keep\s+|move\s+|remove\s+|replace\s+|rename\s+|avoid\s+|scope\s+|tenant|projectid|permission|privacy|n\+1|index|cache|timeout|retry|rollback|idempotent)\b/i;

const HELPER_MODULE_REGEX: RegExp =
  /(?:TestingUtils|Helpers|Fixtures|Fake|InMemory|Mock|Factory)/i;
const IDENTIFIER_NAME_REGEX: RegExp = /^[A-Za-z_][A-Za-z0-9_]{2,40}$/;
const FIRST_SENTENCE_REGEX: RegExp = /^(.{15,195}?[.!?])(?:\s|$)/;
const CATEGORY_FORBIDDEN_REGEX: RegExp =
  /\b(?:don'?t|do\s+not|never|avoid|forbidden|must\s+not|shouldn'?t|deprecated|do\s+not\s+touch|wrong\s+approach)\b/i;
const CATEGORY_TEST_REGEX: RegExp =
  /\b(?:unit\s+test|tests?|jest|vitest|pytest|spec|mock|fixture|assert|coverage|deterministic|seeded)\b/i;
const CATEGORY_PERFORMANCE_REGEX: RegExp =
  /\b(?:n\+1|performance|slow|latency|cache|caching|index|batch|memory\s+leak|timeout|o\(n|pagination|bound(?:ed)?)\b/i;
const CATEGORY_DOMAIN_INVARIANT_REGEX: RegExp =
  /\b(?:tenant|projectid|permission|privacy|private\s+(?:incident|alert)|auth(?:orization)?|security|invariant|migration|schema|idempotent|atomic|race\s+condition|lock|scope)\b/i;
const CATEGORY_ERROR_HANDLING_REGEX: RegExp =
  /\b(?:error|exception|catch|null|undefined|fallback|retry|validate|validation|guard|edge\s+case|throw|fail[- ]closed)\b/i;
const CATEGORY_CONVENTION_REGEX: RegExp =
  /\b(?:convention|style|import|helper|util|naming|lint|eslint|type|typescript|use\s+|prefer\s+|always\s+)\b/i;
const REGRESSION_PERFORMANCE_REGEX: RegExp =
  /\b(?:p99|p95|latency|slower|cpu|memory)\b/;
const REGRESSION_DOMAIN_INVARIANT_REGEX: RegExp =
  /\b(?:side[- ]effect|slo\s+burn|leak|sensitive\s+data|error\s+rate\s+spike)\b/;

interface ConventionSwapRule {
  id: string;
  category: CodeRepositoryLessonCategory;
  removedPattern: RegExp;
  addedPattern: RegExp;
  summary: (scope: string) => string;
  guidance: (scope: string) => string;
  confidence: number;
}

const CONVENTION_SWAP_RULES: ReadonlyArray<ConventionSwapRule> = [
  {
    id: "oneuptime-date",
    category: CodeRepositoryLessonCategory.CodingConvention,
    removedPattern: /\b(?:new\s+Date\s*\(\s*\)|Date\.now\s*\(\s*\))/,
    addedPattern: /\bOneUptimeDate\./,
    summary: (scope: string): string => {
      return `Use OneUptimeDate helpers instead of raw Date/Date.now in ${scope}`;
    },
    guidance: (scope: string): string => {
      return `Human reviewers replaced raw Date/Date.now() calls with OneUptimeDate helpers in ${scope}. Use OneUptimeDate for timestamps and date math so time stays mockable and consistent.`;
    },
    confidence: 0.8,
  },
  {
    id: "structured-logger",
    category: CodeRepositoryLessonCategory.CodingConvention,
    removedPattern: /\bconsole\.(?:log|warn|error|debug|info)\s*\(/,
    addedPattern: /\blogger\.(?:debug|info|warn|error)\s*\(/,
    summary: (scope: string): string => {
      return `Use structured logger instead of console.* in ${scope}`;
    },
    guidance: (scope: string): string => {
      return `Human reviewers replaced console.* calls with structured logger.* calls in ${scope}. Use logger so output is redacted and routed through telemetry.`;
    },
    confidence: 0.8,
  },
  {
    id: "explicit-types-no-any",
    category: CodeRepositoryLessonCategory.CodingConvention,
    removedPattern: /(?::\s*any\b|\bas\s+any\b)/,
    addedPattern:
      /(?::\s*(?:unknown|string|number|boolean|Record<|Array<|[A-Z][A-Za-z0-9_]*))/,
    summary: (scope: string): string => {
      return `Avoid 'any' and use explicit TypeScript types in ${scope}`;
    },
    guidance: (scope: string): string => {
      return `Human reviewers replaced 'any' annotations/casts with explicit TypeScript types in ${scope}. Keep strict typing without 'any'.`;
    },
    confidence: 0.72,
  },
  {
    id: "deterministic-random",
    category: CodeRepositoryLessonCategory.TestPattern,
    removedPattern: /\bMath\.random\s*\(/,
    addedPattern:
      /\b(?:seededRandom|deterministic|crypto\.random|ObjectID\.generate)/i,
    summary: (scope: string): string => {
      return `Avoid unseeded Math.random() in ${scope}`;
    },
    guidance: (scope: string): string => {
      return `Human reviewers replaced Math.random() with deterministic or seeded generation in ${scope}. Avoid unseeded randomness to prevent flaky behavior.`;
    },
    confidence: 0.78,
  },
  {
    id: "shared-http-client",
    category: CodeRepositoryLessonCategory.CodingConvention,
    removedPattern: /\b(?:axios\.|fetch\s*\()/,
    addedPattern:
      /\b(?:API\.(?:get|post|put|patch|delete)|CodeHostHttp|CodeHostApiClient)\b/,
    summary: (scope: string): string => {
      return `Use repository HTTP client helpers instead of raw fetch/axios in ${scope}`;
    },
    guidance: (scope: string): string => {
      return `Human reviewers replaced direct fetch/axios calls with the repository's shared HTTP client helper in ${scope}.`;
    },
    confidence: 0.76,
  },
];

export default class CodeRepositoryLessonExtractor {
  /*
   * Determines whether an author identity belongs to a bot or OneUptime AI
   * itself so automated commits and bot comments are never misread as human
   * engineering guidance.
   */
  public static isBotAuthor(data: {
    authorLogin?: string | undefined;
    authorName?: string | undefined;
    authorEmail?: string | undefined;
    isBot?: boolean | undefined;
    botLogins?: ReadonlyArray<string> | undefined;
  }): boolean {
    if (data.isBot === true) {
      return true;
    }

    const login: string = (data.authorLogin || "").trim().toLowerCase();
    const name: string = (data.authorName || "").trim().toLowerCase();
    const email: string = (data.authorEmail || "").trim().toLowerCase();

    if (login) {
      if (isBotLogin(login) || KNOWN_BOT_EXACT_LOGINS.has(login)) {
        return true;
      }

      if (login.includes("oneuptime")) {
        return true;
      }

      if (data.botLogins) {
        for (const extra of data.botLogins) {
          const normalizedExtra: string = extra.trim().toLowerCase();

          if (normalizedExtra && login === normalizedExtra) {
            return true;
          }
        }
      }
    }

    if (
      name === "oneuptime ai agent" ||
      name === "oneuptime ai" ||
      name === "oneuptime[bot]" ||
      name.endsWith("[bot]")
    ) {
      return true;
    }

    if (
      email === "ai-agent@oneuptime.com" ||
      email.endsWith("[bot]@users.noreply.github.com")
    ) {
      return true;
    }

    return false;
  }

  /*
   * Determines whether a commit was authored by OneUptime AI itself (and NOT
   * by an unrelated third-party CI or formatting bot such as
   * `github-actions[bot]` that may run after a human pushes a commit).
   */
  public static isOneUptimeAiCommit(
    commit: Pick<
      HumanCommitSnapshot,
      "authorLogin" | "authorName" | "authorEmail" | "isBot"
    >,
    botLogins?: ReadonlyArray<string> | undefined,
  ): boolean {
    const login: string = (commit.authorLogin || "").trim().toLowerCase();
    const name: string = (commit.authorName || "").trim().toLowerCase();
    const email: string = (commit.authorEmail || "").trim().toLowerCase();

    if (
      login.includes("oneuptime") ||
      name === "oneuptime ai agent" ||
      name === "oneuptime ai" ||
      name === "oneuptime[bot]" ||
      email === "ai-agent@oneuptime.com"
    ) {
      return true;
    }

    if (login && botLogins) {
      for (const extra of botLogins) {
        const normalizedExtra: string = extra.trim().toLowerCase();

        if (normalizedExtra && login === normalizedExtra) {
          return true;
        }
      }
    }

    return false;
  }

  public static isMergeSyncCommitMessage(message: string): boolean {
    return MERGE_SYNC_COMMIT_REGEX.test((message || "").trim());
  }

  public static isTestFilePath(filePath: string): boolean {
    const normalized: string = (filePath || "").replace(/\\/g, "/").trim();
    return TEST_FILE_PATTERNS.some((pattern: RegExp): boolean => {
      return pattern.test(normalized);
    });
  }

  public static isIgnoredLockOrGeneratedFile(filePath: string): boolean {
    const normalized: string = (filePath || "").replace(/\\/g, "/").trim();
    return LOCK_OR_GENERATED_FILE_PATTERNS.some((pattern: RegExp): boolean => {
      return pattern.test(normalized);
    });
  }

  /*
   * Splits chronological PR commits into OneUptime AI's last commit and any
   * subsequent human commits pushed before merge. Detects intermediate branch
   * merge commits (`Merge branch 'main' into ...`) so callers do not confuse
   * base-branch merges with human edits.
   */
  public static findHumanFollowUpCommits(
    commits: ReadonlyArray<HumanCommitSnapshot>,
    botLogins?: ReadonlyArray<string> | undefined,
  ): HumanFollowUpCommitsResult {
    if (!Array.isArray(commits) || commits.length === 0) {
      return {
        aiLastCommitSha: null,
        humanCommits: [],
        hasIntermediateBranchMerge: false,
      };
    }

    let lastAiIndex: number = -1;

    for (let index: number = 0; index < commits.length; index++) {
      const commit: HumanCommitSnapshot = commits[index]!;

      if (
        CodeRepositoryLessonExtractor.isOneUptimeAiCommit(commit, botLogins)
      ) {
        lastAiIndex = index;
      }
    }

    if (
      lastAiIndex < 0 &&
      CodeRepositoryLessonExtractor.isBotAuthor({
        authorLogin: commits[0]!.authorLogin,
        authorName: commits[0]!.authorName,
        authorEmail: commits[0]!.authorEmail,
        isBot: commits[0]!.isBot,
        botLogins,
      })
    ) {
      /*
       * Self-hosted installations may rename the GitHub App slug so it does
       * not contain "oneuptime"; the PR's opening bot commit is still AI's.
       */
      lastAiIndex = 0;
    }

    if (lastAiIndex < 0 || lastAiIndex >= commits.length - 1) {
      return {
        aiLastCommitSha:
          lastAiIndex >= 0 ? commits[lastAiIndex]!.sha || null : null,
        humanCommits: [],
        hasIntermediateBranchMerge: false,
      };
    }

    const trailing: Array<HumanCommitSnapshot> = commits.slice(lastAiIndex + 1);
    let hasIntermediateBranchMerge: boolean = false;
    const humanCommits: Array<HumanCommitSnapshot> = [];

    for (const commit of trailing) {
      if (
        CodeRepositoryLessonExtractor.isMergeSyncCommitMessage(commit.message)
      ) {
        hasIntermediateBranchMerge = true;
        continue;
      }

      if (
        CodeRepositoryLessonExtractor.isBotAuthor({
          authorLogin: commit.authorLogin,
          authorName: commit.authorName,
          authorEmail: commit.authorEmail,
          isBot: commit.isBot,
          botLogins,
        })
      ) {
        continue;
      }

      humanCommits.push(commit);
    }

    return {
      aiLastCommitSha: commits[lastAiIndex]!.sha || null,
      humanCommits,
      hasIntermediateBranchMerge,
    };
  }

  /*
   * Defense-in-depth server-side text sanitization for untrusted PR content:
   * rejects prompt-injection attempts (returns "") and chains both
   * CiFailureLogSanitizer.redactText and sanitizeLessonText.
   */
  public static sanitizeUntrustedText(
    rawText: string | null | undefined,
    maxLength: number,
  ): string {
    if (!rawText || typeof rawText !== "string") {
      return "";
    }

    if (containsLessonPromptInjection(rawText)) {
      return "";
    }

    const serverRedacted: string = CiFailureLogSanitizer.redactText(rawText);

    if (containsLessonPromptInjection(serverRedacted)) {
      return "";
    }

    return sanitizeLessonText(serverRedacted, maxLength);
  }

  /*
   * Extractor 1: Human edits pushed between OneUptime AI's last commit and
   * the merged PR commit.
   */
  public static extractFromHumanMergedEdit(
    input: HumanMergedEditInput,
  ): Array<CodeRepositoryLessonCandidate> {
    const humanCommits: Array<HumanCommitSnapshot> = (
      input.humanCommits || []
    ).filter((commit: HumanCommitSnapshot): boolean => {
      return (
        !CodeRepositoryLessonExtractor.isBotAuthor({
          authorLogin: commit.authorLogin,
          authorName: commit.authorName,
          authorEmail: commit.authorEmail,
          isBot: commit.isBot,
          botLogins: input.botLogins,
        }) &&
        !CodeRepositoryLessonExtractor.isMergeSyncCommitMessage(commit.message)
      );
    });

    if (
      input.humanCommits &&
      input.humanCommits.length > 0 &&
      humanCommits.length === 0
    ) {
      // Every follow-up commit was a bot or base-branch sync merge.
      return [];
    }

    const meaningfulHumanFiles: Array<ChangedFileSnapshot> =
      input.humanEditFiles.filter((file: ChangedFileSnapshot): boolean => {
        const normalized: string | null = normalizeLessonFilePattern(file.path);
        return (
          Boolean(normalized) &&
          !CodeRepositoryLessonExtractor.isIgnoredLockOrGeneratedFile(
            normalized!,
          )
        );
      });

    if (meaningfulHumanFiles.length === 0) {
      return [];
    }

    const aiPathSet: Set<string> = new Set<string>(
      input.aiFiles
        .map((file: ChangedFileSnapshot): string | null => {
          return normalizeLessonFilePattern(file.path);
        })
        .filter((path: string | null): path is string => {
          return Boolean(path);
        })
        .map((path: string): string => {
          return path.toLowerCase();
        }),
    );

    const pullRequestUrl: string | undefined = sanitizeLessonPullRequestUrl(
      input.pullRequestUrl,
    );
    const prMeta: {
      pullRequestNumber?: number | undefined;
      pullRequestUrl?: string | undefined;
    } = {
      ...(input.pullRequestNumber !== undefined
        ? { pullRequestNumber: input.pullRequestNumber }
        : {}),
      ...(pullRequestUrl ? { pullRequestUrl } : {}),
    };

    const candidates: Array<CodeRepositoryLessonCandidate> = [];

    // 1. Detect test files added by human after AI's commit.
    const addedTestFiles: Array<ChangedFileSnapshot> =
      meaningfulHumanFiles.filter((file: ChangedFileSnapshot): boolean => {
        const status: string = file.status.toLowerCase();
        const normalized: string = (
          normalizeLessonFilePattern(file.path) || ""
        ).toLowerCase();

        return (
          CodeRepositoryLessonExtractor.isTestFilePath(file.path) &&
          (status === "added" || !aiPathSet.has(normalized))
        );
      });

    if (addedTestFiles.length > 0) {
      const sourceDirs: Array<string> =
        CodeRepositoryLessonExtractor.extractDirectoryScopes(
          [...input.aiFiles, ...meaningfulHumanFiles]
            .map((file: ChangedFileSnapshot): string => {
              return file.path;
            })
            .filter((path: string): boolean => {
              return !CodeRepositoryLessonExtractor.isTestFilePath(path);
            }),
        );
      const testDirs: Array<string> =
        CodeRepositoryLessonExtractor.extractDirectoryScopes(
          addedTestFiles.map((file: ChangedFileSnapshot): string => {
            return file.path;
          }),
        );
      const testHelpers: Array<string> =
        CodeRepositoryLessonExtractor.extractTestHelperHints(addedTestFiles);
      const primaryScope: string =
        sourceDirs[0] || testDirs[0] || "this repository";
      const testLocationHint: string =
        testDirs.length > 0 ? ` under ${testDirs.slice(0, 2).join(", ")}` : "";
      const helperHint: string =
        testHelpers.length > 0
          ? ` using existing helpers (${testHelpers.slice(0, 3).join(", ")})`
          : "";

      const summary: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          testHelpers.length > 0
            ? `Add unit tests${helperHint} for changes in ${primaryScope}`
            : `Add unit tests${testLocationHint} when changing ${primaryScope}`,
          MAX_LESSON_SUMMARY_LENGTH,
        );
      const guidance: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `Before merging, a developer added test coverage${testLocationHint}${helperHint} alongside changes in ${primaryScope}. Include matching unit tests when editing files in this area.`,
          MAX_LESSON_GUIDANCE_LENGTH,
        );

      if (summary && guidance) {
        candidates.push({
          source: CodeRepositoryLessonSource.HumanMergedEdit,
          category: CodeRepositoryLessonCategory.TestPattern,
          summary,
          guidance,
          filePatterns: sanitizeLessonFilePatterns([
            ...sourceDirs,
            ...testDirs,
          ]),
          confidence: 0.8,
          ...prMeta,
        });
      }
    }

    // 2. Detect AI-added or AI-touched files removed/reverted by human.
    const removedAiFiles: Array<ChangedFileSnapshot> =
      meaningfulHumanFiles.filter((file: ChangedFileSnapshot): boolean => {
        const status: string = file.status.toLowerCase();
        const normalized: string = (
          normalizeLessonFilePattern(file.path) || ""
        ).toLowerCase();

        return (
          (status === "removed" || status === "deleted") &&
          aiPathSet.has(normalized)
        );
      });

    if (removedAiFiles.length > 0) {
      const removedPaths: Array<string> = sanitizeLessonFilePatterns(
        removedAiFiles.map((file: ChangedFileSnapshot): string => {
          return file.path;
        }),
      );
      const removedScopes: Array<string> =
        CodeRepositoryLessonExtractor.extractDirectoryScopes(removedPaths);
      const targetLabel: string =
        removedPaths.length === 1
          ? removedPaths[0]!
          : removedScopes[0] || removedPaths.slice(0, 2).join(", ");

      const summary: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `Avoid adding or modifying ${targetLabel} (reverted by reviewer before merge)`,
          MAX_LESSON_SUMMARY_LENGTH,
        );
      const guidance: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `A developer removed AI-authored changes to ${removedPaths.slice(0, 3).join(", ")} before merging. Do not add or alter those files without an explicit requirement.`,
          MAX_LESSON_GUIDANCE_LENGTH,
        );

      if (summary && guidance) {
        candidates.push({
          source: CodeRepositoryLessonSource.HumanMergedEdit,
          category: CodeRepositoryLessonCategory.ForbiddenPattern,
          summary,
          guidance,
          filePatterns: sanitizeLessonFilePatterns([
            ...removedPaths,
            ...removedScopes,
          ]),
          confidence: 0.78,
          ...prMeta,
        });
      }
    }

    // 3. Detect helper/convention swaps, import swaps, and added guards from patches.
    const modifiedFiles: Array<ChangedFileSnapshot> =
      meaningfulHumanFiles.filter((file: ChangedFileSnapshot): boolean => {
        const status: string = file.status.toLowerCase();
        return (
          status !== "removed" &&
          status !== "deleted" &&
          typeof file.patch === "string" &&
          file.patch.length > 0
        );
      });

    const firedRuleIds: Set<string> = new Set<string>();
    const importSwapFiles: Array<{
      oldModule: string;
      newModule: string;
      filePath: string;
    }> = [];
    const tenantGuardFiles: Array<string> = [];
    const errorGuardFiles: Array<string> = [];

    for (const file of modifiedFiles) {
      const { addedLines, removedLines } =
        CodeRepositoryLessonExtractor.splitPatchLines(file.patch || "");
      const addedBlock: string = addedLines.join("\n");
      const removedBlock: string = removedLines.join("\n");
      const fileScope: string =
        CodeRepositoryLessonExtractor.directoryOf(file.path) || file.path;

      // 3a. Known convention replacement rules.
      for (const rule of CONVENTION_SWAP_RULES) {
        if (firedRuleIds.has(rule.id)) {
          continue;
        }

        if (
          rule.removedPattern.test(removedBlock) &&
          rule.addedPattern.test(addedBlock)
        ) {
          firedRuleIds.add(rule.id);
          const summary: string =
            CodeRepositoryLessonExtractor.sanitizeUntrustedText(
              rule.summary(fileScope),
              MAX_LESSON_SUMMARY_LENGTH,
            );
          const guidance: string =
            CodeRepositoryLessonExtractor.sanitizeUntrustedText(
              rule.guidance(fileScope),
              MAX_LESSON_GUIDANCE_LENGTH,
            );

          if (summary && guidance) {
            candidates.push({
              source: CodeRepositoryLessonSource.HumanMergedEdit,
              category: rule.category,
              summary,
              guidance,
              filePatterns: sanitizeLessonFilePatterns([fileScope, file.path]),
              confidence: rule.confidence,
              ...prMeta,
            });
          }
        }
      }

      // 3b. Swapped imports in the same file.
      const swap: { oldModule: string; newModule: string } | null =
        CodeRepositoryLessonExtractor.detectImportSwap(
          removedLines,
          addedLines,
        );

      if (swap) {
        importSwapFiles.push({ ...swap, filePath: file.path });
      }

      // 3c. Added tenant/permission invariants or error/null guards.
      if (
        !CodeRepositoryLessonExtractor.isTestFilePath(file.path) &&
        CodeRepositoryLessonExtractor.hasAddedTenantOrPermissionGuard(
          addedBlock,
          removedBlock,
        )
      ) {
        tenantGuardFiles.push(file.path);
      }

      if (
        !CodeRepositoryLessonExtractor.isTestFilePath(file.path) &&
        CodeRepositoryLessonExtractor.hasAddedErrorOrNullGuard(
          addedBlock,
          removedBlock,
        )
      ) {
        errorGuardFiles.push(file.path);
      }
    }

    for (const swap of importSwapFiles.slice(0, 2)) {
      const scope: string =
        CodeRepositoryLessonExtractor.directoryOf(swap.filePath) ||
        swap.filePath;
      const summary: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `Prefer importing from "${swap.newModule}" over "${swap.oldModule}" in ${scope}`,
          MAX_LESSON_SUMMARY_LENGTH,
        );
      const guidance: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `Before merging, a developer replaced import "${swap.oldModule}" with "${swap.newModule}" in ${scope}. Follow this module preference for changes in this area.`,
          MAX_LESSON_GUIDANCE_LENGTH,
        );

      if (summary && guidance) {
        candidates.push({
          source: CodeRepositoryLessonSource.HumanMergedEdit,
          category: CodeRepositoryLessonCategory.CodingConvention,
          summary,
          guidance,
          filePatterns: sanitizeLessonFilePatterns([scope, swap.filePath]),
          confidence: 0.74,
          ...prMeta,
        });
      }
    }

    if (tenantGuardFiles.length > 0) {
      const scopes: Array<string> =
        CodeRepositoryLessonExtractor.extractDirectoryScopes(tenantGuardFiles);
      const primaryScope: string = scopes[0] || tenantGuardFiles[0]!;
      const summary: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `Enforce tenant/permission scoping guards in ${primaryScope}`,
          MAX_LESSON_SUMMARY_LENGTH,
        );
      const guidance: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `Before merging, a developer added explicit tenant/permission scoping checks in ${primaryScope}. Always preserve projectId, permission, and privacy boundaries when modifying code in this area.`,
          MAX_LESSON_GUIDANCE_LENGTH,
        );

      if (summary && guidance) {
        candidates.push({
          source: CodeRepositoryLessonSource.HumanMergedEdit,
          category: CodeRepositoryLessonCategory.DomainInvariant,
          summary,
          guidance,
          filePatterns: sanitizeLessonFilePatterns([
            ...scopes,
            ...tenantGuardFiles.slice(0, 3),
          ]),
          confidence: 0.78,
          ...prMeta,
        });
      }
    }

    if (errorGuardFiles.length > 0) {
      const scopes: Array<string> =
        CodeRepositoryLessonExtractor.extractDirectoryScopes(errorGuardFiles);
      const primaryScope: string = scopes[0] || errorGuardFiles[0]!;
      const summary: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `Add defensive null/error handling guards in ${primaryScope}`,
          MAX_LESSON_SUMMARY_LENGTH,
        );
      const guidance: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `Before merging, a developer added explicit error handling or input/null validation guards in ${primaryScope}. Guard boundary inputs and failure paths defensively in this area.`,
          MAX_LESSON_GUIDANCE_LENGTH,
        );

      if (summary && guidance) {
        candidates.push({
          source: CodeRepositoryLessonSource.HumanMergedEdit,
          category: CodeRepositoryLessonCategory.ErrorHandling,
          summary,
          guidance,
          filePatterns: sanitizeLessonFilePatterns([
            ...scopes,
            ...errorGuardFiles.slice(0, 3),
          ]),
          confidence: 0.7,
          ...prMeta,
        });
      }
    }

    // 4. Extract actionable guidance from human commit messages.
    const editedScopes: Array<string> =
      CodeRepositoryLessonExtractor.extractDirectoryScopes(
        meaningfulHumanFiles.map((file: ChangedFileSnapshot): string => {
          return file.path;
        }),
      );

    for (const commit of humanCommits) {
      const firstLine: string = (commit.message || "").split("\n")[0]!.trim();
      const strippedPrefix: string = firstLine
        .replace(
          /^(?:feat|fix|chore|refactor|test|docs|perf|style|ci|build)(?:\([^)]+\))?!?:\s*/i,
          "",
        )
        .trim();

      if (
        strippedPrefix.length < 15 ||
        GENERIC_NOISE_COMMIT_REGEX.test(strippedPrefix) ||
        containsLessonPromptInjection(firstLine)
      ) {
        continue;
      }

      const cleanMessage: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          strippedPrefix,
          MAX_LESSON_SUMMARY_LENGTH,
        );

      if (!cleanMessage || cleanMessage.length < 12) {
        continue;
      }

      const category: CodeRepositoryLessonCategory =
        CodeRepositoryLessonExtractor.classifyTextCategory(cleanMessage);
      const scopeHint: string =
        editedScopes.length > 0 ? ` (${editedScopes[0]})` : "";
      const summary: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `Human pre-merge edit${scopeHint}: ${cleanMessage}`,
          MAX_LESSON_SUMMARY_LENGTH,
        );
      const guidance: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          `Developer revised the AI pull request before merging with note: "${cleanMessage}". Apply this expectation upfront for similar changes${scopeHint}.`,
          MAX_LESSON_GUIDANCE_LENGTH,
        );

      if (summary && guidance) {
        candidates.push({
          source: CodeRepositoryLessonSource.HumanMergedEdit,
          category,
          summary,
          guidance,
          filePatterns: sanitizeLessonFilePatterns([
            ...editedScopes,
            ...meaningfulHumanFiles
              .slice(0, 3)
              .map((file: ChangedFileSnapshot): string => {
                return file.path;
              }),
          ]),
          confidence: 0.68,
          ...prMeta,
        });
      }
    }

    // 5. Fallback signal when human substantially revised AI's files without matching above heuristics.
    if (candidates.length === 0) {
      const totalEditedLines: number = meaningfulHumanFiles.reduce(
        (sum: number, file: ChangedFileSnapshot): number => {
          return sum + (file.additions || 0) + (file.deletions || 0);
        },
        0,
      );

      if (totalEditedLines >= 3 || meaningfulHumanFiles.length >= 2) {
        const primaryScope: string =
          editedScopes[0] || meaningfulHumanFiles[0]!.path;
        const touchedList: string = meaningfulHumanFiles
          .slice(0, 3)
          .map((file: ChangedFileSnapshot): string => {
            return file.path;
          })
          .join(", ");
        const summary: string =
          CodeRepositoryLessonExtractor.sanitizeUntrustedText(
            `Human reviewer revised AI changes in ${primaryScope} before merge`,
            MAX_LESSON_SUMMARY_LENGTH,
          );
        const guidance: string =
          CodeRepositoryLessonExtractor.sanitizeUntrustedText(
            `A developer manually revised ${touchedList} after OneUptime AI's commit before merging. Inspect local conventions and edge cases carefully when modifying ${primaryScope}.`,
            MAX_LESSON_GUIDANCE_LENGTH,
          );

        if (summary && guidance) {
          candidates.push({
            source: CodeRepositoryLessonSource.HumanMergedEdit,
            category: CodeRepositoryLessonCategory.CodingConvention,
            summary,
            guidance,
            filePatterns: sanitizeLessonFilePatterns([
              ...editedScopes,
              ...meaningfulHumanFiles
                .slice(0, 3)
                .map((file: ChangedFileSnapshot): string => {
                  return file.path;
                }),
            ]),
            confidence: 0.45,
            ...prMeta,
          });
        }
      }
    }

    return CodeRepositoryLessonExtractor.deduplicateAndCapCandidates(
      candidates,
    );
  }

  /*
   * Extractor 2: Human review comments on rejected, closed-unmerged, merged,
   * or revised AI PRs. Filters bot/self comments, strips quotes/noise,
   * redacts secrets/PII, rejects prompt injection, and binds lessons to the
   * commented or mentioned file paths.
   */
  public static extractFromReviewComments(
    input: ReviewCommentsInput,
  ): Array<CodeRepositoryLessonCandidate> {
    if (!Array.isArray(input.comments) || input.comments.length === 0) {
      return [];
    }

    const pullRequestUrl: string | undefined = sanitizeLessonPullRequestUrl(
      input.pullRequestUrl,
    );
    const prMeta: {
      pullRequestNumber?: number | undefined;
      pullRequestUrl?: string | undefined;
    } = {
      ...(input.pullRequestNumber !== undefined
        ? { pullRequestNumber: input.pullRequestNumber }
        : {}),
      ...(pullRequestUrl ? { pullRequestUrl } : {}),
    };

    const fallbackScopes: Array<string> =
      CodeRepositoryLessonExtractor.extractDirectoryScopes(
        input.changedFilePaths || [],
      );

    const candidates: Array<CodeRepositoryLessonCandidate> = [];

    for (const comment of input.comments) {
      if (
        CodeRepositoryLessonExtractor.isBotAuthor({
          authorLogin: comment.authorLogin,
          isBot: comment.isBot,
          botLogins: input.botLogins,
        })
      ) {
        continue;
      }

      const rawBody: string = (comment.body || "").trim();

      if (!rawBody) {
        continue;
      }

      const rawLower: string = rawBody.toLowerCase();

      if (
        ONEUPTIME_OWN_COMMENT_MARKERS.some((marker: string): boolean => {
          return rawLower.includes(marker);
        })
      ) {
        continue;
      }

      // Fail closed on prompt-injection attempts BEFORE stripping markdown or comments.
      if (containsLessonPromptInjection(rawBody)) {
        continue;
      }

      const stripped: string =
        CodeRepositoryLessonExtractor.stripReviewCommentNoise(rawBody);

      if (!stripped || containsLessonPromptInjection(stripped)) {
        continue;
      }

      const redacted: string =
        CodeRepositoryLessonExtractor.sanitizeUntrustedText(
          stripped,
          MAX_LESSON_GUIDANCE_LENGTH,
        );

      if (
        !redacted ||
        redacted.length < 15 ||
        NON_ACTIONABLE_COMMENT_REGEX.test(redacted)
      ) {
        continue;
      }

      const isChangesRequested: boolean =
        (comment.reviewState || "").toUpperCase() === "CHANGES_REQUESTED";
      const isRejectedOutcome: boolean =
        input.pullRequestOutcome === "closed_unmerged";
      const hasInlinePath: boolean = Boolean(
        normalizeLessonFilePattern(comment.filePath),
      );

      if (
        !isChangesRequested &&
        !isRejectedOutcome &&
        !hasInlinePath &&
        !ACTIONABLE_COMMENT_CUE_REGEX.test(redacted)
      ) {
        continue;
      }

      const category: CodeRepositoryLessonCategory =
        CodeRepositoryLessonExtractor.classifyTextCategory(redacted);
      const source: CodeRepositoryLessonSource = isRejectedOutcome
        ? CodeRepositoryLessonSource.RejectedPullRequest
        : CodeRepositoryLessonSource.ReviewComment;

      const mentionedPaths: Array<string> =
        CodeRepositoryLessonExtractor.extractMentionedFilePaths(stripped);
      const inlineFile: string | null = normalizeLessonFilePattern(
        comment.filePath,
      );
      const inlineDir: string | null = inlineFile
        ? CodeRepositoryLessonExtractor.directoryOf(inlineFile)
        : null;

      const boundPatterns: Array<string> = sanitizeLessonFilePatterns([
        ...(inlineFile ? [inlineFile] : []),
        ...(inlineDir ? [inlineDir] : []),
        ...mentionedPaths,
        ...(inlineFile || mentionedPaths.length > 0 ? [] : fallbackScopes),
      ]);

      const firstSentence: string =
        CodeRepositoryLessonExtractor.extractFirstSentence(redacted);
      const summary: string = sanitizeLessonText(
        firstSentence,
        MAX_LESSON_SUMMARY_LENGTH,
      );

      const prefix: string = isRejectedOutcome
        ? "Rejected PR reviewer guidance: "
        : "Reviewer guidance: ";
      const guidance: string = sanitizeLessonText(
        `${prefix}${redacted}`,
        MAX_LESSON_GUIDANCE_LENGTH,
      );

      if (!summary || !guidance) {
        continue;
      }

      let confidence: number = isRejectedOutcome ? 0.78 : 0.68;

      if (isChangesRequested || hasInlinePath) {
        confidence = Math.min(0.88, confidence + 0.07);
      }

      candidates.push({
        source,
        category,
        summary,
        guidance,
        filePatterns: boundPatterns,
        confidence,
        ...prMeta,
      });
    }

    return CodeRepositoryLessonExtractor.deduplicateAndCapCandidates(
      candidates,
    );
  }

  /*
   * Extractor 3: Post-deploy FixProductionStatus.Regressed verdicts explaining
   * why an AI fix failed in production so future runs do not repeat it.
   */
  public static extractFromProductionRegression(
    input: ProductionRegressionInput,
  ): Array<CodeRepositoryLessonCandidate> {
    const rawSummary: string = (input.productionSummary || "").trim();
    const rawTitle: string = (input.pullRequestTitle || "").trim();

    if (!rawSummary && !rawTitle) {
      return [];
    }

    const safeProductionSummary: string =
      CodeRepositoryLessonExtractor.sanitizeUntrustedText(rawSummary, 350);
    const safeTitle: string =
      CodeRepositoryLessonExtractor.sanitizeUntrustedText(rawTitle, 120);
    const safeExceptionType: string =
      CodeRepositoryLessonExtractor.sanitizeUntrustedText(
        input.exceptionType || "",
        80,
      );
    const safeExceptionMessage: string =
      CodeRepositoryLessonExtractor.sanitizeUntrustedText(
        input.exceptionMessage || "",
        160,
      );
    const safeVersion: string =
      CodeRepositoryLessonExtractor.sanitizeUntrustedText(
        input.deployedVersion || "",
        64,
      );

    const filePatterns: Array<string> = sanitizeLessonFilePatterns(
      input.changedFilePaths || [],
    );
    const fileScopes: Array<string> =
      CodeRepositoryLessonExtractor.extractDirectoryScopes(filePatterns);
    const checkLabel: string =
      typeof input.productionCheck === "string" && input.productionCheck.trim()
        ? input.productionCheck.trim()
        : FixProductionCheck.Exception;

    const category: CodeRepositoryLessonCategory =
      CodeRepositoryLessonExtractor.classifyRegressionCategory(
        checkLabel,
        safeProductionSummary,
      );

    const subject: string =
      safeTitle ||
      safeExceptionType ||
      (filePatterns.length > 0 ? filePatterns[0]! : `${checkLabel} fix`);

    const summary: string = sanitizeLessonText(
      `Avoid repeating regressed ${checkLabel} fix: ${subject}`,
      MAX_LESSON_SUMMARY_LENGTH,
    );

    const guidanceParts: Array<string> = [
      `A previously merged AI fix regressed in production (${checkLabel}).`,
    ];

    if (safeProductionSummary) {
      guidanceParts.push(`Production verdict: ${safeProductionSummary}.`);
    }

    if (safeExceptionType || safeExceptionMessage) {
      const excDetail: string = [safeExceptionType, safeExceptionMessage]
        .filter(Boolean)
        .join(": ");
      guidanceParts.push(`Observed failure: ${excDetail}.`);
    }

    if (safeVersion) {
      guidanceParts.push(`Deployed version: ${safeVersion}.`);
    }

    if (filePatterns.length > 0) {
      guidanceParts.push(
        `Regressed files: ${filePatterns.slice(0, 4).join(", ")}. Verify root-cause fix and add regression coverage before modifying these files.`,
      );
    } else {
      guidanceParts.push(
        "Verify the underlying root cause and add regression coverage before proposing another fix.",
      );
    }

    const guidance: string = sanitizeLessonText(
      guidanceParts.join(" "),
      MAX_LESSON_GUIDANCE_LENGTH,
    );

    if (!summary || !guidance) {
      return [];
    }

    const pullRequestUrl: string | undefined = sanitizeLessonPullRequestUrl(
      input.pullRequestUrl,
    );

    return [
      {
        source: CodeRepositoryLessonSource.ProductionRegression,
        category,
        summary,
        guidance,
        filePatterns: sanitizeLessonFilePatterns([
          ...filePatterns,
          ...fileScopes,
        ]),
        confidence: 0.85,
        ...(input.pullRequestNumber !== undefined
          ? { pullRequestNumber: input.pullRequestNumber }
          : {}),
        ...(pullRequestUrl ? { pullRequestUrl } : {}),
      },
    ];
  }

  private static splitPatchLines(patch: string): {
    addedLines: Array<string>;
    removedLines: Array<string>;
  } {
    const addedLines: Array<string> = [];
    const removedLines: Array<string> = [];

    for (const line of patch.split("\n")) {
      if (line.startsWith("+++") || line.startsWith("---")) {
        continue;
      }

      if (line.startsWith("+")) {
        addedLines.push(line.slice(1));
      } else if (line.startsWith("-")) {
        removedLines.push(line.slice(1));
      }
    }

    return { addedLines, removedLines };
  }

  private static extractTestHelperHints(
    testFiles: ReadonlyArray<ChangedFileSnapshot>,
  ): Array<string> {
    const helpers: Set<string> = new Set<string>();
    const importRegex: RegExp =
      /import\s+(?:type\s+)?(?:\{([^}]+)\}|([A-Za-z0-9_]+))\s+from\s+["']([^"']+)["']/g;

    for (const file of testFiles) {
      if (!file.patch) {
        continue;
      }

      const { addedLines } = CodeRepositoryLessonExtractor.splitPatchLines(
        file.patch,
      );

      for (const line of addedLines) {
        importRegex.lastIndex = 0;
        let match: RegExpExecArray | null = importRegex.exec(line);

        while (match) {
          const modulePath: string = match[3] || "";
          const isHelperModule: boolean = HELPER_MODULE_REGEX.test(modulePath);

          if (isHelperModule) {
            const rawSymbols: string = match[1] || match[2] || "";

            for (const part of rawSymbols.split(",")) {
              const name: string = part.replace(/\s+as\s+.+$/i, "").trim();

              if (name && IDENTIFIER_NAME_REGEX.test(name)) {
                helpers.add(name);
              }
            }
          }

          match = importRegex.exec(line);
        }
      }
    }

    return Array.from(helpers).slice(0, 5);
  }

  private static detectImportSwap(
    removedLines: ReadonlyArray<string>,
    addedLines: ReadonlyArray<string>,
  ): { oldModule: string; newModule: string } | null {
    const importModuleRegex: RegExp =
      /^\s*import\s+[\s\S]*?\s+from\s+["']([^"']{2,100})["']/;

    const removedModules: Array<string> = [];
    const addedModules: Array<string> = [];

    for (const line of removedLines) {
      const match: RegExpExecArray | null = importModuleRegex.exec(line);

      if (match && match[1]) {
        removedModules.push(match[1]);
      }
    }

    for (const line of addedLines) {
      const match: RegExpExecArray | null = importModuleRegex.exec(line);

      if (match && match[1]) {
        addedModules.push(match[1]);
      }
    }

    const removedSet: Set<string> = new Set<string>(removedModules);
    const addedSet: Set<string> = new Set<string>(addedModules);

    const onlyRemoved: Array<string> = removedModules.filter(
      (mod: string): boolean => {
        return !addedSet.has(mod);
      },
    );
    const onlyAdded: Array<string> = addedModules.filter(
      (mod: string): boolean => {
        return !removedSet.has(mod);
      },
    );

    if (onlyRemoved.length === 1 && onlyAdded.length === 1) {
      const oldModule: string = onlyRemoved[0]!;
      const newModule: string = onlyAdded[0]!;

      // Skip trivial relative-depth tweaks pointing to the same basename.
      const oldBase: string = oldModule.split("/").pop() || oldModule;
      const newBase: string = newModule.split("/").pop() || newModule;

      if (oldBase.toLowerCase() !== newBase.toLowerCase()) {
        return { oldModule, newModule };
      }
    }

    return null;
  }

  private static hasAddedTenantOrPermissionGuard(
    addedBlock: string,
    removedBlock: string,
  ): boolean {
    const patterns: ReadonlyArray<RegExp> = [
      /\bprojectId\b/,
      /\bNotAuthorizedException\b/,
      /\bPermission\./,
      /\bisPrivate\b/,
      /\bcarriedIncidentIds\b|\bcarriedAlertIds\b/,
      /\bassert(?:User|Project|Access|Permission)/i,
    ];

    return patterns.some((pattern: RegExp): boolean => {
      return pattern.test(addedBlock) && !pattern.test(removedBlock);
    });
  }

  private static hasAddedErrorOrNullGuard(
    addedBlock: string,
    removedBlock: string,
  ): boolean {
    const patterns: ReadonlyArray<RegExp> = [
      /\btry\s*\{/,
      /\bBadDataException\b|\bNotFoundException\b/,
      /\bObjectID\.isValidUUID\b/,
      /\bArray\.isArray\s*\(/,
      /\bif\s*\(\s*![A-Za-z0-9_.?]+\s*(?:\|\|\s*![A-Za-z0-9_.?]+)?\s*\)\s*\{\s*(?:return|throw)\b/,
    ];

    return patterns.some((pattern: RegExp): boolean => {
      return pattern.test(addedBlock) && !pattern.test(removedBlock);
    });
  }

  private static stripReviewCommentNoise(body: string): string {
    // Strip HTML comments first.
    let text: string = body.replace(/<!--[\s\S]*?-->/g, " ");

    // Strip large fenced code blocks while keeping short inline examples.
    text = text.replace(
      /```[^\n]*\n([\s\S]*?)```/g,
      (_match: string, inner: string): string => {
        const trimmed: string = inner.trim();

        if (!trimmed || trimmed.length > 180) {
          return " ";
        }

        return ` (${trimmed.replace(/\s+/g, " ")}) `;
      },
    );

    // Drop quoted reply lines (`> ...`).
    const keptLines: Array<string> = [];

    for (const rawLine of text.split(/\r?\n/)) {
      const trimmed: string = rawLine.trim();

      if (!trimmed || trimmed.startsWith(">")) {
        continue;
      }

      // Strip leading @mention command prefixes (e.g. "@oneuptime revise: ...").
      const withoutMention: string = trimmed
        .replace(/^@[A-Za-z0-9_-]+(?:\[bot\])?[:,]?\s*/i, "")
        .trim();

      if (!withoutMention) {
        continue;
      }

      keptLines.push(withoutMention);
    }

    text = keptLines.join(" ");

    // Replace markdown links `[label](url)` with `label`.
    text = text.replace(/\[([^\]]{1,120})\]\([^)]+\)/g, "$1");
    // Strip markdown heading hashes and emphasis wrappers.
    text = text.replace(/(?:^|\s)#{1,6}\s+/g, " ");
    text = text.replace(/\*\*([^*]+)\*\*/g, "$1");
    text = text.replace(/\s+/g, " ").trim();

    return text;
  }

  private static extractMentionedFilePaths(text: string): Array<string> {
    const found: Array<string> = [];
    const regex: RegExp =
      /(?:^|[\s(`"'])([A-Za-z0-9_.-]+(?:\/[A-Za-z0-9_.-]+)+\.[A-Za-z0-9]{1,10})(?=$|[\s)`"',.:;!?])/g;
    let match: RegExpExecArray | null = regex.exec(text);

    while (match) {
      const candidate: string = match[1] || "";

      if (
        candidate &&
        !candidate.startsWith("http") &&
        !candidate.includes("..") &&
        !candidate.includes("@")
      ) {
        const normalized: string | null = normalizeLessonFilePattern(candidate);

        if (normalized) {
          found.push(normalized);
        }
      }

      match = regex.exec(text);
    }

    return sanitizeLessonFilePatterns(found);
  }

  private static extractFirstSentence(text: string): string {
    const match: RegExpExecArray | null = FIRST_SENTENCE_REGEX.exec(text);

    if (match && match[1]) {
      return match[1].trim();
    }

    return text;
  }

  private static classifyTextCategory(
    text: string,
  ): CodeRepositoryLessonCategory {
    if (CATEGORY_FORBIDDEN_REGEX.test(text)) {
      return CodeRepositoryLessonCategory.ForbiddenPattern;
    }

    if (CATEGORY_TEST_REGEX.test(text)) {
      return CodeRepositoryLessonCategory.TestPattern;
    }

    if (CATEGORY_PERFORMANCE_REGEX.test(text)) {
      return CodeRepositoryLessonCategory.Performance;
    }

    if (CATEGORY_DOMAIN_INVARIANT_REGEX.test(text)) {
      return CodeRepositoryLessonCategory.DomainInvariant;
    }

    if (CATEGORY_ERROR_HANDLING_REGEX.test(text)) {
      return CodeRepositoryLessonCategory.ErrorHandling;
    }

    if (CATEGORY_CONVENTION_REGEX.test(text)) {
      return CodeRepositoryLessonCategory.CodingConvention;
    }

    return CodeRepositoryLessonCategory.Other;
  }

  private static classifyRegressionCategory(
    checkLabel: string,
    summary: string,
  ): CodeRepositoryLessonCategory {
    const lowerCheck: string = checkLabel.toLowerCase();
    const lowerSummary: string = summary.toLowerCase();

    if (
      lowerCheck === FixProductionCheck.Performance.toLowerCase() ||
      lowerCheck === FixProductionCheck.Profile.toLowerCase() ||
      REGRESSION_PERFORMANCE_REGEX.test(lowerSummary)
    ) {
      return CodeRepositoryLessonCategory.Performance;
    }

    if (
      lowerCheck === FixProductionCheck.TelemetryLeak.toLowerCase() ||
      lowerCheck === FixProductionCheck.StoreConfiguration.toLowerCase() ||
      lowerCheck === FixProductionCheck.LlmQuality.toLowerCase() ||
      REGRESSION_DOMAIN_INVARIANT_REGEX.test(lowerSummary)
    ) {
      return CodeRepositoryLessonCategory.DomainInvariant;
    }

    return CodeRepositoryLessonCategory.ErrorHandling;
  }

  private static directoryOf(filePath: string): string | null {
    const normalized: string | null = normalizeLessonFilePattern(filePath);

    if (!normalized) {
      return null;
    }

    const lastSlash: number = normalized.lastIndexOf("/");
    return lastSlash > 0 ? normalized.slice(0, lastSlash) : null;
  }

  private static extractDirectoryScopes(
    filePaths: ReadonlyArray<string>,
  ): Array<string> {
    const dirs: Array<string> = [];

    for (const filePath of filePaths) {
      const dir: string | null =
        CodeRepositoryLessonExtractor.directoryOf(filePath);

      if (dir) {
        dirs.push(dir);
      }
    }

    return sanitizeLessonFilePatterns(dirs).slice(0, 3);
  }

  private static deduplicateAndCapCandidates(
    candidates: ReadonlyArray<CodeRepositoryLessonCandidate>,
  ): Array<CodeRepositoryLessonCandidate> {
    const seen: Set<string> = new Set<string>();
    const unique: Array<CodeRepositoryLessonCandidate> = [];

    for (const candidate of candidates) {
      const fingerprint: string = computeLessonFingerprint({
        category: candidate.category,
        summary: candidate.summary,
        guidance: candidate.guidance,
        filePatterns: candidate.filePatterns,
      });

      if (seen.has(fingerprint)) {
        continue;
      }

      seen.add(fingerprint);
      unique.push(candidate);
    }

    unique.sort(
      (
        a: CodeRepositoryLessonCandidate,
        b: CodeRepositoryLessonCandidate,
      ): number => {
        return (b.confidence ?? 0.5) - (a.confidence ?? 0.5);
      },
    );

    return unique.slice(0, MAX_LESSONS_PER_EXTRACTION);
  }
}
