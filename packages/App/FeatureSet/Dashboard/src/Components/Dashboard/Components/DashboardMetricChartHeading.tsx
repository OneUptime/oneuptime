import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import DashboardWidgetLine from "./DashboardWidgetLine";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";

/*
 * The heading over a metric chart and over a data source chart: the title
 * and description the widget was given, each on one line, and the chart's
 * own actions at the line's end.
 *
 * A short widget (DashboardWidgetRoom) gives the description's line to the
 * plot: it is under the pointer, with the title.
 */
export interface ComponentProps {
  title?: string | undefined;
  description?: string | undefined;
  actions?: ReactNode | undefined;
}

const DashboardMetricChartHeading: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { isShort }: DashboardWidgetRoom = useDashboardWidgetRoom();

  if (!props.title && !props.description && !props.actions) {
    return <></>;
  }

  const isDescriptionFolded: boolean = Boolean(
    isShort && props.title && props.description,
  );

  return (
    <div className="px-1 pt-0 pb-1 mb-0.5 border-b border-gray-100 flex-shrink-0 flex items-center justify-between gap-2">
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
      {props.actions}
    </div>
  );
};

export default DashboardMetricChartHeading;
