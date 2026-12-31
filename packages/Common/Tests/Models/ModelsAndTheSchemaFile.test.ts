import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import AnalyticsBaseModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsModels from "../../Models/AnalyticsModels/Index";
import AllModelTypes from "../../Models/DatabaseModels/Index";
import DatabaseBaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  ColumnAccessControl,
  TableAccessControl,
} from "../../Types/BaseDatabase/AccessControl";
import EnableWorkflowOn from "../../Types/BaseDatabase/EnableWorkflowOn";
import TableBillingAccessControl from "../../Types/BaseDatabase/TableBillingAccessControl";
import { getColumnAccessControlForAllColumns } from "../../Types/Database/AccessControl/ColumnAccessControl";
import {
  getTableColumns,
  TableColumnMetadata,
} from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import Dictionary from "../../Types/Dictionary";
import Permission from "../../Types/Permission";

/*
 * THE MODELS AND THE SERVER'S SCHEMA SAY THE SAME OF EVERY TABLE AND FIELD.
 *
 * The Dashboard reads from the models which columns a table has, what they
 * are called and hold, which values they take and who may read and change
 * them. The API reference, the OpenAPI spec, the Terraform and Crossplane
 * providers, the MCP server and the server itself read it from
 * rust/schema-ir/ (postgres/<Model>.json and clickhouse/<Model>.json). The two
 * are written apart. So a column that one of them renames alone is a field that
 * the Dashboard sends and the server refuses, and a sentence corrected in a
 * model alone goes on telling whoever uses the API what was true before.
 *
 * Edit the model's JSON file directly under rust/schema-ir/, then validate and
 * regenerate derived artifacts:
 *
 *   cargo run --bin oneuptime -- generate schema-validate
 *   cargo run --bin oneuptime -- generate all
 */
const SCHEMA_DIR: string = path.resolve(
  __dirname,
  "../../../../rust/schema-ir",
);

// What is said of a table, a column or a relation, by the name it has in the file.
type Said = Record<string, unknown>;

// All that is said: of the table "Monitor" and of its field "Monitor.name".
type Schema = Map<string, Said>;

interface SchemaTable extends Said {
  // The model's class.
  className: string;
  columns: Array<SchemaField>;
  relations?: Array<SchemaField>;
  tableAccessControl: TableAccessControl | null;
  tableBillingAccessControl?: TableBillingAccessControl | null;
  enableWorkflow?: EnableWorkflowOn | null;
  // Not so for the ClickHouse tables that only the server uses.
  isExported?: boolean;
}

interface SchemaField extends Said {
  // A PostgreSQL column's name, a ClickHouse column's, a relation's.
  name?: string;
  key?: string;
  propertyName?: string;
  accessControl: ColumnAccessControl | null;
}

// Who may do what. The models name some roles twice, and in any order.
function whoMay(access: Partial<TableAccessControl> | null | undefined): Said {
  const roles: (list: Array<Permission> | undefined) => Array<Permission> = (
    list: Array<Permission> | undefined,
  ): Array<Permission> => {
    return [...new Set(list || [])].sort();
  };

  return {
    create: roles(access?.create),
    read: roles(access?.read),
    update: roles(access?.update),
    delete: roles(access?.delete),
  };
}

interface BillingPlanShape {
  create?: string | null | undefined;
  read?: string | null | undefined;
  update?: string | null | undefined;
  delete?: string | null | undefined;
  readableBelowPlan?: boolean | undefined;
  deleteStaysGated?: boolean | undefined;
}

function billingPlanOf(
  billing: BillingPlanShape | null | undefined,
): Said | null {
  if (!billing) {
    return null;
  }

  return {
    create: billing.create || null,
    read: billing.read || null,
    update: billing.update || null,
    delete: billing.delete || null,
    readableBelowPlan: Boolean(billing.readableBelowPlan),
    deleteStaysGated: Boolean(billing.deleteStaysGated),
  };
}

function workflowFlagsOf(flags: EnableWorkflowOn | null | undefined): Said {
  return {
    create: Boolean(flags?.create),
    read: Boolean(flags?.read),
    update: Boolean(flags?.update),
    delete: Boolean(flags?.delete),
  };
}

function readSchemaModels(
  subDir: "postgres" | "clickhouse",
): Array<SchemaTable> {
  const dir: string = path.join(SCHEMA_DIR, subDir);
  return fs
    .readdirSync(dir)
    .filter((name: string): boolean => {
      return name.endsWith(".json");
    })
    .sort()
    .map((name: string): SchemaTable => {
      return JSON.parse(fs.readFileSync(path.join(dir, name), "utf8"));
    });
}

