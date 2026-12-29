/*
 * WHERE THE COMMENTS BESIDE A POSTMORTEM STAND AS IT IS READ (#16271).
 *
 * A postmortem and its comments are two columns of different lengths: a
 * page of text may have no thread, and the next one ten. Scrolled together
 * they drift apart, and by the eighth page the comments beside the text are
 * about something else. So beside the postmortem the comments scroll by
 * themselves, and follow it: as it scrolls, they scroll along so that the
 * threads of the text on screen are in view.
 *
 * What is here is only the reckoning, in pixels and without a page, so the
 * tests read the same rules the page does (PostmortemCommentsFollower is
 * the part that measures, listens and scrolls):
 *
 *   - getFollowingScrollTop: where the comments stand for a place in the
 *     postmortem;
 *   - getThreadIdsOnScreen: the threads whose words are on screen, marked;
 *   - getThreadsElsewhere and getScrollTopToJump: how many open threads are
 *     above and below what the comments show, and the way to them;
 *   - holdComments, turnToPostmortem and scrollPostmortem: when the
 *     comments follow, and when they are the reader's own.
 */

// A stretch of something that scrolls: how far down it starts and ends, from its beginning.
export interface Stretch {
  top: number;
  bottom: number;
}

export interface ThreadPlace {
  threadId: string;
  // Where it is in the list of comments.
  item: Stretch;
  /*
   * Where its words are in the postmortem, piece by piece as they come:
   * none for a thread on the whole postmortem, or whose words were deleted.
   */
  words: ReadonlyArray<Stretch>;
}

export interface CommentsLayout {
  // The open threads, in the order they are listed.
  threads: ReadonlyArray<ThreadPlace>;
  // How tall the postmortem is.
  documentHeight: number;
  // How much of the comments shows at once, and how tall they are together.
  listHeight: number;
  listContentHeight: number;
}

export type ThreadsDirection = "above" | "below";

// How many open threads are out of view, on either side of what the comments show.
export type ThreadsElsewhere = Readonly<Record<ThreadsDirection, number>>;

export const NO_THREADS_ELSEWHERE: ThreadsElsewhere = { above: 0, below: 0 };

/*
 * How much of a line of the postmortem must show for its words to count as
 * on screen: half of it, so a line all but gone under the header does not.
 */
export const WORDS_SHOWN_PX: number = 8;

/*
 * How much of a thread must show for it to count as in view: the room round
 * it and a line of what it says. Every open thread is either in view or
 * counted above or below, never neither.
 */
export const THREAD_SHOWN_PX: number = 36;

/*
 * How the comments come to where they are going: most of the way in a tenth
 * of a second, then ever slower. Quick enough to keep up with someone who
 * scrolls, slow enough for the eye to see which way they went.
 */
export const GLIDE_MS: number = 80;

const clamp: (value: number, from: number, to: number) => number = (
  value: number,
  from: number,
  to: number,
): number => {
  return Math.min(Math.max(value, from), Math.max(from, to));
};

const heightOf: (stretch: Stretch) => number = (stretch: Stretch): number => {
  return Math.max(0, stretch.bottom - stretch.top);
};

// How far down the comments can be scrolled.
export const getMaxScrollTop: (layout: CommentsLayout) => number = (
  layout: CommentsLayout,
): number => {
  return Math.max(0, layout.listContentHeight - layout.listHeight);
};

const isOnScreen: (thread: ThreadPlace, reading: Stretch) => boolean = (
  thread: ThreadPlace,
  reading: Stretch,
): boolean => {
  return thread.words.some((piece: Stretch): boolean => {
    const shown: number = Math.min(WORDS_SHOWN_PX, heightOf(piece) / 2);

    return (
      piece.bottom - shown >= reading.top && piece.top + shown <= reading.bottom
    );
  });
};

const getThreadsOnScreen: (
  layout: CommentsLayout,
  reading: Stretch,
) => Array<ThreadPlace> = (
  layout: CommentsLayout,
  reading: Stretch,
): Array<ThreadPlace> => {
  return layout.threads.filter((thread: ThreadPlace): boolean => {
    return isOnScreen(thread, reading);
  });
};

/*
 * The threads some of whose words are on screen: in `reading`, the stretch
 * of the postmortem the window shows.
 */
