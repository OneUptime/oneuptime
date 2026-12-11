import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { Editor } from "@tiptap/core";
import React, { ReactElement, useState } from "react";
import * as Y from "yjs";
import {
  buildCollaborativeEditorExtensions,
  SLASH_COMMANDS_PLUGIN_KEY,
  SlashCommandItem,
} from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import SelectionMenu from "../../../../UI/Components/CollaborativeEditor/SelectionMenu";
import SuggestionMenuStore from "../../../../UI/Components/CollaborativeEditor/SuggestionMenuStore";
import {
  createYDocFromMarkdown,
  yDocToMarkdown,
} from "../../../../Utils/CollaborativeDocument/DocumentYjs";

/*
 * Escape and the menu over selected words (#12705). Escape puts it away, as
 * it does every menu, and is spent there: the link's address closes, back
 * to the menu over the words, as Cancel does; the menu itself goes with the
 * selection, the caret left where the selection ended. The next Escape is
 * the page's - a postmortem written full screen leaves it on that one -
 * never the same press. A dialog or a menu in front of the postmortem hears
 * its own Escape. Run on a real editor bound to a real Yjs document.
 *
 * And it is drawn while where the selected words start can be seen
 * (#13602): scrolled under the full-screen view's bar or the page's sticky
 * header, they take it with them - its Escape the page's then - and bring
 * it back. The link's address, once opened, stays.
 */

const WORDS: string = "The disk filled up at 09:12.";

const editors: Array<Editor> = [];

// What the page hears of each Escape, as the key bubbles up to the window.
let heardByPage: Array<{ defaultPrevented: boolean }> = [];

const onPageKeyDown: (event: KeyboardEvent) => void = (
  event: KeyboardEvent,
): void => {
  if (event.key === "Escape") {
    heardByPage.push({ defaultPrevented: event.defaultPrevented });
  }
};

beforeAll(() => {
  // A line of words where ProseMirror measures them: jsdom draws nothing.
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
  // The editor brings its caret into view as it takes the focus back.
  window.scrollBy = (): void => {};
});

beforeEach(() => {
  heardByPage = [];
  window.addEventListener("keydown", onPageKeyDown);
});

afterEach(() => {
  cleanup();
  window.removeEventListener("keydown", onPageKeyDown);

  while (editors.length > 0) {
    editors.pop()!.destroy();
  }

  documents.clear();

  document.body.innerHTML = "";
  document.documentElement.style.removeProperty("--app-header-height");
});

// The shared document each editor is bound to, as the server reads it.
const documents: Map<Editor, Y.Doc> = new Map();

function openEditor(
  options: {
    isEditable?: boolean;
    parent?: HTMLElement;
    markdown?: string;
    slashStore?: SuggestionMenuStore<SlashCommandItem>;
  } = {},
): Editor {
  const element: HTMLElement = document.createElement("div");
  (options.parent || document.body).appendChild(element);

  const yDocument: Y.Doc = createYDocFromMarkdown(options.markdown ?? WORDS);
  const editor: Editor = new Editor({
    element: element,
    editable: options.isEditable ?? true,
    extensions: buildCollaborativeEditorExtensions({
      document: yDocument,
      slashStore: options.slashStore,
      getSlashItems: (): Array<SlashCommandItem> => {
        return [];
      },
    }),
  });

  editors.push(editor);
  documents.set(editor, yDocument);
  return editor;
}

interface Harness {
  linkChanges: Array<boolean>;
  comments: number;
}

// The menu as the editor draws it: the editor keeps whether the link's address is open.
function renderMenu(
  editor: Editor,
  options: { isEditable?: boolean; canComment?: boolean } = {},
): Harness {
  const harness: Harness = { linkChanges: [], comments: 0 };
  const isEditable: boolean = options.isEditable ?? true;

  function Menu(): ReactElement {
    const [isLinkOpen, setIsLinkOpen] = useState<boolean>(false);

    return (
      <SelectionMenu
        editor={editor}
        isEditable={isEditable}
        onComment={
          options.canComment === false
            ? undefined
            : (): void => {
                harness.comments++;
              }
        }
        isLinkOpen={isLinkOpen}
        onLinkOpenChange={(isOpen: boolean): void => {
          harness.linkChanges.push(isOpen);
          setIsLinkOpen(isOpen);
        }}
      />
    );
  }

  render(<Menu />);
  return harness;
}

/*
 * Words selected as a person selects them, from `anchor` to `head`: the
 * window's selection across them, as a drag leaves it - which is all a
 * reader's selection is - and the editor's.
 */
