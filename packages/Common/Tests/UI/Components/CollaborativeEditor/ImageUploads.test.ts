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
import { Node as DocumentNode } from "@tiptap/pm/model";
import { NodeSelection } from "@tiptap/pm/state";
import * as Y from "yjs";
import { buildCollaborativeEditorExtensions } from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import {
  addImages,
  IMAGE_UPLOAD_CLASS_NAME,
  ImageUploadsOptions,
} from "../../../../UI/Components/CollaborativeEditor/ImageUploads";
import {
  FailedImageUpload,
  MarkdownImagesLeftOut,
  MAX_IMAGE_SIZE_BYTES,
  nothingLeftOut,
} from "../../../../UI/Components/Markdown.tsx/MarkdownImageUploads";
import { FILE_URL } from "../../../../UI/Config";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "../../../../UI/Utils/TranslateTemplate";
import FileModel from "../../../../Models/DatabaseModels/File";
import {
  createYDocFromMarkdown,
  getDocumentFragment,
  yDocToMarkdown,
} from "../../../../Utils/CollaborativeDocument/DocumentYjs";

/*
 * PICTURES PASTED, DROPPED OR PICKED INTO THE SHARED EDITOR (#12108).
 *
 * Two people write one postmortem, each in a real editor bound to a real Yjs
 * document of their own, the two kept in step. A picture put in by one is in
 * the postmortem - for the other, and in the Markdown the server publishes -
 * once it is uploaded, where it was put, whatever anyone wrote meanwhile.
 * Until then only its writer sees the words standing in for it, and what was
 * not taken is said to the writer, never written into the postmortem.
 *
 * The upload is stood in (ModelAPI.create): each test says when a file is
 * kept, or that it was not.
 */

const WORDS: string =
  "The disk filled up at 09:12.\n\nThe alert fired at 09:20.";

const PICTURE_ADDRESS: string = `${FILE_URL.toString()}/image/access-token/`;

const editors: Array<Editor> = [];

// The files on their way, by name.
let uploads: Map<
  string,
  { keep: (token?: string | undefined) => void; refuse: (why: string) => void }
>;

beforeAll(() => {
  document.elementFromPoint = (): null => {
    return null;
  };
});

beforeEach(() => {
  uploads = new Map();

  jest
    .spyOn(ModelAPI, "create")
    .mockImplementation((data: { model: unknown }) => {
      const file: FileModel = data.model as FileModel;

      return new Promise(
        (resolve: (result: never) => void, reject: (error: Error) => void) => {
          uploads.set(file.name!, {
            keep: (token?: string | undefined): void => {
              resolve({
                data: { imageAccessToken: token ?? `kept-${file.name}` },
              } as never);
            },
            refuse: (why: string): void => {
              reject(new Error(why));
            },
          });
        },
      );
    });
});

afterEach(() => {
  while (editors.length > 0) {
    editors.pop()!.destroy();
  }

  document.body.innerHTML = "";
  jest.restoreAllMocks();
});

// A picture as the browser hands it over; jsdom's cannot read itself.
function picture(name: string, type: string = "image/png"): File {
  const file: File = new File(["picture"], name, { type: type });

  Object.defineProperty(file, "arrayBuffer", {
    value: (): Promise<ArrayBuffer> => {
      return Promise.resolve(new ArrayBuffer(4));
    },
  });

  return file;
}

function tooLarge(name: string): File {
  const file: File = picture(name);
  Object.defineProperty(file, "size", { value: MAX_IMAGE_SIZE_BYTES + 1 });

  return file;
}

interface Writer {
  editor: Editor;
  document: Y.Doc;
  options: ImageUploadsOptions;
  // What the editor says under it, that it left out.
  leftOut: () => MarkdownImagesLeftOut;
}

function openEditor(
  yDocument: Y.Doc,
  options: { isEditable?: boolean } = {},
): Writer {
  const element: HTMLElement = document.createElement("div");
  document.body.appendChild(element);

  let leftOut: MarkdownImagesLeftOut = nothingLeftOut();
  const imageUploads: ImageUploadsOptions = {
    getTranslator: (): Translator => {
      return {
        translateTemplate: (
          template: string,
          values: Record<string, string>,
        ): string => {
          return template.replace("{{fileName}}", values["fileName"] || "");
        },
      } as unknown as Translator;
    },
    changeLeftOut: (
      change: (current: MarkdownImagesLeftOut) => MarkdownImagesLeftOut,
    ): void => {
      leftOut = change(leftOut);
    },
  };
  const editor: Editor = new Editor({
    element: element,
    editable: options.isEditable ?? true,
    extensions: buildCollaborativeEditorExtensions({
      document: yDocument,
      imageUploads: imageUploads,
    }),
  });
  editors.push(editor);

  return {
    editor: editor,
    document: yDocument,
    options: imageUploads,
    leftOut: (): MarkdownImagesLeftOut => {
      return leftOut;
    },
  };
}

