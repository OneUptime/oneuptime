import {
  AGENT_AI_FIXES_SETTING_VALUES,
  AI_FIXES_ENV,
  AI_INVESTIGATION_ENV,
  ResolvedAgentAiSettings,
  parseAgentAiFixesSetting,
  resolveAgentAiSettings,
} from "../../../Types/AI/AgentAiSettings";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import {
  AWS_CLOUD_AI_AGENT_LOG_RETENTION_DAYS,
  AWS_CLOUD_AI_AGENT_TEMPLATE_FILE,
  AZURE_CLOUD_AI_AGENT_CLOUD_INIT,
  AZURE_CLOUD_AI_AGENT_KEY_READER,
  AZURE_CLOUD_AI_AGENT_RUN_DIRECTORY,
  AZURE_CLOUD_AI_AGENT_SECRET_NAME,
  AZURE_CLOUD_AI_AGENT_START_FILE,
  AZURE_CLOUD_AI_AGENT_VM_REFUSED_MESSAGE,
  AzureCloudAiAgentRoleDefinition,
  CLOUD_AI_AGENT_DEFAULT_FIXES_MODE,
  CLOUD_AI_AGENT_DEFAULT_REGIONS,
  CLOUD_AI_AGENT_FIXES_MODES,
  CLOUD_AI_AGENT_HEALTH_HOST_ENV,
  CLOUD_AI_AGENT_IMAGE_TAG,
  CLOUD_AI_AGENT_KEY_ENV,
  CLOUD_AI_AGENT_ONEUPTIME_URL_ENV,
  CLOUD_AI_AGENT_SIZES,
  CLOUD_AI_AGENT_STARTED_MESSAGE,
  CloudAiAgentEnvironmentVariable,
  CloudAiAgentFixesMode,
  CloudAiAgentSetupOptions,
  GCP_CLOUD_AI_AGENT_BOOT_DISK_GB,
  GCP_CLOUD_AI_AGENT_BOOT_DISK_TYPE,
  GCP_CLOUD_AI_AGENT_DEPLOY_ATTEMPTS,
  GCP_CLOUD_AI_AGENT_DEPLOY_RETRY_MESSAGE,
  GCP_CLOUD_AI_AGENT_DEPLOY_RETRY_SECONDS,
  GCP_CLOUD_AI_AGENT_ENV_FILE,
  GCP_CLOUD_AI_AGENT_IMAGE_FAMILY,
  GCP_CLOUD_AI_AGENT_IMAGE_PROJECT,
  GCP_CLOUD_AI_AGENT_KEY_FILE,
  GCP_CLOUD_AI_AGENT_KEY_FILE_END,
  GCP_CLOUD_AI_AGENT_KEY_READER,
  GCP_CLOUD_AI_AGENT_LOG_WRITER_ROLE,
  GCP_CLOUD_AI_AGENT_MACHINE_TYPE,
  GCP_CLOUD_AI_AGENT_RUN_DIRECTORY,
  GCP_CLOUD_AI_AGENT_SECRET_NAME,
  GCP_CLOUD_AI_AGENT_STARTUP_FILE,
  GCP_CLOUD_AI_AGENT_SUBNET_RANGE,
  GCP_CLOUD_AI_AGENT_VM_REFUSED_MESSAGE,
  GCP_SECRET_ACCESSOR_ROLE,
  GCP_TOKEN_CREATOR_ROLE,
  describeCloudAiAgentSetupProblem,
  getAwsCloudAiAgentSetupCommand,
  getAwsCloudAiAgentTemplate,
  getAwsCloudAiAgentWriteRoleArn,
  getAzureCloudAiAgentReaderPermissions,
  getAzureCloudAiAgentReaderRoleDefinition,
  getAzureCloudAiAgentReaderRoleName,
  getAzureCloudAiAgentRoleDefinition,
  getAzureCloudAiAgentRoleName,
  getAzureCloudAiAgentSetupCommand,
  getAzureCloudAiAgentStartScript,
  getCloudAiAgentChangeOperations,
  getCloudAiAgentEnvironment,
  getCloudAiAgentImage,
  getCloudAiAgentRolePermissions,
  getCloudAiAgentSetupCommand,
  getGcpCloudAiAgentReaderPermissions,
  getGcpCloudAiAgentServices,
  getGcpCloudAiAgentSetupCommand,
  getGcpCloudAiAgentStartupScript,
  getGcpCloudAiAgentWriteServiceAccount,
} from "../../../Types/CloudConnection/CloudAiAgentSetupCommands";
import { buildCloudAiAgentKey } from "../../../Types/CloudConnection/CloudAiAgentKey";
import BadDataException from "../../../Types/Exception/BadDataException";
import AiResourceType, {
  AI_RESOURCE_TYPE_INFO,
  parseAiResourceType,
} from "../../../Types/ResourceAiAgent/AiResourceType";
import {
  AWS_CLOUD_AI_AGENT_CLUSTER_NAME,
  AWS_CLOUD_AI_AGENT_LOG_GROUP_NAME,
  AWS_CLOUD_AI_AGENT_SERVICE_NAME,
  AWS_CLOUD_AI_AGENT_STACK_NAME,
  AWS_CLOUD_AI_AGENT_TASK_ROLE_NAME,
  AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME,
  AZURE_CLOUD_AI_AGENT_APP_NAME,
  AZURE_CLOUD_AI_AGENT_ENVIRONMENT_NAME,
  AZURE_CLOUD_AI_AGENT_READER_ROLE_NAME,
  AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP,
  AZURE_CLOUD_AI_AGENT_ROLE_NAME,
  AZURE_CLOUD_AI_AGENT_DEFAULT_HOST,
  AZURE_CLOUD_AI_AGENT_NETWORK_NAME,
  AZURE_CLOUD_AI_AGENT_VM_NAME,
  AZURE_CLOUD_AI_AGENT_WRITE_IDENTITY_NAME,
  CLOUD_AI_AGENT_NAME,
  GCP_CLOUD_AI_AGENT_DEFAULT_HOST,
  GCP_CLOUD_AI_AGENT_HOSTS,
  GCP_CLOUD_AI_AGENT_INSTANCE_NAME,
  GCP_CLOUD_AI_AGENT_NETWORK_NAME,
  GCP_CLOUD_AI_AGENT_READER_ROLE_ID,
  GCP_CLOUD_AI_AGENT_ROLE_ID,
  GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID,
  GCP_CLOUD_AI_AGENT_SERVICE_NAME,
  GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID,
  getAzureCloudAiAgentKeyVaultName,
  getAzureCloudAiAgentWriteIdentityId,
  getCloudAiAgentOwnTargets,
} from "../../../Types/ResourceAiAgent/CloudAiAgentNames";
import {
  CLOUD_AI_DEFAULT_REQUIRED_TAG,
  MAX_POSTURE_LIST_ENTRIES,
  MAX_POSTURE_STRING_LENGTH,
  RESOURCE_AI_AGENT_API_KEY_ENVS,
  RESOURCE_AI_AGENT_DEFAULT_HEALTH_PORT,
  RESOURCE_AI_AGENT_KEY_ENV,
  RESOURCE_AI_AGENT_IMAGE_REPOSITORY,
  RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV,
  RESOURCE_AI_ALLOW_WRITES_ENV,
  RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV,
  RESOURCE_AI_AZURE_HOST_ENV,
  RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV,
  RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV,
  RESOURCE_AI_CLOUD_ACCOUNT_ID_ENV,
  RESOURCE_AI_CLOUD_OPERATIONS_ENV,
  RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV,
  RESOURCE_AI_GCP_HOST_ENV,
  RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV,
  RESOURCE_AI_PROTECTED_TARGETS_ENV,
  ResourceCommandTier,
} from "../../../Types/ResourceAiAgent/ResourceAiAccess";
import {
  CLOUD_CHANGE_OPERATION_NAMES,
  CloudOperationKindSpec,
  CloudOperationSpec,
  getCloudOperation,
} from "../../../Utils/AiRemediation/Resource/CloudOperationCatalog";
import { globMatchesTarget } from "../../../Utils/AiRemediation/Resource/ResourceCommandPolicyCore";
import { afterAll, describe, expect, test } from "@jest/globals";
import { SpawnSyncReturns, spawnSync } from "child_process";
import fs from "fs";
import yaml from "js-yaml";
import os from "os";
import path from "path";

/*
 * The one command per cloud that lets OneUptime AI fix problems in an
 * account, held to what it must do: it creates exactly the resources
 * CloudAiAgentNames names (and the agent protects); the role holds exactly
 * the permissions of the changes turned on, so turning one off takes its
 * permissions out; on AWS the changes need the required tag, the reads do
 * not, and the agent's own cluster and service are never the role's; the
 * agent gets exactly the variables it needs, the key as the one secret;
 * every value from the options is checked, and the ones that reach the
 * shell are quoted - bash runs each command against fake aws, az and
 * gcloud functions and every value arrives as it was given; and each
 * command can be run again.
 */

type Json = any;

const CLOUD_ACCOUNT_ID: string = "33333333-3333-4333-8333-333333333333";
// The key made for this account's agent: what every command carries.
const KEY: string = buildCloudAiAgentKey({
  cloudAccountId: CLOUD_ACCOUNT_ID,
  secret: "0123456789abcdef".repeat(4),
});
const AWS_ACCOUNT: string = "123456789012";
const AZURE_SUBSCRIPTION: string = "0b1f6471-1bf0-4dda-aec3-111122223333";
const GCP_PROJECT: string = "my-project-123";

const BASE: Omit<CloudAiAgentSetupOptions, "provider" | "accountId"> = {
  oneuptimeUrl: "https://oneuptime.com",
  agentKey: KEY,
  cloudAccountId: CLOUD_ACCOUNT_ID,
  fixesMode: "RequireApproval",
};

const AWS: CloudAiAgentSetupOptions = {
  ...BASE,
  provider: CloudProvider.AWS,
  accountId: AWS_ACCOUNT,
};
const AZURE: CloudAiAgentSetupOptions = {
  ...BASE,
  provider: CloudProvider.Azure,
  accountId: AZURE_SUBSCRIPTION,
};
const GCP: CloudAiAgentSetupOptions = {
  ...BASE,
  provider: CloudProvider.GCP,
  accountId: GCP_PROJECT,
};
// Google Cloud's other host: Cloud Run with CPU always allocated.
const GCP_RUN: CloudAiAgentSetupOptions = { ...GCP, gcpHost: "cloud-run" };
// Azure's other host: a small VM of its own.
const AZURE_VM: CloudAiAgentSetupOptions = {
  ...AZURE,
  azureHost: "virtual-machine",
};

const ALL_CLOUDS: Array<CloudAiAgentSetupOptions> = [AWS, AZURE, GCP];
// Every command a person may be given: each cloud's, and Google Cloud's on both hosts.
const ALL_COMMANDS: Array<CloudAiAgentSetupOptions> = [
  AWS,
  AZURE,
  AZURE_VM,
  GCP,
  GCP_RUN,
];

const REPOSITORY_DIRECTORY: string = path.resolve(__dirname, "../../../../..");

// ---- Helpers --------------------------------------------------------------------

// The catalog's own permissions of these changes on this cloud, and whoami's.
function catalogPermissions(
  provider: CloudProvider,
  operations: Array<string>,
): Array<string> {
  const permissions: Set<string> = new Set<string>();

  for (const name of [...operations, "whoami"]) {
    const operation: CloudOperationSpec | null = getCloudOperation(name);

    for (const kind of operation ? operation.kinds : []) {
      if ((kind.provider as string) === (provider as string)) {
        kind.permissions.forEach((permission: string) => {
          permissions.add(permission);
        });
      }
    }
  }

  // A Google Cloud change's long-running operation is read by its service.
  const named: Array<string> = Array.from(permissions);
  if (
    named.some((permission: string): boolean => {
      return permission.startsWith("compute.");
    })
  ) {
    permissions.add("compute.zoneOperations.get");
    permissions.add("compute.regionOperations.get");
  }
  if (
    named.some((permission: string): boolean => {
      return permission.startsWith("run.");
    })
  ) {
    permissions.add("run.operations.get");
  }
  if (
    named.some((permission: string): boolean => {
      return permission.startsWith("appengine.");
    })
  ) {
    permissions.add("appengine.operations.get");
  }

  return Array.from(permissions).sort();
}

function environmentOf(
  options: CloudAiAgentSetupOptions,
): Record<string, string> {
  const environment: Record<string, string> = {};

  for (const variable of getCloudAiAgentEnvironment(options)) {
    environment[variable.name] = variable.value;
  }

  return environment;
}

/*
 * The variables a startup script gives the agent: its env file's lines,
 * NAME=value as Docker reads them.
 */
function startupEnvironmentOf(startup: string): Record<string, string> {
  const environment: Record<string, string> = {};

  for (const line of heredocBody(
    startup,
    `cat > ${GCP_CLOUD_AI_AGENT_RUN_DIRECTORY}/agent.env <<'ENV'`,
  )) {
    const equals: number = line.indexOf("=");
    environment[line.substring(0, equals)] = line.substring(equals + 1);
  }

  return environment;
}

// The variables Azure's VM start script gives the agent, as Docker reads them.
function azureStartEnvironmentOf(start: string): Record<string, string> {
  const environment: Record<string, string> = {};

  for (const line of heredocBody(
    start,
    `cat > ${AZURE_CLOUD_AI_AGENT_RUN_DIRECTORY}/agent.env <<'ENV'`,
  )) {
    const equals: number = line.indexOf("=");
    environment[line.substring(0, equals)] = line.substring(equals + 1);
  }

  return environment;
}

// The same, without the key: what a service's own variables hold.
function plainEnvironmentOf(
  options: CloudAiAgentSetupOptions,
): Record<string, string> {
  const environment: Record<string, string> = environmentOf(options);
  delete environment[CLOUD_AI_AGENT_KEY_ENV];
  return environment;
}

// The lines of a heredoc that starts with this line.
function heredocBody(command: string, opening: string): Array<string> {
  const lines: Array<string> = command.split("\n");
  const start: number = lines.indexOf(opening);
  const delimiter: string = opening.substring(
    opening.indexOf("<<'") + 3,
    opening.length - 1,
  );
  const end: number = lines.indexOf(delimiter, start + 1);

  expect(start).toBeGreaterThanOrEqual(0);
  expect(end).toBeGreaterThan(start);

  return lines.slice(start + 1, end);
}

// The command outside its heredocs: what the shell itself reads as words.
function shellLines(command: string): Array<string> {
  const lines: Array<string> = command.split("\n");
  const result: Array<string> = [];
  let delimiter: string | null = null;

  for (const line of lines) {
    if (delimiter !== null) {
      if (line === delimiter) {
        delimiter = null;
      }
      continue;
    }

    const opening: number = line.indexOf("<<'");

    if (opening >= 0) {
      delimiter = line.substring(opening + 3, line.length - 1);
    }

    result.push(line);
  }

  return result;
}

function template(options: CloudAiAgentSetupOptions): Json {
  return JSON.parse(getAwsCloudAiAgentTemplate(options));
}

function writePolicy(options: CloudAiAgentSetupOptions): Json {
  return template(options).Resources.WriteRole.Properties.Policies[0]
    .PolicyDocument;
}

function statement(policy: Json, sid: string): Json {
  return policy.Statement.find((entry: Json): boolean => {
    return entry.Sid === sid;
  });
}

const AWS_READ_ACTION: RegExp = /^[a-z0-9-]+:(Describe|List|Get)/;

function isAwsRead(action: string): boolean {
  return AWS_READ_ACTION.test(action);
}

// ---- A shell to run the commands in, with fake cloud CLIs -----------------------

/*
 * aws, az and gcloud as bash functions: each records its argv (arguments
 * apart by \037, calls by \036, characters no checked value may hold) and
 * answers as the scenario's FAKE_ variables say. A function wins over any
 * real CLI on PATH, so nothing reaches a cloud. sleep is one too: it is
 * recorded, and nothing waits.
 */
const FAKE_CLIS: string = String.raw`
record() {
  for arg in "$@"; do printf '%s\037' "$arg"; done >> "$CALLS"
  printf '\036' >> "$CALLS"
}
aws() {
  record aws "$@"
  case "$1 $2" in
    "sts get-caller-identity") echo "$FAKE_ACCOUNT" ;;
    "ec2 describe-vpcs") echo "$FAKE_VPC" ;;
    "ec2 describe-subnets") printf '%s\n' "$FAKE_SUBNETS" ;;
    "cloudformation describe-stacks")
      if [ -n "$FAKE_STACK_STATUS" ]; then echo "$FAKE_STACK_STATUS"; else echo "Stack does not exist" >&2; return 254; fi ;;
    "cloudformation deploy")
      cp "$TEMPLATE_FILE" "$CAPTURED/template.json"
      return "$FAKE_DEPLOY_EXIT" ;;
  esac
  return 0
}
az() {
  record az "$@"
  case "$1 $2" in
    "role definition")
      if [ "$3" = create ] && [ "$FAKE_EXISTS" = 1 ]; then echo "RoleDefinitionWithSameNameExists" >&2; return 1; fi
      # Each role's id, told apart by its name.
      case "$(flag_value --role-definition "$@")" in
        *'"OneUptime AI Agent Reader ('*) echo "$FAKE_READER_ROLE_ID" ;;
        *) echo "$FAKE_ROLE_ID" ;;
      esac ;;
    "group show") [ "$FAKE_EXISTS" = 1 ] || return 3 ;;
    "identity show")
      [ "$FAKE_EXISTS" = 1 ] || { echo "ResourceNotFound" >&2; return 3; }
      echo "$FAKE_WRITE_PRINCIPAL" ;;
    "identity create")
      [ "$FAKE_IDENTITY_EXIT" = 0 ] || return "$FAKE_IDENTITY_EXIT"
      echo "$FAKE_WRITE_PRINCIPAL" ;;
    "containerapp env")
      if [ "$3" = show ] && [ "$FAKE_EXISTS" != 1 ]; then return 3; fi ;;
    "containerapp show")
      if [ "$FAKE_NO_APP" = 1 ] && [ ! -f "$CAPTURED/app" ]; then return 3; fi
      echo "$FAKE_PRINCIPAL" ;;
    "containerapp create")
      [ "$FAKE_DEPLOY_EXIT" = 0 ] && : > "$CAPTURED/app"
      return "$FAKE_DEPLOY_EXIT" ;;
    "vm show")
      { [ "$FAKE_AZURE_VM" = 1 ] || [ -f "$CAPTURED/vm" ]; } || { echo "ResourceNotFound" >&2; return 3; }
      echo "$FAKE_VM_PRINCIPAL" ;;
    "vm create")
      cp "$(flag_value --custom-data "$@")" "$CAPTURED/custom-data.yaml"
      cp "$(flag_value --user-data "$@")" "$CAPTURED/user-data.sh"
      cp "$(flag_value --ssh-key-values "$@")" "$CAPTURED/ssh.pub"
      [ "$FAKE_VM_EXIT" = 0 ] && : > "$CAPTURED/vm"
      return "$FAKE_VM_EXIT" ;;
    "vm update")
      cp "$(flag_value --user-data "$@")" "$CAPTURED/user-data.sh" ;;
    "keyvault show") [ "$FAKE_EXISTS" = 1 ] || return 3 ;;
    "keyvault secret")
      case "$3" in
        set)
          cp "$(flag_value --file "$@")" "$CAPTURED/vault-secret.txt"
          [ "$FAKE_SECRET_SET_EXIT" = 0 ] || return "$FAKE_SECRET_SET_EXIT"
          echo "$FAKE_KEY_VERSION_ID" ;;
        list-versions)
          for version in $FAKE_VAULT_VERSIONS; do echo "$version"; done ;;
      esac ;;
    "role assignment")
      if [ "$3" = delete ]; then return "$FAKE_ASSIGNMENT_DELETE_EXIT"; fi ;;
  esac
  return 0
}
# The value after a flag among a call's words, or nothing.
flag_value() {
  wanted="$1"; shift
  while [ "$#" -gt 0 ]; do
    if [ "$1" = "$wanted" ]; then printf '%s' "$2"; return 0; fi
    shift
  done
}
# The file a call names after "startup-script=", copied for the test to read.
capture_startup() {
  for arg in "$@"; do
    case "$arg" in
      startup-script=*) cp "$(printf '%s' "$arg" | cut -d= -f2-)" "$CAPTURED/startup.sh" ;;
    esac
  done
}
gcloud() {
  record gcloud "$@"
  case "$1 $2 $3" in
    "services list --project")
      api=$(flag_value --filter "$@" | cut -d= -f2)
      for on in $FAKE_ENABLED_APIS; do [ "$on" = "$api" ] && echo "$api"; done
      return 0 ;;
    "compute instances list")
      [ -n "$FAKE_VM_ZONE" ] && echo "$FAKE_VM_ZONE"
      return 0 ;;
    "compute zones list")
      echo "$(flag_value --filter "$@" | cut -d: -f2)-a"
      return 0 ;;
    "compute instances create")
      capture_startup "$@"
      return "$FAKE_VM_EXIT" ;;
    "compute instances add-metadata")
      capture_startup "$@"
      return 0 ;;
    "compute networks create"|"compute networks subnets")
      if [ "$FAKE_EXISTS" = 1 ]; then echo "already exists" >&2; return 1; fi ;;
    "run services list")
      [ -n "$FAKE_RUN_REGION" ] && echo "$FAKE_RUN_REGION"
      return 0 ;;
    "iam roles create")
      if [ "$FAKE_EXISTS" = 1 ]; then echo "ALREADY_EXISTS" >&2; return 1; fi ;;
    "iam service-accounts create")
      if [ "$FAKE_EXISTS" = 1 ]; then echo "ALREADY_EXISTS" >&2; return 1; fi ;;
    "run deploy $GCP_SERVICE")
      cp "$ENV_FILE" "$CAPTURED/env.yaml"
      DEPLOYS=$(( $(cat "$CAPTURED/deploys" 2> /dev/null || echo 0) + 1 ))
      echo "$DEPLOYS" > "$CAPTURED/deploys"
      if [ "$DEPLOYS" -le "$FAKE_DEPLOY_REFUSALS" ]; then
        echo "Permission denied on secret: $GCP_SECRET" >&2
        return 1
      fi
      return "$FAKE_DEPLOY_EXIT" ;;
    "secrets create $GCP_SECRET")
      if [ "$FAKE_EXISTS" = 1 ]; then echo "ALREADY_EXISTS" >&2; return 1; fi ;;
    "secrets versions add")
      cat > "$CAPTURED/secret.txt"
      [ "$FAKE_VERSION_ADD_EXIT" = 0 ] || return "$FAKE_VERSION_ADD_EXIT"
      echo "$FAKE_NEW_VERSION" ;;
    "secrets versions list")
      for version in $FAKE_SECRET_VERSIONS; do echo "$version"; done
      return 0 ;;
  esac
  return 0
}
sleep() {
  record sleep "$@"
}
# A key pair nobody keeps: the files ssh-keygen would write.
ssh-keygen() {
  record ssh-keygen "$@"
  file=$(flag_value -f "$@")
  echo "PRIVATE KEY" > "$file"
  echo "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOneUptimeTest oneuptime-ai-agent" > "$file.pub"
}
`;

interface Scenario {
  account?: string | undefined;
  vpc?: string | undefined;
  subnets?: string | undefined;
  stackStatus?: string | undefined;
  deployExit?: number | undefined;
  // How many Google Cloud deploys Cloud Run refuses first, as it does while a new grant is on its way.
  deployRefusals?: number | undefined;
  // The role, group, environment and service account are there already.
  exists?: boolean | undefined;
  // Azure: how making the write identity ends, and how taking a role away ends.
  identityExit?: number | undefined;
  assignmentDeleteExit?: number | undefined;
  // Google Cloud: the APIs on in the project, and what an earlier run left.
  enabledApis?: Array<string> | undefined;
  // The zone of the VM an earlier run made; none when there is no VM.
  vmZone?: string | undefined;
  // The exit status of creating the VM (an organization policy can refuse it).
  vmExit?: number | undefined;
  // The region of the Cloud Run service an earlier run made.
  runRegion?: string | undefined;
  /*
   * Google Cloud's secret: the versions it holds once the key's new one is
   * added (that one among them), the new one's number, and how adding it
   * ended.
   */
  secretVersions?: Array<string> | undefined;
  newVersion?: string | undefined;
  versionAddExit?: number | undefined;
  // Azure: the VM an earlier run made, and no Container App unless the command makes one.
  azureVm?: boolean | undefined;
  noApp?: boolean | undefined;
  // Azure: how storing the key in the vault ends, and the versions the vault then holds.
  secretSetExit?: number | undefined;
  vaultVersions?: Array<string> | undefined;
}

interface ShellRun {
  // What the command printed, line by line.
  output: Array<string>;
  // The argv of every aws, az and gcloud call, in order.
  calls: Array<Array<string>>;
  // The files the command left in its directory.
  files: Array<string>;
  // The AWS template and the Google Cloud variables as the deploy read them.
  template: string | null;
  envFile: string | null;
  // What Google Cloud's secret version was added with, byte for byte.
  secret: string | null;
  // The VM's startup script, as the VM was given it.
  startup: string | null;
  // Azure's VM: its first boot, its start script (created or updated) and its key's secret.
  vmCustomData: string | null;
  vmUserData: string | null;
  vaultSecret: string | null;
}

const ROLE_ID: string = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
// Azure: the reads' role, and the write identity's object id.
const READER_ROLE_ID: string = "bbbbbbbb-cccc-4ddd-8eee-ffffffffffff";
const PRINCIPAL: string = "99999999-8888-4777-8666-555555555555";
const WRITE_PRINCIPAL: string = "77777777-6666-4555-8444-333333333333";
// Azure's VM: its own identity's object id, and the vault's new version of the key.
const VM_PRINCIPAL: string = "55555555-4444-4333-8222-111111111111";
const KEY_VERSION_ID: string =
  "https://ouai-0b1f64711bf04ddaaec.vault.azure.net/secrets/agent-key/00000000000000000000000000000002";

const SHELL_DIRECTORIES: Array<string> = [];

