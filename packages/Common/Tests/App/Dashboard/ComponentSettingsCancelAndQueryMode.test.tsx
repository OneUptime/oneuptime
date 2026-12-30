import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import React, { act, FunctionComponent, ReactElement, useState } from "react";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import DashboardVariable, {
  DashboardVariableType,
} from "../../../Types/Dashboard/DashboardVariable";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "../../../Types/DataSource/ProjectMetricsDataSource";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";
import Search from "../../../Types/BaseDatabase/Search";
import Wildcard from "../../../Types/BaseDatabase/Wildcard";
import GreaterThanOrEqual from "../../../Types/BaseDatabase/GreaterThanOrEqual";
import LessThanOrEqual from "../../../Types/BaseDatabase/LessThanOrEqual";
import DashboardChartComponentUtil from "../../../Utils/Dashboard/Components/DashboardChartComponent";
import DashboardDataSourceTableComponentUtil from "../../../Utils/Dashboard/Components/DashboardDataSourceTableComponent";
import DashboardTableComponentUtil from "../../../Utils/Dashboard/Components/DashboardTableComponent";
import DashboardTextComponentUtil from "../../../Utils/Dashboard/Components/DashboardTextComponent";
import DashboardValueComponentUtil from "../../../Utils/Dashboard/Components/DashboardValueComponent";
import {
  WidgetQueryMode,
  getWidgetQueryMode,
  supportsWidgetQueryModeSwitch,
  switchWidgetQueryMode,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/WidgetQueryMode";
import {
  filterMetricSuggestions,
  insertTokenIntoQuery,
  toPromQLMetricName,
  validatePromQLSyntax,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/PromQLQueryHelper";
import {
  joinAttributeFilters,
  parseLogFilterExpression,
  parseTraceFilterExpression,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/TelemetryFilterExpression";
import { resolveTraceAttributeFilters } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/TraceChartData";

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: () => {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  const objectId: { default: new (id: string) => unknown } = jest.requireActual(
    "../../../Types/ObjectID",
  ) as {
    default: new (id: string) => unknown;
  };
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new objectId.default("11111111-1111-4111-8111-111111111111");
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: () => {
        return Promise.resolve({
          data: {
            attributes: ["service.name", "http.status_code"],
            values: ["api", "worker"],
          },
        });
      },
      getFriendlyErrorMessage: (err: Error) => {
        return err.message;
      },
    },
  };
});

// Stub the heavy preview widget renderer so ComponentSettingsModal tests stay fast and deterministic.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent",
  () => {
    const reactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;
    return {
      __esModule: true,
      default: (props: { dashboardViewConfig: DashboardViewConfig }) => {
        const first: DashboardBaseComponent | undefined =
          props.dashboardViewConfig.components[0];
        return reactModule.createElement("div", {
          "data-testid": "preview-widget-stub",
          "data-type": first?.componentType,
          "data-text": String((first?.arguments as JSONObject)?.["text"] || ""),
        });
      },
    };
  },
);

import ComponentSettingsModal from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/ComponentSettingsModal";
import DataSourceQueryEditor from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/DataSourceQueryEditor";
import LogChartQueryEditor from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/LogChartQueryEditor";
import TraceChartQueryEditor from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/TraceChartQueryEditor";
import ArgumentsForm from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/ArgumentsForm";

beforeEach(() => {
  // jsdom lacks ResizeObserver by default
  if (typeof globalThis.ResizeObserver === "undefined") {
    globalThis.ResizeObserver = class {
      public observe(): void {}
      public unobserve(): void {}
      public disconnect(): void {}
    } as unknown as typeof ResizeObserver;
  }
});

afterEach(() => {
  cleanup();
});

