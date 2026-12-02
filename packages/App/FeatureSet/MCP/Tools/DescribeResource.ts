/**
 * Describe Resource
 * Answers oneuptime_describe_resource: every field of one resource, on demand.
 *
 * The list and count tools take any field, and the update tools name their
 * fields without saying what they mean (Tools/ToolGenerator), so that
 * tools/list stays small enough for a client to load whole. This is where an
 * agent finds out the rest: which fields a resource has, what each one means,
 * and how to filter, sort and select on it. It is asked for one resource at a
 * time, so only an agent that needs it pays for it.
 */

import AnalyticsBaseModel, {
  AnalyticsBaseModelType,
} from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import DatabaseBaseModel, {
  DatabaseBaseModelType,
} from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import AnalyticsColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import {
  getTableColumns,
  TableColumnMetadata,
} from "Common/Types/Database/TableColumn";
import TableColumnType from "Common/Types/Database/TableColumnType";
import { JSONObject } from "Common/Types/JSON";
import { AnalyticsModelSchema } from "Common/Utils/Schema/AnalyticsModelSchema";
import { ModelSchema } from "Common/Utils/Schema/ModelSchema";
import { getSchemaFieldNames } from "Common/Utils/Schema/SchemaFields";
import {
  OWNER_TEAMS_ON_CREATE_KEY,
  OWNER_USERS_ON_CREATE_KEY,
  takesOwnersOnCreate,
} from "Common/Types/Database/OwnersOnCreate";
import {
  findModelClass,
  getNamingFieldsOfRelation,
  getSelectableFieldsForModel,
  SelectableFieldsInfo,
} from "../Services/SelectFieldGenerator";
import ModelType from "../Types/ModelType";
import { describeWritesThatAskAPerson } from "./AlwaysAskWrites";

export interface DescribableResource {
  name: string;
  singularName: string;
  modelType: ModelType;
  tools: Record<string, string>;
  /*
   * The column its rows are numbered by, when they are a list in order whose
   * rows the move tool moves (Tools/MoveInList).
   */
  listColumn?: string | undefined;
}

interface DescribedField {
  type: string;
  description?: string;
  // Can be used in `query`, with the operators of its type.
  filter?: true;
  // Can be used in `sort`.
  sort?: true;
  /*
   * A relation of one record marked sort: the fields of its record it sorts
   * by, as in {"<relation>": {"<field>": "ASC"}}.
   */
  sortBy?: Array<string>;
  /*
   * A relation to a state, a status or a severity: the fields of its record
   * it comes back with beside the ID, such as its name
   * (SelectFieldGenerator.NAMING_FIELDS_OF_RELATED_TABLES).
   */
  comesBackWith?: Array<string>;
  // Comes back only when `select` names it.
  large?: true;
  // Can be written and never read back.
  writeOnly?: true;
}

// What a resource's fields come to, whichever kind of model it is.
interface ResourceFields {
  fields: Record<string, DescribedField>;
  operatorsByType: Record<string, Array<string>>;
  // A field to filter and sort an example on.
  timeField: string;
}

const PART_OF_THE_TEXT: string = "<part of the text>";
const NUMBER_OR_TIME: string = "<number or ISO-8601 time>";

/*
 * How each operator is written. These are what JSONFunctions.deserialize
 * reads on the API: the shapes are not all alike (InBetween has no `value`,
 * IsNull and NotNull nothing to compare), which is why they are spelled out.
 */
