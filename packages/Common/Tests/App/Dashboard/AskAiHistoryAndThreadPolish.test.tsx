import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import AskAiConversation from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiConversation";
import AskAiHistory, {
  ConversationDateGroup,
  groupConversationsByDate,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiHistory";
import ChatMessageList from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/ChatMessageList";
import { UseAiChat } from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/useAiChat";
import AIConversation from "../../../Models/DatabaseModels/AIConversation";
import AIConversationMessage from "../../../Models/DatabaseModels/AIConversationMessage";
import AIChatMessageRole from "../../../Types/AI/AIChatMessageRole";
import AIChatMessageStatus from "../../../Types/AI/AIChatMessageStatus";
import AIChatPermissionMode from "../../../Types/AI/AIChatPermissionMode";
import ObjectID from "../../../Types/ObjectID";

function makeConversation(data: {
  id: string;
  title: string;
  lastMessageAt: Date;
}): AIConversation {
  const item: AIConversation = new AIConversation(new ObjectID(data.id));
  item.title = data.title;
  item.lastMessageAt = data.lastMessageAt;
  return item;
}

function makeMessage(data: {
  id: string;
  role: AIChatMessageRole;
  content: string;
  status?: AIChatMessageStatus;
}): AIConversationMessage {
  const item: AIConversationMessage = new AIConversationMessage(
    new ObjectID(data.id),
  );
  item.role = data.role;
  item.contentInMarkdown = data.content;
  item.status = data.status || AIChatMessageStatus.Completed;
  item.createdAt = new Date("2026-10-08T12:00:00.000Z");
  return item;
}

type WriteTextMock = ReturnType<
  typeof jest.fn<(text: string) => Promise<void>>
>;

function installClipboard(writeText: WriteTextMock | undefined): void {
  Object.defineProperty(navigator, "clipboard", {
    value: writeText ? { writeText } : undefined,
    configurable: true,
  });
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(new Date("2026-10-08T15:00:00.000Z"));
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  installClipboard(undefined);
});

