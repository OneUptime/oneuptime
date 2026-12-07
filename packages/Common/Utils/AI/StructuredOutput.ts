import { JSONArray, JSONObject, JSONValue } from "../../Types/JSON";
import {
  describePatternProblem,
  getLinearRegExp,
} from "../LinearRegExp/PatternCache";
import { PatternWorkLimitError } from "../LinearRegExp/PatternProblem";

export const MAX_OUTPUT_SCHEMA_BYTES: number = 32_768;
export const MAX_SCHEMA_DEPTH: number = 16;
export const MAX_VALIDATION_DEPTH: number = 32;
export const MAX_VALIDATION_ERRORS: number = 20;
export const MAX_PATTERN_LENGTH: number = 256;
const WHITESPACE_CHAR_REGEX: RegExp = /\s/;

const SUPPORTED_JSON_SCHEMA_TYPES: ReadonlySet<string> = new Set<string>([
  "object",
  "array",
  "string",
  "number",
  "integer",
  "boolean",
  "null",
]);

const RECOGNIZED_SCHEMA_KEYWORDS: ReadonlyArray<string> = [
  "type",
  "properties",
  "required",
  "items",
  "enum",
  "const",
  "anyOf",
  "oneOf",
  "allOf",
  "not",
  "additionalProperties",
  "minLength",
  "maxLength",
  "minimum",
  "maximum",
  "exclusiveMinimum",
  "exclusiveMaximum",
  "multipleOf",
  "minItems",
  "maxItems",
  "uniqueItems",
  "minProperties",
  "maxProperties",
  "pattern",
  "format",
  "nullable",
];

