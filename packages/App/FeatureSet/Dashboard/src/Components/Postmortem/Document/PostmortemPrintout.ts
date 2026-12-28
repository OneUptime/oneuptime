import {
  DocumentMark,
  DocumentMarkType,
  DocumentNode,
  DocumentNodeType,
  getBooleanAttribute,
  getNumberAttribute,
  getStringAttribute,
  isDocumentEmpty,
} from "Common/Utils/CollaborativeDocument/DocumentJson";
import { parseMarkdownImageSize } from "Common/Utils/Markdown/MarkdownImageSize";

/*
 * AN INCIDENT'S POSTMORTEM ON PAPER, OR AS A PDF (#13585).
 *
 * What the browser prints while a postmortem's page is open - from its ⋯
 * (Print or Save as PDF) or the browser's own Print - in place of the page:
 * the postmortem alone, the incident's name and the facts it was written
 * from over what it says. The print dialog saves it as a PDF too, drawn by
 * the browser in the page's own fonts, so it reads in every language and
 * script the postmortem is written in, its words kept as words.
 *
 * Built from the document as plain data (DocumentJson), the one its Markdown
 * is written from, with the DOM's own calls and never from HTML: nothing in
 * it is read as markup. A comment's highlight is not printed, nor a link or
 * a picture whose address is not the web's or the page's own.
 */

export const POSTMORTEM_PRINTOUT_CLASS_NAME: string = "postmortem-printout";
// On <html> while a printout is in the page: nothing else goes on the paper.
export const POSTMORTEM_PRINTING_CLASS_NAME: string = "postmortem-printing";
export const POSTMORTEM_PRINTOUT_TEST_ID: string = "postmortem-printout";

export interface PostmortemPrintoutFact {
  id: string;
  // Its name and its value, in the reader's words.
  label: string;
  value: string;
  // A colour of its own - the severity's - as a dot before its value.
  color?: string | undefined;
}

export interface PostmortemPrintout {
  // Over the title, small: "Postmortem · INC-42".
  eyebrow: string;
  // The incident's title.
  title: string;
  facts: Array<PostmortemPrintoutFact>;
  document: DocumentNode;
  // Said in place of a postmortem with nothing in it.
  emptyText: string;
  // The page's title while it prints: the PDF's name, and the header the browser puts on each sheet.
  documentTitle: string;
}

// What a printed link may point at. Any other address (javascript:, data:) prints as its words.
const LINK_SCHEMES: Array<string> = ["http", "https", "mailto", "tel"];

// What a printed picture may be read from: the web, or the page's own server.
const IMAGE_SCHEMES: Array<string> = ["http", "https"];

const URL_SCHEME_PATTERN: RegExp = /^([a-z][a-z0-9+.-]*):/i;

/*
 * An address as it may be printed: as written, when it is the web's, a mail
 * or phone link where one is allowed, or a path on the page's own server;
 * null otherwise. Read as browsers read it, without the spaces and control
 * characters they leave out, which could hide its scheme ("java\tscript:").
 */
export const getPrintableUrl: (
  url: string | null | undefined,
  schemes: Array<string>,
) => string | null = (
  url: string | null | undefined,
  schemes: Array<string>,
): string | null => {
  const written: string = (url || "").trim();

  if (!written) {
    return null;
  }

  const read: string = Array.from(written)
    .filter((character: string): boolean => {
      const code: number = character.charCodeAt(0);
      return code > 0x20 && code !== 0x7f;
    })
    .join("");
  const scheme: RegExpExecArray | null = URL_SCHEME_PATTERN.exec(read);

  if (scheme && !schemes.includes(scheme[1]!.toLowerCase())) {
    return null;
  }

  return written;
};

function create<K extends keyof HTMLElementTagNameMap>(
  page: Document,
  tag: K,
  className?: string | undefined,
  text?: string | undefined,
): HTMLElementTagNameMap[K] {
  const element: HTMLElementTagNameMap[K] = page.createElement(tag);

  if (className) {
    element.className = className;
  }

  if (text !== undefined) {
    element.textContent = text;
  }

  return element;
}

// The marks drawn around a run of text, outermost first; a link goes round them all.
const MARK_TAGS: Array<{ type: string; tag: keyof HTMLElementTagNameMap }> = [
  { type: DocumentMarkType.Bold, tag: "strong" },
  { type: DocumentMarkType.Italic, tag: "em" },
  { type: DocumentMarkType.Underline, tag: "u" },
  { type: DocumentMarkType.Strike, tag: "s" },
  { type: DocumentMarkType.Code, tag: "code" },
];

