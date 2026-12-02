import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import fs from "fs";
import path from "path";
import React from "react";

jest.mock("recharts", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "recharts",
  ) as Record<string, unknown>;
  return {
    ...actual,
    ResponsiveContainer: ({ children }: { children: React.ReactElement }) => {
      return React.cloneElement(children, {
        width: 600,
        height: 300,
      } as Record<string, unknown>);
    },
  };
});

import SharedChartTooltip from "../../../../UI/Components/Charts/ChartLibrary/Utils/ChartTooltip";
import { prefersReducedMotion } from "../../../../UI/Components/Charts/ChartLibrary/Utils/UsePrefersReducedMotion";
import {
  ChartTooltip as LineChartTooltip,
  LineChart,
} from "../../../../UI/Components/Charts/ChartLibrary/LineChart/LineChart";
import {
  AreaChart,
  ChartTooltip as AreaChartTooltip,
} from "../../../../UI/Components/Charts/ChartLibrary/AreaChart/AreaChart";
import {
  BarChart,
  ChartTooltip as BarChartTooltip,
} from "../../../../UI/Components/Charts/ChartLibrary/BarChart/BarChart";
import ChartGroup, {
  ChartType,
} from "../../../../UI/Components/Charts/ChartGroup/ChartGroup";
import { XAxisAggregateType } from "../../../../UI/Components/Charts/Types/XAxis/XAxis";
import XAxisType from "../../../../UI/Components/Charts/Types/XAxis/XAxisType";
import { YAxisPrecision } from "../../../../UI/Components/Charts/Types/YAxis/YAxis";
import YAxisType from "../../../../UI/Components/Charts/Types/YAxis/YAxisType";
import { DarkModeScan, scanDarkMode } from "../../../Helpers/DarkModeScan";

const UI_DIR: string = path.join(__dirname, "..", "..", "..", "..", "UI");

function readChartSource(relativePath: string): string {
  return fs.readFileSync(path.join(UI_DIR, relativePath), "utf8");
}

afterEach(() => {
  cleanup();
});

describe("Charts dark-mode dot marker ring", () => {
  test("LineChart and AreaChart replace hardcoded stroke-white on Dot with var(--ou-chart-marker-ring)", () => {
    for (const file of [
      "Components/Charts/ChartLibrary/LineChart/LineChart.tsx",
      "Components/Charts/ChartLibrary/AreaChart/AreaChart.tsx",
    ]) {
      const source: string = readChartSource(file);

      expect(source).not.toContain('"stroke-white"');
      expect(source).toContain('stroke="var(--ou-chart-marker-ring, #ffffff)"');
    }
  });
});

describe("Shared ChartTooltip truncation, elevation & dark mode", () => {
  test("LineChart, AreaChart and BarChart all share one ChartTooltip component", () => {
    expect(LineChartTooltip).toBe(SharedChartTooltip);
    expect(AreaChartTooltip).toBe(SharedChartTooltip);
    expect(BarChartTooltip).toBe(SharedChartTooltip);
  });

  test("truncates long category names, uses elevated translucent non-interactive surface, and remaps all colors in Theme.css", () => {
    const longName: string =
      "prod-us-east-1-k8s-node-very-long-pod-name-service-checkout-api-worker-01";

    render(
      <SharedChartTooltip
        active={true}
        label="10:15 AM"
        payload={[
          {
            category: longName,
            value: 98.4,
            index: "10:15 AM",
            color: "indigo",
            payload: {},
          },
        ]}
        valueFormatter={(value: number): string => {
          return `${value}%`;
        }}
      />,
    );

    const tooltip: HTMLElement = screen.getByTestId("chart-tooltip");
    expect(tooltip).toHaveClass(
      "pointer-events-none",
      "max-w-xs",
      "sm:max-w-sm",
      "bg-white/95",
      "backdrop-blur-sm",
      "shadow-lg",
      "ring-1",
      "ring-black/5",
    );

    const categoryEl: HTMLElement = screen.getByText(longName);
    expect(categoryEl).toHaveClass("min-w-0", "truncate");
    expect(categoryEl.parentElement).toHaveClass("min-w-0", "flex-1");

    const valueEl: HTMLElement = screen.getByText("98.4%");
    expect(valueEl).toHaveClass("shrink-0", "tabular-nums");

    // Verify zero dark: utilities and full Theme.css coverage.
    const scan: DarkModeScan = scanDarkMode({
      files: ["Components/Charts/ChartLibrary/Utils/ChartTooltip.tsx"],
    });
    expect(scan.filesUsingDarkVariant).toEqual([]);
    expect(scan.unmapped).toEqual([]);
  });

  test("prefersReducedMotion reads the media query safely", () => {
    const originalMatchMedia: typeof window.matchMedia = window.matchMedia;

    window.matchMedia = jest.fn().mockImplementation(() => {
      return { matches: true };
    }) as unknown as typeof window.matchMedia;
    expect(prefersReducedMotion()).toBe(true);

    window.matchMedia = jest.fn().mockImplementation(() => {
      return { matches: false };
    }) as unknown as typeof window.matchMedia;
    expect(prefersReducedMotion()).toBe(false);

    window.matchMedia = originalMatchMedia;
  });
});