describe("ComponentSettingsModal real Cancel vs Apply", () => {
  const Harness: FunctionComponent<{
    initial: DashboardBaseComponent;
    onClosed: (finalWidget: DashboardBaseComponent) => void;
  }> = (props: {
    initial: DashboardBaseComponent;
    onClosed: (finalWidget: DashboardBaseComponent) => void;
  }): ReactElement => {
    const [widget, setWidget] = useState<DashboardBaseComponent>(props.initial);
    const [open, setOpen] = useState<boolean>(true);
    const latestRef: React.MutableRefObject<DashboardBaseComponent> =
      React.useRef<DashboardBaseComponent>(widget);
    latestRef.current = widget;

    if (!open) {
      return (
        <div
          data-testid="final-text"
          data-value={String((widget.arguments as JSONObject)?.["text"] || "")}
        />
      );
    }

    return (
      <ComponentSettingsModal
        title="Text Settings"
        componentId={widget.componentId}
        dashboardViewConfig={{
          _type: ObjectType.DashboardViewConfig,
          components: [widget],
          heightInDashboardUnits: 12,
        }}
        dashboardStartAndEndDate={{ range: TimeRange.PAST_ONE_HOUR }}
        totalCurrentDashboardWidthInPx={1000}
        metrics={{ metricTypes: [], telemetryAttributes: [] }}
        onComponentUpdate={(next: DashboardBaseComponent) => {
          latestRef.current = next;
          setWidget(next);
        }}
        onComponentDelete={() => {}}
        onComponentDuplicate={() => {}}
        onClose={() => {
          setOpen(false);
          props.onClosed(latestRef.current);
        }}
      />
    );
  };

  test("Cancel reverts edits back to the snapshot taken when the modal opened", async () => {
    const initial: DashboardBaseComponent =
      DashboardTextComponentUtil.getDefaultComponent();
    initial.arguments = { text: "Original Title", isBold: false };
    let closedWith: DashboardBaseComponent | null = null;

    render(
      <Harness
        initial={initial}
        onClosed={(w: DashboardBaseComponent) => {
          closedWith = w;
        }}
      />,
    );

    const dialog: HTMLElement = screen.getByTestId("modal");
    const textInput: HTMLElement =
      within(dialog).getByDisplayValue("Original Title");

    await act(async () => {
      fireEvent.change(textInput, { target: { value: "Unsaved Draft" } });
    });

    // Click Cancel (close button) -> should revert back to Original Title.
    await act(async () => {
      fireEvent.click(within(dialog).getByTestId("modal-footer-close-button"));
    });

    expect(screen.getByTestId("final-text")).toHaveAttribute(
      "data-value",
      "Original Title",
    );
    expect((closedWith!.arguments as JSONObject)["text"]).toBe(
      "Original Title",
    );
  });

  test("Apply keeps edits made inside the settings modal", async () => {
    const initial: DashboardBaseComponent =
      DashboardTextComponentUtil.getDefaultComponent();
    initial.arguments = { text: "Original Title", isBold: false };

    render(<Harness initial={initial} onClosed={() => {}} />);

    const dialog: HTMLElement = screen.getByTestId("modal");
    const textInput: HTMLElement =
      within(dialog).getByDisplayValue("Original Title");

    await act(async () => {
      fireEvent.change(textInput, { target: { value: "Committed Title" } });
    });

    await act(async () => {
      fireEvent.click(within(dialog).getByTestId("modal-footer-submit-button"));
    });

    expect(screen.getByTestId("final-text")).toHaveAttribute(
      "data-value",
      "Committed Title",
    );
  });
});

