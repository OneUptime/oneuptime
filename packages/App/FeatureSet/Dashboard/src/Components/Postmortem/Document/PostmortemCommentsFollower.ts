import {
  CommentsLayout,
  FOLLOWING,
  FollowState,
  getFirstThreadIdInView,
  getFollowingScrollTop,
  getGlideStep,
  getMaxScrollTop,
  getScrollTopInPlace,
  getScrollTopToJump,
  getScrollTopToShow,
  getThreadIdsOnScreen,
  getThreadsElsewhere,
  holdComments,
  isShowingThreadsOnScreen,
  NO_THREADS_ELSEWHERE,
  scrollPostmortem,
  Stretch,
  ThreadPlace,
  ThreadsDirection,
  ThreadsElsewhere,
  turnToPostmortem,
} from "./PostmortemCommentsFollow";
import { COMMENT_THREAD_ATTRIBUTE } from "Common/UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import {
  FOCUSABLE_CONTROL_SELECTOR,
  prefersReducedMotion,
} from "Common/UI/Utils/BringIntoView";

/*
 * THE COMMENTS BESIDE A POSTMORTEM, SCROLLED ALONG WITH IT (#16271).
 *
 * What PostmortemCommentsFollow reckons, done on the page: it measures where
 * each thread and its words are, listens to what scrolls and to what the
 * reader does, scrolls the comments, marks the threads whose words are on
 * screen (ON_SCREEN_ATTRIBUTE) and counts the open threads out of view.
 *
 * Only while the comments are beside the postmortem and scroll by
 * themselves. Under it, on a narrow window, they are a part of the page like
 * any other: nothing moves, nothing is marked, nothing is counted.
 *
 * It has to keep up with 200 threads on 22 pages, so:
 *
 *   - places are measured once and kept until something changed: the
 *     postmortem was edited, a thread was drawn anew, a box changed its
 *     size. A frame of scrolling reads two boxes, not four hundred;
 *   - at most one update a frame, however many events come in one;
 *   - the marks are set on the page as they are, outside React: no thread
 *     is drawn again for a scroll.
 */

// On a thread's item: "true" while its words are on screen, beside the postmortem.
export const ON_SCREEN_ATTRIBUTE: string = "data-on-screen";

// On the box they scroll in: "true" while there is more past its top, and past its bottom.
export const MORE_ABOVE_ATTRIBUTE: string = "data-more-above";
export const MORE_BELOW_ATTRIBUTE: string = "data-more-below";

/*
 * How long the postmortem rests before the comments change for someone who
 * asked for less motion: they do not move beside text that is moving, and
 * then are there at once.
 */
export const REST_MS: number = 150;

// The first step of a glide: a frame.
const FRAME_MS: number = 16;

const SCROLLING_OVERFLOW_PATTERN: RegExp = /auto|scroll|overlay/;

// An attribute as the page's styles read it: "true", "false", or not there at all. Set only when it changes.
const setMark: (
  element: HTMLElement,
  name: string,
  isMarked: boolean | null,
) => void = (
  element: HTMLElement,
  name: string,
  isMarked: boolean | null,
): void => {
  const mark: string | null = isMarked === null ? null : String(isMarked);

  if (element.getAttribute(name) === mark) {
    return;
  }

  if (mark === null) {
    element.removeAttribute(name);
  } else {
    element.setAttribute(name, mark);
  }
};

const TEXT_BOX_SELECTOR: string = "textarea, input, [contenteditable='true']";

export interface FollowerParts {
  // What holds the postmortem's words.
  getDocument: () => HTMLElement | null;
  // The box the comments scroll in, what is in it, and the open threads among that.
  getList: () => HTMLElement | null;
  getContent: () => HTMLElement | null;
  getThreads: () => HTMLElement | null;
  // The part of the window the postmortem is read in: under what covers its top.
  getReadingBox: () => Stretch;
}

class PostmortemCommentsFollower {
  private parts: FollowerParts;
  private state: FollowState = FOLLOWING;

  // Where everything is, as last measured; null where the comments do not scroll by themselves.
  private layout: CommentsLayout | null = null;
  private items: Map<string, HTMLElement> = new Map<string, HTMLElement>();
  private isMeasured: boolean = false;

  // Where the comments stand: as this last scrolled them, or found them scrolled.
  private scrollTop: number = 0;

