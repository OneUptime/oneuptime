import MetricQueryConfigData from "../../Metrics/MetricQueryConfigData";
import ObjectID from "../../ObjectID";
import DashboardComponentType from "../DashboardComponentType";
import { DashboardValueMappings } from "../DashboardValueMapping";
import BaseComponent from "./DashboardBaseComponent";

/*
 * "Auto" defers to a metric-name heuristic in ValueFormatter
 * (`isHigherWorseMetric`) — that lets templates skip the field unless
 * they need to override. "HigherIsBetter" forces ↑ = green / ↓ = red
 * (e.g. uptime, throughput, success rate). "HigherIsWorse" inverts so a
 * rising incident count, error rate, latency, or restart count is shown
 * in red.
 */
export enum DashboardValueTrendDirection {
  Auto = "Auto",
  HigherIsBetter = "HigherIsBetter",
  HigherIsWorse = "HigherIsWorse",
}

export default interface DashboardValueComponent extends BaseComponent {
  componentType: DashboardComponentType.Value;
  componentId: ObjectID;
  arguments: {
    metricQueryConfig?: MetricQueryConfigData | undefined;
    title: string;
    warningThreshold?: number | undefined;
    criticalThreshold?: number | undefined;
    trendDirection?: DashboardValueTrendDirection | undefined;
    /*
     * Drop the unit suffix entirely. The widget already abbreviates units
     * ("Celsius" reads as "°C") and drops them on its own when even the
     * compact form would shrink the digits below a readable size, so this is
     * only needed when the title already says what the unit is. Undefined
     * means "decide automatically".
     */
    hideUnit?: boolean | undefined;
    /*
     * The words and the colors its number shows as (issue #16498), compared
     * in the scale the thresholds are: a usage sent as a fraction is 80, not
     * 0.8.
     */
    valueMappings?: DashboardValueMappings | undefined;
    /*
     * A monitor the widget follows (issue #16498): while its status is not
     * an operational one, the widget shows that status and its color in
     * place of the number, and goes back by itself when it recovers.
     */
    statusMonitorId?: string | undefined;
  };
}
