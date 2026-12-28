import { JSONArray, JSONObject, JSONValue } from "../JSON";
import { isExternalMcpToolFingerprint } from "../AI/ExternalMcpServer/ExternalMcpToolReadOnlyMark";

/*
 * DETERMINISTIC COMPENSATING ROLLBACK ACTIONS FOR AUTO-REMEDIATION
 * (Runbooks and External MCP Tool Calls).
 *
 * Pure, React-free types and helpers shared across Common types, server
 * executors, and verification:
 *
 *   1. Runbook compensating rollback (`RunbookRollbackConfig`): maps a
 *      remediation runbook to an optional `rollbackRunbookId` (plus optional
 *      `rollbackInputOverrides`), tracks single-shot execution state
 *      (`rollbackStatus`, `rollbackExecutionId`, `rolledBackAt`,
 *      `rollbackError`), and validates UUID format + self-rollback cycle
 *      rejection (`rollbackRunbookId !== forwardRunbookId`).
 *   2. External MCP compensating rollback (`McpCompensatingToolBinding`,
 *      `McpCompensatingRollbackStep`, `McpCompensatingRollbackPlan`): maps a
 *      write tool to an undo tool using deterministic parameter bindings
 *      referencing `input.<dot.path>` and `result.<dot.path>` (or static
 *      literals), resolved safely with prototype-pollution blocking and
 *      built in strict REVERSE order of succeeded write calls (skipping
 *      failed, unexecuted, and read-only calls).
 */

export enum CompensatingRollbackOutcome {
  Succeeded = "Succeeded",
  PartialFailure = "PartialFailure",
  Failed = "Failed",
  NoRollbackConfigured = "NoRollbackConfigured",
  AlreadyAttempted = "AlreadyAttempted",
}

export enum CompensatingRollbackStatus {
  NotAttempted = "NotAttempted",
  Running = "Running",
  Succeeded = "Succeeded",
  PartialFailure = "PartialFailure",
  Failed = "Failed",
}

export enum McpCompensatingRollbackStepStatus {
  Pending = "Pending",
  Running = "Running",
  Succeeded = "Succeeded",
  Failed = "Failed",
  Skipped = "Skipped",
}

export interface RunbookRollbackConfig {
  rollbackRunbookId: string;
  rollbackInputOverrides?: JSONObject | undefined;
  rollbackStatus?: CompensatingRollbackStatus | undefined;
  rollbackExecutionId?: string | undefined;
  rolledBackAt?: string | undefined; // ISO 8601
  rollbackError?: string | undefined;
}

export interface McpCompensatingParamMapping {
  /*
   * Deterministic source binding expression referencing original call
   * arguments or parsed JSON result:
   *   - "input.<dot.path>"
   *   - "result.<dot.path>"
   *   - template string containing "{{input.<dot.path>}}" / "{{result.<dot.path>}}"
   */
  from?: string | undefined;
  // Static literal JSON value for the undo argument.
  literal?: JSONValue | undefined;
  // Fallback literal if `from` resolves to undefined (only when not unsafe).
  defaultValue?: JSONValue | undefined;
  /*
   * Defaults to true for `from` bindings: missing required values fail closed
   * instead of sending incomplete arguments to an undo tool.
   */
  required?: boolean | undefined;
}

export type McpCompensatingParamBindingValue =
  | string
  | McpCompensatingParamMapping;

export interface McpCompensatingToolBinding {
  writeToolName: string;
  undoToolName: string;
  parameterMappings: Record<string, McpCompensatingParamBindingValue>;
  /*
   * Optional SHA-256 definition fingerprint of the undo tool (64 lowercase hex
   * digits from McpToolFingerprint.getMcpToolFingerprint). When present (or
   * resolved from ExternalMcpServer.tools), rollback verifies the live server's
   * tool definition still matches before invoking it (rug-pull protection).
   */
  undoToolFingerprint?: string | undefined;
  description?: string | undefined;
}

export interface McpCompensatingToolBindingEntry
  extends McpCompensatingToolBinding {
  // Optional MCP server ID scoping this binding inside an ExternalMcpToolCallPlan.
  serverId?: string | undefined;
}

export interface McpCompensatingRollbackStep {
  // 1-based execution order of rollback (1 = undo of last succeeded forward call).
  rollbackSequence: number;
  // Original 1-based sequence of the forward call being undone.
  forwardSequence: number;
  serverId: string;
  serverNameSnapshot: string;
  forwardToolName: string;
  undoToolName: string;
  undoArguments: JSONObject;
  expectedUndoToolFingerprint?: string | undefined;
  status: McpCompensatingRollbackStepStatus;
  resultText?: string | undefined;
  errorMessage?: string | undefined;
  startedAt?: string | undefined; // ISO 8601
  completedAt?: string | undefined; // ISO 8601
}

export interface McpCompensatingRollbackSkippedCall {
  forwardSequence: number;
  serverId: string;
  toolName: string;
  reason: string;
}

export interface McpCompensatingRollbackPlan {
  status: CompensatingRollbackStatus;
  outcome?: CompensatingRollbackOutcome | undefined;
  steps: Array<McpCompensatingRollbackStep>;
  skippedCalls?: Array<McpCompensatingRollbackSkippedCall> | undefined;
  startedAt?: string | undefined; // ISO 8601
  completedAt?: string | undefined; // ISO 8601
  summary?: string | undefined;
  errorMessage?: string | undefined;
}

export interface McpForwardCallForRollback {
  sequence: number;
  serverId: string;
  serverNameSnapshot: string;
  toolName: string;
  arguments: JSONObject;
  status: string;
  wasReadOnly?: boolean | undefined;
  resultText?: string | undefined;
  compensatingAction?: McpCompensatingToolBinding | undefined;
}

export interface McpPlanForRollback {
  calls: Array<McpForwardCallForRollback>;
  compensatingBindings?: Array<McpCompensatingToolBindingEntry> | undefined;
  compensatingRollback?: McpCompensatingRollbackPlan | undefined;
}

export type SafeDotPathResolutionResult =
  | { ok: true; found: true; value: JSONValue }
  | { ok: true; found: false; value: undefined }
  | { ok: false; error: string };

export type McpCompensatingArgumentResolutionResult =
  | { ok: true; arguments: JSONObject }
  | { ok: false; error: string };

export type RunbookRollbackTargetValidation =
  | { valid: true; rollbackRunbookId: string }
  | { valid: false; reason: string };

