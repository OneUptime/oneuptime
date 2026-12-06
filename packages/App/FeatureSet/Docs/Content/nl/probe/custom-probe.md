# Aangepaste sondes

Een aangepaste sonde is een kleine agent die u in uw eigen netwerk draait. Hij controleert de monitors waaraan u hem toevoegt, zoals interne websites, API's en servers achter uw firewall, en stuurt de resultaten naar OneUptime. Hij maakt alleen uitgaande verbindingen, via HTTPS, dus niets in uw netwerk hoeft verbindingen vanaf internet te accepteren. Om te kiezen tussen een sonde, een agent, een collector en een Runner, zie [Welke gebruik ik?](/docs/introduction/which-one#sonde-agent-collector-of-runner).

:::cards
- [Hoe het werkt](#hoe-het-werkt): Wat de sonde doet, en hoe OneUptime weet dat hij draait.
- [Een sonde installeren](#een-sonde-installeren): Hem in OneUptime aanmaken, draaien met Docker, Docker Compose of Kubernetes en aan monitors toevoegen.
- [Omgevingsvariabelen](#omgevingsvariabelen): Elke instelling die de sonde leest, met de standaardwaarde.
- [Een verbroken sonde onderzoeken](#een-verbroken-sonde-onderzoeken): Vinden waar de verzoeken van de sonde aan OneUptime blijven steken.
:::

## Hoe het werkt

```mermaid title="Wat een aangepaste sonde doet"
sequenceDiagram
    participant P as Aangepaste sonde
    participant O as OneUptime
    P->>O: Ik draai<br/>(elke minuut)
    P->>O: Welke van mijn monitors<br/>zijn aan de beurt?
    O-->>P: De te controleren monitors
    Note over P: Controleert elk ervan<br/>in uw netwerk
    P->>O: De resultaten sturen
    Note over O: Werkt de status bij, opent<br/>incidenten of meldingen
```

- **De sonde maakt verbinding naar buiten.** Elk verzoek gaat van de sonde naar `ONEUPTIME_URL` via HTTPS. Niets hoeft de sonde van buiten uw netwerk te bereiken.
- **Hij controleert alleen zijn eigen monitors.** De sonde vraagt OneUptime om de monitors waaraan hij is toegevoegd, controleert elk ervan wanneer het aan de beurt is en stuurt het resultaat terug. OneUptime beslist aan de hand van de resultaten of de status van een monitor verandert.
- **OneUptime let erop dat hij draait.** Elk verzoek van de sonde telt als levensteken, en de sonde stuurt er minstens één per minuut. Na ongeveer drie minuten zonder verzoek toont de sonde **Verbinding verbroken**, en krijgen zijn eigenaren bericht. Heeft een sonde geen eigenaren, dan krijgen de Projecteigenaren bericht. Om net als bij elke storing gewaarschuwd te worden, met één incident tot de sonde terug is, voegt u een [sondestatusmonitor](/docs/monitor/probe-status-monitor) toe: **Deze sonde bewaken** op de pagina van de sonde maakt er een.

## Voordat u begint

- **Het Growth-abonnement, op OneUptime Cloud.** Een sonde aanmaken vereist het. Een zelf gehoste installatie heeft geen abonnementslimieten.
- **Toestemming om sondes aan te maken.** Projecteigenaren, Projectbeheerders en Projectleden hebben die, en ook iedereen wiens rol het aanmaken van sondes toestaat.
- **Een machine in het netwerk dat u wilt bewaken.** Die heeft Docker, Docker Compose of Kubernetes nodig, een route naar de diensten die de sonde controleert, en uitgaand HTTPS naar `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Een sonde installeren

:::steps
### De sonde aanmaken

Open **Monitoren → Instellingen → Sondes** en klik op **Sonde aanmaken**. Geef hem een **Naam** en een **Beschrijving**: beide zijn verplicht. **Meer velden** bevat het **Sondelogo**, **Toevoegen aan nieuwe monitoren**, waarmee elke nieuwe monitor begint met deze sonde geselecteerd, en **Labels**.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

### De ID en sleutel kopiëren

De sonde heeft zijn ID en sleutel nodig om verbinding te maken. Om ze te kopiëren opent u het menu van de sonde in de tabel **Aangepaste sondes** en kiest u **ID en sleutel tonen**. Iedereen die de tabel ziet, kan de ID van een sonde kopiëren; de sleutel wordt alleen getoond aan Projecteigenaren en Projectbeheerders, die **ID en sleutel tonen** zien waar de anderen **ID weergeven** zien.

Projecteigenaren en Projectbeheerders kunnen ook op de sonde klikken: de kaart **Set up your Custom Probe** op de pagina ervan toont de Docker-opdracht met de ID en sleutel al ingevuld.

### De sonde starten

Start hem op de gekozen machine, met de ID en sleutel van de sonde. Host u OneUptime zelf, stel `ONEUPTIME_URL` dan in op de URL van uw installatie in plaats van `https://oneuptime.com`.

Elke OneUptime serveert het installatiescript voor zijn eigen release: de opdracht hieronder downloadt het van `https://oneuptime.com`, dus vervang dat adres bij een zelf gehoste OneUptime door je URL. Het installatiescript wordt eerst als `install.sh` opgeslagen, zodat je het kunt lezen voordat je het uitvoert.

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

Start hem daarna met `docker compose up -d`.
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

Pas hem daarna toe met `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

Met hostnetwerk (`--network host`, `network_mode: host`) gebruikt de sonde het eigen netwerk van de host, IPv6 inbegrepen. Lees [IPv6-bestemmingen bewaken](#ipv6-bestemmingen-bewaken) voordat u hem zonder hostnetwerk start.

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

Zonder hostnetwerk, zoals in de Kubernetes-Deployment hierboven of met Docker op een bridgenetwerk, verlaten de controles van de sonde de machine vanaf het eigen adres van de host, dat de sonde vanuit haar container niet kan zien. `PROBE_HOST_IP_ADDRESSES` geeft haar dat adres door, zodat [Beveiligingsgebeurtenissen](/docs/telemetry/security-events) de polls, detecties en monitorcontroles van de sonde herkent als haar eigen werk. De Kubernetes-Deployment zet het vanuit `status.hostIPs`, dat beide adressen van een dual-stack-node bevat; gebruik op Kubernetes ouder dan 1.29 `status.hostIP`. Geef op een Docker-bridgenetwerk zelf het adres van de host op, bijvoorbeeld `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### Controleren of hij verbinding maakt

Binnen een minuut of twee toont de **Status** van de sonde in de tabel **Aangepaste sondes** **Verbonden**. Toont hij nog steeds **Verbinding verbroken**, dan staat in het log van de sonde waarom: zie [Een verbroken sonde onderzoeken](#een-verbroken-sonde-onderzoeken).

### Een monitor door de sonde laten controleren

Een sonde controleert alleen de monitors waaraan hij is toegevoegd. Een nieuwe monitor kiest zijn sondes in de stap **Sondes en interval** van **Monitor maken**. Voor een bestaande monitor opent u hem en gaat u naar **Configuratie → Sondes en interval**. De pagina heeft drie kaarten:

- **Bewakingsinterval**: hoe vaak elk van de sondes van de monitor hem controleert. Kies een interval en het wordt meteen opgeslagen. Synthetische, Custom Code- en SSL-certificaatmonitors worden aangeboden met elke 5 minuten of langer; een monitor die al een korter interval heeft, of een via de API ingesteld schema, houdt dat en toont het in de lijst.
- **Sondes**: klik op **Sonde toevoegen** en kies uw aangepaste sonde. Wilt u dat een sonde deze monitor niet meer controleert, schakel hem dan uit met **Bewerken** in het menu van de rij, of verwijder de rij.
- **Sonde-overeenstemming**: hoeveel sondes van de monitor hetzelfde resultaat moeten zien voordat zijn status verandert, ingevuld in de zin "De status van deze monitor wijzigen wanneer ... sondes het eens zijn". Laat het vak leeg voor allemaal. Alleen ingeschakelde en verbonden sondes doen mee, dus een hoger getal betekent ook allemaal. Het getal wordt opgeslagen wanneer u het vak verlaat of op **Enter** drukt.

Monitors die sondes niet controleren (Handmatig, Inkomend verzoek, Inkomende e-mail, Server, Netwerkapparaat en de telemetriemonitors) hebben geen pagina Sondes en interval.
:::

> [!TIP]
> Een sonde die privéadressen moet controleren, zoals `http://10.0.0.5/health`, heeft `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` nodig. Sondes weigeren privéadressen totdat u ze toestaat: zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access). Als u geen passieve Syslog- of flow-verzameling op hostpoorten nodig hebt, zet dan `PROBE_SYSLOG_RECEIVER_ENABLED=false` en `PROBE_NETFLOW_RECEIVER_ENABLED=false` (of gebruik het `/install/probe`-script van uw server, dat deze standaard uitschakelt).

## Een sonde bijwerken

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Voer daarna de opdracht uit [De sonde starten](#de-sonde-starten) opnieuw uit.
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

De pagina van de sonde toont onder **Sondestatus** de versie die hij draait. Een sonde ouder dan 17.1.0 kan de codes van een [geheim voor eenmalige codes](/docs/monitor/monitor-secrets#aanmelden-met-een-eenmalige-code) niet maken: zijn pagina zegt dat, en ook het formulier van een monitor die hij controleert. Hetzelfde geldt voor een sonde die te oud is om de body van het verzoek van een API-monitor te versturen die een JSON-array, één waarde of tekst is.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

Raakt een sonde een hoofdversie of meer achter op OneUptime, dan worden haar eigenaren één keer gewaarschuwd, met wat ze mist en een link naar deze sectie; een sonde zonder eigenaren waarschuwt de Projecteigenaren. Ze worden pas opnieuw gewaarschuwd wanneer ze achterraakt op een latere hoofdversie, of opnieuw achterraakt nadat ze is bijgewerkt. Iedereen kiest hoe hij het hoort met **Sonde een hoofdversie achter**, onder **Gebruikersinstellingen → Meldingsinstellingen**: in het begin per e-mail. Een sonde die alleen subversies achterloopt, zegt dat op haar pagina, en niemand wordt gewaarschuwd.

## Wat een sonde stuurt wanneer ze zich meldt

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| Veld | Verzonden | Wat OneUptime ermee doet |
| --- | --- | --- |
| `probeVersion` | Bij elk verzoek | Bewaart de versie die de sonde draait. Haar pagina en **Aangepaste sondes** laten zien wanneer ze ouder is dan OneUptime, en haar eigenaren worden één keer gewaarschuwd wanneer ze een hoofdversie achterraakt. |
| `probeCapabilities` | Bij elk verzoek | Geeft de sonde alleen het werk dat ze kan doen. Een controle die een nieuwere sonde nodig heeft, mislukt, met een zin die zegt dat ze moet worden bijgewerkt. |
| `probeInterfaceAddresses` | Eens per minuut | Bewaart de adressen op de netwerkinterfaces van de sonde, en die die `PROBE_HOST_IP_ADDRESSES` haar doorgeeft. [Beveiligingsgebeurtenissen](/docs/telemetry/security-events) herkent daaraan de eigen polls, detecties en monitorcontroles van de sonde in je netwerkflows, en de blokkeerlijst blokkeert ze nooit. Loopback-, link-local- en multicastadressen worden weggelaten. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime bewaart ook het adres van waaruit de sonde zich meldt, zoals OneUptime het ziet: de NAT van je netwerk, als het er een heeft. De pagina van de sonde toont beide onder **Sondestatus**, als **Meldadres** en **Interface-adressen**, aan iedereen die de sonde mag lezen, en geen van beide voor een sonde die zich nog niet heeft gemeld.

Wat een sonde over haar eigen adressen zegt, is haar woord, en iedereen met haar sleutel zou elk adres kunnen opgeven. Daarom zet Beveiligingsgebeurtenissen verkeer nooit apart om alleen het adres: elke bereikte host en poort moet ook een zijn die de sonde moet bereiken, en alles daarbuiten wordt gemeld, met de naam van de sonde.

## Verbinden via een proxy

Moet de sonde via een proxy om OneUptime of de gecontroleerde sites te bereiken, geef hem dan het adres van de proxy:

| Variabele | Wat hij doet |
| --- | --- |
| `HTTPS_PROXY_URL` | De proxy voor HTTPS-adressen, waaronder OneUptime zelf en de meeste sites. |
| `HTTP_PROXY_URL` | De proxy voor gewone HTTP-adressen. |
| `NO_PROXY` | Hosts die de sonde rechtstreeks bereikt, gescheiden door komma's. |

Schrijf het adres van een proxy als `http://proxy.example.com:8080`, of als `http://username:password@proxy.example.com:8080` wanneer hij om een gebruikersnaam en wachtwoord vraagt. De meeste proxy's bedienen beide soorten adressen, dus stel beide variabelen in op dezelfde URL.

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

Wat via de proxy gaat:

- **De eigen verzoeken van de sonde aan OneUptime.**
- **De HTTP-controles van monitors**: Website-, API-, Externe statuspagina-, Custom Code-, SSL-certificaat-, synthetische en domeinmonitors. SSL-certificaat- en synthetische monitors gebruiken `HTTPS_PROXY_URL`, of `HTTP_PROXY_URL` als alleen die is ingesteld.
- **Niet de andere controles.** Ping, Port, DNS, SNMP en de andere controles die geen HTTP zijn, maken rechtstreeks verbinding.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

## IPv6-bestemmingen bewaken

Een sonde kan een IPv6-bestemming alleen bewaken als zijn eigen netwerk IPv6 heeft:

- **Docker met `--network host`, of Compose met `network_mode: host`** (de opstellingen hierboven): de sonde deelt het netwerk van de host en heeft dus precies IPv6 wanneer de host het heeft.
- **Een Docker-bridgenetwerk** (wat u krijgt zonder hostnetwerk): geen IPv6, tenzij IPv6 voor dat netwerk is ingeschakeld (zie hieronder).
- **Kubernetes**: pods hebben alleen IPv6 op een dual-stack- of IPv6-only-cluster.

Ping om het te controleren een openbaar IPv6-adres vanuit de sonde:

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

`1 received` betekent dat de sonde IPv6-bestemmingen kan bereiken. Heeft de sonde geen bruikbaar IPv6, dan mislukt `ping` meteen en zegt de fout waarom:

| Fout | Wat hij betekent |
| --- | --- |
| `Network is unreachable` | Het netwerk van de sonde heeft geen IPv6-route: een Docker-bridgenetwerk zonder IPv6, een IPv4-only-Kubernetes-cluster of een host zonder IPv6-connectiviteit. |
| `Cannot assign requested address` | IPv6 staat uit in de netwerknamespace van de sonde. Controleer `net.ipv6.conf.all.disable_ipv6` en `net.ipv6.conf.lo.disable_ipv6`: `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` in de sonde geeft `1` als het uit staat. Met hostnetwerk zijn dit de instellingen van de host. |
| `Address family not supported by protocol` | De kernel is gestart met `ipv6.disable=1`, dus de machine heeft helemaal geen IPv6. Haal het uit de kernelopdrachtregel en start opnieuw op, of draai de sonde op een andere machine. |

In elk van deze gevallen is er niets naar de bestemming gestuurd, dus de sonde kan niet zeggen of die werkt. De controle mislukt toch, maar de foutreden van een Ping-monitor noemt de sonde in plaats van te zeggen dat de bestemming niet antwoordde:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

Het netwerkpad dat bij de fout is vastgelegd, zegt `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Herstel het netwerk van de sonde, of verplaats de monitor naar een sonde met IPv6.

### IPv6 zonder hostnetwerk

Kunt u geen hostnetwerk gebruiken, koppel de sonde dan aan een Docker-netwerk met IPv6 ingeschakeld. De host zelf heeft nog steeds IPv6 nodig.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 en nieuwer kiest een IPv6-subnet voor het netwerk en maskeert het uitgaande IPv6 van de sonde achter het adres van de host. Oudere versies hebben een expliciet IPv6-subnet nodig (bijvoorbeeld `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) en `"ip6tables": true` met `"experimental": true` in `/etc/docker/daemon.json`. Met Docker Compose verwijdert u `network_mode: host` en zet u `enable_ipv6: true` op het netwerk van de sonde.

## NetBIOS-naamopzoekingen in discoveryscans

Een [netwerk-discoveryscan](/docs/monitor/network-device-monitor) met **Windows-namen opzoeken (NetBIOS)** ingeschakeld stuurt vanaf de sonde NetBIOS-naamopzoekingen (NBSTAT) naar elke host zonder SNMP-systeemnaam. Sta voor scans die dit gebruiken dit verkeer toe:

- **Welke hosts worden bevraagd:** gevonden hosts die noch een SNMP-systeemnaam noch een reverse-DNS-naam (PTR) hebben, en alleen op privéadressen (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) of carrier-grade-NAT-adressen (`100.64.0.0/10`). Openbare adressen worden nooit bevraagd, en een host waarvan de reverse-DNS-opzoeking vanaf de sonde een naam opleverde, krijgt nooit een opzoeking. Een host waarvan de opzoeking mislukte, verliep of werd overgeslagen toen het tijdsbudget van de opzoekingen op was, kan nog steeds worden bevraagd, ook als hij een PTR-record heeft.
- **Uitgaand:** UDP vanaf één tijdelijke (willekeurige, hoge) bronpoort op de sonde naar UDP-poort 137 op die hosts. De proxy-instellingen hierboven gelden er niet voor.
- **Inkomend:** de antwoorden, van UDP-poort 137 op elke host terug naar die tijdelijke poort. Een stateful firewall staat ze automatisch toe. Zonder ze blijven de hosts bij hun IP-adres genoemd.

De opzoeking heeft geen extra containercapability nodig en werkt vanuit het podnetwerk van Kubernetes. Ze bevraagt maximaal 2.000 hosts per scan (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` verhoogt dat tot 4.000), stuurt elke host zonder antwoord nog één opzoeking, verdeelt de opzoekingen over ongeveer 100 per seconde en stopt bij een tijdslimiet die op dat werk is afgestemd - ongeveer 54 seconden voor een volledige opzoeking van 2.000 hosts, en nooit meer dan twee minuten. Globale sondes sturen nooit NetBIOS-opzoekingen, wat de scan ook zegt; draai scans die NetBIOS-namen nodig hebben dus vanaf een aangepaste sonde. De optie staat aan voor nieuwe scans. NBSTAT-opzoekingen naar veel hosts kunnen regels voor inbraakdetectie activeren; zet de optie dus uit bij scans van netwerken waar dat telt, of laat het uw beveiligingsteam vooraf weten.

## Omgevingsvariabelen

De sonde leest zijn instellingen bij het starten uit zijn omgeving: wijzig er een en start de sonde opnieuw. Een getal dat de sonde niet kan lezen, of dat buiten het bereik valt dat een variabele toestaat, wordt genegeerd en de standaardwaarde geldt; de limieten voor pakketcapture worden in plaats daarvan binnen hun bereik gebracht.

### Verplicht

| Variabele | Wat het is |
| --- | --- |
| `PROBE_KEY` | De sleutel van de sonde, uit **ID en sleutel tonen**. Zonder die stopt de sonde bij het starten. |
| `PROBE_ID` | De ID van de sonde, uit **ID en sleutel tonen**. Zonder die stopt de sonde bij het starten. |
| `ONEUPTIME_URL` | Waar OneUptime is: `https://oneuptime.com`, of de URL van uw eigen installatie. Zonder die stopt de sonde bij het starten. |

### Monitors controleren

| Variabele | Standaard | Wat hij doet |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Hoeveel batches monitors de sonde tegelijk controleert. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Hoeveel monitors er in een batch zitten. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Herhalingen na de eerste poging van een mislukte monitorcontrole, gebruikt als een stap geen eigen aantal instelt, dus tot 4 pogingen. `0` zet herhalingen uit. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Termijn voor het controleren van één monitor, waarna de controle wordt opgegeven en de volgende cyclus opnieuw wordt geprobeerd. De standaard groeit wanneer de time-out voor synthetische scripts wordt verhoogd, zodat een script nooit wordt afgebroken. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Time-out voor scripts van synthetische monitors, in milliseconden. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Zet op `true` om Chromium in synthetische monitors in zijn eigen sandbox te laten draaien. Zet het alleen aan als de container van de sonde draait met een seccomp-profiel dat de sandbox toestaat, zoals dat van Playwright: zonder zo'n profiel kan Chromium niet starten. Zolang het uit staat, logt de sonde bij het opstarten een waarschuwing. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Maximaal aantal uitvoeringen van synthetische monitors dat op deze sonde op een browserplek wacht voordat de sonde geen nieuwe meer ophaalt, minimaal 1. Standaard vier keer de synthetische gelijktijdigheid van de sonde (minstens 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Time-out voor scripts van Custom Code-monitors, in milliseconden. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Zet op `true` zodat Website-, API-, Externe statuspagina- en Custom Code-monitors op deze sonde privéadressen mogen bereiken. Zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | SSL-certificaat-, Website- en API-monitors op deze sonde vragen de uitgever van een certificaat of die het certificaat heeft ingetrokken, zoals browsers dat doen. Zet op `false` om niet meer te vragen, bijvoorbeeld op een sonde zonder internettoegang. Een uitgever die de sonde niet bereikt, geldt nooit als intrekking: de sonde wacht enkele seconden op elke responder die hij niet bereikt, ongeveer eens per 5 minuten. Zie [SSL-certificaat-monitor](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Geheugen, in megabytes, waarin deze sonde certificaatintrekkingslijsten (CRL's) bewaart, minimaal 1. Elke CRL wordt bewaard tot de volgende update van de uitgever, hoogstens een uur, en wordt daarna alleen opnieuw gedownload als hij is gewijzigd. Passen de CRL's die uw monitors gebruiken er niet in, dan downloadt de sonde er een aantal voordat ze aan de beurt zijn, en logt hij hoogstens één keer per uur een waarschuwing. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Hoeveel netwerkapparaten de sonde tegelijk bevraagt. Verhoog het voor een sonde die veel apparaten bevraagt. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Maximaal aantal traceroutes dat de sonde tegelijk uitvoert na mislukte controles van netwerkmonitors, van 1 tot 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

De limieten waarbinnen een synthetische monitor draait (hoeveel tegelijk, hun geheugen en hun schijf) staan op de pagina [Synthetische monitor](/docs/monitor/synthetic-monitor).

### Verbinding met OneUptime

| Variabele | Standaard | Wat hij doet |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | geen | De proxy-instellingen: zie [Verbinden via een proxy](#verbinden-via-een-proxy). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Termijn voor elk verzoek dat de sonde naar OneUptime stuurt. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Een waarschuwing loggen voor verzoeken aan OneUptime die langzamer zijn dan dit. |
| `PROBE_HOST_IP_ADDRESSES` | geen | De IP-adressen van de host, gescheiden door komma's, voor een sonde zonder hostnetwerk: bij elke melding naast die van de sonde opgesomd. Zie [De sonde starten](#de-sonde-starten). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Maximaal aantal controleresultaten dat de sonde groepeert in één batchverzoek naar OneUptime, van 1 tot 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Maximale wachttijd in milliseconden voordat de sonde een onvolledige batch verstuurt, van 0 tot 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Maximaal aantal niet-verzonden controleresultaten in het geheugen van de sonde wanneer OneUptime druk is, van 1 tot 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Maximaal aantal pollingresultaten van netwerkapparaten dat de sonde groepeert in één batchverzoek naar OneUptime, van 1 tot 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Maximale wachttijd in milliseconden voordat de sonde een onvolledige batch resultaten van netwerkapparaten verstuurt, van 0 tot 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Maximaal aantal niet-verzonden pollingresultaten van netwerkapparaten in het geheugen van de sonde wanneer OneUptime druk is, van 1 tot 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#wat-een-sonde-stuurt-wanneer-ze-zich-meldt). |

### Netwerk-discovery

| Variabele | Standaard | Wat hij doet |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 minuten) | Termijn voor één netwerk-discoveryronde, waarna die wordt opgegeven en de scan als mislukt wordt gemeld. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | Hoe vaak een lopende discoveryronde de tot dusver gevonden hosts uploadt, zodat een lange scan voortgang toont en zijn apparaten al vóór het einde kunnen worden geïmporteerd. Minimaal `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Vast aantal adressen dat een discoveryronde tegelijk aftast. Laat hem leeg (of `0`) om het naar het doel van de scan te laten bepalen; dat wilt u, tenzij de container van de sonde ongewoon klein of ongewoon groot is. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Tijdslimiet, in milliseconden, voor het opzoeken van reverse-DNS-namen (PTR) van de hosts die een ronde vond. Zie hieronder. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Hoeveel hosts de NetBIOS-opzoeking van één scan mag bevragen. Zie hieronder. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Maximumaantal onafhankelijke discoveryscans dat tegelijk op deze sonde draait, van 1 tot 16. Zie hieronder. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: laat hem leeg (of `0`) om de limiet naar het aantal hosts te laten bepalen: 60 seconden voor tot ongeveer 860 hosts, oplopend tot hoogstens 10 minuten. U kunt hem instellen van 1000 tot 1200000. Hosts die de opzoekingen niet op tijd bereiken, krijgen geen reverse-DNS-naam (ze staan vermeld bij hun IP-adres, tenzij SNMP of NetBIOS ze een naam geeft), en het statusbericht van de scan zegt hoeveel er zijn gemist. Een opzoeking die verloopt of mislukt, wordt eenmaal herhaald zolang de limiet het toelaat, waarbij elke naamserver van de sonde om de beurt wordt gevraagd. Verhoog hem voor een groot netwerk achter een trage DNS-server.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: bij scans met NetBIOS-namen ingeschakeld bevraagt de opzoeking elke host zonder SNMP-systeemnaam, hosts zonder reverse-DNS-naam eerst. Laat hem leeg (of `0`) om de ingebouwde grens van 2.000 te houden; u kunt hem instellen van 1 tot 4000. Hosts boven de grens worden niet bevraagd, en het statusbericht van de scan zegt hoeveel. Verhogen maakt de opzoeking ook langer (de tijdslimiet wordt erop afgestemd: ongeveer 104 seconden bij 4.000 hosts) en zet meer NBSTAT-datagrammen op het netwerk, waar regels voor inbraakdetectie op letten.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: de sonde kijkt elke minuut of er nog een wachtende scan is zolang er capaciteit vrij is, zodat een lange scan niet alle andere blokkeert. Zijn alle plaatsen bezet, dan blijven extra scans wachten tot er een plaats vrijkomt. Elke scan heeft zijn eigen hostgelijktijdigheid, dus het verbruik van middelen groeit met beide instellingen; verlaag een van beide limieten voor kleine containers. Zet hem op 1 om scans na elkaar uit te voeren.

Werk de OneUptime-server bij voordat u aangepaste sondes bijwerkt om gelijktijdige discovery te gebruiken. De server moet scans kunnen uitsluiten die de sonde nog uitvoert, zodat het bewerken van een lopende scan de nieuwe configuratie veilig in de wachtrij zet. Verbindt u een bijgewerkte sonde met een oudere server, zet dan `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` totdat de server is bijgewerkt.

### Pakketcapture

| Variabele | Standaard | Wat hij doet |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | uit | Zet op `true` zodat mensen met de toestemming vanuit het dashboard pakketcaptures op deze sonde kunnen starten. Captures hebben ook hostnetwerk en de capability `NET_RAW` nodig. Zie [Pakketcapture](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | De langste pakketcapture die deze sonde uitvoert, van 5 tot 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | Het grootste capturebestand dat deze sonde maakt, van 1 tot 25. |

### Waarop de sonde luistert

Een sonde maakt alleen uitgaande verbindingen, tenzij u een listener inschakelt of er een behoudt die standaard aan staat:

| Listener | Instelling | Standaard | Meer lezen |
| --- | --- | --- | --- |
| Inkomende verzoeken en heartbeats | `PROBE_INGRESS_PORT` | Uit | [Ingress voor inkomende verzoeken](/docs/probe/incoming-request-ingress) |
| SNMP-traps | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Aan, UDP 162 | [Netwerkapparaat-monitor](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | Aan, UDP en TCP 5140 | [Netwerkgebeurtenissen](/docs/monitor/network-events) |
| NetFlow, IPFIX en sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | Aan, UDP 2055, 4739 en 6343 | [Netwerkverkeer](/docs/monitor/network-traffic) |
| Gezondheidscontroles | `PORT` | Aan, TCP 3874 | `/status/live` en `/status/ready` |

In een container is een poort vanaf andere machines alleen bereikbaar met hostnetwerk of wanneer u hem publiceert.

De syslog-ontvanger stuurt hoogstens `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` berichten per minuut door, standaard `600`. Daarboven stuurt hij nog steeds de berichten door die hij als netwerkgebeurtenis leest, tot nog eens zoveel, laat de rest vallen en logt hoeveel hij heeft laten vallen.

`PROBE_NAME` en `PROBE_DESCRIPTION` worden alleen gelezen door sondes die zich zelf registreren met `REGISTER_PROBE_KEY`, zoals de sondes die een zelf gehoste installatie voor elk project draait. Een aangepaste sonde neemt zijn naam en beschrijving over uit het dashboard.

## Probleemoplossing

### Een verbroken sonde onderzoeken

Een sonde wordt gemarkeerd als `Disconnected` wanneer zijn verzoeken aan OneUptime niet meer slagen. Het log van de sonde zegt waar elk mislukt verzoek bleef steken, dus u hoeft zelden te gissen.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Het omgevingsblok lezen dat bij het starten wordt afgedrukt

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### Het foutrapport vinden

Elk mislukt verzoek aan OneUptime logt een blok met `stalledAt` en `whatThisMeans`. `stalledAt` is de fase waar het verzoek nooit voorbij kwam:

| `stalledAt` | Wat het betekent |
| --- | --- |
| `SocketAssignment` | Er heeft niets de machine verlaten. De socketpool was vol, of een ingestelde proxy heeft zijn CONNECT-tunnel nooit opgezet. |
| `TcpConnect` | De machine stuurde SYN en kreeg niets terug: een firewall of beveiligingsapparaat gooit pakketten weg, of de host is onbereikbaar. |
| `TlsHandshake` | TCP is verbonden, TLS kwam nooit rond. Meestal een tussenliggend apparaat dat TLS inspecteert. |
| `RequestSend` | Verbonden, maar het verzoek is nooit volledig geschreven: de andere kant stopte met lezen. |
| `WaitingForServerResponse` | Het verzoek is afgeleverd en de server stuurde niets terug. **Het netwerk van de sonde is in orde**: controleer de OneUptime-server, zijn load balancer en zijn reverse proxy. |
| `ResponseBody` | De server begon te antwoorden en bleef halverwege steken. |
| `Unknown` | De sonde kon niet vaststellen waar het verzoek bleef steken. Lees daarna de connectiviteitszelftest hieronder. |

Hetzelfde blok meldt ook `deadlineOverrunInMs`. Duurde een termijn van 45000ms veel langer dan 45000ms in werkelijke tijd, dan was het proces van de sonde zelf geblokkeerd: controleer `probeProcess.eventLoopMaxDriftInMs` in het blok voordat u het netwerk onderzoekt.

#### De connectiviteitszelftest lezen

Na drie mislukkingen op rij test de sonde dezelfde server laag voor laag (DNS, dan TCP, dan TLS, dan een echte HTTP-rondgang) en logt elke stap met de duur ervan. De eerste stap die mislukt, is uw antwoord. Is er een proxy ingesteld, dan test de sonde de verbinding naar de proxy, want dat is de enige verbinding die hij echt maakt. De test draait hooguit eens per vijf minuten.

#### Trage verzoeken opmerken voordat ze mislukken

Verzoeken die slagen maar langer duren dan `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS`, worden gelogd met hun duur. Een sonde die verzoeken van 20 seconden begint te loggen, is op weg om de termijn van 45 seconden te overschrijden.
:::

Ook aan de serverkant van OneUptime wordt een sondeverzoek gelogd dat traag wordt beantwoord, of dat de sonde opgaf voordat er een antwoord werd gestuurd, met de id van de sonde. Die twee logs samen vertellen aan welke kant van de verbinding de fout zit.

### Een sonde loopt achter

Een sonde **Loopt achter** als haar monitoren meer dan een minuut na hun controletijd wachten, zodat ze minder vaak worden gecontroleerd dan ingesteld. De **Status** in de tabel **Aangepaste sondes** toont dan hoeveel de sonde achterloopt, bijvoorbeeld 15 minuten: zo lang heeft haar langst wachtende monitor na zijn controletijd gewacht. De pagina van de sonde zegt onder **Monitorcontroles** hetzelfde, en sinds wanneer. Voor de sondes die een zelf gehoste OneUptime zelf draait, meldt OneUptime-gezondheid in het Admin-dashboard het ook, met hoeveel en sinds wanneer. Hetzelfde geldt voor de netwerkapparaten die ze bevraagt: als die meer dan een minuut na hun bevragingstijd wachten, toont haar **Status** ook **Loopt achter**, en haar pagina toont **Bevragingen van netwerkapparaten** met hoeveel en sinds wanneer. Een apparaat dat op zijn beurt wacht, houdt dan de status van zijn monitors in plaats van offline te gaan, en de eigenaren van de sonde krijgen één keer bericht: zie [Netwerkapparaat-monitor](/docs/monitor/network-device-monitor#eén-apparaat-tegelijk). Hoofdbeheerders krijgen bericht als een globale sonde achterloopt, en een [sondestatusmonitor](/docs/monitor/probe-status-monitor) kan een waarschuwing geven als een van de uwe achterloopt.

Een sonde kan ook achterraken doordat OneUptime haar haar werk niet geeft: de App-replica's van OneUptime weigeren de meeste werkverzoeken van sondes wegens gebrek aan capaciteit, en alle sondes raken tegelijk achter. Haar pagina zegt dat dan, en sinds wanneer, in plaats van wat er aan de sonde moet veranderen. Aan de sonde hoeft niets te veranderen, en ze haalt haar achterstand in zodra OneUptime het werk weer uitdeelt. Bij een zelf gehoste OneUptime noemt OneUptime-gezondheid in het Admin-dashboard die App-replica's en zegt wat u moet doen, te beginnen met ze opnieuw starten. Hoofdbeheerders krijgen bericht via hun [Storingsmeldingen](/docs/emails/email-providers#bericht-krijgen-als-e-mail-of-de-sondes-stoppen), en elk van die replica's schrijft een regel `Probe alarm:` in zijn log.

Een sonde controleert tot `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitoren tegelijk, 10 met de standaardinstellingen, en vraagt om meer zodra er ruimte is. Ze vraagt elke minuut op hetzelfde moment om haar monitoren, en als het afwerken van wat aan de beurt is doorloopt tot in de volgende minuut, vraagt ze vanaf dan eerder in de minuut, zodat haar monitoren nog steeds elke minuut worden gecontroleerd. Ze raakt achter als er meer monitoren aan de beurt zijn dan ze kan controleren, bijvoorbeeld als veel van hun controles doorlopen tot hun time-out. Zo haalt ze de achterstand in:

- Werk de sonde bij. Een oudere sonde vraagt maar één keer per minuut om haar monitoren, en controleert dus hoogstens `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitoren per minuut.
- Laat haar meer monitoren tegelijk controleren: verhoog `PROBE_MONITORING_WORKERS` en start de sonde opnieuw. Voor de sondes die een zelf gehoste OneUptime draait, is dat `GLOBAL_PROBE_1_MONITORING_WORKERS` in `config.env` met Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` voor de sonde met de naam uit `GLOBAL_PROBE_2_NAME`), of de `monitoringWorkers` van de sonde in de waarden van de Helm-chart.
- Geef haar meer CPU en geheugen, of draai nog een kopie met dezelfde `PROBE_ID` en dezelfde `PROBE_KEY`: de kopieën verdelen haar monitoren.

Een sonde bevraagt tot `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` netwerkapparaten tegelijk, 25 met de standaardinstellingen, en vraagt om meer zodra er ruimte is. Ze raakt ermee achter als er meer apparaten aan de beurt zijn dan ze kan bevragen, bijvoorbeeld als veel ervan niet antwoorden en hun bevragingen doorlopen tot hun time-out. Zo haalt ze de achterstand in:

- Werk de sonde bij. Een oudere sonde vraagt maar één keer per minuut om haar apparaten, en bevraagt er dus hooguit `NETWORK_DEVICE_POLL_FETCH_LIMIT` per minuut, standaard 250.
- Laat haar meer apparaten tegelijk bevragen: verhoog `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` en start de sonde opnieuw. Voor de sondes die een zelf gehoste OneUptime draait, is dat `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` in `config.env` met Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` voor de sonde met de naam uit `GLOBAL_PROBE_2_NAME`), of `networkDevicePollConcurrency` van de sonde in de waarden van de Helm-chart.
- Geef haar meer CPU en geheugen, of draai nog een kopie met dezelfde `PROBE_ID` en dezelfde `PROBE_KEY`: de kopieën verdelen haar apparaten.
- Verplaats een deel van haar apparaten naar een andere sonde.

Zolang ze achterloopt met haar apparaten, zegt haar pagina hoeveel ze er per minuut bevraagt, hoeveel ze er moet bevragen om elk apparaat zo vaak als ingesteld te bevragen, en op welke waarde je `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` op hoeveel kopieën zet om bij te blijven. De melding aan haar eigenaren zegt hetzelfde. Voor de sondes die een zelf gehoste OneUptime zelf draait, zegt OneUptime-gezondheid in het Admin-dashboard wat je moet instellen.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Andere problemen

:::details De sonde stopt meteen na het starten
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details De sonde werkte totdat iemand zijn sleutel opnieuw instelde
**Sondesleutel opnieuw instellen**, op de pagina van de sonde, maakt een nieuwe sleutel en de oude werkt meteen niet meer. Kopieer de nieuwe sleutel met **ID en sleutel tonen**, stel hem in als `PROBE_KEY` en start de sonde opnieuw.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details Een monitor meldt dat hij een privéadres niet kan bereiken
Sondes weigeren privéadressen totdat u ze toestaat. Zet `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` op de sonde en start hem opnieuw: zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access).
:::

Hebt u nog steeds problemen, maak dan een issue aan op [GitHub](https://github.com/oneuptime/oneuptime) of [neem contact op met support](https://oneuptime.com/support).

## Volgende stappen

:::cards
- [Een monitor maken](/docs/monitor/create-monitor): Kiezen wat er wordt gecontroleerd en welke sondes het controleren.
- [Ingress voor inkomende verzoeken](/docs/probe/incoming-request-ingress): Diensten zonder internettoegang heartbeats via de sonde laten sturen.
- [Pakketcapture](/docs/probe/packet-capture): Het verkeer dat de sonde ziet vanuit het dashboard vastleggen.
- [Toegang tot privénetwerk](/docs/self-hosted/private-network-access): Een sonde privéadressen laten controleren.
:::
