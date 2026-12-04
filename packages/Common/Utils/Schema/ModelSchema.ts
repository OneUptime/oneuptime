import z, { ZodSchema } from "./Zod";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import {
  getTableColumn,
  getTableColumns,
  TableColumnMetadata,
} from "../../Types/Database/TableColumn";
import Dictionary from "../../Types/Dictionary";
import ObjectID from "../../Types/ObjectID";
import DatabaseBaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { z as ZodTypes } from "zod";
import BadDataException from "../../Types/Exception/BadDataException";
import Permission from "../../Types/Permission";
import { PermissionHelper } from "../../Types/PermissionHelper";
import { ColumnAccessControl } from "../../Types/BaseDatabase/AccessControl";
import {
  ALWAYS_READABLE_COLUMNS,
  BaseSchema,
  SchemaExample,
  ShapeRecord,
  SORT_FIELD_ORDER_SCHEMA,
  SortColumn,
} from "./BaseSchema";
import {
  getColorSchema,
  getDateSchema,
  getDomainSchema,
  getEmailSchema,
  getIPSchema,
  getNameSchema,
  getObjectIDSchema,
  getPhoneSchema,
  getPortSchema,
  getVersionSchema,
} from "./TypeSchemas";
import { getMonitorStepsSchema } from "./MonitorSchemas";
import MonitorType from "../../Types/Monitor/MonitorType";
import WorkflowStatus from "../../Types/Workflow/WorkflowStatus";
import CustomFieldType from "../../Types/CustomField/CustomFieldType";
import { getApiSingularName } from "../ModelApiName";
import { getCountByGroupColumns } from "../DeveloperDocs/CountByGroupFacts";
import { COUNT_BY_GROUP_MAX_COLUMNS } from "../../Types/Database/CountByGroup";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import { isOwnerOnlyColumn } from "../../Types/Database/AccessControl/OwnerOnlyColumn";
import { isAccountDateColumn } from "../../Types/Database/AccessControl/AccountDateColumns";
import RelationReadersUtil from "../../Types/Database/RelationReadersUtil";
import { ListOrderSettings } from "../../Types/Database/ListOrderColumn";
import {
  CREATED_BY_ACTOR_ID_COLUMN,
  CREATED_BY_ACTOR_TYPE_COLUMN,
  LAST_MODIFIED_AT_COLUMN,
  LAST_MODIFIED_BY_ACTOR_ID_COLUMN,
  LAST_MODIFIED_BY_ACTOR_TYPE_COLUMN,
  LAST_MODIFIED_BY_USER_ID_COLUMN,
} from "../../Types/Database/RecordActor";

export type ModelSchemaType = ZodSchema;

/*
 * The text columns an encrypted secret is stored in. An encrypted JSON
 * column holds a map of them, not one string, so it is left as it is.
 */
const ENCRYPTED_SECRET_COLUMN_TYPES: Array<TableColumnType> = [
  TableColumnType.ShortText,
  TableColumnType.LongText,
  TableColumnType.VeryLongText,
];

/*
 * The model a relation column points at, as the generated spec names it:
 * `tag` is what that model's endpoints are tagged with (the singular name
 * the API keeps, getApiSingularName).
 */
export interface ModelRelationReference {
  tag: string;
  tableName: string;
}

// A column a query, sort or select may name.
interface ReadableColumn {
  key: string;
  column: TableColumnMetadata;
}

/*
 * WHAT A QUERY CAN DO WITH A COLUMN OF EACH TYPE, as the API runs it:
 * JSONFunctions.deserialize reads the operator, QueryPermission checks the
 * column and QueryUtil.serializeQuery compiles it.
 * Tests/Utils/Schema/ModelSchemaQuery runs every filter the spec documents,
 * on every column of every documented model, through all three. The OpenAPI
 * spec, the MCP server's oneuptime_describe_resource and the developer docs
 * read these lists.
 */
const PRESENCE_OPERATORS: Array<string> = ["IsNull", "NotNull"];

const COMMON_OPERATORS: Array<string> = [
  "EqualTo",
  "NotEqual",
  ...PRESENCE_OPERATORS,
  "EqualToOrNull",
];

const ID_OPERATORS: Array<string> = [...COMMON_OPERATORS, "Includes"];

const TEXT_OPERATORS: Array<string> = [
  ...COMMON_OPERATORS,
  "Search",
  "Includes",
];

const RANGE_OPERATORS: Array<string> = [
  ...COMMON_OPERATORS,
  "GreaterThan",
  "LessThan",
  "GreaterThanOrEqual",
  "LessThanOrEqual",
  "InBetween",
];

const OPERATORS_BY_COLUMN_TYPE: Record<TableColumnType, Array<string>> = {
  [TableColumnType.ObjectID]: ID_OPERATORS,
  [TableColumnType.Email]: ID_OPERATORS,
  [TableColumnType.Phone]: ID_OPERATORS,
  [TableColumnType.HashedString]: ID_OPERATORS,
  [TableColumnType.Slug]: ID_OPERATORS,
  [TableColumnType.ShortText]: TEXT_OPERATORS,
  [TableColumnType.LongText]: TEXT_OPERATORS,
  [TableColumnType.VeryLongText]: TEXT_OPERATORS,
  [TableColumnType.Name]: TEXT_OPERATORS,
  [TableColumnType.Description]: TEXT_OPERATORS,
  [TableColumnType.Domain]: TEXT_OPERATORS,
  [TableColumnType.Markdown]: TEXT_OPERATORS,
  [TableColumnType.Number]: RANGE_OPERATORS,
  [TableColumnType.PositiveNumber]: RANGE_OPERATORS,
  [TableColumnType.SmallNumber]: RANGE_OPERATORS,
  [TableColumnType.SmallPositiveNumber]: RANGE_OPERATORS,
  [TableColumnType.BigNumber]: RANGE_OPERATORS,
  [TableColumnType.BigPositiveNumber]: RANGE_OPERATORS,
  [TableColumnType.Date]: RANGE_OPERATORS,
  [TableColumnType.Boolean]: COMMON_OPERATORS,
  /*
   * On each key: {"customFields": {"<key>": <value or operator>}}, as
   * JSONColumnQuery compiles it. NotEqual on the column itself is read as a
   * key named "_value".
   */
  [TableColumnType.JSON]: [
    ...TEXT_OPERATORS,
    "GreaterThan",
    "LessThan",
    "GreaterThanOrEqual",
    "LessThanOrEqual",
    "InBetween",
  ],
  // A relation list. The API refuses NotEqual on one (UUIDColumnFilter).
  [TableColumnType.EntityArray]: ["EqualTo", ...PRESENCE_OPERATORS, "Includes"],
  // A relation, filtered through its own fields, is no field of a query.
  [TableColumnType.Entity]: [
    "EqualTo",
    "NotEqual",
    ...PRESENCE_OPERATORS,
    "Includes",
  ],
  /*
   * A JSON document or a file's bytes: only whether there is one can be
   * asked. Postgres reads text compared with a monitor's steps as JSON, and
   * refuses it.
   */
  [TableColumnType.MonitorSteps]: PRESENCE_OPERATORS,
  [TableColumnType.File]: PRESENCE_OPERATORS,
  [TableColumnType.Buffer]: PRESENCE_OPERATORS,
  [TableColumnType.Array]: ["EqualTo", "NotEqual", ...PRESENCE_OPERATORS],
  [TableColumnType.Color]: COMMON_OPERATORS,
  [TableColumnType.Version]: COMMON_OPERATORS,
  [TableColumnType.Password]: COMMON_OPERATORS,
  [TableColumnType.OTP]: COMMON_OPERATORS,
  [TableColumnType.ShortURL]: COMMON_OPERATORS,
  [TableColumnType.LongURL]: COMMON_OPERATORS,
  [TableColumnType.HTML]: COMMON_OPERATORS,
  [TableColumnType.JavaScript]: COMMON_OPERATORS,
  [TableColumnType.CSS]: COMMON_OPERATORS,
  [TableColumnType.Permission]: COMMON_OPERATORS,
  [TableColumnType.CustomFieldType]: COMMON_OPERATORS,
  [TableColumnType.MonitorType]: COMMON_OPERATORS,
  [TableColumnType.WorkflowStatus]: COMMON_OPERATORS,
  [TableColumnType.IP]: COMMON_OPERATORS,
  [TableColumnType.Port]: COMMON_OPERATORS,
};

// Each type's filter, built once (ModelSchema.getQueryFilterSchema).
const QUERY_FILTER_SCHEMAS: Map<TableColumnType, ZodTypes.ZodTypeAny> =
  new Map();

// Each model's relation select, built once (getRelationSelectSchema).
const RELATION_SELECT_SCHEMAS: Map<string, ModelSchemaType> = new Map();

/*
 * Each model's relation sort and the fields it names, built once
 * (getRelationSortSchema, getRelationSortFields).
 */
const RELATION_SORT_SCHEMAS: Map<string, ModelSchemaType> = new Map();
const RELATION_SORT_FIELDS: Map<string, Array<string>> = new Map();

// What a related record is called by, after the column its model declares.
const NAME_FIELDS: ReadonlyArray<string> = ["name", "title"];

/*
 * WHAT CREATED A RECORD AND WHO LAST MODIFIED IT, DESCRIBED ONCE (#10527).
 *
 * Every record keeps them, on the base model (Types/Database/RecordActor,
 * #10290). Written on each resource the way a column is, with its words and
 * its permissions on each, they were the same six descriptions over a
 * thousand times, 4.4 MB of the spec. So each is a schema of its own,
 * published once by these names, and a resource's model and read schemas
 * refer to it (getRecordActorSchema): `"lastModifiedAt": {"$ref":
 * "#/components/schemas/RecordLastModifiedAt"}`. Read only, as only
 * OneUptime writes them. Who may read them is the record's own readers who
 * may read who created it (DatabaseBaseModel.getColumnAccessControlForAllColumns),
 * as the API reference says on each resource.
 *
 * The relation over the person, lastModifiedByUser, is a relation like
 * createdByUser: no field of a record's schema, and in its sort schema as
 * the person's fields, by reference already.
 */
export const RECORD_ACTOR_SCHEMA_NAMES: Readonly<Record<string, string>> = {
  [CREATED_BY_ACTOR_TYPE_COLUMN]: "RecordCreatedByActorType",
  [CREATED_BY_ACTOR_ID_COLUMN]: "RecordCreatedByActorId",
  [LAST_MODIFIED_AT_COLUMN]: "RecordLastModifiedAt",
  [LAST_MODIFIED_BY_ACTOR_TYPE_COLUMN]: "RecordLastModifiedByActorType",
  [LAST_MODIFIED_BY_ACTOR_ID_COLUMN]: "RecordLastModifiedByActorId",
  [LAST_MODIFIED_BY_USER_ID_COLUMN]: "RecordLastModifiedByUserId",
};

// Each built once, by its name in RECORD_ACTOR_SCHEMA_NAMES.
const RECORD_ACTOR_SCHEMAS: Map<string, ZodTypes.ZodTypeAny> = new Map();

