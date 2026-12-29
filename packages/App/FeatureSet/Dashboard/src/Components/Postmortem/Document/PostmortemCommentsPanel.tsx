import PostmortemCommentComposer, {
  POST_COMMENT,
  PostmortemCommentDraft,
  WRITE_A_COMMENT,
} from "./PostmortemCommentComposer";
import PostmortemCommentThreadItem, {
  idOfPostmortemComment,
  PostmortemCommentActions,
  PostmortemCommentClock,
} from "./PostmortemCommentThreadItem";
import {
  groupCommentThreads,
  keepUnchangedThreads,
  PostmortemCommentThread,
  PostmortemCommentThreads,
} from "./PostmortemCommentThreads";
import PostmortemCommentsElsewhere from "./PostmortemCommentsElsewhere";
import { Stretch } from "./PostmortemCommentsFollow";
import PostmortemCommentsFollower from "./PostmortemCommentsFollower";
import { PostmortemCommentsState } from "./usePostmortemComments";
import IncidentPostmortemComment from "Common/Models/DatabaseModels/IncidentPostmortemComment";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { MentionCandidate } from "Common/UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import API from "Common/UI/Utils/API/API";
import { getStickyHeaderHeightInPx } from "Common/UI/Utils/DashboardWidgetLanding";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import useClockTick from "Common/UI/Utils/UseClockTick";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  RefObject,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";

/*
 * THE DISCUSSION OF A POSTMORTEM (#12073).
 *
 * Beside the postmortem on a wide screen, under it otherwise: the threads
 * still open, those on words of the postmortem in the order the words come
 * (each quoting them), then those on the whole postmortem; the resolved ones
 * folded under them. Pressing a thread - its quote, or anywhere on it but
 * its buttons - shows its words in the postmortem, lit up for a moment
 * (#13590); pressing the words opens the thread here. Everything follows
 * what everyone else does, live (usePostmortemComments).
 *
 * Beside the postmortem the threads scroll by themselves, under the title
 * and the box a new comment is written in, and follow it: the threads of the
 * text on screen are in view, marked by a line along their edge, and the
 * others are counted above and below, a press away (#16271,
 * PostmortemCommentsFollower). They stay where the reader put them until the
 * postmortem is scrolled again.
 */

export const COMMENTS_TITLE: string = translationKey("Comments");
export const COMMENT_ON_POSTMORTEM: string = translationKey(
  "Comment on the Postmortem",
);
export const NO_COMMENTS_HELP: string = translationKey(
  "Select words in the postmortem and press Comment, or comment on the whole postmortem.",
);
export const SHOW_RESOLVED: string = translationKey("Show resolved threads");
export const SHOW_COMMENTS: string = translationKey("Show comments");
export const HIDE_COMMENTS: string = translationKey("Hide comments");
export const HIDE_RESOLVED: string = translationKey("Hide resolved threads");
export const DELETE_COMMENT_TITLE: string = translationKey("Delete Comment");
export const DELETE_COMMENT_DESCRIPTION: string = translationKey(
  "Delete your comment “{{excerpt}}”? Replies to it are deleted with it.",
);
export const COMMENTS_DID_NOT_LOAD: string = translationKey(
  "The comments did not load.",
);
export const COMMENT_WAS_NOT_SAVED: string = translationKey(
  "The comment was not saved.",
);
export const OPEN_THREADS_COUNT: { one: string; other: string } = {
  one: translationKey("{{count}} open thread"),
  other: translationKey("{{count}} open threads"),
};

export const POSTMORTEM_COMMENTS_LIST_TEST_ID: string =
  "postmortem-comments-list";

/*
 * Beside the postmortem - on the page from a wide screen (xl), full screen
 * from a laptop's width (lg), as its column is (PostmortemWorkspace) - the
 * panel is as tall as what holds it allows, and in it:
 *
 *   - `list`, the threads, scrolls in `view`. It reaches past the threads on
 *     either side: to the rule between the two columns, 24px away, where the
 *     ones on screen are marked, and 12px into the card's padding, for the
 *     open thread's tint and the scrollbar. On a ground of its own the
 *     browser scrolls it as a layer, without painting it anew;
 *   - `writing`, a new comment being written, stays over it, half a window
 *     tall at most: a long quote never pushes its button out of reach;
 *   - `above` and `below`, the threads elsewhere, keep their place at the
 *     list's edges, a finger tall where there is one, and over the list: the
 *     ring round a focused one reaches past its row.
 */
