import { AgentKind } from "./AgentKind";
import {
  DATABASE_AGENT_INSTALL_DIRECTORY,
  DATABASE_AGENT_RECREATE_COMMAND,
  getDatabaseAgentDownloadCommand,
  getDatabaseAgentUpgradeCommand,
} from "../../Pages/Database/Utils/DocumentationMarkdown";
import { DatabaseAgentEngine } from "../../Pages/Database/Utils/DatabaseAgentConfigs";
import { getDockerAgentUpgradeCommand } from "../../Pages/Docker/Utils/DocumentationMarkdown";
import {
  DOCKER_SWARM_AGENT_COMPOSE_UPGRADE_COMMAND,
  getDockerSwarmAgentDownloadCommand,
  getDockerSwarmAgentInstallScriptCommand,
} from "../../Pages/DockerSwarm/Utils/DocumentationMarkdown";
import {
  HostCollectorMethod,
  getHostCollectorCommandLanguage,
  getHostCollectorMethodsForOsType,
  getHostCollectorUpgradeCommand,
} from "../../Pages/Host/Utils/DocumentationMarkdown";
import {
  getKubernetesAgentChartUpgradeCommand,
  getKubernetesAgentChartUpgradeFallbackCommand,
} from "../../Pages/Kubernetes/Utils/DocumentationMarkdown";
import { getPodmanAgentUpgradeCommand } from "../../Pages/Podman/Utils/DocumentationMarkdown";
import {
  PROXMOX_AGENT_RECREATE_COMMAND,
  getProxmoxAgentDownloadCommand,
  getProxmoxAgentUpgradeCommand,
} from "../../Pages/Proxmox/Utils/DocumentationMarkdown";
import {
  OPENSTACK_AGENT_RECREATE_COMMAND,
  getOpenStackAgentDownloadCommand,
  getOpenStackAgentNativeUpgradeCommand,
  getOpenStackAgentUpgradeCommand,
} from "../../Pages/OpenStack/Utils/DocumentationMarkdown";
import {
  CEPH_AGENT_RECREATE_COMMAND,
  getCephAgentDownloadCommand,
  getCephAgentUpgradeCommand,
} from "../../Pages/Ceph/Utils/DocumentationMarkdown";
import {
  VMWARE_AGENT_RECREATE_COMMAND,
  getVMwareAgentDownloadCommand,
  getVMwareAgentUpgradeCommand,
  getVMwareNativeUpgradeCommand,
} from "../../Pages/VMware/Utils/DocumentationMarkdown";
import {
  STORAGE_ARRAY_AGENT_INSTALL_DIR,
  STORAGE_ARRAY_AGENT_RECREATE_COMMAND,
  getStorageArrayAgentDownloadCommand,
  getStorageArrayAgentUpgradeCommand,
} from "../../Pages/StorageArray/Utils/DocumentationMarkdown";
import {
  XCP_NG_AGENT_RECREATE_COMMAND,
  getXcpNgAgentDownloadCommand,
  getXcpNgAgentUpgradeCommand,
} from "../../Pages/XcpNg/Utils/DocumentationMarkdown";
import { getRunnerUpgradeCommand } from "../Runner/RunnerImage";
import {
  doesInstallScriptStartResourceAiAgent,
  getResourceAiAgentInstallScriptImageSetting,
  getResourceAiAgentUpgradeCommand,
} from "../ResourceAiAgent/ResourceAiAgentInstall";
import AiResourceType, {
  isCloudAiResourceType,
} from "Common/Types/ResourceAiAgent/AiResourceType";
import {
  AWS_CLOUD_AI_AGENT_CLUSTER_NAME,
  AWS_CLOUD_AI_AGENT_SERVICE_NAME,
  CLOUD_AI_AGENT_NAME,
  AZURE_CLOUD_AI_AGENT_APP_NAME,
  AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP,
  GCP_CLOUD_AI_AGENT_SERVICE_NAME,
} from "Common/Types/ResourceAiAgent/CloudAiAgentNames";
import { getCloudAiAgentImage } from "Common/Types/CloudConnection/CloudAiAgentSetupCommands";
import {
  getResourceAiAgentImageMoveCommand,
  getResourceAiAgentImageTag,
} from "Common/Types/AI/ResourceAiAgentImage";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import { SETUP_GUIDE_URL_PLACEHOLDER } from "../SetupGuide/SetupGuide";

