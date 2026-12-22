#!/usr/bin/env node
"use strict";

/*
 * Writes down, for the Rust server, the Workflow Builder's components as Ask
 * AI reads them when it builds a workflow from a draft: each step and trigger
 * with its settings, outputs and return values, and the columns a record
 * step can be given (packages/Common/Types/Workflow/ComponentCatalogForServer).
 * The server searches them, checks a draft against them and runs the
 * Builder's own checks with them (ou_workflow::builder).
 *
 *   node Scripts/RustCodegen/GenerateWorkflowComponentCatalog.js
 *
 * writes
 *   rust/crates/ou-workflow/src/builder/components.json.gz
 *
 * and with --check writes nothing, and fails while that file is not what
 * the TypeScript gives. Run it after changing a workflow component, or a
 * model's columns or workflow switch:
 * packages/Common/Tests/Types/Workflow/ComponentCatalogForServer.test.ts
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
  "rust/crates/ou-workflow/src/builder/components.json.gz",
);

// The models' decorators and the components' imports, bundled as one module.
const esbuild = require(path.join(COMMON, "node_modules/esbuild"));

const ENTRY = path.join(COMMON, "component-catalog-for-server.js");

const bundled = esbuild.buildSync({
  stdin: {
    contents: [
      'import "reflect-metadata";',
      'export { getComponentCatalogForServer } from "./Types/Workflow/ComponentCatalogForServer";',
    ].join("\n"),
    resolveDir: COMMON,
    sourcefile: "component-catalog-for-server.ts",
    loader: "ts",
  },
  bundle: true,
  platform: "node",
  format: "cjs",
  write: false,
  logLevel: "error",
  tsconfig: path.join(COMMON, "tsconfig.json"),
});

const catalogModule = new Module(ENTRY, module);
catalogModule.filename = ENTRY;
catalogModule.paths = Module._nodeModulePaths(COMMON);
catalogModule._compile(bundled.outputFiles[0].text, ENTRY);

const json = JSON.stringify(
  catalogModule.exports.getComponentCatalogForServer(),
);

if (process.argv.includes("--check")) {
  const written = fs.existsSync(OUT)
    ? zlib.gunzipSync(fs.readFileSync(OUT)).toString("utf8")
    : "";

  if (written !== json) {
    process.stderr.write(
      `${path.relative(REPO_ROOT, OUT)} is not what the workflow components give. Run node Scripts/RustCodegen/GenerateWorkflowComponentCatalog.js and commit what it writes.\n`,
    );
    process.exit(1);
  }

  process.stdout.write(`${path.relative(REPO_ROOT, OUT)} is up to date.\n`);
} else {
  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, zlib.gzipSync(Buffer.from(json, "utf8"), { level: 9 }));
  process.stdout.write(`Wrote ${path.relative(REPO_ROOT, OUT)}.\n`);
}
