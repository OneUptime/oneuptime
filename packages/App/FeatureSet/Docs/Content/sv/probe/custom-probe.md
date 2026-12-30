# Anpassade sonder

En anpassad sond är en liten agent som du kör i ditt eget nätverk. Den kontrollerar de monitorer du lägger till den i, till exempel interna webbplatser, API:er och servrar bakom din brandvägg, och skickar resultaten till OneUptime. Den öppnar bara utgående anslutningar över HTTPS, så ingenting i ditt nätverk behöver ta emot anslutningar från internet. För att välja mellan en sond, en agent, en collector och en Runner, se [Vilken ska jag använda?](/docs/introduction/which-one#sond-agent-collector-eller-runner).

:::cards
- [Så fungerar det](#så-fungerar-det): Vad sonden gör och hur OneUptime vet att den körs.
- [Installera en sond](#installera-en-sond): Skapa den i OneUptime, kör den med Docker, Docker Compose eller Kubernetes och lägg till den i monitorer.
- [Miljövariabler](#miljövariabler): Varje inställning som sonden läser, med standardvärdet.
- [Felsök en frånkopplad sond](#felsök-en-frånkopplad-sond): Hitta var sondens förfrågningar till OneUptime fastnar.
:::

## Så fungerar det

```mermaid title="Vad en anpassad sond gör"
sequenceDiagram
    participant P as Anpassad sond
    participant O as OneUptime
    P->>O: Jag körs<br/>(varje minut)
    P->>O: Vilka av mina monitorer<br/>ska kontrolleras nu?
    O-->>P: Monitorerna som<br/>ska kontrolleras
    Note over P: Kontrollerar var och en<br/>i ditt nätverk
    P->>O: Skicka resultaten
    Note over O: Uppdaterar status, öppnar<br/>incidenter eller larm
```

- **Sonden ansluter utåt.** Varje förfrågan går från sonden till `ONEUPTIME_URL` över HTTPS. Ingenting utifrån behöver nå sonden.
- **Den kontrollerar bara sina egna monitorer.** Sonden ber OneUptime om de monitorer den är tillagd i, kontrollerar var och en när det är dags och skickar tillbaka resultatet. OneUptime avgör utifrån resultaten om en monitors status ändras.
- **OneUptime håller koll på att den körs.** Varje förfrågan från sonden räknas som ett livstecken, och sonden skickar minst en per minut. Efter ungefär tre minuter utan någon visar sonden **Frånkopplad**, och dess ägare får besked. Har en sond inga ägare får Projektägare besked. För att larmas som vid vilket avbrott som helst, med en incident tills sonden är tillbaka, lägger du till en [sondstatusmonitor](/docs/monitor/probe-status-monitor): **Övervaka den här sonden** på sondens sida skapar en.

## Innan du börjar

- **Growth-planen, på OneUptime Cloud.** Den krävs för att skapa en sond. En självhostad installation har inga plangränser.
- **Behörighet att skapa sonder.** Projektägare, Projektadministratörer och Projektmedlemmar har den, och det har även alla vars roll tillåter att skapa sonder.
- **En maskin i nätverket du vill övervaka.** Den behöver Docker, Docker Compose eller Kubernetes, en väg till tjänsterna som sonden ska kontrollera och utgående HTTPS till `ONEUPTIME_URL`. Utgående HTTPS till internet är valfritt: se [När en sond förlorar sin internetåtkomst](#när-en-sond-förlorar-sin-internetåtkomst).

## Installera en sond

:::steps
### Skapa sonden

Öppna **Monitorer → Inställningar → Sonder** och klicka på **Skapa Sond**. Ge den ett **Namn** och en **Beskrivning**: båda är obligatoriska. **Fler fält** innehåller **Sondlogotyp**, **Lägg till på nya monitorer**, som gör att varje ny monitor börjar med den här sonden vald, och **Etiketter**.

På en självhostad OneUptime kan en huvudadministratör i stället skapa en global sond, som alla projekt kan använda, i administratörspanelen under **Inställningar > Globala sonder**. Där är **Lägg till på nya monitorer**, under **Fler fält**, påslaget från början: nya monitorer börjar med sonden vald, utom i ett projekt som har stängt av **Lägg till globala sonder på nya monitorer** på den här sidan. För att lägga till sonden på de monitorer som redan finns väljer du **Lägg till på befintliga monitorer** i dess meny, som säger hur många monitorer det gäller innan den lägger till sonden. Den lägger till den på varje monitor som sonder kontrollerar, men inte i de projekten, och inte på en monitor som skapats för en nätverksenhet, som behåller sin enhets sond. En monitor som någon har tagit bort sonden från får tillbaka den.

### Kopiera dess ID och nyckel

Sonden behöver sitt ID och sin nyckel för att ansluta. För att kopiera dem öppnar du sondens meny i tabellen **Anpassade sonder** och väljer **Visa ID och nyckel**. Alla som ser tabellen kan kopiera en sonds ID; nyckeln visas bara för Projektägare och Projektadministratörer, som ser **Visa ID och nyckel** där de andra ser **Visa ID**.

Projektägare och Projektadministratörer kan också klicka på sonden: kortet **Set up your Custom Probe** på dess sida visar Docker-kommandot med ID och nyckel redan ifyllda.

### Kör sonden

Kör den på maskinen du valde, med sondens ID och nyckel. Om du själv hostar OneUptime sätter du `ONEUPTIME_URL` till din installations URL i stället för `https://oneuptime.com`.

Varje OneUptime tillhandahåller installationsskriptet från sin egen version: Kommandot nedan laddar ned det från `https://oneuptime.com`, så på en egenvärdad OneUptime ersätter du den adressen med din URL. Installationsskriptet sparas först som `install.sh`, så att du kan läsa det innan du kör det.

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

Starta den sedan med `docker compose up -d`.
@tab Kubernetes
Lägg först sondens nyckel i en Secret, så att Deploymenten inte innehåller den:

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

Tillämpa den sedan med `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

Med värdnätverk (`--network host`, `network_mode: host`) använder sonden värdens eget nätverk, IPv6 inräknat. Läs [Övervaka IPv6-mål](#övervaka-ipv6-mål) innan du kör den utan värdnätverk.

Varje uppsättning startar sonden igen efter en krasch och efter att dess värd har startats om: Docker och Docker Compose med omstartspolicyn `unless-stopped`, som installationsskriptet också sätter, och Kubernetes med sin Deployment. En sond som startades med ett äldre kommando, utan `--restart`, förblir stoppad efter en omstart: ge den policyn med `docker update --restart unless-stopped oneuptime-probe`.

Varje uppsättning startar sonden från avbildningen för den version som den här OneUptime kör, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, precis som installationsskriptet och kommandot på sondens sida gör, så att sonden kör varje kontroll som OneUptime ger den. Den här dokumentationen anger versionen för den OneUptime som visar den: på en självhostad OneUptime öppnar du den där, eller kopierar kommandot från sondens sida.

Utan värdens nätverk, som i Kubernetes-Deployment ovan eller med Docker på ett bridgenätverk, lämnar sondens kontroller maskinen från värdens egen adress, som sonden inte kan se inifrån sin container. `PROBE_HOST_IP_ADDRESSES` talar om adressen för den, så att [Säkerhetshändelser](/docs/telemetry/security-events) känner igen sondens avfrågningar, upptäckter och monitorkontroller som dess eget arbete. Kubernetes-Deployment sätter den från `status.hostIPs`, som innehåller båda adresserna för en dual-stack-nod; på Kubernetes äldre än 1.29 använder du `status.hostIP`. På ett Docker-bridgenätverk anger du själv värdens adress, till exempel `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

Kubernetes-Deployment sätter också `enableServiceLinks: false`. Annars ger Kubernetes sonden en variabel för varje Service i dess namnrymd, och en som heter `redis`, `database` eller `clickhouse` ger den ett värde som `REDIS_PORT=tcp://10.96.12.7:6379` under namnet på en OneUptime-inställning: sonden ignorerar det och säger det i sin logg. Kubernetes startar om sonden när `/status/live` slutar svara, och räknar den som redo när `/status/ready` säger att den har anslutit till OneUptime.

Detta kör alla sorters monitorer utom syntetiska. För dem behöver sonden en `browser-runner` bredvid sig, som installationsskriptet också startar: se [Kör syntetiska monitorer](#kör-syntetiska-monitorer).

### Kontrollera att den ansluter

Inom en minut eller två visar sondens **Status** i tabellen **Anpassade sonder** **Ansluten**. Visar den fortfarande **Frånkopplad** står orsaken i sondens logg: se [Felsök en frånkopplad sond](#felsök-en-frånkopplad-sond).

### Låt sonden kontrollera en monitor

En sond kontrollerar bara de monitorer den är tillagd i. En ny monitor väljer sina sonder i steget **Sonder och intervall** i **Skapa monitor**. För en befintlig monitor öppnar du den och går till **Konfiguration → Sonder och intervall**. Sidan har tre kort:

- **Övervakningsintervall**: hur ofta var och en av monitorns sonder kontrollerar den. Välj ett intervall så sparas det direkt. Syntetiska, Custom Code- och SSL-certifikatmonitorer erbjuds var 5:e minut eller mer sällan; en monitor som redan har ett kortare intervall, eller ett schema som satts via API:et, behåller det och visar det i listan.
- **Sonder**: klicka på **Lägg till sond** och välj din anpassade sond. Om en sond ska sluta kontrollera den här monitorn stänger du av den med **Redigera** i radens meny, eller tar bort raden.
- **Sondöverensstämmelse**: hur många av monitorns sonder som måste se samma resultat innan dess status ändras, ifyllt i meningen "Ändra den här monitorns status när ... sonder är överens". Lämna rutan tom för alla. Bara sonder som är påslagna och anslutna räknas, så ett högre tal betyder också alla. En sond som inte har kunnat kontrollera den här monitorn på 15 minuter eller längre, till exempel en sond utan webbläsare för en syntetisk monitor, räknas inte förrän den kontrollerar monitorn igen. Talet sparas när du lämnar rutan eller trycker på **Enter**.

Monitorer som sonder inte kontrollerar (Manuell, Inkommande förfrågan, Inkommande e-post, Server, Nätverksenhet och telemetrimonitorerna) har ingen sida Sonder och intervall.
:::

> [!TIP]
> En sond som ska kontrollera privata adresser, som `http://10.0.0.5/health`, behöver `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Sonder avvisar privata adresser tills du tillåter dem: se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access). Om du inte behöver passiv Syslog- eller flödesinsamling på värdportar, sätt `PROBE_SYSLOG_RECEIVER_ENABLED=false` och `PROBE_NETFLOW_RECEIVER_ENABLED=false` (eller använd serverns `/install/probe`-skript, som stänger av dem som standard).

## Kör syntetiska monitorer

Sonden har inga egna webbläsare. [Syntetiska monitorer](/docs/monitor/synthetic-monitor) körs i en andra container bredvid den, `browser-runner` (`oneuptime/browser-runner`), som innehåller Chromium och Firefox. Utan den kontrollerar sonden alla andra sorters monitorer, men en syntetisk monitor som ingen annan sond kontrollerar blir inte kontrollerad alls: dess sida säger det, och dess ägare får veta det en gång. Installationsskriptet startar en `browser-runner` bredvid sonden. Med de andra metoderna ställer du in sonden så här:

:::tabs
@tab Docker
Starta `browser-runner`:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

Ta sedan bort sonden med `docker rm -f oneuptime-probe` och kör den igen med tre rader till:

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

Starta sedan båda med `docker compose up -d`.
@tab Kubernetes
Lägg till `browser-runner` i sondens pod i `oneuptime-probe.yaml`, och de här raderna i sondens egen container:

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

Tillämpa den sedan med `kubectl apply -f oneuptime-probe.yaml`. Med sin minnesgräns på 2Gi kör `browser-runner` en syntetisk kontroll åt gången: [Syntetisk övervakning](/docs/monitor/synthetic-monitor#gränser) säger vad fler kontroller samtidigt behöver.
@tab install.sh
Installationsskriptet startar båda. För en sond som installerades före OneUptime 18.8 kör du `install.sh` igen med samma ID och nyckel: det lägger till `browser-runner` och behåller inställningarna i sondens `.env`.
:::

`browser-runner` lyssnar bara på `127.0.0.1` och tar bara emot en kontroll med nyckeln som den skriver i den delade mappen varje gång den startar, så bara sonden använder den. Den körs som sondens användare, `65532`, så att sonden kan läsa nyckeln.

Använder ett annat program port 4100, som på en server som kör själva OneUptime, sätt `PORT` på `browser-runner` till en ledig port, och samma port i `PROBE_BROWSER_RUNNER_URL`. Installationsskriptet tar `PROBE_BROWSER_RUNNER_PORT`. Går sonden [via en proxy](#ansluta-via-en-proxy), ge `browser-runner` samma `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` och `NO_PROXY`: dess webbläsare går också via proxyn.

:::details En andra global sond med Docker Compose
Docker Compose startar en `browser-runner`, för `probe-1`. Kör du även `probe-2` från `docker-compose.base.yml` ger du den en egen i `docker-compose.override.yml` och kör sedan `npm start`:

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

## Vad en sond behöver för att pinga

Sondens avbildning körs som användaren `65532`, inte som root. Docker, och Kubernetes med de flesta containerkörmiljöer, ger en container capabilityn `NET_RAW`, och avbildningen lämnar den vidare till `ping`, nätverksupptäckt och paketinspelningar. En sond som har startats med något av kommandona ovan behöver inget mer.

En sond som inte kan pinga säger det på sin sida under **Självkontroller**, med orsaken. Den behöver något av detta:

- **Capabilityn `NET_RAW`.** Lägg till den med `--cap-add NET_RAW` i Docker, `cap_add` i Docker Compose eller `securityContext.capabilities.add` i Kubernetes. Med en Docker-utgåva före 26 utelämnar du `no-new-privileges`: den håller capabilityn borta från alla användare utom root.
- **Ett `net.ipv4.ping_group_range` som omfattar dess användare.** Med värdnätverk är det värdens värde som gäller: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. I Kubernetes anger du det under `securityContext.sysctls` i sondens pod. Det räcker för Ping- och IP-monitorer och för upptäckt, men inte för paketinspelningar.

En mottagare på en port under 1024, som UDP 162 för SNMP-traps, behöver på samma sätt capabilityn `NET_BIND_SERVICE`, eller ett `net.ipv4.ip_unprivileged_port_start` som inte är högre än porten.

## Uppdatera en sond

En sond kör versionen i den avbildning den startades från. För att uppdatera den startar du den igen med samma sond-ID och nyckel från avbildningen för den version OneUptime kör, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. Avbildningen `oneuptime/probe:release` är alltid den senaste versionen, som kan vara nyare än en självhostad OneUptime.

En sond till en server som följer den stabila kanalen kan i stället köra `oneuptime/probe:stable`, den senaste stabila versionen: se [Versionskanaler](/docs/installation/upgrading#versionskanaler).

Den [`browser-runner`](#kör-syntetiska-monitorer) som står bredvid en sond kommer från samma version: uppdatera `oneuptime/browser-runner` tillsammans med sonden, på samma sätt. `update.sh` uppdaterar båda.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Kör sedan kommandot från [Kör sonden](#kör-sonden) igen.
@tab Docker Compose

Sätt sondens `image` i `docker-compose.yml` till `oneuptime/probe:{{PROBE_IMAGE_TAG}}` och kör sedan:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Skriv samma avbildning i `oneuptime-probe.yaml`, så att den behålls när filen tillämpas igen.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` ligger i sondens mapp, `./oneuptime-probe` om du inte har satt `ONEUPTIME_PROBE_DIR`. Det frågar OneUptime vilken version den kör, startar sonden från den versionens avbildning och skriver versionen i sondens `.env`. När OneUptime inte går att nå ändrar det ingenting och säger det. För en sond som installerades innan installationsskriptet skrev `update.sh` kör du `install.sh` igen med samma ID och nyckel.

För att hålla sonden på OneUptimes version utan att någon kör `update.sh` sätter du `ONEUPTIME_PROBE_DAILY_UPDATE=true` när du kör `install.sh`: det lägger till `update.sh` i crontab för användaren som kör det, en gång om dagen.
:::

Sondens sida visar versionen den kör, under **Sondstatus**. En sond äldre än 17.1.0 kan inte generera koderna för en [engångskodshemlighet](/docs/monitor/monitor-secrets#logga-in-med-en-engångskod): dess sida säger det, och det gör också formuläret för en monitor som den kontrollerar. Detsamma gäller en sond som är för gammal för att skicka en API-monitors begärandetext när den är en JSON-array, ett enda värde eller text, eller för att fråga efter det [LDAP-svar](/docs/monitor/port-monitor#katalogservrar) som en portmonitor kräver.

En sond med en senare version än OneUptime, till exempel en som startades från `oneuptime/probe:release` innan en självhostad OneUptime uppgraderades till den, säger det också på sin sida, med avbildningen för OneUptimes version att starta den från.

När en sond hamnar en huvudversion eller mer efter OneUptime meddelas dess ägare en gång, med det den saknar och en länk till det här avsnittet; en sond utan ägare meddelar Projektägarna. De meddelas igen först när den hamnar efter en senare huvudversion, eller när den hamnar efter igen efter att ha uppdaterats. Var och en väljer hur de får veta det med **Sond en huvudversion efter**, under **Användarinställningar → Aviseringsinställningar**: från början via e-post. En sond som bara ligger efter med mindre versioner visar det på sin sida, och ingen meddelas.

## Vad en sond skickar när den hör av sig

Varje förfrågan som sonden skickar innehåller dess ID och nyckel, versionen den kör och vad den kan göra, och en gång i minuten hör den av sig med de adresser den känner sig själv under och vad som har gått fel på den sedan den senast hörde av sig. Ingenting annat om ditt nätverk skickas, utöver resultaten av dess kontroller och vad dess varningar och fel säger.

Varje förfrågan anger också sonden och dess utgåva i rubriken `User-Agent`, till exempel `OneUptime-Probe/19.0.0`. En brandvägg framför en egenhostad OneUptime kan släppa igenom sonder på det namnet: se [Släpp sonder, agenter och CLI:n genom en brandvägg](/docs/installation/docker-compose#släpp-sonder-agenter-och-clin-genom-en-brandvägg).

| Fält | Skickas | Vad OneUptime gör med det |
| --- | --- | --- |
| `probeVersion` | Med varje förfrågan | Sparar versionen sonden kör. Dess sida och **Anpassade sonder** visar när den är äldre än OneUptime, och dess ägare meddelas en gång när den hamnar en huvudversion efter. |
| `probeCapabilities` | Med varje förfrågan | Ger sonden bara det arbete den kan utföra. En kontroll som behöver en nyare sond misslyckas, med en mening om att uppdatera den. |
| `probeInterfaceAddresses` | En gång i minuten | Sparar adresserna på sondens nätverksgränssnitt, och dem som `PROBE_HOST_IP_ADDRESSES` ger den. [Säkerhetshändelser](/docs/telemetry/security-events) känner igen sondens egna avfrågningar, upptäckter och monitorkontroller i dina nätverksflöden på dem, och blocklistan blockerar dem aldrig. Loopback-, link-local- och multicastadresser utelämnas. |
| `recentProblems` | När den hör av sig, när det finns något nytt | Sparar i 24 timmar, bara i Valkey, varningarna och felen som sonden loggade (högst de 50 senaste), varje gång den inte kunde nå OneUptime, och inställningarna den skrev ut vid start, som skickas en gång och sedan varje timme. Nycklar och lösenord döljs, som i dess logg. Dess sida visar dem under **Senaste problem** och **Startinställningar** för Projektägare och Projektadministratörer. Skickas inte när sonden startades med `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime sparar också adressen som sonden hör av sig från, så som OneUptime ser den: ditt nätverks NAT, om det har en. Sondens sida visar båda under **Sondstatus**, som **Rapportadress** och **Gränssnittsadresser**, för alla som kan läsa sonden, och ingen av dem för en sond som inte har hört av sig än.

Det en sond säger om sina egna adresser är dess ord, och vem som helst med dess nyckel skulle kunna ange vilken adress som helst. Därför lägger Säkerhetshändelser aldrig trafik åt sidan bara på grund av adressen: varje värd och port den nådde måste också vara en som sonden ska nå, och allt utöver det rapporteras, med sondens namn.

## Ansluta via en proxy

Om sonden måste gå via en proxy för att nå OneUptime eller webbplatserna den kontrollerar, ger du den proxyns adress:

| Variabel | Vad den gör |
| --- | --- |
| `HTTPS_PROXY_URL` | Proxyn för HTTPS-adresser, bland dem OneUptime självt och de flesta webbplatser. |
| `HTTP_PROXY_URL` | Proxyn för vanliga HTTP-adresser. |
| `NO_PROXY` | Värdar som sonden når direkt, åtskilda med kommatecken. |

Skriv en proxys adress som `http://proxy.example.com:8080`, eller som `http://username:password@proxy.example.com:8080` när den kräver användarnamn och lösenord. De flesta proxyer hanterar båda sorternas adresser, så sätt båda variablerna till samma URL.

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

Det här går via proxyn:

- **Sondens egna förfrågningar till OneUptime.**
- **Monitorernas HTTP-kontroller**: Website-, API-, Extern statussida-, SSL-certifikat-, syntetiska och domänmonitorer. SSL-certifikat- och syntetiska monitorer använder `HTTPS_PROXY_URL`, eller `HTTP_PROXY_URL` när bara den är satt. Custom Code-monitorers förfrågningar går direkt, utan proxyn.
- **Inte de andra kontrollerna.** Ping, Port, DNS, SNMP och de andra kontrollerna som inte är HTTP ansluter direkt.

En post i `NO_PROXY` är ett värdnamn (`api.internal`), en domän med en inledande punkt eller `*.` för varje namn under den (`.internal.example.com`), båda även med en `:port`, en adress (`10.0.0.5`, `fd00::5`), ett adressintervall (`10.0.0.0/8`, `fd00::/8`) eller `*` för allt. Ett intervall matchar en monitor vars URL innehåller en adress i intervallet, inte ett värdnamn som slås upp till en adress i det: lista sådana namn också. Varje monitor läser listan på samma sätt, och sonden loggar vid start en varning för varje post den inte kan läsa, och ignorerar den. Namnen med gemener `http_proxy`, `https_proxy` och `no_proxy`, samt `HTTP_PROXY` och `HTTPS_PROXY`, fungerar också.

## Övervaka IPv6-mål

En sond kan bara övervaka ett IPv6-mål om sondens eget nätverk har IPv6:

- **Docker med `--network host`, eller Compose med `network_mode: host`** (uppsättningarna ovan): sonden delar värdens nätverk, så den har IPv6 precis när värden har det.
- **Ett Docker-bridgenätverk** (det du får utan värdnätverk): ingen IPv6, om inte IPv6 är påslaget för det nätverket (se nedan).
- **Kubernetes**: poddar har bara IPv6 i ett dual-stack- eller rent IPv6-kluster.

För att kontrollera det pingar du en offentlig IPv6-adress inifrån sonden:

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

`1 received` betyder att sonden kan nå IPv6-mål. Har sonden ingen användbar IPv6 misslyckas `ping` direkt, och felet säger varför:

| Fel | Vad det betyder |
| --- | --- |
| `Network is unreachable` | Sondens nätverk har ingen IPv6-väg: ett Docker-bridgenätverk utan IPv6, ett Kubernetes-kluster med bara IPv4 eller en värd utan IPv6-anslutning. |
| `Cannot assign requested address` | IPv6 är avstängt i sondens nätverksnamnrymd. Kontrollera `net.ipv6.conf.all.disable_ipv6` och `net.ipv6.conf.lo.disable_ipv6`: i [en container som delar sondens nätverk](#testa-inifrån-sonden) skriver `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` ut `1` när det är avstängt. Med värdnätverk är det värdens inställningar. |
| `Address family not supported by protocol` | Kärnan startades med `ipv6.disable=1`, så maskinen har ingen IPv6 alls. Ta bort det från kärnans kommandorad och starta om, eller kör sonden på en annan maskin. |

I alla fallen skickades ingenting till målet, så sonden kan inte veta om det är uppe. Kontrollen misslyckas ändå, men en Ping-monitors felorsak nämner sonden i stället för att säga att målet inte svarade:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

Nätverksvägen som registreras med felet säger `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Laga sondens nätverk, eller flytta monitorn till en sond som har IPv6.

### IPv6 utan värdnätverk

Om du inte kan använda värdnätverk kopplar du sonden till ett Docker-nätverk med IPv6 påslaget. Värden själv behöver fortfarande IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 och senare väljer ett IPv6-subnät för nätverket och maskerar sondens utgående IPv6 bakom värdens adress. Äldre versioner behöver ett uttryckligt IPv6-subnät (till exempel `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) och `"ip6tables": true` med `"experimental": true` i `/etc/docker/daemon.json`. Med Docker Compose tar du bort `network_mode: host` och sätter `enable_ipv6: true` på sondens nätverk.

## NetBIOS-namnuppslag i discovery-skanningar

En [nätverks-discovery-skanning](/docs/monitor/network-device-monitor) med **Slå upp Windows-namn (NetBIOS)** påslaget skickar NetBIOS-namnfrågor (NBSTAT) från sonden till varje värd utan SNMP-systemnamn. För skanningar som använder det tillåter du den här trafiken:

- **Vilka värdar som frågas:** alla upptäckta värdar utan ett SNMP-systemnamn, och bara på privata adresser (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) eller carrier-grade NAT-adresser (`100.64.0.0/10`). Offentliga adresser frågas aldrig. Värdar som inte heller har ett omvänt DNS-namn (PTR) frågas först, och därefter de som har ett.
- **Utgående:** UDP från en tillfällig (slumpmässig, hög) källport på sonden till UDP-port 137 på de värdarna. Proxyinställningarna ovan gäller inte för den.
- **Inkommande:** svaren, från UDP-port 137 på varje värd tillbaka till den tillfälliga porten. En tillståndsbaserad brandvägg tillåter dem automatiskt. Utan dem fortsätter värdarna att namnges efter sin IP-adress.

Uppslaget behöver ingen extra container-capability och fungerar från Kubernetes poddnätverk. Det frågar högst 2 000 värdar per skanning (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` höjer det till 4 000), skickar ytterligare en fråga till varje värd som inte svarat, sprider frågorna till ungefär 100 per sekund och stannar vid en tidsgräns som är anpassad efter det arbetet - ungefär 54 sekunder för ett fullt uppslag av 2 000 värdar, och aldrig mer än två minuter. Globala sonder skickar aldrig NetBIOS-frågor, oavsett vad skanningen säger, så kör skanningar som behöver NetBIOS-namn från en anpassad sond. Alternativet är påslaget för nya skanningar. NBSTAT-frågor till många värdar kan utlösa regler för intrångsdetektering, så stäng av det för skanningar av nätverk där det spelar roll, eller meddela ditt säkerhetsteam först.

## Miljövariabler

Sonden läser sina inställningar från sin miljö när den startar: ändra en och starta sedan om sonden. Ett tal som sonden inte kan läsa, eller som ligger utanför det intervall en variabel tillåter, ignoreras och standardvärdet används; gränserna för paketinspelning flyttas i stället in i sitt intervall.

### Obligatoriska

| Variabel | Vad den är |
| --- | --- |
| `PROBE_KEY` | Sondens nyckel, från **Visa ID och nyckel**. Utan den stannar sonden vid start. |
| `PROBE_ID` | Sondens ID, från **Visa ID och nyckel**. Utan det stannar sonden vid start. |
| `ONEUPTIME_URL` | Var OneUptime finns: `https://oneuptime.com`, eller din egen installations URL. Utan den stannar sonden vid start. |

### Kontroll av monitorer

| Variabel | Standard | Vad den gör |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Hur många omgångar monitorer sonden kontrollerar samtidigt. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Hur många monitorer en omgång innehåller. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Nya försök efter det första försöket på en misslyckad kontroll, som används när ett steg inte anger sitt eget antal, alltså upp till 4 försök. `0` stänger av nya försök. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Tidsfrist för att kontrollera en monitor. En kontroll som inte är klar då har misslyckats, och monitorn kontrolleras igen i nästa cykel. Standardvärdet växer när tidsgränsen för syntetiska skript höjs, så att ett skript aldrig avbryts. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgräns för syntetiska monitorers skript, i millisekunder. |
| `PROBE_BROWSER_RUNNER_URL` | ingen | Där sondens `browser-runner` svarar, till exempel `http://127.0.0.1:4100`. Utan den kör sonden inga syntetiska monitorer. Se [Kör syntetiska monitorer](#kör-syntetiska-monitorer). |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | ingen | Filen som `browser-runner` skriver sin nyckel i. Sonden skickar nyckeln med varje kontroll. |
| `PROBE_BROWSER_RUNNER_KEY` | ingen | Själva nyckeln, för en sond och en `browser-runner` som inte delar någon mapp: sätt samma på båda. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | En inställning för `browser-runner`: sätt den till `true` där för att köra Chromium i syntetiska monitorer inuti sin egen sandlåda. Slå bara på den när dess container körs med en seccomp-profil som tillåter sandlådan, till exempel Playwrights: utan en kan Chromium inte starta. Så länge den är avslagen loggar `browser-runner` en varning vid start. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Maximalt antal syntetiska monitorkörningar som väntar på en webbläsarplats på denna sond innan den slutar hämta fler, minst 1. Standardvärdet är fyra gånger sondens syntetiska samtidighet (minst 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgräns för Custom Code-monitorers skript, i millisekunder. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Sätt till `true` för att Website-, API-, Extern statussida- och Custom Code-monitorer på den här sonden ska få nå privata adresser. Se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | SSL-certifikat-, Website- och API-monitorer på den här sonden frågar ett certifikats utfärdare om den har återkallat certifikatet, som webbläsare gör. Sätt till `false` för att sluta fråga, till exempel på en sond utan internetåtkomst. En utfärdare som sonden inte når räknas aldrig som en återkallelse: sonden väntar några sekunder på varje responder den inte når, ungefär en gång var 5:e minut. Se [Övervakning av SSL-certifikat](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Minne, i megabyte, som den här sonden håller listor över återkallade certifikat (CRL:er) i, minst 1. Varje CRL behålls till utfärdarens nästa uppdatering, högst en timme, och laddas sedan ned igen bara om den har ändrats. Om de CRL:er dina monitorer använder inte får plats laddar sonden ned några av dem innan det är dags och loggar en varning högst en gång i timmen. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Hur många nätverksenheter sonden pollar samtidigt. Höj den för en sond som pollar många enheter. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Maximalt antal traceroutes som sonden kör samtidigt efter misslyckade nätverksmonitorkontroller, från 1 till 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Sätt till `false` för att rapportera varje misslyckad kontroll av en offentlig adress medan sonden har förlorat den internetåtkomst den hade, i stället för att hålla inne resultatet tills sonden är tillbaka. Se [När en sond förlorar sin internetåtkomst](#när-en-sond-förlorar-sin-internetåtkomst). |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | Sätt till `false` i ett nätverk utan internetåtkomst: sonden frågar då ingen webbplats på internet om den är online, och rapporterar varje misslyckad kontroll som den är. Se [När en sond förlorar sin internetåtkomst](#när-en-sond-förlorar-sin-internetåtkomst). |

Gränserna som en syntetisk monitor körs inom (hur många samtidigt, deras minne och deras disk) finns på sidan [Syntetisk övervakning](/docs/monitor/synthetic-monitor).

### Kommunikation med OneUptime

| Variabel | Standard | Vad den gör |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | ingen | Proxyinställningarna: se [Ansluta via en proxy](#ansluta-via-en-proxy). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Tidsfrist för varje förfrågan som sonden skickar till OneUptime. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Logga en varning för förfrågningar till OneUptime som är långsammare än så. |
| `PROBE_HOST_IP_ADDRESSES` | ingen | Värdens IP-adresser, åtskilda med kommatecken, för en sond utan värdens nätverk: listas bredvid sondens egna varje gång den hör av sig. Se [Kör sonden](#kör-sonden). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Högsta antal kontrollresultat som sonden samlar i en batchbegäran till OneUptime, från 1 till 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Längsta väntetid i millisekunder innan sonden skickar en partiell batch med resultat, från 0 till 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Högsta antal oskickade kontrollresultat i sondens minne när OneUptime är upptaget eller inte kan nås, från 1 till 50000. Tillsammans tar de högst 256 MB. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Högsta antal pollresultat för nätverksenheter som sonden samlar i en batchbegäran till OneUptime, från 1 till 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Längsta väntetid i millisekunder innan sonden skickar en partiell batch med pollresultat för nätverksenheter, från 0 till 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Högsta antal oskickade pollresultat för nätverksenheter i sondens minne när OneUptime är upptaget, från 1 till 20000. Tillsammans tar de högst 256 MB. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Sätt till `false` för att inte skicka något av varningarna och felen som sonden loggar, tillfällena den inte kunde nå OneUptime eller dess startinställningar när den hör av sig: de stannar i dess egen logg. Se [Vad en sond skickar när den hör av sig](#vad-en-sond-skickar-när-den-hör-av-sig). |

För de sonder som en självhostad OneUptime kör är `PROBE_SEND_RECENT_LOGS` detsamma som `GLOBAL_PROBE_1_SEND_RECENT_LOGS` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` för sonden med namnet i `GLOBAL_PROBE_2_NAME`), eller `probes.<name>.sendRecentLogs` i Helm-chartets värden.

### Nätverks-discovery

| Variabel | Standard | Vad den gör |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 minuter) | Tidsfrist för en nätverks-discovery-omgång, varefter den överges och skanningen rapporteras som misslyckad. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | Hur ofta en pågående discovery-omgång laddar upp värdarna den hittat hittills, så att en lång skanning visar framsteg och dess enheter kan importeras innan den är klar. Minst `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Fast antal adresser som en discovery-omgång undersöker samtidigt. Lämna den tom (eller `0`) för att anpassa den efter skanningens mål, vilket är vad du vill om inte sondens container är ovanligt liten eller ovanligt stor. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Tidsgräns i millisekunder för att slå upp omvända DNS-namn (PTR) för värdarna som en omgång hittade. Se nedan. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Hur många värdar en skannings NetBIOS-uppslag får fråga. Se nedan. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Största antal oberoende discovery-skanningar som körs samtidigt på den här sonden, från 1 till 16. Se nedan. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: lämna den tom (eller `0`) för att anpassa gränsen efter antalet värdar: 60 sekunder för upp till ungefär 860 värdar, växande till högst 10 minuter. Du kan sätta den från 1000 till 1200000. Värdar som uppslagen inte hinner nå får inget omvänt DNS-namn (de visas med IP-adress om inte SNMP eller NetBIOS namnger dem), och skanningens statusmeddelande säger hur många som missades. Ett uppslag som får timeout eller misslyckas görs om en gång så länge gränsen räcker, och sondens namnservrar frågas i tur och ordning. Höj den för ett stort nätverk bakom en långsam DNS-server.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: för skanningar med NetBIOS-namn påslagna frågar uppslaget varje värd utan SNMP-systemnamn, värdar utan omvänt DNS-namn först. Lämna den tom (eller `0`) för att behålla den inbyggda gränsen på 2 000; du kan sätta den från 1 till 4000. Värdar över gränsen frågas inte, och skanningens statusmeddelande säger hur många. Att höja den gör också uppslaget längre (tidsgränsen anpassas efter den: ungefär 104 sekunder vid 4 000 värdar) och lägger fler NBSTAT-datagram på nätverket, vilket regler för intrångsdetektering bevakar.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: sonden letar efter ännu en väntande skanning varje minut så länge det finns kapacitet, så att en lång skanning inte blockerar alla andra. När alla platser är upptagna väntar fler skanningar tills en plats blir ledig. Varje skanning har sin egen värdsamtidighet, så resursanvändningen växer med båda inställningarna; sänk någon av gränserna för små containrar. Sätt den till 1 för att köra skanningar efter varandra.

Uppgradera OneUptime-servern innan du uppgraderar anpassade sonder för att använda samtidig discovery. Servern måste kunna utesluta skanningar som sonden fortfarande kör, så att redigering av en pågående skanning säkert köar dess nya konfiguration. När du ansluter en uppdaterad sond till en äldre server sätter du `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` tills servern är uppgraderad.

### Paketinspelning

| Variabel | Standard | Vad den gör |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | av | Sätt till `true` så att personer med behörigheten kan starta paketinspelningar på den här sonden från instrumentpanelen. Inspelningar kräver också värdnätverk och capabilityn `NET_RAW`. Se [Paketinspelning](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | Den längsta paketinspelning som den här sonden kör, från 5 till 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | Den största inspelningsfil som den här sonden skapar, från 1 till 25. |

### Vad sonden lyssnar på

En sond gör bara utgående anslutningar, om du inte slår på en lyssnare eller behåller en som är på som standard:

| Lyssnare | Inställning | Standard | Läs mer |
| --- | --- | --- | --- |
| Inkommande förfrågningar och heartbeats | `PROBE_INGRESS_PORT` | Av | [Ingress för inkommande förfrågningar](/docs/probe/incoming-request-ingress) |
| SNMP-traps | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | På, UDP 162 | [Nätverksenhets-övervakning](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | På, UDP och TCP 5140 | [Nätverkshändelser](/docs/monitor/network-events) |
| NetFlow, IPFIX och sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | På, UDP 2055, 4739 och 6343 | [Nätverkstrafik](/docs/monitor/network-traffic) |
| Hälsokontroller | `PORT` | På, TCP 3874 | `/status/live` och `/status/ready` |

I en container kan en port bara nås från andra maskiner med värdnätverk eller när du publicerar den.

Syslog-mottagaren vidarebefordrar högst `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` meddelanden per minut, `600` som standard. Därutöver vidarebefordrar den fortfarande meddelandena från en enhet som skickat mindre än en tiondel av det, upp till lika många till, och de som den läser som nätverkshändelser, upp till lika många till. Den kastar resten och loggar hur många den kastade, och vilken adress som skickade flest.

Så länge OneUptime inte kan nås, även när sonden startar före OneUptime, behåller sonden de SNMP-traps, syslog-meddelanden och flödesposter som kommer in, och skickar dem när OneUptime svarar, de äldsta först. Den behåller upp till 2 000 traps, 5 000 meddelanden och 15 000 flödesposter, färre när de är stora; därutöver kastar den de äldsta och loggar hur många. De finns bara i sondens minne, så de går förlorade när sonden startas om.

Sonden behåller också det som dess kontroller hittar under tiden, och skickar det med tidpunkten för varje kontroll. Ett resultat väntar tills det är dags för nästa kontroll av dess monitor, högst ett dygn, och utelämnas när ett nyare följer. Högst `PROBE_INGEST_MAX_QUEUE_SIZE` resultat väntar, även de bara i sondens minne.

`PROBE_NAME` och `PROBE_DESCRIPTION` läses bara av sonder som registrerar sig själva med `REGISTER_PROBE_KEY`, som de sonder en självhostad installation kör för alla projekt. En sådan sond anger sitt namn och sin beskrivning på nytt varje gång den startar, så de ändras i de här variablerna och inte i Admin Dashboard. En anpassad sond hämtar sitt namn och sin beskrivning från instrumentpanelen.

## Felsökning

### Felsök en frånkopplad sond

En sond markeras `Disconnected` när dess förfrågningar till OneUptime slutar lyckas. Sondens logg säger var varje misslyckad förfrågan fastnade, så du behöver sällan gissa.

När sonden når OneUptime igen kan du läsa detsamma på dess sida, utan ett skal på dess värd. **Senaste problem** säger från när till när den inte kunde nå OneUptime, hur många förfrågningar som misslyckades, var de fastnade och hur anslutningens självtest gick, och listar varningarna och felen den loggade. **Startinställningar** visar miljöblocket den skrev ut vid start. Båda visas för Projektägare och Projektadministratörer, i 24 timmar; en global sonds finns under **OneUptime-hälsa > Globala sonder** i administratörspanelen. Medan sonden inte når OneUptime kan den inte skicka något, så läs dess logg.

:::steps
#### Läs miljöblocket som skrivs ut vid start

Varje sond skriver ut sina inställningar vid start, på en rad som börjar med `Settings of this probe`: den OneUptime-URL den använder, sin tidsfrist för förfrågningar, sina proxyinställningar, de DNS-namnservrar den ärvde, sin version och operativsystemet den kör på. Dess sida visar dem under **Startinställningar**. Bifoga dem när du rapporterar ett problem.

#### Hitta felrapporten

Varje misslyckad förfrågan till OneUptime loggar en rad med `stalledAt` och vad det betyder. `stalledAt` är den fas som förfrågan aldrig kom förbi:

| `stalledAt` | Vad det betyder |
| --- | --- |
| `SocketAssignment` | Ingenting lämnade maskinen. Socket-poolen var full, eller så fick en konfigurerad proxy aldrig upp sin CONNECT-tunnel. |
| `TcpConnect` | Maskinen skickade SYN och fick ingenting tillbaka: en brandvägg eller säkerhetsutrustning kastar paket, eller så går värden inte att nå. |
| `TlsHandshake` | TCP anslöt, TLS blev aldrig klart. Oftast en mellanbox som inspekterar TLS. |
| `RequestSend` | Ansluten, men förfrågan skrevs aldrig färdigt: andra sidan slutade läsa. |
| `WaitingForServerResponse` | Förfrågan levererades och servern skickade ingenting tillbaka. **Sondens nätverk är i ordning**: kontrollera OneUptime-servern, dess lastbalanserare och dess omvända proxy. |
| `ResponseBody` | Servern började svara och fastnade halvvägs. |
| `Unknown` | Sonden kunde inte avgöra var förfrågan fastnade. Läs anslutningens självtest nedan härnäst. |

#### Läs anslutningens självtest

Efter tre misslyckanden i rad testar sonden samma server ett lager i taget (DNS, sedan TCP, sedan TLS, sedan en riktig HTTP-rundresa) och loggar varje steg med dess tid. Det första steget som misslyckas är ditt svar. När en proxy är konfigurerad testar sonden sträckan till proxyn, eftersom det är den enda sträcka den faktiskt gör. Testet körs högst en gång var femte minut.

#### Håll koll på långsamma förfrågningar innan de misslyckas

Förfrågningar som lyckas men tar längre tid än `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` loggas med sin tid. En sond som börjar logga förfrågningar på 20 sekunder är på väg att passera tidsfristen på 45 sekunder.
:::

På OneUptime-serverns sida loggas också en sondförfrågan som besvaras långsamt, eller som sonden gav upp innan ett svar skickades, med sondens id. De två loggarna tillsammans berättar på vilken sida av anslutningen felet ligger.

### En sond ligger efter

En sond **Ligger efter** när dess monitorer väntar mer än en minut efter sin kontrolltid, så att de kontrolleras mer sällan än inställt. Dess **Status** i tabellen **Anpassade sonder** visar då hur långt efter den ligger, till exempel 15 minuter: så länge har dess monitor som väntat längst väntat efter sin kontrolltid. Dess sida säger detsamma under **Monitorkontroller**, och sedan när. För de sonder som en självhostad OneUptime själv kör, säger OneUptime-hälsa i Administratörspanelen också till, med hur långt efter och sedan när. Detsamma gäller nätverksenheterna den avfrågar: när de väntar mer än en minut efter sin avfrågningstid visar dess **Status** också **Ligger efter**, och dess sida visar **Avfrågningar av nätverksenheter** med hur långt och sedan när. En enhet som väntar på sin tur behåller då sina monitorers status i stället för att gå offline, och sondens ägare får besked en gång: se [Nätverksenhets-övervakning](/docs/monitor/network-device-monitor#en-enhet-i-taget). Huvudadministratörer meddelas när en global sond hamnar efter, och en [sondstatusmonitor](/docs/monitor/probe-status-monitor) kan larma när en av dina gör det.

En sond kan också hamna efter för att OneUptime inte ger den dess arbete: OneUptimes App-repliker avvisar de flesta av sondernas förfrågningar om arbete eftersom de inte hinner, och alla sonder hamnar efter samtidigt. Dess sida säger det då, och sedan när, i stället för vad som ska ändras på sonden. Inget på sonden behöver ändras, och den kommer ikapp så snart OneUptime delar ut arbetet igen. På en självhostad OneUptime nämner OneUptime-hälsa i Administratörspanelen de App-replikerna och säger vad du ska göra, först att starta om dem. Huvudadministratörer meddelas genom sina [Aviseringar om avbrott](/docs/emails/email-providers#få-veta-när-e-post-eller-sonderna-slutar-fungera), och var och en av de replikerna skriver en rad `Probe alarm:` i sin logg.

En sond kontrollerar upp till `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer samtidigt, 500 med sina standardinställningar, och ber om fler så snart den har plats. Den ber om sina monitorer vid samma tidpunkt varje minut, och när det som står på tur inte hinns med före nästa minut, ber den från och med då tidigare i minuten, så att dess monitorer fortfarande kontrolleras varje minut. Den hamnar efter när fler monitorer står på tur än den hinner kontrollera, till exempel när många av deras kontroller pågår tills de når sin tidsgräns. Så kommer den ikapp:

- Uppdatera sonden. En äldre sond ber om sina monitorer bara en gång i minuten, så den kontrollerar högst `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer i minuten.
- Låt den kontrollera fler monitorer samtidigt: höj `PROBE_MONITORING_WORKERS` och starta om sonden. För de sonder som en självhostad OneUptime kör är det `GLOBAL_PROBE_1_MONITORING_WORKERS` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` för sonden med namnet i `GLOBAL_PROBE_2_NAME`), eller sondens `monitoringWorkers` i Helm-chartets värden.
- Ge den mer CPU och minne, eller kör en kopia till med samma `PROBE_ID` och samma `PROBE_KEY`: kopiorna delar på dess monitorer.

En sond avfrågar upp till `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` nätverksenheter samtidigt, 25 med sina standardinställningar, och ber om fler så snart den har plats. Den hamnar efter med dem när fler enheter står på tur än den hinner avfråga, till exempel när många av dem inte svarar och deras avfrågningar pågår tills de når sin tidsgräns. Så kommer den ikapp:

- Uppdatera sonden. En äldre sond ber om sina enheter bara en gång i minuten, och avfrågar därför högst `NETWORK_DEVICE_POLL_FETCH_LIMIT` enheter i minuten, 250 som standard.
- Låt den avfråga fler enheter samtidigt: höj `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` och starta sedan om sonden. För de sonder som en självhostad OneUptime kör är det `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` för sonden med namnet i `GLOBAL_PROBE_2_NAME`), eller sondens `networkDevicePollConcurrency` i Helm-diagrammets värden.
- Ge den mer CPU och minne, eller kör en kopia till med samma `PROBE_ID` och samma `PROBE_KEY`: kopiorna delar på dess enheter.
- Flytta några av dess enheter till en annan sond.

Medan den ligger efter med sina enheter säger dess sida hur många den avfrågar per minut, hur många den behöver avfråga för att avfråga varje enhet så ofta som inställt, och vad `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` ska sättas till på hur många kopior för att hinna med. Aviseringen som dess ägare får säger detsamma. För de sonder som en självhostad OneUptime själv kör säger OneUptime-hälsa i Administratörspanelen vad som ska ställas in.

### När en sond förlorar sin internetåtkomst

En sond som når internet kontrollerar att den fortfarande gör det när den startar och var tionde minut: den frågar google.com, facebook.com, microsoft.com, youtube.com och apple.com över HTTPS, via sina proxyinställningar. När den nådde någon av dem och nu inte når någon har den förlorat sin väg ut (en ändrad brandvägg eller proxy, en DNS-namnserver som slutat fungera på dess värd, ett avbrott i en NAT-gateway), och varje kontroll av en offentlig adress misslyckas på grund av det. Sonden gör då följande:

- loggar en rad om det, och rapporterar när och varför när den hör av sig: OneUptime-hälsa i administratörspanelen namnger den, och en anpassad sonds sida säger det under **Internetåtkomst**;
- håller inne resultaten av sina misslyckade kontroller av offentliga adresser tills den når webbplatserna igen, som OneUptime Clouds sonder gör, så att deras monitorer behåller sin status i stället för att alla gå ned på en gång. En misslyckad kontroll frågar webbplatserna igen, så inhållandet börjar redan med den första. Kontroller av privata adresser (RFC 1918-, CGNAT- och IPv6 unique-local-adresser, namn med en enda etikett, namn som slutar på `.local` eller `.internal`, och namn som slås upp till sådana adresser) rapporteras fortfarande, och det gör även varje körning med Testa monitor. Även misslyckade kontroller av en syntetisk monitor eller en Custom Code-monitor hålls inne när alla adresser som står i dess skript är offentliga.

Sätt `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` för att rapportera varje misslyckad kontroll som den är. En sond som inte har nått någon av de här webbplatserna sedan den startade, till exempel en i ett air-gapped nätverk, håller aldrig inne ett resultat: den rapporterar varje kontroll som den alltid har gjort.

I ett nätverk som hålls borta från internet sätter du `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`, så att din brandvägg inte ser några försök att nå de här webbplatserna. Sonden frågar då ingen av dem: inte när den startar, inte var tionde minut och inte efter en misslyckad kontroll. Den provar inte heller Googles, Microsofts och Apples e-postservrar, som en sond som inte kan pinga annars gör när en e-postserver på internet inte svarar på port 25. Den rapporterar varje misslyckad kontroll som den är, och en anpassad sonds sida säger **Kontrollen är avstängd** under **Internetåtkomst**.

För de sonder som en självhostad OneUptime kör sätter du `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` för sonden med namnet i `GLOBAL_PROBE_2_NAME`) och kör `npm start`, eller sätter `probes.<name>.holdResultsWhenOffline: false` i Helm-chartets värden och kör `helm upgrade`. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` och `probes.<name>.internetAccessCheckEnabled: false` stänger av kontrollen på samma sätt.

När mer än en sond kontrollerar samma monitorer pekar OneUptime också ut en sond som misslyckas med det som de andra klarar: mer än 80 % av dess kontroller av minst 10 monitorer som en annan sond såg uppe de senaste 10 minuterna. OneUptime-hälsa säger det, och en anpassad sonds sida under **Andra sonder**.

### Testa inifrån sonden

En sond kan nå andra adresser och hitta andra namn än din dator. De här kommandona, körda i sondens container, visar vad sonden ser:

| Kommando | Vad det visar |
| --- | --- |
| `ping -c 3 <address>` | Om en adress svarar på ping. |
| `traceroute <address>` | Vägen till en adress. |
| `oneuptime lookup <name>` | Ett namns adresser, så som sondens kontroller hittar dem. |
| `oneuptime lookup <address>` | En adress namn enligt var och en av sondens DNS-servrar. Nätverksskanningar ger värdarna det namnet. |
| `oneuptime in-container fetch <URL>` | HTTP-statusen som en URL svarar med, eller varför den inte svarar. |
| `oneuptime in-container date` | Sondens klocka. |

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

Sonder från före 19.1 har `nslookup` i stället för `oneuptime lookup`.

Sondens avbildning har inget skal och inga andra verktyg. Om du vill använda dina egna startar du en container som delar sondens nätverk:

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

### Andra problem

:::details Sonden stannar direkt efter start
Dess logg säger vad som saknas: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` eller `PROBE_ID is not set`. När alla tre är satta men ID:t och nyckeln inte stämmer med någon sond avvisar OneUptime dem och sonden stannar direkt, med OneUptimes svar i sin logg: `No probe has this ID and key`. Kopiera ID:t och nyckeln igen med **Visa ID och nyckel**.

När ID:t tillhör en sond men nyckeln inte är dess nyckel säger sondens sida det också, under dess anslutningsstatus: när sonden senast avvisades, och från vilken adress, i 24 timmar.
:::

:::details Sonden startade medan OneUptime inte gick att nå
Den fortsätter att försöka, och ansluter så snart OneUptime svarar: 30 sekunder efter det första misslyckandet, sedan ungefär en gång i minuten. Varje misslyckande loggas med vad som gick fel och när sonden försöker igen, på en rad som börjar med `Failed to register probe`. Tills den ansluter svarar `/status/ready` att den inte är registrerad än.
:::

:::details Sonden är Frånkopplad efter att dess värd har startats om
Den startades utan en omstartspolicy, så den förblev stoppad. Starta den med `docker start oneuptime-probe` och ge den sedan policyn med `docker update --restart unless-stopped oneuptime-probe`, så att den startar av sig själv efter nästa omstart.
:::

:::details Sonden fungerade tills någon återställde dess nyckel
**Återställ sondnyckel** på sondens sida skapar en ny nyckel, och den gamla slutar fungera direkt. Kopiera den nya nyckeln med **Visa ID och nyckel**, sätt den som `PROBE_KEY` och starta om sonden.

Till dess säger sondens sida det under dess anslutningsstatus: när sonden senast avvisades, från vilken adress, och att nyckeln den skickar är den den hade före återställningen.
:::

:::details En självhostad global sond visas två gånger, och den gamla förblir Frånkopplad
En global sond känns igen enbart på sin nyckel. Startad med en ny nyckel registreras den som en ny global sond med samma namn, och varje monitor stannar kvar på den gamla, som förblir **Frånkopplad**. Det händer när nyckeln genereras på nytt, till exempel av Helm-chartet under Argo CD eller `helm template` utan `gitops: argocd`. Serverns logg namnger då den nya sonden och säger vad du ska göra. OneUptime flyttar aldrig monitorerna på egen hand: vem som helst med `REGISTER_PROBE_KEY` kan registrera en sond med vilket namn som helst, så ett namn bevisar ingenting. Nya monitorer får inte längre en global sond som har varit **Frånkopplad** i mer än ett dygn.

För att få monitorerna kontrollerade igen gör du något av följande i administratörspanelen, under **Inställningar > Globala sonder**:

- Ge sonden tillbaka dess gamla nyckel. Välj **Visa ID och nyckel** på den gamla raden, sätt den nyckeln som sondens `PROBE_KEY` (sondens `key` i Helm-chartets värden, eller `GLOBAL_PROBE_1_KEY` i `config.env`), starta om sonden och ta sedan bort den nya raden.
- Eller välj **Flytta monitorer** på den gamla raden och välj den nya sonden. Varje monitor som den gamla sonden har, i varje projekt, flyttas till den i ett steg. En monitor som redan körs på båda behåller båda. Ta sedan bort den gamla raden.

Lås nyckeln så att den inte ändras igen: med Helm-chartet sätter du sondens `key` eller `existingSecret`, eller `gitops: argocd` (se chartets [Argo CD och `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details En monitor säger att den inte når en privat adress
Sonder avvisar privata adresser tills du tillåter dem. Sätt `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` på sonden och starta om den: se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access).
:::

Har du fortfarande problem, skapa ett ärende på [GitHub](https://github.com/oneuptime/oneuptime) eller [kontakta supporten](https://oneuptime.com/support).

## Nästa steg

:::cards
- [Skapa en monitor](/docs/monitor/create-monitor): Välj vad som kontrolleras och vilka sonder som kontrollerar det.
- [Ingress för inkommande förfrågningar](/docs/probe/incoming-request-ingress): Låt tjänster utan internetåtkomst skicka heartbeats via sonden.
- [Paketinspelning](/docs/probe/packet-capture): Spela in trafiken som sonden ser, från instrumentpanelen.
- [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access): Låt en sond kontrollera privata adresser.
:::
