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
    more: () => {
      return cloudCases("aws");
    },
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
    more: () => {
      return cloudCases("azure");
    },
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
    more: () => {
      return cloudCases("gcp");
    },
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

/*
 * The cloud's own tests write most of their commands as templates, which
 * stringLiterals cannot read: every operation of the catalog (its aliases and
 * the dry run of each change included) is tried on ids of every kind of
 * resource, odd ids and ids of the other clouds, and with every flag's edge
 * values written each way the grammar reads or refuses.
 */
const CloudCatalog = require(path.join(POLICY_DIR, "CloudOperationCatalog.ts"));
const CloudPolicies = require(path.join(POLICY_DIR, "CloudCommandPolicy.ts"));

const CLOUD_STAND_INS = {
  aws: CloudPolicies.AwsCloudCommandPolicy.allowlistStandIns,
  azure: CloudPolicies.AzureCloudCommandPolicy.allowlistStandIns,
  gcp: CloudPolicies.GcpCloudCommandPolicy.allowlistStandIns,
};

const AZURE_GROUP =
  "/subscriptions/00000000-0000-0000-0000-0000000000ab/resourceGroups/prod/providers";
const LONG_NAME = "a".repeat(70);

const CLOUD_IDS = {
  aws: [
    "arn:aws:rds:us-east-1:123456789012:db:orders",
    "arn:aws:rds:us-east-1:123456789012:cluster:orders",
    "arn:aws:rds:us-east-1:123456789012:db:1orders",
    "arn:aws:elasticloadbalancing:us-east-1:123456789012:targetgroup/web/0123456789abcdef",
    "arn:aws:elasticloadbalancing:us-east-1:123456789012:loadbalancer/app/web/0123456789abcdef",
    "arn:aws:elasticloadbalancing:us-east-1:123456789012:loadbalancer/net/web/0123456789abcdef",
    "arn:aws:elasticloadbalancing:us-east-1:123456789012:loadbalancer/gwy/web/0123456789abcdef",
    "arn:aws:elasticloadbalancing:us-east-1:123456789012:targetgroup/web/0123456789ABCDEF",
    "arn:aws:lambda:us-east-1:123456789012:function:fn:7",
    "arn:aws:lambda:us-east-1:123456789012:function:fn:live",
    "arn:aws:lambda:us-east-1:123456789012:function:fn:a.b",
    "arn:aws:lambda:us-east-1:123456789012:function:fn:a:b",
    "arn:aws:s3:::my-bucket",
    "arn:aws:logs:us-east-1:123456789012:log-group:/aws/lambda/fn",
    "arn:aws-us-gov:ec2:us-gov-west-1:123456789012:instance/i-0123456789abcdef0",
    "arn:aws-iso-b:ec2:us-isob-east-1:123456789012:instance/i-01234567",
    "arn:aws-cn:ecs:cn-north-1:123456789012:service/prod/web",
    "arn:aws:ecs:us-east-1:210987654321:service/prod/web",
    "arn:aws:ecs:us-east-1:123456789012:service/prod/web/extra",
    "arn:aws:ecs:us-east-1:123456789012:service/web",
    "arn:aws:ec2:us-east-1:123456789012:instance/i-123",
    "arn:aws:ec2:us-east-1:123456789012:instance/i-0123456789ABCDEF0",
    "arn:aws:EC2:us-east-1:123456789012:instance/i-01234567",
    "arn:aws:ec2:useast1:123456789012:instance/i-01234567",
    "arn:aws:ec2:us-east-1:12345678901:instance/i-01234567",
    "arn:aws:ec2:us-east-123:123456789012:instance/i-01234567",
    "arn:aws:autoscaling:us-east-1:123456789012:autoScalingGroup:00000000-0000-0000-0000-00000000000A:autoScalingGroupName/web",
    "arn:aws:autoscaling:us-east-1:123456789012:autoScalingGroup:00000000-0000-0000-0000-000000000001:web",
    "arn:aws:sqs:us-east-1:123456789012:orders.fifo",
    "arn:aws:sqs:us-east-1:123456789012:orders.dlq",
    "arn:aws:apprunner:us-east-1:123456789012:service/web/0123456789abcdef0123456789abcdef",
    "arn:aws:apprunner:us-east-1:123456789012:service/web/0123456789abcdef",
    "arn:aws:elasticbeanstalk:us-east-1:123456789012:environment/my-app/my-env",
    "arn:aws:elasticbeanstalk:us-east-1:123456789012:environment/my-app/-env-",
    "arn:aws:elasticbeanstalk:us-east-1:123456789012:application/my-app",
    "arn:aws",
    "arn:",
    "arn:aws:ec2:us-east-1:123456789012",
    `arn:aws:ec2:us-east-1:123456789012:instance/${LONG_NAME}`,
  ],
  azure: [
    "/SUBSCRIPTIONS/00000000-0000-0000-0000-0000000000AB/RESOURCEGROUPS/Prod/PROVIDERS/MICROSOFT.WEB/SITES/Web",
    `${AZURE_GROUP}/Microsoft.Sql/servers/sql-1/failoverGroups/fg-1`,
    `${AZURE_GROUP}/Microsoft.Sql/servers/sql-1`,
    `${AZURE_GROUP}/Microsoft.Web/sites/web/slots/staging`,
    `${AZURE_GROUP}/Microsoft.Storage/storageAccounts/acct`,
    `${AZURE_GROUP}/Microsoft.Compute/virtualMachines/vm(1)`,
    `${AZURE_GROUP}/Microsoft.Compute/virtualMachines`,
    "/subscriptions/00000000-0000-0000-0000-0000000000ab/resourceGroups/prod./providers/Microsoft.Compute/virtualMachines/vm",
    "/subscriptions/not-a-guid/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/vm",
    "/subscriptions/00000000-0000-0000-0000-0000000000ab/resourceGroups/prod/Microsoft.Compute/virtualMachines/vm",
    "/subscriptions/00000000-0000-0000-0000-0000000000ab/resourceGroups/prod/providers/Microsoft/virtualMachines/vm",
    "/subscriptions/00000000-0000-0000-0000-0000000000ab/resourceGroups/prod/providers/Microsoft.Compute.Extra.More.Deep/virtualMachines/vm",
    `${AZURE_GROUP}/Microsoft.Web/sites/a/b/c/d/e/f`,
    `${AZURE_GROUP}/Microsoft.Web/sites/${LONG_NAME}`,
    "subscriptions/00000000-0000-0000-0000-0000000000ab/resourceGroups/prod/providers/Microsoft.Web/sites/web",
  ],
  gcp: [
    "//compute.googleapis.com/projects/stand-in/regions/us-central1/instanceGroupManagers/group-1",
    "//compute.googleapis.com/projects/stand-in/regions/us-central1/instances/vm-1",
    "//sqladmin.googleapis.com/projects/stand-in/instances/sql-1",
    "//compute.googleapis.com/projects/123456789012/zones/us-central1-a/instances/vm-1",
    "//compute.googleapis.com/projects/stand-in/zones/us-central1-a/instances/Vm-1",
    "//compute.googleapis.com/projects/stand-in/zones/us-central123-a/instances/vm-1",
    "//compute.googleapis.com/projects/stand-in/zones/uscentral1-a/instances/vm-1",
    "//storage.googleapis.com/projects/_/buckets/b",
    "//storage.googleapis.com/projects/my-project/buckets/b",
    "//appengine.googleapis.com/apps/my-project/services/default",
    "//appengine.googleapis.com/apps/my-project/services/-default",
    "//appengine.googleapis.com/projects/my-project/services/default",
    "//run.googleapis.com/projects/my-project/locations/us-central1/services/Web",
    "//run.googleapis.com/projects/my-project/locations/us-central1/services/web/revisions/r1",
    "//Run.googleapis.com/projects/my-project/locations/us-central1/services/web",
    "//run.googleapis.com/projects/abc/locations/us-central1/services/web",
    "/run.googleapis.com/projects/my-project/locations/us-central1/services/web",
    "//run.example.com/projects/my-project/locations/us-central1/services/web",
    `//compute.googleapis.com/projects/stand-in/zones/us-central1-a/instances/${LONG_NAME}`,
  ],
};

