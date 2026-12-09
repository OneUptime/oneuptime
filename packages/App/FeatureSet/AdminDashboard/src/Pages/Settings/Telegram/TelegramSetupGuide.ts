import { translationKey } from "Common/Types/Translator";
import {
  getGlobalTranslator,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * The setup guide opened from Admin Dashboard > Settings > Telegram (via the
 * "Setup Guide" button in the Telegram Bot card header).
 *
 * Kept concise and aligned with the redesigned 60-second setup flow:
 * 1. Create a bot with @BotFather and paste its token into Bot Token -> Connect Bot.
 *    OneUptime verifies the token via Telegram getMe, detects the bot username,
 *    and turns on Poll Telegram for Messages automatically.
 * 2. Start a chat with the bot (/start), grab your Chat ID from @userinfobot,
 *    and send a test message.
 * 3. Turn Telegram on in each project (Project Owner, Billing Admin, or
 *    Manage Billing — NOT Project Admin — in Project Settings > Notifications >
 *    Notification Channels) before team members link accounts.
 * 4. Optional: switch to Webhook under More settings with one-click registration.
 */

export const TELEGRAM_PROJECT_SWITCH_STEP: string = translationKey(
  "In each project that should use Telegram, a Project Owner, a **Billing Admin** or someone with **Manage Billing** turns **Telegram** on in **Project Settings → Notifications → Notification Channels**. It starts off in every project, and until it is on nobody in the project can link a Telegram account.",
);

export const buildTelegramSetupMarkdown: (
  webhookUrl: string,
  translator?: Translator,
) => string = (
  webhookUrl: string,
  translator: Translator = getGlobalTranslator(),
): string => {
  // A sentence of the guide in the reader's language, its markdown kept.
  const t: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  return [
    t("### 1. Create a bot and connect it"),
    t("1. Open Telegram and chat with [@BotFather](https://t.me/BotFather)."),
    t(
      "2. Send `/newbot` and follow the prompts to pick a name and a username ending in `bot` (for example, `OneUptimeAlertsBot`).",
    ),
    t(
      "3. Copy the bot token (it looks like `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`), paste it into **Bot Token** on this page, and click **Connect Bot**.",
    ),
    t(
      "OneUptime verifies the token with Telegram, fills in your bot's username automatically, and turns on **Poll Telegram for Messages**.",
    ),
    "",
    t("### 2. Send a test message"),
    t(
      "1. Open your new bot in Telegram and send `/start` so Telegram allows the bot to message you.",
    ),
    t(
      "2. Send any message to [@userinfobot](https://t.me/userinfobot) to get your numeric chat ID.",
    ),
    t(
      "3. Enter that chat ID in **Send Test Message** on this page and click **Send Test Message**.",
    ),
    "",
    t("### 3. Enable Telegram in projects"),
    `1. ${t(TELEGRAM_PROJECT_SWITCH_STEP)}`,
    t(
      "2. Ask users to open **User Settings → Notification Methods → Telegram** in the OneUptime dashboard. They can scan the QR code or click **Open in Telegram** to send `/start <code>` to your bot and verify their account.",
    ),
    t(
      "3. Once verified, users can toggle Telegram in **User Settings → Notification Settings** and include Telegram in any on-call notification rule.",
    ),
    "",
    t("### 4. How Telegram reaches OneUptime"),
    t(
      "People link their Telegram account by sending `/start <code>` to your bot, so OneUptime has to receive those messages.",
    ),
    "",
    t("#### Poll Telegram for Messages (recommended)"),
    t(
      "Leave **Poll Telegram for Messages** on. OneUptime fetches the bot's messages from Telegram every few seconds over outbound HTTPS: nothing has to reach this server, so it works behind a VPN or firewall with no webhook secret and no command. If the bot had a webhook, OneUptime removes it automatically.",
    ),
    "",
    t("#### Webhook (optional)"),
    t(
      "If this server is reachable over public HTTPS and you prefer Telegram to push `/start` updates directly, expand **More settings**, turn **Poll Telegram for Messages** off, and click **Register Webhook**. OneUptime generates a strong webhook secret and registers the webhook automatically.",
    ),
    "",
    t("### Webhook endpoint"),
    `- \`${webhookUrl}\``,
    "",
    t(
      "This endpoint only reacts to `/start <code>` messages from users. Every other update is ignored. While **Poll Telegram for Messages** is on, Telegram does not call it.",
    ),
  ].join("\n");
};
