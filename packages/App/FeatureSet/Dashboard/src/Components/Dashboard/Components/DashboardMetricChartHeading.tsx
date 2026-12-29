import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import Color from "Common/Types/Color";
import Pill from "Common/UI/Components/Pill/Pill";
import {
  FollowedMonitor,
  FollowedMonitorStatus,
} from "../Utils/UseFollowedMonitorStatus";
import DashboardWidgetLine from "./DashboardWidgetLine";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";

export const FOLLOWED_STATUS_TEST_ID: string = "dashboard-followed-status";

/*
 * The heading over a metric chart and over a data source chart: the title
 * and description the widget was given, each on one line, and the chart's
 * own actions at the line's end.
 *
 * A short widget (DashboardWidgetRoom) gives the description's line to the
 * plot: it is under the pointer, with the title.
 *
 * While the monitor the chart follows is not operational (issue #16498), its
 * status stands beside the title, as a list's row says one. The heading of
 * such a chart is as tall without it, so the plot never moves. The lines
 * keep their colors: a series' color says which one it is.
 */
export interface ComponentProps {
  title?: string | undefined;
  description?: string | undefined;
  followedMonitor?: FollowedMonitor | undefined;
  actions?: ReactNode | undefined;
}

const DashboardMetricChartHeading: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { isShort }: DashboardWidgetRoom = useDashboardWidgetRoom();
  const status: FollowedMonitorStatus | null =
    props.followedMonitor?.status || null;

  if (!props.title && !props.description && !status && !props.actions) {
    return <></>;
  }

  const isDescriptionFolded: boolean = Boolean(
    isShort && props.title && props.description,
  );

  return (
    <div
      className={`px-1 pt-0 pb-1 mb-0.5 border-b border-gray-100 flex-shrink-0 flex items-center justify-between gap-2 ${
        props.followedMonitor?.isFollowed ? "min-h-7" : ""
      }`}
    >
      <div className="min-w-0 flex-1">
        {props.title && (
          <DashboardWidgetLine
            as="h3"
            text={props.title}
            className="truncate text-sm font-semibold text-gray-800 tracking-tight"
            title={
              isDescriptionFolded
                ? `${props.title}\n${props.description}`
                : props.title
            }
          />
        )}
        {props.description && !isDescriptionFolded && (
          <DashboardWidgetLine
            as="p"
            text={props.description}
            className="mt-0.5 truncate text-xs text-gray-500"
            title={props.description}
          />
        )}
      </div>
      {status ? (
        <Pill
          text={status.name}
          isUserContent={true}
          color={status.color ? new Color(status.color) : undefined}
          className="min-w-[4rem] shrink"
          dataTestId={FOLLOWED_STATUS_TEST_ID}
        />
      ) : null}
      {props.actions}
    </div>
  );
};

export default DashboardMetricChartHeading;
