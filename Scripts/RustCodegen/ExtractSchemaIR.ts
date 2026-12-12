import "reflect-metadata";
import crypto from "crypto";
import fs from "fs";
import Module from "module";
import path from "path";
import zlib from "zlib";
import ts from "typescript";
import { getMetadataArgsStorage } from "typeorm";
import { MetadataArgsStorage } from "typeorm/metadata-args/MetadataArgsStorage";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { RelationMetadataArgs } from "typeorm/metadata-args/RelationMetadataArgs";
import { JoinColumnMetadataArgs } from "typeorm/metadata-args/JoinColumnMetadataArgs";
import { JoinTableMetadataArgs } from "typeorm/metadata-args/JoinTableMetadataArgs";
import { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import AllModelTypes from "../../packages/Common/Models/DatabaseModels/Index";
import AnalyticsBaseModel from "../../packages/Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import DatabaseBaseModel from "../../packages/Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import TableColumnMetadata, {
  getTableColumns,
} from "../../packages/Common/Types/Database/TableColumn";
import { getColumnAccessControlForAllColumns } from "../../packages/Common/Types/Database/AccessControl/ColumnAccessControl";
import { getColumnBillingAccessControlForAllColumns } from "../../packages/Common/Types/Database/AccessControl/ColumnBillingAccessControl";
import { getUniqueColumnsBy } from "../../packages/Common/Types/Database/UniqueColumnBy";
import Permission from "../../packages/Common/Types/Permission";

type AnyCtor = { new (...args: Array<never>): unknown; name: string };
const dynamicRequire: ReturnType<typeof Module.createRequire> =
  Module.createRequire(__filename);

export interface SchemaIRAccessControl {
  create: Array<string>;
  read: Array<string>;
  update: Array<string>;
  delete?: Array<string>;
}

export interface SchemaIRBillingAccessControl {
  create: string | null;
  read: string | null;
  update: string | null;
  delete?: string | null;
  readableBelowPlan?: boolean;
  deleteStaysGated?: boolean;
}

export interface SchemaIRPgColumn {
  name: string;
  sqlType: string;
  columnType: string | null;
  nullable: boolean;
  primary: boolean;
  unique: boolean;
  length: string | null;
  defaultValue: string | null;
  required: boolean;
  computed: boolean;
  encrypted: boolean;
  hashed: boolean;
  secret: boolean;
  shownOnce: boolean;
  /*
   * Whether a reader of a relation to the model may read the column through
   * the relation, whoever its own lists name (canReadOnRelationQuery).
   */
  canReadOnRelationQuery: boolean;
  /*
   * Who reads it through a relation, as declared (RelationReaders: every
   * reader of the relation, or only its own readers), or null for the
   * default, every reader of the relation.
   */
  relationReaders: string | null;
  serverOwned: string | null;
  manyToOneRelationColumn: string | null;
  uniqueBy: Array<string>;
  accessControl: SchemaIRAccessControl | null;
  billingAccessControl: SchemaIRBillingAccessControl | null;
}

export interface SchemaIRPgRelation {
  propertyName: string;
  relationType: string;
  targetTable: string;
  joinColumn: string | null;
  joinTable: string | null;
  nullable: boolean;
  onDelete: string | null;
}

export interface SchemaIRPgIndex {
  name: string | null;
  columns: Array<string>;
  unique: boolean;
  whereClause: string | null;
  synchronize: boolean;
}

export interface SchemaIRPgModel {
  className: string;
  sourceFile: string;
  tableName: string;
  singularName: string;
  pluralName: string;
  crudApiPath: string | null;
  tenantColumn: string | null;
  accessControlColumn: string | null;
  isMultiTenantQueryAllowed: boolean;
  allowUserQueryWithoutTenant: boolean;
  allowAccessIfSubscriptionIsUnpaid: boolean;
  hasTimeOrderedIds: boolean;
  isOperationalResource: boolean;
  requiresEnterprise: boolean;
  enableDocumentation: boolean;
  isMasterAdminApiDocs: boolean;
  enableMcp: boolean;
  enableAuditLog: boolean;
  enableWorkflow: {
    create: boolean;
    read: boolean;
    update: boolean;
    delete: boolean;
  };
  slugifyColumn: string | null;
  saveSlugToColumn: string | null;
  // The column a record is known by (@TableMetadata's displayNameColumn).
  displayNameColumn: string | null;
  canAccessIfCanReadOn: string | null;
  currentUserCanAccessColumnBy: string | null;
  uniqueColumnsTogether: Array<Array<string>>;
  decorators: Array<string>;
  tableAccessControl: SchemaIRAccessControl;
  tableBillingAccessControl: SchemaIRBillingAccessControl | null;
  primaryKeys: Array<string>;
  columns: Array<SchemaIRPgColumn>;
  relations: Array<SchemaIRPgRelation>;
  indexes: Array<SchemaIRPgIndex>;
}

export interface SchemaIRChColumn {
  key: string;
  columnType: string;
  clickhouseType: string;
  required: boolean;
  isTenantId: boolean;
  isLowCardinality: boolean;
  codec: string | null;
  defaultExpression: string | null;
  skipIndex: string | null;
}

export interface SchemaIRChModel {
  className: string;
  sourceFile: string;
  tableName: string;
  singularName: string;
  pluralName: string;
  tableEngine: string;
  crudApiPath: string | null;
  partitionKey: string;
  primaryKeys: Array<string>;
  sortKeys: Array<string>;
  shardingKey: string | null;
  defaultSortColumn: string;
  ttlExpression: string | null;
  tableSettings: string | null;
  enableDocumentation: boolean;
  enableMcp: boolean;
  isOperationalResource: boolean;
  isExported: boolean;
  tableAccessControl: SchemaIRAccessControl | null;
  columns: Array<SchemaIRChColumn>;
  projections: Array<string>;
  materializedViews: Array<string>;
}

export interface SchemaIRDocument {
  schemaVersion: number;
  sha256: string;
  postgresCount: number;
  clickhouseCount: number;
  clickhouseExportedCount: number;
  postgresModels: Array<SchemaIRPgModel>;
  clickhouseModels: Array<SchemaIRChModel>;
}

interface AstModelMetadata {
  className: string;
  sourceFile: string;
  tableName: string | null;
  decorators: Array<string>;
}

const REPO_ROOT: string = path.resolve(__dirname, "../..");
const PG_MODELS_DIR: string = path.join(
  REPO_ROOT,
  "packages/Common/Models/DatabaseModels",
);
const CH_MODELS_DIR: string = path.join(
  REPO_ROOT,
  "packages/Common/Models/AnalyticsModels",
);
export const DEFAULT_SCHEMA_IR_PATH: string = path.join(
  REPO_ROOT,
  "rust/schema-ir/schema-ir.json.gz",
);

export function writeDeterministicGzip(filePath: string, text: string): void {
  const buf: Buffer = zlib.gzipSync(Buffer.from(text, "utf8"), { level: 9 });
  // Zero out gzip header mtime (bytes 4..7) and set OS byte (byte 9) = 3 (Unix) for reproducible output.
  buf[4] = 0;
  buf[5] = 0;
  buf[6] = 0;
  buf[7] = 0;
  buf[9] = 3;
  fs.writeFileSync(filePath, buf);
}

export function readSchemaIRFile(filePath: string): SchemaIRDocument {
  const raw: Buffer = fs.readFileSync(filePath);
  const text: string = filePath.endsWith(".gz")
    ? zlib.gunzipSync(raw).toString("utf8")
    : raw.toString("utf8");
  return JSON.parse(text) as SchemaIRDocument;
}

function parseDecoratorsFromFile(filePath: string): AstModelMetadata | null {
  const sourceText: string = fs.readFileSync(filePath, "utf8");
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    filePath,
    sourceText,
    ts.ScriptTarget.Latest,
    true,
  );

  let found: AstModelMetadata | null = null;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isClassDeclaration(node) && node.name) {
      const decorators: Array<string> = [];
      let entityTableName: string | null = null;

      const mods: ts.NodeArray<ts.ModifierLike> | undefined = node.modifiers;
      if (mods) {
        for (const mod of mods) {
          if (!ts.isDecorator(mod)) {
            continue;
          }
          const expr: ts.Expression = mod.expression;
          if (ts.isCallExpression(expr)) {
            const name: string = expr.expression.getText(sourceFile);
            decorators.push(name);
            if (name === "Entity" && expr.arguments.length > 0) {
              const firstArg: ts.Expression | undefined = expr.arguments[0];
              if (firstArg && ts.isObjectLiteralExpression(firstArg)) {
                for (const prop of firstArg.properties) {
                  if (
                    ts.isPropertyAssignment(prop) &&
                    prop.name.getText(sourceFile) === "name" &&
                    ts.isStringLiteral(prop.initializer)
                  ) {
                    entityTableName = prop.initializer.text;
                  }
                }
              }
            }
          } else {
            decorators.push(expr.getText(sourceFile));
          }
        }
      }

      found = {
        className: node.name.text,
        sourceFile: path.relative(REPO_ROOT, filePath).replace(/\\/g, "/"),
        tableName: entityTableName,
        decorators: Array.from(new Set(decorators)).sort(),
      };
    }
    if (!found) {
      ts.forEachChild(node, visit);
    }
  };

  ts.forEachChild(sourceFile, visit);
  return found;
}

