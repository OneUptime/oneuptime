import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";

/*
 * The rows of a list or a table in the room its widget has
 * (DashboardWidgetRoom): in a short one they stand closer together, and the
 * column names keep to one line, so two rows of a laptop's board show the
 * names and two or three rows under them, where there was room for one. In
 * a widget with height to spare a long name wraps, so that the table fits
 * it. The names are set smaller where a table could not be as short or as
 * narrow before, so that what they name decides how wide a column is.
 *
 * Every widget draws its own cells, so the table sets how tall they are. A
 * column's name is a button that its sort arrow hangs in, so it is handed
 * its padding, and keeps the width of it.
 */
export interface DashboardTableRoom {
  tableClassName: string;
  // None: the list's or the table's own.
  headerPaddingClassName: string | undefined;
}

export const getDashboardTableRoom: (
  room: DashboardWidgetRoom,
) => DashboardTableRoom = (room: DashboardWidgetRoom): DashboardTableRoom => {
  return {
    tableClassName: [
      room.isShort ? "[&_th]:whitespace-nowrap [&_td]:py-1" : "",
      room.isShort || room.isVeryNarrow
        ? "[&_th]:text-[10px] [&_th]:tracking-normal"
        : "",
    ]
      .filter(Boolean)
      .join(" "),
    headerPaddingClassName: room.isShort ? "px-3 py-1" : undefined,
  };
};

export const useDashboardTableRoom: () => DashboardTableRoom =
  (): DashboardTableRoom => {
    return getDashboardTableRoom(useDashboardWidgetRoom());
  };
