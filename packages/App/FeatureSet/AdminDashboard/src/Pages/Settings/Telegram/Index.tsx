import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import DashboardSideMenu from "../SideMenu";
import ServerMessagingChannelStatusCard from "../../../Components/ServerSetup/ServerMessagingChannelStatusCard";
import { ServerExtendedSendingChannel } from "Common/Types/ServerSending/ServerSendingStatus";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import Page from "Common/UI/Components/Page/Page";
import FieldType from "Common/UI/Components/Types/FieldType";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import { translateText, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";
import Card from "Common/UI/Components/Card/Card";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { JSONObject } from "Common/Types/JSON";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import { useTranslation } from "react-i18next";
import { buildTelegramSetupMarkdown } from "./TelegramSetupGuide";
import { getReadingDirection } from "Common/Types/ReadingDirection";

// Telegram bot tokens look like "8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321".
const TELEGRAM_BOT_TOKEN_PATTERN: RegExp = /^\d{6,}:[A-Za-z0-9_-]{30,}$/;
// Telegram usernames are 5-32 chars, letters/digits/underscores, no leading digit.
const TELEGRAM_BOT_USERNAME_PATTERN: RegExp = /^[A-Za-z][A-Za-z0-9_]{4,31}$/;

const validateBotToken: (values: FormValues<GlobalConfig>) => string | null = (
  values: FormValues<GlobalConfig>,
): string | null => {
  const value: string = String(values.telegramBotToken || "").trim();
  if (!value) {
    return translateText("Bot token is required.") as string;
  }
  if (!TELEGRAM_BOT_TOKEN_PATTERN.test(value)) {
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
  const value: string = raw.replace(/^@/, "");
  if (!TELEGRAM_BOT_USERNAME_PATTERN.test(value)) {
    return translateText(
      "Enter the bot's Telegram username without the leading @. It must be 5-32 characters, start with a letter, and contain only letters, digits, and underscores.",
    ) as string;
  }
  return null;
};

/*
 * The guide below the form (TelegramSetupGuide), with the webhook address
 * this installation answers on.
 */
const TELEGRAM_WEBHOOK_URL: string = `${APP_API_URL.toString().replace(/\/$/, "")}/notification/telegram/webhook`;

const SettingsTelegram: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();
  // The guide in the reader's language (#8677).
  const telegramSetupMarkdown: string = buildTelegramSetupMarkdown(
    TELEGRAM_WEBHOOK_URL,
    translator,
  );
  const [isSendingTest, setIsSendingTest] = useState<boolean>(false);
  // Changed after each test message: the status card reads again (#12951).
  const [statusReloadKey, setStatusReloadKey] = useState<number>(0);
  const [testError, setTestError] = useState<string>("");
  const [testSuccess, setTestSuccess] = useState<string>("");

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

      <Card
        title={t("pages.settings.telegram.setupCardTitle")}
        description={t("pages.settings.telegram.setupCardDescription")}
      >
        <MarkdownViewer
          text={telegramSetupMarkdown}
          readingDirection={getReadingDirection(translator.language)}
        />
      </Card>

      <CardModelDetail
        name="Telegram Bot Settings"
        cardProps={{
          title: t("pages.settings.telegram.configCardTitle"),
          description: t("pages.settings.telegram.configCardDescription"),
        }}
        isEditable={true}
        editButtonText={t("pages.settings.telegram.configEditButton")}
        // Titled like the button that opens it, not "Edit Global Config".
        editModalTitle={t("pages.settings.telegram.configEditButton")}
        formFields={[
          {
            field: {
              telegramBotToken: true,
            },
            title: "Bot Token",
            fieldType: FormFieldSchemaType.EncryptedText,
            required: true,
            description:
              "The bot token @BotFather sent you — starts with digits, then a colon, then ~35 letters/digits. Not a URL, not a curl command.",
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
          {
            field: {
              telegramPollForUpdates: true,
            },
            title: "Poll Telegram for Messages",
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            description:
              "Turn on if Telegram can't reach this server (a VPN or firewall). OneUptime then fetches the bot's messages over outbound HTTPS, with no webhook.",
          },
          {
            field: {
              telegramWebhookSecretToken: true,
            },
            title: "Webhook Secret Token",
            fieldType: FormFieldSchemaType.EncryptedText,
            required: false,
            description:
              "Any strong random string. OneUptime rejects webhook calls whose X-Telegram-Bot-Api-Secret-Token header does not match this value.",
            placeholder: "e.g. a 32+ char random string",
            validation: {
              minLength: 32,
              maxLength: 100,
              noSpaces: true,
            },
            // Only the webhook uses it: a polling server is never called.
            showIf: (values: FormValues<GlobalConfig>): boolean => {
              return !values.telegramPollForUpdates;
            },
          },
        ]}
        modelDetailProps={{
          modelType: GlobalConfig,
          id: "model-detail-global-config-telegram",
          fields: [
            {
              field: {
                telegramBotToken: true,
              },
              title: "Bot Token",
              fieldType: FieldType.HiddenText,
              placeholder: t("common.notConfigured"),
              isPlaceholderTranslated: true,
            },
            {
              field: {
                telegramBotUsername: true,
              },
              title: "Bot Username",
              fieldType: FieldType.Text,
              placeholder: t("common.notConfigured"),
              isPlaceholderTranslated: true,
            },
            {
              field: {
                telegramPollForUpdates: true,
              },
              title: "Poll Telegram for Messages",
              fieldType: FieldType.Boolean,
              placeholder: t("common.notEnabled"),
              isPlaceholderTranslated: true,
            },
            {
              field: {
                telegramWebhookSecretToken: true,
              },
              title: "Webhook Secret Token",
              fieldType: FieldType.HiddenText,
              placeholder: t("common.notConfigured"),
              isPlaceholderTranslated: true,
              showIf: (item: GlobalConfig): boolean => {
                return !item.telegramPollForUpdates;
              },
            },
          ],
          modelId: ObjectID.getZeroObjectID(),
        }}
      />

      <Card
        title={t("pages.settings.telegram.testCardTitle")}
        description={t("pages.settings.telegram.testCardDescription")}
      >
        {testSuccess ? (
          <Alert
            type={AlertType.SUCCESS}
            title={testSuccess}
            className="mb-4"
          />
        ) : (
          <></>
        )}

        <BasicForm
          id="send-test-telegram-form"
          name="Send Test Telegram Message"
          isLoading={isSendingTest}
          error={testError || ""}
          submitButtonText={t("pages.settings.telegram.testSubmitButton")}
          maxPrimaryButtonWidth={true}
          initialValues={{
            toChatId: "",
          }}
          fields={[
            {
              field: {
                toChatId: true,
              },
              title: "Recipient Telegram Chat ID",
              description:
                "The numeric chat ID of the recipient. A user can get their own chat ID by sending any message to @userinfobot on Telegram.",
              placeholder: "123456789",
              required: true,
              fieldType: FormFieldSchemaType.Text,
              disableSpellCheck: true,
            },
          ]}
          onSubmit={async (
            values: JSONObject,
            onSubmitSuccessful?: () => void,
          ) => {
            const toChatId: string = String(values["toChatId"] || "").trim();

            if (!toChatId) {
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
                    toChatId,
                  },
                });

              if (response instanceof HTTPErrorResponse) {
                throw response;
              }

              if (response.isFailure()) {
                throw new Error(t("pages.settings.telegram.testFailure"));
              }

              setTestSuccess(t("pages.settings.telegram.testSuccess"));

              if (onSubmitSuccessful) {
                onSubmitSuccessful();
              }
            } catch (err) {
              setTestError(API.getFriendlyMessage(err));
            } finally {
              setIsSendingTest(false);
              setStatusReloadKey((key: number): number => {
                return key + 1;
              });
            }
          }}
        />
      </Card>
    </Page>
  );
};

export default SettingsTelegram;
