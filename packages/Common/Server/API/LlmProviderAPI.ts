import UserMiddleware from "../Middleware/UserAuthorization";
import CommonAPI from "./CommonAPI";
import LlmProviderService, {
  Service as LlmProviderServiceType,
} from "../Services/LlmProviderService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import BaseAPI from "./BaseAPI";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import PositiveNumber from "../../Types/PositiveNumber";
import LlmProvider from "../../Models/DatabaseModels/LlmProvider";
import LlmProviderTestFailure from "../Utils/LLM/LlmProviderTestFailure";
import LLMProviderExchangeRecorder from "../Utils/LLM/LLMProviderExchangeRecorder";
import { LLMProviderExchange } from "../../Types/LLM/LLMProviderExchange";
import BadDataExceptionWithDetails from "../../Types/Exception/BadDataExceptionWithDetails";
import LLMService, {
  LLMCompletionResponse,
  LLMProviderConfig,
  LLMToolCall,
  LLMToolDefinition,
} from "../Utils/LLM/LLMService";
import LlmProviderTestAccess from "./LlmProviderTestAccess";
import LlmType from "../../Types/LLM/LlmType";
import BadDataException from "../../Types/Exception/BadDataException";
import Exception from "../../Types/Exception/Exception";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONArray, JSONObject } from "../../Types/JSON";
import logger from "../Utils/Logger";
import TrialFeatureGate, {
  TrialHeldBackFeature,
} from "../Utils/Billing/TrialFeatureGate";

/*
 * The smallest possible tool: no arguments, one obvious reason to call it.
 * A provider that can call tools at all can call this one.
 */
const CONNECTION_TEST_TOOL: LLMToolDefinition = {
  name: "connection_test_ping",
  description:
    "Call this tool to confirm that tool calling works. Takes no arguments.",
  inputSchema: {
    type: "object",
    properties: {},
  },
};

/*
 * One prompt of a test: with the tool above or without it, to the Model
 * Name, or to the Fast Model Name in a prompt of its own (#12610).
 */
interface TestPrompt {
  withTools: boolean;
  fastModelName?: string | undefined;
}

export default class LlmProviderAPI extends BaseAPI<
  LlmProvider,
  LlmProviderServiceType