// Reject nested quantifiers that can trigger exponential backtracking (ReDoS).
const NESTED_QUANTIFIER_PATTERN: RegExp =
  /\((?:[^()\\]|\\.)*[+*](?:[^()\\]|\\.)*\)[+*?{]/;

const UUID_FORMAT_PATTERN: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const EMAIL_FORMAT_PATTERN: RegExp =
  /^[A-Za-z0-9.!#$%&'*+/=?^_`{|}~-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+$/;
const ISO_DATETIME_FORMAT_PATTERN: RegExp =
  /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$/i;

export interface JsonSchemaValidationError {
  path: string;
  message: string;
}

export interface JsonSchemaValidationResult {
  valid: boolean;
  errors: Array<JsonSchemaValidationError>;
}

export type ParseOutputSchemaResult =
  | { valid: true; schema: JSONObject }
  | { valid: false; error: string };

export type JsonExtractionMethod =
  | "direct"
  | "fenced"
  | "embedded"
  | "repaired";

export type ExtractJsonResult =
  | {
      ok: true;
      value: JSONValue;
      rawJson: string;
      method: JsonExtractionMethod;
    }
  | {
      ok: false;
      error: string;
    };

export type ParseAndValidateStructuredOutputResult =
  | {
      ok: true;
      value: JSONValue;
      formattedJson: string;
      method: JsonExtractionMethod;
    }
  | {
      ok: false;
      error: string;
      validationErrors: Array<JsonSchemaValidationError>;
    };

function isPlainObject(value: unknown): value is JSONObject {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function validateSchemaNode(
  node: unknown,
  path: string,
  depth: number,
  requireKeyword: boolean,
): string | null {
  if (depth > MAX_SCHEMA_DEPTH) {
    return `${path}: schema nesting exceeds maximum depth of ${MAX_SCHEMA_DEPTH}.`;
  }

  if (!isPlainObject(node)) {
    return `${path}: schema must be a JSON object.`;
  }

  if (requireKeyword) {
    const hasKeyword: boolean = RECOGNIZED_SCHEMA_KEYWORDS.some(
      (keyword: string): boolean => {
        return Object.prototype.hasOwnProperty.call(node, keyword);
      },
    );

    if (!hasKeyword) {
      return `${path}: schema must specify at least one JSON Schema keyword (such as "type", "properties", "enum", or "anyOf").`;
    }
  }

  if (node["type"] !== undefined) {
    const schemaType: unknown = node["type"];
    if (typeof schemaType === "string") {
      if (!SUPPORTED_JSON_SCHEMA_TYPES.has(schemaType)) {
        return `${path}.type: unsupported type "${schemaType}".`;
      }
    } else if (Array.isArray(schemaType) && schemaType.length > 0) {
      for (const entry of schemaType) {
        if (
          typeof entry !== "string" ||
          !SUPPORTED_JSON_SCHEMA_TYPES.has(entry)
        ) {
          return `${path}.type: unsupported type entry "${String(entry)}".`;
        }
      }
    } else {
      return `${path}.type: must be a supported type name or a non-empty array of type names.`;
    }
  }

  if (node["nullable"] !== undefined && typeof node["nullable"] !== "boolean") {
    return `${path}.nullable: must be a boolean.`;
  }

  if (node["required"] !== undefined) {
    if (
      !Array.isArray(node["required"]) ||
      !node["required"].every((item: unknown): boolean => {
        return typeof item === "string" && item.length > 0;
      })
    ) {
      return `${path}.required: must be an array of non-empty property names.`;
    }
  }

  if (node["properties"] !== undefined) {
    if (!isPlainObject(node["properties"])) {
      return `${path}.properties: must be an object mapping property names to sub-schemas.`;
    }

    for (const [key, subSchema] of Object.entries(node["properties"])) {
      const error: string | null = validateSchemaNode(
        subSchema,
        `${path}.properties.${key}`,
        depth + 1,
        false,
      );
      if (error) {
        return error;
      }
    }
  }

  if (node["additionalProperties"] !== undefined) {
    const additional: unknown = node["additionalProperties"];
    if (typeof additional !== "boolean") {
      const error: string | null = validateSchemaNode(
        additional,
        `${path}.additionalProperties`,
        depth + 1,
        false,
      );
      if (error) {
        return error;
      }
    }
  }

  if (node["items"] !== undefined) {
    const items: unknown = node["items"];
    if (Array.isArray(items)) {
      for (let i: number = 0; i < items.length; i++) {
        const error: string | null = validateSchemaNode(
          items[i],
          `${path}.items[${i}]`,
          depth + 1,
          false,
        );
        if (error) {
          return error;
        }
      }
    } else {
      const error: string | null = validateSchemaNode(
        items,
        `${path}.items`,
        depth + 1,
        false,
      );
      if (error) {
        return error;
      }
    }
  }

  if (node["enum"] !== undefined) {
    if (!Array.isArray(node["enum"]) || node["enum"].length === 0) {
      return `${path}.enum: must be a non-empty array.`;
    }
  }

  for (const combinator of ["anyOf", "oneOf", "allOf"] as const) {
    if (node[combinator] !== undefined) {
      const branches: unknown = node[combinator];
      if (!Array.isArray(branches) || branches.length === 0) {
        return `${path}.${combinator}: must be a non-empty array of sub-schemas.`;
      }
      for (let i: number = 0; i < branches.length; i++) {
        const error: string | null = validateSchemaNode(
          branches[i],
          `${path}.${combinator}[${i}]`,
          depth + 1,
          false,
        );
        if (error) {
          return error;
        }
      }
    }
  }

  if (node["not"] !== undefined) {
    const error: string | null = validateSchemaNode(
      node["not"],
      `${path}.not`,
      depth + 1,
      false,
    );
    if (error) {
      return error;
    }
  }

  if (node["pattern"] !== undefined) {
    const pattern: unknown = node["pattern"];
    if (typeof pattern !== "string") {
      return `${path}.pattern: must be a string.`;
    }
    if (pattern.length > MAX_PATTERN_LENGTH) {
      return `${path}.pattern: exceeds maximum length of ${MAX_PATTERN_LENGTH} characters.`;
    }
    if (NESTED_QUANTIFIER_PATTERN.test(pattern)) {
      return `${path}.pattern: unsafe nested quantifier regex is not allowed.`;
    }
    /*
     * A schema's pattern is written by a project's people - the output
     * schema of a Runbook's or a Workflow's AI step - so it is compiled as it
     * will run: on the linear-time matcher, which refuses a back-reference.
     */
    try {
      getLinearRegExp(pattern);
    } catch (error: unknown) {
      const problem: string | null = describePatternProblem(error);

      return problem === null
        ? `${path}.pattern: invalid regular expression.`
        : `${path}.pattern: ${problem}`;
    }
  }

  for (const countKey of [
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "minProperties",
    "maxProperties",
  ] as const) {
    if (node[countKey] !== undefined) {
      const value: unknown = node[countKey];
      if (typeof value !== "number" || !Number.isInteger(value) || value < 0) {
        return `${path}.${countKey}: must be a non-negative integer.`;
      }
    }
  }

  for (const boundKey of [
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
  ] as const) {
    if (node[boundKey] !== undefined) {
      const value: unknown = node[boundKey];
      const allowBoolean: boolean =
        boundKey === "exclusiveMinimum" || boundKey === "exclusiveMaximum";
      if (allowBoolean && typeof value === "boolean") {
        continue;
      }
      if (typeof value !== "number" || !Number.isFinite(value)) {
        return `${path}.${boundKey}: must be a finite number.`;
      }
    }
  }

  if (node["multipleOf"] !== undefined) {
    const value: unknown = node["multipleOf"];
    if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
      return `${path}.multipleOf: must be a positive finite number.`;
    }
  }

  if (
    node["uniqueItems"] !== undefined &&
    typeof node["uniqueItems"] !== "boolean"
  ) {
    return `${path}.uniqueItems: must be a boolean.`;
  }

  if (node["format"] !== undefined && typeof node["format"] !== "string") {
    return `${path}.format: must be a string.`;
  }

  return null;
}

export function parseOutputJsonSchema(input: unknown): ParseOutputSchemaResult {
  if (input === undefined || input === null || input === "") {
    return { valid: false, error: "Output JSON Schema is empty." };
  }

  let parsed: unknown = input;

  if (typeof input === "string") {
    const trimmed: string = input.trim();
    if (!trimmed) {
      return { valid: false, error: "Output JSON Schema is empty." };
    }
    if (Buffer.byteLength(trimmed, "utf8") > MAX_OUTPUT_SCHEMA_BYTES) {
      return {
        valid: false,
        error: `Output JSON Schema exceeds the ${MAX_OUTPUT_SCHEMA_BYTES} byte maximum.`,
      };
    }
    try {
      parsed = JSON.parse(trimmed);
    } catch (err) {
      return {
        valid: false,
        error: `Output JSON Schema must be valid JSON: ${
          err instanceof Error ? err.message : String(err)
        }`,
      };
    }
  }

  if (!isPlainObject(parsed)) {
    return {
      valid: false,
      error: "Output JSON Schema must be a JSON object.",
    };
  }

  let serialized: string;
  try {
    serialized = JSON.stringify(parsed);
  } catch {
    return {
      valid: false,
      error: "Output JSON Schema could not be serialized as JSON.",
    };
  }

  if (Buffer.byteLength(serialized, "utf8") > MAX_OUTPUT_SCHEMA_BYTES) {
    return {
      valid: false,
      error: `Output JSON Schema exceeds the ${MAX_OUTPUT_SCHEMA_BYTES} byte maximum.`,
    };
  }

  const schemaError: string | null = validateSchemaNode(parsed, "$", 0, true);

  if (schemaError) {
    return { valid: false, error: schemaError };
  }

  return { valid: true, schema: parsed };
}

/*
 * Strip JSON-incompatible single-line/block comments and trailing commas before
 * `}` or `]` outside double-quoted strings. Pure token scan: never evaluates JS
 * expressions or coerces unquoted identifiers.
 */
export function stripJsonCommentsAndTrailingCommas(text: string): string {
  const withoutComments: Array<string> = [];
  let inString: boolean = false;
  let escaped: boolean = false;
  let i: number = 0;

  while (i < text.length) {
    const ch: string = text[i]!;
    const next: string = i + 1 < text.length ? text[i + 1]! : "";

    if (inString) {
      withoutComments.push(ch);
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      i++;
      continue;
    }

    if (ch === '"') {
      inString = true;
      withoutComments.push(ch);
      i++;
      continue;
    }

    if (ch === "/" && next === "/") {
      i += 2;
      while (i < text.length && text[i] !== "\n" && text[i] !== "\r") {
        i++;
      }
      continue;
    }

    if (ch === "/" && next === "*") {
      i += 2;
      while (i + 1 < text.length && !(text[i] === "*" && text[i + 1] === "/")) {
        i++;
      }
      i = Math.min(text.length, i + 2);
      continue;
    }

    withoutComments.push(ch);
    i++;
  }

  const cleaned: string = withoutComments.join("");
  const result: Array<string> = [];
  inString = false;
  escaped = false;

  for (let index: number = 0; index < cleaned.length; index++) {
    const ch: string = cleaned[index]!;

    if (inString) {
      result.push(ch);
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      continue;
    }

    if (ch === '"') {
      inString = true;
      result.push(ch);
      continue;
    }

    if (ch === ",") {
      let lookahead: number = index + 1;
      while (
        lookahead < cleaned.length &&
        WHITESPACE_CHAR_REGEX.test(cleaned[lookahead] || "")
      ) {
        lookahead++;
      }
      const nextToken: string = cleaned[lookahead] || "";
      if (nextToken === "}" || nextToken === "]") {
        continue;
      }
    }

    result.push(ch);
  }

  return result.join("");
}

function tryStrictParse(
  raw: string,
): { ok: true; value: JSONValue } | { ok: false } {
  try {
    return { ok: true, value: JSON.parse(raw) as JSONValue };
  } catch {
    return { ok: false };
  }
}

function tryRepairedParse(
  raw: string,
): { ok: true; value: JSONValue; repairedRaw: string } | { ok: false } {
  const cleaned: string = stripJsonCommentsAndTrailingCommas(raw).trim();
  if (!cleaned) {
    return { ok: false };
  }

  try {
    return {
      ok: true,
      value: JSON.parse(cleaned) as JSONValue,
      repairedRaw: cleaned,
    };
  } catch {
    return { ok: false };
  }
}

interface JsonCandidate {
  raw: string;
  source: "direct" | "fenced" | "embedded";
}

function extractMarkdownFencedBlocks(text: string): Array<string> {
  const jsonTagged: Array<string> = [];
  const untagged: Array<string> = [];
  const otherTagged: Array<string> = [];
  const fenceRegex: RegExp = /```([a-zA-Z0-9_-]*)[ \t]*\r?\n([\s\S]*?)```/g;

  for (const match of text.matchAll(fenceRegex)) {
    const lang: string = (match[1] || "").trim().toLowerCase();
    const body: string = (match[2] || "").trim();
    if (!body) {
      continue;
    }
    if (lang === "json" || lang === "jsonc") {
      jsonTagged.push(body);
    } else if (!lang) {
      untagged.push(body);
    } else {
      otherTagged.push(body);
    }
  }

  return [...jsonTagged, ...untagged, ...otherTagged];
}

function extractBalancedJsonSnippets(text: string): Array<string> {
  const snippets: Array<string> = [];
  let cursor: number = 0;

  while (cursor < text.length && snippets.length < 16) {
    const ch: string = text[cursor]!;
    if (ch !== "{" && ch !== "[") {
      cursor++;
      continue;
    }

    const stack: Array<string> = [ch === "{" ? "}" : "]"];
    let inString: boolean = false;
    let escaped: boolean = false;
    let end: number = -1;

    for (let i: number = cursor + 1; i < text.length; i++) {
      const current: string = text[i]!;

      if (inString) {
        if (escaped) {
          escaped = false;
        } else if (current === "\\") {
          escaped = true;
        } else if (current === '"') {
          inString = false;
        }
        continue;
      }

      if (current === '"') {
        inString = true;
        continue;
      }

      if (current === "{") {
        stack.push("}");
      } else if (current === "[") {
        stack.push("]");
      } else if (current === "}" || current === "]") {
        if (stack[stack.length - 1] !== current) {
          break;
        }
        stack.pop();
        if (stack.length === 0) {
          end = i;
          break;
        }
      }
    }

    if (end !== -1) {
      snippets.push(text.slice(cursor, end + 1));
      cursor = end + 1;
    } else {
      cursor++;
    }
  }

  return snippets;
}

function collectJsonCandidates(text: string): Array<JsonCandidate> {
  const trimmed: string = text.trim();
  if (!trimmed) {
    return [];
  }

  const seen: Set<string> = new Set<string>();
  const candidates: Array<JsonCandidate> = [];

  const add: (raw: string, source: JsonCandidate["source"]) => void = (
    raw: string,
    source: JsonCandidate["source"],
  ): void => {
    const normalized: string = raw.trim();
    if (!normalized || seen.has(normalized)) {
      return;
    }
    seen.add(normalized);
    candidates.push({ raw: normalized, source });
  };

  add(trimmed, "direct");

  for (const block of extractMarkdownFencedBlocks(trimmed)) {
    add(block, "fenced");
  }

  for (const snippet of extractBalancedJsonSnippets(trimmed)) {
    add(snippet, "embedded");
  }

  return candidates;
}

export function extractJsonFromText(text: string): ExtractJsonResult {
  const trimmed: string = (text || "").trim();
  if (!trimmed) {
    return { ok: false, error: "Response was empty; expected JSON." };
  }

  const candidates: Array<JsonCandidate> = collectJsonCandidates(trimmed);

  // First pass: strict JSON.parse in priority order (direct -> fenced -> embedded).
  for (const candidate of candidates) {
    const strict: { ok: true; value: JSONValue } | { ok: false } =
      tryStrictParse(candidate.raw);
    if (strict.ok) {
      return {
        ok: true,
        value: strict.value,
        rawJson: candidate.raw,
        method: candidate.source,
      };
    }
  }

  // Second pass: safe syntax repair (comments and trailing commas only).
  for (const candidate of candidates) {
    const repaired:
      | { ok: true; value: JSONValue; repairedRaw: string }
      | { ok: false } = tryRepairedParse(candidate.raw);
    if (repaired.ok) {
      return {
        ok: true,
        value: repaired.value,
        rawJson: repaired.repairedRaw,
        method: "repaired",
      };
    }
  }

  return {
    ok: false,
    error: "Response did not contain valid JSON.",
  };
}

function deepEqual(a: unknown, b: unknown): boolean {
  if (a === b) {
    return true;
  }

  if (a === null || b === null || typeof a !== typeof b) {
    return false;
  }

  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) {
      return false;
    }
    for (let i: number = 0; i < a.length; i++) {
      if (!deepEqual(a[i], b[i])) {
        return false;
      }
    }
    return true;
  }

  if (typeof a === "object" && typeof b === "object") {
    const recordA: Record<string, unknown> = a as Record<string, unknown>;
    const recordB: Record<string, unknown> = b as Record<string, unknown>;
    const keysA: Array<string> = Object.keys(recordA);
    const keysB: Array<string> = Object.keys(recordB);
    if (keysA.length !== keysB.length) {
      return false;
    }
    for (const key of keysA) {
      if (
        !Object.prototype.hasOwnProperty.call(recordB, key) ||
        !deepEqual(recordA[key], recordB[key])
      ) {
        return false;
      }
    }
    return true;
  }

  return false;
}

