import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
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
import { Node as DocumentNode } from "@tiptap/pm/model";
import { NodeSelection } from "@tiptap/pm/state";
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider } from "react-i18next";
import { Awareness } from "y-protocols/awareness";
import * as Y from "yjs";
import CollaborativeEditor, {
  IMAGES_INPUT_TEST_ID,
} from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditor";
import DocumentSyncSession from "../../../../UI/Components/CollaborativeEditor/DocumentSyncSession";
import {
  MARKDOWN_IMAGE_RESIZE_TOOLBAR_TEST_ID,
  MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID,
} from "../../../../UI/Components/Markdown.tsx/MarkdownImageResizer";
import {
  MARKDOWN_EDITOR_IMAGE_NOT_UPLOADED_TEST_ID,
  MARKDOWN_EDITOR_IMAGES_REFUSED_TEST_ID,
  MAX_IMAGE_SIZE_BYTES,
} from "../../../../UI/Components/Markdown.tsx/MarkdownImageUploads";
import { FILE_URL } from "../../../../UI/Config";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import {
  createYDocFromMarkdown,
  yDocToMarkdown,
} from "../../../../Utils/CollaborativeDocument/DocumentYjs";
import { readDashboardLocale } from "../../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../../Helpers/IsolateMarks";

/*
 * PICTURES IN THE POSTMORTEM'S EDITOR, AS ITS WRITER MEETS THEM (#12108):
 * "/ Upload Image" opens the computer's files, what is not taken is said under the
 * editor in the writer's language, and a picture that is selected has the
 * size handles of every other editor. Drawn as the page draws it, over a
 * document only it has; the upload is stood in (ModelAPI.create).
 */

const PICTURE: string = "https://example.com/disk.png";

const languages: Record<string, i18n> = {};

let create: jest.SpiedFunction<typeof ModelAPI.create>;

beforeAll(async () => {
  for (const language of ["en", "de"]) {
    const instance: i18n = createInstance();
    await instance.init({
      lng: language,
      fallbackLng: "en",
      resources: {
        [language]: { translation: readDashboardLocale(language) },
      },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });
    languages[language] = instance;
  }

  // jsdom draws nothing: a line of words where ProseMirror measures them.
  const box: () => DOMRect = (): DOMRect => {
    return new DOMRect(100, 200, 80, 18);
  };
  Range.prototype.getBoundingClientRect = box;
  Range.prototype.getClientRects = (): DOMRectList => {
    return [box()] as unknown as DOMRectList;
  };
  document.elementFromPoint = (): null => {
    return null;
  };
  window.scrollBy = (): void => {};
});

beforeEach(() => {
  create = jest.spyOn(ModelAPI, "create").mockResolvedValue({
    data: { imageAccessToken: "0a1b2c" },
  } as never);
});

afterEach(() => {
  cleanup();
  document.body.innerHTML = "";
  jest.restoreAllMocks();
});

function picture(name: string, size: number = 4): File {
  const file: File = new File(["picture"], name, { type: "image/png" });
  Object.defineProperty(file, "size", { value: size });
  Object.defineProperty(file, "arrayBuffer", {
    value: (): Promise<ArrayBuffer> => {
      return Promise.resolve(new ArrayBuffer(4));
    },
  });

  return file;
}

