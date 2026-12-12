#!/usr/bin/env node
"use strict";

/*
 * Exports what the Node CLI prints for an error, straight from its own
 * `handleError` (packages/CLI/Core/ErrorHandler.ts), so `crates/ou-cli` can
 * be held to it byte for byte: the line and the hint, plain and in chalk's
 * colours, the JSON object an error becomes when JSON was asked for, and
 * the exit code.
 *
 * Each case is an error message and the context a command reports it with.
 * Run from the repository root, with packages/CLI's dependencies installed:
 *
 *   node Scripts/RustCodegen/GenerateCliErrorFixtures.js
 *
 * Output: rust/crates/ou-cli/fixtures/node_error_handler.json
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "../..");
const CLI_ROOT = path.join(REPO_ROOT, "packages/CLI");

/*
 * Colour as a terminal gets it: chalk reads FORCE_COLOR once, when it is
 * first loaded, and level 1 is the 16 colours every terminal has.
 */
process.env.FORCE_COLOR = "1";
delete process.env.NO_COLOR;

require(require.resolve("ts-node", { paths: [CLI_ROOT] })).register({
  transpileOnly: true,
  project: path.join(CLI_ROOT, "tsconfig.json"),
});

const { handleError } = require(path.join(CLI_ROOT, "Core/ErrorHandler.ts"));

const CASES = [
  // Authentication: a 401, or "API key" in any case, "credentials" or "Unauthorized".
  { message: "API error (401): Session expired" },
  { message: "API error (400): Invalid API Key" },
  { message: "API error (401): API Key not found in the request header" },
  {
    message:
      "API error (402): API keys need the Scale plan. This project is on the Growth plan.",
  },
  {
    message:
      "No credentials found. Run `oneuptime login` or set ONEUPTIME_API_KEY and ONEUPTIME_URL environment variables.",
  },
  { message: "API error (403): Your credentials expired" },
  { message: "API error (403): Unauthorized" },
  // The Kelvin sign lowercases to "k": "API KEY" is about the key.
  { message: "API error (400): The API KEY is not valid" },
  { message: "API error (404): API key not found" },
  {
    message: "API error (401): Session expired",
    context: { resource: "incident", operation: "list", hint: "Not this." },
  },
  // Not found: a 404, or "not found" as written.
  {
    message: "API error (404): Incident does not exist",
    context: { resource: "incident", operation: "get" },
  },
  { message: "API error (404): Missing" },
  { message: "Monitor not found in this project" },
  {
    message: "API error (404): Gone",
    context: { resource: "monitor", operation: "delete", hint: "Not this." },
  },
  { message: "API error (404): Gone", context: { resource: "" } },
  // Anything else.
  {
    message:
      "API error (422): You do not have the Permission to create Incident.",
    context: { resource: "incident", operation: "create" },
  },
  { message: 'API error (422): Bad "name"\nline' },
  { message: "API error (422): Two\r\nlines and a \u001b[39m close code" },
  {
    message: "API error (400): title is required",
    context: { resource: "incident", operation: "create" },
  },
  {
    message: "API error (400): title cannot be empty",
    context: { resource: "incident", operation: "update" },
  },
  {
    message: "API error (400): title is required",
    context: { resource: "incident", operation: "delete" },
  },
  {
    message: "API error (400): title is required",
    context: { operation: "create" },
  },
  {
    message: "API error (400): Bad input",
    context: { resource: "incident", operation: "create", hint: "" },
  },
  { message: "Invalid JSON: {" },
  {
    message:
      "Request failed: error sending request for url (http://127.0.0.1:40123/api/incident/get-list)",
  },
  { message: 'Context "staging" does not exist.' },
  { message: "Boom" },
  {
    message: "Upload refused",
    context: { hint: "Run the upload again in a few minutes." },
  },
  {
    message: "API error (422): permission denied",
    context: { hint: "Ask an admin." },
  },
  { message: "API error (500): Unknown error" },
  { message: "Upstream said: API error" },
  { message: "API error (+12): x" },
  { message: "API error (4012): x" },
  {
    message:
      "API error (409): Monitor 5f3c4041-0404-4c1e-9a40-1d2e3f4a5b6c already exists",
  },
  { message: "Tab\there, bell\u0007, é and → in a message" },
];

// Runs Node's handleError on a case, capturing what it prints and how it exits.
function printed(testCase, argv, noColor) {
  const lines = [];
  let exitCode = null;
  const saved = {
    argv: process.argv,
    error: console.error,
    exit: process.exit,
    noColor: process.env.NO_COLOR,
  };

  process.argv = argv;
  if (noColor) {
    process.env.NO_COLOR = "1";
  } else {
    delete process.env.NO_COLOR;
  }
  // eslint-disable-next-line no-console
  console.error = (...args) => {
    lines.push(`${args.join(" ")}\n`);
  };
  process.exit = (code) => {
    exitCode = code;
  };

  try {
    handleError(new Error(testCase.message), testCase.context || {});
  } finally {
    process.argv = saved.argv;
    // eslint-disable-next-line no-console
    console.error = saved.error;
    process.exit = saved.exit;
    if (saved.noColor === undefined) {
      delete process.env.NO_COLOR;
    } else {
      process.env.NO_COLOR = saved.noColor;
    }
  }

  return { stderr: lines.join(""), exitCode };
}

const ARGV = ["node", "oneuptime"];
const cases = CASES.map((testCase) => {
  const plain = printed(testCase, ARGV, true);
  const color = printed(testCase, ARGV, false);
  const json = printed(testCase, [...ARGV, "--json"], false);

  if (plain.exitCode !== color.exitCode || plain.exitCode !== json.exitCode) {
    throw new Error(`Exit codes differ for ${JSON.stringify(testCase)}`);
  }

  return {
    message: testCase.message,
    context: testCase.context || {},
    exitCode: plain.exitCode,
    plain: plain.stderr,
    color: color.stderr,
    json: json.stderr,
  };
});

const outPath = path.join(
  REPO_ROOT,
  "rust/crates/ou-cli/fixtures/node_error_handler.json",
);
fs.mkdirSync(path.dirname(outPath), { recursive: true });
fs.writeFileSync(
  outPath,
  `${JSON.stringify({ source: "packages/CLI/Core/ErrorHandler.ts", cases }, null, 2)}\n`,
  "utf8",
);
process.stdout.write(`Wrote ${outPath} (${cases.length} cases)\n`);
