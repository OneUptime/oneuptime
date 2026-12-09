import PromptText from "../../../Utils/AI/PromptText";
import { shortCommitSha } from "../../../Utils/Telemetry/ChangeEventFields";
import { ResolvedStackFrame } from "../../../Types/Telemetry/SourceMap";
import CiFailureLogSanitizer from "../AI/CodeFix/CiFailureLogSanitizer";
import { REDACTED } from "../LogRedaction";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import { CodeHostCommitReader } from "./CodeHost/CodeHostCommits";
import { CodeHostHttpError } from "./CodeHost/CodeHostHttp";
import CodeHostText from "./CodeHost/CodeHostText";
import {
  CodeHostChangedFile,
  CodeHostCommitFile,
  CodeHostCommitRange,
  CodeHostCommitSummary,
  CodeHostPullRequestSummary,
} from "./CodeHost/CodeHostTypes";
import {
  HunkHeader,
  LineRange,
  parseHunkHeader,
  toLineRanges,
} from "./ProductionReview/ProductionReviewDiff";
import {
  findPathsWithLineNumber,
  matchPathInTree,
  normalizeCandidatePath,
  normalizeCommitSha,
} from "./StackTraceRepoResolver";

/*
 * DETERMINISTIC SUSPECT-COMMIT & LINE-BLAME ATTRIBUTION.
 *
 * Bridges production telemetry (exception stack frames, source-map-resolved
 * frames, profile hotspots, or deploy-regression files) to the exact recent
 * commit(s), pull request(s), and author(s) that modified those files/lines.
 *
 * Works deterministically across GitHub, GitLab, and Forgejo/Gitea without
 * requiring GraphQL blame:
 *   1. Combines commits from a suspect deploy compare range (when available)
 *      with bounded per-file commit history (`listCommitsForFile`), pinned to
 *      the deployed `commitSha` with automatic fallback to `mainBranchName`.
 *   2. Parses unified-diff hunks (`extractHeadLineRangesFromPatch`) on the
 *      post-commit (HEAD / `+`) side to intersect exact frame line numbers
 *      and nearby lines against each commit's hunks.
 *   3. Also consumes direct `git blame` / `git log -L` line evidence when
 *      supplied (e.g. from a Runner workspace checkout).
 *   4. Ranks candidates deterministically by:
 *        exact-blame > exact-hunk-line > near-hunk-line > same-file
 *      weighted with top-of-stack priority, multi-frame convergence, deploy
 *      range/window membership, bounded recency, and total tie-breaking.
 *   5. Sanitizes every commit subject, author string, and PR title against
 *      secret leakage and prompt injection before any prompt or report sees it.
 */

export const MAX_ATTRIBUTION_TARGETS: number = 10;
export const MAX_ATTRIBUTION_FILES_PROBED: number = 4;
export const MAX_COMMITS_PER_FILE: number = 5;
export const MAX_COMMIT_PATCHES_FETCHED: number = 8;
export const MAX_COMMIT_PRS_LOOKED_UP: number = 3;
export const MAX_SUSPECT_COMMITS: number = 5;
export const NEAR_LINE_PROXIMITY: number = 10;
export const ATTRIBUTION_BUDGET_MS: number = 8_000;

const MAX_PATCH_CHARS: number = 200_000;
const MAX_COMMIT_SUBJECT_LENGTH: number = 160;
const MAX_AUTHOR_LENGTH: number = 80;
const MAX_PR_TITLE_LENGTH: number = 140;
const MAX_STACK_TRACE_LINES: number = 200;
const MAX_STACK_TRACE_LINE_LENGTH: number = 2_000;
const MAX_MULTI_FRAME_BONUSES: number = 4;

// Zero-width and BiDi control characters that could visually spoof text.
const INVISIBLE_FORMAT_CHARS_RE: RegExp =
  /[\u200B-\u200F\u202A-\u202E\u2066-\u2069\uFEFF\u2028\u2029]/g;

const SCHEME_PREFIX_RE: RegExp = /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//;
const LEADING_RELATIVE_SEGMENTS_RE: RegExp = /^(\.\.?\/)+/;
const STRIPE_KEY_RE: RegExp = /\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}\b/g;

export type SuspectMatchPrecision =
  | "exact-blame"
  | "exact-hunk-line"
  | "near-hunk-line"
  | "same-file";

const PRECISION_RANK: Record<SuspectMatchPrecision, number> = {
  "exact-blame": 0,
  "exact-hunk-line": 1,
  "near-hunk-line": 2,
  "same-file": 3,
};

export interface AttributionTarget {
  // Raw runtime path or repository-relative path (normalized internally).
  filePath: string;
  // 1-based line number from stack frame or profile hotspot, when known.
  lineNumber?: number | undefined;
  // Optional function name for context.
  functionName?: string | undefined;
  // 0 = top of stack (throw site), higher = deeper caller.
  frameIndex?: number | undefined;
}

export interface CommitFileChange {
  path: string;
  previousPath?: string | undefined;
  status?: string | undefined;
  // Unified diff hunks ("@@ -a,b +c,d @@"), when available.
  patch?: string | null | undefined;
  // Pre-parsed post-commit (HEAD) line ranges, when already known.
  touchedLineRanges?: Array<LineRange> | undefined;
  // Exact 1-based line numbers directly blamed on this commit (e.g. git blame).
  blamedLines?: Array<number> | undefined;
}

export interface CandidateCommit {
  sha: string;
  message: string;
  authorName: string;
  authorLogin?: string | undefined;
  committedAt?: string | undefined;
  pullRequestNumbers?: Array<number> | undefined;
  pullRequests?: Array<CodeHostPullRequestSummary> | undefined;
  files: Array<CommitFileChange>;
  // True when this commit belongs to the suspect deploy's commit range.
  inDeployRange?: boolean | undefined;
  // Optional repository label ("acme/checkout").
  repository?: string | undefined;
}

export interface MatchedTargetFrame {
  filePath: string;
  lineNumber?: number | undefined;
  functionName?: string | undefined;
  precision: SuspectMatchPrecision;
  // Distance in lines from closest touched hunk line (0 for exact, undefined for file-only).
  lineDistance?: number | undefined;
  frameIndex?: number | undefined;
}

export interface SanitizedPullRequestSummary {
  number: number;
  title: string;
  url?: string | undefined;
  authorLogin?: string | undefined;
}

export interface RankedSuspectCommit {
  sha: string;
  shortSha: string;
  subject: string;
  author: string;
  authorLogin?: string | undefined;
  committedAt?: string | undefined;
  pullRequestNumbers: Array<number>;
  pullRequests: Array<SanitizedPullRequestSummary>;
  repository?: string | undefined;
  score: number;
  bestPrecision: SuspectMatchPrecision;
  matchedFrames: Array<MatchedTargetFrame>;
  reasons: Array<string>;
  inDeployWindow: boolean;
}

export interface RankSuspectCommitsInput {
  targets: Array<AttributionTarget>;
  commits: Array<CandidateCommit>;
  // Reference timestamp for recency scoring; defaults deterministically to newest candidate commit time.
  referenceTime?: Date | undefined;
  deployWindowStart?: Date | undefined;
  deployWindowEnd?: Date | undefined;
  maxResults?: number | undefined;
}

