import { ViewsPath } from "../Utils/Config";
import CodeExampleGenerator, {
  CodeExamples,
} from "../Utils/CodeExampleGenerator";
import ResourceUtil, { ModelDocumentation } from "../Utils/Resources";
import DataTypeUtil, { DataTypeDocumentation } from "../Utils/DataTypes";
import {
  ReferencePageRenderContext,
  buildPageRenderContext,
} from "../Utils/RenderContext";
import PageNotFoundServiceHandler from "./PageNotFound";
import { AppApiRoute } from "Common/ServiceRoute";
import BaseModel, {
  DatabaseBaseModelType,
} from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import { ColumnAccessControl } from "Common/Types/BaseDatabase/AccessControl";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  getTableColumns,
  TableColumnMetadata,
} from "Common/Types/Database/TableColumn";
import TableColumnType from "Common/Types/Database/TableColumnType";
import { ModelSchema } from "Common/Utils/Schema/ModelSchema";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject, JSONValue, ObjectType } from "Common/Types/JSON";
import Permission from "Common/Types/Permission";
import PermissionDescriptions, {
  DescribedPermissionProps,
} from "Common/Types/PermissionDescriptions";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import { GoogleTagManagerEnabled } from "Common/Server/EnvironmentConfig";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import { getColumnsRequiredOnCreate } from "Common/Utils/DeveloperDocs/TerraformSchema";
import { getModelEndpoints } from "../Utils/ModelEndpoints";
import { getExampleObjectId } from "../Utils/ExampleObjectIds";
import { getCountByGroupColumns } from "Common/Utils/DeveloperDocs/CountByGroupFacts";
import { COUNT_BY_GROUP_ROUTE } from "Common/Types/Database/CountByGroup";
import MonitorType from "Common/Types/Monitor/MonitorType";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";

interface ExampleObjects {
  simpleSelectExample: JSONObject;
  simpleQueryExample: JSONObject;
  simpleSortExample: JSONObject;
  simpleCreateExample: JSONObject;
  simpleUpdateExample: JSONObject;
  simpleResponseExample: JSONObject;
  simpleListResponseExample: Array<JSONObject>;
}

interface ApiCodeExamples {
  list: CodeExamples;
  getItem: CodeExamples;
  count: CodeExamples;
  create: CodeExamples;
  update: CodeExamples;
  delete: CodeExamples;
  // Analytics-only endpoint (group-by/sum/percentiles over time buckets).
  aggregate?: CodeExamples;
  // A grouped count, where the resource answers one (#12670).
  countByGroup?: CodeExamples;
}

// A grouped count as a resource's page draws it (#12670).
export interface CountByGroupExample {
  // Every field the resource's records may be grouped by.
  columns: Array<string>;
  // What the example request groups by.
  groupBy: Array<string>;
  // The example's answer: two groups, the larger first.
  response: JSONObject;
}

/*
 * The columns every record has, or that name who made or changed it: a
 * page's example groups by a field of the resource's own before these.
 */
const RECORD_COLUMNS: ReadonlySet<string> = new Set<string>([
  "projectId",
  "createdByActorType",
  "createdByActorId",
  "lastModifiedByActorType",
  "lastModifiedByActorId",
  "lastModifiedByUserId",
  "createdByUserId",
  "archivedByUserId",
]);

const STATE_COLUMN: RegExp = /(?:Status|State|Severity)Id$/;

// How well a field shows off a grouped count: a status or a state best.
function groupByExampleScore(
  name: string,
  type: TableColumnType | undefined,
): number {
  if (RECORD_COLUMNS.has(name)) {
    return 0;
  }

  if (STATE_COLUMN.test(name)) {
    return 3;
  }

  if (
    type === TableColumnType.ObjectID ||
    type === TableColumnType.MonitorType
  ) {
    return 2;
  }

  return type === TableColumnType.Boolean ? 1 : 0;
}

