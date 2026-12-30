import fs from "fs";
import path from "path";
import Dictionary from "../../Types/Dictionary";
import { JSONArray, JSONObject, JSONValue } from "../../Types/JSON";
import Text from "../../Types/Text";
import { writeOwnValue } from "../../Utils/LookupTable";
import { LlmLogEventRecord } from "../../Utils/Telemetry/LlmLogEvents";

type AttributeType = string | number | boolean | null;

function getPrefixedScopeAttributes(
  scope: JSONObject | undefined | null,
): Dictionary<AttributeType | Array<AttributeType>> {
  const prefixedScopeAttributes: Dictionary<
    AttributeType | Array<AttributeType>
  > = {};

  if (!scope || typeof scope !== "object") {
    return prefixedScopeAttributes;
  }

  for (const key of Object.keys(scope)) {
    prefixedScopeAttributes[`scope.${key}`] = scope[key] as AttributeType;
  }

  return prefixedScopeAttributes;
}

function getAttributeValues(
  prefixKeysWithString: string,
  value: JSONValue,
):
  | AttributeType
  | Dictionary<AttributeType | Array<AttributeType>>
  | Array<AttributeType>
  | null {
  let finalObj:
    | Dictionary<AttributeType | Array<AttributeType>>
    | AttributeType
    | Array<AttributeType>
    | null = null;
  const jsonValue: JSONObject = value as JSONObject;

  if (jsonValue && typeof jsonValue === "object") {
    if (
      Object.prototype.hasOwnProperty.call(jsonValue, "stringValue") ||
      Object.prototype.hasOwnProperty.call(jsonValue, "string_value")
    ) {
      const stringValue: JSONValue =
        jsonValue["stringValue"] ?? jsonValue["string_value"];
      finalObj =
        stringValue !== undefined && stringValue !== null
          ? (stringValue as string)
          : "";
    } else if (
      Object.prototype.hasOwnProperty.call(jsonValue, "intValue") ||
      Object.prototype.hasOwnProperty.call(jsonValue, "int_value")
    ) {
      const intValue: JSONValue =
        jsonValue["intValue"] ?? jsonValue["int_value"];

      if (intValue !== undefined && intValue !== null) {
        finalObj = intValue as number;
      }
    } else if (
      Object.prototype.hasOwnProperty.call(jsonValue, "doubleValue") ||
      Object.prototype.hasOwnProperty.call(jsonValue, "double_value")
    ) {
      const doubleValue: JSONValue =
        jsonValue["doubleValue"] ?? jsonValue["double_value"];

      if (doubleValue !== undefined && doubleValue !== null) {
        finalObj = doubleValue as number;
      }
    } else if (
      Object.prototype.hasOwnProperty.call(jsonValue, "boolValue") ||
      Object.prototype.hasOwnProperty.call(jsonValue, "bool_value")
    ) {
      finalObj = (jsonValue["boolValue"] ?? jsonValue["bool_value"]) as boolean;
    } else if (
      (jsonValue["arrayValue"] &&
        (jsonValue["arrayValue"] as JSONObject)["values"]) ||
      (jsonValue["array_value"] &&
        (jsonValue["array_value"] as JSONObject)["values"])
    ) {
      const arrayVal: JSONObject = (jsonValue["arrayValue"] ||
        jsonValue["array_value"]) as JSONObject;
      const values: JSONArray = arrayVal["values"] as JSONArray;
      finalObj = values.map((v: JSONObject) => {
        return getAttributeValues(prefixKeysWithString, v) as AttributeType;
      }) as Array<AttributeType>;
    } else if (
      jsonValue["mapValue"] &&
      (jsonValue["mapValue"] as JSONObject)["fields"]
    ) {
      const fields: JSONObject = (jsonValue["mapValue"] as JSONObject)[
        "fields"
      ] as JSONObject;
      const flattenedFields: Dictionary<AttributeType | Array<AttributeType>> =
        {};

      for (const key in fields) {
        const nestedPrefix: string = `${prefixKeysWithString}.${key}`;
        const nestedValue:
          | AttributeType
          | Dictionary<AttributeType | Array<AttributeType>>
          | Array<AttributeType>
          | null = getAttributeValues(nestedPrefix, fields[key]);

        if (nestedValue === null) {
          flattenedFields[nestedPrefix] = null;
          continue;
        }

        if (Array.isArray(nestedValue)) {
          flattenedFields[nestedPrefix] = nestedValue;
          continue;
        }

        if (typeof nestedValue === "object") {
          for (const [nestedKey, nestedEntry] of Object.entries(
            nestedValue as Dictionary<AttributeType | Array<AttributeType>>,
          )) {
            flattenedFields[nestedKey] = nestedEntry as
              | AttributeType
              | Array<AttributeType>;
          }

          continue;
        }

        flattenedFields[nestedPrefix] = nestedValue as AttributeType;
      }

      finalObj = flattenedFields;
    } else if (
      (jsonValue["kvlistValue"] &&
        (jsonValue["kvlistValue"] as JSONObject)["values"]) ||
      (jsonValue["kvlist_value"] &&
        (jsonValue["kvlist_value"] as JSONObject)["values"])
    ) {
      const kvlistVal: JSONObject = (jsonValue["kvlistValue"] ||
        jsonValue["kvlist_value"]) as JSONObject;
      const values: JSONArray = kvlistVal["values"] as JSONArray;
      finalObj = getOtlpAttributes({
        prefixKeysWithString,
        items: values,
      });
    } else if ("nullValue" in jsonValue || "null_value" in jsonValue) {
      finalObj = null;
    }
  }

  return finalObj;
}