// Two people with one postmortem open: what one writes, the other has at once.
function openForTwo(markdown: string = WORDS): {
  ada: Writer;
  grace: Writer;
} {
  const first: Y.Doc = createYDocFromMarkdown(markdown);
  const second: Y.Doc = new Y.Doc();
  Y.applyUpdate(second, Y.encodeStateAsUpdate(first));

  for (const [from, to] of [
    [first, second],
    [second, first],
  ] as Array<[Y.Doc, Y.Doc]>) {
    from.on("update", (update: Uint8Array, origin: unknown): void => {
      if (origin !== "the other's") {
        Y.applyUpdate(to, update, "the other's");
      }
    });
  }

  return { ada: openEditor(first), grace: openEditor(second) };
}

// Where these words start in the editor's document, or where they end.
function placeOf(writer: Writer, words: string, side: "start" | "end"): number {
  let place: number = -1;

  writer.editor.state.doc.descendants(
    (node: DocumentNode, position: number): void => {
      const at: number = node.isText ? (node.text || "").indexOf(words) : -1;

      if (at >= 0) {
        place = position + at + (side === "end" ? words.length : 0);
      }
    },
  );

  if (place < 0) {
    throw new Error(`no "${words}" in the postmortem`);
  }

  return place;
}

function putCaret(writer: Writer, words: string, side: "start" | "end"): void {
  writer.editor.commands.setTextSelection(placeOf(writer, words, side));
}

function write(writer: Writer, words: string, at: string): void {
  writer.editor.commands.insertContentAt(placeOf(writer, at, "end"), words);
}

function paste(
  writer: Writer,
  files: Array<File>,
  words: { html?: string; text?: string } = {},
): void {
  fireEvent.paste(writer.editor.view.dom, {
    clipboardData: {
      types: ["Files"],
      files: files,
      items: files.map((file: File) => {
        return {
          kind: "file",
          type: file.type,
          getAsFile: (): File => {
            return file;
          },
        };
      }),
      getData: (type: string): string => {
        return (
          { "text/html": words.html, "text/plain": words.text }[type] || ""
        );
      },
    },
  });
}

function drop(writer: Writer, files: Array<File>, at: number | null): boolean {
  writer.editor.view.posAtCoords = (): ReturnType<
    Writer["editor"]["view"]["posAtCoords"]
  > => {
    return at === null ? null : { pos: at, inside: -1, affinity: 1 };
  };

  // False when the editor took the files: the browser does not open them then.
  return !fireEvent.drop(writer.editor.view.dom, {
    dataTransfer: {
      types: ["Files"],
      files: files,
      getData: (): string => {
        return "";
      },
    },
  });
}

async function settle(): Promise<void> {
  await new Promise((resolve: (value: unknown) => void) => {
    setTimeout(resolve, 0);
  });
}

async function keep(name: string, token?: string): Promise<void> {
  await settle();
  uploads.get(name)!.keep(token);
  await settle();
}

async function refuse(name: string, why: string): Promise<void> {
  await settle();
  uploads.get(name)!.refuse(why);
  await settle();
}

const shown: (name: string) => string = (name: string): string => {
  return `![${name}](${PICTURE_ADDRESS}kept-${name})`;
};

// The words standing in for pictures, as this person sees them.
function standIns(writer: Writer): Array<string> {
  return Array.from(
    writer.editor.view.dom.querySelectorAll(`.${IMAGE_UPLOAD_CLASS_NAME}`),
  ).map((line: Element): string => {
    return line.textContent || "";
  });
}

// The words before and after the stand-ins, in their paragraph.
function wordsAroundStandIns(writer: Writer): [string, string] {
  const standIn: Element = writer.editor.view.dom.querySelector(
    `.${IMAGE_UPLOAD_CLASS_NAME}`,
  )!.parentElement!;
  const read: (side: "previousSibling" | "nextSibling") => string = (
    side: "previousSibling" | "nextSibling",
  ): string => {
    return standIn[side]?.textContent || "";
  };

  return [read("previousSibling"), read("nextSibling")];
}

