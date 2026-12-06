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
- **En maskin i nätverket du vill övervaka.** Den behöver Docker, Docker Compose eller Kubernetes, en väg till tjänsterna som sonden ska kontrollera och utgående HTTPS till `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Installera en sond

:::steps
### Skapa sonden

Öppna **Monitorer → Inställningar → Sonder** och klicka på **Skapa Sond**. Ge den ett **Namn** och en **Beskrivning**: båda är obligatoriska. **Fler fält** innehåller **Sondlogotyp**, **Lägg till på nya monitorer**, som gör att varje ny monitor börjar med den här sonden vald, och **Etiketter**.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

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

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

Utan värdens nätverk, som i Kubernetes-Deployment ovan eller med Docker på ett bridgenätverk, lämnar sondens kontroller maskinen från värdens egen adress, som sonden inte kan se inifrån sin container. `PROBE_HOST_IP_ADDRESSES` talar om adressen för den, så att [Säkerhetshändelser](/docs/telemetry/security-events) känner igen sondens avfrågningar, upptäckter och monitorkontroller som dess eget arbete. Kubernetes-Deployment sätter den från `status.hostIPs`, som innehåller båda adresserna för en dual-stack-nod; på Kubernetes äldre än 1.29 använder du `status.hostIP`. På ett Docker-bridgenätverk anger du själv värdens adress, till exempel `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### Kontrollera att den ansluter

