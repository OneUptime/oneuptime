import PageComponentProps from "../../PageComponentProps";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import Card from "Common/UI/Components/Card/Card";
import MetricQueryConfigData, {
  ChartSeries,
} from "Common/Types/Metrics/MetricQueryConfigData";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import DatabaseServerWorkloadBadge from "../../../Components/DatabaseServer/DatabaseServerWorkloadBadge";
import { getKubernetesDatabaseWorkloadCandidates } from "../../../Components/DatabaseServer/DatabaseWorkloadLookup";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import AggregateModel from "Common/Types/BaseDatabase/AggregatedModel";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import KubernetesOverviewTab, {
  SummaryField,
} from "../../../Components/Kubernetes/KubernetesOverviewTab";
import { KUBERNETES_RESOURCE_METRIC_DESCRIPTIONS } from "../../../Components/MetricDescriptions/KubernetesResourceMetricDescriptions";
import KubernetesContainersTab from "../../../Components/Kubernetes/KubernetesContainersTab";
import { useKubernetesEventsTab } from "../../../Components/Kubernetes/KubernetesEventsTab";
import KubernetesLogsTab from "../../../Components/Kubernetes/KubernetesLogsTab";
import KubernetesMetricsTab from "../../../Components/Kubernetes/KubernetesMetricsTab";
import KubernetesPodTracesTab from "../../../Components/Kubernetes/KubernetesPodTracesTab";
import KubernetesPodExceptionsTab from "../../../Components/Kubernetes/KubernetesPodExceptionsTab";
import KubernetesPodIncidentsAlertsTab from "../../../Components/Kubernetes/KubernetesPodIncidentsAlertsTab";
import KubernetesEnvVarsTab from "../../../Components/Kubernetes/KubernetesEnvVarsTab";
import KubernetesVolumeMountsTab from "../../../Components/Kubernetes/KubernetesVolumeMountsTab";
import { KubernetesPodObject } from "../Utils/KubernetesObjectParser";
import { getPodOwnerReferences } from "../Utils/KubernetesOpenShiftResources";
import { fetchLatestK8sObject } from "../Utils/KubernetesObjectFetcher";
import KubernetesResourceUtils from "../Utils/KubernetesResourceUtils";
import KubernetesCpuUtils, {
  NodeAllocatableCpu,
} from "../Utils/KubernetesCpuUtils";
import useNodeAllocatableCpu from "../Utils/useNodeAllocatableCpu";
import KubernetesYamlTab from "../../../Components/Kubernetes/KubernetesYamlTab";
import StatusBadge, {
  StatusBadgeType,
} from "Common/UI/Components/StatusBadge/StatusBadge";
import KubernetesResourceLink from "../../../Components/Kubernetes/KubernetesResourceLink";
import KubernetesImageReferenceView from "../../../Components/Kubernetes/KubernetesImageReferenceView";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import KubernetesPartHero from "../../../Components/Kubernetes/Part/KubernetesPartHero";
import KubernetesPartOverview from "../../../Components/Kubernetes/Part/KubernetesPartOverview";
import useKubernetesPart, {
  KubernetesPartState,
} from "../Utils/UseKubernetesPart";
import {
  KubernetesPartRoutes,
  getKubernetesContainerRoute,
  getKubernetesNamespaceParam,
  getKubernetesPartRoutes,
} from "../Utils/KubernetesPartRoutes";
import { getKubernetesPartDetailsCard } from "../Utils/KubernetesPartFacts";
import Route from "Common/Types/API/Route";

