import { UsedByRowKind } from "Common/Types/UsedBy/UsedBy";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHAT AN AI INSIGHT IS ABOUT WHEN IT IS NO SERVICE.
 *
 * An insight says what it is about by its kind (resourceType, the resource's
 * table) and its ID (resourceId). A service has an element and a filter of
 * its own; any other resource is named by its kind here, opens on its kind's
 * page and is what the explorers are filtered by. Never by its name: a
 * cluster may be called like a service (issue #20532).
 */

interface ResourceKind {
  /*
   * In English: a key the sentences share, so a label that starts with it is
   * drawn through toLabelTerm.
   */
  name: string;
  /*
   * The explorers' filter for the kind (ResourceFacetCatalog). A kind they
   * have none for is filtered by its ID alone.
   */
  facetKey?: string | undefined;
}

/*
 * Every kind an insight can be about (the AIInsight model's OwnedThrough)
 * but a service. The cloud resources that send telemetry are environments.
 */
const RESOURCE_KINDS: Readonly<Partial<Record<UsedByRowKind, ResourceKind>>> = {
  [UsedByRowKind.Host]: { name: translationKey("Host"), facetKey: "hostId" },
  [UsedByRowKind.DockerHost]: {
    name: translationKey("Docker host"),
    facetKey: "dockerHostId",
  },
  [UsedByRowKind.PodmanHost]: {
    name: translationKey("Podman host"),
    facetKey: "podmanHostId",
  },
  [UsedByRowKind.KubernetesCluster]: {
    name: translationKey("Kubernetes cluster"),
    facetKey: "kubernetesClusterId",
  },
  [UsedByRowKind.DockerSwarmCluster]: {
    name: translationKey("Docker Swarm cluster"),
    facetKey: "dockerSwarmClusterId",
  },
  [UsedByRowKind.ProxmoxCluster]: {
    name: translationKey("Proxmox cluster"),
    facetKey: "proxmoxClusterId",
  },
  [UsedByRowKind.OpenStackCloud]: {
    name: translationKey("OpenStack cloud"),
    facetKey: "openStackCloudId",
  },
  [UsedByRowKind.VMwareVCenter]: {
    name: translationKey("VMware vCenter"),
    facetKey: "vmwareVCenterId",
  },
  [UsedByRowKind.XcpNgPool]: {
    name: translationKey("XCP-ng pool"),
    facetKey: "xcpNgPoolId",
  },
  [UsedByRowKind.CephCluster]: {
    name: translationKey("Ceph cluster"),
    facetKey: "cephClusterId",
  },
  [UsedByRowKind.StorageArray]: {
    name: translationKey("Storage array"),
    facetKey: "storageArrayId",
  },
  [UsedByRowKind.ServerlessFunction]: {
    name: translationKey("serverless function"),
    facetKey: "serverlessFunctionId",
  },
  [UsedByRowKind.CloudResource]: {
    name: translationKey("Cloud environment"),
    facetKey: "cloudResourceId",
  },
  [UsedByRowKind.RumApplication]: {
    name: translationKey("RUM application"),
    facetKey: "rumApplicationId",
  },
  [UsedByRowKind.IoTFleet]: {
    name: translationKey("IoT fleet"),
    facetKey: "iotFleetId",
  },
  [UsedByRowKind.DatabaseServer]: {
    name: translationKey("Database"),
    facetKey: "databaseServerId",
  },
  [UsedByRowKind.NetworkDevice]: { name: translationKey("Network device") },
  [UsedByRowKind.Monitor]: { name: translationKey("Monitor") },
  [UsedByRowKind.ServiceLevelObjective]: { name: translationKey("SLO") },
  [UsedByRowKind.DataStore]: { name: translationKey("Data store") },
  [UsedByRowKind.DataAsset]: { name: translationKey("Table") },
  [UsedByRowKind.DataPipeline]: { name: translationKey("Pipeline") },
};

export interface AIInsightResource extends ResourceKind {
  kind: UsedByRowKind;
  id: string;
}

type GetAIInsightResourceFunction = (insight: {
  resourceType?: string | undefined;
  resourceId?: { toString(): string } | undefined;
}) => AIInsightResource | null;

/*
 * The resource an insight is about, or null when it is about a service, the
 * project itself or something its insight does not say the kind of.
 */
export const getAIInsightResource: GetAIInsightResourceFunction = (insight: {
  resourceType?: string | undefined;
  resourceId?: { toString(): string } | undefined;
}): AIInsightResource | null => {
  const kind: UsedByRowKind = insight.resourceType as UsedByRowKind;
  const resourceKind: ResourceKind | undefined = RESOURCE_KINDS[kind];
  const id: string = insight.resourceId?.toString().trim() || "";

  return resourceKind && id ? { ...resourceKind, kind, id } : null;
};
