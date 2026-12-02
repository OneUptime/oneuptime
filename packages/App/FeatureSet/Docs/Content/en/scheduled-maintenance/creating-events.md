# Creating Maintenance Events

Schedule maintenance in two short steps: say what is happening and when, then what it affects and who should hear about it. Only the title has to be typed; everything else starts with a sensible default. This page walks through the form, what happens the moment you create an event, how to change it later, and how to create events from code.

:::cards
- [Create an event](#create-an-event): Two steps and a review.
- [What happens when you create it](#what-happens-when-you-create-it): Its number, rules, owners and the first messages.
- [Publish it later](#publish-it-later): Keep it off your status pages until a date and time.
- [Change an event later](#change-an-event-later): Its window, resources, status pages and notes.
- [Create events from code](#create-events-from-code): The API, Terraform, workflows and chat.
:::

## How it works

The form asks two questions, one per step, then shows everything on a review before it creates the event. The event starts in your scheduled state, and its page opens.

```mermaid title="Two steps and a review"
flowchart TB
    event["Event<br/>what and when"] --> resources["Resources Affected<br/>what it touches"]
    resources --> review["Review<br/>check every answer"]
    review --> created["The event's page<br/>in Scheduled"]
```

## Before you begin

- **Your role.** Creating an event takes **Project Owner**, **Project Admin**, **Project Member**, **Scheduled Maintenance Admin** or **Scheduled Maintenance Member**, or a custom role with **Create Scheduled Maintenance**.
- **Your status pages.** To tell customers, you need a status page that shows maintenance events. See [Status Pages Overview](/docs/status-pages/index).

## Create an event

:::steps
### Open the form

Go to **Scheduled Maintenance → All Maintenance Events** and click **Create Maintenance Event**. The form opens on its first step, **Maintenance Details**.

### Say what is happening and when

Type a **Title**, and add a **Description** if it helps: it is Markdown, and it is shown on your status pages. **Starts At** is already the next full hour on your clock, and **Ends At** an hour later; change them only when they are wrong. Moving **Starts At** moves **Ends At** with it, so the window keeps its length. **Owners**, **Labels** and **Data Observability Databases** wait under **More fields**, folded.

### Pick what it affects

Click **Next** to reach **Resources Affected**. Pick the **Monitors** the work touches. Once you pick one, **Change Monitor Status to** appears under them: the status the monitors change to when the event starts. Then pick any **Other Affected Resources**, such as hosts, clusters, databases, network sites or services.

### Choose who hears about it

Pick the status pages under **Show event on these status pages**. **Subscriber Notifications**, folded, says in one line when the event shows on them and who is told when; open it to pick **At a date and time** under **Publish on Status Pages**, or to change **When the event is scheduled**, **When the event starts**, **When the event ends** or **Reminders before the event**. The line follows the status pages picked: when none is picked, none of them shows maintenance events, or the ones that do send their subscribers nothing, it says so instead of saying who is told.

### Create it

Click **Next** to see the review, check it, then click **Create Maintenance Event**. The event's own page opens.
:::

Nothing is sent until you pick a status page: an event shown on no status page tells no subscriber. Unlike an incident, an event never reaches the status pages that list its monitors by itself: with none picked, the field reads "Not shown on any status page", and the review warns "This event will not appear on any status page." with the suggested pages one click away.

## The form's fields

| Field                                | Step               | Starts as                       | What it does                                                                     |
| ------------------------------------ | ------------------ | ------------------------------- | -------------------------------------------------------------------------------- |
| **Title**                            | **Maintenance Details** | Empty, and required             | Names the event everywhere, on your status pages too.                            |
| **Description**                      | **Maintenance Details** | Empty                           | Explains the work to your customers, in Markdown.                                |
| **Starts At**                        | **Maintenance Details** | The next full hour              | When the event starts, on its own.                                               |
| **Ends At**                          | **Maintenance Details** | An hour after **Starts At**     | When the event ends, on its own. It has to come after **Starts At**.             |
| **Owners**                           | **Maintenance Details** | Nobody                          | People and teams who own the event and are told about it.                        |
| **Labels**                           | **Maintenance Details** | None                            | Labels that rules and filters can match on.                                      |
| **Monitors**                         | **Resources Affected** | None                        | The monitors that are not checked while the event is in progress.               |
| **Change Monitor Status to**         | **Resources Affected** | No change                   | The status those monitors show during the event, which their uptime counts. With none, they keep their status and their uptime leaves the time out. Asked once a monitor is picked. |
| **Other Affected Resources**         | **Resources Affected** | None                        | Hosts, clusters, databases, network sites, services and more.                    |
| **Show event on these status pages** | **Resources Affected** | None                        | The only status pages that can show the event or tell their subscribers.         |
| **Subscriber Notifications**         | **Resources Affected** | Published right away, all three moments on, no reminders | When the event shows on those pages, and when their subscribers are told. |

Two things fill the form in for you as you go:

- **Linked resources.** When you pick a monitor, the hosts, clusters, services and other resources it is linked to are added under **Other Affected Resources**, and a line under the field names them. Remove any you do not want. Cloud resources are added too: while the event is in progress, their monitors open no incident or alert.
- **Suggested status pages.** Under **Show event on these status pages**, the pages that show your monitors are suggested: click a page's name to add it, or **Add all**. Nothing is picked for you. See [Maintenance events](/docs/status-pages/subscribers#maintenance-events).

## Start from a resource or a template

On the **Scheduled Maintenance** tab of a host, a Kubernetes, Proxmox, Ceph or Docker Swarm cluster, a Docker or Podman host, a vCenter, an XCP-ng pool, an OpenStack cloud, a storage array, an IoT fleet, a database, a cloud resource, a service or a network site, **Create Maintenance Event** opens the same form with that resource already picked under **Other Affected Resources**, and the tab lists the events that affect it. An inventory item's tab picks the linked resource the item points at — a service, host, Kubernetes, Proxmox, Ceph or Docker Swarm cluster, Docker or Podman host, vCenter, XCP-ng pool, OpenStack cloud, storage array, database or cloud resource.

**Create from Template**, beside the create button, asks you to **Select Scheduled Maintenance Template**, then opens the form filled in from the template. See [Templates & Recurring Events](/docs/scheduled-maintenance/templates).

## What happens when you create it

The moment you click **Create Maintenance Event**, OneUptime works through these steps, in this order:

1. **It gets a number and a state.** The number comes from a per-project counter, shown with your prefix (`SM-42`). The event starts in your scheduled state, whatever state a request names.
2. **Its state timeline starts.** The first row of its **State Timeline** is your scheduled state.
3. **Owners and labels are added**: the ones you picked, then those of matching owner and label rules.
4. **Your chat tools hear of it.** The Slack and Microsoft Teams rules under **Workspace** post it to their channels, and a rule can create a channel for the event. Its feed records that it was created. The rules see the owners and labels the event was created with, so a rule that asks who owns an event, or how it is labelled, posts it too. Whatever was said about the event meanwhile, such as the owners just added, follows it in those channels.
5. **Runbook rules start** the runbooks that match the event.
6. **Reminders are scheduled**, when a reminder rule matches, for its owners.

Within a minute of its publishing, which is right away unless you picked a **Publish At**, the subscribers of its status pages are told that it is scheduled, unless you turned **When the event is scheduled** off. The **On Create Maintenance Event** workflow trigger starts any workflow built on it, and its owners hear of it if they turned that notification on: see [Notification Settings](/docs/notifications/notification-settings).

## Publish it later

Plan the work as early as you like, and keep it with your team until your customers should hear of it. Pick **At a date and time** under **Publish on Status Pages**, on the form or on the **Status Pages** step of the event's **Edit**, and a **Publish At** before **Starts At**. Until then the event is on none of its status pages: not in their lists, their uptime history, their RSS and Atom feeds, their maintenance calendar or their API, and not at its own link. At that time it shows as coming up, and its subscribers are told it is scheduled, once.

| When               | What happens                                                  | On your status pages |
| ------------------ | ------------------------------------------------------------- | -------------------- |
| You create it      | You pick a **Publish At** before its **Starts At**            | Not shown            |
| Its **Publish At** | It is published, and its subscribers are told it is scheduled | Coming up            |
| Its **Starts At**  | It starts, as every event does                                | In progress          |
| Its **Ends At**    | It ends                                                       | Over                 |

- **Until then, subscribers hear nothing.** Reminders before the event, state changes and public notes are not sent to them while the event waits.
- **Its page says so.** Its header says **Not on status pages yet**, with the time it shows from, and **Publish Now** publishes it at once, after asking. When none of its status pages shows maintenance events, the header says that instead of the time. Its **Settings** say the same, and the list of events shows the time under its status pages.
- **Change it, or publish right away.** Move the **Publish At** on the **Status Pages** step of its **Edit**, or pick **Right away**. Turn **Visible on Status Page** off in its **Settings** to keep it off its status pages whatever the time.
- **What its status pages do.** On the same step, a note under the status pages says when the pages picked will show the event to nobody or tell nobody, and why, and a note under **Reminders before the event** says which reminders are not sent. The **Maintenance Details** card says it under **Shown on Status Pages** when none of them shows maintenance events.

## Change an event later

Everything on the form can be changed on the event's own pages, except the three subscriber moments, which are set once, when the event is created.

| To change                                   | Go to                                                                          |
| ------------------------------------------- | ------------------------------------------------------------------------------ |
| The title, the window or the labels         | **Edit** on the **Maintenance Details** card of its **Overview**, step **Maintenance Details** |
| The status pages, when it is published, or the reminders | The same **Edit**, step **Status Pages**                           |
| The monitors, their status or other resources | **Edit** on the **Affected Resources** card                                   |
| The description                             | **Description** in its side menu                                               |
| The owners                                  | **Owners** in its side menu                                                    |

**Change Monitor Status to** can be changed until the event starts. After that the card shows it read-only, because the monitors are already in that status. An edit adds an entry to the **Scheduled Maintenance Feed** that names what it changed; saving with nothing changed adds none.

## Post notes as the work goes on

- **Public Notes** are updates for your customers: they are shown on the event's status pages, and each one can notify their subscribers with **Notify status page subscribers**.
- **Private Notes** can be read only by the people who can see the event.

Write one on the event's **Public Notes** or **Private Notes** page, or from the **Actions** menu of the **Scheduled Maintenance Feed** with **Add Public Note** or **Add Private Note**. The same menu runs a runbook with **Execute Runbook**. A note template fills in text your team writes often: see [Maintenance Rules & Settings](/docs/scheduled-maintenance/settings#note-templates).

## Create events from code

The event model has a standard API, so `POST /api/scheduled-maintenance` creates an event. Authenticate with an API key from **Project Settings → Advanced → API Keys**, sent in the `apikey` header; the key names the project.

```bash
curl -X POST https://oneuptime.com/api/scheduled-maintenance \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "title": "Database upgrade",
      "description": "Writes pause for a few minutes while the primary restarts.",
      "startsAt": "2030-06-01T02:00:00Z",
      "endsAt": "2030-06-01T04:00:00Z"
    }
  }'
```

| Field                                                 | Notes                                                                                     |
| ----------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `title`, `startsAt`, `endsAt`                          | Required, as on the form.                                                                 |
| `monitors`, `statusPages`, `labels`                   | The event's monitors, status pages and labels, all from the API key's project.           |
| `changeMonitorStatusToId`                             | The monitor status its monitors change to when it starts.                                  |
| `currentScheduledMaintenanceStateId`                  | Ignored: every event starts in your scheduled state.                                      |
| `shouldStatusPageSubscribersBeNotifiedOnEventCreated` | The **When the event is scheduled** switch. The other two moments have their own fields. |
| `publishOnStatusPageAt`                               | When the event is published on its status pages and its subscribers are told it is scheduled. Left out, right away. |

The same event as code is the `oneuptime_scheduled_maintenance_event` Terraform resource: see [Examples](/docs/terraform/examples#scheduled-maintenance). A workflow creates one with its **Create One Maintenance Event** step, and `/oneuptime maintenance` opens the form in Slack: see [Slack](/docs/workspace-connections/slack#creating-incidents-and-maintenance-from-slack).

## Troubleshooting

:::details Ends At says it must be after Starts At
The window has to be in order: the event ends after it starts. Move **Starts At** first, since **Ends At** follows it, then set **Ends At**.
:::

:::details Change Monitor Status to is missing from the form
It is asked only once the event has a monitor. Pick one under **Monitors**, and it appears right under them.
:::

:::details Change Monitor Status to cannot be changed any more
The event has started, and its monitors are already in that status. The status applies from the moment the event starts until it ends.
:::

:::details Publish At says it must be before Starts At
An event is published so your customers hear of the work before it starts. Pick a **Publish At** before **Starts At**, or **Right away**.
:::

## Next steps

:::cards
- [Maintenance States](/docs/scheduled-maintenance/states): What starts and ends an event, and how to move it by hand.
- [Templates & Recurring Events](/docs/scheduled-maintenance/templates): Save the form's answers for next time.
- [Subscribers & Announcements](/docs/status-pages/subscribers#maintenance-events): Exactly who is told, and when.
- [Maintenance Rules & Settings](/docs/scheduled-maintenance/settings): Add owners, labels and reminders automatically.
:::
