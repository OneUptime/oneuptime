import {
  DocumentMark,
  DocumentMarkType,
  DocumentNode,
  DocumentNodeType,
  getBooleanAttribute,
  getNumberAttribute,
  getStringAttribute,
  MAX_HEADING_LEVEL,
  MIN_HEADING_LEVEL,
} from "./DocumentJson";
import { markdownTableCell } from "../Markdown/MarkdownTableCell";

/*
 * A COLLABORATIVE DOCUMENT AS ITS MARKDOWN (#12071).
 *
 * The postmortem people write together is published, notified, read by
 * OneUptime AI and the API as Markdown (Incident.postmortemNote). This writes
 * the document as that Markdown: CommonMark with GitHub's tables, checklists
 * and strikethrough, which every place that draws a postmortem reads (the
 * Dashboard, the status page, emails, Slack and Microsoft Teams).
 *
 * The words read back exactly as they were typed: anything in them that
 * Markdown would read as syntax - a "*", a "[", a "#" or "1." starting a
 * line, a "<" starting a tag - is escaped, and emphasis is written so that
 * it opens and closes where the marks do (white space moved outside the
 * markers, the mark that runs longest opened first).
 *
 * Never written: a comment's highlight (a postmortem's comments are not
 * published), and anything else the Markdown has no way to say.
 */

// The marks Markdown can say, as they are written.
const PUBLISHED_MARKS: Array<string> = [
  DocumentMarkType.Link,
  DocumentMarkType.Bold,
  DocumentMarkType.Italic,
  DocumentMarkType.Strike,
  DocumentMarkType.Underline,
  DocumentMarkType.Code,
];

const isSameMark: (a: DocumentMark, b: DocumentMark) => boolean = (
  a: DocumentMark,
  b: DocumentMark,
): boolean => {
  if (a.type !== b.type) {
    return false;
  }

  if (a.type !== DocumentMarkType.Link) {
    return true;
  }

  return (
    getStringAttribute(a, "href") === getStringAttribute(b, "href") &&
    (getStringAttribute(a, "title") || "") ===
      (getStringAttribute(b, "title") || "")
  );
};

const hasMark: (marks: Array<DocumentMark>, mark: DocumentMark) => boolean = (
  marks: Array<DocumentMark>,
  mark: DocumentMark,
): boolean => {
  return marks.some((candidate: DocumentMark): boolean => {
    return isSameMark(candidate, mark);
  });
};

const publishedMarks: (node: DocumentNode) => Array<DocumentMark> = (
  node: DocumentNode,
): Array<DocumentMark> => {
  const marks: Array<DocumentMark> = (node.marks || []).filter(
    (mark: DocumentMark): boolean => {
      if (!PUBLISHED_MARKS.includes(mark.type)) {
        return false;
      }

      // A link with nowhere to go is its words.
      return (
        mark.type !== DocumentMarkType.Link ||
        Boolean(getStringAttribute(mark, "href"))
      );
    },
  );

  // Inline code takes no other mark, as in the editor.
  if (
    marks.some((mark: DocumentMark): boolean => {
      return mark.type === DocumentMarkType.Code;
    })
  ) {
    return [{ type: DocumentMarkType.Code }];
  }

  return marks;
};

const isAsciiAlphanumeric: (character: string | undefined) => boolean = (
  character: string | undefined,
): boolean => {
  if (!character) {
    return false;
  }

  const code: number = character.charCodeAt(0);

  return (
    (code >= 48 && code <= 57) ||
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122) ||
    code > 127
  );
};

const isEntityStart: (text: string, index: number) => boolean = (
  text: string,
  index: number,
): boolean => {
  // "&amp;", "&#39;", "&#x27;": up to 32 letters, digits or "#", then ";".
  for (let offset: number = 1; offset <= 33; offset++) {
    const character: string | undefined = text[index + offset];

    if (character === undefined) {
      return false;
    }

    if (character === ";") {
      return offset > 1;
    }

    if (!(isAsciiAlphanumeric(character) || character === "#")) {
      return false;
    }
  }

  return false;
};

