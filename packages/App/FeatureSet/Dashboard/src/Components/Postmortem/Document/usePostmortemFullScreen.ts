import { getFrontmostEscapeLayer } from "Common/UI/Components/Tooltip/TooltipEscape";
import { getStickyHeaderHeightInPx } from "Common/UI/Utils/DashboardWidgetLanding";
import { usePageInert } from "Common/UI/Utils/PageInert";
import { usePageScrollLock } from "Common/UI/Utils/PageScrollLock";
import {
  MutableRefObject,
  RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { getCoveredPageInertScope } from "../../../Utils/CoveredPage";
import { isPageFullScreen } from "../../Dashboard/Utils/PageFullScreen";
import {
  getPostmortemFullScreenKeyAction,
  PostmortemFullScreenKeyAction,
} from "./PostmortemFullScreenKeys";

/*
 * A POSTMORTEM WRITTEN FULL SCREEN (issue #12705): the postmortem alone,
 * over the whole window - no header, side menu, breadcrumbs, Publishing or
 * action items - with its bar on top: who else has it open, whether the
 * edits are kept, Comments, its ⋯ and Exit Full Screen.
 *
 * It is the same postmortem, drawn over the page rather than inside it: the
 * editor, its live document and everyone's cursors, its undo history, the
 * comment being written and the discussion are not opened again or lost on
 * the way in or out (PostmortemWorkspace draws one tree in both, and only
 * its classes change).
 *
 * While it is up:
 *
 *   - the page behind it stays still (PageScrollLock), its place kept as
 *     tall as the postmortem was (slotHeight), and out of reach: its header,
 *     menus, breadcrumbs, the Publishing card and the action items are
 *     inert, so Tab and a screen reader stay on the postmortem. The app's
 *     own layers are not - the command palette, Ask AI, the dialogs the
 *     postmortem's ⋯ opens and the notes (CoveredPage);
 *   - Escape leaves it, when nothing in front had the key first
 *     (PostmortemFullScreenKeys), as does Exit Full Screen;
 *   - it never asks for the browser's own full screen: the browser's Escape
 *     would leave that on the press that closes the "/" list or a menu,
 *     every few lines of writing. F11 (Ctrl-Cmd-F on a Mac) still gives the
 *     browser's, and the postmortem fills it.
 *
 * Going in and out, the words being read stay where they were on the
 * screen: they are moved back under the eyes that were reading them,
 * inside the view going in and on the page coming out - though the lines
 * around them may wrap anew, the postmortem's column being wider full
 * screen beside its comments. Coming out without having scrolled, the page
 * is just as it was left.
 */

export interface UsePostmortemFullScreenInput {
  // The view: the postmortem's box, over the whole window while it is full screen.
  viewRef: RefObject<HTMLElement>;
  // What scrolls inside the view while it is full screen.
  scrollerRef: RefObject<HTMLElement>;
  // The postmortem's place on the page, kept as tall as it was while the view covers it.
  slotRef: RefObject<HTMLElement>;
  /*
   * What stays where it is on the screen as the view comes and goes: the
   * words being read, drawn first under `readingTop` - the top of what can
   * be read, under the page's sticky header or the view's bar.
   */
  getAnchor: (readingTop: number) => HTMLElement | null;
  /*
   * Going in: the focus put where the person works, and whether it was -
   * the editor, at the caret it had, for someone who may write in it. Left
   * to the view otherwise, which a screen reader reads.
   */
  focusOnOpen: () => boolean;
  // Coming out from its bar: the control that opens it again (Full Screen).
  getToggle: () => HTMLElement | null;
}

export interface PostmortemFullScreen {
  isFullScreen: boolean;
  // Full Screen: the postmortem alone, over the whole window.
  enter: () => void;
  // Exit Full Screen, or Escape: back on the incident's page.
  exit: () => void;
  /*
   * An Escape the editor heard and nothing of its own used (its "/" and "@"
   * lists come first): leaves full screen as any other Escape does, and
   * says whether it did, so the editor keeps it from anything else.
   */
  onEditorEscape: (event: KeyboardEvent) => boolean;
  // How tall the postmortem's place on the page stays while the view covers it.
  slotHeight: number | null;
}

// The words being read, and where they were on the screen: from the top of the window.
interface ReadingPlace {
  element: HTMLElement;
  top: number;
}

// The class of the editor's own box: its blocks are its children.
const EDITOR_CONTENT_SELECTOR: string = ".collaborative-editor-content";

/*
 * The words being read: the first of the postmortem's blocks - a heading, a
 * paragraph, a list, a table - drawn at least partly under `readingTop`;
 * else the postmortem as a whole, when none is (nothing drawn yet, or all
 * of it scrolled past). What stays put is its top: the words it starts
 * with.
 */
export const getReadingAnchor: (
  column: HTMLElement | null,
  readingTop: number,
) => HTMLElement | null = (
  column: HTMLElement | null,
  readingTop: number,
): HTMLElement | null => {
  if (!column) {
    return null;
  }

  const content: HTMLElement | null = column.querySelector<HTMLElement>(
    EDITOR_CONTENT_SELECTOR,
  );

  for (const block of Array.from(content ? content.children : [])) {
    const box: DOMRect = block.getBoundingClientRect();

    if (
      block instanceof HTMLElement &&
      box.height > 0 &&
      box.bottom > readingTop
    ) {
      return block;
    }
  }

  return column;
};

/*
 * The words being read as the view is asked to change: under the view's
 * bar while it is full screen, else under the page's sticky header.
 */
const findReadingPlace: (
  input: UsePostmortemFullScreenInput,
  isFullScreen: boolean,
) => ReadingPlace | null = (
  input: UsePostmortemFullScreenInput,
  isFullScreen: boolean,
): ReadingPlace | null => {
  const readingTop: number = isFullScreen
    ? input.scrollerRef.current?.getBoundingClientRect().top || 0
    : getStickyHeaderHeightInPx();
  const element: HTMLElement | null = input.getAnchor(readingTop);

  return element
    ? { element: element, top: element.getBoundingClientRect().top }
    : null;
};

const usePostmortemFullScreen: (
  input: UsePostmortemFullScreenInput,
) => PostmortemFullScreen = (
  input: UsePostmortemFullScreenInput,
): PostmortemFullScreen => {
  const [isFullScreen, setIsFullScreen] = useState<boolean>(false);
  const [slotHeight, setSlotHeight] = useState<number | null>(null);

  // The latest of what the listeners read, so each is added once.
  const latestRef: MutableRefObject<{
    isFullScreen: boolean;
    input: UsePostmortemFullScreenInput;
  }> = useRef({ isFullScreen: isFullScreen, input: input });

  latestRef.current = { isFullScreen: isFullScreen, input: input };

  // Whether it has been full screen: before that, nothing has changed to answer.
  const hasOpenedRef: MutableRefObject<boolean> = useRef<boolean>(false);

  // The words being read as the view was asked to change, and where they were.
  const placeRef: MutableRefObject<ReadingPlace | null> =
    useRef<ReadingPlace | null>(null);

  // How far the view was scrolled once it was drawn, the words put back.
  const scrolledInAtRef: MutableRefObject<number | null> = useRef<
    number | null
  >(null);

  const enter: () => void = useCallback((): void => {
    if (latestRef.current.isFullScreen) {
      return;
    }

    const slot: HTMLElement | null = latestRef.current.input.slotRef.current;

    hasOpenedRef.current = true;
    placeRef.current = findReadingPlace(latestRef.current.input, false);
    setSlotHeight(slot ? slot.getBoundingClientRect().height : null);
    setIsFullScreen(true);
  }, []);

  const exit: () => void = useCallback((): void => {
    if (!latestRef.current.isFullScreen) {
      return;
    }

    const scroller: HTMLElement | null =
      latestRef.current.input.scrollerRef.current;
    const scrolledInAt: number | null = scrolledInAtRef.current;

    /*
     * Not scrolled since it was drawn: the page comes back as it was left,
     * kept still behind the view. Else the page is scrolled to the words
     * being read.
     */
    placeRef.current =
      scroller &&
      scrolledInAt !== null &&
      Math.abs(scroller.scrollTop - scrolledInAt) < 1
        ? null
        : findReadingPlace(latestRef.current.input, true);
    setIsFullScreen(false);
  }, []);

  // The page behind stays still, and out of reach.
  usePageScrollLock(isFullScreen);
  usePageInert(isFullScreen, input.viewRef, getCoveredPageInertScope);

  /*
   * The words where they were on the screen, before the change is painted:
   * the view scrolled to them going in, the page coming out. After the
   * page's lock above is taken, or given back.
   */
  useLayoutEffect(() => {
    if (!hasOpenedRef.current) {
      return;
    }

    const place: ReadingPlace | null = placeRef.current;
    placeRef.current = null;

    const scroller: Element | null = isFullScreen
      ? latestRef.current.input.scrollerRef.current
      : typeof document !== "undefined"
        ? document.scrollingElement || document.documentElement
        : null;

    if (place && place.element.isConnected && scroller) {
      const before: number = place.top;
      const now: number = place.element.getBoundingClientRect().top;

      if (Math.abs(now - before) >= 1) {
        scroller.scrollTop += now - before;
      }
    }

    scrolledInAtRef.current =
      isFullScreen && scroller ? scroller.scrollTop : null;
  }, [isFullScreen]);

  /*
   * Escape leaves it, when nothing in front had the key first; true when it
   * did.
   */
  const leaveOnEscape: (event: KeyboardEvent) => boolean = useCallback(
    (event: KeyboardEvent): boolean => {
      if (!latestRef.current.isFullScreen) {
        return false;
      }

      const action: PostmortemFullScreenKeyAction | null =
        getPostmortemFullScreenKeyAction({
          event: event,
          hasOpenLayer: getFrontmostEscapeLayer(document) !== null,
          isBrowserFullScreen: isPageFullScreen(),
        });

      if (action !== PostmortemFullScreenKeyAction.Exit) {
        return false;
      }

      exit();
      return true;
    },
    [exit],
  );

  useEffect(() => {
    if (!isFullScreen) {
      return undefined;
    }

    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (leaveOnEscape(event)) {
        event.preventDefault();
      }
    };

    /*
     * Heard as the key bubbles up to the window, after what is in front of
     * the postmortem: a menu, a tooltip, the "/" and "@" lists and the menu
     * over selected words close on it and mark it their own
     * (preventDefault), and it is theirs alone. The editor marks every
     * Escape so, used or not: it hands over one nothing of its own used
     * (onEditorEscape).
     */
    window.addEventListener("keydown", onKeyDown);

    return () => {
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [isFullScreen, leaveOnEscape]);

  /*
   * The focus, when the view changes. It stays where it is when that is
   * still in the postmortem - the editor, a comment being written - as a
   * browser that leaves the focus where it was on a click (Safari) has it.
   * Else, going in, where the person works: the editor, at its caret, for
   * someone who may write the postmortem - else the view itself, so Tab
   * starts on the postmortem, never on the page now out of reach behind
   * it. Coming out from the bar, which is gone, it goes to Full Screen, the
   * control that opens it again.
   */
  useEffect(() => {
    if (!hasOpenedRef.current || typeof document === "undefined") {
      return;
    }

    /*
     * What measures itself on a window resize - the menu over selected
     * words, a list hanging from the caret - learns its room changed.
     */
    window.dispatchEvent(new Event("resize"));

    const view: HTMLElement | null = latestRef.current.input.viewRef.current;

    if (!view) {
      return;
    }

    const active: Element | null = document.activeElement;

    // The view itself is no place to keep the focus: on the page it takes none.
    if (
      active &&
      active !== document.body &&
      active !== view &&
      active.isConnected &&
      view.contains(active)
    ) {
      return;
    }

    if (isFullScreen) {
      if (!latestRef.current.input.focusOnOpen()) {
        view.focus({ preventScroll: true });
      }

      return;
    }

    latestRef.current.input.getToggle()?.focus({ preventScroll: true });
  }, [isFullScreen]);

  return {
    isFullScreen: isFullScreen,
    enter: enter,
    exit: exit,
    onEditorEscape: leaveOnEscape,
    slotHeight: slotHeight,
  };
};

export default usePostmortemFullScreen;