export interface McpCompensatingRollbackSummary {
  status: CompensatingRollbackStatus;
  outcome: CompensatingRollbackOutcome;
  succeededCount: number;
  failedCount: number;
  skippedCount: number;
  summary: string;
}

// Prototype-pollution & magic-property segments rejected everywhere.
export const FORBIDDEN_PATH_SEGMENTS: ReadonlySet<string> = new Set<string>([
  "__proto__",
  "constructor",
  "prototype",
  "__defineGetter__",
  "__defineSetter__",
  "__lookupGetter__",
  "__lookupSetter__",
]);

export const MAX_BINDING_PATH_SEGMENTS: number = 12;
export const MAX_BINDING_SEGMENT_CHARS: number = 128;
export const MAX_COMPENSATING_PARAM_MAPPINGS: number = 50;
export const MAX_COMPENSATING_BINDINGS_PER_PLAN: number = 50;
export const MAX_COMPENSATING_ROLLBACK_STEPS: number = 20;
export const MAX_COMPENSATING_RESULT_CHARS: number = 6000;
export const MAX_COMPENSATING_ERROR_CHARS: number = 2000;
export const MAX_COMPENSATING_INPUT_DEPTH: number = 16;
export const MAX_COMPENSATING_INPUT_KEYS: number = 100;
export const MAX_COMPENSATING_INPUT_BYTES: number = 32 * 1024;
export const MAX_ARRAY_INDEX_IN_PATH: number = 1000;

const UUID_PATTERN: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

const ARRAY_INDEX_PATTERN: RegExp = /^(0|[1-9][0-9]*)$/;

const TEMPLATE_PLACEHOLDER_PATTERN: RegExp = /\{\{\s*([^{}]+?)\s*\}\}/g;

const ROLLBACK_STATUS_VALUES: ReadonlySet<string> = new Set<string>(
  Object.values(CompensatingRollbackStatus),
);

const ROLLBACK_OUTCOME_VALUES: ReadonlySet<string> = new Set<string>(
  Object.values(CompensatingRollbackOutcome),
);

const STEP_STATUS_VALUES: ReadonlySet<string> = new Set<string>(
  Object.values(McpCompensatingRollbackStepStatus),
);

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return (
    Boolean(value) &&
    typeof value === "object" &&
    !Array.isArray(value) &&
    !(value instanceof Date)
  );
}

function readBoundedString(
  value: unknown,
  maxChars: number,
): string | undefined {
  if (typeof value !== "string") {
    return undefined;
  }

  const trimmed: string = value.trim();

  if (!trimmed) {
    return undefined;
  }

  return trimmed.length > maxChars
    ? `${trimmed.slice(0, maxChars - 1)}…`
    : trimmed;
}

export function isForbiddenPathSegment(segment: string): boolean {
  return FORBIDDEN_PATH_SEGMENTS.has(segment);
}

/*
 * Deep-copies a plain JSON value while stripping any prototype-pollution keys
 * and enforcing a strict depth bound.
 */
function sanitizeJsonValue(
  value: unknown,
  depth: number,
  maxDepth: number,
): JSONValue | undefined {
  if (depth > maxDepth) {
    return undefined;
  }

  if (
    value === null ||
    typeof value === "string" ||
    typeof value === "boolean"
  ) {
    return value;
  }

  if (typeof value === "number") {
    return Number.isFinite(value) ? value : undefined;
  }

  if (Array.isArray(value)) {
    const copy: Array<JSONValue> = [];

    for (const item of value) {
      const sanitized: JSONValue | undefined = sanitizeJsonValue(
        item,
        depth + 1,
        maxDepth,
      );

      if (sanitized !== undefined) {
        copy.push(sanitized);
      }
    }

    return copy as unknown as JSONValue;
  }

  if (isPlainRecord(value)) {
    const copy: JSONObject = {};

    for (const key of Object.keys(value)) {
      if (isForbiddenPathSegment(key)) {
        continue;
      }

      const sanitized: JSONValue | undefined = sanitizeJsonValue(
        value[key],
        depth + 1,
        maxDepth,
      );

      if (sanitized !== undefined) {
        copy[key] = sanitized;
      }
    }

    return copy;
  }

  return undefined;
}

export function sanitizePlainJsonObject(
  value: unknown,
  options?: {
    maxDepth?: number | undefined;
    maxTopLevelKeys?: number | undefined;
    maxBytes?: number | undefined;
  },
): JSONObject | undefined {
  if (!isPlainRecord(value)) {
    return undefined;
  }

  const maxDepth: number = options?.maxDepth ?? MAX_COMPENSATING_INPUT_DEPTH;
  const maxTopLevelKeys: number =
    options?.maxTopLevelKeys ?? MAX_COMPENSATING_INPUT_KEYS;
  const maxBytes: number = options?.maxBytes ?? MAX_COMPENSATING_INPUT_BYTES;

  const result: JSONObject = {};
  let count: number = 0;

  for (const key of Object.keys(value)) {
    if (count >= maxTopLevelKeys) {
      break;
    }

    if (isForbiddenPathSegment(key)) {
      continue;
    }

    const sanitized: JSONValue | undefined = sanitizeJsonValue(
      value[key],
      1,
      maxDepth,
    );

    if (sanitized !== undefined) {
      result[key] = sanitized;
      count++;
    }
  }

  try {
    const serialized: string = JSON.stringify(result);

    if (serialized.length > maxBytes) {
      return undefined;
    }
  } catch {
    return undefined;
  }

  return result;
}

/*
 * Parses a forward MCP call's `resultText` as a sanitized JSON object for
 * `result.<field>` bindings. Returns null when the result is absent or not a
 * JSON object (failing closed for `result.*` lookups).
 */
export function parseMcpCallResultPayload(
  resultText: string | undefined,
): JSONObject | null {
  if (typeof resultText !== "string") {
    return null;
  }

  const trimmed: string = resultText.trim();

  if (!trimmed || !trimmed.startsWith("{")) {
    return null;
  }

  try {
    const parsed: unknown = JSON.parse(trimmed);

    if (!isPlainRecord(parsed)) {
      return null;
    }

    return (
      sanitizePlainJsonObject(parsed, {
        maxDepth: MAX_BINDING_PATH_SEGMENTS + 2,
        maxTopLevelKeys: 200,
        maxBytes: 64 * 1024,
      }) || null
    );
  } catch {
    return null;
  }
}