> {
  public constructor() {
    super(LlmProvider, LlmProviderService);

    /*
     * The shared global providers a project falls back to, as Settings → AI
     * lists them: their name, description and price, read as OneUptime -
     * never their address, model or parameters - for anyone signed in. The
     * LLM provider table itself is read by a project's own members only.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/global-llms`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const llmProviders: Array<LlmProvider> =
            await LlmProviderService.findBy({
              query: {
                isGlobalLlm: true,
              },
              select: {
                name: true,
                description: true,
                costPerMillionTokensInUSDCents: true,
              },
              props: {
                isRoot: true,
              },
              skip: 0,
              limit: LIMIT_MAX,
            });

          return Response.sendEntityArrayResponse(
            req,
            res,
            llmProviders,
            new PositiveNumber(llmProviders.length),
            LlmProvider,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Test an LLM Provider configuration by sending a small prompt to the
     * provider and confirming it responds. Lets users verify their API key,
     * model name, and base URL are correct right after adding a provider.
     *
     * Who may: whoever may change the provider, in its project; a global
     * provider, a server administrator (LlmProviderTestAccess).
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/test`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const body: JSONObject =
            req.body && typeof req.body === "object" ? req.body : {};

          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          /*
           * The provider's configuration, the decrypted key included, read
           * as OneUptime - once the caller may test it.
           */
          let provider: LlmProvider;

          try {
            provider = await LlmProviderTestAccess.getProviderToTest({
              props: props,
              llmProviderId: body["llmProviderId"],
            });
          } catch (error) {
            if (error instanceof Exception) {
              return Response.sendErrorResponse(req, res, error);
            }

            throw error;
          }

          if (!provider.llmType) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(
                "LLM Provider configuration is incomplete. Please set the provider type.",
              ),
            );
          }

          /*
           * A provider the project added is called at the host its members
           * chose: held back from a trial without a card
           * (Utils/Billing/TrialFeatureGate). OneUptime's own provider is not.
           */
          if (!LlmProviderService.isUnownedGlobalProvider(provider)) {
            await TrialFeatureGate.assertMayUse({
              projectId: provider.projectId || props.tenantId,
              feature: TrialHeldBackFeature.LlmProviders,
              props: props,
            });
          }

          const llmProviderConfig: LLMProviderConfig = {
            llmType: provider.llmType as LlmType,
            ...(provider.apiKey ? { apiKey: provider.apiKey } : {}),
            ...(provider.baseUrl ? { baseUrl: provider.baseUrl } : {}),
            ...(provider.modelName ? { modelName: provider.modelName } : {}),
            // A test waits as long as the provider's AI features would.
            ...(provider.requestTimeoutInSeconds
              ? { requestTimeoutInSeconds: provider.requestTimeoutInSeconds }
              : {}),
            /*
             * The egress policy AIService.executeWithLogging gives the same
             * provider, so the verdict here is the one AI features would get.
             */
            ...(LlmProviderService.isUnownedGlobalProvider(provider)
              ? { isGlobalProvider: true }
              : {}),
          };

          /*
           * Every request the test sends the provider, and what came back,
           * secrets masked: the dialog shows them under its verdict, so the
           * person testing can see the request and the provider's raw answer
           * (issue #7080).
           */
          const exchanges: Array<LLMProviderExchange> = [];

          const runTestCompletion: (
            prompt: TestPrompt,
          ) => Promise<LLMCompletionResponse> = async (
            prompt: TestPrompt,
          ): Promise<LLMCompletionResponse> => {
            const recorded: {
              exchanges: Array<LLMProviderExchange>;
              value?: LLMCompletionResponse;
              error?: unknown;
              failed: boolean;
            } = await LLMProviderExchangeRecorder.record(() => {
              return sendTestCompletion(prompt);
            });

            exchanges.push(...recorded.exchanges);

            if (recorded.failed) {
              throw recorded.error;
            }

            return recorded.value as LLMCompletionResponse;
          };

          const sendTestCompletion: (
            prompt: TestPrompt,
          ) => Promise<LLMCompletionResponse> = (
            prompt: TestPrompt,
          ): Promise<LLMCompletionResponse> => {
            const withTools: boolean = prompt.withTools;

            return LLMService.getCompletion({
              messages: [
                {
                  role: "system",
                  content:
                    "You are a connection test. Reply with a single short word.",
                },
                {
                  role: "user",
                  content: withTools
                    ? `Call the ${CONNECTION_TEST_TOOL.name} tool, then reply with the word: OK`
                    : "Reply with the word: OK",
                },
              ],
              ...(withTools ? { tools: [CONNECTION_TEST_TOOL] } : {}),
              temperature: 0,
              /*
               * Wildly generous for a one-word reply, on purpose. The verdict
               * this route now reports depends on the model getting far
               * enough to emit a tool call, and on a reasoning model
               * (gpt-5, o-series) the thinking tokens are billed against this
               * same cap — at a small cap those models routinely stop at
               * "length" with nothing emitted, and a perfectly tool-capable
               * provider would be reported as unverified. One button click,
               * rarely pressed: the headroom costs nothing worth saving.
               */
              maxTokens: 4096,
              /*
               * A connection test is a person waiting on a verdict, not a
               * chat turn worth saving. The default ten-attempt ladder would
               * make "your base URL is unreachable" — the answer this button
               * exists to give — take the better part of a minute to arrive.
               * One retry still absorbs a single blip.
               */
              /*
               * The retry ladder only fires on retryable errors, so the
               * fallback attempt below costs one extra round trip rather than
               * a second ladder — except against an unreachable host, which
               * is why the fallback takes no retries of its own. The fast
               * model's prompt is a first attempt of its own, so it gets one.
               */
              requestRetries: withTools || prompt.fastModelName ? 1 : 0,
              llmProviderConfig: prompt.fastModelName
                ? { ...llmProviderConfig, modelName: prompt.fastModelName }
                : llmProviderConfig,
              ...(provider.additionalParams
                ? { additionalParams: provider.additionalParams }
                : {}),
            });
          };

          let testResponse: LLMCompletionResponse | null = null;
          let toolsOfferFailed: boolean = false;

          try {
            /*
             * Ask of the provider what Ask AI actually asks of it, not just
             * "are you reachable". Every OneUptime AI feature reads the
             * user's data exclusively through tools, so a model or endpoint
             * that holds a conversation but cannot call one is unusable for
             * all of them — and the way that surfaces to the user is the
             * assistant insisting it has no tool for what they asked, which
             * reads as a missing feature rather than a misconfigured
             * provider. This button is the only place an operator gets a
             * verdict, so it has to test the capability the product depends
             * on.
             */
            testResponse = await runTestCompletion({ withTools: true });
          } catch (err) {
            /*
             * Some OpenAI-compatible backends reject an unknown `tools` field
             * outright. Falling back to the original tool-less prompt keeps
             * this button answering the question it has always answered —
             * "is my API key, model and base URL right?" — instead of
             * reporting a broken connection for a provider that merely
             * cannot call tools. Only if THAT fails too is the provider
             * genuinely unreachable.
             */
            logger.error(err);

            try {
              testResponse = await runTestCompletion({ withTools: false });
              toolsOfferFailed = true;
            } catch (retryErr) {
              logger.error(retryErr);

              /*
               * What went wrong and what to check, then the provider's own
               * words (bad key, unknown model, unreachable base URL, etc.),
               * so the user can fix their config (LlmProviderTestFailure).
               */
              return Response.sendErrorResponse(
                req,
                res,
                new BadDataExceptionWithDetails(
                  LlmProviderTestFailure.describe(
                    retryErr,
                    provider.llmType as LlmType,
                  ),
                  { exchanges: exchanges as unknown as JSONArray },
                ),
              );
            }
          }

          /*
           * A missing tool call is a warning, never a failure: a provider can
           * be perfectly well configured for everything except tool calling,
           * and refusing to certify it would block a working setup. Saying
           * nothing would be worse — the operator would leave believing Ask
           * AI works, and find out only when it tells a user it has no tool.
           */
          const calledTheTestTool: boolean =
            !toolsOfferFailed &&
            Boolean(
              testResponse?.toolCalls?.some((toolCall: LLMToolCall) => {
                return toolCall.name === CONNECTION_TEST_TOOL.name;
              }),
            );

          /*
           * A reply that ran into the output cap proves nothing either way:
           * the model may have been about to call the tool. Report that as
           * undetermined rather than sending the operator off to replace a
           * model that may be entirely capable.
           */
          const wasTruncated: boolean =
            !calledTheTestTool && testResponse?.stopReason === "length";

          let message: string =
            "Connection successful. The LLM provider responded to a test prompt and used tool calling.";

          if (wasTruncated) {
            message =
              "Connection successful, but tool calling could not be determined — the reply hit the output limit before any tool call appeared. This says nothing either way about the model; try the test again.";
          } else if (!calledTheTestTool) {
            const why: string = toolsOfferFailed
              ? "the test request that offered a tool failed, and only a plain prompt succeeded"
              : "the model answered in prose instead of calling the tool it was offered";

            message = `Connection successful, but tool calling could not be verified — ${why}. OneUptime's AI features (Ask AI, investigations) read your data through tools, so a provider that cannot call them will answer that it has no tool for the question. Check that this model and endpoint support tool/function calling.`;
          }

          /*
           * A blank Model Name leaves the model to the server: say which one
           * answered, so the person testing knows what AI features will use.
           */
          const testedModelName: string | undefined = testResponse?.modelName;

          if (testedModelName && !(provider.modelName || "").trim()) {
            message = `${message} Model Name is empty, so it used ${testedModelName}, ${
              provider.llmType === LlmType.OpenAICompatible
                ? "the first model the server lists"
                : "the provider's default"
            }.`;
          }

          /*
           * The Fast Model Name, when one is set (#12610): OneUptime AI's
           * short calls run on it (AIService.getModelNameForCall), so the
           * test asks it too, with the same key, Base URL and Additional
           * Parameters, in a prompt without the tool, as those calls offer
           * none. A name the provider does not know, or a model the key may
           * not use, fails the test here instead of every short call at run
           * time. Its request and answer go with the others.
           */
          const fastModelName: string = (provider.fastModelName || "").trim();

          if (fastModelName) {
            try {
              await runTestCompletion({
                withTools: false,
                fastModelName: fastModelName,
              });
            } catch (fastModelErr) {
              logger.error(fastModelErr);

              return Response.sendErrorResponse(
                req,
                res,
                new BadDataExceptionWithDetails(
                  LlmProviderTestFailure.describeFastModel(
                    fastModelErr,
                    provider.llmType as LlmType,
                    fastModelName,
                  ),
                  { exchanges: exchanges as unknown as JSONArray },
                ),
              );
            }

            message = `${message} The Fast Model Name, ${fastModelName}, answered a test prompt too.`;
          }

          return Response.sendJsonObjectResponse(req, res, {
            success: true,
            supportsToolCalling: calledTheTestTool,
            message: message,
            exchanges: exchanges as unknown as JSONArray,
          });
        } catch (err) {
          next(err);
        }
      },
    );
  }
}
