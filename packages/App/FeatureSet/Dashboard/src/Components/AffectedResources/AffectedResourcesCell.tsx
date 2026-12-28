import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import Service from "Common/Models/DatabaseModels/Service";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import { useIsDetailValue } from "Common/UI/Components/Detail/DetailValueContext";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import { showFullValueWhenCutShort } from "Common/UI/Components/Table/FullValueTitle";
import {
  useIsTableCard,
  useIsTableCell,
} from "Common/UI/Components/Table/TableCellContext";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import {
  TABLE_CARD_LIST_ITEM_CLASS_NAME,
  TABLE_LIST_ATTRIBUTE,
  TABLE_LIST_ITEM_CLASS_NAME,
} from "Common/UI/Components/Table/TableLayout";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslateValue from "Common/UI/Utils/Translation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { MORE_RESOURCES_TEMPLATE } from "../TableColumnList/MoreItemsTemplates";
import React, { FunctionComponent, ReactElement } from "react";
import CephClusterElement from "../Ceph/CephClusterElement";
import StorageArrayElement from "../StorageArray/StorageArrayElement";
import DatabaseServerElement from "../DatabaseServer/DatabaseServerElement";
import CloudResourceElement from "../Cloud/CloudResourceElement";
import DockerHostElement from "../DockerHost/DockerHost";
import DockerSwarmClusterElement from "../DockerSwarm/DockerSwarmClusterElement";
import IoTFleetElement from "../IoT/IoTFleetElement";
import ProxmoxClusterElement from "../Proxmox/ProxmoxClusterElement";
import OpenStackCloudElement from "../OpenStack/OpenStackCloudElement";
import VMwareVCenterElement from "../VMware/VMwareVCenterElement";
import XcpNgPoolElement from "../XcpNg/XcpNgPoolElement";
import PodmanHostElement from "../PodmanHost/PodmanHost";
import HostElement from "../Host/Host";
import KubernetesClusterElement from "../KubernetesCluster/KubernetesCluster";
import MonitorElement from "../Monitor/Monitor";
import NetworkDeviceElement from "../NetworkDevice/NetworkDeviceElement";
import NetworkSiteElement from "../NetworkSite/NetworkSiteElement";
import ServiceElement from "../Service/ServiceElement";
import SloElement from "../Slo/SloElement";

/*
 * Compact single-line table-cell version of AffectedResourcesDisplay.
 *
 * Orders concrete affected resources first (hosts, network devices, clusters,
 * databases, cloud resources, network sites, services, SLOs) and monitors
 * last, matching AffectedResourceNames and CONFIGURATION_ITEM_PRECEDENCE.
 *
 * Shows the primary resource on one line so table rows keep their uniform 24px
 * scan rhythm (like OwnersCell). When additional resources are attached, a
 * quiet inline "+N" badge sits beside it on the same line and opens an
 * interactive popover listing the rest with their resource-type labels —
 * preserving blast-radius visibility without stacking multiple lines or
 * expanding rows inline.
 *
 * Each name is a line of its own beside its icon (RecordLinkName; a
 * service's colour takes an icon's room), read the way it is written: on
 * an Arabic or Persian page an English name too long for the column ends
 * in "..." at its own end, not at its start ("...lNodesInEuWest1"), and on
 * a phone's card its wrapped lines start on its own side. Every name starts
 * in one place, and every link is as wide as its icon and name.
 *
 * Keep this in sync with AffectedResourcesPicker and AffectedResourceNames:
 * if a new resource type is added there, mirror it here so the picker, detail
 * display, CSV export, and table column all stay aligned.
 *
 * ServiceLevelObjective is the deliberate exception: it is shown here and in
 * the display but never offered by the picker, because burn rate rules write
 * that link and an edit must not be able to drop it.
 */

