import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { fireEvent } from "@testing-library/react";
import { Editor } from "@tiptap/core";
import { DOMSerializer } from "@tiptap/pm/model";
import { NodeSelection } from "@tiptap/pm/state";
import { buildCollaborativeEditorExtensions } from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import { ASK_AGAIN_AFTER_MS } from "../../../../UI/Components/CollaborativeEditor/SizedImage";
import { enablePrivateImageSessionRefresh } from "../../../../UI/Components/Markdown.tsx/SessionAwareImage";
import UserUtil from "../../../../UI/Utils/User";
import {
  createYDocFromMarkdown,
  yDocToMarkdown,
} from "../../../../Utils/CollaborativeDocument/DocumentYjs";
import * as Y from "yjs";

/*
 * A PICTURE IN THE SHARED EDITOR (#12108): its width stays in its address
 * when it is copied, and a private one that does not open yet - someone else
 * just put it in, or the session lapsed - is asked for again.
 */

const PRIVATE: string =
  "https://oneuptime.example.com/file/image/access-token/0a1b2c";
const PUBLIC: string = "https://example.com/disk.png";

const NOW: number = 1767225600000;

const editors: Array<Editor> = [];

let renewSession: jest.Mock<() => Promise<boolean>>;

beforeEach(() => {
  jest.useFakeTimers({ now: NOW });
  renewSession = jest.fn(async (): Promise<boolean> => {
    return true;
  });
  enablePrivateImageSessionRefresh(renewSession);
  jest.spyOn(UserUtil, "isLoggedIn").mockReturnValue(true);
});

afterEach(() => {
  while (editors.length > 0) {
    editors.pop()!.destroy();
  }

  enablePrivateImageSessionRefresh(null);
  document.body.innerHTML = "";
  jest.restoreAllMocks();
  jest.useRealTimers();
});

function openEditor(markdown: string): { editor: Editor; document: Y.Doc } {
  const element: HTMLElement = document.createElement("div");
  document.body.appendChild(element);

  const yDocument: Y.Doc = createYDocFromMarkdown(markdown);
  const editor: Editor = new Editor({
    element: element,
    extensions: buildCollaborativeEditorExtensions({ document: yDocument }),
  });
  editors.push(editor);

  return { editor: editor, document: yDocument };
}

// The picture, past the empty <img> ProseMirror draws beside one for the caret.
function pictureIn(editor: Editor): HTMLImageElement {
  return editor.view.dom.querySelector("img:not(.ProseMirror-separator)")!;
}

// The document's HTML, as copying it hands it to the clipboard.
function copied(editor: Editor): string {
  const holder: HTMLElement = document.createElement("div");
  holder.appendChild(
    DOMSerializer.fromSchema(editor.schema).serializeFragment(
      editor.state.doc.content,
    ),
  );

  return holder.innerHTML;
}

async function doesNotOpen(image: HTMLImageElement): Promise<void> {
  fireEvent.error(image);
  await jest.advanceTimersByTimeAsync(0);
}

describe("a picture's width", () => {
  test("is drawn, and never sent to the server with its address", () => {
    const { editor } = openEditor(`![Disk](${PUBLIC}#width=320 "The disk")`);
    const image: HTMLImageElement = pictureIn(editor);

    expect(image.getAttribute("src")).toBe(PUBLIC);
    expect(image.getAttribute("width")).toBe("320");
    expect(image.getAttribute("data-markdown-width")).toBe("320");
    expect(image.alt).toBe("Disk");
    expect(image.title).toBe("The disk");
  });

  test.each([
    ["a width", `![Disk](${PUBLIC}#width=320)`],
    ["no width", `![Disk](${PUBLIC})`],
    ["a title", `![Disk](${PUBLIC}#width=320 "The disk")`],
  ])(
    "goes along when the picture is copied and pasted: %s",
    (_title: string, markdown: string) => {
      const { editor: from } = openEditor(markdown);
      const { editor: to, document: toDocument } = openEditor("");
      to.commands.setContent(copied(from));

      expect(yDocToMarkdown(toDocument).trim()).toBe(markdown);
    },
  );

  test.each([
    ['<img src="https://example.com/disk.png" width="240">', "#width=240"],
    ['<img src="https://example.com/disk.png" width="50%">', ""],
    ['<img src="https://example.com/disk.png" width="wide">', ""],
  ])(
    "of a picture from elsewhere is kept where it is one: %s",
    (html: string, width: string) => {
      const { editor, document: yDocument } = openEditor("");
      editor.commands.setContent(html);

      expect(yDocToMarkdown(yDocument)).toContain(`(${PUBLIC}${width})`);
    },
  );

  test("a copy of a picture that was asked for again carries the first address", () => {
    const { editor, document: yDocument } = openEditor("");
    editor.commands.setContent(
      `<img src="${PRIVATE}?sessionRetry=1767225600000" alt="Disk">`,
    );

    expect(yDocToMarkdown(yDocument).trim()).toBe(`![Disk](${PRIVATE})`);
  });

  test("a new width is drawn on the picture that is there: it is not asked for anew", async () => {
    const { editor } = openEditor(`![Disk](${PRIVATE}#width=320)`);
    const image: HTMLImageElement = pictureIn(editor);
    await doesNotOpen(image);
    const shown: string = image.src;

    for (const [address, width] of [
      [`${PRIVATE}#width=200`, "200"],
      [PRIVATE, null],
    ] as Array<[string, string | null]>) {
      editor.view.dispatch(editor.state.tr.setNodeAttribute(1, "src", address));
      expect(pictureIn(editor)).toBe(image);
      expect(image.getAttribute("width")).toBe(width);
      expect(image.getAttribute("data-markdown-width")).toBe(width);
      expect(image.src).toBe(shown);
    }
  });
});