  /*
   * Just drawn, and nobody has done anything yet: the comments are put in
   * their place, not moved there, while what is in them still loads.
   */
  private isNew: boolean = true;
  // Following, and on the way to where the postmortem now is.
  private isCatchingUp: boolean = false;
  // On the way to a thread that was asked for.
  private destination: number | null = null;

  private openThreadId: string | null = null;
  private frame: number | null = null;
  private steppedAt: number | null = null;
  private restTimer: ReturnType<typeof setTimeout> | null = null;

  private elsewhere: ThreadsElsewhere = NO_THREADS_ELSEWHERE;
  private subscribers: Set<() => void> = new Set<() => void>();

  public constructor(parts: FollowerParts) {
    this.parts = parts;
  }

  /*
   * Listens from now until what it returns is called. The panel says when
   * its threads are others or in another order (refresh), first of all when
   * they are there; anything that only changes a size is seen from here.
   */
  public start(): () => void {
    const quietly: AddEventListenerOptions = { capture: true, passive: true };

    // Heard on the way down, so what scrolls or stops an event is heard too.
    window.addEventListener("scroll", this.onScroll, quietly);
    window.addEventListener("wheel", this.onAct, quietly);
    window.addEventListener("pointerdown", this.onAct, quietly);
    window.addEventListener("keydown", this.onAct, quietly);
    window.addEventListener("focusin", this.onFocus, quietly);
    window.addEventListener("resize", this.onResize);

    const sizes: ResizeObserver | null =
      typeof ResizeObserver === "function"
        ? new ResizeObserver(this.onSizeChange)
        : null;
    const edits: MutationObserver | null =
      typeof MutationObserver === "function"
        ? new MutationObserver(this.onEdit)
        : null;
    const documentElement: HTMLElement | null = this.parts.getDocument();

    for (const element of [
      documentElement,
      this.parts.getList(),
      this.parts.getContent(),
    ]) {
      if (element) {
        sizes?.observe(element);
      }
    }

    if (documentElement) {
      edits?.observe(documentElement, {
        childList: true,
        characterData: true,
        subtree: true,
      });
    }

    return (): void => {
      window.removeEventListener("scroll", this.onScroll, quietly);
      window.removeEventListener("wheel", this.onAct, quietly);
      window.removeEventListener("pointerdown", this.onAct, quietly);
      window.removeEventListener("keydown", this.onAct, quietly);
      window.removeEventListener("focusin", this.onFocus, quietly);
      window.removeEventListener("resize", this.onResize);
      sizes?.disconnect();
      edits?.disconnect();
      this.stopMoving();

      if (this.frame !== null) {
        window.cancelAnimationFrame(this.frame);
        this.frame = null;
      }
    };
  }

  // The threads changed: what is looked at stays in place, before it is painted.
  public refresh(): void {
    this.isMeasured = false;
    this.update(null);
  }

  // The postmortem went full screen, or came back: the comments are put in their place anew.
  public realign(): void {
    this.isNew = true;
    this.refresh();
  }

  // The thread that is open, or none.
  public setOpenThread(threadId: string | null): void {
    this.openThreadId = threadId;
  }

  /*
   * A thread was opened from its words: it is brought into view, and the
   * comments stay with it. False where the comments do not scroll by
   * themselves, and the page has to.
   */
  public showThread(threadId: string): boolean {
    const layout: CommentsLayout | null = this.getLayout();

    if (!layout) {
      return false;
    }

    const isNew: boolean = this.isNew;

    this.hold();
    this.isNew = isNew;
    this.destination = getScrollTopToShow(layout, this.scrollTop, threadId);
    this.update(null);

    return true;
  }

  /*
   * "4 threads below", "3 threads above": the comments go on to them, and
   * stay there. For the keyboard (`takesFocus`), once there are none left
   * that way the focus goes along, for the button it was on goes away.
   */
  public jump(direction: ThreadsDirection, takesFocus: boolean): void {
    const layout: CommentsLayout | null = this.getLayout();

    if (!layout) {
      return;
    }

    const target: number = getScrollTopToJump(
      layout,
      this.scrollTop,
      direction,
    );

    if (takesFocus && getThreadsElsewhere(layout, target)[direction] === 0) {
      this.focusThreadAt(layout, target);
    }

    this.hold();
    this.destination = target;
    this.update(null);
  }

  // The focus to the first thread in view, where Tab goes into the comments; whether there was one.
  public focusThreadInView(): boolean {
    const layout: CommentsLayout | null = this.getLayout();

    return Boolean(layout && this.focusThreadAt(layout, this.scrollTop));
  }

