/*
 * Pure DOM helpers that make the visual Markdown editor feel effortless:
 *
 * - Active formatting detection at the current selection (for toolbar highlights).
 * - Clean toggle-off for headings, quotes, and inline code (clicking H1 inside
 *   an H1 returns to a normal paragraph; clicking Code inside <code> unwraps it).
 * - Live Markdown typing shortcuts (#, ##, ###, -, *, 1., [], [ ], [x], >, ---,
 *   ```) that convert on Space (or Enter for rules / code fences) and undo in a
 *   single Ctrl+Z step via MarkdownEditorHistory.
 * - Natural Enter and Backspace handling inside task lists, blockquotes, and
 *   headings so nobody ever feels trapped in a block.
 * - Interactive task checkboxes, link URL validation, link unwrapping, and
 *   clean image removal.
 *
 * Every DOM mutation follows MarkdownEditorHistory's invariant: newly created
 * containers are inserted into the live editor DOM before existing nodes are
 * moved into them, so Ctrl+Z and Ctrl+Shift+Z always revert cleanly.
 */

export interface ActiveMarkdownFormats {
  bold: boolean;
  italic: boolean;
  underline: boolean;
  strikethrough: boolean;
  heading1: boolean;
  heading2: boolean;
  heading3: boolean;
  unorderedList: boolean;
  orderedList: boolean;
  taskList: boolean;
  quote: boolean;
  code: boolean;
  codeBlock: boolean;
  link: boolean;
}

export const EMPTY_ACTIVE_MARKDOWN_FORMATS: ActiveMarkdownFormats = {
  bold: false,
  italic: false,
  underline: false,
  strikethrough: false,
  heading1: false,
  heading2: false,
  heading3: false,
  unorderedList: false,
  orderedList: false,
  taskList: false,
  quote: false,
  code: false,
  codeBlock: false,
  link: false,
};

export const isSameActiveMarkdownFormats: (
  a: ActiveMarkdownFormats,
  b: ActiveMarkdownFormats,
) => boolean = (
  a: ActiveMarkdownFormats,
  b: ActiveMarkdownFormats,
): boolean => {
  return (
    a.bold === b.bold &&
    a.italic === b.italic &&
    a.underline === b.underline &&
    a.strikethrough === b.strikethrough &&
    a.heading1 === b.heading1 &&
    a.heading2 === b.heading2 &&
    a.heading3 === b.heading3 &&
    a.unorderedList === b.unorderedList &&
    a.orderedList === b.orderedList &&
    a.taskList === b.taskList &&
    a.quote === b.quote &&
    a.code === b.code &&
    a.codeBlock === b.codeBlock &&
    a.link === b.link
  );
};

const tagNameOf: (node: Node | null | undefined) => string = (
  node: Node | null | undefined,
): string => {
  if (!node || node.nodeType !== Node.ELEMENT_NODE) {
    return "";
  }
  return (node as Element).localName.toLowerCase();
};

const safeQueryCommandState: (command: string) => boolean = (
  command: string,
): boolean => {
  if (typeof document === "undefined" || !document.queryCommandState) {
    return false;
  }
  try {
    return Boolean(document.queryCommandState(command));
  } catch {
    return false;
  }
};

const closestElementInEditable: (
  editable: HTMLElement,
  node: Node | null,
  predicate: (element: HTMLElement) => boolean,
) => HTMLElement | null = (
  editable: HTMLElement,
  node: Node | null,
  predicate: (element: HTMLElement) => boolean,
): HTMLElement | null => {
  let current: Node | null = node;
  while (current && current !== editable) {
    if (
      current.nodeType === Node.ELEMENT_NODE &&
      predicate(current as HTMLElement)
    ) {
      return current as HTMLElement;
    }
    current = current.parentNode;
  }
  return null;
};

const isTaskListItem: (element: HTMLElement) => boolean = (
  element: HTMLElement,
): boolean => {
  if (tagNameOf(element) !== "li") {
    return false;
  }
  if (element.classList.contains("task-list-item")) {
    return true;
  }
  return Boolean(element.querySelector(":scope > input[type='checkbox']"));
};

/*
 * Computes which formatting styles are active at the current selection inside
 * `editable`. Combines DOM ancestry checks (reliable across all browsers and
 * jsdom) with document.queryCommandState for toggled inline typing states.
 */
