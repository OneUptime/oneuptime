import React, { FunctionComponent, ReactElement } from "react";
import RangeStartAndEndDateTime from "../../../../Types/Time/RangeStartAndEndDateTime";
import TelemetryTimeRangePicker, {
  TIME_RANGE_DROPDOWN_WIDTH_IN_PX,
} from "../../TelemetryViewer/components/TelemetryTimeRangePicker";

export interface LogTimeRangePickerProps {
  value: RangeStartAndEndDateTime;
  onChange: (value: RangeStartAndEndDateTime) => void;
  /*
   * False while the viewer follows a zoom offered around it (see
   * useViewerTimeRangeZoom): whoever offers that zoom shows its "Reset
   * zoom", and a second one here would only repeat it.
   */
  showResetZoom?: boolean | undefined;
}

// Matches the Tailwind `w-72` on the rendered dropdown (18rem).
export const LOG_TIME_RANGE_DROPDOWN_WIDTH_IN_PX: number =
  TIME_RANGE_DROPDOWN_WIDTH_IN_PX;

export const LOG_TIME_RANGE_PICKER_TEST_ID_PREFIX: string =
  "log-time-range-picker";

/*
 * Shares TelemetryViewer's TelemetryTimeRangePicker (#11684) while preserving
 * the log-time-range-picker test ID prefix for existing callers and tests.
 */
const LogTimeRangePicker: FunctionComponent<LogTimeRangePickerProps> = (
  props: LogTimeRangePickerProps,
): ReactElement => {
  return (
    <TelemetryTimeRangePicker
      value={props.value}
      onChange={props.onChange}
      showResetZoom={props.showResetZoom}
      dataTestIdPrefix={LOG_TIME_RANGE_PICKER_TEST_ID_PREFIX}
    />
  );
};

export default LogTimeRangePicker;