function collectAstByTableAndClass(dir: string): {
  byTable: Map<string, AstModelMetadata>;
  byClass: Map<string, AstModelMetadata>;
} {
  const byTable: Map<string, AstModelMetadata> = new Map();
  const byClass: Map<string, AstModelMetadata> = new Map();

  for (const entry of fs.readdirSync(dir).sort()) {
    if (!entry.endsWith(".ts") || entry === "Index.ts") {
      continue;
    }
    const fullPath: string = path.join(dir, entry);
    if (!fs.statSync(fullPath).isFile()) {
      continue;
    }
    const meta: AstModelMetadata | null = parseDecoratorsFromFile(fullPath);
    if (!meta) {
      continue;
    }
    byClass.set(meta.className, meta);
    if (meta.tableName) {
      byTable.set(meta.tableName, meta);
    }
  }
  return { byTable, byClass };
}

function toStringList(
  perms: ReadonlyArray<Permission> | undefined,
): Array<string> {
  if (!perms) {
    return [];
  }
  return Array.from(
    new Set(
      perms.map((p: Permission): string => {
        return String(p);
      }),
    ),
  ).sort();
}

function collectClassChain(ctor: AnyCtor): Set<unknown> {
  const chain: Set<unknown> = new Set();
  let cur: unknown = ctor;
  while (typeof cur === "function" && cur !== Function.prototype) {
    chain.add(cur);
    const nextProto: unknown = Object.getPrototypeOf(cur);
    if (nextProto === cur || typeof nextProto !== "function") {
      break;
    }
    cur = nextProto;
  }
  return chain;
}

