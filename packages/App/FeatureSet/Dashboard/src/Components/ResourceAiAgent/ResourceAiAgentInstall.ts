import AiResourceType, {
  AI_RESOURCE_TYPE_INFO,
  ALL_AI_RESOURCE_TYPES,
  AiResourceTypeInfo,
  doFixesNeedASecondOptIn,
  isCloudAiResourceType,
  isReadOnlyAiResourceType,
} from "Common/Types/ResourceAiAgent/AiResourceType";
import {
  RESOURCE_AI_AGENT_DEFAULT_HEALTH_PORT,
  RESOURCE_AI_AGENT_RESOURCE_NAME_ENV,
  RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV,
  RESOURCE_AI_ALLOW_WRITES_ENV,
  RESOURCE_AI_OPENSTACK_WRITE_CREDENTIAL_ID_ENV,
  RESOURCE_AI_OPENSTACK_WRITE_CREDENTIAL_SECRET_ENV,
  RESOURCE_AI_WRITE_TARGETS_ENV,
  RESOURCE_AI_XO_READ_TOKEN_ENV,
  RESOURCE_AI_XO_WRITE_TOKEN_ENV,
} from "Common/Types/ResourceAiAgent/ResourceAiAccess";
import {
  getResourceAiAgentImageMoveCommand,
  getResourceAiAgentImage,
  getResourceAiAgentImageTagEnvAssignment,
  joinCommandLines,
} from "Common/Types/AI/ResourceAiAgentImage";
import {
  AGENT_AI_FIXES_SETTING_VALUES,
  AI_FIXES_ENV,
  AI_INVESTIGATION_ENV,
} from "Common/Types/AI/AgentAiSettings";
import {
  translatableTerm,
  TranslatableTerm,
  translateTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import { AgentAiSettingsChoice } from "../AiAccess/AiAccessModes";
import { getInstallScriptDownloadCommand } from "../SetupGuide/AgentInstallCommands";
import { SETUP_GUIDE_URL_PLACEHOLDER } from "../SetupGuide/SetupGuide";
import { InstallScriptName } from "Common/Types/InstallScripts/InstallScripts";
import {
  AgentAiSettingsInstructions,
  areFixesOn,
} from "../AiAccess/AgentAiSettingsInstructions";

/*
 * How to install a resource's AI agent, and how to give it write access,
 * as the resource's AI agent page shows it: one more service in the
 * resource's collector docker-compose.yml — the same service the
 * collector's own compose file ships (agents/<Resource>Agent), named
 * oneuptime-<alias>-ai-agent and reading the collector's .env, so it has
 * ONEUPTIME_URL, the key and the resource's name already — the variables
 * it reads, and the write switch.
 *
 * The snippet passes every variable the collector's shipped service
 * passes. Compose hands a container only the variables its service lists
 * (the .env merely fills in their values), so a variable left out here is
 * a setting the operator made in .env that silently never reaches the
 * agent: its protected targets, its own credentials, the database's TLS.
 *
 * Every name here comes from the shared contract (Common/Types/
 * ResourceAiAgent) or the collectors' compose files: the image, the
 * resource-type and write variables, each type's agent alias and identity
 * variables — the suites pin the instructions to them and to the
 * collectors' compose files, both ways, so the page can never tell an
 * operator to set a variable the agent does not read, nor drop one it does.
 *
 * Import-clean on purpose (Common types only), so the suites read it
 * without a browser.
 */

/*
 * The image every command here starts is the release this OneUptime runs
 * (Common/Types/AI/ResourceAiAgentImage, #13276): each
 * function takes the server's version (APP_VERSION), and names the newest
 * release only without one, as a development build does.
 */

/*
 * The targets OneUptime AI must never change, on top of the agent's own
 * (the agent's Config reads it; every collector's compose file passes it).
 */
export const RESOURCE_AI_PROTECTED_TARGETS_ENV: string =
  "ONEUPTIME_AI_PROTECTED_TARGETS";

// The agent's log level (debug, info, warn or error), as every collector's compose file passes it.
export const RESOURCE_AI_AGENT_LOG_LEVEL_ENV: string = "LOG_LEVEL";

/*
 * The compose service (and, where the collector names its containers, the
 * container) the agent runs as: oneuptime-docker-ai-agent,
 * oneuptime-proxmox-ai-agent, … — the collectors' own convention.
 */
export function getResourceAiAgentServiceName(
  resourceType: AiResourceType,
): string {
  return `oneuptime-${AI_RESOURCE_TYPE_INFO[resourceType].agentAlias}-ai-agent`;
}

// One variable the agent reads, as the install instructions list it.
export interface ResourceAiAgentInstallVariable {
  name: string;
  // The value the snippet sets, or where it comes from.
  value: string;
  description: string;
}

export interface ResourceAiAgentInstall {
  // Where the snippet goes, in a sentence.
  whereText: string;
  // The docker-compose.yml snippet (YAML).
  composeSnippet: string;
  // The command that starts the agent once the snippet is in place.
  startCommand: string;
  /*
   * The agent's own installer, where it has one (the Host AI agent): the
   * script from the reader's OneUptime, which writes both files and starts
   * the agent. Null for an agent its collector's installer starts. Where
   * there is one, the page offers it first, and the snippet below folded
   * away as the way to do it by hand.
   */
  installerCommand: string | null;
  /*
   * Under the installer: what it asks for, with the answers this page knows
   * (this OneUptime's URL, the resource's name). Null without an installer.
   */
  installerAsks: ResourceAiAgentInstallerAsks | null;
  /*
   * Under that, whole sentences in the reader's language: what the
   * installer needs besides. Empty without an installer.
   */
  installerNotes: Array<string>;
  // The variables the agent reads, the resource's own first.
  variables: Array<ResourceAiAgentInstallVariable>;
  // What the resource needs besides the snippet (a keyring, a token role).
  prerequisites: Array<string>;
}

/*
 * A variable the agent reads from the collector's .env (or, for a value
 * that is not the operator's to choose, a literal the service sets).
 */
interface ConnectionVariable {
  name: string;
  // How the snippet passes it: `${NAME}`, `${NAME:-default}` or a literal.
  composeValue: string;
  description: string;
}

interface InstallSpec {
  /*
   * The collector's install directory, where its docker-compose.yml is —
   * null where no installer creates one: the Docker and Podman agents'
   * install.sh start plain containers, and their docker-compose.yml lives
   * wherever the operator saved it, so the page never tells anyone to cd
   * into a directory that is not there.
   */
  directory: string | null;
  // The collector the agent is added beside, as the operator knows it.
  collectorName: string;
  // True when the collector's own docker-compose.yml ships the agent.
  collectorShipsAgent: boolean;
  // The CLI that runs its containers.
  runtime: "docker" | "podman";
  // False where one machine runs several copies (one per database).
  hasContainerName: boolean;
  // The key variable the collector's .env already holds, and how it is passed.
  keyVariable: string;
  keyComposeValue: string;
  user: string;
  // Service lines after `tmpfs` (volumes, privileges), pre-indented.
  extraServiceLines: Array<string>;
  /*
   * Variables besides the identity, the key and the three switches: every
   * other one the collector's shipped agent service passes, with the same
   * value.
   */
  connectionVariables: Array<ConnectionVariable>;
  prerequisites: Array<string>;
  // The agent's own installer, served by every OneUptime; null when it has none.
  installScript: InstallScriptName | null;
  /*
   * What the installer needs besides what it asks for, under its command:
   * translation keys. Only for a type with an installer.
   */
  installerNotes?: Array<string> | undefined;
  // What ONEUPTIME_AI_WRITE_TARGETS names for this type, and an example.
  writeTargetNoun: string | null;
  writeTargetsExample: string | null;
  // What ONEUPTIME_AI_PROTECTED_TARGETS names for this type, and what the agent protects on its own.
  protectedTargetsDescription: string;
  // What write access lets the agent do, and what bounds it.
  writeDisclosure: string;
  // True: no collector compose to add to — the snippet is the whole file.
  isStandalone: boolean;
}

/*
 * The resources whose agent is installed beside their collector, with the
 * docker-compose snippet below: every type but the cloud accounts, whose
 * Cloud AI agent is set up in their cloud with one command
 * (Components/Cloud/CloudAiAgentSetup).
 */
export type ComposeInstalledAiResourceType = Exclude<
  AiResourceType,
  | AiResourceType.AwsAccount
  | AiResourceType.AzureSubscription
  | AiResourceType.GoogleCloudProject
>;

export const COMPOSE_INSTALLED_AI_RESOURCE_TYPES: ReadonlyArray<ComposeInstalledAiResourceType> =
  ALL_AI_RESOURCE_TYPES.filter(
    (type: AiResourceType): type is ComposeInstalledAiResourceType => {
      return !isCloudAiResourceType(type);
    },
  );

// Whether a type's agent is installed with the compose snippet.
export function isComposeInstalledAiResourceType(
  type: AiResourceType,
): type is ComposeInstalledAiResourceType {
  return !isCloudAiResourceType(type);
}

const INSTALL_SPECS: Readonly<
  Record<ComposeInstalledAiResourceType, InstallSpec>
> = {
  [AiResourceType.DockerHost]: {
    directory: null,
    collectorName: translationKey("Docker agent"),
    collectorShipsAgent: true,
    runtime: "docker",
    hasContainerName: true,
    keyVariable: "ONEUPTIME_INGESTION_KEY",
    keyComposeValue: "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_SERVICE_TOKEN:-}}",
    user: "0:0",
    extraServiceLines: [
      "    volumes:",
      "      - /var/run/docker.sock:/var/run/docker.sock:ro",
    ],
    connectionVariables: [
      {
        name: "DOCKER_API_VERSION",
        composeValue: "${DOCKER_API_VERSION:-}",
        description:
          "Optional: the Docker Engine API version the agent's docker CLI speaks. Empty lets it negotiate with the engine.",
      },
    ],
    prerequisites: [
      translationKey(
        "Started the collector with a plain docker run? Start the agent beside it with docker run too, passing this service's settings as -e flags — the Docker agent's docs have the command, under AI agent.",
      ),
    ],
    writeTargetNoun: translationKey("container names"),
    writeTargetsExample: "web-*,api-*",
    protectedTargetsDescription: translationKey(
      "Optional: comma-separated container names (* matches any run of characters) OneUptime AI must never change, on top of the agent itself and the collector.",
    ),
    writeDisclosure: translationKey(
      "Write access lets the agent restart, start, stop, kill, pause and update (memory, CPU, restart policy) containers through the Docker socket — which is root on this host, so the command policy, the write switch and the write targets are the only limits. OneUptime still holds the line: it never runs exec, run, rm or prune, never changes the agent itself or the collector beside it, and with ONEUPTIME_AI_WRITE_TARGETS set only touches the containers it names.",
    ),
    installScript: null,
    isStandalone: false,
  },
  [AiResourceType.PodmanHost]: {
    directory: null,
    collectorName: translationKey("Podman agent"),
    collectorShipsAgent: true,
    runtime: "podman",
    hasContainerName: true,
    keyVariable: "ONEUPTIME_INGESTION_KEY",
    keyComposeValue: "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_SERVICE_TOKEN:-}}",
    user: "0:0",
    extraServiceLines: [
      "    volumes:",
      "      - /run/podman/podman.sock:/run/podman/podman.sock:ro",
    ],
    connectionVariables: [
      {
        name: "DOCKER_API_VERSION",
        composeValue: "${DOCKER_API_VERSION:-}",
        description:
          "Optional: the Docker API version the agent speaks to Podman's socket. Empty lets it negotiate (Podman 4 speaks 1.41).",
      },
    ],
    prerequisites: [
      translationKey(
        "Started the collector with a plain podman run? Start the agent beside it with podman run too, passing this service's settings as -e flags — the Podman agent's docs have the command, under AI agent.",
      ),
      translationKey(
        "The Podman API socket must be on: sudo systemctl enable --now podman.socket.",
      ),
    ],
    writeTargetNoun: translationKey("container names"),
    writeTargetsExample: "web-*,api-*",
    protectedTargetsDescription: translationKey(
      "Optional: comma-separated container names (* matches any run of characters) OneUptime AI must never change, on top of the agent itself and the collector.",
    ),
    writeDisclosure: translationKey(
      "Write access lets the agent restart, start, stop, kill, pause and update (memory, CPU, restart policy) containers through the Podman socket — for rootful Podman that is root on this host, so the command policy, the write switch and the write targets are the only limits. OneUptime still holds the line: it never runs exec, run, rm or prune, never changes the agent itself or the collector beside it, and with ONEUPTIME_AI_WRITE_TARGETS set only touches the containers it names.",
    ),
    installScript: null,
    isStandalone: false,
  },
  [AiResourceType.DockerSwarmCluster]: {
    directory: "/opt/oneuptime-docker-swarm-agent",
    collectorName: translationKey("Docker Swarm agent"),
    collectorShipsAgent: true,
    runtime: "docker",
    hasContainerName: true,
    keyVariable: "ONEUPTIME_INGESTION_KEY",
    keyComposeValue: "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_SERVICE_TOKEN:-}}",
    user: "0:0",
    extraServiceLines: [
      "    volumes:",
      "      - /var/run/docker.sock:/var/run/docker.sock:ro",
    ],
    connectionVariables: [
      {
        name: "DOCKER_API_VERSION",
        composeValue: "${DOCKER_API_VERSION:-}",
        description:
          "Optional: the Docker Engine API version the agent's docker CLI speaks. Empty lets it negotiate with the engine.",
      },
    ],
    prerequisites: [
      translationKey(
        "Run it on a manager node: services, tasks and nodes can only be read (and fixed) there.",
      ),
    ],
    writeTargetNoun: translationKey("service and node names"),
    writeTargetsExample: "web_*,api_*",
    protectedTargetsDescription: translationKey(
      "Optional: comma-separated service and node names (* matches any run of characters) OneUptime AI must never change, on top of the agent itself and the OneUptime collectors.",
    ),
    writeDisclosure: translationKey(
      "Write access lets the agent force-update (restart), roll back, scale and update services and change a node's availability through a manager's Docker socket — root on that node, so the command policy, the write switch and the write targets are the only limits. OneUptime still holds the line: it never creates or removes services or stacks, never touches secrets or configs, draining a node always waits for a person, and with ONEUPTIME_AI_WRITE_TARGETS set it only touches the services and nodes it names.",
    ),
    installScript: null,
    isStandalone: false,
  },
  [AiResourceType.ProxmoxCluster]: {
    directory: "/opt/oneuptime-proxmox-agent",
    collectorName: translationKey("Proxmox agent"),
    collectorShipsAgent: true,
    runtime: "docker",
    hasContainerName: true,
    keyVariable: "ONEUPTIME_INGESTION_KEY",
    keyComposeValue:
      "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}}",
    user: "1000:1000",
    extraServiceLines: [],
    connectionVariables: [
      {
        name: "PVE_HOST",
        composeValue: "${PVE_HOST:-}",
        // A key: the extractor skips a plain description with a URL in it.
        description: translationKey(
          "Any node of the cluster; the agent calls https://PVE_HOST:8006/api2/json.",
        ),
      },
      {
        name: "PVE_NODES",
        composeValue: "${PVE_NODES:-}",
        description:
          "Optional: every node's own address, comma-separated in square brackets, such as [192.168.1.10,192.168.1.11]. When PVE_HOST's API cannot be reached, the agent calls the next node in the list whose API answers, and keeps using it.",
      },
      {
        name: "PVE_PORT",
        composeValue: "${PVE_PORT:-}",
        description:
          "Optional: the API port when PVE_HOST names none (8006 by default).",
      },
      {
        name: "PVE_VERIFY_SSL",
        composeValue: "${PVE_VERIFY_SSL:-false}",
        description:
          "true verifies the API's certificate (Proxmox VE ships a self-signed one).",
      },
      {
        name: "PVE_CA_FILE",
        composeValue: "${PVE_CA_FILE:-}",
        description:
          "Optional: the cluster's CA certificate (pve-root-ca.pem), mounted into the container, to verify the API's certificate against. Setting it turns verification on.",
      },
      {
        name: "PVE_API_TOKEN_ID",
        composeValue: "${PVE_API_TOKEN_ID:-}",
        description:
          "The collector's API token (user@realm!tokenname), which the agent uses unless ONEUPTIME_AI_PVE_API_TOKEN_ID is set. The collector's PVEAuditor token keeps it read-only.",
      },
      {
        name: "PVE_API_TOKEN_SECRET",
        composeValue: "${PVE_API_TOKEN_SECRET:-}",
        description: "That token's secret.",
      },
      {
        name: "ONEUPTIME_AI_PVE_API_TOKEN_ID",
        composeValue: "${ONEUPTIME_AI_PVE_API_TOKEN_ID:-}",
        description:
          "Optional: a token of the agent's own (user@realm!tokenname), used instead of PVE_API_TOKEN_ID when set — the one whose role allows fixes.",
      },
      {
        name: "ONEUPTIME_AI_PVE_API_TOKEN_SECRET",
        composeValue: "${ONEUPTIME_AI_PVE_API_TOKEN_SECRET:-}",
        description: "That token's secret. Set both or neither.",
      },
    ],
    prerequisites: [
      translationKey(
        "The token's Proxmox permissions are the hard limit: the collector's PVEAuditor token lets AI read and nothing else. Fixes need a token of the agent's own whose role may power guests (for example PVEVMUser on /vms), set as ONEUPTIME_AI_PVE_API_TOKEN_ID and ONEUPTIME_AI_PVE_API_TOKEN_SECRET — see the Proxmox agent's README.",
      ),
      translationKey(
        "The agent protects no guest of its own accord: if it runs in a VM or container of this cluster, put that guest's VMID in ONEUPTIME_AI_PROTECTED_TARGETS.",
      ),
    ],
    writeTargetNoun: translationKey("guest ids (VMIDs)"),
    writeTargetsExample: "100,101",
    protectedTargetsDescription: translationKey(
      "Optional: comma-separated guest ids (VMIDs) and node services (pve1/pveproxy) OneUptime AI must never change. The agent protects no guest on its own: put the VMID of the guest it runs in here, if it runs on this cluster.",
    ),
    writeDisclosure: translationKey(
      "Write access lets the agent start, resume, reboot, shut down, stop, suspend and reset guests and restart node services through the Proxmox VE API — as far as its API token's role allows, which is the hard limit. OneUptime still holds the line: it never changes configuration, deletes anything, touches snapshots or /access, migrating a guest always waits for a person, and with ONEUPTIME_AI_WRITE_TARGETS set it only touches the guests it names.",
    ),
    installScript: null,
    isStandalone: false,
  },
  [AiResourceType.VMwareVCenter]: {
    directory: "/opt/oneuptime-vmware-agent",
    collectorName: translationKey("VMware agent"),
    collectorShipsAgent: true,
    runtime: "docker",
    hasContainerName: true,
    keyVariable: "ONEUPTIME_INGESTION_KEY",
    keyComposeValue:
      "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}}",
    user: "1000:1000",
    extraServiceLines: [],
    connectionVariables: [
      {
        name: "VCENTER_ENDPOINT",
        composeValue: "${VCENTER_ENDPOINT}",
        description: "The vCenter address the agent's govc connects to.",
      },
      {
        name: "VCENTER_USERNAME",
        composeValue: "${VCENTER_USERNAME}",
        description:
          "The collector's vSphere user, which the agent uses unless ONEUPTIME_AI_VCENTER_USERNAME is set. The collector's Read-Only user keeps it read-only.",
      },
      {
        name: "VCENTER_PASSWORD",
        composeValue: "${VCENTER_PASSWORD}",
        description: "That user's password.",
      },
      {
        name: "ONEUPTIME_AI_VCENTER_USERNAME",
        composeValue: "${ONEUPTIME_AI_VCENTER_USERNAME:-}",
        description:
          "Optional: a vSphere user of the agent's own, used instead of VCENTER_USERNAME when set — one whose role allows the fixes.",
      },
      {
        name: "ONEUPTIME_AI_VCENTER_PASSWORD",
        composeValue: "${ONEUPTIME_AI_VCENTER_PASSWORD:-}",
        description: "That user's password. Set both or neither.",
      },
      {
        name: "VCENTER_INSECURE_SKIP_VERIFY",
        composeValue: "${VCENTER_INSECURE_SKIP_VERIFY:-false}",
        description: "true accepts vCenter's self-signed certificate.",
      },
      {
        name: "VCENTER_CA_FILE",
        composeValue: "${VCENTER_CA_FILE:-}",
        description:
          "Optional: a PEM file with the CA that signed vCenter's certificate, mounted into the container, to verify it against.",
      },
      {
        name: "GOVC_DATACENTER",
        composeValue: "${GOVC_DATACENTER:-}",
        description:
          "Optional: the datacenter commands use when they name none; set it when this vCenter has more than one.",
      },
    ],
    prerequisites: [
      translationKey(
        "The vSphere role is the hard limit: the collector's Read-Only user lets AI read and nothing else. Fixes need a user of the agent's own whose role may power VMs on and off, set as ONEUPTIME_AI_VCENTER_USERNAME and ONEUPTIME_AI_VCENTER_PASSWORD — see the VMware agent's README.",
      ),
    ],
    writeTargetNoun: translationKey("VM and host names or inventory paths"),
    writeTargetsExample: "web-*,/dc1/vm/api-01",
    protectedTargetsDescription: translationKey(
      "Optional: comma-separated VM and host names (* matches any run of characters) OneUptime AI must never change, on top of the VM named after VCENTER_ENDPOINT's host. Put the vCenter appliance's VM here when VCENTER_ENDPOINT is an IP address or the VM is named otherwise: the agent knows the appliance by that name only.",
    ),
    writeDisclosure: translationKey(
      "Write access lets the agent power VMs on, off, reset, suspend and reboot them and take hosts out of maintenance mode — as far as its vSphere role allows, which is the hard limit. OneUptime still holds the line: it never destroys, creates, reconfigures or snapshots a VM, migrating a VM or entering maintenance mode always waits for a person, and with ONEUPTIME_AI_WRITE_TARGETS set it only touches the VMs and hosts it names.",
    ),
    installScript: null,
    isStandalone: false,
  },
  [AiResourceType.CephCluster]: {
    directory: "/opt/oneuptime-ceph-agent",
    collectorName: translationKey("Ceph agent"),
    collectorShipsAgent: true,
    runtime: "docker",
    hasContainerName: true,
    keyVariable: "ONEUPTIME_INGESTION_KEY",
    keyComposeValue:
      "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}}",
    user: "1000:1000",
    extraServiceLines: [
      "    volumes:",
      "      # ceph.conf and the keyring of the agent's own client",
      "      - ./ceph:/etc/ceph:ro",
    ],
    connectionVariables: [
      {
        name: "CEPH_CLIENT_ID",
        composeValue: "${CEPH_CLIENT_ID:-oneuptime-ai}",
        description:
          'The Ceph client the agent connects as, without "client.". Its keyring is ./ceph/ceph.client.<CEPH_CLIENT_ID>.keyring.',
      },
    ],
    prerequisites: [
      translationKey(
        'Give the agent its own client, never the admin keyring: ceph auth get-or-create client.oneuptime-ai mon "allow r" mgr "allow r" osd "allow r" -o ceph/ceph.client.oneuptime-ai.keyring — read-only caps keep it read-only whatever else is set. Put it and a minimal ceph.conf (ceph config generate-minimal-conf > ceph/ceph.conf) in ./ceph next to docker-compose.yml, owned by UID 1000 with mode 600.',
      ),
      translationKey(
        "The container must reach the monitors (ports 3300 and 6789) and the mgr and OSD daemons (6800-7300).",
      ),
    ],
    writeTargetNoun: translationKey("OSDs, daemons and PGs"),
    writeTargetsExample: "osd.*",
    protectedTargetsDescription: translationKey(
      "Optional: comma-separated OSDs, pools, daemons and PGs (for example osd.3) OneUptime AI must never change. The agent protects nothing of its own accord: this is the whole list.",
    ),
    writeDisclosure: translationKey(
      "Write access lets the agent mark OSDs in, out and down, set and unset cluster flags, reweight OSDs, scrub and repair PGs, fail over the mgr and restart, stop and start daemons — as far as its keyring's caps allow, which are the hard limit. OneUptime still holds the line: it never purges or destroys an OSD, never deletes or reconfigures a pool, never touches auth or config-key, pausing client I/O always waits for a person, and with ONEUPTIME_AI_WRITE_TARGETS set it only touches the targets it names.",
    ),
    installScript: null,
    isStandalone: false,
  },
  [AiResourceType.OpenStackCloud]: {
    directory: "/opt/oneuptime-openstack-agent",
    collectorName: translationKey("OpenStack agent"),
    collectorShipsAgent: true,
    runtime: "docker",
    hasContainerName: true,
    keyVariable: "ONEUPTIME_INGESTION_KEY",
    keyComposeValue:
      "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}}",
    user: "${OPENSTACK_EXPORTER_USER:-65532:65532}",
    extraServiceLines: [
      '    profiles: ["openstack-ai-agent"]',
      "    volumes:",
      "      # The credential the exporter reads, and the cloud's CA if it has one",
      "      - ${OPENSTACK_AI_CLOUDS_FILE:-./clouds.yaml}:/etc/openstack/clouds.yaml:ro",
      "      - ${OPENSTACK_CA_FILE:-/dev/null}:/etc/openstack/ca.pem:ro",
    ],
    connectionVariables: [
      {
        name: "OPENSTACK_EXPORTER_CLOUDS",
        composeValue: "${OPENSTACK_EXPORTER_CLOUDS:-[RegionOne]}",
        description:
          "The entries of clouds.yaml the exporter reads: the agent uses the first one the file holds.",
      },
      {
        name: "OPENSTACK_AUTH_URL",
        composeValue: "${OPENSTACK_AUTH_URL:-}",
        description:
          "The Keystone a credential of the agent's own logs in to. clouds.yaml says its own.",
      },
      {
        name: "ONEUPTIME_AI_OPENSTACK_CLOUD",
        composeValue: "${ONEUPTIME_AI_OPENSTACK_CLOUD:-}",
        description: "Optional: another entry of clouds.yaml than the first.",
      },
      {
        name: "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
        composeValue: "${ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID:-}",
        description:
          "Optional: an application credential of the agent's own, used instead of the one in clouds.yaml when set.",
      },
      {
        name: "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
        composeValue:
          "${ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET:-}",
        description: "That credential's secret. Set both or neither.",
      },
      {
        name: "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
        composeValue:
          "${ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID:-}",
        description:
          "Only for fixes: a second application credential, used for changes and nothing else. Without it the agent stays read-only, whatever else is set. It may not be the credential it reads with.",
      },
      {
        name: "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
        composeValue:
          "${ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET:-}",
        description: "That credential's secret. Set both or neither.",
      },
      {
        name: "ONEUPTIME_AI_OPENSTACK_REGION",
        composeValue: "${ONEUPTIME_AI_OPENSTACK_REGION:-}",
        description:
          "Optional: the region a command reads when it names none. clouds.yaml says it unless this does.",
      },
      {
        name: "ONEUPTIME_AI_OPENSTACK_INTERFACE",
        composeValue: "${ONEUPTIME_AI_OPENSTACK_INTERFACE:-}",
        description:
          "Optional: which endpoints to use: public, internal or admin. clouds.yaml says it unless this does, and public otherwise.",
      },
      {
        name: "ONEUPTIME_AI_OPENSTACK_CA_FILE",
        composeValue: "${ONEUPTIME_AI_OPENSTACK_CA_FILE:-}",
        description:
          "Optional: the cloud's certificate authority, mounted into the container. clouds.yaml names it unless this does.",
      },
    ],
    prerequisites: [
      translationKey(
        "The credentials' roles and access rules are the hard limit. A read credential at the access levels the OpenStack agent's README recommends can read and nothing else. One made before this agent existed may not list every read the agent makes: make a new one from the rules the agent ships, or the agent says which read was refused. Fixes need a second credential: the same README says how to make it with the least it needs, on each way of deploying a cloud.",
      ),
      translationKey(
        "Installed the agent without Docker? This one still runs in a container: it needs Docker on some machine with a route to Keystone and to each service's endpoint, and clouds.yaml next to its docker-compose.yml.",
      ),
    ],
    writeTargetNoun: translationKey("projects, hosts or instances"),
    writeTargetsExample:
      "project:9aee824cac87464292adffc328de1662,host:compute-*",
    protectedTargetsDescription: translationKey(
      "What OneUptime AI never changes, whatever else is set and whoever approves it: project:ID, host:NAME or instance:ID, separated by commas, each of which may hold a *. Put the instance this agent runs on here, if it runs on this cloud.",
    ),
    writeDisclosure: translationKey(
      "Write access lets the agent start, reboot and migrate instances, evacuate those of a dead hypervisor, and enable or disable compute services and network agents, through a second credential you give it. OneUptime still holds the line: nothing it runs deletes anything or touches Keystone, quotas or security groups, and an evacuation always asks a person.",
    ),
    installScript: null,
    isStandalone: false,
  },
  /*
   * The XCP-ng Agent's docker-compose.yml ships the AI agent under the
   * xcp-ng-ai-agent profile, which its install.sh turns on when it is given
   * a read token: it reads Xen Orchestra where the collector does, trusting
   * the collector's xo-ca.pem, with tokens of its own.
   */
  [AiResourceType.XcpNgPool]: {
    directory: "/opt/oneuptime-xcp-ng-agent",
    collectorName: translationKey("XCP-ng agent"),
    collectorShipsAgent: true,
    runtime: "docker",
    hasContainerName: true,
    keyVariable: "ONEUPTIME_INGESTION_KEY",
    keyComposeValue:
      "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}}",
    user: "1000:1000",
    extraServiceLines: [
      '    profiles: ["xcp-ng-ai-agent"]',
      "    cap_drop:",
      "      - ALL",
      "    security_opt:",
      "      - no-new-privileges:true",
      "    volumes:",
      "      # The certificates the collector trusts for Xen Orchestra, never created",
      "      - type: bind",
      "        source: ./xo-ca.pem",
      "        target: /etc/oneuptime/xo-ca.pem",
      "        read_only: true",
      "        bind:",
      "          create_host_path: false",
    ],
    connectionVariables: [
      {
        name: "XO_SCHEME",
        composeValue: "${XO_SCHEME:-https}",
        description:
          "Xen Orchestra's scheme, as the collector reads it. The agent reads https only: over http it runs nothing.",
      },
      {
        name: "XO_ADDRESS",
        composeValue: "${XO_ADDRESS}",
        description: "Xen Orchestra's host:port, as the collector reads it.",
      },
      {
        name: "XO_TLS_SERVER_NAME",
        composeValue: "${XO_TLS_SERVER_NAME:-}",
        description:
          "Optional: the name Xen Orchestra's certificate is checked against when XO_ADDRESS is an address the certificate does not list. The XCP-ng agent's install.sh fills it.",
      },
      {
        name: RESOURCE_AI_XO_READ_TOKEN_ENV,
        composeValue: `\${${RESOURCE_AI_XO_READ_TOKEN_ENV}:-}`,
        description:
          "A token of a Xen Orchestra user holding a copy of the built-in Read only role and nothing else. Every read uses it, and the agent runs nothing until Xen Orchestra says the token can only read.",
      },
      {
        name: RESOURCE_AI_XO_WRITE_TOKEN_ENV,
        composeValue: `\${${RESOURCE_AI_XO_WRITE_TOKEN_ENV}:-}`,
        description:
          "Only for fixes: a token of another user, whose role allows the fixes the XCP-ng agent's README lists. Without it the agent stays read-only, whatever else is set. It may not be the read token.",
      },
    ],
    prerequisites: [
      translationKey(
        "The tokens' Xen Orchestra roles are the hard limit: a user holding a copy of the built-in Read only role lets AI read and nothing else, and the agent refuses an administrator's token. Fixes need a token of another user, whose role allows them. The XCP-ng agent's README says how to make both.",
      ),
      translationKey(
        "One agent serves one pool: set XCP_NG_POOL_ID to this pool's UUID when its Xen Orchestra manages several. The agent trusts the xo-ca.pem the collector trusts, and reads Xen Orchestra over https only.",
      ),
      translationKey(
        "The agent protects no VM of its own accord: put the UUIDs of the VM it runs in, and of Xen Orchestra's own VM, in ONEUPTIME_AI_PROTECTED_TARGETS.",
      ),
    ],
    writeTargetNoun: translationKey(
      "VM, host, PBD and schedule UUIDs (vm/<uuid>, host/<uuid>, …)",
    ),
    writeTargetsExample: "vm/613f541c-4bed-fc77-7ca8-2db6b68f079c,host/*",
    protectedTargetsDescription: translationKey(
      "What OneUptime AI never changes, whatever else is set and whoever approves it: vm/<uuid>, host/<uuid>, pbd/<uuid> or schedule/<uuid> (or a bare UUID), separated by commas, each of which may hold a *. The agent protects nothing of its own accord: put the UUIDs of the VM it runs in, and of Xen Orchestra's own VM, here.",
    ),
    writeDisclosure: translationKey(
      "Write access lets the agent start, resume, unpause, reboot, shut down, suspend, pause, snapshot and migrate VMs, plug a storage repository's PBD, run a backup schedule, enable a host and restart a host's toolstack, through Xen Orchestra's REST API with a second token you give it — as far as that token's role allows, which is the hard limit. OneUptime still holds the line: it never edits, deletes, reverts or clones anything, never acts on a pool or a storage repository, migrating a VM and restarting a toolstack always wait for a person, and with ONEUPTIME_AI_WRITE_TARGETS set it only touches what it names.",
    ),
    installScript: null,
    isStandalone: false,
  },
  [AiResourceType.DatabaseServer]: {
    directory: "/opt/oneuptime-database-agent",
    collectorName: translationKey("database agent"),
    collectorShipsAgent: true,
    runtime: "docker",
    hasContainerName: false,
    keyVariable: "ONEUPTIME_INGESTION_KEY",
    keyComposeValue:
      "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}}",
    user: "1000:1000",
    extraServiceLines: [
      "    extra_hosts:",
      '      - "host.docker.internal:host-gateway"',
    ],
    connectionVariables: [
      {
        name: "DATABASE_SYSTEM",
        composeValue: "${DATABASE_SYSTEM}",
        description: "The database engine (postgresql, mysql, redis, …).",
      },
      {
        name: "DATABASE_SERVER_ADDRESS",
        composeValue: "${DATABASE_SERVER_ADDRESS}",
        description:
          "The host name the collector reports for this database; the agent reports it too.",
      },
      {
        name: "DATABASE_SERVER_PORT",
        composeValue: "${DATABASE_SERVER_PORT}",
        description: "The port the collector reports for this database.",
      },
      {
        name: "DATABASE_ENDPOINT",
        composeValue: "${DATABASE_ENDPOINT}",
        description: "host:port the agent connects to.",
      },
      {
        name: "DATABASE_ENDPOINT_HOST",
        composeValue: "${DATABASE_ENDPOINT_HOST:-}",
        description:
          "The same host on its own (install.sh writes it); used when DATABASE_ENDPOINT is empty.",
      },
      {
        name: "DATABASE_ENDPOINT_PORT",
        composeValue: "${DATABASE_ENDPOINT_PORT:-}",
        description: "The same port on its own.",
      },
      {
        name: "DATABASE_USERNAME",
        composeValue: "${DATABASE_USERNAME:-}",
        description:
          "The collector's monitoring login, which the agent uses unless ONEUPTIME_AI_DATABASE_USERNAME is set. It keeps the agent read-only.",
      },
      {
        name: "DATABASE_PASSWORD",
        composeValue: "${DATABASE_PASSWORD:-}",
        description: "That login's password.",
      },
      {
        name: "DATABASE_TLS_INSECURE",
        composeValue: "${DATABASE_TLS_INSECURE:-true}",
        description:
          "true (the default) connects without TLS; false turns TLS on, as for the collector.",
      },
      {
        name: "DATABASE_TLS_INSECURE_SKIP_VERIFY",
        composeValue: "${DATABASE_TLS_INSECURE_SKIP_VERIFY:-false}",
        description: "true accepts any certificate.",
      },
      {
        name: "ONEUPTIME_AI_DATABASE_USERNAME",
        composeValue: "${ONEUPTIME_AI_DATABASE_USERNAME:-}",
        description:
          "Optional: a login of the agent's own, used instead of DATABASE_USERNAME when set — one that may signal other sessions, which fixes need. Written as it is (no $$).",
      },
      {
        name: "ONEUPTIME_AI_DATABASE_PASSWORD",
        composeValue: "${ONEUPTIME_AI_DATABASE_PASSWORD:-}",
        description: "That login's password.",
      },
      {
        name: "ONEUPTIME_AI_DATABASE_NAME",
        composeValue: "${ONEUPTIME_AI_DATABASE_NAME:-}",
        description:
          "Optional: PostgreSQL's database to connect to (postgres by default), MongoDB's authentication database (admin by default).",
      },
      {
        name: "ONEUPTIME_AI_DATABASE_CA_FILE",
        composeValue: "${ONEUPTIME_AI_DATABASE_CA_FILE:-}",
        description:
          "Optional: a PEM CA bundle, mounted into the container, to verify the server's certificate against when DATABASE_TLS_INSECURE=false.",
      },
      /*
       * Data Observability through the agent (#11148), as the database
       * agent's docker-compose.yml passes it: off unless exactly "true".
       */
      {
        name: "ONEUPTIME_DATA_OBSERVABILITY",
        composeValue: "${ONEUPTIME_DATA_OBSERVABILITY:-}",
        description:
          "true lets the agent read the databases you connect through it in Data Observability, read-only. Anything else leaves it off.",
      },
      {
        name: "ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME",
        composeValue: "${ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME:-}",
        description:
          "Optional: the login that reads the catalog. Empty: the collector's. Written as it is (no $$).",
      },
      {
        name: "ONEUPTIME_DATA_OBSERVABILITY_DATABASE_PASSWORD",
        composeValue: "${ONEUPTIME_DATA_OBSERVABILITY_DATABASE_PASSWORD:-}",
        description: "That login's password.",
      },
      {
        name: "ONEUPTIME_DATA_OBSERVABILITY_CHECKS",
        composeValue: "${ONEUPTIME_DATA_OBSERVABILITY_CHECKS:-}",
        description: "false runs no check at all: the catalog alone.",
      },
      {
        name: "ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME",
        composeValue: "${ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME:-}",
        description:
          "Optional: the login that runs checks, which read rows. Empty: the catalog's.",
      },
      {
        name: "ONEUPTIME_DATA_OBSERVABILITY_CHECKS_PASSWORD",
        composeValue: "${ONEUPTIME_DATA_OBSERVABILITY_CHECKS_PASSWORD:-}",
        description: "That login's password.",
      },
      {
        name: "ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL",
        composeValue: "${ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL:-}",
        description:
          "true runs Custom SQL and Failing Rows checks, still read-only. Empty: off.",
      },
    ],
    prerequisites: [
      translationKey(
        "The login's grants are the hard limit: the collector's monitoring login lets AI read and nothing else. Cancelling a query or ending a session needs a login that may signal other sessions (for example pg_signal_backend on PostgreSQL, CONNECTION_ADMIN on MySQL) — give the agent its own as ONEUPTIME_AI_DATABASE_USERNAME and ONEUPTIME_AI_DATABASE_PASSWORD.",
      ),
    ],
    writeTargetNoun: null,
    writeTargetsExample: null,
    protectedTargetsDescription: translationKey(
      "Optional: comma-separated session:<id> globs fixes never touch. The agent never ends its own session either way.",
    ),
    writeDisclosure: translationKey(
      "Write access lets the agent cancel a running query and end one session at a time — as far as its login's grants allow, which are the hard limit. OneUptime still holds the line: it never runs free SQL, never changes a setting, schema, data, user or replication, and never ends its own session.",
    ),
    installScript: null,
    isStandalone: false,
  },
  [AiResourceType.Host]: {
    directory: "/opt/oneuptime-host-ai-agent",
    collectorName: translationKey("Host AI agent"),
    collectorShipsAgent: true,
    runtime: "docker",
    hasContainerName: true,
    keyVariable: "ONEUPTIME_INGESTION_KEY",
    keyComposeValue:
      "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}}",
    user: "0:0",
    extraServiceLines: [
      "    # The host's own tools run in its namespaces (nsenter).",
      "    privileged: true",
      "    pid: host",
      "    network_mode: host",
    ],
    connectionVariables: [
      {
        name: "ONEUPTIME_API_KEY",
        composeValue: "${ONEUPTIME_API_KEY:-}",
        description: "Optional: legacy alias for ONEUPTIME_INGESTION_KEY.",
      },
      {
        name: "ONEUPTIME_TELEMETRY_INGESTION_KEY",
        composeValue: "${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}",
        description: "Optional: legacy alias for ONEUPTIME_INGESTION_KEY.",
      },
      {
        name: "PORT",
        composeValue: "${PORT:-3877}",
        description:
          "The health server's port on the host's network (3877 by default).",
      },
      {
        name: "TINI_SUBREAPER",
        composeValue: "1",
        description:
          "With pid: host, tini is not pid 1: this registers it as a subreaper, so it still reaps what the agent's commands leave behind.",
      },
    ],
    // The snippet's own: the installer writes the .env itself.
    prerequisites: [
      translationKey(
        "Put ONEUPTIME_URL and ONEUPTIME_INGESTION_KEY (your project's telemetry ingestion key) in a .env next to the file.",
      ),
    ],
    // Either way the agent runs so; the snippet shows it in its own lines.
    installerNotes: [
      translationKey(
        "It runs privileged, as root, in the host's pid namespace: the host's own systemctl, journalctl and ps run through nsenter. Rootless Docker cannot do that.",
      ),
    ],
    writeTargetNoun: translationKey("systemd unit names"),
    writeTargetsExample: "nginx.service,app-*.service",
    protectedTargetsDescription: translationKey(
      "Optional: comma-separated systemd unit names (* matches any run of characters) OneUptime AI must never change, on top of the agent itself.",
    ),
    writeDisclosure: translationKey(
      "Write access lets the agent restart, start, reload, stop and reset systemd units, vacuum the journal and signal processes on this host — it runs privileged in the host's namespaces, so the command policy, the write switch and the write targets are the only limits. OneUptime still holds the line: it never enables, masks or edits a unit, never reboots or powers off, changes to protected units (sshd, systemd-*, dbus, networking, docker, …) and killing a process always wait for a person, and with ONEUPTIME_AI_WRITE_TARGETS set it only touches the units it names.",
    ),
    installScript: InstallScriptName.HostAiAgent,
    isStandalone: true,
  },
};

/*
 * A type's install spec. A cloud account's agent has none (it is set up
 * with its cloud's command), so asking for one is a mistake in the caller.
 */
function getInstallSpec(type: AiResourceType): InstallSpec {
  if (!isComposeInstalledAiResourceType(type)) {
    throw new Error(
      `The ${AI_RESOURCE_TYPE_INFO[type].agentDisplayName} is set up with its cloud's command, not installed beside a collector.`,
    );
  }

  return INSTALL_SPECS[type];
}

/*
 * One `KEY=value` entry of the snippet's environment list, quoted for YAML
 * when the value needs it, with docker compose's interpolation character
 * doubled so a literal value holding `$` is kept as it is.
 */
// An entry YAML reads as the same plain string, with no quoting needed.
const PLAIN_COMPOSE_ENTRY_REGEX: RegExp = /^[A-Za-z0-9_=.\-/:@,]+$/;

export function toComposeEnvironmentEntry(name: string, value: string): string {
  const literal: string = `${name}=${value.replace(/\$/g, "$$$$")}`;

  return PLAIN_COMPOSE_ENTRY_REGEX.test(literal)
    ? literal
    : JSON.stringify(literal);
}

/*
 * The identity entry of the agent's environment. With the resource's own
 * identity known it pins it, so the agent registers exactly this resource
 * whatever the .env says; without it it falls back to the collector's own
 * default (its docker-compose.yml's), which is what the collector reported
 * when nothing was set. A database server is pinned by its id, which
 * always wins over the endpoint variables.
 */
function getIdentityEntry(data: {
  resourceType: AiResourceType;
  resourceId: string;
  identity: string | null;
}): string {
  const info: AiResourceTypeInfo = AI_RESOURCE_TYPE_INFO[data.resourceType];

  if (data.resourceType === AiResourceType.DatabaseServer) {
    return toComposeEnvironmentEntry("DATABASE_SERVER_ID", data.resourceId);
  }

  const variable: string = info.identityEnvVars[0] || "";

  if (data.identity) {
    return toComposeEnvironmentEntry(variable, data.identity);
  }

  const fallback: string = info.defaultIdentityPlaceholders[0] || "";

  return `${variable}=\${${variable}:-${fallback}}`;
}

/*
 * Whether the snippet pins the agent to this very resource: by its id (a
 * database server) or by the name it reports, when that is known. Then the
 * .env's ONEUPTIME_AI_AGENT_RESOURCE_NAME is not passed, since it would
 * override the pin and move the agent to another resource; otherwise it is,
 * like the collector's own service passes it.
 */
function isIdentityPinned(data: {
  resourceType: AiResourceType;
  identity: string | null;
}): boolean {
  return (
    data.resourceType === AiResourceType.DatabaseServer ||
    Boolean(data.identity)
  );
}

// The docker-compose.yml snippet that adds (or, for a host, is) the agent.
export function getResourceAiAgentComposeSnippet(data: {
  resourceType: AiResourceType;
  resourceId: string;
  identity?: string | null | undefined;
  // The release this OneUptime runs (APP_VERSION): the image the agent runs.
  serverVersion?: unknown;
}): string {
  const info: AiResourceTypeInfo = AI_RESOURCE_TYPE_INFO[data.resourceType];
  const spec: InstallSpec = getInstallSpec(data.resourceType);
  const service: string = getResourceAiAgentServiceName(data.resourceType);

  const lines: Array<string> = ["services:"];

  if (!spec.isStandalone) {
    lines.push(
      `  # ... the ${spec.collectorName}'s services stay as they are ...`,
    );
  }

  lines.push(
    `  ${service}:`,
    `    image: ${getResourceAiAgentImage(data.serverVersion)}`,
  );

  if (spec.hasContainerName) {
    lines.push(`    container_name: ${service}`);
  }

  lines.push(
    `    user: "${spec.user}"`,
    "    read_only: true",
    "    tmpfs:",
    "      - /tmp",
    ...spec.extraServiceLines,
    "    environment:",
    "      - ONEUPTIME_URL=${ONEUPTIME_URL}",
    `      - ${spec.keyVariable}=${spec.keyComposeValue}`,
    `      - ${RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV}=${info.agentAlias}`,
    `      - ${getIdentityEntry({
      resourceType: data.resourceType,
      resourceId: data.resourceId,
      identity: data.identity || null,
    })}`,
    ...(isIdentityPinned({
      resourceType: data.resourceType,
      identity: data.identity || null,
    })
      ? []
      : [
          `      - ${RESOURCE_AI_AGENT_RESOURCE_NAME_ENV}=\${${RESOURCE_AI_AGENT_RESOURCE_NAME_ENV}:-}`,
        ]),
    ...spec.connectionVariables.map((variable: ConnectionVariable): string => {
      return `      - ${variable.name}=${variable.composeValue}`;
    }),
    // What OneUptime AI may do here: the agent's own settings, from .env.
    `      - ${AI_INVESTIGATION_ENV}=\${${AI_INVESTIGATION_ENV}:-}`,
    `      - ${AI_FIXES_ENV}=\${${AI_FIXES_ENV}:-}`,
    `      - ${RESOURCE_AI_ALLOW_WRITES_ENV}=\${${RESOURCE_AI_ALLOW_WRITES_ENV}:-false}`,
    `      - ${RESOURCE_AI_WRITE_TARGETS_ENV}=\${${RESOURCE_AI_WRITE_TARGETS_ENV}:-}`,
    `      - ${RESOURCE_AI_PROTECTED_TARGETS_ENV}=\${${RESOURCE_AI_PROTECTED_TARGETS_ENV}:-}`,
    `      - ${RESOURCE_AI_AGENT_LOG_LEVEL_ENV}=\${${RESOURCE_AI_AGENT_LOG_LEVEL_ENV}:-info}`,
    "    restart: unless-stopped",
  );

  return lines.join("\n");
}

/*
 * A compose command in the collector's runtime, run from the directory of
 * its docker-compose.yml: `cd` there where an installer puts it in a known
 * place, otherwise said as a comment (the Docker and Podman agents'
 * docker-compose.yml is wherever the operator saved it).
 */
export const COMPOSE_DIRECTORY_COMMENT: string =
  "# In the directory of your docker-compose.yml:";

// Where a resource's compose commands run: its install directory, or the reader's.
function composeLocation(resourceType: AiResourceType): string {
  const spec: InstallSpec = getInstallSpec(resourceType);

  return spec.directory ? `cd ${spec.directory}` : COMPOSE_DIRECTORY_COMMENT;
}

function composeCommand(resourceType: AiResourceType, command: string): string {
  const spec: InstallSpec = getInstallSpec(resourceType);

  return `${composeLocation(resourceType)}
${spec.runtime} compose ${command}`;
}

/*
 * Where the agent's logs are: its container's, where the collector names
 * its containers, otherwise the compose service's from the directory of
 * its docker-compose.yml.
 */
export function getResourceAiAgentLogsCommand(
  resourceType: AiResourceType,
): string {
  const spec: InstallSpec = getInstallSpec(resourceType);
  const service: string = getResourceAiAgentServiceName(resourceType);

  return spec.hasContainerName
    ? `${spec.runtime} logs --tail 100 ${service}`
    : composeCommand(resourceType, `logs --tail=100 ${service}`);
}

// The agent's own view of itself, from its health server.
export function getResourceAiAgentStatusCommand(
  resourceType: AiResourceType,
): string {
  const spec: InstallSpec = getInstallSpec(resourceType);
  const service: string = getResourceAiAgentServiceName(resourceType);
  const url: string = `http://127.0.0.1:${RESOURCE_AI_AGENT_DEFAULT_HEALTH_PORT}/status`;

  return spec.hasContainerName
    ? `${spec.runtime} exec ${service} wget -qO- ${url}`
    : composeCommand(resourceType, `exec ${service} wget -qO- ${url}`);
}

/*
 * The Host AI agent's installer: its install.sh from the reader's own
 * OneUptime, which serves it for its own release, run as root. When
 * serverVersion is a release, ONEUPTIME_AI_AGENT_IMAGE_TAG pins the agent
 * image to that release (#13276); install.sh also resolves /api/version when
 * run without it. The Host guide's "Add the OneUptime AI agent" topic shows
 * the same command.
 */
export function getHostAiAgentInstallCommand(
  oneuptimeUrl: string,
  serverVersion?: unknown,
): string {
  const imageTagEnv: string | null =
    getResourceAiAgentImageTagEnvAssignment(serverVersion);
  const runLine: string = imageTagEnv
    ? `sudo ${imageTagEnv} bash install.sh`
    : "sudo bash install.sh";

  return `${getInstallScriptDownloadCommand(oneuptimeUrl, InstallScriptName.HostAiAgent)}\n${runLine}`;
}

/*
 * What the Host AI agent's installer asks for (agents/HostAIAgent/
 * install.sh: the URL, the key and the host's name), with the answers the
 * page knows: this OneUptime's URL, and the name the host reports, which
 * the agent must register with - or, when the page could not read it, the
 * installer's own default, the hostname.
 */
export const HOST_AI_AGENT_INSTALLER_ASKS_WITH_NAME: string = translationKey(
  "It asks for your OneUptime URL ({{url}}), your project's telemetry ingestion key and this host's name ({{name}}).",
);

export const HOST_AI_AGENT_INSTALLER_ASKS_WITHOUT_NAME: string = translationKey(
  "It asks for your OneUptime URL ({{url}}), your project's telemetry ingestion key and this host's name: leave it empty to use the hostname.",
);

/*
 * The sentence as data: the page draws the URL and the name as values of
 * their own - kept whole, and read left to right inside a Persian sentence
 * - in the template's places.
 */
export interface ResourceAiAgentInstallerAsks {
  // A translation key, with {{url}} and, when the name is known, {{name}}.
  template: string;
  url: string;
  hostName: string | null;
}

export function getHostAiAgentInstallerAsks(data: {
  oneuptimeUrl: string;
  hostName: string | null;
}): ResourceAiAgentInstallerAsks {
  return {
    template: data.hostName
      ? HOST_AI_AGENT_INSTALLER_ASKS_WITH_NAME
      : HOST_AI_AGENT_INSTALLER_ASKS_WITHOUT_NAME,
    url: data.oneuptimeUrl,
    hostName: data.hostName,
  };
}

// The same sentence as text, in the reader's language.
export function getHostAiAgentInstallerAsksText(data: {
  oneuptimeUrl: string;
  hostName: string | null;
}): string {
  const asks: ResourceAiAgentInstallerAsks = getHostAiAgentInstallerAsks(data);

  return translateTemplate(
    asks.template,
    asks.hostName ? { url: asks.url, name: asks.hostName } : { url: asks.url },
  );
}

// What the settings for fixes do on a resource AI only reads, said on each.
const READ_ONLY_FIX_SETTING: string = translationKey(
  "Has no effect yet: this agent only reads, whatever this says.",
);

export function getResourceAiAgentInstall(data: {
  resourceType: AiResourceType;
  resourceId: string;
  identity?: string | null | undefined;
  // The OneUptime the reader uses, which the agent's installer comes from.
  oneuptimeUrl?: string | undefined;
  // The release this OneUptime runs (APP_VERSION): the image the agent runs.
  serverVersion?: unknown;
}): ResourceAiAgentInstall {
  const info: AiResourceTypeInfo = AI_RESOURCE_TYPE_INFO[data.resourceType];
  const spec: InstallSpec = getInstallSpec(data.resourceType);
  const isReadOnly: boolean = isReadOnlyAiResourceType(data.resourceType);
  const identity: string | null = data.identity || null;
  // Where the installer comes from, and the URL it is answered with.
  const oneuptimeUrl: string = data.oneuptimeUrl || SETUP_GUIDE_URL_PLACEHOLDER;
  const service: string = getResourceAiAgentServiceName(data.resourceType);
  // The kind as the middle of a sentence names it: "host", "Docker host" (#8250).
  const noun: string = info.sentenceName;

  const identityVariables: Array<ResourceAiAgentInstallVariable> =
    data.resourceType === AiResourceType.DatabaseServer
      ? [
          {
            name: "DATABASE_SERVER_ID",
            value: data.resourceId,
            description:
              "Pins the agent to this database server. It wins over DATABASE_SYSTEM, DATABASE_SERVER_ADDRESS and DATABASE_SERVER_PORT.",
          },
        ]
      : [
          {
            name: info.identityEnvVars[0] || "",
            value: identity || "from .env",
            // A pool is known by its XAPI UUID, not by a name.
            description:
              data.resourceType === AiResourceType.XcpNgPool
                ? identity
                  ? translateTemplate(
                      "This pool's UUID, as Xen Orchestra reports it. The agent serves the pool with exactly this UUID.",
                    )
                  : translateTemplate(
                      "Optional: the UUID of the pool the agent serves. Empty: the one pool its read token can see.",
                    )
                : identity
                  ? translateTemplate(
                      "The name this {{noun}} reports. The agent must register with exactly this name, or it serves a different {{noun}}.",
                      { noun: translatableTerm(noun) },
                    )
                  : translateTemplate(
                      "Must be the name the {{collectorName}} reports, so the agent serves this {{noun}}.",
                      {
                        collectorName: translatableTerm(spec.collectorName),
                        noun: translatableTerm(noun),
                      },
                    ),
          },
          ...(isIdentityPinned({ resourceType: data.resourceType, identity })
            ? []
            : [
                {
                  name: RESOURCE_AI_AGENT_RESOURCE_NAME_ENV,
                  value: "(empty)",
                  description: info.identityEnvVars[0]
                    ? translateTemplate(
                        "Optional: overrides {{variable}} as the name the agent registers under.",
                        { variable: info.identityEnvVars[0] },
                      )
                    : translateTemplate(
                        "Optional: overrides the identity as the name the agent registers under.",
                      ),
                },
              ]),
        ];

  /*
   * Only the variables the service lists reach the agent, and the snippet
   * lists every one the collector's shipped service does — so the .env
   * the collector uses configures the agent completely.
   */
  // Whole sentences, so each one reads in the reader's language.
  const collectorName: TranslatableTerm = translatableTerm(spec.collectorName);
  let whereText: string;

  if (spec.isStandalone) {
    whereText = spec.directory
      ? translateTemplate(
          "Save this as docker-compose.yml in {{directory}} on the {{noun}}, next to a .env file.",
          { directory: spec.directory, noun: translatableTerm(noun) },
        )
      : translateTemplate(
          "Save this as docker-compose.yml in a directory of its own on the {{noun}}, next to a .env file.",
          { noun: translatableTerm(noun) },
        );
  } else if (!spec.collectorShipsAgent) {
    whereText = spec.directory
      ? translateTemplate(
          "Add this service to the {{collectorName}}'s docker-compose.yml (in {{directory}} by default) — it takes every variable below from the same .env.",
          { collectorName: collectorName, directory: spec.directory },
        )
      : translateTemplate(
          "Add this service to the {{collectorName}}'s docker-compose.yml — it takes every variable below from the same .env.",
          { collectorName: collectorName },
        );
  } else if (data.resourceType === AiResourceType.XcpNgPool) {
    // Shipped under a profile: it starts only once it has a token to read with.
    whereText = translateTemplate(
      "The {{collectorName}}'s docker-compose.yml ships this service under the xcp-ng-ai-agent profile, and its install.sh starts it once you give it a read-only Xen Orchestra token (ONEUPTIME_AI_XO_READ_TOKEN). For an older install, add it to the docker-compose.yml in {{directory}} — it takes every variable below from the same .env. A pool a probe reads needs no {{collectorName}}: run this service on its own, as the {{collectorName}}'s README says.",
      { collectorName: collectorName, directory: spec.directory || "" },
    );
  } else if (!spec.directory) {
    /*
     * Usually installed with install.sh (plain containers): that comes
     * first, told the image of the release this OneUptime runs (#13276).
     */
    whereText = translateTemplate(
      "Installed the {{collectorName}} with install.sh? Run it again with {{imageSetting}} set in its environment: it now starts this agent too, on the release this OneUptime runs, as the container {{service}}. With Compose, the {{collectorName}}'s docker-compose.yml ships this service; for an older Compose install, add it to your docker-compose.yml — it takes every variable below from the same .env.",
      {
        collectorName: collectorName,
        service: service,
        imageSetting: getResourceAiAgentInstallScriptImageSetting(
          data.serverVersion,
        ),
      },
    );
  } else {
    whereText = translateTemplate(
      "The {{collectorName}}'s docker-compose.yml ships this service; new installs run it already. For an older install, add it to the docker-compose.yml in {{directory}} — it takes every variable below from the same .env.",
      { collectorName: collectorName, directory: spec.directory },
    );
  }

  return {
    whereText,
    composeSnippet: getResourceAiAgentComposeSnippet(data),
    startCommand: composeCommand(data.resourceType, `up -d ${service}`),
    installerCommand:
      spec.installScript === InstallScriptName.HostAiAgent
        ? getHostAiAgentInstallCommand(oneuptimeUrl, data.serverVersion)
        : null,
    installerAsks:
      spec.installScript === InstallScriptName.HostAiAgent
        ? getHostAiAgentInstallerAsks({
            oneuptimeUrl: oneuptimeUrl,
            hostName: identity,
          })
        : null,
    installerNotes:
      spec.installScript === InstallScriptName.HostAiAgent
        ? (spec.installerNotes || []).map((note: string): string => {
            return translateTemplate(note);
          })
        : [],
    variables: [
      {
        name: RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV,
        value: info.agentAlias,
        description: "Which kind of resource this agent serves.",
      },
      ...identityVariables,
      {
        name: "ONEUPTIME_URL",
        value: "from .env",
        description: "Your OneUptime address.",
      },
      {
        name: spec.keyVariable,
        value: "from .env",
        description: spec.isStandalone
          ? "Your project's telemetry ingestion key."
          : translateTemplate("The key the {{collectorName}} already uses.", {
              collectorName: collectorName,
            }),
      },
      ...spec.connectionVariables.map(
        (variable: ConnectionVariable): ResourceAiAgentInstallVariable => {
          return {
            name: variable.name,
            // A literal the service sets is shown as it is.
            value: variable.composeValue.startsWith("${")
              ? "from .env"
              : variable.composeValue,
            description: variable.description,
          };
        },
      ),
      {
        name: AI_INVESTIGATION_ENV,
        value: "(empty)",
        description:
          "true or false: whether AI may run read-only commands while it investigates. Set it (or the next one) and the AI agent page follows the agent, read-only. Empty: the agent's default, on.",
      },
      {
        name: AI_FIXES_ENV,
        value: "(empty)",
        description: isReadOnly
          ? READ_ONLY_FIX_SETTING
          : doFixesNeedASecondOptIn(data.resourceType)
            ? "How AI may apply a fix: off, ask-for-approval, automatic or bypass-approval. Fixes also need the next variable. Empty: off until a person picks a mode on this page. With the variable above set, this page follows the agent, so they stay off."
            : "How AI may apply a fix: off, ask-for-approval, automatic or bypass-approval. Fixes also need the next variable. Empty: the agent's default, ask-for-approval when writes are allowed, else off.",
      },
      {
        name: RESOURCE_AI_ALLOW_WRITES_ENV,
        value: "false",
        description: isReadOnly
          ? READ_ONLY_FIX_SETTING
          : "true lets the agent apply fixes. Anything else — unset included — keeps it read-only, whatever this page says.",
      },
      {
        name: RESOURCE_AI_WRITE_TARGETS_ENV,
        value: "(empty)",
        description: isReadOnly
          ? READ_ONLY_FIX_SETTING
          : spec.writeTargetNoun
            ? translateTemplate(
                "Optional: comma-separated {{targets}} fixes may change (* matches any run of characters). Empty means any, except the agent itself and its collector.",
                { targets: translatableTerm(spec.writeTargetNoun) },
              )
            : "Optional: comma-separated targets fixes may change. Empty means any, except the agent's own.",
      },
      {
        name: RESOURCE_AI_PROTECTED_TARGETS_ENV,
        value: "(empty)",
        description: spec.protectedTargetsDescription,
      },
      {
        name: RESOURCE_AI_AGENT_LOG_LEVEL_ENV,
        value: "info",
        description: "The agent's log level: debug, info, warn or error.",
      },
    ],
    prerequisites: [...spec.prerequisites],
  };
}

/*
 * The write switch, as .env lines: recommended with the targets fixes may
 * change (when the resource type names any), or for every target, and the
 * command that restarts the agent with them.
 */
export interface ResourceAiAgentWriteAccessCommands {
  /*
   * For a collector usually installed with install.sh (plain containers),
   * how to do it there — shown first, before the Compose way.
   */
  installerNote: string | null;
  // What to do with the .env lines below, in a sentence ending in a colon.
  envIntro: string;
  // Null when the type has no meaningful targets to scope (database servers).
  scopedEnv: string | null;
  scopedNote: string | null;
  allTargetsEnv: string;
  restartCommand: string;
}

export function getResourceAiAgentWriteAccessCommands(
  resourceType: AiResourceType,
  // The release this OneUptime runs (APP_VERSION): the image install.sh starts again.
  serverVersion?: unknown,
): ResourceAiAgentWriteAccessCommands {
  const spec: InstallSpec = getInstallSpec(resourceType);
  const service: string = getResourceAiAgentServiceName(resourceType);
  // What this kind of agent also needs before it writes.
  const credentialLines: string =
    resourceType === AiResourceType.OpenStackCloud
      ? `
${RESOURCE_AI_OPENSTACK_WRITE_CREDENTIAL_ID_ENV}=<the credential's ID>
${RESOURCE_AI_OPENSTACK_WRITE_CREDENTIAL_SECRET_ENV}=<the credential's secret>`
      : resourceType === AiResourceType.XcpNgPool
        ? `
${RESOURCE_AI_XO_WRITE_TOKEN_ENV}=<a token of the user whose role allows the fixes>`
        : "";
  // Whole sentences: with or without targets, in the collector's directory or not.
  let envIntro: string;

  if (spec.directory) {
    envIntro = spec.writeTargetsExample
      ? translateTemplate(
          "Recommended: allow only the targets AI may fix. Set these in the .env next to its docker-compose.yml:",
        )
      : translateTemplate(
          "Set this in the .env next to its docker-compose.yml:",
        );
  } else {
    envIntro = spec.writeTargetsExample
      ? translateTemplate(
          "With Compose instead? Recommended: allow only the targets AI may fix. Set these in the .env next to your docker-compose.yml:",
        )
      : translateTemplate(
          "With Compose instead? Set this in the .env next to your docker-compose.yml:",
        );
  }

  return {
    installerNote: spec.directory
      ? null
      : translateTemplate(
          "Installed the {{collectorName}} with install.sh? Run it again with {{allowWrites}}=true (and {{writeTargets}}) and {{imageSetting}} set in its environment: it starts the agent again with them, on the release this OneUptime runs. Started the agent with {{runtime}} run? Remove it ({{runtime}} stop {{service}} && {{runtime}} rm {{service}}) and start it again with -e {{allowWrites}}=true.",
          {
            collectorName: translatableTerm(spec.collectorName),
            allowWrites: RESOURCE_AI_ALLOW_WRITES_ENV,
            writeTargets: RESOURCE_AI_WRITE_TARGETS_ENV,
            imageSetting:
              getResourceAiAgentInstallScriptImageSetting(serverVersion),
            runtime: spec.runtime,
            service: service,
          },
        ),
    envIntro: envIntro,
    scopedEnv: spec.writeTargetsExample
      ? `${RESOURCE_AI_ALLOW_WRITES_ENV}=true${credentialLines}
${RESOURCE_AI_WRITE_TARGETS_ENV}=${spec.writeTargetsExample}`
      : null,
    scopedNote:
      spec.writeTargetsExample && spec.writeTargetNoun
        ? translateTemplate(
            "Replace {{example}} with the {{targets}} AI may fix (comma-separated, * matches any run of characters). A fix anywhere else is refused by the agent itself.",
            {
              example: spec.writeTargetsExample,
              targets: translatableTerm(spec.writeTargetNoun),
            },
          )
        : null,
    allTargetsEnv: `${RESOURCE_AI_ALLOW_WRITES_ENV}=true${credentialLines}`,
    restartCommand: composeCommand(resourceType, `up -d ${service}`),
  };
}

/*
 * The .env lines that set what OneUptime AI may do on the resource: the
 * agent's own investigation and fixes settings, and the write switch fixes
 * need (on exactly when fixes are; off, it keeps the agent read-only).
 */
export function getResourceAiAgentSettingsEnv(
  choice: AgentAiSettingsChoice,
): string {
  return `${AI_INVESTIGATION_ENV}=${choice.investigation ? "true" : "false"}
${AI_FIXES_ENV}=${AGENT_AI_FIXES_SETTING_VALUES[choice.fixes]}
${RESOURCE_AI_ALLOW_WRITES_ENV}=${areFixesOn(choice) ? "true" : "false"}`;
}

export const RESOURCE_AI_SETTINGS_ENV_STEP_TITLE: string = translationKey(
  "Set what AI may do in the agent's .env",
);

export const RESOURCE_AI_SETTINGS_RESTART_STEP_TITLE: string =
  translationKey("Restart the agent");

export const RESOURCE_AI_SETTINGS_UPGRADE_STEP_TITLE: string = translationKey(
  "Upgrade and restart the agent",
);

/*
 * How to set this choice where the resource's AI agent runs, for the
 * "Change what AI may do" dialog: the .env lines, then the restart that
 * reads them — the same .env and restart the write-access instructions
 * use. A collector usually installed with install.sh (plain containers) is
 * told first how to do it there.
 *
 * An agent that does not report these settings is older than them and
 * would ignore the lines: its restart pulls the image of the release this
 * OneUptime runs first (the AI agent version's own upgrade command), and
 * install.sh pulls the one it is told (#13276).
 */
export function getResourceAiAgentSettingsInstructions(data: {
  resourceType: AiResourceType;
  choice: AgentAiSettingsChoice;
  // False for an agent older than these settings (it reports none).
  doesAgentReportSettings: boolean;
  // The release this OneUptime runs (APP_VERSION): the image an older agent moves to.
  serverVersion?: unknown;
}): AgentAiSettingsInstructions {
  const spec: InstallSpec = getInstallSpec(data.resourceType);
  const service: string = getResourceAiAgentServiceName(data.resourceType);
  const isAgentOlder: boolean = !data.doesAgentReportSettings;
  // install.sh run again starts the image it is told: this OneUptime's release (#13276).
  const imageSetting: string = getResourceAiAgentInstallScriptImageSetting(
    data.serverVersion,
  );

  const intro: Array<{ text: string; dataTestId: string }> = spec.directory
    ? []
    : [
        {
          text: isAgentOlder
            ? translateTemplate(
                "Installed the {{collectorName}} with install.sh? Run it again with these and {{imageSetting}} set in its environment: it pulls the agent of the release this OneUptime runs and starts it with them. Started the agent with {{runtime}} run? Pull {{image}}, remove the agent ({{runtime}} stop {{service}} && {{runtime}} rm {{service}}) and start it again on that image with them as -e flags.",
                {
                  collectorName: translatableTerm(spec.collectorName),
                  imageSetting: imageSetting,
                  runtime: spec.runtime,
                  service: service,
                  image: getResourceAiAgentImage(data.serverVersion),
                },
              )
            : translateTemplate(
                "Installed the {{collectorName}} with install.sh? Run it again with these and {{imageSetting}} set in its environment: it starts the agent again with them, on the release this OneUptime runs. Started the agent with {{runtime}} run? Remove it ({{runtime}} stop {{service}} && {{runtime}} rm {{service}}) and start it again with them as -e flags.",
                {
                  collectorName: translatableTerm(spec.collectorName),
                  imageSetting: imageSetting,
                  runtime: spec.runtime,
                  service: service,
                },
              ),
          dataTestId: "agent-ai-settings-installer-note",
        },
      ];

  const notes: Array<{ text: string; dataTestId: string }> = [];

  if (areFixesOn(data.choice)) {
    if (spec.writeTargetNoun) {
      notes.push({
        text: translateTemplate(
          "Add {{writeTargets}} to limit the {{targets}} fixes may change.",
          {
            writeTargets: RESOURCE_AI_WRITE_TARGETS_ENV,
            targets: translatableTerm(spec.writeTargetNoun),
          },
        ),
        dataTestId: "agent-ai-settings-write-targets-note",
      });
    }

    notes.push({
      text: getResourceAiAgentWriteDisclosure(data.resourceType),
      dataTestId: "agent-ai-settings-write-disclosure",
    });
  }

  return {
    intro,
    steps: [
      {
        title: RESOURCE_AI_SETTINGS_ENV_STEP_TITLE,
        description: spec.directory
          ? translateTemplate(
              "In the .env next to its docker-compose.yml ({{directory}}):",
              { directory: spec.directory },
            )
          : translateTemplate(
              "With Compose: in the .env next to your docker-compose.yml.",
            ),
        dataTestId: "agent-ai-settings-step-env",
        ways: [
          {
            label: RESOURCE_AI_SETTINGS_ENV_STEP_TITLE,
            // A resource AI only reads has the one setting.
            code: isReadOnlyAiResourceType(data.resourceType)
              ? `${AI_INVESTIGATION_ENV}=${data.choice.investigation ? "true" : "false"}`
              : getResourceAiAgentSettingsEnv(data.choice),
            dataTestId: "agent-ai-settings-env",
          },
        ],
      },
      isAgentOlder
        ? {
            title: RESOURCE_AI_SETTINGS_UPGRADE_STEP_TITLE,
            description: translateTemplate(
              "This agent is older than these settings and would ignore them, so pull the newer image as you restart it:",
            ),
            dataTestId: "agent-ai-settings-step-restart",
            ways: [
              {
                label: RESOURCE_AI_SETTINGS_UPGRADE_STEP_TITLE,
                code: getResourceAiAgentUpgradeCommand(
                  data.resourceType,
                  data.serverVersion,
                ),
                dataTestId: "agent-ai-settings-restart",
              },
            ],
          }
        : {
            title: RESOURCE_AI_SETTINGS_RESTART_STEP_TITLE,
            dataTestId: "agent-ai-settings-step-restart",
            ways: [
              {
                label: RESOURCE_AI_SETTINGS_RESTART_STEP_TITLE,
                code: composeCommand(data.resourceType, `up -d ${service}`),
                dataTestId: "agent-ai-settings-restart",
              },
            ],
          },
    ],
    notes,
  };
}

/*
 * How to upgrade a resource's AI agent to the release this OneUptime runs
 * (#13276), from the directory of its docker-compose.yml — what the AI
 * agent page's install instructions started: move the image the file names
 * to that release (Compose pulls the tag the file names), pull it and
 * recreate the service. A build that runs no release moves nothing. Without
 * a resource type, the same for every service of that docker-compose.yml.
 */
export function getResourceAiAgentUpgradeCommand(
  resourceType?: AiResourceType | null | undefined,
  // The release this OneUptime runs (APP_VERSION).
  serverVersion?: unknown,
): string {
  const moveImage: string | null =
    getResourceAiAgentImageMoveCommand(serverVersion);

  if (!resourceType) {
    return joinCommandLines([
      COMPOSE_DIRECTORY_COMMENT,
      moveImage,
      "docker compose pull",
      "docker compose up -d",
    ]);
  }

  const spec: InstallSpec = getInstallSpec(resourceType);
  const service: string = getResourceAiAgentServiceName(resourceType);

  return joinCommandLines([
    composeLocation(resourceType),
    moveImage,
    `${spec.runtime} compose pull ${service}`,
    `${spec.runtime} compose up -d ${service}`,
  ]);
}

/*
 * The collector's own install script, run again, starts its AI agent too:
 * for a collector usually installed that way (Docker and Podman hosts start
 * plain containers with it). It starts the image ONEUPTIME_AI_AGENT_IMAGE
 * names (getResourceAiAgentInstallScriptImageSetting).
 */
export function doesInstallScriptStartResourceAiAgent(
  resourceType: AiResourceType,
): boolean {
  return getInstallSpec(resourceType).directory === null;
}

// The setting a collector's install.sh reads the agent's image from (agents/DockerAgent, agents/PodmanAgent).
export const RESOURCE_AI_AGENT_INSTALL_SCRIPT_IMAGE_ENV: string =
  "ONEUPTIME_AI_AGENT_IMAGE";

/*
 * The setting that has a collector's install.sh start the agent of the
 * release this OneUptime runs (#13276). Without it the script starts the
 * newest release: it is the same script for every OneUptime.
 */
export function getResourceAiAgentInstallScriptImageSetting(
  serverVersion?: unknown,
): string {
  return `${RESOURCE_AI_AGENT_INSTALL_SCRIPT_IMAGE_ENV}=${getResourceAiAgentImage(serverVersion)}`;
}

/*
 * What granting the agent write access amounts to, said wherever the page
 * offers it: what it may then change, what bounds it, and what OneUptime
 * never lets it do.
 */
export function getResourceAiAgentWriteDisclosure(
  resourceType: AiResourceType,
): string {
  return translateTemplate(getInstallSpec(resourceType).writeDisclosure);
}

/*
 * The collector's install directory, where the agent's compose file lives
 * — null where no installer creates one (Docker and Podman hosts).
 */
export function getResourceAiAgentDirectory(
  resourceType: AiResourceType,
): string | null {
  return getInstallSpec(resourceType).directory;
}

// Whether the collector's own docker-compose.yml ships the agent's service.
export function doesCollectorShipResourceAiAgent(
  resourceType: AiResourceType,
): boolean {
  return getInstallSpec(resourceType).collectorShipsAgent;
}
