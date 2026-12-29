import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "Common/Types/DataSource/ProjectMetricsDataSource";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { toPromQLMetricName } from "./PromQLQueryHelper";

export enum WidgetQueryMode {
  Visual = "visual",
  PromQLExternal = "promql_external",
}

const VISUAL_TO_DATA_SOURCE: Partial<
  Record<DashboardComponentType, DashboardComponentType>
> = {
  [DashboardComponentType.Chart]: DashboardComponentType.DataSourceChart,
  [DashboardComponentType.Value]: DashboardComponentType.DataSourceValue,
  [DashboardComponentType.Gauge]: DashboardComponentType.DataSourceGauge,
  [DashboardComponentType.Table]: DashboardComponentType.DataSourceTable,
};

const DATA_SOURCE_TO_VISUAL: Partial<
  Record<DashboardComponentType, DashboardComponentType>
> = {
  [DashboardComponentType.DataSourceChart]: DashboardComponentType.Chart,
  [DashboardComponentType.DataSourceValue]: DashboardComponentType.Value,
  [DashboardComponentType.DataSourceGauge]: DashboardComponentType.Gauge,
  [DashboardComponentType.DataSourceTable]: DashboardComponentType.Table,
};

/*
 * Display and presentation settings that carry over cleanly when switching
 * a Chart, Value, Gauge, or Table widget between Visual Query Builder and
 * PromQL / External Data Source mode in place.
 */
const SHARED_ARGUMENT_KEYS: ReadonlyArray<string> = [
  "title",
  "chartTitle",
  "tableTitle",
  "gaugeTitle",
  "description",
  "chartDescription",
  "tableDescription",
  "gaugeDescription",
  "chartType",
  "maxRows",
  "warningThreshold",
  "criticalThreshold",
  "thresholdStyle",
  "trendDirection",
  "valueMappings",
  "statusMonitorId",
  "minValue",
  "maxValue",
  "units",
  "legendUnit",
  "showSparkline",
  "isPercentage",
  "sort",
];

export function supportsWidgetQueryModeSwitch(
  type: DashboardComponentType,
): boolean {
  return Boolean(VISUAL_TO_DATA_SOURCE[type] || DATA_SOURCE_TO_VISUAL[type]);
}

export function getWidgetQueryMode(
  type: DashboardComponentType,
): WidgetQueryMode | null {
  if (VISUAL_TO_DATA_SOURCE[type]) {
    return WidgetQueryMode.Visual;
  }

  if (DATA_SOURCE_TO_VISUAL[type]) {
    return WidgetQueryMode.PromQLExternal;
  }

  return null;
}

export function getCounterpartComponentType(
  type: DashboardComponentType,
): DashboardComponentType | null {
  return VISUAL_TO_DATA_SOURCE[type] || DATA_SOURCE_TO_VISUAL[type] || null;
}

function extractSeedPromQLFromVisualArgs(
  args: Record<string, unknown>,
): string {
  const primaryQuery: Record<string, unknown> | undefined = args[
    "metricQueryConfig"
  ] as Record<string, unknown> | undefined;
  const queryData: Record<string, unknown> | undefined = primaryQuery?.[
    "metricQueryData"
  ] as Record<string, unknown> | undefined;
  const filterData: Record<string, unknown> | undefined = queryData?.[
    "filterData"
  ] as Record<string, unknown> | undefined;
  const metricName: unknown = filterData?.["metricName"];

  if (typeof metricName === "string" && metricName.trim()) {
    return toPromQLMetricName(metricName.trim());
  }

  const columns: unknown = args["columns"];
  if (Array.isArray(columns)) {
    for (const col of columns) {
      if (
        col &&
        typeof col === "object" &&
        typeof (col as { metricName?: unknown }).metricName === "string" &&
        (col as { metricName: string }).metricName.trim()
      ) {
        return toPromQLMetricName(
          (col as { metricName: string }).metricName.trim(),
        );
      }
    }
  }

  return "";
}

/*
 * Convert a regular Chart, Value, Gauge, or Table widget in place between
 * Visual Query Builder and PromQL / External Data Source mode without
 * losing position, size, title/display settings, or stashed query edits.
 */
export function switchWidgetQueryMode(data: {
  component: DashboardBaseComponent;
  targetMode: WidgetQueryMode;
  stashedArguments?: Record<string, unknown> | undefined;
}): {
  component: DashboardBaseComponent;
  previousArguments: Record<string, unknown>;
} {
  const currentMode: WidgetQueryMode | null = getWidgetQueryMode(
    data.component.componentType,
  );
  const currentArgs: Record<string, unknown> = {
    ...((data.component.arguments as Record<string, unknown> | undefined) ||
      {}),
  };

  if (!currentMode || currentMode === data.targetMode) {
    return {
      component: data.component,
      previousArguments: currentArgs,
    };
  }

  const nextType: DashboardComponentType | null = getCounterpartComponentType(
    data.component.componentType,
  );

  if (!nextType) {
    return {
      component: data.component,
      previousArguments: currentArgs,
    };
  }

  const nextArgs: Record<string, unknown> = data.stashedArguments
    ? { ...data.stashedArguments }
    : {};

  // Always carry over the latest shared display settings (title, description, chartType, etc.).
  for (const key of SHARED_ARGUMENT_KEYS) {
    if (currentArgs[key] !== undefined) {
      nextArgs[key] = currentArgs[key];
    }
  }

  if (data.targetMode === WidgetQueryMode.PromQLExternal) {
    const seedQuery: string = extractSeedPromQLFromVisualArgs(currentArgs);

    if (nextType === DashboardComponentType.DataSourceChart) {
      if (
        !Array.isArray(nextArgs["queries"]) ||
        (nextArgs["queries"] as Array<unknown>).length === 0
      ) {
        nextArgs["queries"] = [
          {
            id: ObjectID.generate().toString(),
            dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
            query: seedQuery,
          },
        ];
      }
    } else if (!nextArgs["query"]) {
      nextArgs["query"] = {
        id: ObjectID.generate().toString(),
        dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
        query: seedQuery,
      };
    }

    /*
     * The columns of the two kinds of table are not the same settings, so
     * none carry over: this one starts as a new table does (issue #22006),
     * unless it was one before and is switched back to what it had.
     */
    if (
      nextType === DashboardComponentType.DataSourceTable &&
      !data.stashedArguments
    ) {
      nextArgs["columns"] = [];
    }
  }

  return {
    component: {
      ...data.component,
      componentType: nextType,
      arguments: nextArgs as JSONObject,
    } as DashboardBaseComponent,
    previousArguments: currentArgs,
  };
}
