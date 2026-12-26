# Docker-Swarm-Überwachung

Ein Docker-Swarm-Monitor überwacht die Container hinter den Service-Tasks eines Swarm-Clusters und meldet Ihnen, wenn ein Task neu startet, heiß läuft oder keinen Arbeitsspeicher mehr hat. Er liest die Container-Metriken, die der OneUptime-Docker-Swarm-Agent sendet, es wird also nichts von außen geprüft: Installieren Sie den Agent und erstellen Sie den Monitor dann aus einer Vorlage oder Ihrer eigenen Abfrage.

Ab Version 0.161.3 seiner Dateien sendet der Agent außerdem jede Minute den Zustand des Swarms selbst, sodass ein Monitor auch die Knoten und Services selbst überwachen kann: einen Knoten, der nicht bereit ist, oder einen Service, der weniger Replikate ausführt, als er will.

:::cards
- [Den Monitor erstellen](#einen-docker-swarm-monitor-erstellen): Sechs Schritte im Dashboard.
- [Vorlagen](#fertige-warnungsvorlagen): Sieben fertige Warnungen, ein Vorfall pro Knoten, Service oder Task.
- [Metriken](#erfasste-metriken): Die Container-Metriken, bei denen Sie warnen können.
- [Filter](#monitor-einstellungen): Einen Monitor auf einen Service, einen Task oder ein Image eingrenzen.
:::

## So funktioniert es

Der OneUptime-Docker-Swarm-Agent läuft auf einem Manager-Knoten. Sein Collector liest alle 30 Sekunden die Container-Statistiken aus dem Docker-Daemon dieses Knotens, versieht jeden Stapel mit dem Namen des Clusters, `docker.swarm.cluster.name`, und die Metriken jedes Tasks mit dessen Service und Knoten. Ein kleiner Inventar-Abfrager daneben liest alle 5 Minuten die Knoten, Services und Tasks des Clusters aus der Swarm-API. Die ersten Daten registrieren den Cluster in OneUptime.

Jede Minute liest der Abfrager außerdem vom Manager, ob jeder Knoten bereit ist und wie viele Replikate jeder Service will und ausführt, und sendet das als Metriken. So erfahren **Node Not Ready** und **Service Replicas Mismatch** innerhalb von ein, zwei Minuten statt fünf von einem Knoten oder Service in Schwierigkeiten.

Der Collector sieht nur Container auf dem Knoten, auf dem er läuft. Für Metriken von jedem Knoten führen Sie den Collector auf jedem Knoten mit demselben `DOCKER_SWARM_CLUSTER_NAME` aus.

Ein Docker-Swarm-Monitor ist an einen Cluster gebunden. Jede Minute führt er seine Abfrage über die Container-Metriken dieses Clusters aus und vergleicht das Ergebnis mit seinen Kriterien.

```mermaid title="Vom Swarm-Cluster zum Vorfall"
flowchart TB
    subgraph cluster["Ihr Swarm-Cluster"]
        direction LR
        manager["Agent auf<br/>einem Manager"]
        others["Collectors auf<br/>anderen Knoten"]
    end
    manager -->|"Metriken<br/>und Inventar"| oneuptime["OneUptime"]
    others -->|"Metriken"| oneuptime
    oneuptime -->|"erste Daten"| registered["Cluster registriert"]
    oneuptime --> monitor["Docker-Swarm-Monitor"]
    monitor -->|"jede Minute"| criteria{"Kriterien erfüllt?"}
    criteria -->|"ja"| incident["Vorfall oder Warnung"]
    criteria -->|"nein"| online["Monitor online"]
```

## Bevor Sie beginnen

- **Den Docker-Swarm-Agent installieren** auf einem Manager-Knoten. Die [Anleitung zum Docker-Swarm-Agent](/docs/telemetry/docker-swarm) behandelt Installation und Aktualisierung sowie das Ausführen des Collectors auf den anderen Knoten.
- **Prüfen Sie, ob der Cluster registriert ist.** Er erscheint unter **Produkte → Infrastruktur → Docker Swarm → Alle Cluster**, benannt nach dem `DOCKER_SWARM_CLUSTER_NAME` des Agents, sobald seine ersten Daten eintreffen.

## Einen Docker-Swarm-Monitor erstellen

:::steps
### Einen neuen Monitor beginnen

Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**.

### Docker Swarm wählen

Klicken Sie unter **Monitortyp** auf **Weitere Monitortypen** und wählen Sie **Docker Swarm** unter **Infrastruktur**, oder geben Sie `swarm` in das Suchfeld ein. Geben Sie einen **Name** ein – er wird in den Titeln von Vorfällen und Warnungen verwendet – und klicken Sie auf **Weiter**.

### Den Cluster wählen

Wählen Sie unter **Docker-Swarm-Monitor-Konfiguration** den Cluster aus **Docker-Swarm-Cluster**. Jeder Cluster, der Daten gesendet hat, steht in der Liste. Nach der Auswahl zeigt eine Zeile unter dem Feld, ob Daten ankommen. **Docker-Swarm-Cluster hinzufügen** öffnet Einrichtungsschritte mit Ihren bereits eingetragenen Schlüsseln, die auf die ersten Daten warten.

### Festlegen, was überwacht wird

Ein neuer Monitor beginnt mit **Cluster Stopped Reporting** unter **Worüber benachrichtigt wird**. So überwachen Sie etwas anderes:

- **Ändern** – wählen Sie eine andere [Vorlage](#fertige-warnungsvorlagen). Sie legt Metrik, Aggregation, Zeitbereich und Schwellenwerte fest und ersetzt die Kriterien weiter unten durch ihre eigenen. Den **Zeitbereich** können Sie weiterhin ändern.
- **Custom Metric** (unter **Weitere Felder**) – wählen Sie eine Metrik unter **Docker-Swarm-Metrik** und legen Sie dann **Aggregation** und **Zeitbereich** fest. Die [Filter](#monitor-einstellungen) grenzen sie auf bestimmte Tasks ein.
- **Erweitert** (unter **Weitere Felder**) – bauen Sie unter **Metriken auswählen** selbst Abfragen und Formeln. Verwenden Sie **Gruppieren nach** `resource.container.name`, um jeden Task einzeln zu beurteilen.

### Die Kriterien prüfen

Öffnen Sie unter **Kriterien** jedes Kriterium und prüfen Sie seine **Metrik**, **Aggregation**, **Bedingung** und seinen **Schwellenwert**. Eine Vorlage füllt diese aus. Mit **Custom Metric** oder **Erweitert** beginnt der Monitor mit den [Standardkriterien](#standardkriterien), die nur bemerken, wenn die Metrik keine Daten sendet; legen Sie daher Ihren eigenen Schwellenwert fest.

### Den Monitor erstellen

Klicken Sie auf **Monitor erstellen**. OneUptime öffnet die Seite des Monitors und wertet ihn jede Minute aus. Vorfälle und Warnungen, die er auslöst, stehen auch auf den Seiten **Vorfälle** und **Warnungen** des Clusters.
:::

> [!TIP]
> Um mehrere Vorlagen auf einmal einzurichten, öffnen Sie den Cluster über **Produkte → Infrastruktur → Docker Swarm** und gehen Sie zu **Empfehlungen**. Wählen Sie die gewünschten Vorlagen, legen Sie fest, wer alarmiert wird, und OneUptime erstellt einen Monitor pro Vorlage.

## Monitor-Einstellungen

| Feld | Tab | Was es tut |
| --- | --- | --- |
| **Docker-Swarm-Cluster** | Alle | Erforderlich. Beschränkt jede Abfrage auf `resource.docker.swarm.cluster.name`. Die Metriken eines Tasks tragen `container.runtime=docker` wie die eines Docker-Hosts, und der Agent setzt nie `host.name`, daher filtert der Monitor auf keines von beiden. |
| **Dienstname** | Custom Metric, Erweitert | Optional. Exakte Übereinstimmung mit `resource.docker.swarm.service.name`, dem Service, wie `docker service ls` ihn nennt, zum Beispiel `web` (`<stack>_web` in einem Stack). |
| **Knotenname** | Custom Metric, Erweitert | Optional. Exakte Übereinstimmung mit `resource.docker.swarm.node.name`, dem Hostnamen des Knotens, wie `docker node ls` ihn anzeigt, zum Beispiel `swarm-node-1`. Der Agent auf diesem Knoten setzt ihn aus `DOCKER_SWARM_NODE_NAME`. |
| **Container-Name** | Custom Metric, Erweitert | Optional. Exakte Übereinstimmung mit `resource.container.name`. Der Container eines Tasks heißt `<service>.<slot>.<taskid>`, zum Beispiel `web.1.abc123`. |
| **Container-Image** | Custom Metric, Erweitert | Optional. Passt auf `resource.container.image.name` mit oder ohne den Digest, den Swarm an das Image heftet: `nginx:latest` passt auch auf `nginx:latest@sha256:…`, ein eingegebener Digest wird weggelassen, und ein Name ohne Tag bedeutet `:latest`. |
| **Docker-Swarm-Metrik** | Custom Metric | Eine Metrik aus dem [Katalog](#erfasste-metriken). |
| **Aggregation** | Custom Metric | Wie Messwerte zusammengefasst werden: **Durchschnitt**, **Maximum**, **Minimum**, **Summe** oder **Anzahl**. Beginnt bei der üblichen Aggregation der Metrik. |
| **Zeitbereich** | Alle | Das gleitende Zeitfenster, das die Abfrage liest, von **Past 1 Minute** bis **Past 365 Days**. Ein neuer Monitor beginnt bei **Past 1 Minute**; Vorlagen legen ihr eigenes fest. |
| **Metriken auswählen** | Erweitert | Der Abfrage-Builder: **Metrik**, **Aggregieren nach**, **Nach Attributen filtern**, **Gruppieren nach**, dazu **Metrik hinzufügen** und **Formel hinzufügen**, um Abfragen zu kombinieren. |

> [!NOTE]
> **Dienstname** und **Knotenname** brauchen die Dateien des Agents ab Version 0.161.2: Ältere senden weder den Service noch den Knoten. [Aktualisieren Sie den Agent](/docs/telemetry/docker-swarm#agent-aktualisieren) auf jedem Knoten, auf dem er läuft.

## Fertige Warnungsvorlagen

Die Liste unter **Worüber benachrichtigt wird** bietet sieben Vorlagen. Jede baut einen vollständigen Monitor: eine Abfrage, ein Kriterium, das auslöst, und eines, das wiederherstellt. **Node Not Ready** gruppiert ihre Abfrage nach dem Knoten, `resource.docker.swarm.node.name`, **Service Replicas Mismatch** nach dem Service, `resource.docker.swarm.service.name`, und die Task-Vorlagen nach `resource.container.name`, sodass jeder Knoten, Service oder Task einzeln beurteilt wird und seinen eigenen Vorfall und seine eigene Warnung erhält, deren Ursache die betroffenen auflistet, mit ihren Werten. Die Schwellenwerte sind Ausgangswerte, die Sie anpassen können.

Die Task-Vorlagen lesen außerdem nur die Tasks von Swarm: Ein Container, der auf einem Knoten auf andere Weise gestartet wurde, darunter der des Agenten selbst, wird nicht mitgezählt. Eine Abfrage per **Custom Metric** oder **Erweitert** liest jeden Container, den der Agent meldet; der Filter **Dienstname** grenzt sie auf die Tasks eines Dienstes ein.

Sofern die Tabelle nichts anderes sagt, löst ein Kriterium nur aus, wenn die Bedingung in jeder Minute seines Zeitfensters gilt, und es wird 10 % jenseits des Schwellenwerts wiederhergestellt, damit ein Wert, der um die Grenze pendelt, nicht hin- und herspringt.

| Vorlage | Schweregrad | Überwacht | Löst aus, wenn | Wiederhergestellt, wenn |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Kritisch | `container.memory.percent`, Count über alle Container im Cluster, letzte 10 Minuten | Keine Daten im gesamten Zeitfenster | Daten treffen wieder ein |
| Node Not Ready | Kritisch | `docker.swarm.node.ready`, Min pro `resource.docker.swarm.node.name`, letzte 5 Minuten | Unter 1 | Bei 1 |
| Service Replicas Mismatch | Warnung | `docker.swarm.service.replicas.desired` − `docker.swarm.service.replicas.running` (beide Avg) pro `resource.docker.swarm.service.name`, letzte 15 Minuten | Über 0 | Bei oder unter 0 |
| Task Down (Low Uptime) | Kritisch | `container.uptime`, Min pro Task, letzte 1 Minute | Ein beliebiger Wert unter 60 Sekunden liegt | Jeder Wert bei oder über 66 Sekunden liegt |
| High Task CPU Usage | Warnung | `container.cpu.utilization`, Avg pro Task, letzte 5 Minuten | Über 80 (% eines Kerns) | Bei oder unter 72 |
| High Task Memory Usage | Warnung | `container.memory.percent`, Avg pro Task, letzte 5 Minuten | Über 85 % | Bei oder unter 76,5 % |
| High Task Process Count | Warnung | `container.pids.count`, Max pro Task, letzte 5 Minuten | Über 2000 | Bei oder unter 1800 |

**Schweregrad** ist die Bezeichnung, die die Auswahl anzeigt. Vorfall und Warnung, die eine Vorlage erstellt, beginnen mit dem schwersten Vorfall- und Warnungsschweregrad Ihres Projekts; ändern Sie sie in den Kriterien.

> [!NOTE]
> **Cluster Stopped Reporting** löst aus, wenn zehn Minuten lang nichts vom Cluster eintrifft: Die Knoten, auf denen der Agent läuft, sind ausgefallen, oder der Agent läuft nicht mehr, hat die Verbindung zu OneUptime verloren oder sein Token wurde widerrufen. Sobald wieder Daten eintreffen, wird sie aufgelöst. Bleiben die Daten aus, haben die anderen Vorlagen nichts zu vergleichen und behalten ihren letzten Status, daher ist es diese Vorlage, die Ihnen das meldet. Ein Knoten ohne Tasks sendet trotzdem Daten, denn der Agent läuft selbst als Container und meldet seine eigenen Metriken.

> [!NOTE]
> **Task Down (Low Uptime)** löst bei einem einzigen jungen Messwert aus, weil ein Neustart ein Ereignis ist, kein Pegel. Swarm gibt einem Ersatz-Task einen neuen Container und damit eine neue Reihe; deshalb sucht die Vorlage nach einer Betriebszeit unter einer Minute statt nach einer 0. Ein Deployment oder eine Skalierung nach oben löst sie ebenfalls aus, und sie klingt ab, sobald die neuen Tasks eine Minute Betriebszeit überschreiten. Ein Task, der stirbt und nicht ersetzt wird, sendet nichts und wird daher nicht erkannt.

> [!NOTE]
> **Node Not Ready** und **Service Replicas Mismatch** lesen die Reihen, die der Inventar-Abfrager des Agents ab Version 0.161.3 seiner Dateien von einem Manager sendet. Ein älterer Agent sendet keine davon, sodass beide Vorlagen nichts zu lesen haben und nie auslösen: [Aktualisieren Sie den Agent](/docs/telemetry/docker-swarm#agent-aktualisieren); ein Zeichen neben seiner Version in der Übersicht des Clusters zeigt, wenn er veraltet ist. Service Replicas Mismatch wartet fünfzehn Minuten, damit ein Rolling Update, das die Tasks eines Service nach und nach ersetzt, niemanden alarmiert. Ein Job-Service führt seine Tasks bis zum Ende aus, hat keine Replikate, die fehlen könnten, und wird ausgelassen.

## Erfasste Metriken

Der Collector des Agents verwendet den OpenTelemetry-Receiver `docker_stats`, die Metriken sind also die üblichen Container-Metriken, eine Reihe pro Task-Container. Es gibt keine `docker_swarm_*`-Metriken: Knoten, Services und Tasks werden als Inventar geführt, auf den Seiten **Dienste**, **Aufgaben**, **Knoten** und verwandten Seiten des Clusters.

Daneben sendet der Inventar-Abfrager des Agents ab Version 0.161.3 seiner Dateien jede Minute den Zustand des Swarms selbst: die drei Metriken unter [Swarm](#swarm).

### CPU

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `container.cpu.utilization` | % | CPU-Nutzung des Containers eines Tasks in jedem 30-Sekunden-Intervall, wobei 100 % ein voller CPU-Kern ist. |

### Arbeitsspeicher

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `container.memory.usage.total` | bytes | Vom Container eines Tasks belegter Arbeitsspeicher. |
| `container.memory.percent` | % | Belegter Arbeitsspeicher als Prozentsatz des Container-Limits oder des gesamten Arbeitsspeichers des Knotens, wenn der Service kein Limit setzt. |

### Netzwerk

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `container.network.io.usage.rx_bytes` | bytes | Vom Container eines Tasks empfangene Bytes. Ein Zähler über die gesamte Lebensdauer. |
| `container.network.io.usage.tx_bytes` | bytes | Vom Container eines Tasks gesendete Bytes. Ein Zähler über die gesamte Lebensdauer. |

### Container

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `container.pids.count` | count | Tasks im Container eines Tasks: Der cgroup-pids-Controller zählt Threads ebenso wie Prozesse. Ein plötzlicher Anstieg kann auf eine Fork-Bombe oder ein Thread-Leck hindeuten. |
| `container.uptime` | seconds | Wie lange der Container eines Tasks läuft. Ein neu eingeplanter oder neu gestarteter Task beginnt einen neuen Container bei 0. |

Jede Reihe trägt die Identität des Containers als Ressourcenattribute: `resource.container.name` (`<service>.<slot>.<taskid>`), `resource.container.image.name`, `resource.docker.swarm.service.name`, `resource.docker.swarm.node.id`, `resource.docker.swarm.node.name` (wenn der Agent den Namen des Knotens kennt) und `resource.docker.swarm.cluster.name`.

### Swarm

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `docker.swarm.node.ready` | — | Ob ein Knoten bereit ist, wie die Manager ihn sehen: 1, solange er es ist, 0, solange er ausgefallen, getrennt oder unbekannt ist. Eine Reihe pro Knoten. |
| `docker.swarm.service.replicas.desired` | count | Die Tasks, die ein replizierter oder globaler Service ausführen will: seine Replikate, bei einem globalen Service die Knoten, auf denen er laufen soll. Eine Reihe pro Service. |
| `docker.swarm.service.replicas.running` | count | Die Tasks des Service, die laufen. Unter der gewünschten Zahl läuft der Service zu knapp. |

Die Reihe eines Knotens trägt `resource.docker.swarm.node.name`, `resource.docker.swarm.node.id` und `resource.docker.swarm.node.role`; die eines Service `resource.docker.swarm.service.name`, `resource.docker.swarm.service.mode` und, in einem Stack, `resource.docker.swarm.stack.namespace`. Beide tragen `resource.docker.swarm.cluster.name`.

## Überwachungskriterien

Ein Kriterium vergleicht eine der Abfragen oder Formeln des Monitors mit einem Schwellenwert. Die Kriterien eines Docker-Swarm-Monitors haben keinen **Filtertyp**: Jede Regel prüft den Metrikwert, mit diesen Feldern.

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

## Fehlerbehebung

:::details Der Cluster steht nicht in der Liste Docker-Swarm-Cluster
Cluster registrieren sich selbst aus den Daten des Agents. Prüfen Sie, ob der Agent auf einem Manager-Knoten läuft, ob `DOCKER_SWARM_CLUSTER_NAME` gesetzt ist und ob der Cluster unter **Produkte → Infrastruktur → Docker Swarm → Alle Cluster** aufgeführt ist. Die [Anleitung zum Docker-Swarm-Agent](/docs/telemetry/docker-swarm) enthält die Prüfungen, die Sie auf dem Knoten ausführen.
:::

:::details Nur manche Tasks haben Metriken
Der Collector liest den Docker-Daemon des Knotens, auf dem er läuft, und sieht daher nur die Tasks auf diesem Knoten. Führen Sie den Collector auf jedem Knoten mit demselben `DOCKER_SWARM_CLUSTER_NAME` aus.
:::

:::details Ein nach Service oder Knoten gefilterter Monitor findet keine Daten
**Dienstname** und **Knotenname** vergleichen mit `resource.docker.swarm.service.name` und `resource.docker.swarm.node.name`, die der Agent ab Version 0.161.2 seiner Dateien sendet: [Aktualisieren Sie ihn](/docs/telemetry/docker-swarm#agent-aktualisieren). Der Name des Knotens kommt aus `DOCKER_SWARM_NODE_NAME` in der `.env` jedes Knotens, die das Installationsskript schreibt; auf einem anders eingerichteten Knoten fügen Sie ihn dort hinzu.
:::

:::details Alle Tasks erscheinen als eine Reihe
Gruppieren Sie nach dem Ressourcenattribut `resource.container.name`, wie es die Vorlagen tun. Das bloße `container.name` trifft auf nichts zu, sodass alle Tasks zu einer Reihe mit leerem Namen zusammenfallen.
:::

:::details Node Not Ready oder Service Replicas Mismatch löst nie aus
Beide lesen die Reihen, die der Inventar-Abfrager des Agents ab Version 0.161.3 seiner Dateien sendet, und nur von einem Manager: [Aktualisieren Sie den Agent](/docs/telemetry/docker-swarm#agent-aktualisieren) und prüfen Sie, ob der Inventar-Abfrager auf einem Manager läuft (`docker node ls` muss dort gelingen). Die Seite **Metriken** des Clusters zeigt, ob `docker.swarm.node.ready` eintrifft.
:::

## Nächste Schritte

:::cards
- [Docker-Swarm-Agent](/docs/telemetry/docker-swarm): Den Agent installieren und aktualisieren, den dieser Monitor liest.
- [Docker-Überwachung](/docs/monitor/docker-monitor): Die Container eines einzelnen Docker-Hosts überwachen.
- [Vorfälle – Übersicht](/docs/incidents/index): Was passiert, nachdem ein Kriterium einen Vorfall gemeldet hat.
- [Bereitschaftspläne](/docs/on-call/schedules): Festlegen, wer alarmiert wird, wenn ein Task ausfällt.
:::