const OPERATOR_SYNTAX: Record<string, JSONObject> = {
  EqualTo: { _type: "EqualTo", value: "<value>" },
  NotEqual: { _type: "NotEqual", value: "<value>" },
  EqualToOrNull: { _type: "EqualToOrNull", value: "<value>" },
  GreaterThan: { _type: "GreaterThan", value: NUMBER_OR_TIME },
  GreaterThanOrEqual: { _type: "GreaterThanOrEqual", value: NUMBER_OR_TIME },
  LessThan: { _type: "LessThan", value: NUMBER_OR_TIME },
  LessThanOrEqual: { _type: "LessThanOrEqual", value: NUMBER_OR_TIME },
  InBetween: {
    _type: "InBetween",
    startValue: NUMBER_OR_TIME,
    endValue: NUMBER_OR_TIME,
  },
  Search: { _type: "Search", value: PART_OF_THE_TEXT },
  Includes: { _type: "Includes", value: ["<any of these values>"] },
  IsNull: { _type: "IsNull" },
  NotNull: { _type: "NotNull" },
};

/*
 * Telemetry columns anyone may read though they name nobody who may: the API
 * passes these before it looks at a column's readers (ModelPermission).
 */
const TELEMETRY_ALWAYS_READABLE: Array<string> = ["_id", "createdAt"];

function describeDatabaseFields(
  modelType: DatabaseBaseModelType,
): ResourceFields {
  const model: DatabaseBaseModel = new modelType();
  const columns: Record<string, TableColumnMetadata> = getTableColumns(model);
  const selectable: SelectableFieldsInfo = getSelectableFieldsForModel(model);

  const queryFields: Array<string> = getSchemaFieldNames(
    ModelSchema.getQueryModelSchema({ modelType, disableOpenApiSchema: true }),
  );
  const sortFields: Array<string> = getSchemaFieldNames(
    ModelSchema.getSortModelSchema({ modelType, disableOpenApiSchema: true }),
  );
  const writableFields: Array<string> = [
    ...getSchemaFieldNames(
      ModelSchema.getCreateModelSchema({
        modelType,
        disableOpenApiSchema: true,
      }),
    ),
    ...getSchemaFieldNames(
      ModelSchema.getUpdateModelSchema({
        modelType,
        disableOpenApiSchema: true,
      }),
    ),
  ];

  const fields: Record<string, DescribedField> = {};
  const operatorsByType: Record<string, Array<string>> = {};

  for (const [name, column] of Object.entries(columns)) {
    const isReadable: boolean = selectable.allFields.includes(name);

    // Nobody can read it, and no tool can write it: nothing to say about it.
    if (!isReadable && !writableFields.includes(name)) {
      continue;
    }

    const field: DescribedField = { type: column.type };

    if (column.description) {
      field.description = column.description;
    }

    // The API refuses a filter on a column nobody may read.
    if (isReadable && queryFields.includes(name)) {
      field.filter = true;
      operatorsByType[column.type] = ModelSchema.getValidOperatorsForColumnType(
        column.type,
      );
    }

    /*
     * A sort is offered on readable columns only, as a filter is, and on
     * what the REST API's own sort schema offers: a column of a type that
     * orders, and a relation of one record by the fields of its record a
     * relation sort may name.
     */
    if (isReadable && sortFields.includes(name)) {
      field.sort = true;

      if (column.type === TableColumnType.Entity && column.modelType) {
        field.sortBy = ModelSchema.getRelationSortFields(
          column.modelType as DatabaseBaseModelType,
        );
      }
    }

    const namingFields: ReadonlyArray<string> | null = isReadable
      ? getNamingFieldsOfRelation(model, name)
      : null;

    if (namingFields) {
      field.comesBackWith = [...namingFields];
    }

    if (selectable.heavyFields.includes(name)) {
      field.large = true;
    }

    if (!isReadable) {
      field.writeOnly = true;
    }

    fields[name] = field;
  }

  return { fields, operatorsByType, timeField: "createdAt" };
}

