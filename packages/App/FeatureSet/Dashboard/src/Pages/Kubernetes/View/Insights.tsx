import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import EmbeddedMetricCard from "../../../Components/Metrics/EmbeddedMetricCard";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import KubernetesResourceUtils from "../Utils/KubernetesResourceUtils";
import KubernetesNetworkThroughputChart from "./KubernetesNetworkThroughputChart";
import KubernetesCpuUtils, {
  NodeAllocatableCpu,
} from "../Utils/KubernetesCpuUtils";
import useNodeAllocatableCpu from "../Utils/useNodeAllocatableCpu";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import { KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS } from "../../../Components/MetricDescriptions/KubernetesClusterMetricDescriptions";
import { TimeRangeZoomScope } from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import TimeRangeZoomHint from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomHint";
import { chartWordsInReadersLanguage } from "../../../Components/Metrics/Utils/ChartWordsInReadersLanguage";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translateText, Translator } from "Common/UI/Utils/TranslateTemplate";

interface MetricSpec {
  variable: string;
  title: string;
  description: string;
  legend: string;
  legendUnit: string;
  metricName: string;
  aggregation: AggregationType;
  yAxisFormatter?: (value: number) => string;
  transformValue?:
    | ((value: number, dataPoint: AggregatedModel) => number)
    | undefined;
}

function buildQuery(
  spec: MetricSpec,
  clusterIdentifier: string,
): MetricQueryConfigData {
  return {
    metricAliasData: {
      metricVariable: spec.variable,
      title: spec.title,
      description: spec.description,
      legend: spec.legend,
      legendUnit: spec.legendUnit,
    },
    metricQueryData: {
      filterData: {
        metricName: spec.metricName,
        attributes: {
          "resource.k8s.cluster.name": clusterIdentifier,
        },
        aggegationType: spec.aggregation,
        aggregateBy: {},
      },
      /*
       * Still each series' whole map (#12507): with no getSeries this
       * chart draws every series of the cluster as one line, and what it
       * should draw instead - a line each, or one total - is #12713.
       */
      groupBy: {
        attributes: true,
      },
    },
    yAxisValueFormatter: spec.yAxisFormatter,
    transformValue: spec.transformValue,
  };
}

/*
 * `description` is for a section whose chart has no title of its own (the
 * network throughput chart). Metric-query sections already caption every
 * chart they draw, so they pass none.
 */
function getSectionTitle(
  icon: IconProp,
  title: string,
  description?: string | undefined,
): ReactElement {
  return (
    <div className="flex items-center gap-2">
      <Icon icon={icon} className="h-5 w-5 text-gray-500" />
      {/* The (i) after the title's last word (#7348, #8044). */}
      <WordsWithInfoTooltip
        className="min-w-0"
        text={translateText(title) || title}
        label={title}
        description={description}
      />
    </div>
  );
}

function getNodeQueries(
  cluster: string,
  allocatable: NodeAllocatableCpu | null,
): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "node_cpu_utilization",
        title: "Node CPU Utilization",
        description:
          "CPU usage as a percentage of allocatable CPU, broken down per node.",
        legend: "CPU",
        legendUnit: "%",
        metricName: "k8s.node.cpu.utilization",
        aggregation: AggregationType.Avg,
        transformValue: KubernetesCpuUtils.makeCpuPercentTransform(allocatable),
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "node_memory_usage",
        title: "Node Memory Usage",
        description:
          "Memory bytes used across all nodes, broken down per node.",
        legend: "Memory",
        legendUnit: "",
        metricName: "k8s.node.memory.usage",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "node_filesystem_usage",
        title: "Node Filesystem Usage",
        description:
          "Filesystem bytes used across all nodes, broken down per node.",
        legend: "Filesystem",
        legendUnit: "",
        metricName: "k8s.node.filesystem.usage",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
  ];
}

