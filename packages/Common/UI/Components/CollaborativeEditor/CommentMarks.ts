import { COMMENT_THREAD_ATTRIBUTE } from "./CollaborativeEditorExtensions";
import { prefersReducedMotion } from "../../Utils/BringIntoView";
import { Editor } from "@tiptap/core";
import { Mark, MarkType, Node as ProseMirrorNode } from "@tiptap/pm/model";
import { Transaction } from "@tiptap/pm/state";

/*
 * THE WORDS COMMENT THREADS ARE ON, IN THE SHARED DOCUMENT (#12073).
 *
 * Pressing Comment marks the selected words at once with a pending thread
 * (PENDING_THREAD_PREFIX): the mark is in the shared document, so it moves
 * with the words while the comment is written, however much the others
 * type around them. Once the comment is saved, the pending mark becomes the
 * thread's (replaceCommentThread); cancelled, it goes (removeCommentThread).
 * Every change touches only the one thread's mark: words may carry several.
 */

export const COMMENT_MARK_NAME: string = "comment";
export const PENDING_THREAD_PREFIX: string = "pending-";

// What a pending thread's id is: the prefix, when it began (base 36), a count.
const PENDING_THREAD_ID_PATTERN: RegExp = /^pending-[0-9a-z]+-[0-9]+$/;
const BASE_36_PATTERN: RegExp = /^[0-9a-z]+$/;

export interface CommentRange {
  from: number;
  to: number;
}

// Each thread's ranges, in document order.
export const getCommentThreadRanges: (
  document: ProseMirrorNode,
) => Map<string, Array<CommentRange>> = (
  document: ProseMirrorNode,
): Map<string, Array<CommentRange>> => {
  const ranges: Map<string, Array<CommentRange>> = new Map<
    string,
    Array<CommentRange>
  >();

  document.descendants((node: ProseMirrorNode, position: number): boolean => {
    if (!node.isText) {
      return true;
    }

    for (const mark of node.marks) {
      if (mark.type.name !== COMMENT_MARK_NAME) {
        continue;
      }

      const threadId: unknown = mark.attrs["threadId"];

      if (typeof threadId !== "string" || !threadId) {
        continue;
      }

      const list: Array<CommentRange> = ranges.get(threadId) || [];
      const last: CommentRange | undefined = list[list.length - 1];
      const end: number = position + node.nodeSize;

      // A thread's words split over text nodes are one range.
      if (last && last.to === position) {
        last.to = end;
      } else {
        list.push({ from: position, to: end });
      }

      ranges.set(threadId, list);
    }

    return false;
  });

  return ranges;
};

// Where each thread's words start, for ordering threads as the words come.
export const getCommentThreadPositions: (
  document: ProseMirrorNode,
) => Map<string, number> = (document: ProseMirrorNode): Map<string, number> => {
  const positions: Map<string, number> = new Map<string, number>();

  for (const [threadId, ranges] of getCommentThreadRanges(document)) {
    if (ranges.length > 0 && !threadId.startsWith(PENDING_THREAD_PREFIX)) {
      positions.set(threadId, ranges[0]!.from);
    }
  }

  return positions;
};

const getMarkType: (editor: Editor) => MarkType | null = (
  editor: Editor,
): MarkType | null => {
  return editor.schema.marks[COMMENT_MARK_NAME] || null;
};

let pendingCounter: number = 0;

/*
 * Marks the words between `from` and `to` with a new pending thread, and
 * returns its id. Null when there is nothing to mark.
 */
export const addPendingComment: (
  editor: Editor,
  range: CommentRange,
) => string | null = (editor: Editor, range: CommentRange): string | null => {
  const markType: MarkType | null = getMarkType(editor);

  if (!markType || range.from >= range.to) {
    return null;
  }

  pendingCounter++;
  const threadId: string = `${PENDING_THREAD_PREFIX}${Date.now().toString(36)}-${pendingCounter}`;
  const transaction: Transaction = editor.state.tr.addMark(
    range.from,
    range.to,
    markType.create({ threadId: threadId }),
  );

  editor.view.dispatch(transaction);
  return threadId;
};

/*
 * The thread `fromThreadId` marks becomes `toThreadId` - a pending one its
 * saved comment's - on every word it is on. Returns whether it was found.
 */
export const replaceCommentThread: (
  editor: Editor,
  fromThreadId: string,
  toThreadId: string,
) => boolean = (
  editor: Editor,
  fromThreadId: string,
  toThreadId: string,
): boolean => {
  const markType: MarkType | null = getMarkType(editor);
  const ranges: Array<CommentRange> | undefined = getCommentThreadRanges(
    editor.state.doc,
  ).get(fromThreadId);

  if (!markType || !ranges || ranges.length === 0) {
    return false;
  }

  const oldMark: Mark = markType.create({ threadId: fromThreadId });
  const newMark: Mark = markType.create({ threadId: toThreadId });
  let transaction: Transaction = editor.state.tr;

  for (const range of ranges) {
    transaction = transaction
      .removeMark(range.from, range.to, oldMark)
      .addMark(range.from, range.to, newMark);
  }

  editor.view.dispatch(transaction);
  return true;
};

// The thread's mark taken off every word it is on.
export const removeCommentThread: (
  editor: Editor,
  threadId: string,
) => boolean = (editor: Editor, threadId: string): boolean => {
  const markType: MarkType | null = getMarkType(editor);
  const ranges: Array<CommentRange> | undefined = getCommentThreadRanges(
    editor.state.doc,
  ).get(threadId);

  if (!markType || !ranges || ranges.length === 0) {
    return false;
  }

  const mark: Mark = markType.create({ threadId: threadId });
  let transaction: Transaction = editor.state.tr;

  for (const range of ranges) {
    transaction = transaction.removeMark(range.from, range.to, mark);
  }

  editor.view.dispatch(transaction);
  return true;
};

