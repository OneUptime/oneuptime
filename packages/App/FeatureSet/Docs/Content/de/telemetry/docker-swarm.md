# Docker-Swarm-Agent

Der OneUptime-Docker-Swarm-Agent überwacht einen Docker-Swarm-Cluster: seine Knoten, Dienste, Tasks, Stacks, Overlay-Netzwerke, Secrets, Configs und Volumes sowie die Metriken und Logs jedes Containers. Sie führen ihn mit Docker Compose auf einem Swarm-Manager-Knoten aus, und der Cluster erscheint mit all dem in OneUptime. [Docker-Swarm-Monitore](/docs/monitor/docker-swarm-monitor) alarmieren anhand dessen, was ankommt.

:::cards
- [Agent installieren](#agent-installieren): Das Installationsskript oder Docker Compose, auf einem Manager-Knoten.
- [Was der Agent erfasst](#was-der-agent-erfasst): Das Inventar, die Cluster-Zählwerte sowie Container-Metriken und -Logs.
- [KI-Agent](#ki-agent): OneUptime AI den Swarm lesen lassen, während sie untersucht.
- [Fehlerbehebung](#fehlerbehebung): Ein Diagnoseskript und die üblichen Probleme.
:::

## So funktioniert es

Der Agent besteht aus drei Containern, alle in einer `docker-compose.yml` definiert:

1. **Collector**: ein OpenTelemetry Collector, der `docker_stats` für die Metriken jedes Containers liest, die Logdateien der Container verfolgt und die Datei mit dem Inventar-Snapshot verfolgt. Er versieht alles mit dem Namen Ihres Clusters (`docker.swarm.cluster.name`), die Metriken jedes Tasks zudem mit dessen Dienst und Knoten, und sendet es per OTLP an OneUptime.
2. **Inventar-Poller**: ein kleiner Sidecar mit `curl` und `jq`, der alle 5 Minuten die API des Swarm-Managers abläuft (`/nodes`, `/services`, `/tasks`, `/networks`, `/secrets`, `/configs`, `/volumes`) und die Stacks aus dem Service-Label `com.docker.stack.namespace` ableitet. Er schreibt eine JSON-Zeile pro Objekt, die der Collector weiterleitet. Jede Minute liest er außerdem, ob jeder Knoten bereit ist und wie viele Replikate jeder Dienst will und ausführt, und schreibt das als Metriken (ab Version 0.161.3 der Dateien des Agents).
3. **KI-Agent**: `oneuptime-docker-swarm-ai-agent`, der die `docker`-Befehle ausführt, um die OneUptime AI bittet, während sie einen Vorfall oder eine Warnung auf diesem Cluster untersucht. Er ist schreibgeschützt, sofern Sie keine Korrekturen erlauben (siehe [KI-Agent](#ki-agent)).

```mermaid title="Drei Container auf einem Manager-Knoten"
flowchart TB
    api["Docker-Engine-API<br/>auf dem Manager"]
    files["Container-Statistiken<br/>und Logdateien"]
    poller["Inventar-Poller"] -->|"alle 5 Minuten"| api
    poller -->|"JSON-Zeilen auf<br/>einem geteilten Volume"| collector["Collector"]
    files --> collector
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"untersucht einen<br/>Vorfall oder Alarm"| ai["Docker-Swarm-KI-Agent"]
    ai -->|"docker-Befehle"| api
```

Der Cluster registriert sich mit seinen ersten Daten unter dem Clusternamen, den Sie konfigurieren.

## Bevor Sie beginnen

- Ein Swarm-**Manager**-Knoten, auf dem der Agent läuft: Der Inventar-Poller und der KI-Agent rufen API-Endpunkte auf, die nur Manager beantworten.
- Docker Engine 20.10 oder neuer mit dem Plugin Docker Compose v2.
- Ein Ingestion-Schlüssel. Legen Sie ihn unter **Projekteinstellungen → Telemetrie & APM → Ingestion-Schlüssel** an und kopieren Sie seinen Wert.
- Ausgehendes HTTPS vom Knoten zu Ihrer OneUptime-URL.

### Wo der Agent laufen sollte

Führen Sie ihn auf einem Manager-Knoten aus. Der Collector meldet die Container des Knotens, auf dem er läuft; für die Container-Metriken aller Knoten führen Sie den Collector daher auf jedem Knoten aus, alle mit demselben `DOCKER_SWARM_CLUSTER_NAME`. Der Inventar-Poller und der KI-Agent müssen nur auf einem Manager laufen. `install.sh` lässt den KI-Agent auf einem Knoten weg, der kein Manager ist (und entfernt einen, den es dort früher installiert hat). Ein KI-Agent, der trotzdem auf einem Worker gestartet wird, registriert sich nie für den Cluster: Er wartet, bis sein Knoten ein Manager ist, und kann daher den KI-Agent des Managers nicht verdrängen. Verteilen Sie den Agent als Swarm-Stack statt mit Compose? Halten Sie den Inventar-Poller und den KI-Agent mit der Einschränkung `node.role == manager` auf Managern.

## Agent installieren

:::steps
### Den Agent installieren und starten

Jede OneUptime-Instanz stellt das Installationsskript und die Dateien des Agents für ihr eigenes Release bereit: Die Befehle unten laden sie von `https://oneuptime.com` herunter; ersetzen Sie diese Adresse bei einer selbst gehosteten Instanz durch Ihre URL. Das Installationsskript wird zuerst als `install.sh` gespeichert, sodass Sie es lesen können, bevor Sie es ausführen.

:::tabs
@tab install.sh
Laden Sie das Installationsskript herunter und führen Sie es auf einem Manager-Knoten aus:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

Das Skript fragt nach Ihrer OneUptime-URL, dem Ingestion-Schlüssel und einem Namen für den Cluster. Es installiert nach `/opt/oneuptime-docker-swarm-agent`, schreibt eine `.env`-Datei, die nur ihr Eigentümer lesen kann, mit dem Hostnamen des Knotens als `DOCKER_SWARM_NODE_NAME`, und startet alle drei Container. Fügen Sie `--no-ai-agent` hinzu, um den KI-Agent wegzulassen.
@tab Docker Compose
Laden Sie `docker-compose.yml`, `otel-collector-config.yaml` und `inventory-snapshot.sh` von Ihrem OneUptime in einen neuen Ordner auf einem Manager-Knoten herunter:

```bash
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/otel-collector-config.yaml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/inventory-snapshot.sh
chmod +x inventory-snapshot.sh
```

Legen Sie daneben eine Datei `.env` an. Sie enthält den Ingestion-Schlüssel; schützen Sie sie daher mit `chmod 600 .env`:

```bash title=".env"
ONEUPTIME_URL=https://oneuptime.com
ONEUPTIME_INGESTION_KEY=your-telemetry-ingestion-key
DOCKER_SWARM_CLUSTER_NAME=my-swarm
```

Fügen Sie der Datei den Namen des Knotens hinzu. Der Collector versieht die Container-Metriken des Knotens damit:

```bash
echo "DOCKER_SWARM_NODE_NAME=$(docker info --format '{{.Name}}')" >> .env
```

Starten Sie den Agent:

```bash
docker compose up -d
```
:::

### Prüfen, ob der Agent läuft

```bash
docker compose ps
docker compose logs --tail 50 oneuptime-docker-swarm-agent oneuptime-docker-swarm-inventory
```

`docker compose ps` listet drei Container auf: den Collector (`oneuptime-docker-swarm-agent`), den Inventar-Poller (`oneuptime-docker-swarm-inventory`) und den KI-Agent (`oneuptime-docker-swarm-ai-agent`).

### Den Cluster in OneUptime finden

Öffnen Sie **Produkte → Infrastruktur → Docker Swarm → Alle Cluster**. Der Cluster erscheint innerhalb weniger Minuten, und seine Seiten **Knoten**, **Dienste**, **Aufgaben**, **Stacks**, **Netzwerke**, **Geheimnisse**, **Konfigurationen** und **Volumes** füllen sich nach dem ersten Inventar-Snapshot, innerhalb von 5 Minuten. Die Seite **Topologie** des Clusters zeichnet seine Stacks, Dienste, Aufgaben und Knoten als eine Karte: siehe [Topologie](/docs/telemetry/topology#die-eigene-karte-einer-ressource-öffnen).
:::

## Umgebungsvariablen

Das Installationsskript schreibt die ersten vier nach `/opt/oneuptime-docker-swarm-agent/.env`; eine Docker-Compose-Installation liest sie aus der `.env` neben `docker-compose.yml`. Fügen Sie dort eine davon hinzu oder ändern Sie sie, und führen Sie dann in diesem Ordner `docker compose up -d` aus.

| Variable | Erforderlich | Beschreibung |
| --- | --- | --- |
| `ONEUPTIME_URL` | Ja | Ihre OneUptime-URL, etwa `https://oneuptime.com` oder Ihre selbst gehostete Instanz. Verwenden Sie `http://` und ihren Port, wenn die Instanz nur HTTP spricht. |
| `ONEUPTIME_INGESTION_KEY` | Ja | Der Ingestion-Schlüssel aus **Projekteinstellungen → Telemetrie & APM → Ingestion-Schlüssel**. |
| `DOCKER_SWARM_CLUSTER_NAME` | Nein | Der Name des Clusters in OneUptime und der Schlüssel, über den die Daten jedes Knotens zusammenfinden: an alles als Ressourcenattribut `docker.swarm.cluster.name` gehängt. Halten Sie ihn stabil: Eine spätere Änderung registriert einen zweiten Cluster. Standard ist `docker-swarm`. |
| `DOCKER_SWARM_NODE_NAME` | Nein | Der Name des Knotens, an die Metriken und Logs seiner Container als Ressourcenattribut `docker.swarm.node.name` gehängt, nach dem ein [Docker-Swarm-Monitor](/docs/monitor/docker-swarm-monitor#monitor-einstellungen) filtert. Das Installationsskript setzt ihn auf den Hostnamen des Knotens, wie `docker node ls` ihn anzeigt. Leer: Es wird kein Knotenname angehängt. |
| `DOCKER_INVENTORY_INTERVAL_SECONDS` | Nein | Wie oft der Inventar-Poller einen Snapshot erstellt, in Sekunden. Standard ist `300`. |
| `DOCKER_API_VERSION` | Nein | Die Version der Docker-Engine-API, die der Collector und der Inventar-Poller sprechen. Standardmäßig leer: Beide verwenden dann die eigene Version des Daemons, sodass jede Docker Engine ab 20.10 funktioniert. Setzen Sie sie nur, um eine Version festzulegen (siehe [Fehlerbehebung](#fehlerbehebung)). Der KI-Agent handelt sie aus, sofern Sie keine festlegen. |
| `ONEUPTIME_LOG_OPERATOR_1` bis `ONEUPTIME_LOG_OPERATOR_5` | Nein | Eigene Collector-Operators, je einer als JSON, für ein Log-Format, das der Agent nicht liest. Siehe [Ein eigenes Log-Format lesen](#ein-eigenes-log-format-lesen). |

Die eigenen Einstellungen des KI-Agents stehen unter [KI-Agent](#ki-agent).

## Was der Agent erfasst

| Signal | Quelle | Wo es erscheint |
| --- | --- | --- |
| Die Knoten, Dienste, Tasks, Stacks, Netzwerke, Secrets, Configs und Volumes | Der Inventar-Poller, aus der API des Swarm-Managers | Die Listen und Detailseiten des Clusters |
| Cluster-Zählwerte (bereite Knoten, laufende Tasks, Dienste, Stacks, …) | Derselbe Snapshot | Die Zähl-Chips der Übersicht und die Badges im Seitenmenü |
| Die Bereitschaft jedes Knotens und die Replikate jedes Dienstes, jede Minute | Der Inventar-Poller, als die Metriken `docker.swarm.node.ready`, `docker.swarm.service.replicas.desired` und `docker.swarm.service.replicas.running` | Die Warnungen Node Not Ready und Service Replicas Mismatch, und die Seite **Metriken** |
| CPU, Speicher, Prozessanzahl und Laufzeit der Container | Der Receiver `docker_stats` | Die Seite **Metriken** |
| stdout- und stderr-Logs der Container | Der Receiver `filelog` | Die Seite **Protokolle** |

Die Metriken jedes Tasks tragen die Identität seines Containers, die der Receiver `docker_stats` hinzufügt (`container.name`, `container.image.name`, `container.id` und `container.runtime=docker`), seinen Dienst und die ID seines Knotens, die der Collector aus den Labels übernimmt, die Swarm an den Task hängt (`docker.swarm.service.name` und `docker.swarm.node.id`), und den Namen seines Knotens aus `DOCKER_SWARM_NODE_NAME` (`docker.swarm.node.name`). [Docker-Swarm-Monitore](/docs/monitor/docker-swarm-monitor#monitor-einstellungen) filtern danach.

### Was ihn vom Docker-Agent unterscheidet

Der [Docker-Agent](/docs/telemetry/docker-host) bildet einen einzelnen Host ab und hängt `host.name` an alles an. Der Docker-Swarm-Agent hängt mit Absicht `docker.swarm.cluster.name` an und nie `host.name`: OneUptime ordnet die Daten dann dem Swarm-Cluster zu, statt jeden Knoten als eigenen Host zu registrieren.

## Was die Seiten des Clusters zeigen

Die Seiten des Clusters lesen dasselbe Inventar und beurteilen es nach Dockers eigenen Regeln, wie `docker node ls` und `docker service ls` es tun, sodass die Übersicht, die Listen und die eigene Seite eines Knotens, Dienstes oder Tasks immer übereinstimmen:

- **Übersicht**: die Gesundheit des Swarms, und **Erfordert Aufmerksamkeit**: was kaputt ist oder einen Blick braucht, das Dringendste zuerst, jeweils mit dem Grund und Dockers eigenem Fehler. Ein ausgefallener Knoten, ein Manager, den die anderen nicht erreichen, ein Swarm, der kurz davor ist, die Mehrheit seiner Manager zu verlieren, ein Dienst, von dem kein Replikat läuft oder dem Replikate fehlen, ein Rolling Update, das pausiert oder zurückgesetzt wurde, Tasks, die immer wieder fehlschlagen. Darunter jeder Knoten auf einen Blick.
- **Knoten**, **Dienste** und **Aufgaben**: der Zustand jeder Zeile in denselben Worten und Farben, mit dem Grund.
- Die eigene Seite eines Knotens, Dienstes oder Tasks: was daran einen Blick braucht, seine Tasks, was daran offen ist, die Warnungen, die ihn überwachen, mit einem Schritt, sie einzuschalten, und was Docker darüber meldet.

## Den Cluster mit Projekt-Labels versehen

Ein Ressourcenattribut, das mit `oneuptime.label.` beginnt, wird zu einem Projekt-Label am Cluster: `oneuptime.label.<dimension>=<value>` ist das Label `<dimension>:<value>`. Fügen Sie die Attribute dem Processor `resource` in `otel-collector-config.yaml` hinzu, neben `docker.swarm.cluster.name`:

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

Der Collector liest seine Konfiguration nur beim Start: Führen Sie `docker compose restart oneuptime-docker-swarm-agent` aus. Der Cluster zeigt dann die Labels `team:platform` und `env:production`. Labels werden ohne Rücksicht auf Groß- und Kleinschreibung verglichen, daher wird ein vorhandenes Label `Production` wiederverwendet statt dupliziert, und der Agent entfernt nie ein Label, das jemand in OneUptime hinzugefügt hat.

## Ein eigenes Log-Format lesen

Der Agent liest die Stufen der Formate, die die meisten Programme schreiben. Für ein Format, das er nicht liest, etwa ein hauseigenes, geben Sie ihm bis zu fünf eigene Collector-Operators, jeden als JSON in `ONEUPTIME_LOG_OPERATOR_1` bis `ONEUPTIME_LOG_OPERATOR_5`. Sie laufen auf jeder Container-Logzeile, nachdem der Agent ihren Container und Stream gelesen hat, und bevor er die Stufe der Zeile liest. Um die Stufe einer Zeile zu setzen, schreiben Sie sie nach `attributes.severity_text`, als ein Wort, das der Agent liest, etwa `ERROR`, `warn` oder `critical`, und geben Sie die Zeile an `severity-router` weiter, den ersten Schritt des Agents. Ein Operator, der den Schweregrad selbst setzt, etwa ein `severity_parser`, wird überschrieben: Der Agent liest die Stufe jeder Zeile nach Ihren Operators.

Für Zeilen wie `<<E>> payment failed`, deren Buchstabe die Stufe ist, führen Sie das Installationsskript mit gesetztem Operator aus:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
sh install.sh
```

Das Skript schreibt jeden Operator in einfachen Anführungszeichen in `.env` und prüft sie mit dem eigenen `validate` des Collectors, bevor es Ihre vorhandene `.env` ersetzt. Lehnt der Collector sie ab, bricht das Skript mit der Meldung des Collectors ab, und der Agent läuft mit dem weiter, was er hatte. Ein Operator, der in `.env` steht, bleibt dort, wenn Sie das Skript erneut ohne ihn ausführen; einer, der ein einfaches Anführungszeichen enthält, wird abgelehnt, da `.env` ihn nicht aufnehmen kann.

Mit Docker Compose tragen Sie sie in die `.env` neben `docker-compose.yml` ein, jeden Wert in einfachen Anführungszeichen, und führen `docker compose up -d` aus. Der Dienst `oneuptime-docker-swarm-agent-config-check` führt zuerst dieselbe Prüfung aus, und der Agent startet nur, wenn sie erfolgreich ist.

[Kubernetes-Agent](/docs/telemetry/kubernetes-agent#ein-eigenes-log-format-lesen) erklärt die Operators des Beispiels, die auch der Kubernetes-Agent annimmt.

## Als systemd-Dienst ausführen

Um den Agent mit dem Knoten zu starten und bei einem Fehler neu zu starten, installieren Sie seine systemd-Unit. Sie geht davon aus, dass der Agent in `/opt/oneuptime-docker-swarm-agent` liegt, wo das Installationsskript ihn ablegt:

```bash
sudo curl -fsSL https://oneuptime.com/install/docker-swarm-agent/systemd/oneuptime-docker-swarm-agent.service -o /etc/systemd/system/oneuptime-docker-swarm-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-docker-swarm-agent
```

## Agent aktualisieren

Der Agent meldet die Version seiner Dateien: das Collector-Release, das sie ausführen, dessen letzte Zahl steigt, wann immer OneUptime die Dateien ändert und nicht den Collector. Ist sie älter als die Version, die dieses OneUptime-Release ausliefert, erscheint in der **Übersicht** des Clusters ein Warnzeichen neben der Version des Agents. Wählen Sie es aus, um diese Befehle zu sehen.

Führen Sie das Installationsskript erneut auf dem Manager-Knoten aus und beantworten Sie seine Fragen mit derselben URL, demselben Schlüssel und demselben Clusternamen. Es lädt die neuesten Dateien herunter, zieht die Images und startet den Agent neu:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

Das Skript schreibt `.env` aus Ihren Antworten neu. Es behält nur die Ziellisten des KI-Agents, das, was die KI tun darf (`ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`), und Ihre Log-Operators (`ONEUPTIME_LOG_OPERATOR_1` bis `ONEUPTIME_LOG_OPERATOR_5`): Fügen Sie jede Variable, die Sie selbst gesetzt haben, wieder hinzu, etwa `DOCKER_API_VERSION`. Haben Sie KI-Korrekturen eingeschaltet? Führen Sie es als `ONEUPTIME_AI_ALLOW_WRITES=true sh install.sh` aus, damit sie eingeschaltet bleiben. Haben Sie den KI-Agent weggelassen? Übergeben Sie erneut `--no-ai-agent`.

Laden Sie mit Docker Compose die drei Dateien im Ordner des Agents erneut herunter (und nehmen Sie Ihre Änderungen an `docker-compose.yml` erneut vor), ziehen Sie dann die Images und starten Sie neu:

```bash
docker compose pull
docker compose up -d --force-recreate
```

Die Collector-Version ist in den Dateien festgelegt; ein Pull allein bringt den Agent daher nicht voran.

## Agent deinstallieren

```bash
cd /opt/oneuptime-docker-swarm-agent
docker compose down
```

## KI-Agent

Die `docker-compose.yml` des Swarms (und `install.sh`) führt außerdem den **Docker-Swarm-KI-Agent** aus: einen dritten Container, `oneuptime-docker-swarm-ai-agent` (Image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`), der die lesenden `docker`-Befehle ausführt, um die OneUptime AI bittet, während sie einen Vorfall oder eine Warnung auf diesem Cluster untersucht — `docker node ls`, `docker service ps web --no-trunc`, `docker service logs --tail 200 web` — und, nur wenn Sie es erlauben, Korrekturen anwendet, etwa einen rollierenden Neustart eines benannten Dienstes. Er liest dieselben `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY` und `DOCKER_SWARM_CLUSTER_NAME` wie der Collector, bedient also genau diesen Cluster, und erscheint in OneUptime auf der Seite **KI → KI-Agent** des Clusters.

- **KI-Untersuchungen sind standardmäßig aktiviert.** Sobald der Agent verbunden ist, untersucht OneUptime AI Vorfälle und Warnungen auf diesem Cluster mit ihm, und die **Übersicht** des Clusters zeigt den Status des Agents an. Zum Beenden setzen Sie `ONEUPTIME_AI_INVESTIGATION=false` dort, wo der Agent läuft (**Ändern** unter **Was die KI tun darf** auf der Seite des KI-Agents zeigt, wie), oder lassen den Agent weg.
- Wie der Inventar-Poller **muss er auf einem Manager-Knoten laufen**: Befehle für Knoten, Dienste und Tasks gibt es nur auf Managern. Auf einem Worker führt er nichts aus und registriert sich nicht für den Cluster, bis der Knoten ein Manager ist (sein `/status` sagt, warum). Führen Sie einen pro Cluster aus.
- Er ist **schreibgeschützt**, sofern Sie nicht `ONEUPTIME_AI_ALLOW_WRITES=true` in `.env` setzen und `docker compose up -d` ausführen (oder `install.sh` damit ausführen; das Installationsskript schreibt `ONEUPTIME_AI_ALLOW_WRITES`, `ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`, `ONEUPTIME_AI_WRITE_TARGETS` und `ONEUPTIME_AI_PROTECTED_TARGETS` aus seiner Umgebung in `.env`, und ein erneuter Lauf behält für die letzten vier, was `.env` bereits enthält, sofern Sie die Variable nicht übergeben, auch leer); `ONEUPTIME_AI_WRITE_TARGETS` (Globs für Dienst- und Knotennamen, zum Beispiel `web_*,api_*`) begrenzt, was eine Korrektur antasten darf. `ONEUPTIME_AI_FIXES` in derselben `.env` legt fest, wie Korrekturen ablaufen — `ask-for-approval` (ein Mensch genehmigt jede), `automatic` oder `bypass-approval` —, und die Seite des KI-Agents zeigt es schreibgeschützt an ([Was die KI tun darf, vom Agent festgelegt](/docs/ai/infrastructure-ai-agents#was-die-ki-tun-darf-vom-agenten-festgelegt)). Einen Knoten zu leeren braucht immer die Genehmigung eines Menschen, unabhängig vom Modus.
- Er läuft als root mit eingehängtem Docker-Socket, weil der Socket root gehört — und auf einem Manager kontrolliert, wer den Socket benutzen kann, den ganzen Swarm, ob `:ro` oder nicht. Die Befehlsrichtlinie des Agents ist die Grenze: Er erstellt oder entfernt nie Dienste oder Stacks, rührt nie Secrets oder Configs an und ändert nie sich selbst, den Collector, den Inventar-Poller oder irgendetwas in `ONEUPTIME_AI_PROTECTED_TARGETS` (Globs für Dienst- und Knotennamen).
- `install.sh --no-ai-agent` lässt ihn weg, oder löschen Sie den Dienst `oneuptime-docker-swarm-ai-agent` aus `docker-compose.yml`.

Was er ausführen darf, wie Korrekturen funktionieren und wie Sie Fehler beheben: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#docker-swarm-cluster).

## Fehlerbehebung

:::details Zuerst das Diagnoseskript ausführen
Der Agent bringt ein Skript mit, [`troubleshoot.sh`](https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh), das die ganze Kette prüft: die Container, ob der Inventar-Poller auf einem Manager läuft (`docker node ls`), die Snapshot-Datei, den an alles gehängten Clusternamen, die Form des Tokens, die eigenen Metriken des Collectors und ob OneUptime den Ingestion-Schlüssel akzeptiert. Diese letzte Prüfung zählt am meisten. OneUptime lehnt einen falschen Schlüssel mit `401` ab (`422` für einen deaktivierten Schlüssel oder einen Browser-Schlüssel), und der Collector protokolliert das als eine Zeile `Exporting failed` pro Batch, die leicht zu übersehen ist. Das Skript fragt `GET <url>/otlp/v1/validate` ab, um direkt `200` (gültig) oder `401` (ungültig) zu erhalten. Führen Sie es auf dem Manager-Knoten aus:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-docker-swarm-agent
```
:::

:::details Der Cluster erscheint nie
Führen Sie zuerst das Diagnoseskript aus. Lesen Sie andernfalls die Logs des Collectors (`docker compose logs oneuptime-docker-swarm-agent`), prüfen Sie, ob `ONEUPTIME_INGESTION_KEY` und `ONEUPTIME_URL` in `.env` stimmen und ob der Knoten Ihre OneUptime-URL erreicht.
:::

:::details Es erscheint kein Inventar
Prüfen Sie, ob der Inventar-Poller auf einem Manager läuft: `docker node ls` muss dort gelingen. Suchen Sie dann in seinen Logs nach Zeilen `failed to emit ...`: `docker compose logs oneuptime-docker-swarm-inventory`.
:::

:::details Der Cluster springt auf getrennt
Ein Cluster wird als getrennt angezeigt, wenn OneUptime 15 Minuten lang nichts von ihm empfangen hat; OneUptime prüft alle 5 Minuten, und Zeit, in der es selbst keine Daten empfing, zählt nicht. Sorgen Sie dafür, dass der Collector-Container läuft: `docker compose ps` zeigt ihn.
:::

:::details Der Collector beendet sich mit "client version is too new"
Die Logs des Collectors zeigen:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

Die höchste API-Version des Daemons liegt unter der, die der Collector angefragt hat (Docker Engine 20.10 endet bei `1.41`), daher kann der Receiver `docker_stats` nicht starten, und der Container startet in einer Schleife neu. Der Collector handelt die Version mit dem Daemon aus, sofern `DOCKER_API_VERSION` keine vorgibt, und Agent-Dateien, die älter als Version 0.161.2 sind, legten `1.44` fest. [Aktualisieren Sie den Agent](#agent-aktualisieren) und entfernen Sie jede `DOCKER_API_VERSION` mit einer Version aus `.env` (oder setzen Sie sie leer, `DOCKER_API_VERSION=`), auf jedem Knoten, auf dem der Agent läuft.

Um dennoch eine Version festzulegen, gehen Sie nicht über die höchste Version des Daemons hinaus:

```bash
docker version --format '{{ .Server.APIVersion }}'
```

Setzen Sie `DOCKER_API_VERSION` in `.env` auf diesen Wert und führen Sie `docker compose up -d` auf jedem Knoten aus, auf dem der Agent läuft. Neuere Daemons bedienen weiterhin ältere API-Versionen, daher funktioniert die Einstellung auch nach einem Docker-Upgrade weiter.
:::

:::details Der Cluster erscheint unter dem falschen Namen
Der Name des Clusters kommt aus `DOCKER_SWARM_CLUSTER_NAME`. Ändern Sie ihn in `.env` und führen Sie `docker compose up -d` aus: Ein neuer Name registriert einen neuen Cluster, statt den alten umzubenennen.
:::

:::details Task-CPU ist eine flache Linie
Eine ältere `otel-collector-config.yaml` sendet den eigenen CPU-Wert des Receivers `docker_stats`. Seit Collector 0.150.0 berechnet der Receiver ihn aus einem einzigen Stats-Messwert: die gesamte CPU, die ein Container seit seinem Start verbraucht hat, geteilt durch die gesamte CPU, die der Knoten seit seinem Booten verbraucht hat. Die Linie bewegt sich kaum und folgt der Last nicht, `container.cpu.usage.total` dagegen schon. Ein solcher Agent meldet Version 0.161.0 oder älter, daher erscheint ein Warnzeichen neben seiner Version: Laden Sie die Dateien des Agenten erneut herunter, wie [Agent aktualisieren](#agent-aktualisieren) zeigt. Ab seinem zweiten Messwert sendet der Collector dann die CPU, die jeder Container in jedem 30-Sekunden-Intervall verbraucht hat. Bereits gespeicherte Messwerte bleiben, wie sie waren.
:::

:::details Das Inventar ändert sich nicht mehr
Dateien des Agents vor Version 0.161.3 begannen jeden Snapshot mit denselben Bytes, sodass der Collector den neuen Snapshot eines ruhigen Swarms für einen hielt, den er schon gelesen hatte: Die Listen des Clusters änderten sich nicht mehr und leerten sich 15 Minuten nach dem Start des Agents. [Aktualisieren Sie den Agent](#agent-aktualisieren) auf dem Manager, auf dem der Inventar-Poller läuft.
:::

## Nächste Schritte

:::cards
- [Docker-Swarm-Überwachung](/docs/monitor/docker-swarm-monitor): Alarmieren bei Knoten, Diensten, Tasks und Containern.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Was der Docker-Swarm-KI-Agent ausführen darf und wie Korrekturen funktionieren.
- [Docker-Agent](/docs/telemetry/docker-host): Stattdessen einen einzelnen Docker-Host überwachen.
:::
