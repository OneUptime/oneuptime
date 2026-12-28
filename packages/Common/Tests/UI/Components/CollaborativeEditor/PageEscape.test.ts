import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import { fireEvent } from "@testing-library/react";
import { AnyExtension, Editor } from "@tiptap/core";
import * as Y from "yjs";
import {
  buildCollaborativeEditorExtensions,
  CollaborativeEditorExtensionOptions,
  SlashCommandItem,
} from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import SuggestionMenuStore from "../../../../UI/Components/CollaborativeEditor/SuggestionMenuStore";
import IconProp from "../../../../Types/Icon/IconProp";
import { createYDocFromMarkdown } from "../../../../Utils/CollaborativeDocument/DocumentYjs";

/*
 * An Escape pressed in the editor with nothing of the editor's own open,
 * handed to the page (#12705): a postmortem written full screen leaves it.
 *
 * ProseMirror marks every Escape pressed in an editable editor as handled
 * (preventDefault), whether anything used it or not - so the page, which
 * leaves an Escape something in front of it used alone, never left full
 * screen on an Escape typed in the postmortem. The editor hands that Escape
 * over itself, after its own "/" and "@" lists, which take it while they are
 * open. Run on a real editor bound to a real Yjs document, with the key as a
 * browser sends it (key code 27).
 */

const WORDS: string = "The disk filled up at 09:12.";

const editors: Array<Editor> = [];

beforeAll(() => {
  // Where ProseMirror measures the caret, for the "/" list: jsdom draws nothing.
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
});

afterEach(() => {
  while (editors.length > 0) {
    editors.pop()!.destroy();
  }

  document.body.innerHTML = "";
});

function openEditor(
  options: Partial<CollaborativeEditorExtensionOptions> & {
    isEditable?: boolean;
  } = {},
): Editor {
  const element: HTMLElement = document.createElement("div");
  document.body.appendChild(element);

  const yDocument: Y.Doc = createYDocFromMarkdown(WORDS);
  const editor: Editor = new Editor({
    element: element,
    editable: options.isEditable ?? true,
    extensions: buildCollaborativeEditorExtensions({
      ...options,
      document: yDocument,
    }),
  });

  editors.push(editor);
  return editor;
}

// A key pressed in the editor, as a browser sends it; whether it came out marked handled.
function press(editor: Editor, key: string, keyCode: number): KeyboardEvent {
  const event: KeyboardEvent = new KeyboardEvent("keydown", {
    key: key,
    bubbles: true,
    cancelable: true,
  });

  Object.defineProperty(event, "keyCode", { value: keyCode });
  fireEvent(editor.view.dom, event);

  return event;
}

// The page's side: what it was handed, and whether it used it.
function pageThatUses(isUsed: boolean): {
  onEscape: (event: KeyboardEvent) => boolean;
  handed: Array<KeyboardEvent>;
} {
  const handed: Array<KeyboardEvent> = [];

  return {
    handed: handed,
    onEscape: (event: KeyboardEvent): boolean => {
      handed.push(event);
      return isUsed;
    },
  };
}

describe("an Escape in the editor, for the page", () => {
  test("is handed to the page when nothing of the editor's own is open, with its key's event", () => {
    const page: ReturnType<typeof pageThatUses> = pageThatUses(true);
    const editor: Editor = openEditor({ onEscape: page.onEscape });

    const event: KeyboardEvent = press(editor, "Escape", 27);

    expect(page.handed).toEqual([event]);
    // Used by the page, and spent: nothing else takes it as unused.
    expect(event.defaultPrevented).toBe(true);
    expect(editor.getText()).toBe(WORDS);
  });

  test("one the page does not use stays the editor's, as before: marked handled, nothing changed", () => {
    const page: ReturnType<typeof pageThatUses> = pageThatUses(false);
    const editor: Editor = openEditor({ onEscape: page.onEscape });

    const event: KeyboardEvent = press(editor, "Escape", 27);

    expect(page.handed).toHaveLength(1);
    expect(event.defaultPrevented).toBe(true);
    expect(editor.getText()).toBe(WORDS);
  });

  test("the old name of the key, Esc, is handed over too", () => {
    const page: ReturnType<typeof pageThatUses> = pageThatUses(true);
    const editor: Editor = openEditor({ onEscape: page.onEscape });

    press(editor, "Esc", 27);

    expect(page.handed).toHaveLength(1);
  });

  test("no other key is", () => {
    const page: ReturnType<typeof pageThatUses> = pageThatUses(true);
    const editor: Editor = openEditor({ onEscape: page.onEscape });

    for (const [key, keyCode] of [
      ["Enter", 13],
      ["Tab", 9],
      ["ArrowDown", 40],
      ["a", 65],
    ] as Array<[string, number]>) {
      press(editor, key, keyCode);
    }

    expect(page.handed).toHaveLength(0);
  });

  test("the '/' list takes the Escape while it is open: it closes, and the page is not handed that one", () => {
    const page: ReturnType<typeof pageThatUses> = pageThatUses(true);
    const slashStore: SuggestionMenuStore<SlashCommandItem> =
      new SuggestionMenuStore<SlashCommandItem>();
    const editor: Editor = openEditor({
      onEscape: page.onEscape,
      slashStore: slashStore,
      getSlashItems: (): Array<SlashCommandItem> => {
        return [
          {
            id: "heading",
            title: "Heading",
            description: "A section's title",
            icon: IconProp.Text,
            keywords: ["title"],
            run: (): void => {},
          },
        ];
      },
    });

    editor.commands.focus("end");
    editor.commands.insertContent(" /");

    expect(slashStore.getState().isOpen).toBe(true);

    const first: KeyboardEvent = press(editor, "Escape", 27);

    expect(slashStore.getState().isOpen).toBe(false);
    expect(first.defaultPrevented).toBe(true);
    expect(page.handed).toHaveLength(0);

    // The next is the page's.
    press(editor, "Escape", 27);

    expect(page.handed).toHaveLength(1);
  });

  test("a read-only editor keeps no Escape: it goes on to the page unmarked, for the page's own listener", () => {
    const page: ReturnType<typeof pageThatUses> = pageThatUses(true);
    const editor: Editor = openEditor({
      onEscape: page.onEscape,
      isEditable: false,
    });

    const event: KeyboardEvent = press(editor, "Escape", 27);

    expect(page.handed).toHaveLength(0);
    expect(event.defaultPrevented).toBe(false);
  });

  test("without a page to hand it to, the editor is built as it was", () => {
    const names: (
      options: CollaborativeEditorExtensionOptions,
    ) => Array<string> = (
      options: CollaborativeEditorExtensionOptions,
    ): Array<string> => {
      return buildCollaborativeEditorExtensions(options).map(
        (extension: AnyExtension): string => {
          return extension.name;
        },
      );
    };
    const yDocument: Y.Doc = createYDocFromMarkdown(WORDS);

    expect(names({ document: yDocument })).not.toContain("pageEscape");
    expect(
      names({
        document: yDocument,
        onEscape: (): boolean => {
          return true;
        },
      }),
    ).toContain("pageEscape");
  });
});
