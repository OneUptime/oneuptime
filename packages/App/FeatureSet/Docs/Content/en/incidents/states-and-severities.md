# Incident States & Severities

Every incident carries two classifications: a **state** that says where it is in your response, and a **severity** that says how much it hurts. This page explains what each state does, how to add your own, and how severities are ranked — for anyone who configures incidents, or wants to know why one did or did not page, resolve or show on a status page.

:::cards
- [Add your own states](#adding-your-own-states): Model your response, and see what each state counts as.
- [What acknowledging does](#what-acknowledging-does): Paging stops and the SLA is marked responded.
- [What resolving does](#what-resolving-does): Monitors are given back and the SLA is closed.
- [Telling subscribers](#telling-status-page-subscribers-about-a-state-change): The gates a state change passes before a status page hears of it.
:::

## How it works

In the dashboard, states and severities look alike — both render as colored pills on the incidents list and as a colored dot before the name wherever you pick one, both are project-scoped lists you can rename and recolor. They do very different jobs.

States drive behavior. Three boolean flags on the state rows, together with the states' order, decide which incidents count as active, which buttons appear on the incident header, when the SLA clock stops, and when the incident drops off your status page. Severities drive nothing by themselves — they are labels that describe impact, and that other rules can match on.

```mermaid title="Incidents only move down the list; where a state sits decides what it counts as"
flowchart TB
    subgraph open["Counts as not acknowledged"]
        identified["Identified"]
    end
    subgraph working["Counts as acknowledged"]
        acknowledged["Acknowledged"]
        mitigated["Mitigated (custom)"]
    end
    subgraph done["Counts as resolved"]
        resolved["Resolved"]
        closed["Closed (custom)"]
    end
    identified --> acknowledged
    acknowledged --> mitigated
    mitigated --> resolved
    resolved --> closed
    identified -. "skip ahead" .-> resolved
```

The `IncidentState` model has `name`, `description`, `color` and `order`, plus three booleans: `isCreatedState`, `isAcknowledgedState` and `isResolvedState`. Everything the product does with states keys off those booleans and off `order` — never off the state's name. That is why you can rename **Resolved** to "Closed" and nothing breaks: the flag travels with the row.

The `IncidentSeverity` model has `name`, `description`, `color` and `order` and nothing else. There are no flags. Nothing in OneUptime treats **Critical Incident** differently from **Minor Incident** on its own — severity matters only where you point something at it, such as the **Incident Severities** match criterion on an on-call rule.

A few quick rules:

- **Pick severity to communicate impact** — it shows on the incidents list, on the incident's **Overview**, and it is a required field when you declare an incident.
- **Pick states to model your process** — the response steps you actually walk through, in the order you walk through them.
- **Do not encode urgency in states** — a state named "Critical" would not page anyone. Severity plus an on-call rule does that.

> [!TIP]
> Both lists are seeded when your project is created, and both are edited under **Incidents → Settings**. That section of the Incidents side menu is collapsed by default, so expand **Settings** before you go looking for them.

## The seeded states

Three states are created with the project, in this order. The seeding is idempotent — a state is only added when one with that name does not already exist.

| State            | `order` | Flag                  | Color     | What it means                                      |
| ---------------- | ------- | --------------------- | --------- | -------------------------------------------------- |
| **Identified**   | `1`     | `isCreatedState`      | `#fd625e` | The state new incidents land in.                   |
| **Acknowledged** | `2`     | `isAcknowledgedState` | `#ffbf53` | Someone has picked the incident up.                |
| **Resolved**     | `3`     | `isResolvedState`     | `#2ab57d` | The incident is over and stops counting as active. |

> [!NOTE]
> The first state is named **Identified**, even though several descriptions inside the product still call it the "created" state. When a doc or a tooltip says "created state", it means whichever state carries `isCreatedState` — in a fresh project, that is **Identified**.

## What each state flag actually does

| Flag                  | Purpose                                                                                                                                                                                              |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | The state an incident gets when nobody picked one — unless the project starts incidents declared by hand acknowledged and one declared by hand pages no on-call policy: see [Incidents declared by hand](#incidents-declared-by-hand). If no state in the project carries this flag, creating an incident fails with an error telling you to add a created incident state from settings. |
| `isAcknowledgedState` | Marks the project's acknowledged state: the one **Acknowledge** moves an incident to and the acknowledged stat tile is named after. An incident in it, in any state after it, or resolved, is acknowledged — **Acknowledge** is no longer offered for it, on-call stops paging for it, and its SLA is marked responded. |
| `isResolvedState`     | Marks the project's resolved state: the one **Resolve** moves an incident to and the resolved stat tile shows. An incident in it, or in any state after it, is resolved — it leaves **Active Incidents** and a status page's active section, and its SLA is marked resolved. |

A project has one state with each flag. The three flagged states carry a **Built-in** tag on the settings page; hover it (or tab to it) to read what OneUptime does with the state. They can be renamed, recolored and dragged, but:

- **They keep their order.** Created comes before acknowledged, and acknowledged before resolved. A drag that would break that — **Resolved** above **Acknowledged**, say — is refused, the rows go back, and the page says why.
- **They cannot be deleted.** Their **Delete** stays in the row's menu, locked, with the reason. A bulk delete skips them and lists them as not deleted. The API refuses to delete a project's last created, acknowledged or resolved state too.
- **They keep their flag, and no other state gets it.** A change sent through the API, Terraform or a workflow that would take the flag off, or give it to another state too, is refused, and says why: rename the flagged state instead. In a project that has two states with one flag from before, the first in the order counts. Both can still be renamed, recolored and moved, and the flag can be taken off one of them.

Because the UI reads state names dynamically, renaming a state changes what you see everywhere — the stat tiles (**Acknowledged in** and **Resolved in** with the seeded names), the **Mark Incident as …** confirmation of a custom state, and the pill on the incidents list all follow the name you gave the row.

## Incidents declared by hand

Every new incident starts in your created state and waits there to be acknowledged. When you declare one yourself, you are usually the one responding: you become its Incident Commander as you declare it, and acknowledging it is one more click. A project can start those incidents acknowledged instead.

:::steps
1. Open **Incidents → Settings → States & Severities → Incident State** (`/dashboard/{projectId}/incidents/settings/state`).
2. Under the list of states, turn on **Start incidents declared by hand acknowledged**. It saves as soon as you flip it.
:::

It is off in every project until you turn it on, so an upgrade never changes who is paged. Only Project Owners and Project Admins can change it; for everyone else the switch is locked and says which permission it needs.

While it is on, an incident declared by hand — with **Declare Incident**, wherever you open it, or with the incident form in Slack or Microsoft Teams — starts in your acknowledged state when both of these hold:

- **No state is picked for it**, by you or by the template it is declared from. A state picked wins, as always.
- **It pages no on-call policy**, picked by you or by its template. Pick a policy and the incident starts in your created state, as before, so the policy pages its people.

Starting acknowledged, it pages no one: as for any incident [declared already acknowledged](/docs/incidents/declaring-incidents#declared-already-acknowledged-or-resolved), no on-call policy runs, not even one an on-call rule adds. Its SLA starts already responded to, and its time to acknowledge is zero, which your MTTA counts in.

**Declare Incident** says so before you declare: under **Initial State**, under **On-Call Policy** while none is picked, and on the summary, which then always lists **Initial State**. It never fills **Initial State** in for you: a state picked there wins, so the on-call policies you pick on the last step would page no one. Slack and Microsoft Teams say so under their on-call policies, and in the message that confirms the incident.

Incidents nobody declares by hand — opened by monitors or alert incident rules, through the API, Terraform, workflows or forms, from a security case, or by OneUptime AI — start in your created state, as before. Over the API, the switch is the project's `startIncidentsDeclaredByHandAcknowledged`.

## Adding your own states

A state you add is a step in your response that the seeded three do not name: "Investigating", "Mitigated", "Monitoring", "Closed".

:::steps
### Open the state list

Go to **Incidents → Settings → States & Severities → Incident State**. The **Incident States** card lists your states in their order, one row each: a grip to drag it by, its color and name, what an incident in it **Counts as**, and its description. The sentence under the title says it plainly: incidents only ever move down this list.

### Create the state

Click **Create Incident State**, in the card's header, and fill in the form (fields below). The new state is added **just above the resolved state** — where most states belong, and never below it, where it would quietly count as resolved.

### Drag it into place

Drag a row by its grip to move it. The new order is saved as you drop it; there is no order number to type. From the keyboard, focus the grip, press Space, move with the arrow keys and press Space again. The **Counts as** column updates as you drop the row.
:::

**Edit** opens the same form as create. The state's ID is under **Show ID** in the row's menu.

| Field           | Required | What it does                                                                                                                                                                                                                                                       |
| --------------- | -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Name**        | Yes      | At least two characters. The placeholder suggests something like "Investigating".                                                                                                                                                                                  |
| **Description** | No       | Free text explaining when an incident sits in this state.                                                                                                                                                                                                          |
| **Color**       | Yes      | Already picked when the form opens: a color none of the states in the list uses yet, so a new state never comes out the same red as the one above it. Pick another from the row of named colors (Red, Orange, Lime, Green, Teal, Blue, Indigo, Purple, Magenta, Pink), or use **Custom color** for an exact brand color such as `#fd625e`. |
| **Only for incidents with these labels** | No | Under **More fields**, for a state you added. With labels, the state is offered only on incidents that have one of them; empty, on every incident. See [Limiting a state to some incidents](#limiting-a-state-to-some-incidents). |

The color tints the state's pill and the dot before its name in every state picker: the declare and template forms, the **Change State** bulk action, the header's state menu, and rule and filter conditions. Every one of those pickers lists the states in the order this page puts them in.

You cannot set the three flags from this form — they belong to the seeded rows. A state you add is therefore an unflagged state, which has three consequences worth planning around:

- **Where it sits decides what it counts as.** The **Counts as** column shows it, and changes as you drag: above the acknowledged state an incident in it is **Not acknowledged**; from the acknowledged state down it counts as **Acknowledged**, so on-call policies stop escalating it; from the resolved state down it counts as **Resolved**, so status pages stop showing it as active.
- **Above the resolved state, it keeps the incident active.** **Active Incidents** holds the incidents whose current state sits above the resolved state, so a state you add there keeps the incident in the active list and in the sidebar count. A state dragged below the resolved state counts as resolved everywhere — the active lists, status pages, reminders and the SLA — and moving an incident into it from **Resolved** is not a second resolve.
- **You move an incident into it from the header.** Once an incident is acknowledged, the header's main button is the next state in your order, so a state of yours above the resolved one shows as **Mark as `<state name>`**, with **Resolve** beside it. The arrow on the main button lists every other state after the current one, under **Change state to**. The confirmation is titled **Mark Incident as `<state name>`** with a **Mark as `<state name>`** submit button.

> [!TIP]
> A common shape is a mitigation step between the acknowledged and resolved states — create "Mitigated" and it lands just above **Resolved**, after **Acknowledged**, counting as acknowledged. For a triage step before anyone has acknowledged the incident, drag it above **Acknowledged**.

> [!NOTE]
> On OneUptime Cloud, adding or changing incident states and severities takes the **Growth** plan or above. Every plan can read them, use them and delete those you added.

## Limiting a state to some incidents

Some steps belong to one kind of incident: "Regulator notified" means something on a data breach, and nothing on a slow page. Give such a state a label, and it is offered only on incidents that have that label.

:::steps
### Label the incidents

Whoever declares the incident can pick the label, or a rule adds it: on **Incidents → Rules → Label Rules**, a rule can match an incident by its title, its severity, its monitors, their labels or their **Monitor Type**. See [Label and Owner Rules](/docs/configuration/label-and-owner-rules).

### Give the state the label

Go to **Incidents → Settings → States & Severities → Incident State** and edit the state. Under **More fields**, pick the label in **Only for incidents with these labels**; of several labels, an incident needs only one. The list now shows an **Offered on** column with each state's labels, or **Every incident** for a state without any.
:::

An incident without the label is no longer offered the state: not by the buttons and the progress bar on its page, not by **Change State** in the list, not on its state timeline, and not in Slack, Microsoft Teams, Mattermost or the mobile app. A bulk change leaves such an incident as it is and says why. When you declare an incident, **Initial State** offers the state once you pick the label.

- **The built-in states are for every incident.** Acknowledging and resolving, by hand or automatically, work from any state.
- **An incident stays in the state it is in**, even after it loses the label, and moves on from there.
- **Filters still list every state**, so you can find the incidents in any of them.
- **An episode goes by its own labels**, which a rule on the **Episode Rules** tab can add. Its incidents move with it, whatever labels they have.
- **If you delete the label**, it leaves the state too. A state left without labels is offered on every incident again.
- **Labels decide what is offered, not what is allowed.** The API, Terraform and workflows can move an incident to any later state. In the API, the labels are the state's `onlyForLabels`.

## Order is a real constraint, not a display preference

The order is enforced when a state change is written, not just when the list is drawn. One rule holds every state change of an incident, an alert, an incident or alert episode and a maintenance event, whoever makes it — the dashboard, Slack, Microsoft Teams, the API, Terraform, a workflow or OneUptime itself — and whether it is sent as a row of the record's state timeline or as an update of its current state:

- **Backwards transitions are rejected.** Moving an incident to a state that sits earlier in the order than its current state fails with an error naming both states: "Incident cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states." An episode is held to it exactly as the incidents it groups are, in its own name ("Episode cannot transition to …"), so a resolved episode is not moved back to an earlier state — nor, through it, are its incidents. An update that would move a record back is refused before anything is saved.
- **Re-selecting the current state is rejected.** Setting an incident to the state it is already in fails with "Incident state cannot be same as previous state."
- **A backdated row has to fit between its neighbors.** Inserting a timeline row is refused too when the row that follows it has the same state, or one that sits earlier in the order. A state that was over already when you add it is part of the history only: owners and status page subscribers are not told of it, and the feed and the channels say that it was added to the history, and from when to when it held.
- **The header buttons follow the flagged states' position in the order.** **Acknowledge** and **Resolve** are offered based on where the current state sits in the order-sorted list. A custom state placed *after* the resolved state never shows a **Resolve** button, because an incident in it already counts as resolved. The header's state menu, and the change-state form in Slack and Microsoft Teams, offer only the states after the current one; for a record in the last state of the list, Slack and Teams say "There is no later state to move this incident to." instead of opening an empty form.

So when you add a state, put it where an incident would genuinely pass through it. Ordering it wrong does not just look odd — it makes transitions impossible. Moving a state later changes how the incidents already in it count, the moment you drop it.

An episode moves its incidents only where they can go. When an episode changes state, each of its incidents is moved with it only if the incident's own order allows the move: an incident already in that state, or past it — resolved on its own, or in a state of yours after the resolved state — is left where it is. Each incident's move is recorded in its own timeline and feed. In Slack and Microsoft Teams, the episode's own state change says how many of its incidents moved with it: one message, not one per incident. An incident with a channel of its own is also told of its move there, as when it moves on its own. A channel your incident rules post to that does not hear of the episode is told once of the incidents it moved, in one message that names them.

One move goes back up the list: a grouping rule's reopen. A rule set to reopen recently resolved episodes reopens a resolved episode when a matching incident arrives within its window, moving the episode back to your created state. That is OneUptime's own move — nothing you send can ask for it — and it does not reopen the episode's incidents.

To put right a state set by mistake, delete its row on the record's state timeline page (see [The state timeline](#the-state-timeline)). The record goes back to the state of its latest remaining row; an episode whose resolving row you delete is open again, and its resolved time is cleared. If the record is then no longer acknowledged, paging goes on from where it stopped: each on-call policy pages its next level, and people whose rules still have something to send get it.

Through the API and Terraform the order is the `order` column: lower numbers come first. A state created without one goes just above the resolved state. A number you write is kept as written and moves no other state, so a Terraform-managed state reads back the number it was given; of two states at one number, the older is shown first. The built-in states still keep their order: a write that would put two of them at one number, or out of order, is refused.

## The seeded severities

Three severities are created with the project, in this order, most severe first:

| Severity              | `order` | Color     | Seeded description                                                                                                                                                                        |
| --------------------- | ------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Critical Incident** | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.                                                          |
| **Major Incident**    | `2`     | `#fd625e` | Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing. |
| **Minor Incident**    | `3`     | `#ffbf53` | Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance. |

Severity is required when you declare an incident, and it is required on each incident spec in a monitor's criteria, so every incident — manual or automatic — arrives with one. See [Declaring an Incident](/docs/incidents/declaring-incidents) for the declare flow and [Incident and Alert Templating](/docs/monitor/incident-alert-templating) for the monitor-driven path.

## Editing severities

Go to **Incidents → Settings → States & Severities → Incident Severity**. Same shape as the state page — one row per severity, most severe first, drag a row to change its rank, **Create Incident Severity** adds one at the end (the least severe), with **Name**, **Description** and **Color** on the form, the color already picked as on the state form.

The rank matters wherever OneUptime compares severities: an episode takes the severity of its most severe incident, and a monitor recommendation's Critical and Warning map onto your first and second severity.

Two differences from states:

- **None is built in.** Any severity can be deleted, the three seeded ones included, once no incident or episode has it: see [Archiving a state or severity](#archiving-a-state-or-severity).
- **There are no flags to inherit, and no "Counts as".** A new severity behaves exactly like the seeded ones — it is a label with a color and a rank.

Where severity does more than describe: on **Incidents → Rules → On-Call Rules**, a rule's **Incident Severities** field is a match criterion. Listing **Critical Incident** there is how "page the database team for anything critical" gets expressed — the on-call policy lives on the rule, not on the severity.

**Changing an incident's severity** — under **Edit** on the incident's **Incident Details** card, through the API or Terraform (`incidentSeverityId`), with a workflow or with the AI tools — does the same four things whichever way it is sent: the incident feed gets an **Incident updated** entry that names the new severity, the incident's SLA deadlines and status are worked out again, its reminder rule is matched again, and the incident metrics count one severity change. Saving the severity the incident already has does none of them, so editing only the title of an incident leaves its SLA deadlines, reminders and severity-change count as they were. An alert's severity works the same way for its feed entry and its reminders.

## Archiving a state or severity

Archive a state or severity that your team should stop using, instead of deleting it. Archiving changes no incident. Deleting a state takes its rows out of every incident's history, and a severity can't be deleted while incidents have it.

- **Archive** is in the row's **⋯** menu. It asks first, and lists the rules, templates, measurements, monitor criteria and workflows set up to use the value: they keep using it until you change them.
- **People's own rules stay.** For a severity, the dialog also says how many people have rules for it in How to Reach Me. Those rules stay as they are, so incidents with it still page those people. On each person's **How to Reach Me** page the archived severity comes last, marked **Archived**: its rules can be changed or removed, but no new one added.
- **Nobody can pick it again.** The declare form, **Change State**, the incident's header, Slack, Microsoft Teams, rules, templates and monitor criteria leave it out. The API, Terraform and MCP refuse it, naming the value and where to unarchive it.
- **Incidents keep it.** An incident that has it keeps it through every later edit, its state timeline still shows it, and you can still filter by it.
- **Archived values are listed apart**, in the folded **Archived Incident States** or **Archived Incident Severities** section under the table, with who archived each and when. **Unarchive** puts one back as it was.
- **Some can't be archived.** The created, acknowledged and resolved states, and the project's last severity that is not archived. Their **Archive** is locked, with the reason.

**Delete** says what it would do first. While incidents or episodes have the value, the delete is refused and the dialog lists them. Otherwise it lists what the delete would change and offers **Archive instead**. To delete several at once, select them and choose **Delete** under **Bulk Actions**: the dialog says the same for all of them first, the ones that can't be deleted are left as they are, and the rest are deleted.

## Moving an incident through its states

There are five ways an incident changes state:

| Way                 | Where                                                                                       | What it asks                                                                                                                                                                                                 |
| ------------------- | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Header buttons**  | The incident's header: **Acknowledge**, **Mark as `<state name>`** and **Resolve**, and **Change state to** under the arrow on the main button | A short confirmation — **Acknowledge Incident** or **Resolve Incident** — with **Notify Status Page Subscribers** and, folded under **Add a public note**, the optional **Public Note** and its **Select Note Template** picker (when the project has note templates). A resolve also folds an optional root cause under **Add the root cause**. |
| **State timeline**  | **State Timeline** in the incident side menu                                                | A row added by hand, with **Incident Status**, **Starts At** and **Notify Status Page Subscribers**.                                                                                                        |
| **List row** | The **⋯** menu on an incident's row in the incidents list: **Acknowledge**, **Resolve** and **Change State** | The header's confirmation, naming the incident. An incident another change moved on meanwhile is left alone, and the dialog says why. It does not ask for the root cause. |
| **Bulk change**     | **Acknowledge**, **Resolve** or **Change State** on a selection in the incidents list                                       | One page with the state, **Notify Status Page Subscribers** and the same folded **Add a public note**.                                                                                                      |
| **Automatically**   | A monitor criterion, or your own code                                                       | A criterion with **Auto Resolve Incident** enabled resolves its incident when the criterion is no longer met. The API changes the state by creating a row at `/api/incident-state-timeline`.               |

If the current state is before the acknowledged state, the header offers **Acknowledge** and **Resolve**. After it, the main button is the next state in your order, with **Resolve** beside it, or **Resolve** alone when no other state comes first. Acknowledging also stops any on-call escalation for the incident. Someone whose role may not change the incident's state sees them locked, with no menu of other states: pointing at one names the permissions that would let them.

Every one of these writes a timeline row. A state change also does a few things you do not have to ask for: it posts an entry to the incident feed, assigns an Incident Commander if the incident does not have one yet, and updates the SLA clock. Reopening a resolved incident starts a fresh SLA record from the reopen time.

## What acknowledging does

An incident is acknowledged from the moment it moves into your acknowledged state, into any state after it — a **Mitigated** or **Investigating** state you placed below **Acknowledged** — or into a resolved state, whichever of the five ways above moves it. The **Counts as** column on the state settings page shows which states those are. Once it is acknowledged:

- **Acknowledge is no longer offered.** Not in the incident header, not in the mobile app (its button and its swipe), not in Slack or Microsoft Teams, and not through the OneUptime MCP server's `acknowledge_incident`. Acknowledging it anyway — from an on-call page, Slack or Teams — does not move it back up its list: the answer says who was quicker, and when, such as "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **On-call stops paging for it.** A responder who acknowledges their page after a colleague acknowledged the incident, or moved it on, has their page acknowledged and the incident is left where it is.
- **The SLA is marked responded**, at the first such move; moving on through later states keeps that time.
- **Time to acknowledge runs to that first move** — the incident **Overview**'s stat tile, the **Time to Acknowledge** metric, a measurement that ends when **The incident is acknowledged**, and the MTTA in Slack and Microsoft Teams summaries. An incident moved straight from **Identified** into **Investigating** was acknowledged then; one resolved straight away was acknowledged when it resolved.
- **An Acknowledged filter** — on a dashboard's incident list widget, say — shows the incidents in your acknowledged state and in any state after it, short of resolved.
- **The incidents list says who acknowledged it**, in its **Acknowledged By** column or, where the list has no room for it, under the incident's state: whoever made that first move, from the dashboard, the mobile app, a page, Slack or Microsoft Teams. An API key, a workflow or OneUptime itself is named as that. An incident resolved before anybody acknowledged it names the person who resolved it, or nobody when no person did, and one that is open again names nobody. The **Acknowledged By** filter above the list finds the incidents one person acknowledged.

Alerts and episodes follow the same rule, with your alert states.

## What resolving does

An incident is resolved when it moves from a state above your resolved state into the resolved state, or into any state after it — whichever of the five ways above moves it. Each resolve:

- **Gives back the monitors the incident holds.** An incident declared open holds its monitors: it put them in its **Change Monitor Status to** status, when it names one, and, declared by hand with **Pause Monitoring** ticked, paused their monitoring, except on monitors set to keep monitoring during incidents. An edit while it is open — adding monitors, or changing that status — makes it hold them too. Resolving resumes their monitoring and returns them to operational, unless another open incident is still on them, and from then on the incident holds nothing. A monitor another open incident declared by hand still pauses stays paused; one reopened since its resolve holds nothing, so it keeps nothing paused. So an incident declared already resolved gives nothing back, and neither does a second resolve after a reopen: a status its monitors got in between — from their probes, from maintenance or set by hand — stays. See [Monitoring while an incident is open](/docs/incidents/declaring-incidents#monitoring-while-an-incident-is-open).
- **Marks the SLA resolved** and, when OneUptime AI postmortem drafts are on, drafts a postmortem.

Moving on from **Resolved** to a state after it — **Closed**, say — is not a second resolve: none of this runs again, and no new SLA starts. An incident declared before OneUptime started recording this gives its monitors back on its next resolve, as before.

## Writing the root cause as you resolve

When the incident's header resolves it, with **Resolve** or with **Change state to** a resolved state, the confirmation folds an optional **Root Cause** under **Add the root cause**: why it happened. What you write there becomes the incident's root cause, as if you had written it on its **Root Cause** page, and OneUptime AI's investigation of the incident is graded against it (see [How well OneUptime AI is doing](/docs/ai/ai-sre#how-well-oneuptime-ai-is-doing)). Leave it empty and the incident resolves as before, keeping the root cause it has.

Writing it needs permission to edit the incident, apart from the permission to change its state: someone without it is not offered **Add the root cause**, and a state change they send with a root cause is refused whole, so the incident keeps its state. Through the API, send it with the row you create at `/api/incident-state-timeline`, as `writtenRootCause` in `miscDataProps`.

## The state timeline

The incident's **State Timeline** page in the incident side menu is the audit trail of every state the incident has been in. The card on that page draws the incident's whole life as a timeline:

- **The band** shows each state as a stretch of its color, as long as the incident was in it, so how the incident went reads at a glance. While the incident is open, the band runs on to **Now**; once it is resolved, the band ends a little after its last change. Point at a stretch to see when it began and how long it lasted, and click it to find its change in the list. Changes too close together to tell apart are drawn as one striped stretch: click it, or drag across the band, to zoom in, and **Reset zoom** goes back.
- **Above the band**, each state is listed with the time the incident spent in it.
- **Under the band**, every change is listed newest first, grouped by day and in your time zone: when it began and ended, how long it lasted, who made it and, under it, **Status page subscribers:** whether the status page notification for the change was sent, skipped or is still pending, with a **more details** link and — when the send failed — a **Retry** action. **Retry** sends the state change only to the subscribers who were not sent it yet, unless you ask for every subscriber again.

Each change has two actions:

- **View Cause** — opens a **Root Cause** modal rendering the markdown recorded with that state change.
- **View Logs** — opens a modal explaining why the status changed, with an **Incident State Log** viewer. Once the change is more than 90 days old, the viewer shows only the summary of the check behind it, unless a self-hosted server keeps checks whole longer: see [Data Retention](/docs/telemetry/data-retention).

**Timeline** and **Table**, in the card's header, switch between the timeline and the table the page used to be: a row per change with **Starts At**, **Ends At** and **Duration**, filters, saved views and bulk actions. Your choice is kept in your browser, for every status timeline. Alerts, episodes and maintenance events draw their state timelines the same way. A monitor's and a network site's **Status Timeline** open on the past month instead, picked as any other time range is, with the period before and after it a click away.

In the dashboard, timeline rows can be added and deleted, but not edited; an incident always keeps at least one row. Through the API, a row's `startsAt` can be corrected, and every measurement worked out from the timeline follows it. The row before it then ends at the new time, which has to lie between the starts of the rows before and after it. A row's state can be corrected too, to one that fits between the states of the rows before and after it. The latest row keeps its state, because the incident is in it: delete that row instead.

> [!WARNING]
> Deleting the wrong row rewrites the incident's history, so treat it as a correction tool rather than a cleanup habit.

## The Active Incidents list

**Incidents → Active Incidents** is the list you watch during a shift. Its definition is exactly one condition: the incident's current state sits above your resolved state — the first state in the order flagged `isResolvedState`. Nothing else is considered — not severity, not age, not whether anyone has acknowledged it.

The side-menu item carries a red count badge using the same query, so the badge and the list always agree. When there is nothing to see, the page says so.

The practical consequence: a custom state you add above the resolved state keeps incidents in this list — "Mitigated" is not "done" — and one you place after it takes them off, as the resolved state does. Alerts and episodes follow the same rule with their own states, and the side-menu counts, reminders, status pages and the mobile app all read it.

**All Projects**, at the top of this list when you belong to more than one project, opens it for every project you belong to at once, with each incident's project beside it. The notification bell, and **Active Incidents** in the command palette, open it too. Each project's incidents follow its own states, each incident opens in its own project, and you see what you could see in that project: nothing from a project where your role cannot read incidents, or that requires single sign-on until you sign in with it, and a private incident only if you, or a team you are on, own it. **Not acknowledged** narrows the list to the incidents still in their project's created state. **Waiting for you** and **Waiting for others** part those by who is to pick them up, as the bell does: see [What the bell counts](/docs/introduction/home#what-the-bell-counts).

## Telling status page subscribers about a state change

A state change can notify your status page subscribers, but it goes through several gates. Understanding them saves a lot of "why didn't anyone get notified" debugging.

```mermaid title="Does a state change reach subscribers?"
flowchart TB
    change["State change saved"] --> box{"Notify box on?"}
    box -->|No| skipped["Skipped"]
    box -->|Yes| note{"Public note<br/>with it?"}
    note -->|Yes| carried["The note is<br/>the message"]
    note -->|No| queued["Row queued"]
    queued --> gates{"Clears every gate?"}
    gates -->|No| reason["Skipped,<br/>reason recorded"]
    gates -->|Yes| sent["Subscribers<br/>notified"]
```

Notification is requested per timeline row by **Notify Status Page Subscribers** (`shouldStatusPageSubscribersBeNotified`), the checkbox on the state-change modal and on the manual timeline form. On the state-change modal it starts off when the incident was declared without notifying subscribers. The same checkbox also decides whether the modal's public note notifies anyone. When it is off, the row is stored with a skipped status and an explanation. When it is on, the row is queued and a background job picks it up — the job runs every minute, so delivery is quick but not instantaneous.

**The queued row is then skipped when any of these hold:**

- **The new state is the created state.** Subscribers were already told when the incident was declared, so the first timeline row deliberately does not send a second message.
- **The state was over already when it was added.** A backdated row with a later one after it only puts the history right: the incident is in another state.
- **The incident has no monitors attached.** With no resources, there is no status page to map the incident onto.
- **The incident is not visible on the status page** (`isVisibleOnStatusPage` is off).
- **The status page has incidents turned off** (`showIncidentsOnStatusPage` is off). This one is per status page — other pages showing the same monitor still get notified.
- **The status page is outside the incident's scope.** An incident limited to some status pages with **Limit to these status pages** notifies only those pages among the ones that list its monitors, and a page with **Only Show Incidents Scoped to This Page** on is never notified about an incident that is not limited to it. This is per status page too. See [One Status Page per Audience](/docs/status-pages/one-status-page-per-audience).

**One more thing that changes the outcome.** If you write a **Public Note** in the state-change modal (under **Add a public note**) or the **Change State** bulk action while **Notify Status Page Subscribers** is on, the timeline row is marked as already notified rather than queued, and its status message says the note carried it. The note itself is what reaches subscribers, so they get one message instead of two. A note with nothing but spaces in it is not posted, and the row is queued as usual. Scheduled maintenance state changes work the same way. The event type behind the plain state-change message is `Subscriber Incident State Changed`.

**The note says what the incident is now.** Because the note is the one message, it names the new state on every channel, the way the state change message would have: the email's subject reads `[Resolved Incident] <title>` and its details show a **Status** row in the state's color, the SMS says `Incident <title> on <status page> is Resolved.`, Slack and Microsoft Teams messages carry a `**Status:** Resolved` line, and the webhook's `IncidentNoteCreated` payload carries `incidentState` in `data`. A note posted on its own keeps its usual message, and so does an edit's update notification.

**Posting the note needs its own permission.** Changing the state and posting a public note are separate permissions (**Create Incident State Timeline** and **Create Incident Status Page Note** in a custom role; the built-in incident and project roles have both). Changing the state takes no permission to edit the incident: see [Changing a state](/docs/permissions/index#changing-a-state). Someone who may change an incident's state but not post public notes is not offered **Add a public note** in the modal or in the **Change State** bulk action. A state change they send with a note through the API is refused whole, with a message that says the state was not changed and why, so a change is never recorded as told by a note that was never posted. Leave the note out and the change goes through. Alerts, alert episodes and incident episodes offer a private note with a state change instead (**Add a private note**), and it works the same way: posting it needs the note's own permission (**Create Alert Internal Note**, **Create Alert Episode Internal Note** or **Create Incident Episode Internal Note** in a custom role; the built-in alert, incident and project roles have them), and a state change sent with a private note by someone without it is refused whole, so the state is not changed.

**A private incident's state change carries a private note.** A private incident takes no public notes, so its state change dialog folds **Add a private note** in place of **Add a public note**, does not ask about subscribers, and offers the note to whoever may post a private note on it. The **Change State** bulk action adds its note to each private incident it moves as a private note, and notifies nobody about them. A state change sent through the API with a public note on a private incident is refused whole: "The state was not changed: it comes with a public note, and this incident is private, so public notes cannot be added to it. Post the note as a private note, or leave it out."

**Sent means every subscriber was sent it.** The job waits for each message and counts it sent or failed, per status page and channel, and the row's status message lists those counts. One failed message, or a send that ran out of time or was interrupted, makes the row **Failed**. See [Checking what was sent](/docs/status-pages/subscribers#checking-what-was-sent).

For who receives these and how the templates are chosen, see [Subscribers & Announcements](/docs/status-pages/subscribers).

## Keeping an incident off the status page

Four separate things decide whether an incident is on a public page at all, and all four must be true:

- **Show Incidents** (`showIncidentsOnStatusPage`) on the status page itself.
- **Visible on Status Page** (`isVisibleOnStatusPage`) on the incident — a toggle on the incident's **Settings** page. It defaults to true and is not on the declare wizard; a monitor criterion can set it with **Show Incident on Status Page**. An incident declared hidden tells no subscriber when it is created; when you turn this toggle on later, the edit form offers **Notify subscribers that this incident was created**. See [Declaring an Incident](/docs/incidents/declaring-incidents).
- **The page is in the incident's reach.** The page lists one of the incident's monitors and, if the incident is limited to some status pages, is one of them. A page with **Only Show Incidents Scoped to This Page** on shows only the incidents limited to it. See [One Status Page per Audience](/docs/status-pages/one-status-page-per-audience).
- **The current state sits above the resolved state.** This is what removes an incident from the active section: the status page query fetches incidents whose current state is above your resolved state, so the resolved state and any state after it take the incident off. You do not archive or close anything — you resolve it, and it moves into history.

**Private incidents never appear.** Turning on **Private Incident** hides the incident from every status page, regardless of the toggles above, and restricts it to its owners plus Project Admins and Project Owners. Nothing about it reaches a status page subscriber either: not its creation, its state changes, its public notes or its postmortem. The images in its description, postmortem, custom fields and public notes are not viewable by everyone while it is private. It takes no public notes either: see [Private incidents take private notes only](/docs/incidents/notes-owners-and-feed#private-incidents-take-private-notes-only).

The two switches are kept in step, so the incident's **Settings** page always shows what status pages do:

- Making an incident private switches **Visible on Status Page** off with it.
- Turning **Visible on Status Page** on while the incident stays private leaves it off. To publish a private incident, turn **Private Incident** off and **Visible on Status Page** on — in one save, or one after the other.

This holds however the incident is written: the dashboard, the API, Terraform, a workflow, a monitor, an incident template or a privacy rule. A value sent as text, such as `"true"`, counts the same as `true`. One write to many incidents that turns **Visible on Status Page** on — a workflow's **Update Many**, for instance — shows the ones that are not private and leaves every private one hidden. Each incident is decided as it is when the write reaches it, so a change to its privacy landing at the same moment is never overtaken: an incident is never stored both private and visible. An incident created private is created hidden, and tells no subscriber it was created.

**Episodes follow the same rule.** A private incident episode is hidden from every status page, whatever its **Visible on Status Page** switch says, and its subscribers hear nothing about it. On the episode's **Settings** page the switch says so, and stays off while the episode is private. A private incident never brings its episode onto a status page: an episode reaches a page only through incidents that are not private.

:::details Upgrading from a version without these rules
Incidents and episodes stored private with **Visible on Status Page** still on, from before these rules, have it switched off when you upgrade. Nothing is sent to anyone. The images such an incident or episode had made viewable by everyone are made private again, unless something your status pages show still has them in it. So are the images in public notes of incidents, episodes and maintenance events your status pages do not show, which stayed viewable by everyone before.
:::

How much resolved history the page keeps is a status page setting, not an incident one. See [Status Page Resources & Groups](/docs/status-pages/resources-and-groups) for how monitors on the page decide which incidents show up at all.

## Next steps

:::cards
- [Declaring an Incident](/docs/incidents/declaring-incidents): Pick a starting state and severity when you declare.
- [Incident Notes, Owners & Feed](/docs/incidents/notes-owners-and-feed): Post the public note that goes out with a state change.
- [Incident Settings & Automation](/docs/incidents/settings): Measure the time between states, and match severities in rules.
- [Subscribers & Announcements](/docs/status-pages/subscribers): Who gets the messages a state change sends.
:::
