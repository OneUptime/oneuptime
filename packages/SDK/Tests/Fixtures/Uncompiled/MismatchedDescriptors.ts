import type {
  AnalyticsColumnDescriptor,
  AnalyticsModelDescriptor,
  DatabaseColumnDescriptor,
  DatabaseModelDescriptor,
  FieldShape,
  RelationDescriptor,
  RelationShape,
  TableAccess,
} from "../../../src/runtime/Descriptor";
import type { JSONValue } from "../../../src/runtime/Json";

/*
 * Descriptors that say something else than their model's interface, which
 * GeneratedTypes.test.ts compiles: each line marked "error:" must not
 * compile, and every other line must. (Tests/tsconfig.json leaves this
 * folder out, so `npm run compile` does not trip on them.)
 */

interface Owner {
  _id?: string | null;
}

interface Part {
  _id?: string | null;
}

interface Widget {
  _id?: string | null;
  name?: string;
  size?: number | null;
  ownerId?: string | null;
  settings?: JSONValue | null;
  owner?: Owner | null;
  parts?: Array<Part>;
}

type WidgetColumn = "_id" | "name" | "size" | "ownerId" | "settings";
type WidgetRelation = "owner" | "parts";

type Column<K extends keyof Widget> = DatabaseColumnDescriptor &
  FieldShape<Widget[K]>;
type Relation<K extends keyof Widget> = RelationDescriptor &
  RelationShape<Widget[K], WidgetColumn>;

const ACCESS: TableAccess = { create: [], read: [], update: [], delete: [] };

// The columns and relations as they should be.
const ID: Column<"_id"> = { type: "Object ID", sqlType: "uuid", tsType: "string", nullable: true };
const NAME: Column<"name"> = { type: "Text", sqlType: "varchar", tsType: "string" };
const SIZE: Column<"size"> = { type: "Number", sqlType: "integer", tsType: "number", nullable: true };
const OWNER_ID: Column<"ownerId"> = { type: "Object ID", sqlType: "uuid", tsType: "string", nullable: true };
const SETTINGS: Column<"settings"> = { type: "JSON", sqlType: "jsonb", tsType: "JSONValue", nullable: true };
const OWNER: Relation<"owner"> = { type: "many-to-one", target: "Owner", joinColumn: "ownerId", nullable: true };
const PARTS: Relation<"parts"> = { type: "many-to-many", target: "Part", joinTable: "WidgetPart" };

// A column that says another type, or null where its field takes none, or none where it does.
export const nameAsNumber: Column<"name"> = { type: "Text", sqlType: "varchar", tsType: "number" }; // error: a name is text
export const nameAsNullable: Column<"name"> = { type: "Text", sqlType: "varchar", tsType: "string", nullable: true }; // error: a name is never null
export const sizeNotNullable: Column<"size"> = { type: "Number", sqlType: "integer", tsType: "number" }; // error: a size can be null
export const idAsJson: Column<"_id"> = { type: "Object ID", sqlType: "uuid", tsType: "JSONValue", nullable: true }; // error: an id is text
export const settingsAsText: Column<"settings"> = { type: "JSON", sqlType: "jsonb", tsType: "string", nullable: true }; // error: settings are JSON

// A relation of the other kind, or joined by a column the model does not have.
export const ownerAsMany: Relation<"owner"> = { type: "many-to-many", target: "Owner", nullable: true }; // error: a widget has one owner
export const partsAsOne: Relation<"parts"> = { type: "many-to-one", target: "Part" }; // error: a widget has many parts
export const ownerJoinedByNothing: Relation<"owner"> = { type: "many-to-one", target: "Owner", joinColumn: "ownerKey", nullable: true }; // error: no column ownerKey
export const ownerNotNullable: Relation<"owner"> = { type: "many-to-one", target: "Owner" }; // error: a widget's owner can be null

