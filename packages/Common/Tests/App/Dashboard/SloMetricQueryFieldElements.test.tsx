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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import { MetricPointType } from "../../../Models/AnalyticsModels/Metric";
import {
  SloMetricKind,
  SloMetricQueryPart,
} from "../../../Utils/Slo/SloMetricSli";
import getJestMockFunction, { MockFunction } from "../../MockType";

const loadSloMetricTypesMock: MockFunction = getJestMockFunction();
const loadSloMetricPointTypesByNameMock: MockFunction = getJestMockFunction();
const loadSloMetricMetadataMock: MockFunction = getJestMockFunction();
const searchSloMetricTypesMock: MockFunction = getJestMockFunction();
const readSloMetricTypeMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string, options?: Record<string, unknown>): string => {
          if (options && typeof options["count"] === "number") {
            return value.replace("{{count}}", String(options["count"]));
          }

          return value;
        },
      };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Slo/SloMetricQueryFields",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Pages/Slo/SloMetricQueryFields",
    ) as Record<string, unknown>;

    return {
      ...actual,
      loadSloMetricTypes: (...args: Array<unknown>): unknown => {
        return loadSloMetricTypesMock(...args);
      },
      loadSloMetricPointTypesByName: (...args: Array<unknown>): unknown => {
        return loadSloMetricPointTypesByNameMock(...args);
      },
      loadSloMetricMetadata: (...args: Array<unknown>): unknown => {
        return loadSloMetricMetadataMock(...args);
      },
      searchSloMetricTypes: (...args: Array<unknown>): unknown => {
        return searchSloMetricTypesMock(...args);
      },
      readSloMetricType: (...args: Array<unknown>): unknown => {
        return readSloMetricTypeMock(...args);
      },
    };
  },
);

import {
  drawSloMetricPart,
  drawSloRequestFilterFooter,
  SLO_METRIC_ATTRIBUTE_SUGGESTIONS_TEST_ID,
  SLO_METRIC_BUCKET_BOUNDARIES_TEST_ID,
  SLO_METRIC_GAUGES_FILTERED_TEST_ID,
  SLO_REQUEST_ATTRIBUTE_SUGGESTIONS_TEST_ID,
  SloMetricGoodAtOrUnderField,
  SloMetricNamePicker,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Slo/SloMetricQueryFieldElements";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import FormValues from "../../../UI/Components/Forms/Types/FormValues";

function makeMetricType(name: string, unit?: string): MetricType {
  const metric: MetricType = new MetricType();
  metric.name = name;

  if (unit) {
    metric.unit = unit;
  }

  return metric;
}

beforeEach(() => {
  loadSloMetricTypesMock.mockReset();
  loadSloMetricPointTypesByNameMock.mockReset();
  loadSloMetricMetadataMock.mockReset();
  searchSloMetricTypesMock.mockReset();
  readSloMetricTypeMock.mockReset();

  loadSloMetricTypesMock.mockResolvedValue([
    makeMetricType("http.server.request.duration", "s"),
    makeMetricType("http_requests_total", "1"),
    makeMetricType("system.cpu.utilization", "1"),
    makeMetricType("aws.ec2.cpu_utilization", "%"),
  ]);
  loadSloMetricPointTypesByNameMock.mockResolvedValue({
    "http.server.request.duration": MetricPointType.Histogram,
    http_requests_total: MetricPointType.Sum,
    "system.cpu.utilization": MetricPointType.Gauge,
    "aws.ec2.cpu_utilization": MetricPointType.Gauge,
  });
  loadSloMetricMetadataMock.mockResolvedValue({
    metricPointType: MetricPointType.Histogram,
    explicitBounds: [0.05, 0.1, 0.25, 0.5, 1],
    attributeKeys: ["http.route", "http.response.status_code", "service.name"],
  });
  searchSloMetricTypesMock.mockResolvedValue([]);
  readSloMetricTypeMock.mockResolvedValue(null);
});

afterEach(() => {
  cleanup();
});

describe("SloMetricNamePicker gauge filtering", () => {
  test("hides incompatible Gauge metrics before selection and explains why", async () => {
    render(<SloMetricNamePicker value="" onChange={jest.fn()} />);

    await waitFor(() => {
      expect(
        screen.getByTestId(SLO_METRIC_GAUGES_FILTERED_TEST_ID),
      ).toBeInTheDocument();
    });

    expect(
      screen.getByTestId(SLO_METRIC_GAUGES_FILTERED_TEST_ID).textContent,
    ).toContain("2 incompatible gauge metrics hidden");

    // Open the dropdown menu and verify only countable metrics are offered.
    const combobox: HTMLElement = screen.getByRole("combobox");
    fireEvent.mouseDown(combobox);
    fireEvent.keyDown(combobox, { key: "ArrowDown" });

    expect(
      screen.getByText("http.server.request.duration"),
    ).toBeInTheDocument();
    expect(screen.getByText("http_requests_total")).toBeInTheDocument();
    expect(screen.queryByText("system.cpu.utilization")).toBeNull();
    expect(screen.queryByText("aws.ec2.cpu_utilization")).toBeNull();
  });
});

describe("SloMetricGoodAtOrUnderField bucket boundaries", () => {
  test("shows observed histogram bucket boundaries and fills the value on click", async () => {
    const onChange: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <SloMetricGoodAtOrUnderField
        metricName="http.server.request.duration"
        value={undefined}
        onChange={onChange}
      />,
    );

    const boundaries: HTMLElement = await screen.findByTestId(
      SLO_METRIC_BUCKET_BOUNDARIES_TEST_ID,
    );

    for (const bound of ["0.05", "0.1", "0.25", "0.5", "1"]) {
      expect(
        within(boundaries).getByRole("button", { name: bound }),
      ).toBeInTheDocument();
    }

    fireEvent.click(within(boundaries).getByRole("button", { name: "0.25" }));
    expect(onChange).toHaveBeenCalledWith(0.25);
  });
});

