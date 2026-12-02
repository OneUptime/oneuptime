import {
  createDocument,
  DocumentMark,
  DocumentMarkType,
  DocumentNode,
  DocumentNodeType,
} from "../../../Utils/CollaborativeDocument/DocumentJson";
import {
  documentToMarkdown,
  escapeInlineText,
  escapeLineStart,
  writeInline,
  writeInlineCode,
} from "../../../Utils/CollaborativeDocument/DocumentToMarkdown";
import { markdownToDocument } from "../../../Utils/CollaborativeDocument/MarkdownToDocument";
import { describe, expect, test } from "@jest/globals";

/*
 * The document people write together is published as Markdown (#12071):
 * every word reads back exactly as typed, and every block and mark is
 * written as Markdown says it. Each case is also read back, so what is
 * written is checked by what reads it, not only by its spelling.
 */

const text: (value: string, marks?: Array<DocumentMark>) => DocumentNode = (
  value: string,
  marks?: Array<DocumentMark>,
): DocumentNode => {
  return marks
    ? { type: DocumentNodeType.Text, text: value, marks: marks }
    : { type: DocumentNodeType.Text, text: value };
};

const paragraph: (...content: Array<DocumentNode>) => DocumentNode = (
  ...content: Array<DocumentNode>
): DocumentNode => {
  return { type: DocumentNodeType.Paragraph, content: content };
};

const bold: DocumentMark = { type: DocumentMarkType.Bold };
const italic: DocumentMark = { type: DocumentMarkType.Italic };
const strike: DocumentMark = { type: DocumentMarkType.Strike };
const code: DocumentMark = { type: DocumentMarkType.Code };
const underline: DocumentMark = { type: DocumentMarkType.Underline };

const link: (href: string, title?: string) => DocumentMark = (
  href: string,
  title?: string,
): DocumentMark => {
  return {
    type: DocumentMarkType.Link,
    attrs: title ? { href: href, title: title } : { href: href },
  };
};

const markdownOf: (...blocks: Array<DocumentNode>) => string = (
  ...blocks: Array<DocumentNode>
): string => {
  return documentToMarkdown(createDocument(blocks));
};

// Written, then read back: the same document.
const expectRoundTrip: (document: DocumentNode) => void = (
  document: DocumentNode,
): void => {
  const markdown: string = documentToMarkdown(document);
  expect(markdownToDocument(markdown)).toEqual(document);
};

