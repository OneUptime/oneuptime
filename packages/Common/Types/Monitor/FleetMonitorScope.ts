import MetricQueryConfigData from "../Metrics/MetricQueryConfigData";
import MetricsViewConfig from "../Metrics/MetricsViewConfig";
import MonitorType from "./MonitorType";

/*
 * Lightweight, zero-template-dependency descriptor of fleet-scoped
 * infrastructure monitors (#11672).
 *
 * Kept separate from FleetAlertPolicyBuilder (which imports the full
 * recommendation catalog) so MonitorStep.getValidationError and worker
 * evaluation can check whether a step is fleet-scoped without pulling every
 * alert-template catalog into their dependency graph.
 */

export interface InfraFleetStepMeta {
  stepKey: string;
  identifierField: string;
  fleetGroupByKey: string;
  acceptedFleetGroupByKeys: ReadonlyArray<string>;
}

export const INFRA_FLEET_STEP_META: Readonly<
  Partial<Record<MonitorType, InfraFleetStepMeta>>
> = {
  [MonitorType.Host]: {
    stepKey: "hostMonitor",
    identifierField: "hostIdentifier",
    fleetGroupByKey: "resource.host.name",
    acceptedFleetGroupByKeys: [
      "resource.host.name",
      "host.name",
      "oneuptime.host.name",
      "resource.oneuptime.host.name",
    ],
  },
  [MonitorType.Kubernetes]: {
    stepKey: "kubernetesMonitor",
    identifierField: "clusterIdentifier",
    fleetGroupByKey: "resource.k8s.cluster.name",
    acceptedFleetGroupByKeys: [
      "resource.k8s.cluster.name",
      "k8s.cluster.name",
      "oneuptime.kubernetes.cluster.name",
      "resource.oneuptime.kubernetes.cluster.name",
    ],
  },
  [MonitorType.Docker]: {
    stepKey: "dockerMonitor",
    identifierField: "hostIdentifier",
    fleetGroupByKey: "oneuptime.docker.host.name",
    acceptedFleetGroupByKeys: [
      "oneuptime.docker.host.name",
      "resource.oneuptime.docker.host.name",
      "resource.host.name",
      "host.name",
    ],
  },
  [MonitorType.Podman]: {
    stepKey: "podmanMonitor",
    identifierField: "hostIdentifier",
    fleetGroupByKey: "oneuptime.podman.host.name",
    acceptedFleetGroupByKeys: [
      "oneuptime.podman.host.name",
      "resource.oneuptime.podman.host.name",
      "resource.host.name",
      "host.name",
    ],
  },
  [MonitorType.DockerSwarm]: {
    stepKey: "dockerSwarmMonitor",
    identifierField: "clusterIdentifier",
    fleetGroupByKey: "resource.docker.swarm.cluster.name",
    acceptedFleetGroupByKeys: [
      "resource.docker.swarm.cluster.name",
      "docker.swarm.cluster.name",
    ],
  },
  [MonitorType.Proxmox]: {
    stepKey: "proxmoxMonitor",
    identifierField: "clusterIdentifier",
    fleetGroupByKey: "resource.proxmox.cluster.name",
    acceptedFleetGroupByKeys: [
      "resource.proxmox.cluster.name",
      "proxmox.cluster.name",
    ],
  },
  [MonitorType.VMware]: {
    stepKey: "vmwareMonitor",
    identifierField: "vcenterIdentifier",
    fleetGroupByKey: "resource.vmware.vcenter.name",
    acceptedFleetGroupByKeys: [
      "resource.vmware.vcenter.name",
      "vmware.vcenter.name",
    ],
  },
  [MonitorType.XcpNg]: {
    stepKey: "xcpNgMonitor",
    identifierField: "poolIdentifier",
    fleetGroupByKey: "resource.xcp_ng.pool.id",
    acceptedFleetGroupByKeys: ["resource.xcp_ng.pool.id", "xcp_ng.pool.id"],
  },
  [MonitorType.OpenStack]: {
    stepKey: "openstackMonitor",
    identifierField: "cloudIdentifier",
    fleetGroupByKey: "resource.openstack.cloud.name",
    acceptedFleetGroupByKeys: [
      "resource.openstack.cloud.name",
      "openstack.cloud.name",
    ],
  },
  [MonitorType.Ceph]: {
    stepKey: "cephMonitor",
    identifierField: "clusterIdentifier",
    fleetGroupByKey: "resource.ceph.cluster.name",
    acceptedFleetGroupByKeys: [
      "resource.ceph.cluster.name",
      "ceph.cluster.name",
    ],
  },
  [MonitorType.StorageArray]: {
    stepKey: "storageArrayMonitor",
    identifierField: "arrayIdentifier",
    fleetGroupByKey: "resource.storage.array.name",
    acceptedFleetGroupByKeys: [
      "resource.storage.array.name",
      "storage.array.name",
    ],
  },
  [MonitorType.IoTDevice]: {
    stepKey: "iotMonitor",
    identifierField: "fleetIdentifier",
    fleetGroupByKey: "resource.iot.fleet.name",
    acceptedFleetGroupByKeys: ["resource.iot.fleet.name", "iot.fleet.name"],
  },
};

/*
 * Whether an infrastructure step's data is fleet-scoped: its single-resource
 * identifier is empty AND every metric query groups by the resource type's
 * fleet identity attribute, so each entity in the fleet is evaluated and
 * alerted independently.
 */
export function isFleetScopedInfrastructureStepData(
  stepData: Record<string, unknown> | undefined,
  monitorType: MonitorType,
): boolean {
  const meta: InfraFleetStepMeta | undefined =
    INFRA_FLEET_STEP_META[monitorType];

  if (!meta || !stepData) {
    return false;
  }

  const config: Record<string, unknown> | undefined = stepData[meta.stepKey] as
    | Record<string, unknown>
    | undefined;

  if (!config) {
    return false;
  }

  const identifier: unknown = config[meta.identifierField];
  if (typeof identifier === "string" && identifier.trim().length > 0) {
    return false;
  }

  const metricViewConfig: MetricsViewConfig | undefined = config[
    "metricViewConfig"
  ] as MetricsViewConfig | undefined;
  const queryConfigs: Array<MetricQueryConfigData> =
    metricViewConfig?.queryConfigs || [];

  if (queryConfigs.length === 0) {
    return false;
  }

  return queryConfigs.every((queryConfig: MetricQueryConfigData): boolean => {
    const groupBy: Array<string> =
      queryConfig.metricQueryData?.groupByAttributeKeys || [];

    return groupBy.some((key: string): boolean => {
      return meta.acceptedFleetGroupByKeys.includes(key);
    });
  });
}