async function select(
  editor: Editor,
  anchor: number,
  head: number,
): Promise<void> {
  await act(async () => {
    editor.view.dom.focus();

    // The one paragraph's words: its text starts one position in.
    const text: Node = editor.view.dom.querySelector("p")!.firstChild!;
    window.getSelection()!.setBaseAndExtent(text, anchor - 1, text, head - 1);

    editor.commands.setTextSelection({ from: anchor, to: head });
  });
}

async function pressEscape(
  target: Element,
  init: Partial<KeyboardEventInit> = {},
): Promise<void> {
  await act(async () => {
    fireEvent.keyDown(target, { key: "Escape", ...init });
  });
}

function toolbar(): HTMLElement | null {
  return screen.queryByTestId("collaborative-editor-toolbar");
}

function linkAddress(): HTMLElement | null {
  return document.querySelector(
    '[data-testid="collaborative-editor-link-address"]',
  );
}

describe("Escape and the menu over selected words", () => {
  test("puts the menu away with the selection, the caret where the selection ended, and is spent", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    // Selected from the end of "disk" back to the start of "The".
    await select(editor, 9, 1);

    expect(toolbar()).toBeInTheDocument();

    await pressEscape(editor.view.dom);

    expect(toolbar()).toBeNull();
    expect(editor.state.selection.empty).toBe(true);
    expect(editor.state.selection.head).toBe(1);
    // The words are as they were.
    expect(editor.getText()).toBe(WORDS);
    // Spent: nothing after the menu hears it.
    expect(heardByPage).toEqual([]);
  });

  test("a selection made forwards leaves the caret at its end", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 5, 9);
    await pressEscape(editor.view.dom);

    expect(editor.state.selection.empty).toBe(true);
    expect(editor.state.selection.head).toBe(9);
  });

  test("the next Escape, with nothing selected, is the page's", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);
    await pressEscape(editor.view.dom);
    await pressEscape(editor.view.dom);

    expect(heardByPage).toEqual([{ defaultPrevented: false }]);
  });

  test("with nothing selected, the menu is not up and Escape is the page's", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await act(async () => {
      editor.view.dom.focus();
      editor.commands.setTextSelection(3);
    });

    expect(toolbar()).toBeNull();

    await pressEscape(editor.view.dom);

    expect(heardByPage).toEqual([{ defaultPrevented: false }]);
    expect(editor.state.selection.head).toBe(3);
  });

  test("for someone who may only read and comment, the menu with Comment goes too", async () => {
    const editor: Editor = openEditor({ isEditable: false });
    renderMenu(editor, { isEditable: false });

    await select(editor, 1, 9);

    expect(toolbar()).toBeInTheDocument();
    expect(screen.getByTestId("collaborative-editor-comment")).toBeVisible();
    expect(screen.queryByTestId("collaborative-editor-bold")).toBeNull();

    // The focus is wherever the reader left it: the window hears the key.
    await pressEscape(document.body);

    expect(toolbar()).toBeNull();
    expect(editor.state.selection.empty).toBe(true);
    expect(heardByPage).toEqual([]);
  });

  test("someone who may neither write nor comment has no menu, and Escape is the page's", async () => {
    const editor: Editor = openEditor({ isEditable: false });
    renderMenu(editor, { isEditable: false, canComment: false });

    await select(editor, 1, 9);

    expect(toolbar()).toBeNull();

    await pressEscape(document.body);

    expect(heardByPage).toEqual([{ defaultPrevented: false }]);
    // The selection is theirs to keep.
    expect(editor.state.selection.empty).toBe(false);
  });
});

describe("Escape and the link's address", () => {
  test("closes it as Cancel does: back to the menu over the words, still selected, the focus in the postmortem", async () => {
    const editor: Editor = openEditor();
    const harness: Harness = renderMenu(editor);

    await select(editor, 1, 9);
    await act(async () => {
      fireEvent.click(screen.getByTestId("collaborative-editor-link"));
    });

    const address: HTMLElement = linkAddress()!;
    expect(address).toBeInTheDocument();

    await act(async () => {
      fireEvent.change(address, { target: { value: "https://status.acme" } });
    });
    await pressEscape(address);

    expect(linkAddress()).toBeNull();
    expect(harness.linkChanges).toEqual([true, false]);
    // Nothing applied: the words carry no link.
    expect(editor.isActive("link")).toBe(false);
    expect(editor.getHTML()).not.toContain("status.acme");
    // The words still selected, the menu over them again.
    expect(editor.state.selection.from).toBe(1);
    expect(editor.state.selection.to).toBe(9);
    expect(toolbar()).toBeInTheDocument();
    // Spent.
    expect(heardByPage).toEqual([]);

    await waitFor(() => {
      expect(document.activeElement).toBe(editor.view.dom);
    });
  });

  test("one Escape closes the address, the next the menu, and only the third is the page's", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);
    await act(async () => {
      fireEvent.click(screen.getByTestId("collaborative-editor-link"));
    });

    await pressEscape(linkAddress()!);
    expect(linkAddress()).toBeNull();
    expect(toolbar()).toBeInTheDocument();

    await act(async () => {
      editor.view.dom.focus();
    });
    await pressEscape(editor.view.dom);
    expect(toolbar()).toBeNull();
    expect(heardByPage).toEqual([]);

    await pressEscape(editor.view.dom);
    expect(heardByPage).toEqual([{ defaultPrevented: false }]);
  });
});

