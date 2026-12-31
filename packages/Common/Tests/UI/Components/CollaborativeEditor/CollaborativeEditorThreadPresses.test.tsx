import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { Editor } from "@tiptap/core";
import { Node as ProseMirrorNode } from "@tiptap/pm/model";
import type { SpyInstance } from "jest-mock";
import React from "react";
import { Awareness } from "y-protocols/awareness";
import * as Y from "yjs";
import CollaborativeEditor, {
  getOpenThreadAt,
} from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditor";
import {
  addPendingComment,
  CommentRange,
  replaceCommentThread,
} from "../../../../UI/Components/CollaborativeEditor/CommentMarks";
import DocumentSyncSession from "../../../../UI/Components/CollaborativeEditor/DocumentSyncSession";
import { createYDocFromMarkdown } from "../../../../Utils/CollaborativeDocument/DocumentYjs";

/*
 * Presses in the postmortem and its comment threads (#13590). A press on
 * words an open thread is on opens that thread beside it; a press anywhere
 * else in the postmortem lets the open thread go, as in other editors - the
 * page's way to let go of one now that pressing a thread in Comments always
 * shows its words. Where several threads hold the same words, the press
 * opens the open one, past a resolved one drawn inside it, which is not
 * highlighted and so cannot have been what was meant.
 */

const OPEN_THREAD: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const OTHER_OPEN_THREAD: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const RESOLVED_THREAD: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

afterEach(() => {
  cleanup();
  document.body.innerHTML = "";
});

describe("which open thread a press was on", () => {
  // Words as the editor draws a thread's: a span naming the thread.
  const draw: (html: string) => HTMLElement = (html: string): HTMLElement => {
    const root: HTMLElement = document.createElement("div");
    root.innerHTML = html;
    document.body.appendChild(root);
    return root;
  };

  const wordsOf: (root: HTMLElement, id: string) => HTMLElement = (
    root: HTMLElement,
    id: string,
  ): HTMLElement => {
    return root.querySelector<HTMLElement>(`#${id}`)!;
  };

  test("the thread whose words were pressed, from the words or from inside them", () => {
    const root: HTMLElement = draw(
      `<p>The <span id="words" data-comment-thread="${OPEN_THREAD}">primary <strong id="bold">disk</strong></span> filled up.</p>`,
    );

    expect(getOpenThreadAt(wordsOf(root, "words"), [OPEN_THREAD])).toBe(
      OPEN_THREAD,
    );
    expect(getOpenThreadAt(wordsOf(root, "bold"), [OPEN_THREAD])).toBe(
      OPEN_THREAD,
    );
  });

  test("of two open threads on the same words, the one drawn innermost", () => {
    const root: HTMLElement = draw(
      `<p><span data-comment-thread="${OPEN_THREAD}">The <span id="inner" data-comment-thread="${OTHER_OPEN_THREAD}">disk</span></span></p>`,
    );

    expect(
      getOpenThreadAt(wordsOf(root, "inner"), [OPEN_THREAD, OTHER_OPEN_THREAD]),
    ).toBe(OTHER_OPEN_THREAD);
  });

  test("past a resolved thread drawn inside an open one, to the open one", () => {
    const root: HTMLElement = draw(
      `<p><span data-comment-thread="${OPEN_THREAD}">The <span id="inner" data-comment-thread="${RESOLVED_THREAD}">disk</span></span></p>`,
    );

    expect(getOpenThreadAt(wordsOf(root, "inner"), [OPEN_THREAD])).toBe(
      OPEN_THREAD,
    );
  });

  test("none: words only a resolved thread is on, words of no thread, or no element at all", () => {
    const root: HTMLElement = draw(
      `<p id="plain">The alert fired <span id="resolved" data-comment-thread="${RESOLVED_THREAD}">late</span>.</p>`,
    );

    expect(getOpenThreadAt(wordsOf(root, "resolved"), [OPEN_THREAD])).toBe(
      null,
    );
    expect(getOpenThreadAt(wordsOf(root, "plain"), [OPEN_THREAD])).toBe(null);
    expect(getOpenThreadAt(null, [OPEN_THREAD])).toBe(null);
    expect(getOpenThreadAt(window, [OPEN_THREAD])).toBe(null);
  });
});

