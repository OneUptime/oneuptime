import { buildCollaborativeEditorExtensions } from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import {
  addPendingComment,
  CommentRange,
  getCommentThreadPositions,
  getCommentThreadRanges,
  getPendingCommentStartedAt,
  isPendingCommentThreadId,
  PENDING_THREAD_PREFIX,
  removeCommentThread,
  removeStalePendingComments,
  replaceCommentThread,
  revealCommentThread,
  REVEALED_WORDS_KEYFRAMES,
  REVEALED_WORDS_TIMING,
  STALE_PENDING_COMMENT_MS,
} from "../../../../UI/Components/CollaborativeEditor/CommentMarks";
import { getCommentHighlightCss } from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditor";
import {
  createYDocFromMarkdown,
  yDocToDocument,
  yDocToMarkdown,
} from "../../../../Utils/CollaborativeDocument/DocumentYjs";
import {
  DocumentNode,
  walkDocument,
} from "../../../../Utils/CollaborativeDocument/DocumentJson";
import { Editor } from "@tiptap/core";
import { Node as ProseMirrorNode } from "@tiptap/pm/model";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import * as Y from "yjs";

/*
 * The words a comment thread is on, marked in the shared document (#12073):
 * marked the moment Comment is pressed, so the mark moves with the words
 * while the comment is written; made the saved thread's, or taken off; and
 * pending marks nobody finished, cleared. Run on a real editor bound to a
 * real Yjs document, as the page runs them.
 */

const THREAD_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const OTHER_THREAD_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

const editors: Array<Editor> = [];

const openEditor: (document: Y.Doc) => Editor = (document: Y.Doc): Editor => {
  const element: HTMLElement = window.document.createElement("div");
  window.document.body.appendChild(element);

  const editor: Editor = new Editor({
    element: element,
    extensions: buildCollaborativeEditorExtensions({ document: document }),
  });

  editors.push(editor);
  return editor;
};

afterEach(() => {
  while (editors.length > 0) {
    editors.pop()!.destroy();
  }
});

/*
 * Where the words are in the editor's document - their first and last
 * position - across text nodes: words already marked are a node apart.
 */
const findWords: (editor: Editor, words: string) => CommentRange = (
  editor: Editor,
  words: string,
): CommentRange => {
  let text: string = "";
  const positions: Array<number> = [];

  editor.state.doc.descendants(
    (node: ProseMirrorNode, position: number): boolean => {
      if (!node.isText || !node.text) {
        return true;
      }

      for (let index: number = 0; index < node.text.length; index++) {
        text += node.text[index];
        positions.push(position + index);
      }

      return false;
    },
  );

  const at: number = text.indexOf(words);

  if (at < 0) {
    throw new Error(`"${words}" is not in the document.`);
  }

  return { from: positions[at]!, to: positions[at + words.length - 1]! + 1 };
};

// The thread ids the server reads off the shared document, by the words they mark.
const getServerThreads: (document: Y.Doc) => Map<string, string> = (
  document: Y.Doc,
): Map<string, string> => {
  const threads: Map<string, string> = new Map<string, string>();

  walkDocument(yDocToDocument(document), (node: DocumentNode): void => {
    for (const mark of node.marks || []) {
      const threadId: unknown = mark.attrs?.["threadId"];

      if (mark.type === "comment" && typeof threadId === "string") {
        threads.set(
          threadId,
          (threads.get(threadId) || "") + (node.text || ""),
        );
      }
    }
  });

  return threads;
};

