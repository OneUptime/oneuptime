import fs from "fs";
import os from "os";
import path from "path";
import { OpenAPIParser } from "../Core/OpenAPIParser";
import { ResourceGenerator } from "../Core/ResourceGenerator";
import { DataSourceGenerator } from "../Core/DataSourceGenerator";
import { DocumentationGenerator } from "../Core/DocumentationGenerator";
import { providerGoFilePath } from "../Core/ProviderShards";
import { OpenAPISpec, TerraformResource } from "../Core/Types";
import { buildFixtureSpec } from "./Fixtures";

/*
 * WHAT ONEUPTIME REWRITES AS A RECORD RUNS (#12470).
 *
 * An Incoming Request monitor's latest request - when it was checked, its
 * evaluation summary, its metadata - the time its heartbeat was last
 * checked, and when the row was last written at all: OneUptime moves each
 * of them all day, with nobody changing the monitor. The provider kept them
 * in the resource's state, so every refresh moved them, and `tofu plan`
 * after a refresh, `plan -refresh-only` and every drift-detection pipeline
 * reported OneUptime's own activity as drift.
 *
 * The spec marks such a column x-oneuptime-volatile (Common's
 * TableColumnMetadata.volatile). A resource leaves a read-only one out: not
 * in its schema, never selected by a read, never in state, never in its
 * reference. Its data source reads it still. A column a configuration
 * writes stays whatever the spec says of it: a configuration's value is
 * never left out.
 */

const CONFIG: any = {
  providerName: "oneuptime",
  providerVersion: "18.3.0",
  goModuleName: "github.com/oneuptime/terraform-provider-oneuptime",
};

const DATE_TIME: any = {
  type: "object",
  "x-oneuptime-type": "DateTime",
  properties: {
    _type: { type: "string", enum: ["DateTime"] },
    value: { type: "string", format: "date-time" },
  },
};

/*
 * The fixture spec, its Monitor model given what OneUptime rewrites as the
 * monitor runs - the latest request, a heartbeat time, updatedAt by the
 * shared schema every model refers to, as the real spec gives it - and a
 * writable column the spec calls volatile, which stays.
 */
function buildSpec(
  options: { marked: boolean } = { marked: true },
): OpenAPISpec {
  const spec: any = buildFixtureSpec();
  const volatile: Record<string, unknown> = options.marked
    ? { "x-oneuptime-volatile": true }
    : {};
  const schemas: any = spec.components.schemas;

  schemas["UpdatedAt"] = {
    ...DATE_TIME,
    description: "Date and Time when the object was updated.",
    readOnly: true,
    ...volatile,
  };

  const model: any = schemas["Monitor"];
  model.properties = {
    ...model.properties,
    incomingMonitorRequest: {
      type: "object",
      description:
        "The latest request this monitor received, as its logs keep it.",
      readOnly: true,
      ...volatile,
    },
    incomingRequestMonitorHeartbeatCheckedAt: {
      ...DATE_TIME,
      description: "When was the last time we checked the heartbeat?",
      readOnly: true,
      ...volatile,
    },
    updatedAt: { $ref: "#/components/schemas/UpdatedAt" },
    // A configuration writes it: the spec calling it volatile is no reason to drop it.
    priority: {
      ...model.properties.priority,
      ...volatile,
    },
  };

  for (const name of ["MonitorCreateSchema", "MonitorUpdateSchema"]) {
    if (schemas[name]?.properties) {
      schemas[name].properties.priority = {
        type: "number",
        description: "Sort priority",
        ...volatile,
      };
    }
  }

  return spec as OpenAPISpec;
}

function monitorOf(parser: OpenAPIParser): TerraformResource {
  const found: TerraformResource | undefined = parser
    .getResources()
    .find((resource: TerraformResource): boolean => {
      return resource.name === "monitor";
    });
  if (!found) {
    throw new Error("no monitor resource");
  }
  return found;
}

function parse(options?: { marked: boolean }): OpenAPIParser {
  const parser: OpenAPIParser = new OpenAPIParser();
  parser.setSpec(buildSpec(options));
  return parser;
}