/*
 * How to upgrade each kind of agent, as the dialog beside an outdated agent
 * version shows it (AgentUpgradeModal).
 *
 * The commands are never written here. Each comes from the setup guide that
 * installs the agent - the same function that guide's "Upgrade or uninstall
 * the agent" topic calls - so the dialog and the guide always say the same
 * thing (AgentUpgradeGuides.test.ts checks every command against the
 * guide's own code blocks). What is written here is the dialog's wording:
 * a few short steps, the command each one runs, and where the guide is
 * needed (to start a CLI-run agent again with a key picked there).
 *
 * Titles and descriptions are English keys, translated where they are
 * drawn. A kind OneUptime does not release has no guide: its version is
 * never called outdated, so the dialog never opens for it.
 */

export interface AgentUpgradeStep {
  title: string;
  description?: string | undefined;
  // Values for {{placeholders}} in the description.
  values?: Record<string, string> | undefined;
  // One command (or a few lines of them), shown with a copy button.
  code?: string | undefined;
  // The code's language; bash when unset (PowerShell on Windows).
  language?: "bash" | "powershell" | undefined;
  /*
   * The step needs the resource's setup guide (the docker run command is
   * filled in there with a key the reader picks): a link to it is drawn
   * under the step when the page passes the guide's route.
   */
  needsSetupGuide?: boolean | undefined;
}

/*
 * One way the agent may have been installed - a tab when there are several,
 * labelled like the setup guide's own install methods.
 */
export interface AgentUpgradeMethod {
  label: string;
  steps: Array<AgentUpgradeStep>;
  // A line under the steps, for a case the steps do not cover.
  note?: string | undefined;
  // Values for {{placeholders}} in the note.
  noteValues?: Record<string, string> | undefined;
}

export interface AgentUpgradeGuide {
  methods: Array<AgentUpgradeMethod>;
}

export interface AgentUpgradeGuideContext {
  /*
   * The OneUptime the reader uses (HOST and HTTP_PROTOCOL), which serves the
   * agents' install scripts and files for its own release: the upgrade
   * commands download from it, as the setup guides' install commands do.
   * The placeholder when it is not given.
   */
  oneuptimeUrl?: string | undefined;
  /*
   * The Database agent's config is per engine: its Docker Compose upgrade
   * downloads that engine's file, so it is offered only when the engine is
   * known.
   */
  databaseEngine?: DatabaseAgentEngine | null | undefined;
  // The database runs in Kubernetes, where the guide offers a Deployment.
  databaseRunsInKubernetes?: boolean | undefined;
  /*
   * The resource a resource AI agent serves: its compose service, and
   * whether its collector's install script starts it.
   */
  resourceType?: AiResourceType | null | undefined;
  /*
   * The os.type a host reports: its collector upgrade offers only the
   * install methods that OS can have (every one when it is unknown).
   */
  hostOsType?: string | null | undefined;
  /*
   * OneUptime installed the host's collector (Add Host): it is upgraded by
   * running that command again, not by the manual guide's steps.
   */
  isHostCollectorManaged?: boolean | undefined;
  /*
   * The release this OneUptime runs (APP_VERSION): a Runner (#13062) and a
   * resource AI agent (#13276) are upgraded to that release's image, the
   * newest release when it is not given.
   */
  serverVersion?: string | undefined;
}

// ---- shared wording --------------------------------------------------------

const START_AGAIN_FROM_GUIDE: string = translationKey(
  "Run the command from the setup guide again. It is filled in with this host's name and the ingestion key you pick there.",
);

const PULL_AND_RECREATE: string = translationKey(
  "Pull the latest images and recreate the agent",
);

const DOWNLOAD_LATEST_FILES: string = translationKey(
  "Download the latest files",
);

const COLLECTOR_READS_CONFIG_AT_START: string = translationKey(
  "The collector reads its config only when it starts.",
);

const COMPOSE_FOLDER_DOWNLOAD: string = translationKey(
  "Run this in the agent's folder. It keeps your .env; re-apply any change you made to docker-compose.yml or otel-collector-config.yaml.",
);

const SCRIPT_REUSES_ENV: string = translationKey(
  "Run it on the machine the agent runs on. It reuses your .env without asking anything again, downloads the latest files and recreates the agent.",
);

const OUTSIDE_INSTALL_DIRECTORY: string = translationKey(
  "Installed it outside {{directory}}? Run the script with INSTALL_DIR set to that folder: INSTALL_DIR=<folder> bash install.sh.",
);

// ---- per kind ------------------------------------------------------------------

