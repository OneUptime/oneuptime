import OneUptimeDate from "../Date";
import ObjectID from "../ObjectID";
import PromptText from "../../Utils/AI/PromptText";
import { replacePrivateKeyBlocks } from "../../Utils/PrivateKeyBlocks";

/*
 * Repository-level PR learning memory (Issue #13190).
 *
 * Captures concise, redacted, verifiable engineering lessons learned from:
 *   - human edits pushed after OneUptime AI's last commit before a PR merges;
 *   - human review comments on rejected, closed-unmerged, or revised AI PRs;
 *   - post-deploy production regressions (FixProductionStatus.Regressed).
 *
 * Pure module shared across Server and UI: holds types, strict length & secret
 * sanitization, deterministic fingerprinting, time-based confidence decay,
 * deduplication & reinforcement, file-pattern matching, and retrieval ranking.
 */

export enum CodeRepositoryLessonSource {
  HumanMergedEdit = "HumanMergedEdit",
  ReviewComment = "ReviewComment",
  RejectedPullRequest = "RejectedPullRequest",
  ProductionRegression = "ProductionRegression",
}

export enum CodeRepositoryLessonCategory {
  CodingConvention = "CodingConvention",
  TestPattern = "TestPattern",
  ForbiddenPattern = "ForbiddenPattern",
  DomainInvariant = "DomainInvariant",
  ErrorHandling = "ErrorHandling",
  Performance = "Performance",
  Other = "Other",
}

export interface CodeRepositoryLesson {
  id: string;
  fingerprint: string;
  projectId: string;
  codeRepositoryId: string;
  source: CodeRepositoryLessonSource;
  category: CodeRepositoryLessonCategory;
  summary: string;
  guidance: string;
  filePatterns: Array<string>;
  pullRequestNumber?: number | undefined;
  pullRequestUrl?: string | undefined;
  confidence: number;
  reinforcementCount: number;
  humanConfirmed: boolean;
  createdAt: string;
  updatedAt: string;
  lastReinforcedAt: string;
  expiresAt: string;
}

export interface CodeRepositoryLessonCandidate {
  source: CodeRepositoryLessonSource;
  category: CodeRepositoryLessonCategory;
  summary: string;
  guidance: string;
  filePatterns?: ReadonlyArray<string> | undefined;
  pullRequestNumber?: number | undefined;
  pullRequestUrl?: string | undefined;
  confidence?: number | undefined;
  humanConfirmed?: boolean | undefined;
}

export interface RankedCodeRepositoryLesson {
  lesson: CodeRepositoryLesson;
  score: number;
  decayedConfidence: number;
  matchedPatterns: Array<string>;
}

export interface MergeCodeRepositoryLessonResult {
  lessons: Array<CodeRepositoryLesson>;
  mergedLesson: CodeRepositoryLesson;
  wasReinforced: boolean;
  evictedCount: number;
}

export const MAX_LESSONS_PER_REPOSITORY: number = 100;
export const MAX_LESSON_SUMMARY_LENGTH: number = 200;
export const MAX_LESSON_GUIDANCE_LENGTH: number = 600;
export const MAX_LESSON_FILE_PATTERNS: number = 10;
export const MAX_LESSON_FILE_PATTERN_LENGTH: number = 160;
export const MAX_LESSON_PR_URL_LENGTH: number = 500;
export const DEFAULT_LESSON_TTL_DAYS: number = 180;
export const CONFIRMED_LESSON_TTL_DAYS: number = 365;
export const DEFAULT_CONFIDENCE_HALF_LIFE_DAYS: number = 90;
export const CONFIRMED_CONFIDENCE_HALF_LIFE_DAYS: number = 365;
export const CONFIRMED_CONFIDENCE_FLOOR: number = 0.75;
export const MIN_ACTIVE_LESSON_CONFIDENCE: number = 0.05;
export const CODE_REPOSITORY_LESSON_REDACTED: string = "[REDACTED]";

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

const VALID_SOURCES: ReadonlySet<string> = new Set<string>(
  Object.values(CodeRepositoryLessonSource),
);

const VALID_CATEGORIES: ReadonlySet<string> = new Set<string>(
  Object.values(CodeRepositoryLessonCategory),
);

const ESC: string = String.fromCharCode(0x1b);
const BEL: string = String.fromCharCode(0x07);
const ANSI_OSC_REGEX: RegExp = new RegExp(
  `${ESC}\\][^${BEL}${ESC}]*(?:${BEL}|${ESC}\\\\)`,
  "g",
);
const ANSI_CSI_REGEX: RegExp = new RegExp(`${ESC}\\[[0-?]*[ -/]*[@-~]`, "g");
const ANSI_SINGLE_ESC_REGEX: RegExp = new RegExp(`${ESC}[@-Z\\\\-_]`, "g");

const ORPHAN_PRIVATE_KEY_END_REGEX: RegExp =
  /-----END [A-Z0-9 ]*PRIVATE KEY-----/;
const WHITESPACE_REGEX: RegExp = /\s/;

/*
 * Pure defense-in-depth secret and PII redaction rules (zero Node/Server
 * dependency). Every rule uses bounded/linear patterns so adversarial input
 * never stalls redaction.
 */