export const getActiveMarkdownFormats: (
  editable: HTMLElement | null,
) => ActiveMarkdownFormats = (
  editable: HTMLElement | null,
): ActiveMarkdownFormats => {
  if (!editable || typeof window === "undefined") {
    return EMPTY_ACTIVE_MARKDOWN_FORMATS;
  }
  const selection: Selection | null = window.getSelection();
  if (!selection || selection.rangeCount === 0) {
    return EMPTY_ACTIVE_MARKDOWN_FORMATS;
  }
  const range: Range = selection.getRangeAt(0);
  if (
    !editable.contains(range.startContainer) ||
    !editable.contains(range.endContainer)
  ) {
    return EMPTY_ACTIVE_MARKDOWN_FORMATS;
  }

  const formats: ActiveMarkdownFormats = { ...EMPTY_ACTIVE_MARKDOWN_FORMATS };
  let sawList: boolean = false;
  let sawCode: boolean = false;
  let node: Node | null = range.startContainer;

  while (node && node !== editable) {
    const tag: string = tagNameOf(node);
    switch (tag) {
      case "strong":
      case "b":
        formats.bold = true;
        break;
      case "em":
      case "i":
        formats.italic = true;
        break;
      case "u":
        formats.underline = true;
        break;
      case "s":
      case "strike":
      case "del":
        formats.strikethrough = true;
        break;
      case "h1":
        formats.heading1 = true;
        break;
      case "h2":
        formats.heading2 = true;
        break;
      case "h3":
        formats.heading3 = true;
        break;
      case "blockquote":
        formats.quote = true;
        break;
      case "pre":
        formats.codeBlock = true;
        break;
      case "code":
        sawCode = true;
        break;
      case "a":
        formats.link = true;
        break;
      case "li":
        if (!sawList && isTaskListItem(node as HTMLElement)) {
          formats.taskList = true;
          sawList = true;
        }
        break;
      case "ul":
        if (!sawList) {
          if ((node as HTMLElement).classList.contains("task-list")) {
            formats.taskList = true;
          } else {
            formats.unorderedList = true;
          }
          sawList = true;
        }
        break;
      case "ol":
        if (!sawList) {
          formats.orderedList = true;
          sawList = true;
        }
        break;
      default:
        break;
    }
    node = node.parentNode;
  }

  formats.code = sawCode && !formats.codeBlock;

  if (document.activeElement === editable) {
    if (!formats.bold && safeQueryCommandState("bold")) {
      formats.bold = true;
    }
    if (!formats.italic && safeQueryCommandState("italic")) {
      formats.italic = true;
    }
    if (!formats.underline && safeQueryCommandState("underline")) {
      formats.underline = true;
    }
    if (!formats.strikethrough && safeQueryCommandState("strikeThrough")) {
      formats.strikethrough = true;
    }
  }

  return formats;
};

/*
 * Returns the <a> element that fully contains the current selection inside
 * `editable`, or null if the selection is outside or spans across another node.
 */
export const getAnchorAtSelection: (
  editable: HTMLElement | null,
) => HTMLAnchorElement | null = (
  editable: HTMLElement | null,
): HTMLAnchorElement | null => {
  if (!editable || typeof window === "undefined") {
    return null;
  }
  const selection: Selection | null = window.getSelection();
  if (!selection || selection.rangeCount === 0) {
    return null;
  }
  const range: Range = selection.getRangeAt(0);
  if (
    !editable.contains(range.startContainer) ||
    !editable.contains(range.endContainer)
  ) {
    return null;
  }
  const startAnchor: HTMLElement | null = closestElementInEditable(
    editable,
    range.startContainer,
    (el: HTMLElement): boolean => {
      return tagNameOf(el) === "a";
    },
  );
  if (!startAnchor) {
    return null;
  }
  if (range.collapsed) {
    return startAnchor as HTMLAnchorElement;
  }
  const endAnchor: HTMLElement | null = closestElementInEditable(
    editable,
    range.endContainer,
    (el: HTMLElement): boolean => {
      return tagNameOf(el) === "a";
    },
  );
  return endAnchor === startAnchor ? (startAnchor as HTMLAnchorElement) : null;
};

/*
 * Unwraps an inline element (such as <a> or <code>) inside `editable`, moving
 * its children into its parent in live-DOM order and selecting the unwrapped
 * range. Safe for single-step MarkdownEditorHistory undo.
 */
export const unwrapElementInEditable: (
  editable: HTMLElement,
  element: HTMLElement,
) => boolean = (editable: HTMLElement, element: HTMLElement): boolean => {
  const parent: Node | null = element.parentNode;
  if (!parent || !editable.contains(element)) {
    return false;
  }
  const firstMoved: ChildNode | null = element.firstChild;
  const lastMoved: ChildNode | null = element.lastChild;
  while (element.firstChild) {
    parent.insertBefore(element.firstChild, element);
  }
  parent.removeChild(element);

  const selection: Selection | null = window.getSelection();
  if (selection && firstMoved && lastMoved) {
    try {
      const range: Range = document.createRange();
      range.setStartBefore(firstMoved);
      range.setEndAfter(lastMoved);
      selection.removeAllRanges();
      selection.addRange(range);
    } catch {
      // Keep selection as-is if range restoration fails.
    }
  }
  return true;
};

/*
 * Finds the inline <code> element containing the selection (ignoring code
 * blocks inside <pre>) so clicking the Code toolbar button toggles it off.
 */
export const getInlineCodeAtSelection: (
  editable: HTMLElement,
) => HTMLElement | null = (editable: HTMLElement): HTMLElement | null => {
  const selection: Selection | null = window.getSelection();
  if (!selection || selection.rangeCount === 0) {
    return null;
  }
  const range: Range = selection.getRangeAt(0);
  if (
    !editable.contains(range.startContainer) ||
    !editable.contains(range.endContainer)
  ) {
    return null;
  }
  const inPre: HTMLElement | null = closestElementInEditable(
    editable,
    range.startContainer,
    (el: HTMLElement): boolean => {
      return tagNameOf(el) === "pre";
    },
  );
  if (inPre) {
    return null;
  }
  const startCode: HTMLElement | null = closestElementInEditable(
    editable,
    range.startContainer,
    (el: HTMLElement): boolean => {
      return tagNameOf(el) === "code";
    },
  );
  if (!startCode) {
    return null;
  }
  const endCode: HTMLElement | null = closestElementInEditable(
    editable,
    range.endContainer,
    (el: HTMLElement): boolean => {
      return tagNameOf(el) === "code";
    },
  );
  return endCode === startCode ? startCode : null;
};

