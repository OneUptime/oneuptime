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
- **En maskin i nettverket du vil overvåke.** Den trenger Docker, Docker Compose eller Kubernetes, en rute til tjenestene sonden skal sjekke, og utgående HTTPS til `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Installer en sonde

:::steps
### Opprett sonden

Åpne **Monitorer → Innstillinger → Sonder** og klikk på **Opprett Sonde**. Gi den et **Navn** og en **Beskrivelse**: begge er påkrevd. **Flere felt** inneholder **Sondelogo**, **Legg til på nye monitorer**, som gjør at hver ny monitor starter med denne sonden valgt, og **Etiketter**.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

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

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

Uten vertens nettverk, som i Kubernetes-Deployment ovenfor eller med Docker på et bridgenettverk, forlater sondens sjekker maskinen fra vertens egen adresse, som sonden ikke kan se fra innsiden av containeren sin. `PROBE_HOST_IP_ADDRESSES` forteller den adressen, slik at [Sikkerhetshendelser](/docs/telemetry/security-events) kjenner igjen sondens avspørringer, oppdagelser og monitorsjekker som dens eget arbeid. Kubernetes-Deployment setter den fra `status.hostIPs`, som inneholder begge adressene til en dual-stack-node; på Kubernetes eldre enn 1.29 bruker du `status.hostIP`. På et Docker-bridgenettverk oppgir du vertens adresse selv, for eksempel `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### Sjekk at den kobler til

