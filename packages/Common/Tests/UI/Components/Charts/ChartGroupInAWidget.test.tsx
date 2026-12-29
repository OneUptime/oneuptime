// UX rule: Docs/ux/README.md#cards-and-the-look-of-a-page
import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";

/*
 * A CHART IN A DASHBOARD'S WIDGET (issue #22008).
 *
 * The widget cannot grow, so everything drawn around a plot is taken from
 * the plot. A chart of three series in a widget as large as it is added, on
 * a laptop, drew its title, its search, its sort and its chips - and no
 * line. The chart group is told how tall and how wide the widget is, and
 * draws the plot first: what the charts themselves do with it is read here
 * off the room they are handed (ChartRoom).
 */

// How each chart was drawn, in the order they are.
const drawn: Array<{ showLegend: boolean; room: unknown }> = [];

jest.mock("../../../../UI/Components/Charts/Line/LineChart", () => {
  const chartRoom: any = jest.requireActual(
    "../../../../UI/Components/Charts/ChartGroup/ChartRoom",
  );

  return {
    __esModule: true,
    default: (props: { showLegend: boolean }): ReactElement => {
      drawn.push({
        showLegend: props.showLegend,
        room: chartRoom.useChartRoom(),
      });

      return React.createElement("div", { "data-testid": "line-chart" });
    },
  };
});

import ChartGroup, {
  CHART_TITLE_ROW_CLASS_NAME,
  CHART_TITLE_ROW_TEST_ID,
  Chart,
  ChartType,
  ComponentProps,
  SHORT_CHART_TITLE_ROW_CLASS_NAME,
} from "../../../../UI/Components/Charts/ChartGroup/ChartGroup";
import { ROOMY_CHART } from "../../../../UI/Components/Charts/ChartGroup/ChartRoom";
import { TIME_RANGE_ZOOM_HINT_TEST_ID } from "../../../../UI/Components/Charts/TimeRangeZoom/TimeRangeZoomHint";
import XAxisType from "../../../../UI/Components/Charts/Types/XAxis/XAxisType";

function chart(
  title: string,
  seriesCount: number = 1,
  extra: Partial<Chart> = {},
): Chart {
  const data: Array<{ seriesName: string; data: Array<unknown> }> = [];

  for (let index: number = 0; index < seriesCount; index++) {
    data.push({ seriesName: `series ${index}`, data: [] });
  }

  return {
    id: title,
    title,
    description: `What ${title} says`,
    type: ChartType.LINE,
    props: { data } as unknown as Chart["props"],
    ...extra,
  };
}

function draw(props: Partial<ComponentProps>): void {
  drawn.length = 0;
  render(
    <ChartGroup hideCard={true} isCompact={true} charts={[]} {...props} />,
  );
}

const ROOMY: { hostWidthInPx: number; hostHeightInPx: number } = {
  hostWidthInPx: 728,
  hostHeightInPx: 390,
};
const SHORT: { hostWidthInPx: number; hostHeightInPx: number } = {
  hostWidthInPx: 408,
  hostHeightInPx: 260,
};
const NARROW: { hostWidthInPx: number; hostHeightInPx: number } = {
  hostWidthInPx: 199,
  hostHeightInPx: 390,
};
const VERY_SHORT: { hostWidthInPx: number; hostHeightInPx: number } = {
  hostWidthInPx: 199,
  hostHeightInPx: 110,
};

afterEach(() => {
  cleanup();
});

describe("a chart with room", () => {
  test("is drawn as it is on a page: its title, its description and its legend", () => {
    draw({ ...ROOMY, charts: [chart("CPU")] });

    expect(screen.getByTestId(CHART_TITLE_ROW_TEST_ID).className).toBe(
      CHART_TITLE_ROW_CLASS_NAME,
    );
    expect(screen.getByText("What CPU says")).not.toHaveClass("truncate");
    expect(drawn).toEqual([{ showLegend: true, room: ROOMY_CHART }]);
  });

  test("and so is one whose host says no size: a page can grow", () => {
    draw({ charts: [chart("CPU")] });

    expect(screen.getByTestId(CHART_TITLE_ROW_TEST_ID).className).toBe(
      CHART_TITLE_ROW_CLASS_NAME,
    );
    expect(drawn).toEqual([{ showLegend: true, room: ROOMY_CHART }]);
  });
});

