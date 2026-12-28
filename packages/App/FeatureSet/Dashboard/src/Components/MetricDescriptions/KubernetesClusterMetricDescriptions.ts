/*
 * What each number on the Kubernetes cluster pages means, in plain words:
 * the cluster overview (Pages/Kubernetes/View/Index.tsx), the Insights
 * network chart, the cluster and project Costs pages and the Right-Sizing
 * card. Shown in the (i) tooltip beside a tile, chart, count or column title.
 *
 * Each text describes what the page actually computes, not what the title
 * might suggest. Four things are easy to get wrong:
 *
 * - The overview's golden tiles average the chart points that START in the
 *   LAST 5 MINUTES of the selected range, falling back to the whole range
 *   when none does - which is what usually happens on ranges over 12 hours,
 *   whose points are 15 minutes or wider. The charts plot the whole range.
 * - The filesystem numbers are per NODE: kubeletstats reports one root
 *   filesystem per node, with no mount or device attribute.
 * - Health, counts and pod phases come from the latest inventory snapshot
 *   and ignore the time range picker; health is what Needs attention lists
 *   (Common/Types/Kubernetes/KubernetesHealth). So do the top consumers,
 *   which read each pod's latest minute from the past hour.
 * - The cluster Costs page folds "unallocated" cost into idle spend; the
 *   project Costs page counts only idle capacity as idle.
 *
 * Change the fetch, change the words.
 */

import { translationKey } from "Common/UI/Utils/TranslateTemplate";

export type KubernetesClusterMetric =
  | "availability"
  | "cpu"
  | "memory"
  | "filesystem"
  | "network"
  | "availabilityChart"
  | "cpuChart"
  | "memoryChart"
  | "filesystemChart"
  | "networkChart"
  | "inventoryCounts"
  | "podsRunning"
  | "podsCannotRun"
  | "podsPending"
  | "podsFailed"
  | "podsUnknown"
  | "nodesNotReady"
  | "clusterHealth"
  | "clusterHealthOpenShift"
  | "nodes"
  | "pods"
  | "namespaces"
  | "agentStatus"
  | "aiAgent"
  | "podHealth"
  | "topCpuPods"
  | "topMemoryPods"
  | "networkThroughput";

export const KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS: Record<
  KubernetesClusterMetric,
  string
