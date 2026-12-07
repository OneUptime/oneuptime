import React, { FunctionComponent, ReactElement } from "react";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";

export const SECURITY_EVENTS_LIST_HEADER_TEST_ID: string =
  "security-events-list-header";
export const SECURITY_EVENTS_SORT_TIME_TEST_ID: string =
  "security-events-sort-time";

export interface SecurityEventListHeaderProps {
  sortOrder: SortOrder;
  onToggleTimeSort: () => void;
  // Mirrors TelemetryViewer's leading row checkbox slot so columns align flush.
  hasBulkSelection?: boolean | undefined;
}

const SORT_BUTTON_CLASS_NAME: string =
  "group/sort -ms-1.5 inline-flex cursor-pointer items-center gap-1 whitespace-nowrap rounded px-1.5 py-0.5 text-xs font-medium text-gray-900 transition-colors duration-150 hover:bg-gray-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11";

/*
 * Column header bar aligned directly above `SecurityEventListRow` rows:
 *   - Leading bulk checkbox spacer (`w-8`) + severity dot spacer (`w-2`)
 *   - Sortable `Time` button (`aria-sort="descending" | "ascending"`)
 *   - `Event` label over the severity, class name, and message
 */
const SecurityEventListHeader: FunctionComponent<
  SecurityEventListHeaderProps
> = (props: SecurityEventListHeaderProps): ReactElement => {
  const translator: Translator = useTranslator();
  const isDescending: boolean = props.sortOrder === SortOrder.Descending;

  return (
    <div
      data-testid={SECURITY_EVENTS_LIST_HEADER_TEST_ID}
      className="flex items-center border-b border-gray-200 bg-gray-50 px-4 py-2 text-xs font-medium text-gray-500"
    >
      {/* Spacer matching TelemetryViewer's row selection checkbox (pl-4 + w-4). */}
      {props.hasBulkSelection && (
        <span aria-hidden="true" className="w-8 flex-shrink-0" />
      )}

      <div className="flex min-w-0 flex-1 items-center gap-3">
        {/* Spacer matching SecurityEventListRow's severity dot. */}
        <span aria-hidden="true" className="h-2 w-2 flex-shrink-0" />

        <div className="flex flex-shrink-0 items-center sm:w-[10.5rem]">
          <button
            type="button"
            data-testid={SECURITY_EVENTS_SORT_TIME_TEST_ID}
            aria-sort={isDescending ? "descending" : "ascending"}
            onClick={props.onToggleTimeSort}
            className={SORT_BUTTON_CLASS_NAME}
          >
            <span>{translator.translateText("Time")}</span>
            <Icon
              icon={isDescending ? IconProp.ArrowDown : IconProp.ArrowUp}
              aria-hidden="true"
              className="h-3.5 w-3.5 flex-none text-indigo-600"
            />
          </button>
        </div>

        <div className="min-w-0 flex-1 truncate">
          <span>{translator.translateText("Event")}</span>
        </div>
      </div>
    </div>
  );
};

export default SecurityEventListHeader;
