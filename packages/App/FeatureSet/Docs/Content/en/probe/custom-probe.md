# Custom Probes

A custom probe is a small agent you run inside your own network. It checks the monitors you add it to, such as internal websites, APIs and servers behind your firewall, and sends the results to OneUptime. It only connects out, over HTTPS, so nothing in your network has to accept connections from the internet. To choose between a probe, an agent, a collector and a Runner, see [Which One Do I Use?](/docs/introduction/which-one#probe-agent-collector-or-runner).

:::cards
- [How it works](#how-it-works): What the probe does, and how OneUptime knows it is running.
- [Install a probe](#install-a-probe): Create it in OneUptime, run it with Docker, Docker Compose or Kubernetes, and add it to monitors.
- [Environment variables](#environment-variables): Every setting the probe reads, with its default.
- [Diagnosing a Disconnected Probe](#diagnosing-a-disconnected-probe): Find where the probe's requests to OneUptime stop.
:::

## How it works

```mermaid title="What a custom probe does"
sequenceDiagram
    participant P as Custom probe
    participant O as OneUptime
    P->>O: I am running<br/>(every minute)
    P->>O: Which of my monitors<br/>are due?
    O-->>P: The monitors to check
    Note over P: Checks each one<br/>on your network
    P->>O: Send the results
    Note over O: Updates status, opens<br/>incidents or alerts
```

- **The probe connects out.** Every request goes from the probe to `ONEUPTIME_URL` over HTTPS. Nothing has to reach the probe from outside your network.
- **It checks only its own monitors.** The probe asks OneUptime for the monitors it is added to, checks each one when it is due, and sends back the result. OneUptime decides from the results whether a monitor's status changes.
- **OneUptime watches that it runs.** Every request from the probe counts as a sign of life, and the probe sends one at least every minute. After about three minutes without one, the probe shows **Disconnected**, and its owners are told. A probe with no owners tells the Project Owners. To be paged as for any outage, with one incident until it is back, add a [Probe Status Monitor](/docs/monitor/probe-status-monitor): **Monitor this probe** on the probe's page creates one.

## Before you begin

- **The Growth plan, on OneUptime Cloud.** Creating a probe needs it. A self-hosted installation has no plan limits.
- **Permission to create probes.** Project Owners, Project Admins and Project Members have it, and so does anyone whose role lets them create probes.
- **A machine in the network you want to monitor.** It needs Docker, Docker Compose or Kubernetes, a route to the services the probe will check, and outbound HTTPS to `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Install a probe

:::steps
### Create the probe

Open **Monitors → Settings → Probes** and click **Create Probe**. Give it a **Name** and a **Description**: both are required. **More fields** holds the **Probe Logo**, **Add to new monitors**, which starts every new monitor with this probe selected, and **Labels**.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

### Copy its ID and key

The probe needs its ID and key to connect. To copy them, open the probe's menu in the **Custom Probes** table and pick **Show ID and Key**. Everyone who can see the table can copy a probe's ID; its key is shown only to Project Owners and Project Admins, who see **Show ID and Key** where the others see **Show ID**.

Project Owners and Project Admins can also click the probe: the **Set up your Custom Probe** card on its page shows the Docker command with its ID and key already filled in.

### Run the probe

Run it on the machine you picked, with the probe's ID and key. If you host OneUptime yourself, set `ONEUPTIME_URL` to your installation's URL instead of `https://oneuptime.com`.

Every OneUptime serves the install script for its own release: the command below downloads it from `https://oneuptime.com`, so on a self-hosted OneUptime replace it with your URL. The install script is saved as `install.sh` first, so you can read it before you run it.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

Then start it with `docker compose up -d`.
@tab Kubernetes
Put the probe's key in a Secret first, so that the Deployment does not hold it:

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

Then apply it with `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

Host networking (`--network host`, `network_mode: host`) lets the probe use the host's own network, IPv6 included. See [Monitoring IPv6 destinations](#monitoring-ipv6-destinations) before you run it without host networking.

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

Without host networking, as in the Kubernetes Deployment above or with Docker on a bridge network, the probe's checks leave the machine from the host's own address, which the probe cannot see from inside its container. `PROBE_HOST_IP_ADDRESSES` tells it that address, so that [Security Events](/docs/telemetry/security-events) knows the probe's polling, discovery sweeps and monitor checks for its own work. The Kubernetes Deployment sets it from `status.hostIPs`, which holds both addresses of a dual-stack node; on Kubernetes older than 1.29, use `status.hostIP`. On a Docker bridge network, give the host's address yourself, such as `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

This runs every kind of monitor but synthetic ones. For those the probe needs a browser runner beside it, which the install script starts too: see [Run synthetic monitors](#run-synthetic-monitors).

### Check that it connects

Within a minute or two, the probe's **Status** in the **Custom Probes** table reads **Connected**. If it still reads **Disconnected**, the probe's log says why: see [Diagnosing a Disconnected Probe](#diagnosing-a-disconnected-probe).

### Check a monitor from the probe

A probe checks only the monitors it is added to. A new monitor picks its probes on the **Probes & Interval** step of **Create Monitor**. For a monitor that already exists, open it and go to **Configuration → Probes & Interval**. The page has three cards:

- **Monitoring Interval**: how often each of the monitor's probes checks it. Pick an interval and it is saved at once. Synthetic, Custom Code and SSL Certificate monitors are offered every 5 minutes or longer; one already on a shorter interval, or on a schedule set through the API, keeps it and shows it in the list.
- **Probes**: click **Add Probe** and pick your custom probe. To stop a probe checking this monitor, turn it off with **Edit** in the row's menu, or delete the row.
- **Probe Agreement**: how many of the monitor's probes must see the same result before its status changes, typed into the sentence "Change this monitor's status when ... probes agree". Leave the box empty for all of them. Only probes that are turned on and connected take part, so a number higher than that also means all of them. A probe that has not been able to check this monitor for 15 minutes or longer, such as one without a browser for a synthetic monitor, takes no part until it checks the monitor again. The number is saved when you leave the box or press **Enter**.

Monitors that probes do not check (Manual, Incoming Request, Incoming Email, Server, Network Device and the telemetry monitors) have no Probes & Interval page.
:::

> [!TIP]
> A probe that should check private addresses, such as `http://10.0.0.5/health`, needs `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Probes refuse private addresses until you allow them: see [Private Network Access](/docs/self-hosted/private-network-access). If you do not need passive Syslog or flow collection on host ports, set `PROBE_SYSLOG_RECEIVER_ENABLED=false` and `PROBE_NETFLOW_RECEIVER_ENABLED=false` (or use your server's `/install/probe` script, which disables them by default).

## Run synthetic monitors

The probe has no browsers of its own. [Synthetic monitors](/docs/monitor/synthetic-monitor) run in a second container beside it, the browser runner (`oneuptime/browser-runner`), which holds Chromium and Firefox. Without one, the probe checks every other kind of monitor, but a synthetic monitor that no other probe checks is not checked at all: its page says so, and its owners are told once. The install script starts a browser runner beside the probe. Set the probe up the other ways like this:

:::tabs
@tab Docker
Start the browser runner:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

Then remove the probe with `docker rm -f oneuptime-probe`, and run it again with three more lines:

```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner:ro \
  -e PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100 \
  -e PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100
      - PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner:ro
    network_mode: host
    restart: unless-stopped

  browser-runner:
    image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
    user: "65532:65532"
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner
    network_mode: host
    restart: unless-stopped

volumes:
  browser-runner-key:
```

Then start both with `docker compose up -d`.
@tab Kubernetes
Add the browser runner to the probe's pod in `oneuptime-probe.yaml`, and these lines to the probe's own container:

```yaml title="oneuptime-probe.yaml"
spec:
  template:
    spec:
      containers:
        - name: oneuptime-probe
          env:
            - name: PROBE_BROWSER_RUNNER_URL
              value: "http://127.0.0.1:4100"
            - name: PROBE_BROWSER_RUNNER_KEY_FILE
              value: "/run/oneuptime-browser-runner/key"
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
              readOnly: true
        - name: browser-runner
          image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
          securityContext:
            runAsUser: 65532
            runAsGroup: 65532
          resources:
            requests:
              memory: 256Mi
            limits:
              memory: 2Gi
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
      volumes:
        - name: browser-runner-key
          emptyDir:
            medium: Memory
```

Then apply it with `kubectl apply -f oneuptime-probe.yaml`. With its 2Gi memory limit, the browser runner runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor#limits) says what more checks at once need.
@tab install.sh
The install script starts both. For a probe installed before OneUptime 18.8, run `install.sh` again with the same ID and key: it adds the browser runner, and keeps the settings in the probe's `.env`.
:::

The browser runner listens on `127.0.0.1` only, and takes a check only with the key it writes to the shared folder each time it starts, so nothing but the probe uses it. It runs as the probe's user, `65532`, so that the probe can read the key.

Where another program holds port 4100, as on a server that runs OneUptime itself, set `PORT` on the browser runner to a free port, and the same port in `PROBE_BROWSER_RUNNER_URL`. The install script takes `PROBE_BROWSER_RUNNER_PORT`. If the probe goes [through a proxy](#connecting-through-a-proxy), give the browser runner the same `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` and `NO_PROXY`: its browsers go through the proxy too.

:::details A second global probe on Docker Compose
Docker Compose starts one browser runner, for `probe-1`. If you run `probe-2` of `docker-compose.base.yml` too, give it one of its own in `docker-compose.override.yml`, then run `npm start`:

```yaml title="docker-compose.override.yml"
services:
  probe-2:
    image: oneuptime/probe:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: probe-2
    environment:
      PROBE_BROWSER_RUNNER_URL: http://127.0.0.1:4101
      PROBE_BROWSER_RUNNER_KEY_FILE: /run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

  browser-runner-2:
    image: oneuptime/browser-runner:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: browser-runner
    environment:
      PORT: 4101
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

volumes:
  browser-runner-2-key:
```
:::

## What a probe needs to ping

The probe's image runs as user `65532`, not as root. Docker, and Kubernetes with most container runtimes, give a container the `NET_RAW` capability, and the image hands it on to `ping`, network discovery and packet captures. A probe started with one of the commands above needs nothing more.

A probe that cannot ping says so on its page, under **Self-Checks**, with the reason. It needs one of these:

- **The `NET_RAW` capability.** Add it with `--cap-add NET_RAW` in Docker, `cap_add` in Docker Compose or `securityContext.capabilities.add` in Kubernetes. With a Docker release before 26, leave out `no-new-privileges`: it keeps the capability from any user but root.
- **A `net.ipv4.ping_group_range` that includes its user.** With host networking the host's value counts: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. In Kubernetes, set it under `securityContext.sysctls` of the probe's pod. This is enough for Ping and IP monitors and for discovery, not for packet captures.

A receiver on a port below 1024, such as UDP 162 for SNMP traps, needs the `NET_BIND_SERVICE` capability in the same way, or a `net.ipv4.ip_unprivileged_port_start` no higher than the port.

## Update a probe

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

The [browser runner](#run-synthetic-monitors) beside a probe comes from the same release: update `oneuptime/browser-runner` with the probe, in the same way. `update.sh` updates both.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Then run the command from [Run the probe](#run-the-probe) again.
@tab Docker Compose

Set the probe's `image` in `docker-compose.yml` to `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, then:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Write the same image in `oneuptime-probe.yaml`, so that applying the file again keeps it.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` is in the probe's folder, `./oneuptime-probe` unless you set `ONEUPTIME_PROBE_DIR`. It asks OneUptime which release it runs, starts the probe from that release's image and writes the release into the probe's `.env`. When OneUptime cannot be reached, it changes nothing and says so. For a probe installed before the install script wrote `update.sh`, run `install.sh` again with the same ID and key.

To keep the probe on OneUptime's release with nobody running `update.sh`, set `ONEUPTIME_PROBE_DAILY_UPDATE=true` when you run `install.sh`: it adds `update.sh` to the crontab of the user who runs it, once a day.
:::

The probe's page shows the release it runs, under **Probe Status**. A probe older than 17.1.0 cannot make the codes of a [one-time code secret](/docs/monitor/monitor-secrets#signing-in-with-a-one-time-code): its page says so, and so does the form of a monitor it checks. The same goes for a probe too old to send an API monitor's request body that is a JSON array, a single value or text, or to ask for the [LDAP answer](/docs/monitor/port-monitor#directory-servers) that a Port monitor requires.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

When a probe falls a major release or more behind OneUptime, its owners are told once, with what it misses and a link to this section; a probe with no owners tells the Project Owners. They are told again only when it falls behind a later major release, or when it falls behind again after it was updated. Each person chooses how they hear of it with **Probe a major release behind**, under **User Settings → Notification Settings**: it starts on by email. A probe behind only by minor releases says so on its page, and nobody is told.

## What a probe sends when it checks in

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

Each request also names the probe and its release in the `User-Agent` header, such as `OneUptime-Probe/19.0.0`. A firewall in front of a self-hosted OneUptime can let probes through by that name: see [Let probes, agents and the CLI through a firewall](/docs/installation/docker-compose#let-probes-agents-and-the-cli-through-a-firewall).

| Field | Sent | What OneUptime does with it |
| --- | --- | --- |
| `probeVersion` | With every request | Keeps the release the probe runs. Its page and **Custom Probes** say when it is older than OneUptime, and its owners are told once when it falls a major release behind. |
| `probeCapabilities` | With every request | Hands the probe only the work it can do. A check that needs a newer probe fails, with a sentence saying to update it. |
| `probeInterfaceAddresses` | Once a minute | Keeps the addresses on the probe's network interfaces, and those `PROBE_HOST_IP_ADDRESSES` gives it. [Security Events](/docs/telemetry/security-events) knows the probe's own polling, discovery sweeps and monitor checks in your network flows by them, and the blocklist never blocks them. Loopback, link-local and multicast addresses are left out. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime also keeps the address the probe checks in from, as it sees it: your network's NAT, when it has one. The probe's page shows both under **Probe Status**, as **Check-In Address** and **Interface Addresses**, to whoever can read the probe, and neither for a probe that has not checked in yet.

What a probe says of its own addresses is its word, and anyone holding its key could say any address. So Security Events never sets traffic aside for its address alone: each host and port it reached must also be one the probe is set to reach, and anything beyond that is reported, naming the probe.

## Connecting through a proxy

If the probe has to go through a proxy to reach OneUptime or the sites it checks, give it the proxy's address:

| Variable | What it does |
| --- | --- |
| `HTTPS_PROXY_URL` | The proxy for HTTPS addresses, which includes OneUptime itself and most sites. |
| `HTTP_PROXY_URL` | The proxy for plain HTTP addresses. |
| `NO_PROXY` | Hosts the probe reaches directly, separated by commas. |

Write a proxy's address as `http://proxy.example.com:8080`, or `http://username:password@proxy.example.com:8080` when it asks for a user name and password. Most proxies serve both kinds of address, so set both variables to the same URL.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

What goes through the proxy:

- **The probe's own requests to OneUptime.**
- **The HTTP checks of monitors**: Website, API, External Status Page, SSL Certificate, Synthetic and Domain monitors. SSL Certificate and Synthetic monitors use `HTTPS_PROXY_URL`, or `HTTP_PROXY_URL` when only that one is set. The requests of Custom Code monitors go directly, without the proxy.
- **Not the other checks.** Ping, Port, DNS, SNMP and the other checks that are not HTTP connect directly.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

## Monitoring IPv6 destinations

A probe can monitor an IPv6 destination only if the probe's own network has IPv6:

- **Docker with `--network host`, or Compose with `network_mode: host`** (the setups above): the probe shares the host's network, so it has IPv6 exactly when the host does.
- **A Docker bridge network** (what you get without host networking): no IPv6, unless IPv6 is turned on for that network (see below).
- **Kubernetes**: pods have IPv6 only on a dual-stack or IPv6-only cluster.

To check, ping a public IPv6 address from inside the probe:

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received` means the probe can reach IPv6 destinations. If the probe has no usable IPv6, `ping` fails at once and the error says why:

| Error | What it means |
| --- | --- |
| `Network is unreachable` | The probe's network has no IPv6 route: a Docker bridge network without IPv6, an IPv4-only Kubernetes cluster, or a host with no IPv6 connectivity. |
| `Cannot assign requested address` | IPv6 is turned off in the probe's network namespace. Check `net.ipv6.conf.all.disable_ipv6` and `net.ipv6.conf.lo.disable_ipv6`: in [a container that shares the probe's network](#test-from-inside-the-probe), `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` prints `1` when it is off. With host networking these are the host's settings. |
| `Address family not supported by protocol` | The kernel was booted with `ipv6.disable=1`, so the machine has no IPv6 at all. Remove it from the kernel command line and reboot, or run the probe on another machine. |

In each case nothing was sent to the destination, so the probe cannot tell whether it is up. The check still fails, but a Ping monitor's failure reason names the probe instead of saying the destination did not reply:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

The network path captured with the failure says `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Fix the probe's network, or move the monitor to a probe that has IPv6.

### IPv6 without host networking

If you cannot use host networking, attach the probe to a Docker network with IPv6 turned on. The host itself still needs IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 and later picks an IPv6 subnet for the network and masquerades the probe's outbound IPv6 behind the host's address. Older versions need an explicit IPv6 subnet (for example `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) and `"ip6tables": true` with `"experimental": true` in `/etc/docker/daemon.json`. With Docker Compose, remove `network_mode: host` and set `enable_ipv6: true` on the probe's network.

## NetBIOS name lookups in discovery scans

A [network discovery scan](/docs/monitor/network-device-monitor) with **Look up Windows names (NetBIOS)** turned on sends NetBIOS name queries (NBSTAT) from the probe, to every host that has no SNMP system name. For scans that use it, allow this traffic:

- **Which hosts are queried:** every discovered host that has no SNMP system name, and only at private addresses (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) or carrier-grade NAT addresses (`100.64.0.0/10`). Public addresses are never queried. Hosts that have no reverse-DNS (PTR) name either are asked first, and hosts that have one after them.
- **Outbound:** UDP from one ephemeral (random, high-numbered) source port on the probe to UDP port 137 on those hosts. The proxy settings above do not apply to it.
- **Inbound:** the replies, from UDP port 137 on each host back to that ephemeral port. A stateful firewall allows them automatically. Without them, the hosts keep being named by their IP address.

The lookup needs no extra container capability and works from Kubernetes pod networking. It queries at most 2,000 hosts per scan (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` raises that to 4,000), sends each unanswered host one more query, paces queries at about 100 per second, and stops at a time limit sized to that work - about 54 seconds for a full 2,000-host lookup, and never more than two minutes. Global probes never send NetBIOS queries, whatever the scan says, so run scans that need NetBIOS names from a custom probe. The option is on for new scans. NBSTAT queries to many hosts can trip intrusion detection rules, so turn it off on scans of networks where that matters, or tell your security team first.

## Environment variables

The probe reads its settings from its environment when it starts: change one, then restart the probe. A number the probe cannot read, or one outside the range a variable allows, is ignored and the default is used; the packet capture limits are kept within their range instead.

### Required

| Variable | What it is |
| --- | --- |
| `PROBE_KEY` | The probe's key, from **Show ID and Key**. The probe stops at startup without it. |
| `PROBE_ID` | The probe's ID, from **Show ID and Key**. The probe stops at startup without it. |
| `ONEUPTIME_URL` | Where OneUptime is: `https://oneuptime.com`, or your own installation's URL. The probe stops at startup without it. |

### Checking monitors

| Variable | Default | What it does |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | How many batches of monitors the probe checks at once. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | How many monitors are in a batch. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Retries after the first attempt of a failed monitor check, used when a step does not set its own retry count, so up to 4 attempts. `0` turns retries off. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Deadline for checking one monitor. A check that has not ended by then has failed, and the monitor is checked again in the next cycle. The default grows when the synthetic script timeout is raised, so a script is never cut short. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Timeout for synthetic monitor scripts, in milliseconds. |
| `PROBE_BROWSER_RUNNER_URL` | none | Where the probe's browser runner answers, such as `http://127.0.0.1:4100`. Without it, the probe runs no synthetic monitors. See [Run synthetic monitors](#run-synthetic-monitors). |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | none | The file the browser runner writes its key to. The probe sends the key with each check. |
| `PROBE_BROWSER_RUNNER_KEY` | none | The key itself, for a probe and a browser runner that share no folder: set the same one on both. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | A setting of the browser runner: set it to `true` there to run Chromium, in synthetic monitors, inside its own sandbox. Turn it on only when its container runs with a seccomp profile that allows the sandbox, such as Playwright's: without one, Chromium cannot start. While it is off, the browser runner logs a warning at startup. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Maximum synthetic monitor runs waiting for a browser slot on this probe before it stops claiming more, minimum 1. Defaults to four times the probe's synthetic concurrency (at least 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Timeout for custom code monitor scripts, in milliseconds. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Set to `true` to let Website, API, External Status Page and Custom Code monitors on this probe reach private addresses. See [Private Network Access](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | SSL Certificate, Website and API monitors on this probe ask a certificate's issuer whether it has revoked the certificate, as browsers do. Set to `false` to stop asking, for example on a probe with no internet access. An issuer the probe cannot reach is never taken as a revocation: the probe waits a few seconds for each responder it cannot reach, about once every 5 minutes. See [SSL Certificate Monitor](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Memory, in megabytes, this probe keeps certificate revocation lists (CRLs) in, minimum 1. Each CRL is kept until its issuer's next update, an hour at most, and is then downloaded again only if it has changed. If the CRLs your monitors use do not fit, the probe downloads some of them before they are due, and logs a warning at most once an hour. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | How many network devices the probe polls at once. Raise it for a probe that polls many devices. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Maximum traceroutes the probe runs at once after failed network monitor checks, from 1 to 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | Set to `false` in a network without internet access: the probe then asks no site on the internet whether it is online, and reports every failed check as it is. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

The limits a synthetic monitor runs within (how many run at once, their memory and their disk) are on the [Synthetic Monitor](/docs/monitor/synthetic-monitor) page.

### Talking to OneUptime

| Variable | Default | What it does |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | none | The proxy settings: see [Connecting through a proxy](#connecting-through-a-proxy). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Deadline for each request the probe sends to OneUptime. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Log a warning for requests to OneUptime slower than this. |
| `PROBE_HOST_IP_ADDRESSES` | none | The host's IP addresses, separated by commas, for a probe without host networking: listed beside the probe's own each time it checks in. See [Run the probe](#run-the-probe). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Maximum monitor check results the probe groups into one batch request to OneUptime, from 1 to 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Maximum wait, in milliseconds, before the probe sends a partial batch of check results, from 0 to 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Maximum unsent check results buffered in memory on the probe while OneUptime is busy or cannot be reached, from 1 to 50000. Together they take at most 256 MB. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Maximum network device poll results the probe groups into one batch request to OneUptime, from 1 to 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Maximum wait, in milliseconds, before the probe sends a partial batch of network device poll results, from 0 to 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Maximum unsent network device poll results buffered in memory on the probe while OneUptime is busy, from 1 to 20000. Together they take at most 256 MB. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#what-a-probe-sends-when-it-checks-in). |

For the probes a self-hosted OneUptime runs, `PROBE_SEND_RECENT_LOGS` is `GLOBAL_PROBE_1_SEND_RECENT_LOGS` in `config.env` with Docker Compose (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` for the probe named by `GLOBAL_PROBE_2_NAME`), or `probes.<name>.sendRecentLogs` in the Helm chart's values.

### Network discovery

| Variable | Default | What it does |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 minutes) | Deadline for one network discovery sweep, after which it is abandoned and the scan is reported failed. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | How often a running discovery sweep uploads the hosts it has found so far, so a long scan shows progress and its devices can be imported before it finishes. Minimum `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Fixed number of addresses a discovery sweep probes at once. Leave unset (or `0`) to size it from the scan's target, which is what you want unless the probe container is unusually small or unusually large. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Time limit, in milliseconds, for looking up reverse DNS (PTR) names for the hosts a sweep found. See below. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | How many hosts one scan's NetBIOS lookup may ask. See below. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Maximum independent discovery scans running on this probe at once, from 1 to 16. See below. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: leave it unset (or `0`) to size the limit from the number of hosts: 60 seconds for up to about 860 hosts, growing to at most 10 minutes. You can set it from 1000 to 1200000. Hosts the lookups do not reach in time get no reverse DNS name (they are listed by IP address unless SNMP or NetBIOS names them), and the scan's status message says how many were missed. A lookup that times out or fails is retried once while the limit lasts, asking each of the probe's nameservers in turn. Raise it for a large network behind a slow DNS server.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: for scans with NetBIOS names turned on, the lookup asks every host with no SNMP system name, hosts with no reverse-DNS name first. Leave it unset (or `0`) to keep the built-in cap of 2,000; you can set it from 1 to 4000. Hosts over the cap are not asked, and the scan's status message says how many. Raising it lengthens the lookup as well (the time limit is sized from it: about 104 seconds at 4,000 hosts) and puts more NBSTAT datagrams on the network, which intrusion detection rules watch for.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: the probe checks for another pending scan every minute while capacity is available, so a long scan does not block all other scans. When all slots are occupied, additional scans remain pending until a slot is free. Each scan has its own host concurrency, so resource usage grows with both settings; lower either limit for small containers. Set this to 1 to run scans sequentially.

Upgrade the OneUptime server before upgrading custom probes to use concurrent discovery. The server must support excluding scans that the probe is still running, so editing a running scan safely queues its new configuration. When connecting an updated probe to an older server, set `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` until the server is upgraded.

### Packet capture

| Variable | Default | What it does |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | off | Set to `true` to let people with the permission start packet captures on this probe from the dashboard. Captures also need host networking and the `NET_RAW` capability. See [Packet Capture](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | The longest packet capture this probe runs, from 5 to 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | The largest packet capture file this probe makes, from 1 to 25. |

### What the probe listens on

A probe makes outbound connections only, unless you turn on a listener, or keep one that is on by default:

| Listener | Setting | Default | Read more |
| --- | --- | --- | --- |
| Incoming requests and heartbeats | `PROBE_INGRESS_PORT` | Off | [Incoming Request Ingress](/docs/probe/incoming-request-ingress) |
| SNMP traps | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | On, UDP 162 | [Network Device Monitor](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | On, UDP and TCP 5140 | [Network Events](/docs/monitor/network-events) |
| NetFlow, IPFIX and sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | On, UDP 2055, 4739 and 6343 | [Network Traffic](/docs/monitor/network-traffic) |
| Health checks | `PORT` | On, TCP 3874 | `/status/live` and `/status/ready` |

Inside a container, a port is reachable from other machines only with host networking or when you publish it.

The syslog receiver forwards at most `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` messages a minute, `600` by default. Past that it still forwards the messages of a device that sent less than a tenth of that, up to as many again, and those it reads as network events, up to as many again. It drops the rest, and logs how many it dropped and which address sent the most.

While OneUptime cannot be reached, also when the probe starts before OneUptime does, the probe keeps the SNMP traps, syslog messages and flow records that come in, and sends them once OneUptime answers, the oldest first. It keeps up to 2,000 traps, 5,000 messages and 15,000 flow records, fewer when they are large; past that it drops the oldest and logs how many. They are only in the probe's memory, so restarting the probe loses them.

The probe also keeps what its checks find meanwhile, and sends it with the time of each check. A result waits until its monitor is due for its next check, at most a day, and is left out when a newer one follows. At most `PROBE_INGEST_MAX_QUEUE_SIZE` results wait, also only in the probe's memory.

`PROBE_NAME` and `PROBE_DESCRIPTION` are read only by probes that register themselves with `REGISTER_PROBE_KEY`, such as the probes a self-hosted installation runs for every project. Such a probe sets its name and description again each time it starts, so they are changed in these variables, not in the Admin Dashboard. A custom probe takes its name and description from the dashboard.

## Troubleshooting

### Diagnosing a Disconnected Probe

A probe is flagged `Disconnected` when its requests to OneUptime stop succeeding. The probe's log says where each failed request got stuck, so you rarely have to guess.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Read the environment block printed at startup

Every probe prints its settings at boot, in a line that starts with `Settings of this probe`: the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, its version and the operating system it runs on. Its page shows them under **Startup Settings**. Include them whenever you report a problem.

#### Find the failure report

Every failed request to OneUptime logs a line with `stalledAt` and what that means. `stalledAt` is the phase the request never got past:

| `stalledAt` | What it means |
| --- | --- |
| `SocketAssignment` | Nothing left the machine. The socket pool was saturated, or a configured proxy never completed its CONNECT tunnel. |
| `TcpConnect` | The machine sent SYN and got nothing back — a firewall or security appliance is dropping packets, or the host is unreachable. |
| `TlsHandshake` | TCP connected, TLS never finished. Usually a TLS-inspecting middlebox. |
| `RequestSend` | Connected, but the request was never fully written — the far end stopped reading. |
| `WaitingForServerResponse` | The request was delivered and the server sent nothing back. **The probe's network is fine** — check the OneUptime server, its load balancer and its reverse proxy. |
| `ResponseBody` | The server started answering and stalled part-way through. |
| `Unknown` | The probe could not tell where the request stopped. The connectivity self-test below is the next thing to read. |

#### Read the connectivity self-test

After three consecutive failures the probe tests the same server one layer at a time — DNS, then TCP, then TLS, then a real HTTP round trip — and logs each stage with its timing. The first stage that fails is your answer. When a proxy is configured, the probe tests the hop to the proxy, because that is the only hop it actually makes. The test runs at most once every five minutes.

#### Watch for slow requests before they become failures

Requests that succeed but take longer than `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` are logged with their elapsed time. A probe that starts logging 20-second requests is on its way to crossing the 45-second deadline.
:::

On the OneUptime server side, a probe request that is answered slowly — or that the probe gave up on before a response was sent — is logged there too, with the probe's id. Those two logs together tell you which side of the connection is at fault.

### A probe is behind

A probe is **Behind** when its monitors wait more than a minute past their check time, so they are checked less often than set. Its **Status** in the **Custom Probes** table then says how far behind it is, such as 15 minutes: how long its longest-waiting monitor has waited past its check time. Its page says the same, and since when, under **Monitor Checks**. For the probes a self-hosted OneUptime runs itself, OneUptime Health in the Admin Dashboard says so too, with how far behind and since when. The same goes for the network devices it polls: when they wait more than a minute past their poll time, its **Status** reads **Behind** too, and its page shows **Network Device Polls** with how far and since when. A device waiting its turn then keeps its monitors' status rather than going offline, and the probe's owners are told once: see [Network Device Monitor](/docs/monitor/network-device-monitor#one-device-at-a-time). Master admins are told when a global probe falls behind, and a [Probe Status monitor](/docs/monitor/probe-status-monitor) can raise an alert when one of yours does.

A probe can also fall behind because OneUptime is not handing it its work: OneUptime's App replicas answer most probes' requests for work busy, and every probe falls behind at once. Its page then says so, and since when, in place of what to change on the probe. Nothing on the probe needs to change, and it catches up once OneUptime hands the work out again. On a self-hosted OneUptime, OneUptime Health in the Admin Dashboard names those App replicas and says what to do, starting with restarting them. Master admins are told by their [Outage Notifications](/docs/emails/email-providers#be-told-when-email-or-the-probes-stop), and each of those replicas writes a `Probe alarm:` line to its log.

A probe checks up to `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitors at once, 500 with its defaults, and asks for more as soon as it has room. It asks for its monitors at the same moment of every minute, and when getting through what is due runs into the next minute, it asks earlier in the minute from then on, so its monitors are still checked every minute. It falls behind when more monitors are due than it can check, for example when many of their checks run until they time out. To let it catch up:

- Update the probe. An older probe asks for its monitors only once a minute, so it checks at most `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitors a minute.
- Let it check more monitors at once: raise `PROBE_MONITORING_WORKERS`, then restart the probe. For the probes a self-hosted OneUptime runs, that is `GLOBAL_PROBE_1_MONITORING_WORKERS` in `config.env` with Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` for the probe named by `GLOBAL_PROBE_2_NAME`), or the probe's `monitoringWorkers` in the Helm chart's values.
- Give it more CPU and memory, or run another copy of it with the same `PROBE_ID` and `PROBE_KEY`: the copies share its monitors.

A probe polls up to `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` network devices at once, 25 with its defaults, and asks for more as soon as it has room. It falls behind on them when more devices are due than it can poll, for example when many of them do not answer and their polls run until they time out. To let it catch up:

- Update the probe. An older probe asks for its devices only once a minute, so it polls at most `NETWORK_DEVICE_POLL_FETCH_LIMIT` devices a minute, 250 by default.
- Let it poll more devices at once: raise `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, then restart the probe. For the probes a self-hosted OneUptime runs, that is `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` in `config.env` with Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` for the probe named by `GLOBAL_PROBE_2_NAME`), or the probe's `networkDevicePollConcurrency` in the Helm chart's values.
- Give it more CPU and memory, or run another copy of it with the same `PROBE_ID` and `PROBE_KEY`: the copies share its devices.
- Move some of its devices to another probe.

While it is behind on its devices, its page says how many it polls a minute, how many it needs to poll so that each is polled as often as set, and what to set `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` to on how many copies of it to keep up. The notice its owners get says the same. For the probes a self-hosted OneUptime runs itself, OneUptime Health in the Admin Dashboard says what to set.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run. Failed checks of a Synthetic or Custom Code monitor are held too when every address written in its script is public.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

In a network kept off the internet, set `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`, so that your firewall sees no attempts to reach these sites. The probe then asks none of them: not when it starts, not every ten minutes and not after a failed check. It does not try Google's, Microsoft's and Apple's mail servers either, as a probe that cannot ping does when a mail server on the internet does not answer on port 25. It reports every failed check as it is, and a custom probe's page says **Check Turned Off** under **Internet Access**.

For the probes a self-hosted OneUptime runs, set `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` in `config.env` with Docker Compose (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` for the probe named by `GLOBAL_PROBE_2_NAME`) and run `npm start`, or set `probes.<name>.holdResultsWhenOffline: false` in the Helm chart's values and run `helm upgrade`. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` and `probes.<name>.internetAccessCheckEnabled: false` turn the check off in the same way.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Test from inside the probe

A probe may reach other addresses and find other names than your computer. These commands show what the probe sees, run in its container:

| Command | What it shows |
| --- | --- |
| `ping -c 3 <address>` | Whether an address answers a ping. |
| `traceroute <address>` | The route to an address. |
| `oneuptime lookup <name>` | The addresses of a name, as the probe's checks find them. |
| `oneuptime lookup <address>` | The name of an address, from each of the probe's DNS servers. Network scans name hosts by it. |
| `oneuptime in-container fetch <URL>` | The HTTP status that a URL answers with, or why it does not answer. |
| `oneuptime in-container date` | The probe's clock. |

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe oneuptime lookup fileserver.example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- oneuptime lookup fileserver.example.com
```
:::

Probes from before 19.1 have `nslookup` instead of `oneuptime lookup`.

The probe's image has no shell and no other tools. To use your own, start a container that shares the probe's network:

:::tabs
@tab Docker
```bash
docker run --rm -it --network container:oneuptime-probe alpine sh
```
@tab Kubernetes
```bash
kubectl debug -it <probe-pod> --image=alpine -- sh
```
:::

### Other problems

:::details The probe stops right after it starts
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then about once a minute. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details The probe was working until someone reset its key
**Reset Probe Key**, on the probe's page, makes a new key and the old one stops working at once. Copy the new key with **Show ID and Key**, set it as `PROBE_KEY` and restart the probe.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details A monitor says it cannot reach a private address
Probes refuse private addresses until you allow them. Set `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` on the probe and restart it: see [Private Network Access](/docs/self-hosted/private-network-access).
:::

If you're still having trouble, create an issue on [GitHub](https://github.com/oneuptime/oneuptime) or [contact support](https://oneuptime.com/support).

## Next steps

:::cards
- [Creating a Monitor](/docs/monitor/create-monitor): Pick what to check, and which probes check it.
- [Incoming Request Ingress](/docs/probe/incoming-request-ingress): Let services without internet access send heartbeats through the probe.
- [Packet Capture](/docs/probe/packet-capture): Capture the traffic the probe sees, from the dashboard.
- [Private Network Access](/docs/self-hosted/private-network-access): Let a probe check private addresses.
:::
