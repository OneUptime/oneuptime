import {
  COLLABORATIVE_DOCUMENT_FIELD,
  createDocument,
  createTextNode,
  DocumentMark,
  DocumentNode,
  DocumentNodeType,
  walkDocument,
} from "./DocumentJson";
import { documentToMarkdown } from "./DocumentToMarkdown";
import { markdownToDocument } from "./MarkdownToDocument";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import * as Y from "yjs";

/*
 * A COLLABORATIVE DOCUMENT IN ITS SHARED YJS STATE (#12071).
 *
 * The postmortem editor (TipTap's Collaboration extension, @tiptap/y-tiptap)
 * keeps its document in a Yjs XML fragment, and the server reads and writes
 * that same fragment without an editor. It is written exactly as the editor
 * writes it, so the editor reads it back as its own:
 *
 *   - a node is an XmlElement named by its type, its attributes its non-null
 *     attrs;
 *   - the text between two nodes is one XmlText, each run of it formatted
 *     with its marks, a mark's attributes object under its name. A mark that
 *     may overlap itself (a comment's highlight) is stored under its name
 *     and a hash ("comment--AbCdEfGh"), which is read back as its name.
 *
 * The state travels and is stored as base64 (its updates too): the realtime
 * cluster carries JSON only.
 */

// Everything that changes a document here says it came from the server.
export const SERVER_ORIGIN: string = "oneuptime-server";

type YChild = Y.XmlElement | Y.XmlText;

interface TextDelta {
  insert?: unknown;
  attributes?: Record<string, unknown> | undefined;
}

// "comment--AbCdEfGh" is a comment's mark: the hash keeps two apart.
const HASHED_MARK_SUFFIX_LENGTH: number = 10;

export const markNameFromAttribute: (attribute: string) => string = (
  attribute: string,
): string => {
  const separator: number = attribute.lastIndexOf("--");

  if (
    separator > 0 &&
    attribute.length - separator === HASHED_MARK_SUFFIX_LENGTH
  ) {
    return attribute.slice(0, separator);
  }

  return attribute;
};

const isPlainObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return typeof value === "object" && value !== null && !Array.isArray(value);
};

const attributesToMarks: (
  attributes: Record<string, unknown> | undefined,
) => Array<DocumentMark> = (
  attributes: Record<string, unknown> | undefined,
): Array<DocumentMark> => {
  const marks: Array<DocumentMark> = [];

  for (const key of Object.keys(attributes || {})) {
    const value: unknown = attributes![key];

    if (value === null || value === undefined || value === false) {
      continue;
    }

    const mark: DocumentMark = { type: markNameFromAttribute(key) };

    if (isPlainObject(value) && Object.keys(value).length > 0) {
      mark.attrs = value as JSONObject;
    }

    marks.push(mark);
  }

  return marks;
};

const marksToAttributes: (
  marks: Array<DocumentMark> | undefined,
) => Record<string, unknown> | undefined = (
  marks: Array<DocumentMark> | undefined,
): Record<string, unknown> | undefined => {
  if (!marks || marks.length === 0) {
    return undefined;
  }

  const attributes: Record<string, unknown> = {};

  for (const mark of marks) {
    attributes[mark.type] = mark.attrs ? { ...mark.attrs } : {};
  }

  return attributes;
};

const readYText: (text: Y.XmlText) => Array<DocumentNode> = (
  text: Y.XmlText,
): Array<DocumentNode> => {
  const delta: Array<TextDelta> = text.toDelta() as Array<TextDelta>;
  const nodes: Array<DocumentNode> = [];

  for (const part of delta) {
    if (typeof part.insert !== "string" || part.insert === "") {
      continue;
    }

    nodes.push(createTextNode(part.insert, attributesToMarks(part.attributes)));
  }

  return nodes;
};

const readYElement: (element: Y.XmlElement) => DocumentNode = (
  element: Y.XmlElement,
): DocumentNode => {
  const node: DocumentNode = { type: element.nodeName };
  const attributes: Record<string, unknown> = element.getAttributes() as Record<
    string,
    unknown
  >;
  const attrs: JSONObject = {};

  for (const key of Object.keys(attributes)) {
    const value: unknown = attributes[key];

    if (value !== null && value !== undefined && key !== "ychange") {
      attrs[key] = value as JSONObject[string];
    }
  }

  if (Object.keys(attrs).length > 0) {
    node.attrs = attrs;
  }

  const content: Array<DocumentNode> = readYChildren(element);

  if (content.length > 0) {
    node.content = content;
  }

  return node;
};

