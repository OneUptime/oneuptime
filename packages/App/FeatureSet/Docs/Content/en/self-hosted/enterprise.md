# Enterprise Edition

OneUptime is built from one repository and ships in two editions:

- **Community Edition**: the whole monitoring, incident and observability platform, including SAML and OpenID Connect single sign-on, open source under the Apache License 2.0 and free to self-host at any scale.
- **Enterprise Edition**: the Community Edition plus the enterprise modules in the repository's [`ee/`](https://github.com/OneUptime/oneuptime/tree/main/ee) directory. Those modules add SCIM provisioning, governance and instance-administration features. They are licensed under the [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), and production use needs an Enterprise license for your number of users.

The two editions are separate container images. The Community image contains no code from `ee/`. OneUptime Cloud runs the Enterprise Edition, and on the cloud your plan decides which of these features you get.

```mermaid title="One repository, two images"
flowchart TB
    Core["Everything outside ee/<br/>Apache License 2.0"]
    Modules["The ee/ modules<br/>OneUptime Enterprise License"]
    Community["Community image<br/>APP_TAG=release"]
    Enterprise["Enterprise image<br/>APP_TAG=enterprise-release"]
    Core --> Community
    Core --> Enterprise
    Modules --> Enterprise
```

> [!NOTE]
> **Single sign-on is in every edition.** SAML and OIDC sign-in for projects and status pages, global SSO and "Require SSO to sign in" are part of the Community Edition, and no license state switches them off.

This page covers what each edition includes, how to run the Enterprise Edition, how licensing works, and what happens when you switch editions.