/*
 * THE COLUMNS EVERY RECORD HAS, DESCRIBED ONCE.
 *
 * A record's ID, when it was created, updated and deleted, and its version
 * are the base model's own columns (DatabaseBaseModel): the same type and
 * words on every resource, read only, as only OneUptime writes them.
 * Written out on each resource's model, read and delete schemas, they were
 * the same five fields 5,321 times, 0.6 MB of a spec held to a budget
 * (OpenAPISpecBudget). So each is a schema of its own, published once by
 * these names, and a resource refers to it as it does to what created the
 * record (RECORD_ACTOR_SCHEMA_NAMES): `"createdAt": {"$ref":
 * "#/components/schemas/RecordCreatedAt"}`. No create or update schema has
 * one. A model that declares one of these columns its own way keeps its
 * own, written out (getBaseColumnSchema).
 */
export const BASE_COLUMN_SCHEMA_NAMES: Readonly<Record<string, string>> = {
  _id: "RecordId",
  createdAt: "RecordCreatedAt",
  updatedAt: "RecordUpdatedAt",
  deletedAt: "RecordDeletedAt",
  version: "RecordVersion",
};

// Each built once, by its name in BASE_COLUMN_SCHEMA_NAMES.
const BASE_COLUMN_SCHEMAS: Map<string, ZodTypes.ZodTypeAny> = new Map();

const EXAMPLE_ID: string = "123e4567-e89b-12d3-a456-426614174000";

/*
 * What a text field's example is when its column gives none of its own
 * (TableColumn.example, or the first of its allowedValues): placeholders,
 * which a reader replaces.
 */
const SHORT_TEXT_EXAMPLE: string = "Example short text";
const LONG_TEXT_EXAMPLE: string =
  "This is an example of longer text content that might be stored in this field.";
const VERY_LONG_TEXT_EXAMPLE: string =
  "This is an example of very long text content that might be stored in this field. It can contain a lot of information, such as detailed descriptions, comments, or any other lengthy text data that needs to be stored in the database.";

// What a column's description may already end its sentence with.
const SENTENCE_END_PUNCTUATION: ReadonlyArray<string> = [".", "!", "?"];

const EXAMPLE_TIME: string = "2026-01-01T00:00:00.000Z";

// Type for schema method functions
type SchemaMethodFunction = (data: {
  modelType: new () => DatabaseBaseModel;
}) => ModelSchemaType;

export class ModelSchema extends BaseSchema {
  /**
   * Format permissions array into a human-readable string for OpenAPI documentation
   */
  private static formatPermissionsForSchema(
    permissions: Array<Permission> | undefined,
  ): string {
    if (!permissions || permissions.length === 0) {
      return "No access - you don't have permission for this operation";
    }

    return PermissionHelper.getPermissionTitles(permissions).join(", ");
  }

  /**
   * Get permissions description for a column to add to OpenAPI schema
   */
  private static getColumnPermissionsDescription(
    model: DatabaseBaseModel,
    key: string,
  ): string {
    const accessControl: ColumnAccessControl | undefined =
      model.getColumnAccessControlForAllColumns()[key];

    if (!accessControl) {
      return "";
    }

    /*
     * A column only OneUptime writes takes no value from a create or an
     * update through the API, whatever its lists say (#10053): nobody, then.
     */
    const column: TableColumnMetadata | undefined =
      model.getTableColumnMetadata(key);
    const writtenOnlyByOneUptime: boolean = Boolean(
      column && ModelSchema.isWrittenOnlyByOneUptime(column),
    );

    const createPermissions: string = this.formatPermissionsForSchema(
      writtenOnlyByOneUptime ? [] : accessControl.create,
    );
    const readPermissions: string = this.formatPermissionsForSchema(
      accessControl.read,
    );
    const updatePermissions: string = this.formatPermissionsForSchema(
      writtenOnlyByOneUptime ? [] : accessControl.update,
    );

    return `Permissions - Create: [${createPermissions}], Read: [${readPermissions}], Update: [${updatePermissions}]`;
  }

  /*
   * A column's description as the spec writes it: the column's own words as
   * one sentence, then its permissions clause. A full stop is added only to
   * words that end without one - most columns' descriptions end with their
   * own ("Date and Time when the object was created."), and joining them
   * with ". " wrote "created.. Permissions - ..." for more than half the
   * spec's columns, which the API reference and every client reading the
   * spec showed.
   */
  public static describeColumnWithPermissions(
    description: string,
    permissionsDescription: string,
  ): string {
    const words: string = description.trim();

    if (!permissionsDescription) {
      return words;
    }

    if (!words) {
      return permissionsDescription;
    }

    const endsWithItsOwnPunctuation: boolean = SENTENCE_END_PUNCTUATION.some(
      (mark: string) => {
        return words.endsWith(mark);
      },
    );

    return `${words}${endsWithItsOwnPunctuation ? "" : "."} ${permissionsDescription}`;
  }

  /*
   * The values a text column takes, when it takes one of a few
   * (TableColumn.allowedValues): the spec's enum for the field, each value
   * once - an enum can give two names one value (MimeType's jpg and jpeg).
   */
  public static getAllowedValues(
    column: TableColumnMetadata,
  ): Array<string> | undefined {
    if (!column.allowedValues || column.allowedValues.length === 0) {
      return undefined;
    }

    return Array.from(new Set(column.allowedValues));
  }

  /*
   * A text field's example: its column's own (TableColumn.example), else
   * the first value it takes when it takes one of a few - "aws" for a cloud
   * account's provider - else the placeholder for its type. Clients copy
   * it: the Terraform provider's examples, the API reference, MCP's tool
   * schemas, the Dashboard's Developer pages.
   */
  public static getTextExample(
    column: TableColumnMetadata,
    placeholder: string,
  ): string {
    if (typeof column.example === "string" && column.example.trim()) {
      return column.example;
    }

    return ModelSchema.getAllowedValues(column)?.[0] || placeholder;
  }

  /*
   * What the spec says about a text field's value: a string, its example,
   * and the values it takes when it takes one of a few.
   */
  private static getTextOpenApi(
    column: TableColumnMetadata,
    placeholder: string,
  ): { type: "string"; example: string; enum?: Array<string> } {
    const allowedValues: Array<string> | undefined =
      ModelSchema.getAllowedValues(column);

    return {
      type: "string",
      example: ModelSchema.getTextExample(column, placeholder),
      ...(allowedValues ? { enum: allowedValues } : {}),
    };
  }

  /*
   * What the spec says about a permission column - a team's, an API key's
   * or a custom role's permission: the permission's key, such as
   * IncidentMember or ReadProjectIncident. A string, as the API takes and
   * answers it. It was documented as an object, with the example {"read":
   * true, "write": false, "delete": false}, so every client generated from
   * the spec took it as JSON: the Terraform provider asked for
   * jsonencode("IncidentMember") and the CLI for '"IncidentMember"'
   * (#10300). x-oneuptime-type says which string it is, so the provider
   * still takes the key written the way it used to ask for.
   *
   * No enum: a team may be given more than 1,600 permissions, and more come
   * with each release. A client generated from an enum would refuse every
   * permission added after it was, and the enum would add tens of KB to the
   * spec at each of the twelve places a permission column appears. The
   * server says of a value that is no permission which picker lists the
   * ones it takes.
   */
  public static getPermissionOpenApi(column: TableColumnMetadata): {
    type: "string";
    example: string;
    "x-oneuptime-type": string;
  } {
    return {
      type: "string",
      example:
        typeof column.example === "string" && column.example.trim()
          ? column.example
          : Permission.IncidentMember,
      "x-oneuptime-type": TableColumnType.Permission,
    };
  }

  /*
   * The shared schema of a column that says what created a record or who
   * last modified it (RECORD_ACTOR_SCHEMA_NAMES), or null for any other
   * column: the column's type, its own words once, read only, under the
   * name the spec publishes it by. Built from the base model's column the
   * first time it is asked for, so every resource refers to the same one.
   */
  public static getRecordActorSchema(data: {
    key: string;
    column: TableColumnMetadata;
    relation?: ModelRelationReference | undefined;
  }): ZodTypes.ZodTypeAny | null {
    const name: string | undefined = RECORD_ACTOR_SCHEMA_NAMES[data.key];

    if (!name || data.column.type === TableColumnType.Entity) {
      return null;
    }

    let schema: ZodTypes.ZodTypeAny | undefined =
      RECORD_ACTOR_SCHEMAS.get(name);

    if (!schema) {
      schema = this.annotateColumn({
        zodType: this.getZodTypeForColumn(data.column, "read"),
        description: data.column.description || data.column.title || "",
        relation: data.relation,
      }).openapi(name);

      RECORD_ACTOR_SCHEMAS.set(name, schema);
    }

    return schema;
  }

  /*
   * The shared schema of a column every record has (BASE_COLUMN_SCHEMA_NAMES),
   * or null for any other column: the column's type and its own words, read
   * only, under the name the spec publishes it by. Null too for one a model
   * declares its own way rather than taking the base model's, which is
   * described where it is, as any column is. Built the first time it is
   * asked for, so every resource refers to the same one.
   */
  public static getBaseColumnSchema(data: {
    key: string;
    column: TableColumnMetadata;
  }): ZodTypes.ZodTypeAny | null {
    const name: string | undefined = BASE_COLUMN_SCHEMA_NAMES[data.key];

    if (
      !name ||
      data.column !== getTableColumn(new DatabaseBaseModel(), data.key)
    ) {
      return null;
    }

    let schema: ZodTypes.ZodTypeAny | undefined = BASE_COLUMN_SCHEMAS.get(name);

    if (!schema) {
      schema = this.annotateColumn({
        zodType: this.getZodTypeForColumn(data.column, "read"),
        description: data.column.description || data.column.title || "",
        volatile: data.column.volatile,
      }).openapi(name);

      BASE_COLUMN_SCHEMAS.set(name, schema);
    }

    return schema;
  }

  /*
   * A column's description in a record's schema: its own words, then who
   * may create, read and update it - unless only OneUptime writes it. A
   * read-only field says so (readOnly), and "Create: [No access], Update:
   * [No access]" on each of them said it again, on 11,397 fields and 3.4 MB
   * of the spec (#10527). Who may read a record says who may read its
   * fields; the API reference lists each field's readers.
   */
  private static describeColumn(
    model: DatabaseBaseModel,
    key: string,
    column: TableColumnMetadata,
  ): string {
    const words: string = column.description || column.title || "";

    return ModelSchema.describeColumnWithPermissions(
      words,
      ModelSchema.isWrittenOnlyByOneUptime(column)
        ? ""
        : this.getColumnPermissionsDescription(model, key),
    );
  }

