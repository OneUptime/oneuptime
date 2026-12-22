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
const REDACTION_DIR = path.join(
  REPO_ROOT,
  "packages/Common/Utils/AiRemediation",
);
const TESTS_DIR = path.join(
  REPO_ROOT,
  "packages/Common/Tests/Utils/AiRemediation",
);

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

const KubectlModule = require(
  path.join(REDACTION_DIR, "KubectlOutputRedactor.ts"),
);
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
      process.stderr.write(
        `${path.relative(REPO_ROOT, file)}: ${err.message}\n`,
      );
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

// ---- Texts of our own, so every rule is held to an answer ---------------------

/*
 * The tests name the shapes each rule was written for; these vary them: each
 * kind of key next to each kind of value, in each place a value can stand,
 * and each tool's own shapes with secrets and with harmless values.
 */
function syntheticGenericTexts() {
  const keys = [
    "password",
    "DB_PASSWORD",
    "db-pass",
    "RABBITMQ_DEFAULT_PASS",
    "bypass",
    "compass",
    "MAX_PASSES",
    "ssl-passthrough",
    "pass-through",
    "requirepass",
    "dbpass",
    "LDAP_BIND_PW",
    "DB_CREDS",
    "creds",
    "api_key",
    "apikey",
    "key",
    "tls.key",
    "KEY_ID",
    "private-key-file",
    "secretName",
    "secretKeyRef",
    "token",
    "tokens",
    "auth",
    "authorization-mode",
    "cookie",
    "session_key",
    "webhook_url",
    "dsn",
    "salt",
    "otp",
    "ca.crt",
    "server.pem",
    "timeout",
    "user",
    "monkey",
    "keyboard",
    "--db-password",
    "-password",
    "image",
  ];
  const values = [
    "hunter2",
    '"hunter2"',
    "'hunter2'",
    '""',
    "<none>",
    "null",
    "~",
    "cGFzc3dvcmQ=",
    "dGVzdA",
    "abc123XYZ",
    "[redacted]",
    "<set to the key 'p' in secret 's'>",
    "postgres://app:hunter2@db:5432/app",
    "true",
    "8080",
    "1s",
    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
  ];
  const texts = [];
  for (const key of keys) {
    for (const value of values) {
      texts.push(`${key}: ${value}`);
      texts.push(`${key}=${value}`);
      texts.push(`  - name: ${key}\n    value: ${value}`);
      texts.push(`{"${key}":"${value.replace(/"/g, "")}"}`);
      texts.push(`connecting ${key}=${value} host: db`);
      texts.push(`args:\n- ${key}\n- ${value}`);
      texts.push(`["${key}","${value.replace(/"/g, "")}"]`);
    }
  }
  const shapes = [
    "Authorization: Bearer abcdefghijklmnop",
    "Authorization: Bearer authentication",
    "Authorization: Basic dXNlcjpwYXNzd29yZA==",
    "Basic configuration is fine",
    "curl -H 'Authorization: Basic dXNlcjpwYXNzd29yZA===' x",
    "mysql -uroot -pS3cret -h db",
    "mysql -u root -p S3cret",
    "ssh -p 2222 host",
    "redis-cli -a S3cret ping; ls -a",
    'sh -c "mysqladmin -pS3cret status"',
    "/usr/bin/mongosh -p S3cret",
    "kind: ConfigMap\ndata:\n  password: hunter2\n  color: blue",
    "kind: Secret\ndata:\n  color: Ymx1ZQ==",
    "data:\n  anything: x",
    "items:\n- kind: Secret\n  data:\n    a: b\n- kind: ConfigMap\n  data:\n    a: b",
    "Data\n====\npassword:\n----\nhunter2\nmore\n\nuser:\n----\nbob\n\nBinaryData\n====",
    'metadata:\n  annotations:\n    kubectl.kubernetes.io/last-applied-configuration: |\n      {"a":1}\n  name: x',
    "tls.key: |\n  -----BEGIN PRIVATE KEY-----\n  MIIE\n  -----END PRIVATE KEY-----\nnext: 1",
    "-----BEGIN RSA PRIVATE KEY-----\nMIIE\n",
    '{"data":{"a":"b"},"kind":"Secret"}',
    '{\\"data\\":{\\"a\\":1}}',
    '{"name":"DB_PASSWORD","value":"x"}',
    '{"value":"x","name":"API_TOKEN"}',
    "map[password:cGFzc3dvcmQ= user:bob]",
    'msg="login\\npassword: x\\nuser: bob"',
    "image: registry.example.com/auth:1.2.3",
    "vault.hashicorp.com/agent-inject-token: abc123",
    "AQBv5pRkAAAAABAAIbnP0fYNy9LQYUcxJXAtdA==",
    "aGVsbG8gd29ybGQgdGhpcyBpcyBhIGxvbmcgYmFzZTY0IHN0cmluZw",
    "abcdefghijklmnopqrstuvwxyzABCDEF0123456789",
    "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
    "--feature-gates=Foo=true",
    "x eyJabcdefghijk.abcdefghijk.abcde y",
    "aeyJabcdefghijk.abcdefghijk.abcde",
    "https://user@host/ and ftp://a:b@c and HTTP://U:P@H",
    '"secrets:list": allowed',
    "'postgres://app:hunter2@db': enabled",
    "line one\r\npassword: x\rnext",
    // A Basic token is one only where it ends: no token character after its padding.
    "sent Basic dXNlcjpwYXNzd29yZA==abc to the proxy",
    "sent Basic dXNlcjpwYXNzd29yZA=x to the proxy",
    "sent Basic dXNlcjpwYXNzd29yZA==== to the proxy",
    "sent Basic dXNlcjpwYXNzd29yZA== to the proxy",
    // The i flag without u folds ASCII letters only: a long s is no s, the Kelvin sign no k.
    "dbpass\u017f: hunter2",
    "\u017fecret: hunter2",
    "api_\u212aey: hunter2",
    "pa\u017f\u017fword=hunter2",
  ];
  // Every tool with a short password flag, every exempt value, base64 at its edges.
  const tools = [
    ["mysql", "p"],
    ["mysqladmin", "p"],
    ["mysqldump", "p"],
    ["mysqlcheck", "p"],
    ["mysqlimport", "p"],
    ["mysqlshow", "p"],
    ["mysqlpump", "p"],
    ["mysqlsh", "p"],
    ["mariadb", "p"],
    ["mariadb-admin", "p"],
    ["mariadb-dump", "p"],
    ["mariadb-check", "p"],
    ["mariadb-import", "p"],
    ["mongo", "p"],
    ["mongosh", "p"],
    ["mongodump", "p"],
    ["mongorestore", "p"],
    ["mongoexport", "p"],
    ["mongoimport", "p"],
    ["mongostat", "p"],
    ["mongotop", "p"],
    ["sshpass", "p"],
    ["redis-cli", "a"],
    ["keydb-cli", "a"],
    ["valkey-cli", "a"],
    ["psql", "p"],
  ];
  for (const [tool, letter] of tools) {
    for (const other of ["p", "a"]) {
      shapes.push(`${tool} -${other}S3cret x`);
      shapes.push(`${tool} -${other} S3cret`);
      shapes.push(
        `command:\n- ${tool}\n- -${other}S3cret\n- -${other}\n- S3cret`,
      );
      shapes.push(`["${tool}","-${other}","S3cret"]`);
    }
    shapes.push(`${letter}`);
  }
  for (const exempt of [
    "",
    '""',
    "''",
    "null",
    "~",
    "{}",
    "[]",
    "{",
    "[",
    "<none>",
    "<nil>",
    "<unset>",
    "<invalid>",
    "<empty>",
    "<set to the key 'a' in secret 'b'>",
    "[redacted]",
    '"[redacted-jwt]"',
  ]) {
    shapes.push(`password: ${exempt}`);
    shapes.push(`password=${exempt}`);
    shapes.push(`  - name: DB_PASSWORD\n    value: ${exempt}`);
    shapes.push(`{"token":"${exempt.replace(/"/g, "")}"}`);
    shapes.push(`--password ${exempt}`);
  }
  const mixed = "aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF";
  for (const length of [3, 4, 5, 30, 31, 32, 33, 34]) {
    const run = mixed.repeat(2).slice(0, length);
    shapes.push(`v ${run} w`);
    shapes.push(`v ${run}= w`);
    shapes.push(`v ${run}== w`);
    shapes.push(`v ${run}=== w`);
    shapes.push(`v ${run.toLowerCase()} ${run.toUpperCase()}=`);
    shapes.push(`Basic ${run}`);
    shapes.push(`Bearer ${run}`);
  }
  return texts.concat(shapes);
}