describe("an Escape that is not the menu's", () => {
  test("a dialog or a menu in front hears its own", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);

    const dialog: HTMLElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.appendChild(dialog);

    await pressEscape(dialog);

    // The words still selected, and the Escape went on to the dialog and the page.
    expect(editor.state.selection.empty).toBe(false);
    expect(heardByPage).toEqual([{ defaultPrevented: false }]);
  });

  test("an Escape that ends the composing of a word is the input method's", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);
    await pressEscape(editor.view.dom, { isComposing: true });

    expect(editor.state.selection.empty).toBe(false);
    expect(toolbar()).toBeInTheDocument();
  });

  test("an Escape in a chord is not the menu's", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);

    for (const chord of [
      { metaKey: true },
      { ctrlKey: true },
      { altKey: true },
      { shiftKey: true },
    ]) {
      await pressEscape(editor.view.dom, chord);
    }

    expect(editor.state.selection.empty).toBe(false);
    expect(toolbar()).toBeInTheDocument();
  });

  test("an Escape something before it took (a tooltip's) is left alone", async () => {
    const takeEscape: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      event.preventDefault();
    };

    // Heard on the window before the menu's own listener, as a tooltip's is.
    window.addEventListener("keydown", takeEscape, true);

    try {
      const editor: Editor = openEditor();
      renderMenu(editor);

      await select(editor, 1, 9);
      await pressEscape(editor.view.dom);

      expect(editor.state.selection.empty).toBe(false);
      expect(toolbar()).toBeInTheDocument();
    } finally {
      window.removeEventListener("keydown", takeEscape, true);
    }
  });

  test("once the menu is gone from the page, it hears nothing", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);

    cleanup();

    await pressEscape(editor.view.dom);

    expect(editor.state.selection.empty).toBe(false);
    expect(heardByPage).toEqual([{ defaultPrevented: false }]);
  });

  test("other keys are the editor's", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);

    for (const key of ["Enter", "a", "ArrowLeft", "Tab"]) {
      await act(async () => {
        fireEvent.keyDown(document.body, { key: key });
      });
    }

    expect(editor.state.selection.empty).toBe(false);
    expect(toolbar()).toBeInTheDocument();
  });
});

/*
 * The menu is the page's, under whatever stands in front of the page
 * (#13598): the words can stay selected while a dialog opens - its focus on
 * a button leaves the selection where it was - and the menu, drawn on the
 * layer every popup is, was left over the dialog.
 */
describe("a dialog or a menu in front of the postmortem", () => {
  // A dialog opening over the page, its first button taking the focus.
  async function openDialog(): Promise<HTMLElement> {
    const dialog: HTMLElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    const close: HTMLButtonElement = document.createElement("button");
    close.textContent = "Close";
    dialog.appendChild(close);
    document.body.appendChild(dialog);

    await act(async () => {
      close.focus();
      fireEvent.focusIn(close);
    });

    return dialog;
  }

  test("hides the menu while it is open, the words still selected, and it comes back as the dialog closes", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);
    expect(toolbar()).toBeInTheDocument();

    const dialog: HTMLElement = await openDialog();

    expect(toolbar()).toBeNull();
    expect(editor.state.selection.empty).toBe(false);

    // Closed, the focus given back to the postmortem.
    dialog.remove();
    await act(async () => {
      fireEvent.focusIn(editor.view.dom);
    });

    expect(toolbar()).toBeInTheDocument();
  });

  test("a menu open over the page hides it too", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);

    const menu: HTMLElement = document.createElement("div");
    menu.setAttribute("role", "menu");
    document.body.appendChild(menu);

    await act(async () => {
      fireEvent.focusIn(menu);
    });

    expect(toolbar()).toBeNull();
  });

  test("the link's address is not drawn over a dialog either", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /link/i }));
    });

    expect(linkAddress()).toBeInTheDocument();

    await openDialog();

    expect(linkAddress()).toBeNull();
  });

  test("a postmortem inside the frontmost dialog keeps its menu", async () => {
    const dialog: HTMLElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    document.body.appendChild(dialog);

    const element: HTMLElement = document.createElement("div");
    dialog.appendChild(element);

    const editor: Editor = new Editor({
      element: element,
      extensions: buildCollaborativeEditorExtensions({
        document: createYDocFromMarkdown(WORDS),
      }),
    });

    editors.push(editor);
    renderMenu(editor);

    await select(editor, 1, 9);

    expect(toolbar()).toBeInTheDocument();
  });
});

