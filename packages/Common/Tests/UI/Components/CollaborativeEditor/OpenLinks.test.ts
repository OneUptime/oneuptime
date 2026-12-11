import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { fireEvent } from "@testing-library/react";
import { Editor } from "@tiptap/core";
import { NodeSelection } from "@tiptap/pm/state";
import type { SpyInstance } from "jest-mock";
import * as Y from "yjs";
import { buildCollaborativeEditorExtensions } from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import {
  getLinkAtCaret,
  getLinkElementAt,
  getOpenableLinkAddress,
  isOpenLinkPress,
  LinkAtCaret,
  openLinkInNewTab,
} from "../../../../UI/Components/CollaborativeEditor/OpenLinks";
import { createYDocFromMarkdown } from "../../../../Utils/CollaborativeDocument/DocumentYjs";

/*
 * FOLLOWING A LINK IN THE POSTMORTEM (#13701).
 *
 * A link pasted into a postmortem - the runbook, the pull request - could
 * not be followed by anyone who may write the postmortem: a click puts the
 * caret in it, as in every editor, and Ctrl+click, Cmd+click and a middle
 * click did nothing either. Now Ctrl+click (Cmd+click on a Mac), a middle
 * click and Alt+Enter open it in a new tab, cut loose from the page, and
 * leave the caret where it was. Only an address a browser may safely be
 * sent to is opened, never javascript: or data:, which anyone writing the
 * shared document could put in a link. Run on real editors bound to real
 * Yjs documents, as the Dashboard's editor runs.
 */

const RUNBOOK: string = "https://runbooks.example.com/postgres-disk";
const WORDS: string = `The [runbook](${RUNBOOK}) has the steps. Disk at 95%.`;

const editors: Array<Editor> = [];
let opened: SpyInstance<typeof window.open>;

beforeAll(() => {
  // jsdom lays nothing out: ProseMirror finds no position under a press.
  document.elementFromPoint = (): null => {
    return null;
  };
});

beforeEach(() => {
  opened = jest.spyOn(window, "open").mockImplementation((): null => {
    return null;
  });
});

afterEach(() => {
  opened.mockRestore();

  while (editors.length > 0) {
    editors.pop()!.destroy();
  }

  document.body.innerHTML = "";
});

function openEditor(
  options: { markdown?: string; isEditable?: boolean } = {},
): Editor {
  const element: HTMLElement = document.createElement("div");
  document.body.appendChild(element);

  const yDocument: Y.Doc = createYDocFromMarkdown(options.markdown ?? WORDS);
  const editor: Editor = new Editor({
    element: element,
    editable: options.isEditable ?? true,
    extensions: buildCollaborativeEditorExtensions({ document: yDocument }),
  });

  editors.push(editor);
  return editor;
}

// Where words start in the editor's one paragraph: its text starts one position in.
function positionOf(editor: Editor, words: string): number {
  return editor.state.doc.textContent.indexOf(words) + 1;
}

function linkIn(editor: Editor): HTMLAnchorElement {
  return editor.view.dom.querySelector("a")!;
}

/*
 * A press as a person makes it: the button goes down and up on the same
 * spot, and the browser clicks there - the middle button's click is an
 * auxclick. Whether each was kept from the editor and the browser.
 */
function press(
  target: Element,
  init: MouseEventInit,
): { down: boolean; up: boolean; click: boolean } {
  const down: boolean = !fireEvent.mouseDown(target, init);
  const up: boolean = !fireEvent.mouseUp(target, init);
  const click: boolean =
    init.button === 1
      ? !target.dispatchEvent(
          new MouseEvent("auxclick", {
            bubbles: true,
            cancelable: true,
            ...init,
          }),
        )
      : !fireEvent.click(target, init);

  return { down, up, click };
}

