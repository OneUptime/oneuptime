# Slack

Connect OneUptime to Slack to post incidents, alerts, episodes, scheduled maintenance, monitors and on-call updates to your channels, give each incident a channel of its own, and let responders act without leaving Slack: acknowledge, resolve, add notes, page on-call and declare incidents.

:::cards
- [Connect Slack](#connect-slack): Install OneUptime in your workspace, then link your own account.
- [Asking everyone to connect](#asking-everyone-to-connect): Message every member who has not connected their account, in one go.
- [Notification rules](#notification-rules): Decide which events post where, and which get a channel of their own.
- [Who is in a record's channel](#who-is-in-a-records-channel): See who is in it, join it and add people, from the record's page.
- [The /oneuptime command](#the-oneuptime-command): Declare incidents, schedule maintenance, see who is on call and ask AI.
- [On-call user groups](#on-call-user-groups): Keep a user group equal to whoever is on call, and page it.
- [Acting on incidents, alerts and events from Slack](#acting-on-incidents-alerts-and-events-from-slack): The buttons on OneUptime's messages.
:::

## How it works

```mermaid title="From an event in OneUptime to a message in Slack"
flowchart TB
    event["An incident, alert or event<br/>is created or changes"] --> rules{"Notification rules<br/>whose conditions match"}
    rules -->|"Create a channel<br/>for each one"| own["A channel of its own,<br/>its people invited as they join"]
    rules -->|"Post to existing channels"| existing["Your existing channels"]
    own --> message["A message with buttons"]
    existing --> message
    message -->|"A responder presses one"| change["The change is made in OneUptime,<br/>as that responder"]
```

Two connections make this work:

- **The project's connection**, made once: OneUptime's app installed in your Slack workspace. It posts the messages, creates the channels and invites people.
- **Each person's own connection**: their Slack account linked to their OneUptime account. Buttons, commands and emoji reactions act as that person, with their permissions in the project.

One Slack workspace can be connected to more than one project, such as production and staging. A button or a form acts in the project of the record it is about. A command or a message to OneUptime acts in the project of the channel it is in, such as an incident's channel, or else in the one project your Slack account is connected in. When nothing tells which, OneUptime asks which project you mean, with a button for each one you're in, and goes ahead there once you choose. In a conversation with OneUptime AI, your choice holds for the rest of the thread.

## Before you begin

- **A role that may connect the project:** **Project Owner**, **Project Admin** or **Project Member**. Uninstalling the app needs **Project Owner** or **Project Admin**.
- **A Slack workspace** where you may install apps.
- **The Growth plan on OneUptime Cloud** for notification rules and summaries. See [Notification rules below the Growth plan](#notification-rules-below-the-growth-plan).
- **On a self-hosted server,** a Slack app set up for it first. See [Slack Integration](/docs/self-hosted/slack-integration).

## Connect Slack

:::steps
### Install OneUptime in your Slack workspace

Go to **Project Settings** > **Workspace** > **Slack** and click **Connect with Slack**. Pick the workspace and allow OneUptime. Slack sends you back to the same page, which now names the workspace the project is connected to. Until a workspace is connected, the **Workspace** section of the Incidents, Alerts, Scheduled Maintenance, Monitors and On-Call menus holds **Connect a workspace**, which leads here too.

### Connect your own Slack account

Installing the app links the account of whoever installed it. Everyone else links their own Slack account under **User Settings** > **Workspace** > **Slack** with **Connect my account with Slack**, to act on incidents and get direct messages as themselves. That section appears once the project is connected to Slack. To bring in a whole team at once, see [Asking everyone to connect](#asking-everyone-to-connect).

### Add a notification rule

Go to **Incidents** > **Workspace** > **Slack**. The **Workspace** section lists only the chat workspaces your project has connected, so **Slack** appears there once it is connected. Create a rule, for example one that creates a Slack channel for every new incident with everyone working on it: the people paged, the Incident Commander and the owners. See [Notification rules](#notification-rules).

### Test the rule

Click **Test Rule** on the rule's row. A test message arrives in the channels the rule names. See [Testing a rule](#testing-a-rule).
:::

## Slack Enterprise organizations

On Slack Enterprise Grid, one project can work in several workspaces of your organization. Install OneUptime for the whole organization instead of one workspace:

1. An organization admin or owner clicks **Connect with Slack** on **Project Settings** > **Workspace** > **Slack**, chooses the organization rather than one of its workspaces on Slack's install page, and allows OneUptime.
2. In Slack's organization settings, an admin adds OneUptime to each workspace that should use it.
3. The **Slack workspaces** card lists those workspaces. Click **Refresh** after adding OneUptime to another one.

- **Which workspace a rule uses.** Notification rules pick the **Slack workspace** their channels are in. Left empty, a rule uses the default workspace, and looks for the channels it names there first. **Make default** on the card changes the default. If OneUptime is removed from the default workspace, the remaining workspace that comes first alphabetically becomes the default. It stays the default when OneUptime is added to the old workspace again.
- **A workspace OneUptime was removed from.** A rule that picks it does not post in another workspace instead: the rule's card, **Test Rule** and the Notification Logs say that OneUptime is no longer added to it. A record's **Slack Channel** card says so too when its channel is in that workspace. Add OneUptime to that workspace again in Slack's organization settings, or pick another workspace on the rule.
- **Where OneUptime works.** Buttons, commands, the Home tab and OneUptime AI work in each of those workspaces, and members connect their own Slack account from any of them.
- **A project connected to a single workspace.** If that workspace is part of the organization, the project keeps its rules, channels and connected accounts when it is installed for the whole organization with **Install for the organization** on the same page. That workspace becomes the default.
- **On a self-hosted server,** a Slack app created from OneUptime's manifest allows this already: the manifest sets `org_deploy_enabled`.

## Asking everyone to connect

Nobody can connect somebody else's Slack account, an admin included: each person signs in to their own. To bring in a whole team, a **Project Owner** or **Project Admin** asks everyone at once on **Project Settings** > **Workspace** > **Slack**. The **Members' Slack accounts** card says how many members have connected. **Ask everyone to connect** sends each member who has not a direct message from OneUptime in Slack, with a **Connect Slack account** button that connects their account in one click.

- **Who gets a message.** Every member of the project who has not connected their Slack account, found in Slack by their email address. Somebody asked in the last 24 hours is not asked again, so asking again the next day reminds only the people who still have not connected.
- **What the card says.** How far the messages have got while they go out, then who asked and how many members got a message. Members OneUptime could not find in Slack by their email address are named on the card: they connect under **User Settings** > **Workspace** > **Slack** themselves.
- **What the button connects.** The Slack account of whoever presses it and signs in, to their own OneUptime account. A message passed on to somebody else connects nothing to the member it was sent to.

## Notification rules

A notification rule says which events post to Slack, and where. Each product has its own rules, under **Workspace** > **Slack** in its menu:

| Product | Tabs on its **Slack** page |
| --- | --- |
| **Incidents** | **Incidents**, **Incident Episodes**, **Summary** |
| **Alerts** | **Alerts**, **Alert Episodes**, **Summary** |
| **Scheduled Maintenance** | One list of rules |
| **Monitors** | One list of rules |
| **On-Call** | One list of rules |
| **SLOs** | One list of rules |

Creating a rule walks up to five steps:

| Step | What you set |
| --- | --- |
| **Basic** | **Rule Name** and **Rule Description**. |
| **Conditions** | Which events the rule is for, by severity, state, label, monitor or words in the title, for example. They are checked when an event is created and again with each update OneUptime posts about it, so a rule for acknowledged incidents acts when an incident is acknowledged. A new rule is for every event, such as **All incidents**. To narrow it down, pick **Only incidents that match conditions** and add the conditions. With two or more, **Match Condition** says whether all of them must match, or any one. |
| **Destination** | Where it posts: **Post to existing channels** with the channel names, **Create a channel for each incident** (or alert, episode, event, monitor or on-call policy) with who joins it, or both. Under the step, **What this rule does** says it in sentences, as the rule's card does. |
| **Updates** | Incidents, alerts, episodes, maintenance events, on-call policies and security cases only: which updates the rule posts after the record's first message. **Every update** posts them all, and a new rule starts with it, except an on-call policy's. **Key updates only** posts the ones that matter most, which the step lists for each kind of record: for an incident, its resolution or reopening, severity changes, public notes and the postmortem; for an on-call policy, who is on call now and when nobody is, which a new on-call policy rule starts with; for a security case, new and raised cases, approvals needed, response targets and cases OneUptime AI hands to people. **Choose updates** lets you tick them one by one, an incident's or an alert's custom field changes and the reminders that a record is still open among them. Whatever you pick, the rule posts the record's first message, and a video call when one starts. A security case has no first message: its rule posts only the notices it picks. See [On-call messages](#on-call-messages). |
| **Video Call** | Incidents and alerts only: start a call for each one. See [Video Calls](/docs/workspace-connections/video-calls). |

Each condition reads as a sentence: the field, how it compares and the value. Values to pick come from the project's own lists, such as its states, severities, labels and monitors. An on-call rule picks its policies under **On-Call Policy**, which keeps matching a policy after it is renamed, while **On-Call Policy Name** matches words in a policy's name. Every kind of event that has owners has an owner condition, such as **Incident Owner**: pick people and teams, and it matches the people and teams recorded as the event's owners. Being in a team that owns the event does not count. A new incident, alert, episode, maintenance event, monitor or on-call policy is matched on the owners and labels it is created with, whoever adds them — its form, its owner and label rules, the person who created it, its monitor or the grouping rule that opened it — so its created message reaches the channels such a rule names, and whatever is said about it meanwhile follows that message. An owner added later makes the rule match from that update on, and a rule that creates channels creates the channel then. An archived value, such as a severity or an on-call policy, is not offered for a new condition. A rule that already has one keeps it, marked **Archived**, and still matches the events that have it. A value the project no longer has, such as a deleted severity or policy, or a person who left, stays in the condition: the rule's card and its **Conditions** step say **No longer in this project**, and you can take it out there. Under an **On-Call Policy Name** condition, the step says which policies its words match now, and **Use On-Call Policy instead** turns it into an **On-Call Policy** condition with those policies, which keeps matching them after they are renamed.

An SLO's rule posts the changes of its error budget policy: when the SLO enters a tier, recovers to a less severe one or leaves every tier, and when its deployments are frozen or allowed again. It posts only to existing channels, as an SLO gets no channel of its own. See [Post to Slack, Microsoft Teams, Mattermost and Matrix](/docs/slo/error-budget-policy#post-to-slack-microsoft-teams-mattermost-and-matrix).

A channel the rule creates is named after its record: incident INC-42 gets `inc-42`, alert ALT-7 gets `alt-7`, and in a project without number prefixes, incident 42 gets `incident-42`. Text in **Channel Name Prefix** goes in front, so `prod-` makes `prod-inc-42`, and the form shows the name as you type. For a maintenance event, the prefix takes the place of its number prefix: SM-5 gets `sm-5`, and `maint-` makes `maint-5`. Slack takes lowercase letters, numbers, `-` and `_`, up to 80 characters. If a channel by that name already exists, such as another project's or an archived one, OneUptime adds `-2`, `-3` and so on.

A rule creates its channel the first time an event matches it: when the event is created, or later, when an update makes it match while it is still open. A rule for acknowledged incidents creates the channel when the incident is acknowledged. A private incident, alert or episode gets a private channel.

**Who joins the channel** lists who the rule adds to its channel, each as they join the record, not only when the channel is created: **On-call responders, as they are paged**, **Incident Commander and other incident roles, as they are assigned** (incidents and incident episodes) and **Owners, as they are added**, all ticked for a new rule, and the people, teams and on-call schedules in **Also invite** when the channel is created. The Incident Commander is usually assigned when someone first acknowledges the incident, and joins its channel then. A rule saved before incident roles had a box of their own adds them when it adds the owners or the on-call responders, and its box shows ticked. An existing channel a rule posts to gets nobody.

For an on-call schedule in **Also invite**, whoever is on call in it when the channel is created joins, as the schedule's page shows them, and is not paged. To add people only to some incidents' channels, give a second rule those conditions and those people, with the same **Channel Name Prefix** as the first: rules that match an incident when its channel is created share that channel, and each one adds its own people.

Every later update of the record — a state change, a note, a new owner — is posted to its channels, and to the existing channels its rules name while their conditions match, when a rule that posts there chooses it in its **Updates** step. An alert or incident moved by its episode, or an alert moved by the incident it is linked to, is the exception: its state change is posted only to its own channel, if it has one, and the episode or incident says in one message how many moved. A channel your rules post to that hears of those records but not of the episode or incident is told of them once, in one message that names them. With **Archive the channel when the incident is resolved** on, or its twin for alerts, episodes, events, monitors and on-call policies, the rule that created a channel archives it when the record is resolved, completed or deleted, whatever its conditions say by then. An incident, alert or episode created already resolved gets no channel of its own; its created message still goes to the channels your rules name. See [Declared already acknowledged or resolved](/docs/incidents/declaring-incidents#declared-already-acknowledged-or-resolved).

An incident, alert, episode or maintenance event with a channel of its own has **Open in Slack** in the header of its page in OneUptime, beside its state buttons. It opens that channel in a new tab, in the Slack app or in the browser. A record with two channels of its own lists both under the button. A record with channels in both Slack and Microsoft Teams has one **Open channel** button instead, which lists them all. The existing channels your rules post to are not offered.

A channel stays readable: each event is posted once, and a record's first state is in the message that announces the record, not in a message of its own. An on-call policy run is one message that is edited as the run escalates: who was paged, how often and how, who was not and why, and who acknowledged. A new message is posted only when someone has to act: an escalation rule reached nobody, or the run ended without anyone acknowledging. Someone whose Slack account is not connected to OneUptime is added by the Slack account with their email address. Someone OneUptime finds neither way, or who is a guest in Slack, cannot be added to a channel; OneUptime says so once per channel, in one message that names them all and is edited when the list grows. Send them its **Connect Slack account** link to connect their account in one step. That a record's owners or status page subscribers were notified stays in its feed in OneUptime.

The message that announces an incident, an alert, an episode or a maintenance event also says who is on it, above its buttons: who owns it and, for an incident, who holds which incident role, the alerts linked to it and the alert incident rule that declared it. It is edited when one of them changes. What the record starts with is said there, not again in messages of their own: an incident declared from an alert, with an owner rule and an Incident Commander, is one message in its channel, not one each for the alert, the owners and the role. A role, an owner or an alert that comes later is posted as an update. The record's feed in OneUptime keeps an entry for each.

For incidents, alerts, episodes and scheduled maintenance posted to existing channels, turn on **Post follow-up updates in a thread** in the rule's **Updates** step to keep each record's updates as replies under its first message. Turn on **Also show key updates in the channel** to mirror key updates and on-call alarms into the channel feed while keeping them in the thread. Pinning or reacting to a reply inside one of those threads saves the note to that thread's record.

**Project Settings** > **Workspace** > **Slack** lists the channels OneUptime can see, with **Send Test** beside each one. OneUptime joins a public channel on its own the first time it posts there. A private channel is listed, and can be posted to, only after the OneUptime app is invited to it in Slack.

A notification rule can belong to teams. **Owning Teams**, under **More fields**, keeps it to the teams you pick: only their members and Project Admins can edit or delete it, and everyone else who can see the rules sees it read-only. See [Rules owned by teams](/docs/permissions/index#rules-owned-by-teams).

### Channel topics

A channel a rule creates for an incident, alert, episode or maintenance event says in its topic, beside its name, where the record stands: its severity, state, Incident Commander and title, such as "Critical Incident · Acknowledged · Incident Commander: Jane Doe · Payment API latency spike". The names are your project's own: its severities, its states and the name of its primary incident role. An alert's topic names no commander, and a maintenance event's says its state and title. A title too long for the topic is cut short. OneUptime sets the topic before anybody joins the channel, and changes it a few seconds after one of these changes, once for changes made together; Slack notes each change in the channel. A topic someone sets in Slack is theirs: OneUptime leaves it as it is until it is cleared. A channel archived when its record is resolved keeps the topic it had. To leave the topic to people, turn off **Keep the channel topic up to date** under **More fields** in the rule's **Destination** step.

### Descriptions in messages

The message that announces a record carries its description, and so does the message that says the description was edited. When your descriptions are long, pick how much of them a rule posts: **Description in Messages**, under **More fields** in the rule's **Updates** step, or in its **Destination** step for a monitor's rule.

| Choice | What the channel reads |
| --- | --- |
| **Full description** | All of it, as it is written in OneUptime. A new rule starts with it. |
| **First lines** | The first 5 lines, up to 300 characters, and a link to the record's page, which has the rest. |
| **No description** | Everything else in the message: the title, the severity, the state, who is on it and the buttons. |

The choice is about the description and nothing else: the root cause and the remediation notes stay in the message, and buttons, reactions and threads work the same. When two rules post a record to the same channel, the channel gets the longer of the two. The record's page and its feed in OneUptime always have the whole description. Rules for SLOs and security cases have no such choice, as their messages carry no description.

In a rule made through the API or with Terraform, the choice is `descriptionToPost`: `Full`, `FirstLines` or `None`. A rule without it posts the full description.

To write a message in your own words, have a workflow post it when a record is created: see [Slack](/docs/workflows/components#slack). Such a message has no **Acknowledge** and **Resolve** buttons, so keep a rule for those.

### On-call messages

At each hand-off, an on-call policy's channels hear who is on call, in one line:

> 📞 @ana is now on call for Payments until tomorrow at 5:50 PM, then @bob.

- Payments links to the policy in OneUptime. When the policy pages more than one schedule, the line names the schedule too: Payments (Primary).
- A person is named by their Slack name once they have connected their Slack account to OneUptime, and by their OneUptime name until then, in every on-call line: hand-offs, overrides, and people added to the policy or taken out. Someone invited who has not joined the project yet is named by the name typed with their invitation, or as "someone who hasn't joined the project yet", never by their email address, here and in the policy's feed. Somebody with no name in OneUptime is named by the part of their email address before the @. Times show in each reader's own time zone.
- When several escalation rules of the policy page the same schedule, each hand-off is posted once, not once for each rule.

A rule posts what it chose in its **Updates** step, and a new rule starts on **Key updates only**: who is on call now, and when nobody is. So does a rule made through the API or with Terraform that leaves `updatesToPost` out: send `"updatesToPost": null` for every update. An edit that leaves `updatesToPost` out keeps the updates the rule posts.

| Update | What the channel hears |
| --- | --- |
| **Who is on call now** | The line above, at each hand-off, and when the person on call joins the project during their turn: "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." Also when an override begins whose cover has not joined the project yet, as the person away then stays on call: "📞 @ana is still on call for Payments until tomorrow at 5:50 PM. Ivy was to cover for @ana until tomorrow at 9:00 AM, but hasn't joined the project yet." |
| **Who is on call next** | Who takes over at the next hand-off, and when: at the end of that line, or in a line of its own for a rule that does not post who is on call now. When the next person has not joined the project yet, nobody takes over, and the line says why: "📞 @ana is now on call for Payments until tomorrow at 5:50 PM, then nobody: Ivy is next but hasn't joined the project yet." |
| **Nobody on call** | A schedule left with nobody on call, so alerts that reach it page no one: "⚠️ Nobody is on call for Payments until tomorrow at 5:50 PM, when @bob takes over." Also the turn of someone who has not joined the project yet, as nothing pages them until they do: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." |
| **User overrides** | An override added, changed or taken back: who is away, and who covers. |
| **Changes to the policy** | Schedules, people and teams added to its escalation rules or taken out. |
| **Owners** | Owners added and removed. |

A channel gets one message for a hand-off, even when two rules post to it. An on-call rule saved before rules chose their updates posts every one, as it did.

A name notifies nobody, so a channel that hears every hand-off is not pinged at each one. To notify the person who comes on call, turn on **Mention the person who comes on call** in the rule's **Updates** step: the hand-off line then mentions them, once they have connected their Slack account to OneUptime. Who is next is never mentioned, nor is anyone who has not connected their account. The switch shows while the rule posts **Who is on call now**, and is off for a new rule.

## Who is in a record's channel

An incident, alert, episode or maintenance event with a Slack channel of its own has a **Slack Channel** card on its page in OneUptime. The card shows the channel, as a link that opens it in Slack, whether it is private, and who is in it, you first. From the card, without a Slack admin:

- **Join channel** adds you, when you are not in the channel.
- **Add people** opens a list of the project's people and teams: pick a person to add them, or a team to add everyone in it.

OneUptime's app adds them, as it adds the people of a rule's channel. The app stays in the channels it creates, so this works for a private channel that everybody has left, too.

- **Who may add people.** Whoever may edit the record: **Project Owner**, **Project Admin**, **Project Member**, **Incident Admin** and **Incident Member** for an incident, or **Edit Incident** in a custom role, and the same permission for an alert, an episode or an event (**Edit Alert**, for example). Anyone else sees who is in the channel, and how to get in.
- **Who can be added.** Someone OneUptime can find in Slack: by the Slack account they connected, or else by the email address Slack has for them. The card names whoever it could not add, and why, such as a guest Slack keeps out of the channel.
- **What it records.** Who was added, and by whom, in the record's feed (**Channel Member Added**) and in **Project Settings** > **Notifications** > **Notification Logs**, on the **Workspace** tab.
- **Taking someone out.** OneUptime only adds people: remove someone from the channel in Slack.

## Testing a rule

**Test Rule** on a rule's row posts a test message for that rule to the channels it names, so you can see it arrive. **Test Notification Sent** says where to look when the test went out, and **Test Failed** says why when it did not. If the rule creates a channel for each event, the test creates a real one too, named with the rule's prefix and five random letters, such as `prod-abcde`, and invites you to it: the dialog says so before the test runs. The channel stays after the test; archive it in Slack when you are done.

Like **Send Test** beside a channel in **Project Settings** > **Workspace** > **Slack**, it needs permission to create notification rules: **Project Owner**, **Project Admin**, **Project Member**, **Settings Admin**, **Settings Member**, or **Create Workspace Notification Rule** and **Read Workspace Notification Rule** in a custom role. For someone who can only see the rules, such as a **Viewer**, **Test Rule** is locked, and its tooltip says what it takes; the API refuses their test with "You do not have permission to send test notifications in this project." On OneUptime Cloud, testing a rule needs the **Growth** plan, like adding one.

On OneUptime Cloud, **Send Test** beside a channel needs the **Growth** plan too, since posting into a channel is what rules and summaries do. **Send Test Now** on a summary needs permission to create summaries (**Create Workspace Notification Summary** and **Read Workspace Notification Summary** in a custom role) and, on OneUptime Cloud, the **Growth** plan; for anyone else it is locked, and its tooltip says what it takes. An MCP client connected with read-only access cannot send any test.

## Summaries

The **Summary** tab of **Incidents** > **Workspace** > **Slack** (and of **Alerts**) posts a recurring roundup to the channels you name: how many incidents or alerts there were, how fast they were acknowledged and resolved, and a list with links. A private incident, alert or episode is counted like any other, but the list gives only its number with the link, as in `INC-7 (private incident)`: not everyone in the channel may open it. A new summary goes out every week and covers the last 7 days. Leave **Send First Report At** empty, and the first one goes out at 09:00 at the start of the next week, day or month; the form says when.

A summary goes out on the clock of its **Timezone**, which starts on yours. It keeps its time of day there all year: one set for 09:00 in Berlin still goes out at 09:00 in Berlin after the clocks change for daylight saving time, and the dates in its message are Berlin's too. Through the API, send `timezone` as an IANA time zone name, such as `Europe/Berlin`. A summary created without one takes the time zone in its creator's profile, or UTC when an API key creates it.

The summary form has four steps: **Basic Info** (its name and the channels), **Schedule**, **Content** (**What to Include**) and **Filters** (which incidents or alerts it counts).

**Send Test Now** on a summary's row posts it at once. **Summary Sent** says every channel got it; **Test Failed** says how many channels did not, and lists each under why, such as a channel that was not found. The channels that got the test keep it. Each channel's result, of a test or of a scheduled send, is a row on the **Workspace** tab of **Project Settings** > **Notifications** > **Notification Logs**: **Success**, or **Error** with why under **Reason**. **Last Sent** moves only when at least one channel got the summary.

## Notification rules below the Growth plan

On OneUptime Cloud, notification rules and summaries are on the **Growth** plan and above. A project below it keeps the rules and summaries it already has, and they keep posting to Slack. So each product's **Slack** page (Incidents, Alerts, Scheduled Maintenance, On-Call, Monitors) shows the plan note with them under it (**Notification rules still set up**, **Summaries still set up**): delete a rule, or turn a summary off or delete it. Adding or changing rules and summaries needs **Growth**.

## Getting paged in Slack

To be paged by direct message when you are on call, add Slack as one of your notification methods:

:::steps
1. Connect your own Slack account (see [Connect Slack](#connect-slack)).
2. Go to **User Settings** > **Notification Methods**, open the **Workspace Apps** tab and click **Add Slack Account**.
3. Click **Send Test Message** on its row. The message arrives in your Slack direct messages.
:::

Adding it adds it to How to Reach Me straight away, so pages reach you in Slack from then on. Change which pages it gets under **User Settings** > **How to Reach Me**.

## Saving messages as notes

React to a message in the channel of an incident, alert, episode or maintenance event, and OneUptime saves it as a note on that record, then confirms with a reply in the thread:

| Reaction | Saved as |
| --- | --- |
| 📌 A pin emoji, or Slack's own **Pin to channel** | A private note, read only by the people who can see the record |
| 📢 A megaphone or loudspeaker emoji | A public note, shown on the status page. Incidents and maintenance events only. On a private incident, a private note, and the confirmation says why. When the project's public notes need approval, it is shown once approved, and the confirmation says who it waits for: see [Public note approval](/docs/incidents/notes-owners-and-feed#public-note-approval). |

The note keeps the message as Slack showed it: its formatting, links and code, the people and channels it mentions by name, and its files and images as links to them. A public note leaves the files and images out, since they open only for your team.

It is the words of whoever wrote the message: their OneUptime name when their Slack account is connected, otherwise the name Slack shows. A private note is filed in the timeline when the message was posted, however long after it is saved. A public note is filed when it is saved, which is when the status page shows it. The timeline says who saved it. The note is not posted back into the channel, where the message already is.

The note is saved as you, with your permissions. If your Slack account is not connected yet, OneUptime asks you to connect it, in a message only you see, with a button that saves the message as soon as you have. A message is saved only once, however many people react.

## The /oneuptime command

OneUptime has one command in Slack, `/oneuptime`. The word you type after it says what to do; anything else after it is a question for OneUptime AI.

| Command | What it does |
| --- | --- |
| `/oneuptime help` | Lists the commands, with examples. |
| `/oneuptime incident [title or number]` | Opens the incident form, with the title filled in. An incident's number, such as `42` or `INC-42`, shows that incident instead: see [Managing an incident from Slack](#managing-an-incident-from-slack). |
| `/oneuptime maintenance [title]` | Opens the scheduled maintenance form, with the title filled in. |
| `/oneuptime oncall` | Lists who is on call right now in each on-call schedule you can see, until when, and who is next. |
| `/oneuptime page [who] [message]` | Pages the people you @mention about your message, or opens a form to pick who to page. See [Paging someone from Slack](#paging-someone-from-slack). |
| `/oneuptime ask [question]`, or any question | OneUptime AI answers about your logs, traces, metrics, incidents and monitors. |

The answers to `help` and `oncall` are messages only you see, under the command. A first word that looks like a command misspelt, such as `incidnet`, gets the command it looks like, not an answer from OneUptime AI. The incident and maintenance forms act as you: see [Creating incidents and maintenance from Slack](#creating-incidents-and-maintenance-from-slack).

> [!NOTE]
> `/oneuptime incident` and `/oneuptime maintenance` replace `/incident` and `/maintenance`, which could clash with other Slack apps' commands of the same name. A Slack app created from an earlier manifest keeps them, and they open the same forms, until the app is updated: see [Apps created from an older manifest](/docs/self-hosted/slack-integration#apps-created-from-an-older-manifest).

## OneUptime's Home in Slack

Open OneUptime under **Apps** in Slack's sidebar, and its **Home** tab shows what is happening in the project, as you may see it, read again each time you open it.

- **Your on-call.** The on-call schedules you are on call in now, and until when, or else your next shift.
- **What is open.** The newest open incidents and alerts you may read, each linked to its page in OneUptime.
- **Its buttons.** **Declare incident**, **Schedule maintenance** and **Page someone** open the same forms as `/oneuptime incident`, `/oneuptime maintenance` and `/oneuptime page`, and **Who's on call** answers as `/oneuptime oncall` does.

The Home reads as you, so it needs your own Slack account connected. Until it is, the Home holds a **Connect Slack account** button, and shows you your Home once you have connected it.

In a Slack workspace connected to more than one project, the Home shows one project at a time. If your Slack account is connected in two or more of them, a **Switch project** menu beside the project's name lists the others you're a member of. Pick one to see its Home, and the Home opens on it from then on, as long as you're still a member there. Until you pick one, it shows whichever of your projects was connected to Slack first.

When somebody adds OneUptime to a channel, it posts a hello there: how to ask it a question, and where to add a notification rule that posts to the channel. The first time you open its **Messages** tab, it welcomes you there: what it does in Slack, and how to start.

## Asking OneUptime AI from Slack

Ask about your logs, traces, metrics, incidents and monitors in plain language. @mention OneUptime in a channel, or send it a direct message, and it answers in the thread. `/oneuptime ask which monitors are down?` posts its answer in the channel. Either needs your own Slack account connected, and AI turned on for the project. Answers in Slack only read: asked for a change, OneUptime AI says how to make it from Slack, such as with `/oneuptime incident` or the buttons on OneUptime's messages, or links to Ask AI for anything else. Asked in an incident's or an alert's own channel, it answers about that incident or alert. It can read with your project's [external MCP servers](/docs/ai/external-mcp-servers#in-slack-and-microsoft-teams) too, as your connected OneUptime account may: only with their tools that read. See [Ask AI](/docs/ai/ask-ai).

OneUptime answers only what is addressed to it.

- **In your own conversation, just reply.** A question you ask in a channel, not in a thread, starts a conversation in the thread under it: reply there to ask more without mentioning OneUptime again, and anyone else joins in by mentioning it.
- **In any other thread, mention OneUptime.** Under an incident's message, for example, mention it each time: what people write to each other there gets no answer.
- **If your Slack account is not connected.** OneUptime asks you once in each conversation to connect it, in a message only you see, with a **Connect Slack account** button.

## Creating incidents and maintenance from Slack

`/oneuptime incident` and `/oneuptime maintenance` open a form that you fill in and submit as yourself: as the OneUptime account your Slack account is connected to (see [Connect Slack](#connect-slack)), with that account's permissions in the project. If your Slack account is not connected, or your OneUptime account is no longer a member of the project, OneUptime tells you what to do where you ran the command, in a message only you see, and no form opens. The **Create New Incident** and **Create Scheduled Event** shortcuts open the same forms. Once you submit one, OneUptime confirms what you created in the channel you opened the form from, or, for a form opened from the app's **Home** tab or a shortcut, where there is no channel, in the app's **Messages** tab.

- **Who may use them.** The people who may declare an incident or create a maintenance event in OneUptime: **Project Owner**, **Project Admin**, **Project Member**, **Incident Admin** and **Incident Member** for an incident (**Create Incident** in a custom role), and **Scheduled Maintenance Admin** and **Scheduled Maintenance Member** for an event (**Create Scheduled Maintenance**). Anyone else is told so where they ran it, and no form opens.
- **What a form offers.** Each list — severities, monitors, monitor statuses, on-call policies and labels — holds what you may read, as the same list in OneUptime does: with a role limited to some labels, the monitors and on-call policies carrying those labels. A list you may not read at all is left off the form. Archived on-call policies are never offered.
- **What the incident is about.** On the incident form, **Affected Resources** searches the project's hosts, network devices, clusters, databases, cloud resources and services as you type, among those you may read, and links the ones you pick to the incident: OneUptime AI investigates and fixes what an incident is linked to (see [Which incidents a cluster's fixes act on](/docs/ai/ai-sre#which-incidents-a-clusters-fixes-act-on)). The form leaves it off when you may read none of them, or when the project has none. Monitors are linked only when you pick them in the form's list of monitors, as that list says: a monitor linked to an incident you declare pauses its checks until the incident is resolved, unless it is set to keep monitoring during incidents (see [Monitoring while an incident is open](/docs/incidents/declaring-incidents#monitoring-while-an-incident-is-open)). The message that says the incident was created names what it is linked to. A resource you picked that can no longer be linked (deleted, archived, or no longer one you may view) is left out, and only you are told.
- **In an alert's own channel.** In the channel OneUptime created for an alert, while the alert is open, the form says the incident is declared from that alert, and starts with the alert's title and the resources it is linked to that you may view. The incident is linked to the alert, as one declared from the alert's page is, the alert's owners own it too, and a private alert's incident is private too. When you may not link alerts to incidents, the incident is declared without the link, and you are told why.
- **Status page subscribers.** The incident form asks **Notify Status Page Subscribers**, right after its monitors, starting ticked or unticked as your project starts the box in OneUptime (see [Subscriber notifications](/docs/incidents/settings#subscriber-notifications)), and the incident is declared as you leave it. It is not asked for a private alert's incident, which no status page shows. The message that says the incident was created says whether status page subscribers will be notified, naming the status pages (one you may not read is counted, never named), or why not: the box was off, the incident is private or has no monitors, no status page shows its monitors, or those pages have no subscribers yet. When the box was off, it also says how to tell them later.
- **Where the incident starts.** An incident declared from the form is declared by hand, as one declared in OneUptime is. In a project that starts incidents declared by hand acknowledged, it starts acknowledged when you pick no on-call policy, so it pages no one: the form says so under its on-call policies, and the message that says the incident was created says it was acknowledged as it was declared. Pick a policy to have its people paged. See [Incidents declared by hand](/docs/incidents/states-and-severities#incidents-declared-by-hand).
- **What a form may name.** The incident or event is created with your own permissions and credited to you. A monitor, on-call policy, label, severity or status you may not read, or one of another project, is refused like one the project does not have, even from a form opened before your access changed, and nothing is created. OneUptime tells you why in the channel, in a message only you see.

**Execute On-Call Policy** on an incident, alert or episode works the same way: it needs permission to execute an on-call policy (**Project Owner**, **Project Admin**, **Project Member**, **On-Call Admin** and **On-Call Member**, or **Execute On-Call Policies** in a custom role) and to read that incident, alert or episode, and offers the live on-call policies you may read, to pick one or more. Each policy you pick pages its people until one of them answers or the incident, alert or episode is resolved, even when somebody acknowledged it already, and the form says so under its list. If one cannot start, the others still do, and a message only you see names it, with why.

## Paging someone from Slack

`/oneuptime page @nawaz The checkout API is throwing 500s` pages Nawaz straight away. He gets a phone call, an SMS, a push notification or an email, as his How to Reach Me says, and each one tells him who paged him, through which team or schedule, and your message. Where you run the command decides what the page is about:

- **In an incident's or an alert's own channel**, the one OneUptime created for it, the page is about that incident or alert, and nothing new is created. A message is optional there: `/oneuptime page @nawaz` is enough. The people you page are paged until one of them answers, from the page or by acknowledging the incident or alert; somebody else acknowledging it does not stop the page, and resolving it does.
- **Anywhere else**, such as another channel, a direct message, the app's **Home** tab or the channel of an incident or alert that is resolved, OneUptime creates an alert whose title is your message, and pages until somebody acknowledges the alert. The form says so, and so does the answer only you see before anyone is paged.
- **Who is paged at once.** The people you @mention, and whoever is on call in the schedules a user group you @mention follows (see [On-call user groups](#on-call-user-groups)), when a message follows them, or with no message in an incident's or an alert's own channel. OneUptime knows a person by the OneUptime account their Slack account is connected to, or else by the email address Slack has for them. Nobody outside the project is paged.
- **Anything else opens a form.** With nobody @mentioned, no message where the page needs one, `@here`, a user group that follows no on-call schedule you can see, or a person OneUptime cannot tell, the **Page someone** form opens with what you typed filled in, and says whom it could not pick. In an incident's or an alert's own channel, it opens with that incident or alert. Pick people, a team, an on-call schedule, which pages whoever is on call in it now, or an on-call policy, which pages through its escalation rules, and submit it. A name you type first, as in `/oneuptime page Primary The disk is full`, picks the schedule, team or policy of that name.
- **Where it shows.** The channel shows the page as one message, kept up to date: who was paged and how, each team by its name with its people after it, your message, and who acknowledged. Where OneUptime cannot post, such as a private channel it was not invited to, a message only you see says who was paged, with a link to the incident or alert.
- **Who may page.** In an incident's or an alert's own channel, anyone who may execute an on-call policy (**Project Owner**, **Project Admin**, **Project Member**, **On-Call Admin** and **On-Call Member**, or **Execute On-Call Policies** in a custom role) and read that incident or alert. Anywhere else the page creates an alert, so it also takes permission to create one: **Project Owner**, **Project Admin** and **Project Member**, or **On-Call Member** with **Alert Member** (**Execute On-Call Policies** and **Create Alert** in a custom role). Paging people, a team or a schedule directly, with no on-call policy behind the page, also takes access to every on-call policy of the project. Anyone else is told so where they ran the command, and nobody is paged. On OneUptime Cloud, paging needs the Growth plan: below it, OneUptime says which plan it needs, and nobody is paged.

To keep people informed while others respond, page them as observers. In an incident's or an alert's own channel, type `as observers` after who to page, as in `/oneuptime page @oversight as observers Team Y is on it`, or pick **Observers: keep them informed** under **Page them as** in the form. Their page says they are observers, and acknowledging it only says they have seen it: the incident or alert is not acknowledged, nobody else's page stops, and where the page shows, it says they are paged as observers. A page about something new needs somebody to respond, so anywhere else `as observers` is refused, and nobody is paged.

## On-call user groups

Keep a Slack user group, such as `@payments-oncall`, equal to whoever is on call in one or more on-call schedules, so anyone can @mention it to reach them. OneUptime changes the group's people at every hand-off and override, and checks it every 15 minutes.

:::steps
### Connect a user group to a schedule

Open the schedule under **On-Call** > **On-Call Schedules**. In its **Slack user groups** card, click **Connect user group**, then pick one of your workspace's user groups, or **Create a new user group** with a name and a handle. The people in it are replaced with whoever is on call straight away.

### Connect it to the secondary schedule too

For a group that holds the primary and the secondary on call, connect the same group on the secondary schedule's page. A group can follow any number of schedules.
:::

- **What the card shows.** Who is in each group now, the other schedules it follows, and whether it is **Up to date**. Somebody on call who cannot be put in the group is named, with why: OneUptime finds a person by their connected Slack account, or else by the email address Slack has for them, and Slack keeps guests out of user groups.
- **Nobody on call.** Slack cannot keep a user group with nobody in it, so OneUptime turns the group off until somebody is on call, then turns it back on.
- **Paging it.** `/oneuptime page @payments-oncall The checkout API is down` pages whoever is on call in the schedules the group follows. See [Paging someone from Slack](#paging-someone-from-slack).
- **What Slack needs.** User groups are on Slack's paid plans, and a workspace can let only its owners and admins change them: the card says which, and what to do. If Slack was connected before OneUptime could keep user groups, connect it again once under **Project Settings** > **Workspace** > **Slack**.
- **Who may connect one.** The roles that may edit schedules: **Project Owner**, **Project Admin**, **Project Member**, **On-Call Admin** and **On-Call Member**, or **Edit On-Call Schedule** in a custom role. On OneUptime Cloud, connecting one needs the **Growth** plan.
- **In a Slack Enterprise organization.** When OneUptime is added to two or more of its workspaces, **Connect user group** asks first which **Slack workspace** the group is in, then lists that workspace's user groups. The card names each group's workspace, and OneUptime keeps the group up to date there.
- **Disconnecting.** OneUptime stops changing the group. The group, and the people in it, stay in Slack as they are.

## Managing an incident from Slack

An incident's message has four buttons, **Acknowledge Incident**, **Resolve Incident**, **Add Note** and **View Incident**, and the rest in its menu, the button with three dots after them:

| Menu item | What it does |
| --- | --- |
| **Change Severity** | Sets the incident's severity. |
| **Change Incident State** | Moves the incident to a later state. |
| **Assign Role** | Gives somebody a role on the incident, such as **Incident Commander**. A role that takes one person moves to them. |
| **Page Someone** | Pages people, a team, whoever is on call in a schedule, or an on-call policy about the incident, with an optional message. Whoever it pages, a policy's people too, is paged until one of them answers or the incident is resolved. |
| **Edit Custom Fields** | Sets the incident's custom fields, each filled in with what the incident holds. A field left empty is cleared. |

`/oneuptime incident 42` shows incident 42, with these buttons and its menu, in a message only you see. Type the number as OneUptime shows it: `42`, `#42` or `INC-42`. In an incident's own channel, `/oneuptime incident` alone shows that incident.

- **Who may use them.** The people who may make the same change in OneUptime. **Change Severity** and **Edit Custom Fields** need permission to edit the incident: **Project Owner**, **Project Admin**, **Project Member**, **Incident Admin** and **Incident Member**, or **Edit Incident** in a custom role. **Assign Role** needs **Create Incident Member**, and **Edit Incident Member** to move a role that takes one person. **Page Someone** needs what **Execute On-Call Policy** needs. Anyone else is told why, and no form opens.
- **What the forms offer.** What you may read in the project. A custom field copied from the incident's monitor is left off, as it would be copied again, and a form holds 40 fields: edit the rest in OneUptime.
- **What happens.** The form closes, and the change is made as you, as in OneUptime: the incident's feed, and the incident's channels with it, say what changed, each custom field with its new value. A value that does not fit its field, such as text for a number, is said under the field, and the form stays open. **Page Someone** says who was paged, or why nobody was; an incident that is resolved already pages nobody.
- **Messages posted before the menu.** They keep their **Execute On-Call Policy** button, and it keeps working: **Page Someone** pages an on-call policy too. Alerts and episodes keep theirs.

## Acting on incidents, alerts and events from Slack

The buttons on OneUptime's Slack messages act as you too: as the OneUptime account your Slack account is connected to, with that account's permissions in the project. **Acknowledge**, **Resolve**, **Change State**, **Add Note** and **Execute On-Call Policy** on an incident, an alert or an episode, and **Mark as Ongoing**, **Mark as Complete**, **Change State** and **Add Note** on a maintenance event, each make the change the same action makes in OneUptime, and it is credited to you there: the record's state timeline and feed show that you changed its state, and the note is yours. A note saved from a message with an emoji reaction is posted the same way.

- **Who may use them.** The people who may make the same change in OneUptime. Acknowledging, resolving or changing the state of an incident needs permission to change its state: **Project Owner**, **Project Admin**, **Project Member**, **Incident Admin** and **Incident Member**, or **Create Incident State Timeline** in a custom role. An alert, an episode or a maintenance event needs the same permission for its own kind (**Create Alert State Timeline**, for example), and a note needs permission to post that kind of note. Anyone else is told so, and nothing changes.
- **Which records.** Those you may read, as in OneUptime: with a role limited to some labels, the incidents, alerts, episodes and events carrying them. A button on any other record says why, and nothing changes: on an incident your role doesn't reach, "your access in this project does not include this incident. Ask a Project Admin for access to it."; on a private incident you don't own, "this incident is private, so only its owners, Project Owners and Project Admins can see it. Ask one of them to add you as an owner."; and on one deleted since, "the incident was not found. It may have been deleted." On OneUptime Cloud, a change the project's plan doesn't include is refused with the plan it needs.
- **What Change State offers.** The states you may read that the record may move into next, in the project's order: none before the state it is in, for an episode as for an incident, an alert or a maintenance event, since a state change never moves a record back up its list (see [Order is a real constraint](/docs/incidents/states-and-severities#order-is-a-real-constraint-not-a-display-preference)). A state that is [only for some labels](/docs/incidents/states-and-severities#limiting-a-state-to-some-incidents) is left out when the record has none of them. When you may read none, you are told "No incident states are available to you in this project. Ask a Project Admin for access to them."; when the record is in the last state it can reach, you are told "There is no later state to move this incident to." Neither opens an empty form.
- **Add Note on a private incident or episode.** A private incident or episode takes no public notes, so its form asks for no note type and adds a private note. A form opened before it was made private adds a private note too, and says so. See [Private incidents take private notes only](/docs/incidents/notes-owners-and-feed#private-incidents-take-private-notes-only).
- **Where you are answered.** Under the message the button is on, in a message only you see; in a direct message only if Slack refuses that. A button pressed too late says who got there first, and when, such as "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **If your Slack account is not connected.** The answer asks you to connect it, with a **Connect Slack account** button. The button opens your own Slack settings in OneUptime and connects your account in one step, after you sign in to OneUptime if you need to. OneUptime then finishes what you pressed, as you, and answers under the same message; for a button that opens a form, or a command, it asks you to press or run it again. The button works once, for 30 minutes, and only for the Slack account that pressed it: signed in to Slack as someone else, it connects nothing.

## Approving a fix OneUptime AI proposes

A fix OneUptime AI proposes for approval is posted to the incident's or alert's channels with its changes and three buttons. **Review and approve** opens everything the fix runs, with **Approve and run**, which runs exactly that, as you. **Dismiss** dismisses the fix, and **View in OneUptime** opens the incident or alert. They act as you, like every button on OneUptime's Slack messages: approving needs permission to approve fixes in the project and, for a fix to a cluster or resource, to edit it. A fix that changed after its message was posted is refused, and nothing runs. See [Approve or dismiss a fix from Slack or Microsoft Teams](/docs/ai/ai-sre#approve-or-dismiss-a-fix-from-slack-or-microsoft-teams).

## Approving a public note

When your project's public notes need approval and you turn on Slack for **Public Note Approval** in your notification settings, each public note that waits for a step you approve comes to your direct messages with OneUptime: who sent it, the step it waits for, the note, and three buttons. **Approve** approves it for that step; on the last step it reads **Approve and publish**, and the note is published at once. **Reject** opens a form that asks **Why are you rejecting it?**: a reason is required, and the note's author sees it. **View in OneUptime** opens the note. The buttons act as you, by the same rules as in OneUptime: you must be named on the step, yourself or through a team, and you cannot decide on a note you sent or approve two steps of the same note. You are answered in a message only you see. A press after somebody else decided, or after the note or its steps changed, decides nothing and says what happened. Once the note is decided, every approver's message about it, yours included, changes to say what happened: approved for its step and who it waits for now, published, rejected, changed or sent for approval again, published without approval, or deleted. It keeps **View in OneUptime**, and **Approve** and **Reject** are gone. If your Slack account is not connected, the answer asks you to connect it, and OneUptime approves the note for you once you have; for **Reject**, press it again. When the approval steps change while a note waits, your message about it changes too if the note no longer waits for your step or you are no longer asked, and whoever it waits for now gets a message of their own. See [Public note approval](/docs/incidents/notes-owners-and-feed#public-note-approval).

## Disconnecting

- **Disconnect** unlinks only your own Slack account, and removes your Slack notification method with it.
- **Uninstall OneUptime from Slack**, on **Project Settings** > **Workspace** > **Slack**, disconnects the project. OneUptime stops posting to Slack, and the **Workspace** menus stop listing it. The notification rules and summaries are kept for when you connect again.
- When a Slack admin uninstalls OneUptime from the workspace or revokes its access, nothing is disconnected in OneUptime. The project's Slack card says **Not working** at once, and the Project Owners and Project Admins are emailed. Press **Connect Again** on the card to install it again: the notification rules and summaries are kept.

> [!WARNING]
> Uninstalling also unlinks every member's own Slack account in the project, and removes the Slack notification methods and the steps of How to Reach Me that used them. People who were paged in Slack are paged on their other notification methods until they add Slack again.

## Your Slack data

OneUptime reads from Slack only what these features need, with the permissions you grant when you install it:

- **Messages addressed to OneUptime.** A message that @mentions it, one you send it in a direct message, and your replies in a conversation with it, with the earlier messages of that thread or direct message, so OneUptime AI can answer. Slack also sends it the other messages of the channels it is in; OneUptime neither answers nor keeps them.
- **Messages you save as notes.** A message you react to with 📌 or 📢, or pin, in the channel of an incident, alert, episode or maintenance event, saved as a note on that record with its author's name.
- **Names of channels and people.** The channels it can post to, so you can pick them, people's names, to show who wrote or did something, and who is in a record's own channel, read when the record's page shows it.
- **Email addresses.** The email address Slack has for a person, to match their Slack account to their OneUptime account when they have not connected it: to page them, to put them in an on-call user group, to add them to a record's channel, or to ask them to connect it.
- **User groups.** Your workspace's user groups, to pick one for an on-call schedule, and the people in one you connect, to keep it equal to whoever is on call.

What OneUptime keeps of it — the workspace's name, its channels, the Slack accounts people connect, the notes and the user groups — is stored with your project. The [Privacy Policy](https://oneuptime.com/legal/privacy) says how OneUptime handles your data.

## Troubleshooting

:::details A rule posts nothing
Check the rule's conditions with **Test Rule**: if the test arrives, the rule's conditions did not match the event. If it does not, **Test Failed** says why. For a private channel, invite the OneUptime app to it in Slack first. Every message OneUptime posts, and every one Slack refused, is listed in **Project Settings** > **Notifications** > **Notification Logs**, on the **Workspace** tab. For a message Slack refused, **Reason** says why and what to do.
:::

:::details The Slack card or a rule says Not working
The project's Slack card says **Not working**, since when and what Slack said, when Slack refuses every post OneUptime makes for the project: the app was uninstalled (`app_uninstalled`), its token was revoked (`token_revoked`), or the workspace was deactivated (`account_inactive`). The Project Owners and Project Admins are emailed once each time it happens, and **Setup Health** lists it. Press **Connect Again** on the card: the notification rules are kept, and post again once Slack is connected.

A rule whose channel refuses its posts says **Not working** on its card and in **Notification Rules**, with the channel and what Slack said: `is_archived`, `channel_not_found` or `not_in_channel`, or `team_access_not_granted` for a workspace of your organization OneUptime was removed from. Unarchive the channel, invite the OneUptime app to it again, or pick another channel on the rule. The next post that goes out there clears it, and so does editing the rule. Slack being busy (`ratelimited`, `service_unavailable`) marks nothing.
:::

:::details Someone is missing from a rule's channel
The rule's card says under **Then** who the rule invites. Each kind of person joins as they join the record: the people paged as they are paged, the Incident Commander when assigned, an owner when added, and whoever was on the record already when the channel was created. Someone OneUptime cannot find in Slack, by the account they connected or by their email address, cannot be added; OneUptime names them in the channel, with a link to connect their account. To add someone now, press **Add people** on the record's **Slack Channel** card.
:::

:::details Everybody left a private channel
Open the incident, alert, episode or event in OneUptime and press **Join channel** on its **Slack Channel** card, then **Add people** to bring the others back. It takes permission to edit the record, not a Slack admin: OneUptime's app is still in the channel, and adds them. If the card says OneUptime can't see the channel, the channel was deleted, or the app was removed from it: someone in the channel can add the app back by typing `/invite @OneUptime`.
:::

:::details Slack was not connected
When Slack sends you back without a connection, the page you started from says **Slack was not connected**, and one sentence says why: you lack the permission, the link was used or expired, you signed in to another workspace, or the server is not set up for Slack. See [Connecting did not finish](/docs/self-hosted/slack-integration#connecting-did-not-finish) for every sentence and what to do.
:::

:::details A button or command says my Slack account is not connected
Press **Connect Slack account** in that answer to connect it in one step, or link it under **User Settings** > **Workspace** > **Slack** with **Connect my account with Slack**. If you are no longer a member of the project, OneUptime says so instead, and acts on nothing for you.
:::

:::details OneUptime does not answer a reply in a thread
A reply with no mention is answered only in your own conversation with OneUptime AI: the thread under a question you asked it in a channel. In any other thread, such as the one under an incident's message, @mention OneUptime. If your Slack account is not connected, OneUptime asks you to connect it once in a conversation, not on every message: press **Connect Slack account** in that message, or link it under **User Settings** > **Workspace** > **Slack**. See [Asking OneUptime AI from Slack](#asking-oneuptime-ai-from-slack).
:::

:::details Notifications arrive, but buttons and commands do nothing
On a self-hosted server, Slack must be able to reach OneUptime for buttons, forms and commands; notifications need only outbound access. See [Network access for self-hosted deployments](/docs/self-hosted/slack-integration#network-access-for-self-hosted-deployments).
:::

## Next steps

:::cards
- [Microsoft Teams](/docs/workspace-connections/microsoft-teams): The same notifications and actions in Microsoft Teams.
- [Video Calls](/docs/workspace-connections/video-calls): Give every incident a call, posted with its updates.
- [Slack Integration](/docs/self-hosted/slack-integration): Set up the Slack app on a self-hosted server.
- [Declaring an Incident](/docs/incidents/declaring-incidents): Every way an incident starts, and what runs when it does.
:::