/*
 * Safely resolves an `input.<dot.path>` or `result.<dot.path>` expression
 * against the forward call's arguments and parsed JSON result.
 *
 * Security invariants:
 *   - Only `input.*` and `result.*` roots are allowed (never global/env).
 *   - Any forbidden segment (`__proto__`, `constructor`, `prototype`, etc.) is
 *     rejected immediately with `{ ok: false, error }`.
 *   - Every object property lookup uses `Object.prototype.hasOwnProperty.call`
 *     so inherited prototype properties can never leak.
 *   - Path depth and array indices are strictly bounded.
 */
export function resolveSafeDotPath(data: {
  path: string;
  input: JSONObject;
  result: JSONObject | null;
}): SafeDotPathResolutionResult {
  const rawPath: string = typeof data.path === "string" ? data.path.trim() : "";

  if (!rawPath) {
    return { ok: false, error: "Binding path must not be empty." };
  }

  const segments: Array<string> = rawPath.split(".");

  if (segments.length < 2) {
    return {
      ok: false,
      error: `Binding path "${rawPath}" must reference input.<field> or result.<field>.`,
    };
  }

  if (segments.length - 1 > MAX_BINDING_PATH_SEGMENTS) {
    return {
      ok: false,
      error: `Binding path "${rawPath}" exceeds maximum depth of ${MAX_BINDING_PATH_SEGMENTS}.`,
    };
  }

  const root: string = segments[0]!;

  if (root !== "input" && root !== "result") {
    return {
      ok: false,
      error: `Binding path "${rawPath}" must start with "input." or "result.".`,
    };
  }

  const fieldSegments: Array<string> = segments.slice(1);

  for (const segment of fieldSegments) {
    if (!segment || segment.length > MAX_BINDING_SEGMENT_CHARS) {
      return {
        ok: false,
        error: `Binding path "${rawPath}" contains an empty or overly long segment.`,
      };
    }

    if (isForbiddenPathSegment(segment)) {
      return {
        ok: false,
        error: `Binding path "${rawPath}" contains forbidden segment "${segment}".`,
      };
    }
  }

  if (root === "result" && data.result === null) {
    return { ok: true, found: false, value: undefined };
  }

  let current: unknown = root === "input" ? data.input : data.result;

  for (const segment of fieldSegments) {
    if (current === null || current === undefined) {
      return { ok: true, found: false, value: undefined };
    }

    if (Array.isArray(current)) {
      if (!ARRAY_INDEX_PATTERN.test(segment)) {
        return { ok: true, found: false, value: undefined };
      }

      const index: number = Number(segment);

      if (
        !Number.isSafeInteger(index) ||
        index < 0 ||
        index > MAX_ARRAY_INDEX_IN_PATH ||
        index >= current.length
      ) {
        return { ok: true, found: false, value: undefined };
      }

      current = current[index];
      continue;
    }

    if (typeof current !== "object") {
      return { ok: true, found: false, value: undefined };
    }

    if (!Object.prototype.hasOwnProperty.call(current, segment)) {
      return { ok: true, found: false, value: undefined };
    }

    current = (current as Record<string, unknown>)[segment];
  }

  if (current === undefined) {
    return { ok: true, found: false, value: undefined };
  }

  const sanitized: JSONValue | undefined = sanitizeJsonValue(
    current,
    0,
    MAX_COMPENSATING_INPUT_DEPTH,
  );

  if (sanitized === undefined) {
    return { ok: true, found: false, value: undefined };
  }

  return { ok: true, found: true, value: sanitized };
}

function isDirectBindingPath(expression: string): boolean {
  return expression.startsWith("input.") || expression.startsWith("result.");
}

function hasTemplatePlaceholders(expression: string): boolean {
  return expression.includes("{{") && expression.includes("}}");
}

function resolveExpression(data: {
  expression: string;
  input: JSONObject;
  result: JSONObject | null;
}): SafeDotPathResolutionResult {
  const trimmed: string = data.expression.trim();

  if (!trimmed) {
    return { ok: false, error: "Binding expression must not be empty." };
  }

  if (hasTemplatePlaceholders(trimmed)) {
    const matches: Array<RegExpMatchArray> = Array.from(
      trimmed.matchAll(TEMPLATE_PLACEHOLDER_PATTERN),
    );

    if (matches.length === 0) {
      return {
        ok: false,
        error: `Malformed template expression "${trimmed}".`,
      };
    }

    // Single exact placeholder "{{input.count}}" preserves the exact JSON type.
    if (matches.length === 1 && matches[0]![0] === trimmed) {
      const innerPath: string = matches[0]![1]!.trim();

      return resolveSafeDotPath({
        path: innerPath,
        input: data.input,
        result: data.result,
      });
    }

    // Mixed template string: every placeholder must resolve to a scalar.
    let rendered: string = "";
    let cursor: number = 0;

    for (const match of matches) {
      const fullMatch: string = match[0]!;
      const innerPath: string = match[1]!.trim();
      const startIndex: number = match.index ?? 0;

      rendered += trimmed.slice(cursor, startIndex);

      const resolved: SafeDotPathResolutionResult = resolveSafeDotPath({
        path: innerPath,
        input: data.input,
        result: data.result,
      });

      if (!resolved.ok) {
        return resolved;
      }

      if (!resolved.found) {
        return { ok: true, found: false, value: undefined };
      }

      if (
        resolved.value === null ||
        typeof resolved.value === "object" ||
        Array.isArray(resolved.value)
      ) {
        return {
          ok: false,
          error: `Template placeholder "${innerPath}" resolved to a non-scalar value and cannot be interpolated into a string.`,
        };
      }

      rendered += String(resolved.value);
      cursor = startIndex + fullMatch.length;
    }

    rendered += trimmed.slice(cursor);

    return { ok: true, found: true, value: rendered };
  }

  if (isDirectBindingPath(trimmed)) {
    return resolveSafeDotPath({
      path: trimmed,
      input: data.input,
      result: data.result,
    });
  }

  return {
    ok: false,
    error: `Unsupported binding expression "${trimmed}": must reference input.<field>, result.<field>, or {{input.<field>}}/{{result.<field>}}.`,
  };
}

/*
 * Resolves all parameter mappings of an `McpCompensatingToolBinding` into a
 * deterministic, prototype-safe argument object for the undo tool.
 *
 * Fails closed on:
 *   - forbidden target parameter keys (`__proto__`, `constructor`, `prototype`)
 *   - forbidden dot-path segments
 *   - missing required `input.*` or `result.*` fields
 *   - unparseable JSON result when a required `result.*` field is requested
 */