const VOLATILE_ATTRIBUTES: Array<string> = [
  "incoming_monitor_request",
  "incoming_request_monitor_heartbeat_checked_at",
  "updated_at",
];

let outputDir: string;
let resourceGo: string;
let unmarkedResourceGo: string;
let dataSourceGo: string;
let resourceDocs: string;
let dataSourceDocs: string;

async function generateResource(
  dir: string,
  spec: OpenAPISpec,
): Promise<string> {
  await new ResourceGenerator(
    { ...CONFIG, outputDir: dir },
    spec,
  ).generateResources();
  return fs.readFileSync(
    path.join(dir, providerGoFilePath("resource_monitor.go")),
    "utf-8",
  );
}

beforeAll(async () => {
  outputDir = fs.mkdtempSync(path.join(os.tmpdir(), "tfgen-volatile-"));

  resourceGo = await generateResource(
    path.join(outputDir, "marked"),
    buildSpec(),
  );
  unmarkedResourceGo = await generateResource(
    path.join(outputDir, "unmarked"),
    buildSpec({ marked: false }),
  );

  const dataSourceDir: string = path.join(outputDir, "data-sources");
  await new DataSourceGenerator(
    { ...CONFIG, outputDir: dataSourceDir },
    buildSpec(),
  ).generateDataSources();
  dataSourceGo = fs.readFileSync(
    path.join(dataSourceDir, providerGoFilePath("data_source_monitor.go")),
    "utf-8",
  );

  const docsDir: string = path.join(outputDir, "docs");
  await new DocumentationGenerator(
    { ...CONFIG, outputDir: docsDir },
    buildSpec(),
  ).generateDocumentation();
  resourceDocs = fs.readFileSync(
    path.join(docsDir, "docs/resources/monitor.md"),
    "utf-8",
  );
  dataSourceDocs = fs.readFileSync(
    path.join(docsDir, "docs/data-sources/monitor.md"),
    "utf-8",
  );
});

afterAll(() => {
  fs.rmSync(outputDir, { recursive: true, force: true });
});

describe("the parser", () => {
  test("reads x-oneuptime-volatile: true, and nothing else, as volatile", () => {
    expect(
      OpenAPIParser.isVolatile({
        type: "string",
        volatile: true,
      }),
    ).toBe(true);
    expect(OpenAPIParser.isVolatile({ type: "string" })).toBe(false);
    expect(OpenAPIParser.isVolatile(undefined)).toBe(false);

    for (const said of ["true", 1, "yes", null, false]) {
      const spec: any = buildSpec();
      spec.components.schemas["Monitor"].properties.incomingMonitorRequest[
        "x-oneuptime-volatile"
      ] = said;
      const parser: OpenAPIParser = new OpenAPIParser();
      parser.setSpec(spec);

      expect({
        said,
        kept: Boolean(monitorOf(parser).schema["incoming_monitor_request"]),
      }).toEqual({ said, kept: true });
    }
  });

  test("a resource leaves out every read-only attribute OneUptime rewrites as the record runs", () => {
    const monitor: TerraformResource = monitorOf(parse());

    for (const name of VOLATILE_ATTRIBUTES) {
      expect({ name, inResource: Boolean(monitor.schema[name]) }).toEqual({
        name,
        inResource: false,
      });
    }
  });

  test("it keeps the read-only attributes that stay put: id, when the record was created, a server token", () => {
    const monitor: TerraformResource = monitorOf(parse());

    for (const name of ["id", "created_at", "server_token", "probe_report"]) {
      expect({ name, computed: monitor.schema[name]?.computed }).toEqual({
        name,
        computed: true,
      });
    }
  });

  test("it keeps an attribute a configuration writes, whatever the spec says of it", () => {
    const monitor: TerraformResource = monitorOf(parse());

    expect(monitor.schema["priority"]).toBeDefined();
    expect(monitor.schema["priority"]!.optional).toBe(true);
    expect(monitor.operationSchemas?.create?.["priority"]).toBeDefined();
    expect(monitor.operationSchemas?.update?.["priority"]).toBeDefined();
  });

  test("it keeps the configuration's attributes as they were", () => {
    const marked: TerraformResource = monitorOf(parse());
    const unmarked: TerraformResource = monitorOf(parse({ marked: false }));
    const withoutVolatile: Array<string> = Object.keys(unmarked.schema)
      .filter((name: string): boolean => {
        return !VOLATILE_ATTRIBUTES.includes(name);
      })
      .sort();

    expect(Object.keys(marked.schema).sort()).toEqual(withoutVolatile);
    for (const name of withoutVolatile) {
      // The writable priority is marked too, and kept: the mark aside, the same.
      const markedAttribute: any = { ...(marked.schema[name] as any) };
      delete markedAttribute.volatile;
      expect({ name, ...markedAttribute }).toEqual({
        name,
        ...(unmarked.schema[name] as any),
      });
    }
  });

  test("a spec that does not mark them keeps them in the resource, read only, as before", () => {
    const monitor: TerraformResource = monitorOf(parse({ marked: false }));

    for (const name of VOLATILE_ATTRIBUTES) {
      expect({ name, computed: monitor.schema[name]?.computed }).toEqual({
        name,
        computed: true,
      });
    }
  });

  test("the data source reads them still", () => {
    const parser: OpenAPIParser = parse();
    const dataSource: any = parser
      .getDataSources()
      .find((candidate: any): boolean => {
        return candidate.name === "monitor";
      });

    expect(dataSource).toBeDefined();
    for (const name of VOLATILE_ATTRIBUTES) {
      expect({ name, inDataSource: Boolean(dataSource.schema[name]) }).toEqual({
        name,
        inDataSource: true,
      });
    }
  });
});

