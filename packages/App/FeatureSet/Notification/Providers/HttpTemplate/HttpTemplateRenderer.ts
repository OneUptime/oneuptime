import BadDataException from "Common/Types/Exception/BadDataException";
import LinearRegExp from "Common/Utils/LinearRegExp/LinearRegExp";
import {
  describePatternProblem,
  getLinearRegExp,
} from "Common/Utils/LinearRegExp/PatternCache";
import { PatternWorkLimitError } from "Common/Utils/LinearRegExp/PatternProblem";

export type HttpTemplateEscapeMode = "json" | "form" | "query" | "xml" | "raw";

export interface HttpTemplateVariables {
  to: string;
  toDigits: string;
  message: string;
  from: string;
  id: string;
  language: string;
  isSensitive: string;
  projectId: string;
  projectName: string;
  acknowledgeUrl: string;
  escalateUrl: string;
  resolveUrl: string;
  statusCallbackUrl: string;
  username: string;
  password: string;
  authToken: string;
  clientId?: string | undefined;
  clientSecret?: string | undefined;
  scope?: string | undefined;
}

const PLACEHOLDER_PATTERN: RegExp =
  /\{\{\s*([a-zA-Z0-9_]+)(?:\s*\|\s*(json|form|query|url|xml|raw))?\s*\}\}/g;
const HEADER_NEWLINE_PATTERN: RegExp = /[\r\n]+/g;
const NON_DIGIT_PATTERN: RegExp = /\D+/g;
const BRACKET_INDEX_PATTERN: RegExp = /\[(\d+)\]/g;

export function stripToDigits(phone: string): string {
  return (phone || "").replace(NON_DIGIT_PATTERN, "");
}

export function escapeForTemplateMode(
  value: string,
  mode: HttpTemplateEscapeMode,
): string {
  const raw: string = value ?? "";

  switch (mode) {
    case "json": {
      // Produces the exact interior of a JSON string literal without surrounding quotes.
      return JSON.stringify(raw).slice(1, -1);
    }
    case "form":
    case "query": {
      return encodeURIComponent(raw);
    }
    case "xml": {
      return raw
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/"/g, "&quot;")
        .replace(/'/g, "&apos;");
    }
    case "raw":
    default:
      return raw;
  }
}

export function inferEscapeModeFromContentType(
  contentType: string | undefined,
): HttpTemplateEscapeMode {
  const normalized: string = (contentType || "")
    .split(";")[0]!
    .trim()
    .toLowerCase();

  if (normalized === "application/json" || normalized.endsWith("+json")) {
    return "json";
  }

  if (normalized === "application/x-www-form-urlencoded") {
    return "form";
  }

  if (
    normalized === "application/xml" ||
    normalized === "text/xml" ||
    normalized.endsWith("+xml")
  ) {
    return "xml";
  }

  return "raw";
}

export function renderTemplate(
  template: string,
  vars: HttpTemplateVariables,
  defaultMode: HttpTemplateEscapeMode,
): string {
  const lookup: Record<string, string> = vars as unknown as Record<
    string,
    string
  >;

  return template.replace(
    PLACEHOLDER_PATTERN,
    (match: string, key: string, explicitFilter?: string): string => {
      if (!Object.prototype.hasOwnProperty.call(lookup, key)) {
        return match;
      }

      const rawValue: string = lookup[key] ?? "";
      let mode: HttpTemplateEscapeMode = defaultMode;

      if (explicitFilter) {
        mode =
          explicitFilter === "url"
            ? "query"
            : (explicitFilter as HttpTemplateEscapeMode);
      }

      return escapeForTemplateMode(rawValue, mode);
    },
  );
}

export function renderHeaderValue(
  template: string,
  vars: HttpTemplateVariables,
): string {
  const rendered: string = renderTemplate(template, vars, "raw");
  // Prevent CRLF HTTP header injection when alert text or config values flow into headers.
  return rendered.replace(HEADER_NEWLINE_PATTERN, " ").trim();
}

export function extractJsonPath(
  bodyText: string,
  dotPath?: string | undefined,
): string | undefined {
  const trimmed: string = (bodyText || "").trim();

  if (!trimmed) {
    return undefined;
  }

  let parsed: unknown;

  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return undefined;
  }

  if (dotPath && dotPath.trim()) {
    const resolved: unknown = walkJsonPath(parsed, dotPath.trim());
    return stringifyScalar(resolved);
  }

  return extractDefaultProviderId(parsed);
}

function walkJsonPath(root: unknown, dotPath: string): unknown {
  const normalized: string = dotPath.replace(BRACKET_INDEX_PATTERN, ".$1");
  const segments: Array<string> = normalized
    .split(".")
    .map((s: string): string => {
      return s.trim();
    })
    .filter((s: string): boolean => {
      return s.length > 0;
    });

  let current: unknown = root;

  for (const segment of segments) {
    if (current === null || current === undefined) {
      return undefined;
    }

    if (Array.isArray(current)) {
      const idx: number = Number(segment);

      if (!Number.isInteger(idx) || idx < 0 || idx >= current.length) {
        return undefined;
      }

      current = current[idx];
      continue;
    }

    if (typeof current === "object") {
      current = (current as Record<string, unknown>)[segment];
      continue;
    }

    return undefined;
  }

  return current;
}

function stringifyScalar(value: unknown): string | undefined {
  if (typeof value === "string" && value.trim().length > 0) {
    return value.trim();
  }

  if (typeof value === "number" && Number.isFinite(value)) {
    return String(value);
  }

  return undefined;
}

function extractDefaultProviderId(parsed: unknown): string | undefined {
  const candidatePaths: Array<string> = [
    "0.id",
    "0.message_id",
    "id",
    "message_id",
    "messageId",
    "sms_id",
    "data.id",
    "data.message_id",
    "data.sms_id",
    "data.0.id",
    "result.id",
  ];

  for (const path of candidatePaths) {
    const value: string | undefined = stringifyScalar(
      walkJsonPath(parsed, path),
    );

    if (value) {
      return value;
    }
  }

  return undefined;
}

/*
 * Whether a gateway's answer reads as sent, by the pattern the project
 * wrote, run on the linear-time matcher (Common/Utils/LinearRegExp): the
 * project writes the pattern and the gateway the answer, and on the
 * engine's own matcher a pattern that backtracks could hold the
 * notification worker on one answer for a time out of all proportion to
 * the answer's length (PatternsAProjectWritesGuard).
 */
export function matchesSuccessBodyPattern(
  bodyText: string,
  pattern: string,
): boolean {
  let regex: LinearRegExp;

  try {
    regex = getLinearRegExp(pattern);
  } catch (err: unknown) {
    const problem: string | null = describePatternProblem(err);
    const msg: string =
      problem !== null
        ? `this pattern ${problem}`
        : err instanceof Error
          ? err.message
          : String(err);
    throw new BadDataException(
      `HTTP Template: Invalid successBodyPattern regular expression (${msg}).`,
    ).asUserError();
  }

  try {
    return regex.test(bodyText || "");
  } catch (err: unknown) {
    if (err instanceof PatternWorkLimitError) {
      throw new BadDataException(
        "HTTP Template: The gateway's answer could not be checked against the successBodyPattern within the work a check may take. Write a simpler successBodyPattern.",
      ).asUserError();
    }

    throw err;
  }
}