function saidByTheFile(): Schema {
  const postgresModels: Array<SchemaTable> = readSchemaModels("postgres");
  const clickhouseModels: Array<SchemaTable> = readSchemaModels("clickhouse");
  const schema: Schema = new Map();

  for (const table of [...postgresModels, ...clickhouseModels]) {
    if (table.isExported === false) {
      continue;
    }

    schema.set(table.className, {
      ...table,
      tableBillingAccessControl: billingPlanOf(table.tableBillingAccessControl),
      enableWorkflow: workflowFlagsOf(table.enableWorkflow),
      ...whoMay(table.tableAccessControl),
    });

    for (const field of [...table.columns, ...(table.relations || [])]) {
      schema.set(
        `${table.className}.${field.name || field.key || field.propertyName}`,
        { ...field, ...whoMay(field.accessControl) },
      );
    }
  }

  return schema;
}

function saidOfColumn(column: TableColumnMetadata): Said {
  return {
    title: column.title || null,
    description: column.description || null,
    // An enum may give one value two names.
    allowedValues: column.allowedValues
      ? [...new Set(column.allowedValues)]
      : null,
    columnType: column.type,
    required: Boolean(column.required),
    computed: Boolean(column.computed),
    secret: Boolean(column.secret),
    encrypted: Boolean(column.encrypted),
    hashed: Boolean(column.hashed),
    shownOnce: Boolean(column.shownOnce),
    serverOwned: column.serverOwned || null,
  };
}

function saidOfRelation(relation: TableColumnMetadata): Said {
  return {
    title: relation.title || null,
    description: relation.description || null,
    relationType:
      relation.type === TableColumnType.EntityArray
        ? "many-to-many"
        : "many-to-one",
    targetTable: relation.modelType ? new relation.modelType().tableName : null,
    joinColumn: relation.manyToOneRelationColumn || null,
  };
}

function saidByTheModels(): Schema {
  const schema: Schema = new Map();

  for (const modelType of AllModelTypes) {
    const model: DatabaseBaseModel = new modelType() as DatabaseBaseModel;
    const fields: Dictionary<TableColumnMetadata> = getTableColumns(model);
    const access: Dictionary<ColumnAccessControl> =
      getColumnAccessControlForAllColumns(model);

    const hasBillingPlan: boolean = Boolean(
      model.createBillingPlan ||
        model.readBillingPlan ||
        model.updateBillingPlan ||
        model.deleteBillingPlan ||
        model.readableBelowPlan ||
        model.deleteStaysGated,
    );

    schema.set(modelType.name, {
      tableName: model.tableName,
      crudApiPath: model.crudApiPath?.toString() || null,
      singularName: model.singularName || null,
      pluralName: model.pluralName || null,
      tableDescription: model.tableDescription || null,
      tableBillingAccessControl: hasBillingPlan
        ? billingPlanOf({
            create: model.createBillingPlan,
            read: model.readBillingPlan,
            update: model.updateBillingPlan,
            delete: model.deleteBillingPlan,
            readableBelowPlan: model.readableBelowPlan,
            deleteStaysGated: model.deleteStaysGated,
          })
        : null,
      enableWorkflow: workflowFlagsOf(model.enableWorkflowOn),
      canAccessIfCanReadOn: model.canAccessIfCanReadOn || null,
      tenantColumn: model.getTenantColumn() || null,
      currentUserCanAccessColumnBy: model.getUserColumn() || null,
      ...whoMay({
        create: model.getCreatePermissions(),
        read: model.getReadPermissions(),
        update: model.getUpdatePermissions(),
        delete: model.getDeletePermissions(),
      }),
    });

    for (const [name, field] of Object.entries(fields)) {
      const isRelation: boolean =
        field.type === TableColumnType.Entity ||
        field.type === TableColumnType.EntityArray;

      schema.set(`${modelType.name}.${name}`, {
        ...(isRelation ? saidOfRelation(field) : saidOfColumn(field)),
        ...whoMay(access[name]),
      });
    }
  }

  for (const modelType of AnalyticsModels) {
    const model: AnalyticsBaseModel = new modelType();

    schema.set(modelType.name, {
      tableName: model.tableName,
      crudApiPath: model.crudApiPath?.toString() || null,
      tableBillingAccessControl: billingPlanOf(model.tableBillingAccessControl),
      ...whoMay(model.accessControl),
    });

    for (const column of model.tableColumns) {
      schema.set(`${modelType.name}.${column.key}`, {
        columnType: column.type,
        required: column.required,
        ...whoMay(column.accessControl),
      });
    }
  }

  return schema;
}

/*
 * What `one` says, as a difference shows it: of a list, only what `other`
 * lacks. Nothing on both sides is the same list in another order.
 */
function shown(one: unknown, other: unknown): string {
  return JSON.stringify(
    Array.isArray(one) && Array.isArray(other)
      ? one.filter((entry: unknown): boolean => {
          return !other.includes(entry);
        })
      : one ?? null,
  );
}

