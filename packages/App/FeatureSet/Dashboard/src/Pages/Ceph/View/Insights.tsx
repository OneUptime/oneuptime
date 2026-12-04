import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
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
import CephRateChart from "../../../Components/Ceph/CephRateChart";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import { CEPH_METRIC_DESCRIPTIONS } from "../../../Components/MetricDescriptions/CephMetricDescriptions";
import { TimeRangeZoomScope } from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import TimeRangeZoomHint from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomHint";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { chartWordsInReadersLanguage } from "../../../Components/Metrics/Utils/ChartWordsInReadersLanguage";
import { getSeriesNamedBy } from "../../../Utils/MetricSeriesKeys";

/*
 * Curated MetricView presets sharing one time-range state — the Ceph
 * analog of Pages/Kubernetes/View/Insights.tsx. Explicitly NOT computed
 * recommendations; the spec scopes Insights to curated charts.
 */

interface MetricSpec {
  variable: string;
  title: string;
  description: string;
  legend: string;
  legendUnit: string;
  metricName: string;
  aggregation: AggregationType;
  // What tells the chart's lines apart: a pool or an OSD (#12723). Unset: one line.
  seriesKeys?: Array<string> | undefined;
}

function buildQuery(
  spec: MetricSpec,
  clusterName: string,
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
          "resource.ceph.cluster.name": clusterName,
        },
        aggegationType: spec.aggregation,
        aggregateBy: {},
      },
      /*
       * A line each pool or OSD, named for it, and MetricView's top 10 of
       * them by default (#12723). Grouped by each series' whole map with
       * no getSeries, the chart drew every one as one zig-zag line.
       */
      ...(spec.seriesKeys ? { groupByAttributeKeys: spec.seriesKeys } : {}),
    },
    getSeries: spec.seriesKeys
      ? getSeriesNamedBy(spec.seriesKeys, spec.legend)
      : undefined,
  };
}

function getSectionTitle(icon: IconProp, title: string): ReactElement {
  return (
    <div className="flex items-center gap-2">
      <Icon icon={icon} className="h-5 w-5 text-gray-500" />
      <span>{title}</span>
    </div>
  );
}

function getCapacityQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "cluster_used_bytes",
        title: "Cluster Capacity Used",
        description: "Raw storage used across all OSDs (bytes).",
        legend: "Used",
        legendUnit: "bytes",
        metricName: "ceph_cluster_total_used_bytes",
        aggregation: AggregationType.Max,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "pool_stored",
        title: "Stored Bytes per Pool",
        description:
          "Bytes clients stored in each pool, before replication copies (Ceph's STORED figure).",
        legend: "Stored",
        legendUnit: "bytes",
        metricName: "ceph_pool_stored",
        aggregation: AggregationType.Max,
        seriesKeys: ["pool_id"],
      },
      cluster,
    ),
  ];
}

function getLatencyQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "osd_apply_latency",
        title: "OSD Apply Latency",
        description: "Apply latency per OSD (ms).",
        legend: "Apply",
        legendUnit: "ms",
        metricName: "ceph_osd_apply_latency_ms",
        aggregation: AggregationType.Avg,
        seriesKeys: ["ceph_daemon"],
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "osd_commit_latency",
        title: "OSD Commit Latency",
        description: "Commit latency per OSD (ms).",
        legend: "Commit",
        legendUnit: "ms",
        metricName: "ceph_osd_commit_latency_ms",
        aggregation: AggregationType.Avg,
        seriesKeys: ["ceph_daemon"],
      },
      cluster,
    ),
  ];
}

function getDataHealthQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "objects_degraded",
        title: "Degraded Objects",
        description:
          "Objects with fewer replicas than configured. Non-zero means redundancy is reduced.",
        legend: "Degraded",
        legendUnit: "",
        metricName: "ceph_num_objects_degraded",
        aggregation: AggregationType.Max,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "objects_misplaced",
        title: "Misplaced Objects",
        description:
          "Objects not stored on their CRUSH-intended OSDs (usually during rebalancing).",
        legend: "Misplaced",
        legendUnit: "",
        metricName: "ceph_num_objects_misplaced",
        aggregation: AggregationType.Max,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "pg_degraded",
        title: "Degraded Placement Groups",
        description: "Placement groups with reduced redundancy.",
        legend: "Degraded PGs",
        legendUnit: "",
        metricName: "ceph_pg_degraded",
        aggregation: AggregationType.Max,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "pg_undersized",
        title: "Undersized Placement Groups",
        description:
          "Placement groups mapped to fewer OSDs than their configured replica count.",
        legend: "Undersized PGs",
        legendUnit: "",
        metricName: "ceph_pg_undersized",
        aggregation: AggregationType.Max,
      },
      cluster,
    ),
  ];
}