> = {
  // Golden tiles - the last 5 minutes of the selected range.
  availability: translationKey(
    "Share of the selected range in which OneUptime received metrics (a heartbeat) from this cluster's agent, leaving out the latest intervals whose data may still be arriving. It shows whether the cluster was reporting, not whether your apps were up.",
  ),
  cpu: translationKey(
    "CPU in use across all nodes as a share of allocatable CPU - the CPU Kubernetes can hand out to pods. Averaged over the last 5 minutes of the selected range (often the whole range on ranges over 12 hours or without recent data).",
  ),
  memory: translationKey(
    "Memory apps hold on all nodes as a share of allocatable memory (what pods can use), file cache left out. Averaged over the last 5 minutes of the selected range (often the whole range on ranges over 12 hours or without recent data). No bar if none is reported.",
  ),
  filesystem: translationKey(
    "Used space divided by used plus free space on each node's disk, averaged across nodes over the last 5 minutes of the selected range (often the whole range on ranges over 12 hours or without recent data). One nearly full node can hide behind emptier ones.",
  ),
  network: translationKey(
    "Bytes per second received plus sent, added up across every node and network interface and averaged over the last 5 minutes of the selected range (often the whole range on ranges over 12 hours or without recent data). The line below splits it into in and out.",
  ),

  // Charts under the tiles - every interval of the selected range.
  availabilityChart: translationKey(
    "Up for each interval in which the cluster's agent sent metrics, Down if it sent none; a lone missed minute between Up ones counts as Up. The badge is the Up share, leaving out the newest ones still waiting for data and time OneUptime was not receiving.",
  ),
  cpuChart: translationKey(
    "Cluster CPU in use as a share of total allocatable CPU (what Kubernetes can hand out to pods) in each interval. Stays empty when the nodes do not report allocatable CPU.",
  ),
  memoryChart: translationKey(
    "Memory apps hold on all nodes added together in each interval, in bytes. File cache the system can free when apps need the memory is left out.",
  ),
  filesystemChart: translationKey(
    "Average disk fullness in each interval: for every node, used space divided by used plus free space on its disk, then averaged across the nodes.",
  ),
  networkChart: translationKey(
    "Bytes per second received (In) and sent (Out) in each interval, added up across all nodes and network interfaces. Worked out from the running byte counters the nodes report.",
  ),

  // Hero chips - the latest inventory snapshot.
  inventoryCounts: translationKey(
    "Counts from the latest inventory the Kubernetes agent sent: nodes, pods in any phase, namespaces, deployments, and containers defined in pod specs (init containers are not counted). They ignore the time range picker.",
  ),
  podsRunning: translationKey(
    "Pods placed on a node with their containers running or starting. A pod whose container cannot run is counted under that problem instead, such as CrashLoopBackOff. Running does not mean healthy - a container can still be failing its readiness check.",
  ),
  podsCannotRun: translationKey(
    "Pods with a container that cannot run: it keeps crashing (CrashLoopBackOff), its image cannot be pulled (ImagePullBackOff) or its configuration is wrong. Retrying changes nothing until the cause is fixed. Any such pod marks the cluster Unhealthy.",
  ),
  podsPending: translationKey(
    "Pods the cluster has accepted but not started yet - usually waiting for a node with enough free CPU or memory, for an image to download, or for a volume. A pod pending for more than five minutes marks the cluster Degraded.",
  ),
  podsFailed: translationKey(
    "Pods whose containers have all stopped, with at least one ending in an error; they will not be restarted. One that failed in the last hour marks the cluster Degraded; older ones, and a finished job's, are history.",
  ),
  podsUnknown: translationKey(
    "Pods whose state Kubernetes cannot tell, usually because the node they run on stopped reporting. Any such pod marks the cluster Degraded.",
  ),
  nodesNotReady: translationKey(
    "Nodes whose Ready check is not passing - the node agent (kubelet) is unhealthy, cannot run pods or has stopped reporting - so no new pods are placed on them. Any such node marks the cluster Unhealthy.",
  ),

  // Summary cards - the latest inventory snapshot.
  clusterHealth: translationKey(
    "What Needs attention lists, from the latest inventory, not the selected range: Unhealthy if something is broken, such as a node not ready or a container that cannot run; Degraded if something needs a look; otherwise Healthy.",
  ),
  clusterHealthOpenShift: translationKey(
    "From Needs attention and OpenShift's operators in the latest inventory, not the selected range: Unhealthy if something is broken or an operator is unavailable; Degraded if something needs a look, an operator is degraded or an update fails; otherwise Healthy.",
  ),
  nodes: translationKey(
    "Nodes (the machines that run your pods) in the latest inventory, not the selected range. Nodes whose Ready check is failing are called out as not ready - new pods are not placed on them.",
  ),
  pods: translationKey(
    "Pods in the latest inventory in any phase - running, pending, completed or failed - not limited to the selected range. A pod is one or more containers that run together on a node.",
  ),
  namespaces: translationKey(
    "Namespaces in the latest inventory. A namespace is a named group that keeps one team's or app's resources separate from the rest of the cluster.",
  ),
  agentStatus: translationKey(
    "Connected while the Kubernetes agent keeps sending data to OneUptime; it switches to Disconnected about 15 to 20 minutes after data stops arriving. While disconnected, inventory counts on this page keep their last reported values.",
  ),
  aiAgent: translationKey(
    "Whether OneUptime AI can reach this cluster: Connected, Offline (signed off or not checked in for over 5 minutes) or Not installed. This is the Kubernetes AI agent that runs kubectl for OneUptime AI, not the telemetry agent in Agent Status. Opens AI → Agent.",
  ),

  podHealth: translationKey(
    "Pods in the latest inventory, each counted once as kubectl shows it: Running, Can't run (a container keeps crashing or cannot start), Pending (not started yet), Failed (stopped with an error) and Succeeded (finished without error). Not tied to the time range.",
  ),

  /*
   * Top consumers - each pod's snapshot row, as the Pods list reads it
   * (KubernetesResourceUtils.fetchTopPods): its latest reading, if from the
   * last 15 minutes (METRIC_STALE_MS). The ingest stores a pod's CPU only as
   * a share of its node's allocatable CPU, so a pod whose share is unknown
   * has none and is not ranked.
   */
  topCpuPods: translationKey(
    "The 5 pods using the most CPU, as a share of the allocatable CPU of the node each runs on (what the node can hand out to pods), leaving out pods whose share is unknown. Uses each pod's latest reading from the last 15 minutes and ignores the time range picker.",
  ),
  topMemoryPods: translationKey(
    "The 5 pods using the most memory, as a share of the allocatable memory of the node each runs on (what the node can hand out to pods), with the amount below. Uses each pod's latest reading from the last 15 minutes and ignores the time range picker.",
  ),

  // Insights page network card.
  networkThroughput: translationKey(
    "Bytes per second received and transmitted in each interval, added up across every node and network interface the agent reports. Worked out from the nodes' running byte counters rather than sampled directly.",
  ),
};

