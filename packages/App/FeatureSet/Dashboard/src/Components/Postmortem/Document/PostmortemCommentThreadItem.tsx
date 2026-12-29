import PostmortemCommentComposer, {
  POST_REPLY,
  PostmortemCommentDraft,
  SAVE_COMMENT,
  WRITE_A_COMMENT,
  WRITE_A_REPLY,
} from "./PostmortemCommentComposer";
import { PostmortemCommentThread } from "./PostmortemCommentThreads";
import IncidentPostmortemComment from "Common/Models/DatabaseModels/IncidentPostmortemComment";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { MentionCandidate } from "Common/UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import Icon from "Common/UI/Components/Icon/Icon";
import LazyMarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import { getMoreMenuBareTriggerClassName } from "Common/UI/Components/MoreMenu/MoreMenuTriggerStyle";
import PeopleAvatar from "Common/UI/Components/PeoplePicker/PeopleAvatar";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import React, { FunctionComponent, ReactElement, useContext } from "react";

/*
 * ONE THREAD OF A POSTMORTEM'S DISCUSSION (#12073): its first comment and
 * its replies, with Reply, Resolve and Reopen on it, and its writer's Edit
 * and Delete on each comment of theirs.
 *
 * Drawn again only when something in it changed (React.memo): the panel is
 * drawn as the postmortem is written, by anyone, and each comment is
 * Markdown to read. With 200 threads, a keystroke in the postmortem took a
 * fifth of a second to show (#16271). So the panel hands it the same thread
 * while nobody touched it (keepUnchangedThreads) and the same actions
 * always, and only how long ago each comment was written ticks on its own.
 */

export const EDITED: string = translationKey("edited");
export const RESOLVED_BY: string = translationKey("Resolved by {{name}}");
export const RESOLVE: string = translationKey("Resolve");
export const REOPEN: string = translationKey("Reopen");

/*
 * The minute it is, counted, for "5 minutes ago": the panel's one clock, for
 * every comment in it. A number, so the same minute read twice is the same.
 */
export const PostmortemCommentClock: React.Context<number> =
  React.createContext<number>(0);

// What can be done to a thread and its comments: the same functions however often the panel is drawn.
export interface PostmortemCommentActions {
  // Takes the postmortem to the thread's words.
  showWords: (threadId: string) => void;
  // Lets the open thread go.
  closeThread: () => void;
  // The thread a reply is being written to, or none.
  setReplyingTo: (threadId: string | null) => void;
  // The comment being edited, or none.
  setEditing: (commentId: string | null) => void;
  reply: (threadId: string, draft: PostmortemCommentDraft) => Promise<void>;
  update: (
    comment: IncidentPostmortemComment,
    data: Record<string, unknown>,
  ) => Promise<void>;
  // Asks first.
  delete: (comment: IncidentPostmortemComment) => void;
}

export interface ComponentProps {
  thread: PostmortemCommentThread;
  isActive: boolean;
  isReplying: boolean;
  // The comment being edited, when it is one of this thread's.
  editingCommentId: string | null;
  canComment: boolean;
  canResolve: boolean;
  isModerator: boolean;
  currentUserId: string | null;
  getMentionCandidates: (query: string) => Promise<Array<MentionCandidate>>;
  actions: PostmortemCommentActions;
}

