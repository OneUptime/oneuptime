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
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import SpanDetailsPanel from "../../../../App/FeatureSet/Dashboard/src/Components/Traces/SpanDetailsPanel";
import Span, {
  SpanKind,
  SpanStatus,
} from "../../../Models/AnalyticsModels/Span";
import { JSONObject } from "../../../Types/JSON";
import { resetPreferencesForTesting } from "../../../UI/Components/AttributesJSON/AttributesJSONPreferences";

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

function makeSpan(spanId: string, attributes?: JSONObject): Span {
  const span: Span = new Span();
  span.traceId = "4bf92f3577b34da6a3ce929d0e0e4736";
  span.spanId = spanId;
  span.name = "POST /v1/charges";
  span.kind = SpanKind.Server;
  span.statusCode = SpanStatus.Ok;
  span.startTime = new Date("2026-09-28T12:00:00.000Z");
  span.durationUnixNano = 12_500_000;
  if (attributes) {
    span.attributes = attributes;
  }
  return span;
}

describe("SpanDetailsPanel craft: Exclude action and inline attribute filter", () => {
  beforeEach(() => {
    window.localStorage.clear();
    resetPreferencesForTesting();
    getListMock.mockReset();
  });

  afterEach(() => {
    cleanup();
    window.localStorage.clear();
    resetPreferencesForTesting();
  });

  test("renders side-by-side Include and Exclude buttons on each attribute row", async () => {
    const attrs: JSONObject = {
      "http.method": "POST",
      "http.status_code": 200,
    };
    const span: Span = makeSpan("span-include-exclude", attrs);
    getListMock.mockResolvedValue({
      data: [span],
      count: 1,
      skip: 0,
      limit: 1,
    } as never);

    const onFilterByAttribute: (key: string, value: string) => void = jest.fn();
    const onExcludeByAttribute: (key: string, value: string) => void =
      jest.fn();

    await act(async () => {
      render(
        <SpanDetailsPanel
          span={span}
          onFilterByAttribute={onFilterByAttribute}
          onExcludeByAttribute={onExcludeByAttribute}
        />,
      );
    });

    await waitFor(() => {
      expect(
        screen.getByTitle("Filter by http.method: POST"),
      ).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTitle("Filter by http.method: POST"));
    expect(onFilterByAttribute).toHaveBeenCalledWith("http.method", "POST");

    fireEvent.click(screen.getByTitle("Exclude http.method: POST"));
    expect(onExcludeByAttribute).toHaveBeenCalledWith("http.method", "POST");
  });

  test("renders inline attribute filter only when > 8 attributes and filters matching rows", async () => {
    const eightAttrs: JSONObject = {};
    for (let i: number = 1; i <= 8; i++) {
      eightAttrs[`span.attr_${i}`] = `val_${i}`;
    }
    const spanEight: Span = makeSpan("span-eight", eightAttrs);
    getListMock.mockResolvedValue({
      data: [spanEight],
      count: 1,
      skip: 0,
      limit: 1,
    } as never);

    const { unmount } = render(<SpanDetailsPanel span={spanEight} />);
    await waitFor(() => {
      expect(screen.getByText("span.attr_1")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("span-attributes-filter-input")).toBeNull();
    unmount();

    const nineAttrs: JSONObject = {
      ...eightAttrs,
      "db.system": "postgresql",
    };
    const spanNine: Span = makeSpan("span-nine", nineAttrs);
    getListMock.mockResolvedValue({
      data: [spanNine],
      count: 1,
      skip: 0,
      limit: 1,
    } as never);

    render(<SpanDetailsPanel span={spanNine} />);

    const filterInput: HTMLElement = await screen.findByTestId(
      "span-attributes-filter-input",
    );
    expect(filterInput).toHaveAttribute("placeholder", "Filter 9 attributes");

    fireEvent.change(filterInput, { target: { value: "postgres" } });
    expect(screen.getByText("db.system")).toBeInTheDocument();
    expect(screen.queryByText("span.attr_1")).toBeNull();

    fireEvent.change(filterInput, { target: { value: "nonexistent" } });
    expect(
      screen.getByText("No attributes match this filter."),
    ).toBeInTheDocument();
  });
});