  public subscribe: (subscriber: () => void) => () => void = (
    subscriber: () => void,
  ): (() => void) => {
    this.subscribers.add(subscriber);

    return (): void => {
      this.subscribers.delete(subscriber);
    };
  };

  // How many open threads are out of view: the same object until that changes.
  public getElsewhere: () => ThreadsElsewhere = (): ThreadsElsewhere => {
    return this.elsewhere;
  };

  // ---- what is heard ---------------------------------------------------

  // A wheel, a press or a key: in the comments they are the reader's own, anywhere else not.
  private onAct: (event: Event) => void = (event: Event): void => {
    this.isNew = false;

    if (this.isInComments(event.target)) {
      this.hold();
    } else {
      this.state = turnToPostmortem(this.state);
    }
  };

  private onFocus: (event: Event) => void = (event: Event): void => {
    if (this.isInComments(event.target)) {
      this.hold();
    }
  };

  private onScroll: (event: Event) => void = (event: Event): void => {
    const list: HTMLElement | null = this.parts.getList();
    const documentElement: HTMLElement | null = this.parts.getDocument();
    const scrolled: EventTarget | null = event.target;

    if (list && scrolled === list) {
      // By its scrollbar, by the browser to what it found: not by this.
      if (this.isScrolledByOthers(list)) {
        this.hold();
        this.scrollTop = list.scrollTop;
        this.schedule();
      }

      return;
    }

    if (
      !documentElement ||
      !(scrolled instanceof Node) ||
      !scrolled.contains(documentElement)
    ) {
      return;
    }

    this.state = scrollPostmortem(this.state, {
      isWritingInComments:
        !this.state.isFollowing && this.isWritingInComments(),
    });
    this.follow(true);
    this.schedule();
  };

  private onEdit: () => void = (): void => {
    this.isMeasured = false;
    this.follow(false);
    this.schedule();
  };

  private onResize: () => void = (): void => {
    this.isMeasured = false;
    this.follow(false);
    this.schedule();
  };

  // Sizes changed after what is drawn was measured: put right before it is painted.
  private onSizeChange: () => void = (): void => {
    const list: HTMLElement | null = this.parts.getList();
    const documentElement: HTMLElement | null = this.parts.getDocument();

    if (
      this.isMeasured &&
      this.layout &&
      list &&
      documentElement &&
      this.layout.listHeight === list.clientHeight &&
      this.layout.listContentHeight === list.scrollHeight &&
      this.layout.documentHeight ===
        documentElement.getBoundingClientRect().height
    ) {
      return;
    }

    this.follow(false);
    this.refresh();
  };

  // ---- what is done ----------------------------------------------------

  // The comments stay where they are, as of now.
  private hold(): void {
    this.state = holdComments();
    this.isNew = false;
    this.stopMoving();
  }

  private stopMoving(): void {
    this.destination = null;
    this.isCatchingUp = false;
    this.steppedAt = null;

    if (this.restTimer !== null) {
      clearTimeout(this.restTimer);
      this.restTimer = null;
    }
  }

  /*
   * The postmortem moved under the reader. Scrolled, the comments go along;
   * edited, they move only once the threads on screen would be out of view
   * (update). For someone who asked for less motion, neither before it rests.
   */
  private follow(isScrolled: boolean): void {
    if (!this.state.isFollowing) {
      return;
    }

    if (this.isNew || !prefersReducedMotion()) {
      this.isCatchingUp = this.isCatchingUp || isScrolled;
      return;
    }

    if (this.restTimer !== null) {
      clearTimeout(this.restTimer);
    }

    this.restTimer = setTimeout((): void => {
      const layout: CommentsLayout | null = this.getLayout();

      this.restTimer = null;
      this.isCatchingUp = Boolean(layout && !this.isShowingWhatIsRead(layout));
      this.schedule();
    }, REST_MS);
  }

  private schedule(): void {
    if (this.frame === null) {
      this.frame = window.requestAnimationFrame(this.onFrame);
    }
  }

  private onFrame: (now: number) => void = (now: number): void => {
    this.frame = null;
    this.update(now);
  };

  // Everything as it should be now; `now` is the frame's time, null between frames.
  private update(now: number | null): void {
    const layout: CommentsLayout | null = this.getLayout();

    if (!layout) {
      this.markThreads(null);
      this.markEdges(null);
      this.publish(NO_THREADS_ELSEWHERE);
      return;
    }

    const target: number | null = this.getTarget(layout);

    if (target !== null) {
      this.moveTowards(target, layout, now);
    }

    this.markThreads(getThreadIdsOnScreen(layout, this.getReading()));
    this.markEdges(layout);
    this.publish(getThreadsElsewhere(layout, this.scrollTop));
  }