async function openPostmortem(
  options: { markdown?: string; isEditable?: boolean; language?: string } = {},
): Promise<{ editor: Editor; markdown: () => string }> {
  const yDocument: Y.Doc = createYDocFromMarkdown(options.markdown ?? "");
  let editor: Editor | null = null;

  render(
    <I18nextProvider i18n={languages[options.language || "en"]!}>
      <CollaborativeEditor
        session={
          {
            document: yDocument,
            awareness: new Awareness(yDocument),
            person: { id: "morgan", name: "Morgan Lee", color: "#4f46e5" },
          } as unknown as DocumentSyncSession
        }
        isEditable={options.isEditable ?? true}
        ariaLabel="Postmortem"
        placeholder="Write the postmortem"
        getSlashItems={() => {
          return [];
        }}
        openThreadIds={[]}
        activeThreadId={null}
        onThreadClicked={(): void => {}}
        onPressAwayFromThreads={(): void => {}}
        onEditor={(made: Editor | null): void => {
          editor = made;
        }}
      />
    </I18nextProvider>,
  );

  await waitFor(() => {
    expect(editor).not.toBeNull();
  });

  return {
    editor: editor!,
    markdown: (): string => {
      return yDocToMarkdown(yDocument).trim();
    },
  };
}

async function choose(files: Array<File>): Promise<void> {
  await act(async () => {
    fireEvent.change(screen.getByTestId(IMAGES_INPUT_TEST_ID), {
      target: { files: files },
    });
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 0);
    });
  });
}

function selectPicture(editor: Editor): void {
  let place: number = -1;
  editor.state.doc.descendants((node: DocumentNode, position: number): void => {
    place = node.type.name === "image" ? position : place;
  });
  act(() => {
    editor.view.dispatch(
      editor.state.tr.setSelection(
        NodeSelection.create(editor.state.doc, place),
      ),
    );
  });
}

const words: (testId: string) => string = (testId: string): string => {
  return withoutIsolateMarks(screen.getByTestId(testId).textContent || "");
};

describe('"/" and Upload Image', () => {
  test.each([
    ["en", "/im", "Upload Image"],
    ["en", "/screenshot", "Upload Image"],
    ["de", "/im", "Bild hochladen"],
    ["de", "/bild", "Bild hochladen"],
    ["de", "/hoch", "Bild hochladen"],
  ])(
    "%s: found by %s, it opens the computer's files and leaves no word of it behind",
    async (language: string, typed: string, title: string) => {
      const { editor, markdown } = await openPostmortem({ language: language });
      const opened: jest.SpiedFunction<() => void> = jest
        .spyOn(HTMLInputElement.prototype, "click")
        .mockImplementation((): void => {});
      act(() => {
        editor.commands.insertContent(typed);
      });
      const option: HTMLElement = await screen.findByRole("option", {
        name: new RegExp(title),
      });
      act(() => {
        fireEvent.mouseDown(option);
        fireEvent.click(option);
      });

      expect(opened).toHaveBeenCalledTimes(1);
      expect(opened.mock.contexts[0]).toBe(
        screen.getByTestId(IMAGES_INPUT_TEST_ID),
      );
      expect(markdown()).toBe("");
    },
  );

  test("the pictures chosen are in the postmortem; choosing none changes nothing", async () => {
    const { markdown } = await openPostmortem({ markdown: "" });
    await choose([]);
    expect(create).not.toHaveBeenCalled();

    await choose([picture("1.png"), picture("2.png")]);
    const address: string = `${FILE_URL.toString()}/image/access-token/0a1b2c`;

    expect(markdown()).toBe(`![1.png](${address})![2.png](${address})`);
  });

  test("the same file can be chosen again", async () => {
    await openPostmortem();
    await choose([picture("1.png")]);

    expect(
      (screen.getByTestId(IMAGES_INPUT_TEST_ID) as HTMLInputElement).value,
    ).toBe("");
  });
});

