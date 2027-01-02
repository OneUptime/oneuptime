# On-Call Schedules

An on-call schedule decides who is on call at any moment. People take turns in it: each is on call for a while, then the next one takes over. Add a schedule to an on-call policy's escalation rules, and the policy pages whoever is on call in it when that level runs.

> [!NOTE]
> On OneUptime Cloud, on-call schedules are on the **Growth** plan and above. A schedule a project still has keeps paging the people on it, through the escalation rules that name it, after a Growth trial ends or the plan goes down. So below **Growth**, the **On-Call Schedules** page shows the plan note with the schedules still set up under it, where you can delete them. Creating or changing a schedule needs **Growth**.

:::cards
- [Who takes turns](#who-takes-turns): Create a schedule with its first rotation.
- [Layers](#layers): Stack rotations, limit on-call hours and add fall-back cover.
- [When someone is away](#when-someone-is-away): Skip someone in the rotation until they are back.
- [Holidays](#holidays): Keep your team's holidays once, and take a layer off call on them.
- [On-call hours](#on-call-hours): Say a schedule is meant to have somebody on call only during its layers' active hours.
- [API and Terraform](#creating-schedules-with-the-api-or-terraform): Create schedules and their rotations as code.
:::

## Who takes turns

When you create a schedule on the **On-Call Schedules** page, the form asks for its **Name** and **Who takes turns?**. The people you pick become the schedule's first layer, **Layer 1**, on call around the clock.

:::steps
1. Go to **On-Call** > **On-Call Schedules** and click **Create On-Call Schedule**.
2. Enter a **Name**. A name another schedule of the project has is refused, whatever its case or spacing, so every picker tells the schedules apart.
3. Under **Who takes turns?**, click **Add user** and pick the people, in the order they take turns.
4. Optionally, open **More fields** to change how long each turn lasts, the time zone, the description or the labels.
5. Click **Create On-Call Schedule**. The new schedule then opens on its **Layers** page, where you can change the rotation or add more layers.
:::

The people take turns one at a time, and the first one is on call as soon as the schedule is created:

```mermaid title="Layer 1 with three people and turns of 1 week"
flowchart TB
    alice["Alice<br/>week 1"] -->|"hand-off"| bob["Bob<br/>week 2"]
    bob -->|"hand-off"| carol["Carol<br/>week 3"]
    carol -->|"back to the first"| alice
```

**Who takes turns?** is optional. Leave it empty and the schedule starts without layers: it puts nobody on call until you add a layer on its **Layers** page. That page opens with **Layer 1** ready to fill in, and nothing is saved until you click **Save changes**. The question is asked only of people who may add layers.

Everything else waits under **More fields**, folded until you open it:

| Field | What it does |
| --- | --- |
| **Each turn lasts** | **1 day**, **1 week**, **2 weeks** or **1 month**, and **1 week** unless you change it. It is asked once somebody takes turns. Each person is on call that long, then the next one takes over, at the time of day the schedule was created. |
| **Timezone** | The time zone hand-off times and on-call hours are kept in. It starts at yours. Changing it later keeps every time as it reads: a 09:00 hand-off stays at 09:00, and a window on Monday stays on Monday. Each zone follows its region's current rules: America/Vancouver (British Columbia) stays on UTC-7 all year from 2026. |
| **Description** | Notes about the schedule. |
| **Labels** | Labels for finding and grouping the schedule. |

While somebody takes turns and nothing under **More fields** is changed, its folded header says what will happen: each person is on call for a week, then the next one takes over.

Someone invited to the project who has not joined it yet can take turns too, but nothing pages them until they accept their invitation, and they are told nothing. Their turn is a coverage gap, and the channels and feed of each on-call policy that pages the schedule say so, naming them by the name typed with their invitation, never by their email address: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." `/oneuptime oncall` in Slack and `oncall` in Microsoft Teams say so too. Once they join, pages reach them, they are told which on-call policies page them now, and the channels hear "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." Until then, [Readiness & Reports](/docs/on-call/readiness) lists them, with what to do.

## Layers

A schedule's rotation is made of layers, on its **Layers** page. Layers are read from the top down: the highest layer with someone on call is the one that pages, so put the main rotation on top and fall-back cover below it.

```mermaid title="The highest layer with someone on call is the one that pages"
flowchart TB
    start["A level pages the schedule"] --> first{"Someone on call<br/>in the top layer?"}
    first -->|Yes| pageTop["Page that person"]
    first -->|No| next{"Someone on call<br/>in the next layer?"}
    next -->|Yes| pageNext["Page that person"]
    next -->|No| gap["Nobody is paged<br/>a coverage gap"]
```

**Add Layer** adds a layer that starts the way the first one does: on call from now, each person for a week, around the clock. Expand a layer to add people to it, and to change when it starts, how often it hands off, when it first hands off and the hours it is on call:

| Field | What it sets |
| --- | --- |
| **Layer name** | What the layer covers, such as "Weekday primary". |
| **Cadence** | How long each turn lasts: **Daily**, **Weekly**, or **Custom**, set under **Rotate every**. |
| **Handoff day and time** | When each turn passes to the next person: a day and a time for turns counted in weeks, otherwise only the **Handoff time**. |
| **Active hours** | The hours the layer is on call, in the schedule's time zone: **24/7**, **Business hours (Mon–Fri, 9:00–17:00)**, **Weeknights & weekends**, **Weekdays only**, or **Custom**, for **Specific Times of the Day** or **Specific Times of the Week**. Outside them, lower layers take over. |
| **Holidays** | A holiday calendar whose holidays the layer is off on, or **None: on call on holidays too**. See [Holidays](#holidays). |
| **Effective from** | Under **More fields**: when the first person in the layer goes on call. |

A window of **Specific Times of the Week** runs from the day and time under **From:** to the day and time under **To:**, and the days it shows are the days it is on call. A window whose times fall on other days than it was saved with, such as one written through the API with its times dated on other days, or one saved before its schedule's time zone changed, is marked **Active hours to check** on its layer, and says under it which days it was saved as. It stays on call on the days shown, and **Save changes** keeps it there: pick the days you mean before you save.

With active hours, each window is a shift of its own. From 17:00 to 07:00 is one shift, ending at 07:00 the next morning, on the **Schedule Timeline**, in the emails, in the mobile app and in Slack and Microsoft Teams alike, in the schedule's time zone and on the nights the clocks change. A person's turn is all their windows until the next hand-off, and they are told once each way: "You are now on-call" as the first window of their turn opens, with when that window ends and when their turn does, and "You are no longer on-call" as its last window closes, not at every window. To be reminded before every window, pick a time on **Remind me before shifts**, as [Calendar Feeds](/docs/on-call/calendar-feeds#reminders-and-reassignment-notices) describes. When someone else holds the pager between two of their windows, through an override or a lower layer, or a change to the layers gives the next window to someone else, that is a hand-off, told as one. Their on-call time is still recorded window by window, and the on-call policy's channels and feed still say each time who is on call.

To change which layer comes first, use the arrows on a layer's card: **Move layer up (higher priority)** or **Move layer down (lower priority)**.

Changes to who takes turns wait until you save them, so you can make several and check them before anyone's turn moves. Drag people into a new order, add or remove people, move a layer up or down, or delete one, and the page shows each change before it is saved:

- Someone you added is marked **New**, and someone you dragged to a new place **Moved**. The people you removed are listed under **Removed when you save**, each with **Undo**.
- A layer you delete says it will be deleted when you save, with **Undo**.
- Each layer, and the final schedule, show the rotation as it will be. The final schedule is marked **Includes unsaved changes**.
- A bar at the foot of the page names the changes, with **Save changes** and **Discard**.

**Save changes** saves every change at once. Who is on call is then worked out once, for the layers as saved: someone who goes on or off call, or is next, hears it once, not once for each change. **Discard** puts the layers back as they were last saved. Leaving the page before you save asks first: **Save Changes** saves and then leaves, **Keep Editing** stays on it, and **Discard Changes** leaves without saving.

If someone else changed the layers after you opened the page, your changes are not saved over theirs. The bar says so, and **Reload layers** shows the layers as they are now, for you to make your changes again. A layer added with **Add Layer**, and a change to a layer's settings, wait for **Save changes** too.

Each person has a colour of their own, so you can follow them at a glance: on every layer, in the final schedule and its overrides, and on the **Schedule Timeline**. On a schedule of up to eight people, no two share a colour, and adding someone to it never changes anyone else's.

## When someone is away

When someone goes on holiday, skip them until they are back. On the schedule's **Layers** page, expand a layer and click **Skip until…** beside their name. It opens the form for time away with them under **Who is away?**, **Next person in the rotation** under **Who covers?** and **Starts** at now: set **Ends** to when they are back, and save it. **Applies to** says where they are skipped: it starts on **This schedule**. Pick **All policies** for someone who is away altogether, or one policy that uses the schedule. If they already have time away then, the form says so beside the times as you pick them, with **Edit that override** to change that one instead.

While they are away:

- Each of their turns goes to the next person in the layer who is not away: on this schedule, or with **All policies** in every schedule they are in. Nobody else's turns move, and theirs are theirs again once they are back.
- If everyone in a layer is away, the layer has nobody on call and the layers below it take over. The layer says **Everyone in this layer is away right now**.
- With **All policies**, escalation rules that page them directly, or through a team, skip them too. The policy's run says they are away, and until when.
- Their row in the layer says until when they are away, and the final schedule and the **Schedule Timeline** show who has each of their turns. In the final schedule's calendar, each of those turns is marked **⇄** and names both people: who is on call, and whose turn it is.

Pick someone under **Who covers?** instead, and that person takes their turns rather than the rotation: on this schedule, or with **All policies** all of their pages, from every schedule and every policy.

Time away added this way is listed on the schedule's **Overrides** page, with every other override that changes who is on call here and what else each one changes, and with the schedule's user overrides on its **Layers** page. On either, **End Now** brings them back early. If your team's role is limited to what it owns or to some labels, **Applies to** offers only what you may cover; where that is several policies and not the schedule, you tick them under **On-call policies**, one override on each. **Skip until…** is locked and says why only where you may cover none of them. See [User Overrides](/docs/on-call/user-overrides).

With the API, a user override (`/api/on-call-duty-policy-user-override`) created without `routeAlertsToUserId` skips the person in `overrideUserId` from `startsAt` to `endsAt`, on the schedule in `onCallDutyPolicyScheduleId`, or everywhere without one.

A schedule's **Overview** has a **Used by** card: the on-call policies whose escalation rules page whoever is on call, with the rules that do. When none does, it says so and links to the on-call policies. Deleting the schedule, on its page or from the list, says first which policies page it. Policies you may not open are counted, not named. A schedule that has the same name as another schedule, from before names had to differ, is marked **Same name as another schedule** on the **On-Call Schedules** list, which says how many there are: compare their layers, then rename one with **Rename** on its row.

## Holidays

Public holidays are kept once, in a holiday calendar, instead of as an override for each person on each holiday:

:::steps
1. Go to **On-Call** > **Holiday Calendars** and click **Create Holiday Calendar**. Give it a **Name**, such as "Denmark".
2. On the calendar's page, click **Add Holiday** for each holiday, with its **Name** and **First day**, and a **Final day** for a holiday of more than one day.
3. On a schedule's **Layers** page, expand a layer, pick the calendar under **Holidays** and click **Save changes**.
:::

Rather than typing the holidays in, a calendar can follow a public holiday calendar: under **Calendar Link** on its page, click **Add link** and paste that calendar's iCal (.ics) link. OneUptime reads it at once and every day after that, and keeps its all-day events as holidays, so next year's are there without anyone typing them in. The link is stored encrypted and never shown again: the card shows the site it is read from, when it was last read, and what went wrong if a read failed.

A calendar is shared by the whole project: any team's schedules can follow it. So creating, editing or deleting one, or a holiday in it, takes an on-call schedule permission [scoped to all resources in the project](/docs/permissions/index#scope-how-far-an-allow-permission-reaches). If your role is limited to what you own or to some labels, the buttons are locked and say why; you still see every calendar and can pick one for a layer of your own schedules.

On each holiday, from the start of the day to its end on the schedule's clock, nobody in the layer is on call:

- The layers below it take over, as they do outside its active hours. With no layer below, nobody is paged.
- Turns go on as usual: a holiday moves nobody's turn.
- Someone who joins the layer later is off on the holidays at once, with nothing to add for them.
- The layer's card names the calendar, and the layer, the final schedule, the **Schedule Timeline** and the calendar feeds leave the holidays out.

For example, a layer on call Monday to Friday from 08:00 to 16:00 in Europe/Copenhagen, off on a calendar with 25 December in it, has nobody on call on Friday 25 December 2026, and is on call again from 08:00 on Monday 28 December. An on-call rule that pages only during working hours can leave the same holidays out: see [Alert Rules & Settings](/docs/alerts/settings) and [Incident Settings & Automation](/docs/incidents/settings). So can the [service hours](/docs/slo/introduction#service-hours) of an SLO or a status page.

## On-call hours

A schedule covers around the clock unless it says otherwise: any time nobody is on call in it is a coverage gap. For a team on call only in office hours, whose layers are active Monday to Friday from 08:00 to 16:00, that makes every evening and weekend a gap.

To have somebody on call only during the layers' active hours, open the schedule's **Overview** and turn on **Only during the layers' active hours** on the **On-Call Hours** card. It is saved as soon as you switch it, and it is off for every schedule until you turn it on. The schedule's on-call hours are then the hours at least one of its layers is active: each layer's **Active hours**, from when the layer starts, leaving out its **Holidays**. Outside them is off hours, when nobody is meant to be on call:

- The final schedule says **Off hours** and until when, instead of a gap, and counts only the on-call hours when it says how much is covered.
- The **Schedule Timeline** draws no gap outside the on-call hours, and says **Off hours** under the schedule's name.
- The **On-Call Schedules** list and the on-call policies that page the schedule say **Off hours** too, and Setup Health does not count it as a schedule with nobody on call.
- A gap inside the on-call hours is still a gap, and is warned of as before.

No page is dropped because of off hours. When a page goes through every escalation rule and reaches nobody while a schedule its rules page is in its off hours, its run waits as **Waiting**, says when paging starts, and pages again from the first escalation rule when the schedule's on-call hours begin. If the incident or alert is acknowledged or resolved first, the run ends without paging. A test page does not wait: it shows what a page would do now.

On-call hours that do not begin again within 62 days are not off hours: nobody on call then is a gap. While a schedule covers around the clock, its final schedule and its **Layers** page say when its gaps fall outside the layers' active hours, with a link to the switch.

## Creating schedules with the API or Terraform

On-call schedules are the `/api/on-call-duty-policy-schedule` resource; their layers and the people in them are the `/api/on-call-duty-schedule-layer` and `/api/on-call-duty-schedule-layer-user` resources.

- Creating a schedule with `firstLayerUsers` (a list of user ids, in the order they take turns) in its `miscDataProps` gives it its first layer, as the dashboard does: **Layer 1**, on call from now, around the clock. `firstLayerRotation` says how long each turn lasts, as a rotation such as `{"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}`; without it, a week. Every user must be a member of the project and the caller must be allowed to create layers, or the schedule is not created.
- A schedule created without them has no layers, as before; Terraform's schedule resource does not send them.
- A layer created without a `rotation` hands off every week, and one without `restrictionTimes` is on call around the clock, as a new layer in the dashboard starts.
- Holiday calendars are the `/api/holiday-calendar` resource, and their holidays the `/api/holiday` resource: a holiday's `startsOn` and `endsOn` are dates such as `2026-12-25`, and a calendar's `calendarUrl`, its iCal link, can be written but is never read back. A layer's `holidayCalendarId` is the calendar it is off on; `null` puts it on call on holidays again.
- A schedule's `coversOnlyActiveHours`, `false` unless set, is `true` when somebody is meant to be on call only during its layers' active hours. `rosterOffHoursUntil` is read-only: while the schedule is in its off hours, it is when its on-call hours begin.
- A layer's `restrictionTimes`, its active hours, names its type under `restrictionType`: `None` (on call around the clock), `Daily` or `Weekly`. `restictionType`, its older spelling without the second "r", is read too, and every answer carries the type under both, so a client or a Terraform configuration written with either keeps working; the layer is stored with `restrictionType`. `restictionType` in answers is deprecated: answers carry it until the first major version released on or after 1 June 2027, and writes will always read it. Write `restrictionType`.
- A `Weekly` window, `{"startDay", "startTime", "endDay", "endTime"}`, is on call on the days it names: its `startTime` and `endTime` must fall on its `startDay` and `endDay` in the schedule's time zone. A window whose time falls on another day is refused with a `400` that names the window, the day its time falls on, and a time on the named day to send instead. A day left out is the day its time falls on. A window sent back exactly as the layer holds it is not judged again, so a client that reads a layer and writes it back is not refused for it. In a schedule without a time zone, whose times are read in UTC, a time is refused only when it falls on its day in no time zone.
- Upgrading OneUptime moves each stored window whose times fall on other days than it names, and on those days in no time zone, onto the days it names at the same time of day, and works out who is on call again. A window whose times fall on its days in another time zone, as one set in another zone or saved before its schedule's time zone changed can, is left as it pages and marked **Active hours to check**.
- Changing a schedule's `timezone` from one zone to another moves its layers' `startsAt`, `handOffTime` and `restrictionTimes` to the new zone's clock: each reads the same date, day and time of day there as before. Giving a schedule its first time zone, or taking it away, keeps the moments as they are.
- A write that would leave a layer on call at no time is refused with a `400` that names the key: a type that is missing, unknown, or different under the two spellings (an update takes the one that differs from the layer's type now); a `Daily` window whose `startTime` and `endTime` are not dates and times (`"09:00"` alone is refused); a `Weekly` restriction without `weeklyRestrictionTimes`; or a window that opens and closes at the same time. A `rotation` whose `intervalType` is not `Hour`, `Day`, `Week`, `Month` or `Year` is refused the same way.
- A layer stored before these writes were refused, with no type that was read, was never on call. Upgrading OneUptime reads each such layer for the hours it holds, stores it so, and works out who is on call in its schedule again, so its people are paged from then on and told so.
- A change to a schedule's layers and the people in them, made through the API or Terraform, is told as one change: who is on call is worked out once the layers have had no change for half a minute, and someone who goes on or off call, or is next, hears it once, not once for each layer or person written. Pages go to whoever the layers put on call as soon as each change is saved.
- To change who takes turns in a schedule's layers all at once, as the **Layers** page's **Save changes** does, read the layers with `GET /api/on-call-duty-policy-schedule/<schedule-id>/layers` and send them back, changed, to `POST /api/on-call-duty-policy-schedule/<schedule-id>/save-layers`. They list every layer the schedule keeps, the highest priority first, each with its people in turn order: someone already in a layer by their `layerUserId`, someone added by `userId` alone. `deletedLayerIds` lists the layers to delete.
- A save is written all or nothing, and who is on call is worked out once, at once. One made after someone else changed the layers is refused with 409, as its `basedOnVersion` is no longer theirs: read the layers again and make the change to what is there now. Terraform's `oneuptime_on_call_schedule_layers` resource saves a schedule's layers this way.

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "name": "Primary on-call",
      "timezone": "Europe/Berlin"
    },
    "miscDataProps": {
      "firstLayerUsers": ["<user-id-1>", "<user-id-2>", "<user-id-3>"],
      "firstLayerRotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}
    }
  }'
```

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-schedule-layer \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "name": "Nights",
      "onCallDutyPolicyScheduleId": "<schedule-id>",
      "startsAt": "2026-11-23T08:00:00.000Z",
      "handOffTime": "2026-11-30T08:00:00.000Z",
      "rotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}},
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Daily",
        "dayRestrictionTimes": {
          "startTime": {"_type": "DateTime", "value": "2026-01-05T17:00:00+01:00"},
          "endTime": {"_type": "DateTime", "value": "2026-01-05T07:00:00+01:00"}
        }
      }}
    }
  }'
```

```bash
curl -X PUT https://oneuptime.com/api/on-call-duty-schedule-layer/<layer-id> \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Weekly",
        "weeklyRestrictionTimes": [{
          "startDay": "Monday",
          "startTime": {"_type": "DateTime", "value": "2026-01-05T09:00:00+01:00"},
          "endDay": "Friday",
          "endTime": {"_type": "DateTime", "value": "2026-01-09T17:00:00+01:00"}
        }]
      }}
    }
  }'
```

```bash
curl https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/layers \
  -H "apikey: $ONEUPTIME_API_KEY"

curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/save-layers \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "basedOnVersion": "<the version the read answered>",
    "layers": [
      {
        "layerId": "<layer-id>",
        "users": [
          {"layerUserId": "<row-of-user-2>", "userId": "<user-id-2>"},
          {"layerUserId": "<row-of-user-1>", "userId": "<user-id-1>"},
          {"userId": "<user-id-4>"}
        ]
      }
    ],
    "deletedLayerIds": []
  }'
```

## Next steps

:::cards
- [Escalation Rules](/docs/on-call/escalation-rules): Page this schedule from a level of an on-call policy.
- [Schedule Timeline](/docs/on-call/schedule-timeline): See every schedule side by side, with coverage gaps.
- [Calendar Feeds](/docs/on-call/calendar-feeds): Put shifts in Google Calendar, Outlook or Apple Calendar.
- [How to Reach Me](/docs/notifications/on-call-rules): Decide how a page reaches you while you are on call.
:::