export interface CodeHostAttributionInput {
  targets: Array<AttributionTarget>;
  reader: CodeHostCommitReader;
  // Optional deployed commitSha to pin history reads; falls back to fallbackRef on error.
  commitSha?: string | null | undefined;
  // Fallback branch name (e.g. mainBranchName) when commitSha is absent/invalid/unavailable.
  fallbackRef?: string | undefined;
  // Optional deploy compare range commits (e.g. from a suspect deploy change event).
  deployCommitSha?: string | null | undefined;
  previousDeployCommitSha?: string | null | undefined;
  // Optional repository file tree for mapping runtime paths (/app/src/x.ts) to repo paths.
  treePaths?: Array<string> | undefined;
  repositoryLabel?: string | undefined;
  referenceTime?: Date | undefined;
  deployWindowStart?: Date | undefined;
  deployWindowEnd?: Date | undefined;
  maxResults?: number | undefined;
  budgetMs?: number | undefined;
}

export interface CodeHostAttributionResult {
  suspectCommits: Array<RankedSuspectCommit>;
  resolvedRef?: string | undefined;
  isCommitPinned: boolean;
  filesProbed: Array<string>;
  degradedReason?: string | undefined;
}

/*
 * Sanitizes untrusted git text (commit subject, author name, PR title)
 * against secret leakage and prompt injection: strips ANSI/control/BiDi
 * characters, redacts credentials & PII, collapses to a single line, and
 * enforces a strict length cap.
 */
export function sanitizeCommitText(
  value: string | null | undefined,
  maxLength: number,
): string {
  const raw: string = typeof value === "string" ? value : "";

  if (!raw.trim()) {
    return "";
  }

  // Redact secrets BEFORE truncating so no token is ever split across a cap.
  const stripped: string = CiFailureLogSanitizer.stripAnsiAndControlSequences(
    raw,
  ).replace(INVISIBLE_FORMAT_CHARS_RE, " ");
  const redacted: string = CiFailureLogSanitizer.redactText(stripped).replace(
    STRIPE_KEY_RE,
    REDACTED,
  );
  const oneLine: string = redacted.replace(/\s+/g, " ").trim();

  return PromptText.field(oneLine, { maxLength });
}

// Keeps only http(s) URLs with credentials removed; drops unsafe schemes.
export function sanitizePullRequestUrl(
  value: string | null | undefined,
): string | undefined {
  const text: string = (value || "").trim();

  if (!text || text.length > 2000) {
    return undefined;
  }

  try {
    const parsed: URL = new URL(text);

    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
      return undefined;
    }

    parsed.username = "";
    parsed.password = "";
    return parsed.toString();
  } catch {
    return undefined;
  }
}

/*
 * Extracts post-commit (HEAD / `+`) line ranges touched by a unified diff patch.
 * Production executes the code AFTER a candidate commit landed, so a stack frame
 * line number corresponds to the `+` side of the candidate commit's hunks.
 *
 * Linear-time single pass over bounded patch text; malformed input returns [].
 */
export function extractHeadLineRangesFromPatch(
  patch: string | null | undefined,
): Array<LineRange> {
  if (!patch) {
    return [];
  }

  const bounded: string =
    patch.length > MAX_PATCH_CHARS ? patch.slice(0, MAX_PATCH_CHARS) : patch;
  const touchedLines: Set<number> = new Set<number>();

  let headLine: number = 0;
  let inHunk: boolean = false;

  for (const rawLine of bounded.split("\n")) {
    const line: string = rawLine.endsWith("\r")
      ? rawLine.slice(0, -1)
      : rawLine;

    if (line.startsWith("@@")) {
      const header: HunkHeader | null = parseHunkHeader(line);

      inHunk = Boolean(header);

      if (header) {
        headLine = header.headStart;
      }

      continue;
    }

    if (!inHunk) {
      continue;
    }

    if (line.startsWith("\\")) {
      // "\ No newline at end of file"
      continue;
    }

    if (line.startsWith("+") && !line.startsWith("+++")) {
      if (headLine > 0) {
        touchedLines.add(headLine);
      }
      headLine++;
      continue;
    }

    if (line.startsWith("-") && !line.startsWith("---")) {
      // A deletion impacts the surviving line immediately at the deletion point.
      touchedLines.add(Math.max(1, headLine));
      continue;
    }

    // Context line advances the head line counter without marking a touch.
    headLine++;
  }

  return toLineRanges(touchedLines);
}

/*
 * Shortest distance in lines from `line` to any range in `ranges`.
 * Returns 0 for an exact line hit, positive integer for nearby/distant lines,
 * or null when `ranges` is empty or `line` is not a valid 1-based line number.
 */
export function computeLineDistance(
  line: number | undefined,
  ranges: Array<LineRange>,
): number | null {
  if (
    line === undefined ||
    !Number.isSafeInteger(line) ||
    line <= 0 ||
    ranges.length === 0
  ) {
    return null;
  }

  let best: number | null = null;

  for (const range of ranges) {
    if (line >= range.start && line <= range.end) {
      return 0;
    }

    const distance: number =
      line < range.start ? range.start - line : line - range.end;

    if (best === null || distance < best) {
      best = distance;
    }
  }

  return best;
}

function cleanFramePath(rawPath: string): string {
  let cleaned: string = (rawPath || "").trim().replace(/\\/g, "/");

  const schemeMatch: RegExpMatchArray | null = cleaned.match(SCHEME_PREFIX_RE);
  if (schemeMatch) {
    const afterScheme: string = cleaned.substring(schemeMatch[0].length);
    const firstSlash: number = afterScheme.indexOf("/");
    cleaned = firstSlash >= 0 ? afterScheme.substring(firstSlash + 1) : "";
  }

  const queryIndex: number = cleaned.indexOf("?");
  if (queryIndex >= 0) {
    cleaned = cleaned.substring(0, queryIndex);
  }

  const hashIndex: number = cleaned.indexOf("#");
  if (hashIndex >= 0) {
    cleaned = cleaned.substring(0, hashIndex);
  }

  return cleaned.replace(LEADING_RELATIVE_SEGMENTS_RE, "");
}

function readDigits(text: string, from: number): number | undefined {
  let end: number = from;

  while (
    end < text.length &&
    end - from < 9 &&
    text.charCodeAt(end) >= 48 &&
    text.charCodeAt(end) <= 57
  ) {
    end++;
  }

  if (end === from) {
    return undefined;
  }

  const value: number = Number(text.slice(from, end));

  return Number.isSafeInteger(value) && value > 0 ? value : undefined;
}

function readLineNumberAfterPath(
  frameLine: string,
  rawPath: string,
): number | undefined {
  const at: number = frameLine.indexOf(rawPath);

  if (at === -1) {
    return undefined;
  }

  const after: number = at + rawPath.length;

  if (frameLine[after] === ":") {
    return readDigits(frameLine, after + 1);
  }

  const pythonMarker: number = frameLine.indexOf(", line ", after);

  if (pythonMarker !== -1 && pythonMarker - after <= 2) {
    return readDigits(frameLine, pythonMarker + ", line ".length);
  }

  return undefined;
}