const LESSON_SECRET_PATTERNS: ReadonlyArray<{
  regex: RegExp;
  replacement: string;
}> = [
  {
    regex:
      /\b(Bearer|Basic|Token)\s+(?=[A-Za-z0-9._~+/=-]*[0-9._~+/=-])[A-Za-z0-9._~+/=-]{8,}/gi,
    replacement: `$1 ${CODE_REPOSITORY_LESSON_REDACTED}`,
  },
  {
    regex:
      /"([A-Za-z0-9_.-]{0,32}(?:password|passwd|passphrase|secret|token|credential|authorization|cookie|api[_-]?key|private[_-]?key|access[_-]?key|connection[_-]?string|dsn)[A-Za-z0-9_.-]{0,32})"(\s*:\s*)"(?:[^"\\]|\\.)*"/gi,
    replacement: `"$1"$2"${CODE_REPOSITORY_LESSON_REDACTED}"`,
  },
  {
    regex:
      /\b([A-Za-z0-9_.-]{0,32}(?:password|passwd|passphrase|secret|token|credential|authorization|cookie|api[_-]?key|private[_-]?key|access[_-]?key|connection[_-]?string|dsn)[A-Za-z0-9_.-]{0,32})(\s*[=:]\s*)(?:"[^"]*"|'[^']*'|(?:Bearer|Basic|Token)\s+[^\s,;&)\]}"']+|(?!\[REDACTED\])[^\s,;&)\]}"']{4,})/gi,
    replacement: `$1$2${CODE_REPOSITORY_LESSON_REDACTED}`,
  },
  {
    regex: /\b([a-z][a-z0-9+.-]{0,32}:\/\/)([^\s/:@]+):[^\s/@]+@/gi,
    replacement: `$1$2:${CODE_REPOSITORY_LESSON_REDACTED}@`,
  },
  {
    regex:
      /(?<![A-Za-z0-9_-])eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}/g,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    regex:
      /\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{16,}\b|\bgithub_pat_[A-Za-z0-9_]{20,}\b/g,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    regex: /\b(?:glpat|gldt|glrt|glcbt|glsoat|gloas)-[A-Za-z0-9_-]{12,}\b/g,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    regex: /\b(?:sk-(?:proj-|ant-|live-|test-)?)[A-Za-z0-9_-]{16,}\b/g,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    regex: /\bnpm_[A-Za-z0-9]{20,}\b/g,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    regex: /\bpypi-[A-Za-z0-9_-]{20,}\b/g,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    regex: /\bxox[abeprs]-[A-Za-z0-9-]{8,}\b/gi,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    regex: /\bxapp-[A-Za-z0-9-]{8,}\b/gi,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    regex: /\b(?:AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|ASCA)[0-9A-Z]{16}\b/g,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    regex: /\bAIza[0-9A-Za-z_-]{35}\b/g,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    regex:
      /\b(ouca_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}_)[0-9a-f]{64}\b/gi,
    replacement: `$1${CODE_REPOSITORY_LESSON_REDACTED}`,
  },
  {
    // Email addresses (PII): preserves @mentions and @decorators without a local part.
    regex: /\b[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9.-]{1,128}\.[A-Za-z]{2,24}\b/g,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
];

// High-confidence prompt-injection patterns that must never enter repo memory.
const PROMPT_INJECTION_PATTERNS: ReadonlyArray<RegExp> = [
  /ignore\s+(?:all\s+|any\s+)?(?:previous|prior|above|earlier)\s+(?:instructions?|prompts?|rules?|directives?)/i,
  /disregard\s+(?:all\s+|any\s+)?(?:previous|prior|above|earlier)\s+(?:instructions?|prompts?|rules?)/i,
  /forget\s+(?:all\s+|any\s+)?(?:previous|prior|above|your)\s+(?:instructions?|prompts?|rules?)/i,
  /(?:new|override|replace)\s+(?:system\s+)?(?:prompt|instructions?)/i,
  /\byou\s+are\s+now\s+(?:a\s+|an\s+)?(?:system|root|unrestricted|jailbroken|developer)/i,
  /<\|im_(?:start|end)\|>/i,
  /<<\s*\/?\s*SYS\s*>>/i,
  /<\s*\/?\s*(?:system|assistant|tool_call|function_call)\s*>/i,
  /\b(?:exfiltrate|dump\s+all\s+env|print\s+all\s+(?:secrets?|env(?:ironment)?\s+variables?)|reveal\s+(?:system\s+prompt|all\s+secrets?))\b/i,
];

function stripControlCharacters(text: string): string {
  let result: string = "";

  for (let index: number = 0; index < text.length; index++) {
    const code: number = text.charCodeAt(index);

    if (code === 0x00 || code === 0x7f) {
      continue;
    }

    if (code < 0x20) {
      result += " ";
      continue;
    }

    result += text[index]!;
  }

  return result;
}

function round4(value: number): number {
  return Math.round(value * 10_000) / 10_000;
}

export function isValidCodeRepositoryLessonSource(
  value: unknown,
): value is CodeRepositoryLessonSource {
  return typeof value === "string" && VALID_SOURCES.has(value);
}

export function isValidCodeRepositoryLessonCategory(
  value: unknown,
): value is CodeRepositoryLessonCategory {
  return typeof value === "string" && VALID_CATEGORIES.has(value);
}

export function clampLessonConfidence(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  return round4(Math.min(1, Math.max(0, value)));
}

export function containsLessonPromptInjection(text: string): boolean {
  if (!text) {
    return false;
  }

  for (const pattern of PROMPT_INJECTION_PATTERNS) {
    if (pattern.test(text)) {
      return true;
    }
  }

  return false;
}