const KubernetesClusterPodDetail: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(2);
  const podName: string = Navigation.getLastParamAsString();
  // Which one: a StatefulSet's postgres-0 can run in every namespace.
  const namespaceParam: string | undefined = getKubernetesNamespaceParam();

  const [cluster, setCluster] = useState<KubernetesCluster | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [podObject, setPodObject] = useState<KubernetesPodObject | null>(null);
  const [isLoadingObject, setIsLoadingObject] = useState<boolean>(true);

  const fetchCluster: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    try {
      const item: KubernetesCluster | null = await ModelAPI.getItem({
        modelType: KubernetesCluster,
        id: modelId,
        select: {
          clusterIdentifier: true,
          /*
           * The name is display-only: the Logs tab's locked cluster chip
           * reads it instead of the machine identifier.
           */
          name: true,
        },
      });
      setCluster(item);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchCluster().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  // Fetch the K8s pod object for overview/containers tabs
  useEffect(() => {
    if (!cluster?.clusterIdentifier) {
      return;
    }

    const fetchPodObject: () => Promise<void> = async (): Promise<void> => {
      setIsLoadingObject(true);
      try {
        const obj: KubernetesPodObject | null =
          await fetchLatestK8sObject<KubernetesPodObject>({
            clusterIdentifier: cluster.clusterIdentifier || "",
            resourceType: "pods",
            resourceName: podName,
            namespace: namespaceParam,
          });
        setPodObject(obj);
      } catch {
        // Graceful degradation — overview tab shows empty state
      }
      setIsLoadingObject(false);
    };

    fetchPodObject().catch(() => {});
  }, [cluster?.clusterIdentifier, podName, namespaceParam]);

  /*
   * The pod as the cluster's rules read it, for its hero and what needs
   * attention on it (KubernetesPartFacts).
   */
  const partState: KubernetesPartState = useKubernetesPart({
    clusterId: modelId,
    kind: "Pod",
    name: podName,
    namespace: namespaceParam,
  });
  const routes: KubernetesPartRoutes = getKubernetesPartRoutes(modelId);

  // Per-node allocatable CPU — denominator for the true CPU% transform.
  const allocatable: NodeAllocatableCpu | null = useNodeAllocatableCpu(
    cluster?.clusterIdentifier || undefined,
  );

  /*
   * The pod's Events, read as the page opens: the Events tab says how
   * many warnings there are before it is opened.
   */
  const eventsTab: Tab = useKubernetesEventsTab({
    clusterIdentifier: cluster?.clusterIdentifier || "",
    clusterId: modelId,
    scope: isLoadingObject
      ? null
      : {
          kind: "object",
          objectKind: "Pod",
          objectName: podName,
          namespace: podObject?.metadata.namespace,
        },
    title: "Pod Events",
    description: "Kubernetes events for this pod in the last 24 hours.",
    resourceKind: "Pod",
  });

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!cluster) {
    return <ErrorMessage message="Cluster not found." />;
  }

  const clusterIdentifier: string = cluster.clusterIdentifier || "";
  const podNamespace: string | undefined =
    podObject?.metadata.namespace || namespaceParam;
  // Its metrics only: a same-named pod in another namespace is another pod.
  const namespaceAttribute: Record<string, string> = podNamespace
    ? { "resource.k8s.namespace.name": podNamespace }
    : {};

  const getContainerSeries: (data: AggregateModel) => ChartSeries = (
    data: AggregateModel,
  ): ChartSeries => {
    const attributes: Record<string, unknown> =
      (data["attributes"] as Record<string, unknown>) || {};
    const containerName: string =
      (attributes["resource.k8s.container.name"] as string) ||
      "Unknown Container";
    return { title: containerName };
  };

  const cpuQuery: MetricQueryConfigData = {
    metricAliasData: {
      metricVariable: "container_cpu",
      title: translator.translateText("Container CPU Utilization"),
      description: translator.translateTemplate(
        "CPU utilization for containers in pod {{podName}}",
        { podName: podName },
      ),
      legend: translator.translateText("CPU"),
      legendUnit: "%",
    },
    metricQueryData: {
      filterData: {
        metricName: "container.cpu.utilization",
        attributes: {
          "resource.k8s.cluster.name": clusterIdentifier,
          "resource.k8s.pod.name": podName,
          ...namespaceAttribute,
        },
        aggegationType: AggregationType.Avg,
        aggregateBy: {},
      },
      groupBy: {
        attributes: true,
      },
    },
    getSeries: getContainerSeries,
    transformValue: KubernetesCpuUtils.makeCpuPercentTransform(allocatable),
  };

  const memoryQuery: MetricQueryConfigData = {
    metricAliasData: {
      metricVariable: "container_memory",
      title: translator.translateText("Container Memory Usage"),
      description: translator.translateTemplate(
        "Memory usage for containers in pod {{podName}}",
        { podName: podName },
      ),
      legend: translator.translateText("Memory"),
      legendUnit: "",
    },
    metricQueryData: {
      filterData: {
        metricName: "container.memory.usage",
        attributes: {
          "resource.k8s.cluster.name": clusterIdentifier,
          "resource.k8s.pod.name": podName,
          ...namespaceAttribute,
        },
        aggegationType: AggregationType.Avg,
        aggregateBy: {},
      },
      groupBy: {
        attributes: true,
      },
    },
    getSeries: getContainerSeries,
    yAxisValueFormatter: KubernetesResourceUtils.formatBytesForChart,
  };

  const podCpuQuery: MetricQueryConfigData = {
    metricAliasData: {
      metricVariable: "pod_cpu",
      title: translator.translateText("Pod CPU Utilization"),
      description: translator.translateTemplate(
        "CPU utilization for pod {{podName}}",
        { podName: podName },
      ),
      legend: translator.translateText("CPU"),
      legendUnit: "%",
    },
    metricQueryData: {
      filterData: {
        metricName: "k8s.pod.cpu.utilization",
        attributes: {
          "resource.k8s.cluster.name": clusterIdentifier,
          "resource.k8s.pod.name": podName,
          ...namespaceAttribute,
        },
        aggegationType: AggregationType.Avg,
        aggregateBy: {},
      },
      groupBy: {
        attributes: true,
      },
    },
    transformValue: KubernetesCpuUtils.makeCpuPercentTransform(allocatable),
  };

  const podMemoryQuery: MetricQueryConfigData = {
    metricAliasData: {
      metricVariable: "pod_memory",
      title: translator.translateText("Pod Memory Usage"),
      description: translator.translateTemplate(
        "Memory usage for pod {{podName}}",
        { podName: podName },
      ),
      legend: translator.translateText("Memory"),
      legendUnit: "",
    },
    metricQueryData: {
      filterData: {
        metricName: "k8s.pod.memory.usage",
        attributes: {
          "resource.k8s.cluster.name": clusterIdentifier,
          "resource.k8s.pod.name": podName,
          ...namespaceAttribute,
        },
        aggegationType: AggregationType.Avg,
        aggregateBy: {},
      },
      groupBy: {
        attributes: true,
      },
    },
    yAxisValueFormatter: KubernetesResourceUtils.formatBytesForChart,
  };

  /*
   * What Kubernetes reports about the pod, in one Details card under the
   * hero: the hero already names its cluster, its status and where it runs.
   */
  const summaryFields: Array<SummaryField> = [
    { title: "Pod Name", value: podName, copyText: podName },
  ];

  if (podObject) {
    // Compute restart count
    const restartCount: number = podObject.status.containerStatuses.reduce(
      (sum: number, cs: { restartCount: number }) => {
        return sum + cs.restartCount;
      },
      0,
    );

    // Compute container images
    const containerImages: Array<string> = podObject.spec.containers.map(
      (c: { image: string }) => {
        return c.image;
      },
    );

    summaryFields.push(
      {
        title: "Namespace",
        value: podObject.metadata.namespace ? (
          <KubernetesResourceLink
            modelId={modelId}
            resourceKind="Namespace"
            resourceName={podObject.metadata.namespace}
          />
        ) : (
          "default"
        ),
      },
      /*
       * The pod's phase as Kubernetes reports it, plain: a crash-looping
       * pod's phase is Running, and a green Running under the hero's red
       * CrashLoopBackOff read as two answers. Its health is the hero's.
       */
      {
        title: "Phase",
        value: podObject.status.phase || "Unknown",
      },
      {
        title: "QoS Class",
        value: podObject.status.qosClass || "N/A",
      },
      {
        title: "Restarts",
        description: KUBERNETES_RESOURCE_METRIC_DESCRIPTIONS.podRestarts,
        value: (
          <StatusBadge
            text={restartCount.toString()}
            type={
              restartCount > 0
                ? StatusBadgeType.Warning
                : StatusBadgeType.Neutral
            }
          />
        ),
      },
      {
        title: "Node",
        value: podObject.spec.nodeName ? (
          <KubernetesResourceLink
            modelId={modelId}
            resourceKind="Node"
            resourceName={podObject.spec.nodeName}
          />
        ) : (
          "N/A"
        ),
      },
      { title: "Pod IP", value: podObject.status.podIP || "N/A" },
      { title: "Host IP", value: podObject.status.hostIP || "N/A" },
      {
        title: "Service Account",
        value: podObject.spec.serviceAccountName || "default",
      },
      {
        title: "Images",
        value: (
          <div className="space-y-2">
            {containerImages.map((img: string, idx: number) => {
              return <KubernetesImageReferenceView key={idx} reference={img} />;
            })}
          </div>
        ),
      },
      {
        title: "Created",
        value: podObject.metadata.creationTimestamp
          ? KubernetesResourceUtils.formatAge(
              podObject.metadata.creationTimestamp,
            )
          : "N/A",
      },
    );
  }

  const tabs: Array<Tab> = [
    {
      name: "Overview",
      children: (
        <>
          <KubernetesPartOverview
            clusterId={modelId}
            clusterIdentifier={clusterIdentifier}
            kind="Pod"
            read={partState.read}
            error={partState.error}
            onRetry={partState.refresh}
            routes={routes}
          />
          <KubernetesOverviewTab
            summaryFields={summaryFields}
            labels={podObject?.metadata.labels || {}}
            annotations={podObject?.metadata.annotations || {}}
            conditions={podObject?.status.conditions}
            ownerReferences={
              podObject ? getPodOwnerReferences(podObject.metadata) : undefined
            }
            namespace={podObject?.metadata.namespace}
            modelId={modelId}
            isLoading={isLoadingObject}
            detailsCard={getKubernetesPartDetailsCard("Pod")}
          />
        </>
      ),
    },
    {
      name: "Containers",
      children: podObject ? (
        <KubernetesContainersTab
          containers={podObject.spec.containers}
          initContainers={podObject.spec.initContainers}
          containerStatuses={podObject.status.containerStatuses}
          initContainerStatuses={podObject.status.initContainerStatuses}
          // Each container's own page, this pod's (#9732).
          getContainerRoute={(containerName: string): Route => {
            return getKubernetesContainerRoute(modelId, {
              name: containerName,
              pod: podName,
              namespace: podNamespace,
            });
          }}
        />
      ) : isLoadingObject ? (
        <TableSkeleton rows={3} />
      ) : (
        <div className="text-gray-500 text-sm p-4">
          {translator.translateText(
            "Container details not yet available. Ensure the kubernetes-agent Helm chart has resourceSpecs.enabled set to true.",
          )}
        </div>
      ),
    },
    {
      name: "Env Vars",
      children: podObject ? (
        <KubernetesEnvVarsTab
          containers={podObject.spec.containers}
          initContainers={podObject.spec.initContainers}
          containerStatuses={podObject.status.containerStatuses}
          initContainerStatuses={podObject.status.initContainerStatuses}
        />
      ) : isLoadingObject ? (
        <TableSkeleton rows={3} />
      ) : (
        <div className="text-gray-500 text-sm p-4">
          {translator.translateText(
            "Environment variable details not yet available. Ensure the kubernetes-agent Helm chart has resourceSpecs.enabled set to true.",
          )}
        </div>
      ),
    },
    {
      name: "Volume Mounts",
      children: podObject ? (
        <KubernetesVolumeMountsTab
          containers={podObject.spec.containers}
          initContainers={podObject.spec.initContainers}
          containerStatuses={podObject.status.containerStatuses}
          initContainerStatuses={podObject.status.initContainerStatuses}
        />
      ) : isLoadingObject ? (
        <TableSkeleton rows={3} />
      ) : (
        <div className="text-gray-500 text-sm p-4">
          {translator.translateText(
            "Volume mount details not yet available. Ensure the kubernetes-agent Helm chart has resourceSpecs.enabled set to true.",
          )}
        </div>
      ),
    },
    eventsTab,
    {
      name: "Logs",
      children: (
        <KubernetesLogsTab
          clusterIdentifier={clusterIdentifier}
          clusterName={cluster.name}
          podName={podName}
          namespace={podNamespace}
        />
      ),
    },
    {
      name: "Metrics",
      children: (
        <Card
          title={translator.translateTemplate("Pod Metrics: {{podName}}", {
            podName: podName,
          })}
          description="CPU, memory, and container-level resource usage for this pod over the selected time range (the past hour by default)."
        >
          <KubernetesMetricsTab
            queryConfigs={[podCpuQuery, podMemoryQuery, cpuQuery, memoryQuery]}
          />
        </Card>
      ),
    },
    {
      name: "Traces",
      children: (
        <KubernetesPodTracesTab
          clusterIdentifier={clusterIdentifier}
          clusterName={cluster.name}
          podName={podName}
          namespace={podNamespace}
        />
      ),
    },
    {
      name: "Exceptions",
      children: (
        <KubernetesPodExceptionsTab
          clusterIdentifier={clusterIdentifier}
          podName={podName}
          namespace={podNamespace}
        />
      ),
    },
    {
      name: "Incidents & Alerts",
      children: <KubernetesPodIncidentsAlertsTab clusterId={modelId} />,
    },
    {
      name: "YAML",
      children: (
        <KubernetesYamlTab
          clusterIdentifier={clusterIdentifier}
          resourceType="pods"
          resourceName={podName}
          namespace={podNamespace}
        />
      ),
    },
  ];

  return (
    <Fragment>
      {/*
       * What the pod is and how it is doing, in Kubernetes' own words,
       * above its tabs (KubernetesPartHero).
       */}
      <KubernetesPartHero
        kind="Pod"
        name={podName}
        read={partState.read}
        clusterName={cluster.name || clusterIdentifier}
        routes={routes}
        namespace={namespaceParam}
      />
      {/*
       * The Database this pod is a member of, if any — by the workloads
       * that own it and by how discovery classifies it — or the one whose
       * cluster it is only labelled part of (a pooler). Asked once the pod
       * object (its namespace, owners and containers) has loaded.
       */}
      <DatabaseServerWorkloadBadge
        resourceLabel="pod"
        target={
          isLoadingObject
            ? null
            : {
                platform: "kubernetes",
                parentId: modelId,
                namespace: podObject?.metadata.namespace,
                ...getKubernetesDatabaseWorkloadCandidates({
                  kind: "Pod",
                  name: podName,
                  namespace: podObject?.metadata.namespace,
                  phase: podObject?.status.phase,
                  labels: podObject?.metadata.labels,
                  ownerReferences: podObject?.metadata.ownerReferences,
                  containers: podObject?.spec.containers,
                }),
              }
        }
      />
      <Tabs label="Pod" tabs={tabs} onTabChange={() => {}} />
    </Fragment>
  );
};

export default KubernetesClusterPodDetail;