describe("a comment's words, marked as Comment is pressed", () => {
  test("the words selected are marked with a pending thread at once, in the shared document", () => {
    const document: Y.Doc = createYDocFromMarkdown(
      "The disk filled up at 09:12 UTC.",
    );
    const editor: Editor = openEditor(document);

    const threadId: string | null = addPendingComment(
      editor,
      findWords(editor, "filled up"),
    );

    expect(threadId).not.toBeNull();
    expect(threadId!.startsWith(PENDING_THREAD_PREFIX)).toBe(true);
    expect(isPendingCommentThreadId(threadId!)).toBe(true);
    expect(getServerThreads(document).get(threadId!)).toBe("filled up");
    // A comment's mark is never published.
    expect(yDocToMarkdown(document)).toBe("The disk filled up at 09:12 UTC.");
  });

  test("nothing selected marks nothing", () => {
    const editor: Editor = openEditor(createYDocFromMarkdown("Some words."));

    expect(addPendingComment(editor, { from: 3, to: 3 })).toBeNull();
    expect(getCommentThreadRanges(editor.state.doc).size).toBe(0);
  });

  test("two pending threads get two ids", () => {
    const editor: Editor = openEditor(
      createYDocFromMarkdown("One two three four."),
    );

    const first: string | null = addPendingComment(
      editor,
      findWords(editor, "One"),
    );
    const second: string | null = addPendingComment(
      editor,
      findWords(editor, "four"),
    );

    expect(first).not.toBe(second);
    expect(getCommentThreadRanges(editor.state.doc).size).toBe(2);
  });

  test("the mark moves with its words while someone else types before them", () => {
    const document: Y.Doc = createYDocFromMarkdown("The disk filled up.");
    const editor: Editor = openEditor(document);
    const threadId: string = addPendingComment(
      editor,
      findWords(editor, "filled up"),
    )!;

    // Someone else, on another copy of the document, types before the words.
    const theirs: Y.Doc = new Y.Doc();
    Y.applyUpdate(theirs, Y.encodeStateAsUpdate(document));
    const theirEditor: Editor = openEditor(theirs);
    theirEditor.commands.insertContentAt(1, "Yesterday, ");
    Y.applyUpdate(document, Y.encodeStateAsUpdate(theirs));

    expect(editor.getText()).toBe("Yesterday, The disk filled up.");

    const range: CommentRange = getCommentThreadRanges(editor.state.doc).get(
      threadId,
    )![0]!;

    expect(editor.state.doc.textBetween(range.from, range.to)).toBe(
      "filled up",
    );
  });
});

describe("the pending thread, once its comment is saved or given up", () => {
  test("saved, the pending mark becomes the thread's, on the same words", () => {
    const document: Y.Doc = createYDocFromMarkdown(
      "The disk **filled up** at 09:12.",
    );
    const editor: Editor = openEditor(document);
    const pending: string = addPendingComment(
      editor,
      findWords(editor, "filled up"),
    )!;

    expect(replaceCommentThread(editor, pending, THREAD_ID)).toBe(true);

    const threads: Map<string, string> = getServerThreads(document);

    expect(threads.has(pending)).toBe(false);
    expect(threads.get(THREAD_ID)).toBe("filled up");
    // The words keep their other marks.
    expect(yDocToMarkdown(document)).toBe("The disk **filled up** at 09:12.");
  });

  test("words over two kinds of text, bold and plain, are one range and one thread", () => {
    const editor: Editor = openEditor(
      createYDocFromMarkdown("The disk **filled** up quickly."),
    );
    const start: number = findWords(editor, "filled").from;
    const end: number = findWords(editor, " up").to;
    const pending: string = addPendingComment(editor, {
      from: start,
      to: end,
    })!;

    replaceCommentThread(editor, pending, THREAD_ID);

    const ranges: Array<CommentRange> = getCommentThreadRanges(
      editor.state.doc,
    ).get(THREAD_ID)!;

    expect(ranges).toHaveLength(1);
    expect(editor.state.doc.textBetween(ranges[0]!.from, ranges[0]!.to)).toBe(
      "filled up",
    );
  });

  test("words another thread is on keep that thread: only the one mark changes", () => {
    const document: Y.Doc = createYDocFromMarkdown("The disk filled up.");
    const editor: Editor = openEditor(document);
    const first: string = addPendingComment(
      editor,
      findWords(editor, "disk filled"),
    )!;
    replaceCommentThread(editor, first, OTHER_THREAD_ID);

    const second: string = addPendingComment(
      editor,
      findWords(editor, "filled up"),
    )!;
    replaceCommentThread(editor, second, THREAD_ID);

    const threads: Map<string, string> = getServerThreads(document);

    expect(threads.get(OTHER_THREAD_ID)).toBe("disk filled");
    expect(threads.get(THREAD_ID)).toBe("filled up");
  });

  test("given up, the pending mark is taken off, and nothing else", () => {
    const document: Y.Doc = createYDocFromMarkdown("The disk filled up.");
    const editor: Editor = openEditor(document);
    const saved: string = addPendingComment(editor, findWords(editor, "disk"))!;
    replaceCommentThread(editor, saved, THREAD_ID);
    const pending: string = addPendingComment(
      editor,
      findWords(editor, "filled up"),
    )!;

    expect(removeCommentThread(editor, pending)).toBe(true);

    const threads: Map<string, string> = getServerThreads(document);

    expect(threads.has(pending)).toBe(false);
    expect(threads.get(THREAD_ID)).toBe("disk");
  });

  test("a thread whose words are gone is not found, and nothing changes", () => {
    const editor: Editor = openEditor(createYDocFromMarkdown("Some words."));

    expect(replaceCommentThread(editor, "pending-x-1", THREAD_ID)).toBe(false);
    expect(removeCommentThread(editor, THREAD_ID)).toBe(false);
  });
});

