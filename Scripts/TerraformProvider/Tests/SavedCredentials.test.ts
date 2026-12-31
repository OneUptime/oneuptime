import fs from "fs";
import os from "os";
import path from "path";
import {
  AddressField,
  AddressPart,
  CredentialBinding,
  SavedCredentialSetting,
  SavedCredentialSettings,
  SignInSetting,
  SignInSettings,
} from "Common/Utils/SavedCredentials";
import { ResourceGenerator } from "../Core/ResourceGenerator";
import { StringUtils } from "../Core/StringUtils";
import { OpenAPISpec } from "../Core/Types";

/*
 * A SAVED CREDENTIAL GOES ALONG WITH A CHANGED ADDRESS (#18850).
 *
 * A saved credential is sent only to the address it was entered for, so
 * OneUptime refuses an update that moves a setting to another address without
 * its credentials. The provider's Update sends only what changed between state
 * and plan. The generated Update of each of those settings therefore sends the
 * configured credentials too where the address changed, by the rule the forms
 * and the server share (Common/Utils/SavedCredentials).
 *
 * What the update sends, through the real protocol server, is tested in Go
 * (StaticFiles/savedcredentials_test.go).
 */

const SECRET: any = {
  type: "string",
  format: "password",
  "x-oneuptime-secret": true,
  description: "Never read back.",
};
const TEXT: any = { type: "string", description: "A setting." };
const JSON_DOCUMENT: any = {
  "x-oneuptime-type": "JSON",
  description: "A document.",
};

// The columns of a setting, as the spec describes them.
function columnsOf(table: string): Record<string, any> {
  const setting: SavedCredentialSetting = SavedCredentialSettings[table]!;
  const columns: Record<string, any> = { name: TEXT };

  if (setting.documents) {
    columns[setting.documents.settings] = JSON_DOCUMENT;
    columns[setting.documents.credentials] = SECRET;
    return columns;
  }

  for (const binding of setting.bindings) {
    for (const part of binding.address) {
      columns[part.field] =
        part.part === AddressPart.Port
          ? { type: "number", description: "A port." }
          : TEXT;
    }

    for (const credential of binding.credentials || []) {
      columns[credential] = SECRET;
    }
  }

  return columns;
}

function buildSpec(table: string, columns: Record<string, any>): OpenAPISpec {
  const data: (schema: string) => any = (schema: string): any => {
    return {
      "application/json": {
        schema: {
          type: "object",
          properties: { data: { $ref: `#/components/schemas/${schema}` } },
        },
      },
    };
  };
  const responses: any = {
    "200": { description: "ok", content: data(table) },
  };
  const parameters: Array<any> = [
    { name: "id", in: "path", required: true, schema: { type: "string" } },
  ];
  const tags: Array<string> = [table];

  return {
    openapi: "3.0.0",
    info: { title: "OneUptime", version: "1.0.0" },
    servers: [{ url: "https://oneuptime.com/api" }],
    tags: [{ name: table, description: "A setting." }],
    paths: {
      "/setting": {
        post: {
          operationId: `create${table}`,
          tags,
          requestBody: { content: data(`${table}CreateSchema`) },
          responses,
        },
      },
      "/setting/{id}/get-item": {
        post: { operationId: `get${table}`, tags, parameters, responses },
      },
      "/setting/{id}": {
        put: {
          operationId: `update${table}`,
          tags,
          parameters,
          requestBody: { content: data(`${table}UpdateSchema`) },
          responses,
        },
        delete: { operationId: `delete${table}`, tags, parameters, responses },
      },
    },
    components: {
      schemas: {
        [`${table}CreateSchema`]: {
          type: "object",
          required: ["name"],
          properties: columns,
        },
        [`${table}UpdateSchema`]: { type: "object", properties: columns },
        [table]: {
          type: "object",
          properties: { _id: { type: "string" }, name: TEXT },
        },
      },
    },
  } as unknown as OpenAPISpec;
}

let outputDir: string;

// The Go of one resource's Update.
async function updateOf(
  table: string,
  columns: Record<string, any>,
): Promise<string> {
  const dir: string = path.join(outputDir, table);

  await new ResourceGenerator(
    {
      outputDir: dir,
      providerName: "oneuptime",
      providerVersion: "18.9.0",
      goModuleName: "github.com/oneuptime/terraform-provider-oneuptime",
    },
    buildSpec(table, columns),
  ).generateResources();

  const sources: Array<string> = (
    fs.readdirSync(dir, { recursive: true }) as Array<string>
  )
    .filter((name: string): boolean => {
      return name.endsWith(".go") && !name.endsWith("_test.go");
    })
    .map((name: string): string => {
      return fs.readFileSync(path.join(dir, name), "utf-8");
    });

  for (const source of sources) {
    const start: number = source.indexOf("Resource) Update(");

    // The provider also has resources written by hand.
    if (start !== -1 && source.includes('"/setting')) {
      return source.substring(start, source.indexOf("\nfunc ", start));
    }
  }

  throw new Error(`the provider has no resource of ${table}`);
}

