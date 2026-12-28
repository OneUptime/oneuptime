import { Editor, Extension } from "@tiptap/core";
import { isChangeOrigin } from "@tiptap/extension-collaboration";
import { Plugin, PluginKey, Transaction } from "@tiptap/pm/state";
import { ySyncPluginKey } from "@tiptap/y-tiptap";

/*
 * THE WRITER'S LINE STAYS WHERE IT IS WHILE OTHERS WRITE ABOVE IT (#13584).
 *
 * Words someone else adds above the caret push everything under them down.
 * The shared document's binding then brings the caret back into view when
 * it was in view, and the browser keeps whatever was first on the screen
 * where it was: so the line being written jumped down the screen with every
 * line added above it, or the page scrolled to catch the caret at its foot,
 * and the "/" menu was left hanging where the caret had been.
 *
 * So while someone writes - the editor has the focus and its caret is on
 * the screen - a change from someone else keeps the caret where it was on
 * the screen: measured before the change is drawn, measured after, and the
 * box the editor scrolls in scrolled by the difference, before anything is
 * painted. What was added above slides up out of the way instead. The
 * binding's own scroll to the caret is left out then: the caret is put
 * back where it was, which was in view.
 *
 * Not for this page's own changes, nor its own Undo, whose caret goes to
 * the change undone; not for someone reading with the caret elsewhere,
 * whose screen the browser already keeps still.
 */

// A change to the words from someone else, as the shared document's binding draws it.
export const isRemoteChange: (transaction: Transaction) => boolean = (
  transaction: Transaction,
): boolean => {
  if (!transaction.docChanged || !isChangeOrigin(transaction)) {
    return false;
  }

  const meta: { isUndoRedoOperation?: boolean } | undefined =
    transaction.getMeta(ySyncPluginKey);

  return !meta?.isUndoRedoOperation;
};

const SCROLLING_OVERFLOW_PATTERN: RegExp = /auto|scroll|overlay/;

/*
 * The box whose scrolling moves the editor: the nearest one around it that
 * scrolls up and down and has more than it shows, or else the page.
 */
export const getScrollingAncestor: (element: Element) => Element = (
  element: Element,
): Element => {
  const ownerDocument: Document = element.ownerDocument;
  const view: Window | null = ownerDocument.defaultView;
  let parent: Element | null = element.parentElement;

  while (
    view &&
    parent &&
    parent !== ownerDocument.body &&
    parent !== ownerDocument.documentElement
  ) {
    const style: CSSStyleDeclaration = view.getComputedStyle(parent);
    const overflowY: string = style.overflowY || style.overflow || "";

    if (
      SCROLLING_OVERFLOW_PATTERN.test(overflowY) &&
      parent.scrollHeight > parent.clientHeight
    ) {
      return parent;
    }

    parent = parent.parentElement;
  }

  return ownerDocument.scrollingElement || ownerDocument.documentElement;
};

// What a scrolling box shows, on the window: the window itself for the page.
const getShownTopAndBottom: (scroller: Element) => {
  top: number;
  bottom: number;
} = (scroller: Element): { top: number; bottom: number } => {
  const ownerDocument: Document = scroller.ownerDocument;
  const windowHeight: number =
    ownerDocument.defaultView?.innerHeight ||
    ownerDocument.documentElement.clientHeight ||
    0;

  if (
    scroller === ownerDocument.scrollingElement ||
    scroller === ownerDocument.documentElement ||
    scroller === ownerDocument.body
  ) {
    return { top: 0, bottom: windowHeight };
  }

  const box: DOMRect = scroller.getBoundingClientRect();

  return {
    top: Math.max(0, box.top),
    bottom: windowHeight > 0 ? Math.min(windowHeight, box.bottom) : box.bottom,
  };
};

// Where the caret is on the window, from top; null where the view cannot say.
const getCaretTop: (editor: Editor) => number | null = (
  editor: Editor,
): number | null => {
  try {
    const top: number = editor.view.coordsAtPos(
      editor.state.selection.head,
    ).top;

    return Number.isFinite(top) ? top : null;
  } catch {
    return null;
  }
};

