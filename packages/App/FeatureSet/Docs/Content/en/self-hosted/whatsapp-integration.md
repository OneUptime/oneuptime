# WhatsApp Integration

Connect your [Meta WhatsApp Business Platform](https://business.facebook.com/) account to your self-hosted OneUptime server so on-call responders receive alerts, incidents and verification codes over WhatsApp. Sending alerts needs only two credentials — a permanent **Access Token** and your numeric **Phone Number ID** — and works over outbound HTTPS with no inbound port required.

:::cards
- [Connect Meta WhatsApp](#connect-meta-whatsapp): Create a System User token and verify credentials in one step.
- [Approve message templates](#approve-message-templates): Start with the two essential templates and check live approval status.
- [Send a test message](#send-a-test-message): Confirm delivery with `oneuptime_test_notification`.
- [Enable WhatsApp for projects](#enable-whatsapp-for-projects): Turn WhatsApp on per project and let responders verify their numbers.
- [Delivery status webhooks (optional)](#delivery-status-webhooks-optional): Track Delivered, Read and Failed receipts from Meta.
- [Troubleshooting](#troubleshooting): Common Meta WhatsApp errors and how to fix them.
:::

## How it works

```mermaid title="Sending alerts and optional delivery updates via Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"Outbound HTTPS<br/>(template message)"| meta["Meta Graph API"]
    meta --> responder["Responder's WhatsApp"]
    meta -.->|"Optional signed webhook<br/>(Delivered / Read / Failed)"| oneuptime
```

Every outbound alert and verification code is sent over outbound HTTPS from OneUptime to `graph.facebook.com`. Meta requires every business-initiated WhatsApp message to use an approved message template. Delivery status webhooks are optional: without them, alerts still send normally, and adding them lets OneUptime record `Delivered`, `Read` and `Failed` receipts in WhatsApp logs and on-call timelines.

## Connect Meta WhatsApp

:::steps
### Create a System User token in Meta Business Manager

Sign in to [Meta Business Manager](https://business.facebook.com/), open **Business Settings → Accounts → WhatsApp Accounts**, and select the account that owns your approved sender phone number. Under **Business Settings → Users → System Users**, create an **Admin** system user, assign it to that WhatsApp Business Account, and generate a permanent token with `whatsapp_business_messaging` and `whatsapp_business_management` permissions.

### Copy your Access Token and Phone Number ID

Copy the permanent **Access Token** and the numeric **Phone Number ID** for your sender number from Meta WhatsApp Manager. Make sure you copy the numeric **Phone Number ID**, not the formatted phone number itself.

### Connect in the Admin Dashboard

In the Admin Dashboard, open **Settings → WhatsApp**, paste **Access Token** and **Phone Number ID**, and click **Connect WhatsApp**.

OneUptime verifies both credentials live against Meta Graph API before saving them. If your server cannot reach `graph.facebook.com` while saving settings, click **Save credentials without verifying** under **Connect WhatsApp** instead.
:::

## Approve message templates

Meta blocks every WhatsApp template message until a template with the exact name, language (`en`) and variable placeholders is approved in [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/).

Start with these two essential templates:

| Template Name | Category | Used for |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** on **Admin Dashboard → Settings → WhatsApp** |
| `oneuptime_verification_code` | Authentication | 6-digit verification codes when responders add a WhatsApp number |

On **Admin Dashboard → Settings → WhatsApp**, both essential templates appear in the **Message Templates** card with one-click copy buttons for the template name and body. Click **Browse All Templates** to search and copy all required on-call and owner notification templates.

### Check live approval status

Expand **More settings**, click **Edit Meta IDs**, and save your numeric **Business Account ID** (WABA ID) from **Business Settings → Business Info** (or **Business Settings → WhatsApp Accounts → Settings**). Then click **Check Approval Status** in **Message Templates** to inspect Approved, Pending, Missing and Rejected counts straight from Meta Graph API.

## Send a test message

:::steps
### Confirm the test template is approved

Make sure `oneuptime_test_notification` is approved in Meta WhatsApp Manager.

### Send the test

Under **Send Test Message**, enter a recipient phone number in full international E.164 format (for example, `+11234567890`) and click **Send Test Message**. Confirm the message arrives in WhatsApp.
:::

## Enable WhatsApp for projects

:::steps
### Turn WhatsApp on in each project

WhatsApp starts off in every new project. A Project Owner, a **Billing Admin** or someone with **Manage Billing** turns **WhatsApp** on in **Project Settings → Notifications → Notification Channels**. A Project Admin cannot change this switch.

### Responders add and verify their numbers

Team members open **User Settings → Notification Methods → WhatsApp**, click **Add WhatsApp Number**, and enter the 6-digit verification code sent via `oneuptime_verification_code`.

### Choose events and on-call rules

Verifying a number adds default on-call rules for it immediately. Responders can choose which updates arrive on WhatsApp under **User Settings → Notification Settings** and adjust their paging ladder under **User Settings → How to Reach Me**.
:::

## Delivery status webhooks (optional)

Alerts and verification codes work without webhooks. If your server is reachable over public HTTPS and you want Meta to report `Delivered`, `Read` and `Failed` updates back to OneUptime:

:::steps
### Generate a Verify Token and save your App Secret

On **Admin Dashboard → Settings → WhatsApp**, expand **More settings** at the bottom of the page. Click **Generate Verify Token** so OneUptime creates and stores a strong **Webhook Verify Token**. Then open [Meta for Developers](https://developers.facebook.com/apps/), copy your **App Secret** from **Settings → Basic**, and save it via **Edit Webhook Settings**.

### Subscribe in Meta for Developers

In your Meta app, open **WhatsApp → Configuration → Webhooks** and click **Configure**. Paste the **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) and your **Webhook Verify Token**, submit to verify, and subscribe to the `messages` field.
:::

OneUptime checks the `X-Hub-Signature-256` header on every incoming `POST /api/notification/whatsapp/webhook` request using your **App Secret** and rejects unsigned or invalid requests. See [Behind a VPN or Firewall](/docs/self-hosted/behind-a-firewall#whatsapp) for firewall notes.

## Troubleshooting

:::details "Meta rejected this access token" or expired token errors
Temporary tokens from Meta's API Setup page expire after 24 hours. Generate a permanent token for an **Admin** System User in Meta Business Manager with `whatsapp_business_messaging` and `whatsapp_business_management` permissions, then click **Edit Credentials** to update it.
:::

:::details "Template name does not exist in the translation" when sending a test
Create `oneuptime_test_notification` (language `en`) in Meta WhatsApp Manager and wait for Meta to approve it. Save your **Business Account ID** and click **Check Approval Status** to verify Meta reports it as **Approved**.
:::

:::details Team members cannot add a WhatsApp number in a project
WhatsApp starts off in every project. Ask a Project Owner, a **Billing Admin** or someone with **Manage Billing** to turn **WhatsApp** on in **Project Settings → Notifications → Notification Channels**.
:::

:::details Delivery statuses stay on "Sent" instead of "Delivered" or "Read"
Expand **More settings** on **Admin Dashboard → Settings → WhatsApp** and confirm both **Webhook Verify Token** and **App Secret** are set, your server is reachable over public HTTPS at `/api/notification/whatsapp/webhook`, and your Meta app is subscribed to the `messages` webhook field.
:::

## Next steps

:::cards
- [Notification Methods](/docs/notifications/notification-methods): How responders add and verify WhatsApp numbers.
- [Behind a VPN or Firewall](/docs/self-hosted/behind-a-firewall#whatsapp): Keep OneUptime off the public internet while sending WhatsApp alerts.
- [Notification Delivery Metrics](/docs/self-hosted/notification-delivery-metrics): Measure WhatsApp delivery rates and failures.
- [Telegram Integration](/docs/self-hosted/telegram-integration): Connect a Telegram bot alongside WhatsApp.
:::