function getOtlpAttributes(data: {
  prefixKeysWithString: string;
  items: JSONArray;
}): Dictionary<AttributeType | Array<AttributeType>> {
  const { items } = data;
  let { prefixKeysWithString } = data;

  if (prefixKeysWithString) {
    prefixKeysWithString = `${prefixKeysWithString}.`;
  }

  const finalObj: Dictionary<AttributeType | Array<AttributeType>> = {};

  if (!items) {
    return finalObj;
  }

  for (const attribute of items) {
    if (!attribute["key"] || typeof attribute["key"] !== "string") {
      continue;
    }

    const keyWithPrefix: string = `${prefixKeysWithString}${attribute["key"]}`;
    const value:
      | AttributeType
      | Dictionary<AttributeType | Array<AttributeType>>
      | Array<AttributeType>
      | null = getAttributeValues(keyWithPrefix, attribute["value"]);

    if (value === null) {
      writeOwnValue(finalObj, keyWithPrefix, null);
      continue;
    }

    if (Array.isArray(value)) {
      writeOwnValue<AttributeType | Array<AttributeType>>(
        finalObj,
        keyWithPrefix,
        value,
      );
      continue;
    }

    if (typeof value === "object") {
      for (const [nestedKey, nestedValue] of Object.entries(
        value as Dictionary<AttributeType | Array<AttributeType>>,
      )) {
        writeOwnValue(
          finalObj,
          nestedKey,
          nestedValue as AttributeType | Array<AttributeType>,
        );
      }

      continue;
    }

    writeOwnValue(finalObj, keyWithPrefix, value as AttributeType);
  }

  return finalObj;
}

/*
 * WHAT THE OPENTELEMETRY GENAI INSTRUMENTATIONS REALLY SEND, FOR TESTS.
 *
 * Tests/Fixtures/GenAiLogEvents holds the OTLP requests (logs and the
 * matching traces) that the OpenAI instrumentations for JavaScript, Python
 * and Java sent to a capture receiver while an app called a fake OpenAI
 * server: a plain chat with a system prompt, a tool round trip, a request
 * for two choices, a streamed answer and - JavaScript only - a Responses
 * API call. Each file's "source" says which instrumentation, SDK and
 * setting produced it. The protobuf requests are decoded as OneUptime
 * decodes them (protobufjs toJSON over ProtoFiles/OTel/v1, with the
 * LogRecord event_name field); the resource is cut down to the service
 * name and the SDK, and only the GenAI spans are kept.
 *
 * The helpers turn a fixture into rows as OneUptime stores them: what log
 * ingest writes for a record (OtelLogsIngestService: the attribute map
 * flattened by TelemetryUtil, `event.name` stamped from the record's
 * event name field, the body kept as text or as the JSON text of its OTLP
 * value, hex ids), read back through a Map(String, String) column - a
 * structured value as its JSON text. LlmConversationsClickhouse and
 * LlmLogEventsClickhouse check the same rows against a real ClickHouse.
 */

export const GEN_AI_LOG_EVENT_FIXTURE_FOLDER: string = path.join(
  __dirname,
  "../Fixtures/GenAiLogEvents",
);

