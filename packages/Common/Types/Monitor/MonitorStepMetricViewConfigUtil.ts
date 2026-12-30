import MetricFormulaConfigData from "../Metrics/MetricFormulaConfigData";
import MetricQueryConfigData from "../Metrics/MetricQueryConfigData";
import MetricsViewConfig from "../Metrics/MetricsViewConfig";
import RollingTime from "../RollingTime/RollingTime";
import { MonitorStepType } from "./MonitorStep";
import MonitorType from "./MonitorType";

/**
 * Every monitor-step data key that carries a `metricViewConfig` and
 * `rollingTime`. These are the "metric-shaped" monitor types — the ones
 * whose alert criteria evaluate a metric query (CheckOn.MetricValue). The
 * order here is not significant; a given monitor step only ever populates
 * one of these keys.
 *
 * Keeping this map in one place is what prevents the class of bug where a new
 * metric-shaped monitor type (e.g. Host, Podman, DockerSwarm, IoT) is wired
 * into the step form but forgotten in the criteria UI or simple rule builder.
 */
const METRIC_SUB_CONFIG_KEY_BY_TYPE: Partial<
  Record<MonitorType, keyof MonitorStepType>
> = {
  [MonitorType.Metrics]: "metricMonitor",
  [MonitorType.Host]: "hostMonitor",
  [MonitorType.Kubernetes]: "kubernetesMonitor",
  [MonitorType.Docker]: "dockerMonitor",
  [MonitorType.DockerSwarm]: "dockerSwarmMonitor",
  [MonitorType.Podman]: "podmanMonitor",
  [MonitorType.Proxmox]: "proxmoxMonitor",
  [MonitorType.OpenStack]: "openstackMonitor",
  [MonitorType.VMware]: "vmwareMonitor",
  [MonitorType.XcpNg]: "xcpNgMonitor",
  [MonitorType.Ceph]: "cephMonitor",
  [MonitorType.StorageArray]: "storageArrayMonitor",
  [MonitorType.IoTDevice]: "iotMonitor",
};

const METRIC_VIEW_CONFIG_KEYS: Array<keyof MonitorStepType> = [
  "metricMonitor",
  "hostMonitor",
  "kubernetesMonitor",
  "dockerMonitor",
  "dockerSwarmMonitor",
  "podmanMonitor",
  "proxmoxMonitor",
  "openstackMonitor",
  "vmwareMonitor",
  "xcpNgMonitor",
  "cephMonitor",
  "storageArrayMonitor",
  "iotMonitor",
];

type MetricSubConfigShape = {
  metricViewConfig?: MetricsViewConfig | undefined;
  rollingTime?: RollingTime | undefined;
};

export default class MonitorStepMetricViewConfigUtil {
  public static getMetricSubConfigKey(
    monitorType: MonitorType | undefined,
  ): keyof MonitorStepType | undefined {
    if (!monitorType) {
      return undefined;
    }

    return METRIC_SUB_CONFIG_KEY_BY_TYPE[monitorType];
  }

  public static getMetricSubConfig(
    monitorStepData: MonitorStepType | undefined,
    monitorType?: MonitorType | undefined,
  ): MetricSubConfigShape | undefined {
    if (!monitorStepData) {
      return undefined;
    }

    const stepRecord: Record<string, MetricSubConfigShape | undefined> =
      monitorStepData as unknown as Record<
        string,
        MetricSubConfigShape | undefined
      >;

    const typedKey: keyof MonitorStepType | undefined =
      this.getMetricSubConfigKey(monitorType);

    if (typedKey && stepRecord[typedKey]) {
      return stepRecord[typedKey];
    }

    for (const key of METRIC_VIEW_CONFIG_KEYS) {
      const subConfig: MetricSubConfigShape | undefined = stepRecord[key];

      if (subConfig?.metricViewConfig || subConfig?.rollingTime) {
        return subConfig;
      }
    }

    return undefined;
  }

  public static getRollingTime(
    monitorStepData: MonitorStepType | undefined,
    monitorType?: MonitorType | undefined,
  ): RollingTime | undefined {
    return this.getMetricSubConfig(monitorStepData, monitorType)?.rollingTime;
  }

  /**
   * Resolve the `metricViewConfig` from whichever metric-shaped monitor sub-config
   * is populated on this monitor step. Returns undefined when the step is not
   * metric-shaped (or none of the metric configs is present).
   */
  public static getMetricViewConfig(
    monitorStepData: MonitorStepType | undefined,
    monitorType?: MonitorType | undefined,
  ): MetricsViewConfig | undefined {
    if (!monitorStepData) {
      return undefined;
    }

    const stepRecord: Record<string, MetricSubConfigShape | undefined> =
      monitorStepData as unknown as Record<
        string,
        MetricSubConfigShape | undefined
      >;

    const typedKey: keyof MonitorStepType | undefined =
      this.getMetricSubConfigKey(monitorType);

    if (typedKey && stepRecord[typedKey]?.metricViewConfig) {
      return stepRecord[typedKey]?.metricViewConfig;
    }

    for (const key of METRIC_VIEW_CONFIG_KEYS) {
      const subConfig: MetricSubConfigShape | undefined = stepRecord[key];

      if (subConfig?.metricViewConfig) {
        return subConfig.metricViewConfig;
      }
    }

    return undefined;
  }

  /**
   * Collect the distinct, non-empty metric variables (aliases) from the step's
   * query configs and formula configs. These become the options for the
   * criteria "Metric" dropdown. Empty variables are dropped and duplicates are
   * removed while preserving first-seen order.
   */
  public static getMetricVariables(
    monitorStepData: MonitorStepType | undefined,
    monitorType?: MonitorType | undefined,
  ): Array<string> {
    const metricViewConfig: MetricsViewConfig | undefined =
      this.getMetricViewConfig(monitorStepData, monitorType);

    if (!metricViewConfig) {
      return [];
    }

    const variables: Array<string> = [];

    for (const queryConfig of metricViewConfig.queryConfigs || []) {
      variables.push(
        (queryConfig as MetricQueryConfigData).metricAliasData
          ?.metricVariable || "",
      );
    }

    for (const formulaConfig of metricViewConfig.formulaConfigs || []) {
      variables.push(
        (formulaConfig as MetricFormulaConfigData).metricAliasData
          ?.metricVariable || "",
      );
    }

    // Remove duplicates (first-seen order) and drop empty strings.
    return variables.filter((item: string, index: number): boolean => {
      return variables.indexOf(item) === index && item !== "";
    });
  }
}