// Two values a field's groups could have, as the answer writes them.
function groupValuesOf(
  type: TableColumnType | undefined,
  seed: string,
): [JSONValue, JSONValue] {
  switch (type) {
    case TableColumnType.ObjectID:
      return [getExampleObjectId(seed, 7), getExampleObjectId(seed, 8)];
    case TableColumnType.Boolean:
      return [false, true];
    case TableColumnType.MonitorType:
      return [MonitorType.Website, MonitorType.API];
    case TableColumnType.WorkflowStatus:
      return [WorkflowStatus.Success, WorkflowStatus.Error];
    case TableColumnType.ShortText:
      return ["Example A", "Example B"];
    default:
      return [1, 2];
  }
}

/*
 * A grouped count of the resource's records (POST <path>/count-by-group,
 * #12670), as its page draws it: the fields it may group by
 * (CountByGroupFacts, as the OpenAPI spec lists them), the one the example
 * groups by - a status or a state before anything else, then another
 * record's ID, then a switch - and an answer of two groups. Null for a
 * resource the spec documents no grouped count of. `seed` makes the
 * example's IDs the resource's own, the same on every view.
 */
export function getCountByGroupExample(
  model: BaseModel,
  seed: string,
): CountByGroupExample | null {
  const columns: Array<string> = getCountByGroupColumns(model);

  if (columns.length === 0) {
    return null;
  }

  let column: string = columns[0]!;
  let best: number = -1;

  for (const name of columns) {
    const score: number = groupByExampleScore(
      name,
      model.getTableColumnMetadata(name)?.type,
    );

    if (score > best) {
      best = score;
      column = name;
    }
  }

  const values: [JSONValue, JSONValue] = groupValuesOf(
    model.getTableColumnMetadata(column)?.type,
    seed,
  );

  return {
    columns: columns,
    groupBy: [column],
    response: {
      groups: [
        { values: { [column]: values[0] }, count: 12 },
        { values: { [column]: values[1] }, count: 3 },
      ],
      hasMore: false,
    },
  };
}

const WIRE_ENVELOPE_TYPE_BY_COLUMN: Record<string, ObjectType> = {
  [TableColumnType.Date]: ObjectType.DateTime,
  [TableColumnType.Color]: ObjectType.Color,
  [TableColumnType.Email]: ObjectType.Email,
  [TableColumnType.Phone]: ObjectType.Phone,
  [TableColumnType.Name]: ObjectType.Name,
  [TableColumnType.Domain]: ObjectType.Domain,
  [TableColumnType.Version]: ObjectType.Version,
  [TableColumnType.IP]: ObjectType.IP,
  [TableColumnType.Port]: ObjectType.Port,
};

// Format an example value into the exact JSON wire shape the API returns/accepts.
export function formatExampleValueForColumn(
  columnType: string | undefined,
  rawExampleValue: JSONValue,
): JSONValue {
  if (
    rawExampleValue !== null &&
    typeof rawExampleValue === "object" &&
    !Array.isArray(rawExampleValue) &&
    "_type" in rawExampleValue
  ) {
    return rawExampleValue;
  }

  if (columnType && columnType in WIRE_ENVELOPE_TYPE_BY_COLUMN) {
    return {
      _type: WIRE_ENVELOPE_TYPE_BY_COLUMN[columnType]!,
      value: rawExampleValue,
    };
  }

  return rawExampleValue;
}

