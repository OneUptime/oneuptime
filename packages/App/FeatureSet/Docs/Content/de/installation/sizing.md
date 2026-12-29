# Dimensionierung & Kapazitätsplanung

Planen Sie CPU, Arbeitsspeicher und Festplatte für ein selbst gehostetes OneUptime auf Kubernetes mit dem [Helm-Chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime). Dimensionieren Sie die drei Datenspeicher – **ClickHouse**, **PostgreSQL** und **Valkey** – und die Anwendung getrennt, beginnen Sie mit einer der Stufen unten und passen Sie an, sobald Sie echte Zahlen haben.

> [!IMPORTANT]
> Die Standardwerte des Charts sind keine Produktionsdimensionierung. Ohne `scale`-Profil fordern die Dienste, die es ausführt, **wenig CPU und Speicher** an, insgesamt etwa 2 CPUs und 4 GiB, und PostgreSQL und ClickHouse erhalten kein Speicherlimit und kleine Volumes von **25 Gi**, damit sich das Chart auf jedem Cluster installieren lässt. Für alles, was über einen Test hinausgeht, setzen Sie das `scale`-Profil und die Volumes, die die [Startstufen](#startstufen) für Ihre Telemetrie angeben.

Sie nutzen stattdessen die Docker-Compose-Installation auf einem einzelnen Server? Deren Dimensionierung ist einfacher: Siehe die [Anforderungen](/docs/installation/docker-compose#anforderungen) (empfohlen sind 16 GB Arbeitsspeicher, 8 Kerne und 400 GB Festplatte).

:::cards
- [Was jeden Datenspeicher wachsen lässt](#was-jeden-datenspeicher-wachsen-lässt): Drei Speicher, die mit drei verschiedenen Dingen wachsen.
- [Startstufen](#startstufen): Das `scale`-Profil und die Volumes für Ihre Telemetrie.
- [Hochverfügbarkeit](#hochverfügbarkeit): Replikate und Failover für jeden Datenspeicher.
- [Aufbewahrung](#aufbewahrung-und-ihr-einfluss-auf-den-speicher): Die Einstellung, die Ihren Speicherbedarf vervielfacht.
:::

## Ihre Installation dimensionieren

:::steps
1. Ermitteln Sie, wie viel Telemetrie Sie senden: die GB an Logs, Metriken und Traces pro Tag. Messen Sie sie nach Möglichkeit an einer kleinen Installation.
2. Legen Sie fest, wie viele Tage Sie sie aufbewahren. Die Aufbewahrung vervielfacht den Festplattenbedarf von ClickHouse (siehe [Aufbewahrung](#aufbewahrung-und-ihr-einfluss-auf-den-speicher)).
3. Berechnen Sie den Festplattenbedarf von ClickHouse mit der [Speicherformel](#speicherformel), dann den von PostgreSQL und Valkey aus deren eigenen Abschnitten.
4. Suchen Sie Ihre Telemetrie und Aufbewahrung in den [Startstufen](#startstufen), und setzen Sie das `scale`-Profil und die Volumes, die sie angeben, in Ihren Helm-Values.
5. Schalten Sie [Hochverfügbarkeit](#hochverfügbarkeit) für die Datenspeicher ein, die sie brauchen, beobachten Sie dann die tatsächliche Nutzung und passen Sie an.
:::

## Was jeden Datenspeicher wachsen lässt

OneUptime braucht in der Produktion drei Datenspeicher. Jeder wächst mit etwas anderem, also dimensionieren Sie sie unabhängig voneinander.

```mermaid title="Womit jeder Datenspeicher wächst"
flowchart TB
    Tel["Logs, Metriken,<br/>Traces"] -->|"Ingest-Rate ×<br/>Aufbewahrung"| CH[("ClickHouse")]
    State["Monitore,<br/>Vorfälle,<br/>Benutzer, Job-<br/>Warteschlangen"] -->|"Anzahl der<br/>Objekte, Verlauf<br/>und Jobs"| PG[("PostgreSQL")]
    Work["Cache, Zähler,<br/>Sperren"] -->|"Aktivität"| VK[("Valkey")]
```

| Datenspeicher | Was er speichert | Was seine Größe bestimmt |
| --- | --- | --- |
| **ClickHouse** | Die gesamte Telemetrie – Logs, Metriken, Traces, Exceptions, Profile | Telemetrie: **Ingest-Rate × Aufbewahrung**. Das sind rund 95 % Ihres Speichers und der größte Kostenfaktor. |
| **PostgreSQL** | Konfiguration und Zustand – Monitore, Vorfälle, Alerts, Benutzer, Teams, Projekte, Workflows, Statusseiten, Dashboards. Die Warteschlangen der Hintergrundjobs | **Anzahl der Objekte und Verlauf**, nicht das Telemetrievolumen. Wächst langsam. Seine Schreibvorgänge wachsen mit den Jobs. |
| **Valkey** | Cache, Zähler, Sperren und Live-Aktualisierungen | **Aktivität**: gleichzeitige Anfragen, Anmeldungen und geöffnete Seiten. Speichergebunden und bescheiden. Keine maßgebliche Datenquelle. |

OneUptime braucht für den Betrieb nie einen Objektspeicher (S3, MinIO). Mit dem Helm-Chart kann ClickHouse ältere Telemetrie in einem eigenen S3-, GCS- oder Azure-Bucket aufbewahren, als seine kalte Stufe: siehe [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Auch Backups in einen Objektspeicher brauchen einen Bucket: das Barman-Cloud-Plugin für CloudNativePG oder [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) für ClickHouse. Das eigene CloudNativePG-Backup des Charts (`postgresOperator.cnpg.backup`) erstellt Volume-Snapshots und braucht keinen Objektspeicher. CloudNativePG löscht alte Snapshots nie: Bereinigen Sie sie selbst, sonst wachsen sie immer weiter.

## ClickHouse – der wichtigste Faktor

Fast Ihr gesamter Speicher und ein großer Teil Ihres Arbeitsspeichers gehen an ClickHouse, weil jede Logzeile, jeder Metrikpunkt, jeder Trace-Span und jede Exception dort liegt.

### Speicherformel

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

Der zusätzliche Tag liegt vor der Löschung um jede Mitternacht noch auf dem Datenträger (siehe [Aufbewahrung](#aufbewahrung-und-ihr-einfluss-auf-den-speicher)). Die Komprimierung hängt vom Signal ab; die [Startstufen](#startstufen) rechnen mit 3, einer Mischung aus Logs und Metriken:

| Signal | Typische Komprimierung | Was sie verändert |
| --- | --- | --- |
| Logs | Etwa 5:1 | Logs lassen sich gut komprimieren. |
| Metriken | Etwa 2:1 | Eine hohe **Kardinalität** der Labels bläht Festplatte und Arbeitsspeicher schneller auf als das reine Volumen. Halten Sie die Kardinalität der Labels niedrig. |
| Traces | Dazwischen | Die Span-Attribute, die Sie senden. |

### Rechenbeispiel

Eine Flotte von **10 Clustern** mit je etwa 10 Knoten und 100 Pods, die auf INFO-Ebene loggen, erzeugt grob **50–150 GB Roh-Logs pro Cluster in 30 Tagen** (etwa 1,7–5 GB pro Tag und Cluster). Über die ganze Flotte, mit Metriken und Traces und nach der Komprimierung, planen Sie grob **5–15 GB komprimierte Telemetrie pro Tag** ein.

| Aufbewahrung | Ein Replikat | 2 Replikate + 30 % Reserve |
| --- | --- | --- |
| 30 Tage | ~150–450 GB | **~0,4–1,2 TB** |
| 90 Tage | ~0,45–1,35 TB | **~1,2–3,5 TB** |

Der Speicher wächst **linear mit der Aufbewahrung**: Ein Fenster von 90 Tagen kostet etwa dreimal so viel wie eines von 30 Tagen.

Sobald der Server läuft, zeigt **Admin Dashboard → OneUptime-Zustand → Kapazität**, wie voll der Datenträger von ClickHouse ist, seine letzten 30 Tage und wann er voll ist, und die Master-Admins erhalten eine E-Mail bei 80 % oder sobald er laut Prognose innerhalb von 14 Tagen voll ist, und erneut bei 90 %. Siehe [ClickHouse-Datenträger](/docs/self-hosted/clickhouse-disk).

### Arbeitsspeicher und Festplattentyp

- **Verwenden Sie NVMe oder SSD.** Telemetrie ist schreiblastig, mit Schüben von Aggregationslesezugriffen; ClickHouse auf drehenden Festplatten hat Mühe.
- **Geben Sie ClickHouse großzügig Arbeitsspeicher.** Aggregationsabfragen brauchen viel Arbeitsspeicher. Als Faustregel dimensionieren Sie den Arbeitsspeicher auf 25–50 % Ihrer _heißen_ (kürzlich abgefragten) komprimierten Daten, mit einer praktischen Untergrenze von 16 GB für jede echte Produktionsflotte.
- **Behalten Sie die Kardinalität der Metriken im Griff.** Sie ist der größte einzelne Hebel für Arbeitsspeicher und Festplatte von ClickHouse. Setzen Sie dort, wo Sie Metriken erfassen, Label-Konventionen mit niedriger Kardinalität durch und beobachten Sie die Zahl der aktiven Serien.

## PostgreSQL – Konfiguration und Zustand

PostgreSQL speichert Ihre Konfiguration und Ihren Betriebszustand, keine Telemetrie, deshalb wächst es langsam und bleibt neben ClickHouse klein. Selbst große Installationen liegen typischerweise im Bereich von einigen Dutzend GB. Das Standard-Volume von **25 Gi** genügt für kleine Installationen; planen Sie 50–100 GB für größere ein, mit Reserve für den Verlauf von Vorfällen und Alerts.

Es enthält auch die Warteschlangen der Hintergrundjobs von OneUptime: die Ergebnisse der Sonden, Bereitschaftsalarmierungen, Benachrichtigungen, Workflows und die geplanten Jobs. Jeder Job ist eine Zeile, die beim Einreihen geschrieben, bei der Übernahme durch einen Worker und an ihrem Ende geändert und später gelöscht wird. Die Schreibvorgänge von PostgreSQL wachsen daher mit der Zahl der Prüfungen Ihrer Monitore: Legen Sie es auf eine SSD. Jeder Server, der die Warteschlangen abarbeitet, hält außerdem eine Verbindung offen, über die er von neuen Jobs erfährt. Solange die Worker mitkommen, brauchen die Warteschlangen wenig Platz, da jede nur ihre letzten beendeten Jobs behält. Geraten sie in Rückstand oder arbeitet kein Server eine Warteschlange ab, sammeln sich ihre Jobs auf der Festplatte von PostgreSQL, bis sie laufen: siehe [Wenn kein Server die Warteschlangen abarbeitet](/docs/self-hosted/architecture#wenn-kein-server-die-warteschlangen-abarbeitet).

Behobene Vorfälle und Warnungen bleiben, bis jedes Projekt wählt, wie lange es sie behält. Um alle Projekte an ein Limit zu binden, setzen Sie **Höchstens behalten** unter **Admin Dashboard → Einstellungen → Server → Datenaufbewahrung**: Siehe [Ein Limit für den ganzen Server](/docs/incidents/settings#ein-limit-für-den-ganzen-server).

Bei vielen Replikaten von App, Worker und Sonde können die Datenbankverbindungen vor dem Speicher knapp werden. Jeder Pod öffnet standardmäßig bis zu 50 Verbindungen, und das mitgelieferte PostgreSQL erlaubt 500. Genau dafür enthält das Chart den optionalen Connection-Pooler **PgBouncer** (`pgbouncer.enabled`): Schalten Sie ihn bei Installationen mit vielen Replikaten ein.

## Valkey – Cache, Zähler und Sperren

Die Cache-Schicht führt [Valkey](https://valkey.io) aus, den BSD-lizenzierten Fork von Redis 7.2, als Cache sowie für Zähler wie die der Ratenbegrenzungen, Sperren und Live-Aktualisierungen. Jeder Server mit Redis-Protokoll kann es ersetzen, und die Dimensionierung unten gilt in beiden Fällen. Es ist **speichergebunden**, und die Persistenz ist **standardmäßig aus**: Es ist keine maßgebliche Datenquelle und lässt sich neu aufbauen. Hintergrundjobs warten in PostgreSQL, ein Rückstau füllt es also nicht; 2–8 GB Arbeitsspeicher reichen für die meisten Installationen. Das Chart gibt ihm ein Speicher-Limit von 4 Gi und begrenzt seine Daten auf 75 % davon, 3 GiB (`valkey.maxmemory`), ab denen es Schreibvorgänge ablehnt. Seine Verdrängungsrichtlinie ist `noeviction`, also beobachten Sie seinen Arbeitsspeicher: Ist er voll, kann sich niemand anmelden.

## Rechenleistung der Anwendung

Neben den Datenspeichern dimensionieren Sie die zustandslosen Workloads. Bis Sie ihre `resources` festlegen, läuft jeder mit **kleinen Requests und einem Speicherlimit**: 4 Gi für die App, jede Sonde und ihren `browser-runner`, 3 Gi für die Worker und den Telemetry Writer und 2 Gi für das Ingress-Gateway, ohne CPU-Limit. Was Sie in den `resources` eines Workloads festlegen, ersetzt all das, legen Sie also seine Requests und sein Limit zusammen fest. Jeder läuft mit einem Replikat, außer dem Telemetry Writer, der zwei hat.

| Workload | Values-Schlüssel | Wächst mit |
| --- | --- | --- |
| App: Dashboard, API und Ingest | `app` | Benutzern, API-Aufrufen und eingehender Telemetrie |
| Worker, wenn von der App getrennt | `worker` | Telemetrie und Verarbeitung von Hintergrundjobs |
| Probes | `probes` | Der Zahl der aktiven Monitore |
| Ingress-Gateway | `nginx` | Dem Anfragevolumen |
| Telemetry Writer, wenn eingeschaltet | `telemetryWriter` | Nicht mit der Last: Er bündelt jeden Telemetrie-Insert in ClickHouse und wird daher nach dem dimensioniert, was ClickHouse verkraftet |

Das Speicherlimit seines Containers (`resources.limits.memory`) ist das Höchste, was jeder davon nutzen darf: Kubernetes beendet einen, der mehr braucht, und startet ihn neu. Erhöhen Sie das Limit, um ihm mehr Speicher zu geben. Keiner davon läuft noch mit Node.js: Es gibt keinen Heap zu bemessen, und `NODE_OPTIONS` ändert nichts.

Das Chart bringt **KEDA** mit, sodass App, Worker, Sonden und der globale Runner nach ihrem Warteschlangenrückstand skalieren können. Schalten Sie `keda.enabled` zusammen mit dem eigenen `keda.enabled` jedes Dienstes ein (zum Beispiel `app.keda.enabled`). Mit einem `scale`-Profil genügt `keda.enabled` allein für die Worker, die kritischen Worker, den Telemetry Writer und die Ingest-Schicht, die das Profil betreibt: Ihr eigenes `keda.enabled` ist anfangs nicht gesetzt, und `false` hält eine davon von KEDA fern. Auf einem Cluster ohne KEDA bringt dieselbe Installation es mit: Siehe die [KEDA-Anleitung](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md) des Charts. Dienste, die KEDA nicht verwaltet, können stattdessen einen CPU- oder Speicher-Autoscaler nutzen (`autoscaling`).

Für die Replikate der App müssen Sie keine Sticky Sessions einrichten. Eine Seite öffnet ihre Live-Updates als eine einzige WebSocket-Verbindung: eine Anfrage, nach der die Verbindung bei dem App-Pod bleibt, der sie beantwortet hat. In einem Netzwerk, das WebSockets blockiert, weicht der Browser auf HTTP-Long-Polling aus, dessen Anfragen alle denselben App-Pod erreichen müssen, und das Ingress-Gateway hält sie auf einem: Seine Antwort auf die erste setzt das Cookie `oneuptime_realtime_route`, das den App-Pod nennt, der geantwortet hat, und die späteren Anfragen der Seite gehen an diesen Pod, solange er läuft. Das geschieht über seine Verbindungspools zur App: Mit `nginx.upstreamKeepalive.enabled: false` schickt es jede Anfrage an irgendeinen App-Pod, und Long-Polling funktioniert nur mit einem App-Replikat. Wenn Ihr eigener Ingress-Controller die Anfragen anstelle des Gateways an die App schickt (`nginx.enabled: false`), richten Sie dort Cookie-Affinität für `/realtime` ein.

## Viele Monitore betreiben

Jeder Worker jeder Sonde fragt die App-Pods stapelweise nach den fälligen Monitoren, und jeder fällige Monitor geht an genau einen von ihnen. Alle Monitore mit einem Intervall von einer Minute werden zu Beginn jeder Minute gemeinsam fällig, daher zählt, wie schnell die Monitore einer ganzen Minute verteilt werden. Seltener geprüfte haben jeweils ihre eigene Minute in ihrem Intervall, sodass eine Minute nur einen Teil von ihnen bringt: siehe [Wann Sonden prüfen](/docs/monitor/criteria-and-statuses#wann-sonden-prüfen). Die Zahlen unten wurden davor gemessen, mit 39.700 Monitoren (28.200 jede Minute geprüft und 11.500 alle fünf Minuten, alle in derselben), auf einer Sonde mit 20 Replikaten, wobei jede Datenbankanweisung 50 oder 100 ms langsamer war als auf einer unbelasteten Maschine, wie auf einer ausgelasteten.

### Monitore in größeren Stapeln verteilen

Erhöhen Sie das Abruflimit jeder Sonde (`monitorFetchLimit` im Helm-Chart, sonst `PROBE_MONITOR_FETCH_LIMIT`) von 10 auf 50. Jede Anfrage verteilt dann fünfmal so viele Monitore zu etwa gleichen Kosten. Mit drei App-Pods und um 50 ms langsameren Anweisungen wurden die 28.200 Monitore jeder Minute innerhalb von 19 Sekunden verteilt, gegenüber 44 mit einem Limit von 10, und die 39.700, die alle fünf Minuten fällig werden, innerhalb von 19 Sekunden, gegenüber 57. Ein Sonden-Replikat führt dann bis zu Worker × Abruflimit Prüfungen gleichzeitig aus, 150 bei 3 Workern: Geben Sie ihm den Speicher dafür, oder fügen Sie Replikate hinzu.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### Das Scheduling-Limit auf seinem Standardwert lassen

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) legt fest, wie viele Sonden-Anfragen jeder App-Pod gleichzeitig ausführt: ein Fünftel seines Datenbank-Pools, 10 von 50. Jeder Pod hat sein eigenes Limit, also bringen App-Pods, die Sie hinzufügen, ihres mit. Mit allen 39.700 gleichzeitig fällig und um 100 ms langsameren Anweisungen bekam eine Sonde von einem App-Pod 313 Monitore pro Sekunde, von dreien 659 und von sechs 763, und ein Limit von 20 brachte 7 % mehr. Eine Sonde allein darf jeden Slot eines Pods nutzen, und Sonden, die konkurrieren, teilen sie gerecht. Test-Monitor-Läufe haben 2 eigene Slots, sodass ein Test eine Sonde innerhalb ihres Zehn-Sekunden-Takts erreicht, wie ausgelastet die Monitore auch sind. Erhöhen Sie das Limit nur, wenn Sonden-Anfragen immer wieder auf einen Slot warten, während die Datenbank noch Reserven hat, und erhöhen Sie den Datenbank-Pool des Pods mit ihm.

### Eine Sonde oder viele

Ordnen Sie jeden Monitor den Sonden zu, von denen aus er prüfen muss. Jeder fällige Monitor geht an ein Replikat seiner Sonde, wie viele Replikate auch gleichzeitig fragen, daher hält eine Sonde mit vielen Replikaten genauso gut Schritt wie viele Sonden. Wenn Monitore verspätet sind und keine Anfrage auf einen Slot wartet, reichen die Sonden nicht aus: Fügen Sie Replikate hinzu, oder lassen Sie KEDA jede Sonde nach ihren fälligen Monitoren skalieren.

### Nach dem skalieren, worauf Sonden warten

`/metrics/probe-scheduling` auf dem Port der App addiert die Sicht aller App-Pods auf die letzte Minute. Skalieren Sie die App-Pods mit KEDA nach dem `queueDepth` dieses Endpunkts, zusätzlich zu CPU und Speicher, und alarmieren Sie, wenn Monitore verspätet verteilt werden:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| Feld | Was es angibt |
| --- | --- |
| `queueDepth` | Sonden-Anfragen, die gerade auf einen Slot warten, auf allen App-Pods. Minutenlang über 0: App-Pods hinzufügen. |
| `slotWaitP95Ms` | Wie lange Anfragen auf einen Slot gewartet haben, auf dem am stärksten ausgelasteten App-Pod. |
| `refusalsPerMinute` | Sonden-Anfragen, die als ausgelastet beantwortet wurden. |
| `reconnectsAskedPerMinute` | Antworten, die die Verbindung einer Sonde gebeten haben, sich neu zu verbinden, damit ihre nächste Anfrage an einen anderen App-Pod gehen kann: einige pro Sekunde, solange ein App-Pod nicht hinterherkommt. Minutenlang über 0: App-Pods hinzufügen. |
| `dispatchLagP95Seconds` | Wie spät Monitore verteilt wurden, nach dem Moment, zu dem ihr Intervall sie fällig machte. Nahe an Ihrem kürzesten Intervall, während keine Anfrage wartet: Sonden-Replikate hinzufügen. |
| `monitorsLateByAnIntervalPerMinute` | Monitore, die ein ganzes Intervall zu spät verteilt wurden: Prüfungen, die ausgefallen sind. |
| `monitorTestWaitP95Seconds` | Wie lange Test-Monitor-Läufe auf eine Sonde gewartet haben. |

## Startstufen

Ermitteln Sie, wie viel Telemetrie Sie pro Tag senden und wie lange Sie sie aufbewahren, und setzen Sie dann das `scale`-Profil und die Volumes der Zeile in Ihren Helm-Values. Ein Volume mit dem Vermerk „vom Profil“ ist das, das das Profil einer neuen Installation gibt; die anderen setzen Sie selbst, als `clickhouse.persistence.size` und `postgresql.primary.persistence.size`. Die [Dimensionierungsseite](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) des Helm-Charts hat dieselbe Tabelle, mit allem, was jedes Profil ausführt.

| Telemetrie pro Tag, vor der Komprimierung | Aufbewahrt für | `scale` | ClickHouse-Volume | PostgreSQL-Volume | Pods fordern mindestens an | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Bis 7 GB | 15 Tage | `small` | 50Gi, vom Profil | 25Gi, vom Profil | 2,0 CPUs, 4,1 GiB | `docker-compose.yml` |
| Bis 7 GB | 30 Tage | `small` | 100Gi | 25Gi, vom Profil | 2,0 CPUs, 4,1 GiB | `docker-compose.yml` |
| Bis 30 GB | 15 Tage | `medium` | 200Gi, vom Profil | 100Gi, vom Profil | 9,9 CPUs, 19,8 GiB | `docker-compose.yml` und `docker-compose.scale.yml` |
| Bis 30 GB | 30 Tage | `medium` | 400Gi | 100Gi, vom Profil | 9,9 CPUs, 19,8 GiB | `docker-compose.yml` und `docker-compose.scale.yml` |
| Bis 30 GB | 90 Tage | `medium` | 1200Gi | 100Gi, vom Profil | 9,9 CPUs, 19,8 GiB | `docker-compose.yml` und `docker-compose.scale.yml` |
| Bis 100 GB | 30 Tage | `large` | 1Ti auf jedem von 2 Shards, vom Profil | 500Gi, vom Profil | 44,3 CPUs, 131,3 GiB | Keines |
| Bis 100 GB | 90 Tage | `large` | 2Ti auf jedem von 2 Shards | 500Gi, vom Profil | 44,3 CPUs, 131,3 GiB | Keines |
| Bis 400 GB | 90 Tage | `petabyte` | 4Ti auf jedem von 4 Shards, vom Profil | 2Ti, vom Profil | 119,0 CPUs, 348,0 GiB | Keines |

Die Volumes von ClickHouse stammen aus der [Speicherformel](#speicherformel), nicht aus einer gemessenen Installation: Beobachten Sie Ihren eigenen Datenträger und passen Sie an, wie [Messen, bevor Sie sich festlegen](#messen-bevor-sie-sich-festlegen) sagt. Die Zeilen `large` und `petabyte` brauchen bei einer neuen Installation `highAvailability: true`: Damit läuft ClickHouse auf dem Altinity-Operator, mit den Shards des Profils und zwei Replikaten von jedem. Deren Volumes gelten je Replikat, gesetzt als `clickhouseOperator.altinity.persistence.size`, und die von PostgreSQL als `postgresOperator.cnpg.persistence.size`.

Die Anforderungen sind das, was die Pods von OneUptime und die eingebauten Datenbanken bei ihrer geringsten Zahl an Pods anfordern, bevor das Autoscaling welche hinzufügt. Mit `highAvailability` betreiben die Operatoren die Datenbanken in mehr Pods, von denen jeder seine eigenen Ressourcen anfordert: drei PostgreSQL-Instanzen, zwei Replikate jedes ClickHouse-Shards und drei ClickHouse-Keeper-Knoten. Docker Compose führt alles auf einem Server aus und reicht daher bis `medium`, mit den Dateien, die die Zeile nennt (siehe [Docker Compose](/docs/installation/docker-compose)).

Ein Profil dimensioniert nur neue Volumes. Für eine Installation, die ihre Volumes schon hat, setzen Sie die größere Größe und führen `helm upgrade` aus: Das Chart vergrößert jedes Volume an Ort und Stelle, wo seine Storage-Klasse das erlaubt.

Jeder Pod, der Telemetrie annimmt, schreibt sie außerdem in ein Log auf der Festplatte seines Knotens, bis ClickHouse sie gespeichert hat. Haben die Knoten kleine oder langsame Festplatten, geben Sie diesem Log ein Volume: Setzen Sie `telemetryWal.volume` des Charts auf `claim`, mit einer schnelleren `telemetryWal.storageClass`, oder auf `memory`. Die [Konfigurationsseite](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log) des Charts vergleicht sie.

Diese Stufen dimensionieren das OneUptime-Backend. Den Agent, den Sie auf jedem überwachten Cluster installieren, behandelt die Seite [Kubernetes-Agent](/docs/telemetry/kubernetes-agent), die auch zeigt, wie Sie die gesendete Datenmenge verringern.

## Hochverfügbarkeit

Die eingebauten Datenspeicher des Charts laufen standardmäßig als **Einzelinstanzen**, unter jedem `scale`-Profil. Bei einer neuen Installation macht `highAvailability: true` PostgreSQL und ClickHouse mit einer einzigen Einstellung hochverfügbar:

| Datenspeicher | Für Hochverfügbarkeit |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` betreibt es auf dem mitgelieferten [CloudNativePG](https://cloudnative-pg.io)-Operator (`postgresOperator.cnpg.enabled`) mit **3 Instanzen** (`postgresOperator.cnpg.instances`): ein Primärserver und zwei Hot Standbys, mit automatischem Failover. |
| **ClickHouse** | `highAvailability: true` betreibt es auf dem mitgelieferten [Altinity](https://github.com/Altinity/clickhouse-operator)-Operator (`clickhouseOperator.altinity.enabled`) mit **2 oder mehr Replikaten pro Shard** (`clickhouseOperator.altinity.cluster.replicasCount`). Sein mitgelieferter ClickHouse Keeper läuft mit **3 Knoten** für das Quorum. Fügen Sie Shards hinzu (`shardsCount`), sobald Festplatte oder Arbeitsspeicher eines Knotens die Grenze sind. |
| **Valkey** | Das Chart repliziert Valkey nicht: Der Cache bleibt ein **einzelner Pod**. Für einen Cache mit Failover richten Sie OneUptime auf ein eigenes Redis oder Valkey mit Sentinel (`externalValkey.sentinel`) oder auf den primären Endpunkt eines verwalteten Dienstes (`externalValkey`), keinen im Cluster-Modus. |

> [!WARNING]
> `highAvailability: true` verschiebt keine Daten. Bei einer bestehenden Installation bleiben die Einzelinstanz-Datenbanken, wo sie sind, und die Installationshinweise geben das Upgrade aus, das jede davon auf ihren Operator verschiebt, wie es die Anleitungen des Charts beschreiben – für [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) und für [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). Einen der Operatoren selbst einzuschalten, würde eine neue, leere Datenbank starten, daher verweigert das Chart das, bis die Daten verschoben sind.

## Aufbewahrung und ihr Einfluss auf den Speicher

Die Aufbewahrung von Telemetrie ist eine **ClickHouse-TTL in Tagen**. Jede Edition hat den Standardwert des Projekts unter **Projekteinstellungen > Telemetrie & APM > Datenaufbewahrung** (**Standardaufbewahrung (Tage)**); ist nichts gesetzt, sind es 15 Tage. Die [Enterprise Edition](/docs/self-hosted/enterprise) ergänzt Überschreibungen: nach Signal (Logs, Traces, Metriken, Profile), nach Log-Schweregrad und Trace-Status sowie pro Dienst oder Ressource.

Logs, Metriken, Traces, Ausnahmen und Profile werden tageweise gelöscht, um die erste Mitternacht (Serverzeit von ClickHouse) nach dem Ende ihrer Aufbewahrung; so muss ClickHouse nicht jeden Tag davon alle paar Stunden neu schreiben, während er abläuft. Jede Aufbewahrung läuft für sich ab: Fehler-Traces, die 90 Tage aufbewahrt werden, halten den Rest der Traces ihres Tages nicht auf der Festplatte. Kurz vor Mitternacht liegt noch bis zu ein Tag mehr als das Aufbewahrungsfenster auf der Festplatte: Dimensionieren Sie Logs, Metriken, Traces, Ausnahmen und Profile für **Aufbewahrungstage + 1**.

Weil die Aufbewahrung den Speicher von ClickHouse vervielfacht, legen Sie sie fest, bevor Sie die Festplatte dimensionieren. Um ältere Telemetrie auf günstigerem Speicher aufzubewahren, kann das Helm-Chart sie in einen eigenen S3-, GCS- oder Azure-Bucket verschieben, wenn ClickHouse sein Volume füllt: siehe [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Für eine mehrjährige Aufbewahrung aus Compliance-Gründen verlängern Sie das Aufbewahrungsfenster und dimensionieren den Speicher von ClickHouse oder seinen Bucket passend, oder Sie exportieren in ein externes Archiv Ihrer Wahl.

## Messen, bevor Sie sich festlegen

Das Telemetrievolumen schwankt enorm je nach Ausführlichkeit der Anwendungslogs, Anzahl der Namespaces, Scrape-Intervall und danach, ob irgendwo DEBUG-Logging eingeschaltet ist. Betrachten Sie die Stufen oben als Ausgangspunkte: **Erfassen Sie mindestens vier Wochen lang Daten aus Ihrer Umgebung**, messen Sie die tatsächlichen GB pro Tag für jedes Signal und dimensionieren Sie dann Aufbewahrung und Speicher anhand echter Daten.

Sobald OneUptime läuft, misst **Admin-Dashboard → OneUptime-Zustand → Kapazität** das für Sie, unter **Kapazitätsplan**. Es addiert die Telemetrie, die jeder der letzten 30 Tage belegt hat, ermittelt, wo sich der Datenträger von ClickHouse einpendelt, und liest die Kapazitätsprüfungen. Die Stufen oben sagen, womit Sie anfangen, nicht, wie viel ein Profil höchstens aufnimmt. Der Plan richtet sich nur dort nach ihnen, wo kein Profil gewählt wurde; ein größeres nennt er, sobald auf dem Server etwas knapp ist: Eine Grenze ist fast erreicht, oder Telemetrie wird abgelehnt, weil sie schneller ankommt, als ClickHouse sie speichert. Er sagt, was er über welche Tage gemessen hat, und gibt die Änderung aus: auf Kubernetes ein `helm upgrade`, das `scale` setzt und, wenn das Volume von ClickHouse keinen Platz für das Anderthalbfache dessen hat, worauf sich seine Daten einpendeln, die Größe des Volumes; mit Docker Compose die Zeilen, die vor `npm start` in `config.env` hinzukommen.

## Nächste Schritte

:::cards
- [Docker Compose](/docs/installation/docker-compose): Anforderungen für eine Installation auf einem einzelnen Server.
- [Architektur selbst gehosteter Installationen](/docs/self-hosted/architecture): Wie die Komponenten zusammenspielen.
- [Kubernetes-Agent](/docs/telemetry/kubernetes-agent): Der Collector, der die Telemetrie eines Clusters sendet.
- [Enterprise Edition](/docs/self-hosted/enterprise): Überschreibungen der Aufbewahrung und die anderen Enterprise-Funktionen.
:::