const readYChildren: (
  parent: Y.XmlFragment | Y.XmlElement,
) => Array<DocumentNode> = (
  parent: Y.XmlFragment | Y.XmlElement,
): Array<DocumentNode> => {
  const nodes: Array<DocumentNode> = [];

  for (const child of parent.toArray()) {
    if (child instanceof Y.XmlElement) {
      nodes.push(readYElement(child));
    } else if (child instanceof Y.XmlText) {
      nodes.push(...readYText(child));
    }
  }

  return nodes;
};

// One top-level child as a block (a stray text at the top is a paragraph).
const readTopLevelChild: (child: unknown) => DocumentNode = (
  child: unknown,
): DocumentNode => {
  if (child instanceof Y.XmlElement) {
    return readYElement(child);
  }

  if (child instanceof Y.XmlText) {
    return { type: DocumentNodeType.Paragraph, content: readYText(child) };
  }

  return { type: DocumentNodeType.Paragraph, content: [] };
};

export const getDocumentFragment: (document: Y.Doc) => Y.XmlFragment = (
  document: Y.Doc,
): Y.XmlFragment => {
  return document.getXmlFragment(COLLABORATIVE_DOCUMENT_FIELD);
};

// The shared fragment as the document it holds.
export const yFragmentToDocument: (fragment: Y.XmlFragment) => DocumentNode = (
  fragment: Y.XmlFragment,
): DocumentNode => {
  return {
    type: DocumentNodeType.Doc,
    content: fragment.toArray().map(readTopLevelChild),
  };
};

export const yDocToDocument: (document: Y.Doc) => DocumentNode = (
  document: Y.Doc,
): DocumentNode => {
  return yFragmentToDocument(getDocumentFragment(document));
};

export const yDocToMarkdown: (document: Y.Doc) => string = (
  document: Y.Doc,
): string => {
  return documentToMarkdown(yDocToDocument(document));
};

const createYText: (nodes: Array<DocumentNode>) => Y.XmlText = (
  nodes: Array<DocumentNode>,
): Y.XmlText => {
  const text: Y.XmlText = new Y.XmlText();

  text.applyDelta(
    nodes.map((node: DocumentNode): TextDelta => {
      const attributes: Record<string, unknown> | undefined = marksToAttributes(
        node.marks,
      );
      return attributes
        ? { insert: node.text || "", attributes: attributes }
        : { insert: node.text || "" };
    }),
  );

  return text;
};

const createYChildren: (nodes: Array<DocumentNode>) => Array<YChild> = (
  nodes: Array<DocumentNode>,
): Array<YChild> => {
  const children: Array<YChild> = [];
  let textRun: Array<DocumentNode> = [];

  const flush: () => void = (): void => {
    if (textRun.length > 0) {
      children.push(createYText(textRun));
      textRun = [];
    }
  };

  for (const node of nodes) {
    if (node.type === DocumentNodeType.Text) {
      if (node.text) {
        textRun.push(node);
      }
      continue;
    }

    flush();
    children.push(createYElement(node));
  }

  flush();

  return children;
};

export const createYElement: (node: DocumentNode) => Y.XmlElement = (
  node: DocumentNode,
): Y.XmlElement => {
  const element: Y.XmlElement = new Y.XmlElement(node.type);

  for (const key of Object.keys(node.attrs || {})) {
    const value: unknown = node.attrs![key];

    if (value !== null && value !== undefined) {
      (
        element as unknown as {
          setAttribute: (name: string, value: unknown) => void;
        }
      ).setAttribute(key, value);
    }
  }

  const children: Array<YChild> = createYChildren(node.content || []);

  if (children.length > 0) {
    element.insert(0, children);
  }

  return element;
};

// What a top-level block reads as once published: blocks that read alike are alike.
const blockKey: (block: DocumentNode) => string = (
  block: DocumentNode,
): string => {
  return `${block.type}\u0000${documentToMarkdown(createDocument([block]))}`;
};

