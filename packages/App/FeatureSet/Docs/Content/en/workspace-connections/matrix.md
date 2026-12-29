# Matrix

Connect OneUptime to any Matrix homeserver (Synapse, Dendrite, Conduit) and sovereign Matrix ecosystems such as Element, Tchap, and BwMessenger. Post incidents, alerts, episodes, scheduled maintenance, monitors, SLOs, and on-call updates to Matrix rooms, automatically create private incident war rooms, invite responders, and act on incidents directly from Matrix with bot commands or reactions.

:::cards
- [Connect Matrix](#connect-matrix): Create a bot user on your homeserver and connect the project.
- [Connect your own account](#connect-your-own-matrix-account): Link your Matrix user ID to run bot commands as yourself.
- [Notification rules](#notification-rules): Post to existing rooms or create a dedicated room per incident.
- [Bot commands and Appservice](#bot-commands-and-appservice): Configure Synapse or Dendrite for `!ack`, `!resolve`, `!note`, and emoji reactions.
- [Network, internal CA and E2EE](#network-internal-ca-and-e2ee): Self-hosted networking, custom CA trust, and room encryption guidance.
:::

## How it works

```mermaid title="From an event in OneUptime to a Matrix room"
flowchart TB
    event["An incident, alert or event<br/>is created or changes"] --> rules{"Notification rules<br/>whose conditions match"}
    rules -->|"Create a room<br/>for each one"| own["A private incident room<br/>with responders invited"]
    rules -->|"Post to existing rooms"| existing["Your existing Matrix rooms"]
    own --> message["Formatted message via<br/>/_matrix/client/v3"]
    existing --> message
    message -->|"Responder replies !ack,<br/>!resolve, !note or reacts"| change["Appservice pushes event<br/>to OneUptime as that user"]
```

Two connections make this work:

- **The project's connection**, configured once: a dedicated Matrix bot user (for example `@oneuptime-bot:matrix.internal.gov`) with its access token stored encrypted at rest on the OneUptime server. It posts messages, creates war rooms, and invites responders via the standard Matrix Client-Server API (`/_matrix/client/v3`).
- **Each person's own connection**: each responder links their Matrix user ID (`@alice:matrix.internal.gov`) via a single-use direct-message verification link. Inbound commands and reactions run with that responder's own project permissions in OneUptime.

## Before you begin

- **A role that may connect the project:** **Project Owner**, **Project Admin**, or **Project Member**. Disconnecting needs **Project Owner** or **Project Admin**.
- **A Matrix homeserver** (Synapse, Dendrite, Conduit, or a managed Element, Tchap, or BwMessenger server) where you can create a dedicated bot account and obtain its access token.
- **Unencrypted incident rooms** (recommended for bot-driven incident rooms) or a local encryption proxy such as Pantalaimon if your homeserver policy mandates E2EE on every room.

OneUptime talks directly to your Matrix homeserver with zero external cloud relays or third-party dependencies.

## Connect Matrix

:::steps
### Create a dedicated bot account on your homeserver

Register a dedicated bot user on your Matrix homeserver (for example `@oneuptime-bot:matrix.internal.gov`) and issue a long-lived access token for it. Do not reuse a personal human account.

### Invite the bot to existing rooms

Invite the bot user to every existing Matrix room that OneUptime should post to. For rooms that OneUptime creates automatically per incident or alert, the bot is already the room creator and stays in the room.

### Test and connect in OneUptime

Open **Project Settings** > **Workspace** > **Matrix**. Click **Test connection** to verify your homeserver URL (such as `https://matrix.internal.gov`) and bot access token against `/_matrix/client/v3/account/whoami` without saving. Then click **Connect Matrix**, enter the homeserver URL and bot access token, and optionally expand **More fields** to set:

- **Default room visibility**: **Private (invite-only)** (default) or **Public** for auto-created incident rooms.
- **Web client URL**: your Element, Tchap, or BwMessenger web URL (such as `https://element.internal.gov`) so **Open in Matrix** buttons open rooms in your own client instead of `matrix.to`.
- **Appservice HS token**: the `hs_token` from your Matrix Appservice registration if you want inbound bot commands and emoji reactions.

Until a workspace is connected, the **Workspace** section of the Incidents, Alerts, Scheduled Maintenance, Monitors and On-Call menus holds **Connect a workspace**, which leads here too.

### Add a notification rule

Go to **Incidents** > **Workspace** > **Matrix** (or Alerts, Monitors, On-Call, Scheduled Maintenance, Security Events, or SLOs) and create a rule. The **Workspace** section lists only the chat workspaces your project has connected, so **Matrix** appears there once it is connected. See [Notification rules](#notification-rules).
:::

The bot access token and Appservice `hs_token` are stored encrypted on the OneUptime server only and are never returned to the browser.

## Connect your own Matrix account

To run bot commands (`!ack`, `!resolve`, `!note`) as yourself and let OneUptime invite you to auto-created incident rooms, link your Matrix user ID:

:::steps
### Request a verification link

Open **User Settings** > **Workspace** > **Matrix**, click **Connect your Matrix account**, and enter your full Matrix user ID (for example `@alice:matrix.internal.gov`).

### Open the link from your Matrix direct messages

OneUptime invites you to a direct-message room and sends a verification link there, each link in a new room. Open that link in the same browser within 15 minutes.
:::

Each verification link is single-use, bound to the browser session that requested it, and expires after 15 minutes. Nobody can link another person's Matrix account without controlling both the OneUptime session and the Matrix account.

## Notification rules

Matrix notification rules work across all seven products under **Workspace** > **Matrix**: **Incidents** (including Incident Episodes and Summaries), **Alerts** (including Alert Episodes and Summaries), **Scheduled Maintenance**, **Monitors**, **On-Call**, **Security Events**, and **SLOs**. See [Notification rules](/docs/workspace-connections/slack#notification-rules) for full condition and rule details.

- **Existing rooms**: enter room names, room aliases (`#ops:matrix.internal.gov`), or canonical room IDs (`!roomid:matrix.internal.gov`) separated by commas.
- **Auto-created incident rooms**: OneUptime creates a Matrix room per incident, alert, episode, or maintenance event using the project's default room visibility (private invite-only by default), invites responders who have linked their Matrix accounts, and adds an **Open in Matrix** button plus a **Matrix Room** members card on the record's page.
- **Room topics**: a room OneUptime creates for an incident, alert, episode or maintenance event says in its topic where the record stands, and changes as it does, as a Slack channel's topic does: see [Channel topics](/docs/workspace-connections/slack#channel-topics). To leave the topic to people, turn off **Keep the channel topic up to date** under **More fields** in the rule's **Destination** step.
- **Long descriptions**: the message that announces a record carries its description in full. To keep long ones out of a room, pick **First lines** or **No description** under **Description in Messages** in the rule: see [Descriptions in messages](/docs/workspace-connections/slack#descriptions-in-messages).
- **Formatted messages**: OneUptime posts every update with both plain-text `body` and sanitized `org.matrix.custom.html` `formatted_body`, neutralizing `@room` in quoted incident titles or descriptions so untrusted text never notifies an entire room.

## Bot commands and Appservice

To let responders acknowledge, resolve, or comment on incidents directly from Matrix rooms, register OneUptime as a Matrix Application Service (Appservice) on Synapse or Dendrite.

### Supported commands and reactions

In any Matrix room created by or linked to an Incident, Alert, Incident Episode, or Alert Episode:

| Action in Matrix | What OneUptime does |
| --- | --- |
| `!ack` or `!acknowledge` | Acknowledges the linked incident, alert, or episode as the sender. |
| `!resolve` | Resolves the linked incident, alert, or episode as the sender. |
| `!note <message>` | Adds a private internal note to the linked incident, alert, or episode. |
| `!help` | Posts the list of supported commands in the room. |
| React with 👀 or 👍 | Acknowledges the linked incident, alert, or episode. |
| React with ✅ | Resolves the linked incident, alert, or episode. |

### Synapse Appservice registration

Generate a random `as_token` and `hs_token`, save the registration file on your Synapse host, and enter the same `hs_token` under **More fields** in **Project Settings** > **Workspace** > **Matrix**:

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

Reference the file in Synapse's `homeserver.yaml` under `app_service_config_files` and reload Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime verifies the Appservice `hs_token` on every `PUT /_matrix/app/v1/transactions/:txnId` request using constant-time comparison, deduplicates transaction IDs, ignores events sent by the bot itself to prevent loops, and enforces the sender's linked OneUptime project permissions before changing any incident or alert.

## Network, internal CA and E2EE

- **Private networks and air-gapped deployments**: OneUptime connects directly to your Matrix homeserver over HTTPS. On self-hosted installations targeting RFC 1918 / internal homeservers, set `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` or add your homeserver host to `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **Internal Enterprise PKI / custom CA**: If your Matrix homeserver uses certificates issued by an internal Certificate Authority, configure `ssl.trustedCaBundle` in Helm or `NODE_EXTRA_CA_CERTS` in Docker Compose. OneUptime's outbound Matrix client automatically trusts your configured CA bundle. See [Air-Gapped Installation](/docs/installation/air-gapped).
- **End-to-End Encryption (E2EE)**: Matrix's standard Client-Server API posts plaintext `m.room.message` events. For incident rooms, disable room encryption on the incident rooms created for OneUptime so the bot can read and post natively without device key management. If your security policy requires E2EE on every room (for example in strict Tchap or BwMessenger spaces), place [Pantalaimon](https://github.com/matrix-org/pantalaimon) as an E2EE-aware reverse proxy between OneUptime and your homeserver and point OneUptime's **Homeserver URL** at Pantalaimon.

## Troubleshooting

| What you see | What to do |
| --- | --- |
| **Test connection** fails with `401` / `M_UNKNOWN_TOKEN` | Regenerate the bot's access token on your homeserver and reconnect under **Project Settings** > **Workspace** > **Matrix**. |
| Posts fail with `403` / `M_FORBIDDEN` | Invite the bot user into the target Matrix room, or check the room's power levels so the bot is permitted to send `m.room.message` events and invite users. |
| TLS certificate error on internal homeserver | Add your internal CA certificate to `ssl.trustedCaBundle` (Helm) or `NODE_EXTRA_CA_CERTS` (Docker Compose) and restart OneUptime. |
| Bot commands (`!ack`, `!resolve`, `!note`) do not respond | Verify the Appservice `url` and `hs_token` match **Project Settings** > **Workspace** > **Matrix**, ensure Synapse can reach OneUptime over HTTPS, and confirm the responder linked their Matrix user ID under **User Settings** > **Workspace** > **Matrix**. |
| Messages show as unable to decrypt | Incident rooms posted to directly by the bot must be unencrypted, or traffic must pass through an E2EE daemon such as Pantalaimon. |

## Next steps

:::cards
- [Slack](/docs/workspace-connections/slack): Full guide to workspace notification rule conditions and summaries.
- [Mattermost](/docs/workspace-connections/mattermost): Self-hosted chat integration reference.
- [Air-Gapped Installation](/docs/installation/air-gapped): Running OneUptime offline with internal PKI and private registries.
:::
