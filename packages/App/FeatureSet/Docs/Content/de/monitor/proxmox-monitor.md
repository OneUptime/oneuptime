# Proxmox-Überwachung

Ein Proxmox-Monitor überwacht einen Proxmox-VE-Cluster – seine Knoten, VMs und LXC-Container, seinen Speicher, seinen HA-Zustand, die Abdeckung durch Backup-Jobs und die Speicherreplikation – und meldet Ihnen, wenn ein Knoten offline geht, ein Gast stoppt oder der Speicher vollläuft. Er liest die `pve_*`-Metriken, die der OneUptime-Proxmox-Agent erfasst, es wird also nichts von außen geprüft.

:::cards
- [Den Monitor erstellen](#einen-proxmox-monitor-erstellen): Sechs Schritte im Dashboard.
- [Vorlagen](#fertige-warnungsvorlagen): Fünfzehn fertige Warnungen, ein Vorfall pro Knoten, Gast oder Volume, und zwei zu den eigenen Benachrichtigungen von Proxmox VE.
- [Ressourcenidentität](#ressourcenidentität): Wie Sie einen einzelnen Knoten, Gast oder ein Speicher-Volume ansprechen.
- [Metriken](#erfasste-metriken): Jede `pve_*`-Reihe, bei der der Monitor warnen kann.
:::

## So funktioniert es

Der OneUptime-Proxmox-Agent läuft auf einem Rechner, der die Proxmox-VE-API erreicht. Alle 30 Sekunden fragt er die Cluster-Kollektoren von prometheus-pve-exporter einmal und seine Knoten-Kollektoren einmal für jeden Knoten ab, versieht jede Reihe mit der Ressource, die sie beschreibt, und sendet die Metriken über OTLP an OneUptime, versehen mit dem Namen des Clusters, `proxmox.cluster.name`. Die ersten Daten registrieren den Cluster. Proxmox VE 9 und neuer kann Metriken stattdessen nativ übertragen, ohne dass etwas installiert werden muss; siehe [die native Übertragung](#die-native-übertragung-von-proxmox-ve).

Ein Proxmox-Monitor ist an einen Cluster gebunden. Jede Minute führt er seine Abfrage über die Metriken dieses Clusters aus und vergleicht das Ergebnis mit seinen Kriterien.

```mermaid title="Vom Proxmox-Cluster zum Vorfall"
flowchart TB
    subgraph site["Ihr Netzwerk"]
        direction LR
        pve["Proxmox-VE-API"] --> agent["OneUptime-<br/>Proxmox-Agent"]
    end
    agent -->|"pve-Metriken<br/>über OTLP"| oneuptime["OneUptime"]
    native["Native<br/>Übertragung von<br/>Proxmox VE 9"] -.->|"Alternative"| oneuptime
    oneuptime -->|"erste Daten"| registered["Cluster<br/>registriert"]
    oneuptime --> monitor["Proxmox-Monitor"]
    monitor -->|"jede Minute"| criteria{"Kriterien erfüllt?"}
    criteria -->|"ja"| incident["Vorfall<br/>oder Warnung"]
    criteria -->|"nein"| online["Monitor online"]
```

## Bevor Sie beginnen

- **Den Proxmox-Agent installieren** an einem Ort, der die Proxmox-VE-API erreicht, mit einem schreibgeschützten API-Token. Die [Anleitung zum Proxmox-Agent](/docs/telemetry/proxmox) behandelt das Token, die Installation und die native Übertragung.
- **Prüfen Sie, ob der Cluster registriert ist.** Er erscheint etwa eine Minute nach der ersten Abfrage unter **Produkte → Infrastruktur → Proxmox → Alle Cluster**, benannt nach dem `PROXMOX_CLUSTER_NAME` des Agents.

## Einen Proxmox-Monitor erstellen

:::steps
### Einen neuen Monitor beginnen

Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**.

### Proxmox wählen

Klicken Sie unter **Monitortyp** auf **Weitere Monitortypen** und wählen Sie **Proxmox** unter **Infrastruktur**, oder geben Sie `proxmox` in das Suchfeld ein. Geben Sie einen **Name** ein – er wird in den Titeln von Vorfällen und Warnungen verwendet – und klicken Sie auf **Weiter**.

### Den Cluster wählen

Wählen Sie unter **Proxmox-Monitor-Konfiguration** den Cluster aus **Proxmox-Cluster**. Jeder Cluster, der Daten gesendet hat, steht in der Liste. Nach der Auswahl zeigt eine Zeile unter dem Feld, ob Daten ankommen. **Proxmox-Cluster hinzufügen** öffnet Einrichtungsschritte mit Ihren bereits eingetragenen Schlüsseln, die auf die ersten Daten warten.

### Festlegen, was überwacht wird

Ein neuer Monitor beginnt mit **Cluster Stopped Reporting** unter **Worüber benachrichtigt wird**. So überwachen Sie etwas anderes:

- **Ändern** – wählen Sie eine andere [Vorlage](#fertige-warnungsvorlagen). Sie legt Metriken, Filter, Aggregation, Zeitbereich und Schwellenwerte fest und ersetzt die Kriterien weiter unten durch ihre eigenen. Den **Zeitbereich** können Sie weiterhin ändern.
- **Custom Metric** (unter **Weitere Felder**) – wählen Sie eine Metrik unter **Proxmox-Metrik** und legen Sie dann **Aggregation** und **Zeitbereich** fest. Die [Filter](#monitor-einstellungen) grenzen sie auf eine Art von Ressource oder auf eine einzelne Ressource ein.
- **Erweitert** (unter **Weitere Felder**) – bauen Sie unter **Metriken auswählen** selbst Abfragen und Formeln, zum Beispiel einen Speicherprozentsatz aus `pve_memory_usage_bytes / pve_memory_size_bytes`. Verwenden Sie **Gruppieren nach** `id`, um jede Ressource einzeln zu beurteilen.

### Die Kriterien prüfen

Öffnen Sie unter **Kriterien** jedes Kriterium und prüfen Sie seine **Metrik**, **Aggregation**, **Bedingung** und seinen **Schwellenwert**. Eine Vorlage füllt diese aus. Mit **Custom Metric** oder **Erweitert** beginnt der Monitor mit den [Standardkriterien](#standardkriterien), die nur bemerken, wenn die Metrik keine Daten sendet; legen Sie daher Ihren eigenen Schwellenwert fest.

### Den Monitor erstellen

Klicken Sie auf **Monitor erstellen**. OneUptime öffnet die Seite des Monitors und wertet ihn jede Minute aus. Vorfälle und Warnungen, die er auslöst, stehen auch auf den Seiten **Vorfälle** und **Warnungen** des Clusters.
:::

> [!TIP]
> Um mehrere Vorlagen auf einmal einzurichten, öffnen Sie den Cluster über **Produkte → Infrastruktur → Proxmox** und gehen Sie zu **Empfehlungen**. Wählen Sie die gewünschten Vorlagen, legen Sie fest, wer alarmiert wird, und OneUptime erstellt einen Monitor pro Vorlage.

## Monitor-Einstellungen

| Feld | Tab | Was es tut |
| --- | --- | --- |
| **Proxmox-Cluster** | Alle | Erforderlich. Beschränkt jede Abfrage auf `resource.proxmox.cluster.name`. |
| **Ressourcenbereich** | Custom Metric, Erweitert | Optional. **Knoten**, **Gast (VM / Container)**, **Speicher** oder **Cluster** – eine exakte Übereinstimmung mit `pve.scope`. |
| **PVE-ID** | Custom Metric, Erweitert | Optional. Exakte Übereinstimmung mit `pve.id`: ein Knotenname (`pve1`), eine VMID (`100`) oder `<node>/<storage>` (`pve1/local`). Kombinieren Sie sie mit einem Bereich, um eine einzelne Ressource anzusprechen. |
| **Knotenname** | Custom Metric, Erweitert | Optional. Nur die eigenen Reihen eines Knotens (`pve.scope = node` und `pve.id`). Er kann nicht die Gäste oder den Speicher auf diesem Knoten auswählen. |
| **Gast-ID** | Custom Metric, Erweitert | Optional. Exakte Übereinstimmung mit dem rohen Label `id`, etwa `qemu/100` oder `lxc/101`. Wenn gesetzt, werden die anderen Filter ignoriert. |
| **Proxmox-Metrik** | Custom Metric | Eine Metrik aus dem [Katalog](#erfasste-metriken). |
| **Aggregation** | Custom Metric | Wie Messwerte zusammengefasst werden: **Durchschnitt**, **Maximum**, **Minimum**, **Summe** oder **Anzahl**. Beginnt bei der üblichen Aggregation der Metrik. |
| **Zeitbereich** | Alle | Das gleitende Zeitfenster, das die Abfrage liest, von **Past 1 Minute** bis **Past 365 Days**. Ein neuer Monitor beginnt bei **Past 1 Minute**; Vorlagen legen ihr eigenes fest. |
| **Metriken auswählen** | Erweitert | Der Abfrage-Builder: **Metrik**, **Aggregieren nach**, **Nach Attributen filtern**, **Gruppieren nach**, dazu **Metrik hinzufügen** und **Formel hinzufügen**, um Abfragen zu kombinieren. |

## Ressourcenidentität

Jede Reihe trägt ein Datenpunkt-Label `id`, das die Proxmox-Ressource nennt, zu der sie gehört:

| Wert von `id` | Ressource |
| --- | --- |
| `node/<name>` | Ein Knoten des Clusters, zum Beispiel `node/pve1`. |
| `qemu/<vmid>` | Eine virtuelle QEMU-Maschine, zum Beispiel `qemu/100`. |
| `lxc/<vmid>` | Ein LXC-Container, zum Beispiel `lxc/101`. |
| `storage/<node>/<storage>` | Ein Speicher-Volume auf einem Knoten, zum Beispiel `storage/pve1/local`. |

Eine Ausnahme: Replikationsreihen (`pve_replication_*`) tragen die ID des Replikations-**Jobs** in `id` (zum Beispiel `100-0`). Die eigenen Reihen des Clusters, etwa das Quorum (`pve_up`) und `pve_not_backed_up_total`, tragen `cluster/<name>`.

Filter vergleichen auf Gleichheit, nicht auf ein Präfix; daher teilt der Agent `id` zusätzlich in drei Attribute auf, nach denen Sie filtern können. Die Vorlagen stützen sich darauf:

| Attribut | Werte | Für `qemu/100` |
| --- | --- | --- |
| `pve.scope` | `node`, `guest`, `storage`, `cluster` (`qemu` und `lxc` sind beide `guest`) | `guest` |
| `pve.type` | `node`, `qemu`, `lxc`, `storage` | `qemu` |
| `pve.id` | Alles nach dem ersten `/` von `id` (`pve1`, `100`, `pve1/local`) | `100` |

Filtern Sie nach `pve.scope` oder `pve.type` für eine Art von Ressource, nach `pve.id` oder `id` für eine einzelne Ressource, und gruppieren Sie nach `id`, um jede Ressource einzeln zu beurteilen.

## Fertige Warnungsvorlagen

Die Liste unter **Worüber benachrichtigt wird** bietet 15 Vorlagen. Jede baut einen vollständigen Monitor – Abfragen, Attributfilter, eine Gruppierung, ein Kriterium, das auslöst, und eines, das wiederherstellt. Die meisten gruppieren nach `id`, sodass jeder Knoten, Gast, jedes Volume und jeder Job einen eigenen Vorfall und eine eigene Warnung erhält. Die Schwellenwerte sind Ausgangswerte, die Sie anpassen können.

Vorlagen lesen die letzten 5 Minuten, sofern die Tabelle nichts anderes sagt. Ein Kriterium löst nur aus, wenn die Bedingung in jeder Minute seines Zeitfensters gilt, und ein Schwellenwert-Kriterium wird 10 % jenseits seines Schwellenwerts wiederhergestellt, damit ein Wert, der um die Grenze pendelt, nicht hin- und herspringt.

| Vorlage | Schweregrad | Überwacht | Löst aus, wenn | Wiederhergestellt, wenn |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Kritisch | `pve_up`, Count über den gesamten Cluster, letzte 10 Minuten | Keine Daten im gesamten Zeitfenster | Daten treffen wieder ein |
| Node Offline | Kritisch | `pve_up` für `pve.scope = node`, Min pro `id` | Unter 1 | Bei 1 |
| Guest Down | Warnung | `pve_up` und `pve_onboot_status` für `pve.scope = guest`, Min pro `id` | `pve_up` unter 1 liegt, während `pve_onboot_status` 1 ist | `pve_up` wieder bei 1 ist oder der Start beim Booten ausgeschaltet wird |
| Cluster Quorum at Risk | Kritisch | `pve_up` ÷ `pve_node_info` × 100 für `pve.scope = node` (beide Summe): der Anteil der Knoten, die online sind | 50 % oder weniger | Über 55 % |
| Node Restarted | Warnung | `pve_uptime_seconds` und `pve_up` für `pve.scope = node`, Min pro `id` | `pve_uptime_seconds` unter 900 (15 Minuten) liegt, während `pve_up` 1 ist | `pve_uptime_seconds` bei 990 oder mehr liegt oder `pve_up` 0 ist |
| High Node CPU Usage | Warnung | `pve_cpu_usage_ratio` für `pve.scope = node`, Avg pro `id` | Über 0,9 (90 % der Kerne des Knotens) | Bei oder unter 0,81 |
| High Node Memory Usage | Warnung | `pve_memory_usage_bytes` ÷ `pve_memory_size_bytes` × 100 für `pve.scope = node`, pro `id` | Über 85 % | Bei oder unter 76,5 % |
| High Guest CPU Usage | Warnung | `pve_cpu_usage_ratio` für `pve.scope = guest`, Avg pro `id`, letzte 15 Minuten | Über 0,95 (95 % seiner vCPUs) während aller 15 Minuten | Bei oder unter 0,855 |
| Storage Unavailable | Kritisch | `pve_up` für `pve.scope = storage`, Min pro `id` | Unter 1 | Bei 1 |
| Storage Near Full | Warnung | `pve_disk_usage_bytes` ÷ `pve_disk_size_bytes` × 100 für `pve.scope = storage`, pro `id` | Über 85 % | Bei oder unter 76,5 % |
| Container Root Disk Near Full | Warnung | Dasselbe Festplattenverhältnis für `pve.type = lxc`, pro `id` | Über 90 % | Bei oder unter 81 % |
| HA Resource in Error State | Kritisch | `pve_ha_state` für `state = error`, Max pro `id` | Über 0 | Bei 0 |
| Guest Not Backed Up | Warnung | `pve_not_backed_up_total`, Max (eine clusterweite Reihe) | Über 0 | Bei 0 |
| Backup Running Too Long | Warnung | `pve_lock_state` für `pve.scope = guest` und `state = backup`, Min pro `id`, letzte 6 Stunden | Über 0 | Bei 0 |
| Replication Failing | Kritisch | `pve_replication_failed_syncs`, Max pro `id` (die Job-ID) | Über 0 | Bei 0 |

**Schweregrad** ist die Bezeichnung, die die Auswahl anzeigt. Vorfall und Warnung, die eine Vorlage erstellt, beginnen mit dem schwersten Vorfall- und Warnungsschweregrad Ihres Projekts; ändern Sie sie in den Kriterien.

- **Cluster Stopped Reporting** löst aus, wenn zehn Minuten lang nichts vom Cluster eintrifft: Der Proxmox-Agent oder sein pve-exporter läuft nicht mehr, hat die Verbindung zu OneUptime verloren oder sein Token wurde widerrufen, die Proxmox-API antwortet ihm nicht mehr, oder jeder Knoten einer nativen Übertragung ist verstummt. Sobald wieder Daten eintreffen, wird sie aufgelöst. Bleiben die Daten aus, haben die anderen Vorlagen nichts zu vergleichen und behalten ihren letzten Status, daher ist es diese Vorlage, die Ihnen das meldet.
- **Die Ausfall-Vorlagen verwenden Minimum**, sodass eine einzige Abfrage, bei der die Ressource ausgefallen war, sie auslöst, statt von den Abfragen verdeckt zu werden, bei denen sie lief.
- **Guest Down** betrachtet nur Gäste, die beim Booten starten sollen: Stoppen Sie einen davon absichtlich, alarmiert er trotzdem, schalten Sie also zuerst seinen Start beim Booten ab.
- **Cluster Quorum at Risk** zählt die Knoten, die online sind. pve-exporter meldet das Quorum auch selbst, als `pve_up` für `cluster/<name>`: 1, solange der Cluster ein Quorum hat.
- **Node Restarted** löst für einen Knoten aus, der läuft, aber erst seit weniger als 15 Minuten: Er wurde neu gestartet oder ist abgestürzt und wieder hochgekommen. Sie wird aufgelöst, sobald der Knoten 16,5 Minuten läuft, 10 % jenseits des Schwellenwerts; ein ausgefallener Knoten löst stattdessen **Node Offline** aus.
- **High Guest CPU Usage** ist höher und langsamer als die Knotenvorlage: Ein Gast soll seine vCPUs nutzen, daher alarmiert nur einer, der nie herunterkommt.
- **Verhältnisformeln** nehmen auf beiden Seiten die **Summe**. Beide stammen aus derselben Abfrage, das Ergebnis ist also ein echter Prozentsatz.
- **Container Root Disk Near Full** lässt QEMU-VMs aus: Ihre Festplattennutzung liest ohne den QEMU-Gastagenten 0.
- **Storage Unavailable** löst aus, wenn ein Speicher, den Proxmox VE für einen Knoten aufführt, nicht mehr verfügbar ist: eine Freigabe, die sich nicht einhängen lässt, ein Proxmox Backup Server, der nicht erreichbar ist, ein Pool, den es nicht mehr gibt. Gäste mit Festplatten darauf hängen oder starten nicht, und Backups dorthin schlagen fehl.
- **Guest Not Backed Up** deckt nur die Mitgliedschaft in Backup-Jobs ab. pve-exporter sagt nicht, ob Backups liefen oder erfolgreich waren; gruppieren Sie `pve_not_backed_up_info` nach `id`, um die Gäste aufzulisten.
- **Backup Running Too Long** löst aus, wenn eine VM oder ein Container sechs Stunden lang in jeder Abfrage durch ein Backup gesperrt ist: ein hängendes Backup oder ein Ziel, das für den Gast zu langsam ist. Solange die Sperre besteht, kann der Gast weder migriert noch per Snapshot gesichert noch erneut gesichert werden.
- **Veraltete Replikation** (jetzt minus die letzte Synchronisierung) kann keine Warnung auslösen, weil Kriterien keine Zeitarithmetik kennen. Die Seite **Übersicht** des Clusters zeigt sie an; warnen Sie stattdessen mit **Replication Failing**.

### Warnungen zu den Benachrichtigungen von Proxmox VE

Zwei weitere Warnungen lesen die eigenen Benachrichtigungen von Proxmox VE, die der Cluster als Logs sendet, sobald Sie [sie an OneUptime senden](/docs/telemetry/proxmox#benachrichtigungen-von-proxmox-ve-senden). Es sind Log-Monitore, die auf der Seite **Empfehlungen** des Clusters angeboten werden, und sie funktionieren mit dem Agent wie mit der nativen Übertragung.

| Vorlage | Schweregrad | Überwacht | Löst aus, wenn | Wiederhergestellt, wenn |
| --- | --- | --- | --- | --- |
| Backup Job Failed | Warnung | Benachrichtigungslogs mit `pve.notification.type = vzdump` und `pve.notification.severity = error`, pro Knoten und Job, letzte 60 Minuten | Ein Backup-Job meldet einen Fehlschlag | Der nächste Lauf desselben Jobs ist erfolgreich |
| Node Fenced | Kritisch | Benachrichtigungslogs mit `pve.notification.type = fencing`, pro Knoten, letzte 30 Minuten | Proxmox VE isoliert einen Knoten per Fencing | Dieser Knoten wird 30 Minuten lang nicht erneut isoliert |

Jeder Knoten und jeder Backup-Job erhält einen eigenen Vorfall und eine eigene Warnung. Die Warnung eines fehlgeschlagenen Backup-Jobs bleibt offen, bis ein späterer Lauf desselben Jobs erfolgreich ist, wie lange das auch dauert.

### Die native Übertragung von Proxmox VE

Proxmox VE 9 und neuer kann Metriken über seinen eingebauten OpenTelemetry-Metrikserver übertragen, ohne dass etwas installiert werden muss – siehe die [Anleitung zum Proxmox-Agent](/docs/telemetry/proxmox). OneUptime wandelt die Übertragung in dieselben `pve_*`-Reihen um, sodass der Katalog und die Vorlagen für CPU, Arbeitsspeicher und Speicher damit funktionieren.

**Node Offline** und **Cluster Quorum at Risk** funktionieren ebenfalls: Jeder Knoten überträgt nur seinen eigenen Status, daher wird ein Knoten, der nicht mehr meldet, von den noch lebenden Knoten als ausgefallen gemeldet (`pve_up` = 0) – siehe [Wenn ein Knoten nicht mehr meldet](/docs/telemetry/proxmox#wenn-ein-knoten-nicht-mehr-meldet). **Guest Down**, **HA Resource in Error State**, **Guest Not Backed Up**, **Backup Running Too Long** und **Replication Failing** brauchen Daten, die nur der Agent erfasst. Die beiden [Warnungen zu den Benachrichtigungen](#warnungen-zu-den-benachrichtigungen-von-proxmox-ve) funktionieren ebenfalls damit: Proxmox VE sendet seine Benachrichtigungen selbst.

## Erfasste Metriken

Der Agent fragt prometheus-pve-exporter alle 30 Sekunden ab: seine Cluster-Kollektoren einmal, bei `PVE_HOST`, und seine Knoten-Kollektoren einmal für jeden Knoten in `PVE_NODES`, weil sie nur den Knoten lesen, den der Exporter abfragt. Die Knoten-Kollektoren sind `config` (Start beim Booten) und `replication`; die Kollektoren `backup-info` (Cluster) und `replication` des Exporters sind beide standardmäßig eingeschaltet.

### Verfügbarkeit

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `pve_up` | — | 1, wenn der Knoten, Gast oder Speicher in Betrieb ist, sonst 0. Für `cluster/<name>` 1, solange der Cluster ein Quorum hat. |
| `pve_uptime_seconds` | seconds | Betriebszeit des Knotens oder Gasts. |
| `pve_version_info` | count | Die Proxmox-VE-Version, in ihren Labels. Immer 1. |

### Knoten

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `pve_node_info` | count | Metadaten des Knotens, immer 1, solange der Knoten meldet. Eine Summe addiert jeden Scrape einer Minute, zählt also keine Knoten. |
| `pve_cpu_usage_ratio` | ratio | Genutzte CPU als Verhältnis von 0–1 zur verfügbaren CPU. |
| `pve_cpu_usage_limit` | cores | Verfügbare CPU, in Kernen. Bei einem Gast seine vCPUs. |
| `pve_memory_usage_bytes` | bytes | Belegter Arbeitsspeicher. |
| `pve_memory_size_bytes` | bytes | Gesamter Arbeitsspeicher. |

Die CPU- und Speicherreihen werden auch für jeden Gast gemeldet, unter den IDs `qemu/*` und `lxc/*`.

### Gast

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `pve_guest_info` | count | Metadaten des Gasts (Name, Knoten, Typ `qemu` oder `lxc`) in Labels. Immer 1. |
| `pve_network_receive_bytes` | bytes | Vom Gast empfangene Bytes. Ein Zähler über die gesamte Lebensdauer. |
| `pve_network_transmit_bytes` | bytes | Vom Gast gesendete Bytes. Ein Zähler über die gesamte Lebensdauer. |
| `pve_disk_read_bytes` | bytes | Vom Gast von der Festplatte gelesene Bytes. Ein Zähler über die gesamte Lebensdauer. |
| `pve_disk_write_bytes` | bytes | Vom Gast auf die Festplatte geschriebene Bytes. Ein Zähler über die gesamte Lebensdauer. |
| `pve_onboot_status` | count | 1, wenn der Gast beim Booten des Knotens startet. Ein gestoppter Gast mit dieser Einstellung ist meist ein ungeplanter Ausfall. |
| `pve_lock_state` | — | Die Sperre, die Proxmox VE auf einem Gast hält, während eine Aufgabe ihn ändert, eine Reihe pro Sperre (`backup`, `migrate`, `snapshot`, …), 1 bei der gehaltenen. Filtern Sie nach dem Label `state`. |

### Speicher

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `pve_disk_usage_bytes` | bytes | Auf der Festplatte oder dem Speicher belegte Bytes. Bei einem QEMU-Gast liest sie 0, sofern der QEMU-Gastagent nicht installiert ist. |
| `pve_disk_size_bytes` | bytes | Gesamtgröße der Festplatte oder des Speichers. |
| `pve_storage_shared` | count | 1, wenn jeder Knoten des Clusters den Speicher nutzen kann, etwa NFS oder Ceph; 0, wenn nur sein eigener Knoten es kann. |
| `pve_storage_info` | count | Metadaten des Speichers, immer 1, solange der Speicher existiert. Eine Summe addiert jeden Scrape einer Minute, zählt also keine Volumes. |

### HA

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `pve_ha_state` | — | Eine Reihe pro HA-Zustand (`started`, `stopped`, `error`, …) für jede HA-Ressource, 1 beim aktuellen Zustand. Filtern Sie nach dem Label `state`, um bei einem Zustand zu warnen. |

### Backup

Aus dem clusterweiten Kollektor `backup-info` des Exporters. Sie melden nur die Abdeckung durch Backup-**Jobs**:

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `pve_not_backed_up_total` | count | Gäste in keinem Backup-Job. Eine clusterweite Reihe, `id` `cluster/<name>`, die auch bei 0 gemeldet wird. |
| `pve_not_backed_up_info` | count | Eine Reihe pro nicht abgedecktem Gast, immer 1, mit der `id` des Gasts als Label. Sie verschwindet, sobald der Gast einem Backup-Job beitritt. |

### Replikation

Aus dem knotenbezogenen Kollektor `replication` des Exporters, von jedem Knoten in `PVE_NODES` gelesen. Die Reihen gibt es nur, wenn der Cluster Replikationsjobs hat, und sie tragen die Job-ID in `id`:

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `pve_replication_failed_syncs` | count | Fehlgeschlagene Synchronisierungsversuche in Folge. Über 0 bedeutet, dass das Replikat veraltet. |
| `pve_replication_duration_seconds` | seconds | Wie lange die letzte Synchronisierung gedauert hat. |
| `pve_replication_last_sync_timestamp_seconds` | seconds | Unix-Zeit der letzten **erfolgreichen** Synchronisierung. |
| `pve_replication_last_try_timestamp_seconds` | seconds | Unix-Zeit des letzten **Versuchs**. Neuer als die letzte Synchronisierung bedeutet, dass der letzte Versuch fehlgeschlagen ist. |
| `pve_replication_next_sync_timestamp_seconds` | seconds | Unix-Zeit der nächsten geplanten Synchronisierung. |
| `pve_replication_info` | count | Metadaten des Jobs – Typ, Quelle, Ziel, Gast – in Labels. Immer 1. |

## Überwachungskriterien

Ein Kriterium vergleicht eine der Abfragen oder Formeln des Monitors mit einem Schwellenwert. Die Kriterien eines Proxmox-Monitors haben keinen **Filtertyp**: Jede Regel prüft den Metrikwert, mit diesen Feldern.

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

:::details Der Cluster steht nicht in der Liste Proxmox-Cluster
Cluster registrieren sich selbst aus den Daten des Agents. Prüfen Sie, ob der Agent läuft und Daten sendet (siehe die [Anleitung zum Proxmox-Agent](/docs/telemetry/proxmox)) und ob `PROXMOX_CLUSTER_NAME` gesetzt ist.
:::

:::details Gastmetriken fehlen
Gastreihen kommen vom Cluster-Kollektor des Exporters, den die mitgelieferte Konfiguration mit dem Abfrageparameter `cluster=1` einschaltet. Wenn Sie die Kollektor-Konfiguration geändert haben, stellen Sie sie wieder her.
:::

:::details High Node CPU Usage löst nie aus
Die Vorlage bildet den Durchschnitt von `pve_cpu_usage_ratio` pro `id`, sodass jeder Knoten einzeln geprüft wird. Wenn Sie Ihre eigene Abfrage gebaut haben, gruppieren Sie sie nach `id`: Ein Durchschnitt über alle Knoten wird von den untätigen nach unten gezogen.
:::

:::details Node Offline löst weiter für einen Knoten aus, den Sie aus dem Cluster entfernt haben
Bei der nativen Übertragung von Proxmox VE sieht ein aus dem Cluster genommener Knoten genauso aus wie einer, der ausgefallen ist: Er meldet nicht mehr, daher melden die noch lebenden Knoten ihn weiter als ausgefallen. Öffnen Sie die Seite des Knotens und klicken Sie auf **Knoten entfernen** – der Knoten verschwindet, und seine Warnung wird aufgelöst. Andernfalls bleibt er bis zu 7 Tage lang Offline. Beim Agent besteht dieses Problem nicht: Er fragt den Cluster, der den Knoten nicht mehr auflistet.
:::

:::details Backup- oder Replikationsmetriken fehlen
`pve_not_backed_up_*` kommt vom Kollektor `backup-info` des Exporters und `pve_replication_*` von seinem Kollektor `replication`. Beide sind standardmäßig eingeschaltet und durch die mitgelieferte Konfiguration abgedeckt: `cluster=1` einmal und `node=1` für jeden Knoten in `PVE_NODES`. Ein Knoten, der in `PVE_NODES` fehlt, sendet keine Replikationsjobs und seine Gäste keine Start-beim-Booten-Flags, daher löst **Guest Down** für sie nie aus. Wenn Sie Ihren eigenen Exporter betreiben, prüfen Sie, dass Sie sie nicht ausgeschaltet haben. `pve_replication_*` gibt es nur, wenn der Cluster Speicherreplikationsjobs hat.
:::

:::details Zähler wie pve_network_receive_bytes wachsen nur
Netzwerk- und Festplatten-I/O-Reihen sind Zähler über die gesamte Lebensdauer, und Kriterien vergleichen rohe Werte: Es gibt keinen Raten-Operator, und **In Rate pro Sekunde umrechnen** im Abfrage-Builder ändert nur das Diagramm. Stellen Sie sie als Rate dar, oder warnen Sie mit einer Formel bei ihrem Zuwachs, etwa einer **Maximum**-Abfrage minus einer **Minimum**-Abfrage desselben Zählers.
:::

## Nächste Schritte

:::cards
- [Proxmox-Agent](/docs/telemetry/proxmox): Den Agent installieren oder die native Übertragung einrichten.
- [Ceph-Überwachung](/docs/monitor/ceph-monitor): Den Ceph-Speicher hinter einem Proxmox-Cluster überwachen.
- [VMware-Überwachung](/docs/monitor/vmware-monitor): Dieselbe Art von Monitor für vSphere.
- [Vorfälle – Übersicht](/docs/incidents/index): Was passiert, nachdem ein Kriterium einen Vorfall gemeldet hat.
:::