describe("In-place Visual Builder <-> PromQL / External Data Source switching", () => {
  test("converts Chart, Value, Gauge, and Table in place while preserving layout, title, and seeding PromQL", () => {
    expect(supportsWidgetQueryModeSwitch(DashboardComponentType.Chart)).toBe(
      true,
    );
    expect(supportsWidgetQueryModeSwitch(DashboardComponentType.Value)).toBe(
      true,
    );
    expect(supportsWidgetQueryModeSwitch(DashboardComponentType.Gauge)).toBe(
      true,
    );
    expect(supportsWidgetQueryModeSwitch(DashboardComponentType.Table)).toBe(
      true,
    );
    expect(supportsWidgetQueryModeSwitch(DashboardComponentType.Text)).toBe(
      false,
    );

    const chart: DashboardBaseComponent =
      DashboardChartComponentUtil.getDefaultComponent();
    chart.arguments = {
      chartTitle: "CPU Usage",
      metricQueryConfig: {
        metricQueryData: {
          filterData: {
            metricName: "system.cpu.utilization",
          },
        },
      },
    } as JSONObject;

    const toPromQL: ReturnType<typeof switchWidgetQueryMode> =
      switchWidgetQueryMode({
        component: chart,
        targetMode: WidgetQueryMode.PromQLExternal,
      });

    expect(toPromQL.component.componentType).toBe(
      DashboardComponentType.DataSourceChart,
    );
    expect(toPromQL.component.componentId.toString()).toBe(
      chart.componentId.toString(),
    );
    expect((toPromQL.component.arguments as JSONObject)["chartTitle"]).toBe(
      "CPU Usage",
    );
    const queries: Array<{ dataSourceId: string; query: string }> = (
      toPromQL.component.arguments as JSONObject
    )["queries"] as Array<{ dataSourceId: string; query: string }>;
    expect(queries[0]?.dataSourceId).toBe(PROJECT_METRICS_DATA_SOURCE_ID);
    expect(queries[0]?.query).toBe("system_cpu_utilization");
    expect(getWidgetQueryMode(toPromQL.component.componentType)).toBe(
      WidgetQueryMode.PromQLExternal,
    );

    // Toggle back to Visual using stashed arguments restores original metricQueryConfig!
    const backToVisual: ReturnType<typeof switchWidgetQueryMode> =
      switchWidgetQueryMode({
        component: toPromQL.component,
        targetMode: WidgetQueryMode.Visual,
        stashedArguments: toPromQL.previousArguments,
      });
    expect(backToVisual.component.componentType).toBe(
      DashboardComponentType.Chart,
    );
    expect(
      (
        (backToVisual.component.arguments as JSONObject)[
          "metricQueryConfig"
        ] as any
      ).metricQueryData.filterData.metricName,
    ).toBe("system.cpu.utilization");
  });

  /*
   * What a widget says in words and colors (issues #22006 and #16498) reads
   * its number, wherever that comes from: both kinds have the same settings,
   * so a switch keeps them.
   */
  test("keeps a value's mappings, trend and monitor, and a table's threshold style, both ways", () => {
    const said: JSONObject = {
      title: "Core uplink",
      trendDirection: "LowerIsBetter",
      valueMappings: {
        mappings: [{ match: "Value", value: "101", text: "DOWN" }],
        isValueShown: true,
      },
      statusMonitorId: "a0000000-0000-4000-8000-000000016498",
    };
    const value: DashboardBaseComponent = {
      ...DashboardValueComponentUtil.getDefaultComponent(),
      arguments: { ...said },
    } as unknown as DashboardBaseComponent;

    const promQL: DashboardBaseComponent = switchWidgetQueryMode({
      component: value,
      targetMode: WidgetQueryMode.PromQLExternal,
    }).component;

    expect(promQL.componentType).toBe(DashboardComponentType.DataSourceValue);
    expect(promQL.arguments).toMatchObject(said);

    const visual: DashboardBaseComponent = switchWidgetQueryMode({
      component: promQL,
      targetMode: WidgetQueryMode.Visual,
    }).component;

    expect(visual.componentType).toBe(DashboardComponentType.Value);
    expect(visual.arguments).toMatchObject(said);

    const table: DashboardBaseComponent = {
      ...DashboardTableComponentUtil.getDefaultComponent(),
      arguments: { thresholdStyle: "Background" },
    } as unknown as DashboardBaseComponent;

    expect(
      (
        switchWidgetQueryMode({
          component: table,
          targetMode: WidgetQueryMode.PromQLExternal,
        }).component.arguments as JSONObject
      )["thresholdStyle"],
    ).toBe("Background");
  });

  test("a metric table's columns are no Data Source table's: it starts as a new one does, and finds its own when switched back", () => {
    const metricColumns: Array<JSONObject> = [
      { id: "errors", kind: "metric", metricName: "http.errors" },
    ];
    const table: DashboardBaseComponent = {
      ...DashboardTableComponentUtil.getDefaultComponent(),
      arguments: { tableTitle: "Errors", columns: metricColumns },
    } as unknown as DashboardBaseComponent;

    const toPromQL: ReturnType<typeof switchWidgetQueryMode> =
      switchWidgetQueryMode({
        component: table,
        targetMode: WidgetQueryMode.PromQLExternal,
      });
    const promQL: JSONObject = toPromQL.component.arguments as JSONObject;

    // An empty list, as a new table has: the query's own time is left out.
    expect(promQL["columns"]).toEqual([]);
    expect(promQL["tableTitle"]).toBe("Errors");
    expect((promQL["query"] as JSONObject)["query"]).toBe("http_errors");

    // Its columns are set up, and it is switched to the builder and back.
    const settings: Array<JSONObject> = [{ key: "value", header: "Errors" }];
    const toVisual: ReturnType<typeof switchWidgetQueryMode> =
      switchWidgetQueryMode({
        component: {
          ...toPromQL.component,
          arguments: { ...promQL, columns: settings },
        } as unknown as DashboardBaseComponent,
        targetMode: WidgetQueryMode.Visual,
        stashedArguments: toPromQL.previousArguments,
      });

    expect((toVisual.component.arguments as JSONObject)["columns"]).toEqual(
      metricColumns,
    );

    const backToPromQL: DashboardBaseComponent = switchWidgetQueryMode({
      component: toVisual.component,
      targetMode: WidgetQueryMode.PromQLExternal,
      stashedArguments: toVisual.previousArguments,
    }).component;

    expect((backToPromQL.arguments as JSONObject)["columns"]).toEqual(settings);
  });

  test("a table saved before columns had settings is not given any by a switch and back", () => {
    const saved: DashboardBaseComponent = {
      ...DashboardDataSourceTableComponentUtil.getDefaultComponent(),
      arguments: { query: { id: "q1", dataSourceId: "pg", query: "select 1" } },
    } as unknown as DashboardBaseComponent;
    const toVisual: ReturnType<typeof switchWidgetQueryMode> =
      switchWidgetQueryMode({
        component: saved,
        targetMode: WidgetQueryMode.Visual,
      });

    expect(toVisual.component.arguments).not.toHaveProperty("columns");
    expect(
      switchWidgetQueryMode({
        component: toVisual.component,
        targetMode: WidgetQueryMode.PromQLExternal,
        stashedArguments: toVisual.previousArguments,
      }).component.arguments,
    ).toEqual(saved.arguments);
  });

  test("ArgumentsForm renders Query Mode switcher and toggles in place", async () => {
    const initial: DashboardBaseComponent =
      DashboardChartComponentUtil.getDefaultComponent();
    let latest: DashboardBaseComponent = initial;

    const Wrapper: FunctionComponent = (): ReactElement => {
      const [comp, setComp] = useState<DashboardBaseComponent>(initial);
      return (
        <ArgumentsForm
          component={comp}
          metrics={{ metricTypes: [], telemetryAttributes: [] }}
          onFormChange={(next: DashboardBaseComponent) => {
            latest = next;
            setComp(next);
          }}
        />
      );
    };

    render(<Wrapper />);
    expect(
      screen.getByTestId("widget-query-mode-switcher"),
    ).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(screen.getByTestId("widget-query-mode-promql"));
    });

    expect(latest.componentType).toBe(DashboardComponentType.DataSourceChart);

    await act(async () => {
      fireEvent.click(screen.getByTestId("widget-query-mode-visual"));
    });

    expect(latest.componentType).toBe(DashboardComponentType.Chart);
  });
});

