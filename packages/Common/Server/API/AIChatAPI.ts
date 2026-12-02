import UserMiddleware from "../Middleware/UserAuthorization";
import CommonAPI from "./CommonAPI";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import BadDataException from "../../Types/Exception/BadDataException";
import PaymentRequiredException from "../../Types/Exception/PaymentRequiredException";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import PositiveNumber from "../../Types/PositiveNumber";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import SubscriptionPlan, {
  PlanType,
} from "../../Types/Billing/SubscriptionPlan";
import { IsBillingEnabled, getAllEnvVars } from "../EnvironmentConfig";
import AIChatMessageRole from "../../Types/AI/AIChatMessageRole";
import AIChatMessageStatus from "../../Types/AI/AIChatMessageStatus";
import {
  AIChatPageContext,
  AIChatPageContextHelper,
} from "../../Types/AI/AIChatPageContext";
import AIChatPermissionMode, {
  AIChatPermissionModeHelper,
} from "../../Types/AI/AIChatPermissionMode";
import {
  AIChatTestPageOffer,
  AIChatTestPageSent,
  AIChatToolAction,
  AIChatToolActionStatus,
  AIChatWidget,
} from "../../Types/AI/AIChatTypes";
import {
  getAnswerTestPageOffer,
  isTestPageOfOffer,
  withAnswerTestPageSent,
} from "../../Types/AI/AIChatTestPage";
import { OnCallTestPageResult } from "../../Types/OnCallDutyPolicy/OnCallTestPage";
import OnCallTestPageService from "../Services/OnCallTestPageService";
import { JSONArray, JSONObject } from "../../Types/JSON";
import { readRequestedReaderLanguage } from "../../Types/ReaderLanguage";
import AggregationIntervalUtil from "../../Types/BaseDatabase/AggregationIntervalUtil";
import AIRunStatus from "../../Types/AI/AIRunStatus";
import AIRunType from "../../Types/AI/AIRunType";
import AIConversation from "../../Models/DatabaseModels/AIConversation";
import AIConversationMessage, {
  AIConversationMessageFeedback,
} from "../../Models/DatabaseModels/AIConversationMessage";
import AIRun from "../../Models/DatabaseModels/AIRun";
import Project from "../../Models/DatabaseModels/Project";
import AIConversationService from "../Services/AIConversationService";
import AIConversationMessageService from "../Services/AIConversationMessageService";
import AIRunService from "../Services/AIRunService";
import ProjectService from "../Services/ProjectService";
import { AI_DISABLED_MESSAGE } from "../Services/AIService";
import LlmProviderService from "../Services/LlmProviderService";
import LlmProvider from "../../Models/DatabaseModels/LlmProvider";
import ChatAgentRunner, {
  ResumeToolDecision,
} from "../Utils/AI/Chat/ChatAgentRunner";
import QueryHelper from "../Types/Database/QueryHelper";
import ChatRunCancellation, {
  ChatRunCancellationResult,
} from "../Utils/AI/Chat/ChatRunCancellation";
import logger from "../Utils/Logger";
import ServerProducts from "../Utils/ServerProducts/ServerProducts";
import ProductKey from "../../Types/Product/ProductKey";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import ProductFeedbackService from "../Services/ProductFeedbackService";
import ColumnLength from "../../Types/Database/ColumnLength";
import Permission from "../../Types/Permission";
import {
  ASK_AI_RATINGS_ROUTE,
  AskAiProjectRatings,
} from "../../Types/AI/AskAiRatings";

const MAX_USER_MESSAGE_LENGTH: number = 8000;
const MAX_CONVERSATION_TITLE_LENGTH: number = ColumnLength.ShortText;
const MAX_CONCURRENT_RUNS_PER_PROJECT: number = 3;

const router: ExpressRouter = Express.getRouter();

/*
 * Starts a chat turn: validates and gates the request, creates the user and
 * assistant message rows and the run, then kicks the agent loop off detached
 * and returns immediately. The client follows progress by polling/receiving
 * realtime events on the assistant message and the run events.
 */
