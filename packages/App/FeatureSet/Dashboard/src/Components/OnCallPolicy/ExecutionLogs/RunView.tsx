import ObjectID from "Common/Types/ObjectID";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import ExecutionLogTimelineTable from "./ExecutionLogsTimelineTable";
import RunSummary from "./RunSummary";
import useTimelineSummary, { TimelineSummary } from "./UseTimelineSummary";

/*
 * AN ON-CALL RUN'S OWN PAGE, under On-Call > Execution Logs and under its
 * policy alike: what it was about (RunSummary, #16336), then everybody it
 * paged, step by step.
 */

export interface ComponentProps {
  executionLogId: ObjectID;
}

const RunView: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const summary: TimelineSummary = useTimelineSummary();

  return (
    <Fragment>
      <RunSummary
        executionLogId={props.executionLogId}
        refresher={summary.refresher}
      />
      <ExecutionLogTimelineTable
        onCallPolicyExecutionLogId={props.executionLogId}
        onRead={summary.onTimelineRead}
      />
    </Fragment>
  );
};

export default RunView;
