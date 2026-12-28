import {
  COLLABORATIVE_DOCUMENT_FIELD,
  createDocument,
  DocumentMarkType,
  DocumentNode,
  DocumentNodeType,
} from "../../../Utils/CollaborativeDocument/DocumentJson";
import {
  applyDocumentToYFragment,
  applyMarkdownToYDoc,
  base64ToBytes,
  bytesToBase64,
  createYDocFromMarkdown,
  createYDocFromState,
  encodeYDocState,
  getDocumentFragment,
  getMentionedIds,
  getMentionedIdsInsertedBy,
  isBase64,
  markNameFromAttribute,
  MAX_BLOCK_COMPARISONS,
  mergeMarkdownIntoYFragment,
  yDocToDocument,
  yDocToMarkdown,
} from "../../../Utils/CollaborativeDocument/DocumentYjs";
import { markdownToDocument } from "../../../Utils/CollaborativeDocument/MarkdownToDocument";
import { describe, expect, test } from "@jest/globals";
import * as Y from "yjs";

/*
 * The server reads and writes the shared Yjs state of a postmortem the way
 * the editor does (#12071): what it writes reads back as the same document,
 * a change from outside touches only the blocks that changed, and two
 * people's edits merge.
 */

const POSTMORTEM: string = [
  "## Summary",
  "",
  "The primary Postgres node ran out of disk space at **09:12 UTC**.",
  "",
  "## Action items",
  "",
  "- [ ] Alert at 80% disk usage.",
  "- [x] Automate WAL archiving.",
].join("\n");

// Two documents that hear each other's changes, as two browsers in a room do.
const connect: (first: Y.Doc, second: Y.Doc) => void = (
  first: Y.Doc,
  second: Y.Doc,
): void => {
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
};

