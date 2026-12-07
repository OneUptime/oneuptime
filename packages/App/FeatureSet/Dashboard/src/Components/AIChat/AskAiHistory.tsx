import AIConversation from "Common/Models/DatabaseModels/AIConversation";
import ColumnLength from "Common/Types/Database/ColumnLength";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import Icon from "Common/UI/Components/Icon/Icon";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  getTitleDirection,
  PAGE_START_ALIGN_CLASS_NAME,
} from "./TitleDirection";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

export type ConversationDateGroupKey =
  | "today"
  | "yesterday"
  | "last7Days"
  | "older";

export interface ConversationDateGroupItem {
  conversation: AIConversation;
  index: number;
}

export interface ConversationDateGroup {
  key: ConversationDateGroupKey;
  labelKey: string;
  conversations: Array<ConversationDateGroupItem>;
}

/*
 * Buckets conversations into Today, Yesterday, Last 7 days, and Older on the
 * reader's clock (OneUptimeDate.getCurrentTimezone), preserving relative order
 * within each group.
 */
export function groupConversationsByDate(
  conversations: Array<AIConversation>,
  now?: Date,
): Array<ConversationDateGroup> {
  const referenceNow: Date = now || OneUptimeDate.getCurrentDate();
  const timezone: string = OneUptimeDate.getCurrentTimezone().toString();
  const todayStart: Date = OneUptimeDate.getStartOfDay(referenceNow, timezone);
  // Stepping back 12h from local midnight crosses into yesterday even across DST.
  const yesterdayStart: Date = OneUptimeDate.getStartOfDay(
    OneUptimeDate.addRemoveHours(todayStart, -12),
    timezone,
  );
  const last7DaysStart: Date = OneUptimeDate.getStartOfDay(
    OneUptimeDate.addRemoveHours(
      OneUptimeDate.addRemoveDays(todayStart, -7),
      12,
    ),
    timezone,
  );

  const todayMs: number = todayStart.getTime();
  const yesterdayMs: number = yesterdayStart.getTime();
  const last7DaysMs: number = last7DaysStart.getTime();

  const buckets: Record<
    ConversationDateGroupKey,
    Array<{ conversation: AIConversation; index: number }>
  > = {
    today: [],
    yesterday: [],
    last7Days: [],
    older: [],
  };

  conversations.forEach((conversation: AIConversation, index: number) => {
    const rawDate: Date | undefined =
      conversation.lastMessageAt || conversation.createdAt;
    if (!rawDate) {
      buckets.older.push({ conversation, index });
      return;
    }

    const parsed: Date = OneUptimeDate.fromString(rawDate);
    const ms: number = parsed.getTime();

    if (Number.isNaN(ms)) {
      buckets.older.push({ conversation, index });
    } else if (ms >= todayMs) {
      buckets.today.push({ conversation, index });
    } else if (ms >= yesterdayMs) {
      buckets.yesterday.push({ conversation, index });
    } else if (ms >= last7DaysMs) {
      buckets.last7Days.push({ conversation, index });
    } else {
      buckets.older.push({ conversation, index });
    }
  });

  const definitions: Array<{
    key: ConversationDateGroupKey;
    labelKey: string;
  }> = [
    { key: "today", labelKey: translationKey("Today") },
    { key: "yesterday", labelKey: translationKey("Yesterday") },
    { key: "last7Days", labelKey: translationKey("Last 7 days") },
    { key: "older", labelKey: translationKey("Older") },
  ];

  return definitions
    .filter((def: { key: ConversationDateGroupKey; labelKey: string }) => {
      return buckets[def.key].length > 0;
    })
    .map(
      (def: {
        key: ConversationDateGroupKey;
        labelKey: string;
      }): ConversationDateGroup => {
        return {
          key: def.key,
          labelKey: def.labelKey,
          conversations: buckets[def.key],
        };
      },
    );
}

export interface ComponentProps {
  conversations: Array<AIConversation>;
  activeConversationId: string | undefined;
  onOpenConversation: (conversationId: string) => void;
  onDeleteConversation: (conversationId: string) => void;
  onRenameConversation?:
    | ((conversationId: string, title: string) => Promise<void> | void)
    | undefined;
  hasMore?: boolean | undefined;
  isLoadingMore?: boolean | undefined;
  onLoadMore?: (() => void) | undefined;
}