/*
 * Extracts normalized, first-party file/line attribution targets from a raw
 * stack trace and/or source-map-resolved stack frames (top of stack first).
 * Dependency paths (node_modules, site-packages, vendor, gems) are skipped.
 */
export function extractAttributionTargetsFromStackTrace(
  stackTrace: string | null | undefined,
  resolvedFrames?: Array<ResolvedStackFrame> | null | undefined,
): Array<AttributionTarget> {
  const targets: Array<AttributionTarget> = [];
  const seen: Set<string> = new Set<string>();

  const pushTarget: (target: AttributionTarget) => void = (
    target: AttributionTarget,
  ): void => {
    if (targets.length >= MAX_ATTRIBUTION_TARGETS) {
      return;
    }

    const normalized: string | null = normalizeCandidatePath(
      cleanFramePath(target.filePath),
    );

    if (!normalized) {
      return;
    }

    const lineNumber: number | undefined =
      target.lineNumber &&
      Number.isSafeInteger(target.lineNumber) &&
      target.lineNumber > 0
        ? target.lineNumber
        : undefined;
    const key: string = `${normalized}:${lineNumber ?? ""}`;

    if (seen.has(key)) {
      return;
    }

    seen.add(key);
    targets.push({
      filePath: normalized,
      ...(lineNumber !== undefined ? { lineNumber } : {}),
      ...(target.functionName ? { functionName: target.functionName } : {}),
      frameIndex: targets.length,
    });
  };

  if (resolvedFrames && resolvedFrames.length > 0) {
    for (const frame of resolvedFrames) {
      const useOriginal: boolean = Boolean(
        frame.resolved && frame.originalFileName,
      );
      const rawPath: string = useOriginal
        ? frame.originalFileName!
        : frame.fileName;

      if (!rawPath) {
        continue;
      }

      const lineNumber: number | undefined = useOriginal
        ? frame.originalLineNumber
        : frame.lineNumber;
      const functionName: string | undefined =
        (useOriginal ? frame.originalFunctionName : undefined) ||
        frame.functionName ||
        undefined;

      pushTarget({
        filePath: rawPath,
        lineNumber,
        functionName,
      });

      if (targets.length >= MAX_ATTRIBUTION_TARGETS) {
        return targets;
      }
    }
  }

  if (!stackTrace) {
    return targets;
  }

  const lines: Array<string> = stackTrace
    .split(/\r?\n/)
    .slice(0, MAX_STACK_TRACE_LINES);

  for (const rawLine of lines) {
    const line: string = rawLine.slice(0, MAX_STACK_TRACE_LINE_LENGTH);
    const rawPaths: Array<string> = [];

    const pythonFile: number = line.indexOf('File "');

    if (pythonFile !== -1) {
      const close: number = line.indexOf('"', pythonFile + 6);

      if (close !== -1) {
        rawPaths.push(line.slice(pythonFile + 6, close));
      }
    }

    for (const found of findPathsWithLineNumber(line)) {
      if (!rawPaths.includes(found)) {
        rawPaths.push(found);
      }
    }

    for (const rawPath of rawPaths) {
      const lineNumber: number | undefined = readLineNumberAfterPath(
        line,
        rawPath,
      );

      pushTarget({
        filePath: rawPath,
        lineNumber,
      });

      if (targets.length >= MAX_ATTRIBUTION_TARGETS) {
        return targets;
      }
    }
  }

  return targets;
}

function normalizeRepoPath(path: string | undefined | null): string {
  if (!path) {
    return "";
  }

  return path
    .trim()
    .replace(/\\/g, "/")
    .replace(/\/{2,}/g, "/")
    .replace(/^\/+/, "")
    .replace(/^(\.\/)+/, "");
}

/*
 * Matches a normalized target path ("src/billing/charge.ts" or "Charge.java")
 * against a commit's changed file path ("services/checkout/src/billing/charge.ts")
 * by exact match or whole-segment suffix match.
 */
export function doesCommitPathMatchTarget(
  targetPath: string,
  commitPath: string,
): boolean {
  const target: string = normalizeRepoPath(targetPath);
  const candidate: string = normalizeRepoPath(commitPath);

  if (!target || !candidate) {
    return false;
  }

  if (target === candidate) {
    return true;
  }

  if (candidate.endsWith(`/${target}`)) {
    return true;
  }

  // Only allow target ending with candidate when candidate has >= 2 segments.
  if (candidate.includes("/") && target.endsWith(`/${candidate}`)) {
    return true;
  }

  return false;
}

function parseTimestampMs(value: string | undefined): number | null {
  if (!value) {
    return null;
  }

  const parsed: number = Date.parse(value);

  return Number.isFinite(parsed) ? parsed : null;
}

function findMatchingCommitKey(
  map: Map<string, CandidateCommit>,
  sha: string,
): string | null {
  const lower: string = sha.toLowerCase();

  if (map.has(lower)) {
    return lower;
  }

  for (const existingKey of map.keys()) {
    if (existingKey.startsWith(lower) || lower.startsWith(existingKey)) {
      return existingKey;
    }
  }

  return null;
}

function mergeFileChanges(
  existingFiles: Array<CommitFileChange>,
  incomingFiles: Array<CommitFileChange>,
): Array<CommitFileChange> {
  const byPath: Map<string, CommitFileChange> = new Map<
    string,
    CommitFileChange
  >();

  const addFile: (file: CommitFileChange) => void = (
    file: CommitFileChange,
  ): void => {
    const key: string = normalizeRepoPath(file.path);

    if (!key) {
      return;
    }

    const prev: CommitFileChange | undefined = byPath.get(key);

    if (!prev) {
      byPath.set(key, {
        ...file,
        path: key,
        ...(file.previousPath
          ? { previousPath: normalizeRepoPath(file.previousPath) }
          : {}),
        ...(file.blamedLines ? { blamedLines: [...file.blamedLines] } : {}),
        ...(file.touchedLineRanges
          ? { touchedLineRanges: [...file.touchedLineRanges] }
          : {}),
      });
      return;
    }

    const mergedBlamed: Array<number> = Array.from(
      new Set<number>([
        ...(prev.blamedLines || []),
        ...(file.blamedLines || []),
      ]),
    ).sort((a: number, b: number): number => {
      return a - b;
    });

    const mergedRanges: Array<LineRange> = [
      ...(prev.touchedLineRanges || []),
      ...(file.touchedLineRanges || []),
    ];

    byPath.set(key, {
      path: key,
      previousPath:
        prev.previousPath ||
        (file.previousPath ? normalizeRepoPath(file.previousPath) : undefined),
      status: prev.status || file.status,
      patch: prev.patch || file.patch,
      ...(mergedRanges.length > 0 ? { touchedLineRanges: mergedRanges } : {}),
      ...(mergedBlamed.length > 0 ? { blamedLines: mergedBlamed } : {}),
    });
  };

  for (const file of existingFiles) {
    addFile(file);
  }

  for (const file of incomingFiles) {
    addFile(file);
  }

  return Array.from(byPath.values());
}

