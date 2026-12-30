import React, { FunctionComponent, ReactElement } from "react";
import IconProp from "Common/Types/Icon/IconProp";
import ErrorMessageText from "Common/UI/Components/ErrorMessage/ErrorMessageText";
import {
  DashboardWidgetErrorIcon,
  DashboardWidgetState,
} from "./DashboardWidgetError";
import { DASHBOARD_WIDGET_ERROR_LINE_CLASS_NAME } from "./DashboardWidgetSetupCopy";

export interface ComponentProps {
  // What the widget would draw: its data's kind (logs, traces, a table...).
  icon: IconProp;
  // The sentence in its place: why there is nothing to draw.
  message: string;
  // The sentence's test id, where a reader of the page looks for it.
  messageTestId?: string | undefined;
}

export const WIDGET_PLACEHOLDER_TEST_ID: string =
  "dashboard-widget-placeholder";

/*
 * A widget's box holding an icon and a sentence in place of its data, in
 * the middle of the box: what a widget a public dashboard cannot draw
 * shows - a public dashboard reads no logs, traces, security events or
 * external data source, and says so where each would be - and what a list
 * whose read failed shows. One look for all of them on a board, quiet
 * (a visitor can do nothing about it), and readable: its words keep 4.5:1
 * against the widget, in both themes, in the line every widget says why it
 * draws nothing in (DASHBOARD_WIDGET_ERROR_LINE_CLASS_NAME, issue #7330),
 * and in the reader's language - a failure nobody explained says why and
 * what to do next, as every widget's error does (ErrorMessageText). On a
 * phone the board gives a widget a public dashboard cannot draw only the
 * room this needs (DashboardBoardLayout's isPlaceholder).
 *
 * In the box every widget's error is drawn in (DashboardWidgetState): in a
 * list as small as it can be made the icon lay over the list's title and the
 * last words under the box's edge (issue #22194). There the icon gives up its
 * room first, and what still does not fit scrolls.
 */
const WidgetPlaceholder: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <DashboardWidgetState
      icon={<DashboardWidgetErrorIcon icon={props.icon} />}
      dataTestId={WIDGET_PLACEHOLDER_TEST_ID}
    >
      <p
        className={DASHBOARD_WIDGET_ERROR_LINE_CLASS_NAME}
        data-testid={props.messageTestId}
      >
        <ErrorMessageText message={props.message} hideWhatFailed={true} />
      </p>
    </DashboardWidgetState>
  );
};

export default WidgetPlaceholder;
