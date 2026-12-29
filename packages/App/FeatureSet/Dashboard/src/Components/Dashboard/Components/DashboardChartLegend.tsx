import React, { FunctionComponent, ReactElement } from "react";
import { LEGEND_LINE_CLASS_NAME } from "Common/UI/Components/Charts/ChartGroup/ChartRoom";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";

/*
 * What each color of a log or a trace chart stands for, over its plot. It
 * wraps onto a second line, a name longer than the widget is wide cut at the
 * line's end, and in a short widget (DashboardWidgetRoom) keeps to one that
 * scrolls sideways: the second was a third of the plot.
 */
export interface DashboardChartLegendEntry {
  key: string;
  // As the reader reads it.
  label: string;
  color: string;
}

export interface ComponentProps {
  entries: Array<DashboardChartLegendEntry>;
}

export const DASHBOARD_CHART_LEGEND_TEST_ID: string = "dashboard-chart-legend";

const DashboardChartLegend: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { isShort }: DashboardWidgetRoom = useDashboardWidgetRoom();

  return (
    <div
      className={`px-1 pb-1 ${
        isShort
          ? LEGEND_LINE_CLASS_NAME
          : "flex flex-wrap items-center gap-x-3 gap-y-0.5"
      }`}
      data-testid={DASHBOARD_CHART_LEGEND_TEST_ID}
    >
      {props.entries.map((entry: DashboardChartLegendEntry): ReactElement => {
        return (
          <div
            key={entry.key}
            className={`flex items-center gap-1 ${
              isShort ? "shrink-0" : "min-w-0 max-w-full"
            }`}
          >
            <span
              className="inline-block h-2 w-2 shrink-0 rounded-[2px]"
              style={{ backgroundColor: entry.color }}
            />
            <span
              className="max-w-[180px] truncate text-xs text-gray-500"
              title={entry.label}
            >
              {entry.label}
            </span>
          </div>
        );
      })}
    </div>
  );
};

export default DashboardChartLegend;