export const idOfPostmortemComment: (
  comment: IncidentPostmortemComment,
) => string = (comment: IncidentPostmortemComment): string => {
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

/*
 * What in a thread does something of its own when pressed - its buttons,
 * links, menus and boxes - and so is no press to show the thread's words.
 */
const THREAD_CONTROL_SELECTOR: string = [
  "a",
  "button",
  "input",
  "textarea",
  "select",
  "label",
  "[role='button']",
  "[role='menu']",
  "[role='menuitem']",
  "[contenteditable='true']",
].join(", ");

/*
 * Whether a press on a thread was on the thread itself: not on a control in
 * it, not in a menu or a dialog it opened over the page (whose presses
 * reach it through React), and not the end of selecting its words to copy.
 */
const isPressOnThreadItself: (
  event: React.MouseEvent<HTMLElement>,
) => boolean = (event: React.MouseEvent<HTMLElement>): boolean => {
  const thread: HTMLElement = event.currentTarget;
  const target: EventTarget = event.target;

  if (!(target instanceof Element) || !thread.contains(target)) {
    return false;
  }

  const control: Element | null = target.closest(THREAD_CONTROL_SELECTOR);

  if (control && thread.contains(control)) {
    return false;
  }

  const selection: Selection | null = window.getSelection();

  return !(
    selection &&
    !selection.isCollapsed &&
    selection.anchorNode &&
    thread.contains(selection.anchorNode)
  );
};

/*
 * Beside the postmortem, a line along a thread's edge while its words are on
 * screen (PostmortemCommentsFollower marks it), on the rule between the two:
 * the threads of what is being read, as a table of contents marks its place.
 */
const ON_SCREEN_LINE_CLASS_NAME: string =
  "relative before:pointer-events-none before:absolute before:-top-px before:bottom-0 before:w-0.5 before:bg-indigo-500 before:opacity-0 before:transition-opacity before:duration-150 motion-reduce:before:transition-none data-[on-screen=true]:before:opacity-100";

const WrittenAt: FunctionComponent<{ at: Date }> = (props: {
  at: Date;
}): ReactElement => {
  useContext(PostmortemCommentClock);

  return (
    <span
      className="text-xs text-gray-500"
      title={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(props.at)}
    >
      {OneUptimeDate.fromNow(props.at)}
    </span>
  );
};

const PostmortemCommentThreadItem: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const thread: PostmortemCommentThread = props.thread;
  const threadId: string = idOfPostmortemComment(thread.root);
  // Its words are in the postmortem to be shown: none were deleted since.
  const hasWords: boolean = thread.position !== null;
  // Pressed anywhere, as its quote - a real button, for the keyboard - is; not while something is written in it.
  const isPressable: boolean =
    hasWords &&
    Boolean(thread.root.quotedText) &&
    !props.isReplying &&
    props.editingCommentId === null;

  const renderComment: (
    comment: IncidentPostmortemComment,
    isRoot: boolean,
  ) => ReactElement = (
    comment: IncidentPostmortemComment,
    isRoot: boolean,
  ): ReactElement => {
    const commentId: string = idOfPostmortemComment(comment);
    const isOwn: boolean = Boolean(
      props.currentUserId &&
        comment.createdByUserId?.toString().toLowerCase() ===
          props.currentUserId.toLowerCase(),
    );
    const name: string = nameOf(comment);
    const resolveLabel: string | undefined = translator.translateText(
      thread.isResolved ? REOPEN : RESOLVE,
    );

    if (props.editingCommentId === commentId) {
      return (
        <PostmortemCommentComposer
          key={commentId}
          submitTitle={SAVE_COMMENT}
          placeholder={WRITE_A_COMMENT}
          initialNote={comment.note || ""}
          getMentionCandidates={props.getMentionCandidates}
          autoFocus={true}
          onCancel={(): void => {
            props.actions.setEditing(null);
          }}
          onSubmit={async (draft: PostmortemCommentDraft): Promise<void> => {
            await props.actions.update(comment, {
              note: draft.note,
              mentionedUserIds: Array.from(
                new Set<string>([
                  ...(comment.mentionedUserIds || []),
                  ...draft.mentionedUserIds,
                ]),
              ),
            });
            props.actions.setEditing(null);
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
                  <WrittenAt at={comment.createdAt} />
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
                /*
                 * Drawn as the ⋯ beside it is - a bare icon, washed grey
                 * under the pointer (MoreMenuTriggerStyle) - so the two read
                 * as one row of buttons, the same size and grey (#13590).
                 */
                <Tooltip text={resolveLabel} isTextTranslated={true}>
                  <button
                    type="button"
                    className={getMoreMenuBareTriggerClassName(false)}
                    aria-label={resolveLabel}
                    onClick={(): void => {
                      void props.actions.update(thread.root, {
                        isResolved: !thread.isResolved,
                      });

                      if (!thread.isResolved && props.isActive) {
                        props.actions.closeThread();
                      }
                    }}
                    data-testid={
                      thread.isResolved
                        ? "postmortem-comment-reopen"
                        : "postmortem-comment-resolve"
                    }
                  >
                    <Icon
                      icon={
                        thread.isResolved ? IconProp.Refresh : IconProp.Check
                      }
                      className="h-5 w-5 flex-shrink-0"
                    />
                  </button>
                </Tooltip>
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
                              props.actions.setEditing(commentId);
                            }}
                          />,
                        ]
                      : []),
                    <MoreMenuItem
                      key="delete"
                      icon={IconProp.Trash}
                      text="Delete"
                      onClick={(): void => {
                        props.actions.delete(comment);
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
                return renderComment(reply, false);
              },
            )}
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  return (
    <li
      className={`${ON_SCREEN_LINE_CLASS_NAME} py-4 first:pt-0 ${props.isActive ? "-mx-3 rounded-lg bg-amber-50/60 px-3 before:-start-3" : "before:-start-6"} ${isPressable ? "group cursor-pointer" : ""}`}
      data-testid="postmortem-comment-thread"
      data-thread-id={threadId}
      data-active={props.isActive}
      /*
       * Pressed anywhere but on a button, a link or a box, a thread shows
       * its words; its quote is the same press for the keyboard (#13590).
       */
      onClick={
        isPressable
          ? (event: React.MouseEvent<HTMLLIElement>): void => {
              if (isPressOnThreadItself(event)) {
                props.actions.showWords(threadId);
              }
            }
          : undefined
      }
    >
      {thread.root.quotedText && hasWords ? (
        <button
          type="button"
          onClick={(): void => {
            props.actions.showWords(threadId);
          }}
          className="mb-2 block w-full border-l-4 border-amber-300 pl-2 text-left text-xs italic leading-5 text-gray-600 transition-colors duration-150 ease-out hover:text-gray-900 focus:outline-none focus:ring-2 focus:ring-indigo-500 group-hover:border-amber-400 group-hover:text-gray-900"
          data-testid="postmortem-comment-quote"
        >
          {thread.root.quotedText}
        </button>
      ) : thread.root.quotedText ? (
        // Its words were deleted from the postmortem: quoted, with nowhere to go.
        <p
          className="mb-2 border-l-4 border-gray-200 pl-2 text-xs italic leading-5 text-gray-500"
          data-testid="postmortem-comment-quote"
        >
          {thread.root.quotedText}
        </p>
      ) : (
        <></>
      )}
      {renderComment(thread.root, true)}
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
      {props.isReplying ? (
        <div className="ml-9 mt-3">
          <PostmortemCommentComposer
            submitTitle={POST_REPLY}
            placeholder={WRITE_A_REPLY}
            getMentionCandidates={props.getMentionCandidates}
            autoFocus={true}
            onCancel={(): void => {
              props.actions.setReplyingTo(null);
            }}
            onSubmit={async (draft: PostmortemCommentDraft): Promise<void> => {
              await props.actions.reply(threadId, draft);
              props.actions.setReplyingTo(null);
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
              props.actions.setReplyingTo(threadId);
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

export default React.memo(PostmortemCommentThreadItem);
