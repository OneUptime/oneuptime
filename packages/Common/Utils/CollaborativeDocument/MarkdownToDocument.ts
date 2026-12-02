import {
  createDocument,
  createTextNode,
  DocumentMark,
  DocumentMarkType,
  DocumentNode,
  DocumentNodeType,
  MAX_HEADING_LEVEL,
  MIN_HEADING_LEVEL,
} from "./DocumentJson";
import { JSONObject } from "../../Types/JSON";
import { Lexer, Token, Tokens } from "marked";

/*
 * MARKDOWN INTO A COLLABORATIVE DOCUMENT (#12071).
 *
 * A postmortem's Markdown is written in many places besides its editor: the
 * API, MCP, Terraform, a template, OneUptime AI's draft, the postmortems
 * written before the editor existed. Each becomes the shared document people
 * edit together by this: Markdown is read by marked's GFM lexer - the reader
 * the Markdown tests here already compare against - and each block and span
 * becomes the editor node or mark that draws it.
 *
 * What a reader would see is kept, not the Markdown's spelling:
 *
 *   - A line break inside a paragraph that is no hard break ("a\nb") reads
 *     as a space wherever the postmortem is shown, so it is a space here.
 *   - A list that mixes checkbox items with plain ones becomes a plain list
 *     whose checkbox items keep "[ ] " or "[x] " in their text: the editor's
 *     checklists hold checkbox items only.
 *   - Raw HTML is kept as its text (OneUptime draws none but <u>, which is
 *     underline).
 *   - Inline code takes no other mark, as in the editor.
 *
 * Nothing here runs a regular expression over the text: marked reads it.
 */

// marked writes the text of inline tokens with these characters escaped.
const HTML_ENTITIES: Record<string, string> = {
  "&amp;": "&",
  "&lt;": "<",
  "&gt;": ">",
  "&quot;": '"',
  "&#39;": "'",
};

export const unescapeMarkedText: (text: string) => string = (
  text: string,
): string => {
  if (text.indexOf("&") === -1) {
    return text;
  }

  let result: string = "";
  let index: number = 0;

  while (index < text.length) {
    const ampersand: number = text.indexOf("&", index);

    if (ampersand === -1) {
      result += text.slice(index);
      break;
    }

    result += text.slice(index, ampersand);

    let replaced: boolean = false;

    for (const entity of Object.keys(HTML_ENTITIES)) {
      if (text.startsWith(entity, ampersand)) {
        result += HTML_ENTITIES[entity];
        index = ampersand + entity.length;
        replaced = true;
        break;
      }
    }

    if (!replaced) {
      result += "&";
      index = ampersand + 1;
    }
  }

  return result;
};

// The order marks are kept in: the outermost first, as they are written.
const MARK_ORDER: Array<string> = [
  DocumentMarkType.Link,
  DocumentMarkType.Bold,
  DocumentMarkType.Italic,
  DocumentMarkType.Strike,
  DocumentMarkType.Underline,
  DocumentMarkType.Code,
];

const markRank: (mark: DocumentMark) => number = (
  mark: DocumentMark,
): number => {
  const rank: number = MARK_ORDER.indexOf(mark.type);
  return rank === -1 ? MARK_ORDER.length : rank;
};

const isSameMark: (a: DocumentMark, b: DocumentMark) => boolean = (
  a: DocumentMark,
  b: DocumentMark,
): boolean => {
  return (
    a.type === b.type && JSON.stringify(a.attrs) === JSON.stringify(b.attrs)
  );
};

const isSameMarkSet: (
  a: Array<DocumentMark> | undefined,
  b: Array<DocumentMark> | undefined,
) => boolean = (
  a: Array<DocumentMark> | undefined,
  b: Array<DocumentMark> | undefined,
): boolean => {
  const first: Array<DocumentMark> = a || [];
  const second: Array<DocumentMark> = b || [];

  return (
    first.length === second.length &&
    first.every((mark: DocumentMark, index: number): boolean => {
      return isSameMark(mark, second[index]!);
    })
  );
};

// A mark added to a set: once, in order, and code takes no other mark.
export const addMark: (
  marks: Array<DocumentMark>,
  mark: DocumentMark,
) => Array<DocumentMark> = (
  marks: Array<DocumentMark>,
  mark: DocumentMark,
): Array<DocumentMark> => {
  if (
    marks.some((existing: DocumentMark): boolean => {
      return existing.type === mark.type;
    })
  ) {
    return marks;
  }

  return [...marks, mark].sort((a: DocumentMark, b: DocumentMark): number => {
    return markRank(a) - markRank(b);
  });
};

