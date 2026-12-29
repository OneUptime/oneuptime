import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import React, { ReactElement } from "react";
import DashboardChartLegend, {
  DASHBOARD_CHART_LEGEND_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardChartLegend";
import DashboardChartTitle from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardChartTitle";
import DashboardMetricChartHeading from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardMetricChartHeading";
import DashboardTableHeader, {
  DASHBOARD_TABLE_CONTROLS_TEST_ID,
  DASHBOARD_TABLE_HEADER_TEST_ID,
  DASHBOARD_TABLE_TITLE_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardTableHeader";
import {
  DashboardTableRoom,
  getDashboardTableRoom,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardTableRoom";
import DashboardWidgetHeader from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetHeader";
import {
  DashboardWidgetRoom,
  DashboardWidgetRoomProvider,
  NARROW_WIDGET_WIDTH_IN_PX,
  SHORT_WIDGET_HEIGHT_IN_PX,
  VERY_NARROW_WIDGET_WIDTH_IN_PX,
  getDashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetRoom";
import DashboardWidgetZoomHint from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetZoomHint";
import { DashboardWidgetTimeRangeZoomHandlers } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/DashboardWidgetTimeRangeZoom";
import DashboardBoardLayoutUtil, {
  DashboardBoardLayout,
} from "../../../Utils/Dashboard/DashboardBoardLayout";
import { LEGEND_LINE_CLASS_NAME } from "../../../UI/Components/Charts/ChartGroup/ChartRoom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * WHAT A SMALL WIDGET SAYS ABOVE ITS ROWS OR ITS PLOT (issue #22008).
 *
 * A widget can be made as small as what it draws can still be read, two rows
 * tall and three columns wide for a list or a chart: 199 by 150 pixels on a
 * laptop. Every line its title, its description, its legend and its controls
 * take is a row or a third of the plot, so the parts widgets share give
 * those lines back, and lose no word for it: what is cut or left out is
 * under the pointer.
 */

interface Size {
  widthInPx: number;
  heightInPx: number;
}

/*
 * A list as it is added, on a laptop. Then the ways to be small: two rows
 * tall, four columns wide (a table could always be that), three columns wide,
 * and the smallest a list can be made.
 */
const ROOMY: Size = { widthInPx: 408, heightInPx: 230 };
const SHORT: Size = { widthInPx: 408, heightInPx: 150 };
const NARROW: Size = { widthInPx: 273, heightInPx: 310 };
const VERY_NARROW: Size = { widthInPx: 199, heightInPx: 390 };
const SMALLEST: Size = { widthInPx: 199, heightInPx: 150 };

const LONG_TITLE: string =
  "Checkout API pods of the production cluster in Frankfurt";

function draw(size: Size, element: ReactElement): HTMLElement {
  return render(
    <DashboardWidgetRoomProvider {...size}>
      {element}
    </DashboardWidgetRoomProvider>,
  ).container;
}

afterEach(() => {
  cleanup();
});

describe("how much room a widget has", () => {
  test("a widget is short under three of a laptop's rows, narrow under five of its columns, and very narrow under four", () => {
    expect(getDashboardWidgetRoom(ROOMY)).toEqual({
      isShort: false,
      isNarrow: false,
      isVeryNarrow: false,
    });
    expect(getDashboardWidgetRoom(SHORT)).toEqual({
      isShort: true,
      isNarrow: false,
      isVeryNarrow: false,
    });
    expect(getDashboardWidgetRoom(NARROW)).toEqual({
      isShort: false,
      isNarrow: true,
      isVeryNarrow: false,
    });
    expect(getDashboardWidgetRoom(VERY_NARROW)).toEqual({
      isShort: false,
      isNarrow: true,
      isVeryNarrow: true,
    });
    expect(getDashboardWidgetRoom(SMALLEST)).toEqual({
      isShort: true,
      isNarrow: true,
      isVeryNarrow: true,
    });
  });

  /*
   * The sizes the old minimums allowed, six columns by three rows for a list
   * or a chart and four by three for a table, are drawn as they were on the
   * narrowest board that shows a grid beside the side menu: 1280 pixels.
   */
  test("every list, chart and table that could be made before has the room it had", () => {
    const board: DashboardBoardLayout = DashboardBoardLayoutUtil.getLayout({
      boardWidthInPx: 947,
      isEditMode: false,
    });
    const sizeOf: (columns: number, rows: number) => Size = (
      columns: number,
      rows: number,
    ): Size => {
      const box: { width: number; height: number } =
        DashboardBoardLayoutUtil.getGridBox(
          {
            id: "widget",
            left: 0,
            top: 0,
            width: columns,
            height: rows,
            minWidth: 1,
            minHeight: 1,
          },
          board,
        );

      return { widthInPx: box.width, heightInPx: box.height };
    };

    expect(getDashboardWidgetRoom(sizeOf(6, 3))).toEqual({
      isShort: false,
      isNarrow: false,
      isVeryNarrow: false,
    });
    expect(getDashboardWidgetRoom(sizeOf(4, 3))).toEqual({
      isShort: false,
      isNarrow: true,
      isVeryNarrow: false,
    });
    expect(getDashboardWidgetRoom(sizeOf(3, 2))).toEqual({
      isShort: true,
      isNarrow: true,
      isVeryNarrow: true,
    });
  });

  test("a widget outside a board has room", () => {
    const rooms: Array<DashboardWidgetRoom> = [];
    const Reader: () => ReactElement = (): ReactElement => {
      rooms.push(useDashboardWidgetRoom());
      return <></>;
    };

    render(<Reader />);
    expect(rooms).toEqual([
      { isShort: false, isNarrow: false, isVeryNarrow: false },
    ]);
  });

  test("what a widget draws is told of it only when its room turns, not at every pixel of a resize", () => {
    const drawn: MockFunction = getJestMockFunction();
    const Reader: () => ReactElement = (): ReactElement => {
      drawn(useDashboardWidgetRoom());
      return <></>;
    };
    const MemoizedReader: React.FunctionComponent = React.memo(Reader);
    const reader: ReactElement = <MemoizedReader />;
    const at: (widthInPx: number, heightInPx: number) => ReactElement = (
      widthInPx: number,
      heightInPx: number,
    ): ReactElement => {
      return (
        <DashboardWidgetRoomProvider
          widthInPx={widthInPx}
          heightInPx={heightInPx}
        >
          {reader}
        </DashboardWidgetRoomProvider>
      );
    };

    const { rerender } = render(at(NARROW_WIDGET_WIDTH_IN_PX + 100, 400));

    for (let width: number = 100; width >= 0; width -= 20) {
      rerender(at(NARROW_WIDGET_WIDTH_IN_PX + width, 400));
    }

    expect(drawn).toHaveBeenCalledTimes(1);

    rerender(at(NARROW_WIDGET_WIDTH_IN_PX - 1, 400));
    expect(drawn).toHaveBeenCalledTimes(2);
    expect(drawn).toHaveBeenLastCalledWith({
      isShort: false,
      isNarrow: true,
      isVeryNarrow: false,
    });

    rerender(at(VERY_NARROW_WIDGET_WIDTH_IN_PX - 1, 400));
    expect(drawn).toHaveBeenCalledTimes(3);
    expect(drawn).toHaveBeenLastCalledWith({
      isShort: false,
      isNarrow: true,
      isVeryNarrow: true,
    });

    rerender(
      at(VERY_NARROW_WIDGET_WIDTH_IN_PX - 1, SHORT_WIDGET_HEIGHT_IN_PX - 1),
    );
    expect(drawn).toHaveBeenCalledTimes(4);
    expect(drawn).toHaveBeenLastCalledWith({
      isShort: true,
      isNarrow: true,
      isVeryNarrow: true,
    });
  });
});

describe("the line above a list, a log stream or a map", () => {
  function header(): ReactElement {
    return (
      <DashboardWidgetHeader
        title={LONG_TITLE}
        summary="12 pods"
        narrowSummary="12"
        summaryTestId="summary"
      />
    );
  }

  test("a list with room wraps its title, as it did", () => {
    draw(ROOMY, header());

    const title: HTMLElement = screen.getByText(LONG_TITLE);

    expect(title).not.toHaveClass("truncate");
    expect(title.className).not.toContain("line-clamp");
    expect(title).not.toHaveAttribute("title");
    expect(screen.getByTestId("summary")).toHaveTextContent("12 pods");
    expect(screen.getByTestId("summary")).not.toHaveAttribute("title");
  });

  test("a short one keeps it to one line, whole under the pointer", () => {
    draw(SHORT, header());

    const title: HTMLElement = screen.getByText(LONG_TITLE);

    expect(title).toHaveClass("truncate", "min-w-0");
    expect(title).toHaveAttribute("title", LONG_TITLE);
    expect(screen.getByTestId("summary")).toHaveTextContent("12 pods");
  });

  test("a narrow one keeps it to two lines, and its count to a number, the words under the pointer", () => {
    draw(NARROW, header());

    const title: HTMLElement = screen.getByText(LONG_TITLE);

    expect(title).toHaveClass("line-clamp-2");
    expect(title).not.toHaveClass("truncate");
    expect(title).toHaveAttribute("title", LONG_TITLE);
    expect(screen.getByTestId("summary").textContent).toBe("12");
    expect(screen.getByTestId("summary")).toHaveAttribute("title", "12 pods");
  });

  test("the count never breaks in two and is never the part that gives way", () => {
    for (const size of [ROOMY, SHORT, NARROW, SMALLEST]) {
      cleanup();
      draw(size, header());
      expect(screen.getByTestId("summary")).toHaveClass(
        "shrink-0",
        "whitespace-nowrap",
      );
    }
  });

  test("a widget with no shorter count says the one it has", () => {
    draw(
      SMALLEST,
      <DashboardWidgetHeader
        title={LONG_TITLE}
        summary="12 pods"
        summaryTestId="summary"
      />,
    );

    expect(screen.getByTestId("summary").textContent).toBe("12 pods");
    expect(screen.getByTestId("summary")).not.toHaveAttribute("title");
  });

  test("no count, no empty place for one", () => {
    draw(
      SMALLEST,
      <DashboardWidgetHeader title={LONG_TITLE} summaryTestId="summary" />,
    );

    expect(screen.queryByTestId("summary")).toBeNull();
  });
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetZoomHint",
  () => {
    return {
      __esModule: true,
      default: jest.fn((): ReactElement => {
        return <span data-testid="zoom-hint">Drag to zoom</span>;
      }),
    };
  },
);

const zoomHint: MockFunction =
  DashboardWidgetZoomHint as unknown as MockFunction;

describe("the title over a log chart, a trace chart or a flow of events", () => {
  const zoom: DashboardWidgetTimeRangeZoomHandlers = {
    onTimeRangeSelect: getJestMockFunction(),
    onTimeRangeReset: undefined,
  };

  function title(isChartShown: boolean = true): ReactElement {
    return (
      <DashboardChartTitle
        title={LONG_TITLE}
        zoom={zoom}
        isChartShown={isChartShown}
      />
    );
  }

  test("a chart with room wraps its title beside the zoom's hint", () => {
    draw(ROOMY, title());

    expect(screen.getByText(LONG_TITLE)).not.toHaveClass("truncate");
    expect(screen.getByTestId("zoom-hint")).toBeInTheDocument();
  });

  test("a short one keeps both on one line", () => {
    draw(SHORT, title());

    expect(screen.getByText(LONG_TITLE)).toHaveClass("truncate");
    expect(screen.getByText(LONG_TITLE)).toHaveAttribute("title", LONG_TITLE);
    expect(screen.getByTestId("zoom-hint")).toBeInTheDocument();
  });

  test("a narrow one gives its title the whole line", () => {
    draw(NARROW, title());

    expect(screen.getByText(LONG_TITLE)).toHaveClass("line-clamp-2");
    expect(screen.queryByTestId("zoom-hint")).toBeNull();
  });

  test("the hint knows whether there is a chart to drag over", () => {
    zoomHint.mockClear();
    draw(ROOMY, title(false));
    expect(
      (zoomHint.mock.calls[0]![0] as { isChartShown: boolean }).isChartShown,
    ).toBe(false);
  });

  test("a widget whose chart does not zoom names no gesture", () => {
    draw(ROOMY, <DashboardChartTitle title={LONG_TITLE} />);
    expect(screen.queryByTestId("zoom-hint")).toBeNull();
  });
});

describe("what each color of a log or a trace chart stands for", () => {
  function legend(): ReactElement {
    return (
      <DashboardChartLegend
        entries={[
          { key: "Error", label: "Error", color: "#ef4444" },
          { key: "Warning", label: "Warning", color: "#f59e0b" },
        ]}
      />
    );
  }

  test("wraps where there is room, and is one line that scrolls sideways in a short widget", () => {
    draw(ROOMY, legend());

    const lines: HTMLElement = screen.getByTestId(
      DASHBOARD_CHART_LEGEND_TEST_ID,
    );

    expect(lines).toHaveClass("flex-wrap");

    for (const entry of Array.from(lines.children)) {
      // A name longer than the widget is wide is cut at the line's end.
      expect(entry).toHaveClass("min-w-0", "max-w-full");
      expect(entry.lastElementChild).toHaveClass("truncate");
    }

    cleanup();
    draw(SHORT, legend());

    const line: HTMLElement = screen.getByTestId(
      DASHBOARD_CHART_LEGEND_TEST_ID,
    );

    expect(line).not.toHaveClass("flex-wrap");
    expect(line.className).toContain(LEGEND_LINE_CLASS_NAME);

    for (const entry of Array.from(line.children)) {
      // The line scrolls; no name is squeezed to a letter to fit it.
      expect(entry).toHaveClass("shrink-0");
    }
  });

  test("names every color either way", () => {
    for (const size of [ROOMY, SMALLEST]) {
      cleanup();
      draw(size, legend());

      const line: HTMLElement = screen.getByTestId(
        DASHBOARD_CHART_LEGEND_TEST_ID,
      );

      expect(within(line).getByText("Error")).toBeInTheDocument();
      expect(within(line).getByText("Warning")).toBeInTheDocument();
    }
  });
});

describe("the heading over a metric chart and a data source chart", () => {
  const description: string = "Requests a second, by service";

  test("a chart with room says its title and its description, a line each", () => {
    draw(
      ROOMY,
      <DashboardMetricChartHeading
        title={LONG_TITLE}
        description={description}
      />,
    );

    expect(screen.getByRole("heading", { name: LONG_TITLE })).toHaveAttribute(
      "title",
      LONG_TITLE,
    );
    expect(screen.getByText(description)).toBeInTheDocument();
  });

  test("a short one gives the description's line to the plot: it is under the pointer, with the title", () => {
    draw(
      SHORT,
      <DashboardMetricChartHeading
        title={LONG_TITLE}
        description={description}
      />,
    );

    expect(screen.queryByText(description)).toBeNull();
    expect(screen.getByRole("heading", { name: LONG_TITLE })).toHaveAttribute(
      "title",
      `${LONG_TITLE}\n${description}`,
    );
  });

  test("a description without a title is all the heading says, so it stays", () => {
    draw(SHORT, <DashboardMetricChartHeading description={description} />);

    expect(screen.getByText(description)).toBeInTheDocument();
  });

  test("the chart's own actions keep their place at the end of the line", () => {
    draw(
      SMALLEST,
      <DashboardMetricChartHeading
        title={LONG_TITLE}
        actions={<button type="button">Create a monitor</button>}
      />,
    );

    expect(
      screen.getByRole("button", { name: "Create a monitor" }),
    ).toBeInTheDocument();
  });

  test("nothing to say, no line", () => {
    expect(
      draw(SMALLEST, <DashboardMetricChartHeading />).childElementCount,
    ).toBe(0);
  });
});

describe("the header of a table", () => {
  function header(controls?: ReactElement | undefined): ReactElement {
    return (
      <DashboardTableHeader
        title={LONG_TITLE}
        description="Every pod, newest first"
        rowCount={<b>12 rows</b>}
        rowCountText="12 rows"
        rowCountNumber="12"
        controls={controls}
      />
    );
  }

  test("a table with room: the title, the description, and the count whole", () => {
    draw(ROOMY, header());

    expect(screen.getByText("Every pod, newest first")).toBeInTheDocument();
    expect(
      screen.getByTestId(DASHBOARD_TABLE_CONTROLS_TEST_ID),
    ).toHaveTextContent("12 rows");
    // With nothing beside the count there is nothing to wrap under the title.
    expect(screen.getByTestId(DASHBOARD_TABLE_HEADER_TEST_ID)).not.toHaveClass(
      "flex-wrap",
    );
  });

  test("its controls go under the title when both do not fit", () => {
    draw(ROOMY, header(<input aria-label="Search rows" />));

    expect(screen.getByTestId(DASHBOARD_TABLE_HEADER_TEST_ID)).toHaveClass(
      "flex-wrap",
    );
  });

  test("the smallest one: a line for the title and a number", () => {
    draw(SMALLEST, header(<input aria-label="Search rows" />));

    expect(screen.queryByText("Every pod, newest first")).toBeNull();
    expect(screen.getByRole("heading", { name: LONG_TITLE })).toHaveAttribute(
      "title",
      `${LONG_TITLE}\nEvery pod, newest first`,
    );
    expect(screen.getByTestId(DASHBOARD_TABLE_HEADER_TEST_ID)).not.toHaveClass(
      "flex-wrap",
    );
    expect(
      screen.getByTestId(DASHBOARD_TABLE_CONTROLS_TEST_ID).textContent,
    ).toBe("12");
    expect(screen.getByText("12")).toHaveAttribute("title", "12 rows");
  });

  test("a table with no title keeps the line for its count alone", () => {
    draw(
      SMALLEST,
      <DashboardTableHeader
        rowCount="12 rows"
        rowCountText="12 rows"
        rowCountNumber="12"
      />,
    );

    expect(
      screen.getByTestId(DASHBOARD_TABLE_TITLE_TEST_ID),
    ).toBeEmptyDOMElement();
    expect(
      screen.getByTestId(DASHBOARD_TABLE_CONTROLS_TEST_ID).textContent,
    ).toBe("12");
  });
});

describe("the rows of a list or a table", () => {
  const roomOf: (size: Size) => DashboardTableRoom = (
    size: Size,
  ): DashboardTableRoom => {
    return getDashboardTableRoom(getDashboardWidgetRoom(size));
  };

  test("are drawn as they were where there is room", () => {
    expect(roomOf(ROOMY)).toEqual({
      tableClassName: "",
      headerPaddingClassName: undefined,
    });
  });

  test("stand closer together in a short widget, under names of one line", () => {
    for (const size of [SHORT, SMALLEST]) {
      expect(roomOf(size)).toEqual({
        tableClassName:
          "[&_th]:whitespace-nowrap [&_td]:py-1 [&_th]:text-[10px] [&_th]:tracking-normal",
        headerPaddingClassName: "px-3 py-1",
      });
    }
  });

  /*
   * A table four columns wide could always be made. Its long names wrap, so
   * that it fits its widget: on one line they had it scroll sideways.
   */
  test("are drawn as they were in a narrow widget with height to spare", () => {
    expect(roomOf(NARROW)).toEqual(roomOf(ROOMY));
  });

  test("a very narrow widget sets the names smaller, so what they name decides a column's width, and lets them wrap", () => {
    expect(roomOf(VERY_NARROW)).toEqual({
      tableClassName: "[&_th]:text-[10px] [&_th]:tracking-normal",
      headerPaddingClassName: undefined,
    });
  });

  /*
   * A column's sort arrow hangs in the 12 pixels beside its name, so a
   * narrower padding would draw it over the next column's.
   */
  test("a name's button keeps the width of its padding, where its sort arrow hangs", () => {
    for (const size of [SHORT, SMALLEST]) {
      expect(roomOf(size).headerPaddingClassName).toContain("px-3");
    }
  });
});
