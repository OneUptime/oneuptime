import React, { FunctionComponent, ReactElement } from "react";
import DashboardWidgetLine from "./DashboardWidgetLine";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";

/*
 * The line above a list, a log stream or a map: the widget's title, and
 * what it holds beside it - "12 pods", "1 offline · 2 degraded".
 *
 * A title wraps where the widget has the room for it. In a short one
 * (DashboardWidgetRoom) it keeps to one line and in a narrow one to two, cut
 * at its own end and whole under the pointer: every line more would take a
 * row from the list. Either way it reads the way its words are written
 * (DashboardWidgetLine). What the widget holds is never cut and stays on one
 * line - squeezed by a long title in a narrow widget, "3 sites" broke in two
 * - and in a narrow one it says less, so the title keeps its words: a list's
 * number alone, the worst of a map's sites.
 */
export const DASHBOARD_WIDGET_HEADER_TITLE_CLASS_NAME: string =
  "text-xs font-medium text-gray-500 uppercase tracking-wider";

export interface ComponentProps {
  title: string;
  summary?: string | undefined;
  // What a narrow widget says of it: "12", "1 offline".
  narrowSummary?: string | undefined;
  summaryTestId?: string | undefined;
}

const DashboardWidgetHeader: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { isShort, isNarrow }: DashboardWidgetRoom = useDashboardWidgetRoom();
  const isSummaryShortened: boolean =
    isNarrow &&
    props.narrowSummary !== undefined &&
    props.narrowSummary !== props.summary;

  let titleRoomClassName: string = "break-words";

  if (isShort) {
    titleRoomClassName = "truncate";
  } else if (isNarrow) {
    titleRoomClassName = "line-clamp-2";
  }

  return (
    <div
      className={`flex items-center justify-between gap-2 px-1 ${
        isShort ? "mb-1" : "mb-2"
      }`}
    >
      <DashboardWidgetLine
        as="span"
        text={props.title}
        title={isShort || isNarrow ? props.title : undefined}
        className={`min-w-0 ${titleRoomClassName} ${DASHBOARD_WIDGET_HEADER_TITLE_CLASS_NAME}`}
      />
      {props.summary ? (
        <span
          className="shrink-0 whitespace-nowrap text-xs text-gray-500 tabular-nums"
          data-testid={props.summaryTestId}
          title={isSummaryShortened ? props.summary : undefined}
        >
          {isSummaryShortened ? props.narrowSummary : props.summary}
        </span>
      ) : null}
    </div>
  );
};

export default DashboardWidgetHeader;
