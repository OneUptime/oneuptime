import OneUptimeDate from "Common/Types/Date";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * A moment in the summary at the top of a run's page, or of a page of yours:
 * the whole date, as any details card writes one, or a dash. When a run was
 * triggered is its created time, which a details card would otherwise put
 * in its small ID line.
 */
export interface ComponentProps {
  at: Date | undefined;
}

const SummaryTime: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  if (!props.at) {
    return <EmptyValue />;
  }

  return (
    <time dateTime={OneUptimeDate.toString(props.at)}>
      {OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(props.at)}
    </time>
  );
};

export default SummaryTime;
