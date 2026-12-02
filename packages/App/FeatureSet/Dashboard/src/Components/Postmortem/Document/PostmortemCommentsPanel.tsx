import PostmortemCommentComposer, {
  POST_COMMENT,
  POST_REPLY,
  PostmortemCommentDraft,
  SAVE_COMMENT,
  WRITE_A_COMMENT,
  WRITE_A_REPLY,
} from "./PostmortemCommentComposer";
import {
  groupCommentThreads,
  PostmortemCommentThread,
  PostmortemCommentThreads,
} from "./PostmortemCommentThreads";
import { PostmortemCommentsState } from "./usePostmortemComments";
import IncidentPostmortemComment from "Common/Models/DatabaseModels/IncidentPostmortemComment";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import LazyMarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import PeopleAvatar from "Common/UI/Components/PeoplePicker/PeopleAvatar";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import { MentionCandidate } from "Common/UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * THE DISCUSSION OF A POSTMORTEM (#12073).
 *
 * Beside the postmortem on a wide screen, under it otherwise: the threads
 * still open, those on words of the postmortem in the order the words come
 * (each quoting them), then those on the whole postmortem; the resolved ones
 * folded under them. A thread is its first comment and its replies; Reply,
 * Resolve and Reopen are on it, and its writer's Edit and Delete on each
 * comment of theirs. Pressing a thread's quote shows its words in the
 * postmortem; pressing the words opens the thread here. Everything follows
 * what everyone else does, live (usePostmortemComments).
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
export const EDITED: string = translationKey("edited");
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
export const RESOLVED_BY: string = translationKey("Resolved by {{name}}");
export const OPEN_THREADS_COUNT: { one: string; other: string } = {
  one: translationKey("{{count}} open thread"),
  other: translationKey("{{count}} open threads"),
};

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
}

const idOf: (comment: IncidentPostmortemComment) => string = (
  comment: IncidentPostmortemComment,
): string => {
  return String(comment._id || comment.id?.toString() || "").toLowerCase();
};

