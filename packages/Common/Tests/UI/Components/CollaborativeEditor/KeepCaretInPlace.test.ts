import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { AnyExtension, Editor } from "@tiptap/core";
import { Transaction } from "@tiptap/pm/state";
import { ySyncPluginKey } from "@tiptap/y-tiptap";
import { Mock } from "jest-mock";
import * as Y from "yjs";
import { buildCollaborativeEditorExtensions } from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import {
  getScrollingAncestor,
  isRemoteChange,
} from "../../../../UI/Components/CollaborativeEditor/KeepCaretInPlace";
import {
  createYDocFromMarkdown,
  getDocumentFragment,
} from "../../../../Utils/CollaborativeDocument/DocumentYjs";

/*
 * The writer's line stays where it is on the screen while others write
 * above it (#13584). Someone else's paragraph added above the caret pushed
 * everything under it down, and the page scrolled to catch the caret: the
 * line being written jumped with every line added above it.
 *
 * Run on a real editor bound to a real Yjs document, someone else's words
 * arriving as a change to that document. jsdom lays nothing out, so where
 * the caret is on the window is stood in: 24 pixels a block, from the top
 * of the editor's box.
 */

const WORDS: string =
  "The disk filled up at 09:12.\n\nThe alert fired at 09:20.";

const LINE: number = 24;
const FIRST_LINE_TOP: number = 100;

const editors: Array<Editor> = [];

beforeAll(() => {
  const box: () => DOMRect = (): DOMRect => {
    return {
      x: 100,
      y: 200,
      width: 80,
      height: 18,
      top: 200,
      left: 100,
      right: 180,
      bottom: 218,
      toJSON: (): Record<string, never> => {
        return {};
      },
    } as DOMRect;
  };

  Range.prototype.getBoundingClientRect = box;
  Range.prototype.getClientRects = (): DOMRectList => {
    const rect: DOMRect = box();

    return {
      length: 1,
      item: (): DOMRect => {
        return rect;
      },
      0: rect,
      [Symbol.iterator]: function* (): Generator<DOMRect> {
        yield rect;
      },
    } as unknown as DOMRectList;
  };
  document.elementFromPoint = (): null => {
    return null;
  };
  window.scrollBy = (): void => {};
});

afterEach(() => {
  while (editors.length > 0) {
    editors.pop()!.destroy();
  }

  document.body.innerHTML = "";
  document.documentElement.scrollTop = 0;
});

// A box that scrolls up and down, holding more than it shows: 600 pixels of the window from its top.
function scrollingBox(): HTMLElement {
  const box: HTMLElement = document.createElement("div");
  box.style.overflowY = "auto";
  Object.defineProperty(box, "scrollHeight", { value: 4000 });
  Object.defineProperty(box, "clientHeight", { value: 600 });
  box.getBoundingClientRect = (): DOMRect => {
    return {
      x: 0,
      y: 0,
      width: 800,
      height: 600,
      top: 0,
      left: 0,
      right: 800,
      bottom: 600,
      toJSON: (): Record<string, never> => {
        return {};
      },
    } as DOMRect;
  };
  document.body.appendChild(box);
  box.scrollTop = 300;

  return box;
}

interface Opened {
  editor: Editor;
  document: Y.Doc;
  // Whether the editor has the focus, as the test says.
  focus: { has: boolean };
  // Moves where the caret is on the window, besides the blocks above it.
  offset: { by: number };
}

function openEditor(container: HTMLElement = document.body): Opened {
  const element: HTMLElement = document.createElement("div");
  container.appendChild(element);

  const yDocument: Y.Doc = createYDocFromMarkdown(WORDS);
  const editor: Editor = new Editor({
    element: element,
    extensions: buildCollaborativeEditorExtensions({ document: yDocument }),
  });

  editors.push(editor);

  const focus: { has: boolean } = { has: true };
  const offset: { by: number } = { by: 0 };

  editor.view.hasFocus = (): boolean => {
    return focus.has;
  };
  // A block is a line: the caret is as far down as the blocks before it.
  editor.view.coordsAtPos = (
    position: number,
  ): { left: number; right: number; top: number; bottom: number } => {
    const block: number = editor.state.doc.resolve(position).index(0);
    const top: number = FIRST_LINE_TOP + LINE * block + offset.by;

    return { left: 100, right: 101, top: top, bottom: top + 18 };
  };

  // Writing in the second paragraph.
  editor.commands.setTextSelection(editor.state.doc.child(0).nodeSize + 4);

  return { editor: editor, document: yDocument, focus: focus, offset: offset };
}

