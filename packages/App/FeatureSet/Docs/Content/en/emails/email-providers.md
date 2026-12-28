# Email Providers

Send OneUptime's email through an email provider's HTTPS API instead of an SMTP server: Amazon SES, SendGrid, Mailgun, Postmark or Resend. A project picks one for an SMTP config, and a self-hosted installation can send all of its own email through one. The API is reached over HTTPS on port 443, so email still goes out from networks that block the SMTP ports, and each provider's key is stored encrypted.

:::cards
- [Amazon SES](#amazon-ses): An IAM access key, an IAM role in your AWS account or the server's own IAM role, and the Region your sender is verified in.
- [SendGrid](#sendgrid): An API key with Mail Send access.
- [Mailgun](#mailgun): An API key, the sending domain and its region.
- [Postmark](#postmark): The server's API token.
- [Resend](#resend): An API key with sending access.
- [Environment variables](#set-the-servers-email-with-environment-variables): Set a self-hosted server's email from Helm values or `config.env`.
- [Troubleshooting](#troubleshooting): What each provider's refusal means.
:::

## Choosing a provider

:::tabs
@tab Project
On **Project Settings > Notifications > Notification Channels**, open **More settings** and click **Create SMTP Config** in the **Custom SMTP Configs** card. On the **Provider** step, enter a **Name** and pick the provider. The next step asks for that provider's settings, and the **Sender** step for the **From Email** and **From Name**. Once saved, **Send Test Email** on the config's row checks that it works.
@tab Self-hosted instance
In the Admin Dashboard, open **Settings**, then **Notifications > Emails**. In the **Email Server Settings** card, click **Edit Server** and pick the provider as the **Email Server Type**. The provider's card appears below it, such as **Amazon SES Settings**: click its edit button, such as **Edit Amazon SES**, and fill in the provider's settings and the **Sender** step. Until it has everything it needs, the card says what is missing, and each email is refused with the setting to fill in. A server deployed from code can set them with environment variables instead: see [Set the server's email with environment variables](#set-the-servers-email-with-environment-variables).
:::

| Provider   | What it asks for                         | Where OneUptime sends                                    |
| ---------- | ---------------------------------------- | -------------------------------------------------------- |
| Amazon SES | Access Key ID, Secret Access Key, Region | `https://email.<region>.amazonaws.com` (SES API v2)      |
| SendGrid   | API Key                                  | `https://api.sendgrid.com/v3/mail/send`                  |
| Mailgun    | API Key, Domain, Region                  | `https://api.mailgun.net` or `https://api.eu.mailgun.net` |
| Postmark   | Server API Token                         | `https://api.postmarkapp.com/email`                      |
| Resend     | API Key                                  | `https://api.resend.com/emails`                          |

Every email goes with its text part and its images (OneUptime's logo, screenshots) as inline attachments. When a provider limits how fast you send, or fails on its own side, OneUptime tries again after the wait the provider asks for; any other refusal is kept in the notification logs, with what the provider said.

## Amazon SES

:::steps
### Verify the sender

In the [Amazon SES console](https://console.aws.amazon.com/ses/), in the Region you will send from, verify the address you send from or its domain under **Identities**. While your account is in the SES sandbox, verify each recipient too, or request production access.

### Create an access key

Create an IAM user for OneUptime with a policy that allows `ses:SendEmail` on your identity, then create an access key for it:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "ses:SendEmail",
      "Resource": "arn:aws:ses:us-east-1:123456789012:identity/example.com"
    }
  ]
}
```

A self-hosted installation on AWS can skip the key and [sign in with the server's IAM role](#sign-in-with-the-servers-iam-role) instead, with the same policy. A project's config can skip it too, and [sign in with an IAM role in your AWS account](#sign-in-with-an-iam-role-in-your-aws-account).

### Fill in the Amazon SES step

Keep **Access Key** as the **Authentication Type**, and enter the **Access Key ID**, the **Secret Access Key** and the **Region** your identity is verified in, such as `us-east-1`.
:::

### Sign in with the server's IAM role

A self-hosted installation can send its own email as an IAM role, with no access key stored in OneUptime: on AWS, the role AWS gives the server; anywhere else, a role it signs in to with IAM Roles Anywhere. The credentials expire within hours, and OneUptime fetches new ones before they do. This is for the server's own email only: the server's role is the server's own AWS identity, not a project's. A project's Amazon SES config signs in with an access key, or with [an IAM role in your AWS account](#sign-in-with-an-iam-role-in-your-aws-account).

Give the role the policy above, then run OneUptime as it:

:::tabs
@tab Amazon EKS
With IAM roles for service accounts, create the role with a trust policy for your cluster's OIDC provider, and have the Helm chart create a service account with the role's ARN. OneUptime's app and worker pods run as it:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

With EKS Pod Identity, create a pod identity association between the role and that service account instead, and leave out the annotation.
@tab Amazon ECS
Set the role as the **Task role** of OneUptime's task definition.
@tab Amazon EC2
Attach the role to the instance as its instance profile. With OneUptime in Docker on the instance, raise the instance metadata's hop limit to 2, so the containers can reach it:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
Off AWS, on your own servers or in another cloud, the server signs in as a role through IAM Roles Anywhere, which trades an X.509 certificate for the role's credentials. In IAM Roles Anywhere, create a trust anchor for your certificate authority and a profile for the role. Then put AWS's credential helper, `aws_signing_helper`, in a folder with the certificate, its private key and an AWS config file whose profile runs the helper as its `credential_process`:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

With Docker Compose, mount the folder read-only and name the file and the profile in `docker-compose.override.yml`, next to `docker-compose.yml`:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

With the Helm chart, mount the config, the certificate and its key from a Secret with `extraVolumes` and `extraVolumeMounts`, set `AWS_CONFIG_FILE` and `AWS_PROFILE` with `extraEnv`, and put the helper in an image built on OneUptime's: a Secret holds at most 1 MB. OneUptime runs the helper with no shell, by its full path, for at most 30 seconds, and only from a config file it cannot change: one it could write is refused.
:::

Then, in the Admin Dashboard, click **Edit Amazon SES**, pick **This Server's IAM Role** as the **Authentication Type**, and enter the **Region**. Saving it removes any access key stored before.

OneUptime looks for the server's credentials where the AWS SDKs do, in this order: `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` in its environment, the AWS profile that `AWS_PROFILE`, `AWS_CONFIG_FILE` or `AWS_SHARED_CREDENTIALS_FILE` names (its keys, or its `credential_process`), a web identity token (`AWS_ROLE_ARN` and `AWS_WEB_IDENTITY_TOKEN_FILE`), the container credentials endpoint of Amazon ECS and EKS Pod Identity, then the EC2 instance metadata service (IMDSv2). With none of the three set, OneUptime reads no AWS config file.

### Sign in with an IAM role in your AWS account

A project's Amazon SES config can sign in with an IAM role in your own AWS account, so no key is stored in OneUptime. OneUptime signs in to the role with its own AWS identity and an external ID that only your project's email uses, and each session lasts an hour. Give the role the policy above, and a trust policy that lets OneUptime's AWS account in with that external ID:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": { "AWS": "arn:aws:iam::123456789012:root" },
      "Action": "sts:AssumeRole",
      "Condition": {
        "StringEquals": {
          "sts:ExternalId": "oneuptime-0123456789abcdef0123456789abcdef"
        }
      }
    }
  ]
}
```

On the config's **Amazon SES** step, pick **IAM Role in Your AWS Account** as the **Authentication Type**. Under the **Role ARN**, **Set Up the Role in AWS** shows your project's **External ID** and this trust policy with OneUptime's account and your ID in it, ready to copy. Create the role with it, enter its **Role ARN** and the **Region**, then click **Send Test Email** on the config's row. Saving the role removes any access key stored before.

OneUptime checks the role before it sends through it, and never signs in to:

- A role whose trust policy does not require your project's external ID: any project that knows its ARN could send email through your account. Add the `sts:ExternalId` condition and send a test email, which checks the role again at once. The check runs about once a day, and shows in the role's CloudTrail as an `AccessDenied` for `sts:AssumeRole`.
- A role in OneUptime's own AWS account, whatever its trust policy says. To send the server's own email through the account it runs in, use [the server's IAM role](#sign-in-with-the-servers-iam-role) instead.

The external ID is your project's own, and is not a secret. Cloud Connect's IAM roles use another one, so a role made for one is never signed in to by the other. A server with no AWS identity of its own, neither a Cloud Connect access key nor AWS credentials, cannot sign in to a role, and the step says so.

## SendGrid

In SendGrid, open **Settings > API Keys** and create a key with **Mail Send** access, and verify the address you send from (Single Sender Verification) or its domain (Domain Authentication). Enter the key as the **API Key** on the **SendGrid** step.

## Mailgun

In Mailgun, add and verify your sending domain, such as `mg.example.com`, then create a sending key for it, or use your account's API key. On the **Mailgun** step, enter the **API Key** and the **Domain**, and pick the **Region** the domain was created in: `EU` for a domain in Mailgun's EU region, `US` for the others. The **From Email** must be an address at that domain. A sandbox domain sends only to its authorized recipients.

## Postmark

In Postmark, open the server that sends, then its **API Tokens** tab, and copy the server API token: an account token does not send. Enter it as the **Server API Token** on the **Postmark** step. The **From Email** must be a confirmed sender signature, or an address at a verified domain. Until Postmark approves your account, it sends only to addresses at your own domain.

## Resend

In Resend, add and verify your domain under **Domains**, then create an API key with sending access under **API Keys**. Enter it as the **API Key** on the **Resend** step, with a **From Email** at your verified domain. Resend's own test domain sends only to your own address.

## Set the server's email with environment variables

A self-hosted server deployed from code can come up sending email, with nothing to set up by hand: set its email with environment variables, from Terraform or whatever deploys OneUptime. Once `GLOBAL_EMAIL_SERVER_TYPE` is set, the server sends its own email the way the variables describe. The settings saved in the Admin Dashboard under **Settings**, then **Notifications > Emails**, are not used, and that page shows these read-only, each field with the variable that sets it. Leave `GLOBAL_EMAIL_SERVER_TYPE` empty to set email up in the Admin Dashboard instead. A project's SMTP configs are not affected.

| Variable | Helm value | What it holds |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` or `resend`. Setting it is what makes OneUptime read the other variables |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | The address every email comes from |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | The name every email comes from. Required for `custom-smtp` and `sendgrid` |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (also when empty), or `microsoft-graph` to send through Microsoft Graph with the OAuth app |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | The mail server, such as `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | Its port, such as `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` to send only over an encrypted connection with a valid certificate, or `false` (also when empty) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (also when empty), `oauth` or `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | The mailbox to sign in as, also for `oauth`. Leave it and the password empty to send without signing in |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`, or a Secret named in `email.existingSecret.name` | Its password |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (also when empty) or `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | The OAuth app's client ID |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`, or a Secret named in `email.existingSecret.name` | Its client secret; for `jwt-bearer`, its private key in PEM format |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | Its token URL |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | Its scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`, or a Secret named in `email.existingSecret.name` | SendGrid's API key |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (also when empty), or `server-iam-role` to sign in as the server's IAM role |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | The access key ID |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`, or a Secret named in `email.existingSecret.name` | Its secret access key |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | The Region your sender is verified in, such as `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`, or a Secret named in `email.existingSecret.name` | Mailgun's API key |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | The sending domain, such as `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (also when empty) or `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`, or a Secret named in `email.existingSecret.name` | Postmark's server API token |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`, or a Secret named in `email.existingSecret.name` | Resend's API key |

Only the variables the server type reads are used: the `GLOBAL_EMAIL_SMTP_` ones for `custom-smtp`, and a provider's own for that provider. The server's log and the Admin Dashboard name any other that is set, as unused.

With Helm, set them under `email` in your values. To keep the password or key out of the values Helm stores with every release, put it in a Secret of your own and name that Secret in `email.existingSecret.name`. The chart reads it from the key named in `email.existingSecret.key`, or else from the key named for it: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` or `resendApiKey`.

```bash
kubectl create secret generic oneuptime-email --namespace oneuptime \
  --from-literal=smtpPassword=YOUR_SMTP_PASSWORD
```

```yaml
email:
  serverType: custom-smtp
  fromEmail: alerts@example.com
  fromName: OneUptime
  smtp:
    host: smtp.example.com
    port: 587
    requireTls: true
    username: alerts@example.com
  existingSecret:
    name: oneuptime-email
```

The chart refuses other `email` values without `email.serverType`, settings without the password or key they read, a password or key given both in the values and in a Secret, and a Secret the settings read nothing from. With Terraform, set the same values on a `helm_release`, the password or key as a sensitive value.

With Docker Compose, set the `GLOBAL_EMAIL_` settings in `config.env`, then run `npm run start` to recreate the containers.

OneUptime reads the variables when it starts. If one is wrong, such as a port that is not a number or a missing password, the server sends no email until it is fixed; the server's log, the Admin Dashboard's email settings and the checklist at `/admin/setup` name the variable. Passwords and keys are never shown. To change the settings, change the variables and restart OneUptime: the Admin Dashboard does not change them.

## See what the server sent

On a self-hosted server, **Settings > Notifications > Emails** in the Admin Dashboard ends with the **Email Log** card. It lists every email the server sent through its own settings that belongs to no project, such as a password reset, a sign-in link or an invitation, and every email it failed to send, a project's too: who it went to, when, what it was, and what the mail service answered.

- Turn on **Failed emails only** to see only the emails that did not go out.
- A project's email that went out is in that project's own logs, not here. One sent through a project's own mail server never is.
- The log never keeps the message itself, because a password reset or a sign-in link lets whoever holds it in. A link in a subject is kept as `[link]`.
- Only master admins can read it. Each email is kept for 30 days.

## Read bounces and spam complaints

A mail service taking an email is not the email arriving: a mailbox deleted after its owner left bounces it later, and a subscriber who no longer wants status page emails marks one as spam. Point the server's mail service at OneUptime and it reads both:

- The email's row in its project's **Email Log** moves from **Success** to **Delivered**, **Bounced**, with what the recipient's mail server answered, or **Marked as Spam**.
- A bounced address joins **Addresses the mail server refused** on **Settings > Notifications > Emails**, and leaves it once an email to it is delivered.
- **OneUptime Health > Delivery** counts each bounce as an email that was not delivered, with its SMTP reply code.
- An on-call page's email that bounced is written on the page as not delivered: the on-call policy can then page its next level at once, and an address whose last pages bounced no longer counts as reaching its person. See [How the levels page people](/docs/on-call/escalation-rules#how-the-levels-page-people).
- The **Bounces and Spam Complaints** card on **Settings > Notifications > Emails** shows the last 24 hours' bounce and complaint rates. OneUptime Health warns when the complaint rate passes 0.1% or the bounce rate reaches 5% (at least five bounces), the rates Amazon SES reviews an account at, and says to fix it at 0.5% and 10%, where SES may pause the account and every email fails.

Only the server's own mail service is read. An email sent through a project's own mail server, through Microsoft Graph, or before this was set up keeps **Success**. An email that the mail service did not send, or stopped trying to deliver (a full mailbox, an address on its suppression list), moves to **Error**, with the service's reason. It counts as not delivered and not as a bounce, and its on-call page is written as not delivered too. While the mail service still tries, nothing changes.

To set it up, copy the mail service's address from **Event URLs** on the card, such as `https://oneuptime.example.com/api/notification/email/events/sendgrid`, then:

| Mail service | In the mail service | Save under **Edit Email Events** |
| --- | --- | --- |
| Amazon SES | Create an SNS topic, and send the identity's or configuration set's bounce, complaint and delivery notifications to it. With a configuration set, choose **Rejects** too. Save its ARN here first, then subscribe the address to the topic over HTTPS: OneUptime confirms the subscription. | The topic's ARN, in **Amazon SNS Topic ARNs**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: the address as the Post URL, with Delivered, Bounced, Dropped and Spam Reports, and **Signed Event Webhook Requests** on. | The **Verification Key** SendGrid shows. |
| Mailgun | **Sending > Webhooks**: the address for Delivered Messages, Permanent Failure and Spam Complaints. | The **HTTP webhook signing key**. |
| Postmark | The server's **Webhooks**: the address with a username and password of your own in it, such as `https://name:password@oneuptime.example.com/...`, for Delivery, Bounce and Spam Complaint. | The same username and password. |
| Resend | **Webhooks**: the address, for `email.delivered`, `email.bounced`, `email.suppressed`, `email.failed` and `email.complained`. | The webhook's **Signing Secret**, starting with `whsec_`. |

An event that is not signed with what you saved is refused, and so is every event of a mail service with nothing saved: the server's log says why, once a minute. Mailgun's signing key, Resend's signing secret and the Postmark password are stored encrypted. SendGrid's verification key is a public key, and a topic's ARN is not a secret.

## Be told when email or the probes stop

When the server's email stops working, every global probe stops reporting, a global probe falls behind (its monitors checked, or its network devices polled, less often than set), or the App replicas stop handing the probes their work (they answer most probe requests for it busy, for minutes), OneUptime tells the master admins, and once more when it is right again. A server whose probes are all custom ones is told of the App replicas too. Choose where in the **Outage Notifications** card, under **OneUptime Health** in the Admin Dashboard:

- **Push to Master Admins' Devices** sends a push notification to every device a master admin signed in to the OneUptime app on. It is on until you turn it off.
- **Text This Number** sends an SMS through the server's own SMS settings.
- The **Admin Notification Email** hears about everything but email itself.
- When none of these takes a message, such as on a new server whose push reaches no device yet, each master admin's own email address gets it, unless it is about email.

A message never goes through the channel that stopped, so a message about email never goes by email, and never through a channel the server can't send through right now. That a thing works again is told at OneUptime's next look, within 5 minutes. Any other change waits until an hour after the last message about the same thing, and a thing that stays broken is told once a day, with for how long. Project members are told only when their project is added under **Alert Destinations**, below.

A message about the App replicas names them, says for how long they have refused the probes their work, and how many probes they refused. They are said to hand the work out again only once none has refused for half an hour, so a replica that keeps stopping and starting is told of once. OneUptime Health in the Admin Dashboard lists them under **Probe scheduling**, with when they began, in your time zone and on your clock.

A [custom notification channel](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering) that is on and stops delivering pages is told of too, the **Admin Notification Email** included, and once more when the channels deliver again. The message names the channel and why, such as HTTP 503, never its URL.

OneUptime tells them too, the same way, when a global Runner stops heartbeating. The message names the one that went offline, or says how many did, and whether runbook steps still run on another global Runner. A global Runner counts as offline once it has not heartbeated for 5 minutes, never for the minutes OneUptime itself was down, and as back once it heartbeats again, 6 minutes after it went offline at the soonest, so one that keeps stopping and starting is told of once. See [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating).

OneUptime tells them too, the same way, when a global probe stops reporting while another still reports, and once more when they all report again. The message names the probe, says for how long it has not reported, and how many of its monitors no other probe checks. A global probe counts as stopped once it has not reported for 3 minutes, never for the minutes OneUptime itself was down, and each one is named once when it stops, then once a day while it stays stopped. One that no monitor uses and that stopped more than 30 days ago is not told of at all. OneUptime Health in the Admin Dashboard names each one, with when it last reported, in your time zone and on your clock. See [Diagnosing a Disconnected Probe](/docs/probe/custom-probe#diagnosing-a-disconnected-probe).

The server's own SMS, phone calls, push notifications, WhatsApp and Telegram are told of too when they stop going out, never through the one that stopped. A message about SMS or calls gives Twilio's error code and what it means.

The server's own Slack and Microsoft Teams apps are told of too when one stops working for every project, such as when Slack refuses the Slack app's client ID or secret, or the Microsoft Teams app's client secret expired. Only an app that worked before is told of: one not set up, only partly set up or that never worked stays a finding in OneUptime Health. The message says what stopped the app, never a secret, and another says when it works again. See [When OneUptime Health says the Slack app does not work](/docs/self-hosted/slack-integration#when-oneuptime-health-says-the-slack-app-does-not-work) and [When OneUptime Health says the Microsoft Teams app does not work](/docs/self-hosted/microsoft-teams-integration#when-oneuptime-health-says-the-microsoft-teams-app-does-not-work).

A backup that fails, or none made for a week, is told of too, as **Server Setup** in the Admin Dashboard says it, and so is anything else OneUptime Health finds to fix: once two checks have seen it, once a day while it stays, and once it is fixed, with how long it lasted. When the Enterprise Edition's scheduled backups stop, the message says why, and when a master admin turned them off it is sent once, not every day. What a capacity email already told every master admin is not emailed to them again.

Under its choices, the card lists everything it tells, when it last did, and where its next message goes. It says how many devices push reaches, and warns when nobody would be told that email stopped. **Send Test** sends a test through every way chosen, and says what each did.

When OneUptime itself stops, or its PostgreSQL does, no outage notification goes out. To hear of that, [have it send a heartbeat](/docs/self-hosted/monitor-oneuptime#before-you-start) to another OneUptime or to OneUptime Cloud.

### A weekly summary

On Monday mornings, between 08:00 and 09:00 server time, each master admin and the **Admin Notification Email** get one email that sums up the week of OneUptime Health:

- each day's health score: the share of its checks with nothing to fix;
- what is still open, and what opened and cleared in the week, what needs fixing first and then the longest: five of them, each with a link to the page it is fixed on, and a link to OneUptime Health for the rest;
- what runs out within 30 days at its rate, such as a ClickHouse disk or Valkey's memory;
- a newer release of OneUptime, when one is out.

It is sent only when there is something to say: a week with nothing open, nothing that opened or cleared and nothing running out sends nothing. To stop it, turn **Weekly Health Digest** off on the **Outage Notifications** card. Until a master admin chooses, it is on for a self-hosted server and off on OneUptime Cloud.

### Send them somewhere else too

Under **Alert Destinations**, below the **Outage Notifications** card, add up to 10 places every outage notification also goes, so the people who look after OneUptime hear of it where they already work:

- **Webhook**: each event is posted as JSON to the URL, signed with a shared secret. See [A webhook's events](#a-webhooks-events).
- **Slack** and **Microsoft Teams**: a channel's incoming webhook, or the URL of a Teams workflow that posts to one. The message says what the email says, with links to OneUptime Health and to the guide.
- **PagerDuty**: the Events API v2 integration key of a service, in the US or EU region. Each thing opens one incident, resolved when it is over.
- **Opsgenie**: the key of a team's API integration, in the US or EU region. Each thing opens one alert, closed when it is over.
- **Another OneUptime or OneUptime Cloud**: its URL and an API key of the project to open alerts in.
- **A project on this server**.

A destination hears what needs fixing, and when it is over. A warning that a limit is near, such as a disk that is 80% full, goes to the master admins alone, by email.

Prefer another OneUptime or OneUptime Cloud to a project on this server. When this server is down, a project on it is down too, and it pages its on-call through this server's own email, SMS, calls and push. So a project on this server is never sent a message about what would stop it paging: this server's email, SMS, calls, push, WhatsApp, Telegram, Microsoft Teams app, custom notification channels, background work, Valkey or PostgreSQL connections.

A OneUptime project gets an alert for each thing, at the project's most severe alert severity that is not archived, labelled `oneuptime-server`, so the project's alert on-call rules can page whoever they name for that label. Give an on-call policy's ID to page that policy too. The alert is resolved when the thing is over. When somebody resolves it before that, the next reminder, a day later at the latest, opens a new one. The API key of a project on another OneUptime needs the permissions **Project Member** and **Create Label**, the second to make the label.

A destination that does not take a message keeps no other from getting it. When one destination took it, the master admins' own email does not get it. A resolve that a destination does not take is sent again 5 minutes later. **Send Test** on a destination's row sends it a test, resolved at once where it opens an incident or an alert, and says whether it arrived and, if not, what the receiver answered. It also says when an alert had to be opened without its label or without its on-call policy, because that is archived or gone. Such an alert may page nobody, so the master admins' own email gets the message too.

When you delete or switch off something that is broken, such as a global probe, it is over too: each destination resolves what it has open about it and says why. Nobody is told that it works again.

#### A webhook's events

Each event is a `POST` of JSON:

```json
{
  "event": "opened",
  "findingKey": "clickhouse-disk-default",
  "level": "fix",
  "title": "ClickHouse disk",
  "words": "The disk default is 93% full.",
  "fix": "Give the disk more space, or turn on automatic pruning.",
  "adminUrl": "https://oneuptime.example.com/admin/health/clickhouse",
  "guideUrl": null,
  "server": "oneuptime.example.com",
  "at": "2026-12-05T10:00:00.000Z",
  "openedAt": "2026-12-05T09:50:00.000Z"
}
```

- `event` is `opened`, `reminder` (once a day while the thing lasts), `cleared` or `test`.
- `findingKey` names the thing: a finding of OneUptime Health, or `outage:` and what stopped, such as `outage:email`.
- `level` is `fix` or `warn`. `fix` says what to do, and is empty when `words` says it.
- `adminUrl` opens the page where the thing is fixed, or OneUptime Health. `guideUrl` opens its guide, or is `null`.
- The `X-OneUptime-Event` header names the event too, such as `server-alert.opened`.
- The `X-OneUptime-Signature` header is `sha256=` and the HMAC-SHA256 of the body, in hex, keyed with the shared secret. Check it against the body as it arrived before you act on the event:

```javascript
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" +
    crypto.createHmac("sha256", secret).update(rawBody).digest("hex");

  return (
    typeof signatureHeader === "string" &&
    signatureHeader.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(signatureHeader), Buffer.from(expected))
  );
}
```

Answer with a 2xx once you have the event. A receiver that answers 429 or a 5xx is sent it again, at most twice, after 1 second and then 2, or after its `Retry-After` when it gives one, up to 5 seconds.

## Troubleshooting

A test email that does not go says why. For any other email, open the **Email** tab of **Project Settings > Notifications > Notification Logs** and select **View Status Message** on its row.

:::details "Amazon SES needs a verified identity in …"
The **From Email**, or its domain, is not verified in the Region set on the config, or the account is in the SES sandbox and the recipient is not verified. Verify it in that Region, or request production access.
:::

:::details "Amazon SES does not recognize the access key" or "did not accept the request's signature"
Check the **Access Key ID**, that the key is active in IAM, and that the **Secret Access Key** is the one created with it. A signature is also refused when the server's clock is wrong.
:::

:::details "The access key may not send with Amazon SES"
The IAM user's policy does not allow `ses:SendEmail` on your identity. Add the policy above.
:::

:::details "This server has no AWS credentials"
The server signs in with its IAM role, but AWS gives it none. Run it as the role, as [Sign in with the server's IAM role](#sign-in-with-the-servers-iam-role) shows, then restart OneUptime's pods or tasks: a pod gets its role's settings when it starts. In Docker on Amazon EC2, the message also says when the instance metadata's hop limit is too low.
:::

:::details "This server's IAM role may not send with Amazon SES" or "did not let this server assume the role"
The role's policy does not allow `ses:SendEmail` on your identity: add the policy above. Or, on Amazon EKS, the role's trust policy does not allow `sts:AssumeRoleWithWebIdentity` for your cluster's OIDC provider and OneUptime's service account.
:::

:::details "This role lets OneUptime sign in without this config's external ID" or "This role is in this OneUptime's own AWS account"
OneUptime does not send through the role, as [Sign in with an IAM role in your AWS account](#sign-in-with-an-iam-role-in-your-aws-account) says. Add the `sts:ExternalId` condition that the config's **Set Up the Role in AWS** shows to the role's trust policy, or create the role in your own AWS account, then send a test email.
:::

:::details "Mailgun has no domain … in its US region"
The domain is not in the region the config sends to. Check the **Domain**, and set the **Region** to `EU` if the domain was created there.
:::

:::details "is not a confirmed sender signature in Postmark" or "is not a verified domain in Resend"
Confirm the **From Email** as a sender, or verify its domain, in the provider's dashboard.
:::

:::details "did not accept the API key" or "did not accept the server API token"
Check the key on the config: SendGrid's needs Mail Send access, Mailgun's sending key works only for its own domain, Postmark needs the server's token, and Resend's needs sending access.
:::

## Next steps

:::cards
- [SMTP](/docs/emails/smtp): Send through your own mail server or Microsoft 365 instead.
- [Subscribers & Announcements](/docs/status-pages/subscribers): Send a status page's subscriber email through a project's SMTP config.
:::