const isTagStart: (character: string | undefined) => boolean = (
  character: string | undefined,
): boolean => {
  if (!character) {
    return false;
  }

  const code: number = character.charCodeAt(0);

  return (
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122) ||
    character === "/" ||
    character === "!" ||
    character === "?"
  );
};

export interface InlineTextEscapeOptions {
  // Whether the text is inside a link's words, where "]" ends them.
  isInLink: boolean;
}

// Characters Markdown reads as syntax anywhere in a line, escaped.
export const escapeInlineText: (
  text: string,
  options?: InlineTextEscapeOptions,
) => string = (text: string, options?: InlineTextEscapeOptions): string => {
  let escaped: string = "";

  for (let index: number = 0; index < text.length; index++) {
    const character: string = text[index]!;

    switch (character) {
      case "\\":
      case "*":
      case "`":
      case "[":
      case "~":
        escaped += `\\${character}`;
        break;
      case "]":
        escaped += options?.isInLink ? "\\]" : "]";
        break;
      case "_":
        // Inside a word, "_" opens and closes nothing (snake_case).
        escaped +=
          isAsciiAlphanumeric(text[index - 1]) &&
          isAsciiAlphanumeric(text[index + 1])
            ? "_"
            : "\\_";
        break;
      case "<":
        escaped += isTagStart(text[index + 1]) ? "\\<" : "<";
        break;
      case "&":
        escaped += isEntityStart(text, index) ? "&amp;" : "&";
        break;
      default:
        escaped += character;
    }
  }

  return escaped;
};

const isAllSameCharacter: (
  text: string,
  characters: Array<string>,
) => boolean = (text: string, characters: Array<string>): boolean => {
  const trimmed: string = text.trim();

  if (!trimmed) {
    return false;
  }

  for (const character of trimmed) {
    if (!characters.includes(character) && character !== " ") {
      return false;
    }
  }

  return true;
};

/*
 * What a line that starts with this escaped text would otherwise be read
 * as - a heading, a quote, a list item, a rule or a setext underline - is
 * escaped at its start. The text given is escaped already.
 */
export const escapeLineStart: (escapedText: string) => string = (
  escapedText: string,
): string => {
  const text: string = escapedText.replace(/^[ \t]+/, "");

  if (!text) {
    return text;
  }

  const first: string = text[0]!;
  const second: string | undefined = text[1];

  if (first === "#") {
    let level: number = 0;

    while (text[level] === "#") {
      level++;
    }

    const after: string | undefined = text[level];

    if (
      level <= 6 &&
      (after === undefined || after === " " || after === "\t")
    ) {
      return `\\${text}`;
    }

    return text;
  }

  if (first === ">") {
    return `\\${text}`;
  }

  if (
    (first === "-" || first === "+") &&
    (second === undefined || second === " " || second === "\t")
  ) {
    return `\\${text}`;
  }

  if (isAllSameCharacter(text, ["-"]) || isAllSameCharacter(text, ["="])) {
    return `\\${text}`;
  }

  // "1. " or "1) " would start a numbered list.
  let digits: number = 0;

  while (digits < text.length && digits < 10) {
    const code: number = text.charCodeAt(digits);

    if (code < 48 || code > 57) {
      break;
    }

    digits++;
  }

  if (digits > 0 && digits < 10) {
    const marker: string | undefined = text[digits];
    const after: string | undefined = text[digits + 1];

    if (
      (marker === "." || marker === ")") &&
      (after === undefined || after === " " || after === "\t")
    ) {
      return `${text.slice(0, digits)}\\${text.slice(digits)}`;
    }
  }

  return text;
};

// Inline code, fenced by more backticks than it holds in a row.
export const writeInlineCode: (text: string) => string = (
  text: string,
): string => {
  let longestRun: number = 0;
  let run: number = 0;

  for (const character of text) {
    if (character === "`") {
      run++;
      longestRun = Math.max(longestRun, run);
    } else {
      run = 0;
    }
  }

  const fence: string = "`".repeat(longestRun + 1);

  /*
   * A space is taken off each side of code that starts and ends with one,
   * and a backtick at either end would run into the fence: both get a
   * space each side.
   */
  const needsPadding: boolean =
    text.startsWith("`") ||
    text.endsWith("`") ||
    (text.length > 1 &&
      text.startsWith(" ") &&
      text.endsWith(" ") &&
      text.trim() !== "");

  return needsPadding ? `${fence} ${text} ${fence}` : `${fence}${text}${fence}`;
};

