import PromptText from "../../../../Utils/AI/PromptText";
import ToolResultSerializer from "../Toolbox/Serializer";

/*
 * POSTMORTEM MEMORY EXTRACTOR (issue #13193).
 *
 * Pure, deterministic Markdown parser and sanitizer that extracts concise
 * root-cause, contributing-factor, and prevention / action-item takeaways
 * from `Incident.postmortemNote` for AIMemory and ServiceKnowledge.
 *
 * Security & hygiene guarantees:
 *  - Embedded data URLs (e.g. megabyte synthetic screenshots) are stripped
 *    before scanning in linear time (PromptText.omitDataUrls), and raw
 *    long base64 runs are stripped after secret redaction.
 *  - Every extracted takeaway is redacted for secrets/PII via
 *    ToolResultSerializer.redactAndOmitEmbeddedData.
 *  - Prompt-injection fencing: control characters, bidi overrides, HTML
 *    tags/comments, code blocks, and newlines are stripped/collapsed, and
 *    prompt formatting wraps every takeaway as a single-line JSON-quoted
 *    string so postmortem text can never start a new line, inject fake
 *    headings, or act as prompt instructions.
 *  - Strict character and item-count caps keep prompts bounded.
 *  - Pure & deterministic: no DB, network, filesystem, or dynamic RegExp.
 */

// Maximum postmortem characters scanned after data URLs are stripped.
export const MAX_POSTMORTEM_SCAN_CHARS: number = 100_000;

// Strict length and item caps for extracted takeaways.
export const MAX_POSTMORTEM_ROOT_CAUSE_CHARS: number = 240;
export const MAX_POSTMORTEM_ITEM_CHARS: number = 160;
export const MAX_POSTMORTEM_CONTRIBUTING_FACTORS: number = 3;
export const MAX_POSTMORTEM_PREVENTION_ITEMS: number = 3;
export const MAX_POSTMORTEM_PROMPT_LINE_CHARS: number = 420;

export interface PostmortemMemoryTakeaway {
  // Concise root cause extracted from a Root Cause section or inline label.
  rootCause: string | null;
  // Concise contributing factors / what went wrong items, deduplicated & capped.
  contributingFactors: Array<string>;
  // Concise prevention / action-item / lessons-learned takeaways, deduplicated & capped.
  preventionTakeaways: Array<string>;
}

type SectionKind = "rootCause" | "contributingFactors" | "prevention";

interface Heading {
  // 1..6 for ATX headings; 7 for standalone bold headings.
  level: number;
  text: string;
}

interface InlineLabel {
  kind: SectionKind;
  text: string;
}

