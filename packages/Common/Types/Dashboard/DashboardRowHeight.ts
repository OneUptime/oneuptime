/*
 * A dashboard's row height (issue #22008): how tall a row of its grid is
 * drawn on a wide screen.
 *
 *   - Standard, what every dashboard has always had: a row is as tall as a
 *     column is wide, so rows grow with the screen - about 90px beside the
 *     side menu on a laptop, and 200px on a 2560px wall screen, where a
 *     widget three rows tall takes 620px.
 *   - Compact: a row is as short at every width as it is on the narrowest
 *     grid (DASHBOARD_MIN_ROW_HEIGHT_IN_PX), so a wide screen shows more
 *     rows at once instead of the same ones taller.
 *
 * It is the dashboard's, not the viewer's: its widgets are arranged for one
 * of the two, so an editor sets it in edit mode and saves it with the
 * dashboard, and it is drawn alike while editing, viewing, in full screen,
 * in a playlist and on the public page
 * (Utils/Dashboard/DashboardBoardLayout.ts). A dashboard that names none is
 * Standard, so no dashboard saved before the setting moves.
 *
 * Through the API and Terraform it is `rowHeight` in the dashboard's
 * dashboardViewConfig; the server refuses a write holding any other value
 * (rust/crates/ou-model-hooks/src/dashboard.rs).
 */
export enum DashboardRowHeight {
  Standard = "Standard",
  Compact = "Compact",
}

// The row heights, in the order the picker offers them.
export const DASHBOARD_ROW_HEIGHTS: ReadonlyArray<DashboardRowHeight> = [
  DashboardRowHeight.Standard,
  DashboardRowHeight.Compact,
];

/*
 * Whether a value is one of the row heights, exactly as DashboardRowHeight
 * spells it: what a dashboard's config may hold.
 */
export function isDashboardRowHeight(
  value: unknown,
): value is DashboardRowHeight {
  return (
    typeof value === "string" &&
    (DASHBOARD_ROW_HEIGHTS as ReadonlyArray<string>).includes(value)
  );
}

/*
 * The row height a dashboard is drawn with: the one its config names, and
 * Standard when it names none, or one this version does not know.
 */
export function getDashboardRowHeight(value: unknown): DashboardRowHeight {
  return isDashboardRowHeight(value) ? value : DashboardRowHeight.Standard;
}