const nameOf: (comment: IncidentPostmortemComment) => string = (
  comment: IncidentPostmortemComment,
): string => {
  return (
    comment.createdByUser?.name?.toString() ||
    comment.createdByUser?.email?.toString() ||
    ""
  );
};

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
  const sectionRef: React.RefObject<HTMLElement> = useRef<HTMLElement>(null);

  // The thread opened from its words is brought into view beside them.
  useEffect(() => {
    const section: HTMLElement | null = sectionRef.current;

    if (!section || !props.activeThreadId) {
      return;
    }

    const item: HTMLElement | undefined = Array.from(
      section.querySelectorAll<HTMLElement>("[data-thread-id]"),
    ).find((element: HTMLElement): boolean => {
      return element.dataset["threadId"] === props.activeThreadId;
    });

    if (item && typeof item.scrollIntoView === "function") {
      item.scrollIntoView({ block: "nearest", behavior: "smooth" });
    }
  }, [props.activeThreadId]);

  const threads: PostmortemCommentThreads = groupCommentThreads({
    comments: props.comments.comments,
    positions: props.positions,
  });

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
    comment.projectId = props.projectId;
    comment.incidentId = props.incidentId;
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

    await props.comments.reload();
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
        id: new ObjectID(idOf(comment)),
        modelType: IncidentPostmortemComment,
        data: data as never,
      });
      await props.comments.reload();
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    }
  };

  const renderComment: (
    comment: IncidentPostmortemComment,
    thread: PostmortemCommentThread,
    isRoot: boolean,
  ) => ReactElement = (
    comment: IncidentPostmortemComment,
    thread: PostmortemCommentThread,
    isRoot: boolean,
  ): ReactElement => {
    const commentId: string = idOf(comment);
    const isOwn: boolean = Boolean(
      props.currentUserId &&
        comment.createdByUserId?.toString().toLowerCase() ===
          props.currentUserId.toLowerCase(),
    );
    const name: string = nameOf(comment);

    if (editing === commentId) {
      return (
        <PostmortemCommentComposer
          key={commentId}
          submitTitle={SAVE_COMMENT}
          placeholder={WRITE_A_COMMENT}
          initialNote={comment.note || ""}
          getMentionCandidates={props.getMentionCandidates}
          autoFocus={true}
          onCancel={(): void => {
            setEditing(null);
          }}
          onSubmit={async (draft: PostmortemCommentDraft): Promise<void> => {
            await updateComment(comment, {
              note: draft.note,
              mentionedUserIds: Array.from(
                new Set<string>([
                  ...(comment.mentionedUserIds || []),
                  ...draft.mentionedUserIds,
                ]),
              ),
            });
            setEditing(null);
          }}
          dataTestId="postmortem-comment-edit"
        />
      );
    }

    return (
      <div
        key={commentId}
        className={isRoot ? "" : "mt-3"}
        data-testid="postmortem-comment"
      >
        <div className="flex items-start gap-2">
          <PeopleAvatar
            item={{
              kind: PeoplePickerKind.User,
              name: name,
              userId: comment.createdByUserId?.toString(),
            }}
            size="xs"
          />
          <div className="min-w-0 flex-1">
            <div className="flex min-h-8 items-center gap-2">
              <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-2">
                <span className="text-sm font-medium text-gray-900">
                  {name}
                </span>
                {comment.createdAt ? (
                  <span
                    className="text-xs text-gray-500"
                    title={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                      comment.createdAt,
                    )}
                  >
                    {OneUptimeDate.fromNow(comment.createdAt)}
                  </span>
                ) : (
                  <></>
                )}
                {comment.editedAt ? (
                  <span className="text-xs text-gray-500">
                    {translator.translateText(EDITED)}
                  </span>
                ) : (
                  <></>
                )}
              </div>
              {isRoot && props.canResolve ? (
                <Button
                  icon={thread.isResolved ? IconProp.Refresh : IconProp.Check}
                  buttonStyle={ButtonStyleType.ICON}
                  ariaLabel={thread.isResolved ? "Reopen" : "Resolve"}
                  tooltip={thread.isResolved ? "Reopen" : "Resolve"}
                  onClick={(): void => {
                    void updateComment(thread.root, {
                      isResolved: !thread.isResolved,
                    });

                    if (
                      !thread.isResolved &&
                      props.activeThreadId === commentId
                    ) {
                      props.onSelectThread(null);
                    }
                  }}
                  dataTestId={
                    thread.isResolved
                      ? "postmortem-comment-reopen"
                      : "postmortem-comment-resolve"
                  }
                />
              ) : (
                <></>
              )}
              {isOwn || props.isModerator ? (
                <MoreMenu
                  ariaLabel={translator.translateText("More actions")}
                  isAriaLabelTranslated={true}
                >
                  {[
                    ...(isOwn
                      ? [
                          <MoreMenuItem
                            key="edit"
                            icon={IconProp.Edit}
                            text="Edit"
                            onClick={(): void => {
                              setEditing(commentId);
                            }}
                          />,
                        ]
                      : []),
                    <MoreMenuItem
                      key="delete"
                      icon={IconProp.Trash}
                      text="Delete"
                      onClick={(): void => {
                        setToDelete(comment);
                      }}
                    />,
                  ]}
                </MoreMenu>
              ) : (
                <></>
              )}
            </div>
            <div className="text-sm text-gray-700 [&>div>*:first-child]:mt-0 [&>div>*:last-child]:mb-0">
              <LazyMarkdownViewer text={comment.note || ""} />
            </div>
          </div>
        </div>
        {isRoot ? (
          <div>
            {thread.replies.map(
              (reply: IncidentPostmortemComment): ReactElement => {
                return renderComment(reply, thread, false);
              },
            )}
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const renderThread: (thread: PostmortemCommentThread) => ReactElement = (
    thread: PostmortemCommentThread,
  ): ReactElement => {
    const threadId: string = idOf(thread.root);
    const isActive: boolean = props.activeThreadId === threadId;

    return (
      <li
        key={threadId}
        className={`py-4 first:pt-0 ${isActive ? "-mx-3 rounded-lg bg-amber-50/60 px-3" : ""}`}
        data-testid="postmortem-comment-thread"
        data-thread-id={threadId}
        data-active={isActive}
      >
        {thread.root.quotedText ? (
          <button
            type="button"
            onClick={(): void => {
              props.onSelectThread(isActive ? null : threadId);
            }}
            className="mb-2 block w-full border-l-4 border-amber-300 pl-2 text-left text-xs italic leading-5 text-gray-600 hover:text-gray-900 focus:outline-none focus:ring-2 focus:ring-indigo-500"
            data-testid="postmortem-comment-quote"
          >
            {thread.root.quotedText}
          </button>
        ) : (
          <></>
        )}
        {renderComment(thread.root, thread, true)}
        {thread.isResolved && thread.root.resolvedByUser ? (
          <p className="ml-9 mt-2 text-xs text-gray-500">
            {translator.translateTemplate(RESOLVED_BY, {
              name:
                thread.root.resolvedByUser.name?.toString() ||
                thread.root.resolvedByUser.email?.toString() ||
                "",
            })}
          </p>
        ) : (
          <></>
        )}
        {replyingTo === threadId ? (
          <div className="ml-9 mt-3">
            <PostmortemCommentComposer
              submitTitle={POST_REPLY}
              placeholder={WRITE_A_REPLY}
              getMentionCandidates={props.getMentionCandidates}
              autoFocus={true}
              onCancel={(): void => {
                setReplyingTo(null);
              }}
              onSubmit={async (
                draft: PostmortemCommentDraft,
              ): Promise<void> => {
                await createComment({ draft: draft, threadId: threadId });
                setReplyingTo(null);
              }}
              dataTestId="postmortem-comment-reply"
            />
          </div>
        ) : props.canComment && !thread.isResolved ? (
          <div className="ml-6 mt-1">
            <Button
              title="Reply"
              buttonStyle={ButtonStyleType.SECONDARY_LINK}
              onClick={(): void => {
                setReplyingTo(threadId);
              }}
              dataTestId="postmortem-comment-reply-button"
            />
          </div>
        ) : (
          <></>
        )}
      </li>
    );
  };

  const openCount: number = threads.open.length;
  const hasThreads: boolean = openCount + threads.resolved.length > 0;

  return (
    <section
      ref={sectionRef}
      aria-label={translator.translateText(COMMENTS_TITLE)}
      className="min-w-0"
      data-testid="postmortem-comments"
    >
      {/*
       * Its title, how many threads are open, and two quiet buttons: a
       * comment on the whole postmortem, and hiding the discussion.
       */}
      <div className="mb-4 flex items-center justify-between gap-2">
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
        <ErrorMessage
          message={props.comments.error}
          whatFailed={COMMENTS_DID_NOT_LOAD}
          onRefreshClick={(): void => {
            void props.comments.reload();
          }}
        />
      ) : (
        <></>
      )}

      {actionError ? (
        <div className="mb-3">
          <ErrorMessage
            message={actionError}
            whatFailed={COMMENT_WAS_NOT_SAVED}
          />
        </div>
      ) : (
        <></>
      )}

      {props.pendingQuote ? (
        <div className="mb-4" data-testid="postmortem-comment-new-thread">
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
        <div className="mb-4">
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
        <div className="mb-4 space-y-3" data-testid="postmortem-comments-empty">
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
        <ol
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
            icon={isShowingResolved ? IconProp.ChevronUp : IconProp.ChevronDown}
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
              id: new ObjectID(idOf(comment)),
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
