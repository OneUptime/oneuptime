/**
 * Input Normalizer
 *
 * Accepts ergonomic plain string inputs for OneUptime's typed DateTime and
 * Color fields in MCP tool calls and normalizes them into the `{ _type, value }`
 * envelopes that the OneUptime REST API expects.
 *
 * Callers may send either:
 *   - Plain ISO-8601 date string ("2026-07-04T00:00:00Z" or "2026-07-04")
 *     -> { _type: "DateTime", value: "2026-07-04T00:00:00.000Z" }
 *   - Plain hex color string ("#ff0000" or "#f00")
 *     -> { _type: "Color", value: "#ff0000" }
 *   - Or the existing OneUptime envelope ({ _type: "DateTime"|"Color", value })
 *     -> passed through untouched.
 */

import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AnalyticsColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import {
  getTableColumns,
  TableColumnMetadata,
} from "Common/Types/Database/TableColumn";
import TableColumnType from "Common/Types/Database/TableColumnType";
import { JSONObject, JSONValue, ObjectType } from "Common/Types/JSON";
import { findModelClass } from "../Services/SelectFieldGenerator";
import ModelType from "../Types/ModelType";

/*
 * Strict ISO-8601 date or date-time format so arbitrary strings such as
 * "tomorrow" or "12345" are rejected with a clear error instead of being
 * silently misinterpreted by V8's permissive Date.parse.
 */
const ISO_DATE_PATTERN: RegExp =
  /^\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}(?::\d{2}(?:\.\d{1,9})?)?(?:Z|[+-]\d{2}:?\d{2})?)?$/;

const HEX_COLOR_PATTERN: RegExp = /^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/;

type NormalizableKind = "DateTime" | "Color";

// Cache per (modelType, tableName) since model schemas never change at runtime.
const columnKindsCache: Map<string, Map<string, NormalizableKind>> = new Map();

function getNormalizableColumns(
  tableName: string,
  modelType: ModelType,
): Map<string, NormalizableKind> {
  const cacheKey: string = `${modelType}:${tableName}`;
  const cached: Map<string, NormalizableKind> | undefined =
    columnKindsCache.get(cacheKey);

  if (cached) {
    return cached;
  }

  const kinds: Map<string, NormalizableKind> = new Map();
  const ModelClass:
    | { new (): DatabaseBaseModel }
    | { new (): AnalyticsBaseModel }
    | null = findModelClass(tableName, modelType);

  if (ModelClass && modelType === ModelType.Database) {
    const columns: Record<string, TableColumnMetadata> = getTableColumns(
      new ModelClass() as DatabaseBaseModel,
    );

    for (const [name, column] of Object.entries(columns)) {
      if (column.type === TableColumnType.Date) {
        kinds.set(name, "DateTime");
      } else if (column.type === TableColumnType.Color) {
        kinds.set(name, "Color");
      }
    }
  } else if (ModelClass && modelType === ModelType.Analytics) {
    for (const column of (
      new ModelClass() as AnalyticsBaseModel
    ).getTableColumns()) {
      if (column.type === AnalyticsColumnType.Date) {
        kinds.set(column.key, "DateTime");
      }
    }
  }

  columnKindsCache.set(cacheKey, kinds);
  return kinds;
}

/**
 * Parse and normalize a plain ISO-8601 date string into a `{ _type: "DateTime", value }` envelope.
 */
