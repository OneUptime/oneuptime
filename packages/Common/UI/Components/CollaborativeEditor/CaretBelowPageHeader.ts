import { getHeaderHeightOver } from "./InSight";
import { getScrollingAncestor } from "./KeepCaretInPlace";
import { Extension } from "@tiptap/core";
import { Plugin, PluginKey } from "@tiptap/pm/state";
import { EditorView } from "@tiptap/pm/view";

/*
 * THE CARET IS BROUGHT INTO VIEW BELOW THE PAGE'S STICKY HEADER (#13602).
 *
 * As someone types, moves the caret or picks from a menu, the editor brings
 * the caret into view: scrolled to the edge of the window it was past, and
 * 5 pixels inside it. Past the window's top, that left it under the page's
 * sticky header (MasterPage) - the words being written out of sight, and
 * the "/" or "@" list with them, which is drawn only while its words can
 * be seen (InSight). So the part of the window under the header counts as
 * out of view, and the caret is brought in 5 pixels below the header.
 *
 * Only where the page itself is what scrolls the editor: an editor in a box
 * that scrolls on its own, or in one fixed to the window - the postmortem
 * full screen, drawn over the header - is brought into view as before.
 *
 * ProseMirror reads how near an edge the caret may come (scrollThreshold)
 * and how far in it is brought (scrollMargin) as it scrolls, right after
 * asking whether anything scrolls in its place (handleScrollToSelection):
 * they are set for where the editor is then, and ProseMirror scrolls on.
 */

// How far inside the window's edge the caret is brought: ProseMirror's own.
export const CARET_SCROLL_MARGIN_PX: number = 5;

export interface CaretScrollSides {
  top: number;
  right: number;
  bottom: number;
  left: number;
}

// The header's height over the editor where the page scrolls it, else 0.
export const getHeaderHeightOverScrolling: (editor: Element) => number = (
  editor: Element,
): number => {
  const ownerDocument: Document = editor.ownerDocument;
  const page: Element =
    ownerDocument.scrollingElement || ownerDocument.documentElement;

  if (getScrollingAncestor(editor) !== page) {
    return 0;
  }

  return getHeaderHeightOver(editor);
};

export const CaretBelowPageHeader: Extension = Extension.create({
  name: "caretBelowPageHeader",

  addProseMirrorPlugins() {
    // ProseMirror's own until the editor first scrolls: 0 and 5 pixels.
    const threshold: CaretScrollSides = {
      top: 0,
      right: 0,
      bottom: 0,
      left: 0,
    };
    const margin: CaretScrollSides = {
      top: CARET_SCROLL_MARGIN_PX,
      right: CARET_SCROLL_MARGIN_PX,
      bottom: CARET_SCROLL_MARGIN_PX,
      left: CARET_SCROLL_MARGIN_PX,
    };

    return [
      new Plugin({
        key: new PluginKey("caretBelowPageHeader"),
        props: {
          scrollThreshold: threshold,
          scrollMargin: margin,
          handleScrollToSelection: (view: EditorView): boolean => {
            const header: number = getHeaderHeightOverScrolling(view.dom);

            threshold.top = header;
            margin.top = header + CARET_SCROLL_MARGIN_PX;

            // ProseMirror goes on to scroll, with these.
            return false;
          },
        },
      }),
    ];
  },
});

export default CaretBelowPageHeader;
