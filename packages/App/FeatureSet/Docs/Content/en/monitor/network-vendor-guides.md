# Network Vendor Guides (Sophos, Extreme, Cambium)

How to monitor three common estates end to end with OneUptime: a Sophos Firewall (XGS, SFOS) with its IPsec tunnels, WAN links and SD-WAN; Extreme Networks switches (EXOS / Switch Engine and Fabric Engine / VOSS) with their fabric; and Cambium Networks cnMatrix switches and Enterprise Wi-Fi access points, down to each radio's channel and transmit power. It also covers SAN switches, Brocade Fabric OS and Cisco MDS 9000, down to each Fibre Channel port's errors.

:::cards
- [Sophos Firewall](#sophos-firewall-xgs-sfos): Tunnels, WAN links, gateways and SD-WAN.
- [Extreme Networks](#extreme-networks-exos-switch-engine-and-fabric-engine-voss): Switches, the fabric and its hardware.
- [Cambium Networks](#cambium-networks-enterprise-wi-fi-and-cnmatrix): Access points down to each radio, and cnMatrix switches.
- [Brocade Fabric OS](#brocade-fabric-os): Fibre Channel ports, optics, sensors and fabric events.
- [Cisco MDS 9000](#cisco-mds-9000): Fibre Channel interfaces, VSANs, slow drain and port-monitor alarms.
:::

## How it works

Every guide uses the same pieces:

```mermaid title="The pieces every vendor guide uses"
flowchart TB
    Device["Firewall, switch or<br/>access point"]
    Probe["Probe"]
    Snmp["Vendor template:<br/>health OIDs and SNMP tables"]
    Syslog["Syslog: log pipeline,<br/>Logs monitors, recording rules"]
    Monitor["Network Device monitor<br/>with the recommended alerts"]
    Incident["Incidents and alerts"]
    Device -->|"SNMP"| Probe
    Device -->|"Syslog and traps"| Probe
    Probe --> Snmp
    Probe --> Syslog
    Snmp --> Monitor
    Monitor --> Incident
    Syslog --> Incident
```

- A [network device](/docs/monitor/network-device-monitor) per box, polled by a probe that can reach it, with a vendor template that brings the right health OIDs and [SNMP tables](/docs/monitor/network-device-monitor#snmp-tables).
- A Network Device monitor per device for alerting. Create it from the device's page so the [recommended alerts](/docs/monitor/network-device-monitor#recommended-alert-pack), including one per-row alert for each table that knows what healthy looks like, are filled in for you. For a fleet, an [alert policy](/docs/monitor/network-device-monitor#alert-policies) keeps one on every device.
- For what a vendor reports only in its logs: syslog to the probe, which OneUptime reads into [network events](/docs/monitor/network-events) on its own, [Logs monitors with Group By](/docs/monitor/logs-monitor#per-group-alerting-group-by) to alert once per tunnel or gateway, and [log recording rules](/docs/telemetry/log-recording-rules) to chart the numbers in those logs.

## Sophos Firewall (XGS / SFOS)

| What you want to see | Where it comes from |
| --- | --- |
| Firewall health: memory, disk, swap, HA state, IPsec service, CPU per core | SNMP, with the **Sophos Firewall (SFOS / XGS)** vendor template |
| Every IPsec tunnel's status, by name | The SNMP table `ipsec_tunnels` (SFOS v20 and later) |
| Each WAN link's status, throughput, utilization and errors | The interface walk of the WAN ports |
| Each WAN link's latency, packet loss and jitter | Ping monitors and device polls from OneUptime probes |
| Gateway up and down, SD-WAN SLA met or not met, SD-WAN route changes | The firewall's syslog |
| SD-WAN latency, jitter and packet loss per gateway, as charts | Log recording rules over the SD-WAN SLA logs |

Sophos does not report gateway or SD-WAN health over SNMP, in any SFOS version: that exists only in the firewall's logs, and in Sophos Central's alerts, which is why the last three rows go through syslog.

### Register the firewall

:::steps
1. On the firewall, turn on SNMP under **Administration → SNMP**: add an SNMPv3 user, or a v2c community, and allow the probe's address to query it.
2. In OneUptime, go to **Network → Devices** and click **Add Device**. Type the firewall's management address, pick a probe that can reach it, and add the SNMP credentials under **SNMP**.
3. On the device's **Settings** page, under **Polling & Data Collection**, apply the **Sophos Firewall (SFOS / XGS)** template from **Vendor Health Template** and add its tables from **Add a Vendor's Tables**. Or turn on **Auto-Apply Vendor Health Template**, and the first poll does both.
:::

After the next poll, the device's **SNMP Tables** page lists every IPsec connection with its status (active, inactive, partially active), and the CPU cores. SFOS numbers its cores from 196608, which is why CPU comes from a table rather than from a single `hrProcessorLoad.1`.

### Alert on every IPsec tunnel

On the device's page, click **Create Monitor**. The recommended alerts include **IPsec Tunnels: row unhealthy**, an **SNMP Table Row Is Unhealthy** criteria on the `ipsec_tunnels` table with Row `*`: it opens one incident per tunnel that is not active, named after the tunnel, and resolves each one when its tunnel comes back.

A tunnel Sophos reports as active only has its security associations up. To prove traffic crosses it, add a [Ping monitor](/docs/monitor/ping-monitor) from a probe at one site to a host on the far side of each tunnel, and draw the tunnel as a site link under **Network → Topology → Site Links** between the two [sites](/docs/monitor/network-sites), bound to that monitor: the link on the map then takes the monitor's colour.

### WAN links

- **Port health.** The interface walk already measures every WAN port's status, bits in and out, utilization and errors. On the firewall's monitor, an **SNMP Interface Is Down** or **SNMP Interface Utilization (in %)** criteria with **Interface** set to the WAN port's name, or `*` for every port, alerts per link.
- **Path quality.** Each link's latency, packet loss and jitter are measured from outside the firewall: a Ping monitor from the OneUptime cloud probes to each WAN link's public address, and a Ping monitor from a probe at the site to each ISP's gateway. Packet loss and jitter criteria on those monitors alert per link, and **Network → Topology → Latency Matrix** shows every probe against every monitor at a glance.
- **Traffic.** SFOS exports NetFlow v5. Send it to the probe on UDP 2055, where the probe's flow collector listens by default, and the device's **Traffic** page shows who talks to whom over each WAN link; [Network Traffic](/docs/monitor/network-traffic) has the details.

### Gateways and SD-WAN from syslog

:::steps
1. The probe's syslog receiver is on by default. It listens on port 5140, over UDP and TCP (`PROBE_SYSLOG_RECEIVER_PORT` changes it); publish the port if the probe runs in Docker. Messages are matched to the network device whose hostname, or one of whose **Other Addresses**, is the sender's address, and appear on the device's **Events** and **Logs** pages.
2. On the firewall, under **System services → Log settings**, add a syslog server pointing at the probe and that port, and tick the **Event** log types for IPsec and gateways and the **SD-WAN** log type: the SLA logs stay off until it is ticked.
3. There is nothing to parse. OneUptime reads the firewall's `key=value` fields into `sophos.*` attributes, and reads tunnels, gateways, SD-WAN SLA changes, failovers and sign-ins out of them as [network events](/docs/monitor/network-events). Open a log on the device's **Logs** page to see the exact attribute names your SFOS version produces.
4. On the device's **Events** page, click **Create alert** and pick an alert. It opens a [Logs monitor](/docs/monitor/logs-monitor) filled in, with **Group by Attributes** so every tunnel or gateway alerts on its own, and **Resolved by Attributes** so each alert closes when the firewall reports it back. The rows below are the three to start with.
5. Chart SD-WAN quality: with SD-WAN logging on, the firewall writes an SLA summary per profile and gateway (`latency`, `jitter`, `packet_loss`). Under **Logs → Settings → Recording Rules**, create one rule per number, such as the average of `sophos.latency` grouped by `sophos.gw_name` and `sophos.profile_name`, then chart the results, or alert on them with a [Metrics monitor](/docs/monitor/metrics-monitor) that groups by gateway. [Log Recording Rules](/docs/telemetry/log-recording-rules) walks through this example.
:::

| Alert | Event it counts | One alert per | Closed by |
| --- | --- | --- | --- |
| A VPN tunnel goes down | `vpn.tunnel_down` | `vpn.tunnel.name` | `vpn.tunnel_up` |
| A WAN link goes down | `gateway.down` | `network.gateway.name` | `gateway.up` |
| SD-WAN link below its SLA | `sdwan.sla_not_met` | `network.gateway.name` | `sdwan.sla_met` |

The first two are on the **Create alert** list; for the third, open one of its events and click **Create alert for this event**. The syslog events complement the SNMP table: they arrive the moment a tunnel drops, while the table also catches a tunnel that never came up.

### Traps

Every Sophos notification is the same trap, `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`), with the event as text in `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). To alert on one kind of event, combine **SNMP Trap Received (Trap OID)** Equal To `1.3.6.1.4.1.2604.5.1.8.1.1` with **SNMP Trap Varbind Value** on that varbind, Contains `IPSec` for example. Set the firewall's trap destination to SNMP v2c, or to SNMPv3 with the user OneUptime polls the firewall with: the probe's trap receiver takes v1, v2c and v3 traps.

## Extreme Networks (EXOS / Switch Engine and Fabric Engine / VOSS)

| What you want to see | Where it comes from |
| --- | --- |
| EXOS: CPU, temperature and its alarm, power state, power supplies, fans, memory per slot, stack members | The **Extreme Networks EXOS / Switch Engine** template |
| Fabric Engine: CPU and memory per slot, temperature sensors, fans, power supplies, vIST session, I-SID count | The **Extreme Networks Fabric Engine / VOSS** template |
| Every Fabric Connect (IS-IS) adjacency, named by its neighbour | The Fabric Engine template's table `isis_adjacencies` |
| Ports, LLDP neighbours, the network map | The interface walk, on both |

### Which template

Fabric Engine on Extreme's universal hardware (the 5000 and 7000 series) reports the same enterprise number as EXOS: only its system description (`7520-48Y-8C-FabricEngine (9.0.4.0)`) says which operating system is running. OneUptime reads both, so auto-apply and the device page's suggestion pick the right template, and older VSP switches report the Avaya/Nortel arc and are recognised as Fabric Engine directly.

### Fabric and hardware alerts

The recommended alerts on a Fabric Engine switch include **Fabric Adjacencies (IS-IS): row unhealthy**, an incident per neighbour whose adjacency is not up. Fabric Engine also sends a trap when an adjacency changes, `rcnIsisPlsbAdjStateTrap` (`1.3.6.1.4.1.2272.1.21.0.281`), and an **SNMP Trap Received (Trap OID)** criteria on it alerts within seconds, before the next poll.

Power supplies, fans, temperature sensors and stack members are tables that declare their healthy values, so each gets a per-row alert in the recommended alerts.

### Flows and Wi-Fi

EXOS and Fabric Engine export flows as sFlow and IPFIX. Send sFlow to the probe on UDP 6343, or IPFIX on UDP 4739, and the device's **Traffic** page shows its traffic; see [Network Traffic](/docs/monitor/network-traffic).

IQ Engine (HiveOS) access points and ExtremeCloud IQ Controller have vendor templates of their own, which fill the device's **Wi-Fi** page. [Supported Wi-Fi Vendors](/docs/monitor/network-device-monitor#supported-wi-fi-vendors) covers them, with Ubiquiti UniFi, HPE Aruba, TP-Link Omada and Juniper Mist.

## Cambium Networks (Enterprise Wi-Fi and cnMatrix)

### Access points

:::steps
1. Turn on SNMP on the access points. In cnMaestro, SNMP is set per AP group: **Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP**. Turn it on with a v2c read community or an SNMPv3 user.
2. Add each access point with its management address and those credentials, and apply the **Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH)** template, or turn on auto-apply.
3. Open the device's **Wi-Fi** page. It shows how many radios are on, the clients and SSIDs, then every radio's band, channel, frequency, channel width, transmit power, clients, noise floor and airtime, and every SSID with its clients. The frequency is worked out from the band and channel; the access point does not report it.
:::

Useful alerts, all on the `wifi_radios` table with Row `*`, so each radio alerts on its own:

| Alert | Criteria |
| --- | --- |
| A radio switched off | **SNMP Table Row Is Unhealthy**, part of the recommended alerts |
| Transmit power changed | **SNMP Table Value**, column TX Power, Not Equal To your planned power |
| A crowded radio | **SNMP Table Value**, column Clients, Greater Than your limit |
| A noisy channel | **SNMP Table Value**, column Noise Floor, Greater Than `-80` |

Every numeric radio value is also a metric (`oneuptime.monitor.snmp.table.value`, one series per radio and column), so channel, power and clients can be charted over time on a dashboard; a channel that keeps changing is DFS at work.

Cambium reports the total client count only from firmware 6.5.3; earlier firmware returns 0.

### cnMatrix switches

The **Cambium Networks cnMatrix** template collects CPU, RAM, flash, temperature and supply voltage, and fans, the redundant power supply and each port's PoE draw as tables. Ports and LLDP neighbours come from the interface walk, as on any switch.

### cnMaestro alarms

cnMaestro can send its alarms, such as an access point going offline, to an HTTPS webhook. Point it at an [Incoming Request monitor](/docs/monitor/incoming-request-monitor) to turn those alarms into OneUptime incidents beside the SNMP data.

## Brocade Fabric OS

| What you want to see | Where it comes from |
| --- | --- |
| Switch state, firmware, CPU and memory | SNMP, with the **Brocade Fabric OS (SAN switches)** vendor template |
| The switch's status, its sensors and its field-replaceable units, row by row | The template's tables `switch_status`, `sensors` and `frus` |
| Each Fibre Channel port's type, why a down port is down, and its errors, discards and credit waits per second | SW-MIB and FCMGMT-MIB, on the device's **Interfaces** page |
| Each optic's receive and transmit power, temperature, voltage and bias current | FA-EXT-MIB, on the **Transceivers** card |
| An inter-switch link down, the fabric segmented or reconfigured, a zoning change, a MAPS alert, a FRU changed | SNMPv3 traps |

Every Fabric OS switch and director reports a system object ID under `1.3.6.1.4.1.1588.2.1.1`, so the template applies to all of them and to nothing else Brocade makes: VDX and SLX switches keep the template they have.

### Set up SNMP on Fabric OS

:::steps
1. Add an SNMPv3 user with authentication and privacy, SHA and AES: `snmpconfig --set snmpv3` asks for the user, its protocols and its passphrases.
2. Turn on the FA-MIB with `snmpconfig --set mibCapability`. It holds each port's 64-bit error counters and its optic; without it, a port reports only its CRC errors, encoding errors, class 3 discards and credit waits, as 32-bit counters.
3. In OneUptime, add the switch with its management address and that user. With **Auto-Apply Vendor Health Template** on, the first poll applies the **Brocade Fabric OS (SAN switches)** template; otherwise apply it from **Vendor Health Template** on the device's **Settings** page.
:::

The device's **Interfaces** page then marks each Fibre Channel port with its type, such as E-Port or F-Port, and says why a down port is down, as `switchshow` does: No light, No module, Disabled. Its **Fibre Channel Ports** card charts each port's errors, discards and credit counters per second.

A port's CRC errors, invalid transmission words, link failures and losses of sync and of signal are its errors: **SNMP Interface Errors (per second)** alerts on them, and the recommended alerts include **Fibre Channel port errors**, at more than one error in ten seconds. Discards and credit waits are not errors; alert on one of them with **SNMP Fibre Channel Counter (per second)**.

### Virtual Fabrics

A chassis with Virtual Fabrics answers each logical switch in its own SNMPv3 context: `VF:` and the logical switch's fabric ID. Add one device per logical switch, all at the chassis' management address, and set each one's **SNMP v3 Context** (`VF:128`, `VF:20`); a device with no context reads the default logical switch.

### Brocade traps

Fabric OS sends its traps over SNMPv3. With `snmpconfig --set snmpv3`, add the probe as a trap recipient for the user OneUptime polls with, on UDP port 162: the probe takes the SNMPv3 traps of the users of the devices it polls (see [SNMPv3 traps and informs](/docs/monitor/network-device-monitor#snmpv3-traps-and-informs)), and each logical switch's traps name its context, so they are raised on its device alone. A Fabric OS upgrade can turn individual traps back off: check them with `snmpconfig --show mibCapability` after an upgrade, and turn one back on with `snmpconfig --enable mibCapability -mib_name SW-MIB -trap_name swFCPortScn`.

The recommended alerts on a Brocade switch include one for each fabric event that matters: **Inter-switch link down** (an E-Port going offline), **Fabric segmented**, **Fabric reconfigured**, **Zone configuration changed**, **MAPS alert** and **Field-replaceable unit changed**.

## Cisco MDS 9000

| What you want to see | Where it comes from |
| --- | --- |
| CPU and memory | SNMP, with the **Cisco MDS 9000 (SAN switches)** vendor template |
| Power supplies, modules and fan trays, row by row | The template's tables `power_supplies`, `modules` and `fan_trays` |
| Every VSAN, with its state | The template's table `vsans` |
| Each fc interface's type, why a down one is down, and its errors, discards, credit loss and credit waits per second | CISCO-FC-FE-MIB, on the device's **Interfaces** page |
| Each optic's readings and alarm thresholds | CISCO-ENTITY-SENSOR-MIB, on the **Transceivers** card |
| Port-monitor alarms, links down, zone, VSAN, fabric and FRU changes | Traps |

An MDS shares Cisco's enterprise number with every other Cisco device, so OneUptime recognises it by its model, or by a system description that starts `Cisco NX-OS(tm) m9`: IOS, IOS-XE and Nexus switches keep the Cisco template they have.

### Set up SNMP on NX-OS

:::steps
1. Add a read-only SNMPv3 user: `snmp-server user oneuptime network-operator auth sha <auth-passphrase> priv aes-128 <priv-passphrase>`. The `network-operator` role reads and cannot change anything.
2. Send traps to the probe as that user: `snmp-server host <probe-address> traps version 3 priv oneuptime`.
3. Turn on the traps that are off by default: `snmp-server enable traps zone`, `snmp-server enable traps vsan`, `snmp-server enable traps fcdomain`, `snmp-server enable traps fspf` and, for the optics, `snmp-server enable traps link cisco-xcvr-mon-status-chg`.
4. In OneUptime, add the switch with its management address and that user: the **Cisco MDS 9000 (SAN switches)** template applies the same way.
:::

The recommended alerts on an MDS include **Credit loss (slow drain)** and **Timeout discards (slow drain)**, once per interface: a host or an array that stops returning buffer credit slows every flow behind it, and these counters show it first.

### Port-monitor alarms

An MDS port-monitor policy raises an RMON alarm when a port's counter crosses its threshold. The recommended alerts include **Port monitor alarm**, whose alert names the counter and the interface, such as "Port monitor: Credit loss rising on fc1/5". A policy that watches for slow drain:

```text
port-monitor name slow-drain
  logical-type edge
  counter credit-loss-reco poll-interval 1 delta rising-threshold 1 event 4 falling-threshold 0 event 4
  counter timeout-discards poll-interval 60 delta rising-threshold 200 event 4 falling-threshold 10 event 4
port-monitor activate slow-drain
```

## Troubleshooting

:::details The IPsec Tunnels table has no status
Tunnel status needs SFOS v20 or later. Check too that the SNMP view of your credentials includes the Sophos enterprise tree (`1.3.6.1.4.1.2604`): a restricted v3 user often sees only the system group and IF-MIB.
:::

:::details No syslog arrives from the firewall
The probe listens for syslog on port 5140, over UDP and TCP, unless it was started with `PROBE_SYSLOG_RECEIVER_ENABLED=false`: publish that port, or your `PROBE_SYSLOG_RECEIVER_PORT`, if the probe runs in Docker. Messages are matched to a device by the sender's address, so the firewall's hostname in OneUptime, or one of its **Other Addresses**, must be the address it sends syslog from; until it is, they are listed on the network's **Events** page as **Not a device yet**.
:::

:::details A Fabric Engine switch got the EXOS template
The template is picked from the switch's system description. Check that the device's Overview shows a description naming Fabric Engine (such as `7520-48Y-8C-FabricEngine (9.0.4.0)`); if it does, remove the EXOS OIDs and tables and apply **Extreme Networks Fabric Engine / VOSS** from **Vendor Health Template**.
:::

:::details Cambium access points report 0 clients
The total client count needs firmware 6.5.3 or later. On older firmware the radios still report their channel, power and noise floor.
:::

## Next steps

:::cards
- [Network Device Monitor](/docs/monitor/network-device-monitor): Everything a device collects, and every criteria it can alert on.
- [Network Events](/docs/monitor/network-events): What each vendor's syslog says, as events and alerts.
- [Log Pipelines](/docs/telemetry/log-pipelines): Parse firewall logs into attributes.
- [Logs Monitor](/docs/monitor/logs-monitor): Alert once per tunnel or gateway.
:::