describe("Chart legends have valid HTML semantics and no stray invisible Tab stop", () => {
  const sampleData: Array<Record<string, unknown>> = [
    { time: "10:00", Requests: 10, Errors: 2 },
    { time: "10:05", Requests: 14, Errors: 1 },
  ];

  test.each([
    [
      "LineChart",
      (): React.ReactElement => {
        return (
          <LineChart
            data={sampleData}
            index="time"
            categories={["Requests", "Errors"]}
            enableLegendSlider={false}
          />
        );
      },
    ],
    [
      "AreaChart",
      (): React.ReactElement => {
        return (
          <AreaChart
            data={sampleData}
            index="time"
            categories={["Requests", "Errors"]}
            enableLegendSlider={false}
          />
        );
      },
    ],
    [
      "BarChart",
      (): React.ReactElement => {
        return (
          <BarChart
            data={sampleData}
            index="time"
            categories={["Requests", "Errors"]}
            enableLegendSlider={false}
          />
        );
      },
    ],
  ])(
    "%s renders <li> directly inside <ol> with no stray tabIndex={0} when enableLegendSlider is false",
    (_name: string, renderChart: () => React.ReactElement) => {
      const { container } = render(renderChart());
      const ol: HTMLOListElement | null = container.querySelector("ol");

      expect(ol).not.toBeNull();
      expect(ol).not.toHaveAttribute("tabindex");

      // Only <li> elements may be direct children of <ol> (valid HTML).
      const directChildTags: Array<string> = Array.from(ol!.children).map(
        (child: Element): string => {
          return child.tagName;
        },
      );
      expect(directChildTags).toEqual(["LI", "LI"]);
      expect(ol!.querySelector("[tabindex='0']")).toBeNull();
    },
  );
});

describe("ChartGroup header icon buttons", () => {
  test("Metric Details and Open in Metric Explorer use shared Tooltip, aria-label, focus-visible ring and touch target instead of native title=", () => {
    const onOpenInExplorer: Mock = jest.fn();

    render(
      <ChartGroup
        charts={[
          {
            id: "latency",
            title: "Request Latency",
            type: ChartType.LINE,
            metricInfo: {
              metricName: "http.server.duration",
              aggregationType: "Avg",
            },
            onOpenInExplorer: onOpenInExplorer,
            props: {
              data: [
                {
                  seriesName: "Latency",
                  data: [
                    { x: new Date("2026-11-15T10:00:00.000Z"), y: 12 },
                    { x: new Date("2026-11-15T10:05:00.000Z"), y: 18 },
                  ],
                },
              ],
              xAxis: {
                legend: "Time",
                options: {
                  type: XAxisType.Time,
                  min: new Date("2026-11-15T10:00:00.000Z"),
                  max: new Date("2026-11-15T10:30:00.000Z"),
                  aggregateType: XAxisAggregateType.Average,
                },
              },
              yAxis: {
                legend: "ms",
                options: {
                  type: YAxisType.Number,
                  min: 0,
                  max: "auto",
                  precision: YAxisPrecision.NoDecimals,
                  formatter: (value: number): string => {
                    return String(value);
                  },
                },
              },
              sync: false,
            } as never,
          },
        ]}
      />,
    );

    const detailsButton: HTMLElement = screen.getByRole("button", {
      name: "View metric details",
    });
    const explorerButton: HTMLElement = screen.getByRole("button", {
      name: "Open in Metric Explorer",
    });

    for (const button of [detailsButton, explorerButton]) {
      expect(button).not.toHaveAttribute("title");
      expect(button).toHaveClass(
        "focus-visible:ring-2",
        "focus-visible:ring-indigo-500",
        "[@media(pointer:coarse)]:min-h-11",
        "[@media(pointer:coarse)]:min-w-11",
      );
    }

    fireEvent.mouseEnter(detailsButton);
    expect(screen.getByRole("tooltip")).toHaveTextContent(
      "View metric details",
    );

    fireEvent.click(explorerButton);
    expect(onOpenInExplorer).toHaveBeenCalledTimes(1);
  });
});