describe("SLO attribute-key filter suggestions", () => {
  test("shows observed metric attribute suggestions and appends @key: on click", async () => {
    const onChange: ReturnType<typeof jest.fn> = jest.fn();
    const values: FormValues<ServiceLevelObjective> = {
      metricQueryConfig: {
        metricName: "http_requests_total",
        kind: SloMetricKind.Counter,
        goodFilter: "@http.route:/checkout*",
      },
    } as unknown as FormValues<ServiceLevelObjective>;

    const goodFilterElement: React.ReactElement | undefined = drawSloMetricPart(
      SloMetricQueryPart.GoodFilter,
      values,
      {
        onChange: onChange,
      },
    );
    expect(goodFilterElement).toBeDefined();
    render(goodFilterElement!);

    const suggestions: HTMLElement = await screen.findByTestId(
      SLO_METRIC_ATTRIBUTE_SUGGESTIONS_TEST_ID,
    );

    fireEvent.click(
      within(suggestions).getByRole("button", {
        name: "@http.response.status_code:",
      }),
    );

    expect(onChange).toHaveBeenCalledWith(
      "@http.route:/checkout* @http.response.status_code:",
    );
  });

  test("renders span attribute suggestions under Request Filter and appends on click", () => {
    const setValue: ReturnType<typeof jest.fn> = jest.fn();
    const values: FormValues<ServiceLevelObjective> = {
      requestFilter: "",
    } as unknown as FormValues<ServiceLevelObjective>;

    const requestFilterFooter: React.ReactElement | undefined =
      drawSloRequestFilterFooter(values, {
        setValue: setValue,
      });
    expect(requestFilterFooter).toBeDefined();
    render(requestFilterFooter!);

    const suggestions: HTMLElement = screen.getByTestId(
      SLO_REQUEST_ATTRIBUTE_SUGGESTIONS_TEST_ID,
    );

    fireEvent.click(
      within(suggestions).getByRole("button", { name: "@http.route:" }),
    );

    expect(setValue).toHaveBeenCalledWith("@http.route:");
  });
});