Inom en minut eller två visar sondens **Status** i tabellen **Anpassade sonder** **Ansluten**. Visar den fortfarande **Frånkopplad** står orsaken i sondens logg: se [Felsök en frånkopplad sond](#felsök-en-frånkopplad-sond).

### Låt sonden kontrollera en monitor

En sond kontrollerar bara de monitorer den är tillagd i. En ny monitor väljer sina sonder i steget **Sonder och intervall** i **Skapa monitor**. För en befintlig monitor öppnar du den och går till **Konfiguration → Sonder och intervall**. Sidan har tre kort:

- **Övervakningsintervall**: hur ofta var och en av monitorns sonder kontrollerar den. Välj ett intervall så sparas det direkt. Syntetiska, Custom Code- och SSL-certifikatmonitorer erbjuds var 5:e minut eller mer sällan; en monitor som redan har ett kortare intervall, eller ett schema som satts via API:et, behåller det och visar det i listan.
- **Sonder**: klicka på **Lägg till sond** och välj din anpassade sond. Om en sond ska sluta kontrollera den här monitorn stänger du av den med **Redigera** i radens meny, eller tar bort raden.
- **Sondöverensstämmelse**: hur många av monitorns sonder som måste se samma resultat innan dess status ändras, ifyllt i meningen "Ändra den här monitorns status när ... sonder är överens". Lämna rutan tom för alla. Bara sonder som är påslagna och anslutna räknas, så ett högre tal betyder också alla. Talet sparas när du lämnar rutan eller trycker på **Enter**.

Monitorer som sonder inte kontrollerar (Manuell, Inkommande förfrågan, Inkommande e-post, Server, Nätverksenhet och telemetrimonitorerna) har ingen sida Sonder och intervall.
:::

> [!TIP]
> En sond som ska kontrollera privata adresser, som `http://10.0.0.5/health`, behöver `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Sonder avvisar privata adresser tills du tillåter dem: se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access). Om du inte behöver passiv Syslog- eller flödesinsamling på värdportar, sätt `PROBE_SYSLOG_RECEIVER_ENABLED=false` och `PROBE_NETFLOW_RECEIVER_ENABLED=false` (eller använd serverns `/install/probe`-skript, som stänger av dem som standard).

## Uppdatera en sond

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Kör sedan kommandot från [Kör sonden](#kör-sonden) igen.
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

Sondens sida visar versionen den kör, under **Sondstatus**. En sond äldre än 17.1.0 kan inte generera koderna för en [engångskodshemlighet](/docs/monitor/monitor-secrets#logga-in-med-en-engångskod): dess sida säger det, och det gör också formuläret för en monitor som den kontrollerar. Detsamma gäller en sond som är för gammal för att skicka en API-monitors begärandetext när den är en JSON-array, ett enda värde eller text.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

När en sond hamnar en huvudversion eller mer efter OneUptime meddelas dess ägare en gång, med det den saknar och en länk till det här avsnittet; en sond utan ägare meddelar Projektägarna. De meddelas igen först när den hamnar efter en senare huvudversion, eller när den hamnar efter igen efter att ha uppdaterats. Var och en väljer hur de får veta det med **Sond en huvudversion efter**, under **Användarinställningar → Aviseringsinställningar**: från början via e-post. En sond som bara ligger efter med mindre versioner visar det på sin sida, och ingen meddelas.

## Vad en sond skickar när den hör av sig

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| Fält | Skickas | Vad OneUptime gör med det |
| --- | --- | --- |
| `probeVersion` | Med varje förfrågan | Sparar versionen sonden kör. Dess sida och **Anpassade sonder** visar när den är äldre än OneUptime, och dess ägare meddelas en gång när den hamnar en huvudversion efter. |
| `probeCapabilities` | Med varje förfrågan | Ger sonden bara det arbete den kan utföra. En kontroll som behöver en nyare sond misslyckas, med en mening om att uppdatera den. |
| `probeInterfaceAddresses` | En gång i minuten | Sparar adresserna på sondens nätverksgränssnitt, och dem som `PROBE_HOST_IP_ADDRESSES` ger den. [Säkerhetshändelser](/docs/telemetry/security-events) känner igen sondens egna avfrågningar, upptäckter och monitorkontroller i dina nätverksflöden på dem, och blocklistan blockerar dem aldrig. Loopback-, link-local- och multicastadresser utelämnas. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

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
- **Monitorernas HTTP-kontroller**: Website-, API-, Extern statussida-, Custom Code-, SSL-certifikat-, syntetiska och domänmonitorer. SSL-certifikat- och syntetiska monitorer använder `HTTPS_PROXY_URL`, eller `HTTP_PROXY_URL` när bara den är satt.
- **Inte de andra kontrollerna.** Ping, Port, DNS, SNMP och de andra kontrollerna som inte är HTTP ansluter direkt.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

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
| `Cannot assign requested address` | IPv6 är avstängt i sondens nätverksnamnrymd. Kontrollera `net.ipv6.conf.all.disable_ipv6` och `net.ipv6.conf.lo.disable_ipv6`: `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` inne i sonden skriver ut `1` när det är avstängt. Med värdnätverk är det värdens inställningar. |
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

- **Vilka värdar som frågas:** upptäckta värdar som varken har ett SNMP-systemnamn eller ett omvänt DNS-namn (PTR), och bara på privata adresser (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) eller carrier-grade NAT-adresser (`100.64.0.0/10`). Offentliga adresser frågas aldrig, och en värd vars omvända DNS-uppslag från sonden gav ett namn får aldrig någon fråga. En värd vars uppslag misslyckades, fick timeout eller hoppades över när uppslagens tidsbudget tog slut kan fortfarande frågas, även om den har en PTR-post.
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
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Tidsfrist för att kontrollera en monitor, varefter kontrollen överges och görs om i nästa cykel. Standardvärdet växer när tidsgränsen för syntetiska skript höjs, så att ett skript aldrig avbryts. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgräns för syntetiska monitorers skript, i millisekunder. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Sätt till `true` för att köra Chromium i syntetiska monitorer inuti sin egen sandlåda. Slå bara på den när sondens container körs med en seccomp-profil som tillåter sandlådan, till exempel Playwrights: utan en kan Chromium inte starta. Så länge den är avslagen loggar sonden en varning vid start. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Maximalt antal syntetiska monitorkörningar som väntar på en webbläsarplats på denna sond innan den slutar hämta fler, minst 1. Standardvärdet är fyra gånger sondens syntetiska samtidighet (minst 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Tidsgräns för Custom Code-monitorers skript, i millisekunder. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Sätt till `true` för att Website-, API-, Extern statussida- och Custom Code-monitorer på den här sonden ska få nå privata adresser. Se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | SSL-certifikat-, Website- och API-monitorer på den här sonden frågar ett certifikats utfärdare om den har återkallat certifikatet, som webbläsare gör. Sätt till `false` för att sluta fråga, till exempel på en sond utan internetåtkomst. En utfärdare som sonden inte når räknas aldrig som en återkallelse: sonden väntar några sekunder på varje responder den inte når, ungefär en gång var 5:e minut. Se [Övervakning av SSL-certifikat](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Minne, i megabyte, som den här sonden håller listor över återkallade certifikat (CRL:er) i, minst 1. Varje CRL behålls till utfärdarens nästa uppdatering, högst en timme, och laddas sedan ned igen bara om den har ändrats. Om de CRL:er dina monitorer använder inte får plats laddar sonden ned några av dem innan det är dags och loggar en varning högst en gång i timmen. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Hur många nätverksenheter sonden pollar samtidigt. Höj den för en sond som pollar många enheter. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Maximalt antal traceroutes som sonden kör samtidigt efter misslyckade nätverksmonitorkontroller, från 1 till 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Högsta antal oskickade kontrollresultat i sondens minne när OneUptime är upptaget, från 1 till 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Högsta antal pollresultat för nätverksenheter som sonden samlar i en batchbegäran till OneUptime, från 1 till 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Längsta väntetid i millisekunder innan sonden skickar en partiell batch med pollresultat för nätverksenheter, från 0 till 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Högsta antal oskickade pollresultat för nätverksenheter i sondens minne när OneUptime är upptaget, från 1 till 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#vad-en-sond-skickar-när-den-hör-av-sig). |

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

Syslog-mottagaren vidarebefordrar högst `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` meddelanden per minut, `600` som standard. Därutöver vidarebefordrar den fortfarande de meddelanden den läser som nätverkshändelser, upp till lika många till, kastar resten och loggar hur många den kastade.

`PROBE_NAME` och `PROBE_DESCRIPTION` läses bara av sonder som registrerar sig själva med `REGISTER_PROBE_KEY`, som de sonder en självhostad installation kör för alla projekt. En anpassad sond hämtar sitt namn och sin beskrivning från instrumentpanelen.

## Felsökning

### Felsök en frånkopplad sond

En sond markeras `Disconnected` när dess förfrågningar till OneUptime slutar lyckas. Sondens logg säger var varje misslyckad förfrågan fastnade, så du behöver sällan gissa.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Läs miljöblocket som skrivs ut vid start

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### Hitta felrapporten

Varje misslyckad förfrågan till OneUptime loggar ett block med `stalledAt` och `whatThisMeans`. `stalledAt` är den fas som förfrågan aldrig kom förbi:

| `stalledAt` | Vad det betyder |
| --- | --- |
| `SocketAssignment` | Ingenting lämnade maskinen. Socket-poolen var full, eller så fick en konfigurerad proxy aldrig upp sin CONNECT-tunnel. |
| `TcpConnect` | Maskinen skickade SYN och fick ingenting tillbaka: en brandvägg eller säkerhetsutrustning kastar paket, eller så går värden inte att nå. |
| `TlsHandshake` | TCP anslöt, TLS blev aldrig klart. Oftast en mellanbox som inspekterar TLS. |
| `RequestSend` | Ansluten, men förfrågan skrevs aldrig färdigt: andra sidan slutade läsa. |
| `WaitingForServerResponse` | Förfrågan levererades och servern skickade ingenting tillbaka. **Sondens nätverk är i ordning**: kontrollera OneUptime-servern, dess lastbalanserare och dess omvända proxy. |
| `ResponseBody` | Servern började svara och fastnade halvvägs. |
| `Unknown` | Sonden kunde inte avgöra var förfrågan fastnade. Läs anslutningens självtest nedan härnäst. |

Samma block rapporterar också `deadlineOverrunInMs`. Tog en tidsfrist på 45000ms mycket längre än 45000ms i verklig tid var själva sondprocessen blockerad: kontrollera `probeProcess.eventLoopMaxDriftInMs` i blocket innan du undersöker nätverket.

#### Läs anslutningens självtest

Efter tre misslyckanden i rad testar sonden samma server ett lager i taget (DNS, sedan TCP, sedan TLS, sedan en riktig HTTP-rundresa) och loggar varje steg med dess tid. Det första steget som misslyckas är ditt svar. När en proxy är konfigurerad testar sonden sträckan till proxyn, eftersom det är den enda sträcka den faktiskt gör. Testet körs högst en gång var femte minut.

#### Håll koll på långsamma förfrågningar innan de misslyckas

Förfrågningar som lyckas men tar längre tid än `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` loggas med sin tid. En sond som börjar logga förfrågningar på 20 sekunder är på väg att passera tidsfristen på 45 sekunder.
:::

På OneUptime-serverns sida loggas också en sondförfrågan som besvaras långsamt, eller som sonden gav upp innan ett svar skickades, med sondens id. De två loggarna tillsammans berättar på vilken sida av anslutningen felet ligger.

### En sond ligger efter

En sond **Ligger efter** när dess monitorer väntar mer än en minut efter sin kontrolltid, så att de kontrolleras mer sällan än inställt. Dess **Status** i tabellen **Anpassade sonder** visar då hur långt efter den ligger, till exempel 15 minuter: så länge har dess monitor som väntat längst väntat efter sin kontrolltid. Dess sida säger detsamma under **Monitorkontroller**, och sedan när. För de sonder som en självhostad OneUptime själv kör, säger OneUptime-hälsa i Administratörspanelen också till, med hur långt efter och sedan när. Detsamma gäller nätverksenheterna den avfrågar: när de väntar mer än en minut efter sin avfrågningstid visar dess **Status** också **Ligger efter**, och dess sida visar **Avfrågningar av nätverksenheter** med hur långt och sedan när. En enhet som väntar på sin tur behåller då sina monitorers status i stället för att gå offline, och sondens ägare får besked en gång: se [Nätverksenhets-övervakning](/docs/monitor/network-device-monitor#en-enhet-i-taget). Huvudadministratörer meddelas när en global sond hamnar efter, och en [sondstatusmonitor](/docs/monitor/probe-status-monitor) kan larma när en av dina gör det.

En sond kan också hamna efter för att OneUptime inte ger den dess arbete: OneUptimes App-repliker avvisar de flesta av sondernas förfrågningar om arbete eftersom de inte hinner, och alla sonder hamnar efter samtidigt. Dess sida säger det då, och sedan när, i stället för vad som ska ändras på sonden. Inget på sonden behöver ändras, och den kommer ikapp så snart OneUptime delar ut arbetet igen. På en självhostad OneUptime nämner OneUptime-hälsa i Administratörspanelen de App-replikerna och säger vad du ska göra, först att starta om dem. Huvudadministratörer meddelas genom sina [Aviseringar om avbrott](/docs/emails/email-providers#få-veta-när-e-post-eller-sonderna-slutar-fungera), och var och en av de replikerna skriver en rad `Probe alarm:` i sin logg.

En sond kontrollerar upp till `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer samtidigt, 10 med sina standardinställningar, och ber om fler så snart den har plats. Den ber om sina monitorer vid samma tidpunkt varje minut, och när det som står på tur inte hinns med före nästa minut, ber den från och med då tidigare i minuten, så att dess monitorer fortfarande kontrolleras varje minut. Den hamnar efter när fler monitorer står på tur än den hinner kontrollera, till exempel när många av deras kontroller pågår tills de når sin tidsgräns. Så kommer den ikapp:

- Uppdatera sonden. En äldre sond ber om sina monitorer bara en gång i minuten, så den kontrollerar högst `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitorer i minuten.
- Låt den kontrollera fler monitorer samtidigt: höj `PROBE_MONITORING_WORKERS` och starta om sonden. För de sonder som en självhostad OneUptime kör är det `GLOBAL_PROBE_1_MONITORING_WORKERS` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` för sonden med namnet i `GLOBAL_PROBE_2_NAME`), eller sondens `monitoringWorkers` i Helm-chartets värden.
- Ge den mer CPU och minne, eller kör en kopia till med samma `PROBE_ID` och samma `PROBE_KEY`: kopiorna delar på dess monitorer.