describe("where the selected words start, out of sight (#13602)", () => {
  // The words are a line at 200 to 218 on the window (the Range stand-in above).
  function placeAt(element: HTMLElement, top: number, height: number): void {
    element.getBoundingClientRect = (): DOMRect => {
      return {
        x: 0,
        y: top,
        left: 0,
        top: top,
        width: 1024,
        height: height,
        right: 1024,
        bottom: top + height,
        toJSON: (): string => {
          return "";
        },
      } as DOMRect;
    };
  }

  // The full-screen view's box, which scrolls the postmortem under the view's bar.
  function scroller(): HTMLElement {
    const box: HTMLElement = document.createElement("div");
    box.style.overflowY = "auto";
    placeAt(box, 64, 704);
    document.body.appendChild(box);
    return box;
  }

  async function scrolled(box: HTMLElement, top: number): Promise<void> {
    placeAt(box, top, 768 - top);
    await act(async () => {
      fireEvent.scroll(box);
    });
  }

  test("scrolled up under the full-screen view's bar, they take the menu with them - the words still selected - and bring it back", async () => {
    const box: HTMLElement = scroller();
    const editor: Editor = openEditor({ parent: box });
    renderMenu(editor);

    await select(editor, 1, 9);

    expect(toolbar()).toBeInTheDocument();

    // The box's top below the words: they are above it, under the bar.
    await scrolled(box, 240);

    expect(toolbar()).toBeNull();
    expect(editor.state.selection.empty).toBe(false);

    await scrolled(box, 64);

    expect(toolbar()).toBeInTheDocument();
  });

  test("under the page's sticky header, the same", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    await select(editor, 1, 9);

    expect(toolbar()).toBeInTheDocument();

    document.documentElement.style.setProperty("--app-header-height", "240px");
    await act(async () => {
      fireEvent.scroll(window);
    });

    expect(toolbar()).toBeNull();

    document.documentElement.style.setProperty("--app-header-height", "64px");
    await act(async () => {
      fireEvent.scroll(window);
    });

    expect(toolbar()).toBeInTheDocument();
  });

  test("its Escape is the page's then - the full-screen view leaves on it - and the words stay selected", async () => {
    const box: HTMLElement = scroller();
    const editor: Editor = openEditor({ parent: box });
    renderMenu(editor);

    await select(editor, 1, 9);
    await scrolled(box, 240);
    await pressEscape(editor.view.dom);

    expect(heardByPage).toEqual([{ defaultPrevented: false }]);
    expect(editor.state.selection.empty).toBe(false);
  });

  test("the link's address, once opened, stays as they go: its field holds what is being typed", async () => {
    const box: HTMLElement = scroller();
    const editor: Editor = openEditor({ parent: box });
    renderMenu(editor);

    await select(editor, 1, 9);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /link/i }));
    });

    const field: HTMLInputElement = linkAddress() as HTMLInputElement;

    await act(async () => {
      fireEvent.change(field, {
        target: { value: "https://runbooks.acme.test" },
      });
    });
    await scrolled(box, 240);

    expect(linkAddress()).toBeInTheDocument();
    expect(linkAddress()).toHaveValue("https://runbooks.acme.test");
  });

  test("the card under a link goes with the link too - its Escape the page's then - and comes back with it (#13701)", async () => {
    const box: HTMLElement = scroller();
    const editor: Editor = openEditor({
      parent: box,
      markdown: "The [runbook](https://runbooks.acme.test) has the steps.",
    });
    renderMenu(editor);

    await act(async () => {
      editor.view.dom.focus();
      editor.commands.setTextSelection(8);
    });

    expect(
      screen.getByTestId("collaborative-editor-link-card"),
    ).toBeInTheDocument();

    await scrolled(box, 240);

    expect(screen.queryByTestId("collaborative-editor-link-card")).toBeNull();

    await pressEscape(editor.view.dom);

    expect(heardByPage).toEqual([{ defaultPrevented: false }]);
    expect(editor.state.selection.head).toBe(8);

    await scrolled(box, 64);

    expect(
      screen.getByTestId("collaborative-editor-link-card"),
    ).toBeInTheDocument();
  });
});

