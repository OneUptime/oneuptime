import { GuidedSetupStepProgress } from "../GuidedSetupProgress";
import { GuidedSetupResourceRow } from "../GuidedSetupResources";
import PageMap from "../../../Utils/PageMap";
import Route from "Common/Types/API/Route";
import {
  GuidedSetupKey,
  GuidedSetupResourceStatus,
} from "Common/Types/GuidedSetup/GuidedSetupRun";
import IconProp from "Common/Types/Icon/IconProp";
import ProductKey from "Common/Types/Product/ProductKey";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * GUIDED SETUP: CONNECT YOUR INFRASTRUCTURE (#11670), drawn in
 * GuidedSetupFrame like the website-down, on-call, status page, and telemetry
 * setups.
 *
 *   1. Choose what to connect: Server / Host (Linux, Windows, macOS),
 *      Kubernetes cluster, AWS / Azure / GCP cloud account, or Docker host —
 *      plus a link to the full Connect Data Sources hub for virtualization,
 *      databases, network, and storage.
 *   2. Connect and verify first data: embeds the target's real setup guide
 *      (with Ingestion Key picker and copyable install command) and watches
 *      live until the first host, cluster, cloud connection, or Docker host
 *      reports — or lets the user pick one that is already reporting.
 *
 * Pure and React-free so tests verify every target, step state, resource row,
 * and copy string without rendering a page.
 */

export const INFRASTRUCTURE_SETUP: string = GuidedSetupKey.Infrastructure;

export enum InfrastructureSetupStep {
  Choose = "choose",
  Connect = "connect",
}

export const INFRASTRUCTURE_SETUP_STEPS: ReadonlyArray<InfrastructureSetupStep> =
  [InfrastructureSetupStep.Choose, InfrastructureSetupStep.Connect];

export enum InfrastructureTarget {
  Host = "host",
  Kubernetes = "kubernetes",
  Cloud = "cloud",
  Docker = "docker",
}

export const INFRASTRUCTURE_TARGETS: ReadonlyArray<InfrastructureTarget> = [
  InfrastructureTarget.Host,
  InfrastructureTarget.Kubernetes,
  InfrastructureTarget.Cloud,
  InfrastructureTarget.Docker,
];

export const isInfrastructureTarget: (
  value: unknown,
) => value is InfrastructureTarget = (
  value: unknown,
): value is InfrastructureTarget => {
  return (
    typeof value === "string" &&
    (INFRASTRUCTURE_TARGETS as ReadonlyArray<string>).includes(value)
  );
};

export interface InfrastructureTargetOption {
  target: InfrastructureTarget;
  product: ProductKey;
  title: string;
  description: string;
  resourceKindLabel: string;
  viewText: string;
  listPageMap: PageMap;
  viewPageMap: PageMap;
  icon: IconProp;
  iconBackgroundClassName: string;
  iconColorClassName: string;
}

export const INFRASTRUCTURE_TARGET_OPTIONS: ReadonlyArray<InfrastructureTargetOption> =
  [
    {
      target: InfrastructureTarget.Host,
      product: ProductKey.Hosts,
      title: translationKey("Server or VM"),
      description: translationKey(
        "Install the host collector on Linux, Windows, or macOS with one command.",
      ),
      resourceKindLabel: translationKey("Host"),
      viewText: translationKey("View host"),
      listPageMap: PageMap.HOSTS,
      viewPageMap: PageMap.HOST_VIEW,
      icon: IconProp.ServerStack,
      iconBackgroundClassName: "bg-cyan-50 ring-1 ring-inset ring-cyan-200",
      iconColorClassName: "text-cyan-600",
    },
    {
      target: InfrastructureTarget.Kubernetes,
      product: ProductKey.Kubernetes,
      title: translationKey("Kubernetes Cluster"),
      description: translationKey(
        "Deploy the OneUptime Kubernetes agent with Helm for nodes, pods, and logs.",
      ),
      resourceKindLabel: translationKey("Kubernetes Cluster"),
      viewText: translationKey("View cluster"),
      listPageMap: PageMap.KUBERNETES_CLUSTERS,
      viewPageMap: PageMap.KUBERNETES_CLUSTER_VIEW,
      icon: IconProp.Kubernetes,
      iconBackgroundClassName: "bg-blue-50 ring-1 ring-inset ring-blue-200",
      iconColorClassName: "text-blue-600",
    },
    {
      target: InfrastructureTarget.Cloud,
      product: ProductKey.Cloud,
      title: translationKey("Cloud Account (AWS, Azure, GCP)"),
      description: translationKey(
        "Connect a cloud account with read-only access to discover resources and metrics.",
      ),
      resourceKindLabel: translationKey("Cloud Account"),
      viewText: translationKey("View cloud account"),
      listPageMap: PageMap.CLOUD_CONNECT,
      viewPageMap: PageMap.CLOUD_ACCOUNT_VIEW,
      icon: IconProp.Cloud,
      iconBackgroundClassName: "bg-sky-50 ring-1 ring-inset ring-sky-200",
      iconColorClassName: "text-sky-600",
    },
    {
      target: InfrastructureTarget.Docker,
      product: ProductKey.Docker,
      title: translationKey("Docker Host"),
      description: translationKey(
        "Run the OneUptime Docker agent to collect container metrics and logs.",
      ),
      resourceKindLabel: translationKey("Docker Host"),
      viewText: translationKey("View Docker host"),
      listPageMap: PageMap.DOCKER_HOSTS,
      viewPageMap: PageMap.DOCKER_HOST_VIEW,
      icon: IconProp.Docker,
      iconBackgroundClassName: "bg-indigo-50 ring-1 ring-inset ring-indigo-200",
      iconColorClassName: "text-indigo-600",
    },
  ];

export function getInfrastructureTargetOption(
  target: InfrastructureTarget,
): InfrastructureTargetOption {
  return INFRASTRUCTURE_TARGET_OPTIONS.find(
    (option: InfrastructureTargetOption): boolean => {
      return option.target === target;
    },
  )!;
}

// Target options available on this server (leaving out products switched off on the server).
export function getAvailableInfrastructureTargets(
  offProducts: ReadonlyArray<ProductKey>,
): Array<InfrastructureTargetOption> {
  return INFRASTRUCTURE_TARGET_OPTIONS.filter(
    (option: InfrastructureTargetOption): boolean => {
      return !offProducts.includes(option.product);
    },
  );
}

export enum InfrastructureSetupRunValue {
  Target = "target",
  ResourceId = "resourceId",
  ResourceName = "resourceName",
}

export const INFRASTRUCTURE_SETUP_COPY: Readonly<{
  pageTitle: string;
  pageDescription: string;
  chooseTitle: string;
  chooseDescription: string;
  chooseOutcome: string;
  chooseHelp: string;
  browseAllSources: string;
  connectTitle: string;
  connectDescription: string;
  connectOutcome: string;
  connectHostHelp: string;
  connectKubernetesHelp: string;
  connectCloudHelp: string;
  connectDockerHelp: string;
  openCloudConnect: string;
  waitTitle: string;
  existingTitle: string;
  existingHelp: string;
  useResource: string;
  changeTarget: string;
  continueButton: string;
  connectedLine: string;
  receivingData: string;
  selectedTargetLabel: string;
  summaryTitle: string;
  summaryType: string;
  summaryResource: string;
  summaryStatus: string;
  summaryStatusConnected: string;
  summaryNext: string;
  nextOpenResource: string;
  nextViewFleet: string;
  nextConnectMore: string;
  nextCreateMonitor: string;
  startOver: string;
}> = {
  pageTitle: translationKey("Connect your servers, Kubernetes or cloud"),
  pageDescription: translationKey(
    "Guided setup: pick what you want to watch, install the collector or connection, and confirm data arrives.",
  ),
  chooseTitle: translationKey("Choose what to connect"),
  chooseDescription: translationKey(
    "Pick a server, Kubernetes cluster, cloud account, or Docker host to start with.",
  ),
  chooseOutcome: translationKey("Pick your first infrastructure source."),
  chooseHelp: translationKey(
    "Pick what you want to connect first. You can add more servers, clusters, or cloud accounts any time.",
  ),
  browseAllSources: translationKey(
    "Connecting something else? Browse all data sources",
  ),
  connectTitle: translationKey("Connect and verify first data"),
  connectDescription: translationKey(
    "Follow the setup steps and wait for OneUptime to confirm the first metrics or sync arrived.",
  ),
  connectOutcome: translationKey(
    "Your infrastructure reports live metrics and status to OneUptime.",
  ),
  connectHostHelp: translationKey(
    "Run the command below on your Linux, Windows, or macOS server. OneUptime detects it automatically once the collector connects.",
  ),
  connectKubernetesHelp: translationKey(
    "Install the OneUptime Kubernetes agent with Helm. OneUptime confirms your cluster as soon as the agent reports.",
  ),
  connectCloudHelp: translationKey(
    "Open Cloud Connections to authorize AWS, Azure, or Google Cloud with read-only access. This step completes once your connection appears.",
  ),
  connectDockerHelp: translationKey(
    "Run the OneUptime Docker agent on your host. OneUptime detects the host automatically once metrics arrive.",
  ),
  openCloudConnect: translationKey("Connect AWS, Azure, or Google Cloud"),
  waitTitle: translationKey("Waiting for first data"),
  existingTitle: translationKey("Already connected?"),
  existingHelp: translationKey("Pick one that is already reporting:"),
  useResource: translationKey("Use {{name}}"),
  changeTarget: translationKey("Change target"),
  continueButton: translationKey("Continue"),
  connectedLine: translationKey("{{name}} is connected and reporting."),
  receivingData: translationKey("Connected"),
  selectedTargetLabel: translationKey("Source"),
  summaryTitle: translationKey("{{name}} is connected"),
  summaryType: translationKey("Type"),
  summaryResource: translationKey("Connected resource"),
  summaryStatus: translationKey("Status"),
  summaryStatusConnected: translationKey("Reporting data to OneUptime"),
  summaryNext: translationKey("What's next"),
  nextOpenResource: translationKey("Open {{name}}"),
  nextViewFleet: translationKey("View all agents & connections in Fleet"),
  nextConnectMore: translationKey("Connect another data source"),
  nextCreateMonitor: translationKey("Set up uptime monitoring"),
  startOver: translationKey("Connect another infrastructure source"),
};

export interface InfrastructureSetupProgressFacts {
  target: InfrastructureTarget | null;
  hasConnectedResource: boolean;
}

export function getInfrastructureSetupProgress(
  facts: InfrastructureSetupProgressFacts,
): Array<GuidedSetupStepProgress> {
  return [
    {
      key: InfrastructureSetupStep.Choose,
      isDone: facts.target !== null,
    },
    {
      key: InfrastructureSetupStep.Connect,
      isDone: facts.target !== null && facts.hasConnectedResource,
    },
  ];
}

export function isInfrastructureSetupFinished(
  facts: InfrastructureSetupProgressFacts,
): boolean {
  return facts.target !== null && facts.hasConnectedResource;
}

export interface InfrastructureSetupRowFacts {
  target: InfrastructureTarget | null;
  targetTitle?: string | undefined;
  resource: { id: string; name: string } | null;
  resourceRoute?: Route | undefined;
}

export function getInfrastructureChooseRows(
  facts: InfrastructureSetupRowFacts,
): Array<GuidedSetupResourceRow> {
  return [
    {
      key: "target",
      stepKey: InfrastructureSetupStep.Choose,
      kind: INFRASTRUCTURE_SETUP_COPY.selectedTargetLabel,
      name: facts.targetTitle || undefined,
      status: facts.target
        ? GuidedSetupResourceStatus.Created
        : GuidedSetupResourceStatus.Waiting,
    },
  ];
}

export function getInfrastructureConnectRows(
  facts: InfrastructureSetupRowFacts,
): Array<GuidedSetupResourceRow> {
  const option: InfrastructureTargetOption | null = facts.target
    ? getInfrastructureTargetOption(facts.target)
    : null;

  return [
    {
      key: "resource",
      stepKey: InfrastructureSetupStep.Connect,
      kind: option
        ? option.resourceKindLabel
        : INFRASTRUCTURE_SETUP_COPY.selectedTargetLabel,
      name: facts.resource?.name || undefined,
      status: facts.resource
        ? GuidedSetupResourceStatus.Created
        : GuidedSetupResourceStatus.Waiting,
      statusText: facts.resource
        ? INFRASTRUCTURE_SETUP_COPY.receivingData
        : undefined,
      route: facts.resource ? facts.resourceRoute : undefined,
    },
  ];
}
