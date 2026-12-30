import React, { useContext } from "react";

/*
 * Which widget is drawn: the id its dashboard gives it, set by the widget's
 * frame (DashboardBaseComponent) and read by what is remembered for each
 * widget on its own - a table's column widths (DashboardWidgetColumns).
 *
 * In a module of its own: the frame is on every board, and it brought the
 * tables' columns with it while the id sat beside them, to a board without
 * a table too (#22197).
 */
export const DashboardWidgetIdContext: React.Context<string | null> =
  React.createContext<string | null>(null);

export const useDashboardWidgetId: () => string | null = (): string | null => {
  return useContext(DashboardWidgetIdContext);
};