const replaceElementTagInPlace: (
  element: HTMLElement,
  nextTagName: string,
  caretNode: Node | null,
  caretOffset: number,
) => HTMLElement | null = (
  element: HTMLElement,
  nextTagName: string,
  caretNode: Node | null,
  caretOffset: number,
): HTMLElement | null => {
  const parent: Node | null = element.parentNode;
  if (!parent) {
    return null;
  }
  const replacement: HTMLElement = document.createElement(nextTagName);
  parent.insertBefore(replacement, element);
  while (element.firstChild) {
    replacement.appendChild(element.firstChild);
  }
  if (!replacement.firstChild) {
    replacement.appendChild(document.createElement("br"));
  }
  parent.removeChild(element);

  const selection: Selection | null = window.getSelection();
  if (selection) {
    try {
      const range: Range = document.createRange();
      if (caretNode && replacement.contains(caretNode)) {
        const maxOffset: number =
          caretNode.nodeType === Node.TEXT_NODE
            ? (caretNode as Text).data.length
            : caretNode.childNodes.length;
        range.setStart(caretNode, Math.min(caretOffset, maxOffset));
      } else {
        range.setStart(replacement, 0);
      }
      range.collapse(true);
      selection.removeAllRanges();
      selection.addRange(range);
    } catch {
      // Leave selection intact if setting caret fails.
    }
  }
  return replacement;
};

/*
 * Toggles a heading (h1/h2/h3) off back to a normal <p>, or unwraps a
 * <blockquote> back into normal paragraph(s), when the selection is already
 * inside that block type. Returns true if it handled the toggle off, or false
 * if the caller should proceed to apply the block format.
 */
export const toggleOffActiveBlockInEditable: (
  editable: HTMLElement,
  targetTag: "h1" | "h2" | "h3" | "blockquote",
) => boolean = (
  editable: HTMLElement,
  targetTag: "h1" | "h2" | "h3" | "blockquote",
): boolean => {
  const selection: Selection | null = window.getSelection();
  if (!selection || selection.rangeCount === 0) {
    return false;
  }
  const range: Range = selection.getRangeAt(0);
  if (!editable.contains(range.startContainer)) {
    return false;
  }
  const caretNode: Node = range.startContainer;
  const caretOffset: number = range.startOffset;

  const activeBlock: HTMLElement | null = closestElementInEditable(
    editable,
    caretNode,
    (el: HTMLElement): boolean => {
      return tagNameOf(el) === targetTag;
    },
  );
  if (!activeBlock) {
    return false;
  }

  if (targetTag === "blockquote") {
    const parent: Node | null = activeBlock.parentNode;
    if (!parent) {
      return false;
    }
    let fallbackBlock: HTMLElement | null = null;
    while (activeBlock.firstChild) {
      const child: ChildNode = activeBlock.firstChild;
      if (
        child.nodeType === Node.ELEMENT_NODE &&
        [
          "p",
          "div",
          "ul",
          "ol",
          "h1",
          "h2",
          "h3",
          "pre",
          "blockquote",
        ].includes(tagNameOf(child))
      ) {
        parent.insertBefore(child, activeBlock);
        if (!fallbackBlock) {
          fallbackBlock = child as HTMLElement;
        }
      } else {
        const wrapper: HTMLParagraphElement = document.createElement("p");
        parent.insertBefore(wrapper, activeBlock);
        wrapper.appendChild(child);
        if (!fallbackBlock) {
          fallbackBlock = wrapper;
        }
      }
    }
    parent.removeChild(activeBlock);
    try {
      const nextRange: Range = document.createRange();
      if (editable.contains(caretNode)) {
        const maxOffset: number =
          caretNode.nodeType === Node.TEXT_NODE
            ? (caretNode as Text).data.length
            : caretNode.childNodes.length;
        nextRange.setStart(caretNode, Math.min(caretOffset, maxOffset));
      } else if (fallbackBlock) {
        nextRange.setStart(fallbackBlock, 0);
      }
      nextRange.collapse(true);
      selection.removeAllRanges();
      selection.addRange(nextRange);
    } catch {
      // Leave selection as-is if restoration fails.
    }
    return true;
  }

  return Boolean(
    replaceElementTagInPlace(activeBlock, "p", caretNode, caretOffset),
  );
};

/*
 * Enables interactive task checkboxes inside the visual editor's DOM (while
 * keeping markdownToHtml's read-only HTML output untouched for other callers).
 */