  // Where the comments are going; null when they stay.
  private getTarget(layout: CommentsLayout): number | null {
    if (this.destination !== null) {
      return this.destination;
    }

    if (
      !this.state.isFollowing ||
      (!this.isNew &&
        !this.isCatchingUp &&
        (prefersReducedMotion() || this.isShowingWhatIsRead(layout)))
    ) {
      return null;
    }

    return getFollowingScrollTop({
      layout: layout,
      reading: this.getReading(),
      openThreadId: this.openThreadId,
    });
  }

  private moveTowards(
    target: number,
    layout: CommentsLayout,
    now: number | null,
  ): void {
    const isAtOnce: boolean = this.isNew || prefersReducedMotion();

    if (!isAtOnce && now === null) {
      this.schedule();
      return;
    }

    const next: number = isAtOnce
      ? target
      : getGlideStep({
          from: this.scrollTop,
          to: target,
          elapsedMs:
            now !== null && this.steppedAt !== null
              ? now - this.steppedAt
              : FRAME_MS,
          reach: layout.listHeight,
        });

    this.scrollTo(next);

    if (next === target) {
      this.stopMoving();
      return;
    }

    this.steppedAt = now;
    this.schedule();
  }

  private scrollTo(scrollTop: number): void {
    const list: HTMLElement | null = this.parts.getList();

    this.scrollTop = scrollTop;

    if (list && Math.abs(list.scrollTop - scrollTop) >= 0.5) {
      list.scrollTop = scrollTop;
    }
  }

  private markThreads(onScreen: ReadonlySet<string> | null): void {
    for (const [threadId, item] of this.items) {
      setMark(
        item,
        ON_SCREEN_ATTRIBUTE,
        onScreen ? onScreen.has(threadId) : null,
      );
    }
  }

  private markEdges(layout: CommentsLayout | null): void {
    const list: HTMLElement | null = this.parts.getList();

    if (!list) {
      return;
    }

    setMark(list, MORE_ABOVE_ATTRIBUTE, layout ? this.scrollTop > 1 : null);
    setMark(
      list,
      MORE_BELOW_ATTRIBUTE,
      layout ? this.scrollTop < getMaxScrollTop(layout) - 1 : null,
    );
  }

  private publish(elsewhere: ThreadsElsewhere): void {
    if (
      elsewhere.above === this.elsewhere.above &&
      elsewhere.below === this.elsewhere.below
    ) {
      return;
    }

    this.elsewhere = elsewhere;

    for (const subscriber of Array.from(this.subscribers)) {
      subscriber();
    }
  }

  private focusThreadAt(layout: CommentsLayout, scrollTop: number): boolean {
    const threadId: string | null = getFirstThreadIdInView(layout, scrollTop);
    const control: HTMLElement | null | undefined = threadId
      ? this.items
          .get(threadId)
          ?.querySelector<HTMLElement>(FOCUSABLE_CONTROL_SELECTOR)
      : null;

    control?.focus({ preventScroll: true });

    return Boolean(control);
  }

  // ---- what is read off the page ---------------------------------------

  private isInComments(target: EventTarget | null): boolean {
    const list: HTMLElement | null = this.parts.getList();

    return Boolean(list && target instanceof Node && list.contains(target));
  }

  // A reply or an edit in the comments: a box that has the focus, or something in it.
  private isWritingInComments(): boolean {
    const list: HTMLElement | null = this.parts.getList();

    return Array.from(
      list?.querySelectorAll<HTMLElement>(TEXT_BOX_SELECTOR) || [],
    ).some((box: HTMLElement): boolean => {
      return (
        box === document.activeElement ||
        String((box as HTMLTextAreaElement).value || "").trim() !== ""
      );
    });
  }

  /*
   * Whether the comments are not where this left them - nor at their end,
   * where the browser keeps them when what is in them gets shorter.
   */
  private isScrolledByOthers(list: HTMLElement): boolean {
    const scrollTop: number = list.scrollTop;

    return (
      Math.abs(scrollTop - this.scrollTop) > 1 &&
      !(
        scrollTop < this.scrollTop &&
        scrollTop >= list.scrollHeight - list.clientHeight - 1
      )
    );
  }