function toClickhouseSqlType(
  colType: string,
  required: boolean,
  isLowCardinality: boolean,
  aggregateFunctionDefinition: string | undefined,
  simpleAggregateFunction: string | undefined,
): string {
  if (colType === "AggregateFunction" && aggregateFunctionDefinition) {
    return `AggregateFunction(${aggregateFunctionDefinition})`;
  }
  let base: string;
  switch (colType) {
    case "Boolean":
      base = "Bool";
      break;
    case "Number":
      base = "Int32";
      break;
    case "BigNumber":
      base = "Int64";
      break;
    case "LongNumber":
      base = "Int128";
      break;
    case "UInt8":
      base = "UInt8";
      break;
    case "UInt64":
      base = "UInt64";
      break;
    case "Decimal":
      base = "Double";
      break;
    case "Date":
      base = "DateTime";
      break;
    case "DateTime64":
      base = "DateTime64(9)";
      break;
    case "ArrayText":
      base = "Array(String)";
      break;
    case "ArrayNumber":
      base = "Array(Int32)";
      break;
    case "ArrayBigNumber":
      base = "Array(Int64)";
      break;
    case "ArrayDecimal":
      base = "Array(Float64)";
      break;
    case "MapStringString":
      base = "Map(String, String)";
      break;
    default:
      base = "String";
      break;
  }
  if (simpleAggregateFunction) {
    return `SimpleAggregateFunction(${simpleAggregateFunction}, ${base})`;
  }
  let wrapped: string = base;
  const canBeNullable: boolean =
    !wrapped.startsWith("Array(") && !wrapped.startsWith("Map(");
  if (!required && canBeNullable) {
    wrapped = `Nullable(${wrapped})`;
  }
  if (isLowCardinality) {
    wrapped = `LowCardinality(${wrapped})`;
  }
  return wrapped;
}

