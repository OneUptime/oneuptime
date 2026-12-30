# Egendefinerte sonder

En egendefinert sonde er en liten agent som du kjører i ditt eget nettverk. Den sjekker monitorene du legger den til, for eksempel interne nettsteder, API-er og servere bak brannmuren din, og sender resultatene til OneUptime. Den åpner bare utgående tilkoblinger over HTTPS, så ingenting i nettverket ditt trenger å ta imot tilkoblinger fra internett. Se [Hvilken skal jeg bruke?](/docs/introduction/which-one#sonde-agent-collector-eller-runner) for å velge mellom en sonde, en agent, en collector og en Runner.

:::cards
- [Slik fungerer det](#slik-fungerer-det): Hva sonden gjør, og hvordan OneUptime vet at den kjører.
- [Installer en sonde](#installer-en-sonde): Opprett den i OneUptime, kjør den med Docker, Docker Compose eller Kubernetes, og legg den til monitorer.
- [Miljøvariabler](#miljøvariabler): Hver innstilling sonden leser, med standardverdien.
- [Undersøk en frakoblet sonde](#undersøk-en-frakoblet-sonde): Finn ut hvor sondens forespørsler til OneUptime stopper opp.
:::

## Slik fungerer det

```mermaid title="Hva en egendefinert sonde gjør"
sequenceDiagram
    participant P as Egendefinert sonde
    participant O as OneUptime
    P->>O: Jeg kjører<br/>(hvert minutt)
    P->>O: Hvilke av overvåkerne mine<br/>skal sjekkes nå?
    O-->>P: Overvåkerne som<br/>skal sjekkes
    Note over P: Sjekker hver av dem<br/>i nettverket ditt
    P->>O: Send resultatene
    Note over O: Oppdaterer status, åpner<br/>hendelser eller varsler
```

- **Sonden kobler seg utover.** Hver forespørsel går fra sonden til `ONEUPTIME_URL` over HTTPS. Ingenting utenfra trenger å nå sonden.
- **Den sjekker bare sine egne overvåkere.** Sonden spør OneUptime om monitorene den er lagt til, sjekker hver av dem når det er tid, og sender resultatet tilbake. OneUptime avgjør ut fra resultatene om statusen til en monitor endres.
- **OneUptime passer på at den kjører.** Hver forespørsel fra sonden teller som et livstegn, og sonden sender minst én i minuttet. Etter omtrent tre minutter uten noen viser sonden **Frakoblet**, og eierne dens får beskjed. Har en sonde ingen eiere, får Prosjekteiere beskjed. For å bli varslet som ved ethvert avbrudd, med én hendelse til sonden er tilbake, legger du til en [sondestatusmonitor](/docs/monitor/probe-status-monitor): **Overvåk denne sonden** på sondens side oppretter en.

## Før du begynner

- **Growth-planen, på OneUptime Cloud.** Den kreves for å opprette en sonde. En selvhostet installasjon har ingen plangrenser.
- **Tillatelse til å opprette sonder.** Prosjekteiere, Prosjektadministratorer og Prosjektmedlemmer har den, og det har også alle andre der rollen tillater å opprette sonder.
- **En maskin i nettverket du vil overvåke.** Den trenger Docker, Docker Compose eller Kubernetes, en rute til tjenestene sonden skal sjekke, og utgående HTTPS til `ONEUPTIME_URL`. Utgående HTTPS til internett er valgfritt: se [Når en sonde mister internettilgangen](#når-en-sonde-mister-internettilgangen).

## Installer en sonde

:::steps
### Opprett sonden

Åpne **Monitorer → Innstillinger → Sonder** og klikk på **Opprett Sonde**. Gi den et **Navn** og en **Beskrivelse**: begge er påkrevd. **Flere felt** inneholder **Sondelogo**, **Legg til på nye monitorer**, som gjør at hver ny monitor starter med denne sonden valgt, og **Etiketter**.

På en selvhostet OneUptime kan en hovedadministrator i stedet opprette en global sonde, som alle prosjekter kan bruke, i Admin Dashboard under **Innstillinger > Globale sonder**. Der er **Legg til på nye monitorer**, under **Flere felt**, på fra start: Nye monitorer starter med sonden valgt, unntatt i et prosjekt som har slått av **Legg til globale sonder på nye monitorer** på denne siden. For å legge sonden til på monitorene som allerede finnes, velger du **Legg til på eksisterende monitorer** i menyen dens, som sier hvor mange monitorer det gjelder før den legger til sonden. Den legges til på hver monitor en sonde sjekker, men ikke i de prosjektene, og ikke på en monitor laget for en nettverksenhet, som beholder enhetens sonde. En monitor som noen har tatt sonden av, får den tilbake.

### Kopier ID-en og nøkkelen

Sonden trenger ID-en og nøkkelen sin for å koble til. For å kopiere dem åpner du sondens meny i tabellen **Egendefinerte sonder** og velger **Vis ID og nøkkel**. Alle som ser tabellen kan kopiere ID-en til en sonde; nøkkelen vises bare for Prosjekteiere og Prosjektadministratorer, som ser **Vis ID og nøkkel** der de andre ser **Vis ID**.

Prosjekteiere og Prosjektadministratorer kan også klikke på sonden: kortet **Set up your Custom Probe** på siden dens viser Docker-kommandoen med ID og nøkkel allerede fylt inn.

### Kjør sonden

Kjør den på maskinen du valgte, med sondens ID og nøkkel. Hvis du hoster OneUptime selv, setter du `ONEUPTIME_URL` til URL-en til installasjonen din i stedet for `https://oneuptime.com`.

Hver OneUptime leverer installasjonsskriptet fra sin egen utgivelse: Kommandoen nedenfor laster det ned fra `https://oneuptime.com`, så på en selvdriftet OneUptime erstatter du den adressen med URL-en din. Installasjonsskriptet lagres først som `install.sh`, slik at du kan lese det før du kjører det.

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

Start den deretter med `docker compose up -d`.
@tab Kubernetes
Legg først sondens nøkkel i en Secret, slik at Deployment-en ikke inneholder den:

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

Bruk den deretter med `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

Med vertsnettverk (`--network host`, `network_mode: host`) bruker sonden vertens eget nettverk, IPv6 inkludert. Les [Overvåk IPv6-mål](#overvåk-ipv6-mål) før du kjører den uten vertsnettverk.

Hvert oppsett starter sonden på nytt etter at den krasjer og etter at verten starter på nytt: Docker og Docker Compose med omstartspolicyen `unless-stopped`, som installasjonsskriptet også setter, og Kubernetes med Deployment-en sin. En sonde som ble startet med en eldre kommando, uten `--restart`, forblir stoppet etter en omstart: Gi den policyen med `docker update --restart unless-stopped oneuptime-probe`.

Hvert oppsett starter sonden fra imaget til utgivelsen denne OneUptime kjører, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, slik installasjonsskriptet og kommandoen på sondens side gjør, så sonden kjører hver sjekk OneUptime gir den. Denne dokumentasjonen nevner utgivelsen til den OneUptime som serverer den: På en selvhostet OneUptime åpner du den der, eller kopierer kommandoen fra sondens side.

Uten vertens nettverk, som i Kubernetes-Deployment ovenfor eller med Docker på et bridgenettverk, forlater sondens sjekker maskinen fra vertens egen adresse, som sonden ikke kan se fra innsiden av containeren sin. `PROBE_HOST_IP_ADDRESSES` forteller den adressen, slik at [Sikkerhetshendelser](/docs/telemetry/security-events) kjenner igjen sondens avspørringer, oppdagelser og monitorsjekker som dens eget arbeid. Kubernetes-Deployment setter den fra `status.hostIPs`, som inneholder begge adressene til en dual-stack-node; på Kubernetes eldre enn 1.29 bruker du `status.hostIP`. På et Docker-bridgenettverk oppgir du vertens adresse selv, for eksempel `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

Kubernetes-Deployment-en setter også `enableServiceLinks: false`. Ellers gir Kubernetes sonden en variabel for hver Service i navnerommet, og en som heter `redis`, `database` eller `clickhouse`, gir den en verdi som `REDIS_PORT=tcp://10.96.12.7:6379` under navnet til en OneUptime-innstilling: Sonden ser bort fra den og sier det i loggen sin. Kubernetes starter sonden på nytt når `/status/live` slutter å svare, og regner den som klar når `/status/ready` sier at den har koblet til OneUptime.

Dette kjører alle typer monitorer unntatt syntetiske. Til dem trenger sonden en `browser-runner` ved siden av seg, som installasjonsskriptet også starter: se [Kjør syntetiske monitorer](#kjør-syntetiske-monitorer).

### Sjekk at den kobler til

I løpet av et minutt eller to viser sondens **Status** i tabellen **Egendefinerte sonder** **Tilkoblet**. Viser den fortsatt **Frakoblet**, står årsaken i sondens logg: se [Undersøk en frakoblet sonde](#undersøk-en-frakoblet-sonde).

### La sonden sjekke en monitor

En sonde sjekker bare monitorene den er lagt til. En ny monitor velger sondene sine i trinnet **Sonder og intervall** i **Opprett monitor**. For en monitor som finnes fra før, åpner du den og går til **Konfigurasjon → Sonder og intervall**. Siden har tre kort:

- **Overvåkingsintervall**: hvor ofte hver av overvåkerens sonder sjekker den. Velg et intervall, så lagres det med en gang. Syntetiske, Custom Code- og SSL-sertifikatovervåkere tilbys hvert 5. minutt eller sjeldnere; en overvåker som allerede har et kortere intervall, eller en tidsplan satt via API-et, beholder den og viser den i listen.
- **Sonder**: klikk på **Legg til sonde** og velg den egendefinerte sonden din. For at en sonde skal slutte å sjekke denne monitoren, slår du den av med **Rediger** i radens meny, eller sletter raden.
- **Sondeenighet**: hvor mange av monitorens sonder som må se det samme resultatet før statusen endres, skrevet inn i setningen «Endre statusen til denne overvåkeren når ... sonder er enige». La feltet stå tomt for alle. Bare sonder som er slått på og tilkoblet er med, så et høyere tall betyr også alle. En sonde som ikke har kunnet sjekke denne monitoren på 15 minutter eller lenger, for eksempel en sonde uten nettleser for en syntetisk monitor, er ikke med før den sjekker monitoren igjen. Tallet lagres når du forlater feltet eller trykker **Enter**.

Monitorer som sonder ikke sjekker (Manuell, Innkommende forespørsel, Innkommende e-post, Server, Nettverksenhet og telemetrimonitorene), har ingen side Sonder og intervall.
:::

> [!TIP]
> En sonde som skal sjekke private adresser, som `http://10.0.0.5/health`, trenger `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Sonder avviser private adresser til du tillater dem: se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access). Hvis du ikke trenger passiv Syslog- eller flytinnsamling på vertsporter, sett `PROBE_SYSLOG_RECEIVER_ENABLED=false` og `PROBE_NETFLOW_RECEIVER_ENABLED=false` (eller bruk serverens `/install/probe`-skript, som slår dem av som standard).

## Kjør syntetiske monitorer

Sonden har ingen egne nettlesere. [Syntetiske monitorer](/docs/monitor/synthetic-monitor) kjører i en annen container ved siden av den, `browser-runner` (`oneuptime/browser-runner`), som inneholder Chromium og Firefox. Uten den sjekker sonden alle andre typer monitorer, men en syntetisk monitor som ingen annen sonde sjekker, blir ikke sjekket i det hele tatt: Siden dens sier det, og eierne får vite det én gang. Installasjonsskriptet starter en `browser-runner` ved siden av sonden. Med de andre metodene setter du opp sonden slik:

:::tabs
@tab Docker
Start `browser-runner`:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

Fjern deretter sonden med `docker rm -f oneuptime-probe`, og kjør den igjen med tre linjer til:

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

Start deretter begge med `docker compose up -d`.
@tab Kubernetes
Legg til `browser-runner` i sondens pod i `oneuptime-probe.yaml`, og disse linjene i sondens egen container:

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

Ta den deretter i bruk med `kubectl apply -f oneuptime-probe.yaml`. Med minnegrensen på 2Gi kjører `browser-runner` én syntetisk sjekk om gangen: [Syntetisk monitor](/docs/monitor/synthetic-monitor#grenser) sier hva flere sjekker samtidig trenger.
@tab install.sh
Installasjonsskriptet starter begge. For en sonde som ble installert før OneUptime 18.8, kjører du `install.sh` på nytt med samme ID og nøkkel: Det legger til `browser-runner` og beholder innstillingene i sondens `.env`.
:::

`browser-runner` lytter bare på `127.0.0.1` og tar bare imot en sjekk med nøkkelen den skriver i den delte mappen hver gang den starter, så bare sonden bruker den. Den kjører som sondens bruker, `65532`, slik at sonden kan lese nøkkelen.

Bruker et annet program port 4100, som på en server som kjører selve OneUptime, setter du `PORT` på `browser-runner` til en ledig port, og den samme porten i `PROBE_BROWSER_RUNNER_URL`. Installasjonsskriptet tar `PROBE_BROWSER_RUNNER_PORT`. Går sonden [gjennom en proxy](#koble-til-gjennom-en-proxy), gir du `browser-runner` de samme `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` og `NO_PROXY`: Nettleserne dens går også gjennom proxyen.

:::details En global sonde til med Docker Compose
Docker Compose starter én `browser-runner`, til `probe-1`. Kjører du også `probe-2` fra `docker-compose.base.yml`, gir du den sin egen i `docker-compose.override.yml` og kjører deretter `npm start`:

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

## Hva en sonde trenger for å pinge

Sondens image kjører som brukeren `65532`, ikke som root. Docker, og Kubernetes med de fleste containerkjøretidene, gir en container capabilityen `NET_RAW`, og imaget gir den videre til `ping`, nettverksoppdagelse og pakkeopptak. En sonde som er startet med en av kommandoene over, trenger ikke noe mer.

En sonde som ikke kan pinge, sier det på siden sin under **Selvsjekker**, med grunnen. Den trenger en av disse:

- **Capabilityen `NET_RAW`.** Legg den til med `--cap-add NET_RAW` i Docker, `cap_add` i Docker Compose eller `securityContext.capabilities.add` i Kubernetes. Med en Docker-utgivelse før 26 utelater du `no-new-privileges`: den holder capabilityen unna alle andre brukere enn root.
- **En `net.ipv4.ping_group_range` som omfatter brukeren dens.** Med vertsnettverk er det vertens verdi som gjelder: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. I Kubernetes setter du den under `securityContext.sysctls` i sondens pod. Det holder for Ping- og IP-monitorer og for oppdagelse, men ikke for pakkeopptak.

En mottaker på en port under 1024, som UDP 162 for SNMP-traps, trenger på samme måte capabilityen `NET_BIND_SERVICE`, eller en `net.ipv4.ip_unprivileged_port_start` som ikke er høyere enn porten.

## Oppdater en sonde

En sonde kjører utgivelsen til imaget den ble startet fra. For å oppdatere den starter du den på nytt med samme sonde-ID og nøkkel fra imaget til utgivelsen OneUptime kjører, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. Imaget `oneuptime/probe:release` er alltid den nyeste utgivelsen, som kan være nyere enn en selvhostet OneUptime.

En sonde for en server som følger den stabile kanalen, kan i stedet kjøre `oneuptime/probe:stable`, den nyeste stabile utgivelsen: se [Utgivelseskanaler](/docs/installation/upgrading#utgivelseskanaler).

Den [`browser-runner`](#kjør-syntetiske-monitorer) som står ved siden av en sonde, kommer fra samme utgivelse: Oppdater `oneuptime/browser-runner` sammen med sonden, på samme måte. `update.sh` oppdaterer begge.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Kjør deretter kommandoen fra [Kjør sonden](#kjør-sonden) på nytt.
@tab Docker Compose

Sett sondens `image` i `docker-compose.yml` til `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, og kjør deretter:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Skriv det samme imaget i `oneuptime-probe.yaml`, slik at det beholdes når filen tas i bruk på nytt.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` ligger i sondens mappe, `./oneuptime-probe` med mindre du setter `ONEUPTIME_PROBE_DIR`. Den spør OneUptime hvilken utgivelse den kjører, starter sonden fra imaget til den utgivelsen og skriver utgivelsen inn i sondens `.env`. Når OneUptime ikke kan nås, endrer den ingenting og sier det. For en sonde som ble installert før installasjonsskriptet skrev `update.sh`, kjører du `install.sh` på nytt med samme ID og nøkkel.

For å holde sonden på OneUptimes utgivelse uten at noen kjører `update.sh`, setter du `ONEUPTIME_PROBE_DAILY_UPDATE=true` når du kjører `install.sh`: Den legger `update.sh` til i crontab-en til brukeren som kjører den, én gang om dagen.
:::

Sondens side viser versjonen den kjører, under **Sondestatus**. En sonde eldre enn 17.1.0 kan ikke generere kodene til en [engangskodehemmelighet](/docs/monitor/monitor-secrets#logg-inn-med-en-engangskode): siden dens sier det, og det gjør også skjemaet til en monitor den sjekker. Det samme gjelder en sonde som er for gammel til å sende forespørselsteksten til en API-monitor når den er en JSON-matrise, én enkelt verdi eller tekst, eller til å be om [LDAP-svaret](/docs/monitor/port-monitor#katalogtjenere) som en port-monitor krever.

En sonde på en senere utgivelse enn OneUptime, for eksempel en som ble startet fra `oneuptime/probe:release` før en selvhostet OneUptime ble oppgradert til den, sier det også på siden sin, med imaget til OneUptimes utgivelse som den skal startes fra.

Når en sonde kommer én hovedversjon eller mer bak OneUptime, varsles eierne én gang, med det den mangler og en lenke til denne delen; en sonde uten eiere varsler Prosjekteierne. De varsles igjen bare når den kommer bak en senere hovedversjon, eller når den kommer på etterskudd igjen etter å ha blitt oppdatert. Hver person velger hvordan de får vite det med **Sonde én hovedversjon bak**, under **Brukerinnstillinger → Varslingsinnstillinger**: i utgangspunktet på e-post. En sonde som bare ligger bak med mindre versjoner, sier det på siden sin, og ingen varsles.

## Hva en sonde sender når den sender livstegn

Hver forespørsel sonden sender, har med ID-en og nøkkelen, utgivelsen den kjører og hva den kan gjøre, og én gang i minuttet sender den livstegn med adressene den kjenner seg selv ved, og hva som har gått galt på den siden forrige livstegn. Ingenting annet om nettverket ditt sendes, utover resultatene av sjekkene og det advarslene og feilene sier.

Hver forespørsel oppgir også sonden og utgivelsen dens i headeren `User-Agent`, for eksempel `OneUptime-Probe/19.0.0`. En brannmur foran en selvhostet OneUptime kan slippe sonder gjennom på det navnet: se [Slippe sonder, agenter og CLI-en gjennom en brannmur](/docs/installation/docker-compose#slippe-sonder-agenter-og-cli-en-gjennom-en-brannmur).

| Felt | Sendes | Hva OneUptime gjør med det |
| --- | --- | --- |
| `probeVersion` | Med hver forespørsel | Lagrer versjonen sonden kjører. Siden dens og **Egendefinerte sonder** viser når den er eldre enn OneUptime, og eierne varsles én gang når den kommer én hovedversjon bak. |
| `probeCapabilities` | Med hver forespørsel | Gir sonden bare arbeidet den kan gjøre. En sjekk som trenger en nyere sonde, mislykkes, med en setning som sier at den må oppdateres. |
| `probeInterfaceAddresses` | Én gang i minuttet | Lagrer adressene på sondens nettverksgrensesnitt, og dem `PROBE_HOST_IP_ADDRESSES` gir den. [Sikkerhetshendelser](/docs/telemetry/security-events) kjenner igjen sondens egne avspørringer, oppdagelser og monitorsjekker i nettverksflytene dine på dem, og blokkeringslisten blokkerer dem aldri. Loopback-, link-local- og multicastadresser utelates. |
| `recentProblems` | Med et livstegn, når det er noe nytt | Tar vare på i 24 timer, bare i Valkey, advarslene og feilene sonden logget (høyst de 50 siste), hver gang den ikke kunne nå OneUptime, og innstillingene den skrev ut ved oppstart, sendt én gang og deretter hver time. Nøkler og passord er skjult, som i loggen. Siden dens viser dem under **Nylige problemer** og **Oppstartsinnstillinger** til Prosjekteiere og Prosjektadministratorer. Sendes ikke når sonden ble startet med `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime lagrer også adressen sonden sender livstegn fra, slik OneUptime ser den: NAT-en til nettverket ditt, hvis det har en. Sondens side viser begge under **Sondestatus**, som **Meldeadresse** og **Grensesnittadresser**, for alle som kan lese sonden, og ingen av dem for en sonde som ikke har sendt livstegn ennå.

Det en sonde sier om sine egne adresser, er dens ord, og alle med nøkkelen dens kunne oppgitt hvilken som helst adresse. Derfor legger Sikkerhetshendelser aldri trafikk til side bare på grunn av adressen: hver vert og port den nådde, må også være en sonden er satt til å nå, og alt utover det rapporteres, med sondens navn.

## Koble til gjennom en proxy

Hvis sonden må gå gjennom en proxy for å nå OneUptime eller nettstedene den sjekker, gir du den adressen til proxyen:

| Variabel | Hva den gjør |
| --- | --- |
| `HTTPS_PROXY_URL` | Proxyen for HTTPS-adresser, blant dem OneUptime selv og de fleste nettsteder. |
| `HTTP_PROXY_URL` | Proxyen for vanlige HTTP-adresser. |
| `NO_PROXY` | Verter sonden når direkte, skilt med komma. |

Skriv adressen til en proxy som `http://proxy.example.com:8080`, eller som `http://username:password@proxy.example.com:8080` når den ber om brukernavn og passord. De fleste proxyer håndterer begge typer adresser, så sett begge variablene til samme URL.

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

Hva som går gjennom proxyen:

- **Sondens egne forespørsler til OneUptime.**
- **Overvåkernes HTTP-sjekker**: Website-, API-, Ekstern statusside-, SSL-sertifikat-, syntetiske og domenemonitorer. SSL-sertifikat- og syntetiske monitorer bruker `HTTPS_PROXY_URL`, eller `HTTP_PROXY_URL` når bare den er satt. Forespørslene fra Custom Code-monitorer går direkte, utenom proxyen.
- **Ikke de andre sjekkene.** Ping, Port, DNS, SNMP og de andre sjekkene som ikke er HTTP, kobler til direkte.

En oppføring i `NO_PROXY` er et vertsnavn (`api.internal`), et domene med punktum eller `*.` foran for hvert navn under det (`.internal.example.com`), hver av dem eventuelt med en `:port`, en adresse (`10.0.0.5`, `fd00::5`), et adresseområde (`10.0.0.0/8`, `fd00::/8`), eller `*` for alt. Et område treffer en monitor der URL-en har en adresse i det, ikke et vertsnavn som slås opp til det: List også slike navn. Hver monitor leser listen på samme måte, og sonden logger en advarsel ved oppstart for hver oppføring den ikke kan lese, og ser bort fra den. Navnene med små bokstaver `http_proxy`, `https_proxy` og `no_proxy`, og `HTTP_PROXY` og `HTTPS_PROXY`, virker også.

## Overvåk IPv6-mål

En sonde kan bare overvåke et IPv6-mål hvis sondens eget nettverk har IPv6:

- **Docker med `--network host`, eller Compose med `network_mode: host`** (oppsettene over): sonden deler vertens nettverk, så den har IPv6 akkurat når verten har det.
- **Et Docker-bridgenettverk** (det du får uten vertsnettverk): ingen IPv6, med mindre IPv6 er slått på for det nettverket (se nedenfor).
- **Kubernetes**: pods har bare IPv6 i en dual-stack- eller ren IPv6-klynge.

For å sjekke det pinger du en offentlig IPv6-adresse fra innsiden av sonden:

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

`1 received` betyr at sonden kan nå IPv6-mål. Har sonden ingen brukbar IPv6, feiler `ping` med en gang, og feilen sier hvorfor:

| Feil | Hva den betyr |
| --- | --- |
| `Network is unreachable` | Sondens nettverk har ingen IPv6-rute: et Docker-bridgenettverk uten IPv6, en Kubernetes-klynge med bare IPv4, eller en vert uten IPv6-tilkobling. |
| `Cannot assign requested address` | IPv6 er slått av i sondens nettverksnavnerom. Sjekk `net.ipv6.conf.all.disable_ipv6` og `net.ipv6.conf.lo.disable_ipv6`: I [en container som deler nettverket til sonden](#test-fra-innsiden-av-sonden), skriver `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` `1` når det er slått av. Med vertsnettverk er dette vertens innstillinger. |
| `Address family not supported by protocol` | Kjernen ble startet med `ipv6.disable=1`, så maskinen har ikke IPv6 i det hele tatt. Fjern det fra kjernens kommandolinje og start på nytt, eller kjør sonden på en annen maskin. |

I alle tilfellene ble ingenting sendt til målet, så sonden kan ikke vite om det er oppe. Sjekken feiler likevel, men feilårsaken til en Ping-overvåker nevner sonden i stedet for å si at målet ikke svarte:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

Nettverksbanen som registreres med feilen, sier `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Rett opp sondens nettverk, eller flytt monitoren til en sonde som har IPv6.

### IPv6 uten vertsnettverk

Hvis du ikke kan bruke vertsnettverk, kobler du sonden til et Docker-nettverk med IPv6 slått på. Verten selv trenger fortsatt IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 og nyere velger et IPv6-subnett for nettverket og maskerer sondens utgående IPv6 bak vertens adresse. Eldre versjoner trenger et eksplisitt IPv6-subnett (for eksempel `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) og `"ip6tables": true` med `"experimental": true` i `/etc/docker/daemon.json`. Med Docker Compose fjerner du `network_mode: host` og setter `enable_ipv6: true` på sondens nettverk.

## NetBIOS-navneoppslag i discovery-skanninger

En [nettverks-discovery-skanning](/docs/monitor/network-device-monitor) med **Slå opp Windows-navn (NetBIOS)** slått på sender NetBIOS-navneforespørsler (NBSTAT) fra sonden til hver vert uten SNMP-systemnavn. For skanninger som bruker det, tillater du denne trafikken:

- **Hvilke verter som spørres:** alle oppdagede verter uten et SNMP-systemnavn, og bare på private adresser (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) eller carrier-grade NAT-adresser (`100.64.0.0/10`). Offentlige adresser spørres aldri. Verter som heller ikke har et omvendt DNS-navn (PTR), spørres først, og deretter de som har et.
- **Utgående:** UDP fra én midlertidig (tilfeldig, høy) kildeport på sonden til UDP-port 137 på disse vertene. Proxyinnstillingene over gjelder ikke for den.
- **Innkommende:** svarene, fra UDP-port 137 på hver vert tilbake til den midlertidige porten. En tilstandsbasert brannmur tillater dem automatisk. Uten dem blir vertene fortsatt navngitt etter IP-adressen.

Oppslaget trenger ingen ekstra container-capability og fungerer fra Kubernetes' pod-nettverk. Det spør høyst 2 000 verter per skanning (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` hever det til 4 000), sender hver vert uten svar én forespørsel til, fordeler forespørslene med omtrent 100 per sekund og stopper ved en tidsgrense tilpasset det arbeidet - omtrent 54 sekunder for et fullt oppslag av 2 000 verter, og aldri mer enn to minutter. Globale sonder sender aldri NetBIOS-forespørsler, uansett hva skanningen sier, så kjør skanninger som trenger NetBIOS-navn, fra en egendefinert sonde. Innstillingen er slått på for nye skanninger. NBSTAT-forespørsler til mange verter kan utløse regler for inntrengningsdeteksjon, så slå den av for skanninger av nettverk der det betyr noe, eller gi sikkerhetsteamet ditt beskjed først.

## Miljøvariabler

Sonden leser innstillingene sine fra miljøet når den starter: endre en, og start sonden på nytt. Et tall sonden ikke kan lese, eller et som ligger utenfor området en variabel tillater, ignoreres, og standardverdien brukes; grensene for pakkeopptak trekkes i stedet inn i området sitt.

### Påkrevde

| Variabel | Hva den er |
| --- | --- |
| `PROBE_KEY` | Sondens nøkkel, fra **Vis ID og nøkkel**. Uten den stopper sonden ved oppstart. |
| `PROBE_ID` | Sondens ID, fra **Vis ID og nøkkel**. Uten den stopper sonden ved oppstart. |
| `ONEUPTIME_URL` | Hvor OneUptime er: `https://oneuptime.com`, eller URL-en til din egen installasjon. Uten den stopper sonden ved oppstart. |

### Sjekk av monitorer

| Variabel | Standard | Hva den gjør |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Hvor mange bunker med monitorer sonden sjekker samtidig. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Hvor mange monitorer det er i en bunke. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Nye forsøk etter det første forsøket på en mislykket sjekk, brukt når et trinn ikke angir sitt eget antall, altså opptil 4 forsøk. `0` slår av nye forsøk. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Frist for å sjekke én monitor. En sjekk som ikke er ferdig innen da, er mislykket, og monitoren sjekkes igjen i neste syklus. Standarden øker når tidsgrensen for syntetiske skript heves, så et skript aldri blir avbrutt. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgrense for skriptene til syntetiske monitorer, i millisekunder. |
| `PROBE_BROWSER_RUNNER_URL` | ingen | Der sondens `browser-runner` svarer, for eksempel `http://127.0.0.1:4100`. Uten den kjører sonden ingen syntetiske monitorer. Se [Kjør syntetiske monitorer](#kjør-syntetiske-monitorer). |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | ingen | Filen som `browser-runner` skriver nøkkelen sin i. Sonden sender nøkkelen med hver sjekk. |
| `PROBE_BROWSER_RUNNER_KEY` | ingen | Selve nøkkelen, for en sonde og en `browser-runner` som ikke deler en mappe: Sett den samme på begge. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | En innstilling på `browser-runner`: sett den til `true` der for å kjøre Chromium i syntetiske monitorer inne i sin egen sandkasse. Slå den bare på når containeren kjører med en seccomp-profil som tillater sandkassen, som Playwrights: uten en kan ikke Chromium starte. Så lenge den er av, logger `browser-runner` en advarsel ved oppstart. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Maksimalt antall syntetiske monitorkjøringer som venter på en ledig nettleserplass på denne sonden før den slutter å hente flere, minimum 1. Standard er fire ganger sondens syntetiske samtidighet (minst 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgrense for skriptene til Custom Code-monitorer, i millisekunder. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Sett til `true` for at Website-, API-, Ekstern statusside- og Custom Code-monitorer på denne sonden skal kunne nå private adresser. Se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | SSL-sertifikat-, Website- og API-monitorer på denne sonden spør utstederen av et sertifikat om den har tilbakekalt sertifikatet, slik nettlesere gjør. Sett til `false` for å slutte å spørre, for eksempel på en sonde uten internettilgang. En utsteder sonden ikke når, regnes aldri som en tilbakekalling: sonden venter noen sekunder på hver responder den ikke når, omtrent én gang hvert 5. minutt. Se [SSL-sertifikat-monitor](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Minne, i megabyte, som denne sonden holder lister over tilbakekalte sertifikater (CRL-er) i, minimum 1. Hver CRL beholdes til utstederens neste oppdatering, høyst en time, og lastes deretter ned på nytt bare hvis den er endret. Hvis CRL-ene monitorene dine bruker ikke får plass, laster sonden ned noen av dem før det er tid, og logger en advarsel høyst én gang i timen. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Hvor mange nettverksenheter sonden poller samtidig. Øk den for en sonde som poller mange enheter. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Maksimalt antall traceroutes sonden kjører samtidig etter mislykkede nettverksmonitorkontroller, fra 1 til 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Sett til `false` for å rapportere hver mislykket sjekk av en offentlig adresse mens sonden har mistet internettilgangen den hadde, i stedet for å holde tilbake resultatet til sonden er tilbake. Se [Når en sonde mister internettilgangen](#når-en-sonde-mister-internettilgangen). |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | Sett til `false` i et nettverk uten internettilgang: Da spør sonden ingen nettsteder på internett om den er tilkoblet, og rapporterer hver mislykket sjekk som den er. Se [Når en sonde mister internettilgangen](#når-en-sonde-mister-internettilgangen). |

Grensene en syntetisk overvåker kjører innenfor (hvor mange samtidig, minnet og disken deres), står på siden [Syntetisk monitor](/docs/monitor/synthetic-monitor).

### Kommunikasjon med OneUptime

| Variabel | Standard | Hva den gjør |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | ingen | Proxyinnstillingene: se [Koble til gjennom en proxy](#koble-til-gjennom-en-proxy). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Frist for hver forespørsel sonden sender til OneUptime. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Logg en advarsel for forespørsler til OneUptime som er tregere enn dette. |
| `PROBE_HOST_IP_ADDRESSES` | ingen | Vertens IP-adresser, atskilt med komma, for en sonde uten vertens nettverk: listet ved siden av sondens egne hver gang den sender livstegn. Se [Kjør sonden](#kjør-sonden). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Maksimalt antall kontrollresultater sonden samler i én batchforespørsel til OneUptime, fra 1 til 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Maksimal ventetid i millisekunder før sonden sender en delvis batch med kontrollresultater, fra 0 til 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Maksimalt antall usendte kontrollresultater lagret i minnet på sonden mens OneUptime er opptatt eller ikke kan nås, fra 1 til 50000. Til sammen tar de høyst 256 MB. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Maksimalt antall polleresultater for nettverksenheter sonden samler i én batchforespørsel til OneUptime, fra 1 til 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Maksimal ventetid i millisekunder før sonden sender en delvis batch med polleresultater for nettverksenheter, fra 0 til 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Maksimalt antall usendte polleresultater for nettverksenheter lagret i minnet på sonden mens OneUptime er opptatt, fra 1 til 20000. Til sammen tar de høyst 256 MB. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Sett til `false` for ikke å sende noen av advarslene og feilene sonden logger, tidspunktene den ikke kunne nå OneUptime, eller oppstartsinnstillingene med livstegnene sine: De blir værende i dens egen logg. Se [Hva en sonde sender når den sender livstegn](#hva-en-sonde-sender-når-den-sender-livstegn). |

For sondene som en selvhostet OneUptime kjører, er `PROBE_SEND_RECENT_LOGS` det samme som `GLOBAL_PROBE_1_SEND_RECENT_LOGS` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` for sonden med navnet i `GLOBAL_PROBE_2_NAME`), eller `probes.<name>.sendRecentLogs` i verdiene til Helm-chartet.

### Nettverks-discovery

| Variabel | Standard | Hva den gjør |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 minutter) | Frist for én nettverks-discovery-runde, deretter oppgis den, og skanningen meldes som feilet. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | Hvor ofte en pågående discovery-runde laster opp vertene den har funnet så langt, så en lang skanning viser fremdrift, og enhetene kan importeres før den er ferdig. Minst `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Fast antall adresser en discovery-runde sjekker samtidig. La den være tom (eller `0`) for å tilpasse den til skanningens mål, som er det du vil, med mindre sondens container er uvanlig liten eller uvanlig stor. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Tidsgrense i millisekunder for å slå opp omvendte DNS-navn (PTR) for vertene en runde fant. Se nedenfor. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Hvor mange verter én skannings NetBIOS-oppslag kan spørre. Se nedenfor. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Høyeste antall uavhengige discovery-skanninger som kjører samtidig på denne sonden, fra 1 til 16. Se nedenfor. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: la den være tom (eller `0`) for å tilpasse grensen til antall verter: 60 sekunder for opptil omtrent 860 verter, økende til høyst 10 minutter. Du kan sette den fra 1000 til 1200000. Verter som oppslagene ikke når i tide, får ikke noe omvendt DNS-navn (de vises med IP-adresse med mindre SNMP eller NetBIOS gir dem navn), og statusmeldingen til skanningen sier hvor mange som ble utelatt. Et oppslag som får tidsavbrudd eller feiler, prøves på nytt én gang så lenge grensen holder, og hver av sondens navneservere spørres etter tur. Hev den for et stort nettverk bak en treg DNS-server.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: for skanninger med NetBIOS-navn slått på spør oppslaget hver vert uten SNMP-systemnavn, verter uten omvendt DNS-navn først. La den være tom (eller `0`) for å beholde den innebygde grensen på 2 000; du kan sette den fra 1 til 4000. Verter over grensen spørres ikke, og statusmeldingen til skanningen sier hvor mange. Å heve den gjør også oppslaget lengre (tidsgrensen tilpasses den: omtrent 104 sekunder ved 4 000 verter) og legger flere NBSTAT-datagrammer på nettverket, som regler for inntrengningsdeteksjon følger med på.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: sonden ser etter enda en ventende skanning hvert minutt så lenge det er kapasitet, så en lang skanning ikke blokkerer alle de andre. Når alle plassene er opptatt, venter flere skanninger til en plass blir ledig. Hver skanning har sin egen vertssamtidighet, så ressursbruken vokser med begge innstillingene; senk en av grensene for små containere. Sett den til 1 for å kjøre skanninger etter hverandre.

Oppgrader OneUptime-serveren før du oppgraderer egendefinerte sonder til å bruke samtidig discovery. Serveren må kunne utelate skanninger som sonden fortsatt kjører, slik at redigering av en pågående skanning trygt setter den nye konfigurasjonen i kø. Når du kobler en oppdatert sonde til en eldre server, setter du `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` til serveren er oppgradert.

### Pakkeopptak

| Variabel | Standard | Hva den gjør |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | av | Sett til `true` for at personer med tillatelsen kan starte pakkeopptak på denne sonden fra dashbordet. Opptak trenger også vertsnettverk og capabilityen `NET_RAW`. Se [Pakkeopptak](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | Det lengste pakkeopptaket denne sonden kjører, fra 5 til 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | Den største opptaksfilen denne sonden lager, fra 1 til 25. |

### Hva sonden lytter på

En sonde lager bare utgående tilkoblinger, med mindre du slår på en lytter eller beholder en som er på som standard:

| Lytter | Innstilling | Standard | Les mer |
| --- | --- | --- | --- |
| Innkommende forespørsler og heartbeats | `PROBE_INGRESS_PORT` | Av | [Inngangsport for innkommende forespørsler](/docs/probe/incoming-request-ingress) |
| SNMP-traps | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | På, UDP 162 | [Monitor for nettverksenhet](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | På, UDP og TCP 5140 | [Nettverkshendelser](/docs/monitor/network-events) |
| NetFlow, IPFIX og sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | På, UDP 2055, 4739 og 6343 | [Nettverkstrafikk](/docs/monitor/network-traffic) |
| Helsesjekker | `PORT` | På, TCP 3874 | `/status/live` og `/status/ready` |

I en container kan en port bare nås fra andre maskiner med vertsnettverk eller når du publiserer den.

Syslog-mottakeren videresender høyst `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` meldinger i minuttet, `600` som standard. Over det videresender den fortsatt meldingene fra en enhet som har sendt mindre enn en tiendedel av det, opptil like mange til, og de den leser som nettverkshendelser, opptil like mange til. Den forkaster resten og logger hvor mange den forkastet, og hvilken adresse som sendte flest.

Så lenge OneUptime ikke kan nås, også når sonden starter før OneUptime, tar sonden vare på SNMP-traps, syslog-meldinger og flytposter som kommer inn, og sender dem når OneUptime svarer, de eldste først. Den tar vare på opptil 2 000 traps, 5 000 meldinger og 15 000 flytposter, færre når de er store; over det forkaster den de eldste og logger hvor mange. De ligger bare i minnet på sonden, så de går tapt når sonden startes på nytt.

Sonden tar også vare på det sjekkene dens finner imens, og sender det med tidspunktet for hver sjekk. Et resultat venter til monitoren skal sjekkes neste gang, høyst et døgn, og utelates når et nyere følger etter. Det venter høyst `PROBE_INGEST_MAX_QUEUE_SIZE` resultater, også de bare i minnet på sonden.

`PROBE_NAME` og `PROBE_DESCRIPTION` leses bare av sonder som registrerer seg selv med `REGISTER_PROBE_KEY`, som sondene en selvhostet installasjon kjører for alle prosjekter. En slik sonde angir navnet og beskrivelsen sin på nytt hver gang den starter, så de endres i disse variablene og ikke i Admin Dashboard. En egendefinert sonde henter navnet og beskrivelsen sin fra dashbordet.

## Feilsøking

### Undersøk en frakoblet sonde

En sonde markeres `Disconnected` når forespørslene den sender til OneUptime, slutter å lykkes. Sondens logg sier hvor hver mislykket forespørsel stoppet opp, så du sjelden må gjette.

Når sonden når OneUptime igjen, kan du lese det samme på siden dens, uten et skall på verten. **Nylige problemer** sier fra når til når den ikke kunne nå OneUptime, hvor mange forespørsler som mislyktes, hvor de stoppet opp og hvordan tilkoblingstesten gikk, og lister opp advarslene og feilene den logget. **Oppstartsinnstillinger** viser miljøblokken den skrev ut ved oppstart. Begge vises til Prosjekteiere og Prosjektadministratorer, i 24 timer; en global sondes ligger under **OneUptime-tilstand > Globale sonder** i Admin Dashboard. Mens sonden ikke kan nå OneUptime, kan den ikke sende noe, så les loggen dens.

:::steps
#### Les miljøblokken som skrives ut ved oppstart

Hver sonde skriver ut innstillingene sine ved oppstart, på en linje som begynner med `Settings of this probe`: OneUptime-URL-en den bruker, fristen for forespørsler, proxyinnstillingene, DNS-resolverne den arvet, versjonen sin og operativsystemet den kjører på. Siden dens viser dem under **Oppstartsinnstillinger**. Ta dem med hver gang du rapporterer et problem.

#### Finn feilrapporten

Hver mislykket forespørsel til OneUptime logger en linje med `stalledAt` og hva det betyr. `stalledAt` er fasen forespørselen aldri kom forbi:

| `stalledAt` | Hva det betyr |
| --- | --- |
| `SocketAssignment` | Ingenting forlot maskinen. Socket-utvalget var fullt, eller en konfigurert proxy fikk aldri opp CONNECT-tunnelen sin. |
| `TcpConnect` | Maskinen sendte SYN og fikk ingenting tilbake: en brannmur eller et sikkerhetsapparat kaster pakker, eller verten kan ikke nås. |
| `TlsHandshake` | TCP koblet til, TLS ble aldri ferdig. Som regel en mellomboks som inspiserer TLS. |
| `RequestSend` | Tilkoblet, men forespørselen ble aldri skrevet helt: den andre siden sluttet å lese. |
| `WaitingForServerResponse` | Forespørselen ble levert, og serveren sendte ingenting tilbake. **Sondens nettverk er i orden**: sjekk OneUptime-serveren, lastbalansereren og reverse proxyen. |
| `ResponseBody` | Serveren begynte å svare og stoppet opp underveis. |
| `Unknown` | Sonden kunne ikke se hvor forespørselen stoppet opp. Les tilkoblingens selvtest nedenfor som det neste. |

#### Les tilkoblingens selvtest

Etter tre feil på rad tester sonden den samme serveren ett lag om gangen (DNS, så TCP, så TLS, så en ekte HTTP-rundtur) og logger hvert trinn med tiden det tok. Det første trinnet som feiler, er svaret ditt. Når en proxy er konfigurert, tester sonden strekningen til proxyen, for det er den eneste strekningen den faktisk gjør. Testen kjører høyst én gang hvert femte minutt.

#### Følg med på trege forespørsler før de feiler

Forespørsler som lykkes, men tar lengre tid enn `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS`, logges med tiden de brukte. En sonde som begynner å logge forespørsler på 20 sekunder, er på vei til å passere fristen på 45 sekunder.
:::

På OneUptime-serverens side logges også en sondeforespørsel som besvares tregt, eller som sonden ga opp før et svar ble sendt, med sondens id. Disse to loggene til sammen forteller hvilken side av tilkoblingen feilen ligger på.

### En sonde er på etterskudd

En sonde er **På etterskudd** når monitorene ventet mer enn ett minutt etter sjekktidspunktet sitt, så de sjekkes sjeldnere enn innstilt. **Status** i tabellen **Egendefinerte sonder** viser da hvor langt på etterskudd den er, for eksempel 15 minutter: så lenge har monitoren som har ventet lengst, ventet etter sjekktidspunktet sitt. Siden til sonden sier det samme under **Monitorsjekker**, og siden når. For sondene som en selvhostet OneUptime kjører selv, sier OneUptime-tilstand i Admin-dashbordet også fra, med hvor langt og siden når. Det samme gjelder nettverksenhetene den poller: Når de venter mer enn ett minutt etter pollingtidspunktet sitt, viser **Status** også **På etterskudd**, og siden til sonden viser **Polling av nettverksenheter** med hvor langt og siden når. En enhet som venter på tur, beholder da statusen til monitorene sine i stedet for å gå offline, og eierne av sonden får beskjed én gang: se [Monitor for nettverksenhet](/docs/monitor/network-device-monitor#én-enhet-om-gangen). Hovedadministratorer får beskjed når en global sonde kommer på etterskudd, og en [sondestatusmonitor](/docs/monitor/probe-status-monitor) kan utløse et varsel når en av dine gjør det.

En sonde kan også komme på etterskudd fordi OneUptime ikke gir den arbeidet sitt: App-replikaene til OneUptime avviser de fleste av sondenes forespørsler om arbeid fordi de har for mye å gjøre, og alle sondene kommer på etterskudd samtidig. Siden til sonden sier det da, og siden når, i stedet for hva som må endres på sonden. Ingenting på sonden må endres, og den tar igjen etterslepet så snart OneUptime deler ut arbeidet igjen. På en selvhostet OneUptime nevner OneUptime-tilstand i Admin-dashbordet disse App-replikaene og sier hva du skal gjøre, først å starte dem på nytt. Hovedadministratorer får beskjed gjennom [Varslinger om brudd](/docs/emails/email-providers#få-beskjed-når-e-post-eller-sondene-stopper), og hver av disse replikaene skriver en linje `Probe alarm:` i loggen sin.

En sonde sjekker opptil `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer samtidig, 500 med standardinnstillingene, og ber om flere så snart den har plass. Den ber om monitorene sine på samme tidspunkt hvert minutt, og når det som står for tur ikke blir unnagjort før neste minutt, ber den fra da av tidligere i minuttet, så monitorene fortsatt sjekkes hvert minutt. Den kommer på etterskudd når flere monitorer står for tur enn den kan sjekke, for eksempel når mange av sjekkene varer til de får tidsavbrudd. Slik tar den igjen etterslepet:

- Oppdater sonden. En eldre sonde ber om monitorene sine bare én gang i minuttet, så den sjekker høyst `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer i minuttet.
- La den sjekke flere monitorer samtidig: øk `PROBE_MONITORING_WORKERS`, og start sonden på nytt. For sondene som en selvhostet OneUptime kjører, er det `GLOBAL_PROBE_1_MONITORING_WORKERS` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` for sonden med navnet i `GLOBAL_PROBE_2_NAME`), eller sondens `monitoringWorkers` i verdiene til Helm-chartet.
- Gi den mer CPU og minne, eller kjør en kopi til med samme `PROBE_ID` og samme `PROBE_KEY`: kopiene deler monitorene.

En sonde poller opptil `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` nettverksenheter samtidig, 25 med standardinnstillingene, og ber om flere så snart den har plass. Den kommer på etterskudd med dem når flere enheter står for tur enn den kan polle, for eksempel når mange av dem ikke svarer og pollingen deres varer til de får tidsavbrudd. Slik tar den igjen etterslepet:

- Oppdater sonden. En eldre sonde ber om enhetene sine bare én gang i minuttet, og poller derfor høyst `NETWORK_DEVICE_POLL_FETCH_LIMIT` enheter i minuttet, 250 som standard.
- La den polle flere enheter samtidig: øk `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, og start sonden på nytt. For sondene en selvhostet OneUptime kjører, er det `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` for sonden med navnet i `GLOBAL_PROBE_2_NAME`), eller sondens `networkDevicePollConcurrency` i verdiene til Helm-chartet.
- Gi den mer CPU og minne, eller kjør en kopi til med samme `PROBE_ID` og samme `PROBE_KEY`: kopiene deler enhetene.
- Flytt noen av enhetene dens til en annen sonde.

Mens den er på etterskudd med enhetene, sier siden dens hvor mange den poller i minuttet, hvor mange den må polle for å polle hver enhet så ofte som innstilt, og hva `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` skal settes til på hvor mange kopier for å holde tritt. Varselet eierne får, sier det samme. For sondene som en selvhostet OneUptime kjører selv, sier OneUptime-tilstand i Admin-dashbordet hva som skal settes.

### Når en sonde mister internettilgangen

En sonde som når internett, sjekker at den fortsatt gjør det når den starter og hvert tiende minutt: Den spør google.com, facebook.com, microsoft.com, youtube.com og apple.com over HTTPS, gjennom proxyinnstillingene sine. Når den nådde en av dem og nå ikke når noen, har den mistet veien ut (en endring i brannmuren eller proxyen, en DNS-resolver som svikter på verten, et brudd i NAT-gatewayen), og hver sjekk av en offentlig adresse mislykkes med den. Sonden gjør da dette:

- logger én linje om det, og melder når og hvorfor med livstegnene sine: OneUptime-tilstand i Admin Dashboard nevner den, og siden til en egendefinert sonde sier det under **Internettilgang**;
- holder tilbake resultatene av de mislykkede sjekkene av offentlige adresser til den når nettstedene igjen, slik sondene til OneUptime Cloud gjør, så monitorene beholder statusen sin i stedet for at alle går ned samtidig. En mislykket sjekk spør nettstedene på nytt, så tilbakeholdingen starter med den første. Sjekker av private adresser (RFC 1918-, CGNAT- og IPv6 unique-local-adresser, navn med én etikett, navn som slutter på `.local` eller `.internal`, og navn som slås opp til slike adresser) rapporteres fortsatt, og det gjør også hver kjøring av Test monitor. Mislykkede sjekker av en syntetisk monitor eller en Custom Code-monitor holdes også tilbake når alle adressene som står i skriptet, er offentlige.

Sett `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` for å rapportere hver mislykket sjekk som den er. En sonde som ikke har nådd noen av disse nettstedene siden den startet, for eksempel en i et isolert nettverk, holder aldri tilbake et resultat: Den rapporterer hver sjekk slik den alltid har gjort.

I et nettverk som holdes unna internett, setter du `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`, så brannmuren din ikke ser forsøk på å nå disse nettstedene. Da spør sonden ingen av dem: ikke når den starter, ikke hvert tiende minutt og ikke etter en mislykket sjekk. Den prøver heller ikke e-postserverne til Google, Microsoft og Apple, slik en sonde som ikke kan pinge, ellers gjør når en e-postserver på internett ikke svarer på port 25. Den rapporterer hver mislykket sjekk som den er, og siden til en egendefinert sonde sier **Sjekken er slått av** under **Internettilgang**.

For sondene som en selvhostet OneUptime kjører, setter du `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` for sonden med navnet i `GLOBAL_PROBE_2_NAME`) og kjører `npm start`, eller du setter `probes.<name>.holdResultsWhenOffline: false` i verdiene til Helm-chartet og kjører `helm upgrade`. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` og `probes.<name>.internetAccessCheckEnabled: false` slår av sjekken på samme måte.

Når mer enn én sonde sjekker de samme monitorene, nevner OneUptime også en sonde som feiler det de andre består: mer enn 80 % av sjekkene av minst 10 monitorer som en annen sonde så oppe de siste 10 minuttene. OneUptime-tilstand sier det, og det gjør siden til en egendefinert sonde under **Andre sonder**.

### Test fra innsiden av sonden

En sonde kan nå andre adresser og finne andre navn enn datamaskinen din. Disse kommandoene, kjørt i containeren til sonden, viser hva sonden ser:

| Kommando | Hva den viser |
| --- | --- |
| `ping -c 3 <address>` | Om en adresse svarer på ping. |
| `traceroute <address>` | Ruten til en adresse. |
| `oneuptime lookup <name>` | Adressene til et navn, slik sjekkene til sonden finner dem. |
| `oneuptime lookup <address>` | Navnet til en adresse, fra hver av DNS-serverne til sonden. Nettverksskanninger gir vertene dette navnet. |
| `oneuptime in-container fetch <URL>` | HTTP-statusen som en URL svarer med, eller hvorfor den ikke svarer. |
| `oneuptime in-container date` | Klokken til sonden. |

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

Sonder fra før 19.1 har `nslookup` i stedet for `oneuptime lookup`.

Sondens image har ikke noe skall og ingen andre verktøy. Vil du bruke dine egne, starter du en container som deler nettverket til sonden:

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

### Andre problemer

:::details Sonden stopper rett etter at den starter
Loggen nevner hva som mangler: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` eller `PROBE_ID is not set`. Når alle tre er satt, men ID-en og nøkkelen ikke stemmer med en sonde, avviser OneUptime dem, og sonden stopper med en gang, med OneUptimes svar i loggen: `No probe has this ID and key`. Kopier ID-en og nøkkelen på nytt med **Vis ID og nøkkel**.

Når ID-en tilhører en sonde, men nøkkelen ikke er dens nøkkel, sier sondens side det også, under tilkoblingsstatusen: når sonden sist ble avvist, og fra hvilken adresse, i 24 timer.
:::

:::details Sonden startet mens OneUptime ikke kunne nås
Den fortsetter å prøve, og kobler til så snart OneUptime svarer: 30 sekunder etter den første feilen, deretter omtrent en gang i minuttet. Hver feil logges med hva som gikk galt og når sonden prøver igjen, og begynner med `Failed to register probe`. Til den kobler til, svarer `/status/ready` at den ikke er registrert ennå.
:::

:::details Sonden er Frakoblet etter at verten startet på nytt
Den ble startet uten en omstartspolicy, så den forble stoppet. Start den med `docker start oneuptime-probe`, og gi den deretter policyen med `docker update --restart unless-stopped oneuptime-probe`, slik at den starter av seg selv etter neste omstart.
:::

:::details Sonden fungerte til noen tilbakestilte nøkkelen
**Tilbakestill sondenøkkel** på sondens side lager en ny nøkkel, og den gamle slutter straks å virke. Kopier den nye nøkkelen med **Vis ID og nøkkel**, sett den som `PROBE_KEY` og start sonden på nytt.

Til da sier sondens side det under tilkoblingsstatusen: når sonden sist ble avvist, fra hvilken adresse, og at nøkkelen den sender, er den den hadde før tilbakestillingen.
:::

:::details En selvhostet global sonde vises to ganger, og den gamle forblir Frakoblet
En global sonde kjennes bare igjen på nøkkelen. Startet med en ny nøkkel registreres den som en ny global sonde med samme navn, og hver monitor blir værende på den gamle, som forblir **Frakoblet**. Dette skjer når nøkkelen genereres på nytt, for eksempel av Helm-chartet under Argo CD eller `helm template` uten `gitops: argocd`. Serverens logg nevner da den nye sonden og sier hva du skal gjøre. OneUptime flytter aldri monitorene av seg selv: Alle med `REGISTER_PROBE_KEY` kan registrere en sonde med hvilket som helst navn, så et navn beviser ingenting. Nye monitorer får ikke lenger en global sonde som har vært **Frakoblet** i mer enn ett døgn.

For å få monitorene sjekket igjen gjør du ett av disse i Admin Dashboard, under **Innstillinger > Globale sonder**:

- Gi sonden den gamle nøkkelen tilbake. Velg **Vis ID og nøkkel** på den gamle raden, sett den nøkkelen som sondens `PROBE_KEY` (sondens `key` i verdiene til Helm-chartet, eller `GLOBAL_PROBE_1_KEY` i `config.env`), start sonden på nytt, og slett deretter den nye raden.
- Eller velg **Flytt monitorer** på den gamle raden, og velg den nye sonden. Hver monitor til den gamle sonden, i hvert prosjekt, flyttes til den i ett trinn. En monitor som allerede kjører på begge, beholder begge. Slett deretter den gamle raden.

Fest nøkkelen så den ikke endres igjen: Med Helm-chartet setter du sondens `key` eller `existingSecret`, eller `gitops: argocd` (se chartets [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details En overvåker sier at den ikke når en privat adresse
Sonder avviser private adresser til du tillater dem. Sett `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` på sonden og start den på nytt: se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access).
:::

Har du fortsatt problemer, oppretter du en sak på [GitHub](https://github.com/oneuptime/oneuptime) eller [kontakter kundestøtte](https://oneuptime.com/support).

## Neste steg

:::cards
- [Opprett en monitor](/docs/monitor/create-monitor): Velg hva som skal sjekkes, og hvilke sonder som sjekker det.
- [Inngangsport for innkommende forespørsler](/docs/probe/incoming-request-ingress): La tjenester uten internettilgang sende heartbeats gjennom sonden.
- [Pakkeopptak](/docs/probe/packet-capture): Ta opp trafikken sonden ser, fra dashbordet.
- [Tilgang til privat nettverk](/docs/self-hosted/private-network-access): La en sonde sjekke private adresser.
:::