/*
 * The Kubernetes agent: a Helm release, upgraded so that it keeps the
 * values it was given and takes every other value from the new chart.
 * --reset-then-reuse-values does that from Helm 3.14; an older Helm gets it
 * by passing the release's own values back with -f. Never --reuse-values,
 * which keeps the old chart's defaults too, so the new chart's (a newer eBPF
 * image among them) never apply: both tabs say so, since it is the upgrade
 * many readers already know.
 */
const KUBERNETES_NOT_REUSE_VALUES: string = translationKey(
  "Not --reuse-values: it also keeps the old chart's defaults, so the new chart's defaults (a newer eBPF image among them) never apply.",
);

function getKubernetesAgentGuide(
  context: AgentUpgradeGuideContext,
): AgentUpgradeGuide {
  return {
    methods: [
      {
        label: translationKey("Helm 3.14 or later"),
        steps: [
          {
            title: translationKey("Upgrade the Helm release"),
            description: translationKey(
              "Run this with kubectl pointed at the cluster. --reset-then-reuse-values keeps the values you set (the cluster name, the preset and any flags you added) and takes every other value from the new chart.",
            ),
            code: getKubernetesAgentChartUpgradeCommand(context.serverVersion),
          },
        ],
        note: KUBERNETES_NOT_REUSE_VALUES,
      },
      {
        label: translationKey("Helm 3.13 or earlier"),
        steps: [
          {
            title: translationKey("Upgrade the Helm release"),
            description: translationKey(
              "Run this with kubectl pointed at the cluster. It saves the values you set to values.yaml and upgrades with them, so every other value comes from the new chart.",
            ),
            code: getKubernetesAgentChartUpgradeFallbackCommand(
              context.serverVersion,
            ),
          },
        ],
        note: KUBERNETES_NOT_REUSE_VALUES,
      },
    ],
  };
}

interface ContainerAgentWording {
  cliLabel: string; // "Docker CLI"
  composeLabel: string; // "Docker Compose"
  upgradeCommand: (method: "cli" | "compose") => string;
}

/*
 * The Docker and Podman agents: one container, started with the CLI or with
 * Compose. With the CLI the container is removed and started again from the
 * guide's run command; Compose recreates it in place.
 */
function getContainerAgentGuide(
  wording: ContainerAgentWording,
): AgentUpgradeGuide {
  return {
    methods: [
      {
        label: wording.cliLabel,
        steps: [
          {
            title: translationKey(
              "Pull the new image and remove the running agent",
            ),
            description: translationKey("Run this on the host."),
            code: wording.upgradeCommand("cli"),
          },
          {
            title: translationKey("Start the agent again"),
            description: START_AGAIN_FROM_GUIDE,
            needsSetupGuide: true,
          },
        ],
      },
      {
        label: wording.composeLabel,
        steps: [
          {
            title: PULL_AND_RECREATE,
            description: translationKey(
              "Run this in the folder that holds docker-compose.yml.",
            ),
            code: wording.upgradeCommand("compose"),
          },
        ],
      },
    ],
  };
}

function getDockerSwarmAgentGuide(oneuptimeUrl: string): AgentUpgradeGuide {
  return {
    methods: [
      {
        label: translationKey("Install script"),
        steps: [
          {
            title: translationKey("Run the install script again"),
            description: translationKey(
              "Run it on the manager node the agent runs on, and answer with the same OneUptime URL, ingestion key and cluster name. It downloads the latest files, pulls the images and restarts the agent.",
            ),
            code: getDockerSwarmAgentInstallScriptCommand(oneuptimeUrl),
          },
        ],
      },
      {
        label: translationKey("Docker Compose"),
        steps: [
          {
            title: DOWNLOAD_LATEST_FILES,
            description: translationKey(
              "Run this in the agent's folder, then re-apply any change you made to docker-compose.yml.",
            ),
            code: getDockerSwarmAgentDownloadCommand(oneuptimeUrl),
          },
          {
            title: PULL_AND_RECREATE,
            code: DOCKER_SWARM_AGENT_COMPOSE_UPGRADE_COMMAND,
          },
        ],
      },
    ],
  };
}

interface InstallScriptAgentCommands {
  // The install script with nothing in its environment: it reuses the .env.
  upgrade: string;
  // A Docker Compose install's two files, again.
  download: string;
  // Then the images pulled and the containers recreated.
  recreate: string;
  /*
   * An install without Docker, where the agent's guide offers one: the
   * collector release and the files again, then the service restarted.
   */
  withoutDocker?: string | undefined;
}