describe("what is not taken is said under the editor", () => {
  test("a file over the limit, in the writer's language", async () => {
    const { markdown } = await openPostmortem({ language: "de" });
    await choose([picture("big.png", MAX_IMAGE_SIZE_BYTES + 1)]);

    expect(words(MARKDOWN_EDITOR_IMAGES_REFUSED_TEST_ID)).toContain("big.png");
    expect(words(MARKDOWN_EDITOR_IMAGES_REFUSED_TEST_ID)).toContain("10");
    expect(markdown()).toBe("");
  });

  test("an upload that failed: an alert that names the file and says why, gone with the next picture", async () => {
    const { markdown } = await openPostmortem({ markdown: "Disk full." });
    create.mockRejectedValueOnce(new Error("The server is out of storage."));
    await choose([picture("shot.png")]);

    expect(words(MARKDOWN_EDITOR_IMAGE_NOT_UPLOADED_TEST_ID)).toBe(
      '"shot.png" was not uploaded. The server is out of storage.',
    );
    expect(
      screen.getByTestId(MARKDOWN_EDITOR_IMAGE_NOT_UPLOADED_TEST_ID),
    ).toHaveAttribute("role", "alert");
    expect(markdown()).toBe("Disk full.");

    await choose([picture("shot.png")]);
    expect(
      screen.queryByTestId(MARKDOWN_EDITOR_IMAGE_NOT_UPLOADED_TEST_ID),
    ).toBeNull();
    expect(markdown()).toContain("![shot.png](");
  });
});

describe("the size of a picture that is selected", () => {
  const MARKDOWN: string = `Before ![Disk](${PICTURE}) after`;

  const handles: () => HTMLElement | null = (): HTMLElement | null => {
    return screen.queryByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID);
  };

  // The editor is 800 pixels wide, as the handles measure it.
  const drawWide: (editor: Editor) => void = (editor: Editor): void => {
    Object.defineProperty(editor.view.dom, "clientWidth", { value: 800 });
  };

  test("no handles until it is selected, and none once words are", async () => {
    const { editor } = await openPostmortem({ markdown: MARKDOWN });
    expect(handles()).toBeNull();

    selectPicture(editor);
    expect(handles()).toBeInTheDocument();
    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZE_TOOLBAR_TEST_ID),
    ).toBeInTheDocument();

    act(() => {
      editor.commands.setTextSelection({ from: 1, to: 4 });
    });
    expect(handles()).toBeNull();
  });

  test("half the width, and its own size again: kept in its address, and undone with the rest", async () => {
    const { editor, markdown } = await openPostmortem({ markdown: MARKDOWN });
    drawWide(editor);
    selectPicture(editor);

    fireEvent.click(screen.getByTestId("markdown-image-size-preset-50"));
    expect(markdown()).toBe(MARKDOWN.replace(PICTURE, `${PICTURE}#width=400`));
    // It stays selected, to go on with.
    expect(handles()).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("markdown-image-size-reset"));
    expect(markdown()).toBe(MARKDOWN);
  });

  test("taken out from the handles, the words around it stay", async () => {
    const { editor, markdown } = await openPostmortem({ markdown: MARKDOWN });
    selectPicture(editor);
    fireEvent.click(screen.getByTestId("markdown-image-remove"));

    expect(markdown()).toMatch(/^Before\s+after$/);
    expect(handles()).toBeNull();
  });

  test("a press outside the editor lets it go; one inside the editor is the editor's", async () => {
    const { editor } = await openPostmortem({ markdown: MARKDOWN });
    const elsewhere: HTMLElement = document.createElement("button");
    document.body.appendChild(elsewhere);

    selectPicture(editor);
    fireEvent(
      screen.getByTestId("markdown-image-size-preset-50"),
      new MouseEvent("pointerdown", { bubbles: true }),
    );
    fireEvent(
      editor.view.dom,
      new MouseEvent("pointerdown", { bubbles: true }),
    );
    expect(handles()).toBeInTheDocument();

    fireEvent(elsewhere, new MouseEvent("pointerdown", { bubbles: true }));
    expect(handles()).toBeNull();
    expect(editor.state.selection.empty).toBe(true);
  });

  test("someone who may only read it has no handles, and is offered no picture to add", async () => {
    const { editor } = await openPostmortem({
      markdown: MARKDOWN,
      isEditable: false,
    });
    selectPicture(editor);

    expect(handles()).toBeNull();
  });
});