type ResourceItem =
  | { _key: string; type: "Host"; model: Host }
  | { _key: string; type: "NetworkDevice"; model: NetworkDevice }
  | { _key: string; type: "KubernetesCluster"; model: KubernetesCluster }
  | { _key: string; type: "DockerHost"; model: DockerHost }
  | { _key: string; type: "PodmanHost"; model: PodmanHost }
  | { _key: string; type: "ProxmoxCluster"; model: ProxmoxCluster }
  | { _key: string; type: "OpenStackCloud"; model: OpenStackCloud }
  | { _key: string; type: "VMwareVCenter"; model: VMwareVCenter }
  | { _key: string; type: "XcpNgPool"; model: XcpNgPool }
  | { _key: string; type: "CephCluster"; model: CephCluster }
  | { _key: string; type: "StorageArray"; model: StorageArray }
  | { _key: string; type: "DockerSwarmCluster"; model: DockerSwarmCluster }
  | { _key: string; type: "IoTFleet"; model: IoTFleet }
  | { _key: string; type: "DatabaseServer"; model: DatabaseServer }
  | { _key: string; type: "CloudResource"; model: CloudResource }
  | { _key: string; type: "NetworkSite"; model: NetworkSite }
  | { _key: string; type: "Service"; model: Service }
  | {
      _key: string;
      type: "ServiceLevelObjective";
      model: ServiceLevelObjective;
    }
  | { _key: string; type: "Monitor"; model: Monitor };

type ResourceItemType = ResourceItem["type"];

/*
 * Singular labels already translated across all Dashboard locales
 * (matching AffectedResourcesPicker and SloElement), drawn beside each
 * resource in the overflow popover so co-linked entities with the same name
 * (e.g. a Host and a Cloud Resource) are immediately distinguishable.
 */
const RESOURCE_TYPE_LABELS: Record<ResourceItemType, string> = {
  Host: "Host",
  NetworkDevice: "Network Device",
  KubernetesCluster: "Kubernetes Cluster",
  DockerHost: "Docker Host",
  PodmanHost: "Podman Host",
  ProxmoxCluster: "Proxmox Cluster",
  OpenStackCloud: "OpenStack Cloud",
  VMwareVCenter: "vCenter",
  XcpNgPool: "XCP-ng Pool",
  CephCluster: "Ceph Cluster",
  StorageArray: "Storage Array",
  DockerSwarmCluster: "Docker Swarm Cluster",
  IoTFleet: "IoT Fleet",
  DatabaseServer: "Database",
  CloudResource: "Cloud Resource",
  NetworkSite: "Network Site",
  Service: "Service",
  ServiceLevelObjective: "SLO",
  Monitor: "Monitor",
};

/*
 * Matches the `${type}:${id}` encoding used by buildAffectedResourcesFacet so
 * an active Affected Resources filter can promote a matching resource into the
 * primary visible slot.
 */
const RESOURCE_FACET_KEY_PREFIX: Record<ResourceItemType, string> = {
  Host: "host",
  NetworkDevice: "networkDevice",
  KubernetesCluster: "kubernetesCluster",
  DockerHost: "dockerHost",
  PodmanHost: "podmanHost",
  ProxmoxCluster: "proxmoxCluster",
  OpenStackCloud: "openStackCloud",
  VMwareVCenter: "vmwareVCenter",
  XcpNgPool: "xcpNgPool",
  CephCluster: "cephCluster",
  StorageArray: "storageArray",
  DockerSwarmCluster: "dockerSwarmCluster",
  IoTFleet: "iotFleet",
  DatabaseServer: "databaseServer",
  CloudResource: "cloudResource",
  NetworkSite: "networkSite",
  Service: "service",
  ServiceLevelObjective: "serviceLevelObjective",
  Monitor: "monitor",
};

/*
 * Hard cap on rendered rows inside the overflow popover so an event attached
 * to hundreds of resources never stalls hover/focus rendering.
 */
const MAX_POPOVER_ITEMS: number = 25;

export const AFFECTED_RESOURCES_MORE_TEST_ID: string =
  "affected-resources-more";
export const AFFECTED_RESOURCES_POPOVER_TEST_ID: string =
  "affected-resources-popover";
export const AFFECTED_RESOURCES_POPOVER_ITEM_TEST_ID: string =
  "affected-resources-popover-item";

