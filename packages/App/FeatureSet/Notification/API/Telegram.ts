import { getTelegramConfig } from "../Config";
import TelegramService, {
  TelegramBotIdentity,
  TelegramWebhookInfo,
  validateTelegramWebhookUrl,
} from "../Services/TelegramService";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import TelegramMessage from "Common/Types/Telegram/TelegramMessage";
import { AppApiClientUrl } from "Common/Server/EnvironmentConfig";
import ClusterKeyAuthorization from "Common/Server/Middleware/ClusterKeyAuthorization";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import VerificationCodeRateLimit, {
  VerificationCodeRateLimitBucket,
  VerificationCodeRateLimitDecision,
  VerificationCodeRateLimitOutcome,
} from "Common/Server/Middleware/VerificationCodeRateLimit";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import TelegramBotUpdates from "Common/Server/Utils/TelegramBotUpdates";
import TelegramVerificationToken from "Common/Server/Utils/TelegramVerificationToken";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger, {
  getLogAttributesFromRequest,
} from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";

const router: ExpressRouter = Express.getRouter();
const WEBHOOK_CONFIG_LOG_INTERVAL_MS: number = 60 * 1000;
/*
 * This value deliberately has bounded cardinality. VerificationCodeRateLimit
 * creates an item counter before it decides whether the shared user/IP counter
 * is over budget. Deriving this segment from an untrusted header would
 * therefore let a caller allocate one Redis key per distinct guess.
 *
 * The limiter includes userKey in the item-counter key, so this constant is
 * still independently scoped per trusted client IP.
 */
const INVALID_WEBHOOK_SECRET_RATE_LIMIT_ITEM_KEY: string =
  "telegram-webhook-invalid-secret";
let lastWebhookConfigErrorLoggedAt: number = 0;

function shouldLogWebhookConfigError(): boolean {
  const now: number = Date.now();

  if (now - lastWebhookConfigErrorLoggedAt < WEBHOOK_CONFIG_LOG_INTERVAL_MS) {
    return false;
  }

  lastWebhookConfigErrorLoggedAt = now;
  return true;
}

/*
 * What /send does with the Telegram message it is posted. Where this process
 * serves the route, Common's TelegramService hands it here without a request
 * (InProcessNotificationApi, served from Notification/Index.ts, #12335).
 */
export const sendTelegramOfRequestBody: (
  body: JSONObject,
) => Promise<void> = async (body: JSONObject): Promise<void> => {
  if (!body["to"]) {
    throw new BadDataException("`to` chat id is required");
  }

  if (!body["body"]) {
    throw new BadDataException("`body` is required");
  }

  const message: TelegramMessage = {
    to: String(body["to"]),
    body: String(body["body"]),
    parseMode: body["parseMode"] as "MarkdownV2" | "HTML" | undefined,
    disableWebPagePreview: body["disableWebPagePreview"] as boolean | undefined,
  };

  await TelegramService.sendTelegram(message, {
    projectId: body["projectId"]
      ? new ObjectID(body["projectId"] as string)
      : undefined,
    isSensitive: Boolean(body["isSensitive"]),
    userOnCallLogTimelineId: body["userOnCallLogTimelineId"]
      ? new ObjectID(body["userOnCallLogTimelineId"] as string)
      : undefined,
    incidentId: body["incidentId"]
      ? new ObjectID(body["incidentId"] as string)
      : undefined,
    alertId: body["alertId"]
      ? new ObjectID(body["alertId"] as string)
      : undefined,
    monitorId: body["monitorId"]
      ? new ObjectID(body["monitorId"] as string)
      : undefined,
    scheduledMaintenanceId: body["scheduledMaintenanceId"]
      ? new ObjectID(body["scheduledMaintenanceId"] as string)
      : undefined,
    statusPageId: body["statusPageId"]
      ? new ObjectID(body["statusPageId"] as string)
      : undefined,
    statusPageAnnouncementId: body["statusPageAnnouncementId"]
      ? new ObjectID(body["statusPageAnnouncementId"] as string)
      : undefined,
    userId: body["userId"] ? new ObjectID(body["userId"] as string) : undefined,
    onCallPolicyId: body["onCallPolicyId"]
      ? new ObjectID(body["onCallPolicyId"] as string)
      : undefined,
    onCallPolicyEscalationRuleId: body["onCallPolicyEscalationRuleId"]
      ? new ObjectID(body["onCallPolicyEscalationRuleId"] as string)
      : undefined,
    onCallDutyPolicyExecutionLogTimelineId: body[
      "onCallDutyPolicyExecutionLogTimelineId"
    ]
      ? new ObjectID(body["onCallDutyPolicyExecutionLogTimelineId"] as string)
      : undefined,
    onCallScheduleId: body["onCallScheduleId"]
      ? new ObjectID(body["onCallScheduleId"] as string)
      : undefined,
    teamId: body["teamId"] ? new ObjectID(body["teamId"] as string) : undefined,
  });
};