function markdownOf(writer: Writer): string {
  return yDocToMarkdown(writer.document).trim();
}

describe("a picture put into the postmortem", () => {
  test("pasted: its writer alone sees that it uploads, and once it is kept everyone has it where it was pasted", async () => {
    const { ada, grace } = openForTwo();
    putCaret(ada, "The disk", "end");
    paste(ada, [picture("graph.png")]);

    expect(standIns(ada)).toEqual(["Uploading graph.png…"]);
    expect(wordsAroundStandIns(ada)).toEqual([
      "The disk",
      " filled up at 09:12.",
    ]);
    expect(standIns(grace)).toEqual([]);
    expect(markdownOf(ada)).toBe(WORDS);

    await keep("graph.png");

    expect(standIns(ada)).toEqual([]);
    expect(markdownOf(ada)).toBe(
      WORDS.replace("The disk", `The disk${shown("graph.png")}`),
    );
    expect(markdownOf(grace)).toBe(markdownOf(ada));
    expect(grace.editor.view.dom.querySelector("img")!.src).toBe(
      `${PICTURE_ADDRESS}kept-graph.png`,
    );
    expect(ada.leftOut()).toEqual(nothingLeftOut());
  });

  test("it is uploaded as the Markdown editor uploads it: a file with its name and type", async () => {
    const { ada } = openForTwo();
    paste(ada, [picture("photo.webp", "image/webp")]);
    await settle();

    const sent: { model: FileModel; modelType: unknown } = (
      ModelAPI.create as unknown as {
        mock: { calls: Array<[{ model: FileModel; modelType: unknown }]> };
      }
    ).mock.calls[0]![0];

    expect(sent.modelType).toBe(FileModel);
    expect(sent.model.name).toBe("photo.webp");
    expect(sent.model.fileType).toBe("image/webp");
    expect(sent.model.file).toHaveLength(4);
  });

  test("into an empty postmortem", async () => {
    const { ada, grace } = openForTwo("");
    paste(ada, [picture("graph.png")]);
    await keep("graph.png");

    expect(markdownOf(grace)).toBe(shown("graph.png"));
  });

  test("words that are selected make room for it, as for anything pasted", async () => {
    const { ada } = openForTwo();
    ada.editor.commands.setTextSelection({
      from: placeOf(ada, "disk", "start"),
      to: placeOf(ada, "disk", "end"),
    });
    paste(ada, [picture("graph.png")]);
    await keep("graph.png");

    expect(markdownOf(ada)).toBe(WORDS.replace("disk", shown("graph.png")));
  });

  test("a picture that is selected is replaced by the one pasted over it", async () => {
    const { ada } = openForTwo(
      "Before ![old](https://example.com/old.png) after",
    );
    let old: number = -1;
    ada.editor.state.doc.descendants(
      (node: DocumentNode, position: number): void => {
        old = node.type.name === "image" ? position : old;
      },
    );
    ada.editor.view.dispatch(
      ada.editor.state.tr.setSelection(
        NodeSelection.create(ada.editor.state.doc, old),
      ),
    );
    paste(ada, [picture("new.png")]);
    await keep("new.png");

    expect(markdownOf(ada)).toBe(`Before ${shown("new.png")} after`);
  });

  test("a file that carries no name gets one, by what it is", async () => {
    const { ada } = openForTwo("");
    paste(ada, [picture("")]);
    await settle();
    const [name] = [...uploads.keys()];

    expect(name).toMatch(/^image-\d+\.png$/);
    expect(standIns(ada)).toEqual([`Uploading ${name}…`]);
  });
});

