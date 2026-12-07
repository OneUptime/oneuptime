# Telegram Integration

Connect a [Telegram](https://telegram.org) bot to your self-hosted OneUptime server so on-call responders receive alerts, incidents and status updates directly in Telegram. Setup takes about a minute with [@BotFather](https://t.me/BotFather) and works out of the box behind a VPN or firewall, with no inbound port and no `curl` command required.

:::cards
- [Connect your bot](#connect-your-bot): Create a bot with `@BotFather` and connect it in one step.
- [Send a test message](#send-a-test-message): Confirm your bot can deliver to a Telegram chat.
- [Enable Telegram for projects](#enable-telegram-for-projects): Turn Telegram on per project and link responder accounts.
- [Polling vs. webhook](#polling-vs-webhook): How OneUptime receives `/start` verification messages.
- [Troubleshooting](#troubleshooting): Common Telegram errors and how to fix them.
:::

## How it works

```mermaid title="Linking and paging through your Telegram bot"
flowchart TB
    responder["Responder sends<br/>/start code"] --> telegram["Telegram Bot API"]
    telegram -->|"Polling or webhook"| oneuptime["OneUptime"]
    oneuptime -->|"Outbound HTTPS"| alert["Alert in<br/>responder's chat"]
```

Sending alerts always uses outbound HTTPS from OneUptime to `api.telegram.org`. To link a personal Telegram account, each responder sends `/start <code>` to your bot so OneUptime can capture their chat ID. By default, OneUptime polls Telegram for those messages over outbound HTTPS (**Poll Telegram for Messages**), so nothing has to reach your server from the internet.

## Connect your bot

:::steps
### Create a bot in Telegram

Open Telegram, chat with [@BotFather](https://t.me/BotFather), and send `/newbot`. Follow the prompts to pick a display name and a username ending in `bot` (for example, `OneUptimeAlertsBot`). Copy the bot token BotFather returns, such as `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### Paste the token in OneUptime

In the Admin Dashboard, go to **Settings → Telegram**, paste the token into **Bot Token**, and click **Connect Bot**.

OneUptime verifies the token with Telegram, fills in your bot's username automatically, and turns on **Poll Telegram for Messages**.
:::

If your server cannot reach `api.telegram.org` while saving settings, click **Enter bot username manually** under the token field to save **Bot Token** and **Bot Username** directly.

## Send a test message

:::steps
### Start a chat with your bot

Open your bot in Telegram (click the `@username` link at the top of the **Telegram Bot** card) and send `/start`. Telegram only lets a bot message someone after they have started a chat with it.

### Find your chat ID

Send any message to [@userinfobot](https://t.me/userinfobot) in Telegram to see your numeric chat ID.

### Send the test

Enter that chat ID under **Send Test Message** and click **Send Test Message**. Confirm the test notification arrives in Telegram.
:::

## Enable Telegram for projects

:::steps
### Turn Telegram on in each project

Telegram starts off in every new project. A Project Owner, a **Billing Admin** or someone with **Manage Billing** turns **Telegram** on in **Project Settings → Notifications → Notification Channels**. A Project Admin cannot change this switch.

### Responders link their accounts

Team members open **User Settings → Notification Methods → Telegram** and click **Add Telegram Account**. The **Verify Telegram Account** dialog opens straight away so they can scan the QR code, click **Open in Telegram**, or copy the `/start` command into Telegram, then click **I've sent the message — check**.

### Choose events and on-call rules

Verifying the account adds default on-call rules for it immediately. Responders can choose which updates arrive in Telegram under **User Settings → Notification Settings** and adjust their paging ladder under **User Settings → How to Reach Me**.
:::

## Polling vs. webhook

People link their Telegram accounts by sending `/start <code>` to your bot. OneUptime can receive those messages in two ways:

| Mode | Best for | Inbound access needed |
| --- | --- | --- |
| **Poll Telegram for Messages** (default) | Almost every installation, including behind a VPN or firewall | None (outbound HTTPS only) |
| **Webhook** (optional) | Public HTTPS installations that prefer Telegram push delivery | `POST /api/notification/telegram/webhook` over HTTPS |

### Polling (recommended)

**Connect Bot** turns **Poll Telegram for Messages** on automatically. OneUptime fetches new `/start` messages from Telegram every few seconds over outbound HTTPS, with no webhook secret and no inbound firewall rule. If the bot previously had a webhook registered, OneUptime removes it automatically because Telegram delivers a bot's updates to either a webhook or `getUpdates`, never both.

### Webhook (optional)

If your server is reachable over public HTTPS and you prefer Telegram to push `/start` messages directly to OneUptime:

:::steps
### Open More settings

On **Admin Dashboard → Settings → Telegram**, expand **More settings** at the bottom of the page.

### Switch off polling

Turn **Poll Telegram for Messages** off.

### Register the webhook in one click

Click **Register Webhook**. OneUptime generates a strong 43-character secret token, saves it, and calls Telegram's `setWebhook` API for `POST /api/notification/telegram/webhook` automatically.
:::

From the same section you can click **Check Status** to inspect Telegram's live registered URL, pending updates and last delivery error, click **Rotate Secret** to generate a new `X-Telegram-Bot-Api-Secret-Token` secret and update Telegram, or expand **Show manual curl command** if you register the webhook against a custom reverse-proxy URL.

Telegram sends webhook requests from `149.154.160.0/20` and `91.108.4.0/22`, so firewalls can restrict inbound access to those ranges. See [Behind a VPN or Firewall](/docs/self-hosted/behind-a-firewall#telegram).

## Troubleshooting

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram prevents bots from messaging a user until that user starts a chat with the bot. Open your bot in Telegram, send `/start`, and try **Send Test Message** again.
:::

:::details "Telegram did not accept this bot token" or "Unauthorized"
Check that you copied the full token from `@BotFather` (`digits:characters`), with no extra spaces or surrounding text. If the token was revoked in `@BotFather`, click **Edit Bot** and save the current token.
:::

:::details Team members cannot add a Telegram account in a project
Telegram starts off in every project. Ask a Project Owner, a **Billing Admin** or someone with **Manage Billing** to turn **Telegram** on in **Project Settings → Notifications → Notification Channels**.
:::

:::details Account verification stays on "Still waiting"
Expand **More settings** on **Admin Dashboard → Settings → Telegram**. If **Poll Telegram for Messages** is on, verify the server can reach `api.telegram.org` over HTTPS. If you use a webhook, click **Check Status** to confirm Telegram reached your HTTPS endpoint without certificate or firewall errors.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram only delivers webhooks to public HTTPS endpoints with a trusted TLS certificate. Keep **Poll Telegram for Messages** on if your OneUptime server runs on plain HTTP or behind a private network.
:::

## Next steps

:::cards
- [Notification Methods](/docs/notifications/notification-methods): How responders link and verify their Telegram accounts.
- [Behind a VPN or Firewall](/docs/self-hosted/behind-a-firewall#telegram): Keep OneUptime off the public internet while using Telegram alerts.
- [Telegram Workflow Step](/docs/integrations/telegram): Post alert and incident updates to a Telegram group or channel from a workflow.
- [Notification Delivery Metrics](/docs/self-hosted/notification-delivery-metrics): Measure Telegram delivery rates and failures.
:::
