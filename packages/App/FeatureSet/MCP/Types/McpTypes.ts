import OneUptimeOperation from "./OneUptimeOperation";
import ModelType from "./ModelType";
import { JSONObject } from "Common/Types/JSON";

/*
 * JSON Schema type for MCP tool input schemas. A value of one of several
 * shapes says each in anyOf, and one of a few values names them in enum,
 * with no type of its own: a sort field's order is "ASC" or "DESC", or an
 * object (ToolGenerator's buildRecordSortProperty).
 */
export interface JSONSchemaProperty {
  type?: string;
  description?: string;
  enum?: Array<string | number | boolean>;
  anyOf?: Array<JSONSchemaProperty>;
  items?: JSONSchemaProperty;
  properties?: Record<string, JSONSchemaProperty>;
  additionalProperties?: boolean | JSONSchemaProperty;
  required?: string[];
  default?: unknown;
  format?: string;
  minimum?: number;
  maximum?: number;
  minLength?: number;
  maxLength?: number;
  pattern?: string;
}

export interface JSONSchema {
  type: string;
  properties?: Record<string, JSONSchemaProperty>;
  required?: string[];
  additionalProperties?: boolean;
  description?: string;
}

/**
 * MCP tool annotations (hints for clients). Mirrors the SDK's
 * ToolAnnotationsSchema: clients use readOnlyHint to auto-approve safe calls
 * and destructiveHint to require confirmation before dangerous ones.
 */
export interface ToolAnnotations {
  /*
   * The tool's own title, set when it is listed (getListedToolAnnotations in
   * Tools/ToolAnnotations), not where a tool is made.
   */
  title?: string;
  readOnlyHint?: boolean;
  destructiveHint?: boolean;
  idempotentHint?: boolean;
  openWorldHint?: boolean;
}

export interface McpToolInfo {
  name: string;
  description: string;
  inputSchema: JSONSchema;
  modelName: string;
  operation: OneUptimeOperation;
  modelType: ModelType;
  singularName: string;
  pluralName: string;
  /*
   * The names the tool is named by, when the model was renamed on screen and
   * keeps its old names in the API (Common/Utils/ModelApiName). Left out,
   * they are singularName and pluralName.
   */
  apiSingularName?: string;
  apiPluralName?: string;
  tableName: string;
  apiPath?: string;
  title?: string;
  annotations?: ToolAnnotations;
}

export interface ModelToolsResult {
  tools: McpToolInfo[];
  modelInfo: {
    tableName: string;
    singularName: string;
    pluralName: string;
    modelType: ModelType;
    apiPath?: string;
  };
}

// Sort direction type
export type SortDirection = 1 | -1;

// Sort object type
export type SortObject = Record<string, SortDirection>;

export interface OneUptimeToolCallArgs {
  id?: string;
  data?: JSONObject;
  query?: JSONObject;
  /**
   * Fields to return. Tools expose this as an array of field names for
   * compactness; a select object ({ field: true }) is also accepted.
   */
  select?: JSONObject | string[];
  skip?: number;
  limit?: number;
  sort?: SortObject;
}
