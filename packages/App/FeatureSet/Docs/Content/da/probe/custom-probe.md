# Brugerdefinerede sonder

En brugerdefineret sonde er en lille agent, som du kører i dit eget netværk. Den tjekker de monitorer, du føjer den til, for eksempel interne websteder, API'er og servere bag din firewall, og sender resultaterne til OneUptime. Den åbner kun udgående forbindelser over HTTPS, så intet i dit netværk behøver at tage imod forbindelser fra internettet. Se [Hvilken skal jeg bruge?](/docs/introduction/which-one#sonde-agent-collector-eller-runner) for at vælge mellem en sonde, en agent, en collector og en Runner.

:::cards
- [Sådan virker det](#sådan-virker-det): Hvad sonden gør, og hvordan OneUptime ved, at den kører.
- [Installér en sonde](#installér-en-sonde): Opret den i OneUptime, kør den med Docker, Docker Compose eller Kubernetes, og føj den til monitorer.
- [Miljøvariabler](#miljøvariabler): Hver indstilling, sonden læser, med standardværdien.
- [Undersøg en afbrudt sonde](#undersøg-en-afbrudt-sonde): Find ud af, hvor sondens forespørgsler til OneUptime går i stå.
:::

## Sådan virker det

```mermaid title="Hvad en brugerdefineret sonde gør"
sequenceDiagram
    participant P as Brugerdefineret sonde
    participant O as OneUptime
    P->>O: Jeg kører<br/>(hvert minut)
    P->>O: Hvilke af mine overvågninger<br/>skal tjekkes nu?
    O-->>P: De overvågninger,<br/>der skal tjekkes
    Note over P: Tjekker hver enkelt<br/>i dit netværk
    P->>O: Send resultaterne
    Note over O: Opdaterer status, åbner<br/>hændelser eller alarmer
```

- **Sonden forbinder udad.** Hver forespørgsel går fra sonden til `ONEUPTIME_URL` over HTTPS. Intet udefra behøver at kunne nå sonden.
- **Den tjekker kun sine egne overvågninger.** Sonden spørger OneUptime om de monitorer, den er føjet til, tjekker hver enkelt, når det er tid, og sender resultatet tilbage. OneUptime afgør ud fra resultaterne, om en monitor status ændres.
- **OneUptime holder øje med, at den kører.** Hver forespørgsel fra sonden tæller som et livstegn, og sonden sender mindst én i minuttet. Efter cirka tre minutter uden nogen viser sonden **Afbrudt**, og dens ejere får besked. Har en sonde ingen ejere, får Projektejere besked. For at blive kaldt ud som ved ethvert nedbrud, med én hændelse, indtil sonden er tilbage, skal du tilføje en [sondestatusmonitor](/docs/monitor/probe-status-monitor): **Overvåg denne sonde** på sondens side opretter en.

## Før du begynder

- **Growth-planen, på OneUptime Cloud.** Den kræves for at oprette en sonde. En selvhostet installation har ingen plangrænser.
- **Tilladelse til at oprette sonder.** Projektejere, Projektadministratorer og Projektmedlemmer har den, og det har alle andre også, hvis deres rolle tillader at oprette sonder.
- **En maskine i det netværk, du vil overvåge.** Den skal have Docker, Docker Compose eller Kubernetes, en rute til de tjenester, sonden skal tjekke, og udgående HTTPS til `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Installér en sonde

:::steps
### Opret sonden

Åbn **Monitorer → Indstillinger → Sonder**, og klik på **Opret Sonde**. Giv den et **Navn** og en **Beskrivelse**: begge er påkrævede. **Flere felter** rummer **Sondelogo**, **Tilføj til nye monitorer**, som får hver ny monitor til at starte med denne sonde valgt, og **Etiketter**.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

### Kopiér dens ID og nøgle

Sonden skal bruge sit ID og sin nøgle for at forbinde. For at kopiere dem skal du åbne sondens menu i tabellen **Brugerdefinerede sonder** og vælge **Vis ID og nøgle**. Alle, der kan se tabellen, kan kopiere en sondes ID; dens nøgle vises kun for Projektejere og Projektadministratorer, som ser **Vis ID og nøgle**, hvor de andre ser **Vis ID**.

Projektejere og Projektadministratorer kan også klikke på sonden: kortet **Set up your Custom Probe** på dens side viser Docker-kommandoen med ID og nøgle allerede udfyldt.

### Kør sonden

Kør den på den valgte maskine med sondens ID og nøgle. Hvis du selv hoster OneUptime, så sæt `ONEUPTIME_URL` til din installations URL i stedet for `https://oneuptime.com`.

Hver OneUptime leverer installationsscriptet fra sin egen udgivelse: kommandoen nedenfor henter det fra `https://oneuptime.com`, så på en selvhostet OneUptime erstatter du det med din egen URL. Installationsscriptet gemmes først som `install.sh`, så du kan læse det, før du kører det.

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

Start den derefter med `docker compose up -d`.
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

Anvend den derefter med `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

Med værtsnetværk (`--network host`, `network_mode: host`) bruger sonden værtens eget netværk, IPv6 inklusive. Læs [Overvåg IPv6-destinationer](#overvåg-ipv6-destinationer), før du kører den uden værtsnetværk.

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

Uden værtens netværk, som i Kubernetes-Deployment ovenfor eller med Docker på et bridgenetværk, forlader sondens kontroller maskinen fra værtens egen adresse, som sonden ikke kan se inde fra sin container. `PROBE_HOST_IP_ADDRESSES` fortæller den adressen, så [Sikkerhedshændelser](/docs/telemetry/security-events) genkender sondens forespørgsler, opdagelser og monitortjek som dens eget arbejde. Kubernetes-Deployment sætter den fra `status.hostIPs`, som rummer begge adresser på en dual-stack-node; på Kubernetes ældre end 1.29 bruger du `status.hostIP`. På et Docker-bridgenetværk angiver du selv værtens adresse, f.eks. `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### Tjek, at den forbinder

Inden for et minut eller to viser sondens **Status** i tabellen **Brugerdefinerede sonder** **Forbundet**. Viser den stadig **Afbrudt**, står årsagen i sondens log: se [Undersøg en afbrudt sonde](#undersøg-en-afbrudt-sonde).

### Lad sonden tjekke en monitor

En sonde tjekker kun de monitorer, den er føjet til. En ny monitor vælger sine sonder i trinnet **Sonder og interval** i **Opret monitor**. For en eksisterende monitor skal du åbne den og gå til **Konfiguration → Sonder og interval**. Siden har tre kort:

- **Overvågningsinterval**: hvor ofte hver af overvågningens sonder tjekker den. Vælg et interval, og det gemmes med det samme. Syntetiske, Custom Code- og SSL-certifikatovervågninger tilbydes hvert 5. minut eller sjældnere; en overvågning, der allerede har et kortere interval eller en tidsplan sat via API'et, beholder den og viser den på listen.
- **Sonder**: klik på **Tilføj sonde**, og vælg din brugerdefinerede sonde. For at en sonde holder op med at tjekke denne monitor skal du slå den fra med **Rediger** i rækkens menu eller slette rækken.
- **Sondeenighed**: hvor mange af monitorens sonder der skal se det samme resultat, før dens status ændres, skrevet ind i sætningen "Skift denne overvågnings status, når ... sonder er enige". Lad feltet stå tomt for dem alle. Kun sonder, der er slået til og forbundet, er med, så et højere tal betyder også dem alle. Tallet gemmes, når du forlader feltet eller trykker på **Enter**.

Monitorer, som sonder ikke tjekker (Manuel, Indgående anmodning, Indgående e-mail, Server, Netværksenhed og telemetrimonitorerne), har ingen side Sonder og interval.
:::

> [!TIP]
> En sonde, der skal tjekke private adresser som `http://10.0.0.5/health`, skal have `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Sonder afviser private adresser, indtil du tillader dem: se [Adgang til privat netværk](/docs/self-hosted/private-network-access). Hvis du ikke har brug for passiv Syslog- eller flow-indsamling på værtsporte, kan du sætte `PROBE_SYSLOG_RECEIVER_ENABLED=false` og `PROBE_NETFLOW_RECEIVER_ENABLED=false` (eller bruge din servers `/install/probe`-script, som slår dem fra som standard).

## Opdater en sonde

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Kør derefter kommandoen fra [Kør sonden](#kør-sonden) igen.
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

Sondens side viser den version, den kører, under **Sondestatus**. En sonde ældre end 17.1.0 kan ikke generere koderne til en [engangskodehemmelighed](/docs/monitor/monitor-secrets#log-ind-med-en-engangskode): dens side siger det, og det gør formularen for en monitor, den kontrollerer, også. Det samme gælder en sonde, der er for gammel til at sende en API-monitors anmodningstekst, når den er et JSON-array, en enkelt værdi eller tekst.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

Når en sonde kommer en hovedversion eller mere bagud for OneUptime, får dens ejere besked én gang, med det, den mangler, og et link til dette afsnit; en sonde uden ejere giver Projektejerne besked. De får først besked igen, når den kommer bagud for en senere hovedversion, eller når den kommer bagud igen efter at være blevet opdateret. Hver person vælger, hvordan de hører om det, med **Sonde en hovedversion bagud** under **Brugerindstillinger → Notifikationsindstillinger**: fra start via e-mail. En sonde, der kun er bagud med mindre versioner, viser det på sin side, og ingen får besked.

## Hvad en sonde sender, når den melder sig

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| Felt | Sendes | Hvad OneUptime gør med det |
| --- | --- | --- |
| `probeVersion` | Med hver forespørgsel | Gemmer den version, sonden kører. Dens side og **Brugerdefinerede sonder** viser, når den er ældre end OneUptime, og dens ejere får besked én gang, når den kommer en hovedversion bagud. |
| `probeCapabilities` | Med hver forespørgsel | Giver sonden kun det arbejde, den kan udføre. Et tjek, der kræver en nyere sonde, mislykkes med en sætning om at opdatere den. |
| `probeInterfaceAddresses` | Én gang i minuttet | Gemmer adresserne på sondens netværksgrænseflader og dem, `PROBE_HOST_IP_ADDRESSES` giver den. [Sikkerhedshændelser](/docs/telemetry/security-events) genkender ud fra dem sondens egne forespørgsler, opdagelser og monitortjek i dine netværksflows, og blokeringslisten blokerer dem aldrig. Loopback-, link-local- og multicastadresser udelades. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime gemmer også den adresse, sonden melder sig fra, sådan som OneUptime ser den: dit netværks NAT, hvis det har en. Sondens side viser begge under **Sondestatus**, som **Meldeadresse** og **Grænsefladeadresser**, for alle, der kan læse sonden, og ingen af dem for en sonde, der endnu ikke har meldt sig.

Det, en sonde siger om sine egne adresser, er dens ord, og enhver med dens nøgle kunne angive en hvilken som helst adresse. Derfor lægger Sikkerhedshændelser aldrig trafik til side alene på grund af adressen: hver vært og port, den nåede, skal også være en, sonden er sat til at nå, og alt ud over det rapporteres med sondens navn.

## Forbind gennem en proxy

Hvis sonden skal gennem en proxy for at nå OneUptime eller de websteder, den tjekker, så giv den proxyens adresse:

| Variabel | Hvad den gør |
| --- | --- |
| `HTTPS_PROXY_URL` | Proxyen til HTTPS-adresser, herunder OneUptime selv og de fleste websteder. |
| `HTTP_PROXY_URL` | Proxyen til almindelige HTTP-adresser. |
| `NO_PROXY` | Værter, som sonden når direkte, adskilt af kommaer. |

Skriv en proxys adresse som `http://proxy.example.com:8080`, eller som `http://username:password@proxy.example.com:8080`, når den beder om brugernavn og adgangskode. De fleste proxyer håndterer begge slags adresser, så sæt begge variabler til den samme URL.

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

Hvad der går gennem proxyen:

- **Sondens egne forespørgsler til OneUptime.**
- **Overvågningers HTTP-tjek**: Website-, API-, Ekstern statusside-, Custom Code-, SSL-certifikat-, syntetiske og domænemonitorer. SSL-certifikat- og syntetiske monitorer bruger `HTTPS_PROXY_URL`, eller `HTTP_PROXY_URL`, når kun den er sat.
- **Ikke de andre tjek.** Ping, Port, DNS, SNMP og de andre tjek, der ikke er HTTP, forbinder direkte.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

## Overvåg IPv6-destinationer

En sonde kan kun overvåge en IPv6-destination, hvis dens eget netværk har IPv6:

- **Docker med `--network host`, eller Compose med `network_mode: host`** (opsætningerne ovenfor): sonden deler værtens netværk, så den har IPv6 præcis, når værten har det.
- **Et Docker-bridgenetværk** (det, du får uden værtsnetværk): ingen IPv6, medmindre IPv6 er slået til for netværket (se nedenfor).
- **Kubernetes**: pods har kun IPv6 i en dual-stack- eller ren IPv6-klynge.

For at tjekke det skal du pinge en offentlig IPv6-adresse inde fra sonden:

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

`1 received` betyder, at sonden kan nå IPv6-destinationer. Har sonden ingen brugbar IPv6, fejler `ping` med det samme, og fejlen siger hvorfor:

| Fejl | Hvad den betyder |
| --- | --- |
| `Network is unreachable` | Sondens netværk har ingen IPv6-rute: et Docker-bridgenetværk uden IPv6, en Kubernetes-klynge med kun IPv4 eller en vært uden IPv6-forbindelse. |
| `Cannot assign requested address` | IPv6 er slået fra i sondens netværksnavnerum. Tjek `net.ipv6.conf.all.disable_ipv6` og `net.ipv6.conf.lo.disable_ipv6`: `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` inde i sonden udskriver `1`, når det er slået fra. Med værtsnetværk er det værtens indstillinger. |
| `Address family not supported by protocol` | Kernen blev startet med `ipv6.disable=1`, så maskinen har slet ingen IPv6. Fjern det fra kernens kommandolinje og genstart, eller kør sonden på en anden maskine. |

I alle tilfældene blev intet sendt til destinationen, så sonden kan ikke vide, om den er oppe. Tjekket fejler alligevel, men en Ping-monitor fejlårsag nævner sonden i stedet for at sige, at destinationen ikke svarede:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

Netværksstien, der registreres med fejlen, siger `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Ret sondens netværk, eller flyt monitoren til en sonde, der har IPv6.

### IPv6 uden værtsnetværk

Hvis du ikke kan bruge værtsnetværk, så tilknyt sonden et Docker-netværk med IPv6 slået til. Værten selv skal stadig have IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 og nyere vælger et IPv6-undernet til netværket og maskerer sondens udgående IPv6 bag værtens adresse. Ældre versioner skal have et eksplicit IPv6-undernet (for eksempel `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) og `"ip6tables": true` med `"experimental": true` i `/etc/docker/daemon.json`. Med Docker Compose skal du fjerne `network_mode: host` og sætte `enable_ipv6: true` på sondens netværk.

## NetBIOS-navneopslag i discovery-scanninger

En [netværks-discovery-scanning](/docs/monitor/network-device-monitor) med **Slå Windows-navne op (NetBIOS)** slået til sender NetBIOS-navneforespørgsler (NBSTAT) fra sonden til hver vært uden SNMP-systemnavn. For scanninger, der bruger det, skal du tillade denne trafik:

- **Hvilke værter der spørges:** fundne værter, der hverken har et SNMP-systemnavn eller et reverse-DNS-navn (PTR), og kun på private adresser (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) eller carrier-grade NAT-adresser (`100.64.0.0/10`). Offentlige adresser spørges aldrig, og en vært, hvis reverse-DNS-opslag fra sonden gav et navn, får aldrig en forespørgsel. En vært, hvis opslag fejlede, fik timeout eller blev sprunget over, da opslagenes tidsbudget slap op, kan stadig blive spurgt, selv om den har en PTR-post.
- **Udgående:** UDP fra én midlertidig (tilfældig, høj) kildeport på sonden til UDP-port 137 på de værter. Proxyindstillingerne ovenfor gælder ikke for den.
- **Indgående:** svarene, fra UDP-port 137 på hver vært tilbage til den midlertidige port. En stateful firewall tillader dem automatisk. Uden dem bliver værterne ved med at blive navngivet efter deres IP-adresse.

Opslaget kræver ingen ekstra container-capability og virker fra Kubernetes' pod-netværk. Det spørger højst 2.000 værter pr. scanning (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` hæver det til 4.000), sender hver vært uden svar én forespørgsel mere, fordeler forespørgslerne med cirka 100 pr. sekund og stopper ved en tidsgrænse, der er afpasset efter det arbejde - cirka 54 sekunder for et fuldt opslag af 2.000 værter, og aldrig mere end to minutter. Globale sonder sender aldrig NetBIOS-forespørgsler, uanset hvad scanningen siger, så kør scanninger, der skal bruge NetBIOS-navne, fra en brugerdefineret sonde. Indstillingen er slået til for nye scanninger. NBSTAT-forespørgsler til mange værter kan udløse regler for indtrængningsdetektion, så slå den fra på scanninger af netværk, hvor det betyder noget, eller giv dit sikkerhedsteam besked først.

## Miljøvariabler

Sonden læser sine indstillinger fra sit miljø, når den starter: ændr en, og genstart så sonden. Et tal, som sonden ikke kan læse, eller som ligger uden for det interval, en variabel tillader, ignoreres, og standardværdien bruges; grænserne for pakkeopsamling trækkes i stedet ind i deres interval.

### Påkrævede

| Variabel | Hvad den er |
| --- | --- |
| `PROBE_KEY` | Sondens nøgle, fra **Vis ID og nøgle**. Uden den stopper sonden ved start. |
| `PROBE_ID` | Sondens ID, fra **Vis ID og nøgle**. Uden det stopper sonden ved start. |
| `ONEUPTIME_URL` | Hvor OneUptime er: `https://oneuptime.com` eller din egen installations URL. Uden den stopper sonden ved start. |

### Tjek af monitorer

| Variabel | Standard | Hvad den gør |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Hvor mange portioner af monitorer sonden tjekker ad gangen. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Hvor mange monitorer der er i en portion. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Nye forsøg efter det første forsøg på et mislykket tjek, brugt når et trin ikke angiver sit eget antal, altså op til 4 forsøg. `0` slår nye forsøg fra. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Frist for at tjekke én monitor, hvorefter tjekket opgives og prøves igen i næste cyklus. Standarden vokser, når tidsgrænsen for syntetiske scripts hæves, så et script aldrig afbrydes. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgrænse for syntetiske monitorers scripts, i millisekunder. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Sæt til `true` for at køre Chromium i syntetiske monitorer inde i sin egen sandkasse. Slå den kun til, når sondens container kører med en seccomp-profil, der tillader sandkassen, som Playwrights: uden en kan Chromium ikke starte. Så længe den er slået fra, logger sonden en advarsel ved opstart. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Maksimalt antal syntetiske monitorkørsler, der venter på en ledig browserplads på denne sonde, før den stopper med at hente flere, minimum 1. Som standard fire gange sondens syntetiske samtidighed (mindst 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgrænse for Custom Code-monitorers scripts, i millisekunder. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Sæt til `true`, så Website-, API-, Ekstern statusside- og Custom Code-monitorer på denne sonde må nå private adresser. Se [Adgang til privat netværk](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | SSL-certifikat-, Website- og API-monitorer på denne sonde spørger et certifikats udsteder, om den har tilbagekaldt certifikatet, som browsere gør. Sæt til `false` for at holde op med at spørge, for eksempel på en sonde uden internetadgang. En udsteder, sonden ikke kan nå, regnes aldrig som en tilbagekaldelse: sonden venter nogle sekunder på hver responder, den ikke kan nå, cirka én gang hvert 5. minut. Se [SSL-certifikat-monitor](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Hukommelse i megabyte, som denne sonde gemmer lister over tilbagekaldte certifikater (CRL'er) i, minimum 1. Hver CRL gemmes til udstederens næste opdatering, højst en time, og hentes derefter kun igen, hvis den er ændret. Hvis de CRL'er, dine monitorer bruger, ikke kan være der, henter sonden nogle af dem, før det er tid, og logger en advarsel højst én gang i timen. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Hvor mange netværksenheder sonden poller ad gangen. Hæv den for en sonde, der poller mange enheder. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Maksimalt antal traceroutes sonden kører samtidig efter fejlede netværksmonitortjek, fra 1 til 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

De grænser, en syntetisk monitor kører inden for (hvor mange ad gangen, deres hukommelse og deres disk), står på siden [Syntetisk monitor](/docs/monitor/synthetic-monitor).

### Kommunikation med OneUptime

| Variabel | Standard | Hvad den gør |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | ingen | Proxyindstillingerne: se [Forbind gennem en proxy](#forbind-gennem-en-proxy). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Frist for hver forespørgsel, sonden sender til OneUptime. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Log en advarsel for forespørgsler til OneUptime, der er langsommere end dette. |
| `PROBE_HOST_IP_ADDRESSES` | ingen | Værtens IP-adresser, adskilt af kommaer, for en sonde uden værtens netværk: angivet ved siden af sondens egne, hver gang den melder sig. Se [Kør sonden](#kør-sonden). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Maksimum antal kontrolresultater, sonden samler i én batchforespørgsel til OneUptime, fra 1 til 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Maksimal ventetid i millisekunder, før sonden sender en delvis batch med kontrolresultater, fra 0 til 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Maksimum antal usendte kontrolresultater i hukommelsen på sonden, mens OneUptime har travlt, fra 1 til 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Maksimum antal netværksenhedspollinger, sonden samler i én batchforespørgsel til OneUptime, fra 1 til 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Maksimal ventetid i millisekunder, før sonden sender en delvis batch med netværksenhedspollinger, fra 0 til 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Maksimum antal usendte netværksenhedspollinger i hukommelsen på sonden, mens OneUptime har travlt, fra 1 til 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#hvad-en-sonde-sender-når-den-melder-sig). |

### Netværks-discovery

| Variabel | Standard | Hvad den gør |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 minutter) | Frist for én netværks-discovery-runde, hvorefter den opgives, og scanningen meldes som fejlet. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | Hvor ofte en igangværende discovery-runde uploader de værter, den har fundet indtil nu, så en lang scanning viser fremskridt, og dens enheder kan importeres, før den er færdig. Mindst `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Fast antal adresser, en discovery-runde afsøger ad gangen. Lad den være tom (eller `0`) for at afpasse den efter scanningens mål, hvilket er det, du vil, medmindre sondens container er usædvanlig lille eller usædvanlig stor. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Tidsgrænse i millisekunder for at slå reverse-DNS-navne (PTR) op for de værter, en runde fandt. Se nedenfor. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Hvor mange værter én scannings NetBIOS-opslag må spørge. Se nedenfor. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Højeste antal uafhængige discovery-scanninger, der kører samtidig på denne sonde, fra 1 til 16. Se nedenfor. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: lad den være tom (eller `0`) for at afpasse grænsen efter antallet af værter: 60 sekunder for op til cirka 860 værter, voksende til højst 10 minutter. Du kan sætte den fra 1000 til 1200000. Værter, som opslagene ikke når i tide, får intet reverse-DNS-navn (de vises med IP-adresse, medmindre SNMP eller NetBIOS navngiver dem), og scanningens statusbesked siger, hvor mange der blev misset. Et opslag, der får timeout eller fejler, prøves igen én gang, så længe grænsen rækker, idet hver af sondens navneservere spørges på skift. Hæv den for et stort netværk bag en langsom DNS-server.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: for scanninger med NetBIOS-navne slået til spørger opslaget hver vært uden SNMP-systemnavn, værter uden reverse-DNS-navn først. Lad den være tom (eller `0`) for at beholde den indbyggede grænse på 2.000; du kan sætte den fra 1 til 4000. Værter over grænsen spørges ikke, og scanningens statusbesked siger hvor mange. Hæver du den, bliver opslaget også længere (tidsgrænsen afpasses efter den: cirka 104 sekunder ved 4.000 værter), og der kommer flere NBSTAT-datagrammer på netværket, som regler for indtrængningsdetektion holder øje med.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: sonden ser efter endnu en ventende scanning hvert minut, så længe der er kapacitet, så en lang scanning ikke blokerer alle de andre. Når alle pladser er optaget, venter yderligere scanninger, til en plads bliver ledig. Hver scanning har sin egen værtssamtidighed, så ressourceforbruget vokser med begge indstillinger; sænk den ene af grænserne for små containere. Sæt den til 1 for at køre scanninger efter hinanden.

Opgradér OneUptime-serveren, før du opgraderer brugerdefinerede sonder til at bruge samtidig discovery. Serveren skal kunne udelukke scanninger, som sonden stadig kører, så redigering af en kørende scanning sikkert sætter dens nye konfiguration i kø. Når du forbinder en opdateret sonde til en ældre server, så sæt `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1`, indtil serveren er opgraderet.

### Pakkeopsamling

| Variabel | Standard | Hvad den gør |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | fra | Sæt til `true`, så personer med tilladelsen kan starte pakkeopsamlinger på denne sonde fra dashboardet. Opsamlinger kræver også værtsnetværk og capability'en `NET_RAW`. Se [Pakkeopsamling](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | Den længste pakkeopsamling, denne sonde kører, fra 5 til 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | Den største opsamlingsfil, denne sonde laver, fra 1 til 25. |

### Hvad sonden lytter på

En sonde laver kun udgående forbindelser, medmindre du slår en lytter til eller beholder en, der er slået til som standard:

| Lytter | Indstilling | Standard | Læs mere |
| --- | --- | --- | --- |
| Indgående anmodninger og heartbeats | `PROBE_INGRESS_PORT` | Fra | [Indgående anmodning ingress](/docs/probe/incoming-request-ingress) |
| SNMP-traps | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Til, UDP 162 | [Netværksenheds-monitor](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | Til, UDP og TCP 5140 | [Netværksbegivenheder](/docs/monitor/network-events) |
| NetFlow, IPFIX og sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | Til, UDP 2055, 4739 og 6343 | [Netværkstrafik](/docs/monitor/network-traffic) |
| Sundhedstjek | `PORT` | Til, TCP 3874 | `/status/live` og `/status/ready` |

I en container kan en port kun nås fra andre maskiner med værtsnetværk, eller når du publicerer den.

Syslog-modtageren videresender højst `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` beskeder i minuttet, `600` som standard. Derover videresender den stadig de beskeder, den læser som netværksbegivenheder, op til lige så mange igen, kasserer resten og logger, hvor mange den kasserede.

`PROBE_NAME` og `PROBE_DESCRIPTION` læses kun af sonder, der selv registrerer sig med `REGISTER_PROBE_KEY`, som de sonder, en selvhostet installation kører for alle projekter. En brugerdefineret sonde henter sit navn og sin beskrivelse fra dashboardet.

## Fejlfinding

### Undersøg en afbrudt sonde

En sonde markeres `Disconnected`, når dens forespørgsler til OneUptime ikke længere lykkes. Sondens log siger, hvor hver mislykket forespørgsel gik i stå, så du sjældent behøver at gætte.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Læs miljøblokken, der udskrives ved start

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### Find fejlrapporten

Hver mislykket forespørgsel til OneUptime logger en blok med `stalledAt` og `whatThisMeans`. `stalledAt` er den fase, forespørgslen aldrig kom forbi:

| `stalledAt` | Hvad det betyder |
| --- | --- |
| `SocketAssignment` | Intet forlod maskinen. Socket-puljen var fyldt op, eller en konfigureret proxy fik aldrig sin CONNECT-tunnel op. |
| `TcpConnect` | Maskinen sendte SYN og fik intet tilbage: en firewall eller et sikkerhedsudstyr smider pakker væk, eller værten kan ikke nås. |
| `TlsHandshake` | TCP forbandt, TLS blev aldrig færdig. Som regel en mellemboks, der inspicerer TLS. |
| `RequestSend` | Forbundet, men forespørgslen blev aldrig skrevet helt: den anden ende holdt op med at læse. |
| `WaitingForServerResponse` | Forespørgslen blev leveret, og serveren sendte intet tilbage. **Sondens netværk er i orden**: tjek OneUptime-serveren, dens load balancer og dens reverse proxy. |
| `ResponseBody` | Serveren begyndte at svare og gik i stå undervejs. |
| `Unknown` | Sonden kunne ikke se, hvor forespørgslen gik i stå. Forbindelsens selvtest nedenfor er det næste, du skal læse. |

Den samme blok rapporterer også `deadlineOverrunInMs`. Tog en frist på 45000ms meget længere end 45000ms i virkelig tid, var selve sondeprocessen blokeret: tjek `probeProcess.eventLoopMaxDriftInMs` i blokken, før du undersøger netværket.

#### Læs forbindelsens selvtest

Efter tre fejl i træk tester sonden den samme server ét lag ad gangen (DNS, så TCP, så TLS, så en rigtig HTTP-rundtur) og logger hvert trin med dets tid. Det første trin, der fejler, er dit svar. Når der er konfigureret en proxy, tester sonden strækningen til proxyen, for det er den eneste strækning, den faktisk laver. Testen kører højst én gang hvert femte minut.

#### Hold øje med langsomme forespørgsler, før de fejler

Forespørgsler, der lykkes, men tager længere end `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS`, logges med deres tid. En sonde, der begynder at logge forespørgsler på 20 sekunder, er på vej til at overskride fristen på 45 sekunder.
:::

På OneUptime-serverens side logges også en sondeforespørgsel, der besvares langsomt, eller som sonden opgav, før der blev sendt et svar, med sondens id. Disse to logs tilsammen fortæller, hvilken side af forbindelsen fejlen ligger på.

### En sonde er bagud

En sonde er **Bagud**, når dens monitorer venter mere end et minut efter deres tjektidspunkt, så de tjekkes sjældnere end indstillet. Dens **Status** i tabellen **Brugerdefinerede sonder** viser så, hvor langt bagud den er, for eksempel 15 minutter: så længe har dens monitor, der har ventet længst, ventet efter sit tjektidspunkt. Dens side siger det samme under **Monitortjek**, og siden hvornår. For de sonder, som en selvhostet OneUptime selv kører, siger OneUptime-tilstand i Admin-dashboardet det også, med hvor langt bagud og siden hvornår. Det samme gælder de netværksenheder, den poller: Når de venter mere end et minut efter deres pollingtidspunkt, viser dens **Status** også **Bagud**, og dens side viser **Polling af netværksenheder** med hvor langt og siden hvornår. En enhed, der venter på sin tur, beholder så sine monitorers status i stedet for at gå offline, og sondens ejere får besked én gang: se [Netværksenheds-monitor](/docs/monitor/network-device-monitor#én-enhed-ad-gangen). Hovedadministratorer får besked, når en global sonde kommer bagud, og en [sondestatusmonitor](/docs/monitor/probe-status-monitor) kan udløse en advarsel, når en af dine gør.

En sonde kan også komme bagud, fordi OneUptime ikke giver den dens arbejde: OneUptimes App-replikaer afviser de fleste af sondernes anmodninger om arbejde, fordi de har for travlt, og alle sonder kommer bagud på én gang. Dens side siger det så, og siden hvornår, i stedet for hvad der skal ændres på sonden. Intet på sonden skal ændres, og den indhenter det, så snart OneUptime deler arbejdet ud igen. På en selvhostet OneUptime nævner OneUptime-tilstand i Admin-dashboardet de App-replikaer og siger, hvad du skal gøre, først at genstarte dem. Hovedadministratorer får besked via deres [Besked om nedbrud](/docs/emails/email-providers#få-besked-når-e-mail-eller-sonderne-stopper), og hver af de replikaer skriver en linje `Probe alarm:` i sin log.

En sonde tjekker op til `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer ad gangen, 10 med sine standardindstillinger, og beder om flere, så snart den har plads. Den beder om sine monitorer på samme tidspunkt hvert minut, og når det, der står for tur, ikke kan nås før det næste minut, beder den fra da af tidligere i minuttet, så dens monitorer stadig tjekkes hvert minut. Den kommer bagud, når flere monitorer står for tur, end den kan tjekke, for eksempel når mange af deres tjek løber, til de får timeout. Sådan indhenter den det:

- Opdater sonden. En ældre sonde beder kun om sine monitorer én gang i minuttet, så den tjekker højst `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer i minuttet.
- Lad den tjekke flere monitorer ad gangen: hæv `PROBE_MONITORING_WORKERS`, og genstart sonden. For de sonder, som en selvhostet OneUptime kører, er det `GLOBAL_PROBE_1_MONITORING_WORKERS` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` for sonden med navnet i `GLOBAL_PROBE_2_NAME`) eller sondens `monitoringWorkers` i Helm-chartets værdier.
- Giv den mere CPU og hukommelse, eller kør endnu en kopi af den med samme `PROBE_ID` og samme `PROBE_KEY`: kopierne deler dens monitorer.

En sonde poller op til `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` netværksenheder ad gangen, 25 med sine standardindstillinger, og beder om flere, så snart den har plads. Den kommer bagud med dem, når flere enheder står for tur, end den kan polle, for eksempel når mange af dem ikke svarer, og deres polling løber, til den får timeout. Sådan indhenter den det:

- Opdater sonden. En ældre sonde beder kun om sine enheder én gang i minuttet og poller derfor højst `NETWORK_DEVICE_POLL_FETCH_LIMIT` enheder i minuttet, 250 som standard.
- Lad den polle flere enheder ad gangen: Hæv `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, og genstart så sonden. For de sonder, en selvhostet OneUptime kører, er det `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` for sonden med navnet i `GLOBAL_PROBE_2_NAME`) eller sondens `networkDevicePollConcurrency` i Helm-chartets værdier.
- Giv den mere CPU og hukommelse, eller kør endnu en kopi af den med samme `PROBE_ID` og samme `PROBE_KEY`: kopierne deler dens enheder.
- Flyt nogle af dens enheder til en anden sonde.

Mens den er bagud med sine enheder, siger dens side, hvor mange den poller i minuttet, hvor mange den skal polle for at polle hver enhed så ofte som indstillet, og hvad `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` skal sættes til på hvor mange kopier for at følge med. Den besked, dens ejere får, siger det samme. For de sonder, som en selvhostet OneUptime selv kører, siger OneUptime-tilstand i Admin-dashboardet, hvad der skal sættes.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Andre problemer

:::details Sonden stopper lige efter start
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details Sonden virkede, indtil nogen nulstillede dens nøgle
**Nulstil sondenøgle** på sondens side laver en ny nøgle, og den gamle holder straks op med at virke. Kopiér den nye nøgle med **Vis ID og nøgle**, sæt den som `PROBE_KEY`, og genstart sonden.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details En monitor siger, at den ikke kan nå en privat adresse
Sonder afviser private adresser, indtil du tillader dem. Sæt `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` på sonden, og genstart den: se [Adgang til privat netværk](/docs/self-hosted/private-network-access).
:::

Har du stadig problemer, så opret et issue på [GitHub](https://github.com/oneuptime/oneuptime) eller [kontakt support](https://oneuptime.com/support).

## Næste skridt

:::cards
- [Opret en monitor](/docs/monitor/create-monitor): Vælg, hvad der tjekkes, og hvilke sonder der tjekker det.
- [Indgående anmodning ingress](/docs/probe/incoming-request-ingress): Lad tjenester uden internetadgang sende heartbeats gennem sonden.
- [Pakkeopsamling](/docs/probe/packet-capture): Opsaml den trafik, sonden ser, fra dashboardet.
- [Adgang til privat netværk](/docs/self-hosted/private-network-access): Lad en sonde tjekke private adresser.
:::