const withCodeAlone: (marks: Array<DocumentMark>) => Array<DocumentMark> = (
  marks: Array<DocumentMark>,
): Array<DocumentMark> => {
  return marks.some((mark: DocumentMark): boolean => {
    return mark.type === DocumentMarkType.Code;
  })
    ? [{ type: DocumentMarkType.Code }]
    : marks;
};

// Text nodes next to each other with the same marks, as one.
const joinTextNodes: (nodes: Array<DocumentNode>) => Array<DocumentNode> = (
  nodes: Array<DocumentNode>,
): Array<DocumentNode> => {
  const joined: Array<DocumentNode> = [];

  for (const node of nodes) {
    if (node.type === DocumentNodeType.Text && !node.text) {
      continue;
    }

    const previous: DocumentNode | undefined = joined[joined.length - 1];

    if (
      previous &&
      previous.type === DocumentNodeType.Text &&
      node.type === DocumentNodeType.Text &&
      isSameMarkSet(previous.marks, node.marks)
    ) {
      joined[joined.length - 1] = {
        ...previous,
        text: `${previous.text || ""}${node.text || ""}`,
      };
      continue;
    }

    joined.push(node);
  }

  return joined;
};

/*
 * A soft line break reads as a space wherever Markdown is drawn, so it is
 * one here. Runs of white space around it become that one space.
 */
const softBreaksAsSpaces: (text: string) => string = (text: string): string => {
  if (text.indexOf("\n") === -1) {
    return text;
  }

  return text
    .split("\n")
    .map((part: string, index: number, parts: Array<string>): string => {
      let trimmed: string = part;

      if (index > 0) {
        trimmed = trimmed.trimStart();
      }

      if (index < parts.length - 1) {
        trimmed = trimmed.trimEnd();
      }

      return trimmed;
    })
    .join(" ");
};

const UNDERLINE_OPEN_TAGS: Array<string> = ["<u>"];
const UNDERLINE_CLOSE_TAGS: Array<string> = ["</u>"];
const LINE_BREAK_TAGS: Array<string> = ["<br>", "<br/>", "<br />"];

class InlineReader {
  private extraMarks: Array<DocumentMark> = [];

  public read(
    tokens: Array<Token> | undefined,
    marks: Array<DocumentMark>,
  ): Array<DocumentNode> {
    const nodes: Array<DocumentNode> = [];

    for (const token of tokens || []) {
      nodes.push(...this.readToken(token, marks));
    }

    return nodes;
  }

  private currentMarks(marks: Array<DocumentMark>): Array<DocumentMark> {
    let result: Array<DocumentMark> = marks;

    for (const mark of this.extraMarks) {
      result = addMark(result, mark);
    }

    return withCodeAlone(result);
  }

  private text(text: string, marks: Array<DocumentMark>): DocumentNode {
    return createTextNode(text, this.currentMarks(marks));
  }

  private readToken(
    token: Token,
    marks: Array<DocumentMark>,
  ): Array<DocumentNode> {
    switch (token.type) {
      case "text": {
        const textToken: Tokens.Text = token as Tokens.Text;

        if (textToken.tokens && textToken.tokens.length > 0) {
          return this.read(textToken.tokens, marks);
        }

        return [
          this.text(
            softBreaksAsSpaces(unescapeMarkedText(textToken.text || "")),
            marks,
          ),
        ];
      }
      case "escape":
        return [
          this.text(unescapeMarkedText((token as Tokens.Escape).text), marks),
        ];
      case "strong":
        return this.read(
          (token as Tokens.Strong).tokens,
          addMark(marks, { type: DocumentMarkType.Bold }),
        );
      case "em":
        return this.read(
          (token as Tokens.Em).tokens,
          addMark(marks, { type: DocumentMarkType.Italic }),
        );
      case "del":
        return this.read(
          (token as Tokens.Del).tokens,
          addMark(marks, { type: DocumentMarkType.Strike }),
        );
      case "codespan":
        return [
          createTextNode(
            softBreaksAsSpaces(
              unescapeMarkedText((token as Tokens.Codespan).text),
            ),
            [{ type: DocumentMarkType.Code }],
          ),
        ];
      case "br":
        return [{ type: DocumentNodeType.HardBreak }];
      case "link": {
        const link: Tokens.Link = token as Tokens.Link;
        // An autolink's address and every title come with "&" written "&amp;".
        const attrs: JSONObject = {
          href: unescapeMarkedText(link.href || ""),
        };

        if (link.title) {
          attrs["title"] = unescapeMarkedText(link.title);
        }

        return this.read(
          link.tokens,
          addMark(marks, { type: DocumentMarkType.Link, attrs: attrs }),
        );
      }
      case "image": {
        const image: Tokens.Image = token as Tokens.Image;
        const attrs: JSONObject = {
          src: unescapeMarkedText(image.href || ""),
          alt: unescapeMarkedText(image.text || ""),
        };

        if (image.title) {
          attrs["title"] = unescapeMarkedText(image.title);
        }

        return [{ type: DocumentNodeType.Image, attrs: attrs }];
      }
      case "html": {
        const raw: string = (token as Tokens.HTML).raw || "";
        const tag: string = raw.trim().toLowerCase();

        if (UNDERLINE_OPEN_TAGS.includes(tag)) {
          this.extraMarks = [
            ...this.extraMarks,
            { type: DocumentMarkType.Underline },
          ];
          return [];
        }

        if (UNDERLINE_CLOSE_TAGS.includes(tag)) {
          this.extraMarks = this.extraMarks.filter(
            (mark: DocumentMark): boolean => {
              return mark.type !== DocumentMarkType.Underline;
            },
          );
          return [];
        }

        if (LINE_BREAK_TAGS.includes(tag)) {
          return [{ type: DocumentNodeType.HardBreak }];
        }

        return [this.text(raw, marks)];
      }
      default: {
        const raw: string = (token as { raw?: string }).raw || "";
        return raw ? [this.text(raw, marks)] : [];
      }
    }
  }
}

