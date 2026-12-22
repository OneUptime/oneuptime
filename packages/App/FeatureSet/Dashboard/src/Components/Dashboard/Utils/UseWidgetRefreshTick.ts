import { useState } from "react";

/*
 * THE REFRESH COUNT A WIDGET IS HANDED.
 *
 * The board counts its refreshes (refreshTick), and a widget reads again
 * each time the count it is handed changes. A widget on screen is handed
 * the board's count. A widget off screen keeps the count it had when it
 * left: the board's auto-refresh asks nothing of a widget nobody can see.
 * Back on screen, it is handed the board's count again, and reads once if
 * it missed a refresh, however many it missed (#12438). A widget drawn for
 * the first time off screen still reads, for the count it was drawn at.
 *
 * Before, every widget on a board read on every refresh, scrolled into view
 * or not: on a laptop, a 30-widget board on a 10-second refresh read its
 * widgets below the fold as often as the ones in sight.
 */
export interface WidgetRefreshTickData {
  // The board's count.
  refreshTick: number | undefined;
  isOnScreen: boolean;
}

const useWidgetRefreshTick: (
  data: WidgetRefreshTickData,
) => number | undefined = (data: WidgetRefreshTickData): number | undefined => {
  // The count the widget was last handed.
  const [handedTick, setHandedTick] = useState<number | undefined>(
    data.refreshTick,
  );

  if (data.isOnScreen && handedTick !== data.refreshTick) {
    /*
     * Kept while drawing, as React lets a component keep what it last
     * drew from: it draws again at once, before anything under it does.
     */
    setHandedTick(data.refreshTick);
  }

  return data.isOnScreen ? data.refreshTick : handedTick;
};

export default useWidgetRefreshTick;
