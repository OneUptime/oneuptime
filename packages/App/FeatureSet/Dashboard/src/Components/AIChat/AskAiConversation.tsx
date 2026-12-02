import ChatMessageList from "./ChatMessageList";
import { ToolDecision } from "./ToolApprovalCard";
import { ChatMessageFeedback, UseAiChat } from "./useAiChat";
import AIConversationMessage from "Common/Models/DatabaseModels/AIConversationMessage";
import AIChatMessageRole from "Common/Types/AI/AIChatMessageRole";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

export interface ComponentProps {
  chat: UseAiChat;
  onFocusComposer?: (() => void) | undefined;
}

// The room left above a question scrolled to the top: the thread's padding.
const QUESTION_TOP_GAP_PX: number = 16;

// Distance from the bottom of the scroll viewport before showing "Jump to bottom".
export const JUMP_TO_BOTTOM_THRESHOLD_PX: number = 120;

function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

/*
 * The conversation, and how it scrolls. Nothing follows the answer as it
 * comes in: a question just asked is scrolled to the top, and the answer
 * is written into the room below it - the last turn is at least as tall as
 * the conversation's window - so nothing on screen moves while it arrives,
 * and a long answer is read from its first line, not caught at its last.
 * A conversation opened from the history shows its last question the same
 * way.
 */
