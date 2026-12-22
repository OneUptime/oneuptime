import IconProp from "Common/Types/Icon/IconProp";
import TableEmptyState, {
  TableEmptyStateKind,
} from "Common/UI/Components/Table/TableEmptyState";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import React, { FunctionComponent, ReactElement } from "react";
import { TELEMETRY_FIRST_STEPS_GUTTER_CLASS_NAME } from "../Telemetry/TelemetryFirstStepsEmptyState";

/*
 * The Exceptions list came back empty, and only its time window hides what
 * it matches (#13131): the list reads exceptions by when they were last
 * seen, so one nobody resolved, last seen two days ago, is not in Past 1
 * Day. Said so, with how many, and Widen Time Range opens the shortest
 * window that holds every one of them (ExceptionsCoveringTimeRange) - the
 * time picker then says which.
 */

export const EXCEPTIONS_OUTSIDE_WINDOW_TEST_ID: string =
  "exceptions-outside-window";

export const EXCEPTIONS_OUTSIDE_WINDOW_TITLE: string = translationKey(
  "No exceptions in this time range",
);

export const EXCEPTIONS_OUTSIDE_WINDOW_DESCRIPTION: {
  one: string;
  other: string;
} = {
  one: translationKey(
    "{{count}} exception was last seen outside this time range.",
  ),
  other: translationKey(
    "{{count}} exceptions were last seen outside this time range.",
  ),
};

export const WIDEN_TIME_RANGE_ACTION: string =
  translationKey("Widen Time Range");

export interface ComponentProps {
  // How many exceptions the list matches outside its window; more than 0.
  countOutsideWindow: number;
  onWiden: () => void;
}

const ExceptionsOutsideWindowEmptyState: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className={TELEMETRY_FIRST_STEPS_GUTTER_CLASS_NAME}>
      <TableEmptyState
        kind={TableEmptyStateKind.Filtered}
        icon={IconProp.Calendar}
        title={EXCEPTIONS_OUTSIDE_WINDOW_TITLE}
        description={translator.translatePlural(
          EXCEPTIONS_OUTSIDE_WINDOW_DESCRIPTION,
          props.countOutsideWindow,
        )}
        actions={[
          {
            title: WIDEN_TIME_RANGE_ACTION,
            icon: IconProp.Calendar,
            onClick: props.onWiden,
            dataTestId: `${EXCEPTIONS_OUTSIDE_WINDOW_TEST_ID}-widen`,
          },
        ]}
        dataTestId={EXCEPTIONS_OUTSIDE_WINDOW_TEST_ID}
      />
    </div>
  );
};

export default ExceptionsOutsideWindowEmptyState;
