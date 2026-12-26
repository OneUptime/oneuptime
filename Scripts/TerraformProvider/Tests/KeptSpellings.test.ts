import fs from "fs";
import os from "os";
import path from "path";
import { getSpellingKind } from "../Core/KeptSpellings";
import { OpenAPIParser } from "../Core/OpenAPIParser";
import { providerGoFilePath } from "../Core/ProviderShards";
import { ResourceGenerator } from "../Core/ResourceGenerator";
import {
  OpenAPISpec,
  TerraformAttribute,
  TerraformResource,
} from "../Core/Types";
import { crudPaths } from "./Fixtures";

/*
 * TEXTS IN THE CONFIGURATION'S SPELLING, as the generator writes them (the Go
 * behind them is StaticFiles/spelling.go, with its tests).
 *
 * OneUptime keeps some texts in a spelling of its own, and Terraform takes
 * any other text than the planned one for a mistake: the apply failed, and
 * every apply after it deleted the record and made it again (#18815). So each
 * text a configuration writes gets the plan modifier that knows another
 * spelling of it, whatever column it is, and its resource the steps that keep
 * the configuration's spelling in the state.
 */

const dateTime: any = {
  type: "object",
  "x-oneuptime-type": "DateTime",
  example: { _type: "DateTime", value: "2023-10-01T12:00:00Z" },
};

const email: any = {
  type: "object",
  "x-oneuptime-type": "Email",
  example: { _type: "Email", value: "jane@example.com" },
};

/*
 * A cloud, as the spec writes one, with a column of each sort. A link is sent
 * as plain text, and only the answer says that it is one.
 */
function buildCloudSpec(): OpenAPISpec {
  const written: Record<string, any> = {
    name: { type: "string" },
    authUrl: { type: "string" },
    contactEmail: email,
    contactPhone: { ...email, "x-oneuptime-type": "Phone" },
    password: { type: "string", format: "password" },
    regionKind: { type: "string", enum: ["Public", "Private"] },
    checkedFrom: dateTime,
    settings: { type: "object", description: "Settings as JSON." },
    siteId: { type: "string", format: "uuid" },
    nodeCount: { type: "number" },
  };
  const createSchema: any = {
    type: "object",
    required: ["name", "authUrl"],
    properties: {
      ...written,
      runbookUrl: { type: "string" },
      importedFrom: { type: "string" },
    },
  };
  // A secret is not answered.
  const { password: _password, ...answered } = written;
  void _password;
  const readSchema: any = {
    type: "object",
    properties: {
      _id: { type: "string", format: "uuid" },
      ...answered,
      importedFrom: { type: "string" },
      runbookUrl: {
        type: "object",
        "x-oneuptime-type": "URL",
        example: { _type: "URL", value: "https://example.com/" },
      },
      serverVersion: { type: "string" },
    },
  };

  const paths: Record<string, any> = crudPaths({
    path: "/openstack-cloud",
    table: "OpenStackCloud",
    tag: "OpenStack Cloud",
    schema: "OpenStackCloud",
  });
  const body: (schema: string) => any = (schema: string): any => {
    return {
      required: true,
      content: {
        "application/json": {
          schema: {
            type: "object",
            properties: { data: { $ref: `#/components/schemas/${schema}` } },
          },
        },
      },
    };
  };
  paths["/openstack-cloud"].post.requestBody = body(
    "OpenStackCloudCreateSchema",
  );
  const { parameters, responses } =
    paths["/openstack-cloud/{id}/get-item"].post;
  paths["/openstack-cloud/{id}"] = {
    put: {
      operationId: "updateOpenStackCloud",
      tags: ["OpenStack Cloud"],
      parameters,
      requestBody: body("OpenStackCloudUpdateSchema"),
      responses,
    },
    delete: {
      operationId: "deleteOpenStackCloud",
      tags: ["OpenStack Cloud"],
      parameters,
      responses,
    },
  };

  // A record of numbers alone has no text to keep.
  Object.assign(
    paths,
    crudPaths({
      path: "/cloud-count",
      table: "CloudCount",
      tag: "Cloud Count",
      schema: "CloudCount",
    }),
  );

  return {
    openapi: "3.0.0",
    info: { title: "Kept spellings", version: "1.0.0" },
    tags: [
      {
        name: "OpenStack Cloud",
        "x-oneuptime-table": "OpenStackCloud",
      } as any,
      { name: "Cloud Count", "x-oneuptime-table": "CloudCount" } as any,
    ],
    paths,
    components: {
      schemas: {
        OpenStackCloud: readSchema,
        OpenStackCloudCreateSchema: createSchema,
        OpenStackCloudUpdateSchema: {
          type: "object",
          properties: { ...written, runbookUrl: { type: "string" } },
        },
        CloudCount: {
          type: "object",
          properties: {
            _id: { type: "string", format: "uuid" },
            clouds: { type: "number" },
          },
        },
      },
    },
  } as unknown as OpenAPISpec;
}

let outputDir: string;
let cloudGo: string;
let countGo: string;
let cloud: TerraformResource;

function attributeBlock(source: string, attribute: string): string {
  const start: number = source.indexOf(`"${attribute}": schema.`);
  if (start === -1) {
    throw new Error(`no attribute ${attribute}`);
  }
  return source.substring(start, source.indexOf("\n            },\n", start));
}

function method(source: string, name: string): string {
  const start: number = source.indexOf(
    `func (r *OpenstackCloudResource) ${name}(`,
  );
  if (start === -1) {
    throw new Error(`no ${name}`);
  }
  return source.substring(start, source.indexOf("\n}\n", start));
}

