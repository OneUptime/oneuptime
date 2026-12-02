import { buildCollaborativeEditorExtensions } from "../../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import {
  createDocument,
  DocumentMark,
  DocumentNode,
} from "../../../../Utils/CollaborativeDocument/DocumentJson";
import {
  applyMarkdownToYDoc,
  createYDocFromMarkdown,
  getMentionedIds,
  yDocToDocument,
  yDocToMarkdown,
} from "../../../../Utils/CollaborativeDocument/DocumentYjs";
import { markdownToDocument } from "../../../../Utils/CollaborativeDocument/MarkdownToDocument";
import { Editor, JSONContent } from "@tiptap/core";
import { afterEach, describe, expect, test } from "@jest/globals";
import * as Y from "yjs";

/*
 * THE BROWSER'S EDITOR AND THE SERVER READ ONE DOCUMENT (#12071, #12072).
 *
 * The server writes a postmortem's shared Yjs document without an editor
 * (DocumentYjs), and reads it back as the postmortem's Markdown. These put a
 * real TipTap editor - the extensions the Dashboard's editor runs - on such
 * a document and check, both ways, that it is the same document: what the
 * server wrote is what the editor shows, and what a person does in the
 * editor is what the server publishes.
 */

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

// The editor's JSON as the converters write it: no empty attrs, no empty content.
const normalize: (node: JSONContent) => DocumentNode = (
  node: JSONContent,
): DocumentNode => {
  const result: DocumentNode = { type: node.type || "" };

  if (node.text !== undefined) {
    result.text = node.text;
  }

  const attrs: Record<string, unknown> = {};

  for (const [key, value] of Object.entries(node.attrs || {})) {
    if (value !== null && value !== undefined) {
      attrs[key] = value;
    }
  }

  if (Object.keys(attrs).length > 0) {
    result.attrs = attrs as DocumentNode["attrs"];
  }

  if (node.marks && node.marks.length > 0) {
    result.marks = node.marks.map(
      (mark: { type: string; attrs?: Record<string, unknown> }) => {
        const markAttrs: Record<string, unknown> = {};

        for (const [key, value] of Object.entries(mark.attrs || {})) {
          /*
           * A link opens in a new tab, never passing the page on: the
           * editor gives every link these, and Markdown has no word for them.
           */
          const isLinkDefault: boolean =
            mark.type === "link" && (key === "rel" || key === "target");

          if (value !== null && value !== undefined && !isLinkDefault) {
            markAttrs[key] = value;
          }
        }

        return Object.keys(markAttrs).length > 0
          ? { type: mark.type, attrs: markAttrs as DocumentNode["attrs"] }
          : { type: mark.type };
      },
    );
  }

  if (node.content && node.content.length > 0) {
    result.content = node.content.map(normalize);
  }

  return result;
};

afterEach(() => {
  while (editors.length > 0) {
    editors.pop()!.destroy();
  }
});

const POSTMORTEM: string = [
  "## Summary",
  "",
  "The primary Postgres node ran out of **disk space** at *09:12 UTC*, see [the graph](https://example.com/g).",
  "",
  "## Timeline",
  "",
  "| Time | Event |",
  "| --- | --- |",
  "| 09:12 | Disk full |",
  "",
  "## Action items",
  "",
  "- [ ] Alert at 80% disk usage.",
  "- [x] Automate WAL archiving.",
  "",
  "1. First",
  "2. Second",
  "",
  "> We got lucky.",
  "",
  "```sql",
  "SELECT 1;",
  "```",
  "",
  "---",
  "",
  "![Disk](https://example.com/disk.png#width=320)",
].join("\n");