describe("documentToMarkdown", () => {
  test("an empty document is no Markdown", () => {
    expect(documentToMarkdown(createDocument([]))).toBe("");
    expect(markdownOf(paragraph(), paragraph(text("   ")))).toBe("");
  });

  test("paragraphs are separated by a blank line", () => {
    expect(markdownOf(paragraph(text("One.")), paragraph(text("Two.")))).toBe(
      "One.\n\nTwo.",
    );
  });

  test("headings, at their level", () => {
    expect(
      markdownOf(
        {
          type: DocumentNodeType.Heading,
          attrs: { level: 2 },
          content: [text("Root cause")],
        },
        {
          type: DocumentNodeType.Heading,
          attrs: { level: 9 },
          content: [text("Deep")],
        },
      ),
    ).toBe("## Root cause\n\n###### Deep");
  });

  test("marks are written as Markdown writes them", () => {
    expect(
      markdownOf(
        paragraph(
          text("bold", [bold]),
          text(" "),
          text("italic", [italic]),
          text(" "),
          text("gone", [strike]),
          text(" "),
          text("code", [code]),
          text(" "),
          text("under", [underline]),
          text(" "),
          text("site", [link("https://example.com", "Home")]),
        ),
      ),
    ).toBe(
      '**bold** *italic* ~~gone~~ `code` <u>under</u> [site](https://example.com "Home")',
    );
  });

  test("emphasis never opens or closes next to a space", () => {
    expect(
      markdownOf(paragraph(text("a"), text(" bold words ", [bold]), text("b"))),
    ).toBe("a **bold words** b");

    expectRoundTrip(
      createDocument([
        paragraph(text("a "), text("bold words", [bold]), text(" b")),
      ]),
    );
  });

  test("the mark that runs longest opens first, so marks close in order", () => {
    // Bold and italic, then italic alone: italic is opened around bold.
    const document: DocumentNode = createDocument([
      paragraph(text("both", [bold, italic]), text(" just italic", [italic])),
    ]);

    expect(documentToMarkdown(document)).toBe("***both** just italic*");
    expectRoundTrip(document);

    // Italic alone, then italic and bold, then italic alone.
    expectRoundTrip(
      createDocument([
        paragraph(
          text("one ", [italic]),
          text("two", [bold, italic]),
          text(" three", [italic]),
        ),
      ]),
    );
  });

  test("words that look like Markdown read back as words", () => {
    const tricky: Array<string> = [
      "*not italic* and **not bold**",
      "[not a link](example)",
      "![not an image](x.png)",
      "`not code`",
      "~~not struck~~ and ~one~",
      "back\\slash and C:\\Users\\me",
      "<u>not underline</u> and <div>",
      "a < b > c",
      "AT&T &amp; &copy; &#39;",
      "_leading and trailing_ but snake_case_name stays",
      "price: $5 | 10% off # not heading",
    ];

    for (const words of tricky) {
      const document: DocumentNode = createDocument([paragraph(text(words))]);
      expectRoundTrip(document);
    }
  });

  test("a bare address reads back as a link, as every viewer draws it", () => {
    expect(
      markdownToDocument(
        documentToMarkdown(
          createDocument([paragraph(text("See https://example.com now"))]),
        ),
      ),
    ).toEqual(
      createDocument([
        paragraph(
          text("See "),
          text("https://example.com", [link("https://example.com")]),
          text(" now"),
        ),
      ]),
    );
  });

  test("a line that would start a block reads back as words", () => {
    const starts: Array<string> = [
      "# Not a heading",
      "###### Not a heading either",
      "> not a quote",
      "- not a list",
      "+ not a list",
      "* not a list",
      "1. not a numbered list",
      "2) not one either",
      "---",
      "===",
      "    not code",
      "```not a fence",
    ];

    for (const line of starts) {
      const document: DocumentNode = createDocument([
        paragraph(text(line.trimStart())),
      ]);
      expectRoundTrip(document);
    }

    // After a hard break too.
    expectRoundTrip(
      createDocument([
        paragraph(
          text("first"),
          { type: DocumentNodeType.HardBreak },
          text("# second"),
        ),
      ]),
    );
  });

  test("a hard break is two spaces and a line break; trailing ones show nothing", () => {
    expect(
      markdownOf(
        paragraph(
          text("one"),
          { type: DocumentNodeType.HardBreak },
          text("two"),
          { type: DocumentNodeType.HardBreak },
        ),
      ),
    ).toBe("one  \ntwo");
  });

  test("a mention is @ and the person's name", () => {
    expect(
      markdownOf(
        paragraph(
          text("Thanks "),
          {
            type: DocumentNodeType.Mention,
            attrs: {
              id: "6f1e8f8e-2f1a-4e43-9c55-8d2f7c3c0a11",
              label: "Alice Smith",
            },
          },
          text("!"),
        ),
      ),
    ).toBe("Thanks @Alice Smith!");
  });

  test("an image keeps its address, alt text and title", () => {
    const document: DocumentNode = createDocument([
      paragraph({
        type: DocumentNodeType.Image,
        attrs: {
          src: "https://example.com/a.png#width=420",
          alt: "Disk [graph]",
          title: 'The "disk"',
        },
      }),
    ]);

    expect(documentToMarkdown(document)).toBe(
      '![Disk \\[graph\\]](https://example.com/a.png#width=420 "The \\"disk\\"")',
    );
    expectRoundTrip(document);
  });

  test("an address with spaces or brackets is written between < and >", () => {
    expect(
      markdownOf(paragraph(text("doc", [link("https://example.com/a b(1)")]))),
    ).toBe("[doc](<https://example.com/a b(1)>)");
  });

  test("a comment's highlight is never published", () => {
    expect(
      markdownOf(
        paragraph(
          text("The pool "),
          text("ran out", [
            { type: DocumentMarkType.Comment, attrs: { threadId: "t1" } },
          ]),
          text("."),
        ),
      ),
    ).toBe("The pool ran out.");
  });

  test("lists: bullets, numbers from where they start, checkboxes", () => {
    const item: (...content: Array<DocumentNode>) => DocumentNode = (
      ...content: Array<DocumentNode>
    ): DocumentNode => {
      return { type: DocumentNodeType.ListItem, content: content };
    };

    expect(
      markdownOf({
        type: DocumentNodeType.BulletList,
        content: [item(paragraph(text("one"))), item(paragraph(text("two")))],
      }),
    ).toBe("- one\n- two");

    expect(
      markdownOf({
        type: DocumentNodeType.OrderedList,
        attrs: { start: 9 },
        content: [item(paragraph(text("nine"))), item(paragraph(text("ten")))],
      }),
    ).toBe("9. nine\n10. ten");

    expect(
      markdownOf({
        type: DocumentNodeType.TaskList,
        content: [
          {
            type: DocumentNodeType.TaskItem,
            attrs: { checked: true },
            content: [paragraph(text("done"))],
          },
          {
            type: DocumentNodeType.TaskItem,
            attrs: { checked: false },
            content: [paragraph(text("todo"))],
          },
        ],
      }),
    ).toBe("- [x] done\n- [ ] todo");
  });

  test("nested lists stay tight under their item", () => {
    const document: DocumentNode = markdownToDocument(
      "- parent\n  - child\n    1. grandchild\n- sibling",
    );

    expect(documentToMarkdown(document)).toBe(
      "- parent\n  - child\n    1. grandchild\n- sibling",
    );
    expectRoundTrip(document);
  });

  test("a list item of two paragraphs keeps them apart", () => {
    expectRoundTrip(
      markdownToDocument("- first paragraph\n\n  second paragraph\n- next"),
    );
  });

  test("code blocks are fenced longer than any fence they hold", () => {
    expect(
      markdownOf({
        type: DocumentNodeType.CodeBlock,
        attrs: { language: "ts" },
        content: [text("const a: number = 1;")],
      }),
    ).toBe("```ts\nconst a: number = 1;\n```");

    const withFence: DocumentNode = createDocument([
      {
        type: DocumentNodeType.CodeBlock,
        attrs: { language: "md" },
        content: [text("```\ninner\n```")],
      },
    ]);

    expect(documentToMarkdown(withFence)).toBe("````md\n```\ninner\n```\n````");
    expectRoundTrip(withFence);
  });

  test("a quote quotes every line of its blocks", () => {
    const document: DocumentNode = markdownToDocument(
      "> We got lucky.\n>\n> - twice\n> - three times",
    );

    expect(documentToMarkdown(document)).toBe(
      "> We got lucky.\n>\n> - twice\n> - three times",
    );
    expectRoundTrip(document);
  });

  test("tables: a header row, the delimiter, pipes in cells escaped", () => {
    const document: DocumentNode = markdownToDocument(
      "| When | What |\n| --- | --- |\n| 09:12 | Disk a\\|b **full** |\n| 09:35 | Resolved |",
    );

    expect(documentToMarkdown(document)).toBe(
      "| When | What |\n| --- | --- |\n| 09:12 | Disk a\\|b **full** |\n| 09:35 | Resolved |",
    );
    expectRoundTrip(document);
  });

  test("a table whose rows are short of cells is filled out", () => {
    const cell: (value: string) => DocumentNode = (
      value: string,
    ): DocumentNode => {
      return {
        type: DocumentNodeType.TableCell,
        attrs: { colspan: 1, rowspan: 1 },
        content: [paragraph(text(value))],
      };
    };

    expect(
      markdownOf({
        type: DocumentNodeType.Table,
        content: [
          { type: DocumentNodeType.TableRow, content: [cell("a"), cell("b")] },
          { type: DocumentNodeType.TableRow, content: [cell("c")] },
        ],
      }),
    ).toBe("| a | b |\n| --- | --- |\n| c |  |");
  });

  test("a rule is ---", () => {
    expect(
      markdownOf(
        paragraph(text("a")),
        { type: DocumentNodeType.HorizontalRule },
        paragraph(text("b")),
      ),
    ).toBe("a\n\n---\n\nb");
  });

  test("a whole postmortem reads back as itself", () => {
    const markdown: string = [
      "## Summary",
      "",
      "The primary Postgres node ran out of disk space at **09:12 UTC**. Writes failed for *23 minutes*.",
      "",
      "## Timeline",
      "",
      "| Time | Event |",
      "| --- | --- |",
      "| 09:12 | Disk full |",
      "| 09:35 | Resolved |",
      "",
      "## Action items",
      "",
      "- [ ] Alert at 80% disk usage instead of 95%.",
      "- [x] Automate WAL archiving to object storage.",
      "",
      "> Where we got lucky: it was a Sunday.",
      "",
      "```sql",
      "SELECT pg_size_pretty(pg_database_size('app'));",
      "```",
    ].join("\n");

    expect(documentToMarkdown(markdownToDocument(markdown))).toBe(markdown);
  });
});