export function normalizeIsoDateString(
  fieldName: string,
  rawValue: string,
): JSONObject {
  const trimmed: string = rawValue.trim();

  if (!ISO_DATE_PATTERN.test(trimmed)) {
    throw new Error(
      `Invalid date for '${fieldName}': expected an ISO-8601 timestamp such as "2026-07-04T00:00:00Z" or {"_type":"DateTime","value":"2026-07-04T00:00:00Z"}.`,
    );
  }

  const normalizedInput: string = trimmed.includes(" ")
    ? trimmed.replace(" ", "T")
    : trimmed;
  const parsedMs: number = Date.parse(normalizedInput);

  if (Number.isNaN(parsedMs)) {
    throw new Error(
      `Invalid date for '${fieldName}': "${rawValue}" is not a valid calendar date.`,
    );
  }

  const parsedDate: Date = new Date(parsedMs);

  /*
   * Guard against JS Date rollover (e.g. "2026-02-30" silently becoming
   * "2026-03-02") by confirming the parsed UTC year-month-day matches when a
   * date-only or UTC string was given.
   */
  const datePartMatch: RegExpMatchArray | null = trimmed.match(
    /^(\d{4})-(\d{2})-(\d{2})(?:$|T.*Z$)/,
  );
  if (datePartMatch) {
    const year: number = Number(datePartMatch[1]);
    const month: number = Number(datePartMatch[2]);
    const day: number = Number(datePartMatch[3]);
    if (
      parsedDate.getUTCFullYear() !== year ||
      parsedDate.getUTCMonth() + 1 !== month ||
      parsedDate.getUTCDate() !== day
    ) {
      throw new Error(
        `Invalid date for '${fieldName}': "${rawValue}" is not a valid calendar date.`,
      );
    }
  }

  return {
    _type: ObjectType.DateTime,
    value: parsedDate.toISOString(),
  };
}

/**
 * Parse and normalize a plain hex color string ("#f00" or "#ff0000") into a
 * `{ _type: "Color", value: "#ff0000" }` envelope.
 */
export function normalizeHexColorString(
  fieldName: string,
  rawValue: string,
): JSONObject {
  const trimmed: string = rawValue.trim();
  const match: RegExpMatchArray | null = trimmed.match(HEX_COLOR_PATTERN);

  if (!match) {
    throw new Error(
      `Invalid color for '${fieldName}': expected a hex color such as "#ff0000" or {"_type":"Color","value":"#ff0000"}.`,
    );
  }

  const digits: string = match[1] as string;
  const expanded: string =
    digits.length === 3
      ? digits
          .split("")
          .map((ch: string): string => {
            return ch + ch;
          })
          .join("")
      : digits;

  return {
    _type: ObjectType.Color,
    value: `#${expanded.toLowerCase()}`,
  };
}

function normalizeValueForKind(
  fieldName: string,
  kind: NormalizableKind,
  value: JSONValue,
): JSONValue {
  if (typeof value !== "string") {
    return value;
  }

  if (kind === "DateTime") {
    return normalizeIsoDateString(fieldName, value);
  }

  return normalizeHexColorString(fieldName, value);
}

/**
 * Normalize plain ISO date strings and plain hex colors in a create/update
 * payload for a database model.
 */
export function normalizeRecordWriteData(
  tableName: string,
  data: JSONObject,
): JSONObject {
  const kinds: Map<string, NormalizableKind> = getNormalizableColumns(
    tableName,
    ModelType.Database,
  );

  if (kinds.size === 0) {
    return data;
  }

  const normalized: JSONObject = { ...data };

  for (const [key, value] of Object.entries(normalized)) {
    const kind: NormalizableKind | undefined = kinds.get(key);
    if (!kind || value === undefined || value === null) {
      continue;
    }

    normalized[key] = normalizeValueForKind(key, kind, value);
  }

  return normalized;
}

/**
 * Normalize direct plain ISO date strings and plain hex color strings inside
 * a list/count query object. Operator envelopes such as
 * `{ _type: "GreaterThan", value: "..." }` are passed through untouched.
 */
export function normalizeQueryValues(
  tableName: string,
  modelType: ModelType,
  query: JSONObject,
): JSONObject {
  const kinds: Map<string, NormalizableKind> = getNormalizableColumns(
    tableName,
    modelType,
  );

  if (kinds.size === 0) {
    return query;
  }

  const normalized: JSONObject = { ...query };

  for (const [key, value] of Object.entries(normalized)) {
    const kind: NormalizableKind | undefined = kinds.get(key);
    if (!kind || typeof value !== "string") {
      continue;
    }

    normalized[key] = normalizeValueForKind(key, kind, value);
  }

  return normalized;
}
