/*
 * The server's tests run the templates the Dashboard ships, from
 * rust/crates/ou-workflow/tests/fixtures/workflow_templates.json.gz: a
 * template changed here and not there is one nobody has run on the server.
 */

import getWorkflowTemplatesForServer, {
  WorkflowTemplateForServer,
} from "../../../Types/Workflow/WorkflowTemplatesForServer";
import { getWorkflowTemplates } from "../../../Types/Workflow/Templates";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import zlib from "zlib";

const SERVER_COPY: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-workflow/tests/fixtures/workflow_templates.json.gz",
);

const TEMPLATES: Array<WorkflowTemplateForServer> =
  getWorkflowTemplatesForServer();

describe("the server's copy of the workflow templates", () => {
  test("is what the templates give", () => {
    const written: string = zlib
      .gunzipSync(fs.readFileSync(SERVER_COPY))
      .toString("utf8");

    if (written !== JSON.stringify(TEMPLATES)) {
      throw new Error(
        "rust/crates/ou-workflow/tests/fixtures/workflow_templates.json.gz is not what the workflow templates give. Run node Scripts/RustCodegen/GenerateWorkflowTemplateGraphs.js and commit what it writes.",
      );
    }
  });

  test("holds every template, each with its steps", () => {
    expect(TEMPLATES).toHaveLength(getWorkflowTemplates().length);

    for (const template of TEMPLATES) {
      expect(template.graph["nodes"]).not.toHaveLength(0);
    }
  });
});
