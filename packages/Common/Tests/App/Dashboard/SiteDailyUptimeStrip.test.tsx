/** @timezone UTC */

import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import React from "react";
import SiteDailyUptimeStrip from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteDailyUptimeStrip";
import OneUptimeDate from "../../../Types/Date";
import { DailyUptimeEntry } from "../../../Utils/NetworkSite/SiteUptimeUtil";

/*
 * A network site's thirty days, one bar each. Every bar is as wide as the next
 * and the dates under them start and end with them, as on every other strip of
 * day bars (#14992).
 */

const FIRST_DAY: Date = new Date("2026-11-13T00:00:00.000Z");

const entry: (
  index: number,
  reading?: Partial<DailyUptimeEntry>,
) => DailyUptimeEntry = (
  index: number,
  reading?: Partial<DailyUptimeEntry>,
): DailyUptimeEntry => {
  const dayStart: Date = OneUptimeDate.addRemoveDays(FIRST_DAY, index);

  return {
    dayStart: dayStart,
    dayEnd: OneUptimeDate.addRemoveDays(dayStart, 1),
    uptimePercent: 100,
    downtimeInMs: 0,
    maintenanceInMs: 0,
    isFullyMaintained: false,
    hasTimelineCoverage: true,
    ...reading,
  };
};

const month: () => Array<DailyUptimeEntry> = (): Array<DailyUptimeEntry> => {
  return Array.from({ length: 30 }, (_value: unknown, index: number) => {
    return entry(index);
  });
};

const barsOf: (box: HTMLElement) => Array<HTMLElement> = (
  box: HTMLElement,
): Array<HTMLElement> => {
  return Array.from(box.querySelectorAll<HTMLElement>(".day-bar"));
};

afterEach(() => {
  cleanup();
});

describe("SiteDailyUptimeStrip", () => {
  test("draws one bar a day, oldest first, and stands the dates in the same column", () => {
    render(<SiteDailyUptimeStrip entries={month()} />);

    const column: HTMLElement = screen.getByTestId("site-daily-uptime-strip");
    const bars: Array<HTMLElement> = barsOf(column);

    expect(bars).toHaveLength(30);
    expect(
      bars.map((bar: HTMLElement): string => {
        return bar.style.getPropertyValue("--day-bar-index");
      }),
    ).toEqual(
      bars.map((_bar: HTMLElement, index: number): string => {
        return index.toString();
      }),
    );
    expect(bars[0]).toHaveAttribute("title", "Nov 13, 2026 — 100.00% uptime");
    expect(bars[29]).toHaveAttribute("title", "Dec 12, 2026 — 100.00% uptime");

    // The column and the strip in it are measured alike.
    for (const box of [column, bars[0]!.parentElement!]) {
      expect(box.style.getPropertyValue("--day-bars-count")).toBe("30");
      expect(box.style.getPropertyValue("--day-bars-gap-asked")).toBe("3px");
    }

    expect(within(column).getByText("Nov 13, 2026")).toBeInTheDocument();
    expect(within(column).getByText("Today")).toBeInTheDocument();
  });

  test("runs left to right on a page read from the right, the dates with it", () => {
    render(
      <div dir="rtl">
        <SiteDailyUptimeStrip entries={month()} />
      </div>,
    );

    expect(screen.getByTestId("site-daily-uptime-strip")).toHaveAttribute(
      "dir",
      "ltr",
    );
  });

  test("tells a good day, a poor one, a day down, one of maintenance and one before the history apart", () => {
    render(
      <SiteDailyUptimeStrip
        entries={[
          entry(0, { hasTimelineCoverage: false, uptimePercent: null }),
          entry(1, { isFullyMaintained: true, uptimePercent: null }),
          entry(2, { uptimePercent: 40 }),
          entry(3, { uptimePercent: 98 }),
          entry(4),
        ]}
      />,
    );

    const bars: Array<HTMLElement> = barsOf(
      screen.getByTestId("site-daily-uptime-strip"),
    );

    expect(bars[0]).toHaveClass("border-dashed", "bg-white");
    expect(bars[1]).toHaveClass("bg-amber-200");
    expect(bars[2]).toHaveClass("bg-red-500");
    expect(bars[3]).toHaveClass("bg-amber-400");
    expect(bars[4]).toHaveClass("bg-emerald-500");
  });

  test("draws nothing without a day to draw", () => {
    const { container } = render(<SiteDailyUptimeStrip entries={[]} />);

    expect(container).toBeEmptyDOMElement();
  });
});
