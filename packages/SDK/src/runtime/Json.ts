/*
 * JSON as OneUptime's API sends and takes it: what a JSON column holds, and
 * what a request's body and an answer are made of before the SDK reads them
 * (Codec.ts).
 */

export type JSONPrimitive = string | number | boolean | null;

export interface JSONObject {
  [key: string]: JSONValue;
}

export type JSONArray = Array<JSONValue>;

export type JSONValue = JSONPrimitive | JSONObject | JSONArray;
