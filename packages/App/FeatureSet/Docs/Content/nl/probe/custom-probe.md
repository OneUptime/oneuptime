# Aangepaste sondes

Een aangepaste sonde is een kleine agent die u in uw eigen netwerk draait. Hij controleert de monitoren waaraan u hem toevoegt, zoals interne websites, API's en servers achter uw firewall, en stuurt de resultaten naar OneUptime. Hij maakt alleen uitgaande verbindingen, via HTTPS, dus niets in uw netwerk hoeft verbindingen vanaf internet te accepteren. Om te kiezen tussen een sonde, een agent, een collector en een Runner, zie [Welke gebruik ik?](/docs/introduction/which-one#sonde-agent-collector-of-runner).

:::cards
- [Hoe het werkt](#hoe-het-werkt): Wat de sonde doet, en hoe OneUptime weet dat hij draait.
- [Een sonde installeren](#een-sonde-installeren): Hem in OneUptime aanmaken, draaien met Docker, Docker Compose of Kubernetes en aan monitoren toevoegen.
- [Omgevingsvariabelen](#omgevingsvariabelen): Elke instelling die de sonde leest, met de standaardwaarde.
- [Een verbroken sonde onderzoeken](#een-verbroken-sonde-onderzoeken): Vinden waar de verzoeken van de sonde aan OneUptime blijven steken.
:::

## Hoe het werkt

```mermaid title="Wat een aangepaste sonde doet"
sequenceDiagram
    participant P as Aangepaste sonde
    participant O as OneUptime
    P->>O: Ik draai<br/>(elke minuut)
    P->>O: Welke van mijn monitoren<br/>zijn aan de beurt?
    O-->>P: De te controleren monitoren
    Note over P: Controleert elk ervan<br/>in uw netwerk
    P->>O: De resultaten sturen
    Note over O: Werkt de status bij, opent<br/>incidenten of meldingen
```

- **De sonde maakt verbinding naar buiten.** Elk verzoek gaat van de sonde naar `ONEUPTIME_URL` via HTTPS. Niets hoeft de sonde van buiten uw netwerk te bereiken.
- **Hij controleert alleen zijn eigen monitoren.** De sonde vraagt OneUptime om de monitoren waaraan hij is toegevoegd, controleert elk ervan wanneer het aan de beurt is en stuurt het resultaat terug. OneUptime beslist aan de hand van de resultaten of de status van een monitor verandert.
- **OneUptime let erop dat hij draait.** Elk verzoek van de sonde telt als levensteken, en de sonde stuurt er minstens één per minuut. Na ongeveer drie minuten zonder verzoek toont de sonde **Verbinding verbroken**, en krijgen zijn eigenaren bericht. Heeft een sonde geen eigenaren, dan krijgen de Projecteigenaren bericht. Om net als bij elke storing gewaarschuwd te worden, met één incident tot de sonde terug is, voegt u een [sondestatusmonitor](/docs/monitor/probe-status-monitor) toe: **Deze sonde bewaken** op de pagina van de sonde maakt er een.

## Voordat u begint

- **Het Growth-abonnement, op OneUptime Cloud.** Een sonde aanmaken vereist het. Een zelf gehoste installatie heeft geen abonnementslimieten.
- **Toestemming om sondes aan te maken.** Projecteigenaren, Projectbeheerders en Projectleden hebben die, en ook iedereen wiens rol het aanmaken van sondes toestaat.
- **Een machine in het netwerk dat u wilt bewaken.** Die heeft Docker, Docker Compose of Kubernetes nodig, een route naar de diensten die de sonde controleert, en uitgaand HTTPS naar `ONEUPTIME_URL`. Uitgaand HTTPS naar internet is optioneel: zie [Wanneer een sonde haar internettoegang verliest](#wanneer-een-sonde-haar-internettoegang-verliest).

## Een sonde installeren

:::steps
### De sonde aanmaken

Open **Monitoren → Instellingen → Sondes** en klik op **Sonde aanmaken**. Geef hem een **Naam** en een **Beschrijving**: beide zijn verplicht. **Meer velden** bevat het **Sondelogo**, **Toevoegen aan nieuwe monitoren**, waarmee elke nieuwe monitor begint met deze sonde geselecteerd, en **Labels**.

Op een zelf gehoste OneUptime kan een hoofdbeheerder in plaats daarvan een globale sonde aanmaken, die elk project kan gebruiken, in het Admin Dashboard onder **Instellingen > Globale sondes**. Daar staat **Toevoegen aan nieuwe monitoren**, onder **Meer velden**, standaard aan: nieuwe monitoren beginnen met de sonde geselecteerd, behalve in een project dat **Globale sondes toevoegen aan nieuwe monitoren** op deze pagina heeft uitgezet. Om de sonde op de monitoren te zetten die er al zijn, kiest u **Toevoegen aan bestaande monitoren** in haar menu, dat zegt om hoeveel monitoren het gaat voordat het de sonde toevoegt. Het voegt haar toe aan elke monitor die een sonde controleert, maar niet in die projecten, en niet aan een monitor die voor een netwerkapparaat is gemaakt, die de sonde van zijn apparaat houdt. Een monitor waar iemand de sonde van af heeft gehaald, krijgt haar terug.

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
Zet de sleutel van de sonde eerst in een Secret, zodat de Deployment hem niet bevat:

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

Elke opzet start de sonde opnieuw nadat ze is gecrasht en nadat haar host opnieuw is opgestart: Docker en Docker Compose met het herstartbeleid `unless-stopped`, dat ook het installatiescript instelt, en Kubernetes met de Deployment. Een sonde die met een oudere opdracht is gestart, zonder `--restart`, blijft na een herstart gestopt: geef haar het beleid met `docker update --restart unless-stopped oneuptime-probe`.

Elke opzet start de sonde vanaf de image van de versie die deze OneUptime draait, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, zoals het installatiescript en de opdracht op de pagina van de sonde doen, zodat de sonde elke controle uitvoert die OneUptime haar geeft. Deze documentatie noemt de versie van de OneUptime die haar serveert: open haar bij een zelf gehoste OneUptime daar, of kopieer de opdracht van de pagina van de sonde.

Zonder hostnetwerk, zoals in de Kubernetes-Deployment hierboven of met Docker op een bridgenetwerk, verlaten de controles van de sonde de machine vanaf het eigen adres van de host, dat de sonde vanuit haar container niet kan zien. `PROBE_HOST_IP_ADDRESSES` geeft haar dat adres door, zodat [Beveiligingsgebeurtenissen](/docs/telemetry/security-events) de polls, detecties en monitorcontroles van de sonde herkent als haar eigen werk. De Kubernetes-Deployment zet het vanuit `status.hostIPs`, dat beide adressen van een dual-stack-node bevat; gebruik op Kubernetes ouder dan 1.29 `status.hostIP`. Geef op een Docker-bridgenetwerk zelf het adres van de host op, bijvoorbeeld `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

De Kubernetes-Deployment stelt ook `enableServiceLinks: false` in. Anders geeft Kubernetes de sonde een variabele voor elke Service in haar namespace, en een Service die `redis`, `database` of `clickhouse` heet, geeft haar een waarde zoals `REDIS_PORT=tcp://10.96.12.7:6379` onder de naam van een OneUptime-instelling: de sonde negeert die en zegt dat in haar log. Kubernetes start de sonde opnieuw wanneer `/status/live` niet meer antwoordt, en telt haar als gereed zodra `/status/ready` zegt dat ze verbinding heeft gemaakt met OneUptime.

Hiermee draaien alle soorten monitoren behalve synthetische. Daarvoor heeft de sonde een `browser-runner` naast zich nodig, die het installatiescript ook start: zie [Synthetische monitoren uitvoeren](#synthetische-monitoren-uitvoeren).

### Controleren of hij verbinding maakt

Binnen een minuut of twee toont de **Status** van de sonde in de tabel **Aangepaste sondes** **Verbonden**. Toont hij nog steeds **Verbinding verbroken**, dan staat in het log van de sonde waarom: zie [Een verbroken sonde onderzoeken](#een-verbroken-sonde-onderzoeken).

### Een monitor door de sonde laten controleren

Een sonde controleert alleen de monitoren waaraan hij is toegevoegd. Een nieuwe monitor kiest zijn sondes in de stap **Sondes en interval** van **Monitor maken**. Voor een bestaande monitor opent u hem en gaat u naar **Configuratie → Sondes en interval**. De pagina heeft drie kaarten:

- **Bewakingsinterval**: hoe vaak elk van de sondes van de monitor hem controleert. Kies een interval en het wordt meteen opgeslagen. Synthetische, Custom Code- en SSL-certificaatmonitoren worden aangeboden met elke 5 minuten of langer; een monitor die al een korter interval heeft, of een via de API ingesteld schema, houdt dat en toont het in de lijst.
- **Sondes**: klik op **Sonde toevoegen** en kies uw aangepaste sonde. Wilt u dat een sonde deze monitor niet meer controleert, schakel hem dan uit met **Bewerken** in het menu van de rij, of verwijder de rij.
- **Sonde-overeenstemming**: hoeveel sondes van de monitor hetzelfde resultaat moeten zien voordat zijn status verandert, ingevuld in de zin "De status van deze monitor wijzigen wanneer ... sondes het eens zijn". Laat het vak leeg voor allemaal. Alleen ingeschakelde en verbonden sondes doen mee, dus een hoger getal betekent ook allemaal. Een sonde die deze monitor al 15 minuten of langer niet kon controleren, zoals een sonde zonder browser bij een synthetische monitor, doet pas weer mee als hij de monitor opnieuw controleert. Het getal wordt opgeslagen wanneer u het vak verlaat of op **Enter** drukt.

Monitoren die sondes niet controleren (Handmatig, Inkomend verzoek, Inkomende e-mail, Server, Netwerkapparaat en de telemetriemonitoren) hebben geen pagina Sondes en interval.
:::

> [!TIP]
> Een sonde die privéadressen moet controleren, zoals `http://10.0.0.5/health`, heeft `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` nodig. Sondes weigeren privéadressen totdat u ze toestaat: zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access). Als u geen passieve Syslog- of flow-verzameling op hostpoorten nodig hebt, zet dan `PROBE_SYSLOG_RECEIVER_ENABLED=false` en `PROBE_NETFLOW_RECEIVER_ENABLED=false` (of gebruik het `/install/probe`-script van uw server, dat deze standaard uitschakelt).

## Synthetische monitoren uitvoeren

De sonde heeft zelf geen browsers. [Synthetische monitoren](/docs/monitor/synthetic-monitor) draaien in een tweede container ernaast, de `browser-runner` (`oneuptime/browser-runner`), met Chromium en Firefox erin. Zonder die container controleert de sonde alle andere soorten monitoren, maar een synthetische monitor die geen andere sonde controleert, wordt helemaal niet gecontroleerd: zijn pagina zegt dat, en zijn eigenaren krijgen het één keer te horen. Het installatiescript start een `browser-runner` naast de sonde. Op de andere manieren stelt u de sonde zo in:

:::tabs
@tab Docker
Start de `browser-runner`:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

Verwijder daarna de sonde met `docker rm -f oneuptime-probe` en start haar opnieuw met drie regels extra:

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

Start daarna beide met `docker compose up -d`.
@tab Kubernetes
Voeg in `oneuptime-probe.yaml` de `browser-runner` toe aan de pod van de sonde, en deze regels aan de eigen container van de sonde:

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

Pas het daarna toe met `kubectl apply -f oneuptime-probe.yaml`. Met zijn geheugenlimiet van 2Gi voert `browser-runner` één synthetische controle tegelijk uit: [Synthetische monitor](/docs/monitor/synthetic-monitor#limieten) zegt wat meer controles tegelijk nodig hebben.
@tab install.sh
Het installatiescript start beide. Voer voor een sonde die vóór OneUptime 18.8 is geïnstalleerd `install.sh` opnieuw uit met dezelfde ID en sleutel: het voegt `browser-runner` toe en behoudt de instellingen in de `.env` van de sonde.
:::

De `browser-runner` luistert alleen op `127.0.0.1` en neemt een controle alleen aan met de sleutel die hij bij elke start in de gedeelde map schrijft, dus alleen de sonde gebruikt hem. Hij draait als de gebruiker van de sonde, `65532`, zodat de sonde de sleutel kan lezen.

Gebruikt een ander programma poort 4100, zoals op een server die OneUptime zelf draait, zet `PORT` van `browser-runner` dan op een vrije poort, en dezelfde poort in `PROBE_BROWSER_RUNNER_URL`. Het installatiescript neemt `PROBE_BROWSER_RUNNER_PORT`. Gaat de sonde [via een proxy](#verbinden-via-een-proxy), geef `browser-runner` dan dezelfde `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` en `NO_PROXY`: ook zijn browsers gaan via de proxy.

:::details Een tweede globale sonde met Docker Compose
Docker Compose start één `browser-runner`, voor `probe-1`. Draait u ook `probe-2` uit `docker-compose.base.yml`, geef die dan een eigen exemplaar in `docker-compose.override.yml` en voer daarna `npm start` uit:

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

## Wat een sonde nodig heeft om te pingen

De image van de sonde draait als gebruiker `65532`, niet als root. Docker, en Kubernetes met de meeste containerruntimes, geeft een container de capability `NET_RAW`, en de image geeft haar door aan `ping`, netwerkdetectie en pakketcaptures. Een sonde die met een van de opdrachten hierboven is gestart, heeft verder niets nodig.

Een sonde die niet kan pingen, zegt dat op haar pagina onder **Zelfcontroles**, met de reden. Ze heeft een van deze nodig:

- **De capability `NET_RAW`.** Voeg haar toe met `--cap-add NET_RAW` in Docker, `cap_add` in Docker Compose of `securityContext.capabilities.add` in Kubernetes. Laat met een Docker-release vóór 26 `no-new-privileges` weg: dat onthoudt de capability aan elke gebruiker behalve root.
- **Een `net.ipv4.ping_group_range` die haar gebruiker omvat.** Met hostnetwerk telt de waarde van de host: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. In Kubernetes stelt u hem in onder `securityContext.sysctls` van de pod van de sonde. Dit is genoeg voor Ping- en IP-monitoren en voor detectie, niet voor pakketcaptures.

Een ontvanger op een poort onder 1024, zoals UDP 162 voor SNMP-traps, heeft op dezelfde manier de capability `NET_BIND_SERVICE` nodig, of een `net.ipv4.ip_unprivileged_port_start` die niet hoger is dan de poort.

## Een sonde bijwerken

Een sonde draait de versie van de image waarmee ze is gestart. Om haar bij te werken, start u haar opnieuw met dezelfde sonde-ID en sleutel vanaf de image van de versie die OneUptime draait, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. De image `oneuptime/probe:release` is altijd de nieuwste versie, en die kan nieuwer zijn dan een zelf gehoste OneUptime.

Een sonde van een server die het stabiele kanaal volgt, kan in plaats daarvan `oneuptime/probe:stable` draaien, de nieuwste stabiele release: zie [Releasekanalen](/docs/installation/upgrading#releasekanalen).

De [`browser-runner`](#synthetische-monitoren-uitvoeren) naast een sonde komt uit dezelfde versie: werk `oneuptime/browser-runner` samen met de sonde bij, op dezelfde manier. `update.sh` werkt beide bij.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Voer daarna de opdracht uit [De sonde starten](#de-sonde-starten) opnieuw uit.
@tab Docker Compose

Stel de `image` van de sonde in `docker-compose.yml` in op `oneuptime/probe:{{PROBE_IMAGE_TAG}}` en voer daarna uit:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Schrijf dezelfde image in `oneuptime-probe.yaml`, zodat die blijft staan wanneer u het bestand opnieuw toepast.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` staat in de map van de sonde, `./oneuptime-probe`, tenzij u `ONEUPTIME_PROBE_DIR` instelt. Het vraagt OneUptime welke versie het draait, start de sonde vanaf de image van die versie en schrijft de versie in de `.env` van de sonde. Is OneUptime niet bereikbaar, dan verandert het niets en zegt het dat. Voer voor een sonde die is geïnstalleerd voordat het installatiescript `update.sh` schreef, `install.sh` opnieuw uit met dezelfde ID en sleutel.

Om de sonde op de versie van OneUptime te houden zonder dat iemand `update.sh` uitvoert, stelt u `ONEUPTIME_PROBE_DAILY_UPDATE=true` in wanneer u `install.sh` uitvoert: het zet `update.sh` in de crontab van de gebruiker die het uitvoert, één keer per dag.
:::

De pagina van de sonde toont onder **Sondestatus** de versie die hij draait. Een sonde ouder dan 17.1.0 kan de codes van een [geheim voor eenmalige codes](/docs/monitor/monitor-secrets#aanmelden-met-een-eenmalige-code) niet maken: zijn pagina zegt dat, en ook het formulier van een monitor die hij controleert. Hetzelfde geldt voor een sonde die te oud is om de body van het verzoek van een API-monitor te versturen die een JSON-array, één waarde of tekst is, of om te vragen naar het [LDAP-antwoord](/docs/monitor/port-monitor#directoryservers) dat een poortmonitor vereist.

Een sonde op een latere versie dan OneUptime, zoals een sonde die vanaf `oneuptime/probe:release` is gestart voordat een zelf gehoste OneUptime naar die versie was geüpgraded, zegt dat ook op haar pagina, met de image van de versie van OneUptime om haar vanaf te starten.

Raakt een sonde een hoofdversie of meer achter op OneUptime, dan worden haar eigenaren één keer gewaarschuwd, met wat ze mist en een link naar deze sectie; een sonde zonder eigenaren waarschuwt de Projecteigenaren. Ze worden pas opnieuw gewaarschuwd wanneer ze achterraakt op een latere hoofdversie, of opnieuw achterraakt nadat ze is bijgewerkt. Iedereen kiest hoe hij het hoort met **Sonde een hoofdversie achter**, onder **Gebruikersinstellingen → Meldingsinstellingen**: in het begin per e-mail. Een sonde die alleen subversies achterloopt, zegt dat op haar pagina, en niemand wordt gewaarschuwd.

## Wat een sonde stuurt wanneer ze zich meldt

Elk verzoek dat de sonde stuurt, bevat haar ID en sleutel, de versie die ze draait en wat ze kan, en één keer per minuut meldt ze zich met de adressen waaronder ze zichzelf kent en wat er sinds haar vorige melding bij haar is misgegaan. Verder wordt er niets over uw netwerk verstuurd, behalve de resultaten van haar controles en wat haar waarschuwingen en fouten zeggen.

Elk verzoek noemt ook de sonde en haar release in de header `User-Agent`, zoals `OneUptime-Probe/19.0.0`. Een firewall vóór een zelfgehoste OneUptime kan sondes op die naam doorlaten: zie [Sondes, agents en de CLI door een firewall laten](/docs/installation/docker-compose#sondes-agents-en-de-cli-door-een-firewall-laten).

| Veld | Verzonden | Wat OneUptime ermee doet |
| --- | --- | --- |
| `probeVersion` | Bij elk verzoek | Bewaart de versie die de sonde draait. Haar pagina en **Aangepaste sondes** laten zien wanneer ze ouder is dan OneUptime, en haar eigenaren worden één keer gewaarschuwd wanneer ze een hoofdversie achterraakt. |
| `probeCapabilities` | Bij elk verzoek | Geeft de sonde alleen het werk dat ze kan doen. Een controle die een nieuwere sonde nodig heeft, mislukt, met een zin die zegt dat ze moet worden bijgewerkt. |
| `probeInterfaceAddresses` | Eens per minuut | Bewaart de adressen op de netwerkinterfaces van de sonde, en die die `PROBE_HOST_IP_ADDRESSES` haar doorgeeft. [Beveiligingsgebeurtenissen](/docs/telemetry/security-events) herkent daaraan de eigen polls, detecties en monitorcontroles van de sonde in je netwerkflows, en de blokkeerlijst blokkeert ze nooit. Loopback-, link-local- en multicastadressen worden weggelaten. |
| `recentProblems` | Bij een melding, wanneer er iets nieuws is | Bewaart 24 uur, alleen in Valkey, de waarschuwingen en fouten die de sonde heeft gelogd (hoogstens de laatste 50), elke keer dat ze OneUptime niet kon bereiken, en de instellingen die ze bij het starten afdrukte, die één keer en daarna elk uur worden verstuurd. Sleutels en wachtwoorden zijn verborgen, zoals in haar log. Haar pagina toont ze onder **Recente problemen** en **Opstartinstellingen** aan Projecteigenaren en Projectbeheerders. Niet verstuurd wanneer de sonde is gestart met `PROBE_SEND_RECENT_LOGS=false`. |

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
- **De HTTP-controles van monitoren**: Website-, API-, Externe statuspagina-, SSL-certificaat-, synthetische en domeinmonitoren. SSL-certificaat- en synthetische monitoren gebruiken `HTTPS_PROXY_URL`, of `HTTP_PROXY_URL` als alleen die is ingesteld. De verzoeken van Custom Code-monitoren gaan rechtstreeks, zonder de proxy.
- **Niet de andere controles.** Ping, Port, DNS, SNMP en de andere controles die geen HTTP zijn, maken rechtstreeks verbinding.

Een item in `NO_PROXY` is een hostnaam (`api.internal`), een domein met een punt of `*.` ervoor voor elke naam eronder (`.internal.example.com`), elk van beide met een `:port`, een adres (`10.0.0.5`, `fd00::5`), een adresbereik (`10.0.0.0/8`, `fd00::/8`), of `*` voor alles. Een bereik komt overeen met een monitor waarvan de URL een adres in dat bereik bevat, niet met een hostnaam die naar een adres erin wordt omgezet: zet zulke namen er ook in. Elke monitor leest de lijst op dezelfde manier, en de sonde logt bij het starten een waarschuwing voor elk item dat ze niet kan lezen, en negeert dat item. De namen in kleine letters `http_proxy`, `https_proxy` en `no_proxy`, en `HTTP_PROXY` en `HTTPS_PROXY`, werken ook.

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
| `Cannot assign requested address` | IPv6 staat uit in de netwerknamespace van de sonde. Controleer `net.ipv6.conf.all.disable_ipv6` en `net.ipv6.conf.lo.disable_ipv6`: in [een container die het netwerk van de sonde deelt](#testen-vanuit-de-sonde) geeft `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` `1` als het uit staat. Met hostnetwerk zijn dit de instellingen van de host. |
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

- **Welke hosts worden bevraagd:** alle gevonden hosts zonder SNMP-systeemnaam, en alleen op privéadressen (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) of carrier-grade-NAT-adressen (`100.64.0.0/10`). Openbare adressen worden nooit bevraagd. Hosts die ook geen reverse-DNS-naam (PTR) hebben, worden eerst bevraagd, en daarna de hosts die er wel een hebben.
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

### Monitoren controleren

| Variabele | Standaard | Wat hij doet |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Hoeveel batches monitoren de sonde tegelijk controleert. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Hoeveel monitoren er in een batch zitten. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Herhalingen na de eerste poging van een mislukte monitorcontrole, gebruikt als een stap geen eigen aantal instelt, dus tot 4 pogingen. `0` zet herhalingen uit. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Termijn voor het controleren van één monitor. Een controle die dan niet klaar is, is mislukt, en de monitor wordt in de volgende cyclus opnieuw gecontroleerd. De standaard groeit wanneer de time-out voor synthetische scripts wordt verhoogd, zodat een script nooit wordt afgebroken. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Time-out voor scripts van synthetische monitoren, in milliseconden. |
| `PROBE_BROWSER_RUNNER_URL` | geen | Waar de `browser-runner` van de sonde antwoordt, bijvoorbeeld `http://127.0.0.1:4100`. Zonder deze waarde voert de sonde geen synthetische monitoren uit. Zie [Synthetische monitoren uitvoeren](#synthetische-monitoren-uitvoeren). |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | geen | Het bestand waarin de `browser-runner` zijn sleutel schrijft. De sonde stuurt de sleutel met elke controle mee. |
| `PROBE_BROWSER_RUNNER_KEY` | geen | De sleutel zelf, voor een sonde en een `browser-runner` die geen map delen: stel op beide dezelfde in. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Een instelling van `browser-runner`: zet die daar op `true` om Chromium in synthetische monitoren in zijn eigen sandbox te laten draaien. Zet het alleen aan als de container ervan draait met een seccomp-profiel dat de sandbox toestaat, zoals dat van Playwright: zonder zo'n profiel kan Chromium niet starten. Zolang het uit staat, logt `browser-runner` bij het opstarten een waarschuwing. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Maximaal aantal uitvoeringen van synthetische monitoren dat op deze sonde op een browserplek wacht voordat de sonde geen nieuwe meer ophaalt, minimaal 1. Standaard vier keer de synthetische gelijktijdigheid van de sonde (minstens 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Time-out voor scripts van Custom Code-monitoren, in milliseconden. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Zet op `true` zodat Website-, API-, Externe statuspagina- en Custom Code-monitoren op deze sonde privéadressen mogen bereiken. Zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | SSL-certificaat-, Website- en API-monitoren op deze sonde vragen de uitgever van een certificaat of die het certificaat heeft ingetrokken, zoals browsers dat doen. Zet op `false` om niet meer te vragen, bijvoorbeeld op een sonde zonder internettoegang. Een uitgever die de sonde niet bereikt, geldt nooit als intrekking: de sonde wacht enkele seconden op elke responder die hij niet bereikt, ongeveer eens per 5 minuten. Zie [SSL-certificaat-monitor](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Geheugen, in megabytes, waarin deze sonde certificaatintrekkingslijsten (CRL's) bewaart, minimaal 1. Elke CRL wordt bewaard tot de volgende update van de uitgever, hoogstens een uur, en wordt daarna alleen opnieuw gedownload als hij is gewijzigd. Passen de CRL's die uw monitoren gebruiken er niet in, dan downloadt de sonde er een aantal voordat ze aan de beurt zijn, en logt hij hoogstens één keer per uur een waarschuwing. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Hoeveel netwerkapparaten de sonde tegelijk bevraagt. Verhoog het voor een sonde die veel apparaten bevraagt. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Maximaal aantal traceroutes dat de sonde tegelijk uitvoert na mislukte controles van netwerkmonitoren, van 1 tot 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Zet op `false` om elke mislukte controle van een openbaar adres te melden zolang de sonde de internettoegang kwijt is die ze had, in plaats van het resultaat vast te houden tot de sonde terug is. Zie [Wanneer een sonde haar internettoegang verliest](#wanneer-een-sonde-haar-internettoegang-verliest). |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | Zet op `false` in een netwerk zonder internettoegang: de sonde vraagt dan geen enkele site op het internet of ze online is, en meldt elke mislukte controle zoals die is. Zie [Wanneer een sonde haar internettoegang verliest](#wanneer-een-sonde-haar-internettoegang-verliest). |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Maximaal aantal niet-verzonden controleresultaten in het geheugen van de sonde wanneer OneUptime druk of niet bereikbaar is, van 1 tot 50000. Samen nemen ze hooguit 256 MB in. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Maximaal aantal pollingresultaten van netwerkapparaten dat de sonde groepeert in één batchverzoek naar OneUptime, van 1 tot 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Maximale wachttijd in milliseconden voordat de sonde een onvolledige batch resultaten van netwerkapparaten verstuurt, van 0 tot 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Maximaal aantal niet-verzonden pollingresultaten van netwerkapparaten in het geheugen van de sonde wanneer OneUptime druk is, van 1 tot 20000. Samen nemen ze hooguit 256 MB in. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Zet op `false` om de waarschuwingen en fouten die de sonde logt, de keren dat ze OneUptime niet kon bereiken en haar opstartinstellingen niet mee te sturen wanneer ze zich meldt: ze blijven in haar eigen log. Zie [Wat een sonde stuurt wanneer ze zich meldt](#wat-een-sonde-stuurt-wanneer-ze-zich-meldt). |

Voor de sondes die een zelf gehoste OneUptime draait, is `PROBE_SEND_RECENT_LOGS` met Docker Compose `GLOBAL_PROBE_1_SEND_RECENT_LOGS` in `config.env` (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` voor de sonde met de naam uit `GLOBAL_PROBE_2_NAME`), of `probes.<name>.sendRecentLogs` in de waarden van de Helm-chart.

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

De syslog-ontvanger stuurt hoogstens `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` berichten per minuut door, standaard `600`. Daarboven stuurt hij nog steeds de berichten door van een apparaat dat er minder dan een tiende van stuurde, tot nog eens zoveel, en de berichten die hij als netwerkgebeurtenis leest, tot nog eens zoveel. De rest laat hij vallen, en hij logt hoeveel hij heeft laten vallen en welk adres de meeste stuurde.

Zolang OneUptime niet bereikbaar is, ook wanneer de sonde eerder start dan OneUptime, bewaart de sonde de SNMP-traps, syslog-berichten en flowrecords die binnenkomen, en stuurt ze door zodra OneUptime antwoordt, de oudste eerst. De sonde bewaart tot 2.000 traps, 5.000 berichten en 15.000 flowrecords, minder als ze groot zijn; daarboven laat ze de oudste vallen en logt ze hoeveel. Ze staan alleen in het geheugen van de sonde en gaan dus verloren wanneer de sonde opnieuw start.

De sonde bewaart ook wat haar controles intussen vinden, en stuurt het door met het tijdstip van elke controle. Een resultaat wacht tot het tijd is voor de volgende controle van zijn monitor, hooguit een dag, en vervalt als er een nieuwer op volgt. Er wachten hooguit `PROBE_INGEST_MAX_QUEUE_SIZE` resultaten, ook die alleen in het geheugen van de sonde.

`PROBE_NAME` en `PROBE_DESCRIPTION` worden alleen gelezen door sondes die zich zelf registreren met `REGISTER_PROBE_KEY`, zoals de sondes die een zelf gehoste installatie voor elk project draait. Zo'n sonde stelt zijn naam en beschrijving bij elke start opnieuw in, dus die worden in deze variabelen gewijzigd en niet in het Admin Dashboard. Een aangepaste sonde neemt zijn naam en beschrijving over uit het dashboard.

## Probleemoplossing

### Een verbroken sonde onderzoeken

Een sonde wordt gemarkeerd als `Disconnected` wanneer zijn verzoeken aan OneUptime niet meer slagen. Het log van de sonde zegt waar elk mislukt verzoek bleef steken, dus u hoeft zelden te gissen.

Zodra de sonde OneUptime weer bereikt, kunt u hetzelfde op haar pagina lezen, zonder shell op haar host. **Recente problemen** zegt van wanneer tot wanneer ze OneUptime niet kon bereiken, hoeveel verzoeken mislukten, waar ze bleven steken en hoe haar zelftest van de verbinding verliep, en somt de waarschuwingen en fouten op die ze logde. **Opstartinstellingen** toont het omgevingsblok dat ze bij het starten afdrukte. Beide worden 24 uur getoond aan Projecteigenaren en Projectbeheerders; die van een globale sonde staan onder **OneUptime-gezondheid > Globale sondes** in het Admin Dashboard. Zolang de sonde OneUptime niet kan bereiken, kan ze niets versturen, dus lees dan haar log.

:::steps
#### Het omgevingsblok lezen dat bij het starten wordt afgedrukt

Elke sonde drukt bij het opstarten haar instellingen af, op een regel die begint met `Settings of this probe`: de OneUptime-URL die ze gebruikt, haar termijn voor verzoeken, haar proxy-instellingen, de DNS-resolvers die ze heeft overgenomen, haar versie en het besturingssysteem waarop ze draait. Haar pagina toont ze onder **Opstartinstellingen**. Voeg ze altijd toe wanneer u een probleem meldt.

#### Het foutrapport vinden

Elk mislukt verzoek aan OneUptime logt een regel met `stalledAt` en wat dat betekent. `stalledAt` is de fase waar het verzoek nooit voorbij kwam:

| `stalledAt` | Wat het betekent |
| --- | --- |
| `SocketAssignment` | Er heeft niets de machine verlaten. De socketpool was vol, of een ingestelde proxy heeft zijn CONNECT-tunnel nooit opgezet. |
| `TcpConnect` | De machine stuurde SYN en kreeg niets terug: een firewall of beveiligingsapparaat gooit pakketten weg, of de host is onbereikbaar. |
| `TlsHandshake` | TCP is verbonden, TLS kwam nooit rond. Meestal een tussenliggend apparaat dat TLS inspecteert. |
| `RequestSend` | Verbonden, maar het verzoek is nooit volledig geschreven: de andere kant stopte met lezen. |
| `WaitingForServerResponse` | Het verzoek is afgeleverd en de server stuurde niets terug. **Het netwerk van de sonde is in orde**: controleer de OneUptime-server, zijn load balancer en zijn reverse proxy. |
| `ResponseBody` | De server begon te antwoorden en bleef halverwege steken. |
| `Unknown` | De sonde kon niet vaststellen waar het verzoek bleef steken. Lees daarna de connectiviteitszelftest hieronder. |

#### De connectiviteitszelftest lezen

Na drie mislukkingen op rij test de sonde dezelfde server laag voor laag (DNS, dan TCP, dan TLS, dan een echte HTTP-rondgang) en logt elke stap met de duur ervan. De eerste stap die mislukt, is uw antwoord. Is er een proxy ingesteld, dan test de sonde de verbinding naar de proxy, want dat is de enige verbinding die hij echt maakt. De test draait hooguit eens per vijf minuten.

#### Trage verzoeken opmerken voordat ze mislukken

Verzoeken die slagen maar langer duren dan `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS`, worden gelogd met hun duur. Een sonde die verzoeken van 20 seconden begint te loggen, is op weg om de termijn van 45 seconden te overschrijden.
:::

Ook aan de serverkant van OneUptime wordt een sondeverzoek gelogd dat traag wordt beantwoord, of dat de sonde opgaf voordat er een antwoord werd gestuurd, met de id van de sonde. Die twee logs samen vertellen aan welke kant van de verbinding de fout zit.

### Een sonde loopt achter

Een sonde **Loopt achter** als haar monitoren meer dan een minuut na hun controletijd wachten, zodat ze minder vaak worden gecontroleerd dan ingesteld. De **Status** in de tabel **Aangepaste sondes** toont dan hoeveel de sonde achterloopt, bijvoorbeeld 15 minuten: zo lang heeft haar langst wachtende monitor na zijn controletijd gewacht. De pagina van de sonde zegt onder **Monitorcontroles** hetzelfde, en sinds wanneer. Voor de sondes die een zelf gehoste OneUptime zelf draait, meldt OneUptime-gezondheid in het Admin-dashboard het ook, met hoeveel en sinds wanneer. Hetzelfde geldt voor de netwerkapparaten die ze bevraagt: als die meer dan een minuut na hun bevragingstijd wachten, toont haar **Status** ook **Loopt achter**, en haar pagina toont **Bevragingen van netwerkapparaten** met hoeveel en sinds wanneer. Een apparaat dat op zijn beurt wacht, houdt dan de status van zijn monitoren in plaats van offline te gaan, en de eigenaren van de sonde krijgen één keer bericht: zie [Netwerkapparaat-monitor](/docs/monitor/network-device-monitor#eén-apparaat-tegelijk). Hoofdbeheerders krijgen bericht als een globale sonde achterloopt, en een [sondestatusmonitor](/docs/monitor/probe-status-monitor) kan een waarschuwing geven als een van de uwe achterloopt.

Een sonde kan ook achterraken doordat OneUptime haar haar werk niet geeft: de App-replica's van OneUptime weigeren de meeste werkverzoeken van sondes wegens gebrek aan capaciteit, en alle sondes raken tegelijk achter. Haar pagina zegt dat dan, en sinds wanneer, in plaats van wat er aan de sonde moet veranderen. Aan de sonde hoeft niets te veranderen, en ze haalt haar achterstand in zodra OneUptime het werk weer uitdeelt. Bij een zelf gehoste OneUptime noemt OneUptime-gezondheid in het Admin-dashboard die App-replica's en zegt wat u moet doen, te beginnen met ze opnieuw starten. Hoofdbeheerders krijgen bericht via hun [Storingsmeldingen](/docs/emails/email-providers#bericht-krijgen-als-e-mail-of-de-sondes-stoppen), en elk van die replica's schrijft een regel `Probe alarm:` in zijn log.

Een sonde controleert tot `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitoren tegelijk, 500 met de standaardinstellingen, en vraagt om meer zodra er ruimte is. Ze vraagt elke minuut op hetzelfde moment om haar monitoren, en als het afwerken van wat aan de beurt is doorloopt tot in de volgende minuut, vraagt ze vanaf dan eerder in de minuut, zodat haar monitoren nog steeds elke minuut worden gecontroleerd. Ze raakt achter als er meer monitoren aan de beurt zijn dan ze kan controleren, bijvoorbeeld als veel van hun controles doorlopen tot hun time-out. Zo haalt ze de achterstand in:

- Werk de sonde bij. Een oudere sonde vraagt maar één keer per minuut om haar monitoren, en controleert dus hoogstens `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitoren per minuut.
- Laat haar meer monitoren tegelijk controleren: verhoog `PROBE_MONITORING_WORKERS` en start de sonde opnieuw. Voor de sondes die een zelf gehoste OneUptime draait, is dat `GLOBAL_PROBE_1_MONITORING_WORKERS` in `config.env` met Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` voor de sonde met de naam uit `GLOBAL_PROBE_2_NAME`), of de `monitoringWorkers` van de sonde in de waarden van de Helm-chart.
- Geef haar meer CPU en geheugen, of draai nog een kopie met dezelfde `PROBE_ID` en dezelfde `PROBE_KEY`: de kopieën verdelen haar monitoren.

Een sonde bevraagt tot `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` netwerkapparaten tegelijk, 25 met de standaardinstellingen, en vraagt om meer zodra er ruimte is. Ze raakt ermee achter als er meer apparaten aan de beurt zijn dan ze kan bevragen, bijvoorbeeld als veel ervan niet antwoorden en hun bevragingen doorlopen tot hun time-out. Zo haalt ze de achterstand in:

- Werk de sonde bij. Een oudere sonde vraagt maar één keer per minuut om haar apparaten, en bevraagt er dus hooguit `NETWORK_DEVICE_POLL_FETCH_LIMIT` per minuut, standaard 250.
- Laat haar meer apparaten tegelijk bevragen: verhoog `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` en start de sonde opnieuw. Voor de sondes die een zelf gehoste OneUptime draait, is dat `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` in `config.env` met Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` voor de sonde met de naam uit `GLOBAL_PROBE_2_NAME`), of `networkDevicePollConcurrency` van de sonde in de waarden van de Helm-chart.
- Geef haar meer CPU en geheugen, of draai nog een kopie met dezelfde `PROBE_ID` en dezelfde `PROBE_KEY`: de kopieën verdelen haar apparaten.
- Verplaats een deel van haar apparaten naar een andere sonde.

Zolang ze achterloopt met haar apparaten, zegt haar pagina hoeveel ze er per minuut bevraagt, hoeveel ze er moet bevragen om elk apparaat zo vaak als ingesteld te bevragen, en op welke waarde je `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` op hoeveel kopieën zet om bij te blijven. De melding aan haar eigenaren zegt hetzelfde. Voor de sondes die een zelf gehoste OneUptime zelf draait, zegt OneUptime-gezondheid in het Admin-dashboard wat je moet instellen.

### Wanneer een sonde haar internettoegang verliest

Een sonde die het internet bereikt, controleert bij het starten en elke tien minuten of dat nog zo is: ze vraagt google.com, facebook.com, microsoft.com, youtube.com en apple.com op via HTTPS, via haar proxy-instellingen. Bereikte ze een ervan en bereikt ze er nu geen enkele meer, dan is ze haar weg naar buiten kwijt (een gewijzigde firewall of proxy, een DNS-resolver die op haar host faalt, een storing van een NAT-gateway), en mislukt daardoor elke controle van een openbaar adres. De sonde doet dan het volgende:

- ze logt één regel die dat zegt, en geeft wanneer en waarom door wanneer ze zich meldt: OneUptime-gezondheid in het Admin Dashboard noemt haar, en de pagina van een aangepaste sonde zegt het onder **Internettoegang**;
- ze houdt de resultaten van haar mislukte controles van openbare adressen vast tot ze de sites weer bereikt, zoals de sondes van OneUptime Cloud doen, zodat hun monitoren hun status houden in plaats van allemaal tegelijk uit te vallen. Een mislukte controle vraagt de sites opnieuw op, dus het vasthouden begint bij de eerste. Controles van privéadressen (RFC 1918-, CGNAT- en IPv6-unique-local-adressen, namen van één label, namen die eindigen op `.local` of `.internal`, en namen die naar zulke adressen worden omgezet) worden nog wel gemeld, net als elke keer dat Monitor testen wordt uitgevoerd. Ook mislukte controles van een synthetische of Custom Code-monitor worden vastgehouden, als alle adressen die in het script staan openbaar zijn.

Stel `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` in om elke mislukte controle te melden zoals die is. Een sonde die sinds het starten geen van deze sites heeft bereikt, zoals een sonde in een air-gapped netwerk, houdt nooit een resultaat vast: ze meldt elke controle zoals ze altijd deed.

Stel in een netwerk dat van het internet wordt afgehouden `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` in, zodat uw firewall geen pogingen ziet om deze sites te bereiken. De sonde vraagt er dan geen enkele op: niet bij het starten, niet elke tien minuten en niet na een mislukte controle. Ze probeert ook de mailservers van Google, Microsoft en Apple niet, zoals een sonde die niet kan pingen doet wanneer een mailserver op het internet niet antwoordt op poort 25. Ze meldt elke mislukte controle zoals die is, en de pagina van een aangepaste sonde zegt **Controle uitgeschakeld** onder **Internettoegang**.

Voor de sondes die een zelf gehoste OneUptime draait, stelt u met Docker Compose `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` in `config.env` in (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` voor de sonde met de naam uit `GLOBAL_PROBE_2_NAME`) en voert u `npm start` uit, of u stelt `probes.<name>.holdResultsWhenOffline: false` in de waarden van de Helm-chart in en voert `helm upgrade` uit. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` en `probes.<name>.internetAccessCheckEnabled: false` zetten de controle op dezelfde manier uit.

Wanneer meer dan één sonde dezelfde monitoren controleert, noemt OneUptime ook een sonde die laat mislukken wat de andere laten slagen: meer dan 80% van haar controles van minstens 10 monitoren die een andere sonde in de afgelopen 10 minuten online zag. OneUptime-gezondheid zegt dat, en de pagina van een aangepaste sonde onder **Andere sondes**.

### Testen vanuit de sonde

Een sonde kan andere adressen bereiken en andere namen vinden dan je computer. Deze opdrachten, uitgevoerd in de container van de sonde, laten zien wat de sonde ziet:

| Opdracht | Wat die laat zien |
| --- | --- |
| `ping -c 3 <address>` | Of een adres op een ping antwoordt. |
| `traceroute <address>` | De route naar een adres. |
| `oneuptime lookup <name>` | De adressen van een naam, zoals de controles van de sonde ze vinden. |
| `oneuptime lookup <address>` | De naam van een adres, volgens elk van de DNS-servers van de sonde. Netwerkscans noemen hosts naar deze naam. |
| `oneuptime in-container fetch <URL>` | De HTTP-status waarmee een URL antwoordt, of waarom die niet antwoordt. |
| `oneuptime in-container date` | De klok van de sonde. |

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

Sondes van vóór 19.1 hebben `nslookup` in plaats van `oneuptime lookup`.

De image van de sonde heeft geen shell en geen andere hulpmiddelen. Start om je eigen te gebruiken een container die het netwerk van de sonde deelt:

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

### Andere problemen

:::details De sonde stopt meteen na het starten
Haar log noemt wat er ontbreekt: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` of `PROBE_ID is not set`. Zijn alle drie ingesteld, maar horen de ID en sleutel niet bij een sonde, dan weigert OneUptime ze en stopt de sonde meteen, met het antwoord van OneUptime in haar log: `No probe has this ID and key`. Kopieer de ID en sleutel opnieuw met **ID en sleutel tonen**.

Is de ID die van een sonde, maar is de sleutel niet haar sleutel, dan zegt de pagina van de sonde dat ook, onder haar verbindingsstatus: wanneer de sonde voor het laatst is geweigerd, en vanaf welk adres, gedurende 24 uur.
:::

:::details De sonde is gestart terwijl OneUptime niet bereikbaar was
Ze blijft het proberen, en maakt verbinding zodra OneUptime antwoordt: 30 seconden na de eerste mislukking, daarna ongeveer één keer per minuut. Elke mislukking wordt gelogd met wat er misging en wanneer de sonde het opnieuw probeert, beginnend met `Failed to register probe`. Tot ze verbinding heeft, antwoordt `/status/ready` dat ze nog niet is geregistreerd.
:::

:::details De sonde staat op Verbinding verbroken nadat haar host opnieuw is opgestart
Ze is gestart zonder herstartbeleid, dus ze bleef gestopt. Start haar met `docker start oneuptime-probe` en geef haar daarna het beleid met `docker update --restart unless-stopped oneuptime-probe`, zodat ze na de volgende herstart vanzelf start.
:::

:::details De sonde werkte totdat iemand zijn sleutel opnieuw instelde
**Sondesleutel opnieuw instellen**, op de pagina van de sonde, maakt een nieuwe sleutel en de oude werkt meteen niet meer. Kopieer de nieuwe sleutel met **ID en sleutel tonen**, stel hem in als `PROBE_KEY` en start de sonde opnieuw.

Tot die tijd zegt de pagina van de sonde dat onder haar verbindingsstatus: wanneer de sonde voor het laatst is geweigerd, vanaf welk adres, en dat de sleutel die ze stuurt de sleutel is die ze vóór het opnieuw instellen had.
:::

:::details Een zelf gehoste globale sonde staat er twee keer, en de oude blijft op Verbinding verbroken
Een globale sonde wordt alleen aan haar sleutel herkend. Gestart met een nieuwe sleutel, registreert ze zich als een nieuwe globale sonde met dezelfde naam, en elke monitor blijft op de oude, die op **Verbinding verbroken** blijft staan. Dat gebeurt wanneer de sleutel opnieuw wordt gegenereerd, bijvoorbeeld door de Helm-chart onder Argo CD of `helm template` zonder `gitops: argocd`. Het log van de server noemt dan de nieuwe sonde en zegt wat u moet doen. OneUptime verplaatst de monitoren nooit uit zichzelf: iedereen met `REGISTER_PROBE_KEY` kan een sonde met elke naam registreren, dus een naam bewijst niets. Nieuwe monitoren krijgen geen globale sonde meer die langer dan een dag op **Verbinding verbroken** staat.

Om de monitoren weer te laten controleren, doet u een van deze dingen in het Admin Dashboard, onder **Instellingen > Globale sondes**:

- Geef de sonde haar oude sleutel terug. Kies **ID en sleutel tonen** op de oude rij, stel die sleutel in als `PROBE_KEY` van de sonde (de `key` van de sonde in de waarden van de Helm-chart, of `GLOBAL_PROBE_1_KEY` in `config.env`), start de sonde opnieuw en verwijder daarna de nieuwe rij.
- Of kies **Monitoren verplaatsen** op de oude rij en kies de nieuwe sonde. Elke monitor van de oude sonde, in elk project, gaat in één stap naar de nieuwe. Een monitor die al op beide draait, houdt beide. Verwijder daarna de oude rij.

Zet de sleutel vast zodat hij niet meer verandert: stel met de Helm-chart de `key` of `existingSecret` van de sonde in, of `gitops: argocd` (zie [Argo CD en `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template) van de chart).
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
