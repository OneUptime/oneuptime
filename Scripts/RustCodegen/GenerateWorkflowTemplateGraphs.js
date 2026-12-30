#!/usr/bin/env node
"use strict";

/*
 * Writes down, for the Rust server's tests, the workflow templates the
 * Dashboard ships (packages/Common/Types/Workflow/Templates): each one's
 * settings, and its graph as the create wizard saves it. The tests of
 * ou-workflow run them.
 *
 *   node Scripts/RustCodegen/GenerateWorkflowTemplateGraphs.js
 *
 * writes
 *   rust/crates/ou-workflow/tests/fixtures/workflow_templates.json.gz
 *
 * and with --check writes nothing, and fails while that file is not what
 * the TypeScript gives. Run it after changing a template:
 * packages/Common/Tests/Types/Workflow/WorkflowTemplatesForServer.test.ts
 * fails until it is.
 */

const fs = require("fs");
const Module = require("module");
const path = require("path");
const zlib = require("zlib");

const REPO_ROOT = path.resolve(__dirname, "../..");
const COMMON = path.join(REPO_ROOT, "packages/Common");
const OUT = path.join(
  REPO_ROOT,
  "rust/crates/ou-workflow/tests/fixtures/workflow_templates.json.gz",
);

const esbuild = require(path.join(COMMON, "node_modules/esbuild"));

const ENTRY = path.join(COMMON, "workflow-templates-for-server.js");

const bundled = esbuild.buildSync({
  stdin: {
    contents:
      'export { getWorkflowTemplatesForServer } from "./Types/Workflow/WorkflowTemplatesForServer";',
    resolveDir: COMMON,
    sourcefile: "workflow-templates-for-server.ts",
    loader: "ts",
  },
  bundle: true,
  platform: "node",
  format: "cjs",
  write: false,
  logLevel: "error",
  tsconfig: path.join(COMMON, "tsconfig.json"),
});

const templatesModule = new Module(ENTRY, module);
templatesModule.filename = ENTRY;
templatesModule.paths = Module._nodeModulePaths(COMMON);
templatesModule._compile(bundled.outputFiles[0].text, ENTRY);

const json = JSON.stringify(
  templatesModule.exports.getWorkflowTemplatesForServer(),
);

if (process.argv.includes("--check")) {
  const written = fs.existsSync(OUT)
    ? zlib.gunzipSync(fs.readFileSync(OUT)).toString("utf8")
    : "";

  if (written !== json) {
    process.stderr.write(
      `${path.relative(REPO_ROOT, OUT)} is not what the workflow templates give. Run node Scripts/RustCodegen/GenerateWorkflowTemplateGraphs.js and commit what it writes.\n`,
    );
    process.exit(1);
  }

  process.stdout.write(`${path.relative(REPO_ROOT, OUT)} is up to date.\n`);
} else {
  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, zlib.gzipSync(Buffer.from(json, "utf8"), { level: 9 }));
  process.stdout.write(`Wrote ${path.relative(REPO_ROOT, OUT)}.\n`);
}
