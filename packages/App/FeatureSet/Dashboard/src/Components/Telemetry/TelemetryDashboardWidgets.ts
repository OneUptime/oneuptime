import DashboardChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardChartComponent";
import DashboardDataSourceChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardDataSourceChartComponent";
import DashboardLogChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardLogChartComponent";
import DashboardTextComponent from "Common/Types/Dashboard/DashboardComponents/DashboardTextComponent";
import DashboardTraceChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardTraceChartComponent";
import DashboardChartType from "Common/Types/Dashboard/Chart/ChartType";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "Common/Types/DataSource/ProjectMetricsDataSource";
import MetricQueryConfigData, {
  MetricChartType,
} from "Common/Types/Metrics/MetricQueryConfigData";
import DashboardChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardChartComponent";
import DashboardDataSourceChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceChartComponent";
import DashboardLogChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardLogChartComponent";
import DashboardTextComponentUtil from "Common/Utils/Dashboard/Components/DashboardTextComponent";
import DashboardTraceChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardTraceChartComponent";

export function buildLogChartWidget(data: {
  title?: string | undefined;
  severityFilters?: Array<string> | undefined;
  bodyContains?: string | undefined;
  attributeFilters?: Record<string, string | number | boolean> | undefined;
}): DashboardLogChartComponent {
  const component: DashboardLogChartComponent =
    DashboardLogChartComponentUtil.getDefaultComponent();

  component.arguments = {
    ...component.arguments,
    title: data.title?.trim() || "Logs",
    chartType: DashboardChartType.Bar,
    ...(data.severityFilters && data.severityFilters.length > 0
      ? { severityFilters: data.severityFilters }
      : {}),
    ...(data.bodyContains && data.bodyContains.trim()
      ? { bodyContains: data.bodyContains.trim() }
      : {}),
    ...(data.attributeFilters && Object.keys(data.attributeFilters).length > 0
      ? { attributeFilters: data.attributeFilters }
      : {}),
  };

  return component;
}

export function buildTraceChartWidget(data: {
  title?: string | undefined;
  metric?: string | undefined;
  spanNameContains?: string | undefined;
  attributeFilters?: Record<string, string | number | boolean> | undefined;
  includeChildSpans?: boolean | undefined;
}): DashboardTraceChartComponent {
  const component: DashboardTraceChartComponent =
    DashboardTraceChartComponentUtil.getDefaultComponent();

  component.arguments = {
    ...component.arguments,
    title: data.title?.trim() || "Traces",
    metric: data.metric || "count",
    ...(data.spanNameContains && data.spanNameContains.trim()
      ? { spanNameContains: data.spanNameContains.trim() }
      : {}),
    ...(data.attributeFilters && Object.keys(data.attributeFilters).length > 0
      ? { attributeFilters: data.attributeFilters }
      : {}),
    ...(data.includeChildSpans !== undefined
      ? { includeChildSpans: data.includeChildSpans }
      : {}),
  };

  return component;
}

export function buildPromQLChartWidget(data: {
  query: string;
  title?: string | undefined;
}): DashboardDataSourceChartComponent {
  const component: DashboardDataSourceChartComponent =
    DashboardDataSourceChartComponentUtil.getDefaultComponent();

  const trimmedQuery: string = data.query.trim();

  component.arguments = {
    ...component.arguments,
    chartTitle: data.title?.trim() || trimmedQuery || "PromQL Query",
    chartType: DashboardChartType.Line,
    queries: [
      {
        id: "A",
        dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
        query: trimmedQuery,
      },
    ],
  };

  return component;
}

export function buildMetricChartWidget(data: {
  metricName: string;
  title?: string | undefined;
  attributes?: Record<string, string | number | boolean> | undefined;
  chartType?: MetricChartType | undefined;
}): DashboardChartComponent {
  const component: DashboardChartComponent =
    DashboardChartComponentUtil.getDefaultComponent();

  const queryConfig: MetricQueryConfigData = {
    metricAliasData: {
      metricVariable: "a",
      title: data.title?.trim() || data.metricName,
      description: undefined,
      legend: data.metricName,
      legendUnit: undefined,
    },
    metricQueryData: {
      filterData: {
        metricName: data.metricName,
        ...(data.attributes && Object.keys(data.attributes).length > 0
          ? { attributes: data.attributes }
          : {}),
      },
    },
  };

  component.arguments = {
    metricQueryConfig: queryConfig,
    chartTitle: data.title?.trim() || data.metricName || "Metric Chart",
    chartType:
      data.chartType === MetricChartType.LINE
        ? DashboardChartType.Line
        : data.chartType === MetricChartType.BAR
          ? DashboardChartType.Bar
          : DashboardChartType.Area,
  };

  return component;
}

export function buildExceptionChartWidget(data: {
  title?: string | undefined;
  attributeFilters?: Record<string, string | number | boolean> | undefined;
}): DashboardTraceChartComponent {
  return buildTraceChartWidget({
    title: data.title?.trim() || "Exceptions",
    metric: "errorCount",
    includeChildSpans: true,
    attributeFilters: data.attributeFilters,
  });
}

export function buildProfileSummaryWidget(data: {
  title: string;
  serviceName?: string | null | undefined;
  profileKindLabel: string;
  topFunctionName?: string | null | undefined;
  explorerUrl: string;
}): DashboardTextComponent {
  const component: DashboardTextComponent =
    DashboardTextComponentUtil.getDefaultComponent();

  const lines: Array<string> = [`### ${data.title.trim() || "Profile View"}`];

  if (data.serviceName && data.serviceName.trim()) {
    lines.push(`- **Service:** ${data.serviceName.trim()}`);
  }

  lines.push(`- **Profile type:** ${data.profileKindLabel}`);

  if (data.topFunctionName && data.topFunctionName.trim()) {
    lines.push(`- **Top function:** \`${data.topFunctionName.trim()}\``);
  }

  if (data.explorerUrl.trim()) {
    lines.push("");
    lines.push(`[Open live flame graph](${data.explorerUrl.trim()})`);
  }

  component.arguments = {
    text: lines.join("\n"),
    isBold: false,
    isItalic: false,
    isUnderline: false,
    isMarkdown: true,
  };

  return component;
}