/*
 * The Proxmox, Ceph, VMware and XCP-ng agents: the stock collector plus a
 * config, pinned in the docker-compose.yml beside it. Their install scripts reuse
 * the .env they find (nothing is asked again), download both files and
 * recreate the containers, so running one again is the upgrade (the
 * Proxmox and Ceph scripts also keep a file the reader edited as
 * <file>.bak.<timestamp>, and pull the images). A Docker Compose install
 * takes both files itself, then pulls the images and recreates the
 * containers, because the collector reads its config only when it starts.
 * The VMware agent also installs without Docker, as a systemd service: its
 * install commands again — the release the agent pins, the latest config
 * and unit — and a restart are the upgrade there.
 */
function getInstallScriptAgentGuide(
  commands: InstallScriptAgentCommands,
): AgentUpgradeGuide {
  const methods: Array<AgentUpgradeMethod> = [
    {
      label: translationKey("Install script"),
      steps: [
        {
          title: translationKey("Run the install script again"),
          description: SCRIPT_REUSES_ENV,
          code: commands.upgrade,
        },
      ],
    },
    {
      label: translationKey("Docker Compose"),
      steps: [
        {
          title: DOWNLOAD_LATEST_FILES,
          description: COMPOSE_FOLDER_DOWNLOAD,
          code: commands.download,
        },
        {
          title: PULL_AND_RECREATE,
          description: COLLECTOR_READS_CONFIG_AT_START,
          code: commands.recreate,
        },
      ],
    },
  ];

  if (commands.withoutDocker) {
    methods.push({
      label: translationKey("Without Docker"),
      steps: [
        {
          title: translationKey("Install the new release"),
          description: translationKey(
            "Run this on the machine the agent runs on. It installs the collector release and the files this OneUptime pins over the old ones, then restarts the agent. Your .env stays; re-apply any change you made to otel-collector-config.yaml.",
          ),
          code: commands.withoutDocker,
        },
      ],
    });
  }

  return { methods: methods };
}

/*
 * The Storage Array agent's install script, like the VMware agent's, reuses
 * the .env it finds (and keeps a file the reader edited as
 * <file>.bak.<timestamp>), so running it again is the upgrade. One agent
 * reads one array, so another array's agent lives in a folder of its own,
 * which the script is pointed at with INSTALL_DIR. A Docker Compose install
 * downloads every file the agent runs itself, the files install.sh
 * downloads, whichever array it reads (STORAGE_ARRAY_AGENT_FILES): a
 * PowerStore's or an ONTAP cluster's agent then runs the new version of its
 * own files too. Their names are too many to list, so the step says to
 * re-apply a change to any of them.
 */
function getStorageArrayAgentGuide(oneuptimeUrl: string): AgentUpgradeGuide {
  return {
    methods: [
      {
        label: translationKey("Install script"),
        steps: [
          {
            title: translationKey("Run the install script again"),
            description: SCRIPT_REUSES_ENV,
            code: getStorageArrayAgentUpgradeCommand(oneuptimeUrl),
          },
        ],
        note: OUTSIDE_INSTALL_DIRECTORY,
        noteValues: { directory: STORAGE_ARRAY_AGENT_INSTALL_DIR },
      },
      {
        label: translationKey("Docker Compose"),
        steps: [
          {
            title: DOWNLOAD_LATEST_FILES,
            description: translationKey(
              "Run this in the agent's folder. It keeps your .env; re-apply any change you made to the files it downloads.",
            ),
            code: getStorageArrayAgentDownloadCommand(oneuptimeUrl),
          },
          {
            title: PULL_AND_RECREATE,
            description: COLLECTOR_READS_CONFIG_AT_START,
            code: STORAGE_ARRAY_AGENT_RECREATE_COMMAND,
          },
        ],
      },
    ],
  };
}

// The host guide's install methods, labelled as its picker labels them.
const HOST_COLLECTOR_METHOD_LABELS: Record<HostCollectorMethod, string> = {
  docker: translationKey("Docker"),
  "linux-deb": translationKey("Debian / Ubuntu"),
  "linux-rpm": translationKey("RHEL / Fedora"),
  "linux-tarball": translationKey("Linux Tarball"),
  macos: translationKey("macOS"),
  windows: translationKey("Windows"),
};

/*
 * A host's collector: the upstream otelcol-contrib, installed one of six
 * ways, with the host guide's config.yaml. That config stamps the release
 * it is for, so an upgrade saves it again from the setup guide (it holds
 * the ingestion key, which only the guide fills in) and then installs the
 * new release over the old one. A tab per install method the host's OS can
 * have.
 */