const writeDestination: (url: string) => string = (url: string): string => {
  const needsBrackets: boolean =
    url === "" ||
    url.includes(" ") ||
    url.includes("(") ||
    url.includes(")") ||
    url.includes("<") ||
    url.includes(">");

  if (needsBrackets) {
    return `<${url.replace(/[<>]/g, (character: string): string => {
      return character === "<" ? "%3C" : "%3E";
    })}>`;
  }

  return url;
};

const writeTitle: (title: string | null) => string = (
  title: string | null,
): string => {
  if (!title) {
    return "";
  }

  return ` "${title.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
};

const openingMarker: (mark: DocumentMark) => string = (
  mark: DocumentMark,
): string => {
  switch (mark.type) {
    case DocumentMarkType.Link:
      return "[";
    case DocumentMarkType.Bold:
      return "**";
    case DocumentMarkType.Italic:
      return "*";
    case DocumentMarkType.Strike:
      return "~~";
    case DocumentMarkType.Underline:
      return "<u>";
    default:
      return "";
  }
};

const closingMarker: (mark: DocumentMark) => string = (
  mark: DocumentMark,
): string => {
  switch (mark.type) {
    case DocumentMarkType.Link:
      return `](${writeDestination(getStringAttribute(mark, "href") || "")}${writeTitle(
        getStringAttribute(mark, "title"),
      )})`;
    case DocumentMarkType.Bold:
      return "**";
    case DocumentMarkType.Italic:
      return "*";
    case DocumentMarkType.Strike:
      return "~~";
    case DocumentMarkType.Underline:
      return "</u>";
    default:
      return "";
  }
};

const leadingWhitespaceLength: (text: string) => number = (
  text: string,
): number => {
  let index: number = 0;

  while (index < text.length && (text[index] === " " || text[index] === "\t")) {
    index++;
  }

  return index;
};

const trailingWhitespaceLength: (text: string) => number = (
  text: string,
): number => {
  let index: number = text.length;

  while (index > 0 && (text[index - 1] === " " || text[index - 1] === "\t")) {
    index--;
  }

  return text.length - index;
};

export interface InlineWriteOptions {
  // A heading or a table cell: a hard break is a space.
  isSingleLine: boolean;
}

/*
 * A block's inline content - text with its marks, hard breaks, mentions and
 * images - as one Markdown span.
 */
export const writeInline: (
  content: Array<DocumentNode>,
  options?: InlineWriteOptions,
) => string = (
  content: Array<DocumentNode>,
  options?: InlineWriteOptions,
): string => {
  const isSingleLine: boolean = Boolean(options?.isSingleLine);

  // Trailing hard breaks show nothing.
  const nodes: Array<DocumentNode> = [...content];

  while (
    nodes.length > 0 &&
    nodes[nodes.length - 1]!.type === DocumentNodeType.HardBreak
  ) {
    nodes.pop();
  }

  const nodeMarks: Array<Array<DocumentMark>> = nodes.map(
    (node: DocumentNode): Array<DocumentMark> => {
      if (node.type !== DocumentNodeType.Text) {
        return [];
      }

      // White space alone is never emphasised: it is written as it is.
      if ((node.text || "").trim() === "") {
        return [];
      }

      return publishedMarks(node);
    },
  );

  // How many nodes in a row, from this one, carry the mark.
  const runLength: (mark: DocumentMark, from: number) => number = (
    mark: DocumentMark,
    from: number,
  ): number => {
    let index: number = from;

    while (index < nodes.length && hasMark(nodeMarks[index]!, mark)) {
      index++;
    }

    return index - from;
  };

  let written: string = "";
  let lineStart: number = 0;
  const active: Array<DocumentMark> = [];
  let pendingWhitespace: string = "";

  const isAtLineStart: () => boolean = (): boolean => {
    return written.length === lineStart;
  };

  const flushWhitespace: () => void = (): void => {
    if (pendingWhitespace) {
      written += isAtLineStart() ? "" : pendingWhitespace;
      pendingWhitespace = "";
    }
  };

  const closeTo: (keep: number) => void = (keep: number): void => {
    while (active.length > keep) {
      written += closingMarker(active.pop()!);
    }
  };

  const writeText: (text: string, isInLink: boolean) => void = (
    text: string,
    isInLink: boolean,
  ): void => {
    let escaped: string = escapeInlineText(text, { isInLink: isInLink });

    if (isAtLineStart()) {
      escaped = escapeLineStart(escaped);
    }

    written += escaped;
  };

  for (let index: number = 0; index < nodes.length; index++) {
    const node: DocumentNode = nodes[index]!;
    const marks: Array<DocumentMark> = nodeMarks[index]!;

    // The longest run of marks already open that this node keeps.
    let keep: number = 0;

    while (keep < active.length && hasMark(marks, active[keep]!)) {
      keep++;
    }

    if (keep < active.length) {
      closeTo(keep);
    }

    flushWhitespace();

    if (node.type === DocumentNodeType.HardBreak) {
      closeTo(0);

      if (isSingleLine) {
        written += " ";
      } else {
        written += "  \n";
        lineStart = written.length;
      }

      continue;
    }

    if (node.type === DocumentNodeType.Mention) {
      closeTo(0);
      const label: string =
        getStringAttribute(node, "label") ||
        getStringAttribute(node, "id") ||
        "";
      written += `@${escapeInlineText(label)}`;
      continue;
    }

    if (node.type === DocumentNodeType.Image) {
      closeTo(0);
      const alt: string = getStringAttribute(node, "alt") || "";
      written += `![${escapeInlineText(alt, { isInLink: true })}](${writeDestination(
        getStringAttribute(node, "src") || "",
      )}${writeTitle(getStringAttribute(node, "title"))})`;
      continue;
    }

    if (node.type !== DocumentNodeType.Text) {
      // An inline node Markdown has no word for: its own text, if any.
      closeTo(0);
      writeText(
        (node.content || [])
          .map((child: DocumentNode): string => {
            return child.text || "";
          })
          .join(""),
        false,
      );
      continue;
    }

    let text: string = node.text || "";

    if (!isSingleLine && text.indexOf("\n") !== -1) {
      // Text never holds a line break the editor typed; a stray one is a space.
      text = text.replace(/\n/g, " ");
    } else if (isSingleLine) {
      text = text.replace(/\n/g, " ");
    }

    const isCode: boolean = marks.some((mark: DocumentMark): boolean => {
      return mark.type === DocumentMarkType.Code;
    });

    if (isCode) {
      closeTo(0);
      written += writeInlineCode(text);
      continue;
    }

    const toOpen: Array<DocumentMark> = marks
      .filter((mark: DocumentMark): boolean => {
        return !hasMark(active, mark);
      })
      .sort((a: DocumentMark, b: DocumentMark): number => {
        // The mark that runs longest is opened first, around the others.
        const byRun: number = runLength(b, index) - runLength(a, index);

        if (byRun !== 0) {
          return byRun;
        }

        return (
          PUBLISHED_MARKS.indexOf(a.type) - PUBLISHED_MARKS.indexOf(b.type)
        );
      });

    const isInLink: boolean = marks.some((mark: DocumentMark): boolean => {
      return mark.type === DocumentMarkType.Link;
    });

    if (marks.length > 0) {
      // Emphasis opens and closes next to a word, never next to a space.
      const lead: number = leadingWhitespaceLength(text);
      const trail: number = trailingWhitespaceLength(text);
      const core: string = text.slice(lead, text.length - trail);

      if (toOpen.length > 0 && lead > 0) {
        written += isAtLineStart() ? "" : text.slice(0, lead);
      } else if (lead > 0) {
        written += text.slice(0, lead);
      }

      for (const mark of toOpen) {
        written += openingMarker(mark);
        active.push(mark);
      }

      writeText(core, isInLink);
      pendingWhitespace = text.slice(text.length - trail);
      continue;
    }

    writeText(text, false);
  }

  closeTo(0);
  // White space after the last word is not shown.
  pendingWhitespace = "";

  return written.replace(/[ \t]+$/g, "");
};

interface BlockWriteContext {
  // Whether this block is inside a table cell, where only one line is read.
  isInTableCell: boolean;
}

const indentLines: (text: string, indent: string) => string = (
  text: string,
  indent: string,
): string => {
  return text
    .split("\n")
    .map((line: string, index: number): string => {
      if (index === 0 || line === "") {
        return line;
      }

      return `${indent}${line}`;
    })
    .join("\n");
};

const isListNode: (node: DocumentNode | undefined) => boolean = (
  node: DocumentNode | undefined,
): boolean => {
  return (
    node !== undefined &&
    (node.type === DocumentNodeType.BulletList ||
      node.type === DocumentNodeType.OrderedList ||
      node.type === DocumentNodeType.TaskList)
  );
};

// A list item's blocks: a nested list sits right under its line.
const writeItemBlocks: (blocks: Array<DocumentNode>) => string = (
  blocks: Array<DocumentNode>,
): string => {
  let written: string = "";
  let previous: DocumentNode | undefined = undefined;

  for (const block of blocks) {
    const text: string = writeBlock(block, { isInTableCell: false });

    if (text === "" && block.type === DocumentNodeType.Paragraph) {
      continue;
    }

    if (written !== "") {
      const isTight: boolean =
        previous?.type === DocumentNodeType.Paragraph &&
        (isListNode(block) || block.type === DocumentNodeType.CodeBlock);
      written += isTight ? "\n" : "\n\n";
    }

    written += text;
    previous = block;
  }

  return written;
};

const writeList: (list: DocumentNode) => string = (
  list: DocumentNode,
): string => {
  const items: Array<DocumentNode> = list.content || [];
  const start: number =
    list.type === DocumentNodeType.OrderedList
      ? Math.max(0, Math.floor(getNumberAttribute(list, "start") ?? 1))
      : 1;

  return items
    .map((item: DocumentNode, index: number): string => {
      let marker: string = "-";

      if (list.type === DocumentNodeType.OrderedList) {
        marker = `${start + index}.`;
      }

      const body: string = writeItemBlocks(item.content || []);

      if (list.type === DocumentNodeType.TaskList) {
        const box: string = getBooleanAttribute(item, "checked")
          ? "[x]"
          : "[ ]";
        return `- ${box}${body ? ` ${indentLines(body, "  ")}` : ""}`;
      }

      const indent: string = " ".repeat(marker.length + 1);

      return body ? `${marker} ${indentLines(body, indent)}` : marker;
    })
    .join("\n");
};

const writeCodeBlock: (node: DocumentNode) => string = (
  node: DocumentNode,
): string => {
  const code: string = (node.content || [])
    .map((child: DocumentNode): string => {
      return child.text || "";
    })
    .join("");

  // A fence longer than any run of backticks starting a line of the code.
  let longestFence: number = 0;

  for (const line of code.split("\n")) {
    const trimmed: string = line.trimStart();
    let run: number = 0;

    while (trimmed[run] === "`") {
      run++;
    }

    longestFence = Math.max(longestFence, run);
  }

  const fence: string = "`".repeat(Math.max(3, longestFence + 1));
  const language: string = (getStringAttribute(node, "language") || "")
    .replace(/[`\s]/g, "")
    .trim();

  return `${fence}${language}\n${code}${code ? "\n" : ""}${fence}`;
};

const writeCell: (cell: DocumentNode) => string = (
  cell: DocumentNode,
): string => {
  const parts: Array<string> = (cell.content || [])
    .map((block: DocumentNode): string => {
      return writeBlock(block, { isInTableCell: true });
    })
    .filter((part: string): boolean => {
      return part.trim() !== "";
    });

  return markdownTableCell(parts.join(" ")).trim();
};

const writeTable: (table: DocumentNode) => string = (
  table: DocumentNode,
): string => {
  const rows: Array<Array<string>> = (table.content || []).map(
    (row: DocumentNode): Array<string> => {
      return (row.content || []).map(writeCell);
    },
  );

  if (rows.length === 0) {
    return "";
  }

  const columns: number = Math.max(
    1,
    ...rows.map((row: Array<string>): number => {
      return row.length;
    }),
  );

  const writeRow: (row: Array<string>) => string = (
    row: Array<string>,
  ): string => {
    const cells: Array<string> = [];

    for (let index: number = 0; index < columns; index++) {
      cells.push(row[index] || "");
    }

    return `| ${cells.join(" | ")} |`;
  };

  const delimiter: string = `| ${Array.from({ length: columns }, (): string => {
    return "---";
  }).join(" | ")} |`;

  return [writeRow(rows[0]!), delimiter, ...rows.slice(1).map(writeRow)].join(
    "\n",
  );
};

const writeBlock: (node: DocumentNode, context: BlockWriteContext) => string = (
  node: DocumentNode,
  context: BlockWriteContext,
): string => {
  switch (node.type) {
    case DocumentNodeType.Paragraph:
      return writeInline(node.content || [], {
        isSingleLine: context.isInTableCell,
      });
    case DocumentNodeType.Heading: {
      const level: number = Math.min(
        MAX_HEADING_LEVEL,
        Math.max(
          MIN_HEADING_LEVEL,
          Math.floor(getNumberAttribute(node, "level") ?? 1),
        ),
      );
      const text: string = writeInline(node.content || [], {
        isSingleLine: true,
      });

      if (context.isInTableCell) {
        return text;
      }

      return text ? `${"#".repeat(level)} ${text}` : "";
    }
    case DocumentNodeType.Blockquote: {
      const inner: string = writeBlocks(node.content || []);

      return inner
        .split("\n")
        .map((line: string): string => {
          return line ? `> ${line}` : ">";
        })
        .join("\n");
    }
    case DocumentNodeType.BulletList:
    case DocumentNodeType.OrderedList:
    case DocumentNodeType.TaskList:
      return writeList(node);
    case DocumentNodeType.CodeBlock:
      return writeCodeBlock(node);
    case DocumentNodeType.HorizontalRule:
      return "---";
    case DocumentNodeType.Table:
      return writeTable(node);
    case DocumentNodeType.Image:
    case DocumentNodeType.Mention:
    case DocumentNodeType.Text:
    case DocumentNodeType.HardBreak:
      return writeInline([node], { isSingleLine: context.isInTableCell });
    default:
      // A block Markdown has no word for: its blocks, or its words.
      if ((node.content || []).some(isBlockLike)) {
        return writeBlocks(node.content || []);
      }

      return writeInline(node.content || [], {
        isSingleLine: context.isInTableCell,
      });
  }
};

const INLINE_TYPES: Array<string> = [
  DocumentNodeType.Text,
  DocumentNodeType.HardBreak,
  DocumentNodeType.Mention,
  DocumentNodeType.Image,
];

const isBlockLike: (node: DocumentNode) => boolean = (
  node: DocumentNode,
): boolean => {
  return !INLINE_TYPES.includes(node.type);
};

const writeBlocks: (blocks: Array<DocumentNode>) => string = (
  blocks: Array<DocumentNode>,
): string => {
  return blocks
    .map((block: DocumentNode): string => {
      return writeBlock(block, { isInTableCell: false });
    })
    .filter((text: string): boolean => {
      return text.trim() !== "";
    })
    .join("\n\n");
};

// The document as the postmortem's Markdown.
export const documentToMarkdown: (document: DocumentNode) => string = (
  document: DocumentNode,
): string => {
  const blocks: Array<DocumentNode> =
    document.type === DocumentNodeType.Doc
      ? document.content || []
      : [document];

  return writeBlocks(blocks).trim();
};
