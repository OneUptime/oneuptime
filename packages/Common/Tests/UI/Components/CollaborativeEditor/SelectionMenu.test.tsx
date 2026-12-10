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
import { buildCollaborativeEditorExtensions } from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import SelectionMenu from "../../../../UI/Components/CollaborativeEditor/SelectionMenu";
import { createYDocFromMarkdown } from "../../../../Utils/CollaborativeDocument/DocumentYjs";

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

  document.body.innerHTML = "";
  document.documentElement.style.removeProperty("--app-header-height");
});

function openEditor(
  options: { isEditable?: boolean; parent?: HTMLElement } = {},
): Editor {
  const element: HTMLElement = document.createElement("div");
  (options.parent || document.body).appendChild(element);

  const yDocument: Y.Doc = createYDocFromMarkdown(WORDS);
  const editor: Editor = new Editor({
    element: element,
    editable: options.isEditable ?? true,
    extensions: buildCollaborativeEditorExtensions({ document: yDocument }),
  });

  editors.push(editor);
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
});