// Past this many pairs of blocks to compare, the document is written whole.
export const MAX_BLOCK_COMPARISONS: number = 4_000_000;

enum BlockChange {
  Keep = "Keep",
  Delete = "Delete",
  Insert = "Insert",
}

interface BlockStep {
  change: BlockChange;
  block?: DocumentNode | undefined;
}

/*
 * The steps from one list of blocks to another that keep the most blocks
 * where they are (the longest common subsequence of what they read as).
 */
const getBlockSteps: (
  current: Array<string>,
  target: Array<DocumentNode>,
  targetKeys: Array<string>,
) => Array<BlockStep> | null = (
  current: Array<string>,
  target: Array<DocumentNode>,
  targetKeys: Array<string>,
): Array<BlockStep> | null => {
  const rows: number = current.length;
  const columns: number = target.length;

  if ((rows + 1) * (columns + 1) > MAX_BLOCK_COMPARISONS) {
    return null;
  }

  const width: number = columns + 1;
  const lengths: Uint32Array = new Uint32Array((rows + 1) * (columns + 1));

  for (let row: number = rows - 1; row >= 0; row--) {
    for (let column: number = columns - 1; column >= 0; column--) {
      lengths[row * width + column] =
        current[row] === targetKeys[column]
          ? lengths[(row + 1) * width + column + 1]! + 1
          : Math.max(
              lengths[(row + 1) * width + column]!,
              lengths[row * width + column + 1]!,
            );
    }
  }

  const steps: Array<BlockStep> = [];
  let row: number = 0;
  let column: number = 0;

  while (row < rows && column < columns) {
    if (current[row] === targetKeys[column]) {
      steps.push({ change: BlockChange.Keep });
      row++;
      column++;
    } else if (
      lengths[(row + 1) * width + column]! >= lengths[row * width + column + 1]!
    ) {
      steps.push({ change: BlockChange.Delete });
      row++;
    } else {
      steps.push({ change: BlockChange.Insert, block: target[column] });
      column++;
    }
  }

  while (row < rows) {
    steps.push({ change: BlockChange.Delete });
    row++;
  }

  while (column < columns) {
    steps.push({ change: BlockChange.Insert, block: target[column] });
    column++;
  }

  return steps;
};

/*
 * Makes the shared fragment read as the document given, changing only the
 * top-level blocks that read differently: the others stay the same shared
 * blocks, with the comments on them and everyone's cursor in them. One
 * transaction, from `origin`. Returns whether anything changed.
 */
export const applyDocumentToYFragment: (data: {
  fragment: Y.XmlFragment;
  document: DocumentNode;
  origin?: unknown;
}) => boolean = (data: {
  fragment: Y.XmlFragment;
  document: DocumentNode;
  origin?: unknown;
}): boolean => {
  const fragment: Y.XmlFragment = data.fragment;
  const target: Array<DocumentNode> =
    data.document.type === DocumentNodeType.Doc
      ? data.document.content || []
      : [data.document];
  const targetBlocks: Array<DocumentNode> =
    target.length > 0 ? target : [{ type: DocumentNodeType.Paragraph }];

  const currentKeys: Array<string> = fragment
    .toArray()
    .map((child: unknown): string => {
      return blockKey(readTopLevelChild(child));
    });
  const targetKeys: Array<string> = targetBlocks.map(blockKey);

  const steps: Array<BlockStep> | null = getBlockSteps(
    currentKeys,
    targetBlocks,
    targetKeys,
  );

  const isUnchanged: boolean =
    steps !== null &&
    steps.every((step: BlockStep): boolean => {
      return step.change === BlockChange.Keep;
    });

  if (isUnchanged) {
    return false;
  }

  const apply: () => void = (): void => {
    if (steps === null) {
      fragment.delete(0, fragment.length);
      fragment.insert(0, targetBlocks.map(createYElement));
      return;
    }

    let position: number = 0;

    for (const step of steps) {
      if (step.change === BlockChange.Keep) {
        position++;
      } else if (step.change === BlockChange.Delete) {
        fragment.delete(position, 1);
      } else {
        fragment.insert(position, [createYElement(step.block!)]);
        position++;
      }
    }
  };

  if (fragment.doc) {
    fragment.doc.transact(apply, data.origin ?? SERVER_ORIGIN);
  } else {
    apply();
  }

  return true;
};

