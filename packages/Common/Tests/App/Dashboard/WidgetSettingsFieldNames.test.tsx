import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { computeAccessibleName } from "dom-accessibility-api";
import React from "react";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import {
  TableColumnKind,
  TableThresholdDirection,
} from "../../../Types/Dashboard/DashboardComponents/DashboardTableComponent";
import { DashboardResourceScope } from "../../../Types/Dashboard/DashboardResourceScope";
import DashboardVariable, {
  DashboardVariableType,
} from "../../../Types/Dashboard/DashboardVariable";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "../../../Types/DataSource/ProjectMetricsDataSource";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * EVERY FIELD IN A WIDGET'S SETTINGS SAYS WHAT IT IS FOR (issue #22194).
 *
 * The query box of the PromQL and Data Source widgets had its label drawn
 * over it as a plain paragraph: a screen reader read "edit text", and a
 * click on the label did nothing. The same was true of its Data Source
 * picker and its legend, of the Logs and Traces Explorer filters, of a
 * trace chart's Split into series by, of a metric table's columns and of a
 * dashboard variable's name.
 *
 * Every kind of widget's settings are opened here, with its rows - queries,
 * columns, groups - filled in, and each box, picker and checkbox in them is
 * asked for its name. A placeholder is no name: it is gone once something is
 * typed, so it is taken away before the name is read.
 */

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
          data: { attributes: ["service.name"], values: ["checkout"] },
        });
      },
      getFriendlyErrorMessage: (error: Error) => {
        return error.message;
      },
    },
  };
});

import ArgumentsForm from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/ArgumentsForm";
import DashboardVariablesModal from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/DashboardVariablesModal";

const METRIC: string = "http.server.requests";

function metricType(): MetricType {
  const type: MetricType = new MetricType();
  type.name = METRIC;
  type.unit = "1";
  return type;
}

const promQL: (id: string) => JSONObject = (id: string): JSONObject => {
  return {
    id: id,
    dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
    query: "sum(rate(http_server_requests[5m]))",
  };
};

const metricQuery: (variable: string) => JSONObject = (
  variable: string,
): JSONObject => {
  return {
    metricAliasData: { metricVariable: variable, title: "", legend: "" },
    metricQueryData: {
      filterData: { metricName: METRIC, aggegationType: "Avg" },
    },
  };
};

/*
 * What each kind's settings need filled in for all of their fields to be
 * drawn. A kind that is not named here draws them all as it is added.
 */
const FILLED_IN: Partial<Record<DashboardComponentType, JSONObject>> = {
  [DashboardComponentType.Chart]: {
    metricQueryConfig: metricQuery("a"),
    metricQueryConfigs: [metricQuery("b")],
  } as unknown as JSONObject,
  [DashboardComponentType.Value]: { metricQueryConfig: metricQuery("a") },
  [DashboardComponentType.Gauge]: { metricQueryConfig: metricQuery("a") },
  [DashboardComponentType.Table]: {
    columns: [
      {
        id: "requests",
        variable: "a",
        header: "Requests",
        kind: TableColumnKind.Metric,
        metricName: METRIC,
        aggregation: "Sum",
        thresholds: {
          warning: 80,
          critical: 90,
          direction: TableThresholdDirection.HigherIsWorse,
        },
      },
      {
        id: "share",
        variable: "b",
        header: "Share",
        kind: TableColumnKind.Formula,
        formula: "a * 100",
      },
    ],
    groupByAttributes: [
      { key: "service.name", header: "Service" },
      { key: "host.name" },
    ],
  } as unknown as JSONObject,
  [DashboardComponentType.DataSourceChart]: {
    queries: [promQL("first"), promQL("second")],
  },
  [DashboardComponentType.DataSourceValue]: { query: promQL("only") },
  [DashboardComponentType.DataSourceGauge]: { query: promQL("only") },
  [DashboardComponentType.DataSourceTable]: { query: promQL("only") },
  [DashboardComponentType.TraceChart]: { groupByAttribute: "service.name" },
  [DashboardComponentType.TraceTable]: { groupByAttribute: "service.name" },
};

const VARIABLES: Array<DashboardVariable> = [
  {
    id: "slo",
    name: "slo",
    type: DashboardVariableType.TelemetryAttribute,
    attributeKey: "oneuptime.slo.name",
  },
  {
    id: "team",
    name: "team",
    type: DashboardVariableType.ProjectLabel,
    labelOptions: [{ label: "Payments", value: "payments" }],
  },
];

// Everything a reader types into, picks in or ticks.
const FIELDS: string =
  "input:not([type=hidden]):not([type=file]), textarea, select, [role=combobox], [contenteditable=true]";

/*
 * What a field reads as, with what it is called by a screen reader: its
 * name, or, for the message of a failure, what is known of it.
 */