function resolveTargetTableName(
  typeFn: unknown,
  tableByCtor: Map<unknown, string>,
): string {
  if (typeof typeFn === "function") {
    try {
      const resolved: unknown = (typeFn as () => unknown)();
      if (typeof resolved === "function") {
        const table: string | undefined = tableByCtor.get(resolved);
        if (table) {
          return table;
        }
        return (resolved as AnyCtor).name || "Unknown";
      }
      if (typeof resolved === "string") {
        return resolved;
      }
    } catch {
      return "Unknown";
    }
  }
  return "Unknown";
}

function formatDefault(val: unknown): string | null {
  if (val === undefined) {
    return null;
  }
  if (typeof val === "function") {
    return "<fn>";
  }
  if (typeof val === "string") {
    return val;
  }
  return JSON.stringify(val);
}

function extractPostgresModels(): Array<SchemaIRPgModel> {
  const storage: MetadataArgsStorage = getMetadataArgsStorage();
  const ast: {
    byTable: Map<string, AstModelMetadata>;
    byClass: Map<string, AstModelMetadata>;
  } = collectAstByTableAndClass(PG_MODELS_DIR);
  const tableByCtor: Map<unknown, string> = new Map();

  for (const ModelCtor of AllModelTypes) {
    const instance: DatabaseBaseModel = new ModelCtor();
    const tableName: string = instance.tableName || ModelCtor.name;
    tableByCtor.set(ModelCtor, tableName);
  }

  const results: Array<SchemaIRPgModel> = [];

  for (const ModelCtor of AllModelTypes) {
    const instance: DatabaseBaseModel = new ModelCtor();
    const anyInst: Record<string, unknown> = instance as unknown as Record<
      string,
      unknown
    >;
    const tableName: string = instance.tableName || ModelCtor.name;
    const astMeta: AstModelMetadata | undefined =
      ast.byTable.get(tableName) || ast.byClass.get(ModelCtor.name);
    const chain: Set<unknown> = collectClassChain(
      ModelCtor as unknown as AnyCtor,
    );

    const ormColumns: Array<ColumnMetadataArgs> = storage.columns.filter(
      (c: ColumnMetadataArgs): boolean => {
        return typeof c.target === "function" && chain.has(c.target);
      },
    );
    const ormRelations: Array<RelationMetadataArgs> = storage.relations.filter(
      (r: RelationMetadataArgs): boolean => {
        return typeof r.target === "function" && chain.has(r.target);
      },
    );
    const ormJoinColumns: Array<JoinColumnMetadataArgs> =
      storage.joinColumns.filter((jc: JoinColumnMetadataArgs): boolean => {
        return typeof jc.target === "function" && chain.has(jc.target);
      });
    const ormJoinTables: Array<JoinTableMetadataArgs> =
      storage.joinTables.filter((jt: JoinTableMetadataArgs): boolean => {
        return typeof jt.target === "function" && chain.has(jt.target);
      });
    const ormIndices: Array<IndexMetadataArgs> = storage.indices.filter(
      (idx: IndexMetadataArgs): boolean => {
        return typeof idx.target === "function" && chain.has(idx.target);
      },
    );

    const tableColsMeta: Record<
      string,
      TableColumnMetadata & Record<string, unknown>
    > = getTableColumns(instance) as unknown as Record<
      string,
      TableColumnMetadata & Record<string, unknown>
    >;
    const colAcls: Record<
      string,
      {
        create?: Array<Permission>;
        read?: Array<Permission>;
        update?: Array<Permission>;
      }
    > = getColumnAccessControlForAllColumns(instance) as Record<
      string,
      {
        create?: Array<Permission>;
        read?: Array<Permission>;
        update?: Array<Permission>;
      }
    >;
    const colBilling: Record<
      string,
      { create?: string; read?: string; update?: string }
    > = getColumnBillingAccessControlForAllColumns(instance) as Record<
      string,
      { create?: string; read?: string; update?: string }
    >;

    const columnMap: Map<string, SchemaIRPgColumn> = new Map();
    const primaryKeys: Array<string> = [];

    for (const col of ormColumns) {
      const propName: string = col.propertyName;
      const meta: (TableColumnMetadata & Record<string, unknown>) | undefined =
        tableColsMeta[propName];
      const acl:
        | {
            create?: Array<Permission>;
            read?: Array<Permission>;
            update?: Array<Permission>;
          }
        | undefined = colAcls[propName];
      const billing:
        | { create?: string; read?: string; update?: string }
        | undefined = colBilling[propName];
      const isPrimary: boolean =
        Boolean(col.options.primary) ||
        (col.mode === "regular" && propName === "_id");
      if (isPrimary && !primaryKeys.includes(propName)) {
        primaryKeys.push(propName);
      }

      const uniqueByRaw: string | Array<string> | null = getUniqueColumnsBy(
        instance,
        propName,
      );
      const uniqueBy: Array<string> = Array.isArray(uniqueByRaw)
        ? uniqueByRaw
        : uniqueByRaw
          ? [uniqueByRaw]
          : [];

      const rawSqlType: unknown = col.options.type;
      const sqlType: string =
        typeof rawSqlType === "string"
          ? rawSqlType
          : typeof rawSqlType === "function"
            ? rawSqlType.name
            : col.mode === "createDate" ||
                col.mode === "updateDate" ||
                col.mode === "deleteDate"
              ? "timestamptz"
              : col.mode === "version"
                ? "int4"
                : "varchar";

      columnMap.set(propName, {
        name: col.options.name || propName,
        sqlType,
        columnType: meta?.type ? String(meta.type) : null,
        nullable: col.options.nullable !== false,
        primary: isPrimary,
        unique: Boolean(col.options.unique) || Boolean(meta?.unique),
        length:
          col.options.length !== undefined ? String(col.options.length) : null,
        defaultValue: formatDefault(col.options.default),
        required: Boolean(meta?.required),
        computed: Boolean(meta?.computed),
        encrypted: Boolean(meta?.encrypted),
        hashed: Boolean(meta?.hashed),
        secret: Boolean(meta?.secret),
        shownOnce: Boolean(meta?.shownOnce),
        canReadOnRelationQuery: Boolean(meta?.canReadOnRelationQuery),
        relationReaders: meta?.relationReaders
          ? String(meta.relationReaders)
          : null,
        serverOwned: meta?.serverOwned ? String(meta.serverOwned) : null,
        manyToOneRelationColumn: meta?.manyToOneRelationColumn
          ? String(meta.manyToOneRelationColumn)
          : null,
        uniqueBy,
        accessControl: acl
          ? {
              create: toStringList(acl.create),
              read: toStringList(acl.read),
              update: toStringList(acl.update),
            }
          : null,
        billingAccessControl: billing
          ? {
              create: billing.create ? String(billing.create) : null,
              read: billing.read ? String(billing.read) : null,
              update: billing.update ? String(billing.update) : null,
            }
          : null,
      });
    }

    const relations: Array<SchemaIRPgRelation> = ormRelations
      .map((rel: RelationMetadataArgs): SchemaIRPgRelation => {
        const jc: JoinColumnMetadataArgs | undefined = ormJoinColumns.find(
          (j: JoinColumnMetadataArgs): boolean => {
            return j.propertyName === rel.propertyName;
          },
        );
        const jt: JoinTableMetadataArgs | undefined = ormJoinTables.find(
          (j: JoinTableMetadataArgs): boolean => {
            return j.propertyName === rel.propertyName;
          },
        );
        return {
          propertyName: rel.propertyName,
          relationType: String(rel.relationType),
          targetTable: resolveTargetTableName(rel.type, tableByCtor),
          joinColumn: jc?.name || null,
          joinTable: jt?.name || null,
          nullable: rel.options.nullable !== false,
          onDelete: rel.options.onDelete ? String(rel.options.onDelete) : null,
        };
      })
      .sort((a: SchemaIRPgRelation, b: SchemaIRPgRelation): number => {
        return a.propertyName.localeCompare(b.propertyName);
      });

    const indexes: Array<SchemaIRPgIndex> = ormIndices
      .map((idx: IndexMetadataArgs): SchemaIRPgIndex => {
        let cols: Array<string> = [];
        if (Array.isArray(idx.columns)) {
          cols = idx.columns.map((c: unknown): string => {
            return String(c);
          });
        } else if (idx.propertyName) {
          cols = [idx.propertyName];
        }
        return {
          name: idx.name || null,
          columns: cols,
          unique: Boolean(idx.unique),
          whereClause: idx.where || null,
          synchronize: idx.synchronize !== false,
        };
      })
      .sort((a: SchemaIRPgIndex, b: SchemaIRPgIndex): number => {
        const aKey: string = `${a.name || ""}:${a.columns.join(",")}`;
        const bKey: string = `${b.name || ""}:${b.columns.join(",")}`;
        return aKey.localeCompare(bKey);
      });

    const workflow:
      | { create?: boolean; read?: boolean; update?: boolean; delete?: boolean }
      | undefined = anyInst["enableWorkflowOn"] as
      | { create?: boolean; read?: boolean; update?: boolean; delete?: boolean }
      | undefined;

    const createBilling: unknown = anyInst["createBillingPlan"];
    const readBilling: unknown = anyInst["readBillingPlan"];
    const updateBilling: unknown = anyInst["updateBillingPlan"];
    const deleteBilling: unknown = anyInst["deleteBillingPlan"];
    const hasTableBilling: boolean = Boolean(
      createBilling || readBilling || updateBilling || deleteBilling,
    );

    const uniqueTogetherRaw: unknown = anyInst["uniqueColumnsTogether"];
    const uniqueColumnsTogether: Array<Array<string>> = Array.isArray(
      uniqueTogetherRaw,
    )
      ? uniqueTogetherRaw
          .map((entry: unknown): Array<string> => {
            if (
              entry &&
              typeof entry === "object" &&
              Array.isArray((entry as { columnNames?: unknown }).columnNames)
            ) {
              return (entry as { columnNames: Array<unknown> }).columnNames.map(
                (c: unknown): string => {
                  return String(c);
                },
              );
            }
            return [];
          })
          .filter((cols: Array<string>): boolean => {
            return cols.length > 0;
          })
      : [];

    const columns: Array<SchemaIRPgColumn> = Array.from(
      columnMap.values(),
    ).sort((a: SchemaIRPgColumn, b: SchemaIRPgColumn): number => {
      return a.name.localeCompare(b.name);
    });

    results.push({
      className: astMeta?.className || ModelCtor.name,
      sourceFile:
        astMeta?.sourceFile ||
        `packages/Common/Models/DatabaseModels/${ModelCtor.name}.ts`,
      tableName,
      singularName: instance.singularName || tableName,
      pluralName: instance.pluralName || tableName,
      crudApiPath: instance.crudApiPath
        ? instance.crudApiPath.toString()
        : null,
      tenantColumn: instance.tenantColumn || null,
      accessControlColumn: instance.accessControlColumn || null,
      isMultiTenantQueryAllowed: Boolean(instance.isMultiTenantRequestAllowed),
      allowUserQueryWithoutTenant: Boolean(
        anyInst["allowUserQueryWithoutTenant"],
      ),
      allowAccessIfSubscriptionIsUnpaid: Boolean(
        instance.allowAccessIfSubscriptionIsUnpaid,
      ),
      hasTimeOrderedIds: Boolean(anyInst["hasTimeOrderedIds"]),
      isOperationalResource: Boolean(anyInst["isOperationalResource"]),
      requiresEnterprise: Boolean(anyInst["requiresEnterprise"]),
      enableDocumentation: Boolean(instance.enableDocumentation),
      isMasterAdminApiDocs: Boolean(anyInst["isMasterAdminApiDocs"]),
      enableMcp: Boolean(anyInst["enableMCP"]),
      enableAuditLog: Boolean(anyInst["enableAuditLogOn"]),
      enableWorkflow: {
        create: Boolean(workflow?.create),
        read: Boolean(workflow?.read),
        update: Boolean(workflow?.update),
        delete: Boolean(workflow?.delete),
      },
      slugifyColumn: instance.slugifyColumn || null,
      saveSlugToColumn: instance.saveSlugToColumn || null,
      displayNameColumn: instance.getDisplayNameColumn(),
      canAccessIfCanReadOn:
        typeof anyInst["canAccessIfCanReadOn"] === "string"
          ? (anyInst["canAccessIfCanReadOn"] as string)
          : null,
      currentUserCanAccessColumnBy:
        typeof anyInst["currentUserCanAccessColumnBy"] === "string"
          ? (anyInst["currentUserCanAccessColumnBy"] as string)
          : null,
      uniqueColumnsTogether,
      decorators: astMeta?.decorators || [],
      tableAccessControl: {
        create: toStringList(instance.createRecordPermissions),
        read: toStringList(instance.readRecordPermissions),
        update: toStringList(instance.updateRecordPermissions),
        delete: toStringList(instance.deleteRecordPermissions),
      },
      tableBillingAccessControl: hasTableBilling
        ? {
            create: createBilling ? String(createBilling) : null,
            read: readBilling ? String(readBilling) : null,
            update: updateBilling ? String(updateBilling) : null,
            delete: deleteBilling ? String(deleteBilling) : null,
            readableBelowPlan: Boolean(anyInst["readableBelowPlan"]),
            deleteStaysGated: Boolean(anyInst["deleteStaysGated"]),
          }
        : null,
      primaryKeys: primaryKeys.sort(),
      columns,
      relations,
      indexes,
    });
  }

  return results.sort((a: SchemaIRPgModel, b: SchemaIRPgModel): number => {
    return a.tableName.localeCompare(b.tableName);
  });
}

