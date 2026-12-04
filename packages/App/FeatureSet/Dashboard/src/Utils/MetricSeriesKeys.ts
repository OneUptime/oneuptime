import AggregateModel from "Common/Types/BaseDatabase/AggregatedModel";
import { ChartSeries } from "Common/Types/Metrics/MetricQueryConfigData";

/*
 * WHAT AN INFRASTRUCTURE DETAIL PAGE'S CHARTS GROUP THEIR METRIC READS BY
 * (#12507): THE ATTRIBUTES THAT TELL THEIR LINES APART, NOT EACH SERIES'
 * WHOLE ATTRIBUTE MAP.
 *
 * A chart grouped by each series' whole map had every row of every minute
 * carry it - the agent's, the vCenter's, the host's and the VM's resource
 * attributes - and, with no getSeries, drew every series it read as one
 * line (MetricCharts.buildQuerySeries): a VM's two network adapters, each
 * received and transmitted, were four points a minute on one zig-zag line,
 * where the chart said "one line per network adapter and direction".
 *
 * Grouped by these keys, the server groups on them alone, each row carries
 * them alone, and getSeriesNamedBy draws one line for each combination of
 * their values, named by them: "vmnic0 received", "poweredOn", "esx-01".
 */

// A NIC's or disk's line, for each direction: vSphere's `object` and `direction`.
export const DEVICE_DIRECTION_SERIES_KEYS: Array<string> = [
  "object",
  "direction",
];

// A NIC's or disk's line.
export const DEVICE_SERIES_KEYS: Array<string> = ["object"];

// A line each direction (vSAN read and write).
export const DIRECTION_SERIES_KEYS: Array<string> = ["direction"];

// A line each kind of operation (vSAN read and write latency).
export const OPERATION_TYPE_SERIES_KEYS: Array<string> = ["type"];

// A line each ESXi host.
export const VCENTER_HOST_SERIES_KEYS: Array<string> = [
  "resource.vcenter.host.name",
];

// A cluster's hosts, effective and not.
export const EFFECTIVE_SERIES_KEYS: Array<string> = ["effective"];

/*
 * A line each scraped endpoint - a RabbitMQ or MySQL node, each exporter
 * scraped on its own: the address the agent scraped it at (#12723).
 */
export const SCRAPED_ENDPOINT_SERIES_KEYS: Array<string> = [
  "resource.server.address",
];

// A line each container (#12723).
export const CONTAINER_NAME_SERIES_KEYS: Array<string> = [
  "resource.container.name",
];

// A line each Proxmox node, guest, storage or replication job: its `id` (#12723).
export const PROXMOX_ID_SERIES_KEYS: Array<string> = ["id"];

// A line each VM, datastore, cluster and resource pool of a vCenter (#12723).
export const VCENTER_VM_SERIES_KEYS: Array<string> = [
  "resource.vcenter.vm.name",
];
export const VCENTER_DATASTORE_SERIES_KEYS: Array<string> = [
  "resource.vcenter.datastore.name",
];
export const VCENTER_CLUSTER_SERIES_KEYS: Array<string> = [
  "resource.vcenter.cluster.name",
];
export const VCENTER_RESOURCE_POOL_SERIES_KEYS: Array<string> = [
  "resource.vcenter.resource_pool.inventory_path",
];

// A cluster's virtual machines, by power state.
export const POWER_STATE_SERIES_KEYS: Array<string> = ["power_state"];

/*
 * One line for each combination of these keys' values, named by them,
 * joined by a space. A row that holds none of them is named `fallback`: the
 * chart's legend, as a line of a chart with no series of its own is.
 */
export const getSeriesNamedBy: (
  keys: Array<string>,
  fallback: string | undefined,
) => (data: AggregateModel) => ChartSeries = (
  keys: Array<string>,
  fallback: string | undefined,
): ((data: AggregateModel) => ChartSeries) => {
  return (data: AggregateModel): ChartSeries => {
    const attributes: Record<string, unknown> =
      ((data as unknown as Record<string, unknown>)["attributes"] as
        | Record<string, unknown>
        | undefined) || {};

    const name: string = keys
      .map((key: string): string => {
        const value: unknown = attributes[key];

        return value === undefined || value === null ? "" : String(value);
      })
      .filter((value: string): boolean => {
        return value.length > 0;
      })
      .join(" ");

    const title: string = name || fallback || "";

    return { title: title };
  };
};
