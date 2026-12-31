# Incidents Overview

An incident is the record your team works from when something breaks: what is affected, how bad it is, where the response stands, who owns it, and everything written down along the way. Declaring one pages the right on-call rotation, tells its owners and — if you want it to — puts the outage on your status page, so customers know you are on it. Not sure whether a problem is an incident or an alert? [Which One Do I Use?](/docs/introduction/which-one#incident-alert-or-another-kind-of-problem) puts them side by side.

:::cards
- [Declaring an Incident](/docs/incidents/declaring-incidents): By hand, from a template, from a monitor, over the API or through a form.
- [Incident States & Severities](/docs/incidents/states-and-severities): The lifecycle, and what acknowledging and resolving do.
- [Incident Notes, Owners & Feed](/docs/incidents/notes-owners-and-feed): Updates for customers and for your team, and who hears about them.
- [Linked Alerts](/docs/incidents/linked-alerts): Tie the alerts an outage raised to the incident that explains them.
- [Episodes](/docs/incidents/episodes): Group related incidents and work on them as one.
- [Postmortems](/docs/incidents/postmortems): Write up what happened, and publish it on your status page.
- [Incident Settings & Automation](/docs/incidents/settings): Templates, custom fields, roles, measurements and rules.
:::

## At a glance

- **Its own product** — open **Incidents** from the **Products** menu in the top bar; the list is at `/dashboard/{projectId}/incidents`.
- **Three seeded states** — **Identified**, **Acknowledged** and **Resolved** are created for every new project. You can add your own; the three seeded ones can be renamed and recolored but never deleted.
- **Three seeded severities** — **Critical Incident**, **Major Incident** and **Minor Incident**. Severity is a label with a color and an order — it carries no behavior of its own.
- **Five ways in** — the **Declare Incident** wizard, **Create from Template**, a monitor criteria rule, `POST /api/incident`, or a [form](/docs/forms/index) that anyone with its link can fill in.
- **Numbered per project** — every incident gets an incident number from a per-project counter, shown with your project's prefix: `INC-42` in a new project, or `#42` with no prefix. The number comes before the incident's title on its pages, in the browser tab, in search and in the dialogs about it, so incidents that share a title are told apart.
- **Two kinds of notes** — private notes (internal notes) for your team, public notes for status page subscribers.
- **Alerts link to incidents** — link the alerts that are part of an incident, or declare an incident straight from alerts — from an alerts list or from an alert's own page — and acknowledge them as you do. See [Linked Alerts](/docs/incidents/linked-alerts).
- **Settings live under Incidents, not Project Settings** — states, severities, templates, custom fields and the rule engines are all at **Incidents → Settings** and **Incidents → Rules**.

## How it works

You can declare an incident by hand at 3am, or let a monitor declare it the moment its criteria match. Either way the incident is the same object, with the same lifecycle and the same paper trail at the end.

```mermaid title="From a problem to a coordinated response"
flowchart TB
    subgraph ways["Five ways in"]
        direction LR
        wizard["Wizard"]
        template["Template"]
        monitor["Monitor"]
        api["API"]
        form["Form"]
        wizard ~~~ template ~~~ monitor
        api ~~~ form
    end
    ways --> incident["New incident"]
    incident --> rules["Incident rules run"]
    rules --> oncall["On-call<br/>policies page"]
    rules --> owners["Owners are<br/>notified"]
    rules --> pages["Status pages<br/>updated"]
    oncall --> feed["Incident Feed"]
    owners --> feed
    pages --> feed
```

### 1. It gets declared

Five routes lead to the same object:

- **By hand** — from the Incidents list, click **Declare Incident**. That opens the **Declare New Incident** wizard, three steps long: **Incident Details**, **Resources Affected**, **On-Call & Roles**. The first step asks for a title, a severity and a description, with what most incidents never need folded under **More fields**. Only the first step asks for anything you have to answer: **Next** walks the rest, and **Declare Incident** is on the summary at the end.
  - **From alerts** — **Declare Incident** on a selection of alerts, or in one alert's header, opens the same wizard, prefilled from the alerts, links them to the new incident and, unless you untick the box, acknowledges them so they stop escalating — see [Linked Alerts](/docs/incidents/linked-alerts).
  - **From Ask AI** — in [Ask AI](/docs/ai/ask-ai), ask for an incident: it declares one as you, linked to the resource whose page you asked on, such as a host's. To write up a problem someone is already handling, or one that is already over, ask for it acknowledged or resolved: it starts in that state and pages no one — see [Declared already acknowledged or resolved](/docs/incidents/declaring-incidents#declared-already-acknowledged-or-resolved).
- **From a template** — click **Create from Template** and pick a saved **Incident Template**. Templates prefill title, description, severity, initial state, resources, on-call policies, owners and labels.
- **From a monitor** — a monitor criteria rule with the "declare an incident" toggle enabled creates the incident automatically the moment its filters match. Titles and descriptions there support `{{variable}}` templating.
- **Over the API** — `POST /api/incident` with an API key. The server fills in `declaredAt`, the created state, and the incident number for you.
- **Through a form** — somebody outside your team fills in a form you shared as a link, without a OneUptime account. The incident is declared hidden from status pages, from the form's incident template if it has one. See [Forms](/docs/forms/index).

Workflows open incidents too: the [Huntress](/docs/integrations/huntress) workflow turns each incident report its SOC sends into one incident, which pages the on-call policy you pick. See [Declaring an Incident](/docs/incidents/declaring-incidents) for the field-by-field walkthrough.

### 2. The right people find out

On creation OneUptime runs the automation you configured: privacy rules, owner rules, label rules, on-call rules and runbook rules. Any on-call policies attached to the incident — manually, from a template, or merged in by a matching on-call rule — are executed in parallel.

Owners are notified on the channels each of them turned on in **User Settings → Notification Settings**: email, SMS, voice call, push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost or webhook. If an incident has no owners at all, the notification falls back to the Project Owners rather than being dropped.

If the incident is visible on a status page and subscriber notifications are enabled, subscribers get told too: the subscribers of every status page that lists one of its monitors, or only of the pages you limited it to. See [One Status Page per Audience](/docs/status-pages/one-status-page-per-audience) for giving each audience a status page of its own.

> [!NOTE]
> Notifications are cron-driven and run every minute, so expect up to about a minute of delay rather than an instant send.

### 3. Your team works it

Responders acknowledge the incident, attach affected resources, link the alerts that belong to it, run runbooks, assign incident roles, and write things down as they learn them — private notes for the team, public notes for customers, plus the **Root Cause** and **Remediation** pages when the picture gets clearer. Everything they do lands in the **Incident Feed** on the **Overview** page.

### 4. It gets resolved

Clicking **Resolve** moves the incident to the resolved state, stamps the state timeline, stops the duration clock, gives back the monitors it holds, and removes the incident from the active section of any status page it was showing on. Nothing else has to change for that to happen — a status page shows only incidents in a state above the resolved state. See [What resolving does](/docs/incidents/states-and-severities#what-resolving-does).

After that you can write a [postmortem](/docs/incidents/postmortems) and, optionally, publish it to the status page.

## Key terms

A handful of words show up on every other page in this section. Get these straight first. The words used across OneUptime are in the [Glossary](/docs/introduction/glossary).

| Term                   | What it means                                                                                                                                       |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Incident**           | The record itself — title, description, severity, current state, affected resources, and everything written on it during the response.              |
| **Incident state**     | Where the incident is in its lifecycle. A project-scoped row with a name, color and `order`, plus the flags that give it meaning.                   |
| **Incident severity**  | How bad it is. A project-scoped row with a name, color and `order`. Purely a classification — nothing in the product treats one severity specially. |
| **Incident number**    | A per-project counter shown as `#42`, or with a prefix you configure, as `INC-42`.                                                                  |
| **Resources affected** | The monitors, hosts, Kubernetes clusters, Docker hosts, services and other infrastructure you attach to the incident.                               |
| **Public note**        | An update written for status page readers and subscribers. It renders on the status page timeline.                                                  |
| **Private note**       | An internal note (the `IncidentInternalNote` model) for the responding team. It never reaches a status page.                                        |
| **Owner**              | A user or team responsible for the incident. Owners get notified when it is created, when notes are posted, and when the state changes.             |
| **Incident feed**      | The append-only activity timeline on the incident's **Overview**, recording state changes, notes, owner changes, rule executions and notifications. |
| **State timeline**     | The record of which state the incident was in, when, and for how long — with the subscriber notification status for each transition.                |
| **Linked alert**       | An alert linked to the incident as part of its response. An alert can be linked to more than one incident, and keeps its own state.                 |

## The three states OneUptime seeds for every project

When a project is created, OneUptime seeds exactly three incident states, in this order:

```mermaid title="The states every new project starts with"
stateDiagram-v2
    direction TB
    [*] --> Identified: declared
    Identified --> Acknowledged: Acknowledge
    Identified --> Resolved: Resolve
    Acknowledged --> Resolved: Resolve
    Resolved --> [*]
```

| State            | Order | Color              | What it means                                                             |
| ---------------- | ----- | ------------------ | ------------------------------------------------------------------------- |
| **Identified**   | 1     | Red (`#fd625e`)    | The state a brand-new incident lands in. This is the created state.       |
| **Acknowledged** | 2     | Yellow (`#ffbf53`) | Somebody has picked the incident up and is working on it.                 |
| **Resolved**     | 3     | Green (`#2ab57d`)  | The incident is over. Resolving it is what takes it off your status page. |

The names are just labels — what actually drives behavior are three booleans on the state row: `isCreatedState`, `isAcknowledgedState` and `isResolvedState`. A project has one state with each flag.

That distinction matters more than it sounds:

- `isCreatedState` decides where a new incident starts. If no state is explicitly selected on create, OneUptime looks for the project's created state and uses it.
- `isAcknowledgedState` and `isResolvedState` mark the acknowledged and resolved states. Where an incident's state sits against them drives the **Acknowledge** and **Resolve** buttons in the incident header and the **Active Incidents** count badge in the side menu: an incident in the acknowledged state or any state after it is acknowledged, and one in the resolved state or any state after it is resolved.
- **Active Incidents** is defined purely as "the current state sits above the resolved state". A custom state you add above the resolved state is therefore active; one you place after it counts as resolved, as the resolved state does.

> [!NOTE]
> The first seeded state is named **Identified**, even though several descriptions inside the product still call it the created state. If you are looking for "Created" in your project's state list, it is the row named **Identified**.

You can add your own states at **Incidents → Settings → States & Severities → Incident State**. A new state is added just above the resolved state, and you drag the rows to reorder them; the **Counts as** column shows what an incident in each state counts as — not acknowledged, acknowledged or resolved. The three flagged states are tagged **Built-in**: they keep their order and cannot be deleted, but you can rename, recolor and move them, which is why the UI reads state names dynamically.

Order is enforced, not cosmetic: an incident cannot move to a state that sits earlier in the order than its current one. Full detail lives in [Incident States & Severities](/docs/incidents/states-and-severities).

## The three severities OneUptime seeds for every project

Every new project also gets three severities:

| Severity              | Order | Color              | What it means                                              |
| --------------------- | ----- | ------------------ | ---------------------------------------------------------- |
| **Critical Incident** | 1     | Maroon (`#b70400`) | Very high customer impact, needing an immediate response.  |
| **Major Incident**    | 2     | Red (`#fd625e`)    | Significant impact, usually needing an immediate response. |
| **Minor Incident**    | 3     | Yellow (`#ffbf53`) | Low impact, usually handled in working hours.              |

Severities have `name`, `description`, `color` and `order` and nothing else. There are no flags, and no code path treats "Critical Incident" differently from any other row. Severity is how humans triage, and it is available as a match criterion when you write on-call rules — but choosing a severity does not, on its own, page anyone.

Edit or add severities at **Incidents → Settings → States & Severities → Incident Severity**. The full seeded descriptions are in [Incident States & Severities](/docs/incidents/states-and-severities).

## Where incidents live in the dashboard

Open **Incidents** from the **Products** menu in the top bar. Its side menu is organized into sections:

| Section       | What you do there                                                                                                                                                          |
| ------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Overview**  | **All Incidents**, **Active Incidents**, **Postmortems** and **Action Items** — the second carries a red badge with the count of incidents in a state above the resolved state, the third lists every incident's postmortem, to filter by owner, severity or status, and the fourth lists every postmortem's action items, soonest due first. See [Postmortems](/docs/incidents/postmortems#see-every-action-item). |
| **Episodes**  | Incident episodes, a separate grouping feature with its own pages.                                                                                                         |
| **AI**        | **Insights**, **Activity**, **Settings**: what OneUptime AI learned from your incidents and everything it did for them, and what it may do on its own — with the rules for which incidents it investigates and fixes. See [AI SRE](/docs/ai/ai-sre). |
| **Workspace** | The chat workspaces this project has connected: **Slack**, **Microsoft Teams**, **Mattermost** and **Matrix**, each with its notification rules for incidents. With none connected, it holds **Connect a workspace**, a page that shows each chat workspace and how to connect it. |
| **Rules**     | The rule engines: **All Rules**, **Grouping Rules**, **On-Call Rules**, **Owner Rules**, **Runbook Rules**, **Privacy Rules**, **Label Rules**, **SLA Rules**, **Reminder Rules**, then **Audit Logs**: who created, changed or deleted any of them, and when. |
| **Settings** | **States & Severities**, **Templates & Notes**, **Fields & Workflow**, **Numbering**, **Data Retention**. |

**Overview** and **Episodes** are open; **AI**, **Workspace**, **Rules**, **Settings** and **Developer** are collapsed by default, so the menu opens on the lists you use every day. Click a section's title to expand it and find the pages the rest of these docs refer to; a section also opens by itself whenever you are on one of its pages. Incident configuration is not under Project Settings; it all lives here.

The incidents list itself shows **Incident Number**, **Title**, **State**, **Severity**, **Acknowledged By** (who did, with the time under the pointer), **Affected Resources**, **Declared**, **Resolved** (when it was resolved, off until you turn it on under **Columns** in the list's **⋯** menu), **Duration**, **Labels** and **Owners**. Each incident's **⋯** menu, at the end of its row, offers **Acknowledge** and **Resolve** while the incident can make that move, **Change State**, **Change Severity**, **Assign to Me** until you own it, and **Add Owner** to hand it to someone else. Select several incidents to do the same to all of them at once.

## What each page on an incident shows

Open an incident and its own side menu groups its pages like this:

| Side menu section | Pages                                                                                     |
| ----------------- | ----------------------------------------------------------------------------------------- |
| **Overview**      | **Overview**, **State Timeline**, **SLA**                                                 |
| **Investigation** | **Description**, **Root Cause**, **Remediation**, **Runbooks**, **Postmortem**, **Linked Alerts** |
| **Team**          | **Roles**, **On-Call Executions**, **Owners**                                             |
| **Notifications** | **Notification Logs**, **AI Activity** — collapsed until you click **Notifications**          |
| **Notes**         | **Private Notes**, **Public Notes**                                                       |
| **Developer**     | **Terraform**, **Crossplane**, **API**, **CLI**, **AI Assistants** — collapsed until you click **Developer** |
| **Advanced**      | **Custom Fields**, **Settings**, **Audit Logs**, **Delete Incident** — collapsed until you click **Advanced** |

What each one holds:

- **Overview** — the response at a glance. The header names the **Incident Commander** — whoever holds your project's primary role in **Incident Roles** — and the incident's **Owners**, teams first. While nobody holds that role and the incident is open, **Assign** stands in its place and opens a list of your project's people right under it: click someone to give them the role, and the header and **Incident Roles** name them at once. A resolved incident says **Not assigned**. While the incident is open, the commander's name hands the role on: point at it and a pencil shows after the role's name, a ring goes round the name and **Click to reassign** shows under it. Click it, or press Enter on it, and the same list opens under the name, with the person who holds the role ticked: whoever you pick takes the role over in one step, and the header, **Incident Roles** and the feed say so at once. Handing a role on is offered to whoever may change the incident's roles: the **Project Owner**, **Project Admin**, **Project Member**, **Incident Admin** and **Incident Member** roles, or **Edit Incident Member** in a custom role, when their permission reaches this incident. To anyone else the name is plain text. **Reassign** on the **Incident Roles** card hands any of the incident's roles on the same way, and needs the same permission. The header's line of states shows how far the incident has come: under each state it has reached, when that was, who or what moved it there and how long after it was declared, and under the first how long after impact began, when that is recorded. How long it has lasted stands beside its severity. **What happened** leads the page — the incident's description and **Root cause**, both changed with one **Edit** — then the **OneUptime AI** card — what OneUptime AI found, or why it did not start — with the **Incident Feed** below them. When a monitor declared the incident, **Evaluation details** under its root cause names the filters that matched and what each found, and **Show details** adds an excerpt of the response and the check itself. See [What an incident or alert keeps of the check](/docs/monitor/criteria-and-statuses#what-an-incident-or-alert-keeps-of-the-check). When a metrics monitor declared the incident, its telemetry card charts the metrics the monitor watched around when the incident started, with the value the monitor compared them with drawn as a line, the incident's own moments marked on the charts and what the monitor evaluated shaded: pick another time range (the hour or the day before it started, from its start to now, what the monitor saw, or a range of your own), drag across a chart to zoom in, or change a metric, filter it or add another one, all without leaving the incident. Its logs, traces and exceptions tabs follow the same time range, and the page's address keeps what you changed, so a link to it opens the same charts. When a log, trace or exception monitor declared it, the card lists what the monitor's query found in the window it evaluated, with the other signals on tabs beside it: pick another time range around the incident, or one of your own, and every tab follows, drag across the volume chart to zoom in, and **Reset** goes back to what the monitor saw. Beside them sit the **Affected Resources** card, with the monitor status the incident sets, the **Video Call** card, the **Incident Details** card (on-call policies, subscriber notifications, the status pages it is limited to, labels, incident number, and the incident's ID on a small **ID** line at its foot, one click from your clipboard), **Incident Roles** and the incident's custom fields. When your project has [measurements](/docs/incidents/settings#measurements), a **Measurements** card under **Incident Details** says what each one reads for this incident: **12 minutes**, **Running for 5 minutes**, **Not reached**.
- **State Timeline** — every state the incident has been in, drawn as a timeline: a band with each state as long as it lasted, and under it each change with when it began and ended, how long it lasted and the subscriber notification status. **View Cause** and **View Logs** explain why each change happened, and **Table** shows the same changes as a table, with **Starts At**, **Ends At** and **Duration**.
- **SLA** — SLA tracking for this incident.
- **Description**, **Root Cause**, **Remediation** — three markdown pages. The description is the one that shows on your status page. The Root Cause page also charts the metrics behind the incident, as the Overview's telemetry card does, so you can read them over any time range around it while you write down why it happened. When the incident kept no snapshot of a metric check (one declared by hand on a metrics monitor, say), it charts that monitor's metrics as the monitor reads them now, and says so.
- **Runbooks** — runbook executions attached to this incident.
- **Postmortem** — the write-up and its attachments, which you can optionally publish to the status page. Your team writes it together, on the page: everyone who has it open sees each edit as it is typed, and can comment on its words and mention the people it needs. There is no Save button, and **Version History** keeps its earlier versions. **Generate with AI** drafts it for you, and **Apply Template** — shown once the project has a postmortem template — starts it from one. Its attachments and the status page are on the **Publishing** card, under it: **Edit Publishing** asks for the **Postmortem Attachments**, then **Publish on Status Page**; only while that is on does it ask **Notify Subscribers** and **Postmortem Published At**, which turning publishing on sets to now. Subscribers are told once, when the postmortem is published: the first time the status page shows it, which takes **Publish on Status Page** on and a note written. Saving it again, or editing it while it is published, updates the status page and tells nobody; publishing it again after taking it off the status page tells them again. One published while the incident is hidden is sent when the incident is made visible. See [The postmortem](/docs/status-pages/subscribers#the-postmortem). The **Postmortem** card also shows where the postmortem stands, such as **Not Started**, **Draft** or **Completed**, and who owns it: see [Postmortems](/docs/incidents/postmortems).
- **Linked Alerts** — the alerts linked to this incident, with each alert's current state, and who linked it and when. Alerts have a matching **Linked Incidents** page. See [Linked Alerts](/docs/incidents/linked-alerts).
- **Roles**, **On-Call Executions**, **Owners** — who is on it, which policies fired, and who gets notified.
- **Notification Logs**, **AI Activity**, **Audit Logs** — what was sent and what changed.
- **Private Notes** and **Public Notes** — what your team and your customers were told. See [Incident Notes, Owners & Feed](/docs/incidents/notes-owners-and-feed).
- **Custom Fields**, **Settings**, **Delete Incident** — the **Settings** page holds **Visible on Status Page** and **Private Incident**, the **Status Page Scope** card that limits the incident to some status pages, and the **Reminders** card, whose **Send reminders** switch saves as soon as you flip it and shows when the next reminder goes out.

## Who was told

The incident's **Overview** has a **Who Was Told** card. It says who OneUptime told about the incident, by what, and what failed, read from what happened: its on-call policies' runs, and every Slack, Microsoft Teams or Mattermost message, email, SMS, call, push notification, WhatsApp or Telegram message and webhook sent about it.

- Its first words count the people and channels told, say who acknowledged the incident and how long after the first page, and how many notifications failed.
- Each person gets one line: how the page reached them (the on-call policy, the level, the team or schedule), by what, and where they stand: **Acknowledged**, **Notified**, **Sending**, **Failed** or **Not paged**. **Show details** lists each page and notification in order of time, with why one failed or why someone was not paged.
- A team or schedule that reached nobody, a policy that has not paged yet (one waiting for working hours, say), the channels posted to and the status page subscribers each get a line too. A busy incident lists its first people, with the rest one click away.
- While the incident is open, the card reads again every few seconds in the incident's first five minutes, then once a minute.
- It shows only what you can already read: a private incident's card is for those who can open the incident, and notifications or on-call policy runs you can't open are counted under the list, never named. **Notification Logs** has every message in full.

## How incidents fit with the rest of OneUptime

- **Monitors spot the problem; incidents record it.** A monitor criteria rule can declare an incident automatically, pre-filling title, severity, on-call policies, owners, labels and remediation notes. See [Incident and Alert Templating](/docs/monitor/incident-alert-templating) for the variables available there.
- **Alerts are the signals; incidents are the response.** Link the alerts an incident explains to it, from either side, and two project switches, on for new projects, acknowledge and resolve those alerts along with the incident. See [Linked Alerts](/docs/incidents/linked-alerts).
- **On-call policies do the paging.** Attach policies on the **On-Call & Roles** step of the declare wizard, on a template, or through **Incidents → Rules → On-Call Rules**. Every matching rule fires — the executed set is the union of all matches plus anything attached directly, deduplicated.
- **Runbooks tell people what to do.** Runbook rules attach a procedure automatically when a matching incident is created, and responders can start one by hand from the incident. See [Runbooks Overview](/docs/runbooks/index).
- **Status pages tell customers.** An incident shows in a status page's active list when the page lists one of its monitors, the page has incidents enabled, the incident is marked visible on the status page, and its current state sits above the resolved state. An incident limited to some status pages shows only on those. Private incidents are hidden from every status page, always. See [Status Pages Overview](/docs/status-pages/index) and [One Status Page per Audience](/docs/status-pages/one-status-page-per-audience).
- **Workflows automate around it.** The **On Create Incident**, **On Update Incident**, **On Create or Update Incident** and **On Delete Incident** triggers let you build no-code automation on top of the incident lifecycle. See [Workflows Overview](/docs/workflows/index).

## Next steps

:::cards
- [Declaring an Incident](/docs/incidents/declaring-incidents): Walk the wizard field by field, or declare from a template, a monitor or the API.
- [Incident States & Severities](/docs/incidents/states-and-severities): Add your own states and see exactly what each one does.
- [Status Pages Overview](/docs/status-pages/index): How incidents reach your customers.
- [Subscribers & Announcements](/docs/status-pages/subscribers): Who gets notified when an incident moves.
:::