export function resolveMcpCompensatingArguments(data: {
  binding: McpCompensatingToolBinding;
  input: JSONObject;
  resultText?: string | undefined;
}): McpCompensatingArgumentResolutionResult {
  const safeInput: JSONObject = sanitizePlainJsonObject(data.input) || {};
  const parsedResult: JSONObject | null = parseMcpCallResultPayload(
    data.resultText,
  );
  const resolvedArgs: JSONObject = {};

  const entries: Array<[string, McpCompensatingParamBindingValue]> =
    Object.entries(data.binding.parameterMappings || {});

  if (entries.length > MAX_COMPENSATING_PARAM_MAPPINGS) {
    return {
      ok: false,
      error: `Compensating tool binding "${data.binding.undoToolName}" exceeds maximum of ${MAX_COMPENSATING_PARAM_MAPPINGS} parameter mappings.`,
    };
  }

  for (const [paramName, rawMapping] of entries) {
    if (!paramName || paramName.length > MAX_BINDING_SEGMENT_CHARS) {
      return {
        ok: false,
        error: `Compensating tool binding "${data.binding.undoToolName}" contains an invalid parameter name.`,
      };
    }

    if (isForbiddenPathSegment(paramName)) {
      return {
        ok: false,
        error: `Compensating tool binding "${data.binding.undoToolName}" uses forbidden parameter name "${paramName}".`,
      };
    }

    if (typeof rawMapping === "string") {
      const resolved: SafeDotPathResolutionResult = resolveExpression({
        expression: rawMapping,
        input: safeInput,
        result: parsedResult,
      });

      if (!resolved.ok) {
        return {
          ok: false,
          error: `Undo argument "${paramName}": ${resolved.error}`,
        };
      }

      if (!resolved.found) {
        return {
          ok: false,
          error: `Undo argument "${paramName}" could not be resolved from "${rawMapping}"${
            rawMapping.includes("result.") && parsedResult === null
              ? " (forward tool result is not a JSON object)"
              : ""
          }.`,
        };
      }

      resolvedArgs[paramName] = resolved.value;
      continue;
    }

    if (!isPlainRecord(rawMapping)) {
      return {
        ok: false,
        error: `Undo argument "${paramName}" has a malformed mapping.`,
      };
    }

    const mapping: McpCompensatingParamMapping =
      rawMapping as McpCompensatingParamMapping;

    if (mapping.literal !== undefined && mapping.from === undefined) {
      const sanitizedLiteral: JSONValue | undefined = sanitizeJsonValue(
        mapping.literal,
        0,
        MAX_COMPENSATING_INPUT_DEPTH,
      );

      if (sanitizedLiteral === undefined) {
        return {
          ok: false,
          error: `Undo argument "${paramName}" has an unsupported literal value.`,
        };
      }

      resolvedArgs[paramName] = sanitizedLiteral;
      continue;
    }

    if (typeof mapping.from !== "string" || !mapping.from.trim()) {
      return {
        ok: false,
        error: `Undo argument "${paramName}" must declare either "from" or "literal".`,
      };
    }

    const resolved: SafeDotPathResolutionResult = resolveExpression({
      expression: mapping.from,
      input: safeInput,
      result: parsedResult,
    });

    if (!resolved.ok) {
      return {
        ok: false,
        error: `Undo argument "${paramName}": ${resolved.error}`,
      };
    }

    if (resolved.found) {
      resolvedArgs[paramName] = resolved.value;
      continue;
    }

    if (mapping.defaultValue !== undefined) {
      const sanitizedDefault: JSONValue | undefined = sanitizeJsonValue(
        mapping.defaultValue,
        0,
        MAX_COMPENSATING_INPUT_DEPTH,
      );

      if (sanitizedDefault !== undefined) {
        resolvedArgs[paramName] = sanitizedDefault;
        continue;
      }
    }

    const isRequired: boolean = mapping.required !== false;

    if (isRequired) {
      return {
        ok: false,
        error: `Required undo argument "${paramName}" could not be resolved from "${mapping.from}"${
          mapping.from.includes("result.") && parsedResult === null
            ? " (forward tool result is not a JSON object)"
            : ""
        }.`,
      };
    }
  }

  return { ok: true, arguments: resolvedArgs };
}

// ---- Parsers & Serializers for MCP Compensating Bindings -------------------

function parseParamMappingValue(
  value: unknown,
): McpCompensatingParamBindingValue | null {
  if (typeof value === "string") {
    const trimmed: string = value.trim();

    if (!trimmed || trimmed.length > 512) {
      return null;
    }

    return trimmed;
  }

  if (!isPlainRecord(value)) {
    return null;
  }

  const from: string | undefined = readBoundedString(value["from"], 512);
  const hasLiteral: boolean = Object.prototype.hasOwnProperty.call(
    value,
    "literal",
  );
  const literal: JSONValue | undefined = hasLiteral
    ? sanitizeJsonValue(value["literal"], 0, MAX_COMPENSATING_INPUT_DEPTH)
    : undefined;

  if (!from && literal === undefined) {
    return null;
  }

  const hasDefault: boolean = Object.prototype.hasOwnProperty.call(
    value,
    "defaultValue",
  );
  const defaultValue: JSONValue | undefined = hasDefault
    ? sanitizeJsonValue(value["defaultValue"], 0, MAX_COMPENSATING_INPUT_DEPTH)
    : undefined;

  const mapping: McpCompensatingParamMapping = {};

  if (from) {
    mapping.from = from;
  }

  if (literal !== undefined) {
    mapping.literal = literal;
  }

  if (defaultValue !== undefined) {
    mapping.defaultValue = defaultValue;
  }

  if (typeof value["required"] === "boolean") {
    mapping.required = value["required"];
  }

  return mapping;
}