export const getThreadIdsOnScreen: (
  layout: CommentsLayout,
  reading: Stretch,
) => Set<string> = (layout: CommentsLayout, reading: Stretch): Set<string> => {
  return new Set<string>(
    getThreadsOnScreen(layout, reading).map((thread: ThreadPlace): string => {
      return thread.threadId;
    }),
  );
};

/*
 * Where the comments may stand with these threads in view, one or more in
 * the order they are listed: anywhere from `top` to `bottom`. When they are
 * taller than the list together, anywhere that shows nothing but them. The
 * room over the first thread of all is its own: with that one in view, the
 * list stands at its very top.
 */
const getPlacesShowing: (
  layout: CommentsLayout,
  threads: ReadonlyArray<ThreadPlace>,
) => Stretch = (
  layout: CommentsLayout,
  threads: ReadonlyArray<ThreadPlace>,
): Stretch => {
  const first: ThreadPlace = threads[0]!;
  const last: ThreadPlace = threads[threads.length - 1]!;
  // The first of them at the top of the list, and the last of them at its bottom.
  const firstAtTop: number = first === layout.threads[0] ? 0 : first.item.top;
  const lastAtBottom: number = last.item.bottom - layout.listHeight;

  return {
    top: Math.min(firstAtTop, lastAtBottom),
    bottom: Math.max(firstAtTop, lastAtBottom),
  };
};

/*
 * How far a thread's words have come up the window: 0 while they are under
 * its bottom edge, 1 once they are over its top edge.
 */
const getPassed: (thread: ThreadPlace, reading: Stretch) => number = (
  thread: ThreadPlace,
  reading: Stretch,
): number => {
  return clamp(
    (reading.bottom - thread.words[0]!.top) / heightOf(reading),
    0,
    1,
  );
};

/*
 * Where the comments stand for a place in the postmortem.
 *
 * As a thread's words come up the window, its thread comes up the list: the
 * comments that have gone by are above the middle of the list, those still
 * to come below it. So they move only as fast as there are threads to pass
 * - not at all through a page without any - and never back while the
 * postmortem goes on. Then, in the order that matters most last:
 *
 *   - where the postmortem starts, the list stands at its top, and where it
 *     ends, the last thread on its words is in view: over the first window
 *     and the last, the comments ease from the one and into the other;
 *   - every thread whose words are on screen is in view, whenever they fit
 *     in the list together;
 *   - the open thread is in view while its words are on screen.
 *
 * `reading` is the stretch of the postmortem the window shows; it starts
 * above the postmortem (below 0) while the page is not down to it yet.
 */
export const getFollowingScrollTop: (data: {
  layout: CommentsLayout;
  reading: Stretch;
  openThreadId: string | null;
}) => number = (data: {
  layout: CommentsLayout;
  reading: Stretch;
  openThreadId: string | null;
}): number => {
  const { layout, reading, openThreadId } = data;
  const onWords: Array<ThreadPlace> = layout.threads.filter(
    (thread: ThreadPlace): boolean => {
      return thread.words.length > 0;
    },
  );
  const windowHeight: number = heightOf(reading);

  if (onWords.length === 0 || windowHeight <= 0) {
    return 0;
  }

  // The middle of the list on what has gone by, for a window that starts at `from`.
  const getMiddled: (from: number) => number = (from: number): number => {
    const window: Stretch = { top: from, bottom: from + windowHeight };

    return onWords.reduce(
      (middle: number, thread: ThreadPlace): number => {
        return middle + heightOf(thread.item) * getPassed(thread, window);
      },
      onWords[0]!.item.top - layout.listHeight / 2,
    );
  };

  // The last place in the postmortem that still fills the window.
  const lastWindow: number = Math.max(0, layout.documentHeight - windowHeight);
  const easing: number =
    lastWindow > 0 ? Math.min(windowHeight, lastWindow / 2) : windowHeight;
  const lastThreadBottom: number = Math.max(
    ...onWords.map((thread: ThreadPlace): number => {
      return thread.item.bottom;
    }),
  );
  const tooFarAtStart: number = Math.max(0, getMiddled(0));
  const tooLittleAtEnd: number =
    lastWindow > 0
      ? Math.max(
          0,
          lastThreadBottom - layout.listHeight - getMiddled(lastWindow),
        )
      : 0;

  let scrollTop: number =
    getMiddled(reading.top) -
    tooFarAtStart * (1 - clamp(reading.top / easing, 0, 1)) +
    tooLittleAtEnd *
      clamp((reading.top - (lastWindow - easing)) / easing, 0, 1);

  const shown: Array<ThreadPlace> = getThreadsOnScreen(layout, reading);

  if (shown.length > 0) {
    const places: Stretch = getPlacesShowing(layout, shown);
    scrollTop = clamp(scrollTop, places.top, places.bottom);
  }

  const open: ThreadPlace | undefined = shown.find(
    (thread: ThreadPlace): boolean => {
      return thread.threadId === openThreadId;
    },
  );

  if (open) {
    const places: Stretch = getPlacesShowing(layout, [open]);
    scrollTop = clamp(scrollTop, places.top, places.bottom);
  }

  return clamp(scrollTop, 0, getMaxScrollTop(layout));
};