export interface ComponentProps {
  monitors?: Array<Monitor> | undefined;
  hosts?: Array<Host> | undefined;
  networkDevices?: Array<NetworkDevice> | undefined;
  kubernetesClusters?: Array<KubernetesCluster> | undefined;
  dockerHosts?: Array<DockerHost> | undefined;
  podmanHosts?: Array<PodmanHost> | undefined;
  proxmoxClusters?: Array<ProxmoxCluster> | undefined;
  openStackClouds?: Array<OpenStackCloud> | undefined;
  vmwareVCenters?: Array<VMwareVCenter> | undefined;
  xcpNgPools?: Array<XcpNgPool> | undefined;
  cephClusters?: Array<CephCluster> | undefined;
  storageArrays?: Array<StorageArray> | undefined;
  dockerSwarmClusters?: Array<DockerSwarmCluster> | undefined;
  iotFleets?: Array<IoTFleet> | undefined;
  databaseServers?: Array<DatabaseServer> | undefined;
  cloudResources?: Array<CloudResource> | undefined;
  networkSites?: Array<NetworkSite> | undefined;
  services?: Array<Service> | undefined;
  serviceLevelObjectives?: Array<ServiceLevelObjective> | undefined;
  noItemsMessage?: string | undefined;
  onNavigateComplete?: (() => void) | undefined;
  /*
   * Active Affected Resources filter keys (`${facetType}:${id}`). When any
   * attached resource matches, it is promoted to the primary visible slot so a
   * filtered list visibly reflects why the row matched.
   */
  preferredResourceKeys?: ReadonlyArray<string> | undefined;
}

function getFacetKeyForItem(item: ResourceItem): string | null {
  const id: string | undefined = item.model._id
    ? String(item.model._id)
    : undefined;

  if (!id) {
    return null;
  }

  return `${RESOURCE_FACET_KEY_PREFIX[item.type]}:${id}`;
}