afterAll(() => {
  for (const directory of SHELL_DIRECTORIES) {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

function run(command: string, scenario: Scenario = {}): ShellRun {
  const directory: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "cloud-ai-agent-"),
  );
  const work: string = path.join(directory, "home");
  const captured: string = path.join(directory, "captured");
  const calls: string = path.join(directory, "calls");

  SHELL_DIRECTORIES.push(directory);
  fs.mkdirSync(work);
  fs.mkdirSync(captured);
  fs.writeFileSync(calls, "");

  // A failed step can leave a non-zero status: what was printed is what counts.
  const shell: SpawnSyncReturns<string> = spawnSync(
    "bash",
    ["-c", `${FAKE_CLIS}\n${command}`],
    {
      cwd: work,
      encoding: "utf8",
      env: {
        PATH: process.env["PATH"] || "/usr/bin:/bin",
        CALLS: calls,
        CAPTURED: captured,
        TEMPLATE_FILE: AWS_CLOUD_AI_AGENT_TEMPLATE_FILE,
        ENV_FILE: GCP_CLOUD_AI_AGENT_ENV_FILE,
        GCP_SERVICE: GCP_CLOUD_AI_AGENT_SERVICE_NAME,
        GCP_SECRET: GCP_CLOUD_AI_AGENT_SECRET_NAME,
        FAKE_ACCOUNT: scenario.account ?? AWS_ACCOUNT,
        FAKE_VPC: scenario.vpc ?? "vpc-0123456789abcdef0",
        FAKE_SUBNETS: scenario.subnets ?? "subnet-1\tsubnet-2\tsubnet-3",
        FAKE_STACK_STATUS: scenario.stackStatus ?? "",
        FAKE_DEPLOY_EXIT: String(scenario.deployExit ?? 0),
        FAKE_DEPLOY_REFUSALS: String(scenario.deployRefusals ?? 0),
        FAKE_EXISTS: scenario.exists ? "1" : "0",
        FAKE_ROLE_ID: ROLE_ID,
        FAKE_READER_ROLE_ID: READER_ROLE_ID,
        FAKE_PRINCIPAL: PRINCIPAL,
        FAKE_WRITE_PRINCIPAL: WRITE_PRINCIPAL,
        FAKE_IDENTITY_EXIT: String(scenario.identityExit ?? 0),
        FAKE_ASSIGNMENT_DELETE_EXIT: String(scenario.assignmentDeleteExit ?? 0),
        FAKE_ENABLED_APIS: (scenario.enabledApis || []).join(" "),
        FAKE_VM_ZONE: scenario.vmZone || "",
        FAKE_VM_EXIT: String(scenario.vmExit ?? 0),
        FAKE_RUN_REGION: scenario.runRegion || "",
        FAKE_SECRET_VERSIONS: (scenario.secretVersions || ["1"]).join(" "),
        FAKE_NEW_VERSION: scenario.newVersion ?? "1",
        FAKE_VERSION_ADD_EXIT: String(scenario.versionAddExit ?? 0),
        FAKE_AZURE_VM: scenario.azureVm ? "1" : "0",
        FAKE_NO_APP: scenario.noApp ? "1" : "0",
        FAKE_VM_PRINCIPAL: VM_PRINCIPAL,
        FAKE_SECRET_SET_EXIT: String(scenario.secretSetExit ?? 0),
        FAKE_KEY_VERSION_ID: KEY_VERSION_ID,
        FAKE_VAULT_VERSIONS: (scenario.vaultVersions || [KEY_VERSION_ID]).join(
          " ",
        ),
      },
    },
  );

  expect(shell.error).toBeUndefined();

  const output: string = shell.stdout;
  const read: (file: string) => string | null = (
    file: string,
  ): string | null => {
    return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : null;
  };

  return {
    output: output.split("\n").filter((line: string): boolean => {
      return line.length > 0;
    }),
    calls: fs
      .readFileSync(calls, "utf8")
      .split("\u001e")
      .filter((call: string): boolean => {
        return call.length > 0;
      })
      .map((call: string): Array<string> => {
        return call.split("\u001f").slice(0, -1);
      }),
    files: fs.readdirSync(work).sort(),
    template: read(path.join(captured, "template.json")),
    envFile: read(path.join(captured, "env.yaml")),
    secret: read(path.join(captured, "secret.txt")),
    startup: read(path.join(captured, "startup.sh")),
    vmCustomData: read(path.join(captured, "custom-data.yaml")),
    vmUserData: read(path.join(captured, "user-data.sh")),
    vaultSecret: read(path.join(captured, "vault-secret.txt")),
  };
}

// The calls whose argv starts with these words.
function callsTo(
  shell: ShellRun,
  ...words: Array<string>
): Array<Array<string>> {
  return shell.calls.filter((call: Array<string>): boolean => {
    return words.every((word: string, index: number): boolean => {
      return call[index] === word;
    });
  });
}

// The value after a flag in an argv.
function flag(call: Array<string>, name: string): string | undefined {
  const index: number = call.indexOf(name);

  return index >= 0 ? call[index + 1] : undefined;
}

// The words after a flag, up to the next flag.
function flagWords(call: Array<string>, name: string): Array<string> {
  const index: number = call.indexOf(name);
  const words: Array<string> = [];

  for (let at: number = index + 1; at > 0 && at < call.length; at++) {
    if ((call[at] as string).startsWith("--")) {
      break;
    }
    words.push(call[at] as string);
  }

  return words;
}

// ---- The changes each cloud has -------------------------------------------------

describe("the changes each cloud has", () => {
  test("AWS has every change of the catalog, Azure and Google Cloud the ones they support", () => {
    expect(getCloudAiAgentChangeOperations(CloudProvider.AWS)).toEqual([
      "restart-service",
      "start-instance",
      "scale-out",
      "scale-in",
      "reboot-instance",
      "roll-back-service",
      "set-concurrency",
      "fail-over-database",
      "stop-instance",
      "redrive-queue",
    ]);
    expect(getCloudAiAgentChangeOperations(CloudProvider.Azure)).toEqual([
      "restart-service",
      "start-instance",
      "scale-out",
      "scale-in",
      "reboot-instance",
      "roll-back-service",
      "fail-over-database",
      "stop-instance",
    ]);
    expect(getCloudAiAgentChangeOperations(CloudProvider.GCP)).toEqual([
      "start-instance",
      "scale-out",
      "scale-in",
      "reboot-instance",
      "roll-back-service",
      "set-concurrency",
      "fail-over-database",
      "stop-instance",
    ]);
  });

  test("they are the catalog's changes, in its order, each with a kind of resource on that cloud - never a read", () => {
    for (const options of ALL_CLOUDS) {
      const changes: Array<string> = getCloudAiAgentChangeOperations(
        options.provider,
      );

      expect(
        CLOUD_CHANGE_OPERATION_NAMES.filter((name: string): boolean => {
          return changes.includes(name);
        }),
      ).toEqual(changes);

      for (const name of changes) {
        const operation: CloudOperationSpec = getCloudOperation(
          name,
        ) as CloudOperationSpec;

        expect(operation.runsOn).toBe("agent");
        expect(
          operation.kinds.some((kind: CloudOperationKindSpec): boolean => {
            return (
              (kind.provider as string) === (options.provider as string) &&
              kind.tier !== ResourceCommandTier.Read
            );
          }),
        ).toBe(true);
      }

      for (const read of [
        "describe",
        "recent-events",
        "quota-usage",
        "read-logs",
        "whoami",
      ]) {
        expect(changes).not.toContain(read);
      }
    }
  });

  test("every change of the catalog is one some cloud's agent can make", () => {
    const everywhere: Set<string> = new Set<string>(
      ALL_CLOUDS.flatMap((options: CloudAiAgentSetupOptions): Array<string> => {
        return getCloudAiAgentChangeOperations(options.provider);
      }),
    );

    expect(Array.from(everywhere).sort()).toEqual(
      [...CLOUD_CHANGE_OPERATION_NAMES].sort(),
    );
  });
});

// ---- The role -------------------------------------------------------------------

describe("the role's permissions", () => {
  test.each(ALL_CLOUDS)(
    "on $provider, every change by default: the catalog's permissions for each kind of resource, and whoami's",
    (options: CloudAiAgentSetupOptions) => {
      const permissions: Array<string> = getCloudAiAgentRolePermissions(
        options.provider,
      );

      expect(permissions).toEqual(
        catalogPermissions(
          options.provider,
          getCloudAiAgentChangeOperations(options.provider),
        ),
      );
      expect(permissions).toEqual([...permissions].sort());
      expect(new Set(permissions).size).toBe(permissions.length);
      expect(
        getCloudAiAgentRolePermissions(
          options.provider,
          getCloudAiAgentChangeOperations(options.provider),
        ),
      ).toEqual(permissions);
    },
  );

  test.each(ALL_CLOUDS)(
    "on $provider, turning a change off takes out exactly the permissions only it needed",
    (options: CloudAiAgentSetupOptions) => {
      const all: Array<string> = getCloudAiAgentChangeOperations(
        options.provider,
      );

      for (const off of all) {
        const others: Array<string> = all.filter((name: string): boolean => {
          return name !== off;
        });
        const permissions: Array<string> = getCloudAiAgentRolePermissions(
          options.provider,
          others,
        );
        const onlyItsOwn: Array<string> = catalogPermissions(options.provider, [
          off,
        ]).filter((permission: string): boolean => {
          return !catalogPermissions(options.provider, others).includes(
            permission,
          );
        });

        expect({ off, permissions }).toEqual({
          off,
          permissions: catalogPermissions(options.provider, others),
        });

        for (const permission of onlyItsOwn) {
          expect({
            off,
            permission,
            kept: permissions.includes(permission),
          }).toEqual({ off, permission, kept: false });
        }
      }
    },
  );

  test("one change's role holds that change's calls and the read of what it replaces, and nothing else", () => {
    // ECS, App Runner and Elastic Beanstalk restart; each its own call and read.
    expect(
      getCloudAiAgentRolePermissions(CloudProvider.AWS, ["restart-service"]),
    ).toEqual([
      "apprunner:DescribeService",
      "apprunner:StartDeployment",
      "ecs:DescribeServices",
      "ecs:UpdateService",
      "elasticbeanstalk:DescribeEnvironments",
      "elasticbeanstalk:RestartAppServer",
    ]);
    expect(
      getCloudAiAgentRolePermissions(CloudProvider.AWS, ["redrive-queue"]),
    ).toEqual([
      "sqs:DeleteMessage",
      "sqs:GetQueueAttributes",
      "sqs:ListDeadLetterSourceQueues",
      "sqs:ReceiveMessage",
      "sqs:SendMessage",
      "sqs:StartMessageMoveTask",
    ]);
    // Azure's whoami reads the subscription; it is always there.
    expect(
      getCloudAiAgentRolePermissions(CloudProvider.Azure, ["start-instance"]),
    ).toEqual([
      "Microsoft.Compute/virtualMachines/read",
      "Microsoft.Compute/virtualMachines/start/action",
      "Microsoft.ContainerInstance/containerGroups/read",
      "Microsoft.ContainerInstance/containerGroups/start/action",
      "Microsoft.Resources/subscriptions/read",
    ]);
    // With the read of the operation the start returns, to see how it ended.
    expect(
      getCloudAiAgentRolePermissions(CloudProvider.GCP, ["start-instance"]),
    ).toEqual([
      "compute.instances.get",
      "compute.instances.start",
      "compute.regionOperations.get",
      "compute.zoneOperations.get",
    ]);
  });

  test("a required tag adds the reads of the tags a Lambda function's or an SQS queue's own read does not return", () => {
    const policy: (requiredTag: string | null) => string = (
      requiredTag: string | null,
    ): string => {
      return JSON.stringify(
        JSON.parse(getAwsCloudAiAgentTemplate({ ...AWS, requiredTag }))[
          "Resources"
        ]["WriteRole"],
      );
    };

    expect(policy(CLOUD_AI_DEFAULT_REQUIRED_TAG)).toContain("lambda:ListTags");
    expect(policy(CLOUD_AI_DEFAULT_REQUIRED_TAG)).toContain(
      "sqs:ListQueueTags",
    );
    expect(policy(null)).not.toContain("lambda:ListTags");
    expect(policy(null)).not.toContain("sqs:ListQueueTags");
  });

  test("the order and repeats of the list do not matter", () => {
    expect(
      getCloudAiAgentRolePermissions(CloudProvider.AWS, [
        "scale-out",
        "restart-service",
        "scale-out",
      ]),
    ).toEqual(
      getCloudAiAgentRolePermissions(CloudProvider.AWS, [
        "restart-service",
        "scale-out",
      ]),
    );
  });

  test("each cloud's permissions are written as that cloud writes them", () => {
    for (const permission of getCloudAiAgentRolePermissions(
      CloudProvider.AWS,
    )) {
      expect(permission).toMatch(/^[a-z0-9-]+:[A-Z][A-Za-z]+$/);
    }

    for (const permission of getCloudAiAgentRolePermissions(
      CloudProvider.Azure,
    )) {
      expect(permission).toMatch(/^Microsoft\.[A-Za-z]+\/[A-Za-z/]+$/);
      expect(permission).toMatch(/\/(read|write|action)$/);
    }

    for (const permission of getCloudAiAgentRolePermissions(
      CloudProvider.GCP,
    )) {
      expect(permission).toMatch(/^[a-z]+\.[A-Za-z]+\.[a-z]+$/);
    }
  });

  test("no role can delete anything, touch IAM or hold a wildcard", () => {
    for (const options of ALL_CLOUDS) {
      for (const permission of getCloudAiAgentRolePermissions(
        options.provider,
      )) {
        expect(permission).not.toContain("*");
        expect(permission).not.toMatch(
          /^(iam|sts|kms|secretsmanager|s3)[:.]|Microsoft\.Authorization|Microsoft\.KeyVault|delete|Delete(?!FunctionConcurrency|Message)|Terminate/,
        );
      }
    }
  });

  test("refuses a change it does not know, a read, an alias, another cloud's change and an empty list", () => {
    const refusals: Array<[CloudProvider, Array<string>]> = [
      [CloudProvider.AWS, ["restart-everything"]],
      [CloudProvider.AWS, ["describe"]],
      [CloudProvider.AWS, ["whoami"]],
      [CloudProvider.AWS, ["rollback-service"]],
      [CloudProvider.Azure, ["redrive-queue"]],
      [CloudProvider.Azure, ["set-concurrency"]],
      [CloudProvider.GCP, ["restart-service"]],
      [CloudProvider.GCP, []],
    ];

    for (const [provider, operations] of refusals) {
      expect(() => {
        return getCloudAiAgentRolePermissions(provider, operations);
      }).toThrow(BadDataException);
    }

    expect(() => {
      return getCloudAiAgentRolePermissions("ibm" as CloudProvider);
    }).toThrow(BadDataException);
  });
});

// ---- The environment ------------------------------------------------------------

describe("the agent's environment", () => {
  test("AWS: what the agent is, where OneUptime is, the key, the account it was set up for, what AI may do and the write role", () => {
    expect(getCloudAiAgentEnvironment(AWS)).toEqual([
      {
        name: RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV,
        value: "aws",
        isSecret: false,
      },
      {
        name: CLOUD_AI_AGENT_ONEUPTIME_URL_ENV,
        value: "https://oneuptime.com",
        isSecret: false,
      },
      { name: CLOUD_AI_AGENT_KEY_ENV, value: KEY, isSecret: true },
      {
        name: RESOURCE_AI_CLOUD_ACCOUNT_ID_ENV,
        value: CLOUD_ACCOUNT_ID,
        isSecret: false,
      },
      { name: RESOURCE_AI_ALLOW_WRITES_ENV, value: "true", isSecret: false },
      { name: AI_INVESTIGATION_ENV, value: "true", isSecret: false },
      { name: AI_FIXES_ENV, value: "ask-for-approval", isSecret: false },
      {
        name: RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV,
        value: `arn:aws:iam::${AWS_ACCOUNT}:role/${AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME}`,
        isSecret: false,
      },
    ]);
    expect(getAwsCloudAiAgentWriteRoleArn(AWS_ACCOUNT)).toBe(
      `arn:aws:iam::${AWS_ACCOUNT}:role/OneUptimeAiAgentWrite`,
    );
  });

  test("Azure: the subscription the agent acts in, as Azure writes it, its write identity, and no AWS role", () => {
    const environment: Record<string, string> = environmentOf({
      ...AZURE,
      accountId: AZURE_SUBSCRIPTION.toUpperCase(),
    });

    expect(environment["AZURE_SUBSCRIPTION_ID"]).toBe(AZURE_SUBSCRIPTION);
    expect(
      AI_RESOURCE_TYPE_INFO[AiResourceType.AzureSubscription].identityEnvVars,
    ).toEqual(["AZURE_SUBSCRIPTION_ID"]);
    expect(environment[RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV]).toBe("azure");
    // The identity each change runs as: this subscription's, by its resource ID.
    expect(environment[RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV]).toBe(
      `/subscriptions/${AZURE_SUBSCRIPTION}/resourceGroups/${AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP}/providers/Microsoft.ManagedIdentity/userAssignedIdentities/${AZURE_CLOUD_AI_AGENT_WRITE_IDENTITY_NAME}`,
    );
    expect(environment[RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV]).toBeUndefined();
    expect(
      environment[RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV],
    ).toBeUndefined();
    expect(environment[CLOUD_AI_AGENT_HEALTH_HOST_ENV]).toBeUndefined();
  });

  test("Google Cloud on Cloud Run: the health server on every interface, on the PORT Cloud Run sets", () => {
    const environment: Record<string, string> = environmentOf(GCP_RUN);

    expect(environment[RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV]).toBe("gcp");
    expect(environment[CLOUD_AI_AGENT_HEALTH_HOST_ENV]).toBe("0.0.0.0");
    // Cloud Run keeps PORT for itself and sets it from --port.
    expect(environment["PORT"]).toBeUndefined();
    expect(environment[RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV]).toBeUndefined();
    expect(environment["AZURE_SUBSCRIPTION_ID"]).toBeUndefined();
    // Cloud Run says where it runs itself (K_SERVICE).
    expect(environment[RESOURCE_AI_GCP_HOST_ENV]).toBeUndefined();
  });

  test("Google Cloud on its VM: the health server kept to itself, and where it runs said, so Change keeps it there", () => {
    const environment: Record<string, string> = environmentOf(GCP);

    expect(GCP_CLOUD_AI_AGENT_DEFAULT_HOST).toBe("compute-engine");
    expect(environment[RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV]).toBe("gcp");
    expect(environment[RESOURCE_AI_GCP_HOST_ENV]).toBe("compute-engine");
    expect(RESOURCE_AI_GCP_HOST_ENV).toBe("ONEUPTIME_AI_GCP_HOST");
    expect(environment[CLOUD_AI_AGENT_HEALTH_HOST_ENV]).toBeUndefined();
    expect(environment["PORT"]).toBeUndefined();
    expect(environmentOf({ ...GCP, gcpHost: "compute-engine" })).toEqual(
      environment,
    );
  });

  test.each(ALL_CLOUDS)(
    "on $provider, the resource type is the cloud's agent alias, which the agent reads back as the cloud's type",
    (options: CloudAiAgentSetupOptions) => {
      const type: AiResourceType | null = parseAiResourceType(
        environmentOf(options)[RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV],
      );

      expect(type).toBe(
        {
          [CloudProvider.AWS]: AiResourceType.AwsAccount,
          [CloudProvider.Azure]: AiResourceType.AzureSubscription,
          [CloudProvider.GCP]: AiResourceType.GoogleCloudProject,
        }[options.provider],
      );
    },
  );

  test("how far AI may go is the agent's own fixes setting, which the agent reads back as that mode with writes on", () => {
    expect(CLOUD_AI_AGENT_FIXES_MODES).toEqual([
      "RequireApproval",
      "Automatic",
      "BypassApproval",
    ]);
    expect(CLOUD_AI_AGENT_DEFAULT_FIXES_MODE).toBe("RequireApproval");

    const written: Record<CloudAiAgentFixesMode, string> = {
      RequireApproval: "ask-for-approval",
      Automatic: "automatic",
      BypassApproval: "bypass-approval",
    };

    for (const mode of CLOUD_AI_AGENT_FIXES_MODES) {
      const environment: Record<string, string> = environmentOf({
        ...AWS,
        fixesMode: mode,
      });
      const resolved: ResolvedAgentAiSettings = resolveAgentAiSettings({
        investigationSetting: environment[AI_INVESTIGATION_ENV],
        fixesSetting: environment[AI_FIXES_ENV],
        allowWrites: environment[RESOURCE_AI_ALLOW_WRITES_ENV] === "true",
        allowWritesName: RESOURCE_AI_ALLOW_WRITES_ENV,
      });

      expect(environment[AI_FIXES_ENV]).toBe(written[mode]);
      expect(environment[AI_FIXES_ENV]).toBe(
        AGENT_AI_FIXES_SETTING_VALUES[mode],
      );
      expect(parseAgentAiFixesSetting(environment[AI_FIXES_ENV])).toBe(mode);
      expect(resolved).toEqual({
        settings: { investigation: true, fixes: mode, isConfigured: true },
        allowWrites: true,
        warnings: [],
      });
    }
  });

  test("names the changes only when they are not every change, in the catalog's order", () => {
    for (const options of ALL_CLOUDS) {
      const all: Array<string> = getCloudAiAgentChangeOperations(
        options.provider,
      );

      expect(environmentOf(options)[RESOURCE_AI_CLOUD_OPERATIONS_ENV]).toBe(
        undefined,
      );
      expect(
        environmentOf({
          ...options,
          enabledOperations: [...all].reverse().concat(all),
        })[RESOURCE_AI_CLOUD_OPERATIONS_ENV],
      ).toBe(undefined);
      expect(
        environmentOf({
          ...options,
          enabledOperations: [all[3] as string, all[0] as string],
        })[RESOURCE_AI_CLOUD_OPERATIONS_ENV],
      ).toBe(`${all[0]},${all[3]}`);
    }
  });

  test("names the required tag and the protected resources only when there are some", () => {
    const plain: Record<string, string> = environmentOf(AWS);
    const narrowed: Record<string, string> = environmentOf({
      ...AWS,
      requiredTag: ` ${CLOUD_AI_DEFAULT_REQUIRED_TAG} `,
      protectedTargets: [
        " arn:aws:rds:*:123456789012:db:prod-* ",
        "",
        "arn:aws:ecs:us-east-1:123456789012:service/prod/*",
        "arn:aws:rds:*:123456789012:db:prod-*",
      ],
    });

    expect(plain[RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV]).toBeUndefined();
    expect(plain[RESOURCE_AI_PROTECTED_TARGETS_ENV]).toBeUndefined();
    expect(environmentOf({ ...AWS, requiredTag: null })).toEqual(plain);
    expect(environmentOf({ ...AWS, requiredTag: "  " })).toEqual(plain);
    expect(environmentOf({ ...AWS, protectedTargets: [" "] })).toEqual(plain);
    expect(narrowed[RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV]).toBe(
      "oneuptime-ai=allow",
    );
    expect(narrowed[RESOURCE_AI_PROTECTED_TARGETS_ENV]).toBe(
      "arn:aws:rds:*:123456789012:db:prod-*,arn:aws:ecs:us-east-1:123456789012:service/prod/*",
    );
  });

  test("the key is the one secret, and the URL is written without the slashes it ended with", () => {
    for (const options of ALL_CLOUDS) {
      const environment: Array<CloudAiAgentEnvironmentVariable> =
        getCloudAiAgentEnvironment({
          ...options,
          oneuptimeUrl: " https://oneuptime.example.com:8443/// ",
          agentKey: ` ${KEY} `,
        });

      expect(
        environment.filter((variable: CloudAiAgentEnvironmentVariable) => {
          return variable.isSecret;
        }),
      ).toEqual([{ name: CLOUD_AI_AGENT_KEY_ENV, value: KEY, isSecret: true }]);
      expect(
        environment.find((variable: CloudAiAgentEnvironmentVariable) => {
          return variable.name === CLOUD_AI_AGENT_ONEUPTIME_URL_ENV;
        })?.value,
      ).toBe("https://oneuptime.example.com:8443");
      expect(
        new Set(
          environment.map((variable: CloudAiAgentEnvironmentVariable) => {
            return variable.name;
          }),
        ).size,
      ).toBe(environment.length);
    }
  });

  test("names the variables the agent reads: the shared constants, and the Rust agent's own config", () => {
    const config: string = fs.readFileSync(
      path.join(REPOSITORY_DIRECTORY, "rust/crates/ou-agent/src/config.rs"),
      "utf8",
    );
    const resourceAi: string = ["resource_ai.rs", "resource_ai/settings.rs"]
      .map((file: string): string => {
        return fs.readFileSync(
          path.join(REPOSITORY_DIRECTORY, "rust/crates/ou-agent/src", file),
          "utf8",
        );
      })
      .join("\n");

    // The account's own key goes first: an agent that has it reads it before an ingestion key.
    expect(RESOURCE_AI_AGENT_API_KEY_ENVS[0]).toBe(CLOUD_AI_AGENT_KEY_ENV);
    expect(CLOUD_AI_AGENT_KEY_ENV).toBe(RESOURCE_AI_AGENT_KEY_ENV);
    expect(CLOUD_AI_AGENT_KEY_ENV).toBe("ONEUPTIME_AI_AGENT_KEY");
    expect(CLOUD_AI_AGENT_HEALTH_HOST_ENV).toBe(
      "ONEUPTIME_AI_AGENT_HEALTH_HOST",
    );
    expect(config).toContain(`"${CLOUD_AI_AGENT_ONEUPTIME_URL_ENV}"`);
    expect(config).toContain('"HEALTH_HOST"');
    expect(config).toContain('"HEALTH_PORT"');
    expect(resourceAi).toContain(`"${RESOURCE_AI_PROTECTED_TARGETS_ENV}"`);
    expect(resourceAi).toContain('"ONEUPTIME_RESOURCE_TYPE"');
    expect(resourceAi).toContain('"ONEUPTIME_AI_FIXES"');
  });
});

// ---- AWS ------------------------------------------------------------------------

describe("AWS: the template", () => {
  test("creates exactly the named resources: the cluster, its log group, the key's secret, the roles, the security group, the task and the service", () => {
    const resources: Json = template(AWS).Resources;

    expect(
      Object.keys(resources).map((name: string): [string, string] => {
        return [name, resources[name].Type];
      }),
    ).toEqual([
      ["Cluster", "AWS::ECS::Cluster"],
      ["LogGroup", "AWS::Logs::LogGroup"],
      ["AgentKeySecret", "AWS::SecretsManager::Secret"],
      ["ExecutionRole", "AWS::IAM::Role"],
      ["TaskRole", "AWS::IAM::Role"],
      ["WriteRole", "AWS::IAM::Role"],
      ["SecurityGroup", "AWS::EC2::SecurityGroup"],
      ["TaskDefinition", "AWS::ECS::TaskDefinition"],
      ["Service", "AWS::ECS::Service"],
    ]);
    expect(resources.Cluster.Properties.ClusterName).toBe(
      AWS_CLOUD_AI_AGENT_CLUSTER_NAME,
    );
    expect(resources.LogGroup.Properties).toEqual({
      LogGroupName: AWS_CLOUD_AI_AGENT_LOG_GROUP_NAME,
      RetentionInDays: AWS_CLOUD_AI_AGENT_LOG_RETENTION_DAYS,
    });
    expect(AWS_CLOUD_AI_AGENT_LOG_RETENTION_DAYS).toBe(7);
    expect(resources.TaskRole.Properties.RoleName).toBe(
      AWS_CLOUD_AI_AGENT_TASK_ROLE_NAME,
    );
    expect(resources.WriteRole.Properties.RoleName).toBe(
      AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME,
    );
    expect(resources.Service.Properties.ServiceName).toBe(
      AWS_CLOUD_AI_AGENT_SERVICE_NAME,
    );
    expect(resources.TaskDefinition.Properties.Family).toBe(
      CLOUD_AI_AGENT_NAME,
    );
    // Container Insights costs money; the agent needs none of it.
    expect(resources.Cluster.Properties.ClusterSettings).toEqual([
      { Name: "containerInsights", Value: "disabled" },
    ]);
  });

  test("takes the VPC, the subnets and the key as parameters, the key never shown back", () => {
    expect(template(AWS).Parameters).toEqual({
      VpcId: expect.objectContaining({ Type: "AWS::EC2::VPC::Id" }),
      SubnetIds: expect.objectContaining({
        Type: "List<AWS::EC2::Subnet::Id>",
      }),
      AgentKey: expect.objectContaining({
        Type: "String",
        NoEcho: true,
        MinLength: 1,
      }),
    });
    expect(getAwsCloudAiAgentTemplate(AWS)).not.toContain(KEY);
  });

  /*
   * The key the agent registers with is a Secrets Manager secret made from
   * the parameter, never one of the task's variables: those are shown to
   * anyone who may describe the task definition (ReadOnlyAccess), and the
   * key registers agents and sends telemetry for the whole OneUptime
   * project. ECS reads it as the task starts, with the execution role, and
   * nothing else may.
   */
  test("the key is a secret made from its parameter, with no name of its own to collide on", () => {
    const secret: Json = template(AWS).Resources.AgentKeySecret;

    expect(secret.Properties).toEqual({
      Description:
        "The key the OneUptime Cloud AI agent registers with: this account's own.",
      SecretString: { Ref: "AgentKey" },
    });
    // A deleted stack's secret waits out its recovery window: a fixed name would block the next stack.
    expect(secret.Properties.Name).toBeUndefined();
    expect(getAwsCloudAiAgentTemplate(AWS)).not.toContain(KEY);
  });

  test("ECS pulls the image, writes the logs and reads the key with a role of its own, and only that key", () => {
    const role: Json = template(AWS).Resources.ExecutionRole.Properties;

    expect(role.Policies).toEqual([
      {
        PolicyName: "ReadTheAgentKey",
        PolicyDocument: {
          Version: "2012-10-17",
          Statement: [
            {
              Effect: "Allow",
              Action: "secretsmanager:GetSecretValue",
              Resource: { Ref: "AgentKeySecret" },
            },
          ],
        },
      },
    ]);

    // The agent's own roles never read it: only ECS does, before the agent starts.
    const resources: Json = template(AWS).Resources;
    expect(JSON.stringify(resources.TaskRole)).not.toContain("secretsmanager");
    expect(JSON.stringify(resources.WriteRole)).not.toContain("secretsmanager");
  });

  test("ECS pulls the image and writes the logs with a role of its own", () => {
    const role: Json = template(AWS).Resources.ExecutionRole.Properties;

    expect(role.AssumeRolePolicyDocument).toEqual({
      Version: "2012-10-17",
      Statement: [
        {
          Effect: "Allow",
          Principal: { Service: "ecs-tasks.amazonaws.com" },
          Action: "sts:AssumeRole",
        },
      ],
    });
    expect(role.ManagedPolicyArns).toEqual([
      {
        "Fn::Sub":
          "arn:${AWS::Partition}:iam::aws:policy/service-role/AmazonECSTaskExecutionRolePolicy",
      },
    ]);
  });

  test("the task role is this account's ECS tasks' only, and may only assume the write role", () => {
    const role: Json = template(AWS).Resources.TaskRole.Properties;

    expect(role.AssumeRolePolicyDocument.Statement).toEqual([
      {
        Effect: "Allow",
        Principal: { Service: "ecs-tasks.amazonaws.com" },
        Action: "sts:AssumeRole",
        Condition: {
          ArnLike: {
            "aws:SourceArn": {
              "Fn::Sub":
                "arn:${AWS::Partition}:ecs:${AWS::Region}:${AWS::AccountId}:*",
            },
          },
          StringEquals: { "aws:SourceAccount": { Ref: "AWS::AccountId" } },
        },
      },
    ]);
    expect(role.ManagedPolicyArns).toBeUndefined();
    expect(role.Policies).toEqual([
      {
        PolicyName: "AssumeTheWriteRole",
        PolicyDocument: {
          Version: "2012-10-17",
          Statement: [
            {
              Effect: "Allow",
              Action: "sts:AssumeRole",
              Resource: {
                "Fn::Sub": `arn:\${AWS::Partition}:iam::\${AWS::AccountId}:role/${AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME}`,
              },
            },
          ],
        },
      },
    ]);
  });

  test("the write role trusts the task role alone, and holds exactly the permissions of the changes turned on", () => {
    const role: Json = template(AWS).Resources.WriteRole.Properties;
    const policy: Json = writePolicy(AWS);

    expect(role.AssumeRolePolicyDocument.Statement).toEqual([
      {
        Effect: "Allow",
        Principal: { AWS: { "Fn::GetAtt": ["TaskRole", "Arn"] } },
        Action: "sts:AssumeRole",
      },
    ]);
    expect(role.Policies).toHaveLength(1);
    expect(role.ManagedPolicyArns).toBeUndefined();
    expect(
      policy.Statement.filter((entry: Json): boolean => {
        return entry.Effect === "Allow";
      })
        .flatMap((entry: Json): Array<string> => {
          return entry.Action;
        })
        .sort(),
    ).toEqual(getCloudAiAgentRolePermissions(CloudProvider.AWS));

    for (const operations of [
      ["restart-service"],
      ["scale-out", "scale-in"],
      ["redrive-queue", "set-concurrency"],
    ]) {
      expect(
        writePolicy({ ...AWS, enabledOperations: operations })
          .Statement.filter((entry: Json): boolean => {
            return entry.Effect === "Allow";
          })
          .flatMap((entry: Json): Array<string> => {
            return entry.Action;
          })
          .sort(),
      ).toEqual(getCloudAiAgentRolePermissions(CloudProvider.AWS, operations));
    }
  });

  test("the reads go on everything; the changes too, unless a tag is required, then only on resources that carry it", () => {
    const open: Json = writePolicy(AWS);
    const tagged: Json = writePolicy({
      ...AWS,
      requiredTag: CLOUD_AI_DEFAULT_REQUIRED_TAG,
    });

    for (const policy of [open, tagged]) {
      const reads: Json = statement(policy, "ReadWhatAChangeReplaces");
      const changes: Json = statement(policy, "MakeTheChangesTurnedOn");

      expect(reads.Resource).toBe("*");
      expect(reads.Condition).toBeUndefined();
      expect(changes.Resource).toBe("*");
      expect(reads.Action.every(isAwsRead)).toBe(true);
      expect(changes.Action.some(isAwsRead)).toBe(false);
      expect(changes.Action).toEqual(
        expect.arrayContaining([
          "ecs:UpdateService",
          "autoscaling:SetDesiredCapacity",
          "ec2:StartInstances",
          // Reading a queue's messages moves them too: it needs the tag.
          "sqs:ReceiveMessage",
        ]),
      );
    }

    expect(statement(open, "MakeTheChangesTurnedOn").Condition).toBeUndefined();
    expect(statement(tagged, "MakeTheChangesTurnedOn").Condition).toEqual({
      StringEquals: { "aws:ResourceTag/oneuptime-ai": "allow" },
    });
    expect(
      statement(
        writePolicy({ ...AWS, requiredTag: "team:owner=sre@example.com" }),
        "MakeTheChangesTurnedOn",
      ).Condition,
    ).toEqual({
      StringEquals: { "aws:ResourceTag/team:owner": "sre@example.com" },
    });
  });

  test("whatever a session policy allows, the write role never changes the agent's own cluster or service", () => {
    expect(statement(writePolicy(AWS), "NeverChangeTheAgentItself")).toEqual({
      Sid: "NeverChangeTheAgentItself",
      Effect: "Deny",
      Action: "*",
      Resource: [
        {
          "Fn::Sub": `arn:\${AWS::Partition}:ecs:*:\${AWS::AccountId}:cluster/${AWS_CLOUD_AI_AGENT_CLUSTER_NAME}`,
        },
        {
          "Fn::Sub": `arn:\${AWS::Partition}:ecs:*:\${AWS::AccountId}:service/${AWS_CLOUD_AI_AGENT_CLUSTER_NAME}/*`,
        },
      ],
    });
    expect(writePolicy(AWS).Statement).toHaveLength(3);
  });

  test("the policy fits a role's inline policies with room to spare", () => {
    expect(
      JSON.stringify(
        writePolicy({ ...AWS, requiredTag: CLOUD_AI_DEFAULT_REQUIRED_TAG }),
      ).length,
    ).toBeLessThan(4000);
  });

  test("lets nothing in: a security group in the default VPC with no inbound rule", () => {
    const group: Json = template(AWS).Resources.SecurityGroup.Properties;

    expect(group.VpcId).toEqual({ Ref: "VpcId" });
    expect(group.SecurityGroupIngress).toBeUndefined();
    expect(group.SecurityGroupEgress).toEqual([
      expect.objectContaining({ IpProtocol: "-1", CidrIp: "0.0.0.0/0" }),
    ]);
    // The characters EC2 takes in a group's description.
    expect(group.GroupDescription).toMatch(
      /^[A-Za-z0-9 ._:/()#,@[\]+=&;{}$*-]+$/,
    );
  });

  test("runs one small Fargate task of the image, with the agent's environment and its logs in the log group", () => {
    const task: Json = template({ ...AWS, imageTag: "7.1.2" }).Resources
      .TaskDefinition.Properties;
    const container: Json = task.ContainerDefinitions[0];

    expect(task).toEqual(
      expect.objectContaining({
        RequiresCompatibilities: ["FARGATE"],
        NetworkMode: "awsvpc",
        Cpu: "256",
        Memory: "512",
        RuntimePlatform: {
          OperatingSystemFamily: "LINUX",
          CpuArchitecture: "X86_64",
        },
        ExecutionRoleArn: { "Fn::GetAtt": ["ExecutionRole", "Arn"] },
        TaskRoleArn: { "Fn::GetAtt": ["TaskRole", "Arn"] },
      }),
    );
    expect(task.ContainerDefinitions).toHaveLength(1);
    expect(container.Name).toBe(CLOUD_AI_AGENT_NAME);
    expect(container.Image).toBe(
      `docker.io/${RESOURCE_AI_AGENT_IMAGE_REPOSITORY}:7.1.2`,
    );
    expect(container.Essential).toBe(true);
    expect(container.PortMappings).toBeUndefined();
    expect(container.LogConfiguration).toEqual({
      LogDriver: "awslogs",
      Options: {
        "awslogs-group": { Ref: "LogGroup" },
        "awslogs-region": { Ref: "AWS::Region" },
        "awslogs-stream-prefix": "agent",
      },
    });
  });

  test("the task's environment is the agent's, the key from its secret and the write role's own ARN", () => {
    const options: CloudAiAgentSetupOptions = {
      ...AWS,
      fixesMode: "Automatic",
      enabledOperations: ["restart-service", "scale-out"],
      requiredTag: CLOUD_AI_DEFAULT_REQUIRED_TAG,
      protectedTargets: ["arn:aws:ecs:*:123456789012:service/prod/*"],
    };
    const container: Json =
      template(options).Resources.TaskDefinition.Properties
        .ContainerDefinitions[0];

    expect(container.Environment).toEqual(
      getCloudAiAgentEnvironment(options)
        .filter((variable: CloudAiAgentEnvironmentVariable): boolean => {
          return variable.name !== CLOUD_AI_AGENT_KEY_ENV;
        })
        .map((variable: CloudAiAgentEnvironmentVariable): Json => {
          if (variable.name === RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV) {
            return {
              Name: variable.name,
              Value: { "Fn::GetAtt": ["WriteRole", "Arn"] },
            };
          }

          return { Name: variable.name, Value: variable.value };
        }),
    );
    // The key is the one secret, from Secrets Manager, never a variable.
    expect(container.Secrets).toEqual([
      {
        Name: CLOUD_AI_AGENT_KEY_ENV,
        ValueFrom: { Ref: "AgentKeySecret" },
      },
    ]);
    expect(
      getCloudAiAgentEnvironment(options).filter(
        (variable: CloudAiAgentEnvironmentVariable): boolean => {
          return variable.isSecret;
        },
      ),
    ).toEqual([{ name: CLOUD_AI_AGENT_KEY_ENV, value: KEY, isSecret: true }]);
  });

  test("one agent, always on, reaching out through a public IP in the default subnets", () => {
    const service: Json = template(AWS).Resources.Service.Properties;

    expect(service).toEqual({
      ServiceName: AWS_CLOUD_AI_AGENT_SERVICE_NAME,
      Cluster: { Ref: "Cluster" },
      TaskDefinition: { Ref: "TaskDefinition" },
      LaunchType: "FARGATE",
      DesiredCount: 1,
      DeploymentConfiguration: {
        MinimumHealthyPercent: 0,
        MaximumPercent: 100,
        DeploymentCircuitBreaker: { Enable: true, Rollback: true },
      },
      NetworkConfiguration: {
        AwsvpcConfiguration: {
          AssignPublicIp: "ENABLED",
          Subnets: { Ref: "SubnetIds" },
          SecurityGroups: [{ "Fn::GetAtt": ["SecurityGroup", "GroupId"] }],
        },
      },
    });
  });

  test("every reference names a resource or parameter of the template, and nothing refers to itself in a loop", () => {
    const body: Json = template(AWS);
    const known: Set<string> = new Set<string>([
      ...Object.keys(body.Resources),
      ...Object.keys(body.Parameters),
      "AWS::Region",
      "AWS::AccountId",
      "AWS::Partition",
    ]);
    const references: (value: Json) => Array<string> = (
      value: Json,
    ): Array<string> => {
      if (Array.isArray(value)) {
        return value.flatMap(references);
      }

      if (!value || typeof value !== "object") {
        return [];
      }

      const own: Array<string> = [];

      if (typeof value.Ref === "string") {
        own.push(value.Ref);
      }

      if (Array.isArray(value["Fn::GetAtt"])) {
        own.push(value["Fn::GetAtt"][0]);
      }

      return [...own, ...Object.values(value).flatMap(references)];
    };

    for (const name of Object.keys(body.Resources)) {
      for (const reference of references(body.Resources[name])) {
        expect({ name, reference, known: known.has(reference) }).toEqual({
          name,
          reference,
          known: true,
        });
      }
    }

    // The write role trusts the task role, so the task role names it by its ARN, not GetAtt.
    expect(references(body.Resources.TaskRole)).not.toContain("WriteRole");
    expect(references(body.Resources.WriteRole)).toContain("TaskRole");
  });
});

describe("AWS: the command", () => {
  test("reads top to bottom: the shell's account, the default VPC and subnets, the template, then the stack in the right account only", () => {
    const lines: Array<string> =
      getAwsCloudAiAgentSetupCommand(AWS).split("\n");

    expect(lines[0]).toBe(
      "ACCOUNT=$(aws sts get-caller-identity --query Account --output text)",
    );
    expect(lines[1]).toBe(
      'VPC=$(aws ec2 describe-vpcs --filters Name=is-default,Values=true --query "Vpcs[0].VpcId" --output text)',
    );
    expect(lines[2]).toBe(
      `SUBNETS=$(aws ec2 describe-subnets --filters Name=vpc-id,Values="$VPC" Name=default-for-az,Values=true --query "Subnets[].SubnetId" --output text | tr '\\t' ',')`,
    );
    expect(lines[3]).toBe(
      `cat > ${AWS_CLOUD_AI_AGENT_TEMPLATE_FILE} <<'TEMPLATE'`,
    );
    expect(JSON.parse(lines[4] as string)).toEqual(template(AWS));
    expect(lines[5]).toBe("TEMPLATE");
    expect(lines[6]).toBe(`if [ "$ACCOUNT" != ${AWS_ACCOUNT} ]; then`);
    expect(lines[8]).toBe(`elif [ "$VPC" = None ] || [ -z "$SUBNETS" ]; then`);
    expect(lines[10]).toBe("else");
    expect(lines[13]).toBe("fi");
    expect(lines).toHaveLength(14);
  });

  test("creates the stack or updates it - and does nothing when nothing changed - and says the agent is starting only when that worked", () => {
    const deploy: string = getAwsCloudAiAgentSetupCommand(AWS).split("\n")[12]!;

    expect(deploy).toBe(
      `  aws cloudformation deploy --stack-name ${AWS_CLOUD_AI_AGENT_STACK_NAME} --template-file ${AWS_CLOUD_AI_AGENT_TEMPLATE_FILE} --capabilities CAPABILITY_NAMED_IAM --no-fail-on-empty-changeset --parameter-overrides VpcId="$VPC" SubnetIds="$SUBNETS" AgentKey=${KEY} && echo "${CLOUD_AI_AGENT_STARTED_MESSAGE}"`,
    );
  });

  test("a run in the account it was written for deploys the template it wrote, with the default VPC, its subnets and the key", () => {
    const shell: ShellRun = run(getAwsCloudAiAgentSetupCommand(AWS));
    const deploys: Array<Array<string>> = callsTo(
      shell,
      "aws",
      "cloudformation",
      "deploy",
    );

    expect(
      shell.calls.map((call: Array<string>): string => {
        return call.slice(0, 3).join(" ");
      }),
    ).toEqual([
      "aws sts get-caller-identity",
      "aws ec2 describe-vpcs",
      "aws ec2 describe-subnets",
      "aws cloudformation describe-stacks",
      "aws cloudformation deploy",
    ]);
    expect(deploys).toHaveLength(1);
    expect(flagWords(deploys[0]!, "--parameter-overrides")).toEqual([
      "VpcId=vpc-0123456789abcdef0",
      "SubnetIds=subnet-1,subnet-2,subnet-3",
      `AgentKey=${KEY}`,
    ]);
    expect(flag(deploys[0]!, "--capabilities")).toBe("CAPABILITY_NAMED_IAM");
    expect(deploys[0]).toContain("--no-fail-on-empty-changeset");
    expect(flag(deploys[0]!, "--template-file")).toBe(
      AWS_CLOUD_AI_AGENT_TEMPLATE_FILE,
    );
    expect(JSON.parse(shell.template as string)).toEqual(template(AWS));
    expect(
      flag(callsTo(shell, "aws", "ec2", "describe-subnets")[0]!, "--filters"),
    ).toBe("Name=vpc-id,Values=vpc-0123456789abcdef0");
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("a shell signed in to another account makes nothing, and says where to run it", () => {
    const shell: ShellRun = run(getAwsCloudAiAgentSetupCommand(AWS), {
      account: "999999999999",
    });

    expect(callsTo(shell, "aws", "cloudformation")).toEqual([]);
    expect(shell.output).toEqual([
      `This command is for AWS account ${AWS_ACCOUNT}, and this shell is signed in to another one. Open CloudShell in AWS account ${AWS_ACCOUNT} and run the command there.`,
    ]);
  });

  test("a Region with no default VPC, or none of its default subnets, makes nothing and says so", () => {
    for (const scenario of [{ vpc: "None", subnets: "" }, { subnets: "" }]) {
      const shell: ShellRun = run(
        getAwsCloudAiAgentSetupCommand(AWS),
        scenario,
      );

      expect(callsTo(shell, "aws", "cloudformation")).toEqual([]);
      expect(shell.output).toHaveLength(1);
      expect(shell.output[0]).toContain("no default VPC");
    }
  });

  test("a first attempt that rolled back is deleted before the stack is made again", () => {
    const shell: ShellRun = run(getAwsCloudAiAgentSetupCommand(AWS), {
      stackStatus: "ROLLBACK_COMPLETE",
    });

    expect(
      callsTo(shell, "aws", "cloudformation").map(
        (call: Array<string>): string => {
          return call.slice(0, 4).join(" ");
        },
      ),
    ).toEqual([
      "aws cloudformation describe-stacks --stack-name",
      "aws cloudformation delete-stack --stack-name",
      "aws cloudformation wait stack-delete-complete",
      "aws cloudformation deploy --stack-name",
    ]);

    // A stack that is there and fine is updated in place.
    expect(
      callsTo(
        run(getAwsCloudAiAgentSetupCommand(AWS), {
          stackStatus: "UPDATE_COMPLETE",
        }),
        "aws",
        "cloudformation",
        "delete-stack",
      ),
    ).toEqual([]);
  });

  test("a failed deploy never says the agent is starting", () => {
    const shell: ShellRun = run(getAwsCloudAiAgentSetupCommand(AWS), {
      deployExit: 255,
    });

    expect(shell.output).not.toContain(CLOUD_AI_AGENT_STARTED_MESSAGE);
  });

  test("runs where the shell is unless a Region is given, then every regional call names it", () => {
    const command: string = getAwsCloudAiAgentSetupCommand({
      ...AWS,
      region: "eu-west-1",
    });
    const shell: ShellRun = run(command, { stackStatus: "ROLLBACK_COMPLETE" });

    expect(CLOUD_AI_AGENT_DEFAULT_REGIONS[CloudProvider.AWS]).toBeNull();
    expect(getAwsCloudAiAgentSetupCommand(AWS)).not.toContain("--region");

    for (const call of shell.calls) {
      if (call[1] === "sts") {
        expect(call).not.toContain("--region");
        continue;
      }

      expect({
        call: call.slice(0, 3),
        region: flag(call, "--region"),
      }).toEqual({ call: call.slice(0, 3), region: "eu-west-1" });
    }
  });
});

// ---- Azure ----------------------------------------------------------------------

describe("Azure: the roles", () => {
  test("the changes' role is the changes' actions on the one subscription, named for it", () => {
    const definition: AzureCloudAiAgentRoleDefinition =
      getAzureCloudAiAgentRoleDefinition({
        ...AZURE,
        enabledOperations: ["restart-service", "scale-out"],
      });

    expect(definition).toEqual({
      Name: `OneUptime AI Agent (${AZURE_SUBSCRIPTION})`,
      IsCustom: true,
      Description: expect.any(String),
      Actions: getCloudAiAgentRolePermissions(CloudProvider.Azure, [
        "restart-service",
        "scale-out",
      ]),
      NotActions: [],
      DataActions: [],
      NotDataActions: [],
      AssignableScopes: [`/subscriptions/${AZURE_SUBSCRIPTION}`],
    });
  });

  test("the reads' role is the same changes' reads alone, on the same subscription, named for it", () => {
    const definition: AzureCloudAiAgentRoleDefinition =
      getAzureCloudAiAgentReaderRoleDefinition({
        ...AZURE,
        enabledOperations: ["restart-service", "scale-out"],
      });

    expect(definition).toEqual({
      Name: `OneUptime AI Agent Reader (${AZURE_SUBSCRIPTION})`,
      IsCustom: true,
      Description: expect.any(String),
      Actions: getAzureCloudAiAgentReaderPermissions([
        "restart-service",
        "scale-out",
      ]),
      NotActions: [],
      DataActions: [],
      NotDataActions: [],
      AssignableScopes: [`/subscriptions/${AZURE_SUBSCRIPTION}`],
    });
    expect(definition.Description).toContain("write identity");
  });

  test("a custom role's name is the whole tenant's, so each subscription's has its own, the reads' role too", () => {
    expect(getAzureCloudAiAgentRoleName(AZURE_SUBSCRIPTION)).toBe(
      `${AZURE_CLOUD_AI_AGENT_ROLE_NAME} (${AZURE_SUBSCRIPTION})`,
    );
    expect(getAzureCloudAiAgentReaderRoleName(AZURE_SUBSCRIPTION)).toBe(
      `${AZURE_CLOUD_AI_AGENT_READER_ROLE_NAME} (${AZURE_SUBSCRIPTION})`,
    );

    for (const name of [
      getAzureCloudAiAgentRoleName,
      getAzureCloudAiAgentReaderRoleName,
    ]) {
      expect(name(` ${AZURE_SUBSCRIPTION.toUpperCase()} `)).toBe(
        name(AZURE_SUBSCRIPTION),
      );
      expect(name("11111111-2222-4333-8444-555555555555")).not.toBe(
        name(AZURE_SUBSCRIPTION),
      );
    }

    // Two roles, never one name for both.
    expect(getAzureCloudAiAgentReaderRoleName(AZURE_SUBSCRIPTION)).not.toBe(
      getAzureCloudAiAgentRoleName(AZURE_SUBSCRIPTION),
    );
  });

  test("the agent's own identity reads and nothing else: every action of its role ends in /read, and holds every read of the changes'", () => {
    for (const operations of [
      undefined,
      ["restart-service"],
      ["roll-back-service"],
      ["fail-over-database", "scale-out"],
      ["stop-instance"],
    ]) {
      const all: Array<string> = getCloudAiAgentRolePermissions(
        CloudProvider.Azure,
        operations,
      );
      const reads: Array<string> =
        getAzureCloudAiAgentReaderPermissions(operations);

      expect(reads.length).toBeGreaterThan(0);

      for (const permission of all) {
        expect({
          permission,
          isRead: reads.includes(permission),
        }).toEqual({ permission, isRead: permission.endsWith("/read") });
      }

      expect(
        reads.every((permission: string): boolean => {
          return all.includes(permission);
        }),
      ).toBe(true);
      // Test connection's read of the subscription is always the agent's own.
      expect(reads).toContain("Microsoft.Resources/subscriptions/read");
      // Neither role touches an identity: the agent can make, attach or take none.
      for (const permission of [...all, ...reads]) {
        expect(permission).not.toMatch(/Microsoft\.ManagedIdentity/i);
      }
    }

    // A restart is the write identity's alone; the read before it, the agent's own too.
    expect(getAzureCloudAiAgentReaderPermissions(["restart-service"])).toEqual(
      expect.arrayContaining(["Microsoft.Web/sites/read"]),
    );
    expect(
      getAzureCloudAiAgentReaderPermissions(["restart-service"]),
    ).not.toContain("Microsoft.Web/sites/restart/action");
    expect(
      getCloudAiAgentRolePermissions(CloudProvider.Azure, ["restart-service"]),
    ).toContain("Microsoft.Web/sites/restart/action");
  });

  test("has no tag condition: Azure has none for these actions, so the agent checks the tag", () => {
    const command: string = getAzureCloudAiAgentSetupCommand({
      ...AZURE,
      requiredTag: CLOUD_AI_DEFAULT_REQUIRED_TAG,
    });

    expect(command).not.toContain("Condition");
    expect(command).not.toContain("ResourceTag");
    expect(
      environmentOf({ ...AZURE, requiredTag: CLOUD_AI_DEFAULT_REQUIRED_TAG })[
        RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV
      ],
    ).toBe(CLOUD_AI_DEFAULT_REQUIRED_TAG);
  });
});

/*
 * The Container App's own (system-assigned) identity only reads, and every
 * change runs as the write identity: a user-assigned managed identity,
 * attached to the agent's Container App and to nothing else, holding the
 * changes' role. Azure hands a managed identity's token only to code that
 * runs where it is attached, never one narrower or shorter-lived than its
 * roles, so being attached to that one app is all the agent's own identity
 * gets of it: no role on the identity (Managed Identity Operator would let
 * the agent attach it to whatever it may write), no federated credential
 * (Azure lets a user-assigned identity trust none issued by Entra ID).
 */
describe("Azure: the agent's own identity reads, its changes run as the write identity", () => {
  const WRITE_IDENTITY: string = `/subscriptions/${AZURE_SUBSCRIPTION}/resourceGroups/oneuptime-ai-agent/providers/Microsoft.ManagedIdentity/userAssignedIdentities/oneuptime-ai-agent-write`;

  test("two identities: the Container App's own, and a user-assigned write identity named for what it does", () => {
    expect(AZURE_CLOUD_AI_AGENT_WRITE_IDENTITY_NAME).toBe(
      "oneuptime-ai-agent-write",
    );
    // A user-assigned identity's name: 3 to 128 letters, digits, - and _, from a letter or a digit.
    expect(AZURE_CLOUD_AI_AGENT_WRITE_IDENTITY_NAME).toMatch(
      /^[A-Za-z0-9][A-Za-z0-9_-]{2,127}$/,
    );
    expect(getAzureCloudAiAgentWriteIdentityId(AZURE_SUBSCRIPTION)).toBe(
      WRITE_IDENTITY,
    );
    expect(
      getAzureCloudAiAgentWriteIdentityId(
        ` ${AZURE_SUBSCRIPTION.toUpperCase()} `,
      ),
    ).toBe(WRITE_IDENTITY);
  });

  test("the reads' role is the app's own identity's, the changes' role the write identity's - both on the subscription, and no other role to anyone", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE));
    const definitions: Array<Json> = callsTo(
      shell,
      "az",
      "role",
      "definition",
      "create",
    ).map((call: Array<string>): Json => {
      return JSON.parse(flag(call, "--role-definition") as string);
    });
    const assignments: Array<Array<string>> = callsTo(
      shell,
      "az",
      "role",
      "assignment",
      "create",
    );

    expect(definitions).toEqual([
      getAzureCloudAiAgentRoleDefinition(AZURE),
      getAzureCloudAiAgentReaderRoleDefinition(AZURE),
    ]);
    expect(
      assignments.map((call: Array<string>): Array<string | undefined> => {
        return [
          flag(call, "--assignee-object-id"),
          flag(call, "--assignee-principal-type"),
          flag(call, "--role"),
          flag(call, "--scope"),
        ];
      }),
    ).toEqual([
      [
        PRINCIPAL,
        "ServicePrincipal",
        READER_ROLE_ID,
        `/subscriptions/${AZURE_SUBSCRIPTION}`,
      ],
      [
        WRITE_PRINCIPAL,
        "ServicePrincipal",
        ROLE_ID,
        `/subscriptions/${AZURE_SUBSCRIPTION}`,
      ],
    ]);
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("the grant between them: the write identity is attached to the agent's Container App and to nothing else, by its resource ID, and nothing is granted on it", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE));
    const app: Array<string> = callsTo(
      shell,
      "az",
      "containerapp",
      "create",
    )[0]!;
    const made: Array<string> = callsTo(shell, "az", "identity", "create")[0]!;

    expect(app).toContain("--system-assigned");
    expect(flagWords(app, "--user-assigned")).toEqual([WRITE_IDENTITY]);
    // Made beside the app, in the agent's own resource group.
    expect(flag(made, "--name")).toBe(AZURE_CLOUD_AI_AGENT_WRITE_IDENTITY_NAME);
    expect(flag(made, "--resource-group")).toBe(
      AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP,
    );
    expect(flag(made, "--location")).toBe(
      CLOUD_AI_AGENT_DEFAULT_REGIONS[CloudProvider.Azure],
    );
    // Every role it assigns is one of its own two, on the subscription: none on an identity.
    for (const call of callsTo(shell, "az", "role", "assignment", "create")) {
      expect([ROLE_ID, READER_ROLE_ID]).toContain(flag(call, "--role"));
      expect(flag(call, "--scope")).toBe(
        `/subscriptions/${AZURE_SUBSCRIPTION}`,
      );
    }
    // No federated credential, no other identity, no other attachment.
    expect(
      shell.calls.filter((call: Array<string>): boolean => {
        return call.includes("federated-credential");
      }),
    ).toEqual([]);
    expect(
      callsTo(shell, "az", "identity").map((call: Array<string>): string => {
        return call[2] as string;
      }),
    ).toEqual(["show", "create"]);
    expect(callsTo(shell, "az", "containerapp", "identity")).toEqual([]);
    expect(getAzureCloudAiAgentSetupCommand(AZURE)).not.toContain(
      "Managed Identity Operator",
    );
  });

  test("an agent set up before held the changes' role itself: once the write identity holds it, running the command again takes it away", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE), {
      exists: true,
    });
    const removed: Array<Array<string>> = callsTo(
      shell,
      "az",
      "role",
      "assignment",
      "delete",
    );

    expect(removed).toHaveLength(1);
    expect(flag(removed[0]!, "--assignee")).toBe(PRINCIPAL);
    expect(flag(removed[0]!, "--role")).toBe(ROLE_ID);
    expect(flag(removed[0]!, "--scope")).toBe(
      `/subscriptions/${AZURE_SUBSCRIPTION}`,
    );

    // Only after the write identity holds the changes, so no change has nobody to run as.
    const order: Array<string> = shell.calls.map(
      (call: Array<string>): string => {
        return call.slice(1, 4).join(" ");
      },
    );

    expect(order.indexOf("role assignment delete")).toBeGreaterThan(
      order.lastIndexOf("role assignment create"),
    );
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("an app's identity that never held it is no failure: a delete that finds nothing still ends with the agent starting", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE), {
      assignmentDeleteExit: 1,
    });

    expect(callsTo(shell, "az", "role", "assignment", "delete")).toHaveLength(
      1,
    );
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("the agent is told which identity its changes run as, by its resource ID - in the command, and to run it elsewhere", () => {
    expect(RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV).toBe(
      "ONEUPTIME_AI_AZURE_WRITE_IDENTITY",
    );
    expect(environmentOf(AZURE)[RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV]).toBe(
      WRITE_IDENTITY,
    );

    const app: Array<string> = callsTo(
      run(getAzureCloudAiAgentSetupCommand(AZURE)),
      "az",
      "containerapp",
      "create",
    )[0]!;

    expect(flagWords(app, "--env-vars")).toContain(
      `${RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV}=${WRITE_IDENTITY}`,
    );
    // The identity the app is given is the one the agent asks for.
    expect(flagWords(app, "--user-assigned")).toEqual([
      environmentOf(AZURE)[RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV],
    ]);

    // Only Azure's agent has one.
    for (const options of [AWS, GCP, GCP_RUN]) {
      expect(
        environmentOf(options)[RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV],
      ).toBeUndefined();
    }
  });

  test("the write identity is made once: a run that finds it keeps it, and its object id", () => {
    const again: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE), {
      exists: true,
    });

    expect(callsTo(again, "az", "identity", "create")).toEqual([]);
    expect(callsTo(again, "az", "identity", "show")).toHaveLength(1);
    expect(
      flag(
        callsTo(again, "az", "role", "assignment", "create")[1]!,
        "--assignee-object-id",
      ),
    ).toBe(WRITE_PRINCIPAL);
  });

  test("an identity that could not be made: no app, no role, and never the line that says the agent is starting", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE), {
      identityExit: 1,
    });

    expect(callsTo(shell, "az", "identity", "create")).toHaveLength(1);
    expect(callsTo(shell, "az", "containerapp", "create")).toEqual([]);
    expect(callsTo(shell, "az", "role", "assignment")).toEqual([]);
    expect(shell.output).toEqual([]);
  });

  test("the write identity is one of the agent's own, which it never changes", () => {
    expect(
      getCloudAiAgentOwnTargets({
        provider: "azure",
        accountId: AZURE_SUBSCRIPTION,
      }).some((pattern: string): boolean => {
        return globMatchesTarget(pattern, WRITE_IDENTITY.toLowerCase());
      }),
    ).toBe(true);
  });
});

