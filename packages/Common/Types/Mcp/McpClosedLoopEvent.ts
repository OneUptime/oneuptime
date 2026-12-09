import { replacePrivateKeyBlocks } from "../../Utils/PrivateKeyBlocks";
import {
  getSecretTextPattern,
  getStatementSecretPatterns,
} from "../../Server/Utils/SecretPatternRules";

/*
 * Closed-loop MCP event types emitted over SSE (`GET /mcp/events`) and signed
 * outbound agent event webhooks (`POST /mcp/webhooks`) so external coding
 * agents and IDEs can wake up immediately when production regressions, CI
 * failures, or code-fault insights fire.
 *
 * Pure schema, validation, filter matching, private-record redaction, secret
 * scrubbing, and SSE wire framing live here with zero IO dependencies. The
 * one module it reads from Common/Server, SecretPatternRules, is data alone:
 * the patterns of SecretPatterns.json, which secret scrubbing shares with
 * the support bundles and Admin Health (#13408).
 */

export type McpClosedLoopEventType =
  | "fix.regressed"
  | "fix.verified"
  | "pr.ci_failed"
  | "deploy.regressed"
  | "insight.code_fault";

export const MCP_CLOSED_LOOP_EVENT_TYPES: ReadonlyArray<McpClosedLoopEventType> =
  [
    "fix.regressed",
    "fix.verified",
    "pr.ci_failed",
    "deploy.regressed",
    "insight.code_fault",
  ];

const EVENT_TYPE_SET: ReadonlySet<string> = new Set<string>(
  MCP_CLOSED_LOOP_EVENT_TYPES,
);

export type McpClosedLoopEventSeverity =
  | "critical"
  | "high"
  | "medium"
  | "low"
  | "info";

export const MCP_CLOSED_LOOP_EVENT_SEVERITIES: ReadonlyArray<McpClosedLoopEventSeverity> =
  ["critical", "high", "medium", "low", "info"];

export interface McpClosedLoopEvent {
  eventId: string;
  type: McpClosedLoopEventType;
  timestamp: string;
  projectId: string;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  codeRepositoryId?: string | undefined;
  repositoryFullName?: string | undefined;
  pullRequestNumber?: number | undefined;
  pullRequestUrl?: string | undefined;
  severity?: McpClosedLoopEventSeverity | undefined;
  summary: string;
  details: Record<string, unknown>;
  deepLinkUrl: string;
  isPrivateRecord: boolean;
}

export interface McpEventFilter {
  eventTypes?: Array<McpClosedLoopEventType> | undefined;
  serviceIds?: Array<string> | undefined;
  codeRepositoryIds?: Array<string> | undefined;
}

export interface AgentEventWebhookSubscription {
  id: string;
  projectId: string;
  url: string;
  secret: string;
  eventTypes: Array<McpClosedLoopEventType>;
  serviceIds?: Array<string> | undefined;
  codeRepositoryIds?: Array<string> | undefined;
  enabled: boolean;
  createdAt: string;
}

export interface PublicAgentEventWebhookSubscription {
  id: string;
  projectId: string;
  url: string;
  eventTypes: Array<McpClosedLoopEventType>;
  serviceIds?: Array<string> | undefined;
  codeRepositoryIds?: Array<string> | undefined;
  enabled: boolean;
  createdAt: string;
  hasSecret: boolean;
}

export interface McpEventFilterQueryInput {
  types?: unknown;
  eventTypes?: unknown;
  serviceId?: unknown;
  serviceIds?: unknown;
  repositoryId?: unknown;
  codeRepositoryId?: unknown;
  codeRepositoryIds?: unknown;
}

export interface ValidatedWebhookSubscriptionInput {
  url: string;
  secret?: string | undefined;
  eventTypes: Array<McpClosedLoopEventType>;
  serviceIds?: Array<string> | undefined;
  codeRepositoryIds?: Array<string> | undefined;
  enabled: boolean;
}

export const MCP_EVENT_REDACTED_PLACEHOLDER: string = "[REDACTED]";
export const MAX_MCP_EVENT_SUMMARY_LENGTH: number = 500;
export const MAX_MCP_EVENT_DETAIL_STRING_LENGTH: number = 2_000;
export const MAX_MCP_EVENT_DETAILS_BYTES: number = 16 * 1024;
export const MAX_MCP_EVENT_FILTER_IDS: number = 50;
export const MAX_MCP_WEBHOOK_URL_LENGTH: number = 2_048;
export const MIN_MCP_WEBHOOK_SECRET_LENGTH: number = 16;
export const MAX_MCP_WEBHOOK_SECRET_LENGTH: number = 256;

const MAX_IDENTIFIER_LENGTH: number = 128;
const MAX_SCRUB_DEPTH: number = 8;
const SAFE_IDENTIFIER_REGEX: RegExp = /^[A-Za-z0-9._:@/-]{1,128}$/;

/*
 * Structural keys allowed to survive in `details` when `isPrivateRecord` is
 * true. Allowlisting prevents sensitive descriptions, exception messages, stack
 * traces, raw logs, and markdown summaries from leaking on private records.
 */
