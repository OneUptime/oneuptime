# Host-Überwachung

Ein Host-Monitor überwacht einen einzelnen Rechner – seine CPU, seinen Arbeitsspeicher, seine Festplatten, seine Last und seine Prozesse – und meldet Ihnen, wenn er ausgelastet ist oder vollläuft. Er liest die `system.*`-OpenTelemetry-Metriken, die ein OpenTelemetry Collector vom Host sendet, dieselben Daten, die das Produkt **Hosts** zeigt; es wird also nichts von außen geprüft.

:::cards
- [Den Monitor erstellen](#einen-host-monitor-erstellen): Sechs Schritte im Dashboard.
- [Vorlagen](#fertige-warnungsvorlagen): Elf fertige Warnungen für einen verstummten oder neu gestarteten Host, CPU, Arbeitsspeicher, Swap, Festplatte, Inodes, Last, Prozesse, fehlgeschlagene Systemd-Units und gestoppte Windows-Dienste.
- [Metriken](#erfasste-metriken): Die Host-Metriken, bei denen Sie warnen können, und ihre Einheiten.
- [Host oder Server / VM?](#host-monitor-oder-server-vm-monitor): Welchen der beiden Rechner-Monitore Sie verwenden.
- [Mehrere Festplatten](#hosts-mit-mehreren-festplatten): Ein Monitor für alle Festplatten, ein Vorfall pro Festplatte.
:::

## So funktioniert es

Auf dem Host läuft ein OpenTelemetry Collector mit dem Receiver `hostmetrics`. Alle 30 Sekunden liest er die Werte für CPU, Arbeitsspeicher, Festplatten, Netzwerk, Last und Prozesse des Hosts und sendet sie über OTLP an OneUptime. Die ersten Daten eines Hosts registrieren ihn unter **Hosts**.

Ein Host-Monitor ist an einen Host gebunden. Jede Minute führt er seine Abfrage über die Metriken dieses Hosts aus und vergleicht das Ergebnis mit seinen Kriterien.

```mermaid title="Vom Host zum Vorfall"
flowchart TB
    subgraph host["Ihr Host"]
        direction LR
        system["CPU, Arbeitsspeicher und Festplatten"] --> collector["OpenTelemetry Collector"]
    end
    collector -->|"Systemmetriken über OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"erste Daten"| registered["Host registriert"]
    oneuptime --> monitor["Host-Monitor"]
    monitor -->|"jede Minute"| criteria{"Kriterien erfüllt?"}
    criteria -->|"ja"| incident["Vorfall oder Warnung"]
    criteria -->|"nein"| online["Monitor online"]
```

### Host-Monitor oder Server-/VM-Monitor?

OneUptime hat zwei Monitore für Rechner. Beide können auf demselben Host laufen.

| | Host-Monitor | Server-/VM-Monitor |
| --- | --- | --- |
| **Agent** | Ein OpenTelemetry Collector mit dem Receiver `hostmetrics` | Der OneUptime-Infrastruktur-Agent |
| **Daten** | `system.*`- und `process.*`-OpenTelemetry-Metriken, dieselben, die die Seiten unter **Hosts** in Diagrammen zeigen | Ein Statusbericht, den der Agent an den Monitor sendet |
| **Kriterien** | Schwellenwerte oder Anomalieerkennung auf jeder Metrikabfrage oder Formel | Eingebaute Prüfungen wie CPU-, Arbeitsspeicher- und Festplattenauslastung |
| **Einrichtung** | Den Collector installieren; der Host registriert sich selbst | Den Monitor erstellen und dann seinen geheimen Schlüssel dem Agent geben |

Verwenden Sie den Host-Monitor, wenn der Host bereits OpenTelemetry-Daten sendet oder wenn Sie Protokolle und reichhaltigere Metriken vom selben Collector möchten. Siehe [Server- / VM-Überwachung](/docs/monitor/server-monitor) für den anderen.

## Bevor Sie beginnen

- **Führen Sie einen OpenTelemetry Collector auf dem Host aus** mit dem Receiver `hostmetrics`. Am schnellsten geht es mit [Hosts](/docs/telemetry/hosts): Ein Befehl installiert den Collector, und OneUptime konfiguriert ihn. [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector) behandelt Linux, macOS und Windows, und **Produkte → Infrastruktur → Hosts → Dokumentation** liefert eine fertige Konfiguration.
- **Schalten Sie die Auslastungsmetriken ein.** `system.cpu.utilization`, `system.memory.utilization` und `system.filesystem.utilization` sind im Receiver optional, und die Vorlagen für CPU, Arbeitsspeicher und Dateisystem brauchen sie. Die Konfiguration aus dem Dashboard schaltet sie ein.
- **Prüfen Sie, ob der Host registriert ist.** Er erscheint unter **Produkte → Infrastruktur → Hosts → Alle Hosts**, benannt nach seinem `host.name`, sobald seine ersten Daten eintreffen.

## Einen Host-Monitor erstellen

:::steps
### Einen neuen Monitor beginnen

Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**.

### Host wählen

Klicken Sie unter **Monitortyp** auf **Weitere Monitortypen** und wählen Sie **Host** unter **Infrastruktur**. Geben Sie einen **Name** ein – er wird in den Titeln von Vorfällen und Warnungen verwendet – und klicken Sie auf **Weiter**.

### Den Host auswählen

Wählen Sie unter **Host-Monitor-Konfiguration** den Rechner aus **Host**. Jeder Host, der Daten gesendet hat, steht in der Liste. Nach der Auswahl zeigt eine Zeile unter dem Feld, ob Daten ankommen. **Host hinzufügen** öffnet Einrichtungsschritte mit Ihren bereits eingetragenen Schlüsseln, die auf die ersten Daten warten.

### Festlegen, was überwacht wird

Ein neuer Monitor beginnt mit **Host Stopped Reporting** unter **Worüber benachrichtigt wird**. So überwachen Sie etwas anderes:

- **Ändern** – wählen Sie eine andere [Vorlage](#fertige-warnungsvorlagen). Sie legt Metrik, Aggregation, Zeitbereich und Schwellenwerte fest und ersetzt die Kriterien weiter unten durch ihre eigenen. Den **Zeitbereich** können Sie weiterhin ändern.
- **Custom Metric** (unter **Weitere Felder**) – wählen Sie eine Metrik unter **Host-Metrik** und legen Sie dann **Aggregation** und **Zeitbereich** fest.
- **Erweitert** (unter **Weitere Felder**) – bauen Sie unter **Metriken auswählen** selbst Abfragen und Formeln, zum Beispiel einen Filter auf `state` oder eine Gruppierung nach `mountpoint`.

### Die Kriterien prüfen

Öffnen Sie unter **Kriterien** jedes Kriterium und prüfen Sie seine **Metrik**, **Aggregation**, **Bedingung** und seinen **Schwellenwert**. Eine Vorlage füllt diese aus. Mit **Custom Metric** oder **Erweitert** beginnt der Monitor mit den [Standardkriterien](#standardkriterien), die nur bemerken, wenn die Metrik keine Daten sendet; legen Sie daher Ihren eigenen Schwellenwert fest.

### Den Monitor erstellen

Klicken Sie auf **Monitor erstellen**. OneUptime öffnet die Seite des Monitors und wertet ihn jede Minute aus. Vorfälle und Warnungen, die er auslöst, stehen auch auf den Seiten **Vorfälle** und **Warnungen** des Hosts.
:::

> [!TIP]
> Um mehrere Vorlagen auf einmal einzurichten, öffnen Sie den Host über **Produkte → Infrastruktur → Hosts** und gehen Sie zu **Empfehlungen**. Wählen Sie die gewünschten Vorlagen, legen Sie fest, wer alarmiert wird, und OneUptime erstellt einen Monitor pro Vorlage.

## Monitor-Einstellungen

| Feld | Tab | Was es tut |
| --- | --- | --- |
| **Host** | Alle | Erforderlich. Beschränkt jede Abfrage auf den `resource.host.name` des Hosts. |
| **Host-Metrik** | Custom Metric | Eine Metrik aus dem [Katalog](#erfasste-metriken), gruppiert nach CPU, Arbeitsspeicher, Festplatte, Netzwerk, Last und Prozessen. |
| **Aggregation** | Custom Metric | Wie Messwerte zusammengefasst werden: **Durchschnitt**, **Maximum**, **Minimum**, **Summe** oder **Anzahl**. Beginnt bei der üblichen Aggregation der Metrik. |
| **Zeitbereich** | Alle | Das gleitende Zeitfenster, das die Abfrage liest, von **Past 1 Minute** bis **Past 365 Days**. Ein neuer Monitor beginnt bei **Past 1 Minute**; Vorlagen legen ihr eigenes fest. |
| **Metriken auswählen** | Erweitert | Der Abfrage-Builder: **Metrik**, **Aggregieren nach**, **Nach Attributen filtern**, **Gruppieren nach**, dazu **Metrik hinzufügen** und **Formel hinzufügen**, um Abfragen zu kombinieren. |

## Fertige Warnungsvorlagen

Die Liste unter **Worüber benachrichtigt wird** bietet elf Vorlagen. Jede baut einen vollständigen Monitor: eine Abfrage, ein Kriterium, das auslöst, und eines, das wiederherstellt. Die Schwellenwerte sind Ausgangswerte, die Sie anpassen können.

Ein Kriterium löst nur aus, wenn die Bedingung in jeder Minute seines Zeitfensters gilt, und es wird 10 % jenseits des Schwellenwerts wiederhergestellt, damit ein Wert, der um die Grenze pendelt, nicht hin- und herspringt.

| Vorlage | Schweregrad | Überwacht | Löst aus, wenn | Wiederhergestellt, wenn |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Kritisch | `system.memory.usage`, Count, letzte 10 Minuten | Keine Daten im gesamten Zeitfenster | Daten treffen wieder ein |
| Host Restarted | Warnung | `system.uptime`, Min, letzte 5 Minuten | Ein Wert liegt unter 600 (zehn Minuten) | Jeder Wert liegt bei oder über 660 |
| High CPU Utilization | Warnung | `system.cpu.utilization` für die Zustände `user` und `system`, addiert und als Prozentsatz dargestellt, letzte 5 Minuten | Über 80 % | Bei oder unter 72 % |
| High Memory Utilization | Warnung | `system.memory.utilization` für den Zustand `used`, als Prozentsatz, letzte 5 Minuten | Über 85 % | Bei oder unter 76,5 % |
| High Swap Usage | Warnung | `system.paging.usage` für die Zustände `used` und `free`, belegt geteilt durch belegt plus frei, als Prozentsatz, letzte 5 Minuten | Über 80 % | Bei oder unter 72 % |
| High Filesystem Usage | Kritisch | `system.filesystem.utilization`, Max pro `mountpoint` und `device`, als Prozentsatz, letzte 5 Minuten | Über 90 % | Bei oder unter 81 % |
| Running Out of Inodes | Kritisch | `system.filesystem.inodes.usage` für die Zustände `used` und `free`, belegt geteilt durch belegt plus frei, pro `mountpoint` und `device`, als Prozentsatz, letzte 5 Minuten | Über 90 % | Bei oder unter 81 % |
| High Load Average (1m) | Warnung | `system.cpu.load_average.1m`, Avg, letzte 5 Minuten | Über 4 | Bei oder unter 3,6 |
| High Process Count | Warnung | `system.processes.count`, Max, letzte 5 Minuten | Über 2000 | Bei oder unter 1800 |
| Systemd Unit Failed | Warnung | `systemd.unit.state` mit `systemd.unit.active_state = failed`, Max pro `resource.systemd.unit.name`, letzte 5 Minuten | Über 0 | Bei oder unter 0 |
| Windows Service Stopped | Warnung | `windows.service.status` mit `startup_mode = auto_start`, Max pro `name`, letzte 5 Minuten | Nicht 4 (läuft) | Bei 4 |

**Schweregrad** ist die Bezeichnung, die die Auswahl anzeigt. Vorfall und Warnung, die eine Vorlage erstellt, beginnen mit dem schwersten Vorfall- und Warnungsschweregrad Ihres Projekts; ändern Sie sie in den Kriterien.

- **Host Stopped Reporting** löst aus, wenn zehn Minuten lang nichts vom Host eintrifft: Der Rechner ist ausgefallen oder nicht erreichbar, oder sein Collector läuft nicht mehr, hat die Verbindung zu OneUptime verloren oder sein Token wurde widerrufen. Sobald wieder Daten eintreffen, wird sie aufgelöst. Bleiben die Daten aus, haben die anderen Vorlagen nichts zu vergleichen und behalten ihren letzten Status, daher ist es diese Vorlage, die Ihnen das meldet. Bei einem Host, den eine [Sonde](/docs/telemetry/hosts-agentless) seltener als alle 5 Minuten liest, löst die Vorlage aus, sobald zwei Messungen hintereinander fehlen, und eine Prüfung zwischen zwei Messungen ändert nichts.
- **Host Restarted** löst beim ersten Bericht nach einem Neustart aus: Der Host läuft seit weniger als zehn Minuten. Sie liest `system.uptime` aus dem Scraper `system` des Collectors, den die Standardkonfigurationen von OneUptime einschalten, und wird etwa eine Viertelstunde nach dem Neustart von selbst aufgelöst, sobald jeder Wert ihres Fünf-Minuten-Fensters bei mindestens elf Minuten liegt. Ein ausgefallener Host löst stattdessen **Host Stopped Reporting** aus.
- **CPU** ist die Belegtzeit (`user` plus `system`), derselbe Wert, den die **Übersicht** des Hosts in Diagrammen zeigt. I/O-Wartezeit und Steal sind nicht enthalten.
- **Arbeitsspeicher** schließt Puffer und Seitencache aus, sodass ein Host, der überwiegend Cache enthält, sie nicht auslöst.
- **Swap** ist der belegte Swap geteilt durch belegt plus frei, über alle Swap-Geräte, so wie `free` und `swapon` ihn anzeigen. Ein Host ohne Swap meldet keinen und löst nie aus.
- **Dateisystem** löst einen Vorfall pro Mount aus. Schreibgeschützte Pseudo-Dateisysteme wie snap-Mounts vom Typ `squashfs` oder `devfs` unter macOS sind immer zu 100 % voll: Die Collector-Konfigurationen von OneUptime lassen sie mit `exclude_fs_types` im Scraper `filesystem` aus, und eine eigene Konfiguration braucht dasselbe.
- **Inodes** löst wie **Dateisystem** einen Vorfall pro Mount aus. Gehen einem Dateisystem die Inodes aus, kann dort keine Datei mehr angelegt werden, egal wie viel Platz frei ist. Ein Dateisystem ohne eigene Inode-Tabelle, etwa btrfs, meldet keine und löst nie aus.
- **Lastdurchschnitt** ist eine rohe Länge der Ausführungswarteschlange, nicht durch die Anzahl der Kerne geteilt: 4 ist auf einem Host mit 2 Kernen Sättigung und auf einem mit 32 Kernen Routine; erhöhen Sie ihn daher auf großen Hosts.
- **Prozessanzahl** vergleicht den größten einzelnen Prozesszustand (`running`, `sleeping`, …), nicht die Gesamtzahl des Hosts, und stimmt daher nicht mit einer Prozessliste überein. Der Scraper für Prozesse meldet unter Linux, macOS und BSD, nicht unter Windows.
- **Systemd Unit Failed** löst eine Warnung pro systemd-Dienst im Zustand `failed` aus, aus dem Receiver `systemd` des Collectors, den die Standardkonfiguration von OneUptime auf Linux-Hosts mit systemd liest. Sie wird aufgelöst, wenn die Unit wieder läuft oder `systemctl reset-failed` sie zurücksetzt.
- **Windows Service Stopped** löst eine Warnung pro Dienst mit dem Starttyp **Automatisch** aus, der seit fünf Minuten nicht läuft, aus dem Receiver `windows_service` des Collectors, den die Standardkonfiguration von OneUptime auf Windows-Hosts liest. Sie wird aufgelöst, wenn der Dienst wieder läuft oder auf **Manuell** oder **Deaktiviert** gestellt wird. Dienste, die sich von selbst beenden, etwa Updater, sind ausgenommen: Der Filter des Monitors auf `name` führt sie auf und lässt sich um weitere ergänzen, von denen Sie nichts hören möchten.

## Android-Geräte

Einem Host, dessen Betriebssystem Android ist, etwa einem Kiosk oder einem POS-Terminal, auf dem der [Android-Agent](/docs/telemetry/android-agent) läuft, werden eigene Vorlagen angeboten, die lesen, was der Agent sendet, dazu Host Stopped Reporting, Host Restarted und High Memory Utilization. Vorlagen für das, was ein Gerät nie sendet, etwa Swap, Inodes, Last oder Systemd-Units, werden ihm nicht angeboten.

| Vorlage | Schweregrad | Überwacht | Löst aus, wenn | Wiederhergestellt, wenn |
| --- | --- | --- | --- | --- |
| Device Unplugged | Warnung | `android.battery.plugged`, Max, letzte 10 Minuten | Das Gerät läuft im gesamten Zeitfenster auf Akku | Es hängt wieder am Strom |
| Low Battery | Warnung | `hw.battery.charge`, Min, als Prozentsatz, letzte 5 Minuten | Unter 20 % | Bei oder über 20 % |
| Device Overheating | Warnung | `android.thermal.status`, Max, letzte 5 Minuten | 3 (schwerwiegend) oder schlimmer | Unter 3 |
| Restart Loop | Kritisch | `android.boot.recent_count`, Max, letzte Stunde | Ein Wert liegt bei 3 oder mehr | Jeder Wert liegt unter 3 |
| Storage Nearly Full | Kritisch | `system.filesystem.utilization`, Max pro `mountpoint`, als Prozentsatz, letzte 5 Minuten | Über 90 % | Bei oder unter 90 % |
| Security Patch Out of Date | Warnung | `android.os.security_patch.age`, die Tage seit der Sicherheitspatch-Ebene des Geräts, Min, letzte Stunde | Im gesamten Zeitfenster älter als 90 Tage | Ein Messwert von 90 Tagen oder weniger, sobald das Gerät aktualisiert ist |
| High CPU Utilization | Warnung | `system.cpu.utilization` für den Zustand `idle`, Belegtzeit als 1 minus Leerlauf, als Prozentsatz, letzte 5 Minuten | Über 80 % | Bei oder unter 80 % |

High CPU Utilization wird angeboten, sobald das Gerät seine CPU-Auslastung meldet, wofür der Agent unter Android 8 und neuer sein Geräteinhaber sein muss. Die Warnung eines Android-Geräts beginnt mit adb-Befehlen, die zuerst auszuführen sind, etwa `adb shell dumpsys battery`, `adb shell getprop sys.boot.reason` oder `adb shell getprop ro.build.version.security_patch`, statt mit den Shell-Befehlen eines Servers.

## Erfasste Metriken

Die Liste **Host-Metrik** bietet diese Metriken an. Jede trägt `resource.host.name`, über den der Monitor seine Abfragen auf einen Host beschränkt. Dort gewählt, zählt CPU den Zustand `user`, Speicher- und Dateisystemnutzung den Zustand `used`, und Dateisysteme und Prozesse ergeben eine Serie je Einhängepunkt und Status.

> [!IMPORTANT]
> Die Auslastungsmetriken sind ein Verhältnis von 0 bis 1, kein Prozentsatz: Verwenden Sie `0.8` für 80 % in einem Schwellenwert auf der rohen Metrik. Die Vorlagen rechnen mit einer Formel in einen Prozentsatz um, daher lauten ihre Schwellenwerte 80, 85 und 90.

### CPU

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `system.cpu.utilization` | ratio | Anteil der CPU-Zeit in jedem `state` (`user`, `system`, `idle`, …). Filtern Sie nach `state`: Ein Durchschnitt über alle Zustände erreicht nie einen sinnvollen Schwellenwert. |
| `process.cpu.utilization` | ratio | CPU-Auslastung jedes Prozesses auf dem Host. |

### Arbeitsspeicher

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `system.memory.utilization` | ratio | Anteil des physischen Arbeitsspeichers in jedem `state` (`used`, `free`, `cached`, …). Filtern Sie nach `state = used` für den belegten Arbeitsspeicher. |
| `system.memory.usage` | bytes | Speichernutzung in Bytes. |

### Festplatte

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `system.filesystem.utilization` | ratio | Belegter Anteil der Kapazität jedes Dateisystems, pro `mountpoint` und `device`. |
| `system.filesystem.usage` | bytes | Dateisystemnutzung in Bytes. |

### Netzwerk

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `system.network.io` | bytes | Empfangene und gesendete Bytes. Ein Zähler über die gesamte Lebensdauer. |

### Last

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `system.cpu.load_average.1m` | count | Lastdurchschnitt der letzten Minute. |
| `system.cpu.load_average.5m` | count | Lastdurchschnitt der letzten 5 Minuten. |
| `system.cpu.load_average.15m` | count | Lastdurchschnitt der letzten 15 Minuten. |

### Prozesse

| Metrik | Einheit | Beschreibung |
| --- | --- | --- |
| `system.processes.count` | count | Prozesse auf dem Host, eine Reihe pro Prozess-`status`. |

Der Abfrage-Builder unter **Erweitert** listet jede Metrik auf, die der Host sendet, nicht nur diese.

## Überwachungskriterien

Ein Kriterium vergleicht eine der Abfragen oder Formeln des Monitors mit einem Schwellenwert. Die Kriterien eines Host-Monitors haben keinen **Filtertyp**: Jede Regel prüft den Metrikwert, mit diesen Feldern.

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

## Hosts mit mehreren Festplatten

Ein einziger Host-Monitor deckt jede Festplatte ab, die der Host meldet. Die Vorlagen High Filesystem Usage und Running Out of Inodes gruppieren ihre Abfrage nach `mountpoint` und `device`, daher prüft der Monitor jede Festplatte für sich und eröffnet einen Vorfall pro Festplatte: Eine zweite Festplatte, die vollläuft, verschwindet nicht hinter dem offenen Vorfall der ersten.

| Wo | Was es für jede Festplatte zeigt |
| --- | --- |
| Die Seite **Metriken** des Monitors | Eine Linie pro Festplatte, benannt nach ihrem `mountpoint` und ihrem `device`. |
| Die Seite **Übersicht** des Monitors | **Serie** listet jede Festplatte, die die letzte Prüfung gelesen hat: ihren letzten Wert, die Kriterien, die sie erfüllt, und ihren offenen Vorfall oder ihre offene Warnung. |
| **Überwachungsprotokolle** | Die Spalte **Beobachtet** zählt die Reihen, die jede Prüfung gelesen hat: eine pro Festplatte. |
| **Vorfälle** und **Warnungen** | Ein Eintrag pro Festplatte, der Mount und Gerät der Festplatte nennt. |
| Die Karte **Dateisysteme** des Hosts | Jede Festplatte, die der Collector meldet, egal was Ihre Monitore überwachen. |

Jedes Kriterium wird für jede Festplatte geprüft:

- Solange der Vorfall einer Festplatte offen ist, eröffnet das Kriterium, das ihn eröffnet hat, für diese Festplatte keinen weiteren. Eine andere Festplatte, die es erfüllt, eröffnet ihren eigenen.
- Eine Festplatte, die zwei Kriterien zu derselben Metrik erfüllt, etwa eines über 98 % und eines über 90 %, erhält einen einzigen Vorfall, vom ersten der beiden in der Liste. Stellen Sie das strengere an die erste Stelle. Kriterien zu verschiedenen Metriken eröffnen jeweils einen eigenen Vorfall für die Festplatte.
- Der Vorfall einer Festplatte wird aufgelöst, sobald diese Festplatte das Kriterium, das ihn eröffnet hat, nicht mehr erfüllt, egal was die anderen Festplatten tun.
- Der Monitor hat einen einzigen Status. Ein Kriterium, das ihn auf einen anderen Status setzt, etwa **Offline**, legt ihn fest, sobald eine Festplatte es erfüllt. Das Kriterium, das den Monitor auf seinen **Standard-Überwachungsstatus** zurückbringt, wartet auf die Festplatten, die ein solches Kriterium erfüllt haben, und greift, sobald jede von ihnen es erfüllt, egal was die anderen Festplatten tun. Eine Festplatte, die von 96 % auf 89 % fällt, hält den Monitor daher **Offline**, bis sie bei oder unter 81 % liegt, dem Abstand von 10 % für die Wiederherstellung, obwohl ihr Vorfall aufgelöst wird, sobald sie nicht mehr über 90 % liegt. **Serie** zeigt diese Festplatte als **Hält den Status**. Eine Festplatte, die nicht mehr gemeldet wird, hält den Status nicht mehr.

Um nur einige Festplatten zu überwachen, öffnen Sie **Erweitert** und legen Sie in der Abfrage unter **Metriken auswählen** mit **Nach Attributen filtern** einen Filter auf `mountpoint` an: **ist eines von** für die zu überwachenden Festplatten oder **ist keines von** für die auszulassenden. Behalten Sie **Gruppieren nach** bei, und schreiben Sie jede Festplatte so, wie die Karte **Dateisysteme** sie zeigt, etwa `C:` oder `/var`. Um eine Festplatte gar nicht mehr zu erfassen, sodass sie auch von den Seiten des Hosts verschwindet, setzen Sie `include_mount_points` oder `exclude_mount_points` im Scraper `filesystem` des Collectors ([Host-Metriken](/docs/telemetry/host-otel-collector#host-metriken)).

## Fehlerbehebung

:::details Der Host steht nicht in der Liste Host
Hosts registrieren sich selbst aus den Daten des Collectors, die einen `host.name` und den Betriebssystemtyp des Hosts brauchen – beides kommt vom Prozessor `resourcedetection` des Collectors. Prüfen Sie, ob der Collector läuft und ob der Host unter **Produkte → Infrastruktur → Hosts → Alle Hosts** aufgeführt ist. [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector) behandelt die Konfiguration.
:::

:::details Ein CPU- oder Speicherschwellenwert löst nie aus
Die Auslastungsmetriken sind Verhältnisse mit dem Höchstwert `1.0`, ein von Hand eingetragener Schwellenwert von `80` wird also nie überschritten: Verwenden Sie `0.8`, oder beginnen Sie mit einer Vorlage, die in einen Prozentsatz umrechnet. Filtern Sie außerdem nach `state` – `user` und `system` für die CPU, `used` für den Arbeitsspeicher. Ein Durchschnitt über alle Zustände bleibt bei etwa 1 geteilt durch die Anzahl der Zustände.
:::

:::details Vorfälle lösen für den falschen Host aus
Der Monitor beschränkt jede Abfrage auf `resource.host.name` gleich dem Host, den Sie gewählt haben. Hosts, die denselben `host.name` melden, fallen zu einer Reihe zusammen; geben Sie daher jedem Host einen eindeutigen Namen.
:::

:::details High Filesystem Usage löst für ein Mount aus, das immer voll ist
Schreibgeschützte Pseudo-Dateisysteme wie snap-Loop-Mounts vom Typ `squashfs` unter `/snap` oder `devfs` unter macOS sind konstruktionsbedingt zu 100 % voll und erholen sich nie. Die Konfigurationen, die OneUptime ausführt und ausgibt, lassen sie mit `exclude_fs_types` aus; eine eigene Konfiguration oder eine Collector-Konfiguration, die vorher entstanden ist, braucht dasselbe: Übernehmen Sie es aus [Host-Metriken](/docs/telemetry/host-otel-collector#host-metriken). Lassen Sie ein anderes Mount, das immer voll ist, etwa eine eingehängte `.dmg`, mit `exclude_mount_points` aus.
:::

:::details High Filesystem Usage zeigt auf einem Host mit mehreren Festplatten nur eine Reihe
In der Abfrage ist **Gruppieren nach** nicht gesetzt. Jede Prüfung liest dann nur die vollste Festplatte, und ein einziger Vorfall steht für alle Festplatten: Die Seite **Metriken** des Monitors zeichnet eine einzige Linie, benannt nach der Abfrage, und die Spalte **Beobachtet** in **Überwachungsprotokolle** zählt Datenpunkte statt Reihen. Klicken Sie auf der Seite **Kriterien** des Monitors auf **Kriterien bearbeiten**, öffnen Sie **Erweitert** unter **Weitere Felder** und setzen Sie **Gruppieren nach** in der Abfrage unter **Metriken auswählen** auf `mountpoint` und `device`. Die Vorlage unter **Worüber benachrichtigt wird** erneut zu wählen, setzt es ebenfalls, ersetzt aber Ihre Kriterien durch die der Vorlage. Bei der nächsten Prüfung eröffnet jede Festplatte über dem Schwellenwert ihren eigenen Vorfall, und der für den ganzen Monitor offene Vorfall wird aufgelöst, wenn sein Kriterium Vorfälle automatisch auflöst.
:::

## Nächste Schritte

:::cards
- [Hosts ohne Agent](/docs/telemetry/hosts-agentless): Linux-, Windows-, SNMP- oder Bare-Metal-BMC-Hosts über eine Sonde ohne Agent überwachen.
- [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector): Den Collector installieren und konfigurieren, den dieser Monitor liest.
- [Server- / VM-Überwachung](/docs/monitor/server-monitor): Der Monitor für Rechner, an den ein Agent Berichte sendet.
- [Metriken-Überwachung](/docs/monitor/metrics-monitor): Bei jeder Metrik warnen, über Hosts und Dienste hinweg.
- [Vorfälle – Übersicht](/docs/incidents/index): Was passiert, nachdem ein Kriterium einen Vorfall gemeldet hat.
:::
