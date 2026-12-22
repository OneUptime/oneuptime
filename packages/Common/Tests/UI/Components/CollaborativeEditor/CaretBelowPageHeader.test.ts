import { afterEach, describe, expect, test } from "@jest/globals";
import { AnyExtension, Editor } from "@tiptap/core";
import { EditorView } from "@tiptap/pm/view";
import {
  CARET_SCROLL_MARGIN_PX,
  CaretScrollSides,
  getHeaderHeightOverScrolling,
} from "../../../../UI/Components/CollaborativeEditor/CaretBelowPageHeader";
import { buildCollaborativeEditorExtensions } from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import { createYDocFromMarkdown } from "../../../../Utils/CollaborativeDocument/DocumentYjs";

/*
 * The caret brought into view below the page's sticky header (#13602). As
 * someone types, moves the caret or picks from a menu, ProseMirror scrolls
 * the caret into view: to 5px inside the edge of the window it was past,
 * which, past the window's top, was under the page's sticky header - the
 * words being written, and the "/" list with them, out of sight. Where the
 * page scrolls the editor, the header's part of the window counts as out of
 * view: the caret may come no nearer the window's top than the header's
 * foot (scrollThreshold), and is brought in 5px below it (scrollMargin).
 * ProseMirror reads both as it scrolls, right after it asks whether
 * anything scrolls in its place (handleScrollToSelection) - which is where
 * they are set. On a real editor, its sides read as ProseMirror reads them.
 */

const editors: Array<Editor> = [];

afterEach(() => {
  while (editors.length > 0) {
    editors.pop()!.destroy();
  }

  document.body.innerHTML = "";
  document.documentElement.style.removeProperty("--app-header-height");
});

function openEditorIn(parent: HTMLElement = document.body): Editor {
  const element: HTMLElement = document.createElement("div");
  parent.appendChild(element);

  const editor: Editor = new Editor({
    element: element,
    extensions: buildCollaborativeEditorExtensions({
      document: createYDocFromMarkdown("The disk filled up at 09:12."),
    }),
  });

  editors.push(editor);
  return editor;
}

interface ReadAsItScrolls {
  // Whether anything scrolled in ProseMirror's place: it scrolls on when not.
  isScrolledElsewhere: boolean;
  threshold: CaretScrollSides;
  margin: CaretScrollSides;
}

// What ProseMirror reads as it brings the caret into view (EditorView.scrollToSelection).
function readAsItScrolls(editor: Editor): ReadAsItScrolls {
  const view: EditorView = editor.view;
  const isScrolledElsewhere: boolean = Boolean(
    view.someProp(
      "handleScrollToSelection",
      (handle: (view: EditorView) => boolean): boolean => {
        return handle(view);
      },
    ),
  );

  return {
    isScrolledElsewhere: isScrolledElsewhere,
    threshold: view.someProp("scrollThreshold") as CaretScrollSides,
    margin: view.someProp("scrollMargin") as CaretScrollSides,
  };
}

function sides(top: number, others: number): CaretScrollSides {
  return { top: top, right: others, bottom: others, left: others };
}

describe("where the page scrolls the editor", () => {
  test("under the page's sticky header: no nearer the window's top than its foot, and brought in 5px below it", () => {
    document.documentElement.style.setProperty("--app-header-height", "64px");
    const editor: Editor = openEditorIn();

    expect(readAsItScrolls(editor)).toEqual({
      isScrolledElsewhere: false,
      threshold: sides(64, 0),
      margin: sides(64 + CARET_SCROLL_MARGIN_PX, 5),
    });
  });

  test("with no sticky header - or one that scrolls with the page - as ProseMirror has it: 0 and 5", () => {
    const editor: Editor = openEditorIn();

    expect(readAsItScrolls(editor)).toEqual({
      isScrolledElsewhere: false,
      threshold: sides(0, 0),
      margin: sides(5, 5),
    });
  });

  test("read again each time it scrolls: the header grown as it wraps, then gone", () => {
    document.documentElement.style.setProperty("--app-header-height", "64px");
    const editor: Editor = openEditorIn();

    expect(readAsItScrolls(editor).threshold.top).toBe(64);

    document.documentElement.style.setProperty("--app-header-height", "108px");

    expect(readAsItScrolls(editor).threshold.top).toBe(108);
    expect(readAsItScrolls(editor).margin.top).toBe(113);

    document.documentElement.style.removeProperty("--app-header-height");

    expect(readAsItScrolls(editor).threshold.top).toBe(0);
    expect(readAsItScrolls(editor).margin.top).toBe(5);
  });
});

describe("where the page does not scroll the editor: as before", () => {
  test("in a box that scrolls on its own - the header is over the page, not over the box", () => {
    document.documentElement.style.setProperty("--app-header-height", "64px");
    const scroller: HTMLElement = document.createElement("div");
    scroller.style.overflowY = "auto";
    Object.defineProperty(scroller, "scrollHeight", { value: 2000 });
    Object.defineProperty(scroller, "clientHeight", { value: 600 });
    document.body.appendChild(scroller);

    const editor: Editor = openEditorIn(scroller);

    expect(getHeaderHeightOverScrolling(editor.view.dom)).toBe(0);
    expect(readAsItScrolls(editor).threshold).toEqual(sides(0, 0));
    expect(readAsItScrolls(editor).margin).toEqual(sides(5, 5));
  });

  test("in a box fixed to the window - the postmortem full screen - drawn over the header", () => {
    document.documentElement.style.setProperty("--app-header-height", "64px");
    const view: HTMLElement = document.createElement("div");
    view.style.position = "fixed";
    document.body.appendChild(view);

    const editor: Editor = openEditorIn(view);

    expect(getHeaderHeightOverScrolling(editor.view.dom)).toBe(0);
    expect(readAsItScrolls(editor).threshold.top).toBe(0);
  });
});

test("every collaborative editor has it", () => {
  const extensions: Array<AnyExtension> = buildCollaborativeEditorExtensions({
    document: createYDocFromMarkdown(""),
  });

  expect(
    extensions.some((extension: AnyExtension): boolean => {
      return extension.name === "caretBelowPageHeader";
    }),
  ).toBe(true);
});
