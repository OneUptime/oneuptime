import EventHistoryItem, {
  ComponentProps as ItemComponentProps,
} from "../EventItem/EventItem";
import OneUptimeDate from "../../../Types/Date";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  date: Date;
  items: Array<ItemComponentProps>;
  isLastItem?: boolean | undefined;
}

const EventHistoryDayList: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <div
      className={`flex flex-col gap-2.5 md:flex-row md:items-start md:gap-6 ${
        props.isLastItem ? "pb-2" : "mb-6 border-b border-gray-200 pb-6"
      }`}
    >
      <div className="shrink-0 text-sm font-medium text-gray-500 md:w-36 md:pt-5">
        {OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          props.date,
          true,
        )}
      </div>
      <div className="min-w-0 flex-1 [&>*:first-child]:mt-0 [&>*:last-child]:mb-0">
        {props.items.map((item: ItemComponentProps, i: number) => {
          return <EventHistoryItem key={i} {...item} />;
        })}
      </div>
    </div>
  );
};

export default EventHistoryDayList;