const readInline: (tokens: Array<Token> | undefined) => Array<DocumentNode> = (
  tokens: Array<Token> | undefined,
): Array<DocumentNode> => {
  const reader: InlineReader = new InlineReader();
  return joinTextNodes(reader.read(tokens, []));
};

const paragraph: (content: Array<DocumentNode>) => DocumentNode = (
  content: Array<DocumentNode>,
): DocumentNode => {
  return { type: DocumentNodeType.Paragraph, content: content };
};

const textParagraph: (text: string) => DocumentNode = (
  text: string,
): DocumentNode => {
  return paragraph(text ? [createTextNode(text)] : []);
};

// A list item's (or a cell's, or a quote's) blocks start with a paragraph.
const startingWithParagraph: (
  blocks: Array<DocumentNode>,
) => Array<DocumentNode> = (
  blocks: Array<DocumentNode>,
): Array<DocumentNode> => {
  if (blocks.length > 0 && blocks[0]!.type === DocumentNodeType.Paragraph) {
    return blocks;
  }

  return [paragraph([]), ...blocks];
};

const atLeastOneBlock: (blocks: Array<DocumentNode>) => Array<DocumentNode> = (
  blocks: Array<DocumentNode>,
): Array<DocumentNode> => {
  return blocks.length > 0 ? blocks : [paragraph([])];
};

const readListItem: (item: Tokens.ListItem) => Array<DocumentNode> = (
  item: Tokens.ListItem,
): Array<DocumentNode> => {
  return startingWithParagraph(readBlocks(item.tokens));
};

/*
 * The text marked kept of a checkbox item, with its box written back in
 * front, for a list that mixes them with plain items.
 */
const withCheckboxText: (
  blocks: Array<DocumentNode>,
  isChecked: boolean,
) => Array<DocumentNode> = (
  blocks: Array<DocumentNode>,
  isChecked: boolean,
): Array<DocumentNode> => {
  const first: DocumentNode = blocks[0]!;
  const box: DocumentNode = createTextNode(isChecked ? "[x] " : "[ ] ");

  return [
    {
      ...first,
      content: joinTextNodes([box, ...(first.content || [])]),
    },
    ...blocks.slice(1),
  ];
};

const readList: (list: Tokens.List) => DocumentNode = (
  list: Tokens.List,
): DocumentNode => {
  const items: Array<Tokens.ListItem> = list.items || [];
  const isChecklist: boolean =
    items.length > 0 &&
    items.every((item: Tokens.ListItem): boolean => {
      return Boolean(item.task);
    });

  if (isChecklist) {
    return {
      type: DocumentNodeType.TaskList,
      content: items.map((item: Tokens.ListItem): DocumentNode => {
        return {
          type: DocumentNodeType.TaskItem,
          attrs: { checked: Boolean(item.checked) },
          content: readListItem(item),
        };
      }),
    };
  }

  const content: Array<DocumentNode> = items.map(
    (item: Tokens.ListItem): DocumentNode => {
      const blocks: Array<DocumentNode> = readListItem(item);

      return {
        type: DocumentNodeType.ListItem,
        content: item.task
          ? withCheckboxText(blocks, Boolean(item.checked))
          : blocks,
      };
    },
  );

  if (list.ordered) {
    const start: number =
      typeof list.start === "number" && Number.isFinite(list.start)
        ? list.start
        : 1;

    return {
      type: DocumentNodeType.OrderedList,
      attrs: { start: start },
      content: content,
    };
  }

  return { type: DocumentNodeType.BulletList, content: content };
};

