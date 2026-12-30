import {
  getValueContentBox,
  getValueTileSidePaddingInPx,
  getValueWidgetLayout,
  getValueWidthInFontUnits,
  getWordsWidthInFontUnits,
  hasRoomForNumber,
  MAX_VALUE_FONT_SIZE_IN_PX,
  MIN_NARROW_VALUE_FONT_SIZE_IN_PX,
  MIN_VALUE_BESIDE_WORDS_FONT_SIZE_IN_PX,
  MIN_VALUE_FONT_SIZE_IN_PX,
  ValueContentBox,
  ValueWidgetLayout,
  ValueWidgetStackMode,
  VALUE_LINE_HEIGHT_RATIO,
  VALUE_UNIT_FONT_SCALE,
} from "../../../Utils/Dashboard/ValueWidgetLayout";

/*
 * The chrome DashboardBaseComponent puts around every widget: a 1px card
 * border plus 12px of padding (28px at the top while editing, for the drag
 * handle it overlays). The canvas hands the widget its OUTER tile size, so the
 * sizer has to subtract this before doing anything else.
 *
 * Re-declared here on purpose rather than imported. If someone drops the
 * subtraction from the sizer, these tests have to FAIL — importing the
 * constants would let the goalposts move along with the code.
 */
const CHROME_HORIZONTAL_IN_PX: number = 26;
const CHROME_VERTICAL_IN_PX: number = 26;
const CHROME_VERTICAL_EDIT_MODE_IN_PX: number = 42;

/** Breathing room the sizer keeps inside the content box. */
const HORIZONTAL_PADDING_IN_PX: number = 8;

/** Float slack, so exact-fit cases are not lost to binary rounding. */
const EPSILON: number = 0.001;

interface LayoutInput {
  widthInPx: number;
  heightInPx: number;
  isEditMode?: boolean | undefined;
  hasTitle: boolean;
  hasTrend: boolean;
  hasSparklineData: boolean;
  valueText: string;
  unitText: string;
  isWords?: boolean | undefined;
}

type MakeInputFunction = (overrides?: Partial<LayoutInput>) => LayoutInput;

const makeInput: MakeInputFunction = (
  overrides?: Partial<LayoutInput>,
): LayoutInput => {
  return {
    widthInPx: 340,
    heightInPx: 200,
    hasTitle: true,
    hasTrend: true,
    hasSparklineData: true,
    valueText: "23.5",
    unitText: "°C",
    ...overrides,
  };
};

/**
 * The height the widget actually occupies — the same stack the renderer
 * builds, summed from the row heights the sizer RETURNED. Recomputing it this
 * way (rather than restating the sizer's own arithmetic) is what makes the fit
 * assertion meaningful: it checks the contract with the renderer, not the
 * sizer's internal consistency with itself.
 */
type RenderedStackHeightFunction = (layout: ValueWidgetLayout) => number;

const renderedStackHeightInPx: RenderedStackHeightFunction = (
  layout: ValueWidgetLayout,
): number => {
  if (layout.stackMode === ValueWidgetStackMode.Compact) {
    return layout.headerRowHeightInPx + layout.valueRowHeightInPx;
  }

  return (
    (layout.showTitle ? layout.titleRowHeightInPx : 0) +
    layout.valueRowHeightInPx +
    (layout.showStatusRow ? layout.statusRowHeightInPx : 0) +
    (layout.showSparkline ? layout.sparklineRowHeightInPx : 0)
  );
};

/**
 * The px dimensions the canvas hands a widget of `w` x `h` dashboard units on
 * a dashboard `totalWidthInPx` wide. Mirrors Canvas/Index.tsx: rows use the
 * grid's absolute `gridAutoRows` unit, columns are `1fr` inside the canvas
 * inset, and both add the 10px gap for every unit after the first.
 */
type TilePxFunction = (
  widthInUnits: number,
  heightInUnits: number,
  totalWidthInPx: number,
) => { widthInPx: number; heightInPx: number };

const tilePx: TilePxFunction = (
  widthInUnits: number,
  heightInUnits: number,
  totalWidthInPx: number,
): { widthInPx: number; heightInPx: number } => {
  const gapInPx: number = 10;
  const rowUnitInPx: number = (totalWidthInPx - 110) / 12;
  const columnUnitInPx: number = (totalWidthInPx - 160) / 12;

  return {
    widthInPx: columnUnitInPx * widthInUnits + gapInPx * (widthInUnits - 1),
    heightInPx: rowUnitInPx * heightInUnits + gapInPx * (heightInUnits - 1),
  };
};

/**
 * Every dashboard width worth sweeping. 1000 is the minimum the dashboard view
 * pins; 1310/1320 straddle the old `dashboardComponentHeightInPx > 100`
 * sparkline cliff, where a 40px change in browser width took the value box
 * from 34.9px to 9.2px.
 */
const DASHBOARD_WIDTHS_IN_PX: Array<number> = [
  1000, 1280, 1310, 1320, 1440, 1920, 2560,
];

