import fs from "fs";
import os from "os";
import path from "path";
import { ResourceGenerator } from "../Core/ResourceGenerator";
import { providerGoFilePath } from "../Core/ProviderShards";
import { buildFixtureSpec } from "./Fixtures";

/*
 * These tests generate real Go source from the fixture spec and assert the
 * emitted text encodes the behaviors that fixed the historical bug classes.
 * The generated tree also gets compiled and `go test`ed by CI after full
 * generation; these tests pin the per-defect codegen decisions.
 */

let outputDir: string;
let monitorGo: string;
let fileGo: string;

beforeAll(async () => {
  outputDir = fs.mkdtempSync(path.join(os.tmpdir(), "tfgen-resource-"));
  const generator: ResourceGenerator = new ResourceGenerator(
    {
      outputDir,
      providerName: "oneuptime",
      providerVersion: "11.0.0",
      goModuleName: "github.com/oneuptime/terraform-provider-oneuptime",
    },
    buildFixtureSpec(),
  );
  await generator.generateResources();
  monitorGo = fs.readFileSync(
    path.join(outputDir, providerGoFilePath("resource_monitor.go")),
    "utf-8",
  );
  fileGo = fs.readFileSync(
    path.join(outputDir, providerGoFilePath("resource_file.go")),
    "utf-8",
  );
});

afterAll(() => {
  fs.rmSync(outputDir, { recursive: true, force: true });
});

describe("create request body", () => {
  test("every field is guarded against null/unknown", () => {
    /*
     * The unguarded body sent ""/false/null for unset optionals, overriding
     * server defaults — the root cause of create-time data corruption.
     */
    const createBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Create"),
      monitorGo.indexOf("func (r *MonitorResource) Read"),
    );
    expect(createBody).toContain(
      "if !data.Name.IsNull() && !data.Name.IsUnknown()",
    );
    expect(createBody).toContain(
      "if !data.Description.IsNull() && !data.Description.IsUnknown()",
    );
    // No unconditional scalar assignment may remain in the create body.
    expect(createBody).not.toMatch(
      /"description": data\.Description\.ValueString\(\),/,
    );
  });

  test("server-inferred project id is never sent", () => {
    const createBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Create"),
      monitorGo.indexOf("func (r *MonitorResource) Read"),
    );
    expect(createBody).not.toContain('requestDataMap["projectId"]');
  });

  test("state is written BEFORE the read-back so a failed read cannot strand the resource", () => {
    /*
     * The server has already committed the row by the time the read-back
     * runs. Returning without setting state would leave Terraform unaware of
     * a real resource — it is never refreshed, never destroyed, and (for
     * monitors) keeps holding foreign keys that block deleting whatever it
     * references. This is the mirror of the guard Delete already has.
     */
    const createBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Create"),
      monitorGo.indexOf("func (r *MonitorResource) Read"),
    );
    const firstStateSet: number = createBody.indexOf(
      "resp.State.Set(ctx, &data)",
    );
    const readBack: number = createBody.indexOf("PostWithSelect");
    expect(firstStateSet).toBeGreaterThan(-1);
    expect(readBack).toBeGreaterThan(-1);
    expect(firstStateSet).toBeLessThan(readBack);
  });

  test("a failed read-back warns instead of erroring, so state is kept", () => {
    const createBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Create"),
      monitorGo.indexOf("func (r *MonitorResource) Read"),
    );
    const afterReadBack: string = createBody.substring(
      createBody.indexOf("PostWithSelect"),
    );
    expect(afterReadBack).toContain("Read After Create Failed");
    expect(afterReadBack).toContain("AddWarning");
    // No hard error may follow the create — that would discard the resource.
    expect(afterReadBack).not.toContain("AddError");
  });

  test("create re-reads through get-item so state is authoritative", () => {
    const createBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Create"),
      monitorGo.indexOf("func (r *MonitorResource) Read"),
    );
    expect(createBody).toContain("/get-item");
    expect(createBody).toContain("PostWithSelect");
  });

  test("create without a read endpoint maps the create response instead", () => {
    const createBody: string = fileGo.substring(
      fileGo.indexOf("func (r *FileResource) Create"),
      fileGo.indexOf("func (r *FileResource) Read"),
    );
    expect(createBody).not.toContain("PostWithSelect");
  });
});