// When a pending thread was started, read from its id; null for a saved one.
export const getPendingCommentStartedAt: (threadId: string) => number | null = (
  threadId: string,
): number | null => {
  if (!threadId.startsWith(PENDING_THREAD_PREFIX)) {
    return null;
  }

  const stamp: string =
    threadId.slice(PENDING_THREAD_PREFIX.length).split("-")[0] || "";

  if (!BASE_36_PATTERN.test(stamp)) {
    return null;
  }

  const time: number = parseInt(stamp, 36);
  return Number.isFinite(time) ? time : null;
};

// Whether a thread id is one addPendingComment made: safe to put in a selector.
export const isPendingCommentThreadId: (threadId: string) => boolean = (
  threadId: string,
): boolean => {
  return PENDING_THREAD_ID_PATTERN.test(threadId);
};

// How long a pending thread may wait for its comment before it counts as left.
export const STALE_PENDING_COMMENT_MS: number = 12 * 60 * 60 * 1000;

/*
 * The pending threads nobody finished - the page was closed while the
 * comment was written - taken off the words they mark. Someone writing a
 * comment right now keeps theirs: only the ones older than `maxAgeMs` go.
 * Returns how many went.
 */
export const removeStalePendingComments: (
  editor: Editor,
  now: number,
  maxAgeMs?: number,
) => number = (
  editor: Editor,
  now: number,
  maxAgeMs: number = STALE_PENDING_COMMENT_MS,
): number => {
  const markType: MarkType | null = getMarkType(editor);

  if (!markType) {
    return 0;
  }

  let transaction: Transaction = editor.state.tr;
  let removed: number = 0;

  for (const [threadId, ranges] of getCommentThreadRanges(editor.state.doc)) {
    const startedAt: number | null = getPendingCommentStartedAt(threadId);

    if (startedAt === null || now - startedAt < maxAgeMs) {
      continue;
    }

    const mark: Mark = markType.create({ threadId: threadId });

    for (const range of ranges) {
      transaction = transaction.removeMark(range.from, range.to, mark);
    }

    removed++;
  }

  if (removed > 0) {
    editor.view.dispatch(transaction);
  }

  return removed;
};

/*
 * How a thread's words, just brought into view, light up for a moment so the
 * eye lands on them (#13590): a stronger amber with a soft ring, held while
 * the view scrolls to them, then fading back to however the words are drawn
 * - highlighted while the thread is open, plain once it is resolved. No
 * last frame is given, so the fade ends on the page's own look for them.
 */
export const REVEALED_WORDS_KEYFRAMES: Array<Keyframe> = [
  {
    offset: 0,
    backgroundColor: "rgba(250, 204, 21, 0.9)",
    boxShadow: "0 0 0 3px rgba(250, 204, 21, 0.45)",
  },
  {
    offset: 0.4,
    backgroundColor: "rgba(250, 204, 21, 0.9)",
    boxShadow: "0 0 0 3px rgba(250, 204, 21, 0.45)",
    easing: "ease-out",
  },
];

export const REVEALED_WORDS_TIMING: KeyframeAnimationOptions = {
  duration: 1600,
};

// A thread's words as the page draws them: every piece, in the order they come.
const getThreadElements: (
  editor: Editor,
  threadId: string,
) => Array<HTMLElement> = (
  editor: Editor,
  threadId: string,
): Array<HTMLElement> => {
  return Array.from(
    editor.view.dom.querySelectorAll<HTMLElement>(
      `[${COMMENT_THREAD_ATTRIBUTE}]`,
    ),
  ).filter((element: HTMLElement): boolean => {
    return element.getAttribute(COMMENT_THREAD_ATTRIBUTE) === threadId;
  });
};

/*
 * Shows a thread's words: the caret moved to them, and the words themselves
 * scrolled into the middle of the view and lit up for a moment
 * (REVEALED_WORDS_KEYFRAMES). For a reader who asks for less motion
 * (prefers-reduced-motion), the view jumps there and nothing flashes: the
 * open thread's words are drawn stronger all the same. Whether the thread
 * has words in the document.
 */
export const revealCommentThread: (
  editor: Editor,
  threadId: string,
) => boolean = (editor: Editor, threadId: string): boolean => {
  const range: CommentRange | undefined = getCommentThreadRanges(
    editor.state.doc,
  ).get(threadId)?.[0];

  if (!range) {
    return false;
  }

  editor.commands.setTextSelection(range.from);

  const isCalm: boolean = prefersReducedMotion();
  let words: Array<HTMLElement> = [];

  try {
    words = getThreadElements(editor, threadId);

    // The words, or - drawn some other way - what their first position is in.
    let element: Element | null = words[0] || null;

    if (!element) {
      const at: { node: globalThis.Node } = editor.view.domAtPos(range.from);
      element = at.node instanceof Element ? at.node : at.node.parentElement;
    }

    if (element && typeof element.scrollIntoView === "function") {
      element.scrollIntoView({
        block: "center",
        behavior: isCalm ? "auto" : "smooth",
      });
    }
  } catch {
    // A position the view does not draw yet: the caret is moved all the same.
  }

  if (!isCalm) {
    for (const element of words) {
      if (typeof element.animate === "function") {
        element.animate(REVEALED_WORDS_KEYFRAMES, REVEALED_WORDS_TIMING);
      }
    }
  }

  return true;
};
