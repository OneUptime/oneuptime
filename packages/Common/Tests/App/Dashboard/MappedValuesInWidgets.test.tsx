import "@testing-library/jest-dom";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";
import React, { ReactElement } from "react";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import DashboardTableValueCell, {
  DashboardTableValueCellColumn,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardTableValueCell";
import ValueWidgetView, {
  SPARKLINE_TEST_ID,
  TREND_TEST_ID,
  VALUE_WIDGET_NUMBER_TEST_ID,
  VALUE_WIDGET_TEST_ID,
  ValueWidgetViewProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/ValueWidgetView";
import {
  TableThresholdDirection,
  TableThresholdStyle,
} from "../../../Types/Dashboard/DashboardComponents/DashboardTableComponent";
import {
  DashboardValueMapping,
  DashboardValueMappingMatch,
  DashboardValueMappings,
} from "../../../Types/Dashboard/DashboardValueMapping";
import {
  ValueWidgetTrend,
  ValueWidgetTrendDirection,
} from "../../../Utils/Dashboard/ValueWidgetSeries";
import {
  STATUS_TEXT_ATTRIBUTE,
  STATUS_WASH_ATTRIBUTE,
} from "../../../UI/Utils/StatusColorStyle";
import { QUIET_DASH_TEXT } from "../../Helpers/QuietDash";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

/*
 * A number said in words and a color (issues #22006, #16498), as a Value
 * widget and a table's cell draw it. The reporter's board is the example: a
 * firewall's interfaces by their utilization, green below 80, yellow from
 * there, orange from 95, DOWN in red at 101 and UNKNOWN when nothing is
 * read. Which mapping speaks for a value is ValueMappings.test.ts's; here
 * is what each widget then shows.
 */

const GREEN: string = "#16a34a";
const YELLOW: string = "#eab308";
const RED: string = "#dc2626";
const GRAY: string = "#6b7280";

const INTERFACE: DashboardValueMappings = {
  mappings: [
    { match: DashboardValueMappingMatch.Range, from: 0, to: 80, color: GREEN },
    {
      match: DashboardValueMappingMatch.Range,
      from: 80,
      to: 95,
      color: YELLOW,
    },
    {
      match: DashboardValueMappingMatch.Value,
      value: "101",
      text: "DOWN",
      color: RED,
    },
    {
      match: DashboardValueMappingMatch.NoData,
      text: "UNKNOWN",
      color: GRAY,
    },
  ],
};

const RISING: ValueWidgetTrend = {
  direction: ValueWidgetTrendDirection.Up,
  percent: 12,
  firstHalfValue: 50,
  secondHalfValue: 56,
  firstHalfStart: new Date("2026-12-29T09:00:00.000Z"),
  midpoint: new Date("2026-12-29T09:30:00.000Z"),
  secondHalfEnd: new Date("2026-12-29T10:00:00.000Z"),
};

function valueProps(
  overrides: Partial<ValueWidgetViewProps>,
): ValueWidgetViewProps {
  return {
    widthInPx: 320,
    heightInPx: 160,
    isEditMode: false,
    isLoading: false,
    hasEverLoaded: true,
    error: null,
    value: 41.7,
    points: [],
    trend: null,
    noDataMessage: "No data for the selected time range",
    isConfigured: true,
    setupTitle: "Data Source Value",
    setupMessage: "Click to configure this widget",
    title: "wan1",
    rawUnit: "%",
    metricName: "",
    hideUnit: false,
    warningThreshold: undefined,
    criticalThreshold: undefined,
    trendDirection: undefined,
    ...overrides,
  };
}

function drawValue(overrides: Partial<ValueWidgetViewProps>): HTMLElement {
  cleanup();
  render(<ValueWidgetView {...valueProps(overrides)} />);

  return screen.getByTestId(VALUE_WIDGET_TEST_ID);
}

function number(): HTMLElement {
  return screen.getByTestId(VALUE_WIDGET_NUMBER_TEST_ID);
}

// The color the tile is washed in, and its number or words are written in.
function pickedColorOf(tile: HTMLElement): string | null {
  const washed: Element | null = tile.hasAttribute(STATUS_WASH_ATTRIBUTE)
    ? tile
    : tile.querySelector(`[${STATUS_WASH_ATTRIBUTE}]`);
  const written: Element | null = tile.querySelector(
    `[${STATUS_TEXT_ATTRIBUTE}]`,
  );

  expect(Boolean(washed)).toBe(Boolean(written));

  return written ? getComputedStyle(written).color : null;
}

const COLUMN: DashboardTableValueCellColumn = {
  decimals: 1,
  unit: "%",
  factor: 1,
  thresholds: null,
  valueMappings: INTERFACE,
};

function drawCell(
  value: number | undefined,
  column: Partial<DashboardTableValueCellColumn> = {},
): HTMLElement {
  cleanup();

  const table: ReactElement = (
    <table>
      <tbody>
        <tr>
          <DashboardTableValueCell
            value={value}
            column={{ ...COLUMN, ...column }}
            defaultDecimals={undefined}
            thresholdStyle={TableThresholdStyle.Text}
          />
        </tr>
      </tbody>
    </table>
  );

  render(table);

  return screen.getByRole("cell");
}

beforeAll(async () => {
  const german: Record<string, string> = readDashboardLocale("de");

  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: {} }, de: { translation: german } },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

afterEach(async () => {
  await act(async () => {
    await i18next.changeLanguage("en");
  });
  cleanup();
});

afterAll(() => {
  cleanup();
});

describe("a Value widget's mapped number", () => {
  test("a range that only has a color keeps the number, in it", () => {
    const tile: HTMLElement = drawValue({
      value: 41.7,
      valueMappings: INTERFACE,
    });

    expect(tile).toHaveAttribute("data-state", "value");
    expect(number()).toHaveTextContent(/^41\.70?\s?%$/);

    const green: string | null = pickedColorOf(tile);

    expect(green).not.toBeNull();
    expect(
      pickedColorOf(drawValue({ value: 88.2, valueMappings: INTERFACE })),
    ).not.toBe(green);
    // A number no range holds is written as every number is.
    expect(
      pickedColorOf(drawValue({ value: 99, valueMappings: INTERFACE })),
    ).toBeNull();
  });

  test("101 reads DOWN: the word in the number's place, the number under the pointer", () => {
    drawValue({ value: 101, valueMappings: INTERFACE });

    expect(number()).toHaveTextContent(/^DOWN$/);
    expect(number()).toHaveAttribute("title", expect.stringContaining("101"));
  });

  test("the number stays beside its word when asked to", () => {
    drawValue({
      value: 101,
      valueMappings: { ...INTERFACE, isValueShown: true },
    });

    expect(number()).toHaveTextContent(/^DOWN\s?101(\.0+)?\s?%$/);
  });

  test("no data reads UNKNOWN instead of the no-data message", () => {
    const tile: HTMLElement = drawValue({
      value: null,
      valueMappings: INTERFACE,
    });

    expect(tile).toHaveTextContent("UNKNOWN");
    expect(tile).not.toHaveTextContent("No data for the selected time range");
  });

  test("no data with only a color says so in the reader's language", async () => {
    await act(async () => {
      await i18next.changeLanguage("de");
    });

    const tile: HTMLElement = drawValue({
      value: null,
      valueMappings: {
        mappings: [{ match: DashboardValueMappingMatch.NoData, color: GRAY }],
      },
    });

    expect(tile).toHaveTextContent("Keine Daten");
  });

  test("a value no mapping speaks for is a number like any other, no-data message and all", () => {
    drawValue({
      value: 41.7,
      valueMappings: { mappings: [INTERFACE.mappings[2]!] },
    });
    expect(number()).toHaveTextContent(/^41\.70?\s?%$/);

    const tile: HTMLElement = drawValue({
      value: null,
      valueMappings: { mappings: [INTERFACE.mappings[2]!] },
    });
    expect(tile).toHaveAttribute("data-state", "no-data");
    expect(tile).toHaveTextContent("No data for the selected time range");
  });

  test("what cannot be read as a mapping leaves the number as it was", () => {
    for (const junk of [
      "Value",
      { mappings: "x" },
      { mappings: [null, 4, { match: "Regex", value: ".*", text: "x" }] },
      { mappings: [{ match: "Range", from: "a", to: "b", text: "x" }] },
    ]) {
      drawValue({
        value: 41.7,
        valueMappings: junk as unknown as DashboardValueMappings,
      });
      expect(number()).toHaveTextContent(/^41\.70?\s?%$/);
    }
  });

  test("words that stand alone say no trend, words beside their number do", () => {
    drawValue({ value: 101, trend: RISING, valueMappings: INTERFACE });
    expect(screen.queryByTestId(TREND_TEST_ID)).not.toBeInTheDocument();

    drawValue({
      value: 101,
      trend: RISING,
      valueMappings: { ...INTERFACE, isValueShown: true },
    });
    expect(screen.getByTestId(TREND_TEST_ID)).toBeInTheDocument();
  });

  test("an error and an unwritten query still say theirs", () => {
    expect(
      drawValue({
        value: null,
        error: "The query failed.",
        valueMappings: INTERFACE,
      }),
    ).toHaveAttribute("data-state", "error");
    expect(
      drawValue({
        value: null,
        isConfigured: false,
        valueMappings: INTERFACE,
      }),
    ).toHaveAttribute("data-state", "setup");
  });
});

describe("a Value widget whose monitor is down", () => {
  const OFFLINE: { name: string; color: string } = {
    name: "Offline",
    color: RED,
  };

  test("says its status first, whatever the number, its number beside it", () => {
    drawValue({
      value: 41.7,
      valueMappings: INTERFACE,
      followedStatus: OFFLINE,
    });
    expect(number()).toHaveTextContent(/^Offline\s?41\.70?\s?%$/);
  });

  test("outranks an error and no data: down is what matters then", () => {
    expect(
      drawValue({
        value: null,
        error: "The query failed.",
        followedStatus: OFFLINE,
      }),
    ).toHaveTextContent("Offline");
    expect(number()).toHaveTextContent(/^Offline$/);

    drawValue({ value: null, followedStatus: OFFLINE });
    expect(number()).toHaveTextContent(/^Offline$/);
  });

  test("an unwritten query is still set up first", () => {
    expect(
      drawValue({
        value: null,
        isConfigured: false,
        followedStatus: OFFLINE,
      }),
    ).toHaveAttribute("data-state", "setup");
  });
});

describe("a table's mapped cell", () => {
  test("says the word in a pill, its number to the pointer", () => {
    const cell: HTMLElement = drawCell(101);

    expect(cell).toHaveTextContent(/^DOWN$/);
    expect(cell).toHaveAttribute("title", "101.0%");
  });

  test("puts the number after its word when asked to, so a column still lines up", () => {
    expect(
      drawCell(101, { valueMappings: { ...INTERFACE, isValueShown: true } }),
    ).toHaveTextContent(/^DOWN101\.0%$/);
  });

  test("a color alone keeps the number, in a pill like the others", () => {
    expect(drawCell(41.7)).toHaveTextContent(/^41\.7%$/);
  });

  test("a missing reading is UNKNOWN, or a dash where no mapping says so", () => {
    expect(drawCell(undefined)).toHaveTextContent(/^UNKNOWN$/);
    expect(drawCell(Number.NaN)).toHaveTextContent(/^UNKNOWN$/);
    expect(drawCell(undefined, { valueMappings: null })).toHaveTextContent(
      QUIET_DASH_TEXT,
    );
  });

  /*
   * 80.0% ends the first range and begins the second: the first in the list
   * has it, whichever that is.
   */
  test("reads the number the cell shows: 79.96% at one decimal is 80.0%", () => {
    const fine: DashboardValueMapping = {
      match: DashboardValueMappingMatch.Range,
      from: 0,
      to: 80,
      text: "Fine",
    };
    const busy: DashboardValueMapping = {
      match: DashboardValueMappingMatch.Range,
      from: 80,
      to: 95,
      text: "Busy",
    };

    for (const [value, order, word] of [
      [79.94, [busy, fine], /^Fine$/],
      [79.96, [busy, fine], /^Busy$/],
      [79.96, [fine, busy], /^Fine$/],
      [80.06, [fine, busy], /^Busy$/],
    ] as Array<[number, Array<DashboardValueMapping>, RegExp]>) {
      expect(
        drawCell(value, { valueMappings: { mappings: order } }),
      ).toHaveTextContent(word);
    }
  });

  test("a fraction shown as a percent is mapped as a percent", () => {
    expect(drawCell(1.01, { factor: 100, decimals: 0 })).toHaveTextContent(
      /^DOWN$/,
    );
  });

  test("a mapping's color wins over a threshold's; without one it takes the threshold's", () => {
    const thresholds: DashboardTableValueCellColumn["thresholds"] = {
      warning: 80,
      critical: 90,
      direction: TableThresholdDirection.HigherIsWorse,
    };

    expect(drawCell(101, { thresholds })).not.toHaveAttribute(
      "data-threshold-level",
    );
    expect(
      drawCell(101, {
        thresholds,
        valueMappings: {
          mappings: [
            {
              match: DashboardValueMappingMatch.Value,
              value: "101",
              text: "DOWN",
            },
          ],
        },
      }),
    ).toHaveAttribute("data-threshold-level", "Critical");
    // A value no mapping speaks for is colored as before.
    expect(
      drawCell(99, { thresholds, valueMappings: INTERFACE }),
    ).toHaveAttribute("data-threshold-level", "Critical");
  });
});

describe("the number under the pointer on a mapped tile's sparkline", () => {
  test("is the point's own number, not the word", () => {
    const points: ValueWidgetViewProps["points"] = [90, 95, 101].map(
      (value: number, index: number) => {
        return {
          timestamp: new Date(Date.UTC(2026, 11, 29, 9, index)),
          value,
        };
      },
    );

    drawValue({
      value: 101,
      points,
      widthInPx: 420,
      heightInPx: 260,
      valueMappings: INTERFACE,
    });
    expect(number()).toHaveTextContent(/^DOWN$/);

    const line: HTMLElement = screen.getByTestId(SPARKLINE_TEST_ID);
    const width: number = Number(line.getAttribute("width"));

    line.getBoundingClientRect = (): DOMRect => {
      return {
        left: 0,
        top: 0,
        right: width,
        bottom: 20,
        width: width,
        height: 20,
        x: 0,
        y: 0,
        toJSON: (): string => {
          return "";
        },
      };
    };

    // Over the first of its points.
    fireEvent.mouseMove(line, { clientX: 0 });
    expect(number()).toHaveTextContent(/^90(\.0+)?\s?%$/);
    fireEvent.mouseLeave(line);
    expect(number()).toHaveTextContent(/^DOWN$/);
  });
});
