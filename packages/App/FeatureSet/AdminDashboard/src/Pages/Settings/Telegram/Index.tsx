import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import DashboardSideMenu from "../SideMenu";
import ServerMessagingChannelStatusCard from "../../../Components/ServerSetup/ServerMessagingChannelStatusCard";
import { buildTelegramSetupMarkdown } from "./TelegramSetupGuide";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { getReadingDirection } from "Common/Types/ReadingDirection";
import { ServerExtendedSendingChannel } from "Common/Types/ServerSending/ServerSendingStatus";
import {
  isValidTelegramBotToken,
  isValidTelegramBotUsername,
  isValidTelegramWebhookSecret,
  normalizeTelegramBotUsername,
} from "Common/Types/Telegram/TelegramBotValidation";
import { translationKey } from "Common/Types/Translator";
import AdvancedPageSection from "Common/UI/Components/AdvancedPageSection/AdvancedPageSection";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { foldedSectionItem } from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import HiddenText from "Common/UI/Components/HiddenText/HiddenText";
import Icon from "Common/UI/Components/Icon/Icon";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Link from "Common/UI/Components/Link/Link";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Page from "Common/UI/Components/Page/Page";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { APP_API_URL, DOCS_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Toast from "Common/UI/Utils/Toast";
import { translateText, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

/*
 * Admin Dashboard > Settings > Telegram.
 *
 * Designed for a 60-second zero-to-working setup:
 * 1. Connect your bot right at the top: paste the token from @BotFather and
 *    click Connect Bot. OneUptime verifies the token via Telegram getMe,
 *    auto-fills the bot username, and enables Poll Telegram for Messages by
 *    default so nothing has to reach this server.
 * 2. Send a test message to verify end-to-end delivery.
 * 3. Enable Telegram per project (Project Owner, Billing Admin, or Manage
 *    Billing) and let users link their accounts.
 * 4. Optional delivery settings (Poll Telegram for Messages vs. one-click
 *    HTTPS Webhook registration, webhook status check, and manual curl
 *    fallback) stay neatly folded under More settings.
 */

const TELEGRAM_WEBHOOK_URL: string = `${APP_API_URL.toString().replace(/\/$/, "")}/notification/telegram/webhook`;
const TELEGRAM_DOCS_URL: URL = URL.fromString(DOCS_URL.toString()).addRoute(
  "/self-hosted/telegram-integration",
);
const BOT_FATHER_HANDLE: string = "@BotFather";
const USER_INFO_BOT_HANDLE: string = "@userinfobot";

const POLL_SWITCH_CONFIG: {
  title: string;
  description: string;
} = {
  title: "Poll Telegram for Messages",
  description:
    "Recommended. Works behind a VPN or firewall over outbound HTTPS, with no webhook secret or inbound port.",
};

interface TelegramWebhookStatus {
  url: string;
  hasCustomCertificate: boolean;
  pendingUpdateCount: number;
  lastErrorDate?: number | undefined;
  lastErrorMessage?: string | undefined;
}

const validateBotToken: (values: FormValues<GlobalConfig>) => string | null = (
  values: FormValues<GlobalConfig>,
): string | null => {
  const value: string = String(values.telegramBotToken || "").trim();
  if (!value) {
    return translateText("Bot token is required.") as string;
  }
  if (!isValidTelegramBotToken(value)) {
    return translateText(
      "That doesn't look like a Telegram bot token. It should be the value @BotFather gave you — digits, a colon, then ~35 letters/digits (e.g. 123456789:ABCdef...). Don't paste the curl command here.",
    ) as string;
  }
  return null;
};

const validateBotUsername: (
  values: FormValues<GlobalConfig>,
) => string | null = (values: FormValues<GlobalConfig>): string | null => {
  const raw: string = String(values.telegramBotUsername || "").trim();
  if (!raw) {
    return translateText("Bot username is required.") as string;
  }
  if (!isValidTelegramBotUsername(raw)) {
    return translateText(
      "Enter the bot's Telegram username without the leading @. It must be 5-32 characters, start with a letter, and contain only letters, digits, and underscores.",
    ) as string;
  }
  return null;
};

const validateWebhookSecret: (
  values: FormValues<GlobalConfig>,
) => string | null = (values: FormValues<GlobalConfig>): string | null => {
  const raw: string = String(values.telegramWebhookSecretToken || "").trim();
  if (!raw) {
    return null;
  }
  if (!isValidTelegramWebhookSecret(raw)) {
    return translateText(
      "Webhook secret token must be 32-100 characters and contain only letters, numbers, underscores, or hyphens.",
    ) as string;
  }
  return null;
};

const buildManualWebhookCurl: (webhookUrl: string) => string = (
  webhookUrl: string,
): string => {
  return [
    'curl -X POST "https://api.telegram.org/bot<BOT_TOKEN>/setWebhook" \\',
    '  -H "Content-Type: application/json" \\',
    "  -d '{",
    `    "url": "${webhookUrl}",`,
    '    "secret_token": "<SECRET>",',
    '    "allowed_updates": ["message"]',
    "  }'",
  ].join("\n");
};

const STEP_BADGE_CLASS_NAME: string =
  "flex h-6 w-6 flex-shrink-0 items-center justify-center rounded-full border border-indigo-200 bg-white text-xs font-semibold text-indigo-700";

const SettingsTelegram: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();

  // Setup guide in the reader's language (#8677), opened on demand.
  const telegramSetupMarkdown: string = buildTelegramSetupMarkdown(
    TELEGRAM_WEBHOOK_URL,
    translator,
  );

  const [config, setConfig] = useState<GlobalConfig | null>(null);
  const [isLoadingConfig, setIsLoadingConfig] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");

  // Quick connect (unconfigured state)
  const [quickToken, setQuickToken] = useState<string>("");
  const [quickConnectError, setQuickConnectError] = useState<string>("");
  const [isConnecting, setIsConnecting] = useState<boolean>(false);

  // Verify saved connection
  const [isVerifyingBot, setIsVerifyingBot] = useState<boolean>(false);

  // Edit modals & Setup Guide modal
  const [showEditBotModal, setShowEditBotModal] = useState<boolean>(false);
  const [isSavingBot, setIsSavingBot] = useState<boolean>(false);
  const [editBotError, setEditBotError] = useState<string>("");

  const [showWebhookSecretModal, setShowWebhookSecretModal] =
    useState<boolean>(false);
  const [isSavingSecret, setIsSavingSecret] = useState<boolean>(false);
  const [editSecretError, setEditSecretError] = useState<string>("");

  const [showSetupGuideModal, setShowSetupGuideModal] =
    useState<boolean>(false);

  // Polling toggle & Webhook actions (inside More settings)
  const [isSavingPolling, setIsSavingPolling] = useState<boolean>(false);
  const [pollingSaved, setPollingSaved] = useState<boolean>(false);
  const [pollingError, setPollingError] = useState<string>("");

  const [isRegisteringWebhook, setIsRegisteringWebhook] =
    useState<boolean>(false);
  const [isRotatingSecret, setIsRotatingSecret] = useState<boolean>(false);
  const [isCheckingWebhook, setIsCheckingWebhook] = useState<boolean>(false);
  const [webhookError, setWebhookError] = useState<string>("");
  const [webhookStatus, setWebhookStatus] =
    useState<TelegramWebhookStatus | null>(null);
  const [showManualCurl, setShowManualCurl] = useState<boolean>(false);

  // Send Test Message
  const [testChatId, setTestChatId] = useState<string>("");
  const [isSendingTest, setIsSendingTest] = useState<boolean>(false);
  /*
   * Changed after each test message, and whenever the bot's saved settings
   * change: the status card above reads again (#12951).
   */
  const [statusReloadKey, setStatusReloadKey] = useState<number>(0);
  const reloadStatus: () => void = (): void => {
    setStatusReloadKey((key: number): number => {
      return key + 1;
    });
  };
  // The settings as the page opened with them: the card has just read those.
  const isFirstConfigRead: React.MutableRefObject<boolean> =
    useRef<boolean>(true);
  const [testError, setTestError] = useState<string>("");
  const [testSuccess, setTestSuccess] = useState<string>("");

  const fetchConfig: () => Promise<void> = useCallback(async () => {
    setIsLoadingConfig(true);
    setLoadError("");

    try {
      const item: GlobalConfig | null = await ModelAPI.getItem<GlobalConfig>({
        modelType: GlobalConfig,
        id: ObjectID.getZeroObjectID(),
        select: {
          _id: true,
          telegramBotToken: true,
          telegramBotUsername: true,
          telegramPollForUpdates: true,
          telegramWebhookSecretToken: true,
        },
      });

      setConfig(item);
    } catch (err) {
      setLoadError(API.getFriendlyMessage(err));
    } finally {
      setIsLoadingConfig(false);
    }
  }, []);

  useEffect(() => {
    void fetchConfig();
  }, [fetchConfig]);

  useEffect(() => {
    if (!config) {
      return;
    }

    if (isFirstConfigRead.current) {
      isFirstConfigRead.current = false;
      return;
    }

    reloadStatus();
  }, [config]);

  const botToken: string = (config?.telegramBotToken || "").trim();
  const botUsername: string = normalizeTelegramBotUsername(
    config?.telegramBotUsername || "",
  );
  const isConfigured: boolean = Boolean(botToken);
  const isPolling: boolean = Boolean(config?.telegramPollForUpdates);
  const webhookSecret: string = (
    config?.telegramWebhookSecretToken || ""
  ).trim();
  const hasWebhookSecret: boolean = Boolean(webhookSecret);

  const handleQuickConnect: () => Promise<void> = async (): Promise<void> => {
    const trimmedToken: string = quickToken.trim();

    if (!trimmedToken) {
      setQuickConnectError(
        translator.translateText("Bot token is required.") || "",
      );
      return;
    }

    if (!isValidTelegramBotToken(trimmedToken)) {
      setQuickConnectError(
        translator.translateText(
          "That doesn't look like a Telegram bot token. It should be the value @BotFather gave you — digits, a colon, then ~35 letters/digits (e.g. 123456789:ABCdef...). Don't paste the curl command here.",
        ) || "",
      );
      return;
    }

    setIsConnecting(true);
    setQuickConnectError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/notification/telegram/connect",
          ),
          data: {
            botToken: trimmedToken,
            enablePolling: true,
          },
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        throw response;
      }

      const detectedUsername: string = String(
        response.data?.["botUsername"] || "",
      ).trim();

      setQuickToken("");
      await fetchConfig();

      Toast.success(
        (detectedUsername
          ? translator.translateTemplate("Connected @{{username}}", {
              username: detectedUsername,
            })
          : translator.translateText("Telegram bot connected.")) || "",
      );
    } catch (err) {
      setQuickConnectError(API.getFriendlyMessage(err));
    } finally {
      setIsConnecting(false);
    }
  };

  const handleVerifySavedBot: () => Promise<void> = async (): Promise<void> => {
    setIsVerifyingBot(true);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/notification/telegram/verify-bot",
          ),
          data: {},
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        throw response;
      }

      const detectedUsername: string = String(
        response.data?.["botUsername"] || botUsername,
      ).trim();

      Toast.success(
        (detectedUsername
          ? translator.translateTemplate("Verified @{{username}}", {
              username: detectedUsername,
            })
          : translator.translateText("Telegram bot connection verified.")) ||
          "",
      );
    } catch (err) {
      Toast.error(API.getFriendlyMessage(err));
    } finally {
      setIsVerifyingBot(false);
    }
  };

  const handleTogglePolling: (nextValue: boolean) => Promise<void> = async (
    nextValue: boolean,
  ): Promise<void> => {
    setIsSavingPolling(true);
    setPollingSaved(false);
    setPollingError("");
    setWebhookError("");

    try {
      await ModelAPI.updateById<GlobalConfig>({
        modelType: GlobalConfig,
        id: ObjectID.getZeroObjectID(),
        data: {
          telegramPollForUpdates: nextValue,
        },
      });

      setConfig((previous: GlobalConfig | null): GlobalConfig | null => {
        if (!previous) {
          return previous;
        }
        const updated: GlobalConfig = Object.assign(
          Object.create(Object.getPrototypeOf(previous)),
          previous,
          { telegramPollForUpdates: nextValue },
        ) as GlobalConfig;
        return updated;
      });
      setPollingSaved(true);
      setWebhookStatus(null);
      Toast.success(
        (nextValue
          ? translator.translateText(
              "Switched to polling Telegram for messages.",
            )
          : translator.translateText(
              "Polling turned off. Register a webhook below to receive messages.",
            )) || "",
      );
    } catch (err) {
      setPollingError(API.getFriendlyMessage(err));
    } finally {
      setIsSavingPolling(false);
    }
  };

  const handleRegisterWebhook: (
    rotateSecret: boolean,
  ) => Promise<void> = async (rotateSecret: boolean): Promise<void> => {
    if (rotateSecret) {
      setIsRotatingSecret(true);
    } else {
      setIsRegisteringWebhook(true);
    }
    setWebhookError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/notification/telegram/register-webhook",
          ),
          data: {
            webhookUrl: TELEGRAM_WEBHOOK_URL,
            rotateSecret,
          },
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        throw response;
      }

      await fetchConfig();
      setWebhookStatus({
        url: TELEGRAM_WEBHOOK_URL,
        hasCustomCertificate: false,
        pendingUpdateCount: 0,
      });

      Toast.success(
        (rotateSecret
          ? translator.translateText(
              "Rotated webhook secret and updated Telegram.",
            )
          : translator.translateText("Registered webhook with Telegram.")) ||
          "",
      );
    } catch (err) {
      setWebhookError(API.getFriendlyMessage(err));
    } finally {
      setIsRegisteringWebhook(false);
      setIsRotatingSecret(false);
    }
  };

  const handleCheckWebhookStatus: () => Promise<void> =
    async (): Promise<void> => {
      setIsCheckingWebhook(true);
      setWebhookError("");

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/notification/telegram/webhook-info",
            ),
            data: {},
          });

        if (response instanceof HTTPErrorResponse || response.isFailure()) {
          throw response;
        }

        const data: JSONObject = response.data || {};
        setWebhookStatus({
          url: String(data["url"] || ""),
          hasCustomCertificate: Boolean(data["hasCustomCertificate"]),
          pendingUpdateCount: Number(data["pendingUpdateCount"]) || 0,
          lastErrorDate:
            typeof data["lastErrorDate"] === "number"
              ? data["lastErrorDate"]
              : undefined,
          lastErrorMessage:
            typeof data["lastErrorMessage"] === "string"
              ? data["lastErrorMessage"]
              : undefined,
        });
      } catch (err) {
        setWebhookError(API.getFriendlyMessage(err));
      } finally {
        setIsCheckingWebhook(false);
      }
    };

  const handleSendTest: () => Promise<void> = async (): Promise<void> => {
    const trimmedChatId: string = testChatId.trim();

    if (!trimmedChatId) {
      setTestSuccess("");
      setTestError(t("pages.settings.telegram.testMissingChatId"));
      return;
    }

    setIsSendingTest(true);
    setTestError("");
    setTestSuccess("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/notification/telegram/test",
          ),
          data: {
            toChatId: trimmedChatId,
          },
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      if (response.isFailure()) {
        throw new Error(t("pages.settings.telegram.testFailure"));
      }

      const successText: string = t("pages.settings.telegram.testSuccess");
      setTestSuccess(successText);
      Toast.success(successText);
    } catch (err) {
      setTestError(API.getFriendlyMessage(err));
    } finally {
      setIsSendingTest(false);
      reloadStatus();
    }
  };

  const botCardButtons: Array<CardButtonSchema> = [
    {
      title: "Setup Guide",
      icon: IconProp.BookOpen,
      buttonStyle: ButtonStyleType.OUTLINE,
      onClick: () => {
        setShowSetupGuideModal(true);
      },
    },
  ];

  if (isConfigured) {
    botCardButtons.push(
      {
        title: "Verify Connection",
        icon: IconProp.CheckCircle,
        buttonStyle: ButtonStyleType.OUTLINE,
        isLoading: isVerifyingBot,
        onClick: () => {
          void handleVerifySavedBot();
        },
      },
      {
        title: "Edit Bot",
        icon: IconProp.Edit,
        buttonStyle: ButtonStyleType.NORMAL,
        onClick: () => {
          setEditBotError("");
          setShowEditBotModal(true);
        },
      },
    );
  }

  const manualCurlCommand: string =
    buildManualWebhookCurl(TELEGRAM_WEBHOOK_URL);

  const docsFooterLink: ReactElement = (
    <Link
      to={TELEGRAM_DOCS_URL}
      openInNewTab={true}
      className="inline-flex items-center gap-1.5 rounded-md text-sm font-medium text-indigo-600 hover:text-indigo-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
    >
      <Icon icon={IconProp.BookOpen} className="h-4 w-4 flex-none" />
      <span>{translator.translateText("Full documentation")}</span>
      <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5 flex-none" />
    </Link>
  );

  const renderPageContent: () => ReactElement = (): ReactElement => {
    if (isLoadingConfig) {
      return <PageSkeleton />;
    }

    if (loadError) {
      return (
        <ErrorMessage
          message={loadError}
          onRefreshClick={() => {
            void fetchConfig();
          }}
        />
      );
    }

    return (
      <>
        {/* 1. Telegram Bot: immediate Quick Connect when unconfigured, calm status overview when connected. */}
        <div data-testid="telegram-bot-card">
          <Card
            title="Telegram Bot"
            description="Connect a Telegram bot to send alerts and let team members link their Telegram accounts."
            buttons={botCardButtons}
          >
            {isConfigured ? (
              <div>
                <div className="flex flex-wrap items-center gap-2.5 border-b border-gray-200 pb-4">
                  <Pill
                    text="Connected"
                    tone={PillTone.Success}
                    dataTestId="telegram-status-pill"
                  />
                  {botUsername ? (
                    <a
                      href={`https://t.me/${botUsername}`}
                      target="_blank"
                      rel="noopener noreferrer"
                      dir="ltr"
                      className="inline-flex items-center gap-1 text-sm font-semibold text-gray-900 hover:text-indigo-600 hover:underline"
                      data-testid="telegram-bot-link"
                    >
                      <span>{`@${botUsername}`}</span>
                      <Icon
                        icon={IconProp.ExternalLink}
                        className="h-3.5 w-3.5 text-gray-400"
                      />
                    </a>
                  ) : null}
                  <Pill
                    text={isPolling ? "Polling" : "Webhook Mode"}
                    tone={
                      isPolling
                        ? PillTone.Info
                        : hasWebhookSecret
                          ? PillTone.Neutral
                          : PillTone.Warning
                    }
                    isDotHidden={true}
                    dataTestId="telegram-mode-pill"
                  />
                </div>

                {!isPolling && !hasWebhookSecret ? (
                  <Alert
                    type={AlertType.WARNING}
                    strongTitle="Account linking needs polling or a webhook."
                    title="Poll Telegram for Messages is off and no webhook secret is set. Expand More settings below to turn on polling or register the webhook."
                    className="mt-4"
                  />
                ) : null}

                <div className="mt-4 grid grid-cols-1 gap-5 sm:grid-cols-3">
                  <div>
                    <div className="text-xs font-medium text-gray-500">
                      {translator.translateText("Bot Username")}
                    </div>
                    <div className="mt-1.5 flex items-center gap-1.5 text-sm font-medium text-gray-900">
                      {botUsername ? (
                        <>
                          <span dir="ltr" className="font-mono text-sm">
                            {`@${botUsername}`}
                          </span>
                          <CopyTextButton
                            textToBeCopied={`@${botUsername}`}
                            size="xs"
                            variant="ghost"
                            iconOnly={true}
                            title="Copy bot username"
                          />
                        </>
                      ) : (
                        <EmptyValue />
                      )}
                    </div>
                  </div>

                  <div>
                    <div className="text-xs font-medium text-gray-500">
                      {translator.translateText("Bot Token")}
                    </div>
                    <div className="mt-1.5">
                      <HiddenText text={botToken} isCopyable={true} />
                    </div>
                  </div>

                  <div>
                    <div className="text-xs font-medium text-gray-500">
                      {translator.translateText("Incoming Messages")}
                    </div>
                    <div className="mt-1.5 text-sm text-gray-900">
                      {isPolling
                        ? translator.translateText(
                            "Polling Telegram (outbound HTTPS)",
                          )
                        : hasWebhookSecret
                          ? translator.translateText("Webhook registered")
                          : translator.translateText("Webhook secret not set")}
                    </div>
                  </div>
                </div>
              </div>
            ) : (
              <div>
                <div className="mb-5 grid grid-cols-1 gap-4 rounded-lg border border-gray-200 bg-gray-50 p-4 sm:grid-cols-3">
                  <div className="flex items-start gap-3">
                    <span className={STEP_BADGE_CLASS_NAME} aria-hidden="true">
                      {translator.formatNumber(1)}
                    </span>
                    <div className="min-w-0">
                      <p className="text-sm font-medium text-gray-900">
                        {translator.translateText("Create a bot")}
                      </p>
                      <p className="mt-0.5 text-xs text-gray-600">
                        <TranslatedSentence
                          template="Open {{botFather}} in Telegram and send {{command}}."
                          slots={{
                            botFather: (
                              <a
                                href="https://t.me/BotFather"
                                target="_blank"
                                rel="noopener noreferrer"
                                dir="ltr"
                                className="font-medium text-indigo-600 hover:text-indigo-500 underline"
                              >
                                {BOT_FATHER_HANDLE}
                              </a>
                            ),
                            command: (
                              <code
                                dir="ltr"
                                className="rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-800"
                              >
                                /newbot
                              </code>
                            ),
                          }}
                        />
                      </p>
                    </div>
                  </div>

                  <div className="flex items-start gap-3">
                    <span className={STEP_BADGE_CLASS_NAME} aria-hidden="true">
                      {translator.formatNumber(2)}
                    </span>
                    <div className="min-w-0">
                      <p className="text-sm font-medium text-gray-900">
                        {translator.translateText("Copy the bot token")}
                      </p>
                      <p className="mt-0.5 text-xs text-gray-600">
                        {translator.translateText(
                          "BotFather sends back a token with digits, a colon, and letters.",
                        )}
                      </p>
                    </div>
                  </div>

                  <div className="flex items-start gap-3">
                    <span className={STEP_BADGE_CLASS_NAME} aria-hidden="true">
                      {translator.formatNumber(3)}
                    </span>
                    <div className="min-w-0">
                      <p className="text-sm font-medium text-gray-900">
                        {translator.translateText("Connect below")}
                      </p>
                      <p className="mt-0.5 text-xs text-gray-600">
                        {translator.translateText(
                          "OneUptime verifies your bot, detects its username, and turns on polling automatically.",
                        )}
                      </p>
                    </div>
                  </div>
                </div>

                <form
                  onSubmit={(event: React.FormEvent<HTMLFormElement>) => {
                    event.preventDefault();
                    void handleQuickConnect();
                  }}
                >
                  <label
                    htmlFor="telegram-quick-bot-token"
                    className="block text-sm font-medium text-gray-700"
                  >
                    {translator.translateText("Bot Token")}
                  </label>
                  <p className="mt-1 text-xs text-gray-500">
                    {translator.translateText(
                      "Paste the token from @BotFather. OneUptime detects your bot's username automatically.",
                    )}
                  </p>
                  <div className="mt-2 flex flex-col gap-3 sm:flex-row sm:items-start">
                    <div className="min-w-0 flex-1">
                      <Input
                        id="telegram-quick-bot-token"
                        type={InputType.PASSWORD}
                        showPasswordToggle={true}
                        readsLeftToRight={true}
                        disableSpellCheck={true}
                        outerDivClassName="relative rounded-md shadow-sm w-full"
                        placeholder="8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321"
                        value={quickToken}
                        onChange={(value: string) => {
                          setQuickToken(value);
                          if (quickConnectError) {
                            setQuickConnectError("");
                          }
                        }}
                        error={quickConnectError || undefined}
                        dataTestId="telegram-quick-token-input"
                      />
                    </div>
                    <Button
                      title="Connect Bot"
                      buttonStyle={ButtonStyleType.PRIMARY}
                      icon={IconProp.CheckCircle}
                      isLoading={isConnecting}
                      onClick={() => {
                        void handleQuickConnect();
                      }}
                      dataTestId="telegram-connect-button"
                    />
                  </div>
                </form>

                <div className="mt-3 text-xs text-gray-500">
                  <TranslatedSentence
                    template="Offline server or custom setup? {{action}}"
                    slots={{
                      action: (
                        <Button
                          title="Enter bot username manually"
                          buttonStyle={ButtonStyleType.LINK}
                          buttonSize={ButtonSize.Small}
                          className="!px-0 !py-0 align-baseline"
                          onClick={() => {
                            setEditBotError("");
                            setShowEditBotModal(true);
                          }}
                          dataTestId="telegram-manual-entry-button"
                        />
                      ),
                    }}
                  />
                </div>
              </div>
            )}
          </Card>
        </div>

        {/* 2. Send Test Message: compact placeholder until connected; clean inline form once connected. */}
        <div data-testid="telegram-test-card">
          <Card
            title="Send Test Message"
            description={
              isConfigured
                ? "Confirm your bot can deliver alerts to a Telegram chat."
                : "Connect a Telegram bot above before sending a test message."
            }
          >
            {isConfigured ? (
              <div>
                {testSuccess ? (
                  <Alert
                    type={AlertType.SUCCESS}
                    title={<span>{testSuccess}</span>}
                    className="mb-4"
                  />
                ) : null}

                <form
                  onSubmit={(event: React.FormEvent<HTMLFormElement>) => {
                    event.preventDefault();
                    void handleSendTest();
                  }}
                >
                  <label
                    htmlFor="telegram-test-chat-id"
                    className="block text-sm font-medium text-gray-700"
                  >
                    {translator.translateText("Recipient Telegram Chat ID")}
                  </label>
                  <div className="mt-2 flex flex-col gap-3 sm:flex-row sm:items-start">
                    <div className="min-w-0 flex-1">
                      <Input
                        id="telegram-test-chat-id"
                        type={InputType.TEXT}
                        readsLeftToRight={true}
                        disableSpellCheck={true}
                        outerDivClassName="relative rounded-md shadow-sm w-full"
                        placeholder="123456789"
                        value={testChatId}
                        onChange={(value: string) => {
                          setTestChatId(value);
                          if (testError) {
                            setTestError("");
                          }
                        }}
                        error={testError || undefined}
                        dataTestId="telegram-test-chat-id-input"
                      />
                    </div>
                    <Button
                      title="Send Test Message"
                      buttonStyle={ButtonStyleType.PRIMARY}
                      icon={IconProp.PaperAirplane}
                      isLoading={isSendingTest}
                      onClick={() => {
                        void handleSendTest();
                      }}
                      dataTestId="telegram-send-test-button"
                    />
                  </div>
                  <p className="mt-2 text-xs text-gray-500">
                    <TranslatedSentence
                      template="Send any message to {{userInfoBot}} to find your chat ID, and send {{startCommand}} to your bot first so Telegram allows it to message you."
                      slots={{
                        userInfoBot: (
                          <a
                            href="https://t.me/userinfobot"
                            target="_blank"
                            rel="noopener noreferrer"
                            dir="ltr"
                            className="font-medium text-indigo-600 hover:text-indigo-500 underline"
                          >
                            {USER_INFO_BOT_HANDLE}
                          </a>
                        ),
                        startCommand: (
                          <code
                            dir="ltr"
                            className="rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-800"
                          >
                            /start
                          </code>
                        ),
                      }}
                    />
                  </p>
                </form>
              </div>
            ) : undefined}
          </Card>
        </div>

        {/* 3. Concise two-step checklist for project enablement and team member linking. */}
        <div data-testid="telegram-next-steps-card">
          <Card
            title="Enable Telegram for Your Projects"
            description="After connecting your bot, turn Telegram on per project so team members can link their accounts."
            rightElement={
              <Link
                to={TELEGRAM_DOCS_URL}
                openInNewTab={true}
                className="inline-flex items-center gap-1.5 text-sm font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
              >
                <span>{translator.translateText("Full documentation")}</span>
                <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5" />
              </Link>
            }
          >
            <div className="divide-y divide-gray-200">
              <div className="flex items-start gap-3 pb-3.5">
                <span className={STEP_BADGE_CLASS_NAME} aria-hidden="true">
                  {translator.formatNumber(1)}
                </span>
                <div className="min-w-0">
                  <p className="text-sm font-medium text-gray-900">
                    {translator.translateText(
                      "Turn Telegram on in each project",
                    )}
                  </p>
                  <p className="mt-0.5 text-sm text-gray-600">
                    {translator.translateText(
                      "A Project Owner, Billing Admin or someone with Manage Billing turns Telegram on in Project Settings → Notifications → Notification Channels. It starts off in every project, and until it is on nobody in the project can link a Telegram account.",
                    )}
                  </p>
                </div>
              </div>

              <div className="flex items-start gap-3 pt-3.5">
                <span className={STEP_BADGE_CLASS_NAME} aria-hidden="true">
                  {translator.formatNumber(2)}
                </span>
                <div className="min-w-0">
                  <p className="text-sm font-medium text-gray-900">
                    {translator.translateText(
                      "Team members link their accounts",
                    )}
                  </p>
                  <p className="mt-0.5 text-sm text-gray-600">
                    {translator.translateText(
                      "Users open User Settings → Notification Methods → Telegram to scan a QR code or tap Open in Telegram, then pick events under User Settings → Notification Settings.",
                    )}
                  </p>
                </div>
              </div>
            </div>
          </Card>
        </div>

        {/* 4. Optional delivery settings (Polling vs. Webhook) neatly folded under More settings. */}
        <AdvancedPageSection
          dataTestId="telegram-more-settings"
          description="Choose whether OneUptime polls Telegram or receives messages via a public HTTPS webhook."
          items={[
            foldedSectionItem(POLL_SWITCH_CONFIG.title, {
              key: "incoming-messages",
              isSet: isPolling,
              value: isPolling ? "On" : "Off",
              translateValue: true,
            }),
            foldedSectionItem("Webhook Mode", {
              isSet: !isPolling && hasWebhookSecret,
              value: "Configured",
              translateValue: true,
            }),
          ]}
        >
          <Card
            id="incoming-messages"
            title="Incoming Messages"
            description="People link their Telegram account by sending /start to your bot. Choose how OneUptime receives those messages."
          >
            <div>
              <div className="flex items-start justify-between gap-4">
                <div className="min-w-0 flex-1">
                  <Toggle
                    title={POLL_SWITCH_CONFIG.title}
                    description={POLL_SWITCH_CONFIG.description}
                    value={isPolling}
                    disabled={isSavingPolling}
                    onChange={(value: boolean) => {
                      void handleTogglePolling(value);
                    }}
                    dataTestId="telegram-poll-toggle"
                  />
                </div>
                {pollingSaved ? (
                  <span
                    className="flex-shrink-0 text-xs font-medium text-emerald-700"
                    role="status"
                  >
                    {translator.translateText("Saved")}
                  </span>
                ) : null}
              </div>

              {pollingError ? (
                <Alert
                  type={AlertType.DANGER}
                  title={pollingError}
                  className="mt-3"
                />
              ) : null}

              {isPolling ? (
                <p className="mt-3 text-xs text-gray-500">
                  {translator.translateText(
                    "OneUptime fetches new /start messages every few seconds and removes any existing webhook automatically.",
                  )}
                </p>
              ) : (
                <div
                  className="mt-5 space-y-4 border-t border-gray-200 pt-5"
                  data-testid="telegram-webhook-panel"
                >
                  <div>
                    <div className="text-sm font-medium text-gray-900">
                      {translator.translateText("Webhook Endpoint")}
                    </div>
                    <p className="mt-0.5 text-xs text-gray-500">
                      {translator.translateText(
                        "Telegram sends /start verification messages to this HTTPS address. Every other update is ignored.",
                      )}
                    </p>
                    <div className="mt-2 flex items-center gap-2 rounded-lg border border-gray-200 bg-gray-50 px-3 py-2">
                      <code
                        dir="ltr"
                        className="min-w-0 flex-1 break-all font-mono text-xs text-gray-800"
                        data-testid="telegram-webhook-url"
                      >
                        {TELEGRAM_WEBHOOK_URL}
                      </code>
                      <CopyTextButton
                        textToBeCopied={TELEGRAM_WEBHOOK_URL}
                        size="sm"
                        variant="soft"
                      />
                    </div>
                  </div>

                  <div>
                    <div className="text-sm font-medium text-gray-900">
                      {translator.translateText("Webhook Secret Token")}
                    </div>
                    <p className="mt-0.5 text-xs text-gray-500">
                      {translator.translateText(
                        "OneUptime rejects webhook requests whose X-Telegram-Bot-Api-Secret-Token header does not match this secret.",
                      )}
                    </p>
                    <div className="mt-2">
                      {hasWebhookSecret ? (
                        <HiddenText text={webhookSecret} isCopyable={true} />
                      ) : (
                        <span className="text-sm text-gray-500">
                          {t("common.notConfigured")}
                        </span>
                      )}
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center gap-2.5 pt-1">
                    <Button
                      title="Register Webhook"
                      buttonStyle={ButtonStyleType.NORMAL}
                      icon={IconProp.Globe}
                      isLoading={isRegisteringWebhook}
                      disabled={!isConfigured}
                      tooltip={
                        !isConfigured
                          ? "Connect a Telegram bot first."
                          : undefined
                      }
                      onClick={() => {
                        void handleRegisterWebhook(false);
                      }}
                      dataTestId="telegram-register-webhook-button"
                    />
                    {hasWebhookSecret ? (
                      <Button
                        title="Rotate Secret"
                        buttonStyle={ButtonStyleType.OUTLINE}
                        icon={IconProp.Refresh}
                        isLoading={isRotatingSecret}
                        disabled={!isConfigured}
                        onClick={() => {
                          void handleRegisterWebhook(true);
                        }}
                        dataTestId="telegram-rotate-webhook-secret-button"
                      />
                    ) : null}
                    <Button
                      title="Check Status"
                      buttonStyle={ButtonStyleType.OUTLINE}
                      icon={IconProp.CheckCircle}
                      isLoading={isCheckingWebhook}
                      disabled={!isConfigured}
                      tooltip={
                        !isConfigured
                          ? "Connect a Telegram bot first."
                          : undefined
                      }
                      onClick={() => {
                        void handleCheckWebhookStatus();
                      }}
                      dataTestId="telegram-check-webhook-button"
                    />
                    <Button
                      title="Edit Secret"
                      buttonStyle={ButtonStyleType.OUTLINE}
                      icon={IconProp.Edit}
                      onClick={() => {
                        setEditSecretError("");
                        setShowWebhookSecretModal(true);
                      }}
                      dataTestId="telegram-edit-secret-button"
                    />
                  </div>

                  {webhookError ? (
                    <Alert type={AlertType.DANGER} title={webhookError} />
                  ) : null}

                  {webhookStatus ? (
                    <div
                      className="rounded-lg border border-gray-200 bg-gray-50 p-3.5 text-xs"
                      data-testid="telegram-webhook-status"
                    >
                      <div className="flex flex-wrap items-center gap-2">
                        <Pill
                          text={
                            webhookStatus.url ? "Registered" : "Not registered"
                          }
                          tone={
                            webhookStatus.url
                              ? PillTone.Success
                              : PillTone.Warning
                          }
                        />
                        {webhookStatus.url ? (
                          <code
                            dir="ltr"
                            className="break-all font-mono text-gray-800"
                          >
                            {webhookStatus.url}
                          </code>
                        ) : null}
                      </div>
                      <p className="mt-2 text-gray-600">
                        {translator.translateTemplate(
                          "Pending updates: {{count}}",
                          {
                            count: translator.formatNumber(
                              webhookStatus.pendingUpdateCount,
                            ),
                          },
                        )}
                      </p>
                      {webhookStatus.lastErrorMessage ? (
                        <p className="mt-1 text-red-700">
                          {webhookStatus.lastErrorDate
                            ? translator.translateTemplate(
                                "Last Telegram error ({{time}}): {{error}}",
                                {
                                  time: OneUptimeDate.getDateAsLocalFormattedString(
                                    new Date(
                                      webhookStatus.lastErrorDate * 1000,
                                    ),
                                  ),
                                  error: webhookStatus.lastErrorMessage,
                                },
                              )
                            : translator.translateTemplate(
                                "Last Telegram error: {{error}}",
                                {
                                  error: webhookStatus.lastErrorMessage,
                                },
                              )}
                        </p>
                      ) : null}
                    </div>
                  ) : null}

                  <div className="border-t border-gray-200 pt-3">
                    <Button
                      title={
                        showManualCurl
                          ? "Hide manual curl command"
                          : "Show manual curl command"
                      }
                      buttonStyle={ButtonStyleType.LINK}
                      buttonSize={ButtonSize.Small}
                      className="!px-0"
                      icon={
                        showManualCurl
                          ? IconProp.ChevronUp
                          : IconProp.ChevronDown
                      }
                      onClick={() => {
                        setShowManualCurl((prev: boolean): boolean => {
                          return !prev;
                        });
                      }}
                      dataTestId="telegram-toggle-manual-curl"
                    />

                    {showManualCurl ? (
                      <div
                        className="mt-3 rounded-lg border border-gray-200 bg-gray-900 p-3.5"
                        data-testid="telegram-manual-curl-box"
                      >
                        <div className="mb-2 flex items-center justify-between gap-2">
                          <span className="text-xs font-medium text-gray-200">
                            {translator.translateText(
                              "Manual registration command",
                            )}
                          </span>
                          <CopyTextButton
                            textToBeCopied={manualCurlCommand}
                            size="xs"
                            variant="soft"
                          />
                        </div>
                        <pre
                          dir="ltr"
                          className="overflow-x-auto font-mono text-xs text-gray-100"
                        >
                          <code>{manualCurlCommand}</code>
                        </pre>
                      </div>
                    ) : null}
                  </div>
                </div>
              )}
            </div>
          </Card>
        </AdvancedPageSection>
      </>
    );
  };

  return (
    <Page
      title={t("pages.settings.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: t("breadcrumbs.settings"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS] as Route,
          ),
        },
        {
          title: t("breadcrumbs.telegram"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS_TELEGRAM] as Route,
          ),
        },
      ]}
      sideMenu={<DashboardSideMenu />}
    >
      {/* Whether its messages go out, and why not (#12951). */}
      <ServerMessagingChannelStatusCard
        channel={ServerExtendedSendingChannel.Telegram}
        reloadKey={statusReloadKey}
      />

      {renderPageContent()}

      {/* Edit Bot Modal (manual token + username entry or updating an existing bot) */}
      {showEditBotModal ? (
        <Modal
          title={t("pages.settings.telegram.configEditButton")}
          isTitleTranslated={true}
          description="Enter the bot token and username from @BotFather."
          onClose={() => {
            setShowEditBotModal(false);
          }}
          modalWidth={ModalWidth.Normal}
        >
          <BasicForm
            id="edit-telegram-bot-form"
            name="Telegram Bot Settings"
            isLoading={isSavingBot}
            error={editBotError || ""}
            submitButtonText="Save Changes"
            initialValues={{
              telegramBotToken: botToken,
              telegramBotUsername: botUsername,
            }}
            fields={[
              {
                field: {
                  telegramBotToken: true,
                },
                title: "Bot Token",
                fieldType: FormFieldSchemaType.EncryptedText,
                required: true,
                description:
                  "The bot token @BotFather sent you — digits, a colon, then letters and numbers.",
                placeholder: "8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321",
                validation: {
                  minLength: 20,
                  maxLength: 200,
                  noSpaces: true,
                },
                customValidation: validateBotToken,
              },
              {
                field: {
                  telegramBotUsername: true,
                },
                title: "Bot Username",
                fieldType: FormFieldSchemaType.Text,
                required: true,
                description:
                  "Your bot's Telegram username, without the leading @. Telegram usernames end in 'bot'.",
                placeholder: "OneUptimeAlertsBot",
                validation: {
                  minLength: 5,
                  maxLength: 32,
                  noSpaces: true,
                },
                customValidation: validateBotUsername,
              },
            ]}
            onSubmit={async (values: FormValues<GlobalConfig>) => {
              setIsSavingBot(true);
              setEditBotError("");

              try {
                const nextToken: string = String(
                  values.telegramBotToken || "",
                ).trim();
                const nextUsername: string = normalizeTelegramBotUsername(
                  values.telegramBotUsername || "",
                );
                const nextData: JSONObject = {
                  telegramBotToken: nextToken,
                  telegramBotUsername: nextUsername,
                };

                // Default brand-new manual setups to polling if webhook isn't configured yet.
                if (!isConfigured && !hasWebhookSecret) {
                  nextData["telegramPollForUpdates"] = true;
                }

                await ModelAPI.updateById<GlobalConfig>({
                  modelType: GlobalConfig,
                  id: ObjectID.getZeroObjectID(),
                  data: nextData,
                });

                setShowEditBotModal(false);
                await fetchConfig();
                Toast.success(
                  translator.translateText("Telegram bot settings saved.") ||
                    "",
                );
              } catch (err) {
                setEditBotError(API.getFriendlyMessage(err));
              } finally {
                setIsSavingBot(false);
              }
            }}
          />
        </Modal>
      ) : (
        <></>
      )}

      {/* Edit Webhook Secret Modal (inside More settings) */}
      {showWebhookSecretModal ? (
        <Modal
          title="Webhook Secret Token"
          description="Set a custom 32-100 character secret token if you register the Telegram webhook manually."
          onClose={() => {
            setShowWebhookSecretModal(false);
          }}
          modalWidth={ModalWidth.Normal}
        >
          <BasicForm
            id="edit-telegram-webhook-secret-form"
            name="Telegram Webhook Secret Token"
            isLoading={isSavingSecret}
            error={editSecretError || ""}
            submitButtonText="Save Changes"
            initialValues={{
              telegramWebhookSecretToken: webhookSecret,
            }}
            fields={[
              {
                field: {
                  telegramWebhookSecretToken: true,
                },
                title: "Webhook Secret Token",
                fieldType: FormFieldSchemaType.EncryptedText,
                required: false,
                description:
                  "32-100 characters of letters, numbers, underscores, or hyphens. Leave empty to clear.",
                placeholder: translationKey("e.g. a 32+ char random string"),
                validation: {
                  maxLength: 100,
                  noSpaces: true,
                },
                customValidation: validateWebhookSecret,
              },
            ]}
            onSubmit={async (values: FormValues<GlobalConfig>) => {
              setIsSavingSecret(true);
              setEditSecretError("");

              try {
                await ModelAPI.updateById<GlobalConfig>({
                  modelType: GlobalConfig,
                  id: ObjectID.getZeroObjectID(),
                  data: {
                    telegramWebhookSecretToken: String(
                      values.telegramWebhookSecretToken || "",
                    ).trim(),
                  },
                });

                setShowWebhookSecretModal(false);
                await fetchConfig();
                Toast.success(
                  translator.translateText("Webhook secret saved.") || "",
                );
              } catch (err) {
                setEditSecretError(API.getFriendlyMessage(err));
              } finally {
                setIsSavingSecret(false);
              }
            }}
          />
        </Modal>
      ) : (
        <></>
      )}

      {/* Setup Guide Modal (opened on demand via Setup Guide button) */}
      {showSetupGuideModal ? (
        <Modal
          title={t("pages.settings.telegram.setupCardTitle")}
          isTitleTranslated={true}
          description={
            <span>{t("pages.settings.telegram.setupCardDescription")}</span>
          }
          onClose={() => {
            setShowSetupGuideModal(false);
          }}
          modalWidth={ModalWidth.Medium}
          closeButtonText="Close"
          leftFooterElement={docsFooterLink}
          isInitialFocusOnDialog={true}
        >
          <MarkdownViewer
            text={telegramSetupMarkdown}
            readingDirection={getReadingDirection(translator.language)}
          />
        </Modal>
      ) : (
        <></>
      )}
    </Page>
  );
};

export default SettingsTelegram;