describe("several pictures", () => {
  test("put in at once, they go in together and in their order, whichever is kept first; one undo takes them out", async () => {
    const { ada, grace } = openForTwo("");
    paste(ada, [picture("1.png"), picture("2.png"), picture("3.png")]);

    expect(standIns(ada)).toEqual([
      "Uploading 1.png…",
      "Uploading 2.png…",
      "Uploading 3.png…",
    ]);

    await keep("3.png");
    await keep("1.png");
    expect(markdownOf(grace)).toBe("");
    await keep("2.png");

    expect(markdownOf(grace)).toBe(
      shown("1.png") + shown("2.png") + shown("3.png"),
    );

    ada.editor.commands.undo();
    expect(markdownOf(grace)).toBe("");
  });

  test.each([
    ["the first is kept first", ["1.png", "2.png", "3.png"]],
    ["the last is kept first", ["3.png", "2.png", "1.png"]],
    ["the middle one is kept last", ["1.png", "3.png", "2.png"]],
  ])(
    "put in one after the other at one place, they stay in that order: %s",
    async (_title: string, kept: Array<string>) => {
      const { ada } = openForTwo();
      putCaret(ada, "at 09:12.", "end");

      for (const name of ["1.png", "2.png", "3.png"]) {
        paste(ada, [picture(name)]);
      }

      for (const name of kept) {
        await keep(name);
      }

      expect(markdownOf(ada)).toBe(
        WORDS.replace(
          "09:12.",
          `09:12.${shown("1.png")}${shown("2.png")}${shown("3.png")}`,
        ),
      );
    },
  );

  test("put in at two places, each goes to its own", async () => {
    const { ada } = openForTwo();
    putCaret(ada, "at 09:20.", "end");
    paste(ada, [picture("alert.png")]);
    putCaret(ada, "at 09:12.", "end");
    paste(ada, [picture("disk.png")]);
    await keep("disk.png");
    await keep("alert.png");

    expect(markdownOf(ada)).toBe(
      WORDS.replace("09:12.", `09:12.${shown("disk.png")}`).replace(
        "09:20.",
        `09:20.${shown("alert.png")}`,
      ),
    );
  });
});

describe("what is written while a picture uploads", () => {
  test("words its writer types on go after it", async () => {
    const { ada } = openForTwo();
    putCaret(ada, "at 09:12.", "end");
    paste(ada, [picture("graph.png")]);
    ada.editor.commands.insertContent(" See above.");
    await keep("graph.png");

    expect(markdownOf(ada)).toBe(
      WORDS.replace("09:12.", `09:12.${shown("graph.png")} See above.`),
    );
  });

  test.each([
    [
      "in the same line, before its place",
      "The disk",
      " of the database",
      `The disk of the database filled up at 09:12.PICTURE\n\nThe alert fired at 09:20.`,
    ],
    [
      "in the paragraph below",
      "The alert",
      " of the database",
      `The disk filled up at 09:12.PICTURE\n\nThe alert of the database fired at 09:20.`,
    ],
  ])(
    "someone else writes %s",
    async (_title: string, at: string, words: string, expected: string) => {
      const { ada, grace } = openForTwo();
      putCaret(ada, "at 09:12.", "end");
      paste(ada, [picture("graph.png")]);
      write(grace, words, at);

      expect(standIns(ada)).toHaveLength(1);
      expect(wordsAroundStandIns(ada)[0]).toMatch(/at 09:12\.$/);

      await keep("graph.png");

      expect(markdownOf(ada)).toBe(
        expected.replace("PICTURE", shown("graph.png")),
      );
      expect(markdownOf(grace)).toBe(markdownOf(ada));
    },
  );

  test("someone else adds a paragraph above it, and another", async () => {
    const { ada, grace } = openForTwo();
    putCaret(ada, "The alert", "end");
    paste(ada, [picture("graph.png")]);

    for (const words of ["Second.", "First."]) {
      const paragraph: Y.XmlElement = new Y.XmlElement("paragraph");
      paragraph.insert(0, [new Y.XmlText(words)]);
      getDocumentFragment(grace.document).insert(0, [paragraph]);
    }

    await keep("graph.png");

    expect(markdownOf(ada)).toBe(
      `First.\n\nSecond.\n\n${WORDS.replace("The alert", `The alert${shown("graph.png")}`)}`,
    );
  });

  test("someone else takes the paragraph it is in out: the picture is not lost", async () => {
    const { ada, grace } = openForTwo();
    putCaret(ada, "The disk", "end");
    paste(ada, [picture("graph.png")]);
    getDocumentFragment(grace.document).delete(0, 1);
    await keep("graph.png");

    expect(markdownOf(ada)).toContain(shown("graph.png"));
    expect(markdownOf(ada)).toContain("The alert fired at 09:20.");
    expect(markdownOf(ada)).not.toContain("The disk");
    expect(markdownOf(grace)).toBe(markdownOf(ada));
  });

  test("everything is taken out meanwhile: the picture is what is left", async () => {
    const { ada, grace } = openForTwo();
    putCaret(ada, "at 09:20.", "end");
    paste(ada, [picture("graph.png")]);
    grace.editor.commands.selectAll();
    grace.editor.commands.deleteSelection();
    await keep("graph.png");

    expect(markdownOf(grace)).toBe(shown("graph.png"));
  });

  test("two people put a picture in at one place: both are in it, for both", async () => {
    const { ada, grace } = openForTwo();

    for (const [writer, name] of [
      [ada, "ada.png"],
      [grace, "grace.png"],
    ] as Array<[Writer, string]>) {
      putCaret(writer, "at 09:12.", "end");
      paste(writer, [picture(name)]);
    }

    await keep("ada.png");
    expect(standIns(ada)).toEqual([]);
    expect(standIns(grace)).toEqual(["Uploading grace.png…"]);
    await keep("grace.png");

    expect(markdownOf(ada)).toContain(shown("ada.png"));
    expect(markdownOf(ada)).toContain(shown("grace.png"));
    expect(markdownOf(grace)).toBe(markdownOf(ada));
  });

  test("the postmortem is left meanwhile: nothing is put in, and nothing fails", async () => {
    const { ada, grace } = openForTwo();
    putCaret(ada, "at 09:12.", "end");
    paste(ada, [picture("graph.png")]);
    await settle();
    ada.editor.destroy();
    await keep("graph.png");

    expect(markdownOf(grace)).toBe(WORDS);
  });
});