/*
 * Whether the comments, where they stand, show the threads whose words are
 * on screen, as many as fit. While nobody scrolls, that is all that is asked
 * of them: they do not move for every line somebody writes.
 */
export const isShowingThreadsOnScreen: (data: {
  layout: CommentsLayout;
  reading: Stretch;
  scrollTop: number;
}) => boolean = (data: {
  layout: CommentsLayout;
  reading: Stretch;
  scrollTop: number;
}): boolean => {
  const shown: Array<ThreadPlace> = getThreadsOnScreen(
    data.layout,
    data.reading,
  );

  if (shown.length === 0) {
    return true;
  }

  const places: Stretch = getPlacesShowing(data.layout, shown);
  const max: number = getMaxScrollTop(data.layout);

  return (
    data.scrollTop >= clamp(places.top, 0, max) - 1 &&
    data.scrollTop <= clamp(places.bottom, 0, max) + 1
  );
};

// How many open threads are out of view above and below what the comments show.
export const getThreadsElsewhere: (
  layout: CommentsLayout,
  scrollTop: number,
) => ThreadsElsewhere = (
  layout: CommentsLayout,
  scrollTop: number,
): ThreadsElsewhere => {
  let above: number = 0;
  let below: number = 0;

  for (const thread of layout.threads) {
    if (thread.item.bottom - THREAD_SHOWN_PX < scrollTop) {
      above++;
    } else if (
      thread.item.top + THREAD_SHOWN_PX >
      scrollTop + layout.listHeight
    ) {
      below++;
    }
  }

  return above === 0 && below === 0
    ? NO_THREADS_ELSEWHERE
    : { above: above, below: below };
};

/*
 * Where "4 threads below" takes the comments: on to the first thread that
 * is not wholly in view, at the top of the list; "3 threads above", back to
 * the last one that is not, at its bottom. Pressed again and again, it goes
 * through all of them and skips none.
 */
export const getScrollTopToJump: (
  layout: CommentsLayout,
  scrollTop: number,
  direction: ThreadsDirection,
) => number = (
  layout: CommentsLayout,
  scrollTop: number,
  direction: ThreadsDirection,
): number => {
  const shownTo: number = scrollTop + layout.listHeight;
  let target: number = scrollTop;

  if (direction === "below") {
    const next: ThreadPlace | undefined = layout.threads.find(
      (thread: ThreadPlace): boolean => {
        return (
          thread.item.bottom > shownTo + 1 && thread.item.top > scrollTop + 1
        );
      },
    );

    target = next ? next.item.top : scrollTop;
  } else {
    for (const thread of layout.threads) {
      if (thread.item.top < scrollTop - 1 && thread.item.bottom < shownTo - 1) {
        target = thread.item.bottom - layout.listHeight;
      }
    }
  }

  return clamp(target, 0, getMaxScrollTop(layout));
};

/*
 * Where the comments stand with one thread in view: where they are, when it
 * is; else moved by as little as shows it, from its first line on.
 */
export const getScrollTopToShow: (
  layout: CommentsLayout,
  scrollTop: number,
  threadId: string,
) => number = (
  layout: CommentsLayout,
  scrollTop: number,
  threadId: string,
): number => {
  const thread: ThreadPlace | undefined = layout.threads.find(
    (candidate: ThreadPlace): boolean => {
      return candidate.threadId === threadId;
    },
  );

  if (!thread) {
    return scrollTop;
  }

  const places: Stretch = getPlacesShowing(layout, [thread]);
  const isTallerThanTheList: boolean =
    heightOf(thread.item) > layout.listHeight;

  return clamp(
    isTallerThanTheList
      ? thread.item.top
      : clamp(scrollTop, places.top, places.bottom),
    0,
    getMaxScrollTop(layout),
  );
};