describe("which addresses a link may be opened at", () => {
  test("web addresses, email addresses, phone numbers and pages of this site", () => {
    for (const address of [
      RUNBOOK,
      "http://grafana.internal:3000/d/disk",
      "HTTPS://EXAMPLE.COM",
      "mailto:sre@example.com",
      "tel:+15550100",
      "/dashboard/10000000-0000-4000-8000-0000000000a1/incidents",
      "#timeline",
    ]) {
      expect(getOpenableLinkAddress(address)).toBe(address);
    }

    // As written, without the spaces round it.
    expect(getOpenableLinkAddress(`  ${RUNBOOK}  `)).toBe(RUNBOOK);
  });

  test("never javascript:, vbscript: or data:, however they are written", () => {
    for (const address of [
      "javascript:alert(1)",
      "JavaScript:alert(document.cookie)",
      " javascript:alert(1)",
      "java\nscript:alert(1)",
      "java\tscript:alert(1)",
      "\u0000javascript:alert(1)",
      "vbscript:msgbox(1)",
      "data:text/html,<script>alert(1)</script>",
      "DATA:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
    ]) {
      expect(getOpenableLinkAddress(address)).toBeNull();
    }
  });

  test("nothing for no address, or for one a browser would read as a page of this site by mistake", () => {
    expect(getOpenableLinkAddress("")).toBeNull();
    expect(getOpenableLinkAddress("   ")).toBeNull();
    expect(getOpenableLinkAddress(null)).toBeNull();
    expect(getOpenableLinkAddress(undefined)).toBeNull();
    expect(getOpenableLinkAddress(42)).toBeNull();
    // A bare domain is a path of the page it is on, not the site.
    expect(getOpenableLinkAddress("runbooks.example.com/disk")).toBeNull();
  });

  test("opens one in a tab of its own, cut loose from the page, and opens none that may not be", () => {
    expect(openLinkInNewTab(RUNBOOK)).toBe(true);
    expect(opened).toHaveBeenCalledWith(
      RUNBOOK,
      "_blank",
      "noopener,noreferrer",
    );

    opened.mockClear();

    expect(openLinkInNewTab("javascript:alert(1)")).toBe(false);
    expect(openLinkInNewTab("")).toBe(false);
    expect(opened).not.toHaveBeenCalled();
  });
});

describe("which presses open a link", () => {
  const button: (init: MouseEventInit) => MouseEvent = (
    init: MouseEventInit,
  ): MouseEvent => {
    return new MouseEvent("click", init);
  };

  test("Ctrl with the main button on Windows and Linux, Cmd on a Mac", () => {
    expect(isOpenLinkPress(button({ button: 0, ctrlKey: true }), false)).toBe(
      true,
    );
    expect(isOpenLinkPress(button({ button: 0, metaKey: true }), true)).toBe(
      true,
    );
    // Opening it in a new window, as a browser does with Shift too.
    expect(
      isOpenLinkPress(
        button({ button: 0, ctrlKey: true, shiftKey: true }),
        false,
      ),
    ).toBe(true);
  });

  test("the middle button, as on any link", () => {
    expect(isOpenLinkPress(button({ button: 1 }), false)).toBe(true);
    expect(isOpenLinkPress(button({ button: 1 }), true)).toBe(true);
  });

  test("not a plain press, which puts the caret in the link, nor a Ctrl+click on a Mac, which is a right click", () => {
    expect(isOpenLinkPress(button({ button: 0 }), false)).toBe(false);
    expect(isOpenLinkPress(button({ button: 0 }), true)).toBe(false);
    expect(isOpenLinkPress(button({ button: 0, ctrlKey: true }), true)).toBe(
      false,
    );
    // The Windows key is the system's.
    expect(isOpenLinkPress(button({ button: 0, metaKey: true }), false)).toBe(
      false,
    );
    // Alt+click downloads a link in a browser; the right button is a menu's.
    expect(
      isOpenLinkPress(
        button({ button: 0, ctrlKey: true, altKey: true }),
        false,
      ),
    ).toBe(false);
    expect(isOpenLinkPress(button({ button: 2, ctrlKey: true }), false)).toBe(
      false,
    );
  });

  test("the link pressed is the one inside the editor, from its words or from inside them", () => {
    const root: HTMLElement = document.createElement("div");
    root.innerHTML = `<p>See <a href="${RUNBOOK}">the <strong>runbook</strong></a>.</p>`;
    document.body.appendChild(root);

    const outside: HTMLAnchorElement = document.createElement("a");
    outside.href = RUNBOOK;
    document.body.appendChild(outside);

    const link: HTMLAnchorElement = root.querySelector("a")!;
    const strong: HTMLElement = root.querySelector("strong")!;

    expect(getLinkElementAt(link, root)).toBe(link);
    expect(getLinkElementAt(strong, root)).toBe(link);
    expect(getLinkElementAt(strong.firstChild, root)).toBe(link);
    expect(getLinkElementAt(root.querySelector("p"), root)).toBeNull();
    expect(getLinkElementAt(outside, root)).toBeNull();
    expect(getLinkElementAt(null, root)).toBeNull();
    expect(getLinkElementAt(window, root)).toBeNull();
  });
});