describe("delete", () => {
  test("failed deletes keep state instead of orphaning infrastructure", () => {
    const deleteBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Delete"),
      monitorGo.indexOf("func (r *MonitorResource) ImportState"),
    );
    expect(deleteBody).toContain("httpResp.StatusCode >= 400");
    expect(deleteBody).toContain("http.StatusNotFound");
  });
});

describe("schema attributes", () => {
  test("immutable fields get RequiresReplace", () => {
    expect(monitorGo).toContain("stringplanmodifier.RequiresReplace()");
  });

  // OneUptime has no update for a file (#18883).
  test("so does everything a configuration writes of a resource without an update", () => {
    const isWritten: RegExp = /(Required|Optional): true/;
    const schema: string = fileGo.slice(
      fileGo.indexOf("schemaDefinition()"),
      fileGo.indexOf("func (r *FileResource) Configure"),
    );
    const written: Array<string> = schema
      .split(/^ {12}"/m)
      .slice(1)
      .filter((attribute: string): boolean => {
        return isWritten.test(attribute);
      });

    expect(written.length).toBeGreaterThan(1);
    for (const attribute of written) {
      expect(attribute).toContain("RequiresReplace()");
    }
    expect(fileGo).toContain("OneUptime has no update for this resource");
  });

  test("enum fields get a OneOf validator", () => {
    expect(monitorGo).toContain(
      'stringvalidator.OneOf("Manual", "Website", "Ping")',
    );
  });

  test("password-format fields are sensitive", () => {
    const schemaBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Schema"),
      monitorGo.indexOf("func (r *MonitorResource) Configure"),
    );
    const secretAttr: string = schemaBody.substring(
      schemaBody.indexOf('"secret_token"'),
      schemaBody.indexOf('"secret_token"') + 500,
    );
    expect(secretAttr).toContain("Sensitive: true");
  });

  test("date fields use the RFC3339 semantic type", () => {
    expect(monitorGo).toContain("DisableMonitoringDatetime RFC3339Value");
    const schemaBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Schema"),
      monitorGo.indexOf("func (r *MonitorResource) Configure"),
    );
    const dateAttr: string = schemaBody.substring(
      schemaBody.indexOf('"disable_monitoring_datetime"'),
      schemaBody.indexOf('"disable_monitoring_datetime"') + 500,
    );
    expect(dateAttr).toContain("CustomType: RFC3339Type{}");
  });

  test("complex JSON fields keep the subset-equality type", () => {
    expect(monitorGo).toContain("ServerMeta JSONSubsetValue");
  });

  test("resource descriptions come from the spec's tag description", () => {
    expect(monitorGo).toContain("checks the health and availability");
    expect(monitorGo).not.toContain('MarkdownDescription: "monitor resource"');
  });
});

describe("arrays", () => {
  test("entity arrays are wrapped as {_id}, scalar arrays are not", () => {
    const createBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Create"),
      monitorGo.indexOf("func (r *MonitorResource) Read"),
    );
    expect(createBody).toContain(
      'requestDataMap["labels"] = r.convertTerraformSetToInterface(data.Labels)',
    );
    expect(createBody).toContain(
      'requestDataMap["tags"] = r.convertTerraformSetToScalarSlice(data.Tags, false)',
    );
  });

  test("scalar converter helpers are emitted only when needed", () => {
    expect(monitorGo).toContain("convertTerraformSetToScalarSlice");
    expect(fileGo).not.toContain("convertTerraformSetToScalarSlice");
  });
});