function getJsonValueType(value: unknown): string {
  if (value === null) {
    return "null";
  }
  if (Array.isArray(value)) {
    return "array";
  }
  return typeof value;
}

function matchesSchemaType(value: unknown, expectedType: string): boolean {
  switch (expectedType) {
    case "null":
      return value === null;
    case "boolean":
      return typeof value === "boolean";
    case "string":
      return typeof value === "string";
    case "number":
      return typeof value === "number" && Number.isFinite(value);
    case "integer":
      return typeof value === "number" && Number.isInteger(value);
    case "array":
      return Array.isArray(value);
    case "object":
      return isPlainObject(value);
    default:
      return false;
  }
}

function validateStringFormat(value: string, format: string): boolean {
  switch (format) {
    case "uuid":
      return UUID_FORMAT_PATTERN.test(value);
    case "email":
      return EMAIL_FORMAT_PATTERN.test(value);
    case "date-time":
      return (
        ISO_DATETIME_FORMAT_PATTERN.test(value) &&
        !Number.isNaN(Date.parse(value))
      );
    case "uri":
      try {
        const parsed: URL = new URL(value);
        return Boolean(parsed.protocol);
      } catch {
        return false;
      }
    default:
      // Unknown format annotations are ignored per JSON Schema specification.
      return true;
  }
}