describe("ValueWidgetLayout", () => {
  describe("getValueContentBox", () => {
    it("subtracts the card border and the widget padding", () => {
      const box: ValueContentBox = getValueContentBox({
        widthInPx: 300,
        heightInPx: 200,
      });

      expect(box.widthInPx).toBe(300 - CHROME_HORIZONTAL_IN_PX);
      expect(box.heightInPx).toBe(200 - CHROME_VERTICAL_IN_PX);
    });

    it("takes the taller edit-mode top padding off the height", () => {
      const box: ValueContentBox = getValueContentBox({
        widthInPx: 300,
        heightInPx: 200,
        isEditMode: true,
      });

      expect(box.widthInPx).toBe(300 - CHROME_HORIZONTAL_IN_PX);
      expect(box.heightInPx).toBe(200 - CHROME_VERTICAL_EDIT_MODE_IN_PX);
    });

    it("floors at zero rather than returning a negative box", () => {
      const box: ValueContentBox = getValueContentBox({
        widthInPx: 4,
        heightInPx: 4,
      });

      expect(box.widthInPx).toBe(0);
      expect(box.heightInPx).toBe(0);
    });

    /*
     * A tile one column wide, beside the side menu: 38px in a 1024px window,
     * 60 in a 1280px one. 26 of them were its frame (issue #22194).
     */
    it("leaves a narrower tile less at its sides, and as much above and below", () => {
      expect(getValueTileSidePaddingInPx(300)).toBe(12);
      expect(getValueTileSidePaddingInPx(120)).toBe(12);
      expect(getValueTileSidePaddingInPx(80)).toBe(7);
      expect(getValueTileSidePaddingInPx(40)).toBe(2);
      expect(getValueTileSidePaddingInPx(38)).toBe(2);
      expect(getValueTileSidePaddingInPx(0)).toBe(2);

      for (const isEditMode of [false, true]) {
        expect(
          getValueContentBox({ widthInPx: 38, heightInPx: 70, isEditMode }),
        ).toEqual({
          widthInPx: 38 - 2 - 2 * 2,
          heightInPx:
            70 -
            (isEditMode
              ? CHROME_VERTICAL_EDIT_MODE_IN_PX
              : CHROME_VERTICAL_IN_PX),
        });
      }
    });

    it("never takes more of a wider tile: dragged wider, the number only gains room", () => {
      let previousInPx: number = 0;

      for (let widthInPx: number = 0; widthInPx <= 200; widthInPx++) {
        const box: ValueContentBox = getValueContentBox({
          widthInPx,
          heightInPx: 70,
        });

        expect(box.widthInPx).toBeGreaterThanOrEqual(previousInPx);
        previousInPx = box.widthInPx;
      }
    });
  });

  describe("getValueWidthInFontUnits", () => {
    it("counts the unit at its reduced size, plus its leading space", () => {
      const withoutUnit: number = getValueWidthInFontUnits({
        valueText: "23.5",
        unitText: "",
      });
      const withUnit: number = getValueWidthInFontUnits({
        valueText: "23.5",
        unitText: "°C",
      });

      expect(withUnit).toBeGreaterThan(withoutUnit);
      // 3 characters (" °C") at the unit scale, not the full value scale.
      expect(withUnit - withoutUnit).toBeLessThan(3 * VALUE_UNIT_FONT_SCALE);
    });

    it("grows with the number of characters", () => {
      expect(
        getValueWidthInFontUnits({ valueText: "1", unitText: "" }),
      ).toBeLessThan(
        getValueWidthInFontUnits({ valueText: "123456", unitText: "" }),
      );
    });

    it("is zero for an empty value with no unit", () => {
      expect(getValueWidthInFontUnits({ valueText: "", unitText: "" })).toBe(0);
    });
  });

  describe("the vertical stack always fits the content box", () => {
    /*
     * The regression test for the reported bug. At the shipped 3x1 default the
     * old widget needed 115px of content inside an 84.8px box, and because the
     * value div was the only shrinkable flex item (Tailwind's `truncate` sets
     * overflow:hidden, which zeroes a flex item's automatic minimum size) the
     * entire 30px deficit landed on the big number — 44.6px of line box
     * squeezed into 14.6px, or 0px in edit mode.
     */
    it("holds for every grid size, edit state and row combination", () => {
      let casesChecked: number = 0;

      for (const totalWidthInPx of DASHBOARD_WIDTHS_IN_PX) {
        for (let widthInUnits: number = 1; widthInUnits <= 12; widthInUnits++) {
          for (
            let heightInUnits: number = 1;
            heightInUnits <= 4;
            heightInUnits++
          ) {
            for (const isEditMode of [false, true]) {
              for (const hasTitle of [false, true]) {
                for (const hasTrend of [false, true]) {
                  for (const hasSparklineData of [false, true]) {
                    const tile: { widthInPx: number; heightInPx: number } =
                      tilePx(widthInUnits, heightInUnits, totalWidthInPx);

                    const layout: ValueWidgetLayout = getValueWidgetLayout({
                      widthInPx: tile.widthInPx,
                      heightInPx: tile.heightInPx,
                      isEditMode: isEditMode,
                      hasTitle: hasTitle,
                      hasTrend: hasTrend,
                      hasSparklineData: hasSparklineData,
                      valueText: "23.5",
                      unitText: "°C",
                    });

                    expect(renderedStackHeightInPx(layout)).toBeLessThanOrEqual(
                      layout.contentHeightInPx + EPSILON,
                    );

                    casesChecked = casesChecked + 1;
                  }
                }
              }
            }
          }
        }
      }

      // Guard against the loops being silently gutted by a future edit.
      expect(casesChecked).toBe(
        DASHBOARD_WIDTHS_IN_PX.length * 12 * 4 * 2 * 2 * 2 * 2,
      );
    });

    it("holds for long formatted values and long unit symbols", () => {
      const valueTexts: Array<string> = [
        "0",
        "23.5",
        "100",
        "1.23K",
        "119.25B",
        "-1234.56",
        "0.000012",
      ];
      const unitTexts: Array<string> = ["", "%", "°C", "µs", "MB/s", "ug/m3"];

      for (const totalWidthInPx of DASHBOARD_WIDTHS_IN_PX) {
        for (const valueText of valueTexts) {
          for (const unitText of unitTexts) {
            for (const heightInUnits of [1, 2, 3]) {
              const tile: { widthInPx: number; heightInPx: number } = tilePx(
                3,
                heightInUnits,
                totalWidthInPx,
              );

              const layout: ValueWidgetLayout = getValueWidgetLayout({
                widthInPx: tile.widthInPx,
                heightInPx: tile.heightInPx,
                hasTitle: true,
                hasTrend: true,
                hasSparklineData: true,
                valueText: valueText,
                unitText: unitText,
              });

              expect(renderedStackHeightInPx(layout)).toBeLessThanOrEqual(
                layout.contentHeightInPx + EPSILON,
              );
            }
          }
        }
      }
    });
  });

  describe("the value line always fits the content width", () => {
    /*
     * The horizontal half of the bug: the old font size derived from the tile
     * HEIGHT alone, so a narrow, tall widget could never be made to fit —
     * growing it grew the font just as fast as it grew the room. A 1x4 tile
     * rendered a 374px-wide line inside an 81px box, sliced 147px off EACH
     * side with no ellipsis.
     */
    it("holds across the whole grid sweep", () => {
      for (const totalWidthInPx of DASHBOARD_WIDTHS_IN_PX) {
        for (let widthInUnits: number = 1; widthInUnits <= 12; widthInUnits++) {
          for (
            let heightInUnits: number = 1;
            heightInUnits <= 4;
            heightInUnits++
          ) {
            for (const isEditMode of [false, true]) {
              const tile: { widthInPx: number; heightInPx: number } = tilePx(
                widthInUnits,
                heightInUnits,
                totalWidthInPx,
              );

              const layout: ValueWidgetLayout = getValueWidgetLayout({
                widthInPx: tile.widthInPx,
                heightInPx: tile.heightInPx,
                isEditMode: isEditMode,
                hasTitle: true,
                hasTrend: true,
                hasSparklineData: true,
                valueText: "23.5",
                unitText: "°C",
              });

              if (layout.valueFontSizeInPx <= MIN_VALUE_FONT_SIZE_IN_PX) {
                /*
                 * Legibility wins over fitting at the floor; the renderer
                 * truncates with an ellipsis and puts the full string on the
                 * element's `title` instead.
                 */
                continue;
              }

              const renderedWidthInPx: number =
                layout.valueFontSizeInPx *
                getValueWidthInFontUnits({
                  valueText: "23.5",
                  unitText: layout.showUnit ? "°C" : "",
                });

              expect(renderedWidthInPx).toBeLessThanOrEqual(
                layout.contentWidthInPx - HORIZONTAL_PADDING_IN_PX + EPSILON,
              );
            }
          }
        }
      }
    });

    it("shrinks the number on a narrow widget instead of overflowing it", () => {
      const narrow: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ widthInPx: 100, heightInPx: 400 }),
      );
      const wide: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ widthInPx: 600, heightInPx: 400 }),
      );

      expect(narrow.valueFontSizeInPx).toBeLessThan(wide.valueFontSizeInPx);
    });

    it("shrinks the number as the formatted value gets longer", () => {
      const short: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ valueText: "7", widthInPx: 240 }),
      );
      const long: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ valueText: "-1234567.89", widthInPx: 240 }),
      );

      expect(long.valueFontSizeInPx).toBeLessThan(short.valueFontSizeInPx);
    });
  });

  describe("the sparkline gate is continuous", () => {
    /*
     * The old gate was `dashboardComponentHeightInPx > 100`, which tested the
     * OUTER tile height and then added a row to a box 26-42px smaller than the
     * number it had just tested. Admitting the sparkline is now conditioned on
     * the value font ALREADY being at its ceiling, so crossing the gate cannot
     * shrink the number.
     */
    it("never shrinks the number as the widget gets taller, above the title gate", () => {
      let previousFontSizeInPx: number = -1;
      let previousShowSparkline: boolean = false;
      let sawGateCrossing: boolean = false;

      for (
        let contentHeightInPx: number = 100;
        contentHeightInPx <= 600;
        contentHeightInPx = contentHeightInPx + 0.5
      ) {
        const layout: ValueWidgetLayout = getValueWidgetLayout(
          makeInput({
            widthInPx: 340 + CHROME_HORIZONTAL_IN_PX,
            heightInPx: contentHeightInPx + CHROME_VERTICAL_IN_PX,
          }),
        );

        if (previousFontSizeInPx >= 0) {
          expect(layout.valueFontSizeInPx).toBeGreaterThanOrEqual(
            previousFontSizeInPx - EPSILON,
          );
        }
        if (layout.showSparkline && !previousShowSparkline) {
          sawGateCrossing = true;
          // The font is already pinned at its ceiling on both sides.
          expect(layout.valueFontSizeInPx).toBe(MAX_VALUE_FONT_SIZE_IN_PX);
          expect(previousFontSizeInPx).toBe(MAX_VALUE_FONT_SIZE_IN_PX);
        }

        previousFontSizeInPx = layout.valueFontSizeInPx;
        previousShowSparkline = layout.showSparkline;
      }

      expect(sawGateCrossing).toBe(true);
    });

    it("never turns the sparkline back off as the widget grows", () => {
      let previousShowSparkline: boolean = false;

      for (
        let contentHeightInPx: number = 0;
        contentHeightInPx <= 600;
        contentHeightInPx = contentHeightInPx + 1
      ) {
        const layout: ValueWidgetLayout = getValueWidgetLayout(
          makeInput({
            widthInPx: 340 + CHROME_HORIZONTAL_IN_PX,
            heightInPx: contentHeightInPx + CHROME_VERTICAL_IN_PX,
          }),
        );

        if (previousShowSparkline) {
          expect(layout.showSparkline).toBe(true);
        }
        previousShowSparkline = layout.showSparkline;
      }
    });
  });

  describe("the compact/column switch is continuous", () => {
    it("hands over at the same font size on both sides", () => {
      let previousLayout: ValueWidgetLayout | null = null;
      let sawSwitch: boolean = false;

      for (
        let contentHeightInPx: number = 100;
        contentHeightInPx <= 400;
        contentHeightInPx = contentHeightInPx + 0.5
      ) {
        const layout: ValueWidgetLayout = getValueWidgetLayout(
          makeInput({
            widthInPx: 340 + CHROME_HORIZONTAL_IN_PX,
            heightInPx: contentHeightInPx + CHROME_VERTICAL_IN_PX,
          }),
        );

        if (
          previousLayout &&
          previousLayout.stackMode === ValueWidgetStackMode.Compact &&
          layout.stackMode === ValueWidgetStackMode.Column
        ) {
          sawSwitch = true;
          expect(layout.valueFontSizeInPx).toBe(
            previousLayout.valueFontSizeInPx,
          );
        }

        previousLayout = layout;
      }

      expect(sawSwitch).toBe(true);
    });

    it("never falls back to the compact header as the widget grows", () => {
      let sawColumn: boolean = false;

      for (
        let contentHeightInPx: number = 0;
        contentHeightInPx <= 500;
        contentHeightInPx = contentHeightInPx + 1
      ) {
        const layout: ValueWidgetLayout = getValueWidgetLayout(
          makeInput({
            widthInPx: 340 + CHROME_HORIZONTAL_IN_PX,
            heightInPx: contentHeightInPx + CHROME_VERTICAL_IN_PX,
          }),
        );

        if (sawColumn) {
          expect(layout.stackMode).toBe(ValueWidgetStackMode.Column);
        }
        if (layout.stackMode === ValueWidgetStackMode.Column) {
          sawColumn = true;
        }
      }
    });

    it("stacks rather than sharing a line on a widget too narrow for both", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ widthInPx: 120, heightInPx: 140 }),
      );

      expect(layout.stackMode).toBe(ValueWidgetStackMode.Column);
    });

    it("uses the compact header on the shipped 3x1 default", () => {
      /*
       * 3x1 is both the default size and what all of the dashboard templates
       * produce, so it is the size that has to look right.
       */
      const tile: { widthInPx: number; heightInPx: number } = tilePx(
        3,
        1,
        1440,
      );
      const layout: ValueWidgetLayout = getValueWidgetLayout({
        widthInPx: tile.widthInPx,
        heightInPx: tile.heightInPx,
        hasTitle: true,
        hasTrend: true,
        hasSparklineData: true,
        valueText: "23.5",
        unitText: "°C",
      });

      expect(layout.stackMode).toBe(ValueWidgetStackMode.Compact);
      expect(layout.showTitle).toBe(true);
      expect(layout.showStatusRow).toBe(true);
      expect(layout.showSparkline).toBe(false);
      // Comfortably readable, where the old widget painted ~23% of the digits.
      expect(layout.valueFontSizeInPx).toBeGreaterThan(45);
    });
  });

  describe("a one-row tile on the board's shortest row", () => {
    /*
     * A board's rows are never shorter than 70px, and exactly 70px on every
     * board 500 to 950px wide - a laptop's beside the side menu, a tablet's -
     * and on a phone, where the widgets are one under another, each the
     * board's width (DashboardBoardLayout). The title's gate let a one-row
     * tile there keep its name only from 70.5px up, so the shipped 3x1 tile
     * was a bare number on all of them. Re-declared, as the chrome is above.
     */
    const SHORTEST_ROW_IN_PX: number = 70;
    const COLUMNS: number = 12;
    const GAP_IN_PX: number = 10;

    // A grid of this width's 3x1 tile, as the canvas sizes it.
    type ThreeByOneFunction = (boardWidthInPx: number) => number;

    const threeByOneWidthInPx: ThreeByOneFunction = (
      boardWidthInPx: number,
    ): number => {
      const columnInPx: number =
        (boardWidthInPx - (COLUMNS - 1) * GAP_IN_PX) / COLUMNS;

      return 3 * columnInPx + 2 * GAP_IN_PX;
    };

    it("keeps its title over the number on every grid whose rows are 70px", () => {
      for (
        let boardWidthInPx: number = 500;
        boardWidthInPx <= 950;
        boardWidthInPx = boardWidthInPx + 10
      ) {
        const layout: ValueWidgetLayout = getValueWidgetLayout(
          makeInput({
            widthInPx: threeByOneWidthInPx(boardWidthInPx),
            heightInPx: SHORTEST_ROW_IN_PX,
          }),
        );

        expect([boardWidthInPx, layout.showTitle]).toEqual([
          boardWidthInPx,
          true,
        ]);
        // The number keeps a size worth reading under its name.
        expect(layout.valueFontSizeInPx).toBeGreaterThanOrEqual(20);
        expect(renderedStackHeightInPx(layout)).toBeLessThanOrEqual(
          layout.contentHeightInPx + EPSILON,
        );
      }
    });

    it("on a phone, as wide as the screen, shows its title and its trend on the line above the number", () => {
      for (
        let boardWidthInPx: number = 280;
        boardWidthInPx < 500;
        boardWidthInPx = boardWidthInPx + 10
      ) {
        const layout: ValueWidgetLayout = getValueWidgetLayout(
          makeInput({
            widthInPx: boardWidthInPx,
            heightInPx: SHORTEST_ROW_IN_PX,
          }),
        );

        expect([boardWidthInPx, layout.stackMode]).toEqual([
          boardWidthInPx,
          ValueWidgetStackMode.Compact,
        ]);
        expect(layout.showTitle).toBe(true);
        expect(layout.showStatusRow).toBe(true);
        expect(layout.valueFontSizeInPx).toBeGreaterThanOrEqual(20);
        expect(renderedStackHeightInPx(layout)).toBeLessThanOrEqual(
          layout.contentHeightInPx + EPSILON,
        );
      }
    });

    it("gives the number the whole tile when the tile is shorter than the row, or being edited", () => {
      const shorter: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ widthInPx: 340, heightInPx: SHORTEST_ROW_IN_PX - 4 }),
      );
      const edited: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({
          widthInPx: 340,
          heightInPx: SHORTEST_ROW_IN_PX,
          isEditMode: true,
        }),
      );

      expect(shorter.showTitle).toBe(false);
      expect(edited.showTitle).toBe(false);
      expect(shorter.valueRowHeightInPx).toBe(shorter.contentHeightInPx);
      expect(edited.valueRowHeightInPx).toBe(edited.contentHeightInPx);
    });
  });

  describe("the degradation ladder", () => {
    it("drops the sparkline, then the trend, then the title as the widget shrinks", () => {
      const tall: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ heightInPx: 400 }),
      );
      const medium: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ heightInPx: 150, widthInPx: 120 }),
      );
      const short: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ heightInPx: 90, widthInPx: 120 }),
      );
      const tiny: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ heightInPx: 60, widthInPx: 120 }),
      );

      expect(tall.showSparkline).toBe(true);

      expect(medium.showSparkline).toBe(false);
      expect(medium.showStatusRow).toBe(true);
      expect(medium.showTitle).toBe(true);

      expect(short.showStatusRow).toBe(false);
      expect(short.showTitle).toBe(true);

      expect(tiny.showTitle).toBe(false);
      expect(tiny.showStatusRow).toBe(false);
      expect(tiny.showSparkline).toBe(false);
    });

    it("never turns a row back on as the widget grows", () => {
      let previous: ValueWidgetLayout | null = null;

      for (
        let contentHeightInPx: number = 0;
        contentHeightInPx <= 600;
        contentHeightInPx = contentHeightInPx + 1
      ) {
        const layout: ValueWidgetLayout = getValueWidgetLayout(
          makeInput({
            widthInPx: 340 + CHROME_HORIZONTAL_IN_PX,
            heightInPx: contentHeightInPx + CHROME_VERTICAL_IN_PX,
          }),
        );

        if (previous) {
          if (previous.showTitle) {
            expect(layout.showTitle).toBe(true);
          }
          if (previous.showStatusRow) {
            expect(layout.showStatusRow).toBe(true);
          }
          if (previous.showSparkline) {
            expect(layout.showSparkline).toBe(true);
          }
        }

        previous = layout;
      }
    });

    it("never reserves a title row for a widget with no title", () => {
      const untitled: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ hasTitle: false, hasSparklineData: false }),
      );
      const titled: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ hasTitle: true, hasSparklineData: false }),
      );

      expect(untitled.showTitle).toBe(false);
      /*
       * The old renderer drew `title || " "`, permanently burning a row on an
       * untitled widget. That height goes to the number now.
       */
      expect(untitled.valueRowHeightInPx).toBeGreaterThan(
        titled.valueRowHeightInPx,
      );
    });

    it("spends the height an absent title frees on the sparkline when there is room", () => {
      /*
       * Not a contradiction of the test above: freed height goes to the number
       * only until the sparkline gate can afford a chart, at which point the
       * widget shows more data instead of a bigger number. The number is
       * already at its ceiling by then, which is what the gate guarantees.
       */
      const untitled: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ hasTitle: false, heightInPx: 200 }),
      );
      const titled: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ hasTitle: true, heightInPx: 200 }),
      );

      expect(titled.showSparkline).toBe(false);
      expect(untitled.showSparkline).toBe(true);
      expect(untitled.valueFontSizeInPx).toBe(titled.valueFontSizeInPx);
    });

    it("only steps the font size once, at the title gate", () => {
      /*
       * A discrete row appearing has to take its height from somewhere, so
       * perfect continuity would mean never showing a title on a short widget.
       * The step is deliberate and bounded — the number never goes below the
       * legibility floor and is never clipped. This pins it to ONE step so a
       * future edit cannot quietly add more.
       */
      const decreases: Array<number> = [];
      let previousFontSizeInPx: number = -1;

      for (
        let contentHeightInPx: number = 0;
        contentHeightInPx <= 600;
        contentHeightInPx = contentHeightInPx + 0.5
      ) {
        const layout: ValueWidgetLayout = getValueWidgetLayout(
          makeInput({
            widthInPx: 340 + CHROME_HORIZONTAL_IN_PX,
            heightInPx: contentHeightInPx + CHROME_VERTICAL_IN_PX,
          }),
        );

        if (
          previousFontSizeInPx >= 0 &&
          layout.valueFontSizeInPx < previousFontSizeInPx - EPSILON
        ) {
          decreases.push(contentHeightInPx);
        }
        previousFontSizeInPx = layout.valueFontSizeInPx;
      }

      expect(decreases).toHaveLength(1);
      expect(decreases[0]).toBeGreaterThan(40);
      expect(decreases[0]).toBeLessThan(50);
    });
  });

  describe("a tile one column wide (issue #22008)", () => {
    // A laptop's column, and four of its rows: 59px less the card is 48px.
    const oneColumn: LayoutInput = makeInput({
      widthInPx: 59,
      heightInPx: 310,
    });

    it("leaves out the trend, which it cut the last figure off, and keeps the number and its line", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(oneColumn);

      expect(layout.showStatusRow).toBe(false);
      expect(layout.showTitle).toBe(true);
      expect(layout.showSparkline).toBe(true);
      expect(renderedStackHeightInPx(layout)).toBeCloseTo(
        layout.contentHeightInPx,
        3,
      );
    });

    it("has room for it from two columns on, and from one on a wide screen", () => {
      for (const widthInPx of [129, 90]) {
        expect(
          getValueWidgetLayout({ ...oneColumn, widthInPx }).showStatusRow,
        ).toBe(true);
      }
    });

    it("shows it whole or not at all, German's as well", () => {
      // "↓ 32,6 %" at 12px, as Chromium draws it: 62px.
      const GERMAN_TREND_IN_FONT_UNITS: number = 62 / 12;
      let shown: number = 0;

      for (let widthInPx: number = 30; widthInPx <= 130; widthInPx++) {
        for (const heightInPx of [70, 150, 310]) {
          const layout: ValueWidgetLayout = getValueWidgetLayout({
            ...oneColumn,
            widthInPx,
            heightInPx,
          });

          if (layout.showStatusRow) {
            shown++;
            expect(
              layout.statusFontSizeInPx * GERMAN_TREND_IN_FONT_UNITS,
            ).toBeLessThanOrEqual(layout.contentWidthInPx);
          }
        }
      }

      expect(shown).toBeGreaterThan(50);
    });
  });

  /*
   * What "54.9" and the like take in Inter's bold at the value line's letter
   * spacing, in multiples of the font size, as Chromium measures them. Written
   * out here, so that a sizer that thinks a number narrower than it is fails.
   */
  const MEASURED_NUMBERS: ReadonlyArray<[text: string, widthRatio: number]> = [
    ["0", 0.62],
    ["44", 1.23],
    ["100", 1.86],
    ["54.9", 2.09],
    ["99.95", 2.71],
    ["12.3K", 2.78],
    ["1.23M", 2.99],
    ["100.00", 3.34],
    ["-123K", 3.16],
    ["12.35K", 3.4],
    ["-12.35K", 4.01],
    ["1,2 Mio.", 3.66],
    ["۵۴٫۹", 2.45],
  ];

  describe("a number on a tile one column wide (issue #22194)", () => {
    // Beside the side menu, in windows from 1024 to 1920px wide.
    const COLUMNS_IN_PX: Array<number> = [
      38.33, 43, 48.83, 53, 59.67, 66.3, 73, 86.6, 113,
    ];

    it("is whole wherever the tile has room for it, and never smaller than 11px", () => {
      let checked: number = 0;

      for (const widthInPx of COLUMNS_IN_PX) {
        for (const isEditMode of [false, true]) {
          for (const [valueText, widthRatio] of MEASURED_NUMBERS) {
            if (!hasRoomForNumber({ widthInPx, valueText })) {
              continue;
            }

            const layout: ValueWidgetLayout = getValueWidgetLayout(
              makeInput({
                widthInPx,
                heightInPx: 70,
                isEditMode,
                valueText,
                unitText: "",
              }),
            );

            expect([
              widthInPx,
              valueText,
              layout.valueFontSizeInPx * widthRatio <=
                layout.contentWidthInPx + EPSILON,
              layout.valueFontSizeInPx >= 11,
            ]).toEqual([widthInPx, valueText, true, true]);
            checked++;
          }
        }
      }

      expect(checked).toBeGreaterThan(150);
    });

    it("has room for the numbers a tile mostly shows, in the narrowest column there is", () => {
      for (const valueText of ["0", "44", "100", "54.9", "99.95", "12.3K"]) {
        expect([
          valueText,
          hasRoomForNumber({ widthInPx: 38.33, valueText }),
        ]).toEqual([valueText, true]);
      }
    });

    it("knows the ones it has no room for, so that they are written shorter", () => {
      for (const valueText of ["100.00", "12.35K", "-12.35K", "1,2 Mio."]) {
        expect([
          valueText,
          hasRoomForNumber({ widthInPx: 38.33, valueText }),
          hasRoomForNumber({ widthInPx: 73, valueText }),
        ]).toEqual([valueText, false, true]);
      }
    });

    it("is as big as it was on every tile that has the whole frame", () => {
      // As big as it gets, as the default 3 by 1 at 1280px has it, and as wide as its tile.
      for (const [widthInPx, heightInPx, valueText, fontSizeInPx] of [
        [340, 200, "54.9", 96],
        [199, 70, "54.9", 20.4],
        [120, 150, "12.35K", 23.1],
      ] as Array<[number, number, string, number]>) {
        expect(
          getValueWidgetLayout(
            makeInput({
              widthInPx,
              heightInPx,
              valueText,
              unitText: "",
              hasTrend: false,
              hasSparklineData: false,
            }),
          ).valueFontSizeInPx,
        ).toBeCloseTo(fontSizeInPx, 1);
      }
    });
  });

  describe("the status slot is hover-proof", () => {
    /*
     * The trend arrow and the hovered point's timestamp share one slot. Its
     * height is reserved from whether the widget COULD show either, never from
     * whether it currently is — otherwise scrubbing the sparkline on a widget
     * with no trend would add a row mid-hover and resize the number under the
     * cursor.
     */
    it("reserves the slot whenever the sparkline can be hovered", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ hasTrend: false, hasSparklineData: true, heightInPx: 400 }),
      );

      expect(layout.showSparkline).toBe(true);
      expect(layout.showStatusRow).toBe(true);
    });

    it("returns an identical layout with and without a trend when the sparkline is shown", () => {
      const withTrend: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ hasTrend: true, hasSparklineData: true, heightInPx: 400 }),
      );
      const withoutTrend: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ hasTrend: false, hasSparklineData: true, heightInPx: 400 }),
      );

      expect(withoutTrend).toEqual(withTrend);
    });

    it("reclaims the slot when neither a trend nor a sparkline can occupy it", () => {
      const reserved: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({
          hasTrend: true,
          hasSparklineData: false,
          heightInPx: 150,
          widthInPx: 120,
        }),
      );
      const reclaimed: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({
          hasTrend: false,
          hasSparklineData: true,
          heightInPx: 150,
          widthInPx: 120,
        }),
      );

      expect(reserved.showStatusRow).toBe(true);
      expect(reclaimed.showSparkline).toBe(false);
      expect(reclaimed.showStatusRow).toBe(false);
      /*
       * The reclaimed height lands on the value row. On this deliberately
       * narrow widget the font itself is width-bound, so the row is where the
       * effect is visible.
       */
      expect(reclaimed.valueRowHeightInPx).toBeGreaterThan(
        reserved.valueRowHeightInPx,
      );
    });

    it("gives the reclaimed row back to the number in a stacked layout", () => {
      /*
       * No title, so the status row is a row of its own rather than sharing
       * the compact header — reclaiming it frees real height. (With a title
       * present on a short widget the two share one line, so reclaiming the
       * status frees nothing, which is why this case sets hasTitle false.)
       */
      const reserved: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({
          hasTitle: false,
          hasTrend: true,
          hasSparklineData: false,
          heightInPx: 150,
          widthInPx: 600,
        }),
      );
      const reclaimed: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({
          hasTitle: false,
          hasTrend: false,
          hasSparklineData: true,
          heightInPx: 150,
          widthInPx: 600,
        }),
      );

      expect(reserved.showStatusRow).toBe(true);
      expect(reclaimed.showStatusRow).toBe(false);
      expect(reclaimed.valueRowHeightInPx).toBeGreaterThan(
        reserved.valueRowHeightInPx,
      );
      expect(reclaimed.valueFontSizeInPx).toBeGreaterThan(
        reserved.valueFontSizeInPx,
      );
    });

    it("hides the status row when there is neither a trend nor sparkline data", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ hasTrend: false, hasSparklineData: false }),
      );

      expect(layout.showStatusRow).toBe(false);
      expect(layout.showSparkline).toBe(false);
    });
  });

  describe("the unit suffix", () => {
    it("is dropped before the digits become illegible on a narrow widget", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({
          widthInPx: 60,
          heightInPx: 200,
          valueText: "23.5",
          unitText: "°C",
        }),
      );

      expect(layout.showUnit).toBe(false);
      expect(layout.valueFontSizeInPx).toBeGreaterThanOrEqual(
        MIN_VALUE_FONT_SIZE_IN_PX,
      );
    });

    it("is dropped long before the digits get smaller than they have to be", () => {
      for (let widthInPx: number = 30; widthInPx <= 130; widthInPx++) {
        const layout: ValueWidgetLayout = getValueWidgetLayout(
          makeInput({ widthInPx, valueText: "99.95", unitText: "%" }),
        );

        if (layout.showUnit) {
          expect(layout.valueFontSizeInPx).toBeGreaterThanOrEqual(
            MIN_VALUE_FONT_SIZE_IN_PX,
          );
        }
      }
    });

    it("is kept when HEIGHT is the binding constraint, since dropping it recovers nothing", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ widthInPx: 800, heightInPx: 60 }),
      );

      expect(layout.showUnit).toBe(true);
    });

    it("is never shown when there is no unit", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ unitText: "" }),
      );

      expect(layout.showUnit).toBe(false);
    });

    it("scales with the value font", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(makeInput());

      expect(layout.unitFontSizeInPx).toBeCloseTo(
        layout.valueFontSizeInPx * VALUE_UNIT_FONT_SCALE,
        6,
      );
      expect(layout.unitFontSizeInPx).toBeLessThan(layout.valueFontSizeInPx);
    });
  });

  describe("font size bounds", () => {
    it("clamps to the ceiling on a huge widget", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ widthInPx: 4000, heightInPx: 4000 }),
      );

      expect(layout.valueFontSizeInPx).toBe(MAX_VALUE_FONT_SIZE_IN_PX);
    });

    it("never returns anything below the legibility floor", () => {
      for (const widthInPx of [0, 10, 30, 60, 120]) {
        for (const heightInPx of [0, 10, 30, 60, 120]) {
          const layout: ValueWidgetLayout = getValueWidgetLayout(
            makeInput({ widthInPx: widthInPx, heightInPx: heightInPx }),
          );

          expect(layout.valueFontSizeInPx).toBeGreaterThanOrEqual(
            MIN_NARROW_VALUE_FONT_SIZE_IN_PX,
          );

          // Under 14px only where 14 would cut the number.
          if (widthInPx >= 60) {
            expect(layout.valueFontSizeInPx).toBeGreaterThanOrEqual(
              MIN_VALUE_FONT_SIZE_IN_PX,
            );
          }
        }
      }
    });

    it("keeps the value row a whole number of line boxes at the ceiling", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ widthInPx: 4000, heightInPx: 4000 }),
      );

      expect(
        layout.valueFontSizeInPx * VALUE_LINE_HEIGHT_RATIO,
      ).toBeLessThanOrEqual(layout.valueRowHeightInPx + EPSILON);
    });
  });

  describe("edit mode", () => {
    it("never shows more than view mode does, and never overflows", () => {
      for (const totalWidthInPx of DASHBOARD_WIDTHS_IN_PX) {
        for (const heightInUnits of [1, 2, 3, 4]) {
          const tile: { widthInPx: number; heightInPx: number } = tilePx(
            3,
            heightInUnits,
            totalWidthInPx,
          );

          const viewing: ValueWidgetLayout = getValueWidgetLayout({
            widthInPx: tile.widthInPx,
            heightInPx: tile.heightInPx,
            isEditMode: false,
            hasTitle: true,
            hasTrend: true,
            hasSparklineData: true,
            valueText: "23.5",
            unitText: "°C",
          });
          const editing: ValueWidgetLayout = getValueWidgetLayout({
            widthInPx: tile.widthInPx,
            heightInPx: tile.heightInPx,
            isEditMode: true,
            hasTitle: true,
            hasTrend: true,
            hasSparklineData: true,
            valueText: "23.5",
            unitText: "°C",
          });

          expect(editing.contentHeightInPx).toBeLessThan(
            viewing.contentHeightInPx,
          );
          expect(renderedStackHeightInPx(editing)).toBeLessThanOrEqual(
            editing.contentHeightInPx + EPSILON,
          );

          if (viewing.showTitle === editing.showTitle) {
            /*
             * With the same rows on screen the smaller edit-mode box can only
             * shrink the number. It can legitimately GROW it when the drag
             * handle's extra 16px pushes the title below its gate — a widget
             * that can no longer afford a header spends that height on the
             * number instead of clipping it.
             */
            expect(editing.valueFontSizeInPx).toBeLessThanOrEqual(
              viewing.valueFontSizeInPx + EPSILON,
            );
          }
        }
      }
    });

    it("still shows the number on the default 3x1 widget while editing", () => {
      /*
       * This is the case that was completely invisible before: flexbox dumped
       * the whole 46px deficit onto the value div and clipped it to 0px.
       */
      const tile: { widthInPx: number; heightInPx: number } = tilePx(
        3,
        1,
        1440,
      );
      const layout: ValueWidgetLayout = getValueWidgetLayout({
        widthInPx: tile.widthInPx,
        heightInPx: tile.heightInPx,
        isEditMode: true,
        hasTitle: true,
        hasTrend: true,
        hasSparklineData: true,
        valueText: "23.5",
        unitText: "°C",
      });

      expect(layout.valueRowHeightInPx).toBeGreaterThan(30);
      expect(layout.valueFontSizeInPx).toBeGreaterThan(30);
    });
  });

  describe("degenerate first-paint sizes", () => {
    /*
     * The dashboard's total width seeds to 0 before the first measurement, so
     * a widget's very first render really does get a negative tile size.
     */
    it("returns finite, non-negative values for a zero-sized widget", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ widthInPx: 0, heightInPx: 0 }),
      );

      expect(Number.isFinite(layout.valueFontSizeInPx)).toBe(true);
      expect(layout.contentWidthInPx).toBe(0);
      expect(layout.contentHeightInPx).toBe(0);
      expect(layout.valueRowHeightInPx).toBe(0);
      expect(layout.sparklineWidthInPx).toBe(0);
      expect(layout.showTitle).toBe(false);
      expect(layout.showStatusRow).toBe(false);
      expect(layout.showSparkline).toBe(false);
    });

    it("returns finite, non-negative values for a negative-sized widget", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ widthInPx: -110, heightInPx: -110 }),
      );

      for (const measurement of [
        layout.contentWidthInPx,
        layout.contentHeightInPx,
        layout.valueFontSizeInPx,
        layout.unitFontSizeInPx,
        layout.titleFontSizeInPx,
        layout.statusFontSizeInPx,
        layout.valueRowHeightInPx,
        layout.sparklineWidthInPx,
        layout.sparklineHeightInPx,
      ]) {
        expect(Number.isFinite(measurement)).toBe(true);
        expect(measurement).toBeGreaterThanOrEqual(0);
      }
    });

    it("handles an empty value string", () => {
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({ valueText: "", unitText: "" }),
      );

      expect(Number.isFinite(layout.valueFontSizeInPx)).toBe(true);
      expect(layout.valueFontSizeInPx).toBe(MAX_VALUE_FONT_SIZE_IN_PX);
    });
  });

  describe("the sparkline never overflows the widget", () => {
    it("stays inside the content width at every grid size", () => {
      for (const totalWidthInPx of DASHBOARD_WIDTHS_IN_PX) {
        for (let widthInUnits: number = 1; widthInUnits <= 12; widthInUnits++) {
          const tile: { widthInPx: number; heightInPx: number } = tilePx(
            widthInUnits,
            3,
            totalWidthInPx,
          );

          const layout: ValueWidgetLayout = getValueWidgetLayout({
            widthInPx: tile.widthInPx,
            heightInPx: tile.heightInPx,
            hasTitle: true,
            hasTrend: true,
            hasSparklineData: true,
            valueText: "23.5",
            unitText: "°C",
          });

          expect(layout.sparklineWidthInPx).toBeLessThanOrEqual(
            layout.contentWidthInPx + EPSILON,
          );
          expect(layout.sparklineHeightInPx).toBeLessThanOrEqual(
            layout.sparklineRowHeightInPx,
          );
        }
      }
    });
  });

  /*
   * Issue #16498: a value mapping's words, or the status of the monitor the
   * widget follows, stand in the number's place, with the number small beside
   * them. Words are not as wide as digits: cut by the digits' width, "DOWN"
   * ran past its tile and "Operational" stood at half the size it could have.
   */
  describe("words in the number's place", () => {
    const WORDS: Array<string> = [
      "OK",
      "DOWN",
      "Unknown",
      "Not Operational",
      "Wartungsfenster geplant",
      "در حال نگهداری",
      "停止しています",
      "MMMMWWWW",
    ];

    it("are as wide as their letters, not as many digits", () => {
      const width: (words: string) => number = getWordsWidthInFontUnits;

      expect(width("")).toBe(0);
      expect(width("DOWN")).toBeGreaterThan(width("down"));
      expect(width("WWW")).toBeGreaterThan(width("NNN"));
      expect(width("NNN")).toBeGreaterThan(width("nnn"));
      expect(width("nnn")).toBeGreaterThan(width("iii"));
      // Each a full square: a CJK character, and an emoji, counted once.
      expect(width("停止")).toBeGreaterThan(width("nn"));
      expect(width("🔥")).toBe(width("停"));
      // The number that stays beside them is as wide as a unit is.
      expect(
        getValueWidthInFontUnits({
          valueText: "DOWN",
          unitText: "101",
          isWords: true,
        }) - width("DOWN"),
      ).toBeCloseTo(
        getValueWidthInFontUnits({ valueText: "", unitText: "101" }),
        6,
      );
    });

    it("get smaller before they are cut short, on every tile", () => {
      for (const totalWidthInPx of DASHBOARD_WIDTHS_IN_PX) {
        for (let widthInUnits: number = 1; widthInUnits <= 6; widthInUnits++) {
          for (
            let heightInUnits: number = 1;
            heightInUnits <= 3;
            heightInUnits++
          ) {
            for (const valueText of WORDS) {
              for (const unitText of ["", "101", "82.40 %"]) {
                const layout: ValueWidgetLayout = getValueWidgetLayout(
                  makeInput({
                    ...tilePx(widthInUnits, heightInUnits, totalWidthInPx),
                    valueText,
                    unitText,
                    isWords: true,
                  }),
                );

                if (
                  layout.valueFontSizeInPx <= MIN_NARROW_VALUE_FONT_SIZE_IN_PX
                ) {
                  // Read whole under the pointer, as a number that is cut is.
                  continue;
                }

                // The number beside them is drawn at a size of its own.
                const besideInPx: number = layout.showUnit
                  ? (getValueWidthInFontUnits({ valueText: "", unitText }) /
                      VALUE_UNIT_FONT_SCALE) *
                    layout.unitFontSizeInPx
                  : 0;

                expect(
                  getWordsWidthInFontUnits(valueText) *
                    layout.valueFontSizeInPx +
                    besideInPx,
                ).toBeLessThanOrEqual(
                  layout.contentWidthInPx - HORIZONTAL_PADDING_IN_PX + EPSILON,
                );
              }
            }
          }
        }
      }
    });

    it("get as small as a number may, and no smaller", () => {
      const tile: { widthInPx: number; heightInPx: number } = {
        widthInPx: 38,
        heightInPx: 70,
      };

      for (const input of [
        { valueText: "UNKNOWN", isWords: true },
        { valueText: "1234567", isWords: false },
      ]) {
        expect(
          getValueWidgetLayout(makeInput({ ...tile, unitText: "", ...input }))
            .valueFontSizeInPx,
        ).toBe(MIN_NARROW_VALUE_FONT_SIZE_IN_PX);
      }
    });

    it("say DOWN whole in the narrowest column there is", () => {
      // Inter's bold capitals, measured at 10px in Chromium: 32.3px.
      const DOWN_WIDTH_IN_FONT_UNITS: number = 3.23;
      const layout: ValueWidgetLayout = getValueWidgetLayout(
        makeInput({
          widthInPx: 38.33,
          heightInPx: 70,
          valueText: "DOWN",
          unitText: "",
          isWords: true,
        }),
      );

      expect(
        layout.valueFontSizeInPx * DOWN_WIDTH_IN_FONT_UNITS,
      ).toBeLessThanOrEqual(layout.contentWidthInPx + 0.05);
    });

    it("leave the number beside them a size that is read, or stand alone", () => {
      let narrowest: number = Number.POSITIVE_INFINITY;

      for (let widthInPx: number = 60; widthInPx <= 700; widthInPx += 5) {
        const layout: ValueWidgetLayout = getValueWidgetLayout(
          makeInput({
            widthInPx,
            valueText: "Not Operational",
            unitText: "82.40 %",
            isWords: true,
          }),
        );

        expect(layout.unitFontSizeInPx).toBeGreaterThanOrEqual(
          MIN_VALUE_BESIDE_WORDS_FONT_SIZE_IN_PX,
        );

        if (layout.showUnit) {
          narrowest = Math.min(narrowest, widthInPx);
          expect(layout.valueFontSizeInPx).toBeGreaterThanOrEqual(
            MIN_VALUE_FONT_SIZE_IN_PX,
          );
        } else {
          // Once there is room for it, it stays on every wider tile.
          expect(widthInPx).toBeLessThan(narrowest);
        }
      }

      expect(narrowest).toBeLessThan(700);
    });

    it("change nothing else about the tile: it moves no row when it turns to words", () => {
      for (const widthInPx of [59, 130, 199, 309, 640]) {
        for (const heightInPx of [70, 150, 230, 400]) {
          for (const isEditMode of [false, true]) {
            const input: LayoutInput = makeInput({
              widthInPx,
              heightInPx,
              isEditMode,
            });
            const figure: ValueWidgetLayout = getValueWidgetLayout(input);
            const words: ValueWidgetLayout = getValueWidgetLayout({
              ...input,
              valueText: "Not Operational",
              unitText: "23.5 °C",
              isWords: true,
            });

            expect({
              ...words,
              showUnit: figure.showUnit,
              valueFontSizeInPx: figure.valueFontSizeInPx,
              unitFontSizeInPx: figure.unitFontSizeInPx,
            }).toEqual(figure);
          }
        }
      }
    });
  });
});
