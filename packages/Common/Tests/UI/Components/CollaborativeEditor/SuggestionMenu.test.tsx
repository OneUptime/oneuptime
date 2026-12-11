import "@testing-library/jest-dom";
import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { Editor } from "@tiptap/core";
import { Transaction } from "@tiptap/pm/state";
import React, { ReactElement } from "react";
import * as Y from "yjs";
import {
  buildCollaborativeEditorExtensions,
  SLASH_COMMANDS_PLUGIN_KEY,
  SlashCommandItem,
} from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import SuggestionMenu from "../../../../UI/Components/CollaborativeEditor/SuggestionMenu";
import { LAYERED_POPOVER_HIDDEN_ATTRIBUTE } from "../../../../UI/Components/Tooltip/LayeredPopover";
import SuggestionMenuStore, {
  SuggestionCaretRect,
  SuggestionMenuShowData,
} from "../../../../UI/Components/CollaborativeEditor/SuggestionMenuStore";
import IconProp from "../../../../Types/Icon/IconProp";
import {
  createYDocFromMarkdown,
  getDocumentFragment,
} from "../../../../Utils/CollaborativeDocument/DocumentYjs";

/*
 * The "/" and "@" menus of the collaborative editor, as drawn.
 *
 *   - They hang from where the caret is now, read again as the page
 *     scrolls (#13584): they hung from where it had been when the menu
 *     last changed, and stayed there as the page moved under it.
 *   - Their pick stays while someone else writes above the caret (#13584):
 *     it went back to the first block each time.
 *   - They are the editor's (#13598): a press outside the editor and the
 *     menu, or the focus going from the editor to anything else, puts them
 *     away as Escape does, and nothing in front of the editor - a dialog,
 *     a menu - has them drawn over it. The "/" menu stayed up over the
 *     Version History dialog.
 *   - They are drawn while their "/" or "@" can be seen (#13602): past the
 *     window's edge, under the page's sticky header or under the
 *     full-screen view's bar, they are hidden - open, placed, their pick
 *     kept - and come back with them. An arrow moving through a hidden one
 *     brings its "/" back into view, as typing does.
 */

const WORDS: string = "The disk filled up at 09:12.";

const BLOCKS: Array<string> = [
  "Incident Timeline",
  "Heading 1",
  "Heading 2",
  "Bulleted List",
];

const editors: Array<Editor> = [];

beforeAll(() => {
  // Where ProseMirror measures the caret: jsdom draws nothing.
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
  cleanup();

  while (editors.length > 0) {
    editors.pop()!.destroy();
  }

  document.body.innerHTML = "";
  document.documentElement.style.removeProperty("--app-header-height");
});

// Where a browser would draw `element` on the window: jsdom draws nothing.
function placeAt(
  element: HTMLElement,
  box: { left: number; top: number; width: number; height: number },
): void {
  element.getBoundingClientRect = (): DOMRect => {
    return {
      x: box.left,
      y: box.top,
      left: box.left,
      top: box.top,
      width: box.width,
      height: box.height,
      right: box.left + box.width,
      bottom: box.top + box.height,
      toJSON: (): string => {
        return "";
      },
    } as DOMRect;
  };
}

/*
 * The full-screen view's scrolling box, under its bar: the window's top
 * 64px are the bar's, and what scrolls up past the box's top goes under it.
 */
function fullScreenScroller(): HTMLElement {
  const scroller: HTMLElement = document.createElement("div");
  scroller.style.overflowY = "auto";
  placeAt(scroller, { left: 0, top: 64, width: 1024, height: 704 });
  document.body.appendChild(scroller);
  return scroller;
}

/*
 * Whether the menu is hidden where it is, still open: its layer marked, so
 * Tooltip.css hides it whole - nothing of it drawn, pressed or read out.
 */
function isHidden(): boolean {
  const layer: Element | null = document.querySelector(
    '[data-testid="block-menu"]',
  );

  expect(layer).not.toBeNull();

  return layer!.hasAttribute(LAYERED_POPOVER_HIDDEN_ATTRIBUTE);
}

function renderMenu<T>(
  store: SuggestionMenuStore<T>,
  getKey: (item: T) => string,
): void {
  render(
    <SuggestionMenu<T>
      store={store}
      label="Blocks"
      emptyMessage="No block matches that."
      getKey={getKey}
      renderItem={(item: T): ReactElement => {
        return <span>{getKey(item)}</span>;
      }}
      dataTestId="block-menu"
    />,
  );
}