describe("the generated resource", () => {
  test("has no attribute for what OneUptime rewrites, so no refresh moves its state", () => {
    for (const name of VOLATILE_ATTRIBUTES) {
      expect(resourceGo).not.toContain(`"${name}": schema.`);
      expect(resourceGo).not.toContain(`path.Root("${name}")`);
    }
    // The configuration's attributes are all there.
    expect(resourceGo).toContain(`"name": schema.`);
    expect(resourceGo).toContain(`"priority": schema.`);
    expect(resourceGo).toContain(`"created_at": schema.`);
  });

  test("never asks a read for it, so a monitor's latest request never reaches state", () => {
    for (const apiName of [
      "incomingMonitorRequest",
      "incomingRequestMonitorHeartbeatCheckedAt",
      "updatedAt",
    ]) {
      expect(resourceGo).not.toContain(`"${apiName}": true`);
      expect(resourceGo).not.toContain(`dataMap["${apiName}"]`);
    }
    expect(resourceGo).toContain(`"createdAt": true`);
  });

  test("without the mark, the resource kept them: the drift #12470 reports", () => {
    expect(unmarkedResourceGo).toContain(`"incoming_monitor_request": schema.`);
    expect(unmarkedResourceGo).toContain(`"updated_at": schema.`);
    expect(unmarkedResourceGo).toContain(`"incomingMonitorRequest": true`);
    expect(unmarkedResourceGo).toContain(`dataMap["incomingMonitorRequest"]`);
    expect(unmarkedResourceGo).toContain(`dataMap["updatedAt"]`);
  });
});

describe("the generated data source", () => {
  test("reads what OneUptime rewrites, for a configuration that wants it", () => {
    for (const name of VOLATILE_ATTRIBUTES) {
      expect(dataSourceGo).toContain(`"${name}": schema.`);
    }
  });
});

describe("the reference", () => {
  test("the resource's page lists none of them, the data source's lists each", () => {
    for (const name of VOLATILE_ATTRIBUTES) {
      expect(resourceDocs).not.toContain(`\`${name}\``);
      expect(dataSourceDocs).toContain(`\`${name}\``);
    }
    expect(resourceDocs).toContain("`created_at`");
  });
});
