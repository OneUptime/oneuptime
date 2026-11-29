import Dictionary from "Common/Types/Dictionary";
import Includes from "Common/Types/BaseDatabase/Includes";
import QueryOperator from "Common/Types/BaseDatabase/QueryOperator";
import Search from "Common/Types/BaseDatabase/Search";
import {
  LogFilter,
  queryStringToFilter,
} from "Common/Types/Log/LogQueryToFilter";
import {
  SearchQueryValue,
  SearchToken,
  SearchTokenType,
  parseSearchQuery,
  predicateToQueryValue,
} from "Common/Types/Telemetry/TelemetrySearchQuery";
import { DictionaryEntryValue } from "Common/UI/Components/Dictionary/DictionaryFilterOperator";

export interface ParsedLogFilterExpression {
  bodyContains?: string | undefined;
  severityFilters?: Array<string> | undefined;
  attributeFilters: Dictionary<DictionaryEntryValue>;
}

export interface ParsedTraceFilterExpression {
  spanNameContains?: string | undefined;
  attributeFilters: Dictionary<DictionaryEntryValue>;
}

const TRACE_FIELD_ALIASES: Record<string, string> = {
  name: "name",
  span: "name",
  spanname: "name",
  status: "statusCode",
  statuscode: "statusCode",
  kind: "kind",
  service: "service.name",
};

const TRACE_KNOWN_FIELD_KEYS: Set<string> = new Set(
  Object.keys(TRACE_FIELD_ALIASES),
);

function extractTextFromBodyValue(value: unknown): string {
  if (typeof value === "string") {
    return value.trim();
  }

  if (value instanceof Search) {
    return String(value.value || "").trim();
  }

  if (Array.isArray(value)) {
    return value
      .map((entry: unknown): string => {
        return extractTextFromBodyValue(entry);
      })
      .filter(Boolean)
      .join(" ");
  }

  return "";
}

function toDictionaryEntryValue(
  raw: unknown,
): DictionaryEntryValue | undefined {
  if (
    typeof raw === "string" ||
    typeof raw === "number" ||
    typeof raw === "boolean" ||
    raw instanceof QueryOperator
  ) {
    return raw;
  }

  if (Array.isArray(raw) && raw.length > 0) {
    return toDictionaryEntryValue(raw[0]);
  }

  return undefined;
}

/*
 * Parse a Logs Explorer filter query (e.g. `severity:error @service.name:api*
 * "connection refused"`) into the structured fields a LogChart widget stores:
 * full-text body search, severity list, and operator-backed attribute filters.
 */
export function parseLogFilterExpression(
  expression: string,
): ParsedLogFilterExpression {
  const trimmed: string = (expression || "").trim();

  if (!trimmed) {
    return { attributeFilters: {} };
  }

  const parsed: LogFilter = queryStringToFilter(trimmed);
  const bodyContains: string = extractTextFromBodyValue(parsed.body);

  let severityFilters: Array<string> | undefined = undefined;
  if (typeof parsed.severityText === "string" && parsed.severityText.trim()) {
    severityFilters = [parsed.severityText.trim()];
  } else if (parsed.severityText instanceof Includes) {
    severityFilters = parsed.severityText.values
      .map((v: unknown): string => {
        return String(v).trim();
      })
      .filter(Boolean);
  }

  const attributeFilters: Dictionary<DictionaryEntryValue> = {};
  for (const [key, rawValue] of Object.entries(parsed.attributes || {})) {
    const entry: DictionaryEntryValue | undefined =
      toDictionaryEntryValue(rawValue);
    if (entry !== undefined) {
      attributeFilters[key] = entry;
    }
  }

  return {
    ...(bodyContains ? { bodyContains } : {}),
    ...(severityFilters && severityFilters.length > 0
      ? { severityFilters }
      : {}),
    attributeFilters,
  };
}

/*
 * Parse a Traces Explorer filter query (e.g. `name:checkout @http.status_code:>=500
 * @service.name:api*`) into the structured fields a TraceChart / TraceTable
 * widget stores: span name search + operator-backed attribute filters.
 */
export function parseTraceFilterExpression(
  expression: string,
): ParsedTraceFilterExpression {
  const trimmed: string = (expression || "").trim();

  if (!trimmed) {
    return { attributeFilters: {} };
  }

  const tokens: Array<SearchToken> = parseSearchQuery(trimmed, {
    knownFieldKeys: TRACE_KNOWN_FIELD_KEYS,
    fieldAliases: TRACE_FIELD_ALIASES,
  });

  const nameParts: Array<string> = [];
  const attributeFilters: Dictionary<DictionaryEntryValue> = {};

  for (const token of tokens) {
    if (token.type === SearchTokenType.FreeText) {
      if (token.predicate.value.trim()) {
        nameParts.push(token.predicate.value.trim());
      }
      continue;
    }

    if (token.type === SearchTokenType.Field && token.key === "name") {
      const value: string = token.predicate.value
        .replace(/^\*+|\*+$/g, "")
        .trim();
      if (value) {
        nameParts.push(value);
      }
      continue;
    }

    const compiled: SearchQueryValue = predicateToQueryValue(token.predicate);
    const entry: DictionaryEntryValue | undefined =
      toDictionaryEntryValue(compiled);
    if (entry !== undefined) {
      attributeFilters[token.key] = entry;
    }
  }

  const spanNameContains: string = nameParts.join(" ").trim();

  return {
    ...(spanNameContains ? { spanNameContains } : {}),
    attributeFilters,
  };
}
