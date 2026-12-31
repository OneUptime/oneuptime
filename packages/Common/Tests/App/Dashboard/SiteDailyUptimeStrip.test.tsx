/** @timezone UTC */

import "@testing-library/jest-dom";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import i18next from "i18next";
import React from "react";
import { initReactI18next } from "react-i18next";
import SiteDailyUptimeStrip from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteDailyUptimeStrip";
import OneUptimeDate from "../../../Types/Date";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import { followLanguageForDates } from "../../../UI/Utils/DateDisplayLanguage";
import { DailyUptimeEntry } from "../../../Utils/NetworkSite/SiteUptimeUtil";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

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

/*
 * What a day's bar says under the pointer is a sentence of the reader's
 * language, and so is the figure in it: a Persian page read "99.95" in Latin
 * digits before its own percent sign (#22106).
 */
describe("a day's uptime on a Persian page", () => {
  beforeAll(async () => {
    await i18next.use(initReactI18next).init({
      lng: "en",
      fallbackLng: "en",
      resources: { fa: { translation: readDashboardLocale("fa") } },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });
    followLanguageForDates(i18next);

    await act(async () => {
      await i18next.changeLanguage("fa");
    });
  });

  afterAll(async () => {
    await act(async () => {
      await i18next.changeLanguage("en");
    });
    setDateDisplayLanguage("en");
  });

  test("is in Persian digits, with the minutes of maintenance and the day", () => {
    render(
      <SiteDailyUptimeStrip
        entries={[
          entry(0, { uptimePercent: 99.95 }),
          entry(1, { uptimePercent: 98.5, maintenanceInMs: 30 * 60 * 1000 }),
        ]}
      />,
    );

    const titles: Array<string> = barsOf(
      screen.getByTestId("site-daily-uptime-strip"),
    ).map((bar: HTMLElement): string => {
      return bar.title;
    });

    expect(titles[0]).toContain("۹۹٫۹۵٪");
    expect(titles[1]).toContain("۹۸٫۵۰٪");
    expect(titles[1]).toContain("۳۰");

    for (const title of titles) {
      expect(title).not.toMatch(/[0-9]/);
    }
  });
});