describe("the editor and the server read one document", () => {
  test("what the server wrote is what the editor shows", () => {
    const document: Y.Doc = createYDocFromMarkdown(POSTMORTEM);
    const editor: Editor = openEditor(document);

    expect(normalize(editor.getJSON())).toEqual(
      normalize(yDocToDocument(document) as JSONContent),
    );
    // And the editor leaves the shared document as the server wrote it.
    expect(yDocToMarkdown(document)).toBe(POSTMORTEM);
  });

  test("what a person types is what the server publishes", () => {
    const document: Y.Doc = createYDocFromMarkdown("## Summary\n\nDisk full.");
    const editor: Editor = openEditor(document);

    editor.commands.focus("end");
    editor.commands.insertContent(" It was a Sunday.");
    editor
      .chain()
      .focus("end")
      .insertContent([
        {
          type: "paragraph",
          content: [
            { type: "text", text: "Bold", marks: [{ type: "bold" }] },
            { type: "text", text: " and " },
            {
              type: "text",
              text: "linked",
              marks: [{ type: "link", attrs: { href: "https://example.com" } }],
            },
          ],
        },
      ])
      .run();

    expect(yDocToMarkdown(document)).toBe(
      "## Summary\n\nDisk full. It was a Sunday.\n\n**Bold** and [linked](https://example.com)",
    );
  });

  test("a checklist, a heading and a table made in the editor publish as Markdown", () => {
    const document: Y.Doc = createYDocFromMarkdown("");
    const editor: Editor = openEditor(document);

    editor.commands.setContent(
      markdownToDocument(
        "## Action items\n\n- [ ] One\n- [x] Two\n\n| A | B |\n| --- | --- |\n| 1 | 2 |",
      ) as JSONContent,
    );

    expect(yDocToMarkdown(document)).toBe(
      "## Action items\n\n- [ ] One\n- [x] Two\n\n| A | B |\n| --- | --- |\n| 1 | 2 |",
    );
  });

  test("a mention made in the editor names its person to the server, and publishes as @name", () => {
    const document: Y.Doc = createYDocFromMarkdown("Thanks");
    const editor: Editor = openEditor(document);
    const alice: string = "6f1e8f8e-2f1a-4e43-9c55-8d2f7c3c0a11";

    editor
      .chain()
      .focus("end")
      .insertContent([
        { type: "text", text: " " },
        { type: "mention", attrs: { id: alice, label: "Alice Smith" } },
      ])
      .run();

    expect(getMentionedIds(yDocToDocument(document))).toEqual([alice]);
    expect(yDocToMarkdown(document)).toBe("Thanks @Alice Smith");
  });

  test("a comment's highlight made in the editor is kept, read by the server, and never published", () => {
    const document: Y.Doc = createYDocFromMarkdown("The pool ran out.");
    const editor: Editor = openEditor(document);

    // "pool ran out", the words the thread is left on.
    editor
      .chain()
      .setTextSelection({ from: 5, to: 17 })
      .setMark("comment", { threadId: "thread-1" })
      .run();

    const paragraph: DocumentNode = yDocToDocument(document).content![0]!;

    expect(
      paragraph.content!.some((node: DocumentNode): boolean => {
        return (node.marks || []).some((mark: DocumentMark): boolean => {
          return (
            mark.type === "comment" && mark.attrs?.["threadId"] === "thread-1"
          );
        });
      }),
    ).toBe(true);
    expect(yDocToMarkdown(document)).toBe("The pool ran out.");

    // A change from outside keeps the highlight of a paragraph it did not touch.
    applyMarkdownToYDoc({
      document: document,
      markdown: "The pool ran out.\n\nAdded by the API.",
    });

    expect(normalize(editor.getJSON()).content![0]).toEqual(
      normalize(yDocToDocument(document) as JSONContent).content![0],
    );
  });

  test("two editors on two copies of the document converge", () => {
    const first: Y.Doc = createYDocFromMarkdown("Shared paragraph.");
    const second: Y.Doc = new Y.Doc();
    Y.applyUpdate(second, Y.encodeStateAsUpdate(first));

    first.on("update", (update: Uint8Array, origin: unknown): void => {
      if (origin !== "remote") {
        Y.applyUpdate(second, update, "remote");
      }
    });
    second.on("update", (update: Uint8Array, origin: unknown): void => {
      if (origin !== "remote") {
        Y.applyUpdate(first, update, "remote");
      }
    });

    const alice: Editor = openEditor(first);
    const bob: Editor = openEditor(second);

    alice.commands.focus("start");
    alice.commands.insertContent("Alice: ");
    bob.commands.focus("end");
    bob.commands.insertContent(" Bob was here.");

    expect(yDocToMarkdown(first)).toBe(
      "Alice: Shared paragraph. Bob was here.",
    );
    expect(yDocToMarkdown(second)).toBe(yDocToMarkdown(first));
    expect(alice.getJSON()).toEqual(bob.getJSON());
  });

  test("an empty document is one empty paragraph to both", () => {
    const document: Y.Doc = createYDocFromMarkdown("");
    const editor: Editor = openEditor(document);

    expect(normalize(editor.getJSON())).toEqual(
      normalize(createDocument([]) as JSONContent),
    );
    expect(yDocToMarkdown(document)).toBe("");
  });
});
