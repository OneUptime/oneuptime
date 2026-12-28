#!/usr/bin/env node
"use strict";

/*
 * Writes down, for the Rust server, the closed catalog of cloud operations
 * OneUptime AI may run on an AWS account, an Azure subscription or a Google
 * Cloud project, and the words that refuse everything else. The Dashboard
 * checks a cloud account's AI command allowlist with the TypeScript one
 * (packages/Common/Utils/AiRemediation/Resource); the server refuses the same
 * entries in the same words when they are saved
 * (ou_model_hooks::resource_ai_access).
 *
 *   node Scripts/RustCodegen/GenerateCloudOperationCatalog.js
 *
 * writes
 *   rust/crates/ou-model-hooks/src/resource_ai_access/cloud_catalog.json
 *     the catalog: its kinds of resource, its operations with their flags,
 *     and what each wrong word is answered;
 *   rust/crates/ou-model-hooks/tests/fixtures/ai_command_allowlists.json
 *     allowlist entries with what the TypeScript policy says of each, which a
 *     Rust test holds the server to.
 *
 * Run it after changing the TypeScript catalog.
 */

const fs = require("fs");
const Module = require("module");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "../..");
const COMMON = path.join(REPO_ROOT, "packages/Common");
const CRATE = path.join(REPO_ROOT, "rust/crates/ou-model-hooks");
const CATALOG_OUT = path.join(
  CRATE,
  "src/resource_ai_access/cloud_catalog.json",
);
const ENTRIES_OUT = path.join(
  CRATE,
  "tests/fixtures/ai_command_allowlists.json",
);

// What the catalog keeps to itself, and this script reads beside its exports.
const PRIVATE_CONSTANTS = {
  "CloudOperationCatalog.ts": ["NEVER_OPERATIONS", "ALIASES_OF_CHANGES"],
};

Module._extensions[".ts"] = (module, filename) => {
  const compiled = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
    },
    fileName: filename,
  }).outputText;
  const kept = (PRIVATE_CONSTANTS[path.basename(filename)] || [])
    .map((name) => {
      return `exports.${name} = ${name};`;
    })
    .join("\n");

  module._compile(`${compiled}\n${kept}\n`, filename);
};

const policies = path.join(COMMON, "Utils/AiRemediation/Resource");
const catalog = require(path.join(policies, "CloudOperationCatalog.ts"));
const cloudPolicies = require(path.join(policies, "CloudCommandPolicy.ts"));
const ResourceCommandPolicy = require(
  path.join(policies, "ResourceCommandPolicy.ts"),
).default;
const { ALL_AI_RESOURCE_TYPES, AI_RESOURCE_TYPE_INFO } = require(
  path.join(COMMON, "Types/ResourceAiAgent/AiResourceType.ts"),
);
const { RESOURCE_AI_ALLOWLIST_EXAMPLES } = require(
  path.join(COMMON, "Types/AI/ResourceAiAccessPermissions.ts"),
);

const STAND_INS = {
  aws: cloudPolicies.AwsCloudCommandPolicy.allowlistStandIns,
  azure: cloudPolicies.AzureCloudCommandPolicy.allowlistStandIns,
  gcp: cloudPolicies.GcpCloudCommandPolicy.allowlistStandIns,
};

const CLOUD_TYPES = {
  aws: "AwsAccount",
  azure: "AzureSubscription",
  gcp: "GoogleCloudProject",
};