router.post(
  "/send",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      await sendTelegramOfRequestBody(req.body);

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/test",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const body: JSONObject = req.body as JSONObject;

      if (!body["toChatId"]) {
        throw new BadDataException("toChatId is required");
      }

      const message: TelegramMessage = {
        to: String(body["toChatId"]),
        body: [
          "🧪 <b>Test notification from OneUptime</b>",
          "",
          "✅ Your Telegram bot is wired up and can reach this chat.",
          "",
          "You'll receive alerts and on-call pages here once a OneUptime user has Telegram enabled in their notification rules.",
        ].join("\n"),
        parseMode: "HTML",
        disableWebPagePreview: true,
      };

      /*
       * This tests the instance-wide bot configuration. It must never charge,
       * recharge, or write a notification log against a caller-selected
       * tenant, even for a master administrator.
       */
      await TelegramService.sendTelegram(message, { isSensitive: false });

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/connect",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const body: JSONObject = (req.body || {}) as JSONObject;
      const botToken: string = String(body["botToken"] || "").trim();

      if (!botToken) {
        throw new BadDataException("Bot token is required.");
      }

      const identity: TelegramBotIdentity =
        await TelegramService.verifyBotToken(botToken);

      const existing: GlobalConfig | null = await GlobalConfigService.findOneBy(
        {
          query: {
            _id: ObjectID.getZeroObjectID().toString(),
          },
          select: {
            telegramBotToken: true,
            telegramPollForUpdates: true,
            telegramWebhookSecretToken: true,
          },
          props: {
            isRoot: true,
          },
        },
      );

      /*
       * Default new bot setups to polling so Telegram account linking works
       * immediately without webhook secrets, inbound firewall rules, or curl.
       * Existing setups that already had a webhook secret keep their mode
       * unless the caller explicitly chooses polling.
       */
      const hasExplicitPollPreference: boolean =
        body["enablePolling"] !== undefined && body["enablePolling"] !== null;
      const hasExistingWebhookSetup: boolean = Boolean(
        existing?.telegramBotToken &&
          !existing.telegramPollForUpdates &&
          existing.telegramWebhookSecretToken,
      );
      const shouldPoll: boolean = hasExplicitPollPreference
        ? Boolean(body["enablePolling"])
        : !hasExistingWebhookSetup;

      await GlobalConfigService.updateOneById({
        id: ObjectID.getZeroObjectID(),
        data: {
          telegramBotToken: botToken,
          telegramBotUsername: identity.username,
          telegramPollForUpdates: shouldPoll,
        },
        props: {
          isRoot: true,
        },
      });

      /*
       * Telegram stops getUpdates while any webhook is registered on the bot.
       * Remove a leftover webhook right away (best effort; the polling worker
       * also clears one automatically on 409 conflict).
       */
      if (shouldPoll) {
        try {
          await TelegramService.deleteWebhook(botToken);
        } catch (err: unknown) {
          logger.warn(
            `Could not clear existing Telegram webhook while enabling polling: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }

      return Response.sendJsonObjectResponse(req, res, {
        botUsername: identity.username,
        botFirstName: identity.firstName,
        pollForUpdates: shouldPoll,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/verify-bot",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const body: JSONObject = (req.body || {}) as JSONObject;
      const providedToken: string = String(body["botToken"] || "").trim();
      const botToken: string =
        providedToken || (await getTelegramConfig()).botToken;

      const identity: TelegramBotIdentity =
        await TelegramService.verifyBotToken(botToken);

      return Response.sendJsonObjectResponse(req, res, {
        botUsername: identity.username,
        botFirstName: identity.firstName,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/register-webhook",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const body: JSONObject = (req.body || {}) as JSONObject;
      const rotateSecret: boolean = Boolean(body["rotateSecret"]);

      const globalConfig: GlobalConfig | null =
        await GlobalConfigService.findOneBy({
          query: {
            _id: ObjectID.getZeroObjectID().toString(),
          },
          select: {
            telegramBotToken: true,
            telegramWebhookSecretToken: true,
            telegramPollForUpdates: true,
          },
          props: {
            isRoot: true,
          },
        });

      const botToken: string | undefined =
        globalConfig?.telegramBotToken?.trim();

      if (!botToken) {
        throw new BadDataException(
          "Connect a Telegram bot before registering a webhook.",
        );
      }

      const defaultWebhookUrl: string = `${AppApiClientUrl.toString().replace(/\/$/, "")}/notification/telegram/webhook`;
      const requestedUrl: string = String(body["webhookUrl"] || "").trim();
      const webhookUrl: string = validateTelegramWebhookUrl(
        requestedUrl || defaultWebhookUrl,
      );

      const previousSecret: string | undefined =
        globalConfig?.telegramWebhookSecretToken?.trim() || undefined;
      const previousPollForUpdates: boolean = Boolean(
        globalConfig?.telegramPollForUpdates,
      );

      const secretToken: string =
        !rotateSecret &&
        previousSecret &&
        TelegramVerificationToken.isWebhookSecretStrong(previousSecret)
          ? previousSecret
          : TelegramVerificationToken.mintWebhookSecret();

      /*
       * Persist the secret and turn polling off before calling Telegram's
       * setWebhook so the webhook endpoint immediately accepts requests carrying
       * the new secret header without racing Telegram's verification.
       */
      await GlobalConfigService.updateOneById({
        id: ObjectID.getZeroObjectID(),
        data: {
          telegramWebhookSecretToken: secretToken,
          telegramPollForUpdates: false,
        },
        props: {
          isRoot: true,
        },
      });

      try {
        await TelegramService.registerWebhook({
          botToken,
          webhookUrl,
          secretToken,
        });
      } catch (err: unknown) {
        // Restore previous configuration if Telegram rejected the webhook.
        try {
          await GlobalConfigService.updateOneById({
            id: ObjectID.getZeroObjectID(),
            data: {
              telegramWebhookSecretToken: previousSecret || "",
              telegramPollForUpdates: previousPollForUpdates,
            },
            props: {
              isRoot: true,
            },
          });
        } catch (rollbackErr: unknown) {
          logger.error(
            `Failed to restore Telegram settings after webhook registration error: ${rollbackErr instanceof Error ? rollbackErr.message : String(rollbackErr)}`,
          );
        }

        throw err;
      }

      return Response.sendJsonObjectResponse(req, res, {
        webhookUrl,
        registered: true,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/webhook-info",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const botToken: string = (await getTelegramConfig()).botToken;
      const info: TelegramWebhookInfo =
        await TelegramService.getWebhookInfo(botToken);

      return Response.sendJsonObjectResponse(req, res, {
        url: info.url,
        hasCustomCertificate: info.hasCustomCertificate,
        pendingUpdateCount: info.pendingUpdateCount,
        ...(info.lastErrorDate !== undefined
          ? { lastErrorDate: info.lastErrorDate }
          : {}),
        ...(info.lastErrorMessage
          ? { lastErrorMessage: info.lastErrorMessage }
          : {}),
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/webhook",
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const configuredSecret: string | undefined =
        await GlobalConfigService.getTelegramWebhookSecretToken();

      /*
       * A missing configured secret must disable the public webhook, not
       * silently turn authentication off. Telegram is configured with this
       * same value via setWebhook; requests without an exact constant-time
       * match never reach parsing, rate limiting, or the database.
       */
      if (
        !configuredSecret ||
        !TelegramVerificationToken.isWebhookSecretStrong(configuredSecret)
      ) {
        if (shouldLogWebhookConfigError()) {
          logger.error(
            "Rejected Telegram webhook — no strong webhook secret is configured.",
            getLogAttributesFromRequest(req as any),
          );
        }
        res.sendStatus(503);
        return;
      }

      const providedHeader: string | string[] | undefined = req.headers[
        "x-telegram-bot-api-secret-token"
      ] as string | string[] | undefined;
      const providedSecret: string | undefined = Array.isArray(providedHeader)
        ? providedHeader[0]
        : providedHeader;

      if (
        !TelegramVerificationToken.isWebhookSecretValid({
          configuredSecret,
          providedSecret,
        })
      ) {
        const clientIp: string = VerificationCodeRateLimit.resolveClientIp(req);
        const invalidSecretDecision: VerificationCodeRateLimitDecision =
          await VerificationCodeRateLimit.consume({
            itemKey: INVALID_WEBHOOK_SECRET_RATE_LIMIT_ITEM_KEY,
            userKey: `telegram-webhook:${clientIp}`,
            clientIp,
            bucket: VerificationCodeRateLimitBucket.Verify,
          });

        if (
          invalidSecretDecision.outcome ===
            VerificationCodeRateLimitOutcome.Allowed ||
          (invalidSecretDecision.outcome ===
            VerificationCodeRateLimitOutcome.RateLimited &&
            invalidSecretDecision.isFirstRejectionInWindow)
        ) {
          logger.warn(
            "Rejected Telegram webhook — secret token mismatch.",
            getLogAttributesFromRequest(req as any),
          );
        }
        res.sendStatus(403);
        return;
      }

      /*
       * The same handling as a message fetched by polling
       * (TelegramBotUpdates). The token is read only for a reply.
       */
      await TelegramBotUpdates.handleUpdate({
        update: req.body as JSONObject,
        getBotToken: async (): Promise<string> => {
          return (await getTelegramConfig()).botToken;
        },
      });

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
