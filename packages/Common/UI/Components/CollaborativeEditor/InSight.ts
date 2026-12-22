import { SuggestionCaretRect } from "./SuggestionMenuStore";
import {
  getClipBoxesAround,
  getViewportBounds,
  ViewportBounds,
} from "../Tooltip/LayeredPopover";
import { getStickyHeaderHeightInPx } from "../../Utils/DashboardWidgetLanding";

/*
 * WHETHER WORDS OF THE EDITOR CAN BE SEEN (#13602).
 *
 * The menus the editor draws on the tooltip layer for its words - the "/"
 * and "@" lists at the caret (SuggestionMenu), the menu over selected words
 * (SelectionMenu) - follow those words as the page, or a box around the
 * editor, scrolls (#13584). They stayed up once the words had gone: over
 * the full-screen postmortem's bar when the words had scrolled under it,
 * over the page's sticky header, and at the window's edge until the menu
 * itself had left the window - over words they had nothing to do with. So
 * a menu is drawn while some of the words it hangs from can be seen, and
 * comes back with them. They can be seen:
 *
 *   - inside the window, or the element shown full screen;
 *   - inside every box around the editor that cuts off what overflows it,
 *     such as the full-screen postmortem's own scrolling box;
 *   - below the page's sticky header, whose height MasterPage publishes
 *     (--app-header-height), for an editor that scrolls under it: not one
 *     in a box fixed to the window - the postmortem full screen, a dialog -
 *     which is drawn over the header.
 */

// Where words of the editor are on the window.
export interface WordsBox {
  left: number;
  top: number;
  width: number;
  height: number;
}

// In a box fixed to the window, or shown full screen: drawn over the page and its header.
const isOverThePage: (element: Element) => boolean = (
  element: Element,
): boolean => {
  const ownerDocument: Document = element.ownerDocument;
  const view: Window | null = ownerDocument.defaultView;
  const fullscreenElement: Element | null =
    ownerDocument.fullscreenElement || null;

  if (fullscreenElement && fullscreenElement.contains(element)) {
    return true;
  }

  if (!view) {
    return false;
  }

  for (
    let box: Element | null = element;
    box && box !== ownerDocument.documentElement;
    box = box.parentElement
  ) {
    if (view.getComputedStyle(box).position === "fixed") {
      return true;
    }
  }

  return false;
};

/*
 * How much of the window's top the page's sticky header covers over the
 * words of `editor`: none in a box drawn over the page, nor on a page whose
 * header scrolls with it.
 */
export const getHeaderHeightOver: (editor: Element) => number = (
  editor: Element,
): number => {
  const height: number = getStickyHeaderHeightInPx();

  if (height <= 0 || isOverThePage(editor)) {
    return 0;
  }

  return height;
};

// Whether some of the words in `words`, inside `editor`, can be seen.
export const isInSight: (words: WordsBox, editor: Element) => boolean = (
  words: WordsBox,
  editor: Element,
): boolean => {
  const shown: ViewportBounds = getViewportBounds(editor);
  let left: number = Math.max(words.left, shown.left);
  let right: number = Math.min(
    words.left + Math.max(words.width, 1),
    shown.right,
  );
  let top: number = Math.max(
    words.top,
    shown.top + getHeaderHeightOver(editor),
  );
  let bottom: number = Math.min(
    words.top + Math.max(words.height, 1),
    shown.bottom,
  );

  for (const clip of getClipBoxesAround(editor, true)) {
    if (clip.clipsX) {
      left = Math.max(left, clip.left);
      right = Math.min(right, clip.right);
    }

    if (clip.clipsY) {
      top = Math.max(top, clip.top);
      bottom = Math.min(bottom, clip.bottom);
    }
  }

  return right > left && bottom > top;
};

// Whether the words a "/" or "@" list hangs from - from its "/" or "@" on - can be seen.
export const isCaretInSight: (
  caret: SuggestionCaretRect,
  editor: Element,
) => boolean = (caret: SuggestionCaretRect, editor: Element): boolean => {
  return isInSight(
    { left: caret.left, top: caret.top, width: 1, height: caret.height },
    editor,
  );
};