export const enableTaskCheckboxesInHtml: (html: string) => string = (
  html: string,
): string => {
  if (!html.includes("checkbox")) {
    return html;
  }
  const template: HTMLTemplateElement = document.createElement("template");
  template.innerHTML = html;
  const checkboxes: NodeListOf<HTMLInputElement> =
    template.content.querySelectorAll<HTMLInputElement>(
      "li.task-list-item > input[type='checkbox']",
    );
  checkboxes.forEach((checkbox: HTMLInputElement): void => {
    checkbox.removeAttribute("disabled");
  });
  return template.innerHTML;
};

/*
 * Toggles a task list checkbox in-place inside `editable`, syncing both the
 * DOM property and the HTML `checked` attribute so htmlToMarkdown and
 * MarkdownEditorHistory observe the exact change.
 */
export const toggleTaskCheckboxElement: (
  checkbox: HTMLInputElement,
  nextChecked?: boolean,
) => boolean = (checkbox: HTMLInputElement, nextChecked?: boolean): boolean => {
  const target: boolean =
    nextChecked !== undefined ? nextChecked : !checkbox.hasAttribute("checked");
  checkbox.checked = target;
  if (target) {
    checkbox.setAttribute("checked", "");
  } else {
    checkbox.removeAttribute("checked");
  }
  return true;
};

// Strips control chars and whitespace before checking for dangerous schemes.
const stripControlAndWhitespace: (value: string) => string = (
  value: string,
): string => {
  let result: string = "";
  for (let i: number = 0; i < value.length; i++) {
    const code: number = value.charCodeAt(i);
    if (code > 0x20 && code !== 0x7f) {
      result += value.charAt(i);
    }
  }
  return result;
};