En sond avfrågar upp till `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` nätverksenheter samtidigt, 25 med sina standardinställningar, och ber om fler så snart den har plats. Den hamnar efter med dem när fler enheter står på tur än den hinner avfråga, till exempel när många av dem inte svarar och deras avfrågningar pågår tills de når sin tidsgräns. Så kommer den ikapp:

- Uppdatera sonden. En äldre sond ber om sina enheter bara en gång i minuten, och avfrågar därför högst `NETWORK_DEVICE_POLL_FETCH_LIMIT` enheter i minuten, 250 som standard.
- Låt den avfråga fler enheter samtidigt: höj `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` och starta sedan om sonden. För de sonder som en självhostad OneUptime kör är det `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` i `config.env` med Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` för sonden med namnet i `GLOBAL_PROBE_2_NAME`), eller sondens `networkDevicePollConcurrency` i Helm-diagrammets värden.
- Ge den mer CPU och minne, eller kör en kopia till med samma `PROBE_ID` och samma `PROBE_KEY`: kopiorna delar på dess enheter.
- Flytta några av dess enheter till en annan sond.

Medan den ligger efter med sina enheter säger dess sida hur många den avfrågar per minut, hur många den behöver avfråga för att avfråga varje enhet så ofta som inställt, och vad `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` ska sättas till på hur många kopior för att hinna med. Aviseringen som dess ägare får säger detsamma. För de sonder som en självhostad OneUptime själv kör säger OneUptime-hälsa i Administratörspanelen vad som ska ställas in.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Andra problem

:::details Sonden stannar direkt efter start
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details Sonden fungerade tills någon återställde dess nyckel
**Återställ sondnyckel** på sondens sida skapar en ny nyckel, och den gamla slutar fungera direkt. Kopiera den nya nyckeln med **Visa ID och nyckel**, sätt den som `PROBE_KEY` och starta om sonden.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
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