describe("where the threads are", () => {
  test("each saved thread by where its words start, in document order; pending ones left out", () => {
    const editor: Editor = openEditor(
      createYDocFromMarkdown("First words.\n\nSecond words.\n\nThird words."),
    );
    const third: string = addPendingComment(
      editor,
      findWords(editor, "Third"),
    )!;
    replaceCommentThread(editor, third, OTHER_THREAD_ID);
    const first: string = addPendingComment(
      editor,
      findWords(editor, "First"),
    )!;
    replaceCommentThread(editor, first, THREAD_ID);
    addPendingComment(editor, findWords(editor, "Second"));

    const positions: Map<string, number> = getCommentThreadPositions(
      editor.state.doc,
    );

    expect(Array.from(positions.keys()).sort()).toEqual(
      [THREAD_ID, OTHER_THREAD_ID].sort(),
    );
    expect(positions.get(THREAD_ID)!).toBeLessThan(
      positions.get(OTHER_THREAD_ID)!,
    );
  });

  test("revealing a thread puts the caret at its words", () => {
    const editor: Editor = openEditor(
      createYDocFromMarkdown("First words.\n\nSecond words."),
    );
    const pending: string = addPendingComment(
      editor,
      findWords(editor, "Second"),
    )!;
    replaceCommentThread(editor, pending, THREAD_ID);

    expect(revealCommentThread(editor, THREAD_ID)).toBe(true);
    expect(editor.state.selection.from).toBe(findWords(editor, "Second").from);
    expect(revealCommentThread(editor, OTHER_THREAD_ID)).toBe(false);
  });
});

/*
 * A thread's words found from Comments (#13590): brought into the middle of
 * the view - the words themselves, not the paragraph they are in, which can
 * be taller than the view - and lit up for a moment, so the eye lands on
 * them. jsdom draws nothing, scrolls nothing and animates nothing: what the
 * page asks of the browser is recorded instead.
 */