export enum GenAiLogEventFixture {
  JavaScriptContent = "javascript-instrumentation-openai-0.23.0-content.json",
  JavaScriptContentOtlpJson = "javascript-instrumentation-openai-0.23.0-content-otlp-json.json",
  JavaScriptNoContent = "javascript-instrumentation-openai-0.23.0-no-content.json",
  PythonOpenAiV2True = "python-instrumentation-openai-v2-2.4b0-true.json",
  PythonOpenAiV2EventOnly = "python-instrumentation-openai-v2-2.4b0-event-only.json",
  PythonOpenAiV2SpanAndEvent = "python-instrumentation-openai-v2-2.4b0-span-and-event.json",
  PythonOpenAiV2NoContent = "python-instrumentation-openai-v2-2.4b0-no-content.json",
  PythonOpenAiV2EventsApi = "python-instrumentation-openai-v2-2.1b0-true.json",
  PythonGenAiOpenAiEventOnly = "python-instrumentation-genai-openai-1.3b0-event-only.json",
  JavaContent = "java-agent-2.33.1-content.json",
  JavaNoContent = "java-agent-2.33.1-no-content.json",
}

export interface GenAiLogEventFixtureFile {
  source: Record<string, string>;
  logs: JSONObject;
  traces: JSONObject;
}

// A GenAI span as the Span table stores it, for the tests that need one.
export interface StoredGenAiSpan {
  traceId: string;
  spanId: string;
  parentSpanId: string;
  name: string;
  startMs: number;
  endMs: number;
  startTimeUnixNano: string;
  endTimeUnixNano: string;
  attributes: JSONObject;
  events: Array<JSONObject>;
}

export function loadGenAiLogEventFixture(
  fixture: GenAiLogEventFixture,
): GenAiLogEventFixtureFile {
  return JSON.parse(
    fs.readFileSync(
      path.join(GEN_AI_LOG_EVENT_FIXTURE_FOLDER, fixture),
      "utf8",
    ),
  ) as GenAiLogEventFixtureFile;
}

// What a Map(String, String) column gives back: text, a value's JSON text.
export function toStoredMap(attributes: JSONObject): JSONObject {
  const stored: JSONObject = {};

  for (const key of Object.keys(attributes)) {
    const value: unknown = attributes[key];

    if (value === undefined || value === null) {
      continue;
    }

    stored[key] = typeof value === "string" ? value : JSON.stringify(value);
  }

  return stored;
}

// The body as log ingest stores it (OtelLogsIngestService).
export function toStoredBody(body: unknown): string {
  const logBody: JSONObject = body as JSONObject;

  if (
    logBody &&
    typeof logBody === "object" &&
    (logBody["stringValue"] || logBody["string_value"])
  ) {
    return (logBody["stringValue"] || logBody["string_value"]) as string;
  }

  if (typeof body === "string") {
    return body;
  }

  return JSON.stringify(body || "");
}

function forEachLogRecord(
  logs: JSONObject,
  visit: (data: {
    record: JSONObject;
    resourceAttributes: JSONObject;
    scope: JSONObject | undefined;
  }) => void,
): void {
  for (const resourceLog of (logs["resourceLogs"] as JSONArray) || []) {
    const resource: JSONObject =
      ((resourceLog as JSONObject)["resource"] as JSONObject) || {};
    const resourceAttributes: JSONObject = getOtlpAttributes({
      items: (resource["attributes"] as JSONArray) || [],
      prefixKeysWithString: "resource",
    }) as JSONObject;

    for (const scopeLog of ((resourceLog as JSONObject)[
      "scopeLogs"
    ] as JSONArray) || []) {
      for (const record of ((scopeLog as JSONObject)[
        "logRecords"
      ] as JSONArray) || []) {
        visit({
          record: record as JSONObject,
          resourceAttributes: resourceAttributes,
          scope: (scopeLog as JSONObject)["scope"] as JSONObject | undefined,
        });
      }
    }
  }
}

/*
 * The fixture's log records as the Log table stores them. `stampEventName:
 * false` stores them as ingest did before it read the event name field.
 * A record that sends no time of its own is stored at its observed time, as
 * ingest stores it since #6395, and at `arrivedAtNano` - the time it
 * arrived - when it observed none either. `storedAtArrival` stores every
 * record that sends no time of its own at `arrivedAtNano`, as ingest did
 * before #6395: the rows a Log table still holds from then.
 */