/*
 * Every conversation the person had with Ask AI in this project, newest
 * first: filter by title, browse by Today / Yesterday / Last 7 days / Older,
 * rename inline, load older pages, pick one up where it was left, or delete
 * it. Conversations are personal - the server returns only the reader's own.
 *
 * Deleting asks once, in the row: the bin turns the row's end into Delete
 * and Cancel. One click on a bin that shows on every row a pointer passes
 * over deleted a conversation for good, with no way back. Esc (or Cancel)
 * keeps it, and leaves the panel open; after a delete the focus moves to
 * the row that took its place.
 */
const AskAiHistory: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [searchQuery, setSearchQuery] = useState<string>("");
  const searchInputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  // The conversation whose row asks whether to delete it.
  const [confirmingId, setConfirmingId] = useState<string | null>(null);
  // The conversation whose title is being renamed inline.
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [draftTitle, setDraftTitle] = useState<string>("");
  // Each row's open button, rename button, and bin, to put the focus back on.
  const openButtonsRef: React.MutableRefObject<Map<string, HTMLButtonElement>> =
    useRef<Map<string, HTMLButtonElement>>(new Map());
  const renameButtonsRef: React.MutableRefObject<
    Map<string, HTMLButtonElement>
  > = useRef<Map<string, HTMLButtonElement>>(new Map());
  const binButtonsRef: React.MutableRefObject<Map<string, HTMLButtonElement>> =
    useRef<Map<string, HTMLButtonElement>>(new Map());
  const cancelButtonRef: React.RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);
  const renameInputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  // Where the row deleted last stood, to give its place the focus.
  const deletedIndexRef: React.MutableRefObject<number | null> = useRef<
    number | null
  >(null);
  // The bin of a row whose question was taken back, to give it the focus.
  const keptIdRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  // The rename button of a row whose rename was finished or cancelled.
  const finishedRenameIdRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);

  const untitledLabel: string =
    (translator.translateText("Untitled conversation") as string) ||
    "Untitled conversation";

  const filteredConversations: Array<AIConversation> =
    useMemo((): Array<AIConversation> => {
      const query: string = searchQuery.trim().toLowerCase();
      if (!query) {
        return props.conversations;
      }
      return props.conversations.filter(
        (conversation: AIConversation): boolean => {
          const title: string = (
            conversation.title || untitledLabel
          ).toLowerCase();
          return title.includes(query);
        },
      );
    }, [props.conversations, searchQuery, untitledLabel]);

  const groups: Array<ConversationDateGroup> =
    useMemo((): Array<ConversationDateGroup> => {
      return groupConversationsByDate(filteredConversations);
    }, [filteredConversations]);

  // Asked, the focus goes to Cancel: an Enter pressed twice keeps it.
  useEffect(() => {
    if (confirmingId) {
      cancelButtonRef.current?.focus();
      return;
    }

    const keptId: string | null = keptIdRef.current;
    keptIdRef.current = null;

    if (keptId) {
      binButtonsRef.current.get(keptId)?.focus();
    }
  }, [confirmingId]);

  useEffect(() => {
    if (renamingId) {
      renameInputRef.current?.focus();
      renameInputRef.current?.select();
      return;
    }

    const finishedId: string | null = finishedRenameIdRef.current;
    finishedRenameIdRef.current = null;

    if (finishedId) {
      renameButtonsRef.current.get(finishedId)?.focus();
    }
  }, [renamingId]);

  useEffect(() => {
    const deletedIndex: number | null = deletedIndexRef.current;

    if (deletedIndex === null) {
      return;
    }

    deletedIndexRef.current = null;

    const next: AIConversation | undefined =
      filteredConversations[
        Math.min(deletedIndex, filteredConversations.length - 1)
      ];
    const nextId: string = next?.id?.toString() || "";

    // None left: the panel gives the focus to Back.
    openButtonsRef.current.get(nextId)?.focus();
  }, [filteredConversations]);

  if (props.conversations.length === 0) {
    return (
      <div
        data-testid="ai-chat-history-empty"
        className="flex h-full flex-col items-center justify-center px-6 py-16 text-center"
      >
        <div className="flex h-10 w-10 items-center justify-center rounded-full bg-gray-100">
          <Icon
            icon={IconProp.ChatBubbleOvalLeft}
            className="h-5 w-5 text-gray-400"
          />
        </div>
        <p className="mt-3 text-sm text-gray-500">
          {translator.translateText("No conversations yet.")}
        </p>
      </div>
    );
  }

  const keep: (conversationId: string) => void = (
    conversationId: string,
  ): void => {
    keptIdRef.current = conversationId;
    setConfirmingId(null);
  };

  const startRename: (conversationId: string, currentTitle: string) => void = (
    conversationId: string,
    currentTitle: string,
  ): void => {
    setConfirmingId(null);
    setRenamingId(conversationId);
    setDraftTitle(currentTitle);
  };

  const cancelRename: (conversationId: string) => void = (
    conversationId: string,
  ): void => {
    finishedRenameIdRef.current = conversationId;
    setRenamingId(null);
    setDraftTitle("");
  };

  const commitRename: (conversationId: string) => void = (
    conversationId: string,
  ): void => {
    const trimmed: string = draftTitle.replace(/\s+/g, " ").trim();
    finishedRenameIdRef.current = conversationId;
    setRenamingId(null);
    setDraftTitle("");
    if (trimmed && props.onRenameConversation) {
      void props.onRenameConversation(conversationId, trimmed);
    }
  };

  return (
    <div className="mx-auto w-full max-w-2xl px-3 pb-4 pt-2 sm:px-4">
      <div className="sticky top-0 z-10 bg-white pb-3 pt-1">
        <div className="group relative">
          <span
            aria-hidden="true"
            className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-3 text-gray-400 transition-colors duration-150 group-focus-within:text-indigo-500"
          >
            <Icon icon={IconProp.Search} className="h-3.5 w-3.5" />
          </span>
          <input
            ref={searchInputRef}
            type="search"
            data-testid="ai-chat-history-search"
            value={searchQuery}
            onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
              setSearchQuery(event.target.value);
            }}
            onKeyDown={(event: React.KeyboardEvent<HTMLInputElement>) => {
              if (event.key === "Escape" && searchQuery) {
                event.preventDefault();
                setSearchQuery("");
              }
            }}
            placeholder={
              translator.translateText("Search conversations…") as string
            }
            aria-label={
              translator.translateText("Search conversations") as string
            }
            className={`w-full rounded-lg border border-gray-200 bg-gray-50 py-1.5 ps-9 text-sm text-gray-900 placeholder-gray-500 transition-colors focus:border-indigo-500 focus:bg-white focus:outline-none focus:ring-2 focus:ring-indigo-500/20 [&::-webkit-search-cancel-button]:hidden ${
              searchQuery ? "pe-8" : "pe-3"
            }`}
          />
          {searchQuery ? (
            <button
              type="button"
              data-testid="ai-chat-history-search-clear"
              onMouseDown={(event: React.MouseEvent<HTMLButtonElement>) => {
                event.preventDefault();
              }}
              onClick={() => {
                setSearchQuery("");
                searchInputRef.current?.focus();
              }}
              aria-label={translator.translateText("Clear search") as string}
              className="absolute inset-y-0 end-1.5 my-auto flex h-6 w-6 items-center justify-center rounded-md text-gray-500 transition-colors hover:bg-gray-200 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
            </button>
          ) : (
            <></>
          )}
        </div>
      </div>

      {filteredConversations.length === 0 ? (
        <div
          data-testid="ai-chat-history-no-results"
          className="flex flex-col items-center justify-center px-6 py-12 text-center"
        >
          <p className="text-sm text-gray-500">
            {translator.translateText("No matching conversations.")}
          </p>
          <button
            type="button"
            onClick={() => {
              setSearchQuery("");
            }}
            className="mt-2 rounded-md px-2.5 py-1 text-xs font-medium text-indigo-600 transition-colors hover:bg-indigo-50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            {translator.translateText("Clear search")}
          </button>
        </div>
      ) : (
        <div data-testid="ai-chat-history" className="space-y-4">
          {groups.map((group: ConversationDateGroup): ReactElement => {
            return (
              <section
                key={group.key}
                data-testid="ai-chat-history-group"
                data-group={group.key}
              >
                <h3 className="px-3 pb-1 text-xs font-semibold uppercase tracking-wide text-gray-500">
                  {translator.translateText(group.labelKey)}
                </h3>
                <ul role="list" className="space-y-px">
                  {group.conversations.map(
                    (entry: ConversationDateGroupItem): ReactElement => {
                      const conversation: AIConversation = entry.conversation;
                      const index: number = entry.index;
                      const conversationId: string =
                        conversation.id?.toString() || "";
                      const title: string = conversation.title || untitledLabel;
                      const isActive: boolean =
                        conversationId === props.activeConversationId;
                      const isConfirming: boolean =
                        confirmingId === conversationId;
                      const isRenaming: boolean = renamingId === conversationId;
                      const deleteLabel: string = translator.translateTemplate(
                        "Delete conversation: {{title}}",
                        { title: title },
                      ) as string;
                      const renameLabel: string = translator.translateTemplate(
                        "Rename conversation: {{title}}",
                        { title: title },
                      ) as string;

                      return (
                        <li
                          key={conversationId}
                          data-testid="ai-chat-history-row"
                          data-confirming={isConfirming ? "true" : undefined}
                          className={`group flex items-center gap-1 rounded-lg transition-colors ${
                            isConfirming
                              ? "bg-rose-50"
                              : `hover:bg-gray-50 ${isActive ? "bg-gray-50" : ""}`
                          }`}
                        >
                          {isRenaming ? (
                            <div
                              role="group"
                              aria-label={renameLabel}
                              data-testid="ai-chat-history-rename-form"
                              onKeyDown={(
                                event: React.KeyboardEvent<HTMLDivElement>,
                              ) => {
                                if (event.key === "Escape") {
                                  event.preventDefault();
                                  event.stopPropagation();
                                  cancelRename(conversationId);
                                }
                              }}
                              className="flex min-w-0 flex-1 items-center gap-1.5 px-2 py-1.5"
                            >
                              <input
                                ref={renameInputRef}
                                type="text"
                                data-testid="ai-chat-history-rename-input"
                                value={draftTitle}
                                maxLength={ColumnLength.ShortText}
                                aria-label={renameLabel}
                                onChange={(
                                  event: React.ChangeEvent<HTMLInputElement>,
                                ) => {
                                  setDraftTitle(event.target.value);
                                }}
                                onKeyDown={(
                                  event: React.KeyboardEvent<HTMLInputElement>,
                                ) => {
                                  if (event.key === "Enter") {
                                    event.preventDefault();
                                    commitRename(conversationId);
                                  }
                                }}
                                className="min-w-0 flex-1 rounded-md border border-indigo-300 bg-white px-2.5 py-1 text-sm text-gray-900 focus:border-indigo-500 focus:outline-none focus:ring-2 focus:ring-indigo-500/20"
                              />
                              <Button
                                title="Save"
                                buttonStyle={ButtonStyleType.PRIMARY}
                                buttonSize={ButtonSize.Small}
                                dataTestId="ai-chat-history-rename-save"
                                disabled={!draftTitle.trim()}
                                onClick={() => {
                                  commitRename(conversationId);
                                }}
                              />
                              <button
                                type="button"
                                data-testid="ai-chat-history-rename-cancel"
                                onClick={() => {
                                  cancelRename(conversationId);
                                }}
                                className="rounded-md px-2 py-1 text-xs font-medium text-gray-600 transition-colors hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                              >
                                {translator.translateText("Cancel")}
                              </button>
                            </div>
                          ) : (
                            <>
                              <button
                                ref={(element: HTMLButtonElement | null) => {
                                  if (element) {
                                    openButtonsRef.current.set(
                                      conversationId,
                                      element,
                                    );
                                  } else {
                                    openButtonsRef.current.delete(
                                      conversationId,
                                    );
                                  }
                                }}
                                type="button"
                                aria-current={isActive ? "true" : undefined}
                                onClick={() => {
                                  setConfirmingId(null);
                                  props.onOpenConversation(conversationId);
                                }}
                                className="flex min-w-0 flex-1 items-center gap-3 rounded-lg px-3 py-2.5 text-start focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500"
                              >
                                <Icon
                                  icon={IconProp.ChatBubbleOvalLeft}
                                  className="h-4 w-4 flex-shrink-0 text-gray-400"
                                />
                                {/*
                                 * Read its own way, cut at its own end, beside its icon
                                 * (TitleDirection).
                                 */}
                                <span
                                  dir={getTitleDirection(title)}
                                  className={`min-w-0 flex-1 truncate text-sm ${PAGE_START_ALIGN_CLASS_NAME} ${
                                    isActive
                                      ? "font-medium text-gray-900"
                                      : "text-gray-700 group-hover:text-gray-900"
                                  }`}
                                >
                                  {title}
                                </span>
                                {/* The row's end makes room for the question. */}
                                {conversation.lastMessageAt && !isConfirming ? (
                                  <span className="flex-shrink-0 text-xs text-gray-500">
                                    {OneUptimeDate.fromNow(
                                      conversation.lastMessageAt,
                                    )}
                                  </span>
                                ) : (
                                  <></>
                                )}
                              </button>
                              {isConfirming ? (
                                /*
                                 * Named after the conversation it decides, as the bin
                                 * is: "Cancel" alone would not say what it keeps.
                                 */
                                <div
                                  role="group"
                                  aria-label={deleteLabel}
                                  data-testid="ai-chat-history-confirm"
                                  onKeyDown={(
                                    event: React.KeyboardEvent<HTMLDivElement>,
                                  ) => {
                                    // Esc keeps the conversation, and the panel open.
                                    if (event.key === "Escape") {
                                      event.preventDefault();
                                      keep(conversationId);
                                    }
                                  }}
                                  className="flex flex-shrink-0 items-center gap-0.5 pe-1"
                                >
                                  {/*
                                   * Delete first and Cancel at the row's end, where the
                                   * bin was: a double click on the bin lands on Cancel.
                                   */}
                                  <button
                                    type="button"
                                    data-testid="ai-chat-history-delete"
                                    onClick={() => {
                                      deletedIndexRef.current = index;
                                      setConfirmingId(null);
                                      props.onDeleteConversation(
                                        conversationId,
                                      );
                                    }}
                                    className="rounded-md px-2 py-1 text-xs font-semibold text-rose-600 transition-colors hover:bg-rose-100 hover:text-rose-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                                  >
                                    {translator.translateText("Delete")}
                                  </button>
                                  <button
                                    ref={cancelButtonRef}
                                    type="button"
                                    data-testid="ai-chat-history-cancel"
                                    onClick={() => {
                                      keep(conversationId);
                                    }}
                                    className="rounded-md px-2 py-1 text-xs font-medium text-gray-600 transition-colors hover:bg-white hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                                  >
                                    {translator.translateText("Cancel")}
                                  </button>
                                </div>
                              ) : (
                                <div className="me-1 flex flex-shrink-0 items-center gap-0.5">
                                  {props.onRenameConversation ? (
                                    <button
                                      ref={(
                                        element: HTMLButtonElement | null,
                                      ) => {
                                        if (element) {
                                          renameButtonsRef.current.set(
                                            conversationId,
                                            element,
                                          );
                                        } else {
                                          renameButtonsRef.current.delete(
                                            conversationId,
                                          );
                                        }
                                      }}
                                      type="button"
                                      data-testid="ai-chat-history-rename"
                                      title={
                                        translator.translateText(
                                          "Rename conversation",
                                        ) as string
                                      }
                                      aria-label={renameLabel}
                                      onClick={() => {
                                        startRename(
                                          conversationId,
                                          conversation.title || "",
                                        );
                                      }}
                                      className="flex-shrink-0 rounded-md p-1.5 text-gray-400 transition-colors hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 sm:opacity-0 sm:focus:opacity-100 sm:group-hover:opacity-100 sm:group-focus-within:opacity-100"
                                    >
                                      <Icon
                                        icon={IconProp.Pencil}
                                        className="h-3.5 w-3.5"
                                      />
                                    </button>
                                  ) : (
                                    <></>
                                  )}
                                  {/*
                                   * Delete shows on the row a pointer or the keyboard is
                                   * on, and always on a phone, which has neither hover
                                   * nor a pointer to point with.
                                   */}
                                  <button
                                    ref={(
                                      element: HTMLButtonElement | null,
                                    ) => {
                                      if (element) {
                                        binButtonsRef.current.set(
                                          conversationId,
                                          element,
                                        );
                                      } else {
                                        binButtonsRef.current.delete(
                                          conversationId,
                                        );
                                      }
                                    }}
                                    type="button"
                                    title={
                                      translator.translateText(
                                        "Delete conversation",
                                      ) as string
                                    }
                                    aria-label={deleteLabel}
                                    onClick={() => {
                                      setRenamingId(null);
                                      setConfirmingId(conversationId);
                                    }}
                                    className="flex-shrink-0 rounded-md p-1.5 text-gray-400 transition-colors hover:bg-rose-50 hover:text-rose-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 sm:opacity-0 sm:focus:opacity-100 sm:group-hover:opacity-100 sm:group-focus-within:opacity-100"
                                  >
                                    <Icon
                                      icon={IconProp.Trash}
                                      className="h-3.5 w-3.5"
                                    />
                                  </button>
                                </div>
                              )}
                            </>
                          )}
                        </li>
                      );
                    },
                  )}
                </ul>
              </section>
            );
          })}
        </div>
      )}

      {props.hasMore && props.onLoadMore ? (
        <div className="mt-4 flex justify-center">
          <button
            type="button"
            data-testid="ai-chat-history-load-more"
            disabled={props.isLoadingMore}
            onClick={() => {
              props.onLoadMore?.();
            }}
            className={`inline-flex items-center gap-1.5 rounded-lg border border-gray-200 bg-white px-3 py-1.5 text-xs font-medium text-gray-700 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${getHandDrawnButtonStateClassName(
              {
                isBusy: Boolean(props.isLoadingMore),
                hoverClassName: "hover:bg-gray-50 hover:text-gray-900",
              },
            )}`}
          >
            {props.isLoadingMore
              ? translator.translateText("Loading…")
              : translator.translateText("Load more")}
          </button>
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default AskAiHistory;