describe("AskAiHistory search, date grouping, inline rename, and Load more", () => {
  const sampleConversations: Array<AIConversation> = [
    makeConversation({
      id: "11111111-1111-4111-8111-111111111111",
      title: "Checkout latency spike",
      lastMessageAt: new Date("2026-10-08T14:00:00.000Z"),
    }),
    makeConversation({
      id: "22222222-2222-4222-8222-222222222222",
      title: "Redis eviction errors",
      lastMessageAt: new Date("2026-10-07T16:00:00.000Z"),
    }),
    makeConversation({
      id: "33333333-3333-4333-8333-333333333333",
      title: "Payments timeout investigation",
      lastMessageAt: new Date("2026-10-04T12:00:00.000Z"),
    }),
    makeConversation({
      id: "44444444-4444-4444-8444-444444444444",
      title: "Quarterly SLO review",
      lastMessageAt: new Date("2026-09-10T09:00:00.000Z"),
    }),
  ];

  test("groupConversationsByDate buckets into Today, Yesterday, Last 7 days, and Older", () => {
    const groups: Array<ConversationDateGroup> = groupConversationsByDate(
      sampleConversations,
      new Date("2026-10-08T15:00:00.000Z"),
    );

    expect(
      groups.map((g: ConversationDateGroup) => {
        return g.labelKey;
      }),
    ).toEqual(["Today", "Yesterday", "Last 7 days", "Older"]);
    expect(groups[0]!.conversations[0]!.conversation.title).toBe(
      "Checkout latency spike",
    );
    expect(groups[1]!.conversations[0]!.conversation.title).toBe(
      "Redis eviction errors",
    );
    expect(groups[2]!.conversations[0]!.conversation.title).toBe(
      "Payments timeout investigation",
    );
    expect(groups[3]!.conversations[0]!.conversation.title).toBe(
      "Quarterly SLO review",
    );
  });

  test("filters conversations via sticky searchbox, shows empty search state, and clears on Escape", () => {
    render(
      <AskAiHistory
        conversations={sampleConversations}
        activeConversationId={undefined}
        onOpenConversation={jest.fn()}
        onDeleteConversation={jest.fn()}
      />,
    );

    // Search uses type="search" (searchbox), not textbox.
    const search: HTMLElement = screen.getByRole("searchbox", {
      name: "Search conversations",
    });
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    expect(screen.getAllByTestId("ai-chat-history-group")).toHaveLength(4);

    fireEvent.change(search, { target: { value: "redis" } });
    expect(screen.getAllByTestId("ai-chat-history-row")).toHaveLength(1);
    expect(screen.getByText("Redis eviction errors")).toBeInTheDocument();

    fireEvent.change(search, { target: { value: "no-match-xyz" } });
    expect(
      screen.getByTestId("ai-chat-history-no-results"),
    ).toBeInTheDocument();

    fireEvent.keyDown(search, { key: "Escape" });
    expect(screen.getAllByTestId("ai-chat-history-row")).toHaveLength(4);
  });

  test("inline rename saves on Enter and cancels on Escape without closing the panel", () => {
    const onRename: Mock<(conversationId: string, title: string) => void> =
      jest.fn<(conversationId: string, title: string) => void>();
    const outerKeyDown: Mock = jest.fn();

    render(
      <div onKeyDown={outerKeyDown}>
        <AskAiHistory
          conversations={[sampleConversations[0]!]}
          activeConversationId={undefined}
          onOpenConversation={jest.fn()}
          onDeleteConversation={jest.fn()}
          onRenameConversation={onRename}
        />
      </div>,
    );

    fireEvent.click(screen.getByTestId("ai-chat-history-rename"));
    const input: HTMLElement = screen.getByTestId(
      "ai-chat-history-rename-input",
    );
    expect(input).toHaveValue("Checkout latency spike");

    // Esc cancels rename and stops propagation so the Ask AI panel stays open.
    fireEvent.keyDown(input, { key: "Escape" });
    expect(
      screen.queryByTestId("ai-chat-history-rename-input"),
    ).not.toBeInTheDocument();
    expect(onRename).not.toHaveBeenCalled();

    // Open again, edit, and submit with Enter.
    fireEvent.click(screen.getByTestId("ai-chat-history-rename"));
    const input2: HTMLElement = screen.getByTestId(
      "ai-chat-history-rename-input",
    );
    fireEvent.change(input2, { target: { value: "Checkout p99 root cause" } });
    fireEvent.keyDown(input2, { key: "Enter" });

    expect(onRename).toHaveBeenCalledWith(
      "11111111-1111-4111-8111-111111111111",
      "Checkout p99 root cause",
    );
  });

  test("Load more button triggers pagination when hasMore is true", () => {
    const onLoadMore: Mock = jest.fn();

    const { rerender } = render(
      <AskAiHistory
        conversations={sampleConversations}
        activeConversationId={undefined}
        onOpenConversation={jest.fn()}
        onDeleteConversation={jest.fn()}
        hasMore={true}
        isLoadingMore={false}
        onLoadMore={onLoadMore}
      />,
    );

    const loadMore: HTMLElement = screen.getByTestId(
      "ai-chat-history-load-more",
    );
    expect(loadMore).toHaveTextContent("Load more");
    fireEvent.click(loadMore);
    expect(onLoadMore).toHaveBeenCalledTimes(1);

    rerender(
      <AskAiHistory
        conversations={sampleConversations}
        activeConversationId={undefined}
        onOpenConversation={jest.fn()}
        onDeleteConversation={jest.fn()}
        hasMore={true}
        isLoadingMore={true}
        onLoadMore={onLoadMore}
      />,
    );
    expect(screen.getByTestId("ai-chat-history-load-more")).toBeDisabled();
    expect(screen.getByTestId("ai-chat-history-load-more")).toHaveTextContent(
      "Loading…",
    );
  });
});

