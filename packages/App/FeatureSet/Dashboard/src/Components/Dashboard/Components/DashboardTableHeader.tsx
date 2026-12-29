import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import DashboardWidgetLine from "./DashboardWidgetLine";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";

/*
 * THE HEADER OF A TABLE WIDGET: ITS TITLE, ITS CONTROLS AND ITS ROW COUNT.
 *
 * The title and the table's controls (the row search and the count) share a
 * line while there is room for both, and the controls move under the title
 * when there is not, at its start. A table is as narrow as a phone's screen
 * on a board that shows its widgets one under another, and there the 14rem
 * search squeezed the title out of sight, its description one word a line.
 *
 * A short widget (DashboardWidgetRoom) has one line for all of it: the title
 * is cut at its own end, whole under the pointer with its description, and a
 * narrow one says the count as a number.
 */
export const DASHBOARD_TABLE_HEADER_TEST_ID: string = "dashboard-table-header";
export const DASHBOARD_TABLE_TITLE_TEST_ID: string = "dashboard-table-title";
export const DASHBOARD_TABLE_CONTROLS_TEST_ID: string =
  "dashboard-table-controls";

export interface ComponentProps {
  title?: string | undefined;
  description?: string | undefined;
  // How many rows it shows: "12 rows", "3 of 12 rows".
  rowCount: ReactNode;
  // The same as plain words, and as a number alone, for a narrow widget.
  rowCountText: string;
  rowCountNumber: string;
  // What stands before the count: the search, a mark.
  controls?: ReactNode | undefined;
}

const DashboardTableHeader: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { isShort, isNarrow }: DashboardWidgetRoom = useDashboardWidgetRoom();
  const isTitled: boolean = Boolean(props.title || props.description);
  const tooltip: string = [props.title, props.description]
    .filter(Boolean)
    .join("\n");

  return (
    <div
      className={`flex flex-shrink-0 justify-between gap-x-3 ${
        isShort
          ? "items-center px-1 pb-1"
          : `items-start gap-y-2 px-2 pt-2 pb-2${
              props.controls ? " flex-wrap" : ""
            }`
      }`}
      data-testid={DASHBOARD_TABLE_HEADER_TEST_ID}
    >
      <div
        className={`min-w-0 flex-1 ${isTitled ? "basis-40" : ""}`}
        data-testid={DASHBOARD_TABLE_TITLE_TEST_ID}
      >
        {props.title && (
          <DashboardWidgetLine
            as="h3"
            text={props.title}
            className="text-sm font-semibold text-gray-700 tracking-tight truncate"
            title={isShort ? tooltip : undefined}
          />
        )}
        {/*
         * The description, read the way its words are written (#7092): it
         * wraps, so an English one on an Arabic or Persian board starts
         * each of its lines at its own start, and ends at its own end.
         */}
        {props.description && !(isShort && props.title) && (
          <DashboardWidgetLine
            as="p"
            text={props.description}
            className={
              isShort
                ? "text-xs text-gray-400 truncate"
                : "mt-0.5 text-xs text-gray-400 whitespace-normal"
            }
            title={isShort ? tooltip : undefined}
          />
        )}
      </div>
      <div
        className={`flex max-w-full items-center gap-3 ${
          props.controls ? "min-w-0" : "flex-shrink-0"
        }`}
        data-testid={DASHBOARD_TABLE_CONTROLS_TEST_ID}
      >
        {props.controls}
        <span
          className="text-xs text-gray-500 tabular-nums whitespace-nowrap"
          title={isShort && isNarrow ? props.rowCountText : undefined}
        >
          {isShort && isNarrow ? props.rowCountNumber : props.rowCount}
        </span>
      </div>
    </div>
  );
};

export default DashboardTableHeader;