/*
 * Scrolls a box at once, whatever its CSS says of scrolling smoothly: the
 * caret is put back before anything is painted, not slid back into place.
 */
const scrollAtOnce: (scroller: Element, by: number) => void = (
  scroller: Element,
  by: number,
): void => {
  if (typeof scroller.scrollBy === "function") {
    scroller.scrollBy({ top: by, behavior: "instant" });
    return;
  }

  scroller.scrollTop = scroller.scrollTop + by;
};

interface HeldCaret {
  // The change from someone else being drawn.
  transaction: Transaction;
  // Where the caret was on the window before it.
  top: number;
  scroller: Element;
}

export interface CaretKeeper {
  /*
   * Whether a change from someone else is being drawn with the caret held:
   * the editor's own scrolling to the caret is left out then, the caret
   * being put back where it was on the screen instead.
   */
  isHolding: () => boolean;
  stop: () => void;
}

// Keeps the caret in place through others' changes, from now until stopped.
export const keepCaretInPlace: (editor: Editor) => CaretKeeper = (
  editor: Editor,
): CaretKeeper => {
  let held: HeldCaret | null = null;

  // Before the change is drawn: where the caret is, if someone is writing at it on the screen.
  const onBeforeTransaction: (props: {
    transaction: Transaction;
  }) => void = (props: { transaction: Transaction }): void => {
    // One a moment ago that was never drawn does not carry over.
    held = null;

    if (
      editor.isDestroyed ||
      !isRemoteChange(props.transaction) ||
      !editor.view.hasFocus()
    ) {
      return;
    }

    const top: number | null = getCaretTop(editor);

    if (top === null) {
      return;
    }

    const scroller: Element = getScrollingAncestor(editor.view.dom);
    const shown: { top: number; bottom: number } =
      getShownTopAndBottom(scroller);

    if (top < shown.top || top > shown.bottom) {
      return;
    }

    held = { transaction: props.transaction, top: top, scroller: scroller };
  };

  // Drawn: scrolled by as much as the caret moved, so it is back where it was.
  const onTransaction: (props: { transaction: Transaction }) => void = (props: {
    transaction: Transaction;
  }): void => {
    const hold: HeldCaret | null = held;

    if (!hold || hold.transaction !== props.transaction) {
      return;
    }

    held = null;

    if (editor.isDestroyed) {
      return;
    }

    const top: number | null = getCaretTop(editor);

    if (top === null) {
      return;
    }

    const moved: number = top - hold.top;

    if (Math.abs(moved) < 1) {
      return;
    }

    scrollAtOnce(hold.scroller, moved);
  };

  editor.on("beforeTransaction", onBeforeTransaction);
  editor.on("transaction", onTransaction);

  return {
    isHolding: (): boolean => {
      return held !== null;
    },
    stop: (): void => {
      editor.off("beforeTransaction", onBeforeTransaction);
      editor.off("transaction", onTransaction);
      held = null;
    },
  };
};

export const KEEP_CARET_IN_PLACE_PLUGIN_KEY: PluginKey = new PluginKey(
  "keepCaretInPlace",
);

// The editor's part of it: kept from when its view is made until it goes.
export const KeepCaretInPlace: Extension = Extension.create({
  name: "keepCaretInPlace",

  addProseMirrorPlugins() {
    const editor: Editor = this.editor;
    let keeper: CaretKeeper | null = null;

    return [
      new Plugin({
        key: KEEP_CARET_IN_PLACE_PLUGIN_KEY,
        view: () => {
          const ownKeeper: CaretKeeper = keepCaretInPlace(editor);
          keeper = ownKeeper;

          return {
            destroy: (): void => {
              ownKeeper.stop();

              if (keeper === ownKeeper) {
                keeper = null;
              }
            },
          };
        },
        props: {
          /*
           * The binding asks to scroll to the caret after a change from
           * someone else that it found in view: it is put back where it
           * was instead, which is in view, so the one scroll is left out.
           */
          handleScrollToSelection: (): boolean => {
            return Boolean(keeper?.isHolding());
          },
        },
      }),
    ];
  },
});
