#!/usr/bin/env node
"use strict";

/*
 * Writes down what the TypeScript output redactors make of every text their
 * own tests feed them. The resource AI agent, the Kubernetes AI agent and the
 * server redact with the Rust port of them (rust/crates/ou-command-redaction);
 * the TypeScript redactors (packages/Common/Utils/AiRemediation) are the ones
 * Node ran.
 *
 *   node Scripts/RustCodegen/GenerateOutputRedactionFixtures.js
 *
 * runs the redactors' test files with stand-ins for Jest's globals that never
 * fail, records every text a test hands a redactor, and writes
 * rust/crates/ou-command-redaction/tests/fixtures/<redactor>.json: each input
 * with what the redactor returned for it. A Rust test holds the port to those
 * answers, character for character. Run it after changing a redactor or its
 * tests.
 */

const fs = require("fs");
const Module = require("module");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "../..");
const FIXTURES_DIR = path.join(
  REPO_ROOT,
  "rust/crates/ou-command-redaction/tests/fixtures",
);
const REDACTION_DIR = path.join(REPO_ROOT, "packages/Common/Utils/AiRemediation");
const TESTS_DIR = path.join(REPO_ROOT, "packages/Common/Tests/Utils/AiRemediation");

// Inputs longer than this are the linear-time tests' own; the Rust tests time those.
const MAX_INPUT_CHARS = 20000;

Module._extensions[".ts"] = (module, filename) => {
  const compiled = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
    },
    fileName: filename,
  }).outputText;

  module._compile(compiled, filename);
};

// ---- Jest's globals, standing in: every test runs, none can fail ----------

const tests = [];
const hooks = { beforeEach: [], afterEach: [] };

function permissive() {
  const target = function () {};
  const proxy = new Proxy(target, {
    get: (_t, prop) => {
      if (prop === "then") {
        return undefined;
      }
      if (prop === Symbol.toPrimitive) {
        return () => "";
      }
      return proxy;
    },
    apply: () => proxy,
  });
  return proxy;
}

function collectTest(name, fn) {
  if (typeof fn === "function") {
    tests.push(fn);
  }
}

function eachTable(table) {
  return (name, fn) => {
    for (const row of table) {
      collectTest(name, () => (Array.isArray(row) ? fn(...row) : fn(row)));
    }
  };
}

function testFunction() {
  const fn = (name, body) => collectTest(name, body);
  fn.each = (table) => eachTable(table);
  fn.skip = () => {};
  fn.only = fn;
  fn.concurrent = fn;
  fn.todo = () => {};
  return fn;
}

function describeFunction() {
  const fn = (name, body) => {
    if (typeof body === "function") {
      body();
    }
  };
  fn.each = (table) => (name, body) => {
    for (const row of table) {
      Array.isArray(row) ? body(...row) : body(row);
    }
  };
  fn.skip = () => {};
  fn.only = fn;
  return fn;
}

const jestGlobals = {
  describe: describeFunction(),
  test: testFunction(),
  it: testFunction(),
  expect: Object.assign(() => permissive(), {
    any: () => permissive(),
    anything: () => permissive(),
    stringContaining: () => permissive(),
    stringMatching: () => permissive(),
    objectContaining: () => permissive(),
    arrayContaining: () => permissive(),
    not: permissive(),
    assertions: () => {},
    hasAssertions: () => {},
  }),
  beforeEach: (fn) => hooks.beforeEach.push(fn),
  afterEach: (fn) => hooks.afterEach.push(fn),
  beforeAll: (fn) => fn(),
  afterAll: () => {},
  jest: permissive(),
};

const originalRequire = Module.prototype.require;
Module.prototype.require = function (request) {
  if (request === "@jest/globals") {
    return jestGlobals;
  }
  return originalRequire.apply(this, arguments);
};

// ---- The redactors, with every call recorded ------------------------------

const KubectlModule = require(path.join(REDACTION_DIR, "KubectlOutputRedactor.ts"));
const KubectlOutputRedactor = KubectlModule.default;
const ResourceModule = require(
  path.join(REDACTION_DIR, "Resource/ResourceOutputRedactor.ts"),
);
const DatabaseModule = require(
  path.join(REDACTION_DIR, "Resource/DatabaseQueryRedactor.ts"),
);

const recorded = {
  kubectl: new Map(),
  resource: new Map(),
  database: new Map(),
};

function record(kind, key, value) {
  if (!recorded[kind].has(key)) {
    recorded[kind].set(key, value);
  }
}