function deduplicateCandidateCommits(
  commits: Array<CandidateCommit>,
): Array<CandidateCommit> {
  const merged: Map<string, CandidateCommit> = new Map<
    string,
    CandidateCommit
  >();

  for (const commit of commits) {
    const normalizedSha: string | null = normalizeCommitSha(commit.sha);

    if (!normalizedSha) {
      continue;
    }

    const matchKey: string | null = findMatchingCommitKey(
      merged,
      normalizedSha,
    );

    if (!matchKey) {
      merged.set(normalizedSha, {
        ...commit,
        sha: normalizedSha,
        files: mergeFileChanges([], commit.files || []),
        pullRequestNumbers: Array.from(
          new Set<number>([
            ...(commit.pullRequestNumbers || []),
            ...CodeHostText.readParenthesizedNumbers(commit.message || ""),
          ]),
        )
          .filter((n: number): boolean => {
            return Number.isSafeInteger(n) && n > 0;
          })
          .sort((a: number, b: number): number => {
            return a - b;
          }),
        pullRequests: [...(commit.pullRequests || [])],
      });
      continue;
    }

    const existing: CandidateCommit = merged.get(matchKey)!;
    const bestSha: string =
      normalizedSha.length > existing.sha.length ? normalizedSha : existing.sha;

    const prNumbers: Array<number> = Array.from(
      new Set<number>([
        ...(existing.pullRequestNumbers || []),
        ...(commit.pullRequestNumbers || []),
        ...CodeHostText.readParenthesizedNumbers(existing.message || ""),
        ...CodeHostText.readParenthesizedNumbers(commit.message || ""),
      ]),
    )
      .filter((n: number): boolean => {
        return Number.isSafeInteger(n) && n > 0;
      })
      .sort((a: number, b: number): number => {
        return a - b;
      });

    const prMap: Map<number, CodeHostPullRequestSummary> = new Map();

    for (const pr of [
      ...(existing.pullRequests || []),
      ...(commit.pullRequests || []),
    ]) {
      if (Number.isSafeInteger(pr.number) && pr.number > 0) {
        if (!prMap.has(pr.number)) {
          prMap.set(pr.number, pr);
        }
        if (!prNumbers.includes(pr.number)) {
          prNumbers.push(pr.number);
        }
      }
    }

    prNumbers.sort((a: number, b: number): number => {
      return a - b;
    });

    const bestMessage: string =
      (commit.message || "").length > (existing.message || "").length
        ? commit.message
        : existing.message || commit.message;

    const combined: CandidateCommit = {
      sha: bestSha,
      message: bestMessage,
      authorName:
        existing.authorName && existing.authorName !== "unknown"
          ? existing.authorName
          : commit.authorName || existing.authorName,
      authorLogin: existing.authorLogin || commit.authorLogin,
      committedAt: existing.committedAt || commit.committedAt,
      pullRequestNumbers: prNumbers,
      pullRequests: Array.from(prMap.values()),
      files: mergeFileChanges(existing.files || [], commit.files || []),
      inDeployRange: Boolean(existing.inDeployRange || commit.inDeployRange),
      repository: existing.repository || commit.repository,
    };

    if (bestSha !== matchKey) {
      merged.delete(matchKey);
    }

    merged.set(bestSha, combined);
  }

  return Array.from(merged.values());
}

function precisionBaseScore(
  precision: SuspectMatchPrecision,
  lineDistance?: number | undefined,
): number {
  switch (precision) {
    case "exact-blame":
      return 120;
    case "exact-hunk-line":
      return 100;
    case "near-hunk-line": {
      const dist: number = Math.max(
        1,
        Math.min(NEAR_LINE_PROXIMITY, lineDistance ?? NEAR_LINE_PROXIMITY),
      );
      return 70 - dist * 2;
    }
    default:
      return 25;
  }
}

function extraFrameConvergenceBonus(precision: SuspectMatchPrecision): number {
  switch (precision) {
    case "exact-blame":
    case "exact-hunk-line":
      return 30;
    case "near-hunk-line":
      return 18;
    default:
      return 8;
  }
}

function topOfStackBonus(frameIndex: number | undefined): number {
  if (frameIndex === 0) {
    return 10;
  }

  if (frameIndex === 1) {
    return 6;
  }

  if (frameIndex === 2) {
    return 3;
  }

  return 0;
}

function computeRecencyBonus(
  commitTimeMs: number | null,
  referenceTimeMs: number | null,
): number {
  if (commitTimeMs === null || referenceTimeMs === null) {
    return 0;
  }

  const ageHours: number = Math.max(
    0,
    (referenceTimeMs - commitTimeMs) / 3_600_000,
  );

  return Math.round((15 / (1 + ageHours / 24)) * 100) / 100;
}

/*
 * Pure deterministic suspect-commit ranking algorithm.
 *
 * Ranks candidate commits touching target stack frames / failing files:
 *   - Unrelated commits (touching none of the target files) are excluded.
 *   - Precision hierarchy: exact-blame > exact-hunk-line > near-hunk-line > same-file.
 *   - Weights top-of-stack priority, multi-frame convergence, deploy range/window
 *     membership, and bounded recency (using deterministic referenceTime).
 *   - Sanitizes all commit messages, authors, and PR titles against secrets and
 *     prompt injection.
 */
