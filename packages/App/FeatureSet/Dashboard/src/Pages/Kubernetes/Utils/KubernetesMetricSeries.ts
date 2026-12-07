import { NODE_NAME_ATTRIBUTE } from "./KubernetesCpuUtils";
import AggregateModel from "Common/Types/BaseDatabase/AggregatedModel";
import { ChartSeries } from "Common/Types/Metrics/MetricQueryConfigData";

/*
 * WHAT A KUBERNETES DETAIL PAGE'S CHARTS GROUP THEIR METRICS BY: THE
 * ATTRIBUTES THEY READ (#12507).
 *
 * The pod, container, workload and namespace pages grouped each metric read
 * by every series' whole attribute map. The server grouped on the whole map,
 * and every row of every minute carried it: the agent's cluster, service and
 * version, the pod's namespace, uid, owners and labels, the container's
 * image. A chart reads one or two of those: the pod or container a line is
 * for (its getSeries), and, for CPU, the node whose allocatable CPU the
 * value is a share of (KubernetesCpuUtils.makeCpuPercentTransform). And a
 * pod whose map changed - the minute an agent upgrade lands, each pod's
 * series carry two versions - was two series under one name, its line
 * drawn twice in that minute.
 *
 * Grouped by these keys, the server groups on them alone, each row carries
 * them alone, and a pod is one series whatever else its map holds.
 */

export const POD_NAME_ATTRIBUTE: string = "resource.k8s.pod.name";
export const CONTAINER_NAME_ATTRIBUTE: string = "resource.k8s.container.name";

// A line a pod: memory.
export const POD_SERIES_KEYS: Array<string> = [POD_NAME_ATTRIBUTE];

// A line a pod, as a share of its node's allocatable CPU.
export const POD_CPU_SERIES_KEYS: Array<string> = [
  POD_NAME_ATTRIBUTE,
  NODE_NAME_ATTRIBUTE,
];

// A line a container: memory.
export const CONTAINER_SERIES_KEYS: Array<string> = [CONTAINER_NAME_ATTRIBUTE];

// A line a container, as a share of its node's allocatable CPU.
export const CONTAINER_CPU_SERIES_KEYS: Array<string> = [
  CONTAINER_NAME_ATTRIBUTE,
  NODE_NAME_ATTRIBUTE,
];

// One pod's own CPU, as a share of its node's: the node is all it reads.
export const NODE_OF_SERIES_KEYS: Array<string> = [NODE_NAME_ATTRIBUTE];

/*
 * A cluster's charts (#12713): a line a node, and a line a pod of the
 * cluster - by its namespace and its name, as two namespaces may each have
 * a "web-0" - with its node for CPU.
 */
export const NAMESPACE_NAME_ATTRIBUTE: string = "resource.k8s.namespace.name";

export const NODE_SERIES_KEYS: Array<string> = [NODE_NAME_ATTRIBUTE];

export const CLUSTER_POD_SERIES_KEYS: Array<string> = [
  NAMESPACE_NAME_ATTRIBUTE,
  POD_NAME_ATTRIBUTE,
];

export const CLUSTER_POD_CPU_SERIES_KEYS: Array<string> = [
  ...CLUSTER_POD_SERIES_KEYS,
  NODE_NAME_ATTRIBUTE,
];

function attributesOf(data: AggregateModel): Record<string, unknown> {
  return (
    ((data as unknown as Record<string, unknown>)["attributes"] as
      | Record<string, unknown>
      | undefined) || {}
  );
}

// A line a pod, named for it.
export const getPodSeries: (data: AggregateModel) => ChartSeries = (
  data: AggregateModel,
): ChartSeries => {
  const podName: string =
    (attributesOf(data)[POD_NAME_ATTRIBUTE] as string) || "Unknown Pod";

  return { title: podName };
};

// A line a node, named for it.
export const getNodeSeries: (data: AggregateModel) => ChartSeries = (
  data: AggregateModel,
): ChartSeries => {
  // A series name, as getPodSeries' is: the node's own, never translated.
  const nodeName: string =
    (attributesOf(data)[NODE_NAME_ATTRIBUTE] as string) || "Unknown Node";

  return { title: nodeName };
};

// A line a pod of the cluster, named "namespace/pod".
export const getClusterPodSeries: (data: AggregateModel) => ChartSeries = (
  data: AggregateModel,
): ChartSeries => {
  const attributes: Record<string, unknown> = attributesOf(data);
  const podName: string =
    (attributes[POD_NAME_ATTRIBUTE] as string) || "Unknown Pod";
  const namespaceName: string =
    (attributes[NAMESPACE_NAME_ATTRIBUTE] as string) || "";

  return { title: namespaceName ? `${namespaceName}/${podName}` : podName };
};

// A line a container, named for it.
export const getContainerSeries: (data: AggregateModel) => ChartSeries = (
  data: AggregateModel,
): ChartSeries => {
  const containerName: string =
    (attributesOf(data)[CONTAINER_NAME_ATTRIBUTE] as string) ||
    "Unknown Container";

  return { title: containerName };
};

/*
 * One line, named `title`, for a query grouped by a key only its value
 * transform reads (NODE_OF_SERIES_KEYS): without it, the chart would name
 * the line for the key's value rather than for what it draws.
 */
export const getOneSeries: (
  title: string,
) => (data: AggregateModel) => ChartSeries = (
  title: string,
): ((data: AggregateModel) => ChartSeries) => {
  return (): ChartSeries => {
    return { title: title };
  };
};
