import {
  DocumentMarkType,
  DocumentNode,
  DocumentNodeType,
} from "../../../Utils/CollaborativeDocument/DocumentJson";
import {
  addMark,
  markdownToDocument,
  unescapeMarkedText,
} from "../../../Utils/CollaborativeDocument/MarkdownToDocument";
import { describe, expect, test } from "@jest/globals";

/*
 * Markdown written anywhere - the API, a template, OneUptime AI, the
 * postmortems written before the editor - becomes the document people edit
 * together (#12071). Each block and span is the editor node or mark that
 * draws it, and what a reader sees is kept.
 */

const blocks: (markdown: string) => Array<DocumentNode> = (
  markdown: string,
): Array<DocumentNode> => {
  return markdownToDocument(markdown).content || [];
};

const onlyBlock: (markdown: string) => DocumentNode = (
  markdown: string,
): DocumentNode => {
  const result: Array<DocumentNode> = blocks(markdown);
  expect(result).toHaveLength(1);
  return result[0]!;
};

describe("markdownToDocument", () => {
  test("nothing written is one empty paragraph, as the editor starts", () => {
    for (const empty of ["", "   ", "\n\n", null, undefined]) {
      expect(markdownToDocument(empty)).toEqual({
        type: DocumentNodeType.Doc,
        content: [{ type: DocumentNodeType.Paragraph, content: [] }],
      });
    }
  });

  test("a paragraph keeps its words, entities read as the characters they are", () => {
    expect(onlyBlock('Fish & chips < 5 > 3 "quoted" it\'s')).toEqual({
      type: DocumentNodeType.Paragraph,
      content: [
        {
          type: DocumentNodeType.Text,
          text: 'Fish & chips < 5 > 3 "quoted" it\'s',
        },
      ],
    });
  });

  test("a soft line break reads as a space, as every viewer draws it", () => {
    expect(onlyBlock("first line\nsecond line")).toEqual({
      type: DocumentNodeType.Paragraph,
      content: [
        { type: DocumentNodeType.Text, text: "first line second line" },
      ],
    });
  });

  test("a hard line break, by two spaces or a backslash, is a hard break", () => {
    for (const markdown of ["one  \ntwo", "one\\\ntwo"]) {
      expect(onlyBlock(markdown).content).toEqual([
        { type: DocumentNodeType.Text, text: "one" },
        { type: DocumentNodeType.HardBreak },
        { type: DocumentNodeType.Text, text: "two" },
      ]);
    }
  });

  test("headings keep their level, from one to six", () => {
    for (let level: number = 1; level <= 6; level++) {
      expect(onlyBlock(`${"#".repeat(level)} Root cause`)).toEqual({
        type: DocumentNodeType.Heading,
        attrs: { level: level },
        content: [{ type: DocumentNodeType.Text, text: "Root cause" }],
      });
    }

    // A setext heading is a heading too.
    expect(onlyBlock("Summary\n=======").attrs).toEqual({ level: 1 });
    expect(onlyBlock("Impact\n------").attrs).toEqual({ level: 2 });
  });

  test("bold, italic, strikethrough and code are marks on their text", () => {
    expect(
      onlyBlock("**bold** *italic* _also_ ~~gone~~ `code`").content,
    ).toEqual([
      {
        type: DocumentNodeType.Text,
        text: "bold",
        marks: [{ type: DocumentMarkType.Bold }],
      },
      { type: DocumentNodeType.Text, text: " " },
      {
        type: DocumentNodeType.Text,
        text: "italic",
        marks: [{ type: DocumentMarkType.Italic }],
      },
      { type: DocumentNodeType.Text, text: " " },
      {
        type: DocumentNodeType.Text,
        text: "also",
        marks: [{ type: DocumentMarkType.Italic }],
      },
      { type: DocumentNodeType.Text, text: " " },
      {
        type: DocumentNodeType.Text,
        text: "gone",
        marks: [{ type: DocumentMarkType.Strike }],
      },
      { type: DocumentNodeType.Text, text: " " },
      {
        type: DocumentNodeType.Text,
        text: "code",
        marks: [{ type: DocumentMarkType.Code }],
      },
    ]);
  });

  test("nested emphasis carries every mark, in one order", () => {
    expect(onlyBlock("***both*** and **bold _inside_**").content).toEqual([
      {
        type: DocumentNodeType.Text,
        text: "both",
        marks: [
          { type: DocumentMarkType.Bold },
          { type: DocumentMarkType.Italic },
        ],
      },
      { type: DocumentNodeType.Text, text: " and " },
      {
        type: DocumentNodeType.Text,
        text: "bold ",
        marks: [{ type: DocumentMarkType.Bold }],
      },
      {
        type: DocumentNodeType.Text,
        text: "inside",
        marks: [
          { type: DocumentMarkType.Bold },
          { type: DocumentMarkType.Italic },
        ],
      },
    ]);
  });

  test("inline code takes no other mark, as in the editor", () => {
    expect(onlyBlock("**`code`**").content).toEqual([
      {
        type: DocumentNodeType.Text,
        text: "code",
        marks: [{ type: DocumentMarkType.Code }],
      },
    ]);

    // Its characters are its own.
    expect(onlyBlock("`a < b && c`").content![0]!.text).toBe("a < b && c");
  });

  test("a link is a mark with where it goes and its title", () => {
    expect(
      onlyBlock('[the runbook](https://example.com/run "Runbook") now').content,
    ).toEqual([
      {
        type: DocumentNodeType.Text,
        text: "the runbook",
        marks: [
          {
            type: DocumentMarkType.Link,
            attrs: { href: "https://example.com/run", title: "Runbook" },
          },
        ],
      },
      { type: DocumentNodeType.Text, text: " now" },
    ]);

    // A bare address is a link too, as every viewer draws it.
    expect(onlyBlock("See https://example.com").content![1]).toEqual({
      type: DocumentNodeType.Text,
      text: "https://example.com",
      marks: [
        {
          type: DocumentMarkType.Link,
          attrs: { href: "https://example.com" },
        },
      ],
    });
  });

  test("an image keeps its address - its width too - its alt text and title", () => {
    expect(
      onlyBlock('![Disk graph](https://example.com/a.png#width=420 "Disk")')
        .content,
    ).toEqual([
      {
        type: DocumentNodeType.Image,
        attrs: {
          src: "https://example.com/a.png#width=420",
          alt: "Disk graph",
          title: "Disk",
        },
      },
    ]);
  });

  test("<u> is underline, and <br> a hard break; other HTML is its text", () => {
    expect(onlyBlock("an <u>underlined</u> word<br>next").content).toEqual([
      { type: DocumentNodeType.Text, text: "an " },
      {
        type: DocumentNodeType.Text,
        text: "underlined",
        marks: [{ type: DocumentMarkType.Underline }],
      },
      { type: DocumentNodeType.Text, text: " word" },
      { type: DocumentNodeType.HardBreak },
      { type: DocumentNodeType.Text, text: "next" },
    ]);

    expect(onlyBlock("<div>raw</div>")).toEqual({
      type: DocumentNodeType.Paragraph,
      content: [{ type: DocumentNodeType.Text, text: "<div>raw</div>" }],
    });
  });

  test("escaped characters are the characters", () => {
    expect(onlyBlock("\\*not bold\\* and \\# not a heading").content).toEqual([
      {
        type: DocumentNodeType.Text,
        text: "*not bold* and # not a heading",
      },
    ]);
  });

  test("bullet and numbered lists, with where a numbered list starts", () => {
    expect(onlyBlock("- one\n- two")).toEqual({
      type: DocumentNodeType.BulletList,
      content: [
        {
          type: DocumentNodeType.ListItem,
          content: [
            {
              type: DocumentNodeType.Paragraph,
              content: [{ type: DocumentNodeType.Text, text: "one" }],
            },
          ],
        },
        {
          type: DocumentNodeType.ListItem,
          content: [
            {
              type: DocumentNodeType.Paragraph,
              content: [{ type: DocumentNodeType.Text, text: "two" }],
            },
          ],
        },
      ],
    });

    const numbered: DocumentNode = onlyBlock("3. three\n4. four");
    expect(numbered.type).toBe(DocumentNodeType.OrderedList);
    expect(numbered.attrs).toEqual({ start: 3 });
    expect(numbered.content).toHaveLength(2);
  });

  test("a loose list reads as the same list", () => {
    expect(onlyBlock("- one\n\n- two")).toEqual(onlyBlock("- one\n- two"));
  });

  test("a nested list sits under its item's first paragraph", () => {
    const list: DocumentNode = onlyBlock("- parent\n  - child\n- sibling");
    const parent: DocumentNode = list.content![0]!;

    expect(
      parent.content!.map((node: DocumentNode): string => {
        return node.type;
      }),
    ).toEqual([DocumentNodeType.Paragraph, DocumentNodeType.BulletList]);
    expect(parent.content![1]!.content![0]!.content![0]!.content).toEqual([
      { type: DocumentNodeType.Text, text: "child" },
    ]);
  });

  test("a checklist is a task list, each item checked or not", () => {
    expect(onlyBlock("- [ ] Alert at 80%\n- [x] Rotate the key")).toEqual({
      type: DocumentNodeType.TaskList,
      content: [
        {
          type: DocumentNodeType.TaskItem,
          attrs: { checked: false },
          content: [
            {
              type: DocumentNodeType.Paragraph,
              content: [{ type: DocumentNodeType.Text, text: "Alert at 80%" }],
            },
          ],
        },
        {
          type: DocumentNodeType.TaskItem,
          attrs: { checked: true },
          content: [
            {
              type: DocumentNodeType.Paragraph,
              content: [
                { type: DocumentNodeType.Text, text: "Rotate the key" },
              ],
            },
          ],
        },
      ],
    });
  });

  test("a list mixing checkbox and plain items keeps the boxes as text", () => {
    const list: DocumentNode = onlyBlock("- [ ] todo\n- plain");

    expect(list.type).toBe(DocumentNodeType.BulletList);
    expect(list.content![0]!.content![0]!.content).toEqual([
      { type: DocumentNodeType.Text, text: "[ ] todo" },
    ]);
  });

  test("a list item that starts with a block other than a paragraph gets an empty one first", () => {
    const list: DocumentNode = onlyBlock("- ```\n  code\n  ```");
    const item: DocumentNode = list.content![0]!;

    expect(item.content![0]).toEqual({
      type: DocumentNodeType.Paragraph,
      content: [],
    });
    expect(item.content![1]!.type).toBe(DocumentNodeType.CodeBlock);
  });

  test("a code block keeps its code exactly and its language", () => {
    expect(onlyBlock("```sql\nSELECT * FROM t WHERE a < 2;\n```")).toEqual({
      type: DocumentNodeType.CodeBlock,
      attrs: { language: "sql" },
      content: [
        {
          type: DocumentNodeType.Text,
          text: "SELECT * FROM t WHERE a < 2;",
        },
      ],
    });

    expect(onlyBlock("```\n```")).toEqual({
      type: DocumentNodeType.CodeBlock,
      attrs: { language: null },
      content: [],
    });
  });

  test("a quote holds its blocks", () => {
    expect(onlyBlock("> We got lucky.\n>\n> - twice")).toEqual({
      type: DocumentNodeType.Blockquote,
      content: [
        {
          type: DocumentNodeType.Paragraph,
          content: [{ type: DocumentNodeType.Text, text: "We got lucky." }],
        },
        {
          type: DocumentNodeType.BulletList,
          content: [
            {
              type: DocumentNodeType.ListItem,
              content: [
                {
                  type: DocumentNodeType.Paragraph,
                  content: [{ type: DocumentNodeType.Text, text: "twice" }],
                },
              ],
            },
          ],
        },
      ],
    });
  });

  test("a table's first row is its header, each cell a paragraph", () => {
    const table: DocumentNode = onlyBlock(
      "| When | What |\n| --- | --- |\n| 09:12 | **Disk** full |",
    );

    expect(table.type).toBe(DocumentNodeType.Table);
    expect(table.content).toHaveLength(2);
    expect(table.content![0]!.content![0]).toEqual({
      type: DocumentNodeType.TableHeader,
      attrs: { colspan: 1, rowspan: 1 },
      content: [
        {
          type: DocumentNodeType.Paragraph,
          content: [{ type: DocumentNodeType.Text, text: "When" }],
        },
      ],
    });
    expect(table.content![1]!.content![1]).toEqual({
      type: DocumentNodeType.TableCell,
      attrs: { colspan: 1, rowspan: 1 },
      content: [
        {
          type: DocumentNodeType.Paragraph,
          content: [
            {
              type: DocumentNodeType.Text,
              text: "Disk",
              marks: [{ type: DocumentMarkType.Bold }],
            },
            { type: DocumentNodeType.Text, text: " full" },
          ],
        },
      ],
    });
  });

  test("a rule is a horizontal rule", () => {
    expect(
      blocks("one\n\n---\n\ntwo").map((node: DocumentNode): string => {
        return node.type;
      }),
    ).toEqual([
      DocumentNodeType.Paragraph,
      DocumentNodeType.HorizontalRule,
      DocumentNodeType.Paragraph,
    ]);
  });

  test("Windows line endings read as the same document", () => {
    expect(markdownToDocument("# A\r\n\r\n- b\r\n- c")).toEqual(
      markdownToDocument("# A\n\n- b\n- c"),
    );
  });

  test("a postmortem as people write it", () => {
    const document: DocumentNode = markdownToDocument(
      [
        "## Summary",
        "",
        "The primary Postgres node ran out of disk space at 09:12 UTC.",
        "",
        "## Action items",
        "",
        "1. Alert at 80% disk usage instead of 95%.",
        "2. Automate WAL archiving to object storage.",
      ].join("\n"),
    );

    expect(
      (document.content || []).map((node: DocumentNode): string => {
        return node.type;
      }),
    ).toEqual([
      DocumentNodeType.Heading,
      DocumentNodeType.Paragraph,
      DocumentNodeType.Heading,
      DocumentNodeType.OrderedList,
    ]);
  });
});

describe("unescapeMarkedText", () => {
  test("turns marked's escapes back into characters, leaving other entities", () => {
    expect(
      unescapeMarkedText("a &amp; b &lt; c &gt; d &quot;e&quot; &#39;f&#39;"),
    ).toBe("a & b < c > d \"e\" 'f'");
    expect(unescapeMarkedText("&copy; & &amp")).toBe("&copy; & &amp");
    expect(unescapeMarkedText("plain")).toBe("plain");
  });
});

describe("addMark", () => {
  test("adds a mark once, outermost first", () => {
    expect(
      addMark([{ type: DocumentMarkType.Italic }], {
        type: DocumentMarkType.Bold,
      }),
    ).toEqual([
      { type: DocumentMarkType.Bold },
      { type: DocumentMarkType.Italic },
    ]);

    expect(
      addMark([{ type: DocumentMarkType.Bold }], {
        type: DocumentMarkType.Bold,
      }),
    ).toEqual([{ type: DocumentMarkType.Bold }]);
  });
});
