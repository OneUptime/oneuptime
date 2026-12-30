# Network Sites (Health Rollup & Uptime)

A Network Site is a place: a region, a market, a franchisee, a distribution centre, one store. Sites nest inside each other, network devices and monitors are put at them, and OneUptime rolls their health up the tree, so one status on a Region answers "is anything wrong out there?".

Find them under **Network → Sites**, and on a map under **Network → Map**. This page pins down how a site's status is worked out from what is beneath it, what its uptime means, and how scheduled maintenance changes both.

:::cards
- [Add a site](#adding-a-site): Three steps, or a CSV file for a whole estate.
- [Put monitors at a site](#monitors-at-a-site): A store's server and tills count too, not only its network.
- [Set monitoring defaults](#monitoring-defaults): A probe and credentials for every device in a site.
- [Choose how health rolls up](#how-parent-health-is-calculated): Worst status for a store, a share for a region.
- [Read uptime](#uptime): What the percentages count, day by day.
:::

## How it works

```mermaid title="Health rolls up the site tree"
flowchart BT
    Devices1["Store 1<br/>devices and<br/>monitors"]
    Devices2["Store 2<br/>devices and<br/>monitors"]
    Devices3["Store 3<br/>devices and<br/>monitors"]
    Store1["Store 1<br/>worst status"]
    Store2["Store 2<br/>worst status"]
    Store3["Store 3<br/>worst status"]
    MarketA["Market A<br/>share<br/>down"]
    MarketB["Market B<br/>share<br/>down"]
    Region["Region<br/>share<br/>down"]
    Devices1 --> Store1
    Devices2 --> Store2
    Devices3 --> Store3
    Store1 --> MarketA
    Store2 --> MarketA
    Store3 --> MarketB
    MarketA --> Region
    MarketB --> Region
```

Each site's status comes from every device and monitor in its subtree, judged by the site's own [rollup policy](#how-parent-health-is-calculated). A site's uptime comes from its own status timeline, and a [maintenance window](#scheduled-maintenance-for-network-sites) on a site takes what is at it out of the vote above it.

## The Hierarchy

Sites form a tree. Each site has a **Site Type** and an optional parent site. Site types are the project's own list, under **Network → Settings → Site Types**, and a new project starts with Account Type, Region, Franchisee, Market and Unit, in that order from the top, plus Data Center and Other. Types form a hierarchy of their own (**Parent Site Type**), which decides which sites can be a site's parent. A type marked **Is Unit Level** is the leaf tier of your estate, the individual store or branch: its sites hold devices and monitors, not other sites.

A site's type, name, description, parent and location are edited in one place: the **Site Settings** card on the site's **Settings** page. The site's Overview shows them with an **Edit in Settings** link, and the **Sites** list adds sites but does not edit them.

Sites that hold nothing go in one step: **Delete Empty Sites**, in the menu at the top of the **Sites** list, lists every site with no devices or monitors (archived ones too), no sites under it, and no endpoint, link, rule or maintenance event that uses it. It names the first ten, and deletes exactly the sites it listed once you confirm: a site that gets a device or a monitor in the meantime is kept. It is for whoever may delete sites.

The **Hierarchy** card at the top of the **Sites** page draws the tree. It stays folded until you press **Show Hierarchy**, and stays shown the next time if you leave it shown. It lists the sites at the top level first, fifty at a time, and a site's children once you open it. **Search sites by name** finds a site anywhere in the tree and opens the sites above it, and **Hide sites with no devices or monitors** leaves out every site with neither in it or below it.

A device or a monitor is at one site at a time. A site's subtree is the site itself plus every site beneath it, and the subtree's devices and monitors are what its health rolls up from, so a Region with nothing of its own still has a status, because the units under it do.

> [!NOTE]
> A rollup is worked out again when the status of a device or a monitor changes, when one of them moves to another site, when a site moves in the tree, and by a sweep every five minutes that catches the cases where only the passing of time changed the answer.

## Adding a Site

:::steps
### Start a new site
Go to **Network → Sites** and click **Add Site**.

### Say what the site is
On the **Site Details** step, pick the **Site Type** (what kind of place this is: a region, a store, a data center) and type a **Name**. The **Site Code**, the description, the street address, and the latitude and longitude that pin the site on the map are folded under **More fields**: fill them in now or later. A site code is a short code such as a store or unit number (`1216`); [naming rules](/docs/monitor/network-device-monitor#naming-devices-by-your-naming-convention) put it in device names with `{site.code}`.

### Place it in the tree
On the **Hierarchy** step, pick the **Parent Site** if the site sits under another one. Leave it empty to keep the site at the top level.

### Set its defaults
On the **Monitoring Defaults** step, pick the [default probe and credential profile](#monitoring-defaults) for devices added to the site, and click **Add Site**.
:::

On a site's own **Child Sites** page, **Add Child Site** asks only the type and the name, on one page with the location folded, and places the new site under that one.

### Import sites from a CSV file

To bring in a whole estate at once, open the menu at the top of the **Sites** list and click **Import from CSV**. The file needs a header row; the columns can come in any order and their names are not case-sensitive:

```csv title="sites.csv"
name,siteType,parentName,address,latitude,longitude
North,Region,,,,
Leeds,Market,North,,,
Store 0660,Unit,Leeds,"1 High Street, Leeds",53.7997,-1.5492
```

- `name` and `siteType` are required. `siteType` must be one of the project's site types.
- `parentName` names the parent site, which can be in the same file: rows with no parent, or with a parent that already exists, go in first, then their children. Leave it empty for a top-level site.
- A row whose parent cannot be found is skipped, and the results list it. **Preview Import** shows what the file will create before anything is written.

## Changing Many Sites at Once

An import of a Meraki organization adds a site for each of its networks, all at the top level. You do not open each of them: select them on the **Sites** list, by ticking rows or selecting every site the filters match, and open **Bulk Actions**.

| Action | What it does |
| --- | --- |
| **Set Parent Site** / **Clear Parent Site** | Moves every selected site under the site you pick, with every site below it, where it counts towards that site's health. **Clear Parent Site** moves them to the top level. A site needs a type to sit under another, and a site a Meraki import adds has none: when some of the selected sites have no type, the dialog asks for the type they take, and the others keep theirs. |
| **Set Default Probe** / **Clear Default Probe** | Sets the [default probe](#monitoring-defaults) of every selected site, for the devices added to it later. The devices already in it keep their probes. |
| **Add Labels** / **Remove Labels** | Labels group sites so you can filter and select them together. They do not decide who can see a site. |
| **Add Owner** / **Remove Owner** | A site's owners own the alert it raises when it is unhealthy. A site's own **Owners** page lists them. |

Each action is one dialog and one save for the whole selection, and every site goes through the same checks as an edit on its own Settings page. When an action finishes, it lists how many sites changed, which failed and why (a site cannot go under itself or a site below it, nor under a site of a type that holds devices only), and which it did not change and why: a site already under that parent, or the site picked as the parent.

## Monitors at a Site

A store is more than its network. The server under its counter, its tills and its website each have a monitor: put those at the site and their status counts beside its devices, so a store whose router answers while its server is down no longer shows green.

| Where | What you do |
| --- | --- |
| The site's **Monitors** page | **Add Monitors** puts monitors you already have at the site, **Create Monitor** makes a new one there, and **Remove from Site** takes one off it. |
| The monitor | Pick its **Network Site** under **More fields** when you create it, or later on the **Monitor Details** card of its Overview. |
| The **Monitors** list | Select monitors, then choose **Set Network Site** or **Clear Network Site** under **Bulk Actions**. The **Network Site** filter shows the monitors of the sites you pick. |

A monitor of any type can be at a site, at one site at a time. A monitor that only says whether a network device answers is not counted beside that device, so one outage is one vote: see [What gets a vote](#what-gets-a-vote).

The site's Overview counts its monitors in a tile beside its devices. Press how many are offline to see which, and what set their status. The map's tooltip says the same in a line, such as "2 devices · 1 offline of 4 monitors". Whoever may not read monitors sees the site's status without them.

The metrics a monitor writes carry its site as `siteId`, `siteName` and `siteCode`, as [a device's do](/docs/monitor/network-device-monitor#charting-devices-by-site), so one chart can hold both.

> [!NOTE]
> **Network Site** is offered in projects that use Network: those with a site or a network device.

## The Map

**Network → Map** shows your sites on a map, framed to wherever they are; click a site to drill in. A site with sites under it shows them, on the map and as a graph of the links between them. A site with no sites under it but devices of its own, or a site whose type is unit-level, opens those devices' live topology.

The color of a marker says how the sites behind it are:

| Color | A site, or several near each other | A group, such as a region |
| --- | --- | --- |
| Green | Every site that has a status is operational. | Every unit that has a status is operational. |
| Amber | At least one is degraded, none is offline. | Some units are offline or degraded, but fewer than half are offline. |
| Red | At least one is offline. | At least half of the units that have a status are offline. |
| Gray | None has a status yet. | No unit has a status yet. |

A site or unit with no status yet has not been checked, which is no sign of trouble: it never changes the color of a marker that stands for others too, and the marker's tooltip says how many there are. The [Network Map widget](/docs/dashboards/widgets#network-map) of a dashboard colors its markers the same way, each one standing for the sites near each other.

A project with no sites yet still has a map: the Map shows its devices' topology instead, and grouping devices into sites puts them on the map by location.

## Monitoring Defaults

A site is also where you say, once, how the devices in it are monitored. **Edit Settings** on the **Site Settings** card has a **Monitoring Defaults** step with two fields:

| Setting | Effect |
| --- | --- |
| **Default Probe** | The probe that pings devices in this site, and walks them over SNMP when they have credentials. A device created in the site with no probe of its own takes it, and so does a device moved in without one. |
| **Default SNMP Credential Profile** | The [credential profile](/docs/monitor/network-device-monitor#snmp-credentials-and-credential-profiles) devices in this site are walked with when neither the device nor its own profile has credentials. |

Set both on a site and a new device there can be added by its address alone: it is pinged from its first poll and walked from its first poll.

The two behave differently, on purpose:

- The probe is copied onto the device when the device is created in, or moved into, the site. Changing a site's default probe later does not move devices that already have one: which probe can reach a device is a fact about the network, not a preference to rewrite in bulk from a site form.
- The credential profile is read live, on every poll. Set one on a site and every device in it without credentials starts being walked on its next poll, with no per-device edit; clear it and they go back to being pinged only.

They also reach different distances down the tree:

- The probe reaches through the whole tree. A device landing in a site with no default probe takes the nearest ancestor's, so one probe set on a Region covers every Market and Unit beneath it, and a Market that names its own overrides it for its subtree.
- The credential profile is read from the device's own site only. A device in a Unit does not pick up a profile set on its Region, so set it on the sites the devices actually attach to.

## How Parent Health Is Calculated

Each site picks one of two rollup policies, on the **Health Rollup** card of its **Settings** page (**Rollup Policy**).

### Worst status (default)

The worst status any device or monitor in the subtree reports becomes the site's status. How bad a status is comes from its priority as a monitor status: a new project's statuses are Operational (1), Degraded (2) and Offline (3), and higher is worse. One offline device or monitor makes the site offline, however many healthy ones sit beside it.

This is the right answer for a Unit. Four switches and a firewall in one building are not independent: one of them dark is a problem at that address, and averaging it away hides a real outage.

It is usually the wrong answer for a Region above four hundred stores. One dark switch in store 12,000 paints the whole region Offline: true in the narrowest sense, and useless in every practical one, because the region is then red whenever any store anywhere has a problem, and stops telling you anything.

### Percentage down

The site's status is decided by the share of the subtree's reporting devices and monitors, counted together, that are not in an operational status:

| Share down | Site status |
| --- | --- |
| 0% | Operational |
| Above 0%, below the threshold | Degraded: the project's status that is neither operational nor offline, or Offline when the project has none |
| At or above the threshold | Offline |

The threshold is set per site, as **Offline Threshold (%)**, and is 50 by default.

Nothing down is Operational however low the threshold is set: a threshold of 0 means "anything down makes this offline", not "a healthy region is offline".

### What gets a vote

Both policies agree here, and it matters more than it sounds:

- Archived devices never vote. They are decommissioned: they keep their site but are left out.
- Devices that have never reported anything never vote. A device waiting for its first poll is no evidence of an outage, so it is left out of both sides of the share, and a region half-way through onboarding is scored on the half that has answered.
- A device that nobody polls, because its polling is turned off or it has no probe, does not vote either: what its last poll saw says nothing about now. It votes again after its first poll once something polls it again.
- A probe-polled device, the normal kind, votes with the outcome of its last poll: reachable by ping or SNMP, not how long ago it last succeeded. A device that answers ping while its SNMP walk fails is reachable and votes that way; the site says it is up, and the device's row says **SNMP failing** so somebody fixes the credentials.
- A monitor-backed device, one switched to the bound-monitor override on its Settings page, votes with the status of the monitor bound to it, because nothing polls it. With nothing bound it has never reported, so it does not vote at all.
- A monitor-backed device whose monitor is not checked, because its monitoring is turned off or it is archived, does not vote either: the status that monitor holds is only what its last check saw. The device reads **Pending**, with **Monitoring off** or **Monitor archived** beside it, until the monitor is turned back on or unarchived.
- A monitor at the site votes with its own status. One that is archived, or whose monitoring is turned off, does not vote: its status is only what its last check saw.
- A monitor that only says whether a network device answers does not vote where that device counts, so one outage is one vote. That is the monitor bound to a device, a Network Device monitor that watches it, and a Ping or IP monitor added or made for it. A monitor of a port or a website on the same device votes for itself: it can be down while the device answers.
- A monitor that a maintenance event in progress covers does not vote until the event ends.

A Network Device monitor on a probe-polled device does not change how the device votes. A monitor with an "interface down, so Offline" criteria would stamp Offline on a switch that answers every ping, and one dark port would turn a whole site red while every device row beneath it reads Up: the site would disagree with the list it sums up. For a polled device, the poll is the source of its health; the monitor is there to raise incidents.

### Choosing a policy

A reasonable start for a franchise estate:

| Tier | Policy | Why |
| --- | --- | --- |
| Unit or store | Worst status | One device or monitor down is one site in trouble. |
| Market | Percentage, threshold about 50% | A market with half its stores down is down. |
| Region | Percentage, threshold 25% to 50% | A single-store failure turns the region Degraded, not Offline, and it turns Offline when something systemic happens. |

The policy is set per site, so you can give the Region rows the percentage policy and leave everything beneath them on the default.

## Uptime

Every site has a status timeline: one row per change of its rolled-up status, opened when the status changes and closed when it changes again. Uptime is worked out from it:

- Time in a status not marked operational is downtime.
- Overlapping rows are merged, so no second counts twice.
- Time not covered by any row counts as up. The timeline gains rows only once a rollup has run, and no evidence is not an outage.
- A row still open runs to the end of the window measured.

Degraded is not operational, so it counts as down too. Under either policy, then, a site's uptime is the share of time when nothing that reports beneath it was down: the policy changes the status a partial outage shows, Degraded or Offline, not whether it counts.

A site with no timeline rows at all shows `—` rather than 100%: a site nothing has ever rolled up is unmonitored, not perfect.

### Daily uptime

Beside the 30-day figure, every site's Overview shows **Uptime (24h)**, and its **Status Timeline** page shows the last 24 hours, 7, 30 and 90 days, and a bar per day for the last 30.

A 30-day average cannot show a bad day. A full day of outage in a 30-day window costs 3.3 points, so a site that was dark for a whole Tuesday still reports 96.7% for the month, a number that reads like rounding. The daily bars put the same data where one bad day is one bad bar.

Days are rolling 24-hour slices ending now, not calendar days: the devices, the viewer and the server can each be in a different time zone, and there is no one "day" they would agree on.

### Parent uptime is not an average of child uptime

A parent's uptime comes from the parent's own timeline, which its rollup policy produced, not from the average of its children's percentages.

An average over children weighs a store with two devices the same as a distribution centre with two hundred. A parent's own timeline instead gives a reading you can state in one sentence: the share of time nothing at all in the region was down. It is strict on purpose, so on a large region read it with the daily bars, and with the status, which says whether a partial outage was Degraded or Offline.

## Scheduled Maintenance for Network Sites

Attach sites to a maintenance event under **Other Affected Resources**, on the event's **Resources Affected** step, as you would a host. A site's own **Scheduled Maintenance** page lists the events attached to it, and its **Create Maintenance Event** opens the form with the site already picked.

A window on a parent covers everything beneath it: a window on a Region covers every Market and Unit in it, including sites created after the window was scheduled, so a regional carrier cutover does not have to list four hundred stores.

Coverage reaches down only. A window on one Unit does not put its Region under maintenance: the region is still expected to be up, and a real failure in another unit during the same hours still counts against it.

### What a maintenance window changes

| During the window | What happens |
| --- | --- |
| The site's live status | Unchanged. A unit that is off for planned work still reads Offline on the map and in the tree, with an "In maintenance" badge beside it: whoever looks at it needs to know it is off. |
| The site's uptime | The window is taken out of both the downtime and the period measured. Two hours of maintenance make the day 22 hours long, and nothing inside those two hours counts either way. |
| Its ancestors' health rollup | The maintained subtree's devices and monitors stop voting, so the region does not turn red for a cutover that was on the calendar. |
| Its ancestors' uptime | Unaffected, with nothing to correct, because the planned outage never reached their timelines. |

That last row is why ancestors are handled by holding back votes rather than by taking the window out of their uptime: taking it out of the region's period would also erase a real failure elsewhere in the region during the same hours.

Uptime is corrected with the event's declared start and end time, not with when a worker moved it between states, so the number can be checked by hand against the calendar. A day that falls entirely inside a window is drawn as maintenance in the daily bars rather than as a perfect day, and adds nothing to the average.

### Interaction with monitors

Attaching a monitor to the same event still does what it always does: active monitoring of that monitor pauses for the window, and it does not vote at its site until the event ends. The two are independent: attach the site to keep it out of the rollup and its uptime, and attach the monitors to stop them alerting. A window on the site alone does not pause the monitors at it.

## Alerting on a Site

The **Alerting** card on a site's **Settings** page has **Alert When Unhealthy**: an alert opens when the site's rollup moves to a status that is not operational, and resolves itself when the site recovers. **Alert Severity** sets its severity; left empty, it is the project's most severe. The site's owners, on its **Owners** page, own the alert.

It alerts on the change only: turning it on for a site that is already unhealthy arms the next change rather than alerting about the past. Degraded is not operational, so a site on the percentage policy alerts as soon as one of its reporting devices or monitors is down, as a site on the worst-status policy does; the alert stays open, with no second one, while the site moves between Degraded and Offline, and its title names the status the site reached first.

When nothing at a site reports a status any more, because the polling of its devices is turned off, they have no probe, the monitors at the site or behind its devices have their monitoring turned off, are archived or were deleted, or everything was moved to other sites, the site goes back to no status rather than keeping its last one, and its open alert resolves with that as its root cause. A device or monitor that reports a problem again opens a new alert. Deleting a site resolves its open alert too.

## Troubleshooting

:::details A region is always red
The site is on the worst-status policy, so one offline device or monitor anywhere beneath it makes it offline. Switch the region to **Percentage down** on its **Health Rollup** card, with a threshold that matches how much of the region has to be down before you call it down.
:::

:::details A site shows — instead of an uptime
No rollup has ever run for the site, so it has no timeline rows: it is unmonitored, not perfect. Add devices or monitors to the site, or to the sites beneath it, and the next rollup starts its timeline.
:::

:::details A device does not count towards its site
Archived devices, and devices that have not reported yet, never vote. A monitor-backed device with no monitor bound has never reported either. Check the device's status: a **Pending** device starts voting after its first poll. One with **Monitoring off** or **Monitor archived** beside it votes again once its monitor is turned back on or unarchived. One with **Polling off** or **No probe** beside it votes again after its first poll once its polling is turned back on or it has a probe.
:::

:::details A monitor does not count towards its site
An archived monitor, one whose monitoring is turned off and one that a maintenance event in progress covers do not vote. Neither does a monitor that only says whether a network device answers, where that device counts itself: [What gets a vote](#what-gets-a-vote) says which those are.
:::

:::details A site has no status any more
Nothing at the site reports a status: its devices have their polling turned off or no probe, the monitors at it or behind its devices have their monitoring turned off, are archived or were deleted, or everything was moved to other sites, so the site's last status was cleared and its alert resolved. Turn polling back on for those devices, give them a probe, or turn monitoring back on for those monitors or unarchive them, and the site's status is worked out again.
:::

:::details A site's alert did not fire
**Alert When Unhealthy** fires on a change from an operational status to any other, so a site that was already unhealthy when you turned it on alerts on its next change, after it recovers. Check too that what is at it votes: archived devices and monitors, devices waiting for their first poll, devices that nobody polls and monitors with their monitoring turned off never do, and nothing at a site under maintenance votes in the rollups above it.
:::

## Next steps

:::cards
- [Network Device Monitor](/docs/monitor/network-device-monitor): Add, poll and alert on the devices that attach to these sites.
- [Chart devices by site](/docs/monitor/network-device-monitor#charting-devices-by-site): Compare latency, packet loss or port traffic across your sites.
- [Network Traffic](/docs/monitor/network-traffic): See a site's traffic from its devices' flow records.
- [Inventory](/docs/inventory/overview): Network devices beside every other asset you have.
:::
