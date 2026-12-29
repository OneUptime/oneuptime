import IncidentPostmortemComment from "Common/Models/DatabaseModels/IncidentPostmortemComment";

/*
 * A POSTMORTEM'S COMMENTS AS THREADS (#12073): each comment that starts a
 * thread with its replies, oldest first, and the threads in the order they
 * are read - the open ones on words of the postmortem in the order the words
 * come, then the open ones on the whole postmortem (or whose words were
 * deleted), oldest first, then the resolved ones, last resolved first.
 * Pure, so the panel and its tests read one order.
 */

export interface PostmortemCommentThread {
  root: IncidentPostmortemComment;
  replies: Array<IncidentPostmortemComment>;
  isResolved: boolean;
  // Where its words are in the postmortem; null when it has none there.
  position: number | null;
}

export interface PostmortemCommentThreads {
  open: Array<PostmortemCommentThread>;
  resolved: Array<PostmortemCommentThread>;
}

const idOf: (value: unknown) => string = (value: unknown): string => {
  if (!value) {
    return "";
  }

  if (
    typeof value === "object" &&
    "_id" in (value as Record<string, unknown>)
  ) {
    return String((value as { _id: unknown })._id).toLowerCase();
  }

  return String(value).toLowerCase();
};

const timeOf: (date: Date | string | undefined) => number = (
  date: Date | string | undefined,
): number => {
  if (!date) {
    return 0;
  }

  const time: number = new Date(date).getTime();
  return Number.isNaN(time) ? 0 : time;
};

export const groupCommentThreads: (data: {
  comments: Array<IncidentPostmortemComment>;
  positions: ReadonlyMap<string, number>;
}) => PostmortemCommentThreads = (data: {
  comments: Array<IncidentPostmortemComment>;
  positions: ReadonlyMap<string, number>;
}): PostmortemCommentThreads => {
  const roots: Map<string, PostmortemCommentThread> = new Map<
    string,
    PostmortemCommentThread
  >();
  const replies: Array<IncidentPostmortemComment> = [];

  for (const comment of data.comments) {
    const id: string = idOf(comment._id || comment.id);

    if (!id) {
      continue;
    }

    if (comment.threadId) {
      replies.push(comment);
      continue;
    }

    roots.set(id, {
      root: comment,
      replies: [],
      isResolved: Boolean(comment.isResolved),
      position: data.positions.has(id) ? data.positions.get(id)! : null,
    });
  }

  for (const reply of replies) {
    const thread: PostmortemCommentThread | undefined = roots.get(
      idOf(reply.threadId),
    );

    // A reply whose thread is gone (deleted) is gone with it.
    if (thread) {
      thread.replies.push(reply);
    }
  }

  for (const thread of roots.values()) {
    thread.replies.sort(
      (a: IncidentPostmortemComment, b: IncidentPostmortemComment): number => {
        return timeOf(a.createdAt) - timeOf(b.createdAt);
      },
    );
  }

  const all: Array<PostmortemCommentThread> = Array.from(roots.values());

  const open: Array<PostmortemCommentThread> = all
    .filter((thread: PostmortemCommentThread): boolean => {
      return !thread.isResolved;
    })
    .sort((a: PostmortemCommentThread, b: PostmortemCommentThread): number => {
      if (a.position !== null && b.position !== null) {
        return a.position - b.position;
      }

      if (a.position !== null) {
        return -1;
      }

      if (b.position !== null) {
        return 1;
      }

      return timeOf(a.root.createdAt) - timeOf(b.root.createdAt);
    });

  const resolved: Array<PostmortemCommentThread> = all
    .filter((thread: PostmortemCommentThread): boolean => {
      return thread.isResolved;
    })
    .sort((a: PostmortemCommentThread, b: PostmortemCommentThread): number => {
      return timeOf(b.root.resolvedAt) - timeOf(a.root.resolvedAt);
    });

  return { open: open, resolved: resolved };
};

const nameOf: (
  user: { name?: unknown; email?: unknown } | null | undefined,
) => string = (
  user: { name?: unknown; email?: unknown } | null | undefined,
): string => {
  return String(user?.name || user?.email || "");
};

// Everything of a comment that is drawn, or used when it is changed.
const getContents: (comment: IncidentPostmortemComment) => string = (
  comment: IncidentPostmortemComment,
): string => {
  return JSON.stringify([
    idOf(comment._id || comment.id),
    comment.note || "",
    comment.quotedText || "",
    (comment.mentionedUserIds || []).map(String),
    Boolean(comment.isResolved),
    timeOf(comment.resolvedAt),
    nameOf(comment.resolvedByUser),
    timeOf(comment.editedAt),
    timeOf(comment.createdAt),
    idOf(comment.createdByUserId?.toString()),
    nameOf(comment.createdByUser),
  ]);
};

const isUnchanged: (
  before: PostmortemCommentThread,
  now: PostmortemCommentThread,
) => boolean = (
  before: PostmortemCommentThread,
  now: PostmortemCommentThread,
): boolean => {
  return (
    before.isResolved === now.isResolved &&
    // Where its words are only orders the threads; whether it has any is drawn.
    (before.position === null) === (now.position === null) &&
    before.replies.length === now.replies.length &&
    [before.root, ...before.replies].every(
      (comment: IncidentPostmortemComment, index: number): boolean => {
        const other: IncidentPostmortemComment = [now.root, ...now.replies][
          index
        ]!;

        return comment === other || getContents(comment) === getContents(other);
      },
    )
  );
};

/*
 * The threads as they are now, each one nobody touched still the object it
 * was: the comments are read again whole for every change (usePostmortemComments),
 * and only the threads that did change are drawn again (#16271).
 */
export const keepUnchangedThreads: (
  before: PostmortemCommentThreads,
  now: PostmortemCommentThreads,
) => PostmortemCommentThreads = (
  before: PostmortemCommentThreads,
  now: PostmortemCommentThreads,
): PostmortemCommentThreads => {
  const known: Map<string, PostmortemCommentThread> = new Map<
    string,
    PostmortemCommentThread
  >(
    [...before.open, ...before.resolved].map(
      (thread: PostmortemCommentThread): [string, PostmortemCommentThread] => {
        return [idOf(thread.root._id || thread.root.id), thread];
      },
    ),
  );

  const keep: (thread: PostmortemCommentThread) => PostmortemCommentThread = (
    thread: PostmortemCommentThread,
  ): PostmortemCommentThread => {
    const was: PostmortemCommentThread | undefined = known.get(
      idOf(thread.root._id || thread.root.id),
    );

    return was && isUnchanged(was, thread) ? was : thread;
  };

  return { open: now.open.map(keep), resolved: now.resolved.map(keep) };
};

/*
 * Whether the same threads are on the postmortem's words in the same order.
 * Every letter typed in it moves the words after it, and changes nothing
 * about the discussion.
 */
export const hasSameThreadOrder: (
  before: ReadonlyMap<string, number>,
  now: ReadonlyMap<string, number>,
) => boolean = (
  before: ReadonlyMap<string, number>,
  now: ReadonlyMap<string, number>,
): boolean => {
  const inOrder: (positions: ReadonlyMap<string, number>) => Array<string> = (
    positions: ReadonlyMap<string, number>,
  ): Array<string> => {
    return Array.from(positions.entries())
      .sort((a: [string, number], b: [string, number]): number => {
        return a[1] - b[1];
      })
      .map(([threadId]: [string, number]): string => {
        return threadId;
      });
  };

  return (
    before.size === now.size && inOrder(before).join() === inOrder(now).join()
  );
};
