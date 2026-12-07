import { redactLogString, REDACTED } from "../../LogRedaction";
import ToolResultSerializer from "../Toolbox/Serializer";

/*
 * Sanitizes, redacts and bounds CI check annotations and job logs before they
 * are persisted on AIRun.taskContext or included in a coding-agent prompt.
 *
 * CI logs routinely carry ANSI color escape codes, GitLab collapsible section
 * markers, environment dumps, bearer tokens, cloud credentials and customer
 * emails/IPs. This module strips terminal noise, scrubs secrets/PII across the
 * whole bounded window BEFORE taking the tail so no credential can be split
 * across a truncation boundary, and enforces strict line and character caps.
 */

export const DEFAULT_CI_LOG_MAX_RAW_CHARS: number = 65_536;
export const DEFAULT_CI_LOG_TAIL_MAX_CHARS: number = 8_000;
export const DEFAULT_CI_LOG_TAIL_MAX_LINES: number = 150;
export const DEFAULT_CI_FAILURE_SUMMARY_MAX_CHARS: number = 12_000;

export const CI_LOG_TRUNCATION_BANNER: string =
  "… [earlier log lines truncated]";

/*
 * ANSI CSI, OSC, and single-character ESC sequences commonly emitted by CI
 * runners (GitHub Actions, GitLab Runner, Jest, ESLint, TypeScript).
 */
const ESC: string = String.fromCharCode(0x1b);
const BEL: string = String.fromCharCode(0x07);

const ANSI_OSC_PATTERN: RegExp = new RegExp(
  `${ESC}\\][^${BEL}${ESC}]*(?:${BEL}|${ESC}\\\\)`,
  "g",
);
const ANSI_CSI_PATTERN: RegExp = new RegExp(`${ESC}\\[[0-?]*[ -/]*[@-~]`, "g");
const ANSI_SINGLE_ESC_PATTERN: RegExp = new RegExp(`${ESC}[@-Z\\\\-_]`, "g");

// GitLab Runner section markers: section_start:1700000000:step_script\r
const GITLAB_SECTION_MARKER_PATTERN: RegExp =
  /section_(?:start|end):\d+:[A-Za-z0-9_.-]+(?:\[[^\]]*\])?/g;

// Strips ASCII control characters except \t (0x09), \n (0x0A), and \r (0x0D).
function stripControlCharacters(text: string): string {
  let result: string = "";

  for (let index: number = 0; index < text.length; index++) {
    const code: number = text.charCodeAt(index);

    if (
      (code < 0x20 && code !== 0x09 && code !== 0x0a && code !== 0x0d) ||
      code === 0x7f
    ) {
      continue;
    }

    result += text[index]!;
  }

  return result;
}

/*
 * Additional CI-common secret patterns beyond LogRedaction and
 * ToolResultSerializer (GitLab PAT/job/runner/deploy tokens, npm, PyPI,
 * Stripe/OpenAI/Anthropic sk-* tokens).
 */
const EXTRA_CI_SECRET_PATTERNS: ReadonlyArray<{
  regex: RegExp;
  replacement: string;
}> = [
  {
    regex: /\b(?:glpat|gldt|glrt|glcbt|glsoat|gloas)-[A-Za-z0-9_-]{12,}\b/g,
    replacement: REDACTED,
  },
  {
    regex: /\b(?:sk-(?:proj-|ant-|live-|test-)?)[A-Za-z0-9_-]{16,}\b/g,
    replacement: REDACTED,
  },
  {
    regex: /\bnpm_[A-Za-z0-9]{20,}\b/g,
    replacement: REDACTED,
  },
  {
    regex: /\bpypi-[A-Za-z0-9_-]{20,}\b/g,
    replacement: REDACTED,
  },
];

/*
 * An orphan PEM private key footer left behind if an earlier raw-byte cap cut
 * off the matching BEGIN header. Anything up through that END line may be raw
 * base64 key material and must be scrubbed.
 */
const ORPHAN_PRIVATE_KEY_END_PATTERN: RegExp =
  /-----END [A-Z0-9 ]*PRIVATE KEY-----/;

export interface RedactedLogTailResult {
  text: string;
  truncated: boolean;
}

export interface CiFailureSection {
  title: string;
  body: string;
}

export default class CiFailureLogSanitizer {
  // Removes ANSI escape codes, GitLab section markers and control bytes.
  public static stripAnsiAndControlSequences(text: string): string {
    if (!text) {
      return "";
    }

    return stripControlCharacters(
      text
        .replace(ANSI_OSC_PATTERN, "")
        .replace(ANSI_CSI_PATTERN, "")
        .replace(ANSI_SINGLE_ESC_PATTERN, "")
        .replace(GITLAB_SECTION_MARKER_PATTERN, "")
        .replace(/\r\n/g, "\n")
        .replace(/\r/g, "\n"),
    );
  }

  /*
   * Scrubs secrets and PII from CI text using both LogRedaction and
   * ToolResultSerializer, plus CI-specific token prefixes and orphan PEM tails.
   */
  public static redactText(text: string): string {
    if (!text) {
      return "";
    }

    let cleaned: string =
      CiFailureLogSanitizer.stripAnsiAndControlSequences(text);

    cleaned = CiFailureLogSanitizer.scrubOrphanPrivateKeyTail(cleaned);
    cleaned = redactLogString(cleaned);

    for (const pattern of EXTRA_CI_SECRET_PATTERNS) {
      pattern.regex.lastIndex = 0;
      cleaned = cleaned.replace(pattern.regex, pattern.replacement);
    }

    cleaned = ToolResultSerializer.redactAndOmitEmbeddedData(cleaned).text;

    return cleaned;
  }

