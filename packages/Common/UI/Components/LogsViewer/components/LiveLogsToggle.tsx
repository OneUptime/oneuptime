import React, { FunctionComponent, ReactElement } from "react";
import { LiveLogsOptions } from "../types";
import TelemetryLiveToggle from "../../TelemetryViewer/components/TelemetryLiveToggle";

export type LiveLogsToggleProps = LiveLogsOptions;

const LiveLogsToggle: FunctionComponent<LiveLogsToggleProps> = (
  props: LiveLogsToggleProps,
): ReactElement => {
  return <TelemetryLiveToggle {...props} />;
};

export default LiveLogsToggle;
