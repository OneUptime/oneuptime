import type { JSONArray, JSONObject, JSONValue } from "./Json";

/*
 * What the generated descriptors (src/generated) say about each model, and
 * the types that tie a descriptor to its model's interface: a descriptor
 * whose column has another TypeScript type than the interface's field, or
 * says it can or cannot hold null when the field says otherwise, or names a
 * column the model does not have, does not compile.
 */

// The names of the permissions that may do something, as Common's Permission enum writes them.
export type PermissionList = ReadonlyArray<string>;

/*
 * Who may create, read and change a column, as the server enforces it (the
 * lists the model declares, merged as Common's DatabaseBaseModel merges them
 * for the id, the timestamps, the version, what created and last changed a
 * record, and a rule's columns). A column without a list is closed to that,
 * though a relation read may still return it (readOnRelation).
 */
export interface ColumnAccess {
  readonly create?: PermissionList;
  readonly read?: PermissionList;
  readonly update?: PermissionList;
}

// Who may create, read, change and delete a table's records.
export interface TableAccess {
  readonly create: PermissionList;
  readonly read: PermissionList;
  readonly update: PermissionList;
  readonly delete: PermissionList;
}

// Whether a model's records start workflows when they are created, read, changed and deleted.
export interface WorkflowEvents {
  readonly create: boolean;
  readonly read: boolean;
  readonly update: boolean;
  readonly delete: boolean;
}

// The TypeScript type of a field, by the name a descriptor writes it with (`tsType`).
export interface TsTypes {
  string: string;
  number: number;
  boolean: boolean;
  Date: Date;
  Uint8Array: Uint8Array;
  JSONValue: JSONValue;
  JSONObject: JSONObject;
  JSONArray: JSONArray;
  "Array<string>": Array<string>;
  "Array<number>": Array<number>;
  unknown: unknown;
}

export type TsTypeName = keyof TsTypes;

/*
 * The name of `T`, a field's type without null: the checks run from the
 * narrowest type to the widest, so a list of strings is not taken for any
 * JSON list, nor that for any JSON value.
 */
export type TsTypeNameOf<T> = [T] extends [string]
  ? "string"
  : [T] extends [number]
    ? "number"
    : [T] extends [boolean]
      ? "boolean"
      : [T] extends [Date]
        ? "Date"
        : [T] extends [Uint8Array]
          ? "Uint8Array"
          : [T] extends [Array<string>]
            ? "Array<string>"
            : [T] extends [Array<number>]
              ? "Array<number>"
              : [T] extends [JSONArray]
                ? "JSONArray"
                : [T] extends [JSONObject]
                  ? "JSONObject"
                  : [T] extends [JSONValue]
                    ? "JSONValue"
                    : never;

// The name of the type of a field an interface declares as `V` (`Date | null`, say).
export type FieldTsTypeName<V> = unknown extends V
  ? "unknown"
  : TsTypeNameOf<NonNullable<V>>;

/*
 * What a column's descriptor says of a field declared as `V`: its type's
 * name, and whether it can hold null - exactly when the field can. A JSON
 * value holds null itself, and `unknown` anything, so for those two the
 * descriptor alone says it.
 */
export type FieldShape<V> =
  FieldTsTypeName<V> extends "JSONValue" | "unknown"
    ? { readonly tsType: FieldTsTypeName<V> }
    : null extends V
      ? { readonly tsType: FieldTsTypeName<V>; readonly nullable: true }
      : { readonly tsType: FieldTsTypeName<V>; readonly nullable?: never };

/*
 * Who reads a column through a relation to its model, as Common's
 * RelationReaders names them: every reader of the relation, whoever the
 * column's own lists name (a label on the joined row, such as a monitor's
 * name on the incidents that name it), or only those its own read list
 * names (a data store's sensitivity, read through the data assets in it by
 * those who may read it on the store). A select through the relation that
 * names a column of the second kind is refused whole for anyone else.
 */
export type RelationReaders = "every-reader-of-the-relation" | "column-readers";

// One Postgres column.
export interface DatabaseColumnDescriptor {
  // Common's TableColumnType value ("Object ID", "Long Text", ...), or the SQL type of a column with none.
  readonly type: string;
  readonly sqlType: string;
  readonly tsType: TsTypeName;
  readonly nullable?: true;
  // An insert must set it.
  readonly required?: true;
  readonly primary?: true;
  readonly unique?: true;
  // OneUptime writes it; a create or an update that sets it is refused or ignored.
  readonly computed?: true;
  readonly encrypted?: true;
  // Stored as a hash: written as a HashedString (Codec.ts), never read back.
  readonly hashed?: true;
  readonly secret?: true;
  readonly shownOnce?: true;
  // Who may read it through a relation to the model; no relation read returns a column without it.
  readonly readOnRelation?: RelationReaders;
  readonly length?: number;
  // When OneUptime writes it, rather than the caller.
  readonly serverOwned?: string;
  readonly relationColumn?: string;
  readonly access?: ColumnAccess;
}