function listbox(): HTMLElement | null {
  return screen.queryByRole("listbox");
}

function selectedOption(): HTMLElement | null {
  return (
    listbox()?.querySelector<HTMLElement>("[aria-selected='true']") || null
  );
}

describe("the menu drawn from what the editor says", () => {
  interface Drawn {
    store: SuggestionMenuStore<string>;
    owner: HTMLElement;
    caret: { current: SuggestionCaretRect | null };
    dismissed: { count: number };
    show: (data?: Partial<SuggestionMenuShowData<string>>) => void;
  }

  // A menu belonging to an editor - a box in `parent` - with the caret where `caret` says.
  function drawn(parent: HTMLElement = document.body): Drawn {
    const store: SuggestionMenuStore<string> =
      new SuggestionMenuStore<string>();
    const owner: HTMLElement = document.createElement("div");
    owner.setAttribute("data-testid", "editor");
    owner.tabIndex = 0;
    parent.appendChild(owner);

    const caret: { current: SuggestionCaretRect | null } = {
      current: { left: 100, top: 200, height: 18 },
    };
    const dismissed: { count: number } = { count: 0 };

    const result: Drawn = {
      store: store,
      owner: owner,
      caret: caret,
      dismissed: dismissed,
      show: (data: Partial<SuggestionMenuShowData<string>> = {}): void => {
        act(() => {
          store.show({
            items: BLOCKS,
            query: "",
            caret: caret.current,
            getCaret: (): SuggestionCaretRect | null => {
              return caret.current;
            },
            owner: owner,
            pick: (): void => {},
            dismiss: (): void => {
              dismissed.count++;
              store.close();
            },
            ...data,
          });
        });
      },
    };

    renderMenu<string>(store, (item: string): string => {
      return item;
    });

    return result;
  }

  test("nothing while closed", () => {
    drawn();

    expect(listbox()).toBeNull();
  });

  test("nothing while its first items are found - not 'No block matches that.' - then the items, the first picked", () => {
    const menu: Drawn = drawn();

    menu.show({ items: [], isLoading: true });

    expect(listbox()).toBeNull();
    expect(screen.queryByText("No block matches that.")).toBeNull();

    menu.show();

    expect(listbox()).toBeInTheDocument();
    expect(screen.getAllByRole("option")).toHaveLength(4);
    expect(selectedOption()).toHaveTextContent("Incident Timeline");
  });

  test("while they are found again, the items and the one picked stay, and the list says it is busy (#13584)", () => {
    const menu: Drawn = drawn();

    menu.show();
    act(() => {
      menu.store.select(2);
    });
    menu.show({ items: [], isLoading: true });

    expect(screen.getAllByRole("option")).toHaveLength(4);
    expect(selectedOption()).toHaveTextContent("Heading 2");
    expect(listbox()).toHaveAttribute("aria-busy", "true");

    menu.show();

    expect(selectedOption()).toHaveTextContent("Heading 2");
    expect(listbox()).not.toHaveAttribute("aria-busy");
  });

  test("says nothing matches once something was looked for", () => {
    const menu: Drawn = drawn();

    menu.show({ items: [], query: "zz" });

    expect(screen.getByText("No block matches that.")).toBeInTheDocument();

    // The next letter being looked for: still said, not taken away and back.
    menu.show({ items: [], query: "zzz", isLoading: true });

    expect(screen.getByText("No block matches that.")).toBeInTheDocument();
  });

  test("hangs from where the caret is now: read again as the page scrolls and the window is resized (#13584)", () => {
    const menu: Drawn = drawn();

    menu.show();

    const anchor: HTMLElement = screen.getByTestId("block-menu-caret");

    expect(anchor.style.top).toBe("200px");
    expect(anchor.style.left).toBe("100px");

    // The page scrolled under the menu: the caret is higher on the window.
    menu.caret.current = { left: 100, top: 140, height: 18 };
    act(() => {
      fireEvent.scroll(window);
    });

    expect(screen.getByTestId("block-menu-caret").style.top).toBe("140px");

    menu.caret.current = { left: 60, top: 150, height: 18 };
    act(() => {
      fireEvent(window, new Event("resize"));
    });

    expect(screen.getByTestId("block-menu-caret").style.left).toBe("60px");
  });

  test("where the caret cannot be read now, it hangs from where it last was", () => {
    const menu: Drawn = drawn();

    menu.show();
    menu.caret.current = null;
    act(() => {
      fireEvent.scroll(window);
    });

    expect(screen.getByTestId("block-menu-caret").style.top).toBe("200px");
  });

  test("a press outside the editor and the menu puts it away, through the editor (#13598)", () => {
    const menu: Drawn = drawn();
    const elsewhere: HTMLButtonElement = document.createElement("button");
    document.body.appendChild(elsewhere);

    menu.show();
    act(() => {
      fireEvent.mouseDown(elsewhere);
    });

    expect(menu.dismissed.count).toBe(1);
    expect(listbox()).toBeNull();
  });

  test("a pointer going down outside does it too, before any mouse event", () => {
    const menu: Drawn = drawn();

    menu.show();
    act(() => {
      fireEvent.pointerDown(document.body);
    });

    expect(menu.dismissed.count).toBe(1);
  });

  test("a press in the editor or in the menu is not one outside", () => {
    const menu: Drawn = drawn();

    menu.show();
    act(() => {
      fireEvent.mouseDown(menu.owner);
      fireEvent.mouseDown(listbox()!);
      fireEvent.mouseDown(screen.getAllByRole("option")[1]!);
    });

    expect(menu.dismissed.count).toBe(0);
    expect(listbox()).toBeInTheDocument();
  });

  test("a press in the menu, on an item or between them, keeps the editor's focus", () => {
    const menu: Drawn = drawn();

    menu.show();

    expect(fireEvent.mouseDown(listbox()!)).toBe(false);
    expect(fireEvent.mouseDown(screen.getAllByRole("option")[0]!)).toBe(false);
  });

  test("the focus going from the editor to anything else puts it away (#13598)", () => {
    const menu: Drawn = drawn();
    const dialogButton: HTMLButtonElement = document.createElement("button");
    document.body.appendChild(dialogButton);

    menu.show();
    act(() => {
      fireEvent.focusOut(menu.owner, { relatedTarget: dialogButton });
    });

    expect(menu.dismissed.count).toBe(1);
    expect(listbox()).toBeNull();
  });

  test("the window losing the focus keeps it: it is still there on coming back", () => {
    const menu: Drawn = drawn();

    menu.show();
    act(() => {
      fireEvent.focusOut(menu.owner, { relatedTarget: null });
    });

    expect(menu.dismissed.count).toBe(0);
    expect(listbox()).toBeInTheDocument();
  });

  test("the focus moving within the editor, or into the menu, keeps it", () => {
    const menu: Drawn = drawn();
    const inside: HTMLSpanElement = document.createElement("span");
    menu.owner.appendChild(inside);

    menu.show();
    act(() => {
      fireEvent.focusOut(menu.owner, { relatedTarget: inside });
      fireEvent.focusOut(menu.owner, {
        relatedTarget: screen.getAllByRole("option")[0]!,
      });
    });

    expect(menu.dismissed.count).toBe(0);
  });

  test("a dialog in front of the editor: not drawn over it, and drawn again once it closes (#13598)", () => {
    const menu: Drawn = drawn();

    menu.show();
    expect(listbox()).toBeInTheDocument();

    // Version History opens over the page and takes the focus.
    const dialog: HTMLElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    const close: HTMLButtonElement = document.createElement("button");
    dialog.appendChild(close);
    document.body.appendChild(dialog);

    act(() => {
      fireEvent.focusIn(close);
    });

    expect(listbox()).toBeNull();

    // Closed, the focus back in the editor.
    dialog.remove();
    act(() => {
      fireEvent.focusIn(menu.owner);
    });

    expect(listbox()).toBeInTheDocument();
  });

  test("a menu open in front of the editor hides it too", () => {
    const menu: Drawn = drawn();
    const moreMenu: HTMLElement = document.createElement("div");
    moreMenu.setAttribute("role", "menu");
    document.body.appendChild(moreMenu);

    menu.show();

    expect(listbox()).toBeNull();
  });

  test("an editor inside the frontmost dialog has its menu drawn", () => {
    const store: SuggestionMenuStore<string> =
      new SuggestionMenuStore<string>();
    const dialog: HTMLElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    const owner: HTMLElement = document.createElement("div");
    dialog.appendChild(owner);
    document.body.appendChild(dialog);

    renderMenu<string>(store, (item: string): string => {
      return item;
    });
    act(() => {
      store.show({
        items: BLOCKS,
        query: "",
        caret: { left: 1, top: 2, height: 3 },
        owner: owner,
        pick: (): void => {},
      });
    });

    expect(listbox()).toBeInTheDocument();
  });

  test("hidden once its '/' has scrolled past the window's top - open, placed, its pick kept - and drawn again as it comes back (#13602)", () => {
    const menu: Drawn = drawn();

    menu.show();
    act(() => {
      menu.store.select(2);
    });

    // The "/" 40px above the window, the list hanging under it still in it.
    menu.caret.current = { left: 100, top: -40, height: 18 };
    act(() => {
      fireEvent.scroll(window);
    });

    expect(isHidden()).toBe(true);
    expect(menu.store.getState().isOpen).toBe(true);
    expect(screen.getByTestId("block-menu-caret").style.top).toBe("-40px");

    menu.caret.current = { left: 100, top: 300, height: 18 };
    act(() => {
      fireEvent.scroll(window);
    });

    expect(isHidden()).toBe(false);
    expect(selectedOption()).toHaveTextContent("Heading 2");
    expect(menu.dismissed.count).toBe(0);
  });

  test("hidden while its '/' is under the page's sticky header, and drawn as it comes out from under it (#13602)", () => {
    document.documentElement.style.setProperty("--app-header-height", "64px");
    const menu: Drawn = drawn();

    menu.caret.current = { left: 100, top: 30, height: 18 };
    menu.show();

    expect(isHidden()).toBe(true);

    menu.caret.current = { left: 100, top: 120, height: 18 };
    act(() => {
      fireEvent.scroll(window);
    });

    expect(isHidden()).toBe(false);
  });

  test("hidden while the full-screen view's box has scrolled its '/' up under the view's bar (#13602)", () => {
    const scroller: HTMLElement = fullScreenScroller();
    const menu: Drawn = drawn(scroller);

    menu.show();

    expect(isHidden()).toBe(false);

    // Inside the window, but above the box: under the bar.
    menu.caret.current = { left: 100, top: 24, height: 18 };
    act(() => {
      fireEvent.scroll(scroller);
    });

    expect(isHidden()).toBe(true);

    menu.caret.current = { left: 100, top: 80, height: 18 };
    act(() => {
      fireEvent.scroll(scroller);
    });

    expect(isHidden()).toBe(false);
  });

  test("a hidden list scrolls nothing - the page included - and its pick is scrolled into view once it is seen (#13602)", () => {
    const scrolled: Array<string> = [];
    const original: typeof HTMLElement.prototype.scrollIntoView =
      HTMLElement.prototype.scrollIntoView;

    HTMLElement.prototype.scrollIntoView = function (this: HTMLElement): void {
      scrolled.push(this.textContent || "");
    };

    try {
      const menu: Drawn = drawn();

      menu.show();
      scrolled.length = 0;

      menu.caret.current = { left: 100, top: -40, height: 18 };
      act(() => {
        fireEvent.scroll(window);
      });
      act(() => {
        menu.store.select(3);
      });

      expect(scrolled).toEqual([]);

      menu.caret.current = { left: 100, top: 300, height: 18 };
      act(() => {
        fireEvent.scroll(window);
      });

      expect(scrolled).toEqual(["Bulleted List"]);
    } finally {
      HTMLElement.prototype.scrollIntoView = original;
    }
  });

  test("once closed, it hears no press and no focus", () => {
    const menu: Drawn = drawn();

    menu.show();
    act(() => {
      menu.store.close();
    });
    act(() => {
      fireEvent.mouseDown(document.body);
      fireEvent.focusOut(menu.owner, { relatedTarget: document.body });
    });

    expect(menu.dismissed.count).toBe(0);
  });
});