describe("a thread's words shown from Comments", () => {
  interface Scroll {
    element: Element;
    options: unknown;
  }

  interface Flash {
    element: Element;
    keyframes: unknown;
    timing: unknown;
  }

  let scrolls: Array<Scroll> = [];
  let flashes: Array<Flash> = [];
  let isMotionReduced: boolean = false;

  const prototype: Record<string, unknown> =
    Element.prototype as unknown as Record<string, unknown>;
  const originals: Map<string, PropertyDescriptor | undefined> = new Map<
    string,
    PropertyDescriptor | undefined
  >();
  const originalMatchMedia: PropertyDescriptor | undefined =
    Object.getOwnPropertyDescriptor(window, "matchMedia");

  beforeEach(() => {
    scrolls = [];
    flashes = [];
    isMotionReduced = false;

    for (const name of ["scrollIntoView", "animate"]) {
      originals.set(name, Object.getOwnPropertyDescriptor(prototype, name));
    }

    prototype["scrollIntoView"] = function (
      this: Element,
      options?: unknown,
    ): void {
      scrolls.push({ element: this, options: options });
    };
    prototype["animate"] = function (
      this: Element,
      keyframes: unknown,
      timing: unknown,
    ): unknown {
      flashes.push({ element: this, keyframes: keyframes, timing: timing });
      return {};
    };
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string): MediaQueryList => {
        return {
          matches:
            isMotionReduced && query === "(prefers-reduced-motion: reduce)",
          media: query,
        } as MediaQueryList;
      },
    });
  });

  afterEach(() => {
    for (const [name, descriptor] of originals) {
      if (descriptor) {
        Object.defineProperty(prototype, name, descriptor);
      } else {
        delete prototype[name];
      }
    }

    if (originalMatchMedia) {
      Object.defineProperty(window, "matchMedia", originalMatchMedia);
    } else {
      delete (window as unknown as Record<string, unknown>)["matchMedia"];
    }
  });

  // A postmortem with a thread on words over bold and plain text, and another thread after it.
  const openThreads: () => Editor = (): Editor => {
    const editor: Editor = openEditor(
      createYDocFromMarkdown(
        "The disk filled up.\n\nThe **primary** disk filled up at 09:12.\n\nThe alert fired late.",
      ),
    );
    replaceCommentThread(
      editor,
      addPendingComment(editor, findWords(editor, "primary disk"))!,
      THREAD_ID,
    );
    replaceCommentThread(
      editor,
      addPendingComment(editor, findWords(editor, "alert fired"))!,
      OTHER_THREAD_ID,
    );

    return editor;
  };

  const piecesOf: (editor: Editor, threadId: string) => Array<Element> = (
    editor: Editor,
    threadId: string,
  ): Array<Element> => {
    return Array.from(
      editor.view.dom.querySelectorAll("[data-comment-thread]"),
    ).filter((element: Element): boolean => {
      return element.getAttribute("data-comment-thread") === threadId;
    });
  };

  test("the words themselves come into the middle of the view, smoothly", () => {
    const editor: Editor = openThreads();

    expect(revealCommentThread(editor, THREAD_ID)).toBe(true);

    expect(scrolls).toHaveLength(1);
    expect(scrolls[0]!.element).toBe(piecesOf(editor, THREAD_ID)[0]);
    expect(scrolls[0]!.element.textContent).toContain("primary");
    expect(scrolls[0]!.options).toEqual({
      block: "center",
      behavior: "smooth",
    });
  });

  test("and light up for a moment, every piece of them, held while the view scrolls and fading back to how they are drawn", () => {
    const editor: Editor = openThreads();
    const pieces: Array<Element> = piecesOf(editor, THREAD_ID);

    revealCommentThread(editor, THREAD_ID);

    // Over bold and plain text the words are drawn in two pieces: each lights up.
    expect(pieces).toHaveLength(2);
    expect(
      flashes.map((flash: Flash): Element => {
        return flash.element;
      }),
    ).toEqual(pieces);
    expect(
      pieces
        .map((piece: Element): string => {
          return piece.textContent || "";
        })
        .join(""),
    ).toBe("primary disk");

    for (const flash of flashes) {
      expect(flash.keyframes).toBe(REVEALED_WORDS_KEYFRAMES);
      expect(flash.timing).toBe(REVEALED_WORDS_TIMING);
    }

    // Lit, held, then left to fade back: no last frame, so it ends on the page's own look.
    expect(REVEALED_WORDS_KEYFRAMES).toHaveLength(2);
    expect(REVEALED_WORDS_KEYFRAMES[0]).toMatchObject({
      offset: 0,
      backgroundColor: "rgba(250, 204, 21, 0.9)",
    });
    expect(REVEALED_WORDS_KEYFRAMES[1]).toMatchObject({
      offset: 0.4,
      backgroundColor: "rgba(250, 204, 21, 0.9)",
      easing: "ease-out",
    });
    expect(REVEALED_WORDS_TIMING).toEqual({ duration: 1600 });
  });

  test("another thread's words are left as they are", () => {
    const editor: Editor = openThreads();

    revealCommentThread(editor, OTHER_THREAD_ID);

    expect(flashes.length).toBeGreaterThan(0);

    for (const flash of flashes) {
      expect(flash.element.getAttribute("data-comment-thread")).toBe(
        OTHER_THREAD_ID,
      );
      expect(flash.element.textContent).not.toContain("primary");
    }

    expect(scrolls[0]!.element.textContent).toBe("alert fired");
  });

  test("a reader who asks for less motion: the view jumps to the words, and nothing flashes", () => {
    const editor: Editor = openThreads();
    isMotionReduced = true;

    expect(revealCommentThread(editor, THREAD_ID)).toBe(true);

    expect(scrolls).toHaveLength(1);
    expect(scrolls[0]!.element).toBe(piecesOf(editor, THREAD_ID)[0]);
    expect(scrolls[0]!.options).toEqual({ block: "center", behavior: "auto" });
    expect(flashes).toEqual([]);
    // The caret is at the words all the same.
    expect(editor.state.selection.from).toBe(
      findWords(editor, "primary disk").from,
    );
  });

  test("a thread with no words in the postmortem: nothing moves and nothing flashes", () => {
    const editor: Editor = openThreads();
    const selection: number = editor.state.selection.from;

    expect(
      revealCommentThread(editor, "cccccccc-cccc-4ccc-8ccc-cccccccccccc"),
    ).toBe(false);

    expect(scrolls).toEqual([]);
    expect(flashes).toEqual([]);
    expect(editor.state.selection.from).toBe(selection);
  });

  test("where the browser cannot animate, the words are still brought into view", () => {
    const editor: Editor = openThreads();
    delete prototype["animate"];

    expect(revealCommentThread(editor, THREAD_ID)).toBe(true);
    expect(scrolls).toHaveLength(1);
    expect(flashes).toEqual([]);
  });
});

