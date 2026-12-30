import { translationKey } from "../../Types/Translator";

/*
 * What a widget says when the dashboard variable it follows is gone: the SLO
 * widget, and a list that follows a label variable. What is wrong, and never
 * what to do about it: a visitor of a public dashboard reads it too, and was
 * told to edit the widget (issue #22194). A widget with a line for who may
 * edit it (DashboardWidgetSetupCopy) draws that under it.
 *
 * The server refuses a public dashboard's list with the same sentence
 * (public_dashboard_lists/variables.rs): a board that was open while the
 * variable was removed asks it with the variables it still draws.
 */
export const WIDGET_VARIABLE_REMOVED_TEXT: string = translationKey(
  "This widget's variable was removed.",
);