describe("DocumentYjs", () => {
  test("a document written into the shared state reads back as itself", () => {
    const expected: DocumentNode = markdownToDocument(POSTMORTEM);
    const document: Y.Doc = createYDocFromMarkdown(POSTMORTEM);

    expect(yDocToDocument(document)).toEqual(expected);
    expect(yDocToMarkdown(document)).toBe(POSTMORTEM);
  });

  test("it is stored in the field the editor binds to, as the editor writes it", () => {
    const document: Y.Doc = createYDocFromMarkdown("## Hi **there**");
    const fragment: Y.XmlFragment = document.getXmlFragment(
      COLLABORATIVE_DOCUMENT_FIELD,
    );
    const heading: Y.XmlElement = fragment.get(0) as Y.XmlElement;

    expect(heading.nodeName).toBe("heading");
    expect(heading.getAttribute("level")).toBe(2);
    expect((heading.get(0) as Y.XmlText).toDelta()).toEqual([
      { insert: "Hi " },
      { insert: "there", attributes: { bold: {} } },
    ]);
  });

  test("the state travels as base64 and comes back whole", () => {
    const state: string = encodeYDocState(createYDocFromMarkdown(POSTMORTEM));

    expect(isBase64(state)).toBe(true);
    expect(yDocToMarkdown(createYDocFromState(state))).toBe(POSTMORTEM);
    expect(yDocToMarkdown(createYDocFromState(null))).toBe("");
  });

  test("a change from outside replaces only the blocks that read differently", () => {
    const document: Y.Doc = createYDocFromMarkdown(POSTMORTEM);
    const fragment: Y.XmlFragment = getDocumentFragment(document);
    const before: Array<unknown> = fragment.toArray();

    const changed: boolean = applyMarkdownToYDoc({
      document: document,
      markdown: POSTMORTEM.replace("09:12 UTC", "09:14 UTC"),
    });

    expect(changed).toBe(true);
    expect(yDocToMarkdown(document)).toBe(
      POSTMORTEM.replace("09:12 UTC", "09:14 UTC"),
    );

    const after: Array<unknown> = fragment.toArray();
    // The headings and the checklist are the very same shared blocks.
    expect(after[0]).toBe(before[0]);
    expect(after[1]).not.toBe(before[1]);
    expect(after[2]).toBe(before[2]);
    expect(after[3]).toBe(before[3]);
  });

  test("the same Markdown again changes nothing", () => {
    const document: Y.Doc = createYDocFromMarkdown(POSTMORTEM);
    let updates: number = 0;

    document.on("update", (): void => {
      updates++;
    });

    expect(
      applyMarkdownToYDoc({ document: document, markdown: POSTMORTEM }),
    ).toBe(false);
    expect(updates).toBe(0);
  });

  test("a comment's highlight on a block that did not change is kept", () => {
    const document: Y.Doc = createYDocFromMarkdown(POSTMORTEM);
    const fragment: Y.XmlFragment = getDocumentFragment(document);
    const summary: Y.XmlText = (fragment.get(1) as Y.XmlElement).get(
      0,
    ) as Y.XmlText;

    // Someone comments on "primary Postgres node", as the editor marks it.
    summary.format(4, 21, { "comment--AbCdEfGh": { threadId: "thread-1" } });

    applyMarkdownToYDoc({
      document: document,
      markdown: `${POSTMORTEM}\n\nOne more line.`,
    });

    const summaryAfter: DocumentNode = yDocToDocument(document).content![1]!;
    expect(summaryAfter.content![1]).toEqual({
      type: DocumentNodeType.Text,
      text: "primary Postgres node",
      marks: [
        { type: DocumentMarkType.Comment, attrs: { threadId: "thread-1" } },
      ],
    });
    expect(yDocToMarkdown(document)).toBe(`${POSTMORTEM}\n\nOne more line.`);
  });

  test("blocks added, removed and moved come out in the new order", () => {
    const document: Y.Doc = createYDocFromMarkdown("A\n\nB\n\nC\n\nD");

    applyMarkdownToYDoc({ document: document, markdown: "D\n\nB\n\nX\n\nC" });
    expect(yDocToMarkdown(document)).toBe("D\n\nB\n\nX\n\nC");

    // Nothing left is one empty paragraph, as the editor starts.
    applyMarkdownToYDoc({ document: document, markdown: "" });
    expect(yDocToDocument(document)).toEqual({
      type: DocumentNodeType.Doc,
      content: [{ type: DocumentNodeType.Paragraph }],
    });
    expect(createDocument([]).content).toHaveLength(1);
  });

  test("past the comparison limit, the document is written whole and still right", () => {
    const blocks: number = Math.ceil(Math.sqrt(MAX_BLOCK_COMPARISONS));
    const markdown: string = Array.from(
      { length: blocks },
      (_value: unknown, index: number): string => {
        return `Line ${index}`;
      },
    ).join("\n\n");
    const document: Y.Doc = createYDocFromMarkdown(markdown);
    const next: string = markdown.replace("Line 0", "First line");

    expect(applyMarkdownToYDoc({ document: document, markdown: next })).toBe(
      true,
    );
    expect(yDocToMarkdown(document)).toBe(next);
  });

  test("two people typing at once in the same paragraph both keep their words", () => {
    const alice: Y.Doc = createYDocFromMarkdown("The pool ran out.");
    const bob: Y.Doc = new Y.Doc();
    Y.applyUpdate(bob, Y.encodeStateAsUpdate(alice));

    // Both type before either hears the other.
    const aliceText: Y.XmlText = (
      getDocumentFragment(alice).get(0) as Y.XmlElement
    ).get(0) as Y.XmlText;
    const bobText: Y.XmlText = (
      getDocumentFragment(bob).get(0) as Y.XmlElement
    ).get(0) as Y.XmlText;

    // "The pool ran out." - Alice before "pool", Bob before the full stop.
    aliceText.insert(4, "connection ");
    bobText.insert(16, " at 09:12");

    connect(alice, bob);
    Y.applyUpdate(bob, Y.encodeStateAsUpdate(alice));
    Y.applyUpdate(alice, Y.encodeStateAsUpdate(bob));

    expect(yDocToMarkdown(alice)).toBe("The connection pool ran out at 09:12.");
    expect(yDocToMarkdown(bob)).toBe(yDocToMarkdown(alice));
  });

  test("an edit made offline merges once it is sent", () => {
    const server: Y.Doc = createYDocFromMarkdown("A\n\nB");
    const offline: Y.Doc = new Y.Doc();
    Y.applyUpdate(offline, Y.encodeStateAsUpdate(server));

    applyMarkdownToYDoc({
      document: offline,
      markdown: "A\n\nB\n\nWritten on a plane",
    });
    applyMarkdownToYDoc({ document: server, markdown: "Changed A\n\nB" });

    // What the server is missing, by what it has.
    Y.applyUpdate(
      server,
      Y.encodeStateAsUpdate(offline, Y.encodeStateVector(server)),
    );
    Y.applyUpdate(
      offline,
      Y.encodeStateAsUpdate(server, Y.encodeStateVector(offline)),
    );

    expect(yDocToMarkdown(server)).toBe(yDocToMarkdown(offline));
    expect(yDocToMarkdown(server)).toContain("Changed A");
    expect(yDocToMarkdown(server)).toContain("Written on a plane");
  });

  test("updates merged without a document read as the document", () => {
    const first: Y.Doc = createYDocFromMarkdown("A");
    const updates: Array<Uint8Array> = [Y.encodeStateAsUpdate(first)];
    first.on("update", (update: Uint8Array): void => {
      updates.push(update);
    });

    applyMarkdownToYDoc({ document: first, markdown: "A\n\nB" });
    applyMarkdownToYDoc({ document: first, markdown: "A\n\nB\n\nC" });

    const merged: Uint8Array = Y.mergeUpdates(updates);
    expect(yDocToMarkdown(createYDocFromState(bytesToBase64(merged)))).toBe(
      "A\n\nB\n\nC",
    );
  });

  test("a stray top-level text is read as a paragraph", () => {
    const document: Y.Doc = new Y.Doc();
    const text: Y.XmlText = new Y.XmlText();
    text.insert(0, "loose words");
    getDocumentFragment(document).insert(0, [text]);

    expect(yDocToMarkdown(document)).toBe("loose words");
  });
});

