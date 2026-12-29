import { describe, expect, test } from "@jest/globals";
import DashboardComponentType, {
  isDashboardComponentType,
} from "../../../Types/Dashboard/DashboardComponentType";
import DefaultDashboardSize from "../../../Types/Dashboard/DashboardSize";
import {
  DashboardWidgetMinimumSize,
  getStoredWidgetMinimumSize,
  getWidgetMinimumSize,
} from "../../../Types/Dashboard/DashboardWidgetMinimumSize";

/*
 * The smallest each kind of widget can be made (issue #22008). A chart and a
 * list were at least half the board wide and three rows tall, so a board
 * could not set three of them side by side.
 *
 * What the widgets look like that small is packages/E2E/DashboardWidgetSizes;
 * the size a widget is ADDED at is each widget's own util, and did not change
 * (Tests/Utils/Dashboard/Components/DashboardComponentDefaults.test.ts).
 */

type SizeFunction = (
  width: number,
  height: number,
) => DashboardWidgetMinimumSize;

const size: SizeFunction = (
  width: number,
  height: number,
): DashboardWidgetMinimumSize => {
  return {
    minWidthInDashboardUnits: width,
    minHeightInDashboardUnits: height,
  };
};

const KINDS: Array<DashboardComponentType> = Object.values(
  DashboardComponentType,
);

describe("getWidgetMinimumSize", () => {
  test("every kind of widget has one, in whole cells, that fits the grid", () => {
    expect(KINDS.length).toBeGreaterThan(50);

    for (const kind of KINDS) {
      const { minWidthInDashboardUnits, minHeightInDashboardUnits } =
        getWidgetMinimumSize(kind);

      expect([kind, Number.isInteger(minWidthInDashboardUnits)]).toEqual([
        kind,
        true,
      ]);
      expect([kind, Number.isInteger(minHeightInDashboardUnits)]).toEqual([
        kind,
        true,
      ]);
      expect(minWidthInDashboardUnits).toBeGreaterThanOrEqual(1);
      expect(minWidthInDashboardUnits).toBeLessThanOrEqual(
        DefaultDashboardSize.widthInDashboardUnits,
      );
      expect(minHeightInDashboardUnits).toBeGreaterThanOrEqual(1);
    }
  });

  test("four charts, or four lists, fit side by side", () => {
    for (const kind of [
      DashboardComponentType.Chart,
      DashboardComponentType.DataSourceChart,
      DashboardComponentType.LogChart,
      DashboardComponentType.TraceChart,
      DashboardComponentType.Table,
      DashboardComponentType.DataSourceTable,
      DashboardComponentType.TraceTable,
      DashboardComponentType.NetworkMap,
      DashboardComponentType.LogStream,
      DashboardComponentType.CloudCost,
      ...KINDS.filter((kind: DashboardComponentType): boolean => {
        return kind.endsWith("List");
      }),
    ]) {
      expect([kind, getWidgetMinimumSize(kind)]).toEqual([kind, size(3, 2)]);
    }
  });

  test("a number is one cell, a dial four, and words, the time and a page two cells wide", () => {
    expect(getWidgetMinimumSize(DashboardComponentType.Value)).toEqual(
      size(1, 1),
    );
    expect(
      getWidgetMinimumSize(DashboardComponentType.DataSourceValue),
    ).toEqual(size(1, 1));
    expect(getWidgetMinimumSize(DashboardComponentType.Gauge)).toEqual(
      size(2, 2),
    );
    expect(
      getWidgetMinimumSize(DashboardComponentType.DataSourceGauge),
    ).toEqual(size(2, 2));
    expect(getWidgetMinimumSize(DashboardComponentType.Slo)).toEqual(
      size(2, 2),
    );
    expect(getWidgetMinimumSize(DashboardComponentType.Text)).toEqual(
      size(2, 1),
    );
    expect(getWidgetMinimumSize(DashboardComponentType.Clock)).toEqual(
      size(2, 1),
    );
    expect(getWidgetMinimumSize(DashboardComponentType.Html)).toEqual(
      size(2, 1),
    );
  });

  test("the pictures of several columns or steps keep the room to be read", () => {
    expect(
      getWidgetMinimumSize(DashboardComponentType.ProductAnalyticsFunnel),
    ).toEqual(size(3, 3));
    expect(
      getWidgetMinimumSize(DashboardComponentType.ProductAnalyticsRetention),
    ).toEqual(size(4, 3));
    expect(
      getWidgetMinimumSize(DashboardComponentType.SecurityEventsFlow),
    ).toEqual(size(4, 3));
  });

  test("each caller gets its own, so no widget can change another's", () => {
    const first: DashboardWidgetMinimumSize = getWidgetMinimumSize(
      DashboardComponentType.Chart,
    );
    first.minWidthInDashboardUnits = 12;

    expect(getWidgetMinimumSize(DashboardComponentType.Chart)).toEqual(
      size(3, 2),
    );
  });
});

describe("getStoredWidgetMinimumSize", () => {
  test("a widget saved with the old, larger minimum can be made as small as a new one", () => {
    expect(
      getStoredWidgetMinimumSize({
        componentType: DashboardComponentType.Chart,
        stored: size(6, 3),
      }),
    ).toEqual(size(3, 2));
    expect(
      getStoredWidgetMinimumSize({
        componentType: DashboardComponentType.NetworkMap,
        stored: size(4, 4),
      }),
    ).toEqual(size(3, 2));
  });

  test("a smaller stored one is kept, side by side: a widget the API wrote small keeps its size", () => {
    expect(
      getStoredWidgetMinimumSize({
        componentType: DashboardComponentType.Chart,
        stored: size(1, 1),
      }),
    ).toEqual(size(1, 1));
    expect(
      getStoredWidgetMinimumSize({
        componentType: DashboardComponentType.Chart,
        stored: size(2, 9),
      }),
    ).toEqual(size(2, 2));
  });

  test("no kind's is ever larger than what is stored", () => {
    for (const kind of KINDS) {
      for (const stored of [size(1, 1), size(6, 3), size(12, 10)]) {
        const relaxed: DashboardWidgetMinimumSize = getStoredWidgetMinimumSize({
          componentType: kind,
          stored,
        });

        expect(relaxed.minWidthInDashboardUnits).toBeLessThanOrEqual(
          stored.minWidthInDashboardUnits,
        );
        expect(relaxed.minHeightInDashboardUnits).toBeLessThanOrEqual(
          stored.minHeightInDashboardUnits,
        );
      }
    }
  });

  test("a kind this version does not draw keeps the one it was stored with", () => {
    for (const componentType of ["HostMetricChart", "", "chart"]) {
      expect(isDashboardComponentType(componentType)).toBe(false);
      expect(
        getStoredWidgetMinimumSize({ componentType, stored: size(6, 3) }),
      ).toEqual(size(6, 3));
    }
  });
});