function syntheticResourceTexts() {
  const cases = [];
  const add = (resourceType, program, text) => {
    cases.push({ resourceType, program, text });
  };
  for (const text of [
    '[{"Config":{"Env":["A=1","B=","C","=x","D=a=b"]}}]',
    '"{\\"Env\\": [\\"A=1\\", \\"B=\\\\\\"q\\"]}"',
    '"Env":["A=1"',
    "ContainerSpec:\n Image: x\n Env:\t\tA=1 B=two words C=\n  more=lines\n Dir: /x",
    " Env:  A=1 B=2",
    "ID: x\nContainerSpec:\r\n Env: A=1\r\n Init: false\r",
  ]) {
    add("DockerHost", "docker", text);
  }
  for (const text of [
    "[client.admin]\n\tkey = AQBv5pRkAAAAABAAIbnP0fYNy9LQYUcxJXAtdA==\n",
    "key: [redacted]\nkey: x",
    '{"entity":"client.x","key":"AQBv5pRkAAAAABAAIbnP0fYNy9LQYUcxJXAtdA=="}',
    '{"val":"secret","value":""}',
    'audit: config-key set mgr/dashboard/pw {\\"val\\": \\"pw1\\"}',
    "  cluster:\n    id:     3f1b6c44-1234-4abc-9def-0123456789ab\n    health: HEALTH_OK\n\n  services:\n    mon: 3 daemons\n\n  data:\n    pools:   2 pools, 33 pgs\n    objects: 10 objects\n    usage:   1 GiB used\n    pgs:     33 active+clean\n",
    "  cluster:\n    id:     3f1b6c44-1234-4abc-9def-0123456789ab\n  services:\n  data:\n    secret: x\n",
  ]) {
    add("CephCluster", "ceph", text);
  }
  for (const text of [
    '[{"key":"guestinfo.userdata","value":"I2Nsb3Vk"},{"key":"tools.version","value":"12"}]',
    '{"value":{"_typeName":"string","_value":"x"},"key":"guestinfo.metadata"}',
    '{Key: "guestinfo.ovfEnv", Value: "<xml/>"}',
    "guestinfo.userdata:  I2Nsb3VkLWNvbmZpZw==\nGuestInfo.Other = x\nguestinfo.empty:",
    '{"sessionId":"52f1","ticket":"","cloneTicket":"cst-1"}',
  ]) {
    add("VMwareVCenter", "govc", text);
  }
  for (const text of [
    '{"cipassword":"pw","password":"","keyring":"[redacted]"}',
    '"{\\"encryption-key\\":\\"k1\\"}"',
    '[{"key":"cipassword","value":"pw","pending":"pw2"},{"key":"name","value":"vm"}]',
    "cipassword: pw\n- password = x\nkeyring k\nname vm",
    "│ cipassword │ pw │\n│ name │ vm │\n| api_token | t | u |",
  ]) {
    add("ProxmoxCluster", "pvesh", text);
  }
  for (const [program, text] of [
    [
      "ps",
      "root 1 java -Dapp.db.password=x --token abc --user bob:pw -u 1000:1000 PASSWORD=y",
    ],
    ["top", "  101 postgres  postgres: --password=  x"],
    ["systemctl", "  └─42 /usr/bin/app --api-key k1 --port 80"],
    [
      "journalctl",
      '{"MESSAGE":"started app --password x","_PID":"42","10":"a"}',
    ],
    ["journalctl", "Dec 18 app[1]: login --token abc"],
    ["journalctl", '{"MESSAGE":"nothing here"}'],
  ]) {
    add("Host", program, text);
  }
  for (const text of [
    '{"user_data": "I2Nsb3VkLWNvbmZpZw==", "adminPass": null, "direct_url": "rbd://x"}',
    "| user_data | I2Nsb3Vk |\n| provider_auth | CHAP u p |",
    "admin_pass=pw1 next\nuserdata: 1234",
    "token gAAAAABk" + "x".repeat(60) + " end",
  ]) {
    add("OpenStackCloud", "openstack", text);
  }
  for (const text of [
    '{\n  "xenStoreData": {\n    "vm-data/user-data": "I2Nsb3Vk"\n  },\n  "cloud-config": {\n    "a": 1\n  },\n  "xo:sdn-controller:psk": "k"\n}',
    "https://abcdefghijklmnopqrstuvwxyzABCDEFG0123456789@xo.example.net/",
    "token Abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG end",
  ]) {
    add("XcpNgPool", "xo-cli", text);
  }
  return cases;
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
  for (const text of syntheticGenericTexts()) {
    record("kubectl", text, { text });
  }
  for (const data of syntheticResourceTexts()) {
    recordResourceCall(data);
  }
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
