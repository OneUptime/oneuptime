#!/usr/bin/env node
"use strict";

/*
 * Writes down what the TypeScript resource command policy says of every
 * command its own tests name. The resource AI agent and the server enforce the
 * Rust port of it (rust/crates/ou-resource-policy); the TypeScript policy
 * (packages/Common/Utils/AiRemediation/Resource) is the one Node ran, and the
 * one the Dashboard still checks allowlists with.
 *
 *   node Scripts/RustCodegen/GenerateResourcePolicyFixtures.js
 *
 * writes rust/crates/ou-resource-policy/tests/fixtures/<tool>.json, which a
 * Rust test holds the port to, verdict by verdict: the tier, the reason, the
 * verb, the targets, whether a person must approve, the arguments and the
 * display command; what an allowlist entry of the same words is refused with,
 * and whether it is broad; and, for a change, what the agent's write scope says
 * of it read-only, with its first target protected, and with write targets that
 * leave it out. Run it after changing the TypeScript policy or its tests.
 *
 * The commands are every string literal in the tool's test files that starts
 * with one of its programs, every example in its command guides, and, for each
 * program, a set of odd words evaluated as an argv.
 */

const fs = require("fs");
const Module = require("module");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "../..");
const FIXTURES_DIR = path.join(
  REPO_ROOT,
  "rust/crates/ou-resource-policy/tests/fixtures",
);
const TESTS_DIR = path.join(
  REPO_ROOT,
  "packages/Common/Tests/Utils/AiRemediation/Resource",
);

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

const POLICY_DIR = path.join(
  REPO_ROOT,
  "packages/Common/Utils/AiRemediation/Resource",
);

const ResourceCommandPolicy = require(
  path.join(POLICY_DIR, "ResourceCommandPolicy.ts"),
).default;
const { tokenizeResourceCommand, renderResourceDisplayCommand } = require(
  path.join(POLICY_DIR, "ResourceCommandPolicyCore.ts"),
);
const { AI_RESOURCE_TYPE_INFO } = require(
  path.join(
    REPO_ROOT,
    "packages/Common/Types/ResourceAiAgent/AiResourceType.ts",
  ),
);

/*
 * Each tool policy, the resource types it answers for (the first is the one
 * its commands are evaluated as) and the test files its commands come from.
 */
const TOOLS = [
  {
    name: "host",
    types: ["Host"],
    tests: ["HostCommandPolicy.test.ts"],
  },
  {
    name: "docker_engine",
    types: ["DockerHost", "PodmanHost"],
    tests: [
      "DockerEngineCommandPolicy.test.ts",
      "DockerCliGrammar.test.ts",
      "DockerOutputRedaction.test.ts",
    ],
  },
  {
    name: "docker_swarm",
    types: ["DockerSwarmCluster"],
    tests: ["DockerSwarmCommandPolicy.test.ts", "DockerCliGrammar.test.ts"],
  },
  {
    name: "proxmox",
    types: ["ProxmoxCluster"],
    tests: ["ProxmoxCommandPolicy.test.ts"],
  },
  {
    name: "govc",
    types: ["VMwareVCenter"],
    tests: ["GovcCommandPolicy.test.ts"],
  },
  {
    name: "ceph",
    types: ["CephCluster"],
    tests: ["CephCommandPolicy.test.ts", "CephOutputRedaction.test.ts"],
  },
  {
    name: "database",
    types: ["DatabaseServer"],
    tests: [
      "DatabaseCommandPolicy.test.ts",
      "DatabaseDiagnosticCatalog.test.ts",
    ],
  },
  {
    name: "cloud_aws",
    types: ["AwsAccount"],
    tests: [
      "CloudCommandPolicy.test.ts",
      "CloudOperationCatalog.test.ts",
      "CloudOperationCatalogAppPlatforms.test.ts",
      "CloudWritePath.test.ts",
      "CloudDryRun.test.ts",
    ],
  },
  {
    name: "cloud_azure",
    types: ["AzureSubscription"],
    tests: [
      "CloudCommandPolicy.test.ts",
      "CloudOperationCatalog.test.ts",
      "CloudOperationCatalogAppPlatforms.test.ts",
      "CloudWritePath.test.ts",
      "CloudDryRun.test.ts",
    ],
  },
  {
    name: "cloud_gcp",
    types: ["GoogleCloudProject"],
    tests: [
      "CloudCommandPolicy.test.ts",
      "CloudOperationCatalog.test.ts",
      "CloudOperationCatalogAppPlatforms.test.ts",
      "CloudWritePath.test.ts",
      "CloudDryRun.test.ts",
    ],
  },
  {
    name: "openstack",
    types: ["OpenStackCloud"],
    tests: [
      "OpenStackCommandPolicy.test.ts",
      "OpenStackCommandPolicyChanges.test.ts",
    ],
  },
  {
    name: "xcp_ng",
    types: ["XcpNgPool"],
    tests: ["XcpNgCommandPolicy.test.ts"],
  },
];

// Words that have broken parsers before: each is tried after every program.
const ODD_WORDS = [
  "",
  "-",
  "--",
  "---",
  "-=",
  "--=",
  "=",
  "-\\",
  "'",
  "*",
  "-*",
  "__proto__",
  "constructor",
  "toString",
  "hasOwnProperty",
];

// Every string a test file holds, as its cooked text.
function stringLiterals(file) {
  const source = ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.ES2022,
    true,
  );
  const found = [];
  const visit = (node) => {
    if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
      found.push(node.text);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return found;
}

