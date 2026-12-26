import {
  AuditLogExportDestinationCatalog,
  AuditLogExportDestinationDefinition,
  AuditLogExportDestinationField,
} from "../../../Types/AuditLog/Export/AuditLogExportDestinationCatalog";
import {
  CloudConnectionCatalog,
  CloudConnectionDefinition,
} from "../../../Types/CloudConnection/CloudConnectionCatalog";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import {
  LlmConnectionCatalog,
  LlmConnectionDefinition,
} from "../../../Types/LlmObservability/LlmConnectionCatalog";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE SETTINGS THE RUST SERVER TAKES OF A CONNECTION ARE THOSE OF ITS FORM (#17531).
 *
 * The Dashboard's forms are drawn from the catalogs here, and the server checks what they send
 * against tables of its own: a setting it does not know is refused, and one left out gets its
 * default. This writes down what the forms ask, and the server's tests compare their tables with it.
 * Add or change a field here, and this test says that the files have to follow: run it with
 * UPDATE_RUST_CONNECTION_FIELDS=1, then change the server's table.
 */

const CRATES: string = path.resolve(__dirname, "../../../../..", "rust/crates");

interface FormField {
  key: string;
  title: string;
  type: string;
  required: boolean;
  options?: Array<{ value: string }> | undefined;
  defaultValue?: JSONValue | undefined;
  authMethods?: Array<string> | undefined;
}

function readShape(field: FormField): JSONObject {
  const hasDefault: boolean = field.defaultValue !== undefined;

  return {
    key: field.key,
    title: field.title,
    kind: field.options
      ? field.options.map((option: { value: string }): string => {
          return option.value;
        })
      : field.type,
    // One with a default is never missing.
    isNeeded: field.required && !hasDefault,
    default: hasDefault ? (field.defaultValue as JSONValue) : null,
  };
}

function readField(field: FormField): JSONObject {
  return { ...readShape(field), signsInWith: field.authMethods || [] };
}

function readExportField(field: AuditLogExportDestinationField): JSONObject {
  return {
    ...readShape(field),
    // The choices of another setting that ask for this one.
    onlyFor: field.showWhen
      ? { [field.showWhen.key]: field.showWhen.values }
      : null,
    range:
      field.minValue === undefined
        ? null
        : [field.minValue, field.maxValue as number],
  };
}

function expectFile(file: string, forms: Array<JSONObject>): void {
  const full: string = path.join(CRATES, file);
  const text: string = JSON.stringify(forms, null, 2) + "\n";

  if (process.env["UPDATE_RUST_CONNECTION_FIELDS"] === "1") {
    fs.writeFileSync(full, text);
  }

  expect(fs.readFileSync(full, "utf8")).toBe(text);
}

describe("The settings the Rust server takes of a connection", () => {
  test("are those of the form of each cloud", () => {
    expectFile(
      "ou-domain-core/tests/fixtures/cloud_connection_fields.json",
      CloudConnectionCatalog.map(
        (definition: CloudConnectionDefinition): JSONObject => {
          return {
            of: definition.provider,
            title: definition.title,
            signsInWith: definition.authMethods.map(
              (way: { method: string }): string => {
                return way.method;
              },
            ),
            settings: definition.configFields.map(readField),
            credentials: definition.secretFields.map(readField),
          };
        },
      ),
    );
  });

  test("are those of the form of each AI service", () => {
    expectFile(
      "ou-ai/tests/fixtures/llm_connection_fields.json",
      LlmConnectionCatalog.map(
        (definition: LlmConnectionDefinition): JSONObject => {
          return {
            of: definition.provider,
            title: definition.title,
            signsInWith: [],
            settings: definition.configFields.map(readField),
            credentials: definition.secretFields.map(readField),
          };
        },
      ),
    );
  });

  test("are those of the form of each destination of an audit log export", () => {
    expectFile(
      "ou-model-hooks/tests/fixtures/audit_log_export_fields.json",
      AuditLogExportDestinationCatalog.map(
        (definition: AuditLogExportDestinationDefinition): JSONObject => {
          return {
            of: definition.type,
            title: definition.title,
            settings: definition.configFields.map(readExportField),
            credentials: definition.secretFields.map(readExportField),
          };
        },
      ),
    );
  });
});