const SENT_ALONG: string =
  "// A saved credential is only sent to the address it was entered for";

// The field of the provider's Go struct: discoveryURL is discovery_url, and DiscoveryUrl.
function goName(column: string): string {
  return StringUtils.toPascalCase(StringUtils.toSnakeCase(column));
}

beforeAll(() => {
  outputDir = fs.mkdtempSync(path.join(os.tmpdir(), "tfgen-credentials-"));
});

afterAll(() => {
  fs.rmSync(outputDir, { recursive: true, force: true });
});

describe("the update of a setting that keeps a credential beside an address", () => {
  test.each(Object.keys(SavedCredentialSettings))(
    "%s sends the configured credentials along with a changed address",
    async (table: string) => {
      const setting: SavedCredentialSetting = SavedCredentialSettings[table]!;
      const update: string = await updateOf(table, columnsOf(table));
      const parts: Array<string> = update.split(SENT_ALONG).slice(1);

      expect(parts).toHaveLength(setting.bindings.length);

      setting.bindings.forEach(
        (binding: CredentialBinding, index: number): void => {
          const part: string = parts[index]!;
          const condition: string = part.substring(
            part.indexOf("    if "),
            part.indexOf(" {\n"),
          );
          const names: Array<string> = binding.address.map(
            (field: AddressField): string => {
              return field.field;
            },
          );

          if (setting.documents) {
            const settings: string = goName(setting.documents.settings);

            expect(condition).toBe(
              `    if SettingsChanged(data.${settings}, state.${settings}, ${names
                .map((name: string): string => {
                  return `"${name}"`;
                })
                .join(", ")})`,
            );
          } else {
            for (const name of names) {
              expect(condition).toContain(
                `ValueChanged(data.${goName(name)}, state.${goName(name)})`,
              );
            }
          }

          const credentials: Array<string> = setting.documents
            ? [setting.documents.credentials]
            : binding.credentials || [];

          expect(credentials.length).toBeGreaterThan(0);

          for (const credential of credentials) {
            // One that is not configured is left to OneUptime to ask for.
            expect(part).toContain(
              `if !data.${goName(credential)}.IsNull() && !data.${goName(credential)}.IsUnknown() {
            requestDataMap["${credential}"] = data.${goName(credential)}.ValueString()`,
            );
          }
        },
      );
    },
  );

  /*
   * A setting that is signed in to in another way keeps only the credential it
   * then uses: the server removes the others. Changed back, it needs the one
   * of the way it goes back to, which did not change in the configuration.
   */
  test.each(Object.keys(SignInSettings))(
    "%s sends the configured credentials along with another way of signing in (#18925)",
    async (table: string) => {
      const setting: SignInSetting = SignInSettings[table]!;
      const columns: Record<string, any> = { name: TEXT };

      for (const way of setting.ways) {
        columns[way] = TEXT;
      }

      for (const credential of setting.credentials) {
        columns[credential] = SECRET;
      }

      const parts: Array<string> = (await updateOf(table, columns)).split(
        "// Signed in to in another way",
      );

      expect(parts).toHaveLength(2);

      const part: string = parts[1]!;

      expect(
        part.substring(part.indexOf("    if "), part.indexOf(" {\n")),
      ).toBe(
        `    if ${setting.ways
          .map((way: string): string => {
            return `ValueChanged(data.${goName(way)}, state.${goName(way)})`;
          })
          .join(" || ")}`,
      );

      for (const credential of setting.credentials) {
        expect(part).toContain(
          `if !data.${goName(credential)}.IsNull() && !data.${goName(credential)}.IsUnknown() {
            requestDataMap["${credential}"] = data.${goName(credential)}.ValueString()`,
        );
      }
    },
  );

  test("a resource the rule does not name sends what changed alone", async () => {
    const update: string = await updateOf("MonitorSecret", {
      name: TEXT,
      url: TEXT,
      password: SECRET,
    });

    expect(update).toContain('requestDataMap["password"]');
    expect(update).not.toContain(SENT_ALONG);
  });
});