const topLevelBlocks: (document: DocumentNode) => Array<DocumentNode> = (
  document: DocumentNode,
): Array<DocumentNode> => {
  return (
    document.type === DocumentNodeType.Doc ? document.content || [] : [document]
  ).filter((block: DocumentNode): boolean => {
    // An empty paragraph reads as nothing, and changes nothing.
    return blockKey(block) !== blockKey({ type: DocumentNodeType.Paragraph });
  });
};

/*
 * Merges a change made somewhere else - the Markdown went from `base` to
 * `theirs`, written by the API, a template, OneUptime AI - into the shared
 * fragment, which may hold edits of its own made since `base` that were not
 * written anywhere yet. Block by block, three ways:
 *
 *   - a block they removed is removed, if it is still as it was in `base`
 *     (one that was edited here meanwhile stays);
 *   - a block they added goes after the block it followed in `theirs`, where
 *     that block is now;
 *   - every block they left alone stays as it is here, edits and comments
 *     included.
 *
 * A block both sides changed is kept both ways, theirs right after ours:
 * nothing anyone wrote is lost. Returns whether the fragment changed.
 */
export const mergeMarkdownIntoYFragment: (data: {
  fragment: Y.XmlFragment;
  base: string | null | undefined;
  theirs: string | null | undefined;
  origin?: unknown;
}) => boolean = (data: {
  fragment: Y.XmlFragment;
  base: string | null | undefined;
  theirs: string | null | undefined;
  origin?: unknown;
}): boolean => {
  const fragment: Y.XmlFragment = data.fragment;
  const baseBlocks: Array<DocumentNode> = topLevelBlocks(
    markdownToDocument(data.base),
  );
  const theirBlocks: Array<DocumentNode> = topLevelBlocks(
    markdownToDocument(data.theirs),
  );
  const baseKeys: Array<string> = baseBlocks.map(blockKey);
  const theirKeys: Array<string> = theirBlocks.map(blockKey);
  const currentKeys: Array<string> = fragment
    .toArray()
    .map((child: unknown): string => {
      return blockKey(readTopLevelChild(child));
    });

  const theirSteps: Array<BlockStep> | null = getBlockSteps(
    baseKeys,
    theirBlocks,
    theirKeys,
  );
  const ourSteps: Array<BlockStep> | null = getBlockSteps(
    baseKeys,
    currentKeys.map((key: string): DocumentNode => {
      return { type: key };
    }),
    currentKeys,
  );

  // Too large to compare: what they wrote is written whole, as before.
  if (theirSteps === null || ourSteps === null) {
    return applyDocumentToYFragment({
      fragment: fragment,
      document: createDocument(theirBlocks),
      origin: data.origin,
    });
  }

  // Where each block of `base` is here, if it is still as it was.
  const baseToCurrent: Array<number | null> = baseBlocks.map((): null => {
    return null;
  });
  let baseIndex: number = 0;
  let currentIndex: number = 0;

  for (const step of ourSteps) {
    if (step.change === BlockChange.Keep) {
      baseToCurrent[baseIndex] = currentIndex;
      baseIndex++;
      currentIndex++;
    } else if (step.change === BlockChange.Delete) {
      baseIndex++;
    } else {
      currentIndex++;
    }
  }

  // What they did, as deletions here and blocks to add after a block here.
  const deleted: Set<number> = new Set<number>();
  const insertedAfter: Map<number, Array<DocumentNode>> = new Map<
    number,
    Array<DocumentNode>
  >();
  // -1: before the first block.
  let anchor: number = -1;
  baseIndex = 0;

  for (const step of theirSteps) {
    if (step.change === BlockChange.Keep) {
      const here: number | null = baseToCurrent[baseIndex]!;
      if (here !== null) {
        anchor = here;
      }
      baseIndex++;
    } else if (step.change === BlockChange.Delete) {
      const here: number | null = baseToCurrent[baseIndex]!;
      if (here !== null) {
        deleted.add(here);
        anchor = here;
      } else {
        /*
         * Edited here as well: what they wrote in its place goes after
         * ours, at the end of the blocks here up to the next one both
         * sides kept.
         */
        let nextKept: number = currentKeys.length;

        for (const mapped of baseToCurrent) {
          if (mapped !== null && mapped > anchor && mapped < nextKept) {
            nextKept = mapped;
          }
        }

        anchor = Math.max(anchor, nextKept - 1);
      }
      baseIndex++;
    } else {
      const list: Array<DocumentNode> = insertedAfter.get(anchor) || [];
      list.push(step.block!);
      insertedAfter.set(anchor, list);
    }
  }

  if (deleted.size === 0 && insertedAfter.size === 0) {
    return false;
  }

  const apply: () => void = (): void => {
    // From the last block back, so the places still to change stay where they are.
    for (let index: number = currentKeys.length - 1; index >= -1; index--) {
      const toInsert: Array<DocumentNode> | undefined =
        insertedAfter.get(index);

      if (toInsert && toInsert.length > 0) {
        fragment.insert(index + 1, toInsert.map(createYElement));
      }

      if (index >= 0 && deleted.has(index)) {
        fragment.delete(index, 1);
      }
    }

    // A document is never left with no block at all.
    if (fragment.length === 0) {
      fragment.insert(0, [
        createYElement({ type: DocumentNodeType.Paragraph }),
      ]);
    }
  };

  if (fragment.doc) {
    fragment.doc.transact(apply, data.origin ?? SERVER_ORIGIN);
  } else {
    apply();
  }

  return true;
};