  public static getModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
  }): ModelSchemaType {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();

    const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);

    const shape: ShapeRecord = {};

    // Get column access control for permission filtering
    const columnAccessControl: Dictionary<ColumnAccessControl> =
      model.getColumnAccessControlForAllColumns();

    const relations: Dictionary<ModelRelationReference> =
      this.getRelationReferences(columns);

    for (const key in columns) {
      const column: TableColumnMetadata | undefined = columns[key];
      if (!column) {
        continue;
      }

      // Skip Entity columns but keep EntityArray columns
      if (column.type === TableColumnType.Entity) {
        continue;
      }

      // Filter out columns with no permissions (root-only access)
      const accessControl: ColumnAccessControl | undefined =
        columnAccessControl[key];
      if (accessControl) {
        // Check if column has any permissions defined for read operation (general schema assumes read access)
        const hasReadPermissions: boolean =
          accessControl.read && accessControl.read.length > 0;

        // If no read permissions are defined, exclude the column from general schema
        if (!hasReadPermissions) {
          continue;
        }
      }

      // Described once, for every resource (getRecordActorSchema).
      const recordActorSchema: ZodTypes.ZodTypeAny | null =
        this.getRecordActorSchema({
          key: key,
          column: column,
          relation: relations[key],
        });

      if (recordActorSchema) {
        shape[key] = recordActorSchema.optional();
        continue;
      }

      // Described once, for every resource (getBaseColumnSchema).
      const baseColumnSchema: ZodTypes.ZodTypeAny | null =
        this.getBaseColumnSchema({ key: key, column: column });

      if (baseColumnSchema) {
        shape[key] = baseColumnSchema.optional();
        continue;
      }

      let zodType: ZodTypes.ZodTypeAny;

      if (column.type === TableColumnType.ObjectID) {
        zodType = getObjectIDSchema();
      } else if (column.type === TableColumnType.Color) {
        zodType = getColorSchema();
      } else if (column.type === TableColumnType.MonitorSteps) {
        zodType = getMonitorStepsSchema();
      } else if (column.type === TableColumnType.Date) {
        zodType = getDateSchema();
      } else if (column.type === TableColumnType.VeryLongText) {
        zodType = z
          .string()
          .openapi(ModelSchema.getTextOpenApi(column, VERY_LONG_TEXT_EXAMPLE));
      } else if (
        column.type === TableColumnType.Number ||
        column.type === TableColumnType.PositiveNumber
      ) {
        const openapiConfig: any = { type: "number", example: 42 };
        if (column.defaultValue !== undefined) {
          openapiConfig.default = column.defaultValue;
        }
        zodType = z.number().openapi(openapiConfig);
      } else if (column.type === TableColumnType.Email) {
        zodType = getEmailSchema();
      } else if (column.type === TableColumnType.HashedString) {
        /*
         * format: password marks the field as a secret for spec consumers
         * (the Terraform provider generator emits Sensitive: true for it).
         */
        zodType = z.string().openapi({
          type: "string",
          format: "password",
          example: "hashed_string_value",
        });
      } else if (column.type === TableColumnType.Slug) {
        zodType = z
          .string()
          .openapi({ type: "string", example: "example-slug-value" });
      } else if (column.type === TableColumnType.ShortText) {
        const openapiConfig: any = ModelSchema.getTextOpenApi(
          column,
          SHORT_TEXT_EXAMPLE,
        );
        if (column.defaultValue !== undefined) {
          openapiConfig.default = column.defaultValue;
        }
        zodType = z.string().openapi(openapiConfig);
      } else if (column.type === TableColumnType.LongText) {
        const openapiConfig: any = ModelSchema.getTextOpenApi(
          column,
          LONG_TEXT_EXAMPLE,
        );
        if (column.defaultValue !== undefined) {
          openapiConfig.default = column.defaultValue;
        }
        zodType = z.string().openapi(openapiConfig);
      } else if (column.type === TableColumnType.Phone) {
        zodType = getPhoneSchema();
      } else if (column.type === TableColumnType.Version) {
        zodType = getVersionSchema();
      } else if (column.type === TableColumnType.Password) {
        zodType = z.string().openapi({
          type: "string",
          format: "password",
          example: "••••••••",
        });
      } else if (column.type === TableColumnType.Name) {
        zodType = getNameSchema();
      } else if (column.type === TableColumnType.Description) {
        zodType = z.string().openapi({
          type: "string",
          example: "This is a description of the item",
        });
      } else if (column.type === TableColumnType.File) {
        zodType = z.any().openapi({
          type: "string",
          format: "binary",
        });
      } else if (column.type === TableColumnType.Buffer) {
        zodType = z.any().openapi({
          type: "string",
          format: "binary",
        });
      } else if (column.type === TableColumnType.ShortURL) {
        zodType = z.string().url().openapi({
          type: "string",
          example: "https://short.url/abc123",
        });
      } else if (column.type === TableColumnType.Markdown) {
        zodType = z.string().openapi({
          type: "string",
          example: "# Heading\n\nThis is **markdown** content",
        });
      } else if (column.type === TableColumnType.Domain) {
        zodType = getDomainSchema();
      } else if (column.type === TableColumnType.Port) {
        zodType = getPortSchema();
      } else if (column.type === TableColumnType.IP) {
        zodType = getIPSchema();
      } else if (column.type === TableColumnType.LongURL) {
        zodType = z.string().url().openapi({
          type: "string",
          example: "https://www.example.com/path/to/resource?param=value",
        });
      } else if (column.type === TableColumnType.OTP) {
        zodType = z.string().openapi({
          type: "string",
          example: "123456",
        });
      } else if (column.type === TableColumnType.HTML) {
        zodType = z.string().openapi({
          type: "string",
          example: "<div><h1>Title</h1><p>Content</p></div>",
        });
      } else if (column.type === TableColumnType.JavaScript) {
        zodType = z.string().openapi({
          type: "string",
          example: "function example() { return true; }",
        });
      } else if (column.type === TableColumnType.CSS) {
        zodType = z.string().openapi({
          type: "string",
          example: "body { color: #333; margin: 0; }",
        });
      } else if (column.type === TableColumnType.Array) {
        zodType = z.array(z.any()).openapi({
          type: "array",
          items: {
            type: "string",
          },
          "x-ordered": column.ordered === true,
          example: ["item1", "item2", "item3"],
        });
      } else if (column.type === TableColumnType.SmallPositiveNumber) {
        const openapiConfig: any = {
          type: "integer",
          example: 5,
        };
        if (column.defaultValue !== undefined) {
          openapiConfig.default = column.defaultValue;
        }
        zodType = z.number().int().nonnegative().openapi(openapiConfig);
      } else if (column.type === TableColumnType.BigPositiveNumber) {
        const openapiConfig: any = {
          type: "number",
          example: 1000000,
        };
        if (column.defaultValue !== undefined) {
          openapiConfig.default = column.defaultValue;
        }
        zodType = z.number().nonnegative().openapi(openapiConfig);
      } else if (column.type === TableColumnType.SmallNumber) {
        const openapiConfig: any = {
          type: "integer",
          example: 10,
        };
        if (column.defaultValue !== undefined) {
          openapiConfig.default = column.defaultValue;
        }
        zodType = z.number().int().openapi(openapiConfig);
      } else if (column.type === TableColumnType.BigNumber) {
        const openapiConfig: any = {
          type: "number",
          example: 1000000,
        };
        if (column.defaultValue !== undefined) {
          openapiConfig.default = column.defaultValue;
        }
        zodType = z.number().openapi(openapiConfig);
      } else if (column.type === TableColumnType.Permission) {
        zodType = z.string().openapi(ModelSchema.getPermissionOpenApi(column));
      } else if (column.type === TableColumnType.CustomFieldType) {
        // What a custom field holds: "Text", "Number", "Dropdown"...
        zodType = z.string().openapi({
          type: "string",
          enum: Object.values(CustomFieldType),
          example: CustomFieldType.Text,
        });
      } else if (column.type === TableColumnType.MonitorType) {
        zodType = z.string().openapi({
          type: "string",
          enum: Object.values(MonitorType),
          example: MonitorType.Manual,
        });
      } else if (column.type === TableColumnType.WorkflowStatus) {
        zodType = z.string().openapi({
          type: "string",
          enum: Object.values(WorkflowStatus),
          example: "In Progress",
        });
      } else if (column.type === TableColumnType.Boolean) {
        const openapiConfig: any = { type: "boolean", example: true };
        if (column.defaultValue !== undefined) {
          openapiConfig.default = column.defaultValue;
        }
        zodType = z.boolean().openapi(openapiConfig);
      } else if (column.type === TableColumnType.JSON) {
        zodType = z.any().openapi({
          type: "object",
          example: { key: "value", nested: { data: 123 } },
        });
      } else if (column.type === TableColumnType.EntityArray) {
        const entityArrayType: (new () => DatabaseBaseModel) | undefined =
          column.modelType;
        if (!entityArrayType) {
          continue;
        }
        zodType = z
          .array(
            z.lazy(() => {
              return ModelSchema.getModelSchema({
                modelType: entityArrayType as new () => DatabaseBaseModel,
              });
            }),
          )
          .openapi({
            type: "array",
            items: {
              type: "object",
              properties: {
                _id: {
                  type: "string",
                  format: "uuid",
                  description: "Unique identifier for the entity",
                },
              },
            },
            "x-ordered": column.ordered === true,
            example: [
              {
                _id: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
              },
            ],
          });
      } else if (column.type === TableColumnType.Entity) {
        const entityType: (new () => DatabaseBaseModel) | undefined =
          column.modelType;

        if (!entityType) {
          continue;
        }

        const schema: ModelSchemaType = ModelSchema.getModelSchema({
          modelType: entityType,
        });
        zodType = z
          .lazy(() => {
            return schema;
          })
          .openapi({
            type: "object",
            properties: {
              _id: {
                type: "string",
                format: "uuid",
                description: "Unique identifier for the entity",
                example: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
              },
            },
            example: {
              _id: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
            },
          });
      } else {
        // Fallback for unknown column types - use a generic object type
        zodType = z.any().openapi({
          type: "object",
          description: "Unknown type field",
          example: null,
        });
      }

      if (column.required) {
        // leave as is
      } else {
        zodType = zodType.optional();
      }

      // The column's words, then who may write and read it (describeColumn).
      zodType = this.annotateColumn({
        zodType: zodType,
        description: this.describeColumn(model, key, column),
        relation: relations[key],
        changesOnlyWith: column.changesOnlyWith,
        serverOwned: column.serverOwned,
        volatile: column.volatile,
      });

      // Mark computed fields as readOnly in OpenAPI spec
      if (ModelSchema.isWrittenOnlyByOneUptime(column)) {
        zodType = zodType.openapi({ readOnly: true });
      }

      // A secret, as getZodTypeForColumn says too.
      zodType = ModelSchema.annotateSecret(zodType, column);

      shape[key] = zodType;
    }

    const schema: ModelSchemaType = z.object(shape);

    return schema;
  }

  /*
   * A column's own documentation, set where the generated spec reads it.
   *
   * `.describe()` alone loses to a type that brings a description of its own
   * in its openapi metadata - ObjectID ("A unique identifier for an object,
   * represented as a UUID") and Date ("A date time object") among them - so
   * every id and date column of every model was documented as nothing but its
   * type. Setting it as openapi metadata as well lets the column's words win.
   *
   * A relation's id column and a relation list also name the model they point
   * at (`x-oneuptime-relation`): `tag` is the name that model's endpoints are
   * tagged with, so a client generated from the spec - the Terraform provider
   * - can say which of its resources an id belongs to.
   *
   * A column that changes only together with a new value of another
   * (TableColumnMetadata.changesOnlyWith) names that column
   * (`x-oneuptime-changes-only-with`), so the Terraform provider refuses,
   * at plan time, a plan that changes it alone (#9814).
   *
   * A column OneUptime keeps once the record exists (TableColumnMetadata
   * .serverOwned) says so, and how (`x-oneuptime-server-owned`: "always" or
   * "after-create"), so the Terraform and Crossplane providers leave it to
   * OneUptime (#9985).
   *
   * A column OneUptime rewrites as the record runs (TableColumnMetadata
   * .volatile) says so (`x-oneuptime-volatile`), so the Terraform provider
   * keeps it out of its resources' state and never plans its moving as a
   * change (#12470).
   */
  private static annotateColumn(data: {
    zodType: ZodTypes.ZodTypeAny;
    description: string;
    relation?: ModelRelationReference | undefined;
    changesOnlyWith?: string | undefined;
    serverOwned?: ServerOwned | undefined;
    volatile?: boolean | undefined;
    disableOpenApiSchema?: boolean | undefined;
  }): ZodTypes.ZodTypeAny {
    let zodType: ZodTypes.ZodTypeAny = data.zodType;

    if (data.description) {
      zodType = zodType.describe(data.description);
    }

    if (data.disableOpenApiSchema) {
      return zodType;
    }

    if (data.description) {
      zodType = zodType.openapi({ description: data.description });
    }

    if (data.relation) {
      zodType = zodType.openapi({
        "x-oneuptime-relation": data.relation,
      } as any);
    }

    if (data.changesOnlyWith) {
      zodType = zodType.openapi({
        "x-oneuptime-changes-only-with": data.changesOnlyWith,
      } as any);
    }

    if (data.serverOwned) {
      zodType = zodType.openapi({
        "x-oneuptime-server-owned": data.serverOwned,
      } as any);
    }

    if (data.volatile) {
      zodType = zodType.openapi({
        "x-oneuptime-volatile": true,
      } as any);
    }

    return zodType;
  }

  /*
   * Whether only OneUptime writes the column, so no create or update
   * schema offers it and every schema marks it read only: a computed column,
   * which OneUptime fills in, and one OneUptime keeps from the record's
   * creation on (ServerOwned.Always).
   */
  public static isWrittenOnlyByOneUptime(column: TableColumnMetadata): boolean {
    return (
      Boolean(column.computed) || column.serverOwned === ServerOwned.Always
    );
  }

  /*
   * The lists of related records an update of `modelType` can add single
   * entries to and take them off (addToList and removeFromList,
   * Types/Database/ListChanges, #10135): each list its update schema
   * documents - a list a caller may update, which only OneUptime does not
   * write - by its field, in the model's order.
   */
  public static getListsChangedEntryByEntry(
    modelType: new () => DatabaseBaseModel,
  ): Array<string> {
    const model: DatabaseBaseModel = new modelType();
    const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
    const accessControl: Dictionary<ColumnAccessControl> =
      model.getColumnAccessControlForAllColumns();

    return Object.keys(columns).filter((key: string): boolean => {
      const column: TableColumnMetadata | undefined = columns[key];

      return Boolean(
        column &&
          column.type === TableColumnType.EntityArray &&
          !column.hideColumnInDocumentation &&
          !ModelSchema.isWrittenOnlyByOneUptime(column) &&
          (accessControl[key]?.update || []).length > 0,
      );
    });
  }

  /*
   * The model each relation of `columns` points at, keyed by the column a
   * caller writes: a many-to-one relation's id column (`labelId` for
   * `label`), and a relation list itself (`labels`).
   */
  public static getRelationReferences(
    columns: Dictionary<TableColumnMetadata>,
  ): Dictionary<ModelRelationReference> {
    const references: Dictionary<ModelRelationReference> = {};

    for (const key in columns) {
      const column: TableColumnMetadata | undefined = columns[key];

      if (!column?.modelType) {
        continue;
      }

      let columnKey: string | undefined = undefined;

      if (
        column.type === TableColumnType.Entity &&
        column.manyToOneRelationColumn
      ) {
        columnKey = column.manyToOneRelationColumn;
      } else if (column.type === TableColumnType.EntityArray) {
        columnKey = key;
      }

      if (!columnKey) {
        continue;
      }

      const target: DatabaseBaseModel = new column.modelType();
      const tableName: string | null = target.tableName;

      if (!tableName) {
        continue;
      }

      /*
       * By the name the API keeps, the one OpenAPI.ts tags the model's
       * endpoints with. A model renamed on screen (#6817: an On-Call Policy
       * Schedule is an On-Call Schedule) keeps its tag, and its screen name
       * here named a tag no endpoint has: the Terraform provider found no
       * resource for the relation, and its docs example was not a list of
       * ids.
       */
      references[columnKey] = {
        tag: getApiSingularName(target) || tableName,
        tableName: tableName,
      };
    }

    return references;
  }

  /*
   * The column types a sort is offered on: those that hold one plain value,
   * text, a number, a time or a flag, which the database orders as people
   * read them. Every number is one: a severity's place in its list is a
   * small number (IncidentSeverity.order), which
   * { "incidentSeverity": { "order": "ASC" } } sorts incidents by. A domain
   * is a name: a status page's domains sort by theirs, A to Z, which the
   * API's refusal of { "domain": "ASC" } tells a caller to send. The API
   * orders by any column (SortValidator); this is what the spec offers.
   */
  public static getSortableTypes(): Array<TableColumnType> {
    return [
      TableColumnType.VeryLongText,
      TableColumnType.Slug,
      TableColumnType.ShortText,
      TableColumnType.LongText,
      TableColumnType.Name,
      TableColumnType.Domain,
      TableColumnType.Number,
      TableColumnType.SmallNumber,
      TableColumnType.SmallPositiveNumber,
      TableColumnType.PositiveNumber,
      TableColumnType.BigNumber,
      TableColumnType.BigPositiveNumber,
      TableColumnType.Date,
      TableColumnType.Boolean,
      TableColumnType.Description,
      TableColumnType.ObjectID,
    ];
  }

  /*
   * The columns a query may name, each referring to its type's filter
   * (getQueryFilterSchema).
   *
   * Neither this object's .openapi() nor a field's names a `type`:
   * zod-to-openapi takes a `type` there for the whole schema and leaves out
   * the properties and operators it would have generated, so the spec listed
   * no field of any query at all.
   *
   * Other keys are not refused: a query also filters a record by the fields
   * of a record its relation names, and one with owners by who owns it
   * (QueryPermission checks both), as the API reference describes.
   */
  public static getQueryModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
    disableOpenApiSchema?: boolean;
  }): ModelSchemaType {
    const model: DatabaseBaseModel = new data.modelType();
    const columns: Array<ReadableColumn> = this.getReadableColumns(model);
    const shape: ShapeRecord = {};

    for (const { key, column } of columns) {
      shape[key] = this.getQueryFilterSchema(column.type).optional();
    }

    return this.applyOpenApi(
      z.object(shape),
      {
        description: `Query schema for ${model.tableName || "model"}. A field takes a value, which it matches exactly, or an operator its type allows. A relation is filtered by the fields of the record it names, {"<relation>": {"<field>": <value or Search>}}, and a resource with owners by who owns it, {"owners": {"_type": "OwnedBy", "userIds": [...], "teamIds": [...]}}.`,
        example: this.getQuerySchemaExample(columns),
      },
      data.disableOpenApiSchema || false,
    );
  }

  /*
   * The operators a query can use on a column of this type - on a JSON
   * column, on each of its keys.
   */
  public static getValidOperatorsForColumnType(
    columnType: TableColumnType,
  ): Array<string> {
    return OPERATORS_BY_COLUMN_TYPE[columnType] || COMMON_OPERATORS;
  }

  /*
   * What a query field of this type takes: a value, which it matches exactly,
   * or one of its operators. Built once for each type and published as a
   * schema of its own, <Type>Filter, that every query field of the type
   * refers to: spelled out on each of the 7,700 query fields, the operators
   * would have made most of the spec, and a client generated from it would
   * have had a type for each.
   */
  public static getQueryFilterSchema(
    columnType: TableColumnType,
  ): ZodTypes.ZodTypeAny {
    let filter: ZodTypes.ZodTypeAny | undefined =
      QUERY_FILTER_SCHEMAS.get(columnType);

    if (filter) {
      return filter;
    }

    const operators: Array<string> =
      this.getValidOperatorsForColumnType(columnType);
    const value: ZodTypes.ZodTypeAny = this.getQueryValueSchema(columnType);

    /*
     * A JSON column is filtered by key. IsNull and NotNull on the column
     * itself ask whether it holds anything; any other operator there would
     * be read as a key of its own.
     */
    filter =
      columnType === TableColumnType.JSON
        ? z.union([
            this.getOperatorSchema("IsNull", value),
            this.getOperatorSchema("NotNull", value),
            z
              .object({})
              .catchall(this.getValueOrOperatorSchema(columnType, operators)),
          ])
        : this.getValueOrOperatorSchema(columnType, operators);

    filter = filter.openapi(`${this.getColumnTypeKey(columnType)}Filter`, {
      description: this.getQueryFilterDescription(columnType, operators),
      example: this.getQueryFilterExample(columnType),
    });

    QUERY_FILTER_SCHEMAS.set(columnType, filter);

    return filter;
  }

  /*
   * A value, which matches exactly, or one of the operators. A relation
   * list's value is a list of ids, which matches the records related to any
   * of them.
   */
  private static getValueOrOperatorSchema(
    columnType: TableColumnType,
    operators: Array<string>,
  ): ZodTypes.ZodTypeAny {
    const value: ZodTypes.ZodTypeAny = this.getQueryValueSchema(columnType);
    const branches: Array<ZodTypes.ZodTypeAny> = [];

    for (const operator of operators) {
      if (
        operator === "EqualTo" &&
        columnType === TableColumnType.EntityArray
      ) {
        branches.push(z.array(value));
        continue;
      }

      if (operator === "EqualTo") {
        branches.push(value);
      }

      branches.push(this.getOperatorSchema(operator, value));
    }

    return branches.length === 1
      ? branches[0]!
      : z.union(
          branches as [
            ZodTypes.ZodTypeAny,
            ZodTypes.ZodTypeAny,
            ...ZodTypes.ZodTypeAny[],
          ],
        );
  }

  // An operator as JSONFunctions.deserialize reads it on the API.
  private static getOperatorSchema(
    operator: string,
    value: ZodTypes.ZodTypeAny,
  ): ZodTypes.ZodTypeAny {
    switch (operator) {
      case "IsNull":
      case "NotNull":
        return z.object({ _type: z.literal(operator) });

      case "InBetween":
        return z.object({
          _type: z.literal(operator),
          startValue: value,
          endValue: value,
        });

      case "Includes":
        return z.object({ _type: z.literal(operator), value: z.array(value) });

      case "Search":
        return z.object({ _type: z.literal(operator), value: z.string() });

      default:
        return z.object({ _type: z.literal(operator), value: value });
    }
  }

  /*
   * What a query compares a column of this type with, as JSON carries it: on
   * a relation list, one of its ids; on a JSON column, a key's value. Always
   * the plain value, never the {_type, value} a response writes for an
   * email, a name or a color: inside an operator the API binds that as
   * "[object Object]".
   */
  private static getQueryValueSchema(
    columnType: TableColumnType,
  ): ZodTypes.ZodTypeAny {
    switch (columnType) {
      case TableColumnType.ObjectID:
      case TableColumnType.Entity:
      case TableColumnType.EntityArray:
        return z.string().openapi({ format: "uuid" });

      case TableColumnType.Email:
        return z.string().openapi({ format: "email" });

      case TableColumnType.Date:
        return z.string().openapi({ format: "date-time" });

      case TableColumnType.Number:
      case TableColumnType.PositiveNumber:
      case TableColumnType.SmallNumber:
      case TableColumnType.SmallPositiveNumber:
      case TableColumnType.BigNumber:
      case TableColumnType.BigPositiveNumber:
      case TableColumnType.Port:
        return z.number();

      case TableColumnType.Boolean:
        return z.boolean();

      case TableColumnType.JSON:
        return z.union([z.string(), z.number(), z.boolean()]);

      default:
        return z.string();
    }
  }

  private static getQueryFilterDescription(
    columnType: TableColumnType,
    operators: Array<string>,
  ): string {
    if (columnType === TableColumnType.JSON) {
      return `A filter on a ${columnType} field, by key: {"<field>": {"<key>": <value or operator>}}. A key takes a value, which it matches exactly, or one of these operators: ${operators.join(", ")}. IsNull and NotNull on the field itself ask whether it holds anything.`;
    }

    if (!operators.includes("EqualTo")) {
      return `A filter on a ${columnType} field: only whether it holds anything can be asked, with ${operators.join(" or ")}.`;
    }

    let description: string = `A filter on a ${columnType} field: a value, which it matches exactly, or one of these operators: ${operators.join(", ")}.`;

    if (columnType === TableColumnType.EntityArray) {
      description +=
        " A list of ids, or Includes, matches the records related to any of them; IsNull those related to none.";
    } else if (columnType === TableColumnType.Date) {
      description += ` Times are ISO-8601, such as ${EXAMPLE_TIME}.`;
    }

    return description;
  }

  private static getQueryFilterExample(columnType: TableColumnType): unknown {
    const operators: Array<string> =
      this.getValidOperatorsForColumnType(columnType);

    if (columnType === TableColumnType.JSON) {
      return { key: "value" };
    }

    if (columnType === TableColumnType.EntityArray) {
      return [EXAMPLE_ID];
    }

    if (operators.includes("Search")) {
      return { _type: "Search", value: "example" };
    }

    if (operators.includes("GreaterThan")) {
      return {
        _type: "GreaterThan",
        value: columnType === TableColumnType.Date ? EXAMPLE_TIME : 10,
      };
    }

    switch (columnType) {
      case TableColumnType.ObjectID:
        return EXAMPLE_ID;
      case TableColumnType.Boolean:
        return true;
      case TableColumnType.Email:
        return "user@example.com";
      default:
        return { _type: "NotNull" };
    }
  }

  // A column type as an identifier: its key in TableColumnType.
  private static getColumnTypeKey(columnType: TableColumnType): string {
    return (
      Object.keys(TableColumnType).find((key: string): boolean => {
        return (
          TableColumnType[key as keyof typeof TableColumnType] === columnType
        );
      }) || "Unknown"
    );
  }

  /*
   * The columns of a model a query, sort or select may name, as the API
   * checks them (QueryPermission, SelectPermission): those somebody may
   * read, and the ids and times it lets through all the same. Not a
   * relation, which is filtered and selected through its own fields, nor a
   * column the documentation hides.
   */
  private static getReadableColumns(
    model: DatabaseBaseModel,
  ): Array<ReadableColumn> {
    const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
    const accessControl: Dictionary<ColumnAccessControl> =
      model.getColumnAccessControlForAllColumns();
    const readable: Array<ReadableColumn> = [];

    for (const key in columns) {
      const column: TableColumnMetadata | undefined = columns[key];

      if (
        !column ||
        column.type === TableColumnType.Entity ||
        column.hideColumnInDocumentation
      ) {
        continue;
      }

      if (
        ALWAYS_READABLE_COLUMNS.includes(key) ||
        (accessControl[key]?.read || []).length > 0
      ) {
        readable.push({ key, column });
      }
    }

    return readable;
  }

  /*
   * What a list of the model may be sorted by, as the API reads a sort
   * (SortValidator, #8141). Published as <Table>SortSchema:
   *
   *   - a column somebody may read, of a type that orders
   *     (getSortableTypes), takes SortFieldOrder: "ASC" or "DESC", or
   *     { "direction": "DESC", "nulls": "LAST" };
   *   - a relation of one record somebody may read takes its related
   *     model's <Table>RelationSortSchema, the fields of the related record
   *     a relation read may name: { "incidentSeverity": { "order": "ASC" } };
   *   - a relation of many records is left out: each record holds a list of
   *     them, which has no one value to put a list in order by, and the API
   *     refuses it.
   *
   * Nothing else (additionalProperties: false). Every sort this allows,
   * the API takes: Tests/Utils/Schema/ModelSchemaSort holds the two
   * together for every model.
   */
  public static getSortModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
    disableOpenApiSchema?: boolean;
  }): ModelSchemaType {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "model";

    return this.generateSortSchema({
      model,
      tableName: tableName,
      getSortableTypes: () => {
        return this.getSortableTypes();
      },
      getColumnsForSorting: (model: DatabaseBaseModel) => {
        return this.getSortColumns(model);
      },
      fieldOrderSchema: SORT_FIELD_ORDER_SCHEMA,
      description: `Sort schema for ${tableName}: a field and its order, or a relation of one record and a field of the related record.`,
      disableOpenApiSchema: data.disableOpenApiSchema || false,
    });
  }

  /*
   * The columns of `model` a sort may name, and its relations of one record
   * with the schema of the related record's fields, in the order the model
   * declares them.
   */
  private static getSortColumns(model: DatabaseBaseModel): Array<SortColumn> {
    const readable: Set<string> = new Set(
      this.getReadableColumns(model).map(({ key }: ReadableColumn): string => {
        return key;
      }),
    );
    const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
    const accessControl: Dictionary<ColumnAccessControl> =
      model.getColumnAccessControlForAllColumns();
    const sortColumns: Array<SortColumn> = [];

    for (const key in columns) {
      const column: TableColumnMetadata | undefined = columns[key];

      if (!column) {
        continue;
      }

      if (readable.has(key)) {
        sortColumns.push({ key, type: column.type });
        continue;
      }

      // A relation of one record, read as the columns are: by somebody.
      if (
        column.type !== TableColumnType.Entity ||
        !column.modelType ||
        column.hideColumnInDocumentation ||
        (accessControl[key]?.read || []).length === 0
      ) {
        continue;
      }

      const relatedModelType: new () => DatabaseBaseModel =
        column.modelType as new () => DatabaseBaseModel;

      // A related record with no field to sort by sorts nothing.
      if (this.getRelationSortFields(relatedModelType).length === 0) {
        continue;
      }

      sortColumns.push({
        key,
        type: column.type,
        schema: this.getRelationSortSchema(relatedModelType),
      });
    }

    return sortColumns;
  }

  /*
   * The fields of a model's records a sort through a relation may name
   * (#8840): those a relation read may name (isReadOnRelationQuery: the
   * columns marked canReadOnRelationQuery, which any reader of the relation
   * may read, and the ids and times), of a type that orders. Not a secret,
   * whose stored value orders nothing a person reads, nor a column kept to
   * its owner (OwnerOnlyColumn), which a relation read refuses most callers,
   * nor one held to its own read through a relation (RelationReaders
   * .ColumnReaders: an on-call policy's incident role, #11234), which only
   * its own readers may sort by, not every reader of the relation, nor a
   * person's account dates (AccountDateColumns), which SortValidator
   * refuses as an order through a relation to all but OneUptime and a
   * master admin (#9823). The fields SortValidator's refusals offer through
   * a relation are of these.
   */
  public static getRelationSortFields(
    modelType: new () => DatabaseBaseModel,
  ): Array<string> {
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "model";

    let fields: Array<string> | undefined = RELATION_SORT_FIELDS.get(tableName);

    if (fields) {
      return fields;
    }

    const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
    const sortableTypes: Array<TableColumnType> = this.getSortableTypes();

    fields = Object.keys(columns).filter((key: string): boolean => {
      const column: TableColumnMetadata = columns[key]!;

      return (
        this.isReadOnRelationQuery(model, key, column) &&
        sortableTypes.includes(column.type) &&
        !this.isSecretColumn(column) &&
        !column.hashed &&
        !column.encrypted &&
        !isOwnerOnlyColumn(model, key) &&
        !RelationReadersUtil.isHeldToItsOwnRead(column) &&
        !isAccountDateColumn(model.tableName, key)
      );
    });

    RELATION_SORT_FIELDS.set(tableName, fields);

    return fields;
  }

  /*
   * What a sort may name of the record a relation of one record points at:
   * its fields a relation sort may name (getRelationSortFields), each with
   * its order. Built once for each model and published as
   * <Table>RelationSortSchema, which every relation to its records refers
   * to, as a relation select is (getRelationSelectSchema): spelled out on
   * each relation of each model, the spec would grow by all of them.
   */
  public static getRelationSortSchema(
    modelType: new () => DatabaseBaseModel,
  ): ModelSchemaType {
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "model";

    let schema: ModelSchemaType | undefined =
      RELATION_SORT_SCHEMAS.get(tableName);

    if (schema) {
      return schema;
    }

    const fields: Array<string> = this.getRelationSortFields(modelType);
    const shape: ShapeRecord = {};

    for (const field of fields) {
      shape[field] = SORT_FIELD_ORDER_SCHEMA.optional();
    }

    const example: SchemaExample = this.getRelationSortExample(model, fields);

    schema = z.object(shape).openapi(`${tableName}RelationSortSchema`, {
      description: `What a sort may name of the ${tableName} a relation of one record points at: a field of it and its order, as in ${JSON.stringify(example)}.`,
      example: example,
      additionalProperties: false,
    }) as ModelSchemaType;

    RELATION_SORT_SCHEMAS.set(tableName, schema);

    return schema;
  }

  /*
   * A related record's field to show sorting by: its place in its list, for
   * a record people put in order (a severity, a state); else what it is
   * called by; else when it was created.
   */
  private static getRelationSortExample(
    model: DatabaseBaseModel,
    fields: Array<string>,
  ): SchemaExample {
    const listOrder: ListOrderSettings | null = model.getListOrder();

    if (listOrder && fields.includes(listOrder.column)) {
      return { [listOrder.column]: listOrder.sortOrder };
    }

    const field: string | undefined =
      [model.getDisplayNameColumn(), ...NAME_FIELDS, "createdAt"].find(
        (name: string | null): name is string => {
          return Boolean(name && fields.includes(name));
        },
      ) || fields[0];

    return field ? { [field]: SortOrder.Ascending } : {};
  }

  public static getSelectModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
  }): ModelSchemaType {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();

    return this.generateSelectSchema({
      model,
      tableName: model.tableName || "model",
      getColumns: (model: DatabaseBaseModel) => {
        return this.getReadableColumns(model).map(
          ({ key, column }: ReadableColumn) => {
            return { key, type: column.type };
          },
        );
      },
      getSelectSchemaExample: () => {
        return this.getSelectSchemaExample(modelType);
      },
      allowNested: true,
      getNestedSchema: (key: string, model: DatabaseBaseModel) => {
        const column: TableColumnMetadata | undefined =
          getTableColumns(model)[key];

        if (
          column &&
          column.modelType &&
          column.type === TableColumnType.EntityArray
        ) {
          return this.getRelationSelectSchema(
            column.modelType as new () => DatabaseBaseModel,
          );
        }

        return null;
      },
    });
  }

  /*
   * What a select may name of the records a relation list holds, as the API
   * checks it (QueryPermission.checkRelationQueryPermission): their ids and
   * times, and the columns marked canReadOnRelationQuery. Built once for each
   * model and published as <Table>RelationSelectSchema, which every relation
   * list of its records refers to.
   */
  public static getRelationSelectSchema(
    modelType: new () => DatabaseBaseModel,
  ): ModelSchemaType {
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "model";

    let schema: ModelSchemaType | undefined =
      RELATION_SELECT_SCHEMAS.get(tableName);

    if (schema) {
      return schema;
    }

    const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
    const shape: ShapeRecord = {};

    for (const key in columns) {
      const column: TableColumnMetadata | undefined = columns[key];

      if (column && this.isReadOnRelationQuery(model, key, column)) {
        shape[key] = z.boolean().optional();
      }
    }

    schema = z.object(shape).openapi(`${tableName}RelationSelectSchema`, {
      description: `What a select may name of the ${tableName} records a relation holds: set a field to true to include it.`,
      example: shape["_id"] ? { _id: true } : {},
      additionalProperties: false,
    }) as ModelSchemaType;

    RELATION_SELECT_SCHEMAS.set(tableName, schema);

    return schema;
  }

  /*
   * Whether a read through a relation may name `key` of `model`'s records,
   * as the API checks it (QueryPermission.checkRelationQueryPermission): a
   * column marked canReadOnRelationQuery, or an id or a time. Not a
   * relation of its own - a read goes one relation deep - nor a column the
   * documentation hides.
   */
  private static isReadOnRelationQuery(
    model: DatabaseBaseModel,
    key: string,
    column: TableColumnMetadata,
  ): boolean {
    if (
      column.type === TableColumnType.Entity ||
      column.type === TableColumnType.EntityArray ||
      column.hideColumnInDocumentation
    ) {
      return false;
    }

    /*
     * An id or a time is read with the model's own read permissions, which
     * a model read through other records only (a File) does not have.
     */
    const readers: Array<Permission> =
      model.getColumnAccessControlFor(key)?.read ||
      model.getReadPermissions() ||
      [];

    return (
      Boolean(column.canReadOnRelationQuery) ||
      (ALWAYS_READABLE_COLUMNS.includes(key) && readers.length > 0)
    );
  }

  /*
   * What a database model's records are grouped by: the groupBy of a
   * grouped count (POST <path>/count-by-group, #12670), from one to
   * COUNT_BY_GROUP_MAX_COLUMNS of the fields it may group by, each once
   * (DeveloperDocs/CountByGroupFacts). A list takes no groupBy -
   * DatabaseService.findBy refuses one - so this is the only request that
   * refers to it. Null for a model the spec documents no grouped count of:
   * its service refuses one, no API key may read it, or it has no field to
   * group by.
   */
  public static getGroupByModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
  }): ZodTypes.ZodType | null {
    const columns: Array<string> = getCountByGroupColumns(new data.modelType());

    if (columns.length === 0) {
      return null;
    }

    return z
      .array(z.enum(columns as [string, ...Array<string>]))
      .min(1)
      .max(COUNT_BY_GROUP_MAX_COLUMNS)
      .openapi({ uniqueItems: true });
  }

  // A query on a record's age and on words in it, where the model has them.
  private static getQuerySchemaExample(
    columns: Array<ReadableColumn>,
  ): SchemaExample {
    const example: SchemaExample = {};

    const createdAt: ReadableColumn | undefined = columns.find(
      ({ key }: ReadableColumn): boolean => {
        return key === "createdAt";
      },
    );

    const searchable: ReadableColumn | undefined = columns.find(
      ({ column }: ReadableColumn): boolean => {
        return this.getValidOperatorsForColumnType(column.type).includes(
          "Search",
        );
      },
    );

    for (const field of [createdAt, searchable]) {
      if (field) {
        example[field.key] = this.getQueryFilterExample(field.column.type);
      }
    }

    if (Object.keys(example).length === 0 && columns[0]) {
      example[columns[0].key] = this.getQueryFilterExample(
        columns[0].column.type,
      );
    }

    return example;
  }

  private static getSelectSchemaExample(
    modelType: new () => DatabaseBaseModel,
  ): SchemaExample {
    if (!modelType) {
      throw new BadDataException(
        "Model type is required to generate select schema example.",
      );
    }

    const model: DatabaseBaseModel = new modelType();
    const columns: Array<ReadableColumn> = this.getReadableColumns(model);
    const example: SchemaExample = {};

    // Add common fields that most models have
    const commonFields: Array<string> = ["_id", "createdAt", "updatedAt"];
    for (const { key } of columns) {
      if (commonFields.includes(key)) {
        example[key] = true;
      }
    }

    // Add first few non-common fields as examples
    let fieldCount: number = 0;
    const maxFields: number = 5;
    for (const { key, column } of columns) {
      if (fieldCount >= maxFields) {
        break;
      }

      if (commonFields.includes(key)) {
        continue;
      }

      // Prioritize fields that are likely to be commonly selected
      if (
        column.type === TableColumnType.ShortText ||
        column.type === TableColumnType.Name ||
        column.type === TableColumnType.Email ||
        column.type === TableColumnType.Description
      ) {
        example[key] = true;
        fieldCount++;
      }
    }

    return example;
  }

  // Shared method to build model schemas with different field exclusions
  private static buildModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
    excludedFields?: string[];
    includedFields?: string[];
    schemaType: "create" | "read" | "update" | "delete";
    description: string;
    example: SchemaExample;
    makeOptional?: boolean;
    disableOpenApiSchema?: boolean;
    // A create's answer: the columns it answers once too (getCreatedModelSchema).
    includeShownOnce?: boolean;
  }): ModelSchemaType {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();
    const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
    const shape: ShapeRecord = {};

    // Get column access control for permission filtering
    const columnAccessControl: Dictionary<ColumnAccessControl> =
      model.getColumnAccessControlForAllColumns();

    const relations: Dictionary<ModelRelationReference> =
      this.getRelationReferences(columns);

    for (const key in columns) {
      const column: TableColumnMetadata | undefined = columns[key];
      if (!column) {
        continue;
      }

      if (column.hideColumnInDocumentation) {
        continue;
      }

      // Skip Entity columns but keep EntityArray columns
      if (column.type === TableColumnType.Entity) {
        continue;
      }

      // Skip excluded fields
      if (data.excludedFields && data.excludedFields.includes(key)) {
        continue;
      }

      // Only include specified fields if includedFields is provided
      if (data.includedFields && !data.includedFields.includes(key)) {
        continue;
      }

      /*
       * Skip computed fields for create and update operations, and the
       * fields only OneUptime keeps (ServerOwned.Always).
       */
      if (
        ModelSchema.isWrittenOnlyByOneUptime(column) &&
        (data.schemaType === "create" || data.schemaType === "update")
      ) {
        continue;
      }

      /*
       * A column a create answers once is in that answer, though nobody may
       * read it (getCreatedModelSchema).
       */
      const isShownOnceHere: boolean = Boolean(
        column.shownOnce && data.includeShownOnce && data.schemaType === "read",
      );

      // Filter out columns with no permissions (root-only access)
      const accessControl: ColumnAccessControl | undefined =
        columnAccessControl[key];
      if (accessControl && !isShownOnceHere) {
        let hasPermissions: boolean = false;

        // Check if column has any permissions defined for the current operation
        if (
          data.schemaType === "create" &&
          accessControl.create &&
          accessControl.create.length > 0
        ) {
          hasPermissions = true;
        } else if (
          data.schemaType === "read" &&
          accessControl.read &&
          accessControl.read.length > 0
        ) {
          hasPermissions = true;
        } else if (
          data.schemaType === "update" &&
          accessControl.update &&
          accessControl.update.length > 0
        ) {
          hasPermissions = true;
        } else if (data.schemaType === "delete") {
          // For delete operations, we don't filter by column permissions
          hasPermissions = true;
        }

        // If no permissions are defined for this operation, exclude the column
        if (!hasPermissions) {
          continue;
        }
      }

      // Described once, for every resource (getRecordActorSchema).
      if (
        data.schemaType === "read" &&
        !data.disableOpenApiSchema &&
        !isShownOnceHere
      ) {
        const recordActorSchema: ZodTypes.ZodTypeAny | null =
          this.getRecordActorSchema({
            key: key,
            column: column,
            relation: relations[key],
          });

        if (recordActorSchema) {
          shape[key] = recordActorSchema.optional();
          continue;
        }
      }

      // Described once, for every resource (getBaseColumnSchema).
      if (
        (data.schemaType === "read" || data.schemaType === "delete") &&
        !data.disableOpenApiSchema &&
        !isShownOnceHere
      ) {
        const baseColumnSchema: ZodTypes.ZodTypeAny | null =
          this.getBaseColumnSchema({ key: key, column: column });

        if (baseColumnSchema) {
          shape[key] = baseColumnSchema.optional();
          continue;
        }
      }

      let zodType: ZodTypes.ZodTypeAny = isShownOnceHere
        ? this.getShownOnceZodType(column)
        : this.getZodTypeForColumn(
            column,
            data.schemaType,
            data.disableOpenApiSchema || false,
          );

      /*
       * Check if the column is required and make it optional if not
       * Also make columns with default values optional in create schemas
       */
      if (column.isDefaultValueColumn) {
        // should be optional
        zodType = zodType.optional();
      } else if (column.type === TableColumnType.Slug) {
        /*
         * Slugs are generated by the server from the slugify column. Some
         * models mark the column required at the database level, but API
         * clients never supply it.
         */
        zodType = zodType.optional();
      } else if (
        column.title?.toLowerCase() === "project id" &&
        column.type === TableColumnType.ObjectID
      ) {
        // this is optional in the API as well as it's derived from API key
        zodType = zodType.optional();
      } else if (column.required) {
        // leave as is
      } else {
        zodType = zodType.optional();
      }

      // Make fields optional if specified (for global override)
      if (data.makeOptional) {
        zodType = zodType.optional();
      }

      // The column's words, then who may write and read it (describeColumn).
      zodType = this.annotateColumn({
        zodType: zodType,
        description: this.describeColumn(model, key, column),
        relation: relations[key],
        changesOnlyWith: column.changesOnlyWith,
        serverOwned: column.serverOwned,
        volatile: column.volatile,
        disableOpenApiSchema: data.disableOpenApiSchema || false,
      });

      shape[key] = zodType;
    }

    const schema: ModelSchemaType = z.object(shape).openapi({
      description: `${data.description} schema for ${model.tableName || "model"} model. ${data.description}`,
      additionalProperties: false,
      example: data.example,
    });

    return schema;
  }

  // Helper method to get Zod type for a column
  /*
   * A column a create answers once, as that answer holds it: the value the
   * create made - a key, not the hash stored - read only, a secret, and
   * marked x-oneuptime-shown-once, so a client keeps it from this answer
   * instead of reading it back. A uuid when its example is one: an API key
   * is.
   */
  private static getShownOnceZodType(
    column: TableColumnMetadata,
  ): ZodTypes.ZodTypeAny {
    const example: unknown = column.example;
    const isUuid: boolean =
      typeof example === "string" && ObjectID.isValidUUID(example);

    return ModelSchema.annotateSecret(
      z.string().openapi({
        type: "string",
        ...(isUuid ? { format: "uuid" } : {}),
        ...(example !== undefined ? { example: example } : {}),
        readOnly: true,
      } as any),
      column,
    ).openapi({ "x-oneuptime-shown-once": true } as any);
  }

  private static getZodTypeForColumn(
    column: TableColumnMetadata,
    schemaType: "create" | "read" | "update" | "delete",
    disableOpenApiSchema: boolean = false,
  ): ZodTypes.ZodTypeAny {
    let zodType: ZodTypes.ZodTypeAny;

    // Helper function to add default value to openapi schema if it exists
    const addDefaultToOpenApi: (openApiConfig: any) => any = (
      openApiConfig: any,
    ): any => {
      if (column.defaultValue !== undefined && column.defaultValue !== null) {
        return { ...openApiConfig, default: column.defaultValue };
      }
      return openApiConfig;
    };

    // Helper function to conditionally apply OpenAPI schema
    const applyOpenApi: (
      baseType: ZodTypes.ZodTypeAny,
      openApiConfig: any,
    ) => ZodTypes.ZodTypeAny = (
      baseType: ZodTypes.ZodTypeAny,
      openApiConfig: any,
    ): ZodTypes.ZodTypeAny => {
      if (disableOpenApiSchema) {
        return baseType;
      }
      return baseType.openapi(addDefaultToOpenApi(openApiConfig));
    };

    if (column.type === TableColumnType.ObjectID) {
      zodType = getObjectIDSchema();
    } else if (column.type === TableColumnType.Port) {
      zodType = getPortSchema();
    } else if (column.type === TableColumnType.MonitorSteps) {
      zodType = getMonitorStepsSchema();
    } else if (column.type === TableColumnType.IP) {
      zodType = getIPSchema();
    } else if (column.type === TableColumnType.Color) {
      zodType = getColorSchema();
    } else if (column.type === TableColumnType.Date) {
      zodType = getDateSchema();
    } else if (column.type === TableColumnType.VeryLongText) {
      zodType = applyOpenApi(
        z.string(),
        ModelSchema.getTextOpenApi(column, VERY_LONG_TEXT_EXAMPLE),
      );
    } else if (
      column.type === TableColumnType.Number ||
      column.type === TableColumnType.PositiveNumber
    ) {
      zodType = applyOpenApi(z.number(), { type: "number", example: 42 });
    } else if (column.type === TableColumnType.Email) {
      zodType = getEmailSchema();
    } else if (column.type === TableColumnType.HashedString) {
      /*
       * format: password marks the field as a secret for spec consumers
       * (the Terraform provider generator emits Sensitive: true for it).
       */
      zodType = applyOpenApi(z.string(), {
        type: "string",
        format: "password",
        example: "hashed_string_value",
      });
    } else if (column.type === TableColumnType.Slug) {
      zodType = applyOpenApi(z.string(), {
        type: "string",
        example: "example-slug-value",
      });
    } else if (column.type === TableColumnType.ShortText) {
      zodType = applyOpenApi(
        z.string(),
        ModelSchema.getTextOpenApi(column, SHORT_TEXT_EXAMPLE),
      );
    } else if (column.type === TableColumnType.LongText) {
      zodType = applyOpenApi(
        z.string(),
        ModelSchema.getTextOpenApi(column, LONG_TEXT_EXAMPLE),
      );
    } else if (column.type === TableColumnType.Phone) {
      zodType = getPhoneSchema();
    } else if (column.type === TableColumnType.Version) {
      zodType = getVersionSchema();
    } else if (column.type === TableColumnType.Password) {
      zodType = applyOpenApi(z.string(), {
        type: "string",
        format: "password",
        example: "••••••••",
      });
    } else if (column.type === TableColumnType.Name) {
      zodType = getNameSchema();
    } else if (column.type === TableColumnType.Description) {
      zodType = applyOpenApi(z.string(), {
        type: "string",
        example: "This is a description of the item",
      });
    } else if (column.type === TableColumnType.File) {
      zodType = applyOpenApi(z.any(), {
        type: "string",
        format: "binary",
      });
    } else if (column.type === TableColumnType.Buffer) {
      zodType = applyOpenApi(z.any(), {
        type: "string",
        format: "binary",
      });
    } else if (column.type === TableColumnType.ShortURL) {
      zodType = applyOpenApi(z.string().url(), {
        type: "string",
        example: "https://short.url/abc123",
      });
    } else if (column.type === TableColumnType.Markdown) {
      zodType = applyOpenApi(z.string(), {
        type: "string",
        example: "# Heading\n\nThis is **markdown** content",
      });
    } else if (column.type === TableColumnType.Domain) {
      zodType = getDomainSchema();
    } else if (column.type === TableColumnType.LongURL) {
      zodType = applyOpenApi(z.string().url(), {
        type: "string",
        example: "https://www.example.com/path/to/resource?param=value",
      });
    } else if (column.type === TableColumnType.OTP) {
      zodType = applyOpenApi(z.string(), {
        type: "string",
        example: "123456",
      });
    } else if (column.type === TableColumnType.HTML) {
      zodType = applyOpenApi(z.string(), {
        type: "string",
        example: "<div><h1>Title</h1><p>Content</p></div>",
      });
    } else if (column.type === TableColumnType.JavaScript) {
      zodType = applyOpenApi(z.string(), {
        type: "string",
        example: "function example() { return true; }",
      });
    } else if (column.type === TableColumnType.CSS) {
      zodType = applyOpenApi(z.string(), {
        type: "string",
        example: "body { color: #333; margin: 0; }",
      });
    } else if (column.type === TableColumnType.Array) {
      zodType = z.array(z.any()).openapi(
        addDefaultToOpenApi({
          type: "array",
          items: {
            type: "string",
          },
          example: ["item1", "item2", "item3"],
        }),
      );
    } else if (column.type === TableColumnType.SmallPositiveNumber) {
      zodType = z
        .number()
        .int()
        .nonnegative()
        .openapi(
          addDefaultToOpenApi({
            type: "integer",
            example: 5,
          }),
        );
    } else if (column.type === TableColumnType.BigPositiveNumber) {
      zodType = z
        .number()
        .nonnegative()
        .openapi(
          addDefaultToOpenApi({
            type: "number",
            example: 1000000,
          }),
        );
    } else if (column.type === TableColumnType.SmallNumber) {
      zodType = z
        .number()
        .int()
        .openapi(
          addDefaultToOpenApi({
            type: "integer",
            example: 10,
          }),
        );
    } else if (column.type === TableColumnType.BigNumber) {
      zodType = z.number().openapi(
        addDefaultToOpenApi({
          type: "number",
          example: 1000000,
        }),
      );
    } else if (column.type === TableColumnType.Permission) {
      zodType = applyOpenApi(
        z.string(),
        ModelSchema.getPermissionOpenApi(column),
      );
    } else if (column.type === TableColumnType.CustomFieldType) {
      // What a custom field holds: "Text", "Number", "Dropdown"...
      zodType = applyOpenApi(z.string(), {
        type: "string",
        enum: Object.values(CustomFieldType),
        example: CustomFieldType.Text,
      });
    } else if (column.type === TableColumnType.MonitorType) {
      // A value the API takes ("HTTP" is none).
      zodType = applyOpenApi(z.string(), {
        type: "string",
        enum: Object.values(MonitorType),
        example: MonitorType.Manual,
      });
    } else if (column.type === TableColumnType.WorkflowStatus) {
      zodType = applyOpenApi(z.string(), {
        type: "string",
        enum: Object.values(WorkflowStatus),
        example: "In Progress",
      });
    } else if (column.type === TableColumnType.Boolean) {
      zodType = applyOpenApi(z.boolean(), { type: "boolean", example: true });
    } else if (column.type === TableColumnType.JSON) {
      zodType = applyOpenApi(z.any(), {
        type: "object",
        example: { key: "value", nested: { data: 123 } },
      });
    } else if (column.type === TableColumnType.EntityArray) {
      const entityArrayType: (new () => DatabaseBaseModel) | undefined =
        column.modelType;
      if (!entityArrayType) {
        return applyOpenApi(z.any(), {
          type: "array",
          items: { type: "object" },
          example: [],
        });
      }

      // Use the appropriate schema method based on the operation type
      let schemaMethod: SchemaMethodFunction;
      switch (schemaType) {
        case "create":
          schemaMethod = ModelSchema.getCreateModelSchema;
          break;
        case "read":
          schemaMethod = ModelSchema.getReadModelSchema;
          break;
        case "update":
          schemaMethod = ModelSchema.getUpdateModelSchema;
          break;
        case "delete":
          schemaMethod = ModelSchema.getDeleteModelSchema;
          break;
      }

      const arrayType: ZodTypes.ZodArray<
        ZodTypes.ZodLazy<ZodTypes.ZodTypeAny>
      > = z.array(
        z.lazy(() => {
          return schemaMethod({
            modelType: entityArrayType as new () => DatabaseBaseModel,
          });
        }),
      );

      zodType = disableOpenApiSchema
        ? arrayType
        : arrayType.openapi(
            addDefaultToOpenApi({
              type: "array",
              items: {
                type: "object",
                properties: {
                  id: { type: "string" },
                },
              },
              example: [{ id: "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx" }],
            }),
          );
    } else if (column.type === TableColumnType.Entity) {
      const entityType: (new () => DatabaseBaseModel) | undefined =
        column.modelType;

      if (!entityType) {
        return applyOpenApi(z.any(), {
          type: "object",
          description: "Entity reference",
          example: { _id: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa" },
        });
      }

      // Use the appropriate schema method based on the operation type
      let schema: ModelSchemaType;
      switch (schemaType) {
        case "create":
          schema = ModelSchema.getCreateModelSchema({ modelType: entityType });
          break;
        case "read":
          schema = ModelSchema.getReadModelSchema({ modelType: entityType });
          break;
        case "update":
          schema = ModelSchema.getUpdateModelSchema({ modelType: entityType });
          break;
        case "delete":
          schema = ModelSchema.getDeleteModelSchema({ modelType: entityType });
          break;
      }

      const lazyType: ZodTypes.ZodLazy<ZodTypes.ZodTypeAny> = z.lazy(() => {
        return schema;
      });

      zodType = disableOpenApiSchema
        ? lazyType
        : lazyType.openapi(
            addDefaultToOpenApi({
              type: "object",
              example: { id: "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx" },
            }),
          );
    } else {
      zodType = applyOpenApi(z.any(), { type: "null", example: null });
    }

    // Apply default value if it exists in the column metadata
    if (column.defaultValue !== undefined && column.defaultValue !== null) {
      zodType = zodType.default(column.defaultValue);
    }

    // Mark computed fields as readOnly in OpenAPI spec
    if (ModelSchema.isWrittenOnlyByOneUptime(column) && !disableOpenApiSchema) {
      zodType = zodType.openapi({ readOnly: true });
    }

    /*
     * A secret - an encrypted or hashed column, or one its model marks
     * secret: a password, a token, a key - so the spec says so
     * (annotateSecret): the Terraform provider marks the attribute
     * Sensitive, and plans and outputs never print it.
     */
    if (!disableOpenApiSchema) {
      zodType = ModelSchema.annotateSecret(zodType, column);
    }

    return zodType;
  }

  /*
   * Whether a column's value is a secret: a hashed or password column, an
   * encrypted text column, or one its model marks `secret` - a key, a
   * token or a webhook address stored as it is (TableColumnMetadata.secret).
   */
  public static isSecretColumn(column: TableColumnMetadata): boolean {
    return (
      Boolean(column.secret) ||
      column.type === TableColumnType.HashedString ||
      column.type === TableColumnType.Password ||
      Boolean(
        column.encrypted && ENCRYPTED_SECRET_COLUMN_TYPES.includes(column.type),
      )
    );
  }

  /*
   * A secret, as the spec says it: x-oneuptime-secret on every one, which
   * the clients published from the spec read (the Terraform provider marks
   * the attribute Sensitive), and format: password on an encrypted text
   * column, as OpenAPI writes a secret string. A secret of another type
   * keeps its own format - an API key is still a uuid.
   */
  private static annotateSecret(
    zodType: ZodTypes.ZodTypeAny,
    column: TableColumnMetadata,
  ): ZodTypes.ZodTypeAny {
    if (!ModelSchema.isSecretColumn(column)) {
      return zodType;
    }

    let annotated: ZodTypes.ZodTypeAny = zodType.openapi({
      "x-oneuptime-secret": true,
    } as any);

    if (
      column.encrypted &&
      ENCRYPTED_SECRET_COLUMN_TYPES.includes(column.type)
    ) {
      annotated = annotated.openapi({ format: "password" });
    }

    return annotated;
  }

  public static getCreateModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
    disableOpenApiSchema?: boolean;
  }): ModelSchemaType {
    // Auto-generated fields to exclude from create schema
    const excludedFields: Array<string> = [
      "_id",
      "createdAt",
      "updatedAt",
      "deletedAt",
      "version",
    ];

    return this.buildModelSchema({
      modelType: data.modelType,
      excludedFields,
      schemaType: "create",
      description: "Create",
      example: this.generateDynamicExample({
        modelType: data.modelType,
        schemaType: "create",
        excludedFields,
      }),
      disableOpenApiSchema: data.disableOpenApiSchema || false,
    });
  }

  public static getReadModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
  }): ModelSchemaType {
    // For read operations, include all fields
    return this.buildModelSchema({
      modelType: data.modelType,
      schemaType: "read",
      description: "Read",
      example: this.generateDynamicExample({
        modelType: data.modelType,
        schemaType: "read",
      }),
    });
  }

  /*
   * The columns of a model OneUptime answers once, in the answer to the
   * create that makes a record, and never reads back (TableColumnMetadata
   * shownOnce): a project's API key (#8902).
   */
  public static getShownOnceColumns(
    modelType: new () => DatabaseBaseModel,
  ): Array<string> {
    const columns: Dictionary<TableColumnMetadata> = getTableColumns(
      new modelType(),
    );

    return Object.keys(columns).filter((key: string): boolean => {
      return Boolean(columns[key]?.shownOnce);
    });
  }

  /*
   * What a create answers (<Table>CreatedSchema), for a model with a column
   * it answers once: the read schema, and that column - its value as the
   * create made it, marked x-oneuptime-shown-once. No other answer holds it:
   * nobody may read the column, so a read, a list or a select never names
   * it. The Terraform and OpenTofu provider keeps it in state from this
   * answer.
   */
  public static getCreatedModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
  }): ModelSchemaType {
    return this.buildModelSchema({
      modelType: data.modelType,
      schemaType: "read",
      includeShownOnce: true,
      description: "Created",
      example: this.generateDynamicExample({
        modelType: data.modelType,
        schemaType: "read",
      }),
    });
  }

  public static getUpdateModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
    disableOpenApiSchema?: boolean;
  }): ModelSchemaType {
    // Auto-generated fields to exclude from update schema (but allow _id for identification)
    const excludedFields: Array<string> = [
      "createdAt",
      "updatedAt",
      "deletedAt",
      "version",
    ];

    return this.buildModelSchema({
      modelType: data.modelType,
      excludedFields,
      schemaType: "update",
      description: "Update",
      example: this.generateDynamicExample({
        modelType: data.modelType,
        schemaType: "update",
        excludedFields,
      }),
      makeOptional: true, // All fields are optional for updates
      disableOpenApiSchema: data.disableOpenApiSchema || false,
    });
  }

  public static getDeleteModelSchema(data: {
    modelType: new () => DatabaseBaseModel;
  }): ModelSchemaType {
    // For delete, we typically only need the ID
    const includedFields: Array<string> = ["_id"];

    return this.buildModelSchema({
      modelType: data.modelType,
      includedFields,
      schemaType: "delete",
      description: "Delete",
      example: this.generateDynamicExample({
        modelType: data.modelType,
        schemaType: "delete",
        includedFields,
      }),
    });
  }

  private static generateDynamicExample(data: {
    modelType: new () => DatabaseBaseModel;
    schemaType: "create" | "read" | "update" | "delete";
    excludedFields?: Array<string>;
    includedFields?: Array<string>;
  }): SchemaExample {
    const model: DatabaseBaseModel = new data.modelType();
    const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
    const columnAccessControl: Dictionary<ColumnAccessControl> =
      model.getColumnAccessControlForAllColumns();

    const example: SchemaExample = {};

    for (const key in columns) {
      const column: TableColumnMetadata | undefined = columns[key];
      if (!column) {
        continue;
      }

      if (column.hideColumnInDocumentation) {
        continue;
      }

      // Skip excluded fields
      if (data.excludedFields && data.excludedFields.includes(key)) {
        continue;
      }

      // Only include specified fields if includedFields is provided
      if (data.includedFields && !data.includedFields.includes(key)) {
        continue;
      }

      // Skip default value columns in create schema examples
      if (data.schemaType === "create" && column.isDefaultValueColumn) {
        continue;
      }

      // A create or an update never writes what only OneUptime keeps.
      if (
        (data.schemaType === "create" || data.schemaType === "update") &&
        ModelSchema.isWrittenOnlyByOneUptime(column)
      ) {
        continue;
      }

      // Filter out columns with no permissions (root-only access)
      const accessControl: ColumnAccessControl | undefined =
        columnAccessControl[key];
      if (accessControl) {
        let hasPermissions: boolean = false;

        // Check if column has any permissions defined for the current operation
        if (
          data.schemaType === "create" &&
          accessControl.create &&
          accessControl.create.length > 0
        ) {
          hasPermissions = true;
        } else if (
          data.schemaType === "read" &&
          accessControl.read &&
          accessControl.read.length > 0
        ) {
          hasPermissions = true;
        } else if (
          data.schemaType === "update" &&
          accessControl.update &&
          accessControl.update.length > 0
        ) {
          hasPermissions = true;
        } else if (data.schemaType === "delete") {
          // For delete operations, we don't filter by column permissions
          hasPermissions = true;
        }

        // If no permissions are defined for this operation, exclude the column
        if (!hasPermissions) {
          continue;
        }
      }

      // For create and update, only include required fields
      if (
        (data.schemaType === "create" || data.schemaType === "update") &&
        !column.required
      ) {
        continue;
      }

      // Generate example value based on column type
      example[key] = this.generateExampleValueForColumn(column);
    }

    return example;
  }

  private static generateExampleValueForColumn(
    column: TableColumnMetadata,
  ): any {
    switch (column.type) {
      case TableColumnType.ObjectID:
        return "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";

      case TableColumnType.ShortText:
        return this.getShortTextExample();

      case TableColumnType.LongText:
      case TableColumnType.VeryLongText:
        return this.getLongTextExample();

      case TableColumnType.Email:
        return "user@example.com";

      case TableColumnType.Phone:
        return "+1-555-0123";

      case TableColumnType.LongURL:
        return "https://example.com";

      case TableColumnType.ShortURL:
        return "https://example.com";

      case TableColumnType.Number:
      case TableColumnType.SmallNumber:
      case TableColumnType.BigNumber:
        return 42;

      case TableColumnType.PositiveNumber:
      case TableColumnType.SmallPositiveNumber:
      case TableColumnType.BigPositiveNumber:
        return 100;

      case TableColumnType.Boolean:
        return true;

      case TableColumnType.Date:
        return {
          _type: "DateTime",
          value: "2023-10-01T12:00:00Z",
        };

      case TableColumnType.Color:
        return "#FF0000";

      case TableColumnType.JSON:
        return { key: "value", nested: { data: 123 } };

      case TableColumnType.Entity:
        return {
          _id: "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
        };

      case TableColumnType.EntityArray:
        return [
          { _id: "cccccccc-cccc-cccc-cccc-cccccccccccc" },
          { _id: "dddddddd-dddd-dddd-dddd-dddddddddddd" },
        ];

      case TableColumnType.File:
        return {
          _id: "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee",
          name: "example-file.pdf",
          type: "application/pdf",
        };

      case TableColumnType.Version:
        return 1;

      case TableColumnType.Port:
        return 8080;

      case TableColumnType.HashedString:
        return "hashed_value_here";

      case TableColumnType.Slug:
        return "example-slug";

      // A permission's key, never "read": no permission is called that.
      case TableColumnType.Permission:
        return this.getPermissionOpenApi(column).example;

      default:
        return null;
    }
  }

  private static getShortTextExample(): string {
    return "Example Text";
  }

  private static getLongTextExample(): string {
    return "This is an example of longer text content that provides detailed information.";
  }
}