const BASE: Omit<DatabaseModelDescriptor<Widget, WidgetColumn, WidgetRelation>, "columns" | "relations" | "tenantColumn"> = {
  kind: "Database",
  className: "Widget",
  tableName: "Widget",
  singularName: "Widget",
  pluralName: "Widgets",
  crudApiPath: "/widget",
  accessControlColumn: null,
  slugifyColumn: null,
  saveSlugToColumn: null,
  isMultiTenantQueryAllowed: false,
  allowUserQueryWithoutTenant: false,
  allowAccessIfSubscriptionIsUnpaid: false,
  hasTimeOrderedIds: false,
  isOperationalResource: false,
  requiresEnterprise: false,
  enableDocumentation: true,
  enableMcp: true,
  enableAuditLog: false,
  enableWorkflow: { create: false, read: false, update: false, delete: false },
  access: ACCESS,
};

export const widget: DatabaseModelDescriptor<Widget, WidgetColumn, WidgetRelation> = {
  ...BASE,
  tenantColumn: "ownerId",
  columns: { _id: ID, name: NAME, size: SIZE, ownerId: OWNER_ID, settings: SETTINGS },
  relations: { owner: OWNER, parts: PARTS },
};

// A model's columns and relations are its interface's, all of them and no others; its tenant column is one of them.
export const tenantNotAColumn: DatabaseModelDescriptor<Widget, WidgetColumn, WidgetRelation> = {
  ...BASE,
  tenantColumn: "projectId", // error: the model has no column projectId
  columns: { _id: ID, name: NAME, size: SIZE, ownerId: OWNER_ID, settings: SETTINGS },
  relations: { owner: OWNER, parts: PARTS },
};
export const columnMissing: DatabaseModelDescriptor<Widget, WidgetColumn, WidgetRelation> = {
  ...BASE,
  tenantColumn: null,
  columns: { _id: ID, name: NAME, size: SIZE, settings: SETTINGS }, // error: ownerId is missing
  relations: { owner: OWNER, parts: PARTS },
};
export const columnExtra: DatabaseModelDescriptor<Widget, WidgetColumn, WidgetRelation> = {
  ...BASE,
  tenantColumn: null,
  columns: { _id: ID, name: NAME, size: SIZE, ownerId: OWNER_ID, settings: SETTINGS, color: NAME }, // error: the model has no column color
  relations: { owner: OWNER, parts: PARTS },
};
export const relationSwapped: DatabaseModelDescriptor<Widget, WidgetColumn, WidgetRelation> = {
  ...BASE,
  tenantColumn: null,
  columns: { _id: ID, name: NAME, size: SIZE, ownerId: OWNER_ID, settings: SETTINGS },
  relations: { owner: PARTS, parts: PARTS }, // error: the owner relation is not a list
};

// A ClickHouse model's sort column and keys are its columns.
interface Reading {
  time?: Date;
  value?: number | null;
}

const TIME: AnalyticsColumnDescriptor & FieldShape<Reading["time"]> = { type: "DateTime64", tsType: "Date", required: true };
const VALUE: AnalyticsColumnDescriptor & FieldShape<Reading["value"]> = { type: "Float64", tsType: "number", nullable: true };

const READING: AnalyticsModelDescriptor<Reading, "time" | "value"> = {
  kind: "AnalyticsDatabase",
  className: "Reading",
  tableName: "Reading",
  singularName: "Reading",
  pluralName: "Readings",
  crudApiPath: "/reading",
  tenantColumn: null,
  defaultSortColumn: "time",
  primaryKeys: ["time"],
  sortKeys: ["time"],
  enableDocumentation: false,
  enableMcp: false,
  isOperationalResource: false,
  access: ACCESS,
  columns: { time: TIME, value: VALUE },
};

export const sortedByNothing: AnalyticsModelDescriptor<Reading, "time" | "value"> = { ...READING, defaultSortColumn: "timestamp" }; // error: no column timestamp
export const keyedByNothing: AnalyticsModelDescriptor<Reading, "time" | "value"> = { ...READING, primaryKeys: ["projectId"] }; // error: no column projectId
export const valueAsText: AnalyticsModelDescriptor<Reading, "time" | "value"> = { ...READING, columns: { time: TIME, value: { type: "String", tsType: "string", nullable: true } } }; // error: a reading's value is a number