describe("Azure: the command", () => {
  test("works in the subscription it was written for: every call but the extension's names it", () => {
    const command: string = getAzureCloudAiAgentSetupCommand(AZURE);
    const lines: Array<string> = command.split("\n");

    expect(lines[0]).toBe(`SUBSCRIPTION=${AZURE_SUBSCRIPTION}`);

    for (const call of run(command).calls) {
      if (call[1] === "extension") {
        expect(call).toEqual([
          "az",
          "extension",
          "add",
          "--name",
          "containerapp",
          "--upgrade",
          "-y",
          "--only-show-errors",
        ]);
        continue;
      }

      expect({
        call: call.slice(0, 3),
        subscription: flag(call, "--subscription"),
      }).toEqual({ call: call.slice(0, 3), subscription: AZURE_SUBSCRIPTION });
    }
  });

  test("a first run makes the roles, the group, the write identity, the environment and the app, and gives each identity its role", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE));

    expect(
      shell.calls.map((call: Array<string>): string => {
        return call.slice(0, 4).join(" ");
      }),
    ).toEqual([
      "az extension add --name",
      "az role definition create",
      "az role definition create",
      "az provider register --subscription",
      "az provider register --subscription",
      "az group show --subscription",
      "az group create --subscription",
      "az identity show --subscription",
      "az identity create --subscription",
      "az containerapp env show",
      "az containerapp env create",
      "az containerapp create --subscription",
      "az containerapp show --subscription",
      "az role assignment create",
      "az role assignment create",
      "az role assignment delete",
      // One agent per subscription: is there a VM an earlier run made?
      "az vm show --subscription",
    ]);

    expect(flag(callsTo(shell, "az", "group", "create")[0]!, "--name")).toBe(
      AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP,
    );
    expect(
      flag(callsTo(shell, "az", "containerapp", "env", "create")[0]!, "--name"),
    ).toBe(AZURE_CLOUD_AI_AGENT_ENVIRONMENT_NAME);
    expect(
      flag(
        callsTo(shell, "az", "containerapp", "env", "create")[0]!,
        "--logs-destination",
      ),
    ).toBe("none");
    expect(
      callsTo(shell, "az", "provider", "register").map(
        (call: Array<string>): string | undefined => {
          return flag(call, "--namespace");
        },
      ),
    ).toEqual(["Microsoft.App", "Microsoft.ManagedIdentity"]);
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("the app: one replica of the image, always on, with its own identity and the write identity, the key as a secret and the agent's variables", () => {
    const options: CloudAiAgentSetupOptions = {
      ...AZURE,
      fixesMode: "BypassApproval",
      enabledOperations: ["restart-service"],
      protectedTargets: [
        `/subscriptions/${AZURE_SUBSCRIPTION}/resourcegroups/prod/*`,
      ],
    };
    const app: Array<string> = callsTo(
      run(getAzureCloudAiAgentSetupCommand(options)),
      "az",
      "containerapp",
      "create",
    )[0]!;

    expect(flag(app, "--name")).toBe(AZURE_CLOUD_AI_AGENT_APP_NAME);
    expect(flag(app, "--resource-group")).toBe(
      AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP,
    );
    expect(flag(app, "--environment")).toBe(
      AZURE_CLOUD_AI_AGENT_ENVIRONMENT_NAME,
    );
    expect(flag(app, "--image")).toBe(getCloudAiAgentImage());
    expect(flag(app, "--cpu")).toBe("0.25");
    expect(flag(app, "--memory")).toBe("0.5Gi");
    expect(flag(app, "--min-replicas")).toBe("1");
    expect(flag(app, "--max-replicas")).toBe("1");
    expect(app).toContain("--system-assigned");
    expect(flagWords(app, "--user-assigned")).toEqual([
      getAzureCloudAiAgentWriteIdentityId(AZURE_SUBSCRIPTION),
    ]);
    // Nothing comes in: the agent asks OneUptime for its work.
    expect(app).not.toContain("--ingress");
    expect(app).not.toContain("--target-port");
    expect(flagWords(app, "--secrets")).toEqual([
      `${AZURE_CLOUD_AI_AGENT_SECRET_NAME}=${KEY}`,
    ]);
    expect(flagWords(app, "--env-vars")).toEqual([
      ...getCloudAiAgentEnvironment(options).map(
        (variable: CloudAiAgentEnvironmentVariable): string => {
          return variable.isSecret
            ? `${variable.name}=secretref:${AZURE_CLOUD_AI_AGENT_SECRET_NAME}`
            : `${variable.name}=${variable.value}`;
        },
      ),
      // The write identity's object id, as Azure answered for it.
      `${RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV}=${WRITE_PRINCIPAL}`,
    ]);
  });

  /*
   * The write identity's object id, as Azure answers for the identity the
   * command makes or finds: what the Activity Log names as the caller of
   * the agent's changes. Passed to the agent so its posture names it from
   * the start, and the Changes page marks its changes before its first
   * change or Test connection, and after a restart (#6212).
   */
  test("the app is given the write identity's object id, as Azure answered for it: on a first run and on a run again", () => {
    for (const exists of [false, true]) {
      const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE), {
        exists,
      });
      const app: Array<string> = callsTo(
        shell,
        "az",
        "containerapp",
        "create",
      )[0]!;
      const identity: Array<string> = callsTo(
        shell,
        "az",
        "identity",
        exists ? "show" : "create",
      )[0]!;

      // The id Azure answered with: the identity's principalId, read as text.
      expect(flag(identity, "--query")).toBe("principalId");
      expect(flag(identity, "--output")).toBe("tsv");
      expect(
        flagWords(app, "--env-vars").filter((word: string): boolean => {
          return word.startsWith(
            `${RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV}=`,
          );
        }),
      ).toEqual([
        `${RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV}=${WRITE_PRINCIPAL}`,
      ]);
    }
  });

  test("written as the shell's value of WRITE_PRINCIPAL, never as a value of the dialog's: Azure makes the id", () => {
    const command: string = getAzureCloudAiAgentSetupCommand(AZURE);

    expect(command).toContain(
      ` ${RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV}="$WRITE_PRINCIPAL" `,
    );
    // Only from the identity's own answer, set before the app is written.
    expect(command.indexOf("WRITE_PRINCIPAL=$(az identity show")).toBeLessThan(
      command.indexOf(`${RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV}=`),
    );
    expect(command).toContain(
      '[ -n "$WRITE_PRINCIPAL" ] && az containerapp create',
    );
  });

  test("not among the variables for running the agent elsewhere, which Azure has made no id for: the agent learns it from the identity's first token", () => {
    expect(
      getCloudAiAgentEnvironment(AZURE).map(
        (variable: CloudAiAgentEnvironmentVariable): string => {
          return variable.name;
        },
      ),
    ).not.toContain(RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV);
  });

  test("only Azure's command carries it", () => {
    for (const options of [AWS, GCP]) {
      expect(getCloudAiAgentSetupCommand(options)).not.toContain(
        RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV,
      );
    }
  });

  test("running it again updates both roles, keeps the group, the write identity and the environment, and writes the app whole again", () => {
    const first: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE));
    const again: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE), {
      exists: true,
    });

    expect(
      again.calls.map((call: Array<string>): string => {
        return call.slice(0, 4).join(" ");
      }),
    ).toEqual([
      "az extension add --name",
      "az role definition create",
      "az role definition update",
      "az role definition create",
      "az role definition update",
      "az provider register --subscription",
      "az provider register --subscription",
      "az group show --subscription",
      "az identity show --subscription",
      "az containerapp env show",
      "az containerapp create --subscription",
      "az containerapp show --subscription",
      "az role assignment create",
      "az role assignment create",
      "az role assignment delete",
      "az vm show --subscription",
    ]);

    const definitionsOf: (shell: ShellRun, verb: string) => Array<string> = (
      shell: ShellRun,
      verb: string,
    ): Array<string> => {
      return callsTo(shell, "az", "role", "definition", verb).map(
        (call: Array<string>): string => {
          return flag(call, "--role-definition") as string;
        },
      );
    };

    expect(definitionsOf(again, "update")).toEqual(
      definitionsOf(first, "create"),
    );
    expect(callsTo(again, "az", "containerapp", "create")).toEqual(
      callsTo(first, "az", "containerapp", "create"),
    );
    expect(again.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("turning a change off and running it again takes its actions out of both roles", () => {
    const definitions: (operations: Array<string>) => Array<Json> = (
      operations: Array<string>,
    ): Array<Json> => {
      return callsTo(
        run(
          getAzureCloudAiAgentSetupCommand({
            ...AZURE,
            enabledOperations: operations,
          }),
        ),
        "az",
        "role",
        "definition",
      ).map((call: Array<string>): Json => {
        return JSON.parse(flag(call, "--role-definition")!);
      });
    };
    const [both, bothReads] = definitions(["restart-service", "stop-instance"]);
    const [one, oneReads] = definitions(["restart-service"]);

    expect(both.Actions).toContain(
      "Microsoft.Compute/virtualMachines/deallocate/action",
    );
    expect(bothReads.Actions).toContain(
      "Microsoft.Compute/virtualMachines/read",
    );
    expect(one.Actions).not.toContain(
      "Microsoft.Compute/virtualMachines/deallocate/action",
    );
    expect(oneReads.Actions).not.toContain(
      "Microsoft.Compute/virtualMachines/read",
    );
    expect(one.Actions).toEqual(
      getCloudAiAgentRolePermissions(CloudProvider.Azure, ["restart-service"]),
    );
    expect(oneReads.Actions).toEqual(
      getAzureCloudAiAgentReaderPermissions(["restart-service"]),
    );
  });

  test("runs in East US unless a region is given: the group, the write identity and the environment", () => {
    expect(CLOUD_AI_AGENT_DEFAULT_REGIONS[CloudProvider.Azure]).toBe("eastus");

    for (const [region, expected] of [
      [undefined, "eastus"],
      ["westeurope", "westeurope"],
    ] as Array<[string | undefined, string]>) {
      const shell: ShellRun = run(
        getAzureCloudAiAgentSetupCommand({ ...AZURE, region }),
      );

      expect(
        flag(callsTo(shell, "az", "group", "create")[0]!, "--location"),
      ).toBe(expected);
      expect(
        flag(callsTo(shell, "az", "identity", "create")[0]!, "--location"),
      ).toBe(expected);
      expect(
        flag(
          callsTo(shell, "az", "containerapp", "env", "create")[0]!,
          "--location",
        ),
      ).toBe(expected);
    }
  });

  test("an app that could not be written gets no role and never says the agent is starting", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE), {
      deployExit: 1,
    });

    expect(callsTo(shell, "az", "containerapp", "create")).toHaveLength(1);
    expect(callsTo(shell, "az", "containerapp", "show")).toEqual([]);
    expect(callsTo(shell, "az", "role", "assignment")).toEqual([]);
    expect(shell.output).toEqual([]);
  });
});