describe("where a picture cannot stand", () => {
  const CODE: string = "Before.\n\n```\ndf -h\n```\n\nAfter.";

  test("in a block of code: it goes after the block, and the code stays as it is", async () => {
    const { ada } = openForTwo(CODE);
    putCaret(ada, "df", "end");
    paste(ada, [picture("graph.png")]);
    await keep("graph.png");

    expect(markdownOf(ada)).toBe(
      `Before.\n\n\`\`\`\ndf -h\n\`\`\`\n\n${shown("graph.png")}\n\nAfter.`,
    );
  });

  test("code that is selected stays: a picture cannot take its place", async () => {
    const { ada } = openForTwo(CODE);
    ada.editor.commands.setTextSelection({
      from: placeOf(ada, "df", "start"),
      to: placeOf(ada, "df", "end"),
    });
    paste(ada, [picture("graph.png")]);
    await keep("graph.png");

    expect(markdownOf(ada)).toContain("df -h");
    expect(markdownOf(ada)).toContain(shown("graph.png"));
  });

  test("dropped between two paragraphs: in one of its own", async () => {
    const { ada } = openForTwo();
    drop(ada, [picture("graph.png")], ada.editor.state.doc.child(0).nodeSize);
    await keep("graph.png");

    expect(markdownOf(ada)).toBe(
      WORDS.replace("\n\n", `\n\n${shown("graph.png")}\n\n`),
    );
  });

  test("in a cell of a table, a point of a list and a heading it stands where it was put", async () => {
    const { ada } = openForTwo(
      "## Graphs\n\n- Point\n\n| Time | Event |\n| --- | --- |\n| 09:12 | Full |",
    );

    for (const [words, name] of [
      ["Graphs", "heading.png"],
      ["Point", "list.png"],
      ["Full", "table.png"],
    ] as Array<[string, string]>) {
      putCaret(ada, words, "end");
      paste(ada, [picture(name)]);
      await keep(name);
      expect(markdownOf(ada)).toContain(`${words}${shown(name)}`);
    }
  });
});

