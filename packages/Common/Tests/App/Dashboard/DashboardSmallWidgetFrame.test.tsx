import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";

/*
 * WHAT IS DRAWN AROUND A SMALL WIDGET WHILE ITS BOARD IS EDITED (issue
 * #22008).
 *
 * A widget is dragged by the bar over it, which says what it is and holds
 * the buttons that edit, duplicate and delete it. The bar of a widget one
 * column wide - a number can be - is 59 pixels on a laptop: the three
 * buttons are wider than that, and covered the place it is dragged from,
 * with Delete nearest to the pointer. And the badge that names a selected
 * widget's kind lay over what a widget two rows tall shows.
 */

const roomSeen: Array<unknown> = [];

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardValueComponent",
  () => {
    const widgetRoom: any = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetRoom",
    );
    const reactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;

    return {
      __esModule: true,
      default: (): React.ReactElement => {
        roomSeen.push(widgetRoom.useDashboardWidgetRoom());
        return reactModule.createElement("div", {
          "data-testid": "value-widget-stub",
        });
      },
    };
  },
);

import DashboardBaseComponentElement, {
  WIDGET_DELETE_BUTTON_TEST_ID,
  WIDGET_DRAG_BAR_TEST_ID,
  WIDGET_DUPLICATE_BUTTON_TEST_ID,
  WIDGET_EDIT_BUTTON_TEST_ID,
  WIDGET_TYPE_BADGE_TEST_ID,
  preloadDashboardWidgets,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import { getWidgetTypeBadgeText } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/WidgetCatalog";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";
import {
  getValueContentBox,
  ValueContentBox,
} from "../../../Utils/Dashboard/ValueWidgetLayout";
import getJestMockFunction, { MockFunction } from "../../MockType";

const noop: () => void = (): void => {
  // Not what this suite reads.
};

// On a laptop, beside the side menu.
const ONE_CELL: Size = { widthInPx: 59, heightInPx: 70 };
const TWO_BY_ONE: Size = { widthInPx: 129, heightInPx: 70 };
const THREE_BY_TWO: Size = { widthInPx: 199, heightInPx: 150 };
const SIX_BY_THREE: Size = { widthInPx: 408, heightInPx: 230 };

interface Size {
  widthInPx: number;
  heightInPx: number;
}

const openSettings: MockFunction = getJestMockFunction();

function draw(
  size: Size,
  options: {
    type?: DashboardComponentType;
    args?: Record<string, unknown>;
    isEditMode?: boolean;
    isSelected?: boolean;
  } = {},
): void {
  const widget: DashboardBaseComponent = {
    _type: ObjectType.DashboardComponent,
    componentId: new ObjectID("c0000000-0000-4000-8000-000000022008"),
    componentType: options.type ?? DashboardComponentType.Value,
    topInDashboardUnits: 0,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 1,
    heightInDashboardUnits: 1,
    minWidthInDashboardUnits: 1,
    minHeightInDashboardUnits: 1,
    arguments: options.args ?? { title: "Request rate" },
  };

  render(
    <DashboardBaseComponentElement
      key="widget"
      componentId={widget.componentId}
      isEditMode={options.isEditMode ?? true}
      isSelected={options.isSelected ?? true}
      onComponentUpdate={noop}
      totalCurrentDashboardWidthInPx={947}
      dashboardCanvasTopInPx={0}
      dashboardCanvasLeftInPx={0}
      dashboardCanvasWidthInPx={947}
      dashboardCanvasHeightInPx={800}
      dashboardComponentWidthInPx={size.widthInPx}
      dashboardComponentHeightInPx={size.heightInPx}
      dashboardViewConfig={{
        _type: ObjectType.DashboardViewConfig,
        components: [widget],
        heightInDashboardUnits: 60,
      }}
      dashboardStartAndEndDate={{ range: TimeRange.PAST_ONE_HOUR }}
      metricTypes={[]}
      onClick={openSettings}
      onDuplicateWidgetClick={noop}
      onDeleteWidgetClick={noop}
      getWidgetTypeText={getWidgetTypeBadgeText}
      dndActiveMode={null}
      isAnyGestureActive={false}
      onMovePointerDown={noop}
      onResizePointerDown={noop}
      refreshTick={0}
    />,
  );
}

const bar: () => HTMLElement = (): HTMLElement => {
  return screen.getByTestId(WIDGET_DRAG_BAR_TEST_ID);
};

beforeAll(async () => {
  await preloadDashboardWidgets([
    DashboardComponentType.Value,
    DashboardComponentType.Text,
    DashboardComponentType.Clock,
  ]);
});

afterEach(() => {
  cleanup();
  openSettings.mockClear();
});

describe("the bar a widget is dragged by", () => {
  test("one column wide, it keeps the one button that opens the settings, which delete and duplicate too", () => {
    draw(ONE_CELL);

    expect(screen.queryByTestId(WIDGET_DELETE_BUTTON_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(WIDGET_DUPLICATE_BUTTON_TEST_ID)).toBeNull();

    fireEvent.click(screen.getByTestId(WIDGET_EDIT_BUTTON_TEST_ID));
    expect(openSettings).toHaveBeenCalledTimes(1);
  });

  test("two columns wide, it has all three", () => {
    draw(TWO_BY_ONE);

    for (const button of [
      WIDGET_DELETE_BUTTON_TEST_ID,
      WIDGET_DUPLICATE_BUTTON_TEST_ID,
      WIDGET_EDIT_BUTTON_TEST_ID,
    ]) {
      expect(screen.getByTestId(button)).toBeInTheDocument();
    }
  });

  test("it says no name it could only show the first letter of", () => {
    draw(ONE_CELL, { isSelected: false });
    expect(bar().textContent).toBe("");

    cleanup();
    draw(TWO_BY_ONE, { isSelected: false });
    expect(bar()).toHaveTextContent("Request rate");
  });

  test("with its three buttons out, a name with no room left beside them gives way", () => {
    draw(TWO_BY_ONE, { isSelected: true });
    expect(bar().textContent).toBe("");

    cleanup();
    draw(SIX_BY_THREE, { isSelected: true });
    expect(bar().textContent).not.toBe("");
  });

  test("a clock one row high says its place there: it has no line for it under the bar", () => {
    draw(
      { widthInPx: 199, heightInPx: 70 },
      {
        type: DashboardComponentType.Clock,
        args: { timezone: "Europe/Berlin", label: "Head office" },
        isSelected: false,
      },
    );
    expect(bar()).toHaveTextContent("Head office");

    cleanup();
    draw(
      { widthInPx: 199, heightInPx: 70 },
      {
        type: DashboardComponentType.Clock,
        args: { timezone: "Europe/Berlin" },
        isSelected: false,
      },
    );
    expect(bar()).toHaveTextContent("Berlin");

    cleanup();
    // With room for its lines, the bar names the kind, as every widget's does.
    draw(THREE_BY_TWO, {
      type: DashboardComponentType.Clock,
      args: { timezone: "Europe/Berlin", label: "Head office" },
      isSelected: false,
    });
    expect(bar()).toHaveTextContent("Clock");
  });
});

/*
 * The room inside the card. A number on a tile one column wide had 12 pixels
 * of padding at each side of it, more than half of a 38px tile, and was cut:
 * "54.9" said "5..." (issue #22194). The sides get less there, for the card
 * and for the layout that sizes the number (ValueWidgetLayout) alike.
 */
describe("the padding between the card and what it holds", () => {
  const NARROWEST_COLUMN: Size = { widthInPx: 38.33, heightInPx: 70 };

  // [top, right, bottom, left], as the box around the widget has them.
  function paddingOf(
    size: Size,
    options: { type?: DashboardComponentType; isEditMode: boolean },
  ): Array<number> {
    draw(size, {
      ...options,
      args:
        options.type === DashboardComponentType.Text
          ? { text: "Checkout", isMarkdown: true }
          : { title: "Request rate" },
      isSelected: false,
    });

    const box: HTMLElement = Array.from(
      document.querySelectorAll<HTMLElement>("div.w-full.h-full"),
    ).find((element: HTMLElement): boolean => {
      return element.style.padding !== "";
    })!;
    const sides: Array<number> = [
      box.style.paddingTop,
      box.style.paddingRight,
      box.style.paddingBottom,
      box.style.paddingLeft,
    ].map(parseFloat);

    cleanup();

    return sides;
  }

  test("a number one column wide keeps two pixels at its sides, and the rest above and below", () => {
    expect(paddingOf(NARROWEST_COLUMN, { isEditMode: false })).toEqual([
      12, 2, 12, 2,
    ]);
    expect(paddingOf(NARROWEST_COLUMN, { isEditMode: true })).toEqual([
      28, 2, 12, 2,
    ]);
  });

  test("the layout sizes the number to the very box the card leaves it", () => {
    for (const isEditMode of [false, true]) {
      for (const size of [NARROWEST_COLUMN, ONE_CELL, TWO_BY_ONE]) {
        const [top, right, bottom, left]: Array<number> = paddingOf(size, {
          isEditMode,
        });
        const box: ValueContentBox = getValueContentBox({
          ...size,
          isEditMode,
        });

        // A border of one pixel on each side of the card.
        expect(box.widthInPx).toBeCloseTo(
          size.widthInPx - 2 - left! - right!,
          6,
        );
        expect(box.heightInPx).toBeCloseTo(
          size.heightInPx - 2 - top! - bottom!,
          6,
        );
      }
    }
  });

  test("a wider number, and any other widget, keeps all of it", () => {
    for (const isEditMode of [false, true]) {
      const whole: Array<number> = [isEditMode ? 28 : 12, 12, 12, 12];

      expect(paddingOf(THREE_BY_TWO, { isEditMode })).toEqual(whole);
      expect(
        paddingOf(ONE_CELL, { type: DashboardComponentType.Text, isEditMode }),
      ).toEqual(whole);
    }
  });
});

describe("the badge that names a selected widget's kind", () => {
  test("stays off a widget under three rows: it covered what it shows, and the bar says the kind", () => {
    draw(THREE_BY_TWO);
    expect(screen.queryByTestId(WIDGET_TYPE_BADGE_TEST_ID)).toBeNull();

    cleanup();
    draw(SIX_BY_THREE);
    expect(screen.getByTestId(WIDGET_TYPE_BADGE_TEST_ID)).toHaveTextContent(
      "Value",
    );
  });
});

describe("the room the frame tells its widget it has", () => {
  test("follows the box it is drawn in, while viewing and while editing", () => {
    for (const isEditMode of [false, true]) {
      roomSeen.length = 0;
      draw(THREE_BY_TWO, { isEditMode });
      expect(roomSeen[roomSeen.length - 1]).toEqual({
        isShort: true,
        isNarrow: true,
        isVeryNarrow: true,
      });
      cleanup();

      draw(SIX_BY_THREE, { isEditMode });
      expect(roomSeen[roomSeen.length - 1]).toEqual({
        isShort: false,
        isNarrow: false,
        isVeryNarrow: false,
      });
      cleanup();
    }
  });
});