const AskAiConversation: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const chat: UseAiChat = props.chat;
  const scrollRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const lastTurnRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const [viewportHeight, setViewportHeight] = useState<number>(0);
  const [showJumpToBottom, setShowJumpToBottom] = useState<boolean>(false);

  const updateJumpToBottom: () => void = useCallback((): void => {
    const container: HTMLDivElement | null = scrollRef.current;
    if (!container) {
      setShowJumpToBottom(false);
      return;
    }

    const distanceFromBottom: number =
      container.scrollHeight - container.scrollTop - container.clientHeight;
    const isScrollable: boolean =
      container.scrollHeight >
      container.clientHeight + JUMP_TO_BOTTOM_THRESHOLD_PX;
    setShowJumpToBottom(
      isScrollable && distanceFromBottom > JUMP_TO_BOTTOM_THRESHOLD_PX,
    );
  }, []);

  const scrollToBottom: () => void = useCallback((): void => {
    const container: HTMLDivElement | null = scrollRef.current;
    if (!container) {
      return;
    }
    if (typeof container.scrollTo === "function") {
      container.scrollTo({
        top: container.scrollHeight,
        behavior: prefersReducedMotion() ? "auto" : "smooth",
      });
    } else {
      container.scrollTop = container.scrollHeight;
    }
    setShowJumpToBottom(false);
  }, []);

  // The conversation window's height, followed as the panel resizes.
  useLayoutEffect(() => {
    const container: HTMLDivElement | null = scrollRef.current;

    if (!container) {
      return undefined;
    }

    const measure: () => void = (): void => {
      setViewportHeight(container.clientHeight);
      updateJumpToBottom();
    };

    measure();

    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", measure);
      return () => {
        window.removeEventListener("resize", measure);
      };
    }

    const observer: ResizeObserver = new ResizeObserver(measure);
    observer.observe(container);

    return () => {
      observer.disconnect();
    };
  }, [updateJumpToBottom]);

  useEffect(() => {
    updateJumpToBottom();
  }, [chat.messages.length, chat.activeConversationId, updateJumpToBottom]);

  const questionCount: number = chat.messages.filter(
    (message: AIConversationMessage): boolean => {
      return message.role === AIChatMessageRole.User;
    },
  ).length;

  const scrollToLastQuestion: (isSmooth: boolean) => void = (
    isSmooth: boolean,
  ): void => {
    const container: HTMLDivElement | null = scrollRef.current;
    const lastTurn: HTMLDivElement | null = lastTurnRef.current;

    if (!container || !lastTurn || typeof container.scrollTo !== "function") {
      return;
    }

    const top: number =
      lastTurn.getBoundingClientRect().top -
      container.getBoundingClientRect().top +
      container.scrollTop -
      QUESTION_TOP_GAP_PX;

    container.scrollTo({
      top: Math.max(top, 0),
      behavior: isSmooth && !prefersReducedMotion() ? "smooth" : "auto",
    });
  };

  /*
   * A question just asked: scrolled to the top as it is sent. A
   * conversation that comes into view - opened from the history, or the
   * panel opened again on it - shows its last question at once.
   */
  const shownConversationRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  const questionCountRef: React.MutableRefObject<number> = useRef<number>(0);

  useEffect(() => {
    const conversationKey: string = chat.activeConversationId || "";

    if (chat.isLoadingConversation) {
      return;
    }

    if (conversationKey !== shownConversationRef.current) {
      const isFirstSend: boolean =
        shownConversationRef.current === "" && questionCount <= 1;
      shownConversationRef.current = conversationKey;
      questionCountRef.current = questionCount;

      // The first question of a conversation started here is already on top.
      if (!isFirstSend) {
        scrollToLastQuestion(false);
      }
      return;
    }

    if (questionCount > questionCountRef.current) {
      scrollToLastQuestion(true);
    }

    questionCountRef.current = questionCount;
  }, [chat.activeConversationId, chat.isLoadingConversation, questionCount]);

  return (
    <div className="relative h-full">
      <div
        ref={scrollRef}
        data-testid="ai-chat-thread"
        onScroll={updateJumpToBottom}
        /*
         * overscroll-contain in addition to the page lock, not instead of
         * it: it stops the wheel past the end of the thread from chaining
         * outward at all, so no rubber-band or pull-to-refresh fires on the
         * surface behind.
         */
        className="h-full overflow-y-auto overscroll-contain"
      >
        <div className="mx-auto w-full max-w-3xl p-4">
          {chat.isLoadingConversation && chat.messages.length === 0 ? (
            <div
              role="status"
              data-testid="ai-chat-thread-loading"
              className="flex justify-center py-16"
            >
              <span className="sr-only">
                {translator.translateText("Loading…")}
              </span>
              <span
                aria-hidden="true"
                className="h-5 w-5 animate-spin rounded-full border-2 border-gray-200 border-t-gray-500 motion-reduce:animate-none"
              ></span>
            </div>
          ) : (
            <ChatMessageList
              /*
               * One log region per conversation: a conversation opened from
               * the history is read as it is, not announced message by
               * message as if it were being written.
               */
              key={chat.activeConversationId || "new"}
              messages={chat.messages}
              latestRun={chat.latestRun}
              isWorking={chat.isWorking}
              runEvents={chat.runEvents}
              lastTurnRef={lastTurnRef}
              lastTurnMinHeight={
                viewportHeight > 0
                  ? Math.max(viewportHeight - 2 * QUESTION_TOP_GAP_PX, 0)
                  : undefined
              }
              isSubmittingApproval={chat.isSubmittingApproval}
              onRespondToApproval={(
                assistantMessageId: string,
                decisions: Array<ToolDecision>,
              ) => {
                chat
                  .respondToApproval(assistantMessageId, decisions)
                  .catch(() => {
                    // handled in the hook
                  });
              }}
              onFeedback={(
                messageId: string,
                feedback: ChatMessageFeedback | null,
              ) => {
                chat.sendFeedback(messageId, feedback).catch(() => {
                  // handled in the hook
                });
              }}
              onRetry={(assistantMessageId: string) => {
                chat.retryAnswer(assistantMessageId);
              }}
              onRegenerate={(assistantMessageId: string) => {
                chat.retryAnswer(assistantMessageId);
              }}
              onEditAndReask={(prompt: string) => {
                chat.setInputValue(prompt);
                props.onFocusComposer?.();
              }}
            />
          )}
        </div>
      </div>
      {showJumpToBottom ? (
        <div className="pointer-events-none absolute inset-x-0 bottom-3 z-10 flex justify-center">
          <button
            type="button"
            data-testid="ai-chat-jump-to-bottom"
            aria-label={translator.translateText("Jump to bottom") as string}
            onClick={scrollToBottom}
            className="pointer-events-auto inline-flex items-center gap-1.5 rounded-full border border-gray-200 bg-white/95 px-3 py-1.5 text-xs font-medium text-gray-700 shadow-md transition-colors hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            <Icon icon={IconProp.ArrowDown} className="h-3.5 w-3.5" />
            <span>{translator.translateText("Jump to bottom")}</span>
          </button>
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default AskAiConversation;