function describeAnalyticsFields(
  modelType: AnalyticsBaseModelType,
): ResourceFields {
  const model: AnalyticsBaseModel = new modelType();

  const fields: Record<string, DescribedField> = {};
  const operatorsByType: Record<string, Array<string>> = {};

  for (const column of model.getTableColumns() as Array<AnalyticsTableColumn>) {
    const isReadable: boolean =
      TELEMETRY_ALWAYS_READABLE.includes(column.key) ||
      (column.accessControl?.read || []).length > 0;

    // Telemetry is read-only here, so an unreadable column is of no use.
    if (!isReadable) {
      continue;
    }

    const field: DescribedField = { type: column.type };

    if (column.description) {
      field.description = column.description;
    }

    /*
     * What the REST API's own schema says a column of this type takes, as
     * StatementGenerator compiles it (Common's Tests/Utils/Schema/
     * AnalyticsModelSchema, and Tests/DescribeResource here, hold it there).
     */
    const operators: Array<string> =
      AnalyticsModelSchema.getValidOperatorsForColumnType(column.type);

    if (operators.length > 0) {
      field.filter = true;
      operatorsByType[column.type] = operators;
    }

    if (AnalyticsModelSchema.getSortableTypes().includes(column.type)) {
      field.sort = true;
    }

    fields[column.key] = field;
  }

  return { fields, operatorsByType, timeField: model.defaultSortColumn };
}

// The fields people search on first, where a resource has one.
const EXAMPLE_SEARCH_FIELDS: Array<string> = ["title", "name", "body"];

// A filter, sort and limit this resource really takes, ready to adapt.
function buildExample(
  resource: DescribableResource,
  described: ResourceFields,
): JSONObject {
  const { fields, operatorsByType, timeField } = described;

  const searchableFields: Array<string> = Object.keys(fields).filter(
    (name: string): boolean => {
      const field: DescribedField = fields[name] as DescribedField;

      return (
        Boolean(field.filter) &&
        Boolean(operatorsByType[field.type]?.includes("Search"))
      );
    },
  );

  const searchableField: string | undefined =
    EXAMPLE_SEARCH_FIELDS.find((name: string): boolean => {
      return searchableFields.includes(name);
    }) || searchableFields[0];

  const query: JSONObject = {
    [timeField]: OPERATOR_SYNTAX["GreaterThan"] as JSONObject,
  };

  if (searchableField) {
    query[searchableField] = OPERATOR_SYNTAX["Search"] as JSONObject;
  }

  return {
    tool: resource.tools["list"] as string,
    arguments: { query, sort: { [timeField]: "DESC" }, limit: 10 },
  };
}