describe("select and response mapping", () => {
  test("write-only fields are excluded from select", () => {
    // Selecting non-readable columns made the server reject the entire Read.
    expect(monitorGo).not.toContain('"secretToken": true');
    expect(monitorGo).toContain('"monitorType": true');
    expect(monitorGo).toContain('"_id": true');
  });

  test("write-only fields are never mapped from responses", () => {
    const readBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Read"),
      monitorGo.indexOf("func (r *MonitorResource) Update"),
    );
    expect(readBody).not.toContain('dataMap["secretToken"]');
  });

  /*
   * A binary field's value is kept from the plan, for a create whose answer
   * leaves it out. The fixture's file is write-only, so no answer maps it
   * back and nothing read the kept value: Go refused the variable, declared
   * and not used, and a provider built from the fixture did not compile.
   */
  test("a binary field never read back still builds: its kept value is marked used", () => {
    const createBody: string = fileGo.substring(
      fileGo.indexOf("func (r *FileResource) Create"),
      fileGo.indexOf("func (r *FileResource) Read"),
    );

    expect(createBody).toContain(
      "originalFileValue := data.File.ValueString()",
    );
    expect(createBody).toContain("_ = originalFileValue");
    expect(createBody).not.toContain('dataMap["file"]');
  });
});

describe("update", () => {
  function updateBody(): string {
    return monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Update"),
      monitorGo.indexOf("func (r *MonitorResource) Delete"),
    );
  }

  // The part of Update that builds what is sent; the read-back follows it.
  function updateRequestBody(): string {
    const body: string = updateBody();

    return body.substring(
      body.indexOf("// Create API request body"),
      body.indexOf("// Only call the API when there are changed fields"),
    );
  }

  /*
   * An update sends only the attributes whose planned value differs from
   * the state, never every configured attribute. A server-side update hook
   * that reacts to a column being present - "notify subscribers", a
   * severity - is therefore not set off by an apply that leaves the column
   * as it is.
   */
  test("an attribute is sent only when the plan changes it", () => {
    const guard: RegExp =
      /^ {4}if !data\.(\w+)\.IsUnknown\(\) && !state\.\1\.IsUnknown\(\) && !data\.\1\.Equal\(state\.\1\) \{$/;
    const assignment: RegExp = /requestDataMap\["(\w+)"\] = /;

    let openGuard: string | null = null;
    const sent: Array<string> = [];

    for (const line of updateRequestBody().split("\n")) {
      const guardMatch: RegExpMatchArray | null = line.match(guard);

      if (guardMatch) {
        openGuard = guardMatch[1]!;
        continue;
      }

      if (line === "    }") {
        openGuard = null;
        continue;
      }

      const assignmentMatch: RegExpMatchArray | null = line.match(assignment);

      if (assignmentMatch) {
        // Every value sent sits under the changed-value check of its own field.
        expect({ field: assignmentMatch[1], guard: openGuard }).toEqual({
          field: assignmentMatch[1],
          guard: expect.stringMatching(
            new RegExp(`^${assignmentMatch[1]}$`, "i"),
          ),
        });
        sent.push(assignmentMatch[1]!);
      }
    }

    expect(sent).toEqual(
      expect.arrayContaining(["name", "description", "labels", "tags"]),
    );
  });

  test("a create-only attribute is never sent on update: changing it replaces the resource", () => {
    // immutableRegion is in the create schema and not in the update schema.
    expect(updateRequestBody()).toContain('requestDataMap["name"]');
    expect(updateRequestBody()).not.toContain("immutableRegion");
    expect(updateRequestBody()).not.toContain("ImmutableRegion");

    const schema: string = monitorGo.substring(
      monitorGo.indexOf('"immutable_region": schema.StringAttribute{'),
      monitorGo.indexOf('"project_id": schema.StringAttribute{'),
    );

    expect(schema).toContain("stringplanmodifier.RequiresReplace()");
  });

  test("update never writes unverified plan values into state", () => {
    const updateBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Update"),
      monitorGo.indexOf("func (r *MonitorResource) Delete"),
    );
    /*
     * The empty-body short-circuit used to `return` with the plan written to
     * state; now the read-back always runs.
     */
    expect(updateBody).toContain("PostWithSelect");
    expect(updateBody).toContain("readResponse");
  });
});