// The backticked examples of a markdown guide.
function guideExamples(guide) {
  const examples = [];
  const regex = /`([^`]+)`/g;
  let match = regex.exec(guide);
  while (match) {
    examples.push(match[1]);
    match = regex.exec(guide);
  }
  return examples;
}

function startsWithProgram(text, programs) {
  const first = text.trimStart().split(/[ \t]/)[0] || "";
  return programs.includes(first);
}

// The verdict, with what equals its default left out.
function verdictOf(result, argv) {
  const verdict = {
    tier: result.tier,
    reason: result.reason,
    verb: result.verb,
    targets: result.targets,
  };
  if (result.requiresHuman === true) {
    verdict.requiresHuman = true;
  }
  const defaultProgram = argv ? argv[0] || "" : "";
  const defaultArgs = argv ? argv.slice(1) : [];
  const defaultDisplay = argv ? renderResourceDisplayCommand(argv) : "";
  if (result.program !== defaultProgram) {
    verdict.program = result.program;
  }
  if (JSON.stringify(result.args) !== JSON.stringify(defaultArgs)) {
    verdict.args = result.args;
  }
  if (result.displayCommand !== defaultDisplay) {
    verdict.displayCommand = result.displayCommand;
  }
  return verdict;
}

// What the write scope says of a change, in three postures.
function scopeOf(result, resourceType) {
  if (result.tier !== "SafeWrite" && result.tier !== "RiskyWrite") {
    return undefined;
  }
  const refusal = (posture) => {
    return ResourceCommandPolicy.getWriteScopeRefusal({
      result,
      resourceType,
      ...posture,
    });
  };
  return {
    readOnly: refusal({
      allowWrites: false,
      writeTargets: [],
      protectedTargets: [],
    }),
    firstTargetProtected: refusal({
      allowWrites: true,
      writeTargets: [],
      protectedTargets: result.targets.length > 0 ? [result.targets[0]] : [],
    }),
    outsideWriteTargets: refusal({
      allowWrites: true,
      writeTargets: ["placeholder-target-*"],
      protectedTargets: [],
    }),
  };
}

for (const tool of TOOLS) {
  const resourceType = tool.types[0];
  const programs = AI_RESOURCE_TYPE_INFO[resourceType].programs;
  const commands = new Set();

  for (const testFile of tool.tests) {
    const file = path.join(TESTS_DIR, testFile);
    if (!fs.existsSync(file)) {
      throw new Error(`${testFile} is not in ${TESTS_DIR}`);
    }
    for (const text of stringLiterals(file)) {
      if (text.length <= 2000 && startsWithProgram(text, programs)) {
        commands.add(text);
      }
    }
  }

  for (const guide of [
    ResourceCommandPolicy.getReadCommandGuide(resourceType),
    ResourceCommandPolicy.getWriteCommandGuide(resourceType),
  ]) {
    for (const example of guideExamples(guide)) {
      if (startsWithProgram(example, programs)) {
        commands.add(example);
        commands.add(example.replace(/\bUNIT\b/g, "nginx.service"));
      }
    }
  }

  for (const testCommand of AI_RESOURCE_TYPE_INFO[resourceType].testCommands) {
    commands.add(testCommand);
  }

  const cases = [];

  for (const command of [...commands].sort()) {
    const tokenized = tokenizeResourceCommand(command);
    const result = ResourceCommandPolicy.evaluateCommand({
      resourceType,
      command,
    });
    const entry = {
      command,
      ...verdictOf(result, tokenized.argv),
      allowlistProblem: ResourceCommandPolicy.describeAllowlistPatternProblem({
        resourceType,
        pattern: command,
      }),
      broad: ResourceCommandPolicy.isBroadAllowlistPattern({
        resourceType,
        pattern: command,
      }),
    };
    const scope = scopeOf(result, resourceType);
    if (scope) {
      entry.scope = scope;
    }
    cases.push(entry);
  }

  const argvCases = [];

  for (const program of programs) {
    for (const word of ODD_WORDS) {
      for (const argv of [
        [program, word],
        [program, word, word],
        [program, "-n", word],
        [program, word, "-n"],
      ]) {
        const result = ResourceCommandPolicy.evaluateArgv({
          resourceType,
          argv,
        });
        argvCases.push({ argv, ...verdictOf(result, argv) });
      }
    }
  }

  // One case a line: the fixture stays small, and a change to one verdict is one line of a diff.
  const lines = (items) => {
    return items
      .map((item) => {
        return JSON.stringify(item);
      })
      .join(",\n");
  };
  const fixture = [
    "{",
    `"tool": ${JSON.stringify(tool.name)},`,
    `"resourceTypes": ${JSON.stringify(tool.types)},`,
    `"readCommandGuide": ${JSON.stringify(ResourceCommandPolicy.getReadCommandGuide(resourceType))},`,
    `"writeCommandGuide": ${JSON.stringify(ResourceCommandPolicy.getWriteCommandGuide(resourceType))},`,
    `"commands": [\n${lines(cases)}\n],`,
    `"argvs": [\n${lines(argvCases)}\n]`,
    "}",
  ].join("\n");

  fs.mkdirSync(FIXTURES_DIR, { recursive: true });
  fs.writeFileSync(
    path.join(FIXTURES_DIR, `${tool.name}.json`),
    `${fixture}\n`,
  );
  process.stdout.write(
    `${tool.name}: ${cases.length} commands, ${argvCases.length} argvs\n`,
  );
}
