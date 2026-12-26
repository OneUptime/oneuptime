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
import {
  clearDropdown,
  getShownDropdownValue,
  hasDropdownClearControl,
  pickDropdownOption,
} from "../../DropdownPicks";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Logs and Traces, Analytics: a chart is of the fields its pickers show
 * (#20461). A time series and a table are split by up to two, a top list
 * counts by one, and only a time series can be of everything together.
 */

const apiPostMock: MockFunction = getJestMockFunction();

jest.mock("recharts", () => {
  const nothing: () => null = (): null => {
    return null;
  };

  return {
    __esModule: true,
    ResponsiveContainer: nothing,
    BarChart: nothing,
    LineChart: nothing,
    AreaChart: nothing,
    Bar: nothing,
    Line: nothing,
    Area: nothing,
    CartesianGrid: nothing,
    XAxis: nothing,
    YAxis: nothing,
    Tooltip: nothing,
    ReferenceArea: nothing,
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return apiPostMock(...args);
      },
      getFriendlyMessage: () => {
        return "error";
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
    },
  };
});

jest.mock("../../../UI/Utils/Telemetry/UseTelemetryEntityNames", () => {
  return {
    __esModule: true,
    default: () => {
      return new Map();
    },
  };
});

import TracesAnalyticsView, {
  TraceAnalyticsState,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Traces/TracesAnalyticsView";
import LogsAnalyticsView from "../../../UI/Components/LogsViewer/components/LogsAnalyticsView";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import { JSONObject } from "../../../Types/JSON";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";

const HOUR: RangeStartAndEndDateTime = {
  range: TimeRange.CUSTOM,
  startAndEndDate: new InBetween<Date>(
    new Date("2026-11-19T09:00:00.000Z"),
    new Date("2026-11-19T10:00:00.000Z"),
  ),
};

// The metric a click on "Create metric" was for.
let createdMetric: TraceAnalyticsState | null = null;

const LOGS: React.ReactElement = (
  <LogsAnalyticsView
    timeRange={HOUR}
    appliedFacetFilters={new Map()}
    logAttributes={["route"]}
  />
);

const TRACES: React.ReactElement = (
  <TracesAnalyticsView
    baseFilters={{}}
    attributeKeys={["route"]}
    serviceNameMap={{}}
    onCreateMetric={(state: TraceAnalyticsState): void => {
      createdMetric = state;
    }}
  />
);

async function draw(view: React.ReactElement): Promise<void> {
  await act(async (): Promise<void> => {
    render(view);
  });
}

function picker(name: string): HTMLElement {
  return screen.getByRole("combobox", { name });
}

async function pick(name: string, choice: string): Promise<void> {
  await pickDropdownOption(picker(name), choice);
}

// What the chart on screen was asked for.
function lastRequest(): JSONObject {
  const requests: Array<Array<{ data: JSONObject }>> = apiPostMock.mock
    .calls as Array<Array<{ data: JSONObject }>>;

  return requests[requests.length - 1]![0]!.data;
}

beforeEach(() => {
  createdMetric = null;
  apiPostMock.mockReset();
  apiPostMock.mockImplementation(async () => {
    return { data: { data: [] } };
  });
});

afterEach(() => {
  cleanup();
});

describe.each<[string, React.ReactElement, string, string, string]>([
  ["Logs", LOGS, "Group by", "severityText", "Severity"],
  ["Traces", TRACES, "Split by", "name", "Span Name"],
])(
  "Analytics in %s",
  (
    _signal: string,
    view: React.ReactElement,
    firstPicker: string,
    defaultField: string,
    defaultFieldName: string,
  ) => {
    test("a top list has one field; the second one is back with the table", async () => {
      await draw(view);
      await pick("then by", "route");

      expect(lastRequest()).toMatchObject({
        chartType: "timeseries",
        groupBy: [defaultField, "route"],
      });

      await pick("Chart", "Top List");

      expect(screen.queryByRole("combobox", { name: "then by" })).toBeNull();
      expect(lastRequest()).toMatchObject({
        chartType: "toplist",
        groupBy: [defaultField],
      });

      await pick("Chart", "Table");

      expect(getShownDropdownValue(picker("then by"))).toBe("route");
      expect(lastRequest()).toMatchObject({
        chartType: "table",
        groupBy: [defaultField, "route"],
      });
    });

    test("a field is asked for once, also when it is picked as the first after it was the second", async () => {
      await draw(view);
      await pick("then by", "route");
      await pick(firstPicker, "route");

      expect(getShownDropdownValue(picker("then by"))).toBeNull();
      expect(lastRequest()["groupBy"]).toEqual(["route"]);
    });

    test.each(["Top List", "Table"])(
      "a time series can be of no field, a %s has one",
      async (chart: string) => {
        await draw(view);
        await act(async (): Promise<void> => {
          clearDropdown(picker(firstPicker));
        });

        expect(lastRequest()["groupBy"]).toBeUndefined();

        await pick("Chart", chart);

        expect(getShownDropdownValue(picker(firstPicker))).toBe(
          defaultFieldName,
        );
        expect(hasDropdownClearControl(picker(firstPicker))).toBe(false);
        expect(lastRequest()["groupBy"]).toEqual([defaultField]);
      },
    );
  },
);

test("a metric made from a top list of spans has the one field of the list", async () => {
  await draw(TRACES);
  await pick("then by", "route");
  await pick("Chart", "Top List");
  fireEvent.click(screen.getByRole("button", { name: /Create metric/ }));

  expect(createdMetric).toEqual({ metric: "count", groupBy: ["name"] });
});