const INLINE_TYPES: Array<string> = [
  DocumentNodeType.Text,
  DocumentNodeType.Mention,
  DocumentNodeType.HardBreak,
  DocumentNodeType.Image,
];

const hasMarkOf: (marks: Array<DocumentMark>, type: string) => boolean = (
  marks: Array<DocumentMark>,
  type: string,
): boolean => {
  return marks.some((mark: DocumentMark): boolean => {
    return mark.type === type;
  });
};

const renderText: (node: DocumentNode, page: Document) => Node = (
  node: DocumentNode,
  page: Document,
): Node => {
  const marks: Array<DocumentMark> = node.marks || [];
  // Text never holds a line break the editor typed; a stray one is a space.
  let drawn: Node = page.createTextNode((node.text || "").replace(/\n/g, " "));

  for (let index: number = MARK_TAGS.length - 1; index >= 0; index--) {
    const markTag: { type: string; tag: keyof HTMLElementTagNameMap } =
      MARK_TAGS[index]!;

    if (hasMarkOf(marks, markTag.type)) {
      const wrapper: HTMLElement = create(page, markTag.tag);
      wrapper.append(drawn);
      drawn = wrapper;
    }
  }

  const link: DocumentMark | undefined = marks.find(
    (mark: DocumentMark): boolean => {
      return mark.type === DocumentMarkType.Link;
    },
  );
  const href: string | null = link
    ? getPrintableUrl(getStringAttribute(link, "href"), LINK_SCHEMES)
    : null;

  if (href) {
    const anchor: HTMLAnchorElement = create(page, "a");
    anchor.setAttribute("href", href);
    anchor.append(drawn);
    drawn = anchor;
  }

  return drawn;
};

/*
 * Where a picture is printed from, as the editor draws it (SizedImage): its
 * address without the width OneUptime's Markdown keeps in it, or null for
 * one that is not printed.
 */
const getPictureOf: (node: DocumentNode) => {
  src: string | null;
  width: number | null;
} = (node: DocumentNode): { src: string | null; width: number | null } => {
  const size: { url: string; width: number | null } = parseMarkdownImageSize(
    getStringAttribute(node, "src"),
  );

  return {
    src: getPrintableUrl(size.url, IMAGE_SCHEMES),
    width: size.width,
  };
};

/*
 * The pictures a printout draws, by address, each once: to fetch before it
 * prints, a picture still on its way being printed as nothing.
 */
export const getPrintedPictures: (document: DocumentNode) => Array<string> = (
  document: DocumentNode,
): Array<string> => {
  const addresses: Array<string> = [];

  const visit: (node: DocumentNode) => void = (node: DocumentNode): void => {
    if (node.type === DocumentNodeType.Image) {
      const src: string | null = getPictureOf(node).src;

      if (src && !addresses.includes(src)) {
        addresses.push(src);
      }
    }

    for (const child of node.content || []) {
      visit(child);
    }
  };

  visit(document);
  return addresses;
};

const renderImage: (node: DocumentNode, page: Document) => Node = (
  node: DocumentNode,
  page: Document,
): Node => {
  const alt: string = getStringAttribute(node, "alt") || "";
  const size: { src: string | null; width: number | null } = getPictureOf(node);
  const src: string | null = size.src;

  if (!src) {
    return page.createTextNode(alt);
  }

  const image: HTMLImageElement = create(page, "img");
  image.setAttribute("src", src);
  image.setAttribute("alt", alt);

  const title: string | null = getStringAttribute(node, "title");

  if (title) {
    image.setAttribute("title", title);
  }

  if (size.width) {
    image.setAttribute("width", String(size.width));
  }

  return image;
};

const renderInline: (
  content: Array<DocumentNode>,
  page: Document,
) => DocumentFragment = (
  content: Array<DocumentNode>,
  page: Document,
): DocumentFragment => {
  const fragment: DocumentFragment = page.createDocumentFragment();

  for (const node of content) {
    switch (node.type) {
      case DocumentNodeType.Text:
        fragment.append(renderText(node, page));
        break;
      case DocumentNodeType.HardBreak:
        fragment.append(create(page, "br"));
        break;
      case DocumentNodeType.Mention: {
        const label: string =
          getStringAttribute(node, "label") ||
          getStringAttribute(node, "id") ||
          "";
        fragment.append(
          create(page, "span", "postmortem-printout-mention", `@${label}`),
        );
        break;
      }
      case DocumentNodeType.Image:
        fragment.append(renderImage(node, page));
        break;
      default:
        // An inline node of a newer editor: its words, if it has any.
        fragment.append(renderInline(node.content || [], page));
        break;
    }
  }

  return fragment;
};