export function rankSuspectCommits(
  input: RankSuspectCommitsInput,
): Array<RankedSuspectCommit> {
  const maxResults: number = Math.max(
    1,
    Math.min(20, Math.floor(input.maxResults ?? MAX_SUSPECT_COMMITS)),
  );

  // Normalize and deduplicate target frames while preserving stack order.
  const targets: Array<AttributionTarget> = [];
  const seenTargets: Set<string> = new Set<string>();

  for (let index: number = 0; index < input.targets.length; index++) {
    const raw: AttributionTarget = input.targets[index]!;
    const normalizedPath: string | null =
      normalizeCandidatePath(cleanFramePath(raw.filePath)) ||
      normalizeRepoPath(raw.filePath) ||
      null;

    if (!normalizedPath) {
      continue;
    }

    const lineNumber: number | undefined =
      raw.lineNumber !== undefined &&
      Number.isSafeInteger(raw.lineNumber) &&
      raw.lineNumber > 0
        ? raw.lineNumber
        : undefined;
    const key: string = `${normalizedPath}:${lineNumber ?? ""}`;

    if (seenTargets.has(key)) {
      continue;
    }

    seenTargets.add(key);
    targets.push({
      filePath: normalizedPath,
      ...(lineNumber !== undefined ? { lineNumber } : {}),
      ...(raw.functionName ? { functionName: raw.functionName } : {}),
      frameIndex: raw.frameIndex ?? targets.length,
    });

    if (targets.length >= MAX_ATTRIBUTION_TARGETS) {
      break;
    }
  }

  if (targets.length === 0 || input.commits.length === 0) {
    return [];
  }

  const candidates: Array<CandidateCommit> = deduplicateCandidateCommits(
    input.commits,
  );

  if (candidates.length === 0) {
    return [];
  }

  // Deterministic reference time: caller-provided or newest candidate timestamp.
  let referenceTimeMs: number | null = input.referenceTime
    ? input.referenceTime.getTime()
    : null;

  if (referenceTimeMs === null) {
    for (const candidate of candidates) {
      const ts: number | null = parseTimestampMs(candidate.committedAt);

      if (ts !== null && (referenceTimeMs === null || ts > referenceTimeMs)) {
        referenceTimeMs = ts;
      }
    }
  }

  const deployWindowStartMs: number | null = input.deployWindowStart
    ? input.deployWindowStart.getTime()
    : null;
  const deployWindowEndMs: number | null = input.deployWindowEnd
    ? input.deployWindowEnd.getTime()
    : null;

  const ranked: Array<{
    result: RankedSuspectCommit;
    committedAtMs: number;
  }> = [];

  for (const commit of candidates) {
    const precomputedFiles: Array<{
      file: CommitFileChange;
      ranges: Array<LineRange>;
      blamedSet: Set<number>;
    }> = commit.files.map((file: CommitFileChange) => {
      const parsedFromPatch: Array<LineRange> = file.patch
        ? extractHeadLineRangesFromPatch(file.patch)
        : [];
      const combinedRanges: Array<LineRange> = [
        ...(file.touchedLineRanges || []),
        ...parsedFromPatch,
      ];
      const blamedSet: Set<number> = new Set<number>(
        (file.blamedLines || []).filter((n: number): boolean => {
          return Number.isSafeInteger(n) && n > 0;
        }),
      );

      return {
        file,
        ranges: combinedRanges,
        blamedSet,
      };
    });

    const matchedFrames: Array<MatchedTargetFrame> = [];

    for (const target of targets) {
      let bestFrameMatch: MatchedTargetFrame | null = null;

      for (const entry of precomputedFiles) {
        const matchesPrimary: boolean = doesCommitPathMatchTarget(
          target.filePath,
          entry.file.path,
        );
        const matchesPrevious: boolean = Boolean(
          entry.file.previousPath &&
            doesCommitPathMatchTarget(target.filePath, entry.file.previousPath),
        );

        if (!matchesPrimary && !matchesPrevious) {
          continue;
        }

        let precision: SuspectMatchPrecision = "same-file";
        let lineDistance: number | undefined = undefined;

        if (target.lineNumber !== undefined) {
          if (entry.blamedSet.has(target.lineNumber)) {
            precision = "exact-blame";
            lineDistance = 0;
          } else {
            const dist: number | null = computeLineDistance(
              target.lineNumber,
              entry.ranges,
            );

            if (dist === 0) {
              precision = "exact-hunk-line";
              lineDistance = 0;
            } else if (dist !== null && dist <= NEAR_LINE_PROXIMITY) {
              precision = "near-hunk-line";
              lineDistance = dist;
            }
          }
        }

        const candidateMatch: MatchedTargetFrame = {
          filePath: sanitizeCommitText(entry.file.path, 200) || target.filePath,
          ...(target.lineNumber !== undefined
            ? { lineNumber: target.lineNumber }
            : {}),
          ...(target.functionName
            ? {
                functionName: sanitizeCommitText(target.functionName, 100),
              }
            : {}),
          precision,
          ...(lineDistance !== undefined ? { lineDistance } : {}),
          ...(target.frameIndex !== undefined
            ? { frameIndex: target.frameIndex }
            : {}),
        };

        if (
          !bestFrameMatch ||
          PRECISION_RANK[candidateMatch.precision] <
            PRECISION_RANK[bestFrameMatch.precision] ||
          (candidateMatch.precision === bestFrameMatch.precision &&
            (candidateMatch.lineDistance ?? Number.MAX_SAFE_INTEGER) <
              (bestFrameMatch.lineDistance ?? Number.MAX_SAFE_INTEGER))
        ) {
          bestFrameMatch = candidateMatch;
        }
      }

      if (bestFrameMatch) {
        matchedFrames.push(bestFrameMatch);
      }
    }

    // Unrelated commits are never ranked as suspects.
    if (matchedFrames.length === 0) {
      continue;
    }

    matchedFrames.sort(
      (a: MatchedTargetFrame, b: MatchedTargetFrame): number => {
        const byPrecision: number =
          PRECISION_RANK[a.precision] - PRECISION_RANK[b.precision];

        if (byPrecision !== 0) {
          return byPrecision;
        }

        const byDistance: number =
          (a.lineDistance ?? Number.MAX_SAFE_INTEGER) -
          (b.lineDistance ?? Number.MAX_SAFE_INTEGER);

        if (byDistance !== 0) {
          return byDistance;
        }

        return (
          (a.frameIndex ?? Number.MAX_SAFE_INTEGER) -
          (b.frameIndex ?? Number.MAX_SAFE_INTEGER)
        );
      },
    );

    const bestFrame: MatchedTargetFrame = matchedFrames[0]!;
    let score: number =
      precisionBaseScore(bestFrame.precision, bestFrame.lineDistance) +
      topOfStackBonus(bestFrame.frameIndex);

    for (const extraFrame of matchedFrames.slice(
      1,
      1 + MAX_MULTI_FRAME_BONUSES,
    )) {
      score += extraFrameConvergenceBonus(extraFrame.precision);
    }

    const committedAtMs: number | null = parseTimestampMs(commit.committedAt);
    const inDeployTimeWindow: boolean = Boolean(
      committedAtMs !== null &&
        deployWindowStartMs !== null &&
        deployWindowEndMs !== null &&
        committedAtMs >= deployWindowStartMs &&
        committedAtMs <= deployWindowEndMs,
    );
    const inDeployWindow: boolean = Boolean(
      commit.inDeployRange || inDeployTimeWindow,
    );

    if (commit.inDeployRange) {
      score += 25;
    } else if (inDeployTimeWindow) {
      score += 15;
    }

    score += computeRecencyBonus(committedAtMs, referenceTimeMs);
    score = Math.round(score * 100) / 100;

    const sanitizedSubject: string =
      sanitizeCommitText(commit.message, MAX_COMMIT_SUBJECT_LENGTH) ||
      "(no commit message)";
    const sanitizedAuthorLogin: string = sanitizeCommitText(
      commit.authorLogin,
      MAX_AUTHOR_LENGTH,
    );
    const sanitizedAuthorName: string = sanitizeCommitText(
      commit.authorName,
      MAX_AUTHOR_LENGTH,
    );
    const author: string =
      sanitizedAuthorLogin || sanitizedAuthorName || "unknown";

    const pullRequestNumbers: Array<number> = Array.from(
      new Set<number>([
        ...(commit.pullRequestNumbers || []),
        ...(commit.pullRequests || []).map(
          (pr: CodeHostPullRequestSummary): number => {
            return pr.number;
          },
        ),
      ]),
    )
      .filter((n: number): boolean => {
        return Number.isSafeInteger(n) && n > 0;
      })
      .sort((a: number, b: number): number => {
        return a - b;
      });

    const sanitizedPullRequests: Array<SanitizedPullRequestSummary> = (
      commit.pullRequests || []
    )
      .filter((pr: CodeHostPullRequestSummary): boolean => {
        return Number.isSafeInteger(pr.number) && pr.number > 0;
      })
      .slice(0, 3)
      .map((pr: CodeHostPullRequestSummary): SanitizedPullRequestSummary => {
        const cleanUrl: string | undefined = sanitizePullRequestUrl(pr.url);
        const cleanLogin: string = sanitizeCommitText(
          pr.authorLogin,
          MAX_AUTHOR_LENGTH,
        );

        return {
          number: pr.number,
          title:
            sanitizeCommitText(pr.title, MAX_PR_TITLE_LENGTH) ||
            `PR #${pr.number}`,
          ...(cleanUrl ? { url: cleanUrl } : {}),
          ...(cleanLogin ? { authorLogin: cleanLogin } : {}),
        };
      });

    const reasons: Array<string> = [];
    const frameLabel: string =
      bestFrame.lineNumber !== undefined
        ? `${bestFrame.filePath}:${bestFrame.lineNumber}`
        : bestFrame.filePath;

    if (bestFrame.precision === "exact-blame") {
      reasons.push(`git blame attributed ${frameLabel}`);
    } else if (bestFrame.precision === "exact-hunk-line") {
      reasons.push(`modified exact line ${frameLabel}`);
    } else if (bestFrame.precision === "near-hunk-line") {
      reasons.push(
        `modified within ${bestFrame.lineDistance} line${bestFrame.lineDistance === 1 ? "" : "s"} of ${frameLabel}`,
      );
    } else {
      reasons.push(`modified file ${bestFrame.filePath}`);
    }

    if (matchedFrames.length > 1) {
      reasons.push(`touched ${matchedFrames.length} stack frames`);
    }

    if (commit.inDeployRange) {
      reasons.push("shipped in suspect deploy");
    } else if (inDeployTimeWindow) {
      reasons.push("committed in deploy window");
    }

    const sanitizedRepo: string = sanitizeCommitText(commit.repository, 120);

    ranked.push({
      committedAtMs: committedAtMs ?? 0,
      result: {
        sha: commit.sha,
        shortSha: shortCommitSha(commit.sha),
        subject: sanitizedSubject,
        author,
        ...(sanitizedAuthorLogin ? { authorLogin: sanitizedAuthorLogin } : {}),
        ...(commit.committedAt ? { committedAt: commit.committedAt } : {}),
        pullRequestNumbers,
        pullRequests: sanitizedPullRequests,
        ...(sanitizedRepo ? { repository: sanitizedRepo } : {}),
        score,
        bestPrecision: bestFrame.precision,
        matchedFrames,
        reasons,
        inDeployWindow,
      },
    });
  }

  ranked.sort(
    (
      a: { committedAtMs: number; result: RankedSuspectCommit },
      b: { committedAtMs: number; result: RankedSuspectCommit },
    ): number => {
      if (b.result.score !== a.result.score) {
        return b.result.score - a.result.score;
      }

      const byPrecision: number =
        PRECISION_RANK[a.result.bestPrecision] -
        PRECISION_RANK[b.result.bestPrecision];

      if (byPrecision !== 0) {
        return byPrecision;
      }

      if (b.result.matchedFrames.length !== a.result.matchedFrames.length) {
        return b.result.matchedFrames.length - a.result.matchedFrames.length;
      }

      if (b.committedAtMs !== a.committedAtMs) {
        return b.committedAtMs - a.committedAtMs;
      }

      return a.result.sha.localeCompare(b.result.sha);
    },
  );

  return ranked
    .slice(0, maxResults)
    .map(
      (entry: {
        committedAtMs: number;
        result: RankedSuspectCommit;
      }): RankedSuspectCommit => {
        return entry.result;
      },
    );
}

