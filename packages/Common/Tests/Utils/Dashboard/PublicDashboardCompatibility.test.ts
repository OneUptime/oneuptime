import { describe, expect, test } from "@jest/globals";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "../../../Types/DataSource/ProjectMetricsDataSource";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  getPublicDashboardIncompatibleWidgets,
  isWidgetSupportedOnPublicDashboard,
} from "../../../Utils/Dashboard/PublicDashboardCompatibility";

function makeWidget(
  componentType: DashboardComponentType | string,
  args: JSONObject = {},
): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentId: ObjectID.generate(),
    componentType: componentType as DashboardComponentType,
    topInDashboardUnits: 0,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 6,
    heightInDashboardUnits: 4,
    minWidthInDashboardUnits: 3,
    minHeightInDashboardUnits: 2,
    arguments: args,
  };
}

function makeConfig(
  components: Array<DashboardBaseComponent>,
): DashboardViewConfig {
  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    heightInDashboardUnits: 12,
  };
}

describe("PublicDashboardCompatibility", () => {
  test("treats native metric, text, SLO, and project-metrics PromQL widgets as supported", () => {
    const supported: Array<DashboardBaseComponent> = [
      makeWidget(DashboardComponentType.Chart, { chartTitle: "CPU Usage" }),
      makeWidget(DashboardComponentType.Value, { title: "Error Rate" }),
      makeWidget(DashboardComponentType.Gauge, { gaugeTitle: "Memory %" }),
      makeWidget(DashboardComponentType.Table, { tableTitle: "Hosts" }),
      makeWidget(DashboardComponentType.Text, { text: "Overview" }),
      makeWidget(DashboardComponentType.MonitorList, { title: "Monitors" }),
      makeWidget(DashboardComponentType.DataSourceChart, {
        chartTitle: "Project PromQL",
        queries: [
          {
            id: "q1",
            dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
            query: "rate(http_requests_total[5m])",
          },
        ],
      }),
    ];

    for (const widget of supported) {
      expect(isWidgetSupportedOnPublicDashboard(widget)).toBe(true);
    }

    expect(
      getPublicDashboardIncompatibleWidgets(makeConfig(supported)),
    ).toEqual([]);
  });

  test("flags undrawn widget types, external Data Source widgets, and unknown types", () => {
    const config: DashboardViewConfig = makeConfig([
      makeWidget(DashboardComponentType.Chart, { chartTitle: "CPU" }),
      makeWidget(DashboardComponentType.LogChart, { title: "Error Logs" }),
      makeWidget(DashboardComponentType.TraceChart, { title: "Latency" }),
      makeWidget(DashboardComponentType.TraceTable, { title: "Top Endpoints" }),
      makeWidget(DashboardComponentType.SecurityEventsList, {
        title: "Security Events",
      }),
      makeWidget(DashboardComponentType.CloudCost, { title: "AWS Spend" }),
      makeWidget(DashboardComponentType.DataSourceChart, {
        chartTitle: "External Prometheus",
        queries: [
          {
            id: "q-ext",
            dataSourceId: "11111111-1111-4111-8111-111111111111",
            query: "up",
          },
        ],
      }),
      makeWidget("NonExistentWidget", { title: "Legacy" }),
    ]);

    const incompatible: ReturnType<
      typeof getPublicDashboardIncompatibleWidgets
    > = getPublicDashboardIncompatibleWidgets(config);

    expect(
      incompatible.map(
        (
          item: ReturnType<
            typeof getPublicDashboardIncompatibleWidgets
          >[number],
        ) => {
          return {
            componentType: item.componentType,
            title: item.title,
            reason: item.reason,
          };
        },
      ),
    ).toEqual([
      {
        componentType: DashboardComponentType.LogChart,
        title: "Error Logs",
        reason: "undrawn_widget_type",
      },
      {
        componentType: DashboardComponentType.TraceChart,
        title: "Latency",
        reason: "undrawn_widget_type",
      },
      {
        componentType: DashboardComponentType.TraceTable,
        title: "Top Endpoints",
        reason: "undrawn_widget_type",
      },
      {
        componentType: DashboardComponentType.SecurityEventsList,
        title: "Security Events",
        reason: "undrawn_widget_type",
      },
      {
        componentType: DashboardComponentType.CloudCost,
        title: "AWS Spend",
        reason: "undrawn_widget_type",
      },
      {
        componentType: DashboardComponentType.DataSourceChart,
        title: "External Prometheus",
        reason: "external_data_source",
      },
      {
        componentType: "NonExistentWidget",
        title: "Legacy",
        reason: "unknown_widget_type",
      },
    ]);
  });

  test("handles empty or null stored configs safely", () => {
    expect(getPublicDashboardIncompatibleWidgets(null)).toEqual([]);
    expect(getPublicDashboardIncompatibleWidgets(undefined)).toEqual([]);
    expect(getPublicDashboardIncompatibleWidgets({})).toEqual([]);
  });
});