describe("the link the caret is in", () => {
  test("in its words, or just after them: its address and where its words are", () => {
    const editor: Editor = openEditor();
    const start: number = positionOf(editor, "runbook");
    const end: number = start + "runbook".length;

    for (const caret of [start + 1, start + 3, end]) {
      editor.commands.setTextSelection(caret);

      const link: LinkAtCaret | null = getLinkAtCaret(editor.state);

      expect(link).toEqual({ href: RUNBOOK, from: start, to: end });
    }
  });

  test("none with the caret before it or in other words, nor with words selected", () => {
    const editor: Editor = openEditor();
    const start: number = positionOf(editor, "runbook");

    editor.commands.setTextSelection(positionOf(editor, "steps"));
    expect(getLinkAtCaret(editor.state)).toBeNull();

    editor.commands.setTextSelection(start - 2);
    expect(getLinkAtCaret(editor.state)).toBeNull();

    // Words of the link selected are words selected: the menu over them is up.
    editor.commands.setTextSelection({ from: start + 1, to: start + 4 });
    expect(getLinkAtCaret(editor.state)).toBeNull();
  });

  test("its address as the document holds it, whatever it is", () => {
    const editor: Editor = openEditor({ markdown: "Plain words." });

    // As a client of its own could write it into the shared document.
    editor.commands.setTextSelection({ from: 1, to: 6 });
    editor.commands.setMark("link", { href: "javascript:alert(1)" });
    editor.commands.setTextSelection(3);

    expect(getLinkAtCaret(editor.state)?.href).toBe("javascript:alert(1)");
  });
});

describe("Ctrl+click and a middle click on a link in the postmortem", () => {
  test("Ctrl+click opens it in a new tab, cut loose from the page, and leaves the caret where it was", () => {
    const editor: Editor = openEditor();
    const caret: number = positionOf(editor, "Disk");
    editor.commands.setTextSelection(caret);

    const kept: { down: boolean; up: boolean; click: boolean } = press(
      linkIn(editor),
      { button: 0, ctrlKey: true },
    );

    expect(opened).toHaveBeenCalledTimes(1);
    expect(opened).toHaveBeenCalledWith(
      RUNBOOK,
      "_blank",
      "noopener,noreferrer",
    );
    // Kept from the editor and the browser: no caret moved, no block selected.
    expect(kept).toEqual({ down: true, up: true, click: true });
    expect(editor.state.selection.head).toBe(caret);
    expect(editor.state.selection).not.toBeInstanceOf(NodeSelection);
  });

  test("from the words of a link drawn inside other marks too", () => {
    const editor: Editor = openEditor({
      markdown: `See the [**bold runbook**](${RUNBOOK}).`,
    });

    press(editor.view.dom.querySelector("strong")!, {
      button: 0,
      ctrlKey: true,
    });

    expect(opened).toHaveBeenCalledWith(
      RUNBOOK,
      "_blank",
      "noopener,noreferrer",
    );
  });

  test("a middle click opens it too, and pastes nothing", () => {
    const editor: Editor = openEditor();

    const kept: { down: boolean; up: boolean; click: boolean } = press(
      linkIn(editor),
      { button: 1 },
    );

    expect(opened).toHaveBeenCalledTimes(1);
    expect(opened).toHaveBeenCalledWith(
      RUNBOOK,
      "_blank",
      "noopener,noreferrer",
    );
    // Linux pastes the selection as the middle button comes up.
    expect(kept).toEqual({ down: true, up: true, click: true });
  });

  test("a plain press is the editor's, to put the caret in the link: nothing opens", () => {
    const editor: Editor = openEditor();

    const kept: { down: boolean; up: boolean; click: boolean } = press(
      linkIn(editor),
      { button: 0 },
    );

    expect(opened).not.toHaveBeenCalled();
    expect(kept.click).toBe(false);
  });

  test("Ctrl+click away from a link is the editor's", () => {
    const editor: Editor = openEditor();

    const kept: { down: boolean; up: boolean; click: boolean } = press(
      editor.view.dom.querySelector("p")!,
      { button: 0, ctrlKey: true },
    );

    expect(opened).not.toHaveBeenCalled();
    expect(kept.click).toBe(false);
  });

  test("for someone who may only read the postmortem, a press is the browser's, which opens the link as any other", () => {
    const editor: Editor = openEditor({ isEditable: false });

    const link: HTMLAnchorElement = linkIn(editor);
    const kept: { down: boolean; up: boolean; click: boolean } = press(link, {
      button: 0,
      ctrlKey: true,
    });

    expect(opened).not.toHaveBeenCalled();
    expect(kept.click).toBe(false);
    // In a new tab, never passing the page on: the link's own.
    expect(link.getAttribute("href")).toBe(RUNBOOK);
    expect(link.getAttribute("target")).toBe("_blank");
    expect(link.getAttribute("rel")).toContain("noopener");
    expect(link.getAttribute("rel")).toContain("noreferrer");
  });

  test("a link whose address must never open opens nothing, and the press still does nothing else", () => {
    const editor: Editor = openEditor({ markdown: "Plain words." });

    // As a client of its own could write it into the shared document.
    editor.commands.setTextSelection({ from: 1, to: 6 });
    editor.commands.setMark("link", { href: "javascript:alert(1)" });
    editor.commands.setTextSelection(8);

    const link: HTMLAnchorElement = linkIn(editor);
    // The editor draws it with no address at all.
    expect(link.getAttribute("href")).toBe("");

    const kept: { down: boolean; up: boolean; click: boolean } = press(link, {
      button: 0,
      ctrlKey: true,
    });

    expect(opened).not.toHaveBeenCalled();
    expect(kept).toEqual({ down: true, up: true, click: true });
    expect(editor.state.selection.head).toBe(8);
  });
});