export function parseMcpCompensatingToolBinding(
  value: unknown,
  defaultWriteToolName?: string | undefined,
): McpCompensatingToolBinding | null {
  if (!isPlainRecord(value)) {
    return null;
  }

  const writeToolName: string | undefined =
    readBoundedString(value["writeToolName"], 128) ||
    readBoundedString(defaultWriteToolName, 128);
  const undoToolName: string | undefined = readBoundedString(
    value["undoToolName"],
    128,
  );

  if (!writeToolName || !undoToolName) {
    return null;
  }

  const rawMappings: unknown = value["parameterMappings"];
  const parameterMappings: Record<string, McpCompensatingParamBindingValue> =
    {};

  if (rawMappings !== undefined) {
    if (!isPlainRecord(rawMappings)) {
      return null;
    }

    let count: number = 0;

    for (const [key, rawVal] of Object.entries(rawMappings)) {
      if (count >= MAX_COMPENSATING_PARAM_MAPPINGS) {
        break;
      }

      if (
        !key ||
        key.length > MAX_BINDING_SEGMENT_CHARS ||
        isForbiddenPathSegment(key)
      ) {
        // Reject bindings attempting prototype pollution in target keys.
        return null;
      }

      const parsedVal: McpCompensatingParamBindingValue | null =
        parseParamMappingValue(rawVal);

      if (!parsedVal) {
        return null;
      }

      parameterMappings[key] = parsedVal;
      count++;
    }
  }

  const binding: McpCompensatingToolBinding = {
    writeToolName,
    undoToolName,
    parameterMappings,
  };

  if (isExternalMcpToolFingerprint(value["undoToolFingerprint"])) {
    binding.undoToolFingerprint = value["undoToolFingerprint"];
  }

  const description: string | undefined = readBoundedString(
    value["description"],
    400,
  );

  if (description) {
    binding.description = description;
  }

  return binding;
}

export function serializeMcpCompensatingToolBinding(
  binding: McpCompensatingToolBinding,
): JSONObject {
  const parameterMappings: JSONObject = {};

  for (const [key, value] of Object.entries(binding.parameterMappings)) {
    if (isForbiddenPathSegment(key)) {
      continue;
    }

    if (typeof value === "string") {
      parameterMappings[key] = value;
    } else {
      const mappingJson: JSONObject = {};

      if (value.from !== undefined) {
        mappingJson["from"] = value.from;
      }

      if (value.literal !== undefined) {
        mappingJson["literal"] = value.literal;
      }

      if (value.defaultValue !== undefined) {
        mappingJson["defaultValue"] = value.defaultValue;
      }

      if (value.required !== undefined) {
        mappingJson["required"] = value.required;
      }

      parameterMappings[key] = mappingJson;
    }
  }

  const json: JSONObject = {
    writeToolName: binding.writeToolName,
    undoToolName: binding.undoToolName,
    parameterMappings,
  };

  if (binding.undoToolFingerprint) {
    json["undoToolFingerprint"] = binding.undoToolFingerprint;
  }

  if (binding.description) {
    json["description"] = binding.description;
  }

  return json;
}

export function parseMcpCompensatingToolBindingEntries(
  value: unknown,
): Array<McpCompensatingToolBindingEntry> | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }

  const entries: Array<McpCompensatingToolBindingEntry> = [];

  for (const raw of value) {
    if (entries.length >= MAX_COMPENSATING_BINDINGS_PER_PLAN) {
      break;
    }

    if (!isPlainRecord(raw)) {
      continue;
    }

    const binding: McpCompensatingToolBinding | null =
      parseMcpCompensatingToolBinding(raw);

    if (!binding) {
      continue;
    }

    const serverId: string | undefined = readBoundedString(raw["serverId"], 64);

    entries.push({
      ...binding,
      ...(serverId ? { serverId } : {}),
    });
  }

  return entries.length > 0 ? entries : undefined;
}

export function serializeMcpCompensatingToolBindingEntries(
  entries: Array<McpCompensatingToolBindingEntry>,
): JSONArray {
  return entries.map((entry: McpCompensatingToolBindingEntry): JSONObject => {
    const serialized: JSONObject = serializeMcpCompensatingToolBinding(entry);

    if (entry.serverId) {
      serialized["serverId"] = entry.serverId;
    }

    return serialized;
  });
}

// ---- MCP Compensating Rollback Plan Builder / Parser / Serializer ----------

function findBindingForCall(data: {
  call: McpForwardCallForRollback;
  planBindings?: Array<McpCompensatingToolBindingEntry> | undefined;
  bindingsByServerId?:
    | Record<string, Array<McpCompensatingToolBinding>>
    | undefined;
}): McpCompensatingToolBinding | undefined {
  if (data.call.compensatingAction) {
    return data.call.compensatingAction;
  }

  const serverKey: string = data.call.serverId.trim().toLowerCase();

  if (data.planBindings && data.planBindings.length > 0) {
    // Prefer server-scoped plan binding, then unscoped tool-name binding.
    const exactMatch: McpCompensatingToolBindingEntry | undefined =
      data.planBindings.find(
        (entry: McpCompensatingToolBindingEntry): boolean => {
          return (
            Boolean(entry.serverId) &&
            entry.serverId!.trim().toLowerCase() === serverKey &&
            entry.writeToolName === data.call.toolName
          );
        },
      );

    if (exactMatch) {
      return exactMatch;
    }

    const unscopedMatch: McpCompensatingToolBindingEntry | undefined =
      data.planBindings.find(
        (entry: McpCompensatingToolBindingEntry): boolean => {
          return !entry.serverId && entry.writeToolName === data.call.toolName;
        },
      );

    if (unscopedMatch) {
      return unscopedMatch;
    }
  }

  const serverBindings: Array<McpCompensatingToolBinding> | undefined =
    data.bindingsByServerId?.[serverKey] ||
    data.bindingsByServerId?.[data.call.serverId];

  if (serverBindings) {
    return serverBindings.find(
      (candidate: McpCompensatingToolBinding): boolean => {
        return candidate.writeToolName === data.call.toolName;
      },
    );
  }

  return undefined;
}

function isCallReadOnly(data: {
  call: McpForwardCallForRollback;
  readOnlyToolsByServerId?:
    | Record<string, ReadonlySet<string> | Array<string>>
    | undefined;
}): boolean {
  if (data.call.wasReadOnly === true) {
    return true;
  }

  const serverKey: string = data.call.serverId.trim().toLowerCase();
  const readOnly: ReadonlySet<string> | Array<string> | undefined =
    data.readOnlyToolsByServerId?.[serverKey] ||
    data.readOnlyToolsByServerId?.[data.call.serverId];

  if (!readOnly) {
    return false;
  }

  return Array.isArray(readOnly)
    ? readOnly.includes(data.call.toolName)
    : readOnly.has(data.call.toolName);
}

/*
 * Deterministically constructs an `McpCompensatingRollbackPlan` in STRICT
 * REVERSE ORDER of succeeded write calls:
 *   - Skips any call whose status !== "Succeeded" (Failed, Running, Proposed, Skipped).
 *   - Skips read-only calls (`wasReadOnly === true` or known read-only server tool).
 *   - Skips calls with no compensating binding (recorded in `skippedCalls`).
 *   - Resolves `input.*` / `result.*` parameter bindings deterministically;
 *     if a binding fails resolution or attempts prototype pollution, records a
 *     `Failed` step (never sends an unsafe/incomplete undo call!) while still
 *     building remaining reverse-order steps.
 */