function writeCatalog() {
  const flag = (param) => {
    return {
      name: param.name,
      kind: param.kind,
      valueLabel: param.valueLabel,
      description: param.description,
      ...(param.minimum === undefined ? {} : { minimum: param.minimum }),
      ...(param.maximum === undefined ? {} : { maximum: param.maximum }),
      required: param.required,
      ...(param.kinds ? { kinds: param.kinds } : {}),
    };
  };

  return {
    kinds: catalog.CLOUD_RESOURCE_KINDS.map((kind) => {
      return {
        provider: kind.provider,
        kind: kind.kind,
        displayName: kind.displayName,
      };
    }),
    operations: catalog.CLOUD_OPERATIONS.map((operation) => {
      return {
        name: operation.name,
        aliases: operation.aliases,
        summary: operation.summary,
        takesResource: operation.takesResource,
        kinds: operation.kinds.map((kind) => {
          return {
            provider: kind.provider,
            kind: kind.kind,
            tier: kind.tier,
            requiresHuman: kind.requiresHuman,
            apiCall: kind.apiCall,
          };
        }),
        flags: operation.flags.map(flag),
      };
    }),
    neverOperations: catalog.NEVER_OPERATIONS,
    aliasesOfChanges: catalog.ALIASES_OF_CHANGES,
    standIns: STAND_INS,
  };
}

// A valid value of a flag, and some that are not.
function flagValues(param) {
  switch (param.kind) {
    case "Integer":
      return ["1", "4", "0", "04", "-1", "1001", "99999999", "four", "4.5"];
    case "Limit":
      return ["none", "1", "10", "0", "10001", "None"];
    case "Version":
      return ["web:41", "$LATEST", "-x", "a b", "'a b'", "a/b", "web--1"];
    case "SlotName":
      return ["staging", "stag_ing", "-staging", "a".repeat(60)];
    default:
      return ["error", "'out of memory'", "'a\"b'", "' '"];
  }
}

// Ids that are not ones their cloud writes, or of a kind no change takes.
const OTHER_IDS = {
  aws: [
    "web",
    "arn:aws:ecs",
    "arn:aws:ecs:us-east-1:123456789012:service/web",
    "arn:aws:ecs:us-east-1:12345678901:service/prod/web",
    "arn:aws:ecs:useast1:123456789012:service/prod/web",
    "arn:aws:ec2:us-east-1:123456789012:instance/i-0123",
    "arn:aws:ec2:us-east-1:123456789012:instance/i-01234567",
    "arn:aws:lambda:us-east-1:123456789012:function:web:7",
    "arn:aws:lambda:us-east-1:123456789012:function:web:$LATEST",
    "arn:aws:lambda:us-east-1:123456789012:function:web:bad.alias",
    "arn:aws:s3:::my-bucket",
    "arn:aws:elasticloadbalancing:us-east-1:123456789012:targetgroup/web/0123456789abcdef",
    "arn:aws:elasticloadbalancing:us-east-1:123456789012:loadbalancer/app/web/0123456789abcdef",
    "arn:aws-us-gov:sqs:us-gov-west-1:123456789012:orders.fifo",
    "arn:other:sqs:us-east-1:123456789012:orders",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Web/sites/web",
  ],
  azure: [
    "web",
    "/subscriptions/1/resourceGroups/prod/providers/Microsoft.Web/sites/web",
    "/SUBSCRIPTIONS/00000000-0000-0000-0000-00000000000A/resourcegroups/prod/PROVIDERS/microsoft.web/Sites/web",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod./providers/Microsoft.Web/sites/web",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Web/sites",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Web/sites/web/slots/staging",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Storage/storageAccounts/files",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Web/sites/web",
  ],
  gcp: [
    "web",
    "//run.googleapis.com/projects/p/locations/us-central1/services/web",
    "//run.googleapis.com/projects/my-project/locations/us-central1/services/Web",
    "//run.example.com/projects/my-project/locations/us-central1/services/web",
    "//sqladmin.googleapis.com/projects/my-project/instances/orders",
    "//compute.googleapis.com/projects/my-project/regions/us-central1/instanceGroupManagers/web",
    "//compute.googleapis.com/projects/my-project/zones/us-central1/instances/web",
    "//storage.googleapis.com/projects/_/buckets/files",
    "//appengine.googleapis.com/projects/my-project/services/web",
  ],
};