describe("PromQLQueryHelper & upgraded DataSourceQueryEditor", () => {
  test("validates unbalanced delimiters, invalid range durations, and missing range vectors", () => {
    expect(validatePromQLSyntax("rate(http_requests_total[5m])")).toEqual([]);

    const unbalanced: ReturnType<typeof validatePromQLSyntax> =
      validatePromQLSyntax("sum(rate(http_requests_total[5m])");
    expect(unbalanced[0]?.severity).toBe("error");
    expect(unbalanced[0]?.message).toContain('Missing closing ")"');

    const badDuration: ReturnType<typeof validatePromQLSyntax> =
      validatePromQLSyntax("rate(http_requests_total[5x])");
    expect(badDuration[0]?.severity).toBe("error");
    expect(badDuration[0]?.message).toContain("Invalid range selector");

    const missingRange: ReturnType<typeof validatePromQLSyntax> =
      validatePromQLSyntax("rate(http_requests_total)");
    expect(missingRange[0]?.severity).toBe("warning");
    expect(missingRange[0]?.message).toContain("range vector selector");

    expect(toPromQLMetricName("system.cpu.utilization")).toBe(
      "system_cpu_utilization",
    );
    expect(
      filterMetricSuggestions(
        ["system.cpu.utilization", "http.server.duration"],
        "cpu",
      ),
    ).toEqual(["system_cpu_utilization"]);
    expect(
      insertTokenIntoQuery({
        currentQuery: "http_requests_total",
        token: "service_name",
        mode: "label",
      }),
    ).toBe('http_requests_total{service_name=""}');
  });

  test("DataSourceQueryEditor inserts dashboard variables, metric chips, and displays PromQL syntax hints", async () => {
    const metric: MetricType = new MetricType();
    metric.name = "system.cpu.utilization";

    const variable: DashboardVariable = {
      id: "v1",
      name: "service",
      type: DashboardVariableType.CustomList,
      customListValues: "api,web",
    };

    const initial: DashboardBaseComponent = {
      _type: ObjectType.DashboardComponent,
      componentId: ObjectID.generate(),
      componentType: DashboardComponentType.DataSourceChart,
      topInDashboardUnits: 0,
      leftInDashboardUnits: 0,
      widthInDashboardUnits: 6,
      heightInDashboardUnits: 4,
      minWidthInDashboardUnits: 3,
      minHeightInDashboardUnits: 2,
      arguments: {
        queries: [
          {
            id: "q1",
            dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
            query: "rate(http_requests_total",
          },
        ],
      },
    };

    let current: DashboardBaseComponent = initial;
    const EditorHarness: FunctionComponent = (): ReactElement => {
      const [comp, setComp] = useState<DashboardBaseComponent>(initial);
      return (
        <DataSourceQueryEditor
          component={comp}
          variables={[variable]}
          metricTypes={[metric]}
          telemetryAttributes={["service.name"]}
          onChange={(next: DashboardBaseComponent) => {
            current = next;
            setComp(next);
          }}
        />
      );
    };

    await act(async () => {
      render(<EditorHarness />);
    });

    // Syntax error shown for unclosed parenthesis.
    expect(screen.getByTestId("promql-syntax-hints")).toHaveTextContent(
      'Missing closing ")"',
    );

    // Click Insert metric chip and Insert variable chip.
    await act(async () => {
      fireEvent.click(
        screen.getByTestId("promql-metric-chip-system_cpu_utilization"),
      );
    });
    await act(async () => {
      fireEvent.click(screen.getByTestId("insert-variable-chip-service"));
    });

    const updatedQuery: string = (
      (current.arguments as JSONObject)["queries"] as Array<{ query: string }>
    )[0]!.query;
    expect(updatedQuery).toContain("system_cpu_utilization");
    expect(updatedQuery).toContain("{{service}}");
  });
});