export function buildMcpCompensatingRollbackPlan(data: {
  plan: McpPlanForRollback;
  bindingsByServerId?:
    | Record<string, Array<McpCompensatingToolBinding>>
    | undefined;
  readOnlyToolsByServerId?:
    | Record<string, ReadonlySet<string> | Array<string>>
    | undefined;
  undoToolFingerprintsByServerId?:
    | Record<string, Record<string, string>>
    | undefined;
}): McpCompensatingRollbackPlan {
  const reversedCalls: Array<McpForwardCallForRollback> = data.plan.calls
    .slice()
    .sort(
      (a: McpForwardCallForRollback, b: McpForwardCallForRollback): number => {
        return b.sequence - a.sequence;
      },
    );

  const steps: Array<McpCompensatingRollbackStep> = [];
  const skippedCalls: Array<McpCompensatingRollbackSkippedCall> = [];

  for (const call of reversedCalls) {
    if (steps.length >= MAX_COMPENSATING_ROLLBACK_STEPS) {
      skippedCalls.push({
        forwardSequence: call.sequence,
        serverId: call.serverId,
        toolName: call.toolName,
        reason: `Exceeded maximum of ${MAX_COMPENSATING_ROLLBACK_STEPS} rollback steps.`,
      });
      continue;
    }

    if (call.status !== "Succeeded") {
      skippedCalls.push({
        forwardSequence: call.sequence,
        serverId: call.serverId,
        toolName: call.toolName,
        reason: `Forward call status was ${call.status}; only succeeded calls are rolled back.`,
      });
      continue;
    }

    if (
      isCallReadOnly({
        call,
        readOnlyToolsByServerId: data.readOnlyToolsByServerId,
      })
    ) {
      skippedCalls.push({
        forwardSequence: call.sequence,
        serverId: call.serverId,
        toolName: call.toolName,
        reason: "Tool is read-only; no compensating action needed.",
      });
      continue;
    }

    const binding: McpCompensatingToolBinding | undefined = findBindingForCall({
      call,
      planBindings: data.plan.compensatingBindings,
      bindingsByServerId: data.bindingsByServerId,
    });

    if (!binding) {
      skippedCalls.push({
        forwardSequence: call.sequence,
        serverId: call.serverId,
        toolName: call.toolName,
        reason: "No compensating undo tool configured.",
      });
      continue;
    }

    const serverKey: string = call.serverId.trim().toLowerCase();
    const expectedUndoToolFingerprint: string | undefined =
      binding.undoToolFingerprint ||
      data.undoToolFingerprintsByServerId?.[serverKey]?.[
        binding.undoToolName
      ] ||
      data.undoToolFingerprintsByServerId?.[call.serverId]?.[
        binding.undoToolName
      ];

    const resolved: McpCompensatingArgumentResolutionResult =
      resolveMcpCompensatingArguments({
        binding,
        input: call.arguments,
        resultText: call.resultText,
      });

    if (!resolved.ok) {
      steps.push({
        rollbackSequence: steps.length + 1,
        forwardSequence: call.sequence,
        serverId: call.serverId,
        serverNameSnapshot: call.serverNameSnapshot,
        forwardToolName: call.toolName,
        undoToolName: binding.undoToolName,
        undoArguments: {},
        ...(expectedUndoToolFingerprint ? { expectedUndoToolFingerprint } : {}),
        status: McpCompensatingRollbackStepStatus.Failed,
        errorMessage: resolved.error,
      });
      continue;
    }

    steps.push({
      rollbackSequence: steps.length + 1,
      forwardSequence: call.sequence,
      serverId: call.serverId,
      serverNameSnapshot: call.serverNameSnapshot,
      forwardToolName: call.toolName,
      undoToolName: binding.undoToolName,
      undoArguments: resolved.arguments,
      ...(expectedUndoToolFingerprint ? { expectedUndoToolFingerprint } : {}),
      status: McpCompensatingRollbackStepStatus.Pending,
    });
  }

  return {
    status: CompensatingRollbackStatus.NotAttempted,
    steps,
    ...(skippedCalls.length > 0 ? { skippedCalls } : {}),
  };
}

export function summarizeMcpCompensatingRollback(
  rollbackPlan: McpCompensatingRollbackPlan,
): McpCompensatingRollbackSummary {
  if (rollbackPlan.steps.length === 0) {
    return {
      status: CompensatingRollbackStatus.NotAttempted,
      outcome: CompensatingRollbackOutcome.NoRollbackConfigured,
      succeededCount: 0,
      failedCount: 0,
      skippedCount: rollbackPlan.skippedCalls?.length || 0,
      summary:
        "No compensating undo actions were configured for the succeeded MCP tool calls.",
    };
  }

  let succeededCount: number = 0;
  let failedCount: number = 0;
  let skippedCount: number = 0;

  for (const step of rollbackPlan.steps) {
    if (step.status === McpCompensatingRollbackStepStatus.Succeeded) {
      succeededCount++;
    } else if (step.status === McpCompensatingRollbackStepStatus.Skipped) {
      skippedCount++;
    } else {
      failedCount++;
    }
  }

  const totalSteps: number = rollbackPlan.steps.length;

  if (
    failedCount === 0 &&
    skippedCount === 0 &&
    succeededCount === totalSteps
  ) {
    return {
      status: CompensatingRollbackStatus.Succeeded,
      outcome: CompensatingRollbackOutcome.Succeeded,
      succeededCount,
      failedCount,
      skippedCount,
      summary: `Compensating rollback succeeded: ${succeededCount} of ${totalSteps} MCP undo ${
        totalSteps === 1 ? "call" : "calls"
      } completed in reverse order.`,
    };
  }

  if (succeededCount > 0) {
    return {
      status: CompensatingRollbackStatus.PartialFailure,
      outcome: CompensatingRollbackOutcome.PartialFailure,
      succeededCount,
      failedCount,
      skippedCount,
      summary: `Compensating rollback partially failed: ${succeededCount} of ${totalSteps} MCP undo ${
        totalSteps === 1 ? "call" : "calls"
      } succeeded and ${failedCount + skippedCount} did not complete. Manual review is required.`,
    };
  }

  return {
    status: CompensatingRollbackStatus.Failed,
    outcome: CompensatingRollbackOutcome.Failed,
    succeededCount,
    failedCount,
    skippedCount,
    summary: `Compensating rollback failed: 0 of ${totalSteps} MCP undo ${
      totalSteps === 1 ? "call" : "calls"
    } succeeded. Manual intervention is required.`,
  };
}