// Someone else adds a paragraph to the postmortem, at `index` among its blocks.
function someoneWrites(opened: Opened, index: number): void {
  const paragraph: Y.XmlElement = new Y.XmlElement("paragraph");
  paragraph.insert(0, [new Y.XmlText("Added by someone else.")]);

  opened.document.transact((): void => {
    getDocumentFragment(opened.document).insert(index, [paragraph]);
  }, "remote");
}

describe("the caret's line while someone else writes", () => {
  test("a paragraph added above it: the box scrolls by as much, so the line stays where it was", () => {
    const box: HTMLElement = scrollingBox();
    const opened: Opened = openEditor(box);

    someoneWrites(opened, 0);

    expect(opened.editor.getText()).toContain("Added by someone else.");
    // The caret still in the paragraph it was writing in, one block lower.
    expect(
      opened.editor.state.doc
        .resolve(opened.editor.state.selection.head)
        .index(0),
    ).toBe(2);
    expect(box.scrollTop).toBe(300 + LINE);
  });

  test("each one added above moves it on by as much", () => {
    const box: HTMLElement = scrollingBox();
    const opened: Opened = openEditor(box);

    someoneWrites(opened, 0);
    someoneWrites(opened, 1);
    someoneWrites(opened, 0);

    expect(box.scrollTop).toBe(300 + 3 * LINE);
  });

  test("a paragraph added below it moves nothing", () => {
    const box: HTMLElement = scrollingBox();
    const opened: Opened = openEditor(box);

    someoneWrites(opened, 2);

    expect(opened.editor.getText()).toContain("Added by someone else.");
    expect(box.scrollTop).toBe(300);
  });

  test("with no box around the editor that scrolls, the page does", () => {
    const opened: Opened = openEditor();

    someoneWrites(opened, 0);

    expect(document.documentElement.scrollTop).toBe(LINE);
  });

  test("scrolled at once, whatever the page's CSS says of scrolling smoothly", () => {
    const box: HTMLElement = scrollingBox();
    const scrollBy: Mock<(options?: ScrollToOptions) => void> =
      jest.fn<(options?: ScrollToOptions) => void>();
    box.scrollBy = scrollBy as unknown as typeof box.scrollBy;
    const opened: Opened = openEditor(box);

    someoneWrites(opened, 0);

    expect(scrollBy).toHaveBeenCalledTimes(1);
    expect(scrollBy).toHaveBeenCalledWith({ top: LINE, behavior: "instant" });
  });

  test("someone reading - the editor without the focus - is left to the browser", () => {
    const box: HTMLElement = scrollingBox();
    const opened: Opened = openEditor(box);
    opened.focus.has = false;

    someoneWrites(opened, 0);

    expect(box.scrollTop).toBe(300);
  });

  test("a caret off the screen is not brought back to it", () => {
    const box: HTMLElement = scrollingBox();
    const opened: Opened = openEditor(box);
    // Far below what the box shows.
    opened.offset.by = 2000;

    someoneWrites(opened, 0);

    expect(box.scrollTop).toBe(300);
  });

  test("what this page writes itself is left alone", () => {
    const box: HTMLElement = scrollingBox();
    const opened: Opened = openEditor(box);

    opened.editor.commands.insertContentAt(0, "<p>Mine, above.</p>");

    expect(opened.editor.getText()).toContain("Mine, above.");
    expect(box.scrollTop).toBe(300);
  });

  test("its own Undo is left alone: its caret goes to the change undone", () => {
    const box: HTMLElement = scrollingBox();
    const opened: Opened = openEditor(box);

    opened.editor.commands.insertContentAt(0, "<p>Mine, above.</p>");
    opened.editor.commands.undo();

    expect(opened.editor.getText()).not.toContain("Mine, above.");
    expect(box.scrollTop).toBe(300);
  });

  test("while it holds the caret, the editor's own scroll to the caret is left out; otherwise it is not", () => {
    const box: HTMLElement = scrollingBox();
    const opened: Opened = openEditor(box);
    const leftOut: Array<boolean> = [];

    // Heard after the editor's own listeners, which were added as it was made.
    opened.editor.on(
      "beforeTransaction",
      (props: { transaction: Transaction }): void => {
        if (props.transaction.docChanged) {
          leftOut.push(
            Boolean(
              opened.editor.view.someProp(
                "handleScrollToSelection",
                (handle: (view: typeof opened.editor.view) => boolean) => {
                  return handle(opened.editor.view);
                },
              ),
            ),
          );
        }
      },
    );

    someoneWrites(opened, 0);
    opened.editor.commands.insertContent("x");

    expect(leftOut).toEqual([true, false]);
    // Drawn, it holds nothing.
    expect(
      opened.editor.view.someProp(
        "handleScrollToSelection",
        (handle: (view: typeof opened.editor.view) => boolean) => {
          return handle(opened.editor.view);
        },
      ),
    ).toBeFalsy();
  });

  test("is part of every collaborative editor", () => {
    const names: Array<string> = buildCollaborativeEditorExtensions({
      document: createYDocFromMarkdown(WORDS),
    }).map((extension: AnyExtension): string => {
      return extension.name;
    });

    expect(names).toContain("keepCaretInPlace");
  });
});