describe("import", () => {
  test("resources with a read endpoint use passthrough import", () => {
    expect(monitorGo).toContain("resource.ImportStatePassthroughID");
  });

  test("read-less resources error on import instead of faking state", () => {
    expect(fileGo).not.toContain("ImportStatePassthroughID");
    expect(fileGo).toContain("Import Not Supported");
  });
});

describe("typed monitor steps", () => {
  test("the model field is the semantic-equality list type", () => {
    expect(monitorGo).toContain("MonitorSteps MonitorStepsValue");
    expect(monitorGo).not.toContain("MonitorSteps JSONSubsetValue");
  });

  test("the schema uses the hand-written nested attribute", () => {
    expect(monitorGo).toContain(
      '"monitor_steps": MonitorStepsSchemaAttribute(',
    );
  });

  test("create converts through MonitorStepsToAPI with a null guard", () => {
    const createBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Create"),
      monitorGo.indexOf("func (r *MonitorResource) Read"),
    );
    expect(createBody).toContain(
      "if !data.MonitorSteps.IsNull() && !data.MonitorSteps.IsUnknown()",
    );
    expect(createBody).toContain(
      "MonitorStepsToAPI(ctx, data.MonitorSteps.ListValue)",
    );
  });

  test("responses convert through MonitorStepsFromAPI", () => {
    const readBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Read"),
      monitorGo.indexOf("func (r *MonitorResource) Update"),
    );
    expect(readBody).toContain(
      'MonitorStepsFromAPI(ctx, dataMap["monitorSteps"])',
    );
  });

  test("updates convert through MonitorStepsToAPI on change", () => {
    const updateBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Update"),
      monitorGo.indexOf("func (r *MonitorResource) Delete"),
    );
    expect(updateBody).toContain(
      "MonitorStepsToAPI(ctx, data.MonitorSteps.ListValue)",
    );
  });
});

describe("envelope validation", () => {
  test("writable complex-JSON fields get the plan-time validator", () => {
    const schemaBody: string = monitorGo.substring(
      monitorGo.indexOf("func (r *MonitorResource) Schema"),
      monitorGo.indexOf("func (r *MonitorResource) Configure"),
    );
    const serverMetaAttr: string = schemaBody.substring(
      schemaBody.indexOf('"server_meta"'),
      schemaBody.indexOf('"server_meta"') + 600,
    );
    expect(serverMetaAttr).toContain("JSONEnvelopeValidator()");
  });

  test("the shared ObjectType registry is emitted once at package level", () => {
    const objectTypesGo: string = fs.readFileSync(
      path.join(outputDir, providerGoFilePath("objecttypes.go")),
      "utf-8",
    );
    expect(objectTypesGo).toContain("var ValidOneUptimeObjectTypes");
    expect(objectTypesGo).toContain('"DateTime": true');
    // Resources delegate to the registry instead of duplicating the map.
    expect(monitorGo).toContain("return ValidOneUptimeObjectTypes[typeStr]");
  });
});

describe("client context", () => {
  test("all client calls propagate ctx", () => {
    expect(monitorGo).not.toMatch(
      /r\.client\.(Post|Put|Patch|Delete|PostWithSelect)\("(?!ctx)/,
    );
    expect(monitorGo).toContain('r.client.Post(ctx, "/monitor"');
    expect(monitorGo).toContain("r.client.Delete(ctx,");
  });
});

describe("the package the Crossplane provider imports", () => {
  /*
   * Scripts/CrossplaneProvider runs this provider in process, and Go lets no
   * other module import internal/provider: xpprovider is its way in.
   */
  test("xpprovider is written outside internal/, with its test", () => {
    const xpprovider: string = fs.readFileSync(
      path.join(outputDir, "xpprovider/xpprovider.go"),
      "utf-8",
    );
    expect(xpprovider).toContain("package xpprovider");
    expect(xpprovider).toContain(
      '"github.com/oneuptime/terraform-provider-oneuptime/internal/provider"',
    );
    expect(xpprovider).toContain(
      "func FrameworkProvider(version string) provider.Provider",
    );
    expect(
      fs.existsSync(path.join(outputDir, "xpprovider/xpprovider_test.go")),
    ).toBe(true);
  });
});