function extractClickhouseModels(): Array<SchemaIRChModel> {
  /*
   * Dynamically read AnalyticsModels/Index.ts and all model files in the folder
   * so both exported (30) and internal (5) models are captured cleanly.
   */
  const indexModule: { default: Array<{ new (): AnalyticsBaseModel }> } =
    dynamicRequire(path.join(CH_MODELS_DIR, "Index.ts")) as {
      default: Array<{ new (): AnalyticsBaseModel }>;
    };
  const exportedSet: Set<unknown> = new Set(indexModule.default);

  const results: Array<SchemaIRChModel> = [];
  const entries: Array<string> = fs.readdirSync(CH_MODELS_DIR).sort();

  for (const entry of entries) {
    if (!entry.endsWith(".ts") || entry === "Index.ts") {
      continue;
    }
    const fullPath: string = path.join(CH_MODELS_DIR, entry);
    if (!fs.statSync(fullPath).isFile()) {
      continue;
    }

    const loaded: { default?: { new (): AnalyticsBaseModel } } = dynamicRequire(
      fullPath,
    ) as {
      default?: { new (): AnalyticsBaseModel };
    };
    const ModelCtor: { new (): AnalyticsBaseModel } | undefined =
      loaded.default;
    if (typeof ModelCtor !== "function") {
      continue;
    }
    const instance: AnalyticsBaseModel = new ModelCtor();
    const anyInst: Record<string, unknown> = instance as unknown as Record<
      string,
      unknown
    >;
    const rawCols: Array<Record<string, unknown>> =
      instance.getTableColumns() as unknown as Array<Record<string, unknown>>;

    const columns: Array<SchemaIRChColumn> = rawCols.map(
      (col: Record<string, unknown>): SchemaIRChColumn => {
        const colType: string = String(col["type"] || "Text");
        const required: boolean = Boolean(col["required"]);
        const isLowCardinality: boolean = Boolean(col["isLowCardinality"]);
        const aggDef: string | undefined =
          typeof col["aggregateFunctionDefinition"] === "string"
            ? (col["aggregateFunctionDefinition"] as string)
            : undefined;
        const simpleAgg: string | undefined =
          typeof col["simpleAggregateFunction"] === "string"
            ? (col["simpleAggregateFunction"] as string)
            : undefined;
        const rawCodec: unknown = col["codec"];
        const codec: string | null = rawCodec
          ? typeof rawCodec === "string"
            ? rawCodec
            : JSON.stringify(rawCodec)
          : null;
        const rawSkip: unknown = col["skipIndex"];
        const skipIndex: string | null =
          rawSkip && typeof rawSkip === "object"
            ? String((rawSkip as { name?: unknown }).name || "skip")
            : null;
        return {
          key: String(col["key"]),
          columnType: colType,
          clickhouseType: toClickhouseSqlType(
            colType,
            required,
            isLowCardinality,
            aggDef,
            simpleAgg,
          ),
          required,
          isTenantId: Boolean(col["isTenantId"]),
          isLowCardinality,
          codec,
          defaultExpression:
            typeof col["defaultExpression"] === "string"
              ? (col["defaultExpression"] as string)
              : null,
          skipIndex,
        };
      },
    );

    const rawProjections: unknown = anyInst["projections"];
    const projections: Array<string> = Array.isArray(rawProjections)
      ? rawProjections
          .map((p: unknown): string => {
            return p && typeof p === "object"
              ? String((p as { name?: unknown }).name || "")
              : "";
          })
          .filter(Boolean)
          .sort()
      : [];

    const rawMvs: unknown = anyInst["materializedViews"];
    const materializedViews: Array<string> = Array.isArray(rawMvs)
      ? rawMvs
          .map((m: unknown): string => {
            return m && typeof m === "object"
              ? String((m as { name?: unknown }).name || "")
              : "";
          })
          .filter(Boolean)
          .sort()
      : [];

    const acl:
      | {
          create?: Array<Permission>;
          read?: Array<Permission>;
          update?: Array<Permission>;
          delete?: Array<Permission>;
        }
      | undefined = anyInst["accessControl"] as
      | {
          create?: Array<Permission>;
          read?: Array<Permission>;
          update?: Array<Permission>;
          delete?: Array<Permission>;
        }
      | undefined;

    results.push({
      className: ModelCtor.name,
      sourceFile: path.relative(REPO_ROOT, fullPath).replace(/\\/g, "/"),
      tableName: instance.tableName,
      singularName: instance.singularName,
      pluralName: instance.pluralName,
      tableEngine: String(instance.tableEngine || "MergeTree"),
      crudApiPath: instance.crudApiPath
        ? instance.crudApiPath.toString()
        : null,
      partitionKey: String(anyInst["partitionKey"] || ""),
      primaryKeys: Array.isArray(anyInst["primaryKeys"])
        ? (anyInst["primaryKeys"] as Array<unknown>).map(
            (k: unknown): string => {
              return String(k);
            },
          )
        : [],
      sortKeys: Array.isArray(anyInst["sortKeys"])
        ? (anyInst["sortKeys"] as Array<unknown>).map((k: unknown): string => {
            return String(k);
          })
        : [],
      shardingKey:
        typeof anyInst["shardingKey"] === "string"
          ? (anyInst["shardingKey"] as string)
          : null,
      defaultSortColumn: String(anyInst["defaultSortColumn"] || "createdAt"),
      ttlExpression:
        typeof anyInst["ttlExpression"] === "string"
          ? (anyInst["ttlExpression"] as string)
          : null,
      tableSettings:
        typeof anyInst["tableSettings"] === "string"
          ? (anyInst["tableSettings"] as string)
          : null,
      enableDocumentation: Boolean(anyInst["enableDocumentation"]),
      enableMcp: Boolean(anyInst["enableMCP"]),
      isOperationalResource: Boolean(anyInst["isOperationalResource"]),
      isExported: exportedSet.has(ModelCtor),
      tableAccessControl: acl
        ? {
            create: toStringList(acl.create),
            read: toStringList(acl.read),
            update: toStringList(acl.update),
            delete: toStringList(acl.delete),
          }
        : null,
      columns,
      projections,
      materializedViews,
    });
  }

  return results.sort((a: SchemaIRChModel, b: SchemaIRChModel): number => {
    return a.tableName.localeCompare(b.tableName);
  });
}