// How `query`, `sort` and `select` are written for this resource.
function buildUsage(
  resource: DescribableResource,
  described: ResourceFields,
): JSONObject {
  const usage: JSONObject = {
    query:
      'Pass {"<field>": <value or operator>}. A plain value matches exactly, and every field given must match. Use fields marked filter, with the operators of their type.',
    sort:
      resource.modelType === ModelType.Database
        ? 'Pass {"<field>": "ASC" or "DESC"}, or {"<field>": {"direction": "DESC", "nulls": "LAST"}} to say where records with no value go (FIRST or LAST). A relation marked sort sorts by one of the fields its sortBy names: {"<relation>": {"<field>": "ASC"}}. Use fields marked sort.'
        : 'Pass {"<field>": "ASC" or "DESC"}. Use fields marked sort.',
    select: `Pass an array of field names. Omit it for all readable fields${
      resource.modelType === ModelType.Database
        ? ", except those marked large, which come back only when selected."
        : ". Select only what you need: telemetry rows can be large."
    }`,
  };

  /*
   * A relation to a state, a status or a severity comes back with what it is
   * called, so that an agent need not look its ID up with another tool.
   */
  if (
    Object.values(described.fields).some((field: DescribedField): boolean => {
      return field.comesBackWith !== undefined;
    })
  ) {
    usage["select"] =
      `${usage["select"]} A relation marked comesBackWith comes back with those fields of its record beside its ID, such as its name, whenever it or the field holding its ID is selected.`;
  }

  if (resource.modelType === ModelType.Analytics) {
    usage["time"] =
      `Telemetry tables are large: always filter on ${described.timeField}.`;
  }

  const mapField: string | undefined = Object.keys(described.fields).find(
    (name: string): boolean => {
      return (
        described.fields[name]?.type === AnalyticsColumnType.MapStringString
      );
    },
  );

  if (mapField) {
    usage["maps"] =
      `A ${AnalyticsColumnType.MapStringString} field is filtered by its keys: {"${mapField}": {"<key>": <value or operator>}}.`;
  }

  // A record's JSON, such as its custom fields, is filtered the same way.
  const jsonField: string | undefined =
    resource.modelType === ModelType.Database
      ? Object.keys(described.fields).find((name: string): boolean => {
          return (
            described.fields[name]?.type === TableColumnType.JSON &&
            described.fields[name]?.filter === true
          );
        })
      : undefined;

  if (jsonField) {
    usage["json"] =
      `A ${TableColumnType.JSON} field is filtered by its keys: {"${jsonField}": {"<key>": <value or operator>}}. IsNull and NotNull on the field itself ask whether it holds anything.`;
  }

  /*
   * What the create tool takes beside the fields: the owners an incident or
   * an alert starts with (Types/Database/OwnersOnCreate, #8198).
   */
  if (
    resource.modelType === ModelType.Database &&
    takesOwnersOnCreate(resource.name)
  ) {
    usage["owners"] =
      `The create tool takes ${OWNER_USERS_ON_CREATE_KEY} and ${OWNER_TEAMS_ON_CREATE_KEY} beside the fields: the IDs of the users and teams who own it from the start, who are told it was created. A caller who may not add them is refused before anything is saved. Owners added later may miss the created notification.`;
  }

  /*
   * What its tools refuse because OneUptime asks a person first, in every
   * mode (Tools/AlwaysAskWrites, #11177): said here, where an agent reads
   * a resource's fields, and not on the tools, whose words every client
   * loads.
   */
  if (resource.modelType === ModelType.Database) {
    const asks: string | null = describeWritesThatAskAPerson(resource.name);

    if (asks) {
      usage["asksAPerson"] = asks;
    }
  }

  /*
   * A list in order (#9650): a write of the number places that row alone,
   * so moving a row past others is the move tool's (Tools/MoveInList).
   */
  if (resource.listColumn && resource.tools["move"]) {
    usage["order"] =
      `Its rows are a list in order by ${resource.listColumn}, top first. Writing ${resource.listColumn} places only that row, even beside a row at the same number. To move a row past others, as dragging it in the dashboard does, call ${resource.tools["move"]} with resource "${resource.singularName}", the row's id and placeOfId.`;
  }

  return usage;
}

function buildDescription(resource: DescribableResource): JSONObject {
  const ModelClass:
    | { new (): DatabaseBaseModel }
    | { new (): AnalyticsBaseModel }
    | null = findModelClass(resource.name, resource.modelType);

  if (!ModelClass) {
    throw new Error(`No model found for ${resource.singularName}.`);
  }

  const described: ResourceFields =
    resource.modelType === ModelType.Database
      ? describeDatabaseFields(ModelClass as DatabaseBaseModelType)
      : describeAnalyticsFields(ModelClass as AnalyticsBaseModelType);

  const usedOperators: Set<string> = new Set(
    Object.values(described.operatorsByType).flat(),
  );

  return {
    success: true,
    resource: resource.singularName,
    tools: resource.tools,
    usage: buildUsage(resource, described),
    operators: Object.fromEntries(
      Object.entries(OPERATOR_SYNTAX).filter(([name]: [string, JSONObject]) => {
        return usedOperators.has(name);
      }),
    ),
    operatorsByType: described.operatorsByType,
    example: buildExample(resource, described),
    fields: described.fields as unknown as JSONObject,
  };
}

// A model's columns do not change while the process runs.
const descriptions: Map<string, string> = new Map();

export function describeResource(resource: DescribableResource): string {
  let description: string | undefined = descriptions.get(resource.name);

  if (description === undefined) {
    // Compact: an agent reads this, and pays for every byte of it.
    description = JSON.stringify(buildDescription(resource));
    descriptions.set(resource.name, description);
  }

  return description;
}