// Helper function to get a default example value based on column type
function getDefaultExampleForType(
  columnType: string | undefined,
  columnTitle: string | undefined,
): JSONValue {
  const typeStr: string = (columnType || "").toLowerCase();
  const title: string = (columnTitle || "").toLowerCase();

  if (typeStr.includes("objectid") || typeStr.includes("id")) {
    return "550e8400-e29b-41d4-a716-446655440000";
  }
  if (typeStr.includes("boolean") || typeStr.includes("bool")) {
    return true;
  }
  if (typeStr === "port") {
    return 8080;
  }
  if (
    typeStr.includes("number") ||
    typeStr.includes("int") ||
    typeStr.includes("decimal")
  ) {
    return 100;
  }
  if (typeStr.includes("date") || typeStr.includes("time")) {
    return "2024-01-15T10:30:00.000Z";
  }
  if (typeStr.includes("email")) {
    return "user@example.com";
  }
  if (typeStr.includes("phone")) {
    return "+1-555-123-4567";
  }
  if (typeStr.includes("url") || typeStr.includes("link")) {
    return "https://example.com";
  }
  if (typeStr.includes("color")) {
    return "#3498db";
  }
  if (typeStr === "domain") {
    return "example.com";
  }
  if (typeStr === "version") {
    return "1.0.0";
  }
  if (typeStr === "ip") {
    return "192.168.1.1";
  }
  if (
    typeStr.includes("markdown") ||
    typeStr.includes("longtext") ||
    typeStr.includes("description")
  ) {
    return `Example ${title || "text"} content`;
  }
  if (typeStr.includes("json") || typeStr.includes("object")) {
    return { key: "value" };
  }
  if (typeStr.includes("array")) {
    return [];
  }
  // Default for text fields
  return `Example ${title || "value"}`;
}

// Helper function to generate example objects from column metadata
export function generateExampleObjects(
  tableColumns: Dictionary<TableColumnMetadata>,
  exampleObjectID: string,
  requiredOnCreate?: ReadonlySet<string>,
): ExampleObjects {
  const simpleSelectExample: JSONObject = {};
  const simpleQueryExample: JSONObject = {};
  const simpleSortExample: JSONObject = {};
  const simpleCreateExample: JSONObject = {};
  const simpleUpdateExample: JSONObject = {};
  const simpleResponseExample: JSONObject = {
    _id: exampleObjectID,
  };

  const isRequiredOnCreate: (key: string) => boolean = (
    key: string,
  ): boolean => {
    if (requiredOnCreate) {
      return requiredOnCreate.has(key);
    }

    return Boolean(
      (tableColumns[key] as unknown as JSONObject | undefined)?.[
        "requiredOnCreate"
      ],
    );
  };

  /*
   * Sort columns: requiredOnCreate first so create examples always include
   * every required field, then fields with examples, then database-required,
   * then alphabetically.
   */
  const sortedColumnKeys: Array<string> = Object.keys(tableColumns).sort(
    (a: string, b: string) => {
      const aRequiredOnCreate: boolean = isRequiredOnCreate(a);
      const bRequiredOnCreate: boolean = isRequiredOnCreate(b);

      if (aRequiredOnCreate && !bRequiredOnCreate) {
        return -1;
      }
      if (!aRequiredOnCreate && bRequiredOnCreate) {
        return 1;
      }

      const aHasExample: boolean = tableColumns[a]?.example !== undefined;
      const bHasExample: boolean = tableColumns[b]?.example !== undefined;
      const aRequired: boolean = tableColumns[a]?.required || false;
      const bRequired: boolean = tableColumns[b]?.required || false;

      // Prioritize fields with examples
      if (aHasExample && !bHasExample) {
        return -1;
      }
      if (!aHasExample && bHasExample) {
        return 1;
      }
      // Then prioritize required fields
      if (aRequired && !bRequired) {
        return -1;
      }
      if (!aRequired && bRequired) {
        return 1;
      }
      return a.localeCompare(b);
    },
  );

  let selectCount: number = 0;
  let createCount: number = 0;
  let updateCount: number = 0;

  for (const key of sortedColumnKeys) {
    const column: TableColumnMetadata | undefined = tableColumns[key];
    if (!column) {
      continue;
    }

    const accessControl: ColumnAccessControl | undefined = (
      column as unknown as JSONObject
    )["permissions"] as ColumnAccessControl | undefined;

    // Get the example value in the wire format the API actually accepts and returns.
    const rawExampleValue: JSONValue =
      column.example !== undefined
        ? (column.example as JSONValue)
        : getDefaultExampleForType(column.type?.toString(), column.title);
    const exampleValue: JSONValue = formatExampleValueForColumn(
      column.type?.toString(),
      rawExampleValue,
    );

    /*
     * Add to select example (limit to 5 fields for readability)
     * Also add the field to response example so response matches select
     */
    if (
      selectCount < 5 &&
      accessControl?.read &&
      accessControl.read.length > 0
    ) {
      simpleSelectExample[key] = true;
      simpleResponseExample[key] = exampleValue;
      selectCount++;
    }

    /*
     * Add to create example (only fields with create permission). Always
     * include every requiredOnCreate field so the copy-pasteable create
     * payload is valid, plus optional fields up to 5 total. What only
     * OneUptime writes is no field of a request (ModelSchema
     * .isWrittenOnlyByOneUptime): a create drops it, an update is refused
     * for it (#10053).
     */
    if (
      (isRequiredOnCreate(key) || createCount < 5) &&
      accessControl?.create &&
      accessControl.create.length > 0 &&
      !ModelSchema.isWrittenOnlyByOneUptime(column)
    ) {
      simpleCreateExample[key] = exampleValue;
      createCount++;
    }

    // Add to update example (only fields with update permission)
    if (
      updateCount < 3 &&
      accessControl?.update &&
      accessControl.update.length > 0 &&
      !ModelSchema.isWrittenOnlyByOneUptime(column)
    ) {
      simpleUpdateExample[key] = exampleValue;
      updateCount++;
    }
  }

  // Add a query example using the first string/text field with an example
  for (const key of sortedColumnKeys) {
    const column: TableColumnMetadata | undefined = tableColumns[key];
    if (column) {
      const exampleValue: JSONValue =
        column.example !== undefined
          ? (column.example as JSONValue)
          : getDefaultExampleForType(column.type?.toString(), column.title);

      if (
        typeof exampleValue === "string" &&
        column.type?.toString().toLowerCase().includes("text")
      ) {
        simpleQueryExample[key] = exampleValue;
        break;
      }
    }
  }

  // Add sort example - sort by createdAt descending using the documented SortOrder string
  simpleSortExample["createdAt"] = SortOrder.Descending;

  /*
   * Generate list response with 3 sample items. Their ids are made from the
   * first one's, so the page is the same on every view (#12397).
   */
  const simpleListResponseExample: Array<JSONObject> = [
    { ...simpleResponseExample, _id: exampleObjectID },
    {
      ...simpleResponseExample,
      _id: getExampleObjectId(exampleObjectID, 1),
    },
    {
      ...simpleResponseExample,
      _id: getExampleObjectId(exampleObjectID, 2),
    },
  ];

  return {
    simpleSelectExample,
    simpleQueryExample,
    simpleSortExample,
    simpleCreateExample,
    simpleUpdateExample,
    simpleResponseExample,
    simpleListResponseExample,
  };
}