function getHostCollectorGuide(
  context: AgentUpgradeGuideContext,
): AgentUpgradeGuide {
  /*
   * A collector OneUptime installed: the same command installs the release
   * this OneUptime pins, over the old one, and the host keeps its identity
   * and its config. The host's Collector page gives the command, filled in
   * with a key picked there (On the host > Show the install command); the
   * dialog opens on that page too, so it links nowhere.
   */
  if (context.isHostCollectorManaged) {
    return {
      methods: [
        {
          label: translationKey("Install command"),
          steps: [
            {
              title: translationKey("Run the install command again"),
              description: translationKey(
                "Open this host's Collector page and select Show the install command, under On the host. Run the command on the host with the same labels: it installs the new release and keeps the host as it is in OneUptime.",
              ),
            },
          ],
        },
      ],
    };
  }

  return {
    methods: getHostCollectorMethodsForOsType(context.hostOsType).map(
      (method: HostCollectorMethod): AgentUpgradeMethod => {
        return {
          label: HOST_COLLECTOR_METHOD_LABELS[method],
          steps: [
            {
              title: translationKey("Save the new config"),
              description: translationKey(
                "Copy config.yaml from the setup guide again, with the ingestion key you pick there: it reports the new version. Copy across any change you made to yours.",
              ),
              needsSetupGuide: true,
            },
            {
              title: translationKey("Install the new release"),
              description: translationKey(
                "Run this in the folder that holds the new config.yaml.",
              ),
              code: getHostCollectorUpgradeCommand(method),
              language: getHostCollectorCommandLanguage(method),
            },
          ],
        };
      },
    ),
  };
}

function getDatabaseAgentGuide(
  context: AgentUpgradeGuideContext,
): AgentUpgradeGuide {
  const methods: Array<AgentUpgradeMethod> = [
    {
      label: translationKey("Install script"),
      steps: [
        {
          title: translationKey("Run the install script again"),
          description: translationKey(
            "Run it on the machine the agent runs on. It keeps your .env and replaces docker-compose.yml and otel-collector-config.yaml with the current ones; a file you edited is kept next to the new one as <file>.bak.<timestamp>.",
          ),
          code: getDatabaseAgentUpgradeCommand(getOneUptimeUrl(context)),
        },
      ],
      note: OUTSIDE_INSTALL_DIRECTORY,
      noteValues: { directory: DATABASE_AGENT_INSTALL_DIRECTORY },
    },
  ];

  if (context.databaseEngine) {
    methods.push({
      label: translationKey("Docker Compose"),
      steps: [
        {
          title: DOWNLOAD_LATEST_FILES,
          description: translationKey(
            "Run this in the agent's folder. Your .env stays as it is.",
          ),
          code: getDatabaseAgentDownloadCommand(
            getOneUptimeUrl(context),
            context.databaseEngine,
          ),
        },
        {
          title: translationKey("Recreate the agent"),
          description: COLLECTOR_READS_CONFIG_AT_START,
          code: DATABASE_AGENT_RECREATE_COMMAND,
        },
      ],
    });
  }

  if (context.databaseRunsInKubernetes) {
    methods.push({
      label: translationKey("Kubernetes"),
      steps: [
        {
          title: translationKey("Apply the current manifest"),
          description: translationKey(
            "Copy the Deployment from the setup guide and apply it again with kubectl apply -f. It carries the current collector version and config.",
          ),
          needsSetupGuide: true,
        },
      ],
    });
  }

  return { methods: methods };
}

function getRunnerGuide(context: AgentUpgradeGuideContext): AgentUpgradeGuide {
  return {
    methods: [
      {
        label: translationKey("Docker"),
        steps: [
          {
            title: translationKey(
              "Pull the new image and remove the running Runner",
            ),
            description: translationKey(
              "Run this on the host the Runner runs on.",
            ),
            code: getRunnerUpgradeCommand(context.serverVersion),
          },
          {
            title: translationKey("Start the Runner again"),
            description: translationKey(
              "Run the docker run command under Setup Instructions on this page. It starts the Runner on the new image with the same ID and key.",
            ),
          },
        ],
      },
    ],
  };
}

/*
 * The fields of an ECS task definition that registering it again takes:
 * the ones the setup's template sets (CloudAiAgentSetupCommands), without
 * the revision, status and dates ECS adds.
 */
const AWS_TASK_DEFINITION_FIELDS: string =
  "taskDefinition.{family:family,taskRoleArn:taskRoleArn,executionRoleArn:executionRoleArn,networkMode:networkMode,containerDefinitions:containerDefinitions,requiresCompatibilities:requiresCompatibilities,cpu:cpu,memory:memory,runtimePlatform:runtimePlatform}";

