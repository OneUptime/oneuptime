import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";

jest.mock("../../../../UI/Components/Charts/Line/LineChart", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return React.createElement("div", { "data-testid": "line-chart" });
    },
  };
});

import ChartGroup, {
  CHART_TITLE_ROW_TEST_ID,
  ChartType,
} from "../../../../UI/Components/Charts/ChartGroup/ChartGroup";
import { ComponentProps as LineChartProps } from "../../../../UI/Components/Charts/Line/LineChart";

const chartProps: LineChartProps = {} as unknown as LineChartProps;

afterEach(() => {
  cleanup();
});

describe("ChartGroup compact dashboard widget layout", () => {
  test("isCompact under hideCard removes redundant outer padding, keeps min-h-0 flex ancestors, and tightens spacing", () => {
    render(
      <ChartGroup
        hideCard={true}
        isCompact={true}
        charts={[
          {
            id: "req-rate",
            title: "Requests",
            type: ChartType.LINE,
            props: chartProps,
            seriesControls: <div data-testid="series-controls" />,
          },
        ]}
      />,
    );

    const plot: HTMLElement = screen.getByTestId("chart-group-plot");
    const innerWrapper: HTMLElement = plot.parentElement as HTMLElement;
    const itemWrapper: HTMLElement = innerWrapper.parentElement as HTMLElement;
    const stackWrapper: HTMLElement = itemWrapper.parentElement as HTMLElement;

    expect(plot).toHaveClass("min-h-0", "flex-1", "flex");
    expect(innerWrapper).toHaveClass("px-1", "py-0", "min-h-0");
    expect(innerWrapper).not.toHaveClass("px-5", "pt-4", "pb-4");
    expect(itemWrapper).toHaveClass("min-h-0");
    expect(stackWrapper).toHaveClass("min-h-0", "space-y-1.5");

    const titleRow: HTMLElement = screen.getByTestId(CHART_TITLE_ROW_TEST_ID);
    const heading: HTMLElement | null = titleRow.querySelector("h3");

    expect(heading).toHaveTextContent("Requests");
    expect(heading).toHaveClass("text-xs", "font-medium", "text-gray-500");

    const controlsWrapper: HTMLElement = screen.getByTestId("series-controls")
      .parentElement as HTMLElement;
    expect(controlsWrapper).toHaveClass("mt-1");
  });

  test("leaving isCompact off preserves the default non-compact hideCard chrome", () => {
    render(
      <ChartGroup
        hideCard={true}
        charts={[
          {
            id: "req-rate",
            title: "Requests",
            type: ChartType.LINE,
            props: chartProps,
            seriesControls: <div data-testid="series-controls" />,
          },
        ]}
      />,
    );

    const plot: HTMLElement = screen.getByTestId("chart-group-plot");
    const innerWrapper: HTMLElement = plot.parentElement as HTMLElement;

    expect(innerWrapper).toHaveClass("px-5", "pt-4", "pb-4", "min-h-0");

    const controlsWrapper: HTMLElement = screen.getByTestId("series-controls")
      .parentElement as HTMLElement;
    expect(controlsWrapper).toHaveClass("mt-3");
  });
});