function getPodQueries(
  cluster: string,
  allocatable: NodeAllocatableCpu | null,
): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "pod_cpu_utilization",
        title: "Pod CPU Utilization",
        description:
          "CPU usage as a percentage of node allocatable CPU, per pod.",
        legend: "Pod CPU",
        legendUnit: "%",
        metricName: "k8s.pod.cpu.utilization",
        aggregation: AggregationType.Avg,
        transformValue: KubernetesCpuUtils.makeCpuPercentTransform(allocatable),
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "pod_memory_usage",
        title: "Pod Memory Usage",
        description:
          "Memory bytes used across all pods in the cluster, summed across pods.",
        legend: "Pod Memory",
        legendUnit: "",
        metricName: "k8s.pod.memory.usage",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
  ];
}

const KubernetesClusterInsights: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [cluster, setCluster] = useState<KubernetesCluster | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const [timeRange, setTimeRange] = useState<RangeStartAndEndDateTime>({
    range: TimeRange.PAST_ONE_HOUR,
  });

  const [startAndEndDate, setStartAndEndDate] = useState<InBetween<Date>>(
    RangeStartAndEndDateTimeUtil.getStartAndEndDate({
      range: TimeRange.PAST_ONE_HOUR,
    }),
  );

  const handleTimeRangeChange: (
    newTimeRange: RangeStartAndEndDateTime,
  ) => void = useCallback((newTimeRange: RangeStartAndEndDateTime): void => {
    setTimeRange(newTimeRange);
    setStartAndEndDate(
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(newTimeRange),
    );
  }, []);

  const fetchCluster: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    try {
      const item: KubernetesCluster | null = await ModelAPI.getItem({
        modelType: KubernetesCluster,
        id: modelId,
        select: {
          clusterIdentifier: true,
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

  // Per-node allocatable CPU — denominator for the true CPU% transform.
  const allocatable: NodeAllocatableCpu | null = useNodeAllocatableCpu(
    cluster?.clusterIdentifier || undefined,
  );

  if (isLoading) {
    return <PageSkeleton shape="chart" />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!cluster) {
    return <ErrorMessage message="Cluster not found." />;
  }

  const clusterIdentifier: string = cluster.clusterIdentifier || "";

  /*
   * Issue #4105: the three cards share the page's range, so a drag on any
   * chart in them - the network chart included - narrows all three, and a
   * double-click on any of them (or Reset zoom beside any card's picker)
   * puts the range back. The page, not each card, keeps the zoom; a card
   * keeping its own could not undo a zoom made in another card.
   */
  return (
    <TimeRangeZoomScope
      timeRange={timeRange}
      onTimeRangeChange={handleTimeRangeChange}
    >
      <EmbeddedMetricCard
        title={getSectionTitle(IconProp.CPUChip, "Compute & Storage")}
        description="CPU, memory and filesystem usage across all nodes in the cluster."
        queryConfigs={chartWordsInReadersLanguage(
          getNodeQueries(clusterIdentifier, allocatable),
          translator,
        )}
        timeRange={timeRange}
        onTimeRangeChange={handleTimeRangeChange}
        startAndEndDate={startAndEndDate}
      />

      <EmbeddedMetricCard
        title={getSectionTitle(
          IconProp.Signal,
          "Network",
          KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS.networkThroughput,
        )}
        description="Per-second inbound and outbound network throughput across all nodes."
        timeRange={timeRange}
        onTimeRangeChange={handleTimeRangeChange}
        startAndEndDate={startAndEndDate}
      >
        {/*
         * The throughput chart has no header of its own to name the drag
         * in, so the hint gets a slim row above it, revealed on hover.
         */}
        <div className="group/zoomhint">
          <div className="mb-1 flex justify-end">
            <TimeRangeZoomHint revealOnHover={true} className="leading-3" />
          </div>
          <KubernetesNetworkThroughputChart
            clusterIdentifier={clusterIdentifier}
            startDate={startAndEndDate.startValue}
            endDate={startAndEndDate.endValue}
          />
        </div>
      </EmbeddedMetricCard>

      <EmbeddedMetricCard
        title={getSectionTitle(IconProp.Circle, "Pods")}
        description="CPU and memory usage aggregated across all pods in the cluster."
        queryConfigs={chartWordsInReadersLanguage(
          getPodQueries(clusterIdentifier, allocatable),
          translator,
        )}
        timeRange={timeRange}
        onTimeRangeChange={handleTimeRangeChange}
        startAndEndDate={startAndEndDate}
      />
    </TimeRangeZoomScope>
  );
};

export default KubernetesClusterInsights;