const PRIVATE_RECORD_ALLOWED_DETAIL_KEYS: ReadonlySet<string> = new Set<string>(
  [
    "insightId",
    "aiRunId",
    "pullRequestRecordId",
    "changeId",
    "attemptNumber",
    "maxAttempts",
    "productionStatus",
    "insightType",
    "classification",
    "verdict",
    "occurrenceCount",
    "redacted",
  ],
);

const PRIVATE_RECORD_SUMMARY_BY_TYPE: Readonly<
  Record<McpClosedLoopEventType, string>
> = {
  "fix.regressed":
    "A deployed fix regressed in production. View details in OneUptime.",
  "fix.verified":
    "A deployed fix was verified in production. View details in OneUptime.",
  "pr.ci_failed":
    "CI checks failed on a pull request. View details in OneUptime.",
  "deploy.regressed":
    "A post-deploy regression was detected in production. View details in OneUptime.",
  "insight.code_fault":
    "A code-fault AI insight was detected. View details in OneUptime.",
};

const SENSITIVE_KEY_FRAGMENTS: ReadonlyArray<string> = [
  "password",
  "passwd",
  "passphrase",
  "secret",
  "token",
  "credential",
  "authorization",
  "cookie",
  "apikey",
  "privatekey",
  "accesskey",
  "accountkey",
  "secretkey",
  "signingkey",
  "encryptionkey",
  "signature",
  "jwt",
  "bearer",
  "sessionid",
  "connectionstring",
  "connectionuri",
  "dsn",
  "sslkey",
  "clusterkey",
  "agentkey",
  "runnerkey",
  "probekey",
  "ingestionkey",
  "licensekey",
];

const NON_SENSITIVE_KEY_EXACT: ReadonlySet<string> = new Set<string>([
  "tokencount",
  "tokensused",
  "totaltokens",
  "inputtokens",
  "outputtokens",
  "maxtokens",
  "tokentype",
  "hassecret",
  "signatureversion",
  "signaturemethod",
]);

const TEXT_SECRET_KEY_WORDS: string =
  "password|passwd|passphrase|secret|token|credential|credentials|authorization|cookie|api[_-]?key|private[_-]?key|access[_-]?key|account[_-]?key|secret[_-]?key|signing[_-]?key|connection[_-]?string|dsn|cluster[_-]?key|agent[_-]?key|runner[_-]?key|probe[_-]?key|ingestion[_-]?key|license[_-]?key";

/*
 * SecretPatterns.json's rules for a secret where a SQL statement writes it
 * - a ClickHouse user's password, an S3 call's secret access key and
 * session token, an Azure storage account's key, the password of mysql(),
 * postgresql(), mongodb(), redis() and remote() and of their table and
 * database engines - and for the key of an Azure connection string: the
 * rules the support bundles and Admin Health hide them with (#13408). An
 * event's summary or details can quote a failed query. The statement rules
 * run first, as the App runs them, each value replaced inside its quotes;
 * the connection string's rule runs last (scrubSecretsFromText says why).
 *
 * The rest of what this file hides stays its own:
 *
 *   - the shared keyword rules (credentialSetting and the like) hide the
 *     word after "password", "secret" or "token" and a space, as SQL writes
 *     a value, so an event's sentence - "the token is invalid" - would lose
 *     the words the agent reading it needs. TEXT_SCRUB_PATTERNS hides a
 *     value after "=" or ":", or in quotes, after a key's name instead;
 *   - its token rules find more kinds than the shared ones: an AWS key id
 *     of any prefix (ASIA and the like), GitHub, Slack, OpenAI and
 *     OneUptime tokens, and a private key's PEM block.
 */
const SHARED_STATEMENT_SECRET_PATTERNS: ReadonlyArray<RegExp> =
  getStatementSecretPatterns();
const SHARED_CONNECTION_STRING_KEY_PATTERN: RegExp = getSecretTextPattern(
  "azureConnectionStringKey",
);

const BOUNDED_KEY_PART: string = "[A-Za-z0-9_.-]{0,32}";