// Where the AWS command keeps the task definition (its family is the agent's name) it registers again.
const AWS_TASK_DEFINITION_FILE: string = `${CLOUD_AI_AGENT_NAME}-task-definition.json`;

/*
 * A cloud account's Cloud AI agent, started again on the release this
 * OneUptime runs (#13276), in the cloud's own shell: a new Container App
 * revision or Cloud Run revision of that release's image. ECS runs the
 * image its task definition names, the tag the setup wrote, so on AWS the
 * command registers the task definition again with that release's image
 * and moves the service to it. A build that runs no release has none to
 * move to: ECS starts the tag its task definition names again.
 */
export function getCloudAiAgentUpgradeCommand(
  resourceType: AiResourceType,
  // The release this OneUptime runs (APP_VERSION).
  serverVersion?: unknown,
): string {
  const image: string = getCloudAiAgentImage(
    getResourceAiAgentImageTag(serverVersion),
  );

  switch (resourceType) {
    case AiResourceType.AwsAccount: {
      const moveImage: string | null = getResourceAiAgentImageMoveCommand(
        serverVersion,
        AWS_TASK_DEFINITION_FILE,
      );

      if (!moveImage) {
        return `aws ecs update-service --cluster ${AWS_CLOUD_AI_AGENT_CLUSTER_NAME} --service ${AWS_CLOUD_AI_AGENT_SERVICE_NAME} --force-new-deployment > /dev/null`;
      }

      return [
        `aws ecs describe-task-definition --task-definition ${CLOUD_AI_AGENT_NAME} --query "${AWS_TASK_DEFINITION_FIELDS}" --output json > ${AWS_TASK_DEFINITION_FILE}`,
        moveImage,
        `aws ecs register-task-definition --cli-input-json file://${AWS_TASK_DEFINITION_FILE} > /dev/null`,
        `aws ecs update-service --cluster ${AWS_CLOUD_AI_AGENT_CLUSTER_NAME} --service ${AWS_CLOUD_AI_AGENT_SERVICE_NAME} --task-definition ${CLOUD_AI_AGENT_NAME} > /dev/null`,
      ].join("\n");
    }
    case AiResourceType.AzureSubscription:
      return `az containerapp update --name ${AZURE_CLOUD_AI_AGENT_APP_NAME} --resource-group ${AZURE_CLOUD_AI_AGENT_RESOURCE_GROUP} --image ${image} --revision-suffix "upgrade-$(date +%s)" --output none`;
    default:
      return `gcloud run services update ${GCP_CLOUD_AI_AGENT_SERVICE_NAME} --region "$(gcloud run services list --filter "metadata.name=${GCP_CLOUD_AI_AGENT_SERVICE_NAME}" --format "value(region)" | head -1)" --image ${image}`;
  }
}

const CLOUD_SHELL_NAMES: Partial<Record<AiResourceType, string>> = {
  [AiResourceType.AwsAccount]: translationKey("AWS CloudShell"),
  [AiResourceType.AzureSubscription]: translationKey("Azure Cloud Shell"),
  [AiResourceType.GoogleCloudProject]: translationKey("Google Cloud Shell"),
};

/*
 * A resource's AI agent, moved to the release this OneUptime runs (#13276):
 * the image its docker-compose.yml names moved to that release, then its
 * compose service pulled and recreated, from the directory of that file
 * (ResourceAiAgentInstall, the install instructions on the resource's AI
 * agent page). On a Docker or Podman host, whose collector's install
 * script starts it as a plain container, running that script again, told
 * that release's image, comes first. A cloud account's agent is started
 * again in its cloud.
 */