describe("presses in the postmortem, on a real editor", () => {
  interface Heard {
    opened: Array<string>;
    pressedAway: number;
  }

  // Where words are in the editor's document, within one run of text.
  const rangeOf: (editor: Editor, words: string) => CommentRange = (
    editor: Editor,
    words: string,
  ): CommentRange => {
    let found: CommentRange | null = null;

    editor.state.doc.descendants(
      (node: ProseMirrorNode, position: number): boolean => {
        if (found) {
          return false;
        }

        const at: number = node.isText ? (node.text || "").indexOf(words) : -1;

        if (at >= 0) {
          found = { from: position + at, to: position + at + words.length };
        }

        return !node.isText;
      },
    );

    return found!;
  };

  const mark: (editor: Editor, words: string, threadId: string) => void = (
    editor: Editor,
    words: string,
    threadId: string,
  ): void => {
    replaceCommentThread(
      editor,
      addPendingComment(editor, rangeOf(editor, words))!,
      threadId,
    );
  };

  // The postmortem's editor as the page renders it, over a document only it has.
  const renderEditor: (
    heard: Heard,
    markdown?: string,
  ) => Promise<Editor> = async (
    heard: Heard,
    markdown?: string,
  ): Promise<Editor> => {
    const document: Y.Doc = createYDocFromMarkdown(
      markdown ??
        "The primary disk filled up at 09:12.\n\nThe alert fired late.",
    );
    const session: DocumentSyncSession = {
      document: document,
      awareness: new Awareness(document),
      person: { id: "morgan", name: "Morgan Lee", color: "#4f46e5" },
    } as unknown as DocumentSyncSession;
    let made: Editor | null = null;

    render(
      <CollaborativeEditor
        session={session}
        isEditable={true}
        ariaLabel="Postmortem"
        placeholder="Write the postmortem"
        getSlashItems={() => {
          return [];
        }}
        openThreadIds={[OPEN_THREAD]}
        activeThreadId={null}
        onThreadClicked={(threadId: string): void => {
          heard.opened.push(threadId);
        }}
        onPressAwayFromThreads={(): void => {
          heard.pressedAway++;
        }}
        onEditor={(editor: Editor | null): void => {
          made = editor;
        }}
      />,
    );

    await waitFor(() => {
      expect(made).not.toBeNull();
    });

    return made!;
  };

  const piecesOf: (editor: Editor, threadId: string) => Array<HTMLElement> = (
    editor: Editor,
    threadId: string,
  ): Array<HTMLElement> => {
    return Array.from(
      editor.view.dom.querySelectorAll<HTMLElement>("[data-comment-thread]"),
    ).filter((element: HTMLElement): boolean => {
      return element.getAttribute("data-comment-thread") === threadId;
    });
  };

  test("a press on an open thread's words opens it, and lets nothing go", async () => {
    const heard: Heard = { opened: [], pressedAway: 0 };
    const editor: Editor = await renderEditor(heard);
    mark(editor, "disk filled up", OPEN_THREAD);

    fireEvent.click(piecesOf(editor, OPEN_THREAD)[0]!);

    expect(heard).toEqual({ opened: [OPEN_THREAD], pressedAway: 0 });
  });

  test("a press anywhere else in the postmortem lets the open thread go - and opens none", async () => {
    const heard: Heard = { opened: [], pressedAway: 0 };
    const editor: Editor = await renderEditor(heard);
    mark(editor, "disk filled up", OPEN_THREAD);
    // A resolved thread's words are drawn plain, and are no thread's to open.
    mark(editor, "late", RESOLVED_THREAD);

    const paragraphs: NodeListOf<HTMLElement> =
      editor.view.dom.querySelectorAll<HTMLElement>("p");

    fireEvent.click(paragraphs[1]!);
    fireEvent.click(piecesOf(editor, RESOLVED_THREAD)[0]!);
    fireEvent.click(editor.view.dom);

    expect(heard).toEqual({ opened: [], pressedAway: 3 });
  });

  test("words both an open thread and a resolved one are on open the open one, however they are drawn", async () => {
    const heard: Heard = { opened: [], pressedAway: 0 };
    const editor: Editor = await renderEditor(heard);
    mark(editor, "primary disk filled up", OPEN_THREAD);
    mark(editor, "disk", RESOLVED_THREAD);

    // The innermost piece holding "disk", whichever thread the editor drew inside.
    const disk: HTMLElement = Array.from(
      editor.view.dom.querySelectorAll<HTMLElement>("[data-comment-thread]"),
    )
      .filter((element: HTMLElement): boolean => {
        return element.textContent === "disk";
      })
      .pop()!;

    expect(disk).toBeDefined();

    fireEvent.click(disk);

    expect(heard).toEqual({ opened: [OPEN_THREAD], pressedAway: 0 });
  });

  /*
   * A Ctrl+click (Cmd+click on a Mac) on a link opens the link (#13701), and
   * does only that: on words an open thread is on, it neither opens the
   * thread nor lets the open one go. A plain press on the link is the
   * editor's, and opens the thread as before.
   */
  test("a Ctrl+click on a link in an open thread's words opens the link alone; a plain press opens the thread", async () => {
    const opened: SpyInstance<typeof window.open> = jest
      .spyOn(window, "open")
      .mockImplementation((): null => {
        return null;
      });

    try {
      const heard: Heard = { opened: [], pressedAway: 0 };
      const editor: Editor = await renderEditor(
        heard,
        "The [runbook](https://runbooks.example.com/postgres-disk) has the steps.",
      );
      mark(editor, "runbook", OPEN_THREAD);

      // The words pressed: the thread's piece, or the link inside it.
      const words: HTMLElement = piecesOf(editor, OPEN_THREAD)[0]!;
      const pressed: HTMLElement = words.querySelector("a") || words;

      expect(words.textContent).toBe("runbook");
      expect(pressed.closest("a")).not.toBeNull();

      fireEvent.mouseDown(pressed, { button: 0, ctrlKey: true });
      fireEvent.mouseUp(pressed, { button: 0, ctrlKey: true });
      fireEvent.click(pressed, { button: 0, ctrlKey: true });

      expect(opened).toHaveBeenCalledWith(
        "https://runbooks.example.com/postgres-disk",
        "_blank",
        "noopener,noreferrer",
      );
      expect(heard).toEqual({ opened: [], pressedAway: 0 });

      fireEvent.click(piecesOf(editor, OPEN_THREAD)[0]!);

      expect(heard).toEqual({ opened: [OPEN_THREAD], pressedAway: 0 });
      expect(opened).toHaveBeenCalledTimes(1);
    } finally {
      opened.mockRestore();
    }
  });
});