I løpet av et minutt eller to viser sondens **Status** i tabellen **Egendefinerte sonder** **Tilkoblet**. Viser den fortsatt **Frakoblet**, står årsaken i sondens logg: se [Undersøk en frakoblet sonde](#undersøk-en-frakoblet-sonde).

### La sonden sjekke en monitor

En sonde sjekker bare monitorene den er lagt til. En ny monitor velger sondene sine i trinnet **Sonder og intervall** i **Opprett monitor**. For en monitor som finnes fra før, åpner du den og går til **Konfigurasjon → Sonder og intervall**. Siden har tre kort:

- **Overvåkingsintervall**: hvor ofte hver av overvåkerens sonder sjekker den. Velg et intervall, så lagres det med en gang. Syntetiske, Custom Code- og SSL-sertifikatovervåkere tilbys hvert 5. minutt eller sjeldnere; en overvåker som allerede har et kortere intervall, eller en tidsplan satt via API-et, beholder den og viser den i listen.
- **Sonder**: klikk på **Legg til sonde** og velg den egendefinerte sonden din. For at en sonde skal slutte å sjekke denne monitoren, slår du den av med **Rediger** i radens meny, eller sletter raden.
- **Sondeenighet**: hvor mange av monitorens sonder som må se det samme resultatet før statusen endres, skrevet inn i setningen «Endre statusen til denne overvåkeren når ... sonder er enige». La feltet stå tomt for alle. Bare sonder som er slått på og tilkoblet er med, så et høyere tall betyr også alle. Tallet lagres når du forlater feltet eller trykker **Enter**.

Monitorer som sonder ikke sjekker (Manuell, Innkommende forespørsel, Innkommende e-post, Server, Nettverksenhet og telemetrimonitorene), har ingen side Sonder og intervall.
:::

> [!TIP]
> En sonde som skal sjekke private adresser, som `http://10.0.0.5/health`, trenger `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Sonder avviser private adresser til du tillater dem: se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access). Hvis du ikke trenger passiv Syslog- eller flytinnsamling på vertsporter, sett `PROBE_SYSLOG_RECEIVER_ENABLED=false` og `PROBE_NETFLOW_RECEIVER_ENABLED=false` (eller bruk serverens `/install/probe`-skript, som slår dem av som standard).

## Oppdater en sonde

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Kjør deretter kommandoen fra [Kjør sonden](#kjør-sonden) på nytt.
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

Sondens side viser versjonen den kjører, under **Sondestatus**. En sonde eldre enn 17.1.0 kan ikke generere kodene til en [engangskodehemmelighet](/docs/monitor/monitor-secrets#logg-inn-med-en-engangskode): siden dens sier det, og det gjør også skjemaet til en monitor den sjekker. Det samme gjelder en sonde som er for gammel til å sende forespørselsteksten til en API-monitor når den er en JSON-matrise, én enkelt verdi eller tekst.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

Når en sonde kommer én hovedversjon eller mer bak OneUptime, varsles eierne én gang, med det den mangler og en lenke til denne delen; en sonde uten eiere varsler Prosjekteierne. De varsles igjen bare når den kommer bak en senere hovedversjon, eller når den kommer på etterskudd igjen etter å ha blitt oppdatert. Hver person velger hvordan de får vite det med **Sonde én hovedversjon bak**, under **Brukerinnstillinger → Varslingsinnstillinger**: i utgangspunktet på e-post. En sonde som bare ligger bak med mindre versjoner, sier det på siden sin, og ingen varsles.

## Hva en sonde sender når den sender livstegn

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| Felt | Sendes | Hva OneUptime gjør med det |
| --- | --- | --- |
| `probeVersion` | Med hver forespørsel | Lagrer versjonen sonden kjører. Siden dens og **Egendefinerte sonder** viser når den er eldre enn OneUptime, og eierne varsles én gang når den kommer én hovedversjon bak. |
| `probeCapabilities` | Med hver forespørsel | Gir sonden bare arbeidet den kan gjøre. En sjekk som trenger en nyere sonde, mislykkes, med en setning som sier at den må oppdateres. |
| `probeInterfaceAddresses` | Én gang i minuttet | Lagrer adressene på sondens nettverksgrensesnitt, og dem `PROBE_HOST_IP_ADDRESSES` gir den. [Sikkerhetshendelser](/docs/telemetry/security-events) kjenner igjen sondens egne avspørringer, oppdagelser og monitorsjekker i nettverksflytene dine på dem, og blokkeringslisten blokkerer dem aldri. Loopback-, link-local- og multicastadresser utelates. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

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
- **Overvåkernes HTTP-sjekker**: Website-, API-, Ekstern statusside-, Custom Code-, SSL-sertifikat-, syntetiske og domenemonitorer. SSL-sertifikat- og syntetiske monitorer bruker `HTTPS_PROXY_URL`, eller `HTTP_PROXY_URL` når bare den er satt.
- **Ikke de andre sjekkene.** Ping, Port, DNS, SNMP og de andre sjekkene som ikke er HTTP, kobler til direkte.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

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
| `Cannot assign requested address` | IPv6 er slått av i sondens nettverksnavnerom. Sjekk `net.ipv6.conf.all.disable_ipv6` og `net.ipv6.conf.lo.disable_ipv6`: `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` inne i sonden skriver `1` når det er slått av. Med vertsnettverk er dette vertens innstillinger. |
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

- **Hvilke verter som spørres:** oppdagede verter som verken har et SNMP-systemnavn eller et omvendt DNS-navn (PTR), og bare på private adresser (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) eller carrier-grade NAT-adresser (`100.64.0.0/10`). Offentlige adresser spørres aldri, og en vert der det omvendte DNS-oppslaget fra sonden ga et navn, får aldri en forespørsel. En vert der oppslaget feilet, fikk tidsavbrudd eller ble hoppet over da tidsbudsjettet for oppslagene var brukt opp, kan likevel bli spurt, selv om den har en PTR-post.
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
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Frist for å sjekke én overvåker, deretter oppgis sjekken og prøves igjen i neste syklus. Standarden øker når tidsgrensen for syntetiske skript heves, så et skript aldri blir avbrutt. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgrense for skriptene til syntetiske monitorer, i millisekunder. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Sett til `true` for å kjøre Chromium i syntetiske monitorer inne i sin egen sandkasse. Slå den bare på når sondens container kjører med en seccomp-profil som tillater sandkassen, som Playwrights: uten en kan ikke Chromium starte. Så lenge den er av, logger sonden en advarsel ved oppstart. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Maksimalt antall syntetiske monitorkjøringer som venter på en ledig nettleserplass på denne sonden før den slutter å hente flere, minimum 1. Standard er fire ganger sondens syntetiske samtidighet (minst 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgrense for skriptene til Custom Code-monitorer, i millisekunder. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Sett til `true` for at Website-, API-, Ekstern statusside- og Custom Code-monitorer på denne sonden skal kunne nå private adresser. Se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | SSL-sertifikat-, Website- og API-monitorer på denne sonden spør utstederen av et sertifikat om den har tilbakekalt sertifikatet, slik nettlesere gjør. Sett til `false` for å slutte å spørre, for eksempel på en sonde uten internettilgang. En utsteder sonden ikke når, regnes aldri som en tilbakekalling: sonden venter noen sekunder på hver responder den ikke når, omtrent én gang hvert 5. minutt. Se [SSL-sertifikat-monitor](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Minne, i megabyte, som denne sonden holder lister over tilbakekalte sertifikater (CRL-er) i, minimum 1. Hver CRL beholdes til utstederens neste oppdatering, høyst en time, og lastes deretter ned på nytt bare hvis den er endret. Hvis CRL-ene monitorene dine bruker ikke får plass, laster sonden ned noen av dem før det er tid, og logger en advarsel høyst én gang i timen. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Hvor mange nettverksenheter sonden poller samtidig. Øk den for en sonde som poller mange enheter. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Maksimalt antall traceroutes sonden kjører samtidig etter mislykkede nettverksmonitorkontroller, fra 1 til 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Maksimalt antall usendte kontrollresultater lagret i minnet på sonden mens OneUptime er opptatt, fra 1 til 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Maksimalt antall polleresultater for nettverksenheter sonden samler i én batchforespørsel til OneUptime, fra 1 til 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Maksimal ventetid i millisekunder før sonden sender en delvis batch med polleresultater for nettverksenheter, fra 0 til 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Maksimalt antall usendte polleresultater for nettverksenheter lagret i minnet på sonden mens OneUptime er opptatt, fra 1 til 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#hva-en-sonde-sender-når-den-sender-livstegn). |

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

Syslog-mottakeren videresender høyst `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` meldinger i minuttet, `600` som standard. Over det videresender den fortsatt meldingene den leser som nettverkshendelser, opptil like mange til, forkaster resten og logger hvor mange den forkastet.

`PROBE_NAME` og `PROBE_DESCRIPTION` leses bare av sonder som registrerer seg selv med `REGISTER_PROBE_KEY`, som sondene en selvhostet installasjon kjører for alle prosjekter. En egendefinert sonde henter navnet og beskrivelsen sin fra dashbordet.

## Feilsøking

### Undersøk en frakoblet sonde

En sonde markeres `Disconnected` når forespørslene den sender til OneUptime, slutter å lykkes. Sondens logg sier hvor hver mislykket forespørsel stoppet opp, så du sjelden må gjette.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Les miljøblokken som skrives ut ved oppstart

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### Finn feilrapporten

Hver mislykket forespørsel til OneUptime logger en blokk med `stalledAt` og `whatThisMeans`. `stalledAt` er fasen forespørselen aldri kom forbi:

| `stalledAt` | Hva det betyr |
| --- | --- |
| `SocketAssignment` | Ingenting forlot maskinen. Socket-utvalget var fullt, eller en konfigurert proxy fikk aldri opp CONNECT-tunnelen sin. |
| `TcpConnect` | Maskinen sendte SYN og fikk ingenting tilbake: en brannmur eller et sikkerhetsapparat kaster pakker, eller verten kan ikke nås. |
| `TlsHandshake` | TCP koblet til, TLS ble aldri ferdig. Som regel en mellomboks som inspiserer TLS. |
| `RequestSend` | Tilkoblet, men forespørselen ble aldri skrevet helt: den andre siden sluttet å lese. |
| `WaitingForServerResponse` | Forespørselen ble levert, og serveren sendte ingenting tilbake. **Sondens nettverk er i orden**: sjekk OneUptime-serveren, lastbalansereren og reverse proxyen. |
| `ResponseBody` | Serveren begynte å svare og stoppet opp underveis. |
| `Unknown` | Sonden kunne ikke se hvor forespørselen stoppet opp. Les tilkoblingens selvtest nedenfor som det neste. |

Den samme blokken rapporterer også `deadlineOverrunInMs`. Tok en frist på 45000ms mye lenger enn 45000ms i virkelig tid, var selve sondeprosessen blokkert: sjekk `probeProcess.eventLoopMaxDriftInMs` i blokken før du undersøker nettverket.

#### Les tilkoblingens selvtest

Etter tre feil på rad tester sonden den samme serveren ett lag om gangen (DNS, så TCP, så TLS, så en ekte HTTP-rundtur) og logger hvert trinn med tiden det tok. Det første trinnet som feiler, er svaret ditt. Når en proxy er konfigurert, tester sonden strekningen til proxyen, for det er den eneste strekningen den faktisk gjør. Testen kjører høyst én gang hvert femte minutt.

#### Følg med på trege forespørsler før de feiler

Forespørsler som lykkes, men tar lengre tid enn `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS`, logges med tiden de brukte. En sonde som begynner å logge forespørsler på 20 sekunder, er på vei til å passere fristen på 45 sekunder.
:::

På OneUptime-serverens side logges også en sondeforespørsel som besvares tregt, eller som sonden ga opp før et svar ble sendt, med sondens id. Disse to loggene til sammen forteller hvilken side av tilkoblingen feilen ligger på.

### En sonde er på etterskudd

En sonde er **På etterskudd** når monitorene ventet mer enn ett minutt etter sjekktidspunktet sitt, så de sjekkes sjeldnere enn innstilt. **Status** i tabellen **Egendefinerte sonder** viser da hvor langt på etterskudd den er, for eksempel 15 minutter: så lenge har monitoren som har ventet lengst, ventet etter sjekktidspunktet sitt. Siden til sonden sier det samme under **Monitorsjekker**, og siden når. For sondene som en selvhostet OneUptime kjører selv, sier OneUptime-tilstand i Admin-dashbordet også fra, med hvor langt og siden når. Det samme gjelder nettverksenhetene den poller: Når de venter mer enn ett minutt etter pollingtidspunktet sitt, viser **Status** også **På etterskudd**, og siden til sonden viser **Polling av nettverksenheter** med hvor langt og siden når. En enhet som venter på tur, beholder da statusen til monitorene sine i stedet for å gå offline, og eierne av sonden får beskjed én gang: se [Monitor for nettverksenhet](/docs/monitor/network-device-monitor#én-enhet-om-gangen). Hovedadministratorer får beskjed når en global sonde kommer på etterskudd, og en [sondestatusmonitor](/docs/monitor/probe-status-monitor) kan utløse et varsel når en av dine gjør det.

En sonde kan også komme på etterskudd fordi OneUptime ikke gir den arbeidet sitt: App-replikaene til OneUptime avviser de fleste av sondenes forespørsler om arbeid fordi de har for mye å gjøre, og alle sondene kommer på etterskudd samtidig. Siden til sonden sier det da, og siden når, i stedet for hva som må endres på sonden. Ingenting på sonden må endres, og den tar igjen etterslepet så snart OneUptime deler ut arbeidet igjen. På en selvhostet OneUptime nevner OneUptime-tilstand i Admin-dashbordet disse App-replikaene og sier hva du skal gjøre, først å starte dem på nytt. Hovedadministratorer får beskjed gjennom [Varslinger om brudd](/docs/emails/email-providers#få-beskjed-når-e-post-eller-sondene-stopper), og hver av disse replikaene skriver en linje `Probe alarm:` i loggen sin.

En sonde sjekker opptil `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer samtidig, 10 med standardinnstillingene, og ber om flere så snart den har plass. Den ber om monitorene sine på samme tidspunkt hvert minutt, og når det som står for tur ikke blir unnagjort før neste minutt, ber den fra da av tidligere i minuttet, så monitorene fortsatt sjekkes hvert minutt. Den kommer på etterskudd når flere monitorer står for tur enn den kan sjekke, for eksempel når mange av sjekkene varer til de får tidsavbrudd. Slik tar den igjen etterslepet:

- Oppdater sonden. En eldre sonde ber om monitorene sine bare én gang i minuttet, så den sjekker høyst `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer i minuttet.
- La den sjekke flere monitorer samtidig: øk `PROBE_MONITORING_WORKERS`, og start sonden på nytt. For sondene som en selvhostet OneUptime kjører, er det `GLOBAL_PROBE_1_MONITORING_WORKERS` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` for sonden med navnet i `GLOBAL_PROBE_2_NAME`), eller sondens `monitoringWorkers` i verdiene til Helm-chartet.
- Gi den mer CPU og minne, eller kjør en kopi til med samme `PROBE_ID` og samme `PROBE_KEY`: kopiene deler monitorene.

