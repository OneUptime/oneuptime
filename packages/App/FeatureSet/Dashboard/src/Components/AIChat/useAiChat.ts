import ProductEvents from "Common/UI/Utils/ProductEvents";
import { ProductEventName } from "Common/Types/Analytics/ProductEvent";
import AIConversation from "Common/Models/DatabaseModels/AIConversation";
import AIConversationMessage, {
  AIConversationMessageFeedback,
} from "Common/Models/DatabaseModels/AIConversationMessage";
import AIRun from "Common/Models/DatabaseModels/AIRun";
import AIRunEvent from "Common/Models/DatabaseModels/AIRunEvent";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import AIChatMessageRole from "Common/Types/AI/AIChatMessageRole";
import AIChatMessageStatus from "Common/Types/AI/AIChatMessageStatus";
import { AIChatPageContextHelper } from "Common/Types/AI/AIChatPageContext";
import AIChatPermissionMode, {
  AIChatPermissionModeHelper,
} from "Common/Types/AI/AIChatPermissionMode";
import { AIChatToolAction } from "Common/Types/AI/AIChatTypes";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import OneUptimeDate from "Common/Types/Date";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ModelEventType from "Common/Types/Realtime/ModelEventType";
import ObjectID from "Common/Types/ObjectID";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import Realtime from "Common/UI/Utils/Realtime";
import CoalescedRefresh from "Common/UI/Utils/CoalescedRefresh";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { useCallback, useEffect, useRef, useState } from "react";
import { useLocation } from "react-router-dom";
import { isAIAccessibleOnCurrentPlan } from "../AI/AIPlanGate";
import EventName from "../../Utils/EventName";
import { getAskAiReaderTimezone } from "./AskAiReaderTimezone";
import WorkflowChangesSeen from "./WorkflowChangedByAi";
import {
  getOldestActiveMessageTime,
  getRunBeingWritten,
  layNewestMessagesOver,
} from "./AskAiAnswerBeingWritten";
import {
  getSetupApprovedEvent,
  takeNewSetupProposal,
} from "./AskAiSetupEvents";
import {
  getAnswerRatedEvent,
  takeNewDocsNotCovered,
} from "./AskAiAnswerEvents";
import AIChatUnavailableReason, {
  getAIChatUnavailableReason,
} from "./AIChatAvailability";
import PageContextUtil, {
  DashboardPageContext,
  ResolvedPageEntity,
} from "./PageContext";

// The thumbs rating a user can put on an assistant answer.
export type ChatMessageFeedback = AIConversationMessageFeedback;

/*
 * While an answer is written, Ask AI reads it again when its run says it
 * moved on (the run's own realtime room: a step started or ended, the
 * answer is written) and, when the run has said nothing for a while, every
 * two seconds - only while the tab is shown, never two reads at once and
 * never more than one a second (#12440).
 */
export const ASK_AI_POLL_INTERVAL_MS: number = 2000;
export const ASK_AI_REFRESH_MIN_INTERVAL_MS: number = 1000;
// A read this recent, for the run's own news, stands in for the poll's.
const ASK_AI_POLL_SKIP_AFTER_READ_MS: number =
  (ASK_AI_POLL_INTERVAL_MS * 3) / 4;
const CONVERSATIONS_PAGE_SIZE: number = 25;

/*
 * A provider the user can pick in the chat provider switcher. Mirrors the
 * shape returned by POST /ai-chat/providers — secrets are never included.
 */
export interface ChatProvider {
  id: string;
  name: string;
  description: string | null;
  llmType: string | null;
  modelName: string | null;
  isDefault: boolean;
  isGlobal: boolean;
}

export interface UseAiChat {
  conversations: Array<AIConversation>;
  activeConversationId: string | undefined;
  activeConversationTitle: string;
  messages: Array<AIConversationMessage>;
  runEvents: Array<AIRunEvent>;
  latestRun: AIRun | undefined;
  inputValue: string;
  setInputValue: (value: string) => void;
  isSending: boolean;
  isWorking: boolean;
  isAwaitingApproval: boolean;
  isConversationView: boolean;
  error: string;
  setError: (error: string) => void;
  /*
   * The question the server refused to take - over a limit, its
   * subscription unpaid, too busy right now - for the docs results drawn
   * beside why (#7063). "" once a question is taken or the error is gone.
   */
  refusedQuestion: string;
  providers: Array<ChatProvider>;
  /*
   * True once the provider list has actually loaded — lets the UI tell "no
   * providers configured" apart from "still fetching / fetch failed" (the
   * latter fails open and shows the normal home).
   */
  providersLoaded: boolean;
  /*
   * Why Ask AI cannot take a question right now — the project's plan, its
   * `enableAi` kill switch, or a project with no LLM provider at all. Null
   * when AI is usable, and null while the answer is still unknown: this
   * decides what the user is TOLD, so it fails open (see
   * getAIChatUnavailableReason).
   */
  unavailableReason: AIChatUnavailableReason | null;
  selectedProviderId: string | undefined;
  setSelectedProviderId: (id: string | undefined) => void;
  selectedProvider: ChatProvider | undefined;
  permissionMode: AIChatPermissionMode;
  setPermissionMode: (mode: AIChatPermissionMode) => void;
  /*
   * What the user was looking at when they opened this chat surface (an
   * incident, a monitor, the logs explorer, …). Null when the page carries no
   * useful context. While attached, it is sent with every message so the
   * agent knows what "this incident" means; the composer chip toggles it.
   */
  pageContext: DashboardPageContext | null;
  isPageContextAttached: boolean;
  setIsPageContextAttached: (attached: boolean) => void;
  isSubmittingApproval: boolean;
  respondToApproval: (
    assistantMessageId: string,
    decisions: Array<{ toolCallId: string; approved: boolean }>,
  ) => Promise<void>;
  sendMessage: (contentOverride?: string) => Promise<void>;
  /*
   * Stops the in-flight run for the active conversation: the server marks the
   * run Cancelled and finalizes the assistant message as "Stopped by user."
   * so the conversation unlocks immediately.
   */
  cancelRun: () => Promise<void>;
  isCancelling: boolean;
  // Thumbs up/down on an assistant answer; null clears the rating.
  sendFeedback: (
    messageId: string,
    feedback: ChatMessageFeedback | null,
  ) => Promise<void>;
  openConversation: (conversationId: string) => void;
  newConversation: () => void;
  deleteConversation: (conversationId: string) => void;
  renameConversation: (conversationId: string, title: string) => Promise<void>;
  hasMoreConversations: boolean;
  isLoadingMoreConversations: boolean;
  loadMoreConversations: () => Promise<void>;
  /*
   * True from opening a conversation until its messages arrive, so a
   * surface can say it is loading rather than show an empty thread.
   */
  isLoadingConversation: boolean;
  /*
   * Asks again the question an answer was for (whether failed or completed),
   * as a new turn of the same conversation.
   */
  retryAnswer: (assistantMessageId: string) => void;
}

