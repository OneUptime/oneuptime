# Declaring an Incident

Declaring an incident creates the record your team works from: it gets a number, a severity and a starting state, its on-call policies page people, and — unless you say otherwise — status page subscribers hear about it. This page walks through the five ways to declare one, field by field, and what happens the moment it exists.

:::cards
- [Declare one by hand](#declaring-one-by-hand): The three-step form, field by field.
- [Declare from a template](#declaring-from-a-template): The same kind of incident, prefilled every time.
- [Declare from monitor criteria](#declaring-automatically-from-monitor-criteria): Let a failing check open it for you.
- [Declare through the API](#declaring-through-the-api): From your own code, a script or another tool.
:::

## Five ways an incident gets declared

There are five ways an incident gets into OneUptime, and they all end up in the same place: a row in the `Incident` table with a severity, a current state, and a list of affected resources. The difference is only who fills in the fields — you at 3am, a saved template, a monitor's criteria, your own code calling the API, or somebody outside your team filling in a form.

| If you want to…                                              | Pick                                                                        |
| ------------------------------------------------------------ | --------------------------------------------------------------------------- |
| Open an incident by hand, filling in everything              | The **Declare Incident** wizard                                             |
| Open a recurring kind of incident with the fields pre-filled | **Create from Template**                                                    |
| Open one automatically when a monitor's checks fail          | A monitor criteria filter with **When filters match, declare an incident.** |
| Open one from your own code, a script, or another tool       | `POST /api/incident`                                                        |
| Let people outside your team report a problem through a link | A [form](/docs/forms/index)                                                 |

All five write the same model, so an incident opened by a probe looks exactly like one a responder opened by hand — apart from a few bookkeeping columns the server sets on automatic ones. Workflows write it too: the [Huntress](/docs/integrations/huntress) workflow opens one incident for each incident report its SOC sends.

> [!TIP]
> You can also declare an incident from alerts: **Declare Incident** on an alerts list, in an alert's header or on an alert's **Linked Incidents** page opens the same wizard, prefilled from the alerts, and links them to the new incident. A box on the form, ticked by default, also acknowledges the alerts, so they stop escalating. See [Linked Alerts](/docs/incidents/linked-alerts).

## Declaring one by hand

The **Declare New Incident** form asks for an incident in three steps — **Incident Details**, **Resources Affected** and **On-Call & Roles** — then shows a summary to review. When your project asks for some of its incident custom fields on create, a fourth step, **Details**, comes right after **Resources Affected**.

:::steps
1. Open **Incidents → All Incidents** and click **Declare Incident** at the top right of the **Incidents** list. The form opens on **Incident Details**.
2. Enter a **Title** and pick an **Incident Severity**. The rest of the form is optional.
3. Click **Next** through the remaining steps, filling in what you know now: monitors and other resources, on-call policies, roles.
4. Read the summary and click **Declare Incident**. You land on the new incident, and its **Incident Feed** starts recording.
:::

Only the first step has required fields, plus any custom field your admins marked **Required on Create**, which the **Details** step asks for. Every step before the summary has a plain **Next**, and **Declare Incident** is on the summary, the last step. In a hurry, fill in **Incident Details** and press **Next** through the other steps without filling them in: attaching resources, adding on-call policies and assigning roles can also wait for the incident's own pages. Pressing **Enter** in a field walks on too; it never declares before the summary.

> [!TIP]
> The options most incidents never need wait under a **More fields** header at the end of their step, folded; click it to open them. While it is folded, the header names what is inside and shows each option that is set, with its value — set by a template, say, or by a private alert you are declaring from — and it opens by itself when something in it needs fixing. The summary lists one of those options only when it is set — except **Notify Status Page Subscribers**, which it always lists, with who will be notified. **Owners** is listed too, always, with the owner rules that will add more: see [Who will own it](#who-will-own-it).

**From a resource's own page.** **Declare Incident** on the **Incidents** tab of a monitor, a host, a service, a cluster or most other resources opens the same form with that resource already picked on **Resources Affected**, so a title and a severity are all it takes, and the incident shows on the tab you started from.

:::details Which resource pages offer it, and what they pick
**Declare Incident** on the **Incidents** tab of a monitor, a host, a network device, a Kubernetes, Proxmox, Ceph or Docker Swarm cluster, a Docker or Podman host, a vCenter, an XCP-ng pool, an OpenStack cloud, a storage array, an IoT fleet, a database or a service opens the same wizard with that resource already picked on **Resources Affected** (a monitor under **Monitors**, anything else under **Other Affected Resources**), ahead of anything a template adds. **Create from Template** on that tab keeps the resource too. The breadcrumbs go back through the resource's tab, and once declared you land on the new incident, as from the incidents list.

An inventory item's **Incidents** tab picks the host, service or Kubernetes cluster the item points at, and the breadcrumbs go back through that resource's tab. **Create Alert** on a resource's **Alerts** tab works the same way: from a monitor it fills in the alert's **Monitor**, from anything else **Other Affected Resources**.

The resource is looked up with your own permissions: if you cannot read it, or it has been deleted, the form simply opens with nothing picked.
:::

### Step 1 — Incident Details

- **Title** — required. The one-line summary everyone will see in the list, in Slack, and (if the incident is visible) on your status page. Placeholder: `Incident Title`.
- **Incident Severity** — required. One of the severities configured for your project; new projects are seeded with **Critical Incident**, **Major Incident** and **Minor Incident**.
- **Description** — optional, written in Markdown. This is the field that renders on the status page, so write it for customers rather than for your team. An image you put in it is shown to everyone while the incident is visible on status pages, and only to your project's members while it is hidden. You can edit it later from **Description** in the incident side menu.

Under **More fields**:

- **Declared At** — starts at the moment you opened the page. This is the timestamp every duration on the incident is measured from, so back-date it if you are recording something that started earlier.
- **Initial State** — optional, and empty to start with. Left empty, the incident starts in the state flagged `isCreatedState`, which new projects seed as **Identified** — or in the template's initial state, when you declare from a template. Pick a later state only when you are recording an incident that was already past that point, acknowledged or resolved. Such an incident pages no one — see [Declared already acknowledged or resolved](#declared-already-acknowledged-or-resolved). A project can start the incidents you declare acknowledged when you leave this empty and page no on-call policy: then the help under it says so, and the summary always lists where the incident will start. See [Incidents declared by hand](/docs/incidents/states-and-severities#incidents-declared-by-hand).
- **Labels** — optional. Labels group related incidents so you can filter by them, and a team whose permissions are restricted to labels only sees the incidents that carry one of its labels.
- **Private Incident** — checkbox, off by default (`isPrivate`). A private incident is visible only to its owner users, the members of its owner teams, Project Admins and Project Owners — and it is hidden from every status page, regardless of any other setting, including the status pages it is limited to. The incidents list marks these with a red **Private** pill.
- **Owners** — optional. You become an owner of the incident you declare whatever you pick here; add the people and teams who should own it with you. Under the picker, each team you are a member of is one click away, and **Add all** adds them all: nothing is picked for you. Declaring from a template starts it with the template's owners, which you can change.

> [!NOTE]
> **Alerts and episodes start in the state you pick, too.** **Create Alert**, and **Create Episode** on the incident and alert episode lists, have the same **Initial State** under **More fields**. Left empty, the alert or episode starts in the project's created state. Pick a later state to record one that was already acknowledged or resolved: it starts in that state, its state timeline begins with it, and an episode recorded as resolved counts as resolved straight away. Its owners are not told about that first state on its own, and an incident episode's status page subscribers hear about it once, when the episode is created. An alert or episode recorded this way pages no one, as an incident does: see [Declared already acknowledged or resolved](#declared-already-acknowledged-or-resolved). Through the API, the same choice is `currentAlertStateId` or `currentIncidentStateId` — see [The state a new record starts in](/docs/api-reference/api-reference#the-state-a-new-record-starts-in).

:::details Writing in the Markdown editor
The description — like notes, root cause, remediation and rich text custom fields — is written in the Markdown editor. It opens in visual mode, which shows the text formatted; **Markdown** on its toolbar switches to Markdown mode, which shows the Markdown source, and **Visual** switches back. In a list, **Indent** and **Outdent** on its toolbar, or Tab and Shift+Tab, nest an item under the one above it and move it back out; where there is nothing to nest under, and outside a list, Tab moves on to the next field as usual. In visual mode, **Code Block**, **Table** and **Task List** in the middle or at the end of a line split the line at the cursor and put the new block on lines of its own — at the edge of a bold word, a link or inline code too, without leaving empty formatting behind — and **Task List** in a list item adds its task to that item's list rather than as a sub-task. In Markdown mode, **Code Block** and **Table** go in at the cursor, so start a new line for them first, **Task List** turns the cursor's line into a task, and **Numbered List** numbers each level of a nested list from 1. The toolbar stays on one line: forms with the editor open in a wide dialog, so on most screens every button fits, and where they do not — on a phone, or in a narrow window — the buttons that do not fit are under **More formatting** (**⋯**) at the end of the toolbar, in the same order, and each one you pick there goes in where the cursor was. On the narrowest screens the **Markdown** switch moves under it too.

**Undoing.** In visual mode, Ctrl+Z (Cmd+Z on a Mac) takes back your changes one at a time, newest first — what you typed and the editor's own edits alike: an indent or an outdent, a block it put into a line, a formatted or block paste — and Ctrl+Shift+Z (Cmd+Shift+Z) or Ctrl+Y puts them back in the same order. In Markdown mode, Ctrl+Z takes back an indent or an outdent, a list button's change and a formatted paste, but not what the **Code Block**, **Table** and **Horizontal Rule** buttons put in.

**Pasting into it.** Pasting from Word, Google Docs or a OneUptime page — another incident's description, say — keeps the lists and their nesting, the links and the formatting, and pasted `•` bullets become a real list. Links that are only an icon, such as the anchor next to a heading on GitHub, are left out. In visual mode, code or a quote pasted into a line becomes a block of its own, splitting the line, and a list pasted into a list item joins that item's list instead of nesting inside it — pasted into the empty item that Enter leaves, it takes that item's place — while a code block, a quote or a table pasted into an item stays inside it. In Markdown mode, what the paste turns into blocks — code, a quote, a list, a heading, several paragraphs — goes on lines of its own, with a blank line either side, when it lands in the middle of a line, and a list pasted at the end of a list item's line, or after a bare `- `, joins that list at the item's indentation; Markdown you copied as plain text goes in at the cursor exactly as it is. Whatever you paste inside a code block stays exactly as you copied it. Pasting over a selection that spans several items, paragraphs or table cells replaces it, as typing would. In visual mode, a paste or the **Code** button over table cells keeps every cell and column, a paste leaves nothing behind as an empty bullet, quote or code block, and when the selection ends inside a code block, only the rest of that code line joins the text.

**Copying out of a note.** A code block copied from a note or a description pastes back as a code block in its language, and so does a line of one copied with its line break, as a triple-click copies it in Chrome, Edge and Safari. A word or part of a line copied out of a code block pastes as inline code. In Chrome, Edge and Safari, lines copied from a code view drawn as a table — the YAML tab of a Kubernetes resource, the frames of an exception's stack trace — paste as their plain text, indentation kept.
:::

### Step 2 — Resources Affected

The monitors come first, on their own, because status pages see an incident through its monitors, and the status the monitors change to sits right under them.

- **Monitors** — a search box that attaches the monitors the incident affects; its **Labels** tab adds every monitor with a label at once. A status page shows an incident, and notifies its subscribers about it, when it lists one of the incident's monitors, so these are what decide which status pages hear about it (`monitors` on the incident).
- **Change Monitor Status to** — optional, and shown only once at least one monitor is picked. Picks a monitor status that is applied to every monitor attached to this incident, so declaring the incident and marking the monitors degraded is one action rather than two. A monitor that other incidents declared by hand, or a maintenance event in progress, hold in a more severe status keeps it until they let go: see [Monitoring while an incident is open](#monitoring-while-an-incident-is-open). Declaring from a template that sets one starts with the template's status, shown as soon as you pick a monitor. With no monitor picked no status is saved, the template's included; remove the last monitor and the field goes away until you pick another, which brings your choice back. A monitor's status is shared by every status page that lists it, so with status pages picked under **More fields**, the form reminds you that the change also shows on the pages you did not pick.
- **Pause Monitoring** — shown once at least one monitor is picked, and ticked. Ticked, the incident pauses its monitors' checks until it is resolved, so the status above stays on them. Untick it to keep them checked while the incident is open: their checks keep setting their status, and keep opening incidents and alerts. A monitor set to keep monitoring during incidents is never paused, ticked or not (`pauseMonitoring` on the incident). See [Monitoring while an incident is open](#monitoring-while-an-incident-is-open).
- **Other Affected Resources** — a second search box for everything else the incident affects: hosts, network devices, Kubernetes clusters, Docker and Podman hosts, Proxmox, Ceph and Docker Swarm clusters, vCenters, storage arrays, IoT fleets, databases, cloud resources and services — everything besides monitors that the incident's own **Affected Resources** card offers. Under the hood these are separate relations on the incident (`hosts`, `kubernetesClusters`, `dockerHosts`, `podmanHosts`, `services` and more), but the form collapses them into one picker.

**Other Affected Resources** searches every kind it offers at once. A resource is found by its name or description, a network device also by the address it is polled at or its DNS name, and a host by the name its agent reports or one of its IP addresses. The results are grouped under their kind, a device's address beside its name. Once they hold more than one kind, a row above them narrows the list to one kind and says how many of each match, and a kind with more matches than fit offers to show more of them. Archived resources are not offered. When the search matches monitors too, a line under the results says how many, and that monitors are picked under **Monitors**.

A monitor can say what it watches — **Monitor → Overview → Linked Resources**, the same kinds of resources as **Other Affected Resources**, network devices aside. Pick such a monitor and what it is linked to is added to **Other Affected Resources** right away, and a line under the field names what was added. Remove anything you do not want before you declare: nothing is added again for that monitor while you stay on the form, and taking the monitor off leaves what it added. The same happens when a monitor comes from a template or from the page you declared on, and on **Create Alert** and **Schedule Maintenance**.

The incident's **Affected Resources** card asks the same way when you edit it later: **Monitors**, **Change Monitor Status to** once there is a monitor, then **Other Affected Resources**. Saving an incident with no monitor left keeps the status it had.

Under **More fields**:

- **Limit to these status pages** — optional. Left empty, the incident shows on, and notifies the subscribers of, every status page that lists its monitors. Pick pages here and only the picked pages among those are used; the **Labels** tab adds every page with a label at once. The form warns you when a picked page lists none of the incident's monitors, and when the incident is private, which hides it from every status page. See [One Status Page per Audience](/docs/status-pages/one-status-page-per-audience).
- **Notify Status Page Subscribers** — checkbox, on by default. Controls whether subscribers are notified about the incident being created (`shouldStatusPageSubscribersBeNotifiedOnIncidentCreated`). A project can start it unticked instead, and its description then says so: see [Subscriber notifications](/docs/incidents/settings#subscriber-notifications). In such a project, the summary's **No** has **Change to Yes** beside it, which ticks the box without going back to this step. Folding it under **More fields** changes nothing it does: it still starts as the project says, and the summary always lists it. Under it, and again on the summary before you submit, **Will notify** lists the status pages that will be told, with an "up to" subscriber count per channel, and the pages that will not be told and why. When nobody will be told (no monitor is attached, no status page lists the monitors, or the pages have no subscribers yet) it shows nothing, and it warns only when the incident's status page scope is the reason. On the summary, **Preview**, beside **Yes**, shows the email each of those status pages' subscribers will get, and **Send test to me** sends it to your own account email; see [Previewing the email before it is sent](/docs/status-pages/subscribers#previewing-the-email-before-it-is-sent). Turn it off for internal noise you still want recorded. The incident then stays quiet by default: new public notes on it, and the state-change modal on its overview page (**Acknowledge**, **Resolve**, or picking another state), start with their own **Notify Status Page Subscribers** checkbox off. The manual form on the **State Timeline** page and the bulk **Change State** action in the incidents list still start with it on.

> [!IMPORTANT]
> **Attach monitors even when it feels redundant.** The link between an incident and a status page runs through the incident's monitors: a status page shows an incident, and notifies its subscribers about it, when one of its resources is one of the incident's monitors. **Limit to these status pages** can only narrow that list, never add to it, and a status page with **Only Show Incidents Scoped to This Page** on shows only the incidents limited to it. An incident with no monitors attached notifies no status page subscriber at all. See [Status Page Resources & Groups](/docs/status-pages/resources-and-groups).

The **Should be visible on status page?** flag (`isVisibleOnStatusPage`) is not on the wizard; it defaults to true. Change it afterwards from **Settings** in the incident side menu, where it is labeled **Visible on Status Page**.

**Declaring hidden and publishing later.** An incident that is hidden from status pages when it is created tells no subscriber, and its notification status reads **Skipped: hidden from status pages**. When you later turn **Visible on Status Page** on, the edit form offers **Notify subscribers that this incident was created**, so the routine of declaring hidden, working out who is affected and then publishing still tells them. It starts ticked while the incident is unresolved and unticked once it is resolved, so publishing an old incident for the record does not announce it as new. It is only offered when the incident was declared with **Notify Status Page Subscribers** on and is not private — so not for an incident reported through a [form](/docs/forms/on-submit), which is declared hidden with it off. Through the API, send `"miscDataProps": {"notifySubscribersOfIncidentCreatedOnPublish": true}` with the update that sets `isVisibleOnStatusPage` to `true`, or set `subscriberNotificationStatusOnIncidentCreated` back to `Pending` yourself. A postmortem published while the incident was hidden needs no box: turning **Visible on Status Page** on sends it once, as described in [The postmortem](/docs/status-pages/subscribers#the-postmortem).

### Details — your incident custom fields

This step appears only when at least one incident custom field has **Show on Create** turned on at **Incidents → Settings → Fields & Workflow → Custom Fields** — or, when you declare from a template, when the template's **Custom Fields on Create** asks for one. It asks for those fields, in their **Order** — the order they are dragged into on that settings page — with the input their type calls for — a dropdown, a number, a date, a yes/no switch, long text, or rich text in the Markdown editor. It is also left out for someone who cannot read the project's incident custom fields: on OneUptime Cloud they need the **Growth** plan or above, and a role that can view incident custom fields.

- A field marked **Required on Create** must be filled in before you can declare. A required yes/no field — an acknowledgement, say — must be switched on.
- A 0 or a switch left off is an answer, and is saved as one.
- A field whose value is copied from a monitor custom field is not asked once the incident has a monitor, because the value is copied from the monitor when the incident is created.
- Declaring from a template starts the step with the template's values, and the template's values for fields the step does not ask about are kept as they are. A value you clear on the step stays cleared. A template value that no longer fits its field — a dropdown option removed since — is left out rather than refusing the incident.
- Declaring from a template also follows the template's **Custom Fields on Create**. A field it marks **Required** or **Optional** is asked even when the project does not show it on create, a field it marks **Hidden** is not asked — the template's value for it still applies — and a field left on **Default** follows its own **Show on Create** and **Required on Create**. See [Custom fields on create](/docs/incidents/settings#custom-fields-on-create).

**Required on Create** is checked by the dashboard only, and so is a template's **Custom Fields on Create**. Incidents created by monitors, the API, Slack, Microsoft Teams or AI can leave a field empty, and every field stays optional on the incident's **Custom Fields** page afterwards, so fixing one value mid-outage never demands all the others. See [Custom fields](/docs/incidents/settings#custom-fields) for the field types and settings.

### Step 3 — On-Call & Roles

- **On-Call Policy** — a multi-select of the on-call policies to page as soon as the incident is declared. This maps to `onCallDutyPolicies` on the incident.
- **Assign Incident Roles** — who takes each role your project defines, one card per role. A role tagged **Primary** that you leave empty is yours: you take it when the incident is declared, and the summary says so. A role that takes one person says so once it has one; a role that takes several keeps its picker.

This is the only place an on-call policy is attached to an incident directly. Severities do not carry an on-call policy — severity is a label, and it only influences paging as a *match criterion* inside an on-call rule. Rules configured at **Incidents → Rules → On-Call Rules** add their policies on top of whatever you pick here; the final set that runs is the deduplicated union of both. An incident declared in a later state runs none of them — see [Declared already acknowledged or resolved](#declared-already-acknowledged-or-resolved). In a project that starts incidents declared by hand acknowledged, picking no policy here is what starts yours acknowledged, and a line under the field says so while none is picked: pick one to have its people paged.

Roles themselves are configured at **Incidents → Settings → Fields & Workflow → Incident Roles**. A new project has one, Incident Commander; add Responder, Communications Lead or whatever else your process needs there. If you pick nobody for Incident Commander, you become it when the incident is declared.

### Who will own it

The summary always lists **Owners**: the people and teams you picked, then, under **Added by owner rules**, each [owner rule](/docs/configuration/label-and-owner-rules) that matches what you filled in, by name, with the people and teams it will add. OneUptime works this out on the server, with the rules that declaring runs, so it follows the title, the labels and the resources you pick. While it does, the summary says so; when it cannot, the summary says that the rules still run when the incident is declared, and declaring works as before. Someone who may not read the owner rules is told nothing about them. A master admin, who runs the whole installation, is not made an owner of what they create, so their summary lists only the owners they pick and the ones the rules add.

**Create Alert**, and **Create Episode** on the incident and alert episode lists, ask for owners and list the owner rules the same way. An owner rule can also add the team of the person who declares an incident: see [The creator's team](/docs/configuration/label-and-owner-rules#the-creators-team).

## Declaring from a template

If you keep declaring the same shape of incident — the same title pattern, the same severity, the same on-call policy — save it once as a template, then declare from it:

:::steps
1. On the **Incidents** list, click **Create from Template** (the outline button next to **Declare Incident**). A **Create Incident from Template** modal opens, with a **Select Incident Template** dropdown.
2. Pick a template. The create form opens pre-filled.
3. Change anything that differs this time, then walk the steps and declare as usual.
:::

If your project has no templates yet, you get a **No Incident Templates** modal instead, with a **Create Template** button that takes you to **Incidents → Settings → Templates & Notes → Incident Templates**.

Templates are built with their own four-step wizard — **Template Info**, **Incident Details**, **Resources Affected**, **On-Call** — plus **Custom Fields** and **Custom Fields on Create** steps after **Resources Affected** when your project has incident custom fields. The template's **Initial Incident State**, **Owners** and **Labels** are under **More fields** at the end of **Incident Details**. **Resources Affected** asks as the declare form does — **Monitors**, then **Change Monitor Status to**, then **Other Affected Resources**, with **Limit to these status pages** under **More fields** — except that a template always asks for the monitor status: it also applies to the monitors picked when an incident is declared from the template. These are the fields:

| Field                           | Purpose                                                |
| ------------------------------- | ------------------------------------------------------ |
| **Template Name**               | How the template is identified in the picker.          |
| **Template Description**        | A note to your future self about when to reach for it. |
| **Title**                       | The title pre-filled onto the incident.                |
| **Description**                 | Markdown description pre-filled onto the incident.     |
| **Incident Severity**           | Severity pre-filled onto the incident.                 |
| **Initial Incident State**      | The state incidents from this template start in. Left empty, the usual starting state. An incident that starts acknowledged or resolved pages no one. |
| **Monitors**                    | Monitors to attach.                                    |
| **Change Monitor Status to**    | Monitor status to apply to the incident's monitors, including ones picked when it is declared. |
| **Other Affected Resources**    | Hosts, clusters and services to attach.                |
| **Limit to these status pages** | Status pages the incident is limited to.               |
| **On-Call Policy**              | Policies to execute when the incident is created.      |
| **Owners**                      | People and teams that own incidents created from this template, picked from one list. |
| **Labels**                      | Labels applied to the incident.                        |
| **Custom Fields**               | Values for the incident's custom fields.               |
| **Custom Fields on Create**     | Which custom fields the **Details** step asks for, and which must be filled in. |

A few quick rules:

- Templates are not editable from the templates list — you create one, then open it to change it.
- A template only fills a field you left empty. On the create page the template is applied as a pre-fill you can overwrite; on the server — for a form that declares from a template — a field is filled from the template only when the request left that field `undefined`. Whatever the caller supplied always wins.
- The **Details** step follows the template's **Custom Fields on Create**, as [described above](#details-your-incident-custom-fields).
- Custom field values merge one field at a time. A template's values fill in the custom fields the incident is declared without; a value set on the **Details** step, or sent in the request's `customFields`, always wins — `0`, `false` and `null` included. A field copied from a monitor custom field still takes the monitor's value.
- An existing template's custom field values are on its **Custom Fields** card, next to its other cards.
- The template's **Owners** are added before the incident's Slack and Microsoft Teams channels are created, so a notification rule that asks who owns the incident matches them, and one that invites incident owners to a new channel invites them too. Declaring from a template in the dashboard adds them without the "you were added" notification; a [form](/docs/forms/on-submit) with a template notifies them, and holds the incident's **Incident created** notification until they are added, so it goes to them rather than to the Project Owners.

## Declaring automatically from monitor criteria

Most incidents should not need a human to type them in. A monitor's criteria can declare one the moment a filter matches:

:::steps
1. Open the monitor, choose **Criteria** in its side menu and click **Edit Criteria**. (A new monitor asks for the same criteria while you create it.)
2. In the criteria filter that should declare, turn on **When filters match, declare an incident.** A **Create Incident** section appears with an **Add Incident** button — one criteria filter can declare more than one incident.
3. Fill in the incident's fields (below) and save. The next time the filter matches, the incident is declared and pages its on-call policies.
:::

Each incident entry has:

- **Incident Title** — supports templating; the placeholder suggests something like `{{monitorName}} is down`.
- **Severity** — required.
- **Incident Description** — also templated.
- **On-Call → On-Call Policies** — policies executed when this incident is created.
- **Incident Roles** — who takes each role on the incident, picked on the same cards as **Assign Incident Roles** on the declare form, one per role. Shown when your project has incident roles.
- **Ownership & Labels → Owners** (people and teams, picked from one list), **Labels**.
- **More fields → Auto Resolve Incident** (resolves the incident automatically when the criteria stop matching), **Show Incident on Status Page**, **Private Incident** and **Remediation Notes**.

For the full list of `{{variable}}` placeholders you can use in the title, description and remediation notes, see [Incident & Alert Templating](/docs/monitor/incident-alert-templating).

Incidents created this way are tagged by the server: `isCreatedAutomatically` is set, `createdCriteriaId` records which criteria filter fired, and `createdByProbe` records which probe saw it. Everything else about them behaves exactly like a hand-declared incident.

An incident a monitor declares is linked to what the monitor watches: whatever its configuration names (the host of a host monitor, the cluster of a Kubernetes monitor, the services of a logs monitor) and everything under its **Linked Resources**. A website or API monitor's configuration names no infrastructure, so link it to the cluster, hosts or database behind the site: its incidents are then on those resources' pages, and OneUptime AI can investigate them there and the cluster's or resource's AI fix can act on them (see [AI SRE](/docs/ai/ai-sre#which-incidents-a-clusters-fixes-act-on)). Alerts a monitor creates are linked the same way.

## Declaring through the API

The incident model exposes a standard CRUD endpoint, so `POST /api/incident` creates one. Authenticate with an API key generated at **Project Settings → Advanced → API Keys**, sent in the `apikey` header — the key identifies the project, so you do not need to pass a project id separately.

```bash
curl -X POST https://oneuptime.com/api/incident \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "title": "Checkout latency above SLO",
      "description": "Investigating elevated p99 latency on the checkout service.",
      "incidentSeverityId": "<incident-severity-id>"
    }
  }'
```

Useful fields on the request body:

| Field                    | Required | Notes                                                                                                                                                                                                                                       |
| ------------------------ | -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `title`                  | Yes      | The incident's title.                                                                                                                                                                                                                       |
| `incidentSeverityId`     | Yes      | One of your project's severities. The server checks that it belongs to the same project as the API key, and rejects the request if it does not.                                                                                          |
| `declaredAt`             | No       | Optional here even though the form requires it. Omit it and the server uses the current time.                                                                                                                                               |
| `currentIncidentStateId` | No       | The state to start in; left out, the created state. Checked against the API key's project, like the severity. The same check applies to the monitor status behind **Change Monitor Status to**.                                         |
| `statusPages`            | No       | The ids of the status pages to limit the incident to, all from the same project. Leave it out to reach every status page that lists the incident's monitors. `isScopedToStatusPages` is worked out from it, and a value you send for that is ignored. See [One Status Page per Audience](/docs/status-pages/one-status-page-per-audience). |
| `customFields`           | No       | The incident's custom field values, keyed by each field's name. Each value you send must fit its field — a number for a **Number** field, one of the options for a **Dropdown (single select)** — or the request is refused with a `400` error naming the field. **Required on Create** is not checked here. See [Custom field values through the API](/docs/incidents/settings#custom-field-values-through-the-api). |

To add owners as the incident is declared, send their ids in `miscDataProps`, as `{ "ownerUsers": ["<user id>"], "ownerTeams": ["<team id>"] }`. A request whose caller may not add those owners is refused before anything is saved; otherwise they are added once the incident exists, without the "you were added" notification. An API key is not a person: it is not made an owner, and no owner rule adds a creator's team for it. To ask which owner rules would run, send the incident as the form holds it — `title`, `description`, `severityId`, `labelIds`, `monitorIds` and the other resources' ids — to `POST /api/incident/owner-rule-preview`: the answer lists each rule that would add someone, with the ids of whom it adds. For an alert, it is `POST /api/alert/owner-rule-preview`. A workflow's **Create One Incident** step takes them under **Owner Users** and **Owner Teams**, and the MCP server's `create_incident` tool as `ownerUsers` and `ownerTeams`. Owners handed over with the declare are told it was declared; owners a separate request adds more than a minute later are told only that they were added.

An API key cannot declare from a template: a request that sends `createdIncidentTemplateId` is refused. OneUptime sets that column itself, for incidents reported through a [form](/docs/forms/on-submit) and for a workflow's **Create One Incident** step, which declares from the template picked under its **Incident Template** setting (see [Declaring an incident from a template](/docs/workflows/components#declaring-an-incident-from-a-template)). To declare from a template over the API, read the template from `/api/incident-templates` and send its values in the request.

Related endpoints are `/api/incident-state`, `/api/incident-severity` and `/api/incident-state-timeline`. The generated [API reference](/reference) has the exact request and response shapes for each, including how relation fields such as monitors are expressed.

## Reporting through a form

The fifth way in is for people outside your team. A form is a page you share as a link: anyone who has it can report a problem without a OneUptime account, and each submission declares an incident. You build what the form asks — a title, a description, a severity, monitors, custom fields, questions of your own — and decide how the answers become the incident: a default severity, an incident template to declare from, and monitors, labels, on-call policies and owners to always add.

Incidents reported this way are declared hidden from status pages, with **Notify Status Page Subscribers** off, so a responder triages them before anything is public, and a private note records who reported them. Forms are a product of their own, under **Forms** in the **Products** menu, and can schedule maintenance events too; see [Forms](/docs/forms/index).

## Incident numbers and prefixes

Every incident gets a sequential number from a per-project counter, assigned by the server at creation time. Two columns hold it: `incidentNumber` (the raw integer) and `incidentNumberWithPrefix` (what you actually see). With no prefix configured, the display value is `#42`.

:::steps
1. Go to **Incidents → Settings → Numbering** and click **Update** on the **Number Prefix** card.
2. Type the prefix in **Incident Number Prefix**. The field previews the number as you type: `INC-` makes it `INC-42`. Leave it empty to keep the default `#`.
3. Click **Save Changes**. Incidents declared from now on get the new prefix; existing incidents keep their numbers.
:::

The same dialog has **Incident Episode Number Prefix** for episode numbering. [Number prefixes](/docs/incidents/settings#number-prefixes) lists the rules a prefix follows. To carry on from another tool's numbers, set **Next Incident Number** on the **Next Number** card of the same page: see [Next numbers](/docs/incidents/settings#next-numbers).

The number appears as the first column of the incidents list, links to the incident, and shows up as **Incident Number** on the incident's **Overview**.

## What happens the moment an incident is declared

The create call does more than write a row:

```mermaid title="What one create call sets off"
flowchart TB
    request["Create request"] --> fill["Server fills the gaps"]
    fill --> template["Template applied, if any"]
    template --> rules["Rules, in this order:<br/>Privacy, Owner, Label,<br/>On-call, Runbook"]
    rules --> policies["On-call policies execute"]
    policies --> subscribers["Subscribers queued"]
    subscribers --> workflows["Workflows fire"]
```

In order:

1. **The server fills the gaps.** `declaredAt` defaults to now, the current state defaults to the project's `isCreatedState` state, and the incident number and prefixed number are assigned from the project counter.
2. **A template is applied**, when a form or a workflow's **Create One Incident** step declares the incident from one (`createdIncidentTemplateId`) — filling only fields the caller left undefined; a state the caller names wins over the template's. The dashboard applies a template in the form instead, before the request is sent.
3. **Privacy rules run**, marking the incident private when a matching rule says so. This is the first rule engine to run, so everything after it sees the right privacy setting.
4. **Owner rules run**, adding the owner users and teams that matching rules name. A rule that lists teams under **Creator's Team** also adds the ones the person who declared the incident is in.
5. **Label rules run**, adding labels that match the incident.
6. **On-call rules run.** Every enabled rule at **Incidents → Rules → On-Call Rules** whose criteria match adds its policies to the incident. There is no priority order and no short-circuit — all matching rules fire and the policies are deduplicated.
7. **Runbook rules run**, attaching and starting matching runbooks. See [Runbooks](/docs/runbooks/index).
8. **On-call policies execute.** Every policy on the incident — picked in the wizard, inherited from a template, or added by a rule — is executed in parallel with the event type `IncidentCreated`. One policy failing does not stop the others. An archived policy pages no one: its execution log on the incident says it was not executed because the policy is archived. An incident declared already acknowledged or resolved runs none of them; see [Declared already acknowledged or resolved](#declared-already-acknowledged-or-resolved) below.
9. **Subscribers are queued**, if **Notify Status Page Subscribers** was left on and the incident is visible on the status page. Delivery is handled by a background job, not inline with your request, and goes to the status pages the incident reaches: the ones that list its monitors, narrowed by **Limit to these status pages**, and without the pages that only show incidents limited to them when it is not limited. An archived status page sends nothing. Its progress shows as **Subscriber Notification Status** on the incident's **Overview**: what was sent and what failed on each status page, and **Retry** or **Resend** once it has settled. See [Checking what was sent](/docs/status-pages/subscribers#checking-what-was-sent).
10. **Workflows fire.** The **On Create Incident** trigger starts any workflow built on it. See [Workflows Overview](/docs/workflows/index).

From there the incident is live: it counts toward the **Active Incidents** badge in the Incidents side menu (any state above your resolved state counts as active), it appears on the status pages that carry one of its monitors (only the picked ones, if you limited it), and its **State Timeline** starts recording. Its monitors are put in its **Change Monitor Status to** status and, declared by hand, their checks are paused until it is resolved: see [Monitoring while an incident is open](#monitoring-while-an-incident-is-open).

### When many incidents open at once, or a server stops

The rules, the pages and grouping run right away, in the server that received the create. What comes after them runs in a background job: the incident's Slack and Microsoft Teams channels and its **Incident Created** post, video calls, its SLA, reminders, and OneUptime AI. Each worker runs a set number of these jobs at a time (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 by default). In an alert storm, the rest wait their turn in the queue. A project with fewer new incidents goes first, so one project's storm does not hold up another project's channels. Paging never waits in this queue. An incident resolved before its job runs gets no channel of its own; its **Incident Created** post still goes to the channels your rules name.

If the server that received the create stops before the rules and pages are done (a deploy or a crash), the job takes over about a minute later. It runs every step that was not finished, and nothing runs twice. Owners and labels already added are not added again. A policy that already paged is not paged again, and a policy that never ran still pages. It also changes the status of the incident's monitors and pauses their checks, with the permissions of whoever declared the incident. If a single step fails while the server keeps running, because the database did not answer for a moment, for example, the job runs that step a few seconds later. An incident whose privacy rules could not be read is private, and no channel hears of it, until they are.

### Declared already acknowledged or resolved

Picking a later **Initial State** — on the form, through a template's **Initial Incident State**, with `currentIncidentStateId` from the API, Terraform or a workflow, or by asking [Ask AI](/docs/ai/ask-ai) for an incident already acknowledged or resolved — records an incident that someone is already handling, or that is already over. So does declaring one by hand that pages no one, in a project that starts those acknowledged ([Incidents declared by hand](/docs/incidents/states-and-severities#incidents-declared-by-hand)). It is not treated as a new emergency:

```mermaid title="What a new incident sets off, by the state it starts in"
flowchart TB
    start{"Starting state"} -->|"Created state,<br/>the default"| live["Treated as<br/>new: pages<br/>on-call"]
    start -->|"At or past<br/>acknowledged"| acked["Recorded:<br/>pages no one"]
    start -->|"At or past<br/>resolved"| over["Recorded<br/>as over"]
    over --> quiet["No grouping,<br/>runbooks, AI,<br/>channel or SLA"]
```

- **At or past your acknowledged state** — **Acknowledged**, or any state placed below it at **Incidents → Settings → States & Severities → Incident State** — no on-call policy runs, so no one is paged. The incident still lists its policies, the ones you picked and the ones on-call rules add, and its feed says why in one line: _No one was paged. This incident was created already acknowledged, so its on-call policy **Primary** was not run._ Its SLA, if a rule gives it one, starts already responded to. Everything else below runs as for any new incident.
- **At or past your resolved state** — **Resolved**, or any state placed below it — the incident is over, so on top of that nothing that answers a live incident runs:
  - it is not grouped into an episode, which could page again;
  - no runbook rule and no AI rule acts on it;
  - OneUptime AI does not investigate it — its **OneUptime AI** card says it was created already resolved, and **Ask OneUptime AI** below it still answers questions about it;
  - no Slack or Microsoft Teams channel is created for it;
  - its monitors keep their status and keep being monitored, whatever **Change Monitor Status to** says;
  - no SLA is started for it.
- **What still happens:** privacy, owner, label and on-call rules run, its owners are added and told that it was created, the **Incident Created** entry is written to its feed and posted to the Slack and Microsoft Teams channels your rules name, and status page subscribers are told when **Notify Status Page Subscribers** is on and the incident shows on their status page. An incident that is already over is still news to them, and their message says that it is over.

Alerts, alert episodes and incident episodes follow the same rule: one created already acknowledged pages no one, and one created resolved is also not grouped, remediated or investigated by AI, and gets no channel of its own. An incident or alert in the created state — the default, and every one a monitor opens — sets off everything as before.

## Monitoring while an incident is open

An incident declared by hand pauses the checks of the monitors it lists, until it is resolved. That keeps the status it put them in from being changed by their next check while people work on it. Declared by hand means anything but OneUptime itself: **Declare Incident** in the dashboard (from an alert, from a monitor's **Incidents** tab, or from scratch), Slack, Microsoft Teams, the API, Terraform, a workflow, [Ask AI](/docs/ai/ask-ai), the mobile app and a form. Adding a monitor to such an incident while it is open pauses that monitor too.

Nothing else pauses a monitor's checks this way. An incident a monitor's criteria declare, one an alert's incident rule declares and one an SLO declares leave their monitors checked, and so does every alert, created by a monitor or by hand.

```mermaid title="Whether an open incident pauses a monitor's checks"
flowchart TB
    declared{"Declared by hand?"} -->|No| checked["Checks keep running"]
    declared -->|Yes| ticked{"Pause Monitoring<br/>ticked?"}
    ticked -->|No| checked
    ticked -->|Yes| setting{"Monitor set to keep<br/>monitoring during incidents?"}
    setting -->|Yes| checked
    setting -->|No| paused["Checks paused<br/>until it is resolved"]
```

**Keep a monitor checked.** Two switches decide, and either keeps it checked:

- **Keep monitoring during incidents**, on the monitor's **Settings** page, under **During Incidents**. Turn it on for a monitor that receives events, such as an [Incoming Request monitor](/docs/monitor/incoming-request-monitor) that another system posts its alerts to: an incident about one event then no longer stops it from reading the next. It applies at once, to incidents already open too: turned on while an incident pauses the monitor, its checks start again right away. Off by default.
- **Pause Monitoring**, where the incident is declared, under **Change Monitor Status to**. Untick it to keep all of the incident's monitors checked. It can be changed while the incident is open, on its **Affected Resources** card: unticked, the monitors are checked again at once.

A monitor kept checked keeps setting its own status: its next check replaces the status the incident put it in, and its criteria keep opening and resolving their own incidents and alerts.

**What a paused monitor still does.** Its checks stop: probes stop checking it, a heartbeat, email or agent that stops sending is not noticed, and a telemetry monitor is not evaluated. What is sent to it from outside is still received: each request an [Incoming Request monitor](/docs/monitor/incoming-request-monitor) gets, each email an Incoming Email monitor gets and each report a Server monitor's agent sends is listed in its **Monitoring Logs**, as it came, with **Not evaluated: monitoring is paused by an incident**. Nothing a paused monitor receives opens or resolves an incident or an alert, or changes its status, and the sender is answered as usual. A banner on the monitor's pages says it is paused, and how to keep it checked.

**What paused time counts as.** A paused monitor keeps the status it holds, and its uptime, status pages and SLOs count that status when an incident put the monitor in it with **Change Monitor Status to**: that is the status someone declared. When no pausing incident set a status, the status is only what the monitor's last check saw before the pause, so that time is left out of its uptime, status pages and SLOs, as time with monitoring turned off is. Its **Status Timeline** marks where that time starts and ends, and the uptime on its **Overview** says it leaves paused time out. A maintenance event pauses its monitors the same way, and their time counts the same way: as the status the event puts them in, or left out when it puts them in none. A monitor paused by both counts its time while either of them puts it in a status. On status pages and the monitor's **Uptime history**, a day that time fills reads **paused by an incident** or **paused for scheduled maintenance**, not monitoring off. See [What an event affects](/docs/scheduled-maintenance/index#what-an-event-affects).

**When several pause one monitor.** Incidents declared by hand and maintenance events can hold one monitor at once, each with a **Change Monitor Status to** of its own. The monitor is in the most severe of those statuses: the one furthest down your list under **Monitors → Settings → Monitor Status**, the status that wins wherever statuses meet, as on a status page. One that starts with a less severe status leaves the monitor where it is, and when one lets go, the monitor moves to the most severe status of those still holding it, never back to operational while one of them sets a status. Each such change on its **Status Timeline** names the incident or the event whose status it is. When none of those still holding it sets a status, its time is left out until they are over too.

**When the pause ends.** Resolving the incident, taking the monitor off it or deleting it resumes the monitor's checks and returns it to operational, unless another open incident is still on it, whose checks then set its status. A monitor that another open incident declared by hand still pauses stays paused. An incident resolved and reopened since holds nothing, so it pauses nothing and keeps nothing paused.

## Troubleshooting

:::details Declaring fails and asks for a created incident state
If your project has no state carrying the `isCreatedState` flag, the create call fails and tells you to add a created incident state from settings. That normally only happens on a project whose states were edited heavily — see [Incident States & Severities](/docs/incidents/states-and-severities).
:::

:::details A monitor stopped opening alerts once an incident was declared on it
An incident declared by hand pauses the checks of its monitors until it is resolved, so what reaches them meanwhile is listed in their **Monitoring Logs** but not evaluated. Turn on **Keep monitoring during incidents** in the monitor's **Settings** to keep it checked during this incident and the next ones, or untick **Pause Monitoring** on the incident's **Affected Resources** card for this incident's monitors. See [Monitoring while an incident is open](#monitoring-while-an-incident-is-open).
:::

:::details The incident was declared, but no status page subscriber heard about it
Check, in order: **Notify Status Page Subscribers** was on; the incident has at least one monitor attached, and a status page lists that monitor; the incident is visible on status pages and not private; and the page is not left out by **Limit to these status pages**. The **Subscriber Notification Status** on the incident's **Overview** says which of these stopped it.
:::

:::details The Details step with our custom fields does not appear
The step shows only when a field has **Show on Create** on, or a template's **Custom Fields on Create** asks for one, and only for someone who can read the project's incident custom fields — on OneUptime Cloud that takes the **Growth** plan or above.
:::

## Where to read next

:::cards
- [Incident States & Severities](/docs/incidents/states-and-severities): What the state flags do and how to add your own.
- [Incident Notes, Owners & Feed](/docs/incidents/notes-owners-and-feed): Public notes, private notes, owners and the activity feed.
- [Incident Settings & Automation](/docs/incidents/settings): Templates, custom fields, roles, rules and workflow triggers.
- [Subscribers & Announcements](/docs/status-pages/subscribers): Who hears about the incident you just declared.
:::
