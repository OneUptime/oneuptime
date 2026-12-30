# User Overrides

While someone is away, a user override sends the pages that would reach them to the person who covers for them, for a set time. With nobody named to cover, it skips them instead: each of their turns in an on-call schedule goes to the next person in the rotation. Use one for a holiday, a sick day or a swapped shift.

:::cards
- [How an override changes a page](#how-an-override-changes-a-page): Who is paged instead, and when.
- [Add an override](#add-an-override): Who is away, who covers, from when and until when.
- [Edit an override](#edit-an-override): Change who covers, or when it starts and ends.
- [End an override early](#end-an-override-early): Bring someone back before their override ends.
- [One schedule, one policy or all](#one-schedule-one-policy-or-all): Where to add an override, and which one wins.
- [Other ways to add one](#other-ways-to-add-one): From a schedule, and from your upcoming shifts.
:::

## How an override changes a page

```mermaid title="What an override does to a page"
flowchart TB
    page["A rule pages someone"] --> away{"An override in<br/>force for them?"}
    away -->|No| them["They are paged"]
    away -->|Yes| cover{"Does it name<br/>who covers?"}
    cover -->|Yes| covering["The person covering<br/>is paged instead"]
    cover -->|No| skip["They are skipped"]
```

While an override is in force, from its start to its end:

- With somebody under **Who covers?**, that person gets all of the away person's pages, from every schedule, team and rule the override applies to. The page reaches them as their How to Reach Me says.
- With nobody to cover, the person is skipped. In an on-call schedule, each of their turns goes to the next person in the rotation who is not away; if everyone in a layer is away, the layers below it take over. A rule that names them directly, or through a team, does not page them either, unless the override is for one schedule, and the policy's run says they are away, and until when.
- Overrides do not chain. If the person covering is away too, they are still the one paged for the person they cover.
- Someone invited who has not joined the project yet can be picked under **Who covers?**, but nothing pages them until they accept their invitation, so until then the person away stays on call and is still paged. The form says so as soon as you pick them, and so does the line the policy's channels and feed get: "🔁 Added an override on Payments: Ivy covers for @ana from Mon at 9:00 AM to Fri at 5:00 PM, but Ivy hasn't joined the project yet, so @ana is still paged until they do." When a shift of theirs begins, or the override begins during one, the person away is told that they are on call, and why. If Ivy joins during the shift, Ivy takes it over, and both are told.

Once the override ends, the pages are theirs again. The **Schedule Timeline**, a schedule's layers and the calendar feeds all show who has each covered shift.

## Add an override

:::steps
### Open the overrides

To cover someone on one schedule, open the schedule's **Overrides** page and click **Add Override**. To cover them on every on-call policy, go to **On-Call → Schedules → User Overrides**; to cover them on one policy, go to the policy's own **User Overrides** page, under **Advanced**. There, click **Add User Override**.

### Say where it applies

On a schedule's page, **Applies to** starts on **This schedule**: the override changes who is on call on it, whichever policies use it, and no other schedule. Pick **All policies** for someone who is away altogether, or one of the policies that use the schedule for the pages from that policy only. A **User Overrides** page asks nothing: its overrides are for every policy, or for the policy you are on.

### Say who is away

**Who is away?** starts as you, because booking your own time off is the most common case. Pick someone else to book cover for them.

### Say who covers

Leave **Who covers?** on **Next person in the rotation** to skip them, or pick the teammate who takes all of their pages. The person who is away is not offered.

### Set the time

**Starts** is now unless you pick another time. Set **Ends** to when they are back: it has to come after the start. Click **Add User Override**.
:::

Each override is a row: **Away**, **Covered by**, **Starts** and **Ends**, filtered by its start and end. **Covered by** reads **Next person in the rotation** for a skip. A schedule's **Overrides** page lists every override that changes who is on call on it, and **Applies to** says which schedule or policy each is for, and what else it changes.

## Edit an override

Click **Edit** on an override's row, on a schedule's **Overrides** page, on either **User Overrides** page or in the list of user overrides on a schedule's **Layers** page. The form opens with the override as it was saved: change it, and click **Save Changes**.

- **Who covers?** can change until the override ends. Set it back to **Next person in the rotation** to skip the person instead.
- **Starts** can move until the override starts, and then stays as it is. **Ends** can move until the override ends: to end it now, use **End Now**. Neither can be moved into the past.
- **Who is away?** cannot change, and neither can where the override applies. For either, add a new override.

An override that has ended cannot be changed: its **Edit** is locked and says why. The OneUptime mobile app edits overrides under the same rules.

## End an override early

To bring someone back before their override ends, click **End Now**: in the override's row menu on a schedule's **Overrides** page or on either **User Overrides** page, beside it in the list of user overrides on a schedule's **Layers** page, or under **Ends** in its edit form. It asks first, and says what happens to the time left: whoever covers stops covering for them, or they stop being skipped, and their pages are theirs again from then on. The override then ends at once.

**End Now** is offered only while an override is under way: one that has not started yet has nothing to end, so delete it instead. The mobile app ends one under way the same way.

## One schedule, one policy or all

| Added under | Card | Applies to |
| --- | --- | --- |
| A schedule's **Overrides** | **Overrides** | That schedule only, whichever policies use it |
| **On-Call → Schedules → User Overrides** | **Global User Overrides** | Every on-call policy in the project, on every schedule |
| A policy's **User Overrides** | **On-Call Policy User Overrides** | That policy only, on every schedule it uses |

An override on a schedule stays with the schedule: every policy that uses it follows it, one that starts using it later too. It changes only who is on call there, so a rule that names the person directly, or through a team, still pages them. To cover one shift on one schedule, add the override there: a policy's own override changes every schedule the policy uses.

Two overrides for the same person cannot overlap on the same schedule, on the same policy, or when both are global. The form, and **Skip until…** on a schedule's layers, say so beside the times as soon as they are picked, with **Edit that override** to change that one instead. One can end as the next one starts.

One that reaches less may overlap one that reaches more, and is used while both apply: a schedule's own override first, then, for a page from a policy, that policy's own, then a global one. The form says so. A page sent without a policy, from a workflow or from chat, follows no policy's overrides.

Overrides that overlapped before this rule are left as they are. Both are marked **Overlaps**, which says which one is used: one that names who covers over a skip, then the one that starts first, then the one added first. Either one can still be shortened, or ended with **End Now**: only a change that adds time is held to the rule.

## Other ways to add one

- From a schedule: on a schedule's **Layers** page, expand a layer and click **Skip until…** beside a person. It opens the same form for that schedule, with them away and the rotation covering. See [When someone is away](/docs/on-call/schedules#when-someone-is-away).
- From your upcoming shifts: **Get cover** on one of your shifts, under **User Settings → Profile & Calendar → Calendar Feed**, opens the form on the shift's schedule, with you away for its times, so all that is left is **Who covers?**. See [Upcoming shifts and cover](/docs/on-call/calendar-feeds#upcoming-shifts-and-cover).

When someone leaves the project, every override that names them and has not ended yet is deleted, on either side.

## Who can add overrides

**Project Owner**, **Project Admin**, **Project Member**, **On-Call Admin** and **On-Call Member** can add, edit and delete overrides; **Viewer** and **On-Call Viewer** can see them. In a custom role, the permissions are **Create On-Call Policy User Override**, **Edit On-Call Policy User Override**, **Delete On-Call Policy User Override** and **Read On-Call Policy User Override**. On the **Schedule Timeline**, only people who can read overrides see whose shift is being covered.

An override on a schedule or on a policy follows its scope. Give a team **On-Call Member** limited to what it owns, or to its label, and its members add, edit and delete overrides on those schedules and policies only. A global override applies to every policy, another team's included, so adding, editing or deleting one takes the override permission over the whole project. With a narrower one, **Add User Override**, **Edit**, **End Now** and **Delete** on **On-Call → Schedules → User Overrides** are locked and say why. A schedule's **Overrides** page, **Skip until…** on its layers, **Get cover** on your upcoming shifts and the mobile app's cover offer only what you may cover, the schedule or the policies that use it; where you may cover none of them, they are locked and say why. The same holds for the API: an override with neither `onCallDutyPolicyScheduleId` nor `onCallDutyPolicyId` is refused for a permission limited to labels or to what a team owns.

To let a team arrange cover among its own people only, give it **Manage On-Call Policy User Overrides for Own Team**, directly or through a custom role. Its members then add, edit and delete overrides only when the person who is away and the person who covers are each in one of their teams given this permission; their other teams do not count. **Who is away?** and **Who covers?** list only those teams' people and say why, and **Edit**, **End Now** and **Delete** are locked, saying why, on an override that names anyone else. **Skip until…** on a schedule's layers is locked beside anyone else, saying why, and the mobile app lists and locks the same way. To see the overrides, they still need **Read On-Call Policy User Override**, or a role that has it, such as **On-Call Viewer**. The API, Terraform and the mobile app are held to the same rule; an API key, which is in no team, reaches nobody with it. Someone who also holds **On-Call Member**, or another permission that reaches everyone, is not limited by it.

On OneUptime Cloud, user overrides need the **Growth** plan.

## API

User overrides are the `/api/on-call-duty-policy-user-override` resource:

| Field | What it holds |
| --- | --- |
| `overrideUserId` | The person who is away. Required. |
| `routeAlertsToUserId` | The person who covers. Leave it out to skip the person instead. |
| `startsAt`, `endsAt` | When the override starts and ends. Both are required, and the end comes after the start. |
| `onCallDutyPolicyScheduleId` | The schedule it applies to, whichever policies use it. Name a schedule or a policy, not both. |
| `onCallDutyPolicyId` | The policy it applies to. Leave out both the schedule and the policy for a global override. |

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-user-override \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "overrideUserId": "<away-user-id>",
      "routeAlertsToUserId": "<cover-user-id>",
      "startsAt": "2026-12-22T09:00:00Z",
      "endsAt": "2027-01-05T09:00:00Z"
    }
  }'
```

An override whose away person and cover are the same is refused, and so is one that ends before it starts, or that names both a schedule and a policy. So is one that overlaps another override for the same person on the same schedule, on the same policy, or when both are global: the refusal names the one it overlaps.

An override on a schedule has no `onCallDutyPolicyId`, as a global one has none. To list the global ones only, ask for those with neither an `onCallDutyPolicyId` nor an `onCallDutyPolicyScheduleId`.

To change an override, send `PUT /api/on-call-duty-policy-user-override/<override-id>` with the fields to change in `data`: `routeAlertsToUserId` (`null` to skip the person instead), `startsAt` and `endsAt`. `overrideUserId`, `onCallDutyPolicyScheduleId` and `onCallDutyPolicyId` cannot change. An override that has ended cannot be changed, nor can the start of one that has started, and a time that is changed cannot be moved into the past.

To end an override that is under way, send `POST /api/on-call-duty-policy-user-override/<override-id>/end-now`. It ends at the server's clock, and the answer gives its new `endsAt`. One that has not started yet, or has already ended, is refused.

## Troubleshooting

:::details The person on holiday was still paged
Check where the override applies. One for a schedule covers their shifts on that schedule only, and one on a policy's **User Overrides** page covers that policy only, so the others still page them: add it under **On-Call → Schedules → User Overrides** to cover them everywhere. Check its **Starts** and **Ends** too: times are shown in your time zone.
:::

:::details Covering someone on one schedule changed another
The override was on a policy, or global, and both change every schedule they reach. Delete it, or end it with **End Now**, and add one on the schedule's **Overrides** page, where **Applies to** starts on **This schedule**.
:::

:::details The person covering was not paged either
They are reached through their How to Reach Me and verified methods. Look them up on **On-Call → Readiness**, and check the policy's **Execution Logs** for the run.
:::

:::details I cannot add an override
Adding one takes one of the roles above, and on OneUptime Cloud the **Growth** plan. A global override takes the role over the whole project: if your team's role is limited to what it owns or to some labels, add the override on the schedule's **Overrides** page, or on the policy's own **User Overrides** page. **Skip until…**, **Get cover** and the mobile app then offer only the schedule and the policies you may cover, and are locked where you may cover none of them.
:::

:::details An override cannot be saved because it overlaps another
The person already has an override at some of those times: on the same schedule, on the same policy, or a global one when this one is global too. Click **Edit that override** under **Ends** to change that one instead, or pick times that do not overlap it.
:::

## Next steps

:::cards
- [On-Call Schedules](/docs/on-call/schedules): Rotations, layers, and skipping someone in a layer.
- [Schedule Timeline](/docs/on-call/schedule-timeline): See every covered shift across all schedules.
- [Calendar Feeds](/docs/on-call/calendar-feeds): Get cover for one of your own shifts.
:::