/*
 * The card under a link (#13701). A press on a link puts the caret in it, as
 * in every editor, and nothing followed it for anyone who may write the
 * postmortem. With the caret in a link, a card under it shows where it goes:
 * its address, which opens it in a new tab, cut loose from the page; Edit
 * Link; and Remove Link. Escape puts it away as it puts away the menu over
 * words. And the address typed for a link is read as the Markdown editor
 * reads it.
 */
describe("the card under a link (#13701)", () => {
  const RUNBOOK: string = "https://runbooks.example.com/postgres-disk";
  // "The " is 1 to 5; the link's words "runbook" are 5 to 12.
  const LINKED: string = `The [runbook](${RUNBOOK}) has the steps.`;
  const IN_LINK: number = 8;

  function card(): HTMLElement | null {
    return screen.queryByTestId("collaborative-editor-link-card");
  }

  function openAddress(): HTMLAnchorElement | null {
    return screen.queryByTestId(
      "collaborative-editor-link-card-open",
    ) as HTMLAnchorElement | null;
  }

  async function placeCaret(editor: Editor, position: number): Promise<void> {
    await act(async () => {
      editor.view.dom.focus();
      editor.commands.setTextSelection(position);
    });
  }

  /*
   * Words selected across the link's own text, as a drag leaves them: the
   * window's selection where the editor draws them, and the editor's.
   */
  async function selectAcross(
    editor: Editor,
    anchor: number,
    head: number,
  ): Promise<void> {
    await act(async () => {
      editor.view.dom.focus();

      const from: { node: Node; offset: number } = editor.view.domAtPos(anchor);
      const to: { node: Node; offset: number } = editor.view.domAtPos(head);
      window
        .getSelection()!
        .setBaseAndExtent(from.node, from.offset, to.node, to.offset);

      editor.commands.setTextSelection({ from: anchor, to: head });
    });
  }

  // A link written into the shared document as another client could write it.
  function linkWords(
    editor: Editor,
    from: number,
    to: number,
    href: string,
  ): void {
    editor.commands.setTextSelection({ from: from, to: to });
    editor.commands.setMark("link", { href: href });
  }

  test("with the caret in a link, a card under it shows where it goes, and its address opens it in a new tab, cut loose from the page", async () => {
    const editor: Editor = openEditor({ markdown: LINKED });
    renderMenu(editor);

    await placeCaret(editor, IN_LINK);

    expect(card()).toBeInTheDocument();
    expect(card()).toHaveAttribute("role", "toolbar");
    expect(card()).toHaveAccessibleName("Link");

    const address: HTMLAnchorElement = openAddress()!;
    expect(address).toHaveTextContent(RUNBOOK);
    expect(address).toHaveAttribute("href", RUNBOOK);
    expect(address).toHaveAttribute("target", "_blank");
    expect(address.getAttribute("rel")!.split(" ")).toEqual(
      expect.arrayContaining(["noopener", "noreferrer"]),
    );
    // Its keys, for whoever looks: Alt+Enter opens it.
    expect(address.getAttribute("title")).toMatch(
      /^Open Link \((Alt\+Enter|⌥↵)\)$/,
    );

    expect(
      screen.getByTestId("collaborative-editor-link-card-edit"),
    ).toHaveAccessibleName("Edit Link");
    expect(
      screen.getByTestId("collaborative-editor-link-card-remove"),
    ).toHaveAccessibleName("Remove Link");
    // A caret is no selection: no menu over words.
    expect(toolbar()).toBeNull();
  });

  test("just after the link's words, where what is typed goes on in the link, the card is up too; before them it is not", async () => {
    const editor: Editor = openEditor({ markdown: LINKED });
    renderMenu(editor);

    await placeCaret(editor, 12);
    expect(card()).toBeInTheDocument();

    await placeCaret(editor, 5);
    expect(card()).toBeNull();
  });

  test("no card with the caret in other words, with words selected, or with the focus out of the postmortem", async () => {
    const editor: Editor = openEditor({ markdown: LINKED });
    renderMenu(editor);

    await placeCaret(editor, 20);
    expect(card()).toBeNull();

    // Words of the link selected: the menu over them, with Link lit.
    await selectAcross(editor, 6, 10);
    expect(card()).toBeNull();
    expect(toolbar()).toBeInTheDocument();
    expect(screen.getByTestId("collaborative-editor-link")).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    await placeCaret(editor, IN_LINK);
    expect(card()).toBeInTheDocument();

    await act(async () => {
      editor.view.dom.blur();
      fireEvent.focusIn(document.body);
    });
    expect(card()).toBeNull();
  });

  test("someone who may only read the postmortem gets no card: a click on a link opens it, as any link on a page", async () => {
    const editor: Editor = openEditor({ markdown: LINKED, isEditable: false });
    renderMenu(editor, { isEditable: false });

    await placeCaret(editor, IN_LINK);

    expect(card()).toBeNull();

    const link: HTMLAnchorElement = editor.view.dom.querySelector("a")!;
    expect(link).toHaveAttribute("href", RUNBOOK);
    expect(link).toHaveAttribute("target", "_blank");
  });

  test("an address never to be opened is shown as words, never as a link to follow", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    // "The disk" made a javascript: link, as a client of its own could.
    linkWords(editor, 1, 9, "javascript:alert(document.cookie)");
    await placeCaret(editor, 3);

    expect(card()).toBeInTheDocument();
    expect(openAddress()).toBeNull();
    expect(card()!.querySelector("a")).toBeNull();
    expect(
      screen.getByTestId("collaborative-editor-link-card-address"),
    ).toHaveTextContent("javascript:alert(document.cookie)");
    // Still Edit Link and Remove Link, to put it right.
    expect(
      screen.getByTestId("collaborative-editor-link-card-edit"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("collaborative-editor-link-card-remove"),
    ).toBeInTheDocument();
  });

  test("a link with no address shows Edit Link and Remove Link alone", async () => {
    const editor: Editor = openEditor();
    renderMenu(editor);

    linkWords(editor, 1, 9, "");
    await placeCaret(editor, 3);

    expect(card()).toBeInTheDocument();
    expect(openAddress()).toBeNull();
    expect(
      screen.queryByTestId("collaborative-editor-link-card-address"),
    ).toBeNull();
    expect(card()!.querySelectorAll("button")).toHaveLength(2);
  });

  test("Edit Link opens the link's address, and Apply sends the whole link somewhere else", async () => {
    const editor: Editor = openEditor({ markdown: LINKED });
    const harness: Harness = renderMenu(editor);

    await placeCaret(editor, IN_LINK);
    await act(async () => {
      fireEvent.click(
        screen.getByTestId("collaborative-editor-link-card-edit"),
      );
    });

    expect(harness.linkChanges).toEqual([true]);
    expect(card()).toBeNull();
    expect(linkAddress()).toHaveValue(RUNBOOK);

    await act(async () => {
      fireEvent.change(linkAddress()!, {
        target: { value: "https://grafana.example.com/d/disk" },
      });
    });
    await act(async () => {
      fireEvent.click(screen.getByTestId("collaborative-editor-apply-link"));
    });

    expect(harness.linkChanges).toEqual([true, false]);
    expect(yDocToMarkdown(documents.get(editor)!)).toBe(
      "The [runbook](https://grafana.example.com/d/disk) has the steps.",
    );
  });

  test("Remove Link takes the link off its words, which stay as they were, and the caret stays where it was", async () => {
    const editor: Editor = openEditor({ markdown: LINKED });
    renderMenu(editor);

    await placeCaret(editor, IN_LINK);
    await act(async () => {
      fireEvent.click(
        screen.getByTestId("collaborative-editor-link-card-remove"),
      );
    });

    expect(editor.view.dom.querySelector("a")).toBeNull();
    expect(editor.getText()).toBe("The runbook has the steps.");
    expect(editor.state.selection.empty).toBe(true);
    expect(editor.state.selection.head).toBe(IN_LINK);
    expect(yDocToMarkdown(documents.get(editor)!)).toBe(
      "The runbook has the steps.",
    );
    // Nothing left to show: no card, and no menu over words.
    expect(card()).toBeNull();
    expect(toolbar()).toBeNull();
  });

  test("Escape puts the card away and is spent, the caret left in the link; the next Escape is the page's; a key or a press in the postmortem brings it back", async () => {
    const editor: Editor = openEditor({ markdown: LINKED });
    renderMenu(editor);

    await placeCaret(editor, IN_LINK);
    expect(card()).toBeInTheDocument();

    await pressEscape(editor.view.dom);

    expect(card()).toBeNull();
    expect(heardByPage).toEqual([]);
    expect(editor.state.selection.head).toBe(IN_LINK);
    expect(editor.getText()).toBe("The runbook has the steps.");

    await pressEscape(editor.view.dom);

    expect(card()).toBeNull();
    expect(heardByPage).toEqual([{ defaultPrevented: false }]);

    // A modifier held for a chord is no key of the postmortem's.
    await act(async () => {
      fireEvent.keyDown(editor.view.dom, { key: "Shift" });
    });
    expect(card()).toBeNull();

    await act(async () => {
      fireEvent.keyDown(editor.view.dom, { key: "ArrowRight" });
    });
    expect(card()).toBeInTheDocument();

    await pressEscape(editor.view.dom);
    expect(card()).toBeNull();

    // A press on the link, which puts the caret in it again.
    await act(async () => {
      fireEvent.mouseDown(editor.view.dom.querySelector("a")!);
      editor.commands.setTextSelection(IN_LINK + 1);
    });
    expect(card()).toBeInTheDocument();

    // And a touch, on a phone.
    await pressEscape(editor.view.dom);
    expect(card()).toBeNull();

    await act(async () => {
      fireEvent.touchStart(editor.view.dom.querySelector("a")!);
    });
    expect(card()).toBeInTheDocument();
  });

  test("Escape on words selected in a link leaves the caret in it with no card, so the next Escape is the page's", async () => {
    const editor: Editor = openEditor({ markdown: LINKED });
    renderMenu(editor);

    await selectAcross(editor, 6, 10);
    expect(toolbar()).toBeInTheDocument();

    await pressEscape(editor.view.dom);

    expect(toolbar()).toBeNull();
    expect(editor.state.selection.empty).toBe(true);
    expect(editor.state.selection.head).toBe(10);
    expect(card()).toBeNull();
    expect(heardByPage).toEqual([]);

    await pressEscape(editor.view.dom);
    expect(heardByPage).toEqual([{ defaultPrevented: false }]);
  });

  test("Escape in the link's address opened from the card goes back to the card, and changes nothing", async () => {
    const editor: Editor = openEditor({ markdown: LINKED });
    const harness: Harness = renderMenu(editor);

    await placeCaret(editor, IN_LINK);
    await act(async () => {
      fireEvent.click(
        screen.getByTestId("collaborative-editor-link-card-edit"),
      );
    });
    await act(async () => {
      fireEvent.change(linkAddress()!, {
        target: { value: "https://elsewhere.example.com" },
      });
    });
    await pressEscape(linkAddress()!);

    expect(harness.linkChanges).toEqual([true, false]);
    expect(linkAddress()).toBeNull();
    // The focus back in the postmortem, as TipTap gives it back: next frame.
    await waitFor(() => {
      expect(card()).toBeInTheDocument();
    });
    expect(openAddress()).toHaveAttribute("href", RUNBOOK);
    expect(heardByPage).toEqual([]);
  });

  test("a dialog in front of the postmortem hides the card, and it comes back as the dialog closes", async () => {
    const editor: Editor = openEditor({ markdown: LINKED });
    renderMenu(editor);

    await placeCaret(editor, IN_LINK);
    expect(card()).toBeInTheDocument();

    const dialog: HTMLElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    document.body.appendChild(dialog);

    await act(async () => {
      fireEvent.focusIn(dialog);
    });

    expect(card()).toBeNull();

    // The dialog's Escape is its own.
    await pressEscape(dialog);
    expect(heardByPage).toEqual([{ defaultPrevented: false }]);

    dialog.remove();
    await act(async () => {
      editor.view.dom.focus();
      fireEvent.focusIn(editor.view.dom);
    });

    expect(card()).toBeInTheDocument();
  });

  test("while the / list is open at the caret, the card stays away from under it", async () => {
    const slashStore: SuggestionMenuStore<SlashCommandItem> =
      new SuggestionMenuStore<SlashCommandItem>();
    const editor: Editor = openEditor({
      markdown: `See [the runbook](${RUNBOOK}).`,
      slashStore: slashStore,
    });
    renderMenu(editor);

    // After "the " in the link's words: "/" there opens the list.
    await placeCaret(editor, 9);
    expect(card()).toBeInTheDocument();

    await act(async () => {
      editor.commands.insertContent("/");
    });

    expect(SLASH_COMMANDS_PLUGIN_KEY.getState(editor.state)?.active).toBe(true);
    expect(card()).toBeNull();
  });
});