describe("pending threads nobody finished", () => {
  test("when a pending thread began is read off its id", () => {
    const at: number = Date.UTC(2026, 11, 2, 9, 0, 0);
    const id: string = `${PENDING_THREAD_PREFIX}${at.toString(36)}-3`;

    expect(getPendingCommentStartedAt(id)).toBe(at);
    expect(getPendingCommentStartedAt(THREAD_ID)).toBeNull();
    expect(getPendingCommentStartedAt("pending-!!-1")).toBeNull();
  });

  test("only ids the page makes count as pending: nothing else reaches a selector", () => {
    expect(isPendingCommentThreadId("pending-lx2k9a-1")).toBe(true);
    expect(isPendingCommentThreadId(THREAD_ID)).toBe(false);
    expect(isPendingCommentThreadId('pending-1-1"] *{color:red}')).toBe(false);
    expect(isPendingCommentThreadId("pending-ABC-1")).toBe(false);
  });

  test("ones older than a day's half are cleared; one being written now, and saved threads, stay", () => {
    const document: Y.Doc = createYDocFromMarkdown(
      "Old words, new words, kept words.",
    );
    const editor: Editor = openEditor(document);
    const now: number = Date.UTC(2026, 11, 2, 12, 0, 0);

    const realNow: () => number = Date.now;

    try {
      Date.now = (): number => {
        return now - STALE_PENDING_COMMENT_MS - 60_000;
      };
      const old: string = addPendingComment(
        editor,
        findWords(editor, "Old words"),
      )!;

      Date.now = (): number => {
        return now - 60_000;
      };
      const recent: string = addPendingComment(
        editor,
        findWords(editor, "new words"),
      )!;

      const kept: string = addPendingComment(
        editor,
        findWords(editor, "kept words"),
      )!;
      replaceCommentThread(editor, kept, THREAD_ID);

      expect(removeStalePendingComments(editor, now)).toBe(1);

      const threads: Map<string, string> = getServerThreads(document);

      expect(threads.has(old)).toBe(false);
      expect(threads.get(recent)).toBe("new words");
      expect(threads.get(THREAD_ID)).toBe("kept words");
      // Nothing left to clear: nothing changes.
      expect(removeStalePendingComments(editor, now)).toBe(0);
    } finally {
      Date.now = realNow;
    }
  });
});

describe("the highlight of the open threads", () => {
  test("names each open thread's words, the one open in the panel brighter", () => {
    const css: string = getCommentHighlightCss({
      openThreadIds: [THREAD_ID, OTHER_THREAD_ID],
      activeThreadId: OTHER_THREAD_ID,
    });

    expect(css).toContain(`[data-comment-thread="${THREAD_ID}"]`);
    expect(css).toContain(`[data-comment-thread="${OTHER_THREAD_ID}"]`);
    expect(css.split("\n")).toHaveLength(3);
    expect(css.split("\n")[2]).toContain(OTHER_THREAD_ID);
  });

  test("a pending thread is highlighted while its comment is written", () => {
    const css: string = getCommentHighlightCss({
      openThreadIds: ["pending-lx2k9a-1"],
      activeThreadId: "pending-lx2k9a-1",
    });

    expect(css).toContain('[data-comment-thread="pending-lx2k9a-1"]');
  });

  test("an id that is neither a thread's nor a pending one never reaches the style sheet", () => {
    expect(
      getCommentHighlightCss({
        openThreadIds: ['x"] body { display: none } [x="'],
        activeThreadId: null,
      }),
    ).toBe("");
  });
});