const originalKubectlRedact = KubectlOutputRedactor.redact.bind(
  KubectlOutputRedactor,
);
KubectlOutputRedactor.redact = (text, ...rest) => {
  if (typeof text === "string" && text.length <= MAX_INPUT_CHARS) {
    record("kubectl", text, { text });
  }
  return originalKubectlRedact(text, ...rest);
};

const GenericOutputRedactor = ResourceModule.GenericOutputRedactor;
const originalGenericRedact = GenericOutputRedactor.redact.bind(
  GenericOutputRedactor,
);
GenericOutputRedactor.redact = (text, ...rest) => {
  if (typeof text === "string" && text.length <= MAX_INPUT_CHARS) {
    record("kubectl", text, { text });
  }
  return originalGenericRedact(text, ...rest);
};

function recordResourceCall(data) {
  if (
    data &&
    typeof data.text === "string" &&
    typeof data.program === "string" &&
    typeof data.resourceType === "string" &&
    data.text.length <= MAX_INPUT_CHARS
  ) {
    const key = JSON.stringify([data.resourceType, data.program, data.text]);
    record("resource", key, {
      resourceType: data.resourceType,
      program: data.program,
      text: data.text,
    });
  }
}

const originalResourceWithCount =
  ResourceModule.redactResourceCommandOutputWithCount;
for (const name of [
  "redactResourceCommandOutput",
  "redactResourceCommandOutputWithCount",
]) {
  const original = ResourceModule[name];
  ResourceModule[name] = (data, ...rest) => {
    recordResourceCall(data);
    return original(data, ...rest);
  };
}

const DATABASE_FUNCTIONS = [
  "normalizeSqlText",
  "redactDatabaseQueryText",
  "looksLikeSqlStatement",
  "redactRedisCommandArguments",
  "redactDatabaseOutput",
];
const originalDatabase = {};
for (const name of DATABASE_FUNCTIONS) {
  const original = DatabaseModule[name];
  originalDatabase[name] = original;
  DatabaseModule[name] = (...args) => {
    let json;
    try {
      json = JSON.stringify(args);
    } catch {
      // An input made to throw when read: the totality tests' own.
    }
    if (json !== undefined && json.length <= MAX_INPUT_CHARS) {
      // A copy, as it was when it was handed over.
      record("database", JSON.stringify([name, json]), {
        fn: name,
        args: JSON.parse(json),
      });
    }
    return original(...args);
  };
}

// ---- Run the tests ----------------------------------------------------------

function testFiles(dir) {
  const files = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      files.push(...testFiles(full));
    } else if (entry.name.endsWith(".test.ts")) {
      const source = fs.readFileSync(full, "utf8");
      if (
        /KubectlOutputRedactor|ResourceOutputRedactor|DatabaseQueryRedactor/.test(
          source,
        )
      ) {
        files.push(full);
      }
    }
  }
  return files.sort();
}

async function runTests() {
  for (const file of testFiles(TESTS_DIR)) {
    tests.length = 0;
    hooks.beforeEach.length = 0;
    hooks.afterEach.length = 0;
    try {
      require(file);
    } catch (err) {
      process.stderr.write(`${path.relative(REPO_ROOT, file)}: ${err.message}\n`);
      continue;
    }
    for (const fn of tests) {
      try {
        for (const hook of hooks.beforeEach) {
          await hook();
        }
        await fn();
      } catch {
        // A stand-in expect never fails; what throws here is the test's own.
      }
    }
  }
}

// ---- Write the answers ------------------------------------------------------

function writeFixture(name, cases) {
  fs.mkdirSync(FIXTURES_DIR, { recursive: true });
  const lines = cases.map((one) => JSON.stringify(one));
  fs.writeFileSync(
    path.join(FIXTURES_DIR, `${name}.json`),
    `[\n${lines.join(",\n")}\n]\n`,
  );
  process.stdout.write(`${name}: ${cases.length} cases\n`);
}

runTests().then(() => {
  writeFixture(
    "kubectl",
    Array.from(recorded.kubectl.values()).map(({ text }) => {
      const result = originalKubectlRedact(text);
      return { text, out: result.text, count: result.redactionCount };
    }),
  );

  const resourceCases = Array.from(recorded.resource.values());
  writeFixture(
    "resource",
    resourceCases.map((data) => {
      const result = originalResourceWithCount(data);
      return { ...data, out: result.text, count: result.redactionCount };
    }),
  );

  writeFixture(
    "database",
    Array.from(recorded.database.values()).map(({ fn, args }) => {
      let out;
      try {
        out = originalDatabase[fn](...args);
      } catch (err) {
        out = { thrown: String(err && err.message) };
      }
      return { fn, args, out: out === undefined ? null : out };
    }),
  );
});
