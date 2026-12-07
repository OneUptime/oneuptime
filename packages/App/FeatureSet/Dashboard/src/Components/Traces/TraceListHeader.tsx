import React, { FunctionComponent, ReactElement } from "react";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { TraceSortField } from "Common/Types/Telemetry/TraceSort";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";

export const TRACES_LIST_HEADER_TEST_ID: string = "traces-list-header";
export const TRACES_SORT_DURATION_TEST_ID: string = "traces-sort-duration";
export const TRACES_SORT_TIME_TEST_ID: string = "traces-sort-time";

export interface TraceListHeaderProps {
  sortField: TraceSortField;
  sortOrder: SortOrder;
  onSortChange: (field: TraceSortField) => void;
}

const SORT_BUTTON_BASE_CLASS_NAME: string =
  "group/sort -me-1.5 inline-flex cursor-pointer items-center gap-1 whitespace-nowrap rounded px-1.5 py-0.5 text-xs font-medium transition-colors duration-150 hover:bg-gray-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11";

/*
 * Column header bar aligned directly above `TraceRow` rows:
 *   - Left: status-dot spacer (`w-2`) + `Span` label flush with the service pill
 *   - Right: sortable `Duration` (`sm:w-44` = `w-24` sparkbar + `gap-4` + `w-16` value),
 *     sortable `Time` (`md:w-24` matching the relative-time column, kept visible on
 *     narrower screens so tablet/phone readers can still toggle newest/oldest), and a
 *     `w-4` spacer matching the row chevron.
 */
const TraceListHeader: FunctionComponent<TraceListHeaderProps> = (
  props: TraceListHeaderProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const renderSortButton: (options: {
    field: TraceSortField;
    label: string | undefined;
    testId: string;
  }) => ReactElement = (options: {
    field: TraceSortField;
    label: string | undefined;
    testId: string;
  }): ReactElement => {
    const isSorted: boolean = props.sortField === options.field;
    const ariaSort: "ascending" | "descending" | "none" = isSorted
      ? props.sortOrder === SortOrder.Descending
        ? "descending"
        : "ascending"
      : "none";
    const sortIcon: IconProp = !isSorted
      ? IconProp.ArrowUpDown
      : props.sortOrder === SortOrder.Descending
        ? IconProp.ArrowDown
        : IconProp.ArrowUp;

    return (
      <button
        type="button"
        data-testid={options.testId}
        aria-sort={ariaSort}
        onClick={() => {
          props.onSortChange(options.field);
        }}
        className={`${SORT_BUTTON_BASE_CLASS_NAME} ${
          isSorted ? "text-gray-900" : "text-gray-500 hover:text-gray-900"
        }`}
      >
        <span>{options.label}</span>
        <Icon
          icon={sortIcon}
          aria-hidden="true"
          className={`h-3.5 w-3.5 flex-none transition-colors ${
            isSorted
              ? "text-indigo-600"
              : "text-gray-400 group-hover/sort:text-gray-600"
          }`}
        />
      </button>
    );
  };

  return (
    <div
      data-testid={TRACES_LIST_HEADER_TEST_ID}
      className="flex items-center gap-4 border-b border-gray-200 bg-gray-50 px-5 py-2 text-xs font-medium text-gray-500"
    >
      {/* Spacer matching TraceRow's status dot so "Span" starts flush with the service pill. */}
      <span aria-hidden="true" className="h-2 w-2 flex-shrink-0" />

      <div className="min-w-0 flex-1 truncate">
        <span>{translator.translateText("Span")}</span>
      </div>

      <div className="flex flex-shrink-0 items-center gap-3 sm:gap-4">
        {/* Matches TraceRow's sparkbar (w-24) + gap-4 + duration value (w-16) = 11rem (w-44). */}
        <div className="flex items-center justify-end sm:w-44">
          {renderSortButton({
            field: TraceSortField.Duration,
            label: translator.translateText("Duration"),
            testId: TRACES_SORT_DURATION_TEST_ID,
          })}
        </div>

        {/* Matches TraceRow's relative time (w-24) from md up; stays visible on small screens too. */}
        <div className="flex items-center justify-end md:w-24">
          {renderSortButton({
            field: TraceSortField.StartTime,
            label: translator.translateText("Time"),
            testId: TRACES_SORT_TIME_TEST_ID,
          })}
        </div>

        {/* Spacer matching TraceRow's expand chevron. */}
        <span aria-hidden="true" className="h-4 w-4 flex-shrink-0" />
      </div>
    </div>
  );
};

export default TraceListHeader;