describe("mergeMarkdownIntoYFragment", () => {
  const merge: (data: { base: string; ours: string; theirs: string }) => {
    markdown: string;
    changed: boolean;
  } = (data: {
    base: string;
    ours: string;
    theirs: string;
  }): { markdown: string; changed: boolean } => {
    const document: Y.Doc = createYDocFromMarkdown(data.base);
    applyMarkdownToYDoc({ document: document, markdown: data.ours });

    const changed: boolean = mergeMarkdownIntoYFragment({
      fragment: getDocumentFragment(document),
      base: data.base,
      theirs: data.theirs,
    });

    return { markdown: yDocToMarkdown(document), changed: changed };
  };

  test("with nothing edited here, their Markdown is what the document says", () => {
    expect(
      merge({ base: "A\n\nB", ours: "A\n\nB", theirs: "A\n\nB changed\n\nC" }),
    ).toEqual({ markdown: "A\n\nB changed\n\nC", changed: true });
  });

  test("their change to one block and ours to another both stay", () => {
    expect(
      merge({
        base: "Summary\n\nImpact\n\nRoot cause",
        ours: "Summary, edited here\n\nImpact\n\nRoot cause",
        theirs: "Summary\n\nImpact\n\nRoot cause, from the API",
      }).markdown,
    ).toBe("Summary, edited here\n\nImpact\n\nRoot cause, from the API");
  });

  test("a block they added goes after the block it followed", () => {
    expect(
      merge({
        base: "A\n\nB",
        ours: "New first\n\nA\n\nB",
        theirs: "A\n\nAdded after A\n\nB",
      }).markdown,
    ).toBe("New first\n\nA\n\nAdded after A\n\nB");
  });

  test("a block they removed goes, unless it was edited here", () => {
    expect(
      merge({ base: "A\n\nB\n\nC", ours: "A\n\nB\n\nC", theirs: "A\n\nC" })
        .markdown,
    ).toBe("A\n\nC");

    expect(
      merge({
        base: "A\n\nB\n\nC",
        ours: "A\n\nB edited\n\nC",
        theirs: "A\n\nC",
      }).markdown,
    ).toBe("A\n\nB edited\n\nC");
  });

  test("a block both sides changed is kept both ways, nothing lost", () => {
    expect(
      merge({
        base: "A\n\nB",
        ours: "A\n\nB ours",
        theirs: "A\n\nB theirs",
      }).markdown,
    ).toBe("A\n\nB ours\n\nB theirs");
  });

  test("their Markdown being the base again changes nothing", () => {
    expect(
      merge({ base: "A\n\nB", ours: "A\n\nB ours", theirs: "A\n\nB" }),
    ).toEqual({ markdown: "A\n\nB ours", changed: false });
  });

  test("from an empty base, what they wrote is added to ours", () => {
    expect(merge({ base: "", ours: "Ours", theirs: "Theirs" }).markdown).toBe(
      "Theirs\n\nOurs",
    );
  });

  test("everything removed by them leaves one empty paragraph", () => {
    expect(merge({ base: "A", ours: "A", theirs: "" })).toEqual({
      markdown: "",
      changed: true,
    });
  });
});

