import React from "react";
import { fireEvent, render, screen } from "@testing-library/react-native";
import { describe, expect, test } from "@jest/globals";
import MonitorUptimeCard, {
  computeDurationsUptime,
  formatUptimePercentage,
} from "./MonitorUptimeCard";
import { lightColors } from "../theme/colors";
import type {
  MonitorUptimeSummaryData,
  MonitorUptimeSummaryStatusData,
} from "../api/monitors";

const STATUSES: MonitorUptimeSummaryStatusData[] = [
  {
    id: "st-op",
    name: "Operational",
    color: "#10b981",
    isOperationalState: true,
    isOfflineState: false,
    priority: 1,
  },
  {
    id: "st-deg",
    name: "Degraded",
    color: "#f59e0b",
    isOperationalState: false,
    isOfflineState: false,
    priority: 2,
  },
  {
    id: "st-off",
    name: "Offline",
    color: "#ef4444",
    isOperationalState: false,
    isOfflineState: true,
    priority: 3,
  },
];

function makeSummary(
  overrides: Partial<MonitorUptimeSummaryData> = {},
): MonitorUptimeSummaryData {
  return {
    monitorId: "monitor-1",
    timezone: "UTC",
    generatedAt: "2026-11-30T12:00:00.000Z",
    startDate: "2026-11-26T00:00:00.000Z",
    endDate: "2026-11-30T12:00:00.000Z",
    isComplete: true,
    completeFrom: null,
    statuses: STATUSES,
    windows: [
      {
        key: "24h",
        startDate: "2026-11-29T12:00:00.000Z",
        endDate: "2026-11-30T12:00:00.000Z",
        windowSeconds: 86400,
        coveredSeconds: 86400,
        statusDurations: [{ monitorStatusId: "st-op", seconds: 86400 }],
      },
      {
        key: "7d",
        startDate: "2026-11-23T12:00:00.000Z",
        endDate: "2026-11-30T12:00:00.000Z",
        windowSeconds: 604800,
        coveredSeconds: 604800,
        statusDurations: [
          { monitorStatusId: "st-op", seconds: 604500 },
          { monitorStatusId: "st-off", seconds: 300 },
        ],
      },
      {
        key: "30d",
        startDate: "2026-10-31T12:00:00.000Z",
        endDate: "2026-11-30T12:00:00.000Z",
        windowSeconds: 2592000,
        coveredSeconds: 0,
        statusDurations: [],
      },
    ],
    buckets: [
      {
        bucketStart: "2026-11-26T00:00:00.000Z",
        bucketEnd: "2026-11-27T00:00:00.000Z",
        daySeconds: 86400,
        coveredSeconds: 0,
        statusDurations: [],
      },
      {
        bucketStart: "2026-11-27T00:00:00.000Z",
        bucketEnd: "2026-11-28T00:00:00.000Z",
        daySeconds: 86400,
        coveredSeconds: 0,
        monitoringOffSeconds: 86400,
        statusDurations: [],
      },
      {
        bucketStart: "2026-11-28T00:00:00.000Z",
        bucketEnd: "2026-11-29T00:00:00.000Z",
        daySeconds: 86400,
        coveredSeconds: 86400,
        statusDurations: [
          { monitorStatusId: "st-op", seconds: 85800 },
          { monitorStatusId: "st-deg", seconds: 600 },
        ],
      },
      {
        bucketStart: "2026-11-29T00:00:00.000Z",
        bucketEnd: "2026-11-30T00:00:00.000Z",
        daySeconds: 86400,
        coveredSeconds: 86400,
        statusDurations: [
          { monitorStatusId: "st-op", seconds: 86100 },
          { monitorStatusId: "st-off", seconds: 300 },
        ],
      },
      {
        bucketStart: "2026-11-30T00:00:00.000Z",
        bucketEnd: "2026-11-30T12:00:00.000Z",
        daySeconds: 43200,
        coveredSeconds: 43200,
        statusDurations: [{ monitorStatusId: "st-op", seconds: 43200 }],
      },
    ],
    ...overrides,
  };
}

