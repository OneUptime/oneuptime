# Network Traffic (NetFlow, IPFIX and sFlow)

Routers, firewalls and switches can describe the traffic that passes through them as **flow records**: who talked to whom, over which protocol and ports, through which interfaces, and how many bytes. Point that export at a OneUptime probe and the **Traffic** pages show where your traffic goes: the busiest addresses, conversations, applications and interfaces, over any time range.

There is a Traffic page in three places:

- **Network** -> **Traffic**: the whole network, every device's flows on one page, and every address that is sending flows without being a device yet.
- A site's **Traffic** page: the devices at that site.
- A device's **Traffic** tab: that one device, with its interfaces. Packet captures run on the device's probe are listed under the flows, for when you need the packets themselves.

A Cisco Meraki estate can also be read without exporting anything: connect the Meraki dashboard, and the Traffic pages show its appliances' uplinks, applications and clients as Meraki reports them. See [Cisco Meraki without NetFlow](#cisco-meraki-without-netflow).

## What the Traffic page shows

- Four numbers for the time range: **Traffic** (bytes), **Average** and **Peak** rate, and **Flows** (how many flow records the devices sent).
- **Traffic over time**, as bits per second. Drag across the chart to zoom into a stretch; double-click it, or use **Reset zoom**, to go back.
- **Top sources** and **Top destinations**: the ten addresses that sent and received the most.
- **Top applications**: traffic by protocol and service port, named after the service usually on that port (HTTPS is TCP port 443).
- **Top interfaces** on a device's page: what came in and went out through each interface, with its name and speed from the device's SNMP walk. **Top devices** on a site's and on the network's page.
- **Top conversations**: the ten busiest pairs of addresses, drawn as a diagram from senders to receivers, or as a list.

Click any row - an address, an application, an interface, a device, a band of the diagram - and the whole page narrows to that traffic. A chip above the page says what it is narrowed to; click its x to widen the page again. **Find a name or an IP address** narrows the page to the traffic to or from one address: type the address, or part of its name, and pick it if several match. The time range and the filters are kept in the page's address, so a link opens on exactly the same view.