const ATX_HEADING_REGEX: RegExp =
  /^ {0,3}(#{1,6})(?:[ \t]+(.*?))?(?:[ \t]+#+)?[ \t]*$/;
const BOLD_HEADING_REGEX: RegExp =
  /^ {0,3}(?:\*\*|__)(.+?)(?:\*\*|__)[ \t]*:?[ \t]*$/;
const INLINE_LABEL_REGEX: RegExp =
  /^ {0,3}(?:[-*+][ \t]+)?(?:\*\*|__)?([A-Za-z][A-Za-z0-9 /_-]{1,40}?)(?:\*\*|__)?[ \t]*:[ \t]*(?:\*\*|__)?[ \t]*(\S.*)$/;
const FENCE_REGEX: RegExp = /^ {0,3}(```|~~~)/;
const LIST_ITEM_REGEX: RegExp =
  /^([ \t]*)(?:[-*+]|\d{1,9}[.)])[ \t]+(?:\[([ xX])\][ \t]+)?(.*)$/;
const TABLE_ROW_REGEX: RegExp = /^[ \t]*\|.*\|[ \t]*$/;
const TABLE_SEPARATOR_REGEX: RegExp =
  /^[ \t]*\|?(?:[ \t]*:?-{1,}:?[ \t]*\|)+[ \t]*:?-*:?[ \t]*\|?[ \t]*$/;
const HORIZONTAL_RULE_REGEX: RegExp = /^(?:[-*_][ \t]*){3,}$/;
const PLACEHOLDER_REGEX: RegExp = /^\[[^\]]*\]$|^<[^>]*>$/;
const INLINE_OWNER_REGEX: RegExp =
  /[([,;\s-]+(?:owner|assignee|assigned to)[ \t]*[:=][ \t]*([^,;)\]]+)[)\]]?/i;
const INLINE_DUE_REGEX: RegExp =
  /[([,;\s-]+(?:due(?: date)?|deadline|by)[ \t]*[:=]?[ \t]*(\d{4}-\d{2}-\d{2})[)\]]?/i;
const BIDI_AND_CONTROL_REGEX: RegExp =
  /[\u200E\u200F\u202A-\u202E\u2066-\u2069]/g;
// Linear-time URL userinfo credential redaction (e.g. postgres://user:pass@host).
const URL_CREDENTIALS_REGEX: RegExp =
  /\b([a-z][a-z0-9+.-]{1,19}:\/\/)([^/\s@:]{0,64}:[^/\s@]{1,128})@/gi;
// Maximum characters of a single raw item/paragraph inspected before trimming.
const MAX_RAW_ITEM_CHARS: number = 4_000;

// Sections explicitly ignored even when nested under a recognized section (e.g. under ## Prevention).
const IGNORED_HEADING_PHRASES: ReadonlyArray<string> = [
  "what went well",
  "what worked well",
  "things that went well",
  "where we got lucky",
  "positives",
  "timeline",
  "incident timeline",
  "impact",
  "customer impact",
  "business impact",
  "detection",
  "detection and response",
  "metrics",
  "participants",
  "attendees",
  "executive summary",
  "background",
  "references",
  "appendix",
];

const IGNORED_WHOLE_HEADINGS: ReadonlyArray<string> = [
  "summary",
  "overview",
  "resolution",
];

const ROOT_CAUSE_HEADING_PHRASES: ReadonlyArray<string> = [
  "root cause analysis",
  "root cause",
  "underlying cause",
  "primary cause",
  "what caused it",
  "why it happened",
  "why did this happen",
];

const ROOT_CAUSE_WHOLE_HEADINGS: ReadonlyArray<string> = ["rca", "cause"];

const CONTRIBUTING_FACTOR_HEADING_PHRASES: ReadonlyArray<string> = [
  "contributing factors",
  "contributing factor",
  "contributing causes",
  "contributing cause",
  "secondary causes",
  "secondary cause",
  "what went wrong",
  "aggravating factors",
  "amplifying factors",
];

const PREVENTION_HEADING_PHRASES: ReadonlyArray<string> = [
  "action items",
  "action item",
  "follow up actions",
  "follow ups",
  "follow up",
  "followups",
  "followup",
  "preventive actions",
  "preventative actions",
  "prevention actions",
  "preventive measures",
  "preventative measures",
  "prevention",
  "how we prevent it",
  "how to prevent",
  "preventing recurrence",
  "corrective actions",
  "corrective and preventive actions",
  "lessons learned",
  "key lessons",
  "key takeaways",
  "takeaways",
  "next steps",
  "remediation items",
  "long term fixes",
  "long term prevention",
  "mitigations",
  "safeguards",
  "guardrails",
];

const PREVENTION_WHOLE_HEADINGS: ReadonlyArray<string> = [
  "to do",
  "todos",
  "todo",
  "tasks",
];

const TABLE_ITEM_COLUMN_WORDS: ReadonlyArray<string> = [
  "action",
  "action item",
  "item",
  "task",
  "what",
  "description",
  "title",
  "follow up",
  "measure",
  "prevention",
  "remediation",
  "factor",
  "cause",
  "lesson",
];

const EMPTY_ITEM_WORDS: ReadonlyArray<string> = [
  "none",
  "n a",
  "na",
  "tbd",
  "todo",
  "nothing",
  "no action items",
  "no contributing factors",
  "no lessons learned",
  "not available",
  "not available in the incident record",
  "no data available",
  "unknown",
  "pending",
];

const MIN_MEANINGFUL_CHARS: number = 4;

export default class PostmortemMemoryExtractor {
  /*
   * Extracts concise, sanitized root cause, contributing factors, and
   * prevention/action-item takeaways from a postmortem Markdown document.
   * Returns null when the note is empty or yields no actionable takeaways.
   */
  public static extract(
    markdown: string | null | undefined,
  ): PostmortemMemoryTakeaway | null {
    if (!markdown || !markdown.trim()) {
      return null;
    }

    // Strip megabyte data: URLs in linear time first, then bound scan size.
    const withoutDataUrls: string = PromptText.omitDataUrls(markdown).text;
    const bounded: string =
      withoutDataUrls.length > MAX_POSTMORTEM_SCAN_CHARS
        ? withoutDataUrls.slice(0, MAX_POSTMORTEM_SCAN_CHARS)
        : withoutDataUrls;

    const normalized: string = PostmortemMemoryExtractor.stripHtmlComments(
      bounded,
    ).replace(/\r\n?/g, "\n");
    const lines: Array<string> = normalized.split("\n");

    const rootCauseParts: Array<string> = [];
    const contributingFactors: Array<string> = [];
    const preventionTakeaways: Array<string> = [];

    const seenFactors: Set<string> = new Set<string>();
    const seenPrevention: Set<string> = new Set<string>();

    let isInFence: boolean = false;
    let fenceMarker: string = "";

    // Stack-like tracking of the top-level recognized section and current sub-section.
    let parentLevel: number | null = null;
    let parentKind: SectionKind | null = null;
    let activeKind: SectionKind | null = null;
    let listIndent: number | null = null;
    let tableLines: Array<string> = [];
    let paragraphLines: Array<string> = [];

    const addItem: (kind: SectionKind, rawText: string) => void = (
      kind: SectionKind,
      rawText: string,
    ): void => {
      const maxLen: number =
        kind === "rootCause"
          ? MAX_POSTMORTEM_ROOT_CAUSE_CHARS
          : MAX_POSTMORTEM_ITEM_CHARS;
      const cleaned: string | null = PostmortemMemoryExtractor.sanitizeItem(
        rawText,
        maxLen,
      );

      if (!cleaned) {
        return;
      }

      if (kind === "rootCause") {
        if (rootCauseParts.join(" ").length < MAX_POSTMORTEM_ROOT_CAUSE_CHARS) {
          const comparable: string = PostmortemMemoryExtractor.toWords(cleaned);
          const alreadyHave: boolean = rootCauseParts.some(
            (existing: string): boolean => {
              return PostmortemMemoryExtractor.toWords(existing) === comparable;
            },
          );
          if (!alreadyHave) {
            rootCauseParts.push(cleaned);
          }
        }
        return;
      }

      const target: Array<string> =
        kind === "contributingFactors"
          ? contributingFactors
          : preventionTakeaways;
      const seen: Set<string> =
        kind === "contributingFactors" ? seenFactors : seenPrevention;
      const limit: number =
        kind === "contributingFactors"
          ? MAX_POSTMORTEM_CONTRIBUTING_FACTORS
          : MAX_POSTMORTEM_PREVENTION_ITEMS;

      if (target.length >= limit) {
        return;
      }

      const comparable: string = PostmortemMemoryExtractor.toWords(cleaned);

      if (!comparable || seen.has(comparable)) {
        return;
      }

      seen.add(comparable);
      target.push(cleaned);
    };

    const flushTable: () => void = (): void => {
      if (tableLines.length === 0) {
        return;
      }

      if (activeKind) {
        const extracted: Array<string> =
          PostmortemMemoryExtractor.readTableItems(tableLines);

        for (const item of extracted) {
          addItem(activeKind, item);
        }
      }

      tableLines = [];
    };

    const flushParagraph: () => void = (): void => {
      if (paragraphLines.length === 0) {
        return;
      }

      if (activeKind) {
        const joined: string = paragraphLines.join(" ").trim();
        addItem(activeKind, joined);
      }

      paragraphLines = [];
    };

    for (const rawLine of lines) {
      const fence: RegExpMatchArray | null = rawLine.match(FENCE_REGEX);

      if (fence) {
        if (!isInFence) {
          flushTable();
          flushParagraph();
          isInFence = true;
          fenceMarker = fence[1]!;
        } else if (rawLine.trim().startsWith(fenceMarker)) {
          isInFence = false;
        }
        continue;
      }

      if (isInFence) {
        continue;
      }

      // Check standalone heading first (ATX # or standalone **Heading:**).
      const heading: Heading | null =
        PostmortemMemoryExtractor.readHeading(rawLine);

      if (heading) {
        flushTable();
        flushParagraph();
        listIndent = null;

        const classified: SectionKind | "ignored" | null =
          PostmortemMemoryExtractor.classifyHeading(heading.text);

        if (parentLevel !== null && heading.level <= parentLevel) {
          parentLevel = null;
          parentKind = null;
          activeKind = null;
        }

        if (classified === "ignored") {
          activeKind = null;
          continue;
        }

        if (classified !== null) {
          if (parentLevel === null) {
            parentLevel = heading.level;
            parentKind = classified;
          }
          activeKind = classified;
          continue;
        }

        // Unrecognized sub-heading under an active parent section inherits the parent kind.
        if (parentLevel !== null && heading.level > parentLevel) {
          activeKind = parentKind;
        } else {
          parentLevel = null;
          parentKind = null;
          activeKind = null;
        }

        continue;
      }

      // Check inline label (e.g. "**Root Cause:** Connection pool ran out").
      const inlineLabel: InlineLabel | null =
        PostmortemMemoryExtractor.readInlineLabel(rawLine);

      if (inlineLabel) {
        flushTable();
        flushParagraph();
        addItem(inlineLabel.kind, inlineLabel.text);
        continue;
      }

      if (!activeKind) {
        continue;
      }

      const trimmed: string = rawLine.trim();

      if (!trimmed) {
        flushTable();
        flushParagraph();
        continue;
      }

      // Horizontal rules separate blocks without contributing content.
      if (HORIZONTAL_RULE_REGEX.test(trimmed)) {
        flushTable();
        flushParagraph();
        continue;
      }

      if (TABLE_ROW_REGEX.test(rawLine)) {
        flushParagraph();
        tableLines.push(rawLine);
        continue;
      }

      flushTable();

      const listItem: RegExpMatchArray | null = rawLine.match(LIST_ITEM_REGEX);

      if (listItem) {
        flushParagraph();
        const indent: number = listItem[1]!.replace(/\t/g, "    ").length;

        if (listIndent === null || indent < listIndent) {
          listIndent = indent;
        }

        if (indent > listIndent) {
          // Nested sub-bullet is detail of the item above it.
          continue;
        }

        addItem(activeKind, listItem[3] || "");
        continue;
      }

      // Strip blockquote prefix if present and accumulate paragraph text.
      const unquoted: string = trimmed.replace(/^>+[ \t]*/, "").trim();

      if (unquoted) {
        paragraphLines.push(unquoted);
      }
    }

    flushTable();
    flushParagraph();

    const rootCause: string | null =
      rootCauseParts.length > 0
        ? PostmortemMemoryExtractor.capSingleLine(
            rootCauseParts.join(" "),
            MAX_POSTMORTEM_ROOT_CAUSE_CHARS,
          )
        : null;

    if (
      !rootCause &&
      contributingFactors.length === 0 &&
      preventionTakeaways.length === 0
    ) {
      return null;
    }

    return {
      rootCause,
      contributingFactors,
      preventionTakeaways,
    };
  }

  /*
   * Prompt-injection-safe single-line quoted text: redacts secrets, omits
   * embedded data, strips control/bidi characters, collapses whitespace to
   * a single line, caps length, and wraps in JSON quotes so it is always
   * read as data rather than prompt instructions.
   */
  public static fenceLine(text: string, maxLength: number): string {
    const cleaned: string = PostmortemMemoryExtractor.sanitizeText(
      text,
      maxLength,
    );

    return JSON.stringify(cleaned);
  }

  /*
   * Formats a list of extracted postmortem items as a single bounded line of
   * individually JSON-quoted items separated by "; ". Returns null if empty.
   */
  public static formatQuotedItems(
    items: ReadonlyArray<string>,
    maxLineLength: number = MAX_POSTMORTEM_PROMPT_LINE_CHARS,
  ): string | null {
    const parts: Array<string> = [];
    let currentLength: number = 0;

    for (const item of items) {
      const trimmed: string = item.trim();

      if (!trimmed) {
        continue;
      }

      const quoted: string = PostmortemMemoryExtractor.fenceLine(
        trimmed,
        MAX_POSTMORTEM_ITEM_CHARS,
      );
      const separatorLength: number = parts.length > 0 ? 2 : 0;

      if (
        parts.length > 0 &&
        currentLength + separatorLength + quoted.length > maxLineLength
      ) {
        break;
      }

      parts.push(quoted);
      currentLength += separatorLength + quoted.length;
    }

    return parts.length > 0 ? parts.join("; ") : null;
  }

  /*
   * Builds a plain searchable text representation of a takeaway for
   * MeaningMatch ranking (never sent directly to an LLM).
   */
  public static toSearchableText(
    takeaway: PostmortemMemoryTakeaway | null | undefined,
  ): string {
    if (!takeaway) {
      return "";
    }

    return [
      takeaway.rootCause || "",
      ...takeaway.contributingFactors,
      ...takeaway.preventionTakeaways,
    ]
      .filter(Boolean)
      .join("\n");
  }

  /*
   * Merges and deduplicates items across multiple postmortem takeaways
   * (newest first), returning at most `limit` distinct items.
   */
  public static mergeUniqueItems(
    lists: ReadonlyArray<ReadonlyArray<string>>,
    limit: number,
  ): Array<string> {
    const result: Array<string> = [];
    const seen: Set<string> = new Set<string>();

    for (const list of lists) {
      for (const item of list) {
        if (result.length >= limit) {
          return result;
        }

        const comparable: string = PostmortemMemoryExtractor.toWords(item);

        if (!comparable || seen.has(comparable)) {
          continue;
        }

        seen.add(comparable);
        result.push(item);
      }
    }

    return result;
  }

  private static readHeading(line: string): Heading | null {
    const atx: RegExpMatchArray | null = line.match(ATX_HEADING_REGEX);

    if (atx) {
      return { level: atx[1]!.length, text: atx[2] || "" };
    }

    const bold: RegExpMatchArray | null = line.match(BOLD_HEADING_REGEX);

    if (bold) {
      return { level: 7, text: bold[1] || "" };
    }

    return null;
  }

  private static readInlineLabel(line: string): InlineLabel | null {
    const match: RegExpMatchArray | null = line.match(INLINE_LABEL_REGEX);

    if (!match) {
      return null;
    }

    const labelText: string = match[1] || "";
    const content: string = (match[2] || "").trim();

    if (!content) {
      return null;
    }

    const kind: SectionKind | "ignored" | null =
      PostmortemMemoryExtractor.classifyHeading(labelText);

    if (kind === null || kind === "ignored") {
      return null;
    }

    return { kind, text: content };
  }

  private static classifyHeading(
    headingText: string,
  ): SectionKind | "ignored" | null {
    const words: string = PostmortemMemoryExtractor.toWords(headingText);

    if (!words) {
      return null;
    }

    const padded: string = ` ${words} `;

    if (IGNORED_WHOLE_HEADINGS.includes(words)) {
      return "ignored";
    }

    for (const phrase of IGNORED_HEADING_PHRASES) {
      if (padded.includes(` ${phrase} `)) {
        return "ignored";
      }
    }

    for (const phrase of CONTRIBUTING_FACTOR_HEADING_PHRASES) {
      if (padded.includes(` ${phrase} `)) {
        return "contributingFactors";
      }
    }

    if (ROOT_CAUSE_WHOLE_HEADINGS.includes(words)) {
      return "rootCause";
    }

    for (const phrase of ROOT_CAUSE_HEADING_PHRASES) {
      if (padded.includes(` ${phrase} `)) {
        return "rootCause";
      }
    }

    if (PREVENTION_WHOLE_HEADINGS.includes(words)) {
      return "prevention";
    }

    for (const phrase of PREVENTION_HEADING_PHRASES) {
      if (padded.includes(` ${phrase} `)) {
        return "prevention";
      }
    }

    return null;
  }

  private static readTableItems(lines: Array<string>): Array<string> {
    if (lines.length < 3 || !TABLE_SEPARATOR_REGEX.test(lines[1]!)) {
      return [];
    }

    const header: Array<string> = PostmortemMemoryExtractor.toTableCells(
      lines[0]!,
    ).map((cell: string): string => {
      return PostmortemMemoryExtractor.toWords(cell);
    });

    const itemColumn: number = Math.max(
      header.findIndex((cell: string): boolean => {
        return TABLE_ITEM_COLUMN_WORDS.includes(cell);
      }),
      0,
    );

    const items: Array<string> = [];

    for (const row of lines.slice(2)) {
      const cells: Array<string> = PostmortemMemoryExtractor.toTableCells(row);
      const cell: string = cells[itemColumn] || "";

      if (cell.trim()) {
        items.push(cell);
      }
    }

    return items;
  }

  private static toTableCells(row: string): Array<string> {
    let trimmed: string = row.trim();

    if (trimmed.startsWith("|")) {
      trimmed = trimmed.slice(1);
    }

    if (trimmed.endsWith("|") && !trimmed.endsWith("\\|")) {
      trimmed = trimmed.slice(0, -1);
    }

    return trimmed.split(/(?<!\\)\|/).map((cell: string): string => {
      return cell.replace(/\\\|/g, "|").trim();
    });
  }

  private static sanitizeItem(
    rawText: string,
    maxLength: number,
  ): string | null {
    const boundedRaw: string =
      rawText.length > MAX_RAW_ITEM_CHARS
        ? rawText.slice(0, MAX_RAW_ITEM_CHARS)
        : rawText;
    let plain: string = PostmortemMemoryExtractor.toPlainText(boundedRaw);

    // Strip inline "(Owner: ..., due YYYY-MM-DD)" metadata so only the takeaway remains.
    plain = plain
      .replace(INLINE_OWNER_REGEX, "")
      .replace(INLINE_DUE_REGEX, "")
      .replace(/[ \t]*\(\s*\)$/, "")
      .replace(/[ \t,;-]+$/, "")
      .trim();

    if (!plain || PLACEHOLDER_REGEX.test(plain)) {
      return null;
    }

    const words: string = PostmortemMemoryExtractor.toWords(plain);

    if (!words || EMPTY_ITEM_WORDS.includes(words)) {
      return null;
    }

    const sanitized: string = PostmortemMemoryExtractor.sanitizeText(
      plain,
      maxLength,
    );

    if (sanitized.length < MIN_MEANINGFUL_CHARS) {
      return null;
    }

    return sanitized;
  }

  private static sanitizeText(text: string, maxLength: number): string {
    const withoutUrlCredentials: string = text.replace(
      URL_CREDENTIALS_REGEX,
      "$1[redacted-credentials]@",
    );
    const redacted: string = ToolResultSerializer.redactAndOmitEmbeddedData(
      withoutUrlCredentials,
    ).text;
    const stripped: string = PostmortemMemoryExtractor.stripControlChars(
      redacted.replace(BIDI_AND_CONTROL_REGEX, ""),
    );
    const oneLine: string = stripped.replace(/\s+/g, " ").trim();

    return PostmortemMemoryExtractor.capSingleLine(oneLine, maxLength);
  }

  private static capSingleLine(text: string, maxLength: number): string {
    const oneLine: string = text.replace(/\s+/g, " ").trim();

    if (oneLine.length <= maxLength) {
      return oneLine;
    }

    return PromptText.fitToLength(oneLine, maxLength).text;
  }

  // Strip ASCII control characters (0x00-0x1f, 0x7f) without a control-char regex.
  private static stripControlChars(text: string): string {
    let result: string = "";

    for (let i: number = 0; i < text.length; i++) {
      const code: number = text.charCodeAt(i);

      if (code === 0x09 || code === 0x0a || code === 0x0d) {
        result += " ";
        continue;
      }

      if (code < 0x20 || code === 0x7f) {
        continue;
      }

      result += text[i]!;
    }

    return result;
  }

  // Linear-time HTML comment stripping (avoids quadratic scans on unclosed <!--).
  private static stripHtmlComments(text: string): string {
    if (!text.includes("<!--")) {
      return text;
    }

    const parts: Array<string> = [];
    let index: number = 0;

    while (index < text.length) {
      const start: number = text.indexOf("<!--", index);

      if (start === -1) {
        parts.push(text.slice(index));
        break;
      }

      parts.push(text.slice(index, start));

      const end: number = text.indexOf("-->", start + 4);

      if (end === -1) {
        break;
      }

      index = end + 3;
    }

    return parts.join("");
  }

  private static toPlainText(markdown: string): string {
    return markdown
      .replace(/`([^`]*)`/g, "$1")
      .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
      .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
      .replace(/<[^>]+>/g, " ")
      .replace(/\*\*(.+?)\*\*/g, "$1")
      .replace(/(^|[^\p{L}\p{N}_])__(.+?)__(?![\p{L}\p{N}_])/gu, "$1$2")
      .replace(/\*(\S(?:.*?\S)?)\*/g, "$1")
      .replace(/(^|[^\p{L}\p{N}_])_(\S(?:.*?\S)?)_(?![\p{L}\p{N}_])/gu, "$1$2")
      .replace(/~~(.+?)~~/g, "$1")
      .replace(/[ \t]+/g, " ")
      .trim();
  }

  private static toWords(text: string): string {
    return PostmortemMemoryExtractor.toPlainText(text)
      .normalize("NFC")
      .toLowerCase()
      .replace(/[^\p{L}\p{N}\p{M}]+/gu, " ")
      .trim();
  }
}