// ---- Azure on its own VM -------------------------------------------------------

/*
 * Azure's other host (#6212), for a subscription that cannot use
 * Container Apps: one small VM in a network of its own that lets nothing
 * in, whose own identity only reads, with the write identity attached to it
 * alone, and the key in a Key Vault of its own that only that identity may
 * read. Pinned against the fake az; it has not run against a real
 * subscription.
 */
describe("Azure on its own VM: the command", () => {
  test("a first run: the roles, the providers, the group, the write identity, the vault and its key, the VM, then each identity's access", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE_VM), {
      noApp: true,
    });

    expect(
      shell.calls.map((call: Array<string>): string => {
        return call.slice(0, 4).join(" ");
      }),
    ).toEqual([
      "az role definition create",
      "az role definition create",
      "az provider register --subscription",
      "az provider register --subscription",
      "az provider register --subscription",
      "az provider register --subscription",
      "az group show --subscription",
      "az group create --subscription",
      "az identity show --subscription",
      "az identity create --subscription",
      "az keyvault show --subscription",
      "az keyvault create --subscription",
      "az keyvault secret set",
      "az keyvault secret list-versions",
      "az vm show --subscription",
      `ssh-keygen -q -t ed25519`,
      "az vm create --subscription",
      "az vm show --subscription",
      "az keyvault set-policy --subscription",
      "az role assignment create",
      "az role assignment create",
      "az containerapp show --subscription",
    ]);
    expect(
      callsTo(shell, "az", "provider", "register").map(
        (call: Array<string>): string | undefined => {
          return flag(call, "--namespace");
        },
      ),
    ).toEqual([
      "Microsoft.Compute",
      "Microsoft.Network",
      "Microsoft.KeyVault",
      "Microsoft.ManagedIdentity",
    ]);
    // No Container Apps extension: nothing of Container Apps is made.
    expect(callsTo(shell, "az", "extension")).toEqual([]);
    expect(callsTo(shell, "az", "containerapp", "create")).toEqual([]);
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
    // Every call names the subscription the command was written for.
    for (const call of shell.calls) {
      if (call[0] === "az" && call[1] !== "keyvault" && call[2] !== "secret") {
        expect({
          call: call.slice(0, 3),
          subscription: flag(call, "--subscription"),
        }).toEqual({
          call: call.slice(0, 3),
          subscription: AZURE_SUBSCRIPTION,
        });
      }
    }
  });

  test("the VM: Standard_B1s on Ubuntu, Trusted Launch, its own identity and the write identity, in a network of its own that lets nothing in, with a key nobody keeps", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE_VM), {
      noApp: true,
    });
    const vm: Array<string> = callsTo(shell, "az", "vm", "create")[0]!;

    expect(flag(vm, "--name")).toBe(AZURE_CLOUD_AI_AGENT_VM_NAME);
    expect(flag(vm, "--resource-group")).toBe(
      AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP,
    );
    expect(flag(vm, "--location")).toBe("eastus");
    expect(flag(vm, "--size")).toBe("Standard_B1s");
    expect(flag(vm, "--image")).toBe("Ubuntu2404");
    expect(flag(vm, "--os-disk-size-gb")).toBe("30");
    expect(flag(vm, "--storage-sku")).toBe("Standard_LRS");
    // Its disk and network card go with it.
    expect(flag(vm, "--os-disk-delete-option")).toBe("Delete");
    expect(flag(vm, "--nic-delete-option")).toBe("Delete");
    expect(flag(vm, "--security-type")).toBe("TrustedLaunch");
    expect(flag(vm, "--enable-secure-boot")).toBe("true");
    expect(flag(vm, "--enable-vtpm")).toBe("true");
    // Its own identity, and the write identity attached to it alone.
    expect(flagWords(vm, "--assign-identity")).toEqual([
      "[system]",
      getAzureCloudAiAgentWriteIdentityId(AZURE_SUBSCRIPTION),
    ]);
    // A network of its own, whose security group allows nothing in.
    expect(flag(vm, "--vnet-name")).toBe(AZURE_CLOUD_AI_AGENT_NETWORK_NAME);
    expect(flag(vm, "--subnet")).toBe(AZURE_CLOUD_AI_AGENT_NETWORK_NAME);
    expect(flag(vm, "--nsg")).toBe(AZURE_CLOUD_AI_AGENT_NETWORK_NAME);
    expect(flag(vm, "--nsg-rule")).toBe("NONE");
    // An address for its way out; a Standard one takes nothing in that no rule allows.
    expect(flag(vm, "--public-ip-sku")).toBe("Standard");
    // SSH keys only, and a pair the command throws away: nobody can sign in.
    expect(flag(vm, "--authentication-type")).toBe("ssh");
    expect(vm).not.toContain("--generate-ssh-keys");
    expect(vm).not.toContain("--admin-password");
    expect(shell.files).toEqual([]);
    expect(flag(callsTo(shell, "ssh-keygen")[0]!, "-N")).toBe("");
    // Nothing comes in, so no port is opened and no other identity is attached.
    expect(vm).not.toContain("--ports");
    expect(vm.join(" ")).not.toMatch(/Managed Identity Operator|--role/);
  });

  test("least privilege: the VM's identity gets the reads' role and the vault's get on secrets, the write identity the changes' role, and nothing else", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE_VM), {
      noApp: true,
    });
    const policy: Array<string> = callsTo(
      shell,
      "az",
      "keyvault",
      "set-policy",
    )[0]!;
    const assignments: Array<Array<string>> = callsTo(
      shell,
      "az",
      "role",
      "assignment",
    );

    expect(flag(policy, "--object-id")).toBe(VM_PRINCIPAL);
    expect(flagWords(policy, "--secret-permissions")).toEqual(["get"]);
    for (const other of [
      "--key-permissions",
      "--certificate-permissions",
      "--storage-permissions",
    ]) {
      expect(policy).not.toContain(other);
    }
    expect(
      assignments.map((call: Array<string>): Array<string | undefined> => {
        return [
          call[3],
          flag(call, "--assignee-object-id"),
          flag(call, "--role"),
          flag(call, "--scope"),
        ];
      }),
    ).toEqual([
      [
        "create",
        VM_PRINCIPAL,
        READER_ROLE_ID,
        `/subscriptions/${AZURE_SUBSCRIPTION}`,
      ],
      [
        "create",
        WRITE_PRINCIPAL,
        ROLE_ID,
        `/subscriptions/${AZURE_SUBSCRIPTION}`,
      ],
    ]);
    // The vault: the agent's resource group, its access policies its own.
    const vault: Array<string> = callsTo(shell, "az", "keyvault", "create")[0]!;

    expect(flag(vault, "--name")).toBe(
      getAzureCloudAiAgentKeyVaultName(AZURE_SUBSCRIPTION),
    );
    expect(flag(vault, "--resource-group")).toBe(
      AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP,
    );
    expect(flag(vault, "--enable-rbac-authorization")).toBe("false");
  });

  test("the key: in the vault from a file the command removes, never on a command line, and its older versions disabled", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE_VM), {
      noApp: true,
      vaultVersions: [
        "https://vault/secrets/agent-key/1",
        KEY_VERSION_ID,
        "https://vault/secrets/agent-key/0",
      ],
    });

    expect(shell.vaultSecret).toBe(`${KEY}\n`);
    for (const call of shell.calls) {
      expect(call.join(" ")).not.toContain(KEY);
    }
    expect(shell.files).toEqual([]);
    expect(
      callsTo(shell, "az", "keyvault", "secret", "set-attributes").map(
        (call: Array<string>): Array<string | undefined> => {
          return [flag(call, "--id"), flag(call, "--enabled")];
        },
      ),
    ).toEqual([
      ["https://vault/secrets/agent-key/1", "false"],
      ["https://vault/secrets/agent-key/0", "false"],
    ]);
    // Only the vault's enabled versions are asked for.
    expect(
      flag(
        callsTo(shell, "az", "keyvault", "secret", "list-versions")[0]!,
        "--query",
      ),
    ).toBe("[?attributes.enabled].id");
  });

  test("a key the vault would not take: nothing disabled, no VM, and it says the VM did not start", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE_VM), {
      noApp: true,
      secretSetExit: 1,
    });

    expect(
      callsTo(shell, "az", "keyvault", "secret", "set-attributes"),
    ).toEqual([]);
    expect(callsTo(shell, "az", "vm", "create")).toEqual([]);
    expect(callsTo(shell, "az", "role", "assignment")).toEqual([]);
    expect(shell.output).toEqual([AZURE_CLOUD_AI_AGENT_VM_REFUSED_MESSAGE]);
  });

  test("a VM Azure would not create: no access, no role, and what to do instead", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE_VM), {
      noApp: true,
      vmExit: 1,
    });

    expect(callsTo(shell, "az", "keyvault", "set-policy")).toEqual([]);
    expect(callsTo(shell, "az", "role", "assignment")).toEqual([]);
    expect(callsTo(shell, "az", "containerapp", "delete")).toEqual([]);
    expect(shell.output).toEqual([AZURE_CLOUD_AI_AGENT_VM_REFUSED_MESSAGE]);
    expect(AZURE_CLOUD_AI_AGENT_VM_REFUSED_MESSAGE).toContain(
      "choose Container Apps under More fields",
    );
    // No key pair left behind either.
    expect(shell.files).toEqual([]);
  });

  test("a write identity that could not be made: no VM", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE_VM), {
      noApp: true,
      identityExit: 1,
    });

    expect(callsTo(shell, "az", "vm", "create")).toEqual([]);
    expect(callsTo(shell, "ssh-keygen")).toEqual([]);
    expect(shell.output).toEqual([AZURE_CLOUD_AI_AGENT_VM_REFUSED_MESSAGE]);
  });

  test("run again: the VM an earlier run made gets both identities, its start script anew and a restart - no new VM", () => {
    const shell: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE_VM), {
      exists: true,
      azureVm: true,
      noApp: true,
    });

    expect(callsTo(shell, "az", "vm", "create")).toEqual([]);
    expect(callsTo(shell, "ssh-keygen")).toEqual([]);
    expect(
      flagWords(
        callsTo(shell, "az", "vm", "identity", "assign")[0]!,
        "--identities",
      ),
    ).toEqual([
      "[system]",
      getAzureCloudAiAgentWriteIdentityId(AZURE_SUBSCRIPTION),
    ]);
    expect(callsTo(shell, "az", "vm", "update")).toHaveLength(1);
    expect(callsTo(shell, "az", "vm", "restart")).toHaveLength(1);
    // The file the VM is given, as a here-document writes it: with its last line ended.
    expect(shell.vmUserData).toBe(
      `${getAzureCloudAiAgentStartScript(AZURE_VM, WRITE_PRINCIPAL)}\n`,
    );
    expect(callsTo(shell, "az", "keyvault", "create")).toEqual([]);
    expect(callsTo(shell, "az", "role", "assignment")).toHaveLength(2);
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("one agent per subscription: the VM's run removes the Container App an earlier run made, once the VM started", () => {
    const moved: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE_VM));

    expect(
      callsTo(moved, "az", "containerapp", "delete").map(
        (call: Array<string>): string | undefined => {
          return flag(call, "--name");
        },
      ),
    ).toEqual([AZURE_CLOUD_AI_AGENT_APP_NAME]);

    // Not when the VM did not start.
    expect(
      callsTo(
        run(getAzureCloudAiAgentSetupCommand(AZURE_VM), { vmExit: 1 }),
        "az",
        "containerapp",
        "delete",
      ),
    ).toEqual([]);
  });

  test("and the Container App's run removes the VM an earlier run made, and its address, once the app started", () => {
    const moved: ShellRun = run(getAzureCloudAiAgentSetupCommand(AZURE), {
      azureVm: true,
    });

    expect(
      callsTo(moved, "az", "vm", "delete").map(
        (call: Array<string>): string | undefined => {
          return flag(call, "--name");
        },
      ),
    ).toEqual([AZURE_CLOUD_AI_AGENT_VM_NAME]);
    expect(callsTo(moved, "az", "vm", "delete")[0]).toContain("--yes");
    expect(callsTo(moved, "az", "network", "public-ip", "delete")).toHaveLength(
      1,
    );
    expect(moved.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);

    // Not when the app could not be written.
    expect(
      callsTo(
        run(getAzureCloudAiAgentSetupCommand(AZURE), {
          azureVm: true,
          deployExit: 1,
        }),
        "az",
        "vm",
        "delete",
      ),
    ).toEqual([]);
    // Nor when there is none.
    expect(
      callsTo(
        run(getAzureCloudAiAgentSetupCommand(AZURE)),
        "az",
        "vm",
        "delete",
      ),
    ).toEqual([]);
  });

  test("the start script is written in two parts around the write identity's object id, as Azure answered for it", () => {
    const command: string = getAzureCloudAiAgentSetupCommand(AZURE_VM);
    const shell: ShellRun = run(command, { noApp: true });

    expect(command).toContain(
      `printf '%s=%s\\n' ${RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV} "$WRITE_PRINCIPAL" >> ${AZURE_CLOUD_AI_AGENT_START_FILE}`,
    );
    // The file the VM is given, as a here-document writes it: with its last line ended.
    expect(shell.vmUserData).toBe(
      `${getAzureCloudAiAgentStartScript(AZURE_VM, WRITE_PRINCIPAL)}\n`,
    );
    expect(azureStartEnvironmentOf(shell.vmUserData as string)).toEqual({
      ...plainEnvironmentOf(AZURE_VM),
      [RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV]: WRITE_PRINCIPAL,
    });
    // It says where it runs, which Change reads back.
    expect(environmentOf(AZURE_VM)[RESOURCE_AI_AZURE_HOST_ENV]).toBe(
      "virtual-machine",
    );
    expect(environmentOf(AZURE)[RESOURCE_AI_AZURE_HOST_ENV]).toBeUndefined();
    // No key in it: anyone who may read the VM reads its user data.
    expect(shell.vmUserData).not.toContain(KEY);
    expect(shell.vmCustomData).toBe(`${AZURE_CLOUD_AI_AGENT_CLOUD_INIT}\n`);
  });

  test("its first boot: Docker, and a service that runs the VM's user data at every boot", () => {
    const config: Json = yaml.load(AZURE_CLOUD_AI_AGENT_CLOUD_INIT) as Json;
    const files: Record<string, Json> = {};

    for (const file of config.write_files) {
      files[file.path] = file;
    }

    expect(AZURE_CLOUD_AI_AGENT_CLOUD_INIT.split("\n")[0]).toBe(
      "#cloud-config",
    );
    expect(config.packages).toEqual(["docker.io"]);

    const unit: string = files[
      `/etc/systemd/system/${CLOUD_AI_AGENT_NAME}.service`
    ].content as string;

    expect(unit).toContain(
      `ExecStart=/bin/bash /usr/local/lib/${CLOUD_AI_AGENT_NAME}/boot.sh`,
    );
    expect(unit).toContain("After=network-online.target docker.service");
    expect(unit).toContain("WantedBy=multi-user.target");
    expect(config.runcmd).toEqual([
      ["systemctl", "daemon-reload"],
      ["systemctl", "enable", "--now", `${CLOUD_AI_AGENT_NAME}.service`],
    ]);

    const boot: Json = files[`/usr/local/lib/${CLOUD_AI_AGENT_NAME}/boot.sh`];

    expect(boot.permissions).toBe("0700");
    expect(boot.content).toContain(
      'curl -sf -H Metadata:true "http://169.254.169.254/metadata/instance/compute/userData?api-version=2021-01-01&format=text"',
    );
    expect(boot.content).toContain(
      `bash ${AZURE_CLOUD_AI_AGENT_RUN_DIRECTORY}/start.sh`,
    );
    // Nothing of one setup, and nothing secret.
    expect(AZURE_CLOUD_AI_AGENT_CLOUD_INIT).not.toContain(KEY);
    expect(AZURE_CLOUD_AI_AGENT_CLOUD_INIT).not.toContain(AZURE_SUBSCRIPTION);
  });

  test("its Key Vault's name: the subscription's own, 24 characters a vault's name may hold", () => {
    const name: string = getAzureCloudAiAgentKeyVaultName(AZURE_SUBSCRIPTION);

    expect(name).toBe("ouai-0b1f64711bf04ddaaec");
    expect(name).toMatch(/^[a-z][a-z0-9-]{1,22}[a-z0-9]$/);
    expect(name).not.toContain("--");
    expect(name).toHaveLength(24);
    expect(
      getAzureCloudAiAgentKeyVaultName(AZURE_SUBSCRIPTION.toUpperCase()),
    ).toBe(name);
    expect(
      getAzureCloudAiAgentKeyVaultName("1b1f6471-1bf0-4dda-aec3-111122223333"),
    ).not.toBe(name);
    // In the agent's resource group, which the agent never changes.
    expect(
      getCloudAiAgentOwnTargets({
        provider: "azure",
        accountId: AZURE_SUBSCRIPTION,
      }),
    ).toEqual([
      `/subscriptions/${AZURE_SUBSCRIPTION}/resourcegroups/${AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP}/*`,
    ]);
  });

  test("where the Azure agent runs is checked: anything but the two hosts is refused; another cloud's command ignores it", () => {
    expect(
      describeCloudAiAgentSetupProblem({
        ...AZURE,
        azureHost: "kubernetes" as unknown as "virtual-machine",
      }),
    ).toBe("Pick where the Azure agent runs: Container Apps, or a small VM.");
    expect(describeCloudAiAgentSetupProblem(AZURE_VM)).toBeNull();
    expect(
      describeCloudAiAgentSetupProblem({
        ...GCP,
        azureHost: "virtual-machine",
      }),
    ).toBeNull();
    // The default is Container Apps, as before.
    expect(AZURE_CLOUD_AI_AGENT_DEFAULT_HOST).toBe("container-apps");
    expect(getAzureCloudAiAgentSetupCommand(AZURE)).toContain(
      "az containerapp create",
    );
    expect(getAzureCloudAiAgentSetupCommand(AZURE)).not.toContain(
      "az vm create",
    );
  });
});