:::cards
- [Compare the editions](#what-each-edition-includes): What the Enterprise Edition adds.
- [Run the Enterprise image](#running-the-enterprise-edition): One setting, on Kubernetes or Docker Compose.
- [Activate a license](#licensing): Online with a key, or offline with a signed token.
- [When a license lapses](#when-a-license-expires-or-is-missing): What stops, what never does, and how it comes back.
:::

## What each edition includes

| Feature | Community | Enterprise | OneUptime Cloud |
| --- | --- | --- | --- |
| Monitoring, alerts, incidents, on-call, status pages, logs, metrics, traces, exceptions, dashboards, workflows, AI features, API and Terraform | Yes | Yes | Every plan |
| Password sign-in, two-factor authentication, teams, built-in roles and API keys | Yes | Yes | Every plan |
| [SAML SSO and OpenID Connect](/docs/identity/sso) for project sign-in | Yes | Yes | Scale plan and above |
| SAML SSO and OpenID Connect for private status page sign-in | Yes | Yes | Scale plan and above |
| [Global (instance-wide) SSO and OIDC](/docs/identity/global-sso) | Yes | Yes | Not applicable |
| [SCIM provisioning](/docs/identity/scim) for projects and status pages | No | Yes | Scale plan and above |
| Team compliance settings | No | Yes | Scale plan and above |
| Audit logs | No | Yes | Enterprise plan |
| Retention overrides: retention by telemetry type (logs, traces, metrics, profiles, with rules by log severity and trace status), and per-service and per-resource retention | No | Yes | Scale plan and above |
| Custom roles: sets of permissions you name once and give to teams and API keys | No | Yes | Scale plan and above |
| IP allowlists for status pages, public dashboards and forms | No | Yes | Scale plan and above |
| Status page access controls: how long readers of a private status page stay signed in, and who can subscribe | No | Yes | Scale plan and above |
| Hiding "Powered by OneUptime" on status pages | No | Yes | Scale plan and above |
| Admin **OneUptime Health** dashboards: instance overview, background queues, PostgreSQL, Valkey, ClickHouse cluster and telemetry ingestion | No | Yes | Not applicable |
| Admin **Query Console** | No | Yes | Not available |
| PostgreSQL and Valkey (Redis) health alerts | No | Yes | Not applicable |
| [Backups](/docs/installation/backups) of PostgreSQL and ClickHouse to storage you own, on a schedule, with restore | No | Yes | Not applicable |
| [Custom notification channels](/docs/self-hosted/custom-notification-channels): page people through your own service, such as your company's app | No | Yes | Not applicable |
| [Session length](/docs/self-hosted/session-length): how long people stay signed in, and how long without using OneUptime | No | Yes | Not applicable |
| [Help and Support](/docs/self-hosted/help-and-support): point support email, chat, help links, feedback, mobile app prompts and sign-in messages at your own team | No | Yes | Not applicable |
| ClickHouse capacity view, capacity alerts and automatic disk pruning | Yes | Yes | Not applicable |
| OneUptime Health: what needs attention, capacity with email alerts, outage notifications and the Health log | Yes | Yes | Not applicable |
| Migration status, support bundle, diagnostic logs, global probes, PostgreSQL lock waits, why background jobs failed, what needed attention and when, and what changed on the server, in the Admin Dashboard | Yes | Yes | Not applicable |
| Enterprise license, seat and instance management | No | Yes | Not applicable |

Single sign-on includes "Require SSO to sign in" for projects, private status pages and the whole instance, in both editions.

Every edition has the project's default telemetry retention, on **Project Settings > Telemetry & APM > Data Retention**. Retention overrides are what the Enterprise Edition adds on top of it.

On OneUptime Cloud, a paid feature can always be switched off, on any plan. A retention override a trial (or a move to a lower plan) left set keeps applying to new telemetry, so below the Scale plan the retention pages show it under the upgrade card with a **Remove Override** button. Removing it works on every plan; setting one again needs the Scale plan. Telemetry already stored keeps the retention it was stored with. In the same way, **Project Settings > Security > SSO** shows the **Require SSO to Sign In** switch under its upgrade card while the project still requires SSO, so it can be turned off.

Custom roles, IP allowlists, status page access controls and a hidden "Powered by OneUptime" line work the same way: whatever a trial or a lower plan left set keeps applying, and its settings show it under the upgrade card with a button to remove it.

"Not applicable" rows are instance-administration features. On OneUptime Cloud, OneUptime operates the instance for you.

## Running the Enterprise Edition

Both editions use the same configuration, databases and data. Switching editions changes the image you run and nothing else. No migration is needed in either direction.

:::tabs
@tab Kubernetes
Set the image type in your `values.yaml`:

```yaml title="values.yaml"
image:
  type: enterprise-edition
```

Then upgrade as usual:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

The chart then pulls the `enterprise-` variant of every image tag, for example `oneuptime/app:enterprise-release`, or `enterprise-<version>` when you pin `image.tag`. Set `image.type: community-edition` (the default) to run the Community Edition.
@tab Docker Compose
Set `APP_TAG` in your `config.env`:

```bash title="config.env"
APP_TAG=enterprise-release
```

Use `enterprise-<version>` to pin a release. Then pull the images and restart:

```bash
npm run update
```

To go back to the Community Edition, set `APP_TAG=release` **and** `IS_ENTERPRISE_EDITION=false`. While `IS_ENTERPRISE_EDITION=true`, `npm run update` moves `APP_TAG` back to `enterprise-release`, and the Community image refuses to start.
:::

### `IS_ENTERPRISE_EDITION` is deprecated

The image you run decides the edition. `IS_ENTERPRISE_EDITION` no longer turns enterprise features on, and it will be removed in a future release. You can leave it unset.

Setting `IS_ENTERPRISE_EDITION=true` on the Community image does **not** enable enterprise features. The App **refuses to start** instead, so an upgrade that lands on the Community image can never silently stop SCIM provisioning (deprovisioning included) and audit logging. The error tells you what to set: `APP_TAG=enterprise-<version>` to keep the Enterprise Edition, or `IS_ENTERPRISE_EDITION=false` to run the Community Edition. With Helm this cannot happen: the chart derives the variable from `image.type`.

`ONEUPTIME_EDITION=community` makes the Enterprise image run as the Community Edition. This is useful for trying a downgrade before you make it. The Enterprise image sets `ONEUPTIME_EDITION=enterprise` itself; do not override it with anything other than `community`.

## Licensing

The repository's root [`LICENSE`](https://github.com/OneUptime/oneuptime/blob/main/LICENSE) file sets out which license covers what: everything in the `ee/` directory is under the [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), third-party components keep the licenses their owners provide them under, and everything else is under the Apache License 2.0.

A new Enterprise Edition install runs as a **14-day trial**, counted from the first time the install starts the Enterprise Edition. The trial is for evaluation: production use of the Enterprise Edition needs a subscription under the OneUptime Enterprise License. Activate a license before the trial ends: after it, SCIM, audit logging and retention overrides stop and enterprise configuration becomes read-only (see [When a license expires or is missing](#when-a-license-expires-or-is-missing)). To get a license, contact [sales@oneuptime.com](mailto:sales@oneuptime.com).

The license is managed on **Admin Dashboard > Settings > License**, where master admins add, refresh and replace it. Nobody else can change it. The **edition label**, in the Admin Dashboard header and in the footer of the Dashboard, only shows where the license stands: its status and, for master admins, the seat usage and a **Manage license** button that leads to that page.

OneUptime Enterprise bought on AWS Marketplace, Microsoft Marketplace or Google Cloud Marketplace needs no license key: the marketplace subscription licenses it, and bills each user by the hour. See [Cloud Marketplaces](/docs/installation/cloud-marketplaces).

### Your license page

When OneUptime issues your license, it emails each of the license's contacts a link to the license's page. There you see the license, its users and the installs that use it, copy or download the license key, create offline license tokens, and follow the steps to apply the license.

Each link is for the person it was sent to and works for 14 days. To get a new one, open [oneuptime.com/accounts/enterprise-license](https://oneuptime.com/accounts/enterprise-license) and enter your email address: a link is sent only to a contact on a license. To add or remove a contact, write to [sales@oneuptime.com](mailto:sales@oneuptime.com).

Before the license expires, OneUptime emails its contacts and the master admins of the installs that sync with it: weeks ahead, then 14 days, 7 days and 1 day before. If it expires, they hear on the day, a week before the grace period ends and when it ends. Each reminder is sent once. They also hear, at most once a week, when your installs have more users than the license allows, and when the license is renewed: an install activated online picks up the renewal by itself, and an air-gapped install needs a new offline license token.

### Online activation (license key)

:::steps
1. Sign in as a master admin and open **Admin Dashboard > Settings > License**.
2. Enter your license key and validate it.
:::

The install checks the key with OneUptime and stores the license it receives. From then on it keeps the license current with a daily sync. Use **Refresh license** on the same page to fetch changes, such as extra seats or a renewal, straight away.

Online activation needs outbound HTTPS from the OneUptime server to `https://oneuptime.com`. If the server reaches the internet only through a relay, set `ENTERPRISE_LICENSE_SERVER_URL` to the relay's `https://` address. The relay must forward `/api/enterprise-license/` to oneuptime.com.

### Offline activation (air-gapped installs)

An install with no route to the internet can use a **signed license token** instead of a key:

:::steps
1. Sign in as a master admin, open **Admin Dashboard > Settings > License**, switch to offline activation and note the **instance ID**.
2. Create an offline license token for that instance ID on [your license page](#your-license-page), or ask OneUptime ([sales@oneuptime.com](mailto:sales@oneuptime.com)) for one.
3. Paste the token into the token field and activate it.
:::

The install verifies the token itself, against the OneUptime signing keys built into your release. It never contacts OneUptime. A token issued for one instance ID is refused by every other install, and a token issued for no instance ID (such as the token an install activated online receives) is refused too. To renew or add seats, activate a new token before the current one expires.

> [!IMPORTANT]
> **Offline activation needs a release that trusts OneUptime's license signing key.** If your release does not include that key yet, activation fails with "this build does not trust the key that signed this token". In that case, activate online, or upgrade to a release that includes the key.

### Declarative GitOps offline licensing

Air-gapped deployments managed with ArgoCD, Flux, Sealed Secrets, or External Secrets Operator can supply a signed offline license token declaratively instead of pasting it in the Admin Dashboard. OneUptime verifies the token with the exact same Ed25519 signature and `instanceId` checks, takes precedence over any license stored in PostgreSQL, and disables conflicting manual updates on Settings > License.

:::tabs
@tab Kubernetes
Create a Secret holding the signed token and reference it in your `values.yaml`:

```bash
kubectl create secret generic oneuptime-offline-license \
  --namespace oneuptime \
  --from-file=token=./oneuptime-enterprise-license.txt
```

```yaml title="values.yaml"
enterpriseLicense:
  offlineToken:
    existingSecret:
      name: oneuptime-offline-license
      key: token
```

The chart mounts the Secret read-only into runtime pods at `/etc/oneuptime/license/token` and sets `ENTERPRISE_LICENSE_TOKEN_FILE`. OneUptime re-reads the mounted file on its 60-second refresh cycle, so updating the Secret rotates or renews the license across every replica with zero downtime and no pod restarts.
@tab Docker Compose
Mount the signed token file into the `app` container and set `ENTERPRISE_LICENSE_TOKEN_FILE` (recommended), or pass the token via `ENTERPRISE_LICENSE_TOKEN` in `config.env`:

```bash title="config.env"
ENTERPRISE_LICENSE_TOKEN_FILE=/run/secrets/oneuptime_license_token
```

If both variables are set, `ENTERPRISE_LICENSE_TOKEN_FILE` takes precedence over `ENTERPRISE_LICENSE_TOKEN`. If a configured file cannot be read or contains an invalid, expired, or mismatched token, OneUptime fails closed without writing the raw token to logs or HTTP responses.
:::

### Non-production, DR failover, and seat counting

- Non-production environments (Dev and Staging): because every offline token is cryptographically bound to a single installation's `instanceId`, request a dedicated offline token for each air-gapped Dev or Staging installation. Tokens issued with the optional `non-production` environment claim display a non-production label on Settings > License.
- Disaster recovery failover: an installation's `instanceId` is stored in PostgreSQL `GlobalConfig`. Restoring a PostgreSQL backup onto a replacement cluster preserves that `instanceId`, so the existing production offline token remains valid immediately after restore. A warm standby running an independent PostgreSQL database has its own `instanceId` and needs its own offline token until promoted from a production backup or replica. See [Disaster Recovery](/docs/installation/disaster-recovery#offline-enterprise-license-continuity-during-dr).
- Seat counting: every OneUptime user account (`User`) counts as a licensed seat. Private status page readers (`StatusPagePrivateUser`) are never counted as seats.

### What the daily license sync sends

An install that was activated online sends one report to OneUptime a day. It contains:

- the license key;
- the instance ID (a random identifier generated by the install) and the host name the install is configured with (`HOST`);
- the OneUptime version the install runs;
- the number of users on the install;
- a **SHA-256 hash** of each user's email address, lower-cased. OneUptime uses the hashes to count a person who has accounts on several of your installs as one seat. Raw email addresses of ordinary users are never sent;
- the email addresses of the install's **master admins**, so OneUptime can contact you about renewals and seat limits.

The response carries the license as OneUptime knows it that day: company name, expiry, seat limit, the combined user count across your installs, and the installs registered to the license. Other replicas of the install pick up a change within about a minute.

When you activate or refresh the license, the install sends only the license key, the instance ID, the host name and the version.

Nothing else is sent. No monitoring data, telemetry, logs or configuration leave the install. The Community Edition sends none of this, and neither does an install activated offline.

### When a license expires or is missing

Every enterprise feature keeps working during the 14-day trial, and for 30 days after a license expires (the grace period). The edition label warns before either one ends. After that, **SCIM, audit logging and retention overrides stop** until a license is activated, the same as on the Community Edition, and enterprise configuration becomes read-only. Single sign-on is not an enterprise feature: SAML and OIDC sign-in, global SSO and "Require SSO to sign in" work the same in every license state.

```mermaid title="How a license moves between states"
stateDiagram-v2
    state "Trial" as Trial
    state "Valid license" as Valid
    state "Grace period" as Grace
    state "Lapsed" as Lapsed
    [*] --> Trial: first start
    Trial --> Valid: license activated
    Trial --> Lapsed: trial ends
    Valid --> Grace: license expires
    Grace --> Valid: license renewed
    Grace --> Lapsed: grace period ends
    Lapsed --> Valid: license activated
```

| State | What happens |
| --- | --- |
| **Valid license** | Every enterprise feature works. New users cannot be added beyond the licensed number of seats. Existing users are never removed. |
| **Trial or grace period** (the first 14 days of an unlicensed install, or 30 days after a license expires), or an install that holds a license whose expiry was never recorded | Every enterprise feature works, and the edition label shows a warning. During the grace period after an expiry, the seat limit still applies. An install holding a license with no recorded expiry runs the same 14-day trial as an unlicensed install, and the seat limit is not enforced, because the license record it holds is already incomplete. |
| **After the trial or grace period** (expired, missing or invalid license, or a license that does not include the feature) | SCIM provisioning, audit logging and retention overrides **stop** (see below). Enterprise configuration becomes **read-only**: you can view and delete it, but not create or change it. One change always works, so you can respond to an incident: replacing a SCIM bearer token. The SCIM settings pages offer it while everything else is read-only: **Reset Bearer Token** on a SCIM configuration, which shows the new token once. Through the API, send `bearerToken` on its own (at least 32 characters). Audit logging cannot be turned on or widened. The enterprise OneUptime Health dashboards and the Query Console are locked. The seat limit is no longer enforced. |

What stops when a license lapses:

- **SCIM provisioning stops.** Your identity provider's SCIM requests are refused, including deprovisioning, and SCIM team locks are lifted, so teams managed by SCIM push groups can be edited by hand.
- **Audit logging stops recording.** Audit logs recorded so far are kept.
- **Retention overrides stop applying.** New telemetry is kept for the project's default retention. Telemetry already stored keeps the retention it was written with. You can still clear an override through the API, but not set one.
- **Status pages show Powered by OneUptime again.** A page that hides the line shows it until a license is activated. The setting is kept.
- **Scheduled backups and restore drills stop.** No new backup is made. Backups already made stay at their destination, and you can still restore and delete them.
- **Custom channels stop.** No page or notification is sent to a custom channel, and none is offered in on-call rules. The channels and the rules that use them are kept, and you can still delete a channel.
- **PostgreSQL and Valkey health alerts stop.** They are no longer emailed to the master admins. The enterprise OneUptime Health dashboards and the Query Console are locked.
- **Help and Support returns to OneUptime's defaults.** Every link and message shows OneUptime's default until a license is activated. Your saved settings are kept.

What does **not** stop:

- **Single sign-on.** SAML and OIDC sign-in for projects, private status pages, the whole instance (global SSO) and the mobile apps, and "Require SSO to sign in", are part of every edition. A lapsed license changes none of it, and single sign-on configuration stays editable.
- **Core monitoring is never affected**: monitors, alerts, incidents, on-call, status pages and telemetry all keep working. People are still paged by email, text message, call, push notification and chat.
- **Master admins can always sign in with their password.**
- **Custom roles, IP allowlists and status page access controls keep applying.** You can remove them, but not create or change them.
- **Session lengths keep applying.** You can remove them, but not set or change them.
- **Nothing is deleted.** SCIM configuration, audit logs and retention overrides stay as they are.

**Everything resumes as soon as a license is activated**, without a restart: SCIM provisioning, audit logging and retention overrides come back with the configuration you have. OneUptime only switches them off when it knows the license has lapsed. While it cannot read the license state, for example for a moment while the server starts, SCIM, audit logging and retention overrides stay on.

> [!WARNING]
> **If your identity provider deprovisions users through SCIM, activate a license before the trial or grace period ends.** After that, SCIM no longer deprovisions the people you remove at your identity provider: their OneUptime accounts stay, and unless "Require SSO to sign in" applies to them, anyone who can still reach such an account's email inbox can set a password and sign in. If you let the license lapse, remove those users in OneUptime yourself.

## Switching from Enterprise to Community

Your configuration stays in the database. Switching back to the Enterprise image restores everything as it was, as long as the install has a valid license or is still in its trial or grace period. Single sign-on does not change: SAML and OIDC sign-in, global SSO and "Require SSO to sign in" work the same on both images. On the Community image:

- **SCIM stops.** Its provisioning endpoints no longer exist, so IdP-driven SCIM calls fail. That includes SCIM deprovisioning.
- **SCIM team locks are lifted**, so teams that were managed by SCIM push groups can be edited by hand. At startup the server logs which projects had their SCIM team locks lifted.
- **Audit logging stops.** Audit logs recorded so far are kept, but the audit log pages show an upgrade prompt.
- **Retention overrides stop applying.** New telemetry is kept for the project's default retention, and the retention cards on **Project Settings > Telemetry & APM > Data Retention** and on every service and resource Settings page show an upgrade prompt. The overrides stay in the database and apply again when you switch back.
- **Status pages show Powered by OneUptime again.** The setting stays in the database and hides the line again when you switch back.
- **Custom roles, IP allowlists and status page access controls keep applying.** Their settings show an upgrade prompt, with what is still set and a button to remove it.
- **Session lengths stop.** Every sign-in lasts as it does on the Community Edition. The lengths stay in the database and apply again when you switch back.
- **Help and Support returns to OneUptime's defaults.** Your saved settings stay in the database and apply again when you switch back.
- **Enterprise settings pages show an upgrade prompt.** Through the API you can still read and delete enterprise configuration and reset a SCIM bearer token, but not create or change anything else. Audit logging cannot be turned on.
- **The enterprise OneUptime Health dashboards, the Query Console, and the PostgreSQL and Valkey health alerts stop.** ClickHouse capacity monitoring and pruning, migration status and the support bundle keep working.

> [!CAUTION]
> **Before you switch an install whose identity provider deprovisions users through SCIM to the Community image, review who has access.** Without SCIM, the people you remove at your identity provider keep their OneUptime accounts, and unless "Require SSO to sign in" applies to them, anyone who can still reach such an account's email inbox can set a password and sign in. Remove those users first.

## Troubleshooting

:::details The App refuses to start after an upgrade
`IS_ENTERPRISE_EDITION=true` is set on the Community image. Set `APP_TAG=enterprise-<version>` to keep the Enterprise Edition, or `IS_ENTERPRISE_EDITION=false` to run the Community Edition, then run `npm run update` again.
:::

:::details Offline activation fails with "this build does not trust the key that signed this token"
Your release was built before it trusted OneUptime's license signing key. Activate online, or upgrade to a release that includes the key.
:::

:::details Your identity provider's SCIM requests are refused
On the Enterprise image, the license has lapsed: activate one, and provisioning resumes without a restart. On the Community image, the SCIM endpoints do not exist at all.
:::

## Next steps

:::cards
- [Upgrading](/docs/installation/upgrading): Move to a new release, and between the editions' images.
- [SSO](/docs/identity/sso): Single sign-on, in every edition.
- [Global SSO](/docs/identity/global-sso): One identity provider for the whole instance.
- [SCIM](/docs/identity/scim): Provision users and teams from your identity provider.
:::