/*
 * The cluster overview's Cost card (Pages/Kubernetes/View/
 * KubernetesCostOverviewCard): fixed windows, not the page's range.
 */
export type KubernetesCostOverviewMetric =
  | "lastDaySpend"
  | "monthlyRunRate"
  | "idleSpend"
  | "efficiency";

export const KUBERNETES_COST_OVERVIEW_DESCRIPTIONS: Record<
  KubernetesCostOverviewMetric,
  string
> = {
  lastDaySpend: translationKey(
    "Everything this cluster cost in the last 24 hours, idle capacity included, as its cost engine priced it. Each hour's cost arrives about an hour after it closes, so this holds about 23 hours. Ignores the time range picker.",
  ),
  monthlyRunRate: translationKey(
    "A month at the average hourly spend of the last 7 days: that average times 730, the hours in a month. Hours with no cost data are left out, not counted as free. An estimate at list prices or your rate card, not your cloud bill.",
  ),
  idleSpend: translationKey(
    "What the cluster paid in the last 24 hours for node capacity no workload requested or used, plus cost the engine could not allocate, and its share of the spend. Amber from 25%, red from 40%.",
  ),
  efficiency: translationKey(
    "How much of their requested CPU and memory the workloads used in the last 24 hours, weighted by what that CPU and memory cost, as the Costs page counts it; above 100% means more than requested. Green from 70%, red below 40%.",
  ),
};

export type KubernetesCostMetric =
  // Cluster Costs page.
  | "totalSpend"
  | "workloadSpend"
  | "idleSpend"
  | "idlePercent"
  | "spendTrend"
  | "namespaceCpuCost"
  | "namespaceMemoryCost"
  | "namespaceStorageCost"
  | "namespaceOtherCost"
  | "namespaceTotalCost"
  | "workloadTotalCost"
  | "efficiency"
  // Project (all clusters) Costs page.
  | "fleetTotalSpend"
  | "fleetWorkloadSpend"
  | "fleetIdleSpend"
  | "fleetIdlePercent"
  | "fleetSpendTrend"
  | "clusterWorkloadCost"
  | "clusterIdleCost"
  | "clusterTotalCost"
  | "clusterEfficiency";

export const KUBERNETES_COST_METRIC_DESCRIPTIONS: Record<
  KubernetesCostMetric,
  string
