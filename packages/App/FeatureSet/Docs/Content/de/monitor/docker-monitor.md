# Docker-Überwachung

Ein Docker-Monitor überwacht die Container auf einem Docker-Host und meldet Ihnen, wenn ein Container heiß läuft, keinen Arbeitsspeicher mehr hat oder in einer Neustartschleife steckt. Er liest die Metriken, die der OneUptime-Docker-Agent vom Host sendet, es wird also nichts von außen geprüft: Installieren Sie den Agent und erstellen Sie den Monitor dann aus einer Vorlage oder Ihrer eigenen Abfrage.

:::cards
- [Den Monitor erstellen](#einen-docker-monitor-erstellen): Sechs Schritte im Dashboard.
- [Vorlagen](#fertige-warnungsvorlagen): Sieben fertige Warnungen, ein Vorfall pro Container.
- [Metriken](#erfasste-metriken): Was der Agent erfasst und was jede Metrik bedeutet.
- [Protokolle](#erfasste-protokolle): Container-Protokolle und der Log-Treiber, den sie brauchen.
:::

## So funktioniert es

Der OneUptime-Docker-Agent läuft als Container auf dem Host. Alle 30 Sekunden liest er die Container-Statistiken aus der Docker-Engine-API, liest die Protokolldateien der Container mit und sendet beides über OTLP an OneUptime. Die ersten Daten eines Hosts registrieren ihn in OneUptime.

Ein Docker-Monitor ist an einen Host gebunden. Jede Minute führt er seine Abfrage über die Container-Metriken dieses Hosts aus und vergleicht das Ergebnis mit seinen Kriterien.

```mermaid title="Vom Docker-Host zum Vorfall"
flowchart TB
    subgraph host["Ihr Docker-Host"]
        direction LR
        containers["Container"] --> agent["OneUptime-Docker-Agent"]
    end
    agent -->|"Metriken und Protokolle über OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"erste Daten"| registered["Docker-Host registriert"]
    oneuptime --> monitor["Docker-Monitor"]
    monitor -->|"jede Minute"| criteria{"Kriterien erfüllt?"}
    criteria -->|"ja"| incident["Vorfall oder Warnung"]
    criteria -->|"nein"| online["Monitor online"]
```

## Bevor Sie beginnen

- **Den Docker-Agent installieren** auf dem Host. Die [Anleitung zum Docker-Agent](/docs/telemetry/docker-host) behandelt Installation, Aktualisierung und Prüfung.
- **Prüfen Sie, ob der Host registriert ist.** Er erscheint unter **Produkte → Infrastruktur → Docker → Alle Hosts**, benannt nach dem `DOCKER_HOST_NAME` des Agents, sobald seine ersten Daten eintreffen.
- **Für Container-Protokolle** führen Sie die Container mit dem Docker-Log-Treiber `json-file` aus. Siehe [Anforderung an den Log-Treiber](#anforderung-an-den-log-treiber).

## Einen Docker-Monitor erstellen

:::steps
### Einen neuen Monitor beginnen

Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**.

### Docker-Container wählen

Klicken Sie unter **Monitortyp** auf **Weitere Monitortypen** und wählen Sie **Docker-Container** unter **Infrastruktur**, oder geben Sie `docker` in das Suchfeld ein. Geben Sie einen **Name** ein – er wird in den Titeln von Vorfällen und Warnungen verwendet – und klicken Sie auf **Weiter**.

### Den Host wählen

Wählen Sie unter **Docker-Monitor-Konfiguration** den Host aus **Docker-Host**. Jeder Host, der Daten gesendet hat, steht in der Liste. Nach der Auswahl zeigt eine Zeile unter dem Feld, ob Daten ankommen. **Docker-Host hinzufügen** öffnet Einrichtungsschritte mit Ihren bereits eingetragenen Schlüsseln, die auf die ersten Daten warten.

### Festlegen, was überwacht wird

Ein neuer Monitor beginnt mit **Host Stopped Reporting** unter **Worüber benachrichtigt wird**. So überwachen Sie etwas anderes:

- **Ändern** – wählen Sie eine andere [Vorlage](#fertige-warnungsvorlagen). Sie legt Metrik, Aggregation, Zeitbereich und Schwellenwerte fest und ersetzt die Kriterien weiter unten durch ihre eigenen. Den **Zeitbereich** können Sie weiterhin ändern.
- **Custom Metric** (unter **Weitere Felder**) – wählen Sie eine Metrik unter **Docker-Metrik** und legen Sie dann **Aggregation** und **Zeitbereich** fest. **Container-Name** und **Container-Image** grenzen sie auf bestimmte Container ein.
- **Erweitert** (unter **Weitere Felder**) – bauen Sie unter **Metriken auswählen** selbst Abfragen und Formeln. Verwenden Sie **Gruppieren nach** `resource.container.name`, um jeden Container einzeln zu beurteilen.

### Die Kriterien prüfen

Öffnen Sie unter **Kriterien** jedes Kriterium und prüfen Sie seine **Metrik**, **Aggregation**, **Bedingung** und seinen **Schwellenwert**. Eine Vorlage füllt diese aus. Mit **Custom Metric** oder **Erweitert** beginnt der Monitor mit den [Standardkriterien](#standardkriterien), die nur bemerken, wenn die Metrik keine Daten sendet; legen Sie daher Ihren eigenen Schwellenwert fest.

### Den Monitor erstellen

Klicken Sie auf **Monitor erstellen**. OneUptime öffnet die Seite des Monitors und wertet ihn jede Minute aus. Vorfälle und Warnungen, die er auslöst, stehen auch auf den Seiten **Vorfälle** und **Warnungen** des Hosts.
:::

> [!TIP]
> Um mehrere Vorlagen auf einmal einzurichten, öffnen Sie den Host über **Produkte → Infrastruktur → Docker** und gehen Sie zu **Empfehlungen**. Wählen Sie die gewünschten Vorlagen, legen Sie fest, wer alarmiert wird, und OneUptime erstellt einen Monitor pro Vorlage.

## Monitor-Einstellungen

| Feld | Tab | Was es tut |
| --- | --- | --- |
| **Docker-Host** | Alle | Erforderlich. Beschränkt jede Abfrage auf den `resource.host.name` des Hosts. OneUptime fügt außerdem jeder Abfrage `resource.container.runtime = docker` hinzu. |
| **Docker-Metrik** | Custom Metric | Eine Metrik aus dem Katalog des Agents, gruppiert nach CPU, Arbeitsspeicher, Netzwerk, Block-I/O und Container. |
| **Container-Name** | Custom Metric, Erweitert | Optional. Exakte Übereinstimmung mit `resource.container.name`, zum Beispiel `my-container`. |
| **Container-Image** | Custom Metric, Erweitert | Optional. Exakte Übereinstimmung mit `resource.container.image.name`, zum Beispiel `nginx:latest`. |
| **Aggregation** | Custom Metric | Wie Messwerte zusammengefasst werden: **Durchschnitt**, **Maximum**, **Minimum**, **Summe** oder **Anzahl**. Beginnt bei der üblichen Aggregation der Metrik. |
| **Zeitbereich** | Alle | Das gleitende Zeitfenster, das die Abfrage liest, von **Past 1 Minute** bis **Past 365 Days**. Ein neuer Monitor beginnt bei **Past 1 Minute**; Vorlagen legen ihr eigenes fest. |
| **Metriken auswählen** | Erweitert | Der Abfrage-Builder: **Metrik**, **Aggregieren nach**, **Nach Attributen filtern**, **Gruppieren nach**, dazu **Metrik hinzufügen** und **Formel hinzufügen**, um Abfragen zu kombinieren. |

## Fertige Warnungsvorlagen

Die Liste unter **Worüber benachrichtigt wird** bietet sieben Vorlagen. Jede baut einen vollständigen Monitor: eine Abfrage, ein Kriterium, das auslöst, und eines, das wiederherstellt. Jede Vorlage außer **Host Stopped Reporting** gruppiert ihre Abfrage nach `resource.container.name`, sodass jeder Container einzeln beurteilt wird, ein ausgelasteter Container keinen anderen verdeckt und jeder Container über dem Schwellenwert seinen eigenen Vorfall und seine eigene Warnung erhält. Die Schwellenwerte sind Ausgangswerte, die Sie anpassen können.

Sofern die Tabelle nichts anderes sagt, löst ein Kriterium nur aus, wenn die Bedingung in jeder Minute seines Zeitfensters gilt, und es wird 10 % jenseits des Schwellenwerts wiederhergestellt, damit ein Wert, der um die Grenze pendelt, nicht hin- und herspringt.

| Vorlage | Schweregrad | Überwacht | Löst aus, wenn | Wiederhergestellt, wenn |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Kritisch | `container.memory.percent`, Count über alle Container des Hosts, letzte 10 Minuten | Keine Daten im gesamten Zeitfenster | Daten treffen wieder ein |
| High Container CPU Usage | Warnung | `container.cpu.utilization`, Max pro Container, letzte 5 Minuten | Über 80 (% eines Kerns) | Bei oder unter 72 |
| High Container Memory Usage | Warnung | `container.memory.percent`, Max pro Container, letzte 5 Minuten | Über 85 % | Bei oder unter 76,5 % |
| Container Restart Loop | Kritisch | `container.restarts.increase`, Sum pro Container, letzte 15 Minuten | Mehr als 3 Neustarts im Zeitfenster (Summe) | 2,7 oder weniger |
| Container CPU Throttling | Warnung | Zuwachs von `container.cpu.throttling_data.throttled_time` in ms pro Container, letzte 5 Minuten | Mehr als 1000 ms im Zeitfenster (Summe) | 900 ms oder weniger |
| High Container Process Count | Warnung | `container.pids.count`, Max pro Container, letzte 5 Minuten | Über 2000 | Bei oder unter 1800 |
| Container Restarted (Low Uptime) | Kritisch | `container.uptime`, Min pro Container, letzte 1 Minute | Unter 120 Sekunden | Mindestens 132 Sekunden |

**Schweregrad** ist die Bezeichnung, die die Auswahl anzeigt. Vorfall und Warnung, die eine Vorlage erstellt, beginnen mit dem schwersten Vorfall- und Warnungsschweregrad Ihres Projekts; ändern Sie sie in den Kriterien.

> [!NOTE]
> **Host Stopped Reporting** löst aus, wenn zehn Minuten lang nichts vom Host eintrifft: Der Host ist ausgefallen, oder der Agent läuft nicht mehr, hat die Verbindung zu OneUptime verloren oder sein Token wurde widerrufen. Sobald wieder Daten eintreffen, wird sie aufgelöst. Bleiben die Daten aus, haben die anderen Vorlagen nichts zu vergleichen und behalten ihren letzten Status, daher ist es diese Vorlage, die Ihnen das meldet. Ein Host ohne weitere Container sendet trotzdem Daten, denn der Agent läuft selbst als Container und meldet seine eigenen Metriken.

> [!NOTE]
> `container.cpu.utilization` ist die Zahl, die `docker stats` ausgibt, gemittelt über das 30-Sekunden-Intervall des Agenten: 100 % ist ein voller CPU-Kern, nicht der ganze Host, ein Container mit zwei Kernen liest also 200. Auf einem Host mit mehreren Kernen ist der Schwellenwert 80 ein CPU-Budget, kein Anteil an der Maschine.

> [!NOTE]
> `container.memory.percent` teilt durch das Speicherlimit des Containers, wenn eines gesetzt ist, und sonst durch den gesamten Arbeitsspeicher **des Hosts**. Prüfen Sie, ob der Container mit `--memory` gestartet wurde, bevor Sie eine Überschreitung als bevorstehenden Out-of-Memory-Kill behandeln.

> [!WARNING]
> `container.cpu.throttling_data.throttled_time` wächst nur, daher warnt **Container CPU Throttling** danach, wie stark er im Zeitfenster gewachsen ist: eine Maximum- und eine Minimum-Abfrage pro Minute, durch eine Formel voneinander abgezogen und summiert. Bei der 30-Sekunden-Erfassung des Agents sieht das etwa die Hälfte der tatsächlichen Drosselung, und der Schwellenwert berücksichtigt das bereits. Wenn Sie das `collection_interval` des Agents auf 60 Sekunden oder mehr erhöhen, enthält jede Minute nur einen Messwert, und die Vorlage warnt nicht mehr.

> [!NOTE]
> `container.restarts` wächst ebenfalls nur, bis ein manueller Neustart oder ein neu erstellter Container ihn wieder bei 0 beginnen lässt, daher sendet der Agent mit jedem Messwert zusätzlich `container.restarts.increase`: die Neustarts seit seinem vorigen Messwert des Containers. **Container Restart Loop** zählt diese zusammen, erfasst also jeden Neustart, wie weit die Messwerte auch auseinanderliegen, und ein manueller Neustart zählt nicht als einer. Docker meldet einen Container, den es gerade neu startet, als laufend, daher erfasst der Agent einen Container in einer Neustartschleife auch zwischen seinen Läufen. Ein älterer Agent sendet `container.restarts.increase` nicht: [Aktualisieren Sie ihn](/docs/telemetry/docker-host#agent-aktualisieren) zuerst. Ein Monitor, der davor aus der Vorlage erstellt wurde, liest, wie stark `container.restarts` innerhalb jeder Minute gewachsen ist, und übersieht so etwa die Hälfte der Neustarts einer Schleife: Löschen Sie ihn und erstellen Sie die Vorlage erneut.

> [!CAUTION]
> `container.uptime` gibt es nur für laufende Container. Ein Container, der stoppt und gestoppt bleibt, sendet keine Daten; **Container Restarted (Low Uptime)** erkennt daher Neustarts und erneute Deployments, kein dauerhaftes Herunterfahren. Ein Container, der weniger als zwei Minuten laufen soll, bleibt sein ganzes Leben lang im Warnzustand. Für einen Dienst, der laufen muss, überwachen Sie zusätzlich, was er bereitstellt – zum Beispiel mit einer [API-Überwachung](/docs/monitor/api-monitor).

## Erfasste Metriken

Der Agent verwendet den OpenTelemetry-Receiver `docker_stats` am Docker-Socket, alle 30 Sekunden. Die Metriken jedes Containers tragen seine Identität als Ressourcenattribute: `resource.container.name`, `resource.container.image.name`, `resource.container.id`, `resource.container.runtime` (`docker`) und `resource.host.name`.

### CPU

| Metrik | Beschreibung |
| --- | --- |
| `container.cpu.utilization` | CPU-Nutzung in jedem 30-Sekunden-Intervall, wobei 100 % ein voller CPU-Kern ist (die Spalte CPU% von `docker stats`). |
| `container.cpu.usage.total` | Seit dem Start des Containers verbrauchte CPU-Zeit, in Nanosekunden. Ein Zähler über die gesamte Lebensdauer. |
| `container.cpu.throttling_data.throttled_time` | Nanosekunden, die der Container seit seinem Start durch sein CPU-Limit gedrosselt wurde. Ein Zähler über die gesamte Lebensdauer. |
| `container.cpu.throttling_data.throttled_periods` | Drosselungsperioden seit dem Start des Containers. Ein Zähler über die gesamte Lebensdauer. |

### Arbeitsspeicher

| Metrik | Beschreibung |
| --- | --- |
| `container.memory.usage.total` | Belegter Arbeitsspeicher, in Bytes. |
| `container.memory.usage.limit` | Speicherlimit, in Bytes. |
| `container.memory.percent` | Speichernutzung als Prozentsatz des Container-Limits oder des gesamten Arbeitsspeichers des Hosts, wenn der Container kein Limit hat. |

### Netzwerk

| Metrik | Beschreibung |
| --- | --- |
| `container.network.io.usage.rx_bytes` | Empfangene Bytes. Ein Zähler über die gesamte Lebensdauer. |
| `container.network.io.usage.tx_bytes` | Gesendete Bytes. Ein Zähler über die gesamte Lebensdauer. |

### Block-I/O

| Metrik | Beschreibung |
| --- | --- |
| `container.blockio.io_service_bytes_recursive` | Seit dem Start des Containers auf jedem Blockgerät gelesene und geschriebene Bytes, aufgeteilt nach `operation` (`read`, `write`). Ein Zähler über die gesamte Lebensdauer. Die Liste bietet ihn gefiltert auf Lese- und auf Schreibvorgänge an. |

### Container

| Metrik | Beschreibung |
| --- | --- |
| `container.uptime` | Sekunden seit dem Start des Containers. Nur laufende Container melden sie. |
| `container.restarts` | Wie oft der Container seit seiner Erstellung neu gestartet wurde. Ein Zähler über die gesamte Lebensdauer. |
| `container.restarts.increase` | Neustarts seit dem vorigen Messwert des Agents für den Container, mit jedem Messwert gesendet. Ihre Summe über ein Zeitfenster sind die Neustarts darin, warnen Sie daher auf diese statt auf den Zähler über die gesamte Lebensdauer. |
| `container.pids.count` | Tasks im Container. Der pids-Controller der cgroup zählt Threads ebenso wie Prozesse. |

`container.cpu.throttling_data.throttled_periods` steht nicht in der Liste **Docker-Metrik**; fragen Sie sie über **Erweitert** ab.

## Überwachungskriterien

Ein Kriterium vergleicht eine der Abfragen oder Formeln des Monitors mit einem Schwellenwert. Die Kriterien eines Docker-Monitors haben keinen **Filtertyp**: Jede Regel prüft den Metrikwert, mit diesen Feldern.

| Feld | Was es tut |
| --- | --- |
| **Metrik** | Die zu prüfende Abfrage oder Formel, anhand ihres Variablennamens. |
| **Aggregation** | Wie die Werte im Zeitfenster zu einer Antwort werden: **Durchschnitt**, **Summe**, **Maximalwert**, **Minimalwert**, **Alle Werte** (jeder Wert muss zutreffen, im ganzen Zeitfenster) oder **Beliebiger Wert** (einer genügt). |
| **Bedingung** | **Größer als**, **Kleiner als**, **Größer als oder gleich**, **Kleiner als oder gleich**, **Gleich** oder **Ungleich** – oder eine Anomaliebedingung: **Anomal hoch**, **Anomal niedrig** oder **Anomal**. **Keine Daten** trifft zu, wenn die Abfrage im Zeitfenster nichts lieferte, **Daten vorhanden**, wenn sie etwas lieferte. **Steigt voraussichtlich über** und **Fällt voraussichtlich unter** treffen zu, wenn der Trend der Metrik im Zeitfenster am Ende der unter **Prognosezeitraum** gewählten Zeit jenseits des Schwellenwerts liegt. |
| **Schwellenwert** | Der Vergleichswert. Daneben steht eine Einheitenliste, wenn die Metrik eine Einheit hat. Wird bei Anomaliebedingungen nicht angezeigt. |
| **Empfindlichkeit** | Nur bei Anomaliebedingungen. **Niedrig** (4σ), **Mittel** (3σ, der Standard) oder **Hoch** (2σ). |
| **Baseline-Fenster** | Nur bei Anomaliebedingungen. 14 Tage (der Standard), 28, 60 oder 90 Tage Verlauf. |
| **Bei keinen Daten** | Unter **Weitere Felder**. Was geschieht, wenn das Zeitfenster keine Messwerte hat: **Ignore** (der Standard), **Treat As Zero** oder **Auslöser**. |

Anomaliebedingungen vergleichen jeden Wert mit derselben Stunde der Woche in der Baseline. Sie bleiben im Zustand „Learning“ und lösen nichts aus, bis das Baseline-Fenster genug Verlauf enthält. Dieser Monitor filtert seine Abfragen nach Attributen, daher wird jede Abfrage, und jede Reihe einer gruppierten Abfrage, mit ihrem eigenen Verlauf verglichen, so weit zurück, wie Ihre Metriken aufbewahrt werden. Sind das weniger als zwei Wochen, bleibt eine Summe, eine Anzahl oder eine Abfrage auf einem Histogramm dauerhaft in diesem Zustand, und alles andere wird mit allen Reihen der Metrik verglichen. Ein Perzentil eines Histogramms bleibt immer in diesem Zustand.

Jedes Kriterium legt außerdem fest, was geschieht, wenn es zutrifft: den Monitorstatus ändern, eine Warnung erstellen oder einen Vorfall melden. Kriterien werden von oben nach unten geprüft, und das erste zutreffende entscheidet.

### Standardkriterien

Ein Monitor, den Sie nicht aus einer Vorlage erstellen, beginnt mit zwei Kriterien:

| Reihenfolge | Kriterium | Trifft zu, wenn | Dann |
| --- | --- | --- | --- |
| 1 | Prüfen, ob _Monitorname_ offline ist | Die erste Abfrage hat im ganzen Zeitfenster keine Daten | Markiert den Monitor als **Offline** und meldet den Vorfall „_Monitorname_ ist offline“, der sich von selbst auflöst, wenn der Monitor sich erholt. |
| 2 | Prüfen, ob _Monitorname_ online ist | Die erste Abfrage hat Daten | Markiert den Monitor als **Betriebsbereit**. |

> [!IMPORTANT]
> Ein Wert von `0` sind Daten: Eine Metrik, die oft null ist, etwa Neustarts oder Fehler, setzt den Monitor nicht auf offline. Um bei einem Wert benachrichtigt zu werden, beginnen Sie mit einer Vorlage oder fügen Sie ein Kriterium mit einem Schwellenwert hinzu. Kommen gar keine Daten an und trifft kein Kriterium zu, behält der Monitor seinen Status, und offene Vorfälle bleiben offen: Stille ist keine Erholung. Dasselbe gilt für eine einzelne Ressource, die verstummt, während andere berichten, bis sie wieder berichtet, archiviert wird oder 24 Stunden lang still war. Zeit, in der OneUptime selbst keine Daten empfing, gilt nie als fehlende Daten: Eine Prüfung, deren Zeitfenster solche Zeit enthält, wartet stattdessen, wie [Wenn OneUptime keine Daten empfängt](/docs/monitor/when-oneuptime-is-not-receiving) erklärt.

## Erfasste Protokolle

Der Agent liest außerdem die Datei `*-json.log` jedes Containers mit und sendet jede Zeile als OpenTelemetry-Protokolleintrag mit:

| Feld | Wert |
| --- | --- |
| `resource.host.name` | Der Host, aus `DOCKER_HOST_NAME`. |
| `resource.container.id` | Die vollständige Container-ID. |
| `resource.container.runtime` | Immer `docker`. |
| `attributes["log.iostream"]` | `stdout` oder `stderr`. |
| `severityText` / `severityNumber` | Aus der Stufe gelesen, die die Zeile nennt, wo in ihr ein Level steht (`[ERROR]`, `app.INFO:`, `{"level":"warn"}`, `level=error`); der Traceback einer Exception ist `ERROR`. Eine Zeile ohne Level ist auf `stdout` `INFO` und hat auf `stderr` keinen Schweregrad (Nicht angegeben). |
| `body` | Die Zeile, die der Container geschrieben hat. Zeilen, die mit Leerraum oder einer schließenden Klammer beginnen, etwa Stacktrace-Zeilen, werden an die vorherige Zeile angehängt. |
| `time` | Der Zeitstempel des Docker-Daemons für die Zeile. |

Protokolle erscheinen auf der Seite **Protokolle** des Hosts und auf der Seite jedes Containers.

### Anforderung an den Log-Treiber

Der Agent kann nur Protokolle von Containern lesen, die den Docker-Log-Treiber `json-file` verwenden. Er ist der Standard von Docker, aber ein Container oder der ganze Daemon kann einen anderen verwenden:

| Treiber | Was der Agent sieht |
| --- | --- |
| `json-file` | Jede Zeile. |
| `local` | Nichts: Die Datei ist binär, und der Agent kann sie nicht auswerten. |
| `journald`, `syslog`, `fluentd`, `gelf`, `awslogs`, `splunk`, … | Nichts: Die Protokolle gehen woandershin, es gibt also keine Datei zum Mitlesen. |
| `none` | Nichts: Die Protokolle werden verworfen. |

Prüfen Sie den Treiber eines Containers und den Standard des Daemons:

```bash
docker inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
docker info --format '{{.LoggingDriver}}'
```

Wechseln Sie zu `json-file`. Docker legt den Log-Treiber eines Containers beim Erstellen des Containers fest; erstellen Sie daher jeden Container nach der Änderung neu – ein Neustart behält den alten Treiber.

:::tabs
@tab Docker Compose
Setzen Sie den Treiber für jeden Dienst, mit Rotation:

```yaml title="docker-compose.yml"
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "json-file"
      options:
        max-size: "100m"
        max-file: "5"
```

Erstellen Sie dann den Dienst neu:

```bash
docker compose up -d --force-recreate <service>
```
@tab Docker-Daemon
Machen Sie `json-file` zum Standard für jeden danach erstellten Container:

```json title="/etc/docker/daemon.json"
{
  "log-driver": "json-file",
  "log-opts": {
    "max-size": "100m",
    "max-file": "5"
  }
}
```

Starten Sie den Docker-Daemon neu, entfernen Sie dann jeden Container und erstellen Sie ihn neu:

```bash
docker rm -f <container>
docker run ... <image>
```
:::

## Fehlerbehebung

:::details Der Host steht nicht in der Liste Docker-Host
Hosts registrieren sich selbst aus den Daten des Agents. Prüfen Sie, ob der Agent-Container läuft und ob der Host unter **Produkte → Infrastruktur → Docker → Alle Hosts** aufgeführt ist. Die [Anleitung zum Docker-Agent](/docs/telemetry/docker-host) enthält die Prüfungen, die Sie auf dem Host ausführen.
:::

:::details Metriken kommen an, aber die Seite Protokolle ist leer
Die Container verwenden mit ziemlicher Sicherheit nicht den Log-Treiber `json-file`. Prüfen Sie sie mit den Befehlen unter [Anforderung an den Log-Treiber](#anforderung-an-den-log-treiber), stellen Sie die Container um, deren Protokolle Sie brauchen, und erstellen Sie sie neu.
:::

:::details Der Agent protokolliert „no files match the configured criteria“
Der Agent sucht nach `/var/lib/docker/containers/*/*-json.log` und hat nichts gefunden. Entweder verwendet kein Container auf dem Host `json-file`, oder das Mount `/var/lib/docker/containers` des Agents (`-v /var/lib/docker/containers:/var/lib/docker/containers:ro`) fehlt oder ist leer, oder der Agent läuft auf Docker Desktop für macOS, dessen Container-Dateien in seiner Linux-VM liegen.
:::

:::details Daten kommen unter dem falschen Hostnamen an
OneUptime erkennt einen Host an `resource.host.name`, den der Agent aus `DOCKER_HOST_NAME` übernimmt. Wird `DOCKER_HOST_NAME` nach den ersten Daten geändert, entsteht ein zweiter Host, statt dass der erste umbenannt wird, und ein Monitor bleibt an den Namen gebunden, mit dem er erstellt wurde.
:::

:::details Eine CPU-Warnung löst nie aus
Gruppieren Sie die Abfrage nach `resource.container.name` und aggregieren Sie mit **Maximum**, wie es die Vorlage **High Container CPU Usage** tut. Ein Durchschnitt über alle Container eines ausgelasteten Hosts wird von den untätigen nach unten gezogen. Denken Sie daran, dass 100 % einen vollen Kern bedeuten; ein Container, dem mehrere Kerne zustehen, braucht daher einen höheren Schwellenwert. Ist die CPU eines Containers unabhängig von seiner Last eine flache Linie, läuft auf dem Host ein älterer Agent: [Aktualisieren Sie ihn](/docs/telemetry/docker-host#agent-aktualisieren).
:::

:::details Die Vorlage für Drosselung warnt nicht mehr
Sie misst, wie stark `container.cpu.throttling_data.throttled_time` zwischen zwei Messwerten derselben Minute gewachsen ist. Wenn das `collection_interval` des Agents 60 Sekunden oder mehr beträgt, enthält jede Minute nur einen Messwert, der Zuwachs liest immer 0, und die Vorlage löst nie aus. Behalten Sie den Standard des Agents von 30 Sekunden bei.
:::

:::details Die Vorlage für Neustartschleifen löst nie aus oder übersieht Neustarts
Sie liest `container.restarts.increase`, das ein älterer Agent nicht sendet: [Aktualisieren Sie den Agenten](/docs/telemetry/docker-host#agent-aktualisieren). Ein Monitor, der davor aus der Vorlage erstellt wurde, liest, wie stark `container.restarts` zwischen zwei Messwerten derselben Minute gewachsen ist, und übersieht die Neustarts zwischen den Messwerten zweier Minuten: Löschen Sie ihn und erstellen Sie die Vorlage erneut.
:::

## Nächste Schritte

:::cards
- [Docker-Agent](/docs/telemetry/docker-host): Den Agent installieren, aktualisieren und Fehler beheben, den dieser Monitor liest.
- [Podman-Überwachung](/docs/monitor/podman-monitor): Derselbe Monitor für Podman-Hosts.
- [Docker-Swarm-Überwachung](/docs/monitor/docker-swarm-monitor): Die Tasks eines Swarm-Clusters überwachen.
- [Vorfälle – Übersicht](/docs/incidents/index): Was passiert, nachdem ein Kriterium einen Vorfall gemeldet hat.
:::