const AffectedResourcesCell: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();
  const isDetailValue: boolean = useIsDetailValue();
  const isTableCell: boolean = useIsTableCell();
  const isTableCard: boolean = useIsTableCard();

  const items: Array<ResourceItem> = [];

  for (const host of props.hosts || []) {
    items.push({
      _key: `Host:${host._id ? String(host._id) : Math.random()}`,
      type: "Host",
      model: host,
    });
  }
  for (const networkDevice of props.networkDevices || []) {
    items.push({
      _key: `NetworkDevice:${
        networkDevice._id ? String(networkDevice._id) : Math.random()
      }`,
      type: "NetworkDevice",
      model: networkDevice,
    });
  }
  for (const cluster of props.kubernetesClusters || []) {
    items.push({
      _key: `KubernetesCluster:${
        cluster._id ? String(cluster._id) : Math.random()
      }`,
      type: "KubernetesCluster",
      model: cluster,
    });
  }
  for (const dockerHost of props.dockerHosts || []) {
    items.push({
      _key: `DockerHost:${
        dockerHost._id ? String(dockerHost._id) : Math.random()
      }`,
      type: "DockerHost",
      model: dockerHost,
    });
  }
  for (const podmanHost of props.podmanHosts || []) {
    items.push({
      _key: `PodmanHost:${
        podmanHost._id ? String(podmanHost._id) : Math.random()
      }`,
      type: "PodmanHost",
      model: podmanHost,
    });
  }
  for (const cluster of props.proxmoxClusters || []) {
    items.push({
      _key: `ProxmoxCluster:${cluster._id ? String(cluster._id) : Math.random()}`,
      type: "ProxmoxCluster",
      model: cluster,
    });
  }
  for (const cloud of props.openStackClouds || []) {
    items.push({
      _key: `OpenStackCloud:${cloud._id ? String(cloud._id) : Math.random()}`,
      type: "OpenStackCloud",
      model: cloud,
    });
  }
  for (const vcenter of props.vmwareVCenters || []) {
    items.push({
      _key: `VMwareVCenter:${vcenter._id ? String(vcenter._id) : Math.random()}`,
      type: "VMwareVCenter",
      model: vcenter,
    });
  }
  for (const pool of props.xcpNgPools || []) {
    items.push({
      _key: `XcpNgPool:${pool._id ? String(pool._id) : Math.random()}`,
      type: "XcpNgPool",
      model: pool,
    });
  }
  for (const cluster of props.cephClusters || []) {
    items.push({
      _key: `CephCluster:${cluster._id ? String(cluster._id) : Math.random()}`,
      type: "CephCluster",
      model: cluster,
    });
  }
  for (const storageArray of props.storageArrays || []) {
    items.push({
      _key: `StorageArray:${
        storageArray._id ? String(storageArray._id) : Math.random()
      }`,
      type: "StorageArray",
      model: storageArray,
    });
  }
  for (const cluster of props.dockerSwarmClusters || []) {
    items.push({
      _key: `DockerSwarmCluster:${
        cluster._id ? String(cluster._id) : Math.random()
      }`,
      type: "DockerSwarmCluster",
      model: cluster,
    });
  }
  for (const fleet of props.iotFleets || []) {
    items.push({
      _key: `IoTFleet:${fleet._id ? String(fleet._id) : Math.random()}`,
      type: "IoTFleet",
      model: fleet,
    });
  }
  for (const databaseServer of props.databaseServers || []) {
    items.push({
      _key: `DatabaseServer:${
        databaseServer._id ? String(databaseServer._id) : Math.random()
      }`,
      type: "DatabaseServer",
      model: databaseServer,
    });
  }
  for (const cloudResource of props.cloudResources || []) {
    items.push({
      _key: `CloudResource:${
        cloudResource._id ? String(cloudResource._id) : Math.random()
      }`,
      type: "CloudResource",
      model: cloudResource,
    });
  }
  for (const networkSite of props.networkSites || []) {
    items.push({
      _key: `NetworkSite:${
        networkSite._id ? String(networkSite._id) : Math.random()
      }`,
      type: "NetworkSite",
      model: networkSite,
    });
  }
  for (const service of props.services || []) {
    items.push({
      _key: `Service:${service._id ? String(service._id) : Math.random()}`,
      type: "Service",
      model: service,
    });
  }
  for (const serviceLevelObjective of props.serviceLevelObjectives || []) {
    items.push({
      _key: `ServiceLevelObjective:${
        serviceLevelObjective._id
          ? String(serviceLevelObjective._id)
          : Math.random()
      }`,
      type: "ServiceLevelObjective",
      model: serviceLevelObjective,
    });
  }
  for (const monitor of props.monitors || []) {
    items.push({
      _key: `Monitor:${monitor._id ? String(monitor._id) : Math.random()}`,
      type: "Monitor",
      model: monitor,
    });
  }

  const noItemsMessage: string = props.noItemsMessage || "No resources.";

  if (items.length === 0) {
    if (isDetailValue) {
      return <EmptyValue placeholder={noItemsMessage} />;
    }

    if (isTableCell) {
      return <TableEmptyValue screenReaderText={noItemsMessage} />;
    }

    return <p>{translateString(noItemsMessage)}</p>;
  }

  const orderedItems: Array<ResourceItem> = [...items];

  if (props.preferredResourceKeys && props.preferredResourceKeys.length > 0) {
    const preferredSet: Set<string> = new Set<string>(
      props.preferredResourceKeys,
    );
    const matchedIndex: number = orderedItems.findIndex(
      (item: ResourceItem): boolean => {
        const facetKey: string | null = getFacetKeyForItem(item);
        return Boolean(facetKey && preferredSet.has(facetKey));
      },
    );

    if (matchedIndex > 0) {
      const [matchedItem] = orderedItems.splice(matchedIndex, 1);
      if (matchedItem) {
        orderedItems.unshift(matchedItem);
      }
    }
  }

  const renderResourceElement: (item: ResourceItem) => ReactElement = (
    item: ResourceItem,
  ): ReactElement => {
    if (item.type === "Monitor") {
      return (
        <MonitorElement
          monitor={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "Host") {
      return (
        <HostElement
          host={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "NetworkDevice") {
      return (
        <NetworkDeviceElement
          networkDevice={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "KubernetesCluster") {
      return (
        <KubernetesClusterElement
          kubernetesCluster={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "DockerHost") {
      return (
        <DockerHostElement
          dockerHost={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "PodmanHost") {
      return (
        <PodmanHostElement
          podmanHost={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "ProxmoxCluster") {
      return (
        <ProxmoxClusterElement
          proxmoxCluster={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "OpenStackCloud") {
      return (
        <OpenStackCloudElement
          openStackCloud={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "VMwareVCenter") {
      return (
        <VMwareVCenterElement
          vmwareVCenter={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "XcpNgPool") {
      return (
        <XcpNgPoolElement
          xcpNgPool={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "CephCluster") {
      return (
        <CephClusterElement
          cephCluster={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "StorageArray") {
      return (
        <StorageArrayElement
          storageArray={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "DockerSwarmCluster") {
      return (
        <DockerSwarmClusterElement
          dockerSwarmCluster={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "IoTFleet") {
      return (
        <IoTFleetElement
          iotFleet={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "DatabaseServer") {
      return (
        <DatabaseServerElement
          databaseServer={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "CloudResource") {
      return (
        <CloudResourceElement
          cloudResource={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "NetworkSite") {
      return (
        <NetworkSiteElement
          networkSite={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    /*
     * Service is matched explicitly rather than left as the
     * catch-all it used to be: any type without a branch above fell
     * through to ServiceElement, so a cluster rendered as if it were
     * a service. `unhandled: never` turns "added a type to
     * ResourceItem and forgot a branch here" into a compile error
     * instead of a mislabelled row.
     */
    if (item.type === "Service") {
      /*
       * Its colour where the others' icons are, its name beside it as
       * theirs are: it starts, shrinks and ends in "..." where its
       * row's other names do.
       */
      return (
        <ServiceElement
          service={item.model}
          alignWithIcons={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }
    if (item.type === "ServiceLevelObjective") {
      return (
        <SloElement
          serviceLevelObjective={item.model}
          showIcon={true}
          onNavigateComplete={props.onNavigateComplete}
        />
      );
    }

    const unhandled: never = item;
    return <>{String(unhandled)}</>;
  };

  const primaryItem: ResourceItem = orderedItems[0]!;
  const remainingItems: Array<ResourceItem> = orderedItems.slice(1);

  const primaryNode: ReactElement = isTableCard ? (
    <div className={TABLE_CARD_LIST_ITEM_CLASS_NAME}>
      {renderResourceElement(primaryItem)}
    </div>
  ) : isTableCell ? (
    <div className="min-w-0">
      <div
        className={TABLE_LIST_ITEM_CLASS_NAME}
        onMouseEnter={showFullValueWhenCutShort}
      >
        {renderResourceElement(primaryItem)}
      </div>
    </div>
  ) : (
    <div className="min-w-0">{renderResourceElement(primaryItem)}</div>
  );

  let overflowBadge: ReactElement | null = null;

  if (remainingItems.length > 0) {
    const popoverItems: Array<ResourceItem> = remainingItems.slice(
      0,
      MAX_POPOVER_ITEMS,
    );
    const hiddenOverflowCount: number =
      remainingItems.length - popoverItems.length;
    const moreLabel: string = translator.translatePlural(
      MORE_RESOURCES_TEMPLATE,
      remainingItems.length,
    );

    const overflowTooltip: ReactElement = (
      <div
        data-testid={AFFECTED_RESOURCES_POPOVER_TEST_ID}
        className="flex flex-col gap-1.5 p-1.5 min-w-[200px] max-w-[340px] max-h-72 overflow-y-auto"
      >
        {popoverItems.map((item: ResourceItem) => {
          return (
            <div
              key={item._key}
              data-testid={AFFECTED_RESOURCES_POPOVER_ITEM_TEST_ID}
              className="flex items-start justify-between gap-3 text-sm leading-5 text-gray-700"
            >
              <div className="min-w-0 flex-1 whitespace-nowrap">
                {renderResourceElement(item)}
              </div>
              <span className="shrink-0 pt-0.5 text-xs text-gray-500">
                {translator.translateText(RESOURCE_TYPE_LABELS[item.type])}
              </span>
            </div>
          );
        })}
        {hiddenOverflowCount > 0 ? (
          <div className="border-t border-gray-100 pt-1.5 text-xs text-gray-500">
            {translator.translatePlural(
              MORE_RESOURCES_TEMPLATE,
              hiddenOverflowCount,
            )}
          </div>
        ) : null}
      </div>
    );

    overflowBadge = (
      <Tooltip richContent={overflowTooltip} isShownOnPress={true}>
        <button
          type="button"
          data-testid={AFFECTED_RESOURCES_MORE_TEST_ID}
          aria-label={moreLabel}
          className="inline-flex h-5 shrink-0 items-center rounded-full border border-gray-200 bg-gray-100 px-1.5 text-xs font-medium tabular-nums text-gray-600 transition-colors duration-150 hover:border-gray-300 hover:bg-gray-200 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
        >
          +{translator.formatNumber(remainingItems.length)}
        </button>
      </Tooltip>
    );
  }

  return (
    <div
      className={
        isTableCard
          ? "flex flex-wrap items-center gap-x-2 gap-y-1"
          : "flex max-w-full min-w-0 items-center gap-1.5"
      }
      data-table-shrinks={isTableCell && !isTableCard ? "true" : undefined}
      {...(isTableCell && !isTableCard
        ? { [TABLE_LIST_ATTRIBUTE]: "true" }
        : {})}
    >
      {primaryNode}
      {overflowBadge}
    </div>
  );
};

export default AffectedResourcesCell;
