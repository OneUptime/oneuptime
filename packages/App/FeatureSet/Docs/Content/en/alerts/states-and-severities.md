# Alert States & Severities

Every alert carries a **state**, where your team is with it, and a **severity**, how much it matters. States drive what OneUptime does: who is still paged, what counts as active, when an episode resolves. Severities rank alerts, and rules can match on them. This page is for anyone who sets them up, or wonders why an alert did or did not page.

:::cards
- [The seeded states](#the-seeded-states): Identified, Acknowledged and Resolved, and what each one does.
- [Adding your own states](#adding-your-own-states): A step of your own, such as Investigating.
- [Moving an alert through its states](#moving-an-alert-through-its-states): Every way a state changes.
- [Severities](#the-seeded-severities): High and Low, and adding your own.
:::

## How it works

A project's alert states are one ordered list, and alerts only move down it. Where a state sits decides what an alert in it counts as: not acknowledged yet, acknowledged, or resolved. Alert episodes move through the same list.

```mermaid title="Alerts only move down the list; where a state sits decides what it counts as"
flowchart TB
    subgraph open["Counts as<br/>not acknowledged"]
        identified["Identified"]
    end
    subgraph working["Counts as<br/>acknowledged"]
        acknowledged["Acknowledged"]
        investigating["Investigating<br/>(your own)"]
    end
    subgraph done["Counts as<br/>resolved"]
        resolved["Resolved"]
        closed["Closed<br/>(your own)"]
    end
    identified --> acknowledged
    acknowledged --> investigating
    investigating --> resolved
    resolved --> closed
    identified -. "skip ahead" .-> resolved
```

The `AlertState` model has `name`, `description`, `color` and `order`, plus three flags: `isCreatedState`, `isAcknowledgedState` and `isResolvedState`. OneUptime reads the flags and the order, never the name, so you can rename **Resolved** to "Closed" and nothing breaks. The `AlertSeverity` model has `name`, `description`, `color` and `order`, and no flags.

> [!TIP]
> Both lists are under **Alerts → Settings**, which starts folded in the side menu: expand **Settings** to find **Alert State** and **Alert Severity**.

## The seeded states

Every new project starts with three alert states, in this order:

| State            | `order` | Flag                  | Color     | What it means                                   |
| ---------------- | ------- | --------------------- | --------- | ----------------------------------------------- |
| **Identified**   | `1`     | `isCreatedState`      | `#fd625e` | The state new alerts start in.                  |
| **Acknowledged** | `2`     | `isAcknowledgedState` | `#ffbf53` | Someone is on it, and paging stops.             |
| **Resolved**     | `3`     | `isResolvedState`     | `#2ab57d` | The alert is over and no longer counts as active. |

The three flagged states carry a **Built-in** tag on the settings page. You can rename, recolor and drag them, but they keep their order, created before acknowledged before resolved, and they cannot be deleted: their **Delete** stays locked, and says why. They keep their flags too: a change sent through the API, Terraform or a workflow that would take a flag off, or give it to a second state, is refused, and says why.

## What each flag does

| Flag                  | What OneUptime does with it                                                                                                                                                       |
| --------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | New alerts start here when nobody picks another state: every alert a monitor raises, and every one created with **Initial State** left empty.                                    |
| `isAcknowledgedState` | **Acknowledge** moves an alert here. In this state or any state after it, the alert counts as acknowledged: its on-call policies stop paging and **Acknowledge** is no longer offered. |
| `isResolvedState`     | **Resolve** moves an alert here. In this state or any state after it, the alert counts as resolved: it leaves **Active Alerts**, its reminders stop, and its episode can resolve.  |

## Adding your own states

A state you add is a step your team walks through that the seeded three do not name: "Investigating", "Mitigated", "Closed".

:::steps
### Open the state list

Go to **Alerts → Settings → States & Severities → Alert State**. The **Alert States** card lists your states in their order. Each row shows its color and name, what an alert in it **Counts as**, and its description.

### Create the state

Click **Create Alert State** and fill in its **Name**, **Description** and **Color**. The color is already picked: one no other state uses yet. The new state is added just above the resolved state, so it keeps alerts active.

### Drag it into place

Drag a row by its grip to move it; the new order is saved as you drop it. The **Counts as** column follows: above the acknowledged state an alert is **Not acknowledged**, from it down **Acknowledged**, and from the resolved state down **Resolved**.
:::

A state you add has no flag, so where it sits is what it means. Put a mitigation step between **Acknowledged** and **Resolved**, and a triage step above **Acknowledged**. A state placed below **Resolved** counts as resolved everywhere.

You move an alert into a state of your own from the alert's header. Once the alert is acknowledged, the main button is the next state in your order, **Mark as {{state}}**, with **Resolve** beside it, and the arrow on the main button lists every other state after the current one, under **Change state to**. The confirmation is titled **Mark Alert as {{state}}**, with the state's name in it.

> [!NOTE]
> On OneUptime Cloud, adding or changing alert states and severities takes the **Growth** plan or above. Every plan can read them, use them and delete a state you added.

## Limiting a state to some alerts

Some steps belong to one kind of alert: "Renewal requested" means something on an expiring certificate, and nothing on a full disk. Give such a state a label, and it is offered only on alerts that have that label.

:::steps
### Label the alerts

Go to **Alerts → Rules → Label Rules** and create a rule. On the **Match** step, pick **Only alerts that match conditions** and set the condition to **Monitor Type**, **Equals**, **SSL Certificate**. On the **Labels** step, pick the label to add. A rule can match a single monitor or a monitor's labels just as well: see [Label and Owner Rules](/docs/configuration/label-and-owner-rules).

### Give the state the label

Go to **Alerts → Settings → States & Severities → Alert State** and edit the state. Under **More fields**, pick the label in **Only for alerts with these labels**; of several labels, an alert needs only one. The list now shows an **Offered on** column with each state's labels, or **Every alert** for a state without any.
:::

An alert without the label is no longer offered the state: not by the buttons and the progress bar on its page, not by **Change State** in the list, not on its state timeline, and not in Slack, Microsoft Teams, Mattermost or the mobile app. A bulk change leaves such an alert as it is and says why. When you create an alert, **Initial State** offers the state once you pick the label.

- **The built-in states are for every alert.** Acknowledging and resolving, by hand or automatically, work from any state.
- **An alert stays in the state it is in**, even after it loses the label, and moves on from there.
- **Filters still list every state**, so you can find the alerts in any of them.
- **An episode goes by its own labels**, which a rule on the **Episode Rules** tab can add. Its alerts move with it, whatever labels they have.
- **If you delete the label**, it leaves the state too. A state left without labels is offered on every alert again.
- **Labels decide what is offered, not what is allowed.** The API, Terraform and workflows can move an alert to any later state. In the API, the labels are the state's `onlyForLabels`.

## Order is enforced

Every state change of an alert is checked against the list, whoever makes it: the dashboard, Slack, Microsoft Teams, the API, Terraform, a workflow or OneUptime itself.

- **Backwards moves are refused**, with a message that names both states: "Alert cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of alert states."
- **Moving to the state it is already in is refused**: "Alert state cannot be same as previous state."
- **Pickers offer only the states after the current one**, so nobody is offered a move that would be refused.

Alert episodes are held to the same list, in their own name ("Episode cannot transition to …"). The one move back up the list is OneUptime's own: a grouping rule that reopens a recently resolved episode. To put right a state set by mistake, delete its row on the alert's **State Timeline** page; the alert goes back to the state of its latest remaining row. If the alert is then no longer acknowledged, paging goes on from where it stopped: each on-call policy pages its next level, and people whose rules still have something to send get it.

## The seeded severities

Every new project starts with two alert severities, most severe first:

| Severity | `order` | Color     | Seeded description                                                                |
| -------- | ------- | --------- | --------------------------------------------------------------------------------- |
| **High** | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate attention is required.    |
| **Low**  | `2`     | `#ffbf53` | Issues causing low impact to customers.                                           |

Incidents start with three severities and alerts with two. When a monitor recommendation's template says **Critical** or **Warning**, OneUptime maps it onto your first and second alert severity, which in a new project are **High** and **Low**.

## Editing severities

Go to **Alerts → Settings → States & Severities → Alert Severity**. The **Alert Severities** card lists them most severe first; drag a row to change its rank. **Create Alert Severity** adds one at the end of the list, the least severe, with the same **Name**, **Description** and **Color** as a state.

The rank decides which severity wins where OneUptime compares them: an episode's severity rises to that of the most severe alert that joins it. Severities have no flags and no delete lock: any severity can be deleted, the seeded two included.

A severity pages nobody by itself. To page by severity, add an on-call rule whose **Alert Severities** match it: see [Alert Rules & Settings](/docs/alerts/settings). Changing an alert's severity writes an entry to its feed and matches its reminder rule again.

## Archiving a state or severity

Archive a state or severity that your team should stop using, instead of deleting it. Archiving changes no alert. Deleting a state takes its rows out of every alert's history, and a severity can't be deleted while alerts have it.

- **Archive** is in the row's **⋯** menu. It asks first, and lists the rules, measurements, monitor criteria and workflows set up to use the value: they keep using it until you change them.
- **People's own rules stay.** For a severity, the dialog also says how many people have rules for it in How to Reach Me. Those rules stay as they are, so alerts with it still page those people. On each person's **How to Reach Me** page the archived severity comes last, marked **Archived**: its rules can be changed or removed, but no new one added.
- **Nobody can pick it again.** **Change State**, the alert's header, Slack, Microsoft Teams, rules and monitor criteria leave it out. The API, Terraform and MCP refuse it, naming the value and where to unarchive it.
- **Alerts keep it.** An alert that has it keeps it through every later edit, its state timeline still shows it, and you can still filter by it.
- **Archived values are listed apart**, in the folded **Archived Alert States** or **Archived Alert Severities** section under the table, with who archived each and when. **Unarchive** puts one back as it was.
- **Some can't be archived.** The created, acknowledged and resolved states, and the project's last severity that is not archived. Their **Archive** is locked, with the reason.

**Delete** says what it would do first. While alerts or episodes have the value, the delete is refused and the dialog lists them. Otherwise it lists what the delete would change and offers **Archive instead**. To delete several at once, select them and choose **Delete** under **Bulk Actions**: the dialog says the same for all of them first, the ones that can't be deleted are left as they are, and the rest are deleted.

## Moving an alert through its states

| Way                  | Where                                                                                     | What it asks                                                                                                                         |
| -------------------- | ----------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| **Header buttons**   | The alert's header: **Acknowledge**, **Mark as {{state}}** and **Resolve**, and **Change state to** under the arrow on the main button | A short confirmation, **Acknowledge Alert**, **Resolve Alert** or **Mark Alert as {{state}}**, with an optional note under **Add a private note**. A resolve also folds an optional root cause under **Add the root cause**. |
| **State timeline**   | **State Timeline** in the alert's side menu                                               | A row you add by hand, with **Alert Status** and **Starts At**.                                                                       |
| **List row** | The **⋯** menu on an alert's row in the alerts list: **Acknowledge**, **Resolve** and **Change State** | The header's confirmation, naming the alert. An alert another change moved on meanwhile is left alone, and the dialog says why. It does not ask for the root cause. |
| **Bulk change**      | **Acknowledge**, **Resolve** or **Change State** on a selection in the alerts list                                        | The state, and one private note added to every alert. Alerts already at or past the state are skipped.                               |
| **Automatically**    | A monitor, an episode, a linked incident or your own code                                 | **Auto Resolve Alert** on a monitor's criteria, an episode's state change, the incident switches on [Linked Alerts](/docs/incidents/linked-alerts), or a row created at `/api/alert-state-timeline`. |

The header offers **Acknowledge** and **Resolve** while the alert is not acknowledged yet. Once it is, the main button is the next state in your order, with **Resolve** beside it, or **Resolve** alone when no other state comes first. A resolved alert shows neither **Acknowledge** nor **Resolve**. Someone whose role may not change the alert's state sees them locked, with no menu of other states: pointing at one names the permissions that would let them.

## What acknowledging does

An alert is acknowledged from the moment it moves into your acknowledged state, or into any state after it, a resolved one included. Then:

- **On-call stops paging for it.** Its on-call policies do not page the next level.
- **Acknowledge is no longer offered**, in the header or in Slack and Microsoft Teams, where a button pressed too late says who was quicker, and when, such as "Alert ALT-7 was already acknowledged by Simon Lee at 6:07 PM." Someone who answers their page after that has the page acknowledged, and the alert stays where it is.
- **The time to acknowledge is set**, from the first such move: what the header says under that state, and a measurement that ends when **The alert is acknowledged**.
- **The alerts list says who acknowledged it**, in its **Acknowledged By** column or, where the list has no room for it, under the alert's state: whoever made that first move, from the dashboard, the mobile app, a page, Slack or Microsoft Teams. An API key, a workflow or OneUptime itself is named as that. An alert resolved before anybody acknowledged it names the person who resolved it, or nobody when no person did, and one that is open again names nobody. The **Acknowledged By** filter above the list finds the alerts one person acknowledged.

## What resolving does

An alert is resolved when it moves into your resolved state, or into any state after it. Then:

- **It leaves Active Alerts**, and the side menu's count.
- **Its reminders stop**, whatever its reminder rule says.
- **Its episode can resolve.** An episode resolves on its own once every alert in it is resolved. See [Alert Episodes & Grouping Rules](/docs/alerts/episodes).
- **Its monitor can raise a new alert.** A criteria keeps one open alert at a time; once that one is resolved, the next match opens another.

Moving on from **Resolved** to a state after it, "Closed" say, changes none of this: the alert was resolved already.

## Writing the root cause as you resolve

When the alert's header resolves it, with **Resolve** or with **Change state to** a resolved state, the confirmation folds an optional **Root Cause** under **Add the root cause**: why it happened. What you write there becomes the alert's root cause, as if you had written it on its **Root Cause** page, and OneUptime AI's investigation of the alert is graded against it (see [How well OneUptime AI is doing](/docs/ai/ai-sre#how-well-oneuptime-ai-is-doing)). Leave it empty and the alert resolves as before, keeping the root cause it has.

Writing it needs permission to edit the alert, apart from the permission to change its state: someone without it is not offered **Add the root cause**, and a state change they send with a root cause is refused whole, so the alert keeps its state. Through the API, send it with the row you create at `/api/alert-state-timeline`, as `writtenRootCause` in `miscDataProps`.

## The state timeline

The alert's **State Timeline** page is the record of every state it has been in. Its card draws them as a timeline: a band with each state as long as it lasted, and under it every change, newest first. **Table**, in the card's header, lists them as rows instead, with **Alert Status**, **Starts At**, **Ends At** and **Duration**.

- **View Cause** shows the root cause recorded with that change.
- **View Logs** shows what OneUptime recorded when the alert changed, such as the monitor check that caused it. Once the change is more than 90 days old, it shows only that check's summary, unless a self-hosted server keeps checks whole longer: see [Data Retention](/docs/telemetry/data-retention).

Rows can be added and deleted, but not edited, and an alert always keeps at least one. Deleting the latest row puts the alert back in the state of the row before it.

> [!WARNING]
> Deleting a row rewrites the alert's history and every measurement worked out from it. Use it to correct a mistake, not to tidy up.

## The Active Alerts list

**Alerts → Active Alerts** holds every alert whose state sits above your resolved state, and nothing else decides it: not severity, not age, not whether anyone acknowledged it. The red badge beside it in the side menu counts the same alerts.

So a state of your own above **Resolved** keeps alerts in the list, and one below it takes them off, as resolving does. **Active Episodes** works the same way for episodes.

## Next steps

:::cards
- [Alerts Overview](/docs/alerts/index): Where alerts come from and how your team works them.
- [Alert Episodes & Grouping Rules](/docs/alerts/episodes): How an episode's state moves its alerts.
- [Alert Rules & Settings](/docs/alerts/settings): Page and remind by severity.
- [Incident States & Severities](/docs/incidents/states-and-severities): The same lifecycle, for incidents.
:::