// A new shared document holding the Markdown.
export const createYDocFromMarkdown: (
  markdown: string | null | undefined,
) => Y.Doc = (markdown: string | null | undefined): Y.Doc => {
  const document: Y.Doc = new Y.Doc();

  applyDocumentToYFragment({
    fragment: getDocumentFragment(document),
    document: markdownToDocument(markdown),
  });

  return document;
};

// Makes the shared document read as the Markdown. Returns whether it changed.
export const applyMarkdownToYDoc: (data: {
  document: Y.Doc;
  markdown: string | null | undefined;
  origin?: unknown;
}) => boolean = (data: {
  document: Y.Doc;
  markdown: string | null | undefined;
  origin?: unknown;
}): boolean => {
  return applyDocumentToYFragment({
    fragment: getDocumentFragment(data.document),
    document: markdownToDocument(data.markdown),
    origin: data.origin,
  });
};

// ---- the state, as it travels and is stored ---------------------------------

interface BufferLike {
  from: (
    value: Uint8Array | string,
    encoding?: string,
  ) => Uint8Array & { toString: (encoding: string) => string };
}

const getNodeBuffer: () => BufferLike | null = (): BufferLike | null => {
  const holder: { Buffer?: BufferLike } = globalThis as unknown as {
    Buffer?: BufferLike;
  };
  return holder.Buffer && typeof holder.Buffer.from === "function"
    ? holder.Buffer
    : null;
};

export const bytesToBase64: (bytes: Uint8Array) => string = (
  bytes: Uint8Array,
): string => {
  const nodeBuffer: BufferLike | null = getNodeBuffer();

  if (nodeBuffer) {
    return nodeBuffer.from(bytes).toString("base64");
  }

  let binary: string = "";
  const chunkSize: number = 0x8000;

  for (let index: number = 0; index < bytes.length; index += chunkSize) {
    binary += String.fromCharCode(
      ...Array.from(bytes.subarray(index, index + chunkSize)),
    );
  }

  return globalThis.btoa(binary);
};

/*
 * Whether a text is base64, as the state is sent. It lives in
 * DocumentBase64, which imports nothing, so the realtime messages every
 * page reads are read without Yjs; it is exported from here as before.
 */
export { isBase64 } from "./DocumentBase64";

export const base64ToBytes: (text: string) => Uint8Array = (
  text: string,
): Uint8Array => {
  const nodeBuffer: BufferLike | null = getNodeBuffer();

  if (nodeBuffer) {
    return new Uint8Array(nodeBuffer.from(text, "base64"));
  }

  const binary: string = globalThis.atob(text);
  const bytes: Uint8Array = new Uint8Array(binary.length);

  for (let index: number = 0; index < binary.length; index++) {
    bytes[index] = binary.charCodeAt(index);
  }

  return bytes;
};