describe("the '/' menu on a real editor", () => {
  interface Opened {
    editor: Editor;
    document: Y.Doc;
    store: SuggestionMenuStore<SlashCommandItem>;
    ran: Array<string>;
  }

  function openWithSlashMenu(
    parent: HTMLElement = document.body,
    // The page's part of an Escape no part of the editor used: true when it used it.
    onEscape?: (event: KeyboardEvent) => boolean,
  ): Opened {
    const element: HTMLElement = document.createElement("div");
    parent.appendChild(element);

    const yDocument: Y.Doc = createYDocFromMarkdown(WORDS);
    const store: SuggestionMenuStore<SlashCommandItem> =
      new SuggestionMenuStore<SlashCommandItem>();
    const ran: Array<string> = [];
    const items: Array<SlashCommandItem> = BLOCKS.map(
      (title: string): SlashCommandItem => {
        return {
          id: title,
          title: title,
          description: title,
          icon: IconProp.Text,
          keywords: [],
          run: (): void => {
            ran.push(title);
          },
        };
      },
    );

    const editor: Editor = new Editor({
      element: element,
      extensions: buildCollaborativeEditorExtensions({
        document: yDocument,
        slashStore: store,
        getSlashItems: (): Array<SlashCommandItem> => {
          return items;
        },
        onEscape: onEscape,
      }),
    });

    editors.push(editor);

    renderMenu<SlashCommandItem>(store, (item: SlashCommandItem): string => {
      return item.title;
    });

    return { editor: editor, document: yDocument, store: store, ran: ran };
  }

  // A key pressed in the editor, as a browser sends it.
  function press(editor: Editor, key: string, keyCode: number): void {
    const event: KeyboardEvent = new KeyboardEvent("keydown", {
      key: key,
      bubbles: true,
      cancelable: true,
    });

    Object.defineProperty(event, "keyCode", { value: keyCode });

    act(() => {
      fireEvent(editor.view.dom, event);
    });
  }

  async function typeSlash(opened: Opened): Promise<void> {
    await act(async () => {
      opened.editor.commands.focus("end");
      opened.editor.commands.insertContent(" /");
    });

    await waitFor(() => {
      expect(screen.getAllByRole("option")).toHaveLength(4);
    });
  }

  // Someone else adds a paragraph at the top of the postmortem.
  async function someoneWritesAbove(opened: Opened): Promise<void> {
    await act(async () => {
      const paragraph: Y.XmlElement = new Y.XmlElement("paragraph");
      paragraph.insert(0, [new Y.XmlText("Added by someone else.")]);

      opened.document.transact((): void => {
        getDocumentFragment(opened.document).insert(0, [paragraph]);
      }, "remote");
    });
  }

  test("the block picked stays picked while someone else writes above the caret, and Enter inserts it (#13584)", async () => {
    const opened: Opened = openWithSlashMenu();

    await typeSlash(opened);
    press(opened.editor, "ArrowDown", 40);
    press(opened.editor, "ArrowDown", 40);

    expect(selectedOption()).toHaveTextContent("Heading 2");

    await someoneWritesAbove(opened);

    expect(opened.editor.getText()).toContain("Added by someone else.");

    await waitFor(() => {
      expect(opened.store.getState().isLoading).toBe(false);
    });

    expect(opened.store.getState().selectedIndex).toBe(2);
    expect(selectedOption()).toHaveTextContent("Heading 2");

    // Twice more, as someone keeps writing.
    await someoneWritesAbove(opened);
    await someoneWritesAbove(opened);
    await waitFor(() => {
      expect(opened.store.getState().isLoading).toBe(false);
    });

    expect(selectedOption()).toHaveTextContent("Heading 2");

    press(opened.editor, "Enter", 13);

    expect(opened.ran).toEqual(["Heading 2"]);
  });

  // Whether each of the editor's changes from here on asks to bring the caret into view.
  function watchScrolls(editor: Editor): Array<boolean> {
    const scrolls: Array<boolean> = [];

    editor.on(
      "transaction",
      ({ transaction }: { transaction: Transaction }): void => {
        scrolls.push(transaction.scrolledIntoView);
      },
    );

    return scrolls;
  }

  test("an arrow moving through a list whose '/' is out of sight brings the '/' back into view, as typing does (#13602)", async () => {
    // jsdom measures the "/" at the window's top-left: the box is below it.
    const opened: Opened = openWithSlashMenu(fullScreenScroller());

    await act(async () => {
      opened.editor.commands.focus("end");
      opened.editor.commands.insertContent(" /");
    });
    await waitFor(() => {
      expect(opened.store.getState().items).toHaveLength(4);
    });

    expect(isHidden()).toBe(true);

    const scrolls: Array<boolean> = watchScrolls(opened.editor);

    press(opened.editor, "ArrowDown", 40);

    expect(opened.store.getState().selectedIndex).toBe(1);
    expect(scrolls).toEqual([true]);

    press(opened.editor, "ArrowUp", 38);

    expect(opened.store.getState().selectedIndex).toBe(0);
    expect(scrolls).toEqual([true, true]);
  });

  test("an arrow moving through a list in sight scrolls nothing", async () => {
    const opened: Opened = openWithSlashMenu();

    await typeSlash(opened);

    const scrolls: Array<boolean> = watchScrolls(opened.editor);

    press(opened.editor, "ArrowDown", 40);

    expect(selectedOption()).toHaveTextContent("Heading 1");
    expect(scrolls).toEqual([]);
  });

  test("Escape while its '/' is out of sight is the page's - full screen leaves on it, not on the next - and the list goes with it, for good on those words (#13602)", async () => {
    const heardByPage: Array<string> = [];
    // jsdom measures the "/" at the window's top-left: above the box, under its bar.
    const opened: Opened = openWithSlashMenu(
      fullScreenScroller(),
      (event: KeyboardEvent): boolean => {
        heardByPage.push(event.key);
        return true;
      },
    );

    await act(async () => {
      opened.editor.commands.focus("end");
      opened.editor.commands.insertContent(" /");
    });
    await waitFor(() => {
      expect(opened.store.getState().items).toHaveLength(4);
    });

    expect(isHidden()).toBe(true);

    press(opened.editor, "Escape", 27);

    expect(heardByPage).toEqual(["Escape"]);
    expect(opened.store.getState().isOpen).toBe(false);
    expect(
      SLASH_COMMANDS_PLUGIN_KEY.getState(opened.editor.state)?.active,
    ).toBe(false);

    // More letters typed on the same words do not open it again.
    await act(async () => {
      opened.editor.commands.insertContent("h");
    });

    expect(opened.store.getState().isOpen).toBe(false);
  });

  test("Escape while its '/' can be seen closes the list and is spent there: the page hears nothing", async () => {
    const heardByPage: Array<string> = [];
    const opened: Opened = openWithSlashMenu(
      document.body,
      (event: KeyboardEvent): boolean => {
        heardByPage.push(event.key);
        return true;
      },
    );

    await typeSlash(opened);

    expect(isHidden()).toBe(false);

    press(opened.editor, "Escape", 27);

    expect(opened.store.getState().isOpen).toBe(false);
    expect(heardByPage).toEqual([]);

    // The next Escape, with nothing open, is the page's.
    press(opened.editor, "Escape", 27);

    expect(heardByPage).toEqual(["Escape"]);
  });

  test("a press outside puts it away for good on those words, as Escape does (#13598)", async () => {
    const opened: Opened = openWithSlashMenu();
    const moreButton: HTMLButtonElement = document.createElement("button");
    document.body.appendChild(moreButton);

    await typeSlash(opened);

    act(() => {
      fireEvent.mouseDown(moreButton);
    });

    expect(opened.store.getState().isOpen).toBe(false);
    expect(listbox()).toBeNull();
    // The editor knows: the suggestion ended.
    expect(
      SLASH_COMMANDS_PLUGIN_KEY.getState(opened.editor.state)?.active,
    ).toBe(false);

    // More letters typed on the same words do not open it again...
    await act(async () => {
      opened.editor.commands.insertContent("h");
    });

    expect(opened.store.getState().isOpen).toBe(false);

    // ...a new "/" does.
    await act(async () => {
      opened.editor.commands.insertContent(" /");
    });

    await waitFor(() => {
      expect(screen.getAllByRole("option")).toHaveLength(4);
    });
  });

  test("the focus going to the Version History dialog puts it away (#13598)", async () => {
    const opened: Opened = openWithSlashMenu();

    await typeSlash(opened);

    const dialog: HTMLElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    const close: HTMLButtonElement = document.createElement("button");
    dialog.appendChild(close);
    document.body.appendChild(dialog);

    act(() => {
      fireEvent.focusOut(opened.editor.view.dom, { relatedTarget: close });
    });

    expect(opened.store.getState().isOpen).toBe(false);
    expect(listbox()).toBeNull();
  });
});