describe("the address typed for a link (#13701)", () => {
  async function openLinkAddress(editor: Editor): Promise<void> {
    // "disk" selected, then Link.
    await act(async () => {
      editor.view.dom.focus();

      const from: { node: Node; offset: number } = editor.view.domAtPos(5);
      const to: { node: Node; offset: number } = editor.view.domAtPos(9);
      window
        .getSelection()!
        .setBaseAndExtent(from.node, from.offset, to.node, to.offset);

      editor.commands.setTextSelection({ from: 5, to: 9 });
    });
    await act(async () => {
      fireEvent.click(screen.getByTestId("collaborative-editor-link"));
    });
  }

  async function apply(address: string): Promise<void> {
    await act(async () => {
      fireEvent.change(linkAddress()!, { target: { value: address } });
    });
    await act(async () => {
      fireEvent.click(screen.getByTestId("collaborative-editor-apply-link"));
    });
  }

  test("a bare domain is made a web address, as the Markdown editor makes it - and that is what the server publishes", async () => {
    const editor: Editor = openEditor();
    const harness: Harness = renderMenu(editor);

    await openLinkAddress(editor);
    await apply("runbooks.example.com/postgres-disk");

    expect(harness.linkChanges).toEqual([true, false]);
    expect(editor.view.dom.querySelector("a")).toHaveAttribute(
      "href",
      "https://runbooks.example.com/postgres-disk",
    );
    expect(yDocToMarkdown(documents.get(editor)!)).toBe(
      "The [disk](https://runbooks.example.com/postgres-disk) filled up at 09:12.",
    );
  });

  test.each([
    "https://status.example.com/incidents/42",
    "mailto:oncall@example.com",
    "tel:+15550100",
    "/dashboard/10000000-0000-4000-8000-0000000000a1/incidents",
  ])(
    "%s is kept as typed: a web or email address, a phone number, a page of OneUptime",
    async (address: string) => {
      const editor: Editor = openEditor();
      renderMenu(editor);

      await openLinkAddress(editor);
      await apply(address);

      expect(editor.view.dom.querySelector("a")).toHaveAttribute(
        "href",
        address,
      );
      expect(yDocToMarkdown(documents.get(editor)!)).toBe(
        `The [disk](${address}) filled up at 09:12.`,
      );
    },
  );

  test.each([
    "javascript:alert(document.cookie)",
    " JavaScript:alert(1)",
    "java\tscript:alert(1)",
    "data:text/html,<script>alert(1)</script>",
    "vbscript:msgbox(1)",
  ])(
    "%s is refused, with why under the field, which stays open, and nothing is linked",
    async (address: string) => {
      const editor: Editor = openEditor();
      const harness: Harness = renderMenu(editor);

      await openLinkAddress(editor);
      await apply(address);

      expect(linkAddress()).toBeInTheDocument();
      expect(screen.getByRole("alert")).toHaveTextContent("Enter a valid URL.");
      expect(linkAddress()).toHaveAttribute("aria-invalid", "true");
      expect(harness.linkChanges).toEqual([true]);
      expect(editor.view.dom.querySelector("a")).toBeNull();
      expect(yDocToMarkdown(documents.get(editor)!)).toBe(WORDS);
    },
  );

  test("an address the editor makes no link of is refused the same way, where Apply closed the field and did nothing", async () => {
    const editor: Editor = openEditor();
    const harness: Harness = renderMenu(editor);

    await openLinkAddress(editor);
    await apply("C:\\Shared\\Runbooks\\postgres.docx");

    expect(linkAddress()).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("Enter a valid URL.");
    expect(harness.linkChanges).toEqual([true]);
    expect(editor.view.dom.querySelector("a")).toBeNull();
  });

  test("the reason goes as the address is typed again, and a good one is then linked", async () => {
    const editor: Editor = openEditor();
    const harness: Harness = renderMenu(editor);

    await openLinkAddress(editor);
    await apply("javascript:alert(1)");
    expect(screen.getByRole("alert")).toBeInTheDocument();

    await act(async () => {
      fireEvent.change(linkAddress()!, {
        target: { value: "https://runbooks.example.com" },
      });
    });
    expect(screen.queryByRole("alert")).toBeNull();

    await act(async () => {
      fireEvent.keyDown(linkAddress()!, { key: "Enter" });
    });

    expect(harness.linkChanges).toEqual([true, false]);
    expect(editor.view.dom.querySelector("a")).toHaveAttribute(
      "href",
      "https://runbooks.example.com",
    );
  });

  test("an empty address takes the link off, as before", async () => {
    const editor: Editor = openEditor({
      markdown: "The [disk](https://example.com) filled up at 09:12.",
    });
    const harness: Harness = renderMenu(editor);

    await openLinkAddress(editor);
    expect(linkAddress()).toHaveValue("https://example.com");

    await apply("");

    expect(harness.linkChanges).toEqual([true, false]);
    expect(editor.view.dom.querySelector("a")).toBeNull();
    expect(yDocToMarkdown(documents.get(editor)!)).toBe(WORDS);
  });
});