const TEXT_SCRUB_PATTERNS: ReadonlyArray<{
  regex: RegExp;
  replacement: string;
}> = [
  {
    regex:
      /\b(Bearer|Basic|Token)\s+(?=[A-Za-z0-9._~+/=-]*[0-9._~+/=-])[A-Za-z0-9._~+/=-]{8,}/gi,
    replacement: `$1 ${MCP_EVENT_REDACTED_PLACEHOLDER}`,
  },
  {
    regex: new RegExp(
      `"(${BOUNDED_KEY_PART}(?:${TEXT_SECRET_KEY_WORDS})${BOUNDED_KEY_PART})"(\\s*:\\s*)"(?:[^"\\\\]|\\\\.)*"`,
      "gi",
    ),
    replacement: `"$1"$2"${MCP_EVENT_REDACTED_PLACEHOLDER}"`,
  },
  {
    regex: new RegExp(
      `\\b(${BOUNDED_KEY_PART}(?:${TEXT_SECRET_KEY_WORDS})${BOUNDED_KEY_PART})(\\s*[=:]\\s*)(?:"[^"]*"|'[^']*'|(?:Bearer|Basic|Token)\\s+[^\\s,;&)\\]}"']+|[^\\s,;&)\\]}"']+)`,
      "gi",
    ),
    replacement: `$1$2${MCP_EVENT_REDACTED_PLACEHOLDER}`,
  },
  {
    regex:
      /\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b|\bgithub_pat_[A-Za-z0-9_]{20,}\b/g,
    replacement: MCP_EVENT_REDACTED_PLACEHOLDER,
  },
  {
    regex: /\b(?:AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|ASCA)[0-9A-Z]{16}\b/g,
    replacement: MCP_EVENT_REDACTED_PLACEHOLDER,
  },
  {
    regex: /\bAIza[0-9A-Za-z_-]{35}\b/g,
    replacement: MCP_EVENT_REDACTED_PLACEHOLDER,
  },
  {
    regex: /\bxox[abeprs]-[A-Za-z0-9-]{8,}/gi,
    replacement: MCP_EVENT_REDACTED_PLACEHOLDER,
  },
  {
    regex: /\bxapp-[A-Za-z0-9-]{8,}/gi,
    replacement: MCP_EVENT_REDACTED_PLACEHOLDER,
  },
  {
    regex: /\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}\b/g,
    replacement: MCP_EVENT_REDACTED_PLACEHOLDER,
  },
  {
    regex: /\boumcp_(?:at|rt|ac|cs)_[A-Za-z0-9_-]{16,}\b/g,
    replacement: MCP_EVENT_REDACTED_PLACEHOLDER,
  },
  {
    regex:
      /\b(ouca_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}_)[0-9a-f]{64}\b/gi,
    replacement: `$1${MCP_EVENT_REDACTED_PLACEHOLDER}`,
  },
  {
    /*
     * A JWT, looked for once per run of the characters it is made of: at the
     * first place in the run one may begin (the run's start, or just after a
     * "-" in it, where the word boundary allowed one), with the text of the
     * run before that place put back ($1). Tried from every word boundary,
     * a long run of those characters was read again from each "eyJ" in it,
     * in time that grew with the square of the text's length
     * (TokenPatternsGuard; LogRedaction says how this redacts the same
     * tokens).
     */
    regex:
      /(?<![A-Za-z0-9_-])(?=((?:[A-Za-z0-9_-]*?-)??)eyJ)\1eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\b/g,
    replacement: `$1${MCP_EVENT_REDACTED_PLACEHOLDER}`,
  },
  {
    regex: /\b([a-z][a-z0-9+.-]{0,31}:\/\/)([^\s/:@]+):[^\s/@]+@/gi,
    replacement: `$1$2:${MCP_EVENT_REDACTED_PLACEHOLDER}@`,
  },
];

function normalizeKeyForSensitivity(key: string): string {
  return key.toLowerCase().replace(/[^a-z0-9]/g, "");
}

