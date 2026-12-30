import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A widget's settings, with a query that finds nothing (issue #22007): the
 * live preview runs it, and under the query, where it can be put right, stands
 * why it is empty. The settings, the preview's widget and the form are the
 * real ones; the two requests are answered here.
 */

const postMock: MockFunction = getJestMockFunction();
const fetchTimeSeriesMock: MockFunction = getJestMockFunction();
const fetchTableMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/DataSourceQuery",
  () => {
    return {
      __esModule: true,
      default: {
        fetchTimeSeries: (...args: Array<any>) => {
          return fetchTimeSeriesMock(...args);
        },
        fetchTable: (...args: Array<any>) => {
          return fetchTableMock(...args);
        },
        getAttributeKeys: () => {
          return [];
        },
      },
    };
  },
);

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return postMock(...args);
      },
      getFriendlyErrorMessage: (err: Error): string => {
        return err.message;
      },
      getFriendlyMessage: (err: Error): string => {
        return err.message;
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: async () => {
        return { data: [], count: 0, skip: 0, limit: 0 };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  const objectId: { default: new (id: string) => unknown } = jest.requireActual(
    "../../../Types/ObjectID",
  ) as { default: new (id: string) => unknown };

  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new objectId.default("10000000-0000-4000-8000-000000022007");
      },
    },
  };
});

import ComponentSettingsModal from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/ComponentSettingsModal";
import {
  EMPTY_PROMQL_REASONS_TEST_ID,
  SUGGESTED_METRIC_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/PromQL/EmptyPromQLReasons";
import { DASHBOARD_WIDGET_NO_DATA_REASON_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetSetupCopy";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "../../../Types/DataSource/ProjectMetricsDataSource";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import TimeRange from "../../../Types/Time/TimeRange";
import DashboardDataSourceTableComponentUtil from "../../../Utils/Dashboard/Components/DashboardDataSourceTableComponent";
import DashboardDataSourceValueComponentUtil from "../../../Utils/Dashboard/Components/DashboardDataSourceValueComponent";

const WRONG: string = "sum(rate(http_requsts_total[5m]))";
const RIGHT: string = "sum(rate(http_requests_total[5m]))";

const Settings: React.FunctionComponent<{
  widget: DashboardBaseComponent;
  onChange: (query: string) => void;
}> = (props: {
  widget: DashboardBaseComponent;
  onChange: (query: string) => void;
}): React.ReactElement => {
  const [widget, setWidget] = React.useState<DashboardBaseComponent>(
    props.widget,
  );

  return (
    <MemoryRouter>
      <ComponentSettingsModal
        title="Component Settings"
        componentId={widget.componentId}
        dashboardViewConfig={{
          _type: ObjectType.DashboardViewConfig,
          components: [widget],
          heightInDashboardUnits: 12,
        }}
        dashboardStartAndEndDate={{ range: TimeRange.PAST_ONE_HOUR }}
        totalCurrentDashboardWidthInPx={1200}
        metrics={{ metricTypes: [], telemetryAttributes: [] }}
        onComponentUpdate={(next: DashboardBaseComponent) => {
          setWidget(next);
          props.onChange(
            ((next.arguments as JSONObject)["query"] as JSONObject)[
              "query"
            ] as string,
          );
        }}
        onComponentDelete={() => {}}
        onComponentDuplicate={() => {}}
        onClose={() => {}}
      />
    </MemoryRouter>
  );
};

beforeEach(() => {
  if (typeof globalThis.ResizeObserver === "undefined") {
    globalThis.ResizeObserver = class {
      public observe(): void {}
      public unobserve(): void {}
      public disconnect(): void {}
    } as unknown as typeof ResizeObserver;
  }

  // jsdom lays nothing out, and the preview draws once it has a width.
  jest.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(900);

  const isWrong: (request: any) => boolean = (request: any): boolean => {
    return request.queryConfig.query === WRONG;
  };

  fetchTimeSeriesMock.mockReset();
  fetchTimeSeriesMock.mockImplementation(async (request: any) => {
    return {
      data: isWrong(request)
        ? []
        : [{ timestamp: new Date(), value: 42, attributes: {} }],
      truncated: false,
    };
  });
  fetchTableMock.mockReset();
  fetchTableMock.mockImplementation(async (request: any) => {
    return isWrong(request)
      ? { columns: [], rows: [] }
      : { columns: [{ key: "value", type: "number" }], rows: [{ value: 42 }] };
  });
  postMock.mockReset();
  postMock.mockImplementation(async (request: any) => {
    const isAsked: boolean = request.url
      .toString()
      .endsWith("/telemetry/metrics/explain-empty-query");

    return new HTTPResponse<JSONObject>(
      200,
      isAsked
        ? {
            reasons: [
              {
                kind: "UnknownMetric",
                metric: "http_requsts_total",
                suggestions: ["http_requests_total"],
              },
            ],
          }
        : {},
      {},
    );
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe.each([
  [
    "Value",
    (): DashboardBaseComponent => {
      return DashboardDataSourceValueComponentUtil.getDefaultComponent();
    },
  ],
  [
    "Table",
    (): DashboardBaseComponent => {
      return DashboardDataSourceTableComponentUtil.getDefaultComponent();
    },
  ],
] as Array<[string, () => DashboardBaseComponent]>)(
  "the settings of a Data Source %s whose query finds nothing",
  (_kind: string, getDefault: () => DashboardBaseComponent) => {
    test("say why under the query, and put a metric they suggest into it: the preview draws it", async () => {
      const widget: DashboardBaseComponent = getDefault();
      const queries: Array<string> = [];

      widget.arguments = {
        ...widget.arguments,
        query: {
          id: "q1",
          dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
          query: WRONG,
        },
      } as unknown as DashboardBaseComponent["arguments"];

      await act(async () => {
        render(
          <Settings
            widget={widget}
            onChange={(query: string) => {
              queries.push(query);
            }}
          />,
        );
      });

      const modal: HTMLElement = screen.getByTestId("modal");

      await waitFor(() => {
        expect(
          within(modal).getByTestId(EMPTY_PROMQL_REASONS_TEST_ID),
        ).toHaveTextContent("There is no metric called http_requsts_total.");
      });
      // The preview's widget says it as it will on the board.
      expect(
        within(modal).getByTestId(DASHBOARD_WIDGET_NO_DATA_REASON_TEST_ID),
      ).toHaveTextContent(
        "There is no metric called http_requsts_total. Did you mean http_requests_total?",
      );

      await act(async () => {
        fireEvent.click(within(modal).getByTestId(SUGGESTED_METRIC_TEST_ID));
      });

      expect(queries).toEqual([RIGHT]);
      expect(within(modal).queryByTestId(EMPTY_PROMQL_REASONS_TEST_ID)).toBe(
        null,
      );
      await waitFor(
        () => {
          expect(
            within(modal).queryByTestId(
              DASHBOARD_WIDGET_NO_DATA_REASON_TEST_ID,
            ),
          ).toBeNull();
          expect(modal).toHaveTextContent("42");
        },
        { timeout: 4000 },
      );
    });
  },
);