describe("LogChartQueryEditor, TraceChartQueryEditor & TraceChartData operators", () => {
  test("parses Logs Explorer and Traces Explorer filter expressions with operators", () => {
    const parsedLog: ReturnType<typeof parseLogFilterExpression> =
      parseLogFilterExpression(
        'severity:error @service.name:api* "connection timeout"',
      );
    expect(parsedLog.bodyContains).toBe("connection timeout");
    expect(parsedLog.severityFilters).toEqual(["Error"]);
    expect(parsedLog.attributeFilters["service.name"]).toBeInstanceOf(Wildcard);

    const parsedTrace: ReturnType<typeof parseTraceFilterExpression> =
      parseTraceFilterExpression(
        "name:checkout @http.status_code:>=500 @service.name:api*",
      );
    expect(parsedTrace.spanNameContains).toBe("checkout");
    expect(parsedTrace.attributeFilters["http.status_code"]).toBeInstanceOf(
      GreaterThanOrEqual,
    );
    expect(parsedTrace.attributeFilters["service.name"]).toBeInstanceOf(
      Wildcard,
    );
  });

  test("every filter that an expression puts on one attribute is kept", () => {
    /*
     * A log widget kept the first one and a trace widget the last, so a range
     * filtered by one of its ends.
     */
    const range: string = "@http.status_code:>=500 @http.status_code:<=599";
    const both: Array<unknown> = [
      new GreaterThanOrEqual(500),
      new LessThanOrEqual(599),
    ];

    expect(parseLogFilterExpression(range).attributeFilters).toEqual({
      "http.status_code": both,
    });
    expect(parseTraceFilterExpression(range).attributeFilters).toEqual({
      "http.status_code": both,
    });
  });

  test("an expression's filters go beside those the widget has", () => {
    expect(
      joinAttributeFilters(
        {
          "http.status_code": new GreaterThanOrEqual(500),
          "service.name": "api",
        },
        {
          "http.status_code": new LessThanOrEqual(599),
          "service.name": "api",
          "http.method": "GET",
        },
      ),
    ).toEqual({
      "http.status_code": [
        new GreaterThanOrEqual(500),
        new LessThanOrEqual(599),
      ],
      "service.name": "api",
      "http.method": "GET",
    });
  });

  test("TraceChartData.resolveTraceAttributeFilters serializes QueryOperator instances for the backend", () => {
    const resolved: ReturnType<typeof resolveTraceAttributeFilters> =
      resolveTraceAttributeFilters({
        attributeFilters: {
          "service.name": new Search("checkout"),
          "http.route": new Wildcard("/api/*"),
        },
      });

    expect(resolved["service.name"]).toEqual(new Search("checkout").toJSON());
    expect(resolved["http.route"]).toEqual(new Wildcard("/api/*").toJSON());
  });

  test("LogChartQueryEditor and TraceChartQueryEditor apply Explorer expressions cleanly", async () => {
    let latestLog: DashboardBaseComponent = {
      _type: ObjectType.DashboardComponent,
      componentId: ObjectID.generate(),
      componentType: DashboardComponentType.LogChart,
      topInDashboardUnits: 0,
      leftInDashboardUnits: 0,
      widthInDashboardUnits: 6,
      heightInDashboardUnits: 4,
      minWidthInDashboardUnits: 6,
      minHeightInDashboardUnits: 3,
      arguments: {},
    };

    const { unmount } = render(
      <LogChartQueryEditor
        component={latestLog}
        onChange={(next: DashboardBaseComponent) => {
          latestLog = next;
        }}
      />,
    );

    await act(async () => {
      fireEvent.change(
        screen.getByTestId("log-chart-filter-expression-input"),
        { target: { value: 'severity:error @service.name:api* "boom"' } },
      );
    });
    await act(async () => {
      fireEvent.click(screen.getByTestId("log-chart-filter-expression-apply"));
    });

    expect((latestLog.arguments as JSONObject)["bodyContains"]).toBe("boom");
    expect((latestLog.arguments as JSONObject)["severityFilters"]).toEqual([
      "Error",
    ]);

    unmount();

    let latestTrace: DashboardBaseComponent = {
      _type: ObjectType.DashboardComponent,
      componentId: ObjectID.generate(),
      componentType: DashboardComponentType.TraceChart,
      topInDashboardUnits: 0,
      leftInDashboardUnits: 0,
      widthInDashboardUnits: 6,
      heightInDashboardUnits: 4,
      minWidthInDashboardUnits: 6,
      minHeightInDashboardUnits: 3,
      arguments: { metric: "count" },
    };

    render(
      <TraceChartQueryEditor
        component={latestTrace}
        onChange={(next: DashboardBaseComponent) => {
          latestTrace = next;
        }}
      />,
    );

    await act(async () => {
      fireEvent.change(
        screen.getByTestId("trace-chart-filter-expression-input"),
        { target: { value: "name:POST @http.status_code:>=500" } },
      );
    });
    await act(async () => {
      fireEvent.click(
        screen.getByTestId("trace-chart-filter-expression-apply"),
      );
    });

    expect((latestTrace.arguments as JSONObject)["spanNameContains"]).toBe(
      "POST",
    );
    expect(
      (
        (latestTrace.arguments as JSONObject)["attributeFilters"] as Record<
          string,
          unknown
        >
      )["http.status_code"],
    ).toBeInstanceOf(GreaterThanOrEqual);
  });
});