// What the two say differently, each as one line.
function differences(models: Schema, file: Schema): Array<string> {
  const names: Set<string> = new Set([...models.keys(), ...file.keys()]);

  return [...names].flatMap((name: string): Array<string> => {
    const model: Said | undefined = models.get(name);
    const inFile: Said | undefined = file.get(name);

    if (!model || !inFile) {
      return [`${name} is in the ${model ? "models" : "schema file"} alone`];
    }

    return Object.keys(model)
      .filter((what: string): boolean => {
        return (
          JSON.stringify(model[what]) !== JSON.stringify(inFile[what] ?? null)
        );
      })
      .map((what: string): string => {
        return `${name} ${what}: the model says ${shown(model[what], inFile[what])}, the schema file ${shown(inFile[what], model[what])}`;
      });
  });
}

/*
 * The one thing they say differently, on purpose. Visitors subscribe through a
 * status page's own route, so the API lets nobody but the project's people
 * make a subscriber, and the schema file has no Public. The page's form is
 * drawn from the model, which shows a visitor only the fields it lets the
 * public fill in.
 */
const VISITORS_SUBSCRIBE_ON_THE_PAGE: RegExp =
  /^StatusPageSubscriber(?:\.\w+)? create: the model says \["Public"\], the schema file \[\]$/;

describe("The models and the server's schema", () => {
  const models: Schema = saidByTheModels();
  const file: Schema = saidByTheFile();

  test("say the same of every table, column and relation", () => {
    expect(
      differences(models, file).filter((difference: string): boolean => {
        return !VISITORS_SUBSCRIBE_ON_THE_PAGE.test(difference);
      }),
    ).toEqual([]);
  });

  test("a mistake of any kind in one of them is told by its name", () => {
    const wrong: Schema = new Map(file);
    const change: (name: string, said: Said) => void = (
      name: string,
      said: Said,
    ): void => {
      wrong.set(name, { ...file.get(name), ...said });
    };

    wrong.delete("Label.color");
    wrong.delete("Log.traceId");
    wrong.set("Label.shade", {});
    wrong.set("Note", {});
    change("Label", { crudApiPath: "/labels", tenantColumn: "teamId" });
    change("Incident", {
      enableWorkflow: { create: false, read: true, update: true, delete: true },
    });
    change("IncidentInternalNote", { canAccessIfCanReadOn: "alert" });
    change("UserEmail", { currentUserCanAccessColumnBy: "ownerUserId" });
    change("ApiKey", {
      tableBillingAccessControl: {
        create: "Enterprise",
        read: "Growth",
        update: "Growth",
        delete: "Growth",
        readableBelowPlan: true,
        deleteStaysGated: false,
      },
    });
    change("Label.name", { columnType: "Long Text" });
    change("Label.description", { required: true });
    change("Log.body", { columnType: "JSON" });
    change("Monitor.labels", { targetTable: "Team", title: "Teams" });
    change("Monitor.hosts", { relationType: "many-to-one" });
    change("Monitor.currentMonitorStatus", { joinColumn: "statusId" });
    change("ApiKey.apiKey", {
      shownOnce: false,
      // The model: EditProjectApiKey, ProjectAdmin and ProjectOwner.
      update: ["EditProjectApiKey", "ProjectOwner", "Viewer"],
    });

    // What they say differently as it is, the test above tells.
    const known: Array<string> = differences(models, file);
    const found: Array<string> = differences(models, wrong).filter(
      (line: string): boolean => {
        return !known.includes(line);
      },
    );

    expect(found.sort()).toEqual([
      'ApiKey tableBillingAccessControl: the model says {"create":"Growth","read":"Growth","update":"Growth","delete":"Growth","readableBelowPlan":true,"deleteStaysGated":false}, the schema file {"create":"Enterprise","read":"Growth","update":"Growth","delete":"Growth","readableBelowPlan":true,"deleteStaysGated":false}',
      "ApiKey.apiKey shownOnce: the model says true, the schema file false",
      'ApiKey.apiKey update: the model says ["ProjectAdmin"], the schema file ["Viewer"]',
      'Incident enableWorkflow: the model says {"create":true,"read":true,"update":true,"delete":true}, the schema file {"create":false,"read":true,"update":true,"delete":true}',
      'IncidentInternalNote canAccessIfCanReadOn: the model says "incident", the schema file "alert"',
      'Label crudApiPath: the model says "/label", the schema file "/labels"',
      'Label tenantColumn: the model says "projectId", the schema file "teamId"',
      "Label.color is in the models alone",
      "Label.description required: the model says false, the schema file true",
      'Label.name columnType: the model says "Text", the schema file "Long Text"',
      "Label.shade is in the schema file alone",
      'Log.body columnType: the model says "Text", the schema file "JSON"',
      "Log.traceId is in the models alone",
      'Monitor.currentMonitorStatus joinColumn: the model says "currentMonitorStatusId", the schema file "statusId"',
      'Monitor.hosts relationType: the model says "many-to-many", the schema file "many-to-one"',
      'Monitor.labels targetTable: the model says "Label", the schema file "Team"',
      'Monitor.labels title: the model says "Labels", the schema file "Teams"',
      "Note is in the schema file alone",
      'UserEmail currentUserCanAccessColumnBy: the model says "userId", the schema file "ownerUserId"',
    ]);
  });
});