/*
 * The VM's start script, run as root at every boot, against a fake docker:
 * the image pulled until the network answers, the key read from the vault
 * in the image itself - again for a few minutes while the VM's new identity
 * waits for its access - the agent started on the VM's own network,
 * read-only, and the file that held the key gone once Docker read it.
 */
describe("Azure on its own VM: the start script", () => {
  const FAKE_DOCKER: string = String.raw`
record() {
  for arg in "$@"; do printf '%s\037' "$arg"; done >> "$CALLS"
  printf '\036' >> "$CALLS"
}
docker() {
  record docker "$@"
  case "$1" in
    pull) return 0 ;;
    run)
      case " $* " in
        *" --entrypoint node "*)
          READS=$(( $(cat "$CAPTURED/reads" 2> /dev/null || echo 0) + 1 ))
          echo "$READS" > "$CAPTURED/reads"
          [ "$READS" -gt "$FAKE_KEY_FAILURES" ] || return 1
          printf '%s' "$FAKE_KEY"; return 0 ;;
        *" -d "*) cp "$RUN_DIRECTORY/agent.env" "$CAPTURED/agent.env"; return 0 ;;
      esac ;;
  esac
  return 0
}
sleep() {
  record sleep "$@"
}
`;

  interface BootRun {
    calls: Array<Array<string>>;
    agentEnv: string | null;
    left: Array<string>;
    status: number;
  }

  function boot(script: string, keyFailures: number = 0): BootRun {
    const directory: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "cloud-ai-agent-azure-boot-"),
    );
    const runDirectory: string = path.join(directory, "run");
    const captured: string = path.join(directory, "captured");
    const calls: string = path.join(directory, "calls");

    SHELL_DIRECTORIES.push(directory);
    fs.mkdirSync(captured);
    fs.writeFileSync(calls, "");

    const shell: SpawnSyncReturns<string> = spawnSync(
      "bash",
      [
        "-c",
        `${FAKE_DOCKER}\n${script.split(AZURE_CLOUD_AI_AGENT_RUN_DIRECTORY).join(runDirectory)}`,
      ],
      {
        cwd: directory,
        encoding: "utf8",
        env: {
          PATH: process.env["PATH"] || "/usr/bin:/bin",
          CALLS: calls,
          CAPTURED: captured,
          RUN_DIRECTORY: runDirectory,
          FAKE_KEY_FAILURES: String(keyFailures),
          FAKE_KEY: KEY,
        },
      },
    );

    expect(shell.error).toBeUndefined();

    const envFile: string = path.join(captured, "agent.env");

    return {
      calls: fs
        .readFileSync(calls, "utf8")
        .split("\u001e")
        .filter((call: string): boolean => {
          return call.length > 0;
        })
        .map((call: string): Array<string> => {
          return call.split("\u001f").slice(0, -1);
        }),
      agentEnv: fs.existsSync(envFile)
        ? fs.readFileSync(envFile, "utf8")
        : null,
      left: fs.existsSync(runDirectory)
        ? fs.readdirSync(runDirectory).sort()
        : [],
      status: shell.status ?? -1,
    };
  }

  function dockerCalls(booted: BootRun, verb: string): Array<Array<string>> {
    return booted.calls.filter((call: Array<string>): boolean => {
      return call[0] === "docker" && call[1] === verb;
    });
  }

  const script: string = getAzureCloudAiAgentStartScript(
    AZURE_VM,
    WRITE_PRINCIPAL,
  );
  const vault: string = `https://${getAzureCloudAiAgentKeyVaultName(AZURE_SUBSCRIPTION)}.vault.azure.net`;

  test("pulls the image, reads the key in it from the vault, and starts the agent with it - read-only, on the VM's network", () => {
    const booted: BootRun = boot(script);
    const runs: Array<Array<string>> = dockerCalls(booted, "run");
    const reader: Array<string> = runs[0]!;
    const agent: Array<string> = runs[1]!;

    expect(booted.status).toBe(0);
    expect(dockerCalls(booted, "pull")).toEqual([
      ["docker", "pull", getCloudAiAgentImage()],
    ]);
    expect(flag(reader, "--network")).toBe("host");
    expect(flag(reader, "--entrypoint")).toBe("node");
    expect(reader.slice(-3)).toEqual([
      getCloudAiAgentImage(),
      "/key.js",
      vault,
    ]);
    expect(agent).toContain("-d");
    expect(flag(agent, "--name")).toBe(AZURE_CLOUD_AI_AGENT_VM_NAME);
    expect(flag(agent, "--restart")).toBe("unless-stopped");
    expect(flag(agent, "--network")).toBe("host");
    expect(agent).toContain("--read-only");
    expect(flag(agent, "--tmpfs")).toBe("/tmp");
    expect(agent[agent.length - 1]).toBe(getCloudAiAgentImage());
  });

  test("the agent gets every variable, the write identity's object id and the key - and the file is gone once Docker read it", () => {
    const booted: BootRun = boot(script);
    const environment: Record<string, string> = {};

    for (const line of (booted.agentEnv as string).split("\n")) {
      if (line) {
        const equals: number = line.indexOf("=");
        environment[line.substring(0, equals)] = line.substring(equals + 1);
      }
    }

    expect(environment).toEqual({
      ...environmentOf(AZURE_VM),
      [RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV]: WRITE_PRINCIPAL,
    });
    for (const call of booted.calls) {
      expect(call.join(" ")).not.toContain(KEY);
    }
    expect(booted.left).toEqual(["key.js"]);
  });

  test("a vault the VM may not read yet: the key is read again, 15 seconds apart, until it may", () => {
    const booted: BootRun = boot(script, 3);

    expect(
      dockerCalls(booted, "run").filter((call: Array<string>): boolean => {
        return call.includes("node");
      }),
    ).toHaveLength(4);
    expect(
      booted.calls.filter((call: Array<string>): boolean => {
        return call[0] === "sleep";
      }),
    ).toEqual([
      ["sleep", "15"],
      ["sleep", "15"],
      ["sleep", "15"],
    ]);
    expect(booted.status).toBe(0);
    expect(booted.agentEnv).toContain(`${CLOUD_AI_AGENT_KEY_ENV}=${KEY}`);
  });

  test("one it never may: no agent, and no file with the variables left", () => {
    const booted: BootRun = boot(script, 1000);

    expect(booted.status).toBe(1);
    expect(
      dockerCalls(booted, "run").filter((call: Array<string>): boolean => {
        return call.includes("node");
      }),
    ).toHaveLength(40);
    expect(booted.agentEnv).toBeNull();
    expect(booted.left).toEqual(["key.js"]);
  });
});

/*
 * The vault's key reader, run as the start script runs it (node, in the
 * agent's image) against a fake IMDS and Key Vault: the VM's own
 * identity's token for Key Vault, then the secret, trimmed, printed - and
 * nothing printed, but a reason, when either answer fails.
 */
describe("Azure on its own VM: the key reader", () => {
  const VAULT: string = "https://ouai-0b1f64711bf04ddaaec.vault.azure.net";

  interface Read {
    printed: string;
    errors: Array<string>;
    exitCode: number | null;
    requests: Array<{ url: string; headers: Record<string, string> }>;
  }

  async function readKey(answers: {
    secret?: { status: number; body: unknown };
  }): Promise<Read> {
    const read: Read = {
      printed: "",
      errors: [],
      exitCode: null,
      requests: [],
    };
    const fakeFetch: (
      url: string,
      init: { headers: Record<string, string> },
    ) => Promise<unknown> = async (
      url: string,
      init: { headers: Record<string, string> },
    ): Promise<unknown> => {
      read.requests.push({ url, headers: init.headers });
      const answer: { status: number; body: unknown } = url.startsWith(
        "http://169.254.169.254/",
      )
        ? { status: 200, body: { access_token: "vault-token" } }
        : answers.secret || { status: 200, body: { value: `${KEY}\n` } };

      return {
        ok: answer.status >= 200 && answer.status < 300,
        status: answer.status,
        json: async (): Promise<unknown> => {
          return answer.body;
        },
      };
    };
    const fakeProcess: unknown = {
      argv: ["node", "/key.js", VAULT],
      stdout: {
        write: (value: string): void => {
          read.printed += value;
        },
      },
      exit: (code: number): void => {
        read.exitCode = code;
      },
    };
    const fakeConsole: unknown = {
      error: (value: string): void => {
        read.errors.push(value);
      },
    };

    // eslint-disable-next-line no-new-func
    new Function(
      "fetch",
      "process",
      "console",
      AZURE_CLOUD_AI_AGENT_KEY_READER,
    )(fakeFetch, fakeProcess, fakeConsole);

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 20);
    });

    return read;
  }

  test("asks IMDS for the VM's own Key Vault token, then the vault for the key's secret, and prints the key alone", async () => {
    const read: Read = await readKey({});

    expect(read.printed).toBe(KEY);
    expect(read.errors).toEqual([]);
    expect(read.exitCode).toBeNull();
    expect(read.requests).toEqual([
      {
        url: "http://169.254.169.254/metadata/identity/oauth2/token?api-version=2018-02-01&resource=https%3A%2F%2Fvault.azure.net",
        headers: { Metadata: "true" },
      },
      {
        url: `${VAULT}/secrets/${AZURE_CLOUD_AI_AGENT_SECRET_NAME}?api-version=7.4`,
        headers: { Authorization: "Bearer vault-token" },
      },
    ]);
    // The VM's own identity: no client_id or msi_res_id, never the write identity.
    expect(read.requests[0]!.url).not.toMatch(/client_id|msi_res_id|mi_res_id/);
  });

  test("a vault it may not read prints no key, says why, and fails", async () => {
    const read: Read = await readKey({
      secret: { status: 403, body: { error: { code: "Forbidden" } } },
    });

    expect(read.printed).toBe("");
    expect(read.exitCode).toBe(1);
    expect(read.errors.join(" ")).toContain("Key Vault answered HTTP 403");
  });

  test("an empty secret is no key", async () => {
    const read: Read = await readKey({
      secret: { status: 200, body: { value: "  \n" } },
    });

    expect(read.printed).toBe("");
    expect(read.exitCode).toBe(1);
    expect(read.errors.join(" ")).toContain("holds no key");
  });

  test("holds nothing the shell it is pasted into would read: no $, no backtick, no !", () => {
    for (const character of ["$", "`", "!"]) {
      expect(AZURE_CLOUD_AI_AGENT_KEY_READER).not.toContain(character);
      expect(AZURE_CLOUD_AI_AGENT_CLOUD_INIT).not.toContain(
        character === "$" ? "$(" : character,
      );
    }
  });
});

// ---- Google Cloud ---------------------------------------------------------------

describe("Google Cloud: the APIs", () => {
  test("on Cloud Run: Cloud Run, IAM, IAM Credentials, Resource Manager and Secret Manager always, and the changes' own", () => {
    expect(getGcpCloudAiAgentServices(undefined, "cloud-run")).toEqual([
      "run.googleapis.com",
      "iam.googleapis.com",
      "iamcredentials.googleapis.com",
      "cloudresourcemanager.googleapis.com",
      "secretmanager.googleapis.com",
      "appengine.googleapis.com",
      "sqladmin.googleapis.com",
      "compute.googleapis.com",
    ]);
    // Cloud Run's roll back, and App Engine's, whose Admin API it turns on.
    expect(
      getGcpCloudAiAgentServices(["roll-back-service"], "cloud-run"),
    ).toEqual([
      "run.googleapis.com",
      "iam.googleapis.com",
      "iamcredentials.googleapis.com",
      "cloudresourcemanager.googleapis.com",
      "secretmanager.googleapis.com",
      "appengine.googleapis.com",
    ]);
    expect(getGcpCloudAiAgentServices(["start-instance"], "cloud-run")).toEqual(
      [
        "run.googleapis.com",
        "iam.googleapis.com",
        "iamcredentials.googleapis.com",
        "cloudresourcemanager.googleapis.com",
        "secretmanager.googleapis.com",
        "compute.googleapis.com",
      ],
    );
    expect(
      getGcpCloudAiAgentServices(["fail-over-database"], "cloud-run"),
    ).toEqual([
      "run.googleapis.com",
      "iam.googleapis.com",
      "iamcredentials.googleapis.com",
      "cloudresourcemanager.googleapis.com",
      "secretmanager.googleapis.com",
      "sqladmin.googleapis.com",
    ]);
  });

  test("on its VM: Compute Engine and Cloud Logging instead of Cloud Run, then the same, each once", () => {
    expect(getGcpCloudAiAgentServices()).toEqual([
      "compute.googleapis.com",
      "logging.googleapis.com",
      "iam.googleapis.com",
      "iamcredentials.googleapis.com",
      "cloudresourcemanager.googleapis.com",
      "secretmanager.googleapis.com",
      "appengine.googleapis.com",
      "sqladmin.googleapis.com",
      "run.googleapis.com",
    ]);
    // A change of Cloud Run's turns its API on, even when the agent runs on a VM.
    expect(getGcpCloudAiAgentServices(["roll-back-service"])).toEqual([
      "compute.googleapis.com",
      "logging.googleapis.com",
      "iam.googleapis.com",
      "iamcredentials.googleapis.com",
      "cloudresourcemanager.googleapis.com",
      "secretmanager.googleapis.com",
      "appengine.googleapis.com",
      "run.googleapis.com",
    ]);
    // Compute Engine is the VM's already.
    expect(getGcpCloudAiAgentServices(["start-instance"])).toEqual([
      "compute.googleapis.com",
      "logging.googleapis.com",
      "iam.googleapis.com",
      "iamcredentials.googleapis.com",
      "cloudresourcemanager.googleapis.com",
      "secretmanager.googleapis.com",
    ]);
  });

  test.each(GCP_CLOUD_AI_AGENT_HOSTS)(
    "on %s, every permission of every change is a service whose API is turned on",
    (host: string) => {
      const services: Array<string> = getGcpCloudAiAgentServices(
        undefined,
        host as "compute-engine" | "cloud-run",
      );

      for (const permission of getCloudAiAgentRolePermissions(
        CloudProvider.GCP,
      )) {
        const service: string = permission.substring(
          0,
          permission.indexOf("."),
        );

        expect(services).toContain(
          service === "cloudsql"
            ? "sqladmin.googleapis.com"
            : `${service}.googleapis.com`,
        );
      }
    },
  );
});

