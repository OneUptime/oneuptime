/*
 * WHAT COVERS THE TOP OF THE WINDOW WHILE A PAGE SCROLLS UNDER IT.
 *
 * The top bar always does (MasterPage). On the page of an incident, an alert
 * or a maintenance event, the slim bar with its buttons joins it once the
 * card they are on has scrolled away (EventStickyCommandBar). Each is
 * measured here for as long as it is shown, and <html> carries
 *
 *   --app-header-height    how far down they reach together. Whatever stays
 *                          in sight as the page scrolls sticks under that -
 *                          the side menu, a long table's header, a panel
 *                          beside the page - and a place a link opens lands
 *                          under it (PageAnchor).
 *   --app-top-bar-height   the top bar alone: where the slim bar sits.
 *
 * So what sticks never asks what is above it. When the slim bar was not
 * counted, it covered the top of the side menu and a long table's header
 * each time it came (#22181).
 */

// How far down what covers the top of the window reaches.
export const PAGE_TOP_HEIGHT_VARIABLE: string = "--app-header-height";

// The top bar's own height.
export const TOP_BAR_HEIGHT_VARIABLE: string = "--app-top-bar-height";

/*
 * A panel beside the page that stays in sight as the page scrolls: in line
 * with the side menu under what covers the top, and no taller than the
 * window has room for there. One that holds more scrolls inside itself: what
 * is past the window's edge could not be reached before the page's end. For
 * the width from which it stands beside the page.
 */
export const PANEL_BESIDE_PAGE_FROM_LG_CLASS_NAME: string =
  "lg:sticky lg:top-[calc(var(--app-header-height,0px)+1.5rem)] lg:max-h-[calc(100vh-var(--app-header-height,0px)-3rem)] lg:overflow-y-auto";
export const PANEL_BESIDE_PAGE_FROM_XL_CLASS_NAME: string =
  "xl:sticky xl:top-[calc(var(--app-header-height,0px)+1.5rem)] xl:max-h-[calc(100vh-var(--app-header-height,0px)-3rem)] xl:overflow-y-auto";

/*
 * A place a link or a button goes to on a page with a slim bar. The browser
 * works out the way there while the bar is still to come, so there is room
 * for the bar as well, and a little air. Elsewhere the room under the top
 * bar is enough (PAGE_ANCHOR_SCROLL_MARGIN_TOP).
 */
export const LANDS_UNDER_SLIM_BAR_CLASS_NAME: string =
  "scroll-mt-[calc(var(--app-header-height,0px)+4.5rem)]";

export enum PageTopPart {
  TopBar = "TopBar",
  // Right under the top bar, over the page.
  SlimBar = "SlimBar",
}

// How tall each part is that covers the top now.
const heights: Map<PageTopPart, number> = new Map<PageTopPart, number>();

function publishHeights(): void {
  const style: CSSStyleDeclaration = document.documentElement.style;

  if (heights.size === 0) {
    style.removeProperty(PAGE_TOP_HEIGHT_VARIABLE);
    style.removeProperty(TOP_BAR_HEIGHT_VARIABLE);
    return;
  }

  const reach: number = Array.from(heights.values()).reduce(
    (sum: number, height: number): number => {
      return sum + height;
    },
    0,
  );

  style.setProperty(PAGE_TOP_HEIGHT_VARIABLE, `${reach}px`);
  style.setProperty(
    TOP_BAR_HEIGHT_VARIABLE,
    `${heights.get(PageTopPart.TopBar) || 0}px`,
  );
}

/*
 * Keeps this part's height published until the returned function is called:
 * from a layout effect, so what sticks has moved before the part is first
 * painted. A height is not a constant: the top bar grows with a banner, and
 * on a narrow window. Null for a part that covers nothing now, such as a top
 * bar that scrolls away with its page.
 */
export function measurePageTop(
  part: PageTopPart,
  element: HTMLElement | null,
): () => void {
  const measure: () => void = (): void => {
    heights.set(part, element ? element.offsetHeight : 0);
    publishHeights();
  };

  const forget: () => void = (): void => {
    heights.delete(part);
    publishHeights();
  };

  measure();

  if (!element) {
    return forget;
  }

  /*
   * ResizeObserver is missing in jsdom and in older browsers: there the
   * window's own resize has to do, which is when the bar mostly changes.
   */
  if (typeof ResizeObserver === "undefined") {
    window.addEventListener("resize", measure);

    return (): void => {
      window.removeEventListener("resize", measure);
      forget();
    };
  }

  const observer: ResizeObserver = new ResizeObserver(measure);
  observer.observe(element);

  return (): void => {
    observer.disconnect();
    forget();
  };
}