// Resolves a runtime frame path against a repository file tree when available.
export function resolveTargetPathInTree(
  rawFilePath: string,
  treePaths: Array<string> | undefined,
): string | null {
  const normalized: string | null = normalizeCandidatePath(
    cleanFramePath(rawFilePath),
  );

  if (!normalized) {
    return null;
  }

  if (!treePaths || treePaths.length === 0) {
    return normalized;
  }

  if (treePaths.includes(normalized)) {
    return normalized;
  }

  const matched: ReturnType<typeof matchPathInTree> = matchPathInTree(
    normalized,
    treePaths,
  );

  if (
    matched &&
    matched.matchedTreePaths.length === 1 &&
    (matched.isStrongMatch || matched.isUniqueBasename)
  ) {
    return matched.matchedTreePaths[0]!;
  }

  return normalized;
}

// Formats ranked suspect commits as safe, single-line bullet items for AI prompts.
export function formatSuspectCommitsForPrompt(
  commits: Array<RankedSuspectCommit>,
): Array<string> {
  return commits.map((commit: RankedSuspectCommit): string => {
    const safeSha: string =
      sanitizeCommitText(commit.shortSha, 16) || shortCommitSha(commit.sha);
    const safeAuthor: string =
      sanitizeCommitText(commit.author, MAX_AUTHOR_LENGTH) || "unknown";
    const safeSubject: string =
      sanitizeCommitText(commit.subject, MAX_COMMIT_SUBJECT_LENGTH) ||
      "(no commit message)";
    const safeRepo: string = sanitizeCommitText(commit.repository, 120);
    const safeWhen: string = sanitizeCommitText(commit.committedAt, 40);
    const prText: string =
      commit.pullRequestNumbers.length > 0
        ? ` (${commit.pullRequestNumbers
            .slice(0, 3)
            .map((n: number): string => {
              return `PR #${n}`;
            })
            .join(", ")})`
        : "";
    const repoText: string = safeRepo ? ` in ${safeRepo}` : "";
    const whenText: string = safeWhen ? ` at ${safeWhen}` : "";
    const framesText: string = commit.matchedFrames
      .slice(0, 3)
      .map((frame: MatchedTargetFrame): string => {
        const cleanPath: string = sanitizeCommitText(frame.filePath, 160);
        const loc: string =
          frame.lineNumber !== undefined
            ? `${cleanPath}:${frame.lineNumber}`
            : cleanPath;
        return `${loc} [${frame.precision}]`;
      })
      .join(", ");
    const reasonsText: string = sanitizeCommitText(
      commit.reasons.join("; "),
      240,
    );

    return `- commit ${safeSha}${repoText} by ${JSON.stringify(safeAuthor)}${prText}${whenText}: ${JSON.stringify(safeSubject)} (score ${commit.score}; frames: ${framesText}; ${reasonsText})`;
  });
}

function isCredentialRefusal(error: unknown): boolean {
  return error instanceof CodeHostHttpError && error.isCredentialRefusal();
}

export default class SuspectCommitAttribution {
  /*
   * Deterministically attributes target stack frames / failing files to the
   * most likely touching commits via CodeHost APIs (GitHub, GitLab, Forgejo).
   *
   * Strictly bounded (file cap, commit cap, patch fetch cap, PR lookup cap,
   * and wall-clock budget) and degrades gracefully on 404/network/shallow
   * errors — never throws.
   */
  @CaptureSpan()
  public static async attributeFromCodeHost(
    input: CodeHostAttributionInput,
  ): Promise<CodeHostAttributionResult> {
    const budgetMs: number = Math.max(
      100,
      Math.floor(input.budgetMs ?? ATTRIBUTION_BUDGET_MS),
    );
    const deadlineMs: number = Date.now() + budgetMs;
    const isPastBudget: () => boolean = (): boolean => {
      return Date.now() >= deadlineMs;
    };

    const resolvedTargets: Array<AttributionTarget> = [];
    const seenTargetKeys: Set<string> = new Set<string>();

    for (const target of input.targets) {
      if (resolvedTargets.length >= MAX_ATTRIBUTION_TARGETS) {
        break;
      }

      const repoPath: string | null = resolveTargetPathInTree(
        target.filePath,
        input.treePaths,
      );

      if (!repoPath) {
        continue;
      }

      const key: string = `${repoPath}:${target.lineNumber ?? ""}`;

      if (seenTargetKeys.has(key)) {
        continue;
      }

      seenTargetKeys.add(key);
      resolvedTargets.push({
        ...target,
        filePath: repoPath,
        frameIndex: target.frameIndex ?? resolvedTargets.length,
      });
    }

    if (resolvedTargets.length === 0) {
      return {
        suspectCommits: [],
        isCommitPinned: false,
        filesProbed: [],
      };
    }

    const uniqueFiles: Array<string> = [];

    for (const target of resolvedTargets) {
      if (
        !uniqueFiles.includes(target.filePath) &&
        uniqueFiles.length < MAX_ATTRIBUTION_FILES_PROBED
      ) {
        uniqueFiles.push(target.filePath);
      }
    }

    const requestedSha: string | null = normalizeCommitSha(input.commitSha);
    const fallbackRef: string | undefined =
      input.fallbackRef?.trim() || undefined;
    let resolvedRef: string | undefined = requestedSha || fallbackRef;
    let isCommitPinned: boolean = Boolean(requestedSha);
    let degradedReason: string | undefined = undefined;

    const candidatesBySha: Map<string, CandidateCommit> = new Map<
      string,
      CandidateCommit
    >();

    const upsertSummary: (
      summary: CodeHostCommitSummary,
      options?: {
        inDeployRange?: boolean | undefined;
        filePaths?: Array<string> | undefined;
        changedFiles?: Array<CodeHostChangedFile> | undefined;
        commitFiles?: Array<CodeHostCommitFile> | undefined;
      },
    ) => void = (
      summary: CodeHostCommitSummary,
      options?: {
        inDeployRange?: boolean | undefined;
        filePaths?: Array<string> | undefined;
        changedFiles?: Array<CodeHostChangedFile> | undefined;
        commitFiles?: Array<CodeHostCommitFile> | undefined;
      },
    ): void => {
      const sha: string | null = normalizeCommitSha(summary.sha);

      if (!sha) {
        return;
      }

      const files: Array<CommitFileChange> = [];

      for (const changed of options?.changedFiles || []) {
        files.push({
          path: changed.filename,
          ...(changed.previousFilename
            ? { previousPath: changed.previousFilename }
            : {}),
          status: changed.status,
          patch: changed.patch,
        });
      }

      for (const file of options?.commitFiles || []) {
        files.push({
          path: file.path,
          status: file.status,
        });
      }

      for (const filePath of options?.filePaths || []) {
        files.push({ path: filePath });
      }

      const existing: CandidateCommit | undefined = candidatesBySha.get(sha);

      if (!existing) {
        candidatesBySha.set(sha, {
          sha,
          message: summary.message,
          authorName: summary.authorName,
          authorLogin: summary.authorLogin,
          committedAt: summary.date,
          pullRequestNumbers: [...(summary.pullRequestNumbers || [])],
          files: mergeFileChanges([], files),
          inDeployRange: Boolean(options?.inDeployRange),
          repository: input.repositoryLabel,
        });
        return;
      }

      existing.files = mergeFileChanges(existing.files, files);
      existing.inDeployRange = Boolean(
        existing.inDeployRange || options?.inDeployRange,
      );

      if (!existing.message && summary.message) {
        existing.message = summary.message;
      }
      if (
        (!existing.authorName || existing.authorName === "unknown") &&
        summary.authorName
      ) {
        existing.authorName = summary.authorName;
      }
      if (!existing.authorLogin && summary.authorLogin) {
        existing.authorLogin = summary.authorLogin;
      }
      if (!existing.committedAt && summary.date) {
        existing.committedAt = summary.date;
      }

      for (const prNumber of summary.pullRequestNumbers || []) {
        if (
          Number.isSafeInteger(prNumber) &&
          prNumber > 0 &&
          !(existing.pullRequestNumbers || []).includes(prNumber)
        ) {
          existing.pullRequestNumbers = [
            ...(existing.pullRequestNumbers || []),
            prNumber,
          ];
        }
      }
    };

    const deployHead: string | null = normalizeCommitSha(input.deployCommitSha);
    const deployBase: string | null = normalizeCommitSha(
      input.previousDeployCommitSha,
    );

    // Source 1: suspect deploy range commits (compare or single commit).
    if (deployHead && !isPastBudget()) {
      if (deployBase && deployBase !== deployHead) {
        try {
          const range: CodeHostCommitRange = await input.reader.compare({
            base: deployBase,
            head: deployHead,
          });

          for (const commit of range.commits.slice(
            0,
            MAX_COMMIT_PATCHES_FETCHED,
          )) {
            upsertSummary(commit, { inDeployRange: true });
          }
        } catch (error) {
          if (isCredentialRefusal(error)) {
            return {
              suspectCommits: [],
              resolvedRef,
              isCommitPinned: false,
              filesProbed: [],
              degradedReason: "code host credentials refused",
            };
          }

          logger.debug(
            `SuspectCommitAttribution: compare(${deployBase}, ${deployHead}) failed: ${error}`,
          );
        }
      }

      if (candidatesBySha.size === 0 && !isPastBudget()) {
        try {
          if (input.reader.getCommitWithPatches) {
            const single: {
              commit: CodeHostCommitSummary;
              files: Array<CodeHostChangedFile>;
            } = await input.reader.getCommitWithPatches(deployHead);
            upsertSummary(single.commit, {
              inDeployRange: true,
              changedFiles: single.files,
            });
          } else {
            const single: {
              commit: CodeHostCommitSummary;
              files: Array<CodeHostCommitFile>;
            } = await input.reader.getCommit(deployHead);
            upsertSummary(single.commit, {
              inDeployRange: true,
              commitFiles: single.files,
            });
          }
        } catch (error) {
          logger.debug(
            `SuspectCommitAttribution: getCommit(${deployHead}) failed: ${error}`,
          );
        }
      }
    }

    // Source 2: per-file commit history (acts as cross-host blame).
    if (input.reader.listCommitsForFile) {
      let usePinnedRef: boolean = Boolean(requestedSha);

      for (const filePath of uniqueFiles) {
        if (isPastBudget()) {
          degradedReason = "attribution budget reached";
          break;
        }

        const refToQuery: string | undefined = usePinnedRef
          ? requestedSha || undefined
          : fallbackRef;

        try {
          const fileCommits: Array<CodeHostCommitSummary> =
            await input.reader.listCommitsForFile({
              filePath,
              ref: refToQuery,
              limit: MAX_COMMITS_PER_FILE,
            });

          for (const commit of fileCommits.slice(0, MAX_COMMITS_PER_FILE)) {
            upsertSummary(commit, { filePaths: [filePath] });
          }
        } catch (error) {
          if (isCredentialRefusal(error)) {
            return {
              suspectCommits: [],
              resolvedRef,
              isCommitPinned: false,
              filesProbed: uniqueFiles,
              degradedReason: "code host credentials refused",
            };
          }

          // Automatic fallback to fallbackRef when pinned commitSha fails/404s.
          if (usePinnedRef) {
            usePinnedRef = false;
            isCommitPinned = false;
            resolvedRef = fallbackRef;

            if (!isPastBudget()) {
              try {
                const fallbackCommits: Array<CodeHostCommitSummary> =
                  await input.reader.listCommitsForFile({
                    filePath,
                    ref: fallbackRef,
                    limit: MAX_COMMITS_PER_FILE,
                  });

                for (const commit of fallbackCommits.slice(
                  0,
                  MAX_COMMITS_PER_FILE,
                )) {
                  upsertSummary(commit, { filePaths: [filePath] });
                }
              } catch (fallbackError) {
                logger.debug(
                  `SuspectCommitAttribution: fallback listCommitsForFile(${filePath}) failed: ${fallbackError}`,
                );
              }
            }
          } else {
            logger.debug(
              `SuspectCommitAttribution: listCommitsForFile(${filePath}) failed: ${error}`,
            );
          }
        }
      }
    }

    // Fetch unified diff patches for top candidate commits (bounded).
    const patchCandidates: Array<CandidateCommit> = Array.from(
      candidatesBySha.values(),
    ).sort((a: CandidateCommit, b: CandidateCommit): number => {
      if (Boolean(a.inDeployRange) !== Boolean(b.inDeployRange)) {
        return a.inDeployRange ? -1 : 1;
      }

      const aTime: number = parseTimestampMs(a.committedAt) ?? 0;
      const bTime: number = parseTimestampMs(b.committedAt) ?? 0;

      if (bTime !== aTime) {
        return bTime - aTime;
      }

      return a.sha.localeCompare(b.sha);
    });

    let patchesFetched: number = 0;

    for (const candidate of patchCandidates) {
      if (patchesFetched >= MAX_COMMIT_PATCHES_FETCHED || isPastBudget()) {
        break;
      }

      const alreadyHasPatches: boolean = candidate.files.some(
        (file: CommitFileChange): boolean => {
          return Boolean(
            file.patch ||
              (file.touchedLineRanges && file.touchedLineRanges.length > 0),
          );
        },
      );

      if (alreadyHasPatches) {
        continue;
      }

      patchesFetched++;

      try {
        if (input.reader.getCommitWithPatches) {
          const read: {
            commit: CodeHostCommitSummary;
            files: Array<CodeHostChangedFile>;
          } = await input.reader.getCommitWithPatches(candidate.sha);

          upsertSummary(read.commit, {
            inDeployRange: candidate.inDeployRange,
            changedFiles: read.files,
          });
        } else {
          const read: {
            commit: CodeHostCommitSummary;
            files: Array<CodeHostCommitFile>;
          } = await input.reader.getCommit(candidate.sha);

          upsertSummary(read.commit, {
            inDeployRange: candidate.inDeployRange,
            commitFiles: read.files,
          });
        }
      } catch (error) {
        if (isCredentialRefusal(error)) {
          degradedReason = "code host credentials refused";
          break;
        }

        logger.debug(
          `SuspectCommitAttribution: patch fetch for ${candidate.sha} failed: ${error}`,
        );
      }
    }

    // Initial deterministic ranking across all gathered candidates.
    const rankedInitial: Array<RankedSuspectCommit> = rankSuspectCommits({
      targets: resolvedTargets,
      commits: Array.from(candidatesBySha.values()),
      referenceTime: input.referenceTime,
      deployWindowStart: input.deployWindowStart,
      deployWindowEnd: input.deployWindowEnd,
      maxResults: input.maxResults,
    });

    // Enrich top ranked commits with PR details (bounded).
    const enriched: Array<RankedSuspectCommit> = [];

    for (let index: number = 0; index < rankedInitial.length; index++) {
      const item: RankedSuspectCommit = rankedInitial[index]!;

      if (
        index < MAX_COMMIT_PRS_LOOKED_UP &&
        item.pullRequests.length === 0 &&
        !isPastBudget()
      ) {
        try {
          const prs: Array<CodeHostPullRequestSummary> =
            await input.reader.listPullRequestsForCommit(item.sha);

          if (prs.length > 0) {
            const mergedPrNumbers: Array<number> = Array.from(
              new Set<number>([
                ...item.pullRequestNumbers,
                ...prs.map((pr: CodeHostPullRequestSummary): number => {
                  return pr.number;
                }),
              ]),
            )
              .filter((n: number): boolean => {
                return Number.isSafeInteger(n) && n > 0;
              })
              .sort((a: number, b: number): number => {
                return a - b;
              });

            const sanitizedPrs: Array<SanitizedPullRequestSummary> = prs
              .filter((pr: CodeHostPullRequestSummary): boolean => {
                return Number.isSafeInteger(pr.number) && pr.number > 0;
              })
              .slice(0, 3)
              .map(
                (
                  pr: CodeHostPullRequestSummary,
                ): SanitizedPullRequestSummary => {
                  const cleanUrl: string | undefined = sanitizePullRequestUrl(
                    pr.url,
                  );
                  const cleanLogin: string = sanitizeCommitText(
                    pr.authorLogin,
                    MAX_AUTHOR_LENGTH,
                  );

                  return {
                    number: pr.number,
                    title:
                      sanitizeCommitText(pr.title, MAX_PR_TITLE_LENGTH) ||
                      `PR #${pr.number}`,
                    ...(cleanUrl ? { url: cleanUrl } : {}),
                    ...(cleanLogin ? { authorLogin: cleanLogin } : {}),
                  };
                },
              );

            enriched.push({
              ...item,
              pullRequestNumbers: mergedPrNumbers,
              pullRequests: sanitizedPrs,
            });
            continue;
          }
        } catch (error) {
          logger.debug(
            `SuspectCommitAttribution: listPullRequestsForCommit(${item.sha}) failed: ${error}`,
          );
        }
      }

      enriched.push(item);
    }

    return {
      suspectCommits: enriched,
      ...(resolvedRef ? { resolvedRef } : {}),
      isCommitPinned,
      filesProbed: uniqueFiles,
      ...(degradedReason ? { degradedReason } : {}),
    };
  }
}

export { CodeHostText };