function isSensitiveDetailKey(key: string): boolean {
  const normalized: string = normalizeKeyForSensitivity(key);

  if (!normalized || NON_SENSITIVE_KEY_EXACT.has(normalized)) {
    return false;
  }

  return SENSITIVE_KEY_FRAGMENTS.some((fragment: string): boolean => {
    return normalized.includes(fragment);
  });
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function normalizeIdentifier(value: string): string {
  return value.trim().toLowerCase();
}

function truncateString(value: string, maxLength: number): string {
  if (value.length <= maxLength) {
    return value;
  }

  return `${value.slice(0, Math.max(0, maxLength - 3))}...`;
}

function isControlCharCode(code: number): boolean {
  return (code <= 31 && code !== 9) || code === 127;
}

function hasControlChars(value: string): boolean {
  for (let i: number = 0; i < value.length; i++) {
    const code: number = value.charCodeAt(i);
    if (code <= 31 || code === 127) {
      return true;
    }
  }
  return false;
}

function stripControlChars(value: string): string {
  let result: string = "";
  for (let i: number = 0; i < value.length; i++) {
    const code: number = value.charCodeAt(i);
    result += isControlCharCode(code) ? " " : value.charAt(i);
  }
  return result;
}

function parseQueryStringList(raw: unknown): Array<string> {
  if (raw === undefined || raw === null) {
    return [];
  }

  const values: Array<unknown> = Array.isArray(raw) ? raw : [raw];
  const result: Array<string> = [];

  for (const entry of values) {
    if (typeof entry !== "string") {
      continue;
    }

    for (const part of entry.split(",")) {
      const trimmed: string = part.trim();

      if (trimmed) {
        result.push(trimmed);
      }
    }
  }

  return result;
}

export function isValidMcpClosedLoopEventType(
  value: unknown,
): value is McpClosedLoopEventType {
  return typeof value === "string" && EVENT_TYPE_SET.has(value);
}

export function normalizeMcpEventSeverity(
  value: unknown,
): McpClosedLoopEventSeverity | undefined {
  if (typeof value !== "string") {
    return undefined;
  }

  const normalized: string = value.trim().toLowerCase();

  switch (normalized) {
    case "critical":
      return "critical";
    case "high":
      return "high";
    case "medium":
      return "medium";
    case "low":
      return "low";
    case "info":
    case "informational":
      return "info";
    default:
      return undefined;
  }
}

export function validateMcpClosedLoopEvent(
  input: unknown,
):
  | { valid: true; event: McpClosedLoopEvent }
  | { valid: false; errors: Array<string> } {
  if (!isPlainRecord(input)) {
    return {
      valid: false,
      errors: ["Event must be a JSON object."],
    };
  }

  const errors: Array<string> = [];

  const eventId: string =
    typeof input["eventId"] === "string" ? input["eventId"].trim() : "";
  if (!eventId || eventId.length > MAX_IDENTIFIER_LENGTH) {
    errors.push("eventId must be a non-empty string up to 128 characters.");
  }

  const rawType: unknown = input["type"];
  if (!isValidMcpClosedLoopEventType(rawType)) {
    errors.push(
      `type must be one of: ${MCP_CLOSED_LOOP_EVENT_TYPES.join(", ")}.`,
    );
  }

  const timestamp: string =
    typeof input["timestamp"] === "string" ? input["timestamp"].trim() : "";
  if (!timestamp || Number.isNaN(Date.parse(timestamp))) {
    errors.push("timestamp must be a valid ISO-8601 date string.");
  }

  const projectId: string =
    typeof input["projectId"] === "string" ? input["projectId"].trim() : "";
  if (!projectId || projectId.length > MAX_IDENTIFIER_LENGTH) {
    errors.push("projectId must be a non-empty string.");
  }

  const summary: string =
    typeof input["summary"] === "string" ? input["summary"].trim() : "";
  if (!summary) {
    errors.push("summary must be a non-empty string.");
  }

  const rawDetails: unknown = input["details"];
  if (!isPlainRecord(rawDetails)) {
    errors.push("details must be a plain object.");
  }

  const deepLinkUrl: string =
    typeof input["deepLinkUrl"] === "string" ? input["deepLinkUrl"].trim() : "";
  if (typeof input["deepLinkUrl"] !== "string") {
    errors.push("deepLinkUrl must be a string.");
  }

  if (typeof input["isPrivateRecord"] !== "boolean") {
    errors.push("isPrivateRecord must be a boolean.");
  }

  const pullRequestNumber: unknown = input["pullRequestNumber"];
  if (
    pullRequestNumber !== undefined &&
    (typeof pullRequestNumber !== "number" ||
      !Number.isSafeInteger(pullRequestNumber) ||
      pullRequestNumber <= 0)
  ) {
    errors.push("pullRequestNumber must be a positive integer when provided.");
  }

  const rawSeverity: unknown = input["severity"];
  const severity: McpClosedLoopEventSeverity | undefined =
    rawSeverity === undefined
      ? undefined
      : normalizeMcpEventSeverity(rawSeverity);

  if (rawSeverity !== undefined && !severity) {
    errors.push(
      `severity must be one of: ${MCP_CLOSED_LOOP_EVENT_SEVERITIES.join(", ")}.`,
    );
  }

  if (errors.length > 0) {
    return { valid: false, errors };
  }

  const optionalString: (key: string) => string | undefined = (
    key: string,
  ): string | undefined => {
    const val: unknown = input[key];
    if (typeof val !== "string") {
      return undefined;
    }
    const trimmed: string = val.trim();
    return trimmed ? trimmed : undefined;
  };

  const serviceId: string | undefined = optionalString("serviceId");
  const serviceName: string | undefined = optionalString("serviceName");
  const codeRepositoryId: string | undefined =
    optionalString("codeRepositoryId");
  const repositoryFullName: string | undefined =
    optionalString("repositoryFullName");
  const pullRequestUrl: string | undefined = optionalString("pullRequestUrl");

  const event: McpClosedLoopEvent = {
    eventId,
    type: rawType as McpClosedLoopEventType,
    timestamp,
    projectId,
    ...(serviceId ? { serviceId } : {}),
    ...(serviceName ? { serviceName } : {}),
    ...(codeRepositoryId ? { codeRepositoryId } : {}),
    ...(repositoryFullName ? { repositoryFullName } : {}),
    ...(typeof pullRequestNumber === "number" ? { pullRequestNumber } : {}),
    ...(pullRequestUrl ? { pullRequestUrl } : {}),
    ...(severity ? { severity } : {}),
    summary,
    details: rawDetails as Record<string, unknown>,
    deepLinkUrl,
    isPrivateRecord: input["isPrivateRecord"] as boolean,
  };

  return { valid: true, event };
}

export function parseMcpEventFilterQuery(
  query: McpEventFilterQueryInput,
): { valid: true; filter: McpEventFilter } | { valid: false; error: string } {
  const rawTypes: Array<string> = [
    ...parseQueryStringList(query.types),
    ...parseQueryStringList(query.eventTypes),
  ];

  const eventTypes: Array<McpClosedLoopEventType> = [];
  const invalidTypes: Array<string> = [];

  for (const item of rawTypes) {
    if (isValidMcpClosedLoopEventType(item)) {
      if (!eventTypes.includes(item)) {
        eventTypes.push(item);
      }
    } else if (!invalidTypes.includes(item)) {
      invalidTypes.push(item);
    }
  }

  if (invalidTypes.length > 0) {
    return {
      valid: false,
      error: `Unknown MCP event type(s): ${invalidTypes.join(", ")}. Valid event types are: ${MCP_CLOSED_LOOP_EVENT_TYPES.join(", ")}.`,
    };
  }

  const rawServiceIds: Array<string> = Array.from(
    new Set<string>([
      ...parseQueryStringList(query.serviceId),
      ...parseQueryStringList(query.serviceIds),
    ]),
  );

  if (rawServiceIds.length > MAX_MCP_EVENT_FILTER_IDS) {
    return {
      valid: false,
      error: `At most ${MAX_MCP_EVENT_FILTER_IDS} serviceId values may be specified.`,
    };
  }

  for (const id of rawServiceIds) {
    if (!SAFE_IDENTIFIER_REGEX.test(id)) {
      return {
        valid: false,
        error: `Invalid serviceId filter value: "${truncateString(id, 40)}".`,
      };
    }
  }

  const rawRepoIds: Array<string> = Array.from(
    new Set<string>([
      ...parseQueryStringList(query.repositoryId),
      ...parseQueryStringList(query.codeRepositoryId),
      ...parseQueryStringList(query.codeRepositoryIds),
    ]),
  );

  if (rawRepoIds.length > MAX_MCP_EVENT_FILTER_IDS) {
    return {
      valid: false,
      error: `At most ${MAX_MCP_EVENT_FILTER_IDS} repositoryId values may be specified.`,
    };
  }

  for (const id of rawRepoIds) {
    if (!SAFE_IDENTIFIER_REGEX.test(id)) {
      return {
        valid: false,
        error: `Invalid repositoryId filter value: "${truncateString(id, 40)}".`,
      };
    }
  }

  const filter: McpEventFilter = {
    ...(eventTypes.length > 0 ? { eventTypes } : {}),
    ...(rawServiceIds.length > 0 ? { serviceIds: rawServiceIds } : {}),
    ...(rawRepoIds.length > 0 ? { codeRepositoryIds: rawRepoIds } : {}),
  };

  return { valid: true, filter };
}

function parseOptionalIdArray(
  raw: unknown,
  fieldName: string,
):
  | { valid: true; ids?: Array<string> | undefined }
  | { valid: false; error: string } {
  if (raw === undefined || raw === null) {
    return { valid: true };
  }

  if (!Array.isArray(raw)) {
    return {
      valid: false,
      error: `${fieldName} must be an array of strings.`,
    };
  }

  const ids: Array<string> = [];

  for (const item of raw) {
    if (typeof item !== "string") {
      return {
        valid: false,
        error: `${fieldName} entries must be non-empty strings.`,
      };
    }

    const trimmed: string = item.trim();

    if (!trimmed || !SAFE_IDENTIFIER_REGEX.test(trimmed)) {
      return {
        valid: false,
        error: `${fieldName} contains an invalid identifier.`,
      };
    }

    if (!ids.includes(trimmed)) {
      ids.push(trimmed);
    }
  }

  if (ids.length > MAX_MCP_EVENT_FILTER_IDS) {
    return {
      valid: false,
      error: `${fieldName} may contain at most ${MAX_MCP_EVENT_FILTER_IDS} entries.`,
    };
  }

  return {
    valid: true,
    ...(ids.length > 0 ? { ids } : {}),
  };
}

export function validateWebhookSubscriptionInput(
  input: unknown,
):
  | { valid: true; data: ValidatedWebhookSubscriptionInput }
  | { valid: false; error: string } {
  if (!isPlainRecord(input)) {
    return {
      valid: false,
      error: "Request body must be a JSON object.",
    };
  }

  const rawUrl: unknown = input["url"];
  if (typeof rawUrl !== "string" || !rawUrl.trim()) {
    return {
      valid: false,
      error: "url is required and must be a non-empty string.",
    };
  }

  const url: string = rawUrl.trim();
  if (url.length > MAX_MCP_WEBHOOK_URL_LENGTH) {
    return {
      valid: false,
      error: `url must be at most ${MAX_MCP_WEBHOOK_URL_LENGTH} characters.`,
    };
  }

  let parsedUrl: URL;
  try {
    parsedUrl = new URL(url);
  } catch {
    return {
      valid: false,
      error: "url must be a valid http or https URL.",
    };
  }

  if (parsedUrl.protocol !== "http:" && parsedUrl.protocol !== "https:") {
    return {
      valid: false,
      error: "url must use http or https protocol.",
    };
  }

  if (parsedUrl.username || parsedUrl.password) {
    return {
      valid: false,
      error: "url must not contain embedded credentials.",
    };
  }

  let eventTypes: Array<McpClosedLoopEventType> = [
    ...MCP_CLOSED_LOOP_EVENT_TYPES,
  ];

  if (input["eventTypes"] !== undefined) {
    if (!Array.isArray(input["eventTypes"])) {
      return {
        valid: false,
        error: "eventTypes must be an array of valid MCP event types.",
      };
    }

    const parsedTypes: Array<McpClosedLoopEventType> = [];
    const invalidTypes: Array<string> = [];

    for (const candidate of input["eventTypes"]) {
      if (isValidMcpClosedLoopEventType(candidate)) {
        if (!parsedTypes.includes(candidate)) {
          parsedTypes.push(candidate);
        }
      } else {
        invalidTypes.push(String(candidate));
      }
    }

    if (invalidTypes.length > 0) {
      return {
        valid: false,
        error: `Unknown event type(s): ${invalidTypes.join(", ")}. Valid event types are: ${MCP_CLOSED_LOOP_EVENT_TYPES.join(", ")}.`,
      };
    }

    if (parsedTypes.length === 0) {
      return {
        valid: false,
        error: "eventTypes must contain at least one event type.",
      };
    }

    eventTypes = parsedTypes;
  }

  let secret: string | undefined = undefined;
  if (input["secret"] !== undefined) {
    if (typeof input["secret"] !== "string") {
      return {
        valid: false,
        error: "secret must be a string when provided.",
      };
    }

    const trimmedSecret: string = input["secret"].trim();
    if (
      trimmedSecret.length < MIN_MCP_WEBHOOK_SECRET_LENGTH ||
      trimmedSecret.length > MAX_MCP_WEBHOOK_SECRET_LENGTH
    ) {
      return {
        valid: false,
        error: `secret must be between ${MIN_MCP_WEBHOOK_SECRET_LENGTH} and ${MAX_MCP_WEBHOOK_SECRET_LENGTH} characters.`,
      };
    }

    if (hasControlChars(trimmedSecret)) {
      return {
        valid: false,
        error: "secret must not contain control characters.",
      };
    }

    secret = trimmedSecret;
  }

  const serviceIdsResult:
    | { valid: true; ids?: Array<string> | undefined }
    | { valid: false; error: string } = parseOptionalIdArray(
    input["serviceIds"],
    "serviceIds",
  );
  if (!serviceIdsResult.valid) {
    return serviceIdsResult;
  }

  const repoIdsResult:
    | { valid: true; ids?: Array<string> | undefined }
    | { valid: false; error: string } = parseOptionalIdArray(
    input["codeRepositoryIds"],
    "codeRepositoryIds",
  );
  if (!repoIdsResult.valid) {
    return repoIdsResult;
  }

  let enabled: boolean = true;
  if (input["enabled"] !== undefined) {
    if (typeof input["enabled"] !== "boolean") {
      return {
        valid: false,
        error: "enabled must be a boolean when provided.",
      };
    }
    enabled = input["enabled"];
  }

  return {
    valid: true,
    data: {
      url,
      ...(secret !== undefined ? { secret } : {}),
      eventTypes,
      ...(serviceIdsResult.ids ? { serviceIds: serviceIdsResult.ids } : {}),
      ...(repoIdsResult.ids ? { codeRepositoryIds: repoIdsResult.ids } : {}),
      enabled,
    },
  };
}

export function toPublicWebhookSubscription(
  subscription: AgentEventWebhookSubscription,
): PublicAgentEventWebhookSubscription {
  return {
    id: subscription.id,
    projectId: subscription.projectId,
    url: subscription.url,
    eventTypes: [...subscription.eventTypes],
    ...(subscription.serviceIds
      ? { serviceIds: [...subscription.serviceIds] }
      : {}),
    ...(subscription.codeRepositoryIds
      ? { codeRepositoryIds: [...subscription.codeRepositoryIds] }
      : {}),
    enabled: subscription.enabled,
    createdAt: subscription.createdAt,
    hasSecret: Boolean(subscription.secret),
  };
}

export function matchesMcpEventFilter(
  event: McpClosedLoopEvent,
  filter: McpEventFilter,
): boolean {
  if (
    filter.eventTypes &&
    filter.eventTypes.length > 0 &&
    !filter.eventTypes.includes(event.type)
  ) {
    return false;
  }

  if (filter.serviceIds && filter.serviceIds.length > 0) {
    if (!event.serviceId) {
      return false;
    }

    const eventServiceId: string = normalizeIdentifier(event.serviceId);
    const matchedService: boolean = filter.serviceIds.some(
      (candidate: string): boolean => {
        return normalizeIdentifier(candidate) === eventServiceId;
      },
    );

    if (!matchedService) {
      return false;
    }
  }

  if (filter.codeRepositoryIds && filter.codeRepositoryIds.length > 0) {
    if (!event.codeRepositoryId) {
      return false;
    }

    const eventRepoId: string = normalizeIdentifier(event.codeRepositoryId);
    const matchedRepo: boolean = filter.codeRepositoryIds.some(
      (candidate: string): boolean => {
        return normalizeIdentifier(candidate) === eventRepoId;
      },
    );

    if (!matchedRepo) {
      return false;
    }
  }

  return true;
}

export function matchesWebhookSubscription(
  event: McpClosedLoopEvent,
  subscription: AgentEventWebhookSubscription,
): boolean {
  if (!subscription.enabled) {
    return false;
  }

  if (
    !subscription.projectId ||
    !event.projectId ||
    normalizeIdentifier(subscription.projectId) !==
      normalizeIdentifier(event.projectId)
  ) {
    return false;
  }

  return matchesMcpEventFilter(event, {
    eventTypes: subscription.eventTypes,
    serviceIds: subscription.serviceIds,
    codeRepositoryIds: subscription.codeRepositoryIds,
  });
}

export function scrubSecretsFromText(text: string): string {
  if (!text) {
    return text;
  }

  let scrubbed: string = replacePrivateKeyBlocks(
    text,
    MCP_EVENT_REDACTED_PLACEHOLDER,
  ).text;

  for (const pattern of SHARED_STATEMENT_SECRET_PATTERNS) {
    scrubbed = scrubbed.replace(
      pattern,
      (_match: string, kept: string, separator: string): string => {
        return `${kept}${separator}'${MCP_EVENT_REDACTED_PLACEHOLDER}'`;
      },
    );
  }

  for (const pattern of TEXT_SCRUB_PATTERNS) {
    pattern.regex.lastIndex = 0;
    scrubbed = scrubbed.replace(pattern.regex, pattern.replacement);
  }

  /*
   * Last: this file's own key rule ends a value at "]", so run after the
   * shared rule it would read "AccountKey=[REDACTED]" as a key to hide
   * again, and write "[REDACTED]]". The shared rule hides what that rule
   * misses, a SharedAccessSignature=, and leaves a value already hidden as
   * it is.
   */
  return scrubbed.replace(
    SHARED_CONNECTION_STRING_KEY_PATTERN,
    `$1${MCP_EVENT_REDACTED_PLACEHOLDER}`,
  );
}

function scrubUnknownValue(
  value: unknown,
  depth: number,
  maxDepth: number,
  seen: Set<unknown>,
): unknown {
  if (value === null || value === undefined) {
    return value;
  }

  if (typeof value === "string") {
    return truncateString(
      scrubSecretsFromText(value),
      MAX_MCP_EVENT_DETAIL_STRING_LENGTH,
    );
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return value;
  }

  if (value instanceof Date) {
    return value.toISOString();
  }

  if (typeof value !== "object") {
    return truncateString(
      scrubSecretsFromText(String(value)),
      MAX_MCP_EVENT_DETAIL_STRING_LENGTH,
    );
  }

  if (depth >= maxDepth) {
    return "[Truncated]";
  }

  if (seen.has(value)) {
    return "[Circular]";
  }

  seen.add(value);

  try {
    if (Array.isArray(value)) {
      return value.slice(0, 50).map((item: unknown): unknown => {
        return scrubUnknownValue(item, depth + 1, maxDepth, seen);
      });
    }

    const result: Record<string, unknown> = {};

    for (const [key, entryValue] of Object.entries(
      value as Record<string, unknown>,
    )) {
      if (isSensitiveDetailKey(key)) {
        result[key] = MCP_EVENT_REDACTED_PLACEHOLDER;
      } else {
        result[key] = scrubUnknownValue(entryValue, depth + 1, maxDepth, seen);
      }
    }

    return result;
  } finally {
    seen.delete(value);
  }
}

export function scrubSecretsFromRecord(
  record: Record<string, unknown>,
  maxDepth: number = MAX_SCRUB_DEPTH,
): Record<string, unknown> {
  const scrubbed: unknown = scrubUnknownValue(
    record,
    0,
    Math.max(1, maxDepth),
    new Set<unknown>(),
  );

  return isPlainRecord(scrubbed) ? scrubbed : {};
}

/*
 * Enforce private-record redaction: strips descriptions, stack traces,
 * exception messages, raw logs, titles, and arbitrary free-form fields whenever
 * `event.isPrivateRecord` is true, keeping only safe structural identifiers and
 * the OneUptime deep link.
 */
export function redactPrivateRecordEvent(
  event: McpClosedLoopEvent,
): McpClosedLoopEvent {
  if (!event.isPrivateRecord) {
    return event;
  }

  const safeDetails: Record<string, unknown> = {
    redacted: true,
  };

  for (const [key, value] of Object.entries(event.details || {})) {
    if (!PRIVATE_RECORD_ALLOWED_DETAIL_KEYS.has(key)) {
      continue;
    }

    if (typeof value === "string") {
      safeDetails[key] = truncateString(
        scrubSecretsFromText(value),
        MAX_IDENTIFIER_LENGTH,
      );
    } else if (typeof value === "number" || typeof value === "boolean") {
      safeDetails[key] = value;
    }
  }

  return {
    eventId: event.eventId,
    type: event.type,
    timestamp: event.timestamp,
    projectId: event.projectId,
    ...(event.serviceId ? { serviceId: event.serviceId } : {}),
    ...(event.codeRepositoryId
      ? { codeRepositoryId: event.codeRepositoryId }
      : {}),
    ...(event.pullRequestNumber !== undefined
      ? { pullRequestNumber: event.pullRequestNumber }
      : {}),
    ...(event.severity ? { severity: event.severity } : {}),
    summary: PRIVATE_RECORD_SUMMARY_BY_TYPE[event.type],
    details: safeDetails,
    deepLinkUrl: scrubSecretsFromText(event.deepLinkUrl || ""),
    isPrivateRecord: true,
  };
}

function capDetailsSize(
  details: Record<string, unknown>,
): Record<string, unknown> {
  const serialized: string = JSON.stringify(details);

  if (serialized.length <= MAX_MCP_EVENT_DETAILS_BYTES) {
    return details;
  }

  const trimmed: Record<string, unknown> = {};
  let approxBytes: number = 2;

  for (const [key, value] of Object.entries(details)) {
    const entrySize: number =
      JSON.stringify(key).length + JSON.stringify(value).length + 2;

    if (approxBytes + entrySize + 24 > MAX_MCP_EVENT_DETAILS_BYTES) {
      trimmed["truncated"] = true;
      break;
    }

    trimmed[key] = value;
    approxBytes += entrySize;
  }

  return trimmed;
}

/*
 * Prepares an event for outbound SSE or webhook delivery:
 *   1. Applies private-record redaction if `isPrivateRecord` is true.
 *   2. Scrubs credentials/secrets from every string and nested detail field.
 *   3. Bounds summary length and details payload size.
 */
export function sanitizeEventForDelivery(
  event: McpClosedLoopEvent,
): McpClosedLoopEvent {
  const base: McpClosedLoopEvent = event.isPrivateRecord
    ? redactPrivateRecordEvent(event)
    : event;

  const scrubbedSummary: string = truncateString(
    scrubSecretsFromText(base.summary || "").trim(),
    MAX_MCP_EVENT_SUMMARY_LENGTH,
  );
  const scrubbedDetails: Record<string, unknown> = capDetailsSize(
    scrubSecretsFromRecord(base.details || {}),
  );

  const sanitized: McpClosedLoopEvent = {
    eventId: stripControlChars(base.eventId).trim(),
    type: base.type,
    timestamp: stripControlChars(base.timestamp).trim(),
    projectId: stripControlChars(base.projectId).trim(),
    ...(base.serviceId
      ? { serviceId: stripControlChars(base.serviceId).trim() }
      : {}),
    ...(base.serviceName && !base.isPrivateRecord
      ? {
          serviceName: truncateString(
            scrubSecretsFromText(base.serviceName).trim(),
            200,
          ),
        }
      : {}),
    ...(base.codeRepositoryId
      ? { codeRepositoryId: stripControlChars(base.codeRepositoryId).trim() }
      : {}),
    ...(base.repositoryFullName && !base.isPrivateRecord
      ? {
          repositoryFullName: truncateString(
            scrubSecretsFromText(base.repositoryFullName).trim(),
            200,
          ),
        }
      : {}),
    ...(base.pullRequestNumber !== undefined
      ? { pullRequestNumber: base.pullRequestNumber }
      : {}),
    ...(base.pullRequestUrl && !base.isPrivateRecord
      ? {
          pullRequestUrl: truncateString(
            scrubSecretsFromText(base.pullRequestUrl).trim(),
            MAX_MCP_WEBHOOK_URL_LENGTH,
          ),
        }
      : {}),
    ...(base.severity ? { severity: base.severity } : {}),
    summary: scrubbedSummary || PRIVATE_RECORD_SUMMARY_BY_TYPE[base.type],
    details: scrubbedDetails,
    deepLinkUrl: truncateString(
      scrubSecretsFromText(base.deepLinkUrl || "").trim(),
      MAX_MCP_WEBHOOK_URL_LENGTH,
    ),
    isPrivateRecord: base.isPrivateRecord,
  };

  return sanitized;
}

/*
 * Format one closed-loop event as an SSE wire frame (`id:`, `event:`, `data:`)
 * after sanitizing the event and stripping CR/LF from header fields to prevent
 * SSE frame injection.
 */
export function formatSseEvent(event: McpClosedLoopEvent): string {
  const safeEvent: McpClosedLoopEvent = sanitizeEventForDelivery(event);
  const safeId: string = stripControlChars(safeEvent.eventId).trim();
  const safeType: string = stripControlChars(safeEvent.type).trim();
  const payload: string = JSON.stringify(safeEvent);

  return `id: ${safeId}\nevent: ${safeType}\ndata: ${payload}\n\n`;
}

export function formatSseComment(comment: string): string {
  const safeComment: string = stripControlChars(comment).trim();
  return `: ${safeComment}\n\n`;
}

export function formatSseRetry(retryMs: number): string {
  const clamped: number = Math.max(
    1_000,
    Math.min(300_000, Math.floor(Number.isFinite(retryMs) ? retryMs : 5_000)),
  );
  return `retry: ${clamped}\n\n`;
}