const readTableCell: (
  cell: Tokens.TableCell,
  type: DocumentNodeType,
) => DocumentNode = (
  cell: Tokens.TableCell,
  type: DocumentNodeType,
): DocumentNode => {
  return {
    type: type,
    attrs: { colspan: 1, rowspan: 1 },
    content: [paragraph(readInline(cell.tokens))],
  };
};

const readTable: (table: Tokens.Table) => DocumentNode = (
  table: Tokens.Table,
): DocumentNode => {
  const rows: Array<DocumentNode> = [
    {
      type: DocumentNodeType.TableRow,
      content: table.header.map((cell: Tokens.TableCell): DocumentNode => {
        return readTableCell(cell, DocumentNodeType.TableHeader);
      }),
    },
  ];

  for (const row of table.rows) {
    rows.push({
      type: DocumentNodeType.TableRow,
      content: row.map((cell: Tokens.TableCell): DocumentNode => {
        return readTableCell(cell, DocumentNodeType.TableCell);
      }),
    });
  }

  return { type: DocumentNodeType.Table, content: rows };
};

const readBlock: (token: Token) => Array<DocumentNode> = (
  token: Token,
): Array<DocumentNode> => {
  switch (token.type) {
    case "space":
    case "def":
      return [];
    case "paragraph":
      return [paragraph(readInline((token as Tokens.Paragraph).tokens))];
    case "text": {
      // A tight list item's text: a paragraph of its spans.
      const text: Tokens.Text = token as Tokens.Text;
      return [
        paragraph(
          text.tokens && text.tokens.length > 0
            ? readInline(text.tokens)
            : readInline([
                { type: "text", raw: text.raw, text: text.text } as Token,
              ]),
        ),
      ];
    }
    case "heading": {
      const heading: Tokens.Heading = token as Tokens.Heading;
      const level: number = Math.min(
        MAX_HEADING_LEVEL,
        Math.max(MIN_HEADING_LEVEL, heading.depth || 1),
      );

      return [
        {
          type: DocumentNodeType.Heading,
          attrs: { level: level },
          content: readInline(heading.tokens),
        },
      ];
    }
    case "code": {
      const code: Tokens.Code = token as Tokens.Code;
      const language: string = (code.lang || "").trim().split(/\s/)[0] || "";

      return [
        {
          type: DocumentNodeType.CodeBlock,
          attrs: { language: language || null },
          content: code.text ? [createTextNode(code.text)] : [],
        },
      ];
    }
    case "blockquote":
      return [
        {
          type: DocumentNodeType.Blockquote,
          content: atLeastOneBlock(
            readBlocks((token as Tokens.Blockquote).tokens),
          ),
        },
      ];
    case "list":
      return [readList(token as Tokens.List)];
    case "table":
      return [readTable(token as Tokens.Table)];
    case "hr":
      return [{ type: DocumentNodeType.HorizontalRule }];
    case "html": {
      const html: string = ((token as Tokens.HTML).text || "").trim();
      return html ? [textParagraph(html)] : [];
    }
    default: {
      const raw: string = ((token as { raw?: string }).raw || "").trim();
      return raw ? [textParagraph(raw)] : [];
    }
  }
};

const readBlocks: (tokens: Array<Token> | undefined) => Array<DocumentNode> = (
  tokens: Array<Token> | undefined,
): Array<DocumentNode> => {
  const blocks: Array<DocumentNode> = [];

  for (const token of tokens || []) {
    blocks.push(...readBlock(token));
  }

  return blocks;
};

// The Markdown as the document the postmortem editor edits.
export const markdownToDocument: (
  markdown: string | null | undefined,
) => DocumentNode = (markdown: string | null | undefined): DocumentNode => {
  const text: string = String(markdown ?? "").replace(/\r\n?/g, "\n");

  if (text.trim() === "") {
    return createDocument([]);
  }

  const tokens: Array<Token> = Lexer.lex(text, { gfm: true, breaks: false });

  return createDocument(readBlocks(tokens));
};