const CLOUD_ODD_IDS = [
  "i-0123456789abcdef0",
  "web",
  "-",
  "RESOURCE",
  "*",
  "__proto__",
];

// The words of one command line, quoted as the tokenizer reads them back.
function commandOf(words) {
  return renderResourceDisplayCommand(words);
}

function cloudCases(provider) {
  const commands = [];
  const argvs = [];
  const ids = [
    ...CLOUD_STAND_INS[provider].slice(0, CLOUD_STAND_INS[provider].length / 2),
    ...CLOUD_IDS[provider],
    ...CLOUD_ODD_IDS,
    // The first id of each other cloud.
    ...["aws", "azure", "gcp"]
      .filter((other) => {
        return other !== provider;
      })
      .map((other) => {
        return CLOUD_STAND_INS[other][0];
      }),
  ];
  // One id of each kind of resource the catalog reads out of an id, and one of none.
  const idOfKind = {};
  for (const id of ids) {
    const parsed = CloudCatalog.parseCloudResourceId(provider, id);
    if (parsed.ok) {
      const kind = parsed.resource.kind || "(none)";
      if (!(kind in idOfKind)) {
        idOfKind[kind] = id;
      }
    }
  }

  // Every operation on every id; each alias on one id of each kind.
  for (const operation of CloudCatalog.CLOUD_OPERATIONS) {
    commands.push(commandOf(["cloud", operation.name]));
    commands.push(commandOf(["cloud", operation.name.toUpperCase()]));
    for (const id of ids) {
      commands.push(commandOf(["cloud", operation.name, id]));
    }
    for (const alias of operation.aliases) {
      commands.push(commandOf(["cloud", alias]));
      for (const id of Object.values(idOfKind)) {
        commands.push(commandOf(["cloud", alias, id]));
      }
    }
  }

  const requiredOf = (operation) => {
    const words = [];
    for (const flag of operation.flags) {
      if (!flag.required) {
        continue;
      }
      if (flag.kind === CloudCatalog.CloudParamKind.Integer) {
        words.push(`--${flag.name}`, "2");
      } else if (flag.kind === CloudCatalog.CloudParamKind.Limit) {
        words.push(`--${flag.name}`, "none");
      } else if (flag.kind === CloudCatalog.CloudParamKind.SlotName) {
        words.push(`--${flag.name}`, "staging");
      } else if (flag.kind === CloudCatalog.CloudParamKind.Version) {
        words.push(`--${flag.name}`, "web:41");
      } else {
        words.push(`--${flag.name}`, "error");
      }
    }
    return words;
  };

  // Every operation, as it runs and as its dry run, on one id of each kind.
  for (const operation of CloudCatalog.CLOUD_OPERATIONS) {
    const subjects = operation.takesResource ? Object.values(idOfKind) : [null];
    for (const id of subjects) {
      const base =
        id === null ? ["cloud", operation.name] : ["cloud", operation.name, id];
      const required = requiredOf(operation);
      commands.push(commandOf([...base, ...required]));
      commands.push(
        commandOf(["cloud", "dry-run", ...base.slice(1), ...required]),
      );
      commands.push(commandOf(["cloud", "dry-run", ...base.slice(1)]));
    }
  }

  // Every flag's edge values and spellings, and the words around a command, on one id each
  // operation takes.
  const VALUE_WORDS = [
    "0",
    "1",
    "4",
    "01",
    "1.5",
    "abc",
    "none",
    "-1",
    "web:41",
    "$LATEST",
    "my slot",
    'a"b',
    "x".repeat(300),
  ];
  for (const operation of CloudCatalog.CLOUD_OPERATIONS) {
    const supported = operation.kinds.find((spec) => {
      return (
        spec.provider === provider && spec.kind !== "*" && idOfKind[spec.kind]
      );
    });
    const id = !operation.takesResource
      ? null
      : supported
        ? idOfKind[supported.kind]
        : ids[0];
    const base =
      id === null ? ["cloud", operation.name] : ["cloud", operation.name, id];
    const required = requiredOf(operation);
    for (const flag of operation.flags) {
      const values = [
        ...VALUE_WORDS,
        String(flag.maximum === undefined ? 1000 : flag.maximum),
        String((flag.maximum === undefined ? 1000 : flag.maximum) + 1),
      ];
      for (const value of values) {
        commands.push(commandOf([...base, `--${flag.name}`, value]));
      }
      for (const value of ["2", "0", "web:41", "none", ""]) {
        commands.push(commandOf([...base, `--${flag.name}=${value}`]));
      }
      commands.push(commandOf([...base, `--${flag.name}`]));
      commands.push(
        commandOf([...base, `--${flag.name}`, "4", `--${flag.name}`, "5"]),
      );
      commands.push(commandOf([...base, `--${flag.name.toUpperCase()}`, "4"]));
      commands.push(commandOf([...base, `--${flag.name}_x`, "4"]));
      commands.push(commandOf([...base, `-${flag.name[0]}`, "4"]));
    }
    for (const words of [
      ["cloud", operation.name, ...required, ...(id === null ? [] : [id])],
      [...base, "--", ...required],
      [...base, ...required, "--dry-run", "true"],
      [...base, ...required, "--region", "us-east-1"],
      [...base, ...required, "--profile=prod"],
      [...base, ...required, "--project", "p"],
      [...base, ...required, "--unknown", "1"],
      [...base, ...required, "--", "-x"],
      [...base, ...required, "extra"],
      [...base, ...required, "---"],
      [...base, ...required, "--="],
      [...base, ...required, "-"],
    ]) {
      commands.push(commandOf(words));
    }
  }

  // Words that are no operation: what the catalog never does, other names of its changes.
  const NEVER =
    CloudCatalog.CLOUD_OPERATIONS.length > 0
      ? [
          "delete",
          "terminate",
          "remove",
          "destroy",
          "rm",
          "purge",
          "purge-queue",
          "delete-service",
          "terminate-instance",
          "delete-instance",
          "iam",
          "attach-role-policy",
          "put-role-policy",
          "create-access-key",
          "create-role",
          "role-assignment",
          "add-iam-policy-binding",
          "set-iam-policy",
          "authorize-security-group-ingress",
          "security-group",
          "firewall",
          "nsg",
          "route-table",
          "open-port",
          "get-secret-value",
          "secret",
          "secrets",
          "kms",
          "decrypt",
          "get-parameter",
          "s3",
          "get-object",
          "put-object",
          "query",
          "scan",
          "sql",
          "exec",
          "run-command",
          "ssm",
          "ssh",
          "resize-instance",
          "modify-instance",
          "change-instance-type",
          "snapshot",
          "create-snapshot",
          "restore",
          "restore-db-instance",
          "set-min",
          "set-max",
          "update-auto-scaling-group",
          "update-environment",
          "rebuild-environment",
          "swap-environment-cnames",
          "pause-service",
          "resume-service",
          "restart",
          "force-new-deployment",
          "redeploy",
          "start-deployment",
          "restart-app-server",
          "migrate-traffic",
          "start",
          "start-instances",
          "start-vm",
          "stop",
          "stop-instances",
          "deallocate",
          "reboot",
          "reboot-instances",
          "reset",
          "scale",
          "set-desired-capacity",
          "update-service",
          "rollback",
          "roll-back",
          "failover",
          "put-function-concurrency",
          "redrive",
          "start-message-move-task",
          "get",
          "show",
          "status",
          "health",
          "describe-target-health",
          "quota",
          "log",
          "tail",
          "who-am-i",
          "get-caller-identity",
          "aws",
          "az",
          "gcloud",
          "logs",
          "Delete",
          "AWS",
          "constructor",
          "hasOwnProperty",
          "toString",
          "__proto__",
        ]
      : [];
  for (const word of NEVER) {
    commands.push(commandOf(["cloud", word]));
    commands.push(commandOf(["cloud", word, ids[0]]));
    commands.push(commandOf(["cloud", "dry-run", word, ids[0]]));
  }
  for (const words of [
    ["cloud", "dry-run"],
    ["cloud", "dry-run", "dry-run", ids[0]],
    ["cloud", "dry-run", "--count", "2"],
    ["cloud", "dry-run", "-x"],
    ["cloud", "whoami", "--dry-run", "x"],
    ["cloud", "whoami", ids[0]],
    ["cloud", "whoami", "--limit", "5"],
    ["cloud", "-x"],
    ["cloud", "--count=4"],
  ]) {
    commands.push(commandOf(words));
  }

  // Argvs a tokenizer would never make: words with spaces, quotes, control characters and long
  // ones that a refusal quotes cut.
  const ODD = [
    "a b",
    'a"b',
    "a\\b",
    "a\tb",
    "\u001b[31m",
    "été",
    `${"x".repeat(63)}\u{1F600}tail`,
    `${"x".repeat(62)}\u{1F600}tail`,
    "x".repeat(65),
    "\u{1F600}".repeat(40),
    "-".repeat(3),
    "--Count",
    "--count_=4",
    "--=x",
  ];
  for (const word of ODD) {
    argvs.push(["cloud", word]);
    argvs.push(["cloud", "describe", word]);
    argvs.push(["cloud", "scale-out", ids[0], "--count", word]);
    argvs.push(["cloud", "read-logs", ids[0], "--filter", word]);
    argvs.push(["cloud", "dry-run", word]);
  }
  const tooLong =
    provider === "aws"
      ? `arn:aws:s3:::${"b".repeat(1700)}`
      : provider === "azure"
        ? `${AZURE_GROUP}/Microsoft.Web/sites/${"w".repeat(1700)}`
        : `//storage.googleapis.com/projects/my-project/buckets/${"b".repeat(1700)}`;
  argvs.push(["cloud", "describe", tooLong]);

  return { commands, argvs };
}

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

  const more = tool.more ? tool.more() : { commands: [], argvs: [] };

  for (const command of more.commands) {
    commands.add(command);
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

  for (const argv of more.argvs) {
    const result = ResourceCommandPolicy.evaluateArgv({ resourceType, argv });
    argvCases.push({ argv, ...verdictOf(result, argv) });
  }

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

/*
 * The cloud catalog itself, entry for entry (what a verdict never shows: the
 * permissions, where each operation runs, its flags' defaults and its undo),
 * and what its helpers make of a change: the command that undoes it with each
 * value it may have replaced, and the lines an agent's output starts with.
 */
{
  const catalogLines = (items) => {
    return items
      .map((item) => {
        return JSON.stringify(item);
      })
      .join(",\n");
  };
  const undos = [];
  const REPLACED = [
    {},
    { count: "2" },
    { count: "02" },
    { version: "web:41" },
    { version: "-x" },
    { value: "none" },
    { value: "0" },
    { value: "15" },
    { state: "running" },
    { primary: "orders-1" },
    { count: "3", version: "7", extra: "x" },
  ];
  for (const provider of ["aws", "azure", "gcp"]) {
    const { commands } = cloudCases(provider);
    for (const command of commands) {
      const tokenized = tokenizeResourceCommand(command);
      if (!tokenized.argv) {
        continue;
      }
      const parsed = CloudCatalog.parseCloudCommand(provider, tokenized.argv);
      if (
        !parsed.ok ||
        !CloudCatalog.isCloudChangeOperation(parsed.command.operation)
      ) {
        continue;
      }
      for (const replaced of REPLACED) {
        undos.push({
          provider,
          argv: tokenized.argv,
          replaced,
          undo: CloudCatalog.getCloudUndoCommand({
            command: parsed.command,
            replaced,
          }),
        });
      }
    }
  }
  const unique = new Map();
  for (const undo of undos) {
    unique.set(JSON.stringify([undo.provider, undo.argv, undo.replaced]), undo);
  }
  const lines = [
    ...REPLACED.map((values) => {
      return { values, line: CloudCatalog.formatCloudReplacedValue(values) };
    }),
  ];
  const writePaths = [
    { state: "usable" },
    { state: "unset" },
    { state: "unusable", problem: "cannot-sign-in" },
    { state: "unusable", problem: "unreadable-setting" },
    { state: "unusable", problem: "another-account" },
    { state: "unusable" },
  ].map((writePath) => {
    return { writePath, line: CloudCatalog.formatCloudWritePath(writePath) };
  });
  const verdicts = ["would-run", "would-be-refused"].map((verdict) => {
    return { verdict, line: CloudCatalog.formatCloudDryRunVerdict(verdict) };
  });
  const catalog = [
    "{",
    `"kinds": [\n${catalogLines(CloudCatalog.CLOUD_RESOURCE_KINDS)}\n],`,
    `"operations": [\n${catalogLines([...CloudCatalog.CLOUD_OPERATIONS, CloudCatalog.CLOUD_DRY_RUN_OPERATION])}\n],`,
    `"undos": [\n${catalogLines([...unique.values()])}\n],`,
    `"replacedValueLines": [\n${catalogLines(lines)}\n],`,
    `"writePathLines": [\n${catalogLines(writePaths)}\n],`,
    `"dryRunLines": [\n${catalogLines(verdicts)}\n]`,
    "}",
  ].join("\n");
  fs.writeFileSync(
    path.join(FIXTURES_DIR, "cloud_catalog.json"),
    `${catalog}\n`,
  );
  process.stdout.write(`cloud_catalog: ${unique.size} undos\n`);
}