function validateValueRecursive(
  value: unknown,
  schema: JSONObject,
  path: string,
  depth: number,
  errors: Array<JsonSchemaValidationError>,
): void {
  if (errors.length >= MAX_VALIDATION_ERRORS) {
    return;
  }

  if (depth > MAX_VALIDATION_DEPTH) {
    errors.push({
      path,
      message: `value nesting exceeds maximum depth of ${MAX_VALIDATION_DEPTH}`,
    });
    return;
  }

  const pushError: (errorPath: string, message: string) => void = (
    errorPath: string,
    message: string,
  ): void => {
    if (errors.length < MAX_VALIDATION_ERRORS) {
      errors.push({ path: errorPath, message });
    }
  };

  if (schema["nullable"] === true && value === null) {
    return;
  }

  if (schema["type"] !== undefined) {
    const allowedTypes: Array<string> = Array.isArray(schema["type"])
      ? (schema["type"] as Array<string>)
      : [schema["type"] as string];

    const matchesAny: boolean = allowedTypes.some((t: string): boolean => {
      return matchesSchemaType(value, t);
    });

    if (!matchesAny) {
      pushError(
        path,
        `expected type ${allowedTypes.join(" | ")}, got ${getJsonValueType(value)}`,
      );
      return;
    }
  }

  if (Object.prototype.hasOwnProperty.call(schema, "const")) {
    if (!deepEqual(value, schema["const"])) {
      pushError(
        path,
        `expected constant value ${JSON.stringify(schema["const"])}`,
      );
    }
  }

  if (Array.isArray(schema["enum"])) {
    const allowedValues: JSONArray = schema["enum"] as JSONArray;
    const found: boolean = allowedValues.some(
      (candidate: JSONValue): boolean => {
        return deepEqual(value, candidate);
      },
    );
    if (!found) {
      pushError(
        path,
        `expected one of ${JSON.stringify(allowedValues)}, got ${JSON.stringify(value)}`,
      );
    }
  }

  if (typeof value === "string") {
    if (
      typeof schema["minLength"] === "number" &&
      value.length < schema["minLength"]
    ) {
      pushError(
        path,
        `string length ${value.length} is less than minimum ${schema["minLength"]}`,
      );
    }
    if (
      typeof schema["maxLength"] === "number" &&
      value.length > schema["maxLength"]
    ) {
      pushError(
        path,
        `string length ${value.length} exceeds maximum ${schema["maxLength"]}`,
      );
    }
    if (typeof schema["pattern"] === "string") {
      // A project's pattern: run on the linear-time matcher, as it was saved.
      try {
        if (!getLinearRegExp(schema["pattern"]).test(value)) {
          pushError(
            path,
            `string does not match pattern /${schema["pattern"]}/`,
          );
        }
      } catch (error: unknown) {
        pushError(
          path,
          error instanceof PatternWorkLimitError
            ? `string could not be checked against pattern /${schema["pattern"]}/ within the work a check may take`
            : "invalid regex pattern in schema",
        );
      }
    }
    if (typeof schema["format"] === "string") {
      if (!validateStringFormat(value, schema["format"])) {
        pushError(path, `string does not match format "${schema["format"]}"`);
      }
    }
  }

  if (typeof value === "number" && Number.isFinite(value)) {
    if (typeof schema["minimum"] === "number") {
      const exclusive: boolean = schema["exclusiveMinimum"] === true;
      if (exclusive ? value <= schema["minimum"] : value < schema["minimum"]) {
        pushError(
          path,
          `number ${value} must be ${exclusive ? "greater than" : ">="} ${schema["minimum"]}`,
        );
      }
    }
    if (typeof schema["exclusiveMinimum"] === "number") {
      if (value <= schema["exclusiveMinimum"]) {
        pushError(
          path,
          `number ${value} must be greater than ${schema["exclusiveMinimum"]}`,
        );
      }
    }
    if (typeof schema["maximum"] === "number") {
      const exclusive: boolean = schema["exclusiveMaximum"] === true;
      if (exclusive ? value >= schema["maximum"] : value > schema["maximum"]) {
        pushError(
          path,
          `number ${value} must be ${exclusive ? "less than" : "<="} ${schema["maximum"]}`,
        );
      }
    }
    if (typeof schema["exclusiveMaximum"] === "number") {
      if (value >= schema["exclusiveMaximum"]) {
        pushError(
          path,
          `number ${value} must be less than ${schema["exclusiveMaximum"]}`,
        );
      }
    }
    if (typeof schema["multipleOf"] === "number" && schema["multipleOf"] > 0) {
      const quotient: number = value / schema["multipleOf"];
      if (Math.abs(quotient - Math.round(quotient)) > 1e-9) {
        pushError(
          path,
          `number ${value} must be a multiple of ${schema["multipleOf"]}`,
        );
      }
    }
  }

  if (Array.isArray(value)) {
    if (
      typeof schema["minItems"] === "number" &&
      value.length < schema["minItems"]
    ) {
      pushError(
        path,
        `array length ${value.length} is less than minItems ${schema["minItems"]}`,
      );
    }
    if (
      typeof schema["maxItems"] === "number" &&
      value.length > schema["maxItems"]
    ) {
      pushError(
        path,
        `array length ${value.length} exceeds maxItems ${schema["maxItems"]}`,
      );
    }
    if (schema["uniqueItems"] === true) {
      for (let i: number = 0; i < value.length; i++) {
        for (let j: number = i + 1; j < value.length; j++) {
          if (deepEqual(value[i], value[j])) {
            pushError(
              `${path}[${j}]`,
              `duplicate array item (matches index ${i})`,
            );
            break;
          }
        }
      }
    }
    if (schema["items"] !== undefined) {
      if (Array.isArray(schema["items"])) {
        const tupleSchemas: Array<JSONObject> = schema[
          "items"
        ] as Array<JSONObject>;
        for (
          let i: number = 0;
          i < Math.min(value.length, tupleSchemas.length);
          i++
        ) {
          validateValueRecursive(
            value[i],
            tupleSchemas[i]!,
            `${path}[${i}]`,
            depth + 1,
            errors,
          );
        }
      } else if (isPlainObject(schema["items"])) {
        for (let i: number = 0; i < value.length; i++) {
          validateValueRecursive(
            value[i],
            schema["items"],
            `${path}[${i}]`,
            depth + 1,
            errors,
          );
        }
      }
    }
  }

  if (isPlainObject(value)) {
    const keys: Array<string> = Object.keys(value);

    if (
      typeof schema["minProperties"] === "number" &&
      keys.length < schema["minProperties"]
    ) {
      pushError(
        path,
        `object has ${keys.length} properties, minimum is ${schema["minProperties"]}`,
      );
    }
    if (
      typeof schema["maxProperties"] === "number" &&
      keys.length > schema["maxProperties"]
    ) {
      pushError(
        path,
        `object has ${keys.length} properties, maximum is ${schema["maxProperties"]}`,
      );
    }

    if (Array.isArray(schema["required"])) {
      for (const reqKey of schema["required"] as Array<string>) {
        if (
          !Object.prototype.hasOwnProperty.call(value, reqKey) ||
          value[reqKey] === undefined
        ) {
          pushError(`${path}.${reqKey}`, "required property is missing");
        }
      }
    }

    const properties: JSONObject | undefined = isPlainObject(
      schema["properties"],
    )
      ? schema["properties"]
      : undefined;

    if (properties) {
      for (const [propKey, propSchema] of Object.entries(properties)) {
        if (
          Object.prototype.hasOwnProperty.call(value, propKey) &&
          value[propKey] !== undefined &&
          isPlainObject(propSchema)
        ) {
          validateValueRecursive(
            value[propKey],
            propSchema,
            `${path}.${propKey}`,
            depth + 1,
            errors,
          );
        }
      }
    }

    if (schema["additionalProperties"] !== undefined) {
      for (const key of keys) {
        if (
          properties &&
          Object.prototype.hasOwnProperty.call(properties, key)
        ) {
          continue;
        }
        if (schema["additionalProperties"] === false) {
          pushError(`${path}.${key}`, "additional property is not allowed");
        } else if (isPlainObject(schema["additionalProperties"])) {
          validateValueRecursive(
            value[key],
            schema["additionalProperties"],
            `${path}.${key}`,
            depth + 1,
            errors,
          );
        }
      }
    }
  }

  if (Array.isArray(schema["allOf"])) {
    for (const subSchema of schema["allOf"] as Array<JSONObject>) {
      if (isPlainObject(subSchema)) {
        validateValueRecursive(value, subSchema, path, depth + 1, errors);
      }
    }
  }

  if (Array.isArray(schema["anyOf"])) {
    const branches: Array<JSONObject> = schema["anyOf"] as Array<JSONObject>;
    const matched: boolean = branches.some((branch: JSONObject): boolean => {
      const branchErrors: Array<JsonSchemaValidationError> = [];
      validateValueRecursive(value, branch, path, depth + 1, branchErrors);
      return branchErrors.length === 0;
    });
    if (!matched) {
      pushError(path, "value did not match any schema in anyOf");
    }
  }

  if (Array.isArray(schema["oneOf"])) {
    const branches: Array<JSONObject> = schema["oneOf"] as Array<JSONObject>;
    let matchCount: number = 0;
    for (const branch of branches) {
      const branchErrors: Array<JsonSchemaValidationError> = [];
      validateValueRecursive(value, branch, path, depth + 1, branchErrors);
      if (branchErrors.length === 0) {
        matchCount++;
      }
    }
    if (matchCount !== 1) {
      pushError(
        path,
        `value must match exactly one schema in oneOf (matched ${matchCount})`,
      );
    }
  }

  if (isPlainObject(schema["not"])) {
    const notErrors: Array<JsonSchemaValidationError> = [];
    validateValueRecursive(value, schema["not"], path, depth + 1, notErrors);
    if (notErrors.length === 0) {
      pushError(path, "value must not match the schema in not");
    }
  }
}