interface CommentsPanelClassNames {
  writing: string;
  above: string;
  below: string;
  view: string;
  list: string;
}

export const POSTMORTEM_COMMENTS_PANEL_CLASS_NAMES: CommentsPanelClassNames = {
  writing: "xl:max-h-[50dvh] xl:shrink-0 xl:overflow-y-auto",
  above:
    "relative z-10 max-xl:hidden h-7 shrink-0 xl:-mt-4 xl:flex [@media(pointer:coarse)]:h-11",
  below:
    "relative z-10 max-xl:hidden h-6 shrink-0 xl:order-last xl:flex [@media(pointer:coarse)]:h-11",
  view: "xl:relative xl:-me-3 xl:-ms-6 xl:-mt-1 xl:flex xl:min-h-0 xl:flex-1 xl:flex-col",
  list: "peer bg-white xl:min-h-0 xl:flex-1 xl:overflow-y-auto xl:scroll-py-6 xl:pe-3 xl:ps-6 xl:pt-1 xl:[overflow-anchor:none] xl:[scrollbar-width:thin]",
};

export const POSTMORTEM_FULL_SCREEN_COMMENTS_PANEL_CLASS_NAMES: CommentsPanelClassNames =
  {
    writing: "lg:max-h-[50dvh] lg:shrink-0 lg:overflow-y-auto",
    above:
      "relative z-10 max-lg:hidden h-7 shrink-0 lg:-mt-4 lg:flex [@media(pointer:coarse)]:h-11",
    below:
      "relative z-10 max-lg:hidden h-6 shrink-0 lg:order-last lg:flex [@media(pointer:coarse)]:h-11",
    view: "lg:relative lg:-me-3 lg:-ms-6 lg:-mt-1 lg:flex lg:min-h-0 lg:flex-1 lg:flex-col",
    list: "peer bg-white lg:min-h-0 lg:flex-1 lg:overflow-y-auto lg:scroll-py-6 lg:pe-3 lg:ps-6 lg:pt-1 lg:[overflow-anchor:none] lg:[scrollbar-width:thin]",
  };

/*
 * An edge of the list with more behind it fades out, as a side menu's does
 * - drawn over the list rather than as a mask on it: masked, each frame of
 * scrolling cost half as much again.
 */
const FADE_ABOVE_CLASS_NAME: string =
  "pointer-events-none absolute inset-x-0 top-0 h-5 bg-[linear-gradient(to_bottom,var(--ou-surface-primary),transparent)] peer-[:not([data-more-above=true])]:hidden";
const FADE_BELOW_CLASS_NAME: string =
  "pointer-events-none absolute inset-x-0 bottom-0 h-5 bg-[linear-gradient(to_top,var(--ou-surface-primary),transparent)] peer-[:not([data-more-below=true])]:hidden";

const MINUTE_IN_MS: number = 60 * 1000;

export interface PendingCommentQuote {
  text: string;
}

export interface ComponentProps {
  incidentId: ObjectID;
  projectId: ObjectID;
  comments: PostmortemCommentsState;
  positions: ReadonlyMap<string, number>;
  activeThreadId: string | null;
  onSelectThread: (threadId: string | null) => void;
  // Words selected in the postmortem, waiting for the comment that starts their thread.
  pendingQuote: PendingCommentQuote | null;
  onPendingQuoteDone: (threadId: string | null) => void;
  canComment: boolean;
  canResolve: boolean;
  isModerator: boolean;
  currentUserId: string | null;
  getMentionCandidates: (query: string) => Promise<Array<MentionCandidate>>;
  // Hides the discussion; left out where it cannot be hidden.
  onClose?: (() => void) | undefined;
  // The postmortem the comments are beside, and follow.
  documentRef: RefObject<HTMLElement>;
  isFullScreen: boolean;
  // Full screen, what the postmortem scrolls in; on the page it is the window.
  scrollerRef: RefObject<HTMLElement>;
}