const OTHER_COMMANDS = [
  "cloud",
  "cloud restart-service",
  "cloud * x",
  "cloud --count 2 x",
  "cloud aws ecs update-service",
  "cloud delete *",
  "cloud Purge-Queue *",
  "cloud restart *",
  "cloud update-service *",
  "cloud Restart-Service *",
  "cloud frobnicate *",
  "cloud whoami *",
  "cloud whoami --region x",
  "cloud describe *",
  "cloud events *",
  "cloud logs * --filter error",
  "cloud dry-run restart-service *",
  "cloud dry-run describe *",
  "cloud dry-run dry-run restart-service *",
  "cloud dry-run --count *",
  "cloud scale-out * --count *",
  "cloud scale-out * --count=4",
  "cloud scale-out * --count=",
  "cloud scale-out * --count",
  "cloud scale-out * --count --force",
  "cloud scale-out * --count 2 --count 3",
  "cloud scale-out * --Count 2",
  "cloud scale-out * --no_such 2",
  "cloud scale-out * --region us-east-1 --count 2",
  "cloud scale-out * --dry-run --count 2",
  "cloud scale-out * -c 2",
  "cloud scale-out -- * --count 2",
  "cloud scale-out * * --count 2",
  "cloud restart-service * * *",
];

// Entries for any kind of resource, judged before its own commands are.
const ANY_COMMANDS = [
  "",
  "   ",
  "x".repeat(501),
  "sudo systemctl restart nginx",
  "/usr/bin/doas docker stop web",
  "docker stop web | cat",
  "docker stop web; docker rm web",
  "docker stop web && true",
  "docker stop web > /tmp/x",
  "docker stop `hostname`",
  'docker stop "$(hostname)"',
  "docker stop $(hostname)",
  "docker stop 'web",
  "docker stop\nweb",
  "kubectl delete pod web",
  "nginx -s reload",
  `docker stop ${"a ".repeat(70)}`,
];

/*
 * For every kind but a cloud account, entries its own command policy judges
 * (describeAllowlistPatternProblem runs each through the tool's policy, with
 * stand-ins for each *): reads, which pre-approve nothing; changes, with a *
 * where a word varies; changes that always ask a person, refused where the
 * tool asks for that; and commands the policy denies.
 */
const DOCKER_COMMANDS = [
  "docker ps -a",
  "docker logs --tail 100 web",
  "docker restart web",
  "docker restart *",
  "docker stop web",
  "docker rm -f web",
  "docker exec web sh",
  "docker system prune -af",
  "docker update --restart always web",
];