describe("a short chart", () => {
  test("keeps its title and its description to a line each, the whole description under the pointer", () => {
    draw({ ...SHORT, charts: [chart("CPU", 3)] });

    expect(screen.getByTestId(CHART_TITLE_ROW_TEST_ID).className).toBe(
      SHORT_CHART_TITLE_ROW_CLASS_NAME,
    );
    expect(SHORT_CHART_TITLE_ROW_CLASS_NAME).toContain("overflow-hidden");

    const description: HTMLElement = screen.getByText("What CPU says");

    expect(description).toHaveClass("truncate");
    expect(description).toHaveAttribute("title", "What CPU says");
  });

  test("tells its chart how much room there is, so the axes take less of it", () => {
    draw({ ...SHORT, charts: [chart("CPU", 3)] });

    expect(drawn).toEqual([
      {
        showLegend: true,
        room: { isShort: true, isVeryShort: false, isNarrow: false },
      },
    ]);
  });

  test("names no single series: its title is right above it", () => {
    draw({ ...SHORT, charts: [chart("CPU", 1)] });
    expect(drawn[0]!.showLegend).toBe(false);

    draw({ ...SHORT, charts: [chart("CPU", 0)] });
    expect(drawn[0]!.showLegend).toBe(false);

    draw({ ...SHORT, charts: [chart("CPU", 2)] });
    expect(drawn[0]!.showLegend).toBe(true);
  });

  test("a chart with a legend of its own under it never gets a second", () => {
    for (const size of [ROOMY, SHORT, VERY_SHORT]) {
      cleanup();
      draw({
        ...size,
        charts: [
          chart("CPU", 3, {
            seriesControls: <div data-testid="series-controls" />,
          }),
        ],
      });

      expect(drawn[0]!.showLegend).toBe(false);
      expect(screen.getByTestId("series-controls")).toBeInTheDocument();
    }
  });
});

describe("a narrow chart", () => {
  // A chart over time that a drag zooms.
  function zoomable(): Chart {
    return chart("system.cpu.utilization", 1, {
      props: {
        data: [],
        xAxis: { options: { type: XAxisType.Time } },
        onTimeRangeSelect: jest.fn(),
      } as unknown as Chart["props"],
    });
  }

  test("leaves its title's line to the title: a hint of the zoom has no room beside it", () => {
    draw({ ...NARROW, charts: [zoomable()] });
    expect(screen.queryByTestId(TIME_RANGE_ZOOM_HINT_TEST_ID)).toBeNull();
    expect(screen.getByTestId(CHART_TITLE_ROW_TEST_ID)).toHaveTextContent(
      /^system\.cpu\.utilization$/,
    );

    for (const size of [ROOMY, SHORT, {}]) {
      cleanup();
      draw({ ...size, charts: [zoomable()] });
      expect(
        screen.getByTestId(TIME_RANGE_ZOOM_HINT_TEST_ID),
      ).toBeInTheDocument();
    }
  });
});

describe("a very short chart", () => {
  test("does not repeat the title its widget says right above it", () => {
    draw({ ...VERY_SHORT, isTitledByHost: true, charts: [chart("CPU")] });

    expect(screen.queryByTestId(CHART_TITLE_ROW_TEST_ID)).toBeNull();
    expect(screen.queryByText("What CPU says")).toBeNull();
    expect(screen.getByTestId("line-chart")).toBeInTheDocument();
  });

  test("keeps it, on one line without its description, where the widget says none", () => {
    draw({ ...VERY_SHORT, charts: [chart("CPU")] });

    expect(screen.getByTestId(CHART_TITLE_ROW_TEST_ID)).toHaveTextContent(
      "CPU",
    );
    expect(screen.queryByText("What CPU says")).toBeNull();
  });

  test("two charts in one widget keep their names, or nobody could tell them apart", () => {
    draw({
      ...VERY_SHORT,
      isTitledByHost: true,
      charts: [chart("CPU"), chart("Memory")],
    });

    expect(
      screen
        .getAllByTestId(CHART_TITLE_ROW_TEST_ID)
        .map((row: HTMLElement): string => {
          return row.textContent || "";
        }),
    ).toEqual(["CPU", "Memory"]);
  });

  test("a title is left out only where the chart is very short", () => {
    draw({ ...SHORT, isTitledByHost: true, charts: [chart("CPU")] });

    expect(screen.getByTestId(CHART_TITLE_ROW_TEST_ID)).toBeInTheDocument();
  });
});

describe("charts in cards of their own", () => {
  test("never lose anything to their host's size: the card grows", () => {
    draw({ ...VERY_SHORT, hideCard: false, charts: [chart("CPU")] });

    expect(screen.getByTestId(CHART_TITLE_ROW_TEST_ID).className).toBe(
      CHART_TITLE_ROW_CLASS_NAME,
    );
    expect(drawn).toEqual([{ showLegend: true, room: ROOMY_CHART }]);
  });
});