describe("getMentionedIds", () => {
  test("each person once, in order, ids that are no ids left out", () => {
    const alice: string = "6f1e8f8e-2f1a-4e43-9c55-8d2f7c3c0a11";
    const bob: string = "7a2e8f8e-2f1a-4e43-9c55-8d2f7c3c0a22";

    const mention: (id: string, label: string) => DocumentNode = (
      id: string,
      label: string,
    ): DocumentNode => {
      return {
        type: DocumentNodeType.Mention,
        attrs: { id: id, label: label },
      };
    };

    expect(
      getMentionedIds(
        createDocument([
          {
            type: DocumentNodeType.Paragraph,
            content: [
              mention(bob.toUpperCase(), "Bob"),
              mention(alice, "Alice"),
              mention("not-an-id", "Nobody"),
            ],
          },
          {
            type: DocumentNodeType.BulletList,
            content: [
              {
                type: DocumentNodeType.ListItem,
                content: [
                  {
                    type: DocumentNodeType.Paragraph,
                    content: [mention(bob, "Bob again")],
                  },
                ],
              },
            ],
          },
        ]),
      ),
    ).toEqual([bob, alice]);
  });
});

/*
 * Who an edit mentions anew is read from the edit alone (#13703), so the
 * message that tells them names the person whose edit mentioned them, not
 * whoever edited the postmortem last.
 */
