import { HOME_ROW_CARD_BODY_CLASS_NAME } from "./HomeRowCard";
import AppLink from "../AppLink/AppLink";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import useProjectProducts from "../../Utils/ProjectProducts/UseProjectProducts";
import { ProjectProductsState } from "../../Utils/ProjectProducts/ProjectProductsStore";
import Route from "Common/Types/API/Route";
import { CloudResourceKind } from "Common/Types/Cloud/CloudResourceKind";
import ProductKey from "Common/Types/Product/ProductKey";
import { getProductsInUse } from "Common/Types/Product/ProductUsage";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import {
  ICON_COLOR_CLASSES,
  IconColorClasses,
} from "Common/UI/Components/Navbar/NavBarMenuModal";
import UiAnalytics from "Common/UI/Utils/Analytics";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import CloudAccount from "Common/Models/DatabaseModels/CloudAccount";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import Form from "Common/Models/DatabaseModels/Form";
import Host from "Common/Models/DatabaseModels/Host";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import MessageQueue from "Common/Models/DatabaseModels/MessageQueue";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import ServerlessFunction from "Common/Models/DatabaseModels/ServerlessFunction";
import Service from "Common/Models/DatabaseModels/Service";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * What the project is made of: the seven core resources (monitors, status
 * pages, on-call policies, SLOs, services, dashboards and workflows), plus
 * any other product the project actively uses (Hosts, Kubernetes, Cloud,
 * Databases, RUM, Security Events, Data Observability, Runbooks, Code,
 * Logs, Metrics, Traces, etc. — #11668). A count of zero on a core resource
 * says "Set up" instead, so the same card that shows an experienced team
 * their inventory shows a new one what is still missing.
 *
 * Monitors and SLOs are already counted in Home's batch; the other five core
 * resources are counted here, in parallel. Active dynamic resources are
 * counted only when their product is in use and visible, so simple projects
 * pay zero extra queries. Each count stands alone: a role that may not read
 * one product loses that row, not the card.
 *
 * A product the project hides (Project Settings > Products, #6814) or the
 * server switched off (#6815) is left out, as it is from the rest of Home.
 */

export enum ProjectResourceKey {
  Monitors = "monitors",
  StatusPages = "status-pages",
  OnCallPolicies = "on-call-policies",
  Slos = "slos",
  Services = "services",
  Dashboards = "dashboards",
  Workflows = "workflows",
  // Dynamically surfaced when the product is in use (#11668).
  Hosts = "hosts",
  Kubernetes = "kubernetes",
  Docker = "docker",
  DockerSwarm = "docker-swarm",
  Podman = "podman",
  Proxmox = "proxmox",
  OpenStack = "openstack",
  VMware = "vmware",
  XcpNg = "xcp-ng",
  Ceph = "ceph",
  StorageArrays = "storage-arrays",
  Network = "network",
  IoT = "iot",
  Cloud = "cloud",
  AppPlatforms = "app-platforms",
  Serverless = "serverless",
  Databases = "databases",
  Queues = "queues",
  Rum = "rum",
  Inventory = "inventory",
  Code = "code",
  Runbooks = "runbooks",
  Forms = "forms",
  SecurityEvents = "security-events",
  DataSecurity = "data-security",
  DataObservability = "data-observability",
  Logs = "logs",
  Metrics = "metrics",
  Traces = "traces",
  Profiles = "profiles",
  Exceptions = "exceptions",
  Llm = "llm",
  Topology = "topology",
  AiInsights = "ai-insights",
}

export interface ProjectResourceDefinition {
  key: ProjectResourceKey;
  // The product it belongs to: its row goes when the project hides it.
  product: ProductKey;
  title: string;
  icon: IconProp;
  // The products menu's colour for the product (NavigationItems).
  iconColor: string;
  pageMap: PageMap;
  /*
   * Counts the resource for the project; undefined for the ones Home's batch
   * counts already or status-only active products (telemetry / multi-source).
   */
  count?: ((projectId: ObjectID) => Promise<number>) | undefined;
  /*
   * When true, the product is active via telemetry milestones or multi-source
   * ingestion rather than a single countable record table: displays "Active".
   */
  isStatusOnly?: boolean | undefined;
}

/*
 * Archived records are left out, as their lists leave them out: the number
 * is what the reader finds when they open the list.
 */
export const PROJECT_RESOURCES: Array<ProjectResourceDefinition> = [
  {
    key: ProjectResourceKey.Monitors,
    product: ProductKey.Monitors,
    title: translationKey("Monitors"),
    icon: IconProp.AltGlobe,
    iconColor: "blue",
    pageMap: PageMap.MONITORS,
  },
  {
    key: ProjectResourceKey.StatusPages,
    product: ProductKey.StatusPages,
    title: translationKey("Status Pages"),
    icon: IconProp.CheckCircle,
    iconColor: "emerald",
    pageMap: PageMap.STATUS_PAGES,
    count: (projectId: ObjectID): Promise<number> => {
      return ModelAPI.count<StatusPage>({
        modelType: StatusPage,
        query: { projectId: projectId, isArchived: false },
      });
    },
  },
  {
    key: ProjectResourceKey.OnCallPolicies,
    product: ProductKey.OnCall,
    title: translationKey("On-Call Policies"),
    icon: IconProp.Call,
    iconColor: "stone",
    pageMap: PageMap.ON_CALL_DUTY_POLICIES,
    count: (projectId: ObjectID): Promise<number> => {
      return ModelAPI.count<OnCallDutyPolicy>({
        modelType: OnCallDutyPolicy,
        query: { projectId: projectId, isArchived: false },
      });
    },
  },
  {
    key: ProjectResourceKey.Slos,
    product: ProductKey.Slos,
    title: translationKey("SLOs"),
    icon: IconProp.Gauge,
    iconColor: "violet",
    pageMap: PageMap.SLOS,
  },
  {
    key: ProjectResourceKey.Services,
    product: ProductKey.Services,
    title: translationKey("Services"),
    icon: IconProp.SquareStack,
    iconColor: "indigo",
    pageMap: PageMap.SERVICES,
    count: (projectId: ObjectID): Promise<number> => {
      return ModelAPI.count<Service>({
        modelType: Service,
        query: { projectId: projectId, isArchived: false },
      });
    },
  },
  {
    key: ProjectResourceKey.Dashboards,
    product: ProductKey.Dashboards,
    title: translationKey("Dashboards"),
    icon: IconProp.ChartPie,
    iconColor: "indigo",
    pageMap: PageMap.DASHBOARDS,
    count: (projectId: ObjectID): Promise<number> => {
      return ModelAPI.count<Dashboard>({
        modelType: Dashboard,
        query: { projectId: projectId, isArchived: false },
      });
    },
  },
  {
    key: ProjectResourceKey.Workflows,
    product: ProductKey.Workflows,
    title: translationKey("Workflows"),
    icon: IconProp.Workflow,
    iconColor: "sky",
    pageMap: PageMap.WORKFLOWS,
    count: (projectId: ObjectID): Promise<number> => {
      return ModelAPI.count<Workflow>({
        modelType: Workflow,
        query: { projectId: projectId, isArchived: false },
      });
    },
  },
];

/*
 * Additional products surfaced dynamically when the project actively uses
 * them (#11668), keeping the card concise for simple projects while showing
 * infrastructure, cloud, observability, security, and automation teams what
 * is actually running in their workspace.
 */
export const DYNAMIC_PROJECT_RESOURCES: ReadonlyArray<ProjectResourceDefinition> =
  [
    {
      key: ProjectResourceKey.Hosts,
      product: ProductKey.Hosts,
      title: translationKey("Hosts"),
      icon: IconProp.Server,
      iconColor: "slate",
      pageMap: PageMap.HOSTS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<Host>({
          modelType: Host,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Kubernetes,
      product: ProductKey.Kubernetes,
      title: translationKey("Kubernetes"),
      icon: IconProp.Kubernetes,
      iconColor: "blue",
      pageMap: PageMap.KUBERNETES_CLUSTERS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<KubernetesCluster>({
          modelType: KubernetesCluster,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Docker,
      product: ProductKey.Docker,
      title: translationKey("Docker"),
      icon: IconProp.Docker,
      iconColor: "blue",
      pageMap: PageMap.DOCKER_HOSTS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<DockerHost>({
          modelType: DockerHost,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.DockerSwarm,
      product: ProductKey.DockerSwarm,
      title: translationKey("Docker Swarm"),
      icon: IconProp.DockerSwarm,
      iconColor: "blue",
      pageMap: PageMap.DOCKER_SWARM_CLUSTERS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<DockerSwarmCluster>({
          modelType: DockerSwarmCluster,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Podman,
      product: ProductKey.Podman,
      title: translationKey("Podman"),
      icon: IconProp.Podman,
      iconColor: "blue",
      pageMap: PageMap.PODMAN_HOSTS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<PodmanHost>({
          modelType: PodmanHost,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Proxmox,
      product: ProductKey.Proxmox,
      title: translationKey("Proxmox"),
      icon: IconProp.Proxmox,
      iconColor: "blue",
      pageMap: PageMap.PROXMOX_CLUSTERS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<ProxmoxCluster>({
          modelType: ProxmoxCluster,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.OpenStack,
      product: ProductKey.OpenStack,
      title: translationKey("OpenStack"),
      icon: IconProp.ServerStack,
      iconColor: "blue",
      pageMap: PageMap.OPENSTACK_CLOUDS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<OpenStackCloud>({
          modelType: OpenStackCloud,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.VMware,
      product: ProductKey.VMware,
      title: translationKey("VMware"),
      icon: IconProp.VMware,
      iconColor: "blue",
      pageMap: PageMap.VMWARE_VCENTERS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<VMwareVCenter>({
          modelType: VMwareVCenter,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.XcpNg,
      product: ProductKey.XcpNg,
      title: translationKey("XCP-ng"),
      icon: IconProp.XcpNg,
      iconColor: "blue",
      pageMap: PageMap.XCP_NG_POOLS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<XcpNgPool>({
          modelType: XcpNgPool,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Ceph,
      product: ProductKey.Ceph,
      title: translationKey("Ceph"),
      icon: IconProp.Ceph,
      iconColor: "blue",
      pageMap: PageMap.CEPH_CLUSTERS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<CephCluster>({
          modelType: CephCluster,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.StorageArrays,
      product: ProductKey.StorageArrays,
      title: translationKey("Storage Arrays"),
      icon: IconProp.StorageArray,
      iconColor: "blue",
      pageMap: PageMap.STORAGE_ARRAYS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<StorageArray>({
          modelType: StorageArray,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Network,
      product: ProductKey.Network,
      title: translationKey("Network"),
      icon: IconProp.Signal,
      iconColor: "indigo",
      pageMap: PageMap.NETWORK_OVERVIEW,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<NetworkDevice>({
          modelType: NetworkDevice,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.IoT,
      product: ProductKey.IoT,
      title: translationKey("IoT"),
      icon: IconProp.IoT,
      iconColor: "blue",
      pageMap: PageMap.IOT_FLEETS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<IoTFleet>({
          modelType: IoTFleet,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Cloud,
      product: ProductKey.Cloud,
      title: translationKey("Cloud"),
      icon: IconProp.Cloud,
      iconColor: "blue",
      pageMap: PageMap.CLOUD_OVERVIEW,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<CloudAccount>({
          modelType: CloudAccount,
          query: { projectId: projectId },
        });
      },
    },
    {
      key: ProjectResourceKey.AppPlatforms,
      product: ProductKey.AppPlatforms,
      title: translationKey("App Platforms"),
      icon: IconProp.RocketLaunch,
      iconColor: "blue",
      pageMap: PageMap.APP_PLATFORMS_OVERVIEW,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<CloudResource>({
          modelType: CloudResource,
          query: {
            projectId: projectId,
            cloudResourceKind: CloudResourceKind.Environment,
            isArchived: false,
          },
        });
      },
    },
    {
      key: ProjectResourceKey.Serverless,
      product: ProductKey.Serverless,
      title: translationKey("Serverless"),
      icon: IconProp.Bolt,
      iconColor: "blue",
      pageMap: PageMap.SERVERLESS_FUNCTIONS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<ServerlessFunction>({
          modelType: ServerlessFunction,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Databases,
      product: ProductKey.Databases,
      title: translationKey("Databases"),
      icon: IconProp.Database,
      iconColor: "indigo",
      pageMap: PageMap.DATABASE_SERVERS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<DatabaseServer>({
          modelType: DatabaseServer,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Queues,
      product: ProductKey.Queues,
      title: translationKey("Queues"),
      icon: IconProp.QueueList,
      iconColor: "indigo",
      pageMap: PageMap.MESSAGE_QUEUES,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<MessageQueue>({
          modelType: MessageQueue,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Rum,
      product: ProductKey.Rum,
      title: translationKey("Real User Monitoring"),
      icon: IconProp.Globe,
      iconColor: "blue",
      pageMap: PageMap.RUM_APPLICATIONS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<RumApplication>({
          modelType: RumApplication,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Inventory,
      product: ProductKey.Inventory,
      title: translationKey("Inventory"),
      icon: IconProp.Cube,
      iconColor: "indigo",
      pageMap: PageMap.INVENTORY,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<InventoryItem>({
          modelType: InventoryItem,
          query: { projectId: projectId, isArchived: false },
        });
      },
    },
    {
      key: ProjectResourceKey.Code,
      product: ProductKey.Code,
      title: translationKey("Code"),
      icon: IconProp.Code,
      iconColor: "violet",
      pageMap: PageMap.CODE,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<CodeRepository>({
          modelType: CodeRepository,
          query: { projectId: projectId },
        });
      },
    },
    {
      key: ProjectResourceKey.Runbooks,
      product: ProductKey.Runbooks,
      title: translationKey("Runbooks"),
      icon: IconProp.BookOpen,
      iconColor: "teal",
      pageMap: PageMap.RUNBOOKS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<Runbook>({
          modelType: Runbook,
          query: { projectId: projectId },
        });
      },
    },
    {
      key: ProjectResourceKey.Forms,
      product: ProductKey.Forms,
      title: translationKey("Forms"),
      icon: IconProp.ClipboardDocumentList,
      iconColor: "teal",
      pageMap: PageMap.FORMS,
      count: (projectId: ObjectID): Promise<number> => {
        return ModelAPI.count<Form>({
          modelType: Form,
          query: { projectId: projectId },
        });
      },
    },
    {
      key: ProjectResourceKey.SecurityEvents,
      product: ProductKey.SecurityEvents,
      title: translationKey("Security Events"),
      icon: IconProp.ShieldExclamation,
      iconColor: "rose",
      pageMap: PageMap.SECURITY_EVENTS_OVERVIEW,
      isStatusOnly: true,
    },
    {
      key: ProjectResourceKey.DataSecurity,
      product: ProductKey.DataSecurity,
      title: translationKey("Data Security"),
      icon: IconProp.ShieldCheck,
      iconColor: "violet",
      pageMap: PageMap.DATA_SECURITY_OVERVIEW,
      isStatusOnly: true,
    },
    {
      key: ProjectResourceKey.DataObservability,
      product: ProductKey.DataObservability,
      title: translationKey("Data Observability"),
      icon: IconProp.TableCells,
      iconColor: "cyan",
      pageMap: PageMap.DATA_OBSERVABILITY_OVERVIEW,
      isStatusOnly: true,
    },
    {
      key: ProjectResourceKey.Logs,
      product: ProductKey.Logs,
      title: translationKey("Logs"),
      icon: IconProp.Logs,
      iconColor: "amber",
      pageMap: PageMap.LOGS,
      isStatusOnly: true,
    },
    {
      key: ProjectResourceKey.Metrics,
      product: ProductKey.Metrics,
      title: translationKey("Metrics"),
      icon: IconProp.Heartbeat,
      iconColor: "purple",
      pageMap: PageMap.METRICS,
      isStatusOnly: true,
    },
    {
      key: ProjectResourceKey.Traces,
      product: ProductKey.Traces,
      title: translationKey("Traces"),
      icon: IconProp.Waterfall,
      iconColor: "yellow",
      pageMap: PageMap.TRACES,
      isStatusOnly: true,
    },
    {
      key: ProjectResourceKey.Profiles,
      product: ProductKey.Profiles,
      title: translationKey("Profiles"),
      icon: IconProp.Fire,
      iconColor: "red",
      pageMap: PageMap.PROFILES,
      isStatusOnly: true,
    },
    {
      key: ProjectResourceKey.Exceptions,
      product: ProductKey.Exceptions,
      title: translationKey("Exceptions"),
      icon: IconProp.Bug,
      iconColor: "orange",
      pageMap: PageMap.EXCEPTIONS,
      isStatusOnly: true,
    },
    {
      key: ProjectResourceKey.Llm,
      product: ProductKey.Llm,
      title: translationKey("AI / LLM"),
      icon: IconProp.Sparkles,
      iconColor: "violet",
      pageMap: PageMap.LLM,
      isStatusOnly: true,
    },
    {
      key: ProjectResourceKey.Topology,
      product: ProductKey.Topology,
      title: translationKey("Topology"),
      icon: IconProp.FlowDiagram,
      iconColor: "indigo",
      pageMap: PageMap.TOPOLOGY,
      isStatusOnly: true,
    },
    {
      key: ProjectResourceKey.AiInsights,
      product: ProductKey.AIInsights,
      title: translationKey("AI Insights"),
      icon: IconProp.LightBulb,
      iconColor: "violet",
      pageMap: PageMap.AI_INSIGHTS,
      isStatusOnly: true,
    },
  ];

const fetchDynamicResourceCounts: (
  projectId: ObjectID,
  resources: ReadonlyArray<ProjectResourceDefinition>,
) => Promise<Array<[ProjectResourceKey, number | undefined]>> = async (
  projectId: ObjectID,
  resources: ReadonlyArray<ProjectResourceDefinition>,
): Promise<Array<[ProjectResourceKey, number | undefined]>> => {
  return await Promise.all(
    resources.map(
      async (
        resource: ProjectResourceDefinition,
      ): Promise<[ProjectResourceKey, number | undefined]> => {
        try {
          return [resource.key, await resource.count!(projectId)];
        } catch {
          return [resource.key, undefined];
        }
      },
    ),
  );
};

/*
 * A count per resource key: a number, null while it is being read, or
 * undefined when it could not be read (the row is then left out).
 */
export type ProjectResourceCounts = Partial<
  Record<ProjectResourceKey, number | null | undefined>
>;

export interface ComponentProps {
  projectId: ObjectID;
  // From Home's batch: null while it loads, undefined when it failed.
  totalMonitors: number | null | undefined;
  totalSlos: number | null | undefined;
  // Bumped by Home's Refresh, to count again.
  refreshKey?: number | undefined;
}

const ProjectResources: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const projectIdString: string = props.projectId.toString();
  const products: ProjectProductsState = useProjectProducts(projectIdString);

  const [counts, setCounts] = useState<ProjectResourceCounts>({});
  const [dynamicCounts, setDynamicCounts] = useState<ProjectResourceCounts>({});

  const inUseProducts: Array<ProductKey> = getProductsInUse(
    products.answer.usage,
  );
  const activeDynamicResources: Array<ProjectResourceDefinition> =
    DYNAMIC_PROJECT_RESOURCES.filter(
      (resource: ProjectResourceDefinition): boolean => {
        return (
          inUseProducts.includes(resource.product) &&
          !products.answer.hidden.includes(resource.product) &&
          !(products.answer.offOnServer || {})[resource.product]
        );
      },
    );
  const activeDynamicCountable: Array<ProjectResourceDefinition> =
    activeDynamicResources.filter(
      (resource: ProjectResourceDefinition): boolean => {
        return Boolean(resource.count);
      },
    );
  const dynamicCountableKey: string = activeDynamicCountable
    .map((resource: ProjectResourceDefinition): string => {
      return resource.key;
    })
    .join(",");

  useEffect(() => {
    let isCurrent: boolean = true;
    const projectId: ObjectID = new ObjectID(projectIdString);

    const loading: ProjectResourceCounts = {};

    for (const resource of PROJECT_RESOURCES) {
      if (resource.count) {
        loading[resource.key] = null;
      }
    }

    setCounts(loading);

    Promise.all(
      PROJECT_RESOURCES.filter(
        (resource: ProjectResourceDefinition): boolean => {
          return Boolean(resource.count);
        },
      ).map(
        async (
          resource: ProjectResourceDefinition,
        ): Promise<[ProjectResourceKey, number | undefined]> => {
          try {
            return [resource.key, await resource.count!(projectId)];
          } catch {
            // Not readable by this role, or not reachable: leave the row out.
            return [resource.key, undefined];
          }
        },
      ),
    )
      .then((results: Array<[ProjectResourceKey, number | undefined]>) => {
        if (!isCurrent) {
          return;
        }

        const next: ProjectResourceCounts = {};

        for (const [key, value] of results) {
          next[key] = value;
        }

        setCounts(next);
      })
      .catch(() => {
        // every count catches its own failure.
      });

    return () => {
      isCurrent = false;
    };
  }, [projectIdString, props.refreshKey]);

  // Count active dynamic resources only when their products are in use.
  useEffect(() => {
    if (!dynamicCountableKey) {
      setDynamicCounts({});
      return undefined;
    }

    let isCurrent: boolean = true;
    const projectId: ObjectID = new ObjectID(projectIdString);
    const keys: Array<string> = dynamicCountableKey.split(",");
    const resourcesToCount: Array<ProjectResourceDefinition> =
      DYNAMIC_PROJECT_RESOURCES.filter(
        (resource: ProjectResourceDefinition): boolean => {
          return Boolean(resource.count) && keys.includes(resource.key);
        },
      );

    const loading: ProjectResourceCounts = {};

    for (const resource of resourcesToCount) {
      loading[resource.key] = null;
    }

    setDynamicCounts(loading);

    fetchDynamicResourceCounts(projectId, resourcesToCount)
      .then((results: Array<[ProjectResourceKey, number | undefined]>) => {
        if (!isCurrent) {
          return;
        }

        const next: ProjectResourceCounts = {};

        for (const [key, value] of results) {
          next[key] = value;
        }

        setDynamicCounts(next);
      })
      .catch(() => {
        // every count catches its own failure.
      });

    return () => {
      isCurrent = false;
    };
  }, [projectIdString, props.refreshKey, dynamicCountableKey]);

  const countOf: (
    resource: ProjectResourceDefinition,
  ) => number | null | undefined = (
    resource: ProjectResourceDefinition,
  ): number | null | undefined => {
    if (resource.key === ProjectResourceKey.Monitors) {
      return props.totalMonitors;
    }

    if (resource.key === ProjectResourceKey.Slos) {
      return props.totalSlos;
    }

    if (resource.isStatusOnly) {
      return null;
    }

    if (Object.prototype.hasOwnProperty.call(counts, resource.key)) {
      return counts[resource.key];
    }

    return dynamicCounts[resource.key];
  };

  const visibleCoreResources: Array<ProjectResourceDefinition> =
    PROJECT_RESOURCES.filter((resource: ProjectResourceDefinition): boolean => {
      // A count that failed hides its row; a loading one keeps it.
      return (
        countOf(resource) !== undefined &&
        !products.answer.hidden.includes(resource.product) &&
        // Switched off on the server (#6815): not the project's to show.
        !(products.answer.offOnServer || {})[resource.product]
      );
    });

  const visibleDynamicResources: Array<ProjectResourceDefinition> =
    activeDynamicResources.filter(
      (resource: ProjectResourceDefinition): boolean => {
        return resource.isStatusOnly || countOf(resource) !== undefined;
      },
    );

  const visibleResources: Array<ProjectResourceDefinition> = [
    ...visibleCoreResources,
    ...visibleDynamicResources,
  ];

  return (
    <div data-testid="home-project-resources">
      {/*
       * The last card of Home's side column - when nothing is scheduled -
       * runs down to the end of the row, level with Needs attention.
       */}
      <Card
        fillHeight={true}
        title="Your project"
        description="What is set up in this project. Open one to manage it."
        headerLayout="stacked"
        bodyClassName={HOME_ROW_CARD_BODY_CLASS_NAME}
      >
        <ul className="divide-y divide-gray-100 border-t border-gray-100">
          {visibleResources.map(
            (resource: ProjectResourceDefinition): ReactElement => {
              const count: number | null | undefined = countOf(resource);
              const colors: IconColorClasses =
                ICON_COLOR_CLASSES[resource.iconColor] ||
                ICON_COLOR_CLASSES["indigo"]!;
              const isEmpty: boolean = !resource.isStatusOnly && count === 0;

              return (
                <li key={resource.key}>
                  <AppLink
                    to={RouteUtil.populateRouteParams(
                      RouteMap[resource.pageMap] as Route,
                    )}
                    onNavigateComplete={() => {
                      UiAnalytics.capture("dashboard/home/resource-opened", {
                        projectId: projectIdString,
                        resource: resource.key,
                        isEmpty: isEmpty,
                      });
                    }}
                    className="group flex items-center gap-3 px-5 py-2.5 transition-colors duration-150 ease-out hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 md:px-6"
                  >
                    <span
                      data-testid={`home-resource-${resource.key}`}
                      className="flex min-w-0 flex-1 items-center gap-3"
                    >
                      <span
                        className={`flex h-8 w-8 flex-none items-center justify-center rounded-lg ring-1 ring-inset ${colors.bg} ${colors.ring}`}
                      >
                        <Icon
                          icon={resource.icon}
                          className={`h-4 w-4 ${colors.text}`}
                        />
                      </span>
                      <span className="min-w-0 flex-1 truncate text-sm font-medium text-gray-900">
                        {translator.translateText(resource.title)}
                      </span>
                      {resource.isStatusOnly ? (
                        <span
                          data-testid={`home-resource-${resource.key}-active`}
                          className="flex-none text-xs font-medium text-emerald-600"
                        >
                          {translator.translateText("Active")}
                        </span>
                      ) : count === null ? (
                        <span
                          data-testid={`home-resource-${resource.key}-loading`}
                          className="h-4 w-6 flex-none motion-safe:animate-pulse rounded bg-gray-100"
                        ></span>
                      ) : isEmpty ? (
                        <span
                          data-testid={`home-resource-${resource.key}-set-up`}
                          className="ou-animate-fade-in flex-none text-xs font-medium text-indigo-600"
                        >
                          {translator.translateText("Set up")}
                        </span>
                      ) : (
                        <span
                          data-testid={`home-resource-${resource.key}-count`}
                          className="ou-animate-fade-in flex-none text-sm font-semibold tabular-nums text-gray-700"
                        >
                          {translator.formatNumber(count || 0)}
                        </span>
                      )}
                    </span>
                    <Icon
                      icon={IconProp.ChevronRight}
                      className="h-4 w-4 flex-none text-gray-400 transition-transform duration-150 ease-out motion-reduce:transition-none group-hover:translate-x-0.5 [&:dir(rtl)]:group-hover:-translate-x-0.5"
                    />
                  </AppLink>
                </li>
              );
            },
          )}
        </ul>
      </Card>
    </div>
  );
};

export default ProjectResources;
