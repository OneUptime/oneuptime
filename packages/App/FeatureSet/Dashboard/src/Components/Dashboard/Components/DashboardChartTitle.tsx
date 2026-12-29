import React, { FunctionComponent, ReactElement } from "react";
import { DashboardWidgetTimeRangeZoomHandlers } from "../Utils/DashboardWidgetTimeRangeZoom";
import DashboardWidgetLine from "./DashboardWidgetLine";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";
import DashboardWidgetZoomHint from "./DashboardWidgetZoomHint";

/*
 * The title over a log chart, a trace chart or table, or a flow of security
 * events, and the zoom's hint at its end where the chart zooms.
 *
 * In a short widget (DashboardWidgetRoom) the title keeps to one line, and
 * in a narrow one to two, whole under the pointer either way. In a narrow
 * one it has its line to itself: the hint keeps its place while it is not
 * shown, and left a title of two words no room for the second.
 */
export interface ComponentProps {
  title: string;
  zoom?: DashboardWidgetTimeRangeZoomHandlers | undefined;
  isChartShown?: boolean | undefined;
}

const DashboardChartTitle: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { isShort, isNarrow }: DashboardWidgetRoom = useDashboardWidgetRoom();

  return (
    <div className="mb-1 flex items-baseline gap-2 px-1">
      {isShort || isNarrow ? (
        <DashboardWidgetLine
          text={props.title}
          title={props.title}
          className={`min-w-0 text-sm font-medium text-gray-700 ${
            isShort ? "truncate" : "line-clamp-2"
          }`}
        />
      ) : (
        <div className="min-w-0 text-sm font-medium text-gray-700">
          {props.title}
        </div>
      )}
      {props.zoom && !isNarrow ? (
        <DashboardWidgetZoomHint
          zoom={props.zoom}
          isChartShown={Boolean(props.isChartShown)}
          className="ml-auto"
        />
      ) : null}
    </div>
  );
};

export default DashboardChartTitle;
