import { beforeAll, describe, expect, test } from "@jest/globals";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import DatabaseBaseModel, {
  DatabaseBaseModelType,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OpenAPIUtil from "../../../Server/Utils/OpenAPI";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import { JSONObject } from "../../../Types/JSON";
import {
  getTerraformAttributes,
  TerraformAttributeDescriptor,
  TerraformValueKind,
} from "../../../Utils/DeveloperDocs/TerraformSchema";
import { OpenAPIParser } from "../../../../../Scripts/TerraformProvider/Core/OpenAPIParser";
import { ResourceGenerator } from "../../../../../Scripts/TerraformProvider/Core/ResourceGenerator";
import {
  TerraformAttribute,
  TerraformResource,
} from "../../../../../Scripts/TerraformProvider/Core/Types";

/*
 * DOWNTIME MONITOR STATUSES ON STATUS PAGES AND SLOS (#8939).
 *
 * StatusPage.downtimeMonitorStatuses and
 * ServiceLevelObjective.downtimeMonitorStatuses are ordinary optional settings
 * with a server default on create (all non-operational monitor statuses when
 * omitted). Marking them `computed: true` kept them out of OpenAPI create
 * and update schemas, MCP tools, workflow create/update field lists, and the
 * Terraform provider. Dropping `computed: true` exposes them everywhere while
 * keeping the Terraform attribute Optional+Computed (so leaving it out of a
 * configuration still accepts the server default with no plan diff).
 */

let spec: JSONObject;
let providerResources: Array<TerraformResource>;

function propertiesOf(schemaName: string): JSONObject {
  const schemas: JSONObject = (spec["components"] as JSONObject)[
    "schemas"
  ] as JSONObject;
  const schema: JSONObject | undefined = schemas[schemaName] as
    | JSONObject
    | undefined;

  expect(schema).toBeDefined();

  return ((schema as JSONObject)["properties"] || {}) as JSONObject;
}

function requiredOf(schemaName: string): Array<string> {
  const schemas: JSONObject = (spec["components"] as JSONObject)[
    "schemas"
  ] as JSONObject;

  return ((schemas[schemaName] as JSONObject)["required"] ||
    []) as Array<string>;
}

beforeAll(() => {
  spec = OpenAPIUtil.generateOpenAPISpec();

  const parser: OpenAPIParser = new OpenAPIParser();
  parser.setSpec(spec as never);
  providerResources = parser.getResources();
});

const MODELS: ReadonlyArray<{
  label: string;
  modelType: DatabaseBaseModelType;
  schemaPrefix: string;
  terraformResource: string;
}> = [
  {
    label: "StatusPage",
    modelType: StatusPage,
    schemaPrefix: "StatusPage",
    terraformResource: "status_page",
  },
  {
    label: "ServiceLevelObjective",
    modelType: ServiceLevelObjective,
    schemaPrefix: "ServiceLevelObjective",
    terraformResource: "service_level_objective",
  },
];

describe("downtimeMonitorStatuses on StatusPage and ServiceLevelObjective (#8939)", () => {
  test.each(MODELS)(
    "$label.downtimeMonitorStatuses is an optional default-valued setting, not computed",
    ({ modelType }: (typeof MODELS)[number]) => {
      const model: DatabaseBaseModel = new modelType();
      const metadata: TableColumnMetadata = model.getTableColumnMetadata(
        "downtimeMonitorStatuses",
      );

      expect(metadata.computed).toBeFalsy();
      expect(metadata.isDefaultValueColumn).toBe(true);
      expect(metadata.required).toBe(false);
      expect(metadata.type).toBe(TableColumnType.EntityArray);
    },
  );

  test.each(MODELS)(
    "$label OpenAPI create, update and read schemas include downtimeMonitorStatuses (optional)",
    ({ schemaPrefix }: (typeof MODELS)[number]) => {
      expect(propertiesOf(`${schemaPrefix}CreateSchema`)).toHaveProperty(
        "downtimeMonitorStatuses",
      );
      expect(propertiesOf(`${schemaPrefix}UpdateSchema`)).toHaveProperty(
        "downtimeMonitorStatuses",
      );
      expect(propertiesOf(`${schemaPrefix}ReadSchema`)).toHaveProperty(
        "downtimeMonitorStatuses",
      );

      expect(requiredOf(`${schemaPrefix}CreateSchema`)).not.toContain(
        "downtimeMonitorStatuses",
      );
      expect(requiredOf(`${schemaPrefix}UpdateSchema`)).not.toContain(
        "downtimeMonitorStatuses",
      );
    },
  );

  test.each(MODELS)(
    "$label Terraform resource exposes downtime_monitor_statuses as Optional+Computed set without RequiresReplace",
    ({ terraformResource }: (typeof MODELS)[number]) => {
      const resource: TerraformResource | undefined = providerResources.find(
        (item: TerraformResource): boolean => {
          return item.name === terraformResource;
        },
      );

      expect(resource).toBeDefined();

      const attr: TerraformAttribute | undefined =
        resource!.schema["downtime_monitor_statuses"];

      expect(attr).toBeDefined();
      expect(attr!.type).toBe("set");
      expect(attr!.required).toBe(false);
      expect(attr!.optional).toBe(true);
      expect(attr!.computed).toBe(true);
      expect(attr!.forceNew).toBe(false);

      expect(resource!.operationSchemas?.create).toHaveProperty(
        "downtime_monitor_statuses",
      );
      expect(resource!.operationSchemas?.update).toHaveProperty(
        "downtime_monitor_statuses",
      );

      // Generated Go schema flags keep it Optional+Computed (so UseStateForUnknown applies).
      expect(
        ResourceGenerator.getSchemaFlags("downtime_monitor_statuses", attr!),
      ).toEqual({
        required: false,
        optional: true,
        computed: true,
      });
    },
  );

  test.each(MODELS)(
    "$label dashboard Terraform schema exposes downtime_monitor_statuses as an editable IdSet",
    ({ modelType }: (typeof MODELS)[number]) => {
      const descriptor: TerraformAttributeDescriptor | undefined =
        getTerraformAttributes(modelType).find(
          (item: TerraformAttributeDescriptor): boolean => {
            return item.columnName === "downtimeMonitorStatuses";
          },
        );

      expect(descriptor).toBeDefined();
      expect(descriptor!.attributeName).toBe("downtime_monitor_statuses");
      expect(descriptor!.kind).toBe(TerraformValueKind.IdSet);
      expect(descriptor!.inCreateSchema).toBe(true);
      expect(descriptor!.inUpdateSchema).toBe(true);
      expect(descriptor!.isRequired).toBe(false);
      expect(descriptor!.isServerManaged).toBe(false);
    },
  );
});