  // The stretch of the postmortem that is on screen.
  private getReading(): Stretch {
    const box: Stretch = this.parts.getReadingBox();
    const start: number =
      this.parts.getDocument()?.getBoundingClientRect().top || 0;

    return { top: box.top - start, bottom: box.bottom - start };
  }

  private isShowingWhatIsRead(layout: CommentsLayout): boolean {
    return isShowingThreadsOnScreen({
      layout: layout,
      reading: this.getReading(),
      scrollTop: this.scrollTop,
    });
  }

  /*
   * Where everything is: measured anew when something changed, the comments
   * then scrolled so that what is looked at - the thread being written in,
   * the open one, else the first in view - did not move.
   */
  private getLayout(): CommentsLayout | null {
    if (this.isMeasured) {
      return this.layout;
    }

    const list: HTMLElement | null = this.parts.getList();
    const before: CommentsLayout | null = this.layout;
    const after: CommentsLayout | null = this.measure();

    this.layout = after;
    this.isMeasured = true;

    if (!list || !after) {
      return after;
    }

    if (!before || this.isScrolledByOthers(list)) {
      this.scrollTop = list.scrollTop;
    }

    if (!before) {
      // Beside the postmortem for the first time: nobody has seen the comments anywhere else.
      this.isNew = true;
    } else {
      const from: number = this.scrollTop;
      const inView: Set<string> = new Set<string>(
        before.threads
          .filter((thread: ThreadPlace): boolean => {
            return (
              thread.item.bottom > from &&
              thread.item.top < from + before.listHeight
            );
          })
          .map((thread: ThreadPlace): string => {
            return thread.threadId;
          }),
      );
      const kept: number = getScrollTopInPlace({
        before: before,
        after: after,
        scrollTop: from,
        threadIds: [
          this.getFocusedThreadId(list),
          this.openThreadId,
          getFirstThreadIdInView(before, from),
        ].filter((threadId: string | null): boolean => {
          return threadId !== null && inView.has(threadId);
        }),
      });

      if (this.destination !== null) {
        this.destination += kept - from;
      }

      this.scrollTo(kept);
    }

    return after;
  }

  private getFocusedThreadId(list: HTMLElement): string | null {
    const focused: Element | null = document.activeElement;

    if (!focused || !list.contains(focused)) {
      return null;
    }

    return (
      focused.closest<HTMLElement>("[data-thread-id]")?.dataset["threadId"] ||
      null
    );
  }

  private measure(): CommentsLayout | null {
    const list: HTMLElement | null = this.parts.getList();
    const documentElement: HTMLElement | null = this.parts.getDocument();
    const previousItems: Map<string, HTMLElement> = this.items;

    this.items = new Map<string, HTMLElement>();

    if (
      !list ||
      !documentElement ||
      list.clientHeight <= 0 ||
      !SCROLLING_OVERFLOW_PATTERN.test(window.getComputedStyle(list).overflowY)
    ) {
      // Beside the postmortem until now: what was marked is let go (markThreads).
      this.items = previousItems;
      return null;
    }

    const documentBox: DOMRect = documentElement.getBoundingClientRect();
    const words: Map<string, Array<Stretch>> = new Map<
      string,
      Array<Stretch>
    >();

    for (const element of Array.from(
      documentElement.querySelectorAll(`[${COMMENT_THREAD_ATTRIBUTE}]`),
    )) {
      const threadId: string = String(
        element.getAttribute(COMMENT_THREAD_ATTRIBUTE),
      ).toLowerCase();
      const box: DOMRect = element.getBoundingClientRect();
      const pieces: Array<Stretch> = words.get(threadId) || [];

      pieces.push({
        top: box.top - documentBox.top,
        bottom: box.bottom - documentBox.top,
      });
      words.set(threadId, pieces);
    }

    const start: number = list.getBoundingClientRect().top - list.scrollTop;
    const threads: Array<ThreadPlace> = [];

    for (const item of Array.from(this.parts.getThreads()?.children || [])) {
      const threadId: string | undefined =
        item instanceof HTMLElement ? item.dataset["threadId"] : undefined;

      if (!threadId) {
        continue;
      }

      const box: DOMRect = item.getBoundingClientRect();

      this.items.set(threadId, item as HTMLElement);
      threads.push({
        threadId: threadId,
        item: { top: box.top - start, bottom: box.bottom - start },
        words: words.get(threadId) || [],
      });
    }

    return {
      threads: threads,
      documentHeight: documentBox.height,
      listHeight: list.clientHeight,
      listContentHeight: list.scrollHeight,
    };
  }
}

export default PostmortemCommentsFollower;