const withoutName: (container: HTMLElement) => Array<string> = (
  container: HTMLElement,
): Array<string> => {
  return Array.from(container.querySelectorAll<HTMLElement>(FIELDS))
    .filter((field: HTMLElement): boolean => {
      // A picker's own hidden box for the browser's validation is no field.
      return !field.closest("[aria-hidden=true]");
    })
    .filter((field: HTMLElement): boolean => {
      const placeholder: string | null = field.getAttribute("placeholder");

      field.removeAttribute("placeholder");

      const isNamed: boolean = Boolean(computeAccessibleName(field).trim());

      if (placeholder !== null) {
        field.setAttribute("placeholder", placeholder);
      }

      return !isNamed;
    })
    .map((field: HTMLElement): string => {
      return [
        field.tagName.toLowerCase(),
        field.getAttribute("type"),
        field.getAttribute("data-testid"),
        field.getAttribute("placeholder"),
        field.parentElement?.parentElement?.textContent?.slice(0, 60),
      ]
        .filter(Boolean)
        .join(" | ");
    });
};

const openSettings: (
  componentType: DashboardComponentType,
) => Promise<HTMLElement> = async (
  componentType: DashboardComponentType,
): Promise<HTMLElement> => {
  const { container } = render(
    <ArgumentsForm
      metrics={{
        metricTypes: [metricType()],
        telemetryAttributes: ["service.name", "host.name"],
      }}
      component={
        {
          _type: ObjectType.DashboardComponent,
          componentType: componentType,
          componentId: new ObjectID("c0000000-0000-4000-8000-000000022194"),
          topInDashboardUnits: 0,
          leftInDashboardUnits: 0,
          widthInDashboardUnits: 6,
          heightInDashboardUnits: 3,
          minHeightInDashboardUnits: 1,
          minWidthInDashboardUnits: 1,
          arguments: FILLED_IN[componentType] || {},
        } as unknown as DashboardBaseComponent
      }
      variables={VARIABLES}
      onFormChange={() => {}}
    />,
  );

  // The pickers read what they offer, then draw their boxes.
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });

  return container;
};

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

describe("a widget's settings", () => {
  test.each(
    Object.values(DashboardComponentType).map(
      (componentType: DashboardComponentType): [DashboardComponentType] => {
        return [componentType];
      },
    ),
  )("%s: every field has a name", async (kind: DashboardComponentType) => {
    const container: HTMLElement = await openSettings(kind);

    expect(withoutName(container)).toEqual([]);
  });

  test("the query box is called what its label says, and a click on the label goes to it", async () => {
    await openSettings(DashboardComponentType.DataSourceValue);

    const box: HTMLElement = screen.getByRole("textbox", {
      name: "Query (PromQL)",
    });

    expect(box.tagName).toBe("TEXTAREA");
    expect(screen.getByLabelText("Query (PromQL)")).toBe(box);
    expect(
      screen.getByRole("combobox", { name: "Data Source" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("textbox", { name: "Legend (optional)" }),
    ).toBeInTheDocument();
  });

  test("a chart's queries have the same fields, so each says which query it is a part of", async () => {
    await openSettings(DashboardComponentType.DataSourceChart);

    for (const name of ["Query 1", "Query 2"]) {
      const group: HTMLElement = screen.getByRole("group", { name });

      expect(
        within(group).getByRole("textbox", { name: "Query (PromQL)" }),
      ).toBeInTheDocument();
    }
  });

  test("a table's column header is named by the attribute it is for", async () => {
    await openSettings(DashboardComponentType.Table);

    expect(
      screen.getByRole("textbox", { name: "Column headers service.name" }),
    ).toHaveValue("Service");
    expect(
      screen.getByRole("textbox", { name: "Column headers host.name" }),
    ).toHaveValue("");
  });
});

describe("the dashboard's variables", () => {
  test("every field of every source has a name", async () => {
    render(
      <DashboardVariablesModal
        variables={[
          ...VARIABLES,
          {
            id: "cluster",
            name: "cluster",
            type: DashboardVariableType.TelemetryAttribute,
            attributeKey: "k8s.cluster.name",
            resourceScope: DashboardResourceScope.KubernetesCluster,
          },
          {
            id: "environment",
            name: "environment",
            type: DashboardVariableType.CustomList,
            customListValues: "prod, staging",
          },
          {
            id: "search",
            name: "search",
            type: DashboardVariableType.TextInput,
          },
        ]}
        telemetryAttributeOptions={["k8s.cluster.name"]}
        onClose={() => {}}
        onSave={() => {}}
      />,
    );
    await act(async () => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    });

    expect(withoutName(document.body)).toEqual([]);
    expect(screen.getAllByRole("textbox", { name: "Name" })).toHaveLength(5);
    expect(
      screen.getAllByRole("combobox", { name: "Attribute Key" }).length,
    ).toBeGreaterThan(0);
  });
});