beforeAll(async () => {
  outputDir = fs.mkdtempSync(path.join(os.tmpdir(), "tfgen-spellings-"));
  const spec: OpenAPISpec = buildCloudSpec();
  const parser: OpenAPIParser = new OpenAPIParser();
  parser.setSpec(spec);
  const resources: Array<TerraformResource> = parser.getResources();
  cloud = resources.find((resource: TerraformResource) => {
    return resource.name === "openstack_cloud";
  })!;

  await new ResourceGenerator(
    {
      outputDir,
      providerName: "oneuptime",
      providerVersion: "18.0.0",
      goModuleName: "github.com/oneuptime/terraform-provider-oneuptime",
    },
    spec,
  ).generateResources();
  const read: (file: string) => string = (file: string): string => {
    return fs.readFileSync(
      path.join(outputDir, providerGoFilePath(file)),
      "utf-8",
    );
  };
  cloudGo = read("resource_openstack_cloud.go");
  countGo = read("resource_cloud_count.go");
});

afterAll(() => {
  fs.rmSync(outputDir, { recursive: true, force: true });
});

describe("the kind of text an attribute is", () => {
  const kinds: Array<[string, Partial<TerraformAttribute>, string | null]> = [
    ["a text", { type: "string" }, "Text"],
    ["a secret", { type: "string", sensitive: true }, "Secret"],
    ["a link", { type: "string", keptAs: "URL" }, "URL"],
    [
      "a wrapped text",
      { type: "string", isComplexObject: true, isWrappedScalar: true },
      "Text",
    ],
    ["a JSON value", { type: "string", isComplexObject: true }, null],
    ["a time", { type: "string", isDateTime: true }, null],
    ["a permission", { type: "string", isPermission: true }, null],
    ["a value of a list", { type: "string", enumValues: ["a", "b"] }, null],
    ["an ID", { type: "string", format: "uuid" }, "ID"],
    [
      "what OneUptime alone writes once the record exists",
      { type: "string", serverOwned: "after-create" },
      null,
    ],
    ["a number", { type: "number" }, null],
    ["a set", { type: "set" }, null],
  ];

  test.each(kinds)(
    "%s",
    (
      _name: string,
      attribute: Partial<TerraformAttribute>,
      kind: string | null,
    ) => {
      expect(
        getSpellingKind("value", {
          ...attribute,
          optional: true,
        } as TerraformAttribute),
      ).toBe(kind);
      // What no configuration writes has no spelling to keep.
      expect(
        getSpellingKind("value", {
          ...attribute,
          computed: true,
        } as TerraformAttribute),
      ).toBeNull();
    },
  );
});

describe("what the spec tells of a text's kind", () => {
  test("its type, of a link in the answer alone, and else its column", () => {
    const kinds: Record<string, string | null> = Object.fromEntries(
      Object.entries(cloud.schema).map(
        ([name, attribute]: [string, TerraformAttribute]) => {
          return [name, getSpellingKind(name, attribute)];
        },
      ),
    );
    expect(kinds).toMatchObject({
      name: "Text",
      auth_url: "KeystoneAddress",
      runbook_url: "URL",
      contact_email: "Email",
      contact_phone: "Phone",
      password: "Secret",
      imported_from: "Text",
      region_kind: null,
      checked_from: null,
      settings: null,
      site_id: "ID",
      node_count: null,
      server_version: null,
    });
  });
});

describe("the generated resource", () => {
  test("gives each such text the modifier, before what replaces the record", () => {
    expect(attributeBlock(cloudGo, "auth_url")).toContain(
      'KeepSpelling("KeystoneAddress")',
    );
    expect(attributeBlock(cloudGo, "runbook_url")).toMatch(
      /KeepSpelling\("URL"\),\s+stringplanmodifier\.UseStateForUnknown\(\)/,
    );
    // Written at create only: the same text in another spelling replaces nothing.
    const importedFrom: string = attributeBlock(cloudGo, "imported_from");
    expect(importedFrom.indexOf('KeepSpelling("Text")')).toBeGreaterThan(-1);
    expect(importedFrom.indexOf('KeepSpelling("Text")')).toBeLessThan(
      importedFrom.indexOf("RequiresReplace()"),
    );
    for (const attribute of ["region_kind", "checked_from", "server_version"]) {
      expect(attributeBlock(cloudGo, attribute)).not.toContain("KeepSpelling");
    }
  });

  test("puts the written text back after a create, an update and a read", () => {
    const stateIsSet: string = "resp.State.Set(ctx, &data)";
    for (const [name, call] of [
      [
        "Create",
        "KeepSpellingAfterWrite(ctx, req.Plan, nil, &resp.State, nil, resp.Private)",
      ],
      [
        "Update",
        "KeepSpellingAfterWrite(ctx, req.Plan, &req.State, &resp.State, req.Private, resp.Private)",
      ],
      [
        "Read",
        "KeepSpellingAfterRead(ctx, req.State, &resp.State, req.Private, resp.Private)",
      ],
    ] as Array<[string, string]>) {
      const code: string = method(cloudGo, name);
      expect(code).toContain(call);
      expect(code.indexOf(call)).toBeGreaterThan(code.lastIndexOf(stateIsSet));
    }
    expect(method(cloudGo, "Delete")).toContain(
      "ForgetSpellings(data.Id.ValueString())",
    );
  });

  test("has none of it where no text is written", () => {
    expect(countGo).not.toMatch(/KeepSpelling|ForgetSpellings/);
  });

  test("comes with the texts the server's own tests read", () => {
    const shipped: string = fs.readFileSync(
      path.join(
        outputDir,
        "internal",
        "provider",
        "testdata",
        "kept_spellings.json",
      ),
      "utf-8",
    );
    expect(JSON.parse(shipped).cases.length).toBeGreaterThan(30);
  });
});