export function extractSchemaIR(): SchemaIRDocument {
  const postgresModels: Array<SchemaIRPgModel> = extractPostgresModels();
  const clickhouseModels: Array<SchemaIRChModel> = extractClickhouseModels();

  const bodyForHash: string = JSON.stringify({
    postgresModels,
    clickhouseModels,
  });
  const sha256: string = crypto
    .createHash("sha256")
    .update(bodyForHash)
    .digest("hex");

  return {
    schemaVersion: 1,
    sha256,
    postgresCount: postgresModels.length,
    clickhouseCount: clickhouseModels.length,
    clickhouseExportedCount: clickhouseModels.filter(
      (m: SchemaIRChModel): boolean => {
        return m.isExported;
      },
    ).length,
    postgresModels,
    clickhouseModels,
  };
}

function main(): void {
  const outArgIndex: number = process.argv.indexOf("--out");
  const outPath: string =
    outArgIndex >= 0 && process.argv[outArgIndex + 1]
      ? path.resolve(process.argv[outArgIndex + 1] as string)
      : DEFAULT_SCHEMA_IR_PATH;

  const doc: SchemaIRDocument = extractSchemaIR();
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  const jsonText: string = `${JSON.stringify(doc)}\n`;
  if (outPath.endsWith(".gz")) {
    writeDeterministicGzip(outPath, jsonText);
  } else {
    fs.writeFileSync(outPath, `${JSON.stringify(doc, null, 2)}\n`, "utf8");
  }
  process.stdout.write(
    `Extracted Schema-IR -> ${outPath} (${doc.postgresCount} Postgres, ${doc.clickhouseCount} ClickHouse [${doc.clickhouseExportedCount} exported], sha256=${doc.sha256.slice(0, 12)})\n`,
  );
}

if (require.main === module) {
  main();
}