/*
 * The whole Ask AI experience as a headless hook, behind the Ask AI panel
 * (AskAiPanel): optimistic sends, and, while an answer is written,
 * change-detected reads of it, sped up by its run's own realtime news.
 *
 * `enabled` gates every fetch: nothing is read until Ask AI is first
 * opened. It stays on after that, so an answer still being written arrives
 * while the panel is closed. `isVisible` - the panel is on screen - gates
 * what only matters to someone looking at it: which page they are on, and
 * that record's title.
 */
export function useAiChat(options: {
  enabled: boolean;
  isVisible?: boolean | undefined;
}): UseAiChat {
  const translator: Translator = useTranslator();
  const { enabled } = options;
  const isVisible: boolean = options.isVisible ?? enabled;

  /*
   * The current route — page context re-detects on navigation so a panel left
   * open while the user browses from incident A to incident B never keeps
   * sending stale "this incident = A" context.
   */
  const locationPathname: string = useLocation().pathname;

  const [conversations, setConversations] = useState<Array<AIConversation>>([]);
  const [conversationsTotalCount, setConversationsTotalCount] =
    useState<number>(0);
  const [isLoadingMoreConversations, setIsLoadingMoreConversations] =
    useState<boolean>(false);
  const [activeConversationId, setActiveConversationId] = useState<
    string | undefined
  >(undefined);
  const [messages, setMessages] = useState<Array<AIConversationMessage>>([]);
  const [runEvents, setRunEvents] = useState<Array<AIRunEvent>>([]);
  const [latestRun, setLatestRun] = useState<AIRun | undefined>(undefined);
  const [inputValue, setInputValue] = useState<string>("");
  const [isSending, setIsSending] = useState<boolean>(false);
  const [isAwaitingResponse, setIsAwaitingResponse] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  /*
   * The question the server refused, with the error it refused it with:
   * its docs show while that error does, and go with it (#7063).
   */
  const [refused, setRefused] = useState<{
    question: string;
    error: string;
  } | null>(null);
  const refusedQuestion: string =
    refused && error && refused.error === error ? refused.question : "";

  const [providers, setProviders] = useState<Array<ChatProvider>>([]);
  const [providersLoaded, setProvidersLoaded] = useState<boolean>(false);
  /*
   * Project.enableAi, as reported by the providers endpoint. Starts true so a
   * surface that has not asked yet (or asked and was refused) behaves exactly
   * as it did before, rather than accusing a healthy project of having AI off.
   */
  const [isProjectAIEnabled, setIsProjectAIEnabled] = useState<boolean>(true);
  const [selectedProviderId, setSelectedProviderId] = useState<
    string | undefined
  >(undefined);
  const [permissionMode, setPermissionMode] = useState<AIChatPermissionMode>(
    AIChatPermissionModeHelper.getDefault(),
  );
  const [isSubmittingApproval, setIsSubmittingApproval] =
    useState<boolean>(false);
  const [pageContext, setPageContext] = useState<DashboardPageContext | null>(
    null,
  );
  const [isPageContextAttached, setIsPageContextAttached] =
    useState<boolean>(false);
  const [isLoadingConversation, setIsLoadingConversation] =
    useState<boolean>(false);

  const conversationsRef: React.MutableRefObject<Array<AIConversation>> =
    useRef<Array<AIConversation>>(conversations);
  conversationsRef.current = conversations;

  const isLoadingMoreConversationsRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const activeConversationIdRef: React.MutableRefObject<string | undefined> =
    useRef<string | undefined>(undefined);
  const workflowChangesSeen: React.MutableRefObject<WorkflowChangesSeen> =
    useRef<WorkflowChangesSeen>(new WorkflowChangesSeen());
  activeConversationIdRef.current = activeConversationId;

  const selectedProviderIdRef: React.MutableRefObject<string | undefined> =
    useRef<string | undefined>(undefined);
  selectedProviderIdRef.current = selectedProviderId;

  const permissionModeRef: React.MutableRefObject<AIChatPermissionMode> =
    useRef<AIChatPermissionMode>(permissionMode);
  permissionModeRef.current = permissionMode;

  /*
   * The language the Dashboard is read in, sent with every question and
   * every approval: a monitor Ask AI sets up names its criteria, incident
   * and alert in it, as the guided setup does for the same person (#7247).
   */
  const languageRef: React.MutableRefObject<string> = useRef<string>(
    translator.language,
  );
  languageRef.current = translator.language;

  const pageContextRef: React.MutableRefObject<DashboardPageContext | null> =
    useRef<DashboardPageContext | null>(null);
  pageContextRef.current = pageContext;

  const isPageContextAttachedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  isPageContextAttachedRef.current = isPageContextAttached;

  /*
   * Keep an explicit removal when navigation leaves no composer chip. Omitting
   * pageContext would otherwise restore the conversation's saved subject.
   */
  const isPageContextExplicitlyDetachedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const changePageContextAttachment: (attached: boolean) => void = useCallback(
    (attached: boolean): void => {
      isPageContextExplicitlyDetachedRef.current = !attached;
      isPageContextAttachedRef.current = attached;
      setIsPageContextAttached(attached);
    },
    [],
  );

  const latestRunIdRef: React.MutableRefObject<string | undefined> = useRef<
    string | undefined
  >(undefined);
  const messagesSignatureRef: React.MutableRefObject<string> =
    useRef<string>("");
  const eventsSignatureRef: React.MutableRefObject<string> = useRef<string>("");
  /*
   * The answers whose setup plan was counted as proposed (issue #6829), and
   * the messages as last drawn, which an approval reads its plan from.
   */
  const setupPlansSeenRef: React.MutableRefObject<Set<string>> = useRef<
    Set<string>
  >(new Set<string>());
  /*
   * The answers seen being written, and those already decided, for
   * ask_ai/docs_not_covered (#7064): counted once, and only for an answer
   * the person watched being written.
   */
  const answersBeingWrittenRef: React.MutableRefObject<Set<string>> = useRef<
    Set<string>
  >(new Set<string>());
  const answersDecidedRef: React.MutableRefObject<Set<string>> = useRef<
    Set<string>
  >(new Set<string>());
  const messagesRef: React.MutableRefObject<Array<AIConversationMessage>> =
    useRef<Array<AIConversationMessage>>([]);
  messagesRef.current = messages;

  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const projectIdString: string = projectId?.toString() || "";

  const selectedProvider: ChatProvider | undefined = providers.find(
    (provider: ChatProvider) => {
      return provider.id === selectedProviderId;
    },
  );

  const unavailableReason: AIChatUnavailableReason | null =
    getAIChatUnavailableReason({
      isAccessibleOnPlan: isAIAccessibleOnCurrentPlan(),
      isProjectAIEnabled: isProjectAIEnabled,
      hasLoadedProviders: providersLoaded,
      providerCount: providers.length,
    });

  const activeConversationTitle: string =
    conversations
      .find((conversation: AIConversation) => {
        return conversation.id?.toString() === activeConversationId;
      })
      ?.title?.toString() ||
    (translator.translateText("Conversation") as string);

  const isConversationView: boolean =
    Boolean(activeConversationId) || messages.length > 0 || isAwaitingResponse;

  // ---- data ----------------------------------------------------------------

  const fetchProviders: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(APP_API_URL.toString() + "/ai-chat/providers"),
            data: {},
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        const data: JSONObject = response.data as JSONObject;
        const list: Array<ChatProvider> = (
          (data["providers"] as JSONArray) || []
        ).map((provider: JSONObject) => {
          return {
            id: provider["id"] as string,
            name: provider["name"] as string,
            description: (provider["description"] as string) || null,
            llmType: (provider["llmType"] as string) || null,
            modelName: (provider["modelName"] as string) || null,
            isDefault: Boolean(provider["isDefault"]),
            isGlobal: Boolean(provider["isGlobal"]),
          };
        });

        setProviders(list);
        setProvidersLoaded(true);
        setIsProjectAIEnabled(data["isAIEnabledForProject"] !== false);

        // Default the picker to the project's resolved provider on first load.
        const defaultProviderId: string | undefined =
          (data["defaultProviderId"] as string) || undefined;

        if (!selectedProviderIdRef.current) {
          setSelectedProviderId(
            defaultProviderId || (list.length > 0 ? list[0]!.id : undefined),
          );
        }
      } catch {
        // The picker is optional — a failure just means the default is used.
      }
    }, []);

  /*
   * The list is deliberately sent with an EMPTY query. Conversations are
   * personal, and the scoping is enforced server-side: AIConversationService
   * pins every non-root read to createdByUserId = <requesting user>, so a
   * client-side filter here would be decoration that hides where the
   * guarantee actually lives. Common/Tests/Server/Services/AIChatPrivacyPin
   * holds that pin in place.
   */
  const fetchConversations: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      try {
        const result: ListResult<AIConversation> =
          await ModelAPI.getList<AIConversation>({
            modelType: AIConversation,
            query: {},
            select: {
              _id: true,
              title: true,
              lastMessageAt: true,
              llmProviderId: true,
              permissionMode: true,
            },
            sort: {
              lastMessageAt: SortOrder.Descending,
            },
            limit: CONVERSATIONS_PAGE_SIZE,
            skip: 0,
          });
        setConversations(result.data);
        setConversationsTotalCount(
          typeof result.count === "number" ? result.count : result.data.length,
        );
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      }
    }, []);

  const loadMoreConversations: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      if (isLoadingMoreConversationsRef.current) {
        return;
      }

      isLoadingMoreConversationsRef.current = true;
      setIsLoadingMoreConversations(true);

      try {
        const skip: number = conversationsRef.current.length;
        const result: ListResult<AIConversation> =
          await ModelAPI.getList<AIConversation>({
            modelType: AIConversation,
            query: {},
            select: {
              _id: true,
              title: true,
              lastMessageAt: true,
              llmProviderId: true,
              permissionMode: true,
            },
            sort: {
              lastMessageAt: SortOrder.Descending,
            },
            limit: CONVERSATIONS_PAGE_SIZE,
            skip: skip,
          });

        let mergedLength: number = skip;
        setConversations((current: Array<AIConversation>) => {
          const seenIds: Set<string> = new Set(
            current
              .map((item: AIConversation): string => {
                return item.id?.toString() || "";
              })
              .filter(Boolean),
          );
          const appended: Array<AIConversation> = result.data.filter(
            (item: AIConversation): boolean => {
              const id: string = item.id?.toString() || "";
              if (!id || seenIds.has(id)) {
                return false;
              }
              seenIds.add(id);
              return true;
            },
          );
          const merged: Array<AIConversation> = [...current, ...appended];
          mergedLength = merged.length;
          return merged;
        });

        setConversationsTotalCount(
          typeof result.count === "number" ? result.count : mergedLength,
        );
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      } finally {
        isLoadingMoreConversationsRef.current = false;
        setIsLoadingMoreConversations(false);
      }
    }, []);

  const fetchRunEvents: (runId: ObjectID) => Promise<void> = useCallback(
    async (runId: ObjectID): Promise<void> => {
      const result: ListResult<AIRunEvent> = await ModelAPI.getList<AIRunEvent>(
        {
          modelType: AIRunEvent,
          query: {
            aiRunId: runId,
          },
          select: {
            _id: true,
            eventType: true,
            toolName: true,
            resultSummary: true,
            sequence: true,
          },
          sort: {
            sequence: SortOrder.Ascending,
          },
          limit: 100,
          skip: 0,
        },
      );

      const signature: string = `${result.data.length}:${result.data[
        result.data.length - 1
      ]?.id?.toString()}`;

      if (signature !== eventsSignatureRef.current) {
        eventsSignatureRef.current = signature;
        setRunEvents(result.data);
      }
    },
    [],
  );

  /*
   * Reads the thread: whole, or - `since`, for a read in the background
   * while an answer is written - only its messages from the oldest one
   * still going on, laid over the rest as last read (#12440).
   */
  const fetchMessages: (
    conversationId: string,
    options?: { since?: Date | undefined } | undefined,
  ) => Promise<void> = useCallback(
    async (
      conversationId: string,
      options?: { since?: Date | undefined } | undefined,
    ): Promise<void> => {
      const since: Date | undefined = options?.since;

      try {
        const result: ListResult<AIConversationMessage> =
          await ModelAPI.getList<AIConversationMessage>({
            modelType: AIConversationMessage,
            query: {
              conversationId: new ObjectID(conversationId),
              ...(since
                ? { createdAt: new GreaterThanOrEqual<Date>(since) }
                : {}),
            },
            select: {
              _id: true,
              role: true,
              contentInMarkdown: true,
              status: true,
              citations: true,
              widgets: true,
              toolActions: true,
              errorMessage: true,
              aiRunId: true,
              createdAt: true,
              userFeedback: true,
            },
            sort: {
              createdAt: SortOrder.Descending,
            },
            limit: 50,
            skip: 0,
          });

        if (activeConversationIdRef.current !== conversationId) {
          return;
        }

        const ordered: Array<AIConversationMessage> = since
          ? layNewestMessagesOver({
              held: messagesRef.current,
              since: since,
              newestFirst: result.data,
            })
          : [...result.data].reverse();

        const signature: string = ordered
          .map((message: AIConversationMessage) => {
            return `${message.id?.toString()}:${message.status}:${
              (message.citations || []).length
            }:${(message.widgets || []).length}:${(message.toolActions || [])
              .map((action: AIChatToolAction) => {
                return action.status;
              })
              .join(",")}:${(message.contentInMarkdown || "").length}:${
              message.userFeedback || ""
            }`;
          })
          .join("|");

        if (signature !== messagesSignatureRef.current) {
          messagesSignatureRef.current = signature;
          setMessages(ordered);
        }

        /*
         * A setup plan waiting on its card (issue #6829), counted once per
         * answer: its parts and how many, never what they name.
         */
        for (const message of ordered) {
          const proposed: JSONObject | null = takeNewSetupProposal({
            message: message,
            seen: setupPlansSeenRef.current,
            permissionMode: String(permissionModeRef.current || ""),
          });

          if (proposed) {
            ProductEvents.send(ProductEventName.AskAiSetupProposed, proposed);
          }

          /*
           * An answer the docs did not cover (#7064), once: the docs pages
           * it read, never the question.
           */
          const notCovered: JSONObject | null = takeNewDocsNotCovered({
            message: message,
            writing: answersBeingWrittenRef.current,
            counted: answersDecidedRef.current,
          });

          if (notCovered) {
            ProductEvents.send(
              ProductEventName.AskAiDocsNotCovered,
              notCovered,
            );
          }
        }

        // A workflow's Builder behind the panel reads what was just done to it.
        for (const workflowId of workflowChangesSeen.current.read({
          conversationId: conversationId.toString(),
          messages: ordered,
        })) {
          GlobalEvents.dispatchEvent(EventName.WORKFLOW_CHANGED_BY_AI, {
            workflowId: workflowId,
          });
        }

        const workingMessage: AIConversationMessage | undefined =
          result.data.find((message: AIConversationMessage) => {
            return (
              message.status === AIChatMessageStatus.InProgress ||
              message.status === AIChatMessageStatus.Pending
            );
          });

        if (workingMessage?.aiRunId) {
          await fetchRunEvents(workingMessage.aiRunId);
        } else if (eventsSignatureRef.current) {
          eventsSignatureRef.current = "";
          setRunEvents([]);
        }

        const lastCompleted: AIConversationMessage | undefined =
          result.data.find((message: AIConversationMessage) => {
            return (
              message.status === AIChatMessageStatus.Completed &&
              message.aiRunId
            );
          });

        if (
          lastCompleted?.aiRunId &&
          lastCompleted.aiRunId.toString() !== latestRunIdRef.current
        ) {
          const run: AIRun | null = await ModelAPI.getItem<AIRun>({
            modelType: AIRun,
            id: lastCompleted.aiRunId,
            select: {
              totalTokens: true,
              totalCostInUSDCents: true,
              toolCallCount: true,
              llmCallCount: true,
              egressManifest: true,
            },
          });
          if (run) {
            latestRunIdRef.current = lastCompleted.aiRunId.toString();
            setLatestRun(run);
          }
        }
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      }
    },
    [fetchRunEvents],
  );

  const resetConversationState: () => void = useCallback((): void => {
    setMessages([]);
    setRunEvents([]);
    setLatestRun(undefined);
    latestRunIdRef.current = undefined;
    messagesSignatureRef.current = "";
    eventsSignatureRef.current = "";
  }, []);

  // Reset everything when the project changes.
  const lastProjectIdRef: React.MutableRefObject<string> =
    useRef<string>(projectIdString);

  useEffect(() => {
    if (lastProjectIdRef.current === projectIdString) {
      return;
    }
    lastProjectIdRef.current = projectIdString;
    isPageContextExplicitlyDetachedRef.current = false;
    setConversations([]);
    setConversationsTotalCount(0);
    isLoadingMoreConversationsRef.current = false;
    setIsLoadingMoreConversations(false);
    setActiveConversationId(undefined);
    activeConversationIdRef.current = undefined;
    setProviders([]);
    setProvidersLoaded(false);
    setSelectedProviderId(undefined);
    setPermissionMode(AIChatPermissionModeHelper.getDefault());
    resetConversationState();
    setError("");
    if (enabled) {
      fetchConversations().catch(() => {
        // handled in fetchConversations
      });
      fetchProviders().catch(() => {
        // optional
      });
    }
  }, [
    projectIdString,
    enabled,
    fetchConversations,
    fetchProviders,
    resetConversationState,
  ]);

  /*
   * Load conversations + providers each time the surface opens, so the
   * history and the providers are fresh whenever someone looks.
   */
  useEffect(() => {
    if (enabled && isVisible) {
      setError("");
      fetchConversations().catch(() => {
        // handled in fetchConversations
      });
      fetchProviders().catch(() => {
        // optional
      });
    }
  }, [enabled, isVisible, fetchConversations, fetchProviders]);

  /*
   * Detect page context each time the surface opens AND each time the route
   * changes while it is open: what page is the user on right now? Attached by
   * default (the composer chip lets them detach), with the entity's display
   * title resolved async.
   */
  const lastContextSignatureRef: React.MutableRefObject<string> =
    useRef<string>("");

  useEffect(() => {
    if (!isVisible) {
      return;
    }

    const detected: DashboardPageContext | null =
      PageContextUtil.detectPageContext();

    /*
     * Re-attach only when the context actually changed (a genuinely new
     * page). If the user explicitly detached the chip and the route change
     * resolved to the same context, their choice must hold — silently
     * re-attaching would send context they just removed.
     */
    /*
     * What the page is about, whichever of its pages is on screen (#7062):
     * a monitor's Overview and its Criteria are one monitor, Project
     * Settings' pages one Project Settings.
     */
    const signature: string = detected
      ? `${projectIdString}:${AIChatPageContextHelper.getSubjectIdentity(detected)}`
      : "";
    const contextChanged: boolean =
      signature !== lastContextSignatureRef.current;
    lastContextSignatureRef.current = signature;

    setPageContext((current: DashboardPageContext | null) => {
      /*
       * The same record again (Ask AI opened on it once more, or on
       * another of its pages): what the last read said about it stays
       * until the read below comes back, so its chip and its questions do
       * not fall back to the generic ones and change again each time Ask
       * AI opens.
       */
      if (
        detected &&
        current &&
        !contextChanged &&
        AIChatPageContextHelper.getSubjectIdentity(current) ===
          AIChatPageContextHelper.getSubjectIdentity(detected)
      ) {
        return {
          ...detected,
          ...(current.entityTitle ? { entityTitle: current.entityTitle } : {}),
          ...(current.entityState ? { entityState: current.entityState } : {}),
        };
      }
      return detected;
    });
    if (contextChanged) {
      setIsPageContextAttached(Boolean(detected));
      if (detected) {
        isPageContextExplicitlyDetachedRef.current = false;
      }
    }

    let isCurrentPage: boolean = true;

    if (detected?.isEntity) {
      // Read each time Ask AI opens: the record may have moved on since.
      PageContextUtil.resolveEntity(detected)
        .then((entity: ResolvedPageEntity | null) => {
          if (!isCurrentPage) {
            return;
          }
          setPageContext((current: DashboardPageContext | null) => {
            // Only decorate the record this fetch was started for.
            if (
              !current ||
              AIChatPageContextHelper.getSubjectIdentity(current) !==
                AIChatPageContextHelper.getSubjectIdentity(detected)
            ) {
              return current;
            }
            // What this read says replaces what the last one said.
            const next: DashboardPageContext = { ...current };
            delete next.entityTitle;
            delete next.entityState;
            if (entity?.title) {
              next.entityTitle = entity.title;
            }
            if (entity?.state) {
              next.entityState = entity.state;
            }
            return next;
          });
        })
        .catch(() => {
          // The generic chip label and questions are fine without a read.
        });
    }

    return () => {
      isCurrentPage = false;
    };
  }, [isVisible, locationPathname, projectIdString]);

  // ---- working state + polling ---------------------------------------------

  const hasWorkingMessage: boolean = messages.some(
    (message: AIConversationMessage) => {
      return (
        message.status === AIChatMessageStatus.InProgress ||
        message.status === AIChatMessageStatus.Pending
      );
    },
  );

  const isWorking: boolean = hasWorkingMessage || isAwaitingResponse;

  // A message is paused waiting for the user to approve pending tool actions.
  const isAwaitingApproval: boolean = messages.some(
    (message: AIConversationMessage) => {
      return message.status === AIChatMessageStatus.WaitingForApproval;
    },
  );

  /*
   * The reads in the background while an answer is written (#12440): one
   * at a time and at most one a second, however many news and ticks ask -
   * each only from the oldest message still going on.
   */
  const activeMessagesSinceRef: React.MutableRefObject<Date | null> =
    useRef<Date | null>(null);
  activeMessagesSinceRef.current = getOldestActiveMessageTime(messages);
  const backgroundReadRef: React.MutableRefObject<CoalescedRefresh | null> =
    useRef<CoalescedRefresh | null>(null);
  /*
   * When the last of them started, on the monotonic clock: how long ago is
   * an interval, not a time of day, so a wall clock set back - or held
   * still - never leaves every tick looking just after a read.
   */
  const lastBackgroundReadAtRef: React.MutableRefObject<number | null> = useRef<
    number | null
  >(null);

  useEffect(() => {
    if (!enabled || !activeConversationId) {
      return undefined;
    }

    const backgroundRead: CoalescedRefresh = new CoalescedRefresh({
      refresh: (): Promise<void> => {
        lastBackgroundReadAtRef.current = performance.now();
        return fetchMessages(activeConversationId, {
          since: activeMessagesSinceRef.current || undefined,
        });
      },
      minIntervalInMs: ASK_AI_REFRESH_MIN_INTERVAL_MS,
    });
    backgroundReadRef.current = backgroundRead;

    return () => {
      backgroundRead.stop();
      if (backgroundReadRef.current === backgroundRead) {
        backgroundReadRef.current = null;
      }
    };
  }, [enabled, activeConversationId, fetchMessages]);

  /*
   * Every two seconds while an answer is written and the tab is shown - not
   * while it is hidden, once on coming back - unless its run's news was
   * read just now.
   */
  useVisibilityAwareInterval(
    (): void => {
      const lastReadAt: number | null = lastBackgroundReadAtRef.current;

      if (
        lastReadAt !== null &&
        performance.now() - lastReadAt < ASK_AI_POLL_SKIP_AFTER_READ_MS
      ) {
        return;
      }
      backgroundReadRef.current?.request();
    },
    enabled && isWorking && activeConversationId
      ? ASK_AI_POLL_INTERVAL_MS
      : null,
  );

  /*
   * The news of the run writing the answer, in that run's own room: a step
   * started or ended (its heartbeat), the answer written, failed or waiting
   * for an approval. Nothing of the person's other runs, and nothing at all
   * while no answer is written - a project-wide subscription to every run
   * event read the thread again for each, in every tab Ask AI was opened in.
   */
  const runBeingWritten: string | null = getRunBeingWritten(messages);

  useEffect(() => {
    if (!enabled || !projectIdString || !runBeingWritten) {
      return undefined;
    }

    const unsubscribe: () => void = Realtime.listenToModelEvent(
      {
        modelType: AIRun,
        eventType: ModelEventType.Update,
        tenantId: new ObjectID(projectIdString),
        modelId: new ObjectID(runBeingWritten),
      },
      (): void => {
        // Hidden, the poll reads it once the tab is shown again.
        if (
          typeof document !== "undefined" &&
          document.visibilityState === "hidden"
        ) {
          return;
        }
        backgroundReadRef.current?.request();
      },
    );

    return () => {
      unsubscribe();
    };
  }, [enabled, projectIdString, runBeingWritten]);

  // ---- actions -------------------------------------------------------------

  const openConversation: (conversationId: string) => void = useCallback(
    (conversationId: string): void => {
      resetConversationState();
      setActiveConversationId(conversationId);
      activeConversationIdRef.current = conversationId;

      // Restore the provider this conversation was last using, if any.
      const conversation: AIConversation | undefined = conversations.find(
        (item: AIConversation) => {
          return item.id?.toString() === conversationId;
        },
      );
      if (conversation?.llmProviderId) {
        setSelectedProviderId(conversation.llmProviderId.toString());
      }
      if (
        conversation?.permissionMode &&
        AIChatPermissionModeHelper.isValid(conversation.permissionMode)
      ) {
        setPermissionMode(conversation.permissionMode);
      }

      setIsLoadingConversation(true);
      fetchMessages(conversationId)
        .catch(() => {
          // handled in fetchMessages
        })
        .finally(() => {
          if (activeConversationIdRef.current === conversationId) {
            setIsLoadingConversation(false);
          }
        });
    },
    [conversations, fetchMessages, resetConversationState],
  );

  const newConversation: () => void = useCallback((): void => {
    setActiveConversationId(undefined);
    activeConversationIdRef.current = undefined;
    setIsLoadingConversation(false);
    resetConversationState();
    fetchConversations().catch(() => {
      // handled in fetchConversations
    });
  }, [fetchConversations, resetConversationState]);

  const deleteConversation: (conversationId: string) => void = useCallback(
    (conversationId: string): void => {
      setConversations((current: Array<AIConversation>) => {
        return current.filter((conversation: AIConversation) => {
          return conversation.id?.toString() !== conversationId;
        });
      });
      setConversationsTotalCount((current: number): number => {
        return Math.max(0, current - 1);
      });

      if (activeConversationIdRef.current === conversationId) {
        newConversation();
      }

      ModelAPI.deleteItem<AIConversation>({
        modelType: AIConversation,
        id: new ObjectID(conversationId),
      })
        .then(() => {
          return fetchConversations();
        })
        .catch((err: unknown) => {
          setError(API.getFriendlyMessage(err));
          fetchConversations().catch(() => {
            // handled in fetchConversations
          });
        });
    },
    [fetchConversations, newConversation],
  );

  const renameConversation: (
    conversationId: string,
    title: string,
  ) => Promise<void> = useCallback(
    async (conversationId: string, title: string): Promise<void> => {
      const normalizedTitle: string = title.replace(/\s+/g, " ").trim();
      if (!normalizedTitle) {
        return;
      }

      const existing: AIConversation | undefined =
        conversationsRef.current.find((item: AIConversation): boolean => {
          return item.id?.toString() === conversationId;
        });
      const previousTitle: string | undefined = existing?.title;

      if (previousTitle === normalizedTitle) {
        return;
      }

      setConversations((current: Array<AIConversation>) => {
        return current.map((item: AIConversation) => {
          if (item.id?.toString() === conversationId) {
            item.title = normalizedTitle;
          }
          return item;
        });
      });

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(
              APP_API_URL.toString() + "/ai-chat/rename-conversation",
            ),
            data: {
              conversationId: conversationId,
              title: normalizedTitle,
            },
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }
      } catch (err) {
        setConversations((current: Array<AIConversation>) => {
          return current.map((item: AIConversation) => {
            if (item.id?.toString() === conversationId) {
              if (previousTitle !== undefined) {
                item.title = previousTitle;
              } else {
                delete item.title;
              }
            }
            return item;
          });
        });
        setError(API.getFriendlyMessage(err));
      }
    },
    [],
  );

  const sendMessage: (contentOverride?: string) => Promise<void> = useCallback(
    async (contentOverride?: string): Promise<void> => {
      const content: string = (contentOverride ?? inputValue).trim();

      /*
       * `unavailableReason` is a refusal the server would make anyway — the
       * send-message route reads the same kill switch. Stopping here keeps the
       * hook from optimistically rendering a question that is already known to
       * be unanswerable, whatever a surface does with its composer.
       */
      if (!content || isSending || isWorking || unavailableReason) {
        return;
      }

      setError("");
      setInputValue("");
      setIsSending(true);
      setIsAwaitingResponse(true);

      const optimisticMessage: AIConversationMessage =
        new AIConversationMessage();
      optimisticMessage.id = ObjectID.generate();
      optimisticMessage.role = AIChatMessageRole.User;
      optimisticMessage.contentInMarkdown = content;
      optimisticMessage.status = AIChatMessageStatus.Completed;
      optimisticMessage.createdAt = OneUptimeDate.getCurrentDate();

      setMessages((current: Array<AIConversationMessage>) => {
        return [...current, optimisticMessage];
      });

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(
              APP_API_URL.toString() + "/ai-chat/send-message",
            ),
            data: {
              content: content,
              permissionMode: permissionModeRef.current,
              language: languageRef.current,
              // A chart over days cuts them at the reader's midnight (#7922).
              ...getAskAiReaderTimezone(),
              ...(activeConversationIdRef.current
                ? { conversationId: activeConversationIdRef.current }
                : {}),
              ...(selectedProviderIdRef.current
                ? { llmProviderId: selectedProviderIdRef.current }
                : {}),
              ...(pageContextRef.current ||
              isPageContextExplicitlyDetachedRef.current
                ? {
                    pageContext:
                      pageContextRef.current && isPageContextAttachedRef.current
                        ? PageContextUtil.toRequestPayload(
                            pageContextRef.current,
                          )
                        : null,
                  }
                : {}),
            },
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        const conversationId: string = (response.data as JSONObject)[
          "conversationId"
        ] as string;

        setRefused(null);

        /*
         * A question Ask AI took (issue #6830) - never its words: whether it
         * started a conversation, and the permission mode it runs under.
         */
        ProductEvents.send(ProductEventName.AskAiQuestionAsked, {
          is_new_conversation: !activeConversationIdRef.current,
          permission_mode: String(permissionModeRef.current || ""),
        });

        if (!activeConversationIdRef.current) {
          activeConversationIdRef.current = conversationId;
          setActiveConversationId(conversationId);
          fetchConversations().catch(() => {
            // handled in fetchConversations
          });
        }

        await fetchMessages(conversationId);

        setTimeout(() => {
          if (activeConversationIdRef.current === conversationId) {
            fetchMessages(conversationId).catch(() => {
              // handled in fetchMessages
            });
          }
        }, 1500);
      } catch (err) {
        const refusal: string = API.getFriendlyMessage(err);
        setError(refusal);
        // Looked up in the docs beside why it was refused (#7063).
        setRefused({ question: content, error: refusal });
        setMessages((current: Array<AIConversationMessage>) => {
          return current.filter((message: AIConversationMessage) => {
            return message.id?.toString() !== optimisticMessage.id?.toString();
          });
        });
        setInputValue(content);
      }

      setIsSending(false);
      setIsAwaitingResponse(false);
    },
    [
      inputValue,
      isSending,
      isWorking,
      unavailableReason,
      fetchConversations,
      fetchMessages,
    ],
  );

  const respondToApproval: (
    assistantMessageId: string,
    decisions: Array<{ toolCallId: string; approved: boolean }>,
  ) => Promise<void> = useCallback(
    async (
      assistantMessageId: string,
      decisions: Array<{ toolCallId: string; approved: boolean }>,
    ): Promise<void> => {
      if (isSubmittingApproval || !activeConversationIdRef.current) {
        return;
      }

      setError("");
      setIsSubmittingApproval(true);

      /*
       * A setup plan's card answered (issue #6829): how many parts were
       * approved and skipped, never what they name.
       */
      const answered: AIConversationMessage | undefined =
        messagesRef.current.find((message: AIConversationMessage) => {
          return message.id?.toString() === assistantMessageId;
        });
      const approved: JSONObject | null = getSetupApprovedEvent({
        toolActions: answered?.toolActions || [],
        decisions: decisions,
      });

      if (approved) {
        ProductEvents.send(ProductEventName.AskAiSetupApproved, approved);
      }

      /*
       * Optimistically move the message off "waiting" so the spinner and
       * polling resume immediately — the detached resume flips it server-side a
       * moment later and the poll reconciles.
       */
      setMessages((current: Array<AIConversationMessage>) => {
        return current.map((message: AIConversationMessage) => {
          if (message.id?.toString() === assistantMessageId) {
            message.status = AIChatMessageStatus.InProgress;
          }
          return message;
        });
      });
      setIsAwaitingResponse(true);

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(
              APP_API_URL.toString() + "/ai-chat/respond-to-approval",
            ),
            data: {
              conversationId: activeConversationIdRef.current,
              assistantMessageId: assistantMessageId,
              decisions: decisions,
              // What an approved setup action writes its records in (#7247).
              language: languageRef.current,
              // The zone the charts of the resumed answer cut days in (#7922).
              ...getAskAiReaderTimezone(),
            },
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        if (activeConversationIdRef.current) {
          await fetchMessages(activeConversationIdRef.current);
        }
      } catch (err) {
        setError(API.getFriendlyMessage(err));
        if (activeConversationIdRef.current) {
          fetchMessages(activeConversationIdRef.current).catch(() => {
            // handled in fetchMessages
          });
        }
      }

      setIsSubmittingApproval(false);
      setIsAwaitingResponse(false);
    },
    [isSubmittingApproval, fetchMessages],
  );

  const [isCancelling, setIsCancelling] = useState<boolean>(false);

  const cancelRun: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      if (!activeConversationIdRef.current || isCancelling) {
        return;
      }

      setIsCancelling(true);

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(APP_API_URL.toString() + "/ai-chat/cancel-run"),
            data: {
              conversationId: activeConversationIdRef.current,
            },
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        if (activeConversationIdRef.current) {
          await fetchMessages(activeConversationIdRef.current);
        }
      } catch (err) {
        /*
         * Losing the race is success: if the answer finished in the moment
         * between clicking Stop and the request landing, the server rejects
         * the cancel because nothing is running — don't paint an error
         * banner over a fully rendered answer; just refresh.
         */
        const isLostRace: boolean =
          err instanceof HTTPErrorResponse && err.statusCode === 400;
        if (!isLostRace) {
          setError(API.getFriendlyMessage(err));
        }
        if (activeConversationIdRef.current) {
          fetchMessages(activeConversationIdRef.current).catch(() => {
            // handled in fetchMessages
          });
        }
      }

      setIsCancelling(false);
      setIsAwaitingResponse(false);
    }, [isCancelling, fetchMessages]);

  const sendFeedback: (
    messageId: string,
    feedback: ChatMessageFeedback | null,
  ) => Promise<void> = useCallback(
    async (
      messageId: string,
      feedback: ChatMessageFeedback | null,
    ): Promise<void> => {
      // Optimistic: flip the thumbs immediately; the poll reconciles later.
      setMessages((current: Array<AIConversationMessage>) => {
        return current.map((message: AIConversationMessage) => {
          if (message.id?.toString() === messageId) {
            if (feedback) {
              message.userFeedback = feedback;
            } else {
              delete message.userFeedback;
            }
          }
          return message;
        });
      });

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(
              APP_API_URL.toString() + "/ai-chat/message-feedback",
            ),
            data: {
              messageId: messageId,
              feedback: feedback,
            },
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        /*
         * How an answer was rated, or that its rating was cleared (issue
         * #6830), and what kind of answer it was (#7064).
         */
        ProductEvents.send(
          ProductEventName.AskAiAnswerRated,
          getAnswerRatedEvent({
            feedback: feedback,
            message: messagesRef.current.find(
              (message: AIConversationMessage): boolean => {
                return message.id?.toString() === messageId;
              },
            ),
          }),
        );
      } catch (err) {
        setError(API.getFriendlyMessage(err));
        if (activeConversationIdRef.current) {
          fetchMessages(activeConversationIdRef.current).catch(() => {
            // handled in fetchMessages
          });
        }
      }
    },
    [fetchMessages],
  );

  /*
   * The question a failed answer was for: the user's message just before
   * it. Sent again as a new turn, so the failed one stays in the thread as
   * what happened.
   */
  const retryAnswer: (assistantMessageId: string) => void = useCallback(
    (assistantMessageId: string): void => {
      const index: number = messages.findIndex(
        (message: AIConversationMessage): boolean => {
          return message.id?.toString() === assistantMessageId;
        },
      );

      const question: AIConversationMessage | undefined = messages
        .slice(0, Math.max(index, 0))
        .reverse()
        .find((message: AIConversationMessage): boolean => {
          return message.role === AIChatMessageRole.User;
        });

      if (!question?.contentInMarkdown) {
        return;
      }

      sendMessage(question.contentInMarkdown).catch(() => {
        // handled in sendMessage
      });
    },
    [messages, sendMessage],
  );

  const hasMoreConversations: boolean =
    conversations.length < conversationsTotalCount;

  return {
    conversations,
    activeConversationId,
    activeConversationTitle,
    messages,
    runEvents,
    latestRun,
    inputValue,
    setInputValue,
    isSending,
    isWorking,
    isAwaitingApproval,
    isConversationView,
    error,
    setError,
    refusedQuestion,
    providers,
    providersLoaded,
    unavailableReason,
    selectedProviderId,
    setSelectedProviderId,
    selectedProvider,
    permissionMode,
    setPermissionMode,
    pageContext,
    isPageContextAttached,
    setIsPageContextAttached: changePageContextAttachment,
    isSubmittingApproval,
    respondToApproval,
    sendMessage,
    cancelRun,
    isCancelling,
    sendFeedback,
    openConversation,
    newConversation,
    deleteConversation,
    renameConversation,
    hasMoreConversations,
    isLoadingMoreConversations,
    loadMoreConversations,
    isLoadingConversation,
    retryAnswer,
  };
}