/*
 * The first thread in view: the first whose beginning shows, or - inside one
 * taller than the list - that one. Null when none is.
 */
export const getFirstThreadIdInView: (
  layout: CommentsLayout,
  scrollTop: number,
) => string | null = (
  layout: CommentsLayout,
  scrollTop: number,
): string | null => {
  const shownTo: number = scrollTop + layout.listHeight;
  const inView: Array<ThreadPlace> = layout.threads.filter(
    (thread: ThreadPlace): boolean => {
      return (
        thread.item.bottom - THREAD_SHOWN_PX >= scrollTop &&
        thread.item.top + THREAD_SHOWN_PX <= shownTo
      );
    },
  );
  const first: ThreadPlace | undefined =
    inView.find((thread: ThreadPlace): boolean => {
      return thread.item.top >= scrollTop - 1;
    }) || inView[0];

  return first ? first.threadId : null;
};

/*
 * Where the comments stand once what is in them changed - a reply came, a
 * thread was resolved, a box to write in opened - so that the thread being
 * looked at stays where it was on the screen: what came above it slides up
 * out of the way. `threadIds` are the threads to keep in place, the first of
 * them that is still there.
 */
export const getScrollTopInPlace: (data: {
  before: CommentsLayout;
  after: CommentsLayout;
  scrollTop: number;
  threadIds: ReadonlyArray<string | null>;
}) => number = (data: {
  before: CommentsLayout;
  after: CommentsLayout;
  scrollTop: number;
  threadIds: ReadonlyArray<string | null>;
}): number => {
  for (const threadId of data.threadIds) {
    const isIt: (thread: ThreadPlace) => boolean = (
      thread: ThreadPlace,
    ): boolean => {
      return thread.threadId === threadId;
    };
    const was: ThreadPlace | undefined = data.before.threads.find(isIt);
    const is: ThreadPlace | undefined = data.after.threads.find(isIt);

    if (was && is) {
      return clamp(
        data.scrollTop + is.item.top - was.item.top,
        0,
        getMaxScrollTop(data.after),
      );
    }
  }

  return clamp(data.scrollTop, 0, getMaxScrollTop(data.after));
};

/*
 * One step of the way to where the comments are going, `elapsedMs` after the
 * last. From far away they start close by - no further than `reach` - so a
 * hundred threads do not fly past.
 */
export const getGlideStep: (data: {
  from: number;
  to: number;
  elapsedMs: number;
  reach: number;
}) => number = (data: {
  from: number;
  to: number;
  elapsedMs: number;
  reach: number;
}): number => {
  const away: number = clamp(data.from - data.to, -data.reach, data.reach);
  const left: number = away * Math.exp(-Math.max(0, data.elapsedMs) / GLIDE_MS);

  return Math.abs(left) < 1 ? data.to : data.to + left;
};

/*
 * WHETHER THE COMMENTS FOLLOW, OR ARE THE READER'S OWN.
 *
 * They follow until someone scrolls them, presses or writes in them, or
 * opens a thread: then they stay where they are, at once. They follow again
 * when the postmortem is scrolled by the reader - not when it moves by
 * itself: on the way to a thread's words, or as others write in it. So the
 * scroll counts only once the reader has turned back to the postmortem: a
 * wheel, a press or a key there, since the comments were last theirs.
 */
export interface FollowState {
  isFollowing: boolean;
  hasTurnedBack: boolean;
}

export const FOLLOWING: FollowState = {
  isFollowing: true,
  hasTurnedBack: true,
};

const HELD: FollowState = { isFollowing: false, hasTurnedBack: false };

// The comments were scrolled, pressed or written in, or a thread was opened.
export const holdComments: () => FollowState = (): FollowState => {
  return HELD;
};

// A wheel, a press or a key anywhere but in the comments.
export const turnToPostmortem: (state: FollowState) => FollowState = (
  state: FollowState,
): FollowState => {
  return state.hasTurnedBack ? state : { ...state, hasTurnedBack: true };
};

/*
 * The postmortem scrolled. The comments stay with a reply half written,
 * whatever is scrolled: its box does not leave whoever is writing it.
 */
export const scrollPostmortem: (
  state: FollowState,
  data: { isWritingInComments: boolean },
) => FollowState = (
  state: FollowState,
  data: { isWritingInComments: boolean },
): FollowState => {
  return state.hasTurnedBack && !data.isWritingInComments ? FOLLOWING : state;
};
