# CrowdSec

Receive [CrowdSec](https://www.crowdsec.net/)'s alerts in OneUptime's Security Events as CrowdSec raises them, block the addresses on your project's blocklist with CrowdSec, and match your events against the addresses CrowdSec bans. CrowdSec's own notification plugin sends each alert to a CrowdSec connection, which opens cases from CrowdSec's detections. Once you turn blocking on, OneUptime bans each address and network you block through CrowdSec's Local API, challenges with a captcha where your bouncers can show one, and every bouncer that reads the Local API enforces it. When CrowdSec itself bans one of your own addresses, OneUptime says so at once. A threat intel feed reads CrowdSec's decisions as a bouncer does, so a sign-in or a VPN session from an address CrowdSec banned elsewhere is matched too.

:::cards
- [Set up the connection](#set-up-the-connection): A connection, and the notification that sends CrowdSec's alerts to it.
- [What is received](#what-is-received): How each CrowdSec alert becomes a security event.
- [Block addresses with CrowdSec](#block-addresses-with-crowdsec): Ban the addresses and networks on your blocklist in CrowdSec, or challenge them with a captcha.
- [Your own CA, and machines with a certificate](#a-local-api-behind-your-own-ca): Reach a Local API your own CA signed, and sign in with a TLS certificate.
- [When CrowdSec bans your own address](#when-crowdsec-bans-one-of-your-own-addresses): The case it opens, and the fix.
- [Read CrowdSec's decisions](#read-crowdsecs-decisions): The addresses CrowdSec bans, its community blocklist included, as a threat intel feed.
- [Read CrowdSec's blocklists](#read-crowdsecs-blocklists): The lists CrowdSec's Console serves, as a threat intel feed.
- [Troubleshooting](#troubleshooting): What each error means, and what to change.
:::

## How it works

```mermaid title="From a CrowdSec alert to a security event"
flowchart TB
    crowdsec["CrowdSec raises<br/>an alert"] --> profile["A profile sends it<br/>to the oneuptime<br/>notification"]
    profile --> post["The http plugin<br/>posts it to the<br/>connection"]
    post --> event["It is stored as<br/>a Detection Finding"]
```

CrowdSec's Local API hands each alert a profile sends to a notification to that notification's plugin. The connection's notification uses CrowdSec's `http` plugin: it posts the alert, in CrowdSec's own JSON, to the Security Events ingest with your ingestion key, naming the connection. OneUptime stores it as an [OCSF](https://schema.ocsf.io/) Detection Finding event (class `2004`), checks it against your detection rules, and opens a case from each of CrowdSec's own detections at or above the connection's **Open Cases From**. Nothing is polled: an alert arrives seconds after CrowdSec raises it.

## Before you begin

- In OneUptime, the Project Owner, Project Admin or Security Admin role. Security Members and Security Viewers can see connections, but cannot change them.
- CrowdSec 1.5 or later, with its Local API and the `http` notification plugin it ships with. This page is written against CrowdSec v1.8.2.
- Outbound HTTPS from the host that runs CrowdSec's Local API to your OneUptime.
- To block addresses too: OneUptime able to reach the Local API, and a machine for it, with a password or a TLS client certificate (see [Block addresses with CrowdSec](#block-addresses-with-crowdsec)).
- To read CrowdSec's decisions: OneUptime able to reach the Local API, and a bouncer for it (see [Read CrowdSec's decisions](#read-crowdsecs-decisions)).

## Set up the connection

:::steps
### Add the connection in OneUptime

Open **Products → Security Events → Connections** (`/dashboard/{projectId}/security-events/connections`), click **Add connection**, choose **CrowdSec**, and click **Next**. To receive alerts alone, leave every setting in the table below empty; to block addresses too, fill them in.

### Test it before you save

Click **Test these settings** under **Test before saving**. With no Local API set, the test says so and contacts nothing; with one, it reaches the Local API and signs in as the machine, and stores nothing. Then click **Next**, give the connection a **Name** on the **Alerts** step, choose what **Open Cases From**, and create it.

### Save the notification on the CrowdSec host

Creating the connection opens its **Send alerts**, which you open again from the connection's row. **Pick an ingestion key**, then save the notification it shows, with your key and your connection filled in, on the host that runs CrowdSec's Local API:

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### Send your profiles' alerts to this notification

In `/etc/crowdsec/profiles.yaml`, add `oneuptime` to the `notifications` of each profile whose alerts OneUptime should receive, then reload CrowdSec:

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### Send a test alert

```bash
sudo cscli notifications test oneuptime
```

**Send alerts** says when it arrives, and **View alerts** opens it in Security Events. It is an informational event, and opens no case.
:::

| Setting | What to enter |
| --- | --- |
| **Local API URL** | Only to block addresses: where OneUptime reaches CrowdSec's Local API, such as `https://crowdsec.example.com:8080`. Use `https` wherever it crosses a network. |
| **Machine ID** | Only to block addresses: the machine OneUptime signs in as with a password, added on the CrowdSec host with `sudo cscli machines add oneuptime --auto -f -`. A machine that signs in with a certificate needs none. |
| **Block addresses with CrowdSec** | Off on a new connection. On, it bans the addresses, ranges and networks on your blocklist in CrowdSec, and needs the Local API URL and a machine (see [Block addresses with CrowdSec](#block-addresses-with-crowdsec)). |
| **Challenge with a captcha** | Off on a new connection. On, a challenge is a captcha decision in CrowdSec. Turn it on only when your bouncers can show a captcha: a firewall bouncer cannot, and lets the address through (see [Challenge with a captcha](#challenge-with-a-captcha)). |
| **Machine password** | Only to block addresses: the password `cscli` printed for the machine. Leave it empty for a machine that signs in with a certificate. It is encrypted, never returned by the API and never shown again. Replace it with **Update credentials** on the connection. |
| **CA certificate** | Under **More fields**, optional: your own CA's certificate, in PEM, when it signed the Local API's certificate. OneUptime then checks the Local API's certificate against it (see [A Local API behind your own CA](#a-local-api-behind-your-own-ca)). |
| **Client certificate** | Under **More fields**, optional: for a machine that signs in with a TLS certificate in place of a password, its certificate in PEM. |
| **Client key** | Under **More fields**, with the client certificate: its private key in PEM, without a passphrase. Encrypted like the password. |

The **Alerts** step also has an optional **Description**, and **Enabled**, which starts on. A connection that is not enabled keeps the alerts it receives as events, and opens no case from them.

In a container, the notification goes in the folder mounted at `/etc/crowdsec/notifications/`, and a restart of the container reads it. A Kubernetes install names it in its Helm values under `config.notifications`, with `profiles.yaml` beside it under `config`.

## What is received

Each alert CrowdSec sends becomes one Detection Finding event (OCSF class `2004`), with vendor and product `CrowdSec`:

| CrowdSec field | OneUptime column |
| --- | --- |
| `uuid`, or a hash of an alert without one | Event UID, which is also what duplicates are dropped by |
| `stop_at`, or `start_at` | Event time |
| `scenario` | Rule ID, and the rule name: the scenario's title on the CrowdSec Hub, or its name |
| `source.ip`, or `source.value` of an `Ip` alert | Principal IP |
| `target_fqdn` or `target_host` of the alert or its events, else the `machine` its events name | Target host |
| `target_user`, `target_uri` | Target user and resource |
| The first decision's `type` | Status: `Blocked` for a ban, `Challenge` for a captcha, `Logged` without a decision or in simulation mode |
| The scenario's behavior | Severity, and its MITRE ATT&CK tactics and techniques |
| Everything else, such as `source.cn`, `source.as_name` and `events_count` | `attributes`: the alert's fields flattened to dotted keys, its first 10 events whole, and OneUptime's reading under `crowdsec.` |

A CrowdSec alert has no severity of its own, so OneUptime takes it from what the scenario detects, as the CrowdSec Hub labels it (`ssh:bruteforce`, `http:exploit`):

| Behavior | Severity |
| --- | --- |
| An exploit, such as a CVE or what the AppSec component blocked, or what an attacker does once inside | High |
| Brute force, denial of service, fraud, an impossible sign-in, or a behavior OneUptime cannot place | Medium |
| Scans, probes, crawls, bots, spam and cloud audit changes | Low |
| CrowdSec's own test scenarios | Informational |

With **Open Cases From** at **High and above**, CrowdSec's exploits open cases, and its everyday bans of scanners and password guessers stay events for your detection rules. Only CrowdSec's own detections open cases. A decision someone added with `cscli` or in CrowdSec's Console, an address on a CrowdSec blocklist, the test alert, and OneUptime's own bans coming back are Informational, and open none. An alert sent twice, as `cscli notifications reinject` does, is stored once.

## Block addresses with CrowdSec

Turn on **Block addresses with CrowdSec** on a connection, and the addresses, ranges and networks on your project's [blocklist](/docs/telemetry/security-cases#blocklist) are banned in CrowdSec. Every bouncer that reads its Local API, such as its firewall, nginx and Traefik bouncers, blocks an address or a range where it runs, as it blocks CrowdSec's own bans. Blocks go through the same approvals, automatic response limits and **Lift** as every other place your blocklist is enforced.

The switch is off on a new connection. To turn it on:

1. On the CrowdSec host, add a machine for OneUptime, which prints its password:

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. Let OneUptime reach the Local API, which listens on `127.0.0.1:8080` unless told otherwise: set `api.server.listen_uri` in CrowdSec's `config.yaml`, serve it over TLS or behind an `https` proxy, and let OneUptime's addresses through your firewall.
3. Edit the connection, fill in **Local API URL** and **Machine ID**, put the password in **Machine password**, turn on **Block addresses with CrowdSec**, and save. A machine that signs in with a TLS certificate gives its **Client certificate** and **Client key** instead (see [Sign in with a TLS certificate](#sign-in-with-a-tls-certificate)). **Test connection** then checks the machine signs in and reads OneUptime's bans, without changing anything.

How a ban is made, and how it ends:

- Each block is one ban decision, made as `cscli decisions add` makes one, under the scenario `oneuptime/blocklist`. CrowdSec keeps it as a manual decision, so it is never shared with CrowdSec's Central API unless you share manual decisions. OneUptime reads and removes only its own bans, never one a person or CrowdSec made.
- A block with an end is a ban until exactly that end, and CrowdSec lifts it then by itself, whether or not OneUptime can reach it. A block until it is lifted is a ban of 7 days, renewed once 3 days or less are left, so a ban OneUptime no longer keeps ends within a week.
- **Lift** removes the ban within a minute. A ban removed in CrowdSec, by `cscli decisions delete` or a flush, is made again within a few minutes while the block lasts.
- An address or a range on one of CrowdSec's allowlists is never banned: the block shows it as not enforced there, naming the allowlist, and a ban already made is removed once an allowlist holds it.
- Your project's own addresses, such as your **Trusted Proxies**, load balancers and edges, are never blocked anywhere, CrowdSec included. When CrowdSec bans one itself, OneUptime says so (see [When CrowdSec bans one of your own addresses](#when-crowdsec-bans-one-of-your-own-addresses)).
- A domain, a URL or a file is not sent to CrowdSec.

When the Local API cannot be reached, nothing changes in CrowdSec: the bans it holds stay, and end when they end. **Enforced At** on the **Blocklist** says when CrowdSec last held each block, and what it holds it as, and OneUptime tries again after 1 minute, then waits twice as long each time, up to 30 minutes. A new block waits until it can be made.

### Challenge with a captcha

A challenge - **Challenge This Network** on Campaigns, a case's **Challenge Instead**, an automatic response policy that challenges - is a `captcha` decision in CrowdSec once you turn on **Challenge with a captcha** on the connection. It is made, read back, renewed and lifted as a ban is. Only some bouncers show a captcha:

| Bouncer | What it does with a `captcha` decision |
| --- | --- |
| nginx, OpenResty | Shows a captcha once it has a captcha provider's keys (`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`). Until then it does what its `FALLBACK_REMEDIATION` says: ban, unless you changed it. |
| Traefik | Shows a captcha once its captcha provider is set (`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`), and bans the address until then. |
| Cloudflare Worker | Shows Cloudflare Turnstile, in each zone whose `actions` include `captcha`. |
| Firewall | Nothing: it enforces bans alone (`supported_decisions_types: [ban]`), and lets the address through. |

With the switch off, a challenge is not applied in CrowdSec, and its **Enforced At** says how to change that. An automatic response policy's challenge, which falls back to a block where a challenge cannot be held, is a ban there instead.

### Networks by their AS

A whole network by its AS, as **Challenge This Network** on Campaigns challenges it, is a decision of scope `AS` in CrowdSec, its value the number alone (`64500` for `AS64500`): a captcha once **Challenge with a captcha** is on, and a ban for a block of the network. It is read back, renewed and lifted as an address's decision is. Only a bouncer that asks the Local API for AS decisions enforces it, such as the Cloudflare Worker bouncer, which matches each request's AS. The firewall, nginx, OpenResty and Traefik bouncers read addresses and ranges alone, and the block's **Enforced At** says so.

## A Local API behind your own CA

When the Local API serves a certificate your own CA signed (`api.server.tls.cert_file` in CrowdSec's `config.yaml`), paste that CA's certificate in **CA certificate**, under **More fields** on the **Credentials** step, with a **Local API URL** that starts with `https`. OneUptime then checks the Local API's certificate against that CA alone, its name and its dates still checked, and never skips the check. Without it, the Local API's certificate is checked against the CAs OneUptime trusts for every request.

### Sign in with a TLS certificate

A machine can sign in with a TLS client certificate in place of a password, CrowdSec's mTLS. No `cscli` command adds it: the Local API makes the machine the first time it signs in, already validated, as `<the certificate's CN>@<OneUptime's address>`, when:

- `api.server.tls.ca_cert_path` in `config.yaml` names the CA that signed the certificate;
- the certificate's OU is one `api.server.tls.agents_allowed_ou` lists: `agent-ou` unless you changed it.

For example, with your CA's certificate and key:

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

Paste `oneuptime.crt` in **Client certificate** and `oneuptime.key` in **Client key**, leave **Machine ID** and **Machine password** empty, and save. OneUptime keeps both as it keeps a password: encrypted, never returned by the API. A key behind a passphrase is refused: save it without one, with `openssl pkey -in oneuptime.key -out oneuptime-plain.key`. **Test connection** names the machine the Local API signed it in as.

## When CrowdSec bans one of your own addresses

OneUptime never blocks an address your project trusts as its own - its **Trusted Proxies**, load balancers, edges, probes and the addresses its records name - in CrowdSec or anywhere. CrowdSec makes its own decisions, though: a scenario that fires on traffic your own proxy forwards can ban the proxy's address, and every bouncer then cuts off everyone behind it.

When an alert CrowdSec sends holds a decision on one of those addresses - its own, a person's or a list's - OneUptime says so at once:

- the alert's security event leads with it, as in `CrowdSec banned your own address 203.0.113.10.`, and says what the address is; its `oneuptime.crowdsec.own_address` attributes name it;
- a case of its own opens, High, whatever the connection's **Open Cases From**, and a later ban of the address joins it while it is open. A connection that is not enabled opens none;
- your Security Admins, or your Project Owners where there is none, are emailed a link to the case.

A private address counts only where one of your records names it, such as a Trusted Proxy range: CrowdSec's own `crowdsecurity/whitelists` keeps private ranges out by default. What protects an address is named only where everyone who reads the case may see it, so a host's or a cloud resource's name is left out.

The case's **Response Plan** has the fix:

1. **Lift CrowdSec's Ban** ends every decision in force on the address, whoever made it, through the connection: one click while **Block addresses with CrowdSec** is on, for Project Owners, Project Admins and Security Admins. Otherwise the step gives the command to run on the CrowdSec host:

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. Allowlist the address on the CrowdSec host (CrowdSec 1.6.8 or later), so it is never banned again. Adding it lifts CrowdSec's decisions on it at once, too:

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

If the address is a proxy's, CrowdSec banned it because it read the proxy's requests as the proxy's own: have the web server behind the proxy log each request's client address (its `X-Forwarded-For`), so CrowdSec judges the client.

## Read CrowdSec's decisions

A [threat intel feed](/docs/telemetry/threat-intelligence) of the source **CrowdSec decisions** reads the decisions your Local API holds, as one of its bouncers reads them, and matches the rest of your events against them: a sign-in, a VPN session or a flow from an address CrowdSec bans is matched, though CrowdSec never saw it. It reads every decision, whoever made it: CrowdSec's own detections, the community blocklist only a Security Engine receives, the Console and the blocklists it subscribes to, and a person with `cscli decisions add`.

:::steps
### Add a bouncer for OneUptime

On the CrowdSec host, add a bouncer of OneUptime's own, which prints its API key:

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

A bouncer's key only reads decisions. Never reuse another bouncer's key: the Local API keeps where each bouncer is in its decisions, and two readers of one key would each miss what the other was sent.

### Let OneUptime reach the Local API

The Local API listens on `127.0.0.1:8080` unless told otherwise: set `api.server.listen_uri` in CrowdSec's `config.yaml`, serve it over TLS or behind an `https` proxy, and let OneUptime's addresses through your firewall. A feed checks the Local API's certificate against the CAs OneUptime trusts for every request, and takes no CA certificate of its own: a Local API your own CA signed is read by a connection (see [A Local API behind your own CA](#a-local-api-behind-your-own-ca)), not by a feed.

### Create the feed

Open **Products → Security Events → Detections → Threat Intel**, click **Create Threat Intel Feed**, pick **CrowdSec decisions**, and fill in its **Local API URL**, as a bouncer's `api_url`, and the **Bouncer API Key**. A new CrowdSec feed is read every 5 minutes.
:::

How the feed reads decisions:

- Through the decision stream, `GET /v1/decisions/stream`, as a bouncer does: every decision in force on its first poll and once a day (`startup=true`), and what changed since the last poll in between. It asks for every decision (`dedup=false`), of addresses and ranges, and none of OneUptime's own (`scenarios_not_containing=oneuptime/`).
- Each decision is an indicator, its scenario its name, for as long as the decision lasts: it stops matching when the decision ends, polled or not. A decision deleted with `cscli decisions delete` stops matching at the next poll.
- A decision of a range, such as one the Console's blocklists make, is matched by every address inside it. A decision in simulation, which CrowdSec enforces nowhere, is not read.
- OneUptime's own bans, made under the scenario `oneuptime/blocklist` when [Block addresses with CrowdSec](#block-addresses-with-crowdsec) is on, are never read back as indicators, so a block never comes back as intel that blocks it again.
- When a poll fails, the Local API may already have moved the bouncer on, so the next poll reads every decision again. So does the first poll after a new **Local API URL** or **Bouncer API Key**.

The decisions are CrowdSec's: you may use what your Security Engine receives in your own tools, never pass it on. A feed's indicators are matched against its own project's events alone, and never shared with another project.

## Read CrowdSec's blocklists

CrowdSec's Console serves the blocklists your organization subscribes to as a Raw IP List integration: an address a line, behind a username and password. A [threat intel feed](/docs/telemetry/threat-intelligence) reads them, and matches your events against them:

1. In the CrowdSec Console, create a Raw IP List integration. IP aggregation may stay on: a range it makes, such as `198.51.100.0/24`, is matched by every address inside it. Copy its endpoint, username and password.
2. In OneUptime, open **Products → Security Events → Detections → Threat Intel**, click **Create Threat Intel Feed**, and pick **List of indicators**.
3. Paste the endpoint as the **List URL**, pick **Username and password** under **Sign-in**, and paste both. On CrowdSec's Community plan, which allows one download a day, set **Poll Interval (Minutes)** to `1440`.

The lists are CrowdSec's: you may use them in your own tools, not pass them on. OneUptime offers no list of its own.

## Test connection

**Test connection** on a connection's row, and **Test these settings** in the form, run in the API process, not in a background worker. They run these checks, in order:

| Check | What it checks |
| --- | --- |
| **Configuration** | The settings are either all empty, or name a Local API and one machine - its ID and password, or its client certificate and key - and are well formed: each certificate in PEM, the client key the certificate's own, and used over `https`. Nothing is contacted when this fails. |
| **Reach CrowdSec's Local API** | `GET /health` answers, and over `https` its certificate is valid: signed by your **CA certificate** when you gave one. With no Local API set, the check says the connection only receives alerts, and the next three are not run. |
| **Sign in to the Local API** | `POST /v1/watchers/login` accepts the machine and its password, or its client certificate, and names the machine it signed in as. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` answers, and how many addresses and ranges they hold. A Local API older than 1.6.8, which has none, passes. |
| **Block with CrowdSec** | Only with **Block addresses with CrowdSec** on: the machine can read OneUptime's decisions back, and how many are in force. It changes nothing. |
| **Background workers**, **Security event storage** | OneUptime's own side: a process takes the Worker queue's jobs, which put your blocks into CrowdSec, and the store of security events, where CrowdSec's alerts go, answers. |
| **Alerts received** | For a saved connection: when the last alert arrived. None yet is a warning, with how to send a test alert. |

A test never bans or removes anything. **Copy report** copies the checklist as JSON, without the password or tokens.

## Troubleshooting

The connection's **Health** reads **Waiting for alerts** until the first alert arrives, then **Receiving alerts**, however long the next one takes; **Cases paused** means the connection is not enabled. CrowdSec writes what the plugin answered to its own log, `/var/log/crowdsec.log`, as `HTTP server returned non 200 status code`.

:::details No alert arrives
- Run `sudo cscli notifications list`: `oneuptime` must be listed, and active in a profile. A notification no profile names sends nothing.
- `401`: the ingestion key in `x-oneuptime-token` is missing, wrong or expired, and `422`: it is turned off. Pick a key in **Send alerts**, and copy the notification again.
- `400`: the address names no CrowdSec connection of this project. Copy the address from the connection's **Send alerts**: it ends in the connection's ID.
- Nothing at all in the log: the CrowdSec host cannot reach your OneUptime. Check outbound HTTPS from it, and its proxy.
:::

:::details Test connection fails at Reach CrowdSec's Local API
`CrowdSec Local API health check could not be completed` means nothing answered: the Local API listens on `127.0.0.1` by default, so OneUptime cannot reach it until `api.server.listen_uri` and your firewall let it. A warning that it answers over `http` means the machine's password crosses the network unencrypted: serve the Local API over TLS, or put an `https` proxy in front of it.
:::

:::details Test connection fails at Sign in to the Local API
`CrowdSec Local API login failed (HTTP 401)` ends with what to do: check the machine ID and the password with `sudo cscli machines list`, validate a machine that is not validated yet with `sudo cscli machines validate oneuptime`, or add a machine that signs in with a password. Save a new password with **Update credentials**.

With a client certificate, the failure says what the Local API wanted: an OU that `api.server.tls.agents_allowed_ou` lists, a certificate signed by the CA in `api.server.tls.ca_cert_path`, or no machine that signs in with a password under the same name. Make the certificate again as in [Sign in with a TLS certificate](#sign-in-with-a-tls-certificate), or change the Local API's `config.yaml`.
:::

:::details A certificate is refused
`The Local API's certificate is signed by a CA OneUptime does not trust`: paste the certificate of the CA that signed `api.server.tls.cert_file` in **CA certificate**. When the connection holds one already, it is not that CA's: paste the right one. A certificate that has expired, is not valid yet, or is not for the name in the **Local API URL** is said as such: renew it, check both clocks, or reach the Local API by a name its certificate lists. OneUptime never skips the check.

`The Local API refused the client certificate`: sign it with the CA in `api.server.tls.ca_cert_path`, or make a new one once it has expired or is revoked. A key behind a passphrase, or one that is not the certificate's, is refused before anything is contacted.
:::

:::details A block is not enforced in CrowdSec
Hover its **Enforced At**: it names an allowlist that holds the address, a challenge CrowdSec does not apply while **Challenge with a captcha** is off, or the Local API's error. A block CrowdSec holds says what it holds it as, and which bouncers do not enforce it: a captcha is not shown by the firewall bouncer, and a network by its AS only by a bouncer that reads AS decisions. While the Local API cannot be reached, OneUptime keeps trying, and the bans CrowdSec already holds stay in force.
:::

:::details A CrowdSec decisions feed's Last Error says the Local API refused the bouncer API key
`HTTP 403: {"message":"access forbidden"}`: the Local API knows no bouncer with that key. Check it with `sudo cscli bouncers list`, add one with `sudo cscli bouncers add oneuptime-threat-intel`, and save its key with the feed's **Update Credentials**. `could not be reached` means OneUptime cannot reach the **Local API URL**: see [Read CrowdSec's decisions](#read-crowdsecs-decisions).
:::

:::details CrowdSec sends its alerts, but none is stored
OneUptime stores what CrowdSec sends within the request that brings it, whether or not background workers run: nothing is stored later. When it cannot store an alert, it answers `503` with `Retry-After`, and **Test connection** shows a failed **Security event storage** check. On a self-hosted install, check that ClickHouse runs and that the app can reach it.
:::

## Next steps

:::cards
- [Security Events](/docs/telemetry/security-events): Search, correlate and alert on what CrowdSec sends.
- [Security Cases](/docs/telemetry/security-cases): Work the cases CrowdSec's detections open, and block from them.
- [Threat Intelligence](/docs/telemetry/threat-intelligence): Match your events against CrowdSec's decisions and blocklists.
- [Integrations Overview](/docs/integrations/index): The other tools you can connect.
:::