// Helper function to generate code examples for all API operations
function generateApiCodeExamples(
  apiPath: string,
  exampleObjects: ExampleObjects,
  exampleObjectID: string,
): ApiCodeExamples {
  // List endpoint
  const listExamples: CodeExamples = CodeExampleGenerator.generate({
    method: "POST",
    endpoint: `${apiPath}/get-list?skip=0&limit=10`,
    body: {
      select: exampleObjects.simpleSelectExample,
      query: exampleObjects.simpleQueryExample,
      sort: exampleObjects.simpleSortExample,
    },
    description: "List items with pagination",
  });

  // Get item endpoint
  const getItemExamples: CodeExamples = CodeExampleGenerator.generate({
    method: "POST",
    endpoint: `${apiPath}/${exampleObjectID}/get-item`,
    body: {
      select: exampleObjects.simpleSelectExample,
    },
    description: "Get a single item by ID",
  });

  // Count endpoint
  const countExamples: CodeExamples = CodeExampleGenerator.generate({
    method: "POST",
    endpoint: `${apiPath}/count`,
    body: {
      query: exampleObjects.simpleQueryExample,
    },
    description: "Count items matching a query",
  });

  // Create endpoint
  const createExamples: CodeExamples = CodeExampleGenerator.generate({
    method: "POST",
    endpoint: apiPath,
    body: {
      data: exampleObjects.simpleCreateExample,
    },
    description: "Create a new item",
  });

  // Update endpoint
  const updateExamples: CodeExamples = CodeExampleGenerator.generate({
    method: "PUT",
    endpoint: `${apiPath}/${exampleObjectID}`,
    body: {
      data: exampleObjects.simpleUpdateExample,
    },
    description: "Update an existing item",
  });

  // Delete endpoint
  const deleteExamples: CodeExamples = CodeExampleGenerator.generate({
    method: "DELETE",
    endpoint: `${apiPath}/${exampleObjectID}`,
    description: "Delete an item by ID",
  });

  return {
    list: listExamples,
    getItem: getItemExamples,
    count: countExamples,
    create: createExamples,
    update: updateExamples,
    delete: deleteExamples,
  };
}