describe("a private picture that does not open", () => {
  test("is asked for again with the session renewed, once, and then as long as someone else's may take to be there", async () => {
    const { editor, document: yDocument } = openEditor(`![Disk](${PRIVATE})`);
    const image: HTMLImageElement = pictureIn(editor);
    const before: string = yDocToMarkdown(yDocument);
    const asked: Array<number> = [];

    expect(image.src).toBe(PRIVATE);

    for (const after of ASK_AGAIN_AFTER_MS) {
      const shown: string = image.src;
      fireEvent.error(image);

      if (after > 0) {
        await jest.advanceTimersByTimeAsync(after - 1);
        expect(image.src).toBe(shown);
        await jest.advanceTimersByTimeAsync(1);
      } else {
        await jest.advanceTimersByTimeAsync(0);
      }

      asked.push(Date.now() - NOW);
      expect(image.src).toBe(`${PRIVATE}?sessionRetry=${Date.now()}`);
    }

    // Past the twenty seconds the text may take to be written back.
    expect(asked[0]).toBe(0);
    expect(asked[asked.length - 1]!).toBeGreaterThan(20000);
    expect(renewSession).toHaveBeenCalledTimes(1);

    // Then it is let be.
    const last: string = image.src;
    fireEvent.error(image);
    await jest.advanceTimersByTimeAsync(600000);
    expect(image.src).toBe(last);
    // The document knows nothing of it.
    expect(yDocToMarkdown(yDocument)).toBe(before);
  });

  test.each([
    ["the session could not be renewed", false],
    ["the renewal failed", null],
  ])(
    "is asked for again all the same when %s",
    async (_title: string, renewed: boolean | null) => {
      renewSession.mockImplementation(async (): Promise<boolean> => {
        if (renewed === null) {
          throw new Error("offline");
        }

        return renewed;
      });
      const { editor } = openEditor(`![Disk](${PRIVATE})`);
      await doesNotOpen(pictureIn(editor));

      expect(pictureIn(editor).src).toBe(`${PRIVATE}?sessionRetry=${NOW}`);
    },
  );

  test("where nobody is signed in, no session is renewed", async () => {
    jest.spyOn(UserUtil, "isLoggedIn").mockReturnValue(false);
    const { editor } = openEditor(`![Disk](${PRIVATE})`);
    await doesNotOpen(pictureIn(editor));

    expect(renewSession).not.toHaveBeenCalled();
    expect(pictureIn(editor).src).toBe(`${PRIVATE}?sessionRetry=${NOW}`);
  });

  test("another picture in its place starts anew, and the first is not asked for any more", async () => {
    const { editor } = openEditor(`![Disk](${PRIVATE})`);
    const image: HTMLImageElement = pictureIn(editor);
    await doesNotOpen(image);
    fireEvent.error(image);
    editor.view.dispatch(
      editor.state.tr.setNodeAttribute(1, "src", `${PRIVATE}ff`),
    );
    await jest.advanceTimersByTimeAsync(60000);

    expect(pictureIn(editor).src).toBe(`${PRIVATE}ff`);

    await doesNotOpen(pictureIn(editor));
    expect(pictureIn(editor).src).toBe(
      `${PRIVATE}ff?sessionRetry=${Date.now()}`,
    );
  });

  test("taken out of the postmortem, it is not asked for any more", async () => {
    const { editor } = openEditor(`![Disk](${PRIVATE})`);
    const image: HTMLImageElement = pictureIn(editor);
    await doesNotOpen(image);
    fireEvent.error(image);
    const last: string = image.src;
    editor.commands.clearContent();
    await jest.advanceTimersByTimeAsync(60000);

    expect(image.src).toBe(last);
  });

  test("a picture from elsewhere that does not open is let be", async () => {
    const { editor } = openEditor(`![Disk](${PUBLIC})`);
    await doesNotOpen(pictureIn(editor));
    await jest.advanceTimersByTimeAsync(60000);

    expect(pictureIn(editor).src).toBe(PUBLIC);
    expect(renewSession).not.toHaveBeenCalled();
  });
});

describe("Escape with a picture selected", () => {
  function press(editor: Editor): boolean {
    return !fireEvent.keyDown(editor.view.dom, { key: "Escape", keyCode: 27 });
  }

  test("lets the picture go, the caret after it; the next Escape is the page's", () => {
    const heard: jest.Mock<() => boolean> = jest.fn((): boolean => {
      return true;
    });
    const element: HTMLElement = document.createElement("div");
    document.body.appendChild(element);
    const editor: Editor = new Editor({
      element: element,
      extensions: buildCollaborativeEditorExtensions({
        document: createYDocFromMarkdown(`![Disk](${PUBLIC})`),
        onEscape: heard,
      }),
    });
    editors.push(editor);
    editor.view.dispatch(
      editor.state.tr.setSelection(NodeSelection.create(editor.state.doc, 1)),
    );

    press(editor);
    expect(editor.state.selection.empty).toBe(true);
    expect(editor.state.selection.from).toBe(2);
    expect(heard).not.toHaveBeenCalled();

    press(editor);
    expect(heard).toHaveBeenCalledTimes(1);
  });
});
