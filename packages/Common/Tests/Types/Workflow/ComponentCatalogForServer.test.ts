/*
 * The server's copy of the Workflow Builder's components is the Builder's:
 * Ask AI checks a draft and builds a workflow on the server from
 * rust/crates/ou-workflow/src/builder/components.json.gz, so a component
 * changed here and not there is one Ask AI refuses a setting of, or builds
 * with outputs the Builder does not draw.
 */

import getComponentCatalogForServer, {
  ComponentCatalogForServer,
  ServerCatalogComponent,
  describeRecordColumns,
} from "../../../Types/Workflow/ComponentCatalogForServer";
import BuiltInComponents from "../../../Types/Workflow/Components";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import zlib from "zlib";

const SERVER_COPY: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-workflow/src/builder/components.json.gz",
);

const CATALOG: ComponentCatalogForServer = getComponentCatalogForServer();

describe("the server's copy of the workflow components", () => {
  test("is what the components give", () => {
    const written: string = zlib
      .gunzipSync(fs.readFileSync(SERVER_COPY))
      .toString("utf8");

    if (written !== JSON.stringify(CATALOG)) {
      throw new Error(
        "rust/crates/ou-workflow/src/builder/components.json.gz is not what the workflow components give. Run node Scripts/RustCodegen/GenerateWorkflowComponentCatalog.js and commit what it writes.",
      );
    }
  });

  test("holds every built-in step first, then the record steps", () => {
    const builtIn: Array<string> = CATALOG.components
      .slice(0, BuiltInComponents.length)
      .map((component: ServerCatalogComponent): string => {
        return component.id;
      });

    expect(builtIn).toEqual(
      BuiltInComponents.map((component: { id: string }): string => {
        return component.id;
      }),
    );
    expect(
      CATALOG.components
        .slice(BuiltInComponents.length)
        .every((component: ServerCatalogComponent): boolean => {
          return Boolean(component.tableName);
        }),
    ).toBe(true);
  });

  test("lists a record's columns as Ask AI reads them", () => {
    const incident: Array<string> = describeRecordColumns("Incident");

    expect(incident).toContain("title: Long Text, required");
    expect(incident).toContain("monitors: takes the ID of a Monitor");
    // The project is the run's, whatever a step says.
    expect(
      incident.some((row: string): boolean => {
        return row.startsWith("projectId:");
      }),
    ).toBe(false);
    expect(CATALOG.recordColumns["Incident"]).toEqual(incident);
    expect(describeRecordColumns("NoSuchTable")).toEqual([]);
  });
});