export const encodeYDocState: (document: Y.Doc) => string = (
  document: Y.Doc,
): string => {
  return bytesToBase64(Y.encodeStateAsUpdate(document));
};

export const createYDocFromState: (
  state: string | null | undefined,
) => Y.Doc = (state: string | null | undefined): Y.Doc => {
  const document: Y.Doc = new Y.Doc();

  if (state) {
    Y.applyUpdate(document, base64ToBytes(state), SERVER_ORIGIN);
  }

  return document;
};

// ---- people mentioned --------------------------------------------------------

/*
 * The ids of the people mentioned in the document, each once, in the order
 * they are first mentioned. An id that is no id is left out.
 */
export const getMentionedIds: (document: DocumentNode) => Array<string> = (
  document: DocumentNode,
): Array<string> => {
  const ids: Array<string> = [];

  walkDocument(document, (node: DocumentNode): void => {
    if (node.type !== DocumentNodeType.Mention) {
      return;
    }

    const id: unknown = node.attrs?.["id"];

    if (typeof id !== "string" || !ObjectID.isValidUUID(id.trim())) {
      return;
    }

    const normalized: string = id.trim().toLowerCase();

    if (!ids.includes(normalized)) {
      ids.push(normalized);
    }
  });

  return ids;
};

// A Yjs update, read: what it adds (structs) and what it deletes (ds).
export type DecodedYjsUpdate = ReturnType<typeof Y.decodeUpdate>;

const toIdKey: (id: Y.ID) => string = (id: Y.ID): string => {
  return `${id.client}:${id.clock}`;
};

/*
 * The ids of the people an edit mentions anew: the mentions the update
 * itself puts in the document (#13703). The editor writes a mention as one
 * XmlElement named "mention", with its person's id as that element's "id"
 * attribute in the same update, so who an edit mentions is read from the
 * edit alone, without the document:
 *
 *   - an update that only types text, or changes a mention already in the
 *     document, mentions nobody anew;
 *   - a mention the update puts in and takes away again is no mention;
 *   - an id that is no id is left out.
 *
 * Each id once, in lower case, in the order the update holds them. Takes
 * the update, or the update already read; empty for anything that is no
 * update.
 */
export const getMentionedIdsInsertedBy: (
  update: Uint8Array | DecodedYjsUpdate,
) => Array<string> = (update: Uint8Array | DecodedYjsUpdate): Array<string> => {
  let decoded: DecodedYjsUpdate;

  // A Buffer of another realm is no Uint8Array of this one: any view of bytes.
  if (ArrayBuffer.isView(update)) {
    try {
      decoded = Y.decodeUpdate(update as Uint8Array);
    } catch {
      return [];
    }
  } else {
    decoded = update as DecodedYjsUpdate;
  }

  // The mention elements the update puts in, and keeps.
  const mentionElements: Set<string> = new Set<string>();

  for (const struct of decoded.structs) {
    if (
      struct instanceof Y.Item &&
      struct.content instanceof Y.ContentType &&
      struct.content.type instanceof Y.XmlElement &&
      struct.content.type.nodeName === DocumentNodeType.Mention &&
      !Y.isDeleted(decoded.ds, struct.id)
    ) {
      mentionElements.add(toIdKey(struct.id));
    }
  }

  if (mentionElements.size === 0) {
    return [];
  }

  const ids: Array<string> = [];

  // The "id" each of them is given, in the same update.
  for (const struct of decoded.structs) {
    if (
      !(struct instanceof Y.Item) ||
      struct.parentSub !== "id" ||
      !(struct.parent instanceof Y.ID) ||
      !(struct.content instanceof Y.ContentAny) ||
      !mentionElements.has(toIdKey(struct.parent)) ||
      Y.isDeleted(decoded.ds, struct.id)
    ) {
      continue;
    }

    const id: unknown = struct.content.arr[0];

    if (typeof id !== "string" || !ObjectID.isValidUUID(id.trim())) {
      continue;
    }

    const normalized: string = id.trim().toLowerCase();

    if (!ids.includes(normalized)) {
      ids.push(normalized);
    }
  }

  return ids;
};