> = {
  totalSpend: translationKey(
    "Everything this cluster cost in the selected range, as priced by its cost engine: CPU, memory, GPUs, storage, network and load balancers, including capacity no workload used.",
  ),
  workloadSpend: translationKey(
    "The part of total spend charged to namespaces and workloads - total spend minus idle and unallocated capacity.",
  ),
  idleSpend: translationKey(
    "Cost of node capacity that no workload requested or used in the selected range (idle), plus cost the engine reports as unallocated. Running fewer or smaller nodes lowers it.",
  ),
  idlePercent: translationKey(
    "Idle spend as a share of total spend in the selected range. The bar turns amber at 25% and red at 40% - a high share means paying for node capacity your workloads do not use.",
  ),
  spendTrend: translationKey(
    "Cluster cost over time, idle capacity included. Each point adds up the cost records that start in that interval of the chart, so longer ranges use bigger intervals and show taller points.",
  ),
  namespaceCpuCost: translationKey(
    "Cost of the CPU this namespace was charged for in the selected range. The cost engine charges for the larger of what was requested and what was used.",
  ),
  namespaceMemoryCost: translationKey(
    "Cost of the memory this namespace was charged for in the selected range, based on the larger of requested and used memory.",
  ),
  namespaceStorageCost: translationKey(
    "Cost of the persistent volumes (disks that outlive a pod) this namespace used in the selected range.",
  ),
  namespaceOtherCost: translationKey(
    "Everything in the namespace's total that is not CPU, memory or storage, such as GPUs, network traffic, load balancers and shared costs.",
  ),
  namespaceTotalCost: translationKey(
    "All costs for this namespace in the selected range. The percentage and bar show its share of the cluster's total spend, idle capacity included.",
  ),
  workloadTotalCost: translationKey(
    "All costs for this workload (a Deployment, StatefulSet, Job and so on) in the selected range. The percentage and bar show its share of workload spend, which leaves idle capacity out.",
  ),
  efficiency: translationKey(
    "How much of the requested CPU and memory was used in the selected range, weighted by what that CPU and memory cost; above 100% means more was used than requested. Green from 70%, red below 40%: low means paying for unused requests.",
  ),

  fleetTotalSpend: translationKey(
    "Everything all Kubernetes clusters in this project cost in the selected range, as priced by each cluster's cost engine, including capacity no workload used.",
  ),
  fleetWorkloadSpend: translationKey(
    "Total spend minus idle capacity, across all clusters. Cost an engine reports as unallocated is counted here rather than as idle.",
  ),
  fleetIdleSpend: translationKey(
    "Cost of node capacity that no workload requested or used, across all clusters in the selected range. Unallocated cost is not included here.",
  ),
  fleetIdlePercent: translationKey(
    "Idle spend as a share of total spend across all clusters in the selected range. The bar turns amber at 25% and red at 40%.",
  ),
  fleetSpendTrend: translationKey(
    "Cost of all clusters over time, idle capacity included. Each point adds up the cost records that start in that interval of the chart, so longer ranges show taller points.",
  ),
  clusterWorkloadCost: translationKey(
    "What this cluster spent on workloads in the selected range: its total cost minus idle capacity.",
  ),
  clusterIdleCost: translationKey(
    "What this cluster spent in the selected range on node capacity that no workload requested or used.",
  ),
  clusterTotalCost: translationKey(
    "Everything this cluster cost in the selected range. The percentage and bar show its share of spend across all clusters.",
  ),
  clusterEfficiency: translationKey(
    "How much of the requested CPU and memory this cluster's workloads used in the selected range, weighted by what that CPU and memory cost. Idle capacity is not counted. Green from 70%, red below 40%.",
  ),
};

export type KubernetesRightSizingMetric =
  | "potentialSaving"
  | "overprovisioned"
  | "underprovisioned"
  | "analyzed"
  | "cpuRequest"
  | "memoryRequest"
  | "estimatedSaving";

export const KUBERNETES_RIGHT_SIZING_METRIC_DESCRIPTIONS: Record<
  KubernetesRightSizingMetric,
  string
> = {
  potentialSaving: translationKey(
    "Estimated monthly saving if every recommendation below were applied, scaled from the selected range to a 730-hour month. Containers that would cost more after the change are not subtracted from it.",
  ),
  overprovisioned: translationKey(
    "Containers whose recommendation (observed demand plus 25% headroom) is more than 15% below their current CPU or memory request. Lowering those requests frees node capacity and saves money.",
  ),
  underprovisioned: translationKey(
    "Containers whose recommendation is more than 15% above their CPU or memory request. They use more than they reserve, so a busy node can slow them down, and they are among the first killed or evicted when memory runs short.",
  ),
  analyzed: translationKey(
    "Containers with cost data in the selected range, including ones already right-sized. Each container of a workload counts once however many replicas it runs; idle capacity is left out.",
  ),
  cpuRequest: translationKey(
    "Current CPU request and the recommended one: the 95th percentile of hourly CPU usage (95% of hourly readings were lower) plus 25% headroom. Needs 24 hours of data; within 15% counts as right-sized.",
  ),
  memoryRequest: translationKey(
    "Current memory request and the recommended one: the highest memory peak any replica reached, plus 25% headroom. Shows a dash when there is under 24 hours of data or no peak (the agent reads peaks from Prometheus).",
  ),
  estimatedSaving: translationKey(
    "Projected monthly change in cost if this container's recommendation is applied, scaled from the selected range to a 730-hour month. Green is a saving; amber with + is the extra cost of giving it enough.",
  ),
};