/*
 * Google Cloud's changes run as a second service account, as AWS's run as
 * a write role: the agent's own account - whose token the metadata server
 * hands out to anything that runs where the agent does - holds only the
 * reads of the changes turned on, and may ask for a token of the write
 * account, which holds the changes, and of no other account. The agent asks
 * for one for each change, for 15 minutes (the agent's own suites drive
 * that); the command makes the accounts, the roles and the grants.
 */
describe("Google Cloud: the agent's own account reads, its changes run as the write account", () => {
  const OWN: string = `${GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID}@${GCP_PROJECT}.iam.gserviceaccount.com`;
  const WRITE: string = `${GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID}@${GCP_PROJECT}.iam.gserviceaccount.com`;

  test("two service accounts, named for what they do", () => {
    expect(GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID).toBe("oneuptime-ai-agent");
    expect(GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID).toBe(
      "oneuptime-ai-agent-write",
    );
    // A service account's id is 6 to 30 lowercase letters, digits and dashes.
    expect(
      GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID.length,
    ).toBeLessThanOrEqual(30);
    expect(getGcpCloudAiAgentWriteServiceAccount(GCP_PROJECT)).toBe(WRITE);
  });

  test.each(GCP_CLOUD_AI_AGENT_HOSTS)(
    "on %s: the changes' role is the write account's, their reads the agent's own, and the agent's own may ask for the write account's token alone",
    (host: string) => {
      const shell: ShellRun = run(
        getGcpCloudAiAgentSetupCommand({
          ...GCP,
          gcpHost: host as "compute-engine" | "cloud-run",
        }),
      );
      const roles: Array<Array<string>> = callsTo(
        shell,
        "gcloud",
        "iam",
        "roles",
        "create",
      );
      const accounts: Array<Array<string>> = callsTo(
        shell,
        "gcloud",
        "iam",
        "service-accounts",
        "create",
      );
      const projectBindings: Array<Array<string>> = callsTo(
        shell,
        "gcloud",
        "projects",
        "add-iam-policy-binding",
      ).slice(0, 2);
      const tokenGrant: Array<Array<string>> = callsTo(
        shell,
        "gcloud",
        "iam",
        "service-accounts",
        "add-iam-policy-binding",
      );

      expect(
        roles.map((call: Array<string>): Array<string> => {
          return [call[4] as string, flag(call, "--permissions") as string];
        }),
      ).toEqual([
        [
          GCP_CLOUD_AI_AGENT_ROLE_ID,
          getCloudAiAgentRolePermissions(CloudProvider.GCP).join(","),
        ],
        [
          GCP_CLOUD_AI_AGENT_READER_ROLE_ID,
          getGcpCloudAiAgentReaderPermissions().join(","),
        ],
      ]);
      expect(
        accounts.map((call: Array<string>): string => {
          return call[4] as string;
        }),
      ).toEqual([
        GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID,
        GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID,
      ]);
      expect(
        projectBindings.map((call: Array<string>): Array<string> => {
          return [
            flag(call, "--member") as string,
            flag(call, "--role") as string,
          ];
        }),
      ).toEqual([
        [
          `serviceAccount:${WRITE}`,
          `projects/${GCP_PROJECT}/roles/${GCP_CLOUD_AI_AGENT_ROLE_ID}`,
        ],
        [
          `serviceAccount:${OWN}`,
          `projects/${GCP_PROJECT}/roles/${GCP_CLOUD_AI_AGENT_READER_ROLE_ID}`,
        ],
      ]);
      // On the write account, never on the project: the agent acts as no other account.
      expect(tokenGrant).toHaveLength(1);
      expect(tokenGrant[0]![4]).toBe(WRITE);
      expect(flag(tokenGrant[0]!, "--member")).toBe(`serviceAccount:${OWN}`);
      expect(flag(tokenGrant[0]!, "--role")).toBe(GCP_TOKEN_CREATOR_ROLE);
      expect(GCP_TOKEN_CREATOR_ROLE).toBe(
        "roles/iam.serviceAccountTokenCreator",
      );
      expect(tokenGrant[0]).toContain("--condition=None");
      expect(
        callsTo(shell, "gcloud", "projects", "add-iam-policy-binding").some(
          (call: Array<string>): boolean => {
            return flag(call, "--role") === GCP_TOKEN_CREATOR_ROLE;
          },
        ),
      ).toBe(false);
      // IAM Credentials hands out the write account's tokens.
      expect(shell.calls[0]).toContain("iamcredentials.googleapis.com");
      expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
    },
  );

  test("the agent's own account holds the reads of the changes and nothing else: every read verb, no change", () => {
    for (const operations of [
      undefined,
      ["start-instance"],
      ["roll-back-service"],
      ["fail-over-database", "scale-out"],
    ]) {
      const all: Array<string> = getCloudAiAgentRolePermissions(
        CloudProvider.GCP,
        operations,
      );
      const reads: Array<string> =
        getGcpCloudAiAgentReaderPermissions(operations);

      expect(reads.length).toBeGreaterThan(0);
      for (const permission of all) {
        const verb: string = permission.substring(
          permission.lastIndexOf(".") + 1,
        );

        expect({
          permission,
          isRead: reads.includes(permission),
        }).toEqual({ permission, isRead: verb === "get" || verb === "list" });
      }
      expect(
        reads.every((permission: string): boolean => {
          return all.includes(permission);
        }),
      ).toBe(true);
    }

    // A restart is the write account's alone.
    expect(
      getGcpCloudAiAgentReaderPermissions(["reboot-instance"]),
    ).not.toContain("compute.instances.reset");
    expect(getGcpCloudAiAgentReaderPermissions(["reboot-instance"])).toContain(
      "compute.instances.get",
    );
  });

  test("an agent set up before held the changes' role itself: running the command again takes it away", () => {
    const shell: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP), {
      exists: true,
    });
    const removed: Array<Array<string>> = callsTo(
      shell,
      "gcloud",
      "projects",
      "remove-iam-policy-binding",
    );

    expect(removed).toHaveLength(1);
    expect(flag(removed[0]!, "--member")).toBe(`serviceAccount:${OWN}`);
    expect(flag(removed[0]!, "--role")).toBe(
      `projects/${GCP_PROJECT}/roles/${GCP_CLOUD_AI_AGENT_ROLE_ID}`,
    );
    expect(removed[0]).toContain("--condition=None");
    // Only after the write account holds the changes, so no change has nobody to run as.
    const order: Array<string> = shell.calls.map(
      (call: Array<string>): string => {
        return call.slice(1, 3).join(" ");
      },
    );
    expect(order.indexOf("projects remove-iam-policy-binding")).toBeGreaterThan(
      order.indexOf("iam service-accounts"),
    );
    // A run on an account that never held it is no failure.
    expect(
      shellLines(getGcpCloudAiAgentSetupCommand(GCP)).find((line: string) => {
        return line.startsWith("gcloud projects remove-iam-policy-binding");
      }),
    ).toMatch(/ \|\| true$/);
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("the agent is told which account its changes run as, as a variable on both hosts", () => {
    expect(RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV).toBe(
      "ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT",
    );
    expect(environmentOf(GCP)[RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV]).toBe(
      WRITE,
    );
    expect(
      environmentOf(GCP_RUN)[RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV],
    ).toBe(WRITE);
    expect(
      startupEnvironmentOf(getGcpCloudAiAgentStartupScript(GCP))[
        RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV
      ],
    ).toBe(WRITE);
    // Only Google Cloud's agent has one.
    expect(
      environmentOf(AWS)[RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV],
    ).toBeUndefined();
    expect(
      environmentOf(AZURE)[RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV],
    ).toBeUndefined();
  });

  test("the write account is one of the agent's own, which it never changes", () => {
    expect(
      getCloudAiAgentOwnTargets({ provider: "gcp", accountId: GCP_PROJECT }),
    ).toContain(
      `//iam.googleapis.com/projects/${GCP_PROJECT}/serviceAccounts/${GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID}@*`,
    );
  });
});

/*
 * Each run of the command adds the key as a new version of its secret. A
 * version left as it was keeps the key it holds readable by the agent's own
 * account - a key that no longer connects anything once the new one has, or,
 * from before agents had keys of their own, the project's telemetry
 * ingestion key. So every older version is destroyed once the new one is in.
 */
describe("Google Cloud: the key's secret keeps no older version", () => {
  const destroyed: (shell: ShellRun) => Array<string> = (
    shell: ShellRun,
  ): Array<string> => {
    return callsTo(shell, "gcloud", "secrets", "versions", "destroy").map(
      (call: Array<string>): string => {
        return call[4] as string;
      },
    );
  };

  test.each(GCP_CLOUD_AI_AGENT_HOSTS)(
    "on %s, running it again destroys every version but the one it just added",
    (host: string) => {
      const shell: ShellRun = run(
        getGcpCloudAiAgentSetupCommand({
          ...GCP,
          gcpHost: host as "compute-engine" | "cloud-run",
        }),
        {
          exists: true,
          secretVersions: ["7", "6", "3", "1"],
          newVersion: "7",
        },
      );

      expect(destroyed(shell)).toEqual(["6", "3", "1"]);

      for (const call of callsTo(
        shell,
        "gcloud",
        "secrets",
        "versions",
        "destroy",
      )) {
        expect(flag(call, "--secret")).toBe(GCP_CLOUD_AI_AGENT_SECRET_NAME);
        expect(flag(call, "--project")).toBe(GCP_PROJECT);
        // Cloud Shell would ask to confirm each one, and read the next pasted line as the answer.
        expect(call).toContain("--quiet");
      }

      expect(shell.secret).toBe(KEY);
      expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
    },
  );

  test("only the versions that are there: a destroyed version is not listed again", () => {
    const shell: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP), {
      exists: true,
      secretVersions: ["4", "2"],
      newVersion: "4",
    });
    const list: Array<string> = callsTo(
      shell,
      "gcloud",
      "secrets",
      "versions",
      "list",
    )[0]!;

    expect(list[4]).toBe(GCP_CLOUD_AI_AGENT_SECRET_NAME);
    expect(flag(list, "--filter")).toBe("state:ENABLED OR state:DISABLED");
    expect(flag(list, "--format")).toBe("value(name.basename())");
    expect(list).toContain("--quiet");
    expect(destroyed(shell)).toEqual(["2"]);
  });

  test("the new version is never destroyed, whatever order the versions are listed in", () => {
    expect(
      destroyed(
        run(getGcpCloudAiAgentSetupCommand(GCP), {
          exists: true,
          secretVersions: ["1", "2", "3"],
          newVersion: "2",
        }),
      ),
    ).toEqual(["1", "3"]);
  });

  test("a version that could not be added destroys nothing: the key that works stays", () => {
    const shell: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP), {
      exists: true,
      secretVersions: ["3", "2"],
      versionAddExit: 1,
    });

    expect(callsTo(shell, "gcloud", "secrets", "versions", "list")).toEqual([]);
    expect(destroyed(shell)).toEqual([]);
    // And the key's file is gone all the same.
    expect(shell.files).toEqual([]);
  });

  test("the new version's number is read from the add itself, never guessed", () => {
    const add: string | undefined = shellLines(
      getGcpCloudAiAgentSetupCommand(GCP),
    ).find((line: string): boolean => {
      return line.includes("gcloud secrets versions add");
    });

    expect(add).toMatch(/^KEY_VERSION=\$\(/);
    expect(add).toContain('--format "value(name.basename())"');
  });
});

describe("Google Cloud on Cloud Run: the command", () => {
  test("works in the project it was written for: every call names it", () => {
    const command: string = getGcpCloudAiAgentSetupCommand(GCP_RUN);

    expect(command.split("\n")[0]).toBe(`PROJECT_ID=${GCP_PROJECT}`);

    for (const call of run(command).calls) {
      expect(
        flag(call, "--project") === GCP_PROJECT ||
          (call[1] === "projects" && call[3] === GCP_PROJECT),
      ).toBe(true);
    }
  });

  test("a first run turns on the APIs, makes the role, the service account and its binding, keeps the key in a secret only it may read, then deploys the service", () => {
    const shell: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP_RUN));
    const role: Array<string> = callsTo(
      shell,
      "gcloud",
      "iam",
      "roles",
      "create",
    )[0]!;
    const binding: Array<string> = callsTo(
      shell,
      "gcloud",
      "projects",
      "add-iam-policy-binding",
    )[0]!;

    expect(
      shell.calls.map((call: Array<string>): string => {
        return call.slice(0, 4).join(" ");
      }),
    ).toEqual([
      "gcloud services enable run.googleapis.com",
      // The changes' role, then their reads alone.
      "gcloud iam roles create",
      "gcloud iam roles create",
      // The agent's own account, then the one its changes run as.
      "gcloud iam service-accounts create",
      "gcloud iam service-accounts create",
      `gcloud projects add-iam-policy-binding ${GCP_PROJECT}`,
      `gcloud projects add-iam-policy-binding ${GCP_PROJECT}`,
      "gcloud iam service-accounts add-iam-policy-binding",
      `gcloud projects remove-iam-policy-binding ${GCP_PROJECT}`,
      `gcloud secrets create ${GCP_CLOUD_AI_AGENT_SECRET_NAME}`,
      "gcloud secrets versions add",
      // The secret's versions, once the new one is in: none older on a first run.
      "gcloud secrets versions list",
      `gcloud secrets add-iam-policy-binding ${GCP_CLOUD_AI_AGENT_SECRET_NAME}`,
      `gcloud run deploy ${GCP_CLOUD_AI_AGENT_SERVICE_NAME}`,
      // One agent per account: is there a VM an earlier run made? (No API, no VM.)
      "gcloud services list --project",
    ]);
    expect(callsTo(shell, "gcloud", "secrets", "versions", "destroy")).toEqual(
      [],
    );

    // The key: a new version of the secret, which only the agent's service account may read.
    const secretBinding: Array<string> = callsTo(
      shell,
      "gcloud",
      "secrets",
      "add-iam-policy-binding",
    )[0]!;
    expect(
      callsTo(shell, "gcloud", "secrets", "versions", "add")[0]!.slice(4, 5),
    ).toEqual([GCP_CLOUD_AI_AGENT_SECRET_NAME]);
    expect(callsTo(shell, "gcloud", "secrets", "versions", "add")[0]).toContain(
      "--data-file=-",
    );
    expect(
      flag(
        callsTo(shell, "gcloud", "secrets", "create")[0]!,
        "--replication-policy",
      ),
    ).toBe("automatic");
    expect(flag(secretBinding, "--member")).toBe(
      `serviceAccount:${GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID}@${GCP_PROJECT}.iam.gserviceaccount.com`,
    );
    expect(flag(secretBinding, "--role")).toBe(GCP_SECRET_ACCESSOR_ROLE);
    expect(GCP_SECRET_ACCESSOR_ROLE).toBe("roles/secretmanager.secretAccessor");
    expect(secretBinding).toContain("--condition=None");
    expect(shell.secret).toBe(KEY);
    expect(role[4]).toBe(GCP_CLOUD_AI_AGENT_ROLE_ID);
    expect(
      callsTo(shell, "gcloud", "iam", "service-accounts", "create")[0]![4],
    ).toBe(GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID);
    expect(shell.calls[0]!.slice(3, -2)).toEqual(
      getGcpCloudAiAgentServices(undefined, "cloud-run"),
    );
    expect(flag(role, "--permissions")).toBe(
      getCloudAiAgentRolePermissions(CloudProvider.GCP).join(","),
    );
    expect(flag(role, "--stage")).toBe("GA");
    // The changes' role is the write account's (the two accounts are their own test below).
    expect(flag(binding, "--member")).toBe(
      `serviceAccount:${GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID}@${GCP_PROJECT}.iam.gserviceaccount.com`,
    );
    expect(flag(binding, "--role")).toBe(
      `projects/${GCP_PROJECT}/roles/${GCP_CLOUD_AI_AGENT_ROLE_ID}`,
    );
    expect(binding).toContain("--condition=None");
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("the service: CPU always allocated on one instance of the image, never reachable from outside, as the agent's service account", () => {
    const deploy: Array<string> = callsTo(
      run(getGcpCloudAiAgentSetupCommand({ ...GCP_RUN, imageTag: "7.1.2" })),
      "gcloud",
      "run",
      "deploy",
    )[0]!;

    expect(flag(deploy, "--image")).toBe(
      `docker.io/${RESOURCE_AI_AGENT_IMAGE_REPOSITORY}:7.1.2`,
    );
    expect(flag(deploy, "--region")).toBe("us-central1");
    expect(flag(deploy, "--service-account")).toBe(
      `${GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID}@${GCP_PROJECT}.iam.gserviceaccount.com`,
    );
    expect(deploy).toContain("--no-cpu-throttling");
    expect(flag(deploy, "--min-instances")).toBe("1");
    expect(flag(deploy, "--max-instances")).toBe("1");
    // CPU stays allocated only for a whole vCPU or more.
    expect(flag(deploy, "--cpu")).toBe("1");
    expect(flag(deploy, "--memory")).toBe("512Mi");
    expect(deploy).toContain("--no-allow-unauthenticated");
    expect(flag(deploy, "--ingress")).toBe("internal");
    expect(flag(deploy, "--port")).toBe(
      String(RESOURCE_AI_AGENT_DEFAULT_HEALTH_PORT),
    );
    expect(flag(deploy, "--env-vars-file")).toBe(GCP_CLOUD_AI_AGENT_ENV_FILE);
    expect(deploy).not.toContain("--set-env-vars");
    // The key reaches the service from its secret, never as a variable of the service's.
    expect(flag(deploy, "--set-secrets")).toBe(
      `${CLOUD_AI_AGENT_KEY_ENV}=${GCP_CLOUD_AI_AGENT_SECRET_NAME}:latest`,
    );
    expect(deploy).toContain("--quiet");
  });

  test("the variables reach Cloud Run exactly through a file the shell does not expand, removed after the deploy", () => {
    const options: CloudAiAgentSetupOptions = {
      ...GCP_RUN,
      fixesMode: "Automatic",
      enabledOperations: ["scale-out", "start-instance"],
      requiredTag: CLOUD_AI_DEFAULT_REQUIRED_TAG,
      protectedTargets: [
        `//run.googleapis.com/projects/${GCP_PROJECT}/locations/*/services/payments`,
      ],
    };
    const command: string = getGcpCloudAiAgentSetupCommand(options);

    for (const deployExit of [0, 1]) {
      const shell: ShellRun = run(command, { deployExit });

      // Every variable but the key, which is the secret's.
      expect(yaml.load(shell.envFile as string)).toEqual(
        plainEnvironmentOf(options),
      );
      expect(shell.secret).toBe(KEY);
      // Both files are gone, whatever the deploy did.
      expect(shell.files).toEqual([]);
      expect(shell.output.includes(CLOUD_AI_AGENT_STARTED_MESSAGE)).toBe(
        deployExit === 0,
      );
    }

    // The key is in its own file, never on a command line, never a variable.
    expect(
      shellLines(command).filter((line: string): boolean => {
        return line.includes(KEY);
      }),
    ).toEqual([]);
    expect(
      heredocBody(
        command,
        `cat > ${GCP_CLOUD_AI_AGENT_KEY_FILE} <<'${GCP_CLOUD_AI_AGENT_KEY_FILE_END}'`,
      ),
    ).toEqual([KEY]);
    expect(
      heredocBody(command, `cat > ${GCP_CLOUD_AI_AGENT_ENV_FILE} <<'ENV'`).join(
        "\n",
      ),
    ).not.toContain(KEY);
    // The file the key was written to is removed the line after it was read.
    const lines: Array<string> = shellLines(command);
    const read: number = lines.findIndex((line: string): boolean => {
      return line.includes("gcloud secrets versions add");
    });
    expect(lines[read + 1]).toBe(`rm ${GCP_CLOUD_AI_AGENT_KEY_FILE}`);
  });

  test("the key file's last line can never be a key, so no key ends it early", () => {
    // A space: no key may hold one.
    expect(GCP_CLOUD_AI_AGENT_KEY_FILE_END).toContain(" ");
    expect(() => {
      return getGcpCloudAiAgentSetupCommand({
        ...GCP_RUN,
        agentKey: GCP_CLOUD_AI_AGENT_KEY_FILE_END,
      });
    }).toThrow(BadDataException);
  });

  /*
   * Cloud Run checks, as it deploys, that the service account may read the
   * key's secret, and the access the command granted a moment before can
   * take a minute or two to reach it: a refused deploy is tried again, 30
   * seconds later, three tries in all, and the shell says why it waits.
   */
  test("a deploy Cloud Run refuses while the key's new access is on its way is tried again, 30 seconds later, saying why", () => {
    const shell: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP_RUN), {
      deployRefusals: 2,
    });

    expect(callsTo(shell, "gcloud", "run", "deploy")).toHaveLength(3);
    expect(callsTo(shell, "sleep")).toEqual([
      ["sleep", String(GCP_CLOUD_AI_AGENT_DEPLOY_RETRY_SECONDS)],
      ["sleep", String(GCP_CLOUD_AI_AGENT_DEPLOY_RETRY_SECONDS)],
    ]);
    expect(shell.output).toEqual([
      GCP_CLOUD_AI_AGENT_DEPLOY_RETRY_MESSAGE,
      GCP_CLOUD_AI_AGENT_DEPLOY_RETRY_MESSAGE,
      CLOUD_AI_AGENT_STARTED_MESSAGE,
    ]);
    // The key went into its secret once; the variables' file is gone.
    expect(callsTo(shell, "gcloud", "secrets", "versions", "add")).toHaveLength(
      1,
    );
    expect(shell.files).toEqual([]);
  });

  test("a deploy that never works stops after three tries, waits after none but the first two, and never says the agent is starting", () => {
    const shell: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP_RUN), {
      deployExit: 1,
    });

    expect(GCP_CLOUD_AI_AGENT_DEPLOY_ATTEMPTS).toBe(3);
    expect(callsTo(shell, "gcloud", "run", "deploy")).toHaveLength(3);
    expect(callsTo(shell, "sleep")).toHaveLength(2);
    expect(shell.output).toEqual([
      GCP_CLOUD_AI_AGENT_DEPLOY_RETRY_MESSAGE,
      GCP_CLOUD_AI_AGENT_DEPLOY_RETRY_MESSAGE,
    ]);
    expect(shell.files).toEqual([]);
  });

  test("a deploy that works the first time waits for nothing", () => {
    const shell: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP_RUN));

    expect(callsTo(shell, "gcloud", "run", "deploy")).toHaveLength(1);
    expect(callsTo(shell, "sleep")).toEqual([]);
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("the line between tries names its wait, and is safe inside the double quotes it is echoed in", () => {
    expect(GCP_CLOUD_AI_AGENT_DEPLOY_RETRY_MESSAGE).toBe(
      "Cloud Run did not start the agent. Access to the key granted a moment ago can take a minute or two to reach it, so the deploy runs again in 30 seconds.",
    );

    for (const character of ['"', "$", "`", "\\"]) {
      expect(GCP_CLOUD_AI_AGENT_DEPLOY_RETRY_MESSAGE).not.toContain(character);
    }
  });

  test("running it again adds a new version of the key to the secret it made the first time", () => {
    const again: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP_RUN), {
      exists: true,
    });

    expect(callsTo(again, "gcloud", "secrets", "versions", "add")).toHaveLength(
      1,
    );
    expect(again.secret).toBe(KEY);
    expect(again.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("running it again updates the role to exactly these permissions and moves the service to a new revision", () => {
    const first: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP_RUN));
    const again: ShellRun = run(
      getGcpCloudAiAgentSetupCommand({
        ...GCP_RUN,
        enabledOperations: ["start-instance"],
      }),
      { exists: true },
    );
    const update: Array<string> = callsTo(
      again,
      "gcloud",
      "iam",
      "roles",
      "update",
    )[0]!;

    expect(callsTo(first, "gcloud", "iam", "roles", "update")).toEqual([]);
    expect(update.slice(4)).toEqual(
      callsTo(again, "gcloud", "iam", "roles", "create")[0]!.slice(4),
    );
    expect(flag(update, "--permissions")).toBe(
      "compute.instances.get,compute.instances.start,compute.regionOperations.get,compute.zoneOperations.get",
    );
    expect(callsTo(again, "gcloud", "run", "deploy")).toHaveLength(1);
    expect(again.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("runs in us-central1 unless a region is given", () => {
    expect(CLOUD_AI_AGENT_DEFAULT_REGIONS[CloudProvider.GCP]).toBe(
      "us-central1",
    );
    expect(
      flag(
        callsTo(
          run(
            getGcpCloudAiAgentSetupCommand({
              ...GCP_RUN,
              region: "europe-west4",
            }),
          ),
          "gcloud",
          "run",
          "deploy",
        )[0]!,
        "--region",
      ),
    ).toBe("europe-west4");
  });

  test("has no tag condition: the agent checks the label", () => {
    const command: string = getGcpCloudAiAgentSetupCommand({
      ...GCP_RUN,
      requiredTag: CLOUD_AI_DEFAULT_REQUIRED_TAG,
    });

    expect(command).not.toContain("--condition=resource");
    expect(command).not.toContain("expression");
  });
});

