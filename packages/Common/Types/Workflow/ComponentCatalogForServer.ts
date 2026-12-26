import Entities, {
  getModelTypeByName,
} from "../../Models/DatabaseModels/Index";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { ColumnAccessControl } from "../BaseDatabase/AccessControl";
import { TableColumnMetadata, getTableColumns } from "../Database/TableColumn";
import TableColumnType from "../Database/TableColumnType";
import Dictionary from "../Dictionary";
import ComponentMetadata, {
  Argument,
  ArgumentChoice,
  ArgumentNotRequiredWhen,
  ArgumentShownWhen,
  Port,
  ReturnValue,
} from "./Component";
import BuiltInComponents from "./Components";
import BaseModelComponentFactory from "./Components/BaseModel";
import { getLinkedRecordColumn } from "./LinkedRecord";
import { isSystemColumnId } from "./SystemColumns";

/*
 * THE BUILDER'S COMPONENTS, AS THE SERVER READS THEM.
 *
 * Ask AI builds a workflow from a draft on the server
 * (rust/crates/ou-workflow/src/builder): it finds the steps a workflow can be
 * made of, checks a draft's settings and connections against them, lays the
 * steps out and runs the Builder's own checks, as the Builder does here. The
 * components are written in TypeScript, for the Builder, so the server keeps
 * a copy of what it reads of them:
 *
 *   node Scripts/RustCodegen/GenerateWorkflowComponentCatalog.js
 *
 * writes rust/crates/ou-workflow/src/builder/components.json.gz from this
 * module, and Tests/Types/Workflow/ComponentCatalogForServer.test.ts fails
 * while the copy is not what this module gives. Run it after changing a
 * component, or a model's columns or workflow switch.
 *
 * Pure: no database, no React.
 */

// The columns of a record a step lists at most (Ask AI's find_workflow_components).
const MAX_RECORD_COLUMNS: number = 80;

export interface ServerCatalogArgument {
  id: string;
  name: string;
  type: string;
  required: boolean;
  description: string;
  placeholder?: string | undefined;
  choices?: Array<{ value: string }> | undefined;
  linkedTable?: string | undefined;
  shownWhen?: ArgumentShownWhen | undefined;
  notRequiredWhen?: ArgumentNotRequiredWhen | undefined;
}

export interface ServerCatalogPort {
  id: string;
  title: string;
  description: string;
}

export interface ServerCatalogComponent {
  id: string;
  title: string;
  category: string;
  description: string;
  componentType: string;
  tableName?: string | undefined;
  arguments: Array<ServerCatalogArgument>;
  returnValues: Array<{ id: string; name: string; type: string }>;
  outPorts: Array<ServerCatalogPort>;
}

export interface ComponentCatalogForServer {
  // The built-in steps, then each model's record steps and triggers.
  components: Array<ServerCatalogComponent>;
  /*
   * The columns a record step of each table can be given, as Ask AI lists
   * them, each in a few words: "title: Text, required", "labels: takes the
   * ID of a Label".
   */
  recordColumns: Dictionary<Array<string>>;
}

type ToServerArgumentFunction = (argument: Argument) => ServerCatalogArgument;

const toServerArgument: ToServerArgumentFunction = (
  argument: Argument,
): ServerCatalogArgument => {
  return {
    id: argument.id,
    name: argument.name,
    type: argument.type,
    required: argument.required,
    description: argument.description,
    ...(argument.placeholder ? { placeholder: argument.placeholder } : {}),
    ...(argument.choices
      ? {
          choices: argument.choices.map(
            (choice: ArgumentChoice): { value: string } => {
              return { value: choice.value };
            },
          ),
        }
      : {}),
    ...(argument.linkedTable ? { linkedTable: argument.linkedTable } : {}),
    ...(argument.shownWhen ? { shownWhen: argument.shownWhen } : {}),
    ...(argument.notRequiredWhen
      ? { notRequiredWhen: argument.notRequiredWhen }
      : {}),
  };
};