/*
 * Analytics (ClickHouse) models store their schema as an array of
 * AnalyticsTableColumn rather than reflected TypeORM metadata, so
 * getTableColumns() (which reads decorator metadata) returns nothing for
 * them. Project the analytics columns into the same TableColumnMetadata
 * shape the model page already knows how to render.
 */
function getAnalyticsTableColumnsForDocumentation(
  model: AnalyticsBaseModel,
): Dictionary<TableColumnMetadata> {
  const dict: Dictionary<TableColumnMetadata> = {};

  for (const column of model.tableColumns) {
    const documentedDefault: string | null = getDocumentedDefaultValue(column);

    dict[column.key] = {
      title: column.title,
      description: column.description,
      required: column.required,
      ...(documentedDefault !== null
        ? {
            defaultValue: JSON.parse(documentedDefault) as
              | string
              | number
              | boolean,
          }
        : {}),
      /*
       * Analytics and Postgres use distinct TableColumnType enums; the
       * doc view only renders this as a label, so a string-level cast is
       * safe.
       */
      type: column.type as unknown as TableColumnType,
    };
  }

  return dict;
}

/*
 * THE COLUMNS A CREATE MUST SEND, which the page badges Required: the ones
 * the create schema requires - the rules the OpenAPI spec and the Terraform
 * provider are generated by (getColumnsRequiredOnCreate). The database
 * requires more: a column with a default, a slug, the project id (it comes
 * from the API key) and a column only OneUptime writes are required there,
 * but a create leaves them out, so they are not badged (#5164's follow-ups).
 * An analytics model's create schema is AnalyticsModelSchema's.
 */
export function getColumnsRequiredOnCreateForDocumentation(
  model: BaseModel | AnalyticsBaseModel,
  isAnalytics: boolean,
): Set<string> {
  if (!isAnalytics) {
    return new Set<string>(
      getColumnsRequiredOnCreate(
        (model as BaseModel).constructor as DatabaseBaseModelType,
      ),
    );
  }

  const analyticsModel: AnalyticsBaseModel = model as AnalyticsBaseModel;
  const createPermissions: Array<Permission> =
    analyticsModel.getCreatePermissions() || [];
  const required: Set<string> = new Set<string>();

  // No create endpoint: none, or only Public and CurrentUser (OpenAPIUtil).
  if (
    createPermissions.every((permission: Permission): boolean => {
      return (
        permission === Permission.Public ||
        permission === Permission.CurrentUser
      );
    })
  ) {
    return required;
  }

  for (const column of analyticsModel.tableColumns) {
    if (["_id", "createdAt", "updatedAt"].includes(column.key)) {
      continue;
    }

    if (
      column.isDefaultValueColumn ||
      (column.defaultValue !== undefined && column.defaultValue !== null)
    ) {
      continue;
    }

    const create: Array<Permission> =
      analyticsModel.getColumnAccessControlFor(column.key)?.create || [];

    if (create.length > 0 && column.required) {
      required.add(column.key);
    }
  }

  return required;
}

/*
 * A column's declared default, as the page shows it beside the column: a
 * text, number or switch value, written as JSON. Null for none, or for a
 * default that is an object (the example shows those).
 */
