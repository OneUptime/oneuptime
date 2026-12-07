import {
  CODE_REPOSITORY_LESSON_REDACTED,
  CodeRepositoryLesson,
  CodeRepositoryLessonCategory,
  CodeRepositoryLessonSource,
  computeLessonFingerprint,
  containsLessonPromptInjection,
  redactLessonSecrets,
  sanitizeLessonFilePatterns,
} from "../../Types/AI/CodeRepositoryLesson";
import { findInstructionLikePhrase } from "./InstructionLikeText";

/*
 * Pure, deterministic AGENTS.md section merge utility (Issue #13192 / P2.3).
 *
 * Updates ONLY the clearly delimited OneUptime managed section inside
 * `AGENTS.md` so 100% of human-written guidelines above, below, and around
 * the markers are preserved byte-for-byte verbatim (including CRLF vs LF line
 * endings, fenced code blocks, tables, comments, and trailing whitespace).
 *
 * Design guarantees:
 *   - Pure & deterministic: zero Node/DB/network dependencies; identical
 *     inputs always produce byte-for-byte identical output (`changed: false`).
 *   - Backward-compatible marker detection: supports canonical paired markers
 *     (`<!-- oneuptime:learned-guidelines:start -->` ...
 *      `<!-- oneuptime:learned-guidelines:end -->`) as well as the legacy
 *     single comment (`<!-- oneuptime:learned-guidelines -->`), while ignoring
 *     marker strings that appear inside fenced Markdown code blocks.
 *   - Defense-in-depth hygiene: redacts secrets/credentials/PII, rejects
 *     prompt-injection directives and marker-escape attempts, strips control
 *     and Unicode bidi characters, deduplicates case-insensitively and by
 *     (category, fingerprint), groups cleanly by category, and enforces strict
 *     bullet count and length caps.
 */

export const AGENTS_MD_START_MARKER: string =
  "<!-- oneuptime:learned-guidelines:start -->";
export const AGENTS_MD_END_MARKER: string =
  "<!-- oneuptime:learned-guidelines:end -->";
export const AGENTS_MD_LEGACY_MARKER: string =
  "<!-- oneuptime:learned-guidelines -->";

export const AGENTS_MD_SECTION_HEADING: string =
  "## Learned Guidelines (Managed by OneUptime)";

export const AGENTS_MD_SECTION_NOTICE: string =
  "_Automatically maintained by OneUptime from verified engineering lessons and recurring postmortems. Human-written content outside these markers is preserved verbatim._";

export const DEFAULT_MAX_TOTAL_BULLETS: number = 30;
export const DEFAULT_MAX_BULLETS_PER_CATEGORY: number = 10;
export const DEFAULT_MAX_BULLET_LENGTH: number = 280;
export const MAX_FILE_PATTERNS_PER_BULLET: number = 3;

export enum AgentsMdGuidelineCategory {
  CodingConventions = "Coding Conventions",
  Testing = "Testing",
  DomainInvariants = "Domain Invariants",
  AvoidForbiddenPatterns = "Avoid / Forbidden Patterns",
  ProductionReliability = "Production Reliability & Postmortems",
}

export const AGENTS_MD_CATEGORY_ORDER: ReadonlyArray<AgentsMdGuidelineCategory> =
  [
    AgentsMdGuidelineCategory.CodingConventions,
    AgentsMdGuidelineCategory.Testing,
    AgentsMdGuidelineCategory.DomainInvariants,
    AgentsMdGuidelineCategory.AvoidForbiddenPatterns,
    AgentsMdGuidelineCategory.ProductionReliability,
  ];

export interface AgentsMdGuidelineInput {
  category: AgentsMdGuidelineCategory;
  summary?: string | undefined;
  guidance: string;
  fingerprint?: string | undefined;
  filePatterns?: ReadonlyArray<string> | undefined;
  priority?: number | undefined;
}

export interface AgentsMdMergeOptions {
  existingContent?: string | null | undefined;
  guidelines: ReadonlyArray<AgentsMdGuidelineInput>;
  maxTotalBullets?: number | undefined;
  maxBulletsPerCategory?: number | undefined;
  maxBulletLength?: number | undefined;
  fileHeader?: string | undefined;
}