// One relation of a Postgres model to another, `target` its table.
export interface RelationDescriptor {
  readonly type: "many-to-one" | "many-to-many";
  readonly target: string;
  readonly joinColumn?: string;
  readonly joinTable?: string;
  readonly nullable?: true;
  readonly onDelete?: string;
  readonly access?: ColumnAccess;
}

// A relation's descriptor as its field is declared (`V`): a list for many-to-many.
export type RelationShape<V, TColumn extends string> =
  NonNullable<V> extends ReadonlyArray<unknown>
    ? { readonly type: "many-to-many"; readonly joinColumn?: never }
    : null extends V
      ? {
          readonly type: "many-to-one";
          readonly joinColumn?: TColumn;
          readonly nullable: true;
        }
      : {
          readonly type: "many-to-one";
          readonly joinColumn?: TColumn;
          readonly nullable?: never;
        };

// A Postgres model, whatever its record: what the client reads of every descriptor.
export interface AnyDatabaseModelDescriptor {
  readonly kind: "Database";
  readonly className: string;
  readonly tableName: string;
  readonly singularName: string;
  readonly pluralName: string;
  // Where its API is, under /api; a model without one has no CRUD routes.
  readonly crudApiPath: string | null;
  // The column that holds the project a record belongs to.
  readonly tenantColumn: string | null;
  readonly accessControlColumn: string | null;
  readonly slugifyColumn: string | null;
  readonly saveSlugToColumn: string | null;
  readonly isMultiTenantQueryAllowed: boolean;
  readonly allowUserQueryWithoutTenant: boolean;
  readonly allowAccessIfSubscriptionIsUnpaid: boolean;
  readonly hasTimeOrderedIds: boolean;
  readonly isOperationalResource: boolean;
  readonly requiresEnterprise: boolean;
  readonly enableDocumentation: boolean;
  readonly enableMcp: boolean;
  readonly enableAuditLog: boolean;
  readonly enableWorkflow: WorkflowEvents;
  readonly access: TableAccess;
  readonly columns: Readonly<Record<string, DatabaseColumnDescriptor>>;
  readonly relations: Readonly<Record<string, RelationDescriptor>>;
}

// A Postgres model whose records are `TRecord`, with those columns and relations.
export interface DatabaseModelDescriptor<
  TRecord,
  TColumn extends keyof TRecord & string,
  TRelation extends keyof TRecord & string,
> extends AnyDatabaseModelDescriptor {
  readonly tenantColumn: TColumn | null;
  readonly accessControlColumn: TColumn | TRelation | null;
  readonly slugifyColumn: TColumn | null;
  readonly saveSlugToColumn: TColumn | null;
  readonly columns: {
    readonly [K in TColumn]: DatabaseColumnDescriptor & FieldShape<TRecord[K]>;
  };
  readonly relations: {
    readonly [K in TRelation]: RelationDescriptor &
      RelationShape<TRecord[K], TColumn>;
  };
}

// One ClickHouse column.
export interface AnalyticsColumnDescriptor {
  // Common's analytics TableColumnType value ("DateTime64", "Map(String, String)", ...).
  readonly type: string;
  readonly tsType: TsTypeName;
  readonly nullable?: true;
  readonly required?: true;
  // It holds the project a record belongs to.
  readonly tenantId?: true;
  // What ClickHouse fills it with when an insert leaves it out.
  readonly defaultExpression?: string;
  readonly access?: ColumnAccess;
}

// A ClickHouse model, whatever its record: what the client reads of every descriptor.
export interface AnyAnalyticsModelDescriptor {
  readonly kind: "AnalyticsDatabase";
  readonly className: string;
  readonly tableName: string;
  readonly singularName: string;
  readonly pluralName: string;
  readonly crudApiPath: string | null;
  readonly tenantColumn: string | null;
  readonly defaultSortColumn: string;
  readonly primaryKeys: ReadonlyArray<string>;
  readonly sortKeys: ReadonlyArray<string>;
  readonly enableDocumentation: boolean;
  readonly enableMcp: boolean;
  readonly isOperationalResource: boolean;
  // Who may create, read, change and delete its records (its accessControl).
  readonly access: TableAccess;
  readonly columns: Readonly<Record<string, AnalyticsColumnDescriptor>>;
}

// A ClickHouse model whose records are `TRecord`, with those columns.
export interface AnalyticsModelDescriptor<
  TRecord,
  TColumn extends keyof TRecord & string,
> extends AnyAnalyticsModelDescriptor {
  readonly tenantColumn: TColumn | null;
  readonly defaultSortColumn: TColumn;
  readonly primaryKeys: ReadonlyArray<TColumn>;
  readonly sortKeys: ReadonlyArray<TColumn>;
  readonly columns: {
    readonly [K in TColumn]: AnalyticsColumnDescriptor & FieldShape<TRecord[K]>;
  };
}

export type AnyModelDescriptor =
  | AnyDatabaseModelDescriptor
  | AnyAnalyticsModelDescriptor;