const RE_DANGEROUS_SCHEME: RegExp = /^(?:javascript|vbscript|data):/i;
const RE_HAS_SCHEME: RegExp = /^[a-z][a-z0-9+.-]*:/i;
const RE_HTTP_SCHEME: RegExp = /^https?:/i;
const RE_MAILTO_SCHEME: RegExp = /^mailto:/i;
const RE_TEL_SCHEME: RegExp = /^tel:/i;
const RE_DOMAIN_LIKE: RegExp =
  /^(?:www\.|(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,})(?:[:/?#]|$)/i;

/*
 * Validates and normalizes a URL entered in the inline Link popover.
 * - Rejects empty strings and unsafe schemes (javascript:, vbscript:, data:).
 * - Leaves explicit safe schemes (https:, http:, mailto:, tel:) and relative
 *   paths (/..., #..., ./..., ../..., ?...) intact.
 * - Prepends https:// for bare domains like "oneuptime.com" or "docs.example.com/guide".
 */
export const normalizeLinkUrl: (raw: string) => string | null = (
  raw: string,
): string | null => {
  const trimmed: string = raw.trim();
  if (!trimmed) {
    return null;
  }
  const compact: string = stripControlAndWhitespace(trimmed);
  if (RE_DANGEROUS_SCHEME.test(compact)) {
    return null;
  }
  if (
    RE_HAS_SCHEME.test(trimmed) ||
    trimmed.startsWith("/") ||
    trimmed.startsWith("#") ||
    trimmed.startsWith("./") ||
    trimmed.startsWith("../") ||
    trimmed.startsWith("?")
  ) {
    return trimmed;
  }
  if (RE_DOMAIN_LIKE.test(trimmed)) {
    return `https://${trimmed}`;
  }
  return trimmed;
};

/*
 * Whether an <a href> is safe to expose on the floating Link preview's
 * "Open link" anchor.
 */
export const isSafePreviewHref: (href: string) => boolean = (
  href: string,
): boolean => {
  const trimmed: string = href.trim();
  if (!trimmed) {
    return false;
  }
  const compact: string = stripControlAndWhitespace(trimmed);
  if (RE_DANGEROUS_SCHEME.test(compact)) {
    return false;
  }
  return (
    RE_HTTP_SCHEME.test(trimmed) ||
    RE_MAILTO_SCHEME.test(trimmed) ||
    RE_TEL_SCHEME.test(trimmed) ||
    trimmed.startsWith("/") ||
    trimmed.startsWith("#")
  );
};

/*
 * Removes an image or video card cleanly inside `editable` (called inside
 * editEditableByHand so Ctrl+Z brings the media right back).
 */
export const removeImageInEditable: (
  editable: HTMLElement,
  image: HTMLElement,
) => boolean = (editable: HTMLElement, image: HTMLElement): boolean => {
  if (!editable.contains(image)) {
    return false;
  }
  const parent: HTMLElement | null = image.parentElement;
  if (!parent) {
    return false;
  }
  const nextSibling: ChildNode | null = image.nextSibling;
  const previousSibling: ChildNode | null = image.previousSibling;
  parent.removeChild(image);

  let caretContainer: Node = parent;
  let caretOffset: number = 0;

  if (
    parent !== editable &&
    (tagNameOf(parent) === "p" || tagNameOf(parent) === "div") &&
    parent.childNodes.length === 0
  ) {
    if (editable.children.length > 1) {
      const parentNext: ChildNode | null = parent.nextSibling;
      const parentPrev: ChildNode | null = parent.previousSibling;
      parent.parentNode?.removeChild(parent);
      if (parentNext) {
        caretContainer = parentNext;
        caretOffset = 0;
      } else if (parentPrev) {
        caretContainer = parentPrev;
        caretOffset = parentPrev.childNodes.length;
      } else {
        caretContainer = editable;
        caretOffset = 0;
      }
    } else {
      parent.appendChild(document.createElement("br"));
      caretContainer = parent;
      caretOffset = 0;
    }
  } else if (nextSibling) {
    const idx: number = Array.prototype.indexOf.call(
      parent.childNodes,
      nextSibling,
    );
    caretContainer = parent;
    caretOffset = Math.max(0, idx);
  } else if (previousSibling) {
    const idx: number = Array.prototype.indexOf.call(
      parent.childNodes,
      previousSibling,
    );
    caretContainer = parent;
    caretOffset = Math.max(0, idx + 1);
  }

  const selection: Selection | null = window.getSelection();
  if (selection && editable.contains(caretContainer)) {
    try {
      const range: Range = document.createRange();
      range.setStart(caretContainer, caretOffset);
      range.collapse(true);
      selection.removeAllRanges();
      selection.addRange(range);
    } catch {
      // Leave selection as-is if caret positioning fails.
    }
  }
  return true;
};

/*
 * Live Markdown typing shortcuts in the visual editor.
 */
const DISALLOWED_SHORTCUT_ANCESTORS: Set<string> = new Set<string>([
  "pre",
  "code",
  "a",
  "table",
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
  "li",
  "blockquote",
]);

const RE_CODE_FENCE_TRIGGER: RegExp = /^```([a-zA-Z0-9_+-]{1,24})?$/;

type LiveShortcutMatch =
  | { kind: "heading"; level: 1 | 2 | 3 }
  | { kind: "unorderedList" }
  | { kind: "orderedList" }
  | { kind: "taskList"; checked: boolean }
  | { kind: "blockquote" }
  | { kind: "horizontalRule" }
  | { kind: "codeBlock"; language: string };

const matchLiveShortcut: (
  prefix: string,
  triggerKey: " " | "Enter",
  hasTrailingContent: boolean,
) => LiveShortcutMatch | null = (
  prefix: string,
  triggerKey: " " | "Enter",
  hasTrailingContent: boolean,
): LiveShortcutMatch | null => {
  if (triggerKey === " ") {
    switch (prefix) {
      case "#":
        return { kind: "heading", level: 1 };
      case "##":
        return { kind: "heading", level: 2 };
      case "###":
        return { kind: "heading", level: 3 };
      case "-":
      case "*":
        return { kind: "unorderedList" };
      case "1.":
        return { kind: "orderedList" };
      case "[]":
      case "[ ]":
        return { kind: "taskList", checked: false };
      case "[x]":
      case "[X]":
        return { kind: "taskList", checked: true };
      case ">":
        return { kind: "blockquote" };
      case "---":
      case "***":
        return hasTrailingContent ? null : { kind: "horizontalRule" };
      default: {
        if (!hasTrailingContent) {
          const fence: RegExpMatchArray | null = prefix.match(
            RE_CODE_FENCE_TRIGGER,
          );
          if (fence) {
            return { kind: "codeBlock", language: fence[1] || "" };
          }
        }
        return null;
      }
    }
  }

  // Enter-triggered block shortcuts only run on an exact standalone line.
  if (hasTrailingContent) {
    return null;
  }
  if (prefix === "---" || prefix === "***") {
    return { kind: "horizontalRule" };
  }
  const fence: RegExpMatchArray | null = prefix.match(RE_CODE_FENCE_TRIGGER);
  if (fence) {
    return { kind: "codeBlock", language: fence[1] || "" };
  }
  return null;
};

const placeCaretAtStart: (target: Node, offset?: number) => void = (
  target: Node,
  offset: number = 0,
): void => {
  const selection: Selection | null = window.getSelection();
  if (!selection) {
    return;
  }
  try {
    const range: Range = document.createRange();
    range.setStart(target, offset);
    range.collapse(true);
    selection.removeAllRanges();
    selection.addRange(range);
  } catch {
    // Keep existing selection if positioning fails.
  }
};

/*
 * Checks whether the current collapsed caret sits right after a Markdown block
 * prefix (e.g. "#", "##", "-", "1.", "[]", ">", "---", "```") at the start of
 * a plain paragraph/div line, and converts that line into the rich block.
 * Must be called inside `editEditableByHand` so Ctrl+Z reverts it in one step.
 */
export const applyLiveMarkdownShortcut: (
  editable: HTMLElement,
  triggerKey: " " | "Enter",
) => boolean = (editable: HTMLElement, triggerKey: " " | "Enter"): boolean => {
  const selection: Selection | null = window.getSelection();
  if (!selection || selection.rangeCount === 0 || !selection.isCollapsed) {
    return false;
  }
  const range: Range = selection.getRangeAt(0);
  if (
    !editable.contains(range.startContainer) ||
    range.startContainer.nodeType !== Node.TEXT_NODE
  ) {
    return false;
  }
  const textNode: Text = range.startContainer as Text;
  const caretOffset: number = range.startOffset;

  // Reject if inside code, link, heading, list, quote, or table.
  let ancestor: Node | null = textNode.parentNode;
  while (ancestor && ancestor !== editable) {
    if (DISALLOWED_SHORTCUT_ANCESTORS.has(tagNameOf(ancestor))) {
      return false;
    }
    ancestor = ancestor.parentNode;
  }

  // Locate the top-level line container (a direct <p>/<div> child, or editable itself).
  let lineElement: HTMLElement | null = null;
  if (textNode.parentNode === editable) {
    lineElement = null;
  } else if (
    textNode.parentNode &&
    textNode.parentNode.parentNode === editable &&
    (tagNameOf(textNode.parentNode) === "p" ||
      tagNameOf(textNode.parentNode) === "div")
  ) {
    lineElement = textNode.parentNode as HTMLElement;
  } else {
    return false;
  }

  // Only match when `textNode` is the very first non-empty node of the line.
  let previous: ChildNode | null = textNode.previousSibling;
  while (previous) {
    if (
      previous.nodeType === Node.TEXT_NODE &&
      (previous.textContent || "") === ""
    ) {
      previous = previous.previousSibling;
      continue;
    }
    return false;
  }

  const rawPrefix: string = textNode.data.slice(0, caretOffset);
  // Normalize non-breaking spaces that browsers sometimes insert inside "[ ]".
  const prefix: string = rawPrefix.replace(/\u00A0/g, " ");
  if (!prefix) {
    return false;
  }

  const trailingTextInNode: string = textNode.data.slice(caretOffset);
  let hasOtherTrailingSiblings: boolean = false;
  let sibling: ChildNode | null = textNode.nextSibling;
  while (sibling) {
    if (
      tagNameOf(sibling) !== "br" &&
      !(
        sibling.nodeType === Node.TEXT_NODE &&
        (sibling.textContent || "").length === 0
      )
    ) {
      hasOtherTrailingSiblings = true;
      break;
    }
    sibling = sibling.nextSibling;
  }
  const hasTrailingContent: boolean =
    trailingTextInNode.trim().length > 0 || hasOtherTrailingSiblings;

  const match: LiveShortcutMatch | null = matchLiveShortcut(
    prefix,
    triggerKey,
    hasTrailingContent,
  );
  if (!match) {
    return false;
  }

  const insertBeforeNode: Node = lineElement || textNode;

  // Strip the matched prefix from the live text node first.
  textNode.deleteData(0, caretOffset);

  const moveRemainingLineContentsInto: (target: HTMLElement) => void = (
    target: HTMLElement,
  ): void => {
    if (lineElement) {
      while (lineElement.firstChild) {
        const child: ChildNode = lineElement.firstChild;
        if (child.nodeType === Node.TEXT_NODE && (child as Text).data === "") {
          lineElement.removeChild(child);
        } else {
          target.appendChild(child);
        }
      }
      editable.removeChild(lineElement);
    } else if (textNode.data.length > 0) {
      target.appendChild(textNode);
    } else {
      editable.removeChild(textNode);
    }
  };

  if (match.kind === "heading") {
    const heading: HTMLElement = document.createElement(`h${match.level}`);
    editable.insertBefore(heading, insertBeforeNode);
    moveRemainingLineContentsInto(heading);
    if (!heading.firstChild) {
      heading.appendChild(document.createElement("br"));
      placeCaretAtStart(heading, 0);
    } else if (heading.firstChild.nodeType === Node.TEXT_NODE) {
      placeCaretAtStart(heading.firstChild, 0);
    } else {
      placeCaretAtStart(heading, 0);
    }
    return true;
  }

  if (match.kind === "unorderedList" || match.kind === "orderedList") {
    const list: HTMLElement = document.createElement(
      match.kind === "orderedList" ? "ol" : "ul",
    );
    const li: HTMLLIElement = document.createElement("li");
    list.appendChild(li);
    editable.insertBefore(list, insertBeforeNode);
    moveRemainingLineContentsInto(li);
    if (!li.firstChild) {
      li.appendChild(document.createElement("br"));
      placeCaretAtStart(li, 0);
    } else if (li.firstChild.nodeType === Node.TEXT_NODE) {
      placeCaretAtStart(li.firstChild, 0);
    } else {
      placeCaretAtStart(li, 0);
    }
    return true;
  }

  if (match.kind === "taskList") {
    const list: HTMLUListElement = document.createElement("ul");
    list.className = "task-list";
    const li: HTMLLIElement = document.createElement("li");
    li.className = "task-list-item";
    const checkbox: HTMLInputElement = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.setAttribute("aria-label", "Task item");
    if (match.checked) {
      checkbox.checked = true;
      checkbox.setAttribute("checked", "");
    }
    const spacer: Text = document.createTextNode(" ");
    li.appendChild(checkbox);
    li.appendChild(spacer);
    list.appendChild(li);
    editable.insertBefore(list, insertBeforeNode);
    moveRemainingLineContentsInto(li);
    placeCaretAtStart(spacer, 1);
    return true;
  }

  if (match.kind === "blockquote") {
    const quote: HTMLElement = document.createElement("blockquote");
    const paragraph: HTMLParagraphElement = document.createElement("p");
    quote.appendChild(paragraph);
    editable.insertBefore(quote, insertBeforeNode);
    moveRemainingLineContentsInto(paragraph);
    if (!paragraph.firstChild) {
      paragraph.appendChild(document.createElement("br"));
      placeCaretAtStart(paragraph, 0);
    } else if (paragraph.firstChild.nodeType === Node.TEXT_NODE) {
      placeCaretAtStart(paragraph.firstChild, 0);
    } else {
      placeCaretAtStart(paragraph, 0);
    }
    return true;
  }

  if (match.kind === "horizontalRule") {
    const hr: HTMLHRElement = document.createElement("hr");
    const nextParagraph: HTMLParagraphElement = document.createElement("p");
    nextParagraph.appendChild(document.createElement("br"));
    editable.insertBefore(hr, insertBeforeNode);
    editable.insertBefore(nextParagraph, insertBeforeNode);
    if (lineElement) {
      editable.removeChild(lineElement);
    } else {
      editable.removeChild(textNode);
    }
    placeCaretAtStart(nextParagraph, 0);
    return true;
  }

  // Code block shortcut (``` or ```lang)
  const pre: HTMLPreElement = document.createElement("pre");
  const code: HTMLElement = document.createElement("code");
  if (match.language) {
    code.className = `language-${match.language}`;
  }
  code.appendChild(document.createElement("br"));
  pre.appendChild(code);
  const afterParagraph: HTMLParagraphElement = document.createElement("p");
  afterParagraph.appendChild(document.createElement("br"));
  editable.insertBefore(pre, insertBeforeNode);
  editable.insertBefore(afterParagraph, insertBeforeNode);
  if (lineElement) {
    editable.removeChild(lineElement);
  } else {
    editable.removeChild(textNode);
  }
  placeCaretAtStart(code, 0);
  return true;
};

const isNodeVisuallyEmptyIgnoringCheckbox: (element: HTMLElement) => boolean = (
  element: HTMLElement,
): boolean => {
  for (let i: number = 0; i < element.childNodes.length; i++) {
    const child: ChildNode = element.childNodes[i]!;
    if (child.nodeType === Node.TEXT_NODE) {
      const cleaned: string = (child.textContent || "").replace(/\u00A0/g, " ");
      if (cleaned.trim().length > 0) {
        return false;
      }
    } else if (child.nodeType === Node.ELEMENT_NODE) {
      const tag: string = tagNameOf(child);
      if (tag === "br") {
        continue;
      }
      if (tag === "input" && (child as HTMLInputElement).type === "checkbox") {
        continue;
      }
      if (!isNodeVisuallyEmptyIgnoringCheckbox(child as HTMLElement)) {
        return false;
      }
    }
  }
  return true;
};

const isCaretAtStartOfElement: (
  element: HTMLElement,
  range: Range,
  skipCheckbox: boolean,
) => boolean = (
  element: HTMLElement,
  range: Range,
  skipCheckbox: boolean,
): boolean => {
  if (!range.collapsed || !element.contains(range.startContainer)) {
    return false;
  }
  const probe: Range = document.createRange();
  if (skipCheckbox) {
    const checkbox: Element | null = element.querySelector(
      ":scope > input[type='checkbox']",
    );
    if (checkbox) {
      probe.setStartAfter(checkbox);
    } else {
      probe.setStart(element, 0);
    }
  } else {
    probe.setStart(element, 0);
  }
  try {
    probe.setEnd(range.startContainer, range.startOffset);
  } catch {
    return false;
  }
  const beforeText: string = probe.toString().replace(/\u00A0/g, " ");
  return beforeText.trim().length === 0;
};

const exitTaskItemToParagraph: (
  editable: HTMLElement,
  li: HTMLElement,
) => boolean = (editable: HTMLElement, li: HTMLElement): boolean => {
  const list: HTMLElement | null = li.parentElement;
  if (!list || !list.parentNode || !editable.contains(list)) {
    return false;
  }
  const listParent: Node = list.parentNode;
  const paragraph: HTMLParagraphElement = document.createElement("p");
  paragraph.appendChild(document.createElement("br"));

  // Collect trailing siblings so splitting in the middle of a task list keeps both halves intact.
  const trailingItems: Array<Node> = [];
  let cursor: ChildNode | null = li.nextSibling;
  while (cursor) {
    const next: ChildNode | null = cursor.nextSibling;
    if (cursor.nodeType === Node.ELEMENT_NODE) {
      trailingItems.push(cursor);
    }
    cursor = next;
  }

  list.removeChild(li);

  if (trailingItems.length > 0) {
    const secondList: HTMLUListElement = document.createElement("ul");
    secondList.className = list.className;
    listParent.insertBefore(paragraph, list.nextSibling);
    listParent.insertBefore(secondList, paragraph.nextSibling);
    trailingItems.forEach((item: Node): void => {
      secondList.appendChild(item);
    });
  } else {
    listParent.insertBefore(paragraph, list.nextSibling);
  }

  if (list.children.length === 0) {
    listParent.removeChild(list);
  }

  placeCaretAtStart(paragraph, 0);
  return true;
};

/*
 * Handles natural Enter inside task lists (creates a fresh unchecked task item
 * or exits an empty task item), inside empty blockquote lines (exits the quote
 * cleanly), and Enter-triggered block shortcuts (--- / ```).
 * Must be called inside `editEditableByHand`.
 */
export const handleEditableEnterKey: (editable: HTMLElement) => boolean = (
  editable: HTMLElement,
): boolean => {
  const selection: Selection | null = window.getSelection();
  if (!selection || selection.rangeCount === 0 || !selection.isCollapsed) {
    return false;
  }
  const range: Range = selection.getRangeAt(0);
  if (!editable.contains(range.startContainer)) {
    return false;
  }

  // 1. Inside a task list item -> split into a new unchecked task, or exit if empty.
  const taskItem: HTMLElement | null = closestElementInEditable(
    editable,
    range.startContainer,
    isTaskListItem,
  );
  if (taskItem && taskItem.parentNode) {
    if (isNodeVisuallyEmptyIgnoringCheckbox(taskItem)) {
      return exitTaskItemToParagraph(editable, taskItem);
    }
    const newItem: HTMLLIElement = document.createElement("li");
    newItem.className = "task-list-item";
    const checkbox: HTMLInputElement = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.setAttribute("aria-label", "Task item");
    const spacer: Text = document.createTextNode(" ");
    newItem.appendChild(checkbox);
    newItem.appendChild(spacer);
    taskItem.parentNode.insertBefore(newItem, taskItem.nextSibling);

    // Move anything after the caret in the current task item into the new task item.
    const tailRange: Range = document.createRange();
    tailRange.setStart(range.startContainer, range.startOffset);
    tailRange.setEnd(taskItem, taskItem.childNodes.length);
    const tailFragment: DocumentFragment = tailRange.extractContents();
    // Avoid moving a cloned checkbox if the caret sat before the checkbox.
    tailFragment
      .querySelectorAll("input[type='checkbox']")
      .forEach((extra: Element): void => {
        extra.remove();
      });
    newItem.appendChild(tailFragment);
    placeCaretAtStart(spacer, 1);
    return true;
  }

  // 2. On an empty line inside a blockquote -> exit blockquote cleanly.
  const quote: HTMLElement | null = closestElementInEditable(
    editable,
    range.startContainer,
    (el: HTMLElement): boolean => {
      return tagNameOf(el) === "blockquote";
    },
  );
  if (quote && quote.parentNode) {
    const innerLine: HTMLElement | null = closestElementInEditable(
      quote,
      range.startContainer,
      (el: HTMLElement): boolean => {
        return tagNameOf(el) === "p" || tagNameOf(el) === "div";
      },
    );
    const checkTarget: HTMLElement = innerLine || quote;
    if (
      isNodeVisuallyEmptyIgnoringCheckbox(checkTarget) &&
      (!innerLine || !innerLine.nextElementSibling)
    ) {
      const paragraph: HTMLParagraphElement = document.createElement("p");
      paragraph.appendChild(document.createElement("br"));
      quote.parentNode.insertBefore(paragraph, quote.nextSibling);
      if (innerLine) {
        innerLine.parentNode?.removeChild(innerLine);
      }
      if (
        quote.children.length === 0 ||
        isNodeVisuallyEmptyIgnoringCheckbox(quote)
      ) {
        quote.parentNode.removeChild(quote);
      }
      placeCaretAtStart(paragraph, 0);
      return true;
    }
  }

  // 3. Standalone --- or ``` Enter shortcut.
  return applyLiveMarkdownShortcut(editable, "Enter");
};

/*
 * Handles natural Backspace at offset 0 of a heading, an empty blockquote, or
 * an empty task list item so users can return to normal text effortlessly.
 * Must be called inside `editEditableByHand`.
 */
export const handleEditableBackspaceKey: (editable: HTMLElement) => boolean = (
  editable: HTMLElement,
): boolean => {
  const selection: Selection | null = window.getSelection();
  if (!selection || selection.rangeCount === 0 || !selection.isCollapsed) {
    return false;
  }
  const range: Range = selection.getRangeAt(0);
  if (!editable.contains(range.startContainer)) {
    return false;
  }

  const heading: HTMLElement | null = closestElementInEditable(
    editable,
    range.startContainer,
    (el: HTMLElement): boolean => {
      const tag: string = tagNameOf(el);
      return tag === "h1" || tag === "h2" || tag === "h3";
    },
  );
  if (heading && isCaretAtStartOfElement(heading, range, false)) {
    return Boolean(
      replaceElementTagInPlace(
        heading,
        "p",
        range.startContainer,
        range.startOffset,
      ),
    );
  }

  const taskItem: HTMLElement | null = closestElementInEditable(
    editable,
    range.startContainer,
    isTaskListItem,
  );
  if (
    taskItem &&
    isNodeVisuallyEmptyIgnoringCheckbox(taskItem) &&
    isCaretAtStartOfElement(taskItem, range, true)
  ) {
    return exitTaskItemToParagraph(editable, taskItem);
  }

  const quote: HTMLElement | null = closestElementInEditable(
    editable,
    range.startContainer,
    (el: HTMLElement): boolean => {
      return tagNameOf(el) === "blockquote";
    },
  );
  if (
    quote &&
    isNodeVisuallyEmptyIgnoringCheckbox(quote) &&
    isCaretAtStartOfElement(quote, range, false)
  ) {
    return toggleOffActiveBlockInEditable(editable, "blockquote");
  }

  return false;
};
