# Twilio Integration

Self-hosted OneUptime sends SMS and voice alerts through your own Twilio account, and you pay Twilio directly. You save the Twilio credentials in OneUptime's dashboard, for one project or for the whole installation. An installation deployed from code can set the installation-wide account with environment variables instead, which the Helm chart and Docker Compose pass on: see [Set the installation-wide account from environment variables](#set-the-installation-wide-account-from-environment-variables).

> [!NOTE]
> A legacy migration imported `TWILIO_ACCOUNT_SID`, `TWILIO_AUTH_TOKEN`, and `TWILIO_PHONE_NUMBER` once; changing those variables does not update an existing installation's credentials. The `GLOBAL_TWILIO_` variables below do.

:::cards
- [Prepare your Twilio account](#1-prepare-your-twilio-account): Credentials, a phone number and the account's limits.
- [Save the credentials](#2-save-the-credentials-in-oneuptime): For one project, or for the whole installation.
- [Configure network access](#3-configure-network-access): What Twilio must reach on your server, and when.
- [Verify phone numbers](#5-verify-team-members-phone-numbers): How team members' numbers are verified.
:::

## 1. Prepare your Twilio account

:::steps
### Copy your credentials

Open the [Twilio Console](https://console.twilio.com/) and copy your **Account SID** and **Auth Token**.

### Get a phone number

Get a Twilio phone number with the SMS and/or Voice capabilities you need; the Twilio Console shows what each number can do. Use E.164 format, including the country code, for sender and recipient numbers. Where no one number does both, get one for calls and one for SMS: see [Separate numbers for calls and SMS](#separate-numbers-for-calls-and-sms).

### Check the account's limits

Check the account balance, destination-country permissions, and applicable sender registration requirements. Trial accounts have recipient, geographic, and other restrictions that can prevent real OneUptime alerts from working; review [Twilio's account and trial documentation](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account) before testing. Use an upgraded account for production.
:::

## 2. Save the credentials in OneUptime

Save the credentials for one project, or once for the whole installation:

| | Project configuration | Installation-wide configuration |
| --- | --- | --- |
| Where | The **Twilio Config** card under **More settings** in **Project Settings > Notifications > Notification Channels** | **Admin Dashboard > Settings > Call and SMS** |
| Who can set it | **Project Owner**, **Project Admin**, or **Create Call and SMS** in a custom role | A master admin |
| Who can read its Auth Token | **Project Owner**, **Project Admin**, or **Read Call and SMS** in a custom role. Others who can see the configuration see the rest of it; the token is stored encrypted | A master admin |
| Used for | SMS to the project's members while it is the project default for SMS, calls to them while it is the project default for calls, status pages it is assigned to, and incoming call policies that use it | SMS and calls to the members of any project that has no default configuration for them |

To add a project configuration:

:::steps
1. Go to **Project Settings > Notifications > Notification Channels**, and open **More settings**.
2. In **Twilio Config**, select **Create Twilio Config**.
3. Enter a name, and pick what the account sends in **Use This Account For**: **Calls and SMS**, **SMS only** or **Calls only**. Then enter **Twilio Account SID**, **Twilio Auth Token**, and the number the choice asks for: **Twilio Primary Phone Number** for calls, or **Twilio SMS Phone Numbers** for **SMS only**. Under **More fields**, optionally enter comma-separated **Twilio Secondary Phone Numbers** for other countries, and **Twilio SMS Phone Numbers** if your numbers cannot send SMS.
4. **Set as Project Default** starts on for the project's first configuration, so the SMS and calls to the project's members, including on-call notifications, go through it as soon as you save. Turn it off if this account is only for status pages or incoming calls. A later configuration starts with the switch off: turn it on, or pick **Set as Project Default** from the configuration's row menu, to move those messages to it. An API request that leaves `isProjectDefault` out is treated the same way. For a configuration that would take only the SMS or only the calls, the menu says which: **Set as Project Default for SMS** or **Set as Project Default for Calls**.
5. Save. A project has one default for SMS and one for calls, so a configuration used for **SMS only** and one used for **Calls only** can both be the default: see [An account for SMS only, or calls only](#an-account-for-sms-only-or-calls-only). Status pages use the configuration explicitly assigned to each status page.

> [!IMPORTANT]
> **SMS** and **Phone Calls** start off in every project, and until they are on nobody in the project can add a phone number for them. A Project Owner, a **Billing Admin** or someone with **Manage Billing** turns them on in the **Notification Channels** card on the same page.
:::

For an installation-wide default, an administrator can instead open **Admin Dashboard > Settings > Call and SMS**, pick what the account sends, edit the Twilio credentials and phone numbers, and save. Member notifications use this global configuration when their project has no default. Keep the Auth Token confidential.

### Set the installation-wide account from environment variables

A new installation can come up with SMS and calls working, with nothing to set up by hand: set the installation-wide account with environment variables, from Terraform or whatever deploys OneUptime. Once `GLOBAL_TWILIO_ACCOUNT_SID` is set, the account is the one the variables describe. The account saved in **Admin Dashboard > Settings > Call and SMS** is not used, and that page shows this one read-only, each field with the variable that sets it. Leave `GLOBAL_TWILIO_ACCOUNT_SID` empty to set the account up in the Admin Dashboard instead. Project configurations are not affected.

| Variable | Helm value | What it holds |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | The Account SID. Setting it is what makes OneUptime read the other variables |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken`, or a Secret named in `twilio.existingSecret.name` | The Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms` (also when empty), `sms-only` or `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | The number calls go out from, with its country code. Not needed for `sms-only` |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | Optional, comma-separated: numbers used instead of the primary one for recipients in their country |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | Comma-separated numbers every SMS goes out from. Required for `sms-only` |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | Optional: the voice calls speak with, one of the voices in [The voice calls speak with](#the-voice-calls-speak-with). It is read with `GLOBAL_TWILIO_ACCOUNT_SID` or without it, and while it is set, **Call Voice** in the Admin Dashboard shows it read-only |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | Optional: `true` or `false`, whether each project chooses its own voice, as in [Projects that choose their own voice](#projects-that-choose-their-own-voice). It is read with `GLOBAL_TWILIO_ACCOUNT_SID` or without it, and while it is set, **Let projects choose their call voice** in the Admin Dashboard shows it locked |

With Helm, set them under `twilio` in your values. To keep the auth token out of the values Helm stores with every release, put it in a Secret of your own and name that Secret in `twilio.existingSecret.name`:

```bash
kubectl create secret generic oneuptime-twilio --namespace oneuptime \
  --from-literal=authToken=YOUR_TWILIO_AUTH_TOKEN
```

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  usedFor: calls-and-sms
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
```

Quote phone numbers in a values file, and pass them with `--set-string` rather than `--set`: unquoted, `+14155550100` is a number, which the chart refuses. The chart also refuses other `twilio` values without `twilio.accountSid` (all but `twilio.callVoice` and `twilio.letProjectsChooseCallVoice`, which apply whoever sets the account), an Account SID without an auth token, an auth token given both in `twilio.authToken` and in a Secret, a `twilio.callVoice` that is not one of the voices, and a `twilio.letProjectsChooseCallVoice` that is not `true` or `false`. With Terraform, set the same values on a `helm_release`, the auth token as a sensitive value.

With Docker Compose, set the `GLOBAL_TWILIO_` settings in `config.env`, then run `npm run start` to recreate the containers.

OneUptime reads the variables when it starts. If one is wrong, such as a phone number OneUptime cannot read or a missing auth token, the account sends no SMS and makes no calls until it is fixed; the server's log, **Admin Dashboard > Settings > Call and SMS** and the checklist at `/admin/setup` name the variable. A `GLOBAL_TWILIO_CALL_VOICE` that names no voice OneUptime offers stops no call: calls speak with the account's default voice until it is fixed, and the same three places name it. A `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` that is neither `true` nor `false` lets no project choose its voice until it is fixed, and the same three places name it too. The auth token is never shown. To change the account, change the variables and restart OneUptime: the Admin Dashboard does not change it.

### Manage project configurations with Terraform

A project configuration is also the `oneuptime_call_and_sms_config` resource of the [Terraform provider](/docs/terraform/index), and a data source of the same name reads one. The Auth Token is sensitive, so plans, logs and outputs never print it. Pass it in a sensitive variable:

```hcl
variable "twilio_auth_token" {
  type      = string
  sensitive = true
}

resource "oneuptime_call_and_sms_config" "production" {
  name                        = "Production Twilio"
  used_for                    = "Calls and SMS"
  twilio_account_sid          = "ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"
  twilio_auth_token           = var.twilio_auth_token
  twilio_primary_phone_number = "+14155550100"
  is_project_default          = true
}
```

- **Project default.** Terraform makes a configuration the project default only with `is_project_default = true`. When it is left out, Terraform sends `false`, so a project's first configuration does not become the default as it does in the dashboard. Set it on one configuration for each kind of message: two with the same `used_for` that both set it take the default from each other on every apply. OneUptime sets `is_project_default_for_sms` and `is_project_default_for_calls`, which Terraform only reads.
- **Phone numbers.** Write each number with `+` and its country code. Spaces, dashes, dots and brackets between the digits are fine: OneUptime keeps `+1 415 555 0100` as `+14155550100`, and Terraform reads that as the number you wrote, so a plan shows no change.
- **API key.** The key Terraform uses must be able to read the Auth Token: **Project Owner**, **Project Admin**, or **Read Call and SMS** in a custom role, besides creating and editing configurations. With a key that cannot, reading the configuration fails, and the error says who may read the token.
- **References.** A status page's `call_sms_config_id` and an incoming call policy's `project_call_sms_config_id` take the configuration's `id`.

### Separate numbers for calls and SMS

A Twilio number can make calls and send SMS, or only one of the two, and in some countries no one number does both: national numbers can be voice-only, while SMS need a mobile number. A configuration, a project's or the installation's, can list numbers for SMS under **More fields**:

| Field | What goes out from it |
| --- | --- |
| **Twilio Primary Phone Number** | Calls, and SMS while no SMS numbers are listed |
| **Twilio Secondary Phone Numbers** | Calls, and SMS while no SMS numbers are listed, to recipients in each number's country |
| **Twilio SMS Phone Numbers** | Every SMS once listed: from the number in the recipient's country, or else from the first |

If your number can only make calls, keep it as **Twilio Primary Phone Number** and enter a number that can send SMS, such as a mobile number, in **Twilio SMS Phone Numbers**. Once a configuration lists SMS numbers, no SMS goes out from its other numbers, so list every number that should send SMS.

A configuration without SMS numbers sends SMS from the same numbers as calls, as before. **Send Test SMS** and **Send Test Call** go out from the number a real SMS or call to the same recipient would. If Twilio refuses an SMS with error 21606, the number cannot send SMS: add one that can to **Twilio SMS Phone Numbers**.

> [!NOTE]
> Which numbers can send SMS, and whether a sender must be registered first, differs from country to country: where registration is required, an SMS from an unregistered number can be blocked or flagged as spam. Before you rely on a number, check [Twilio's SMS guidelines](https://www.twilio.com/en-us/guidelines/sms) for each country you send to.

### An account for SMS only, or calls only

An account you keep for SMS only, or for calls only, needs no number for the other. Pick it in **Use This Account For**, and the form asks only for the numbers that choice needs:

| Choice | Numbers it needs | What it never sends |
| --- | --- | --- |
| **Calls and SMS** | **Twilio Primary Phone Number** | Nothing |
| **SMS only** | **Twilio SMS Phone Numbers** | Calls |
| **Calls only** | **Twilio Primary Phone Number** | SMS |

A project has a default for SMS and a default for calls, and a configuration is the default for what it sends. In a configuration's row menu, **Set as Project Default for SMS** or **Set as Project Default for Calls** makes it the default for what it sends and leaves the other default as it is, so an **SMS only** configuration and a **Calls only** configuration can both be the default. A configuration used for **Calls and SMS** takes both. The **Project Default** column says what each configuration is the default for, and **Stop Using as Project Default** in the row menu ends that.

What no default sends goes as it would without a configuration: while the only default is used for **SMS only**, calls to the project's members go through the installation-wide configuration. If no configuration can send a message, the message's log says that the project's configuration is not used for it, and who can change that.

Status pages offer only the configurations that send SMS, and **Send Test SMS** and **Send Test Call** appear only for what a configuration sends. Every existing configuration is used for **Calls and SMS**, as before. Through the API and Terraform, the choice is the `usedFor` field, and a configuration without the numbers its choice needs is refused.

### The voice calls speak with

Calls speak with the voice your Twilio account uses by default: Twilio's free Basic voice, unless you picked another in the Twilio Console. Twilio says its Basic voices are not meant for production, so each account can speak with one of these neural voices instead. Choose the installation-wide account's in the **Call Voice** card of **Admin Dashboard > Settings > Call and SMS**, and a project configuration's in **Call Voice** under **More fields**. To set the installation-wide account's from code, use `GLOBAL_TWILIO_CALL_VOICE` (`twilio.callVoice` with Helm): see [Set the installation-wide account from environment variables](#set-the-installation-wide-account-from-environment-variables).

| Voice | Made by | How it sounds |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | US English, female voice |
| `Polly.Matthew-Neural` | Amazon Polly | US English, male voice |
| `Polly.Amy-Neural` | Amazon Polly | British English, female voice |
| `Polly.Brian-Neural` | Amazon Polly | British English, male voice |
| `Google.en-US-Neural2-F` | Google | US English, female voice |
| `Google.en-US-Neural2-J` | Google | US English, male voice |

Every call through the account speaks with that voice: on-call pages and the answer to the key you press, the message left on voicemail, verification codes, **Send Test Call** and an incoming call policy's greetings. In these voices, a record number such as `INC-42` is spelled with SSML, which sounds more natural than the spaced letters other voices are given. Twilio charges the account that places the call for these voices: $0.0032 for every 100 characters in November 2026, under 3 US cents for a page's call in any language. See [Twilio's voice pricing](https://www.twilio.com/en-us/voice/pricing/us). Leave **Call Voice** empty to keep the account's default voice. Through the API and Terraform, the voice is the `twilioCallVoice` field, and a voice that is not in the table is refused.

#### Calls in other languages

An on-call page's call to someone who reads OneUptime in another language is in that language when the account speaks with one of the voices above: its words are written in the language, and a voice of the language says them, a woman's voice for a woman's and a man's for a man's. The prompt, the details said again when no key is pressed, the answer to a wrong key and the answers to the keys are all in it, and the keys stay 1 and 2. These are the voices, from Twilio's list of neural voices, checked on 27 November 2026; they cost what the voices above cost:

| Language | Woman's voice | Man's voice |
| --- | --- | --- |
| German | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| French | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| Spanish | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| Italian | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| Portuguese | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| Dutch | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| Danish | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| Norwegian | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| Swedish | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| Russian | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| Japanese | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| Korean | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| Simplified Chinese | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| Traditional Chinese | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| Hindi | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| Arabic | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| Persian | None: calls are in English | None: calls are in English |

Neither Amazon Polly nor Google has a Persian voice, so a call to someone who reads OneUptime in Persian is in English, as is every call through an account that keeps its default voice, which speaks English only. A call's log keeps what the call said, in the language it said it. The call that verifies a phone number is in the language of the person whose number it is too: it says its code one digit at a time, with a pause between digits, three times. So are **Send Test Call** and the test call on **Admin Dashboard > Settings > Call and SMS**, in the language of the person who sends them. An incoming call policy's greetings are spoken in the language its team says they are written in, by that language's voice of the kind the account's is: see [Messages in your language](/docs/on-call/incoming-call-policy#messages-in-your-language). Through your own [SMS and Call Gateway](/docs/self-hosted/sms-and-call-gateway), a call is handed its words in English and in the person's language, Persian included, and your gateway chooses the voice.

#### Projects that choose their own voice

On a self-hosted installation, a master admin can let each project choose the voice of its calls through the installation-wide account: turn on **Let projects choose their call voice** in the **Project Call Voices** card of **Admin Dashboard > Settings > Call and SMS**. A **Project Owner** or **Project Admin** then chooses it in the **Call Voice** card under **More settings** in **Project Settings > Notifications > Notification Channels**, and a project that chooses none speaks with the installation's voice. Twilio charges the installation-wide account for each project's voice, so the switch starts off, and turning it off puts every project back on the installation's voice. OneUptime Cloud does not offer it: choose a voice with a project configuration of your own. Through the API, the voice is the project's `callVoice` field, which is refused while the switch is off. To set the switch from code, set `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` (`twilio.letProjectsChooseCallVoice` with Helm) to `true` or `false`: while it is set, the switch shows locked, with the variable's name, and changes only there.

### Voicemail on on-call calls

To Twilio, a call that voicemail picks up is answered, like one a person picks up. So each on-call call asks Twilio, in the background, whether a person or voicemail answered it, with [answering machine detection](https://www.twilio.com/docs/voice/answering-machine-detection): a person who picks up hears the page at once. A call that voicemail answers counts as not answered, as one that rings out does, and the page goes on as it does for a missed call. Once the greeting ends, OneUptime leaves a short message with what the call said. The call's log says whether a message was left, and so does the incident feed: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left."

Twilio charges for answering machine detection on each answered call it checks, on the account that places the call: the installation-wide account, or the project's own configuration. It is on for every project. To turn it off, switch off **Voicemail on On-Call Calls** under **More settings** in **Project Settings > Notifications > Notification Channels**: a call that voicemail answers then counts as answered, as before. **Send Test Call** and incoming calls are never checked. Like call outcomes, it needs Twilio to reach your server: see the next section.

## 3. Configure network access

Sending works with outbound access alone. Delivery updates, call outcomes, keypad acknowledgement and incoming calls need Twilio to reach your server.

```mermaid title="Outbound sends, inbound callbacks"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as Responder's phone
    O->>T: Send an SMS or<br/>start a call
    T->>P: SMS or voice call
    T-->>O: SMS delivery<br/>status callback
    P->>T: Presses 1 to acknowledge
    T-->>O: Keypad input callback
```

A private deployment needs DNS resolution and outbound HTTPS on TCP 443 to Twilio to submit SMS and calls. Twilio recommends allowing outbound HTTPS to `*.twilio.com` because its API addresses are dynamic; see [Twilio IP addresses](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses). Apply this to the OneUptime application workload's egress, including Kubernetes NetworkPolicies and external firewalls.

Inbound access depends on the feature:

| Feature | Does Twilio need to reach OneUptime? |
| --- | --- |
| SMS submission | No. Delivery status updates do need a callback. |
| A plain test voice call | No. OneUptime supplies the spoken instructions with the outbound API request. |
| Knowing whether an on-call call was answered | Yes. Twilio reports how each call ended, and whether a person or voicemail answered it, so the incident feed can say when a responder did not answer. Calls still go out without it. |
| Pressing 1 to acknowledge an on-call alert | Yes. Twilio submits the keypad input to OneUptime. |
| Incoming Call Policies | Yes. Twilio requests call instructions and reports dial results. |

These are the external paths, through OneUptime's Nginx gateway. The placeholders vary per notification:

| Method | Path | Purpose |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | SMS delivery status |
| POST | `/notification/call/status-callback/:callLogId/:token` | Call outcome |
| POST | `/notification/call/amd-callback/:callLogId/:token` | Whether a person or voicemail answered an on-call call |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | Keypad acknowledgement |
| POST | `/notification/incoming-call/voice` | Optional incoming-call instructions |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | Optional incoming-call routing results |
| POST | `/notification/incoming-call/ended` | Optional end of an incoming call |

OneUptime generates the SMS, call outcome and acknowledgement URLs automatically. Do not replace their tokens with a static webhook URL. For incoming calls, follow [Incoming Call Policies](/docs/on-call/incoming-call-policy), which configures the number's webhook when you attach a number.

Twilio requires [publicly reachable webhook URLs](https://www.twilio.com/docs/usage/webhooks/webhooks-overview). Use a publicly trusted TLS certificate and preserve the original host, protocol, path, query parameters, body, and `X-Twilio-Signature` header through proxies. Every callback in the table checks Twilio's signature, made with the auth token of the Twilio account that sent the SMS or placed the call: the project's Twilio configuration or the installation-wide account. The SMS delivery, call outcome and voicemail callbacks also check the token in their URL, and keypad acknowledgement the signed token in its query: the signature shows that a request comes from Twilio, and the token says which SMS or call it is about. A callback whose signature does not match is refused with a 403 and changes nothing. Do not expose tokens in shared logs or screenshots. See [Twilio webhook security](https://www.twilio.com/docs/usage/webhooks/webhooks-security).

> [!IMPORTANT]
> Twilio signs the exact URL it calls and every parameter it posts, so OneUptime refuses a callback that a proxy changed on the way, and SMS delivery statuses, call outcomes and keypad acknowledgement stop updating. Check that every proxy between Twilio and OneUptime passes on the path, the query string, the body and the `X-Twilio-Signature` header unchanged, without a redirect. OneUptime checks the signature against the URL that `HOST` and `HTTP_PROTOCOL` generate, and against the one that the request's `Host`, `X-Forwarded-Host` and `X-Forwarded-Proto` headers name, so it is enough for one of them to be the public URL Twilio called. When it refuses a callback, the server's log has a line whose message starts with `Twilio callback refused` and says why, without the tokens or the auth token, at every log level unless logging is turned off. Each kind of callback gets at most one such line a minute, with how many of that kind were refused, so a proxy that breaks every callback does not flood the log.

OneUptime Health in the Admin Dashboard says when Twilio's callbacks are refused or do not arrive, and so does the doctor. "Twilio callbacks refused" is one finding for each kind of callback OneUptime refused in the last day: keypad presses, call statuses, answering machine reports or SMS delivery statuses. It says how many were refused, when the last one was and why, without the tokens or the auth token, and it clears a day after the last refusal: a callback of that kind accepted since does not clear it, as one project's callbacks can still be refused while others' go through. "Twilio callbacks are not reaching this server" says that 10 or more SMS and calls sent through Twilio in the last day have waited more than 30 minutes for their status, and that no callback arrived after the newest of them was sent: the SMS stay at Sending and the calls at Calling. It clears once callbacks arrive again. Each is a warning, and something to fix while on-call calls go out through Twilio, since pressing 1 to acknowledge then does not work. A refused keypad press is always something to fix: it was a responder acknowledging. Refused callbacks point to a proxy that changes them, or to the host, the protocol or the auth token changing between a send and its callbacks, as the note above says. Callbacks that never arrive point to a server Twilio cannot reach: publish it as the next section shows. The support bundle holds the counts, for each kind of callback, and how many SMS and calls are still waiting.

### Publish callbacks from a private deployment

:::steps
1. Publish DNS for your OneUptime hostname, for example `oneuptime.example.com`, pointing to an internet-facing reverse proxy or load balancer. Allow inbound TCP 443 and configure a publicly trusted certificate with its complete chain. A private IP, internal-only DNS, or an administrator's VPN connection does not provide Twilio connectivity.
2. Give that gateway a network route to OneUptime's private ingress, directly or through your own site-to-site VPN/private link. Permit the upstream service port. A Kubernetes `ClusterIP` service needs a reachable ingress or another route from the gateway. Keep databases and other internal services private.
3. Publish only the callback paths you use from the table above. Forward them through OneUptime's Nginx gateway, which maps the external `/notification` prefix to the application. Keep `/api` on the keypad route. Preserve the HTTP method and request data; do not redirect to another URL. Preserve the public `Host` and set trusted forwarding headers for the public host and HTTPS scheme at your proxy.
4. Exempt these routes from browser SSO, CAPTCHA, and proxy login pages. Keep OneUptime's callback authentication enabled. Limit access to the private origin to the gateway and authorized internal clients.
5. Set `HOST=oneuptime.example.com` and `HTTP_PROTOCOL=https` in Docker Compose's `config.env`, or `host: oneuptime.example.com` and `httpProtocol: https` in Helm values. Apply the deployment change and wait for the application to restart. These settings generate URLs; they do not create DNS, certificates, or firewall rules. OneUptime has no separate Twilio callback hostname setting. If the hostname changes, update the webhook on existing Twilio phone numbers as well.
:::

The dashboard can remain on a private ingress: with split DNS, employees resolve the same hostname to that ingress over the corporate network or VPN, while Twilio resolves it to the gateway. Serve a certificate valid for that hostname on both paths. OneUptime's [Private Network Access settings](/docs/self-hosted/private-network-access) govern outbound requests to internal services; `ALLOW_PRIVATE_NETWORK_WEBHOOKS` does not publish an inbound endpoint.

### IP restrictions and deployments with no inbound access

Twilio's ordinary webhook source addresses change, so do not use SIP or media IP ranges as a callback allowlist. Eligible Twilio editions provide [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy). Confirm your edition's eligibility and supported products, and configure your firewall using Twilio's current published ranges; continue validating callbacks even when using it.

> [!WARNING]
> If policy forbids inbound connections, SMS submission and simple inline voice playback can work with outbound HTTPS. SMS delivery updates, call outcomes, keypad acknowledgement, and incoming call routing cannot work without reachable callbacks. A fully disconnected installation cannot use Twilio.

For development, Twilio's [webhook testing guide](https://www.twilio.com/docs/usage/webhooks/webhook-testing) describes using a public tunnel: forward it to a proxy permitting only the required routes, configure the resulting hostname as above, and stop it after testing. A tunnel still exposes inbound access.

## 4. Test delivery and callbacks separately

:::steps
1. From outside your corporate network and VPN, verify that the callback hostname resolves to the public gateway and serves a valid TLS certificate. A browser GET does not exercise these POST callbacks.
2. Use **Send Test SMS** and **Send Test Call** on the project's Twilio configuration. Confirm receipt on the destination phone. Both need permission to add Twilio configurations: **Project Owner**, **Project Admin**, or **Create Call and SMS** and **Read Call and SMS** in a custom role. One person can send 20 tests an hour, test pages included.
3. Configure the user's verified SMS/call contact and notification rules, then trigger a controlled on-call alert. Press 1 and confirm acknowledgement in OneUptime. If you use Incoming Call Policies, call the configured number and check its routing and call log.
4. Confirm SMS delivery status in OneUptime's [Notification Logs](/docs/notifications/notification-logs) and Twilio's message logs. An accepted send is not proof of delivery; [Twilio reports later status changes through callbacks](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status).
:::

For the installation-wide account, the test SMS on the Admin Dashboard's Server setup page waits up to 20 seconds for Twilio to say how the SMS ended. It says the SMS was delivered, or that it was not and why: for example, Twilio error 30034 when the sending number is not registered for A2P 10DLC, which US carriers require. When Twilio says nothing in that time, it says Twilio accepted the SMS, as before.

The Admin Dashboard also follows what Twilio's callbacks say of the installation-wide account's SMS and calls after Twilio accepted them. It says SMS is failing when five of them end undelivered within an hour for a reason of the sending number or the account, such as 30034, or when they end undelivered for no clear reason to three or more numbers. The reason gives Twilio's error code and what it means: for 30034, register the sending number for A2P 10DLC in the Twilio Console. One phone that is off or cannot receive SMS doesn't count. SMS reads as working again once an SMS from that number is delivered: SMS that Twilio keeps accepting don't end it. When the carriers where they were going refused them, as for 30034, the SMS delivered has to go to a number with the same country calling code, such as +1 for the US and Canada: one delivered to another country doesn't end it. SMS and calls through a project's own Twilio configuration never change what the Admin Dashboard says. Once a day, and within five minutes of the settings being saved, OneUptime also reads the installation-wide account from Twilio, without sending anything. When Twilio refuses its Account SID and Auth Token (Twilio error 20003), or says the account is suspended or closed, SMS and calls read as failing in Twilio's words until a later check or SMS goes through, and the Server setup page says when the credentials were last checked.

| Symptom | Where to look |
| --- | --- |
| Nothing is sent | Credentials, the number's capabilities, account restrictions and outbound connectivity. |
| Twilio refuses SMS with error 21606 | The number cannot send SMS. Add one that can to **Twilio SMS Phone Numbers**: see [Separate numbers for calls and SMS](#separate-numbers-for-calls-and-sms). |
| Calls or SMS go through another account than the project's | No configuration is the project default for them: the **Project Default** column says what each configuration is the default for. See [An account for SMS only, or calls only](#an-account-for-sms-only-or-calls-only). |
| The SMS or call arrives, but its status or the acknowledgement does not update | The callback URL and the public ingress logs. Twilio's [HTTP retrieval failure guidance](https://www.twilio.com/docs/api/errors/11200) helps diagnose unreachable callbacks, TLS problems, and HTTP errors. A 403 means OneUptime refused the callback: the server's log says why, in a line whose message starts with `Twilio callback refused`, at most once a minute for each kind of callback. OneUptime Health in the Admin Dashboard says when callbacks are refused or do not arrive. |

A successful test call alone does not verify callback access.

### When a project's configuration stops sending

SMS and calls to a project's members go through its default configuration and never fall back to the installation-wide account, so a configuration whose Twilio account refuses them, for example after its **Auth Token** was rotated or the account was suspended, stops them. OneUptime keeps how the messages sent through each project configuration went, and says when it stops working:

- The **Status** column of the **Twilio Config** table says **Failing**, since when, and what stopped: SMS, calls or both. For a Twilio error OneUptime knows, it says what the error means and what to do, and Twilio's own words and error code are under **Details**. Only a **Project Owner**, a **Project Admin**, or someone with **Read Call and SMS** in a custom role sees the column.
- **Setup Health** lists the configuration under **Pages Will Not Arrive**, and **Open Twilio Config** opens its table.
- The Project Owners get one email each time it starts failing.
- The panels that say whether pages can reach the project's members by SMS or call, such as the on-call guided setup, say they cannot, on OneUptime Cloud too.

A refusal of one recipient, such as a number that does not exist (Twilio error 21211), says nothing about the configuration and leaves it as it is. Twilio asking to slow down, an error on Twilio's side, or no answer from Twilio at all marks it failing only once that has lasted 15 minutes. The next SMS or call that goes out through it, a test included, clears all of this, and so does saving its account, Auth Token, numbers or what it is used for.

## 5. Verify team members' phone numbers

Adding a phone number for SMS or calls sends its verification code straight away, and the verify dialog opens. It shows when the code was sent and until when it works, and sends a new code when asked, at most once a minute. Nothing needs to be resent before verifying.

When no code can be sent, the dialog says why instead of claiming one was sent: for example, that no Twilio account is set up, until a project default configuration or the installation-wide configuration above exists. A number whose first code cannot be sent is not added, and the form shows the reason, such as Twilio refusing a destination country.

A number verified for SMS is also verified for calls, with no second code. Verifying by call does not verify SMS, because a number that takes calls, such as a landline, cannot always receive texts. If Twilio accepts a code that never arrives, the project's SMS log shows its delivery status.

The SMS with the code is in the language the person reads OneUptime in, as the call is, with the code at its end as plain digits. It fits in one SMS in every language: one written in Latin letters goes out in the GSM-7 alphabet, so a few accents, such as Spanish's ó, are left off, and one in another script, such as Russian or Japanese, in Unicode.

A master admin can let a page reach an SMS or call number that a **Project Owner** or **Project Admin** added for a teammate, before its owner verifies it: turn on **Allow paging admin-added phone numbers before verification** in the **Admin-Added Phone Verification** card under **More settings** in **Admin Dashboard > Settings > Call and SMS**. No code is then sent when such a number is added, and it can go on a step of the person's How to Reach Me without waiting, marked unverified until they verify it: see [Rules for a teammate](/docs/notifications/on-call-rules#rules-for-a-teammate). The switch starts off, and while it is off a page reaches a number only once its owner has verified it. OneUptime Cloud does not offer it.

## Next steps

:::cards
- [Incoming Call Policy](/docs/on-call/incoming-call-policy): Let callers reach your on-call engineers through a Twilio number.
- [Escalation Rules](/docs/on-call/escalation-rules): Decide who is paged at each level, by SMS, call or any other method.
- [SMS and Call Gateway](/docs/self-hosted/sms-and-call-gateway): Send SMS and calls through your own provider instead of Twilio.
- [SMTP](/docs/emails/smtp): Send email through your own mail server too.
- [Private Network Access](/docs/self-hosted/private-network-access): Let workflows and webhooks reach internal tools.
- [Notification Delivery Metrics](/docs/self-hosted/notification-delivery-metrics): Measure how many SMS and calls reach Twilio and the phone.
:::