// A block of words, with a line's height when it has none: an empty line the writer left.
const renderWords: (
  tag: "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6",
  content: Array<DocumentNode>,
  page: Document,
) => HTMLElement = (
  tag: "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6",
  content: Array<DocumentNode>,
  page: Document,
): HTMLElement => {
  const element: HTMLElement = create(page, tag);
  element.append(renderInline(content, page));

  if (!element.hasChildNodes()) {
    element.append(create(page, "br"));
  }

  return element;
};

const renderBlocks: (
  content: Array<DocumentNode>,
  page: Document,
) => DocumentFragment = (
  content: Array<DocumentNode>,
  page: Document,
): DocumentFragment => {
  const fragment: DocumentFragment = page.createDocumentFragment();

  for (const node of content) {
    fragment.append(renderBlock(node, page));
  }

  return fragment;
};

const renderListItems: (
  list: HTMLElement,
  items: Array<DocumentNode>,
  page: Document,
) => HTMLElement = (
  list: HTMLElement,
  items: Array<DocumentNode>,
  page: Document,
): HTMLElement => {
  for (const item of items) {
    const element: HTMLLIElement = create(page, "li");
    element.append(renderBlocks(item.content || [], page));
    list.append(element);
  }

  return list;
};

const renderTaskList: (list: DocumentNode, page: Document) => HTMLElement = (
  list: DocumentNode,
  page: Document,
): HTMLElement => {
  const element: HTMLUListElement = create(
    page,
    "ul",
    "postmortem-printout-tasks",
  );

  for (const item of list.content || []) {
    const isDone: boolean = getBooleanAttribute(item, "checked");
    const task: HTMLLIElement = create(page, "li", "postmortem-printout-task");
    task.setAttribute("data-checked", String(isDone));

    // A box, ticked when the task is done.
    const box: HTMLSpanElement = create(
      page,
      "span",
      "postmortem-printout-box",
      isDone ? "✓" : "",
    );
    box.setAttribute("aria-hidden", "true");

    const words: HTMLDivElement = create(page, "div");
    words.append(renderBlocks(item.content || [], page));

    task.append(box, words);
    element.append(task);
  }

  return element;
};

const renderCell: (cell: DocumentNode, page: Document) => HTMLElement = (
  cell: DocumentNode,
  page: Document,
): HTMLElement => {
  const element: HTMLTableCellElement = create(
    page,
    cell.type === DocumentNodeType.TableHeader ? "th" : "td",
  );

  for (const span of ["colspan", "rowspan"]) {
    const count: number | null = getNumberAttribute(cell, span);

    if (count && count > 1) {
      element.setAttribute(span, String(Math.floor(count)));
    }
  }

  element.append(renderBlocks(cell.content || [], page));
  return element;
};

/*
 * A table, its first row a heading that each sheet it runs onto repeats
 * when all its cells are headings, as the editor draws them.
 */
const renderTable: (table: DocumentNode, page: Document) => HTMLElement = (
  table: DocumentNode,
  page: Document,
): HTMLElement => {
  const element: HTMLTableElement = create(page, "table");
  const rows: Array<DocumentNode> = table.content || [];
  const firstCells: Array<DocumentNode> = rows[0]?.content || [];
  const isHeadingRow: boolean =
    firstCells.length > 0 &&
    firstCells.every((cell: DocumentNode): boolean => {
      return cell.type === DocumentNodeType.TableHeader;
    });

  const renderRow: (row: DocumentNode) => HTMLElement = (
    row: DocumentNode,
  ): HTMLElement => {
    const element: HTMLTableRowElement = create(page, "tr");

    for (const cell of row.content || []) {
      element.append(renderCell(cell, page));
    }

    return element;
  };

  if (isHeadingRow) {
    const head: HTMLTableSectionElement = create(page, "thead");
    head.append(renderRow(rows[0]!));
    element.append(head);
  }

  const body: HTMLTableSectionElement = create(page, "tbody");

  for (const row of isHeadingRow ? rows.slice(1) : rows) {
    body.append(renderRow(row));
  }

  element.append(body);
  return element;
};

