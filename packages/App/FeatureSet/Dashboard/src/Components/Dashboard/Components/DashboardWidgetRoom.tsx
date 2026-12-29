import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useContext,
  useMemo,
} from "react";

/*
 * HOW MUCH ROOM A WIDGET HAS (issue #22008).
 *
 * A widget can be made as small as what it draws can still be read
 * (Common's DashboardWidgetMinimumSize): a list three columns wide and two
 * rows tall is 200 by 150 pixels on a laptop. What it is there for comes
 * first in that room - its rows, its plot, its map:
 *
 *   - a short widget keeps its title to one line, whole under the pointer,
 *     draws its rows closer together, and leaves out what its rows or its
 *     tooltip say as well: a legend, a line of totals, a longer text;
 *   - a narrow one says a count as a number and a time as a time of day,
 *     and a value is one line, whole under the pointer. One that is short as
 *     well has no search box, which would not fit its own words;
 *   - a very narrow one sets its columns' names smaller, as a short one
 *     does.
 *
 * From three of a laptop's rows, and five of its columns, a widget is drawn
 * as it always was. A phone, which stacks the board's widgets, is narrow.
 * DashboardBaseComponentElement says how much room there is, so every part
 * of a widget reads it however deep it is, and no widget's memo comparator
 * can hold it back.
 */
export interface DashboardWidgetRoom {
  isShort: boolean;
  isNarrow: boolean;
  isVeryNarrow: boolean;
}

// Three rows on a laptop: a list or a chart could not be shorter than that.
export const SHORT_WIDGET_HEIGHT_IN_PX: number = 230;
// Four columns on a laptop, three on a wider screen, and a phone's width.
export const NARROW_WIDGET_WIDTH_IN_PX: number = 320;
// Three columns on a laptop: no table could be narrower than four of them.
export const VERY_NARROW_WIDGET_WIDTH_IN_PX: number = 240;

export const getDashboardWidgetRoom: (data: {
  widthInPx: number;
  heightInPx: number;
}) => DashboardWidgetRoom = (data: {
  widthInPx: number;
  heightInPx: number;
}): DashboardWidgetRoom => {
  return {
    isShort: data.heightInPx < SHORT_WIDGET_HEIGHT_IN_PX,
    isNarrow: data.widthInPx < NARROW_WIDGET_WIDTH_IN_PX,
    isVeryNarrow: data.widthInPx < VERY_NARROW_WIDGET_WIDTH_IN_PX,
  };
};

export const DashboardWidgetRoomContext: React.Context<DashboardWidgetRoom> =
  React.createContext<DashboardWidgetRoom>({
    isShort: false,
    isNarrow: false,
    isVeryNarrow: false,
  });

export const useDashboardWidgetRoom: () => DashboardWidgetRoom =
  (): DashboardWidgetRoom => {
    return useContext(DashboardWidgetRoomContext);
  };

export interface ComponentProps {
  widthInPx: number;
  heightInPx: number;
  children: ReactNode;
}

export const DashboardWidgetRoomProvider: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { isShort, isNarrow, isVeryNarrow }: DashboardWidgetRoom =
    getDashboardWidgetRoom({
      widthInPx: props.widthInPx,
      heightInPx: props.heightInPx,
    });

  /*
   * The same room until one of these turns, so a widget is not drawn again
   * for every pixel a window is resized by.
   */
  const room: DashboardWidgetRoom = useMemo((): DashboardWidgetRoom => {
    return { isShort, isNarrow, isVeryNarrow };
  }, [isShort, isNarrow, isVeryNarrow]);

  return (
    <DashboardWidgetRoomContext.Provider value={room}>
      {props.children}
    </DashboardWidgetRoomContext.Provider>
  );
};