describe("ChatMessageList Regenerate, user Copy & Edit & re-ask, and AskAiConversation Jump to bottom", () => {
  const messages: Array<AIConversationMessage> = [
    makeMessage({
      id: "aaaa1111-1111-4111-8111-111111111111",
      role: AIChatMessageRole.User,
      content: "Why did checkout latency spike?",
    }),
    makeMessage({
      id: "bbbb1111-1111-4111-8111-111111111111",
      role: AIChatMessageRole.Assistant,
      content: "First answer.",
    }),
    makeMessage({
      id: "aaaa2222-2222-4222-8222-222222222222",
      role: AIChatMessageRole.User,
      content: "Show the failing pods.",
    }),
    makeMessage({
      id: "bbbb2222-2222-4222-8222-222222222222",
      role: AIChatMessageRole.Assistant,
      content: "Latest completed answer.",
    }),
  ];

  test("renders Regenerate only on the latest completed assistant answer and supports user Copy + Edit & re-ask", async () => {
    const writeText: WriteTextMock = jest.fn<(text: string) => Promise<void>>(
      async (): Promise<void> => {},
    );
    installClipboard(writeText);

    const onRegenerate: Mock = jest.fn();
    const onEditAndReask: Mock = jest.fn();

    render(
      <ChatMessageList
        messages={messages}
        isSubmittingApproval={false}
        onRespondToApproval={jest.fn()}
        onRegenerate={onRegenerate}
        onEditAndReask={onEditAndReask}
      />,
    );

    const regenerateButtons: Array<HTMLElement> =
      screen.getAllByTestId("ai-chat-regenerate");
    expect(regenerateButtons).toHaveLength(1);
    fireEvent.click(regenerateButtons[0]!);
    expect(onRegenerate).toHaveBeenCalledWith(
      "bbbb2222-2222-4222-8222-222222222222",
    );

    const userQuestions: Array<HTMLElement> =
      screen.getAllByTestId("ai-chat-question");
    expect(userQuestions).toHaveLength(2);

    const firstCopyButton: HTMLElement = within(userQuestions[0]!).getByTestId(
      "ai-chat-copy-question",
    );
    await act(async () => {
      fireEvent.click(firstCopyButton);
    });
    expect(writeText).toHaveBeenCalledWith("Why did checkout latency spike?");
    expect(firstCopyButton).toHaveAttribute("data-copy-state", "copied");

    const secondEditButton: HTMLElement = within(userQuestions[1]!).getByTestId(
      "ai-chat-edit-question",
    );
    fireEvent.click(secondEditButton);
    expect(onEditAndReask).toHaveBeenCalledWith("Show the failing pods.");
  });

  test("AskAiConversation wires Edit & re-ask to populate and focus composer, and toggles Jump to bottom on scroll", () => {
    const setInputValue: Mock = jest.fn();
    const retryAnswer: Mock = jest.fn();
    const onFocusComposer: Mock = jest.fn();

    const chat: UseAiChat = {
      conversations: [],
      activeConversationId: "11111111-1111-4111-8111-111111111111",
      activeConversationTitle: "Test",
      messages,
      runEvents: [],
      latestRun: undefined,
      inputValue: "",
      setInputValue,
      isSending: false,
      isWorking: false,
      isAwaitingApproval: false,
      isConversationView: true,
      error: "",
      setError: jest.fn(),
      refusedQuestion: "",
      providers: [],
      providersLoaded: true,
      unavailableReason: null,
      selectedProviderId: undefined,
      setSelectedProviderId: jest.fn(),
      selectedProvider: undefined,
      permissionMode: AIChatPermissionMode.AskForApproval,
      setPermissionMode: jest.fn(),
      pageContext: null,
      isPageContextAttached: false,
      setIsPageContextAttached: jest.fn(),
      isSubmittingApproval: false,
      respondToApproval: async () => {},
      sendMessage: async () => {},
      cancelRun: async () => {},
      isCancelling: false,
      sendFeedback: async () => {},
      openConversation: jest.fn(),
      newConversation: jest.fn(),
      deleteConversation: jest.fn(),
      renameConversation: async () => {},
      hasMoreConversations: false,
      isLoadingMoreConversations: false,
      loadMoreConversations: async () => {},
      isLoadingConversation: false,
      retryAnswer,
    };

    render(<AskAiConversation chat={chat} onFocusComposer={onFocusComposer} />);

    fireEvent.click(screen.getAllByTestId("ai-chat-edit-question")[0]!);
    expect(setInputValue).toHaveBeenCalledWith(
      "Why did checkout latency spike?",
    );
    expect(onFocusComposer).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("ai-chat-regenerate"));
    expect(retryAnswer).toHaveBeenCalledWith(
      "bbbb2222-2222-4222-8222-222222222222",
    );

    const thread: HTMLElement = screen.getByTestId("ai-chat-thread");
    const scrollToSpy: Mock = jest.fn();
    Object.defineProperty(thread, "scrollTo", {
      value: scrollToSpy,
      configurable: true,
    });
    Object.defineProperty(thread, "scrollHeight", {
      value: 1800,
      configurable: true,
    });
    Object.defineProperty(thread, "clientHeight", {
      value: 500,
      configurable: true,
    });
    Object.defineProperty(thread, "scrollTop", {
      value: 200,
      writable: true,
      configurable: true,
    });

    fireEvent.scroll(thread);
    const jumpButton: HTMLElement = screen.getByTestId(
      "ai-chat-jump-to-bottom",
    );
    expect(jumpButton).toBeInTheDocument();

    fireEvent.click(jumpButton);
    expect(scrollToSpy).toHaveBeenCalledWith(
      expect.objectContaining({ top: 1800 }),
    );
    expect(
      screen.queryByTestId("ai-chat-jump-to-bottom"),
    ).not.toBeInTheDocument();
  });
});