const renderBlock: (node: DocumentNode, page: Document) => Node = (
  node: DocumentNode,
  page: Document,
): Node => {
  switch (node.type) {
    case DocumentNodeType.Paragraph:
      return renderWords("p", node.content || [], page);
    case DocumentNodeType.Heading: {
      const level: number = Math.min(
        6,
        Math.max(1, Math.floor(getNumberAttribute(node, "level") ?? 1)),
      );
      return renderWords(
        `h${level}` as "h1" | "h2" | "h3" | "h4" | "h5" | "h6",
        node.content || [],
        page,
      );
    }
    case DocumentNodeType.Blockquote: {
      const quote: HTMLQuoteElement = create(page, "blockquote");
      quote.append(renderBlocks(node.content || [], page));
      return quote;
    }
    case DocumentNodeType.BulletList:
      return renderListItems(create(page, "ul"), node.content || [], page);
    case DocumentNodeType.OrderedList: {
      const list: HTMLOListElement = create(page, "ol");
      const start: number | null = getNumberAttribute(node, "start");

      if (start !== null && Math.floor(start) !== 1) {
        list.setAttribute("start", String(Math.max(0, Math.floor(start))));
      }

      return renderListItems(list, node.content || [], page);
    }
    case DocumentNodeType.TaskList:
      return renderTaskList(node, page);
    case DocumentNodeType.CodeBlock: {
      const pre: HTMLPreElement = create(page, "pre");
      pre.append(
        create(
          page,
          "code",
          undefined,
          (node.content || [])
            .map((child: DocumentNode): string => {
              return child.text || "";
            })
            .join(""),
        ),
      );
      return pre;
    }
    case DocumentNodeType.HorizontalRule:
      return create(page, "hr");
    case DocumentNodeType.Table:
      return renderTable(node, page);
    default:
      break;
  }

  // Words or a picture where a block belongs: a paragraph of them.
  if (INLINE_TYPES.includes(node.type)) {
    return renderWords("p", [node], page);
  }

  // A block of a newer editor: what it holds, as words or as blocks.
  const content: Array<DocumentNode> = node.content || [];
  const isWords: boolean = content.every((child: DocumentNode): boolean => {
    return INLINE_TYPES.includes(child.type);
  });

  if (isWords) {
    return content.length > 0
      ? renderWords("p", content, page)
      : page.createDocumentFragment();
  }

  const block: HTMLDivElement = create(page, "div");
  block.append(renderBlocks(content, page));
  return block;
};

// The postmortem's document, as it is printed.
export const renderDocumentForPrint: (
  document: DocumentNode,
  page: Document,
) => DocumentFragment = (
  document: DocumentNode,
  page: Document,
): DocumentFragment => {
  return renderBlocks(document.content || [], page);
};

/*
 * The printout: over the postmortem, the incident's name and the facts it
 * was written from, as its card shows them; those not known yet are left
 * out rather than printed blank.
 */
export const buildPostmortemPrintout: (
  printout: PostmortemPrintout,
  page: Document,
) => HTMLElement = (
  printout: PostmortemPrintout,
  page: Document,
): HTMLElement => {
  const root: HTMLElement = create(
    page,
    "article",
    POSTMORTEM_PRINTOUT_CLASS_NAME,
  );
  root.setAttribute("data-testid", POSTMORTEM_PRINTOUT_TEST_ID);

  const header: HTMLElement = create(page, "header");
  header.append(
    create(page, "p", "postmortem-printout-eyebrow", printout.eyebrow),
    create(page, "h1", "postmortem-printout-title", printout.title),
  );

  const facts: Array<PostmortemPrintoutFact> = printout.facts.filter(
    (fact: PostmortemPrintoutFact): boolean => {
      return fact.value.trim() !== "";
    },
  );

  if (facts.length > 0) {
    const list: HTMLDListElement = create(
      page,
      "dl",
      "postmortem-printout-facts",
    );

    for (const fact of facts) {
      const item: HTMLDivElement = create(page, "div");
      item.setAttribute("data-fact", fact.id);

      const value: HTMLElement = create(page, "dd");

      if (fact.color) {
        const dot: HTMLSpanElement = create(
          page,
          "span",
          "postmortem-printout-dot",
        );
        dot.setAttribute("aria-hidden", "true");
        dot.style.backgroundColor = fact.color;
        value.append(dot);
      }

      value.append(page.createTextNode(fact.value));
      item.append(create(page, "dt", undefined, fact.label), value);
      list.append(item);
    }

    header.append(list);
  }

  const body: HTMLDivElement = create(page, "div", "postmortem-printout-body");

  if (isDocumentEmpty(printout.document)) {
    body.append(
      create(page, "p", "postmortem-printout-empty", printout.emptyText),
    );
  } else {
    body.append(renderDocumentForPrint(printout.document, page));
  }

  root.append(header, body);
  return root;
};