const POLICY_COMMANDS = {
  Host: [
    "systemctl status nginx",
    "systemctl restart nginx",
    "systemctl restart *",
    "systemctl reload nginx.service",
    "systemctl stop *",
    "systemctl reboot now",
    "journalctl -u nginx -n 100",
    "kill -HUP 1234",
    "kill -9 *",
    "cat /etc/shadow",
    "df -h /",
  ],
  DockerHost: DOCKER_COMMANDS,
  PodmanHost: DOCKER_COMMANDS,
  DockerSwarmCluster: [
    "docker service ls",
    "docker service update --force web",
    "docker service scale web=3",
    "docker service scale *",
    "docker node update --availability drain node-1",
    "docker service rm web",
  ],
  ProxmoxCluster: [
    "pvesh get /cluster/resources",
    "pvesh create /nodes/pve1/qemu/100/status/start",
    "pvesh create /nodes/*/qemu/*/status/reboot",
    "pvesh create /nodes/pve1/qemu/100/status/stop",
    "pvesh create /nodes/pve1/qemu/100/migrate --target pve2",
    "pvesh delete /nodes/pve1/qemu/100",
  ],
  VMwareVCenter: [
    "govc ls /dc1/vm",
    "govc vm.power -on web-1",
    "govc vm.power -off *",
    "govc vm.power -reset web-1",
    "govc vm.destroy web-1",
    "govc vm.migrate -host esx-2 web-1",
  ],
  CephCluster: [
    "ceph health detail",
    "ceph osd out 3",
    "ceph osd in *",
    "ceph osd set noout",
    "ceph osd unset noout",
    "ceph osd pool delete rbd rbd --yes-i-really-really-mean-it",
  ],
  DatabaseServer: [
    "db ping now",
    "db sessions --limit 10",
    "db cancel-query 1234",
    "db cancel-query *",
    "db terminate-session 1234",
    "db drop-table users",
  ],
  OpenStackCloud: [
    "openstack server list --all-projects",
    "openstack server start 358ee736-ba74-40ba-a354-7ead413c5df6",
    "openstack server start *",
    "openstack server reboot --hard *",
    "openstack server evacuate *",
    "openstack server evacuate * --host compute-02",
    "openstack server delete *",
    'openstack compute service set --disable --disable-reason "disk failing" * nova-compute',
    "openstack network agent set --enable *",
    "openstack dry-run server start *",
  ],
  XcpNgPool: [
    "xo-cli rest get vms",
    "xo-cli rest post vms/*/actions/start",
    "xo-cli rest post vms/*/actions/clean_reboot",
    "xo-cli rest post vms/*/actions/migrate_send",
    "xo-cli rest post vms/*/actions/hard_shutdown",
    "xo-cli rest delete vms/*",
  ],
};

function writeEntries() {
  const entries = [];
  const judge = (resourceType, pattern) => {
    entries.push({
      resourceType,
      pattern,
      problem: ResourceCommandPolicy.describeAllowlistPatternProblem({
        resourceType,
        pattern,
      }),
    });
  };

  for (const provider of Object.keys(CLOUD_TYPES)) {
    const type = CLOUD_TYPES[provider];
    // One id of each kind a change works on: the other ids are judged once.
    const ids = STAND_INS[provider].slice(0, STAND_INS[provider].length / 2);

    for (const id of OTHER_IDS[provider]) {
      judge(type, `cloud restart-service ${id}`);
      judge(type, `cloud stop-instance ${id}`);
    }

    for (const command of OTHER_COMMANDS) {
      judge(type, command);
    }

    for (const operation of catalog.CLOUD_OPERATIONS) {
      const required = operation.flags
        .filter((param) => {
          return param.required;
        })
        .map((param) => {
          return `--${param.name} ${flagValues(param)[0]}`;
        });

      for (const id of ["*", ...ids]) {
        const start = `cloud ${operation.name} ${id}`;

        judge(type, [start, ...required].join(" "));
      }

      if (required.length > 0) {
        judge(type, `cloud ${operation.name} *`);
      }

      for (const param of provider === "aws" ? operation.flags : []) {
        for (const value of flagValues(param)) {
          judge(type, `cloud ${operation.name} * --${param.name} ${value}`);
        }
      }
    }
  }

  for (const type of ALL_AI_RESOURCE_TYPES) {
    for (const command of ANY_COMMANDS) {
      judge(type, command);
    }

    for (const program of AI_RESOURCE_TYPE_INFO[type].programs) {
      judge(type, program);
      judge(type, `${program} one`);
      judge(type, `${program} * one`);
    }

    judge(type, RESOURCE_AI_ALLOWLIST_EXAMPLES[type]);

    for (const command of POLICY_COMMANDS[type] || []) {
      judge(type, command);
    }
  }

  return entries;
}

function write(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(value, null, 1)}\n`);
  console.log(`${path.relative(REPO_ROOT, file)} written.`);
}

write(CATALOG_OUT, writeCatalog());
const entries = writeEntries();
write(ENTRIES_OUT, entries);
console.log(
  `${entries.length} allowlist entries, ${
    entries.filter((entry) => {
      return entry.problem === null;
    }).length
  } of them valid.`,
);
