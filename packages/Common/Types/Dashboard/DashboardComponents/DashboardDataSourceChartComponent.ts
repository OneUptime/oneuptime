import DataSourceQueryConfig from "../../DataSource/DataSourceQueryConfig";
import ObjectID from "../../ObjectID";
import DashboardComponentType from "../DashboardComponentType";
import DashboardChartType from "../Chart/ChartType";
import BaseComponent from "./DashboardBaseComponent";

/*
 * Time-series chart over one or more EXTERNAL Data Source queries (PromQL /
 * SQL / LogQL / ES DSL / REST). The OneUptime-metrics chart is a separate
 * widget (DashboardChartComponent) — this one never touches metric queries,
 * formulas, or the metric explorer.
 *
 * On a public dashboard it is drawn only when it reads this project's own
 * metrics (issue #10226): the server runs its stored queries.
 */
export default interface DashboardDataSourceChartComponent
  extends BaseComponent {
  componentType: DashboardComponentType.DataSourceChart;
  componentId: ObjectID;
  arguments: {
    // Each query becomes one overlaid set of series on the chart.
    queries?: Array<DataSourceQueryConfig> | undefined;
    chartTitle?: string | undefined;
    chartDescription?: string | undefined;
    chartType?: DashboardChartType | undefined;
    /*
     * The values' unit, for the value axis and the tooltip, as the Value
     * and Gauge widgets name theirs: known units also scale ("Bytes" reads
     * as 1.5 MB). An outside query carries no unit of its own. Absent: the
     * raw numbers.
     */
    unit?: string | undefined;
    // The monitor the chart follows, as DashboardChartComponent's.
    statusMonitorId?: string | undefined;
  };
}