router.post(
  "/ai-chat/send-message",
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      /*
       * Membership, not just a session. getUserMiddleware admits an
       * unauthenticated request as "public" and reads the tenant id straight
       * out of the caller-supplied `tenantid` header, so the pair of checks
       * this replaces proved only that SOMEBODY was logged in and had named
       * SOME project - never that they belonged to the project they named.
       */
      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectMember(props);
      const userId: ObjectID = props.userId!;

      /*
       * Ask AI (the products menu's Chat) switched off on this server
       * (#6815): no new turn, and the answer says who can switch it on.
       */
      await ServerProducts.assertProductIsOn(ProductKey.AIChat);

      const content: string = (req.body["content"] as string) || "";

      if (!content.trim()) {
        throw new BadDataException("Message content is required.");
      }

      if (content.length > MAX_USER_MESSAGE_LENGTH) {
        throw new BadDataException(
          `Message is too long. Maximum length is ${MAX_USER_MESSAGE_LENGTH} characters.`,
        );
      }

      /*
       * Optional provider override chosen in the chat provider switcher. It is
       * validated against the project below (must be a global provider or one
       * owned by this project) so a member can't point a conversation at
       * another project's provider.
       */
      let requestedLlmProviderId: ObjectID | undefined = undefined;

      if (req.body["llmProviderId"]) {
        requestedLlmProviderId = new ObjectID(
          req.body["llmProviderId"] as string,
        );

        const chosenProvider: LlmProvider | null =
          await LlmProviderService.findOneById({
            id: requestedLlmProviderId,
            select: {
              _id: true,
              projectId: true,
              isGlobalLlm: true,
            },
            props: { isRoot: true },
          });

        const isAccessible: boolean = Boolean(
          chosenProvider &&
            (chosenProvider.isGlobalLlm === true ||
              chosenProvider.projectId?.toString() === projectId.toString()),
        );

        if (!isAccessible) {
          throw new BadDataException(
            "The selected LLM provider is not available for this project.",
          );
        }
      }

      /*
       * Optional per-conversation permission mode chosen in the composer
       * (AskForApproval | AutoRun | ReadOnly). Like the provider, it is sticky:
       * persisted on the conversation and reused across turns. Invalid values
       * are ignored (fall through to the conversation's current mode / default).
       */
      const requestedPermissionMode: AIChatPermissionMode | undefined =
        AIChatPermissionModeHelper.isValid(req.body["permissionMode"] as string)
          ? (req.body["permissionMode"] as AIChatPermissionMode)
          : undefined;

      /*
       * Optional page context — what the user was looking at when they asked
       * (an incident, a monitor, the logs explorer, …). It is a hint for the
       * system prompt, so an invalid payload is dropped, never an error.
       */
      const pageContext: AIChatPageContext | null | undefined =
        req.body["pageContext"] === null
          ? null // Explicitly detaching also clears the conversation's subject.
          : AIChatPageContextHelper.sanitize(
              req.body["pageContext"] as JSONObject | undefined,
            );

      // Plan gate: custom endpoints get no automatic billing check.
      if (
        IsBillingEnabled &&
        props.currentPlan &&
        !SubscriptionPlan.isFeatureAccessibleOnCurrentPlan(
          PlanType.Growth,
          props.currentPlan,
          getAllEnvVars(),
        )
      ) {
        throw new PaymentRequiredException(
          "Please upgrade your plan to Growth to use AI chat.",
        );
      }

      if (IsBillingEnabled && props.isSubscriptionUnpaid) {
        throw new PaymentRequiredException(
          "Your subscription is unpaid. Please update your payment method to use AI chat.",
        );
      }

      /*
       * Project AI toggle and the project-wide volume governor (parallel —
       * independent reads).
       */
      const [project, runningRunsInProject]: [Project | null, number] =
        await Promise.all([
          ProjectService.findOneById({
            id: projectId,
            select: {
              enableAi: true,
            },
            props: { isRoot: true },
          }),
          AIRunService.countBy({
            query: {
              projectId: projectId,
              runType: AIRunType.Chat,
              status: AIRunStatus.Running,
            },
            props: { isRoot: true },
          }).then((count: PositiveNumber) => {
            return count.toNumber();
          }),
        ]);

      /*
       * The shared kill-switch sentence, so Ask AI names the same settings
       * page as every other AI surface that refuses.
       */
      if (project && project.enableAi === false) {
        throw new BadDataException(AI_DISABLED_MESSAGE);
      }

      if (runningRunsInProject >= MAX_CONCURRENT_RUNS_PER_PROJECT) {
        throw new BadDataException(
          "Too many AI chat responses are being generated in this project right now. Please try again in a moment.",
        );
      }

      /*
       * Find or create the conversation (created with the USER's props so
       * RBAC and the Growth billing gate are enforced by the normal chain).
       */
      let conversationId: ObjectID | undefined = undefined;

      /*
       * The provider actually used for this turn: the explicit choice if made,
       * otherwise whatever the conversation was last set to (so the picker is
       * "sticky" across turns), otherwise undefined (project default).
       */
      let effectiveLlmProviderId: ObjectID | undefined = requestedLlmProviderId;

      // Same stickiness for the permission mode; default is AskForApproval.
      let effectivePermissionMode: AIChatPermissionMode =
        requestedPermissionMode || AIChatPermissionModeHelper.getDefault();

      if (req.body["conversationId"]) {
        conversationId = new ObjectID(req.body["conversationId"] as string);

        // The privacy pin makes this return null for other users' rows.
        const conversation: AIConversation | null =
          await AIConversationService.findOneById({
            id: conversationId,
            select: { _id: true, llmProviderId: true, permissionMode: true },
            props: props,
          });

        if (!conversation) {
          throw new BadDataException("Conversation not found.");
        }

        if (
          requestedLlmProviderId &&
          requestedLlmProviderId.toString() !==
            conversation.llmProviderId?.toString()
        ) {
          // The user switched providers mid-conversation — persist the change.
          await AIConversationService.updateOneById({
            id: conversationId,
            data: {
              llmProviderId: requestedLlmProviderId,
            } as never,
            props: { isRoot: true },
          });
        }

        effectiveLlmProviderId =
          requestedLlmProviderId || conversation.llmProviderId;

        effectivePermissionMode = AIChatPermissionModeHelper.parse(
          requestedPermissionMode || conversation.permissionMode,
        );

        if (
          requestedPermissionMode &&
          requestedPermissionMode !== conversation.permissionMode
        ) {
          // The user switched the permission mode mid-conversation — persist it.
          await AIConversationService.updateOneById({
            id: conversationId,
            data: {
              permissionMode: requestedPermissionMode,
            } as never,
            props: { isRoot: true },
          });
        }

        /*
         * Block a new send while the conversation is busy: a run is either
         * actively generating (Running) or paused waiting for the user to
         * approve pending actions (WaitingForApproval).
         */
        const busyRunsInConversation: number = (
          await AIRunService.countBy({
            query: {
              conversationId: conversationId,
              status: QueryHelper.any([
                AIRunStatus.Running,
                AIRunStatus.WaitingForApproval,
              ]),
            },
            props: { isRoot: true },
          })
        ).toNumber();

        if (busyRunsInConversation > 0) {
          throw new BadDataException(
            "A response is already being generated (or is waiting for your approval) in this conversation.",
          );
        }
      } else {
        const conversation: AIConversation = new AIConversation();
        conversation.projectId = projectId;

        const createdConversation: AIConversation =
          await AIConversationService.create({
            data: conversation,
            props: props,
          });

        conversationId = createdConversation.id!;

        /*
         * Title is server-generated; the column is deliberately not
         * user-writable. The provider choice (if any) is stored here too so it
         * sticks for the rest of the conversation.
         */
        await AIConversationService.updateOneById({
          id: conversationId,
          data: {
            title: content.substring(0, 90),
            permissionMode: effectivePermissionMode,
            ...(requestedLlmProviderId
              ? { llmProviderId: requestedLlmProviderId }
              : {}),
          } as never,
          props: { isRoot: true },
        });
      }

      /*
       * The run is created BEFORE the message rows so the concurrency check
       * below can be verified against it.
       */
      const run: AIRun = new AIRun();
      run.projectId = projectId;
      run.runType = AIRunType.Chat;
      run.status = AIRunStatus.Running;
      run.userId = userId;
      run.conversationId = conversationId;
      run.startedAt = OneUptimeDate.getCurrentDate();
      run.lastHeartbeatAt = OneUptimeDate.getCurrentDate();

      const createdRun: AIRun = await AIRunService.create({
        data: run,
        props: { isRoot: true },
      });

      /*
       * Close the check-then-act race on the per-conversation governor: after
       * creating our run, verify it is the OLDEST running run for this
       * conversation. If two sends raced, the newer one cancels itself.
       */
      const runningRuns: Array<AIRun> = await AIRunService.findBy({
        query: {
          conversationId: conversationId,
          status: AIRunStatus.Running,
        },
        select: {
          _id: true,
        },
        sort: {
          createdAt: SortOrder.Ascending,
        },
        limit: 2,
        skip: 0,
        props: { isRoot: true },
      });

      if (
        runningRuns.length > 1 &&
        runningRuns[0]?.id?.toString() !== createdRun.id?.toString()
      ) {
        await AIRunService.updateOneById({
          id: createdRun.id!,
          data: {
            status: AIRunStatus.Cancelled,
            completedAt: OneUptimeDate.getCurrentDate(),
            errorMessage:
              "Cancelled: another response was already being generated in this conversation.",
          } as never,
          props: { isRoot: true },
        });

        throw new BadDataException(
          "A response is already being generated in this conversation.",
        );
      }

      /*
       * User message row (server-written; message create ACLs are empty by
       * design so members can't forge rows through the CRUD API).
       */
      const userMessage: AIConversationMessage = new AIConversationMessage();
      userMessage.projectId = projectId;
      userMessage.conversationId = conversationId;
      userMessage.userId = userId;
      userMessage.role = AIChatMessageRole.User;
      userMessage.contentInMarkdown = content;
      userMessage.status = AIChatMessageStatus.Completed;

      const createdUserMessage: AIConversationMessage =
        await AIConversationMessageService.create({
          data: userMessage,
          props: { isRoot: true },
        });

      // The assistant message the turn will fill in.
      const assistantMessage: AIConversationMessage =
        new AIConversationMessage();
      assistantMessage.projectId = projectId;
      assistantMessage.conversationId = conversationId;
      assistantMessage.userId = userId;
      assistantMessage.role = AIChatMessageRole.Assistant;
      assistantMessage.status = AIChatMessageStatus.InProgress;
      assistantMessage.aiRunId = createdRun.id!;

      const createdAssistantMessage: AIConversationMessage =
        await AIConversationMessageService.create({
          data: assistantMessage,
          props: { isRoot: true },
        });

      await AIConversationService.updateOneById({
        id: conversationId,
        data: {
          lastMessageAt: OneUptimeDate.getCurrentDate(),
        } as never,
        props: { isRoot: true },
      });

      /*
       * Detach the turn. The endpoint responds immediately; progress flows
       * through the message row, the run row and run events.
       */
      ChatAgentRunner.runTurn({
        projectId: projectId,
        userId: userId,
        conversationId: conversationId,
        assistantMessageId: createdAssistantMessage.id!,
        aiRunId: createdRun.id!,
        llmProviderId: effectiveLlmProviderId,
        permissionMode: effectivePermissionMode,
        pageContext: pageContext,
        props: props,
        /*
         * On a resource's, a cluster's, an incident's or an alert's page,
         * the turn may run read-only commands on that infrastructure
         * through its AI agents, for the person asking (issue #5259).
         */
        offersPageInfrastructure: true,
        /*
         * The project's external MCP servers, on every page, for the
         * person asking: their tools that only read at once, any other
         * once the person approves the call (issue #10879).
         */
        offersExternalMcpServers: true,
        // The language the asker reads the Dashboard in (#7247).
        language: readRequestedReaderLanguage(req.body["language"]),
        /*
         * The asker's time zone: a chart over days cuts them at their
         * midnight (#7922). A hint like the page context - one the list
         * does not name is dropped, never an error.
         */
        timezone: AggregationIntervalUtil.readRequestedTimezone(
          req.body["timezone"],
        ),
      }).catch((error: Error) => {
        logger.error(`AI chat turn crashed: ${error.message}`);
      });

      Response.sendJsonObjectResponse(req, res, {
        conversationId: conversationId.toString(),
        userMessageId: createdUserMessage.id!.toString(),
        assistantMessageId: createdAssistantMessage.id!.toString(),
        aiRunId: createdRun.id!.toString(),
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * Lists the LLM providers a member can choose from in the chat provider
 * switcher: every provider configured for the project plus the shared global
 * providers. Secrets are never returned. `defaultProviderId` is the provider
 * the project resolves to today, so the UI can pre-select it.
 */
router.post(
  "/ai-chat/providers",
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      /*
       * Membership, not just a session - see the note on send-message. This
       * route is where that distinction was load-bearing: it took the project
       * id straight from the header and handed it to root-privileged reads,
       * so any logged-in user could name ANY project's UUID and be told which
       * LLM providers that project has - their names, descriptions, types and
       * models (GHSA-hm7m-9qjj-xj5x).
       */
      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectMember(props);

      /*
       * Membership is still not read authorisation. The very same rows served
       * by a plain GET /llm-provider are gated there by LlmProvider's own read
       * list, and a member whose teams grant none of those permissions has no
       * business reading them through the chat picker instead. Asking the
       * model for that list keeps the two paths from drifting apart.
       */
      CommonAPI.assertPermittedInProject({
        databaseProps: props,
        allowedPermissions: new LlmProvider().getReadPermissions(),
        errorMessage:
          "You do not have permission to read this project's LLM providers.",
      });

      const [providers, defaultProvider, project]: [
        Array<LlmProvider>,
        LlmProvider | null,
        Project | null,
      ] = await Promise.all([
        LlmProviderService.getSelectableProvidersForProject(projectId),
        LlmProviderService.getLLMProviderForProject(projectId),
        ProjectService.findOneById({
          id: projectId,
          select: { enableAi: true },
          props: { isRoot: true },
        }),
      ]);

      Response.sendJsonObjectResponse(req, res, {
        /*
         * The project's AI kill switch, so Ask AI can say up front why it is
         * unavailable instead of letting the user compose a question that
         * send-message will only refuse. This route is where the answer
         * belongs: the chat surfaces already call it as they open, so the
         * verdict costs no extra round trip.
         *
         * Strictly `!== false`, mirroring AIService's own read — the column is
         * NOT NULL DEFAULT true, so anything but an explicit false is "on".
         * A project row we cannot read answers "off", the same way the
         * server-side gate fails closed.
         */
        isAIEnabledForProject: project ? project.enableAi !== false : false,
        defaultProviderId: defaultProvider?.id?.toString() || null,
        providers: providers.map((provider: LlmProvider) => {
          return {
            id: provider.id?.toString(),
            name: provider.name,
            description: provider.description || null,
            llmType: provider.llmType?.toString() || null,
            modelName: provider.modelName || null,
            isDefault: provider.isDefault || false,
            isGlobal: provider.isGlobalLlm || false,
          };
        }),
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * Responds to a paused turn's approval request: the user approves or denies the
 * pending mutating actions, and the agent turn resumes detached. Progress then
 * flows back through the same message/run/event polling as a normal turn.
 */
router.post(
  "/ai-chat/respond-to-approval",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIChat),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      /*
       * Membership, not just a session. getUserMiddleware admits an
       * unauthenticated request as "public" and reads the tenant id straight
       * out of the caller-supplied `tenantid` header, so the pair of checks
       * this replaces proved only that SOMEBODY was logged in and had named
       * SOME project - never that they belonged to the project they named.
       */
      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectMember(props);
      const userId: ObjectID = props.userId!;

      const conversationIdString: string = req.body["conversationId"] as string;
      const assistantMessageIdString: string = req.body[
        "assistantMessageId"
      ] as string;

      if (!conversationIdString || !assistantMessageIdString) {
        throw new BadDataException(
          "conversationId and assistantMessageId are required.",
        );
      }

      const conversationId: ObjectID = new ObjectID(conversationIdString);
      const assistantMessageId: ObjectID = new ObjectID(
        assistantMessageIdString,
      );

      // The privacy pin makes these return null for other users' rows.
      const conversation: AIConversation | null =
        await AIConversationService.findOneById({
          id: conversationId,
          select: { _id: true, llmProviderId: true, permissionMode: true },
          props: props,
        });

      if (!conversation) {
        throw new BadDataException("Conversation not found.");
      }

      const message: AIConversationMessage | null =
        await AIConversationMessageService.findOneById({
          id: assistantMessageId,
          select: {
            _id: true,
            conversationId: true,
            status: true,
            aiRunId: true,
            toolActions: true,
          },
          props: props,
        });

      if (
        !message ||
        message.conversationId?.toString() !== conversationId.toString()
      ) {
        throw new BadDataException("Message not found.");
      }

      if (
        message.status !== AIChatMessageStatus.WaitingForApproval ||
        !message.aiRunId
      ) {
        throw new BadDataException("This message is not waiting for approval.");
      }

      const pendingActions: Array<AIChatToolAction> = (
        message.toolActions || []
      ).filter((action: AIChatToolAction) => {
        return (
          action.status === AIChatToolActionStatus.Pending &&
          action.requiresApproval
        );
      });

      if (pendingActions.length === 0) {
        throw new BadDataException(
          "There are no actions waiting for approval on this message.",
        );
      }

      /*
       * Decisions can be provided explicitly (per tool-call) or as a single
       * `approved` boolean applied to every pending action (the Approve-all /
       * Deny-all buttons). Any pending action left without a decision defaults
       * to denied inside the runner — approvals are always explicit.
       */
      const decisions: Array<ResumeToolDecision> = [];
      const bodyDecisions: JSONArray | undefined = req.body["decisions"] as
        | JSONArray
        | undefined;

      if (Array.isArray(bodyDecisions)) {
        for (const decision of bodyDecisions) {
          const decisionObject: JSONObject = decision as JSONObject;
          const toolCallId: string = decisionObject["toolCallId"] as string;
          if (toolCallId) {
            decisions.push({
              toolCallId: toolCallId,
              approved: decisionObject["approved"] === true,
            });
          }
        }
      } else if (typeof req.body["approved"] === "boolean") {
        const approveAll: boolean = req.body["approved"] === true;
        for (const action of pendingActions) {
          decisions.push({ toolCallId: action.id, approved: approveAll });
        }
      } else {
        throw new BadDataException(
          "Provide either a `decisions` array or an `approved` boolean.",
        );
      }

      // Confirm the run is still awaiting approval before kicking the resume.
      const run: AIRun | null = await AIRunService.findOneById({
        id: message.aiRunId,
        select: { _id: true, status: true },
        props: { isRoot: true },
      });

      if (!run || run.status !== AIRunStatus.WaitingForApproval) {
        throw new BadDataException("This turn is no longer awaiting approval.");
      }

      const permissionMode: AIChatPermissionMode =
        AIChatPermissionModeHelper.parse(conversation.permissionMode);

      // Detach the resume; the client follows progress via the usual polling.
      ChatAgentRunner.resumeTurn(
        {
          projectId: projectId,
          userId: userId,
          conversationId: conversationId,
          assistantMessageId: assistantMessageId,
          aiRunId: message.aiRunId,
          llmProviderId: conversation.llmProviderId,
          permissionMode: permissionMode,
          props: props,
          // The paused turn's command tools, built again for its subject.
          offersPageInfrastructure: true,
          /*
           * And its MCP servers' tools, built again for whoever approves:
           * an approved call of one is sent with their permissions.
           */
          offersExternalMcpServers: true,
          /*
           * The language the approver reads the Dashboard in: what an
           * approved setup action writes into the records it makes (#7247).
           */
          language: readRequestedReaderLanguage(req.body["language"]),
          // The approver's time zone, for the charts the turn goes on to draw.
          timezone: AggregationIntervalUtil.readRequestedTimezone(
            req.body["timezone"],
          ),
        },
        decisions,
      ).catch((error: Error) => {
        logger.error(`AI chat turn resume crashed: ${error.message}`);
      });

      Response.sendJsonObjectResponse(req, res, {
        conversationId: conversationId.toString(),
        assistantMessageId: assistantMessageId.toString(),
        aiRunId: message.aiRunId.toString(),
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * Stops the conversation's in-flight turn. Flips the active run to Cancelled,
 * finalizes the in-flight assistant message as "Stopped by user." and emits a
 * terminal run event so the polling UI sees closure. Every write is guarded on
 * the row's current status, so racing the runner is safe: whichever side
 * finalizes first wins and the loser's write matches zero rows (the runner
 * also checks for cancellation cooperatively between its steps). Cancelling
 * the run is also what releases the conversation for the next send —
 * send-message's governor only blocks on Running/WaitingForApproval runs.
 */
router.post(
  "/ai-chat/cancel-run",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIChat),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      /*
       * Membership, not just a session. getUserMiddleware admits an
       * unauthenticated request as "public" and reads the tenant id straight
       * out of the caller-supplied `tenantid` header, so the pair of checks
       * this replaces proved only that SOMEBODY was logged in and had named
       * SOME project - never that they belonged to the project they named.
       */
      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectMember(props);
      const userId: ObjectID = props.userId!;

      const conversationIdString: string = req.body["conversationId"] as string;

      if (!conversationIdString) {
        throw new BadDataException("conversationId is required.");
      }

      const conversationId: ObjectID = new ObjectID(conversationIdString);

      // The privacy pin makes this return null for other users' rows.
      const conversation: AIConversation | null =
        await AIConversationService.findOneById({
          id: conversationId,
          select: { _id: true },
          props: props,
        });

      if (!conversation) {
        throw new BadDataException("Conversation not found.");
      }

      // The shared, status-guarded stop (see ChatRunCancellation).
      const cancellation: ChatRunCancellationResult | null =
        await ChatRunCancellation.cancelActiveRun({
          projectId,
          conversationId,
          userId,
        });

      if (!cancellation) {
        throw new BadDataException(
          "No response is being generated in this conversation.",
        );
      }

      Response.sendJsonObjectResponse(req, res, {
        conversationId: conversationId.toString(),
        aiRunId: cancellation.aiRunId.toString(),
        cancelled: cancellation.cancelled,
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * Stores thumbs feedback on an assistant message (or clears it with null).
 * Ownership is enforced the same way as the other routes: the message AND its
 * conversation must resolve under the requesting user's props (the privacy
 * pin returns null for other users' rows), and only assistant-role messages
 * accept feedback. Persistence only — no analytics pipeline yet.
 */
router.post(
  "/ai-chat/message-feedback",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIChat),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      // Membership, not just a session - see the note on send-message.
      CommonAPI.assertAuthenticatedProjectMember(props);

      const messageIdString: string = req.body["messageId"] as string;

      if (!messageIdString) {
        throw new BadDataException("messageId is required.");
      }

      const messageId: ObjectID = new ObjectID(messageIdString);

      /*
       * Validate before any read: feedback is exactly "Up", "Down" or null
       * (null clears). Anything else — including a missing key — is a bad
       * request, never silently coerced.
       */
      if (!("feedback" in (req.body as JSONObject))) {
        throw new BadDataException(
          'feedback is required: "Up", "Down" or null (null clears feedback).',
        );
      }

      const rawFeedback: string | null | undefined = req.body["feedback"] as
        | string
        | null
        | undefined;

      let feedback: AIConversationMessageFeedback | null = null;

      if (rawFeedback !== null && rawFeedback !== undefined) {
        if (
          rawFeedback !== AIConversationMessageFeedback.Up &&
          rawFeedback !== AIConversationMessageFeedback.Down
        ) {
          throw new BadDataException(
            'feedback must be "Up", "Down" or null (null clears feedback).',
          );
        }

        feedback = rawFeedback as AIConversationMessageFeedback;
      }

      // The privacy pin makes this return null for other users' rows.
      const message: AIConversationMessage | null =
        await AIConversationMessageService.findOneById({
          id: messageId,
          select: {
            _id: true,
            conversationId: true,
            role: true,
          },
          props: props,
        });

      if (!message || !message.conversationId) {
        throw new BadDataException("Message not found.");
      }

      /*
       * Belt and braces, matching respond-to-approval: the message's
       * conversation must also resolve under this user's props.
       */
      const conversation: AIConversation | null =
        await AIConversationService.findOneById({
          id: message.conversationId,
          select: { _id: true },
          props: props,
        });

      if (!conversation) {
        throw new BadDataException("Message not found.");
      }

      if (message.role !== AIChatMessageRole.Assistant) {
        throw new BadDataException(
          "Feedback can only be left on assistant messages.",
        );
      }

      // Root write: message columns are deliberately not user-writable.
      await AIConversationMessageService.updateOneById({
        id: messageId,
        data: {
          userFeedback: feedback,
        } as never,
        props: { isRoot: true },
      });

      Response.sendJsonObjectResponse(req, res, {
        messageId: messageId.toString(),
        feedback: feedback,
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

// An id from a request's body, when it is one.
function readBodyObjectId(body: JSONObject, name: string): ObjectID | null {
  const value: unknown = body[name];

  return typeof value === "string" && ObjectID.isValidUUID(value)
    ? new ObjectID(value)
    : null;
}

/*
 * Records a test page sent from an answer's offer on that answer (#7249):
 * the line under it then says what became of it after a reload and on
 * another device, and the model reads it in the next turn
 * (ChatTestPageNotes). Ownership as message-feedback's: the message and
 * its conversation resolve under the person's props, and only an
 * assistant's answer that offers a test page takes one. The run must be
 * one the person may read (OnCallTestPageService.getResult's own check),
 * of the test page the answer offers: its policy's, or one to themselves.
 * A later test page from the same answer takes the earlier one's place.
 */
router.post(
  "/ai-chat/message-test-page",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIChat),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      // Membership, not just a session - see the note on send-message.
      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectMember(props);

      const body: JSONObject = (req.body || {}) as JSONObject;
      const messageId: ObjectID | null = readBodyObjectId(body, "messageId");
      const executionLogId: ObjectID | null = readBodyObjectId(
        body,
        "executionLogId",
      );

      if (!messageId) {
        throw new BadDataException("A message id is required.");
      }

      if (!executionLogId) {
        throw new BadDataException("A test page's run id is required.");
      }

      // The privacy pin makes this return null for other users' rows.
      const message: AIConversationMessage | null =
        await AIConversationMessageService.findOneById({
          id: messageId,
          select: {
            _id: true,
            conversationId: true,
            role: true,
            widgets: true,
          },
          props: props,
        });

      if (!message || !message.conversationId) {
        throw new BadDataException("Message not found.");
      }

      const conversation: AIConversation | null =
        await AIConversationService.findOneById({
          id: message.conversationId,
          select: { _id: true },
          props: props,
        });

      if (!conversation || message.role !== AIChatMessageRole.Assistant) {
        throw new BadDataException("Message not found.");
      }

      const widgets: Array<AIChatWidget> = message.widgets || [];
      const offer: AIChatTestPageOffer | null = getAnswerTestPageOffer(widgets);

      if (!offer) {
        throw new BadDataException("This answer offers no test page.");
      }

      // Refused when the person may not read it, or it is no test page.
      const result: OnCallTestPageResult =
        await OnCallTestPageService.getResult({
          projectId: projectId,
          executionLogId: executionLogId,
          props: props,
        });

      if (
        !isTestPageOfOffer({
          offer: offer,
          result: result,
          userId: props.userId?.toString() || "",
        })
      ) {
        throw new BadDataException(
          "This test page is not the one this answer offers.",
        );
      }

      const sent: AIChatTestPageSent = {
        executionLogId: executionLogId.toString(),
        sentAt:
          result.startedAt || OneUptimeDate.getCurrentDate().toISOString(),
      };

      // Root write: message columns are deliberately not user-writable.
      await AIConversationMessageService.updateOneById({
        id: messageId,
        data: {
          widgets: withAnswerTestPageSent(widgets, sent),
        } as never,
        props: { isRoot: true },
      });

      Response.sendJsonObjectResponse(req, res, {
        messageId: messageId.toString(),
        testPage: sent as unknown as JSONObject,
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * Renames one of the caller's own conversations. AIConversation keeps CRUD
 * update closed so a client can never rewrite llmProviderId, permissionMode
 * or pageContext; this route updates ONLY `title` after verifying membership
 * and conversation ownership through the privacy pin.
 */
router.post(
  "/ai-chat/rename-conversation",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIChat),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      // Membership, not just a session - see the note on send-message.
      CommonAPI.assertAuthenticatedProjectMember(props);

      const body: JSONObject = (req.body || {}) as JSONObject;
      const conversationId: ObjectID | null = readBodyObjectId(
        body,
        "conversationId",
      );

      if (!conversationId) {
        throw new BadDataException("A conversation id is required.");
      }

      const rawTitle: unknown = body["title"];
      const title: string =
        typeof rawTitle === "string"
          ? rawTitle.replace(/\s+/g, " ").trim()
          : "";

      if (!title) {
        throw new BadDataException("A conversation title is required.");
      }

      if (title.length > MAX_CONVERSATION_TITLE_LENGTH) {
        throw new BadDataException(
          `Conversation title cannot exceed ${MAX_CONVERSATION_TITLE_LENGTH} characters.`,
        );
      }

      // The privacy pin makes this return null for other users' rows.
      const conversation: AIConversation | null =
        await AIConversationService.findOneById({
          id: conversationId,
          select: { _id: true },
          props: props,
        });

      if (!conversation) {
        throw new BadDataException("Conversation not found.");
      }

      // Root write: AIConversation update is deliberately closed to clients.
      await AIConversationService.updateOneById({
        id: conversationId,
        data: {
          title: title,
        } as never,
        props: { isRoot: true },
      });

      Response.sendJsonObjectResponse(req, res, {
        conversationId: conversationId.toString(),
        title: title,
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * How the project's Ask AI answers were rated (#7365, Types/AI/
 * AskAiRatings): the last 90 days' helpful and not helpful counts, and what
 * the answers rated down drew on, for the project's owners and admins
 * (Project Settings > AI > AI Results). Never a word of a question or an
 * answer: each conversation is private to the person who had it (the
 * privacy pin of AIConversationMessageService), so the service reads, as
 * the server, only the thumbs and the names of the tools each answer ran.
 */
export const ASK_AI_RATINGS_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
];

export const ASK_AI_RATINGS_REFUSED_MESSAGE: string =
  "Only Project Owners and Project Admins see how Ask AI's answers were rated. Ask one of them, or ask for the Project Admin role.";

router.get(
  ASK_AI_RATINGS_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      const projectId: ObjectID =
        CommonAPI.assertAuthenticatedProjectMember(props);

      CommonAPI.assertPermittedInProject({
        databaseProps: props,
        allowedPermissions: ASK_AI_RATINGS_PERMISSIONS,
        errorMessage: ASK_AI_RATINGS_REFUSED_MESSAGE,
      });

      Response.setNoCacheHeaders(res);

      const ratings: AskAiProjectRatings =
        await ProductFeedbackService.getProjectAskAiRatings({
          projectId: projectId,
          now: new Date(),
        });

      Response.sendJsonObjectResponse(
        req,
        res,
        ratings as unknown as JSONObject,
      );
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

export default router;