function getResourceAiAgentGuide(
  context: AgentUpgradeGuideContext,
): AgentUpgradeGuide {
  const resourceType: AiResourceType | null = context.resourceType || null;
  const methods: Array<AgentUpgradeMethod> = [];

  if (resourceType && isCloudAiResourceType(resourceType)) {
    return {
      methods: [
        {
          label: CLOUD_SHELL_NAMES[resourceType] || "",
          steps: [
            {
              title: translationKey(
                "Start the agent again on the release this OneUptime runs",
              ),
              description: translationKey(
                "Run this in the cloud's own shell, in the account the agent runs in.",
              ),
              code: getCloudAiAgentUpgradeCommand(
                resourceType,
                context.serverVersion,
              ),
            },
          ],
        },
      ],
    };
  }

  if (resourceType && doesInstallScriptStartResourceAiAgent(resourceType)) {
    methods.push({
      label: translationKey("Install script"),
      steps: [
        {
          title: translationKey("Run the install script again"),
          description: translationKey(
            "Run it on the host with the same settings and this one. It pulls the agent of the release this OneUptime runs and starts the agent again.",
          ),
          code: getResourceAiAgentInstallScriptImageSetting(
            context.serverVersion,
          ),
        },
      ],
    });
  }

  methods.push({
    label:
      resourceType === AiResourceType.PodmanHost
        ? translationKey("Podman Compose")
        : translationKey("Docker Compose"),
    steps: [
      {
        title: translationKey(
          "Pull the release this OneUptime runs and recreate the agent",
        ),
        description: translationKey(
          "Run this where the agent's docker-compose.yml is. It names that release's image in the file first: Compose pulls the image the file names.",
        ),
        code: getResourceAiAgentUpgradeCommand(
          resourceType,
          context.serverVersion,
        ),
      },
    ],
  });

  return { methods: methods };
}

/*
 * The Infrastructure Agent (agents/InfrastructureAgent, used by legacy
 * Server / VM monitors): upgraded through whichever package manager or
 * install script put it on the server, then restarted.
 */
function getInfrastructureAgentGuide(oneuptimeUrl: string): AgentUpgradeGuide {
  const baseUrl: string = oneuptimeUrl.replace(/\/+$/, "");

  return {
    methods: [
      {
        label: translationKey("Debian / Ubuntu (apt)"),
        steps: [
          {
            title: translationKey("Upgrade the package and restart the agent"),
            description: translationKey(
              "Run this on the server. Restart the service so the new release takes over.",
            ),
            code: "sudo apt-get update && sudo apt-get install --only-upgrade oneuptime-infrastructure-agent && sudo oneuptime-infrastructure-agent restart",
          },
        ],
      },
      {
        label: translationKey("RHEL / Fedora (dnf)"),
        steps: [
          {
            title: translationKey("Upgrade the package and restart the agent"),
            description: translationKey(
              "Run this on the server (use yum where dnf is not available).",
            ),
            code: "sudo dnf upgrade -y oneuptime-infrastructure-agent && sudo oneuptime-infrastructure-agent restart",
          },
        ],
      },
      {
        label: translationKey("macOS (Homebrew)"),
        steps: [
          {
            title: translationKey("Upgrade the formula and restart the agent"),
            description: translationKey("Run this on the Mac."),
            code: "brew upgrade oneuptime-infrastructure-agent && sudo oneuptime-infrastructure-agent restart",
          },
        ],
      },
      {
        label: translationKey("Windows (winget)"),
        steps: [
          {
            title: translationKey("Stop, upgrade and start the agent"),
            description: translationKey(
              "Run in an Administrator Command Prompt or PowerShell. Stop the service first so winget can replace the binary.",
            ),
            language: "powershell",
            code: [
              "oneuptime-infrastructure-agent stop",
              "winget upgrade --id OneUptime.InfrastructureAgent --exact",
              "oneuptime-infrastructure-agent start",
            ].join("\n"),
          },
        ],
      },
      {
        label: translationKey("Install script"),
        steps: [
          {
            title: translationKey(
              "Re-run the install script and restart the agent",
            ),
            description: translationKey(
              "Run this on the server. Your existing configuration is kept.",
            ),
            code: `curl -sSL ${baseUrl}/docs/static/scripts/infrastructure-agent/install.sh | sudo bash && sudo oneuptime-infrastructure-agent restart`,
          },
        ],
      },
    ],
  };
}

/*
 * The Android Agent (agents/AndroidAgent, Android kiosks and managed
 * devices under Hosts): upgraded over ADB with `adb install -r` or by
 * uploading the release APK to the fleet's device manager (EMM / MDM).
 */
function getAndroidAgentGuide(): AgentUpgradeGuide {
  return {
    methods: [
      {
        label: translationKey("ADB / Direct APK"),
        steps: [
          {
            title: translationKey(
              "Download the newest APK and install over the existing app",
            ),
            description: translationKey(
              "Download oneuptime-android-agent.apk from the latest OneUptime release and run this over ADB. Managed configuration and READ_LOGS permissions are kept across upgrades.",
            ),
            code: "adb install -r oneuptime-android-agent.apk",
          },
        ],
      },
      {
        label: translationKey("Device manager (EMM / MDM)"),
        steps: [
          {
            title: translationKey(
              "Upload the newest APK to your device manager",
            ),
            description: translationKey(
              "Download oneuptime-android-agent.apk from the latest OneUptime release, upload it to Esper, Intune, Workspace ONE or SOTI (or approve the update in Managed Google Play), and converge the fleet. Existing settings and permissions are preserved.",
            ),
          },
        ],
      },
    ],
  };
}