/*
 * Google Cloud's default host: one e2-micro VM of Container-Optimized OS,
 * in a network of its own that lets nothing in - a quarter of what Cloud
 * Run with CPU always allocated costs, and as safe: the key stays in
 * Secret Manager and reaches the agent at boot, never the VM's disk, its
 * metadata or a command line; nothing can connect to the VM; it runs as the
 * same service account with the same role.
 */
describe("Google Cloud on its VM: the command", () => {
  const MEMBER: string = `${GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID}@${GCP_PROJECT}.iam.gserviceaccount.com`;

  test("a first run turns on the APIs, makes the role, its account and the key's secret, a network that lets nothing in, then the VM", () => {
    const shell: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP));

    expect(
      shell.calls.map((call: Array<string>): string => {
        return call.slice(0, 4).join(" ");
      }),
    ).toEqual([
      "gcloud services enable compute.googleapis.com",
      "gcloud iam roles create",
      "gcloud iam roles create",
      "gcloud iam service-accounts create",
      "gcloud iam service-accounts create",
      `gcloud projects add-iam-policy-binding ${GCP_PROJECT}`,
      `gcloud projects add-iam-policy-binding ${GCP_PROJECT}`,
      "gcloud iam service-accounts add-iam-policy-binding",
      `gcloud projects remove-iam-policy-binding ${GCP_PROJECT}`,
      `gcloud secrets create ${GCP_CLOUD_AI_AGENT_SECRET_NAME}`,
      "gcloud secrets versions add",
      "gcloud secrets versions list",
      `gcloud secrets add-iam-policy-binding ${GCP_CLOUD_AI_AGENT_SECRET_NAME}`,
      // Its own log, written by Docker on the VM.
      `gcloud projects add-iam-policy-binding ${GCP_PROJECT}`,
      `gcloud compute networks create`,
      `gcloud compute networks subnets`,
      // No VM from an earlier run: one is made, in the region's first zone.
      `gcloud compute instances list`,
      `gcloud compute zones list`,
      `gcloud compute instances create`,
      // One agent per account: is there a Cloud Run service an earlier run made? (No API, no service.)
      "gcloud services list --project",
    ]);
    expect(shell.calls[0]!.slice(3, -2)).toEqual(getGcpCloudAiAgentServices());
    expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
    // Every file it wrote is gone: the key, and the startup script.
    expect(shell.files).toEqual([]);
    expect(shell.secret).toBe(KEY);
  });

  test("the VM: the smallest machine, Container-Optimized OS, a small standard disk, shielded, as the agent's service account, in its own network", () => {
    const create: Array<string> = callsTo(
      run(getGcpCloudAiAgentSetupCommand(GCP)),
      "gcloud",
      "compute",
      "instances",
      "create",
    )[0]!;

    expect(create[4]).toBe(GCP_CLOUD_AI_AGENT_INSTANCE_NAME);
    expect(flag(create, "--zone")).toBe("us-central1-a");
    expect(flag(create, "--machine-type")).toBe("e2-micro");
    expect(GCP_CLOUD_AI_AGENT_MACHINE_TYPE).toBe("e2-micro");
    expect(flag(create, "--network")).toBe(GCP_CLOUD_AI_AGENT_NETWORK_NAME);
    expect(flag(create, "--subnet")).toBe(GCP_CLOUD_AI_AGENT_NETWORK_NAME);
    expect(flag(create, "--image-family")).toBe("cos-stable");
    expect(flag(create, "--image-project")).toBe("cos-cloud");
    expect([
      GCP_CLOUD_AI_AGENT_IMAGE_FAMILY,
      GCP_CLOUD_AI_AGENT_IMAGE_PROJECT,
    ]).toEqual(["cos-stable", "cos-cloud"]);
    expect(flag(create, "--boot-disk-size")).toBe(
      `${GCP_CLOUD_AI_AGENT_BOOT_DISK_GB}GB`,
    );
    expect(GCP_CLOUD_AI_AGENT_BOOT_DISK_GB).toBe(10);
    expect(flag(create, "--boot-disk-type")).toBe("pd-standard");
    expect(GCP_CLOUD_AI_AGENT_BOOT_DISK_TYPE).toBe("pd-standard");
    expect(flag(create, "--service-account")).toBe(MEMBER);
    expect(flag(create, "--scopes")).toBe("cloud-platform");
    for (const shielded of [
      "--shielded-secure-boot",
      "--shielded-vtpm",
      "--shielded-integrity-monitoring",
    ]) {
      expect(create).toContain(shielded);
    }
    // OS Login, and no project-wide SSH key, should anyone ever open a way in.
    expect(flag(create, "--metadata")).toBe(
      "enable-oslogin=TRUE,block-project-ssh-keys=TRUE",
    );
    expect(flag(create, "--metadata-from-file")).toBe(
      `startup-script=${GCP_CLOUD_AI_AGENT_STARTUP_FILE}`,
    );
    expect(create).toContain("--quiet");
    // An external address is how it reaches OneUptime: the default, never a flag that drops it.
    expect(create).not.toContain("--no-address");
  });

  test("its network lets nothing in: a network of its own, one small subnet, and no firewall rule at all", () => {
    const shell: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP));
    const network: Array<string> = callsTo(
      shell,
      "gcloud",
      "compute",
      "networks",
      "create",
    )[0]!;
    const subnet: Array<string> = callsTo(
      shell,
      "gcloud",
      "compute",
      "networks",
      "subnets",
      "create",
    )[0]!;

    expect(network[4]).toBe(GCP_CLOUD_AI_AGENT_NETWORK_NAME);
    expect(flag(network, "--subnet-mode")).toBe("custom");
    expect(subnet[5]).toBe(GCP_CLOUD_AI_AGENT_NETWORK_NAME);
    expect(flag(subnet, "--network")).toBe(GCP_CLOUD_AI_AGENT_NETWORK_NAME);
    expect(flag(subnet, "--region")).toBe("us-central1");
    expect(flag(subnet, "--range")).toBe(GCP_CLOUD_AI_AGENT_SUBNET_RANGE);
    expect(GCP_CLOUD_AI_AGENT_SUBNET_RANGE).toBe("10.250.0.0/28");
    // A VPC denies every connection in until a rule allows one: none is made.
    expect(callsTo(shell, "gcloud", "compute", "firewall-rules")).toEqual([]);
    expect(getGcpCloudAiAgentSetupCommand(GCP)).not.toContain("firewall");
  });

  test("its roles are the same as on Cloud Run, its key's secret the same, and it may write its own log", () => {
    const vm: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP));
    const cloudRun: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP_RUN));
    const bindings: Array<Array<string>> = callsTo(
      vm,
      "gcloud",
      "projects",
      "add-iam-policy-binding",
    );

    expect(callsTo(vm, "gcloud", "iam", "roles", "create")).toEqual(
      callsTo(cloudRun, "gcloud", "iam", "roles", "create"),
    );
    expect(callsTo(vm, "gcloud", "iam", "service-accounts")).toEqual(
      callsTo(cloudRun, "gcloud", "iam", "service-accounts"),
    );
    expect(callsTo(vm, "gcloud", "secrets", "add-iam-policy-binding")).toEqual(
      callsTo(cloudRun, "gcloud", "secrets", "add-iam-policy-binding"),
    );
    expect(
      bindings.map((call: Array<string>): Array<string> => {
        return [
          flag(call, "--member") as string,
          flag(call, "--role") as string,
        ];
      }),
    ).toEqual([
      [
        `serviceAccount:${GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID}@${GCP_PROJECT}.iam.gserviceaccount.com`,
        `projects/${GCP_PROJECT}/roles/${GCP_CLOUD_AI_AGENT_ROLE_ID}`,
      ],
      [
        `serviceAccount:${MEMBER}`,
        `projects/${GCP_PROJECT}/roles/${GCP_CLOUD_AI_AGENT_READER_ROLE_ID}`,
      ],
      // The VM's own log: the account it runs as writes it.
      [`serviceAccount:${MEMBER}`, GCP_CLOUD_AI_AGENT_LOG_WRITER_ROLE],
    ]);
    expect(GCP_CLOUD_AI_AGENT_LOG_WRITER_ROLE).toBe("roles/logging.logWriter");
    for (const binding of bindings) {
      expect(binding).toContain("--condition=None");
    }
  });

  test("the VM is given its startup script, which holds every variable but the key, and no secret at all", () => {
    const options: CloudAiAgentSetupOptions = {
      ...GCP,
      fixesMode: "Automatic",
      enabledOperations: ["reboot-instance", "start-instance"],
      requiredTag: CLOUD_AI_DEFAULT_REQUIRED_TAG,
      protectedTargets: [
        `//compute.googleapis.com/projects/${GCP_PROJECT}/zones/*/instances/payments-*`,
      ],
    };
    const command: string = getGcpCloudAiAgentSetupCommand(options);
    const shell: ShellRun = run(command);
    const startup: string = shell.startup as string;

    // As written, with the here-document's last line break.
    expect(startup).toBe(`${getGcpCloudAiAgentStartupScript(options)}\n`);
    expect(startupEnvironmentOf(startup)).toEqual(plainEnvironmentOf(options));
    expect(startup).not.toContain(KEY);
    // The key is read from its secret's latest version, at every boot.
    expect(startup).toContain(
      `SECRET=projects/${GCP_PROJECT}/secrets/${GCP_CLOUD_AI_AGENT_SECRET_NAME}/versions/latest`,
    );
    // The key is still only in its own file, never on a command line.
    expect(
      shellLines(command).filter((line: string): boolean => {
        return line.includes(KEY);
      }),
    ).toEqual([]);
    // The startup script's file is gone once the VM read it.
    expect(shell.files).toEqual([]);
  });

  test("running it again writes the startup script anew on the VM it made and restarts it, wherever it is; no second VM", () => {
    const again: ShellRun = run(
      getGcpCloudAiAgentSetupCommand({
        ...GCP,
        enabledOperations: ["start-instance"],
      }),
      { exists: true, vmZone: "us-central1-f" },
    );
    const metadata: Array<string> = callsTo(
      again,
      "gcloud",
      "compute",
      "instances",
      "add-metadata",
    )[0]!;
    const reset: Array<string> = callsTo(
      again,
      "gcloud",
      "compute",
      "instances",
      "reset",
    )[0]!;

    expect(callsTo(again, "gcloud", "compute", "instances", "create")).toEqual(
      [],
    );
    expect(callsTo(again, "gcloud", "compute", "zones", "list")).toEqual([]);
    expect(metadata[4]).toBe(GCP_CLOUD_AI_AGENT_INSTANCE_NAME);
    expect(flag(metadata, "--zone")).toBe("us-central1-f");
    expect(flag(metadata, "--metadata-from-file")).toBe(
      `startup-script=${GCP_CLOUD_AI_AGENT_STARTUP_FILE}`,
    );
    expect(reset[4]).toBe(GCP_CLOUD_AI_AGENT_INSTANCE_NAME);
    expect(flag(reset, "--zone")).toBe("us-central1-f");
    expect(reset).toContain("--quiet");
    // The new startup script says what the new run asked for.
    expect(
      startupEnvironmentOf(again.startup as string)[
        RESOURCE_AI_CLOUD_OPERATIONS_ENV
      ],
    ).toBe("start-instance");
    // The role is updated to exactly these permissions, the key versioned.
    expect(
      flag(
        callsTo(again, "gcloud", "iam", "roles", "update")[0]!,
        "--permissions",
      ),
    ).toBe(
      "compute.instances.get,compute.instances.start,compute.regionOperations.get,compute.zoneOperations.get",
    );
    expect(callsTo(again, "gcloud", "secrets", "versions", "add")).toHaveLength(
      1,
    );
    expect(again.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
    expect(again.files).toEqual([]);
  });

  test("a VM Google Cloud will not make (an organization policy that allows no external address) is said, with what to do, and nothing says the agent is starting", () => {
    const refused: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP), {
      vmExit: 1,
      enabledApis: ["run.googleapis.com"],
      runRegion: "us-east1",
    });

    expect(refused.output).toEqual([GCP_CLOUD_AI_AGENT_VM_REFUSED_MESSAGE]);
    expect(GCP_CLOUD_AI_AGENT_VM_REFUSED_MESSAGE).toBe(
      "The agent's VM could not be created. If an organization policy allows no VM an external IP address, choose Cloud Run under More fields and run the command again.",
    );
    for (const character of ['"', "$", "`", "\\", "!"]) {
      expect(GCP_CLOUD_AI_AGENT_VM_REFUSED_MESSAGE).not.toContain(character);
    }
    // The agent that works stays: no Cloud Run service is removed for a VM that is not there.
    expect(callsTo(refused, "gcloud", "run", "services", "delete")).toEqual([]);
    expect(refused.files).toEqual([]);
  });

  test("one agent per account: moving from Cloud Run, the Cloud Run service an earlier run made goes once the VM runs", () => {
    const moved: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP), {
      enabledApis: ["run.googleapis.com"],
      runRegion: "europe-west4",
    });
    const remove: Array<string> = callsTo(
      moved,
      "gcloud",
      "run",
      "services",
      "delete",
    )[0]!;

    expect(remove[4]).toBe(GCP_CLOUD_AI_AGENT_SERVICE_NAME);
    expect(flag(remove, "--region")).toBe("europe-west4");
    expect(flag(remove, "--project")).toBe(GCP_PROJECT);
    expect(remove).toContain("--quiet");
    // Only after the VM was made.
    const order: Array<string> = moved.calls.map(
      (call: Array<string>): string => {
        return call.slice(1, 4).join(" ");
      },
    );
    expect(order.indexOf("run services delete")).toBeGreaterThan(
      order.indexOf("compute instances create"),
    );
    expect(moved.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
  });

  test("one agent per account: moving to Cloud Run, the VM an earlier run made goes once the service runs - and stays when the deploy fails", () => {
    const moved: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP_RUN), {
      enabledApis: ["compute.googleapis.com"],
      vmZone: "us-central1-c",
    });
    const remove: Array<string> = callsTo(
      moved,
      "gcloud",
      "compute",
      "instances",
      "delete",
    )[0]!;

    expect(remove[4]).toBe(GCP_CLOUD_AI_AGENT_INSTANCE_NAME);
    expect(flag(remove, "--zone")).toBe("us-central1-c");
    expect(flag(remove, "--project")).toBe(GCP_PROJECT);
    expect(remove).toContain("--quiet");

    const failed: ShellRun = run(getGcpCloudAiAgentSetupCommand(GCP_RUN), {
      enabledApis: ["compute.googleapis.com"],
      vmZone: "us-central1-c",
      deployExit: 1,
    });

    expect(callsTo(failed, "gcloud", "compute", "instances", "delete")).toEqual(
      [],
    );
  });

  test("an API that is off is never listed: Cloud Shell would ask to turn it on, and read the next pasted line as the answer", () => {
    for (const options of [GCP, GCP_RUN]) {
      const shell: ShellRun = run(getGcpCloudAiAgentSetupCommand(options));

      expect(callsTo(shell, "gcloud", "run", "services", "list")).toEqual([]);
      // Every list it makes answers no to any question.
      for (const call of shell.calls) {
        if (call[2] === "list" || call[3] === "list") {
          expect(call).toContain("--quiet");
        }
      }
    }

    expect(
      callsTo(
        run(getGcpCloudAiAgentSetupCommand(GCP_RUN)),
        "gcloud",
        "compute",
        "instances",
        "list",
      ),
    ).toEqual([]);
  });

  test("runs in us-central1 unless a region is given: the subnet and the zone follow it", () => {
    const shell: ShellRun = run(
      getGcpCloudAiAgentSetupCommand({ ...GCP, region: "europe-west4" }),
    );

    expect(
      flag(
        callsTo(
          shell,
          "gcloud",
          "compute",
          "networks",
          "subnets",
          "create",
        )[0]!,
        "--region",
      ),
    ).toBe("europe-west4");
    expect(
      flag(
        callsTo(shell, "gcloud", "compute", "zones", "list")[0]!,
        "--filter",
      ),
    ).toBe("region:europe-west4");
    expect(
      flag(
        callsTo(shell, "gcloud", "compute", "instances", "create")[0]!,
        "--zone",
      ),
    ).toBe("europe-west4-a");
  });

  test("an unknown host is refused before any command is written", () => {
    const options: CloudAiAgentSetupOptions = {
      ...GCP,
      gcpHost: "kubernetes" as never,
    };

    expect(describeCloudAiAgentSetupProblem(options)).toBe(
      "Pick where the Google Cloud agent runs: a small VM, or Cloud Run.",
    );
    expect(() => {
      return getGcpCloudAiAgentSetupCommand(options);
    }).toThrow(BadDataException);
    expect(GCP_CLOUD_AI_AGENT_HOSTS).toEqual(["compute-engine", "cloud-run"]);
    // The other clouds have no host to pick, and take none.
    expect(
      describeCloudAiAgentSetupProblem({ ...AWS, gcpHost: "cloud-run" }),
    ).toBeNull();
  });
});

/*
 * The VM's startup script, run as root at every boot, against a fake
 * docker: the image pulled until the network answers, the key read from
 * Secret Manager in the image itself, the agent started on the VM's own
 * network, read-only, its log in Cloud Logging - and the file that held the
 * key gone once Docker read it.
 */
describe("Google Cloud on its VM: the startup script", () => {
  const FAKE_DOCKER: string = String.raw`
record() {
  for arg in "$@"; do printf '%s\037' "$arg"; done >> "$CALLS"
  printf '\036' >> "$CALLS"
}
docker() {
  record docker "$@"
  case "$1" in
    pull)
      PULLS=$(( $(cat "$CAPTURED/pulls" 2> /dev/null || echo 0) + 1 ))
      echo "$PULLS" > "$CAPTURED/pulls"
      [ "$PULLS" -gt "$FAKE_PULL_FAILURES" ]
      return ;;
    run)
      case " $* " in
        *" --entrypoint node "*) [ "$FAKE_KEY_EXIT" = 0 ] && printf '%s' "$FAKE_KEY"; return "$FAKE_KEY_EXIT" ;;
        *" -d "*) cp "$RUN_DIRECTORY/agent.env" "$CAPTURED/agent.env"; return 0 ;;
      esac ;;
  esac
  return 0
}
sleep() {
  record sleep "$@"
}
`;

  interface BootRun {
    calls: Array<Array<string>>;
    // The agent's env file as Docker read it, and what is left of the run directory.
    agentEnv: string | null;
    left: Array<string>;
    status: number;
  }

  function boot(
    script: string,
    scenario: {
      pullFailures?: number;
      keyExit?: number;
      key?: string;
    } = {},
  ): BootRun {
    const directory: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "cloud-ai-agent-boot-"),
    );
    const runDirectory: string = path.join(directory, "run");
    const captured: string = path.join(directory, "captured");
    const calls: string = path.join(directory, "calls");

    SHELL_DIRECTORIES.push(directory);
    fs.mkdirSync(captured);
    fs.writeFileSync(calls, "");

    const shell: SpawnSyncReturns<string> = spawnSync(
      "bash",
      [
        "-c",
        `${FAKE_DOCKER}\n${script.split(GCP_CLOUD_AI_AGENT_RUN_DIRECTORY).join(runDirectory)}`,
      ],
      {
        cwd: directory,
        encoding: "utf8",
        env: {
          PATH: process.env["PATH"] || "/usr/bin:/bin",
          CALLS: calls,
          CAPTURED: captured,
          RUN_DIRECTORY: runDirectory,
          FAKE_PULL_FAILURES: String(scenario.pullFailures ?? 0),
          FAKE_KEY_EXIT: String(scenario.keyExit ?? 0),
          FAKE_KEY: scenario.key ?? KEY,
        },
      },
    );

    expect(shell.error).toBeUndefined();

    const envFile: string = path.join(captured, "agent.env");

    return {
      calls: fs
        .readFileSync(calls, "utf8")
        .split("\u001e")
        .filter((call: string): boolean => {
          return call.length > 0;
        })
        .map((call: string): Array<string> => {
          return call.split("\u001f").slice(0, -1);
        }),
      agentEnv: fs.existsSync(envFile)
        ? fs.readFileSync(envFile, "utf8")
        : null,
      left: fs.existsSync(runDirectory)
        ? fs.readdirSync(runDirectory).sort()
        : [],
      status: shell.status ?? -1,
    };
  }

  function dockerCalls(run: BootRun, verb: string): Array<Array<string>> {
    return run.calls.filter((call: Array<string>): boolean => {
      return call[0] === "docker" && call[1] === verb;
    });
  }

  const image: string = getCloudAiAgentImage();

  test("pulls the image, reads the key in it, and starts the agent with it - read-only, on the VM's network, its log in Cloud Logging", () => {
    const booted: BootRun = boot(getGcpCloudAiAgentStartupScript(GCP));
    const runs: Array<Array<string>> = dockerCalls(booted, "run");
    const reader: Array<string> = runs[0]!;
    const agent: Array<string> = runs[1]!;

    expect(booted.status).toBe(0);
    expect(dockerCalls(booted, "pull")).toEqual([["docker", "pull", image]]);

    // The key reader: the image's own node, the reader mounted read-only, the secret named.
    expect(reader).toContain("--rm");
    expect(flag(reader, "--network")).toBe("host");
    expect(flag(reader, "--entrypoint")).toBe("node");
    expect(flag(reader, "-v")).toMatch(/\/key\.js:\/key\.js:ro$/);
    expect(reader.slice(-3)).toEqual([
      image,
      "/key.js",
      `projects/${GCP_PROJECT}/secrets/${GCP_CLOUD_AI_AGENT_SECRET_NAME}/versions/latest`,
    ]);

    // The agent: always on, read-only, /tmp in memory, its variables from the file.
    expect(agent).toContain("-d");
    expect(flag(agent, "--name")).toBe(GCP_CLOUD_AI_AGENT_INSTANCE_NAME);
    expect(flag(agent, "--restart")).toBe("unless-stopped");
    expect(flag(agent, "--network")).toBe("host");
    expect(agent).toContain("--read-only");
    expect(flag(agent, "--tmpfs")).toBe("/tmp");
    expect(flag(agent, "--log-driver")).toBe("gcplogs");
    expect(flag(agent, "--env-file")).toMatch(/\/agent\.env$/);
    expect(agent[agent.length - 1]).toBe(image);
    // The one before it, by its name, goes first.
    expect(dockerCalls(booted, "rm")).toEqual([
      ["docker", "rm", "-f", GCP_CLOUD_AI_AGENT_INSTANCE_NAME],
    ]);
  });

  test("the agent gets every variable and the key, in the file Docker reads - and the file is gone once it has", () => {
    const booted: BootRun = boot(getGcpCloudAiAgentStartupScript(GCP));
    const environment: Record<string, string> = {};

    for (const line of (booted.agentEnv as string).split("\n")) {
      if (line) {
        const equals: number = line.indexOf("=");
        environment[line.substring(0, equals)] = line.substring(equals + 1);
      }
    }

    expect(environment).toEqual(environmentOf(GCP));
    // The key never on a docker command line.
    for (const call of booted.calls) {
      expect(call.join(" ")).not.toContain(KEY);
    }
    // What is left in memory: the key reader alone.
    expect(booted.left).toEqual(["key.js"]);
  });

  test("a network that is not up yet: the pull is tried again every 10 seconds until it works", () => {
    const booted: BootRun = boot(getGcpCloudAiAgentStartupScript(GCP), {
      pullFailures: 2,
    });

    expect(dockerCalls(booted, "pull")).toHaveLength(3);
    expect(
      booted.calls.filter((call: Array<string>): boolean => {
        return call[0] === "sleep";
      }),
    ).toEqual([
      ["sleep", "10"],
      ["sleep", "10"],
    ]);
    expect(dockerCalls(booted, "run")).toHaveLength(2);
  });

  test("a key that cannot be read starts no agent, and leaves no file with the variables behind", () => {
    const booted: BootRun = boot(getGcpCloudAiAgentStartupScript(GCP), {
      keyExit: 1,
    });

    expect(booted.status).toBe(1);
    expect(dockerCalls(booted, "run")).toHaveLength(1);
    expect(booted.agentEnv).toBeNull();
    expect(booted.left).toEqual(["key.js"]);
  });

  test("written for the VM only: Cloud Run's command has no startup script", () => {
    expect(getGcpCloudAiAgentSetupCommand(GCP_RUN)).not.toContain(
      GCP_CLOUD_AI_AGENT_STARTUP_FILE,
    );
    expect(getGcpCloudAiAgentSetupCommand(GCP)).toContain(
      `cat > ${GCP_CLOUD_AI_AGENT_STARTUP_FILE} <<'STARTUP'`,
    );
  });
});

/*
 * The key reader, run as the VM runs it (node, in the agent's image)
 * against a fake metadata server and Secret Manager: the service account's
 * token, then the secret's latest version, decoded, printed - and nothing
 * printed, but a reason, when either answer fails.
 */