export function getDocumentedDefaultValue(
  column: TableColumnMetadata | AnalyticsTableColumn,
): string | null {
  const value: unknown = column.defaultValue;

  if (
    typeof value === "string" ||
    typeof value === "number" ||
    typeof value === "boolean"
  ) {
    return JSON.stringify(value);
  }

  return null;
}

/*
 * A telemetry list's example query and sort: a time range on the table's
 * time column, newest first, as every telemetry query should be bounded and
 * sorted. The other pages' sort, {"createdAt": -1}, is no order a telemetry
 * list takes (StatementGenerator reads "ASC" and "DESC"), and createdAt is
 * not the time a telemetry table is sorted by.
 */
export function getTelemetryListExamples(model: AnalyticsBaseModel): {
  simpleQueryExample: JSONObject;
  simpleSortExample: JSONObject;
} {
  const timeColumn: string = model.defaultSortColumn;

  return {
    simpleQueryExample: {
      [timeColumn]: {
        _type: "GreaterThan",
        value: "2026-01-01T00:00:00.000Z",
      },
    },
    simpleSortExample: { [timeColumn]: SortOrder.Descending },
  };
}

/*
 * Build a representative request body for the analytics-only /aggregate
 * endpoint. Picks the model's indexed timestamp column and the first
 * numeric column so the example is valid against the real schema.
 */
function generateAggregateCodeExamples(
  apiPath: string,
  model: AnalyticsBaseModel,
): CodeExamples {
  const timestampColumn: string = model.defaultSortColumn || "createdAt";

  const numericTypeHints: Array<string> = [
    "number",
    "decimal",
    "int",
    "long",
    "float",
    "double",
  ];

  let valueColumn: string = timestampColumn;
  for (const column of model.tableColumns) {
    const typeStr: string = (column.type?.toString() || "").toLowerCase();
    if (
      numericTypeHints.some((hint: string) => {
        return typeStr.includes(hint);
      })
    ) {
      valueColumn = column.key;
      break;
    }
  }

  return CodeExampleGenerator.generate({
    method: "POST",
    endpoint: `${apiPath}/aggregate`,
    body: {
      aggregateBy: {
        aggregationType: "Count",
        aggregateColumnName: valueColumn,
        aggregationTimestampColumnName: timestampColumn,
        startTimestamp: "2024-01-15T00:00:00.000Z",
        endTimestamp: "2024-01-16T00:00:00.000Z",
        query: {},
        limit: 100,
        skip: 0,
      },
    },
    description: "Aggregate items into time buckets",
  });
}

// Get all resources and resource dictionary
const Resources: Array<ModelDocumentation> = ResourceUtil.getResources();
const DataTypes: Array<DataTypeDocumentation> = DataTypeUtil.getDataTypes();
const ResourceDictionary: Dictionary<ModelDocumentation> =
  ResourceUtil.getResourceDictionaryByPath();

// Dynamically built from DataTypes registry — no manual updates needed when new types are added
const TypeToDocPath: Dictionary<string> = DataTypeUtil.getTypeToDocPathMap();

// Get all permission props
const PermissionDictionary: Dictionary<DescribedPermissionProps> =
  PermissionDescriptions.getAllPermissionPropsAsDictionary();

// A permission as a resource's page lists it.
export interface DocumentedPermission {
  permission: Permission;
  title: string;
  description: string;
}

/*
 * The permissions that allow an operation on a resource, as its page lists
 * them. Every one is listed - the page documents an operation only when some
 * permission allows it - and one the permission catalogue has no entry for is
 * listed by its key: AuthenticatedRequest, which OneUptime grants any
 * signed-in request and a File's create allows, has none by design. It used
 * to reach the page as undefined, and /reference/en/file answered 500.
 */
export function getDocumentedPermissions(
  permissions: Array<Permission>,
): Array<DocumentedPermission> {
  return permissions.map((permission: Permission): DocumentedPermission => {
    const props: DescribedPermissionProps | undefined =
      PermissionDictionary[permission];

    return {
      permission: permission,
      title: props ? props.title : permission,
      description: props ? props.description : "",
    };
  });
}