/*
 * The upgrade guide for a kind of agent, or null for a kind OneUptime does
 * not release (its version is never outdated, so nothing asks for one).
 */
// The OneUptime the commands download from: the reader's, or the placeholder.
function getOneUptimeUrl(context: AgentUpgradeGuideContext): string {
  return context.oneuptimeUrl || SETUP_GUIDE_URL_PLACEHOLDER;
}

export function getAgentUpgradeGuide(
  kind: AgentKind,
  context: AgentUpgradeGuideContext = {},
): AgentUpgradeGuide | null {
  const oneuptimeUrl: string = getOneUptimeUrl(context);

  switch (kind) {
    case AgentKind.KubernetesAgent:
      return getKubernetesAgentGuide(context);
    case AgentKind.DockerAgent:
      return getContainerAgentGuide({
        cliLabel: translationKey("Docker CLI"),
        composeLabel: translationKey("Docker Compose"),
        upgradeCommand: (method: "cli" | "compose"): string => {
          return getDockerAgentUpgradeCommand(
            method === "cli" ? "docker-cli" : "docker-compose",
            context.serverVersion,
          );
        },
      });
    case AgentKind.PodmanAgent:
      return getContainerAgentGuide({
        cliLabel: translationKey("Podman CLI"),
        composeLabel: translationKey("Podman Compose"),
        upgradeCommand: (method: "cli" | "compose"): string => {
          return getPodmanAgentUpgradeCommand(
            method === "cli" ? "podman-cli" : "podman-compose",
            context.serverVersion,
          );
        },
      });
    case AgentKind.DockerSwarmAgent:
      return getDockerSwarmAgentGuide(oneuptimeUrl);
    case AgentKind.DatabaseAgent:
      return getDatabaseAgentGuide(context);
    case AgentKind.Runner:
      return getRunnerGuide(context);
    case AgentKind.ResourceAiAgent:
      return getResourceAiAgentGuide(context);
    case AgentKind.HostCollector:
      return getHostCollectorGuide(context);
    case AgentKind.ProxmoxAgent:
      return getInstallScriptAgentGuide({
        upgrade: getProxmoxAgentUpgradeCommand(oneuptimeUrl),
        download: getProxmoxAgentDownloadCommand(oneuptimeUrl),
        recreate: PROXMOX_AGENT_RECREATE_COMMAND,
      });
    case AgentKind.OpenStackAgent:
      return getInstallScriptAgentGuide({
        upgrade: getOpenStackAgentUpgradeCommand(oneuptimeUrl),
        download: getOpenStackAgentDownloadCommand(oneuptimeUrl),
        recreate: OPENSTACK_AGENT_RECREATE_COMMAND,
        withoutDocker: getOpenStackAgentNativeUpgradeCommand(oneuptimeUrl),
      });
    case AgentKind.CephAgent:
      return getInstallScriptAgentGuide({
        upgrade: getCephAgentUpgradeCommand(oneuptimeUrl),
        download: getCephAgentDownloadCommand(oneuptimeUrl),
        recreate: CEPH_AGENT_RECREATE_COMMAND,
      });
    case AgentKind.VMwareAgent:
      return getInstallScriptAgentGuide({
        upgrade: getVMwareAgentUpgradeCommand(oneuptimeUrl),
        download: getVMwareAgentDownloadCommand(oneuptimeUrl),
        recreate: VMWARE_AGENT_RECREATE_COMMAND,
        withoutDocker: getVMwareNativeUpgradeCommand(oneuptimeUrl),
      });
    case AgentKind.StorageArrayAgent:
      return getStorageArrayAgentGuide(oneuptimeUrl);
    /*
     * One agent reads every pool of its Xen Orchestra: upgrading it from
     * any of those pools upgrades it for all of them.
     */
    case AgentKind.XcpNgAgent:
      return getInstallScriptAgentGuide({
        upgrade: getXcpNgAgentUpgradeCommand(oneuptimeUrl),
        download: getXcpNgAgentDownloadCommand(oneuptimeUrl),
        recreate: XCP_NG_AGENT_RECREATE_COMMAND,
      });
    case AgentKind.InfrastructureAgent:
      return getInfrastructureAgentGuide(oneuptimeUrl);
    case AgentKind.AndroidAgent:
      return getAndroidAgentGuide();
    default:
      return null;
  }
}