type ToServerComponentFunction = (
  component: ComponentMetadata,
) => ServerCatalogComponent;

const toServerComponent: ToServerComponentFunction = (
  component: ComponentMetadata,
): ServerCatalogComponent => {
  return {
    id: component.id,
    title: component.title,
    category: component.category || "",
    description: component.description || "",
    componentType: component.componentType,
    ...(component.tableName ? { tableName: component.tableName } : {}),
    arguments: (component.arguments || []).map(toServerArgument),
    returnValues: (component.returnValues || []).map(
      (value: ReturnValue): { id: string; name: string; type: string } => {
        return { id: value.id, name: value.name, type: value.type };
      },
    ),
    outPorts: (component.outPorts || []).map(
      (port: Port): ServerCatalogPort => {
        return {
          id: port.id,
          title: port.title,
          description: port.description,
        };
      },
    ),
  };
};

type DescribeRecordColumnsFunction = (tableName: string) => Array<string>;

/*
 * The columns a step of this table's record can be given, as the editor
 * lists them (Node's WorkflowBuilderTools.describeRecordColumns): what a
 * person may create or change, the project's own column left out, as the
 * run fills it in, and a relation by its own ID column unless it lists
 * records.
 */
export const describeRecordColumns: DescribeRecordColumnsFunction = (
  tableName: string,
): Array<string> => {
  const modelType: { new (): BaseModel } | null = getModelTypeByName(tableName);

  if (!modelType) {
    return [];
  }

  const model: BaseModel = new modelType();
  const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
  const tenantColumn: string | null = model.getTenantColumn();
  const rows: Array<string> = [];

  for (const columnId of Object.keys(columns)) {
    if (
      rows.length >= MAX_RECORD_COLUMNS ||
      isSystemColumnId(columnId) ||
      columnId === tenantColumn ||
      (tenantColumn &&
        columns[columnId]!.manyToOneRelationColumn === tenantColumn)
    ) {
      continue;
    }

    const column: TableColumnMetadata = columns[columnId]!;
    const access: ColumnAccessControl | null =
      model.getColumnAccessControlFor(columnId);

    if (!access || (access.create.length === 0 && access.update.length === 0)) {
      continue;
    }

    const linksTo: string | undefined = getLinkedRecordColumn(
      model,
      columnId,
    )?.tableName;

    if (
      !linksTo &&
      (column.type === TableColumnType.Entity ||
        column.type === TableColumnType.EntityArray)
    ) {
      continue;
    }

    rows.push(
      `${columnId}: ${linksTo ? `takes the ID of a ${linksTo}` : column.type}${column.required ? ", required" : ""}`,
    );
  }

  return rows;
};

type GetComponentCatalogForServerFunction = () => ComponentCatalogForServer;

// Everything a workflow can be made of, as the server reads it.
export const getComponentCatalogForServer: GetComponentCatalogForServerFunction =
  (): ComponentCatalogForServer => {
    // By id, as Ask AI's catalog kept them: a later one of an id replaces it.
    const catalog: Map<string, ServerCatalogComponent> = new Map<
      string,
      ServerCatalogComponent
    >();

    for (const component of BuiltInComponents) {
      catalog.set(component.id, toServerComponent(component));
    }

    for (const model of Entities) {
      for (const component of BaseModelComponentFactory.getComponents(
        new model(),
      )) {
        catalog.set(component.id, toServerComponent(component));
      }
    }

    const components: Array<ServerCatalogComponent> = Array.from(
      catalog.values(),
    );
    const recordColumns: Dictionary<Array<string>> = {};

    for (const component of components) {
      if (component.tableName && !recordColumns[component.tableName]) {
        recordColumns[component.tableName] = describeRecordColumns(
          component.tableName,
        );
      }
    }

    return { components: components, recordColumns: recordColumns };
  };

export default getComponentCatalogForServer;