export default class ServiceHandler {
  // Execute response for a given page
  public static async executeResponse(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const ctx: ReferencePageRenderContext = await buildPageRenderContext(req);
    let pageTitle: string = "";
    let pageDescription: string = "";
    let page: string | undefined = req.params["page"];
    const pageData: Dictionary<unknown> = {};

    // Check if page is provided
    if (!page) {
      return PageNotFoundServiceHandler.executeResponse(req, res);
    }

    // Get current resource
    const currentResource: ModelDocumentation | undefined =
      ResourceDictionary[page];

    // Check if current resource exists
    if (!currentResource) {
      return PageNotFoundServiceHandler.executeResponse(req, res);
    }

    // Set page title and description
    pageTitle = currentResource.name;
    pageDescription = currentResource.description;

    page = "model";

    const isAnalytics: boolean = currentResource.isAnalytics;
    const model: BaseModel | AnalyticsBaseModel = currentResource.model;

    /*
     * Get table columns for current resource. Analytics models carry their
     * own column metadata; Postgres models expose it via reflection.
     */
    const tableColumns: Dictionary<TableColumnMetadata> = isAnalytics
      ? getAnalyticsTableColumnsForDocumentation(model as AnalyticsBaseModel)
      : getTableColumns(model as BaseModel);

    // Filter out columns with no access
    for (const key in tableColumns) {
      const accessControl: ColumnAccessControl | null =
        currentResource.model.getColumnAccessControlFor(key);

      if (!accessControl) {
        delete tableColumns[key];
        continue;
      }

      if (
        accessControl?.create.length === 0 &&
        accessControl?.read.length === 0 &&
        accessControl?.update.length === 0
      ) {
        delete tableColumns[key];
        continue;
      }

      if (tableColumns[key] && tableColumns[key]!.hideColumnInDocumentation) {
        delete tableColumns[key];
        continue;
      }

      if (tableColumns[key]) {
        (tableColumns[key] as any).permissions = accessControl;
      }
    }

    /*
     * Required means a create must send it (requiredOnCreate), and a
     * declared default is shown beside the column. Read only means only
     * OneUptime writes it - the id and the dates, who created the record and
     * who last modified it (#10527) - as the spec marks it readOnly.
     */
    const requiredOnCreate: Set<string> =
      getColumnsRequiredOnCreateForDocumentation(model, isAnalytics);

    for (const key in tableColumns) {
      const column: TableColumnMetadata | undefined = tableColumns[key];

      if (column) {
        (column as any).requiredOnCreate = requiredOnCreate.has(key);
        (column as any).documentedDefault = getDocumentedDefaultValue(column);
        (column as any).readOnly = ModelSchema.isWrittenOnlyByOneUptime(column);
      }
    }

    // Remove unnecessary columns
    delete tableColumns["deletedAt"];
    delete tableColumns["version"];

    // For columns with a modelType (Entity/EntityArray), resolve the related model's documentation path
    for (const key in tableColumns) {
      const column: TableColumnMetadata | undefined = tableColumns[key];
      if (column?.modelType) {
        try {
          const relatedModelInstance: BaseModel = new column.modelType();
          if (relatedModelInstance.enableDocumentation) {
            (column as any).modelDocumentationPath =
              relatedModelInstance.getAPIDocumentationPath();
            (column as any).modelName = relatedModelInstance.singularName;
          }
        } catch {
          // If model instantiation fails, skip linking
        }
      }

      // Resolve non-entity complex types to their documentation paths
      if (column?.type && !(column as any).modelDocumentationPath) {
        const typeStr: string = column.type.toString();
        const docPath: string | undefined = TypeToDocPath[typeStr];
        if (docPath) {
          (column as any).typeDocumentationPath = docPath;
        }
      }
    }

    // Set page data
    pageData["title"] = currentResource.model.singularName;
    pageData["description"] = currentResource.model.tableDescription;
    pageData["columns"] = tableColumns;

    /*
     * Postgres models expose record permissions as `*RecordPermissions`
     * fields; Analytics models expose them via `get*Permissions()`.
     */
    const readPermissions: Array<Permission> = isAnalytics
      ? (model as AnalyticsBaseModel).getReadPermissions()
      : (model as BaseModel).readRecordPermissions;
    const updatePermissions: Array<Permission> = isAnalytics
      ? (model as AnalyticsBaseModel).getUpdatePermissions()
      : (model as BaseModel).updateRecordPermissions;
    const deletePermissions: Array<Permission> = isAnalytics
      ? (model as AnalyticsBaseModel).getDeletePermissions()
      : (model as BaseModel).deleteRecordPermissions;
    const createPermissions: Array<Permission> = isAnalytics
      ? (model as AnalyticsBaseModel).getCreatePermissions()
      : (model as BaseModel).createRecordPermissions;

    pageData["tablePermissions"] = {
      read: getDocumentedPermissions(readPermissions),
      update: getDocumentedPermissions(updatePermissions),
      delete: getDocumentedPermissions(deletePermissions),
      create: getDocumentedPermissions(createPermissions),
    };

    /*
     * The id of the record the examples get, update and delete: the
     * resource's own, the same on every view (Utils/ExampleObjectIds.ts).
     */
    const exampleObjectID: string = getExampleObjectId(currentResource.path);
    pageData["exampleObjectID"] = exampleObjectID;

    // Generate dynamic example objects from column metadata
    const exampleObjects: ExampleObjects = {
      ...generateExampleObjects(
        tableColumns,
        exampleObjectID,
        requiredOnCreate,
      ),
      ...(isAnalytics
        ? getTelemetryListExamples(model as AnalyticsBaseModel)
        : {}),
    };
    pageData["exampleObjects"] = exampleObjects;

    // Construct the API path for the current resource
    const apiPath: string =
      AppApiRoute.toString() + currentResource.model.crudApiPath?.toString();
    pageData["apiPath"] = apiPath;

    // Generate code examples for all languages
    const codeExamples: ApiCodeExamples = generateApiCodeExamples(
      apiPath,
      exampleObjects,
      exampleObjectID,
    );

    /*
     * Analytics models additionally expose an /aggregate endpoint. Gate
     * both the example and the rendered section on this flag.
     */
    if (isAnalytics) {
      codeExamples.aggregate = generateAggregateCodeExamples(
        apiPath,
        model as AnalyticsBaseModel,
      );
    }

    /*
     * A database model's grouped count, where the spec documents one
     * (#12670): drawn after its count.
     */
    const countByGroup: CountByGroupExample | null = isAnalytics
      ? null
      : getCountByGroupExample(model as BaseModel, currentResource.path);

    if (countByGroup) {
      codeExamples.countByGroup = CodeExampleGenerator.generate({
        method: "POST",
        endpoint: `${apiPath}${COUNT_BY_GROUP_ROUTE}`,
        body: {
          query: exampleObjects.simpleQueryExample,
          groupBy: countByGroup.groupBy,
        },
        description: "Count items by group",
      });
    }

    pageData["codeExamples"] = codeExamples;
    pageData["showAggregate"] = isAnalytics;
    pageData["countByGroup"] = countByGroup;

    // The routes the resource answers beside its own operations (#9038).
    pageData["moreEndpoints"] = getModelEndpoints({
      crudApiPath: currentResource.model.crudApiPath?.toString() || "",
      apiPath: apiPath,
      exampleObjectID: exampleObjectID,
    });

    // Check if the current resource is a master admin API
    pageData["isMasterAdminApiDocs"] =
      currentResource.model.isMasterAdminApiDocs;

    // Render the index page with the required data
    return res.render(`${ViewsPath}/pages/index`, {
      page: page,
      resources: Resources,
      dataTypes: DataTypes,
      pageTitle: pageTitle,
      enableGoogleTagManager: GoogleTagManagerEnabled,
      pageDescription: pageDescription,
      pageData: pageData,
      ...ctx,
    });
  }
}