  /*
   * Extracts a bounded, redacted tail from a raw CI job log.
   *
   * Ordering is deliberate:
   *  1. Bound raw input to the trailing `maxRawChars` aligned to a line start
   *     so multi-megabyte logs never stall redaction.
   *  2. Redact the entire bounded slice BEFORE final tail truncation so a
   *     secret cannot be split across a character boundary and survive.
   *  3. Keep the trailing `maxLines` lines and `maxChars` characters, noting
   *     when earlier output was omitted.
   */
  public static extractRedactedLogTail(
    rawLog: string,
    options?: {
      maxChars?: number | undefined;
      maxLines?: number | undefined;
      maxRawChars?: number | undefined;
    },
  ): RedactedLogTailResult {
    if (!rawLog) {
      return { text: "", truncated: false };
    }

    const maxChars: number = Math.max(
      200,
      options?.maxChars ?? DEFAULT_CI_LOG_TAIL_MAX_CHARS,
    );
    const maxLines: number = Math.max(
      1,
      options?.maxLines ?? DEFAULT_CI_LOG_TAIL_MAX_LINES,
    );
    const maxRawChars: number = Math.max(
      maxChars,
      options?.maxRawChars ?? DEFAULT_CI_LOG_MAX_RAW_CHARS,
    );

    let truncated: boolean = false;
    let working: string = rawLog;

    if (working.length > maxRawChars) {
      truncated = true;
      working = working.slice(working.length - maxRawChars);
      const firstNewline: number = working.indexOf("\n");

      if (firstNewline >= 0 && firstNewline < working.length - 1) {
        working = working.slice(firstNewline + 1);
      }
    }

    const redacted: string = CiFailureLogSanitizer.redactText(working).trim();

    if (!redacted) {
      return { text: "", truncated: false };
    }

    let lines: Array<string> = redacted.split("\n");

    if (lines.length > maxLines) {
      truncated = true;
      lines = lines.slice(lines.length - maxLines);
    }

    const bannerPrefix: string = `${CI_LOG_TRUNCATION_BANNER}\n`;
    const budget: number = truncated
      ? Math.max(100, maxChars - bannerPrefix.length)
      : maxChars;

    let joined: string = lines.join("\n");

    if (joined.length > budget) {
      truncated = true;
      const tailBudget: number = Math.max(100, maxChars - bannerPrefix.length);
      const keptLines: Array<string> = [];
      let totalLength: number = 0;

      for (let index: number = lines.length - 1; index >= 0; index--) {
        const line: string = lines[index]!;
        const addedLength: number =
          keptLines.length === 0 ? line.length : line.length + 1;

        if (totalLength + addedLength > tailBudget) {
          if (keptLines.length === 0) {
            keptLines.unshift(line.slice(line.length - tailBudget));
          }

          break;
        }

        keptLines.unshift(line);
        totalLength += addedLength;
      }

      joined = keptLines.join("\n");
    }

    if (!truncated) {
      return { text: joined, truncated: false };
    }

    return {
      text: `${bannerPrefix}${joined}`,
      truncated: true,
    };
  }

  /*
   * Renders one or more failing check/job sections into a single bounded,
   * redacted markdown summary suitable for AIRun.taskContext and prompts.
   */
  public static formatFailureSummary(
    sections: ReadonlyArray<CiFailureSection>,
    maxChars: number = DEFAULT_CI_FAILURE_SUMMARY_MAX_CHARS,
  ): string {
    const cap: number = Math.max(200, maxChars);
    const renderedParts: Array<string> = [];
    let currentLength: number = 0;

    for (const section of sections) {
      const title: string = CiFailureLogSanitizer.redactText(
        section.title,
      ).trim();
      const body: string = CiFailureLogSanitizer.redactText(
        section.body,
      ).trim();

      if (!title && !body) {
        continue;
      }

      const block: string = title
        ? body
          ? `### ${title}\n${body}`
          : `### ${title}`
        : body;

      const separatorLength: number = renderedParts.length > 0 ? 2 : 0;

      if (currentLength + separatorLength + block.length <= cap) {
        renderedParts.push(block);
        currentLength += separatorLength + block.length;
        continue;
      }

      const remaining: number = cap - currentLength - separatorLength;
      const ellipsis: string = "\n… [truncated]";

      if (remaining > ellipsis.length + 20) {
        renderedParts.push(
          `${block.slice(0, remaining - ellipsis.length)}${ellipsis}`,
        );
      }

      break;
    }

    return renderedParts.join("\n\n");
  }

  private static scrubOrphanPrivateKeyTail(text: string): string {
    const endMatch: RegExpExecArray | null =
      ORPHAN_PRIVATE_KEY_END_PATTERN.exec(text);

    if (!endMatch) {
      return text;
    }

    const beforeEnd: string = text.slice(0, endMatch.index);

    if (beforeEnd.includes("-----BEGIN ")) {
      return text;
    }

    return `${REDACTED}${text.slice(endMatch.index + endMatch[0].length)}`;
  }
}