describe("a change from someone else", () => {
  test("is one the shared document's binding drew, that changed the words", () => {
    const opened: Opened = openEditor();
    const change: Transaction = opened.editor.state.tr.insertText("x", 1);

    expect(isRemoteChange(change)).toBe(false);
    expect(
      isRemoteChange(
        opened.editor.state.tr
          .insertText("x", 1)
          .setMeta(ySyncPluginKey, { isChangeOrigin: true }),
      ),
    ).toBe(true);
  });

  test("not the binding's Undo of this page's own change", () => {
    const opened: Opened = openEditor();

    expect(
      isRemoteChange(
        opened.editor.state.tr.insertText("x", 1).setMeta(ySyncPluginKey, {
          isChangeOrigin: true,
          isUndoRedoOperation: true,
        }),
      ),
    ).toBe(false);
  });

  test("not one that changed no words", () => {
    const opened: Opened = openEditor();

    expect(
      isRemoteChange(
        opened.editor.state.tr.setMeta(ySyncPluginKey, {
          isChangeOrigin: true,
        }),
      ),
    ).toBe(false);
  });
});

describe("the box the editor scrolls in", () => {
  test("is the nearest one around it that scrolls up and down and holds more than it shows", () => {
    const outer: HTMLElement = scrollingBox();
    const inner: HTMLElement = scrollingBox();
    outer.appendChild(inner);
    const editorBox: HTMLElement = document.createElement("div");
    inner.appendChild(editorBox);

    expect(getScrollingAncestor(editorBox)).toBe(inner);
  });

  test("passes over one that holds no more than it shows, or does not scroll", () => {
    const outer: HTMLElement = scrollingBox();
    const fits: HTMLElement = document.createElement("div");
    fits.style.overflowY = "auto";
    Object.defineProperty(fits, "scrollHeight", { value: 300 });
    Object.defineProperty(fits, "clientHeight", { value: 300 });
    outer.appendChild(fits);
    const hidden: HTMLElement = document.createElement("div");
    hidden.style.overflowY = "hidden";
    Object.defineProperty(hidden, "scrollHeight", { value: 900 });
    Object.defineProperty(hidden, "clientHeight", { value: 300 });
    fits.appendChild(hidden);
    const editorBox: HTMLElement = document.createElement("div");
    hidden.appendChild(editorBox);

    expect(getScrollingAncestor(editorBox)).toBe(outer);
  });

  test("is the page when nothing around it scrolls", () => {
    const editorBox: HTMLElement = document.createElement("div");
    document.body.appendChild(editorBox);

    expect(getScrollingAncestor(editorBox)).toBe(
      document.scrollingElement || document.documentElement,
    );
  });
});
