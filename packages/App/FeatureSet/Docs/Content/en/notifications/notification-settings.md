# Notification Settings

Notification settings decide which updates reach you about the records you own, such as an incident, a monitor or a status page, and about your own on-call shifts, and on which channels. They never page you: paging is How to Reach Me's job. You set them under **User Settings → Notification Settings**, one switch per event and channel.

:::cards
- [How settings work](#how-settings-work): One switch per event and channel, sent to every verified method.
- [Change a setting](#change-a-setting): Three clicks, saved at once.
- [What is on for a new member](#what-is-on-for-a-new-member): The defaults, tab by tab.
- [Fewer emails](#fewer-emails): Roll up bursts, or drop the routine ones.
:::

## How settings work

```mermaid title="An update about a record you own, and where it goes"
flowchart TB
    event["An update, such as a<br/>note on your incident"] --> setting["Your setting<br/>for that event"]
    setting -->|"email on"| emails["Every verified<br/>email address"]
    setting -->|"all off"| nothing["Nothing is sent"]
```

- Each row is an event, and each column a channel: Email, SMS, Call, Push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost and Webhook. Slack, Microsoft Teams and Mattermost are columns only when the project has connected them. A channel you have not set up yet is not a column: it is listed under **Channels not set up yet**, above the tabs, as a link to set it up.
- WhatsApp delivers only messages Meta has approved, and OneUptime has them for updates about incidents, alerts, episodes, monitors, probes, AI agents, status pages, maintenance events and most on-call shifts. Other updates, such as an SLO's status, a missed call, a security case or being made an owner of a service, have no WhatsApp switch, and their card says WhatsApp is not available. They reach you on your other channels.
- A channel that is on sends to every verified method you have on it in this project, not just one.
- A channel that is on, with no verified method behind it, sends nothing. Its column says **Set up** under its name, and its switches can only be turned off. **Your setup checklist** says so too, under **Staying informed**.
- An update goes to the record's owners: the people named as owners, and the members of its owner teams. When a record has no owners, it goes to the Project Owners instead. Someone the on-call page of a new incident, alert or episode has reached already is not notified again that it was created. An event about being added as an owner goes only to the person added. If OneUptime stops while it is sending an update to a record's owners, the people it had not got to yet get it once OneUptime is back, a few minutes late, and nobody gets it twice. The feed of an incident, an alert, an episode or a maintenance event names, under **Show owners**, the owners an update reached and the ones it did not, with the reason, such as the update being off in their settings.
- Security cases have no owners. A new case goes to everyone who can see the project's cases, at the priority each of them chooses, and an assigned case to the people it is assigned to. See [Security Cases](/docs/telemetry/security-cases#notifications).
- Every owner email ends with a "Manage notification preferences" link back to this page.

## Change a setting

:::steps
### Open your settings

Go to **User Settings → Notification Settings**. The tabs are **Incidents**, **Alerts**, **Monitoring**, **Status Pages**, **Scheduled Maintenance**, **On-Call** and **Security**.

### Find the event

Each tab holds one or more cards, such as **Incident Episodes** on the **Incidents** tab. Every row is an event, with a line saying when it is sent. Above the cards, the tab says how many of its events reach you, and by which channels.

### Click a channel

Click a channel's switch to turn it on, and again to turn it off. A card's first row, **All events**, turns a channel on or off for every event of the card. Each change saves at once, and the card says **Saved**.
:::

## What is on for a new member

When you join a project, these events start on, by email. Everything else starts off, and sends nothing until you switch a channel on.

| Tab | On by email | Off until you turn them on |
| --- | --- | --- |
| **Incidents** | **Incident created**, **Incident state changed**, **Incident reminder**, **Incident SLA breached**, **Incident episode created**, **Incident episode state changed**, **Incident added to incident episode**, and by push too: **Mentioned in a postmortem** | **Incident note posted**, **Added as incident owner**, **Assigned to an incident**, **Incident episode note posted**, **Added as incident episode owner** |
| **Alerts** | **Alert created**, **Alert state changed**, **Alert reminder**, **Alert episode created**, **Alert episode state changed**, **Alert added to alert episode** | **Alert note posted**, **Added as alert owner**, **Alert episode note posted**, **Added as alert episode owner** |
| **Monitoring** | **Probe status changed for your monitor**, **Monitor has no active probes**, **SLO status changed**, **Added as SLO owner**, **Exception assigned to me**, **Probe status changed**, **Probe a major release behind**, **Added as probe owner**, **Added as table owner**, **Added as pipeline owner**, **Added as service or infrastructure owner**, **Cloud budget passes a threshold**, **Added as dashboard owner**, **Added as workflow owner**, **Workflow failing**, **Added as runbook owner**, **Added as monitor group owner**, **Added as Runner owner**, **Runner status changed**, **XCP-ng API token about to expire** | **Monitor created**, **Monitor status changed**, **Added as monitor owner**, **AI agent status changed**, **Added as AI agent owner**, **Cloud cost report** |
| **Status Pages** | **My public note approved or rejected**, and by push too: **Public note waiting for my approval** | **Status page created**, **Status page announcement posted**, **Added as status page owner** |
| **Scheduled Maintenance** | **Maintenance reminder** | **Maintenance event created**, **Maintenance state changed**, **Maintenance note posted**, **Added as maintenance owner** |
| **On-Call** | **You go on-call**, **You go off-call**, **Added to on-call policy**, **Removed from on-call policy**, **Missed call**, **Added as on-call policy owner**, **Added as on-call schedule owner**, **Added as incoming call policy owner**, and by push too: **Before my on-call shift starts**, **My upcoming on-call shift is reassigned** | **You are up next on-call** |
| **Security** | **Added as data store owner**, and by push too: **New security case** (High and Critical cases), **Security case assigned to me**, **Playbook step waiting for my approval**, **Security case response target**, **Security case task assigned to me**, **Security case step stopped holding**, **OneUptime AI handed a security case to people**, **Hunt found security events** | None |

> [!IMPORTANT]
> **Monitor status changed** starts off. To hear when a monitor you own goes down or comes back, switch it on, on the **Monitoring** tab.

**Added as service or infrastructure owner**, on the **Services and Infrastructure** card, is one switch for every service, RUM application, database, queue, host, cluster, cloud resource and other piece of infrastructure you are made an owner of. The message says which one it is.

**Added as monitor group owner**, on the **Monitors** card, and **Added as Runner owner**, on the **Dashboards & Automation** card, tell you when someone adds you as an owner of a monitor group or a Runner.

**Runner status changed**, on the **Dashboards & Automation** card, tells you once when a Runner you own goes offline, after 5 minutes without a heartbeat, and once when it is back. A Runner that keeps dropping out and coming back tells you once, not every time. A Runner with no owners tells the Project Owners. After OneUptime itself was down, Runners get 5 minutes to reconnect before any is reported offline.

**Workflow failing**, on the **Dashboards & Automation** card, tells you once when a workflow you own starts failing, and once when it works again. A workflow that fails now and then tells you once, not every time. A workflow with no owners tells the Project Owners. See [Hear when a workflow fails](/docs/workflows/runs-and-logs#hear-when-a-workflow-fails).

**Probe a major release behind**, on the **Probes** card, tells you once when a custom probe you own falls a major release or more behind OneUptime, with what it misses until it is updated. A probe with no owners tells the Project Owners.

## Your shifts

The **On-Call** tab is about you, and about the on-call records you own:

- **You go on-call**, **You are up next on-call** and **You go off-call** follow your turns on the on-call schedules you are in. On a layer with active hours they follow the turn, not each window of it: you go on call as its first window opens, and off call as its last one closes. To hear before every window, use **Before my on-call shift starts**.
- **Added to on-call policy** and **Removed from on-call policy** tell you when an on-call policy starts or stops paging you: when one of its escalation rules names you or stops naming you, when you join the project, and when you join or leave a team that one of its rules names. Joining or leaving tells you once per policy, naming every rule of it that changed. Being taken off a rule or leaving a team tells you only if nothing else on that policy pages you two minutes later, so when you are moved to another rule or team, you hear only of the new one. Nothing is sent before you join a project, or when you are removed from one.
- **Before my on-call shift starts** sends reminders ahead of your shifts (1 day ahead by default), at the lead times you pick directly below it or on **User Settings → Profile & Calendar → Calendar Feed**, and **My upcoming on-call shift is reassigned** tells you when someone else covers a shift you were reminded about. See [Calendar Feeds](/docs/on-call/calendar-feeds#reminders-and-reassignment-notices).
- **Missed call**, on the **Incoming Call Policies** card, tells the owners of an incoming call policy that a caller reached nobody. See [Incoming Call Policy](/docs/on-call/incoming-call-policy#missed-calls).
- **Added as on-call policy owner**, **Added as on-call schedule owner** and **Added as incoming call policy owner** tell you when you are made an owner of one, by an owner rule or by a person on its Owners page.

## Security cases

The **Security** tab is about the security cases you can see:

- **New security case** has a priority under its name: the lowest priority of case that notifies you. It is **High and above** unless you choose **Critical only**, **Medium and above**, **Low and above** or **Every case**.
- **Security case assigned to me** follows the cases assigned to you, and to the teams you are on.
- **Playbook step waiting for my approval** asks you to approve or reject a playbook step on a case you can approve.

See [Security Cases](/docs/telemetry/security-cases#notifications).

## Public note approval

The **Public Note Approval** card, on the **Status Pages** tab, is about public notes that wait for approval before they are published, in a project that asks for it:

- **Public note waiting for my approval** tells you that a public note, or an edit of one, waits for a step you approve, by name or through a team. You are not asked about a note you sent, or about a step after one you approved. You are asked about each step once: when the note reaches it, or when you become one of its approvers while the note waits, because the approval steps changed or you joined a team a step names. It starts on by email and by push, and **Email Rollup** never holds it back: the customers the note is written for are waiting for it.
- **My public note approved or rejected** tells you that a note you sent for approval was approved and published, or rejected, with the reason. It starts on by email.

See [Public note approval](/docs/incidents/notes-owners-and-feed#public-note-approval).

## Fewer emails

These switches decide which updates reach you, not how many emails they add up to. **User Settings → Email Preferences** has two cards for that, both for you alone, in this project:

- **Email Rollup** packs a burst of updates into one email: the first few still arrive one by one, and the rest together a few minutes later.
- **Fewer routine emails** switches off, with **Reduce routine emails**, the emails about notes, new owners, new monitors and status pages, additions to episodes, and on-call policy changes.

See [Notification Rollup](/docs/emails/notification-rollup).

## Troubleshooting

:::details A switch is on, but nothing arrives
Check that you have a verified method on that channel under **User Settings → Notification Methods**. For SMS, Call, WhatsApp and Telegram, the project must have the channel turned on too.
:::

:::details There is no WhatsApp switch for an update
WhatsApp delivers only messages Meta has approved, and OneUptime has none for that update, so its card says WhatsApp is not available. Choose another channel for it, such as SMS or Push.
:::

:::details I own a monitor, but I never hear when it goes down
**Monitor status changed** starts off. Switch a channel on for it, on the **Monitoring** tab.
:::

:::details I still get emails after switching everything off
Pages follow How to Reach Me, not these switches, and sign-in, security and billing emails are not updates about records. Each project has its own settings, so check the project the email came from. See [How to Reach Me](/docs/notifications/on-call-rules).
:::

## Next steps

:::cards
- [Notification Methods](/docs/notifications/notification-methods): Add the methods your settings send to.
- [How to Reach Me](/docs/notifications/on-call-rules): Decide how a page reaches you.
- [Notification Rollup](/docs/emails/notification-rollup): Fewer, fuller emails during a burst.
- [How OneUptime Reaches You](/docs/notifications/index): How methods, rules and settings fit together.
:::
