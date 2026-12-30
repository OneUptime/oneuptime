# Network Device Monitor

Monitor switches, routers, firewalls, access points, PDUs, cameras and printers: anything with an address on your network, whether or not it speaks SNMP.

Add a device with its address and a probe, and the probe pings it on a schedule: the device gets an up or down status, a place on the network map and a vote in its site's health. Give it SNMP credentials and the same probe also walks it: interfaces and the optics in them, hardware inventory, LLDP and CDP neighbours, and health OIDs. Add a monitor, or an alert policy for a whole fleet, and its polls and traps raise incidents and alerts.

:::cards
- [Add a device](#adding-a-network-device): Its address and a probe, on one page.
- [Discover a network](#discovering-devices-with-a-network-scan): Sweep an address range and import what answers.
- [Read devices over SNMP](#snmp-credentials-and-credential-profiles): Interfaces, optics, inventory and health.
- [Get alerted](#alerting): A monitor for one device, a policy for a fleet.
- [See the map](#network-topology): Neighbours drawn live, exported as a PDF.
- [Fix a problem](#troubleshooting): Pending devices, failing walks, missing traps.
:::

## How it works

```mermaid title="How a network device is watched"
flowchart TB
    Probe["Probe on the<br/>device's network"]
    Device["Network device"]
    Data["Status, metrics,<br/>interfaces, map"]
    Monitor["Network Device<br/>monitor"]
    Policy["Alert policy"]
    Incident["Incident or alert"]
    Probe -->|"Ping,<br/>every poll"| Device
    Probe -->|"SNMP walk,<br/>with credentials"| Device
    Device -->|"SNMP<br/>traps"| Probe
    Device --> Data
    Data --> Monitor
    Policy --->|"Provisions"| Monitor
    Monitor -->|"Criteria met"| Incident
```

The device and the monitor do different jobs:

| Part | What it does | When you need it |
| --- | --- | --- |
| The device | Its probe polls it on the device's own schedule. Every poll records reachability, ping round-trip time and packet loss; a poll with SNMP credentials also reads the device's identity, interfaces, neighbours and health OIDs. | Always: the device is what you add. |
| A monitor | Evaluates criteria against every poll result and every trap from the device, and opens incidents and alerts. | Only for incidents and alerts. Status, inventory, charts and the map need no monitor. |

## Before you begin

- **A probe that can reach the device.** The probe pings and walks the device from its own network, so a device at a private address needs a [custom probe](/docs/probe/custom-probe) inside that network: a probe on the public internet cannot reach it.
- **SNMP, for more than ping.** Optional. A v1 or v2c community string, or an SNMPv3 user, set on the device, with UDP 161 open from the probe. Without it the device is pinged only.
- **Traps, syslog and flows.** Optional. The probe takes SNMP traps on UDP 162, syslog on UDP and TCP 5140, and flow records on UDP 2055, 4739 and 6343, so open those from your devices to the probe.

## The Network Overview

**Network → Overview** is where the Network area opens, and it starts with the answer: one sentence that says whether your network is healthy and, when it is not, what is wrong, worst news first.

| What it says | When |
| --- | --- |
| **3 devices are down** | A device's probe or monitor cannot reach it. |
| **2 sites need attention** | Every device answers, but a site's health is not operational. |
| **5 interfaces are down** | Every device answers, but ports are dark. |
| **2 devices are not reporting their details** | They answer ping, but their SNMP walk is failing, so their interfaces and health are not refreshed: usually credentials. |
| **Waiting for the first check** | Devices were added and their probe has not checked them yet. |
| **All 40 devices are up** | Every device answers. Devices still waiting for their first check are counted on a line of their own. |

Under it, one line says whether anything raises an incident when a device goes down: how many [alert policies](#alert-policies) are on, or a **Set up alerts** link when none is. The **Add Device** and **Discover Devices** buttons beside it open those forms, and the tiles and lists below carry the detail: devices and sites needing attention, the fleet by vendor, and recent scans.

Before anything is added, the Overview walks you through three steps instead. **Put a probe on your network**: a probe pings and walks your devices from inside their network, so **Add a probe** names one, shows the command that runs it and watches it connect. **Bring your devices in**: **Discover devices** scans an address range so you can pick what to add, best for a whole network or a new site, and **Add one device** adds one by its IP address or hostname. **Get told when a device goes down**: **Set up alerts** opens the [alert policies](#alert-policies), where the recommended policy is one click. On OneUptime Cloud, [adding a probe](/docs/probe/custom-probe) needs the Growth plan: below it, the step says so and links to your billing settings instead, and OneUptime's own probes on the internet can still check devices with a public address.

The Network menu keeps what you open every day in view: **Overview**, **Devices**, **Sites**, **Map**, **Traffic**, **Events** and **Discovery**. The rest is folded into sections, and a section opens by itself on any of its pages:

| Section | Pages |
| --- | --- |
| **Topology** | **Device Topology**, **Discovered Devices**, **Latency Matrix**, **Site Links**, **Device Links** |
| **Rules** | **Auto Import Rules**, **Site Assignment Rules**, **Naming Rules**, **Owner Rules**, **Label Rules**, **Link Rules**, **Audit Logs** |
| **Settings** | **Alert Policies**, **SNMP Credentials**, **Device Roles**, **Site Types**, **Address Names**, **OID Collection Templates** |
| **Advanced** | **SNMP Walk**, **Archived Devices** |

## Adding a Network Device

:::steps
### Open the Devices list
Go to **Network → Devices** and click **Add Device**. **Add Device** on the Network **Overview** opens the same form.

### Type the device's address
In **Hostname**, type its IP address or hostname. Leave **Name** empty to name the device after its hostname.

### Check the site and the probe
Pick the **Site** the device is in, if you use sites. **Probe** fills itself in with the site's default probe, or with the project's only custom probe; make sure it is one that can reach the device.

### Add the device
Click **Add Device**. Within a couple of minutes the probe pings the device and its status turns **Up** or **Down**. With SNMP credentials, its Overview also fills in with the device's identity, interfaces and health after the first successful walk.
:::

The form is one page — the hostname, a name, the site and the probe — with **SNMP** and **More fields** folded underneath. It asks nothing about how the device is monitored: every device you add is polled by its probe, and the [bound-monitor override](#the-bound-monitor-override) is on the device's **Settings** page for the few devices that need it.

A device's details — its name, description, role, site, labels and addresses — are edited afterwards in one place: the **Device Settings** card on its **Settings** page. The **Device Details** card on its Overview shows them, with an **Edit in Settings** link.

### The device

| Field | Description | Required |
| --- | --- | --- |
| Hostname | The IP address or hostname the probe pings, and walks over SNMP once the device has credentials. | Yes |
| Name | A friendly name, such as core-switch-01. Leave it empty and the device is named after its hostname. The API does the same: a device created with no name is named after its hostname. | No |
| Site | The [Network Site](/docs/monitor/network-sites) the device is in. The site's health rolls up from its devices and monitors, and a site with a default probe fills in the probe below. | No |
| Probe | The probe that pings this device, walks it over SNMP when it has credentials, and receives its traps, syslog and [flow records](/docs/monitor/network-traffic). It must reach the device directly: a probe on the public internet cannot reach a private address. | Yes |

**Probe** fills itself in where it can: a project with exactly one custom probe starts on that one, and picking a site replaces it with the [site's default probe](/docs/monitor/network-sites#monitoring-defaults). It never overwrites a probe you picked yourself. Set a default probe on your sites and a device can be added by its address alone. With no probe of its own, a project is told so under the field: **Add a probe** beside it opens the Overview's dialog in a new tab, so the form stays as you left it, and the project's own probes come first in the list, under **Your probes**.

### More fields (folded)

| Field | Description | Required |
| --- | --- | --- |
| Description | Free text. | No |
| Device Role | Core switch, access switch, firewall and so on. It sets the device's tier on the map, the shape and icon the map draws it with, and scopes alert policies. | No |
| MAC Address | The device's own MAC. The map uses it to put a device that speaks neither LLDP nor CDP on the switch port that learned it; see [Ping-only devices and their switch port](#ping-only-devices-and-their-switch-port). Usually learned for you from a router's ARP table. | No |
| Also create a Ping monitor for incidents | The probe already pings the device and gives it a status; a Ping monitor is what turns failed pings into an incident. Tick it and one is created on the hostname and bound to the device when you save. It counts towards your plan, and its incidents stay off until you turn them on from the monitor's page. | No |

Ticking the Ping monitor box shows **Ping from probes**, the monitor's own probes. They have to reach the device's network; leave the field empty to use the project's default probes. To alert on many devices at once, use [alert policies](#alert-policies) instead.

### SNMP (folded, optional)

Leave it folded and the device is pinged only: the folded section says so in one sentence. The device still gets a status from its first poll and still sits in its site and on the map, but has no interfaces, inventory or health OIDs until it has credentials. Open the section to type a community string or a v3 user, or to pick a saved credential profile.

:::tabs
@tab SNMP v1 / v2c
| Field | Description | Required |
| --- | --- | --- |
| SNMP Version | V1, V2c or V3. | Yes, starts on V2c |
| SNMP Community String | The v1 or v2c community string, such as `public`. | No: empty means ping only |
| SNMP Port | The UDP port the agent listens on. Left at 161, the port of the credential profile the device uses applies. | No, 161 by default |
| SNMP Credential Profile | A saved credential set to use instead of typing credentials here. | No |
@tab SNMPv3
| Field | Description | Required |
| --- | --- | --- |
| SNMP v3 Security Level | No Auth, No Priv; Auth, No Priv; or Auth, Priv. | Yes |
| SNMP v3 Username | The security name (user) configured on the device. | Yes: empty means ping only |
| SNMP v3 Authentication Protocol | MD5, SHA, SHA-256 or SHA-512. | With authentication |
| SNMP v3 Authentication Key | The authentication passphrase. | With authentication |
| SNMP v3 Privacy Protocol | DES, AES or AES-256. | With privacy |
| SNMP v3 Privacy Key | The privacy (encryption) passphrase. | With privacy |
| SNMP v3 Context | Only for an agent that answers several devices at one address, each in its own context: a Brocade logical switch's `VF:128`. | No |
:::

Credentials typed on the device win over a credential profile picked beside them, and the device's site can carry a default profile as well. Credentials on a profile are encrypted at rest. Credentials typed onto a device are encrypted at rest too, and guarded by the same read permissions.

## Changing Many Devices at Once

A discovery scan of a customer's network brings in dozens of devices that belong in one site, share one role and come from one vendor. You do not open each of them: select them on the **Devices** list, by ticking rows or selecting every device the filters match, and open **Bulk Actions**.

| Action | What it does |
| --- | --- |
| **Set Site** / **Clear Site** | Moves every selected device into the site you pick, where it counts towards the site's health; a device without a probe of its own picks up the site's default probe. **Clear Site** takes them out of their sites. A device that a site assignment rule matches goes back to the rule's site on its next poll, so for devices discovery keeps finding, add a rule under **Network → Rules → Site Assignment Rules** instead; the **Set Site** dialog links to it. |
| **Set Device Role** / **Clear Device Role** | Gives every selected device one role, such as the twenty switches that are all "Access Switch". Roles are the project's own, under **Network → Settings → Device Roles**, which the dialog links to. **Clear Device Role** works each device's role out from its SNMP identity again. |
| **Create Monitors** | Gives every selected device a monitor from the template you pick, as an import does: a Network Device template's monitor reads the device's polls, and a Ping, IP, Port or NTP template's monitor checks the device's own address. A device that already has a monitor from that template, or one of the same kind checking the same thing, keeps it and gets no second one. |
| **Apply Vendor Template** | Adds a [vendor template](#vendor-health-templates)'s health OIDs and SNMP tables to every selected device. **Match each device's vendor**, the dialog's first choice, picks each device's own template from what its SNMP walk reports, so a mixed selection gets the right one everywhere; or pick one template for all of them. |

Each action is one dialog and one save for the whole selection, and every device goes through the same checks as an edit on its own Settings page: permissions, the label and owner scope of your role, and the limits on what a device may collect.

**Apply Vendor Template** shows what it will do before it does anything: how many devices get which template, and how many it leaves alone and why. It adds to what each device already collects and removes nothing, and a device that already has everything in the template is not written again. It leaves alone a monitor-backed device (nothing polls it), a device linked to an [OID Collection Template](#oid-collection-templates) (the template decides what it collects, so add the vendor's OIDs there), and, when matching, a device not walked over SNMP yet or whose vendor has no template.

**Create Monitors** runs on the server, up to 5,000 devices at a time, and closing its dialog does not stop it. The dialog counts the monitors as each is created, found there already, or fails, and **Stop** stops the run after the device being given its monitor. **Retry** tries again only the devices that failed, and running it again on the same devices creates nothing twice. A device that takes its status from a monitor bound to it gets no Network Device monitor, because nothing polls it. Each monitor counts towards your plan: a plan with no room left refuses to start, and when it fills up partway, the devices left are listed as given no monitor, with the reason, to try again once there is room.

When an action finishes, it lists how many devices changed, which failed and why — a device your role may not edit, a list over its limit — and which it did not change and why: a device already in that site or role, or one the vendor template leaves alone.

The other bulk actions are covered where they belong: **Set OID Collection Template** under [OID Collection Templates](#oid-collection-templates), **SNMP Walk** under [Walking Many Devices at Once](#walking-many-devices-at-once), **Set SNMP Credential Profile**, **Switch to Probe Polling** and **Create Ping Monitors** under [In bulk](#in-bulk), and **Shorten Names to Hostname** under [How discovered devices are named](#how-discovered-devices-are-named).

## What a Poll Actually Does

Every poll of a probe-polled device is a ping. When the device has usable SNMP credentials, the probe also runs a full SNMP walk. The two run side by side and the walk never waits for the ping, so SNMP gear behind an ACL that drops ICMP still reports **Up**.

The probe pings the IPv4 devices whose polls start together from one `fping` process, with the two echoes a second apart that `ping` would send each. A device that answers neither is pinged again with the operating system's `ping`, which reports why. Devices named by a host name or an IPv6 address, and every device on a probe without `fping`, are pinged with `ping`, which costs the probe more CPU.

A probe that cannot send pings connects to TCP port `80` of the device instead. A device that accepts or refuses the connection is **Up**, and one that answered there before and has fallen silent is **Down**. The silence of a device that never answered there says nothing, as nobody pinged it: with SNMP credentials the walk alone decides, and without them the device keeps the status it had, its monitors are not judged, and after 15 minutes their owners are told. Round-trip time and packet loss are not measured without pings. See [What a probe needs to ping](/docs/probe/custom-probe#what-a-probe-needs-to-ping).

| Result | Ping-only device | Device with SNMP credentials |
| --- | --- | --- |
| Status (Up or Down) | From the ping | From the ping or the walk: either answering is enough |
| Ping round-trip time and packet loss | Recorded as device metrics | Recorded as device metrics |
| SNMP response time | — | The walk's time, never the ping's |
| Interfaces, neighbours, endpoints | — | From a successful walk |
| System identity, vendor, model, serial | — | From a successful walk |
| Health OIDs and SNMP tables | — | From a successful walk |

Usable credentials are a v1 or v2c set with a community string, or a v3 set with a username, found through the [credential chain](#snmp-credentials-and-credential-profiles). An empty set is skipped, so a device is never walked with a guessed default community.

Packet loss reuses the [Ping monitor](/docs/monitor/ping-monitor)'s series, so it reads the same across the product. Round-trip time has a series of its own, `oneuptime.monitor.ping.round.trip.time`, because on a network device the plain response time is the SNMP walk's. The device's **Metrics** page charts interface utilization and health OIDs; the round-trip time of the last hour is drawn in the device's drawer on the map.

### Charting devices by site

Every metric of a device, also of its ports, its OIDs and its SNMP tables, carries these attributes:

| Attribute | What it names |
| --- | --- |
| `networkDeviceId`, `deviceName` | The device |
| `probeId` | The probe that polled it |
| `siteId`, `siteName` | The [site](/docs/monitor/network-sites) the device is at |
| `siteCode` | The code of that site, when it has one |

So one chart can compare your sites, and a site you add later joins it by itself. Choose `siteName` under **Group by** in the [Metrics explorer](/docs/telemetry/metrics-explorer) or in a dashboard's chart, or write it in [PromQL](/docs/telemetry/promql):

```text title="PromQL"
# Average round-trip time of each site's devices
avg by (siteName) (oneuptime_monitor_ping_round_trip_time)
```

A device you move counts at its new site from its next poll on, and a site you rename goes on as a new line under its new name. `siteId` stays the same, so filter by it where a name may change. A device at no site has none of the three.

### "SNMP failing" is not "Down"

A device that answers ping but whose walk fails is **Up**, tagged **SNMP failing**, and both halves matter:

- It is Up because something answers at that address. Painting it red would put a device that is running fine into your incident count.
- It is SNMP failing because its interfaces, inventory and health OIDs have stopped refreshing, almost always because of credentials, a disabled SNMP agent or an ACL. Nothing else on the page would tell you that the numbers are frozen.

A device whose ping and walk both fail is simply **Down**, so the tag only ever sits beside a green pill.

Monitors tell the two apart the same way. **Device Is Reachable (ICMP)** judges the poll's ping on its own, and a new Network Device monitor raises an alert, not an incident, and stays online when SNMP fails on a device that answers ping: see [A new monitor's criteria](#a-new-monitors-criteria).

### Reading a device's status

Every place that shows a device — the Devices list, a site's Devices page, the Overview, the map — uses the same three verdicts and the same qualifiers beside them.

| Verdict | Means |
| --- | --- |
| **Up** | The last poll (ping or SNMP), or the bound monitor, reached the device. |
| **Down** | The last poll (ping or SNMP), or the bound monitor, could not reach the device. |
| **Pending** | No verdict: never polled, polling turned off, no probe assigned, no monitor bound, or the bound monitor is turned off or archived. |

| Qualifier | Shown when | What to do |
| --- | --- | --- |
| **Stale** | No poll has been attempted for well over the device's interval. | Check that the device's probe is online and keeping up with its fleet. While its probe is behind, the device's monitors keep their status until its poll comes. |
| **Polling off** | The device's polling is turned off, so nothing checks it: it has no status, and its site leaves it out. | Turn **Polling Enabled** back on; the device has a status again after its next poll. |
| **No probe** | The device is probe-polled but has no probe. | Assign a probe that can reach it; nothing polls it until then. |
| **No monitor** | The device uses the [bound-monitor override](#the-bound-monitor-override) and nothing is bound. | Bind a monitor, or switch it back to probe polling. |
| **SNMP failing** | Up on ping, but the last SNMP walk failed. | Check the credentials, the SNMP agent or an ACL. |
| **Monitoring off** | The bound monitor's monitoring is turned off, so the device reads **Pending** rather than the status the monitor was left at. | Turn the monitor's monitoring back on, or bind another monitor. |
| **Monitor archived** | The bound monitor is archived, so the device reads **Pending** rather than the status the monitor was left at. | Unarchive the monitor, or bind another monitor. |

The **Devices** list has an **SNMP** filter with three values: **OK** (the last walk succeeded), **Failing** (the last walk failed) and **Not configured** (pinged only, no credentials, or never polled). "Which devices have credentials that stopped working" is one click. The list's **Interfaces (Up / Down)** column reads **No SNMP** rather than `0 / 0` for a device that is pinged and never walked: zero working ports would be a different claim, and a wrong one. It reads **Not read** when **Walk Interfaces** is turned off, and a dash when nobody polls the device.

## SNMP Credentials and Credential Profiles

A device is walked with the first usable credential set found in this order, and the search stops at the first hit:

```mermaid title="Which credentials a walk uses"
flowchart TB
    Own{"Credentials<br/>typed on<br/>the device?"}
    Profile{"A credential<br/>profile on<br/>the device?"}
    Site{"A default<br/>profile on<br/>its site?"}
    WalkOwn["Walk with the<br/>device's own"]
    WalkProfile["Walk with<br/>that profile"]
    WalkSite["Walk with the<br/>site's profile"]
    PingOnly["Ping only"]
    Own --->|"Yes"| WalkOwn
    Own -->|"No"| Profile
    Profile --->|"Yes"| WalkProfile
    Profile -->|"No"| Site
    Site --->|"Yes"| WalkSite
    Site -->|"No"| PingOnly
```

The site step reads the device's own site and no further: a device in a Unit does not pick up a profile set on the Region above it. A site's default probe does reach down the tree, because a probe is copied onto the device once while credentials are read again on every poll; [Network Sites](/docs/monitor/network-sites#monitoring-defaults) has the details.

The **SNMP Port** is the device's, not its credentials', so it holds whichever of them the device is walked with. A device whose port is left at 161 is walked on the port of the profile its credentials come from, and on 161 without a profile. Its **Settings** page says which port that is.

### The SNMP Credentials page

**Network → Settings → SNMP Credentials** holds the project's credential profiles. A profile is one named set — a v1 or v2c community string, or a v3 user with its security level, protocols and keys — that any number of devices and sites point at. Nothing is copied onto the devices, so rotating a community string is one edit here, and every device that uses the profile picks up the new value on its next poll.

Secrets on a profile are encrypted at rest, and only roles that may read a device's own credentials may read them. A device or site that shows its profile shows the profile's name and version, never its secrets.

A profile that a device or site still points at cannot be deleted: the delete is refused with a count of what is in the way. Move those devices and sites to another profile, or clear the profile on them, then delete it.

### Turning a device back into a ping-only device

On the device's **Settings** page, **Edit Settings** has a **Ping only — clear this device's own SNMP credentials** checkbox on its **SNMP Credentials** step. It clears the device's own community string and v3 username when you save. It exists because emptying the right field is not obvious: a v3 device stays walkable while its username survives, whatever else you blank.

Clearing the device's own credentials does not clear a profile. If the device or its site still names one, the device keeps being walked with it; clear the profile too to have the device pinged only.

### In bulk

Select devices on the **Devices** list and use:

- **Set SNMP Credential Profile** / **Clear SNMP Credential Profile**: attach a profile to a selection, or take it off.
- **Switch to Probe Polling**: for devices on the bound-monitor override. Pick a probe, and each selected device is pinged on its schedule from then on, and walked once it has credentials. A monitor already bound stays bound; the device's status now comes from the probe.
- **Create Ping Monitors**: for devices on the bound-monitor override, creates a Ping monitor on each device's hostname and binds it, so the device reads Up or Down.

The **Devices** page shows a banner when the project holds devices on the bound-monitor override with nothing bound — devices that nothing polls and nothing reports on — and links to the selection that fixes them.

### SNMPv3 Contexts

An agent can answer several devices at one address, each in its own SNMPv3 context: a Brocade chassis with Virtual Fabrics answers each logical switch in the context `VF:` and its fabric ID. Add one device per logical switch at that address, with SNMP v3, and set each one's **SNMP v3 Context** on its **Settings** page; a device with no context is polled in the agent's default one. The context is the device's, not its credentials', so it holds whichever credential profile the device uses. The same goes for its **SNMP Port**, unless that is left at 161.

A probe from before SNMPv3 contexts would poll the default context in its place, so until it is updated it only pings such a device. Each SNMPv3 trap names its context too, and is raised on the device polled in that context only; a trap in a context no device is polled in is logged as unmatched.

## Site Monitoring Defaults

A [Network Site](/docs/monitor/network-sites#monitoring-defaults) carries two defaults for the devices in it. Its **Default Probe** is copied onto a device created or moved into the site without a probe of its own. Its **Default SNMP Credential Profile** is read on every poll of a device in the site that has no credentials of its own. Set both on a site and a device there can be added by its address alone, then pinged and walked from its first poll. The site guide says how far each default reaches down the site tree.

## The Bound-Monitor Override

Some gear no probe can reach or usefully ping: a device behind a NAT, an appliance whose health is better judged by an HTTP check, a service whose real signal is a port check. For those, **Edit Settings** on the device's **Settings** page has a **Monitoring Method**:

| Method | What it means |
| --- | --- |
| **Probe** | The default. Pinged by the assigned probe on its schedule, and walked over SNMP when it has credentials. |
| **Bound monitor** | An existing monitor's status is this device's status. |

Switching a device to **Bound monitor** stops polling it. The probe, interval and polling switch leave the **Polling & Data Collection** card, the device's old poll results are cleared, and its status comes from the monitor you bind. Binding one is optional: until you do, the device reads **Pending**, tagged **No monitor**.

Switching back to **Probe** restores polling and asks for a probe. A monitor that was bound stays bound and goes on alerting; it just no longer decides the device's status.

Most devices do not want this. Every probe-polled device has a reachability status already, so there is no need to bind a Ping monitor to get one; bind a monitor when you want that monitor's incidents.

## Polling & Data Collection

Polling lives on the device's **Settings** page, on the **Polling & Data Collection** card (**Edit Polling**). The defaults suit a new device, so it needs no tuning:

| Setting | Description | Default |
| --- | --- | --- |
| Probe | The probe that polls the device. | Set when the device is added |
| Polling Enabled | The probe polls the device on the schedule below. Turn it off to pause polling without deleting the device. While it is off, the device has no status, and its site leaves it out. | On |
| Polling Interval (Minutes) | How often the probe polls the device. At least 1 minute. | 5 |
| Walk Interfaces | Walk the interface tables (IF-MIB) on each poll: status, bandwidth, utilization and errors for every port, plus LLDP and CDP neighbours for the map. While it is off, the device has no interface counts. | On |
| Collect Connected Endpoints | Also walk the ARP and bridge-forwarding tables to find what is plugged into the device: POS terminals, printers, phones, laptops. From an ARP table it also fills in the MAC address of devices registered at those addresses. Costs extra walks per poll. | Off |
| OID Collection Template | A shared, named OID list the device collects. Editing the template changes every linked device on its next poll. | None |
| Device-Specific Health OIDs | Extra OIDs only this device collects, on top of its template's. | None |
| Auto-Apply Vendor Health Template | When the device's vendor is recognised and its own OID list is empty, fill the list from the vendor's template on the next poll. | Off; on for devices discovery imports |
| Device-Specific SNMP Tables | Extra [SNMP tables](#snmp-tables) only this device walks, on top of its template's. A table with the same key as a template table replaces it on this device. | None |

Everything from **Walk Interfaces** down needs SNMP credentials: on a ping-only device those settings are kept and have no walk to apply to.

A probe polls up to `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` devices at once, 25 by default, and asks for more as soon as it has room, so each device is polled on its interval however big the fleet. A device's next poll is counted from half a minute before its last one, so the probe finds it due when it asks that many minutes later, at whatever moment of the minute it asks. When more devices are due than the probe can poll, its **Status** reads **Behind** and its page shows **Network Device Polls**: [A probe is behind](/docs/probe/custom-probe#a-probe-is-behind) says what lets it catch up. The probe polls the devices that have waited longest first, and a device waiting its turn is not called offline: its monitors keep their status until its poll comes (see [One device at a time](#one-device-at-a-time)).

### Interface Walking

With **Walk Interfaces** on and credentials found, every poll tracks each interface's operational and administrative status, bits in and out, utilization and errors. The same walk collects the LLDP and CDP neighbours for the map. Neighbours, and the model, serial number and firmware read from ENTITY-MIB, change only when someone moves a cable or swaps hardware, so the probe reads them at a device's first poll, then once an hour, and again at the first poll after the device restarts or answers with another system name, description or `sysObjectID`; the polls in between keep what it last read. A device with **Collect Connected Endpoints** on reads its neighbours on every poll.

Mute an interface on the device's **Interfaces** page, for a lab port or a link unplugged on purpose, and it stays in the inventory but leaves alerting and metrics. A failed walk never half-clears what was collected: the last interface snapshot stays, and the device is tagged **SNMP failing** so nobody mistakes it for a current one.

### Vendor Health Templates

In the **Health OIDs** editor, **Vendor Health Template** applies a prebuilt set of OIDs for the device's vendor. Many templates also ship [SNMP tables](#snmp-tables), added with **Add a Vendor's Tables** in the **SNMP Tables** editor.

| Vendor template | Health OIDs | SNMP tables |
| --- | --- | --- |
| Generic (Host Resources MIB) | CPU load, total and available RAM, load average | CPU cores (one row per core, however the platform numbers them) |
| Arista EOS | CPU load, load average, total and available RAM | — |
| Brocade Fabric OS (SAN switches) | Switch state, firmware version, CPU, memory | Switch status, sensors (temperature, fans, power supplies), field-replaceable units |
| Cambium Networks cnMatrix | CPU, RAM, flash, temperature, supply voltage | Fans, PoE ports, redundant power supply |
| Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | CPU, free memory, Wi-Fi clients, cnMaestro connection | Wi-Fi radios (band, channel, width, TX power, clients, noise floor, airtime, state), SSIDs |
| Cisco IOS / IOS-XE | CPU, memory used and free, temperature, fan state, power supply state | — |
| Cisco MDS 9000 (SAN switches) | CPU, memory | Power supplies, modules, fan trays, VSANs |
| Dell Force10 / OS9 | CPU, memory | — |
| Extreme Networks EXOS / Switch Engine | CPU, temperature, over-temperature alarm, power state | Power supplies, fans, memory per slot, stack members |
| Extreme Networks Fabric Engine / VOSS | vIST session, I-SID count | Fabric (IS-IS) adjacencies named by neighbour, CPU and memory per slot, temperature sensors, fans, power supplies |
| Extreme Networks IQ Engine (HiveOS) Access Points | CPU, memory, Wi-Fi clients, temperature | Wi-Fi radios (channel, TX power, noise floor), SSIDs |
| Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Access points, active access points, Wi-Fi clients | Access points (state, clients, address, software), Wi-Fi radios (band, channel, width, noise floor, busy airtime), WLANs (SSID, clients) |
| Fortinet FortiGate | CPU, memory, disk | — |
| HPE / Aruba ProCurve | CPU, total and free memory | — |
| HPE Aruba Instant (AOS 8) | Cluster name, firmware version, conductor | Access points (status, model, CPU, memory), Wi-Fi radios named by access point (channel, TX power, noise floor, utilization, clients, state), SSIDs (clients) |
| HPE Aruba Mobility Controller (AOS 8) | Access points, Wi-Fi clients, controller role | Access points (status, model, AP group), Wi-Fi radios named by access point (band, channel, TX power, utilization, clients, mode), SSIDs (clients, access points up and down), processors, memory |
| Huawei VRP | CPU, memory, temperature | — |
| Juniper Junos | CPU, memory buffer, temperature | — |
| MikroTik RouterOS | CPU load, temperature, voltage | — |
| Palo Alto PAN-OS | Management CPU, session utilization, active sessions | — |
| Sophos Firewall (SFOS / XGS) | Memory, disk, swap, HA state and peer state, IPsec service, CPU temperature (SFOS v22 and later) | IPsec tunnels (status needs SFOS v20 and later), CPU cores |
| TP-Link Omada Access Points (EAP) | Wi-Fi clients | — |
| Ubiquiti EdgeOS / EdgeSwitch / UniFi Switches | CPU load, total and available RAM | — |
| Ubiquiti UniFi Access Points | Isolated state, load average, total and available RAM | Wi-Fi radios (band, airtime), SSIDs (band, channel, clients, TX power, connection quality), CPU cores |

The template's OIDs are copied into the device's own list, where you can prune or extend them. After the first walk identifies the vendor, the device's Overview offers the matching template while it would add something, and **Add health checks** adds it in one click. Matching reads the device's `sysObjectID`, and its `sysDescr` where one enterprise number hosts two operating systems: Extreme Fabric Engine on universal hardware reports the same enterprise (1916) as EXOS, and only its description (`…-FabricEngine (9.0.4.0)`) tells them apart. UniFi access points are told from Ubiquiti's routers the same way (`U6-Pro 6.6.50.15098`), also when older firmware answers with Net-SNMP's arc, and IQ Engine access points from the Aerohive switches that share their arc (`AP230, HiveOS 8.2r1`).

Devices with **Auto-Apply Vendor Health Template** on get the template's OIDs and tables on their first poll: devices an auto import rule brings in, and devices imported from **Review Results** with its vendor template switch on, which it is unless you turn it off. To give many devices their template at once, such as a discovered fleet that predates the switch, select them on the **Devices** list and use **Apply Vendor Template** (see [Changing Many Devices at Once](#changing-many-devices-at-once)).

Applying a vendor template is a one-time copy, so nothing propagates when the template changes. For anything beyond a single device, use an **OID Collection Template** instead; the vendor templates are offered as a starting point when you create one.

### OID Collection Templates

An **OID Collection Template** (**Network → Settings → OID Collection Templates**) is a named OID list, usually named after a device type such as "Cisco Catalyst 9300", that any number of devices link to. The link is live, not a copy: a device's OID list is put together on every poll, so editing a template changes what every linked device collects on its next poll, with no sync step.

Before you build one, check that you need it. Per-port bits in and out, operational status, utilization and errors per second are collected for every port on every poll with no OIDs at all (see [Interface Walking](#interface-walking)), and they are alertable per port already. Templates are for what is not per port: CPU, memory, temperature, fans, power supplies, BGP peers.

Coming from Zabbix:

| Zabbix | OneUptime |
| --- | --- |
| Template | OID Collection Template |
| Item | An OID on that template |
| Discovery rule "Network interfaces by SNMP" with item prototypes | Built in and always on for the interface counters: nothing to write |
| Trigger | Monitor criteria |
| Trigger prototype, one per discovered interface | A criteria with **Interface** set to `*`, which fans out per port |
| Discovery rule over any other SNMP table (tunnels, radios, fans) with item prototypes | An [SNMP table](#snmp-tables) on the template |
| Trigger prototype on such a table | An SNMP Table Value or SNMP Table Row Is Unhealthy criteria with **Row** set to `*` |
| Host group | Labels |
| "Link template on host discovery" action | An auto import rule's **OID Collection Template** |
| Action on a host group ("alert on every switch") | An [alert policy](#alert-policies) |

An OID on a template is collected as written, so an OID that names one row of a table (`…ifSpeed.3`) collects that row only, whatever sits at index 3 the day it is polled. Anything that is a list — tunnels, radios, fans, neighbours — belongs in an [SNMP table](#snmp-tables), which walks every row and follows rows as they come and go. Per-port interface data needs neither: the interface walk records operational status, bits in and out per second, utilization and a combined errors-per-second rate as series. Per-direction errors, discards, admin status and link speed go into the device's interface inventory, but are not series and cannot be alerted on.

There are three ways to link devices, and on a fleet that discovery keeps finding, the third matters most:

- One device at a time, on the device's **Polling & Data Collection** card.
- In bulk, by selecting devices on the **Devices** list and using **Set OID Collection Template**. The list's **Template** column shows which devices are linked to what.
- Automatically, by setting an OID Collection Template on an auto import rule, so every device a scan imports is linked the moment it is created.

A device collects its template's OIDs first, then its own **Device-Specific Health OIDs**. When both name the same OID it is collected once, with the device's name and description winning, and template entries keep their place, so device-specific additions can never push them out.

| Limit | Value |
| --- | --- |
| Health OIDs a device polls | 200 |
| OIDs on a template | 150 |
| A linked device's own OIDs | 50 |
| An unlinked device's own OIDs | 200 |

The limits add up, so a linked device can never poll more than 200 OIDs. Going over is a validation error when you save, never a silent cut at poll time, and linking a device that already has more than 50 of its own is refused with a message saying how many to remove.

A template that devices are still linked to cannot be deleted. Unlink them first, for example with the **Clear OID Collection Template** bulk action, so a delete never quietly stops collection across a fleet.

### Custom OIDs

Add any OIDs you want collected on every poll, on a template or as device-specific additions:

| Field | Description | Required |
| --- | --- | --- |
| OID | The numeric OID, such as 1.3.6.1.2.1.1.1.0. | Yes |
| Name | A friendly name for the OID, such as sysDescr. | No |
| Description | What the OID represents. | No |

Collected values are charted on the device's **Metrics** page, and the **SNMP OID Value**, **SNMP OID Exists** and **SNMP OID Rate (per second)** criteria alert on them. A counter (Counter32 or Counter64) only grows, so alert on how fast it grew since the previous poll. The OID picker on those criteria lists the OIDs the selected device collects, its template's and its own, so there is nothing to type.

Long OID lists are split across several SNMP GET requests so each fits in one UDP datagram. If you kept your OID lists short because an older release reported a device answering `tooBig` as offline, you no longer need to.

### Finding OIDs with an SNMP Walk

A device's **SNMP Walk** page, under **More** in its menu, lists every OID the device answers, with its type, its value and, where OneUptime knows the MIB, its name. It is the `snmpwalk` you would otherwise run from the probe's network, run by the device's own probe with the credentials OneUptime holds for the device, which never reach your browser.

Type a numeric OID under **Start at OID**, or press one of the starting points below it: **Everything**, **System**, **Interfaces**, **Host resources** or **Vendor-specific**. Then press **Walk**. The probe picks the walk up within ten seconds and sends one request at a time, at most 1,000 OIDs in at most 45 seconds, so a walk never floods the device. When there is more to read, **Continue walking** reads the next 1,000 from where it stopped. A device has one walk running at a time, and its walks are kept for two days.

Each row says where its OID is known: a value a vendor health template collects, a column of a vendor template's SNMP table, a counter the interface walk already charts for every port, or an OID under its vendor's MIB. From a row:

- **Collect** adds the OID to the device's **Device-Specific Health OIDs**: every poll collects it from the next one on, and the device's **Metrics** page charts it. On a device linked to an OID Collection Template, the row's menu can add it to the template instead, for every device that uses it.
- **Alert on it**, once the OID is collected, opens a new Network Device monitor for the device with one criteria on the OID. A counter starts on **SNMP OID Rate (per second)** and a gauge on **SNMP OID Value**, each above a threshold you set; an uptime alerts below ten minutes (the device restarted), and anything else when it changes from the walked value.
- **Copy OID**, in the row's menu, copies the OID.

**Download**, beside the walk's summary, saves what the walk read as a file: **snmpwalk text (.txt)**, one OID a line as `snmpwalk -On` prints it, which every SNMP tool and vendor support desk reads, or **CSV spreadsheet (.csv)**, with each OID's name, MIB, type and value. The file holds every OID the walk read, continued walks included, whatever the filter shows, and is named after the device, the subtree and the time it was saved. Anyone who can read the device's last walk can download it.

A walk that fails says why, and what to check: a device that does not answer (SNMP off, UDP 161 blocked or, on v1 and v2c, a wrong community string, which an agent ignores without a word), an SNMPv3 user, password or protocol the device refused, or a part of the tree the credentials' SNMP view leaves out. A walk that stops part of the way keeps what it read. Walking needs the **Create Network Device Diagnostic** permission and a probe recent enough to walk SNMP: with an older probe, the page asks you to update it.

### Walking Many Devices at Once

When one value matters across a fleet, such as the CPU of every router or the temperature of every switch at a site, walk the devices together instead of one device page at a time. Select them on the **Devices** list, by ticking rows or selecting every device the filters match, and use **SNMP Walk** in **Bulk Actions**. Or press **Compare with other devices** in an OID's menu on a device's own **SNMP Walk** page: the page opens with that device picked and that OID to start at, and you add the rest. The page is also under **Network → Advanced → SNMP Walk**, where you pick devices one by one or every device with a label.

Each device is walked the way its own page walks it: by its own probe, with the SNMP credentials OneUptime holds for it (v1, v2c or v3, from the device, its credential profile or its site), at most 1,000 OIDs a device. Up to 50 devices are walked at a time. Start at one OID to check that value on every device, or at a subtree to compare what the devices expose under it. Each device's answer shows as it lands, and the page waits up to five minutes for the slowest probe.

The results list every OID any device answered, one OID a row:

- **Answered by** says how many of the devices whose walk reached the OID answer it, and opens on each device's own value. A device whose walk stopped at its limit before the OID is never counted as a device without it.
- A value every device reads the same is shown once; numbers that differ are shown as the lowest and the highest, and text that differs as how many different values there are.
- **Only OIDs some devices do not answer**, beside the filter, keeps only the OIDs part of the fleet does not have.
- **Collect on 12 devices** adds the OID to every device that answers it and does not collect it yet, as **Collect** does on one device: once per device, never twice, and a device that refuses, because its list is full for example, is named with the reason while the others go ahead. When those devices are linked to an OID Collection Template, the row's menu can add the OID to the template instead, for every device that uses it.

Above the results, every device that was not walked in full is listed with the reason and what to fix: no probe, no SNMP credentials, refused credentials, no answer, or no report from its probe. A device's name opens its own **SNMP Walk** page on this walk of it, where **Continue walking** reads further and **Alert on it** starts a monitor. **Download CSV** saves every OID of every device in one file, with the device's name in its first column. The page's address keeps the devices and the OID, so a reload or a shared link opens the same walk, and the walks are kept for two days.

### SNMP Tables

Some of what a device knows is a list: one row per IPsec tunnel, Wi-Fi radio, SSID, fabric neighbour, fan or power supply. An SNMP table is defined by its columns, and every row is walked on every poll, so a tunnel that is added, renamed or deleted is followed without anyone editing anything.

| Field | What it does |
| --- | --- |
| Name and key | What the table is called. The key (letters, digits and underscores, made from the name when left blank) is what criteria, metrics and template variables use, so renaming a table never breaks an alert. |
| Kind | What the rows are: VPN tunnels, Wi-Fi access points, Wi-Fi radios, Wi-Fi SSIDs, routing neighbours, hardware, or generic. The Wi-Fi kinds feed the device's [Wi-Fi page](#the-wi-fi-tab). |
| Columns | The column OIDs to collect (the table entry's OID plus the column number, such as `1.3.6.1.4.1.2604.5.1.6.1.1.1.1.9` for a Sophos tunnel's status), each with a name and, optionally, a unit, a role (status, band, channel, channel width, TX power, clients, noise floor, utilization, SSID), value labels and healthy values. |
| Row names | Optional columns whose values name each row, such as a tunnel's connection name. Without them rows are named by their index. A name can come from a sibling table that shares the index (Fabric Engine names IS-IS adjacencies from `rcIsisAdjHostName`), or from a parent table whose index starts this table's (Aruba Instant names each radio after its access point). A table indexed by a name (ArubaOS indexes its SSIDs by the SSID) is named by its decoded index. |
| Row limit | How many rows to keep: 100 by default, 250 at most. |

Numbers are read as numbers, and text that starts with a number is read as that number (`"36"`, `"-95 dBm"`, `"80MHz"`), because plenty of vendors put numbers in strings. Set a column's value type to **Text only** for values that only look numeric. **Value labels** turn codes into words (`0=inactive, 1=active`): the raw value is still what is charted and compared, the label is what is shown. **Healthy values** (`1`) say which values mean all is well: they colour the row on the device's **SNMP Tables** page and drive the **SNMP Table Row Is Unhealthy** criteria.

Some vendor template columns also **adjust** the number they read, for MIBs that keep a value in a unit of their own: ArubaOS reports transmit power doubled (read × 0.5), Aruba Instant the noise floor without its sign (× −1), Aerohive the noise floor plus 256 (− 256), and Extreme's controller the channel width in 20 MHz steps (× 20). The adjusted number is what is shown, charted and compared, so **Noise Floor Greater Than -80** means the same on every vendor, and the table editor shows the arithmetic under the column.

Tables come from an [OID Collection Template](#oid-collection-templates), shared by every linked device (up to 10 tables), or from the device itself under **Device-Specific SNMP Tables** (up to 10 more). They merge by key on every poll, template first, and a device table with the same key replaces the template's. Both editors offer **Add a Vendor's Tables**.

The probe walks each column as a subtree, within a 30-second budget shared by every table on the device. A table that cannot be walked says why and never fails the poll: the device's **SNMP Tables** page keeps its last good rows and says the latest walk failed, while criteria judge only what this walk produced, so a timeout is never read as an empty table. Every numeric cell is recorded as the metric `oneuptime.monitor.snmp.table.value`, with the attributes `snmpTableKey`, `snmpTableName`, `snmpTableColumn`, `snmpTableColumnOid`, `snmpTableRow` and `snmpTableRowIndex`, so a dashboard can chart every tunnel's status or every radio's transmit power, and a Metrics monitor can group by `snmpTableRow`.

### The Wi-Fi Tab

A device whose walk includes a Wi-Fi table — access points, radios or SSIDs, as the Wi-Fi vendor templates bring them — gets a **Wi-Fi** page. It opens on access points up (on a controller), radios on, clients and SSIDs, then lists every access point a controller manages with its state, radios and clients; every radio with its band, channel, frequency, channel width, transmit power, clients, noise floor and airtime; and every SSID with its band and clients. Columns are found by their role, so any vendor's tables that tag their columns show the same way.

Vendors split these facts differently, and the page puts them back together:

- Frequency is worked out from the band and the channel with the 802.11 channel plan (2.4, 5 and 6 GHz). A controller that reports the frequency where its MIB says channel (Extreme's) is read the other way round.
- A radio that reports no band is placed by its channel: 1 to 14 is 2.4 GHz, 32 to 177 is 5 GHz, and a number only 6 GHz uses (37, 53, 181…) is 6 GHz.
- UniFi reports channel, transmit power and clients per SSID: a radio takes them from the SSIDs on its band.
- Aruba counts clients per radio: an access point's clients are its radios'.
- An interface that broadcasts no network (IQ Engine lists every interface, with N/A for those) is not listed as an SSID.
- A network an access point runs for itself is not an SSID, so it is neither listed nor counted: UniFi's wireless mesh link (`vwire-…`) and its network for adopting new UniFi devices (`element-…`), and an Extreme controller's WDS and mesh services. A hidden SSID of your own is listed like any other.

A device that reports no Wi-Fi yet has the page name its vendor's template, matched from the last poll the way auto-apply matches it, and apply it with **Apply Template**; the radios appear after the next poll.

### Supported Wi-Fi Vendors

What each Wi-Fi vendor reports over SNMP, and what only its cloud has:

| Vendor | Access points and controllers | Vendor template | Read over SNMP | Needs the vendor's cloud API (not built) |
| --- | --- | --- | --- | --- |
| Cambium Networks | Enterprise Wi-Fi access points (cnPilot, XV, XE, XH) | Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | Every radio's band, channel, width, TX power, clients, noise floor, airtime and state; SSIDs; CPU, memory | Fleet views in cnMaestro |
| Ubiquiti UniFi | UniFi access points (UAP, U6, U7, UK) | Ubiquiti UniFi Access Points | Every radio's band and airtime; every SSID's channel, clients and TX power; CPU per core, memory | Per-client data and site views in the UniFi Network application |
| HPE Aruba | Instant clusters (AOS 8), through their virtual controller | HPE Aruba Instant (AOS 8) | Every access point's status, CPU and memory; every radio's channel, TX power, noise floor, utilization, clients and state; SSIDs with clients | — |
| HPE Aruba | Mobility Controllers (AOS 8) | HPE Aruba Mobility Controller (AOS 8) | Every managed access point's status; every radio's band, channel, TX power, utilization and clients; SSIDs with clients; the controller's CPU and memory | — |
| HPE Aruba | Access points on AOS 10, managed by Aruba Central | — | Reachability (ping) | Radios, SSIDs and clients: the Aruba Central API |
| Extreme Networks | IQ Engine (HiveOS) access points | Extreme Networks IQ Engine (HiveOS) Access Points | Every radio's channel, TX power and noise floor; SSIDs; CPU, memory, clients, temperature | Client and fleet views in ExtremeCloud IQ |
| Extreme Networks | ExtremeCloud IQ Controller (formerly Extreme Campus Controller) and ExtremeWireless controllers | Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Every access point's state and clients; every radio's band, channel, width, noise floor and busy airtime; WLANs with clients | — |
| TP-Link | Omada access points (EAP) | TP-Link Omada Access Points (EAP) | The client count, on firmware with TP-Link's EAP client MIB | Radios, channels and SSIDs: the Omada Controller API |
| Juniper | Mist access points | — | Reachability (ping); access points going up and down through Mist's webhooks | Everything else: the Mist cloud API |

The templates are matched from each device's `sysObjectID` and `sysDescr`, so auto-apply, the **Apply Vendor Template** bulk action's **Match each device's vendor** and the Wi-Fi page pick them without being told, except TP-Link's, which you apply yourself. Turning SNMP on, by vendor:

- **Cambium**: in cnMaestro, SNMP is set per AP group (Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP), with a v2c community or a v3 user. Add each access point.
- **Ubiquiti UniFi**: turn on SNMP in the UniFi Network application, which sets it on the devices it manages. Add each access point.
- **HPE Aruba Instant**: turn on SNMP for the cluster and add its virtual controller's address as one device; it answers for every access point.
- **HPE Aruba Mobility Controller**: add the controller; campus access points do not answer SNMP themselves.
- **Extreme IQ Engine**: turn on SNMP in the network policy that ExtremeCloud IQ pushes to the access points, and add each access point.
- **Extreme Wireless Controller**: turn on SNMP in the controller's administration settings and add the controller.
- **TP-Link Omada**: turn on SNMP for the site in the Omada Controller (Network Config → SNMP), add the access points, and apply the template from their Settings page or with **Apply Vendor Template**.
- **Juniper Mist**: Mist access points do not answer SNMP. Add them as ping-only devices for reachability, and send Mist's `device-updowns` webhook to an [Incoming Request monitor](/docs/monitor/incoming-request-monitor) to turn an access point going offline into an incident.

A controller's table keeps up to 250 rows: on a controller with more than 250 access points or radios, the rest are not listed, and the table says so. Its access point and client counts are health OIDs, so they count everything.

### Transceivers

The SFP, SFP+, SFP28 and QSFP optics in a device's ports are read on every poll that walks interfaces: there is nothing to switch on and no template to apply. For each optic OneUptime keeps:

- What it is: vendor, part number, serial number, revision, type and wavelength, as the optic reports them. Third-party optics (FS.com, FLEXOPTIX, Carritech and the rest) read the same as the switch vendor's own.
- Its readings: temperature, supply voltage, laser bias current, and transmit and received power, from its digital optical monitoring (DOM, also called DDM). A QSFP reports power and bias per lane.
- The device's own thresholds: the low and high warning and alarm limits the switch reports for each reading. An optic is judged against those and nothing else; OneUptime never invents limits of its own.
- A month of received power: the daily average of the weakest lane over the last 30 days. A dirty connector, a bent fibre or an optic wearing out shows here weeks before the link drops.

The device's **Interfaces** page opens with a **Transceivers** card: problems first, then one row per optic with its port, what it is, a status in words and its readings. A reading past a threshold is coloured and named (**Low alarm**, **High warning**), and a small chart of the month's received power sits beside the RX value; a QSFP's row shows its worst lane. Click a row for every lane against every threshold, the received power trend with its best day, and the optic's identity. A device that reports no optics, with copper ports only or an agent that does not expose them, shows no card at all.

| Status | Means |
| --- | --- |
| Healthy | Every reading the device has thresholds for is inside them. |
| Warning | A reading is at or past a warning threshold. |
| Alarm | A reading is at or past an alarm threshold, or the device flags a loss of signal or a transmitter fault. |
| Not detected | The port had an optic and no longer reports one, while the port is still enabled. The page still names what used to be there. |
| No thresholds | The optic reports readings, but the device reports no limits to judge them by. Alert on them with **SNMP Transceiver Reading**. |
| Detected | The optic reports no diagnostics at all: usual for copper SFPs and direct-attach cables. |
| Port disabled | The port is shut, so its laser is off by design: its readings are shown but never judged. |

The device's `sysObjectID` picks where the readings come from: the vendor's own table first, where it carries what the standard one does not, and ENTITY-SENSOR-MIB as the fallback.

| Devices | Read from | Thresholds |
| --- | --- | --- |
| Cisco | CISCO-ENTITY-SENSOR-MIB, matched to ports through ENTITY-MIB | Yes |
| Arista | ENTITY-SENSOR-MIB, with ARISTA-ENTITY-SENSOR-MIB thresholds | Yes |
| Juniper | JUNIPER-DOM-MIB, with per-lane readings for multi-lane optics | Yes |
| HPE Comware and H3C | HH3C-TRANSCEIVER-INFO-MIB | Yes |
| HPE Aruba ProCurve / ArubaOS-Switch | HP-ICF-TRANSCEIVER-MIB | Yes |
| MikroTik RouterOS | MIKROTIK-MIB (`mtxrOpticalTable`), with loss of signal and transmitter fault flags | No |
| Cambium Networks cnMatrix (4.5 and later) | CAMBIUM-NETWORKS-TRANSCEIVER-MIB | No |
| Brocade Fabric OS | FA-EXT-MIB (`swSfpStatTable`), read as text: `-inf` is no light | No |
| Every other device | ENTITY-SENSOR-MIB (RFC 3433), matched to ports through ENTITY-MIB | No |

The first poll reads everything. Later polls read only what changes — the readings, and the serial numbers that tell a swapped optic apart — and the rest (thresholds, identity, which optic sits in which port) is read again when an optic is inserted, removed or swapped, and at least once an hour. A device with none of these MIBs costs one request per MIB tried. The read has its own 20-second budget, and a read that times out or is cut short keeps the device's last good optics rather than reporting them gone.

An optic missing from an enabled port shows as **Not detected** on the page at once, and counts as missing for alerting after two polls in a row, so an agent that answers empty once pages nobody. An optic pulled from a port that is shut is simply forgotten, and a muted interface keeps its optic on the page but is never alerted on.

Every reading is also a device metric, one series per port and lane, in the units the page shows: `oneuptime.monitor.snmp.transceiver.temperature` (°C), `oneuptime.monitor.snmp.transceiver.voltage` (V), `oneuptime.monitor.snmp.transceiver.bias.current` (mA), `oneuptime.monitor.snmp.transceiver.tx.power` and `oneuptime.monitor.snmp.transceiver.rx.power` (dBm), with the attributes `interfaceName`, `interfaceIndex` and `lane`. A dashboard can chart a link's light over months, and a Metrics monitor can alert on it.

An investigation by OneUptime AI of an incident or alert from a Network Device monitor starts with the optics of the ports it is about: still detected or not, every reading against the device's thresholds, and the received power of recent weeks. The AI can also read any device's optics when you ask about them.

### Device Identity

After the first successful walk, OneUptime reads the SNMPv2 system group and, where the device supports it, ENTITY-MIB, and fills in the device record: system name, description, location, contact, uptime, vendor, model, serial number and firmware version. On FortiGate, Juniper, MikroTik and Sophos devices, one more request reads what ENTITY-MIB leaves empty from the vendor's own MIB. The vendor's enterprise OID (`sysObjectID`) is the device's fingerprint: it names the vendor and picks the matching vendor template. The same facts appear in [Inventory](/docs/inventory/cmdb-sync#network-device-asset-attributes) with every other asset.

A ping-only device keeps the name and address you, or a discovery scan, gave it. What its own poll has not read, it takes from discovery:

- The system name, description, `sysObjectID`, location, contact, model, serial number, firmware and software version the last [discovery scan](#discovering-devices-with-a-network-scan) of its address read over SNMP, and the reverse-DNS and NetBIOS names it found.
- Its MAC address, from the ARP table of a walked router in its site, or else from the first Ethernet port that scan read.
- For a device polled at a DNS name, the address its probe resolved the name to.

These are kept beside the device's own fields, never written into them, and each scan, router walk or poll that reads one again brings it up to date. A scan reads a host's MAC address, model, serial number, firmware and software version with a few more requests after its system group, for at most five seconds per host. A host that stops answering them still counts as having answered, and what the scan could not read keeps its last value. The device's Overview and its Inventory item say which scan, router or probe read each value, and when. A value you saved on the device is never replaced. When a scan finds another machine at the device's address, such as a DHCP lease that moved, the Overview says so, and nothing that scan read there is used. The **Devices** list's **Vendor / Model** column shows the maker the device's details give, and the list's **Vendor** filter and the column's sort find each device by the maker the column shows, whether it was saved on the device, read by its poll or a scan, or named by its network controller or the Discovered Devices list.

A Meraki switch, access point or appliance reads no serial number or firmware over SNMP: polled directly, it answers the system group and the interface tables, which give its model and its MAC address, and nothing more. When a [Meraki connection](/docs/monitor/network-traffic#cisco-meraki-without-netflow) reads its organization, the device takes those, and whatever else its poll leaves empty, from the Meraki dashboard, and its **Inventory** card names the connection in a **Meraki** row.

To read a device again now, press **Refresh** on its **Inventory** card. Its probe polls it within a minute, and its Meraki connection reads the organization again. The card says when the new reading has landed, or that the probe could not reach the device. **Refresh** is there for whoever may edit network devices, on a device a probe polls or a Meraki connection describes. Once the new reading lands, the device's health and its **Device Details** card show it too. If three minutes later only the Meraki dashboard has still not been read, the card says so, with a link to the Meraki connection on the network's **Traffic** page, whose row says why.

## Discovering Devices with a Network Scan

Instead of adding devices one at a time, sweep a range of addresses from a probe and import what answers.

```mermaid title="From a scan to polled devices"
flowchart TB
    Scan["Discovery scan on a probe"]
    Ping["Ping every address<br/>in the range"]
    Check{"Scan method?"}
    Read["Read each host's name<br/>and vendor over SNMP"]
    Found["Hosts found"]
    Review["Review Results:<br/>pick and import"]
    Rules["Auto import rules:<br/>import by themselves"]
    Devices["Devices, polled by<br/>the scan's probe"]
    Scan --> Ping
    Ping --> Check
    Check -->|"SNMP"| Read
    Check -->|"ICMP"| Found
    Read --> Found
    Found --> Review
    Found --> Rules
    Review --> Devices
    Rules --> Devices
```

:::steps
### Open Discovery
Go to **Network → Discovery** and click **Start Scan**. **Discover Devices** on the Network **Overview** opens the same form.

### Say what to scan
Type the range in **Scan Target**, check the **Probe**, and pick the **Scan method**: **ICMP (ping)**, which a new scan starts on, or **SNMP**.

### Add credentials to try
Only an SNMP scan asks for credentials: picking **SNMP** adds the **SNMP Credentials** step, with the credential sets to try. An [ICMP scan](#icmp-scans) has no second step, and **Start Scan** is on the first page.

### Start the scan
Click **Start Scan**. The probe sweeps the range and reports how many hosts it scanned and how many answered: how many answered SNMP, or, on an ICMP scan, how many answered ping. To sweep the range again later, click **Run Again** on the scan.

### Import what it found
Click **Review Results** on the scan, pick the hosts to import, and click **Next**. Choose how often they are checked and whether each gets a monitor, then import them; see [Importing what a scan found](#importing-what-a-scan-found).
:::

| Field | Description | Required |
| --- | --- | --- |
| Scan Target | The addresses to scan, in [CIDR or octet-range notation](#scan-target-notation). | Yes |
| Probe | The probe that runs the sweep. It must reach the range directly. On OneUptime Cloud it has to be one of your own: OneUptime's probes on the internet do not run scans. A project with exactly one custom probe starts on that one. A project with no probe of its own is told so, with **Add a probe** beside the field. | Yes |
| Scan method | **ICMP (ping)** pings every address in the range and lists what answers, with no credentials: an [ICMP scan](#icmp-scans). **SNMP** pings too, then asks each host that answers for its name and vendor. A new scan starts on **ICMP (ping)**; **Edit** changes it later, and the scan runs again. | Yes |
| Credentials to try | The second step of an SNMP scan: the credential sets to try, in order. Each host is asked with each set until one answers, so add one set per group of devices that share a version and community or v3 user. **Add more credentials** adds one. | When the method is SNMP |

Folded under **More fields** on the first step, for the scans that need them:

| Field | Description | Default |
| --- | --- | --- |
| Name | What the scan is for, so you can tell it apart from other scans. The list shows the scan target when this is empty. | Empty |
| Look up Windows names (NetBIOS) | Ask each host that has no SNMP system name for its NetBIOS name, its Windows computer name, over UDP 137. That name wins over the host's reverse-DNS name. Private addresses and custom probes only; see [How discovered devices are named](#how-discovered-devices-are-named). | On |
| Name devices by their short hostname | Name imported devices by the first part of a fully qualified hostname: `core-sw-01` instead of `core-sw-01.corp.example.com`. | Off |
| Repeat this scan | Run the scan again on an interval, the **Rescan Interval (Minutes)**, at least 15 minutes, to keep discovery going; see [auto import rules](#importing-automatically-with-auto-import-rules). Hosts a repeated scan finds wait for your review unless an auto import rule matches them. Off, the scan reads **On demand** and runs again whenever you click **Run Again**. | Off |

### Scan Target Notation

The scan target takes two notations, both IPv4 only. CIDR is one contiguous subnet:

```text
192.168.1.0/24
10.0.5.0/28
```

The network and broadcast addresses are skipped, so a `/24` sweeps 254 hosts. `/31` and `/32` have no network or broadcast address to skip, so every address in them is scanned.

In an octet range, any of the four octets may be an inclusive `low-high` range instead of one number:

```text
10.16-22.0-255.51-66
10.48-50.0-255.51-66
192.168.1.10-40
10.0.0.5
```

Every address in the result is scanned, and none is treated as a network or broadcast address, because there is no prefix length to work one out from: `10.0.0.0-255` includes `10.0.0.0` and `10.0.0.255`.

- Each octet is a number from 0 to 255, or a range whose lower bound comes first. `10.22-16.0.1` is refused as a reversed range rather than quietly scanning nothing.
- A bare address (`10.0.0.5`) scans exactly that host.
- One scan covers at most 32,768 addresses. A larger target is refused when you save the scan: split it into several scans, or narrow the ranges.

Targets are checked when the scan is saved, so a typo shows on the form rather than minutes later as a failed scan.

Octet ranges exist for networks that are not shaped like CIDR blocks. `10.16-22.0-255.51-66` sweeps `.51` to `.66` in every `/24` from `10.16` to `10.22`: 28,672 addresses. Written in CIDR that takes 1,792 scans, and the smallest CIDR block that contains it (`10.16.0.0/13`) is 512k addresses, 95% of them not worth probing.

### What a scan imports

Every host a scan finds imports as a probe-polled device, with the scan's probe assigned and polling on, so it has a status from its first poll. What differs between hosts is what comes with them:

- Hosts that answered SNMP import with the address that answered as the hostname, the name chosen as below, and the credentials that answered, so a v3 scan imports devices ready to walk over v3 that start collecting interfaces and inventory at once.
- Hosts that answered ping but not SNMP — every host an [ICMP scan](#icmp-scans) finds, and the hosts an SNMP scan could not identify — import with no credentials. The probe pings them on their schedule; add credentials later, on the device or as a profile on it or its site, and the same probe starts walking them too.

A host already registered as a device is marked **Already added** and is never imported twice. A host is matched to a device the scan's probe knows: one it polls, or else the one at that address in a site where it polls devices or is the default probe. Every branch can have its own `10.0.0.5`, so another site's device at the address does not make a host **Already added**. A probe that polls nothing and is no site's default probe matches the only device in the project at the address. When more than one device has the address, the host's row says which one it is and why, or why the probe cannot tell them apart, with links to the devices. When the probe cannot tell which of two devices at the address it found, the host reads **Already added** and cannot be selected: give the right device its monitor from its own page. Polling gives each imported device a status; to hear when one goes down, give it a monitor: choose **A monitor for each device** when you import, or let an [alert policy](#alert-policies) give one to every device it covers. A registered host that already has a monitor says **Already monitored** instead, with a link to its monitor. One that has no monitor can be selected again to give it one: the import gives the device the template's monitor and changes nothing else about it.

When the hosts you import include SNMP ones, the import's **Monitoring** step offers **Apply each SNMP host's vendor template on its first poll (recommended)**, on by default: each imported SNMP device gets the [vendor template](#vendor-health-templates) for what its first walk reports, its health OIDs and SNMP tables, just as devices an auto import rule brings in do. A device whose vendor has no template is left as it is. Turn the switch off for a batch that should start without.

### Importing what a scan found

**Review Results** opens the scan's hosts, the ones found so far if it is still running, in a dialog that imports them in three steps:

1. **Choose devices** lists each host under the name its device will get, with its address and vendor; every host not yet added starts selected, and a host added already with no monitor can be selected too, to give it one: it then says **Gets a monitor**. Search by name, DNS name, address or vendor, or type a subnet (`10.48.11.0/24`) or an octet range (`10.48.11-12.0-255`) to list the hosts in it. **Responded** (**SNMP** or **No SNMP**) and **Name** (**Named** or **Address only**) narrow the list further. The checkbox above the list selects or clears every host shown, on every page, and only the selected hosts the list shows are imported.
2. **Monitoring** asks how often the scan's probe checks the devices, **Check every**, which becomes each device's **Polling Interval (Minutes)**, and who hears when one goes down. **Status only** imports them with a status and no monitor. **A monitor for each device** gives each one a monitor from the template you pick under **Monitor template**: a Network Device template's monitor reads the device's polls, a Ping, IP, Port or NTP template's monitor checks the device's own address from the scan's probe, on the template's schedule, and a Website, API or SSL Certificate template's monitor checks the template's URL the same way, with each device's address as its host and its scheme, port, path and query as written. Templates of other kinds cannot check a device and are not listed; **Manage templates** opens your templates in a new tab, and a template you add there is listed when you come back. Before you import, the step shows what each of the template's checks raises: an incident, an alert, or only the monitor's status. A Network Device template's checks that read an SNMP walk are listed under **SNMP devices only**, because hosts that answered ping only are pinged, not walked, until they have SNMP credentials; when every host answered ping only, those checks fold into one line. **Network device alert pack (recommended)** is offered first, and a project that does not have it yet gets it when you import. The summary beside the choices says what the import will create, including any devices your plan has no room to monitor, and counts the devices already added that get a monitor apart from the new ones.
3. **Import** counts devices and monitors apart, as each is created, found already there, or fails. When it ends, it links to what it created and lists, under the reason, every host it did not import and every device it imported without its monitor. A retry tries again only the hosts that failed, and never creates anything twice. **Stop import** stops after the host being imported and keeps what was created.

The import runs on the server and acts as you: each device and monitor is created with your permissions, and one you may not create is listed with the reason. You can close the dialog at any time: the scan's row shows how far the import has got, and **View progress** opens it again. **Import more devices** starts over with the hosts that are left. One import takes up to 5,000 hosts, so import a larger scan in parts, by subnet or by what the hosts answered. A project's imports run one at a time: one asked for while another runs waits for it.

### Running a scan again

A scan is not used up by its first run. To sweep the same range again, after new devices are installed, say, click **Run Again** on the scan's row, under when it last ran. The same scan runs again with its own target, probe, scan method and credentials, so no second scan is made: its row turns **Queued**, then **Scanning**, and the new run's results replace the ones before as they arrive. Devices you already imported stay as they are. A scan that does not repeat reads **On demand** in the list, and runs whenever you click **Run Again**.

**Run Again** is there once a run has ended, completed or failed: while a scan is queued or scanning, its progress takes the button's place, and a second run is refused. A run is refused too while the scan's probe is not connected to OneUptime, so the scan keeps its last results; start the probe, or pick another probe in **Edit**. A scan that repeats keeps its schedule: it repeats as often as before, its next run counted from when this one finishes. Running a scan takes permission to edit discovery scans; its row names who ran it last, and the audit logs record each run as theirs. An API key with that permission can run a scan too, with `POST /api/network-device-discovery-scan/<scan ID>/run`.

### How discovered devices are named

A discovered host is named by the first of these it has:

1. Its SNMP system name (`sysName`), the name the device reports for itself. A placeholder such as `localhost`, or an IP address, does not count.
2. Its NetBIOS name, the computer name a Windows or Samba host reports for itself, when the scan has **Look up Windows names (NetBIOS)** on. It keeps the case the host reports: `WB0024KDS03`.
3. Its reverse-DNS name, the PTR record the probe looks up after the sweep.
4. Its IP address.

The device's own names come first because they are the names its owners use: a Windows host called `WB0024KDS03` keeps that name even when its reverse zone calls it `wb-0024-kds03.wbhq.com`. The reverse-DNS name is kept too: **Review Results** shows it beside the address, and the device keeps it as its **DNS Name**. NetBIOS cuts a computer name to 15 characters, so a NetBIOS name that is the start of a longer reverse-DNS name (`WB-0024-KITCHEN` for `wb-0024-kitchen-display-03.wbhq.com`) gives way to the reverse-DNS name.

**Review Results** shows the name a device will get, and it gets the same name whether you import it there or an [auto import rule](#importing-automatically-with-auto-import-rules) does. The device's hostname is always its IP address. While a device's name is still the one discovery gave it, its Overview shows where the name came from as **Name Source**.

**Name devices by their short hostname** cuts a fully qualified name to its first label: `core-sw-01.corp.example.com` imports as `core-sw-01`. It applies to a reverse-DNS name and to a `sysName` that is a fully qualified hostname; anything else (`Core Switch`, `ubuntu-22.04`, an IP address) is left as it is. It only changes what devices are called, so no rescan is needed: **Review Results** and auto import rules use it the next time they name a host, and devices already imported keep their names.

A device imported from a host with a reverse-DNS name keeps the full name as its **DNS Name**, whether or not the scan uses short names. It is shown on the device's Overview, the **Devices** list search matches it, and site assignment rules match hostname patterns against it, so a `*.store-0660.corp.example.com` rule keeps placing a device whose name lost its domain. A NetBIOS name is never stored as a DNS Name: the host reports it about itself, and it is not a DNS record.

> [!WARNING]
> Label and owner rules match on the device's name. A pattern written against DNS names (`*.wbhq.com`) or full names (`*.corp.example.com`) does not match a device named by its own name or its short name. Site assignment rules also try the DNS Name, so they keep matching.

To shorten devices you already imported, select them on the **Devices** list and use **Shorten Names to Hostname**. The confirmation shows how many devices will be renamed, with examples. A device with no DNS Name keeps its full name as its DNS Name, unless that name is also its SNMP system name or is long enough to have been cut short at import. A device is skipped when another device already has its short name, when two selected devices would get the same short name, or when its name changed after you selected it. Site assignment rules run again for every renamed device; label and owner rules do not, so use [Run Now](/docs/configuration/run-rules-now) on a rule that matches device names. Existing Ping monitors keep their names, and metric series labelled with the device name start a new series under the new name.

:::details NetBIOS names: how the lookup works
Windows and Samba hosts often have no SNMP agent, so without this they are listed by a reverse-DNS name their owners may not use, or by address. With **Look up Windows names (NetBIOS)** on, the probe asks each host that has no SNMP system name for its NetBIOS name after the sweep, with an NBSTAT query to UDP 137, hosts with no reverse-DNS name first. The option is on for new scans and off for scans created before it existed; turning it on or off keeps the scan's results and takes effect the next time the scan runs. It is best-effort:

- Only hosts at private (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) and carrier-grade NAT (`100.64.0.0/10`) addresses are asked. Public addresses never are.
- Global probes never send the queries, whatever the scan says. Run the scan from a [custom probe](/docs/probe/custom-probe) inside the network, and allow UDP 137 from the probe and the replies back.
- The name keeps the case the host reports (`FILESRV01`), and is used only when it is 1 to 15 characters, a valid hostname label, and has a letter in it.
- The lookup asks at most 2,000 hosts per scan and adds up to about a minute to the end of the scan. A custom probe can raise the number of hosts with `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`. When the cap or the time limit stops it short, the scan's status message says how many hosts were not asked, and a host that does not answer keeps its reverse-DNS name, or its address, as its name.
- NBSTAT queries to many hosts can trip intrusion detection rules. Turn the option off on scans of networks where that matters, or tell your security team first.
:::

:::details When a host has no name
A host listed by its address in **Review Results** shows **No name found** and an (i) beside it. Hover over or focus the (i) to see what each way of naming it came back with:

- SNMP: the scan did not check SNMP, the host did not answer it, or it answered with no system name or one that cannot be a name, such as `localhost` or an IP address.
- NetBIOS: the option is off for the scan, the scan ran on a global probe, the address was not asked (a public address, or the host or time limit was reached), or the host did not answer on UDP 137.
- Reverse DNS: the probe's DNS server has no PTR record for the address, returned one that is not a valid hostname, did not answer in time, failed (SERVFAIL), refused the query or could not be reached; or the address was never looked up, because the scan ran out of time for name lookups or the DNS server was not answering at all.

The probe looks names up through its own DNS servers, the ones in `/etc/resolv.conf` where it runs: the host's for the bundled Docker Compose probes, the cluster's DNS for a probe in Kubernetes. They may not be the servers your workstation asks, so when a host you know has a PTR record shows no record, run `oneuptime lookup <address>` [inside the probe's container or pod](/docs/probe/custom-probe#test-from-inside-the-probe) to see what each of its DNS servers says. A lookup that times out or fails is retried once while the scan's time for name lookups lasts, asking each configured nameserver in turn (up to three), and only the first nameserver's "no PTR record" is final. When lookups still fail, the scan's status message says for how many hosts, and a rescan tries again. Names in the probe's `/etc/hosts` are used before DNS is asked.
:::

:::details Better names found later
A scan does not always find a host's best name the first time. The partial results a running scan uploads carry no names, because reverse-DNS and NetBIOS names are looked up once, after the sweep, so a host imported from them — by an auto import rule, or from **Review Results** while the scan is still running — is named by its IP address at first. A NetBIOS reply can be lost, and a host can get an SNMP agent after it was imported.

So a device that discovery named remembers where its name came from. When a completed scan of its address finds a better name — its SNMP system name or NetBIOS name instead of its reverse-DNS name, any name instead of its IP address — the device is renamed to the name an import would give it now, and its DNS Name is filled in if it has none. If another device already has that name, the device is named with its address in brackets (`FILESRV01 (10.0.0.5)`), and if that is taken too, it keeps its name. A scan changes only the device that its probe knows at the address, the one that makes a host **Already added**: another site's device at the same address keeps its name and its details, and when the probe cannot tell which of several devices it found, none of them is changed.

A name is only ever improved: a device keeps its name when its DNS record changes, or when a later scan gets no NetBIOS reply. A device with a DNS name is renamed only by a scan that finds that same DNS name at its address, so when the address now belongs to another machine (a DHCP lease that moved, say) the device does not take that machine's name. A device you renamed — on its Settings page, through the API, or with **Shorten Names to Hostname** — is never renamed by a scan, and nor is a device a [naming rule](#naming-devices-by-your-naming-convention) named. Devices imported before discovery recorded where names came from keep their names, except that one a still-running scan imported by its IP address is renamed when that scan completes.
:::

### Naming devices by your naming convention

When your devices follow a naming convention of your own — `UN1216MNUPLR01` is the menu player of unit 1216 — write it down as **naming rules** under **Network → Rules → Naming Rules**, and discovery names devices by it instead of by what it finds. A rule says which devices (an IP range, the discovered name, the MAC address, the vendor and the site, with the same conditions as every network rule) and what they are called: a **name pattern**, text with the parts that differ from device to device in curly braces.

| Placeholder | Is replaced by | Example |
| --- | --- | --- |
| `{site.code}` | The device's site's **Site Code** (set it on the site's settings) | `1216` |
| `{site}` | The device's site's name | `Unit 1216` |
| `{discoveredName}` | The name discovery found, as described above | `dmb-5` |
| `{ip}`, `{ip.1}` … `{ip.4}` | The IP address, or one of its four parts | `51` |
| `{mac}` | The MAC address, 12 digits and letters | `00050BB07FFC` |
| `{vendor}` | Who made the device | `SICOM Systems` |
| `{lookup}` | The value the rule's lookup table gives the device | `MNUPLR01` |
| `{n}`, `{nn}`, `{nnn}` | The lowest number that makes the name unique: `1`, `01`, `001` | `01` |

A placeholder can be followed by filters, one after the other: `upper`, `lower`, `first:N`, `last:N`, `digits` and `nospaces`. `{vendor|first:3|upper}` is `SIC`, and `{site|digits}` is `1216` for a site called "Unit 1216". The rule form offers each placeholder as a button and names an example device as you type.

Some conventions are a table rather than a formula: in every unit's subnet the device at `.51` is the menu player `MNUPLR01`, the one at `.151` the left screen `MNUSCR01`. Open **Lookup table** in the rule's **Name** step, choose what it is keyed by — the last part of the IP address, the IP address, the MAC address or the discovered name — and type the rows, paste two columns from a spreadsheet, or import a CSV file (**Export CSV** saves it back). Then `UN{site.code}{lookup}` names every unit's menu boards with one rule.

Rules are tried from the top of the list, and you drag them to reorder. The first enabled rule that matches a device, and has every value its pattern needs, names it. A device a rule cannot name — its site has no code, its address has no row in the lookup table — is left to the next rule. Device names are unique in a project, so a pattern with a number takes the lowest number still free — `UN{site.code}DRTPLR{nn}` counts from `01` in each unit — and one without a number whose name another device already has leaves the device under its discovered name.

Rules name a device when it is imported: from **Review Results**, from **Discovered Devices** with **Add to monitoring**, and by auto import rules. **Review Results** shows, under each host, the name it will be created under — **Will be named** `UN1216DRTPLR02` — or why a rule cannot name it, and **Add to monitoring** lists the names the same way. A device a rule names keeps the name discovery found as its **Discovered Name**, and is created in the site the site assignment rules give it, so its name and its site always agree. A later scan never renames it, even when it finds a better name. A device that still has the name discovery gave it, such as one imported by its IP address while its scan was still running, is named by the rules when a completed scan finds a better name for it.

To bring the devices you already have into line, press **Apply to existing devices** on the Naming Rules page, or select devices on the **Devices** list and use **Apply Naming Rules**. Nothing is renamed until you confirm: the preview lists every device whose name does not follow the rules with the name it would get, the devices a rule cannot name yet with the reason, and counts the devices that already follow them. Devices named by discovery or by a rule are ticked; devices whose names someone typed are listed unticked, so a name a person chose is changed only when you tick it. A device that already carries a number of its pattern keeps that number. Applying the rules takes permission to edit the naming rules and to edit every network device in the project.

### Importing Automatically with Auto Import Rules

Reviewing every scan by hand does not scale past the first few subnets. **Network → Rules → Auto Import Rules** is where you write the import down once: a rule says which discovered hosts to claim (an IP range, and optional system name, description and `sysObjectID` patterns) and, optionally, which monitor template and [OID Collection Template](#oid-collection-templates) the devices it imports get. A Network Device template's monitor reads each device's polls, a Ping, IP, Port or NTP template's monitor checks each device's own address, and a Website, API or SSL Certificate template's monitor checks the template's URL with each device's address as its host. A device the project already has gets the template's monitor too, unless it has one already: a monitor from the same template, or of the same kind checking the same thing, made for it, tied to it, bound to it or watching it. A monitor of another kind, or a Network Device monitor from another template or none, never stops it, so a device never gets the same monitor twice, and never misses the one the rule gives. A monitor the rule made still counts after someone moves it to another template or unlinks it, so the rule never makes it again. A rule marked as an exclusion claims nothing and vetoes the others: that is how printers and phones are carved out of a broad subnet rule.

Pointing a rule at another template of the same kind offers to move its devices' monitors there first, which is the recommended choice. The rule's other changes are saved at once, the monitors move on the server, each keeping its name, history, labels, owners and incidents, and the rule uses the new template once every one of them is on it, so it never gives a device a second monitor. The page shows the move's progress, with **Stop** and **Retry**. **Save Without Moving** points the rule at the new template now and leaves the monitors as they are: each device keeps its monitor and gets the new template's beside it.

A rule's **Check every** sets how often the scan's probe polls each device the rule imports, as **Check every** does when you import from **Review Results**; left empty, it is every 5 minutes. A rule with **Include Ping-Only Hosts** on also imports the hosts that answered ping only, every host an [ICMP scan](#icmp-scans) finds among them, and gives them its monitor template too: the probe pings them, so the template's checks on whether a device is up, and on the traps it sends, work for them at once, and its checks that read an SNMP walk start once the device has credentials.

Rules have no schedule of their own and need none. Enabled rules run by themselves against each scan's results as they arrive, including the partial results a long sweep uploads while it is still running, so hosts are imported within a minute of being found rather than at the end of the range. Turn on **Repeat this scan** on a discovery scan and the pair becomes a standing arrangement: the scan sweeps its range again on your interval, and every new host it finds is imported without anyone pressing anything.

Saving a rule also applies it to results the project already has: a rule you write or enable today reaches hosts discovered in the last 24 hours within about a minute, so a rule written after a scan ran is not left waiting for the scan to run again. Older results are left alone, because importing an estate discovered last month is a decision, not a side effect of saving a rule. To import what a range holds today, click **Run Again** on its scan: the new results are fresh, and the rules import them within a minute of their arriving. To import the old results as they are, use the two buttons on a rule, which reach every scan in the project, however old:

- **Dry Run** evaluates every completed scan and reports what the rule would import and monitor. Nothing is written, so it is the safe way to see what a rule would claim before you enable it on a live estate. A disabled rule can be dry-run; only a real run needs it enabled, which is why a rule created in the dashboard starts with **Enabled** off: dry-run it, then switch it on.
- **Run Rule** does the same evaluation and performs the import.

**Who may run a rule.** A run reaches every scan of the project, so pressing **Dry Run** or **Run Rule** takes permissions that reach the whole project: permission to edit the rule, to create network devices and - when the rule has a Monitor Template - to create monitors, each scoped to all resources in the project. A permission restricted to labels or to owned devices is not enough, and a team's block with labels on creating devices or monitors refuses the run. A site assignment or device label rule's **Run Now** takes permission to edit the rule and to edit network devices, reaching the whole project the same way (see [Run Rules on Existing Resources](/docs/configuration/run-rules-now#before-you-begin), which names each permission).

Large estates import in paced batches. Creating a device or a monitor runs the full pipeline — site assignment, owners, labels and, for monitors, the plan, status and status page work — so a run creates a few hundred of each at a time rather than tens of thousands at once. One press of **Run Rule** drives as many batches as the estate needs and reports the total, so a scan of 900 routers is one press. If a run stops with work left, the report says exactly how much ("Stopped at the run cap with 409 active monitors still to create"), and pressing the button again continues: hosts already imported and monitors already created are skipped, so running again never adds twice.

Devices and monitors are separate work with separate limits: a rule that gains a monitor template after its devices were imported creates no devices at all, only monitors, and its report says so.

### ICMP Scans

With **ICMP (ping)** as its **Scan method**, which a new scan starts on, a scan is a plain ICMP sweep: it pings every address in the range, reports the ones that answered, and sends no SNMP packet at all. The form has no SNMP Credentials step, so it is one page with **Start Scan** on it, and no version, community string or v3 credential is asked for or stored on the scan.

You can change the method later, on the scan's **Edit**. A changed method runs the scan again: the hosts its last run found are cleared, and devices you already imported stay as they are.

Reach for one when:

- You have no SNMP credentials for the range: a lab, a tenant network, a subnet you inherited. An ICMP scan tells you what is alive there without your first guessing a community string.
- You want an inventory sweep rather than an identity check: what answers on this range, not what model it is. It is also the faster of the two, because it skips the SNMP probe and its per-host timeout on hosts that answer ping but will not talk SNMP to you.

Two things to know before running one:

- The probe needs a runtime that permits ICMP. The sweep pings with `fping`, one process for thousands of addresses, and gives each address the two echoes a second apart that `ping` would. When `fping` is missing or fails, it runs the operating system's `ping` once per address instead, which costs the probe more CPU. Both need the `NET_RAW` capability, or a `net.ipv4.ping_group_range` that includes the probe's user (`fping` from version 5.2). OneUptime's own deployments have one or the other: `docker-compose.base.yml` adds the capability, the Helm chart sets the range, and the probe image has both programs. A failure here usually means that a hardened Kubernetes `securityContext` keeps the probe from pinging, or that a custom probe image left out both `fping` and `ping`. An ICMP scan then has nothing left to try, so it fails with a message that says so, rather than reporting an empty range. If ping stops working partway through, the scan keeps the hosts it already confirmed and says the range was not fully checked.
- Everything it finds imports as a probe-polled device with no credentials, pinged by the scan's probe from its first poll. Add credentials, on the device or as a profile on it or its site, whenever you have them, and the probe starts walking the device too.

An ICMP scan finds only hosts that answer ICMP echo. Hosts that drop ping (Windows hosts by default, and often management VLANs) stay invisible to it even when they answer SNMP. An SNMP scan covers that case: when its ping pass finds no SNMP responder at all, it goes back and asks the silent addresses over SNMP as well. So if you expect managed devices in a range and an ICMP scan comes back empty, change its **Scan method** to **SNMP**.

## Alerting

Polling gives you status, inventory and charts. Incidents, alerts and pages need a monitor, and there are two ways to get one: an alert policy that keeps a monitor on every device of a set, or a monitor you create for one device.

### Alert Policies

**Network → Settings → Alert Policies** is where a fleet's alerting is written down once. A policy says which devices (a scope of sites, device roles and labels) and what they are alerted on (a Network Device monitor template), so "every warehouse switch raises an incident when it goes unreachable" is one row rather than two hundred monitors.

```mermaid title="What an alert policy keeps"
flowchart TB
    Scope["Scope: sites, roles and labels"]
    Template["Network Device monitor template"]
    Match["Every probe-polled device<br/>that matches the scope"]
    Monitors["One monitor per device,<br/>named after it"]
    Alerts["Incidents and alerts"]
    Scope --> Match
    Match --> Monitors
    Template --> Monitors
    Monitors -->|"Criteria met"| Alerts
```

OneUptime then keeps one Network Device monitor per matching device, made from the template, as devices are added, moved between sites, re-labelled, archived and removed; the two-hundred-and-first switch is covered the moment it is discovered. A change to a few devices is applied at once, and a sweep every five minutes brings larger changes in, such as moving a thousand devices into a site.

- **Scope** is AND across kinds and OR within a kind: a device must match the sites and the roles and the labels, where "in site A or site B" is met by either. An empty kind matches everything, so a policy with every kind empty covers every device in the project, and the table says **All devices** against it.
- Only probe-polled devices that have a probe are covered. A device on the bound-monitor override has a monitor of its own already, and an archived device is left alone.
- Provisioned monitors are named after the device and kept in step with the template: edit the template's criteria and every monitor follows; edit a provisioned monitor by hand and the next sync overwrites it. Disabling a policy stands its monitors down without deleting them; deleting a policy deletes the monitors it provisioned.
- What someone switches by hand stays that way. A provisioned monitor that someone turned off stays off until someone turns it on, whatever changes in the policy or on the device: enabling a disabled policy again turns on only the monitors that disabling it turned off. One that someone turns on while the policy is disabled keeps running.
- A provisioned monitor that someone moves to another template, or unlinks from the policy's template, is theirs from then on: the policy lets it go, never replaces or deletes it, and gives its device no other monitor. See [Monitor Templates](/docs/monitor/monitor-templates).
- Pointing a policy at another template moves its monitors there instead of replacing them. Before it saves, the form says how many monitors move: each takes the new template's criteria, interval and probe agreement, keeps its name, history, labels, owners and incidents, and stays the policy's. The move runs on the server, its progress shown on the page, and a monitor someone moved or unlinked meanwhile is left as they chose.
- A template can back one policy only, and cannot at the same time be picked by an auto import rule, because a provisioned monitor belongs to one device and one template. The form refuses those choices with a sentence. A policy outlives its template: it keeps its name and scope, provisions nothing until another template is picked, and shows with no template in the table.

> [!IMPORTANT]
> Every monitor a policy provisions counts towards your plan. A policy over a large estate is a lot of monitors from one save, so the recommended policy's confirmation names the project's device count before it creates anything.

The table's **Covered Devices** column reads **Not counted yet** until the policy's first sync, and **Last Sync** says when that was, or why it failed.

With no policies yet, the page offers **Create the recommended policy**: a **Network device alert pack (recommended)** monitor template, carrying the [recommended alert pack](#recommended-alert-pack), and an **Alert on every device** policy that applies it to the whole project. The template is found again by a marker in its description, so the action never creates a second copy, and it is a monitor template you can also use for monitors you create yourself. Narrow the policy's scope afterwards if the whole project is too much.

### One device at a time

Open the device's page and click **Create Monitor** on the **Monitors alerting on this device** card. The monitor form opens with the Network Device type and the device picked, and the [recommended alert pack](#recommended-alert-pack) filled in: review it, set severities and on-call policies, and save.

Most switches, routers, firewalls and printers also serve a web UI on their own address. **Monitor web UI**, on the same card, opens a **Website** monitor of it: `https://` on the device's address, with **Allow self-signed certificates** on, as a device's web UI almost always has one, checked from the device's own probe and named after the device. Change the URL if the UI answers on `http`, on another port or under a path, then save. The card lists the monitor as long as its name has the device's name in it and its URL is on the device's address; it does not change the device's status.

To create one from **Monitors** instead:

1. Go to **Monitors** and click **Create Monitor**.
2. Select **Network Device** as the monitor type.
3. Pick the network device to alert on. Everything about collecting data — hostname, credentials, schedule, interface walks, health OIDs — comes from the device; the monitor only chooses what to alert on, through its criteria.

A Network Device monitor has no interval of its own: it is evaluated every time the device's poll results arrive, and every time a trap from the device arrives.

When the polls stop, the monitor is still evaluated. Once a device has gone three polling intervals, and at least ten minutes, without a poll, its monitors are evaluated as a poll that could not reach it, once each time the polls stop (a check looks every five minutes): a criteria that matches **SNMP Device Is Online** or **Device Is Reachable (ICMP)** being False, such as **Device unreachable**, fires, and the incident says why no poll came, for example that the probe is down or that the device has no probe. A device with polling turned off, or on the [bound-monitor override](#the-bound-monitor-override), is left alone. The next poll evaluates the monitor as usual. A probe that is behind is not a device that is down, though: it polls the devices that have waited longest first and the rest wait their turn, so while a device's probe is connected and behind, the device may go as much longer without a poll as the probe is behind, plus five minutes. With its probe 20 minutes behind, a device polled every 5 minutes has 40 minutes. Until then its monitors keep the status of their last poll and page nobody, and the poll that reaches the device evaluates them, so a device that is down opens its incident then. A device that goes longer than its probe's backlog explains is evaluated as unreachable, and the incident says the backlog does not explain the wait. The first time a probe holds back its devices' monitors while it is behind, its owners, or the Project Owners when it has none, are told once, as they are when it disconnects, with how far behind it is and how many of its devices wait. To page someone whenever a probe falls behind, use a Probe Status monitor. A probe that is disconnected is not behind: its devices are evaluated as unreachable after three polling intervals, as above.

A monitor you make for a device is tied to it: one you create from the card, and one you create from **Monitors** on the address of a device its probes know, found as a scan's hosts are: a device they poll, or else the one at that address in a site where they poll devices or are the default probe. Probes that poll nothing and are no site's default probe tie it only to a device in no site that is the only one in the project at the address, so a monitor is never tied to another site's device by guesswork. In any other case, pick the device under **Network Device** in the form's **More fields**, or change it later on the monitor's **Details** card. **Add Existing Monitor**, on the device's card, ties one you made before. A tied monitor is listed on the device's pages, what it raises is linked to the device, and an import or an auto import rule counts it, so the device never gets a second monitor like it. **Remove**, on a tied monitor's row, unties it once you confirm: it is no longer listed on the device, what it raises from then on is not linked to the device, and imports and auto import rules stop counting it. The monitor itself keeps checking, unchanged. A monitor the device lists for another reason, such as one an import made for it or the monitor it is bound to, has no **Remove**. When a monitor's probes change, OneUptime works its tie out again the same way. A monitor tied to no device is tied to the device its probes now see. A tie OneUptime made moves to that device, or comes off when they see none or cannot tell two apart. A tie you set or took off stays as you left it, and so does one made before OneUptime began to record who set it. Each change is written on the monitor's feed. Under the device's own monitors, its card lists the monitors that check its address but are tied to no device. **Add** ties one whose probes see this device. One whose probes cannot tell it from another device at the address, or poll no device and are no site's default probe, says why and names the other devices: if it checks this device, tie it with **Add Existing Monitor**.

### A device's incidents and alerts

An incident or an alert can be about a network device. Pick the device under **Other Affected Resources** when you declare an incident or create an alert, or let a monitor link it: what a monitor raises is linked to the device it reports on — the device a Network Device monitor watches, the device bound to the monitor, the device a discovery import made the monitor for, and the device a monitor you made is tied to.

The device's **Incidents** and **Alerts** pages, under **Activity** in its menu, list what is linked to it, and the menu and the device's overview count the open ones. **Declare Incident** and **Create Alert** on those pages start with the device picked.

### Custom Field Defaults

If your project defines monitor custom fields — vendor, configuration item, owning service, whatever your CMDB needs — a monitor template can fill them in. Open the template from **Monitors → Settings → Templates** and set its **Custom Field Defaults**.

Every monitor made from that template afterwards carries those values: those you create with **Create Monitor from Template**, and those an auto import rule or an alert policy creates when a [discovery scan](#discovering-devices-with-a-network-scan) brings in a thousand devices at once.

- A field left blank on the template is not a default: each monitor keeps answering it for itself, so a template can default the vendor across a switch fleet while the configuration item stays per device.
- Defaults apply when a monitor is created, not to monitors that already exist. **Sync Custom Fields to Linked Monitors**, on the same card, pushes them onto the existing monitors. It overwrites the fields the template defaults, including values typed in by hand, and its confirmation names those fields first; fields the template leaves blank are never touched.

A plain **Sync from Template** leaves custom fields alone: pushing criteria or an interval never rewrites the values on your monitors.

## Criteria

Criteria check each poll result and trap, and open incidents or alerts.

### Available Filter Types

| Filter type | What it checks | On a ping-only poll |
| --- | --- | --- |
| SNMP Device Is Online | Whether the device is reachable, by ping or SNMP: the same verdict as its status. Despite its name, a device that answers ping is online while its SNMP fails. | Evaluated |
| Device Is Reachable (ICMP) | Whether the device answered its probe's ping on this poll, whatever SNMP did. | Evaluated |
| ICMP Response Time (in ms) | The average round trip of the poll's ping. No verdict on a poll whose ping got no echo back. | Evaluated |
| ICMP Packet Loss (in %) | The share of the ping's echoes the device did not answer. | Evaluated |
| SNMP Walk Is Succeeding | Whether the last SNMP walk succeeded. False is the "SNMP failing" state: reachable, but interfaces and inventory have stopped refreshing. | Not evaluated |
| SNMP Response Time (in ms) | The walk's response time in milliseconds, never the ping's. | Not evaluated |
| SNMP OID Value | The value one OID returned. | Not evaluated |
| SNMP OID Exists | Whether an OID returns a value. | Not evaluated |
| SNMP OID Rate (per second) | How fast a counter OID grew, per second, since the previous poll: a counter only grows, so alert on this, not on its value. No verdict until it has been read twice. | Not evaluated |
| SNMP Interface Is Down | True when an administratively enabled interface is operationally down, or when the device no longer lists the interface the criteria names. | Not evaluated |
| SNMP Interface Utilization (in %) | The busiest interface's link utilization. | Not evaluated |
| SNMP Interface Errors (per second) | The worst interface's error rate. | Not evaluated |
| SNMP Fibre Channel Counter (per second) | One Fibre Channel counter of a SAN switch's ports — CRC errors, discards, credit loss and the rest — per second, on the worst port in scope; `*` raises one alert per port. | Not evaluated |
| SNMP Transceiver Not Detected | True when a port that had an optic has not reported one for two polls in a row, while the port is enabled. | Not evaluated |
| SNMP Transceiver Past Alarm Threshold | True when an optic's reading is at or past an alarm threshold the device reports, or the device flags a loss of signal or a transmitter fault. | Not evaluated |
| SNMP Transceiver Past Warning Threshold | The same at the warning thresholds; an optic past an alarm threshold counts too. | Not evaluated |
| SNMP Transceiver RX Power Drop (in dB) | How far an optic's received power is below its best daily average of the last 30 days. | Not evaluated |
| SNMP Transceiver Reading | One reading — RX or TX power (dBm), temperature (°C), supply voltage (V) or bias current (mA) — against a value of your own, for devices that report no thresholds. Met when any lane of any optic in scope matches. | Not evaluated |
| SNMP Table Value | One column of an [SNMP table](#snmp-tables), row by row. Met when any row in scope matches; Row `*` raises one alert per row. | Not evaluated |
| SNMP Table Row Is Unhealthy | True when a row in scope has a status outside its column's healthy values. Row `*` raises one alert per row. | Not evaluated |
| SNMP Table Row Count | How many rows a table, or the rows in scope, has. | Not evaluated |
| SNMP Trap Received (Trap OID) | Met when a trap with the given OID arrives from the device. | Trap-driven |
| SNMP Trap Varbind Value | The values a trap carries, or one varbind of it. | Trap-driven |

On a poll where no walk ran, the criteria marked "Not evaluated" return no verdict rather than a failing one. A criteria that opens an incident when the SNMP response time is too high cannot fire on a device that is only pinged, so a ping-only device watched by walk-based criteria never raises a false alarm. A poll that could not read the device's interfaces or a table, or got no answer over SNMP, gives no verdict on them either: an incident that is open for one of them stays open until a poll reads it again.

The ICMP checks read the ping every poll already sends from the device's probe, beside its SNMP walk, so they need no Ping monitor and no probe update. They can be judged over a stretch of time, like the response time checks. A poll from a probe too old to ping has no verdict on them.

The interface checks need **Walk Interfaces** on in the device's polling settings, which it is by default. The OID checks read the device's configured health OIDs. Administratively disabled interfaces are down on purpose and never count as failures.

**SNMP Interface Utilization (in %)** also takes **Anomalously High**, **Anomalously Low** and **Anomalous**, with a **Sensitivity** and a **Baseline Window** as on a [Metrics monitor](/docs/monitor/metrics-monitor). Each interface in scope is compared with its own utilization at the same hour of the week on earlier days, as this step of the monitor polled it, so a backup link that runs full every night is judged by its own nights, not by the quiet ports beside it. The incident or alert names the interface furthest outside its range, and how many more are outside theirs. An interface is still learning, and raises nothing, until that hour of the week has two weeks of its history.

Utilization polled before each step kept its own history belongs to no step. A monitor with one step reads it as its own, so it does not learn again; a monitor with several steps leaves it out, and each step learns from its own polls. An interface's history reaches back as long as monitor metrics are kept, 30 days unless a self-hosted installation changes that. If they are kept for under two weeks, a monitor with one step compares each interface with the range of all its interfaces together, and a monitor with several steps stays learning.

SNMP table criteria pick a table, a column (for SNMP Table Value) and a row scope. Empty judges every row as one combined alert; `*` raises a separate alert for every row, each resolving on its own and named after its row; anything else names one row by its name or index. Numbers compare as numbers, and text compares against both the raw value and its label, so Not Equal To `active` and Not Equal To `1` both catch a Sophos tunnel that is down. A table whose walk failed on this poll is not evaluated rather than read as empty, and table criteria judge the current walk only, not a stretch of time.

Transceiver criteria are scoped like the interface checks: empty judges every optic as one combined alert, `*` raises a separate alert for every port with an optic (each resolving on its own and named after its port), and anything else names one port by its name or alias. They judge the device's [transceivers](#transceivers) as of this poll, which already carry their history — how many polls an optic has been missing, a month of received power — so they are not evaluated over a stretch of time either. A poll whose transceiver read failed leaves them judging the last good read, so an open alert does not resolve on a poll that could not look.

### A new monitor's criteria

A new Network Device monitor starts with three criteria. They are checked in order, and the first that matches sets the monitor's status:

| Criteria | Matches when | Status | Raises |
| --- | --- | --- | --- |
| Offline | The device answers neither ping nor SNMP: **SNMP Device Is Online** is False. | Offline | An incident |
| SNMP is failing | The device answers ping, **Device Is Reachable (ICMP)** is True, while its walk fails, **SNMP Walk Is Succeeding** is False. | Online | An alert, at the project's warning severity |
| Online | The device answers ping or SNMP. | Online | Nothing |

SNMP failing is not offline. A changed community string, a stopped SNMP agent or an ACL stops the walk on every device it touches, while each of them still answers ping and forwards traffic. One credential problem across 3,000 switches is 3,000 alerts that say SNMP is failing, with one thing to fix, rather than 3,000 devices down on your status pages. The alert resolves on the first poll whose walk succeeds.

The SNMP is failing criteria sets the status to Online itself, so a device that was offline for a poll and came back with SNMP still failing reads Online on that poll, with the alert.

Offline asks for both to fail, not for the ping alone, because gear behind an ACL that drops ICMP from the probe still answers SNMP, and is up. If every device you watch answers ping, you can make **Device Is Reachable (ICMP)** being False your Offline instead, and add **ICMP Response Time (in ms)** or **ICMP Packet Loss (in %)** criteria for a slow or lossy link. A device that is only pinged is never told its SNMP is failing: with no walk, that criteria is not evaluated.

Monitors made before this keep the criteria they have. To give one the new criteria, add it on the monitor's criteria form, or on the template its monitors are made from and use **Sync from Template**.

### Recommended Alert Pack

Click **Add Recommended Alerts** on the criteria form to add a prebuilt set of criteria: the alerts most network operators want, without building them by hand each time. The pack is filled in when you create a monitor from the device's page, and it is what the recommended alert policy's template carries.

| Criteria | Fires when | Creates |
| --- | --- | --- |
| Device unreachable | The device stops answering ping and SNMP. | Incident |
| SNMP walk failing | The device answers ping but its SNMP walk is failing. It keeps the monitor online. | Alert |
| Interface down | An administratively enabled interface goes operationally down. | Incident |
| Interface saturated | An interface runs above 80% utilization. | Alert |
| Interface errors | An interface logs more than 1 error per second. | Alert |
| Transceiver not detected | An optic is no longer detected in a port that is still enabled, for two polls in a row. | Alert |
| Transceiver past its alarm threshold | An optic's reading is past an alarm threshold the device reports, or the device flags a loss of signal or a transmitter fault. | Alert |
| Transceiver RX power dropping | An optic receives at least 2 dB less light than on its best day of the last 30. | Alert |

When the device walks [SNMP tables](#snmp-tables) that declare healthy values, the pack also adds one **SNMP Table Row Is Unhealthy** criteria per such table, with Row `*`: an incident per row for tunnels, routing neighbours and a controller's access points ("IPsec Tunnels: row unhealthy", or "Access Points: row unhealthy" for an access point gone from its controller), and an alert per row for hardware tables and radios.

SNMP walk failing is an alert rather than an incident on purpose: the device is not down, so waking somebody at 2am for it would be wrong, but its inventory has stopped refreshing and somebody should fix the credentials. It never fires on a ping-only device, because the criteria is not evaluated when no walk ran, nor on a device that answers nothing, which is **Device unreachable**: it checks **Device Is Reachable (ICMP)** too.

It also sets the monitor's status to online when it matches. Its alert resolves on the first poll whose walk succeeds.

The pack's other alerts change no status, and a criteria that changes no status decides none: the status comes from the criteria that change it, Device unreachable, Interface down and the tables' incidents, and when none of them matches the monitor is on its default status, online. So a device that missed a poll and came back with a port above 80%, a port logging errors, an optic past its threshold or a fan failed is online on that poll, with the alert open. It used to stay offline for as long as any of those alerts kept matching, its incident resolved and its status page red: only the first criteria that matched decided the status. Monitors made from the pack before need no change for this. To keep **SNMP walk failing** quiet on a device that answers nothing, add **Device Is Reachable (ICMP)** is True to that criteria on a template or monitor made from the pack before, then use **Sync from Template** on the template's monitors; an alert policy's monitors follow its template on their own.

Each of the pack's criteria checks something of its own, so each opens its own alert or incident, whatever else matches on the same poll: a port above 80% and a port logging errors on one poll are **Interface saturated** and **Interface errors**, two alerts, each resolving when its own problem clears. A criteria you add that checks the same thing as one of the pack's with another threshold, such as a critical band above 95% for **Interface saturated**, is a band of it: the device or port gets one alert, from whichever of the two comes first in the list.

The three transceiver criteria raise one alert per port (`*`), and are alerts rather than incidents for the same reason: a dark optic already takes its interface down, and Interface down pages for that, while these say why, or warn before it happens. 2 dB is about a third of the light gone: well past the few tenths of a dB a healthy link wobbles by from day to day, and early enough to clean a connector before the link loses its margin. None of them can fire on a device that reports no optics.

After adding the pack, pick severities and on-call policies for each criteria as usual; the thresholds are editable like any criteria you build yourself.

## SNMP Traps

Polling catches a problem on the next poll; traps catch it in seconds. Every probe runs an SNMP trap receiver that takes v1, v2c and v3 traps and informs and forwards them to OneUptime. It acknowledges each inform it takes, so the device stops sending it again.

```mermaid title="From a trap to an incident"
flowchart TB
    Device["Network device"]
    Probe["Probe's trap receiver<br/>UDP 162"]
    Match["OneUptime matches the<br/>source IP to a device"]
    Monitors["The device's Network<br/>Device monitors"]
    Incident["Incident or alert"]
    Device -->|"Trap"| Probe
    Probe -->|"Forwarded"| Match
    Match --> Monitors
    Monitors -->|"Criteria met"| Incident
```

### Enabling the Trap Receiver

The receiver is on by default and listens on UDP 162. Configure it on the probe with environment variables:

| Environment variable | Description | Default |
| --- | --- | --- |
| `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Set to `false` to turn the trap receiver off. | `true` |
| `PROBE_SNMP_TRAP_RECEIVER_PORT` | The UDP port the receiver listens on. | `162` |
| `PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE` | How many traps it forwards per minute before dropping the rest. | `300` |
| `PROBE_SNMP_ENGINE_ID` | The probe's SNMPv3 engine ID, in hex (5 to 32 octets). Set it only to keep the engine ID of a receiver this probe replaces. | Derived from the probe's ID |

The limit is for all devices together. Once it is spent, a device that sent less than a tenth of it still gets its traps through, up to as many again for all such devices, so one noisy device does not silence the others. The probe drops the rest and logs how many, and which address sent the most. It does not acknowledge an inform that it drops, so the device sends it again.

With host networking, which every setup on the [Custom Probes](/docs/probe/custom-probe) page uses, the probe takes traps at the host's own address. Without it, publish the UDP port so traps can reach it:

```bash
docker run ... -p 162:162/udp oneuptime/probe
```

Outside Docker, a port below 1024 needs elevated privileges: run the probe with them, or set `PROBE_SNMP_TRAP_RECEIVER_PORT` to a port above 1024 and send your devices' traps there. A failed bind is logged and never affects polling. The probe's page names a port it cannot open, and the probe tries again every 30 seconds.

`probe-1`, the probe a self-hosted OneUptime runs with Docker Compose, uses the server's own network and takes traps on its port 162. When another program on the server holds that port, set `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT=1162` in `config.env`, run `npm start`, and send your devices' traps to port 1162. `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED=false` turns its trap receiver off.

Then point your devices' trap destination at the probe; on Cisco IOS, for example:

```text
snmp-server host <probe-ip> traps version 2c <community>
```

### SNMPv3 Traps and Informs

An SNMPv3 trap is signed, and usually encrypted, with a user's keys, so a probe takes one only from a user it knows: the SNMPv3 credentials of the devices assigned to it, and the default credential profile of each site whose **Default Probe** it is. Each device's own SNMP credentials, its credential profile and its site's default all count, so a device polled over v2c can still send its traps as the site's SNMPv3 user, and a device not added yet can send its traps as its site's. Nothing is set up on the probe:

1. Give the device, its credential profile or its site the SNMPv3 user the device sends its traps as: user name, security level, and the authentication and privacy protocols and passphrases (see [SNMP Credentials and Credential Profiles](#snmp-credentials-and-credential-profiles)).
2. Point the device's SNMPv3 traps at the probe. On Cisco IOS, for example:

   ```text
   snmp-server group TRAPS v3 priv
   snmp-server user san-monitor TRAPS v3 auth sha <auth-passphrase> priv aes 128 <priv-passphrase>
   snmp-server host <probe-ip> traps version 3 priv san-monitor
   ```

OneUptime hands each probe its SNMPv3 users every thirty seconds, so a credential changed, a profile changed or a device moved to another probe is taken within a minute, while the receiver keeps listening. The credentials stay encrypted at rest, as they do for polling, and the probe keeps them in memory only and never logs them.

Each user comes with the addresses of the devices that carry it, and the probe tries the users of the devices at a trap's source address first, then the others, at most 64 users of one name per trap. A device added by its DNS name brings the address its name resolves to, looked up again every five minutes, so its user is tried first however many devices share its user name, as a fleet-wide user with a passphrase per site does.

**Which keys reach which probe.** A probe is handed exactly these SNMPv3 users, and no others:

| Credentials | Handed to |
| --- | --- |
| A device's own SNMPv3 credentials | The probe the device is assigned to. |
| The credential profile a device names | The probe the device is assigned to. |
| A site's default credential profile | The probe of each device at the site, and the site's own **Default Probe**, even before a device at the site is added. |

A project's other credential profiles, another site's default, and the default of a site that only inherits its probe from a parent site reach no probe. One project's users never reach another project's probe. A global probe is handed the users of every project that uses it, each with the projects that hold it, and a trap signed with one is kept only in a project whose own credentials signed it: one project's devices never get another project's traps, whatever address they send from.

The receiver takes the protocols polling uses: MD5, SHA-1, SHA-256 and SHA-512 authentication, and DES, AES-128 and AES-256 privacy. A trap must come with at least the security its user is set up for: an authPriv user's traps are refused if they arrive unauthenticated or unencrypted.

**Traps, informs and the probe's engine ID.** A trap is authenticated with the device's own SNMP engine ID, so there is nothing to set up. An inform is authenticated with the probe's engine ID, which most devices discover by themselves. Some need it typed in: on Cisco IOS, enter `snmp-server engineID remote <probe-ip> <engine-id>` before you create the user. Open **Monitors → Settings → Probes** and pick the probe: its **SNMP Traps** card shows the engine ID to copy. A global probe's is in the **SNMPv3 Engine ID** column of the **Global Probes** list there, and on the **Logs** page of each device on it. It is derived from the probe's ID, so it stays the same across restarts, upgrades and replicas of the probe; set `PROBE_SNMP_ENGINE_ID` to choose another.

Informs are acknowledged, v2c and v3 alike. An inform sent again because its acknowledgement was lost is acknowledged again, and recorded once.

**The time window.** Like Net-SNMP's `snmptrapd`, the receiver refuses a trap whose engine boots and time go back past the device's last trap by more than 150 seconds: a replayed or delayed copy, or a device that restarted without counting the restart in its engine boots. An inform must be within 150 seconds of the probe's own time.

**Refused SNMPv3 traps** are never forwarded, and nothing they carried is kept or logged: only where they came from, the user they were sent as and why. The probe's **SNMP Traps** card lists the last day's, such as "12 SNMPv3 traps from 10.20.0.5 failed: unknown user “san-monitor”", each with the devices it came from, linked to their pages, and what to change. It names only the devices you may read, so someone who may read the probe but not its devices sees each refusal by its address. A device's **Overview** and **Logs** pages say the same of the traps that came from the device: from its hostname, from one of its **Other Addresses**, or from the address its DNS name resolves to, which OneUptime looks up as it matches traps to devices. There, an inform sent to another engine ID shows the probe's engine ID with it, to copy. A trap taken from that address as that user clears it.

A probe that runs several replicas has a trap receiver in each, and each sees only the traps that reach it. The card shows all of them together: the refusals of every replica, counted across them, when any of them last took a trap, and why one cannot listen, if one cannot. A replica that stops reporting, such as a pod that was replaced, drops out within two minutes.

A global probe serves many projects, so it has no such card. What it refuses is split by project as it arrives, and each project sees only the refusals from its own devices' addresses, typed in or resolved from their DNS names, on those devices' pages. A refusal from an address no device on the probe has, or that devices of more than one project have, however each has it, is shown to no project: a DNS name that resolves to an address another project's device has shows the refusal to neither. A trap sent as a user name your project does not have reads as an unknown user, whatever else the probe found, as that is what your project would change.

| Reason | What to change |
| --- | --- |
| Unknown user | No device on the probe has an SNMPv3 user of that name. Add it to the device's credentials, its credential profile or its site's default, or correct the name on the device. |
| Wrong authentication passphrase or protocol | Make the device's authentication passphrase and protocol the same as OneUptime's for that user. |
| Wrong privacy passphrase or protocol | Make the device's privacy passphrase and protocol the same as OneUptime's for that user. |
| Outside the time window | The device's engine clock went back. Its traps are taken again once it counts a restart in its engine boots. |
| Sent to another engine ID | An inform was sent to another engine ID than the probe's. Give the device the probe's engine ID. |
| Less security than the user is set up for | Set the device's trap security level to the one OneUptime has for the user. |

In the trap history an SNMPv3 trap says what arrived, beside its OID and varbinds: version 3, the user it was authenticated as, whether it was encrypted too, and the engine ID of the device that sent it.

### How Traps Map to Monitors

Traps are matched through the device inventory:

1. A trap arrives at a probe's receiver, which waits up to a second for others and forwards them to OneUptime together, in the order it received them.
2. OneUptime looks for the network devices assigned to that probe whose hostname, or one of whose **Other Addresses**, is the trap's source IP address, or whose DNS name resolves to it.
3. The trap is logged in the device's trap history, and every Network Device monitor on a matching device evaluates it against its criteria, typically an **SNMP Trap Received (Trap OID)** filter. On a self-hosted server with telemetry ingestion switched off (`DISABLE_TELEMETRY_INGESTION=true`), traps are not logged, but the monitors still evaluate them and raise incidents and alerts. A trap's log passes the project's [drop filters and scrub rules](/docs/telemetry/drop-filters-and-scrub-rules) and its [log pipelines](/docs/telemetry/log-pipelines) as every log does; the monitors evaluate the trap itself, also when its log is dropped.

Matching is by address, not by credentials, so a ping-only device can still receive v1 and v2c traps: a device you hold no read credentials for can still send them. An SNMPv3 trap also needs the user it is signed with (see [SNMPv3 Traps and Informs](#snmpv3-traps-and-informs)), and is then matched by its address too, and by who signed it when devices share the address. Register the device with the address it sends traps from, or add that address to its **Other Addresses** on its **Settings** page. SNMPv1 generic traps (coldStart, linkDown, linkUp and so on) are turned into their standard SNMPv2 notification OIDs, so linkDown matches trap OID `1.3.6.1.6.3.1.1.5.3` whatever the SNMP version.

A device added by its DNS name is matched by the address its probe last polled it at, and by the address its name resolves to, which OneUptime looks up with the server's own resolver when no device has the trap's address as its hostname or among its **Other Addresses**. It looks up a probe's names two at a time, so the rest of the server never waits for them. Each answer is kept for five minutes and then looked up again in the background while it still counts, and while DNS does not answer, the last answer goes on counting for up to a day. A name that gets no answer is asked again after thirty seconds. A trap that may be from a device whose name has had no answer yet waits for that answer for up to ten minutes, and the traps after it from the same address wait behind it, so they are evaluated in order. Syslog messages and flow records the probe forwards are matched the same way, but wait at most five seconds; names not answered by then keep resolving, for those that follow.

**Devices that send from one address.** Some devices send their traps from an address they share: blades from their chassis's management address, cluster members from a virtual address, devices behind a NAT. A v1 or v2c trap carries nothing but that address, and goes to every device that has it, so a monitor of each of them can open an incident. An SNMPv3 trap is signed, and goes to the device it came from. Of the devices that have its address, it goes only to those of a project whose credentials signed it, then to the one whose polls read the engine ID it was sent from, then to the one that carries the credentials that signed it. A device's **Overview** shows its own **SNMPv3 Engine ID** once a poll reads it, whatever SNMP version the device is polled with: an SNMPv3 poll learns it from the device's agent, and a v1 or v2c poll asks the agent for its `snmpEngineID` over the device's community or, when the community's view leaves it out, by SNMPv3 engine discovery at the device's address, which needs no credentials. Only a device's own poll sets it, never a trap. So give each device its own SNMPv3 user, or let its polls read its engine ID: devices that share a site's default user are told apart once all but one of them have been polled. A trap nothing tells apart goes to every device that has the address, as a v2c trap does.

**A device not added yet.** A trap from an address that is no device's is kept as from an unknown source, and the network's **Events** page lists the address under **Sending syslog or SNMP traps, not a device yet**, whether the trap is an event or a vendor's own trap that is in Logs only. **Add as device** there, or on its event, opens with the address and the probe filled in. On a project's own probe every such trap is kept. On a global probe only an SNMPv3 trap signed with one project's credentials is kept, in that project, while it has a device on the probe or a site whose Default Probe it is: a v1, v2c or unauthenticated trap could be anyone's, and is kept nowhere. A trap signed with a site's default credential profile fills in that site too, so the new device is polled by the site's Default Probe with that profile, as its neighbours are.

#### Example: raise an incident on linkDown

- **Filter Type**: SNMP Trap Received (Trap OID)
- **Filter Condition**: Equal To
- **Value**: `1.3.6.1.6.3.1.1.5.3`

The filter also offers Contains, Starts With and Ends With, so one criteria can match a family of enterprise traps by OID prefix.

#### Example: tell apart events that share one trap OID

Some vendors send every event as the same trap and put the event in a text varbind: every Sophos Firewall notification is `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`) with the message in `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Combine the two in one criteria:

- **SNMP Trap Received (Trap OID)**: Equal To `1.3.6.1.4.1.2604.5.1.8.1.1`
- **SNMP Trap Varbind Value**: varbind OID `1.3.6.1.4.1.2604.5.1.8.1.2`, Contains `IPSec`

A negative filter (Not Contains, Not Equal To, Is Empty) is met only when no varbind in scope matches its positive form. Leave the varbind OID empty to search every varbind the trap carries.

## Template Variables for Alerts

Incident and alert templates on a Network Device monitor can use these variables:

| Variable | Description |
| --- | --- |
| `{{isOnline}}` | Whether the device is reachable by ping or SNMP (true or false) |
| `{{responseTimeInMs}}` | The SNMP walk's time in milliseconds |
| `{{failureCause}}` | The error message when the SNMP walk failed |
| `{{isTimeout}}` | Whether the SNMP walk timed out (true or false) |
| `{{oidResponses}}` | The OID responses, as an array |
| `{{OID_NAME}}` | One OID's value, by its name: `{{sysUpTime}}` |
| `{{sysName}}` | The device name from the SNMP system group |
| `{{sysDescr}}` | The device description from the SNMP system group |
| `{{sysObjectId}}` | The vendor's enterprise OID (the device's fingerprint) |
| `{{sysLocation}}` | The device location from the SNMP system group |
| `{{downInterfaces}}` | The interfaces that are administratively up but operationally down, each with `name`, `alias` and `interfaceIndex` |
| `{{interfacesTotal}}` | How many interfaces were walked |
| `{{interfacesUp}}` | Interfaces that are administratively and operationally up |
| `{{interfacesDown}}` | Interfaces that are administratively up but operationally down |
| `{{interfaceWalkFailure}}` | The error message when the interface walk failed |
| `{{trapOid}}` | The trap OID, on checks a trap triggered |
| `{{trapSourceIp}}` | The address the trap came from, on checks a trap triggered |
| `{{trapVarbinds}}` | The varbinds the trap carried, each with `oid` and `value` |
| `{{trapInterface}}` | The interface a trap is about: the name it carries, or the one the device's walk recorded for its index |
| `{{trapAlarmCounter}}` / `{{trapAlarmDirection}}` | On an RMON alarm (an MDS port-monitor alarm), the counter that crossed its threshold, and `rising` or `falling` |
| `{{trapAlarmValue}}` / `{{trapAlarmThreshold}}` | On an RMON alarm, the counter's value and the threshold it crossed |
| `{{tables.<key>.rowCount}}` | The rows walked in an [SNMP table](#snmp-tables), by its key: `{{tables.ipsec_tunnels.rowCount}}` |
| `{{tables.<key>.unhealthyRowCount}}` / `{{tables.<key>.unhealthyRows}}` | The rows with a status outside their healthy values, each with `name`, `index` and `values.<column>` |
| `{{tables.<key>.rows}}` | Every row (up to 50), each with `name`, `index` and `values.<column>`, with column names in lower case and spaces as `_` |
| `{{snmpTable}}` / `{{snmpTableRow}}` | On a per-row alert (Row `*`), the table and the row it is about |

`{{isOnline}}` is filled in on every poll. Every other variable comes from the SNMP walk, so on a ping-only poll they are all empty: write templates that lead with `{{isOnline}}` and the device's name if a policy's scope might include devices without credentials. The interface and system variables also need interface walking on, and the trap variables are set only when a trap triggered the check. An incident title like this one:

```text
{{downInterfaces.0.name}} on {{sysName}} is down
```

reads "Gi0/1 on core-switch-01 is down". [Incident & Alert Templating](/docs/monitor/incident-alert-templating) explains templating in general.

## Network Topology

**Network → Topology → Device Topology** is a live map of your network, built from the LLDP neighbours that interface walks collect, with CDP added on Cisco estates. Managed devices are filled and unmanaged LLDP peers are hollow; a node's colour is its device's status, and clicking a managed device opens it.

For the map to fill in:

- Give the devices SNMP credentials. Neighbour tables come from the walk, so a ping-only device appears on the map but reports no neighbours of its own.
- Keep **Walk Interfaces** on in the devices' polling settings: the neighbour tables are walked with the interfaces.
- Turn on LLDP, or CDP on Cisco devices, on the devices themselves.
- On a Meraki network, connect the dashboard. A [Meraki connection](/docs/monitor/network-traffic#cisco-meraki-without-netflow) draws the cables Meraki knows, including those of an MX that only answers ping.

Click an unmanaged peer and **Add to Monitoring** registers it as a probe-polled device. It takes the probe its neighbours agree on, so it is pinged from its first poll, and you can add credentials later if it turns out to have SNMP.

### Shapes and icons for device roles

Every device role has a shape, and can have an icon drawn inside it, set under **Network → Settings → Device Roles**. The shape says where a device sits in the network and the icon says what it is, so roles that share a shape, such as a printer, a kiosk and a till, can be told apart at a glance.

Pick an icon from the 29 that OneUptime draws: **On the Map** previews the role as the map will draw it, and **Remove Icon** leaves the role its shape alone. A new role starts on the icon its name suggests, so "Lobby Kiosk" starts on the kiosk. The built-in roles come with icons, and the roles made before icons existed were given the icon their name suggests, when it suggests one.

The map draws the icon once you zoom in far enough to read names, in place of the interface counts, which stay in the tooltip and the drawer. The icon is also in the legend, the PDF export, the device list and each device's pages. Icons are drawn by OneUptime, not uploaded, so they take the device's status colour, stay sharp at any zoom and print as they are shown.

Through the API, a role's `topologyIcon` takes one of these keys: `router`, `switch`, `firewall`, `wireless-access-point`, `load-balancer`, `modem`, `cellular`, `internet`, `cloud`, `server`, `virtual-machine`, `storage`, `desktop`, `laptop`, `mobile-phone`, `tablet`, `ip-phone`, `printer`, `camera`, `display`, `speaker`, `barcode-scanner`, `pos-terminal`, `kiosk`, `ups`, `power`, `sensor`, `iot-device` and `door-access`. Case does not matter, an empty value removes the icon, and any other value is refused.

### Discovered devices

**Network → Topology → Discovered Devices** lists every device your switches, routers and network controllers have seen, monitored or not. It opens on **Not monitored**, the devices still to decide on; **Monitored**, **Hidden from map** and **All** show the others. The map's **Discovered Devices** button opens it and says how many devices are not monitored; on a site's map, it opens that site's list. A device's **Name** is the classification you gave it with **Edit classification**, else its hostname, IP address or MAC address, never its maker. Beside it are its **IP Address**, **MAC Address**, **Vendor**, **Seen On** (the switch, its port and the VLAN), **Last Seen** and **State**: **Monitored**, with a link to the device, **Discovered only**, **Hidden from map** or **Not seen recently**. The search finds a device by its name, IP address, vendor or MAC address, with or without separators. **Last Seen** says when a device was last there.

Select devices, or every device that matches the search, then:

- **Add to monitoring** imports them as a scan's hosts are imported (see [Importing what a scan found](#importing-what-a-scan-found)), with the same choices: how often they are checked, and whether each gets a monitor from a monitor template. A **Device Role** says what they are, and an **SNMP Credential Profile** walks them; with no profile, a device is pinged, and walked with its site's default profile when the site has one. Each device goes into the site it was seen in, keeps the MAC address it was seen with, and is polled by the probe of the switch that saw it. A device that is added already but has no monitor gets one from the template you pick, and nothing else about it changes: the window names the new devices and the ones that get a monitor apart, and opens on **A monitor for each device** when every device you selected is added already. A device that already has a monitor is left out, and so is a device with no IP address yet, until a router's ARP table or a network controller reports one: the window lists both, with why. Nothing is added twice: a device whose MAC address already belongs to a device in the project, or whose IP address already belongs to a device in its site, reads **Already added**. The import runs on the server, so you can close the window: the list shows the import until it is done.
- **Hide from map** takes them off the topology map for everyone in the project, once you confirm. Nothing is deleted, and a monitored device is never hidden: the map draws it as the device it is, and its monitoring does not change. **Show on map** puts them back, and **Show them**, beside the map's count of hidden nodes, shows every node hidden in the project again at once.

A row's own buttons do the same for one device. On the map, a node's IP address is drawn under its name, and the search finds a node by its IP address or MAC address too, however a switch printed it. Click a discovered device on the map and its panel offers **Add to Monitoring**, which adds it the same way, as well as **Hide from map**.

A device not seen for 30 days is removed from the list and the map, unless it is monitored, classified, or one someone added or changed. The line under the list says how long devices stay; Project Owners and Project Admins change it under **More settings → Unseen Devices → Remove after**: 7, 14, 30, 60, 90, 180 or 365 days, or **Never**. The list is checked every hour, and nothing a switch or controller saw is removed while it isn't reporting. A removed device that is seen again comes back as a new one, shown on the map even if it was hidden before. Removed devices stay in the database for 30 days and are then deleted for good, on every installation, self-hosted ones included.

### Choose the layout the map opens on

**Map options → Arrange the map** lays the map out as **Automatic**, **By network layer**, **Concentric**, **Hub and spoke** or **Parent and child**. The map opens on the layout tagged **Default**: **Automatic** for all devices and **By network layer** for a site, unless your project has chosen a layout for everyone. Anyone can switch layouts while they look; the map opens on the default again next time.

Project Owners and Project Admins choose the default: switch to a layout and select **Make default for everyone**. Every view of the device map then opens on it: **Device Topology**, a site on the **Map**, and the **Network** tab of **Topology**. On the default layout, **Clear default** returns each map to its own default. Dragged positions are saved for each layout in your browser, so the map opens with the arrangement you made in that layout.

### Find your way around a large network

In the **Parent and child** layout, a device with six or more devices that have nothing below them draws them as a compact grid under it instead of one long row, joined to it by right-angle lines that never cross a device or its name. The layout picks the grid shape that fits the whole map on screen at the largest size.

A device with something below it has a `−` button under its name: select it to collapse the branch to the device and the number of devices it holds, such as `+24`, and select the number to expand it again. **Collapse all branches** and **Expand all branches**, beside the zoom buttons, fold the map down to its outline and open it again. Your browser remembers collapsed branches for each site.

To look at one branch on its own, click its device and select **Show only this branch**. The map shows that device and everything below it, with the path from the top of the network at the top of the map: select a step to widen the view to that device's branch, or **Show whole map** to see everything again.

The search moves the map to the devices it finds. The arrows beside the number of matches, or Enter in the search box, go to each match in turn and ring it. In the **Parent and child** layout, the path from the top of the network down to each match stays lit, and a match in a collapsed branch is counted too, with a button that opens the branches it is in.

Once you have dragged devices, a switch at the top of the map moves between **Custom layout · 2 moved** and **Original layout**: the original layout is the map as OneUptime lays it out, and your custom layout is kept until you switch back. **Reset layout** discards it.

### Export the map as a PDF

**Export PDF**, at the top of the map, downloads the map you are looking at as a PDF you can attach to an assessment, a change request or an incident review, or read offline. Every view of the device map has it: **Device Topology**, a site on the **Map**, and the **Network** tab of **Topology**.

The PDF holds:

- The whole map, not only the part on screen, drawn as vectors so it stays sharp at any zoom. Every device has its name, the shape for its type with its role's icon inside, and the colour for its status (Up, Down or Unknown). Every link is drawn in its state, and devices with no links are grouped under **Not linked to anything**.
- Your view of it: the layout you chose, the devices you dragged, and your filters — hidden node types, the endpoint VLAN, a health filter, or a search, which fades the devices that do not match. The header says which filters were on.
- The legend, and a header with the project, the site and the time of the export.
- Two tables: every device (type, kind, status, vendor and model, address, interfaces and number of links), and every connection (the port at each end, its state, its utilization and how it was found).

A small site fits on one A4 page. A larger network gets a larger first page, so device names stay readable when you zoom in, and the tables follow on A4 pages. The PDF is always light, whichever theme you use, and is made in your browser from the map on screen. Its text is in English: names in scripts its built-in font cannot draw, such as Chinese, Japanese or Cyrillic, are replaced, and the PDF says so.

### Ping and traceroute from the map

Clicking a managed device on the map opens its drawer, and the drawer's **Connectivity** section answers the two questions that usually follow "is it up?": how has it been, and can I reach it right now.

- **Round-trip time, past hour** is a small chart of the device's ping round-trip time from its own polls, with the current, average and peak values under it and the hour's worst packet loss beside them. **Open metrics** opens the device's **Metrics** page. A device not pinged in the last hour shows **No ping data in the last hour.**
- **Ping** sends five ICMP echo requests to the device and reports whether it answered, the minimum, average and maximum round-trip time, the jitter and the packet loss. A device that answers some of them is reported as reachable, with packet loss.
- **Traceroute** reports the path from the probe to the device hop by hop — the hop number, the host that answered and its round-trip time — with timed-out hops marked `* * *` and, when the route did not reach the device, the hop it broke at.

Both run from the device's assigned probe, not from the OneUptime server, so the answer is the view from where the device is actually monitored. The probe picks the request up within about ten seconds and the result appears as soon as it reports back. If the probe has not answered within two minutes, the drawer says so and suggests checking that the probe is online and runs a version that supports diagnostics. A device with no probe shows a note pointing at its **Settings** page instead of the buttons. Running a diagnostic needs the **Create Network Device Diagnostic** permission, which Project Members have; without it the buttons are hidden, but the round-trip chart still shows.

Results are kept for two days and then deleted. The same tools are on the device's Overview, in the **Connectivity** card right under its status and its open incidents and alerts, for when you arrive at the device rather than at the map. **Ping** and **Traceroute** sit in the card's header, and beside the round-trip chart, **Latest check** shows the device's last ping or traceroute of the past hour, yours or a teammate's: how long ago it ran, who ran it and what it found. A check still waiting for its probe is picked up when the page opens, and its result shows as soon as the probe reports back. Without the permission, the buttons are hidden, but the latest check still shows.

### Ping-only devices and their switch port

A register, a handset, a kiosk or a camera speaks neither LLDP nor CDP, so nothing it reports can place it on the map. Its switch knows, though: every walked switch reports its forwarding table, which MAC it learned on which port, and the map uses that to draw the device's cable, from the switch to the device's own node, with the port and VLAN it was learned on. The link is worked out from the latest walk each time the map loads, so when the device moves to another port or switch the map follows on the next poll.

For that, the map has to know which learned MAC is the device's. There are two ways, and you rarely need either by hand:

- From an ARP table: when a router at the site, or any walked device whose walk returns an ARP table, has **Collect Connected Endpoints** on, the table binds each address to a MAC, and a registered device whose hostname is that address gets its **MAC Address** filled in. A MAC learned this way is corrected when a later walk binds the address to another MAC; a MAC you typed is never touched. Devices registered by IP address, as discovery imports them, need nothing else.
- By typing it: set **MAC Address** on the device, on its **Settings** page or the Overview card, when its hostname is a DNS name or no router at the site is walked. Any of the usual spellings is accepted.

The switch the device hangs off needs **Collect Connected Endpoints** on as well: that is where the port comes from. Addresses are matched within the device's site, since every branch has a `10.0.0.5`; a MAC matches whatever the site.

A [Meraki connection](/docs/monitor/network-traffic#cisco-meraki-without-netflow) does all of this with nothing to turn on. Meraki's client list says which switch and port each client is on, so a device is placed once that switch is a network device here, in the same site. The list gives the device its MAC address too, and what Meraki calls a client is the device's name in **Discovered Devices** and on the map, unless you give it a classification of your own. It is read every two hours, so a new device can take that long to appear. While Meraki reports a client, its port outranks a walked forwarding table, because Meraki can tell an access port from an uplink. A Wi-Fi client is placed on its access point only when it is a device here: the phones on a guest network stay off the map.

The device's Overview has a **Connected to** card naming the switch, port and VLAN. A switch, router or firewall that reports its neighbours over LLDP or CDP lists them there instead: its own port, the neighbour (a link when it is a device here) and the port at the far end, with **Open the map** beside them. On the map, the device's drawer shows the same under **Connected to**, and the link's drawer says it was learned from the switch's forwarding table. The Parent-Child view draws the device beneath its switch. A link you drew by hand under **Device Links** for the same pair merges with the learned one rather than doubling it: the learned port replaces a mistyped one, and a parent you set on the hand-drawn link is kept.

![Parent-Child topology view drawing a ping-only register beneath its switch over a learned link](/docs/static/images/NetworkTopologyLearnedLink.png)

![The link drawer explaining that the switch learned the device's MAC address on port Gi0/4](/docs/static/images/NetworkTopologyLearnedLinkDrawer.png)

![The Connected to card on a device's Overview page naming the switch, port and VLAN](/docs/static/images/NetworkDeviceConnectedToCard.png)

## Best Practices

- **Register everything, add credentials where you can.** A device with no SNMP credentials still has a status, a site and a place on the map, so leave nothing out while you look for a community string.
- **Set monitoring defaults on your sites.** A default probe and a default credential profile per site mean a new device can be added by its address alone, and a site-wide credential rotation is one edit.
- **Prefer credential profiles to per-device credentials, and SNMPv3 to v2c.** Rotating a community string then touches one profile instead of hundreds of devices, and v3 adds authentication and encryption.
- **Discover, then import.** A discovery scan is faster and less error-prone than adding devices by hand, and everything it finds is polled from the moment it is imported.
- **Write a fleet's alerting down as a policy.** A policy covers the devices you are about to discover as well as the ones you have; monitors built by hand cover only the ones you had.
- **Register devices by the address they send traps from**, or list that address under **Other Addresses**: traps are matched by source IP.
- **Keep interface walking on for switches and routers, and turn on Collect Connected Endpoints on each site's switches and router.** The interface walk powers interface alerts, utilization and the map; the endpoint walks put every ping-only device on the port it is plugged into.
- **Reserve the bound-monitor override for gear a probe cannot reach.** It turns polling off, and with it interfaces, inventory and the device's own metrics.

## Troubleshooting

:::details A device stays Pending
A device shows **Pending** while nothing has reported on it yet. Read the qualifier beside the pill:

- **Polling off**: turn **Polling Enabled** back on. Nothing polls the device until you do.
- **No probe**: assign a probe. Nothing polls the device until you do.
- **No monitor**: the device is on the [bound-monitor override](#the-bound-monitor-override) with nothing bound. Bind a monitor, or use **Switch to Probe Polling** to have its probe ping it.
- No qualifier at all: the device has a probe and is waiting for its first poll. On a large fleet a probe hands out a limited number of devices per cycle, so the first poll can take longer than the device's interval.

A ping-only device also stays Pending when its probe cannot send pings and the device does not answer on TCP port `80` either. The probe's page says under **Self-Checks** whether it can, and why not.

If a ping-only device stays Pending for hours while devices with credentials on the same probe are fine, check that probe's version. A probe from before ping-first polling cannot ping a device, and handing it a device without credentials would make it walk with a default community and report a healthy device Down. So the server withholds ping-only devices from an old probe and logs one warning per batch naming the probe and how many devices it withheld. Those devices stay Pending, visibly waiting and never wrongly Down, until the probe is upgraded; then they report on the next cycle with nothing else to do.
:::

:::details A device is Up but tagged "SNMP failing"
The device answers ping and its SNMP walk does not. In order of likelihood:

- The credentials are wrong or were rotated. Check the [credential chain](#snmp-credentials-and-credential-profiles): the device's own credentials win over its profile, which wins over its site's.
- SNMP is not enabled on the device, or the agent has stopped.
- An ACL or firewall blocks UDP 161 from the probe.
- For v3, the username, authentication protocol or key, privacy protocol or key, or security level does not match the device.

The device keeps its last interfaces and inventory meanwhile: they are frozen, not cleared, which is exactly what the tag tells you.
:::

:::details The Interfaces column reads "No SNMP"
The device was polled and no walk was attempted, because no usable credentials were found anywhere in its chain. Add credentials on the device, point it at a credential profile, or set a default profile on its site. It is a normal state for a phone, a camera or a PDU: not every device needs to be walked.
:::

:::details Interfaces do not show on a device with credentials
- Check that **Walk Interfaces** is on in the device's polling settings.
- Check the `{{interfaceWalkFailure}}` template variable and the monitor's logs: the device may restrict the IF-MIB subtree for your credentials.
:::

:::details A ping-only device is not attached to its switch
The map draws a ping-only device's cable from its switch's forwarding table, which needs three things to line up:

- The switch collects endpoints: **Collect Connected Endpoints** on in its polling settings, with credentials that let the walk succeed. The device's Overview shows a **Connected to** card once a switch has learned it.
- The device's MAC is known: its **MAC Address** is set, or a router at the site collects endpoints and the device's hostname is the address that router's ARP table binds. A device registered by DNS name with no MAC cannot be matched, so type the MAC in.
- The same site: an address is matched only to a device in the same site as the switch that learned it. A device with no site matches by address only when that switch has no site either; if the switch is in a site, put the device in the same one. A MAC matches whatever the site.

The device's drawer on the map says which of these is missing. On a Meraki network, Meraki's client list stands in for the first two: check that the switch is a network device here, in the same site, and allow two hours for a new device to appear.

If the device is behind an unmanaged switch or a hub, the managed switch learns every MAC behind it on one port, and that is the port the map draws: the physical truth as the managed switch sees it.
:::

:::details Only some discovered devices were imported
An import from **Review Results** answers this on its last step: every host it did not import, and every device it imported without its monitor, is listed under the reason, and a retry tries again only the hosts that failed. To see it later, click **Review Results** on the scan, then **View results**.

For an auto import rule, the run report answers this, in the dialog that opens when a run finishes rather than in a log. A run that stopped at its batch limit says so and names what is left: press **Run Rule** again and it continues where it stopped. A run that finished but claimed fewer hosts than you expected says where the rest went: vetoed by an exclusion rule, already registered at that address, or not matched by the rule's criteria.

When the devices are all there but the monitors are not: devices and monitors are separate work, so a rule that got its monitor template after its devices were imported reports no devices imported and only monitors created. That is the rule doing exactly the work that was left, not a failed import; see [Importing Automatically with Auto Import Rules](#importing-automatically-with-auto-import-rules).
:::

:::details An SNMP table shows no rows
- The device returned nothing under those column OIDs. Walk one from the probe's network (`snmpwalk -v2c -c <community> <device> <column OID>`): a column the device does not implement has no rows.
- The SNMP view your credentials use may not include that subtree; a restricted v3 user often sees only the system group and IF-MIB.
- Sophos tunnel status needs SFOS v20 or later; Cambium client counts read 0 before firmware 6.5.3.
- A Wi-Fi table stays empty until SNMP is turned on where the vendor sets it (see [Supported Wi-Fi Vendors](#supported-wi-fi-vendors)); Juniper Mist access points and Aruba Central's AOS 10 access points do not answer SNMP at all.
- A table listed under **Waiting for the first walk** has not been walked yet; it appears after the device's next successful SNMP poll.
:::

:::details The Transceivers card does not appear
- The device reports no optics, or none it exposes over SNMP. Walk ENTITY-SENSOR-MIB from the probe's network (`snmpwalk -v2c -c <community> <device> 1.3.6.1.2.1.99.1.1.1.1`): no rows means the agent does not report sensors that way.
- **Walk Interfaces** is off in the device's polling settings: transceivers are read with the interface walk and matched to the ports it finds.
- The SNMP view your credentials use may not include ENTITY-MIB or the vendor's transceiver table; a restricted v3 user often sees only the system group and IF-MIB.
- A Cambium cnMatrix switch reports its transceivers from firmware 4.5 on.
:::

:::details Traps are not arriving
- Publish and allow UDP 162 through to the probe, or the port in `PROBE_SNMP_TRAP_RECEIVER_PORT`.
- Check that the device's hostname, or one of its **Other Addresses**, is the address it sends traps from: that is how traps are matched to devices.
- Check the probe's page and its logs for bind errors: the port in use, or no privileges for a port below 1024.
:::

:::details SNMPv3 traps are refused
- Open **Monitors → Settings → Probes** and pick the probe: its **SNMP Traps** card lists every refused source with its reason and what to change.
- The SNMPv3 user must belong to a device assigned to that probe: its own credentials, its credential profile or its site's default. A user on a device assigned to another probe does not count.
- An inform also needs the probe's engine ID, shown on the same card. A device that was given a wrong one is listed as sending to another engine ID.
- On a global probe there is no such card: each device's **Overview** and **Logs** pages list the refusals that came from it, a device added by its DNS name included.
- After a change, the probe takes the new users within a minute.
:::

:::details Testing SNMP from the probe's network
Before adding credentials to a device, test them with the command-line tools from the probe's own network:

:::tabs
@tab SNMP v2c
```bash
snmpget -v2c -c public 192.168.1.1 1.3.6.1.2.1.1.1.0
```
@tab SNMPv3
```bash
snmpget -v3 -u username -l authPriv -a SHA -A authpassword -x AES -X privpassword 192.168.1.1 1.3.6.1.2.1.1.1.0
```
:::

An answer with the device's description means the probe can walk it with those credentials.

Once the device is added, its **SNMP Walk** page runs that test for you from the probe, with the credentials OneUptime holds for the device, and lists everything the device answers: see [Finding OIDs with an SNMP Walk](#finding-oids-with-an-snmp-walk).
:::

## Next steps

:::cards
- [Network Sites](/docs/monitor/network-sites): Group devices into places and roll their health up the tree.
- [Network Traffic](/docs/monitor/network-traffic): See who talks to whom from your devices' flow records.
- [Network Events](/docs/monitor/network-events): See what your devices report in their syslog, and alert on it.
- [Network Vendor Guides](/docs/monitor/network-vendor-guides): Sophos, Extreme and Cambium, end to end.
- [Packet Capture](/docs/probe/packet-capture): Capture packets on a device's probe for Wireshark.
:::