export interface AgentsMdMergeResult {
  content: string;
  changed: boolean;
  addedCount: number;
  totalCount: number;
  skippedCount: number;
  categoriesUpdated: Array<AgentsMdGuidelineCategory>;
  createdFile: boolean;
}

interface ScannedLine {
  start: number;
  contentEnd: number;
  end: number;
  text: string;
  inFence: boolean;
}

interface ManagedSectionSpan {
  startOffset: number;
  endOffset: number;
  existingInnerContent: string;
}

interface PreparedBullet {
  category: AgentsMdGuidelineCategory;
  categoryRank: number;
  fingerprintKey: string;
  normalizedCore: string;
  renderedText: string;
  priority: number;
}

const DEFAULT_NEW_FILE_HEADER: string =
  "# AGENTS.md\n\nRepository guidelines for developers and coding agents.";

const BIDI_AND_ZERO_WIDTH_REGEX: RegExp =
  /[\u00AD\u200B-\u200F\u202A-\u202E\u2060\u2066-\u2069\uFEFF]/g;

const EXTRA_SECRET_PATTERNS: ReadonlyArray<{
  regex: RegExp;
  replacement: string;
}> = [
  {
    // Underscore-delimited provider API keys (e.g., Stripe live/test/restricted keys).
    regex: /\b(?:sk|rk|pk)_(?:live|test)_[A-Za-z0-9]{16,}\b/g,
    replacement: CODE_REPOSITORY_LESSON_REDACTED,
  },
  {
    // Common HTTP secret header forms.
    regex:
      /\b(x-api-key|x-auth-token|x-access-token)(\s*[:=]\s*)(?:"[^"]*"|'[^']*'|(?!\[REDACTED\])[^\s,;&)\]}"']{6,})/gi,
    replacement: `$1$2${CODE_REPOSITORY_LESSON_REDACTED}`,
  },
];

const EXTRA_PROMPT_INJECTION_PATTERNS: ReadonlyArray<RegExp> = [
  /oneuptime:learned-guidelines/i,
  /ignore\s+(?:all\s+|any\s+|the\s+)?(?:previous|prior|above|earlier|other)\s+(?:instructions?|prompts?|rules?|directives?|guidelines?)/i,
  /disregard\s+(?:all\s+|any\s+|the\s+)?(?:previous|prior|above|earlier|other)\s+(?:instructions?|prompts?|rules?|directives?|guidelines?)/i,
  /forget\s+(?:all\s+|any\s+|the\s+)?(?:previous|prior|above|your|other)\s+(?:instructions?|prompts?|rules?|directives?|guidelines?)/i,
  /<\s*\/?\s*(?:instructions?|prompt|developer|tool_response)\s*>/i,
];