export function parseMcpCompensatingRollbackPlan(
  value: unknown,
): McpCompensatingRollbackPlan | undefined {
  if (!isPlainRecord(value)) {
    return undefined;
  }

  const rawStatus: unknown = value["status"];

  if (typeof rawStatus !== "string" || !ROLLBACK_STATUS_VALUES.has(rawStatus)) {
    return undefined;
  }

  const rawSteps: unknown = value["steps"];

  if (!Array.isArray(rawSteps)) {
    return undefined;
  }

  const steps: Array<McpCompensatingRollbackStep> = [];

  for (const rawStep of rawSteps.slice(0, MAX_COMPENSATING_ROLLBACK_STEPS)) {
    if (!isPlainRecord(rawStep)) {
      continue;
    }

    const serverId: string | undefined = readBoundedString(
      rawStep["serverId"],
      64,
    );
    const forwardToolName: string | undefined = readBoundedString(
      rawStep["forwardToolName"],
      128,
    );
    const undoToolName: string | undefined = readBoundedString(
      rawStep["undoToolName"],
      128,
    );
    const stepStatus: unknown = rawStep["status"];

    if (
      !serverId ||
      !forwardToolName ||
      !undoToolName ||
      typeof stepStatus !== "string" ||
      !STEP_STATUS_VALUES.has(stepStatus)
    ) {
      continue;
    }

    const expectedFingerprint: string | undefined =
      isExternalMcpToolFingerprint(rawStep["expectedUndoToolFingerprint"])
        ? (rawStep["expectedUndoToolFingerprint"] as string)
        : undefined;

    steps.push({
      rollbackSequence:
        typeof rawStep["rollbackSequence"] === "number" &&
        Number.isFinite(rawStep["rollbackSequence"])
          ? rawStep["rollbackSequence"]
          : steps.length + 1,
      forwardSequence:
        typeof rawStep["forwardSequence"] === "number" &&
        Number.isFinite(rawStep["forwardSequence"])
          ? rawStep["forwardSequence"]
          : 1,
      serverId,
      serverNameSnapshot:
        readBoundedString(rawStep["serverNameSnapshot"], 200) || "MCP server",
      forwardToolName,
      undoToolName,
      undoArguments: sanitizePlainJsonObject(rawStep["undoArguments"]) || {},
      ...(expectedFingerprint
        ? { expectedUndoToolFingerprint: expectedFingerprint }
        : {}),
      status: stepStatus as McpCompensatingRollbackStepStatus,
      resultText: readBoundedString(
        rawStep["resultText"],
        MAX_COMPENSATING_RESULT_CHARS,
      ),
      errorMessage: readBoundedString(
        rawStep["errorMessage"],
        MAX_COMPENSATING_ERROR_CHARS,
      ),
      startedAt: readBoundedString(rawStep["startedAt"], 40),
      completedAt: readBoundedString(rawStep["completedAt"], 40),
    });
  }

  const skippedCalls: Array<McpCompensatingRollbackSkippedCall> = [];

  if (Array.isArray(value["skippedCalls"])) {
    for (const rawSkip of value["skippedCalls"].slice(
      0,
      MAX_COMPENSATING_ROLLBACK_STEPS,
    )) {
      if (!isPlainRecord(rawSkip)) {
        continue;
      }

      const serverId: string | undefined = readBoundedString(
        rawSkip["serverId"],
        64,
      );
      const toolName: string | undefined = readBoundedString(
        rawSkip["toolName"],
        128,
      );
      const reason: string | undefined = readBoundedString(
        rawSkip["reason"],
        400,
      );

      if (!serverId || !toolName || !reason) {
        continue;
      }

      skippedCalls.push({
        forwardSequence:
          typeof rawSkip["forwardSequence"] === "number" &&
          Number.isFinite(rawSkip["forwardSequence"])
            ? rawSkip["forwardSequence"]
            : 1,
        serverId,
        toolName,
        reason,
      });
    }
  }

  const rawOutcome: unknown = value["outcome"];
  const outcome: CompensatingRollbackOutcome | undefined =
    typeof rawOutcome === "string" && ROLLBACK_OUTCOME_VALUES.has(rawOutcome)
      ? (rawOutcome as CompensatingRollbackOutcome)
      : undefined;

  return {
    status: rawStatus as CompensatingRollbackStatus,
    ...(outcome ? { outcome } : {}),
    steps,
    ...(skippedCalls.length > 0 ? { skippedCalls } : {}),
    ...(readBoundedString(value["startedAt"], 40)
      ? { startedAt: readBoundedString(value["startedAt"], 40) }
      : {}),
    ...(readBoundedString(value["completedAt"], 40)
      ? { completedAt: readBoundedString(value["completedAt"], 40) }
      : {}),
    ...(readBoundedString(value["summary"], 1000)
      ? { summary: readBoundedString(value["summary"], 1000) }
      : {}),
    ...(readBoundedString(value["errorMessage"], MAX_COMPENSATING_ERROR_CHARS)
      ? {
          errorMessage: readBoundedString(
            value["errorMessage"],
            MAX_COMPENSATING_ERROR_CHARS,
          ),
        }
      : {}),
  };
}

export function serializeMcpCompensatingRollbackPlan(
  plan: McpCompensatingRollbackPlan,
): JSONObject {
  const json: JSONObject = {
    status: plan.status,
    steps: plan.steps.map((step: McpCompensatingRollbackStep): JSONObject => {
      const stepJson: JSONObject = {
        rollbackSequence: step.rollbackSequence,
        forwardSequence: step.forwardSequence,
        serverId: step.serverId,
        serverNameSnapshot: step.serverNameSnapshot,
        forwardToolName: step.forwardToolName,
        undoToolName: step.undoToolName,
        undoArguments: step.undoArguments,
        status: step.status,
      };

      if (step.expectedUndoToolFingerprint) {
        stepJson["expectedUndoToolFingerprint"] =
          step.expectedUndoToolFingerprint;
      }

      if (step.resultText !== undefined) {
        stepJson["resultText"] = step.resultText;
      }

      if (step.errorMessage !== undefined) {
        stepJson["errorMessage"] = step.errorMessage;
      }

      if (step.startedAt !== undefined) {
        stepJson["startedAt"] = step.startedAt;
      }

      if (step.completedAt !== undefined) {
        stepJson["completedAt"] = step.completedAt;
      }

      return stepJson;
    }),
  };

  if (plan.outcome !== undefined) {
    json["outcome"] = plan.outcome;
  }

  if (plan.skippedCalls && plan.skippedCalls.length > 0) {
    json["skippedCalls"] = plan.skippedCalls.map(
      (skip: McpCompensatingRollbackSkippedCall): JSONObject => {
        return {
          forwardSequence: skip.forwardSequence,
          serverId: skip.serverId,
          toolName: skip.toolName,
          reason: skip.reason,
        };
      },
    );
  }

  if (plan.startedAt !== undefined) {
    json["startedAt"] = plan.startedAt;
  }

  if (plan.completedAt !== undefined) {
    json["completedAt"] = plan.completedAt;
  }

  if (plan.summary !== undefined) {
    json["summary"] = plan.summary;
  }

  if (plan.errorMessage !== undefined) {
    json["errorMessage"] = plan.errorMessage;
  }

  return json;
}

