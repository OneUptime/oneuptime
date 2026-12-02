import { JSONObject, JSONValue } from "../../Types/JSON";

/*
 * A COLLABORATIVE DOCUMENT, AS PLAIN DATA (#12071).
 *
 * A postmortem that people write together is a rich-text document: the
 * editor in the browser (TipTap, which is ProseMirror) holds it as a tree of
 * nodes, and Yjs keeps that tree in step between everyone editing it. This is
 * that tree as plain JSON - ProseMirror's own JSON shape, with the node and
 * mark names the editor's extensions use - so the server, which runs no
 * editor, can read it and write it: turn it into the postmortem's Markdown
 * (DocumentToMarkdown), build it from Markdown written anywhere else
 * (MarkdownToDocument), and move it in and out of the shared Yjs state
 * (DocumentYjs).
 *
 * Only what the postmortem editor offers is here. A name the editor does not
 * know is never written by these converters; one read from a newer editor's
 * state is kept as its text where it has any.
 */

export interface DocumentMark {
  type: string;
  attrs?: JSONObject | undefined;
}

export interface DocumentNode {
  type: string;
  attrs?: JSONObject | undefined;
  content?: Array<DocumentNode> | undefined;
  text?: string | undefined;
  marks?: Array<DocumentMark> | undefined;
}

// The editor's node names (TipTap's StarterKit, lists, tables, image, mention).
export enum DocumentNodeType {
  Doc = "doc",
  Paragraph = "paragraph",
  Text = "text",
  Heading = "heading",
  Blockquote = "blockquote",
  BulletList = "bulletList",
  OrderedList = "orderedList",
  ListItem = "listItem",
  TaskList = "taskList",
  TaskItem = "taskItem",
  CodeBlock = "codeBlock",
  HorizontalRule = "horizontalRule",
  HardBreak = "hardBreak",
  Image = "image",
  Table = "table",
  TableRow = "tableRow",
  TableHeader = "tableHeader",
  TableCell = "tableCell",
  Mention = "mention",
}

// The editor's mark names. A comment's highlight is never published.
export enum DocumentMarkType {
  Bold = "bold",
  Italic = "italic",
  Strike = "strike",
  Code = "code",
  Link = "link",
  Underline = "underline",
  Comment = "comment",
}

/*
 * The name of the shared type the editor binds to in the Yjs document
 * (TipTap Collaboration's `field`). Server and browser must agree on it.
 */
export const COLLABORATIVE_DOCUMENT_FIELD: string = "default";

// The heading levels the editor offers.
export const MIN_HEADING_LEVEL: number = 1;
export const MAX_HEADING_LEVEL: number = 6;

export const createDocument: (content: Array<DocumentNode>) => DocumentNode = (
  content: Array<DocumentNode>,
): DocumentNode => {
  return {
    type: DocumentNodeType.Doc,
    content:
      content.length > 0
        ? content
        : [{ type: DocumentNodeType.Paragraph, content: [] }],
  };
};

export const createTextNode: (
  text: string,
  marks?: Array<DocumentMark> | undefined,
) => DocumentNode = (
  text: string,
  marks?: Array<DocumentMark> | undefined,
): DocumentNode => {
  const node: DocumentNode = { type: DocumentNodeType.Text, text: text };

  if (marks && marks.length > 0) {
    node.marks = marks;
  }

  return node;
};

export const getStringAttribute: (
  node: DocumentNode | DocumentMark,
  name: string,
) => string | null = (
  node: DocumentNode | DocumentMark,
  name: string,
): string | null => {
  const value: JSONValue | undefined = node.attrs?.[name];

  if (typeof value === "string") {
    return value;
  }

  if (typeof value === "number") {
    return String(value);
  }

  return null;
};

export const getNumberAttribute: (
  node: DocumentNode | DocumentMark,
  name: string,
) => number | null = (
  node: DocumentNode | DocumentMark,
  name: string,
): number | null => {
  const value: JSONValue | undefined = node.attrs?.[name];

  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }

  if (typeof value === "string" && value.trim() !== "") {
    const parsed: number = Number(value);
    return Number.isFinite(parsed) ? parsed : null;
  }

  return null;
};

export const getBooleanAttribute: (
  node: DocumentNode | DocumentMark,
  name: string,
) => boolean = (node: DocumentNode | DocumentMark, name: string): boolean => {
  const value: JSONValue | undefined = node.attrs?.[name];
  return value === true || value === "true";
};

// Every node under (and including) the one given, depth first, in document order.
export const walkDocument: (
  node: DocumentNode,
  visit: (node: DocumentNode, parent: DocumentNode | null) => void,
) => void = (
  node: DocumentNode,
  visit: (node: DocumentNode, parent: DocumentNode | null) => void,
): void => {
  const stack: Array<{ node: DocumentNode; parent: DocumentNode | null }> = [
    { node: node, parent: null },
  ];

  while (stack.length > 0) {
    const entry: { node: DocumentNode; parent: DocumentNode | null } =
      stack.pop()!;

    visit(entry.node, entry.parent);

    const children: Array<DocumentNode> = entry.node.content || [];

    for (let index: number = children.length - 1; index >= 0; index--) {
      stack.push({ node: children[index]!, parent: entry.node });
    }
  }
};

/*
 * The document's words as plain text: blocks on lines of their own, a
 * mention as "@Name", an image as its alt text. For a comment's quote, a
 * search, a preview - never for what is published (DocumentToMarkdown).
 */
export const getDocumentPlainText: (node: DocumentNode) => string = (
  node: DocumentNode,
): string => {
  const lines: Array<string> = [];
  let line: string = "";

  const finishLine: () => void = (): void => {
    if (line.trim() !== "") {
      lines.push(line.trim());
    }
    line = "";
  };

  const read: (current: DocumentNode) => void = (
    current: DocumentNode,
  ): void => {
    switch (current.type) {
      case DocumentNodeType.Text:
        line += current.text || "";
        return;
      case DocumentNodeType.HardBreak:
        finishLine();
        return;
      case DocumentNodeType.Mention: {
        const label: string =
          getStringAttribute(current, "label") ||
          getStringAttribute(current, "id") ||
          "";
        line += label ? `@${label}` : "";
        return;
      }
      case DocumentNodeType.Image:
        line += getStringAttribute(current, "alt") || "";
        return;
      default:
        break;
    }

    const isBlock: boolean =
      current.type !== DocumentNodeType.Doc &&
      current.type !== DocumentNodeType.Text;

    for (const child of current.content || []) {
      read(child);
    }

    if (isBlock) {
      finishLine();
    }
  };

  read(node);
  finishLine();

  return lines.join("\n");
};

// Whether the document holds anything a reader would see.
export const isDocumentEmpty: (node: DocumentNode) => boolean = (
  node: DocumentNode,
): boolean => {
  let hasContent: boolean = false;

  walkDocument(node, (current: DocumentNode): void => {
    if (hasContent) {
      return;
    }

    if (
      (current.type === DocumentNodeType.Text &&
        (current.text || "").trim() !== "") ||
      current.type === DocumentNodeType.Image ||
      current.type === DocumentNodeType.Mention ||
      current.type === DocumentNodeType.HorizontalRule ||
      current.type === DocumentNodeType.Table
    ) {
      hasContent = true;
    }
  });

  return !hasContent;
};