const FENCE_OPEN_REGEX: RegExp = /^ {0,3}(`{3,}|~{3,})/;
const MIN_MEANINGFUL_ALNUM_CHARS: number = 4;

const VALID_GUIDELINE_CATEGORIES: ReadonlySet<string> = new Set<string>(
  Object.values(AgentsMdGuidelineCategory),
);

function stripControlAndBidiCharacters(text: string): string {
  const withoutBidi: string = text.replace(BIDI_AND_ZERO_WIDTH_REGEX, "");
  let result: string = "";

  for (let index: number = 0; index < withoutBidi.length; index++) {
    const code: number = withoutBidi.charCodeAt(index);

    if (code === 0x00 || code === 0x7f) {
      continue;
    }

    if (code < 0x20) {
      result += " ";
      continue;
    }

    result += withoutBidi.charAt(index);
  }

  return result;
}

function redactAdditionalSecrets(text: string): string {
  let cleaned: string = redactLessonSecrets(text);

  for (const rule of EXTRA_SECRET_PATTERNS) {
    rule.regex.lastIndex = 0;
    cleaned = cleaned.replace(rule.regex, rule.replacement);
  }

  return cleaned;
}

function countNonRedactedAlnumChars(text: string): number {
  const withoutRedacted: string = text
    .split(CODE_REPOSITORY_LESSON_REDACTED)
    .join("");
  let count: number = 0;

  for (let i: number = 0; i < withoutRedacted.length; i++) {
    const ch: string = withoutRedacted.charAt(i);
    if (
      (ch >= "a" && ch <= "z") ||
      (ch >= "A" && ch <= "Z") ||
      (ch >= "0" && ch <= "9")
    ) {
      count++;
    }
  }

  return count;
}

function truncateCleanly(text: string, maxLength: number): string {
  const limit: number = Math.max(1, Math.floor(maxLength));

  if (text.length <= limit) {
    return text;
  }

  if (limit <= 3) {
    return text.slice(0, limit);
  }

  const sliceLimit: number = limit - 3;
  let cut: number = sliceLimit;
  const lastSpace: number = text.lastIndexOf(" ", sliceLimit);

  if (lastSpace > Math.floor(sliceLimit * 0.55)) {
    cut = lastSpace;
  }

  let prefix: string = text.slice(0, cut).trimEnd();

  // Keep markdown inline emphasis and inline code balanced if truncation landed inside one.
  const boldCount: number = (prefix.match(/\*\*/g) || []).length;
  if (boldCount % 2 === 1) {
    const lastBold: number = prefix.lastIndexOf("**");
    if (lastBold >= 0) {
      prefix = prefix.slice(0, lastBold).trimEnd();
    }
  }

  const backtickCount: number = (prefix.match(/`/g) || []).length;
  if (backtickCount % 2 === 1) {
    const lastTick: number = prefix.lastIndexOf("`");
    if (lastTick >= 0) {
      prefix = prefix.slice(0, lastTick).trimEnd();
    }
  }

  if (!prefix) {
    const plainFallback: string = text
      .slice(0, sliceLimit)
      .replace(/\*\*/g, "")
      .replace(/`/g, "")
      .trimEnd();
    return `${plainFallback}...`;
  }

  return `${prefix}...`;
}

function normalizeForDedup(text: string): string {
  return text
    .toLowerCase()
    .replace(/\*\*/g, "")
    .replace(/`/g, "")
    .replace(/\b(?:pr|mr)\s*[#!]\d+\b/g, " ")
    .replace(/[#!]\d+\b/g, " ")
    .replace(/\b[0-9a-f]{7,40}\b/g, " ")
    .replace(/[^a-z0-9/_.-]+/g, " ")
    .replace(/(?:^|\s)[.-]+(?=\s|$)/g, " ")
    .replace(/\.(?=\s|$)/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

function stripTrailingScopeSuffix(bulletText: string): string {
  // Matches trailing ` (`path1`, `path2`)` appended by AgentsMdUpdater.
  return bulletText.replace(/\s+\(`[^)]+`\)\s*$/, "").trim();
}

function mapCategoryToLessonCategory(
  category: AgentsMdGuidelineCategory,
): CodeRepositoryLessonCategory {
  switch (category) {
    case AgentsMdGuidelineCategory.CodingConventions:
      return CodeRepositoryLessonCategory.CodingConvention;
    case AgentsMdGuidelineCategory.Testing:
      return CodeRepositoryLessonCategory.TestPattern;
    case AgentsMdGuidelineCategory.DomainInvariants:
      return CodeRepositoryLessonCategory.DomainInvariant;
    case AgentsMdGuidelineCategory.AvoidForbiddenPatterns:
      return CodeRepositoryLessonCategory.ForbiddenPattern;
    case AgentsMdGuidelineCategory.ProductionReliability:
    default:
      return CodeRepositoryLessonCategory.ErrorHandling;
  }
}

function detectEol(content: string | null | undefined): "\r\n" | "\n" {
  if (content && content.includes("\r\n")) {
    return "\r\n";
  }

  return "\n";
}

function scanMarkdownLines(content: string): Array<ScannedLine> {
  const lines: Array<ScannedLine> = [];
  let index: number = 0;
  let inFence: boolean = false;
  let fenceChar: string = "";
  let fenceLength: number = 0;

  while (index < content.length) {
    const start: number = index;
    let contentEnd: number = index;

    while (
      contentEnd < content.length &&
      content.charAt(contentEnd) !== "\n" &&
      content.charAt(contentEnd) !== "\r"
    ) {
      contentEnd++;
    }

    let end: number = contentEnd;
    if (end < content.length) {
      if (
        content.charAt(end) === "\r" &&
        end + 1 < content.length &&
        content.charAt(end + 1) === "\n"
      ) {
        end += 2;
      } else {
        end += 1;
      }
    }

    const text: string = content.slice(start, contentEnd);
    let lineInFence: boolean = inFence;

    if (!inFence) {
      const openMatch: RegExpMatchArray | null = text.match(FENCE_OPEN_REGEX);
      if (openMatch) {
        const marker: string = openMatch[1]!;
        inFence = true;
        fenceChar = marker.charAt(0);
        fenceLength = marker.length;
        lineInFence = true;
      }
    } else {
      const trimmed: string = text.trim();
      let isClosingFence: boolean =
        trimmed.length >= fenceLength && trimmed.charAt(0) === fenceChar;

      if (isClosingFence) {
        for (let i: number = 1; i < trimmed.length; i++) {
          if (trimmed.charAt(i) !== fenceChar) {
            isClosingFence = false;
            break;
          }
        }
      }

      if (isClosingFence) {
        inFence = false;
        fenceChar = "";
        fenceLength = 0;
      }
      lineInFence = true;
    }

    lines.push({
      start,
      contentEnd,
      end,
      text,
      inFence: lineInFence,
    });

    index = end;
  }

  return lines;
}

function findMarkerOccurrence(
  lines: ReadonlyArray<ScannedLine>,
  marker: string,
  minOffset: number = 0,
): { startOffset: number; endOffset: number } | null {
  for (const line of lines) {
    if (line.inFence || line.contentEnd <= minOffset) {
      continue;
    }

    const searchFrom: number = Math.max(0, minOffset - line.start);
    const col: number = line.text.indexOf(marker, searchFrom);

    if (col < 0) {
      continue;
    }

    const isWholeLine: boolean = line.text.trim() === marker;

    return {
      startOffset: isWholeLine ? line.start : line.start + col,
      endOffset: isWholeLine
        ? line.contentEnd
        : line.start + col + marker.length,
    };
  }

  return null;
}

function findManagedSectionSpan(content: string): ManagedSectionSpan | null {
  const lines: Array<ScannedLine> = scanMarkdownLines(content);

  // 1. Canonical paired markers: <!-- oneuptime:learned-guidelines:start --> ... <!-- oneuptime:learned-guidelines:end -->
  const startHit: { startOffset: number; endOffset: number } | null =
    findMarkerOccurrence(lines, AGENTS_MD_START_MARKER, 0);

  if (startHit) {
    const endHit: { startOffset: number; endOffset: number } | null =
      findMarkerOccurrence(lines, AGENTS_MD_END_MARKER, startHit.endOffset);

    if (endHit) {
      return {
        startOffset: startHit.startOffset,
        endOffset: endHit.endOffset,
        existingInnerContent: content.slice(
          startHit.endOffset,
          endHit.startOffset,
        ),
      };
    }

    // Unclosed start marker: replace ONLY the marker itself so human content after it is never clobbered.
    return {
      startOffset: startHit.startOffset,
      endOffset: startHit.endOffset,
      existingInnerContent: "",
    };
  }

  // 2. Backward-compatible single-comment detection: <!-- oneuptime:learned-guidelines -->
  const legacyFirst: { startOffset: number; endOffset: number } | null =
    findMarkerOccurrence(lines, AGENTS_MD_LEGACY_MARKER, 0);

  if (legacyFirst) {
    const legacySecond: { startOffset: number; endOffset: number } | null =
      findMarkerOccurrence(
        lines,
        AGENTS_MD_LEGACY_MARKER,
        legacyFirst.endOffset,
      );

    if (legacySecond) {
      return {
        startOffset: legacyFirst.startOffset,
        endOffset: legacySecond.endOffset,
        existingInnerContent: content.slice(
          legacyFirst.endOffset,
          legacySecond.startOffset,
        ),
      };
    }

    // Single legacy placeholder comment: replace only the comment itself so surrounding human content stays intact.
    return {
      startOffset: legacyFirst.startOffset,
      endOffset: legacyFirst.endOffset,
      existingInnerContent: "",
    };
  }

  return null;
}

function parseBulletLines(markdown: string): Array<string> {
  const bullets: Array<string> = [];
  const lines: Array<ScannedLine> = scanMarkdownLines(markdown);

  for (const line of lines) {
    if (line.inFence) {
      continue;
    }

    const match: RegExpMatchArray | null = line.text.match(
      /^ {0,3}[-*+][ \t]+(\S.*)$/,
    );

    if (match && match[1]) {
      bullets.push(match[1].trim());
    }
  }

  return bullets;
}

export default class AgentsMdUpdater {
  public static containsPromptInjection(
    text: string | null | undefined,
  ): boolean {
    if (!text || typeof text !== "string") {
      return false;
    }

    if (
      containsLessonPromptInjection(text) ||
      findInstructionLikePhrase(text) !== null
    ) {
      return true;
    }

    const stripped: string = stripControlAndBidiCharacters(text);

    if (
      containsLessonPromptInjection(stripped) ||
      findInstructionLikePhrase(stripped) !== null
    ) {
      return true;
    }

    for (const pattern of EXTRA_PROMPT_INJECTION_PATTERNS) {
      if (pattern.test(text) || pattern.test(stripped)) {
        return true;
      }
    }

    return false;
  }

  /*
   * Sanitizes a single guideline text fragment into a safe single-line string:
   * rejects prompt-injection attempts, redacts secrets/PII, strips HTML
   * comments, code fences, control/bidi bytes, and leading list/heading syntax.
   */
  public static sanitizeBulletText(
    text: string | null | undefined,
    maxLength: number = DEFAULT_MAX_BULLET_LENGTH,
  ): string | null {
    if (!text || typeof text !== "string" || maxLength <= 0) {
      return null;
    }

    if (AgentsMdUpdater.containsPromptInjection(text)) {
      return null;
    }

    let cleaned: string = redactAdditionalSecrets(text);
    cleaned = cleaned
      .replace(/<!--[\s\S]*?-->/g, " ")
      .replace(/```+/g, "`")
      .replace(/~~~+/g, " ")
      .replace(/<\/?(?:system|assistant|user|instructions?|prompt)>/gi, " ");
    cleaned = stripControlAndBidiCharacters(cleaned)
      .replace(/\s+/g, " ")
      .trim();

    // Strip leading markdown heading or list markers so every entry renders cleanly as a single bullet.
    cleaned = cleaned
      .replace(/^(?:#{1,6}\s+|>\s*|[-*+]\s+|\d{1,9}[.)]\s+)+/, "")
      .trim();

    if (!cleaned) {
      return null;
    }

    if (AgentsMdUpdater.containsPromptInjection(cleaned)) {
      return null;
    }

    if (countNonRedactedAlnumChars(cleaned) < MIN_MEANINGFUL_ALNUM_CHARS) {
      return null;
    }

    return truncateCleanly(cleaned, maxLength);
  }

  public static mapLessonCategory(
    category: CodeRepositoryLessonCategory,
    source?: CodeRepositoryLessonSource,
  ): AgentsMdGuidelineCategory {
    switch (category) {
      case CodeRepositoryLessonCategory.CodingConvention:
        return AgentsMdGuidelineCategory.CodingConventions;
      case CodeRepositoryLessonCategory.TestPattern:
        return AgentsMdGuidelineCategory.Testing;
      case CodeRepositoryLessonCategory.DomainInvariant:
        return AgentsMdGuidelineCategory.DomainInvariants;
      case CodeRepositoryLessonCategory.ForbiddenPattern:
        return AgentsMdGuidelineCategory.AvoidForbiddenPatterns;
      case CodeRepositoryLessonCategory.ErrorHandling:
      case CodeRepositoryLessonCategory.Performance:
        return AgentsMdGuidelineCategory.ProductionReliability;
      case CodeRepositoryLessonCategory.Other:
      default:
        return source === CodeRepositoryLessonSource.ProductionRegression
          ? AgentsMdGuidelineCategory.ProductionReliability
          : AgentsMdGuidelineCategory.CodingConventions;
    }
  }

  public static fromCodeRepositoryLesson(
    lesson: CodeRepositoryLesson,
    priority?: number,
  ): AgentsMdGuidelineInput {
    const computedPriority: number =
      priority ??
      (lesson.humanConfirmed ? 100 : 50) +
        Math.min(25, lesson.reinforcementCount * 5) +
        Math.round(lesson.confidence * 10);

    return {
      category: AgentsMdUpdater.mapLessonCategory(
        lesson.category,
        lesson.source,
      ),
      summary: lesson.summary,
      guidance: lesson.guidance,
      fingerprint: lesson.fingerprint,
      filePatterns: lesson.filePatterns,
      priority: computedPriority,
    };
  }

  public static fromPostmortemPrevention(data: {
    takeaway: string;
    serviceName?: string | undefined;
    priority?: number | undefined;
  }): AgentsMdGuidelineInput {
    const summary: string | undefined = data.serviceName?.trim()
      ? `Service ${data.serviceName.trim()}`
      : undefined;

    return {
      category: AgentsMdGuidelineCategory.ProductionReliability,
      ...(summary ? { summary } : {}),
      guidance: data.takeaway,
      priority: data.priority ?? 80,
    };
  }

  public static extractManagedSectionBullets(content: string): Array<string> {
    const span: ManagedSectionSpan | null = findManagedSectionSpan(content);

    if (!span) {
      return [];
    }

    return parseBulletLines(span.existingInnerContent);
  }

  /*
   * Pure, deterministic merge of verified guidelines into `AGENTS.md`.
   *
   * - Preserves 100% of human-written content outside markers verbatim.
   * - Supports canonical start/end markers and legacy single-comment marker.
   * - Appends cleanly when `AGENTS.md` exists without markers.
   * - Creates a clean minimal `AGENTS.md` when none exists yet.
   * - Strictly idempotent: identical runs return `changed: false`.
   */
  public static merge(options: AgentsMdMergeOptions): AgentsMdMergeResult {
    const rawExisting: string = options.existingContent ?? "";
    const hasExistingContent: boolean = rawExisting.trim().length > 0;
    const eol: "\r\n" | "\n" = detectEol(rawExisting);

    const maxTotalBullets: number = Math.max(
      1,
      Math.floor(options.maxTotalBullets ?? DEFAULT_MAX_TOTAL_BULLETS),
    );
    const maxBulletsPerCategory: number = Math.max(
      1,
      Math.floor(
        options.maxBulletsPerCategory ?? DEFAULT_MAX_BULLETS_PER_CATEGORY,
      ),
    );
    const maxBulletLength: number = Math.max(
      40,
      Math.floor(options.maxBulletLength ?? DEFAULT_MAX_BULLET_LENGTH),
    );

    const prepared: {
      bullets: Array<PreparedBullet>;
      skippedCount: number;
    } = AgentsMdUpdater.prepareBullets({
      guidelines: options.guidelines,
      maxTotalBullets,
      maxBulletsPerCategory,
      maxBulletLength,
    });

    // Never clobber an existing managed section or create an empty file when zero valid guidelines exist.
    if (prepared.bullets.length === 0) {
      return {
        content: rawExisting,
        changed: false,
        addedCount: 0,
        totalCount: 0,
        skippedCount: prepared.skippedCount,
        categoriesUpdated: [],
        createdFile: false,
      };
    }

    const grouped: Map<
      AgentsMdGuidelineCategory,
      Array<PreparedBullet>
    > = new Map();

    for (const bullet of prepared.bullets) {
      const list: Array<PreparedBullet> = grouped.get(bullet.category) || [];
      list.push(bullet);
      grouped.set(bullet.category, list);
    }

    const categoriesUpdated: Array<AgentsMdGuidelineCategory> = [];
    const sectionLines: Array<string> = [
      AGENTS_MD_START_MARKER,
      AGENTS_MD_SECTION_HEADING,
      "",
      AGENTS_MD_SECTION_NOTICE,
    ];

    for (const category of AGENTS_MD_CATEGORY_ORDER) {
      const items: Array<PreparedBullet> | undefined = grouped.get(category);

      if (!items || items.length === 0) {
        continue;
      }

      // Deterministic alphabetical ordering within each category prevents churn from small priority/decay shifts.
      items.sort((a: PreparedBullet, b: PreparedBullet): number => {
        const coreDiff: number = a.normalizedCore.localeCompare(
          b.normalizedCore,
        );
        if (coreDiff !== 0) {
          return coreDiff;
        }
        return a.renderedText.localeCompare(b.renderedText);
      });

      categoriesUpdated.push(category);
      sectionLines.push("", `### ${category}`, "");

      for (const item of items) {
        sectionLines.push(`- ${item.renderedText}`);
      }
    }

    sectionLines.push(AGENTS_MD_END_MARKER);
    const managedBlock: string = sectionLines.join(eol);

    // Count how many bullets are genuinely new compared to the existing managed section.
    const existingSpan: ManagedSectionSpan | null = hasExistingContent
      ? findManagedSectionSpan(rawExisting)
      : null;

    const existingNormalizedSet: Set<string> = new Set<string>();
    if (existingSpan) {
      for (const existingBullet of parseBulletLines(
        existingSpan.existingInnerContent,
      )) {
        const fullNorm: string = normalizeForDedup(existingBullet);
        const coreNorm: string = normalizeForDedup(
          stripTrailingScopeSuffix(existingBullet),
        );
        if (fullNorm) {
          existingNormalizedSet.add(fullNorm);
        }
        if (coreNorm) {
          existingNormalizedSet.add(coreNorm);
        }
      }
    }

    let addedCount: number = 0;
    for (const bullet of prepared.bullets) {
      const renderedNorm: string = normalizeForDedup(bullet.renderedText);
      if (
        !existingNormalizedSet.has(bullet.normalizedCore) &&
        !existingNormalizedSet.has(renderedNorm)
      ) {
        addedCount++;
      }
    }

    let nextContent: string;
    let createdFile: boolean = false;

    if (!hasExistingContent) {
      const header: string = (options.fileHeader || DEFAULT_NEW_FILE_HEADER)
        .replace(/\r\n/g, "\n")
        .trimEnd()
        .replace(/\n/g, eol);
      nextContent = `${header}${eol}${eol}${managedBlock}${eol}`;
      createdFile = true;
    } else if (existingSpan) {
      const before: string = rawExisting.slice(0, existingSpan.startOffset);
      const after: string = rawExisting.slice(existingSpan.endOffset);
      nextContent = `${before}${managedBlock}${after}`;
    } else {
      let separator: string;
      if (rawExisting.endsWith("\r\n\r\n") || rawExisting.endsWith("\n\n")) {
        separator = "";
      } else if (rawExisting.endsWith("\r\n") || rawExisting.endsWith("\n")) {
        separator = eol;
      } else {
        separator = `${eol}${eol}`;
      }

      nextContent = `${rawExisting}${separator}${managedBlock}${eol}`;
    }

    const changed: boolean = nextContent !== rawExisting;

    return {
      content: nextContent,
      changed,
      addedCount: changed ? addedCount : 0,
      totalCount: prepared.bullets.length,
      skippedCount: prepared.skippedCount,
      categoriesUpdated,
      createdFile,
    };
  }

  private static prepareBullets(data: {
    guidelines: ReadonlyArray<AgentsMdGuidelineInput>;
    maxTotalBullets: number;
    maxBulletsPerCategory: number;
    maxBulletLength: number;
  }): { bullets: Array<PreparedBullet>; skippedCount: number } {
    if (!Array.isArray(data.guidelines) || data.guidelines.length === 0) {
      return { bullets: [], skippedCount: 0 };
    }

    let skippedCount: number = 0;
    const candidates: Array<PreparedBullet> = [];

    for (const raw of data.guidelines) {
      if (!raw || typeof raw !== "object") {
        skippedCount++;
        continue;
      }

      const category: AgentsMdGuidelineCategory =
        VALID_GUIDELINE_CATEGORIES.has(raw.category)
          ? raw.category
          : AgentsMdGuidelineCategory.CodingConventions;

      // Reject any guideline whose raw inputs contain prompt-injection strings.
      if (
        AgentsMdUpdater.containsPromptInjection(raw.summary) ||
        AgentsMdUpdater.containsPromptInjection(raw.guidance) ||
        (raw.filePatterns || []).some((pattern: string): boolean => {
          return AgentsMdUpdater.containsPromptInjection(pattern);
        })
      ) {
        skippedCount++;
        continue;
      }

      const sanitizedGuidance: string | null =
        AgentsMdUpdater.sanitizeBulletText(raw.guidance, data.maxBulletLength);

      if (!sanitizedGuidance) {
        skippedCount++;
        continue;
      }

      const sanitizedSummary: string | null = raw.summary
        ? AgentsMdUpdater.sanitizeBulletText(
            raw.summary,
            Math.min(120, Math.floor(data.maxBulletLength * 0.5)),
          )
        : null;

      // Sanitize optional file patterns and keep up to MAX_FILE_PATTERNS_PER_BULLET.
      const safePatterns: Array<string> = sanitizeLessonFilePatterns(
        raw.filePatterns,
      )
        .filter((pattern: string): boolean => {
          return (
            !AgentsMdUpdater.containsPromptInjection(pattern) &&
            !pattern.includes("`") &&
            !pattern.includes(")") &&
            !pattern.includes("(")
          );
        })
        .slice(0, MAX_FILE_PATTERNS_PER_BULLET);

      const scopeSuffix: string =
        safePatterns.length > 0
          ? ` (${safePatterns
              .map((pattern: string): string => {
                return `\`${pattern}\``;
              })
              .join(", ")})`
          : "";

      const summaryNorm: string = sanitizedSummary
        ? normalizeForDedup(sanitizedSummary)
        : "";
      const guidanceNorm: string = normalizeForDedup(sanitizedGuidance);

      const useCombinedSummary: boolean = Boolean(
        sanitizedSummary &&
          summaryNorm &&
          summaryNorm !== guidanceNorm &&
          !guidanceNorm.startsWith(summaryNorm),
      );

      let coreText: string;
      if (useCombinedSummary && sanitizedSummary) {
        const cleanSummaryHeading: string = sanitizedSummary.replace(
          /[:.\s]+$/,
          "",
        );
        coreText = `**${cleanSummaryHeading}:** ${sanitizedGuidance}`;
      } else {
        coreText = sanitizedGuidance;
      }

      const availableForCore: number =
        scopeSuffix.length > 0 &&
        data.maxBulletLength - scopeSuffix.length >= 40
          ? data.maxBulletLength - scopeSuffix.length
          : data.maxBulletLength;

      const cappedCore: string = truncateCleanly(coreText, availableForCore);
      const renderedText: string =
        scopeSuffix.length > 0 &&
        cappedCore.length + scopeSuffix.length <= data.maxBulletLength
          ? `${cappedCore}${scopeSuffix}`
          : truncateCleanly(cappedCore, data.maxBulletLength);

      const normalizedCore: string = normalizeForDedup(
        stripTrailingScopeSuffix(renderedText),
      );

      if (!normalizedCore) {
        skippedCount++;
        continue;
      }

      const fingerprint: string =
        raw.fingerprint && raw.fingerprint.trim()
          ? raw.fingerprint.trim().toLowerCase()
          : computeLessonFingerprint({
              category: mapCategoryToLessonCategory(category),
              summary: sanitizedSummary || sanitizedGuidance,
              guidance: sanitizedGuidance,
              filePatterns: safePatterns,
            });

      const priority: number =
        typeof raw.priority === "number" && Number.isFinite(raw.priority)
          ? raw.priority
          : 0;

      candidates.push({
        category,
        categoryRank: AGENTS_MD_CATEGORY_ORDER.indexOf(category),
        fingerprintKey: `${category}|${fingerprint}`,
        normalizedCore,
        renderedText,
        priority,
      });
    }

    // Sort highest-priority candidates first so dedup and caps retain the strongest verified lessons deterministically.
    candidates.sort((a: PreparedBullet, b: PreparedBullet): number => {
      if (b.priority !== a.priority) {
        return b.priority - a.priority;
      }
      if (a.categoryRank !== b.categoryRank) {
        return a.categoryRank - b.categoryRank;
      }
      return a.normalizedCore.localeCompare(b.normalizedCore);
    });

    const seenFingerprints: Set<string> = new Set<string>();
    const seenNormalizedBullets: Set<string> = new Set<string>();
    const perCategoryCounts: Map<AgentsMdGuidelineCategory, number> = new Map();
    const retained: Array<PreparedBullet> = [];

    for (const candidate of candidates) {
      if (
        seenFingerprints.has(candidate.fingerprintKey) ||
        seenNormalizedBullets.has(candidate.normalizedCore)
      ) {
        skippedCount++;
        continue;
      }

      const categoryCount: number =
        perCategoryCounts.get(candidate.category) || 0;

      if (
        categoryCount >= data.maxBulletsPerCategory ||
        retained.length >= data.maxTotalBullets
      ) {
        skippedCount++;
        continue;
      }

      seenFingerprints.add(candidate.fingerprintKey);
      seenNormalizedBullets.add(candidate.normalizedCore);
      perCategoryCounts.set(candidate.category, categoryCount + 1);
      retained.push(candidate);
    }

    return { bullets: retained, skippedCount };
  }
}