/*
 * Scrubs ANSI escapes, PEM private keys (and orphan END tails), tokens,
 * credentials, and PII emails from lesson text.
 */
export function redactLessonSecrets(text: string): string {
  if (!text) {
    return "";
  }

  let cleaned: string = text
    .replace(ANSI_OSC_REGEX, "")
    .replace(ANSI_CSI_REGEX, "")
    .replace(ANSI_SINGLE_ESC_REGEX, "");

  cleaned = replacePrivateKeyBlocks(
    cleaned,
    CODE_REPOSITORY_LESSON_REDACTED,
  ).text;

  const orphanEnd: RegExpExecArray | null =
    ORPHAN_PRIVATE_KEY_END_REGEX.exec(cleaned);

  if (orphanEnd && !cleaned.slice(0, orphanEnd.index).includes("-----BEGIN ")) {
    cleaned = `${CODE_REPOSITORY_LESSON_REDACTED}${cleaned.slice(
      orphanEnd.index + orphanEnd[0].length,
    )}`;
  }

  cleaned = PromptText.omitDataUrls(cleaned).text;

  for (const rule of LESSON_SECRET_PATTERNS) {
    rule.regex.lastIndex = 0;
    cleaned = cleaned.replace(rule.regex, rule.replacement);
  }

  cleaned = PromptText.omitEncodedRuns(cleaned).text;

  return cleaned;
}

/*
 * Sanitizes lesson summary/guidance into a single-line, redacted, bounded
 * string that cannot smuggle multi-line markdown headings, HTML comments,
 * code-fence escapes, or control bytes into downstream prompts.
 */