describe("getMentionedIdsInsertedBy", () => {
  const alice: string = "6f1e8f8e-2f1a-4e43-9c55-8d2f7c3c0a11";
  const bob: string = "7a2e8f8e-2f1a-4e43-9c55-8d2f7c3c0a22";
  const carol: string = "8b3e8f8e-2f1a-4e43-9c55-8d2f7c3c0a33";

  const mention: (id: unknown, label: string) => DocumentNode = (
    id: unknown,
    label: string,
  ): DocumentNode => {
    return {
      type: DocumentNodeType.Mention,
      attrs: { id: id as string, label: label },
    };
  };

  // A page with the postmortem open: its own copy of the document.
  const openPage: () => Y.Doc = (): Y.Doc => {
    const page: Y.Doc = new Y.Doc();
    Y.applyUpdate(
      page,
      Y.encodeStateAsUpdate(createYDocFromMarkdown("## Summary\n\nShared.")),
    );
    return page;
  };

  // What a change the page makes sends: its updates, as one.
  const sent: (page: Y.Doc, change: () => void) => Uint8Array = (
    page: Y.Doc,
    change: () => void,
  ): Uint8Array => {
    const updates: Array<Uint8Array> = [];
    const listener: (update: Uint8Array) => void = (
      update: Uint8Array,
    ): void => {
      updates.push(update);
    };

    page.on("update", listener);
    change();
    page.off("update", listener);

    return Y.mergeUpdates(updates);
  };

  // A paragraph put at the end of the page's document, as the editor writes one.
  const addParagraph: (page: Y.Doc, content: Array<DocumentNode>) => void = (
    page: Y.Doc,
    content: Array<DocumentNode>,
  ): void => {
    const document: DocumentNode = yDocToDocument(page);

    applyDocumentToYFragment({
      fragment: getDocumentFragment(page),
      document: createDocument([
        ...(document.content || []),
        { type: DocumentNodeType.Paragraph, content: content },
      ]),
      origin: "editor",
    });
  };

  test("an edit that puts mentions in names each person once, in the order it holds them, in lower case", () => {
    const page: Y.Doc = openPage();

    const update: Uint8Array = sent(page, (): void => {
      addParagraph(page, [
        { type: DocumentNodeType.Text, text: "Owner: " },
        mention(bob.toUpperCase(), "Bob"),
        { type: DocumentNodeType.Text, text: ", with " },
        mention(alice, "Alice"),
        mention(` ${bob} `, "Bob again"),
      ]);
    });

    expect(getMentionedIdsInsertedBy(update)).toEqual([bob, alice]);
  });

  test("an edit that only types, or writes blocks with no mention in them, mentions nobody", () => {
    const page: Y.Doc = openPage();

    expect(
      getMentionedIdsInsertedBy(
        sent(page, (): void => {
          applyMarkdownToYDoc({
            document: page,
            markdown: "## Summary\n\nShared.\n\n- [ ] Rotate the disk.",
            origin: "editor",
          });
        }),
      ),
    ).toEqual([]);
  });

  test("an edit beside a mention already in the document mentions nobody anew", () => {
    const page: Y.Doc = openPage();
    sent(page, (): void => {
      addParagraph(page, [mention(alice, "Alice")]);
    });

    // Typed next to it, and a block written after it.
    const paragraph: Y.XmlElement = getDocumentFragment(page).get(
      2,
    ) as Y.XmlElement;

    expect(
      getMentionedIdsInsertedBy(
        sent(page, (): void => {
          const text: Y.XmlText = new Y.XmlText();
          text.insert(0, "Thanks ");
          paragraph.insert(0, [text]);
        }),
      ),
    ).toEqual([]);
    expect(
      getMentionedIdsInsertedBy(
        sent(page, (): void => {
          addParagraph(page, [
            { type: DocumentNodeType.Text, text: "No one here." },
          ]);
        }),
      ),
    ).toEqual([]);
  });

  test("an edit that changes who a mention already in the document names is no mention anew", () => {
    const page: Y.Doc = openPage();
    sent(page, (): void => {
      addParagraph(page, [mention(alice, "Alice")]);
    });

    const element: Y.XmlElement = (
      getDocumentFragment(page).get(2) as Y.XmlElement
    ).get(0) as Y.XmlElement;

    expect(element.nodeName).toBe(DocumentNodeType.Mention);
    expect(
      getMentionedIdsInsertedBy(
        sent(page, (): void => {
          element.setAttribute("id", carol);
        }),
      ),
    ).toEqual([]);
  });

  test("a mention put in and taken out again in the same edit is no mention", () => {
    const page: Y.Doc = openPage();

    const update: Uint8Array = sent(page, (): void => {
      page.transact((): void => {
        addParagraph(page, [mention(alice, "Alice")]);
        const fragment: Y.XmlFragment = getDocumentFragment(page);
        fragment.delete(fragment.length - 1, 1);
      });
    });

    expect(getMentionedIdsInsertedBy(update)).toEqual([]);
  });

  test("the edits of a while, merged: everyone they put in and kept", () => {
    const page: Y.Doc = openPage();

    const first: Uint8Array = sent(page, (): void => {
      addParagraph(page, [mention(alice, "Alice")]);
    });
    const second: Uint8Array = sent(page, (): void => {
      addParagraph(page, [mention(bob, "Bob"), mention(alice, "Alice")]);
    });
    const removed: Uint8Array = sent(page, (): void => {
      const fragment: Y.XmlFragment = getDocumentFragment(page);
      fragment.delete(fragment.length - 1, 1);
    });

    expect(getMentionedIdsInsertedBy(Y.mergeUpdates([first, second]))).toEqual([
      alice,
      bob,
    ]);
    // Bob's paragraph taken out again: only Alice is left mentioned.
    expect(
      getMentionedIdsInsertedBy(Y.mergeUpdates([first, second, removed])),
    ).toEqual([alice]);
  });

  test("an id that is no id, or no text, or none at all, names nobody", () => {
    const page: Y.Doc = openPage();

    const update: Uint8Array = sent(page, (): void => {
      addParagraph(page, [
        mention("not-an-id", "Nobody"),
        mention(42, "A number"),
        { type: DocumentNodeType.Mention, attrs: { label: "No id" } },
        mention(carol, "Carol"),
      ]);
    });

    expect(getMentionedIdsInsertedBy(update)).toEqual([carol]);
  });

  test("an element that is no mention names nobody, whatever its id", () => {
    const page: Y.Doc = openPage();

    const update: Uint8Array = sent(page, (): void => {
      const element: Y.XmlElement = new Y.XmlElement(
        DocumentNodeType.Paragraph,
      );
      element.setAttribute("id", alice);
      getDocumentFragment(page).insert(0, [element]);
    });

    expect(getMentionedIdsInsertedBy(update)).toEqual([]);
  });

  test("a mention whose person is named only in a later edit: that edit names nobody either", () => {
    const page: Y.Doc = openPage();
    let element: Y.XmlElement | null = null;

    const made: Uint8Array = sent(page, (): void => {
      element = new Y.XmlElement(DocumentNodeType.Mention);
      getDocumentFragment(page).insert(0, [element]);
    });
    const named: Uint8Array = sent(page, (): void => {
      element!.setAttribute("id", alice);
    });

    expect(getMentionedIdsInsertedBy(made)).toEqual([]);
    expect(getMentionedIdsInsertedBy(named)).toEqual([]);
  });

  test("anything that is no update names nobody", () => {
    for (const bytes of [
      new Uint8Array([]),
      new Uint8Array([255, 255, 255]),
      new TextEncoder().encode("this is not a yjs update at all"),
    ]) {
      expect(getMentionedIdsInsertedBy(bytes)).toEqual([]);
    }
  });

  test("the update as bytes of any kind, or already read, says the same", () => {
    const page: Y.Doc = openPage();

    const update: Uint8Array = sent(page, (): void => {
      addParagraph(page, [mention(carol, "Carol"), mention(alice, "Alice")]);
    });

    expect(getMentionedIdsInsertedBy(update)).toEqual([carol, alice]);
    expect(getMentionedIdsInsertedBy(Buffer.from(update))).toEqual([
      carol,
      alice,
    ]);
    expect(getMentionedIdsInsertedBy(Y.decodeUpdate(update))).toEqual([
      carol,
      alice,
    ]);
  });
});