export function toStoredLogRecords(
  fixture: GenAiLogEventFixtureFile,
  options?: {
    stampEventName?: boolean | undefined;
    arrivedAtNano?: string | undefined;
    storedAtArrival?: boolean | undefined;
  },
): Array<LlmLogEventRecord> {
  const records: Array<LlmLogEventRecord> = [];
  const stampEventName: boolean = options?.stampEventName !== false;

  forEachLogRecord(
    fixture.logs,
    (data: {
      record: JSONObject;
      resourceAttributes: JSONObject;
      scope: JSONObject | undefined;
    }): void => {
      const attributes: JSONObject = Object.assign(
        {},
        data.resourceAttributes,
        getOtlpAttributes({
          items: (data.record["attributes"] as JSONArray) || [],
          prefixKeysWithString: "",
        }),
        getPrefixedScopeAttributes(data.scope),
      ) as JSONObject;

      const eventName: unknown =
        data.record["eventName"] ?? data.record["event_name"];

      if (
        stampEventName &&
        typeof eventName === "string" &&
        eventName.trim() &&
        attributes["event.name"] === undefined
      ) {
        attributes["event.name"] = eventName;
      }

      const time: unknown = data.record["timeUnixNano"];
      const observed: string = String(
        data.record["observedTimeUnixNano"] || "0",
      );
      const arrivedAt: string = options?.arrivedAtNano || "0";

      records.push({
        traceId: Text.convertOtlpIdToHex(
          data.record["traceId"] as string | undefined,
        ),
        spanId: Text.convertOtlpIdToHex(
          data.record["spanId"] as string | undefined,
        ),
        timeUnixNano:
          typeof time === "string" || typeof time === "number"
            ? String(time)
            : options?.storedAtArrival || observed === "0"
              ? arrivedAt
              : observed,
        observedTimeUnixNano: observed,
        attributes: toStoredMap(attributes),
        body: toStoredBody(data.record["body"]),
      });
    },
  );

  return records;
}

// The fixture's GenAI spans as the Span table stores them.
export function toStoredSpans(
  fixture: GenAiLogEventFixtureFile,
): Array<StoredGenAiSpan> {
  const spans: Array<StoredGenAiSpan> = [];

  for (const resourceSpan of (fixture.traces["resourceSpans"] as JSONArray) ||
    []) {
    for (const scopeSpan of ((resourceSpan as JSONObject)[
      "scopeSpans"
    ] as JSONArray) || []) {
      for (const span of ((scopeSpan as JSONObject)["spans"] as JSONArray) ||
        []) {
        const row: JSONObject = span as JSONObject;
        const start: string = String(row["startTimeUnixNano"] || "0");
        const end: string = String(row["endTimeUnixNano"] || "0");

        spans.push({
          traceId: Text.convertOtlpIdToHex(row["traceId"] as string),
          spanId: Text.convertOtlpIdToHex(row["spanId"] as string),
          parentSpanId: Text.convertOtlpIdToHex(
            row["parentSpanId"] as string | undefined,
          ),
          name: String(row["name"] || ""),
          startTimeUnixNano: start,
          endTimeUnixNano: end,
          startMs: Number(start.slice(0, -6) || "0"),
          endMs: Number(end.slice(0, -6) || "0"),
          attributes: toStoredMap(
            getOtlpAttributes({
              items: (row["attributes"] as JSONArray) || [],
              prefixKeysWithString: "",
            }) as JSONObject,
          ),
          events: ((row["events"] as JSONArray) || []).map(
            (event: unknown): JSONObject => {
              const spanEvent: JSONObject = event as JSONObject;

              return {
                name: String(spanEvent["name"] || ""),
                time: "",
                timeUnixNano: String(spanEvent["timeUnixNano"] || "0"),
                attributes: getOtlpAttributes({
                  items: (spanEvent["attributes"] as JSONArray) || [],
                  prefixKeysWithString: "",
                }) as JSONObject,
              };
            },
          ),
        });
      }
    }
  }

  return spans.sort((left: StoredGenAiSpan, right: StoredGenAiSpan) => {
    return left.startTimeUnixNano.length !== right.startTimeUnixNano.length
      ? left.startTimeUnixNano.length - right.startTimeUnixNano.length
      : left.startTimeUnixNano < right.startTimeUnixNano
        ? -1
        : left.startTimeUnixNano > right.startTimeUnixNano
          ? 1
          : 0;
  });
}