export function validateAgainstJsonSchema(
  value: JSONValue,
  schema: JSONObject,
): JsonSchemaValidationResult {
  const errors: Array<JsonSchemaValidationError> = [];
  validateValueRecursive(value, schema, "$", 0, errors);
  return {
    valid: errors.length === 0,
    errors,
  };
}

export function formatSchemaValidationErrors(
  errors: ReadonlyArray<JsonSchemaValidationError>,
): string {
  if (errors.length === 0) {
    return "Output did not match the configured JSON schema.";
  }

  return errors
    .slice(0, 8)
    .map((err: JsonSchemaValidationError): string => {
      return `${err.path}: ${err.message}`;
    })
    .join("; ");
}

export function parseAndValidateStructuredOutput(
  text: string,
  schema: JSONObject,
): ParseAndValidateStructuredOutputResult {
  const trimmed: string = (text || "").trim();
  if (!trimmed) {
    return {
      ok: false,
      error: "AI response was empty; expected JSON matching the output schema.",
      validationErrors: [],
    };
  }

  const candidates: Array<JsonCandidate> = collectJsonCandidates(trimmed);
  let firstValidationFailure: {
    errors: Array<JsonSchemaValidationError>;
  } | null = null;

  const tryParsed: (
    value: JSONValue,
    method: JsonExtractionMethod,
  ) => ParseAndValidateStructuredOutputResult | null = (
    value: JSONValue,
    method: JsonExtractionMethod,
  ): ParseAndValidateStructuredOutputResult | null => {
    const validation: JsonSchemaValidationResult = validateAgainstJsonSchema(
      value,
      schema,
    );
    if (validation.valid) {
      return {
        ok: true,
        value,
        formattedJson: JSON.stringify(value, null, 2),
        method,
      };
    }
    if (!firstValidationFailure) {
      firstValidationFailure = { errors: validation.errors };
    }
    return null;
  };

  for (const candidate of candidates) {
    const strict: { ok: true; value: JSONValue } | { ok: false } =
      tryStrictParse(candidate.raw);
    if (strict.ok) {
      const matched: ParseAndValidateStructuredOutputResult | null = tryParsed(
        strict.value,
        candidate.source,
      );
      if (matched) {
        return matched;
      }
    }
  }

  for (const candidate of candidates) {
    const repaired:
      | { ok: true; value: JSONValue; repairedRaw: string }
      | { ok: false } = tryRepairedParse(candidate.raw);
    if (repaired.ok) {
      const matched: ParseAndValidateStructuredOutputResult | null = tryParsed(
        repaired.value,
        "repaired",
      );
      if (matched) {
        return matched;
      }
    }
  }

  if (firstValidationFailure) {
    const failures: Array<JsonSchemaValidationError> = (
      firstValidationFailure as { errors: Array<JsonSchemaValidationError> }
    ).errors;
    return {
      ok: false,
      error: `AI structured output failed JSON Schema validation: ${formatSchemaValidationErrors(failures)}`,
      validationErrors: failures,
    };
  }

  return {
    ok: false,
    error: "AI response did not contain valid JSON matching the output schema.",
    validationErrors: [],
  };
}

export function buildStructuredOutputInstructions(schema: JSONObject): string {
  const serializedSchema: string = JSON.stringify(schema, null, 2);

  return [
    "# Structured Output Requirement",
    "Your final response MUST be a single valid JSON value conforming strictly to this JSON Schema.",
    "Return ONLY raw JSON with no markdown code fences, no preamble, and no trailing commentary.",
    serializedSchema,
  ].join("\n");
}

export function buildStructuredOutputRepairPrompt(data: {
  error: string;
  validationErrors: ReadonlyArray<JsonSchemaValidationError>;
  schema: JSONObject;
}): string {
  const detail: string =
    data.validationErrors.length > 0
      ? formatSchemaValidationErrors(data.validationErrors)
      : data.error;

  return [
    `Your previous response could not be accepted as valid structured JSON: ${detail}`,
    "Return ONLY a single valid JSON value that strictly satisfies the required JSON Schema, with no markdown code fences or extra text.",
    JSON.stringify(data.schema, null, 2),
  ].join("\n");
}
