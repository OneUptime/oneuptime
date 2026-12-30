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
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A Metrics monitor's PromQL expression that finds nothing (issue #22007).
 * A monitor on a name typed wrong never alerts, and looks like one that has
 * had nothing to alert on: its form says why the preview is empty.
 */

const queryRangeMock: MockFunction = getJestMockFunction();
const getReasonsMock: MockFunction = getJestMockFunction();

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/PromQLQuery", () => {
  return {
    __esModule: true,
    default: {
      queryRange: (...args: Array<any>) => {
        return queryRangeMock(...args);
      },
      getMetricNames: async () => {
        return [];
      },
      getStepInSeconds: () => {
        return 60;
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/EmptyPromQLQuery",
  () => {
    const actual: {
      default: { getKey: (query: unknown) => string };
    } = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Utils/EmptyPromQLQuery",
    ) as { default: { getKey: (query: unknown) => string } };

    return {
      ...actual,
      __esModule: true,
      default: {
        getKey: (query: unknown): string => {
          return actual.default.getKey(query);
        },
        getReasons: (...args: Array<any>) => {
          return getReasonsMock(...args);
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts",
  () => {
    const react: typeof React = jest.requireActual("react") as typeof React;

    return {
      __esModule: true,
      default: () => {
        return react.createElement("div", { "data-testid": "metric-charts" });
      },
    };
  },
);

import PromQLMonitorEditor, {
  PROMQL_MONITOR_EDITOR_TEST_ID,
  PROMQL_MONITOR_PREVIEW_DELAY_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MetricMonitor/PromQLMonitorEditor";
import {
  EMPTY_PROMQL_REASONS_TEST_ID,
  SUGGESTED_METRIC_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/PromQL/EmptyPromQLReasons";
import { EmptyPromQLReasonKind } from "../../../../App/FeatureSet/Dashboard/src/Utils/EmptyPromQLQuery";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import { PrometheusResult } from "../../../Utils/PromQL/PrometheusResponse";

const START: Date = new Date("2026-12-29T04:00:00.000Z");
const END: Date = new Date("2026-12-29T10:00:00.000Z");
const WINDOW: InBetween<Date> = new InBetween<Date>(START, END);

const WRONG: string = "sum(rate(http_requsts_total[5m]))";
const RIGHT: string = "sum(rate(http_requests_total[5m]))";

const Form: React.FunctionComponent<{ query: string }> = (props: {
  query: string;
}): React.ReactElement => {
  const [query, setQuery] = React.useState<string>(props.query);

  return (
    <PromQLMonitorEditor
      query={query}
      onChange={setQuery}
      previewWindow={WINDOW}
    />
  );
};

// Typing has stopped, and the preview is answered.
const previewed: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    await jest.advanceTimersByTimeAsync(PROMQL_MONITOR_PREVIEW_DELAY_MS);
  });
};

const editor: () => HTMLTextAreaElement = (): HTMLTextAreaElement => {
  return screen
    .getByTestId(PROMQL_MONITOR_EDITOR_TEST_ID)
    .querySelector("textarea") as HTMLTextAreaElement;
};

beforeEach(() => {
  jest.useFakeTimers();
  queryRangeMock.mockReset();
  queryRangeMock.mockImplementation(
    async (request: { query: string }): Promise<PrometheusResult> => {
      return {
        resultType: "matrix",
        series:
          request.query === WRONG
            ? []
            : [{ labels: {}, points: [{ timestampMs: 1, value: 2 }] }],
      };
    },
  );
  getReasonsMock.mockReset();
  getReasonsMock.mockResolvedValue([
    {
      kind: EmptyPromQLReasonKind.UnknownMetric,
      metric: "http_requsts_total",
      suggestions: ["http_requests_total"],
    },
  ] as never);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
});

describe("a monitor's PromQL expression that finds nothing", () => {
  test("is explained under the line that says so, for the hours the preview draws", async () => {
    render(<Form query={WRONG} />);
    await previewed();

    const line: HTMLElement = screen.getByText(
      "No series matched this query in the time range.",
    );
    const note: HTMLElement = screen.getByTestId(EMPTY_PROMQL_REASONS_TEST_ID);

    expect(note).toHaveTextContent(
      "There is no metric called http_requsts_total. Did you mean http_requests_total?",
    );
    expect(
      line.compareDocumentPosition(note) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(getReasonsMock).toHaveBeenCalledTimes(1);
    expect(getReasonsMock).toHaveBeenCalledWith({
      query: WRONG,
      startDate: START,
      endDate: END,
      stepInSeconds: 60,
    });
  });

  test("takes a metric it suggests, and is previewed with it", async () => {
    render(<Form query={WRONG} />);
    await previewed();

    fireEvent.click(screen.getByTestId(SUGGESTED_METRIC_TEST_ID));
    expect(editor().value).toBe(RIGHT);

    await previewed();
    expect(screen.getByTestId("metric-charts")).toBeInTheDocument();
    expect(screen.queryByTestId(EMPTY_PROMQL_REASONS_TEST_ID)).toBeNull();
    expect(getReasonsMock).toHaveBeenCalledTimes(1);
  });

  test("is not asked about while it finds something", async () => {
    render(<Form query={RIGHT} />);
    await previewed();

    expect(screen.getByTestId("metric-charts")).toBeInTheDocument();
    expect(getReasonsMock).not.toHaveBeenCalled();
  });
});
