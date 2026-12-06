# Benutzerdefinierte Sonden

Eine benutzerdefinierte Sonde ist ein kleiner Agent, den Sie in Ihrem eigenen Netzwerk betreiben. Sie prüft die Monitore, denen Sie sie hinzufügen, etwa interne Websites, APIs und Server hinter Ihrer Firewall, und sendet die Ergebnisse an OneUptime. Sie baut nur ausgehende Verbindungen über HTTPS auf, sodass in Ihrem Netzwerk nichts Verbindungen aus dem Internet annehmen muss. Um zwischen einer Sonde, einem Agenten, einem Collector und einem Runner zu wählen, lesen Sie [Was nehme ich wann?](/docs/introduction/which-one#sonde-agent-collector-oder-runner).

:::cards
- [So funktioniert es](#so-funktioniert-es): Was die Sonde tut und woran OneUptime erkennt, dass sie läuft.
- [Eine Sonde installieren](#eine-sonde-installieren): In OneUptime anlegen, mit Docker, Docker Compose oder Kubernetes starten und Monitoren hinzufügen.
- [Umgebungsvariablen](#umgebungsvariablen): Jede Einstellung, die die Sonde liest, mit ihrem Standardwert.
- [Eine getrennte Sonde untersuchen](#eine-getrennte-sonde-untersuchen): Herausfinden, wo die Anfragen der Sonde an OneUptime hängen bleiben.
:::

## So funktioniert es

```mermaid title="Was eine benutzerdefinierte Sonde tut"
sequenceDiagram
    participant P as Benutzerdefinierte Sonde
    participant O as OneUptime
    P->>O: Ich laufe<br/>(jede Minute)
    P->>O: Welche meiner Monitore<br/>sind fällig?
    O-->>P: Die zu prüfenden Monitore
    Note over P: Prüft jeden einzelnen<br/>in Ihrem Netzwerk
    P->>O: Die Ergebnisse senden
    Note over O: Aktualisiert den Status,<br/>öffnet Vorfälle oder Alarme
```

- **Die Sonde verbindet sich nach außen.** Jede Anfrage geht von der Sonde über HTTPS an `ONEUPTIME_URL`. Von außerhalb Ihres Netzwerks muss nichts die Sonde erreichen.
- **Sie prüft nur ihre eigenen Monitore.** Die Sonde fragt OneUptime nach den Monitoren, denen sie hinzugefügt ist, prüft jeden, sobald er fällig ist, und sendet das Ergebnis zurück. OneUptime entscheidet anhand der Ergebnisse, ob sich der Status eines Monitors ändert.
- **OneUptime achtet darauf, dass sie läuft.** Jede Anfrage der Sonde gilt als Lebenszeichen, und die Sonde sendet mindestens jede Minute eine. Nach etwa drei Minuten ohne eine zeigt die Sonde **Getrennt**, und ihre Eigentümer werden benachrichtigt. Hat eine Sonde keine Eigentümer, werden die Projektinhaber benachrichtigt. Um wie bei jedem Ausfall alarmiert zu werden, mit einem Vorfall, bis sie zurück ist, fügen Sie einen [Sondenstatus-Monitor](/docs/monitor/probe-status-monitor) hinzu: **Diese Sonde überwachen** auf der Seite der Sonde legt einen an.

## Bevor Sie beginnen

- **Der Growth-Plan, in OneUptime Cloud.** Das Anlegen einer Sonde setzt ihn voraus. Eine selbst gehostete Installation hat keine Plangrenzen.
- **Die Berechtigung, Sonden anzulegen.** Projektinhaber, Projektadministratoren und Projektmitglieder haben sie, ebenso alle, deren Rolle das Anlegen von Sonden erlaubt.
- **Ein Rechner in dem Netzwerk, das Sie überwachen möchten.** Er braucht Docker, Docker Compose oder Kubernetes, eine Route zu den Diensten, die die Sonde prüfen soll, und ausgehendes HTTPS zu `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Eine Sonde installieren

:::steps
### Die Sonde anlegen

Öffnen Sie **Monitore → Einstellungen → Sonden** und klicken Sie auf **Sonde erstellen**. Geben Sie ihr einen **Name** und eine **Beschreibung**: beide sind Pflicht. Unter **Weitere Felder** finden Sie das **Sondenlogo**, **Zu neuen Monitoren hinzufügen**, womit jeder neue Monitor mit dieser Sonde als Auswahl beginnt, und **Beschriftungen**.

### ID und Schlüssel kopieren

Die Sonde braucht ihre ID und ihren Schlüssel, um sich zu verbinden. Zum Kopieren öffnen Sie das Menü der Sonde in der Tabelle **Benutzerdefinierte Sonden** und wählen **ID und Schlüssel anzeigen**. Jeder, der die Tabelle sieht, kann die ID einer Sonde kopieren; ihr Schlüssel wird nur Projektinhabern und Projektadministratoren angezeigt, die **ID und Schlüssel anzeigen** sehen, wo die anderen **ID anzeigen** sehen.

Projektinhaber und Projektadministratoren können auch auf die Sonde klicken: Die Karte **Ihre benutzerdefinierte Sonde einrichten** auf ihrer Seite zeigt den Docker-Befehl mit bereits eingesetzter ID und eingesetztem Schlüssel.

### Die Sonde starten

Starten Sie sie auf dem gewählten Rechner, mit der ID und dem Schlüssel der Sonde. Wenn Sie OneUptime selbst hosten, setzen Sie `ONEUPTIME_URL` auf die URL Ihrer Installation statt auf `https://oneuptime.com`.

Jede OneUptime-Instanz stellt das Installationsskript für ihre eigene Version bereit: Der folgende Befehl lädt es von `https://oneuptime.com` herunter, ersetzen Sie es bei einem selbst gehosteten OneUptime also durch Ihre URL. Das Installationsskript wird zuerst als `install.sh` gespeichert, damit Sie es vor dem Ausführen lesen können.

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

Starten Sie sie dann mit `docker compose up -d`.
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

Wenden Sie sie dann mit `kubectl apply -f oneuptime-probe.yaml` an.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

Mit Host-Networking (`--network host`, `network_mode: host`) nutzt die Sonde das Netzwerk des Hosts selbst, IPv6 eingeschlossen. Lesen Sie [IPv6-Ziele überwachen](#ipv6-ziele-überwachen), bevor Sie sie ohne Host-Networking starten.

Jede Einrichtung startet die Sonde nach einem Absturz und nach einem Neustart ihres Hosts wieder: Docker und Docker Compose mit der Neustartrichtlinie `unless-stopped`, die auch das Installationsskript setzt, und Kubernetes mit seinem Deployment. Eine Sonde, die mit einem älteren Befehl ohne `--restart` gestartet wurde, bleibt nach einem Neustart gestoppt: Geben Sie ihr die Richtlinie mit `docker update --restart unless-stopped oneuptime-probe`.

Jede Einrichtung startet die Sonde aus dem Image des Releases, das dieses OneUptime betreibt, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, wie es das Installationsskript und der Befehl auf der Seite der Sonde tun, sodass die Sonde jede Prüfung ausführt, die OneUptime ihr übergibt. Diese Dokumentation nennt das Release des OneUptime, das sie ausliefert: Öffnen Sie sie bei einem selbst gehosteten OneUptime dort, oder kopieren Sie den Befehl von der Seite der Sonde.

Ohne Host-Netzwerk, wie im Kubernetes-Deployment oben oder mit Docker in einem Bridge-Netzwerk, verlassen die Prüfungen der Sonde den Rechner über die eigene Adresse des Hosts, die die Sonde aus ihrem Container heraus nicht sehen kann. `PROBE_HOST_IP_ADDRESSES` teilt ihr diese Adresse mit, damit [Sicherheitsereignisse](/docs/telemetry/security-events) die Abfragen, Erkennungsscans und Monitorprüfungen der Sonde als ihre eigene Arbeit erkennt. Das Kubernetes-Deployment setzt sie aus `status.hostIPs`, das beide Adressen eines Dual-Stack-Knotens enthält; unter Kubernetes vor 1.29 verwenden Sie `status.hostIP`. In einem Docker-Bridge-Netzwerk geben Sie die Adresse des Hosts selbst an, etwa `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### Prüfen, ob sie sich verbindet

Nach ein bis zwei Minuten zeigt der **Status** der Sonde in der Tabelle **Benutzerdefinierte Sonden** **Verbunden**. Zeigt er weiterhin **Getrennt**, steht der Grund im Log der Sonde: siehe [Eine getrennte Sonde untersuchen](#eine-getrennte-sonde-untersuchen).

### Einen Monitor von der Sonde prüfen lassen

Eine Sonde prüft nur die Monitore, denen sie hinzugefügt ist. Ein neuer Monitor wählt seine Sonden im Schritt **Sonden & Intervall** von **Monitor erstellen**. Bei einem bestehenden Monitor öffnen Sie ihn und gehen zu **Konfiguration → Sonden & Intervall**. Die Seite hat drei Karten:

- **Überwachungsintervall**: wie oft jede Sonde des Monitors ihn prüft. Wählen Sie ein Intervall, und es wird sofort gespeichert. Synthetische, Custom-Code- und SSL-Zertifikat-Monitore werden alle 5 Minuten oder seltener angeboten; einer, der schon auf einem kürzeren Intervall oder einem per API gesetzten Zeitplan läuft, behält ihn und zeigt ihn in der Liste.
- **Sonden**: Klicken Sie auf **Sonde hinzufügen** und wählen Sie Ihre benutzerdefinierte Sonde. Damit eine Sonde diesen Monitor nicht mehr prüft, schalten Sie sie mit **Bearbeiten** im Menü der Zeile aus oder löschen die Zeile.
- **Sondenübereinstimmung**: wie viele Sonden des Monitors dasselbe Ergebnis sehen müssen, bevor sich sein Status ändert, eingetragen in den Satz „Status dieses Monitors ändern, wenn ... Sonden übereinstimmen“. Lassen Sie das Feld leer für alle. Nur eingeschaltete und verbundene Sonden zählen, daher bedeutet eine größere Zahl ebenfalls alle. Die Zahl wird gespeichert, wenn Sie das Feld verlassen oder **Enter** drücken.

Monitore, die Sonden nicht prüfen (Manuell, Eingehende Anfrage, Eingehende E-Mail, Server, Netzwerkgerät und die Telemetrie-Monitore), haben keine Seite Sonden & Intervall.
:::

> [!TIP]
> Eine Sonde, die private Adressen wie `http://10.0.0.5/health` prüfen soll, braucht `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Sonden lehnen private Adressen ab, bis Sie sie erlauben: siehe [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access). Wenn Sie keine passive Syslog- oder Flow-Erfassung auf Host-Ports benötigen, setzen Sie `PROBE_SYSLOG_RECEIVER_ENABLED=false` und `PROBE_NETFLOW_RECEIVER_ENABLED=false` (oder nutzen Sie das `/install/probe`-Skript Ihres Servers, das sie standardmäßig deaktiviert).

## Eine Sonde aktualisieren

Eine Sonde betreibt das Release des Images, aus dem sie gestartet wurde. Um sie zu aktualisieren, starten Sie sie mit derselben Sonden-ID und demselben Schlüssel erneut aus dem Image des Releases, das OneUptime betreibt, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. Das Image `oneuptime/probe:release` ist immer das neueste Release, das neuer sein kann als ein selbst gehostetes OneUptime.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Führen Sie dann den Befehl aus [Die Sonde starten](#die-sonde-starten) erneut aus.
@tab Docker Compose

Setzen Sie das `image` der Sonde in `docker-compose.yml` auf `oneuptime/probe:{{PROBE_IMAGE_TAG}}` und führen Sie dann aus:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Tragen Sie dasselbe Image in `oneuptime-probe.yaml` ein, damit es beim erneuten Anwenden der Datei erhalten bleibt.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` liegt im Ordner der Sonde, `./oneuptime-probe`, sofern Sie nicht `ONEUPTIME_PROBE_DIR` setzen. Es fragt OneUptime, welches Release es betreibt, startet die Sonde aus dem Image dieses Releases und schreibt das Release in die `.env` der Sonde. Ist OneUptime nicht erreichbar, ändert es nichts und sagt das. Für eine Sonde, die installiert wurde, bevor das Installationsskript `update.sh` schrieb, führen Sie `install.sh` erneut mit derselben ID und demselben Schlüssel aus.

Damit die Sonde auf dem Release von OneUptime bleibt, ohne dass jemand `update.sh` ausführt, setzen Sie `ONEUPTIME_PROBE_DAILY_UPDATE=true`, wenn Sie `install.sh` ausführen: Es trägt `update.sh` in die Crontab des Benutzers ein, der es ausführt, einmal am Tag.
:::

Die Seite der Sonde zeigt unter **Sondenstatus** die Version, mit der sie läuft. Eine Sonde, die älter als 17.1.0 ist, kann die Codes eines [Einmalcode-Geheimnisses](/docs/monitor/monitor-secrets#mit-einem-einmalcode-anmelden) nicht erzeugen: Ihre Seite sagt das, und ebenso das Formular eines Monitors, den sie prüft. Dasselbe gilt für eine Sonde, die zu alt ist, um den Request-Body eines API-Monitors zu senden, der ein JSON-Array, ein einzelner Wert oder Text ist.

Eine Sonde auf einem neueren Release als OneUptime, etwa eine, die aus `oneuptime/probe:release` gestartet wurde, bevor ein selbst gehostetes OneUptime darauf aktualisiert wurde, meldet das ebenfalls auf ihrer Seite, mit dem Image des Releases von OneUptime, aus dem sie zu starten ist.

Fällt eine Sonde eine Hauptversion oder mehr hinter OneUptime zurück, werden ihre Eigentümer einmal benachrichtigt, mit dem, was ihr fehlt, und einem Link zu diesem Abschnitt; eine Sonde ohne Eigentümer benachrichtigt die Projektinhaber. Sie werden erst wieder benachrichtigt, wenn sie hinter eine spätere Hauptversion zurückfällt oder nach einer Aktualisierung erneut zurückfällt. Jede Person wählt mit **Sonde eine Hauptversion zurück** unter **Benutzereinstellungen → Benachrichtigungseinstellungen**, wie sie davon erfährt: anfangs per E-Mail. Eine Sonde, die nur um Nebenversionen zurückliegt, zeigt das auf ihrer Seite an, und niemand wird benachrichtigt.

## Was eine Sonde bei ihrer Meldung sendet

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| Feld | Gesendet | Was OneUptime damit macht |
| --- | --- | --- |
| `probeVersion` | Mit jeder Anfrage | Speichert die Version, die die Sonde ausführt. Ihre Seite und **Benutzerdefinierte Sonden** zeigen an, wenn sie älter als OneUptime ist, und ihre Eigentümer werden einmal benachrichtigt, wenn sie eine Hauptversion zurückfällt. |
| `probeCapabilities` | Mit jeder Anfrage | Gibt der Sonde nur die Arbeit, die sie erledigen kann. Eine Prüfung, die eine neuere Sonde braucht, schlägt fehl, mit einem Satz, der sagt, dass die Sonde zu aktualisieren ist. |
| `probeInterfaceAddresses` | Einmal pro Minute | Speichert die Adressen der Netzwerkschnittstellen der Sonde und die, die ihr `PROBE_HOST_IP_ADDRESSES` mitteilt. [Sicherheitsereignisse](/docs/telemetry/security-events) erkennt daran die eigenen Abfragen, Erkennungsscans und Monitorprüfungen der Sonde in Ihren Netzwerkflüssen, und die Sperrliste sperrt sie nie. Loopback-, Link-Local- und Multicast-Adressen werden weggelassen. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime speichert außerdem die Adresse, von der aus sich die Sonde meldet, so wie OneUptime sie sieht: die NAT Ihres Netzwerks, wenn es eine hat. Die Seite der Sonde zeigt beide unter **Sondenstatus** als **Meldeadresse** und **Schnittstellenadressen**, für alle, die die Sonde lesen dürfen, und keine von beiden für eine Sonde, die sich noch nicht gemeldet hat.

Was eine Sonde über ihre eigenen Adressen sagt, ist ihr Wort, und wer ihren Schlüssel hat, könnte jede Adresse angeben. Deshalb stellt Sicherheitsereignisse Datenverkehr nie allein wegen seiner Adresse zurück: Jeder erreichte Host und Port muss auch einer sein, den die Sonde erreichen soll, und alles darüber hinaus wird gemeldet, unter Nennung der Sonde.

## Über einen Proxy verbinden

Wenn die Sonde OneUptime oder die geprüften Sites nur über einen Proxy erreicht, geben Sie ihr die Adresse des Proxys:

| Variable | Was sie bewirkt |
| --- | --- |
| `HTTPS_PROXY_URL` | Der Proxy für HTTPS-Adressen, darunter OneUptime selbst und die meisten Sites. |
| `HTTP_PROXY_URL` | Der Proxy für reine HTTP-Adressen. |
| `NO_PROXY` | Hosts, die die Sonde direkt erreicht, durch Kommas getrennt. |

Schreiben Sie die Adresse eines Proxys als `http://proxy.example.com:8080`, oder als `http://username:password@proxy.example.com:8080`, wenn er Benutzername und Passwort verlangt. Die meisten Proxys bedienen beide Arten von Adressen, setzen Sie also beide Variablen auf dieselbe URL.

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

Was über den Proxy läuft:

- **Die eigenen Anfragen der Sonde an OneUptime.**
- **Die HTTP-Prüfungen von Monitoren**: Website-, API-, External-Status-Page-, Custom-Code-, SSL-Zertifikat-, synthetische und Domain-Monitore. SSL-Zertifikat- und synthetische Monitore nutzen `HTTPS_PROXY_URL`, oder `HTTP_PROXY_URL`, wenn nur diese gesetzt ist.
- **Nicht die übrigen Prüfungen.** Ping, Port, DNS, SNMP und die anderen Prüfungen, die kein HTTP sind, verbinden sich direkt.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

## IPv6-Ziele überwachen

Eine Sonde kann ein IPv6-Ziel nur überwachen, wenn ihr eigenes Netzwerk IPv6 hat:

- **Docker mit `--network host` oder Compose mit `network_mode: host`** (die Setups oben): Die Sonde teilt sich das Netzwerk des Hosts und hat also genau dann IPv6, wenn der Host es hat.
- **Ein Docker-Bridge-Netzwerk** (was Sie ohne Host-Networking bekommen): kein IPv6, es sei denn, IPv6 ist für dieses Netzwerk eingeschaltet (siehe unten).
- **Kubernetes**: Pods haben IPv6 nur in einem Dual-Stack- oder reinen IPv6-Cluster.

Zum Prüfen pingen Sie aus der Sonde heraus eine öffentliche IPv6-Adresse an:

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

`1 received` bedeutet, dass die Sonde IPv6-Ziele erreichen kann. Hat die Sonde kein nutzbares IPv6, schlägt `ping` sofort fehl, und die Fehlermeldung sagt warum:

| Fehler | Was er bedeutet |
| --- | --- |
| `Network is unreachable` | Das Netzwerk der Sonde hat keine IPv6-Route: ein Docker-Bridge-Netzwerk ohne IPv6, ein reiner IPv4-Kubernetes-Cluster oder ein Host ohne IPv6-Konnektivität. |
| `Cannot assign requested address` | IPv6 ist im Netzwerk-Namespace der Sonde ausgeschaltet. Prüfen Sie `net.ipv6.conf.all.disable_ipv6` und `net.ipv6.conf.lo.disable_ipv6`: `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` gibt in der Sonde `1` aus, wenn es aus ist. Mit Host-Networking sind das die Einstellungen des Hosts. |
| `Address family not supported by protocol` | Der Kernel wurde mit `ipv6.disable=1` gestartet, die Maschine hat also überhaupt kein IPv6. Entfernen Sie es aus der Kernel-Befehlszeile und starten Sie neu, oder betreiben Sie die Sonde auf einer anderen Maschine. |

In jedem dieser Fälle wurde nichts an das Ziel gesendet, daher kann die Sonde nicht sagen, ob es erreichbar ist. Die Prüfung schlägt trotzdem fehl, aber der Fehlergrund eines Ping-Monitors nennt die Sonde, statt zu behaupten, das Ziel habe nicht geantwortet:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

Der mit dem Fehler erfasste Netzwerkpfad sagt `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Reparieren Sie das Netzwerk der Sonde oder verschieben Sie den Monitor auf eine Sonde mit IPv6.

### IPv6 ohne Host-Networking

Wenn Sie kein Host-Networking verwenden können, hängen Sie die Sonde an ein Docker-Netzwerk mit eingeschaltetem IPv6. Der Host selbst braucht weiterhin IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 und neuer wählt ein IPv6-Subnetz für das Netzwerk und maskiert das ausgehende IPv6 der Sonde hinter der Adresse des Hosts. Ältere Versionen brauchen ein ausdrückliches IPv6-Subnetz (zum Beispiel `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) sowie `"ip6tables": true` mit `"experimental": true` in `/etc/docker/daemon.json`. Mit Docker Compose entfernen Sie `network_mode: host` und setzen `enable_ipv6: true` im Netzwerk der Sonde.

## NetBIOS-Namensabfragen in Discovery-Scans

Ein [Netzwerk-Discovery-Scan](/docs/monitor/network-device-monitor) mit eingeschaltetem **Windows-Namen nachschlagen (NetBIOS)** sendet NetBIOS-Namensabfragen (NBSTAT) von der Sonde an jeden Host ohne SNMP-Systemnamen. Für Scans, die das nutzen, lassen Sie diesen Verkehr zu:

- **Welche Hosts abgefragt werden:** gefundene Hosts, die weder einen SNMP-Systemnamen noch einen Reverse-DNS-Namen (PTR) haben, und nur unter privaten Adressen (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) oder Carrier-Grade-NAT-Adressen (`100.64.0.0/10`). Öffentliche Adressen werden nie abgefragt, und ein Host, dessen Reverse-DNS-Abfrage von der Sonde aus einen Namen lieferte, bekommt nie eine Abfrage. Ein Host, dessen Abfrage fehlschlug, in eine Zeitüberschreitung lief oder übersprungen wurde, als das Zeitbudget der Abfragen aufgebraucht war, kann trotzdem abgefragt werden, selbst wenn er einen PTR-Eintrag hat.
- **Ausgehend:** UDP von einem flüchtigen (zufälligen, hohen) Quellport der Sonde an UDP-Port 137 dieser Hosts. Die Proxy-Einstellungen oben gelten dafür nicht.
- **Eingehend:** die Antworten, von UDP-Port 137 jedes Hosts zurück an diesen flüchtigen Port. Eine zustandsbehaftete Firewall lässt sie automatisch zu. Ohne sie werden die Hosts weiter nach ihrer IP-Adresse benannt.

Die Abfrage braucht keine zusätzliche Container-Capability und funktioniert aus dem Pod-Netzwerk von Kubernetes. Sie fragt höchstens 2.000 Hosts pro Scan ab (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` erhöht das auf 4.000), schickt jedem Host ohne Antwort eine weitere Abfrage, taktet die Abfragen auf etwa 100 pro Sekunde und hört an einem Zeitlimit auf, das nach dieser Arbeit bemessen ist – etwa 54 Sekunden für eine volle Abfrage von 2.000 Hosts, und nie mehr als zwei Minuten. Globale Sonden senden nie NetBIOS-Abfragen, egal was der Scan sagt; führen Sie Scans, die NetBIOS-Namen brauchen, also von einer benutzerdefinierten Sonde aus. Die Option ist bei neuen Scans eingeschaltet. NBSTAT-Abfragen an viele Hosts können Regeln der Angriffserkennung auslösen; schalten Sie sie bei Scans von Netzwerken, in denen das wichtig ist, aus, oder informieren Sie vorher Ihr Sicherheitsteam.

## Umgebungsvariablen

Die Sonde liest ihre Einstellungen beim Start aus ihrer Umgebung: Ändern Sie eine, dann starten Sie die Sonde neu. Eine Zahl, die die Sonde nicht lesen kann, oder eine außerhalb des Bereichs, den eine Variable zulässt, wird ignoriert, und der Standardwert gilt; die Grenzen für Paketmitschnitte werden stattdessen in ihren Bereich gezogen.

### Pflicht

| Variable | Was sie ist |
| --- | --- |
| `PROBE_KEY` | Der Schlüssel der Sonde, aus **ID und Schlüssel anzeigen**. Ohne ihn hält die Sonde beim Start an. |
| `PROBE_ID` | Die ID der Sonde, aus **ID und Schlüssel anzeigen**. Ohne sie hält die Sonde beim Start an. |
| `ONEUPTIME_URL` | Wo OneUptime ist: `https://oneuptime.com` oder die URL Ihrer eigenen Installation. Ohne sie hält die Sonde beim Start an. |

### Monitore prüfen

| Variable | Standard | Was sie bewirkt |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Wie viele Stapel von Monitoren die Sonde gleichzeitig prüft. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Wie viele Monitore in einem Stapel sind. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Wiederholungen nach dem ersten Versuch einer fehlgeschlagenen Monitorprüfung, wenn ein Schritt keine eigene Anzahl setzt, also bis zu 4 Versuche. `0` schaltet Wiederholungen aus. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Frist für die Prüfung eines Monitors, nach der die Prüfung aufgegeben und im nächsten Zyklus wiederholt wird. Der Standard wächst, wenn das Zeitlimit für synthetische Skripte erhöht wird, damit ein Skript nie abgeschnitten wird. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Zeitlimit für Skripte synthetischer Monitore, in Millisekunden. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Auf `true` setzen, damit Chromium in synthetischen Monitoren in seiner eigenen Sandbox läuft. Schalten Sie es nur ein, wenn der Container der Sonde mit einem seccomp-Profil läuft, das die Sandbox erlaubt, etwa dem von Playwright: ohne ein solches kann Chromium nicht starten. Solange es aus ist, schreibt die Sonde beim Start eine Warnung ins Log. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Maximale Anzahl synthetischer Monitor-Ausführungen, die auf dieser Sonde auf einen freien Browser-Platz warten, bevor sie keine weiteren mehr abruft, mindestens 1. Standardmäßig das Vierfache der synthetischen Parallelität der Sonde (mindestens 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Zeitlimit für Skripte von Custom-Code-Monitoren, in Millisekunden. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Auf `true` setzen, damit Website-, API-, External-Status-Page- und Custom-Code-Monitore auf dieser Sonde private Adressen erreichen dürfen. Siehe [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | SSL-Certificate-, Website- und API-Monitore auf dieser Sonde fragen die ausstellende Stelle eines Zertifikats, ob sie das Zertifikat widerrufen hat, so wie Browser es tun. Auf `false` setzen, um nicht mehr zu fragen, etwa auf einer Sonde ohne Internetzugang. Eine ausstellende Stelle, die die Sonde nicht erreicht, gilt nie als Widerruf: Die Sonde wartet einige Sekunden auf jeden Responder, den sie nicht erreicht, etwa einmal alle 5 Minuten. Siehe [SSL-Zertifikat-Überwachung](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Arbeitsspeicher in Megabyte, in dem diese Sonde Zertifikatssperrlisten (CRLs) aufbewahrt, mindestens 1. Jede CRL wird bis zur nächsten Aktualisierung ihrer ausstellenden Stelle aufbewahrt, höchstens eine Stunde, und danach nur dann erneut heruntergeladen, wenn sie sich geändert hat. Passen die CRLs, die Ihre Monitore verwenden, nicht hinein, lädt die Sonde einige davon herunter, bevor sie fällig sind, und schreibt höchstens einmal pro Stunde eine Warnung ins Log. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Wie viele Netzwerkgeräte die Sonde gleichzeitig abfragt. Erhöhen Sie den Wert für eine Sonde, die viele Geräte abfragt. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Maximale Anzahl gleichzeitiger Traceroutes, die die Sonde nach fehlgeschlagenen Netzwerkmonitor-Prüfungen ausführt, von 1 bis 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

Die Grenzen, in denen ein synthetischer Monitor läuft (wie viele gleichzeitig laufen, ihr Speicher und ihr Plattenplatz), stehen auf der Seite [Synthetische Überwachung](/docs/monitor/synthetic-monitor).

### Verbindung zu OneUptime

| Variable | Standard | Was sie bewirkt |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | keiner | Die Proxy-Einstellungen: siehe [Über einen Proxy verbinden](#über-einen-proxy-verbinden). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Frist für jede Anfrage, die die Sonde an OneUptime sendet. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Für Anfragen an OneUptime, die länger dauern, eine Warnung protokollieren. |
| `PROBE_HOST_IP_ADDRESSES` | keiner | Die IP-Adressen des Hosts, durch Kommas getrennt, für eine Sonde ohne Host-Netzwerk: bei jeder Meldung neben den eigenen Adressen der Sonde aufgelistet. Siehe [Die Sonde starten](#die-sonde-starten). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Maximale Anzahl an Prüfergebnissen, die die Sonde in einer Batch-Anfrage an OneUptime bündelt, von 1 bis 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Maximale Wartezeit in Millisekunden, bevor die Sonde einen Teil-Batch sendet, von 0 bis 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Maximale Anzahl ungesendeter Prüfergebnisse im Speicher der Sonde bei hoher Last, von 1 bis 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Maximale Anzahl an Netzwerkgeräte-Abfrageergebnissen, die die Sonde in einer Batch-Anfrage an OneUptime bündelt, von 1 bis 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Maximale Wartezeit in Millisekunden, bevor die Sonde einen Teil-Batch von Netzwerkgeräte-Abfrageergebnissen sendet, von 0 bis 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Maximale Anzahl ungesendeter Netzwerkgeräte-Abfrageergebnisse im Speicher der Sonde bei hoher Last, von 1 bis 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#was-eine-sonde-bei-ihrer-meldung-sendet). |

### Netzwerk-Discovery

| Variable | Standard | Was sie bewirkt |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 Minuten) | Frist für einen Netzwerk-Discovery-Durchlauf, nach der er aufgegeben und der Scan als fehlgeschlagen gemeldet wird. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | Wie oft ein laufender Discovery-Durchlauf die bisher gefundenen Hosts hochlädt, damit ein langer Scan Fortschritt zeigt und seine Geräte vor dem Ende importiert werden können. Minimum `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Feste Anzahl von Adressen, die ein Discovery-Durchlauf gleichzeitig abtastet. Ungesetzt (oder `0`) lassen, damit sie nach dem Ziel des Scans bemessen wird – genau das wollen Sie, es sei denn, der Container der Sonde ist ungewöhnlich klein oder ungewöhnlich groß. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Zeitlimit in Millisekunden für das Nachschlagen von Reverse-DNS-Namen (PTR) der Hosts, die ein Durchlauf gefunden hat. Siehe unten. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Wie viele Hosts die NetBIOS-Abfrage eines Scans fragen darf. Siehe unten. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Höchstzahl unabhängiger Discovery-Scans, die gleichzeitig auf dieser Sonde laufen, von 1 bis 16. Siehe unten. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: Ungesetzt (oder `0`) wird das Limit nach der Anzahl der Hosts bemessen: 60 Sekunden für bis zu etwa 860 Hosts, wachsend bis höchstens 10 Minuten. Sie können es von 1000 bis 1200000 setzen. Hosts, die die Abfragen nicht rechtzeitig erreichen, bekommen keinen Reverse-DNS-Namen (sie werden nach IP-Adresse aufgeführt, sofern SNMP oder NetBIOS sie nicht benennt), und die Statusmeldung des Scans sagt, wie viele fehlen. Eine Abfrage, die in eine Zeitüberschreitung läuft oder fehlschlägt, wird einmal wiederholt, solange das Limit reicht, wobei jeder Nameserver der Sonde der Reihe nach gefragt wird. Erhöhen Sie es für ein großes Netzwerk hinter einem langsamen DNS-Server.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: Bei Scans mit eingeschalteten NetBIOS-Namen fragt die Abfrage jeden Host ohne SNMP-Systemnamen, Hosts ohne Reverse-DNS-Namen zuerst. Ungesetzt (oder `0`) bleibt es bei der eingebauten Obergrenze von 2.000; Sie können es von 1 bis 4000 setzen. Hosts über der Grenze werden nicht gefragt, und die Statusmeldung des Scans sagt, wie viele. Ein höherer Wert verlängert auch die Abfrage (ihr Zeitlimit wird daraus bemessen: etwa 104 Sekunden bei 4.000 Hosts) und bringt mehr NBSTAT-Datagramme ins Netzwerk, auf die Regeln der Angriffserkennung achten.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: Die Sonde prüft jede Minute auf einen weiteren ausstehenden Scan, solange Kapazität frei ist, sodass ein langer Scan nicht alle anderen blockiert. Sind alle Plätze belegt, bleiben weitere Scans ausstehend, bis ein Platz frei wird. Jeder Scan hat seine eigene Host-Parallelität, daher wächst der Ressourcenbedarf mit beiden Einstellungen; senken Sie für kleine Container eine der beiden Grenzen. Setzen Sie den Wert auf 1, um Scans nacheinander auszuführen.

Aktualisieren Sie den OneUptime-Server, bevor Sie benutzerdefinierte Sonden für parallele Discovery aktualisieren. Der Server muss Scans ausschließen können, die die Sonde noch ausführt, damit das Bearbeiten eines laufenden Scans seine neue Konfiguration sicher einreiht. Verbinden Sie eine aktualisierte Sonde mit einem älteren Server, setzen Sie `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1`, bis der Server aktualisiert ist.

### Paketmitschnitt

| Variable | Standard | Was sie bewirkt |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | aus | Auf `true` setzen, damit Personen mit der Berechtigung Paketmitschnitte auf dieser Sonde aus dem Dashboard starten können. Mitschnitte brauchen außerdem Host-Networking und die Capability `NET_RAW`. Siehe [Paketmitschnitt](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | Der längste Paketmitschnitt, den diese Sonde ausführt, von 5 bis 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | Die größte Mitschnittdatei, die diese Sonde erstellt, von 1 bis 25. |

### Worauf die Sonde lauscht

Eine Sonde baut nur ausgehende Verbindungen auf, es sei denn, Sie schalten einen Listener ein oder behalten einen, der standardmäßig an ist:

| Listener | Einstellung | Standard | Mehr dazu |
| --- | --- | --- | --- |
| Eingehende Anfragen und Heartbeats | `PROBE_INGRESS_PORT` | Aus | [Eingehende-Anfrage-Ingress](/docs/probe/incoming-request-ingress) |
| SNMP-Traps | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | An, UDP 162 | [Netzwerkgeräte-Überwachung](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | An, UDP und TCP 5140 | [Netzwerkereignisse](/docs/monitor/network-events) |
| NetFlow, IPFIX und sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | An, UDP 2055, 4739 und 6343 | [Netzwerkverkehr](/docs/monitor/network-traffic) |
| Health-Checks | `PORT` | An, TCP 3874 | `/status/live` und `/status/ready` |

In einem Container ist ein Port von anderen Maschinen aus nur mit Host-Networking erreichbar oder wenn Sie ihn veröffentlichen.

Der Syslog-Empfänger leitet höchstens `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` Nachrichten pro Minute weiter, standardmäßig `600`. Darüber hinaus leitet er weiterhin die Nachrichten weiter, die er als Netzwerkereignisse liest, noch einmal so viele, verwirft den Rest und schreibt ins Log, wie viele er verworfen hat.

`PROBE_NAME` und `PROBE_DESCRIPTION` werden nur von Sonden gelesen, die sich mit `REGISTER_PROBE_KEY` selbst registrieren, etwa die Sonden, die eine selbst gehostete Installation für jedes Projekt betreibt. Eine benutzerdefinierte Sonde übernimmt Name und Beschreibung aus dem Dashboard.

## Fehlerbehebung

### Eine getrennte Sonde untersuchen

Eine Sonde wird als `Disconnected` markiert, wenn ihre Anfragen an OneUptime nicht mehr gelingen. Das Log der Sonde sagt, wo jede fehlgeschlagene Anfrage hängen blieb, sodass Sie selten raten müssen.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Den beim Start ausgegebenen Umgebungsblock lesen

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### Den Fehlerbericht finden

Jede fehlgeschlagene Anfrage an OneUptime protokolliert einen Block mit `stalledAt` und `whatThisMeans`. `stalledAt` ist die Phase, über die die Anfrage nie hinauskam:

| `stalledAt` | Was es bedeutet |
| --- | --- |
| `SocketAssignment` | Nichts hat die Maschine verlassen. Der Socket-Pool war ausgelastet, oder ein eingerichteter Proxy hat seinen CONNECT-Tunnel nie aufgebaut. |
| `TcpConnect` | Die Maschine hat SYN gesendet und nichts zurückbekommen – eine Firewall oder ein Sicherheitsgerät verwirft Pakete, oder der Host ist nicht erreichbar. |
| `TlsHandshake` | TCP ist verbunden, TLS wurde nie fertig. Meist eine Middlebox, die TLS inspiziert. |
| `RequestSend` | Verbunden, aber die Anfrage wurde nie vollständig geschrieben – die Gegenseite hat aufgehört zu lesen. |
| `WaitingForServerResponse` | Die Anfrage wurde zugestellt, und der Server hat nichts zurückgeschickt. **Das Netzwerk der Sonde ist in Ordnung** – prüfen Sie den OneUptime-Server, seinen Load Balancer und seinen Reverse Proxy. |
| `ResponseBody` | Der Server hat zu antworten begonnen und ist mittendrin stehen geblieben. |
| `Unknown` | Die Sonde konnte nicht feststellen, wo die Anfrage stehen geblieben ist. Als Nächstes lesen Sie den Konnektivitäts-Selbsttest unten. |

Derselbe Block meldet auch `deadlineOverrunInMs`. Hat eine Frist von 45000ms deutlich länger als 45000ms Echtzeit gedauert, war der Prozess der Sonde selbst blockiert – prüfen Sie `probeProcess.eventLoopMaxDriftInMs` im Block, bevor Sie das Netzwerk untersuchen.

#### Den Konnektivitäts-Selbsttest lesen

Nach drei Fehlschlägen in Folge testet die Sonde denselben Server Schicht für Schicht – DNS, dann TCP, dann TLS, dann einen echten HTTP-Roundtrip – und protokolliert jede Stufe mit ihrer Dauer. Die erste Stufe, die fehlschlägt, ist Ihre Antwort. Ist ein Proxy eingerichtet, testet die Sonde die Strecke zum Proxy, denn das ist die einzige Verbindung, die sie tatsächlich aufbaut. Der Test läuft höchstens einmal alle fünf Minuten.

#### Langsame Anfragen bemerken, bevor sie scheitern

Anfragen, die gelingen, aber länger als `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` dauern, werden mit ihrer Dauer protokolliert. Eine Sonde, die anfängt, Anfragen von 20 Sekunden zu protokollieren, ist auf dem Weg, die Frist von 45 Sekunden zu überschreiten.
:::

Auch auf der Serverseite von OneUptime wird eine Sondenanfrage protokolliert, die langsam beantwortet wird – oder die die Sonde aufgegeben hat, bevor eine Antwort gesendet wurde –, mit der ID der Sonde. Beide Logs zusammen zeigen, auf welcher Seite der Verbindung der Fehler liegt.

### Eine Sonde ist im Rückstand

Eine Sonde ist **Im Rückstand**, wenn ihre Monitore mehr als eine Minute über ihre Prüfzeit hinaus warten und deshalb seltener geprüft werden als eingestellt. Ihr **Status** in der Tabelle **Benutzerdefinierte Sonden** zeigt dann, wie weit sie im Rückstand ist, etwa 15 Minuten: so lange hat ihr am längsten wartender Monitor über seine Prüfzeit hinaus gewartet. Ihre Seite nennt unter **Monitorprüfungen** dasselbe, dazu seit wann. Für die Sonden, die ein selbst gehostetes OneUptime selbst betreibt, steht es auch unter OneUptime-Zustand im Admin-Dashboard, mit der Angabe, wie weit und seit wann. Dasselbe gilt für die Netzwerkgeräte, die sie abfragt: Wenn sie mehr als eine Minute über ihre Abfragezeit hinaus warten, zeigt ihr **Status** ebenfalls **Im Rückstand**, und ihre Seite zeigt **Netzwerkgeräte-Abfragen** mit der Angabe, wie weit und seit wann. Ein Gerät, das auf seine Reihe wartet, behält dann den Status seiner Monitore, statt offline zu gehen, und die Eigentümer der Sonde werden einmal benachrichtigt: siehe [Netzwerkgeräte-Überwachung](/docs/monitor/network-device-monitor#ein-gerät-nach-dem-anderen). Master-Administratoren werden benachrichtigt, wenn eine globale Sonde in Rückstand gerät, und ein [Sondenstatus-Monitor](/docs/monitor/probe-status-monitor) kann eine Warnung auslösen, wenn eine Ihrer Sonden in Rückstand gerät.

Eine Sonde kann auch in Rückstand geraten, weil OneUptime ihr ihre Arbeit nicht übergibt: Die App-Replikate von OneUptime lehnen die meisten Arbeitsanfragen der Sonden als ausgelastet ab, und alle Sonden geraten zugleich in Rückstand. Ihre Seite sagt das dann, dazu seit wann, statt was an der Sonde zu ändern ist. An der Sonde muss nichts geändert werden, und sie holt auf, sobald OneUptime die Arbeit wieder verteilt. Bei einem selbst gehosteten OneUptime nennt OneUptime-Zustand im Admin-Dashboard diese App-Replikate und sagt, was zu tun ist, zuerst, sie neu zu starten. Master-Administratoren werden über ihre [Ausfallbenachrichtigungen](/docs/emails/email-providers#erfahren-wenn-e-mail-oder-die-sonden-ausfallen) benachrichtigt, und jedes dieser Replikate schreibt eine Zeile `Probe alarm:` in sein Log.

Eine Sonde prüft bis zu `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` Monitore gleichzeitig, mit ihren Standardwerten 10, und fragt nach weiteren, sobald sie Platz hat. Sie fragt jede Minute zum selben Zeitpunkt nach ihren Monitoren, und wenn das Abarbeiten des Fälligen bis in die nächste Minute reicht, fragt sie von da an früher in der Minute, sodass ihre Monitore weiterhin jede Minute geprüft werden. Sie gerät in Rückstand, wenn mehr Monitore fällig sind, als sie prüfen kann, etwa wenn viele ihrer Prüfungen bis zum Timeout laufen. So holt sie auf:

- Aktualisieren Sie die Sonde. Eine ältere Sonde fragt nur einmal pro Minute nach ihren Monitoren und prüft daher höchstens `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` Monitore pro Minute.
- Lassen Sie sie mehr Monitore gleichzeitig prüfen: Erhöhen Sie `PROBE_MONITORING_WORKERS` und starten Sie die Sonde neu. Für die Sonden, die ein selbst gehostetes OneUptime betreibt, ist das `GLOBAL_PROBE_1_MONITORING_WORKERS` in `config.env` mit Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` für die Sonde mit dem Namen aus `GLOBAL_PROBE_2_NAME`) oder `monitoringWorkers` der Sonde in den Werten des Helm-Charts.
- Geben Sie ihr mehr CPU und Arbeitsspeicher, oder betreiben Sie eine weitere Kopie mit derselben `PROBE_ID` und demselben `PROBE_KEY`: Die Kopien teilen sich ihre Monitore.

Eine Sonde fragt bis zu `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` Netzwerkgeräte gleichzeitig ab, mit ihren Standardwerten 25, und fragt nach weiteren, sobald sie Platz hat. Sie gerät mit ihnen in Rückstand, wenn mehr Geräte fällig sind, als sie abfragen kann, etwa wenn viele davon nicht antworten und ihre Abfragen bis zum Timeout laufen. So holt sie auf:

- Aktualisieren Sie die Sonde. Eine ältere Sonde fragt nur einmal pro Minute nach ihren Geräten und fragt daher höchstens `NETWORK_DEVICE_POLL_FETCH_LIMIT` Geräte pro Minute ab, standardmäßig 250.
- Lassen Sie sie mehr Geräte gleichzeitig abfragen: Erhöhen Sie `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` und starten Sie die Sonde neu. Für die Sonden, die ein selbst gehostetes OneUptime betreibt, ist das `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` in `config.env` mit Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` für die Sonde mit dem Namen aus `GLOBAL_PROBE_2_NAME`) oder `networkDevicePollConcurrency` der Sonde in den Werten des Helm-Charts.
- Geben Sie ihr mehr CPU und Arbeitsspeicher, oder betreiben Sie eine weitere Kopie mit derselben `PROBE_ID` und demselben `PROBE_KEY`: Die Kopien teilen sich ihre Geräte.
- Verschieben Sie einige ihrer Geräte auf eine andere Sonde.

Solange sie mit ihren Geräten in Rückstand ist, sagt ihre Seite, wie viele sie pro Minute abfragt, wie viele sie abfragen müsste, um jedes so oft wie eingestellt abzufragen, und worauf `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` auf wie vielen Kopien zu setzen ist, damit sie Schritt hält. Die Benachrichtigung an ihre Besitzer sagt dasselbe. Für die Sonden, die ein selbst gehostetes OneUptime selbst betreibt, steht unter OneUptime-Zustand im Admin-Dashboard, was einzustellen ist.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Andere Probleme

:::details Die Sonde hält gleich nach dem Start an
Ihr Log nennt, was fehlt: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` oder `PROBE_ID is not set`. Sind alle drei gesetzt, passen ID und Schlüssel aber zu keiner Sonde, lehnt OneUptime sie ab, und die Sonde hält sofort an, mit der Antwort von OneUptime in ihrem Log: `No probe has this ID and key`. Kopieren Sie ID und Schlüssel erneut mit **ID und Schlüssel anzeigen**.

Gehört die ID zu einer Sonde, der Schlüssel aber nicht zu ihr, sagt das auch die Seite der Sonde, unter ihrem Verbindungsstatus: wann die Sonde zuletzt abgelehnt wurde und von welcher Adresse aus, 24 Stunden lang.
:::

:::details Die Sonde wurde gestartet, während OneUptime nicht erreichbar war
Sie versucht es weiter und verbindet sich, sobald OneUptime antwortet: 30 Sekunden nach dem ersten Fehlschlag, danach jeweils doppelt so lange, bis zu alle 5 Minuten. Jeder Fehlschlag wird mit dem, was schiefging, und dem Zeitpunkt des nächsten Versuchs protokolliert, beginnend mit `Failed to register probe`. Bis sie verbunden ist, antwortet `/status/ready`, dass sie noch nicht registriert ist.
:::

:::details Die Sonde steht nach einem Neustart ihres Hosts auf Getrennt
Sie wurde ohne Neustartrichtlinie gestartet und blieb daher gestoppt. Starten Sie sie mit `docker start oneuptime-probe` und geben Sie ihr dann die Richtlinie mit `docker update --restart unless-stopped oneuptime-probe`, damit sie nach dem nächsten Neustart von selbst startet.
:::

:::details Die Sonde lief, bis jemand ihren Schlüssel zurückgesetzt hat
**Sonden-Schlüssel zurücksetzen** auf der Seite der Sonde erzeugt einen neuen Schlüssel, und der alte funktioniert sofort nicht mehr. Kopieren Sie den neuen Schlüssel mit **ID und Schlüssel anzeigen**, setzen Sie ihn als `PROBE_KEY` und starten Sie die Sonde neu.

Bis dahin sagt das die Seite der Sonde unter ihrem Verbindungsstatus: wann die Sonde zuletzt abgelehnt wurde, von welcher Adresse aus, und dass der Schlüssel, den sie sendet, der ist, den sie vor dem Zurücksetzen hatte.
:::

:::details Eine selbst gehostete globale Sonde erscheint zweimal, und die alte bleibt Getrennt
Eine globale Sonde wird allein an ihrem Schlüssel erkannt. Mit einem neuen Schlüssel gestartet, registriert sie sich als neue globale Sonde mit demselben Namen, und jeder Monitor bleibt bei der alten, die **Getrennt** bleibt. Das passiert, wenn der Schlüssel neu erzeugt wird, etwa durch das Helm-Chart unter Argo CD oder mit `helm template` ohne `gitops: argocd`. Das Log des Servers nennt dann die neue Sonde und sagt, was zu tun ist. OneUptime verschiebt die Monitore nie von selbst: Jeder mit `REGISTER_PROBE_KEY` kann eine Sonde mit beliebigem Namen registrieren, ein Name beweist also nichts. Neuen Monitoren wird keine globale Sonde mehr zugewiesen, die seit mehr als einem Tag **Getrennt** ist.

Damit die Monitore wieder geprüft werden, tun Sie im Admin-Dashboard unter **Einstellungen > Globale Sonden** eines davon:

- Geben Sie der Sonde ihren alten Schlüssel zurück. Wählen Sie **ID und Schlüssel anzeigen** in der alten Zeile, setzen Sie diesen Schlüssel als `PROBE_KEY` der Sonde (den `key` der Sonde in den Werten des Helm-Charts oder `GLOBAL_PROBE_1_KEY` in `config.env`), starten Sie die Sonde neu und löschen Sie dann die neue Zeile.
- Oder wählen Sie **Monitore verschieben** in der alten Zeile und wählen Sie die neue Sonde. Jeder Monitor der alten Sonde, in jedem Projekt, wechselt in einem Schritt zu ihr. Ein Monitor, der schon auf beiden läuft, behält beide. Löschen Sie dann die alte Zeile.

Legen Sie den Schlüssel fest, damit er sich nicht wieder ändert: Setzen Sie beim Helm-Chart den `key` oder `existingSecret` der Sonde oder `gitops: argocd` (siehe die Einstellungen [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template) des Charts).
:::

:::details Ein Monitor meldet, dass er eine private Adresse nicht erreichen kann
Sonden lehnen private Adressen ab, bis Sie sie erlauben. Setzen Sie `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` auf der Sonde und starten Sie sie neu: siehe [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access).
:::

Wenn Sie weiterhin Probleme haben, erstellen Sie ein Issue auf [GitHub](https://github.com/oneuptime/oneuptime) oder [wenden Sie sich an den Support](https://oneuptime.com/support).

## Nächste Schritte

:::cards
- [Einen Monitor erstellen](/docs/monitor/create-monitor): Festlegen, was geprüft wird und welche Sonden es prüfen.
- [Eingehende-Anfrage-Ingress](/docs/probe/incoming-request-ingress): Dienste ohne Internetzugang Heartbeats über die Sonde senden lassen.
- [Paketmitschnitt](/docs/probe/packet-capture): Den Verkehr, den die Sonde sieht, aus dem Dashboard mitschneiden.
- [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access): Eine Sonde private Adressen prüfen lassen.
:::
