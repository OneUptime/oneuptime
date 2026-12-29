import MetricFormulaConfigData from "../../Metrics/MetricFormulaConfigData";
import MetricQueryConfigData from "../../Metrics/MetricQueryConfigData";
import ObjectID from "../../ObjectID";
import DashboardComponentType from "../DashboardComponentType";
import DashboardChartType from "../Chart/ChartType";
import BaseComponent from "./DashboardBaseComponent";

export default interface DashboardChartComponent extends BaseComponent {
  componentType: DashboardComponentType.Chart;
  componentId: ObjectID;
  arguments: {
    metricQueryConfig?: MetricQueryConfigData | undefined;
    metricQueryConfigs?: Array<MetricQueryConfigData> | undefined;
    metricFormulaConfigs?: Array<MetricFormulaConfigData> | undefined;
    chartTitle?: string | undefined;
    chartDescription?: string | undefined;
    chartType?: DashboardChartType | undefined;
    /*
     * The monitor the chart follows (issue #16498): while it is not
     * operational, its status is shown beside the chart's title.
     */
    statusMonitorId?: string | undefined;
  };
}