En sonde poller opptil `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` nettverksenheter samtidig, 25 med standardinnstillingene, og ber om flere så snart den har plass. Den kommer på etterskudd med dem når flere enheter står for tur enn den kan polle, for eksempel når mange av dem ikke svarer og pollingen deres varer til de får tidsavbrudd. Slik tar den igjen etterslepet:

- Oppdater sonden. En eldre sonde ber om enhetene sine bare én gang i minuttet, og poller derfor høyst `NETWORK_DEVICE_POLL_FETCH_LIMIT` enheter i minuttet, 250 som standard.
- La den polle flere enheter samtidig: øk `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, og start sonden på nytt. For sondene en selvhostet OneUptime kjører, er det `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` for sonden med navnet i `GLOBAL_PROBE_2_NAME`), eller sondens `networkDevicePollConcurrency` i verdiene til Helm-chartet.
- Gi den mer CPU og minne, eller kjør en kopi til med samme `PROBE_ID` og samme `PROBE_KEY`: kopiene deler enhetene.
- Flytt noen av enhetene dens til en annen sonde.

Mens den er på etterskudd med enhetene, sier siden dens hvor mange den poller i minuttet, hvor mange den må polle for å polle hver enhet så ofte som innstilt, og hva `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` skal settes til på hvor mange kopier for å holde tritt. Varselet eierne får, sier det samme. For sondene som en selvhostet OneUptime kjører selv, sier OneUptime-tilstand i Admin-dashbordet hva som skal settes.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Andre problemer

:::details Sonden stopper rett etter at den starter
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details Sonden fungerte til noen tilbakestilte nøkkelen
**Tilbakestill sondenøkkel** på sondens side lager en ny nøkkel, og den gamle slutter straks å virke. Kopier den nye nøkkelen med **Vis ID og nøkkel**, sett den som `PROBE_KEY` og start sonden på nytt.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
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