describe("escapeInlineText", () => {
  test("escapes what opens syntax, and only that", () => {
    expect(escapeInlineText("a*b`c[d]e~f\\g")).toBe("a\\*b\\`c\\[d]e\\~f\\\\g");
    expect(escapeInlineText("[a]", { isInLink: true })).toBe("\\[a\\]");
    expect(escapeInlineText("snake_case _edge_")).toBe("snake_case \\_edge\\_");
    expect(escapeInlineText("a < b <u>")).toBe("a < b \\<u>");
    expect(escapeInlineText("AT&T &amp;")).toBe("AT&T &amp;amp;");
  });
});

describe("escapeLineStart", () => {
  test("escapes a line that would start a block, and nothing else", () => {
    expect(escapeLineStart("# a")).toBe("\\# a");
    expect(escapeLineStart("#hashtag")).toBe("#hashtag");
    expect(escapeLineStart("> a")).toBe("\\> a");
    expect(escapeLineStart("- a")).toBe("\\- a");
    expect(escapeLineStart("-a")).toBe("-a");
    expect(escapeLineStart("12. a")).toBe("12\\. a");
    expect(escapeLineStart("2026. a year")).toBe("2026\\. a year");
    expect(escapeLineStart("1.5 seconds")).toBe("1.5 seconds");
    expect(escapeLineStart("    indented")).toBe("indented");
    expect(escapeLineStart("---")).toBe("\\---");
  });
});

describe("writeInlineCode", () => {
  test("fences code longer than its longest run of backticks", () => {
    expect(writeInlineCode("a")).toBe("`a`");
    expect(writeInlineCode("a`b")).toBe("``a`b``");
    expect(writeInlineCode("`edge`")).toBe("`` `edge` ``");
    expect(writeInlineCode(" padded ")).toBe("`  padded  `");
  });

  test("reads back as the same code", () => {
    for (const value of ["a`b", "`edge`", " padded ", "``", "x ` y"]) {
      expectRoundTrip(createDocument([paragraph(text(value, [code]))]));
    }
  });
});

describe("writeInline", () => {
  test("in a heading or a cell, a hard break is a space", () => {
    expect(
      writeInline(
        [text("a"), { type: DocumentNodeType.HardBreak }, text("b")],
        { isSingleLine: true },
      ),
    ).toBe("a b");
  });
});