const CephClusterInsights: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [cluster, setCluster] = useState<CephCluster | null>(null);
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
      const item: CephCluster | null = await ModelAPI.getItem({
        modelType: CephCluster,
        id: modelId,
        select: {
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

  if (isLoading) {
    return <PageSkeleton shape="chart" />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!cluster?.name) {
    return <ErrorMessage message="Cluster not found." />;
  }

  const clusterName: string = cluster.name;

  return (
    /*
     * The four cards share the page's one range, so they share one zoom
     * too: a drag on a chart in any card zooms every card, and a
     * double-click on a chart in any card (or "Reset zoom" beside any
     * card's picker) puts the range back, even after a zoom made in
     * another card. A card's Refresh re-sends the zoomed range unchanged,
     * so it keeps the zoom.
     */
    <TimeRangeZoomScope
      timeRange={timeRange}
      onTimeRangeChange={handleTimeRangeChange}
    >
      <EmbeddedMetricCard
        title={getSectionTitle(IconProp.ChartBar, "Capacity")}
        description="Cluster-wide capacity usage and per-pool stored bytes."
        queryConfigs={chartWordsInReadersLanguage(
          getCapacityQueries(clusterName),
          translator,
        )}
        timeRange={timeRange}
        onTimeRangeChange={handleTimeRangeChange}
        startAndEndDate={startAndEndDate}
      />

      <EmbeddedMetricCard
        title={getSectionTitle(IconProp.Signal, "Client I/O")}
        description="Per-second client IOPS and throughput summed across all pools."
        timeRange={timeRange}
        onTimeRangeChange={handleTimeRangeChange}
        startAndEndDate={startAndEndDate}
      >
        {/*
         * The card holds only these two rate charts, so nothing else in it
         * names the drag: each heading does, revealed while the pointer is
         * over that chart (its named group).
         */}
        <div className="space-y-6">
          <div className="group/zoomhint">
            <div className="mb-2 flex items-center gap-1.5 text-sm font-medium text-gray-700">
              <WordsWithInfoTooltip
                className="min-w-0"
                text={translator.translateText("Client IOPS") || "Client IOPS"}
                label="Client IOPS"
                description={CEPH_METRIC_DESCRIPTIONS.clientIops}
              />
              <TimeRangeZoomHint
                revealOnHover={true}
                className="ml-auto font-normal"
              />
            </div>
            <CephRateChart
              clusterName={clusterName}
              series={[
                { metricName: "ceph_pool_rd", label: "Read" },
                { metricName: "ceph_pool_wr", label: "Write" },
              ]}
              seriesKeyAttributes={["pool_id"]}
              startDate={startAndEndDate.startValue}
              endDate={startAndEndDate.endValue}
              syncId={`ceph-insights-${clusterName}`}
              emptyMessage="No client I/O reported in the selected time range."
            />
          </div>
          <div className="group/zoomhint">
            <div className="mb-2 flex items-center gap-1.5 text-sm font-medium text-gray-700">
              <WordsWithInfoTooltip
                className="min-w-0"
                text={
                  translator.translateText("Client Throughput") ||
                  "Client Throughput"
                }
                label="Client Throughput"
                description={CEPH_METRIC_DESCRIPTIONS.clientThroughput}
              />
              <TimeRangeZoomHint
                revealOnHover={true}
                className="ml-auto font-normal"
              />
            </div>
            <CephRateChart
              clusterName={clusterName}
              series={[
                { metricName: "ceph_pool_rd_bytes", label: "Read" },
                { metricName: "ceph_pool_wr_bytes", label: "Write" },
              ]}
              seriesKeyAttributes={["pool_id"]}
              startDate={startAndEndDate.startValue}
              endDate={startAndEndDate.endValue}
              yAxisUnit="By/s"
              syncId={`ceph-insights-${clusterName}`}
              emptyMessage="No throughput reported in the selected time range."
            />
          </div>
        </div>
      </EmbeddedMetricCard>

      <EmbeddedMetricCard
        title={getSectionTitle(IconProp.Clock, "Latency")}
        description="Apply and commit latency broken down per OSD."
        queryConfigs={chartWordsInReadersLanguage(
          getLatencyQueries(clusterName),
          translator,
        )}
        timeRange={timeRange}
        onTimeRangeChange={handleTimeRangeChange}
        startAndEndDate={startAndEndDate}
      />

      <EmbeddedMetricCard
        title={getSectionTitle(IconProp.ShieldCheck, "Data Health")}
        description="Degraded / misplaced objects and problem placement groups."
        queryConfigs={chartWordsInReadersLanguage(
          getDataHealthQueries(clusterName),
          translator,
        )}
        timeRange={timeRange}
        onTimeRangeChange={handleTimeRangeChange}
        startAndEndDate={startAndEndDate}
      />
    </TimeRangeZoomScope>
  );
};

export default CephClusterInsights;
