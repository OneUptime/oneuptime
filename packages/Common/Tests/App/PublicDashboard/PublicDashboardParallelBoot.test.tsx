import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import MetricType from "../../../Models/DatabaseModels/MetricType";

const apiPostMock: MockFunction = getJestMockFunction();
const loadAllMetricsTypesMock: MockFunction = getJestMockFunction();

jest.mock("../../../../App/FeatureSet/PublicDashboard/src/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>) => {
        return apiPostMock(...args);
      },
      getFriendlyErrorMessage: (err: Error) => {
        return err.message;
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics",
  () => {
    return {
      __esModule: true,
      default: {
        loadAllMetricsTypes: (...args: Array<unknown>) => {
          return loadAllMetricsTypesMock(...args);
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/PublicDashboard/src/Components/DashboardCanvas",
  () => {
    const reactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;

    return {
      __esModule: true,
      default: (props: { metrics: { metricTypes: Array<MetricType> } }) => {
        const mts: Array<MetricType> = props.metrics?.metricTypes || [];
        return reactModule.createElement("div", {
          "data-testid": "public-canvas-stub",
          "data-metric-count": String(mts.length),
        });
      },
    };
  },
);

import DashboardViewPage from "../../../../App/FeatureSet/PublicDashboard/src/Pages/DashboardView/DashboardViewPage";

const DASHBOARD_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);

describe("PublicDashboard parallelized boot (#11751)", () => {
  beforeEach(() => {
    jest.clearAllMocks();
  });

  afterEach(() => {
    cleanup();
  });

  test("starts fetchMetricTypes in parallel before fetchDashboardViewConfig resolves", async () => {
    let resolveConfig!: (resp: HTTPResponse<JSONObject>) => void;
    let resolveMetrics!: (result: {
      metricTypes: Array<MetricType>;
      telemetryAttributes: Array<string>;
    }) => void;

    apiPostMock.mockImplementationOnce(() => {
      return new Promise<HTTPResponse<JSONObject>>(
        (resolve: (resp: HTTPResponse<JSONObject>) => void) => {
          resolveConfig = resolve;
        },
      );
    });

    loadAllMetricsTypesMock.mockImplementationOnce(() => {
      return new Promise<{
        metricTypes: Array<MetricType>;
        telemetryAttributes: Array<string>;
      }>(
        (
          resolve: (result: {
            metricTypes: Array<MetricType>;
            telemetryAttributes: Array<string>;
          }) => void,
        ) => {
          resolveMetrics = resolve;
        },
      );
    });

    render(<DashboardViewPage dashboardId={DASHBOARD_ID} />);

    // Both requests must be in flight simultaneously before either resolves.
    expect(apiPostMock).toHaveBeenCalledTimes(1);
    expect(loadAllMetricsTypesMock).toHaveBeenCalledTimes(1);

    const mt: MetricType = new MetricType();
    mt.name = "http.requests";

    await act(async () => {
      resolveMetrics({ metricTypes: [mt], telemetryAttributes: [] });
      resolveConfig(
        new HTTPResponse<JSONObject>(
          200,
          {
            name: "Public Status Board",
            dashboardViewConfig: {
              _type: ObjectType.DashboardViewConfig,
              heightInDashboardUnits: 6,
              components: [],
            },
          },
          {},
        ),
      );
    });

    expect(screen.getByTestId("public-canvas-stub")).toHaveAttribute(
      "data-metric-count",
      "1",
    );
  });

  test("still renders the board when fetchMetricTypes fails during parallel boot", async () => {
    apiPostMock.mockResolvedValueOnce(
      new HTTPResponse<JSONObject>(
        200,
        {
          name: "Public Status Board",
          dashboardViewConfig: {
            _type: ObjectType.DashboardViewConfig,
            heightInDashboardUnits: 6,
            components: [],
          },
        },
        {},
      ),
    );
    loadAllMetricsTypesMock.mockRejectedValueOnce(
      new Error("Metric types unavailable"),
    );

    render(<DashboardViewPage dashboardId={DASHBOARD_ID} />);

    expect(await screen.findByTestId("public-canvas-stub")).toHaveAttribute(
      "data-metric-count",
      "0",
    );
  });
});