describe("formatUptimePercentage & computeDurationsUptime", () => {
  test("reserves 100% strictly for zero downtime and caps tiny downtime at 99.999%", () => {
    expect(formatUptimePercentage(100, 0)).toBe("100%");
    expect(formatUptimePercentage(99.9999, 1)).toBe("99.999%");
    expect(formatUptimePercentage(99.95, 43)).toBe("99.95%");
    expect(formatUptimePercentage(98, 1728)).toBe("98%");
  });

  test("reports No data rather than 100% when coveredSeconds is zero", () => {
    const result: ReturnType<typeof computeDurationsUptime> =
      computeDurationsUptime(0, [], new Set(["st-off"]));
    expect(result.hasData).toBe(false);
    expect(result.uptimePercent).toBeNull();
    expect(result.valueText).toBe("No data");
  });
});

describe("MonitorUptimeCard", () => {
  test("renders 24h, 7d, and 30d rolling windows without turning no-data into 100%", async () => {
    await render(<MonitorUptimeCard summary={makeSummary()} />);

    expect(screen.getByTestId("monitor-uptime-window-24h")).toHaveTextContent(
      /100%/,
    );
    expect(screen.getByTestId("monitor-uptime-window-24h")).toHaveTextContent(
      /No downtime/,
    );
    expect(screen.getByTestId("monitor-uptime-window-7d")).toHaveTextContent(
      /99\.95%/,
    );
    expect(screen.getByTestId("monitor-uptime-window-7d")).toHaveTextContent(
      /Down 5m/,
    );
    expect(screen.getByTestId("monitor-uptime-window-30d")).toHaveTextContent(
      /No data/,
    );
  });

  test("colors bars by operational, degraded, offline, monitoring-off, and no-data state", async () => {
    await render(<MonitorUptimeCard summary={makeSummary()} />);

    expect(screen.getByTestId("monitor-uptime-bar-0")).toHaveStyle({
      backgroundColor: lightColors.borderDefault,
    });
    expect(screen.getByTestId("monitor-uptime-bar-1")).toHaveStyle({
      backgroundColor: lightColors.textTertiary,
    });
    expect(screen.getByTestId("monitor-uptime-bar-2")).toHaveStyle({
      backgroundColor: lightColors.statusWarning,
    });
    expect(screen.getByTestId("monitor-uptime-bar-3")).toHaveStyle({
      backgroundColor: lightColors.statusError,
    });
    expect(screen.getByTestId("monitor-uptime-bar-4")).toHaveStyle({
      backgroundColor: lightColors.statusSuccess,
    });
  });

  test("marks bars before completeFrom as no-data when summary is incomplete", async () => {
    await render(
      <MonitorUptimeCard
        summary={makeSummary({
          isComplete: false,
          completeFrom: "2026-11-30T00:00:00.000Z",
        })}
      />,
    );

    expect(screen.getByTestId("monitor-uptime-bar-3")).toHaveStyle({
      backgroundColor: lightColors.borderDefault,
    });
    expect(screen.getByTestId("monitor-uptime-bar-4")).toHaveStyle({
      backgroundColor: lightColors.statusSuccess,
    });
  });

  test("tapping a day bar reveals its detail summary and tapping again dismisses it", async () => {
    await render(<MonitorUptimeCard summary={makeSummary()} />);

    expect(screen.queryByTestId("monitor-uptime-day-detail")).toBeNull();

    await fireEvent.press(screen.getByTestId("monitor-uptime-bar-3"));
    expect(screen.getByTestId("monitor-uptime-day-detail")).toHaveTextContent(
      /Down 5m/,
    );

    await fireEvent.press(screen.getByTestId("monitor-uptime-bar-3"));
    expect(screen.queryByTestId("monitor-uptime-day-detail")).toBeNull();
  });
});