describe("what is not taken", () => {
  test("a file over the limit, and one that is no picture: both named, the rest is uploaded", async () => {
    const { ada } = openForTwo("");
    drop(
      ada,
      [
        tooLarge("big.png"),
        picture("report.pdf", "application/pdf"),
        picture("ok.png"),
      ],
      null,
    );

    expect(ada.leftOut().refused.tooLarge).toEqual(["big.png"]);
    expect(ada.leftOut().refused.notTaken).toEqual(["report.pdf"]);
    expect(standIns(ada)).toEqual(["Uploading ok.png…"]);

    await keep("ok.png");
    expect(markdownOf(ada)).toBe(shown("ok.png"));
    expect([...uploads.keys()]).toEqual(["ok.png"]);
  });

  test("a picture of exactly the limit is taken", async () => {
    const { ada } = openForTwo("");
    const file: File = picture("exact.png");
    Object.defineProperty(file, "size", { value: MAX_IMAGE_SIZE_BYTES });
    paste(ada, [file]);
    await keep("exact.png");

    expect(markdownOf(ada)).toBe(shown("exact.png"));
  });

  test("none of them is taken: the words that are selected stay", async () => {
    const { ada } = openForTwo();
    ada.editor.commands.selectAll();
    paste(ada, [tooLarge("big.png")]);
    await settle();

    expect(markdownOf(ada)).toBe(WORDS);
    expect(uploads.size).toBe(0);
  });

  test("an upload that fails is said with why, and leaves nothing in the postmortem; the others go in", async () => {
    const { ada, grace } = openForTwo("");
    paste(ada, [picture("1.png"), picture("2.png"), picture("3.png")]);
    await refuse("2.png", "The server is out of storage.");
    await keep("1.png");
    await keep("3.png");

    const failed: Array<FailedImageUpload> = ada.leftOut().failed;
    expect(failed).toEqual([
      { fileName: "2.png", error: "The server is out of storage." },
    ]);
    expect(standIns(ada)).toEqual([]);
    expect(markdownOf(ada)).toBe(shown("1.png") + shown("3.png"));
    expect(grace.leftOut()).toEqual(nothingLeftOut());
  });

  test("the server keeps it and names no address: said as a failure, nothing in the postmortem", async () => {
    const { ada } = openForTwo();
    paste(ada, [picture("graph.png")]);
    await keep("graph.png", "");

    expect(ada.leftOut().failed).toHaveLength(1);
    expect(markdownOf(ada)).toBe(WORDS);
  });

  test("the next pictures put in clear what was said of the last", async () => {
    const { ada } = openForTwo("");
    paste(ada, [tooLarge("big.png")]);
    expect(ada.leftOut().refused.tooLarge).toEqual(["big.png"]);

    paste(ada, [picture("ok.png")]);
    expect(ada.leftOut()).toEqual(nothingLeftOut());
  });
});

describe("what stays the browser's or the editor's", () => {
  test("words copied from Word or Excel bring a picture of themselves along: the words are pasted", async () => {
    const { ada } = openForTwo("");
    paste(ada, [picture("image.png")], {
      html: "<p>Disk <strong>full</strong></p>",
      text: "Disk full",
    });
    await settle();

    expect(markdownOf(ada)).toBe("Disk **full**");
    expect(uploads.size).toBe(0);
  });

  test("a picture copied from a page is uploaded, not shown from there", async () => {
    const { ada } = openForTwo("");
    paste(ada, [picture("image.png")], {
      html: '<img src="https://example.com/there.png">',
    });
    await keep("image.png");

    expect(markdownOf(ada)).toBe(shown("image.png"));
  });

  test("a pasted file that is no picture is left to the browser", async () => {
    const { ada } = openForTwo();
    paste(ada, [picture("report.pdf", "application/pdf")]);
    await settle();

    expect(uploads.size).toBe(0);
    expect(ada.leftOut()).toEqual(nothingLeftOut());
    expect(markdownOf(ada)).toBe(WORDS);
  });

  test("a drop goes where the mouse is, not where the caret is; past the last line, to the end", async () => {
    const { ada } = openForTwo();
    putCaret(ada, "at 09:20.", "end");
    expect(drop(ada, [picture("1.png")], placeOf(ada, "The disk", "end"))).toBe(
      true,
    );
    await keep("1.png");
    drop(ada, [picture("2.png")], null);
    await keep("2.png");

    expect(markdownOf(ada)).toBe(
      `${WORDS.replace("The disk", `The disk${shown("1.png")}`)}\n\n${shown("2.png")}`,
    );
  });

  test("something of the postmortem's own that is moved is not uploaded again", async () => {
    const { ada } = openForTwo();
    ada.editor.view.dragging = {
      slice: ada.editor.state.doc.slice(0, 0),
      move: true,
    } as never;
    drop(ada, [picture("graph.png")], 1);
    await settle();

    expect(uploads.size).toBe(0);
  });

  test("someone who may only read it puts nothing in, by paste or drop", async () => {
    const reader: Writer = openEditor(createYDocFromMarkdown(WORDS), {
      isEditable: false,
    });
    paste(reader, [picture("1.png")]);
    drop(reader, [picture("2.png")], 1);
    await settle();

    expect(uploads.size).toBe(0);
    expect(standIns(reader)).toEqual([]);
    expect(markdownOf(reader)).toBe(WORDS);
  });

  test("pictures picked from the computer go where the caret is", async () => {
    const { ada } = openForTwo();
    putCaret(ada, "The alert", "end");
    void addImages(ada.editor, [picture("picked.png")], ada.options);
    await keep("picked.png");

    expect(markdownOf(ada)).toBe(
      WORDS.replace("The alert", `The alert${shown("picked.png")}`),
    );
  });
});
