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
- **En maskine i det netværk, du vil overvåge.** Den skal have Docker, Docker Compose eller Kubernetes, en rute til de tjenester, sonden skal tjekke, og udgående HTTPS til `ONEUPTIME_URL`. Udgående HTTPS til internettet er valgfrit: se [Når en sonde mister sin internetadgang](#når-en-sonde-mister-sin-internetadgang).

## Installér en sonde

:::steps
### Opret sonden

Åbn **Monitorer → Indstillinger → Sonder**, og klik på **Opret Sonde**. Giv den et **Navn** og en **Beskrivelse**: begge er påkrævede. **Flere felter** rummer **Sondelogo**, **Tilføj til nye monitorer**, som får hver ny monitor til at starte med denne sonde valgt, og **Etiketter**.

På en selvhostet OneUptime kan en masteradministrator i stedet oprette en global sonde, som alle projekter kan bruge, i Admin Dashboard under **Indstillinger > Globale sonder**. Der er **Tilføj til nye monitorer** under **Flere felter** slået til fra start: nye monitorer starter med sonden valgt, undtagen i et projekt, der har slået **Tilføj globale sonder til nye monitorer** fra på denne side. For at sætte sonden på de monitorer, der allerede findes, skal du vælge **Tilføj til eksisterende monitorer** i dens menu, som siger, hvor mange monitorer det er, før den tilføjer sonden. Den tilføjer den til hver monitor, en sonde tjekker, men ikke i de projekter og ikke til en monitor, der er lavet til en netværksenhed, som beholder sin enheds sonde. En monitor, som nogen har fjernet sonden fra, får den igen.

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
Læg først sondens nøgle i en Secret, så Deployment'en ikke indeholder den:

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

Hver opsætning starter sonden igen, når den går ned, og når dens vært genstarter: Docker og Docker Compose med genstartspolitikken `unless-stopped`, som installationsscriptet også sætter, og Kubernetes med sin Deployment. En sonde, der er startet med en ældre kommando, uden `--restart`, forbliver stoppet efter en genstart: giv den politikken med `docker update --restart unless-stopped oneuptime-probe`.

Hver opsætning starter sonden fra imaget af den udgivelse, denne OneUptime kører, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, ligesom installationsscriptet og kommandoen på sondens side gør, så sonden kører hvert tjek, OneUptime giver den. Denne dokumentation nævner udgivelsen af den OneUptime, der leverer den: på en selvhostet OneUptime skal du åbne den der eller kopiere kommandoen fra sondens side.

Uden værtens netværk, som i Kubernetes-Deployment ovenfor eller med Docker på et bridgenetværk, forlader sondens kontroller maskinen fra værtens egen adresse, som sonden ikke kan se inde fra sin container. `PROBE_HOST_IP_ADDRESSES` fortæller den adressen, så [Sikkerhedshændelser](/docs/telemetry/security-events) genkender sondens forespørgsler, opdagelser og monitortjek som dens eget arbejde. Kubernetes-Deployment sætter den fra `status.hostIPs`, som rummer begge adresser på en dual-stack-node; på Kubernetes ældre end 1.29 bruger du `status.hostIP`. På et Docker-bridgenetværk angiver du selv værtens adresse, f.eks. `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

Kubernetes-Deployment'en sætter også `enableServiceLinks: false`. Ellers giver Kubernetes sonden en variabel for hver Service i dens namespace, og en, der hedder `redis`, `database` eller `clickhouse`, giver den en værdi som `REDIS_PORT=tcp://10.96.12.7:6379` under navnet på en OneUptime-indstilling: sonden ignorerer den og siger det i sin log. Kubernetes genstarter sonden, når `/status/live` holder op med at svare, og regner den for klar, så snart `/status/ready` siger, at den har forbundet til OneUptime.

Dette kører alle slags monitorer undtagen syntetiske. Til dem skal sonden have en `browser-runner` ved siden af sig, som installationsscriptet også starter: se [Kør syntetiske monitorer](#kør-syntetiske-monitorer).

### Tjek, at den forbinder

Inden for et minut eller to viser sondens **Status** i tabellen **Brugerdefinerede sonder** **Forbundet**. Viser den stadig **Afbrudt**, står årsagen i sondens log: se [Undersøg en afbrudt sonde](#undersøg-en-afbrudt-sonde).

### Lad sonden tjekke en monitor

En sonde tjekker kun de monitorer, den er føjet til. En ny monitor vælger sine sonder i trinnet **Sonder og interval** i **Opret monitor**. For en eksisterende monitor skal du åbne den og gå til **Konfiguration → Sonder og interval**. Siden har tre kort:

- **Overvågningsinterval**: hvor ofte hver af overvågningens sonder tjekker den. Vælg et interval, og det gemmes med det samme. Syntetiske, Custom Code- og SSL-certifikatovervågninger tilbydes hvert 5. minut eller sjældnere; en overvågning, der allerede har et kortere interval eller en tidsplan sat via API'et, beholder den og viser den på listen.
- **Sonder**: klik på **Tilføj sonde**, og vælg din brugerdefinerede sonde. For at en sonde holder op med at tjekke denne monitor skal du slå den fra med **Rediger** i rækkens menu eller slette rækken.
- **Sondeenighed**: hvor mange af monitorens sonder der skal se det samme resultat, før dens status ændres, skrevet ind i sætningen "Skift denne overvågnings status, når ... sonder er enige". Lad feltet stå tomt for dem alle. Kun sonder, der er slået til og forbundet, er med, så et højere tal betyder også dem alle. En sonde, der i 15 minutter eller længere ikke har kunnet tjekke denne monitor, for eksempel en sonde uden browser ved en syntetisk monitor, er ikke med, før den tjekker monitoren igen. Tallet gemmes, når du forlader feltet eller trykker på **Enter**.

Monitorer, som sonder ikke tjekker (Manuel, Indgående anmodning, Indgående e-mail, Server, Netværksenhed og telemetrimonitorerne), har ingen side Sonder og interval.
:::

> [!TIP]
> En sonde, der skal tjekke private adresser som `http://10.0.0.5/health`, skal have `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Sonder afviser private adresser, indtil du tillader dem: se [Adgang til privat netværk](/docs/self-hosted/private-network-access). Hvis du ikke har brug for passiv Syslog- eller flow-indsamling på værtsporte, kan du sætte `PROBE_SYSLOG_RECEIVER_ENABLED=false` og `PROBE_NETFLOW_RECEIVER_ENABLED=false` (eller bruge din servers `/install/probe`-script, som slår dem fra som standard).

## Kør syntetiske monitorer

Sonden har ingen egne browsere. [Syntetiske monitorer](/docs/monitor/synthetic-monitor) kører i en anden container ved siden af den, `browser-runner` (`oneuptime/browser-runner`), som indeholder Chromium og Firefox. Uden den tjekker sonden alle andre slags monitorer, men en syntetisk monitor, som ingen anden sonde tjekker, bliver slet ikke tjekket: dens side siger det, og dens ejere får det at vide én gang. Installationsscriptet starter en `browser-runner` ved siden af sonden. Med de andre metoder sætter du sonden sådan op:

:::tabs
@tab Docker
Start `browser-runner`:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

Fjern derefter sonden med `docker rm -f oneuptime-probe`, og kør den igen med tre linjer mere:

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

Start derefter begge med `docker compose up -d`.
@tab Kubernetes
Føj `browser-runner` til sondens pod i `oneuptime-probe.yaml`, og disse linjer til sondens egen container:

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

Anvend den derefter med `kubectl apply -f oneuptime-probe.yaml`. Med sin hukommelsesgrænse på 2Gi kører `browser-runner` ét syntetisk tjek ad gangen: [Syntetisk monitor](/docs/monitor/synthetic-monitor#grænser) siger, hvad flere tjek på én gang kræver.
@tab install.sh
Installationsscriptet starter begge. For en sonde, der blev installeret før OneUptime 18.8, skal du køre `install.sh` igen med samme ID og nøgle: det tilføjer `browser-runner` og beholder indstillingerne i sondens `.env`.
:::

`browser-runner` lytter kun på `127.0.0.1` og tager kun imod et tjek med den nøgle, den skriver i den delte mappe, hver gang den starter, så kun sonden bruger den. Den kører som sondens bruger, `65532`, så sonden kan læse nøglen.

Bruger et andet program port 4100, som på en server, der selv kører OneUptime, så sæt `PORT` på `browser-runner` til en ledig port, og den samme port i `PROBE_BROWSER_RUNNER_URL`. Installationsscriptet tager `PROBE_BROWSER_RUNNER_PORT`. Går sonden [gennem en proxy](#forbind-gennem-en-proxy), så giv `browser-runner` samme `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` og `NO_PROXY`: dens browsere går også gennem proxyen.

:::details Endnu en global sonde med Docker Compose
Docker Compose starter én `browser-runner`, til `probe-1`. Kører du også `probe-2` fra `docker-compose.base.yml`, skal den have sin egen i `docker-compose.override.yml`. Kør derefter `npm start`:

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

## Hvad en sonde skal bruge for at pinge

Sondens image kører som brugeren `65532`, ikke som root. Docker, og Kubernetes med de fleste containerruntimes, giver en container capability'en `NET_RAW`, og imaget giver den videre til `ping`, netværksopdagelse og pakkeopsamlinger. En sonde, der er startet med en af kommandoerne ovenfor, har ikke brug for andet.

En sonde, der ikke kan pinge, siger det på sin side under **Selvtjek** med begrundelsen. Den har brug for en af disse:

- **Capability'en `NET_RAW`.** Tilføj den med `--cap-add NET_RAW` i Docker, `cap_add` i Docker Compose eller `securityContext.capabilities.add` i Kubernetes. Med en Docker-udgivelse før 26 skal du udelade `no-new-privileges`: den holder capability'en fra enhver anden bruger end root.
- **En `net.ipv4.ping_group_range`, der omfatter dens bruger.** Med værtsnetværk er det værtens værdi, der gælder: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. I Kubernetes sætter du den under `securityContext.sysctls` i sondens pod. Det er nok til Ping- og IP-monitorer og til opdagelse, men ikke til pakkeopsamlinger.

En modtager på en port under 1024, såsom UDP 162 til SNMP-traps, har på samme måde brug for capability'en `NET_BIND_SERVICE` eller en `net.ipv4.ip_unprivileged_port_start`, der ikke er højere end porten.

## Opdater en sonde

En sonde kører udgivelsen fra det image, den blev startet fra. For at opdatere den skal du starte den igen med samme sonde-ID og nøgle fra imaget af den udgivelse, OneUptime kører, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. Imaget `oneuptime/probe:release` er altid den nyeste udgivelse, som kan være nyere end en selvhostet OneUptime.

En sonde til en server, der følger den stabile kanal, kan i stedet køre `oneuptime/probe:stable`, den nyeste stabile udgivelse: se [Udgivelseskanaler](/docs/installation/upgrading#udgivelseskanaler).

Den [`browser-runner`](#kør-syntetiske-monitorer), der står ved siden af en sonde, kommer fra samme udgivelse: opdater `oneuptime/browser-runner` sammen med sonden og på samme måde. `update.sh` opdaterer begge.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Kør derefter kommandoen fra [Kør sonden](#kør-sonden) igen.
@tab Docker Compose

Sæt sondens `image` i `docker-compose.yml` til `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, og kør derefter:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Skriv det samme image i `oneuptime-probe.yaml`, så det bliver ved, når filen anvendes igen.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` ligger i sondens mappe, `./oneuptime-probe`, medmindre du sætter `ONEUPTIME_PROBE_DIR`. Det spørger OneUptime, hvilken udgivelse den kører, starter sonden fra den udgivelses image og skriver udgivelsen i sondens `.env`. Når OneUptime ikke kan nås, ændrer det intet og siger det. For en sonde, der blev installeret, før installationsscriptet skrev `update.sh`, skal du køre `install.sh` igen med samme ID og nøgle.

For at holde sonden på OneUptimes udgivelse, uden at nogen kører `update.sh`, skal du sætte `ONEUPTIME_PROBE_DAILY_UPDATE=true`, når du kører `install.sh`: det føjer `update.sh` til crontab'en for den bruger, der kører det, én gang om dagen.
:::

Sondens side viser den version, den kører, under **Sondestatus**. En sonde ældre end 17.1.0 kan ikke generere koderne til en [engangskodehemmelighed](/docs/monitor/monitor-secrets#log-ind-med-en-engangskode): dens side siger det, og det gør formularen for en monitor, den kontrollerer, også. Det samme gælder en sonde, der er for gammel til at sende en API-monitors anmodningstekst, når den er et JSON-array, en enkelt værdi eller tekst, eller til at bede om det [LDAP-svar](/docs/monitor/port-monitor#katalogservere), som en port-monitor kræver.

En sonde på en senere udgivelse end OneUptime, f.eks. en, der er startet fra `oneuptime/probe:release`, før en selvhostet OneUptime blev opgraderet til den, siger det også på sin side, med det image af OneUptimes udgivelse, den skal startes fra.

Når en sonde kommer en hovedversion eller mere bagud for OneUptime, får dens ejere besked én gang, med det, den mangler, og et link til dette afsnit; en sonde uden ejere giver Projektejerne besked. De får først besked igen, når den kommer bagud for en senere hovedversion, eller når den kommer bagud igen efter at være blevet opdateret. Hver person vælger, hvordan de hører om det, med **Sonde en hovedversion bagud** under **Brugerindstillinger → Notifikationsindstillinger**: fra start via e-mail. En sonde, der kun er bagud med mindre versioner, viser det på sin side, og ingen får besked.

## Hvad en sonde sender, når den melder sig

Hver forespørgsel, sonden sender, har dens ID og nøgle, den udgivelse, den kører, og hvad den kan, og én gang i minuttet melder den sig med de adresser, den kender sig selv ved, og hvad der er gået galt på den, siden den sidst meldte sig. Intet andet om dit netværk sendes ud over resultaterne af dens tjek, og hvad dens advarsler og fejl siger.

Hver anmodning nævner også sonden og dens udgivelse i headeren `User-Agent`, såsom `OneUptime-Probe/19.0.0`. En firewall foran en selvhostet OneUptime kan lade sonder komme igennem på det navn: se [Lad sonder, agenter og CLI'en komme gennem en firewall](/docs/installation/docker-compose#lad-sonder-agenter-og-clien-komme-gennem-en-firewall).

| Felt | Sendes | Hvad OneUptime gør med det |
| --- | --- | --- |
| `probeVersion` | Med hver forespørgsel | Gemmer den version, sonden kører. Dens side og **Brugerdefinerede sonder** viser, når den er ældre end OneUptime, og dens ejere får besked én gang, når den kommer en hovedversion bagud. |
| `probeCapabilities` | Med hver forespørgsel | Giver sonden kun det arbejde, den kan udføre. Et tjek, der kræver en nyere sonde, mislykkes med en sætning om at opdatere den. |
| `probeInterfaceAddresses` | Én gang i minuttet | Gemmer adresserne på sondens netværksgrænseflader og dem, `PROBE_HOST_IP_ADDRESSES` giver den. [Sikkerhedshændelser](/docs/telemetry/security-events) genkender ud fra dem sondens egne forespørgsler, opdagelser og monitortjek i dine netværksflows, og blokeringslisten blokerer dem aldrig. Loopback-, link-local- og multicastadresser udelades. |
| `recentProblems` | Når den melder sig, og der er noget nyt | Gemmer i 24 timer, kun i Valkey, de advarsler og fejl, sonden har logget (højst de seneste 50), hver gang den ikke kunne nå OneUptime, og de indstillinger, den udskrev ved opstart, sendt én gang og derefter hver time. Nøgler og adgangskoder er skjult, som i dens log. Dens side viser dem under **Seneste problemer** og **Opstartsindstillinger** for Projektejere og Projektadministratorer. Sendes ikke, når sonden blev startet med `PROBE_SEND_RECENT_LOGS=false`. |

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
- **Overvågningers HTTP-tjek**: Website-, API-, Ekstern statusside-, SSL-certifikat-, syntetiske og domænemonitorer. SSL-certifikat- og syntetiske monitorer bruger `HTTPS_PROXY_URL`, eller `HTTP_PROXY_URL`, når kun den er sat. Custom Code-monitorers anmodninger sendes direkte, uden om proxyen.
- **Ikke de andre tjek.** Ping, Port, DNS, SNMP og de andre tjek, der ikke er HTTP, forbinder direkte.

En post i `NO_PROXY` er et værtsnavn (`api.internal`), et domæne med et punktum foran eller `*.` for hvert navn under det (`.internal.example.com`), begge med en `:port`, en adresse (`10.0.0.5`, `fd00::5`), et adresseinterval (`10.0.0.0/8`, `fd00::/8`) eller `*` for alt. Et interval matcher en monitor, hvis URL indeholder en adresse i det, ikke et værtsnavn, der slås op til en adresse i det: angiv også sådanne navne. Hver monitor læser listen på samme måde, og sonden logger ved opstart en advarsel for hver post, den ikke kan læse, og som den ignorerer. Navnene med små bogstaver, `http_proxy`, `https_proxy` og `no_proxy`, samt `HTTP_PROXY` og `HTTPS_PROXY` virker også.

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
| `Cannot assign requested address` | IPv6 er slået fra i sondens netværksnavnerum. Tjek `net.ipv6.conf.all.disable_ipv6` og `net.ipv6.conf.lo.disable_ipv6`: I [en container, der deler sondens netværk](#test-indefra-sonden), udskriver `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` `1`, når det er slået fra. Med værtsnetværk er det værtens indstillinger. |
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

- **Hvilke værter der spørges:** alle fundne værter uden et SNMP-systemnavn, og kun på private adresser (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) eller carrier-grade NAT-adresser (`100.64.0.0/10`). Offentlige adresser spørges aldrig. Værter, der heller ikke har et reverse-DNS-navn (PTR), spørges først, og derefter dem, der har et.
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
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Frist for at tjekke én monitor. Et tjek, der ikke er færdigt inden da, er mislykket, og monitoren tjekkes igen i næste cyklus. Standarden vokser, når tidsgrænsen for syntetiske scripts hæves, så et script aldrig afbrydes. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgrænse for syntetiske monitorers scripts, i millisekunder. |
| `PROBE_BROWSER_RUNNER_URL` | ingen | Hvor sondens `browser-runner` svarer, for eksempel `http://127.0.0.1:4100`. Uden den kører sonden ingen syntetiske monitorer. Se [Kør syntetiske monitorer](#kør-syntetiske-monitorer). |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | ingen | Den fil, som `browser-runner` skriver sin nøgle i. Sonden sender nøglen med hvert tjek. |
| `PROBE_BROWSER_RUNNER_KEY` | ingen | Selve nøglen, til en sonde og en `browser-runner`, der ikke deler en mappe: sæt den samme på begge. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | En indstilling på `browser-runner`: sæt den dér til `true` for at køre Chromium i syntetiske monitorer inde i sin egen sandkasse. Slå den kun til, når dens container kører med en seccomp-profil, der tillader sandkassen, som Playwrights: uden en kan Chromium ikke starte. Så længe den er slået fra, logger `browser-runner` en advarsel ved opstart. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Maksimalt antal syntetiske monitorkørsler, der venter på en ledig browserplads på denne sonde, før den stopper med at hente flere, minimum 1. Som standard fire gange sondens syntetiske samtidighed (mindst 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgrænse for Custom Code-monitorers scripts, i millisekunder. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Sæt til `true`, så Website-, API-, Ekstern statusside- og Custom Code-monitorer på denne sonde må nå private adresser. Se [Adgang til privat netværk](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | SSL-certifikat-, Website- og API-monitorer på denne sonde spørger et certifikats udsteder, om den har tilbagekaldt certifikatet, som browsere gør. Sæt til `false` for at holde op med at spørge, for eksempel på en sonde uden internetadgang. En udsteder, sonden ikke kan nå, regnes aldrig som en tilbagekaldelse: sonden venter nogle sekunder på hver responder, den ikke kan nå, cirka én gang hvert 5. minut. Se [SSL-certifikat-monitor](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Hukommelse i megabyte, som denne sonde gemmer lister over tilbagekaldte certifikater (CRL'er) i, minimum 1. Hver CRL gemmes til udstederens næste opdatering, højst en time, og hentes derefter kun igen, hvis den er ændret. Hvis de CRL'er, dine monitorer bruger, ikke kan være der, henter sonden nogle af dem, før det er tid, og logger en advarsel højst én gang i timen. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Hvor mange netværksenheder sonden poller ad gangen. Hæv den for en sonde, der poller mange enheder. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Maksimalt antal traceroutes sonden kører samtidig efter fejlede netværksmonitortjek, fra 1 til 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Sæt til `false` for at rapportere hvert fejlet tjek af en offentlig adresse, mens sonden har mistet den internetadgang, den havde, i stedet for at holde resultatet tilbage, til sonden er tilbage. Se [Når en sonde mister sin internetadgang](#når-en-sonde-mister-sin-internetadgang). |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | Sæt til `false` i et netværk uden internetadgang: så spørger sonden ingen websteder på internettet, om den er online, og rapporterer hvert fejlet tjek, som det er. Se [Når en sonde mister sin internetadgang](#når-en-sonde-mister-sin-internetadgang). |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Maksimum antal usendte kontrolresultater i hukommelsen på sonden, mens OneUptime har travlt eller ikke kan nås, fra 1 til 50000. Tilsammen fylder de højst 256 MB. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Maksimum antal netværksenhedspollinger, sonden samler i én batchforespørgsel til OneUptime, fra 1 til 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Maksimal ventetid i millisekunder, før sonden sender en delvis batch med netværksenhedspollinger, fra 0 til 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Maksimum antal usendte netværksenhedspollinger i hukommelsen på sonden, mens OneUptime har travlt, fra 1 til 20000. Tilsammen fylder de højst 256 MB. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Sæt til `false` for ikke at sende nogen af de advarsler og fejl, sonden logger, de gange, den ikke kunne nå OneUptime, eller dens opstartsindstillinger, når den melder sig: de bliver i dens egen log. Se [Hvad en sonde sender, når den melder sig](#hvad-en-sonde-sender-når-den-melder-sig). |

For de sonder, som en selvhostet OneUptime kører, er `PROBE_SEND_RECENT_LOGS` det samme som `GLOBAL_PROBE_1_SEND_RECENT_LOGS` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` for sonden med navnet i `GLOBAL_PROBE_2_NAME`) eller `probes.<name>.sendRecentLogs` i Helm-chartets værdier.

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

Syslog-modtageren videresender højst `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` beskeder i minuttet, `600` som standard. Derover videresender den stadig beskederne fra en enhed, der har sendt mindre end en tiendedel af det, op til lige så mange igen, og dem, den læser som netværksbegivenheder, op til lige så mange igen. Den kasserer resten og logger, hvor mange den kasserede, og hvilken adresse der sendte flest.

Så længe OneUptime ikke kan nås, også når sonden starter før OneUptime, gemmer sonden de SNMP-traps, syslog-beskeder og flowposter, der kommer ind, og sender dem, når OneUptime svarer, de ældste først. Den gemmer op til 2.000 traps, 5.000 beskeder og 15.000 flowposter, færre når de er store; derudover kasserer den de ældste og logger hvor mange. De ligger kun i sondens hukommelse, så de går tabt, når sonden genstartes.

Sonden gemmer også det, dens tjek finder imens, og sender det med tidspunktet for hvert tjek. Et resultat venter, til dets monitor skal tjekkes næste gang, højst et døgn, og udelades, når et nyere følger efter. Der venter højst `PROBE_INGEST_MAX_QUEUE_SIZE` resultater, også de kun i sondens hukommelse.

`PROBE_NAME` og `PROBE_DESCRIPTION` læses kun af sonder, der selv registrerer sig med `REGISTER_PROBE_KEY`, som de sonder, en selvhostet installation kører for alle projekter. En sådan sonde angiver sit navn og sin beskrivelse igen, hver gang den starter, så de ændres i disse variabler og ikke i Admin Dashboard. En brugerdefineret sonde henter sit navn og sin beskrivelse fra dashboardet.

## Fejlfinding

### Undersøg en afbrudt sonde

En sonde markeres `Disconnected`, når dens forespørgsler til OneUptime ikke længere lykkes. Sondens log siger, hvor hver mislykket forespørgsel gik i stå, så du sjældent behøver at gætte.

Når sonden når OneUptime igen, kan du læse det samme på dens side uden en shell på dens vært. **Seneste problemer** siger, fra hvornår til hvornår den ikke kunne nå OneUptime, hvor mange forespørgsler der fejlede, hvor de gik i stå, og hvordan dens forbindelsesselvtest gik, og viser de advarsler og fejl, den loggede. **Opstartsindstillinger** viser den miljøblok, den udskrev ved opstart. Begge vises for Projektejere og Projektadministratorer i 24 timer; en global sondes står under **OneUptime-tilstand > Globale sonder** i Admin Dashboard. Mens sonden ikke kan nå OneUptime, kan den intet sende, så læs dens log.

:::steps
#### Læs miljøblokken, der udskrives ved start

Hver sonde udskriver sine indstillinger ved opstart på en linje, der begynder med `Settings of this probe`: den OneUptime-URL, den bruger, dens frist for forespørgsler, dens proxyindstillinger, de DNS-resolvere, den har arvet, dens version og det operativsystem, den kører på. Dens side viser dem under **Opstartsindstillinger**. Tag dem med, hver gang du rapporterer et problem.

#### Find fejlrapporten

Hver mislykket forespørgsel til OneUptime logger en linje med `stalledAt` og hvad det betyder. `stalledAt` er den fase, forespørgslen aldrig kom forbi:

| `stalledAt` | Hvad det betyder |
| --- | --- |
| `SocketAssignment` | Intet forlod maskinen. Socket-puljen var fyldt op, eller en konfigureret proxy fik aldrig sin CONNECT-tunnel op. |
| `TcpConnect` | Maskinen sendte SYN og fik intet tilbage: en firewall eller et sikkerhedsudstyr smider pakker væk, eller værten kan ikke nås. |
| `TlsHandshake` | TCP forbandt, TLS blev aldrig færdig. Som regel en mellemboks, der inspicerer TLS. |
| `RequestSend` | Forbundet, men forespørgslen blev aldrig skrevet helt: den anden ende holdt op med at læse. |
| `WaitingForServerResponse` | Forespørgslen blev leveret, og serveren sendte intet tilbage. **Sondens netværk er i orden**: tjek OneUptime-serveren, dens load balancer og dens reverse proxy. |
| `ResponseBody` | Serveren begyndte at svare og gik i stå undervejs. |
| `Unknown` | Sonden kunne ikke se, hvor forespørgslen gik i stå. Forbindelsens selvtest nedenfor er det næste, du skal læse. |

#### Læs forbindelsens selvtest

Efter tre fejl i træk tester sonden den samme server ét lag ad gangen (DNS, så TCP, så TLS, så en rigtig HTTP-rundtur) og logger hvert trin med dets tid. Det første trin, der fejler, er dit svar. Når der er konfigureret en proxy, tester sonden strækningen til proxyen, for det er den eneste strækning, den faktisk laver. Testen kører højst én gang hvert femte minut.

#### Hold øje med langsomme forespørgsler, før de fejler

Forespørgsler, der lykkes, men tager længere end `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS`, logges med deres tid. En sonde, der begynder at logge forespørgsler på 20 sekunder, er på vej til at overskride fristen på 45 sekunder.
:::

På OneUptime-serverens side logges også en sondeforespørgsel, der besvares langsomt, eller som sonden opgav, før der blev sendt et svar, med sondens id. Disse to logs tilsammen fortæller, hvilken side af forbindelsen fejlen ligger på.

### En sonde er bagud

En sonde er **Bagud**, når dens monitorer venter mere end et minut efter deres tjektidspunkt, så de tjekkes sjældnere end indstillet. Dens **Status** i tabellen **Brugerdefinerede sonder** viser så, hvor langt bagud den er, for eksempel 15 minutter: så længe har dens monitor, der har ventet længst, ventet efter sit tjektidspunkt. Dens side siger det samme under **Monitortjek**, og siden hvornår. For de sonder, som en selvhostet OneUptime selv kører, siger OneUptime-tilstand i Admin-dashboardet det også, med hvor langt bagud og siden hvornår. Det samme gælder de netværksenheder, den poller: Når de venter mere end et minut efter deres pollingtidspunkt, viser dens **Status** også **Bagud**, og dens side viser **Polling af netværksenheder** med hvor langt og siden hvornår. En enhed, der venter på sin tur, beholder så sine monitorers status i stedet for at gå offline, og sondens ejere får besked én gang: se [Netværksenheds-monitor](/docs/monitor/network-device-monitor#én-enhed-ad-gangen). Hovedadministratorer får besked, når en global sonde kommer bagud, og en [sondestatusmonitor](/docs/monitor/probe-status-monitor) kan udløse en advarsel, når en af dine gør.

En sonde kan også komme bagud, fordi OneUptime ikke giver den dens arbejde: OneUptimes App-replikaer afviser de fleste af sondernes anmodninger om arbejde, fordi de har for travlt, og alle sonder kommer bagud på én gang. Dens side siger det så, og siden hvornår, i stedet for hvad der skal ændres på sonden. Intet på sonden skal ændres, og den indhenter det, så snart OneUptime deler arbejdet ud igen. På en selvhostet OneUptime nævner OneUptime-tilstand i Admin-dashboardet de App-replikaer og siger, hvad du skal gøre, først at genstarte dem. Hovedadministratorer får besked via deres [Besked om nedbrud](/docs/emails/email-providers#få-besked-når-e-mail-eller-sonderne-stopper), og hver af de replikaer skriver en linje `Probe alarm:` i sin log.

En sonde tjekker op til `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer ad gangen, 500 med sine standardindstillinger, og beder om flere, så snart den har plads. Den beder om sine monitorer på samme tidspunkt hvert minut, og når det, der står for tur, ikke kan nås før det næste minut, beder den fra da af tidligere i minuttet, så dens monitorer stadig tjekkes hvert minut. Den kommer bagud, når flere monitorer står for tur, end den kan tjekke, for eksempel når mange af deres tjek løber, til de får timeout. Sådan indhenter den det:

- Opdater sonden. En ældre sonde beder kun om sine monitorer én gang i minuttet, så den tjekker højst `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer i minuttet.
- Lad den tjekke flere monitorer ad gangen: hæv `PROBE_MONITORING_WORKERS`, og genstart sonden. For de sonder, som en selvhostet OneUptime kører, er det `GLOBAL_PROBE_1_MONITORING_WORKERS` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` for sonden med navnet i `GLOBAL_PROBE_2_NAME`) eller sondens `monitoringWorkers` i Helm-chartets værdier.
- Giv den mere CPU og hukommelse, eller kør endnu en kopi af den med samme `PROBE_ID` og samme `PROBE_KEY`: kopierne deler dens monitorer.

En sonde poller op til `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` netværksenheder ad gangen, 25 med sine standardindstillinger, og beder om flere, så snart den har plads. Den kommer bagud med dem, når flere enheder står for tur, end den kan polle, for eksempel når mange af dem ikke svarer, og deres polling løber, til den får timeout. Sådan indhenter den det:

- Opdater sonden. En ældre sonde beder kun om sine enheder én gang i minuttet og poller derfor højst `NETWORK_DEVICE_POLL_FETCH_LIMIT` enheder i minuttet, 250 som standard.
- Lad den polle flere enheder ad gangen: Hæv `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, og genstart så sonden. For de sonder, en selvhostet OneUptime kører, er det `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` for sonden med navnet i `GLOBAL_PROBE_2_NAME`) eller sondens `networkDevicePollConcurrency` i Helm-chartets værdier.
- Giv den mere CPU og hukommelse, eller kør endnu en kopi af den med samme `PROBE_ID` og samme `PROBE_KEY`: kopierne deler dens enheder.
- Flyt nogle af dens enheder til en anden sonde.

Mens den er bagud med sine enheder, siger dens side, hvor mange den poller i minuttet, hvor mange den skal polle for at polle hver enhed så ofte som indstillet, og hvad `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` skal sættes til på hvor mange kopier for at følge med. Den besked, dens ejere får, siger det samme. For de sonder, som en selvhostet OneUptime selv kører, siger OneUptime-tilstand i Admin-dashboardet, hvad der skal sættes.

### Når en sonde mister sin internetadgang

En sonde, der når internettet, tjekker, at den stadig gør det, når den starter, og hvert tiende minut: den spørger google.com, facebook.com, microsoft.com, youtube.com og apple.com over HTTPS gennem sine proxyindstillinger. Når den nåede en af dem og nu ikke når nogen, har den mistet sin vej ud (en ændring i firewall eller proxy, en DNS-resolver, der fejler på dens vært, et udfald i en NAT-gateway), og hvert tjek af en offentlig adresse fejler med den. Så gør sonden følgende:

- logger én linje, der siger det, og rapporterer hvornår og hvorfor, når den melder sig: OneUptime-tilstand i Admin Dashboard nævner den, og en brugerdefineret sondes side siger det under **Internetadgang**;
- holder resultaterne af sine fejlede tjek af offentlige adresser tilbage, til den når webstederne igen, som OneUptime Clouds sonder gør, så deres monitorer beholder deres status i stedet for at gå ned alle på én gang. Et fejlet tjek spørger webstederne igen, så tilbageholdelsen starter med det første. Tjek af private adresser (RFC 1918-, CGNAT- og IPv6 unique-local-adresser, navne med én label, navne, der ender på `.local` eller `.internal`, og navne, der slås op til sådanne adresser) rapporteres stadig, og det gør hver kørsel af Test monitor også. Fejlede tjek af en syntetisk monitor eller en Custom Code-monitor holdes også tilbage, når alle adresser, der står i dens script, er offentlige.

Sæt `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` for at rapportere hvert fejlet tjek, som det er. En sonde, der ikke har nået nogen af disse websteder, siden den startede, f.eks. en i et air-gapped netværk, holder aldrig et resultat tilbage: den rapporterer hvert tjek, som den altid har gjort.

I et netværk, der holdes væk fra internettet, sætter du `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`, så din firewall ikke ser forsøg på at nå disse websteder. Så spørger sonden ingen af dem: ikke når den starter, ikke hvert tiende minut og ikke efter et fejlet tjek. Den prøver heller ikke Googles, Microsofts og Apples mailservere, som en sonde, der ikke kan pinge, ellers gør, når en mailserver på internettet ikke svarer på port 25. Den rapporterer hvert fejlet tjek, som det er, og en brugerdefineret sondes side siger **Tjekket er slået fra** under **Internetadgang**.

For de sonder, som en selvhostet OneUptime kører, sætter du `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` for sonden med navnet i `GLOBAL_PROBE_2_NAME`) og kører `npm start`, eller du sætter `probes.<name>.holdResultsWhenOffline: false` i Helm-chartets værdier og kører `helm upgrade`. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` og `probes.<name>.internetAccessCheckEnabled: false` slår tjekket fra på samme måde.

Når mere end én sonde tjekker de samme monitorer, nævner OneUptime også en sonde, der fejler det, de andre består: mere end 80 % af dens tjek af mindst 10 monitorer, som en anden sonde så oppe inden for de seneste 10 minutter. OneUptime-tilstand siger det, og det gør en brugerdefineret sondes side under **Andre sonder**.

### Test indefra sonden

En sonde kan nå andre adresser og finde andre navne end din computer. Disse kommandoer, kørt i sondens container, viser, hvad sonden ser:

| Kommando | Hvad den viser |
| --- | --- |
| `ping -c 3 <address>` | Om en adresse svarer på ping. |
| `traceroute <address>` | Ruten til en adresse. |
| `oneuptime lookup <name>` | Et navns adresser, sådan som sondens tjek finder dem. |
| `oneuptime lookup <address>` | En adresses navn fra hver af sondens DNS-servere. Netværksscanninger navngiver værter efter det. |
| `oneuptime in-container fetch <URL>` | Den HTTP-status, som en URL svarer med, eller hvorfor den ikke svarer. |
| `oneuptime in-container date` | Sondens ur. |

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

Sondens image har ingen shell og ingen andre værktøjer. Vil du bruge dine egne, så start en container, der deler sondens netværk:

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

:::details Sonden stopper lige efter start
Dens log nævner, hvad der mangler: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` eller `PROBE_ID is not set`. Når alle tre er sat, men ID og nøgle ikke passer til en sonde, afviser OneUptime dem, og sonden stopper med det samme med OneUptimes svar i sin log: `No probe has this ID and key`. Kopiér ID og nøgle igen med **Vis ID og nøgle**.

Når ID'et er en sondes, og nøglen ikke er dens nøgle, siger sondens side det også under dens forbindelsesstatus: hvornår sonden sidst blev afvist, og fra hvilken adresse, i 24 timer.
:::

:::details Sonden startede, mens OneUptime ikke kunne nås
Den bliver ved med at prøve og forbinder, så snart OneUptime svarer: 30 sekunder efter den første fejl, derefter cirka en gang i minuttet. Hver fejl logges med, hvad der gik galt, og hvornår sonden prøver igen, og begynder med `Failed to register probe`. Indtil den forbinder, svarer `/status/ready`, at den ikke er registreret endnu.
:::

:::details Sonden er Afbrudt, efter at dens vært genstartede
Den blev startet uden en genstartspolitik, så den forblev stoppet. Start den med `docker start oneuptime-probe`, og giv den derefter politikken med `docker update --restart unless-stopped oneuptime-probe`, så den starter af sig selv efter næste genstart.
:::

:::details Sonden virkede, indtil nogen nulstillede dens nøgle
**Nulstil sondenøgle** på sondens side laver en ny nøgle, og den gamle holder straks op med at virke. Kopiér den nye nøgle med **Vis ID og nøgle**, sæt den som `PROBE_KEY`, og genstart sonden.

Indtil da siger sondens side det under dens forbindelsesstatus: hvornår sonden sidst blev afvist, fra hvilken adresse, og at den nøgle, den sender, er den, den havde før nulstillingen.
:::

:::details En selvhostet global sonde vises to gange, og den gamle forbliver Afbrudt
En global sonde kendes alene på sin nøgle. Startet med en ny nøgle registrerer den sig som en ny global sonde med samme navn, og hver monitor bliver på den gamle, som forbliver **Afbrudt**. Det sker, når nøglen genereres igen, f.eks. af Helm-chartet under Argo CD eller `helm template` uden `gitops: argocd`. Serverens log nævner så den nye sonde og siger, hvad du skal gøre. OneUptime flytter aldrig monitorerne af sig selv: alle med `REGISTER_PROBE_KEY` kan registrere en sonde med et hvilket som helst navn, så et navn beviser intet. Nye monitorer får ikke længere en global sonde, der har været **Afbrudt** i mere end en dag.

For at få monitorerne tjekket igen skal du gøre et af disse i Admin Dashboard under **Indstillinger > Globale sonder**:

- Giv sonden dens gamle nøgle tilbage. Vælg **Vis ID og nøgle** på den gamle række, sæt den nøgle som sondens `PROBE_KEY` (sondens `key` i Helm-chartets værdier eller `GLOBAL_PROBE_1_KEY` i `config.env`), genstart sonden, og slet derefter den nye række.
- Eller vælg **Flyt monitorer** på den gamle række, og vælg den nye sonde. Hver monitor på den gamle sonde, i hvert projekt, flyttes til den i ét trin. En monitor, der allerede kører på begge, beholder begge. Slet derefter den gamle række.

Lås nøglen fast, så den ikke ændres igen: med Helm-chartet skal du sætte sondens `key` eller `existingSecret` eller `gitops: argocd` (se chartets [Argo CD og `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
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
