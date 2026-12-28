# Workflow Components

Components are the blocks you add after the trigger. Each one does one job — sends a message, calls an API, checks a condition, changes a OneUptime record — and then takes one of its outputs to the blocks connected to it. This page is the catalog: what each block needs, what it returns and when it takes each output.

You rarely need it open while you build. Every block's settings end with **How to use**: what the block does, the steps to set it up, an example built from your own workflow, and the mistakes people commonly make. For adding and connecting blocks, see [Authoring a Workflow](/docs/workflows/authoring).

:::cards
- [Send a message](#slack): Slack, Microsoft Teams, Discord, Telegram, IRC, Mattermost and email.
- [Call an API](#api): Send a request to any HTTP API and read the answer.
- [Add logic](#conditions): Branch on a value, reshape data, wait or log.
- [Work with OneUptime records](#oneuptime-data-components): Find, create, update and delete monitors, incidents and more.
:::

## Which component should I use?

| To…                                                   | Use                                                               |
| ----------------------------------------------------- | ----------------------------------------------------------------- |
| Post to a chat tool                                   | [Slack](#slack), [Microsoft Teams](#microsoft-teams), [Discord](#discord), [Telegram](#telegram), [IRC](#irc) or [Mattermost](#mattermost) |
| Send an email through your own mail server            | [Email](#email)                                                   |
| Page a person, a team or whoever is on call           | [Paging](#paging)                                                 |
| Call any other API, or your own service               | [API](#api)                                                       |
| Summarize, classify or draft text                     | [Generate Text with AI](#generate-text-with-ai)                   |
| Take one path or another depending on a value         | [Conditions](#conditions)                                         |
| Take one of several paths depending on a value        | [Switch / Case](#switch-case)                                     |
| Go on only when a few lines of JavaScript say so      | [Check With JavaScript](#check-with-javascript)                   |
| Reshape data between two blocks                       | [JSON](#json) or [Custom Code](#custom-code)                      |
| Wait before the next block                            | [Sleep](#sleep)                                                   |
| Start another workflow                                | [Execute Workflow](#execute-workflow)                             |
| Attach the images a record's Markdown shows to an email | [Get Files From Markdown](#get-files-from-markdown)             |
| Attach a note's attachments, or a record's file custom fields, to an email | [Get Attachments From Record](#get-attachments-from-record) |
| Read or change incidents, monitors and other records  | [OneUptime data components](#oneuptime-data-components)          |
| Open, acknowledge and resolve incidents or alerts for another tool's problems | [Incidents and alerts from other tools](#incidents-and-alerts-from-other-tools) |
| Acknowledge or close a Zabbix problem                 | [Zabbix](#zabbix)                                                 |
| Ask a person to approve a fix to an OpenStack cloud   | [Propose an OpenStack fix](#propose-an-openstack-fix)             |

A dedicated block beats a generic one: the Slack block knows Slack's limits, and a record block knows the record's fields, so you get clearer errors and logs than from an **API** block doing the same job.

## How every block works

A block runs when the block before it takes the output connected to it. It reads its settings, does its job, and then takes one of its outputs. Only the blocks connected to that output run next.

```mermaid title="A block takes one of its outputs"
flowchart TB
    trigger["On Create Incident"] -->|"Success"| post["API Post (JSON)"]
    post -->|"Success: a 2xx answer"| slack["Send Message to Slack"]
    post -->|"Error: no answer, or not 2xx"| log["Log"]
```

- **Settings** are what you fill in. Settings marked **(Optional)** can be left empty. Less-used settings are folded under **More fields**.
- **Outputs** are the dots on the bottom edge. Most blocks have **Success** and **Error**; [Conditions](#conditions) has **Yes** and **No**, and [Switch / Case](#switch-case) has one for each of its cases, and **Default**.
- **Returns** are the values a block hands to later blocks, such as an API's **Response Body**. A later block reads one with `{{local.components.<block ID>.returnValues.<value ID>}}`; the **{ }** button in a setting inserts it for you. See [Variables](/docs/workflows/variables#component-outputs-data-from-earlier-blocks).

A block that takes **Error** hands the failure to the blocks connected to **Error**, and the run carries on there. With nothing connected to **Error**, the run fails: whatever else it was doing still runs, then it ends with the status **Error**, and the block's entry in the run's **Steps** says why. A required setting left empty, or a setting that can never work, stops the run with an error instead.

## API

Make an HTTP request to any URL. There is one block per method: **API Get (JSON)**, **API Post (JSON)**, **API Put (JSON)**, **API Patch (JSON)** and **API Delete (JSON)**.

| Setting             | What it does                                                                                                                         |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| **URL**             | The address to call, `http` or `https`.                                                                                              |
| **Request Body**    | The JSON to send. Usually only `POST`, `PUT` and `PATCH` requests need one.                                                         |
| **Request Headers** | Headers to send, such as an API key. Under **More fields**. Their values are hidden in the run's log.                                |
| **Allow self-signed certificates** | Under **More fields**, off by default. If on, the block takes whatever certificate the server shows, so a self-signed one works, but it checks neither the host name nor the dates, and anyone on the network path could read the request, its headers included, and change the answer. |
| **CA certificate** | Under **More fields**, while **Allow self-signed certificates** is off. The certificate, in PEM, of the CA that signed the server's certificate, or the server's own when it is self-signed. The block then trusts only that certificate, and still checks the host name and the dates. |
| **Retry Attempts** | Under **More fields**, optional. Number of retries if the request fails with a transient error (0 to 5). Defaults to 0. |
| **Retry Delay (ms)** | Under **More fields**, optional. Initial delay in milliseconds before the first retry (doubles on each attempt). Defaults to 1000. |

| Output      | When                                                                                     |
| ----------- | ---------------------------------------------------------------------------------------- |
| **Success** | The server answered with a 2xx status.                                                   |
| **Error**   | The request failed: the server could not be reached, or it answered with any other status. |

Either way, the block returns **Response Status**, **Response Headers** and **Response Body**, plus **Error** with the reason when it failed. Read one field of a JSON response by adding its name to the reference, as in `{{local.components.api-get-1.returnValues.response-body.id}}`.

A block reads at most 10 MB of an answer. A larger answer is not read: the block takes **Error**, with the reason.

Redirects are not followed, so point the block at the address that answers. Requests go out from OneUptime: a URL that resolves to a private network address is refused unless a self-hosted administrator allows it, and the run stops with the reason. See [Outbound network access](/docs/workflows/configuration#outbound-network-access).

A server whose certificate it signed itself, or one your own CA signed, is refused until the block trusts it: the block takes **Error**, nothing is sent, and **Error** says what to change. Paste the certificate that signed it in **CA certificate**: the CA's, or the server's own when it is self-signed. The block then checks the server's certificate against it, the host name and the dates included, so a server that only pretends to be yours is still refused. Turn on **Allow self-signed certificates** only when you cannot paste one. Either applies to this block's request alone, never to another block, another request of OneUptime or the connection to an outbound proxy. A server with such a certificate is usually on your own network, which the block reaches only when a self-hosted administrator allows private network addresses, as above.

**API Get By ID (JSON)** reads one item by an ID that came from somewhere else, such as the issue key a webhook sent. Put `{id}` in its **URL** where the ID goes, as in `https://your-domain.atlassian.net/rest/api/3/issue/{id}`, and the ID in **ID**. The block puts the ID in only when it is a plain ID, at most 200 letters, digits, dashes and underscores, and percent-encodes it all the same: anything else, such as `x/../users`, takes **Error** before any request is sent, so text from outside cannot point the request somewhere else. Otherwise it works as **API Get (JSON)** does, and returns the same values.

## AI

### Generate Text with AI

Generate one text response from a prompt and optional JSON context. The block uses the project's default LLM provider, or the installation's global provider when the project has none. Providers are configured centrally under **Project Settings → AI → LLM Providers**; their keys and endpoints are never settings of the block.

| Setting                   | What it does                                                                                                                                                      |
| ------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **System Instructions**   | Optional guidance for the model's role, tone and constraints.                                                                                                    |
| **Prompt**                | The task. It's sent exactly as you type it, so Markdown is fine, and it can include variables and values from earlier blocks.                                    |
| **Context**               | Optional JSON you deliberately send along. It is appended after an explicit end-of-message marker and treated as untrusted data.                                 |
| **Temperature**           | Under **More fields**. Variation from `0` to `1`; the default is `0.2`, for predictable automation. Current Claude models, Opus 4.7 and later and every Claude 5 model, choose their own sampling: OneUptime leaves **Temperature** out of their requests, so it has no effect on them. |
| **Maximum Output Tokens** | Under **More fields**. From `1` to `4096`; the default is `1024`.                                                                                                |
| **Use Observability Tools** | Under **More fields**. Off by default. When turned on, the model can run bounded read-only queries against this project's logs, metrics, traces, exceptions, incidents, SLOs and recent changes. |
| **Maximum Steps**         | Under **More fields** when **Use Observability Tools** is on. From `1` to `15`; the default is `5`.                                                              |
| **Output JSON Schema**    | Under **More fields**. Optional JSON Schema. When set, the response is parsed and validated against the schema and returned in **Structured Output**.            |

The combined System Instructions, Prompt, and serialized Context are limited to 50,000 characters. An image embedded in them as base64, such as a synthetic monitor's screenshot in an incident's description, is replaced by a short note like `[image omitted: PNG, 340 KB]` before they are measured, because the model reads text, not images. The run's log says what was left out. The provider request has a 60-second maximum duration and is attempted once. At most three workflow AI requests can run concurrently per project.

It returns **Response** (the generated text), **Structured Output** (validated JSON when **Output JSON Schema** is set), **Provider** and **Model** (what answered), **Total Tokens** and **Completion Tokens** (the usage the provider reported), **Tool Calls** and **Steps Used** (read-only tool usage and model turns), **LLM Log ID** (the call's entry in the AI logs) and **Error**.

Connect **Success** to the blocks that use the response, and **Error** to a fallback: validation, access, provider, budget, billing and timeout failures all take it. By default the block sends no tools; when **Use Observability Tools** is on, only read-only OneUptime queries are available, so the model cannot change data or call external APIs on its own.

> [!WARNING]
> Model output is untrusted text. Review it before it reaches customers, and never let free-form AI text alone decide a destructive action. See [AI components](/docs/workflows/configuration#ai-components) for what is sent to the provider, what is logged and what it costs.

## Slack

Post a message to a Slack channel, through your project's Slack connection or an incoming webhook.

| Setting                        | What it does                                                                                                                                                                                                 |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Connected Slack Channel** | Optional. A channel from your connected Slack workspace, or a channel name or ID. Leave blank to use a Slack Incoming Webhook URL below. |
| **Slack Incoming Webhook URL** | The webhook of the channel to post to. It must start with `https://hooks.slack.com/services/`. Slack's guide to [creating one](https://api.slack.com/messaging/webhooks) takes a couple of minutes.            |
| **Message Text**               | The text to send. It's sent exactly as you type it, so use Slack's own formatting: `*bold*`, `_italic_`, `~strikethrough~` and `<https://example.com|a link>`. A text longer than one Slack section (3,000 characters) goes as several; past ten sections it is cut and ends with "… (truncated — see OneUptime for the full text)". |
| **Retry Attempts** | Under **More fields**, optional. Number of retries if the request fails with a transient error (0 to 5). Defaults to 0. |
| **Retry Delay (ms)** | Under **More fields**, optional. Initial delay in milliseconds before the first retry (doubles on each attempt). Defaults to 1000. |

**Success** fires when Slack took the message and **Error** when it refused it, with Slack's reason in **Error**. With a **Connected Slack Channel**, the block posts through your project's Slack connection; without one, through the webhook in its settings.

## Microsoft Teams

Post a message to a Microsoft Teams channel. The block is called **Send Message to Teams**.

| Setting                        | What it does                                                                                                                                                                                                                                 |
| ------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Connected Teams Team** | Optional. A team from your connected Microsoft Teams workspace, or a team ID, used with a connected Teams channel. |
| **Connected Teams Channel** | Optional. A channel from your connected Microsoft Teams workspace, or a channel name or ID. Leave blank to use a Teams Incoming Webhook URL below. |
| **Teams Incoming Webhook URL** | The channel webhook to post to, an `https` URL on `office.com`, `office365.com`, `logic.azure.com`, `logic.azure.us`, `environment.api.gov.powerplatform.microsoft.us`, `environment.api.high.powerplatform.microsoft.us`, `environment.api.appsplatform.us` or `environment.api.powerplatform.com`. Microsoft's guide shows how to [create one with Teams Workflows](https://support.microsoft.com/en-us/teams/apps-service/create-incoming-webhooks-with-workflows-for-microsoft-teams). |
| **Message Text**               | The text to send. A message bigger than an incoming webhook takes (about 12,000 characters, measured as it is sent) is cut and ends with "… (truncated — see OneUptime for the full text)".                                                  |
| **Retry Attempts** | Under **More fields**, optional. Number of retries if the request fails with a transient error (0 to 5). Defaults to 0. |
| **Retry Delay (ms)** | Under **More fields**, optional. Initial delay in milliseconds before the first retry (doubles on each attempt). Defaults to 1000. |

## Discord

Post a message to a Discord channel through an incoming webhook.

| Setting                          | What it does                                                                                                                                       |
| -------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Discord Incoming Webhook URL** | The channel's webhook, an `https` URL on `discord.com` or `discordapp.com`.                                                                        |
| **Message Text**                 | The text to send. A message longer than 2,000 characters, Discord's limit, is cut and ends with "… (truncated — see OneUptime for the full text)". |
| **Retry Attempts** | Under **More fields**, optional. Number of retries if the request fails with a transient error (0 to 5). Defaults to 0. |
| **Retry Delay (ms)** | Under **More fields**, optional. Initial delay in milliseconds before the first retry (doubles on each attempt). Defaults to 1000. |

## Telegram

Send a message to a Telegram chat with a bot.

| Setting                | What it does                                                                                                                                       |
| ---------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Telegram Bot Token** | The token BotFather gave your bot, such as `123456789:ABCdef…`. A token in any other shape stops the run, without the token being written to the log. |
| **Chat ID**            | The chat to post in: its ID, or a channel's `@username`. Add the bot to the group or channel first. To message a person, they must have started a chat with the bot. |
| **Message Text**       | The text to send. A message longer than 4,096 characters, Telegram's limit, is cut and ends with "… (truncated — see OneUptime for the full text)". |

When Telegram refuses the message, **Error** fires with Telegram's reason.

## IRC

Post a message to an IRC channel on any IRC network: Libera.Chat, OFTC, or a server of your own. IRC has no webhooks, so the block connects to the server itself, joins the channel, sends the message and leaves.

| Setting          | What it does                                                                                                                                                                                                                                       |
| ---------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **IRC Server**   | The server's host name, such as `irc.libera.chat`. Just the name: no `ircs://`, and no port.                                                                                                                                                       |
| **Channel**      | The channel to post in, such as `#ops`. It has to be a channel: a nickname typed here is refused rather than sent a private message.                                                                                                              |
| **Message Text** | The text to send. Each line goes out as an IRC message of its own, and a long line is split to fit. A message is sent as at most 15 IRC lines: a longer one is cut short, and its last line says so. IRC has no Markdown, so the text is sent as typed; IRC's own formatting codes, such as bold and colours, work. |

Under **More fields**:

| Setting                                  | What it does                                                                                                                                                                                                       |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Nickname**                             | Who the message is from. Defaults to `OneUptime`. If the nickname is taken, the block tries it with an underscore or a number added, and then with one in place of its last characters, for a server that takes no longer nickname. |
| **Port**                                 | The server's port. It defaults to `6697`, or `6667` with **Disable TLS** on.                                                                                                                                       |
| **Disable TLS**                          | The block connects over TLS and checks the server's certificate. Turn this on only for a server that does not offer TLS; any password is then sent unencrypted. To trust a certificate from your own certificate authority, a self-hosted install sets `TRUSTED_CA_CERTIFICATES_FILE` on Docker Compose, or `ssl.trustedCaBundle` on Kubernetes, instead. Either one sets `NODE_EXTRA_CA_CERTS` for OneUptime. |
| **Channel Key**                          | The key of a channel that has one (mode `+k`).                                                                                                                                                                     |
| **Send Without Joining**                 | Posts without joining, so the channel does not see the block come and go. Only works where the channel takes messages from outside (no mode `+n`).                                                                 |
| **Server Password**                      | A password the server or your bouncer asks for when you connect.                                                                                                                                                  |
| **SASL Username** and **SASL Password**  | Sign in to your account on networks that use SASL, such as Libera.Chat, which requires it for connections from some cloud and VPN addresses. Fill in both or neither.                                              |

**Success** fires once the server has taken every line. The block checks this by asking the server to answer a ping after the last line: a server answers in order, so any refusal of the message comes back first. A bouncer such as ZNC answers the ping itself, so the block listens a second longer for the network's answer behind it.

**Error** fires when the server can't be reached, refuses the connection, the nickname, a password or the channel, or refuses the message. It passes along why, in the server's own words where it gave them. A missing **IRC Server**, **Channel** or **Message Text**, or a setting that could never work, stops the run instead.

Each run of the block is a connection of its own, and IRC networks limit how often one address may connect: a burst of messages can be refused with a reason such as "Reconnecting too fast", and takes **Error** like any other refusal. For a workflow that can fire many times a minute, gather what it has to say into one message, or send it through a server of your own.

Keep the passwords in [secret global variables](/docs/workflows/variables#global-variables) and use the variable in the setting; they're hidden in run logs either way. Connections to loopback (`localhost`, `127.0.0.1`), link-local and cloud metadata addresses are refused. On OneUptime Cloud, a server on a private network address, or a name that resolves to one, is refused too. Self-hosted installs can reach an IRC server on their own network, unless `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` is set to `true`.

## Mattermost

Post a message to a Mattermost channel through an incoming webhook, on Mattermost Cloud or on a server of your own.

| Setting                             | What it does                                                                                                                                                                                                                                                                       |
| ----------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Mattermost Incoming Webhook URL** | The webhook to post through, as Mattermost shows it under Integrations, Incoming Webhooks: the server's address, then `/hooks/` and the webhook's ID. Mattermost's guide shows how to [create one](https://docs.mattermost.com/developers/integrate/webhooks/incoming).            |
| **Message Text**                    | The text to send. It's sent exactly as you type it, and Mattermost reads Markdown: `**bold**`, `_italic_`, links, tables and emoji such as `:rotating_light:`. A Mattermost post holds 16,383 characters: a longer message is cut to fit and ends with "… (truncated — see OneUptime for the full text)". |

Under **More fields**:

| Setting      | What it does                                                                                                                                                                                                  |
| ------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Channel**  | Posts somewhere other than the webhook's own channel: the channel's name as its URL shows it, such as `town-square`, or `@` and a username for a direct message. A webhook locked to its channel refuses any other. |
| **Username** | The name to post under. Mattermost uses it only where a system admin lets integrations override usernames.                                                                                                     |
| **Icon URL** | The picture to post with, an `https` address. Mattermost uses it only where a system admin lets integrations override profile picture icons.                                                                   |

**Success** fires when Mattermost took the message. **Error** fires when the server can't be reached or Mattermost refuses the message, and passes along Mattermost's reason. A missing **Mattermost Incoming Webhook URL** or **Message Text**, a URL that is not an incoming webhook's, or a setting that could never work stops the run instead.

Keep the webhook URL in a [secret global variable](/docs/workflows/variables#global-variables): anyone who has it can post to the channel. It's hidden in run logs either way. The message goes out from OneUptime, and a redirect is not followed. A webhook on a loopback (`localhost`, `127.0.0.1`), link-local or cloud metadata address is refused, and so is one on a private network address, unless a self-hosted administrator allows it with `ALLOW_PRIVATE_NETWORK_WEBHOOKS` or `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`. See [Private Network Access](/docs/self-hosted/private-network-access).

## Email

Send an email through an SMTP server you enter on the block. The block is called **Send Email**.

| Setting                                | What it does                                                                                      |
| -------------------------------------- | ------------------------------------------------------------------------------------------------- |
| **From Email**                         | The sender, for example `Alerts <alerts@company.com>`.                                            |
| **To Email**                           | The recipient's address. Separate several addresses with commas or semicolons.                   |
| **Subject**                            | The subject line.                                                                                 |
| **Email Body**                         | The message, sent as HTML.                                                                        |
| **SMTP HOST** and **SMTP Port**        | The mail server to connect to.                                                                    |
| **SMTP Username** and **SMTP Password** | Optional. Fill in both or neither.                                                               |
| **Use Implicit TLS**                   | Turn on for implicit TLS, usually on port 465. Leave off for STARTTLS, usually on port 587.      |

**Success** fires when the SMTP server accepted the message. **Error** fires when the SMTP host is refused, the server can't be reached, or it rejects the message, and passes along the error message. A missing **To Email**, **From Email**, **SMTP HOST** or **SMTP Port** stops the run instead.

The block connects straight to the server in its settings. It does not use your project's [SMTP](/docs/emails/smtp) settings or OneUptime's own mail server, and the emails it sends do not appear in Notification Logs. To check what it did, look at the workflow's [Runs](/docs/workflows/runs-and-logs).

Connections to loopback (`localhost`, `127.0.0.1`), link-local and cloud metadata addresses are refused. On OneUptime Cloud, an SMTP host on a private network address, or a name that resolves to one, is refused too. Self-hosted installs can reach a mail server on their own network, unless `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` is set to `true`. A refused host takes the **Error** output, and nothing is sent.

## Paging

Page people from a workflow: each person gets a phone call, an SMS, a push notification or an email, as their How to Reach Me says, until somebody acknowledges. There is a block for each way of saying who to page. In the **Add Component** panel, search for `page`.

| Block                       | Who it pages                                                                              |
| --------------------------- | ----------------------------------------------------------------------------------------- |
| **Page Users**              | The people you name.                                                                      |
| **Page a Team**             | Every member of a team.                                                                   |
| **Page Whoever Is On Call** | Whoever is on call in an on-call schedule when the block runs.                            |
| **Page an On-Call Policy**  | An on-call policy, which pages through its escalation rules and repeats as it is set to. |

The first three page everybody they name at once, and nobody else after that. For escalation, use **Page an On-Call Policy**.

To page only when something is true, put [If / Else](#conditions) in front of the block and connect the output that should page to it. With more than two ways to go, [Switch / Case](#switch-case) takes a path for each value, and each path can page somebody else.

```mermaid title="Page whoever is on call, but only for critical incidents"
flowchart TB
    trigger["On Create Incident"] -->|"Success"| check["If / Else"]
    check -->|"Yes"| page["Page Whoever Is On Call"]
```

When you create a workflow, the templates under **On-Call** have this one ready, and one that pages by severity with **Switch / Case**. The **Create a workflow** dialog asks who each of a template's paging blocks pages, so the workflow opens with them set. A paging block you add in the Builder says **Click to set up** until you pick who it pages.

| Setting                                                             | What it does                                                                                                                                                         |
| ------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Users**, **Teams**, **On-Call Schedules** or **On-Call Policies** | Who to page: each block has the one that goes with its name. Pick by name, or press **{ }** at the end of the row to add a value from an earlier block. A value can hold one ID or several and, for **Users**, an email address. |
| **Page About**                                                      | What the page is about: **A new alert**, **An incident** or **An alert**. Acknowledging the page acknowledges it.                                                      |
| **Title** and **Message**                                           | For a new alert. OneUptime creates an alert from them, and it stays in your alerts like any other.                                                                   |
| **Incident ID** or **Alert ID**                                     | For an incident or an alert that is already there, usually the one the workflow started on: `{{local.components.incident-on-create-1.returnValues.model._id}}`.       |
| **Page As**                                                         | For an incident or an alert that is already there, under **More fields**. **Responders** take it on. **Observers** are kept informed while somebody else responds: acknowledging their page only says they have seen it, and the incident or alert is not acknowledged. |
| **Severity**                                                        | For a new alert, under **More fields**. It decides which steps of each person's How to Reach Me page them. Left empty, it is the project's most severe.                      |

A block added to a workflow that starts on an incident or an alert is already set to page about that record, so all it still asks is who to page.

**Success** runs once at least one person is paged, or one policy has started. **Error** runs when nobody was, and the block's **Error** value says why, for example that nobody is on call in the schedule. **Summary** says in a sentence who was paged and who was left out, ready to post to a channel, and **Paged Users** lists the people paged.

Somebody who is away is not paged: whoever their user override names to cover is paged instead. Somebody an on-call policy or another page is paging about it already is not paged again, and is still among **Paged Users**: should that page end without their answer, the block's page pages them itself. A page names at most 100 people, teams and schedules. See [How each person is reached](/docs/on-call/escalation-rules#how-each-person-is-reached).

A page with no on-call policy behind it is listed with the policies' runs as a **Direct page**: in the on-call logs of the incident or the alert, in its feed and its Slack or Microsoft Teams channel, and in the logs of each person paged. It stays open for 30 minutes, and for as long after that as pages are still going out. If nobody has acknowledged by then, it ends without paging anybody else.

> [!WARNING]
> **Run Workflow** pages people for real, whether the workflow is on or off, and so does **Run just this step**. Name yourself while you test.

## Custom Code

Run a few lines of JavaScript when the other blocks can't do what you need. The block is called **Run Custom JavaScript**.

| Setting             | What it does                                                                                                                         |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| **JavaScript Code** | Your code. Whatever it returns with `return` becomes the block's **Value**. It can use `await`.                                     |
| **Arguments**       | A JSON object of values to hand to the code, which reads them as `args`. Put variables and values from earlier blocks here; the code itself can't read them. |

```json title="Arguments"
{ "title": "{{local.components.incident-on-create-1.returnValues.model.title}}" }
```

```javascript title="JavaScript Code"
const words = args.title.split(" ");

return {
  shortTitle: words.slice(0, 5).join(" "),
  wordCount: words.length,
};
```

A later block reads the short title as `{{local.components.javascript-1.returnValues.returnValue.shortTitle}}`.

The code runs in a sandbox with `args`, `console.log` (written to the run's log), `axios` for HTTP requests, `crypto` and `sleep`. It has no file system or process, and its requests are held to the same address rules as the API block. It has 5 seconds by default; a self-hosted install changes that with `WORKFLOW_SCRIPT_TIMEOUT_IN_MS`. The language itself is complete, apart from [what is left out on purpose](/docs/monitor/custom-code-monitor#modules-available-in-the-script).

**Success** fires with the returned **Value**, and **Error** when the code throws or runs out of time, with the message in **Error**. For heavier scripting, use a [Runbook](/docs/runbooks/index) instead.

## Check With JavaScript

Run a few lines of JavaScript, then take **Yes** or **No** by what they return: a [Custom Code](#custom-code) block and an [If / Else](#conditions) after it, in one block. Use it when one comparison is not enough to decide, such as reading what another tool sent and skipping what the workflow should leave alone.

| Setting             | What it does                                                                                                                       |
| ------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| **JavaScript Code** | Your code. `return true` takes **Yes**. To hand values on too, return an object with `proceed: true`, the values and a `reason`.   |
| **Arguments**       | A JSON object of values to hand to the code, which reads them as `args`, as in **Run Custom JavaScript**.                         |

```javascript title="JavaScript Code"
if (args.environment !== "production") {
  return { proceed: false, reason: "Not production, so nothing was sent." };
}

return { proceed: true, title: args.title.toUpperCase() };
```

Only `true`, or an object whose `proceed` is `true`, takes **Yes**: anything else takes **No**, even a number or a piece of text. The block returns **Value**, what the code returned, which a later block reads as `{{local.components.javascript-check-1.returnValues.returnValue.title}}`, and **Reason**, the code's `reason` or what it returned, in a sentence, which the run's **Steps** tab shows beside the output taken.

The code runs as **Run Custom JavaScript** runs it: in the same sandbox, with the same `args`, `console.log` and `axios`, and with the same time limit. When it throws or runs out of time, the block takes **Error**.

## JSON

Convert between text and JSON, or combine two JSON objects.

| Block            | Takes                                    | Returns                                                                                                    |
| ---------------- | ---------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| **JSON to Text** | **JSON**, an object                      | **Text**: the object as a string. Useful when the next block expects text.                                 |
| **Text to JSON** | **Text**, which can run to several lines | **JSON**: the parsed object, so you can read its fields. Use it on JSON that arrived as text.             |
| **Merge JSON**   | **JSON 1** and **JSON 2**                | **JSON**: one object with the keys of both. Where both have a key, **JSON 2** wins.                        |

**Text to JSON** takes **Error** when the text isn't JSON. A missing input, or an input to **Merge JSON** that isn't an object, stops the run.

## Conditions

Branch on a comparison. In the **Add Component** panel this block is called **If / Else**, under **Popular**. To choose between more than two paths, use [Switch / Case](#switch-case).

Its settings read as a sentence: **If** *value to check* *comparison* *compare with*, continue on **Yes**, otherwise on **No**. Under the settings, the condition is read back in words, so you can see it says what you mean. On the canvas the block shows its condition too, for example *If environment is equal to “production”*.

| Setting            | What it does                                                                                                                             |
| ------------------ | ---------------------------------------------------------------------------------------------------------------------------------------- |
| **Value to check** | Usually a value from an earlier block. Press **{ }** in the box to pick one, or type `{{`.                                                 |
| **Comparison**     | How to compare, in words. The comparisons are listed below.                                                                              |
| **Compare with**   | What to compare against, typed or picked the same way. **is empty**, **is not empty**, **is true** and **is false** don't use it.          |
| **Compare as**     | Folded away under the comparison: **Text**, **Number** or **True / False**. Choose **Text** to order dates written `2026-10-01`, or **Number** to make `200` and `200.0` equal. |

The comparisons:

- **is equal to** and **is not equal to**;
- for text: **contains**, **does not contain**, **starts with** and **ends with**;
- for numbers: **is greater than**, **is greater than or equal to**, **is less than** and **is less than or equal to**;
- **is empty** and **is not empty**, which check whether the value is there at all;
- **is true** and **is false**.

The number comparisons compare numbers and the text comparisons compare text, so you rarely need **Compare as**. How the values are compared:

- As text, capital letters count: `Error` is not `error`.
- As numbers, text that is not a number counts as `0`. The settings point out a typed value like that.
- As true or false, only `true` counts as true.
- **is empty** is met by nothing at all, blank text, an empty list or object, or a value the earlier block did not have, such as a field the webhook did not send. `0` and `false` are values, so they are not empty.

**Yes** runs when the condition is met and **No** when it is not. Blocks set up before the settings had these names run exactly as they did. One old choice is no longer offered: comparing a value as **Null** or **Undefined**, which ignored what the value held. A block that still uses it says so when you open it; choose **is empty** to check for a missing value.

## Switch / Case

Take one of several paths depending on a value. In the **Add Component** panel this block is called **Switch / Case**, under **Popular**.

It compares one value with each of its cases in turn, from the top, and continues down the first case that matches, or down **Default** when none does. Only one path runs: a value that matches two cases takes the first of them.

| Setting            | What it does                                                                                                                                                     |
| ------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Value to check** | The value every case is compared with, usually from an earlier block. Press **{ }** in the box to pick one, or type `{{`.                                         |
| **Cases**          | A comparison and a value for each path, checked from the top. Press **Add case** for another, and drag a case by its grip to move it. A block holds at most 25 cases. |

Each case is an output on the canvas, named after its value: a case asking **is equal to** `production` is the output *production*, and one asking **is greater than** `500` is *is greater than 500*. **Default** is always the last output. Connect each output to what should run next.

A case matches exactly when an [If / Else](#conditions) with the same comparison and value would take **Yes**: the comparisons are the same, and so is how values are compared. **Compare as** is folded away under the cases, with a choice for each case.

When you remove a case that has a connection, the settings say which blocks it led to, and **Put back** brings the case back. Saving removes the connection along with the case. The Builder's checks point out a case with nothing connected to it, and a case that is never taken because one above it asks the same.

A run that takes an output with nothing connected, **Default** included, ends there without an error. The run's **Steps** tab says which case matched and why, for example *Case 2 matched: the value is equal to “staging”. Case 1 did not.*

## Sleep

Pause the run before the next block, to give another system a moment to catch up or to follow up later.

**Days**, **Hours**, **Minutes** and **Seconds** add up. The longest wait is 30 days: a longer one is cut to 30 days, and the run's log says so.

While it waits, the run is put aside with the status **Waiting** and picked up again when the time is up, so a long wait holds nothing up. A run whose workflow was turned off or archived in the meantime is cancelled when it wakes. A test run, started while the workflow was off, isn't cancelled for being off.

## Log

Write a value to the run's log. It changes nothing anywhere else, which makes it the easiest way to see what a value held.

**Value** is what to write. It can run to several lines, and it can include values from earlier blocks, like `{{local.components.webhook-1.returnValues.request-body}}`. The block takes **Out** when it is done.

## Execute Workflow

Start another workflow of the same project. Your workflow carries on without waiting for the other one to finish.

| Setting       | What it does                                                                                                                              |
| ------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| **Workflow**  | The workflow to start. It must be enabled, and to receive arguments it must have a **Manual** trigger.                                    |
| **Arguments** | JSON to pass. The other workflow's Manual trigger hands each key on as a value of its own: with `{"customerId": "42"}`, it reads `{{local.components.manual-1.returnValues.customerId}}`. |

**Out** fires once the other workflow is queued. **Error** fires when it can't be: it isn't found, is turned off or archived, or starting it would loop.

Use it to share common logic: build a "post to the incident channel" workflow once, and start it from every workflow that needs it. A chain of workflows that start each other can't loop back on itself and is at most 10 deep. See [Configuration & Safety](/docs/workflows/configuration#limit-on-calling-other-workflows).

## Get Files From Markdown

Read the images a record's Markdown shows, such as the screenshots someone pasted into an incident's description, a Markdown custom field or a note, with each image's name, type and data. Use it to attach the images to an email, so they show where the Markdown puts them.

| Setting         | What it does                                                                                                                                              |
| --------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Record Type** | The kind of record whose Markdown shows the images: an incident, an incident's public or internal note, an alert, a maintenance event and more. |
| **Record ID**   | The record to read, usually the one that started the workflow, as in `{{local.components.incident-on-create-1.returnValues.model._id}}`.                  |

| Output      | When                                                                                                |
| ----------- | --------------------------------------------------------------------------------------------------- |
| **Success** | The record was read, whether or not it shows any images.                                            |
| **Error**   | The record couldn't be read: it doesn't exist, or the workflow may not read it. **Error** says why. |

It returns:

- **Files**: each image, in the order the record shows it, with:
  - `name`: the file's name, as it was uploaded;
  - `mimeType`: its type, such as `image/png` or `image/jpeg`;
  - `sizeInBytes`;
  - `base64`: the image's data;
  - `contentId`: an ID for the image in an HTML email (`<img src="cid:...">`), the same for the same image whichever record shows it;
  - `urls`: every address the Markdown shows it by;
  - `fields`: the fields that show it, such as `description` or a custom field's name.
- **Count**: how many images **Files** holds.
- **Left Out**: the files the Markdown shows that aren't in **Files**, each with its `name`, `urls`, `fields`, a `reason` and a `message` that says why.

**Files** holds the images' data, so the run's log hides it and shows **Count** and **Left Out** instead. A later block that is handed the images shows them hidden too, in what it received and in what it returned (see [Runs](/docs/workflows/runs-and-logs#the-steps-tab)).

### Which images it hands out

The block reads the record the way a Find One block does, as the workflow: in the workflow's own project, never a private incident, alert or episode, and only what the workflow's permissions let it read. A record it may not read takes **Error**, just as one that doesn't exist does.

It hands out only:

- images the record's Markdown fields show, such as an incident's description, root cause, postmortem and remediation notes, and its Markdown custom fields. A Text custom field isn't Markdown, so an address written in one isn't read;
- images uploaded to the record's own project. An address copied from another project's record is listed under **Left Out** as not found;
- pictures: PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF, HEIC and ICO, each checked by what the file holds as well as by its type. An SVG can carry script, so it's left out, and so is a file that only claims to be a picture;
- up to 20 images, and 10 MB in all. Whatever goes past a limit is listed under **Left Out**, with the reason.

It can't list files, or read one by its address: it reads only what the record shows.

### Example: inline images in a Microsoft Graph email

This workflow emails each new incident through Microsoft Graph, with the screenshots in its description shown where the description puts them.

:::steps
### Get a token for Microsoft Graph

Register an application in Microsoft Entra ID, give it the `Mail.Send` application permission and grant admin consent. Then create an [OAuth 2.0 variable](/docs/workflows/variables#oauth-20-variables-tokens-that-refresh-themselves) named `GRAPH_TOKEN` for Microsoft, with the **Client Credentials** grant type and the scope `https://graph.microsoft.com/.default`.

### Start on a new incident

Add the **On Create Incident** trigger, and pass on its **Title** and **Description**.

### Read the incident's images

Add **Get Files From Markdown** after the trigger. Set **Record Type** to **Incident**, and **Record ID** to `{{local.components.incident-on-create-1.returnValues.model._id}}`.

### Build the message

Add **Run Custom JavaScript** to its **Success** output, with these **Arguments**:

```json title="Arguments"
{
  "subject": "{{local.components.incident-on-create-1.returnValues.model.title}}",
  "description": "{{local.components.incident-on-create-1.returnValues.model.description}}",
  "files": {{local.components.get-files-from-markdown-1.returnValues.files}}
}
```

The code points every address of an image at its attachment (`cid:` and its `contentId`), and attaches the image inline under the same ID:

```javascript title="JavaScript Code"
const escapeHtml = (text) =>
  text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");

// The description, a paragraph at a time.
let html = escapeHtml(args.description || "")
  .split(/\n{2,}/)
  .map((paragraph) => `<p>${paragraph}</p>`)
  .join("\n");

const attachments = [];

for (const file of args.files) {
  for (const url of file.urls) {
    html = html.split(url).join(`cid:${file.contentId}`);
  }

  attachments.push({
    "@odata.type": "#microsoft.graph.fileAttachment",
    name: file.name,
    contentType: file.mimeType,
    contentBytes: file.base64,
    contentId: file.contentId,
    isInline: true,
  });
}

// ![alt](cid:...) becomes an <img>, where the Markdown put the image.
html = html.replace(/!\[([^\]]*)\]\((cid:[^)\s]+)\)/g, '<img src="$2" alt="$1">');

return {
  message: {
    subject: args.subject,
    body: { contentType: "HTML", content: html },
    toRecipients: [{ emailAddress: { address: "oncall@example.com" } }],
    attachments: attachments,
  },
  saveToSentItems: false,
};
```

### Send it with Microsoft Graph

Add **API Post (JSON)** to the code's **Success** output:

| Setting             | Value                                                                  |
| ------------------- | ---------------------------------------------------------------------- |
| **URL**             | `https://graph.microsoft.com/v1.0/users/alerts@example.com/sendMail`   |
| **Request Headers** | `Authorization`: `Bearer {{global.variables.GRAPH_TOKEN}}`             |
| **Request Body**    | `{{local.components.javascript-1.returnValues.returnValue}}`           |

Microsoft Graph answers `202 Accepted`, and the block takes **Success**.
:::

Microsoft Graph takes an attachment of up to 3 MB in a message it is sent this way. A larger image needs an upload session, or a link in place of the image. A record's images can also be read with an API key, from outside a workflow: see [Images in a record's Markdown](/docs/api-reference/api-reference#images-in-a-records-markdown).

## Get Attachments From Record

Read the files a record holds, with each file's name, type and data: a note's attachments, an incident's postmortem attachments, an announcement's attachments, and the files in the record's **File** and **Multiple files** custom fields. Use it to attach them to an email. To attach the images a record's Markdown shows as well, add [Get Files From Markdown](#get-files-from-markdown) for the same record.

| Setting         | What it does                                                                                                                                  |
| --------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| **Record Type** | The kind of record that holds the files: an incident, an incident's internal or public note, an alert, a maintenance event and more.           |
| **Record ID**   | The record to read, usually the one that started the workflow, as in `{{local.components.incident-internal-note-on-create-1.returnValues.model._id}}`. |

| Output      | When                                                                                                |
| ----------- | --------------------------------------------------------------------------------------------------- |
| **Success** | The record was read, whether or not it holds any files.                                             |
| **Error**   | The record couldn't be read: it doesn't exist, or the workflow may not read it. **Error** says why. |

It returns:

- **Files**: each file, the record's own attachments first, then its file custom fields in the order they were created, with:
  - `name`: the file's name, as it was uploaded;
  - `mimeType`: its type, such as `application/pdf` or `image/png`;
  - `sizeInBytes`;
  - `base64`: the file's data;
  - `contentId`: an ID for the file in an email, the same for the same file whichever record holds it;
  - `fields`: where the record holds it: `attachments`, `postmortemAttachments`, or a custom field's name.
- **Count**: how many files **Files** holds.
- **Left Out**: the files the record holds that aren't in **Files**, each with its `name`, `fields`, a `reason` and a `message` that says why.

**Files** holds the files' data, so the run's log hides it and shows **Count** and **Left Out** instead, and a later block that is handed the files shows them hidden too.

### Which files it hands out

The block reads the record the way a Find One block does, as the workflow: in the workflow's own project, never a private incident, alert or episode, and only what the workflow's permissions let it read. A record it may not read takes **Error**, just as one that doesn't exist does. A Run As role that may read incidents but not their internal notes can't read a note's attachments.

It hands out only:

- files the record holds now: its own attachments, and the files of its **File** and **Multiple files** custom fields. A Text custom field isn't read. To attach the files of an incident's notes, read each note: the block doesn't read the records under another;
- files of the record's own project. A file of another project is listed under **Left Out** as not found;
- documents, spreadsheets, presentations, pictures, text and data files, archives and packet captures: the kinds of file a **File** custom field takes, each checked by what the file holds as well as by its type. An SVG can carry script, so it's left out, and so is a file that only claims to be what its type says;
- up to 20 files, and 10 MB in all, as **Get Files From Markdown** does. Whatever goes past a limit is listed under **Left Out**, with the reason.

It can't list files, or read one by its ID: it reads only what the record holds.

To attach the files to the Microsoft Graph email of the [example above](#example-inline-images-in-a-microsoft-graph-email), add **Get Attachments From Record** after **Get Files From Markdown**, add `"attachments": {{local.components.get-attachments-from-record-1.returnValues.files}}` to the code's **Arguments**, and push each of them with `isInline: false`:

```javascript title="JavaScript Code"
for (const file of args.attachments) {
  attachments.push({
    "@odata.type": "#microsoft.graph.fileAttachment",
    name: file.name,
    contentType: file.mimeType,
    contentBytes: file.base64,
    isInline: false,
  });
}
```

## Incidents and alerts from other tools

Keep one incident, or one alert, for each problem another tool tells you about, matched by that tool's own ID for it. **Incident From Another Tool** and **Alert From Another Tool** are what the Zabbix, Huntress, Jira and Dynamics 365 templates are built on, and they work for any tool that can call a workflow's [Webhook trigger](/docs/workflows/triggers#webhook). In the **Add Component** panel, they are under **From Other Tools**.

Each run hands the block one event: **What Happened**, and **Outside ID**, the tool's ID for the problem. The block looks for the record that keeps that ID, and does what **What Happened** says:

| What Happened                                         | What the block does                                                                                                              |
| ----------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| `open`, `problem`, `firing`, `triggered` or `created` | Opens an incident, or creates an alert, from **Title**, **Description** and **Severity**, unless a record keeps the ID already. |
| `acknowledge` or `acknowledged`                       | Moves the record to your first acknowledged state, with **Note** on its timeline as why.                                        |
| `resolve`, `resolved`, `recovery`, `ok` or `closed`   | Moves the record to your first resolved state, with **Note** on its timeline as why.                                            |
| `note`, `update` or `comment`                         | Adds **Note** to the record as a private note.                                                                                   |
| The name of one of your states                        | Moves the record to that state. Write `state:` before a name that is one of these words, such as `state: Open`.                 |

| Output                                       | When                                                                                                                       |
| -------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| **Opened**, or **Created** on the alert block | It opened a new record. Connect a paging block here, so that only a new problem pages.                                    |
| **Updated**                                  | It moved the record, or added the note.                                                                                    |
| **Unchanged**                                | There was nothing to do: no record keeps the ID, the record is at that state or past it, or **What Happened** is empty.    |
| **Error**                                    | It could not read or change the record. With nothing connected here, the run fails.                                       |

A record only ever moves forward, and a resolved one not at all, so when both tools change it, neither undoes the other. It keeps the ID in a custom field, `externalId` unless **Outside ID Field** names another, and only that field is written, so the record's other custom fields keep their values. An ID a record keeps is never opened again, even once that record is resolved: use an ID that is new for each problem, as a Zabbix event ID or a Huntress report number is. To act on a record by its own ID instead, as the Jira templates do with the ID an issue's labels carry, put it in **Incident ID** or **Alert ID**.

**Severity** names one of your severities by its name or its ID, in any case, or by where it sits among them: `most severe`, `middle` or `least severe`. That is how a tool's own levels are spread over the severities you named yourself. Left empty, or naming none of them, it is your most severe, and the run's log says so. A new incident is kept off your status pages, and their subscribers are not told about it, because another tool's text is written for that tool's users: turn on **Show On Status Pages** to show it.

Under **More fields**, **Reason** is why on the record's timeline when it moves, and **Note** is then added beside it as a private note, for a tool that says something as it acknowledges or resolves. **Custom Fields** gives a new record more custom fields, as a JSON object, **Labels** the IDs of its labels, separated by commas, and **Affected Resources** the resources it is about, as on **Create One Incident**. **Note Instead Of Resolving** adds the note and leaves the record for people to resolve. The block returns **Summary**, what it did in a sentence, and the record, so a later block reads its ID as `{{local.components.incident-from-another-tool-1.returnValues.record._id}}`.

## Zabbix

Acknowledge or close a problem in Zabbix, or add a message to it, through Zabbix's API. The block is called **Update Zabbix Problem**, and the [Zabbix templates](/docs/integrations/zabbix) send what happens in OneUptime back to Zabbix with it.

| Setting        | What it does                                                                                                                                                                       |
| -------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Zabbix URL** | The address you open Zabbix at, such as `https://zabbix.example.com`. Requests go to its `api_jsonrpc.php`.                                                                       |
| **API Token**  | An API token of a Zabbix user who may acknowledge, comment on and close problems. Keep it in a secret variable.                                                                   |
| **Event ID**   | The problem's event ID, usually the one an incident or an alert keeps in its custom fields.                                                                                        |
| **What To Do** | `acknowledge`, `close` or `message`. Left empty, Zabbix is not updated.                                                                                                            |
| **Message**    | What Zabbix keeps on the problem, at most 2,048 characters: a longer message is cut.                                                                                               |
| **Zabbix 6.0** | Under **More fields**. Zabbix 6.0 reads the token from the request's body, not from its `Authorization` header: turn this on for it, and off again when you upgrade, because Zabbix 7.2 and later refuse a token in the body. |

To acknowledge or close, the block reads the problem first. A problem Zabbix resolved already, or acknowledged already when that is all you ask, is left as it is, and the block takes **Unchanged**, as it does for a problem Zabbix does not have, or the token's user cannot see. A problem whose trigger does not allow closing problems by hand is acknowledged instead, and its message says it stays open until Zabbix sees it recover.

**Updated** fires when Zabbix took the update, and **Error** when Zabbix could not be reached or refused it, with Zabbix's reason: Zabbix answers a refused request with a success status, so the block reads what Zabbix answered rather than its status. It returns **Summary**, what it did in a sentence.

## OpenStack

### Propose an OpenStack fix

Asks a person to approve one change to the OpenStack cloud an alert or incident is about. It never makes the change. The fix waits on the alert or incident, and in the channels it posts to, like one OneUptime AI proposes, whatever the cloud's fix mode is. A workflow can't approve what it proposes.

It needs no AI model, and it goes through the same rules as a fix OneUptime AI proposes: the command policy, the agent's write targets and protected targets, and the agent's read of what the change touches. An evacuation of a host that is still up, or one the agent can't read in full, is not proposed.

| Setting              | What it does                                                                                                                                                                                                 |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Alert ID**         | The alert the fix is for, usually the ID your trigger returned. Fill in this or **Incident ID**, and the cloud comes from what the record is linked to.                                                   |
| **Incident ID**      | The incident the fix is for, usually the ID your trigger returned. Fill in this or **Alert ID**.                                                                                                            |
| **Command**          | The change to propose, in the one spelling OneUptime takes. See [the changes a fix can make](/docs/telemetry/openstack#fixes). It can use values from earlier blocks, and it is read after they are filled in. |
| **Why**              | What the person approving it reads first. Left empty, it says which workflow asked.                                                                                                                          |
| **OpenStack Cloud ID** | Under **More fields**. Only for a record linked to more than one cloud, or to none.                                                                                                                         |

It returns **Suggestion ID** (the fix waiting for approval), **Tier** (Safe or Riskier, as OneUptime reads the command) and **Already Waiting** (true when the same change on that cloud was already waiting, so no second one was added).

**Success** fires once a person has been asked, without waiting for their answer. **Error** fires when nothing was proposed, with why in **Error**: the command is refused, fixes aren't allowed on that cloud yet, or a project's workflows have proposed 20 fixes in the last hour.

The [Propose taking a failing OpenStack compute service out of scheduling](/docs/workflows/authoring) template is a place to start.

## OneUptime data components

For every kind of record in OneUptime (monitors, incidents, alerts, status pages, on-call policies, and many more), the **Add Component** panel has these components: under **OneUptime resources**, click the record type (**Browse all resources** has the ones not shown), or search by the type's name. Each title is generated from the record type, so the Monitor set reads:

| Component                | What it does                                                         |
| ------------------------ | -------------------------------------------------------------------- |
| **Find One Monitor**     | Read one record matching the query.                                  |
| **Find Many Monitors**   | Read a list of records matching the query.                           |
| **Create One Monitor**   | Add one record from a JSON object.                                   |
| **Create Many Monitors** | Add several records from a JSON array.                               |
| **Update One Monitor**   | Apply the write payload to one matching record.                      |
| **Update Many Monitors** | Apply the write payload to matching records, up to **Limit**.        |
| **Delete One Monitor**   | Delete one matching record.                                          |
| **Delete Many Monitors** | Delete matching records, up to **Limit**.                            |

The same set gives you four triggers — **On Create Monitor**, **On Update Monitor**, **On Create or Update Monitor**, and **On Delete Monitor**. See [Triggers](/docs/workflows/triggers#oneuptime-event-triggers).

A type only offers the components its model allows. A read-only type has the two Find components and nothing else, so if you can't find **Delete One Monitor** in the panel, that type doesn't permit it.

This is how a workflow reads and changes OneUptime data. For example, a webhook from your CI tool can use **Create One Incident** to open an incident with the failure details.

These components act as a Project Admin of the workflow's project: what a Project Admin may not do, or your plan doesn't include, is refused, and the run log says why. See [What workflow steps can do](/docs/workflows/configuration#what-workflow-steps-can-do).

### Declaring an incident from a template

**Create One Incident** can declare the incident from one of your [incident templates](/docs/incidents/settings#incident-templates): pick it under **Incident Template**, the step's first setting. The template fills in every field **JSON Object** leaves out — the title, description, severity, initial state, monitors and other resources, on-call policies, labels, status pages and custom fields — and its owners become the incident's owners. Anything you set in **JSON Object** wins over the template's, a state included, so with a template picked **JSON Object** only needs what should differ, and can be left empty.

The incident records the template it was declared from in `createdIncidentTemplateId`. That column is OneUptime's to set: a step that sends it in **JSON Object** is refused, and its run log points you to **Incident Template**. A template from another project, or one that was deleted, takes the step's **Error** output, and on a plan that doesn't include incident templates the step is refused with the plan it needs. See [How a template gets applied](/docs/incidents/settings#how-a-template-gets-applied).

### Linking the resources it is about

**Create One Incident** and **Create One Alert** have an **Affected Resources** setting: the hosts, network devices, clusters, databases or services the record is about, by name, address or ID, separated by commas — typed in, or taken from an earlier step, such as the host an alert from another tool names. Each entry is looked for in every kind of resource the record can hold, as a whole value and in any case: by name, a network device also by the address it is polled at or its DNS name, a host by the name its agent reports or one of its IP addresses, and a cloud resource by its provider's ID. Every resource an entry matches is linked, beside what **JSON Object** and the template already link, up to 50 of them from the first 25 entries.

An entry that matches nothing does not stop the step: the record is still created, and the run log says what each entry linked and which matched nothing. Archived resources are not linked. Monitors are not looked up: name them in **JSON Object** (`monitors` on an incident, `monitorId` on an alert), because linking a monitor to an incident pauses its monitoring.

### Who owns it from the start

**Create One Incident** and **Create One Alert** have **Owner Users** and **Owner Teams** settings: the people and teams who own the record from the moment it is created. Pick them, or take them from an earlier step: a user's ID or email address, a team's ID, several separated by commas, or a list. The record's owners hear it was created about a minute after the create, every owner it has by then: the ones picked here are always among them, while owners a later step adds miss it whenever that step runs more than a minute later, and the Project Owners are told in their place.

The step asks whether it may add them, as a Project Admin of the workflow's project, before the record is saved: owners it may not add refuse the create. Somebody who is not a member of the project, or a team that is not one of the project's, is left out, and the run log says so: the record is still created. Owners added this way are not told they were added: the notification that the record was created is the one they get.

## Working with records

Every field on a data component is keyed on the record's own **column** names — the same names the API uses, not the labels on the dashboard form. The ID column is `_id`. The `id` spelling is accepted as an alias anywhere you can type a column name, but `_id` is what a record gives back, so that's what to read on the way out:

```json
{ "_id": "00000000-0000-0000-0000-000000000000" }
```

**Query** decides which records the component acts on. Keys are columns, values are what to match:

```json
{ "monitorType": "Website", "isEnabled": true }
```

A query is always scoped to the project the workflow runs in. You can't reach another project's records, and you don't need to add the project to the query yourself.

**JSON Object** on Create One, **JSON Array** on Create Many, and **Data (JSON Object)** on the Update components carry the fields to write, keyed the same way:

```json
{ "name": "Checkout API", "monitorType": "Website" }
```

On the Create components, a key that isn't a column is left out and the run log names it, so check there when a field doesn't land. An Update with such a key is refused, and the run log names the key. **Fields to pass on**, on the Find components and the triggers, is picked from a list; its **Edit as JSON** shows the same column keys with `true` values: `{"_id": true, "name": true}`. A related record's fields go under its key, as in `{"monitor": {"name": true}}`: `{"monitor": true}` passes on only its ID.

**Custom fields** are one column, `customFields`, holding each custom field's value under the field's name. The Update components change only the custom fields you name, and every other one keeps its value:

```json
{ "customFields": { "Notification Count": 1 } }
```

sets **Notification Count** and leaves the record's other custom fields as they were. Set a custom field to `null` to clear it, or set `customFields` itself to `null` to clear them all. Two workflows that update different custom fields of the same record at the same moment both land. This is the Update components only: the OneUptime API writes `customFields` whole, so a request to it must carry every custom field you want to keep.

Each custom field of the project is listed as a field of its own wherever a component names a record's fields: in the fields a component writes, with the control its type takes and a dropdown's own options; in the conditions of a query; in the values a later step can use; and in the fields a trigger watches, so a workflow can run when one custom field changes. A file custom field is uploaded to a record, so it is the one kind that stays in JSON.

You rarely type these keys yourself. In the component's settings, **Add a field** (or **Add a condition** on a query) lists the model's columns by name, with the kind of value each one takes. Search it by name, by column key or by what the field does, and press **Enter** to add the best match. On a create, the fields the record can't be created without come first, then the model's main fields (the ones it fills in for you if you leave them out), then everything else.

A field that points at another record, such as an incident's severity, lists the project's records by name: pick one, and its ID is written for you. A list of records, such as an incident's labels, works the same way. To use a value from an earlier step instead, press `{ }` beside the list.

Fields OneUptime fills in itself aren't offered when you write a record: the record's `_id`, **Created At**, **Updated At**, **Created by User**, slugs, record numbers and notification statuses. Who created, archived or resolved a record, and when, is never a workflow's to set: a record a workflow creates is created by nobody, a value a workflow sends for one of those fields beside other fields is ignored, and an Update that sends nothing else fails with a message naming them. An update only offers fields that can change after a record exists. A query still offers the ID, the timestamps and **Created by User**, because they're useful to filter on. **Deleted At** isn't offered anywhere: records are deleted outright, so it's always empty.

**Skip** and **Limit** are two number fields on Find Many, Update Many, and Delete Many, under **More fields** — `Skip: 0` with `Limit: 100` takes the first hundred matches. **Limit** defaults to `10`, and on Update Many and Delete Many it caps how many records are actually written, not just how many come back. So `Items Deleted: 10` means ten records were deleted, not that ten matched. Raise **Limit** when you mean to change more than ten.

Delete One and Delete Many by query never empty a history. On a monitor's status events, and on the state timelines of incidents, alerts, maintenance events and episodes, they never remove a record's current state, and they keep every monitor status event that covers part of the last 90 days, so a status page never shows a monitor gray. The run log says how many were kept. To delete one particular event, query it by its `_id`.

**Success** and **Error** report whether the query ran, not what it found. A query matching nothing returns `0` and still leaves through **Success** — that is not a failure. To branch on whether anything matched, read the returned count in an **If / Else** block.

## Next steps

:::cards
- [Variables](/docs/workflows/variables): Pass values between blocks, and keep secrets out of them.
- [Runs](/docs/workflows/runs-and-logs): See what every block received and returned on a run.
- [Configuration & Safety](/docs/workflows/configuration): Limits, permissions and what steps may do.
:::