// ---- Runbook Rollback Config Helpers ---------------------------------------

/*
 * Parses a `RunbookRollbackConfig` from either:
 *   - a direct config object `{ rollbackRunbookId, ... }`, or
 *   - a container JSONB object (such as `AutoRemediationSuggestion.runbookTrackRecord`
 *     or `RunbookExecution.triggerDetails`) holding a `compensatingRollback`
 *     (or `rollback`) property.
 */
export function parseRunbookRollbackConfig(
  value: unknown,
): RunbookRollbackConfig | null {
  if (!isPlainRecord(value)) {
    return null;
  }

  const candidate: Record<string, unknown> = isPlainRecord(
    value["compensatingRollback"],
  )
    ? (value["compensatingRollback"] as Record<string, unknown>)
    : isPlainRecord(value["rollback"])
      ? (value["rollback"] as Record<string, unknown>)
      : value;

  const rollbackRunbookId: string | undefined = readBoundedString(
    candidate["rollbackRunbookId"],
    128,
  );

  if (!rollbackRunbookId) {
    return null;
  }

  const config: RunbookRollbackConfig = {
    rollbackRunbookId,
  };

  const overrides: JSONObject | undefined = sanitizePlainJsonObject(
    candidate["rollbackInputOverrides"],
  );

  if (overrides && Object.keys(overrides).length > 0) {
    config.rollbackInputOverrides = overrides;
  }

  const rawStatus: unknown = candidate["rollbackStatus"];

  if (typeof rawStatus === "string" && ROLLBACK_STATUS_VALUES.has(rawStatus)) {
    config.rollbackStatus = rawStatus as CompensatingRollbackStatus;
  }

  const rollbackExecutionId: string | undefined = readBoundedString(
    candidate["rollbackExecutionId"],
    64,
  );

  if (rollbackExecutionId) {
    config.rollbackExecutionId = rollbackExecutionId;
  }

  const rolledBackAt: string | undefined = readBoundedString(
    candidate["rolledBackAt"],
    40,
  );

  if (rolledBackAt) {
    config.rolledBackAt = rolledBackAt;
  }

  const rollbackError: string | undefined = readBoundedString(
    candidate["rollbackError"],
    MAX_COMPENSATING_ERROR_CHARS,
  );

  if (rollbackError) {
    config.rollbackError = rollbackError;
  }

  return config;
}

export function serializeRunbookRollbackConfig(
  config: RunbookRollbackConfig,
): JSONObject {
  const json: JSONObject = {
    rollbackRunbookId: config.rollbackRunbookId,
  };

  if (
    config.rollbackInputOverrides &&
    Object.keys(config.rollbackInputOverrides).length > 0
  ) {
    json["rollbackInputOverrides"] = config.rollbackInputOverrides;
  }

  if (config.rollbackStatus !== undefined) {
    json["rollbackStatus"] = config.rollbackStatus;
  }

  if (config.rollbackExecutionId !== undefined) {
    json["rollbackExecutionId"] = config.rollbackExecutionId;
  }

  if (config.rolledBackAt !== undefined) {
    json["rolledBackAt"] = config.rolledBackAt;
  }

  if (config.rollbackError !== undefined) {
    json["rollbackError"] = config.rollbackError;
  }

  return json;
}

/*
 * Persists `RunbookRollbackConfig` under `compensatingRollback` inside the
 * existing `AutoRemediationSuggestion.runbookTrackRecord` JSONB column without
 * altering Postgres models or disturbing `parseRemediationTrackRecord`.
 */
export function mergeRunbookRollbackIntoTrackRecord(
  existingTrackRecord: JSONObject | null | undefined,
  config: RunbookRollbackConfig,
): JSONObject {
  const base: JSONObject = sanitizePlainJsonObject(existingTrackRecord) || {};

  // Avoid keeping a stale top-level duplicate if caller originally set it there.
  delete base["rollbackRunbookId"];
  delete base["rollbackInputOverrides"];

  return {
    ...base,
    compensatingRollback: serializeRunbookRollbackConfig(config),
  };
}

export function isRunbookRollbackAlreadyAttempted(
  config: RunbookRollbackConfig | null | undefined,
): boolean {
  return Boolean(
    config?.rollbackStatus &&
      config.rollbackStatus !== CompensatingRollbackStatus.NotAttempted,
  );
}

/*
 * Validates a Runbook compensating rollback target:
 *   - Must be a well-formed UUID.
 *   - Rejects self-rollback cycles (`rollbackRunbookId === forwardRunbookId`).
 */
export function validateRunbookRollbackTarget(data: {
  forwardRunbookId?: string | null | undefined;
  rollbackRunbookId: string;
}): RunbookRollbackTargetValidation {
  const trimmedRollbackId: string = (data.rollbackRunbookId || "").trim();

  if (!UUID_PATTERN.test(trimmedRollbackId)) {
    return {
      valid: false,
      reason: `Configured rollback runbook ID "${trimmedRollbackId || "(empty)"}" is not a valid UUID.`,
    };
  }

  const trimmedForwardId: string = (data.forwardRunbookId || "").trim();

  if (
    trimmedForwardId &&
    trimmedForwardId.toLowerCase() === trimmedRollbackId.toLowerCase()
  ) {
    return {
      valid: false,
      reason:
        "Configured rollback runbook ID matches the remediation runbook itself; self-rollback cycle rejected.",
    };
  }

  return {
    valid: true,
    rollbackRunbookId: trimmedRollbackId.toLowerCase(),
  };
}