describe("Google Cloud on its VM: the key reader", () => {
  const SECRET: string = `projects/${GCP_PROJECT}/secrets/${GCP_CLOUD_AI_AGENT_SECRET_NAME}/versions/latest`;

  interface Read {
    printed: string;
    errors: Array<string>;
    exitCode: number | null;
    requests: Array<{ url: string; headers: Record<string, string> }>;
  }

  async function readKey(answers: {
    token?: { status: number; body: unknown };
    secret?: { status: number; body: unknown };
  }): Promise<Read> {
    const read: Read = {
      printed: "",
      errors: [],
      exitCode: null,
      requests: [],
    };
    const fakeFetch: (
      url: string,
      init: { headers: Record<string, string> },
    ) => Promise<unknown> = async (
      url: string,
      init: { headers: Record<string, string> },
    ): Promise<unknown> => {
      read.requests.push({ url, headers: init.headers });
      const answer: { status: number; body: unknown } = url.startsWith(
        "http://metadata.google.internal/",
      )
        ? answers.token || { status: 200, body: { access_token: "ya29.token" } }
        : answers.secret || {
            status: 200,
            body: {
              payload: {
                data: Buffer.from(`${KEY}\n`, "utf8").toString("base64"),
              },
            },
          };

      return {
        ok: answer.status >= 200 && answer.status < 300,
        status: answer.status,
        json: async (): Promise<unknown> => {
          return answer.body;
        },
      };
    };
    const fakeProcess: unknown = {
      argv: ["node", "/key.js", SECRET],
      stdout: {
        write: (text: string): void => {
          read.printed += text;
        },
      },
      exit: (code: number): void => {
        read.exitCode = code;
      },
    };
    const fakeConsole: unknown = {
      error: (text: string): void => {
        read.errors.push(text);
      },
    };

    // eslint-disable-next-line no-new-func
    new Function(
      "fetch",
      "process",
      "console",
      "Buffer",
      GCP_CLOUD_AI_AGENT_KEY_READER,
    )(fakeFetch, fakeProcess, fakeConsole, Buffer);

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 20);
    });

    return read;
  }

  test("asks the metadata server for the token and Secret Manager for the latest version, and prints the key alone", async () => {
    const read: Read = await readKey({});

    expect(read.printed).toBe(KEY);
    expect(read.errors).toEqual([]);
    expect(read.exitCode).toBeNull();
    expect(read.requests).toEqual([
      {
        url: "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token",
        headers: { "Metadata-Flavor": "Google" },
      },
      {
        url: `https://secretmanager.googleapis.com/v1/${SECRET}:access`,
        headers: { Authorization: "Bearer ya29.token" },
      },
    ]);
  });

  test("a secret it may not read prints no key, says why, and fails", async () => {
    const read: Read = await readKey({
      secret: { status: 403, body: { error: { message: "denied" } } },
    });

    expect(read.printed).toBe("");
    expect(read.exitCode).toBe(1);
    expect(read.errors.join(" ")).toContain("Secret Manager answered HTTP 403");
  });

  test("an empty secret is no key", async () => {
    const read: Read = await readKey({
      secret: {
        status: 200,
        body: { payload: { data: Buffer.from("  \n").toString("base64") } },
      },
    });

    expect(read.printed).toBe("");
    expect(read.exitCode).toBe(1);
    expect(read.errors.join(" ")).toContain("holds no key");
  });

  test("holds nothing the shell it is pasted into would read: no $, no backtick, no !", () => {
    for (const character of ["$", "`", "!"]) {
      expect(GCP_CLOUD_AI_AGENT_KEY_READER).not.toContain(character);
    }
  });
});

// ---- The names the commands create, and the agent protects ----------------------

describe("the names", () => {
  test("what each command creates is what the agent protects", () => {
    const protects: (
      provider: "aws" | "azure" | "gcp",
      accountId: string,
      target: string,
    ) => boolean = (
      provider: "aws" | "azure" | "gcp",
      accountId: string,
      target: string,
    ): boolean => {
      return getCloudAiAgentOwnTargets({ provider, accountId }).some(
        (pattern: string): boolean => {
          return globMatchesTarget(pattern, target);
        },
      );
    };

    expect(
      protects(
        "aws",
        AWS_ACCOUNT,
        `arn:aws:ecs:us-east-1:${AWS_ACCOUNT}:service/${AWS_CLOUD_AI_AGENT_CLUSTER_NAME}/${AWS_CLOUD_AI_AGENT_SERVICE_NAME}`,
      ),
    ).toBe(true);
    expect(
      protects(
        "azure",
        AZURE_SUBSCRIPTION,
        `/subscriptions/${AZURE_SUBSCRIPTION}/resourcegroups/${AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP}/providers/microsoft.app/containerapps/${AZURE_CLOUD_AI_AGENT_APP_NAME}`,
      ),
    ).toBe(true);
    // Its write identity, in the same resource group.
    expect(
      protects(
        "azure",
        AZURE_SUBSCRIPTION,
        getAzureCloudAiAgentWriteIdentityId(AZURE_SUBSCRIPTION).toLowerCase(),
      ),
    ).toBe(true);
    expect(
      protects(
        "gcp",
        GCP_PROJECT,
        `//run.googleapis.com/projects/${GCP_PROJECT}/locations/${CLOUD_AI_AGENT_DEFAULT_REGIONS[CloudProvider.GCP]}/services/${GCP_CLOUD_AI_AGENT_SERVICE_NAME}`,
      ),
    ).toBe(true);
    // Its VM, in whichever zone the command found for it.
    expect(
      protects(
        "gcp",
        GCP_PROJECT,
        `//compute.googleapis.com/projects/${GCP_PROJECT}/zones/us-central1-a/instances/${GCP_CLOUD_AI_AGENT_INSTANCE_NAME}`,
      ),
    ).toBe(true);
    expect(
      protects(
        "gcp",
        GCP_PROJECT,
        `//compute.googleapis.com/projects/${GCP_PROJECT}/zones/europe-west4-b/instances/${GCP_CLOUD_AI_AGENT_INSTANCE_NAME}`,
      ),
    ).toBe(true);
    // Another VM is not the agent's.
    expect(
      protects(
        "gcp",
        GCP_PROJECT,
        `//compute.googleapis.com/projects/${GCP_PROJECT}/zones/us-central1-a/instances/web-1`,
      ),
    ).toBe(false);
  });

  test("the commands use the shared names and no others of their own", () => {
    const aws: string = getAwsCloudAiAgentSetupCommand(AWS);
    const azure: string = getAzureCloudAiAgentSetupCommand(AZURE);
    const gcp: string = getGcpCloudAiAgentSetupCommand(GCP_RUN);
    const gcpVm: string = getGcpCloudAiAgentSetupCommand(GCP);

    expect(aws).toContain(`--stack-name ${AWS_CLOUD_AI_AGENT_STACK_NAME} `);
    expect(azure).toContain(`--name ${AZURE_CLOUD_AI_AGENT_APP_NAME} `);
    expect(azure).toContain(
      `--resource-group ${AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP}`,
    );
    expect(azure).toContain(`--name ${AZURE_CLOUD_AI_AGENT_ENVIRONMENT_NAME} `);
    expect(azure).toContain(
      `--name ${AZURE_CLOUD_AI_AGENT_WRITE_IDENTITY_NAME} --resource-group ${AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP}`,
    );
    expect(AZURE_CLOUD_AI_AGENT_WRITE_IDENTITY_NAME).toBe(
      GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID,
    );
    expect(gcp).toContain(
      `gcloud iam roles create ${GCP_CLOUD_AI_AGENT_ROLE_ID} `,
    );
    expect(gcp).toContain(
      `gcloud iam service-accounts create ${GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID} `,
    );
    expect(gcp).toContain(
      `gcloud run deploy ${GCP_CLOUD_AI_AGENT_SERVICE_NAME} `,
    );
    expect(gcpVm).toContain(
      `gcloud compute instances create ${GCP_CLOUD_AI_AGENT_INSTANCE_NAME} `,
    );
    expect(gcpVm).toContain(
      `gcloud compute networks create ${GCP_CLOUD_AI_AGENT_NETWORK_NAME} `,
    );
    expect(gcpVm).toContain(
      `gcloud compute networks subnets create ${GCP_CLOUD_AI_AGENT_NETWORK_NAME} `,
    );
    expect(gcpVm).toContain(
      `gcloud iam service-accounts create ${GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID} `,
    );
    // The VM's container is named as the VM is.
    expect(getGcpCloudAiAgentStartupScript(GCP)).toContain(
      `--name ${GCP_CLOUD_AI_AGENT_INSTANCE_NAME} `,
    );
    expect(GCP_CLOUD_AI_AGENT_INSTANCE_NAME).toBe(CLOUD_AI_AGENT_NAME);
    expect(GCP_CLOUD_AI_AGENT_NETWORK_NAME).toBe(CLOUD_AI_AGENT_NAME);
    expect(getCloudAiAgentImage()).toBe(
      `docker.io/${RESOURCE_AI_AGENT_IMAGE_REPOSITORY}:${CLOUD_AI_AGENT_IMAGE_TAG}`,
    );
    expect(CLOUD_AI_AGENT_IMAGE_TAG).toBe("release");
  });

  test("each cloud's command is the dispatcher's for it", () => {
    expect(getCloudAiAgentSetupCommand(AWS)).toBe(
      getAwsCloudAiAgentSetupCommand(AWS),
    );
    expect(getCloudAiAgentSetupCommand(AZURE)).toBe(
      getAzureCloudAiAgentSetupCommand(AZURE),
    );
    expect(getCloudAiAgentSetupCommand(GCP)).toBe(
      getGcpCloudAiAgentSetupCommand(GCP),
    );
  });

  test("the sizes are the ones the commands ask for", () => {
    expect(CLOUD_AI_AGENT_SIZES).toEqual({
      [CloudProvider.AWS]: { vcpu: 0.25, memoryGiB: 0.5 },
      [CloudProvider.Azure]: { vcpu: 0.25, memoryGiB: 0.5 },
      [CloudProvider.GCP]: { vcpu: 1, memoryGiB: 0.5 },
    });
  });
});

// ---- Checks and quoting ---------------------------------------------------------

describe("what the options are checked for", () => {
  test.each(ALL_CLOUDS)(
    "$provider's usual options have no problem, with or without the extras",
    (options: CloudAiAgentSetupOptions) => {
      expect(describeCloudAiAgentSetupProblem(options)).toBeNull();
      expect(
        describeCloudAiAgentSetupProblem({
          ...options,
          oneuptimeUrl: "http://10.0.0.5:8080/oneuptime/",
          fixesMode: "BypassApproval",
          enabledOperations: ["scale-out"],
          protectedTargets: ["*prod*"],
          requiredTag: CLOUD_AI_DEFAULT_REQUIRED_TAG,
          imageTag: "7.1.2",
        }),
      ).toBeNull();
    },
  );

  const refused: Array<[string, Partial<CloudAiAgentSetupOptions>]> = [
    ["a cloud it does not know", { provider: "ibm" as CloudProvider }],
    ["no URL", { oneuptimeUrl: "" }],
    ["a URL without a scheme", { oneuptimeUrl: "oneuptime.com" }],
    ["an ftp URL", { oneuptimeUrl: "ftp://oneuptime.com" }],
    ["a javascript: URL", { oneuptimeUrl: "javascript:alert(1)" }],
    ["a URL with a space", { oneuptimeUrl: "https://one uptime.com" }],
    ["a URL with a line break", { oneuptimeUrl: "https://oneuptime.com\nrm" }],
    ["a URL with a double quote", { oneuptimeUrl: 'https://oneuptime.com/"x' }],
    ["a URL with a backtick", { oneuptimeUrl: "https://oneuptime.com/`id`" }],
    ["a URL with a !", { oneuptimeUrl: "https://oneuptime.com/!!" }],
    ["a URL with a <", { oneuptimeUrl: "https://oneuptime.com/<x>" }],
    ["no key", { agentKey: " " }],
    ["a key with a space", { agentKey: `${KEY} x` }],
    ["a key with a line break", { agentKey: `${KEY}\nrm` }],
    ["a key with a quote", { agentKey: `${KEY}'` }],
    ["a key with $(...)", { agentKey: "$(reboot)" }],
    ["a key with a backtick", { agentKey: "`id`" }],
    ["a key too long", { agentKey: `${KEY}${"a".repeat(64)}` }],
    // What the commands carried before agents had keys of their own.
    [
      "a telemetry ingestion key",
      { agentKey: "0b5f2c1e-1111-4111-8111-222233334444" },
    ],
    [
      "another account's key",
      {
        agentKey: buildCloudAiAgentKey({
          cloudAccountId: "44444444-4444-4444-8444-444444444444",
          secret: "0123456789abcdef".repeat(4),
        }),
      },
    ],
    [
      "a key with a short secret",
      {
        agentKey: buildCloudAiAgentKey({
          cloudAccountId: CLOUD_ACCOUNT_ID,
          secret: "0123456789abcdef",
        }),
      },
    ],
    ["a key in capitals", { agentKey: KEY.toUpperCase() }],
    ["a OneUptime id that is not one", { cloudAccountId: "account-1" }],
    ["fixes off", { fixesMode: "Disabled" as CloudAiAgentFixesMode }],
    [
      "a fixes mode it does not know",
      { fixesMode: "Yolo" as CloudAiAgentFixesMode },
    ],
    ["no change turned on", { enabledOperations: [] }],
    ["a change it does not know", { enabledOperations: ["delete-everything"] }],
    ["a read", { enabledOperations: ["read-logs"] }],
    ["an alias", { enabledOperations: ["failover-database"] }],
    ["a protected resource with a comma", { protectedTargets: ["a,b"] }],
    ["a protected resource with a space", { protectedTargets: ["prod db"] }],
    ["a protected resource with a quote", { protectedTargets: ["prod'"] }],
    ["a protected resource with a line break", { protectedTargets: ["a\nb"] }],
    ["a protected resource with a backtick", { protectedTargets: ["`id`"] }],
    [
      "a protected resource too long",
      { protectedTargets: ["a".repeat(MAX_POSTURE_STRING_LENGTH + 1)] },
    ],
    ["a tag without a value", { requiredTag: "oneuptime-ai" }],
    ["a tag with an empty key", { requiredTag: "=allow" }],
    ["a tag with an empty value", { requiredTag: "oneuptime-ai=" }],
    ["a tag with a space", { requiredTag: "oneuptime ai=allow" }],
    ["a tag with a quote", { requiredTag: "oneuptime-ai='allow'" }],
    ["a tag with $(...)", { requiredTag: "oneuptime-ai=$(id)" }],
    ["a tag with a line break", { requiredTag: "oneuptime-ai=allow\nx=y" }],
    ["an image tag with a slash", { imageTag: "release/../x" }],
    ["an image tag with a space", { imageTag: "re lease" }],
  ];

  test.each(ALL_CLOUDS)(
    "$provider refuses every value it cannot write, in words, and writes nothing from it",
    (options: CloudAiAgentSetupOptions) => {
      for (const [what, change] of refused) {
        const bad: CloudAiAgentSetupOptions = { ...options, ...change };
        const problem: string | null = describeCloudAiAgentSetupProblem(bad);

        expect({ what, refused: typeof problem === "string" }).toEqual({
          what,
          refused: true,
        });
        expect((problem as string).length).toBeGreaterThan(10);

        for (const write of [
          getCloudAiAgentSetupCommand,
          getCloudAiAgentEnvironment,
        ]) {
          expect(() => {
            return write(bad);
          }).toThrow(problem as string);
          expect(() => {
            return write(bad);
          }).toThrow(BadDataException);
        }
      }
    },
  );

  test("each cloud's own account ids, regions and changes", () => {
    const problems: Array<[CloudAiAgentSetupOptions, boolean]> = [
      [{ ...AWS, accountId: "12345678901" }, true],
      [{ ...AWS, accountId: AZURE_SUBSCRIPTION }, true],
      [{ ...AZURE, accountId: AWS_ACCOUNT }, true],
      [{ ...AZURE, accountId: AZURE_SUBSCRIPTION.toUpperCase() }, false],
      [{ ...GCP, accountId: "My-Project" }, true],
      [{ ...GCP, accountId: "p" }, true],
      [{ ...AWS, region: "us-east-1" }, false],
      [{ ...AWS, region: "us-gov-west-1" }, false],
      [{ ...AWS, region: "eastus" }, true],
      [{ ...AWS, region: "us-east-1; reboot" }, true],
      [{ ...AZURE, region: "westeurope" }, false],
      [{ ...AZURE, region: "West Europe" }, true],
      [{ ...GCP, region: "europe-west4" }, false],
      [{ ...GCP, region: "us-east-1" }, true],
      [{ ...AZURE, enabledOperations: ["redrive-queue"] }, true],
      [{ ...GCP, enabledOperations: ["restart-service"] }, true],
      [{ ...AWS, enabledOperations: ["redrive-queue"] }, false],
      // AWS keeps tags that start with aws: for itself.
      [{ ...AWS, requiredTag: "aws:team=sre" }, true],
      [{ ...AZURE, requiredTag: "aws:team=sre" }, false],
      // Google Cloud labels are lowercase: no resource could carry these.
      [{ ...GCP, requiredTag: "Team=SRE" }, true],
      [{ ...GCP, requiredTag: "team:owner=sre" }, true],
      [{ ...AWS, requiredTag: "Team=SRE" }, false],
      [{ ...AZURE, requiredTag: "team/owner=sre" }, true],
    ];

    for (const [options, isProblem] of problems) {
      expect({
        options,
        problem: describeCloudAiAgentSetupProblem(options) !== null,
      }).toEqual({ options, problem: isProblem });
    }
  });

  test("takes as many protected resources as the agent can report beside its own, and no more", () => {
    for (const options of ALL_CLOUDS) {
      const most: number =
        MAX_POSTURE_LIST_ENTRIES -
        getCloudAiAgentOwnTargets({
          provider: options.provider as "aws" | "azure" | "gcp",
          accountId: options.accountId,
        }).length;
      const patterns: (count: number) => Array<string> = (
        count: number,
      ): Array<string> => {
        return Array.from({ length: count }, (_: unknown, index: number) => {
          return `*-${index}`;
        });
      };

      expect(
        describeCloudAiAgentSetupProblem({
          ...options,
          protectedTargets: patterns(most),
        }),
      ).toBeNull();
      expect(
        describeCloudAiAgentSetupProblem({
          ...options,
          protectedTargets: patterns(most + 1),
        }),
      ).toContain(`at most ${most}`);
    }
  });

  test("a cloud's own writer takes only that cloud's options", () => {
    expect(() => {
      return getAwsCloudAiAgentSetupCommand(AZURE);
    }).toThrow(BadDataException);
    expect(() => {
      return getAzureCloudAiAgentSetupCommand(GCP);
    }).toThrow("These options are for Google Cloud, not Azure.");
    expect(() => {
      return getGcpCloudAiAgentSetupCommand(AWS);
    }).toThrow(BadDataException);
    expect(() => {
      return getAwsCloudAiAgentTemplate(GCP);
    }).toThrow(BadDataException);
    expect(() => {
      return getAzureCloudAiAgentRoleDefinition(AWS);
    }).toThrow(BadDataException);
  });
});

describe("quoting", () => {
  // Values every check lets through that a shell would read if they were not quoted.
  const HOSTILE: Partial<CloudAiAgentSetupOptions> = {
    oneuptimeUrl: "https://oneuptime.example.com/a'b/$(id)/c;d&e*f?g=h#i",
    // An agent's key holds nothing a shell reads (letters, digits, - and _), and arrives as it is.
    agentKey: KEY,
    protectedTargets: [
      "arn:aws:lambda:us-east-1:123456789012:function:f:$LATEST",
      "$(reboot)*",
      "rg(prod)*",
    ],
  };

  test.each(ALL_COMMANDS)(
    "on $provider ($gcpHost), the values reach the cloud exactly as given",
    (options: CloudAiAgentSetupOptions) => {
      const hostile: CloudAiAgentSetupOptions = { ...options, ...HOSTILE };
      const expected: Record<string, string> = environmentOf(hostile);
      const shell: ShellRun = run(getCloudAiAgentSetupCommand(hostile));

      expect(expected[CLOUD_AI_AGENT_ONEUPTIME_URL_ENV]).toBe(
        HOSTILE.oneuptimeUrl,
      );

      if (options.provider === CloudProvider.AWS) {
        const environment: Record<string, Json> = {};

        for (const entry of JSON.parse(shell.template as string).Resources
          .TaskDefinition.Properties.ContainerDefinitions[0].Environment) {
          environment[entry.Name] = entry.Value;
        }

        expect(environment[CLOUD_AI_AGENT_ONEUPTIME_URL_ENV]).toBe(
          HOSTILE.oneuptimeUrl,
        );
        expect(environment[RESOURCE_AI_PROTECTED_TARGETS_ENV]).toBe(
          expected[RESOURCE_AI_PROTECTED_TARGETS_ENV],
        );
        expect(
          flagWords(
            callsTo(shell, "aws", "cloudformation", "deploy")[0]!,
            "--parameter-overrides",
          ),
        ).toContain(`AgentKey=${HOSTILE.agentKey}`);
      }

      if (options.azureHost === "virtual-machine") {
        // Its start script, as the VM was given it, and the vault's secret.
        expect(azureStartEnvironmentOf(shell.vmUserData as string)).toEqual({
          ...plainEnvironmentOf(hostile),
          [RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV]: WRITE_PRINCIPAL,
        });
        expect((shell.vaultSecret as string).trim()).toBe(HOSTILE.agentKey);
      } else if (options.provider === CloudProvider.Azure) {
        const app: Array<string> = callsTo(
          shell,
          "az",
          "containerapp",
          "create",
        )[0]!;

        expect(flagWords(app, "--env-vars")).toEqual(
          expect.arrayContaining([
            `${CLOUD_AI_AGENT_ONEUPTIME_URL_ENV}=${HOSTILE.oneuptimeUrl}`,
            `${RESOURCE_AI_PROTECTED_TARGETS_ENV}=${expected[RESOURCE_AI_PROTECTED_TARGETS_ENV]}`,
          ]),
        );
        expect(flagWords(app, "--secrets")).toEqual([
          `${AZURE_CLOUD_AI_AGENT_SECRET_NAME}=${HOSTILE.agentKey}`,
        ]);
      }

      if (options.provider === CloudProvider.GCP) {
        expect(
          options.gcpHost === "cloud-run"
            ? yaml.load(shell.envFile as string)
            : startupEnvironmentOf(shell.startup as string),
        ).toEqual(plainEnvironmentOf(hostile));
        expect(shell.secret).toBe(HOSTILE.agentKey);
      }

      expect(shell.output).toEqual([CLOUD_AI_AGENT_STARTED_MESSAGE]);
    },
  );

  test.each(ALL_COMMANDS)(
    "$provider's command ($gcpHost) holds nothing an interactive shell reads on its own: no history expansion, no tab, no line that starts with ^, no placeholder",
    (options: CloudAiAgentSetupOptions) => {
      const command: string = getCloudAiAgentSetupCommand({
        ...options,
        ...HOSTILE,
        requiredTag: CLOUD_AI_DEFAULT_REQUIRED_TAG,
      });

      // A "!" expands, even in a heredoc, unless a space or "=" follows it ("!=").
      expect(command).not.toMatch(/![^=\s]|!$/m);
      expect(command).not.toContain("\t");
      expect(command).not.toMatch(/^\^/m);
      expect(command).not.toMatch(/<[A-Z_]+>/);
      expect(command).not.toContain("undefined");
      expect(command).not.toContain("[object Object]");
      // The shell's own lines never start a substitution of a template's.
      expect(shellLines(command).join("\n")).not.toContain("${");
    },
  );

  test("each heredoc ends where it should: no line of its body is its delimiter", () => {
    const aws: string = getAwsCloudAiAgentSetupCommand({ ...AWS, ...HOSTILE });
    const gcp: string = getGcpCloudAiAgentSetupCommand({
      ...GCP_RUN,
      ...HOSTILE,
    });
    const gcpVm: string = getGcpCloudAiAgentSetupCommand({
      ...GCP,
      ...HOSTILE,
    });
    const startup: string = getGcpCloudAiAgentStartupScript({
      ...GCP,
      ...HOSTILE,
    });

    // The VM's startup script is one here-document of the command, whole.
    expect(
      heredocBody(
        gcpVm,
        `cat > ${GCP_CLOUD_AI_AGENT_STARTUP_FILE} <<'STARTUP'`,
      ),
    ).toEqual(startup.split("\n"));
    expect(
      gcpVm.split("\n").filter((line: string): boolean => {
        return line === "STARTUP";
      }),
    ).toHaveLength(1);
    // Its own two: the agent's variables and the key reader.
    expect(
      heredocBody(
        startup,
        `cat > ${GCP_CLOUD_AI_AGENT_RUN_DIRECTORY}/agent.env <<'ENV'`,
      ),
    ).toHaveLength(
      getCloudAiAgentEnvironment({ ...GCP, ...HOSTILE }).length - 1,
    );
    expect(
      heredocBody(
        startup,
        `cat > ${GCP_CLOUD_AI_AGENT_RUN_DIRECTORY}/key.js <<'KEYJS'`,
      ),
    ).toEqual(GCP_CLOUD_AI_AGENT_KEY_READER.split("\n"));
    for (const delimiter of ["ENV", "KEYJS"]) {
      expect(
        startup.split("\n").filter((line: string): boolean => {
          return line === delimiter;
        }),
      ).toHaveLength(1);
    }

    expect(
      heredocBody(
        aws,
        `cat > ${AWS_CLOUD_AI_AGENT_TEMPLATE_FILE} <<'TEMPLATE'`,
      ),
    ).toHaveLength(1);
    expect(
      aws.split("\n").filter((line: string): boolean => {
        return line === "TEMPLATE";
      }),
    ).toHaveLength(1);
    expect(
      heredocBody(gcp, `cat > ${GCP_CLOUD_AI_AGENT_ENV_FILE} <<'ENV'`),
    ).toHaveLength(
      getCloudAiAgentEnvironment({ ...GCP, ...HOSTILE }).length - 1,
    );
    expect(
      gcp.split("\n").filter((line: string): boolean => {
        return line === "ENV";
      }),
    ).toHaveLength(1);
    expect(
      heredocBody(
        gcp,
        `cat > ${GCP_CLOUD_AI_AGENT_KEY_FILE} <<'${GCP_CLOUD_AI_AGENT_KEY_FILE_END}'`,
      ),
    ).toEqual([HOSTILE.agentKey]);
    expect(
      gcp.split("\n").filter((line: string): boolean => {
        return line === GCP_CLOUD_AI_AGENT_KEY_FILE_END;
      }),
    ).toHaveLength(1);
  });

  test("every command ends by saying the agent is starting and connects on its own", () => {
    expect(CLOUD_AI_AGENT_STARTED_MESSAGE).toBe(
      "The Cloud AI agent is starting. It connects to OneUptime on its own, so there is nothing to paste back.",
    );

    for (const options of ALL_COMMANDS) {
      const shell: ShellRun = run(getCloudAiAgentSetupCommand(options));

      expect(shell.output[shell.output.length - 1]).toBe(
        CLOUD_AI_AGENT_STARTED_MESSAGE,
      );
    }
  });
});