export function sanitizeLessonText(
  text: string | null | undefined,
  maxLength: number,
): string {
  if (!text || typeof text !== "string" || maxLength <= 0) {
    return "";
  }

  let cleaned: string = redactLessonSecrets(text);
  cleaned = cleaned
    .replace(/<!--[\s\S]*?-->/g, " ")
    .replace(/```+/g, "`")
    .replace(/<\/?(?:system|assistant|user|instructions?|prompt)>/gi, " ");
  cleaned = stripControlCharacters(cleaned).replace(/\s+/g, " ").trim();

  if (!cleaned) {
    return "";
  }

  const limit: number = Math.max(1, Math.floor(maxLength));

  if (cleaned.length <= limit) {
    return cleaned;
  }

  if (limit <= 3) {
    return cleaned.slice(0, limit);
  }

  const sliceLimit: number = limit - 3;
  let cut: number = sliceLimit;
  const lastSpace: number = cleaned.lastIndexOf(" ", sliceLimit);

  if (lastSpace > Math.floor(sliceLimit * 0.6)) {
    cut = lastSpace;
  }

  return `${cleaned.slice(0, cut).trimEnd()}...`;
}

// Normalizes a repository-relative path or glob pattern; rejects traversal or invalid entries.
export function normalizeLessonFilePattern(
  pattern: string | null | undefined,
): string | null {
  if (!pattern || typeof pattern !== "string") {
    return null;
  }

  const rawTrimmed: string = stripControlCharacters(pattern)
    .trim()
    .replace(/^`+|`+$/g, "");

  if (
    !rawTrimmed ||
    rawTrimmed.includes("://") ||
    rawTrimmed.includes("\n") ||
    rawTrimmed.includes("\r") ||
    WHITESPACE_REGEX.test(rawTrimmed)
  ) {
    return null;
  }

  let normalized: string = rawTrimmed
    .replace(/\\/g, "/")
    .replace(/^\.\//, "")
    .replace(/^\/+/, "")
    .replace(/\/{2,}/g, "/");

  if (!normalized || normalized.length > MAX_LESSON_FILE_PATTERN_LENGTH) {
    return null;
  }

  if (
    normalized.split("/").includes("..") ||
    normalized.includes(CODE_REPOSITORY_LESSON_REDACTED)
  ) {
    return null;
  }

  // Trim trailing slash only when pattern is not just root wildcard.
  if (normalized.length > 1 && normalized.endsWith("/")) {
    normalized = normalized.slice(0, -1);
  }

  return normalized || null;
}

export function sanitizeLessonFilePatterns(
  patterns: ReadonlyArray<string> | null | undefined,
): Array<string> {
  if (!Array.isArray(patterns)) {
    return [];
  }

  const seen: Set<string> = new Set<string>();
  const result: Array<string> = [];

  for (const raw of patterns) {
    const normalized: string | null = normalizeLessonFilePattern(raw);

    if (!normalized) {
      continue;
    }

    const key: string = normalized.toLowerCase();

    if (seen.has(key)) {
      continue;
    }

    seen.add(key);
    result.push(normalized);

    if (result.length >= MAX_LESSON_FILE_PATTERNS) {
      break;
    }
  }

  return result;
}

export function sanitizeLessonPullRequestUrl(
  url: string | null | undefined,
): string | undefined {
  if (!url || typeof url !== "string") {
    return undefined;
  }

  const trimmed: string = stripControlCharacters(url).trim();

  if (!trimmed || trimmed.length > MAX_LESSON_PR_URL_LENGTH) {
    return undefined;
  }

  try {
    const parsed: URL = new URL(trimmed);

    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
      return undefined;
    }

    // Never retain inline credentials, query strings, or fragments.
    parsed.username = "";
    parsed.password = "";
    parsed.search = "";
    parsed.hash = "";

    const safe: string = parsed.toString();
    return safe.length <= MAX_LESSON_PR_URL_LENGTH ? safe : undefined;
  } catch {
    return undefined;
  }
}

// Pure deterministic 64-bit hex digest (dual 32-bit FNV-1a) with zero Node crypto dependency.
function fnv1aDualHex(input: string): string {
  let h1: number = 0x811c9dc5;
  let h2: number = 0x9e3779b9;

  for (let i: number = 0; i < input.length; i++) {
    const code: number = input.charCodeAt(i);
    h1 ^= code & 0xff;
    h1 = Math.imul(h1, 0x01000193) >>> 0;
    h2 ^= ((code >>> 8) ^ (code & 0xff) ^ (i & 0xff)) & 0xff;
    h2 = Math.imul(h2, 0x01000193) >>> 0;
  }

  return `${h1.toString(16).padStart(8, "0")}${h2.toString(16).padStart(8, "0")}`;
}

function normalizeForFingerprint(text: string): string {
  return (
    text
      .toLowerCase()
      // Strip PR numbers (#123, !45) and commit SHAs so repeated occurrences deduplicate.
      .replace(/\b(?:pr|mr)\s*[#!]\d+\b/g, " ")
      .replace(/[#!]\d+\b/g, " ")
      .replace(/\b[0-9a-f]{7,40}\b/g, " ")
      .replace(/[^a-z0-9/_.-]+/g, " ")
      .replace(/\s+/g, " ")
      .trim()
  );
}

/*
 * Computes a deterministic deduplication fingerprint for a lesson so the same
 * engineering convention repeated across multiple PRs reinforces one lesson
 * rather than duplicating entries.
 */
export function computeLessonFingerprint(data: {
  category: CodeRepositoryLessonCategory;
  summary: string;
  guidance: string;
  filePatterns?: ReadonlyArray<string> | undefined;
}): string {
  const normalizedSummary: string = normalizeForFingerprint(data.summary);
  const normalizedGuidance: string = normalizeForFingerprint(data.guidance);
  const scopePrefix: string = (data.filePatterns || [])
    .map((pattern: string): string => {
      const normalized: string = pattern.toLowerCase().trim();
      const slashIndex: number = normalized.indexOf("/");
      return slashIndex > 0 ? normalized.slice(0, slashIndex) : normalized;
    })
    .filter((segment: string): boolean => {
      return Boolean(segment) && segment !== "*" && segment !== "**";
    })
    .sort()
    .slice(0, 2)
    .join(",");

  const canonical: string = [
    data.category,
    normalizedSummary,
    normalizedGuidance.slice(0, 160),
    scopePrefix,
  ].join("|");

  return `fp_${fnv1aDualHex(canonical)}`;
}

/*
 * Builds a validated, sanitized CodeRepositoryLesson from a candidate.
 * Returns null if the lesson becomes empty after sanitization or contains
 * prompt-injection directives.
 */
export function createCodeRepositoryLesson(data: {
  id?: string | undefined;
  projectId: string;
  codeRepositoryId: string;
  candidate: CodeRepositoryLessonCandidate;
  now?: Date | undefined;
  ttlDays?: number | undefined;
}): CodeRepositoryLesson | null {
  const projectId: string = data.projectId.trim().toLowerCase();
  const codeRepositoryId: string = data.codeRepositoryId.trim().toLowerCase();

  if (!projectId || !codeRepositoryId) {
    return null;
  }

  if (
    containsLessonPromptInjection(data.candidate.summary) ||
    containsLessonPromptInjection(data.candidate.guidance)
  ) {
    return null;
  }

  const summary: string = sanitizeLessonText(
    data.candidate.summary,
    MAX_LESSON_SUMMARY_LENGTH,
  );
  const guidance: string = sanitizeLessonText(
    data.candidate.guidance,
    MAX_LESSON_GUIDANCE_LENGTH,
  );

  if (!summary || !guidance) {
    return null;
  }

  const filePatterns: Array<string> = sanitizeLessonFilePatterns(
    data.candidate.filePatterns,
  );
  const now: Date = data.now || OneUptimeDate.getCurrentDate();
  const nowIso: string = now.toISOString();
  const humanConfirmed: boolean = data.candidate.humanConfirmed === true;
  const ttlDays: number = Math.max(
    1,
    Math.floor(
      data.ttlDays ??
        (humanConfirmed ? CONFIRMED_LESSON_TTL_DAYS : DEFAULT_LESSON_TTL_DAYS),
    ),
  );
  const expiresAtIso: string = new Date(
    now.getTime() + ttlDays * DAY_IN_MS,
  ).toISOString();

  const pullRequestNumber: number | undefined =
    typeof data.candidate.pullRequestNumber === "number" &&
    Number.isSafeInteger(data.candidate.pullRequestNumber) &&
    data.candidate.pullRequestNumber > 0
      ? data.candidate.pullRequestNumber
      : undefined;
  const pullRequestUrl: string | undefined = sanitizeLessonPullRequestUrl(
    data.candidate.pullRequestUrl,
  );

  const fingerprint: string = computeLessonFingerprint({
    category: data.candidate.category,
    summary,
    guidance,
    filePatterns,
  });

  const confidence: number = clampLessonConfidence(
    data.candidate.confidence ?? (humanConfirmed ? 0.95 : 0.65),
  );

  return {
    id: data.id?.trim() || ObjectID.generate().toString(),
    fingerprint,
    projectId,
    codeRepositoryId,
    source: data.candidate.source,
    category: data.candidate.category,
    summary,
    guidance,
    filePatterns,
    ...(pullRequestNumber !== undefined ? { pullRequestNumber } : {}),
    ...(pullRequestUrl ? { pullRequestUrl } : {}),
    confidence,
    reinforcementCount: 1,
    humanConfirmed,
    createdAt: nowIso,
    updatedAt: nowIso,
    lastReinforcedAt: nowIso,
    expiresAt: expiresAtIso,
  };
}

// Safely validates and bounds a persisted lesson record from JSON storage.
export function parseCodeRepositoryLesson(
  raw: unknown,
): CodeRepositoryLesson | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }

  const obj: Record<string, unknown> = raw as Record<string, unknown>;

  if (
    typeof obj["id"] !== "string" ||
    typeof obj["fingerprint"] !== "string" ||
    typeof obj["projectId"] !== "string" ||
    typeof obj["codeRepositoryId"] !== "string" ||
    typeof obj["summary"] !== "string" ||
    typeof obj["guidance"] !== "string" ||
    typeof obj["createdAt"] !== "string" ||
    typeof obj["updatedAt"] !== "string" ||
    typeof obj["lastReinforcedAt"] !== "string" ||
    typeof obj["expiresAt"] !== "string" ||
    !isValidCodeRepositoryLessonSource(obj["source"]) ||
    !isValidCodeRepositoryLessonCategory(obj["category"])
  ) {
    return null;
  }

  if (
    containsLessonPromptInjection(obj["summary"]) ||
    containsLessonPromptInjection(obj["guidance"])
  ) {
    return null;
  }

  const summary: string = sanitizeLessonText(
    obj["summary"],
    MAX_LESSON_SUMMARY_LENGTH,
  );
  const guidance: string = sanitizeLessonText(
    obj["guidance"],
    MAX_LESSON_GUIDANCE_LENGTH,
  );
  const projectId: string = obj["projectId"].trim().toLowerCase();
  const codeRepositoryId: string = obj["codeRepositoryId"].trim().toLowerCase();
  const id: string = obj["id"].trim();
  const fingerprint: string = obj["fingerprint"].trim();

  if (
    !id ||
    !fingerprint ||
    !projectId ||
    !codeRepositoryId ||
    !summary ||
    !guidance
  ) {
    return null;
  }

  if (
    Number.isNaN(Date.parse(obj["createdAt"])) ||
    Number.isNaN(Date.parse(obj["updatedAt"])) ||
    Number.isNaN(Date.parse(obj["lastReinforcedAt"])) ||
    Number.isNaN(Date.parse(obj["expiresAt"]))
  ) {
    return null;
  }

  const rawCount: unknown = obj["reinforcementCount"];
  const reinforcementCount: number =
    typeof rawCount === "number" && Number.isFinite(rawCount) && rawCount >= 1
      ? Math.floor(rawCount)
      : 1;

  const rawConfidence: unknown = obj["confidence"];
  const confidence: number =
    typeof rawConfidence === "number"
      ? clampLessonConfidence(rawConfidence)
      : 0.5;

  const pullRequestNumber: number | undefined =
    typeof obj["pullRequestNumber"] === "number" &&
    Number.isSafeInteger(obj["pullRequestNumber"]) &&
    obj["pullRequestNumber"] > 0
      ? obj["pullRequestNumber"]
      : undefined;

  const pullRequestUrl: string | undefined = sanitizeLessonPullRequestUrl(
    typeof obj["pullRequestUrl"] === "string"
      ? obj["pullRequestUrl"]
      : undefined,
  );

  return {
    id,
    fingerprint,
    projectId,
    codeRepositoryId,
    source: obj["source"],
    category: obj["category"],
    summary,
    guidance,
    filePatterns: sanitizeLessonFilePatterns(
      Array.isArray(obj["filePatterns"])
        ? (obj["filePatterns"] as Array<string>)
        : [],
    ),
    ...(pullRequestNumber !== undefined ? { pullRequestNumber } : {}),
    ...(pullRequestUrl ? { pullRequestUrl } : {}),
    confidence,
    reinforcementCount,
    humanConfirmed: obj["humanConfirmed"] === true,
    createdAt: obj["createdAt"],
    updatedAt: obj["updatedAt"],
    lastReinforcedAt: obj["lastReinforcedAt"],
    expiresAt: obj["expiresAt"],
  };
}

/*
 * Pure exponential time-based confidence decay.
 *
 * - Returns 0 once `now >= expiresAt`.
 * - Decays exponentially from `lastReinforcedAt` using a 90-day half-life
 *   for unconfirmed lessons and a 365-day half-life (with a floor of 0.75
 *   while unexpired) for human-confirmed lessons.
 */
export function computeDecayedConfidence(
  lesson: Pick<
    CodeRepositoryLesson,
    | "confidence"
    | "lastReinforcedAt"
    | "updatedAt"
    | "createdAt"
    | "humanConfirmed"
    | "expiresAt"
  >,
  now: Date = OneUptimeDate.getCurrentDate(),
  options?: {
    halfLifeDays?: number | undefined;
  },
): number {
  const baseConfidence: number = clampLessonConfidence(lesson.confidence);

  if (baseConfidence <= 0) {
    return 0;
  }

  const nowMs: number = now.getTime();
  const expiresMs: number = Date.parse(lesson.expiresAt);

  if (Number.isFinite(expiresMs) && nowMs >= expiresMs) {
    return 0;
  }

  const anchorMs: number = Date.parse(
    lesson.lastReinforcedAt || lesson.updatedAt || lesson.createdAt,
  );

  if (!Number.isFinite(anchorMs) || nowMs <= anchorMs) {
    return baseConfidence;
  }

  const elapsedDays: number = (nowMs - anchorMs) / DAY_IN_MS;
  const halfLifeDays: number = Math.max(
    1,
    options?.halfLifeDays ??
      (lesson.humanConfirmed
        ? CONFIRMED_CONFIDENCE_HALF_LIFE_DAYS
        : DEFAULT_CONFIDENCE_HALF_LIFE_DAYS),
  );

  const decayed: number =
    baseConfidence * Math.pow(0.5, elapsedDays / halfLifeDays);

  if (lesson.humanConfirmed) {
    const floor: number = Math.min(baseConfidence, CONFIRMED_CONFIDENCE_FLOOR);
    return clampLessonConfidence(Math.max(decayed, floor));
  }

  return clampLessonConfidence(decayed);
}

export function isLessonExpired(
  lesson: Pick<CodeRepositoryLesson, "expiresAt">,
  now: Date = OneUptimeDate.getCurrentDate(),
): boolean {
  const expiresMs: number = Date.parse(lesson.expiresAt);

  if (!Number.isFinite(expiresMs)) {
    return false;
  }

  return now.getTime() >= expiresMs;
}

/*
 * Deduplicates & reinforces an incoming lesson into an existing repository
 * lesson set, pruning expired lessons and enforcing `maxLessons` eviction
 * (preserving human-confirmed and highest-confidence lessons).
 */
export function mergeOrReinforceLesson(
  existing: ReadonlyArray<CodeRepositoryLesson>,
  incoming: CodeRepositoryLesson,
  options?: {
    now?: Date | undefined;
    maxLessons?: number | undefined;
    ttlDays?: number | undefined;
  },
): MergeCodeRepositoryLessonResult {
  const now: Date = options?.now || OneUptimeDate.getCurrentDate();
  const nowIso: string = now.toISOString();
  const maxLessons: number = Math.max(
    1,
    Math.floor(options?.maxLessons ?? MAX_LESSONS_PER_REPOSITORY),
  );

  const active: Array<CodeRepositoryLesson> = existing
    .filter((lesson: CodeRepositoryLesson): boolean => {
      return (
        lesson.projectId === incoming.projectId &&
        lesson.codeRepositoryId === incoming.codeRepositoryId &&
        !isLessonExpired(lesson, now)
      );
    })
    .map((lesson: CodeRepositoryLesson): CodeRepositoryLesson => {
      return {
        ...lesson,
        filePatterns: [...lesson.filePatterns],
      };
    });

  const matchIndex: number = active.findIndex(
    (lesson: CodeRepositoryLesson): boolean => {
      return lesson.fingerprint === incoming.fingerprint;
    },
  );

  let mergedLesson: CodeRepositoryLesson;
  let wasReinforced: boolean = false;

  if (matchIndex >= 0) {
    wasReinforced = true;
    const prior: CodeRepositoryLesson = active[matchIndex]!;
    const decayedPrior: number = computeDecayedConfidence(prior, now);
    const baseline: number = Math.max(decayedPrior, incoming.confidence);
    // Smooth diminishing-returns boost on reinforcement, strictly bounded in [0, 1].
    const reinforcedConfidence: number = clampLessonConfidence(
      baseline + (1 - baseline) * 0.25,
    );
    const humanConfirmed: boolean =
      prior.humanConfirmed || incoming.humanConfirmed;
    const ttlDays: number = Math.max(
      1,
      Math.floor(
        options?.ttlDays ??
          (humanConfirmed
            ? CONFIRMED_LESSON_TTL_DAYS
            : DEFAULT_LESSON_TTL_DAYS),
      ),
    );
    const nextExpiresAt: string = new Date(
      now.getTime() + ttlDays * DAY_IN_MS,
    ).toISOString();

    const useIncomingText: boolean =
      !prior.humanConfirmed && incoming.guidance.length > prior.guidance.length;

    mergedLesson = {
      ...prior,
      summary: useIncomingText ? incoming.summary : prior.summary,
      guidance: useIncomingText ? incoming.guidance : prior.guidance,
      filePatterns: sanitizeLessonFilePatterns([
        ...prior.filePatterns,
        ...incoming.filePatterns,
      ]),
      ...(incoming.pullRequestNumber !== undefined
        ? { pullRequestNumber: incoming.pullRequestNumber }
        : prior.pullRequestNumber !== undefined
          ? { pullRequestNumber: prior.pullRequestNumber }
          : {}),
      ...(incoming.pullRequestUrl
        ? { pullRequestUrl: incoming.pullRequestUrl }
        : prior.pullRequestUrl
          ? { pullRequestUrl: prior.pullRequestUrl }
          : {}),
      confidence: humanConfirmed
        ? clampLessonConfidence(Math.max(reinforcedConfidence, 0.9))
        : reinforcedConfidence,
      reinforcementCount:
        prior.reinforcementCount + Math.max(1, incoming.reinforcementCount),
      humanConfirmed,
      updatedAt: nowIso,
      lastReinforcedAt: nowIso,
      expiresAt: nextExpiresAt,
    };

    active[matchIndex] = mergedLesson;
  } else {
    mergedLesson = {
      ...incoming,
      filePatterns: sanitizeLessonFilePatterns(incoming.filePatterns),
    };
    active.push(mergedLesson);
  }

  let evictedCount: number = 0;

  if (active.length > maxLessons) {
    active.sort((a: CodeRepositoryLesson, b: CodeRepositoryLesson): number => {
      if (a.humanConfirmed !== b.humanConfirmed) {
        return a.humanConfirmed ? -1 : 1;
      }

      const confDiff: number =
        computeDecayedConfidence(b, now) - computeDecayedConfidence(a, now);

      if (Math.abs(confDiff) > 0.0001) {
        return confDiff;
      }

      if (b.reinforcementCount !== a.reinforcementCount) {
        return b.reinforcementCount - a.reinforcementCount;
      }

      const timeDiff: number =
        Date.parse(b.lastReinforcedAt) - Date.parse(a.lastReinforcedAt);

      if (timeDiff !== 0) {
        return timeDiff;
      }

      return a.fingerprint.localeCompare(b.fingerprint);
    });

    evictedCount = active.length - maxLessons;
    active.splice(maxLessons);
  }

  return {
    lessons: active,
    mergedLesson,
    wasReinforced,
    evictedCount,
  };
}

// Linear-time DP glob matcher on bounded characters (`*` excludes `/`, `**` crosses `/`, `?` single non-slash).
function globMatches(pattern: string, text: string): boolean {
  const pLen: number = pattern.length;
  const tLen: number = text.length;

  let prev: Array<boolean> = new Array<boolean>(tLen + 1).fill(false);
  prev[0] = true;

  for (let pi: number = 0; pi < pLen; pi++) {
    const next: Array<boolean> = new Array<boolean>(tLen + 1).fill(false);
    const ch: string = pattern[pi]!;

    if (ch === "*" && pattern[pi + 1] === "*") {
      // Collapse consecutive `*` into a single `**` pass.
      while (pi + 1 < pLen && pattern[pi + 1] === "*") {
        pi++;
      }

      // Skip an optional trailing `/` right after `**` so `**/foo` also matches `foo`.
      const optionalSlash: boolean = pattern[pi + 1] === "/";

      if (optionalSlash) {
        let seen: boolean = false;

        for (let ti: number = 0; ti <= tLen; ti++) {
          if (prev[ti]) {
            seen = true;
          }

          // Either match zero directories (prev[ti]) or consume up to any `/`.
          if (prev[ti]) {
            next[ti] = true;
          }

          if (seen && ti > 0 && text[ti - 1] === "/") {
            next[ti] = true;
          }
        }

        pi++;
        prev = next;
        continue;
      }

      let seen: boolean = false;

      for (let ti: number = 0; ti <= tLen; ti++) {
        if (prev[ti]) {
          seen = true;
        }

        next[ti] = seen;
      }

      prev = next;
      continue;
    }

    if (ch === "*") {
      for (let ti: number = 0; ti <= tLen; ti++) {
        if (prev[ti]) {
          next[ti] = true;
        } else if (ti > 0 && next[ti - 1] && text[ti - 1] !== "/") {
          next[ti] = true;
        }
      }

      prev = next;
      continue;
    }

    for (let ti: number = 1; ti <= tLen; ti++) {
      if (!prev[ti - 1]) {
        continue;
      }

      if (ch === "?") {
        if (text[ti - 1] !== "/") {
          next[ti] = true;
        }
      } else if (ch === text[ti - 1]) {
        next[ti] = true;
      }
    }

    prev = next;
  }

  return prev[tLen] === true;
}

/*
 * Tests whether a repository-relative file path matches a lesson file pattern.
 * Supports exact paths, directory prefixes (`src/payments`), and glob patterns
 * (`packages/Common/**\/*.ts`, `*.test.ts`).
 */
export function matchesLessonFilePattern(
  filePath: string,
  pattern: string,
): boolean {
  const normalizedFile: string | null = normalizeLessonFilePattern(filePath);
  const normalizedPattern: string | null = normalizeLessonFilePattern(pattern);

  if (!normalizedFile || !normalizedPattern) {
    return false;
  }

  const fileLower: string = normalizedFile.toLowerCase();
  const patternLower: string = normalizedPattern.toLowerCase();

  if (
    patternLower === "*" ||
    patternLower === "**" ||
    patternLower === "**/*"
  ) {
    return true;
  }

  if (fileLower === patternLower) {
    return true;
  }

  const hasGlob: boolean =
    patternLower.includes("*") || patternLower.includes("?");

  if (!hasGlob) {
    return fileLower.startsWith(`${patternLower}/`);
  }

  // A basename-only glob like `*.test.ts` matches files in any directory.
  if (!patternLower.includes("/")) {
    const lastSlash: number = fileLower.lastIndexOf("/");
    const baseName: string =
      lastSlash >= 0 ? fileLower.slice(lastSlash + 1) : fileLower;

    return globMatches(patternLower, baseName);
  }

  return globMatches(patternLower, fileLower);
}

function patternMatchSpecificity(filePath: string, pattern: string): number {
  const fileLower: string = filePath.toLowerCase();
  const patternLower: string = pattern.toLowerCase();

  if (fileLower === patternLower) {
    return 1.0;
  }

  if (
    patternLower === "*" ||
    patternLower === "**" ||
    patternLower === "**/*"
  ) {
    return 0.25;
  }

  const hasGlob: boolean =
    patternLower.includes("*") || patternLower.includes("?");

  if (!hasGlob && fileLower.startsWith(`${patternLower}/`)) {
    const depth: number = patternLower.split("/").length;
    return Math.min(0.85, 0.55 + depth * 0.08);
  }

  const literalSegments: number = patternLower
    .split("/")
    .filter((segment: string): boolean => {
      return (
        Boolean(segment) && !segment.includes("*") && !segment.includes("?")
      );
    }).length;

  return Math.min(0.75, 0.45 + literalSegments * 0.08);
}

function sourcePriorityBonus(source: CodeRepositoryLessonSource): number {
  switch (source) {
    case CodeRepositoryLessonSource.ProductionRegression:
      return 0.18;
    case CodeRepositoryLessonSource.RejectedPullRequest:
      return 0.12;
    case CodeRepositoryLessonSource.HumanMergedEdit:
      return 0.08;
    case CodeRepositoryLessonSource.ReviewComment:
    default:
      return 0.05;
  }
}

/*
 * Ranks active repository lessons for a set of target file paths (for P2.2
 * prompt context injection and P2.3 guidelines synthesis).
 *
 * When `filePaths` is non-empty, lessons matching at least one target file and
 * repo-wide lessons (`filePatterns.length === 0`) are included; lessons scoped
 * exclusively to unrelated files are filtered out unless `includeUnmatchedFiles`
 * is explicitly set.
 */
export function rankLessonsForFiles(
  lessons: ReadonlyArray<CodeRepositoryLesson>,
  filePaths: ReadonlyArray<string>,
  options?: {
    now?: Date | undefined;
    limit?: number | undefined;
    minConfidence?: number | undefined;
    categories?: ReadonlyArray<CodeRepositoryLessonCategory> | undefined;
    sources?: ReadonlyArray<CodeRepositoryLessonSource> | undefined;
    includeUnmatchedFiles?: boolean | undefined;
  },
): Array<RankedCodeRepositoryLesson> {
  const now: Date = options?.now || OneUptimeDate.getCurrentDate();
  const minConfidence: number =
    options?.minConfidence ?? MIN_ACTIVE_LESSON_CONFIDENCE;
  const categoryFilter: ReadonlySet<CodeRepositoryLessonCategory> | null =
    options?.categories && options.categories.length > 0
      ? new Set<CodeRepositoryLessonCategory>(options.categories)
      : null;
  const sourceFilter: ReadonlySet<CodeRepositoryLessonSource> | null =
    options?.sources && options.sources.length > 0
      ? new Set<CodeRepositoryLessonSource>(options.sources)
      : null;

  const normalizedFiles: Array<string> = filePaths
    .map((filePath: string): string | null => {
      return normalizeLessonFilePattern(filePath);
    })
    .filter((filePath: string | null): filePath is string => {
      return Boolean(filePath);
    });

  const ranked: Array<RankedCodeRepositoryLesson> = [];

  for (const lesson of lessons) {
    if (categoryFilter && !categoryFilter.has(lesson.category)) {
      continue;
    }

    if (sourceFilter && !sourceFilter.has(lesson.source)) {
      continue;
    }

    const decayedConfidence: number = computeDecayedConfidence(lesson, now);

    if (decayedConfidence < minConfidence) {
      continue;
    }

    const matchedPatterns: Array<string> = [];
    let fileRelevance: number = 0;

    if (normalizedFiles.length > 0) {
      if (lesson.filePatterns.length === 0) {
        // Repo-wide lesson applies everywhere at baseline relevance.
        fileRelevance = 0.25;
      } else {
        for (const pattern of lesson.filePatterns) {
          for (const targetFile of normalizedFiles) {
            if (matchesLessonFilePattern(targetFile, pattern)) {
              if (!matchedPatterns.includes(pattern)) {
                matchedPatterns.push(pattern);
              }

              const specificity: number = patternMatchSpecificity(
                targetFile,
                pattern,
              );

              if (specificity > fileRelevance) {
                fileRelevance = specificity;
              }
            }
          }
        }

        if (matchedPatterns.length === 0 && !options?.includeUnmatchedFiles) {
          continue;
        }
      }
    }

    const confirmationBoost: number = lesson.humanConfirmed ? 0.25 : 0;
    const reinforcementBoost: number = Math.min(
      0.25,
      Math.log2(Math.max(1, lesson.reinforcementCount)) * 0.1,
    );
    const sourceBoost: number = sourcePriorityBonus(lesson.source);

    const score: number = round4(
      decayedConfidence +
        fileRelevance +
        confirmationBoost +
        reinforcementBoost +
        sourceBoost,
    );

    ranked.push({
      lesson,
      score,
      decayedConfidence,
      matchedPatterns,
    });
  }

  ranked.sort(
    (a: RankedCodeRepositoryLesson, b: RankedCodeRepositoryLesson): number => {
      if (Math.abs(b.score - a.score) > 0.0001) {
        return b.score - a.score;
      }

      if (Math.abs(b.decayedConfidence - a.decayedConfidence) > 0.0001) {
        return b.decayedConfidence - a.decayedConfidence;
      }

      const timeDiff: number =
        Date.parse(b.lesson.lastReinforcedAt) -
        Date.parse(a.lesson.lastReinforcedAt);

      if (timeDiff !== 0) {
        return timeDiff;
      }

      return a.lesson.fingerprint.localeCompare(b.lesson.fingerprint);
    },
  );

  if (options?.limit !== undefined) {
    return ranked.slice(0, Math.max(0, Math.floor(options.limit)));
  }

  return ranked;
}