describe("markNameFromAttribute", () => {
  test("a hashed mark reads as its name; any other attribute as itself", () => {
    expect(markNameFromAttribute("comment--AbCdEfGh")).toBe("comment");
    expect(markNameFromAttribute("comment--Ab+/EfG=")).toBe("comment");
    expect(markNameFromAttribute("bold")).toBe("bold");
    expect(markNameFromAttribute("my--mark")).toBe("my--mark");
  });
});

describe("base64", () => {
  test("bytes go there and back, in every size", () => {
    for (const size of [0, 1, 2, 3, 100, 70000]) {
      const bytes: Uint8Array = new Uint8Array(size).map(
        (_value: number, index: number): number => {
          return (index * 31) % 256;
        },
      );
      expect(Array.from(base64ToBytes(bytesToBase64(bytes)))).toEqual(
        Array.from(bytes),
      );
    }
  });

  test("isBase64 takes only padded standard base64", () => {
    expect(isBase64("")).toBe(true);
    expect(isBase64("AAEC")).toBe(true);
    expect(isBase64("AA==")).toBe(true);
    expect(isBase64("A===")).toBe(false);
    expect(isBase64("AA=A")).toBe(false);
    expect(isBase64("AA-_")).toBe(false);
    expect(isBase64("AAE")).toBe(false);
    expect(isBase64(42)).toBe(false);
    expect(isBase64(null)).toBe(false);
  });
});