An address OneUptime knows is shown by its name, with the address beside it. See [Names instead of addresses](#names-instead-of-addresses).

## How flows get here

Every probe runs a flow collector. It listens on three UDP ports, and every port reads every format:

| Port     | Usually used for            |
| -------- | --------------------------- |
| UDP 2055 | NetFlow v5, NetFlow v9      |
| UDP 4739 | IPFIX                       |
| UDP 6343 | sFlow v5                    |

The probe decodes the records, multiplies sampled counts back up by the sampling rate, sums the records of one conversation every few seconds, and sends them to OneUptime. Each record is matched to a device by the address its device sends it from - for sFlow, the agent address in the datagram:

1. a device the probe polls whose hostname is that address (or resolves to it), or that lists it under **Other Addresses** on its **Settings** page;
2. on your own (custom) probe, any device in the project with that address as its hostname or among its Other Addresses (where sites number their networks alike, only one in a site where the probe polls devices or is the default probe);
3. otherwise, on your own probe, the flows are kept for the network's Traffic page, under **Sending flows**, until you say which device they belong to. A global probe drops them.

Flows are kept for 30 days, and one page shows at most 31 days.

## Setting it up

1. **Use a probe on the device's network.** Flows are UDP datagrams sent by your devices, so they need a [custom probe](/docs/probe/custom-probe) they can reach. A global probe on the public internet will not receive them.
2. **Let the datagrams reach the probe.** Allow UDP 2055, 4739 and 6343 from the devices to the probe. A probe in Docker started with host networking (`--network host`), as the custom probe page shows, receives them as it is; without host networking, publish the ports with `-p 2055:2055/udp -p 4739:4739/udp -p 6343:6343/udp`.
3. **Turn on flow export on the device** and send it to the probe's IP address. The commands for common devices are below. The device's own **Traffic** tab shows the same steps with the probe's ports until the first flow arrives.
4. **Check the device's address.** Records are matched by the address the device sends from. If it sends from a loopback or a management interface that is not its hostname, add that address to the device's **Other Addresses**.

The collector is on by default. Its settings are environment variables on the probe:

| Variable                            | What it does                                                        | Default |
| ----------------------------------- | ------------------------------------------------------------------- | ------- |
| PROBE_NETFLOW_RECEIVER_ENABLED      | Set to `false` to turn the flow collector off                       | true    |
| PROBE_NETFLOW_RECEIVER_PORT         | The NetFlow port; `0` stops listening on it                         | 2055    |
| PROBE_IPFIX_RECEIVER_PORT           | The IPFIX port; `0` stops listening on it                           | 4739    |
| PROBE_SFLOW_RECEIVER_PORT           | The sFlow port; `0` stops listening on it                           | 6343    |
| PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE | Datagrams accepted per minute, across every device and port         | 6000    |

On `probe-1`, the probe a self-hosted OneUptime runs with Docker Compose, set the first four in `config.env` as `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT` and `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT`, then run `npm start`.

Those 6,000 datagrams a minute are shared by every device that exports to the probe. Once they are used up, a device that sent less than a tenth of them still gets through, up to as many again for all such devices. With hundreds of devices, raise `PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE` or spread the devices over several probes: datagrams over the limit are dropped, and the probe's log says how many, and which address sent the most (see [Troubleshooting](#troubleshooting)). A Meraki estate needs no export at all: see [Cisco Meraki without NetFlow](#cisco-meraki-without-netflow).

### Cisco IOS XE (Flexible NetFlow)

Exports IPFIX to UDP 4739. Add the last line to every interface whose traffic you want to see: measuring traffic as it comes in on each interface counts every conversation once.

```text
flow exporter ONEUPTIME
 destination <probe-address>
 source Loopback0
 transport udp 4739
 export-protocol ipfix
 template data timeout 60
 option interface-table
 option sampler-table
!
flow monitor ONEUPTIME
 exporter ONEUPTIME
 cache timeout active 60
 record netflow ipv4 original-input
!
interface GigabitEthernet0/0/0
 ip flow monitor ONEUPTIME input
```

### Cisco IOS (NetFlow v9)

Exports NetFlow v9 to UDP 2055.

```text
ip flow-export version 9
ip flow-export destination <probe-address> 2055
ip flow-export source Loopback0
ip flow-export template timeout-rate 1
ip flow-cache timeout active 1
!
interface GigabitEthernet0/0
 ip flow ingress
```

### Arista EOS (sFlow)

Exports sFlow to UDP 6343. sFlow samples one packet in every N (16384 here), and the Traffic pages multiply the samples back up, so the numbers are estimates.

```text
sflow sample 16384
sflow destination <probe-address> 6343
sflow source-interface Loopback0
sflow run
```

### Cisco Meraki MX and Z

MX appliances and Z-series teleworker gateways export NetFlow v9 from the Meraki dashboard:

1. Open **Network-wide** > **General** and find **Reporting**.
2. Set **NetFlow traffic reporting** to **Enabled: send NetFlow traffic statistics**.
3. Enter the probe's IP address as the **NetFlow collector IP** and `2055` as the **NetFlow collector port**, then save.

An MX or Z only sees the traffic that passes through it. Traffic that a switch keeps within a VLAN never reaches it, so it is not in the export.

To read every site without setting up each MX, connect the Meraki dashboard instead: see [Cisco Meraki without NetFlow](#cisco-meraki-without-netflow). Its traffic has no conversations, so the two go well together.

### Juniper (inline J-Flow)

Exports IPFIX to UDP 4739 from MX routers; use the FPC that carries the interfaces you sample.

```text
set services flow-monitoring version-ipfix template ONEUPTIME ipv4-template
set services flow-monitoring version-ipfix template ONEUPTIME flow-active-timeout 60
set services flow-monitoring version-ipfix template ONEUPTIME template-refresh-rate seconds 60
set chassis fpc 0 sampling-instance ONEUPTIME
set forwarding-options sampling instance ONEUPTIME input rate 1
set forwarding-options sampling instance ONEUPTIME family inet output flow-server <probe-address> port 4739
set forwarding-options sampling instance ONEUPTIME family inet output flow-server <probe-address> version-ipfix template ONEUPTIME
set forwarding-options sampling instance ONEUPTIME family inet output inline-jflow source-address <device-address>
set interfaces ge-0/0/0 unit 0 family inet sampling input
```

### Fortinet FortiGate

Exports NetFlow v9 to UDP 2055. On FortiOS 7.2 and later the collector is an entry under `config collectors` inside `config system netflow`.

```text
config system netflow
    set collector-ip <probe-address>
    set collector-port 2055
    set template-tx-timeout 60
end
config system interface
    edit "port1"
        set netflow-sampler both
    next
end
```

### Palo Alto Networks

1. Under **Device** > **Server Profiles** > **NetFlow**, add a profile with the probe's IP address and port `2055`, and set the **Active Timeout** to 1 minute.
2. Under **Network** > **Interfaces**, open each interface whose traffic you want to see and pick the profile as its **NetFlow Profile** on the **Advanced** tab.
3. Commit.

### MikroTik RouterOS 7

```text
/ip traffic-flow set enabled=yes interfaces=all active-flow-timeout=1m
/ip traffic-flow target add dst-address=<probe-address> port=2055 version=9
```

### pfSense and Linux hosts

On pfSense, install the **softflowd** package and, under **Services** > **softflowd**, pick the interfaces, enter the probe's IP address and port `2055`, and choose NetFlow version 9. On a Linux host, run softflowd on the interface whose traffic you want to see:

```bash
softflowd -i eth0 -n <probe-address>:2055 -v 9 -t maxlife=60
```

### Other devices

Send NetFlow v5, NetFlow v9 or IPFIX to the probe's IP address on UDP 2055 (or 4739), or sFlow v5 on UDP 6343. Set the device's active flow timeout to 60 seconds and, for NetFlow v9 and IPFIX, send its templates every 60 seconds. [Network Vendor Guides](/docs/monitor/network-vendor-guides) covers Sophos and Extreme Networks.

## Cisco Meraki without NetFlow

A Meraki estate has a second way in, with nothing to set up on the devices and no probe in the path: OneUptime reads the organization's traffic from the Meraki dashboard API. It suits hundreds or thousands of sites, where setting up NetFlow on every MX is the hard part.

On **Network** -> **Traffic**, choose **Connect Meraki**:

1. **API key.** Make one in the Meraki dashboard under **Organization** > **API & Webhooks** > **API keys and access**. A read-only administrator's key is enough. OneUptime stores it encrypted, never shows it again, and sends it to nothing but the Meraki dashboard API of the key's region. If you sign in to Meraki somewhere other than dashboard.meraki.com, pick the **Dashboard region** under **More fields**: Canada, China, India or the United States FedRAMP dashboard.
2. **Organization.** The key is tested as the step opens: the organizations it can read are listed, and for the one you pick the dialog counts the networks and the MX and Z appliances a read will cover, before anything is saved.

The first read starts within a minute and brings in the last day. From then on the Traffic pages have a **Flows** | **Meraki** switch in their header. A page opens on Meraki when Meraki reported traffic of it in its time range, and on its flow records otherwise. Once you pick a side, pages of that kind open on it for you in that browser, and a link to a page keeps the side it was shared on.

| On the page | What Meraki reports | How often it is read |
| ----------- | ------------------- | -------------------- |
| The four numbers, the chart, **Top networks** and **Uplinks** | The uplink usage of every MX and Z appliance (wan1, wan2, cellular), for the whole organization in one call | Every 5 minutes by default, up to every hour, in five-minute windows |
| **Top applications** and **Top destinations** | Each network's traffic analytics | Every two hours: Meraki sums them over two hours or more |
| **Top clients** | Each network's clients and what they used | Every two hours, with the applications |
| **WAN uplinks** | The loss and latency of every MX appliance's uplinks, for the whole organization in one call | With the uplink usage, in five-minute windows |

**Top networks**, **Top applications** and **Top clients** list the ten busiest. When there are more, the list says how many under its rows and opens all of them: search them by name, sort them by traffic both ways, in or out, and page through them. A click on a network, in **Top networks** or in the whole list, narrows the page to it, and lists its uplinks.

An appliance's traffic belongs to its device in OneUptime when the device has the appliance's serial number or MAC address, or when Meraki's record of the appliance was matched to it: it then shows on that device's and its site's Traffic pages too, the days already read included. The traffic of an appliance that is no device in OneUptime shows on the network's page.

A router you added by hand at its WAN address has none of that, so its Traffic page says it is not linked to a Meraki appliance. Choose **Link to a Meraki appliance**, pick the appliance it is, and choose **Link device**: the appliances named like the device come first, and one that is already another device is listed but cannot be picked. The appliance's serial number is saved on the device, and its traffic of the last 31 days moves to the device at once, so the device, its site and the network's page show the same numbers for it. **Unlink device**, over the device's traffic, undoes it. Linking is for whoever may change a device's serial number: Project Owners and Project Admins, and roles that may edit network devices.

**WAN uplinks** puts the page's uplinks side by side over its time range: what each carried, its share, its average and peak rate, its latency and its packet loss, with a chart of them. Meraki measures loss and latency towards an address on the internet, so a standby line that carries nothing still shows how it is doing. A click on an uplink there, or on a row of **Uplinks**, narrows the whole page to it: its numbers, its chart and the networks that use it, so `wan2` on the network's page shows the sites running on it. Applications, destinations, clients and flows stay the whole network's, because Meraki counts them per network.

Each read also lists the organization's devices. A Meraki device that is a network device in OneUptime takes what its own poll leaves empty from the dashboard: its serial number, model, firmware, MAC address and the rest ([Network Device Asset Attributes](/docs/inventory/cmdb-sync#network-device-asset-attributes)). The connection's row counts them, and the device's **Inventory** card says when Meraki was read, in a row of its own.

The same reads fill in the network map, with nothing to turn on. A client of a Meraki switch is drawn on the port Meraki last saw it on, and a device here that only answers ping is drawn on that port too: see [Ping-only devices and their switch port](/docs/monitor/network-device-monitor#ping-only-devices-and-their-switch-port). Every six hours, each network with an MX or an MS is also asked for its links, at one request a network, so the cable from a switch to its MX appears without anyone drawing it. The connection's row says how many clients and devices that placed, and how many Meraki devices with wired clients are not network devices here: their clients have nothing to hang from until you add them.

**Add devices** adds them, and every other Meraki device that is not a network device here yet. The connection's row says how many there are, with **Add devices** beside them, and the row's menu has it too. Pick the kinds of device to add: the network gear is ticked, and cameras are added when you tick them. Each device is added at the management address Meraki lists for it, under its Meraki name (with its network after it when another device already has that name), with its role, and with Meraki's details already filled in. Under **More fields**, each device goes into the site named after its Meraki network, the project's site of that name or a new one, and is polled by the project's probe when it has exactly one: pick another probe, or none.

Nothing is added twice: a device whose serial number, MAC address or address another network device here already has is left out, and so is one you archived. A security appliance (MX or Z) lists no address in Meraki, so add it by hand at the address your probe reaches it at, then link it to its appliance from its Traffic page: Meraki fills in the rest. The dialog says how many it leaves out, and why. The devices are added on the server, as you, up to 5,000 at a time: the row says how far it has got, and afterwards what it added and what it could not. Each device starts with the serial number and MAC address Meraki lists for it, a site is added only for a network a device goes into, and the row gives each reason a device could not be added once, with how many devices it kept out. A device Meraki gets later is counted on the row again, and a device you delete stays deleted. Like reading a connection, adding its devices is for Project Owners and Project Admins.

Meraki gives each organization 10 API requests a second, shared by every application that reads it. OneUptime uses at most 3 of them, slows down when Meraki asks it to, and stops a read after 900 requests or 6 minutes; the next read carries on a minute later. An organization of 1,200 networks has its uplinks, and their loss and latency, read in one call a window each, and its networks' applications and clients over a few reads.

The connections are listed at the foot of the network's Traffic page, under **Meraki**, each with how it is doing and what its last read covered. Each has one button for the next thing to do: **Read now** reads it at once, **Turn on** turns it back on when it is off, and **Update API key** replaces a key Meraki refused, testing the new key before it is saved. Its menu has **Edit** (its name, how often to read the uplinks, a new key), **Add devices**, **Turn off** and **Delete**. A read that fails says why, there and over the traffic: a refused key, a key that cannot read the organization, Meraki asking OneUptime to slow down, or networks whose traffic analysis is off. Over the traffic, **Review** leads to the connection. Only Project Owners, Project Admins and Network Admins can connect Meraki and change or read a connection.

**Who talks to whom** lists what each network reached: the host or address, with the protocol, port and application Meraki saw, the traffic each way, the flows and the most clients in one window. That is as close to a conversation as the Meraki dashboard API comes: it never says which client talked to what, and it counts no packets or errors on an uplink. To see every conversation, address to address, with its packets, send NetFlow from the MX appliances as well ([Cisco Meraki MX and Z](#cisco-meraki-mx-and-z)): the page then has both, one switch apart.

## Addresses that are not devices yet

Flows can arrive before the device that sends them is added to OneUptime. On your own probe they are kept, and the network's Traffic page lists their address under **Sending flows**, marked **Not a device yet**:

- **Add as device** opens Add Device with the address and the probe filled in. The flows that already arrived stay on the network's page; new ones go to the device.
- **It is one of my devices** adds the address to a device's **Other Addresses**: use it when a device you already added sends from another address, such as a loopback. Its flows go to that device from the next minute on.

Several devices behind one NAT address share that address, so their flows go to the one device that has it.

## Names instead of addresses

Wherever a Traffic page lists an address - the top lists, both views of **Top conversations**, the chips, **Find** - it shows the address's name first when OneUptime knows one, with the address beside it: `mumbai-fs01` over `10.18.167.35`. An address nothing names is shown as itself. Under the pointer, a name cut short is shown whole.

A name comes from the first of these that names the address:

| Order | Where the name comes from | What names the address |
| ----- | ------------------------- | ---------------------- |
| 1 | **Address Names** | A name someone gave this address under **Network** -> **Settings** -> **Address Names** |
| 2 | Network devices | A device polled at the address, or listing it under **Other Addresses** |
| 3 | Hosts | A host whose agent reports the address |
| 4 | Cloud resources | A cloud resource your cloud account lists the address for |
| 5 | Kubernetes | A node that holds the address, then a pod (a pod on its node's own network has the node's address) |
| 6 | DNS | The address's reverse DNS name, looked up by the probe that received the flows |

A record names only the traffic of a time it was there: a host first seen after the time range, or a pod gone before it, does not name that range's traffic. A name someone gave a subnet - `10.18.167.0/24` is "Mumbai office" - is shown beside every address in it, never instead of the address's own name; where named subnets overlap, the narrowest one is shown.

### One address

Click an address, or find it, and the page narrows to it with a card over the numbers that says who it is: the name, where the name comes from, the address with a button to copy it, and the named subnet it is in. The card has the next step:

- **Open host**, **Open device** or **Open cloud resource**, when the name is that record's. Change the name there.
- **Name this address**, when nothing names it or only DNS does. The address is filled in; widen it to a subnet, such as `10.18.167.0/24`, to name the whole subnet instead.
- **Edit in Settings**, when the name is an Address Name. It opens **Address Names**, where the name is changed.

**Name this address** is for who may add network devices, and **Edit in Settings** for who may change them. Everyone who may read them sees the names.

### Address Names

**Network** -> **Settings** -> **Address Names** lists the names people gave addresses and subnets that nothing else names: a partner's VPN gateway, a SaaS endpoint, the guest Wi-Fi. **Create Address Name** asks for the name and for one IP address (`10.0.0.5`, `2001:db8::5`) or a subnet (`10.18.167.0/24`). A subnet is kept as its first address and its length, so `10.18.167.35/24` is saved as `10.18.167.0/24`. Each address or subnet has one name.

### DNS names from the probe

DNS names are looked up by the probe that received the flows, on the resolver its host uses: inside your network, where private addresses have names. The probe keeps a name only when the name's own A or AAAA records point back to the address, so a stale or forged reverse record names nothing, and a name in the probe host's hosts file is used as it is. It sends the names with the flows, and they are kept with them: a time range shows the names its addresses had then.

The lookups never hold the flows up. The busiest addresses are looked up first, at most 300 a minute and eight at a time; a name is kept for an hour, an address with no name for 30 minutes, and a lookup that failed is asked again after 5 minutes. Loopback, link-local, multicast and broadcast addresses are never looked up. The global probes of a hosted OneUptime, which every account shares, look up public addresses only; your own probes, and the probes of your own OneUptime installation, look up private addresses too.

| Variable                            | What it does                                                        | Default |
| ----------------------------------- | ------------------------------------------------------------------- | ------- |
| PROBE_FLOW_NAME_LOOKUP_ENABLED      | Set to `false` to stop looking up the flows' addresses in DNS       | true    |
| PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE  | Addresses looked up per minute; `0` stops the lookups               | 300     |
| PROBE_FLOW_NAME_DNS_SERVERS         | DNS servers to ask instead of the host's resolver, such as `10.0.0.53, 10.0.0.54:5353` | none |

## Reading the numbers

- **Sampling.** A device that samples - sFlow always does, and NetFlow or IPFIX can - reports one packet in every N. The probe multiplies the counts by N, so the page shows estimates, and says so under the four numbers. They are accurate for heavy traffic and rough for a few packets.
- **Counted twice.** Traffic that passes through two exporting devices is reported by both. A device's page counts it once; a site's or the network's page counts it once per device that reported it.
- **Applications.** An application is the protocol and the service port, named after the service usually on that port. It is not deep packet inspection: HTTPS on port 9443 is shown as TCP port 9443. The client's short-lived port is left out, so a thousand browser connections to one server are one application.
- **Peak** is the rate of the busiest slice of the chart, so a shorter time range, with shorter slices, shows a sharper peak. **Average** is the bytes over the whole time range.
- **Time.** A flow counts in the slice it started in. A long download is reported as several flows, one for every minute it runs, which is why the devices' active timeout should be 60 seconds.
- **Meraki's newest minutes.** Meraki reports uplink usage a few minutes after it happens, and applications, destinations and clients every two hours. A chart ends at the newest window read, the page says how far that is, and **Average** is of that stretch: minutes not reported yet do not count as silence. A short time range can fall between two reads of the applications: the lists then say when the newest is from.

## What is not included

- **Alerts on flows.** There is no flow-based monitor yet. To alert on a busy link, use the interface utilization alerts of the [Network Device monitor](/docs/monitor/network-device-monitor), which read SNMP.
- **Application names beyond the port.** There is no deep packet inspection, and Cisco NBAR application names are not read.
- **Conversations and packets from the Meraki dashboard API.** It says what each network reached, not which client talked to it, and it counts no packets or errors on an uplink: send NetFlow from the MX appliances as well to see them.
- **Anomaly detection** on traffic.
- **Interface names from flow records.** Interface names and speeds come from the device's SNMP walk; a device that is not walked shows interface numbers.

## Troubleshooting

If the Traffic page still shows its set-up steps:

- **Is the probe receiving anything?** The network's Traffic page lists every address that sent flows in the last hour under **Sending flows**. If the device is there as **Not a device yet**, it sends from an address that is not its hostname: add that address to its **Other Addresses**.
- **Firewalls and Docker.** Allow UDP 2055, 4739 and 6343 from the device to the probe, and publish the ports if the probe runs in Docker.
- **The probe's log.** Once a minute the probe logs what it could not read: datagrams in an unsupported format (NetFlow v1, v6, v7 or v8, or sFlow before version 5), malformed datagrams, data waiting for a template, and datagrams dropped over `PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE`.
- **Templates.** NetFlow v9 and IPFIX send the layout of their records as templates. The probe holds data that arrives before its template for up to 10 minutes; set the device to send its templates every 60 seconds so the page fills in within a minute.
- **A global probe.** A device polled by a global probe cannot send flows to it from a private network. Run a custom probe on the device's network and pick it in the device's settings.

If an address shows no name:

- **Give it one.** Click it, then **Name this address** on the card over the numbers.
- **Its DNS names.** The name's own A or AAAA record must point back to the address; a reverse record alone is not enough. A name added to DNS names the flows that arrive after it.
- **The probe's resolver.** If the probe's host cannot see your internal DNS, set `PROBE_FLOW_NAME_DNS_SERVERS` to a DNS server that holds your reverse zones.

If a Meraki connection says it cannot read:

- **The key is refused.** Copy it again from the Meraki dashboard, and check the **Dashboard region**: a key reads only the dashboard it was made in. Paste the new key with **Update API key** on the connection.
- **The key cannot read the organization.** Turn on API access for the organization under **Organization** > **API & Webhooks**, or use the key of one of its administrators.
- **No applications on some networks.** Their traffic analysis is off: turn it on under **Network-wide** > **General** > **Traffic analysis**.
- **Meraki asked OneUptime to slow down.** Other applications are using the organization's API budget. OneUptime reads more slowly and carries on.
- **This OneUptime cannot reach the API.** Allow HTTPS (port 443) from OneUptime's servers to `api.meraki.com`, or your region's API host.