describe("Alt+Enter with the caret in a link", () => {
  function pressAltEnter(
    editor: Editor,
    init: Partial<KeyboardEventInit> = {},
  ): boolean {
    return !fireEvent.keyDown(editor.view.dom, {
      key: "Enter",
      altKey: true,
      ...init,
    });
  }

  test("opens it in a new tab, and is the link's: nothing is typed", () => {
    const editor: Editor = openEditor();
    editor.commands.setTextSelection(positionOf(editor, "runbook") + 2);
    const before: string = editor.getText();

    expect(pressAltEnter(editor)).toBe(true);

    expect(opened).toHaveBeenCalledWith(
      RUNBOOK,
      "_blank",
      "noopener,noreferrer",
    );
    expect(editor.getText()).toBe(before);
  });

  test("away from a link, and with other keys held, it is the editor's", () => {
    const editor: Editor = openEditor();

    editor.commands.setTextSelection(positionOf(editor, "steps"));
    pressAltEnter(editor);

    editor.commands.setTextSelection(positionOf(editor, "runbook") + 2);
    pressAltEnter(editor, { shiftKey: true });
    pressAltEnter(editor, { ctrlKey: true });
    pressAltEnter(editor, { metaKey: true });
    pressAltEnter(editor, { isComposing: true });
    // Enter alone starts a new line, as always.
    fireEvent.keyDown(editor.view.dom, { key: "Enter" });

    expect(opened).not.toHaveBeenCalled();
  });

  test("in a postmortem the person may only read, it opens nothing", () => {
    const editor: Editor = openEditor({ isEditable: false });
    editor.commands.setTextSelection(positionOf(editor, "runbook") + 2);

    pressAltEnter(editor);

    expect(opened).not.toHaveBeenCalled();
  });

  test("a link whose address must never open opens nothing", () => {
    const editor: Editor = openEditor({ markdown: "Plain words." });

    editor.commands.setTextSelection({ from: 1, to: 6 });
    editor.commands.setMark("link", { href: "javascript:alert(1)" });
    editor.commands.setTextSelection(3);

    pressAltEnter(editor);

    expect(opened).not.toHaveBeenCalled();
  });
});