interface GivenToPanel {
  incidentId: ObjectID;
  projectId: ObjectID;
  reload: () => Promise<void>;
  onSelectThread: (threadId: string | null) => void;
  documentRef: RefObject<HTMLElement>;
  isFullScreen: boolean;
  scrollerRef: RefObject<HTMLElement>;
}

const excerptOf: (note: string) => string = (note: string): string => {
  const flat: string = note.replace(/\s+/g, " ").trim();
  return flat.length > 60 ? `${flat.slice(0, 59).trimEnd()}…` : flat;
};

const PostmortemCommentsPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isWritingPageComment, setIsWritingPageComment] =
    useState<boolean>(false);
  const [replyingTo, setReplyingTo] = useState<string | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const [isShowingResolved, setIsShowingResolved] = useState<boolean>(false);
  const [toDelete, setToDelete] = useState<IncidentPostmortemComment | null>(
    null,
  );
  const [actionError, setActionError] = useState<string>("");
  const minute: number = Math.floor(
    useClockTick(false).getTime() / MINUTE_IN_MS,
  );

  const listRef: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const contentRef: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const openThreadsRef: RefObject<HTMLOListElement> =
    useRef<HTMLOListElement>(null);

  // What the panel was last given, for what outlives a drawing of it.
  const given: GivenToPanel = {
    incidentId: props.incidentId,
    projectId: props.projectId,
    reload: props.comments.reload,
    onSelectThread: props.onSelectThread,
    documentRef: props.documentRef,
    isFullScreen: props.isFullScreen,
    scrollerRef: props.scrollerRef,
  };
  const givenRef: MutableRefObject<GivenToPanel> = useRef<GivenToPanel>(given);
  givenRef.current = given;

  /*
   * The thread last pressed here to show its words. It is where the reader
   * is looking already, so it is not scrolled to as well: a second smooth
   * scroll stopped the one taking the postmortem to the words - full screen,
   * where both scrolled the same view, the postmortem did not move (#13590).
   */
  const pressedHereRef: MutableRefObject<string | null> = useRef<string | null>(
    null,
  );

  // The threads beside the postmortem, scrolled along with it.
  const [follower] = useState<PostmortemCommentsFollower>(
    (): PostmortemCommentsFollower => {
      return new PostmortemCommentsFollower({
        getDocument: (): HTMLElement | null => {
          return givenRef.current.documentRef.current;
        },
        getList: (): HTMLElement | null => {
          return listRef.current;
        },
        getContent: (): HTMLElement | null => {
          return contentRef.current;
        },
        getThreads: (): HTMLElement | null => {
          return openThreadsRef.current;
        },
        getReadingBox: (): Stretch => {
          const view: DOMRect | undefined = givenRef.current.isFullScreen
            ? givenRef.current.scrollerRef.current?.getBoundingClientRect()
            : undefined;

          return view
            ? { top: view.top, bottom: view.bottom }
            : {
                top: getStickyHeaderHeightInPx(),
                bottom: window.innerHeight,
              };
        },
      });
    },
  );

  useLayoutEffect(() => {
    return follower.start();
  }, [follower]);

  useLayoutEffect(() => {
    follower.setOpenThread(props.activeThreadId);
  }, [follower, props.activeThreadId]);

  useLayoutEffect(() => {
    follower.realign();
  }, [follower, props.isFullScreen]);

  // The thread opened from its words is brought into view beside them.
  useEffect(() => {
    const list: HTMLElement | null = listRef.current;
    const isPressedHere: boolean =
      pressedHereRef.current === props.activeThreadId;
    pressedHereRef.current = null;

    if (!list || !props.activeThreadId || isPressedHere) {
      return;
    }

    if (follower.showThread(props.activeThreadId)) {
      return;
    }

    // Under the postmortem, on a narrow window: the page goes to it.
    const item: HTMLElement | undefined = Array.from(
      list.querySelectorAll<HTMLElement>("[data-thread-id]"),
    ).find((element: HTMLElement): boolean => {
      return element.dataset["threadId"] === props.activeThreadId;
    });

    if (item && typeof item.scrollIntoView === "function") {
      item.scrollIntoView({ block: "nearest", behavior: "smooth" });
    }
  }, [props.activeThreadId]);

  // Each thread nobody touched stays the one it was, and is not drawn again.
  const threadsRef: MutableRefObject<PostmortemCommentThreads> =
    useRef<PostmortemCommentThreads>({ open: [], resolved: [] });
  const threads: PostmortemCommentThreads = useMemo(() => {
    threadsRef.current = keepUnchangedThreads(
      threadsRef.current,
      groupCommentThreads({
        comments: props.comments.comments,
        positions: props.positions,
      }),
    );

    return threadsRef.current;
  }, [props.comments.comments, props.positions]);

  /*
   * Threads that came, went or changed places, measured before they are
   * painted, so nothing jumps. Whatever else changes how tall something here
   * is, the follower sees by itself - so a letter typed in the postmortem,
   * which draws the panel too, does not have 200 threads measured for it.
   */
  useLayoutEffect(() => {
    follower.refresh();
  }, [follower, threads]);

  // Saves a comment; a refusal is said in the composer, as the server said it.
  const createComment: (data: {
    draft: PostmortemCommentDraft;
    threadId?: string | undefined;
    quotedText?: string | undefined;
  }) => Promise<string | null> = async (data: {
    draft: PostmortemCommentDraft;
    threadId?: string | undefined;
    quotedText?: string | undefined;
  }): Promise<string | null> => {
    const comment: IncidentPostmortemComment = new IncidentPostmortemComment();
    comment.projectId = givenRef.current.projectId;
    comment.incidentId = givenRef.current.incidentId;
    comment.note = data.draft.note;
    comment.mentionedUserIds = data.draft.mentionedUserIds;

    if (data.threadId) {
      comment.threadId = new ObjectID(data.threadId);
    }

    if (data.quotedText) {
      comment.quotedText = data.quotedText;
    }

    let createdId: string | null = null;

    try {
      const response: { data?: unknown } = (await ModelAPI.create({
        model: comment,
        modelType: IncidentPostmortemComment,
      })) as { data?: unknown };
      const created: { _id?: unknown; id?: unknown } | undefined =
        response.data && typeof response.data === "object"
          ? (response.data as { _id?: unknown; id?: unknown })
          : undefined;
      const id: unknown = created?._id || created?.id;
      createdId = id ? String(id).toLowerCase() : null;
    } catch (err) {
      throw new Error(API.getFriendlyMessage(err));
    }

    await givenRef.current.reload();
    return createdId;
  };

  const updateComment: (
    comment: IncidentPostmortemComment,
    data: Record<string, unknown>,
  ) => Promise<void> = async (
    comment: IncidentPostmortemComment,
    data: Record<string, unknown>,
  ): Promise<void> => {
    try {
      setActionError("");
      await ModelAPI.updateById({
        id: new ObjectID(idOfPostmortemComment(comment)),
        modelType: IncidentPostmortemComment,
        data: data as never,
      });
      await givenRef.current.reload();
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    }
  };

  // The same for as long as the panel is there: they read what it was last given.
  const actions: PostmortemCommentActions = useMemo(() => {
    return {
      showWords: (threadId: string): void => {
        pressedHereRef.current = threadId;
        givenRef.current.onSelectThread(threadId);
      },
      closeThread: (): void => {
        givenRef.current.onSelectThread(null);
      },
      setReplyingTo: setReplyingTo,
      setEditing: setEditing,
      reply: async (
        threadId: string,
        draft: PostmortemCommentDraft,
      ): Promise<void> => {
        await createComment({ draft: draft, threadId: threadId });
      },
      update: updateComment,
      delete: setToDelete,
    };
  }, []);

  const renderThread: (thread: PostmortemCommentThread) => ReactElement = (
    thread: PostmortemCommentThread,
  ): ReactElement => {
    const threadId: string = idOfPostmortemComment(thread.root);
    const isEditedIn: boolean =
      editing !== null &&
      [thread.root, ...thread.replies].some(
        (comment: IncidentPostmortemComment): boolean => {
          return idOfPostmortemComment(comment) === editing;
        },
      );

    return (
      <PostmortemCommentThreadItem
        key={threadId}
        thread={thread}
        isActive={props.activeThreadId === threadId}
        isReplying={replyingTo === threadId}
        editingCommentId={isEditedIn ? editing : null}
        canComment={props.canComment}
        canResolve={props.canResolve}
        isModerator={props.isModerator}
        currentUserId={props.currentUserId}
        getMentionCandidates={props.getMentionCandidates}
        actions={actions}
      />
    );
  };

  const openCount: number = threads.open.length;
  const hasThreads: boolean = openCount + threads.resolved.length > 0;
  const classNames: CommentsPanelClassNames = props.isFullScreen
    ? POSTMORTEM_FULL_SCREEN_COMMENTS_PANEL_CLASS_NAMES
    : POSTMORTEM_COMMENTS_PANEL_CLASS_NAMES;

  return (
    <section
      aria-label={translator.translateText(COMMENTS_TITLE)}
      className="flex min-h-0 min-w-0 flex-col"
      data-testid="postmortem-comments"
    >
      {/*
       * Its title, how many threads are open, and two quiet buttons: a
       * comment on the whole postmortem, and hiding the discussion.
       */}
      <div className="mb-4 flex shrink-0 items-center justify-between gap-2">
        <h3 className="flex min-w-0 flex-wrap items-baseline gap-x-2 text-sm font-semibold text-gray-900">
          {translator.translateText(COMMENTS_TITLE)}
          {openCount > 0 ? (
            <span className="whitespace-nowrap text-xs font-normal text-gray-500">
              {translator.translatePlural(OPEN_THREADS_COUNT, openCount)}
            </span>
          ) : (
            <></>
          )}
        </h3>
        <div className="flex shrink-0 items-center gap-1">
          {props.canComment && !isWritingPageComment && hasThreads ? (
            <Button
              icon={IconProp.Add}
              buttonStyle={ButtonStyleType.ICON}
              ariaLabel={COMMENT_ON_POSTMORTEM}
              tooltip={COMMENT_ON_POSTMORTEM}
              onClick={(): void => {
                setIsWritingPageComment(true);
              }}
              dataTestId="postmortem-comment-on-postmortem"
            />
          ) : (
            <></>
          )}
          {props.onClose ? (
            <Button
              icon={IconProp.Close}
              buttonStyle={ButtonStyleType.ICON}
              ariaLabel={HIDE_COMMENTS}
              tooltip={HIDE_COMMENTS}
              onClick={props.onClose}
              dataTestId="postmortem-comments-close"
            />
          ) : (
            <></>
          )}
        </div>
      </div>

      {props.comments.error ? (
        <div className="shrink-0">
          <ErrorMessage
            message={props.comments.error}
            whatFailed={COMMENTS_DID_NOT_LOAD}
            onRefreshClick={(): void => {
              void props.comments.reload();
            }}
          />
        </div>
      ) : (
        <></>
      )}

      {actionError ? (
        <div className="mb-3 shrink-0">
          <ErrorMessage
            message={actionError}
            whatFailed={COMMENT_WAS_NOT_SAVED}
          />
        </div>
      ) : (
        <></>
      )}

      {props.pendingQuote ? (
        <div
          className={`mb-4 ${classNames.writing}`}
          data-testid="postmortem-comment-new-thread"
        >
          <p className="mb-2 border-l-4 border-amber-300 pl-2 text-xs italic leading-5 text-gray-600">
            {props.pendingQuote.text}
          </p>
          <PostmortemCommentComposer
            submitTitle={POST_COMMENT}
            placeholder={WRITE_A_COMMENT}
            getMentionCandidates={props.getMentionCandidates}
            autoFocus={true}
            onCancel={(): void => {
              props.onPendingQuoteDone(null);
            }}
            onSubmit={async (draft: PostmortemCommentDraft): Promise<void> => {
              const threadId: string | null = await createComment({
                draft: draft,
                quotedText: props.pendingQuote?.text,
              });
              props.onPendingQuoteDone(threadId);
            }}
            dataTestId="postmortem-comment-new"
          />
        </div>
      ) : (
        <></>
      )}

      {isWritingPageComment ? (
        <div className={`mb-4 ${classNames.writing}`}>
          <PostmortemCommentComposer
            submitTitle={POST_COMMENT}
            placeholder={WRITE_A_COMMENT}
            getMentionCandidates={props.getMentionCandidates}
            autoFocus={true}
            onCancel={(): void => {
              setIsWritingPageComment(false);
            }}
            onSubmit={async (draft: PostmortemCommentDraft): Promise<void> => {
              await createComment({ draft: draft });
              setIsWritingPageComment(false);
            }}
            dataTestId="postmortem-comment-page"
          />
        </div>
      ) : (
        <></>
      )}

      {/*
       * Nothing open: how to start a thread, and - with nothing at all to
       * read - the box for a comment on the whole postmortem, right there.
       */}
      {props.comments.hasLoaded &&
      openCount === 0 &&
      !props.pendingQuote &&
      !isWritingPageComment ? (
        <div
          className="mb-4 shrink-0 space-y-3"
          data-testid="postmortem-comments-empty"
        >
          <p className="text-sm text-gray-500">
            {translator.translateText(NO_COMMENTS_HELP)}
          </p>
          {props.canComment && !hasThreads ? (
            <PostmortemCommentComposer
              submitTitle={POST_COMMENT}
              placeholder={WRITE_A_COMMENT}
              getMentionCandidates={props.getMentionCandidates}
              onSubmit={async (
                draft: PostmortemCommentDraft,
              ): Promise<void> => {
                await createComment({ draft: draft });
              }}
              dataTestId="postmortem-comment-page"
            />
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}

      {openCount > 0 ? (
        <>
          <PostmortemCommentsElsewhere
            direction="above"
            follower={follower}
            className={classNames.above}
          />
          <PostmortemCommentsElsewhere
            direction="below"
            follower={follower}
            className={classNames.below}
          />
        </>
      ) : (
        <></>
      )}

      <div className={classNames.view}>
        <div
          ref={listRef}
          className={classNames.list}
          data-testid={POSTMORTEM_COMMENTS_LIST_TEST_ID}
        >
          <div ref={contentRef}>
            <PostmortemCommentClock.Provider value={minute}>
              {openCount > 0 ? (
                <ol
                  ref={openThreadsRef}
                  className="divide-y divide-gray-100"
                  data-testid="postmortem-open-threads"
                >
                  {threads.open.map(renderThread)}
                </ol>
              ) : (
                <></>
              )}

              {threads.resolved.length > 0 ? (
                <div className="mt-4 border-t border-gray-100 pt-3">
                  <Button
                    title={isShowingResolved ? HIDE_RESOLVED : SHOW_RESOLVED}
                    icon={
                      isShowingResolved
                        ? IconProp.ChevronUp
                        : IconProp.ChevronDown
                    }
                    buttonStyle={ButtonStyleType.SECONDARY_LINK}
                    onClick={(): void => {
                      setIsShowingResolved(!isShowingResolved);
                    }}
                    dataTestId="postmortem-comment-toggle-resolved"
                  />
                  {isShowingResolved ? (
                    <ol
                      className="mt-3 divide-y divide-gray-100 opacity-80"
                      data-testid="postmortem-resolved-threads"
                    >
                      {threads.resolved.map(renderThread)}
                    </ol>
                  ) : (
                    <></>
                  )}
                </div>
              ) : (
                <></>
              )}
            </PostmortemCommentClock.Provider>
          </div>
        </div>
        <div aria-hidden="true" className={FADE_ABOVE_CLASS_NAME} />
        <div aria-hidden="true" className={FADE_BELOW_CLASS_NAME} />
      </div>

      {toDelete ? (
        <ConfirmModal
          title={DELETE_COMMENT_TITLE}
          description={translator.translateTemplate(
            DELETE_COMMENT_DESCRIPTION,
            { excerpt: excerptOf(toDelete.note || "") },
          )}
          submitButtonText="Delete"
          submitButtonType={ButtonStyleType.DANGER}
          onClose={(): void => {
            setToDelete(null);
          }}
          onSubmit={(): void => {
            const comment: IncidentPostmortemComment = toDelete;
            setToDelete(null);
            ModelAPI.deleteItem({
              id: new ObjectID(idOfPostmortemComment(comment)),
              modelType: IncidentPostmortemComment,
            })
              .then(async (): Promise<void> => {
                await props.comments.reload();
              })
              .catch((err: unknown): void => {
                setActionError(API.getFriendlyMessage(err));
              });
          }}
        />
      ) : (
        <></>
      )}
    </section>
  );
};

export default PostmortemCommentsPanel;
